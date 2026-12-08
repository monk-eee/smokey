//! Profile resolution and fail-closed secret redaction (ADR-0006).

use std::collections::BTreeMap;
use std::fmt;

use serde_json::Value;

use super::schema::{RetryPolicy, Suite};
use crate::driver::LifecycleConfig;
use crate::error::SmokeyError;

/// Placeholder written wherever a registered secret would have appeared.
pub const REDACTED: &str = "***";

/// Per-step timeout applied when neither the profile nor suite defaults set one.
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;

/// Parses a secret reference (`env:VAR_NAME`) and returns the environment variable name.
pub fn parse_secret_ref(spec: &str) -> Result<&str, String> {
    let var = spec
        .strip_prefix("env:")
        .ok_or_else(|| format!("secret reference '{spec}' must use the form env:VAR_NAME"))?;
    let mut chars = var.chars();
    let valid = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if valid {
        Ok(var)
    } else {
        Err(format!("invalid environment variable name in '{spec}'"))
    }
}

/// Source of secret values, so tests can inject lookups without mutating process env.
pub trait SecretSource {
    fn lookup(&self, var: &str) -> Option<String>;
}

impl<F: Fn(&str) -> Option<String>> SecretSource for F {
    fn lookup(&self, var: &str) -> Option<String> {
        self(var)
    }
}

/// Reads secrets from the process environment.
#[derive(Debug, Clone, Copy, Default)]
pub struct EnvSecretSource;

impl SecretSource for EnvSecretSource {
    fn lookup(&self, var: &str) -> Option<String> {
        std::env::var(var).ok()
    }
}

/// Resolved secret values whose `Debug` output never reveals the values.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SecretValues(BTreeMap<String, String>);

impl SecretValues {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.0.insert(name.into(), value.into());
    }

    pub fn values(&self) -> impl Iterator<Item = &str> {
        self.0.values().map(String::as_str)
    }
}

impl fmt::Debug for SecretValues {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.0.keys().map(|name| (name, REDACTED)))
            .finish()
    }
}

/// A profile merged over suite defaults with secrets resolved.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedProfile {
    pub name: String,
    pub vars: BTreeMap<String, Value>,
    pub secrets: SecretValues,
    pub timeout_ms: u64,
    pub retries: RetryPolicy,
    pub headers: BTreeMap<String, String>,
    pub lifecycle: Option<LifecycleConfig>,
    /// Named base URLs: `defaults.endpoints` < profile `endpoints` < [`Self::with_endpoints`].
    pub endpoints: BTreeMap<String, String>,
    pub fixtures: BTreeMap<String, Value>,
    /// Whether suite `setup`/`teardown` run for this profile.
    pub run_setup: bool,
}

impl ResolvedProfile {
    /// Builds a redactor registering every resolved secret.
    pub fn redactor(&self) -> Redactor {
        Redactor::new(self.secrets.values())
    }

    /// Overlays runtime-discovered endpoints (e.g. from FSTOP), replacing same-named entries.
    #[must_use]
    pub fn with_endpoints(mut self, extra: &BTreeMap<String, String>) -> Self {
        self.endpoints
            .extend(extra.iter().map(|(name, url)| (name.clone(), url.clone())));
        self
    }
}

/// Resolves profile `name` over suite defaults, failing closed on any missing or empty secret.
pub fn resolve_profile(
    suite: &Suite,
    name: &str,
    source: &dyn SecretSource,
) -> Result<ResolvedProfile, SmokeyError> {
    let profile = suite
        .profiles
        .get(name)
        .ok_or_else(|| SmokeyError::MissingProfile(name.to_string()))?;
    let mut secrets = SecretValues::default();
    for (secret, spec) in &profile.secrets {
        let var = parse_secret_ref(spec).map_err(SmokeyError::Validation)?;
        let value = source
            .lookup(var)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| SmokeyError::MissingSecret {
                name: secret.clone(),
                source_spec: spec.clone(),
            })?;
        secrets.insert(secret.clone(), value);
    }
    let mut vars = suite.defaults.vars.clone();
    vars.extend(profile.vars.clone());
    let mut endpoints = suite.defaults.endpoints.clone();
    endpoints.extend(profile.endpoints.clone());
    Ok(ResolvedProfile {
        name: name.to_string(),
        vars,
        secrets,
        timeout_ms: profile
            .timeout_ms
            .or(suite.defaults.timeout_ms)
            .unwrap_or(DEFAULT_TIMEOUT_MS),
        retries: profile
            .retries
            .clone()
            .or_else(|| suite.defaults.retries.clone())
            .unwrap_or_default(),
        headers: suite.defaults.headers.clone(),
        lifecycle: profile
            .lifecycle
            .clone()
            .or_else(|| profile.fstop.clone().map(Into::into)),
        endpoints,
        fixtures: profile.fixtures.clone(),
        run_setup: profile.run_setup.unwrap_or(true),
    })
}

