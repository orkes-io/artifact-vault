//! Fixed limits shared by every part.

/// Minimum TTL: 60 s.
pub const MIN_TTL_SECS: i64 = 60;
/// Maximum TTL: 365 d.
pub const MAX_TTL_SECS: i64 = 365 * 86_400;
/// Default TTL: 30 d.
pub const DEFAULT_TTL_SECS: i64 = 30 * 86_400;
/// Longest download filename, in bytes.
pub const MAX_NAME_BYTES: usize = 200;
/// Longest note, in Unicode scalar values.
pub const MAX_NOTE_CHARS: usize = 200;
/// Largest accepted upload: 5 GiB.
pub const MAX_UPLOAD_BYTES: u64 = 5 * 1024 * 1024 * 1024;
/// How long a link record may be served from an in-process cache.
pub const LINK_CACHE_SECS: u64 = 10;
/// Length of a generated API key: `ak_` + 43 base64url characters.
pub const API_KEY_LEN: usize = 46;
/// Shortest accepted ADMIN_KEY, in characters.
pub const MIN_ADMIN_KEY_CHARS: usize = 16;
