mod device;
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
