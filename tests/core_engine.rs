//! End-to-end core engine tests: parse -> resolve profile -> expand -> run (mock driver) -> report.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use serde_json::{Value, json};
use smokey::core::assert::{evaluate, extract};
use smokey::core::report::{
    render_ado, render_console, render_fstop_suite, render_github, render_json, render_junit,
};
use smokey::core::schema::{Action, Expect, Extractor, StatusExpect};
use smokey::core::{
    ExpandedSuite, LIST_SCHEMA, Outcome, PROOF_SCHEMA, Redactor, RunOptions, ScenarioKind,
    SuiteReport, expand_suite, list_suite, parse_suite, render_proof_json, resolve_profile,
    run_suite, run_suite_with, sha256_hex, validate_all_profiles,
};
use smokey::{
    HttpAuth, HttpBody, HttpMethod, McpRequest, McpTransport, SmokeyError, StepDriver, StepRequest,
    StepResponse,
};

const SECRET: &str = "s3cr3t-T0ken;]%\n";

type Handler = dyn Fn(&StepRequest, usize) -> Result<StepResponse, SmokeyError> + Send + Sync;

struct MockDriver {
    calls: AtomicUsize,
    requests: Mutex<Vec<StepRequest>>,
    handler: Box<Handler>,
}

impl MockDriver {
    fn new(
        handler: impl Fn(&StepRequest, usize) -> Result<StepResponse, SmokeyError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            requests: Mutex::new(Vec::new()),
            handler: Box::new(handler),
        }
    }

    fn requests(&self) -> Vec<StepRequest> {
        self.requests.lock().expect("lock").clone()
    }
}

#[async_trait]
impl StepDriver for MockDriver {
    async fn execute(&self, request: &StepRequest) -> Result<StepResponse, SmokeyError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        self.requests.lock().expect("lock").push(request.clone());
        (self.handler)(request, call)
    }
}

fn http_json(status: u16, body: Value) -> StepResponse {
    StepResponse {
        status: Some(status),
        headers: BTreeMap::from([("Content-Type".into(), "application/json".into())]),
        body: body.to_string(),
        json: Some(body),
        latency_ms: 5,
        ..Default::default()
    }
}

fn url(request: &StepRequest) -> &str {
    match request {
        StepRequest::Http(http) => &http.url,
        _ => "",
    }
}

fn lookup(var: &str) -> Option<String> {
    (var == "SMOKEY_TOKEN").then(|| SECRET.to_string())
}

const SUITE: &str = r#"
apiVersion: smokey.dev/v1
kind: Suite
name: demo-smoke
defaults:
  timeout_ms: 2000
  headers: { User-Agent: smokey }
  vars: { greeting: hi }
profiles:
  local:
    vars: { base_url: "http://127.0.0.1:8080" }
    secrets: { token: env:SMOKEY_TOKEN }
widgets:
  health-check:
    params: { path: /health, code: 200 }
    http:
      url: "{{ vars.base_url }}{{ path }}"
    expect:
      status: "{{ code }}"
  authed-get:
    params: { path: null }
    http:
      url: "{{ vars.base_url }}{{ path }}"
    expect:
      status: 200
      headers: { X-Trace: { present: true } }
scenarios:
  - id: health
    tags: [smoke]
    use: health-check
  - id: search
    matrix: { page: [1, 2], locale: [en-us, de-de] }
    http:
      url: "{{ vars.base_url }}/search"
      query: { locale: "{{ matrix.locale }}", page: "{{ matrix.page }}" }
    expect: { status: [200, 204] }
  - id: chain
    tags: [smoke, chain]
    steps:
      - id: login
        http:
          method: POST
          url: "{{ vars.base_url }}/login"
          json: { greeting: "{{ vars.greeting }}" }
          auth: { type: bearer, token: "{{ secrets.token }}" }
        expect: { status: 200, json_paths_present: ["$.token"] }
        extract:
          token: json:$.token
          id: json:$.item.id
          trace: header:X-Trace
          code: regex:code=(\w+)
      - id: query
        use: authed-get
        with: { path: "/items/{{ steps.login.id }}" }
        expect:
          json_equals: { "$.id": "{{ steps.login.id }}" }
      - id: shell
        exec:
          command: echo
          args: ["{{ steps.login.code }}", 7]
        extract: { out: stdout }
        expect: { exit_code: 0, stderr_empty: true }
    finally:
      id: cleanup
      http: { method: DELETE, url: "{{ vars.base_url }}/items/{{ steps.login.id }}" }
"#;

fn chain_handler(request: &StepRequest, _call: usize) -> Result<StepResponse, SmokeyError> {
    if let StepRequest::Exec(exec) = request {
        return Ok(StepResponse {
            exit_code: Some(0),
            body: format!("{}\n", exec.args.join(" ")),
            ..Default::default()
        });
    }
    let target = url(request);
    let mut response = if target.ends_with("/login") {
        http_json(
            200,
            json!({"token": "abc", "item": {"id": 42}, "note": "code=xyz"}),
        )
    } else if target.ends_with("/items/42") {
        http_json(200, json!({"id": 42}))
    } else {
        http_json(200, json!({"ok": true}))
    };
    response.headers.insert("X-Trace".into(), "t-1".into());
    Ok(response)
}

fn expanded(yaml: &str) -> ExpandedSuite {
    expanded_for(yaml, "local")
}

fn expanded_for(yaml: &str, profile: &str) -> ExpandedSuite {
    let suite = parse_suite(yaml).expect("valid suite");
    let profile = resolve_profile(&suite, profile, &lookup).expect("profile");
    expand_suite(&suite, &profile).expect("expand")
}

#[test]
fn parses_full_suite_and_expands_matrix_deterministically() {
    let suite = expanded(SUITE);
    let ids: Vec<&str> = suite.scenarios.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "health",
            "search[locale=en-us,page=1]",
            "search[locale=en-us,page=2]",
            "search[locale=de-de,page=1]",
            "search[locale=de-de,page=2]",
            "chain",
        ]
    );
    let mut tagged = suite.clone();
    tagged.retain_tags(&["chain".to_string()]);
    assert_eq!(tagged.scenarios.len(), 1);
    assert!(!format!("{suite:?}").contains("s3cr3t"));
}

#[tokio::test]
async fn runs_chained_steps_with_extraction_widgets_and_finally() {
    let suite = expanded(SUITE);
    let driver = MockDriver::new(chain_handler);
    let redactor = Redactor::new([SECRET]);
    let report = run_suite(&suite, &driver, &redactor).await;
    assert!(report.passed(), "{}", render_console(&report, &redactor));

    let requests = driver.requests();
    let urls: Vec<&str> = requests.iter().map(url).collect();
    assert_eq!(urls[0], "http://127.0.0.1:8080/health");
    let StepRequest::Http(search) = &requests[1] else {
        panic!("expected http")
    };
    assert_eq!(search.query["locale"], "en-us");
    assert_eq!(search.query["page"], "1");
    assert_eq!(search.headers["User-Agent"], "smokey");
    let StepRequest::Http(login) = &requests[5] else {
        panic!("expected http")
    };
    assert_eq!(login.timeout_ms, 2000);
    assert_eq!(login.body, Some(HttpBody::Json(json!({"greeting": "hi"}))));
    assert_eq!(
        login.auth,
        Some(HttpAuth::Bearer {
            token: SECRET.into()
        })
    );
    assert_eq!(urls[6], "http://127.0.0.1:8080/items/42");
    let StepRequest::Exec(exec) = &requests[7] else {
        panic!("expected exec")
    };
    assert_eq!(exec.args, ["xyz", "7"]);
    assert_eq!(urls[8], "http://127.0.0.1:8080/items/42");

    let steps: Vec<(&str, bool)> = report.scenarios[5]
        .steps
        .iter()
        .map(|s| (s.id.as_str(), s.cleanup))
        .collect();
    assert_eq!(
        steps,
        [
            ("login", false),
            ("query", false),
            ("shell", false),
            ("cleanup", true)
        ]
    );
}

