use std::{collections::BTreeMap, time::Duration};

use serde_json::json;
use smokey::{
    driver::{ExecRequest, HttpAuth, HttpBody, HttpMethod, HttpRequest, StepDriver, StepRequest},
    drivers::{exec::ExecDriver, http::HttpDriver},
    error::SmokeyError,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};

async fn listener() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").await.unwrap()
}

fn http(server: &TcpListener) -> HttpRequest {
    HttpRequest {
        method: HttpMethod::Get,
        url: format!("http://{}/test", server.local_addr().unwrap()),
        headers: BTreeMap::new(),
        query: BTreeMap::new(),
        body: None,
        auth: None,
        timeout_ms: 5000,
        follow_redirects: true,
    }
}

struct Received {
    line: String,
    headers: BTreeMap<String, String>,
    body: String,
}

async fn receive(server: &TcpListener) -> (TcpStream, Received) {
    let (mut socket, _) = server.accept().await.unwrap();
    let mut reader = BufReader::new(&mut socket);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    let mut headers = BTreeMap::new();
    loop {
        let mut header = String::new();
        assert_ne!(reader.read_line(&mut header).await.unwrap(), 0);
        if header == "\r\n" {
            break;
        }
        let (key, value) = header.split_once(':').unwrap();
        headers.insert(key.to_ascii_lowercase(), value.trim().to_owned());
    }
    let mut bytes = vec![
        0;
        headers
            .get("content-length")
            .map_or(0, |v| v.parse().unwrap())
    ];
    reader.read_exact(&mut bytes).await.unwrap();
    let body = String::from_utf8(bytes).unwrap();
    (
        socket,
        Received {
            line,
            headers,
            body,
        },
    )
}

