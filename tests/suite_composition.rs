//! Static `include:` composition and the built-in widget library (ADR-0007).

use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::Value;
use smokey::SmokeyError;
use smokey::core::schema::Action;
use smokey::core::{
    EnvSecretSource, LintSeverity, Suite, expand_suite, lint_suite, list_suite,
    load_suite_from_path, parse_suite, resolve_profile, sha256_hex,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::Command;

const ROOT: &str = r#"apiVersion: smokey.dev/v1
kind: Suite
name: composed
include: [widgets/http.yaml, ./scenarios/orders.yaml]
profiles:
  local:
    endpoints: { api: "BASE" }
scenarios:
  - id: ready
    use: smokey-http-health
    with: { endpoint: api }
"#;

const WIDGETS: &str = r#"apiVersion: smokey.dev/v1
kind: SuiteFragment
widgets:
  orders-get:
    params: { path: /orders }
    http: { endpoint: api, path: "{{ path }}" }
    expect: { status: 200, json_paths_present: ["$.orders"], max_latency_ms: 2000 }
"#;

const SCENARIOS: &str = r#"apiVersion: smokey.dev/v1
kind: SuiteFragment
scenarios:
  - id: orders
    use: orders-get
  - id: orders-json
    use: smokey-http-json-get
    with: { endpoint: api, path: /orders }
    expect: { max_latency_ms: 2000, json_paths_present: ["$.orders"] }
"#;

/// The same suite written as one canonical file.
const SINGLE: &str = r#"apiVersion: smokey.dev/v1
kind: Suite
name: composed
profiles:
  local:
    endpoints: { api: "BASE" }
widgets:
  orders-get:
    params: { path: /orders }
    http: { endpoint: api, path: "{{ path }}" }
    expect: { status: 200, json_paths_present: ["$.orders"], max_latency_ms: 2000 }
scenarios:
  - id: ready
    use: smokey-http-health
    with: { endpoint: api }
  - id: orders
    use: orders-get
  - id: orders-json
    use: smokey-http-json-get
    with: { endpoint: api, path: /orders }
    expect: { max_latency_ms: 2000, json_paths_present: ["$.orders"] }
"#;

fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, contents).unwrap();
}

/// Lays out `smokey/suite.yaml` + `widgets/` + `scenarios/` and returns the root suite path.
fn layout(dir: &Path, base: &str) -> PathBuf {
    let smokey = dir.join("smokey");
    write(&smokey.join("widgets/http.yaml"), WIDGETS);
    write(&smokey.join("scenarios/orders.yaml"), SCENARIOS);
    let root = smokey.join("suite.yaml");
    write(&root, &ROOT.replace("BASE", base));
    root
}

fn load_err(root: &Path) -> String {
    match load_suite_from_path(root) {
        Err(err @ (SmokeyError::Validation(_) | SmokeyError::Parse(_))) => err.to_string(),
        other => panic!("expected a validation/parse error, got {other:?}"),
    }
}

fn with_include(entry: &str) -> String {
    ROOT.replace(
        "include: [widgets/http.yaml, ./scenarios/orders.yaml]",
        &format!("include: [\"{entry}\"]"),
    )
}

#[test]
fn multi_file_suite_merges_in_order_and_equals_the_single_file_suite() {
    let dir = tempfile::tempdir().unwrap();
    let root = layout(dir.path(), "http://127.0.0.1:9");
    let loaded = load_suite_from_path(&root).unwrap();
    let ids: Vec<&str> = loaded
        .suite
        .scenarios
        .iter()
        .map(|s| s.id.as_str())
        .collect();
    assert_eq!(ids, ["ready", "orders", "orders-json"]);
    assert!(loaded.suite.include.is_empty());
    let files: Vec<(&str, String)> = loaded
        .included_files
        .iter()
        .map(|file| (file.path.as_str(), file.sha256.clone()))
        .collect();
    assert_eq!(
        files,
        [
            ("widgets/http.yaml", sha256_hex(WIDGETS.as_bytes())),
            ("scenarios/orders.yaml", sha256_hex(SCENARIOS.as_bytes())),
        ]
    );

    let single = parse_suite(&SINGLE.replace("BASE", "http://127.0.0.1:9")).unwrap();
    let expand = |suite: &Suite| {
        let profile = resolve_profile(suite, "local", &EnvSecretSource).unwrap();
        expand_suite(suite, &profile).unwrap()
    };
    assert_eq!(expand(&loaded.suite), expand(&single));
    assert_eq!(
        list_suite(&loaded.suite, Some("local")).unwrap(),
        list_suite(&single, Some("local")).unwrap()
    );
    let lint = lint_suite(&loaded.suite);
    assert!(
        lint.findings
            .iter()
            .all(|f| f.code != "SMK005" && f.severity != LintSeverity::Warning),
        "{:?}",
        lint.findings
    );
}

#[test]
fn single_file_suites_keep_their_root_file_digest() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("suite.yaml");
    write(&path, SINGLE);
    assert_eq!(
        load_suite_from_path(&path).unwrap().suite_sha256,
        sha256_hex(SINGLE.as_bytes())
    );
    // A suite with `include:` can only be loaded from its path.
    assert!(matches!(parse_suite(ROOT), Err(SmokeyError::Validation(_))));
}