#[tokio::test]
async fn failure_skips_remaining_steps_but_runs_finally() {
    let suite = expanded(SUITE);
    let driver = MockDriver::new(|request, call| {
        if url(request).ends_with("/health") {
            return Ok(http_json(503, json!({})));
        }
        let is_get = matches!(request, StepRequest::Http(h) if h.method == HttpMethod::Get);
        if is_get && url(request).ends_with("/items/42") {
            return Err(SmokeyError::Driver {
                driver: "http",
                message: format!("connection refused using {SECRET}"),
            });
        }
        chain_handler(request, call)
    });
    let redactor = Redactor::new([SECRET]);
    let report = run_suite(&suite, &driver, &redactor).await;
    assert!(!report.passed());
    assert_eq!(report.failed_count(), 2);
    let health = &report.scenarios[0].steps[0];
    assert_eq!(
        (health.attempts, health.failures[0].check.as_str()),
        (1, "status")
    );

    let chain = &report.scenarios[5];
    let outcomes: Vec<Outcome> = chain.steps.iter().map(|s| s.outcome).collect();
    assert_eq!(
        outcomes,
        [
            Outcome::Passed,
            Outcome::Failed,
            Outcome::Skipped,
            Outcome::Passed
        ]
    );
    let driver_failure = &chain.steps[1].failures[0];
    assert_eq!(driver_failure.check, "driver");
    assert!(!driver_failure.observed.contains("s3cr3t"));
    assert!(driver_failure.observed.contains("***"));
}

#[tokio::test]
async fn retries_until_success_and_reports_attempts() {
    let yaml = r#"
apiVersion: smokey.dev/v1
kind: Suite
name: retry
profiles: { local: { retries: { attempts: 3 } } }
scenarios:
  - id: ready
    http: { url: "http://x/ready" }
    expect: { status: 200 }
"#;
    let suite = expanded(yaml);
    let driver =
        MockDriver::new(|_, call| Ok(http_json(if call < 2 { 503 } else { 200 }, json!({}))));
    let report = run_suite(&suite, &driver, &Redactor::default()).await;
    assert!(report.passed());
    assert_eq!(report.scenarios[0].steps[0].attempts, 3);
}

/// The first call leaves 20.5 ms of a 250 ms poll budget, so the 20 ms sleep lands on the
/// deadline; a second attempt would start with a 0 ms budget.
struct SlowFirstPoll(Mutex<Vec<u64>>);

#[async_trait]
impl StepDriver for SlowFirstPoll {
    async fn execute(&self, request: &StepRequest) -> Result<StepResponse, SmokeyError> {
        let StepRequest::Http(http) = request else {
            panic!("expected http")
        };
        let first = {
            let mut budgets = self.0.lock().expect("lock");
            budgets.push(http.timeout_ms);
            budgets.len() == 1
        };
        if first {
            tokio::time::advance(std::time::Duration::from_micros(229_500)).await;
        }
        Ok(http_json(200, json!({ "state": "pending" })))
    }
}

#[tokio::test(start_paused = true)]
async fn poll_never_starts_an_attempt_with_a_zero_budget() {
    let yaml = r#"
apiVersion: smokey.dev/v1
kind: Suite
name: poll
profiles: { local: {} }
scenarios:
  - id: job
    http: { url: "http://x/jobs/1" }
    poll: { interval_ms: 20, timeout_ms: 250 }
    expect: { json_equals: { "$.state": done } }
"#;
    let driver = SlowFirstPoll(Mutex::new(Vec::new()));
    let report = run_suite(&expanded(yaml), &driver, &Redactor::default()).await;
    let step = &report.scenarios[0].steps[0];
    assert_eq!(*driver.0.lock().expect("lock"), [250]);
    assert_eq!(step.attempts, 1);
    let checks: Vec<&str> = step.failures.iter().map(|f| f.check.as_str()).collect();
    assert_eq!(checks, ["json_equals:$.state", "poll"]);
}

#[tokio::test]
async fn template_errors_fail_without_retry() {
    let yaml = r#"
apiVersion: smokey.dev/v1
kind: Suite
name: tmpl
profiles: { local: { retries: { attempts: 5 } } }
scenarios:
  - id: bad
    http: { url: "{{ vars.nope }}" }
"#;
    let suite = expanded(yaml);
    let driver = MockDriver::new(|_, _| Ok(StepResponse::default()));
    let report = run_suite(&suite, &driver, &Redactor::default()).await;
    let step = &report.scenarios[0].steps[0];
    assert_eq!((step.outcome, step.attempts), (Outcome::Failed, 1));
    assert_eq!(step.failures[0].check, "template");
    assert!(driver.requests().is_empty());
}

fn suite_with(extra: &str) -> String {
    format!("apiVersion: smokey.dev/v1\nkind: Suite\nname: t\n{extra}")
}

