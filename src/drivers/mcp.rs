use async_trait::async_trait;

use crate::driver::{StepDriver, StepRequest, StepResponse};
use crate::error::SmokeyError;

/// MCP (Streamable HTTP and stdio) protocol driver for Smokey.
#[derive(Debug, Default)]
pub struct McpDriver;

#[async_trait]
impl StepDriver for McpDriver {
    async fn execute(&self, request: &StepRequest) -> Result<StepResponse, SmokeyError> {
        match request {
            StepRequest::Mcp(_) => Err(SmokeyError::Driver {
                driver: "mcp",
                message: "MCP driver implementation pending Track C (ADR-0004)".to_string(),
            }),
            _ => Err(SmokeyError::Driver {
                driver: "mcp",
                message: "received non-MCP step request".to_string(),
            }),
        }
    }
}
