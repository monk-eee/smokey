//! Core YAML suite schema, widget/matrix expansion, chained execution,
//! assertions, secret redaction, and reporters (ADR-0003 & ADR-0006).
//!
//! Pipeline: [`parse_suite`] -> [`resolve_profile`] -> [`expand_suite`] -> [`run_suite`]
//! -> `report::render_*`.

pub mod assert;
pub mod expand;
pub mod jsonpath;
pub mod redact;
pub mod report;
pub mod runner;
pub mod schema;

pub use assert::AssertionFailure;
pub use expand::{ExpandedScenario, ExpandedSuite, ResolvedStep, expand_suite};
pub use redact::{EnvSecretSource, Redactor, ResolvedProfile, SecretSource, resolve_profile};
pub use report::{Outcome, ScenarioReport, StepReport, SuiteReport};
pub use runner::run_suite;
pub use schema::{SUITE_API_VERSION, Suite, SuiteHeader, parse_suite, parse_suite_header};
