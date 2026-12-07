//! Owns the hardware: finds the deck, redraws saved state, turns button
//! presses into events, and notices unplugging.

use std::sync::Arc;
use std::time::Duration;

use elgato_streamdeck::asynchronous::{list_devices_async, refresh_device_list_async};
use elgato_streamdeck::{new_hidapi, AsyncStreamDeck, DeviceStateUpdate};
use streamctl_core::{DeviceInfo, Event};
use tokio::time::sleep;
use tracing::{info, warn};

use crate::state::Shared;

const SCAN_INTERVAL: Duration = Duration::from_secs(2);
const POLL_RATE_HZ: f32 = 60.0;

pub async fn run(shared: Arc<Shared>) {
    let mut hid = loop {
        match new_hidapi() {
            Ok(h) => break h,
            Err(e) => {
                warn!("cannot initialise hidapi: {e}");
                sleep(SCAN_INTERVAL).await;
            }
        }
    };

    loop {
        if let Err(e) = refresh_device_list_async(&mut hid) {
            warn!("device scan failed: {e}");
        } else if let Some((kind, serial)) = list_devices_async(&hid).into_iter().next() {
            match AsyncStreamDeck::connect(&hid, kind, &serial) {
                Ok(dev) => session(&shared, dev, serial).await,
                Err(e) => warn!("found {kind:?} ({serial}) but cannot open it: {e}"),
            }
        }
        sleep(SCAN_INTERVAL).await;
    }
}

async fn session(shared: &Shared, dev: AsyncStreamDeck, serial: String) {
    let kind = dev.kind();
    let info = DeviceInfo {
        model: format!("{kind:?}"),
        serial,
        key_count: kind.key_count(),
        columns: kind.column_count(),
        rows: kind.row_count(),
    };
    info!(model = %info.model, serial = %info.serial, "deck connected");

    // Redraw the saved layout, then publish the device, all under one lock.
    {
        let mut inner = shared.inner.lock().await;
        if let Err(e) = restore(&dev, &inner).await {
            warn!("could not draw initial state: {e}");
            return;
        }
        inner.device = Some((dev.clone(), info.clone()));
    }
    let _ = shared.events.send(Event::DeviceConnected { device: info });

    let reader = dev.get_reader();
    loop {
        match reader.read(POLL_RATE_HZ).await {
            Ok(updates) => {
                for u in updates {
                    let ev = match u {
                        DeviceStateUpdate::ButtonDown(key) => {
                            run_press(shared, key).await;
                            Event::ButtonDown { key }
                        }
                        DeviceStateUpdate::ButtonUp(key) => Event::ButtonUp { key },
                        _ => continue,
                    };
                    let _ = shared.events.send(ev);
                }
            }
            Err(e) => {
                warn!("deck read failed, assuming it was unplugged: {e}");
                break;
            }
        }
    }

    shared.inner.lock().await.device = None;
    let _ = shared.events.send(Event::DeviceDisconnected);
    info!("deck disconnected");
}

async fn restore(dev: &AsyncStreamDeck, inner: &crate::state::Inner) -> Result<(), elgato_streamdeck::StreamDeckError> {
    dev.set_brightness(inner.brightness).await?;
    dev.clear_all_button_images().await?;
    draw_keys(dev, inner).await?;
    dev.flush().await
}

/// Draw every key image (no flush).
pub async fn draw_keys(dev: &AsyncStreamDeck, inner: &crate::state::Inner) -> Result<(), elgato_streamdeck::StreamDeckError> {
    for (key, state) in &inner.keys {
        if let Some(img) = &state.image {
            dev.set_button_image(*key, img.clone()).await?;
        }
    }
    Ok(())
}

/// Run a key's `press` command, detached, without a shell.
async fn run_press(shared: &Shared, key: u8) {
    let argv = shared.inner.lock().await.keys.get(&key).and_then(|k| k.press.clone());
    let Some(argv) = argv else { return };
    info!(key, ?argv, "running press command");
    match tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            tokio::spawn(async move {
                match child.wait().await {
                    Ok(st) if !st.success() => warn!(key, "press command exited with {st}"),
                    Err(e) => warn!(key, "press command failed: {e}"),
                    _ => {}
                }
            });
        }
        Err(e) => warn!(key, "cannot run {:?}: {e}", argv[0]),
    }
}

