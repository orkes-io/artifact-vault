//! Environment configuration. Collects every problem in one pass; never holds key text.

use crate::consts::MIN_ADMIN_KEY_CHARS;
use crate::keys::digest;
use std::fmt;
use subtle::ConstantTimeEq;

/// The admin key, stored only as SHA-256(key).
#[derive(Clone)]
pub struct AdminKey([u8; 32]);

impl AdminKey {
    pub fn new(key: &str) -> AdminKey {
        AdminKey(digest(key))
    }

    /// Hashes the presented value and compares the digests in constant time.
    pub fn verify(&self, presented: &str) -> bool {
        digest(presented).ct_eq(&self.0).into()
    }
}

impl fmt::Debug for AdminKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AdminKey(<redacted>)")
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub region: String,
    pub bucket: String,
    /// Leading `/`, no trailing `/`.
    pub ssm_prefix: String,
    pub admin_key: AdminKey,
    /// No trailing `/`.
    pub base_url: String,
    pub port: u16,
}

/// No variant ever holds the key text, only its length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    Missing(&'static str),
    AdminKeyTooShort { len: usize },
    Invalid { var: &'static str, reason: String },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Missing(v) => write!(f, "{v} is not set."),
            ConfigError::AdminKeyTooShort { len } => write!(
                f,
                "ADMIN_KEY is {len} characters; it must be at least {MIN_ADMIN_KEY_CHARS}. Generate one with: openssl rand -hex 24"
            ),
            ConfigError::Invalid { var, reason } => write!(f, "{var} {reason}"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// Echo a (non-secret) setting value safely: graphic ASCII only, at most 40 characters.
fn show(v: &str) -> String {
    v.chars().map(|c| if c.is_ascii_graphic() { c } else { '?' }).take(40).collect()
}

fn read(get: &impl Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    get(name).filter(|v| !v.trim().is_empty())
}

impl Config {
    /// Errors come back in the order AWS_REGION, S3_BUCKET, SSM_PREFIX, ADMIN_KEY, PORT,
    /// BASE_URL. A value that is unset, empty or whitespace-only is missing.
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Config, Vec<ConfigError>> {
        let mut errs = Vec::new();

        let region = read(&get, "AWS_REGION");
        if region.is_none() {
            errs.push(ConfigError::Missing("AWS_REGION"));
        }
        let bucket = read(&get, "S3_BUCKET");
        if bucket.is_none() {
            errs.push(ConfigError::Missing("S3_BUCKET"));
        }

        let mut ssm_prefix = None;
        match read(&get, "SSM_PREFIX") {
            None => errs.push(ConfigError::Missing("SSM_PREFIX")),
            Some(raw) => {
                let raw = raw.trim();
                let mut p = if raw.starts_with('/') { raw.to_string() } else { format!("/{raw}") };
                while p.ends_with('/') {
                    p.pop();
                }
                let ok_chars = p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '/'));
                if p.is_empty() || !ok_chars || p.contains("//") {
                    errs.push(ConfigError::Invalid {
                        var: "SSM_PREFIX",
                        reason: format!(
                            "value \"{}\" is not a usable path. Use letters, digits, '_', '.', '-' and '/', for example SSM_PREFIX=/artifact-vault/prod.",
                            show(raw)
                        ),
                    });
                } else {
                    ssm_prefix = Some(p);
                }
            }
        }

        let mut admin_key = None;
        match get("ADMIN_KEY").filter(|v| !v.trim().is_empty()) {
            None => errs.push(ConfigError::Missing("ADMIN_KEY")),
            Some(k) => {
                let len = k.chars().count();
                if len < MIN_ADMIN_KEY_CHARS {
                    errs.push(ConfigError::AdminKeyTooShort { len });
                } else {
                    admin_key = Some(AdminKey::new(&k));
                }
            }
        }

        let mut port = 8080u16;
        if let Some(raw) = read(&get, "PORT") {
            match raw.trim().parse::<u16>() {
                Ok(p) if p > 0 => port = p,
                _ => errs.push(ConfigError::Invalid {
                    var: "PORT",
                    reason: format!("value \"{}\" is not a port number (1-65535).", show(raw.trim())),
                }),
            }
        }

        let mut base_url = None;
        if let Some(raw) = read(&get, "BASE_URL") {
            let raw = raw.trim();
            if raw.starts_with("http://") || raw.starts_with("https://") {
                base_url = Some(raw.trim_end_matches('/').to_string());
            } else {
                errs.push(ConfigError::Invalid {
                    var: "BASE_URL",
                    reason: format!("value \"{}\" must start with http:// or https://.", show(raw)),
                });
            }
        }

        if !errs.is_empty() {
            return Err(errs);
        }
        Ok(Config {
            region: region.unwrap().trim().to_string(),
            bucket: bucket.unwrap().trim().to_string(),
            ssm_prefix: ssm_prefix.unwrap(),
            admin_key: admin_key.unwrap(),
            base_url: base_url.unwrap_or_else(|| format!("http://localhost:{port}")),
            port,
        })
    }
}
