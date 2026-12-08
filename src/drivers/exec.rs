use std::{
    io,
    process::Stdio,
    time::{Duration, Instant},
};

use async_trait::async_trait;
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

use crate::driver::{StepDriver, StepRequest, StepResponse};
use crate::error::SmokeyError;

/// CLI command execution driver for Smokey.
#[derive(Debug, Default)]
pub struct ExecDriver;

#[async_trait]
impl StepDriver for ExecDriver {
    async fn execute(&self, request: &StepRequest) -> Result<StepResponse, SmokeyError> {
        let StepRequest::Exec(req) = request else {
            return Err(SmokeyError::Driver {
                driver: "exec",
                message: "received non-exec step request".to_string(),
            });
        };
        let mut cmd = Command::new(&req.command);
        cmd.args(&req.args)
            .envs(&req.env)
            .stdin(if req.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(cwd) = &req.cwd {
            cmd.current_dir(cwd);
        }
        let start = Instant::now();
        let output = timeout(Duration::from_millis(req.timeout_ms), async {
            let mut child = cmd.spawn()?;
            let stdin = child.stdin.take();
            let write = async move {
                if let Some(input) = &req.stdin {
                    let mut pipe =
                        stdin.ok_or_else(|| io::Error::other("missing child stdin pipe"))?;
                    pipe.write_all(input.as_bytes()).await?;
                }
                Ok(())
            };
            // Drain output while feeding stdin: either pipe can fill first.
            let (output, ()) = tokio::try_join!(child.wait_with_output(), write)?;
            Ok::<_, io::Error>(output)
        })
        .await
        .map_err(|_| SmokeyError::Timeout {
            step: "exec".into(),
            timeout_ms: req.timeout_ms,
        })??;
        let latency_ms = start.elapsed().as_millis() as u64;
        let decode = |bytes, stream| {
            String::from_utf8(bytes).map_err(|_| SmokeyError::Driver {
                driver: "exec",
                message: format!("{stream} is not UTF-8"),
            })
        };
        let body = decode(output.stdout, "stdout")?;
        Ok(StepResponse {
            exit_code: output.status.code(),
            json: serde_json::from_str(&body).ok(),
            body,
            stderr: decode(output.stderr, "stderr")?,
            latency_ms,
            ..Default::default()
        })
    }
}
