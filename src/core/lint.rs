//! Offline advice for suite authors. Findings identify declarations, never request values.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::Serialize;
use serde_json::Value;

use super::builtins::BUILTIN_WIDGET_PREFIX;
use super::check::References;
use super::expand::{Lookup, flatten, interpolate_value};
use super::schema::{Scenario, ScenarioKind, StepSpec, Suite};
use crate::driver::{HttpAuth, HttpMethod, McpTransport};
use crate::error::SmokeyError;

pub const LINT_SCHEMA: &str = "smokey.lint.v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LintSeverity {
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LintFinding {
    pub code: &'static str,
    pub severity: LintSeverity,
    pub location: String,
    pub message: String,
    pub suggestion: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LintReport {
    pub schema: String,
    pub suite: String,
    pub findings: Vec<LintFinding>,
}

impl LintReport {
    fn add(
        &mut self,
        code: &'static str,
        severity: LintSeverity,
        location: &str,
        message: &str,
        suggestion: &str,
    ) {
        self.findings.push(LintFinding {
            code,
            severity,
            location: location.into(),
            message: message.into(),
            suggestion: suggestion.into(),
        });
    }

    fn credential(&mut self, location: &str) {
        self.add("SMK002", LintSeverity::Warning, location,
            "This declaration may contain a hardcoded credential.",
            "Set `secrets: { credential: env:API_CREDENTIAL }` under each profile and use `{{ secrets.credential }}` instead.");
    }

    fn headers(&mut self, location: &str, headers: &BTreeMap<String, String>) {
        for (name, value) in headers {
            if (name.eq_ignore_ascii_case("authorization")
                || name.eq_ignore_ascii_case("x-api-key"))
                && literal(value)
            {
                self.credential(&format!("{location}.{name}"));
            }
        }
    }

    fn vars(&mut self, location: &str, vars: &BTreeMap<String, Value>) {
        for name in vars.keys() {
            // Split both punctuation and camelCase; "author" is not "auth".
            let mut words = String::new();
            for c in name.chars() {
                if c.is_ascii_uppercase() && words.ends_with(|p: char| p.is_ascii_lowercase()) {
                    words.push('_');
                }
                words.push(c);
            }
            let lower = words.to_ascii_lowercase().replace('-', "_");
            let parts: Vec<_> = lower.split('_').collect();
            if parts.iter().any(|w| {
                matches!(
                    *w,
                    "token" | "secret" | "password" | "passwd" | "apikey" | "auth"
                )
            }) || parts.windows(2).any(|w| w == ["api", "key"])
            {
                self.credential(&format!("{location}.{name}"));
            }
        }
    }

    fn unused(&mut self, location: &str) {
        self.add(
            "SMK005",
            LintSeverity::Info,
            location,
            "No step references this declaration.",
            "Remove this declaration or correct the spelling at its intended use site.",
        );
    }

    /// `builtin` marks a curated `smokey-*` probe, whose status-only contract is deliberate.
    fn inspect(&mut self, step: &StepSpec, location: &str, multi_profile: bool, builtin: bool) {
        let mut url = None;
        if let Some(http) = &step.http {
            url = http.url.as_deref();
            self.headers(&format!("{location}.http.headers"), &http.headers);
            let credential = http.auth.as_ref().map(|auth| match auth {
                HttpAuth::Bearer { token } => token,
                HttpAuth::Basic { password, .. } => password,
            });
            if credential.is_some_and(|v| literal(v)) {
                self.credential(&format!("{location}.http.auth"));
            }
            if http.method != HttpMethod::Head
                && !builtin
                && let Some(e) = &step.expect
                && e.status
                    .as_ref()
                    .is_some_and(|s| !s.accepts(204) && !s.accepts(304))
                && e.headers.is_empty()
                && e.content_type.is_none()
                && e.json_paths_present.is_empty()
                && e.json_equals.is_empty()
                && e.json_contains.is_empty()
                && e.body_contains.is_none()
                && e.body_matches.is_none()
            {
                self.add("SMK001", LintSeverity::Warning, location, "The status can pass with an invalid or empty response.",
                    "Add `json_paths_present: ['$.id']` under `expect`, or check `json_equals`, `content_type`, or `body_contains`.");
            }
            if matches!(http.method, HttpMethod::Post | HttpMethod::Patch)
                && step.poll.is_none()
                && step.retries.as_ref().is_some_and(|r| {
                    r.attempts > 1 && r.on_status.is_empty() && !r.on_transport_error
                })
            {
                self.add("SMK009", LintSeverity::Warning, location, "Retrying every failure can repeat a write.",
                    "Set `on_status: [502, 503, 504]` under `retries`, or confirm the operation is idempotent.");
            }
        }
        if let Some(McpTransport::StreamableHttp {
            endpoint, headers, ..
        }) = step.mcp.as_ref().and_then(|m| m.transport.as_ref())
        {
            url = Some(endpoint);
            self.headers(&format!("{location}.mcp.transport.headers"), headers);
        }
        if multi_profile
            && url.is_some_and(|u| {
                literal(u) && (u.starts_with("http://") || u.starts_with("https://"))
            })
        {
            self.add("SMK003", LintSeverity::Warning, location, "A literal URL selects the same host for every profile.",
                "Move the origin to `profiles.<name>.endpoints.api`; use `endpoint: api` and `path: /health` (replace with the original path).");
        }
        if step.poll.is_some_and(|p| p.timeout_ms / 2 < p.interval_ms) {
            self.add("SMK008", LintSeverity::Warning, location, "The poll budget is shorter than two intervals.",
                "Allow at least two intervals, e.g. `poll: { interval_ms: 500, timeout_ms: 2000 }`.");
        }
    }
}

fn literal(value: &str) -> bool {
    !value.trim().is_empty() && !value.contains("{{")
}

// Keep raw request targets only as grouping keys, never as diagnostic text.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Signature(
    &'static str,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn signature(step: &StepSpec) -> Option<Signature> {
    if let Some(h) = &step.http {
        return Some(Signature(
            "http",
            format!("{:?}", h.method),
            h.endpoint.clone(),
            h.path.clone(),
            h.url.clone(),
            None,
        ));
    }
    let m = step.mcp.as_ref()?;
    let url = match &m.transport {
        Some(McpTransport::Stdio { .. }) => return None,
        Some(McpTransport::StreamableHttp { endpoint, .. }) => Some(endpoint.clone()),
        None => None,
    };
    Some(Signature(
        "mcp",
        m.method.clone(),
        m.endpoint.clone(),
        m.path.clone(),
        url,
        m.tool.clone(),
    ))
}

