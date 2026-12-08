# ADR-0006: CI-native Azure Pipelines and GitHub reporting with fail-closed secret redaction

- **Status:** Accepted

## Context

Smoke and scenario tests running in CI must surface failures directly in each platform's test tab and PR/build error summaries without leaking API keys or bearer tokens into build logs or JUnit artifacts. This covers PR validation against orchestrated stacks and post-deploy checks against `staging` and `production`, in both Azure Pipelines and GitHub Actions. Release pipelines and environment orchestrators also need durable, verifiable evidence of what was checked and what was observed, not just an exit code. A failure must also explain itself without a re-run.

## Decision and scope

1. **Secret redaction in `src/core/`:**
   - Every value resolved from `profiles.<name>.secrets` (and any value explicitly marked sensitive) is registered with a shared `Redactor`.
   - All reporters (console, JUnit XML, Azure Pipelines log commands, GitHub annotations, proof receipt, runner summary) pass rendered strings through `Redactor::scrub` before emission.
   - Environment lifecycle failures are no exception: the `error.message` extracted from a failed lifecycle envelope ([ADR-0005](0005-decoupled-environment-lifecycle-hooks.md)) is scrubbed by the same `Redactor` before any reporter renders it.
2. **Rich, redacted failure diagnostics** ([spec §5](../specs/smokey.md#5-assertions)): every failure records `check` / `expected` / `observed` for each failed check, plus:
   - the request target (endpoint name and origin, method, path);
   - the status or exit code, latency, and response headers;
   - a size-bounded, truncation-marked body / stdout / stderr snippet;
   - the `poll:` / `retries:` attempt history.

   All of it is scrubbed before emission.
3. **Reporters in `src/core/`:**
   - **JUnit XML:** standards-compliant `<testsuites>/<testsuite>/<testcase>` output compatible with Azure Pipelines `PublishTestResults@2` (`testResultsFormat: JUnit`), preserving scenario/matrix IDs, durations, and scrubbed failure details.
   - **Azure Pipelines annotations:** emits `##vso[task.logissue type=error;sourcepath=<suite>;] <message>`, escaping CR/LF/control characters so untrusted response bodies cannot forge logging commands.
   - **GitHub Actions annotations:** emits `::error file=<suite>::<message>` with control-character escaping.
   - **Proof receipt (`smokey.proof.v1`)** ([spec §7.1](../specs/smokey.md#71-proof-receipts-smokeyproofv1)): `--proof <path>` writes one deterministic JSON receipt, and `--format json` streams the same document to stdout. There is one receipt format: today's `render_json` receipt evolves into `smokey.proof.v1` instead of gaining a second JSON report. It records:
     - Smokey version and timestamps;
     - suite (and included files') SHA-256, profile, selection, and shuffle seed;
     - target endpoint names and origins, plus the lifecycle `project` and `data.seeded`;
     - per-scenario and per-step outcomes;
     - assertion checks (`check` / `expected` / `observed` / `passed`);
     - `body_sha256` digests of canonical bodies, computed after redaction;
     - poll/retry attempt traces;
     - the overall verdict.

     Keys and scenarios are emitted in a fixed order, so runs differ only in timing fields.
   - **Runner summary:** `--format summary` emits `{"passed":[...]}` for the `--scenario` / `--tag`-selected scenarios only. A selection matching zero scenarios exits non-zero without emitting a `passed` document ([spec §6.3](../specs/smokey.md#63-machine-readable-runner-summary)).
   - **Scenario listing:** `smokey list --json` emits `smokey.list.v1` ([spec §6.4](../specs/smokey.md#64-discovery-and-targeted-execution)). It never resolves secrets, and it lists endpoint names, never URLs with credentials.
4. **Reusable CI templates:**
   - Check in `templates/ado/smokey.yml` (reusable Azure Pipelines template supporting pinned release download + SHA-256 check, suite execution, and `PublishTestResults@2`) and `action.yml` (GitHub Action).

## Alternatives and consequences

- **Exit codes only:** relying on them hides per-scenario failure history and forces engineers to dig through raw logs.
- **Unescaped bodies in annotations:** emitting raw response bodies into `##vso[...]` or `::error::` would risk log-command injection.
- **Raw bodies in receipts:** storing them would risk leaking data and secrets. Digests over redacted canonical bodies give tamper-evident evidence without that risk.
- **A separate JSON report:** keeping one alongside the proof receipt would duplicate a concept.

Centralizing redaction, escaping, and receipt rendering in `src/core/` guarantees uniform safety across every output channel.

## Verification criteria

- Unit tests in `src/core/` verify valid JUnit XML structure, Azure Pipelines `##vso` and GitHub annotation escaping (including CR/LF/injection payloads), and prove that registered secrets never appear in any reporter output, including a redacted lifecycle `error.message`.
- Proof receipt tests verify:
  - the `smokey.proof.v1` field set and suite SHA-256;
  - endpoint names and origins only (no query strings or credentials);
  - post-redaction `body_sha256` digests and attempt traces;
  - that two runs over identical observations serialize identically apart from timing fields;
  - that `--format json` and `--proof` produce the same document.
- Diagnostics tests verify that a failed step reports `check` / `expected` / `observed`, target, status, latency, a truncated snippet, and the attempt history, all with secrets redacted.
- Reporter tests verify `--format summary` lists only selected scenarios and that a zero-match selection exits non-zero with no `passed` document.
- `tests/fault_detection.rs` ([spec §9](../specs/smokey.md#9-quality-bar-fault-detection-proof-suite)) proves that each of the six injected defects is caught, diagnosed, and recorded in a proof receipt. Defect 6 proves that the diagnostic evidence explains the failure while the secret appears in no output channel.
- Repository contains validated `templates/ado/smokey.yml` and `action.yml` plus packaging scripts (`packaging/release.py`, `packaging/release_notes.py`) with stdlib Python tests.

## Tracks & Dependencies

| Track | Scope | Prerequisites | PR | Status |
| --- | --- | --- | --- | --- |
| Track A | `src/core/` `Redactor` + JUnit/Azure Pipelines/GitHub/JSON/summary reporters | None | #7 | Merged |
| Track D | `templates/ado/smokey.yml`, `action.yml`, `packaging/release*.py`, and `examples/` | None | #5 | Merged |
| Track F0 | Spec, README, and ADR alignment: positioning, design invariants, environment lifecycle hooks, named endpoints, non-goals, discovery, proofs, suite composition, and fault-detection quality bar | None | #6 | In review |
| Track F1 | Lifecycle driver: redacted envelope `error.message`, discovered endpoints populating named profile endpoints, `clean`, `seeded` | Track D, Track F0 | #8 | Merged |
| Track F2 | `src/core/`: `smokey.proof.v1` receipts (evolving `render_json`) + rich redacted diagnostics, `smokey.list.v1`, `--scenario` / `--tag` selection with zero-match failure and `--format summary`, named endpoints, `poll:`, isolation + `--shuffle`, `setup:` / `teardown:`, `fixtures:` / `require_vars` validation | Track A, Track F0 | TBD | Planned |
| Track E | `src/main.rs` CLI wiring end to end (`list`, `--proof`, `--shuffle`, `--scenario`, `--tag`, `--format summary`) + E2E tests + `tests/schema_consistency.rs` + `tests/fault_detection.rs` six-defect proof suite + ADR acceptance | Tracks A, B, C, D, F1, F2, F3 | TBD | Planned |
