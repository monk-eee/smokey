# Contributing to Smokey

Start with the [onboarding guide](ONBOARDING.md) and [product and technical specification](docs/specs/smokey.md). Discuss material changes to the YAML schema, protocol drivers, environment lifecycle hooks, or CI outputs in a GitHub issue before implementing them. For security reports, use the [private reporting path](SECURITY.md). Participation is governed by the [Code of Conduct](CODE_OF_CONDUCT.md).

## Design and review

- Check the [ADR index](docs/adr.d/README.md) for existing rationale. If no record covers a new architectural decision, draft a focused proposal with falsifiable verification criteria and a **Tracks & Dependencies** table when delivered across multiple PRs.
- Open a focused pull request against `main`. Explain the problem, what changed, and how you verified it. Complete or explicitly mark `N/A — <reason>` on every PR checklist item; unticked `- [ ]` boxes fail [pr-hygiene.yml](.github/workflows/pr-hygiene.yml).
- Use `git commit --signoff` for contributions you can certify under the [Developer Certificate of Origin](https://developercertificate.org/). Submit only work you have the right to publish under `MIT OR Apache-2.0`.

## Build from source

```sh
cargo fmt --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo run --locked -- --help
```

## Architecture and layout

Smokey ships as a single modular Rust crate (`smokey`, [ADR-0002](docs/adr.d/0002-single-crate-modular-architecture.md)) with enforced downward module boundaries:

| Module | Responsibility |
| --- | --- |
| [src/core/](src/core) | YAML suite schema, include/widget/matrix expansion, profiles with named endpoints, secret redaction, isolated chained scenario runner with bounded `poll:` / `retries:`, assertion engine, list/proof/JUnit/CI reporters |
| [src/drivers/http.rs](src/drivers/http.rs) | HTTP protocol driver |
| [src/drivers/mcp.rs](src/drivers/mcp.rs) | MCP JSON-RPC 2.0 driver (Streamable HTTP + SSE + stdio) |
| [src/drivers/exec.rs](src/drivers/exec.rs) | CLI command execution driver |
| [src/drivers/lifecycle.rs](src/drivers/lifecycle.rs) | Optional environment lifecycle driver (external orchestrator CLI bring-up, endpoint discovery, teardown) |
| [src/main.rs](src/main.rs) | CLI entry point (`check`, `list`, `lint`, `run`, `init`, `doctor`) and driver/reporter wiring |

## CI and release pipelines

| Workflow | Trigger | What it verifies |
| --- | --- | --- |
| [Rust CI](.github/workflows/rust.yml) | PRs, pushes to `main`, release gate | Docs & ADR index audit, module-boundary & line-cap audit, Python tooling tests, `cargo fmt`, `cargo clippy -D warnings`, full tests on Linux/macOS/Windows, LLVM coverage, and `cargo-deny` |
| [PR Hygiene](.github/workflows/pr-hygiene.yml) | PR open/edit/reopen/sync | Rejects unticked `- [ ]` checklist items in PR descriptions |
| [Release](.github/workflows/release.yml) | `v*` tags, manual `workflow_dispatch` preview | Runs full Rust CI gate, validates curated changelog notes, builds 6 native archives with `smokey.rb`, `SHA256SUMS`, and Cargo SPDX SBOM, and publishes the multi-arch distroless Azure Linux 3.0 OCI image |

## Validation

Run the pinned Cargo merge checks and Python audit scripts before opening a PR:

```sh
python scripts/audit-docs.py
python scripts/audit-structure.py
python -m unittest discover -s scripts -p "test_*.py"
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
```

## Governor rules

Repository-specific governance rules live in [.github/governor.md](.github/governor.md) and [.github/governor.json](.github/governor.json). All repository scripts must be platform-agnostic (stdlib-only Python with PEP 723 headers or POSIX `sh` — no `.ps1` scripts checked in).
