# Contributing to Smokey

Start with the [onboarding guide](ONBOARDING.md) and [product and technical specification](docs/specs/smokey.md). Discuss material changes to the YAML schema, protocol drivers, environment lifecycle hooks, or CI outputs in a GitHub issue before implementing them. For security reports, use the [private reporting path](SECURITY.md). Participation is governed by the [Code of Conduct](CODE_OF_CONDUCT.md).

## Design and review

- Check the [ADR index](docs/adr.d/README.md) for existing rationale. If no record covers a new architectural decision, draft a focused proposal with falsifiable verification criteria and a **Tracks & Dependencies** table when delivered across multiple PRs.
- Open a focused pull request against `main`. Explain the problem, what changed, and how you verified it. Complete or explicitly mark `N/A — <reason>` on every PR checklist item; unticked `- [ ]` boxes fail [pr-hygiene.yml](.github/workflows/pr-hygiene.yml).
- Use `git commit --signoff` for contributions you can certify under the [Developer Certificate of Origin](https://developercertificate.org/). Submit only work you have the right to publish under `MIT OR Apache-2.0`.

## Validation

Run the pinned Cargo merge checks and Python audit scripts before opening a PR:

```sh
python scripts/audit-docs.py
python scripts/audit-structure.py
python -m unittest discover -s scripts -p "test_*.py"
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
```

## Governor rules

Repository-specific governance rules live in [.github/governor.md](.github/governor.md) and [.github/governor.json](.github/governor.json). All repository scripts must be platform-agnostic (stdlib-only Python with PEP 723 headers or POSIX `sh` — no `.ps1` scripts checked in).
