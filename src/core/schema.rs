//! Typed `smokey.dev/v1` suite schema and static validation (ADR-0003).

use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::jsonpath::JsonPath;
use super::lenient;
use super::redact::parse_secret_ref;
use crate::driver::{FstopConfig, HttpAuth, HttpMethod, McpTransport};
use crate::error::SmokeyError;

/// Expected `apiVersion` for Smokey v1 YAML suites.
pub const SUITE_API_VERSION: &str = "smokey.dev/v1";

/// Minimal suite envelope (`apiVersion`, `kind`, `name`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuiteHeader {
    pub api_version: String,
    pub kind: String,
    pub name: String,
}

/// Parses and validates a suite's `apiVersion`, `kind`, and kebab-case `name`.
pub fn parse_suite_header(yaml: &str) -> Result<SuiteHeader, SmokeyError> {
    let header: SuiteHeader =
        serde_yaml_ng::from_str(yaml).map_err(|err| SmokeyError::Parse(err.to_string()))?;
    validate_header(&header.api_version, &header.kind, &header.name)?;
    Ok(header)
}

fn validate_header(api_version: &str, kind: &str, name: &str) -> Result<(), SmokeyError> {
    if api_version != SUITE_API_VERSION {
        return Err(SmokeyError::Validation(format!(
            "unsupported apiVersion '{api_version}', expected '{SUITE_API_VERSION}'"
        )));
    }
    if kind != "Suite" {
        return Err(SmokeyError::Validation(format!(
            "unsupported kind '{kind}', expected 'Suite'"
        )));
    }
    let kebab = !name.is_empty()
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        });
    if !kebab {
        return Err(SmokeyError::Validation(format!(
            "suite name '{name}' must be lowercase kebab-case"
        )));
    }
    Ok(())
}

/// Identifier rule shared by scenario/step/widget/variable names: `[A-Za-z0-9_][A-Za-z0-9_-]*`.
pub(crate) fn is_ident(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Parses a full suite document and validates it.
pub fn parse_suite(yaml: &str) -> Result<Suite, SmokeyError> {
    parse_suite_header(yaml)?;
    let suite: Suite =
        serde_yaml_ng::from_str(yaml).map_err(|err| SmokeyError::Parse(err.to_string()))?;
    suite.validate()?;
    Ok(suite)
}

/// A `smokey.dev/v1` suite document.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Suite {
    pub api_version: String,
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub defaults: Defaults,
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
    #[serde(default)]
    pub widgets: BTreeMap<String, Widget>,
    /// Variables every profile must bind (checked by `validate_all_profiles`).
    #[serde(default, rename = "require_vars")]
    pub require_vars: Vec<String>,
    /// Steps run once before scenarios; outputs are read-only `{{ setup.<id>.<var> }}`.
    #[serde(default)]
    pub setup: Vec<StepSpec>,
    /// Best-effort steps run once after scenarios, even when scenarios fail.
    #[serde(default)]
    pub teardown: Vec<StepSpec>,
    pub scenarios: Vec<Scenario>,
}

/// Suite-wide defaults applied beneath every profile.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Defaults {
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub retries: Option<RetryPolicy>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub vars: BTreeMap<String, Value>,
    #[serde(default)]
    pub endpoints: BTreeMap<String, String>,
}

/// Named environment profile.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default)]
    pub vars: BTreeMap<String, Value>,
    /// Secret name -> reference (`env:VAR_NAME`).
    #[serde(default)]
    pub secrets: BTreeMap<String, String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub retries: Option<RetryPolicy>,
    #[serde(default)]
    pub fstop: Option<FstopConfig>,
    /// Named base URLs (`api: http://127.0.0.1:8080`) layered over `defaults.endpoints`.
    #[serde(default)]
    pub endpoints: BTreeMap<String, String>,
    /// Typed per-profile test data referenced as `{{ fixture.<name> }}`.
    #[serde(default)]
    pub fixtures: BTreeMap<String, Value>,
    /// `false` skips suite `setup` and `teardown` (e.g. read-only production profiles).
    #[serde(default)]
    pub run_setup: Option<bool>,
    /// Replaces the suite-level `setup` steps for this profile.
    #[serde(default)]
    pub setup: Option<Vec<StepSpec>>,
}

/// Bounded declarative polling: re-run a step every `interval_ms` until its
/// expectations pass or `timeout_ms` elapses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PollPolicy {
    pub interval_ms: u64,
    pub timeout_ms: u64,
}

impl PollPolicy {
    fn validate(&self) -> Result<(), String> {
        if self.interval_ms == 0 || self.timeout_ms == 0 {
            return Err("poll.interval_ms and poll.timeout_ms must be greater than 0".into());
        }
        if self.interval_ms > self.timeout_ms {
            return Err("poll.interval_ms cannot exceed poll.timeout_ms".into());
        }
        Ok(())
    }
}

