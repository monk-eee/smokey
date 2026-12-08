---
name: smokey-onboard
description: Assess service repositories for Smokey verification onboarding, draft a DRY portable smokey/suite.yaml (smokey.dev/v1) for smoke tests, multi-service scenarios, and proof receipts across local/orchestrated stacks and staging/production CI, wire optional orchestrator and CI integration, or validate an existing suite with smokey check/lint/list. Use for requests such as "onboard this repo to Smokey", "add Smokey smoke tests", "replace curl smoke scripts with Smokey", or "wire Smokey into CI".
---

# Smokey service onboarding

**The environment orchestrator owns the stack; Smokey owns the verification.**

Onboard any service repository (`.NET`, Rust, Node/TypeScript, Python, Go —
zero language SDK required) to a single, DRY, black-box `smokey.dev/v1` YAML
suite that runs identically locally (standalone or driven by an external
environment orchestrator) and remotely against staging and production in
GitHub Actions or Azure Pipelines.

Follow the canonical [Smokey specification](../../../docs/specs/smokey.md)
(`src/core/schema.rs` enforces `deny_unknown_fields`).

## Repository layout

```text
smokey/
  suite.yaml            # root smokey.dev/v1 Suite (profiles, defaults, widgets, scenarios)
  fragments/            # optional SuiteFragment files referenced via top-level include:
    health.yaml
    scenarios.yaml
```

When a service repository also uses an environment orchestrator, keep the
boundary clean: the orchestrator owns containers, emulators, seeding, and
dashboards; Smokey owns `smokey/` portable verification.

## Core invariants (never violate)

1. **Black-box verification only.** Exercise observable external wire contracts
   (HTTP, MCP Streamable HTTP / stdio, CLI exec), never internal databases,
   code internals, or an orchestrator's private state.
2. **YAML is data, not a programming language.** No `if/else`, no arbitrary
   loops, no scripting expressions inside `{{ ... }}`, no nested widgets
   (widgets are flat and may not `use:` another widget). Use `matrix:` for
   parameter expansion, `poll: { interval_ms, timeout_ms }` for async
   completion, and `retries: { attempts, backoff_ms }` for transient errors
   (never both `poll:` and `retries:` on the same step).
3. **One suite, every environment.** Never maintain a separate "CI copy" of
   scenarios. Put environment variance strictly in `profiles:`:
   - `endpoints:` — named service base URLs (`api`, `mcp`, `search`, ...)
   - `fixtures:` — per-environment known canary/seed data (`{{ fixture.<name> }}`)
   - `vars:` — non-secret configuration (`{{ vars.<name> }}`)
   - `secrets:` — `env:VAR_NAME` references only (never hardcoded credentials — fails `SMK002`)
   - `run_setup:` — `false` when an orchestrator seeds locally or in read-only
     production; `true` for write-capable staging/ephemeral profiles using
     idempotent suite-level `setup:`
   - `lifecycle:` — optional external orchestrator hook
4. **Meaningful assertions, never status-only checks.** Always pair HTTP status
   checks with semantic assertions (`content_type`, `json_paths_present`,
   `json_equals`, `json_contains`, `body_contains`, `max_latency_ms`) so
   `smokey lint` does not flag `SMK001` (status-only check) and a broken 200
   payload cannot false-pass.
5. **Isolated and order-independent.** Each scenario starts with a fresh
   `steps.*` namespace and MCP session and must pass under `smokey run --shuffle`.

## Workflow

### 1. Assess (default — read-only first)
Inspect only the target service repository:
- Discover public wire surface: HTTP routes/controllers, OpenAPI/Swagger specs,
  health/readiness paths (`/health`, `/readyz`), MCP tools (`tools/list`,
  `tools/call`), CLI entrypoints, and existing curl/shell/CI smoke scripts.
- Check whether an environment orchestrator manifest and CI workflows
  (`.github/workflows/`, `azure-pipelines*.yml`) exist.
- Report a concise onboarding plan classifying proposed checks into:
  - **Smoke (`tags: [smoke, quick-probe]`):** fast liveness/readiness +
    representative read.
  - **Scenarios (`tags: [scenario]`):** multi-step chained behavioral flows
    across one or more named endpoints (`steps:` + `extract:` + `poll:` + `finally:`).
  - **Proofs:** deterministic `smokey.proof.v1` receipts (`--proof <path>`).

### 2. Draft `smokey/suite.yaml` (when requested)
- Start with `apiVersion: smokey.dev/v1`, `kind: Suite`, kebab-case `name`,
  optional `require_vars`, and `defaults`.
- Reuse built-in widgets (`smokey-http-health`, `smokey-http-json-get`,
  `smokey-mcp-tools-list`) where they fit; define flat local `widgets:` for
  repeated service patterns (never use the reserved `smokey-` prefix for local
  widgets).
- Define `profiles:` matching how the service runs:
  - `local`: static loopback `endpoints:` (`http://127.0.0.1:<port>`).
  - Orchestrated local profile: `run_setup: false`, synthetic `fixtures:`, and
    `lifecycle:` pointing at the external orchestrator CLI:
    ```yaml
    profiles:
      orchestrated:
        run_setup: false
        fixtures:
          item_id: demo-canary
        lifecycle:
          command: stackctl
          up: [up, --json]
          discover: [endpoints, "{project}", --json]
          down: [down]
          teardown: true
          clean: false
    ```
  - Remote profiles (`staging`, `production`, or environment-specific names):
    static remote `endpoints:`, `secrets:` via `env:VAR_NAME`, and known canary
    `fixtures:`.
- For large suites, split widgets/scenarios into `smokey/fragments/*.yaml`
  (`kind: SuiteFragment`) and compose them via root `include:`.

### 3. Wire orchestrator and CI (when present / requested)
- **Orchestrator discovery:** configure the orchestrator to discover expanded
  scenarios offline via `smokey list --suite <path> --profile <name> --json`
  (`smokey.list.v1`) and run targeted checks via `--scenario <id>` / `--tag <tag>
  --format summary` using the pinned `ghcr.io/monk-eee/smokey:v0.1.0` OCI digest.
- **CI pipelines:** wire post-deploy verification with Smokey's reusable
  [Azure Pipelines template](../../../templates/ado/smokey.yml) or
  [GitHub Action](../../../action.yml) (`--junit`, `--proof`, `--ci auto`).

### 4. Validate offline before handoff
Run these read-only checks (when `smokey` is installed; otherwise report the
exact commands without claiming validation):

```sh
smokey check smokey/suite.yaml
smokey lint smokey/suite.yaml --deny-warnings
smokey list --suite smokey/suite.yaml --profile local --json
```

Verify:
- Every profile binds every referenced endpoint, fixture, `require_vars`, and secret.
- `smokey lint --deny-warnings` reports zero `SMK001` or `SMK002` findings.
- `smokey list --json` emits valid `smokey.list.v1` with non-empty scenarios.
- Never run live mutations against staging or production unless explicitly asked.

### 5. Handoff summary
Report files created/updated, the profile matrix and required CI `env:` secrets,
offline check/lint/list results, and the exact commands to run locally
(`smokey run smokey/suite.yaml --profile local --shuffle --proof proof.json`)
and remotely (`--profile staging`).
