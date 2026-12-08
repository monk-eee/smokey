use async_trait::async_trait;

use crate::driver::{StepDriver, StepRequest, StepResponse};
use crate::error::SmokeyError;

/// CLI command execution driver for Smokey.
#[derive(Debug, Default)]
pub struct ExecDriver;

#[async_trait]
impl StepDriver for ExecDriver {
    async fn execute(&self, request: &StepRequest) -> Result<StepResponse, SmokeyError> {
        match request {
            StepRequest::Exec(_) => Err(SmokeyError::Driver {
                driver: "exec",
                message: "CLI exec driver implementation pending Track B (ADR-0004)".to_string(),
            }),
            _ => Err(SmokeyError::Driver {
                driver: "exec",
                message: "received non-exec step request".to_string(),
            }),
        }
    }
}
