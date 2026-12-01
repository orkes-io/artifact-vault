//! av-admin: `POST /files` (streaming upload) and `DELETE /files/{id}` (revoke).

mod guard;
mod handoff;
mod revoke;
mod upload;
mod util;

use axum::extract::DefaultBodyLimit;
use axum::routing::{delete, post};
use axum::Router;
use av_core::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/files", post(upload::upload).layer(DefaultBodyLimit::disable()))
        .route("/files/:id", delete(revoke::revoke))
}
