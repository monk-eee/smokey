use serde_json::{Value, json};
use smokey::core::{
    CiMode, LintReport, LintSeverity, lint_suite, parse_suite, render_lint_ci, render_lint_console,
    render_lint_json,
};

fn lint(body: &str) -> LintReport {
    let yaml = format!("apiVersion: smokey.dev/v1\nkind: Suite\nname: sample\n{body}");
    lint_suite(&parse_suite(&yaml).expect("valid suite"))
}

#[test]
fn findings_identify_the_rule_declaration_and_remedy_in_stable_order() {
    let yaml = r#"
profiles:
  a:
    vars: { api_key: sample-credential }
    fixtures: { orphan: 1 }
    endpoints: { unused: 'https://unused.invalid' }
  b: {}
widgets:
  unused:
    http: { endpoint: unused, path: '/{{ fixture.orphan }}' }
scenarios:
  - id: write
    steps:
      - id: create
        http: { method: POST, endpoint: api, path: /items }
        retries: { attempts: 2 }
        extract: { item: 'json:$.id' }
      - id: wait
        http: { endpoint: api, path: /items }
        poll: { interval_ms: 10, timeout_ms: 19 }
  - id: alpha
    http: { endpoint: api, path: /items }
    expect: { status: 200 }
  - id: beta
    http: { endpoint: api, path: /items }
    expect: { json_paths_present: ['$.id'], max_latency_ms: 500 }
  - id: remote
    kind: proof
    mcp:
      method: tools/list
      transport: { type: streamable-http, endpoint: 'https://remote.invalid/mcp' }
"#;
    let report = lint(yaml);
    let expected = [
        ("SMK001", "scenario:alpha/step:alpha", "json_paths_present"),
        ("SMK002", "profiles.a.vars.api_key", "env:API_CREDENTIAL"),
        ("SMK003", "scenario:remote/step:remote", "endpoint: api"),
        (
            "SMK004",
            "scenario:write/step:create.extract.item",
            "Remove `item`",
        ),
        (
            "SMK005",
            "profiles.a.endpoints.unused",
            "Remove this declaration",
        ),
        (
            "SMK005",
            "profiles.a.fixtures.orphan",
            "Remove this declaration",
        ),
        ("SMK005", "widgets.unused", "Remove this declaration"),
        ("SMK006", "scenario:alpha/step:alpha", "use: probe"),
        ("SMK007", "scenario:write", "finally:"),
        ("SMK008", "scenario:write/step:wait", "timeout_ms: 2000"),
        (
            "SMK009",
            "scenario:write/step:create",
            "on_status: [502, 503, 504]",
        ),
        (
            "SMK010",
            "scenario:alpha/step:alpha",
            "max_latency_ms: 2000",
        ),
    ];
    assert_eq!(report.findings.len(), expected.len(), "{report:#?}");
    for (f, (code, location, fix)) in report.findings.iter().zip(expected) {
        assert_eq!((f.code, f.location.as_str()), (code, location));
        assert!(f.suggestion.contains(fix), "{f:?}");
        let info = matches!(code, "SMK005" | "SMK006" | "SMK007" | "SMK010");
        assert_eq!(f.severity == LintSeverity::Info, info);
    }
    let text = render_lint_json(&report).unwrap();
    assert_eq!(text, render_lint_json(&lint(yaml)).unwrap());
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["schema"], "smokey.lint.v1");
    assert_eq!(value["suite"], "sample");
    let first = &report.findings[0];
    assert_eq!(
        value["findings"][0],
        json!({
            "code": "SMK001", "severity": "warning", "location": "scenario:alpha/step:alpha",
            "message": first.message, "suggestion": first.suggestion
        })
    );
    let console = render_lint_console(&report);
    assert!(console.contains("[SMK001] warning (scenario:alpha/step:alpha)"));
    assert!(console.contains(&format!("suggestion: {}", first.suggestion)));
}

