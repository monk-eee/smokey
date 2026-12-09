# Working on Smokey

> **Smokey should contain the minimum amount of code necessary to express deterministic, DRY smoke and scenario testing cleanly.**
>
> Reuse implementations when semantics are shared. Keep protocol drivers isolated from core schema/evaluation logic. Never leak secrets into logs, reports, or CI annotations. Every assertion and driver behavior must be testable offline.

Start with the [specification](docs/specs/smokey.md) and [ADR index](docs/adr.d/README.md). Smokey is a single modular Rust crate ([ADR-0002](docs/adr.d/0002-single-crate-modular-architecture.md)): core schema, expansion, assertions, redaction, and reporters in [src/core/](src/core), protocol/lifecycle drivers in [src/drivers/](src/drivers), shared traits/errors in [src/driver.rs](src/driver.rs) and [src/error.rs](src/error.rs), and the CLI/library entry points in [src/main.rs](src/main.rs) and [src/lib.rs](src/lib.rs). Treat behavior marked `Proposed` in an ADR as a target, never as an implemented feature or passing test.

## Shipped CLI (`v0.1.1`)

`v0.1.1` is the active release line ([install and verify](docs/integrations.md#install-and-verify), [CI recipes](docs/integrations.md)). Its CLI surface is a public contract; change it only with an ADR or a spec update and an end-to-end test.

| Command | Contract |
| --- | --- |
| `smokey init [dir] [--mcp] [--force]` | Scaffold a starter `smokey/suite.yaml` (optionally with an MCP check); never overwrites existing files without `--force`. |
| `smokey check <suite> [--profile P]` | Parse and validate the suite and every profile offline; execute nothing. |
| `smokey list <suite> [--profile P] [--json]` | Describe every expanded scenario offline (`smokey.list.v1`). |
| `smokey lint <suite> [--json] [--ci MODE] [--deny-warnings]` | Flag weak assertions, hardcoded credentials, and unused declarations offline without reading secrets (`smokey.lint.v1`). |
| `smokey run <suite> --profile P [...]` | Execute scenarios with `--tag`/`--scenario` selection, `--shuffle`/`--seed`, `--junit`, `--proof` (`smokey.proof.v1`), `--ci auto\|none\|ado\|github`, and optional lifecycle bring-up/teardown. Exits `0` on pass, `1` on any failure, `2` on usage, validation, or environment errors. |
| `smokey doctor` | Check local runtime readiness. |

## Before writing

- Search the workspace for existing types, traits, parsers, and error models before adding new ones. Extend the existing boundary rather than creating a parallel one.
- Check the [ADR index](docs/adr.d/README.md) before introducing a new architectural decision or changing a cross-crate contract. Link relevant ADRs in the pull request. See [Contributing](CONTRIBUTING.md) for review expectations.

## Reuse and dependency direction

- **Dependencies point down.** Driver modules in `src/drivers/` (HTTP, MCP, exec, and the environment lifecycle driver) depend only on `crate::driver`, `crate::error`, and `crate::core` — never on each other. `src/core/` never imports `crate::drivers`. `src/main.rs` wires CLI arguments, profiles, drivers, and reporters together.
- **Keep core pure and deterministic.** YAML parsing, widget/template expansion, matrix cartesian expansion, variable interpolation, secret redaction, extraction, assertion evaluation, and report rendering live in `src/core/` and must be testable without sockets, Docker, or subprocesses.
- **One concept, one implementation.** Share variable interpolation, redaction, JSONPath/field extraction, and structured error mapping in `src/core/`. Do not duplicate parsing or assertion logic inside individual protocol drivers.
- **Avoid thin pass-through wrappers.** Call shared domain types directly instead of wrapping them in redundant adapter structs.

## Types, secrets, and errors

- Parse and validate YAML suites once into typed structures (`Suite`, `Profile`, `Widget`, `Scenario`, `Step`, `Assertion`, `Extractor`). Reject unknown fields (`deny_unknown_fields`) where schema strictness protects against silent typos.
- **Secrets never appear in output.** Any value sourced from `secrets:` or flagged sensitive must pass through the shared redactor before reaching console output, JSON receipts, JUnit XML, ADO `##vso` log commands, or GitHub annotations.
- Preserve structured library errors (`thiserror` / typed error enums) inside workspace crates. Use `anyhow` only at CLI binary boundaries if needed. Never match on error-message strings in tests or production logic.

## Rust safety and dependencies

- No `unwrap()`, `expect()`, `panic!()`, `todo!()`, or `unimplemented!()` on normal execution paths (tests may use them).
- Keep source files cohesive and concise: CI enforces a 1,000-line soft watch / 2,000-line hard ceiling (with `scripts/audit-structure.py` checking module boundaries, `unsafe_code = "forbid"`, and file length caps). Split by responsibility rather than letting god-files accumulate.
- `Cargo.toml` sets `[lints.rust] unsafe_code = "forbid"`.
- Keep tooling platform-agnostic. Never check in PowerShell scripts (`.ps1`); use stdlib-only Python (PEP 723) or POSIX `sh` for repository scripts.
- Do not add private dependencies, real credentials, internal tenant URLs, or proprietary datasets.

## Tests

| What changes | Required evidence |
| --- | --- |
| Bug | Write a regression test first; verify it fails before the fix and passes after. |
| Core schema / widget / matrix / redaction / reporter | Deterministic unit tests in `src/core/` covering valid inputs, edge cases, redaction guarantees, and clear validation errors. |
| HTTP driver | Integration tests against an ephemeral local loopback HTTP server covering status, headers, JSON, timeouts, and error paths. |
| MCP driver | Integration tests against a local loopback mock MCP server (Streamable HTTP + SSE) and local stdio process covering `initialize`, session headers, `tools/list`, and `tools/call`. |
| Exec driver | Subprocess tests using portable commands covering exit codes, stdout/stderr capture, env passing, and timeouts. |
| Environment lifecycle adapter | Offline unit and fake-CLI tests covering external orchestrator bring-up, lifecycle envelope and endpoint-discovery parsing, readiness/teardown flow, and redacted error propagation. |
| CLI command or flag | End-to-end tests driving the compiled `smokey` binary and asserting exit code and structured output. |

### Permanent consistency and proof suites

These suites guard `v0.1.x` guarantees. Extend them when you change what they cover; never weaken, skip, or delete them to make a change pass.

| Suite | Guarantee |
| --- | --- |
| [tests/schema_consistency.rs](tests/schema_consistency.rs) | Every `examples/` suite, every `apiVersion: smokey.dev/v1` YAML block in `README.md` and `docs/specs/smokey.md`, and every built-in widget parses and validates through `parse_suite()` and `validate_all_profiles()`. |
| [tests/fault_detection.rs](tests/fault_detection.rs) | Six injected real-world defects are each caught by the real HTTP driver and runner, diagnosed, and recorded in a redacted `smokey.proof.v1` receipt. |
| [tests/suite_composition.rs](tests/suite_composition.rs) | Static `include:` composition and the built-in widget library behave as specified in ADR-0007. |
| [tests/suite_lint.rs](tests/suite_lint.rs) | `smokey lint` findings, severities, and console/JSON/CI renderings stay stable. |
| [tests/cli_e2e.rs](tests/cli_e2e.rs) | The compiled binary's commands, flags, exit codes, and structured output against a loopback service. |

## CI and completion

Run the pinned Cargo toolchain merge gate before declaring completion:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

## Audits and multi-agent work

Repository governance checks are configured in [.github/governor.json](.github/governor.json) and explained in [.github/governor.md](.github/governor.md). Run the offline audits locally when touching what they guard:

- `python scripts/audit-docs.py`: verifies relative Markdown links/anchors and ADR index/status consistency.
- `python scripts/audit-structure.py`: verifies ADR-0002 module boundaries, `unsafe_code = "forbid"`, and source file caps.
- `python scripts/audit-pr-hygiene.py <event-json-file>`: verifies zero unticked `- [ ]` boxes in PR descriptions.
- `python -m unittest discover -s scripts -p "test_*.py"`: runs unit tests for all audit scripts.

When multiple agents work in parallel worktrees, coordination (overlap, branch/worktree hygiene, CI health, doc/ADR housekeeping) is managed via the `multi-agent-governor` workflow. Stay strictly within your assigned crate/file scope and rebase onto `origin/main` before opening or updating a PR.
