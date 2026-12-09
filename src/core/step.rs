//! Single-step execution: rendering, bounded retries or polling, and redacted diagnostics.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::Value;
use tokio::time::Instant;

use super::assert::{AssertionFailure, AssertionResult, evaluate_all, extract};
use super::expand::{ResolvedStep, Scope, interpolate_as, join_url};
use super::hash::sha256_hex;
use super::redact::{REDACTED, Redactor};
use super::report::{AttemptTrace, FailureContext, Outcome, StepReport};
use super::schema::{Action, Expect};
use crate::driver::{
    ExecRequest, HttpBody, HttpRequest, McpRequest, McpTransport, StepDriver, StepRequest,
    StepResponse,
};
use crate::error::SmokeyError;

/// Maximum characters kept per diagnostic field (applied after redaction).
const MAX_DIAGNOSTIC_CHARS: usize = 512;

/// Response headers always masked in diagnostics, even when not registered as secrets.
const SENSITIVE_HEADERS: [&str; 6] = [
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "x-api-key",
    "mcp-session-id",
];

/// Everything observed during one attempt.
struct AttemptOutcome {
    request: Option<StepRequest>,
    response: Option<StepResponse>,
    assertions: Vec<AssertionResult>,
    failures: Vec<AssertionFailure>,
    values: Option<BTreeMap<String, Value>>,
    retryable: bool,
    /// The driver failed or timed out before producing a response.
    transport_error: bool,
}

pub(super) fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Runs a step under its retry or poll policy, returning its report and extracted values.
pub(super) async fn run_step(
    step: &ResolvedStep,
    scope: &Scope<'_>,
    driver: &dyn StepDriver,
    redactor: &Redactor,
) -> (StepReport, Option<BTreeMap<String, Value>>) {
    let started = Instant::now();
    let deadline = step
        .poll
        .map(|poll| started + Duration::from_millis(poll.timeout_ms));
    let mut report = StepReport::new(step.id.clone(), Outcome::Failed);
    let mut values = None;
    loop {
        let budget = deadline.map_or(step.timeout_ms, |deadline| {
            step.timeout_ms
                .min(millis(deadline.saturating_duration_since(Instant::now())))
        });
        // Sleeping can overshoot the poll deadline; never start an attempt with no budget.
        if let Some(poll) = step.poll
            && budget == 0
            && report.attempts > 0
        {
            poll_exhausted(&mut report, poll.timeout_ms, redactor);
            break;
        }
        report.attempts += 1;
        let outcome = attempt(step, scope, driver, budget).await;
        record(&mut report, &outcome, started, redactor);
        if outcome.failures.is_empty() {
            report.outcome = Outcome::Passed;
            values = outcome.values;
            break;
        }
        if !outcome.retryable {
            break;
        }
        let wait = match (step.poll, deadline) {
            (Some(poll), Some(deadline)) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining <= Duration::from_millis(poll.interval_ms) {
                    poll_exhausted(&mut report, poll.timeout_ms, redactor);
                    break;
                }
                poll.interval_ms
            }
            _ if report.attempts >= step.retries.attempts.max(1) => break,
            _ if !step
                .retries
                .should_retry(outcome.transport_error, report.status) =>
            {
                break;
            }
            _ => step.retries.backoff_ms,
        };
        if wait > 0 {
            tokio::time::sleep(Duration::from_millis(wait)).await;
        }
    }
    report.duration_ms = millis(started.elapsed());
    (report, values)
}

fn poll_exhausted(report: &mut StepReport, timeout_ms: u64, redactor: &Redactor) {
    let failure = AssertionFailure::new(
        "poll",
        format!("all expectations to pass within {timeout_ms} ms"),
        format!("still failing after {} attempts", report.attempts),
    );
    report.failures.push(sanitize(&failure, redactor));
}

