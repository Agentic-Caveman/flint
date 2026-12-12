//! First-party HTTP operations belong here; no other production module constructs a client.

use crate::host::{AuthorizationRequest, PolicyDecision, PolicyEngine};
use flint_core::{ErrorCode, FlintError};
use futures_util::StreamExt;
use reqwest::header::LOCATION;
use std::time::Duration;
use url::Url;

pub const SUPPORTED_SCHEMES: &[&str] = &["http", "https"];
pub const RESPONSE_LIMIT_BYTES: u64 = 4 * 1024 * 1024;
pub const TRUNCATION_MARKER: &str =
    "\n...[Flint fetch response truncated at the configured limit]...\n";

pub struct FetchResponse {
    pub bytes: Vec<u8>,
    pub method: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub host: String,
    pub final_url: String,
    pub authorized_urls: Vec<String>,
    pub truncated: bool,
}

pub struct FetchRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
    pub head_only: bool,
}

pub async fn send(execution_id: &str, request: &FetchRequest, limit: u64, policy: &dyn PolicyEngine) -> Result<FetchResponse, FlintError> {
    send_with_options(execution_id, request, limit, policy, TransferOptions::default(), &mut TransferReport::default())
        .await.map(|(response, _)| response)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TransferOptions {
    pub follow_redirects: bool,
    pub explicit_method: bool,
    pub implicit_content_type: bool,
    pub collect_heads: bool,
}

impl Default for TransferOptions {
    fn default() -> Self {
        Self { follow_redirects: true, explicit_method: false, implicit_content_type: false, collect_heads: false }
    }
}

#[derive(Default)]
pub(crate) struct TransferReport {
    pub status: u16,
    pub content_type: String,
    pub size: usize,
    pub content_length: Option<u64>,
}

pub(crate) async fn send_with_options(
    execution_id: &str, request: &FetchRequest, limit: u64, policy: &dyn PolicyEngine,
    options: TransferOptions,
    report: &mut TransferReport,
) -> Result<(FetchResponse, Vec<u8>), FlintError> {
    let mut url = Url::parse(&request.url).map_err(|error| FlintError::new(ErrorCode::NetworkDenied, error.to_string()))?;
    let initial_origin = url.origin();
    // No ambient proxy. Every URL is validated and authorized here, and
    // redirects are followed by hand so each hop is re-authorized; honoring
    // HTTP_PROXY/HTTPS_PROXY from the host environment would send an
    // authorized request through an intermediary Flint never validated.
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build().map_err(network_error)?;
    let host = url.host_str().unwrap_or_default().to_string();
    let mut method = if request.head_only { reqwest::Method::HEAD } else {
        reqwest::Method::from_bytes(request.method.as_bytes())
            .map_err(|error| FlintError::new(ErrorCode::UnsupportedOption, format!("invalid HTTP method: {error}")))?
    };
    let mut body = request.body.clone();
    let mut authorized_urls = Vec::new();
    let mut heads = Vec::new();
    let started = std::time::Instant::now();
    for _ in 0..=10 {
        validate_url(&url)?;
        authorize(execution_id, &url, policy).await?;
        authorized_urls.push(url.as_str().to_string());
        let remaining = request.timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err(FlintError::new(ErrorCode::ExecutionFailed, "fetch request timed out")
                .construct("fetch").with_shell_exit_code(28));
        }
        let mut outbound = client.request(method.clone(), url.clone()).timeout(remaining);
        for (name, value) in &request.headers {
            if url.origin() != initial_origin && name.eq_ignore_ascii_case("cookie") { continue; }
            if body.is_none() && options.implicit_content_type && name.eq_ignore_ascii_case("content-type") { continue; }
            outbound = outbound.header(name.as_str(), value.as_str());
        }
        if let Some(bytes) = &body { outbound = outbound.body(bytes.clone()); }
        let response = outbound.send().await.map_err(network_error)?;
        report.status = response.status().as_u16();
        report.content_type = response.headers().get(reqwest::header::CONTENT_TYPE)
            .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
            .unwrap_or_default();
        report.content_length = response.content_length();
        report.size = 0;
        if options.collect_heads {
            append_response_head(&mut heads, &response);
        }
        if options.follow_redirects && matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            if let Some(location) = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .map(str::trim)
                .filter(|location| !location.is_empty())
            {
                if let Ok(target) = url.join(location) {
                    if !matches!(response.status().as_u16(), 307 | 308) {
                        if !options.explicit_method {
                            method = if request.head_only { reqwest::Method::HEAD } else { reqwest::Method::GET };
                        }
                        body = None;
                    }
                    url = target;
                    continue;
                }
            }
        }
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_string(),
                    String::from_utf8_lossy(value.as_bytes()).into_owned(),
                )
            })
            .collect();
        let mut bytes = Vec::new();
        let mut truncated = false;
        if !request.head_only {
            let mut stream = response.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|error| {
                    let timed_out = error.is_timeout();
                    let error = network_error(error);
                    if timed_out { error } else { error.with_shell_exit_code(18) }
                })?;
                let remaining = limit.saturating_sub(bytes.len() as u64);
                let take = usize::try_from(remaining).unwrap_or(usize::MAX);
                if chunk.len() > take {
                    bytes.extend_from_slice(&chunk[..take]);
                    report.size = bytes.len();
                    truncated = true;
                    break;
                }
                bytes.extend_from_slice(&chunk);
                report.size = bytes.len();
            }
        }
        return Ok((FetchResponse {
            bytes,
            method: if request.head_only { "HEAD".into() } else { request.method.clone() },
            status,
            headers,
            host,
            final_url: url.to_string(),
            authorized_urls,
            truncated,
        }, heads));
    }
    Err(FlintError::new(ErrorCode::ExecutionFailed, "redirect limit exceeded")
        .construct("fetch").with_shell_exit_code(47))
}

