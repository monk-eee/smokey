use std::time::{Duration, Instant};

use async_trait::async_trait;
use reqwest::{Client, Method, redirect::Policy};

use crate::driver::{HttpAuth, HttpBody, HttpMethod, StepDriver, StepRequest, StepResponse};
use crate::error::SmokeyError;

/// HTTP protocol driver for Smokey.
#[derive(Debug)]
pub struct HttpDriver {
    following: Result<Client, reqwest::Error>,
    no_redirect: Result<Client, reqwest::Error>,
}

impl HttpDriver {
    pub fn new() -> Self {
        Self {
            following: Client::builder().build(),
            no_redirect: Client::builder().redirect(Policy::none()).build(),
        }
    }
}

impl Default for HttpDriver {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl StepDriver for HttpDriver {
    async fn execute(&self, request: &StepRequest) -> Result<StepResponse, SmokeyError> {
        let StepRequest::Http(req) = request else {
            return Err(SmokeyError::Driver {
                driver: "http",
                message: "received non-HTTP step request".to_string(),
            });
        };
        let client = if req.follow_redirects {
            &self.following
        } else {
            &self.no_redirect
        }
        .as_ref()
        .map_err(|error| SmokeyError::Driver {
            driver: "http",
            message: error.to_string(),
        })?;
        let method = match req.method {
            HttpMethod::Get => Method::GET,
            HttpMethod::Head => Method::HEAD,
            HttpMethod::Post => Method::POST,
            HttpMethod::Put => Method::PUT,
            HttpMethod::Patch => Method::PATCH,
            HttpMethod::Delete => Method::DELETE,
            HttpMethod::Options => Method::OPTIONS,
        };
        let mut builder = client
            .request(method, &req.url)
            .query(&req.query)
            .timeout(Duration::from_millis(req.timeout_ms));
        for (name, value) in &req.headers {
            builder = builder.header(name, value);
        }
        builder = match &req.auth {
            Some(HttpAuth::Bearer { token }) => builder.bearer_auth(token),
            Some(HttpAuth::Basic { username, password }) => {
                builder.basic_auth(username, Some(password))
            }
            None => builder,
        };
        builder = match &req.body {
            Some(HttpBody::Text(text)) => builder.body(text.clone()),
            Some(HttpBody::Json(value)) => builder.json(value),
            None => builder,
        };
        let map_error = |error: reqwest::Error| {
            if error.is_timeout() {
                SmokeyError::Timeout {
                    step: "http".into(),
                    timeout_ms: req.timeout_ms,
                }
            } else {
                SmokeyError::Driver {
                    driver: "http",
                    message: error.without_url().to_string(),
                }
            }
        };
        let start = Instant::now();
        let response = builder.send().await.map_err(map_error)?;
        let status = Some(response.status().as_u16());
        let mut headers = std::collections::BTreeMap::new();
        for (name, value) in response.headers() {
            let value = std::str::from_utf8(value.as_bytes()).map_err(|_| SmokeyError::Driver {
                driver: "http",
                message: "response header is not UTF-8".into(),
            })?;
            headers
                .entry(name.as_str().to_owned())
                .and_modify(|previous: &mut String| {
                    previous.push('\n');
                    previous.push_str(value);
                })
                .or_insert_with(|| value.to_owned());
        }
        let bytes = response.bytes().await.map_err(map_error)?;
        let latency_ms = start.elapsed().as_millis() as u64;
        let body = std::str::from_utf8(&bytes)
            .map_err(|_| SmokeyError::Driver {
                driver: "http",
                message: "response body is not UTF-8".into(),
            })?
            .to_owned();
        Ok(StepResponse {
            status,
            headers,
            json: serde_json::from_str(&body).ok(),
            body,
            latency_ms,
            ..Default::default()
        })
    }
}
