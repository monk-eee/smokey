//! Suite orchestration: profile-gated setup, isolated (optionally selected by id/tag and
//! deterministically shuffled) scenarios with `finally` cleanup, and best-effort teardown.
//!
//! Setup provisions environment state only: its extracted values never reach scenarios.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::assert::AssertionFailure;
use super::expand::{ExpandedScenario, ExpandedSuite, ResolvedStep, Scope, StepOutputs};
use super::include::IncludedFile;
use super::redact::Redactor;
use super::report::{Outcome, ScenarioReport, StepReport, SuiteReport};
use super::step::{millis, run_step, url_target};
use crate::driver::StepDriver;
use crate::error::SmokeyError;

/// Id of the synthetic step reported on scenarios blocked by a failed suite `setup`.
pub const SETUP_BLOCKED_STEP: &str = "(setup)";

/// Run-time selection, ordering, and provenance options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOptions {
    /// Run only scenarios whose expanded `id` or `base_id` is listed (all when empty).
    pub scenarios: Vec<String>,
    /// Run only scenarios carrying at least one of these tags (all when empty).
    pub tags: Vec<String>,
    /// Deterministically permutes execution order; reports keep declared order.
    pub shuffle_seed: Option<u64>,
    /// SHA-256 of the suite source, recorded in proof receipts.
    pub suite_sha256: Option<String>,
    /// Per-file digests of resolved `include:` fragments, recorded in proof receipts.
    pub included_files: Vec<IncludedFile>,
    pub smokey_version: String,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            scenarios: Vec::new(),
            tags: Vec::new(),
            shuffle_seed: None,
            suite_sha256: None,
            included_files: Vec::new(),
            smokey_version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

/// Runs every expanded scenario in declared order with default [`RunOptions`].
pub async fn run_suite(
    suite: &ExpandedSuite,
    driver: &dyn StepDriver,
    redactor: &Redactor,
) -> SuiteReport {
    let order: Vec<usize> = (0..suite.scenarios.len()).collect();
    execute(suite, &order, driver, redactor, &RunOptions::default()).await
}

/// Runs the suite under `options`, failing if a selector or tag filter matches no scenario.
pub async fn run_suite_with(
    suite: &ExpandedSuite,
    driver: &dyn StepDriver,
    redactor: &Redactor,
    options: &RunOptions,
) -> Result<SuiteReport, SmokeyError> {
    let order = plan(suite, options)?;
    Ok(execute(suite, &order, driver, redactor, options).await)
}

/// Selects scenario indices by `--scenario` and `--tag` and applies the optional shuffle.
///
/// Every scenario selector must match at least one expanded scenario, and the combined
/// selection must be non-empty, so a typo can never green-pass a run.
pub fn plan(suite: &ExpandedSuite, options: &RunOptions) -> Result<Vec<usize>, SmokeyError> {
    let selected = |scenario: &ExpandedScenario| {
        options.scenarios.is_empty()
            || options
                .scenarios
                .iter()
                .any(|wanted| *wanted == scenario.id || *wanted == scenario.base_id)
    };
    let unmatched: Vec<&str> = options
        .scenarios
        .iter()
        .filter(|wanted| {
            !suite
                .scenarios
                .iter()
                .any(|scenario| **wanted == scenario.id || **wanted == scenario.base_id)
        })
        .map(String::as_str)
        .collect();
    if !unmatched.is_empty() {
        let available: Vec<&str> = suite.scenarios.iter().map(|s| s.id.as_str()).collect();
        return Err(SmokeyError::Validation(format!(
            "no scenarios match selector(s) {unmatched:?} (available: {available:?})"
        )));
    }
    let tagged = |scenario: &ExpandedScenario| {
        options.tags.is_empty() || scenario.tags.iter().any(|tag| options.tags.contains(tag))
    };
    let mut order: Vec<usize> = suite
        .scenarios
        .iter()
        .enumerate()
        .filter(|(_, scenario)| selected(scenario) && tagged(scenario))
        .map(|(index, _)| index)
        .collect();
    if order.is_empty() {
        let available: BTreeSet<&str> = suite
            .scenarios
            .iter()
            .flat_map(|scenario| scenario.tags.iter().map(String::as_str))
            .collect();
        return Err(SmokeyError::Validation(format!(
            "no scenarios match tag(s) {:?} with selector(s) {:?} (available tags: {available:?})",
            options.tags, options.scenarios
        )));
    }
    if let Some(seed) = options.shuffle_seed {
        shuffle(&mut order, seed);
    }
    Ok(order)
}

