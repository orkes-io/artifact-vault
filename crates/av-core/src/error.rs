//! The single wording table for every API error, and the response it becomes.
//!
//! Every error is `text/plain; charset=utf-8`, ONE sentence of at most 200 characters
//! ending in a newline, a custom HTTP/1.1 reason phrase with the same meaning, and an
//! `X-Error-Code` header. Callers never write wording; they pick a code.

use crate::store::StoreError;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};

struct Spec {
    code: &'static str,
    status: u16,
    reason: &'static str,
    sentence: &'static str,
}

const TABLE: &[Spec] = &[
    Spec { code: "multipart_required", status: 400, reason: "Request must be multipart/form-data", sentence: "The request body must be multipart/form-data with a file field, for example curl -F file=@build.zip." },
    Spec { code: "file_missing", status: 400, reason: "No file field in the form", sentence: "The form has no file field, so add --form file=@<path> (the @ is required)." },
    Spec { code: "file_empty", status: 400, reason: "File is empty", sentence: "The uploaded file is empty (0 bytes), so check the path before uploading again." },
    Spec { code: "field_after_file", status: 400, reason: "Form field after file", sentence: "A form field came after the file field, so put ttl, name and note before file or send them as query parameters." },
    Spec { code: "ttl_invalid", status: 400, reason: "TTL not understood", sentence: "The ttl {0} is not a number of days or a duration, so use a value from 60s to 365d such as 30, 12h or 90m." },
    Spec { code: "ttl_out_of_range", status: 400, reason: "TTL out of range", sentence: "The ttl {0} is outside the allowed range of 60s to 365d, so send for example 30 for 30 days." },
    Spec { code: "name_invalid", status: 400, reason: "Filename not usable", sentence: "The name must be 1 to 200 bytes with no slash, backslash or control characters and must not be a lone dot or two dots." },
    Spec { code: "note_invalid", status: 400, reason: "Note not usable", sentence: "The note must be at most 200 characters with no control characters, so shorten it." },
    Spec { code: "bad_request", status: 400, reason: "Bad request", sentence: "The request could not be understood, so check the form fields and try again." },
    Spec { code: "admin_key_missing", status: 401, reason: "Admin key required", sentence: "This endpoint needs the admin key, so send it in the X-Admin-Key header." },
    Spec { code: "admin_key_invalid", status: 401, reason: "Admin key incorrect", sentence: "The admin key is not correct, so check the ADMIN_KEY the service was started with." },
    Spec { code: "key_missing", status: 401, reason: "API key required", sentence: "This link needs its API key, so send it in an X-Api-Key header or as the password in ~/.netrc." },
    Spec { code: "key_invalid", status: 401, reason: "API key incorrect", sentence: "The API key does not match this link, so check that you copied all 46 characters starting with ak_." },
    Spec { code: "link_not_found", status: 404, reason: "Link not found", sentence: "No such link exists or it was removed, so check the URL or ask the sender for a new link." },
    Spec { code: "not_found", status: 404, reason: "Not found", sentence: "Nothing exists at this address, and downloads live under /f/<id>/<filename>." },
    Spec { code: "method_not_allowed", status: 405, reason: "Method not allowed", sentence: "This method is not supported on this address, so check the documentation." },
    Spec { code: "upload_interrupted", status: 408, reason: "Upload interrupted", sentence: "The upload stopped arriving and nothing was stored, so run the upload again." },
    Spec { code: "link_expired", status: 410, reason: "Link expired {0}", sentence: "This link expired at {0}, so ask the person who sent it for a new link." },
    Spec { code: "link_revoked", status: 410, reason: "Link revoked by sender", sentence: "The sender revoked this link at {0}, so ask them for a new link." },
    Spec { code: "file_too_large", status: 413, reason: "File too large", sentence: "The file is larger than the 5 GiB limit, so split it or ask the operator." },
    Spec { code: "range_not_satisfiable", status: 416, reason: "Range not satisfiable", sentence: "The requested range starts beyond the end of the {0}-byte file, so delete the partial download and start again." },
    Spec { code: "internal", status: 500, reason: "Internal error", sentence: "Something went wrong on our side, so retry and tell your Orkes contact if it repeats." },
    Spec { code: "busy", status: 503, reason: "Server busy, retry", sentence: "Too many downloads are running, so retry in {0} seconds because wget -c and curl -C - resume." },
    Spec { code: "storage_unavailable", status: 503, reason: "Storage unavailable, retry", sentence: "The storage service did not answer and nothing was changed, so retry in {0} seconds." },
];

