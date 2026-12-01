//! Shared data types: ids, link records, facts, download events.

use chrono::{DateTime, SecondsFormat, SubsecRound, Utc};
use serde::{Deserialize, Serialize};
use std::fmt;

const B58: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

/// Render a timestamp as `%Y-%m-%dT%H:%M:%SZ` (second precision, UTC).
pub fn fmt_ts(t: &DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Drop the sub-second part.
pub fn trunc_secs(t: DateTime<Utc>) -> DateTime<Utc> {
    t.trunc_subsecs(0)
}

/// serde module: `DateTime<Utc>` as second-precision RFC 3339 `...Z`.
pub mod ts_secs {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(t: &DateTime<Utc>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&fmt_ts(t))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<DateTime<Utc>, D::Error> {
        let raw = String::deserialize(d)?;
        DateTime::parse_from_rfc3339(&raw)
            .map(|t| trunc_secs(t.with_timezone(&Utc)))
            .map_err(serde::de::Error::custom)
    }
}

/// serde module for `Option<DateTime<Utc>>` (use with `default` and `skip_serializing_if`).
pub mod opt_ts_secs {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(t: &Option<DateTime<Utc>>, s: S) -> Result<S::Ok, S::Error> {
        match t {
            Some(t) => s.serialize_str(&fmt_ts(t)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<DateTime<Utc>>, D::Error> {
        let raw = Option::<String>::deserialize(d)?;
        match raw {
            None => Ok(None),
            Some(raw) => DateTime::parse_from_rfc3339(&raw)
                .map(|t| Some(trunc_secs(t.with_timezone(&Utc))))
                .map_err(serde::de::Error::custom),
        }
    }
}

/// An 8-character base58 link id.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct LinkId(String);

impl LinkId {
    /// Random id from OsRng; bytes >= 232 (58*4) are rejected so there is no modulo bias.
    pub fn generate() -> LinkId {
        use rand::rngs::OsRng;
        use rand::RngCore;
        let mut out = String::with_capacity(8);
        let mut buf = [0u8; 32];
        while out.len() < 8 {
            OsRng.fill_bytes(&mut buf);
            for &b in buf.iter() {
                if b < 232 {
                    out.push(B58[(b % 58) as usize] as char);
                    if out.len() == 8 {
                        break;
                    }
                }
            }
        }
        LinkId(out)
    }

    /// Exactly 8 characters, all in the base58 alphabet.
    pub fn parse(s: &str) -> Option<LinkId> {
        if s.len() == 8 && s.bytes().all(|b| B58.contains(&b)) {
            Some(LinkId(s.to_string()))
        } else {
            None
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for LinkId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The SSM value for one link (JSON). Field names are fixed.
#[derive(Clone, Serialize, Deserialize)]
pub struct LinkRecord {
    pub v: u32,
    pub id: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
    #[serde(with = "ts_secs")]
    pub uploaded_at: DateTime<Utc>,
    #[serde(with = "ts_secs")]
    pub expires_at: DateTime<Utc>,
    pub key_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "opt_ts_secs")]
    pub revoked_at: Option<DateTime<Utc>>,
    pub object: String,
}

impl fmt::Debug for LinkRecord {
    // Omits key_sha256 and note.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkRecord")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("size", &self.size)
            .field("uploaded_at", &self.uploaded_at)
            .field("expires_at", &self.expires_at)
            .field("revoked_at", &self.revoked_at)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Active,
    Expired,
    Revoked,
}

impl LinkRecord {
    /// Revoked wins over expired; expired iff `now >= expires_at`.
    pub fn state(&self, now: DateTime<Utc>) -> LinkState {
        if self.revoked_at.is_some() {
            LinkState::Revoked
        } else if now >= self.expires_at {
            LinkState::Expired
        } else {
            LinkState::Active
        }
    }
}

#[derive(Debug, Clone)]
pub struct ObjectMeta {
    pub id: LinkId,
    pub name: String,
    pub uploaded_at: DateTime<Utc>,
}

/// Write-once immutable facts, stored as `facts/{id}.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Facts {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
    #[serde(with = "ts_secs")]
    pub uploaded_at: DateTime<Utc>,
}

/// One write-once record per completed download. No IP, no key.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadEvent {
    pub id: String,
    #[serde(with = "ts_secs")]
    pub completed_at: DateTime<Utc>,
    pub bytes_sent: u64,
    pub range_start: u64,
    pub user_agent: Option<String>,
}

/// Inclusive byte range, already validated against the size by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub start: u64,
    pub end_inclusive: u64,
}

impl ByteRange {
    pub fn len(&self) -> u64 {
        self.end_inclusive - self.start + 1
    }
}

pub struct ObjectBody {
    pub content_length: u64,
    pub stream: futures::stream::BoxStream<'static, Result<bytes::Bytes, std::io::Error>>,
}
