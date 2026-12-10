//! Owns the hardware: finds the deck, redraws saved state, turns button
//! presses into events, and notices unplugging.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use elgato_streamdeck::asynchronous::{list_devices_async, refresh_device_list_async};
use elgato_streamdeck::{new_hidapi, AsyncStreamDeck, DeviceStateUpdate, StreamDeckError};
use opentelemetry::KeyValue;
use streamctl_core::{
    DeviceInfo, Event, KeyAction, Plugin, PluginCall, PluginError, DEFAULT_LONG_PRESS_MS,
};
use streamctl_telemetry::{hash_serial, metrics};
use tokio::task::JoinHandle;
use tokio::time::sleep;
use tracing::field::Empty;
use tracing::{info, info_span, warn, Instrument};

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

    // Whether the last scan found nothing, so a missing deck is logged once, not every scan.
    let mut missing = false;
    loop {
        if let Err(e) = refresh_device_list_async(&mut hid) {
            record_scan("error");
            warn!(target: "streamctld::local", "device scan failed: {e}");
            warn!(target: "streamctld::export", "device scan failed");
        } else if let Some((kind, serial)) = list_devices_async(&hid).into_iter().next() {
            record_scan("found");
            missing = false;
            match AsyncStreamDeck::connect(&hid, kind, &serial) {
                Ok(dev) => session(&shared, dev, serial).await,
                Err(e) => report_open_failure(&format!("{kind:?}"), &serial, &e),
            }
        } else {
            record_scan("none");
            if !std::mem::replace(&mut missing, true) {
                info!(since_disconnect_ms = ?since_last_disconnect().map(|d| d.as_millis()), "no deck found while scanning");
            }
        }
        sleep(SCAN_INTERVAL).await;
    }
}

fn record_scan(result: &'static str) {
    metrics()
        .deck_scans
        .add(1, &[KeyValue::new("result", result)]);
}

/// When the daemon process started, for "uptime" on events.
static STARTED: OnceLock<Instant> = OnceLock::new();
/// When the last deck session ended, to show how long a deck was gone.
static LAST_DISCONNECT: Mutex<Option<Instant>> = Mutex::new(None);

/// Call once at daemon start.
pub fn mark_started() {
    STARTED.get_or_init(Instant::now);
}

pub fn uptime() -> Duration {
    STARTED.get().map_or(Duration::ZERO, Instant::elapsed)
}

fn since_last_disconnect() -> Option<Duration> {
    LAST_DISCONNECT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .map(|t| t.elapsed())
}

/// A fixed label for a driver error. The error text itself can name a
/// `/dev/hidraw*` path, so only this goes to telemetry.
fn error_kind(e: &StreamDeckError) -> &'static str {
    match e {
        StreamDeckError::HidError(_) => "hid",
        StreamDeckError::ImageError(_) => "image",
        StreamDeckError::JoinError(_) => "join",
        StreamDeckError::PoisonError => "poison",
        StreamDeckError::NoScreen | StreamDeckError::InvalidKeyIndex => "bad_key",
        _ => "other",
    }
}

/// Run one write to the deck as its own span, timed, and counted if it fails.
/// A deck that goes blank without any step failing shows up as a normal-looking
/// trace, which is itself the clue: compare step timings with a good run.
pub(crate) async fn deck_step<T>(
    step: &'static str,
    fut: impl Future<Output = Result<T, StreamDeckError>>,
) -> Result<T, StreamDeckError> {
    let span = info_span!("deck.step", step, outcome = Empty, error.kind = Empty);
    let started = Instant::now();
    let res = fut.instrument(span.clone()).await;
    let secs = started.elapsed().as_secs_f64();
    let outcome = if res.is_ok() { "ok" } else { "error" };
    span.record("outcome", outcome);
    let m = metrics();
    m.deck_step_duration.record(
        secs,
        &[
            KeyValue::new("step", step),
            KeyValue::new("outcome", outcome),
        ],
    );
    if let Err(e) = &res {
        let kind = error_kind(e);
        span.record("error.kind", kind);
        m.deck_step_errors.add(
            1,
            &[
                KeyValue::new("step", step),
                KeyValue::new("error.kind", kind),
            ],
        );
        warn!(target: "streamctld::local", step, "deck step failed: {e}");
        warn!(target: "streamctld::export", step, error_kind = kind, "deck step failed");
    }
    res
}

