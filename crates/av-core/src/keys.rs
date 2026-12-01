//! API key generation, hashing and constant-time matching.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// `ak_` + 43 base64url characters (32 OsRng bytes), 46 characters in all.
pub fn generate_api_key() -> String {
    let mut b = [0u8; 32];
    OsRng.fill_bytes(&mut b);
    format!("ak_{}", URL_SAFE_NO_PAD.encode(b))
}

pub(crate) fn digest(key: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(key.as_bytes());
    h.finalize().into()
}

/// Lowercase hex SHA-256 of the key's UTF-8 bytes.
pub fn hash_key(key: &str) -> String {
    hex::encode(digest(key))
}

/// Hash `presented` and compare the two 32-byte digests in constant time, so timing does
/// not depend on how many leading characters match. A malformed `stored_hex` never matches.
pub fn key_matches(presented: &str, stored_hex: &str) -> bool {
    let (stored, valid) = match hex::decode(stored_hex) {
        Ok(v) if v.len() == 32 => {
            let mut a = [0u8; 32];
            a.copy_from_slice(&v);
            (a, true)
        }
        _ => ([0u8; 32], false),
    };
    let eq: bool = digest(presented).ct_eq(&stored).into();
    eq & valid
}
