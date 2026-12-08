//! End-to-end tests driving the compiled `smokey` binary against a loopback HTTP service.

use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::Value;
use smokey::core::sha256_hex;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::Command;

const SECRET: &str = "e2e-secret-value-41d2";

/// Serves `/health/ready` (200) and `/secure` (401 echoing the Authorization header).
async fn service() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut reader = BufReader::new(&mut socket);
                let (mut line, mut auth) = (String::new(), String::new());
                reader.read_line(&mut line).await.unwrap();
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).await.unwrap() == 0 || header == "\r\n" {
                        break;
                    }
                    if let Some(value) = header.strip_prefix("authorization:") {
                        auth = value.trim().to_string();
                    }
                }
                let (status, body) = if line.starts_with("GET /health/ready ") {
                    ("200 OK", r#"{"status":"ready"}"#.to_string())
                } else {
                    ("401 Unauthorized", format!(r#"{{"echo":"{auth}"}}"#))
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            });
        }
    });
    format!("http://{addr}")
}

fn suite(base: &str) -> String {
    format!(
        r#"apiVersion: smokey.dev/v1
kind: Suite
name: cli-e2e
profiles:
  local:
    endpoints: {{ api: "{base}" }}
    secrets: {{ token: "env:SMOKEY_E2E_TOKEN" }}
scenarios:
  - id: ready
    tags: [smoke]
    http: {{ endpoint: api, path: /health/ready }}
    expect: {{ status: 200, json_equals: {{ "$.status": ready }} }}
  - id: secure
    tags: [auth]
    http:
      endpoint: api
      path: /secure
      headers: {{ Authorization: "Bearer {{{{ secrets.token }}}}" }}
    expect: {{ status: 200 }}
"#
    )
}

fn write(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, contents).unwrap();
    path
}

async fn smokey(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smokey"))
        .args(args)
        .env("SMOKEY_E2E_TOKEN", SECRET)
        .env_remove("TF_BUILD")
        .env_remove("GITHUB_ACTIONS")
        .output()
        .await
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[tokio::test]
async fn check_accepts_valid_suites_and_rejects_drift() {
    let dir = tempfile::tempdir().unwrap();
    let valid = write(dir.path(), "valid.yaml", &suite("http://127.0.0.1:9"));
    let valid = valid.to_str().unwrap();
    let ok = smokey(&["check", valid, "--profile", "local"]).await;
    assert!(ok.status.success(), "{}", text(&ok.stderr));
    assert!(text(&ok.stdout).contains("suite 'cli-e2e' is valid"));

    let missing = smokey(&["check", valid, "--profile", "nope"]).await;
    assert!(!missing.status.success());

    let drifted = suite("http://127.0.0.1:9").replace(
        "scenarios:",
        "  staging:\n    secrets: { token: \"env:SMOKEY_E2E_TOKEN\" }\nscenarios:",
    );
    let drifted = write(dir.path(), "drift.yaml", &drifted);
    let out = smokey(&["check", drifted.to_str().unwrap()]).await;
    assert_eq!(out.status.code(), Some(2));
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("profile 'staging' is missing endpoint(s) [\"api\"]"),
        "{stderr}"
    );
}

