# Security policy

## Private reporting

Use [GitHub's private vulnerability reporting form](https://github.com/monk-eee/smokey/security/advisories/new) for suspected vulnerabilities in Smokey. Do not disclose a security issue in a public issue or pull request. Describe the affected component or revision, the observed impact, and minimal reproduction steps using synthetic data. Remove tokens, passwords, and private endpoints from attachments.

## Secret handling invariants

- Smokey is designed to run in CI (Azure DevOps and GitHub Actions) against both local stacks and live environments (staging, production).
- Secrets are referenced via profile indirection (`env:VAR_NAME`), never committed in YAML suites.
- Every declared secret value is registered with Smokey's redactor and scrubbed from console logs, JUnit XML, ADO `##vso` messages, GitHub annotations, and JSON receipts.

## Release verification

The [release workflow](.github/workflows/release.yml) generates a Cargo SPDX 2.3 SBOM and `SHA256SUMS` alongside native archives and the multi-arch distroless Azure Linux 3.0 OCI image.
