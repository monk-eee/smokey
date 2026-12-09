use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::SmokeyError;

/// Supported HTTP request methods.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    Head,
    Post,
    Put,
    Patch,
    Delete,
    Options,
}

/// Optional HTTP authentication strategy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum HttpAuth {
    Bearer { token: String },
    Basic { username: String, password: String },
}

/// Request payload for HTTP calls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum HttpBody {
    Text(String),
    Json(Value),
}

/// Concrete, fully interpolated HTTP request executed by `drivers::http`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HttpRequest {
    pub method: HttpMethod,
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub query: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Option<HttpBody>,
    #[serde(default)]
    pub auth: Option<HttpAuth>,
    pub timeout_ms: u64,
    #[serde(default = "default_follow_redirects")]
    pub follow_redirects: bool,
}

fn default_follow_redirects() -> bool {
    true
}

/// Transport configuration for an MCP call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum McpTransport {
    StreamableHttp {
        endpoint: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
        #[serde(default)]
        protocol_version: Option<String>,
    },
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
}

/// Concrete, fully interpolated MCP JSON-RPC 2.0 request executed by `drivers::mcp`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpRequest {
    pub transport: McpTransport,
    pub method: String,
    #[serde(default)]
    pub tool: Option<String>,
    #[serde(default)]
    pub params: Option<Value>,
    #[serde(default)]
    pub session_id: Option<String>,
    pub timeout_ms: u64,
}

/// Concrete, fully interpolated CLI command executed by `drivers::exec`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecRequest {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub stdin: Option<String>,
    pub timeout_ms: u64,
}

/// Protocol-tagged request dispatched to a [`StepDriver`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "protocol", rename_all = "kebab-case")]
pub enum StepRequest {
    Http(HttpRequest),
    Mcp(McpRequest),
    Exec(ExecRequest),
}

/// Normalized response observed from any protocol driver.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StepResponse {
    pub status: Option<u16>,
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub stderr: String,
    #[serde(default)]
    pub json: Option<Value>,
    #[serde(default)]
    pub mcp_session_id: Option<String>,
    pub latency_ms: u64,
}

/// Protocol execution seam implemented by `drivers::http`, `drivers::mcp`, and `drivers::exec`.
#[async_trait]
pub trait StepDriver: Send + Sync {
    async fn execute(&self, request: &StepRequest) -> Result<StepResponse, SmokeyError>;
}

/// Optional FSTOP lifecycle hook declared on a profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FstopConfig {
    pub pack: String,
    #[serde(default)]
    pub scenario: Option<String>,
    #[serde(default)]
    pub slot: BTreeMap<String, String>,
    #[serde(default)]
    pub component: Option<String>,
    #[serde(default)]
    pub endpoint_var: Option<String>,
    /// Logical endpoint name to FSTOP component (or component.port).
    #[serde(default)]
    pub endpoints: BTreeMap<String, String>,
    #[serde(default)]
    pub teardown: bool,
    #[serde(default)]
    pub clean: bool,
    #[serde(default)]
    pub binary: Option<String>,
}

/// Configured executable and argument lists for a profile's lifecycle hook.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LifecycleConfig {
    pub command: String,
    pub up: Vec<String>,
    pub discover: Option<Vec<String>>,
    pub down: Option<Vec<String>>,
    #[serde(default)]
    pub endpoints: BTreeMap<String, String>,
    #[serde(default)]
    pub teardown: bool,
    #[serde(default)]
    pub clean: bool,
    /// Only legacy profiles use pack-relative execution and component variables.
    #[serde(skip)]
    pub legacy: Option<FstopConfig>,
}

impl LifecycleConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.command.trim().is_empty() {
            return Err("lifecycle.command is empty".into());
        }
        if self.clean && !self.teardown {
            return Err("lifecycle.clean requires teardown".into());
        }
        if self.teardown && self.down.is_none() {
            return Err("lifecycle.teardown requires down arguments".into());
        }
        Ok(())
    }
}

impl From<FstopConfig> for LifecycleConfig {
    fn from(cfg: FstopConfig) -> Self {
        let mut up = ["dev", "--up-only", "--pack", ".", "--json"]
            .map(String::from)
            .to_vec();
        if let Some(scenario) = &cfg.scenario {
            up.extend(["--scenario".into(), scenario.clone()]);
        }
        for (slot, alias) in &cfg.slot {
            up.extend(["--slot".into(), format!("{slot}={alias}")]);
        }
        Self {
            command: cfg.binary.clone().unwrap_or_else(|| "fstop".into()),
            up,
            discover: Some(
                ["env", "resources", "{project}", "--json"]
                    .map(String::from)
                    .to_vec(),
            ),
            down: Some(["down", "--pack", "."].map(String::from).to_vec()),
            endpoints: cfg.endpoints.clone(),
            teardown: cfg.teardown,
            clean: cfg.clean,
            legacy: Some(cfg),
        }
    }
}

/// Discovered lifecycle loopback endpoints mapped into Smokey profile variables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifecycleEndpoints {
    pub project: String,
    pub endpoints: BTreeMap<String, String>,
    #[serde(default)]
    pub seeded: Option<bool>,
}

/// Environment lifecycle seam implemented by `drivers::lifecycle`.
#[async_trait]
pub trait EnvironmentLifecycle: Send + Sync {
    async fn bring_up(&self, cfg: &LifecycleConfig) -> Result<LifecycleEndpoints, SmokeyError>;
    async fn tear_down(&self, project: &str, cfg: &LifecycleConfig) -> Result<(), SmokeyError>;
}
