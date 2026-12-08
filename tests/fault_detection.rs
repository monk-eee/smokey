//! Fault-detection proof suite (spec §9): a loopback HTTP service injects six real-world defects
//! and each one must be caught by the real HTTP driver and runner, diagnosed, and recorded in a
//! redacted `smokey.proof.v1` receipt.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use smokey::core::report::{render_ado, render_console, render_github, render_junit};
use smokey::core::runner::plan;
use smokey::core::{
    ExpandedSuite, Outcome, Redactor, RunOptions, StepReport, SuiteReport, expand_suite,
    parse_suite, render_proof_json, resolve_profile, run_suite_with, sha256_hex,
};
use smokey::drivers::http::HttpDriver;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const SECRET: &str = "s3cr3t-fault-token-7f9c";

#[derive(Default)]
struct State {
    cart: bool,
    unavailable_left: u32,
}

/// Starts a fresh service whose `/flaky` route returns 503 `unavailable` times before recovering.
async fn service(unavailable: u32) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = Arc::new(Mutex::new(State {
        cart: false,
        unavailable_left: unavailable,
    }));
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let state = Arc::clone(&state);
            tokio::spawn(async move {
                let _ = serve(socket, &state).await;
            });
        }
    });
    format!("http://{addr}")
}

async fn serve(mut socket: TcpStream, state: &Mutex<State>) -> std::io::Result<()> {
    let mut reader = BufReader::new(&mut socket);
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    let mut headers = BTreeMap::new();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).await? == 0 || header == "\r\n" {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            headers.insert(name.to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let length = headers
        .get("content-length")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts
        .next()
        .and_then(|target| target.split('?').next())
        .unwrap_or_default()
        .to_string();
    let auth = headers.get("authorization").cloned().unwrap_or_default();
    let (status, extra, payload) = route(&method, &path, &auth, state);
    let reason = match status {
        200 => "OK",
        201 => "Created",
        401 => "Unauthorized",
        404 => "Not Found",
        _ => "Service Unavailable",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n{extra}\r\n{payload}",
        payload.len()
    );
    socket.write_all(response.as_bytes()).await?;
    socket.shutdown().await
}

/// The six injected defects, one route each.
fn route(method: &str, path: &str, auth: &str, state: &Mutex<State>) -> (u16, String, String) {
    let mut state = state.lock().unwrap();
    let ok = |body: &str| (200, String::new(), body.to_string());
    match (method, path) {
        // 1. 200 with a truncated, unparseable document.
        ("GET", "/document") => ok(r#"{"id":"doc-1","title":"Quarterly rep"#),
        // 2. An async job that never leaves `pending`.
        ("GET", "/jobs/42") => ok(r#"{"id":42,"state":"pending"}"#),
        // 3. Right shape, wrong values.
        ("GET", "/price") => ok(r#"{"sku":"demo-001","price":-5,"currency":"usd"}"#),
        // 4. Server-side state one scenario creates and another silently relies on.
        ("POST", "/cart") => {
            state.cart = true;
            (201, String::new(), r#"{"created":true}"#.to_string())
        }
        ("GET", "/cart") if state.cart => ok(r#"{"items":1}"#),
        ("GET", "/cart") => (404, String::new(), r#"{"error":"no cart"}"#.to_string()),
        // 5. Intermittent 503s before recovery.
        ("GET", "/flaky") if state.unavailable_left > 0 => {
            state.unavailable_left -= 1;
            (503, String::new(), r#"{"error":"unavailable"}"#.to_string())
        }
        ("GET", "/flaky") => ok(r#"{"ok":true}"#),
        // 6. Rejects the credential and echoes it back in a header and the body.
        ("GET", "/secure") => (
            401,
            format!("X-Echo-Token: {auth}\r\n"),
            format!(r#"{{"error":"token rejected","echo":"{auth}"}}"#),
        ),
        _ => (404, String::new(), "{}".to_string()),
    }
}

fn secret_source(var: &str) -> Option<String> {
    (var == "FAULT_TOKEN").then(|| SECRET.to_string())
}

fn prepare(scenarios: &str, base: &str) -> (ExpandedSuite, Redactor) {
    let yaml = format!(
        "apiVersion: smokey.dev/v1\nkind: Suite\nname: fault-detection\n\
         defaults: {{ timeout_ms: 5000 }}\n\
         profiles:\n  local:\n    endpoints: {{ svc: \"{base}\" }}\n    \
         secrets: {{ token: \"env:FAULT_TOKEN\" }}\nscenarios:\n{scenarios}"
    );
    let suite = parse_suite(&yaml).unwrap();
    let profile = resolve_profile(&suite, "local", &secret_source).unwrap();
    let redactor = profile.redactor();
    (expand_suite(&suite, &profile).unwrap(), redactor)
}

/// Runs scenarios against `base` and returns the report and its parsed, validated receipt.
async fn run(
    scenarios: &str,
    base: &str,
    options: &RunOptions,
) -> (SuiteReport, Redactor, String, Value) {
    let (suite, redactor) = prepare(scenarios, base);
    let report = run_suite_with(&suite, &HttpDriver::new(), &redactor, options)
        .await
        .unwrap();
    let text = render_proof_json(&report, &redactor).unwrap();
    let proof: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(proof["schema"], "smokey.proof.v1");
    let verdict = if report.passed() { "passed" } else { "failed" };
    assert_eq!(proof["verdict"], verdict);
    (report, redactor, text, proof)
}

fn step(report: &SuiteReport, scenario: usize) -> &StepReport {
    &report.scenarios[scenario].steps[0]
}

fn failed_checks(step: &StepReport) -> Vec<&str> {
    step.failures.iter().map(|f| f.check.as_str()).collect()
}

#[tokio::test]
async fn defect_1_ok_status_with_corrupt_document_fails() {
    let base = service(0).await;
    let scenarios = "  - id: corrupt-document\n    http: { endpoint: svc, path: /document }\n    \
        expect:\n      status: 200\n      content_type: application/json\n      \
        json_paths_present: [\"$.id\"]\n";
    let (report, _, _, proof) = run(scenarios, &base, &RunOptions::default()).await;
    let step = step(&report, 0);
    assert_eq!(report.scenarios[0].outcome, Outcome::Failed);
    assert_eq!(step.status, Some(200));
    assert_eq!(failed_checks(step), ["json_paths_present:$.id"]);
    assert!(
        step.assertions
            .iter()
            .any(|a| a.check == "status" && a.passed)
    );
    let body = &step.context.as_ref().unwrap().body_snippet;
    assert!(body.contains("Quarterly rep"), "{body}");
    let recorded = &proof["scenarios"][0]["steps"][0];
    assert_eq!(recorded["failures"][0]["check"], "json_paths_present:$.id");
    assert_eq!(recorded["failures"][0]["observed"], "<missing>");
}

#[tokio::test]
async fn defect_2_never_completing_job_times_out_with_attempt_history() {
    let base = service(0).await;
    let scenarios = "  - id: job-completes\n    http: { endpoint: svc, path: /jobs/42 }\n    \
        poll: { interval_ms: 20, timeout_ms: 250 }\n    \
        expect:\n      status: 200\n      json_equals: { \"$.state\": done }\n";
    let (report, _, _, proof) = run(scenarios, &base, &RunOptions::default()).await;
    let step = step(&report, 0);
    assert_eq!(step.outcome, Outcome::Failed);
    assert!(step.attempts >= 2, "polled {} times", step.attempts);
    assert!(step.duration_ms < 5_000, "poll must be bounded");
    assert_eq!(failed_checks(step).last(), Some(&"poll"));
    assert_eq!(step.trace.len(), step.attempts as usize);
    assert!(step.trace.iter().all(|t| !t.passed));
    assert!(
        step.trace
            .iter()
            .flat_map(|t| &t.failures)
            .all(|f| f.check != "timeout"),
        "the poll budget must end with a poll failure, never a zero-budget timeout"
    );
    let pending = step.trace[0]
        .failures
        .iter()
        .find(|f| f.check == "json_equals:$.state");
    assert_eq!(pending.map(|f| f.observed.as_str()), Some("\"pending\""));
    let attempts = &proof["scenarios"][0]["steps"][0]["attempts"];
    assert_eq!(attempts["count"], step.attempts);
    assert_eq!(
        attempts["trace"].as_array().unwrap().len(),
        step.trace.len()
    );
}

#[tokio::test]
async fn defect_3_wrong_semantic_values_report_expected_and_observed() {
    let base = service(0).await;
    let scenarios = "  - id: price-is-correct\n    http: { endpoint: svc, path: /price }\n    \
        expect:\n      status: 200\n      json_equals: { \"$.sku\": demo-001, \"$.price\": 5 }\n      \
        json_contains: { \"$.currency\": EUR }\n";
    let (report, _, _, proof) = run(scenarios, &base, &RunOptions::default()).await;
    let step = step(&report, 0);
    assert_eq!(report.scenarios[0].outcome, Outcome::Failed);
    let failures: Vec<(&str, &str, &str)> = step
        .failures
        .iter()
        .map(|f| (f.check.as_str(), f.expected.as_str(), f.observed.as_str()))
        .collect();
    assert_eq!(
        failures,
        [
            ("json_equals:$.price", "5", "-5"),
            ("json_contains:$.currency", "contains \"EUR\"", "\"usd\""),
        ]
    );
    assert!(
        step.assertions
            .iter()
            .any(|a| a.check == "json_equals:$.sku" && a.passed)
    );
    let recorded = &proof["scenarios"][0]["steps"][0]["failures"][0];
    assert_eq!(recorded["expected"], "5");
    assert_eq!(recorded["observed"], "-5");
}

#[tokio::test]
async fn defect_4_hidden_state_dependency_fails_under_seeded_shuffle() {
    let scenarios = "  - id: create-cart\n    http: { method: POST, endpoint: svc, path: /cart }\n    \
        expect: { status: 201 }\n  - id: read-cart\n    http: { endpoint: svc, path: /cart }\n    \
        expect: { status: 200 }\n";
    let (report, ..) = run(scenarios, &service(0).await, &RunOptions::default()).await;
    assert!(report.passed(), "declared order hides the coupling");

    let (planned, _) = prepare(scenarios, "http://127.0.0.1:9");
    let seed = (0..256)
        .find(|&seed| {
            let options = RunOptions {
                shuffle_seed: Some(seed),
                ..RunOptions::default()
            };
            plan(&planned, &options).unwrap() == [1, 0]
        })
        .expect("a seed that runs read-cart first");
    let options = RunOptions {
        shuffle_seed: Some(seed),
        ..RunOptions::default()
    };
    let mut verdicts = Vec::new();
    for _ in 0..2 {
        let (report, _, _, proof) = run(scenarios, &service(0).await, &options).await;
        assert_eq!(report.execution_order, ["read-cart", "create-cart"]);
        assert_eq!(proof["shuffle_seed"], seed);
        assert_eq!(proof["execution_order"][0], "read-cart");
        assert_eq!(
            proof["scenarios"][0]["id"], "create-cart",
            "declared order kept"
        );
        assert_eq!(step(&report, 1).status, Some(404));
        verdicts.push(
            report
                .scenarios
                .iter()
                .map(|s| s.outcome)
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(verdicts[0], [Outcome::Passed, Outcome::Failed]);
    assert_eq!(verdicts[0], verdicts[1], "same seed, same verdicts");
}

#[tokio::test]
async fn defect_5_intermittent_503_needs_an_explicit_bounded_retry_policy() {
    let flaky = |retries: &str| {
        format!(
            "  - id: flaky\n    http: {{ endpoint: svc, path: /flaky }}\n{retries}    \
             expect: {{ status: 200 }}\n"
        )
    };
    let policy = "    retries: { attempts: 3, backoff_ms: 10, on_status: [503] }\n";
    let statuses =
        |step: &StepReport| -> Vec<Option<u16>> { step.trace.iter().map(|t| t.status).collect() };

    let (report, ..) = run(&flaky(""), &service(2).await, &RunOptions::default()).await;
    assert!(!report.passed(), "no retries: the 503 is visible");
    assert_eq!(statuses(step(&report, 0)), [Some(503)]);
    assert_eq!(failed_checks(step(&report, 0)), ["status"]);

    let (report, _, _, proof) =
        run(&flaky(policy), &service(2).await, &RunOptions::default()).await;
    assert!(report.passed(), "bounded retries recover");
    assert_eq!(
        statuses(step(&report, 0)),
        [Some(503), Some(503), Some(200)]
    );
    assert_eq!(proof["scenarios"][0]["steps"][0]["attempts"]["count"], 3);

    let (report, _, _, proof) =
        run(&flaky(policy), &service(3).await, &RunOptions::default()).await;
    assert!(!report.passed(), "exhausted budget fails");
    assert_eq!(statuses(step(&report, 0)), [Some(503); 3]);
    assert_eq!(proof["scenarios"][0]["steps"][0]["attempts"]["count"], 3);
}

#[tokio::test]
async fn defect_6_failed_secret_request_is_diagnosed_without_leaking_the_secret() {
    let base = service(0).await;
    let scenarios = "  - id: secure-call\n    http:\n      endpoint: svc\n      path: /secure\n      \
        query: { api_key: \"{{ secrets.token }}\" }\n      \
        headers: { Authorization: \"Bearer {{ secrets.token }}\" }\n    \
        expect:\n      status: 200\n      body_contains: granted\n";
    let (report, redactor, proof_text, proof) = run(scenarios, &base, &RunOptions::default()).await;
    let step = step(&report, 0);
    assert_eq!(step.outcome, Outcome::Failed);
    assert_eq!(step.status, Some(401));
    assert!(step.latency_ms.is_some());
    assert_eq!(
        step.request.as_deref(),
        Some(format!("GET {base}").as_str())
    );
    let status = &step.failures[0];
    assert_eq!(
        (
            status.check.as_str(),
            status.expected.as_str(),
            status.observed.as_str()
        ),
        ("status", "200", "401")
    );
    let context = step.context.as_ref().unwrap();
    assert!(context.body_snippet.contains("token rejected"));
    assert!(
        context.body_snippet.contains("Bearer ***"),
        "the secret was sent and scrubbed"
    );
    assert_eq!(context.headers["x-echo-token"], "Bearer ***");

    let raw = format!(r#"{{"error":"token rejected","echo":"Bearer {SECRET}"}}"#);
    let digest = step.body_sha256.as_deref().unwrap();
    assert_eq!(digest, sha256_hex(raw.replace(SECRET, "***").as_bytes()));
    assert_ne!(digest, sha256_hex(raw.as_bytes()));
    assert_eq!(proof["scenarios"][0]["steps"][0]["body_sha256"], digest);

    let outputs = [
        ("console", render_console(&report, &redactor)),
        ("junit", render_junit(&report, &redactor)),
        ("ado", render_ado(&report, &redactor, "suite.yaml")),
        ("github", render_github(&report, &redactor, "suite.yaml")),
        ("proof", proof_text),
    ];
    for (channel, output) in outputs {
        assert!(!output.contains(SECRET), "{channel} leaked the secret");
        assert!(
            output.contains("401"),
            "{channel} lacks the diagnosis: {output}"
        );
    }
}
