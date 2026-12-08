//! Core YAML suite schema, widget/matrix expansion, chained execution,
//! assertions, secret redaction, reporters, and proof receipts (ADR-0003 & ADR-0006).
//!
//! Loading: [`load_suite_from_path`] resolves static `include:` fragments (ADR-0007).
//!
//! Discovery: [`parse_suite`] -> [`list_suite`] (offline, no secrets).
//!
//! Pipeline: [`parse_suite`] -> [`validate_all_profiles`] -> [`resolve_profile`]
//! (+ [`ResolvedProfile::with_endpoints`]) -> [`expand_suite`] -> [`run_suite_with`]
//! -> `report::render_*` / [`render_proof_json`].

pub mod assert;
pub mod builtins;
pub mod check;
pub mod expand;
pub mod expect;
pub mod hash;
pub mod include;
pub mod jsonpath;
mod lenient;
pub mod lint;
pub mod list;
pub mod proof;
pub mod redact;
pub mod report;
pub mod runner;
pub mod schema;
mod step;

pub use assert::{AssertionFailure, AssertionResult};
pub use builtins::{BUILTIN_WIDGET_PREFIX, builtin_widgets};
pub use check::validate_all_profiles;
pub use expand::{ExpandedScenario, ExpandedSuite, ResolvedStep, expand_suite};
pub use hash::{sha256, sha256_hex};
pub use include::{IncludedFile, LoadedSuite, load_suite_from_path};
pub use lint::{
    CiMode, LINT_SCHEMA, LintFinding, LintReport, LintSeverity, lint_suite, render_lint_ci,
    render_lint_console, render_lint_json,
};
pub use list::{LIST_SCHEMA, ListedScenario, ListedStep, SuiteList, list_suite};
pub use proof::{PROOF_SCHEMA, render_proof_json};
pub use redact::{EnvSecretSource, Redactor, ResolvedProfile, SecretSource, resolve_profile};
pub use report::{AttemptTrace, FailureContext, Outcome, ScenarioReport, StepReport, SuiteReport};
pub use runner::{RunOptions, run_suite, run_suite_with};
pub use schema::{
    SUITE_API_VERSION, ScenarioKind, Suite, SuiteHeader, parse_suite, parse_suite_header,
};
