//! Application state, the clock, and the admin-key extractor.

use crate::config::Config;
use crate::error::ApiError;
use crate::store::{LinkStore, ObjectStore};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use chrono::{DateTime, Utc};
use std::sync::Arc;

/// All "now" comes from here so tests can move time.
pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> DateTime<Utc>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub links: Arc<dyn LinkStore>,
    pub objects: Arc<dyn ObjectStore>,
    pub clock: Arc<dyn Clock>,
}

/// Axum extractor: reads only the `X-Admin-Key` header (never the query string or Basic,
/// so the admin key cannot reach a URL log). It runs on request parts, so it rejects
/// before any body byte is read. 401 `admin_key_missing` / `admin_key_invalid`.
pub struct RequireAdmin;

#[async_trait::async_trait]
impl FromRequestParts<AppState> for RequireAdmin {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let presented = match parts.headers.get("x-admin-key") {
            None => return Err(ApiError::admin_key_missing()),
            Some(v) => match v.to_str() {
                Ok(s) => s,
                Err(_) => return Err(ApiError::admin_key_invalid()),
            },
        };
        if presented.is_empty() {
            return Err(ApiError::admin_key_missing());
        }
        if state.cfg.admin_key.verify(presented) {
            Ok(RequireAdmin)
        } else {
            Err(ApiError::admin_key_invalid())
        }
    }
}
