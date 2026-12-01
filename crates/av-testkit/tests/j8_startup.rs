//! J8: the REAL `artifact-vault` binary fails fast and names every problem.
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Once;
use std::time::{Duration, Instant};

static BUILD: Once = Once::new();

fn bin() -> PathBuf {
    BUILD.call_once(|| {
        let st = Command::new("cargo").args(["build", "--release", "-p", "av-app"]).status().expect("cargo");
        assert!(st.success(), "cargo build av-app failed");
    });
    let ts = PathBuf::from(env!("CARGO_BIN_EXE_av-testserver"));
    ts.parent().unwrap().join("artifact-vault")
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Run with exactly `env`, wait up to `limit`. Returns (exit code, elapsed, stdout, stderr).
fn run(env: &[(&str, String)], limit: Duration) -> (Option<i32>, Duration, String, String) {
    let mut c = Command::new(bin());
    c.env_clear().env("PATH", std::env::var("PATH").unwrap_or_default());
    for (k, v) in env {
        c.env(k, v);
    }
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let t = Instant::now();
    let mut child = c.spawn().expect("spawn artifact-vault");
    loop {
        if let Some(st) = child.try_wait().unwrap() {
            let o = child.wait_with_output().unwrap();
            return (st.code(), t.elapsed(), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into());
        }
        if t.elapsed() > limit {
            let _ = child.kill();
            let o = child.wait_with_output().unwrap();
            return (None, t.elapsed(), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn e(k: &'static str, v: &str) -> (&'static str, String) {
    (k, v.to_string())
}

#[test]
fn missing_variables_are_all_named_within_2s() {
    let (code, el, _o, err) = run(&[e("AWS_REGION", "us-east-1"), e("ADMIN_KEY", "0123456789abcdef0123")], Duration::from_secs(5));
    assert!(matches!(code, Some(c) if c != 0), "must exit non-zero, got {code:?}; stderr {err}");
    assert!(el <= Duration::from_secs(2), "took {el:?}");
    assert!(err.contains("S3_BUCKET") && err.contains("SSM_PREFIX"), "stderr must name both: {err}");
    assert!(!err.contains("0123456789abcdef0123"), "admin key leaked");
}

#[test]
fn short_admin_key_is_refused_with_a_hint() {
    let (code, el, _o, err) = run(
        &[e("AWS_REGION", "us-east-1"), e("S3_BUCKET", "b"), e("SSM_PREFIX", "/p"), e("ADMIN_KEY", "short")],
        Duration::from_secs(5),
    );
    assert!(matches!(code, Some(c) if c != 0), "got {code:?}");
    assert!(el <= Duration::from_secs(2), "took {el:?}");
    assert!(err.contains("ADMIN_KEY") && (err.contains("16") || err.contains("openssl")), "no hint: {err}");
}

#[test]
fn unreachable_bucket_exits_within_10s_naming_resource_and_code() {
    let dead = free_port();
    let (code, el, out, err) = run(
        &[
            e("AWS_REGION", "us-east-1"),
            e("S3_BUCKET", "av-no-such-bucket"),
            e("SSM_PREFIX", "/av-no-such"),
            e("ADMIN_KEY", "0123456789abcdef0123"),
            e("AWS_ENDPOINT_URL", &format!("http://127.0.0.1:{dead}")),
            e("AWS_ACCESS_KEY_ID", "test"),
            e("AWS_SECRET_ACCESS_KEY", "test"),
            e("PORT", &free_port().to_string()),
        ],
        Duration::from_secs(12),
    );
    assert!(matches!(code, Some(c) if c != 0), "must exit non-zero, got {code:?}; stderr {err}");
    assert!(el <= Duration::from_secs(10), "took {el:?}");
    assert!(err.contains("av-no-such-bucket") || err.contains("av-no-such"), "must name the resource: {err}");
    assert!(regex::Regex::new(r"[A-Z][a-z]+(?:[A-Z][A-Za-z]+)+").unwrap().is_match(&err), "must carry an AWS error code: {err}");
    assert!(!out.to_lowercase().contains("listening"), "must not announce listening: {out}");
    assert!(!err.contains("0123456789abcdef0123") && !out.contains("0123456789abcdef0123"));
}