#[test]
fn rejects_invalid_suites_with_clear_errors() {
    let one = "scenarios:\n  - id: a\n    http: { url: x }\n";
    let cases: Vec<(String, &str)> = vec![
        (
            "scenarios:\n  - id: a\n    http: { url: x, metod: GET }\n".into(),
            "metod",
        ),
        (format!("{one}    expct: {{}}\n"), "expct"),
        ("scenarios:\n  - id: a\n".into(), "must declare `steps`"),
        (format!("{one}    exec: {{ command: y }}\n"), "exactly one"),
        (
            "scenarios:\n  - id: a\n    use: nope\n".into(),
            "unknown widget",
        ),
        (
            format!("{one}  - id: a\n    http: {{ url: x }}\n"),
            "duplicate scenario",
        ),
        (
            format!("{one}    extract: {{ v: 'xml:/a' }}\n"),
            "invalid extractor",
        ),
        (
            format!("{one}    expect: {{ body_matches: '(' }}\n"),
            "invalid regex",
        ),
        (
            format!("{one}    expect: {{ status: 'abc' }}\n"),
            "status range",
        ),
        (format!("{one}    matrix: {{ k: [] }}\n"), "no values"),
        (
            "scenarios:\n  - id: a\n    steps:\n      - http: { url: x }\n".into(),
            "needs an `id`",
        ),
        (
            format!("profiles: {{ p: {{ secrets: {{ t: 'TOKEN' }} }} }}\n{one}"),
            "env:VAR_NAME",
        ),
        ("scenarios: []\n".into(), "at least one scenario"),
        (format!("bogus: 1\n{one}"), "bogus"),
        (
            "scenarios:\n  - id: a\n    http: { url: x, endpoint: api }\n".into(),
            "exactly one of `url` or `endpoint`",
        ),
        (
            "scenarios:\n  - id: a\n    http: { url: x, path: /y }\n".into(),
            "`path` requires `endpoint`",
        ),
        (
            "scenarios:\n  - id: a\n    mcp: { method: tools/list }\n".into(),
            "exactly one of `transport` or `endpoint`",
        ),
        (
            format!("{one}    poll: {{ interval_ms: 0, timeout_ms: 10 }}\n"),
            "greater than 0",
        ),
        (
            format!(
                "{one}    poll: {{ interval_ms: 5, timeout_ms: 9 }}\n    retries: {{ attempts: 2 }}\n"
            ),
            "both `poll` and `retries`",
        ),
        (
            format!("setup:\n  - http: {{ url: x }}\n{one}"),
            "setup: every chained step needs an `id`",
        ),
        (
            "scenarios:\n  - id: a\n    steps: [{ id: s, http: { url: x } }]\n    cleanup: { id: c, http: { url: y } }\n".into(),
            r#"inline step fields ["cleanup"]"#,
        ),
        (
            format!("profiles: {{ p: {{ fstop: {{ pack: ./pack.yaml, clean: true }} }} }}\n{one}"),
            "fstop.clean: true requires fstop.teardown: true",
        ),
        (
            format!("{one}    retries: {{ attempts: 0 }}\n"),
            "retries.attempts must be at least 1",
        ),
    ];
    for (body, needle) in &cases {
        let err = parse_suite(&suite_with(body)).expect_err(body);
        assert!(
            matches!(err, SmokeyError::Parse(_) | SmokeyError::Validation(_)),
            "{body}: {err:?}"
        );
        assert!(err.to_string().contains(needle), "{body}: {err}");
    }
    let wrong_version = "apiVersion: smokey.dev/v2\nkind: Suite\nname: t\nscenarios: []\n";
    assert!(matches!(
        parse_suite(wrong_version),
        Err(SmokeyError::Validation(_))
    ));
}

#[test]
fn widgets_are_flat_and_require_params() {
    let expand = |body: &str| -> Result<ExpandedSuite, SmokeyError> {
        let suite = parse_suite(&suite_with(&format!("profiles: {{ local: {{}} }}\n{body}")))?;
        let profile = resolve_profile(&suite, "local", &lookup)?;
        expand_suite(&suite, &profile)
    };
    let nested =
        "widgets:\n  a: { http: { url: x } }\n  b: { use: a }\nscenarios:\n  - id: s\n    use: b\n";
    let err = expand(nested).expect_err("nested widget");
    assert!(
        matches!(&err, SmokeyError::Validation(m) if m.contains("widget 'b': widgets are flat")),
        "{err}"
    );
    let cases = [
        (
            "widgets:\n  w: { params: { p: null }, http: { url: '{{ p }}' } }\nscenarios:\n  - id: s\n    use: w\n",
            "requires parameter 'p'",
        ),
        (
            "widgets:\n  w: { http: { url: x } }\nscenarios:\n  - id: s\n    use: w\n    with: { q: 1 }\n",
            "no parameter 'q'",
        ),
        (
            "widgets:\n  w: { http: { url: '{{ q }}' } }\nscenarios:\n  - id: s\n    use: w\n",
            "undeclared parameter 'q'",
        ),
    ];
    for (body, needle) in cases {
        let err = expand(body).expect_err(needle);
        assert!(err.to_string().contains(needle), "{err}");
    }

    // Nested widget: defaults, typed params, caller overrides, and expectation merging.
    let suite = expanded(SUITE);
    let query = &suite.scenarios[5].steps[1];
    let Action::Http(http) = &query.action else {
        panic!("expected http")
    };
    assert_eq!(
        http.url.as_deref(),
        Some("{{ vars.base_url }}/items/{{ steps.login.id }}")
    );
    assert_eq!(query.expect.status, Some(StatusExpect::Code(200)));
    assert!(query.expect.headers.contains_key("X-Trace"));
    assert!(query.expect.json_equals.contains_key("$.id"));
}

#[test]
fn resolves_profiles_and_fails_closed_on_missing_secrets() {
    let suite = parse_suite(SUITE).expect("suite");
    assert!(matches!(
        resolve_profile(&suite, "prod", &lookup),
        Err(SmokeyError::MissingProfile(_))
    ));
    let empty = |_: &str| Some(String::new());
    assert!(matches!(
        resolve_profile(&suite, "local", &empty),
        Err(SmokeyError::MissingSecret { .. })
    ));
    let profile = resolve_profile(&suite, "local", &lookup).expect("profile");
    assert_eq!(profile.vars["greeting"], "hi");
    assert_eq!(profile.timeout_ms, 2000);
    assert_eq!(profile.redactor().scrub(SECRET), "***");
    assert!(!format!("{profile:?}").contains("s3cr3t"));
}

fn checks(expect_yaml: &str, response: &StepResponse) -> Vec<String> {
    let expect: Expect = serde_yaml_ng::from_str(expect_yaml).expect("expect yaml");
    evaluate(&expect, response)
        .into_iter()
        .map(|f| f.check)
        .collect()
}

#[test]
fn evaluates_every_assertion_operator() {
    let mut response = http_json(
        201,
        json!({"result": {"tools": [{"name": "search", "x": 1}], "msg": "hello world", "n": 3}}),
    );
    response.headers.insert("X-Id".into(), "abc-123".into());
    response.headers.insert(
        "Content-Type".into(),
        "application/json; charset=utf-8".into(),
    );
    response.exit_code = Some(0);
    let passing = r#"
status: [200, 201]
exit_code: 0
headers:
  x-id: abc-123
  X-ID: { present: true, contains: "abc", matches: "^abc-\\d+$" }
  X-None: { present: false }
content_type: application/json
json_paths_present: ["$.result.tools[0].name"]
json_equals: { "$.result.n": 3 }
json_contains: { "$.result.tools": { name: search }, "$.result.msg": world }
body_contains: hello
body_matches: "\"n\":\\s*3"
stderr_empty: true
jsonrpc: result
max_latency_ms: 10
"#;
    assert_eq!(checks(passing, &response), Vec::<String>::new());
    assert!(checks("status: 2xx", &response).is_empty());

    let failing = r#"
status: 200
exit_code: 1
headers: { X-Id: nope, X-Missing: { present: true }, X-None: { contains: z } }
content_type: text/html
json_paths_present: ["$.missing"]
json_equals: { "$.result.n": "3" }
json_contains: { "$.result.tools": { name: other }, "$.result.msg": planet }
body_contains: absent
body_matches: "^zzz"
stderr_empty: false
stderr_contains: boom
jsonrpc: error
max_latency_ms: 1
"#;
    assert_eq!(
        checks(failing, &response),
        [
            "status",
            "exit_code",
            "header:X-Id",
            "header:X-Missing",
            "header:X-None",
            "content_type",
            "json_paths_present:$.missing",
            "json_equals:$.result.n",
            "json_contains:$.result.msg",
            "json_contains:$.result.tools",
            "body_contains",
            "body_matches",
            "stderr_empty",
            "stderr_contains",
            "jsonrpc",
            "max_latency_ms",
        ]
    );
    let expect: Expect = serde_yaml_ng::from_str("status: 200").expect("yaml");
    let diag = &evaluate(&expect, &response)[0];
    assert_eq!(
        (diag.expected.as_str(), diag.observed.as_str()),
        ("200", "201")
    );
}

