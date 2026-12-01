//! SDK configuration, error mapping and probe codes.

use std::future::Future;
use std::time::Duration;

use av_core::{Config, StoreError};
use aws_config::stalled_stream_protection::StalledStreamProtectionConfig;
use aws_config::{BehaviorVersion, Region, SdkConfig};
use aws_sdk_s3::error::SdkError;
use aws_sdk_s3::config::ProvideCredentials;
use aws_smithy_types::error::metadata::ProvideErrorMetadata;
use aws_smithy_types::retry::RetryConfig;
use aws_smithy_types::timeout::TimeoutConfig;

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
pub(crate) const CALL_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(6);
pub(crate) const RETRY_AFTER_SECS: u32 = 2;

pub(crate) struct Clients {
    pub s3: aws_sdk_s3::Client,
    pub ssm: aws_sdk_ssm::Client,
    pub sdk: SdkConfig,
}

/// One `SdkConfig`, two clients. No AWS call is made here.
pub(crate) async fn build(cfg: &Config) -> Clients {
    let endpoint = std::env::var("AWS_ENDPOINT_URL").ok().filter(|v| !v.trim().is_empty());
    let mut loader = aws_config::defaults(BehaviorVersion::latest())
        .region(Region::new(cfg.region.clone()))
        .timeout_config(TimeoutConfig::builder().connect_timeout(CONNECT_TIMEOUT).build())
        // Stalled-stream protection errors when the *consumer* of a body is slow, which would
        // kill a download to a slow recipient. The recipient resumes with Range instead.
        .stalled_stream_protection(StalledStreamProtectionConfig::disabled());
    if let Some(ep) = endpoint.as_ref() {
        loader = loader.endpoint_url(ep.trim());
    }
    let sdk = loader.load().await;

    let ssm_conf = aws_sdk_ssm::config::Builder::from(&sdk)
        .timeout_config(
            TimeoutConfig::builder()
                .connect_timeout(CONNECT_TIMEOUT)
                .operation_attempt_timeout(Duration::from_secs(3))
                .build(),
        )
        .retry_config(RetryConfig::standard().with_max_attempts(2))
        .build();

    let s3_conf = aws_sdk_s3::config::Builder::from(&sdk)
        .force_path_style(endpoint.is_some())
        .timeout_config(TimeoutConfig::builder().connect_timeout(CONNECT_TIMEOUT).build())
        .retry_config(RetryConfig::standard().with_max_attempts(3))
        .request_checksum_calculation(aws_sdk_s3::config::RequestChecksumCalculation::WhenRequired)
        .response_checksum_validation(aws_sdk_s3::config::ResponseChecksumValidation::WhenRequired)
        .build();

    Clients {
        s3: aws_sdk_s3::Client::from_conf(s3_conf),
        ssm: aws_sdk_ssm::Client::from_conf(ssm_conf),
        sdk,
    }
}

/// `Err("NoCredentials")` when the default chain yields nothing. Used by probes only.
pub(crate) async fn check_credentials(sdk: &SdkConfig) -> Result<(), String> {
    match sdk.credentials_provider() {
        None => Err("NoCredentials".to_string()),
        Some(p) => p.provide_credentials().await.map(|_| ()).map_err(|_| "NoCredentials".to_string()),
    }
}

pub(crate) fn unavailable(code: &str) -> StoreError {
    StoreError::Unavailable { aws_code: code.to_string(), retry_after_secs: RETRY_AFTER_SECS }
}

fn is_throttle_code(code: &str) -> bool {
    matches!(
        code,
        "ThrottlingException"
            | "Throttling"
            | "ThrottledException"
            | "TooManyUpdates"
            | "SlowDown"
            | "RequestLimitExceeded"
            | "RequestThrottled"
            | "TooManyRequestsException"
    )
}