#[test]
fn clean_suite_uses_widget_parameters_lifecycle_inputs_and_scoped_outputs() {
    let report = lint(
        r#"
defaults:
  vars: { author: writer }
profiles:
  a:
    secrets: { key: 'env:SAMPLE_UNSET' }
    endpoints: { api: 'https://a.invalid' }
    fixtures: { sample: 1 }
    setup:
      - { id: seed, use: read, with: { service: api } }
  b:
    secrets: { key: 'env:OTHER_UNSET' }
    endpoints: { api: 'https://b.invalid' }
    fixtures: { sample: 2 }
widgets:
  read:
    params: { service: null }
    http:
      endpoint: '{{ service }}'
      path: '/items/{{ fixture.sample }}'
      headers: { X-Api-Key: '{{ secrets.key }}' }
    expect: { status: 200, json_paths_present: ['$.id'], max_latency_ms: 2000 }
setup:
  - { id: seed, use: read, with: { service: api } }
teardown:
  - { id: clear, use: read, with: { service: api } }
scenarios:
  - id: head
    http: { method: HEAD, endpoint: api }
    expect: { status: 200, max_latency_ms: 2000 }
  - id: chain
    steps:
      - id: make
        http: { method: POST, endpoint: api, auth: { type: basic, username: user, password: '{{ secrets.key }}' } }
        retries: { attempts: 2, on_status: [503] }
        extract: { item: 'json:$.item' }
      - id: watch
        http: { endpoint: api, path: '/items/{{ steps.make.item.id }}' }
        poll: { interval_ms: 10, timeout_ms: 20 }
        extract: { key: 'json:$.id' }
    finally:
      id: cleanup
      http: { method: DELETE, endpoint: api, path: '/items/{{steps.watch.key}}' }
      expect: { status: 204 }
  - id: cached
    kind: scenario
    http: { url: '{{ endpoints.api }}/cached' }
    expect: { status: 304 }
  - id: poll
    use: read
    with: { service: api }
    poll: { interval_ms: 1, timeout_ms: 2 }
"#,
    );
    assert!(report.findings.is_empty(), "{report:#?}");
    assert_eq!(render_lint_console(&report), "No lint findings.");
    assert!(render_lint_ci(&report, "suite.yaml", CiMode::Github).is_empty());
}

#[test]
fn credential_values_do_not_reach_any_renderer() {
    let report = lint(
        r#"
defaults:
  vars: { authToken: sample-sensitive-value }
  headers: { authorization: 'Bearer sample-sensitive-value' }
profiles: { a: {}, b: {} }
scenarios:
  - id: keys
    steps:
      - id: bearer
        http:
          url: 'https://example.invalid/?access=sample-sensitive-value'
          auth: { type: bearer, token: sample-sensitive-value }
      - id: basic
        http:
          endpoint: api
          auth: { type: basic, username: user, password: sample-sensitive-value }
          headers: { x-api-key: sample-sensitive-value }
"#,
    );
    assert_eq!(
        report
            .findings
            .iter()
            .filter(|f| f.code == "SMK002")
            .count(),
        5
    );
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.code == "SMK003" && f.location == "scenario:keys/step:bearer")
    );
    let path = "a;%],:\n\r\u{2028}.yaml";
    let ado = render_lint_ci(&report, path, CiMode::Ado);
    let github = render_lint_ci(&report, path, CiMode::Github);
    assert!(
        ado.starts_with(
            "##vso[task.logissue type=warning;sourcepath=a%3B%AZP25%5D,:%0A%0D�.yaml;]"
        )
    );
    assert!(github.starts_with("::warning file=a;%25]%2C%3A%0A%0D�.yaml::"));
    for text in [
        render_lint_console(&report),
        render_lint_json(&report).unwrap(),
        ado,
        github,
    ] {
        assert!(!text.contains("sample-sensitive-value"));
    }
}

#[test]
fn earlier_or_other_scenario_reads_do_not_consume_an_extractor() {
    let report = lint(
        r#"
scenarios:
  - id: first
    steps:
      - id: before
        exec: { command: echo, args: ['{{ steps.capture.value }}'] }
      - id: capture
        exec: { command: echo }
        extract: { value: stdout }
  - id: other
    exec: { command: echo, args: ['{{ steps.capture.value }}'] }
    expect: { max_latency_ms: 50 }
"#,
    );
    assert_eq!(report.findings.len(), 1);
    assert_eq!(
        report.findings[0].location,
        "scenario:first/step:capture.extract.value"
    );
}
