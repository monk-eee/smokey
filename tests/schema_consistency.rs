//! Scenario model consistency gate (spec §9.1): every example suite and every documented suite
//! snippet must parse and validate against `src/core/schema.rs`.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use smokey::core::builtins::BUILTIN_WIDGETS_YAML;
use smokey::core::{builtin_widgets, list_suite, parse_suite, validate_all_profiles};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn assert_canonical(label: &str, yaml: &str) {
    let suite = parse_suite(yaml).unwrap_or_else(|err| panic!("{label}: {err}"));
    validate_all_profiles(&suite).unwrap_or_else(|err| panic!("{label}: {err}"));
}

/// Fenced YAML blocks containing a suite `apiVersion`, with their 1-based opening line.
fn suite_blocks(markdown: &str) -> Vec<(usize, String)> {
    let mut blocks = Vec::new();
    let mut open: Option<(usize, String)> = None;
    for (index, line) in markdown.lines().enumerate() {
        let fence = line.trim_start();
        match open.take() {
            None if fence.starts_with("```yaml") || fence.starts_with("```yml") => {
                open = Some((index + 1, String::new()));
            }
            None => {}
            Some((start, body)) if fence.starts_with("```") => {
                if body.contains("apiVersion: smokey.dev/v1") {
                    blocks.push((start, body));
                }
            }
            Some((start, mut body)) => {
                body.push_str(line);
                body.push('\n');
                open = Some((start, body));
            }
        }
    }
    assert!(open.is_none(), "unterminated YAML fence");
    blocks
}

/// The documented `lifecycle:` profile block is the Proposed public name (spec §6.2, Track F3)
/// of the implemented profile lifecycle hook. Until the schema accepts it, translate it so every
/// other field is still checked strictly. Delete this shim once `lifecycle:` parses natively.
fn with_implemented_lifecycle(yaml: &str) -> Option<String> {
    let mut doc: Value = serde_yaml_ng::from_str(yaml).expect("snippet is YAML");
    let profiles = doc.get_mut("profiles")?.as_object_mut()?;
    let mut translated = false;
    for profile in profiles.values_mut().filter_map(Value::as_object_mut) {
        let Some(Value::Object(hook)) = profile.remove("lifecycle") else {
            continue;
        };
        for key in hook.keys() {
            assert!(
                [
                    "command",
                    "up",
                    "discover",
                    "down",
                    "endpoints",
                    "teardown",
                    "clean"
                ]
                .contains(&key.as_str()),
                "unknown lifecycle field '{key}'"
            );
        }
        let mut implemented = Map::new();
        implemented.insert("pack".into(), ".".into());
        for key in ["endpoints", "teardown", "clean"] {
            if let Some(value) = hook.get(key) {
                implemented.insert(key.into(), value.clone());
            }
        }
        profile.insert("fstop".into(), Value::Object(implemented));
        translated = true;
    }
    translated.then(|| serde_yaml_ng::to_string(&doc).expect("re-serialize snippet"))
}

#[test]
fn every_example_suite_is_canonical() {
    let mut checked = 0;
    let dir = root().join("examples");
    for entry in std::fs::read_dir(&dir).expect("examples/ exists") {
        let path = entry.expect("dir entry").path();
        let ext = path.extension().and_then(|ext| ext.to_str());
        if !matches!(ext, Some("yaml" | "yml")) {
            continue;
        }
        let yaml = std::fs::read_to_string(&path).expect("read example");
        assert_canonical(&path.display().to_string(), &yaml);
        checked += 1;
    }
    assert!(checked >= 3, "expected the example suites, found {checked}");
}

#[test]
fn every_documented_suite_snippet_is_canonical() {
    for doc in [Path::new("README.md"), Path::new("docs/specs/smokey.md")] {
        let markdown = std::fs::read_to_string(root().join(doc)).expect("read document");
        let blocks = suite_blocks(&markdown);
        assert!(!blocks.is_empty(), "{}: no suite snippets", doc.display());
        for (line, yaml) in blocks {
            let label = format!("{}:{line}", doc.display());
            match with_implemented_lifecycle(&yaml) {
                Some(translated) => {
                    assert!(
                        parse_suite(&yaml).is_err(),
                        "{label}: `lifecycle:` now parses natively; remove the test shim"
                    );
                    assert_canonical(&label, &translated);
                }
                None => assert_canonical(&label, &yaml),
            }
        }
    }
}

/// ADR-0007: every built-in widget body also validates as a local widget through `parse_suite()`.
#[test]
fn every_builtin_widget_is_canonical() {
    let local = BUILTIN_WIDGETS_YAML
        .replace("kind: SuiteFragment", "kind: Suite\nname: builtins")
        .replace("  smokey-", "  builtin-");
    let mut yaml = format!(
        "{local}profiles:\n  local:\n    endpoints: {{ api: http://127.0.0.1:9 }}\nscenarios:\n"
    );
    for name in builtin_widgets().keys() {
        let local_name = name.replacen("smokey-", "builtin-", 1);
        yaml.push_str(&format!(
            "  - id: {local_name}\n    use: {local_name}\n    with: {{ endpoint: api, path: /p }}\n"
        ));
    }
    assert_canonical("built-in widgets", &yaml);
    let suite = parse_suite(&yaml).expect("built-ins parse");
    assert_eq!(suite.widgets.len(), builtin_widgets().len());
    list_suite(&suite, Some("local")).expect("built-ins expand");
}
