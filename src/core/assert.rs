//! Assertion evaluation and response extractors shared by every protocol (ADR-0003).

use std::borrow::Cow;
use std::collections::BTreeMap;

use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use super::jsonpath::JsonPath;
use super::schema::{Expect, Extractor, HeaderExpect, JsonRpcOutcome};
use crate::driver::StepResponse;

/// Structured diagnostic for one failed check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AssertionFailure {
    pub check: String,
    pub expected: String,
    pub observed: String,
}

impl AssertionFailure {
    pub fn new(
        check: impl Into<String>,
        expected: impl Into<String>,
        observed: impl Into<String>,
    ) -> Self {
        Self {
            check: check.into(),
            expected: expected.into(),
            observed: observed.into(),
        }
    }

    /// One-line human summary.
    pub fn message(&self) -> String {
        format!(
            "{}: expected {}, observed {}",
            self.check, self.expected, self.observed
        )
    }
}

const MISSING: &str = "<missing>";

/// Case-insensitive response header lookup.
pub fn header<'a>(response: &'a StepResponse, name: &str) -> Option<&'a str> {
    response
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// Parsed JSON body: the driver's `json`, else the body if it parses as JSON.
fn response_json(response: &StepResponse) -> Option<Cow<'_, Value>> {
    match &response.json {
        Some(json) => Some(Cow::Borrowed(json)),
        None => serde_json::from_str(&response.body).ok().map(Cow::Owned),
    }
}

fn select(json: Option<&Value>, path: &str) -> Result<Option<Value>, String> {
    let path = JsonPath::parse(path)?;
    Ok(json.and_then(|json| path.select(json)).cloned())
}

fn show(value: Option<&str>) -> String {
    value.map_or_else(|| MISSING.to_string(), quote)
}

/// Wraps raw text in quotes without escaping, so the redactor still matches secrets verbatim.
fn quote(text: &str) -> String {
    format!("\"{text}\"")
}

fn show_json(value: Option<&Value>) -> String {
    value.map_or_else(|| MISSING.to_string(), Value::to_string)
}

/// Outcome of one configured check, passing or failing (used by proof receipts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AssertionResult {
    pub check: String,
    pub passed: bool,
    pub expected: String,
    pub observed: String,
}

/// Evaluates every configured check, returning all failures (empty means pass).
pub fn evaluate(expect: &Expect, response: &StepResponse) -> Vec<AssertionFailure> {
    evaluate_all(expect, response)
        .into_iter()
        .filter(|result| !result.passed)
        .map(|result| AssertionFailure::new(result.check, result.expected, result.observed))
        .collect()
}

fn shown<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(|| MISSING.to_string(), |value| value.to_string())
}

/// Evaluates every configured check in a stable order, recording passes and failures.
pub fn evaluate_all(expect: &Expect, response: &StepResponse) -> Vec<AssertionResult> {
    let mut results = Vec::new();
    let mut record = |check: String, passed: bool, expected: String, observed: String| {
        results.push(AssertionResult {
            check,
            passed,
            expected,
            observed,
        });
    };
    let json = response_json(response);
    let json = json.as_deref();
    let found = |ok: bool, text: &str| if ok { "found".to_string() } else { quote(text) };

    if let Some(status) = &expect.status {
        let ok = response.status.is_some_and(|code| status.accepts(code));
        record(
            "status".into(),
            ok,
            status.to_string(),
            shown(response.status),
        );
    }
    if let Some(code) = expect.exit_code {
        let ok = response.exit_code == Some(code);
        record(
            "exit_code".into(),
            ok,
            code.to_string(),
            shown(response.exit_code),
        );
    }
    for (name, rule) in &expect.headers {
        let actual = header(response, name);
        let (ok, expected) = header_check(rule, actual);
        record(format!("header:{name}"), ok, expected, show(actual));
    }
    if let Some(media) = &expect.content_type {
        let actual = header(response, "content-type");
        let ok = actual.is_some_and(|value| {
            value
                .trim()
                .to_ascii_lowercase()
                .starts_with(&media.trim().to_ascii_lowercase())
        });
        let expected = format!("prefix {}", quote(media));
        record("content_type".into(), ok, expected, show(actual));
    }
    for path in &expect.json_paths_present {
        let check = format!("json_paths_present:{path}");
        match select(json, path) {
            Ok(actual) => record(
                check,
                actual.is_some(),
                "present".into(),
                show_json(actual.as_ref()),
            ),
            Err(err) => record(check, false, "valid path".into(), err),
        }
    }
    for (path, expected) in &expect.json_equals {
        let check = format!("json_equals:{path}");
        match select(json, path) {
            Ok(actual) => record(
                check,
                actual.as_ref() == Some(expected),
                expected.to_string(),
                show_json(actual.as_ref()),
            ),
            Err(err) => record(check, false, "valid path".into(), err),
        }
    }
    for (path, expected) in &expect.json_contains {
        let check = format!("json_contains:{path}");
        match select(json, path) {
            Ok(actual) => record(
                check,
                actual
                    .as_ref()
                    .is_some_and(|actual| json_contains(actual, expected)),
                format!("contains {expected}"),
                show_json(actual.as_ref()),
            ),
            Err(err) => record(check, false, "valid path".into(), err),
        }
    }
    if let Some(needle) = &expect.body_contains {
        let ok = response.body.contains(needle.as_str());
        record(
            "body_contains".into(),
            ok,
            quote(needle),
            found(ok, &response.body),
        );
    }
    if let Some(pattern) = &expect.body_matches {
        match Regex::new(pattern) {
            Ok(re) => {
                let ok = re.is_match(&response.body);
                let observed = if ok {
                    "matched".to_string()
                } else {
                    quote(&response.body)
                };
                record("body_matches".into(), ok, format!("/{pattern}/"), observed);
            }
            Err(err) => record(
                "body_matches".into(),
                false,
                "valid regex".into(),
                err.to_string(),
            ),
        }
    }
    if let Some(empty) = expect.stderr_empty {
        let ok = response.stderr.trim().is_empty() == empty;
        let expected = if empty { "empty" } else { "non-empty" };
        record(
            "stderr_empty".into(),
            ok,
            expected.into(),
            quote(&response.stderr),
        );
    }
    if let Some(needle) = &expect.stderr_contains {
        let ok = response.stderr.contains(needle.as_str());
        record(
            "stderr_contains".into(),
            ok,
            quote(needle),
            found(ok, &response.stderr),
        );
    }
    if let Some(outcome) = expect.jsonrpc {
        let has = |key: &str| json.and_then(|json| json.get(key)).is_some();
        let observed = match (has("result"), has("error")) {
            (_, true) => "error",
            (true, false) => "result",
            (false, false) => "neither result nor error",
        };
        let expected = match outcome {
            JsonRpcOutcome::Result => "result",
            JsonRpcOutcome::Error => "error",
        };
        record(
            "jsonrpc".into(),
            observed == expected,
            expected.into(),
            observed.into(),
        );
    }
    if let Some(max) = expect.max_latency_ms {
        record(
            "max_latency_ms".into(),
            response.latency_ms <= max,
            format!("<= {max} ms"),
            format!("{} ms", response.latency_ms),
        );
    }
    results
}

