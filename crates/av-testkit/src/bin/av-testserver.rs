//! `av-testserver`: the real router over MemStore + TestClock, with `/__test/*` control routes.
use av_core::{AppState, Clock, Config};
use av_testkit::memstore::{FaultKind, FaultSpec, Method, Target};
use av_testkit::{seed, MemStore, TestClock};
use axum::extract::{Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone)]
struct Ctx {
    mem: MemStore,
    clock: Arc<TestClock>,
}

type Q = Query<HashMap<String, String>>;

async fn advance(State(c): State<Ctx>, Query(q): Q) -> String {
    let n: i64 = q.get("secs").and_then(|s| s.parse().ok()).unwrap_or(0);
    c.clock.advance(n);
    format!("ok {}\n", c.clock.now().to_rfc3339())
}

async fn fault(State(c): State<Ctx>, Query(q): Q) -> (axum::http::StatusCode, String) {
    let kind = q.get("kind").map(String::as_str).unwrap_or("off");
    let ms: u64 = q.get("ms").and_then(|s| s.parse().ok()).unwrap_or(1000);
    if kind == "off" {
        c.mem.clear_faults();
        return (axum::http::StatusCode::OK, "cleared\n".into());
    }
    let target = match q.get("target").map(String::as_str) {
        Some("links") => Target::Links,
        Some("objects") => Target::Objects,
        _ => return (axum::http::StatusCode::BAD_REQUEST, "target must be links or objects\n".into()),
    };
    let kind = match kind {
        "throttle" => FaultKind::Throttle { retry_after_secs: q.get("retry_after").and_then(|s| s.parse().ok()).unwrap_or(1) },
        "unavailable" => FaultKind::Unavailable,
        "slow" => FaultKind::Slow(Duration::from_millis(ms)),
        _ => return (axum::http::StatusCode::BAD_REQUEST, "unknown kind\n".into()),
    };
    let method = q.get("method").and_then(|m| Method::parse(m));
    if q.contains_key("method") && method.is_none() {
        return (axum::http::StatusCode::BAD_REQUEST, "unknown method\n".into());
    }
    let remaining = q.get("count").and_then(|s| s.parse().ok());
    c.mem.set_fault(FaultSpec { target, method, kind, remaining });
    (axum::http::StatusCode::OK, "armed\n".into())
}

async fn stats(State(c): State<Ctx>) -> Json<serde_json::Value> {
    Json(c.mem.stats())
}
async fn dump(State(c): State<Ctx>) -> Json<serde_json::Value> {
    Json(c.mem.dump())
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt().with_writer(std::io::stderr).with_max_level(tracing::Level::DEBUG).init();
    let env = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
    let admin = env("ADMIN_KEY", "test-admin-key-0123456789abcdef");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().unwrap();
    let base = format!("http://127.0.0.1:{}", addr.port());
    let vars: HashMap<&str, String> = HashMap::from([
        ("AWS_REGION", "us-east-1".to_string()),
        ("S3_BUCKET", "test-bucket".to_string()),
        ("SSM_PREFIX", "/test".to_string()),
        ("ADMIN_KEY", admin),
        ("BASE_URL", base.clone()),
        ("PORT", addr.port().to_string()),
    ]);
    let cfg = Config::from_env(|k| vars.get(k).cloned()).unwrap_or_else(|_| panic!("test config invalid"));

    let mem = MemStore::new();
    let clock = Arc::new(TestClock::new());
    let mode = env("AV_SEED", "none");
    if mode != "none" {
        let opts = seed::SeedOpts {
            cap: env("AV_SEED_CAP", "1048576").parse().unwrap_or(1 << 20),
            big_cap: env("AV_SEED_BIG_CAP", "67108864").parse().unwrap_or(64 << 20),
            named_only: mode == "named",
        };
        let big = std::env::var("AV_TEST_BIG").is_ok();
        let opts = if big { seed::SeedOpts { big_cap: 1 << 30, ..opts } } else { opts };
        seed::load(&mem, clock.as_ref(), opts);
    }

    let state = AppState {
        cfg: Arc::new(cfg),
        links: Arc::new(mem.clone()),
        objects: Arc::new(mem.clone()),
        clock: clock.clone(),
    };
    let test = Router::new()
        .route("/__test/advance", post(advance))
        .route("/__test/fault", post(fault))
        .route("/__test/stats", get(stats))
        .route("/__test/dump", get(dump))
        .with_state(Ctx { mem, clock });
    // Compose app + test routes first, then apply the shared layers once, so unmatched
    // paths (e.g. `/files/../etc`) get core's plain-text errors, not an empty framework 404.
    let app = av_testkit::test_app_with(state, test);

    println!("LISTENING {base}");
    let _ = std::io::stdout().flush();
    axum::serve(listener, app).await.expect("serve");
}
