use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdin, ChildStdout, Command};

use crate::driver::{McpRequest, McpTransport, StepDriver, StepRequest, StepResponse};
use crate::error::SmokeyError;

/// MCP protocol revision advertised when a transport does not pin one.
pub const DEFAULT_PROTOCOL_VERSION: &str = "2025-11-25";

const SESSION_HEADER: &str = "mcp-session-id";
const PROTOCOL_HEADER: &str = "mcp-protocol-version";
const INITIALIZE: &str = "initialize";
const INITIALIZED: &str = "notifications/initialized";
const STDIO_SHUTDOWN_GRACE: Duration = Duration::from_millis(500);

/// MCP (Streamable HTTP and stdio) protocol driver for Smokey.
#[derive(Debug, Default)]
pub struct McpDriver {
    client: reqwest::Client,
    next_id: AtomicU64,
}

impl McpDriver {
    pub fn new() -> Self {
        Self::default()
    }

    fn next_id(&self) -> Value {
        json!(self.next_id.fetch_add(1, Ordering::Relaxed) + 1)
    }

    /// Allocates an id for requests; notifications carry none.
    fn id_for(&self, method: &str) -> Option<Value> {
        (!is_notification(method)).then(|| self.next_id())
    }

    async fn execute_http(
        &self,
        req: &McpRequest,
        endpoint: &str,
        headers: &BTreeMap<String, String>,
        version: &str,
    ) -> Result<StepResponse, SmokeyError> {
        let base_headers = build_headers(headers, version)?;
        let mut session = req.session_id.clone();

        if req.method != INITIALIZE && session.is_none() {
            let id = self.next_id();
            let init = build_message(Some(&id), INITIALIZE, None, None, version);
            let reply = self
                .post(endpoint, &base_headers, None, &init, Some(&id))
                .await?;
            check_handshake(INITIALIZE, Some(reply.status), reply.json.as_ref())?;
            session = reply.session_id;

            let note = build_message(None, INITIALIZED, None, None, version);
            let ack = self
                .post(endpoint, &base_headers, session.as_deref(), &note, None)
                .await?;
            if !(200..300).contains(&ack.status) {
                return Err(driver_err(format!(
                    "{INITIALIZED} rejected with HTTP {}",
                    ack.status
                )));
            }
        }

        let id = self.id_for(&req.method);
        let message = build_message(
            id.as_ref(),
            &req.method,
            req.tool.as_deref(),
            req.params.as_ref(),
            version,
        );
        let reply = self
            .post(
                endpoint,
                &base_headers,
                session.as_deref(),
                &message,
                id.as_ref(),
            )
            .await?;

        Ok(StepResponse {
            status: Some(reply.status),
            mcp_session_id: reply.session_id.or(session),
            headers: reply.headers,
            body: reply.body,
            json: reply.json,
            ..StepResponse::default()
        })
    }

