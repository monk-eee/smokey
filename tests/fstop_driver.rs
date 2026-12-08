use std::{collections::BTreeMap, fs, path::Path, process::Command};

use smokey::driver::{FstopConfig, FstopLifecycle};
use smokey::drivers::fstop::{FstopCliAdapter, resolve_endpoint_vars};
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
        teardown: false,
        binary: Some(binary.to_str().unwrap().into()),
    }
}

#[tokio::test]
async fn lifecycle_uses_pack_directory_and_binds_discovered_urls() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = fixture(tmp.path());
    let cli = FstopCliAdapter;
    let found = cli.bring_up(&cfg).await.unwrap();
    assert_eq!(found.project, "local-api");
    let vars = resolve_endpoint_vars(&cfg, &found);
    assert_eq!(vars["base_url"], "http://127.0.0.1:8000");
    assert_eq!(vars["api_url"], vars["base_url"]);
    assert_eq!(vars["web_url"], "http://[::1]:8001");
    cfg.endpoint_var = Some("selected".into());
    cfg.component = Some("web".into());
    let vars = resolve_endpoint_vars(&cfg, &found);
    assert_eq!(vars["selected"], vars["web_url"]);
    assert!(!vars.contains_key("base_url"));
    cli.tear_down(&found.project, &cfg).await.unwrap();
    cfg.teardown = true;
    cli.tear_down(&found.project, &cfg).await.unwrap();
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
            FstopCliAdapter.bring_up(&cfg).await,
            Err(SmokeyError::Fstop(_))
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
            FstopCliAdapter
                .tear_down("local-api", &cfg)
                .await
                .unwrap_err()
        } else {
            FstopCliAdapter.bring_up(&cfg).await.unwrap_err()
        };
        assert!(matches!(error, SmokeyError::Fstop(_)));
        assert!(!error.to_string().contains("private child diagnostics"));
    }
    cfg.binary = Some(path.join("missing-fstop").to_str().unwrap().into());
    assert!(matches!(
        FstopCliAdapter.bring_up(&cfg).await,
        Err(SmokeyError::Fstop(_))
    ));
}
