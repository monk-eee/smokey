# ADR-0003: Declarative YAML suites, DRY widgets, matrices, and chained scenarios

- **Status:** Proposed

## Context

Service smoke tests rot when every endpoint repeats boilerplate HTTP/MCP plumbing or duplicates tests per locale, query, or environment. Teams also need multi-step chained flows (for example: create/login/mint token -> query -> verify -> clean up) without dropping back into bash scripts.

## Decision and scope

Implement the `smokey.dev/v1` YAML suite loader, expander, chained execution engine, and assertion evaluator inside `src/core/`:

- Strict typed deserialization (`Suite`, `Profile`, `Widget`, `Scenario`, `Step`, `Assertion`, `Extractor`) rejecting unknown keys.
- Reusable `widgets:` instantiated via `use:` + `with:` with safe `{{ expr }}` interpolation (supporting `vars.*`, `secrets.*`, `matrix.*`, `steps.<id>.*`, and widget parameters) and cycle detection.
- Deterministic cartesian `matrix:` expansion producing stable, human-readable test IDs (`<scenario>[k1=v1,k2=v2]`).
- Sequential chained `steps:` with response extractors (`json:$.path`, `header:Name`, `regex:pattern`, `stdout`) and optional `finally:` cleanup steps.
- Composable assertions covering HTTP status, exit code, headers, content type, JSON path presence/equality/containment, body/stdout substring & regex, stderr checks, JSON-RPC outcome, and `max_latency_ms`.

## Alternatives and consequences

Embedding a scripting runtime (Lua/JS/Rhai) would increase attack surface, complicate determinism, and blur the line between declarative smoke specs and full test codebases. Pure YAML with widgets, matrices, and typed extractors covers 95% of smoke/scenario needs while keeping suites auditable and CI-safe.

## Verification criteria

- Unit tests in `smokey-core` verify valid and invalid YAML suites, widget parameter interpolation, cyclic widget rejection, deterministic matrix expansion, multi-step variable chaining via a mock `StepDriver`, and every assertion operator's pass and fail diagnostics.

## Tracks & Dependencies

| Track | Scope | Prerequisites | PR | Status |
| --- | --- | --- | --- | --- |
| Track A | `src/core/` YAML parser, widget/matrix expander, chain runner, extractors, assertions, reporters | None | TBD | Dispatched |
