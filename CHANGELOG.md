# Changelog

User-facing highlights and upgrade notes for Smokey.
Releases use [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

[Unreleased]: https://github.com/monk-eee/smokey/commits/main
[v0.1.0]: https://github.com/monk-eee/smokey/releases/tag/v0.1.0

## [Unreleased]

<!-- Before tagging, create ## [vX.Y.Z] with 3-5 plain-language lines covering
what's new, what's fixed, and upgrade notes. Keep this Unreleased template. -->

## [v0.1.0]

- First release of the `smokey` CLI: `check` validates a YAML suite and flags profile drift, `list --json` describes every scenario offline, `lint <suite> [--json] [--deny-warnings]` flags weak assertions and hardcoded credentials offline, `run` executes HTTP, MCP, and CLI steps, and `doctor` checks local readiness.
- `smokey run` selects scenarios with `--tag` / `--scenario`, reproduces order with `--shuffle --seed`, writes JUnit XML (`--junit`) and `smokey.proof.v1` receipts (`--proof`), and annotates Azure Pipelines or GitHub Actions failures (`--ci`).
- An optional environment lifecycle hook can bring a local stack up, inject its discovered endpoints, and always tear it down (`--teardown`, `--clean`), even when the suite fails.
- Secrets are redacted from every output channel, and a fault-detection test suite proves six classes of real-world defects are caught.
- Upgrade note: steps must use the nested `http:` / `mcp:` / `exec:` blocks, targeting an absolute `url:` or a named profile `endpoint:`; the bundled examples show the canonical form.
