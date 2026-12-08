# ADR-0005: Decoupled environment lifecycle hooks

- **Status:** Accepted

## Context

Environment orchestrators (Docker Compose wrappers, ephemeral-stack tools, platform CLIs) bring multi-service stacks up and down, seed data, and know where each component listens. Smoke tests, scenario tests, and proofs must run both against such orchestrated local or ephemeral stacks and in post-deployment pipelines against `staging` and `production`, where no orchestrator is involved. Coupling Smokey to one orchestrator's internals, or teaching Smokey to manage containers itself, would break one of those workflows and duplicate the orchestrator's job. The governing split: **the environment orchestrator owns the stack; Smokey owns the verification.** Smokey is a standalone binary with no dependency on any particular orchestrator.

## Decision and scope

Keep Smokey and orchestrators **decoupled by contract** with two explicit integration paths.

### 1. Smokey -> orchestrator: optional external lifecycle hook

A lifecycle driver module in `src/drivers/` implements the lifecycle trait in `src/driver.rs`. It is activated by a profile's `lifecycle:` block ([spec §6.2](../specs/smokey.md#62-lifecycle-profile-block)).

- **Invocation:** it shells out only to the configured `command` with the configured `up`, `discover`, and `down` arguments, and parses structured JSON. It never reads an orchestrator's private state files or talks to Docker directly.
- **Lifecycle envelope** ([spec §6.1](../specs/smokey.md#61-lifecycle-envelope)): `up` prints `{"outcome":"succeeded","project":"demo-stack","data":{"project":"...","endpoints":{"api":"http://127.0.0.1:..."},"seeded":true},"error":null}`.
  - Bring-up succeeds only on a zero exit with `outcome == "succeeded" || outcome == "ok"`.
  - It uses `data.endpoints` directly when present and non-empty, and runs `discover` (with `{project}` substituted) only when `data.endpoints` is absent or empty.
  - It captures optional `data.seeded` (`Option<bool>`) for diagnostics and receipts.
  - Unknown envelope fields are ignored.
- **Redacted failure diagnostics:** on a non-zero exit or any other `outcome`, the driver extracts `error.message` from the envelope and passes it through the shared `Redactor` ([ADR-0006](0006-ci-native-reporting-and-redaction.md)) before reporting. Developers see why bring-up failed without breaking fail-closed redaction. An unparseable envelope reports the exit status only.
- **Multi-service endpoint mapping** ([spec §3.2](../specs/smokey.md#32-named-endpoints)): named `endpoints:` are first-class on every profile ([ADR-0003](0003-yaml-suites-widgets-matrices-and-chains.md)).
  - Under a `lifecycle` profile, discovered endpoints populate the named endpoints automatically, with each name resolving to the discovered component of the same name.
  - Where names differ, `lifecycle.endpoints: BTreeMap<String, String>` maps the Smokey endpoint name to the component name (for example `search: search-svc`).
  - Bring-up fails fast if **any** endpoint the suite requires is missing, so cross-service suites run identically against an orchestrated local stack, `staging`, and `production`.
- **Teardown:** `teardown: true` runs `down` on exit. Optional `clean: bool` (default `false`, requires `teardown: true`) adds `--clean` for full volume and state teardown.

### 2. Orchestrator -> Smokey: machine-readable runner summary

- `--format summary` emits exactly `{"passed":["case-1",...]}` in declared scenario order. Smokey exits zero only when every selected scenario passes. The pinned Smokey OCI image can therefore run as an orchestrator's verification job.
- **Selection alignment** ([spec §6.3](../specs/smokey.md#63-machine-readable-runner-summary), [§6.4](../specs/smokey.md#64-discovery-and-targeted-execution)): `--format summary` composes with `--scenario <id>` and `--tag <tag>` (for example a fast `--tag probe` subset). The `passed` list contains only the selected scenarios. A selection matching zero scenarios exits non-zero without emitting a `passed` document, so a mistyped tag cannot green-pass.
- Orchestrators can discover what a suite runs, and which endpoints and fixtures it needs, before bring-up via the offline `smokey list --suite <path> --json` (`smokey.list.v1`).
- The `--proof` `smokey.proof.v1` receipt ([spec §7.1](../specs/smokey.md#71-proof-receipts-smokeyproofv1)) can be retained as evidence alongside the summary.

Suites live in the service repository ([ADR-0007](0007-suite-composition-repo-layout-and-widget-tiers.md)) and are completely independent of any orchestrator when run with `--profile staging` or `--profile production`. Seeding stays with the environment: the orchestrator seeds orchestrated stacks, and profile-gated suite `setup:` seeds write-capable remote environments ([ADR-0003](0003-yaml-suites-widgets-matrices-and-chains.md)).

## Alternatives and consequences

Making an orchestrator the sole runner would block running the same YAML suite against live `staging` and `production` in CI. Making Smokey manage Docker Compose directly would duplicate the orchestrator's environment management, seeding, and image pinning. A configurable command-plus-envelope contract lets any orchestrator that can print the envelope plug in without Smokey naming it. The cost is that orchestrators without JSON output need a thin wrapper script.

## Verification criteria

- Offline fake-CLI tests for the lifecycle driver verify:
  - `succeeded` and `ok` outcomes are accepted;
  - `data.endpoints` is used without running `discover`;
  - `discover` runs with `{project}` substituted when `data.endpoints` is absent or empty;
  - `data.seeded` is captured as `Some(true)`, `Some(false)`, or `None`;
  - same-name and renamed (`lifecycle.endpoints`) components populate profile endpoints;
  - a missing required endpoint fails fast;
  - a non-zero exit or failed `outcome` surfaces `error.message` with registered secrets redacted;
  - `teardown` runs `down`, and `clean: true` adds `--clean`.
- `src/core/` reporter tests verify:
  - `--format summary` emits exact `{"passed":[...]}` JSON on success and a non-zero exit on failure;
  - only `--scenario` / `--tag`-selected scenarios are listed;
  - a zero-match selection exits non-zero.

## Tracks & Dependencies

| Track | Scope | Prerequisites | PR | Status |
| --- | --- | --- | --- | --- |
| Track D | Lifecycle driver in `src/drivers/` + fake-CLI tests + CI templates & examples | None | #5 | Merged |
| Track F0 | Spec, README, and ADR alignment: positioning, design invariants, environment lifecycle hooks, named endpoints, non-goals, discovery, proofs, suite composition, and fault-detection quality bar | None | #6 | In review |
| Track F1 | Lifecycle driver: envelope parsing, discovered endpoints populating named profile endpoints (renames), `clean`, `seeded`, redacted `error.message` | Track D, Track F0 | #8 | Merged |
| Track F3 | Generalize the lifecycle hook to the orchestrator-neutral `lifecycle:` profile block (`command`, `up`, `discover`, `down`, `endpoints`, `teardown`, `clean`) in `src/driver.rs` and `src/drivers/`, replacing orchestrator-specific config fields | Track F1, Track F0 | TBD | Planned |
| Track F2 | `src/core/`: named endpoints, `poll:`, `fixtures:` / `require_vars`, `setup:` / `teardown:`, static parity in `smokey check`, `smokey.list.v1`, `--scenario` / `--tag` selection with zero-match failure and `--format summary`, `smokey.proof.v1` receipts | Track A, Track F0 | TBD | Planned |
| Track E | `src/main.rs` CLI wiring end to end + E2E tests + `tests/schema_consistency.rs` + `tests/fault_detection.rs` six-defect proof suite + ADR acceptance | Tracks A, B, C, D, F1, F2, F3 | TBD | Planned |
