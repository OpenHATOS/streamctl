mod device;
mod plugins;
mod server;
mod state;

use std::sync::Arc;

use anyhow::Result;
use tracing::info;

#[tokio::main]
async fn main() -> Result<()> {
    let _telemetry = streamctl_telemetry::init("streamctld");
    device::mark_started();
    info!(
        version = env!("CARGO_PKG_VERSION"),
        pid = std::process::id(),
        "daemon started"
    );
    streamctl_telemetry::metrics().daemon_starts.add(1, &[]);

    let shared = Arc::new(state::Shared::new());
    match state::load_saved() {
        Ok(Some((brightness, built))) => {
            info!("restored last applied config");
            let mut inner = shared.inner.lock().await;
            inner.brightness = brightness;
            inner.keys = built.keys;
            inner.plugins = built.plugins;
            inner.plugin_cfg = built.plugin_cfg;
        }
        Ok(None) => {}
        Err(e) => state::report_config_error("ignoring saved config", &e),
    }
    let socket = streamctl_core::socket_path()?;

    let manager = tokio::spawn(device::run(shared.clone()));
    let server = tokio::spawn(server::run(shared.clone(), socket.clone()));

    let reason = tokio::select! {
        _ = shutdown_signal() => "signal",
        r = server => { r??; "server_exited" }
        r = manager => { r?; "device_manager_exited" }
    };

    info!(
        reason,
        uptime_s = device::uptime().as_secs(),
        "shutting down"
    );
    streamctl_telemetry::metrics()
        .daemon_shutdowns
        .add(1, &[opentelemetry::KeyValue::new("reason", reason)]);
    let _ = std::fs::remove_file(&socket);
    Ok(())
}

/// Resolves on Ctrl-C or SIGTERM (what `systemctl stop` sends), so the daemon
/// shuts down cleanly and flushes its telemetry.
async fn shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    match signal(SignalKind::terminate()) {
        Ok(mut term) => {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        }
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}
