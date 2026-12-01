//! Single-range parsing (RFC 9110 section 14).
//!
//! Only `bytes=` with exactly one range is honoured. Anything else (other unit,
//! multi-range, unparseable) is `Full`, which RFC 9110 allows. On an empty file
//! (size 0) every valid single `bytes=` range is `Unsatisfiable` (416).

use av_core::ByteRange;
use chrono::{DateTime, Utc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeDecision {
    Full,
    Partial(ByteRange),
    Unsatisfiable,
}

/// HTTP-date (IMF-fixdate) of a timestamp, second precision.
pub fn http_date(t: DateTime<Utc>) -> String {
    t.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

pub fn decide(
    range: Option<&str>,
    if_range: Option<&str>,
    size: u64,
    etag: &str,
    last_modified: DateTime<Utc>,
) -> RangeDecision {
    let Some(raw) = range else { return RangeDecision::Full };
    let raw = raw.trim();
    if raw.len() < 6 || !raw[..6].eq_ignore_ascii_case("bytes=") {
        return RangeDecision::Full;
    }
    let spec = raw[6..].trim();
    if spec.is_empty() || spec.contains(',') {
        return RangeDecision::Full;
    }
    let Some((a, b)) = spec.split_once('-') else { return RangeDecision::Full };
    let (a, b) = (a.trim(), b.trim());

    let parsed: Option<(Option<u64>, Option<u64>)> = match (a.is_empty(), b.is_empty()) {
        (true, true) => None,
        (true, false) => b.parse::<u64>().ok().map(|n| (None, Some(n))),
        (false, true) => a.parse::<u64>().ok().map(|s| (Some(s), None)),
        (false, false) => match (a.parse::<u64>(), b.parse::<u64>()) {
            (Ok(s), Ok(e)) => Some((Some(s), Some(e))),
            _ => None,
        },
    };
    let Some(parsed) = parsed else { return RangeDecision::Full };

    // If-Range: honour the range only when it names the current representation.
    if let Some(ir) = if_range {
        let ir = ir.trim();
        if ir != etag && ir != http_date(last_modified) {
            return RangeDecision::Full;
        }
    }

    // An empty representation has no satisfiable byte range: any valid single
    // `bytes=` range answers 416 (`Content-Range: bytes */0`).
    if size == 0 {
        return RangeDecision::Unsatisfiable;
    }

    match parsed {
        (Some(s), Some(e)) => {
            if e < s {
                return RangeDecision::Unsatisfiable;
            }
            if s >= size {
                return RangeDecision::Unsatisfiable;
            }
            RangeDecision::Partial(ByteRange { start: s, end_inclusive: e.min(size - 1) })
        }
        (Some(s), None) => {
            if s >= size {
                RangeDecision::Unsatisfiable
            } else {
                RangeDecision::Partial(ByteRange { start: s, end_inclusive: size - 1 })
            }
        }
        (None, Some(n)) => {
            if n == 0 {
                RangeDecision::Unsatisfiable
            } else if n >= size {
                RangeDecision::Partial(ByteRange { start: 0, end_inclusive: size - 1 })
            } else {
                RangeDecision::Partial(ByteRange { start: size - n, end_inclusive: size - 1 })
            }
        }
        (None, None) => RangeDecision::Full,
    }
}
