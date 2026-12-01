use axum::{
    body::Body,
    extract::Request,
    http::HeaderValue,
    middleware::Next,
    response::Response,
};
use http_body::{Body as HttpBody, Frame, SizeHint};
use rand::Rng;
use std::{
    pin::Pin,
    sync::atomic::{AtomicUsize, Ordering},
    task::{Context, Poll},
    time::Instant,
};

const FILTER: &str = "info,aws_smithy_runtime=warn,hyper=warn,aws_sdk_s3=warn,aws_sdk_ssm=warn";
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

/// Responses whose body has not yet ended or been dropped.
pub fn in_flight() -> usize {
    IN_FLIGHT.load(Ordering::SeqCst)
}

/// stderr tracing with a fixed filter; RUST_LOG is deliberately ignored.
pub fn init_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(FILTER))
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .try_init();
}

#[derive(Clone)]
pub struct RequestId(pub String);

fn new_request_id() -> String {
    const A: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut rng = rand::thread_rng();
    let s: String = (0..20).map(|_| A[rng.gen_range(0..A.len())] as char).collect();
    format!("req_{s}")
}

fn link_id(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/f/").or_else(|| path.strip_prefix("/files/"))?;
    let id = rest.split('/').next()?;
    (!id.is_empty()).then_some(id)
}

struct LogBody {
    inner: Body,
    line: String,
    suffix: String,
    bytes: u64,
    start: Instant,
    ended: bool,
}

impl LogBody {
    fn emit(&mut self, complete: bool) {
        if std::mem::replace(&mut self.ended, true) {
            return;
        }
        IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
        let secs = self.start.elapsed().as_secs_f64();
        let tail = if complete { "" } else { " complete=false" };
        tracing::info!("{} {} {:.3}s{}{}", self.line, self.bytes, secs, self.suffix, tail);
    }
}

impl HttpBody for LogBody {
    type Data = bytes::Bytes;
    type Error = axum::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = &mut *self;
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                if let Some(d) = frame.data_ref() {
                    this.bytes += d.len() as u64;
                }
                Poll::Ready(Some(Ok(frame)))
            }
            Poll::Ready(Some(Err(e))) => {
                this.emit(false);
                Poll::Ready(Some(Err(e)))
            }
            Poll::Ready(None) => {
                this.emit(true);
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl Drop for LogBody {
    fn drop(&mut self) {
        self.emit(false);
    }
}

/// Request id + path-only access log. Never logs the query, headers, body fields or IPs.
pub async fn access_log(mut req: Request, next: Next) -> Response {
    let start = Instant::now();
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let rid = new_request_id();
    req.extensions_mut().insert(RequestId(rid.clone()));
    let mut resp = next.run(req).await;
    if let Ok(v) = HeaderValue::from_str(&rid) {
        resp.headers_mut().insert("x-request-id", v);
    }
    let id = link_id(&path).map(|i| format!(" id={i}")).unwrap_or_default();
    let suffix = format!("{id} req={rid}");
    let line = format!(
        "{} {} {:?} {}",
        chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ"),
        method,
        path,
        resp.status().as_u16()
    );
    IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
    let (parts, body) = resp.into_parts();
    let body = Body::new(LogBody { inner: body, line, suffix, bytes: 0, start, ended: false });
    Response::from_parts(parts, body)
}
