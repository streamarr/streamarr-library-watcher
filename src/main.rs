use std::process::ExitCode;

use streamarr_library_watcher::Settings;
use tokio::signal::unix::{SignalKind, signal};
use tracing::{error, info};

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt().init();

    let settings = match Settings::from_env() {
        Ok(settings) => settings,
        Err(error) => {
            error!(%error, "The library watcher refuses to start");
            return ExitCode::FAILURE;
        }
    };
    // Docker and Kubernetes stop a container with SIGTERM.
    let mut terminate = match signal(SignalKind::terminate()) {
        Ok(terminate) => terminate,
        Err(error) => {
            error!(%error, "The library watcher cannot receive SIGTERM");
            return ExitCode::FAILURE;
        }
    };
    info!("The library watcher started");
    let shutdown = async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    };

    match streamarr_library_watcher::run(settings, shutdown).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            error!(%error, "The library watcher stopped");
            ExitCode::FAILURE
        }
    }
}
