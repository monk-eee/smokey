# ADR-0005: Decoupled two-way FSTOP integration

- **Status:** Proposed

## Context

FSTOP manages service packs (`fstop/pack.yaml`), local dev stacks (`fstop dev`), and reviewed receipts (`fstop pack run` / `suite-job/v1`). Smoke tests must run seamlessly both locally against FSTOP and in post-deployment ADO pipelines against PPE/production where FSTOP does not exist. Tightly coupling Smokey to FSTOP internals (or vice versa) would break one of those two workflows.

## Decision and scope

Keep Smokey and FSTOP **decoupled by contract** with two explicit integration paths:

1. **Smokey -> FSTOP (local inner-loop driver in `src/drivers/fstop.rs`):**
   - When a profile declares an `fstop:` block (or `--fstop` is passed), `drivers::fstop` invokes the `fstop` CLI (`fstop dev --up-only`), reads loopback endpoints via `fstop env resources <project> --json`, maps named component endpoints into Smokey profile variables (such as `base_url`), optionally waits on readiness, and runs `fstop down` if `teardown: true`.
   - `drivers::fstop` shells out only to the configured `fstop` binary path (default `fstop`, overridable for tests) and parses structured JSON; it never reaches into FSTOP's private state files or Docker directly.
2. **FSTOP -> Smokey (`suite-job/v1` compatibility):**
   - Smokey supports `--format fstop-suite`, outputting exact `{"passed":["case-1",...]}` JSON in declared scenario order and exiting zero only when every scenario passes, matching FSTOP's `suite-job/v1` contract.
   - Smokey's container image can therefore be pinned directly as a `suite-job` artifact inside an FSTOP pack when reviewed receipts are required.

Suites live in the service repository (for example `smokey/suite.yaml`), completely independent of FSTOP when run with `--profile ppe` or `--profile prod`.

## Alternatives and consequences

Making FSTOP the sole runner would block running the same YAML suite against live PPE/prod environments in ADO pipelines. Making Smokey manage Docker Compose directly would duplicate FSTOP's environment manager, telemetry hub, and image pinning. The two-way contract gives developers a one-command local loop while keeping both tools single-purpose.

## Verification criteria

- Offline unit and fake-CLI tests in `crates/smokey-fstop` verify `fstop dev --up-only` invocation, `fstop env resources --json` endpoint extraction, variable injection, failure propagation, and optional `fstop down` teardown.
- `smokey-core` reporter tests verify `--format fstop-suite` emits exact `{"passed":[...]}` JSON on success and non-zero exit behavior on failure.

## Tracks & Dependencies

| Track | Scope | Prerequisites | PR | Status |
| --- | --- | --- | --- | --- |
| Track D | `src/drivers/fstop.rs` lifecycle adapter + fake-CLI tests + CI templates & examples | None | TBD | Dispatched |
| Track E | `src/main.rs` CLI wiring integrating Tracks A, B, C, and D end to end | Tracks A, B, C, D | TBD | Planned |
