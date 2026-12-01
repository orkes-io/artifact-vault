//! Validation of the download filename and the note. Both return the input unchanged.

use crate::consts::*;
use crate::error::{api_error, ApiError};

/// 1..=200 bytes, not `.` or `..`, no `/`, `\` or Unicode control character. Quotes and
/// `;` are allowed: the download route owns header encoding.
pub fn validate_name(raw: &str) -> Result<String, ApiError> {
    if raw.is_empty()
        || raw == "."
        || raw == ".."
        || raw.len() > MAX_NAME_BYTES
        || raw.chars().any(|c| c == '/' || c == '\\' || c.is_control())
    {
        return Err(api_error("name_invalid", &[]));
    }
    Ok(raw.to_string())
}

/// At most 200 Unicode scalars, no control characters (newline included). `""` is `Ok("")`;
/// the caller maps empty to `None`.
pub fn validate_note(raw: &str) -> Result<String, ApiError> {
    if raw.chars().count() > MAX_NOTE_CHARS || raw.chars().any(|c| c.is_control()) {
        return Err(api_error("note_invalid", &[]));
    }
    Ok(raw.to_string())
}