#[tokio::test]
async fn list_json_is_offline_and_never_resolves_secrets() {
    let dir = tempfile::tempdir().unwrap();
    // Unroutable endpoint and an unset secret: listing must need neither.
    let path = write(dir.path(), "suite.yaml", &suite("http://127.0.0.1:9"));
    let path = path.to_str().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_smokey"))
        .args(["list", "--suite", path, "--profile", "local", "--json"])
        .env_remove("SMOKEY_E2E_TOKEN")
        .output()
        .await
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    let listing: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(listing["schema"], "smokey.list.v1");
    assert_eq!(listing["required_endpoints"], serde_json::json!(["api"]));
    let ids: Vec<&str> = listing["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["ready", "secure"]);

    let human = smokey(&["list", path]).await;
    assert!(human.status.success());
    assert!(text(&human.stdout).contains("ready"));
}

#[tokio::test]
async fn run_writes_junit_and_proof_and_exits_zero_on_pass() {
    let dir = tempfile::tempdir().unwrap();
    let source = suite(&service().await);
    let path = write(dir.path(), "suite.yaml", &source);
    let (junit, proof) = (dir.path().join("junit.xml"), dir.path().join("proof.json"));
    let out = smokey(&[
        "run",
        path.to_str().unwrap(),
        "--profile",
        "local",
        "--tag",
        "smoke",
        "--junit",
        junit.to_str().unwrap(),
        "--proof",
        proof.to_str().unwrap(),
    ])
    .await;
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("1 scenarios: 1 passed, 0 failed"));

    let xml = std::fs::read_to_string(&junit).unwrap();
    assert!(
        xml.contains(r#"<testsuites name="cli-e2e" tests="1" failures="0""#),
        "{xml}"
    );
    let receipt: Value = serde_json::from_slice(&std::fs::read(&proof).unwrap()).unwrap();
    assert_eq!(receipt["schema"], "smokey.proof.v1");
    assert_eq!(receipt["verdict"], "passed");
    assert_eq!(receipt["smokey_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(receipt["suite_sha256"], sha256_hex(source.as_bytes()));
}

#[tokio::test]
async fn run_fails_on_assertions_and_empty_selection_without_leaking_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), "suite.yaml", &suite(&service().await));
    let path = path.to_str().unwrap();
    let proof = dir.path().join("proof.json");
    let out = smokey(&[
        "run",
        path,
        "--format",
        "json",
        "--ci",
        "github",
        "--json",
        proof.to_str().unwrap(),
    ])
    .await;
    assert_eq!(out.status.code(), Some(1));
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    let receipt: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(receipt["verdict"], "failed");
    assert_eq!(
        std::fs::read_to_string(&proof).unwrap().trim(),
        stdout.trim()
    );
    assert!(stderr.contains("::error file="), "{stderr}");
    assert!(
        stderr.contains("status: expected 200, observed 401"),
        "{stderr}"
    );
    let snippet = &receipt["scenarios"][1]["steps"][0]["failure_context"]["body_snippet"];
    assert_eq!(snippet, r#"{"echo":"Bearer ***"}"#);
    for (channel, output) in [("stdout", &stdout), ("stderr", &stderr)] {
        assert!(!output.contains(SECRET), "{channel} leaked the secret");
    }

    let summary = smokey(&["run", path, "--format", "summary", "--ci", "ado"]).await;
    assert_eq!(text(&summary.stdout).trim(), r#"{"passed":["ready"]}"#);
    assert!(text(&summary.stderr).contains("##vso[task.logissue type=error;"));

    for selector in [["--tag", "nope"], ["--scenario", "nope"]] {
        let out = smokey(&["run", path, selector[0], selector[1]]).await;
        assert_eq!(out.status.code(), Some(2), "{selector:?}");
        assert!(text(&out.stderr).contains("no scenarios match"));
        assert!(
            out.stdout.is_empty(),
            "nothing is reported for an empty selection"
        );
    }
}

async fn fake_lifecycle(dir: &Path) -> PathBuf {
    let source = write(
        dir,
        "fake.rs",
        r##"use std::io::Write;
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let exe = std::env::current_exe().unwrap();
    let root = exe.parent().unwrap();
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(root.join("calls")).unwrap();
    writeln!(log, "{}", args.join(" ")).unwrap();
    if args[0] == "dev" {
        print!("{}", std::fs::read_to_string("envelope.json").unwrap());
    } else if args[0] == "start" {
        print!(r#"{{"outcome":"ok","project":"e2e-stack"}}"#);
    } else if args[0] == "find" {
        print!("{}", std::fs::read_to_string(root.join("envelope.json")).unwrap());
    }
}
"##,
    );
    let binary = dir.join(format!("fake-lifecycle{}", std::env::consts::EXE_SUFFIX));
    let compiled = Command::new("rustc")
        .arg(&source)
        .arg("-o")
        .arg(&binary)
        .status()
        .await
        .unwrap();
    assert!(compiled.success());
    binary
}

#[tokio::test]
async fn lifecycle_hook_injects_endpoints_and_always_tears_down() {
    let dir = tempfile::tempdir().unwrap();
    let binary = fake_lifecycle(dir.path()).await;
    let base = service().await;
    write(
        dir.path(),
        "envelope.json",
        &format!(
            r#"{{"outcome":"succeeded","project":"e2e-stack","data":{{"endpoints":{{"api":"{base}"}},"seeded":true}}}}"#
        ),
    );
    let hook = format!(
        "  local:\n    fstop: {{ pack: '{}', binary: '{}' }}\n",
        dir.path().display(),
        binary.display()
    );
    let lifecycle_suite =
        suite("unused").replace("  local:\n    endpoints: { api: \"unused\" }\n", &hook);
    let path = write(dir.path(), "suite.yaml", &lifecycle_suite);
    let out = smokey(&["run", path.to_str().unwrap(), "--teardown", "--clean"]).await;
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}{}", text(&out.stderr));
    assert!(
        stdout.contains("PASS ready"),
        "discovered endpoint used: {stdout}"
    );
    assert!(stdout.contains("FAIL secure"));
    assert!(text(&out.stderr).contains("environment 'e2e-stack' is up (seeded: true)"));
    let calls = std::fs::read_to_string(dir.path().join("calls")).unwrap();
    let calls: Vec<&str> = calls.lines().collect();
    assert_eq!(
        calls,
        ["dev --up-only --pack . --json", "down --pack . --clean"]
    );

    let refused = smokey(&["run", path.to_str().unwrap(), "--clean"]).await;
    assert_eq!(refused.status.code(), Some(2), "--clean without teardown");
}

#[tokio::test]
async fn public_lifecycle_checks_offline_and_runs_configured_commands() {
    let dir = tempfile::tempdir().unwrap();
    let binary = fake_lifecycle(dir.path()).await;
    let base = service().await;
    let public = suite("unused").replace(
        "    endpoints: { api: \"unused\" }",
        &format!("    lifecycle:\n      command: '{}'\n      up: [start]\n      discover: [find, '{{project}}']\n      down: [stop]\n      endpoints: {{ api: backend }}\n      teardown: true\n      clean: true", binary.display()),
    );
    write(
        dir.path(),
        "envelope.json",
        &serde_json::json!({
            "schema": "stack.v1", "outcome": "ok", "data": {"endpoints": {"backend": base}}
        })
        .to_string(),
    );
    let path = write(dir.path(), "public.yaml", &public);
    let path = path.to_str().unwrap();
    let checked = smokey(&["check", path]).await;
    assert!(checked.status.success(), "{}", text(&checked.stderr));
    assert!(!dir.path().join("calls").exists());
    let run = smokey(&[
        "run",
        path,
        "--lifecycle",
        "--tag",
        "smoke",
        "--format",
        "summary",
    ])
    .await;
    assert!(run.status.success(), "{}", text(&run.stderr));
    assert_eq!(
        serde_json::from_slice::<Value>(&run.stdout).unwrap(),
        serde_json::json!({"passed":["ready"]})
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("calls"))
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["start", "find e2e-stack", "stop --clean"]
    );

    for invalid in [
        public.replace("    lifecycle:", "    fstop: { pack: . }\n    lifecycle:"),
        public.replace("teardown: true", "teardown: false"),
        public.replace("      down: [stop]\n", ""),
    ] {
        let path = write(dir.path(), "invalid.yaml", &invalid);
        assert_eq!(
            smokey(&["check", path.to_str().unwrap()])
                .await
                .status
                .code(),
            Some(2)
        );
    }
}