/// Set brightness, blank every key, draw the wanted images and push them.
/// `reason` says why: "connect" or "apply".
pub async fn redraw(
    dev: &AsyncStreamDeck,
    inner: &crate::state::Inner,
    reason: &'static str,
) -> Result<(), StreamDeckError> {
    let keys_wanted = inner.keys.len();
    let keys_with_image = inner.keys.values().filter(|k| k.image.is_some()).count();
    let span = info_span!(
        "device.redraw",
        reason,
        keys_wanted,
        keys_with_image,
        brightness = inner.brightness,
        outcome = Empty
    );
    let started = Instant::now();
    let res = async {
        deck_step("set_brightness", dev.set_brightness(inner.brightness)).await?;
        deck_step("clear_all", dev.clear_all_button_images()).await?;
        draw_keys(dev, inner).await?;
        deck_step("flush", dev.flush()).await
    }
    .instrument(span.clone())
    .await;
    let outcome = if res.is_ok() { "ok" } else { "error" };
    span.record("outcome", outcome);
    let took = started.elapsed();
    metrics().deck_redraw_duration.record(
        took.as_secs_f64(),
        &[
            KeyValue::new("reason", reason),
            KeyValue::new("outcome", outcome),
        ],
    );
    info!(
        reason,
        outcome,
        keys_wanted,
        keys_with_image,
        brightness = inner.brightness,
        took_ms = took.as_millis() as u64,
        "deck redrawn"
    );
    res
}

/// The full error (it can name a `/dev/hidraw*` path) stays on stderr; telemetry
/// gets a fixed message and the serial hash.
fn report_open_failure(model: &str, serial: &str, e: &dyn std::fmt::Display) {
    let hash = hash_serial(serial);
    warn!(target: "streamctld::local", "found {model} ({hash}) but cannot open it: {e}");
    warn!(target: "streamctld::export", serial_hash = %hash, "found a deck but cannot open it");
    metrics().deck_open_failures.add(1, &[]);
}

/// Telemetry for a deck coming online. The raw serial never leaves the
/// process in telemetry: only a short hash of it.
fn record_connect(info: &DeviceInfo, reconnect: bool) {
    info!(
        model = %info.model,
        serial_hash = %hash_serial(&info.serial),
        reconnect,
        since_disconnect_ms = ?since_last_disconnect().map(|d| d.as_millis()),
        daemon_uptime_ms = uptime().as_millis() as u64,
        "deck connected"
    );
    let m = metrics();
    m.deck_connected.add(1, &[]);
    if reconnect {
        m.deck_reconnects.add(1, &[]);
    }
}

fn record_disconnect(info: &DeviceInfo, connected_for: Duration, end: &'static str) {
    info!(model = %info.model, serial_hash = %hash_serial(&info.serial), end, connected_for_ms = connected_for.as_millis() as u64, "deck disconnected");
    let m = metrics();
    m.deck_connected.add(-1, &[]);
    m.deck_disconnects.add(1, &[KeyValue::new("end", end)]);
    m.deck_session_duration
        .record(connected_for.as_secs_f64(), &[KeyValue::new("end", end)]);
    *LAST_DISCONNECT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
}

/// Whether a deck has been connected earlier in this process.
static CONNECTED_BEFORE: AtomicBool = AtomicBool::new(false);

async fn session(shared: &Shared, dev: AsyncStreamDeck, serial: String) {
    let kind = dev.kind();
    let info = DeviceInfo {
        model: format!("{kind:?}"),
        serial,
        key_count: kind.key_count(),
        columns: kind.column_count(),
        rows: kind.row_count(),
    };
    let span =
        info_span!("device.session", model = %info.model, serial_hash = %hash_serial(&info.serial));
    run_session(shared, dev, info).instrument(span).await
}