/// Returns whether `actual` satisfies `rule`, plus the expectation (first violated part on failure).
fn header_check(rule: &HeaderExpect, actual: Option<&str>) -> (bool, String) {
    let rule = match rule {
        HeaderExpect::Exact(expected) => {
            return (actual == Some(expected.as_str()), quote(expected));
        }
        HeaderExpect::Rule(rule) => rule,
    };
    let mut parts: Vec<(bool, String)> = Vec::new();
    if let Some(present) = rule.present {
        let label = if present { "present" } else { "absent" };
        parts.push((actual.is_some() == present, label.to_string()));
    }
    if let Some(expected) = &rule.equals {
        parts.push((actual == Some(expected.as_str()), quote(expected)));
    }
    if let Some(needle) = &rule.contains {
        let ok = actual.is_some_and(|value| value.contains(needle.as_str()));
        parts.push((ok, format!("contains {}", quote(needle))));
    }
    if let Some(pattern) = &rule.matches {
        let ok = Regex::new(pattern)
            .map(|re| actual.is_some_and(|value| re.is_match(value)))
            .unwrap_or(false);
        parts.push((ok, format!("/{pattern}/")));
    }
    match parts.iter().find(|(ok, _)| !ok) {
        Some((_, expected)) => (false, expected.clone()),
        None => {
            let all: Vec<String> = parts.into_iter().map(|(_, part)| part).collect();
            (true, all.join(" and "))
        }
    }
}

/// Containment: substring for strings, subset for objects, membership for arrays.
fn json_contains(actual: &Value, expected: &Value) -> bool {
    let array_has = |items: &[Value], wanted: &Value| {
        items.iter().any(|item| {
            if wanted.is_object() {
                json_contains(item, wanted)
            } else {
                item == wanted
            }
        })
    };
    match (actual, expected) {
        (Value::String(actual), Value::String(expected)) => actual.contains(expected.as_str()),
        (Value::Array(items), Value::Array(wanted)) => {
            wanted.iter().all(|wanted| array_has(items, wanted))
        }
        (Value::Array(items), wanted) => array_has(items, wanted),
        (Value::Object(actual), Value::Object(expected)) => expected.iter().all(|(key, wanted)| {
            actual
                .get(key)
                .is_some_and(|value| json_contains(value, wanted))
        }),
        (actual, expected) => actual == expected,
    }
}

/// Runs extractors, binding each named value for `steps.<id>.<name>`.
pub fn extract(
    extractors: &BTreeMap<String, Extractor>,
    response: &StepResponse,
) -> Result<BTreeMap<String, Value>, AssertionFailure> {
    let json = response_json(response);
    let mut values = BTreeMap::new();
    for (name, extractor) in extractors {
        let missing =
            |expected: String| AssertionFailure::new(format!("extract:{name}"), expected, MISSING);
        let value = match extractor {
            Extractor::Json(path) => select(json.as_deref(), path)
                .map_err(|err| AssertionFailure::new(format!("extract:{name}"), "valid path", err))?
                .ok_or_else(|| missing(format!("json {path}")))?,
            Extractor::Header(header_name) => header(response, header_name)
                .map(|value| Value::String(value.to_string()))
                .ok_or_else(|| missing(format!("header {header_name}")))?,
            Extractor::Regex(pattern) => {
                let re = Regex::new(pattern).map_err(|err| {
                    AssertionFailure::new(format!("extract:{name}"), "valid regex", err.to_string())
                })?;
                let captures = re
                    .captures(&response.body)
                    .ok_or_else(|| missing(format!("match for /{pattern}/")))?;
                let matched = captures.get(1).or_else(|| captures.get(0));
                Value::String(matched.map_or("", |m| m.as_str()).to_string())
            }
            Extractor::Stdout => {
                Value::String(response.body.trim_end_matches(['\r', '\n']).to_string())
            }
        };
        values.insert(name.clone(), value);
    }
    Ok(values)
}
