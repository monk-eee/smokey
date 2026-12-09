# Smokey

<p align="center">
  <img src="assets/smokey_logo.jpg" alt="Smokey" width="360">
</p>

**Smokey** runs quick checks against your services to confirm they're up and behaving correctly. You write the checks once in YAML and run the same file on your laptop, against staging, or in your Azure Pipelines build.

## Quick start

```sh
cargo binstall --git https://github.com/monk-eee/smokey smokey
smokey init                                  # writes smokey/suite.yaml
smokey run smokey/suite.yaml --profile local
```

A passing run prints each scenario and its timing:

```text
smokey: suite 'my-service' (profile 'local')
  PASS ready (14 ms)
  PASS version (19 ms)
2 scenarios: 2 passed, 0 failed (34 ms)
```

When a check fails, Smokey exits `1` and tells you which step failed, what it expected, and what your service returned:

```text
smokey: suite 'my-service' (profile 'local')
  PASS ready (12 ms)
  FAIL version (21 ms)
       step 'version' json_paths_present:$.version: expected present, observed <missing>
2 scenarios: 1 passed, 1 failed (34 ms)
```

### Install

- **macOS and Linux:** `cargo binstall --git https://github.com/monk-eee/smokey smokey` (or download a native archive / `smokey.rb` from the [`v0.1.1` release](https://github.com/monk-eee/smokey/releases/tag/v0.1.1))
- **Windows:** download `smokey-0.1.1-x86_64-pc-windows-msvc.zip` from the [`v0.1.1` release](https://github.com/monk-eee/smokey/releases/tag/v0.1.1) or run `cargo binstall --git https://github.com/monk-eee/smokey smokey`
- **Container:** `docker run --rm --read-only -v "$PWD/smokey:/work/smokey:ro" -w /work ghcr.io/monk-eee/smokey:0.1.1 run smokey/suite.yaml --profile staging`

All releases are signed. See [Install and verify](docs/integrations.md#install-and-verify) for every package channel and verification command.

## Smoke test your service locally

Start with one health check in `smokey/suite.yaml`:

```yaml
apiVersion: smokey.dev/v1
kind: Suite
name: orders-smoke

profiles:
  local:
    endpoints: { orders: http://127.0.0.1:8080 }

scenarios:
  - id: orders-health
    http: { endpoint: orders, path: /health/ready }
    expect: { status: 200, max_latency_ms: 1000 }
```

Validate the file before you hit a live service:

```sh
smokey check smokey/suite.yaml                 # checks syntax and every profile offline
smokey lint smokey/suite.yaml --deny-warnings  # flags weak checks, hardcoded tokens, unused keys
smokey list smokey/suite.yaml                  # lists every expanded scenario without running it
smokey run smokey/suite.yaml --profile local
```

`smokey check`, `smokey lint`, and `smokey list` work offline and never read your secret environment variables.

## Run it against staging

Add a `staging` profile to the same file and keep tokens in environment variables with `env:`:

```yaml
apiVersion: smokey.dev/v1
kind: Suite
name: orders-smoke

defaults:
  headers: { Authorization: "Bearer {{ secrets.api_token }}" }

profiles:
  local:
    endpoints: { orders: http://127.0.0.1:8080 }
    secrets: { api_token: "env:SMOKEY_LOCAL_TOKEN" }
  staging:
    endpoints: { orders: https://orders.staging.example.com }
    secrets: { api_token: "env:SMOKEY_STAGING_TOKEN" }
    timeout_ms: 15000

scenarios:
  - id: orders-health
    http: { endpoint: orders, path: /health/ready }
    expect: { status: 200, max_latency_ms: 1000 }
```

Run the same checks against staging:

```sh
smokey run smokey/suite.yaml --profile staging
```

If `staging` is missing an endpoint, fixture, or variable that a scenario uses, `smokey check smokey/suite.yaml` fails before anything runs.

### Remove repetition with a widget

When several endpoints share the same check, move it into `widgets:` and reuse it with `use:`:

```yaml
apiVersion: smokey.dev/v1
kind: Suite
name: orders-smoke

profiles:
  local:
    endpoints:
      orders: http://127.0.0.1:8080
      mcp: http://127.0.0.1:8081
  staging:
    endpoints:
      orders: https://orders.staging.example.com
      mcp: https://mcp.staging.example.com

widgets:
  health-check:
    params: { target: null }
    http: { endpoint: "{{ target }}", path: /health/ready }
    expect: { status: 200, max_latency_ms: 1000 }

scenarios:
  - id: orders-health
    tags: [smoke]
    use: health-check
    with: { target: orders }
  - id: mcp-health
    tags: [smoke]
    use: health-check
    with: { target: mcp }
```

### Chain steps across HTTP and MCP

A scenario can extract values from one response and pass them to the next step. Use `retries:` for brief hiccups and `poll:` to wait for async work to finish within a timeout:

```yaml
apiVersion: smokey.dev/v1
kind: Suite
name: orders-flow

profiles:
  local:
    endpoints:
      orders: http://127.0.0.1:8080
      mcp: http://127.0.0.1:8081
    fixtures: { sku: demo-001 }
  staging:
    endpoints:
      orders: https://orders.staging.example.com
      mcp: https://mcp.staging.example.com
    fixtures: { sku: canary-001 }

scenarios:
  - id: order-then-search
    description: Submitted order becomes searchable through MCP
    tags: [scenario]
    steps:
      - id: submit
        http:
          method: POST
          endpoint: orders
          path: /orders
          json: { sku: "{{ fixture.sku }}", quantity: 1 }
        retries: { attempts: 3, backoff_ms: 200 }
        expect: { status: 202 }
        extract: { order_id: "json:$.id" }
      - id: wait-processed
        http:
          endpoint: orders
          path: /orders/{{ steps.submit.order_id }}
        poll: { interval_ms: 500, timeout_ms: 30000 }
        expect:
          status: 200
          json_equals: { "$.state": processed }
      - id: verify-via-mcp
        mcp:
          endpoint: mcp
          path: /mcp
          method: tools/call
          tool: search_orders
          params: { order_id: "{{ steps.submit.order_id }}" }
        expect:
          jsonrpc: result
          json_contains: { "$.result.content": "{{ steps.submit.order_id }}" }
```

Smokey also supports `exec:` steps for CLI commands and `matrix:` to expand one scenario across multiple inputs. See the [specification](docs/specs/smokey.md) for the full schema.

## Start your stack first

Add a `lifecycle:` block to your `local` profile to start your local stack, read the discovered endpoint URLs, and tear the stack down after the run:

```yaml
apiVersion: smokey.dev/v1
kind: Suite
name: orders-lifecycle

profiles:
  local:
    lifecycle:
      command: stackctl
      up: [up, --json]
      down: [down]
      teardown: true
  staging:
    endpoints: { orders: https://orders.staging.example.com }

scenarios:
  - id: orders-health
    http: { endpoint: orders, path: /health/ready }
    expect: { status: 200 }
```

Smokey tears the stack down even when a scenario fails. See [lifecycle hooks in the spec](docs/specs/smokey.md#62-lifecycle-profile-block) for the JSON envelope format.

## Add it to an Azure Pipelines PR build

Reference [templates/ado/smokey.yml](templates/ado/smokey.yml) from your pipeline. It installs the verified `v0.1.1` binary, runs `smokey run --ci ado` so failures show up as pipeline errors, and publishes JUnit results even if a test fails:

```yaml
trigger: none
pr:
  branches:
    include: [main]

pool:
  vmImage: ubuntu-latest

resources:
  repositories:
    - repository: smokey
      type: github
      name: monk-eee/smokey
      ref: refs/tags/v0.1.1
      endpoint: github-connection   # your GitHub service connection

steps:
  - checkout: self
  - script: echo "Install your local stack CLI here"
    displayName: Install stack CLI
  - template: templates/ado/smokey.yml@smokey
    parameters:
      version: v0.1.1
      suite: smokey/suite.yaml
      profile: local
      extraArgs: [--proof, smokey.proof.json]
  - task: PublishPipelineArtifact@1
    displayName: Publish run report
    condition: succeededOrFailed()
    inputs:
      targetPath: smokey.proof.json
      artifact: smokey-proof-pr
```

See [CI integrations](docs/integrations.md) for post-deploy staging and production ADO stages (with secret variable mapping), GitHub Actions (`uses: monk-eee/smokey@v0.1.1`), and Docker usage.

## Find out why a test failed

Re-run one failing scenario or tag instead of the whole file:

```sh
smokey run smokey/suite.yaml --profile local --scenario order-then-search
smokey run smokey/suite.yaml --profile local --tag smoke
```

Save a JSON report of every check, expected and observed value, retry/poll attempt, endpoint origin, and response body hash:

```sh
smokey run smokey/suite.yaml --profile local --proof proof.json
```

Tests don't share state, so you can run them in any order. Randomize the order to catch hidden dependencies, then replay the printed seed if something breaks:

```sh
smokey run smokey/suite.yaml --profile local --shuffle
smokey run smokey/suite.yaml --profile local --seed 42
```

Values loaded through `secrets:` are redacted before they reach console output, JUnit XML, Azure Pipelines errors, GitHub annotations, or `--proof` JSON.

## More documentation

- [Install and verify](docs/integrations.md#install-and-verify) — all release channels, Homebrew formula, container image, and signature verification
- [CI integrations](docs/integrations.md) — Azure Pipelines post-deploy stages, GitHub Actions, and container recipes
- [Specification](docs/specs/smokey.md) — full `smokey.dev/v1` schema, assertions, extractors, and design invariants
- [Contributing](CONTRIBUTING.md) — build from source, code layout, CI workflows, and PR checks
- [Onboarding](ONBOARDING.md) and [Architecture decisions](docs/adr.d/README.md)

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
