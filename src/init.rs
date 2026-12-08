//! `smokey init`: scaffolds a portable starter suite built on the shipped `smokey-*` widgets.

use std::fs::OpenOptions;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail};

const HEADER: &str = "\
# Smokey starter suite. Validate offline with `smokey check` and `smokey lint`, then run
# `smokey run <this file> --profile local` (or `--profile staging`).
apiVersion: smokey.dev/v1
kind: Suite
name: my-service
";

const VERSION_CHECK: &str = r#"  - id: version
    tags: [smoke]
    http: { method: GET, endpoint: api, path: /version }
    expect:
      status: 200
      max_latency_ms: 2000
      content_type: application/json
      json_paths_present: ["$.version"]
"#;

const MCP_CHECK: &str = "  - id: mcp-tools
    tags: [smoke, mcp]
    use: smokey-mcp-tools-list
    with: { endpoint: mcp }
    expect: { max_latency_ms: 2000 }
";

/// Renders the starter suite; `mcp` adds an MCP endpoint and a `tools/list` probe.
pub fn starter_suite(mcp: bool) -> String {
    let profile = |name: &str, api: &str, mcp_url: &str| {
        let mut out = format!("  {name}:\n    endpoints:\n      api: {api}\n");
        if mcp {
            out.push_str(&format!("      mcp: {mcp_url}\n"));
        }
        out
    };
    let mut suite = format!(
        "{HEADER}profiles:\n{}{}scenarios:\n  - id: ready\n    tags: [smoke]\n    \
         use: smokey-http-health\n    with: {{ endpoint: api }}\n{VERSION_CHECK}",
        profile("local", "http://127.0.0.1:8080", "http://127.0.0.1:8081"),
        profile(
            "staging",
            "https://api.staging.example.invalid",
            "https://mcp.staging.example.invalid"
        ),
    );
    if mcp {
        suite.push_str(MCP_CHECK);
    }
    suite
}

/// A `.yaml`/`.yml` target is the suite file itself; anything else is a directory.
fn suite_path(target: &Path) -> PathBuf {
    match target.extension().and_then(|ext| ext.to_str()) {
        Some("yaml" | "yml") => target.to_path_buf(),
        _ => target.join("suite.yaml"),
    }
}

/// Writes the starter suite, refusing to replace an existing file unless `force` is set.
pub fn init(target: &Path, mcp: bool, force: bool) -> Result<ExitCode> {
    let path = suite_path(target);
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create directory {}", parent.display()))?;
    }
    let mut options = OpenOptions::new();
    options.write(true);
    if force {
        options.create(true).truncate(true);
    } else {
        options.create_new(true);
    }
    let mut file = match options.open(&path) {
        Err(err) if err.kind() == ErrorKind::AlreadyExists => bail!(
            "{} already exists; pass --force to overwrite it",
            path.display()
        ),
        opened => opened.with_context(|| format!("cannot create {}", path.display()))?,
    };
    file.write_all(starter_suite(mcp).as_bytes())
        .with_context(|| format!("cannot write {}", path.display()))?;
    println!(
        "smokey init: wrote {0} (next: `smokey check {0}`, then `smokey lint {0}`)",
        path.display()
    );
    Ok(ExitCode::SUCCESS)
}
