# ADR-0004: Protocol drivers for HTTP, MCP (Streamable HTTP and stdio), and CLI exec

- **Status:** Accepted

## Context

Modern services expose HTTP APIs, Model Context Protocol (MCP) endpoints (Streamable HTTP and stdio), and CLI utilities, whether they run on a laptop, in Docker/Compose or ephemeral stacks, or in the cloud. Smokey needs clean, independently testable drivers for all three without leaking transport crates into `smokey-core`.

## Decision and scope

Implement three protocol drivers against `crate::driver::StepDriver`:

1. `src/drivers/http.rs`: async HTTP driver (`reqwest` with `rustls-tls-native-roots`, zero OpenSSL dependency) supporting methods, query params, headers, JSON/text bodies, auth helpers, redirect control, per-step timeouts, and latency capture.
2. `src/drivers/exec.rs`: async subprocess driver (`tokio::process::Command`) executing explicit `command` + `args` with optional `cwd`, `env`, `stdin`, timeout enforcement (killing timed-out children), and stdout/stderr/exit-code capture.
3. `src/drivers/mcp.rs`: async MCP JSON-RPC 2.0 driver supporting:
   - `streamable-http` transport: automatic `initialize` + `notifications/initialized` handshake per scenario session, `Mcp-Session-Id` & `MCP-Protocol-Version` propagation, `application/json` and `text/event-stream` (SSE) response parsing;
   - `stdio` transport: newline-delimited JSON-RPC 2.0 over child stdin/stdout with clean shutdown and timeout handling.

## Alternatives and consequences

Putting all protocols in one crate would pull `reqwest` and JSON-RPC framing into CLI-only tests and block parallel implementation. Keeping each driver behind `StepDriver` lets `smokey-http`/`smokey-exec` (Track B) and `smokey-mcp` (Track C) develop and test independently in parallel worktrees.

## Verification criteria

- `smokey-http` tests exercise a real ephemeral loopback HTTP server (status, headers, JSON, timeouts, connection refusal).
- `smokey-exec` tests run real portable subprocesses covering exit codes, stdout/stderr, env injection, and timeout killing.
- `smokey-mcp` tests exercise both a local loopback mock MCP HTTP/SSE server and a local stdio JSON-RPC responder covering `initialize`, session propagation, `tools/list`, `tools/call`, and JSON-RPC error responses.

## Tracks & Dependencies

| Track | Scope | Prerequisites | PR | Status |
| --- | --- | --- | --- | --- |
| Track B | `src/drivers/http.rs` and `src/drivers/exec.rs` drivers + loopback/subprocess tests | None | #3 | Merged |
| Track C | `src/drivers/mcp.rs` Streamable HTTP/SSE + stdio driver + mock server tests | None | #4 | Merged |
