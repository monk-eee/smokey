# CI integrations

Copy-paste recipes for installing, verifying, and running Smokey `v0.1.1` locally, in GitHub Actions, in Azure Pipelines, and from the OCI container. Every recipe pins a release; no `latest` tag is published.

The recipes assume a suite at `smokey/suite.yaml` with a `local` profile (optionally driving a local stack CLI through a [`lifecycle:` hook](specs/smokey.md#62-lifecycle-profile-block)) and a `staging` profile that reads its token from `env:SMOKEY_STAGING_TOKEN`, as shown in [README.md](../README.md#run-it-against-staging).

- [Install and verify](#install-and-verify)
- [Local workflow](#local-workflow)
- [GitHub Actions](#github-actions)
- [Azure Pipelines](#azure-pipelines)
- [OCI container](#oci-container)

## Install and verify

Versioned packages are published from tagged releases (currently [`v0.1.1`](https://github.com/monk-eee/smokey/releases/tag/v0.1.1)).

| Channel | Artifact or entry point | Platforms & verification |
| --- | --- | --- |
| **Container image (GHCR)** | [`ghcr.io/monk-eee/smokey:0.1.1`](https://github.com/monk-eee/smokey/pkgs/container/smokey) | Multi-arch (`linux/amd64`, `linux/arm64`) distroless, non-root Azure Linux 3.0 image with BuildKit SBOM, provenance, and signed GitHub build provenance |
| **Standalone release archives** | [GitHub Releases (`v0.1.1`)](https://github.com/monk-eee/smokey/releases/tag/v0.1.1) | 6 native targets: Linux (`x86_64`, `aarch64` `unknown-linux-gnu`), macOS (`x86_64`, `aarch64` `apple-darwin`), Windows (`x86_64`, `aarch64` `pc-windows-msvc`), plus `smokey.rb` Homebrew formula, `SHA256SUMS`, Cargo SPDX 2.3 SBOM (`smokey-0.1.1-cargo.spdx.json`), and signed build provenance |
| **`cargo-binstall`** | `cargo binstall --git https://github.com/monk-eee/smokey smokey` | Installs the matching release archive via `[package.metadata.binstall]` in [Cargo.toml](../Cargo.toml) without compiling from source |
| **GitHub Actions** | `uses: monk-eee/smokey@v0.1.1` ([action.yml](../action.yml)) | Downloads the pinned release, enforces `SHA256SUMS`, adds `smokey` to `PATH`, and optionally runs a suite with JUnit output (Linux, macOS, Windows) |
| **Azure Pipelines** | [templates/ado/smokey.yml](../templates/ado/smokey.yml) | Steps template that installs the verified release, runs a suite with `--ci ado`, and publishes JUnit results |

### Verify a published package

```sh
# Verify the multi-arch GHCR container image provenance
gh attestation verify oci://ghcr.io/monk-eee/smokey:0.1.1 --repo monk-eee/smokey

# Download, checksum, and verify a release archive
gh release download v0.1.1 --repo monk-eee/smokey \
  --pattern 'smokey-0.1.1-x86_64-unknown-linux-gnu.tar.gz' --pattern SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify smokey-0.1.1-x86_64-unknown-linux-gnu.tar.gz --repo monk-eee/smokey
```

On macOS, use `shasum -a 256 --check --ignore-missing SHA256SUMS`.

## Local workflow

Everything except `run` is offline: no network, lifecycle, or secret access.

```sh
smokey init                                        # scaffold smokey/suite.yaml (add --mcp for an MCP starter)
smokey check smokey/suite.yaml --profile staging   # parse and validate every profile; require 'staging'
smokey lint smokey/suite.yaml --deny-warnings      # weak assertions, hardcoded credentials, unused declarations
smokey list smokey/suite.yaml --json               # smokey.list.v1 description of every expanded scenario
smokey run smokey/suite.yaml --profile local --shuffle   # randomised order; the printed seed reproduces it
smokey run smokey/suite.yaml --profile local --seed 42   # replay a specific order
smokey run smokey/suite.yaml --profile staging --tag smoke --junit smokey.junit.xml --proof smokey.proof.json
```

`smokey run` exits `0` when every selected scenario passes, `1` when any fails, and `2` for usage, validation, or environment errors.

## GitHub Actions

The root [action.yml](../action.yml) downloads the pinned release, verifies it against `SHA256SUMS`, and adds `smokey` to `PATH` on Linux, macOS, and Windows runners. The action ref and the `version` input are independent.

### Lint, run, and keep the evidence

Install only (leave `suite` empty), then call `smokey` directly so you can lint first and also write a proof receipt:

```yaml
name: smoke
on:
  pull_request:
  workflow_dispatch:
permissions:
  contents: read
jobs:
  smokey:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: monk-eee/smokey@v0.1.1
        with:
          version: v0.1.1
      - name: Lint the suite
        run: smokey lint smokey/suite.yaml --deny-warnings
      - name: Run the staging smoke suite
        env:
          SMOKEY_STAGING_TOKEN: ${{ secrets.SMOKEY_STAGING_TOKEN }}
        run: >-
          smokey run smokey/suite.yaml --profile staging --ci github
          --junit smokey.junit.xml --proof smokey.proof.json
      - name: Upload JUnit and proof receipt
        if: always()
        uses: actions/upload-artifact@v4
        with:
          name: smokey-results
          path: |
            smokey.junit.xml
            smokey.proof.json
          if-no-files-found: warn
```

`--ci github` emits `::error::` annotations for failed checks; every annotation, JUnit file, and proof receipt is secret-redacted.

### One-step form

When you only need JUnit output, let the action run the suite:

```yaml
- uses: monk-eee/smokey@v0.1.1
  env:
    SMOKEY_STAGING_TOKEN: ${{ secrets.SMOKEY_STAGING_TOKEN }}
  with:
    version: v0.1.1
    suite: smokey/suite.yaml
    profile: staging
    junitPath: smokey.junit.xml
```

## Azure Pipelines

[templates/ado/smokey.yml](../templates/ado/smokey.yml) is a steps template. It installs the verified release, runs `smokey run --ci ado` (Azure Pipelines `##vso[task.logissue]` errors), and publishes the JUnit file with `PublishTestResults@2`, even when scenarios fail. Its parameters are `version`, `suite`, `profile` (default `local`), `junitPath` (default `smokey.junit.xml`), and `extraArgs`, a YAML list of individual arguments.

Reference it through a GitHub repository resource pinned to the release tag; it needs a GitHub service connection but no checkout of the Smokey repository:

```yaml
resources:
  repositories:
    - repository: smokey
      type: github
      name: monk-eee/smokey
      ref: refs/tags/v0.1.1
      endpoint: github-connection   # your GitHub service connection
```

### PR validation against an orchestrated stack

The `local` profile's `lifecycle:` hook brings the stack up through your orchestrator CLI, discovers the endpoints, and tears it down after the run, so the agent only needs that CLI on `PATH`:

```yaml
trigger: none
pr:
  branches:
    include: [main]

pool:
  vmImage: ubuntu-latest

steps:
  - checkout: self
  - script: echo "Install your environment orchestrator CLI here"
    displayName: Install orchestrator CLI
  - template: templates/ado/smokey.yml@smokey
    parameters:
      version: v0.1.1
      suite: smokey/suite.yaml
      profile: local
      extraArgs: [--proof, smokey.proof.json]
  - task: PublishPipelineArtifact@1
    displayName: Publish proof receipt
    condition: succeededOrFailed()
    inputs:
      targetPath: smokey.proof.json
      artifact: smokey-proof-pr
```

### Post-deploy staging and production checks

The template's script step receives only its own parameters and non-secret pipeline variables, because Azure Pipelines never exposes secret variables to a step implicitly. For profiles that read `env:` secrets, install with the same pinned installer and map each secret explicitly:

```yaml
parameters:
  - name: environment
    type: string
    values: [staging, production]

steps:
  - checkout: self
  - bash: |
      set -euo pipefail
      curl -fsSL https://raw.githubusercontent.com/monk-eee/smokey/v0.1.1/packaging/install.py -o "$(Agent.TempDirectory)/install.py"
      bin=$(python3 -I "$(Agent.TempDirectory)/install.py" v0.1.1 --temp-dir "$(Agent.TempDirectory)")
      "$bin/smokey" run smokey/suite.yaml --profile "${{ parameters.environment }}" --ci ado \
        --junit smokey.junit.xml --proof smokey.proof.json
    displayName: Smokey post-deploy checks
    env:
      SMOKEY_STAGING_TOKEN: $(SMOKEY_STAGING_TOKEN)
      SMOKEY_PRODUCTION_TOKEN: $(SMOKEY_PRODUCTION_TOKEN)
  - task: PublishTestResults@2
    displayName: Publish Smokey test results
    condition: succeededOrFailed()
    inputs:
      testResultsFormat: JUnit
      testResultsFiles: smokey.junit.xml
      failTaskOnMissingResultsFile: true
  - task: PublishPipelineArtifact@1
    displayName: Publish proof receipt
    condition: succeededOrFailed()
    inputs:
      targetPath: smokey.proof.json
      artifact: smokey-proof-${{ parameters.environment }}
```

Run it as a stage or deployment job after each deploy. The installer runs on Linux, macOS, and Windows agents with Python 3.11 or newer.

## OCI container

`ghcr.io/monk-eee/smokey:0.1.1` is a multi-arch (`linux/amd64`, `linux/arm64`), distroless, non-root (`65532:65532`) Azure Linux 3.0 image whose entrypoint is `/smokey`. Mount the suite directory read-only, give the container a read-only root filesystem, and mount one writable directory for reports:

```sh
mkdir -p out
docker run --rm --read-only \
  --user "$(id -u):$(id -g)" \
  -v "$PWD/smokey:/work/smokey:ro" \
  -v "$PWD/out:/work/out" \
  -w /work \
  -e SMOKEY_STAGING_TOKEN \
  ghcr.io/monk-eee/smokey:0.1.1 \
  run smokey/suite.yaml --profile staging --junit out/smokey.junit.xml --proof out/smokey.proof.json
```

- `--user` lets the container write reports to a host directory you own; omit it and the `out/` mount when you only need console output.
- Offline commands need only the suite mount, for example `docker run --rm --read-only -v "$PWD/smokey:/work/smokey:ro" -w /work ghcr.io/monk-eee/smokey:0.1.1 lint smokey/suite.yaml --deny-warnings`.
- Lifecycle hooks call your orchestrator CLI, which the distroless image does not contain. Bring the stack up outside the container and use a profile with explicit `endpoints:`; on Linux, add `--network host` to reach loopback endpoints.
- `--format summary` prints the `{"passed":[...]}` runner summary on stdout for orchestrators that run Smokey as a container step.
- Verify the image before use with `gh attestation verify oci://ghcr.io/monk-eee/smokey:0.1.1 --repo monk-eee/smokey`.
