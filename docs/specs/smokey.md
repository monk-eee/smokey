# Smokey product and technical specification

**The environment orchestrator owns the stack; Smokey owns the verification.**

**Goal: one DRY, YAML-authored suite of smoke tests, scenario tests, and verifiable proofs that checks one or more running services on a laptop, in Docker/Compose or ephemeral stacks, and unchanged in CI (GitHub Actions and Azure Pipelines) against `local`, `staging`, and `production` environments.**

The [ADR index](../adr.d/README.md) records the bounded architectural choices behind this specification.

## 1. Product definition

Smokey is an open-source, standalone, single-binary Rust testing tool. It has no dependency on any particular environment orchestrator. It can optionally call an external orchestrator CLI to bring a stack up and discover its endpoints ([§6](#6-environment-lifecycle-hooks-adr-0005)), and it can run inside any orchestrator as a container that emits a machine-readable summary. It replaces scattered per-service `curl` scripts, ad-hoc health checks, and CI-only verification scripts that drift from local developer workflows.

Smokey provides three concrete capabilities across one or more endpoints:

| Capability | What it verifies | Example |
| --- | --- | --- |
| **Smoke tests** | Simple operational checks | The service starts, health responds, a representative call works |
| **Scenario tests** | Multi-step behavioral flows across one or more services | `submit order -> bounded poll until processed -> retrieve artifact -> validate contents -> verify state transitions` |
| **Proofs** | Verifiable evidence that a run happened and what it observed | A deterministic, secret-redacted **Proof Receipt** (`--proof <path>`, `smokey.proof.v1`) for CI and release evidence ([§7.1](#71-proof-receipts-smokeyproofv1)) |

Tests are authored in YAML as data, not per-repo boilerplate code. Smokey ships as one static-friendly native executable (`smokey`) and a multi-arch distroless Azure Linux 3.0 OCI image under `MIT OR Apache-2.0`.

## 2. Core design principles

Two invariants outrank every other principle:

- **Black-box verification.** *Smokey verifies what a running system does, not how its internal implementation works.* Suites exercise only observable external behavior: wire contracts, state transitions visible through endpoints, latency, and failure recovery. Smokey never reads service databases, code internals, or an orchestrator's private state; orchestrators are reached only through their public CLI JSON output ([§6](#6-environment-lifecycle-hooks-adr-0005)).
- **Scenario model consistency above almost everything else.** There is exactly one canonical `smokey.dev/v1` YAML model, implemented by `src/core/schema.rs`. The schema, this specification, the README, and `examples/` use the same syntax with no parallel aliases or alternative spellings. Every documented suite is parsed by `parse_suite()` in CI ([§9.1](#91-scenario-model-consistency-gate)).

Supporting principles:

1. **YAML as the source of truth.** Scenarios declare intent — protocol call, target endpoint, parameters, chained extractions, and assertions — without embedding imperative shell pipelines.
2. **DRY composition through widgets, matrices, and includes.** Common patterns (`health-check`, `mcp-tool-call`, `authenticated-get`) are defined once as flat, explicitly parameterized widgets and instantiated across tests. Matrices (`matrix:`) expand one definition into a deterministic cartesian set of cases. Large suites split into files with static `include:` composition ([ADR-0007](../adr.d/0007-suite-composition-repo-layout-and-widget-tiers.md)).
3. **One suite, every environment.** Profiles (`profiles:`) isolate environment variance (named endpoints, variables, fixtures, secret bindings, timeouts, retries, optional lifecycle hook). There is never a separate "CI copy" of the test suite.
4. **First-class multiple endpoints.** Every profile binds named endpoints (`api`, `catalog`, `search`, `mcp`, `orders`, ...) rather than a single base URL, so cross-service scenarios run unchanged everywhere ([§3.2](#32-named-endpoints)).
5. **Chained, bounded scenarios.** Multi-step scenarios execute sequentially, extract values from earlier step responses (JSONPath, HTTP headers, regex, stdout), and feed them into later steps. Asynchronous completion uses one bounded, declarative `poll:` primitive; transient failures use an explicit `retries:` policy ([§3.3](#33-bounded-poll-and-explicit-retries)).
6. **Isolated and deterministic.** Scenarios are isolated by default and order-independent (verifiable with `--shuffle`); timeouts, polls, and retries are explicit and bounded ([§3.4](#34-scenario-isolation-and-determinism)).
7. **Discoverable and targetable.** `smokey list` describes every expanded scenario offline, and `smokey run --scenario` / `--tag` executes exactly the selected ones ([§6.4](#64-discovery-and-targeted-execution)).
8. **CI-native in GitHub Actions and Azure Pipelines.** First-class JUnit XML, Azure Pipelines logging commands (`##vso[task.logissue]`), GitHub Actions annotations, proof receipts, and reusable pipeline templates.
9. **Fail-closed secret redaction and rich diagnostics.** Secrets enter through profile bindings (`env:VAR_NAME`) and are scrubbed from console logs, JUnit XML, CI annotations, and proof receipts, while failures still explain themselves ([§5](#5-assertions)).

### 2.1 Non-goals (anti-bloat guardrail)

**YAML is not a programming language.** Smokey explicitly rules out:

- arbitrary `if` / `else` conditionals or branching on response values;
- general-purpose loops (`for`, `while`, `until`) beyond deterministic `matrix:` expansion, bounded `poll:`, and bounded `retries:`;
- custom scripting runtimes or expression DSLs (Lua, JavaScript, Rhai, arithmetic or boolean expression languages) inside `{{ ... }}`; interpolation is substitution only;
- deep nested widget abstraction chains (widgets are flat: a widget may not `use:` another widget);
- universal workflow-engine scope (DAGs, parallel fan-out/fan-in, human approvals, scheduling, orchestration of deployments);
- white-box checks against databases, internal APIs, or orchestrator private state.

Needs beyond this line belong in the service's own test code or in the environment orchestrator, not in Smokey.

## 3. Suite schema (`smokey.dev/v1`)

`src/core/schema.rs` implements this section, and every struct rejects unknown keys (`deny_unknown_fields`). Fields marked **Proposed** are part of the target contract but not yet in `schema.rs`; the named track adds them under exactly these names ([ADR-0003](../adr.d/0003-yaml-suites-widgets-matrices-and-chains.md)).

| Location | Implemented in `schema.rs` | Proposed (Track) |
| --- | --- | --- |
| Suite | `apiVersion`, `kind`, `name`, `description`, `include`, `defaults`, `profiles`, `widgets`, `scenarios` | `require_vars`, `setup`, `teardown` (F2) |
| `defaults` | `timeout_ms`, `retries`, `headers`, `vars` | — |
| Profile | `vars`, `secrets`, `timeout_ms`, `retries`, `endpoints`, `fixtures`, `run_setup`, `lifecycle` | — |
| Widget | `description`, `params`, one step body | widgets may not `use:` other widgets (F2) |
| Scenario | `id`, `description`, `tags`, `matrix`, `steps` *or* one inline step, `finally` | — |
| Step | `id`, exactly one of `use` (+ `with`) / `http` / `mcp` / `exec`, `expect`, `extract`, `retries`, `timeout_ms` | `poll` (F2) |
| `http:` | `method`, `url`, `headers`, `query`, `body`, `json`, `auth`, `follow_redirects` | `endpoint`, `path` (F2) |
| `mcp:` | `method`, `tool`, `params`, `session_id`, tagged-map `transport` | flat `transport: streamable-http` + `endpoint` / `path` / `url`, or `transport: stdio` + `command` / `args` / `cwd` / `env` (F2) |
| `exec:` | `command`, `args`, `cwd`, `env`, `stdin` | — |
| Interpolation | `{{ vars.* }}`, `{{ secrets.* }}`, `{{ matrix.* }}`, `{{ steps.<id>.<var> }}`, bare widget params | `{{ endpoints.<name> }}`, `{{ fixture.<name> }}` (F2) |

A suite file (`*.yaml` / `*.yml`) contains:

- `apiVersion: smokey.dev/v1`, `kind: Suite`, `name` (lowercase kebab-case), optional `description`.
- `include`: list of relative paths to `kind: SuiteFragment` files (containing only `apiVersion`, `kind`, `widgets:` and/or `scenarios:`), merged statically when the suite is loaded from its path ([ADR-0007](../adr.d/0007-suite-composition-repo-layout-and-widget-tiers.md)). Paths use `/`, stay inside the root suite's directory, and may not be absolute, contain `..`, be URLs or globs, or traverse symlinks. Fragments cannot `include:` further files or declare root-only keys. Root scenarios come first, then each fragment's in `include:` order; a widget name or scenario `id` declared in two files is an error naming both.
- `defaults`: suite-wide `timeout_ms`, `retries`, HTTP `headers`, and typed `vars` applied beneath every profile.
- `require_vars` (**Proposed**): variable names every profile must bind, checked by `smokey check`.
- `profiles`: map of named environments (`local`, `staging`, `production`, ...):
  - `endpoints` (**Proposed**): map of endpoint name -> base URL ([§3.2](#32-named-endpoints)).
  - `vars`: typed configuration values (string, number, boolean, list, or map).
  - `fixtures` (**Proposed**): typed per-environment test data (canary IDs, known records) referenced as `{{ fixture.<name> }}`.
  - `secrets`: secret name -> `env:VAR_NAME`, resolved at runtime and registered for redaction.
  - `timeout_ms`, `retries`: per-profile defaults.
  - `run_setup` (**Proposed**): boolean, default `true`, gating suite `setup:` / `teardown:` for this profile ([§3.1](#31-suite-setup-fixtures-and-static-profile-parity)).
  - `lifecycle`: optional external environment lifecycle hook ([§6.2](#62-lifecycle-profile-block)).
- `setup` / `teardown` (**Proposed**): suite-level step lists run once before / after all scenarios.
- `widgets`: map of flat, reusable step templates. A widget declares its parameters explicitly in `params:` (a `null` default marks a parameter required) plus one step body (`http:` / `mcp:` / `exec:`, with optional `expect:` / `extract:` / `retries:` / `poll:` / `timeout_ms`). Inside the body, parameters are referenced bare (`{{ base_path }}`); dotted placeholders are resolved at runtime. Built-in widgets ship in the binary under the reserved `smokey-` prefix, which local widgets cannot use: `smokey-http-health` (`endpoint`, `path` default `/health/ready`; expects status 200 within 1000 ms), `smokey-http-json-get` (`endpoint`, `path`; expects status 200 and `content_type: application/json`), and `smokey-mcp-tools-list` (`endpoint`, `path` default `/mcp`; expects a JSON-RPC result with `$.result.tools`). A caller's `expect:` tightens or overrides a built-in's checks.
- `scenarios`: ordered list. Each scenario has an `id`, optional `description` (used as its title), `tags`, and `matrix: { key: [v1, v2] }` (expanding into deterministic cases `<id>[k1=v1,k2=v2]`), and either a `steps:` chain (each step needs an `id`) or one inline step (whose `id` defaults to the scenario `id`). An optional `finally:` step runs best-effort cleanup after the chain.
- Steps: exactly one of `use:` (+ `with:`), `http:`, `mcp:`, or `exec:`, plus optional `expect:` ([§5](#5-assertions)), `extract:` (`json:$.path`, `header:Name`, `regex:pattern`, `stdout`) bound to `{{ steps.<id>.<var> }}` for later steps in the same scenario, `poll:` or `retries:` (not both), and `timeout_ms`.

### 3.1 Suite setup, fixtures, and static profile parity

Suite-level `setup:` / `teardown:` provision state that every scenario shares. They use the same step shape as `steps:`. `setup` runs once before any scenario; a failing setup step fails the run without executing scenarios. `teardown` runs once after all scenarios, best-effort, also after failures. The profile's `run_setup` gates both. Seeding is owned by the environment, not duplicated per scenario:

- **Orchestrated local stacks:** the orchestrator seeds databases and emulators during bring-up and reports it as `data.seeded` ([§6.1](#61-lifecycle-envelope)); the profile sets `run_setup: false`.
- **Write-capable remote environments (`staging`, ephemeral):** run idempotent canary seeding through `setup:` (`run_setup` defaults to `true`).
- **Read-only environments (`production`):** set `run_setup: false`; scenarios read pre-provisioned canary records bound through `fixtures:`.

Setup steps do not export extracted values to scenarios; scenarios depend only on profile inputs (`endpoints`, `vars`, `fixtures`, `secrets`), which keeps them isolated ([§3.4](#34-scenario-isolation-and-determinism)). Scenario selection (`--tag`, `--scenario`) never skips gated `setup:` / `teardown:`.

`smokey check` statically verifies profile parity so `local`, `staging`, and `production` never silently drift. It fails when any profile:

- does not bind a named `endpoint:` or `{{ endpoints.<name> }}` referenced by any step (in a `lifecycle` profile, names not bound statically are resolved at bring-up and fail fast there);
- does not bind a `{{ fixture.<name> }}` referenced by a scenario, widget, `setup:`, or `teardown:` step;
- does not bind a variable listed in `require_vars`, or a referenced `{{ vars.* }}` / `{{ secrets.* }}`;
- declares a step with both `poll:` and `retries:`, or a `poll:` without positive `interval_ms` and `timeout_ms`; or
- sets `lifecycle.clean: true` without `lifecycle.teardown: true`.

```yaml
apiVersion: smokey.dev/v1
kind: Suite
name: canary-parity
require_vars: [tenant]
setup:
  - id: seed-canary
    http:
      method: PUT
      endpoint: catalog
      path: /items/{{ fixture.item_id }}
      json: { title: smokey canary }
    expect: { status: [200, 201, 204] }
profiles:
  staging:
    endpoints: { catalog: "https://catalog.staging.example.com" }
    vars: { tenant: demo-staging }
    fixtures: { item_id: smokey-canary-staging }
  production:
    run_setup: false
    endpoints: { catalog: "https://catalog.example.com" }
    vars: { tenant: demo }
    fixtures: { item_id: smokey-canary-production }
scenarios:
  - id: canary-readable
    http:
      endpoint: catalog
      path: /items/{{ fixture.item_id }}
      headers: { X-Tenant: "{{ vars.tenant }}" }
    expect:
      status: 200
      json_equals: { "$.id": "{{ fixture.item_id }}" }
```

### 3.2 Named endpoints

`endpoints:` is a first-class field on every profile: a map of endpoint name -> base URL (`BTreeMap<String, String>`). Steps address a named endpoint with `endpoint: <name>` + `path:` inside their protocol block (`http:` or `mcp:` with `transport: streamable-http`). `url:` is reserved for absolute URLs outside the profile's endpoints. `{{ endpoints.<name> }}` resolves a base URL inside other values (for example a callback URL in a request body).

- Under a `lifecycle` profile, the orchestrator's discovered `data.endpoints` populate the named profile endpoints automatically. Each referenced name resolves to the discovered component of the same name unless `lifecycle.endpoints` renames it; bring-up fails fast if **any** required endpoint is missing ([§6](#6-environment-lifecycle-hooks-adr-0005)).
- Diagnostics, `smokey list`, and proof receipts identify endpoints by **name and origin** (`scheme://host:port`) only; query strings and credentials are never recorded.

### 3.3 Bounded poll and explicit retries

Two bounded primitives cover non-instant behavior; a step declares at most one:

- **`poll: { interval_ms, timeout_ms }`** (**Proposed**) is for asynchronous completion. It re-issues the same step every `interval_ms` until its standard `expect:` assertions all pass, or until `timeout_ms` elapses. Both fields are required and positive. A timeout fails the step with the last attempt's diagnostics and the full attempt history.
- **`retries: { attempts, backoff_ms }`** (`RetryPolicy`) is for transient failures such as an intermittent HTTP 503. It can be set in `defaults`, a profile, a widget, or a step (most specific wins). It defaults to `attempts: 1`, so Smokey never retries unless a suite says so, and the backoff is fixed (no jitter). Each attempt is recorded.

Extraction uses only the passing attempt. Neither primitive can branch, change the request, or loop unboundedly ([§2.1](#21-non-goals-anti-bloat-guardrail)).

```yaml
apiVersion: smokey.dev/v1
kind: Suite
name: order-processing
profiles:
  local:
    endpoints: { orders: "http://127.0.0.1:8081" }
scenarios:
  - id: order-completes
    steps:
      - id: submit
        http:
          method: POST
          endpoint: orders
          path: /orders
          json: { sku: demo-001, quantity: 1 }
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
```

### 3.4 Scenario isolation and determinism

- **Isolated by default.** Each scenario (and each matrix case) starts with a fresh `steps.*` namespace, a fresh MCP session, and no state carried over from other scenarios. Only profile inputs and suite `setup:` side effects in the target environment are shared.
- **Order independence.** `--shuffle` runs scenarios in a seeded pseudo-random order (`--seed <n>` to reproduce; the seed is printed and recorded in the proof receipt). A suite whose verdicts change under `--shuffle` has a hidden cross-scenario dependency. Reports always list results in declared order.
- **Explicit bounds.** Every step has a timeout (`timeout_ms` from the step, widget, profile, or `defaults`), every `poll:` has a `timeout_ms`, and every `retries:` has a finite `attempts`. No step can wait forever.

## 4. Protocols (v1)

Each step carries exactly one protocol block.

### 4.1 HTTP (`http:`)

- Fields: `method` (`GET` default, `HEAD`, `POST`, `PUT`, `PATCH`, `DELETE`, `OPTIONS`), target (`endpoint` + `path`, or absolute `url`), `headers`, `query`, either `body` (raw text) or `json` (JSON value) but not both, `auth` (`{ type: bearer, token }` or `{ type: basic, username, password }`), and `follow_redirects` (default `true`). `defaults.headers` are added to every HTTP step unless the step sets the same header.
- Observed response: status code, normalized headers, raw body, parsed JSON (when JSON-parseable), elapsed latency in milliseconds.

### 4.2 MCP (`mcp:`)

- Fields: `transport`, `method`, optional `tool`, `params`, and `session_id`, plus transport-specific fields:
  - `transport: streamable-http` with `endpoint` + `path` (or `url`): JSON-RPC 2.0 over HTTP POST (`application/json` and `text/event-stream` SSE first-response framing), automatic `initialize` + `notifications/initialized` handshake per scenario session, and `Mcp-Session-Id` / `MCP-Protocol-Version` header propagation.
  - `transport: stdio` with `command`, `args`, `cwd`, `env`: spawn a local MCP server, exchange newline-delimited JSON-RPC 2.0 frames over stdin/stdout, and terminate cleanly on completion or timeout.
- Methods: `initialize`, `ping`, `tools/list`, `tools/call` (with `tool` + `params`), `resources/list`, `resources/read`, `prompts/list`, `prompts/get`, or any JSON-RPC `method` + `params`.

### 4.3 CLI (`exec:`)

- Fields: `command`, `args`, optional `cwd`, `env`, and `stdin`. No implicit shell interpolation.
- Captures exit code, UTF-8 stdout, UTF-8 stderr, and elapsed latency.

## 5. Assertions

Every step supports composable assertions (`expect:`):

- `status` (exact code `200`, list `[200, 204]`, or range string `"2xx"` / `"200-299"`)
- `exit_code` (CLI exec)
- `headers` (case-insensitive; exact value or a rule `{ present, equals, contains, matches }`)
- `content_type` (media-type prefix match)
- `json_paths_present` (list of JSON paths that must exist)
- `json_equals` (map of JSON path -> exact expected JSON value)
- `json_contains` (map of JSON path -> substring or array-element containment)
- `body_contains` / `body_matches` (substring or regex on raw body / stdout)
- `stderr_empty` / `stderr_contains` (CLI exec)
- `jsonrpc` (`result` or `error` for MCP)
- `max_latency_ms` (upper bound on observed step latency)

Every failure records rich, **secret-redacted** diagnostics so it explains itself without a re-run:

- each failed check as `check`, `expected`, `observed`;
- request target (endpoint name and origin, method or JSON-RPC method, interpolated path) and protocol;
- status code or exit code, latency, and response headers;
- a truncated body / stdout / stderr snippet (bounded size, truncation marked);
- the `poll:` / `retries:` attempt history (attempt number, outcome, status, latency).

All of it passes through the shared `Redactor` before reaching any reporter ([ADR-0006](../adr.d/0006-ci-native-reporting-and-redaction.md)).

## 6. Environment lifecycle hooks ([ADR-0005](../adr.d/0005-decoupled-environment-lifecycle-hooks.md))

Smokey and environment orchestrators (Docker Compose wrappers, ephemeral-stack tools, platform CLIs) are **decoupled by contract** and compose in both directions. The orchestrator owns the stack; Smokey owns the verification.

1. **Smokey driving an orchestrator (`smokey run --profile local` with a `lifecycle:` block):**
   - Runs the configured `up` command and parses its JSON lifecycle envelope ([§6.1](#61-lifecycle-envelope)),
   - Uses `data.endpoints` directly when present and non-empty, falling back to the configured `discover` command only when `data.endpoints` is absent or empty,
   - Populates the profile's named endpoints from the discovered component endpoints ([§3.2](#32-named-endpoints)), failing fast if **any** required endpoint is missing,
   - Runs the YAML suite unchanged, and
   - Optionally runs the configured `down` command on exit when `teardown: true` (or `--teardown`), adding `--clean` when `clean: true` to remove volumes and state.
2. **An orchestrator invoking Smokey:**
   - Runs the pinned Smokey OCI image as a verification job with `--format summary`,
   - Smokey emits `{"passed":[...]}` in deterministic scenario order and exits zero only when every selected case passes.
3. **Standalone (`staging`, `production`, or `localhost` without an orchestrator):**
   - No Docker or orchestrator dependency; runs directly with `--profile staging` or `--profile production`.

### 6.1 Lifecycle envelope

The orchestrator's `up` command (and the optional `discover` command) writes one JSON envelope to stdout:

```json
{"outcome":"succeeded","project":"demo-stack","data":{"project":"demo-stack","endpoints":{"api":"http://127.0.0.1:18080","mcp":"http://127.0.0.1:18081"},"seeded":true},"error":null}
```

The lifecycle driver in `src/drivers/`:

- treats bring-up as successful only when the process exits zero **and** `outcome` is `"succeeded"` or `"ok"`;
- reads `data.endpoints` (component name -> URL) and runs `discover` only when that map is absent or empty;
- captures optional `data.seeded` (`Option<bool>`) for the console summary and proof receipt; it is diagnostic only and never implicitly changes `run_setup` gating ([§3.1](#31-suite-setup-fixtures-and-static-profile-parity));
- on non-zero exit or any other `outcome`, extracts `error.message` from the envelope and passes it through the shared `Redactor` before it reaches any reporter, so developers see why bring-up failed without weakening fail-closed redaction ([ADR-0006](../adr.d/0006-ci-native-reporting-and-redaction.md)). When the envelope cannot be parsed, the error reports the exit status only.

Other envelope fields (such as a `schema` identifier) are ignored.

### 6.2 `lifecycle` profile block

| Field | Type | Default | Meaning |
| --- | --- | --- | --- |
| `command` | string | required | External orchestrator CLI to invoke |
| `up` | list of strings | required | Arguments that bring the stack up and print the lifecycle envelope |
| `discover` | list of strings | none | Fallback endpoint-discovery arguments; `{project}` is replaced with the envelope's `project` |
| `down` | list of strings | none | Teardown arguments; required when `teardown: true` |
| `endpoints` | map (`BTreeMap<String, String>`) | empty (identity) | Smokey endpoint name -> discovered component name, only where the names differ |
| `teardown` | bool | `false` | Run `down` on exit |
| `clean` | bool | `false` | Add `--clean` to `down` for full volume/state teardown; requires `teardown: true` |

Selecting the profile activates its hook; `smokey run --lifecycle` is not required. Arguments are passed directly to the configured executable, without a shell. Discovered URLs must use loopback hosts; bind remote services as static profile endpoints instead.

Multi-service example — the same `api` + `mcp` scenario runs identically against an orchestrated local stack and against `production`:

```yaml
apiVersion: smokey.dev/v1
kind: Suite
name: catalog-cross-service
profiles:
  local:
    fixtures: { item_id: smokey-canary-local }
    lifecycle:
      command: stackctl
      up: [up, --json]
      discover: [endpoints, "{project}", --json]
      down: [down]
      endpoints: { search: search-svc }
      teardown: true
      clean: true
  production:
    endpoints:
      api: "https://api.example.com"
      mcp: "https://mcp.example.com"
      search: "https://search.example.com"
    fixtures: { item_id: smokey-canary-production }
scenarios:
  - id: item-visible-via-mcp
    tags: [smoke, probe]
    steps:
      - id: api-get
        http:
          endpoint: api
          path: /items/{{ fixture.item_id }}
        expect: { status: 200 }
      - id: mcp-search
        mcp:
          endpoint: mcp
          path: /mcp
          method: tools/call
          tool: search
          params: { query: "{{ fixture.item_id }}" }
        expect: { jsonrpc: result }
```

Here `api` and `mcp` resolve to discovered components of the same name, and `search` is renamed to the `search-svc` component.

### 6.3 Machine-readable runner summary

`--format summary` emits exactly `{"passed":[...]}`, listing passing case IDs in declared order. It composes with scenario selection ([§6.4](#64-discovery-and-targeted-execution)), so an orchestrator can run a fast probe subset (for example `smokey run --tag probe --format summary`). Under selection:

- `passed` lists only the selected scenario cases;
- if the selection matches zero scenarios, Smokey reports a validation error and exits non-zero without emitting a `passed` document, so a mistyped tag can never green-pass.

### 6.4 Discovery and targeted execution

**Read-only discovery.** `smokey list --suite <path> [--profile <name>] --json` prints a `smokey.list.v1` document describing exactly what a run would execute. It expands widgets and matrices fully offline, with zero network or secret access (secret references are never resolved):

```json
{"schema":"smokey.list.v1","suite":"catalog-cross-service","profile":"production","required_endpoints":["api","mcp"],"required_fixtures":["item_id"],"scenarios":[{"id":"item-visible-via-mcp","base_id":"item-visible-via-mcp","title":"item-visible-via-mcp","kind":"scenario","tags":["smoke","probe"],"endpoints":["api","mcp"],"steps":["api-get","mcp-search"]}]}
```

- `required_endpoints` / `required_fixtures` are the names referenced by the suite. With `--profile`, unbound names fail as in `smokey check`.
- Each scenario reports:
  - `id` (expanded case ID) and `base_id` (declared scenario `id`);
  - `title` (`description`, or `id` when absent);
  - `kind` (`smoke` for a single-step scenario, `scenario` for a chain);
  - `tags`, the referenced `endpoints`, and ordered step IDs.

**Targeted execution.** `smokey run --scenario <id> [--tag <tag>]` runs only matching scenarios:

- `--scenario` (repeatable) matches an exact expanded case ID or a `base_id`, which selects every matrix case of that scenario.
- `--tag` (repeatable) matches scenarios carrying any requested tag; matrix cases inherit their scenario's tags.
- When both are given, a scenario must satisfy both.
- Zero matches is a validation error with a non-zero exit, for every output format.

**Suite linting.** `smokey lint <suite> [--json] [--deny-warnings] [--ci auto|none|ado|github]` parses the suite offline (zero network, lifecycle, or secret access) and reports findings such as status-only checks (`SMK001`) and hardcoded credentials (`SMK002`) by code and declaration location, never by value. `--json` prints a `smokey.lint.v1` document; CI annotations go to stderr in that mode so stdout stays valid JSON. Lint exits `0` by default, `1` with `--deny-warnings` when any warning-severity finding exists, and `2` on read or parse errors.

## 7. CI-native reporting & pipeline templates ([ADR-0006](../adr.d/0006-ci-native-reporting-and-redaction.md))

- Output formats (composable — e.g. console + JUnit file + Azure Pipelines log commands + proof receipt in one run):
  - `console` (human-readable pass/fail summary with timings)
  - `junit` (`--junit <path>` — standard JUnit XML for Azure Pipelines `PublishTestResults@2` and GitHub test reporters)
  - `ado` (`--ci ado` or auto-detected via `TF_BUILD=True` — emits `##vso[task.logissue type=error;...]` on failures)
  - `github` (`--ci github` or auto-detected via `GITHUB_ACTIONS=true` — emits `::error::` annotations)
  - `proof` (`--proof <path>` writes the `smokey.proof.v1` receipt; `--format json` streams the same document to stdout, [§7.1](#71-proof-receipts-smokeyproofv1))
  - `summary` (`--format summary` — exact `{"passed":[...]}` runner summary, [§6.3](#63-machine-readable-runner-summary))
- Every reporter, including lifecycle failure diagnostics (`error.message`), passes rendered text through the shared `Redactor` before emission.
- Reusable CI entry points checked into the repository:
  - `templates/ado/smokey.yml` — reusable Azure Pipelines step template that downloads/verifies `smokey`, runs a suite with a selected profile, emits pipeline errors, and publishes JUnit results via `PublishTestResults@2`.
  - `action.yml` — reusable GitHub Action for installing and running `smokey`.

### 7.1 Proof receipts (`smokey.proof.v1`)

Every run can emit one machine-verifiable JSON Proof Receipt, used as CI and release evidence. There is one receipt format: today's `render_json` receipt evolves into `smokey.proof.v1` rather than gaining a second JSON report. It records:

- `schema: "smokey.proof.v1"`, Smokey version, and run start/finish timestamps (RFC 3339, UTC);
- suite name, path, and `suite_sha256`: the SHA-256 of the suite file bytes. With `include:`, it instead covers the root file and every included file in `include:` order, each framed by its path and byte length, and `included_files` lists each file's `path` and `sha256` (omitted for single-file suites);
- selected profile, scenario/tag selection, and `--shuffle` seed when used;
- target endpoints by name and origin only ([§3.2](#32-named-endpoints)), plus the lifecycle `project` and `data.seeded` when a lifecycle hook drove the run;
- per-scenario and per-step outcomes with durations, protocol, target, status or exit code, and latency;
- every assertion check as `check` / `expected` / `observed` / `passed`;
- `body_sha256`: SHA-256 of each canonical response body (RFC 8785 JSON canonicalization for JSON bodies, raw bytes otherwise), computed after redaction so a digest can never confirm a secret value — bodies themselves are not stored;
- `poll:` / `retries:` attempt traces;
- the overall verdict (`passed` / `failed`).

Receipts are **deterministic**: keys are emitted in a fixed order, scenarios in declared order, and two runs with the same inputs and observations differ only in timestamps, durations, and latencies. Every string passes through the `Redactor` before serialization.

## 8. System architecture

```text
src/main.rs (smokey CLI: check | list | run | doctor)
        |
   +----+-------------+------------------+------------------+
   |                  |                  |                  |
drivers/ lifecycle  drivers/http.rs  drivers/mcp.rs     drivers/exec.rs
(external CLI hook) (HTTP driver)    (MCP HTTP+stdio)   (CLI driver)
   |                  |                  |                  |
   +----+-------------+------------------+------------------+
        |
   src/core/ + src/driver.rs + src/error.rs
   (schema.rs: the canonical YAML model; include resolution, widget/matrix
    expansion, profiles + named endpoints, secret redaction, chained runner
    with poll/retries, isolation, list/proof/JUnit/CI/summary reporters)
```

Dependencies strictly point down toward `src/core/` and `src/driver.rs` ([ADR-0002](../adr.d/0002-single-crate-modular-architecture.md)). `src/core/` never imports `src/drivers/`, and driver modules never import each other.

## 9. Quality bar: fault-detection proof suite

Smokey is only as trustworthy as the defects it provably catches. An end-to-end fault-detection suite, `tests/fault_detection.rs` (Track E, built on Track F2 primitives), drives the compiled `smokey` binary against a local loopback test service that deliberately injects six real-world defects. For each defect, the test asserts that Smokey fails the affected scenario, the diagnostics name the cause, and the `smokey.proof.v1` receipt records it:

| # | Injected defect | How Smokey must catch it |
| --- | --- | --- |
| 1 | HTTP 200 with an invalid document payload | `json_paths_present` / `content_type` / `json_equals` fail despite the 200 status |
| 2 | Asynchronous operation that never completes | Bounded `poll:` times out with the full attempt history |
| 3 | Correct JSON structure with incorrect semantic values | `json_equals` / `json_contains` report `expected` vs `observed` values |
| 4 | Scenario accidentally depending on another scenario's state | Isolation plus `--shuffle` (fixed seed) exposes the order dependency |
| 5 | Intermittent HTTP 503 responses | Fails without `retries:`; passes deterministically with an explicit `retries:` policy, recording each attempt |
| 6 | A failed assertion whose request carries a secret | Diagnostics explain the failure (`check` / `expected` / `observed`, target, status, snippet) while the secret value appears in no output channel or receipt |

### 9.1 Scenario model consistency gate

`tests/schema_consistency.rs` (Track E) parses every `examples/*.yaml` file and every fenced YAML block containing `apiVersion: smokey.dev/v1` in `README.md` and this specification through `parse_suite()`, and fails CI on any error. Documentation and examples therefore cannot drift from `src/core/schema.rs`: a syntax change must update the schema, the docs, and the examples in the same pull request. Every YAML suite snippet in these documents is a complete document so the gate covers it.
