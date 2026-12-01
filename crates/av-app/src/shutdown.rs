//! SIGTERM / SIGINT handling and the 30 s drain.

use std::time::Duration;

/// Hard limit for in-flight downloads to finish after a stop signal.
pub const DRAIN_SECS: u64 = 30;

/// Resolves when SIGTERM or SIGINT arrives.
pub async fn signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).ok();
        let mut int = signal(SignalKind::interrupt()).ok();
        tokio::select! {
            _ = async { match term.as_mut() { Some(s) => { s.recv().await; } None => std::future::pending::<()>().await } } => {}
            _ = async { match int.as_mut() { Some(s) => { s.recv().await; } None => std::future::pending::<()>().await } } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Prints the stopping line, waits for `server` (graceful) up to the hard limit,
/// prints `stopped`.
pub async fn drain<F>(in_flight: usize, server: F)
where
    F: std::future::Future,
{
    eprintln!(
        "stopping: waiting up to {DRAIN_SECS} s for {in_flight} download{} to finish",
        if in_flight == 1 { "" } else { "s" }
    );
    let _ = tokio::time::timeout(Duration::from_secs(DRAIN_SECS), server).await;
    eprintln!("stopped");
}
