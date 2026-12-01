//! Process flow: config report, bind, boot router, probes, banner, shutdown.
//! All output goes to stderr with `eprintln!`; the admin key is never printed.

use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use av_core::{AppState, Config, ConfigError, StoreError};
use axum::Router;

use crate::clock::SystemClock;
use crate::shutdown;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const PROBE_BUDGET: Duration = Duration::from_secs(9);

/// Description lines for the "missing" block (fixed order).
const MISSING_TABLE: &[(&str, &str)] = &[
    ("AWS_REGION", "the AWS region of the bucket, e.g. AWS_REGION=us-east-1"),
    ("S3_BUCKET", "the bucket that holds the files, e.g. S3_BUCKET=orkes-artifacts"),
    ("SSM_PREFIX", "the Parameter Store path for keys, e.g. SSM_PREFIX=/artifact-vault/prod"),
    (
        "ADMIN_KEY",
        "the key for uploads and admin calls, at least 16 characters; generate one with: openssl rand -hex 24",
    ),
];

/// Renders every config error as one report (pure, so it is easy to check).
pub fn render_config_errors(errors: &[ConfigError]) -> String {
    let mut out = format!("artifact-vault {VERSION}\n");
    let missing: Vec<&str> = errors
        .iter()
        .filter_map(|e| if let ConfigError::Missing(v) = e { Some(*v) } else { None })
        .collect();
    if !missing.is_empty() {
        let n = missing.len();
        if n == 1 {
            out.push_str("error: 1 setting is missing. Set it and start again:\n");
        } else {
            out.push_str(&format!("error: {n} settings are missing. Set them and start again:\n"));
        }
        for (var, desc) in MISSING_TABLE {
            if missing.contains(var) {
                out.push_str(&format!("  {var:<11} {desc}\n"));
            }
        }
        // Any other missing variable (not in the table) still gets named.
        for v in &missing {
            if !MISSING_TABLE.iter().any(|(k, _)| k == v) {
                out.push_str(&format!("  {v}\n"));
            }
        }
    }
    for e in errors {
        match e {
            ConfigError::Missing(_) => {}
            ConfigError::AdminKeyTooShort { len } => out.push_str(&format!(
                "error: ADMIN_KEY is {len} characters; it must be at least 16. Generate one with: openssl rand -hex 24\n"
            )),
            ConfigError::Invalid { var, reason } => out.push_str(&format!("error: {var} {reason}\n")),
        }
    }
    out
}

fn code_of(e: &StoreError) -> String {
    match e {
        StoreError::Denied { aws_code, .. }
        | StoreError::Unavailable { aws_code, .. }
        | StoreError::Other { aws_code } => aws_code.clone(),
        StoreError::Throttled { .. } => "ThrottlingException".to_string(),
        StoreError::NotFound => "NotFound".to_string(),
        StoreError::AlreadyExists => "AlreadyExists".to_string(),
    }
}

fn hint_for(code: &str, resource_is_s3: bool) -> &'static str {
    let lc = code.to_ascii_lowercase();
    if code == "NoSuchBucket" {
        "check S3_BUCKET and AWS_REGION."
    } else if lc.contains("credential") {
        "the service found no AWS credentials; attach an instance profile or IRSA role, or run aws sso login."
    } else if code.starts_with("AccessDenied") || code == "403" || lc.contains("denied") || lc.contains("forbidden") {
        "attach the policy in deploy/iam-policy.json to the instance or pod role."
    } else if code == "Timeout" || code.starts_with("Dispatch") || lc.contains("connect") || lc.contains("timeout") {
        if resource_is_s3 {
            "check the network path to AWS (S3 gateway VPC endpoint or NAT route)."
        } else {
            "check the network path to AWS (SSM interface endpoint or NAT route)."
        }
    } else {
        "check AWS_REGION, the role's permissions and the network path to AWS."
    }
}

fn print_probe_failure(resource: &str, code: &str, is_s3: bool) {
    eprintln!("error: cannot use {resource} (AWS said {code}).");
    eprintln!("       {}", hint_for(code, is_s3));
}