/// Retry policy: total `attempts` (>= 1) with a fixed `backoff_ms` between attempts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryPolicy {
    #[serde(default = "one")]
    pub attempts: u32,
    #[serde(default)]
    pub backoff_ms: u64,
}

fn one() -> u32 {
    1
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            attempts: 1,
            backoff_ms: 0,
        }
    }
}

/// Reusable parameterized step template. A `null` param default marks it required.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(try_from = "RawWidget")]
pub struct Widget {
    pub description: Option<String>,
    pub params: BTreeMap<String, Value>,
    pub body: StepSpec,
}

#[derive(Deserialize)]
struct RawWidget {
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    params: BTreeMap<String, Value>,
    #[serde(flatten)]
    rest: BTreeMap<String, Value>,
}

impl TryFrom<RawWidget> for Widget {
    type Error = String;

    fn try_from(raw: RawWidget) -> Result<Self, Self::Error> {
        Ok(Self {
            description: raw.description,
            params: raw.params,
            body: step_from_map(raw.rest)?,
        })
    }
}

/// Scenario: a single inline step or an ordered `steps:` chain, optionally matrixed.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(try_from = "RawScenario")]
pub struct Scenario {
    pub id: String,
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub matrix: BTreeMap<String, Vec<Value>>,
    pub steps: Vec<StepSpec>,
    pub finally: Option<StepSpec>,
}

#[derive(Deserialize)]
struct RawScenario {
    id: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    matrix: BTreeMap<String, Vec<Value>>,
    #[serde(default)]
    steps: Option<Vec<StepSpec>>,
    #[serde(default, alias = "cleanup")]
    finally: Option<StepSpec>,
    #[serde(flatten)]
    rest: BTreeMap<String, Value>,
}

impl TryFrom<RawScenario> for Scenario {
    type Error = String;

    fn try_from(raw: RawScenario) -> Result<Self, Self::Error> {
        let id = raw.id;
        let steps = match (raw.steps, raw.rest.is_empty()) {
            (Some(steps), true) => steps,
            (None, false) => {
                let mut step =
                    step_from_map(raw.rest).map_err(|err| format!("scenario '{id}': {err}"))?;
                step.id.get_or_insert_with(|| id.clone());
                vec![step]
            }
            (Some(_), false) => {
                let keys: Vec<&str> = raw.rest.keys().map(String::as_str).collect();
                return Err(format!(
                    "scenario '{id}': `steps` cannot be combined with inline step fields {keys:?}"
                ));
            }
            (None, true) => {
                return Err(format!(
                    "scenario '{id}' must declare `steps` or an inline `use`/`http`/`mcp`/`exec` step"
                ));
            }
        };
        Ok(Self {
            id,
            description: raw.description,
            tags: raw.tags,
            matrix: raw.matrix,
            steps,
            finally: raw.finally,
        })
    }
}

fn step_from_map(rest: BTreeMap<String, Value>) -> Result<StepSpec, String> {
    serde_json::from_value(Value::Object(rest.into_iter().collect()))
        .map_err(|err| format!("invalid step: {err}"))
}

/// One protocol call (or widget instantiation) with assertions and extractors.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, rename = "use", skip_serializing_if = "Option::is_none")]
    pub use_widget: Option<String>,
    #[serde(default, rename = "with", skip_serializing_if = "BTreeMap::is_empty")]
    pub with: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<HttpSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<McpSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec: Option<ExecSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<Expect>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extract: BTreeMap<String, Extractor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retries: Option<RetryPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll: Option<PollPolicy>,
}

impl StepSpec {
    /// Returns the step's concrete protocol action, if it declares one.
    pub fn action(&self) -> Option<Action> {
        match (&self.http, &self.mcp, &self.exec) {
            (Some(http), None, None) => Some(Action::Http(http.clone())),
            (None, Some(mcp), None) => Some(Action::Mcp(mcp.clone())),
            (None, None, Some(exec)) => Some(Action::Exec(exec.clone())),
            _ => None,
        }
    }

