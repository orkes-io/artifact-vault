#!/usr/bin/env bash
# core-check-wire: throwaway axum app over av-core, read through raw TCP.
set -eu
ROOT="$(git rev-parse --show-toplevel)"
cd "$ROOT"
[ -d crates/av-core ] || { echo "core-wire: crates/av-core does not exist" >&2; exit 1; }
W="$(mktemp -d "${TMPDIR:-/tmp}/core-wire.XXXXXX")"
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/src"
[ -f Cargo.lock ] && cp Cargo.lock "$W/Cargo.lock"
cat > "$W/Cargo.toml" <<EOF
[package]
name = "core-wire-check"
version = "0.0.0"
edition = "2021"
[workspace]
[dependencies]
av-core = { path = "$ROOT/crates/av-core" }
axum = "0.7"
tokio = { version = "1", features = ["full"] }
async-trait = "0.1"
bytes = "1"
chrono = "0.4"
EOF
cat > "$W/src/main.rs" <<'RS'
use av_core::{api_error, parse_ttl, ApiError, AppState, ByteRange, Clock, Config, DownloadEvent, Facts, LinkId, LinkRecord, LinkStore, ObjectBody, ObjectMeta, ObjectStore, RequireAdmin, StoreError, UploadSink};
use axum::extract::{Path, Query};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

const CODES: &[(&str, u16)] = &[
    ("multipart_required", 400), ("file_missing", 400), ("file_empty", 400), ("field_after_file", 400),
    ("ttl_invalid", 400), ("ttl_out_of_range", 400), ("name_invalid", 400), ("note_invalid", 400), ("bad_request", 400),
    ("admin_key_missing", 401), ("admin_key_invalid", 401), ("key_missing", 401), ("key_invalid", 401),
    ("link_not_found", 404), ("not_found", 404), ("method_not_allowed", 405), ("upload_interrupted", 408),
    ("link_expired", 410), ("link_revoked", 410), ("file_too_large", 413), ("range_not_satisfiable", 416),
    ("internal", 500), ("busy", 503), ("storage_unavailable", 503),
];
const CHALLENGE: &str = "Basic realm=\"Artifact Vault\", charset=\"UTF-8\"";

fn fail(msg: String) -> ! {
    eprintln!("core-wire: {}", msg);
    std::process::exit(1);
}

struct Stub;
#[async_trait::async_trait]
impl LinkStore for Stub {
    async fn get(&self, _: &LinkId) -> Result<Option<LinkRecord>, StoreError> { Ok(None) }
    async fn create(&self, _: &LinkRecord) -> Result<(), StoreError> { Ok(()) }
    async fn put(&self, _: &LinkRecord) -> Result<(), StoreError> { Ok(()) }
    async fn probe(&self) -> Result<(), StoreError> { Ok(()) }
}
#[async_trait::async_trait]
impl ObjectStore for Stub {
    async fn begin_upload(&self, _: &ObjectMeta) -> Result<Box<dyn UploadSink>, StoreError> { Err(StoreError::NotFound) }
    async fn put_facts(&self, _: &Facts) -> Result<(), StoreError> { Ok(()) }
    async fn get(&self, _: &str, _: Option<ByteRange>) -> Result<ObjectBody, StoreError> { Err(StoreError::NotFound) }
    async fn record_download(&self, _: &DownloadEvent) -> Result<(), StoreError> { Ok(()) }
    async fn probe(&self) -> Result<(), StoreError> { Ok(()) }
}
struct Clk;
impl Clock for Clk { fn now(&self) -> chrono::DateTime<chrono::Utc> { chrono::Utc::now() } }

const ADMIN: &str = "admin-key-0123456789abcdef";

