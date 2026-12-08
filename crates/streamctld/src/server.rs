//! Unix-socket control server: one JSON request per line.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use streamctl_core::{Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tracing::{debug, info, warn};

use crate::state::{build_keys, diff, load_source, persist, KeyState, Shared};

pub async fn run(shared: Arc<Shared>, path: PathBuf) -> Result<()> {
    if path.exists() {
        // A live daemon would accept the connection; otherwise the file is stale.
        if UnixStream::connect(&path).await.is_ok() {
            anyhow::bail!("another streamctld is already listening on {}", path.display());
        }
        std::fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path).with_context(|| format!("binding {}", path.display()))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    info!(socket = %path.display(), "listening");

    loop {
        let (stream, _) = listener.accept().await?;
        let shared = shared.clone();
        tokio::spawn(async move {
            if let Err(e) = handle(shared, stream).await {
                debug!("client connection ended: {e}");
            }
        });
    }
}

async fn send(w: &mut (impl AsyncWriteExt + Unpin), resp: &Response) -> Result<()> {
    let mut line = serde_json::to_vec(resp)?;
    line.push(b'\n');
    w.write_all(&line).await?;
    Ok(())
}

async fn handle(shared: Arc<Shared>, stream: UnixStream) -> Result<()> {
    let (r, mut w) = stream.into_split();
    let mut lines = BufReader::new(r).lines();
    let mut events: Option<tokio::sync::broadcast::Receiver<_>> = None;

    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else { return Ok(()) };
                let resp = match serde_json::from_str::<Request>(&line) {
                    Ok(Request::Subscribe) => {
                        events = Some(shared.events.subscribe());
                        Response::Ok
                    }
                    Ok(req) => dispatch(&shared, req).await,
                    Err(e) => Response::Error { message: format!("bad request: {e}") },
                };
                send(&mut w, &resp).await?;
            }
            ev = async { events.as_mut().unwrap().recv().await }, if events.is_some() => {
                match ev {
                    Ok(ev) => send(&mut w, &Response::Event(ev)).await?,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => warn!("subscriber lagged by {n} events"),
                    Err(_) => return Ok(()),
                }
            }
        }
    }
}

async fn dispatch(shared: &Shared, req: Request) -> Response {
    match apply(shared, req).await {
        Ok(resp) => resp,
        Err(e) => Response::Error { message: format!("{e:#}") },
    }
}

async fn apply(shared: &Shared, req: Request) -> Result<Response> {
    let mut inner = shared.inner.lock().await;
    match req {
        Request::Status => {
            return Ok(Response::Status {
                version: env!("CARGO_PKG_VERSION").into(),
                device: inner.device.as_ref().map(|(_, i)| i.clone()),
            })
        }
        Request::GetConfig => return Ok(Response::Config { config: inner.config() }),
        Request::Apply { config } => {
            if let Some((_, info)) = &inner.device {
                if let Some((&k, _)) = config.keys.iter().find(|(&k, _)| k >= info.key_count) {
                    anyhow::bail!("key {k} out of range (deck has {})", info.key_count);
                }
            }
            let built = tokio::task::spawn_blocking({
                let config = config.clone();
                move || build_keys(&config)
            })
            .await??;

            let old = inner.config();
            inner.brightness = config.effective_brightness();
            inner.keys = built.keys;
            inner.plugins = built.plugins;
            inner.plugin_cfg = built.plugin_cfg;
            let new = inner.config();

            if let Some((dev, _)) = &inner.device {
                dev.set_brightness(inner.brightness).await?;
                dev.clear_all_button_images().await?;
                crate::device::draw_keys(dev, &inner).await?;
                dev.flush().await?;
            }
            let to_save = new.clone();
            match tokio::task::spawn_blocking(move || persist(&to_save)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::warn!("could not save config: {e:#}"),
                Err(e) => tracing::warn!("could not save config: {e}"),
            }
            return Ok(Response::Applied { changes: diff(&old, &new) });
        }
        Request::Subscribe => unreachable!("handled by the connection loop"),
        Request::SetBrightness { percent } => {
            anyhow::ensure!(percent <= 100, "brightness must be 0-100");
            inner.brightness = percent;
            if let Some((dev, _)) = &inner.device {
                dev.set_brightness(percent).await?;
            }
        }
        Request::SetKey { key, source } => {
            check_key(&inner, key)?;
            let (img, source) = tokio::task::spawn_blocking(move || load_source(&source).map(|i| (i, source))).await??;
            let entry = inner.keys.entry(key).or_insert_with(KeyState::default);
            entry.source = Some(source);
            entry.image = Some(img.clone());
            if let Some((dev, _)) = &inner.device {
                dev.set_button_image(key, img).await?;
                dev.flush().await?;
            }
        }
        Request::ClearKey { key } => {
            check_key(&inner, key)?;
            inner.keys.remove(&key);
            if let Some((dev, _)) = &inner.device {
                dev.clear_button_image(key).await?;
                dev.flush().await?;
            }
        }
        Request::ClearAll => {
            inner.keys.clear();
            if let Some((dev, _)) = &inner.device {
                dev.clear_all_button_images().await?;
                dev.flush().await?;
            }
        }
    }
    Ok(Response::Ok)
}

fn check_key(inner: &crate::state::Inner, key: u8) -> Result<()> {
    if let Some((_, info)) = &inner.device {
        anyhow::ensure!(key < info.key_count, "key {key} out of range (deck has {})", info.key_count);
    }
    Ok(())
}
