//! Built-in widget library shipped inside the binary under the reserved `smokey-` prefix
//! (ADR-0007, tier 1). Built-ins use the same flat widget shape and fragment parser as
//! service-local widgets, so they can never drift from the canonical model.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use super::include::parse_fragment;
use super::schema::Widget;

/// Reserved widget-name prefix; local widgets cannot use or shadow it.
pub const BUILTIN_WIDGET_PREFIX: &str = "smokey-";

/// Canonical YAML for every built-in widget. Callers tighten checks with their own `expect:`.
pub const BUILTIN_WIDGETS_YAML: &str = r#"apiVersion: smokey.dev/v1
kind: SuiteFragment
widgets:
  smokey-http-health:
    description: GET a readiness path on a named endpoint and expect a fast 200.
    params: { endpoint: null, path: /health/ready }
    http: { method: GET, endpoint: "{{ endpoint }}", path: "{{ path }}" }
    expect: { status: 200, max_latency_ms: 1000 }
  smokey-http-json-get:
    description: GET a path on a named endpoint and expect a 200 JSON response.
    params: { endpoint: null, path: null }
    http: { method: GET, endpoint: "{{ endpoint }}", path: "{{ path }}" }
    expect: { status: 200, content_type: application/json }
  smokey-mcp-tools-list:
    description: Call MCP tools/list over Streamable HTTP and expect a tool list.
    params: { endpoint: null, path: /mcp }
    mcp: { endpoint: "{{ endpoint }}", path: "{{ path }}", method: tools/list }
    expect: { jsonrpc: result, json_paths_present: ["$.result.tools"] }
"#;

/// Every built-in widget by name (empty only if the embedded YAML were invalid, which the
/// unit tests rule out).
pub fn builtin_widgets() -> &'static BTreeMap<String, Widget> {
    static BUILTINS: OnceLock<BTreeMap<String, Widget>> = OnceLock::new();
    BUILTINS.get_or_init(|| {
        parse_fragment(BUILTIN_WIDGETS_YAML)
            .map(|fragment| fragment.widgets)
            .unwrap_or_default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_parses_and_every_name_is_reserved() {
        let names: Vec<&str> = builtin_widgets().keys().map(String::as_str).collect();
        assert_eq!(
            names,
            [
                "smokey-http-health",
                "smokey-http-json-get",
                "smokey-mcp-tools-list"
            ]
        );
        assert!(
            names
                .iter()
                .all(|name| name.starts_with(BUILTIN_WIDGET_PREFIX))
        );
    }
}
