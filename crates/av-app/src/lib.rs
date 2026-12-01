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

/// The routes only (admin, download, health), without the cross-cutting layers.
/// The real binary serves these behind `boot_router`, which applies the layers once.
pub fn build_routes(state: AppState) -> Router {
    Router::new()
        .merge(av_admin::routes())
        .merge(av_download::routes())
        .route("/health", axum::routing::get(health::health))
        .route("/healthz", axum::routing::get(health::health))
        .with_state(state)
}

/// Cross-cutting layers, outermost first: catch-panic, request id + access log, normalize.
pub fn with_layers(router: Router) -> Router {
    use axum::response::IntoResponse;
    router
        .layer(axum::middleware::map_response(normalize::normalize))
        .layer(axum::middleware::from_fn(logging::access_log))
        .layer(CatchPanicLayer::custom(|_err: Box<dyn std::any::Any + Send + 'static>| {
            av_core::api_error("internal", &[]).into_response()
        }))
}

/// The full application router (routes plus layers); used by the test server.
pub fn build_router(state: AppState) -> Router {
    with_layers(build_routes(state))
}
