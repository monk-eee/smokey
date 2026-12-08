# ADR-0006: CI-native Azure DevOps and GitHub reporting with fail-closed secret redaction

- **Status:** Proposed

## Context

Smoke tests running in Azure DevOps pipelines (PR validation against FSTOP and post-deploy checks against PPE/prod) must surface failures directly in ADO's Tests tab and PR/build error summaries without leaking API keys or bearer tokens into build logs or JUnit artifacts.

## Decision and scope

1. **Secret redaction in `smokey-core`:**
   - Every value resolved from `profiles.<name>.secrets` (and any value explicitly marked sensitive) is registered with a shared `Redactor`.
   - All reporters (console, JUnit XML, ADO log commands, GitHub annotations, JSON receipt) pass rendered strings through `Redactor::scrub` before emission.
2. **Reporters in `smokey-core`:**
   - **JUnit XML:** standards-compliant `<testsuites>/<testsuite>/<testcase>` output compatible with ADO `PublishTestResults@2` (`testResultsFormat: JUnit`), preserving scenario/matrix IDs, durations, and scrubbed failure details.
   - **Azure DevOps annotations:** emits `##vso[task.logissue type=error;sourcepath=<suite>;] <message>` (escaping CR/LF/control characters so untrusted response bodies cannot forge ADO logging commands).
   - **GitHub Actions annotations:** emits `::error file=<suite>::<message>` with control-character escaping.
   - **JSON receipt** and **FSTOP `suite-job/v1`** JSON formats.
3. **Reusable CI templates:**
   - Check in `templates/ado/smokey.yml` (reusable Azure Pipelines template supporting pinned release download + SHA-256 check, suite execution, and `PublishTestResults@2`) and `action.yml` (GitHub Action).

## Alternatives and consequences

Relying only on exit codes hides per-scenario failure history in ADO and forces engineers to dig through raw logs. Emitting unescaped response bodies into `##vso[...]` or `::error::` would risk log-command injection. Centralizing redaction and escaping in `smokey-core` guarantees uniform safety across every output channel.

## Verification criteria

- Unit tests in `smokey-core` verify valid JUnit XML structure, ADO `##vso` and GitHub annotation escaping (including CR/LF/injection payloads), and prove that registered secrets never appear in any reporter output.
- Repository contains validated `templates/ado/smokey.yml` and `action.yml` plus packaging scripts (`packaging/release.py`, `packaging/release_notes.py`) with stdlib Python tests.

## Tracks & Dependencies

| Track | Scope | Prerequisites | PR | Status |
| --- | --- | --- | --- | --- |
| Track A | `src/core/` `Redactor` + JUnit/ADO/GitHub/JSON/FSTOP reporters | None | TBD | Dispatched |
| Track D | `templates/ado/smokey.yml`, `action.yml`, `packaging/release*.py`, and `examples/` | None | TBD | Dispatched |