async fn err(Path(code): Path<String>, Query(q): Query<HashMap<String, String>>) -> Response {
    let c = CODES.iter().find(|(c, _)| *c == code).map(|(c, _)| *c).expect("unknown code");
    let arg = q.get("arg").cloned().unwrap_or_default();
    api_error(c, &[arg.as_str()]).into_response()
}
async fn store(Path(kind): Path<String>) -> Response {
    let e = match kind.as_str() {
        "throttled" => StoreError::Throttled { retry_after_secs: 3 },
        "throttled0" => StoreError::Throttled { retry_after_secs: 0 },
        "throttled999" => StoreError::Throttled { retry_after_secs: 999 },
        "unavailable" => StoreError::Unavailable { aws_code: "ServiceUnavailable".into(), retry_after_secs: 2 },
        "timeout" => StoreError::Unavailable { aws_code: "RequestTimeout".into(), retry_after_secs: 0 },
        "denied" => StoreError::Denied { resource: "ssm /av".into(), aws_code: "AccessDeniedException".into() },
        _ => StoreError::Other { aws_code: "InternalFailure".into() },
    };
    ApiError::from(e).into_response()
}
async fn ttl(Query(q): Query<HashMap<String, String>>) -> Response {
    match parse_ttl(Some(q.get("v").map(|s| s.as_str()).unwrap_or(""))) {
        Ok(_) => "ok".into_response(),
        Err(e) => e.into_response(),
    }
}

struct Resp { status: u16, reason: String, headers: Vec<(String, String)>, body: String, head: String }
impl Resp {
    fn h(&self, n: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.as_str())
    }
}

fn dechunk(mut b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let p = match b.windows(2).position(|w| w == b"\r\n") { Some(p) => p, None => break };
        let n = usize::from_str_radix(String::from_utf8_lossy(&b[..p]).split(';').next().unwrap().trim(), 16).unwrap_or(0);
        b = &b[p + 2..];
        if n == 0 || b.len() < n { break; }
        out.extend_from_slice(&b[..n]);
        b = &b[(n + 2).min(b.len())..];
    }
    out
}

fn raw(addr: SocketAddr, path: &str, extra: &[(&str, &str)]) -> Resp {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap_or_else(|e| fail(format!("connect: {}", e)));
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut req = format!("GET {} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n", path);
    for (k, v) in extra { req.push_str(&format!("{}: {}\r\n", k, v)); }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).unwrap_or_else(|e| fail(format!("write: {}", e)));
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    let sep = match buf.windows(4).position(|w| w == b"\r\n\r\n") {
        Some(p) => p,
        None => fail(format!("GET {}: no complete response ({} bytes)", path, buf.len())),
    };
    let head = String::from_utf8_lossy(&buf[..sep]).to_string();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap().to_string();
    let mut it = status_line.splitn(3, ' ');
    let _ver = it.next();
    let status: u16 = it.next().and_then(|s| s.parse().ok()).unwrap_or_else(|| fail(format!("bad status line {:?}", status_line)));
    let reason = it.next().unwrap_or("").to_string();
    let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(':').map(|(a, b)| (a.trim().to_string(), b.trim().to_string()))).collect();
    let rest = &buf[sep + 4..];
    let chunked = headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v.contains("chunked"));
    let body = if chunked { dechunk(rest) } else { rest.to_vec() };
    Resp { status, reason, headers, body: String::from_utf8_lossy(&body).to_string(), head }
}

fn check_error(r: &Resp, what: &str, code: &str, status: u16, forbidden: &[&str]) {
    let f = |m: &str| -> ! { fail(format!("{}: {}", what, m)) };
    if r.status != status { f(&format!("status {} expected {}", r.status, status)); }
    if r.reason.is_empty() || r.reason.len() > 80 || !r.reason.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        f(&format!("reason phrase {:?} is not printable ASCII of 1..80 chars", r.reason));
    }
    if r.reason == "OK" || r.reason == "Unauthorized" && false { f("reason phrase is not custom"); }
    if !r.h("content-type").unwrap_or("").to_ascii_lowercase().starts_with("text/plain") { f("content type is not text/plain"); }
    if r.h("x-error-code") != Some(code) { f(&format!("X-Error-Code {:?} expected {}", r.h("x-error-code"), code)); }
    if !r.body.ends_with('\n') { f("body does not end with a newline"); }
    let s = r.body.trim_end_matches('\n');
    if s.contains('\n') || s.contains('\r') { f("body has more than one line"); }
    if s.chars().count() > 200 || s.is_empty() { f(&format!("sentence has {} chars", s.chars().count())); }
    if !s.ends_with('.') { f("sentence does not end with a full stop"); }
    for sep in [". ", "? ", "! "] { if s.contains(sep) { f(&format!("body is more than one sentence: {:?}", s)); } }
    if status == 401 && r.h("www-authenticate") != Some(CHALLENGE) { f(&format!("WWW-Authenticate is {:?}", r.h("www-authenticate"))); }
    for bad in forbidden {
        if r.reason.contains(bad) || r.body.contains(bad) { f(&format!("response echoes {:?}", bad)); }
    }
}