async fn smokey_in(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smokey"))
        .args(args)
        .current_dir(cwd)
        .output()
        .await
        .unwrap()
}

/// A scaffolded suite must pass `check`, lint with zero findings, and list `ids` offline.
async fn assert_starter_suite(path: &Path, ids: &[&str], endpoints: &[&str]) {
    let path = path.to_str().unwrap();
    let check = smokey(&["check", path]).await;
    assert!(check.status.success(), "{}", text(&check.stderr));
    let lint = smokey(&["lint", path, "--deny-warnings"]).await;
    assert_eq!(lint.status.code(), Some(0), "{}", text(&lint.stdout));
    assert_eq!(text(&lint.stdout).trim(), "No lint findings.");
    let list = smokey(&["list", path, "--json"]).await;
    assert!(list.status.success(), "{}", text(&list.stderr));
    let listing: Value = serde_json::from_slice(&list.stdout).unwrap();
    let listed: Vec<&str> = listing["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(listed, ids);
    assert_eq!(listing["required_endpoints"], serde_json::json!(endpoints));
}

#[tokio::test]
async fn init_scaffolds_a_clean_starter_suite_in_the_default_directory() {
    let dir = tempfile::tempdir().unwrap();
    let out = smokey_in(dir.path(), &["init"]).await;
    assert!(out.status.success(), "{}", text(&out.stderr));
    let path = dir.path().join("smokey").join("suite.yaml");
    let yaml = std::fs::read_to_string(&path).unwrap();
    assert!(yaml.contains("use: smokey-http-health"), "{yaml}");
    assert!(!yaml.contains("smokey-mcp-tools-list"), "{yaml}");
    assert_starter_suite(&path, &["ready", "version"], &["api"]).await;
}

#[tokio::test]
async fn init_mcp_writes_an_explicit_file_path_with_the_tools_list_probe() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested").join("smoke.yml");
    let out = smokey(&["init", path.to_str().unwrap(), "--mcp"]).await;
    assert!(out.status.success(), "{}", text(&out.stderr));
    let yaml = std::fs::read_to_string(&path).unwrap();
    assert!(yaml.contains("use: smokey-mcp-tools-list"), "{yaml}");
    assert_starter_suite(&path, &["ready", "version", "mcp-tools"], &["api", "mcp"]).await;
}

