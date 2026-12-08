//! Sequential chained scenario runner with retries, extraction, and `finally` cleanup.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::assert::{AssertionFailure, evaluate, extract};
use super::expand::{ExpandedScenario, ExpandedSuite, ResolvedStep, Scope, interpolate_as};
use super::redact::Redactor;
use super::report::{Outcome, ScenarioReport, StepReport, SuiteReport};
use super::schema::{Action, Expect};
use crate::driver::{
    ExecRequest, HttpBody, HttpRequest, McpRequest, StepDriver, StepRequest, StepResponse,
};
use crate::error::SmokeyError;

/// Maximum characters kept per diagnostic field (applied after redaction).
const MAX_DIAGNOSTIC_CHARS: usize = 512;

type StepOutputs = BTreeMap<String, BTreeMap<String, Value>>;

/// Runs every expanded scenario in declared order and collects a redacted report.
pub async fn run_suite(
    suite: &ExpandedSuite,
    driver: &dyn StepDriver,
    redactor: &Redactor,
) -> SuiteReport {
    let started = Instant::now();
    let mut scenarios = Vec::with_capacity(suite.scenarios.len());
    for scenario in &suite.scenarios {
        scenarios.push(run_scenario(suite, scenario, driver, redactor).await);
    }
    SuiteReport {
        suite: suite.name.clone(),
        profile: suite.profile.clone(),
        duration_ms: elapsed_ms(started),
        scenarios,
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

async fn run_scenario(
    suite: &ExpandedSuite,
    scenario: &ExpandedScenario,
    driver: &dyn StepDriver,
    redactor: &Redactor,
) -> ScenarioReport {
    let started = Instant::now();
    let mut outputs = StepOutputs::new();
    let mut steps = Vec::new();
    let mut failed = false;
    for step in &scenario.steps {
        if failed {
            steps.push(StepReport {
                id: step.id.clone(),
                outcome: Outcome::Skipped,
                attempts: 0,
                duration_ms: 0,
                latency_ms: None,
                cleanup: false,
                failures: Vec::new(),
            });
            continue;
        }
        let report = run_step(suite, scenario, step, &mut outputs, driver, redactor).await;
        failed = report.outcome != Outcome::Passed;
        steps.push(report);
    }
    if let Some(cleanup) = &scenario.finally {
        let mut report = run_step(suite, scenario, cleanup, &mut outputs, driver, redactor).await;
        report.cleanup = true;
        steps.push(report);
    }
    ScenarioReport {
        id: scenario.id.clone(),
        tags: scenario.tags.clone(),
        matrix: scenario.matrix.clone(),
        outcome: if failed {
            Outcome::Failed
        } else {
            Outcome::Passed
        },
        duration_ms: elapsed_ms(started),
        steps,
    }
}

/// Outcome of one attempt: extracted values and latency, or failures plus retryability.
type Attempt = Result<(BTreeMap<String, Value>, u64), (Vec<AssertionFailure>, Option<u64>, bool)>;

async fn run_step(
    suite: &ExpandedSuite,
    scenario: &ExpandedScenario,
    step: &ResolvedStep,
    outputs: &mut StepOutputs,
    driver: &dyn StepDriver,
    redactor: &Redactor,
) -> StepReport {
    let started = Instant::now();
    let max_attempts = step.retries.attempts.max(1);
    let mut attempts = 0;
    let (outcome, latency_ms, failures) = loop {
        attempts += 1;
        let scope = Scope {
            vars: &suite.vars,
            secrets: &suite.secrets,
            matrix: &scenario.matrix,
            steps: outputs,
        };
        match attempt(step, &scope, driver).await {
            Ok((values, latency)) => {
                outputs.insert(step.id.clone(), values);
                break (Outcome::Passed, Some(latency), Vec::new());
            }
            Err((failures, latency, retryable)) => {
                if !retryable || attempts >= max_attempts {
                    break (Outcome::Failed, latency, failures);
                }
            }
        }
        if step.retries.backoff_ms > 0 {
            tokio::time::sleep(Duration::from_millis(step.retries.backoff_ms)).await;
        }
    };
    StepReport {
        id: step.id.clone(),
        outcome,
        attempts,
        duration_ms: elapsed_ms(started),
        latency_ms,
        cleanup: false,
        failures: failures
            .into_iter()
            .map(|failure| sanitize(failure, redactor))
            .collect(),
    }
}

async fn attempt(step: &ResolvedStep, scope: &Scope<'_>, driver: &dyn StepDriver) -> Attempt {
    let error =
        |check: &str, err: SmokeyError| AssertionFailure::new(check, "success", err.to_string());
    let (request, expect) =
        render(step, scope).map_err(|err| (vec![error("template", err)], None, false))?;
    let response: StepResponse = tokio::time::timeout(
        Duration::from_millis(step.timeout_ms),
        driver.execute(&request),
    )
    .await
    .map_err(|_| {
        let err = SmokeyError::Timeout {
            step: step.id.clone(),
            timeout_ms: step.timeout_ms,
        };
        (vec![error("timeout", err)], None, true)
    })?
    .map_err(|err| (vec![error("driver", err)], None, true))?;
    let latency = Some(response.latency_ms);
    let failures = evaluate(&expect, &response);
    if !failures.is_empty() {
        return Err((failures, latency, true));
    }
    let values =
        extract(&step.extract, &response).map_err(|failure| (vec![failure], latency, true))?;
    Ok((values, response.latency_ms))
}

/// Interpolates the step's action and expectations into a concrete driver request.
fn render(step: &ResolvedStep, scope: &Scope<'_>) -> Result<(StepRequest, Expect), SmokeyError> {
    let resolve = |expr: &str| scope.resolve(expr);
    let action = interpolate_as(&step.action, &resolve)?;
    let expect = interpolate_as(&step.expect, &resolve)?;
    let timeout_ms = step.timeout_ms;
    let request = match action {
        Action::Http(http) => StepRequest::Http(HttpRequest {
            method: http.method,
            url: http.url,
            headers: http.headers,
            query: http.query,
            body: http
                .json
                .map(HttpBody::Json)
                .or(http.body.map(HttpBody::Text)),
            auth: http.auth,
            timeout_ms,
            follow_redirects: http.follow_redirects.unwrap_or(true),
        }),
        Action::Mcp(mcp) => StepRequest::Mcp(McpRequest {
            transport: mcp.transport,
            method: mcp.method,
            tool: mcp.tool,
            params: mcp.params,
            session_id: mcp.session_id,
            timeout_ms,
        }),
        Action::Exec(exec) => StepRequest::Exec(ExecRequest {
            command: exec.command,
            args: exec.args,
            cwd: exec.cwd,
            env: exec.env,
            stdin: exec.stdin,
            timeout_ms,
        }),
    };
    Ok((request, expect))
}

/// Redacts before truncating so a cut can never expose a partial secret.
fn sanitize(failure: AssertionFailure, redactor: &Redactor) -> AssertionFailure {
    let clean = |text: &str| {
        let scrubbed = redactor.scrub(text);
        match scrubbed.char_indices().nth(MAX_DIAGNOSTIC_CHARS) {
            Some((cut, _)) => format!("{}... (truncated)", &scrubbed[..cut]),
            None => scrubbed,
        }
    };
    AssertionFailure::new(
        clean(&failure.check),
        clean(&failure.expected),
        clean(&failure.observed),
    )
}
