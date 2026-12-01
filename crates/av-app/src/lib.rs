//! av-app: the `artifact-vault` binary's library half (router, boot gate, health, logging).
pub mod boot;
pub mod clock;
pub mod health;
pub mod logging;
pub mod normalize;
pub mod shutdown;
pub mod startup;

pub use boot::boot_router;
pub use startup::run;

use av_core::AppState;
use axum::Router;
use tower_http::catch_panic::CatchPanicLayer;

/// The full application router. Layers, outermost first: catch-panic, request id + access log, normalize.
pub fn build_router(state: AppState) -> Router {
    use axum::response::IntoResponse;
    Router::new()
        .merge(av_admin::routes())
        .merge(av_download::routes())
        .route("/health", axum::routing::get(health::health))
        .route("/healthz", axum::routing::get(health::health))
        .with_state(state)
        .layer(axum::middleware::map_response(normalize::normalize))
        .layer(axum::middleware::from_fn(logging::access_log))
        .layer(CatchPanicLayer::custom(|_err: Box<dyn std::any::Any + Send + 'static>| {
            av_core::api_error("internal", &[]).into_response()
        }))
}