async fn attempt(
    step: &ResolvedStep,
    scope: &Scope<'_>,
    driver: &dyn StepDriver,
    timeout_ms: u64,
) -> AttemptOutcome {
    let error =
        |check: &str, err: SmokeyError| AssertionFailure::new(check, "success", err.to_string());
    let mut outcome = AttemptOutcome {
        request: None,
        response: None,
        assertions: Vec::new(),
        failures: Vec::new(),
        values: None,
        retryable: true,
        transport_error: false,
    };
    let (request, expect) = match render(step, scope, timeout_ms) {
        Ok(rendered) => rendered,
        Err(err) => {
            outcome.failures.push(error("template", err));
            outcome.retryable = false;
            return outcome;
        }
    };
    let result =
        tokio::time::timeout(Duration::from_millis(timeout_ms), driver.execute(&request)).await;
    outcome.request = Some(request);
    let response = match result {
        Err(_) => {
            let err = SmokeyError::Timeout {
                step: step.id.clone(),
                timeout_ms,
            };
            outcome.failures.push(error("timeout", err));
            outcome.transport_error = true;
            return outcome;
        }
        Ok(Err(err)) => {
            outcome.failures.push(error("driver", err));
            outcome.transport_error = true;
            return outcome;
        }
        Ok(Ok(response)) => response,
    };
    outcome.assertions = evaluate_all(&expect, &response);
    outcome.failures = outcome
        .assertions
        .iter()
        .filter(|result| !result.passed)
        .map(|result| AssertionFailure::new(&result.check, &result.expected, &result.observed))
        .collect();
    if outcome.failures.is_empty() {
        match extract(&step.extract, &response) {
            Ok(values) => outcome.values = Some(values),
            Err(failure) => outcome.failures.push(failure),
        }
    }
    outcome.response = Some(response);
    outcome
}

/// Copies the latest attempt into the report (sanitized) and appends it to the trace.
fn record(
    report: &mut StepReport,
    outcome: &AttemptOutcome,
    started: Instant,
    redactor: &Redactor,
) {
    let failures: Vec<AssertionFailure> = outcome
        .failures
        .iter()
        .map(|failure| sanitize(failure, redactor))
        .collect();
    let response = outcome.response.as_ref();
    report.request = outcome
        .request
        .as_ref()
        .map(|request| clean(&request_summary(request), redactor));
    report.status = response.and_then(|response| response.status);
    report.exit_code = response.and_then(|response| response.exit_code);
    report.latency_ms = response.map(|response| response.latency_ms);
    // Digest the redacted body so a receipt can never confirm a guessed secret value.
    report.body_sha256 =
        response.map(|response| sha256_hex(redactor.scrub(&response.body).as_bytes()));
    report.assertions = outcome
        .assertions
        .iter()
        .map(|result| AssertionResult {
            check: clean(&result.check, redactor),
            passed: result.passed,
            expected: clean(&result.expected, redactor),
            observed: clean(&result.observed, redactor),
        })
        .collect();
    report.context = response
        .filter(|_| !failures.is_empty())
        .map(|response| failure_context(response, redactor));
    report.trace.push(AttemptTrace {
        attempt: report.attempts,
        elapsed_ms: millis(started.elapsed()),
        latency_ms: report.latency_ms,
        status: report.status,
        exit_code: report.exit_code,
        passed: failures.is_empty(),
        failures: failures.clone(),
    });
    report.failures = failures;
}

fn failure_context(response: &StepResponse, redactor: &Redactor) -> FailureContext {
    let headers = response
        .headers
        .iter()
        .map(|(name, value)| {
            let sensitive = SENSITIVE_HEADERS
                .iter()
                .any(|header| header.eq_ignore_ascii_case(name));
            let value = if sensitive {
                REDACTED.to_string()
            } else {
                clean(value, redactor)
            };
            (clean(name, redactor), value)
        })
        .collect();
    let body = if response.body.is_empty() {
        &response.stderr
    } else {
        &response.body
    };
    FailureContext {
        headers,
        body_snippet: clean(body, redactor),
    }
}