#[derive(Default)]
struct Usage {
    names: References,
    widgets: BTreeSet<String>,
    dynamic_endpoint: bool,
    incomplete: bool,
}

impl Usage {
    fn step(
        &mut self,
        suite: &Suite,
        spec: &StepSpec,
        location: &str,
        report: &mut LintReport,
    ) -> Option<StepSpec> {
        self.widgets.extend(spec.use_widget.iter().cloned());
        let Ok(mut step) = flatten(suite, spec.clone()) else {
            // Invalid widget calls belong to validation; they cannot prove anything unused.
            self.incomplete = true;
            return None;
        };
        let builtin = spec
            .use_widget
            .as_deref()
            .is_some_and(|name| name.starts_with(BUILTIN_WIDGET_PREFIX));
        report.inspect(&step, location, suite.profiles.len() >= 2, builtin);
        // Inherited headers are consumers too, unless this call overrides the header.
        if let Some(http) = &mut step.http {
            for (name, value) in &suite.defaults.headers {
                if !http
                    .headers
                    .keys()
                    .any(|key| key.eq_ignore_ascii_case(name))
                {
                    http.headers.insert(name.clone(), value.clone());
                }
            }
        }
        self.incomplete |= self.names.scan(&step).is_err();
        self.dynamic_endpoint |= step
            .http
            .as_ref()
            .and_then(|h| h.endpoint.as_ref())
            .or_else(|| step.mcp.as_ref().and_then(|m| m.endpoint.as_ref()))
            .is_some_and(|e| e.contains("{{"));
        Some(step)
    }
}

