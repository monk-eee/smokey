//! Verifiable `smokey.proof.v1` receipts: canonical (sorted-key, compact), fully redacted JSON.
//!
//! The proof is a stable, versioned view over [`SuiteReport`] so the internal report model can
//! evolve without breaking receipt consumers.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use super::assert::{AssertionFailure, AssertionResult};
use super::include::IncludedFile;
use super::redact::Redactor;
use super::report::{
    AttemptTrace, FailureContext, Outcome, ScenarioReport, StepReport, SuiteReport,
};
use crate::error::SmokeyError;

/// Schema identifier embedded in every proof receipt.
pub const PROOF_SCHEMA: &str = "smokey.proof.v1";

#[derive(Serialize)]
struct Proof<'a> {
    schema: &'static str,
    smokey_version: &'a str,
    suite_name: &'a str,
    suite_sha256: Option<&'a str>,
    /// Omitted for single-file suites so their receipts are unchanged.
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    included_files: &'a [IncludedFile],
    profile: &'a str,
    endpoints: &'a BTreeMap<String, String>,
    started_at_ms: u64,
    duration_ms: u64,
    verdict: &'static str,
    shuffle_seed: Option<u64>,
    execution_order: &'a [String],
    summary: Summary,
    setup: Vec<ProofStep<'a>>,
    teardown: Vec<ProofStep<'a>>,
    scenarios: Vec<ProofScenario<'a>>,
}

#[derive(Serialize)]
struct Summary {
    total: usize,
    passed: usize,
    failed: usize,
}

#[derive(Serialize)]
struct ProofScenario<'a> {
    id: &'a str,
    tags: &'a [String],
    matrix: &'a BTreeMap<String, Value>,
    outcome: Outcome,
    duration_ms: u64,
    steps: Vec<ProofStep<'a>>,
}

#[derive(Serialize)]
struct ProofStep<'a> {
    id: &'a str,
    outcome: Outcome,
    cleanup: bool,
    request_summary: Option<&'a str>,
    status: Option<u16>,
    exit_code: Option<i32>,
    latency_ms: Option<u64>,
    duration_ms: u64,
    body_sha256: Option<&'a str>,
    attempts: Attempts<'a>,
    assertions: &'a [AssertionResult],
    failures: &'a [AssertionFailure],
    failure_context: Option<&'a FailureContext>,
}

#[derive(Serialize)]
struct Attempts<'a> {
    count: u32,
    trace: &'a [AttemptTrace],
}

impl<'a> From<&'a StepReport> for ProofStep<'a> {
    fn from(step: &'a StepReport) -> Self {
        Self {
            id: &step.id,
            outcome: step.outcome,
            cleanup: step.cleanup,
            request_summary: step.request.as_deref(),
            status: step.status,
            exit_code: step.exit_code,
            latency_ms: step.latency_ms,
            duration_ms: step.duration_ms,
            body_sha256: step.body_sha256.as_deref(),
            attempts: Attempts {
                count: step.attempts,
                trace: &step.trace,
            },
            assertions: &step.assertions,
            failures: &step.failures,
            failure_context: step.context.as_ref(),
        }
    }
}

impl<'a> From<&'a ScenarioReport> for ProofScenario<'a> {
    fn from(scenario: &'a ScenarioReport) -> Self {
        Self {
            id: &scenario.id,
            tags: &scenario.tags,
            matrix: &scenario.matrix,
            outcome: scenario.outcome,
            duration_ms: scenario.duration_ms,
            steps: scenario.steps.iter().map(ProofStep::from).collect(),
        }
    }
}

/// Renders a canonical `smokey.proof.v1` receipt with every registered secret scrubbed.
pub fn render_proof_json(report: &SuiteReport, redactor: &Redactor) -> Result<String, SmokeyError> {
    let total = report.scenarios.len();
    let failed = report.failed_count();
    let proof = Proof {
        schema: PROOF_SCHEMA,
        smokey_version: &report.smokey_version,
        suite_name: &report.suite,
        suite_sha256: report.suite_sha256.as_deref(),
        included_files: &report.included_files,
        profile: &report.profile,
        endpoints: &report.endpoints,
        started_at_ms: report.started_at_ms,
        duration_ms: report.duration_ms,
        verdict: if report.passed() { "passed" } else { "failed" },
        shuffle_seed: report.shuffle_seed,
        execution_order: &report.execution_order,
        summary: Summary {
            total,
            passed: total - failed,
            failed,
        },
        setup: report.setup.iter().map(ProofStep::from).collect(),
        teardown: report.teardown.iter().map(ProofStep::from).collect(),
        scenarios: report.scenarios.iter().map(ProofScenario::from).collect(),
    };
    let io = |err: serde_json::Error| SmokeyError::Io(err.into());
    // `serde_json::Map` is ordered by key, so the round trip through `Value` canonicalizes.
    let mut value = serde_json::to_value(&proof).map_err(io)?;
    redactor.scrub_json(&mut value);
    let text = serde_json::to_string(&value).map_err(io)?;
    Ok(redactor.scrub(&text))
}