/// Interpolates the step's action and expectations into a concrete driver request.
fn render(
    step: &ResolvedStep,
    scope: &Scope<'_>,
    timeout_ms: u64,
) -> Result<(StepRequest, Expect), SmokeyError> {
    let resolve = |expr: &str| scope.resolve(expr);
    let action = interpolate_as(&step.action, &resolve)?;
    let expect = interpolate_as(&step.expect, &resolve)?;
    let missing = |what: &str| SmokeyError::Template(format!("step '{}' has no {what}", step.id));
    let request = match action {
        Action::Http(http) => StepRequest::Http(HttpRequest {
            method: http.method,
            url: join_url(
                &http.url.ok_or_else(|| missing("url"))?,
                http.path.as_deref(),
            ),
            headers: http.headers,
            query: http.query,
            body: http
                .json
                .map(HttpBody::Json)
                .or(http.body.map(HttpBody::Text)),
            auth: http.auth,
            timeout_ms,
            follow_redirects: http.follow_redirects.unwrap_or(true),
        }),
        Action::Mcp(mcp) => StepRequest::Mcp(McpRequest {
            transport: match mcp.transport.ok_or_else(|| missing("transport"))? {
                McpTransport::StreamableHttp {
                    endpoint,
                    headers,
                    protocol_version,
                } => McpTransport::StreamableHttp {
                    endpoint: join_url(&endpoint, mcp.path.as_deref()),
                    headers,
                    protocol_version,
                },
                stdio => stdio,
            },
            method: mcp.method,
            tool: mcp.tool,
            params: mcp.params,
            session_id: mcp.session_id,
            timeout_ms,
        }),
        Action::Exec(exec) => StepRequest::Exec(ExecRequest {
            command: exec.command,
            args: exec.args,
            cwd: exec.cwd,
            env: exec.env,
            stdin: exec.stdin,
            timeout_ms,
        }),
    };
    Ok((request, expect))
}

/// `METHOD origin`: never paths, query strings, user-info, arguments, or bodies.
fn request_summary(request: &StepRequest) -> String {
    match request {
        StepRequest::Http(http) => {
            let method = format!("{:?}", http.method).to_ascii_uppercase();
            format!("{method} {}", url_target(&http.url, false))
        }
        StepRequest::Mcp(mcp) => {
            let target = match &mcp.transport {
                McpTransport::StreamableHttp { endpoint, .. } => url_target(endpoint, false),
                McpTransport::Stdio { command, .. } => format!("stdio:{command}"),
            };
            match &mcp.tool {
                Some(tool) => format!("MCP {} {tool} {target}", mcp.method),
                None => format!("MCP {} {target}", mcp.method),
            }
        }
        StepRequest::Exec(exec) => format!("EXEC {}", exec.command),
    }
}

/// Strips user-info, query, and fragment from `url`; drops the path too unless `with_path`.
pub(super) fn url_target(url: &str, with_path: bool) -> String {
    let url = url.split(['?', '#']).next().unwrap_or_default();
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let path = if with_path { path } else { "" };
    format!("{scheme}://{host}{path}")
}

/// Redacts before truncating so a cut can never expose a partial secret.
pub(super) fn clean(text: &str, redactor: &Redactor) -> String {
    let scrubbed = redactor.scrub(text);
    match scrubbed.char_indices().nth(MAX_DIAGNOSTIC_CHARS) {
        Some((cut, _)) => format!("{}... (truncated)", &scrubbed[..cut]),
        None => scrubbed,
    }
}

fn sanitize(failure: &AssertionFailure, redactor: &Redactor) -> AssertionFailure {
    AssertionFailure::new(
        clean(&failure.check, redactor),
        clean(&failure.expected, redactor),
        clean(&failure.observed, redactor),
    )
}

#[cfg(test)]
mod tests {
    use super::url_target;

    #[test]
    fn url_target_strips_credentials_query_and_fragment() {
        let url = "https://user:pw@api.test:8443/v1/items?token=x#frag";
        assert_eq!(url_target(url, true), "https://api.test:8443/v1/items");
        assert_eq!(url_target(url, false), "https://api.test:8443");
        assert_eq!(url_target("relative/path?q=1", true), "relative/path");
    }
}