fn scan_outputs(
    step: &StepSpec,
    later: &mut BTreeSet<(String, String)>,
) -> Result<(), SmokeyError> {
    let refs = RefCell::new(later);
    let value = serde_json::to_value(step).map_err(|e| SmokeyError::Template(e.to_string()))?;
    interpolate_value(&value, &|expr| {
        let mut parts = expr.split('.');
        if let (Some("steps"), Some(id), Some(name)) = (parts.next(), parts.next(), parts.next()) {
            refs.borrow_mut().insert((id.into(), name.into()));
        }
        Ok(Lookup::Keep)
    })?;
    Ok(())
}

fn scenario_rules(
    suite: &Suite,
    scenario: &Scenario,
    usage: &mut Usage,
    report: &mut LintReport,
    groups: &mut BTreeMap<Signature, Vec<(String, String)>>,
) {
    let root = format!("scenario:{}", scenario.id);
    let mut later = BTreeSet::new();
    let mut known = true;
    let mut mutates = false;
    // At each extractor, `later` contains only consumers that execute after it.
    for (spec, cleanup) in scenario
        .steps
        .iter()
        .map(|s| (s, false))
        .chain(scenario.finally.iter().map(|s| (s, true)))
        .rev()
    {
        let id = spec.id.as_deref().unwrap_or_default();
        let role = if cleanup { "finally" } else { "step" };
        let location = format!("{root}/{role}:{id}");
        let Some(step) = usage.step(suite, spec, &location, report) else {
            known = false;
            continue;
        };
        if known {
            for name in step.extract.keys() {
                if !later.contains(&(id.into(), name.clone())) {
                    report.add("SMK004", LintSeverity::Warning, &format!("{location}.extract.{name}"),
                        "No later step consumes this extracted value.", &format!("Remove `{name}` from `extract`, or assert on the response field directly under `expect`."));
                }
            }
        }
        known &= scan_outputs(&step, &mut later).is_ok();
        if !cleanup {
            mutates |= step.http.as_ref().is_some_and(|h| {
                matches!(
                    h.method,
                    HttpMethod::Post | HttpMethod::Put | HttpMethod::Patch
                )
            });
            if scenario.steps.len() == 1
                && ScenarioKind::resolve(scenario.kind, 1, step.poll.is_some())
                    == ScenarioKind::Smoke
                && step
                    .expect
                    .as_ref()
                    .and_then(|e| e.max_latency_ms)
                    .is_none()
            {
                report.add("SMK010", LintSeverity::Info, &location, "This smoke check has no latency budget.",
                    "Set `max_latency_ms: 2000` under `expect`, adjusted to the service's latency budget.");
            }
        }
        if spec.use_widget.is_none()
            && let Some(key) = signature(&step)
        {
            groups
                .entry(key)
                .or_default()
                .push((scenario.id.clone(), location));
        }
    }
    if mutates && scenario.steps.len() > 1 && scenario.finally.is_none() {
        report.add("SMK007", LintSeverity::Info, &root, "This chain can leave changed state after a failure.",
            "Add a best-effort `finally: { id: cleanup, http: { method: DELETE, endpoint: api, path: '/items/{{ steps.create.id }}' } }` for the resource this scenario owns.");
    }
}