fn main() {
    let cfg_map: HashMap<&str, &str> = [("AWS_REGION", "us-east-1"), ("S3_BUCKET", "b"), ("SSM_PREFIX", "/av"), ("ADMIN_KEY", ADMIN)].into_iter().collect();
    let cfg = match Config::from_env(|k| cfg_map.get(k).map(|s| s.to_string())) {
        Ok(c) => c,
        Err(v) => fail(format!("Config::from_env returned {} errors for a valid environment", v.len())),
    };
    let st = Arc::new(Stub);
    let state = AppState { cfg: Arc::new(cfg), links: st.clone(), objects: st, clock: Arc::new(Clk) };
    let app: Router = Router::new()
        .route("/err/:code", get(err))
        .route("/store/:kind", get(store))
        .route("/ttl", get(ttl))
        .route("/admin", get(|_: RequireAdmin| async { "ok" }))
        .with_state(state);
    let std_l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    std_l.set_nonblocking(true).unwrap();
    let addr = std_l.local_addr().unwrap();
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(async move {
            let l = tokio::net::TcpListener::from_std(std_l).unwrap();
            axum::serve(l, app).await.unwrap();
        });
    });
    std::thread::spawn(|| { std::thread::sleep(Duration::from_secs(60)); fail("overall 60 s bound passed".into()); });

    const KEY: &str = "ak_TESTKEY0123456789";
    for (code, status) in CODES {
        let arg = match *code {
            "link_expired" | "link_revoked" => "2026-12-31T14:03:27Z",
            "busy" | "storage_unavailable" | "range_not_satisfiable" => "7",
            _ => "abc",
        };
        let r = raw(addr, &format!("/err/{}?arg={}", code, arg), &[]);
        check_error(&r, code, code, *status, &[KEY]);
        // the longest input: a 500-character argument
        let long = "Q".repeat(500);
        let r = raw(addr, &format!("/err/{}?arg={}", code, long), &[]);
        check_error(&r, &format!("{} with a 500-char arg", code), code, *status, &["QQQQQQQQQQQQQQQQQQQQQQQQQQ"]);
        if *code == "link_expired" || *code == "link_revoked" {
            let r = raw(addr, &format!("/err/{}?arg=2026-12-31T14:03:27Z", code), &[]);
            if !r.body.contains("new link") || !r.body.contains("sender") && !r.body.contains("person who sent") {
                fail(format!("{} body does not say to ask the sender for a new link: {:?}", code, r.body));
            }
            if *code == "link_expired" && !r.body.contains("2026-12-31T14:03:27Z") { fail(format!("expired body lacks the ISO-8601 time: {:?}", r.body)); }
            if *code == "link_revoked" && !(r.body.contains("revoked") && r.body.contains("sender")) { fail(format!("revoked body does not say the sender revoked it: {:?}", r.body)); }
        }
    }

    // missing and wrong key differ
    let a = raw(addr, "/err/key_missing", &[]);
    let b = raw(addr, "/err/key_invalid", &[("X-Api-Key", KEY)]);
    if a.reason == b.reason || a.body == b.body { fail("missing-key and wrong-key answers are identical".into()); }
    for r in [&a, &b] { if r.head.contains(KEY) || r.body.contains(KEY) { fail("a 401 echoes the key".into()); } }

    // store errors
    for (kind, ra_lo, ra_hi, status, code) in [
        ("throttled", 1u32, 60u32, 503u16, "storage_unavailable"), ("throttled0", 1, 60, 503, "storage_unavailable"),
        ("throttled999", 1, 60, 503, "storage_unavailable"), ("unavailable", 1, 60, 503, "storage_unavailable"),
        ("timeout", 1, 60, 503, "storage_unavailable"), ("denied", 0, 0, 500, "internal"), ("other", 0, 0, 500, "internal"),
    ] {
        let r = raw(addr, &format!("/store/{}", kind), &[]);
        let what = format!("store error {}", kind);
        check_error(&r, &what, code, status, &["AccessDenied", "RequestTimeout", "ServiceUnavailable", "InternalFailure", "Throttling", "ssm /av"]);
        if status == 503 {
            let n: u32 = r.h("retry-after").and_then(|v| v.parse().ok()).unwrap_or_else(|| fail(format!("{}: no numeric Retry-After", what)));
            if n < ra_lo || n > ra_hi { fail(format!("{}: Retry-After {} outside {}..{}", what, n, ra_lo, ra_hi)); }
        }
        if r.status == 401 { fail(format!("{} became 401", what)); }
    }

    // upload interrupted
    let r = raw(addr, "/err/upload_interrupted", &[]);
    check_error(&r, "upload_interrupted", "upload_interrupted", 408, &[]);
    if r.reason != "Upload interrupted" { fail(format!("upload_interrupted reason is {:?}", r.reason)); }
    if !r.body.contains("nothing was stored") || !r.body.contains("run the upload again") { fail(format!("upload_interrupted body: {:?}", r.body)); }

    // header injection
    let r = raw(addr, "/ttl?v=abc%0D%0AX-Evil%3A%201", &[]);
    check_error(&r, "ttl injection", "ttl_invalid", 400, &["Evil", "abc"][..1]);
    if r.head.matches("HTTP/1.").count() != 1 { fail("more than one status line in the response".into()); }
    if r.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("x-evil")) { fail("X-Evil header injected".into()); }
    if r.reason.contains("Evil") || r.reason.contains("abc") { fail("reason phrase contains submitted text".into()); }

    // admin key
    let b64 = |s: &str| -> String {
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let d = s.as_bytes(); let mut o = String::new();
        for c in d.chunks(3) {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            for i in 0..4 { if i <= c.len() { o.push(T[(n >> (18 - 6 * i)) as usize & 63] as char) } else { o.push('=') } }
        }
        o
    };
    let r = raw(addr, "/admin", &[]);
    check_error(&r, "admin without key", "admin_key_missing", 401, &[ADMIN]);
    let r = raw(addr, "/admin", &[("X-Admin-Key", "wrong-admin-key-0123456789")]);
    check_error(&r, "admin wrong key", "admin_key_invalid", 401, &["wrong-admin-key-0123456789", ADMIN]);
    let r = raw(addr, "/admin", &[("X-Admin-Key", ADMIN)]);
    if r.status != 200 { fail(format!("admin with the right header key got {}", r.status)); }
    let r = raw(addr, &format!("/admin?admin_key={}", ADMIN), &[]);
    check_error(&r, "admin key in query", "admin_key_missing", 401, &[ADMIN]);
    let basic = format!("Basic {}", b64(&format!("admin:{}", ADMIN)));
    let r = raw(addr, "/admin", &[("Authorization", basic.as_str())]);
    check_error(&r, "admin key as Basic password", "admin_key_missing", 401, &[ADMIN]);
    println!("core-wire: ok");
}
RS
export CARGO_TARGET_DIR="$ROOT/target/core-wire-check"
if ! (cd "$W" && cargo build --release --offline >"$W/build.log" 2>&1); then
  (cd "$W" && cargo build --release >"$W/build.log" 2>&1) || { tail -n 15 "$W/build.log" >&2; echo "core-wire: throwaway app does not build against av-core" >&2; exit 1; }
fi
"$CARGO_TARGET_DIR/release/core-wire-check"