/// Make a caller-supplied value safe to put in a sentence or a reason phrase.
/// A value with control characters is not echoed at all; other non-graphic characters
/// become `_`; the result is cut to 24 characters and never ends in `.`, `?` or `!`
/// (so it cannot end the sentence early).
pub fn sanitize_arg(s: &str) -> String {
    if s.chars().any(|c| c.is_control()) {
        return "(unprintable)".to_string();
    }
    let mapped: String = s
        .chars()
        .map(|c| if c.is_ascii_graphic() { c } else { '_' })
        .take(24)
        .collect();
    let trimmed = mapped.trim_end_matches(|c| c == '.' || c == '?' || c == '!');
    if trimmed.is_empty() {
        "(empty)".to_string()
    } else {
        trimmed.to_string()
    }
}

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub reason: String,
    pub sentence: String,
    pub retry_after: Option<u32>,
    pub www_authenticate: bool,
}

/// Build the error for `code`, filling `{0}` from `args[0]` (sanitized). An unknown code
/// becomes `internal`. A missing `{0}` argument reads "unknown". For `busy` and
/// `storage_unavailable` the argument is the retry delay in seconds (default 5, kept in
/// 1..=60) and also becomes `Retry-After`.
pub fn api_error(code: &str, args: &[&str]) -> ApiError {
    let spec = TABLE
        .iter()
        .find(|s| s.code == code)
        .unwrap_or_else(|| TABLE.iter().find(|s| s.code == "internal").expect("internal in table"));
    let retry_after = if spec.status == 503 {
        let n = args.first().and_then(|a| a.trim().parse::<u32>().ok()).unwrap_or(5);
        Some(n.clamp(1, 60))
    } else {
        None
    };
    let arg = match retry_after {
        Some(n) => n.to_string(),
        None => args.first().map(|a| sanitize_arg(a)).unwrap_or_else(|| "unknown".to_string()),
    };
    ApiError {
        status: StatusCode::from_u16(spec.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        code: spec.code,
        reason: spec.reason.replace("{0}", &arg),
        sentence: spec.sentence.replace("{0}", &arg),
        retry_after,
        www_authenticate: spec.status == 401,
    }
}

impl ApiError {
    pub fn link_expired(expires_at: &DateTime<Utc>) -> ApiError {
        api_error("link_expired", &[crate::model::fmt_ts(expires_at).as_str()])
    }
    pub fn link_revoked(revoked_at: &DateTime<Utc>) -> ApiError {
        api_error("link_revoked", &[crate::model::fmt_ts(revoked_at).as_str()])
    }
    pub fn key_missing() -> ApiError {
        api_error("key_missing", &[])
    }
    pub fn key_invalid() -> ApiError {
        api_error("key_invalid", &[])
    }
    pub fn admin_key_missing() -> ApiError {
        api_error("admin_key_missing", &[])
    }
    pub fn admin_key_invalid() -> ApiError {
        api_error("admin_key_invalid", &[])
    }
    pub fn link_not_found() -> ApiError {
        api_error("link_not_found", &[])
    }
    pub fn internal() -> ApiError {
        api_error("internal", &[])
    }
    pub fn storage_unavailable(retry_after_secs: u32) -> ApiError {
        api_error("storage_unavailable", &[retry_after_secs.to_string().as_str()])
    }
    pub fn busy(retry_after_secs: u32) -> ApiError {
        api_error("busy", &[retry_after_secs.to_string().as_str()])
    }
    pub fn range_not_satisfiable(size: u64) -> ApiError {
        api_error("range_not_satisfiable", &[size.to_string().as_str()])
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}: {}", self.status.as_u16(), self.code, self.sentence)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = self.sentence.clone();
        body.push('\n');
        let mut resp = Response::new(axum::body::Body::from(body));
        *resp.status_mut() = self.status;
        let h = resp.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        if let Ok(v) = HeaderValue::from_str(self.code) {
            h.insert("x-error-code", v);
        }
        if let Some(n) = self.retry_after {
            if let Ok(v) = HeaderValue::from_str(&n.to_string()) {
                h.insert(header::RETRY_AFTER, v);
            }
        }
        if self.www_authenticate {
            h.insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static("Basic realm=\"Artifact Vault\", charset=\"UTF-8\""),
            );
        }
        if let Ok(rp) = hyper::ext::ReasonPhrase::try_from(self.reason.into_bytes()) {
            resp.extensions_mut().insert(rp);
        }
        resp
    }
}

impl From<StoreError> for ApiError {
    /// Throttled and unavailable stores answer 503 with Retry-After, never 401. The AWS
    /// code is never put in the response (stores log it).
    fn from(e: StoreError) -> ApiError {
        match e {
            StoreError::Throttled { retry_after_secs } | StoreError::Unavailable { retry_after_secs, .. } => {
                let n = if retry_after_secs == 0 { 5 } else { retry_after_secs.clamp(1, 60) };
                ApiError::storage_unavailable(n)
            }
            _ => ApiError::internal(),
        }
    }
}
