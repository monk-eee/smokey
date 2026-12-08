# ADR-0003: Declarative YAML suites, DRY widgets, matrices, and chained scenarios

- **Status:** Proposed

## Context

Service smoke tests rot when every endpoint repeats boilerplate HTTP/MCP plumbing or duplicates tests per locale, query, or environment. Teams also need multi-step chained flows across several services (for example: submit an order -> wait for async processing -> retrieve -> verify via a second service -> clean up) without dropping back into bash scripts. Declarative test formats also tend to bloat into ad-hoc programming languages and accumulate alternative spellings, until the docs, examples, and parser each describe a slightly different language.

## Decision and scope

### Invariants

1. **Black-box verification.** *Smokey verifies what a running system does, not how its internal implementation works.* The model only expresses calls to running endpoints and CLIs, plus assertions on what they return: wire contracts, state transitions visible through endpoints, latency, and failure recovery. It has no constructs for reading databases, code internals, or an orchestrator's private state.
2. **Scenario model consistency above almost everything else.** `src/core/schema.rs` implements the one canonical `smokey.dev/v1` model. [Spec §3](../specs/smokey.md#3-suite-schema-smokeydevv1) documents it field for field, marking which fields are implemented and which are Proposed. The rules that keep it single:
   - There are no parallel syntax aliases.
   - Each protocol is a nested block (`http:`, `mcp:`, `exec:`); there is no flat `protocol:` key.
   - Request payloads use `json:` or `body:`.
   - Retries are spelled `retries:`.
   - Widgets are flat and declare `params:`.
   - `tests/schema_consistency.rs` parses every `examples/*.yaml` and every fenced `apiVersion: smokey.dev/v1` block in `README.md` and the spec through `parse_suite()` in CI ([spec §9.1](../specs/smokey.md#91-scenario-model-consistency-gate)).

### Implemented model (`src/core/`)

- Strict typed deserialization (`Suite`, `Defaults`, `Profile`, `RetryPolicy`, `Widget`, `Scenario`, `StepSpec`, `HttpSpec`, `McpSpec`, `ExecSpec`, `Expect`, `Extractor`) that rejects unknown keys.
- A step declares exactly one of `use` (+ `with`), `http`, `mcp`, or `exec`, plus optional `expect`, `extract`, `retries`, and `timeout_ms`. A scenario is either a `steps:` chain or one inline step, with an optional `finally:` cleanup step.
- `widgets:` declare `params:`, where a `null` default marks a parameter required. They are instantiated via `use:` + `with:`, with substitution-only `{{ ... }}` interpolation: bare widget params at expansion; `vars.*`, `secrets.*`, `matrix.*`, and `steps.<id>.*` at runtime.
- Deterministic cartesian `matrix:` expansion producing stable, human-readable test IDs (`<scenario>[k1=v1,k2=v2]`).
- Sequential chained `steps:` with response extractors (`json:$.path`, `header:Name`, `regex:pattern`, `stdout`).
- `retries: { attempts, backoff_ms }` with a fixed backoff and a default of one attempt, so nothing is retried unless the suite asks.
- Composable assertions covering HTTP status (code, list, or range), exit code, headers, content type, JSON path presence/equality/containment, body/stdout substring and regex, stderr checks, JSON-RPC outcome, and `max_latency_ms`.

### Proposed additions (Track F2), under exactly these names

- **Named endpoints** ([spec §3.2](../specs/smokey.md#32-named-endpoints)):
  - `Profile.endpoints: BTreeMap<String, String>`.
  - HTTP and Streamable HTTP MCP steps address an endpoint with `endpoint: <name>` + `path:`; `url:` is reserved for absolute external URLs.
  - `{{ endpoints.<name> }}` resolves a base URL inside other values.
  - MCP adopts the flat `transport: streamable-http | stdio` form.
  - A `lifecycle` profile receives endpoints from the orchestrator's discovered `data.endpoints` ([ADR-0005](0005-decoupled-environment-lifecycle-hooks.md)).
- **Bounded `poll:`** ([spec §3.3](../specs/smokey.md#33-bounded-poll-and-explicit-retries)): `poll: { interval_ms, timeout_ms }` re-issues a step until its standard `expect:` passes or the timeout elapses, recording every attempt. `poll:` is for async completion and `retries:` is for transient failures; a step may declare only one of them.
- **Typed `fixtures:` and `require_vars`** ([spec §3.1](../specs/smokey.md#31-suite-setup-fixtures-and-static-profile-parity)):
  - Each profile binds typed `fixtures:` (per-environment test data) referenced as `{{ fixture.<name> }}`.
  - The suite may declare `require_vars: [...]`.
- **Profile-gated suite `setup:` / `teardown:`:** suite-level step lists, in the same `StepSpec` shape, run once before and after `scenarios:` (teardown best-effort).
  - `Profile.run_setup` (default `true`) gates both.
  - Orchestrated local stacks seed during bring-up (`data.seeded`) and set `run_setup: false`; write-capable `staging` runs idempotent canary seeding; read-only `production` sets `run_setup: false`.
  - Setup does not export extracted values to scenarios, and scenario selection never skips setup or teardown.
- **Static profile parity in `smokey check`:** fails when any profile leaves a referenced named endpoint, fixture, `{{ vars.* }}` / `{{ secrets.* }}`, or `require_vars` entry unbound. It also fails when a step declares both `poll:` and `retries:` or an unbounded `poll:`.
- **Flat widgets:** a widget may not `use:` another widget (today's expander allows composition with cycle detection; F2 rejects nesting at parse time). Widget tiers and file layout are in [ADR-0007](0007-suite-composition-repo-layout-and-widget-tiers.md).
- **Isolation and determinism** ([spec §3.4](../specs/smokey.md#34-scenario-isolation-and-determinism)): every scenario and matrix case starts with a fresh `steps.*` namespace and MCP session. `--shuffle` (with a reproducible `--seed`) verifies order independence, and reports keep declared order.
- **Discovery and selection** ([spec §6.4](../specs/smokey.md#64-discovery-and-targeted-execution)):
  - The offline `smokey.list.v1` model (`required_endpoints`, `required_fixtures`, `scenarios[].{id, base_id, title, kind, tags, endpoints, steps}`) is built after widget and matrix expansion, with no network or secret access.
  - `--scenario` (exact expanded ID or `base_id`) and `--tag` select scenarios after matrix expansion (cases inherit tags).
  - A selection matching zero scenarios is a validation error with a non-zero exit.
- **Alias removal:** drop the serde `cleanup` alias for `finally` in `schema.rs`, leaving `finally:` as the only spelling.

### Non-goals (anti-bloat guardrail)

YAML is not a programming language ([spec §2.1](../specs/smokey.md#21-non-goals-anti-bloat-guardrail)). This ADR explicitly rules out:

- arbitrary `if` / `else` conditionals;
- general-purpose loops (only `matrix:` expansion, bounded `poll:`, and bounded `retries:`);
- custom scripting runtimes or expression DSLs;
- nested widget abstraction chains;
- universal workflow-engine scope (DAGs, parallel fan-out, scheduling);
- white-box checks.

Proposals that need any of these, or that add a second spelling for an existing concept, should be rejected or moved to the service's own test code or the environment orchestrator.

## Alternatives and consequences

Embedding a scripting runtime (Lua/JS/Rhai) would increase attack surface, complicate determinism, and blur the line between declarative smoke specs and full test codebases. Pure YAML with flat widgets, matrices, named endpoints, typed extractors, bounded `poll:`, and explicit `retries:` covers the large majority of smoke and scenario needs while keeping suites auditable and CI-safe. The consequence is that some complex flows deliberately cannot be expressed in Smokey, and every syntax change must update the schema, docs, and examples together.

## Verification criteria

- Unit tests in `src/core/` verify:
  - valid and invalid YAML suites, including rejection of unknown keys such as a flat `protocol:`;
  - widget parameter interpolation and required-parameter errors;
  - nested-widget rejection;
  - deterministic matrix expansion;
  - multi-step variable chaining via a mock `StepDriver`;
  - `retries:` attempt accounting and backoff;
  - every assertion operator's pass and fail diagnostics.
- Unit tests verify `endpoint:` + `path:` and `{{ endpoints.<name> }}` resolution against profile endpoints, and `{{ fixture.<name> }}` resolution.
- Unit tests verify that `poll:` passes on the first satisfying attempt, times out with the full attempt history, and cannot be combined with `retries:`.
- Unit tests verify that suite `setup:` runs once before scenarios and `teardown:` runs once after (including after a failure) when `run_setup` is true, and that both are skipped when `run_setup: false`.
- `smokey check` tests verify static failures for an unbound named endpoint, fixture, `require_vars` entry, `vars` / `secrets` reference, a `poll:` + `retries:` combination, and `lifecycle.clean` without `lifecycle.teardown`.
- Unit tests verify isolation (no cross-scenario `steps.*`) and that `--shuffle` with a fixed seed yields a reproducible order while reports keep declared order.
- Selection and listing tests verify:
  - `smokey.list.v1` output for a matrixed suite, produced with no network or secret access;
  - `--scenario` matching by expanded ID and by `base_id`;
  - tag inheritance;
  - a non-zero exit for a zero-match selection.
- `tests/schema_consistency.rs` parses every example and every documented `smokey.dev/v1` suite through `parse_suite()`.
- `tests/fault_detection.rs` ([spec §9](../specs/smokey.md#9-quality-bar-fault-detection-proof-suite)) proves that Smokey catches, diagnoses, and records a proof receipt for all six injected defects.

## Tracks & Dependencies

| Track | Scope | Prerequisites | PR | Status |
| --- | --- | --- | --- | --- |
| Track A | `src/core/` YAML parser, widget/matrix expander, chain runner with `retries:`, extractors, assertions, reporters | None | #7 | Merged |
| Track F0 | Spec, README, and ADR alignment: positioning, design invariants, environment lifecycle hooks, named endpoints, non-goals, discovery, proofs, suite composition, and fault-detection quality bar | None | #6 | In review |
| Track F2 | `src/core/`: `endpoints:` + `endpoint:` / `path:` + flat MCP transport, `poll:`, `fixtures:` / `require_vars`, suite `setup:` / `teardown:` + `run_setup`, static parity in `smokey check`, flat-widget enforcement, `include:` composition ([ADR-0007](0007-suite-composition-repo-layout-and-widget-tiers.md)), isolation + `--shuffle`, `smokey.list.v1` model, `--scenario` / `--tag` selection with zero-match failure, `smokey.proof.v1` receipts, `cleanup` alias removal, and migrating `examples/` to the canonical syntax | Track A, Track F0 | TBD | Planned |
| Track E | `src/main.rs` CLI wiring end to end (`list`, `run --scenario/--tag/--shuffle/--proof`, `--format summary`) + E2E tests + `tests/schema_consistency.rs` + `tests/fault_detection.rs` six-defect proof suite + ADR acceptance | Tracks A, B, C, D, F1, F2, F3 | TBD | Planned |