#[test]
fn editing_any_included_file_changes_the_suite_digest() {
    let dir = tempfile::tempdir().unwrap();
    let root = layout(dir.path(), "http://127.0.0.1:9");
    let digest = || load_suite_from_path(&root).unwrap().suite_sha256;
    let original = digest();
    assert_eq!(original, digest());
    assert_ne!(
        original,
        sha256_hex(std::fs::read(&root).unwrap().as_slice())
    );

    let widgets = dir.path().join("smokey/widgets/http.yaml");
    write(&widgets, &WIDGETS.replace("2000", "2500"));
    let widget_edit = digest();
    assert_ne!(widget_edit, original);

    let scenarios = dir.path().join("smokey/scenarios/orders.yaml");
    write(
        &scenarios,
        &SCENARIOS.replace("id: orders-json", "id: orders-json2"),
    );
    assert_ne!(digest(), widget_edit);
}

#[test]
fn unsafe_or_invalid_include_paths_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let root = layout(dir.path(), "http://127.0.0.1:9");
    write(&dir.path().join("outside.yaml"), WIDGETS);
    let absolute = dir.path().join("outside.yaml").display().to_string();
    for entry in [
        "../outside.yaml",
        "widgets/../../outside.yaml",
        absolute.replace('\\', "/").as_str(),
        "/outside.yaml",
        "https://example.invalid/widgets.yaml",
        "widgets/*.yaml",
        "widgets/missing.yaml",
        "suite.yaml",
    ] {
        write(&root, &with_include(entry));
        load_err(&root);
    }

    let duplicate = ROOT.replace(
        "include: [widgets/http.yaml, ./scenarios/orders.yaml]",
        "include: [widgets/http.yaml, ./widgets/http.yaml]",
    );
    write(&root, &duplicate);
    load_err(&root);

    write(
        &dir.path().join("smokey/nested.yaml"),
        "apiVersion: smokey.dev/v1\nkind: SuiteFragment\ninclude: [widgets/http.yaml]\nwidgets: {}\n",
    );
    write(&root, &with_include("nested.yaml"));
    load_err(&root);

    write(
        &dir.path().join("smokey/profiles.yaml"),
        "apiVersion: smokey.dev/v1\nkind: SuiteFragment\nprofiles: {}\nwidgets: {}\n",
    );
    write(&root, &with_include("profiles.yaml"));
    load_err(&root);
}

#[test]
fn duplicate_names_across_files_are_rejected_naming_both_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = layout(dir.path(), "http://127.0.0.1:9");

    let shadow = ROOT.replace(
        "scenarios:\n",
        "widgets:\n  orders-get:\n    http: { url: http://127.0.0.1:9 }\nscenarios:\n",
    );
    write(&root, &shadow);
    let err = load_err(&root);
    assert!(
        err.contains("suite.yaml") && err.contains("widgets/http.yaml"),
        "{err}"
    );

    let clash = ROOT.replace("id: ready", "id: orders");
    write(&root, &clash);
    let err = load_err(&root);
    assert!(
        err.contains("suite.yaml") && err.contains("scenarios/orders.yaml"),
        "{err}"
    );
}

#[test]
fn symlinked_suites_and_includes_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let root = layout(dir.path(), "http://127.0.0.1:9");
    let smokey = dir.path().join("smokey");
    let target = smokey.join("widgets/http.yaml");
    let link = smokey.join("linked.yaml");
    if !symlink_file(&target, &link) {
        eprintln!("skipping: this platform/user cannot create symlinks");
        return;
    }
    write(&root, &with_include("linked.yaml"));
    load_err(&root);

    let alias = dir.path().join("alias-suite.yaml");
    if symlink_file(&root, &alias) {
        load_err(&alias);
    }
}

