> Before merging, every checkbox below must be checked ([x]) or removed/replaced with N/A — <reason> or Deferred to #<number>. Unticked - [ ] items fail CI.

Sign-off and the no-credentials check are always required: do not remove them or
mark them N/A. Check only work actually completed; explain inapplicable or deferred
scope-conditional items instead of ticking them.

## Problem

<!-- What is wrong or missing, and how do you know? Link the issue, spec section, or ADR. -->

## Change

<!-- What changed and why this approach. Name behavior you left unverified. -->

## Linked decisions

- Spec section or ADR (`docs/adr.d/`), or "none needed":

## Always-required safety

- [ ] No credentials, API tokens, real customer endpoints, or private references are included

## Validation

### Behavior and tooling tests (when applicable)

- [ ] Regression or behavior tests that fail without this change
- [ ] `python -m unittest discover -s scripts -p "test_*.py"` for Python audit or packaging scripts

### Rust checks (when Rust or its build is affected)

Docs/tooling-only authors: remove these Rust boxes or replace each with
N/A — <reason> when Rust and its build are unaffected. Do not claim unrun checks passed.

- [ ] `cargo fmt --check`
- [ ] `cargo clippy --all-targets --all-features -- -D warnings`
- [ ] `cargo test --all-features`

## Docs and governance (when applicable)

- [ ] `python scripts/audit-docs.py` passes
- [ ] `python scripts/audit-structure.py` passes

## Sign-off

Always required.

- [ ] Every commit has a `Signed-off-by` line (`git commit --signoff`) certifying the [Developer Certificate of Origin](https://developercertificate.org/)
