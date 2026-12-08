pub mod core;
pub mod driver;
pub mod drivers;
pub mod error;

pub use core::SUITE_API_VERSION;
pub use driver::{
    EnvironmentLifecycle, ExecRequest, FstopConfig, HttpAuth, HttpBody, HttpMethod, HttpRequest,
    LifecycleEndpoints, McpRequest, McpTransport, StepDriver, StepRequest, StepResponse,
};
pub use error::SmokeyError;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_request_roundtrips_json() {
        let req = StepRequest::Http(HttpRequest {
            method: HttpMethod::Get,
            url: "http://127.0.0.1:8080/health".to_string(),
            headers: Default::default(),
            query: Default::default(),
            body: None,
            auth: None,
            timeout_ms: 5_000,
            follow_redirects: true,
        });
        let encoded = serde_json::to_string(&req).expect("serialize");
        let decoded: StepRequest = serde_json::from_str(&encoded).expect("deserialize");
        assert_eq!(req, decoded);
    }
}
