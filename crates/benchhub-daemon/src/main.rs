//! `benchhubd` — BenchHub Background Benchmark and Telemetry Daemon.

use benchhub_daemon::{
    default_socket_path, parse_parent_pid_env, serve_unix_socket, wait_for_process_exit,
    DaemonRuntime,
};
use std::sync::Arc;
use tokio::sync::watch;

/// Sends `tracing` events to stderr. Only warnings and errors are printed unless `BENCHHUB_LOG`
/// selects another level (`error`, `warn`, `info`, `debug`, `trace`).
fn init_logging() {
    let level = std::env::var("BENCHHUB_LOG")
        .ok()
        .and_then(|raw| raw.trim().parse::<tracing::Level>().ok())
        .unwrap_or(tracing::Level::WARN);
    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .init();
}

// The daemon mostly waits for I/O and must not compete with the benchmarks it measures, so two
// workers are enough regardless of the core count.
#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    init_logging();

    let socket_path = default_socket_path();
    let runtime: Arc<DaemonRuntime> = DaemonRuntime::new_default().await?;

    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    if let Some(parent_pid) = parse_parent_pid_env() {
        let rt_parent = Arc::clone(&runtime);
        let tx_parent = shutdown_tx.clone();
        tokio::spawn(async move {
            wait_for_process_exit(parent_pid).await;
            tracing::info!(
                "Parent GUI process {} is gone; shutting down daemon",
                parent_pid
            );
            rt_parent.cancel_active_for_shutdown().await;
            let _ = tx_parent.send(true);
        });
    }

    let rt_sig = Arc::clone(&runtime);
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let mut sigterm = signal(SignalKind::terminate()).ok();
            let mut sigint = signal(SignalKind::interrupt()).ok();
            tokio::select! {
                _ = async {
                    if let Some(ref mut s) = sigterm {
                        s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {},
                _ = async {
                    if let Some(ref mut s) = sigint {
                        s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {},
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        rt_sig.cancel_active_for_shutdown().await;
        let _ = shutdown_tx.send(true);
    });

    tracing::info!("Starting daemon socket at {}", socket_path.display());
    serve_unix_socket(runtime, socket_path, shutdown_rx).await
}
