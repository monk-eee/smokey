//! Widget instantiation, deterministic matrix expansion, and `{{ expr }}` interpolation (ADR-0003).

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::redact::{ResolvedProfile, SecretValues};
use super::schema::{
    Action, Expect, Extractor, PollPolicy, RetryPolicy, Scenario, ScenarioKind, StepSpec, Suite,
};
use crate::driver::McpTransport;
use crate::error::SmokeyError;

/// Result of resolving one placeholder expression.
#[derive(Debug, Clone, PartialEq)]
pub enum Lookup {
    /// Substitute this value.
    Value(Value),
    /// Leave the placeholder untouched for a later interpolation phase.
    Keep,
}

/// Placeholder resolver used by [`interpolate_value`].
pub type Resolver<'a> = dyn Fn(&str) -> Result<Lookup, SmokeyError> + 'a;

/// Interpolates every string inside `value` in a single pass.
///
/// A string that is exactly one placeholder takes the resolved value's JSON type; otherwise
/// the resolved value is spliced in as text. Substituted values are never re-interpolated.
pub fn interpolate_value(value: &Value, resolve: &Resolver<'_>) -> Result<Value, SmokeyError> {
    Ok(match value {
        Value::String(text) => interpolate_str(text, resolve)?,
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| interpolate_value(item, resolve))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| Ok((key.clone(), interpolate_value(item, resolve)?)))
                .collect::<Result<_, SmokeyError>>()?,
        ),
        other => other.clone(),
    })
}

/// Interpolates a typed value via a JSON round trip.
pub fn interpolate_as<T: Serialize + DeserializeOwned>(
    value: &T,
    resolve: &Resolver<'_>,
) -> Result<T, SmokeyError> {
    let raw = serde_json::to_value(value).map_err(|err| SmokeyError::Template(err.to_string()))?;
    serde_json::from_value(interpolate_value(&raw, resolve)?)
        .map_err(|err| SmokeyError::Template(format!("interpolated value is invalid: {err}")))
}

fn interpolate_str(text: &str, resolve: &Resolver<'_>) -> Result<Value, SmokeyError> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let Some(len) = rest[start + 2..].find("}}") else {
            break;
        };
        let raw = &rest[start..start + 2 + len + 2];
        let expr = rest[start + 2..start + 2 + len].trim();
        if !is_expression(expr) {
            return Err(SmokeyError::Template(format!(
                "invalid placeholder '{raw}' (expected dotted identifiers like vars.base_url)"
            )));
        }
        let lookup = resolve(expr)?;
        if raw.len() == text.len() {
            return Ok(match lookup {
                Lookup::Value(value) => value,
                Lookup::Keep => Value::String(text.to_string()),
            });
        }
        out.push_str(&rest[..start]);
        match lookup {
            Lookup::Value(Value::String(value)) => out.push_str(&value),
            Lookup::Value(value) => out.push_str(&value.to_string()),
            Lookup::Keep => out.push_str(raw),
        }
        rest = &rest[start + raw.len()..];
    }
    out.push_str(rest);
    Ok(Value::String(out))
}

