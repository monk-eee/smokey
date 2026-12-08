//! Core YAML suite schema, widget/matrix expansion, chained execution,
//! assertions, secret redaction, and reporters (Track A: ADR-0003 & ADR-0006).

use regex::Regex;
use serde::Deserialize;

use crate::error::SmokeyError;

/// Expected `apiVersion` for Smokey v1 YAML suites.
pub const SUITE_API_VERSION: &str = "smokey.dev/v1";

/// Minimal suite envelope validated before full Track A expansion lands.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuiteHeader {
    pub api_version: String,
    pub kind: String,
    pub name: String,
}

/// Parses and validates a suite's `apiVersion`, `kind`, and kebab-case `name`.
pub fn parse_suite_header(yaml: &str) -> Result<SuiteHeader, SmokeyError> {
    let header: SuiteHeader =
        serde_yaml_ng::from_str(yaml).map_err(|err| SmokeyError::Parse(err.to_string()))?;
    if header.api_version != SUITE_API_VERSION {
        return Err(SmokeyError::Validation(format!(
            "unsupported apiVersion '{}', expected '{SUITE_API_VERSION}'",
            header.api_version
        )));
    }
    if header.kind != "Suite" {
        return Err(SmokeyError::Validation(format!(
            "unsupported kind '{}', expected 'Suite'",
            header.kind
        )));
    }
    let name_re = Regex::new(r"^[a-z0-9]+(?:-[a-z0-9]+)*$")
        .map_err(|err| SmokeyError::Validation(err.to_string()))?;
    if !name_re.is_match(&header.name) {
        return Err(SmokeyError::Validation(format!(
            "suite name '{}' must be lowercase kebab-case",
            header.name
        )));
    }
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_suite_header() {
        let yaml = "apiVersion: smokey.dev/v1\nkind: Suite\nname: learn-mcp-smoke\n";
        let header = parse_suite_header(yaml).expect("valid header");
        assert_eq!(header.name, "learn-mcp-smoke");
    }

    #[test]
    fn rejects_invalid_suite_name() {
        let yaml = "apiVersion: smokey.dev/v1\nkind: Suite\nname: Bad_Name\n";
        assert!(matches!(
            parse_suite_header(yaml),
            Err(SmokeyError::Validation(_))
        ));
    }
}
