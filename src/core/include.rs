//! Static, one-level `include:` composition of `kind: SuiteFragment` files (ADR-0007).
//!
//! Resolution happens once, before validation and expansion. The merged result is exactly a
//! canonical single-file [`Suite`]: root scenarios first, then each fragment's in `include:`
//! order. Paths stay inside the root suite's directory and never follow symlinks.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use super::hash::sha256_hex;
use super::schema::{SUITE_API_VERSION, Scenario, Suite, Widget, parse_unresolved};
use crate::error::SmokeyError;

/// `kind` of an included file.
pub const FRAGMENT_KIND: &str = "SuiteFragment";

/// Keys only the root `smokey/suite.yaml` may declare.
const ROOT_ONLY: [&str; 7] = [
    "name",
    "description",
    "defaults",
    "profiles",
    "require_vars",
    "setup",
    "teardown",
];

/// A `kind: SuiteFragment` document: only `widgets:` and/or `scenarios:`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Fragment {
    #[serde(rename = "apiVersion")]
    _api_version: String,
    #[serde(rename = "kind")]
    _kind: String,
    #[serde(default)]
    pub widgets: BTreeMap<String, Widget>,
    #[serde(default)]
    pub scenarios: Vec<Scenario>,
}

/// Parses a fragment strictly, rejecting nested `include:` and root-only keys by name.
pub(crate) fn parse_fragment(yaml: &str) -> Result<Fragment, SmokeyError> {
    let raw: serde_yaml_ng::Mapping =
        serde_yaml_ng::from_str(yaml).map_err(|err| SmokeyError::Parse(err.to_string()))?;
    let has = |key: &str| raw.contains_key(key);
    let text = |key: &str| raw.get(key).and_then(serde_yaml_ng::Value::as_str);
    if text("apiVersion") != Some(SUITE_API_VERSION) {
        return Err(SmokeyError::Validation(format!(
            "fragment apiVersion must be '{SUITE_API_VERSION}'"
        )));
    }
    if text("kind") != Some(FRAGMENT_KIND) {
        return Err(SmokeyError::Validation(format!(
            "included files must declare `kind: {FRAGMENT_KIND}`"
        )));
    }
    if has("include") {
        return Err(SmokeyError::Validation(
            "fragments cannot `include:` further files (composition is one level deep)".into(),
        ));
    }
    if let Some(key) = ROOT_ONLY.iter().find(|key| has(key)) {
        return Err(SmokeyError::Validation(format!(
            "`{key}:` may only be declared in the root suite, not in a fragment"
        )));
    }
    if !has("widgets") && !has("scenarios") {
        return Err(SmokeyError::Validation(
            "fragment must declare `widgets:` and/or `scenarios:`".into(),
        ));
    }
    serde_yaml_ng::from_str(yaml).map_err(|err| SmokeyError::Parse(err.to_string()))
}

/// One resolved included file, as recorded in proof receipts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IncludedFile {
    /// Normalized path relative to the root suite's directory (`/`-separated).
    pub path: String,
    pub sha256: String,
}

/// A validated suite with its `include:` files merged in.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedSuite {
    pub suite: Suite,
    /// SHA-256 of the root file bytes, or of every file (path- and length-framed) with includes.
    pub suite_sha256: String,
    /// Included files in `include:` order.
    pub included_files: Vec<IncludedFile>,
}

/// Reads, composes, and validates a suite from disk.
pub fn load_suite_from_path(path: &Path) -> Result<LoadedSuite, SmokeyError> {
    reject_symlink(path, &path.display().to_string())?;
    let root_bytes = read(path, &path.display().to_string())?;
    let root_text = utf8(&root_bytes, &path.display().to_string())?;
    let mut suite = parse_unresolved(root_text)?;
    let includes = std::mem::take(&mut suite.include);
    if includes.is_empty() {
        suite.validate()?;
        return Ok(LoadedSuite {
            suite,
            suite_sha256: sha256_hex(&root_bytes),
            included_files: Vec::new(),
        });
    }
    let dir = path.parent().unwrap_or_else(|| Path::new(""));
    let root_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let root_label = root_name.clone();
    let mut widget_origin: BTreeMap<String, String> = suite
        .widgets
        .keys()
        .map(|name| (name.clone(), root_label.clone()))
        .collect();
    let mut scenario_origin: BTreeMap<String, String> = BTreeMap::new();
    for scenario in &suite.scenarios {
        scenario_origin
            .entry(scenario.id.clone())
            .or_insert_with(|| root_label.clone());
    }
    let mut framed = Vec::new();
    frame(&mut framed, "", &root_bytes);
    let mut seen = BTreeSet::new();
    let mut included_files = Vec::new();
    for raw in &includes {
        let rel = normalize(raw)?;
        let ctx = |err: SmokeyError| include_error(&rel, err);
        if rel == root_name {
            return Err(ctx(SmokeyError::Validation(
                "a suite cannot include itself".into(),
            )));
        }
        if !seen.insert(rel.clone()) {
            return Err(ctx(SmokeyError::Validation(
                "file is included more than once".into(),
            )));
        }
        let full = dir.join(&rel);
        let mut walked = dir.to_path_buf();
        for part in rel.split('/') {
            walked.push(part);
            reject_symlink(&walked, &rel).map_err(ctx)?;
        }
        let bytes = read(&full, &rel)?;
        let fragment = parse_fragment(utf8(&bytes, &rel)?).map_err(ctx)?;
        for (name, widget) in fragment.widgets {
            if let Some(first) = widget_origin.insert(name.clone(), rel.clone()) {
                return Err(SmokeyError::Validation(format!(
                    "duplicate widget '{name}' declared in {first} and {rel}"
                )));
            }
            suite.widgets.insert(name, widget);
        }
        for scenario in fragment.scenarios {
            if let Some(first) = scenario_origin.insert(scenario.id.clone(), rel.clone()) {
                return Err(SmokeyError::Validation(format!(
                    "duplicate scenario id '{}' declared in {first} and {rel}",
                    scenario.id
                )));
            }
            suite.scenarios.push(scenario);
        }
        frame(&mut framed, &rel, &bytes);
        included_files.push(IncludedFile {
            path: rel,
            sha256: sha256_hex(&bytes),
        });
    }
    suite.validate()?;
    Ok(LoadedSuite {
        suite,
        suite_sha256: sha256_hex(&framed),
        included_files,
    })
}