    async fn post(
        &self,
        endpoint: &str,
        base_headers: &HeaderMap,
        session: Option<&str>,
        message: &Value,
        expected_id: Option<&Value>,
    ) -> Result<HttpReply, SmokeyError> {
        let mut headers = base_headers.clone();
        if let Some(session) = session {
            let value = HeaderValue::from_str(session)
                .map_err(|_| driver_err("invalid Mcp-Session-Id header value"))?;
            headers.insert(SESSION_HEADER, value);
        }

        let mut response = self
            .client
            .post(endpoint)
            .headers(headers)
            .body(message.to_string())
            .send()
            .await
            .map_err(http_err)?;

        let status = response.status().as_u16();
        let headers: BTreeMap<String, String> = response
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_string(),
                    String::from_utf8_lossy(value.as_bytes()).into_owned(),
                )
            })
            .collect();
        let session_id = headers.get(SESSION_HEADER).cloned();
        let is_sse = headers
            .get(CONTENT_TYPE.as_str())
            .is_some_and(|ct| ct.trim_start().starts_with("text/event-stream"));

        let (body, json) = if is_sse {
            read_sse(&mut response, expected_id).await?
        } else {
            let body = response.text().await.map_err(http_err)?;
            let json = serde_json::from_str(body.trim()).ok();
            (body, json)
        };

        Ok(HttpReply {
            status,
            headers,
            body,
            json,
            session_id,
        })
    }

    async fn execute_stdio(
        &self,
        req: &McpRequest,
        command: &str,
        args: &[String],
        cwd: Option<&str>,
        env: &BTreeMap<String, String>,
    ) -> Result<StepResponse, SmokeyError> {
        let mut cmd = Command::new(command);
        cmd.args(args)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        let mut child = cmd.spawn().map_err(|err| {
            driver_err(format!(
                "failed to spawn MCP stdio server '{command}': {err}"
            ))
        })?;

        let (Some(stdin), Some(stdout), Some(mut stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(driver_err("MCP stdio server pipes were not captured"));
        };
        let stderr_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf).await;
            String::from_utf8_lossy(&buf).into_owned()
        });

        let mut channel = StdioChannel {
            stdin,
            lines: BufReader::new(stdout).lines(),
        };
        let exchange = tokio::time::timeout(
            Duration::from_millis(req.timeout_ms),
            self.stdio_exchange(&mut channel, req),
        )
        .await;

        let (body, json) = match exchange {
            Ok(Ok(reply)) => reply,
            Ok(Err(err)) => return Err(err),
            Err(_) => {
                let _ = child.kill().await;
                return Err(timeout_err(req));
            }
        };

        // Closing stdin is the MCP stdio shutdown signal; kill if the server lingers.
        drop(channel);
        let exit_code = match tokio::time::timeout(STDIO_SHUTDOWN_GRACE, child.wait()).await {
            Ok(Ok(status)) => status.code(),
            _ => {
                let _ = child.kill().await;
                None
            }
        };
        let stderr = tokio::time::timeout(STDIO_SHUTDOWN_GRACE, stderr_task)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();

        Ok(StepResponse {
            exit_code,
            body,
            stderr,
            json,
            ..StepResponse::default()
        })
    }

    async fn stdio_exchange(
        &self,
        channel: &mut StdioChannel,
        req: &McpRequest,
    ) -> Result<(String, Option<Value>), SmokeyError> {
        let version = DEFAULT_PROTOCOL_VERSION;
        if req.method != INITIALIZE {
            let id = self.next_id();
            channel
                .send(&build_message(Some(&id), INITIALIZE, None, None, version))
                .await?;
            let (_, init) = channel.recv(&id).await?;
            check_handshake(INITIALIZE, None, Some(&init))?;
            channel
                .send(&build_message(None, INITIALIZED, None, None, version))
                .await?;
        }

        let id = self.id_for(&req.method);
        let message = build_message(
            id.as_ref(),
            &req.method,
            req.tool.as_deref(),
            req.params.as_ref(),
            version,
        );
        channel.send(&message).await?;
        match id {
            Some(id) => {
                let (line, json) = channel.recv(&id).await?;
                Ok((line, Some(json)))
            }
            None => Ok((String::new(), None)),
        }
    }
}

#[async_trait]
impl StepDriver for McpDriver {
    async fn execute(&self, request: &StepRequest) -> Result<StepResponse, SmokeyError> {
        let StepRequest::Mcp(req) = request else {
            return Err(driver_err("received non-MCP step request"));
        };
        let started = Instant::now();
        let mut response = match &req.transport {
            McpTransport::StreamableHttp {
                endpoint,
                headers,
                protocol_version,
            } => {
                let version = protocol_version
                    .as_deref()
                    .unwrap_or(DEFAULT_PROTOCOL_VERSION);
                tokio::time::timeout(
                    Duration::from_millis(req.timeout_ms),
                    self.execute_http(req, endpoint, headers, version),
                )
                .await
                .map_err(|_| timeout_err(req))??
            }
            McpTransport::Stdio {
                command,
                args,
                cwd,
                env,
            } => {
                self.execute_stdio(req, command, args, cwd.as_deref(), env)
                    .await?
            }
        };
        response.latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(response)
    }
}