fn is_expression(expr: &str) -> bool {
    !expr.is_empty()
        && expr.split('.').all(|segment| {
            !segment.is_empty()
                && segment
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
}

/// Runtime interpolation scope: `vars.*`, `secrets.*`, `matrix.*`, `steps.<id>.*`,
/// `endpoints.*`, and `fixture.*`. Setup never exports values, keeping scenarios isolated.
#[derive(Debug, Clone, Copy)]
pub struct Scope<'a> {
    pub vars: &'a BTreeMap<String, Value>,
    pub secrets: &'a SecretValues,
    pub matrix: &'a BTreeMap<String, Value>,
    pub steps: &'a StepOutputs,
    pub endpoints: &'a BTreeMap<String, String>,
    pub fixtures: &'a BTreeMap<String, Value>,
}

/// Extracted values keyed by step id, then variable name.
pub type StepOutputs = BTreeMap<String, BTreeMap<String, Value>>;

impl Scope<'_> {
    pub fn resolve(&self, expr: &str) -> Result<Lookup, SmokeyError> {
        let mut segments = expr.split('.');
        let namespace = segments.next().unwrap_or_default();
        let name = segments.next();
        let root = match (namespace, name) {
            ("vars", Some(name)) => self.vars.get(name).cloned(),
            ("matrix", Some(name)) => self.matrix.get(name).cloned(),
            ("fixture", Some(name)) => self.fixtures.get(name).cloned(),
            ("endpoints", Some(name)) => self.endpoints.get(name).cloned().map(Value::String),
            ("secrets", Some(name)) => self
                .secrets
                .get(name)
                .map(|value| Value::String(value.to_string())),
            ("steps", Some(step)) => segments
                .next()
                .and_then(|var| self.steps.get(step)?.get(var).cloned()),
            _ => {
                return Err(SmokeyError::Template(format!(
                    "unknown placeholder '{expr}' (use vars.*, secrets.*, matrix.*, fixture.*, \
                     endpoints.*, or steps.<id>.*)"
                )));
            }
        };
        segments
            .try_fold(root, |node, key| {
                node.map(|node| match key.parse::<usize>() {
                    Ok(index) if node.is_array() => node.get(index).cloned(),
                    _ => node.get(key).cloned(),
                })
            })
            .flatten()
            .map(Lookup::Value)
            .ok_or_else(|| SmokeyError::Template(format!("unresolved placeholder '{expr}'")))
    }
}

/// A suite fully expanded for one profile: widgets inlined, matrices multiplied.
#[derive(Debug, Clone, PartialEq)]
pub struct ExpandedSuite {
    pub name: String,
    pub profile: String,
    pub vars: BTreeMap<String, Value>,
    pub secrets: SecretValues,
    pub endpoints: BTreeMap<String, String>,
    pub fixtures: BTreeMap<String, Value>,
    /// Empty when the profile disables setup (`run_setup: false`).
    pub setup: Vec<ResolvedStep>,
    /// Empty when the profile disables setup (`run_setup: false`).
    pub teardown: Vec<ResolvedStep>,
    pub scenarios: Vec<ExpandedScenario>,
}

impl ExpandedSuite {
    /// Keeps only scenarios carrying at least one of `tags` (no-op when `tags` is empty).
    pub fn retain_tags(&mut self, tags: &[String]) {
        if !tags.is_empty() {
            self.scenarios
                .retain(|scenario| scenario.tags.iter().any(|tag| tags.contains(tag)));
        }
    }
}

/// One concrete test case (a scenario or one of its matrix combinations).
#[derive(Debug, Clone, PartialEq)]
pub struct ExpandedScenario {
    pub id: String,
    pub base_id: String,
    /// `title`, else `description`, else `id`.
    pub title: String,
    pub kind: ScenarioKind,
    pub tags: Vec<String>,
    pub matrix: BTreeMap<String, Value>,
    pub steps: Vec<ResolvedStep>,
    pub finally: Option<ResolvedStep>,
}

/// A step with widgets inlined and timeout/retry policy resolved; templates still pending.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedStep {
    pub id: String,
    pub action: Action,
    pub expect: Expect,
    pub extract: BTreeMap<String, Extractor>,
    pub retries: RetryPolicy,
    pub timeout_ms: u64,
    /// When set, the step is re-run until its expectations pass (supersedes `retries`).
    pub poll: Option<PollPolicy>,
}