async fn run_session(shared: &Shared, dev: AsyncStreamDeck, info: DeviceInfo) {
    // Redraw the saved layout, then publish the device, all under one lock.
    {
        let mut inner = shared.inner.lock().await;
        if redraw(&dev, &inner, "connect").await.is_err() {
            warn!("could not draw initial state");
            return;
        }
        inner.device = Some((dev.clone(), info.clone()));
    }
    let connected_at = Instant::now();
    record_connect(&info, CONNECTED_BEFORE.swap(true, Ordering::SeqCst));
    probe(&dev).await;
    let _ = shared.events.send(Event::DeviceConnected {
        device: info.clone(),
    });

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
                warn!(target: "streamctld::local", "deck read failed, assuming it was unplugged: {e}");
                warn!(target: "streamctld::export", error_kind = error_kind(&e), "deck read failed, assuming it was unplugged");
                break;
            }
        }
    }

    for (_, h) in held {
        h.timer.abort();
    }
    shared.inner.lock().await.device = None;
    let _ = shared.events.send(Event::DeviceDisconnected);
    record_disconnect(&info, connected_at.elapsed(), "read_error");
}

/// Ask the deck for its firmware version right after drawing. The deck has no
/// way to read back what it shows, but this proves it still answers, how fast,
/// and which firmware it runs. A failure is recorded, never fatal.
async fn probe(dev: &AsyncStreamDeck) {
    if let Ok(v) = deck_step("firmware_version", dev.firmware_version()).await {
        info!(firmware = %v, "deck answered after redraw");
    }
}

/// Draw every key image (no flush).
async fn draw_keys(
    dev: &AsyncStreamDeck,
    inner: &crate::state::Inner,
) -> Result<(), StreamDeckError> {
    for (key, state) in &inner.keys {
        if let Some(img) = &state.image {
            deck_step("set_button_image", dev.set_button_image(*key, img.clone()))
                .instrument(info_span!("deck.key", key = *key))
                .await?;
        }
    }
    Ok(())
}