    fn validate(&self, widgets: &BTreeMap<String, Widget>) -> Result<(), String> {
        let kinds = [
            self.use_widget.is_some(),
            self.http.is_some(),
            self.mcp.is_some(),
            self.exec.is_some(),
        ];
        if kinds.iter().filter(|set| **set).count() != 1 {
            return Err("must declare exactly one of `use`, `http`, `mcp`, or `exec`".into());
        }
        if let Some(name) = &self.use_widget {
            if !widgets.contains_key(name) {
                return Err(format!("unknown widget '{name}'"));
            }
        } else if !self.with.is_empty() {
            return Err("`with` is only valid alongside `use`".into());
        }
        check_idents("with parameter", self.with.keys())?;
        check_idents("extract variable", self.extract.keys())?;
        if let Some(http) = &self.http {
            let endpoint = http.endpoint.as_deref();
            check_target(
                "http",
                http.url.is_some(),
                "url",
                endpoint,
                http.path.is_some(),
            )?;
            if http.body.is_some() && http.json.is_some() {
                return Err("http step cannot set both `body` and `json`".into());
            }
        }
        if let Some(mcp) = &self.mcp {
            let (explicit, endpoint) = (mcp.transport.is_some(), mcp.endpoint.as_deref());
            check_target("mcp", explicit, "transport", endpoint, mcp.path.is_some())?;
        }
        if let Some(retries) = &self.retries {
            retries.validate()?;
        }
        if let Some(poll) = &self.poll {
            poll.validate()?;
            if self.retries.is_some() {
                return Err("a step cannot declare both `poll` and `retries`".into());
            }
        }
        self.expect.as_ref().map_or(Ok(()), Expect::validate)
    }
}

/// Exactly one of the explicit target (`url`/`transport`) or a named `endpoint`; `path` needs `endpoint`.
fn check_target(
    kind: &str,
    explicit: bool,
    field: &str,
    endpoint: Option<&str>,
    has_path: bool,
) -> Result<(), String> {
    if explicit == endpoint.is_some() {
        return Err(format!(
            "{kind} step must declare exactly one of `{field}` or `endpoint`"
        ));
    }
    if has_path && endpoint.is_none() {
        return Err(format!("{kind} step `path` requires `endpoint`"));
    }
    match endpoint {
        Some(name) if !name.contains("{{") && !is_ident(name) => Err(format!(
            "{kind} endpoint '{name}' must name a profile endpoint ([A-Za-z0-9_][A-Za-z0-9_-]*)"
        )),
        _ => Ok(()),
    }
}

impl RetryPolicy {
    fn validate(&self) -> Result<(), String> {
        if self.attempts == 0 {
            return Err("retries.attempts must be at least 1".into());
        }
        Ok(())
    }
}

/// Concrete protocol action of a fully expanded step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Http(HttpSpec),
    Mcp(McpSpec),
    Exec(ExecSpec),
}

fn default_method() -> HttpMethod {
    HttpMethod::Get
}

/// Templated HTTP call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpSpec {
    #[serde(default = "default_method")]
    pub method: HttpMethod,
    #[serde(
        default,
        deserialize_with = "lenient::opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub url: Option<String>,
    /// Named profile endpoint used as the base URL (alternative to `url`).
    #[serde(
        default,
        deserialize_with = "lenient::opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub endpoint: Option<String>,
    /// Path appended to `endpoint`.
    #[serde(
        default,
        deserialize_with = "lenient::opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub path: Option<String>,
    #[serde(
        default,
        deserialize_with = "lenient::map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub headers: BTreeMap<String, String>,
    #[serde(
        default,
        deserialize_with = "lenient::map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub query: BTreeMap<String, String>,
    #[serde(
        default,
        deserialize_with = "lenient::opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<HttpAuth>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_redirects: Option<bool>,
}

/// Templated MCP JSON-RPC call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<McpTransport>,
    /// Named profile endpoint for Streamable HTTP (alternative to `transport`).
    #[serde(
        default,
        deserialize_with = "lenient::opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub endpoint: Option<String>,
    /// Path appended to `endpoint` (e.g. `/mcp`).
    #[serde(
        default,
        deserialize_with = "lenient::opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub path: Option<String>,
    #[serde(deserialize_with = "lenient::string")]
    pub method: String,
    #[serde(
        default,
        deserialize_with = "lenient::opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    #[serde(
        default,
        deserialize_with = "lenient::opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub session_id: Option<String>,
}

/// Templated CLI invocation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecSpec {
    #[serde(deserialize_with = "lenient::string")]
    pub command: String,
    #[serde(
        default,
        deserialize_with = "lenient::vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub args: Vec<String>,
    #[serde(
        default,
        deserialize_with = "lenient::opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub cwd: Option<String>,
    #[serde(
        default,
        deserialize_with = "lenient::map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub env: BTreeMap<String, String>,
    #[serde(
        default,
        deserialize_with = "lenient::opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub stdin: Option<String>,
}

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
    fn validate(&self) -> Result<(), String> {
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

fn check_idents<'a>(what: &str, names: impl IntoIterator<Item = &'a String>) -> Result<(), String> {
    match names.into_iter().find(|name| !is_ident(name)) {
        Some(bad) => Err(format!(
            "{what} '{bad}' must match [A-Za-z0-9_][A-Za-z0-9_-]*"
        )),
        None => Ok(()),
    }
}

impl Suite {
    /// Static validation beyond serde typing; widget cycles are rejected during expansion.
    pub fn validate(&self) -> Result<(), SmokeyError> {
        validate_header(&self.api_version, &self.kind, &self.name)?;
        self.validate_inner().map_err(SmokeyError::Validation)
    }