/// Expands a validated suite against a resolved profile.
pub fn expand_suite(
    suite: &Suite,
    profile: &ResolvedProfile,
) -> Result<ExpandedSuite, SmokeyError> {
    let mut scenarios = Vec::new();
    let mut seen = BTreeSet::new();
    for scenario in &suite.scenarios {
        for case in expand_scenario(suite, scenario, profile)? {
            if !seen.insert(case.id.clone()) {
                return Err(SmokeyError::Validation(format!(
                    "expanded scenario id '{}' is not unique",
                    case.id
                )));
            }
            scenarios.push(case);
        }
    }
    let lifecycle = |label: &str, steps: &[StepSpec]| {
        steps
            .iter()
            .map(|step| resolve_step(suite, step, profile))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| SmokeyError::Template(format!("{label}: {}", error_detail(err))))
    };
    let (setup, teardown) = if profile.run_setup {
        let declared = suite
            .profiles
            .get(&profile.name)
            .and_then(|declared| declared.setup.as_deref())
            .unwrap_or(suite.setup.as_slice());
        (
            lifecycle("setup", declared)?,
            lifecycle("teardown", &suite.teardown)?,
        )
    } else {
        (Vec::new(), Vec::new())
    };
    Ok(ExpandedSuite {
        name: suite.name.clone(),
        profile: profile.name.clone(),
        vars: profile.vars.clone(),
        secrets: profile.secrets.clone(),
        endpoints: profile.endpoints.clone(),
        fixtures: profile.fixtures.clone(),
        setup,
        teardown,
        scenarios,
    })
}

fn expand_scenario(
    suite: &Suite,
    scenario: &Scenario,
    profile: &ResolvedProfile,
) -> Result<Vec<ExpandedScenario>, SmokeyError> {
    let ctx = |err: SmokeyError| {
        SmokeyError::Template(format!("scenario '{}': {}", scenario.id, error_detail(err)))
    };
    let steps = scenario
        .steps
        .iter()
        .map(|step| resolve_step(suite, step, profile))
        .collect::<Result<Vec<_>, _>>()
        .map_err(ctx)?;
    let finally = scenario
        .finally
        .as_ref()
        .map(|step| resolve_step(suite, step, profile))
        .transpose()
        .map_err(ctx)?;
    let polls = steps.iter().any(|step| step.poll.is_some());
    let kind = ScenarioKind::resolve(scenario.kind, steps.len(), polls);
    Ok(matrix_cases(&scenario.matrix)
        .into_iter()
        .map(|matrix| ExpandedScenario {
            id: case_id(&scenario.id, &matrix),
            base_id: scenario.id.clone(),
            title: scenario_title(scenario).to_string(),
            kind,
            tags: scenario.tags.clone(),
            matrix,
            steps: steps.clone(),
            finally: finally.clone(),
        })
        .collect())
}

pub(super) fn scenario_title(scenario: &Scenario) -> &str {
    scenario
        .title
        .as_deref()
        .or(scenario.description.as_deref())
        .unwrap_or(&scenario.id)
}

fn error_detail(err: SmokeyError) -> String {
    match err {
        SmokeyError::Template(detail) | SmokeyError::Validation(detail) => detail,
        other => other.to_string(),
    }
}

/// Cartesian product over matrix keys in sorted order; the first key varies slowest.
pub(super) fn matrix_cases(matrix: &BTreeMap<String, Vec<Value>>) -> Vec<BTreeMap<String, Value>> {
    matrix
        .iter()
        .fold(vec![BTreeMap::new()], |cases, (key, values)| {
            cases
                .iter()
                .flat_map(|case| {
                    values.iter().map(move |value| {
                        let mut next = case.clone();
                        next.insert(key.clone(), value.clone());
                        next
                    })
                })
                .collect()
        })
}

pub(super) fn case_id(base: &str, matrix: &BTreeMap<String, Value>) -> String {
    if matrix.is_empty() {
        return base.to_string();
    }
    let pairs: Vec<String> = matrix
        .iter()
        .map(|(key, value)| match value {
            Value::String(text) => format!("{key}={text}"),
            other => format!("{key}={other}"),
        })
        .collect();
    format!("{base}[{}]", pairs.join(","))
}