/// Analyze authored steps (including instantiated widgets), without expanding matrices,
/// resolving profiles or executing any part of the suite. Findings sort by code and location.
pub fn lint_suite(suite: &Suite) -> LintReport {
    let mut report = LintReport {
        schema: LINT_SCHEMA.into(),
        suite: suite.name.clone(),
        findings: vec![],
    };
    let mut usage = Usage::default();
    let mut groups = BTreeMap::new();
    report.vars("defaults.vars", &suite.defaults.vars);
    report.headers("defaults.headers", &suite.defaults.headers);
    for scenario in &suite.scenarios {
        scenario_rules(suite, scenario, &mut usage, &mut report, &mut groups);
    }
    for locations in groups.values_mut() {
        if locations.len() >= 3 && locations.iter().any(|(s, _)| s != &locations[0].0) {
            locations.sort();
            report.add("SMK006", LintSeverity::Info, &locations[0].1,
                &format!("{} inline steps share this method and request target.", locations.len()),
                "Move the shared request under `widgets: { probe: ... }`, then replace each inline request with `use: probe`.");
        }
    }
    let mut hooks = |label: &str, steps: &[StepSpec]| {
        for spec in steps {
            let location = format!("{label}/step:{}", spec.id.as_deref().unwrap_or_default());
            usage.step(suite, spec, &location, &mut report);
        }
    };
    hooks("setup", &suite.setup);
    hooks("teardown", &suite.teardown);
    for (name, profile) in &suite.profiles {
        if let Some(setup) = &profile.setup {
            hooks(&format!("profiles.{name}.setup"), setup);
        }
    }
    for name in suite.widgets.keys().filter(|n| !usage.widgets.contains(*n)) {
        report.unused(&format!("widgets.{name}"));
    }
    for (name, profile) in &suite.profiles {
        report.vars(&format!("profiles.{name}.vars"), &profile.vars);
        if !usage.incomplete {
            for key in profile
                .endpoints
                .keys()
                .filter(|k| !usage.dynamic_endpoint && !usage.names.endpoints.contains(*k))
            {
                report.unused(&format!("profiles.{name}.endpoints.{key}"));
            }
            for key in profile
                .fixtures
                .keys()
                .filter(|k| !usage.names.fixtures.contains(*k))
            {
                report.unused(&format!("profiles.{name}.fixtures.{key}"));
            }
        }
    }
    report
        .findings
        .sort_by(|a, b| (a.code, &a.location).cmp(&(b.code, &b.location)));
    report
}

pub fn render_lint_console(report: &LintReport) -> String {
    if report.findings.is_empty() {
        return "No lint findings.".into();
    }
    let mut out = String::new();
    for f in &report.findings {
        let label = match f.severity {
            LintSeverity::Warning => "warning",
            LintSeverity::Info => "info",
        };
        let _ = writeln!(
            out,
            "[{}] {label} ({}) {}\n  suggestion: {}",
            f.code, f.location, f.message, f.suggestion
        );
    }
    out
}

pub fn render_lint_json(report: &LintReport) -> Result<String, SmokeyError> {
    serde_json::to_string_pretty(report).map_err(|e| SmokeyError::Io(std::io::Error::other(e)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CiMode {
    Ado,
    Github,
}

// Same command/data escaping as the run reporters; source paths are command properties.
fn escape(text: &str, ci: CiMode, property: bool) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match (c, ci, property) {
            ('%', CiMode::Ado, _) => out.push_str("%AZP25"),
            ('%', CiMode::Github, _) => out.push_str("%25"),
            ('\r', _, _) => out.push_str("%0D"),
            ('\n', _, _) => out.push_str("%0A"),
            (';', CiMode::Ado, true) => out.push_str("%3B"),
            (']', CiMode::Ado, true) => out.push_str("%5D"),
            (':', CiMode::Github, true) => out.push_str("%3A"),
            (',', CiMode::Github, true) => out.push_str("%2C"),
            _ if (c.is_control() && c != '\t') || matches!(c, '\u{2028}' | '\u{2029}') => {
                out.push('\u{FFFD}')
            }
            _ => out.push(c),
        }
    }
    out
}

/// Emit one annotation per finding. Azure has no notice level, so info uses a warning there.
pub fn render_lint_ci(report: &LintReport, suite_path: &str, ci: CiMode) -> String {
    let path = escape(suite_path, ci, true);
    let mut out = String::new();
    for f in &report.findings {
        let message = escape(
            &format!(
                "[{}] ({}) {} suggestion: {}",
                f.code, f.location, f.message, f.suggestion
            ),
            ci,
            false,
        );
        match ci {
            CiMode::Ado => {
                let _ = writeln!(
                    out,
                    "##vso[task.logissue type=warning;sourcepath={path};]{message}"
                );
            }
            CiMode::Github => {
                let level = if f.severity == LintSeverity::Warning {
                    "warning"
                } else {
                    "notice"
                };
                let _ = writeln!(out, "::{level} file={path}::{message}");
            }
        }
    }
    out
}
