# Smokey

<p align="center">
  <img src="assets/smokey_logo.jpg" alt="Smokey mascot" width="360">
</p>

[![CI](https://github.com/monk-eee/smokey/actions/workflows/rust.yml/badge.svg?branch=main&event=push)](https://github.com/monk-eee/smokey/actions/workflows/rust.yml)
[![Release](https://github.com/monk-eee/smokey/actions/workflows/release.yml/badge.svg?event=push)](https://github.com/monk-eee/smokey/actions/workflows/release.yml)
[![Release version](https://img.shields.io/github/v/release/monk-eee/smokey?label=release)](https://github.com/monk-eee/smokey/releases)
[![GHCR](https://img.shields.io/badge/ghcr.io-monk--eee%2Fsmokey-blue?logo=docker&logoColor=white)](https://github.com/monk-eee/smokey/pkgs/container/smokey)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](LICENSE-MIT)

**The environment orchestrator owns the stack; Smokey owns the verification.** Smokey is a standalone, single-binary Rust testing tool for **smoke tests**, **multi-step scenario tests**, and **verifiable proof receipts** across one or more endpoints. Write one declarative YAML suite and run it on your laptop, in Docker/Compose or ephemeral stacks, and in CI (GitHub Actions and Azure Pipelines) against `local`, `staging`, and `production`, with no separate CI scripts to maintain.

[Install & CI](#install-and-ci-v011) | [CI integrations](docs/integrations.md) | [Specification](docs/specs/smokey.md) | [Architecture decisions](docs/adr.d/README.md) | [Onboarding](ONBOARDING.md) | [Contributing](CONTRIBUTING.md)

## What Smokey verifies

- **Smoke tests:** simple operational checks. Does the service start, does health respond, does a representative call work?
- **Scenario tests:** multi-step behavioral flows across one or more services, for example `submit order -> bounded poll until processed -> retrieve artifact -> validate contents -> verify state transitions`.
- **Proofs:** every run can write a deterministic, secret-redacted Proof Receipt (`--proof <path>`, `smokey.proof.v1`). It records the suite SHA-256, profile, target endpoint names and origins, Smokey version, timestamps, per-step outcomes, assertion checks, post-redaction body digests, poll/retry attempts, and the overall verdict, for use as CI or release evidence.

## Design invariants

- **Black-box verification.** Smokey verifies what a running system does, not how its internal implementation works. Suites check observable behavior: wire contracts, state transitions visible through endpoints, latency, and failure recovery. They never inspect service databases, code internals, or an orchestrator's private state.
- **One scenario model.** There is exactly one canonical `smokey.dev/v1` YAML syntax, implemented by [`src/core/schema.rs`](src/core/schema.rs), with no aliases or alternative spellings. CI parses every example and every documented suite, including the one below, through the same parser, so docs and examples can't drift from the schema.

## Why Smokey

- **Tests are YAML, not copy-pasted curl scripts.** Exercise HTTP endpoints, MCP servers (Streamable HTTP and stdio), and CLI commands with built-in assertions on status, JSON fields, headers, latency, and exit codes.
- **Multiple endpoints are first-class.** Each profile names its endpoints (`api`, `catalog`, `orders`, `mcp`, ...), and steps target them with `endpoint:` + `path:`, so cross-service scenarios run unchanged in every environment. `smokey check` fails if any profile is missing an endpoint, fixture, or required variable that the suite uses.
- **DRY, but YAML is not a programming language.** Reuse flat widgets, expand matrices, and chain steps by extracting values. There are no `if`/`else` branches, no general-purpose loops, and no scripting. Async work uses a bounded `poll:`, and transient failures use an explicit `retries:` policy.
- **Isolated, deterministic, and explainable.** Scenarios share no state, `--shuffle` exposes hidden ordering dependencies, timeouts are explicit, and every failure reports `check`/`expected`/`observed` with secrets redacted.
- **Discoverable and targetable.** `smokey list --suite smokey/suite.yaml --json` describes every expanded scenario offline. `smokey run --scenario <id>` or `--tag <tag>` runs exactly the selected scenarios, and a selection that matches nothing fails.
- **Lints weak suites before they run.** `smokey lint <suite> [--json] [--deny-warnings]` flags status-only checks, hardcoded credentials, and unused declarations offline, without reading secrets; `--deny-warnings` exits `1` on any warning so CI can enforce it.
- **Works with any environment orchestrator, or none.** An optional lifecycle hook can call your orchestrator's CLI to bring a stack up, discover its endpoints, run the suite, and tear it down. Smokey can also run inside an orchestrator as a container that emits a `{"passed":[...]}` summary.
- **CI-native in GitHub Actions and Azure Pipelines.** Smokey emits JUnit XML, Azure Pipelines `##vso[task.logissue]` errors, GitHub Actions annotations, and proof receipts, and redacts secrets in every one of them.

## Example suite

Two smoke checks share one widget. A chained scenario submits an order, polls within a bounded budget until it's processed, then verifies the result through an MCP server. Locally, a [`lifecycle:` profile hook](docs/specs/smokey.md#62-lifecycle-profile-block) discovers the `orders` and `mcp` endpoints; in `staging` the profile names them.

```yaml
apiVersion: smokey.dev/v1
kind: Suite
name: orders-smoke

defaults:
  headers: { Authorization: "Bearer {{ secrets.api_token }}" }

profiles:
  local:                        # orders and mcp endpoints discovered from the orchestrator
    secrets: { api_token: "env:SMOKEY_LOCAL_TOKEN" }
    fixtures: { sku: demo-001 }
    lifecycle:
      command: stackctl
      up: [up, --json]
      down: [down]
      teardown: true
  staging:
    endpoints:
      orders: https://orders.staging.example.com
      mcp: https://mcp.staging.example.com
    secrets: { api_token: "env:SMOKEY_STAGING_TOKEN" }
    fixtures: { sku: canary-001 }
    timeout_ms: 15000

widgets:
  health-check:
    params: { target: null }
    http: { endpoint: "{{ target }}", path: /health/ready }
    expect: { status: 200, max_latency_ms: 1000 }

scenarios:
  - id: orders-health
    tags: [smoke, probe]
    use: health-check
    with: { target: orders }

  - id: mcp-health
    tags: [smoke, probe]
    use: health-check
    with: { target: mcp }

  - id: order-then-search
    description: Submitted order becomes searchable through MCP
    tags: [scenario]
    steps:
      - id: submit
        http:
          method: POST
          endpoint: orders
          path: /orders
          json: { sku: "{{ fixture.sku }}", quantity: 1 }
        retries: { attempts: 3, backoff_ms: 200 }
        expect: { status: 202 }
        extract: { order_id: "json:$.id" }
      - id: wait-processed
        http:
          endpoint: orders
          path: /orders/{{ steps.submit.order_id }}
        poll: { interval_ms: 500, timeout_ms: 30000 }
        expect:
          status: 200
          json_equals: { "$.state": processed }
      - id: verify-via-mcp
        mcp:
          endpoint: mcp
          path: /mcp
          method: tools/call
          tool: search_orders
          params: { order_id: "{{ steps.submit.order_id }}" }
        expect:
          jsonrpc: result
          json_contains: { "$.result.content": "{{ steps.submit.order_id }}" }
```

Run it with `smokey run smokey/suite.yaml --profile staging --junit results.xml --proof proof.json`, or scaffold a new starter suite in any repository with `smokey init`.

## Install and CI (`v0.1.1`)

Versioned packages are published from tagged releases (currently [`v0.1.1`](https://github.com/monk-eee/smokey/releases/tag/v0.1.1)). No `latest` container tag is published; pin a version.

| Channel | Artifact or entry point | Platforms & verification |
| --- | --- | --- |
| **Container image (GHCR)** | [`ghcr.io/monk-eee/smokey:0.1.1`](https://github.com/monk-eee/smokey/pkgs/container/smokey) | Multi-arch (`linux/amd64`, `linux/arm64`) distroless, non-root Azure Linux 3.0 image with BuildKit SBOM, provenance, and signed GitHub build provenance |
| **Standalone release archives** | [GitHub Releases (`v0.1.1`)](https://github.com/monk-eee/smokey/releases/tag/v0.1.1) | 6 native targets: Linux (`x86_64`, `aarch64` `unknown-linux-gnu`), macOS (`x86_64`, `aarch64` `apple-darwin`), Windows (`x86_64`, `aarch64` `pc-windows-msvc`), plus `smokey.rb` Homebrew formula, `SHA256SUMS`, Cargo SPDX 2.3 SBOM (`smokey-0.1.1-cargo.spdx.json`), and signed build provenance |
| **`cargo-binstall`** | `cargo binstall --git https://github.com/monk-eee/smokey smokey` | Installs the matching release archive via `[package.metadata.binstall]` in [Cargo.toml](Cargo.toml) without compiling from source |
| **GitHub Actions** | `uses: monk-eee/smokey@v0.1.1` ([action.yml](action.yml)) | Downloads the pinned release, enforces `SHA256SUMS`, adds `smokey` to `PATH`, and optionally runs a suite with JUnit output (Linux, macOS, Windows) |
| **Azure Pipelines** | [templates/ado/smokey.yml](templates/ado/smokey.yml) | Steps template that installs the verified release, runs a suite with `--ci ado`, and publishes JUnit results |

Copy-paste recipes for each channel are in [CI integrations](docs/integrations.md).

### Verify a published package

```sh
# Verify the multi-arch GHCR container image provenance
gh attestation verify oci://ghcr.io/monk-eee/smokey:0.1.1 --repo monk-eee/smokey

# Download, checksum, and verify a release archive
gh release download v0.1.1 --repo monk-eee/smokey \
  --pattern 'smokey-0.1.1-x86_64-unknown-linux-gnu.tar.gz' --pattern SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify smokey-0.1.1-x86_64-unknown-linux-gnu.tar.gz --repo monk-eee/smokey
```

On macOS, use `shasum -a 256 --check --ignore-missing SHA256SUMS`.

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
| [src/core/](src/core) | YAML suite schema, include/widget/matrix expansion, profiles with named endpoints, secret redaction, isolated chained scenario runner with bounded `poll:` / `retries:`, assertion engine, list/proof/JUnit/CI reporters |
| [src/drivers/http.rs](src/drivers/http.rs) | HTTP protocol driver |
| [src/drivers/mcp.rs](src/drivers/mcp.rs) | MCP JSON-RPC 2.0 driver (Streamable HTTP + SSE + stdio) |
| [src/drivers/exec.rs](src/drivers/exec.rs) | CLI command execution driver |
| [src/drivers/](src/drivers) | Optional environment lifecycle driver (external orchestrator CLI bring-up, endpoint discovery, teardown) |
| [src/main.rs](src/main.rs) | CLI entry point (`check`, `list`, `lint`, `run`, `init`, `doctor`) and driver/reporter wiring |

## CI and release pipelines

| Workflow | Trigger | What it verifies |
| --- | --- | --- |
| [Rust CI](.github/workflows/rust.yml) | PRs, pushes to `main`, release gate | Docs & ADR index audit, module-boundary & line-cap audit, Python tooling tests, `cargo fmt`, `cargo clippy -D warnings`, full tests on Linux/macOS/Windows, LLVM coverage, and `cargo-deny` |
| [PR Hygiene](.github/workflows/pr-hygiene.yml) | PR open/edit/reopen/sync | Rejects unticked `- [ ]` checklist items in PR descriptions |
| [Release](.github/workflows/release.yml) | `v*` tags, manual `workflow_dispatch` preview | Runs full Rust CI gate, validates curated changelog notes, builds 6 native archives with `SHA256SUMS` and Cargo SPDX SBOM, and builds the multi-arch distroless Azure Linux 3.0 OCI image |

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
