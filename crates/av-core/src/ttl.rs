//! TTL parsing: `60s`, `90m`, `12h`, `30d`, or a bare integer meaning days.

use crate::consts::*;
use crate::error::{api_error, ApiError};

/// `None` or empty = 30 days. Grammar `^[0-9]+[smhd]?$` (lowercase units, no sign, no dot,
/// no inner space). Range 60s..=365d inclusive.
pub fn parse_ttl(raw: Option<&str>) -> Result<chrono::Duration, ApiError> {
    let s = raw.map(|r| r.trim_matches(|c: char| c.is_ascii_whitespace())).unwrap_or("");
    if s.is_empty() {
        return Ok(chrono::Duration::seconds(DEFAULT_TTL_SECS));
    }
    let (digits, mult): (&str, u128) = match s.as_bytes()[s.len() - 1] {
        b's' => (&s[..s.len() - 1], 1),
        b'm' => (&s[..s.len() - 1], 60),
        b'h' => (&s[..s.len() - 1], 3600),
        b'd' => (&s[..s.len() - 1], 86_400),
        _ => (s, 86_400),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(api_error("ttl_invalid", &[s]));
    }
    let mut n: u128 = 0;
    for b in digits.bytes() {
        n = n.saturating_mul(10).saturating_add((b - b'0') as u128);
    }
    let secs = n.saturating_mul(mult);
    if secs < MIN_TTL_SECS as u128 || secs > MAX_TTL_SECS as u128 {
        return Err(api_error("ttl_out_of_range", &[s]));
    }
    Ok(chrono::Duration::seconds(secs as i64))
}
