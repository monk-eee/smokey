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
    ExpandedSuite, Outcome, Redactor, SuiteReport, expand_suite, parse_suite, resolve_profile,
    run_suite,
};
use smokey::{HttpAuth, HttpBody, HttpMethod, SmokeyError, StepDriver, StepRequest, StepResponse};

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
    use: health-check
    with: { path: "{{ path }}" }
    expect:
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
    let suite = parse_suite(yaml).expect("valid suite");
    let profile = resolve_profile(&suite, "local", &lookup).expect("profile");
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
fn widgets_require_params_and_reject_cycles() {
    let expand = |body: &str| -> Result<ExpandedSuite, SmokeyError> {
        let suite = parse_suite(&suite_with(&format!("profiles: {{ local: {{}} }}\n{body}")))?;
        let profile = resolve_profile(&suite, "local", &lookup)?;
        expand_suite(&suite, &profile)
    };
    let cycle = "widgets:\n  a: { use: b }\n  b: { use: a }\nscenarios:\n  - id: s\n    use: a\n";
    let err = expand(cycle).expect_err("cycle");
    assert!(
        matches!(&err, SmokeyError::Template(m) if m.contains("a -> b -> a")),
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
    assert_eq!(http.url, "{{ vars.base_url }}/items/{{ steps.login.id }}");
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
        ];
        for output in &outputs {
            assert!(!output.contains("s3cr3t"), "secret leaked:\n{output}");
        }
        assert!(outputs[0].contains("***"));
    }
}
