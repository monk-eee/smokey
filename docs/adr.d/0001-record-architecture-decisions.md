# ADR-0001: Record architecture decisions with verification criteria

- **Status:** Accepted

## Context

Contributors and parallel agents need to know why Smokey enforces a schema rule, crate boundary, redaction invariant, or CI contract before modifying it. Code alone cannot record rejected alternatives or explicit verification criteria.

## Decision and scope

Record significant decisions under [this index](README.md). Link the governing ADR in pull requests; open a new numbered proposal before introducing a new architectural boundary or breaking contract change. Keep review status separate from implementation evidence, and require every multi-PR ADR to declare a **Tracks & Dependencies** table.

## Alternatives and consequences

Leaving decisions only in issues or PR discussions makes them hard to discover from a checkout and prone to drift across concurrent branches. Maintaining numbered ADRs adds a small upfront writing step while enabling deterministic auditing (`scripts/audit-docs.py`).

## Verification criteria

- Entry docs (`README.md`, `AGENTS.md`, `ONBOARDING.md`, `CONTRIBUTING.md`) link to `docs/adr.d/README.md` and every numbered record resolves with exact case.
- `python scripts/audit-docs.py` verifies consecutive numbering, index coverage, and status parity between each ADR file and `docs/adr.d/README.md`.