#[test]
fn extractors_cover_json_header_regex_and_stdout() {
    let mut response = http_json(200, json!({"a": {"b": [7]}}));
    response
        .headers
        .insert("Location".into(), "/items/9".into());
    let extractors: BTreeMap<String, Extractor> = serde_yaml_ng::from_str(
        "n: json:$.a.b[0]\nloc: header:location\nnum: regex:\\[(\\d+)\\]\nall: regex:\\d\nout: stdout\n",
    )
    .expect("extractors");
    let values = extract(&extractors, &response).expect("extract");
    assert_eq!(values["n"], json!(7));
    assert_eq!(values["loc"], json!("/items/9"));
    assert_eq!(values["num"], json!("7"));
    assert_eq!(values["all"], json!("7"));
    assert_eq!(values["out"], json!(r#"{"a":{"b":[7]}}"#));
    let missing: BTreeMap<String, Extractor> =
        serde_yaml_ng::from_str("x: json:$.nope").expect("extractors");
    let failure = extract(&missing, &response).expect_err("missing");
    assert_eq!(failure.check, "extract:x");
}

const INJECTION: &str =
    "boom\r\n##vso[task.setvariable variable=x]pwn\n::set-env name=x::y]; <tag> & \"q\" \u{7}";

async fn failing_report() -> (SuiteReport, Redactor) {
    let yaml = r#"
apiVersion: smokey.dev/v1
kind: Suite
name: report-demo
profiles:
  local:
    secrets: { token: env:SMOKEY_TOKEN }
scenarios:
  - id: ok
    http: { url: "http://x/ok" }
  - id: bad
    matrix: { region: [eu] }
    steps:
      - id: call
        http: { url: "http://x/bad", headers: { Authorization: "Bearer {{ secrets.token }}" } }
        expect: { body_contains: "expected-text" }
    finally:
      id: undo
      http: { url: "http://x/undo" }
      expect: { status: 204 }
"#;
    let suite = expanded(yaml);
    let driver = MockDriver::new(|request, _| {
        let mut response = http_json(200, json!({}));
        if url(request).ends_with("/bad") {
            response.body = format!("{INJECTION} token={SECRET}");
            response.json = None;
            response
                .headers
                .insert("Set-Cookie".into(), "session=opaque-cookie".into());
        }
        Ok(response)
    });
    let redactor = Redactor::new([SECRET]);
    (run_suite(&suite, &driver, &redactor).await, redactor)
}

#[tokio::test]
async fn reporters_render_ci_formats_safely() {
    let (report, redactor) = failing_report().await;
    assert_eq!(report.failed_count(), 1);

    let junit = render_junit(&report, &redactor);
    assert!(junit.starts_with(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites name=\"report-demo\" tests=\"2\" failures=\"1\""
    ));
    assert!(junit.contains("<testcase name=\"ok\" classname=\"report-demo\""));
    assert!(junit.contains("<testcase name=\"bad[region=eu]\""));
    assert!(junit.contains("<failure message=\"step &apos;call&apos; body_contains"));
    assert!(junit.contains("type=\"body_contains\""));
    assert!(junit.contains("<system-err>step &apos;undo&apos; (cleanup) status"));
    assert!(junit.contains("&lt;tag&gt; &amp;"));
    assert!(!junit.contains("<tag>") && !junit.contains('\u{7}'));
    assert_eq!(junit.matches("<testcase ").count(), 2);
    assert!(junit.trim_end().ends_with("</testsuites>"));

    let ado = render_ado(&report, &redactor, "suites/smoke;x].yaml");
    let ado_lines: Vec<&str> = ado.lines().collect();
    assert_eq!(ado_lines.len(), 2, "{ado}");
    assert!(ado_lines[0].starts_with(
        "##vso[task.logissue type=error;sourcepath=suites/smoke%3Bx%5D.yaml;]bad[region=eu]: step 'call'"
    ));
    assert!(ado_lines[1].starts_with("##vso[task.logissue type=warning;"));
    assert!(ado.contains("%0D%0A##vso[task.setvariable"));
    assert!(!ado.contains('\u{7}'));

    let github = render_github(&report, &redactor, "suites/smoke.yaml");
    let gh_lines: Vec<&str> = github.lines().collect();
    assert_eq!(gh_lines.len(), 2, "{github}");
    assert!(gh_lines[0].starts_with(
        "::error file=suites/smoke.yaml,title=bad[region=eu]::bad[region=eu]: step 'call'"
    ));
    assert!(gh_lines[1].starts_with("::warning file="));
    assert!(github.contains("%0D%0A##vso") && github.contains("%0A::set-env"));

    let receipt: Value = serde_json::from_str(&render_json(&report, &redactor)).expect("json");
    assert_eq!(receipt["passed"], json!(false));
    assert_eq!(
        receipt["summary"],
        json!({"total": 2, "passed": 1, "failed": 1})
    );
    assert_eq!(receipt["scenarios"][1]["matrix"], json!({"region": "eu"}));
    assert_eq!(
        receipt["scenarios"][1]["steps"][0]["failures"][0]["check"],
        "body_contains"
    );

    assert_eq!(
        render_fstop_suite(&report, &redactor),
        r#"{"passed":["ok"]}"#
    );

    let console = render_console(&report, &redactor);
    assert!(console.contains("PASS ok") && console.contains("FAIL bad[region=eu]"));
    assert!(console.contains("2 scenarios: 1 passed, 1 failed"));
}

#[tokio::test]
async fn secrets_never_appear_in_any_reporter() {
    let (report, redactor) = failing_report().await;
    let mut tampered = report.clone();
    tampered.suite = SECRET.to_string();
    tampered.profile = SECRET.to_string();
    tampered
        .endpoints
        .insert(format!("ep-{SECRET}"), format!("https://{SECRET}"));
    tampered.suite_sha256 = Some(SECRET.to_string());
    for scenario in &mut tampered.scenarios {
        scenario.id = format!("id-{SECRET}");
        scenario.outcome = Outcome::Passed;
    }
    for subject in [&report, &tampered] {
        let outputs = [
            render_console(subject, &redactor),
            render_junit(subject, &redactor),
            render_ado(subject, &redactor, SECRET),
            render_github(subject, &redactor, SECRET),
            render_json(subject, &redactor),
            render_fstop_suite(subject, &redactor),
            render_proof_json(subject, &redactor).expect("proof"),
        ];
        for output in &outputs {
            assert!(!output.contains("s3cr3t"), "secret leaked:\n{output}");
        }
        assert!(outputs[0].contains("***"));
    }
}

const MULTI: &str = r#"
apiVersion: smokey.dev/v1
kind: Suite
name: multi
defaults:
  endpoints: { api: "http://127.0.0.1:8080/" }
profiles:
  local:
    endpoints: { mcp: "http://127.0.0.1:8090", ks: "http://127.0.0.1:8091" }
    fixtures: { user: { id: 7, name: ada } }
scenarios:
  - id: cross
    steps:
      - id: api
        http: { endpoint: api, path: "/users/{{ fixture.user.id }}" }
        expect: { status: 200 }
      - id: ks
        http: { url: "{{ endpoints.ks }}/search", json: { who: "{{ fixture.user }}" } }
      - id: tools
        mcp: { endpoint: mcp, path: /mcp, method: tools/list }
      - id: legacy
        http: { url: "http://legacy/health" }
"#;

#[tokio::test]
async fn multi_endpoint_profiles_resolve_named_and_injected_endpoints() {
    let suite = parse_suite(MULTI).expect("suite");
    let injected = BTreeMap::from([("ks".to_string(), "http://127.0.0.1:9999".to_string())]);
    let profile = resolve_profile(&suite, "local", &lookup)
        .expect("profile")
        .with_endpoints(&injected);
    let expanded = expand_suite(&suite, &profile).expect("expand");
    let driver = MockDriver::new(|_, _| Ok(http_json(200, json!({"result": {}}))));
    let report = run_suite(&expanded, &driver, &Redactor::default()).await;
    assert!(report.passed(), "{report:?}");
    let requests = driver.requests();
    assert_eq!(url(&requests[0]), "http://127.0.0.1:8080/users/7");
    let StepRequest::Http(ks) = &requests[1] else {
        panic!("expected http")
    };
    assert_eq!(ks.url, "http://127.0.0.1:9999/search");
    let who = json!({"who": {"id": 7, "name": "ada"}});
    assert_eq!(ks.body, Some(HttpBody::Json(who)));
    let StepRequest::Mcp(mcp) = &requests[2] else {
        panic!("expected mcp")
    };
    assert!(matches!(
        &mcp.transport,
        McpTransport::StreamableHttp { endpoint, .. } if endpoint == "http://127.0.0.1:8090/mcp"
    ));
    assert_eq!(url(&requests[3]), "http://legacy/health");
    assert_eq!(report.endpoints["api"], "http://127.0.0.1:8080");
    assert_eq!(report.endpoints["ks"], "http://127.0.0.1:9999");

    let typo = MULTI.replace("endpoint: mcp,", "endpoint: mpc,");
    let suite = parse_suite(&typo).expect("suite");
    let profile = resolve_profile(&suite, "local", &lookup).expect("profile");
    let err = expand_suite(&suite, &profile).expect_err("unknown endpoint");
    assert!(err.to_string().contains("unknown endpoint 'mpc'"), "{err}");
}

const TEMPLATED_PATHS: &str = r#"
apiVersion: smokey.dev/v1
kind: Suite
name: templated-paths
profiles:
  local:
    endpoints:
      api: "http://127.0.0.1:8080"
      mcp: "http://127.0.0.1:8090"
      based: "https://example.invalid/api"
      slashed: "http://127.0.0.1:8081/"
    fixtures: { item: foo }
widgets:
  get-item:
    params: { api_path: null }
    http: { endpoint: api, path: "{{ api_path }}" }
scenarios:
  - id: direct
    matrix: { api_prefix: [/items, /v2/items] }
    http: { endpoint: api, path: "{{ matrix.api_prefix }}/{{ fixture.item }}" }
  - id: widget
    matrix: { api_prefix: [/items, /v2/items] }
    use: get-item
    with: { api_path: "{{ matrix.api_prefix }}/{{ fixture.item }}" }
  - id: mcp
    matrix: { mcp_path: [/v2/mcp] }
    mcp: { endpoint: mcp, path: "{{ matrix.mcp_path }}", method: tools/list }
  - id: base-path
    matrix: { p: [/mcp] }
    http: { endpoint: based, path: "{{ matrix.p }}" }
  - id: empty
    matrix: { p: [""] }
    steps:
      - id: bare
        http: { endpoint: api, path: "{{ matrix.p }}" }
      - id: trailing
        http: { endpoint: slashed, path: "{{ matrix.p }}" }
  - id: literal
    http: { endpoint: api, path: /health }
"#;

#[tokio::test]
async fn templated_paths_join_endpoints_after_interpolation_without_double_slashes() {
    let expanded = expanded(TEMPLATED_PATHS);
    let driver = MockDriver::new(|_, _| Ok(http_json(200, json!({"result": {}}))));
    let report = run_suite(&expanded, &driver, &Redactor::default()).await;
    assert!(report.passed(), "{report:?}");
    let targets: Vec<String> = driver
        .requests()
        .iter()
        .map(|request| match request {
            StepRequest::Http(http) => http.url.clone(),
            StepRequest::Mcp(McpRequest {
                transport: McpTransport::StreamableHttp { endpoint, .. },
                ..
            }) => endpoint.clone(),
            other => panic!("unexpected request {other:?}"),
        })
        .collect();
    assert_eq!(
        targets,
        [
            "http://127.0.0.1:8080/items/foo",
            "http://127.0.0.1:8080/v2/items/foo",
            "http://127.0.0.1:8080/items/foo",
            "http://127.0.0.1:8080/v2/items/foo",
            "http://127.0.0.1:8090/v2/mcp",
            "https://example.invalid/api/mcp",
            "http://127.0.0.1:8080",
            "http://127.0.0.1:8081/",
            "http://127.0.0.1:8080/health",
        ]
    );
}

#[test]
fn validate_all_profiles_reports_fixture_endpoint_and_var_drift() {
    let yaml = r#"
apiVersion: smokey.dev/v1
kind: Suite
name: drift
require_vars: [tenant]
defaults:
  endpoints: { api: "http://127.0.0.1:8080" }
setup:
  - id: seed
    http: { method: POST, endpoint: api, path: /seed, json: "{{ fixture.seed }}" }
profiles:
  local:
    vars: { tenant: t1 }
    endpoints: { ks: "http://127.0.0.1:8091" }
    fixtures: { user: u1, seed: { n: 1 } }
  pubdev:
    run_setup: false
    fixtures: {}
  fstop-dev:
    fstop: { pack: ./fstop/pack.yaml, endpoint_var: tenant }
    fixtures: { user: u2, seed: { n: 2 } }
scenarios:
  - id: lookup
    http: { url: "{{ endpoints.ks }}/users/{{ fixture.user }}" }
"#;
    let suite = parse_suite(yaml).expect("suite");
    let err = validate_all_profiles(&suite).expect_err("pubdev drifts");
    assert!(matches!(err, SmokeyError::Validation(_)));
    let message = err.to_string();
    assert!(
        message.contains(
            r#"profile 'pubdev' is missing fixture(s) ["user"], endpoint(s) ["ks"], require_vars ["tenant"]"#
        ),
        "{message}"
    );
    // run_setup: false skips setup-only references; FSTOP profiles discover endpoints.
    assert!(
        !message.contains("seed") && !message.contains("'local'"),
        "{message}"
    );
    assert!(!message.contains("fstop-dev"), "{message}");

    let fixed = yaml.replace(
        "    fixtures: {}\n",
        "    vars: { tenant: t2 }\n    endpoints: { ks: \"https://ks.example\" }\n    fixtures: { user: u3 }\n",
    );
    validate_all_profiles(&parse_suite(&fixed).expect("suite")).expect("no drift");
    let local_drift = fixed.replace("seed: { n: 1 }", "other: 1");
    let err = validate_all_profiles(&parse_suite(&local_drift).expect("suite")).expect_err("seed");
    assert!(
        err.to_string()
            .contains(r#"profile 'local' is missing fixture(s) ["seed"]"#)
    );
}

const LIFECYCLE: &str = r#"
apiVersion: smokey.dev/v1
kind: Suite
name: lifecycle
setup:
  - id: seed
    http: { method: POST, url: "http://x/seed" }
    expect: { status: 200 }
    extract: { item: json:$.id }
teardown:
  - id: purge
    http: { method: DELETE, url: "http://x/purge" }
  - id: after
    http: { url: "http://x/after" }
profiles:
  local: { fixtures: { item: 42 } }
  prod: { run_setup: false, fixtures: { item: 42 } }
scenarios:
  - id: read
    tags: [smoke]
    steps:
      - id: get
        http: { url: "http://x/items/{{ fixture.item }}" }
        extract: { name: json:$.name }
  - id: isolated
    http: { url: "http://x/name/{{ steps.get.name }}" }
  - id: plain
    tags: [smoke, fast]
    http: { url: "http://x/plain" }
  - id: setup-leak
    http: { url: "http://x/{{ setup.seed.item }}" }
"#;

fn lifecycle_handler(request: &StepRequest, _: usize) -> Result<StepResponse, SmokeyError> {
    let is_delete = matches!(request, StepRequest::Http(h) if h.method == HttpMethod::Delete);
    if is_delete {
        return Err(SmokeyError::Driver {
            driver: "http",
            message: "purge refused".into(),
        });
    }
    Ok(http_json(200, json!({"id": 42, "name": "widget"})))
}

#[tokio::test]
async fn setup_runs_before_scenarios_and_teardown_is_best_effort() {
    let driver = MockDriver::new(lifecycle_handler);
    let report = run_suite(&expanded(LIFECYCLE), &driver, &Redactor::default()).await;
    let urls: Vec<String> = driver
        .requests()
        .iter()
        .map(|r| url(r).to_string())
        .collect();
    assert_eq!(
        urls,
        [
            "http://x/seed",
            "http://x/items/42",
            "http://x/plain",
            "http://x/purge",
            "http://x/after"
        ]
    );
    // Neither other scenarios' extractions nor setup extractions reach a scenario.
    let isolated = &report.scenarios[1].steps[0];
    assert_eq!(isolated.failures[0].check, "template");
    let leak = &report.scenarios[3].steps[0].failures[0];
    assert_eq!(leak.check, "template");
    assert!(
        leak.observed
            .contains("unknown placeholder 'setup.seed.item'"),
        "{leak:?}"
    );
    assert_eq!(report.setup[0].outcome, Outcome::Passed);
    let teardown: Vec<Outcome> = report.teardown.iter().map(|s| s.outcome).collect();
    assert_eq!(teardown, [Outcome::Failed, Outcome::Passed]);
    let console = render_console(&report, &Redactor::default());
    assert!(
        console.contains("teardown step 'purge' driver"),
        "{console}"
    );
    let github = render_github(&report, &Redactor::default(), "s.yaml");
    assert!(github.contains("::warning file=s.yaml,title=(teardown)::teardown: step 'purge'"));

    let driver = MockDriver::new(lifecycle_handler);
    let prod = run_suite(
        &expanded_for(LIFECYCLE, "prod"),
        &driver,
        &Redactor::default(),
    )
    .await;
    assert!(prod.setup.is_empty() && prod.teardown.is_empty());
    assert!(driver.requests().iter().all(|r| url(r) != "http://x/seed"));
    assert_eq!(prod.scenarios[2].outcome, Outcome::Passed);
}

#[tokio::test]
async fn failed_setup_blocks_every_scenario_but_still_tears_down() {
    let driver = MockDriver::new(|request, call| {
        if url(request).ends_with("/seed") {
            return Ok(http_json(500, json!({})));
        }
        lifecycle_handler(request, call)
    });
    let redactor = Redactor::default();
    let report = run_suite(&expanded(LIFECYCLE), &driver, &redactor).await;
    assert!(!report.passed());
    assert_eq!(report.failed_count(), 4);
    let first = &report.scenarios[0];
    assert_eq!(first.steps[0].id, "(setup)");
    assert_eq!(first.steps[1].outcome, Outcome::Skipped);
    assert_eq!(render_fstop_suite(&report, &redactor), r#"{"passed":[]}"#);
    assert_eq!(report.teardown.len(), 2);
    assert_eq!(report.teardown[0].failures[0].check, "driver");
    let urls: Vec<String> = driver
        .requests()
        .iter()
        .map(|r| url(r).to_string())
        .collect();
    assert_eq!(urls, ["http://x/seed", "http://x/purge", "http://x/after"]);
}

const POLL: &str = r#"
apiVersion: smokey.dev/v1
kind: Suite
name: poll
profiles: { local: {} }
scenarios:
  - id: job
    http: { url: "http://x/job" }
    poll: { interval_ms: INTERVAL, timeout_ms: TIMEOUT }
    expect: { status: 200, json_equals: { "$.state": done } }
"#;

fn poll_suite(interval: u64, timeout: u64) -> ExpandedSuite {
    expanded(
        &POLL
            .replace("INTERVAL", &interval.to_string())
            .replace("TIMEOUT", &timeout.to_string()),
    )
}

#[tokio::test]
async fn poll_retries_until_expectations_pass() {
    let driver = MockDriver::new(|_, call| {
        let state = if call < 2 { "pending" } else { "done" };
        Ok(http_json(200, json!({ "state": state })))
    });
    let report = run_suite(&poll_suite(5, 10_000), &driver, &Redactor::default()).await;
    let step = &report.scenarios[0].steps[0];
    assert_eq!((step.outcome, step.attempts), (Outcome::Passed, 3));
    let passed: Vec<bool> = step.trace.iter().map(|t| t.passed).collect();
    assert_eq!(passed, [false, false, true]);
    assert_eq!(step.trace[0].failures[0].check, "json_equals:$.state");
    assert!(step.assertions.iter().all(|a| a.passed));
}

#[tokio::test]
async fn poll_times_out_deterministically_with_attempt_history() {
    let driver = MockDriver::new(|_, _| Ok(http_json(202, json!({ "state": "pending" }))));
    let report = run_suite(&poll_suite(20, 200), &driver, &Redactor::default()).await;
    let step = &report.scenarios[0].steps[0];
    assert_eq!(step.outcome, Outcome::Failed);
    assert!(
        (2..=10).contains(&step.attempts),
        "attempts {}",
        step.attempts
    );
    assert_eq!(step.trace.len(), step.attempts as usize);
    assert_eq!(driver.requests().len(), step.attempts as usize);
    assert!(
        step.trace
            .iter()
            .all(|t| !t.passed && t.status == Some(202))
    );
    assert!(step.duration_ms < 2_000, "bounded: {} ms", step.duration_ms);
    let checks: Vec<&str> = step.failures.iter().map(|f| f.check.as_str()).collect();
    assert_eq!(checks, ["status", "json_equals:$.state", "poll"]);
    assert!(step.failures[2].observed.contains("attempts"));
}

#[tokio::test]
async fn tag_filter_and_seeded_shuffle_are_deterministic() {
    let suite = expanded(SUITE);
    let redactor = Redactor::new([SECRET]);
    let tagged = RunOptions {
        tags: vec!["chain".into()],
        ..RunOptions::default()
    };
    let driver = MockDriver::new(chain_handler);
    let report = run_suite_with(&suite, &driver, &redactor, &tagged)
        .await
        .expect("tagged run");
    let ids: Vec<&str> = report.scenarios.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["chain"]);

    let typo = RunOptions {
        tags: vec!["smok".into()],
        ..RunOptions::default()
    };
    let driver = MockDriver::new(chain_handler);
    let err = run_suite_with(&suite, &driver, &redactor, &typo)
        .await
        .expect_err("zero matches");
    assert!(
        matches!(&err, SmokeyError::Validation(m) if m.contains("smok")),
        "{err}"
    );
    assert!(driver.requests().is_empty());

    let declared: Vec<String> = suite.scenarios.iter().map(|s| s.id.clone()).collect();
    let mut orders = Vec::new();
    for seed in [7, 7, 8, 9, 10] {
        let options = RunOptions {
            shuffle_seed: Some(seed),
            ..RunOptions::default()
        };
        let driver = MockDriver::new(chain_handler);
        let report = run_suite_with(&suite, &driver, &redactor, &options)
            .await
            .expect("shuffled run");
        assert!(report.passed());
        let reported: Vec<String> = report.scenarios.iter().map(|s| s.id.clone()).collect();
        assert_eq!(reported, declared, "reports keep declared order");
        let mut sorted = report.execution_order.clone();
        sorted.sort();
        let mut expected = declared.clone();
        expected.sort();
        assert_eq!(sorted, expected);
        let fstop: Value =
            serde_json::from_str(&render_fstop_suite(&report, &redactor)).expect("json");
        assert_eq!(fstop["passed"], json!(declared));
        orders.push(report.execution_order);
    }
    assert_eq!(orders[0], orders[1], "same seed, same order");
    assert!(orders.iter().any(|order| *order != declared));
}

#[tokio::test]
async fn proof_receipt_is_canonical_structured_and_redacted() {
    let (mut report, redactor) = failing_report().await;
    report.suite_sha256 = Some(sha256_hex(b"suite source"));
    let text = render_proof_json(&report, &redactor).expect("proof");
    assert!(
        text.starts_with(r#"{"duration_ms":"#),
        "keys are sorted: {text}"
    );
    assert!(!text.contains("s3cr3t") && !text.contains("opaque-cookie"));
    let proof: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(proof["schema"], PROOF_SCHEMA);
    assert_eq!(proof["verdict"], "failed");
    assert_eq!(proof["suite_name"], "report-demo");
    assert_eq!(proof["profile"], "local");
    assert_eq!(proof["smokey_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(proof["suite_sha256"], sha256_hex(b"suite source"));
    assert_eq!(
        proof["summary"],
        json!({"total": 2, "passed": 1, "failed": 1})
    );
    assert!(proof["started_at_ms"].as_u64().is_some_and(|ms| ms > 0));

    let call = &proof["scenarios"][1]["steps"][0];
    assert_eq!(call["request_summary"], "GET http://x");
    assert_eq!(call["status"], 200);
    assert_eq!(call["latency_ms"], 5);
    let body = format!("{INJECTION} token={SECRET}");
    // Digest of the redacted body, so it can never confirm a guessed secret.
    assert_eq!(
        call["body_sha256"],
        sha256_hex(redactor.scrub(&body).as_bytes())
    );
    assert_ne!(call["body_sha256"], sha256_hex(body.as_bytes()));
    assert_eq!(call["attempts"]["count"], 1);
    assert_eq!(call["attempts"]["trace"][0]["passed"], false);
    assert_eq!(call["assertions"][0]["check"], "body_contains");
    assert_eq!(call["assertions"][0]["passed"], false);
    assert_eq!(call["assertions"][0]["expected"], "\"expected-text\"");
    let context = &call["failure_context"];
    assert_eq!(context["headers"]["Set-Cookie"], "***");
    assert_eq!(context["headers"]["Content-Type"], "application/json");
    let snippet = context["body_snippet"].as_str().expect("snippet");
    assert!(snippet.contains("token=***"), "{snippet}");

    let ok = &proof["scenarios"][0]["steps"][0];
    assert_eq!(ok["outcome"], "passed");
    assert_eq!(ok["failure_context"], Value::Null);
    assert_eq!(proof["scenarios"][1]["steps"][1]["cleanup"], true);
}

#[test]
fn validate_all_profiles_enforces_lifecycle_poll_and_retry_bounds() {
    let yaml = suite_with(
        "profiles:\n  dev: { fstop: { pack: ./pack.yaml, teardown: true, clean: true } }\nscenarios:\n  - id: a\n    http: { url: x }\n    poll: { interval_ms: 5, timeout_ms: 50 }\n",
    );
    let parsed = parse_suite(&yaml).expect("suite");
    validate_all_profiles(&parsed).expect("valid");
    let mut unsafe_clean = parsed.clone();
    if let Some(fstop) = unsafe_clean
        .profiles
        .get_mut("dev")
        .and_then(|p| p.fstop.as_mut())
    {
        fstop.teardown = false;
    }
    let err = validate_all_profiles(&unsafe_clean).expect_err("clean without teardown");
    assert!(
        err.to_string()
            .contains("fstop.clean: true requires fstop.teardown: true")
    );
    let mut zero_poll = parsed.clone();
    if let Some(poll) = zero_poll.scenarios[0].steps[0].poll.as_mut() {
        poll.timeout_ms = 0;
    }
    let err = validate_all_profiles(&zero_poll).expect_err("zero poll");
    assert!(err.to_string().contains("greater than 0"), "{err}");
}

#[tokio::test]
async fn retry_filters_only_retry_matching_failures() {
    let run = |retries: &'static str| async move {
        let yaml = format!(
            "apiVersion: smokey.dev/v1\nkind: Suite\nname: r\nprofiles: {{ local: {{}} }}\nscenarios:\n  - id: s\n    http: {{ url: 'http://x/s' }}\n    expect: {{ status: 200 }}\n{retries}"
        );
        let driver = MockDriver::new(|_, call| match call {
            0 => Err(SmokeyError::Driver {
                driver: "http",
                message: "reset".into(),
            }),
            1 => Ok(http_json(503, json!({}))),
            2 => Ok(http_json(500, json!({}))),
            _ => Ok(http_json(200, json!({}))),
        });
        let report = run_suite(&expanded(&yaml), &driver, &Redactor::default()).await;
        let step = report.scenarios[0].steps[0].clone();
        (step.outcome, step.attempts)
    };
    // Omitted policy: a single attempt.
    assert_eq!(run("").await, (Outcome::Failed, 1));
    // Unfiltered policy retries every failure.
    assert_eq!(
        run("    retries: { attempts: 4 }\n").await,
        (Outcome::Passed, 4)
    );
    // Status-only filter does not retry transport errors.
    assert_eq!(
        run("    retries: { attempts: 4, on_status: [503] }\n").await,
        (Outcome::Failed, 1)
    );
    // Transport + 503 retries, but a 500 is not retryable.
    assert_eq!(
        run("    retries: { attempts: 4, on_status: [503], on_transport_error: true }\n").await,
        (Outcome::Failed, 3)
    );
}

const DISCOVERY: &str = r#"
apiVersion: smokey.dev/v1
kind: Suite
name: catalog
profiles:
  fstop:
    fstop: { pack: ./fstop/pack.yaml, teardown: true }
    secrets: { token: env:SMOKEY_LIST_NEVER_SET }
  production:
    run_setup: false
    endpoints: { api: "https://api.example", mcp: "https://mcp.example" }
    secrets: { token: env:SMOKEY_LIST_NEVER_SET }
widgets:
  mcp-search:
    params: { query: null }
    mcp:
      endpoint: mcp
      path: /mcp
      method: tools/call
      tool: search
      params: { query: "{{ query }}", locale: "{{ matrix.locale }}" }
setup:
  - id: seed
    http: { method: POST, endpoint: seeder, json: "{{ fixture.seed_doc }}" }
scenarios:
  - id: search-matrix
    tags: [smoke]
    matrix: { locale: [en-us, de-de], query: [rust] }
    use: mcp-search
    with: { query: "{{ matrix.query }}" }
  - id: item-visible
    title: Item visible via API and MCP
    tags: [probe]
    steps:
      - id: api-get
        http:
          endpoint: api
          path: "/items/{{ fixture.item_id }}"
          headers: { Authorization: "Bearer {{ secrets.token }}" }
      - id: mcp-check
        use: mcp-search
        with: { query: "{{ fixture.item_id }}" }
  - id: job
    description: Async job completes
    kind: proof
    http: { url: "{{ endpoints.api }}/jobs" }
    poll: { interval_ms: 10, timeout_ms: 100 }
  - id: cli
    exec: { command: echo }
"#;

#[test]
fn list_suite_describes_expanded_scenarios_offline_without_secrets() {
    let suite = parse_suite(DISCOVERY).expect("suite");
    // Runs cannot resolve the secret, yet discovery never touches it.
    assert!(matches!(
        resolve_profile(&suite, "production", &|_: &str| None),
        Err(SmokeyError::MissingSecret { .. })
    ));
    let list = list_suite(&suite, Some("production")).expect("list");
    let doc = serde_json::to_value(&list).expect("json");
    assert_eq!(doc["schema"], LIST_SCHEMA);
    assert_eq!(doc["suite"], "catalog");
    assert_eq!(doc["profile"], "production");
    // `run_setup: false` drops setup-only requirements (`seeder`, `seed_doc`).
    assert_eq!(doc["required_endpoints"], json!(["api", "mcp"]));
    assert_eq!(doc["required_fixtures"], json!(["item_id"]));
    let ids: Vec<&str> = list.scenarios.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "search-matrix[locale=en-us,query=rust]",
            "search-matrix[locale=de-de,query=rust]",
            "item-visible",
            "job",
            "cli"
        ]
    );
    assert_eq!(
        doc["scenarios"][0],
        json!({
            "id": "search-matrix[locale=en-us,query=rust]",
            "base_id": "search-matrix",
            "title": "search-matrix",
            "kind": "smoke",
            "tags": ["smoke"],
            "endpoints": ["mcp"],
            "steps": [{"id": "search-matrix", "protocol": "mcp", "endpoint": "mcp"}]
        })
    );
    let item = &doc["scenarios"][2];
    assert_eq!(item["title"], "Item visible via API and MCP");
    assert_eq!(item["kind"], "scenario");
    assert_eq!(item["endpoints"], json!(["api", "mcp"]));
    assert_eq!(item["steps"][0]["protocol"], "http");
    assert_eq!(item["steps"][0]["endpoint"], "api");
    let job = &doc["scenarios"][3];
    assert_eq!(
        (job["title"].as_str(), job["kind"].as_str()),
        (Some("Async job completes"), Some("proof"))
    );
    assert_eq!(job["steps"][0]["endpoint"], "api");
    let cli = &doc["scenarios"][4];
    assert_eq!(cli["kind"], "smoke");
    assert_eq!(
        cli["steps"][0],
        json!({"id": "cli", "protocol": "exec", "endpoint": null})
    );
    assert!(!doc.to_string().contains("SMOKEY_LIST_NEVER_SET"));

    // Setup runs for the fstop profile, so its endpoint and fixture become requirements.
    let fstop = list_suite(&suite, Some("fstop")).expect("list");
    assert_eq!(fstop.required_endpoints, ["api", "mcp", "seeder"]);
    assert_eq!(fstop.required_fixtures, ["item_id", "seed_doc"]);
    assert_eq!(list_suite(&suite, None).expect("list").profile, None);
    assert!(matches!(
        list_suite(&suite, Some("nope")),
        Err(SmokeyError::MissingProfile(_))
    ));
    let poll_kind = DISCOVERY.replace("    kind: proof\n", "");
    let inferred = list_suite(&parse_suite(&poll_kind).expect("suite"), None).expect("list");
    assert_eq!(inferred.scenarios[3].kind, ScenarioKind::Scenario);
}

#[tokio::test]
async fn scenario_selectors_match_exact_or_base_ids() {
    let suite = expanded(SUITE);
    let redactor = Redactor::new([SECRET]);
    let select = |scenarios: &[&str], tags: &[&str]| RunOptions {
        scenarios: scenarios.iter().map(|s| s.to_string()).collect(),
        tags: tags.iter().map(|s| s.to_string()).collect(),
        ..RunOptions::default()
    };
    let ids = |report: &SuiteReport| -> Vec<String> {
        report.scenarios.iter().map(|s| s.id.clone()).collect()
    };
    let run = |options: RunOptions| {
        let suite = suite.clone();
        let redactor = redactor.clone();
        async move {
            let driver = MockDriver::new(chain_handler);
            run_suite_with(&suite, &driver, &redactor, &options).await
        }
    };
    let exact = run(select(&["search[locale=de-de,page=2]"], &[]))
        .await
        .expect("exact");
    assert_eq!(ids(&exact), ["search[locale=de-de,page=2]"]);
    let base = run(select(&["search", "health"], &[])).await.expect("base");
    assert_eq!(ids(&base).len(), 5);
    assert_eq!(ids(&base)[0], "health");
    let composed = run(select(&["health", "chain"], &["chain"]))
        .await
        .expect("composed");
    assert_eq!(ids(&composed), ["chain"]);
    let err = run(select(&["health", "helth"], &[]))
        .await
        .expect_err("typo");
    assert!(
        matches!(&err, SmokeyError::Validation(m) if m.contains(r#"selector(s) ["helth"]"#)),
        "{err}"
    );
    let err = run(select(&["search"], &["chain"]))
        .await
        .expect_err("empty intersection");
    assert!(matches!(err, SmokeyError::Validation(_)));
}
