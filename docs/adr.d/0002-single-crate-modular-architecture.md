# ADR-0002: Build a single modular Rust crate with strict internal boundaries

- **Status:** Accepted

## Context

Smokey combines deterministic YAML schema/expansion/assertion/reporting logic with four concise protocol and lifecycle drivers (HTTP, MCP, CLI exec, and an optional external environment lifecycle hook) behind one CLI executable. Splitting small 150–400 line drivers into separate Cargo crates on Day 1 creates lockstep manifest churn, slower cold builds, and unnecessary crate boilerplate without delivering real reuse or compilation-isolation benefits.

## Decision and scope

Start Smokey as a **single Rust crate** (`smokey`, Edition 2024, `unsafe_code = "forbid"`) organized into strict internal modules with downward dependencies:

- `src/error.rs` & `src/driver.rs`: shared error enum (`SmokeyError`) and trait boundaries (`StepDriver` and the environment lifecycle trait).
- `src/core/`: pure, socket-free YAML schema, widget/matrix expansion, profile/secret redaction, chained-step engine, assertion evaluator, and reporters. Must not import `src/drivers/`.
- `src/drivers/`: independent HTTP, MCP, exec, and environment lifecycle driver modules implementing `StepDriver` or the lifecycle trait. Driver modules must not import each other.
- `src/lib.rs` & `src/main.rs`: public library exports and CLI binary wiring (`check`, `run`, `doctor`).

Extract a separate library crate only when an external Rust consumer actually needs to depend on it directly.

## Alternatives and consequences

A six-crate workspace upfront would multiply `Cargo.toml` maintenance and release-version lockstep rules before any crate warrants independent publication. Module boundaries enforced by `scripts/audit-structure.py` deliver the same architectural discipline and zero-overlap parallel worker ownership with far less ceremony.

## Verification criteria

- `python scripts/audit-structure.py` passes in CI, verifying `unsafe_code = "forbid"`, zero `src/core/` imports of `drivers`, zero cross-driver imports among `src/drivers/*.rs`, and source file length caps.
- `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test --all-features` pass on Linux, macOS, and Windows.
