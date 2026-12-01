//! Key extraction: `X-Api-Key`, then the HTTP Basic password, then `?api_key=`.
//!
//! The first source that is present and non-empty is used; the others are not tried, so a
//! wrong header plus a right query is a 401. `PresentedKey` has no `Debug`, `Display` or
//! `Clone`, so a stray `{:?}` cannot leak it, and the query string is never logged.

use axum::http::header::AUTHORIZATION;
use axum::http::HeaderMap;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use percent_encoding::percent_decode_str;

pub struct PresentedKey(String);

impl PresentedKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

pub fn extract_key(h: &HeaderMap, raw_query: Option<&str>) -> Option<PresentedKey> {
    // 1. X-Api-Key
    if let Some(v) = h.get("x-api-key") {
        let s = String::from_utf8_lossy(v.as_bytes()).trim().to_string();
        if !s.is_empty() {
            return Some(PresentedKey(s));
        }
    }
    // 2. Authorization: Basic base64(user:password); the password is the key.
    if let Some(v) = h.get(AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        let v = v.trim();
        if v.len() > 6 && v[..6].eq_ignore_ascii_case("basic ") {
            if let Ok(raw) = STANDARD.decode(v[6..].trim().as_bytes()) {
                let text = String::from_utf8_lossy(&raw).to_string();
                if let Some((_, pw)) = text.split_once(':') {
                    if !pw.is_empty() {
                        return Some(PresentedKey(pw.to_string()));
                    }
                }
            }
        }
    }
    // 3. ?api_key= (only %XX is decoded; '+' stays '+')
    if let Some(q) = raw_query {
        for pair in q.split('&') {
            if let Some(val) = pair.strip_prefix("api_key=") {
                let s = percent_decode_str(val).decode_utf8_lossy().to_string();
                if !s.is_empty() {
                    return Some(PresentedKey(s));
                }
                break;
            }
        }
    }
    None
}
