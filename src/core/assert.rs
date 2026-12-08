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

/// Evaluates every configured check, returning all failures (empty means pass).
pub fn evaluate(expect: &Expect, response: &StepResponse) -> Vec<AssertionFailure> {
    let mut failures = Vec::new();
    let mut fail = |check: String, expected: String, observed: String| {
        failures.push(AssertionFailure::new(check, expected, observed));
    };
    let json = response_json(response);
    let json = json.as_deref();

    if let Some(status) = &expect.status
        && !response.status.is_some_and(|code| status.accepts(code))
    {
        let observed = response
            .status
            .map_or(MISSING.to_string(), |c| c.to_string());
        fail("status".into(), status.to_string(), observed);
    }
    if let Some(code) = expect.exit_code
        && response.exit_code != Some(code)
    {
        let observed = response
            .exit_code
            .map_or(MISSING.to_string(), |c| c.to_string());
        fail("exit_code".into(), code.to_string(), observed);
    }
    for (name, rule) in &expect.headers {
        let actual = header(response, name);
        if let Some(expected) = header_mismatch(rule, actual) {
            fail(format!("header:{name}"), expected, show(actual));
        }
    }
    if let Some(media) = &expect.content_type {
        let actual = header(response, "content-type");
        let ok = actual.is_some_and(|value| {
            value
                .trim()
                .to_ascii_lowercase()
                .starts_with(&media.trim().to_ascii_lowercase())
        });
        if !ok {
            fail(
                "content_type".into(),
                format!("prefix {}", quote(media)),
                show(actual),
            );
        }
    }
    for path in &expect.json_paths_present {
        match select(json, path) {
            Ok(Some(_)) => {}
            Ok(None) => fail(
                format!("json_paths_present:{path}"),
                "present".into(),
                MISSING.into(),
            ),
            Err(err) => fail(
                format!("json_paths_present:{path}"),
                "valid path".into(),
                err,
            ),
        }
    }
    for (path, expected) in &expect.json_equals {
        match select(json, path) {
            Ok(actual) if actual.as_ref() == Some(expected) => {}
            Ok(actual) => fail(
                format!("json_equals:{path}"),
                expected.to_string(),
                show_json(actual.as_ref()),
            ),
            Err(err) => fail(format!("json_equals:{path}"), "valid path".into(), err),
        }
    }
    for (path, expected) in &expect.json_contains {
        match select(json, path) {
            Ok(Some(actual)) if json_contains(&actual, expected) => {}
            Ok(actual) => fail(
                format!("json_contains:{path}"),
                format!("contains {expected}"),
                show_json(actual.as_ref()),
            ),
            Err(err) => fail(format!("json_contains:{path}"), "valid path".into(), err),
        }
    }
    if let Some(needle) = &expect.body_contains
        && !response.body.contains(needle.as_str())
    {
        fail("body_contains".into(), quote(needle), quote(&response.body));
    }
    if let Some(pattern) = &expect.body_matches {
        match Regex::new(pattern) {
            Ok(re) if re.is_match(&response.body) => {}
            Ok(_) => fail(
                "body_matches".into(),
                format!("/{pattern}/"),
                quote(&response.body),
            ),
            Err(err) => fail("body_matches".into(), "valid regex".into(), err.to_string()),
        }
    }
    if let Some(empty) = expect.stderr_empty
        && response.stderr.trim().is_empty() != empty
    {
        let expected = if empty { "empty" } else { "non-empty" };
        fail(
            "stderr_empty".into(),
            expected.into(),
            quote(&response.stderr),
        );
    }
    if let Some(needle) = &expect.stderr_contains
        && !response.stderr.contains(needle.as_str())
    {
        fail(
            "stderr_contains".into(),
            quote(needle),
            quote(&response.stderr),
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
        if observed != expected {
            fail("jsonrpc".into(), expected.into(), observed.into());
        }
    }
    if let Some(max) = expect.max_latency_ms
        && response.latency_ms > max
    {
        fail(
            "max_latency_ms".into(),
            format!("<= {max} ms"),
            format!("{} ms", response.latency_ms),
        );
    }
    failures
}

/// Returns the expected description when `actual` violates `rule`.
fn header_mismatch(rule: &HeaderExpect, actual: Option<&str>) -> Option<String> {
    match rule {
        HeaderExpect::Exact(expected) => {
            (actual != Some(expected.as_str())).then(|| quote(expected))
        }
        HeaderExpect::Rule(rule) => {
            if let Some(present) = rule.present
                && actual.is_some() != present
            {
                return Some(if present { "present" } else { "absent" }.to_string());
            }
            if let Some(expected) = &rule.equals
                && actual != Some(expected.as_str())
            {
                return Some(quote(expected));
            }
            if let Some(needle) = &rule.contains
                && !actual.is_some_and(|value| value.contains(needle.as_str()))
            {
                return Some(format!("contains {}", quote(needle)));
            }
            if let Some(pattern) = &rule.matches {
                let ok = Regex::new(pattern)
                    .map(|re| actual.is_some_and(|value| re.is_match(value)))
                    .unwrap_or(false);
                if !ok {
                    return Some(format!("/{pattern}/"));
                }
            }
            None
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