/// SDK error -> `StoreError`. Logs only the operation and the code.
pub(crate) fn map_err<E>(op: &'static str, e: SdkError<E>) -> StoreError
where
    E: ProvideErrorMetadata,
{
    let status = e.raw_response().map(|r| r.status().as_u16());
    let code: Option<String> = match &e {
        SdkError::TimeoutError(_) => Some("Timeout".to_string()),
        SdkError::DispatchFailure(d) => {
            Some(if d.is_timeout() { "Timeout" } else { "DispatchFailure" }.to_string())
        }
        _ => ProvideErrorMetadata::code(&e).map(|c| c.to_string()),
    };
    let c = code.as_deref();

    if matches!(c, Some("Timeout") | Some("DispatchFailure")) {
        warn(op, c.unwrap_or("Unknown"));
        return unavailable(c.unwrap_or("Timeout"));
    }
    if c.map(is_throttle_code).unwrap_or(false) || status == Some(429) {
        warn(op, c.unwrap_or("429"));
        return StoreError::Throttled { retry_after_secs: RETRY_AFTER_SECS };
    }
    if matches!(c, Some("ParameterAlreadyExists") | Some("PreconditionFailed")) || status == Some(412) {
        return StoreError::AlreadyExists;
    }
    if matches!(c, Some("NoSuchKey") | Some("NotFound") | Some("ParameterNotFound"))
        || (c.is_none() && status == Some(404))
    {
        return StoreError::NotFound;
    }
    if let Some(s) = status {
        if s >= 500 {
            let shown = c.map(|x| x.to_string()).unwrap_or_else(|| format!("HTTP{s}"));
            warn(op, &shown);
            return unavailable(&shown);
        }
    }
    let shown = c.map(|x| x.to_string()).unwrap_or_else(|| match status {
        Some(s) => format!("HTTP{s}"),
        None => "Unknown".to_string(),
    });
    warn(op, &shown);
    StoreError::Other { aws_code: shown }
}

fn warn(op: &'static str, code: &str) {
    tracing::warn!(op = op, code = %code, "store call failed");
}

/// Run an SDK call under a deadline; a missed deadline is `Unavailable{Timeout}`.
pub(crate) async fn bounded<T, E, F>(op: &'static str, dur: Duration, fut: F) -> Result<T, StoreError>
where
    E: ProvideErrorMetadata,
    F: Future<Output = Result<T, SdkError<E>>>,
{
    match tokio::time::timeout(dur, fut).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(map_err(op, e)),
        Err(_) => {
            warn(op, "Timeout");
            Err(unavailable("Timeout"))
        }
    }
}

/// The code a probe reports for a failed call. HeadBucket carries no body, so the code is
/// taken from `x-amz-error-code` or synthesised from the HTTP status.
pub(crate) fn probe_code<E>(e: &SdkError<E>, s3: bool) -> String
where
    E: ProvideErrorMetadata,
{
    if let SdkError::TimeoutError(_) = e {
        return "Timeout".to_string();
    }
    if let SdkError::DispatchFailure(d) = e {
        return if d.is_timeout() { "Timeout" } else { "DispatchFailure" }.to_string();
    }
    let status = e.raw_response().map(|r| r.status().as_u16());
    let header = e
        .raw_response()
        .and_then(|r| r.headers().get("x-amz-error-code"))
        .map(|v| v.to_string());
    let meta = ProvideErrorMetadata::code(e).map(|c| c.to_string());
    let code = header.or(meta).filter(|c| !c.is_empty() && c != "Unknown");
    match (code.as_deref(), status) {
        (Some("NotFound"), _) if s3 => "NoSuchBucket".to_string(),
        (None, Some(404)) if s3 => "NoSuchBucket".to_string(),
        (Some(c), _) => c.to_string(),
        (None, Some(403)) => "AccessDenied".to_string(),
        (None, Some(301)) => "PermanentRedirect".to_string(),
        (None, Some(s)) => format!("HTTP{s}"),
        (None, None) => "Unknown".to_string(),
    }
}
