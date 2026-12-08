# Smokey

<p align="center">
  <img src="assets/smokey_logo.jpg" alt="Smokey mascot" width="360">
</p>

[![CI](https://github.com/monk-eee/smokey/actions/workflows/rust.yml/badge.svg?branch=main&event=push)](https://github.com/monk-eee/smokey/actions/workflows/rust.yml)
[![Release](https://github.com/monk-eee/smokey/actions/workflows/release.yml/badge.svg?event=push)](https://github.com/monk-eee/smokey/actions/workflows/release.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](LICENSE-MIT)

**One YAML smoke-test suite for your laptop, FSTOP, and CI.** Smokey is a single-binary Rust smoke and scenario testing framework. Write one declarative suite using reusable templates (widgets), matrices, and chained steps — run it locally under FSTOP, in PR validation, and against PPE or production in Azure DevOps (ADO) pipelines without maintaining separate CI scripts.

[Specification](docs/specs/smokey.md) | [Architecture decisions](docs/adr.d/README.md) | [Onboarding](ONBOARDING.md) | [Contributing](CONTRIBUTING.md)

## Why Smokey

- **Tests are YAML, not copy-pasted curl scripts.** Exercise HTTP endpoints, MCP servers (Streamable HTTP and stdio), and CLI commands with built-in assertions on status, JSON fields, headers, latency, and exit codes.
- **DRY by design.** Define reusable component widgets/templates once (for example, `health-check`, `mcp-tool-call`, or `authenticated-get`), expand matrices (`locales x queries`), and chain multi-step scenarios by extracting variables from earlier responses.
- **Same suite everywhere.** Environment profiles hold only what varies — base URLs, timeouts, auth sources, and optional FSTOP hooks. No separate "CI version" of the tests.
- **Works cleanly with FSTOP.** Suites live in your service repository. Locally, Smokey can drive FSTOP (`fstop dev --up-only` -> bind loopback endpoints -> run suite -> optional `fstop down`). Inside FSTOP reviewed runs, Smokey can run as a `suite-job/v1` container emitting `{"passed":[...]}`.
- **CI-native in Azure DevOps and GitHub.** Emits JUnit XML test results, ADO `##vso[task.logissue]` error annotations, GitHub Actions annotations, and structured JSON receipts, with secret redaction enforced across all outputs.

## Example suite

```yaml
apiVersion: smokey.dev/v1
kind: Suite
name: learn-mcp-smoke

profiles:
  local:
    vars:
      base_url: http://127.0.0.1:8080
    timeout_ms: 5000
  fstop:
    fstop:
      pack: ./fstop
      component: mcp
      teardown: false
    timeout_ms: 10000
  ppe:
    vars:
      base_url: https://ppe.example.com
    secrets:
      api_token: env:SMOKEY_PPE_TOKEN
    timeout_ms: 15000

widgets:
  health-check:
    protocol: http
    method: GET
    path: "{{ path }}"
    expect:
      status: 200
      max_latency_ms: 1000

  mcp-tool:
    protocol: mcp
    transport: streamable-http
    endpoint: "{{ base_url }}/mcp"
    method: tools/call
    tool: "{{ tool }}"
    params: "{{ params }}"
    expect:
      jsonrpc: result

scenarios:
  - id: health
    use: health-check
    with:
      path: "{{ base_url }}/health/ready"

  - id: search-matrix
    matrix:
      locale: ["en-us", "ja-jp"]
      query: ["azure storage", "rust"]
    use: mcp-tool
    with:
      tool: search_docs
      params:
        locale: "{{ matrix.locale }}"
        query: "{{ matrix.query }}"
    expect:
      json_paths_present: ["result.content"]

  - id: auth-then-query
    steps:
      - id: mint-session
        protocol: http
        method: POST
        url: "{{ base_url }}/api/session"
        expect:
          status: 200
        extract:
          session_id: json:$.sessionId
      - id: fetch-profile
        protocol: http
        method: GET
        url: "{{ base_url }}/api/profile"
        headers:
          X-Session-Id: "{{ steps.mint-session.session_id }}"
        expect:
          status: 200
```

## Build from source

```sh
cargo fmt --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo run --locked -- --help
```

## Architecture & layout

Smokey ships as a single modular Rust crate (`smokey`, [ADR-0002](docs/adr.d/0002-single-crate-modular-architecture.md)) with strict internal module boundaries:

| Module | Responsibility |
| --- | --- |
| [src/core/](src/core) | YAML suite schema, widget/template expansion, matrix expansion, profile/secret redaction, chained scenario runner, assertion engine, reporters |
| [src/drivers/http.rs](src/drivers/http.rs) | HTTP protocol driver |
| [src/drivers/mcp.rs](src/drivers/mcp.rs) | MCP JSON-RPC 2.0 driver (Streamable HTTP + SSE + stdio) |
| [src/drivers/exec.rs](src/drivers/exec.rs) | CLI command execution driver |
| [src/drivers/fstop.rs](src/drivers/fstop.rs) | Optional FSTOP lifecycle driver (`fstop dev` / `env resources` / `down`) |
| [src/main.rs](src/main.rs) | CLI entry point (`check`, `run`, `doctor`) and driver/reporter wiring |

## CI and release pipelines

| Workflow | Trigger | What it verifies |
| --- | --- | --- |
| [Rust CI](.github/workflows/rust.yml) | PRs, pushes to `main`, release gate | Docs & ADR index audit, module-boundary & line-cap audit, Python tooling tests, `cargo fmt`, `cargo clippy -D warnings`, full tests on Linux/macOS/Windows, LLVM coverage, and `cargo-deny` |
| [PR Hygiene](.github/workflows/pr-hygiene.yml) | PR open/edit/reopen/sync | Rejects unticked `- [ ]` checklist items in PR descriptions |
| [Release](.github/workflows/release.yml) | `v*` tags, manual `workflow_dispatch` preview | Runs full Rust CI gate, validates curated changelog notes, builds 6 native archives with `SHA256SUMS` and Cargo SPDX SBOM, and builds the multi-arch distroless Azure Linux 3.0 OCI image |

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
