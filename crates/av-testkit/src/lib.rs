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
