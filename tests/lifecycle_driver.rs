use std::{collections::BTreeMap, fs, path::Path, process::Command};

use smokey::driver::{EnvironmentLifecycle, FstopConfig};
use smokey::drivers::lifecycle::{
    LifecycleCliAdapter, resolve_endpoint_vars, resolve_named_endpoints,
};
use smokey::error::SmokeyError;

// A native shim avoids shebang/PATHEXT differences and never invokes a shell.
fn fixture(root: &Path) -> FstopConfig {
    let source = root.join("fake.rs");
    fs::write(
        &source,
        r#"
use std::{env, fs, io::Write};
fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    let mut log = fs::OpenOptions::new().create(true).append(true).open("calls").unwrap();
    writeln!(log, "{}", args.join("|")).unwrap();
    if fs::read_to_string("fail").ok().as_ref() == args.first() {
        print!("{}", fs::read_to_string("failure-output").unwrap_or_default());
        eprintln!("private child diagnostics");
        std::process::exit(19);
    }
    match args[0].as_str() {
        "dev" | "env" => print!("{}", fs::read_to_string(&args[0]).unwrap()),
        "down" => (),
        _ => std::process::exit(2)
    }
}
"#,
    )
    .unwrap();
    let binary = root.join(format!("fake fstop{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .arg(source)
            .arg("-o")
            .arg(&binary)
            .status()
            .unwrap()
            .success()
    );
    fs::write(
        root.join("dev"),
        r#"{"project":"local-api","data":{"project":"local-api"}}"#,
    )
    .unwrap();
    fs::write(
        root.join("env"),
        r#"{"data":{"endpoints":{"api.http":"http://127.0.0.1:8000","web":"http://[::1]:8001"}}}"#,
    )
    .unwrap();
    FstopConfig {
        pack: root.join("pack.yaml").to_str().unwrap().into(),
        scenario: Some("local".into()),
        slot: BTreeMap::from([
            ("db".into(), "stub".into()),
            ("cache".into(), "test".into()),
        ]),
        component: Some("api".into()),
        endpoint_var: None,
        endpoints: BTreeMap::new(),
        teardown: false,
        clean: false,
        binary: Some(binary.to_str().unwrap().into()),
    }
}