fn append_response_head(target: &mut Vec<u8>, response: &reqwest::Response) {
    let version = match response.version() {
        reqwest::Version::HTTP_09 => "0.9",
        reqwest::Version::HTTP_10 => "1.0",
        reqwest::Version::HTTP_2 => "2",
        reqwest::Version::HTTP_3 => "3",
        _ => "1.1",
    };
    let status = response.status();
    let reason = status.canonical_reason().unwrap_or_default();
    let status_line = if matches!(version, "2" | "3") {
        format!("HTTP/{version} {}\r\n", status.as_u16())
    } else {
        format!("HTTP/{version} {} {reason}\r\n", status.as_u16())
    };
    target.extend_from_slice(status_line.as_bytes());
    for (name, value) in response.headers() {
        target.extend_from_slice(name.as_str().as_bytes());
        target.extend_from_slice(b": ");
        target.extend_from_slice(value.as_bytes());
        target.extend_from_slice(b"\r\n");
    }
    target.extend_from_slice(b"\r\n");
}

fn validate_url(url: &Url) -> Result<(), FlintError> {
    if !SUPPORTED_SCHEMES.contains(&url.scheme()) { return Err(FlintError::new(ErrorCode::NetworkDenied, "fetch supports only http and https")); }
    if !url.username().is_empty() || url.password().is_some() { return Err(FlintError::new(ErrorCode::NetworkDenied, "URL user-info credentials are forbidden")); }
    if url.host_str().is_none() { return Err(FlintError::new(ErrorCode::NetworkDenied, "URL host is required")); }
    Ok(())
}

async fn authorize(execution_id: &str, url: &Url, policy: &dyn PolicyEngine) -> Result<(), FlintError> {
    match policy.evaluate(AuthorizationRequest::NetworkConnect { execution_id: execution_id.to_string(), url: url.as_str().to_string() }).await.map_err(|error| FlintError::new(ErrorCode::InternalError, error.message))? {
        PolicyDecision::Allow => Ok(()),
        PolicyDecision::Deny { code, reason, steer } => { let mut error = FlintError::new(code, reason).construct("network"); if let Some(steer) = steer { error = error.with_steer(steer); } Err(error) }
    }
}

fn network_error(error: reqwest::Error) -> FlintError {
    let timed_out = error.is_timeout();
    let message = if timed_out {
        format!("fetch request timed out: {error}")
    } else {
        error.to_string()
    };
    FlintError::new(ErrorCode::ExecutionFailed, message).construct("fetch")
        .with_shell_exit_code(if timed_out { 28 } else { 7 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{AuthorizationRequest, HostError};
    use async_trait::async_trait;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct DenyRedirectPolicy {
        denied_url: String,
        requests: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl PolicyEngine for DenyRedirectPolicy {
        async fn evaluate(
            &self,
            request: AuthorizationRequest,
        ) -> Result<PolicyDecision, HostError> {
            let AuthorizationRequest::NetworkConnect { url, .. } = request else {
                panic!("fetch should only request network authorization")
            };
            self.requests.lock().unwrap().push(url.clone());
            if url == self.denied_url {
                Ok(PolicyDecision::Deny {
                    code: ErrorCode::PolicyDenied,
                    reason: "redirect destination denied".to_string(),
                    steer: None,
                })
            } else {
                Ok(PolicyDecision::Allow)
            }
        }
    }

    #[tokio::test]
    async fn denied_redirect_is_authorized_before_the_target_accepts_a_connection() {
        let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_url = format!("http://{}/denied", target.local_addr().unwrap());
        let start = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let start_url = format!("http://{}/start", start.local_addr().unwrap());
        let response_location = target_url.clone();
        let server = tokio::spawn(async move {
            let (mut stream, _) = start.accept().await.unwrap();
            let mut request = [0; 1024];
            let _ = stream.read(&mut request).await.unwrap();
            let response = format!(
                "HTTP/1.1 302 Found\r\nLocation: {response_location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        });
        let policy = DenyRedirectPolicy {
            denied_url: target_url.clone(),
            requests: Mutex::new(Vec::new()),
        };

        let result = send("c51-test", &FetchRequest {
            url: start_url.clone(), method: "GET".into(), headers: Vec::new(),
            body: None, timeout: Duration::from_secs(30), head_only: false,
        }, RESPONSE_LIMIT_BYTES, &policy).await;
        server.await.unwrap();
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("denied redirect must not return a response"),
        };

        assert_eq!(error.code, ErrorCode::PolicyDenied);
        assert_eq!(
            *policy.requests.lock().unwrap(),
            vec![start_url, target_url]
        );
        assert!(tokio::time::timeout(
            std::time::Duration::from_millis(50),
            target.accept()
        )
        .await
        .is_err());
    }
}