fn resolve_step(
    suite: &Suite,
    spec: &StepSpec,
    profile: &ResolvedProfile,
) -> Result<ResolvedStep, SmokeyError> {
    let flat = flatten(suite, spec.clone())?;
    let id = flat.id.clone().unwrap_or_default();
    let mut action = flat.action().ok_or_else(|| {
        SmokeyError::Validation(format!("step '{id}' must resolve to exactly one protocol"))
    })?;
    match &mut action {
        Action::Http(http) => {
            if let Some(name) = http.endpoint.take() {
                let (url, path) = bind_path(endpoint_url(profile, &name)?, http.path.take());
                (http.url, http.path) = (Some(url), path);
            }
            for (name, value) in &profile.headers {
                if !http
                    .headers
                    .keys()
                    .any(|key| key.eq_ignore_ascii_case(name))
                {
                    http.headers.insert(name.clone(), value.clone());
                }
            }
        }
        Action::Mcp(mcp) => {
            if let Some(name) = mcp.endpoint.take() {
                let (endpoint, path) = bind_path(endpoint_url(profile, &name)?, mcp.path.take());
                mcp.path = path;
                mcp.transport = Some(McpTransport::StreamableHttp {
                    endpoint,
                    headers: BTreeMap::new(),
                    protocol_version: None,
                });
            }
        }
        Action::Exec(_) => {}
    }
    Ok(ResolvedStep {
        id,
        action,
        expect: flat.expect.unwrap_or_default(),
        extract: flat.extract,
        retries: flat.retries.unwrap_or_else(|| profile.retries.clone()),
        timeout_ms: flat.timeout_ms.unwrap_or(profile.timeout_ms),
        poll: flat.poll,
    })
}

fn endpoint_url<'a>(profile: &'a ResolvedProfile, name: &str) -> Result<&'a str, SmokeyError> {
    profile
        .endpoints
        .get(name)
        .map(String::as_str)
        .ok_or_else(|| {
            let known: Vec<&str> = profile.endpoints.keys().map(String::as_str).collect();
            SmokeyError::Template(format!(
                "unknown endpoint '{name}' for profile '{}' (defined: {known:?})",
                profile.name
            ))
        })
}

/// Joins a literal `path` onto `base` now. A templated path stays pending until the step is
/// rendered, so a placeholder that interpolates to `/v2/...` cannot produce a `//` separator.
fn bind_path(base: &str, path: Option<String>) -> (String, Option<String>) {
    match path {
        Some(path) if path.contains("{{") => (base.to_string(), Some(path)),
        path => (join_url(base, path.as_deref()), None),
    }
}

/// Joins a base URL and optional path with exactly one `/` between them.
pub(super) fn join_url(base: &str, path: Option<&str>) -> String {
    match path.filter(|path| !path.is_empty()) {
        Some(path) => format!(
            "{}/{}",
            base.trim_end_matches('/'),
            path.trim_start_matches('/')
        ),
        None => base.to_string(),
    }
}

/// Inlines a `use:` widget (widgets are flat, so one level is all there is).
pub(super) fn flatten(suite: &Suite, spec: StepSpec) -> Result<StepSpec, SmokeyError> {
    let Some(name) = spec.use_widget.clone() else {
        return Ok(spec);
    };
    let widget = suite
        .widget(&name)
        .ok_or_else(|| SmokeyError::Template(format!("unknown widget '{name}'")))?;
    if let Some(unknown) = spec
        .with
        .keys()
        .find(|key| !widget.params.contains_key(*key))
    {
        return Err(SmokeyError::Template(format!(
            "widget '{name}' has no parameter '{unknown}'"
        )));
    }
    let mut params = BTreeMap::new();
    for (param, default) in &widget.params {
        let value = spec
            .with
            .get(param)
            .or((!default.is_null()).then_some(default))
            .ok_or_else(|| {
                SmokeyError::Template(format!("widget '{name}' requires parameter '{param}'"))
            })?;
        params.insert(param.clone(), value.clone());
    }
    let resolve = |expr: &str| match params.get(expr) {
        Some(value) => Ok(Lookup::Value(value.clone())),
        None if expr.contains('.') => Ok(Lookup::Keep),
        None => Err(SmokeyError::Template(format!(
            "widget '{name}' references undeclared parameter '{expr}'"
        ))),
    };
    let body: StepSpec = interpolate_as(&widget.body, &resolve)?;
    if body.use_widget.is_some() {
        return Err(SmokeyError::Template(format!(
            "widget '{name}' cannot `use:` another widget (widgets are flat)"
        )));
    }
    overlay(body, spec)
}