    fn validate_inner(&self) -> Result<(), String> {
        if let Some(retries) = &self.defaults.retries {
            retries
                .validate()
                .map_err(|err| format!("defaults: {err}"))?;
        }
        check_idents("default variable", self.defaults.vars.keys())?;
        check_idents("default endpoint", self.defaults.endpoints.keys())?;
        check_idents("required variable", self.require_vars.iter())?;
        for (name, profile) in &self.profiles {
            let ctx = |err: String| format!("profile '{name}': {err}");
            check_idents("profile name", [name]).map_err(ctx)?;
            check_idents("variable", profile.vars.keys()).map_err(ctx)?;
            check_idents("secret", profile.secrets.keys()).map_err(ctx)?;
            check_idents("endpoint", profile.endpoints.keys()).map_err(ctx)?;
            check_idents("fixture", profile.fixtures.keys()).map_err(ctx)?;
            for (secret, spec) in &profile.secrets {
                parse_secret_ref(spec).map_err(|err| ctx(format!("secret '{secret}': {err}")))?;
            }
            if let Some(retries) = &profile.retries {
                retries.validate().map_err(ctx)?;
            }
            if let Some(setup) = &profile.setup {
                validate_chain(&format!("profile '{name}' setup"), setup, &self.widgets)?;
            }
        }
        for (name, widget) in &self.widgets {
            let ctx = |err: String| format!("widget '{name}': {err}");
            check_idents("widget name", [name]).map_err(ctx)?;
            check_idents("param", widget.params.keys()).map_err(ctx)?;
            if widget.body.id.is_some() {
                return Err(ctx("widgets cannot declare a step `id`".into()));
            }
            widget.body.validate(&self.widgets).map_err(ctx)?;
        }
        if self.scenarios.is_empty() {
            return Err("suite must declare at least one scenario".into());
        }
        validate_chain("setup", &self.setup, &self.widgets)?;
        validate_chain("teardown", &self.teardown, &self.widgets)?;
        let mut scenario_ids = BTreeSet::new();
        for scenario in &self.scenarios {
            validate_scenario(scenario, &self.widgets)?;
            if !scenario_ids.insert(scenario.id.as_str()) {
                return Err(format!("duplicate scenario id '{}'", scenario.id));
            }
        }
        Ok(())
    }
}

fn validate_scenario(
    scenario: &Scenario,
    widgets: &BTreeMap<String, Widget>,
) -> Result<(), String> {
    let id = &scenario.id;
    check_idents("scenario id", [id])?;
    if scenario.tags.iter().any(|tag| tag.trim().is_empty()) {
        return Err(format!("scenario '{id}': tags cannot be empty"));
    }
    check_idents("matrix key", scenario.matrix.keys())
        .map_err(|err| format!("scenario '{id}': {err}"))?;
    for (key, values) in &scenario.matrix {
        if values.is_empty() {
            return Err(format!("scenario '{id}': matrix '{key}' has no values"));
        }
        if values
            .iter()
            .any(|value| value.is_array() || value.is_object() || value.is_null())
        {
            return Err(format!(
                "scenario '{id}': matrix '{key}' values must be strings, numbers, or booleans"
            ));
        }
    }
    let label = format!("scenario '{id}'");
    validate_chain(
        &label,
        scenario.steps.iter().chain(&scenario.finally),
        widgets,
    )
}

/// Validates an ordered chain whose steps each need a unique identifier.
fn validate_chain<'a>(
    label: &str,
    steps: impl IntoIterator<Item = &'a StepSpec>,
    widgets: &BTreeMap<String, Widget>,
) -> Result<(), String> {
    let mut step_ids = BTreeSet::new();
    for step in steps {
        let step_id = step
            .id
            .as_deref()
            .ok_or_else(|| format!("{label}: every chained step needs an `id`"))?;
        let ctx = |err: String| format!("{label} step '{step_id}': {err}");
        if !is_ident(step_id) {
            return Err(ctx("step id must match [A-Za-z0-9_][A-Za-z0-9_-]*".into()));
        }
        if !step_ids.insert(step_id) {
            return Err(ctx("duplicate step id".into()));
        }
        step.validate(widgets).map_err(ctx)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_suite_header() {
        let yaml = "apiVersion: smokey.dev/v1\nkind: Suite\nname: learn-mcp-smoke\n";
        let header = parse_suite_header(yaml).expect("valid header");
        assert_eq!(header.name, "learn-mcp-smoke");
    }

    #[test]
    fn rejects_invalid_suite_name() {
        let yaml = "apiVersion: smokey.dev/v1\nkind: Suite\nname: Bad_Name\n";
        assert!(matches!(
            parse_suite_header(yaml),
            Err(SmokeyError::Validation(_))
        ));
    }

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
