//! Core YAML suite schema, widget/matrix expansion, chained execution,
//! assertions, secret redaction, reporters, and proof receipts (ADR-0003 & ADR-0006).
//!
//! Pipeline: [`parse_suite`] -> [`validate_all_profiles`] -> [`resolve_profile`]
//! (+ [`ResolvedProfile::with_endpoints`]) -> [`expand_suite`] -> [`run_suite_with`]
//! -> `report::render_*` / [`render_proof_json`].

pub mod assert;
pub mod check;
pub mod expand;
pub mod hash;
pub mod jsonpath;
mod lenient;
pub mod proof;
pub mod redact;
pub mod report;
pub mod runner;
pub mod schema;
mod step;

pub use assert::{AssertionFailure, AssertionResult};
pub use check::validate_all_profiles;
pub use expand::{ExpandedScenario, ExpandedSuite, ResolvedStep, expand_suite};
pub use hash::{sha256, sha256_hex};
pub use proof::{PROOF_SCHEMA, render_proof_json};
pub use redact::{EnvSecretSource, Redactor, ResolvedProfile, SecretSource, resolve_profile};
pub use report::{AttemptTrace, FailureContext, Outcome, ScenarioReport, StepReport, SuiteReport};
pub use runner::{RunOptions, run_suite, run_suite_with};
pub use schema::{SUITE_API_VERSION, Suite, SuiteHeader, parse_suite, parse_suite_header};
