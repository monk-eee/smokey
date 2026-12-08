//! Offline scenario discovery (`smokey.list.v1`, FSTOP ADR-0025).
//!
//! Works from the parsed [`Suite`] alone: widgets and matrices are expanded, but no profile is
//! resolved, so there is no network, lifecycle, or secret access and no secret value can leak.

use serde::Serialize;

use super::check::References;
use super::expand::{case_id, flatten, matrix_cases, scenario_title};
use super::schema::{ScenarioKind, StepSpec, Suite};
use crate::error::SmokeyError;

/// Schema identifier embedded in every discovery document.
pub const LIST_SCHEMA: &str = "smokey.list.v1";

/// Everything a run would execute, without executing anything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SuiteList {
    pub schema: String,
    pub suite: String,
    pub profile: Option<String>,
    /// Endpoint names the selected profile must provide (sorted, deduplicated).
    pub required_endpoints: Vec<String>,
    /// Fixture names the selected profile must provide (sorted, deduplicated).
    pub required_fixtures: Vec<String>,
    pub scenarios: Vec<ListedScenario>,
}

/// One expanded scenario case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListedScenario {
    pub id: String,
    pub base_id: String,
    pub title: String,
    pub kind: ScenarioKind,
    pub tags: Vec<String>,
    pub endpoints: Vec<String>,
    pub steps: Vec<ListedStep>,
}

/// One step of a scenario (including its `finally` step).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListedStep {
    pub id: String,
    pub protocol: String,
    pub endpoint: Option<String>,
}

/// Describes every expanded scenario offline. `profile` only selects which `setup:` /
/// `teardown:` steps contribute to the required endpoints and fixtures.
pub fn list_suite(suite: &Suite, profile: Option<&str>) -> Result<SuiteList, SmokeyError> {
    let declared = profile
        .map(|name| {
            suite
                .profiles
                .get(name)
                .ok_or_else(|| SmokeyError::MissingProfile(name.to_string()))
        })
        .transpose()?;
    let mut required = References::default();
    let mut scenarios = Vec::new();
    for scenario in &suite.scenarios {
        let ctx =
            |err: SmokeyError| SmokeyError::Template(format!("scenario '{}': {err}", scenario.id));
        let mut refs = References::default();
        let mut steps = Vec::new();
        let mut polls = false;
        for (index, spec) in scenario.steps.iter().chain(&scenario.finally).enumerate() {
            let (step, step_refs, poll) = describe(suite, spec).map_err(ctx)?;
            polls |= poll && index < scenario.steps.len();
            refs.merge(&step_refs);
            steps.push(step);
        }
        required.merge(&refs);
        let kind = ScenarioKind::resolve(scenario.kind, scenario.steps.len(), polls);
        for matrix in matrix_cases(&scenario.matrix) {
            scenarios.push(ListedScenario {
                id: case_id(&scenario.id, &matrix),
                base_id: scenario.id.clone(),
                title: scenario_title(scenario).to_string(),
                kind,
                tags: scenario.tags.clone(),
                endpoints: refs.endpoints.iter().cloned().collect(),
                steps: steps.clone(),
            });
        }
    }
    if declared.is_none_or(|declared| declared.run_setup != Some(false)) {
        let setup = declared
            .and_then(|declared| declared.setup.as_deref())
            .unwrap_or(suite.setup.as_slice());
        for spec in setup.iter().chain(&suite.teardown) {
            required.merge(&describe(suite, spec)?.1);
        }
    }
    Ok(SuiteList {
        schema: LIST_SCHEMA.to_string(),
        suite: suite.name.clone(),
        profile: profile.map(str::to_string),
        required_endpoints: required.endpoints.into_iter().collect(),
        required_fixtures: required.fixtures.into_iter().collect(),
        scenarios,
    })
}

/// Inlines the step's widget and returns its listing, references, and whether it polls.
fn describe(suite: &Suite, spec: &StepSpec) -> Result<(ListedStep, References, bool), SmokeyError> {
    let flat = flatten(suite, spec.clone())?;
    let mut refs = References::default();
    refs.scan(&flat)?;
    let protocol = match (&flat.http, &flat.mcp) {
        (Some(_), _) => "http",
        (None, Some(_)) => "mcp",
        (None, None) => "exec",
    };
    let step = ListedStep {
        id: flat.id.clone().unwrap_or_default(),
        protocol: protocol.to_string(),
        endpoint: refs.endpoints.iter().next().cloned(),
    };
    Ok((step, refs, flat.poll.is_some()))
}