#[tokio::test]
async fn init_refuses_to_overwrite_without_force() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("custom");
    std::fs::create_dir(&target).unwrap();
    let path = write(&target, "suite.yaml", "keep: me\n");
    let target = target.to_str().unwrap();

    let refused = smokey(&["init", target]).await;
    assert_eq!(refused.status.code(), Some(2));
    assert!(
        text(&refused.stderr).contains("--force"),
        "{}",
        text(&refused.stderr)
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep: me\n");

    let forced = smokey(&["init", target, "--force"]).await;
    assert!(forced.status.success(), "{}", text(&forced.stderr));
    assert_starter_suite(&path, &["ready", "version"], &["api"]).await;
}

#[tokio::test]
async fn lint_reports_findings_offline_and_denies_warnings_on_request() {
    let dir = tempfile::tempdir().unwrap();
    let clean = r#"apiVersion: smokey.dev/v1
kind: Suite
name: lint-clean
profiles:
  local:
    endpoints: { api: "http://127.0.0.1:9" }
scenarios:
  - id: ready
    http: { endpoint: api, path: /health/ready }
    expect: { status: 200, max_latency_ms: 2000, json_equals: { "$.status": ready } }
"#;
    let clean = write(dir.path(), "clean.yaml", clean);
    let out = smokey(&["lint", clean.to_str().unwrap(), "--deny-warnings"]).await;
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout).trim(), "No lint findings.");

    let hardcoded = "hardcoded-lint-credential-9f3a";
    let weak = suite("http://127.0.0.1:9")
        .replace("Bearer {{ secrets.token }}", &format!("Bearer {hardcoded}"));
    assert!(weak.contains(hardcoded));
    let weak = write(dir.path(), "weak.yaml", &weak);
    let weak = weak.to_str().unwrap();

    let default = smokey(&["lint", weak]).await;
    assert_eq!(default.status.code(), Some(0), "{}", text(&default.stderr));
    let stdout = text(&default.stdout);
    assert!(stdout.contains("[SMK001] warning"), "{stdout}");
    assert!(stdout.contains("[SMK002] warning"), "{stdout}");

    let denied = smokey(&["lint", weak, "--deny-warnings", "--ci", "ado"]).await;
    assert_eq!(denied.status.code(), Some(1));
    assert!(text(&denied.stdout).contains("##vso[task.logissue type=warning;"));

    let json = smokey(&["lint", weak, "--json", "--ci", "github"]).await;
    assert_eq!(json.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(report["schema"], "smokey.lint.v1");
    assert_eq!(report["suite"], "cli-e2e");
    let codes: Vec<&str> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["code"].as_str().unwrap())
        .collect();
    assert!(
        codes.contains(&"SMK001") && codes.contains(&"SMK002"),
        "{codes:?}"
    );
    assert!(text(&json.stderr).contains("::warning file="));

    for out in [&default, &denied, &json] {
        for channel in [&out.stdout, &out.stderr] {
            assert!(
                !text(channel).contains(hardcoded),
                "lint leaked the credential"
            );
        }
    }

    let missing = smokey(&["lint", dir.path().join("nope.yaml").to_str().unwrap()]).await;
    assert_eq!(missing.status.code(), Some(2));
}

#[tokio::test]
async fn doctor_reports_readiness() {
    let out = smokey(&["doctor"]).await;
    assert!(out.status.success(), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(stdout.contains(env!("CARGO_PKG_VERSION")));
    assert!(stdout.contains("http client (TLS roots): ok"));
    assert!(!stdout.contains(SECRET));
}