/// Appends `<path len>:<path><byte len>:<bytes>` so no two file sets share a digest input.
fn frame(out: &mut Vec<u8>, label: &str, bytes: &[u8]) {
    out.extend_from_slice(format!("{}:{label}{}:", label.len(), bytes.len()).as_bytes());
    out.extend_from_slice(bytes);
}

/// Validates an `include:` entry and returns it as a `/`-separated relative path.
fn normalize(raw: &str) -> Result<String, SmokeyError> {
    let bad = |why: &str| include_error(raw, SmokeyError::Validation(why.into()));
    if raw.contains("://") {
        return Err(bad("URLs are not allowed; include local files only"));
    }
    if raw.contains(['*', '?', '[', ']', '{', '}']) {
        return Err(bad("globs are not allowed; list each file explicitly"));
    }
    if raw.contains('\\') {
        return Err(bad("use `/` as the path separator"));
    }
    let path = Path::new(raw);
    if path.is_absolute() || raw.starts_with('/') {
        return Err(bad("absolute paths are not allowed"));
    }
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(bad(
                    "`..` is not allowed; paths must stay inside the suite directory",
                ));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(bad("absolute paths are not allowed"));
            }
        }
    }
    if parts.is_empty() {
        return Err(bad("path is empty"));
    }
    Ok(parts.join("/"))
}

fn reject_symlink(path: &Path, label: &str) -> Result<(), SmokeyError> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|err| SmokeyError::Validation(format!("cannot read '{label}': {err}")))?;
    if meta.file_type().is_symlink() {
        return Err(SmokeyError::Validation(format!(
            "'{label}' is a symlink; suites and included files must be regular files"
        )));
    }
    Ok(())
}

fn read(path: &Path, label: &str) -> Result<Vec<u8>, SmokeyError> {
    std::fs::read(path)
        .map_err(|err| SmokeyError::Validation(format!("cannot read '{label}': {err}")))
}

fn utf8<'a>(bytes: &'a [u8], label: &str) -> Result<&'a str, SmokeyError> {
    std::str::from_utf8(bytes)
        .map_err(|_| SmokeyError::Parse(format!("'{label}' is not valid UTF-8")))
}

fn include_error(path: &str, err: SmokeyError) -> SmokeyError {
    match err {
        SmokeyError::Validation(detail) => {
            SmokeyError::Validation(format!("include '{path}': {detail}"))
        }
        SmokeyError::Parse(detail) => SmokeyError::Parse(format!("include '{path}': {detail}")),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_accepts_relative_and_rejects_escapes() {
        assert_eq!(
            normalize("./widgets/http.yaml").ok().as_deref(),
            Some("widgets/http.yaml")
        );
        for bad in [
            "../x.yaml",
            "widgets/../../x.yaml",
            "/etc/x.yaml",
            "https://example.invalid/x.yaml",
            "widgets/*.yaml",
            "widgets\\x.yaml",
            ".",
        ] {
            assert!(
                matches!(normalize(bad), Err(SmokeyError::Validation(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn fragments_reject_nested_includes_and_root_only_keys() {
        let head = "apiVersion: smokey.dev/v1\nkind: SuiteFragment\n";
        let nested = format!("{head}include: [x.yaml]\nwidgets: {{}}\n");
        assert!(matches!(
            parse_fragment(&nested),
            Err(SmokeyError::Validation(_))
        ));
        let profiles = format!("{head}profiles: {{}}\nwidgets: {{}}\n");
        assert!(matches!(
            parse_fragment(&profiles),
            Err(SmokeyError::Validation(_))
        ));
        let empty = head.to_string();
        assert!(matches!(
            parse_fragment(&empty),
            Err(SmokeyError::Validation(_))
        ));
        let wrong_kind = "apiVersion: smokey.dev/v1\nkind: Suite\nwidgets: {}\n";
        assert!(matches!(
            parse_fragment(wrong_kind),
            Err(SmokeyError::Validation(_))
        ));
        let typo = format!("{head}widget: {{}}\n");
        assert!(parse_fragment(&typo).is_err());
    }

    #[test]
    fn framing_distinguishes_path_and_content_boundaries() {
        let digest = |files: &[(&str, &[u8])]| {
            let mut out = Vec::new();
            for (label, bytes) in files {
                frame(&mut out, label, bytes);
            }
            sha256_hex(&out)
        };
        assert_ne!(digest(&[("a", b"bc")]), digest(&[("ab", b"c")]));
        assert_ne!(
            digest(&[("a", b"x"), ("b", b"y")]),
            digest(&[("b", b"y"), ("a", b"x")])
        );
    }
}
