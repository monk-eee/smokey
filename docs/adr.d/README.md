# Architecture decision records

The [product specification](../specs/smokey.md) defines the target contract. An ADR records why a bounded architectural choice was proposed, what alternatives it rules out, and what verifiable evidence proves the implementation honors it.

## Status

A record is **Proposed** until the change that implements it merges, then **Accepted**. A later record that replaces it marks it **Superseded by ADR-NNNN**; a decision turned down is **Rejected** or later **Deprecated**. Records are numbered consecutively without gaps. `python scripts/audit-docs.py` checks that every record is indexed and its status matches its row below.

| Record | Status |
| --- | --- |
| [ADR-0001: Record architecture decisions with verification criteria](0001-record-architecture-decisions.md) | Accepted |
| [ADR-0002: Build a single modular Rust crate with strict internal boundaries](0002-single-crate-modular-architecture.md) | Accepted |
| [ADR-0003: Declarative YAML suites, DRY widgets, matrices, and chained scenarios](0003-yaml-suites-widgets-matrices-and-chains.md) | Accepted |
| [ADR-0004: Protocol drivers for HTTP, MCP (Streamable HTTP and stdio), and CLI exec](0004-protocol-drivers-http-mcp-exec.md) | Accepted |
| [ADR-0005: Decoupled environment lifecycle hooks](0005-decoupled-environment-lifecycle-hooks.md) | Accepted |
| [ADR-0006: CI-native Azure Pipelines and GitHub reporting with fail-closed secret redaction](0006-ci-native-reporting-and-redaction.md) | Accepted |
| [ADR-0007: Suite composition, service-repo layout, and widget tiers](0007-suite-composition-repo-layout-and-widget-tiers.md) | Accepted |

## Multi-PR delivery: Tracks & Dependencies

Every multi-PR ADR declares a **Tracks & Dependencies** table naming each track, its PR, explicit prerequisites, and merge status. Never infer a prerequisite solely from numbering. When an independent track merges before an earlier-numbered track, note `Independent track — no dependency on #NNN` in both the PR description and the ADR status table.

Use [template.md](template.md) when drafting a new record.
