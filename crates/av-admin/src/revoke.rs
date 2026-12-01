//! `DELETE /files/{id}`: revoke a link. Idempotent; the store updates its cache at once.

use av_core::{fmt_ts, trunc_secs, ApiError, AppState, LinkId, RequireAdmin};
use axum::extract::{Path, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Map, Value};

pub async fn revoke(State(state): State<AppState>, _admin: RequireAdmin, Path(raw): Path<String>) -> Result<Response, ApiError> {
    let id = LinkId::parse(&raw).ok_or_else(ApiError::link_not_found)?;
    let mut rec = state.links.get(&id).await.map_err(ApiError::from)?.ok_or_else(ApiError::link_not_found)?;
    if rec.revoked_at.is_none() {
        rec.revoked_at = Some(trunc_secs(state.clock.now()));
        state.links.put(&rec).await.map_err(ApiError::from)?;
    }
    let at = rec.revoked_at.expect("set above");
    let mut m = Map::new();
    m.insert("id".into(), json!(rec.id));
    m.insert("name".into(), json!(rec.name));
    m.insert("status".into(), json!("revoked"));
    m.insert("revoked_at".into(), json!(fmt_ts(&at)));
    if let Some(n) = &rec.note {
        m.insert("note".into(), json!(n));
    }
    let bytes = serde_json::to_vec(&Value::Object(m)).map_err(|_| ApiError::internal())?;
    let mut resp = (StatusCode::OK, bytes).into_response();
    resp.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}
