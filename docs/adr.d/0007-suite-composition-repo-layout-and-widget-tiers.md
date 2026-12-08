# ADR-0007: Suite composition, service-repo layout, and widget tiers

- **Status:** Accepted

## Context

A service's Smokey suite starts as a handful of health checks and grows into dozens of scenarios across several endpoints. A single YAML file becomes hard to review, and teams start copying common widgets between repositories. Without a convention, every service invents its own layout, includes become dynamic or recursive, and widget reuse turns into deep abstraction chains, which [ADR-0003](0003-yaml-suites-widgets-matrices-and-chains.md) rules out. Suites also need to live next to the code they verify, so changes to a service and its verification land in the same pull request.

## Decision and scope

### 1. Service-repo `smokey/` directory convention

Each service repository keeps its suite under a top-level `smokey/` directory:

```text
smokey/
  suite.yaml          # apiVersion, kind, name, defaults, profiles, include:
  widgets/            # service-local widgets (added when needed)
    *.yaml
  scenarios/          # scenario groups (added when needed)
    *.yaml
```

- A new service starts with just `smokey/suite.yaml`. It grows into `smokey/widgets/` and `smokey/scenarios/` only when the single file becomes hard to review.
- `smokey/suite.yaml` is the only entry point. It alone declares `defaults:`, `profiles:`, `require_vars:`, `setup:`, and `teardown:`, so every environment is defined in one place.
- CI and environment orchestrators invoke `smokey run smokey/suite.yaml --profile <name>` and `smokey list --suite smokey/suite.yaml --json`.

### 2. Static parse-time `include:` composition

- The root suite may declare `include: [widgets/http.yaml, scenarios/orders.yaml]`. Paths are relative to `smokey/suite.yaml` and must resolve inside the `smokey/` directory (no absolute paths, `..` escapes, URLs, or globs).
- Each included file is a complete YAML document with `apiVersion: smokey.dev/v1`, `kind: SuiteFragment`, and only `widgets:` and/or `scenarios:`.
- Composition is **static and one level deep**:
  - Fragments cannot `include:` further files.
  - Resolution happens once, at parse time, before validation, widget expansion, and matrix expansion.
  - No include depends on profiles, variables, or runtime data.
- Merge rules are deterministic:
  - Root scenarios come first, then each fragment's scenarios in `include:` order.
  - A duplicate widget name or scenario `id` across files is a parse error naming both files.
- Includes are not a second syntax. After resolution, the merged suite is exactly a canonical single-file suite, and `smokey list`, `smokey check`, and proof receipts (which record each included file's SHA-256) treat it as one.

### 3. Three widget tiers

All tiers use the same flat widget shape (explicit `params:` plus one `http:` / `mcp:` / `exec:` body). A widget never `use:`s another widget.

| Tier | Source | Naming | Status |
| --- | --- | --- | --- |
| 1. Built-in widget library | Shipped inside the `smokey` binary as canonical YAML: `smokey-http-health`, `smokey-http-json-get`, `smokey-mcp-tools-list` | Reserved `smokey-` prefix (`use: smokey-http-health`) | Implemented (Track G) |
| 2. Service-local widgets | `widgets:` in `smokey/suite.yaml` or included `smokey/widgets/*.yaml` fragments | Any identifier without the reserved prefix | Implemented (Track F2) |
| 3. Versioned org widget packs | Pinned, versioned packs shared across an organization's repositories | To be designed in a later ADR | Deferred |

- Local widgets cannot shadow a built-in name.
- Built-in widgets are parsed by the same `parse_suite()` path and covered by `tests/schema_consistency.rs`, so the library can never drift from the canonical model.
- Org widget packs are deliberately out of scope here. A future ADR must define pinning, integrity checks, and upgrade rules before any remote widget source is accepted.

## Alternatives and consequences

- **Recursive includes, globs, or remote URLs:** these would make suite contents depend on directory state or the network, breaking determinism, offline `smokey list`, and proof receipts.
- **Per-environment suite files:** these would reintroduce the "CI copy" drift that profiles exist to prevent.
- **Nested widgets as the reuse mechanism:** these would recreate the abstraction chains that [ADR-0003](0003-yaml-suites-widgets-matrices-and-chains.md) forbids.

The cost is that large suites need explicit include lists and that teams wanting cross-repo reuse must wait for a pinned pack design rather than pointing at a URL.

## Verification criteria

- Unit tests in `src/core/` verify:
  - `include:` resolution and deterministic merge order;
  - rejection of nested includes, paths escaping `smokey/`, absolute paths, URLs, and globs;
  - fragments that declare `profiles:` or other root-only keys;
  - duplicate widget names or scenario IDs across files, with both files named in the error;
  - that a resolved multi-file suite expands identically to the equivalent single-file suite.
- Unit tests verify the reserved `smokey-` prefix: built-ins resolve, local widgets cannot use or shadow the prefix, and every built-in widget parses through `parse_suite()`.
- Proof receipt and `smokey list` tests verify that included files are reflected (each file's SHA-256 in the receipt; merged scenarios in the listing).

## Tracks & Dependencies

| Track | Scope | Prerequisites | PR | Status |
| --- | --- | --- | --- | --- |
| Track F0 | This ADR and the matching specification sections | None | #6 | In review |
| Track F2 | `src/core/` static `include:` resolution with `SuiteFragment` documents, flat-widget enforcement, and duplicate detection | Track A, Track F0 | Track G PR | In review |
| Track G | Built-in widget library embedded in the binary with the reserved `smokey-` prefix | Track F2 | Track G PR | In review |