struct HttpReply {
    status: u16,
    headers: BTreeMap<String, String>,
    body: String,
    json: Option<Value>,
    session_id: Option<String>,
}

struct StdioChannel {
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

impl StdioChannel {
    async fn send(&mut self, message: &Value) -> Result<(), SmokeyError> {
        let mut frame = message.to_string();
        frame.push('\n');
        self.stdin.write_all(frame.as_bytes()).await?;
        self.stdin.flush().await?;
        Ok(())
    }

    /// Reads stdout frames until the response matching `id`, skipping notifications
    /// and server-initiated requests.
    async fn recv(&mut self, id: &Value) -> Result<(String, Value), SmokeyError> {
        while let Some(line) = self.lines.next_line().await? {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let value: Value = serde_json::from_str(trimmed).map_err(|err| {
                driver_err(format!("MCP stdio server wrote a non-JSON-RPC line: {err}"))
            })?;
            if is_response_to(&value, Some(id)) {
                return Ok((trimmed.to_string(), value));
            }
        }
        Err(driver_err(
            "MCP stdio server closed stdout before responding",
        ))
    }
}

fn is_notification(method: &str) -> bool {
    method.starts_with("notifications/")
}

/// Builds a JSON-RPC 2.0 message, shaping `tools/call` and `initialize` params.
fn build_message(
    id: Option<&Value>,
    method: &str,
    tool: Option<&str>,
    params: Option<&Value>,
    protocol_version: &str,
) -> Value {
    let params = match (method, tool) {
        ("tools/call", Some(name)) if params.and_then(|p| p.get("name")).is_none() => Some(json!({
            "name": name,
            "arguments": params.cloned().unwrap_or_else(|| json!({})),
        })),
        (INITIALIZE, _) if params.is_none() => Some(json!({
            "protocolVersion": protocol_version,
            "capabilities": {},
            "clientInfo": { "name": "smokey", "version": env!("CARGO_PKG_VERSION") },
        })),
        _ => params.cloned(),
    };

    let mut message = json!({ "jsonrpc": "2.0", "method": method });
    if let Some(id) = id {
        message["id"] = id.clone();
    }
    if let Some(params) = params {
        message["params"] = params;
    }
    message
}

fn build_headers(
    custom: &BTreeMap<String, String>,
    version: &str,
) -> Result<HeaderMap, SmokeyError> {
    let mut headers = HeaderMap::new();
    headers.insert(
        ACCEPT,
        HeaderValue::from_static("application/json, text/event-stream"),
    );
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let version = HeaderValue::from_str(version)
        .map_err(|_| driver_err("invalid MCP-Protocol-Version header value"))?;
    headers.insert(PROTOCOL_HEADER, version);
    for (name, value) in custom {
        // Header values may carry secrets, so only the header name is reported.
        let header = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| driver_err(format!("invalid header name '{name}'")))?;
        let value = HeaderValue::from_str(value)
            .map_err(|_| driver_err(format!("invalid value for header '{name}'")))?;
        headers.insert(header, value);
    }
    Ok(headers)
}

fn is_response_to(value: &Value, id: Option<&Value>) -> bool {
    let is_response = value.get("result").is_some() || value.get("error").is_some();
    is_response && id.is_none_or(|id| value.get("id") == Some(id))
}

/// Reads an SSE body until the first JSON-RPC response frame for `expected_id`,
/// returning early so long-lived streams do not block the step.
async fn read_sse(
    response: &mut reqwest::Response,
    expected_id: Option<&Value>,
) -> Result<(String, Option<Value>), SmokeyError> {
    let mut raw = Vec::new();
    let mut scanned = 0;
    loop {
        let chunk = response.chunk().await.map_err(http_err)?;
        let finished = chunk.is_none();
        if let Some(chunk) = chunk {
            raw.extend_from_slice(&chunk);
        }
        let text = String::from_utf8_lossy(&raw).replace("\r\n", "\n");
        let events: Vec<&str> = text.split("\n\n").collect();
        let complete = if finished {
            events.len()
        } else {
            events.len() - 1
        };
        for event in events.iter().take(complete).skip(scanned) {
            if let Some(frame) = sse_frame(event).filter(|v| is_response_to(v, expected_id)) {
                return Ok((text, Some(frame)));
            }
        }
        scanned = complete;
        if finished {
            return Ok((text, None));
        }
    }
}

