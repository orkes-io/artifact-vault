//! av-testkit: in-memory stores, test clock, seed loader and the `av-testserver` helper.
pub mod clock;
pub mod memstore;
pub mod seed;

pub use clock::TestClock;
pub use memstore::{pattern_fill, pattern_sha256, pattern_stream, FaultKind, FaultSpec, MemStore, Method, Target};

/// The full application router around a state (same as the binary's).
pub fn test_app(state: av_core::AppState) -> axum::Router {
    av_app::build_router(state)
}

/// The application routes plus extra (test-control) routes, composed *before* the shared
/// layers are applied, so every unmatched path, wrong method or framework error (including
/// ones next to `/__test/*`) still goes through app normalisation and the access log.
pub fn test_app_with(state: av_core::AppState, extra: axum::Router) -> axum::Router {
    av_app::with_layers(av_app::build_routes(state).merge(extra))
}
