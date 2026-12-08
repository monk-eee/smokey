# Onboarding to Smokey

## What to read first

1. Read [README.md](README.md) for the quick overview and example YAML suite.
2. Read the [product and technical specification](docs/specs/smokey.md) for the suite contract, DRY widget/matrix model, chained scenarios, environment lifecycle hooks, and GitHub Actions / Azure Pipelines reporting.
3. Read the [ADR index](docs/adr.d/README.md) to see the architectural decisions and active delivery tracks.
4. Read [AGENTS.md](AGENTS.md) and [CONTRIBUTING.md](CONTRIBUTING.md) before writing code or opening a pull request.

## Mental model

A Smokey run follows four clean stages:

```text
YAML Suite + Profile + CLI overrides
        |
  1. Parse & Expand (src/core/)
     - Resolve profile vars & secrets (registered with Redactor)
     - Expand reusable widgets/templates & matrix combinations
     - Produce concrete ordered Scenarios & Steps
        |
  2. Prepare Environment (optional lifecycle hook)
     - If the profile declares `lifecycle:`: run the orchestrator's `up`
       command, read its JSON envelope (or `discover`), bind named endpoints
        |
  3. Execute & Chain (src/core/ + protocol drivers)
     - Dispatch each step to the HTTP / MCP / exec driver
     - Evaluate assertions (status, headers, JSON fields, latency, exit code)
     - Extract variables for downstream steps in chained scenarios
        |
  4. Redact & Report (src/core/)
     - Scrub registered secret values from all outputs
     - Emit console summary, JUnit XML, Azure Pipelines `##vso`, GitHub
       annotations, `smokey.proof.v1` receipt, or `{"passed":[...]}` summary
```

## Where the code lives

| Area | Location |
| --- | --- |
| Core schema, widgets, matrix, chain engine, assertions, redaction, reporters | [src/core/](src/core) |
| Shared traits and structured errors | [src/driver.rs](src/driver.rs), [src/error.rs](src/error.rs) |
| HTTP protocol driver | [src/drivers/http.rs](src/drivers/http.rs) |
| MCP protocol driver (Streamable HTTP + stdio) | [src/drivers/mcp.rs](src/drivers/mcp.rs) |
| CLI command (`exec`) driver | [src/drivers/exec.rs](src/drivers/exec.rs) |
| Optional environment lifecycle driver | [src/drivers/](src/drivers) |
| CLI binary (`check`, `run`, `doctor`) and wiring | [src/main.rs](src/main.rs), [src/lib.rs](src/lib.rs) |
| Repository audits and unit tests | [scripts/](scripts) |
| Specifications and ADRs | [docs/specs/](docs/specs), [docs/adr.d/](docs/adr.d) |

## First check

```sh
python scripts/audit-docs.py
python scripts/audit-structure.py
python -m unittest discover -s scripts -p "test_*.py"
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
```
