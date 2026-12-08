use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use smokey::drivers::mcp::McpDriver;
use smokey::{McpRequest, McpTransport, SmokeyError, StepDriver, StepRequest, StepResponse};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SESSION: &str = "sess-123";

#[derive(Debug, Clone)]
struct Recorded {
    headers: BTreeMap<String, String>,
    body: Value,
}

impl Recorded {
    fn method(&self) -> &str {
        self.body["method"].as_str().unwrap_or_default()
    }
}

struct Reply {
    status: u16,
    content_type: &'static str,
    headers: Vec<(&'static str, &'static str)>,
    body: String,
    delay: Duration,
    keep_open: bool,
}

impl Reply {
    fn json(body: Value) -> Self {
        Self {
            status: 200,
            content_type: "application/json",
            headers: Vec::new(),
            body: body.to_string(),
            delay: Duration::ZERO,
            keep_open: false,
        }
    }
}

type Log = Arc<Mutex<Vec<Recorded>>>;

async fn spawn_server<F>(handler: F) -> (String, Log)
where
    F: Fn(&Recorded) -> Reply + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log: Log = Arc::default();
    let handler = Arc::new(handler);
    let server_log = log.clone();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let (log, handler) = (server_log.clone(), handler.clone());
            tokio::spawn(async move { serve(stream, log, handler).await });
        }
    });
    (format!("http://{addr}/mcp"), log)
}

async fn serve<F>(mut stream: TcpStream, log: Log, handler: Arc<F>)
where
    F: Fn(&Recorded) -> Reply,
{
    let mut buf = Vec::new();
    let header_end = loop {
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).await.unwrap();
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let headers: BTreeMap<String, String> = head
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while buf.len() < header_end + length {
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).await.unwrap();
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = serde_json::from_slice(&buf[header_end..header_end + length]).unwrap();
    let recorded = Recorded { headers, body };
    log.lock().unwrap().push(recorded.clone());

    let reply = handler(&recorded);
    tokio::time::sleep(reply.delay).await;
    let mut out = format!(
        "HTTP/1.1 {} OK\r\ncontent-type: {}\r\nconnection: close\r\n",
        reply.status, reply.content_type
    );
    for (k, v) in &reply.headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    if !reply.keep_open {
        out.push_str(&format!("content-length: {}\r\n", reply.body.len()));
    }
    out.push_str("\r\n");
    out.push_str(&reply.body);
    let _ = stream.write_all(out.as_bytes()).await;
    let _ = stream.flush().await;
    if reply.keep_open {
        // Hold the SSE stream open to prove the driver returns at the first response frame.
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}

fn rpc_result(req: &Recorded, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": req.body["id"], "result": result })
}

fn mcp_handler(sse: bool) -> impl Fn(&Recorded) -> Reply + Send + Sync + 'static {
    move |req| {
        let payload = match req.method() {
            "initialize" => {
                let mut reply = Reply::json(rpc_result(
                    req,
                    json!({ "protocolVersion": "2025-11-25", "capabilities": {} }),
                ));
                reply.headers.push(("Mcp-Session-Id", SESSION));
                return reply;
            }
            "notifications/initialized" => {
                let mut reply = Reply::json(json!(null));
                reply.status = 202;
                reply.body = String::new();
                return reply;
            }
            "tools/list" => rpc_result(req, json!({ "tools": [{ "name": "echo" }] })),
            "tools/call" => rpc_result(
                req,
                json!({
                    "name": req.body["params"]["name"],
                    "content": [{ "type": "text", "text": req.body["params"]["arguments"]["text"] }],
                }),
            ),
            "slow" => {
                let mut reply = Reply::json(rpc_result(req, json!({})));
                reply.delay = Duration::from_secs(5);
                return reply;
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": req.body["id"],
                "error": { "code": -32601, "message": "Method not found" },
            }),
        };
        if sse {
            let note =
                json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": {} });
            Reply {
                content_type: "text/event-stream",
                body: format!(
                    "event: message\ndata: {note}\n\n: ping\n\nevent: message\ndata: {payload}\n\n"
                ),
                keep_open: true,
                ..Reply::json(payload)
            }
        } else {
            Reply::json(payload)
        }
    }
}

fn http_request(endpoint: &str, method: &str) -> McpRequest {
    McpRequest {
        transport: McpTransport::StreamableHttp {
            endpoint: endpoint.to_string(),
            headers: BTreeMap::from([("x-smoke".to_string(), "yes".to_string())]),
            protocol_version: None,
        },
        method: method.to_string(),
        tool: None,
        params: None,
        session_id: None,
        timeout_ms: 5_000,
    }
}

