//! Response headers shared by GET and HEAD.

use av_core::{fmt_ts, LinkRecord};
use axum::http::header::{
    HeaderName, ACCEPT_RANGES, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, ETAG, LAST_MODIFIED,
};
use axum::http::{HeaderMap, HeaderValue};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;

use crate::range::http_date;

/// RFC 8187 attr-char: ALPHA DIGIT ! # $ & + - . ^ _ ` | ~
fn is_attr_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b)
}

/// `attachment; filename="<ascii fallback>"; filename*=UTF-8''<pct>`. The result is pure
/// visible ASCII, so it can neither fail to parse nor inject a header. The name always
/// comes from the stored record, never from the URL.
pub fn content_disposition(name: &str) -> HeaderValue {
    let mut fallback: String = name
        .chars()
        .map(|c| {
            if (' '..='~').contains(&c) && !matches!(c, '"' | '\\' | ';' | '%' | '/') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if fallback.trim().is_empty() {
        fallback = "download".to_string();
    }
    let mut pct = String::with_capacity(name.len() * 3);
    for b in name.bytes() {
        if is_attr_char(b) {
            pct.push(b as char);
        } else {
            pct.push_str(&format!("%{b:02X}"));
        }
    }
    let v = format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{pct}");
    HeaderValue::from_str(&v).unwrap_or_else(|_| HeaderValue::from_static("attachment; filename=\"download\""))
}

fn put(h: &mut HeaderMap, name: HeaderName, v: &str) {
    if let Ok(v) = HeaderValue::from_str(v) {
        h.insert(name, v);
    }
}

/// Everything except Content-Length, Content-Range and the body.
pub fn base_headers(rec: &LinkRecord) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    h.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    h.insert(CONTENT_DISPOSITION, content_disposition(&rec.name));
    put(&mut h, ETAG, &format!("\"{}\"", rec.sha256));
    put(&mut h, LAST_MODIFIED, &http_date(rec.uploaded_at));
    put(&mut h, HeaderName::from_static("x-checksum-sha256"), &rec.sha256);
    if let Ok(raw) = hex::decode(&rec.sha256) {
        let b64 = STANDARD.encode(raw);
        put(&mut h, HeaderName::from_static("repr-digest"), &format!("sha-256=:{b64}:"));
        put(&mut h, HeaderName::from_static("digest"), &format!("sha-256={b64}"));
    }
    put(&mut h, HeaderName::from_static("x-link-expires"), &fmt_ts(&rec.expires_at));
    h.insert(CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    h.insert(HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff"));
    h
}
