use async_trait::async_trait;

use crate::driver::{StepDriver, StepRequest, StepResponse};
use crate::error::SmokeyError;

/// HTTP protocol driver for Smokey.
#[derive(Debug, Default)]
pub struct HttpDriver {
    _client: reqwest::Client,
}

impl HttpDriver {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl StepDriver for HttpDriver {
    async fn execute(&self, request: &StepRequest) -> Result<StepResponse, SmokeyError> {
        match request {
            StepRequest::Http(_) => Err(SmokeyError::Driver {
                driver: "http",
                message: "HTTP driver implementation pending Track B (ADR-0004)".to_string(),
            }),
            _ => Err(SmokeyError::Driver {
                driver: "http",
                message: "received non-HTTP step request".to_string(),
            }),
        }
    }
}
