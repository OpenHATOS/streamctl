mod device;
mod plugins;
mod server;
mod state;

use std::sync::Arc;

use anyhow::Result;
use tracing::info;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "streamctld=info".into()),
        )
        .init();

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
        Err(e) => tracing::warn!("ignoring saved config: {e:#}"),
    }
    let socket = streamctl_core::socket_path()?;

    let manager = tokio::spawn(device::run(shared.clone()));
    let server = tokio::spawn(server::run(shared.clone(), socket.clone()));

    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        r = server => r??,
        r = manager => r?,
    }

    info!("shutting down");
    let _ = std::fs::remove_file(&socket);
    Ok(())
}