/// Applies a caller's `id`/`expect`/`extract`/`retries`/`timeout_ms` over an instantiated widget.
fn overlay(base: StepSpec, caller: StepSpec) -> Result<StepSpec, SmokeyError> {
    let expect = match (base.expect, caller.expect) {
        (Some(base), Some(caller)) => Some(merge_expect(&base, &caller)?),
        (base, caller) => caller.or(base),
    };
    let mut extract = base.extract;
    extract.extend(caller.extract);
    Ok(StepSpec {
        id: caller.id.or(base.id),
        use_widget: None,
        with: BTreeMap::new(),
        http: base.http,
        mcp: base.mcp,
        exec: base.exec,
        expect,
        extract,
        retries: caller.retries.or(base.retries),
        timeout_ms: caller.timeout_ms.or(base.timeout_ms),
        poll: caller.poll.or(base.poll),
    })
}

/// Field-level merge where map-valued checks (`headers`, `json_equals`, ...) merge per key.
fn merge_expect(base: &Expect, caller: &Expect) -> Result<Expect, SmokeyError> {
    let to_value = |expect: &Expect| {
        serde_json::to_value(expect).map_err(|err| SmokeyError::Template(err.to_string()))
    };
    let (mut merged, overrides) = (to_value(base)?, to_value(caller)?);
    if let (Value::Object(merged), Value::Object(overrides)) = (&mut merged, overrides) {
        for (key, value) in overrides {
            match (merged.get_mut(&key), value) {
                (Some(Value::Object(existing)), Value::Object(extra)) => existing.extend(extra),
                (_, value) => {
                    merged.insert(key, value);
                }
            }
        }
    }
    serde_json::from_value(merged).map_err(|err| SmokeyError::Template(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scope_resolve(expr: &str) -> Result<Lookup, SmokeyError> {
        let vars = BTreeMap::from([
            ("n".to_string(), json!(3)),
            ("obj".into(), json!({"a": [1, 2]})),
        ]);
        let steps = BTreeMap::from([(
            "login".to_string(),
            BTreeMap::from([("token".to_string(), json!("{{ vars.n }}"))]),
        )]);
        let scope = Scope {
            vars: &vars,
            secrets: &SecretValues::default(),
            matrix: &BTreeMap::new(),
            steps: &steps,
            endpoints: &BTreeMap::new(),
            fixtures: &BTreeMap::new(),
        };
        scope.resolve(expr)
    }

    #[test]
    fn interpolation_is_typed_single_pass_and_strict() {
        let run = |v: Value| interpolate_value(&v, &scope_resolve);
        assert_eq!(run(json!("{{ vars.n }}")).ok(), Some(json!(3)));
        assert_eq!(run(json!("n={{vars.n}}!")).ok(), Some(json!("n=3!")));
        assert_eq!(run(json!("{{ vars.obj.a.1 }}")).ok(), Some(json!(2)));
        // Extracted values are inserted verbatim, never re-expanded.
        assert_eq!(
            run(json!("{{ steps.login.token }}")).ok(),
            Some(json!("{{ vars.n }}"))
        );
        assert_eq!(
            run(json!("literal {{ not closed")).ok(),
            Some(json!("literal {{ not closed"))
        );
        assert!(matches!(
            run(json!("{{ vars.missing }}")),
            Err(SmokeyError::Template(_))
        ));
        assert!(matches!(
            run(json!("{{ bare }}")),
            Err(SmokeyError::Template(_))
        ));
        assert!(matches!(
            run(json!("{{ a b }}")),
            Err(SmokeyError::Template(_))
        ));
    }

    #[test]
    fn matrix_is_sorted_cartesian() {
        let matrix = BTreeMap::from([
            ("z".to_string(), vec![json!(1), json!(2)]),
            ("a".to_string(), vec![json!("x"), json!("y")]),
        ]);
        let ids: Vec<String> = matrix_cases(&matrix)
            .iter()
            .map(|case| case_id("s", case))
            .collect();
        assert_eq!(
            ids,
            ["s[a=x,z=1]", "s[a=x,z=2]", "s[a=y,z=1]", "s[a=y,z=2]"]
        );
        assert_eq!(case_id("s", &BTreeMap::new()), "s");
    }
}
