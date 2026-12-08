//! Typed `smokey.dev/v1` suite schema and static validation (ADR-0003).

use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::jsonpath::JsonPath;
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
        if let Some(http) = &self.http
            && http.body.is_some()
            && http.json.is_some()
        {
            return Err("http step cannot set both `body` and `json`".into());
        }
        if let Some(retries) = &self.retries {
            retries.validate()?;
        }
        self.expect.as_ref().map_or(Ok(()), Expect::validate)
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
    #[serde(deserialize_with = "lenient::string")]
    pub url: String,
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
    pub transport: McpTransport,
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
        for (name, profile) in &self.profiles {
            let ctx = |err: String| format!("profile '{name}': {err}");
            check_idents("profile name", [name]).map_err(ctx)?;
            check_idents("variable", profile.vars.keys()).map_err(ctx)?;
            check_idents("secret", profile.secrets.keys()).map_err(ctx)?;
            for (secret, spec) in &profile.secrets {
                parse_secret_ref(spec).map_err(|err| ctx(format!("secret '{secret}': {err}")))?;
            }
            if let Some(retries) = &profile.retries {
                retries.validate().map_err(ctx)?;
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
    let mut step_ids = BTreeSet::new();
    for step in scenario.steps.iter().chain(scenario.finally.as_ref()) {
        let step_id = step
            .id
            .as_deref()
            .ok_or_else(|| format!("scenario '{id}': every chained step needs an `id`"))?;
        let ctx = |err: String| format!("scenario '{id}' step '{step_id}': {err}");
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

/// Scalar-tolerant string deserializers so YAML `8080` or `true` work where text is expected.
mod lenient {
    use std::collections::BTreeMap;

    use serde::de::Error;
    use serde::{Deserialize, Deserializer};
    use serde_json::Value;

    fn scalar<E: Error>(value: Value) -> Result<String, E> {
        match value {
            Value::String(text) => Ok(text),
            Value::Number(number) => Ok(number.to_string()),
            Value::Bool(flag) => Ok(flag.to_string()),
            other => Err(E::custom(format!(
                "expected a string or scalar, found {other}"
            ))),
        }
    }

    pub fn string<'de, D: Deserializer<'de>>(de: D) -> Result<String, D::Error> {
        scalar(Value::deserialize(de)?)
    }

    pub fn opt_string<'de, D: Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
        match Value::deserialize(de)? {
            Value::Null => Ok(None),
            value => scalar(value).map(Some),
        }
    }

    pub fn vec<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<String>, D::Error> {
        Vec::<Value>::deserialize(de)?
            .into_iter()
            .map(scalar)
            .collect()
    }

    pub fn map<'de, D: Deserializer<'de>>(de: D) -> Result<BTreeMap<String, String>, D::Error> {
        BTreeMap::<String, Value>::deserialize(de)?
            .into_iter()
            .map(|(key, value)| scalar(value).map(|text| (key, text)))
            .collect()
    }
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