#[tokio::test]
async fn http_methods_payloads_auth_and_response() {
    use HttpMethod::*;
    let driver = HttpDriver::new();
    for (method, name) in [
        (Get, "GET"),
        (Post, "POST"),
        (Put, "PUT"),
        (Head, "HEAD"),
        (Delete, "DELETE"),
        (Patch, "PATCH"),
        (Options, "OPTIONS"),
    ] {
        let server = listener().await;
        let mut req = http(&server);
        req.method = method;
        req.query.insert("q".into(), "x & y".into());
        req.headers.insert("X-Smoke".into(), "custom".into());
        req.auth = Some(if method == Post {
            HttpAuth::Basic {
                username: "u".into(),
                password: "p".into(),
            }
        } else {
            HttpAuth::Bearer {
                token: "fixture".into(),
            }
        });
        req.body = match method {
            Post => Some(HttpBody::Json(json!({"sample": 1}))),
            Put => Some(HttpBody::Text("plain text".into())),
            _ => None,
        };
        let responder = tokio::spawn(async move {
            let (mut socket, received) = receive(&server).await;
            sleep(Duration::from_millis(15)).await;
            socket.write_all(b"HTTP/1.1 200 OK\r\nX-MiXeD: ok\r\nContent-Length: 4\r\nConnection: close\r\n\r\n").await.unwrap();
            if method != Head {
                socket.write_all(b"true").await.unwrap();
            }
            received
        });
        let response = driver.execute(&StepRequest::Http(req)).await.unwrap();
        let received = responder.await.unwrap();
        assert_eq!(
            received.line,
            format!("{name} /test?q=x+%26+y HTTP/1.1\r\n")
        );
        assert_eq!(received.headers["x-smoke"], "custom");
        if method == Post {
            assert_eq!(received.headers["authorization"], "Basic dTpw");
            assert_eq!(received.headers["content-type"], "application/json");
            assert_eq!(received.body, r#"{"sample":1}"#);
        } else {
            assert_eq!(received.headers["authorization"], "Bearer fixture");
        }
        if method == Put {
            assert_eq!(received.body, "plain text");
        }
        assert_eq!(response.status, Some(200));
        assert_eq!(response.headers["x-mixed"], "ok");
        assert!(response.latency_ms >= 15);
        if method != Head {
            assert_eq!(response.body, "true");
            assert_eq!(response.json, Some(json!(true)));
        }
    }
}

#[tokio::test]
async fn http_redirect_policy_is_per_step() {
    let driver = HttpDriver::new();
    for follow in [false, true, false] {
        let server = listener().await;
        let mut req = http(&server);
        req.follow_redirects = follow;
        let responder = tokio::spawn(async move {
            let (mut socket, _) = receive(&server).await;
            socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: /end\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
            if follow {
                let (mut socket, received) = receive(&server).await;
                assert_eq!(received.line, "GET /end HTTP/1.1\r\n");
                socket
                    .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 4\r\n\r\ngone")
                    .await
                    .unwrap();
            }
        });
        let response = driver.execute(&StepRequest::Http(req)).await.unwrap();
        assert_eq!(response.status, Some(if follow { 404 } else { 302 }));
        assert_eq!(response.body, if follow { "gone" } else { "" });
        assert_eq!(response.json, None);
        responder.await.unwrap();
    }
}

#[tokio::test]
async fn http_timeout_includes_body_and_distinguishes_connection_refusal() {
    let driver = HttpDriver::new();
    let server = listener().await;
    let mut req = http(&server);
    req.timeout_ms = 200;
    let responder = tokio::spawn(async move {
        let (mut socket, _) = receive(&server).await;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n")
            .await
            .unwrap();
        socket
    });
    assert!(matches!(
        driver.execute(&StepRequest::Http(req.clone())).await,
        Err(SmokeyError::Timeout {
            timeout_ms: 200,
            ..
        })
    ));
    drop(
        timeout(Duration::from_secs(5), responder)
            .await
            .unwrap()
            .unwrap(),
    );
    req.timeout_ms = 5000;
    assert!(matches!(
        driver.execute(&StepRequest::Http(req)).await,
        Err(SmokeyError::Driver { driver: "http", .. })
    ));
}

fn python(script: &str) -> ExecRequest {
    ExecRequest {
        command: if cfg!(windows) { "python" } else { "python3" }.into(),
        args: vec!["-c".into(), script.into()],
        cwd: None,
        env: BTreeMap::new(),
        stdin: None,
        timeout_ms: 5000,
    }
}

#[tokio::test]
async fn exec_pumps_pipes_concurrently_and_preserves_arguments() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("marker"), "cwd").unwrap();
    let mut req = python(
        "import sys, os, json, time\nsys.stderr.write('e' * 262144); sys.stderr.flush()\ntime.sleep(0.02)\nprint(json.dumps([len(sys.stdin.read()), os.environ['SMOKE_TEST'], sys.argv[1], open('marker').read()]))",
    );
    req.cwd = Some(dir.path().to_str().unwrap().into());
    req.args.push("$VAR & two words".into());
    req.env.insert("SMOKE_TEST".into(), "injected".into());
    req.stdin = Some("x".repeat(262144));
    let output = ExecDriver.execute(&StepRequest::Exec(req)).await.unwrap();
    assert_eq!(output.exit_code, Some(0));
    let expected = json!([262144, "injected", "$VAR & two words", "cwd"]);
    assert_eq!(output.json, Some(expected.clone()));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&output.body).unwrap(),
        expected
    );
    assert_eq!(output.stderr, "e".repeat(262144));
    assert!(output.latency_ms >= 20);
}

#[tokio::test]
async fn exec_nonzero_exit_is_an_observation() {
    let req = python("import sys\nprint('not JSON'); sys.stderr.write('failed'); sys.exit(7)");
    let output = ExecDriver.execute(&StepRequest::Exec(req)).await.unwrap();
    assert_eq!(output.exit_code, Some(7));
    assert_eq!(output.body.trim_end(), "not JSON");
    assert_eq!(output.stderr, "failed");
    assert_eq!(output.json, None);
}

#[tokio::test]
async fn exec_timeout_kills_child_even_with_blocked_stdin() {
    let server = listener().await;
    let mut req = python(
        "import socket, sys, time\ns = socket.create_connection(('127.0.0.1', int(sys.argv[1])))\ntime.sleep(30)",
    );
    req.args
        .push(server.local_addr().unwrap().port().to_string());
    req.stdin = Some("x".repeat(262144));
    req.timeout_ms = 1500;
    let result = ExecDriver.execute(&StepRequest::Exec(req)).await;
    assert!(matches!(
        result,
        Err(SmokeyError::Timeout {
            timeout_ms: 1500,
            ..
        })
    ));
    // Killing the socket owner produces EOF or a connection reset, depending on OS.
    timeout(Duration::from_secs(3), async {
        let (mut socket, _) = server.accept().await.unwrap();
        match socket.read(&mut [0]).await {
            Ok(n) => assert_eq!(n, 0),
            Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset),
        }
    })
    .await
    .unwrap();
}
