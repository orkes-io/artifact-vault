use axum::{
    http::{header, StatusCode},
    response::{IntoResponse, Response},
};

/// Router- or framework-made errors (no `X-Error-Code`) become core's plain-text errors.
pub async fn normalize(resp: Response) -> Response {
    let status = resp.status();
    if status.as_u16() < 400 || resp.headers().contains_key("x-error-code") {
        return resp;
    }
    let code = match status {
        StatusCode::NOT_FOUND => "not_found",
        StatusCode::METHOD_NOT_ALLOWED => "method_not_allowed",
        StatusCode::PAYLOAD_TOO_LARGE => "file_too_large",
        s if s.is_server_error() => "internal",
        _ => "bad_request",
    };
    let allow = resp.headers().get(header::ALLOW).cloned();
    let mut err = av_core::api_error(code, &[]).into_response();
    // keep the original status when core's table maps the code to a different one
    if err.status() != status {
        *err.status_mut() = status;
    }
    if let Some(a) = allow {
        err.headers_mut().insert(header::ALLOW, a);
    }
    err
}
