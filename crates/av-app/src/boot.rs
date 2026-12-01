use crate::health::health;
use av_core::ApiError;
use axum::{
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use std::sync::{Arc, OnceLock};
use tower::ServiceExt;

/// `cell` must hold `build_routes(state)`, not `build_router`.
/// Served from the first instant: health answers 200; everything else answers 503 `starting`
/// until `cell` holds the real router.
pub fn boot_router(cell: Arc<OnceLock<Router>>) -> Router {
    // The layers (request id, access log, error normalisation) wrap everything here once;
    // `cell` holds the layer-free routes (`build_routes`), so nothing is logged twice.
    crate::with_layers(
        Router::new()
            .route("/health", get(health))
            .route("/healthz", get(health))
            .fallback(gate)
            .with_state(cell),
    )
}

async fn gate(State(cell): State<Arc<OnceLock<Router>>>, req: Request) -> Response {
    match cell.get() {
        Some(router) => match router.clone().oneshot(req).await {
            Ok(resp) => resp,
            Err(never) => match never {},
        },
        None => ApiError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "starting",
            reason: "Service Starting".to_string(),
            sentence: "The service is still starting; try again in a few seconds.".to_string(),
            retry_after: Some(2),
            www_authenticate: false,
        }
        .into_response(),
    }
}
