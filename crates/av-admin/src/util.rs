//! Pure helpers: percent-encoding, size text, shell quoting, host and time rendering.

use chrono::{DateTime, Utc};
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};

/// Everything except `A-Za-z0-9-._~` is encoded.
const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');

pub fn pct_encode_segment(s: &str) -> String {
    utf8_percent_encode(s, SEGMENT).to_string()
}

/// Binary units, one decimal; plain `N B` below 1 KiB.
pub fn size_human(n: u64) -> String {
    if n < 1024 {
        return format!("{} B", n);
    }
    let units = ["KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64 / 1024.0;
    let mut i = 0;
    while v >= 1024.0 && i + 1 < units.len() {
        v /= 1024.0;
        i += 1;
    }
    format!("{:.1} {}", v, units[i])
}

/// Single-quote for `sh`: `'` becomes `'\''`.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Host (with port, if any) of a base URL: `https://a.b:8443/x` -> `a.b:8443`.
/// For `.netrc` a port is not part of the machine name, so it is dropped.
pub fn host_of(base_url: &str) -> String {
    let rest = base_url.split("://").nth(1).unwrap_or(base_url);
    let auth = rest.split('/').next().unwrap_or(rest);
    let auth = auth.rsplit('@').next().unwrap_or(auth);
    if let Some(stripped) = auth.strip_prefix('[') {
        // IPv6 literal
        return stripped.split(']').next().unwrap_or(stripped).to_string();
    }
    auth.split(':').next().unwrap_or(auth).to_string()
}

/// `YYYY-MM-DD HH:MM UTC`
pub fn fmt_utc_minutes(t: &DateTime<Utc>) -> String {
    t.format("%Y-%m-%d %H:%M UTC").to_string()
}

/// Decode an `application/x-www-form-urlencoded` component.
fn form_decode(s: &str) -> Option<String> {
    let s = s.replace('+', " ");
    percent_decode_str(&s).decode_utf8().ok().map(|c| c.into_owned())
}

/// Look up one parameter in a raw query string (last occurrence wins). Never logs.
pub fn query_param(raw: Option<&str>, key: &str) -> Option<String> {
    let raw = raw?;
    let mut found = None;
    for pair in raw.split('&') {
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        if form_decode(k).as_deref() == Some(key) {
            found = Some(form_decode(v).unwrap_or_else(|| "\u{1}".to_string()));
        }
    }
    found
}
