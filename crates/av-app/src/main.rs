//! `artifact-vault` binary: all logic lives in the library so tests can reuse the router.

#[tokio::main]
async fn main() -> std::process::ExitCode {
    av_app::run().await
}
