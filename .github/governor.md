# Smokey Governor Rules

Repository-specific governance invariants loaded by the `multi-agent-governor` skill on top of its 7 core gates.

## Running a cycle

Use `python ~/.copilot/skills/multi-agent-governor/scripts/audit_governance.py --repo . --base main`
(or `uv run` where `uv` is installed). [governor.json](governor.json) automatically runs `scripts/audit-docs.py` and `scripts/audit-structure.py`.

## 1. Module Boundary Discipline ([ADR-0002](../docs/adr.d/0002-single-crate-modular-architecture.md))
- `src/core/` never imports `crate::drivers` and stays free of network/subprocess I/O.
- `src/drivers/{http,mcp,exec,fstop}.rs` depend only on `crate::driver`, `crate::error`, and `crate::core` — zero cross-driver imports.
- `src/main.rs` wires CLI arguments, profiles, drivers, and reporters.
- `Cargo.toml` sets `[lints.rust] unsafe_code = "forbid"`.

## 2. Fail-Closed Secret Redaction ([ADR-0006](../docs/adr.d/0006-ci-native-reporting-and-redaction.md))
- Every reporter (console, JUnit XML, ADO `##vso`, GitHub annotations, JSON receipt, FSTOP `suite-job/v1`) must pass output through `smokey-core`'s redactor.
- Never allow raw unescaped response bodies to inject ADO `##vso[...]` or GitHub `::...::` workflow commands.

## 3. Decoupled FSTOP Contract ([ADR-0005](../docs/adr.d/0005-decoupled-fstop-integration.md))
- Suites must run standalone without Docker or FSTOP (`--profile ppe`, `--profile prod`).
- `smokey-fstop` interacts with FSTOP solely through its public CLI JSON surface (`fstop dev --up-only`, `fstop env resources --json`, `fstop down`), never FSTOP private state files.

## 4. Platform-Agnostic Tooling & Zero PowerShell Scripts
- Never check in `.ps1` scripts or PowerShell-dependent tooling. Use stdlib-only Python (PEP 723) or POSIX `sh`.

## 5. Multi-Agent Worktrees & Merge Hygiene
- Keep worker worktrees on drive `D:\smokey-worktrees\` with `CARGO_TARGET_DIR` offloaded to `D:\smokey-target\` on Windows.
- Honor declared ADR **Tracks & Dependencies** prerequisites; never merge ahead of a declared prerequisite.
- Require zero unticked `- [ ]` checklist boxes in every PR body (`python scripts/audit-pr-hygiene.py`).
