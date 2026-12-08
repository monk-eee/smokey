//! Report model and CI-native reporters; every renderer scrubs through [`Redactor`] (ADR-0006).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::Serialize;
use serde_json::{Map, Value};

use super::assert::{AssertionFailure, AssertionResult};
use super::include::IncludedFile;
use super::redact::{Redactor, xml_escape};
use super::schema::SUITE_API_VERSION;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Passed,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepReport {
    pub id: String,
    pub outcome: Outcome,
    pub attempts: u32,
    pub duration_ms: u64,
    pub latency_ms: Option<u64>,
    /// True for the scenario's `finally` step; its failure does not fail the scenario.
    pub cleanup: bool,
    pub failures: Vec<AssertionFailure>,
    /// Redacted `METHOD target` summary of the last rendered request.
    pub request: Option<String>,
    pub status: Option<u16>,
    pub exit_code: Option<i32>,
    /// SHA-256 of the last observed response body.
    pub body_sha256: Option<String>,
    /// Every configured check from the final attempt (passing and failing).
    pub assertions: Vec<AssertionResult>,
    /// One entry per retry/poll attempt.
    pub trace: Vec<AttemptTrace>,
    /// Redacted response headers and truncated body captured on failure.
    pub context: Option<FailureContext>,
}

impl StepReport {
    pub fn new(id: impl Into<String>, outcome: Outcome) -> Self {
        Self {
            id: id.into(),
            outcome,
            attempts: 0,
            duration_ms: 0,
            latency_ms: None,
            cleanup: false,
            failures: Vec::new(),
            request: None,
            status: None,
            exit_code: None,
            body_sha256: None,
            assertions: Vec::new(),
            trace: Vec::new(),
            context: None,
        }
    }
}

/// Diagnostics for a single retry or poll attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AttemptTrace {
    pub attempt: u32,
    /// Milliseconds since the step started when this attempt finished.
    pub elapsed_ms: u64,
    pub latency_ms: Option<u64>,
    pub status: Option<u16>,
    pub exit_code: Option<i32>,
    pub passed: bool,
    pub failures: Vec<AssertionFailure>,
}

/// Redacted response context attached to failed steps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FailureContext {
    pub headers: BTreeMap<String, String>,
    pub body_snippet: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ScenarioReport {
    pub id: String,
    pub tags: Vec<String>,
    pub matrix: BTreeMap<String, Value>,
    pub outcome: Outcome,
    pub duration_ms: u64,
    pub steps: Vec<StepReport>,
}

