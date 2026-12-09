# Changelog

User-facing highlights and upgrade notes for Smokey.
Releases use [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

[Unreleased]: https://github.com/monk-eee/smokey/commits/main
[v0.1.1]: https://github.com/monk-eee/smokey/releases/tag/v0.1.1
[v0.1.0]: https://github.com/monk-eee/smokey/releases/tag/v0.1.0

## [Unreleased]

<!-- Before tagging, create ## [vX.Y.Z] with 3-5 plain-language lines covering
what's new, what's fixed, and upgrade notes. Keep this Unreleased template. -->

## [v0.1.1]

- Add `smokey init [dir] [--mcp] [--force]` to scaffold a starter `smokey/suite.yaml` with `local` and `staging` profiles and a reusable widget.
- Fix templated endpoint paths (`path: "{{ matrix.* }}/..."`) so interpolated values starting with `/` never produce double-slash (`//`) 404 errors across HTTP, widgets, and MCP Streamable HTTP steps.
- Publish a checksummed Homebrew formula (`smokey.rb`) with each release and assemble the multi-arch GHCR image directly from the verified native Linux release binaries.
- Refresh install, attestation, and CI integration guides, and align the lifecycle driver module and example suite to orchestrator-agnostic `lifecycle` naming.

## [v0.1.0]

- Split a YAML suite into local fragments with static `include:` and reuse built-in `smokey-*` widgets for HTTP and MCP checks.
- Before running anything, use `smokey check` to catch profile drift, `smokey lint` to find weak checks, and `smokey list` to see which scenarios will run.
- A profile's optional `lifecycle:` hook calls your CLI to start a stack, discover named endpoints, and tear it down even when a scenario fails.
- Run HTTP, MCP, and command-line scenarios by tag or ID, and save secret-redacted `smokey.proof.v1` receipts and JUnit results for CI.