async fn run(req: McpRequest) -> Result<StepResponse, SmokeyError> {
    McpDriver::new().execute(&StepRequest::Mcp(req)).await
}

fn methods(log: &Log) -> Vec<String> {
    log.lock()
        .unwrap()
        .iter()
        .map(|r| r.method().to_string())
        .collect()
}

#[tokio::test]
async fn http_handshake_propagates_session_and_headers() {
    let (endpoint, log) = spawn_server(mcp_handler(false)).await;
    let resp = run(http_request(&endpoint, "tools/list")).await.unwrap();

    assert_eq!(resp.status, Some(200));
    assert_eq!(resp.mcp_session_id.as_deref(), Some(SESSION));
    assert_eq!(resp.json.unwrap()["result"]["tools"][0]["name"], "echo");
    assert_eq!(
        methods(&log),
        ["initialize", "notifications/initialized", "tools/list"]
    );

    let recorded = log.lock().unwrap().clone();
    for (i, req) in recorded.iter().enumerate() {
        assert_eq!(req.body["jsonrpc"], "2.0");
        assert_eq!(req.headers["accept"], "application/json, text/event-stream");
        assert_eq!(req.headers["content-type"], "application/json");
        assert_eq!(req.headers["mcp-protocol-version"], "2025-11-25");
        assert_eq!(req.headers["x-smoke"], "yes");
        let session = req.headers.get("mcp-session-id").map(String::as_str);
        assert_eq!(session, (i > 0).then_some(SESSION));
    }
    assert!(recorded[1].body.get("id").is_none());
    assert!(recorded[2].body["id"].as_u64() > recorded[0].body["id"].as_u64());
}

#[tokio::test]
async fn http_tools_call_wraps_tool_and_params() {
    let (endpoint, log) = spawn_server(mcp_handler(false)).await;
    let mut req = http_request(&endpoint, "tools/call");
    req.tool = Some("echo".to_string());
    req.params = Some(json!({ "text": "hi" }));
    let resp = run(req).await.unwrap();

    let sent = log.lock().unwrap()[2].body["params"].clone();
    assert_eq!(
        sent,
        json!({ "name": "echo", "arguments": { "text": "hi" } })
    );
    let json = resp.json.unwrap();
    assert_eq!(json["result"]["name"], "echo");
    assert_eq!(json["result"]["content"][0]["text"], "hi");
}

#[tokio::test]
async fn http_sse_returns_first_matching_response_frame() {
    let (endpoint, log) = spawn_server(mcp_handler(true)).await;
    let mut req = http_request(&endpoint, "tools/list");
    req.transport = McpTransport::StreamableHttp {
        endpoint,
        headers: BTreeMap::new(),
        protocol_version: Some("2025-06-18".to_string()),
    };
    let started = Instant::now();
    let resp = run(req).await.unwrap();

    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(resp.headers["content-type"], "text/event-stream");
    assert_eq!(resp.json.unwrap()["result"]["tools"][0]["name"], "echo");
    assert!(resp.body.contains("notifications/progress"));
    let recorded = log.lock().unwrap().clone();
    assert!(
        recorded
            .iter()
            .all(|r| r.headers["mcp-protocol-version"] == "2025-06-18")
    );
}

#[tokio::test]
async fn http_existing_session_skips_handshake() {
    let (endpoint, log) = spawn_server(mcp_handler(false)).await;
    let mut req = http_request(&endpoint, "tools/list");
    req.session_id = Some("given".to_string());
    let resp = run(req).await.unwrap();

    assert_eq!(methods(&log), ["tools/list"]);
    assert_eq!(log.lock().unwrap()[0].headers["mcp-session-id"], "given");
    assert_eq!(resp.mcp_session_id.as_deref(), Some("given"));
}

#[tokio::test]
async fn http_initialize_returns_session_without_handshake() {
    let (endpoint, log) = spawn_server(mcp_handler(false)).await;
    let resp = run(http_request(&endpoint, "initialize")).await.unwrap();

    assert_eq!(methods(&log), ["initialize"]);
    assert_eq!(resp.mcp_session_id.as_deref(), Some(SESSION));
    assert_eq!(
        resp.json.unwrap()["result"]["protocolVersion"],
        "2025-11-25"
    );
}

#[tokio::test]
async fn http_jsonrpc_error_is_returned_as_response() {
    let (endpoint, _log) = spawn_server(mcp_handler(false)).await;
    let resp = run(http_request(&endpoint, "missing/method"))
        .await
        .unwrap();

    assert_eq!(resp.status, Some(200));
    assert_eq!(resp.json.unwrap()["error"]["code"], -32601);
}