#[tokio::test]
async fn inline_endpoints_do_not_require_resources() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = fixture(tmp.path());
    fs::write(tmp.path().join("dev"), r#"{"schema":"fstop.cli.v1","outcome":"succeeded","project":"local-api","data":{"project":"local-api","endpoints":{"api.http":"http://127.0.0.1:8081"},"seeded":true},"error":null}"#).unwrap();
    fs::remove_file(tmp.path().join("env")).unwrap();
    let found = LifecycleCliAdapter.bring_up(&cfg.into()).await.unwrap();
    assert_eq!(found.endpoints["api.http"], "http://127.0.0.1:8081");
    assert_eq!(found.seeded, Some(true));
    assert_eq!(
        fs::read_to_string(tmp.path().join("calls"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[tokio::test]
async fn lifecycle_uses_pack_directory_and_binds_discovered_urls() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = fixture(tmp.path());
    let cli = LifecycleCliAdapter;
    let found = cli.bring_up(&cfg.clone().into()).await.unwrap();
    assert_eq!(found.project, "local-api");
    assert_eq!(found.seeded, None);
    let vars = resolve_endpoint_vars(&cfg, &found);
    assert_eq!(vars["base_url"], "http://127.0.0.1:8000");
    assert_eq!(vars["api_url"], vars["base_url"]);
    assert_eq!(vars["web_url"], "http://[::1]:8001");
    cfg.endpoint_var = Some("selected".into());
    cfg.component = Some("web".into());
    let vars = resolve_endpoint_vars(&cfg, &found);
    assert_eq!(vars["selected"], vars["web_url"]);
    assert!(!vars.contains_key("base_url"));
    cli.tear_down(&found.project, &cfg.clone().into())
        .await
        .unwrap();
    cfg.teardown = true;
    cli.tear_down(&found.project, &cfg.into()).await.unwrap();
    let calls = fs::read_to_string(tmp.path().join("calls")).unwrap();
    assert_eq!(
        calls.lines().collect::<Vec<_>>(),
        [
            "dev|--up-only|--pack|.|--json|--scenario|local|--slot|cache=test|--slot|db=stub",
            "env|resources|local-api|--json",
            "down|--pack|."
        ]
    );
}

#[tokio::test]
async fn empty_inline_endpoints_fall_back_and_preserve_seed_status() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = fixture(tmp.path());
    fs::write(
        tmp.path().join("dev"),
        r#"{"project":"local-api","outcome":"ok","data":{"endpoints":{},"seeded":false}}"#,
    )
    .unwrap();
    let found = LifecycleCliAdapter.bring_up(&cfg.into()).await.unwrap();
    assert_eq!(found.seeded, Some(false));
    assert_eq!(found.endpoints["api.http"], "http://127.0.0.1:8000");
    let calls = fs::read_to_string(tmp.path().join("calls")).unwrap();
    assert_eq!(calls.lines().nth(1), Some("env|resources|local-api|--json"));
}

#[tokio::test]
async fn named_services_resolve_together_or_clean_up() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = fixture(tmp.path());
    cfg.teardown = true;
    cfg.clean = true;
    cfg.component = Some("mcp".into());
    cfg.endpoints = BTreeMap::from([
        ("mcp".into(), "mcp".into()),
        ("api".into(), "backend".into()),
        ("search".into(), "index.http".into()),
    ]);
    let mut data = serde_json::json!({"project":"local-api","outcome":"succeeded","data":{
        "endpoints":{"mcp":"http://127.0.0.1:1","backend.http":"http://localhost:2","index.http":"http://[::1]:3"},
        "seeded":[{"id":"fixture","outcome":"succeeded"}]
    }});
    fs::write(tmp.path().join("dev"), data.to_string()).unwrap();
    let found = LifecycleCliAdapter
        .bring_up(&cfg.clone().into())
        .await
        .unwrap();
    assert_eq!(found.seeded, Some(true));
    let names = resolve_named_endpoints(&cfg.endpoints, &found);
    let vars = resolve_endpoint_vars(&cfg, &found);
    for (alias, component) in [
        ("mcp", "mcp"),
        ("api", "backend.http"),
        ("search", "index.http"),
    ] {
        assert_eq!(names[alias], found.endpoints[component]);
        assert_eq!(vars[&format!("{alias}_url")], names[alias]);
    }
    LifecycleCliAdapter
        .tear_down(&found.project, &cfg.clone().into())
        .await
        .unwrap();
    data["data"]["endpoints"] = serde_json::json!({"mcp":"http://localhost:1"});
    fs::write(tmp.path().join("dev"), data.to_string()).unwrap();
    let SmokeyError::Lifecycle(message) =
        LifecycleCliAdapter.bring_up(&cfg.into()).await.unwrap_err()
    else {
        panic!("expected FSTOP error")
    };
    assert!(message.contains("backend") && message.contains("index.http"));
    let calls = fs::read_to_string(tmp.path().join("calls")).unwrap();
    assert_eq!(calls.lines().collect::<Vec<_>>().len(), 4);
    assert_eq!(calls.lines().nth(1), Some("down|--pack|.|--clean"));
    assert_eq!(calls.lines().last(), Some("down|--pack|.|--clean"));
}

#[tokio::test]
async fn failures_expose_only_the_bounded_structured_diagnostic() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path();
    let cfg = fixture(path);
    let json = serde_json::json!({"project":"local-api","outcome":"failed","error":{
        "message":format!("Seed\n job failed: {} in local: {}private tail", env!("CARGO_PKG_NAME"), "a".repeat(240)),
        "context":"private context"
    }});
    for exit_failure in [false, true] {
        fs::write(path.join("dev"), json.to_string()).unwrap();
        if exit_failure {
            fs::write(path.join("fail"), "dev").unwrap();
            fs::write(path.join("failure-output"), json.to_string()).unwrap();
        }
        let SmokeyError::Lifecycle(reason) = LifecycleCliAdapter
            .bring_up(&cfg.clone().into())
            .await
            .unwrap_err()
        else {
            panic!("expected FSTOP error")
        };
        let (_, diagnostic) = reason.split_once("): ").unwrap();
        assert!(diagnostic.starts_with("Seed job failed: "));
        assert_eq!(diagnostic.chars().count(), 240);
        assert!(!diagnostic.contains(env!("CARGO_PKG_NAME")));
        assert!(!diagnostic.contains("local"));
        assert!(!reason.contains("private"));
    }
    fs::write(path.join("failure-output"), "private stdout").unwrap();
    let error = LifecycleCliAdapter.bring_up(&cfg.into()).await.unwrap_err();
    assert!(!error.to_string().contains("private"));
}

#[tokio::test]
async fn lifecycle_failures_are_typed_and_discovery_failure_cleans_up() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path();
    let mut cfg = fixture(path);
    cfg.pack = path.to_str().unwrap().into();
    cfg.teardown = true;
    for json in [
        "not JSON",
        r#"{"data":{}}"#,
        r#"{"data":{"endpoints":{"api":"https://example.com"}}}"#,
        r#"{"data":{"endpoints":{"other":"http://localhost:9000"}}}"#,
    ] {
        fs::write(path.join("env"), json).unwrap();
        assert!(matches!(
            LifecycleCliAdapter.bring_up(&cfg.clone().into()).await,
            Err(SmokeyError::Lifecycle(_))
        ));
        assert_eq!(
            fs::read_to_string(path.join("calls"))
                .unwrap()
                .lines()
                .last(),
            Some("down|--pack|.")
        );
    }
    for operation in ["dev", "env", "down"] {
        fs::write(path.join("fail"), operation).unwrap();
        let error = if operation == "down" {
            LifecycleCliAdapter
                .tear_down("local-api", &cfg.clone().into())
                .await
                .unwrap_err()
        } else {
            LifecycleCliAdapter
                .bring_up(&cfg.clone().into())
                .await
                .unwrap_err()
        };
        assert!(matches!(error, SmokeyError::Lifecycle(_)));
        assert!(!error.to_string().contains("private child diagnostics"));
    }
    cfg.binary = Some(path.join("missing-fstop").to_str().unwrap().into());
    assert!(matches!(
        LifecycleCliAdapter.bring_up(&cfg.into()).await,
        Err(SmokeyError::Lifecycle(_))
    ));
}
