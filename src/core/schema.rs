//! Typed `smokey.dev/v1` suite schema and static validation (ADR-0003).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::builtins::{BUILTIN_WIDGET_PREFIX, builtin_widgets};
pub use super::expect::{
    Expect, Extractor, HeaderExpect, HeaderRule, JsonRpcOutcome, StatusExpect,
};
use super::lenient;
use super::redact::parse_secret_ref;
use crate::driver::{FstopConfig, HttpAuth, HttpMethod, LifecycleConfig, McpTransport};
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

/// Parses a full single-file suite document and validates it.
///
/// Suites with `include:` must be loaded with [`load_suite_from_path`](super::include::load_suite_from_path)
/// so their fragments can be resolved relative to the suite file.
pub fn parse_suite(yaml: &str) -> Result<Suite, SmokeyError> {
    let suite = parse_unresolved(yaml)?;
    suite.validate()?;
    Ok(suite)
}

/// Parses a root suite document without resolving `include:` or validating it.
pub(crate) fn parse_unresolved(yaml: &str) -> Result<Suite, SmokeyError> {
    parse_suite_header(yaml)?;
    serde_yaml_ng::from_str(yaml).map_err(|err| SmokeyError::Parse(err.to_string()))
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
    /// Relative `kind: SuiteFragment` paths; empty once resolved (ADR-0007).
    #[serde(default)]
    pub include: Vec<String>,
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
    #[serde(default)]
    pub lifecycle: Option<LifecycleConfig>,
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
///
/// With no filters every failed attempt is retried. Once `on_status` or
/// `on_transport_error` is set, only matching failures are retried.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryPolicy {
    #[serde(default = "one")]
    pub attempts: u32,
    #[serde(default)]
    pub backoff_ms: u64,
    /// Retry assertion failures only when the response status is listed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on_status: Vec<u16>,
    /// Retry driver errors and timeouts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_transport_error: bool,
}

fn one() -> u32 {
    1
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            attempts: 1,
            backoff_ms: 0,
            on_status: Vec::new(),
            on_transport_error: false,
        }
    }
}

impl RetryPolicy {
    /// Whether a failed attempt qualifies for another try under this policy's filters.
    pub fn should_retry(&self, transport_error: bool, status: Option<u16>) -> bool {
        if self.on_status.is_empty() && !self.on_transport_error {
            return true;
        }
        if transport_error {
            self.on_transport_error
        } else {
            status.is_some_and(|code| self.on_status.contains(&code))
        }
    }
}

/// How a scenario is classified for discovery (`smokey.list.v1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScenarioKind {
    Smoke,
    Scenario,
    Proof,
}

impl ScenarioKind {
    /// Explicit kind, else `scenario` for chains or polling steps and `smoke` otherwise.
    pub fn resolve(explicit: Option<Self>, steps: usize, polls: bool) -> Self {
        explicit.unwrap_or(if steps > 1 || polls {
            Self::Scenario
        } else {
            Self::Smoke
        })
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
    pub title: Option<String>,
    pub kind: Option<ScenarioKind>,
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
    title: Option<String>,
    #[serde(default)]
    kind: Option<ScenarioKind>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    matrix: BTreeMap<String, Vec<Value>>,
    #[serde(default)]
    steps: Option<Vec<StepSpec>>,
    #[serde(default)]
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
            title: raw.title,
            kind: raw.kind,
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
            if !widgets.contains_key(name) && !builtin_widgets().contains_key(name) {
                return Err(if name.starts_with(BUILTIN_WIDGET_PREFIX) {
                    format!("unknown built-in widget '{name}'")
                } else {
                    format!("unknown widget '{name}'")
                });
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

    /// Looks up a service-local widget, then the built-in library.
    pub fn widget(&self, name: &str) -> Option<&Widget> {
        self.widgets
            .get(name)
            .or_else(|| builtin_widgets().get(name))
    }

    fn validate_inner(&self) -> Result<(), String> {
        if !self.include.is_empty() {
            return Err(
                "`include:` is unresolved; load the suite from its file path so fragments resolve"
                    .into(),
            );
        }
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
            if let Some(cfg) = &profile.lifecycle {
                if profile.fstop.is_some() {
                    return Err(ctx("declare only one lifecycle hook per profile".into()));
                }
                cfg.validate().map_err(ctx)?;
            }
            if profile
                .fstop
                .as_ref()
                .is_some_and(|fstop| fstop.clean && !fstop.teardown)
            {
                return Err(ctx("fstop.clean: true requires fstop.teardown: true".into()));
            }
            if let Some(setup) = &profile.setup {
                validate_chain(&format!("profile '{name}' setup"), setup, &self.widgets)?;
            }
        }
        for (name, widget) in &self.widgets {
            let ctx = |err: String| format!("widget '{name}': {err}");
            check_idents("widget name", [name]).map_err(ctx)?;
            if name.starts_with(BUILTIN_WIDGET_PREFIX) {
                return Err(ctx(format!(
                    "the `{BUILTIN_WIDGET_PREFIX}` prefix is reserved for built-in widgets"
                )));
            }
            check_idents("param", widget.params.keys()).map_err(ctx)?;
            if widget.body.id.is_some() {
                return Err(ctx("widgets cannot declare a step `id`".into()));
            }
            if widget.body.use_widget.is_some() {
                return Err(ctx(
                    "widgets are flat and cannot `use:` another widget".into()
                ));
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
}