/// Fisher-Yates shuffle driven by SplitMix64, so a seed reproduces the same order everywhere.
fn shuffle<T>(items: &mut [T], seed: u64) {
    let mut state = seed;
    for upper in (1..items.len()).rev() {
        let bound = u64::try_from(upper).unwrap_or(u64::MAX).saturating_add(1);
        let pick = usize::try_from(splitmix64(&mut state) % bound).unwrap_or(upper);
        items.swap(upper, pick);
    }
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

async fn execute(
    suite: &ExpandedSuite,
    order: &[usize],
    driver: &dyn StepDriver,
    redactor: &Redactor,
    options: &RunOptions,
) -> SuiteReport {
    let started = Instant::now();
    let started_at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, millis);
    let ctx = Context {
        suite,
        driver,
        redactor,
    };
    let no_matrix = BTreeMap::new();
    let (setup, _) = ctx.chain(&suite.setup, &no_matrix, false).await;
    let blocked_by = setup
        .iter()
        .find(|step| step.outcome != Outcome::Passed)
        .map(|step| step.id.clone());
    let mut scenarios = Vec::with_capacity(order.len());
    for &index in order {
        let Some(scenario) = suite.scenarios.get(index) else {
            continue;
        };
        let report = match &blocked_by {
            Some(step) => blocked(scenario, step),
            None => ctx.scenario(scenario).await,
        };
        scenarios.push((index, report));
    }
    let execution_order = scenarios
        .iter()
        .map(|(_, report)| report.id.clone())
        .collect();
    scenarios.sort_by_key(|(index, _)| *index);
    let (teardown, _) = ctx.chain(&suite.teardown, &no_matrix, true).await;
    SuiteReport {
        suite: suite.name.clone(),
        profile: suite.profile.clone(),
        duration_ms: millis(started.elapsed()),
        scenarios: scenarios.into_iter().map(|(_, report)| report).collect(),
        smokey_version: options.smokey_version.clone(),
        suite_sha256: options.suite_sha256.clone(),
        included_files: options.included_files.clone(),
        started_at_ms,
        endpoints: suite
            .endpoints
            .iter()
            .map(|(name, url)| (name.clone(), url_target(url, false)))
            .collect(),
        shuffle_seed: options.shuffle_seed,
        execution_order,
        setup,
        teardown,
    }
}

/// Reports a scenario that never ran because suite setup failed.
fn blocked(scenario: &ExpandedScenario, setup_step: &str) -> ScenarioReport {
    let mut marker = StepReport::new(SETUP_BLOCKED_STEP, Outcome::Failed);
    marker.failures.push(AssertionFailure::new(
        "setup",
        "suite setup to pass",
        format!("setup step '{setup_step}' failed"),
    ));
    let skipped = scenario
        .steps
        .iter()
        .map(|step| StepReport::new(step.id.clone(), Outcome::Skipped));
    ScenarioReport {
        id: scenario.id.clone(),
        tags: scenario.tags.clone(),
        matrix: scenario.matrix.clone(),
        outcome: Outcome::Failed,
        duration_ms: 0,
        steps: std::iter::once(marker).chain(skipped).collect(),
    }
}

struct Context<'a> {
    suite: &'a ExpandedSuite,
    driver: &'a dyn StepDriver,
    redactor: &'a Redactor,
}

impl Context<'_> {
    /// Runs a scenario with fresh step outputs so extractions never leak across scenarios.
    async fn scenario(&self, scenario: &ExpandedScenario) -> ScenarioReport {
        let started = Instant::now();
        let (mut steps, outputs) = self.chain(&scenario.steps, &scenario.matrix, false).await;
        let failed = steps.iter().any(|step| step.outcome != Outcome::Passed);
        if let Some(cleanup) = &scenario.finally {
            let (mut report, _) = self.step(cleanup, &scenario.matrix, &outputs).await;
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
            duration_ms: millis(started.elapsed()),
            steps,
        }
    }

    /// Runs steps in order; after a failure the rest are skipped unless `best_effort`.
    async fn chain(
        &self,
        steps: &[ResolvedStep],
        matrix: &BTreeMap<String, Value>,
        best_effort: bool,
    ) -> (Vec<StepReport>, StepOutputs) {
        let mut outputs = StepOutputs::new();
        let mut reports = Vec::with_capacity(steps.len());
        let mut failed = false;
        for step in steps {
            if failed && !best_effort {
                reports.push(StepReport::new(step.id.clone(), Outcome::Skipped));
                continue;
            }
            let (report, values) = self.step(step, matrix, &outputs).await;
            failed |= report.outcome != Outcome::Passed;
            if let Some(values) = values {
                outputs.insert(step.id.clone(), values);
            }
            reports.push(report);
        }
        (reports, outputs)
    }

    async fn step(
        &self,
        step: &ResolvedStep,
        matrix: &BTreeMap<String, Value>,
        outputs: &StepOutputs,
    ) -> (StepReport, Option<BTreeMap<String, Value>>) {
        let scope = Scope {
            vars: &self.suite.vars,
            secrets: &self.suite.secrets,
            matrix,
            steps: outputs,
            endpoints: &self.suite.endpoints,
            fixtures: &self.suite.fixtures,
        };
        run_step(step, &scope, self.driver, self.redactor).await
    }
}

#[cfg(test)]
mod tests {
    use super::{shuffle, splitmix64};

    #[test]
    fn splitmix64_matches_reference_and_shuffle_is_a_stable_permutation() {
        // Reference outputs for seed 0 (Vigna's splitmix64.c / Java SplittableRandom).
        let mut state = 0;
        assert_eq!(splitmix64(&mut state), 0xe220_a839_7b1d_cdaf);
        assert_eq!(splitmix64(&mut state), 0x6e78_9e6a_a1b9_65f4);
        let shuffled = |seed| {
            let mut items: Vec<u32> = (0..16).collect();
            shuffle(&mut items, seed);
            items
        };
        assert_eq!(shuffled(42), shuffled(42));
        assert_ne!(shuffled(42), shuffled(43));
        let mut sorted = shuffled(42);
        sorted.sort_unstable();
        assert_eq!(sorted, (0..16).collect::<Vec<_>>());
    }
}
