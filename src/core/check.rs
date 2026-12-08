//! Static cross-profile drift check (`smokey check`): every profile must bind the fixtures,
//! named endpoints, secrets, and `require_vars` the suite references.

use std::cell::RefCell;
use std::collections::BTreeSet;

use super::expand::{Lookup, interpolate_value};
use super::schema::{Profile, StepSpec, Suite};
use crate::error::SmokeyError;

/// Names referenced by a set of steps, grouped by namespace.
#[derive(Debug, Clone, Default)]
pub(super) struct References {
    pub fixtures: BTreeSet<String>,
    pub endpoints: BTreeSet<String>,
    pub secrets: BTreeSet<String>,
}

impl References {
    pub fn merge(&mut self, other: &Self) {
        self.fixtures.extend(other.fixtures.iter().cloned());
        self.endpoints.extend(other.endpoints.iter().cloned());
        self.secrets.extend(other.secrets.iter().cloned());
    }

    /// Records named `endpoint:` fields and `{{ fixture.* }}` / `{{ endpoints.* }}` /
    /// `{{ secrets.* }}` placeholders anywhere in `spec`.
    pub fn scan(&mut self, spec: &StepSpec) -> Result<(), SmokeyError> {
        let named = spec
            .http
            .as_ref()
            .and_then(|http| http.endpoint.as_ref())
            .into_iter()
            .chain(spec.mcp.as_ref().and_then(|mcp| mcp.endpoint.as_ref()));
        for endpoint in named.filter(|name| !name.contains("{{")) {
            self.endpoints.insert(endpoint.clone());
        }
        let raw =
            serde_json::to_value(spec).map_err(|err| SmokeyError::Template(err.to_string()))?;
        let found = RefCell::new(Vec::new());
        interpolate_value(&raw, &|expr: &str| {
            found.borrow_mut().push(expr.to_string());
            Ok(Lookup::Keep)
        })?;
        for expr in found.into_inner() {
            let mut segments = expr.split('.');
            let (Some(namespace), Some(name)) = (segments.next(), segments.next()) else {
                continue;
            };
            let bucket = match namespace {
                "fixture" => &mut self.fixtures,
                "endpoints" => &mut self.endpoints,
                "secrets" => &mut self.secrets,
                _ => continue,
            };
            bucket.insert(name.to_string());
        }
        Ok(())
    }
}

/// Verifies every profile binds everything the suite references, listing all drift at once.
///
/// Runs full suite validation first, so invalid `poll:` bounds, `retries.attempts: 0`, and
/// `fstop.clean: true` without `fstop.teardown: true` are rejected here too.
///
/// Profiles with a lifecycle hook are exempt from endpoint checks (the hook discovers them), and
/// their `fstop.endpoint_var` counts as a bound variable. Setup/teardown references are only
/// checked for profiles that run them.
pub fn validate_all_profiles(suite: &Suite) -> Result<(), SmokeyError> {
    suite.validate()?;
    let mut shared = References::default();
    let scenario_steps = suite
        .scenarios
        .iter()
        .flat_map(|scenario| scenario.steps.iter().chain(&scenario.finally));
    let widget_steps = suite.widgets.values().map(|widget| &widget.body);
    for spec in scenario_steps.chain(widget_steps) {
        shared.scan(spec)?;
    }
    let mut problems = Vec::new();
    for (name, profile) in &suite.profiles {
        let mut refs = shared.clone();
        if profile.run_setup != Some(false) {
            let setup = profile.setup.as_deref().unwrap_or(suite.setup.as_slice());
            for spec in setup.iter().chain(&suite.teardown) {
                refs.scan(spec)?;
            }
        }
        let missing = profile_drift(suite, profile, &refs);
        if !missing.is_empty() {
            problems.push(format!(
                "profile '{name}' is missing {}",
                missing.join(", ")
            ));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(SmokeyError::Validation(format!(
            "profile drift: {}",
            problems.join("; ")
        )))
    }
}

fn profile_drift(suite: &Suite, profile: &Profile, refs: &References) -> Vec<String> {
    let absent = |wanted: &BTreeSet<String>, bound: &dyn Fn(&str) -> bool| -> Vec<String> {
        wanted.iter().filter(|name| !bound(name)).cloned().collect()
    };
    let fstop_var = profile
        .fstop
        .as_ref()
        .and_then(|fstop| fstop.endpoint_var.as_deref());
    let required: BTreeSet<String> = suite.require_vars.iter().cloned().collect();
    let mut checks = vec![
        (
            "fixture(s)",
            absent(&refs.fixtures, &|name| profile.fixtures.contains_key(name)),
        ),
        (
            "secret(s)",
            absent(&refs.secrets, &|name| profile.secrets.contains_key(name)),
        ),
        (
            "require_vars",
            absent(&required, &|name| {
                profile.vars.contains_key(name)
                    || suite.defaults.vars.contains_key(name)
                    || fstop_var == Some(name)
            }),
        ),
    ];
    if profile.lifecycle.is_none() && profile.fstop.is_none() {
        let endpoints = absent(&refs.endpoints, &|name| {
            profile.endpoints.contains_key(name) || suite.defaults.endpoints.contains_key(name)
        });
        checks.insert(1, ("endpoint(s)", endpoints));
    }
    checks
        .into_iter()
        .filter(|(_, names)| !names.is_empty())
        .map(|(kind, names)| format!("{kind} {names:?}"))
        .collect()
}
