//! The download handler: check order and response assembly.

use std::collections::HashMap;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::header::{CONTENT_LENGTH, CONTENT_RANGE, IF_RANGE, RANGE, USER_AGENT};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use av_core::{api_error, key_matches, ApiError, AppState, ByteRange, DownloadEvent, LinkId, LinkState, StoreError};

use crate::headers::base_headers;
use crate::key::extract_key;
use crate::range::{decide, RangeDecision};
use crate::stream::CompletionStream;

pub(crate) async fn serve(
    State(st): State<AppState>,
    method: Method,
    Path(params): Path<HashMap<String, String>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    match serve_inner(st, method, params, headers, uri).await {
        Ok(r) => r,
        Err(e) => e.into_response(),
    }
}

async fn serve_inner(
    st: AppState,
    method: Method,
    params: HashMap<String, String>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiError> {
    // 1. id
    let id = params
        .get("id")
        .and_then(|s| LinkId::parse(s))
        .ok_or_else(|| api_error("link_not_found", &[]))?;

    // 2. record
    let rec = st
        .links
        .get(&id)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| api_error("link_not_found", &[]))?;

    // 3. key (before state: a wrong key on a dead link is 401)
    let presented = extract_key(&headers, uri.query()).ok_or_else(|| api_error("key_missing", &[]))?;
    if !key_matches(presented.as_str(), &rec.key_sha256) {
        return Err(api_error("key_invalid", &[]));
    }
    drop(presented);

    // 4. state
    let now = st.clock.now();
    match rec.state(now) {
        LinkState::Active => {}
        LinkState::Expired => {
            let iso = rec.expires_at.format("%Y-%m-%dT%H:%M:%SZ").to_string();
            return Err(api_error("link_expired", &[iso.as_str()]));
        }
        LinkState::Revoked => return Err(api_error("link_revoked", &[])),
    }

    // 5. range
    let size = rec.size;
    let etag = format!("\"{}\"", rec.sha256);
    let range_hdr = headers.get(RANGE).and_then(|v| v.to_str().ok());
    let if_range = headers.get(IF_RANGE).and_then(|v| v.to_str().ok());
    let decision = decide(range_hdr, if_range, size, &etag, rec.uploaded_at);
    let (status, range): (StatusCode, Option<ByteRange>) = match decision {
        RangeDecision::Full => (StatusCode::OK, None),
        RangeDecision::Partial(r) => (StatusCode::PARTIAL_CONTENT, Some(r)),
        RangeDecision::Unsatisfiable => {
            let mut resp = api_error("range_not_satisfiable", &[]).into_response();
            if let Ok(v) = HeaderValue::from_str(&format!("bytes */{size}")) {
                resp.headers_mut().insert(CONTENT_RANGE, v);
            }
            return Ok(resp);
        }
    };
    let (start, end_incl, len) = match &range {
        Some(r) => (r.start, r.end_inclusive, r.end_inclusive - r.start + 1),
        None => (0, size.saturating_sub(1), size),
    };
    let reaches_end = size == 0 || end_incl == size - 1;

    let mut out_headers = base_headers(&rec);
    out_headers.insert(CONTENT_LENGTH, HeaderValue::from(len));
    if range.is_some() {
        if let Ok(v) = HeaderValue::from_str(&format!("bytes {start}-{end_incl}/{size}")) {
            out_headers.insert(CONTENT_RANGE, v);
        }
    }

    // 6. HEAD: headers only
    if method == Method::HEAD {
        return Ok(build(status, out_headers, Body::empty()));
    }

    let obj = st.objects.get(&rec.object, range).await.map_err(|e| match e {
        StoreError::NotFound => api_error("link_not_found", &[]),
        other => ApiError::from(other),
    })?;

    // 7. stream
    let on_complete = {
        let objects = st.objects.clone();
        let ev = DownloadEvent {
            id: rec.id.clone(),
            completed_at: now,
            bytes_sent: len,
            range_start: start,
            user_agent: headers.get(USER_AGENT).and_then(|v| v.to_str().ok()).map(clean_ua),
        };
        let clock = st.clock.clone();
        move || {
            if !reaches_end {
                return;
            }
            let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
            handle.spawn(async move {
                let mut ev = ev;
                ev.completed_at = clock.now();
                let mut delay = [Duration::from_millis(200), Duration::from_secs(1)].into_iter();
                loop {
                    match objects.record_download(&ev).await {
                        Ok(()) => break,
                        Err(StoreError::Throttled { .. }) => match delay.next() {
                            Some(d) => tokio::time::sleep(d).await,
                            None => {
                                tracing::warn!("record_download throttled; giving up");
                                break;
                            }
                        },
                        Err(e) => {
                            tracing::warn!(error = %code_of(&e), "record_download failed");
                            break;
                        }
                    }
                }
            });
        }
    };
    let body = Body::from_stream(CompletionStream::new(obj.stream, len, on_complete));
    Ok(build(status, out_headers, body))
}

fn build(status: StatusCode, headers: HeaderMap, body: Body) -> Response {
    let mut resp = Response::new(body);
    *resp.status_mut() = status;
    *resp.headers_mut() = headers;
    resp
}

fn clean_ua(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(200).collect()
}

fn code_of(e: &StoreError) -> String {
    match e {
        StoreError::Unavailable { aws_code, .. } | StoreError::Other { aws_code } | StoreError::Denied { aws_code, .. } => aws_code.clone(),
        StoreError::AlreadyExists => "AlreadyExists".into(),
        StoreError::NotFound => "NotFound".into(),
        StoreError::Throttled { .. } => "Throttled".into(),
    }
}