/// The program's file name, not its path: paths name users and directories.
fn program_name(argv0: &str) -> String {
    std::path::Path::new(argv0)
        .file_name()
        .map_or_else(|| argv0.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Run a command detached, without a shell. The returned task waits for it to
/// finish, records how it went, and ends with the command.
fn spawn_command(key: u8, what: &str, argv: &[String]) -> Option<JoinHandle<()>> {
    // Program name only: arguments can hold secrets and must not reach telemetry.
    let program = program_name(&argv[0]);
    info!(key, what, program = %program, "running command");
    let started = Instant::now();
    let child = tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .spawn();
    match child {
        Ok(mut child) => {
            let what = what.to_owned();
            let task = async move {
                let outcome = match child.wait().await {
                    Ok(st) if st.success() => Outcome::Ok,
                    Ok(st) => {
                        warn!(target: "streamctld::local", key, "{what} command exited with {st}");
                        warn!(target: "streamctld::export", key, "{what} command exited unsuccessfully");
                        Outcome::Error(String::new())
                    }
                    Err(e) => {
                        warn!(target: "streamctld::local", key, "{what} command failed: {e}");
                        warn!(target: "streamctld::export", key, "{what} command failed");
                        Outcome::Error(String::new())
                    }
                };
                record_action("command", "run", &outcome, started);
            };
            Some(tokio::spawn(task.in_current_span()))
        }
        Err(e) => {
            warn!(target: "streamctld::local", key, "cannot run {program:?}: {e}");
            warn!(target: "streamctld::export", key, "cannot run command ({})", e.kind());
            record_action("command", "run", &Outcome::Error(String::new()), started);
            None
        }
    }
}

/// Run what a key is set to do, without blocking the key loop. A plugin
/// action runs in a spawned task, whose handle is returned (tests await it).
fn run_action(
    key: u8,
    what: &str,
    action: &KeyAction,
    plugins: &Registry,
) -> Option<JoinHandle<()>> {
    run_action_with(key, what, action, plugins, ACTION_TIMEOUT)
}

/// Spans and metrics carry the key, tap/long, and the plugin and action
/// names: never arguments, argv or hosts.
fn run_action_with(
    key: u8,
    what: &str,
    action: &KeyAction,
    plugins: &Registry,
    limit: Duration,
) -> Option<JoinHandle<()>> {
    let kind = if what == "long_press" { "long" } else { "tap" };
    let (action_kind, plugin_name, plugin_action) = match action {
        KeyAction::Command(_) => ("command", "", ""),
        KeyAction::Plugin(c) => ("plugin", c.plugin.as_str(), c.action.as_str()),
    };
    let span = info_span!(parent: None, "key.press", key, kind, action_kind, plugin = plugin_name, plugin.action = plugin_action, command.program = Empty);
    metrics().key_presses.add(
        1,
        &[
            KeyValue::new("key", key.to_string()),
            KeyValue::new("kind", kind),
            KeyValue::new("action_kind", action_kind),
            KeyValue::new("plugin", plugin_name.to_owned()),
            KeyValue::new("plugin.action", plugin_action.to_owned()),
        ],
    );
    match action {
        KeyAction::Command(argv) => {
            span.record("command.program", program_name(&argv[0]).as_str());
            span.in_scope(|| info_span!("action.run").in_scope(|| spawn_command(key, what, argv)))
        }
        KeyAction::Plugin(call) => {
            let Some(plugin) = plugins.get(&call.plugin).cloned() else {
                warn!(key, "{what}: plugin {:?} is not configured", call.plugin);
                record_action(
                    &call.plugin,
                    &call.action,
                    &Outcome::Error("plugin not configured".into()),
                    Instant::now(),
                );
                return None;
            };
            let (call, what) = (call.clone(), what.to_owned());
            let work = async move {
                info!(key, what = %what, plugin = %call.plugin, action = %call.action, "running plugin action");
                let outcome = call_plugin(plugin.as_ref(), &call, limit)
                    .instrument(info_span!("action.run"))
                    .await;
                if let Some(msg) = outcome.failure() {
                    // The error text can echo configured arguments: stderr only.
                    warn!(target: "streamctld::local", key, "{what} {}:{} failed: {msg}", call.plugin, call.action);
                    warn!(target: "streamctld::export", key, outcome = outcome.label(), "plugin action failed");
                }
            };
            Some(tokio::spawn(work.instrument(span)))
        }
    }
}

/// How a plugin call ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Ok,
    Error(String),
    /// How long the limit was, when it was ours; `None` when the plugin itself reported the timeout.
    Timeout(Option<Duration>),
}

impl Outcome {
    fn label(&self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Error(_) => "error",
            Outcome::Timeout(_) => "timeout",
        }
    }

    fn failure(&self) -> Option<String> {
        match self {
            Outcome::Ok => None,
            Outcome::Error(e) => Some(e.clone()),
            Outcome::Timeout(Some(t)) => Some(format!("timed out after {t:?}")),
            Outcome::Timeout(None) => Some("timed out".to_string()),
        }
    }
}

/// Which WS-604 request a plugin action amounts to, for the `ws604.*` metrics.
fn ws604_operation(action: &str) -> &'static str {
    match action {
        "button" | "buttons" | "stopwatch" | "clock_mode" => "button",
        "sync_time" => "set_time",
        "set_alarm" => "set_alarm",
        "set_presets" => "set_presets",
        _ => "other",
    }
}

