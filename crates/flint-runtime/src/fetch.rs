//! First-party HTTP operations belong here; no other production module constructs a client.

use crate::host::{AuthorizationRequest, PolicyDecision, PolicyEngine};
use flint_core::{ErrorCode, FlintError};
use futures_util::StreamExt;
use reqwest::header::LOCATION;
use url::Url;

pub const SUPPORTED_SCHEMES: &[&str] = &["http", "https"];

pub struct FetchResponse {
    pub bytes: Vec<u8>,
    pub authorized_urls: Vec<String>,
}

pub async fn get(execution_id: &str, raw_url: &str, limit: u64, policy: &dyn PolicyEngine) -> Result<FetchResponse, FlintError> {
    let mut url = Url::parse(raw_url).map_err(|error| FlintError::new(ErrorCode::NetworkDenied, error.to_string()))?;
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().map_err(network_error)?;
    let mut authorized_urls = Vec::new();
    for _ in 0..=10 {
        validate_url(&url)?;
        authorize(execution_id, &url, policy).await?;
        authorized_urls.push(url.as_str().to_string());
        let response = client.get(url.clone()).send().await.map_err(network_error)?;
        if response.status().is_redirection() {
            let location = response.headers().get(LOCATION).and_then(|value| value.to_str().ok()).ok_or_else(|| FlintError::new(ErrorCode::NetworkDenied, "redirect response has no valid Location"))?;
            url = url.join(location).map_err(|error| FlintError::new(ErrorCode::NetworkDenied, error.to_string()))?;
            continue;
        }
        if !response.status().is_success() { return Err(FlintError::new(ErrorCode::NetworkDenied, format!("HTTP {}", response.status()))); }
        let mut bytes = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(network_error)?;
            if bytes.len() as u64 + chunk.len() as u64 > limit { return Err(FlintError::new(ErrorCode::NetworkLimitExceeded, "network response limit exceeded")); }
            bytes.extend_from_slice(&chunk);
        }
        return Ok(FetchResponse { bytes, authorized_urls });
    }
    Err(FlintError::new(ErrorCode::NetworkDenied, "redirect limit exceeded"))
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

fn network_error(error: impl std::fmt::Display) -> FlintError {
    FlintError::new(ErrorCode::NetworkDenied, error.to_string()).construct("fetch")
}
