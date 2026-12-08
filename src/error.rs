use thiserror::Error;

/// Structured errors shared across Smokey modules.
#[derive(Debug, Error)]
pub enum SmokeyError {
    #[error("failed to parse suite YAML: {0}")]
    Parse(String),

    #[error("suite validation error: {0}")]
    Validation(String),

    #[error("profile '{0}' not found in suite")]
    MissingProfile(String),

    #[error("required secret '{name}' could not be resolved from '{source_spec}'")]
    MissingSecret { name: String, source_spec: String },

    #[error("template or widget error: {0}")]
    Template(String),

    #[error("protocol driver '{driver}' failed: {message}")]
    Driver {
        driver: &'static str,
        message: String,
    },

    #[error("step '{step}' timed out after {timeout_ms} ms")]
    Timeout { step: String, timeout_ms: u64 },

    #[error("environment lifecycle error: {0}")]
    Lifecycle(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