fn sse_frame(event: &str) -> Option<Value> {
    let data: Vec<&str> = event
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|data| data.strip_prefix(' ').unwrap_or(data))
        .collect();
    if data.is_empty() {
        return None;
    }
    serde_json::from_str(&data.join("\n")).ok()
}

fn check_handshake(
    phase: &str,
    status: Option<u16>,
    json: Option<&Value>,
) -> Result<(), SmokeyError> {
    if let Some(status) = status.filter(|s| !(200..300).contains(s)) {
        return Err(driver_err(format!("{phase} failed with HTTP {status}")));
    }
    match json {
        Some(value) if value.get("result").is_some() => Ok(()),
        Some(value) if value.get("error").is_some() => Err(driver_err(format!(
            "{phase} returned JSON-RPC error: {}",
            value["error"]
        ))),
        _ => Err(driver_err(format!(
            "{phase} did not return a JSON-RPC result"
        ))),
    }
}

fn driver_err(message: impl Into<String>) -> SmokeyError {
    SmokeyError::Driver {
        driver: "mcp",
        message: message.into(),
    }
}

fn http_err(err: reqwest::Error) -> SmokeyError {
    // Endpoints may embed credentials in query strings, so strip the URL.
    driver_err(format!("HTTP transport error: {}", err.without_url()))
}

fn timeout_err(req: &McpRequest) -> SmokeyError {
    SmokeyError::Timeout {
        step: format!("mcp {}", req.method),
        timeout_ms: req.timeout_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_call_wraps_tool_name_and_arguments() {
        let msg = build_message(
            Some(&json!(7)),
            "tools/call",
            Some("echo"),
            Some(&json!({ "text": "hi" })),
            DEFAULT_PROTOCOL_VERSION,
        );
        assert_eq!(
            msg,
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": { "name": "echo", "arguments": { "text": "hi" } },
            })
        );
    }

    #[test]
    fn tools_call_preserves_params_with_explicit_name() {
        let params = json!({ "name": "other", "arguments": { "a": 1 } });
        let msg = build_message(
            Some(&json!(1)),
            "tools/call",
            Some("echo"),
            Some(&params),
            DEFAULT_PROTOCOL_VERSION,
        );
        assert_eq!(msg["params"], params);
    }

    #[test]
    fn tools_call_defaults_arguments_to_empty_object() {
        let msg = build_message(
            Some(&json!(1)),
            "tools/call",
            Some("ping"),
            None,
            DEFAULT_PROTOCOL_VERSION,
        );
        assert_eq!(msg["params"], json!({ "name": "ping", "arguments": {} }));
    }

    #[test]
    fn notifications_omit_id_and_params() {
        let msg = build_message(None, INITIALIZED, None, None, DEFAULT_PROTOCOL_VERSION);
        assert_eq!(msg, json!({ "jsonrpc": "2.0", "method": INITIALIZED }));
    }

    #[test]
    fn initialize_defaults_protocol_version() {
        let msg = build_message(Some(&json!(1)), INITIALIZE, None, None, "2025-06-18");
        assert_eq!(msg["params"]["protocolVersion"], "2025-06-18");
        assert_eq!(msg["params"]["clientInfo"]["name"], "smokey");
    }

    #[test]
    fn ids_are_monotonic() {
        let driver = McpDriver::new();
        assert_eq!(driver.next_id(), json!(1));
        assert_eq!(driver.next_id(), json!(2));
        assert_eq!(driver.id_for(INITIALIZED), None);
        assert_eq!(driver.id_for("tools/list"), Some(json!(3)));
    }

    #[test]
    fn sse_frame_joins_multiline_data() {
        let frame = sse_frame("event: message\ndata: {\"id\":1,\ndata: \"result\":{}}");
        assert_eq!(frame, Some(json!({ "id": 1, "result": {} })));
        assert_eq!(sse_frame(": keep-alive"), None);
    }
}
