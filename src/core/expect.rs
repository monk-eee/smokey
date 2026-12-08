//! Assertion (`expect:`) and extraction (`extract:`) vocabulary shared by every step.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::jsonpath::JsonPath;
use super::lenient;

/// Composable step assertions (`expect:`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<StatusExpect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, HeaderExpect>,
    #[serde(
        default,
        deserialize_with = "lenient::opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub json_paths_present: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub json_equals: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub json_contains: BTreeMap<String, Value>,
    #[serde(
        default,
        deserialize_with = "lenient::opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub body_contains: Option<String>,
    #[serde(
        default,
        deserialize_with = "lenient::opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub body_matches: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr_empty: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lenient::opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub stderr_contains: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jsonrpc: Option<JsonRpcOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_latency_ms: Option<u64>,
}

impl Expect {
    pub(super) fn validate(&self) -> Result<(), String> {
        if let Some(status) = &self.status {
            status.validate()?;
        }
        let paths = self
            .json_paths_present
            .iter()
            .chain(self.json_equals.keys())
            .chain(self.json_contains.keys());
        for path in paths {
            JsonPath::parse(path)?;
        }
        let header_patterns = self.headers.values().filter_map(|rule| match rule {
            HeaderExpect::Rule(rule) => rule.matches.as_ref(),
            HeaderExpect::Exact(_) => None,
        });
        for pattern in header_patterns.chain(self.body_matches.as_ref()) {
            // Templated patterns are validated after interpolation.
            if !pattern.contains("{{") {
                Regex::new(pattern).map_err(|err| format!("invalid regex '{pattern}': {err}"))?;
            }
        }
        Ok(())
    }
}

/// Expected HTTP status: exact code, list of codes, or range (`"2xx"`, `"200-299"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StatusExpect {
    Code(u16),
    List(Vec<u16>),
    Range(String),
}

impl StatusExpect {
    pub fn accepts(&self, code: u16) -> bool {
        match self {
            Self::Code(expected) => *expected == code,
            Self::List(codes) => codes.contains(&code),
            Self::Range(spec) => status_range(spec).is_some_and(|range| range.contains(&code)),
        }
    }

    fn validate(&self) -> Result<(), String> {
        match self {
            Self::Range(spec) if !spec.contains("{{") && status_range(spec).is_none() => Err(
                format!("invalid status range '{spec}' (use e.g. \"2xx\" or \"200-299\")"),
            ),
            Self::List(codes) if codes.is_empty() => Err("status list cannot be empty".into()),
            _ => Ok(()),
        }
    }
}

impl std::fmt::Display for StatusExpect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Code(code) => write!(f, "{code}"),
            Self::List(codes) => write!(f, "one of {codes:?}"),
            Self::Range(spec) => write!(f, "{spec}"),
        }
    }
}

fn status_range(spec: &str) -> Option<RangeInclusive<u16>> {
    let spec = spec.trim();
    if let Some(class) = spec.strip_suffix("xx").or_else(|| spec.strip_suffix("XX")) {
        let digit: u16 = class.parse().ok().filter(|d| (1..=5).contains(d))?;
        return Some(digit * 100..=digit * 100 + 99);
    }
    let (low, high) = spec.split_once('-')?;
    let (low, high): (u16, u16) = (low.trim().parse().ok()?, high.trim().parse().ok()?);
    (low <= high).then_some(low..=high)
}

/// Header expectation: exact value, or a rule (`present`, `equals`, `contains`, `matches`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum HeaderExpect {
    Exact(String),
    Rule(HeaderRule),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeaderRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub present: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contains: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matches: Option<String>,
}

/// Expected JSON-RPC outcome for MCP steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JsonRpcOutcome {
    Result,
    Error,
}

/// Response value extractor: `json:$.path`, `header:Name`, `regex:pattern`, or `stdout`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Extractor {
    Json(String),
    Header(String),
    Regex(String),
    Stdout,
}

impl TryFrom<String> for Extractor {
    type Error = String;

    fn try_from(spec: String) -> Result<Self, Self::Error> {
        if spec == "stdout" {
            return Ok(Self::Stdout);
        }
        let (kind, arg) = spec.split_once(':').ok_or_else(|| {
            format!("invalid extractor '{spec}' (use json:, header:, regex:, or stdout)")
        })?;
        match kind {
            "json" => JsonPath::parse(arg).map(|_| Self::Json(arg.to_string())),
            "header" if !arg.trim().is_empty() => Ok(Self::Header(arg.trim().to_string())),
            "regex" => Regex::new(arg)
                .map(|_| Self::Regex(arg.to_string()))
                .map_err(|err| format!("invalid extractor regex '{arg}': {err}")),
            _ => Err(format!(
                "invalid extractor '{spec}' (use json:, header:, regex:, or stdout)"
            )),
        }
    }
}

impl From<Extractor> for String {
    fn from(extractor: Extractor) -> Self {
        match extractor {
            Extractor::Json(path) => format!("json:{path}"),
            Extractor::Header(name) => format!("header:{name}"),
            Extractor::Regex(pattern) => format!("regex:{pattern}"),
            Extractor::Stdout => "stdout".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_ranges_parse() {
        assert!(StatusExpect::Range("2xx".into()).accepts(204));
        assert!(!StatusExpect::Range("2xx".into()).accepts(301));
        assert!(StatusExpect::Range("200-299".into()).accepts(299));
        assert!(status_range("9xx").is_none());
        assert!(status_range("300-200").is_none());
    }

    #[test]
    fn extractor_roundtrips_and_rejects_garbage() {
        for spec in ["json:$.a[0]", "header:X-Id", "regex:id=(\\d+)", "stdout"] {
            let extractor = Extractor::try_from(spec.to_string()).expect("valid");
            assert_eq!(String::from(extractor), spec);
        }
        assert!(Extractor::try_from("xml:/a".to_string()).is_err());
        assert!(Extractor::try_from("regex:(".to_string()).is_err());
        assert!(Extractor::try_from("json:a.b".to_string()).is_err());
    }
}
