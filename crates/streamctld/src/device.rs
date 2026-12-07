//! Owns the hardware: finds the deck, redraws saved state, turns button
//! presses into events, and notices unplugging.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use elgato_streamdeck::asynchronous::{list_devices_async, refresh_device_list_async};
use elgato_streamdeck::{new_hidapi, AsyncStreamDeck, DeviceStateUpdate};
use streamctl_core::{DeviceInfo, Event, DEFAULT_LONG_PRESS_MS};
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
    let mut held: HashMap<u8, Held> = HashMap::new();
    loop {
        match reader.read(POLL_RATE_HZ).await {
            Ok(updates) => {
                for u in updates {
                    let ev = match u {
                        DeviceStateUpdate::ButtonDown(key) => {
                            key_down(shared, &mut held, key).await;
                            Event::ButtonDown { key }
                        }
                        DeviceStateUpdate::ButtonUp(key) => {
                            key_up(shared, &mut held, key).await;
                            Event::ButtonUp { key }
                        }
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

    for (_, h) in held {
        h.timer.abort();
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

/// Run a command detached, without a shell.
fn spawn_command(key: u8, what: &str, argv: &[String]) {
    info!(key, what, ?argv, "running command");
    match tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            let what = what.to_owned();
            tokio::spawn(async move {
                match child.wait().await {
                    Ok(st) if !st.success() => warn!(key, "{what} command exited with {st}"),
                    Err(e) => warn!(key, "{what} command failed: {e}"),
                    _ => {}
                }
            });
        }
        Err(e) => warn!(key, "cannot run {:?}: {e}", argv[0]),
    }
}

/// A key that is down and has a `long_press`: either the timer is still
/// running, or it already fired.
struct Held {
    timer: tokio::task::JoinHandle<()>,
    fired: Arc<AtomicBool>,
}

/// Decide what a touch or release means.
///
/// Without `long_press`, `press` fires immediately on touch. With it, the
/// key waits: holding past the threshold fires `long_press` (while still
/// held), and a release before that fires `press`.
async fn key_down(shared: &Shared, held: &mut HashMap<u8, Held>, key: u8) {
    let state = shared.inner.lock().await.keys.get(&key).cloned();
    let Some(state) = state else { return };
    match state.long_press {
        None => {
            if let Some(argv) = &state.press {
                spawn_command(key, "press", argv);
            }
        }
        Some(long) => {
            let fired = Arc::new(AtomicBool::new(false));
            let ms = state.long_press_ms.unwrap_or(DEFAULT_LONG_PRESS_MS);
            let flag = fired.clone();
            let timer = tokio::spawn(async move {
                sleep(Duration::from_millis(ms.into())).await;
                flag.store(true, Ordering::SeqCst);
                spawn_command(key, "long_press", &long);
            });
            if let Some(old) = held.insert(key, Held { timer, fired }) {
                old.timer.abort();
            }
        }
    }
}

async fn key_up(shared: &Shared, held: &mut HashMap<u8, Held>, key: u8) {
    let Some(h) = held.remove(&key) else { return };
    h.timer.abort();
    if !h.fired.load(Ordering::SeqCst) {
        let press = shared.inner.lock().await.keys.get(&key).and_then(|k| k.press.clone());
        if let Some(argv) = press {
            spawn_command(key, "press", &argv);
        }
    }
}