#[tokio::test]
async fn http_timeout_is_enforced() {
    let (endpoint, _log) = spawn_server(mcp_handler(false)).await;
    let mut req = http_request(&endpoint, "slow");
    req.timeout_ms = 300;
    let started = Instant::now();
    let err = run(req).await.unwrap_err();

    assert!(matches!(
        err,
        SmokeyError::Timeout {
            timeout_ms: 300,
            ..
        }
    ));
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn http_failed_handshake_is_driver_error() {
    let (endpoint, _log) = spawn_server(|req| {
        Reply::json(json!({
            "jsonrpc": "2.0",
            "id": req.body["id"],
            "error": { "code": -32600, "message": "bad" },
        }))
    })
    .await;
    let err = run(http_request(&endpoint, "tools/list"))
        .await
        .unwrap_err();
    assert!(matches!(err, SmokeyError::Driver { driver: "mcp", .. }));
}

const STDIO_SERVER: &str = r#"
import json, sys, time
ready = False
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    method, mid = msg.get("method"), msg.get("id")
    sys.stderr.write("got " + method + "\n")
    sys.stderr.flush()
    if method == "notifications/initialized":
        ready = True
    if mid is None:
        continue
    if method == "initialize":
        res = {"protocolVersion": msg["params"]["protocolVersion"], "capabilities": {}}
    elif not ready:
        res = None
    elif method == "tools/list":
        print(json.dumps({"jsonrpc": "2.0", "method": "notifications/message", "params": {}}), flush=True)
        res = {"tools": [{"name": "echo"}]}
    elif method == "tools/call":
        res = {"name": msg["params"]["name"], "content": [{"type": "text", "text": msg["params"]["arguments"]["text"]}]}
    elif method == "slow":
        time.sleep(30)
        res = {}
    else:
        res = None
    if res is None:
        out = {"jsonrpc": "2.0", "id": mid, "error": {"code": -32601, "message": "unavailable"}}
    else:
        out = {"jsonrpc": "2.0", "id": mid, "result": res}
    print(json.dumps(out), flush=True)
"#;

fn python() -> String {
    ["python3", "python"]
        .into_iter()
        .find(|candidate| {
            std::process::Command::new(candidate)
                .arg("--version")
                .output()
                .is_ok_and(|out| out.status.success())
        })
        .expect("python3 or python must be on PATH for stdio MCP tests")
        .to_string()
}

fn stdio_request(method: &str) -> McpRequest {
    McpRequest {
        transport: McpTransport::Stdio {
            command: python(),
            args: vec!["-c".to_string(), STDIO_SERVER.to_string()],
            cwd: None,
            env: BTreeMap::new(),
        },
        method: method.to_string(),
        tool: None,
        params: None,
        session_id: None,
        timeout_ms: 10_000,
    }
}

#[tokio::test]
async fn stdio_handshake_and_tools_list() {
    let resp = run(stdio_request("tools/list")).await.unwrap();

    assert_eq!(resp.json.unwrap()["result"]["tools"][0]["name"], "echo");
    assert_eq!(resp.exit_code, Some(0));
    assert_eq!(resp.mcp_session_id, None);
    assert!(resp.stderr.contains("got initialize"));
    assert!(resp.stderr.contains("got notifications/initialized"));
    assert!(resp.body.contains("\"tools\""));
}

#[tokio::test]
async fn stdio_tools_call_wraps_tool_and_params() {
    let mut req = stdio_request("tools/call");
    req.tool = Some("echo".to_string());
    req.params = Some(json!({ "text": "hello" }));
    let json = run(req).await.unwrap().json.unwrap();

    assert_eq!(json["result"]["name"], "echo");
    assert_eq!(json["result"]["content"][0]["text"], "hello");
}

#[tokio::test]
async fn stdio_jsonrpc_error_is_returned_as_response() {
    let resp = run(stdio_request("missing/method")).await.unwrap();
    assert_eq!(resp.json.unwrap()["error"]["code"], -32601);
}

#[tokio::test]
async fn stdio_timeout_is_enforced() {
    let mut req = stdio_request("slow");
    req.timeout_ms = 1_500;
    let started = Instant::now();
    let err = run(req).await.unwrap_err();

    assert!(matches!(
        err,
        SmokeyError::Timeout {
            timeout_ms: 1_500,
            ..
        }
    ));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn stdio_spawn_failure_is_driver_error() {
    let mut req = stdio_request("tools/list");
    req.transport = McpTransport::Stdio {
        command: "smokey-definitely-missing-binary".to_string(),
        args: Vec::new(),
        cwd: None,
        env: BTreeMap::new(),
    };
    let err = run(req).await.unwrap_err();
    assert!(matches!(err, SmokeyError::Driver { driver: "mcp", .. }));
}