fn bind_fail(port: u16, err: &std::io::Error) -> ExitCode {
    eprintln!("error: cannot listen on 0.0.0.0:{port} ({err})");
    ExitCode::from(2)
}

pub async fn run() -> ExitCode {
    let t0 = Instant::now();
    let base_url_set = std::env::var("BASE_URL").map(|v| !v.trim().is_empty()).unwrap_or(false);

    let cfg = match Config::from_env(|k| std::env::var(k).ok()) {
        Ok(c) => c,
        Err(errors) => {
            eprint!("{}", render_config_errors(&errors));
            return ExitCode::from(2);
        }
    };

    crate::logging::init_tracing();

    let addr = SocketAddr::from(([0, 0, 0, 0], cfg.port));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => return bind_fail(cfg.port, &e),
    };

    // Boot router: health answers at once, everything else 503 "starting".
    let cell: Arc<OnceLock<Router>> = Arc::new(OnceLock::new());
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let boot = crate::boot::boot_router(cell.clone());
    let mut server = tokio::spawn(async move {
        let mut rx = stop_rx;
        let _ = axum::serve(listener, boot)
            .with_graceful_shutdown(async move {
                let _ = rx.wait_for(|v| *v).await;
            })
            .await;
    });

    // Probes under one deadline.
    let deadline = tokio::time::Instant::from_std(t0 + PROBE_BUDGET);
    let connected = tokio::time::timeout_at(deadline, av_store::connect(&cfg)).await;
    let (links, objects) = match connected {
        Ok(Ok(pair)) => pair,
        other => {
            let code = match other {
                Ok(Err(e)) => code_of(&e),
                _ => "Timeout".to_string(),
            };
            print_probe_failure(&format!("s3://{}", cfg.bucket), &code, true);
            print_probe_failure(&format!("ssm {}", cfg.ssm_prefix), &code, false);
            server.abort();
            return ExitCode::from(3);
        }
    };

    let timed = |ok: Result<Result<(), StoreError>, tokio::time::error::Elapsed>| match ok {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(code_of(&e)),
        Err(_) => Err("Timeout".to_string()),
    };
    let ((s3_res, s3_ms), (ssm_res, ssm_ms)) = tokio::join!(
        async {
            let s = Instant::now();
            let r = timed(tokio::time::timeout_at(deadline, objects.probe()).await);
            (r, s.elapsed().as_millis())
        },
        async {
            let s = Instant::now();
            let r = timed(tokio::time::timeout_at(deadline, links.probe()).await);
            (r, s.elapsed().as_millis())
        }
    );
    let mut failed = false;
    if let Err(code) = &s3_res {
        print_probe_failure(&format!("s3://{}", cfg.bucket), code, true);
        failed = true;
    }
    if let Err(code) = &ssm_res {
        print_probe_failure(&format!("ssm {}", cfg.ssm_prefix), code, false);
        failed = true;
    }
    if failed {
        server.abort();
        return ExitCode::from(3);
    }

    let state = AppState {
        cfg: Arc::new(cfg.clone()),
        links,
        objects,
        clock: Arc::new(SystemClock),
    };
    let _ = cell.set(crate::build_routes(state));

    eprintln!("artifact-vault {VERSION}");
    eprintln!("  region     {}", cfg.region);
    eprintln!("  storage    s3://{}/   ok ({s3_ms} ms)", cfg.bucket);
    eprintln!("  key store  ssm {}   ok ({ssm_ms} ms)", cfg.ssm_prefix);
    eprintln!("  admin key  set");
    if base_url_set {
        eprintln!("  base url   {}", cfg.base_url);
    } else {
        eprintln!(
            "  base url   (not set) links use http://localhost:{}; set BASE_URL=https://… for public links",
            cfg.port
        );
    }
    eprintln!("  listening  http://0.0.0.0:{}", cfg.port);
    eprintln!("ready in {:.2} s", t0.elapsed().as_secs_f64());

    tokio::select! {
        _ = shutdown::signal() => {}
        _ = &mut server => { return ExitCode::from(1); }
    }
    let _ = stop_tx.send(true);
    shutdown::drain(crate::logging::in_flight(), &mut server).await;
    ExitCode::SUCCESS
}
