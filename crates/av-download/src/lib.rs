//! av-download: `GET|HEAD /f/{id}` and `/f/{id}/{filename}`.

mod headers;
mod key;
mod range;
mod serve;
mod stream;

use axum::routing::get;
use axum::Router;
use av_core::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/f/:id", get(serve::serve))
        .route("/f/:id/*name", get(serve::serve))
}