/// Scrubs every registered secret (and its JSON/XML-escaped forms) from rendered output.
#[derive(Clone, Default)]
pub struct Redactor {
    needles: Vec<String>,
}

impl fmt::Debug for Redactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Redactor")
            .field("needles", &self.needles.len())
            .finish()
    }
}

impl Redactor {
    pub fn new<S: AsRef<str>>(secrets: impl IntoIterator<Item = S>) -> Self {
        let mut redactor = Self::default();
        for secret in secrets {
            redactor.register(secret.as_ref());
        }
        redactor
    }

    /// Registers a sensitive value. Empty values are ignored.
    pub fn register(&mut self, secret: &str) {
        if secret.is_empty() {
            return;
        }
        let json_escaped = serde_json::to_string(secret)
            .ok()
            .and_then(|quoted| Some(quoted.get(1..quoted.len().checked_sub(1)?)?.to_string()));
        let variants = [
            Some(secret.to_string()),
            json_escaped,
            Some(xml_escape(secret)),
        ];
        for variant in variants.into_iter().flatten() {
            if !self.needles.contains(&variant) {
                self.needles.push(variant);
            }
        }
        // Longest first so overlapping secrets are fully masked.
        self.needles
            .sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    }

    pub fn is_empty(&self) -> bool {
        self.needles.is_empty()
    }

    pub fn scrub(&self, text: &str) -> String {
        let mut out = text.to_string();
        for needle in &self.needles {
            if out.contains(needle.as_str()) {
                out = out.replace(needle.as_str(), REDACTED);
            }
        }
        out
    }

    /// Scrubs every string and object key in a JSON document in place.
    pub fn scrub_json(&self, value: &mut Value) {
        match value {
            Value::String(text) => *text = self.scrub(text),
            Value::Array(items) => items.iter_mut().for_each(|item| self.scrub_json(item)),
            Value::Object(map) => {
                let entries = std::mem::take(map);
                for (key, mut item) in entries {
                    self.scrub_json(&mut item);
                    map.insert(self.scrub(&key), item);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
}

/// XML 1.0 text/attribute escaping that drops characters XML cannot represent.
pub(crate) fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if c.is_control() || c == '\u{FFFE}' || c == '\u{FFFF}' => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scrubs_raw_json_and_xml_forms_longest_first() {
        let redactor = Redactor::new(["abc", "abcdef", "p\"<w>"]);
        assert_eq!(redactor.scrub("x abcdef y abc"), "x *** y ***");
        assert_eq!(redactor.scrub(r#"{"k":"p\"<w>"}"#), r#"{"k":"***"}"#);
        assert_eq!(redactor.scrub("p&quot;&lt;w&gt;"), "***");
        let mut doc = json!({"abc": ["abcdef", 1]});
        redactor.scrub_json(&mut doc);
        assert_eq!(doc, json!({"***": ["***", 1]}));
    }

    #[test]
    fn empty_secrets_are_ignored_and_debug_hides_values() {
        let redactor = Redactor::new([""]);
        assert!(redactor.is_empty());
        let mut secrets = SecretValues::default();
        secrets.insert("token", "hunter2");
        assert!(!format!("{secrets:?}").contains("hunter2"));
    }

    #[test]
    fn secret_refs_require_env_prefix() {
        assert_eq!(parse_secret_ref("env:API_KEY"), Ok("API_KEY"));
        assert!(parse_secret_ref("API_KEY").is_err());
        assert!(parse_secret_ref("env:1BAD").is_err());
        assert!(parse_secret_ref("env:").is_err());
    }
}