impl ScenarioReport {
    /// `(step id, cleanup, failure)` for every recorded failure.
    fn failures(&self) -> impl Iterator<Item = (&str, bool, &AssertionFailure)> {
        self.steps.iter().flat_map(|step| {
            step.failures
                .iter()
                .map(move |failure| (step.id.as_str(), step.cleanup, failure))
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SuiteReport {
    pub suite: String,
    pub profile: String,
    pub duration_ms: u64,
    /// Scenarios in declared order, regardless of execution order.
    pub scenarios: Vec<ScenarioReport>,
    pub smokey_version: String,
    pub suite_sha256: Option<String>,
    /// Resolved `include:` fragments in declared order (empty for single-file suites).
    pub included_files: Vec<IncludedFile>,
    /// Unix epoch milliseconds when the run started.
    pub started_at_ms: u64,
    /// Endpoint name -> origin (`scheme://host:port`); scrubbed again at render time.
    pub endpoints: BTreeMap<String, String>,
    pub shuffle_seed: Option<u64>,
    /// Scenario ids in the order they actually ran.
    pub execution_order: Vec<String>,
    pub setup: Vec<StepReport>,
    pub teardown: Vec<StepReport>,
}

impl SuiteReport {
    pub fn passed(&self) -> bool {
        self.failed_count() == 0
            && self
                .setup
                .iter()
                .all(|step| step.outcome == Outcome::Passed)
    }

    pub fn failed_count(&self) -> usize {
        self.scenarios
            .iter()
            .filter(|scenario| scenario.outcome == Outcome::Failed)
            .count()
    }

    /// `(level, phase, step, failure)` for failed setup (error) and teardown (warning) steps.
    fn lifecycle_failures(
        &self,
    ) -> impl Iterator<Item = (&'static str, &'static str, &str, &AssertionFailure)> {
        let phases = [
            ("error", "setup", &self.setup),
            ("warning", "teardown", &self.teardown),
        ];
        phases.into_iter().flat_map(|(level, phase, steps)| {
            steps.iter().flat_map(move |step| {
                step.failures
                    .iter()
                    .map(move |failure| (level, phase, step.id.as_str(), failure))
            })
        })
    }
}

fn seconds(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

fn failure_line(step: &str, cleanup: bool, failure: &AssertionFailure) -> String {
    let role = if cleanup { " (cleanup)" } else { "" };
    format!("step '{step}'{role} {}", failure.message())
}

/// Human-readable pass/fail summary with timings.
pub fn render_console(report: &SuiteReport, redactor: &Redactor) -> String {
    let mut out = format!(
        "smokey: suite '{}' (profile '{}')\n",
        report.suite, report.profile
    );
    for scenario in &report.scenarios {
        let label = match scenario.outcome {
            Outcome::Passed => "PASS",
            Outcome::Failed => "FAIL",
            Outcome::Skipped => "SKIP",
        };
        let _ = writeln!(
            out,
            "  {label} {} ({} ms)",
            scenario.id, scenario.duration_ms
        );
        for (step, cleanup, failure) in scenario.failures() {
            let _ = writeln!(out, "       {}", failure_line(step, cleanup, failure));
        }
    }
    for (_, phase, step, failure) in report.lifecycle_failures() {
        let _ = writeln!(out, "  {phase} step '{step}' {}", failure.message());
    }
    let total = report.scenarios.len();
    let failed = report.failed_count();
    let _ = writeln!(
        out,
        "{total} scenarios: {} passed, {failed} failed ({} ms)",
        total - failed,
        report.duration_ms
    );
    redactor.scrub(&out)
}

/// JUnit XML for ADO `PublishTestResults@2` and GitHub test reporters.
pub fn render_junit(report: &SuiteReport, redactor: &Redactor) -> String {
    let esc = |text: &str| xml_escape(&redactor.scrub(text));
    let suite = esc(&report.suite);
    let (tests, failures) = (report.scenarios.len(), report.failed_count());
    let time = seconds(report.duration_ms);
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let counts = format!(
        "tests=\"{tests}\" failures=\"{failures}\" errors=\"0\" skipped=\"0\" time=\"{time}\""
    );
    let _ = writeln!(out, "<testsuites name=\"{suite}\" {counts}>");
    let _ = writeln!(out, "  <testsuite name=\"{suite}\" {counts}>");
    let _ = writeln!(
        out,
        "    <properties><property name=\"profile\" value=\"{}\"/></properties>",
        esc(&report.profile)
    );
    for scenario in &report.scenarios {
        let _ = write!(
            out,
            "    <testcase name=\"{}\" classname=\"{suite}\" time=\"{}\"",
            esc(&scenario.id),
            seconds(scenario.duration_ms)
        );
        let (failed, cleanup): (Vec<_>, Vec<_>) = scenario
            .failures()
            .map(|(step, is_cleanup, failure)| (is_cleanup, step, failure))
            .partition(|(is_cleanup, _, _)| !is_cleanup);
        if failed.is_empty() && cleanup.is_empty() {
            out.push_str("/>\n");
            continue;
        }
        out.push_str(">\n");
        let lines = |items: &[(bool, &str, &AssertionFailure)]| {
            items
                .iter()
                .map(|(is_cleanup, step, failure)| esc(&failure_line(step, *is_cleanup, failure)))
                .collect::<Vec<_>>()
                .join("\n")
        };
        if let Some((_, step, first)) = failed.first() {
            let _ = writeln!(
                out,
                "      <failure message=\"{}\" type=\"{}\">{}</failure>",
                esc(&failure_line(step, false, first)),
                esc(&first.check),
                lines(&failed)
            );
        }
        if !cleanup.is_empty() {
            let _ = writeln!(out, "      <system-err>{}</system-err>", lines(&cleanup));
        }
        out.push_str("    </testcase>\n");
    }
    out.push_str("  </testsuite>\n</testsuites>\n");
    redactor.scrub(&out)
}

/// Azure DevOps escaping: `%`, CR, LF always; `;` and `]` in properties; other controls neutralized.
fn ado_escape(text: &str, property: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '%' => out.push_str("%AZP25"),
            '\r' => out.push_str("%0D"),
            '\n' => out.push_str("%0A"),
            ';' if property => out.push_str("%3B"),
            ']' if property => out.push_str("%5D"),
            c => push_visible(&mut out, c),
        }
    }
    out
}

/// GitHub Actions workflow-command escaping; `:` and `,` are also escaped in properties.
fn github_escape(text: &str, property: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '%' => out.push_str("%25"),
            '\r' => out.push_str("%0D"),
            '\n' => out.push_str("%0A"),
            ':' if property => out.push_str("%3A"),
            ',' if property => out.push_str("%2C"),
            c => push_visible(&mut out, c),
        }
    }
    out
}

/// Replaces control and line-separator characters that could forge log commands.
fn push_visible(out: &mut String, c: char) {
    if (c.is_control() && c != '\t') || c == '\u{2028}' || c == '\u{2029}' {
        out.push('\u{FFFD}');
    } else {
        out.push(c);
    }
}

/// Yields `(level, title, message)` for annotations; cleanup and teardown failures are warnings.
fn annotations<'a>(
    report: &'a SuiteReport,
    redactor: &'a Redactor,
) -> impl Iterator<Item = (&'static str, String, String)> + 'a {
    let scenarios = report.scenarios.iter().flat_map(move |scenario| {
        scenario.failures().map(move |(step, cleanup, failure)| {
            let level = if cleanup { "warning" } else { "error" };
            let message = format!("{}: {}", scenario.id, failure_line(step, cleanup, failure));
            (
                level,
                redactor.scrub(&scenario.id),
                redactor.scrub(&message),
            )
        })
    });
    let lifecycle = report
        .lifecycle_failures()
        .map(move |(level, phase, step, failure)| {
            let message = format!("{phase}: step '{step}' {}", failure.message());
            (level, format!("({phase})"), redactor.scrub(&message))
        });
    scenarios.chain(lifecycle)
}

/// `##vso[task.logissue ...]` lines for each failure.
pub fn render_ado(report: &SuiteReport, redactor: &Redactor, source: &str) -> String {
    let source = ado_escape(&redactor.scrub(source), true);
    let out: String = annotations(report, redactor)
        .map(|(level, _, message)| {
            format!(
                "##vso[task.logissue type={level};sourcepath={source};]{}\n",
                ado_escape(&message, false)
            )
        })
        .collect();
    redactor.scrub(&out)
}

/// GitHub Actions `::error` / `::warning` annotations for each failure.
pub fn render_github(report: &SuiteReport, redactor: &Redactor, source: &str) -> String {
    let source = github_escape(&redactor.scrub(source), true);
    let out: String = annotations(report, redactor)
        .map(|(level, title, message)| {
            format!(
                "::{level} file={source},title={}::{}\n",
                github_escape(&title, true),
                github_escape(&message, false)
            )
        })
        .collect();
    redactor.scrub(&out)
}

fn to_json_string(mut value: Value, redactor: &Redactor, pretty: bool) -> String {
    redactor.scrub_json(&mut value);
    let text = if pretty {
        serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string())
    } else {
        value.to_string()
    };
    redactor.scrub(&text)
}