#[cfg(unix)]
fn symlink_file(target: &Path, link: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

#[cfg(windows)]
fn symlink_file(target: &Path, link: &Path) -> bool {
    std::os::windows::fs::symlink_file(target, link).is_ok()
}

#[test]
fn builtin_widgets_resolve_with_overrides_and_cannot_be_shadowed() {
    let suite = parse_suite(
        r#"apiVersion: smokey.dev/v1
kind: Suite
name: builtins
profiles:
  local:
    endpoints: { api: "http://127.0.0.1:9", mcp: "http://127.0.0.1:10" }
scenarios:
  - id: health
    use: smokey-http-health
    with: { endpoint: api }
  - id: health-live
    use: smokey-http-health
    with: { endpoint: api, path: /health/live }
    expect: { max_latency_ms: 250 }
  - id: catalog
    use: smokey-http-json-get
    with: { endpoint: api, path: /catalog }
  - id: tools
    use: smokey-mcp-tools-list
    with: { endpoint: mcp }
"#,
    )
    .unwrap();
    let profile = resolve_profile(&suite, "local", &EnvSecretSource).unwrap();
    let expanded = expand_suite(&suite, &profile).unwrap();
    let step = |index: usize| &expanded.scenarios[index].steps[0];
    let url = |index: usize| match &step(index).action {
        Action::Http(http) => http.url.clone(),
        other => panic!("expected http, got {other:?}"),
    };
    assert_eq!(url(0).as_deref(), Some("http://127.0.0.1:9/health/ready"));
    assert_eq!(step(0).expect.max_latency_ms, Some(1000));
    assert_eq!(url(1).as_deref(), Some("http://127.0.0.1:9/health/live"));
    assert_eq!(step(1).expect.max_latency_ms, Some(250));
    assert_eq!(step(1).expect.status, step(0).expect.status);
    assert_eq!(url(2).as_deref(), Some("http://127.0.0.1:9/catalog"));
    assert_eq!(
        step(2).expect.content_type.as_deref(),
        Some("application/json")
    );
    match &step(3).action {
        Action::Mcp(mcp) => assert_eq!(mcp.method, "tools/list"),
        other => panic!("expected mcp, got {other:?}"),
    }
    assert_eq!(step(3).expect.json_paths_present, ["$.result.tools"]);

    let listing = list_suite(&suite, Some("local")).unwrap();
    assert_eq!(listing.required_endpoints, ["api", "mcp"]);
    let lint = lint_suite(&suite);
    assert!(
        lint.findings.iter().all(|f| f.code != "SMK005"),
        "{:?}",
        lint.findings
    );

    let base = "apiVersion: smokey.dev/v1\nkind: Suite\nname: shadow\n";
    let shadow = format!(
        "{base}widgets:\n  smokey-http-health:\n    http: {{ url: http://127.0.0.1:9 }}\n\
         scenarios:\n  - id: a\n    use: smokey-http-health\n"
    );
    assert!(matches!(
        parse_suite(&shadow),
        Err(SmokeyError::Validation(_))
    ));
    let unknown = format!("{base}scenarios:\n  - id: a\n    use: smokey-nope\n");
    assert!(matches!(
        parse_suite(&unknown),
        Err(SmokeyError::Validation(_))
    ));
    let missing_param = format!("{base}scenarios:\n  - id: a\n    use: smokey-http-health\n");
    let suite = parse_suite(&missing_param).unwrap();
    assert!(list_suite(&suite, None).is_err());
}

#[test]
fn fragments_cannot_shadow_builtins() {
    let dir = tempfile::tempdir().unwrap();
    let root = layout(dir.path(), "http://127.0.0.1:9");
    write(
        &dir.path().join("smokey/widgets/http.yaml"),
        &WIDGETS.replace("orders-get:", "smokey-http-health:"),
    );
    load_err(&root);
}

/// Serves `/health/ready` and `/orders` as JSON; everything else is 404.
async fn service() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut reader = BufReader::new(&mut socket);
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).await.unwrap() == 0 || header == "\r\n" {
                        break;
                    }
                }
                let (status, body) = if line.starts_with("GET /health/ready ") {
                    ("200 OK", r#"{"status":"ready"}"#)
                } else if line.starts_with("GET /orders ") {
                    ("200 OK", r#"{"orders":[]}"#)
                } else {
                    ("404 Not Found", "{}")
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

async fn smokey(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smokey"))
        .args(args)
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
async fn cli_commands_compose_the_multi_file_suite_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let root = layout(dir.path(), &service().await);
    let path = root.to_str().unwrap();

    let check = smokey(&["check", path, "--profile", "local"]).await;
    assert!(check.status.success(), "{}", text(&check.stderr));
    assert!(text(&check.stdout).contains("3 scenario case(s)"));

    let list = smokey(&["list", "--suite", path, "--json"]).await;
    assert!(list.status.success(), "{}", text(&list.stderr));
    let listing: Value = serde_json::from_slice(&list.stdout).unwrap();
    let ids: Vec<&str> = listing["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["ready", "orders", "orders-json"]);

    let lint = smokey(&["lint", path, "--json", "--deny-warnings"]).await;
    assert!(lint.status.success(), "{}", text(&lint.stdout));
    let report: Value = serde_json::from_slice(&lint.stdout).unwrap();
    assert!(
        report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| f["code"] != "SMK005"),
        "{report}"
    );

    let proof = dir.path().join("proof.json");
    let run = smokey(&[
        "run",
        path,
        "--profile",
        "local",
        "--proof",
        proof.to_str().unwrap(),
    ])
    .await;
    assert!(
        run.status.success(),
        "{}{}",
        text(&run.stdout),
        text(&run.stderr)
    );
    let receipt: Value = serde_json::from_slice(&std::fs::read(&proof).unwrap()).unwrap();
    let loaded = load_suite_from_path(&root).unwrap();
    assert_eq!(receipt["verdict"], "passed");
    assert_eq!(receipt["suite_sha256"], loaded.suite_sha256);
    assert_eq!(
        receipt["included_files"],
        serde_json::to_value(&loaded.included_files).unwrap()
    );

    write(&root, &with_include("../escape.yaml"));
    let rejected = smokey(&["check", path]).await;
    assert_eq!(rejected.status.code(), Some(2));
}
