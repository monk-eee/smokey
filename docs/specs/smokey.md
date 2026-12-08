# Smokey product and technical specification

**Goal: one DRY, YAML-authored smoke and scenario test suite that verifies a service on your laptop under FSTOP and runs unchanged in Azure DevOps (ADO) and GitHub CI against local stacks, PPE, and production.**

The [ADR index](../adr.d/README.md) records the bounded architectural choices behind this specification.

## 1. Product definition

Smokey is an open-source, single-binary Rust testing framework for declarative smoke tests and multi-step scenario verification. It replaces scattered per-service `curl` scripts, ad-hoc health checks, and CI-only verification scripts that drift from local developer workflows.

Tests are authored in YAML as data, not per-repo boilerplate code. Smokey ships as one static-friendly native executable (`smokey`) and a multi-arch distroless Azure Linux 3.0 OCI image under `MIT OR Apache-2.0`.

## 2. Core design principles

1. **YAML as the source of truth.** Scenarios declare intent — protocol call, parameters, chained extractions, and assertions — without embedding imperative shell pipelines.
2. **DRY composition through widgets and matrices.** Common patterns (`health-check`, `mcp-tool-call`, `authenticated-get`) are defined once as reusable component widgets (`widgets:`) and instantiated across tests. Parameterized matrices (`matrix:`) expand one definition into a deterministic cartesian set of test cases.
3. **One suite, every environment.** Profiles (`profiles:`) isolate environment variance (base URLs, timeouts, auth secret bindings, retry policy, optional FSTOP hook). There is never a separate "CI copy" of the test suite.
4. **Chained scenarios.** Multi-step scenarios execute sequentially, extract typed values from earlier step responses (JSONPath, HTTP headers, regex, stdout), and feed those values into later steps.
5. **Decoupled two-way FSTOP integration.** Suites live in the service repository and work with or without FSTOP. Locally, Smokey can drive FSTOP (`fstop dev --up-only` -> `fstop env resources --json` -> run -> optional `fstop down`). Inside FSTOP reviewed runs, Smokey can execute as a `suite-job/v1` container emitting `{"passed":[...]}`.
6. **CI-native in Azure DevOps and GitHub.** First-class JUnit XML, ADO logging commands (`##vso[task.logissue]`), GitHub Actions annotations, JSON receipts, and reusable ADO pipeline templates.
7. **Fail-closed secret redaction.** Secrets enter through profile bindings (`env:VAR_NAME`) and are scrubbed from console logs, JUnit XML, CI annotations, and JSON receipts before output.

## 3. Suite schema (`smokey.dev/v1`)

A Smokey suite file (`*.yaml` / `*.yml`) contains:

- `apiVersion`: `"smokey.dev/v1"`
- `kind`: `"Suite"`
- `name`: logical suite identifier (kebab-case)
- `defaults`: optional shared timeout, retry, headers, or base variable defaults
- `profiles`: map of named environment profiles (`local`, `fstop`, `ppe`, `prod`, etc.)
  - `vars`: non-secret key/value variables (`base_url`, `tenant`, etc.)
  - `secrets`: secret references (`env:VAR_NAME`) resolved at runtime and registered for redaction
  - `timeout_ms`: default per-step timeout override
  - `retries`: optional retry count and backoff for transient readiness/network checks
  - `fstop`: optional FSTOP lifecycle block (`pack`, `scenario`, `slot`, `component`, `endpoint_var`, `teardown`)
- `widgets`: map of reusable parameterized test components (`use: <widget-name>`, `with: { ... }`)
  - Supports parameter interpolation (`{{ param }}`), default parameters, composable headers/expectations, and protocol selection (`http`, `mcp`, `exec`).
- `scenarios`: ordered list of test scenarios
  - Single-step scenario (direct protocol call or `use: <widget>`) or multi-step chained scenario (`steps: [...]`).
  - Optional `matrix: { key: [v1, v2], ... }` expanding one scenario into deterministic named cases (`<id>[k1=v1,k2=v2]`).
  - Optional `tags:` for CLI filtering (`--tag smoke`).
  - Optional `extract:` per step (`json:$.path`, `header:Header-Name`, `regex:pattern`, `stdout`) bound to `steps.<step_id>.<var>` for downstream steps.
  - Optional `cleanup:` / `finally:` step for best-effort teardown when a scenario creates synthetic state.

## 4. Protocols (v1)

### 4.1 HTTP (`smokey-http`)

- Methods: `GET`, `HEAD`, `POST`, `PUT`, `PATCH`, `DELETE`, `OPTIONS`.
- Request features: URL/path interpolation, query parameters, headers, JSON or raw text body, auth helpers (`bearer`, `basic`, custom header), TLS with native roots, configurable per-step timeout and follow-redirects control.
- Observed response: status code, normalized headers, raw body, parsed JSON (when `application/json` or JSON-parseable), elapsed latency in milliseconds.

### 4.2 MCP (`smokey-mcp`)