/// Structured machine-readable receipt.
pub fn render_json(report: &SuiteReport, redactor: &Redactor) -> String {
    let total = report.scenarios.len();
    let failed = report.failed_count();
    let mut receipt = Map::new();
    receipt.insert("api_version".into(), SUITE_API_VERSION.into());
    receipt.insert("suite".into(), report.suite.clone().into());
    receipt.insert("profile".into(), report.profile.clone().into());
    receipt.insert("passed".into(), report.passed().into());
    receipt.insert(
        "summary".into(),
        Value::Object(Map::from_iter([
            ("total".to_string(), total.into()),
            ("passed".to_string(), (total - failed).into()),
            ("failed".to_string(), failed.into()),
        ])),
    );
    receipt.insert("duration_ms".into(), report.duration_ms.into());
    receipt.insert(
        "scenarios".into(),
        serde_json::to_value(&report.scenarios).unwrap_or_default(),
    );
    for (key, steps) in [("setup", &report.setup), ("teardown", &report.teardown)] {
        if !steps.is_empty() {
            receipt.insert(key.into(), serde_json::to_value(steps).unwrap_or_default());
        }
    }
    to_json_string(Value::Object(receipt), redactor, true)
}

/// FSTOP `suite-job/v1` output: `{"passed":[...]}` in declared scenario order.
pub fn render_fstop_suite(report: &SuiteReport, redactor: &Redactor) -> String {
    let passed = report
        .scenarios
        .iter()
        .filter(|scenario| scenario.outcome == Outcome::Passed)
        .map(|scenario| Value::String(scenario.id.clone()))
        .collect();
    let doc = Value::Object(Map::from_iter([(
        "passed".to_string(),
        Value::Array(passed),
    )]));
    to_json_string(doc, redactor, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_neutralize_command_injection() {
        assert_eq!(
            ado_escape("a%b\r\n;]\u{1b}", false),
            "a%AZP25b%0D%0A;]\u{FFFD}"
        );
        assert_eq!(ado_escape("a;b]c", true), "a%3Bb%5Dc");
        assert_eq!(github_escape("x%\n::y", false), "x%25%0A::y");
        assert_eq!(github_escape("f:1,2", true), "f%3A1%2C2");
        assert_eq!(seconds(1234), "1.234");
    }
}