fn record_action(plugin: &str, action: &str, outcome: &Outcome, started: Instant) {
    let secs = started.elapsed().as_secs_f64();
    let m = metrics();
    let attrs = [
        KeyValue::new("plugin", plugin.to_owned()),
        KeyValue::new("plugin.action", action.to_owned()),
        KeyValue::new("outcome", outcome.label()),
    ];
    m.action_duration.record(secs, &attrs);
    if !matches!(outcome, Outcome::Ok) {
        m.action_errors.add(1, &attrs);
    }
    if plugin == "ws604" {
        let w = [
            KeyValue::new("operation", ws604_operation(action)),
            KeyValue::new("outcome", outcome.label()),
        ];
        m.ws604_requests.add(1, &w);
        m.ws604_duration.record(secs, &w);
    }
}

fn outcome_of(r: Result<(), PluginError>) -> Outcome {
    match r {
        Ok(()) => Outcome::Ok,
        Err(e) if e.is_timeout() => Outcome::Timeout(None),
        Err(e) => Outcome::Error(e.to_string()),
    }
}

/// Invoke the plugin with a time limit, and record how it went.
async fn call_plugin(plugin: &dyn Plugin, call: &PluginCall, limit: Duration) -> Outcome {
    let started = Instant::now();
    let outcome = match tokio::time::timeout(limit, plugin.invoke(&call.action, &call.args)).await {
        Ok(r) => outcome_of(r),
        Err(_) => Outcome::Timeout(Some(limit)),
    };
    record_action(&call.plugin, &call.action, &outcome, started);
    outcome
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
                let _ = run_action(key, "press", action, &plugins);
            }
        }
        Some(long) => {
            let fired = Arc::new(AtomicBool::new(false));
            let ms = state.long_press_ms.unwrap_or(DEFAULT_LONG_PRESS_MS);
            let flag = fired.clone();
            let timer = tokio::spawn(async move {
                sleep(Duration::from_millis(ms.into())).await;
                flag.store(true, Ordering::SeqCst);
                let _ = run_action(key, "long_press", &long, &plugins);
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
            (
                inner.keys.get(&key).and_then(|k| k.press.clone()),
                inner.plugins.clone(),
            )
        };
        if let Some(action) = press {
            let _ = run_action(key, "press", &action, &plugins);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use streamctl_core::{Args, BoxFuture, PluginError};
    use streamctl_telemetry::testing::{capture, Capture};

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
        PluginCall {
            plugin: "fake".into(),
            action: "go".into(),
            args: Args::new(),
        }
    }

    #[tokio::test]
    async fn plugin_call_runs_and_times_out_without_blocking_the_next() {
        let _cap = streamctl_telemetry::testing::capture();
        let slow = Fake {
            calls: AtomicUsize::new(0),
            hang: true,
        };
        let out = call_plugin(&slow, &call(), Duration::from_millis(50)).await;
        assert!(matches!(out, Outcome::Timeout(_)), "{out:?}");
        assert!(out.failure().unwrap().contains("timed out"));

        let fast = Fake {
            calls: AtomicUsize::new(0),
            hang: false,
        };
        assert_eq!(
            call_plugin(&fast, &call(), Duration::from_millis(50)).await,
            Outcome::Ok
        );
        assert_eq!(fast.calls.load(Ordering::SeqCst), 1);
    }

    fn registry(hang: bool) -> Registry {
        let mut r = Registry::new();
        r.insert(
            "fake".into(),
            Arc::new(Fake {
                calls: AtomicUsize::new(0),
                hang,
            }),
        );
        r
    }

    fn plugin_action() -> KeyAction {
        KeyAction::Plugin(call())
    }

    #[tokio::test]
    async fn plugin_press_records_span_chain_and_metrics() {
        let cap = capture();
        let h = run_action_with(
            4,
            "press",
            &plugin_action(),
            &registry(false),
            Duration::from_secs(1),
        )
        .unwrap();
        h.await.unwrap();
        let press = cap.spans_named("key.press");
        assert_eq!(press.len(), 1);
        assert_eq!(Capture::span_attr(&press[0], "key").as_deref(), Some("4"));
        assert_eq!(
            Capture::span_attr(&press[0], "kind").as_deref(),
            Some("tap")
        );
        assert_eq!(
            Capture::span_attr(&press[0], "plugin").as_deref(),
            Some("fake")
        );
        let run = cap.spans_named("action.run");
        assert_eq!(run.len(), 1);
        assert_eq!(run[0].parent_span_id, press[0].span_context.span_id());
        assert_eq!(
            cap.counter("streamctl.key.presses", &[("key", "4"), ("kind", "tap")]),
            1
        );
        assert_eq!(
            cap.histogram_count("streamctl.action.duration", &[("outcome", "ok")]),
            1
        );
        assert_eq!(cap.counter("streamctl.action.errors", &[]), 0);
    }

    #[tokio::test]
    async fn long_press_is_labelled_long() {
        let cap = capture();
        run_action_with(
            2,
            "long_press",
            &plugin_action(),
            &registry(false),
            Duration::from_secs(1),
        )
        .unwrap()
        .await
        .unwrap();
        assert_eq!(cap.counter("streamctl.key.presses", &[("kind", "long")]), 1);
    }

    #[tokio::test]
    async fn timed_out_action_counts_an_error() {
        let cap = capture();
        run_action_with(
            1,
            "press",
            &plugin_action(),
            &registry(true),
            Duration::from_millis(50),
        )
        .unwrap()
        .await
        .unwrap();
        assert_eq!(
            cap.counter("streamctl.action.errors", &[("outcome", "timeout")]),
            1
        );
        assert_eq!(
            cap.histogram_count("streamctl.action.duration", &[("outcome", "timeout")]),
            1
        );
    }

    #[tokio::test]
    async fn missing_plugin_counts_an_error() {
        let cap = capture();
        assert!(run_action_with(
            1,
            "press",
            &plugin_action(),
            &Registry::new(),
            Duration::from_secs(1)
        )
        .is_none());
        assert_eq!(
            cap.counter("streamctl.action.errors", &[("outcome", "error")]),
            1
        );
    }

    #[tokio::test]
    async fn ws604_actions_feed_ws604_metrics() {
        let cap = capture();
        let c = PluginCall {
            plugin: "ws604".into(),
            action: "sync_time".into(),
            args: Args::new(),
        };
        let mut r = Registry::new();
        r.insert(
            "ws604".into(),
            Arc::new(Fake {
                calls: AtomicUsize::new(0),
                hang: false,
            }),
        );
        run_action_with(
            3,
            "press",
            &KeyAction::Plugin(c),
            &r,
            Duration::from_secs(1),
        )
        .unwrap()
        .await
        .unwrap();
        assert_eq!(
            cap.counter(
                "ws604.requests",
                &[("operation", "set_time"), ("outcome", "ok")]
            ),
            1
        );
        assert_eq!(
            cap.histogram_count("ws604.request.duration", &[("operation", "set_time")]),
            1
        );
    }

    #[tokio::test]
    async fn command_press_leaks_no_arguments() {
        let cap = capture();
        let action = KeyAction::Command(vec!["true".into(), "--token=TOPSECRET".into()]);
        run_action_with(
            5,
            "press",
            &action,
            &Registry::new(),
            Duration::from_secs(1),
        )
        .unwrap()
        .await
        .unwrap();
        let press = cap.spans_named("key.press");
        assert_eq!(
            Capture::span_attr(&press[0], "command.program").as_deref(),
            Some("true")
        );
        assert_eq!(
            cap.counter("streamctl.key.presses", &[("action_kind", "command")]),
            1
        );
        let text = cap.all_text();
        assert!(!text.contains("TOPSECRET"), "{text}");
    }

    #[tokio::test]
    async fn command_actions_get_metrics_and_trace_context() {
        let cap = capture();
        let ok = KeyAction::Command(vec!["true".into()]);
        run_action_with(5, "press", &ok, &Registry::new(), Duration::from_secs(1))
            .unwrap()
            .await
            .unwrap();
        let bad = KeyAction::Command(vec!["false".into()]);
        run_action_with(5, "press", &bad, &Registry::new(), Duration::from_secs(1))
            .unwrap()
            .await
            .unwrap();
        assert_eq!(
            cap.histogram_count(
                "streamctl.action.duration",
                &[("plugin", "command"), ("outcome", "ok")]
            ),
            1
        );
        assert_eq!(
            cap.histogram_count(
                "streamctl.action.duration",
                &[("plugin", "command"), ("outcome", "error")]
            ),
            1
        );
        assert_eq!(
            cap.counter("streamctl.action.errors", &[("plugin", "command")]),
            1
        );
        // The exit warning is exported, inside a key.press trace.
        let logs = cap.logs_with_trace();
        assert!(
            logs.iter()
                .any(|(b, t)| b.contains("command exited") && t.is_some()),
            "{logs:?}"
        );
    }

    #[tokio::test]
    async fn plugin_failure_is_reported_once_and_without_error_text() {
        let cap = capture();
        let mut r = Registry::new();
        r.insert("fake".into(), Arc::new(Failing));
        run_action_with(1, "press", &plugin_action(), &r, Duration::from_secs(1))
            .unwrap()
            .await
            .unwrap();
        let failures = cap
            .log_bodies()
            .into_iter()
            .filter(|b| b.contains("failed"))
            .count();
        assert_eq!(failures, 1, "{:?}", cap.log_bodies());
        assert!(!cap.all_text().contains("TOPSECRET"), "{}", cap.all_text());
    }

    struct Failing;
    impl Plugin for Failing {
        fn validate(&self, _: &str, _: &Args) -> Result<(), PluginError> {
            Ok(())
        }
        fn invoke<'a>(&'a self, _: &'a str, _: &'a Args) -> BoxFuture<'a, Result<(), PluginError>> {
            Box::pin(async { Err(PluginError::from("unknown button \"TOPSECRET\"")) })
        }
    }

    #[test]
    fn open_failure_keeps_device_paths_off_telemetry() {
        let cap = capture();
        report_open_failure(
            "Mini",
            "A00DA5091251MF",
            &"Permission denied opening /dev/hidraw3",
        );
        let text = cap.all_text();
        assert!(
            !text.contains("hidraw") && !text.contains("A00DA5091251MF"),
            "{text}"
        );
        assert!(cap.log_bodies().iter().any(|b| b.contains("cannot open")));
    }

    #[tokio::test]
    async fn command_program_is_a_bare_name_not_a_path() {
        let cap = capture();
        let action = KeyAction::Command(vec![
            "/home/user/bin/definitely-not-here".into(),
            "x".into(),
        ]);
        assert!(run_action_with(
            5,
            "press",
            &action,
            &Registry::new(),
            Duration::from_secs(1)
        )
        .is_none());
        let press = cap.spans_named("key.press");
        assert_eq!(
            Capture::span_attr(&press[0], "command.program").as_deref(),
            Some("definitely-not-here")
        );
        let text = cap.all_text();
        assert!(!text.contains("/home/user"), "{text}");
    }

    #[tokio::test]
    async fn key_press_is_a_root_span_even_inside_a_session() {
        let cap = capture();
        let session = info_span!("device.session");
        let h = session.in_scope(|| {
            run_action_with(
                4,
                "press",
                &plugin_action(),
                &registry(false),
                Duration::from_secs(1),
            )
            .unwrap()
        });
        h.await.unwrap();
        let press = cap.spans_named("key.press");
        assert_eq!(
            press[0].parent_span_id,
            opentelemetry::trace::SpanId::INVALID
        );
    }

    #[test]
    fn plugin_timeout_error_maps_to_timeout_outcome() {
        let e = PluginError::timeout("clock did not answer in time");
        assert_eq!(outcome_of(Err(e)), Outcome::Timeout(None));
        assert_eq!(
            outcome_of(Err(PluginError::from("boom"))),
            Outcome::Error("boom".into())
        );
        assert_eq!(outcome_of(Ok(())), Outcome::Ok);
    }

    #[test]
    fn connect_records_hash_not_serial_and_tracks_reconnects() {
        let cap = capture();
        let info = DeviceInfo {
            model: "Mk2".into(),
            serial: "A00DA5091251MF".into(),
            key_count: 15,
            columns: 5,
            rows: 3,
        };
        record_connect(&info, false);
        record_connect(&info, true);
        assert_eq!(cap.up_down("streamctl.deck.connected", &[]), 2);
        assert_eq!(cap.counter("streamctl.deck.reconnects", &[]), 1);
        record_disconnect(&info, Duration::from_secs(5), "read_error");
        assert_eq!(cap.up_down("streamctl.deck.connected", &[]), 1);
        let text = cap.all_text();
        assert!(!text.contains("A00DA5091251MF"), "{text}");
        assert!(text.contains(&hash_serial("A00DA5091251MF")), "{text}");
    }

    #[tokio::test]
    async fn deck_step_records_span_and_timing_on_success() {
        let cap = capture();
        let v = deck_step("flush", async { Ok::<_, StreamDeckError>(7) })
            .await
            .unwrap();
        assert_eq!(v, 7);
        let spans = cap.spans_named("deck.step");
        assert_eq!(spans.len(), 1);
        assert_eq!(
            Capture::span_attr(&spans[0], "step").as_deref(),
            Some("flush")
        );
        assert_eq!(
            Capture::span_attr(&spans[0], "outcome").as_deref(),
            Some("ok")
        );
        assert_eq!(
            cap.histogram_count(
                "streamctl.deck.step.duration",
                &[("step", "flush"), ("outcome", "ok")]
            ),
            1
        );
        assert_eq!(cap.counter("streamctl.deck.step.errors", &[]), 0);
    }

    #[tokio::test]
    async fn deck_step_failure_is_counted_and_exports_only_the_kind() {
        let cap = capture();
        let r = deck_step("set_button_image", async {
            Err::<(), _>(StreamDeckError::NoScreen)
        })
        .await;
        assert!(r.is_err());
        let spans = cap.spans_named("deck.step");
        assert_eq!(
            Capture::span_attr(&spans[0], "outcome").as_deref(),
            Some("error")
        );
        assert_eq!(
            Capture::span_attr(&spans[0], "error.kind").as_deref(),
            Some("bad_key")
        );
        assert_eq!(
            cap.counter(
                "streamctl.deck.step.errors",
                &[("step", "set_button_image"), ("error.kind", "bad_key")]
            ),
            1
        );
        assert!(cap
            .log_bodies()
            .iter()
            .any(|b| b.contains("deck step failed")));
    }

    #[test]
    fn disconnect_records_session_length_and_end() {
        let cap = capture();
        let info = DeviceInfo {
            model: "Mini".into(),
            serial: "A00DA5091251MF".into(),
            key_count: 6,
            columns: 3,
            rows: 2,
        };
        record_connect(&info, false);
        record_disconnect(&info, Duration::from_secs(90), "read_error");
        assert_eq!(
            cap.counter("streamctl.deck.disconnects", &[("end", "read_error")]),
            1
        );
        assert_eq!(
            cap.histogram_count("streamctl.deck.session.duration", &[("end", "read_error")]),
            1
        );
        assert!(since_last_disconnect().is_some());
        let bodies = cap.log_bodies();
        assert!(
            bodies.iter().any(|b| b.contains("deck connected")),
            "{bodies:?}"
        );
        assert!(!cap.all_text().contains("A00DA5091251MF"));
    }

    #[test]
    fn scans_and_open_failures_are_counted() {
        let cap = capture();
        record_scan("none");
        record_scan("none");
        record_scan("found");
        report_open_failure("Mini", "A00DA5091251MF", &"denied");
        assert_eq!(
            cap.counter("streamctl.deck.scans", &[("result", "none")]),
            2
        );
        assert_eq!(
            cap.counter("streamctl.deck.scans", &[("result", "found")]),
            1
        );
        assert_eq!(cap.counter("streamctl.deck.open.failures", &[]), 1);
    }
}