- Transports:
  - `streamable-http`: JSON-RPC 2.0 over HTTP POST (`application/json` and `text/event-stream` SSE first-response framing), automatic `initialize` + `notifications/initialized` handshake per scenario session, `Mcp-Session-Id` and `MCP-Protocol-Version` header propagation (aligned with FSTOP's `contracts/v1` `mcp-http` behavior).
  - `stdio`: spawn local MCP server command, exchange newline-delimited JSON-RPC 2.0 frames over stdin/stdout, terminate cleanly on completion or timeout.
- Operations: `initialize`, `ping`, `tools/list`, `tools/call`, `resources/list`, `resources/read`, `prompts/list`, `prompts/get`, or arbitrary JSON-RPC `method` + `params`.

### 4.3 CLI (`smokey-exec`)

- Runs an executable with explicit `command` + `args` (no implicit shell interpolation unless explicitly configured), optional `cwd`, `env`, `stdin`, and `timeout_ms`.
- Captures exit code, UTF-8 stdout, UTF-8 stderr, and elapsed latency.

## 5. Assertions

Every step supports composable assertions (`expect:`):

- `status` (exact code or list/range e.g. `200`, `[200, 204]`)
- `exit_code` (CLI exec)
- `headers` (case-insensitive header presence, exact match, or substring/regex)
- `content_type` (media-type prefix match)
- `json_paths_present` (list of JSON paths that must exist)
- `json_equals` (map of JSON path -> exact expected JSON value)
- `json_contains` (map of JSON path -> substring or array-element containment)
- `body_contains` / `body_matches` (substring or regex on raw body / stdout)
- `stderr_empty` / `stderr_contains` (CLI exec)
- `jsonrpc` (`result` or `error` for MCP)
- `max_latency_ms` (upper bound on observed step latency)

Every assertion failure records structured diagnostics: `check`, `expected`, `observed`, and redacted context.

## 6. FSTOP integration ([ADR-0005](../adr.d/0005-decoupled-fstop-integration.md))

Smokey and FSTOP are **decoupled by contract** and compose in both directions:

1. **Smokey driving FSTOP locally (`smokey run --profile fstop` or `--fstop`):**
   - Invokes `fstop dev --up-only` (or attaches to an already-running dev environment),
   - Reads loopback endpoints via `fstop env resources <project> --json`,
   - Maps component endpoints into profile variables (e.g. `base_url`),
   - Runs the YAML suite unchanged, and
   - Optionally runs `fstop down` on exit when `teardown: true` (or `--teardown`).
2. **FSTOP invoking Smokey (`suite-job/v1`):**
   - Runs the pinned Smokey OCI image inside a pack scenario with `FSTOP_INPUT_*` environment bindings and `--format fstop-suite`,
   - Emits `{"passed":[...]}` in deterministic scenario order and exits zero only when every case passes.
3. **Standalone (PPE, prod, localhost without FSTOP):**
   - Zero Docker or FSTOP dependency; runs directly with `--profile ppe` or `--profile prod`.

## 7. CI-native reporting & ADO templates ([ADR-0006](../adr.d/0006-ci-native-reporting-and-redaction.md))

- Output formats (composable — e.g. console + JUnit file + ADO log commands in one run):
  - `console` (human-readable pass/fail summary with timings)
  - `junit` (`--junit <path>` — standard JUnit XML for ADO `PublishTestResults@2` and GitHub test reporters)
  - `ado` (`--ci ado` or auto-detected via `TF_BUILD=True` — emits `##vso[task.logissue type=error;...]` on failures)
  - `github` (`--ci github` or auto-detected via `GITHUB_ACTIONS=true` — emits `::error::` annotations)
  - `json` (`--json <path>` or `--format json` — structured machine-readable receipt)
  - `fstop-suite` (`--format fstop-suite` — exact `{"passed":[...]}` contract for FSTOP `suite-job/v1`)
- Reusable CI entry points checked into the repository:
  - `templates/ado/smokey.yml` — reusable Azure Pipelines step template that downloads/verifies `smokey`, runs a suite with a selected profile, emits ADO errors, and publishes JUnit results via `PublishTestResults@2`.
  - `action.yml` — reusable GitHub Action for installing and running `smokey`.

## 8. System architecture

```text
src/main.rs (smokey CLI: check | run | doctor)
        |
   +----+----+------------------+------------------+
   |         |                  |                  |
drivers/  drivers/http.rs  drivers/mcp.rs     drivers/exec.rs
fstop.rs  (HTTP driver)    (MCP HTTP+stdio)   (CLI driver)
   |         |                  |                  |
   +----+----+------------------+------------------+
        |
   src/core/ + src/driver.rs + src/error.rs
   (YAML schema, widget/matrix expansion, profiles, secret redaction,
    chained scenario runner, assertions, JUnit/ADO/JSON/FSTOP reporters)
```

Dependencies strictly point down toward `src/core/` and `src/driver.rs` ([ADR-0002](../adr.d/0002-single-crate-modular-architecture.md)). `src/core/` never imports `src/drivers/`, and driver modules never import each other.
