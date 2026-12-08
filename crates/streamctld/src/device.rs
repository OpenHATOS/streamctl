//! Owns the hardware: finds the deck, redraws saved state, turns button
//! presses into events, and notices unplugging.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use elgato_streamdeck::asynchronous::{list_devices_async, refresh_device_list_async};
use elgato_streamdeck::{new_hidapi, AsyncStreamDeck, DeviceStateUpdate};
use streamctl_core::{DeviceInfo, Event, KeyAction, Plugin, PluginCall, DEFAULT_LONG_PRESS_MS};
use tokio::time::sleep;
use tracing::{info, warn};

use crate::plugins::Registry;
use crate::state::Shared;

const SCAN_INTERVAL: Duration = Duration::from_secs(2);
const POLL_RATE_HZ: f32 = 60.0;
/// Upper bound for one plugin action. A multi-button sequence opens one
/// connection per button, each with its own shorter limit, so this is generous.
const ACTION_TIMEOUT: Duration = Duration::from_secs(15);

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

/// Run what a key is set to do, without blocking the key loop.
fn run_action(key: u8, what: &str, action: &KeyAction, plugins: &Registry) {
    match action {
        KeyAction::Command(argv) => spawn_command(key, what, argv),
        KeyAction::Plugin(call) => {
            let Some(plugin) = plugins.get(&call.plugin).cloned() else {
                warn!(key, "{what}: plugin {:?} is not configured", call.plugin);
                return;
            };
            info!(key, what, plugin = %call.plugin, action = %call.action, "running plugin action");
            let (call, what) = (call.clone(), what.to_owned());
            tokio::spawn(async move {
                if let Err(e) = call_plugin(plugin.as_ref(), &call, ACTION_TIMEOUT).await {
                    warn!(key, "{what} {}:{} failed: {e}", call.plugin, call.action);
                }
            });
        }
    }
}

async fn call_plugin(plugin: &dyn Plugin, call: &PluginCall, limit: Duration) -> Result<(), String> {
    match tokio::time::timeout(limit, plugin.invoke(&call.action, &call.args)).await {
        Ok(r) => r.map_err(|e| e.to_string()),
        Err(_) => Err(format!("timed out after {limit:?}")),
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
    let (state, plugins) = {
        let inner = shared.inner.lock().await;
        (inner.keys.get(&key).cloned(), inner.plugins.clone())
    };
    let Some(state) = state else { return };
    match state.long_press {
        None => {
            if let Some(action) = &state.press {
                run_action(key, "press", action, &plugins);
            }
        }
        Some(long) => {
            let fired = Arc::new(AtomicBool::new(false));
            let ms = state.long_press_ms.unwrap_or(DEFAULT_LONG_PRESS_MS);
            let flag = fired.clone();
            let timer = tokio::spawn(async move {
                sleep(Duration::from_millis(ms.into())).await;
                flag.store(true, Ordering::SeqCst);
                run_action(key, "long_press", &long, &plugins);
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
        let (press, plugins) = {
            let inner = shared.inner.lock().await;
            (inner.keys.get(&key).and_then(|k| k.press.clone()), inner.plugins.clone())
        };
        if let Some(action) = press {
            run_action(key, "press", &action, &plugins);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use streamctl_core::{Args, BoxFuture, PluginError};

    struct Fake {
        calls: AtomicUsize,
        hang: bool,
    }

    impl Plugin for Fake {
        fn validate(&self, _: &str, _: &Args) -> Result<(), PluginError> {
            Ok(())
        }
        fn invoke<'a>(&'a self, _: &'a str, _: &'a Args) -> BoxFuture<'a, Result<(), PluginError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let hang = self.hang;
            Box::pin(async move {
                if hang {
                    sleep(Duration::from_secs(60)).await;
                }
                Ok(())
            })
        }
    }

    fn call() -> PluginCall {
        PluginCall { plugin: "fake".into(), action: "go".into(), args: Args::new() }
    }

    #[tokio::test]
    async fn plugin_call_runs_and_times_out_without_blocking_the_next() {
        let _cap = streamctl_telemetry::testing::capture();
        let slow = Fake { calls: AtomicUsize::new(0), hang: true };
        let err = call_plugin(&slow, &call(), Duration::from_millis(50)).await.unwrap_err();
        assert!(err.contains("timed out"), "{err}");

        let fast = Fake { calls: AtomicUsize::new(0), hang: false };
        call_plugin(&fast, &call(), Duration::from_millis(50)).await.unwrap();
        assert_eq!(fast.calls.load(Ordering::SeqCst), 1);
    }
}
