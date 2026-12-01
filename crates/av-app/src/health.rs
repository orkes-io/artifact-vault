use axum::http::{header, StatusCode};

/// `200 ok`: no key, no state, no store call.
pub async fn health() -> (StatusCode, [(header::HeaderName, &'static str); 1], &'static str) {
    (StatusCode::OK, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], "ok\n")
}
