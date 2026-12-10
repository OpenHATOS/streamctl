//! Unix-socket control server: one JSON request per line.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use std::time::Instant;
use streamctl_core::{Envelope, Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use opentelemetry::KeyValue;
use streamctl_telemetry::{metrics, propagation};
use tracing::field::Empty;
use tracing::{debug, info, info_span, warn, Instrument, Span};

use crate::device::deck_step;
use crate::state::{build_keys, diff, load_source, persist, KeyState, Shared};

pub async fn run(shared: Arc<Shared>, path: PathBuf) -> Result<()> {
    if path.exists() {
        // A live daemon would accept the connection; otherwise the file is stale.
        if UnixStream::connect(&path).await.is_ok() {
            anyhow::bail!(
                "another streamctld is already listening on {}",
                path.display()
            );
        }
        std::fs::remove_file(&path)?;
    }
    let listener =
        UnixListener::bind(&path).with_context(|| format!("binding {}", path.display()))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    info!(target: "streamctld::local", socket = %path.display(), "listening");
    info!(target: "streamctld::export", "listening");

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
                let resp = match serde_json::from_str::<Envelope>(&line) {
                    Ok(Envelope { request: Request::Subscribe, .. }) => {
                        events = Some(shared.events.subscribe());
                        Response::Ok
                    }
                    Ok(env) => serve_request(&shared, env).await,
                    Err(e) => bad_request(&e),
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

fn request_type(req: &Request) -> &'static str {
    match req {
        Request::Status => "status",
        Request::SetBrightness { .. } => "set_brightness",
        Request::SetKey { .. } => "set_key",
        Request::ClearKey { .. } => "clear_key",
        Request::ClearAll => "clear_all",
        Request::Apply { .. } => "apply",
        Request::GetConfig => "get_config",
        Request::Subscribe => "subscribe",
    }
}

fn record_ipc(kind: &'static str, outcome: &'static str, started: Instant) {
    let attrs = [
        KeyValue::new("type", kind),
        KeyValue::new("outcome", outcome),
    ];
    let m = metrics();
    m.ipc_requests.add(1, &attrs);
    m.ipc_duration
        .record(started.elapsed().as_secs_f64(), &attrs);
}

/// A line that is not a valid request.
fn bad_request(e: &serde_json::Error) -> Response {
    record_ipc("invalid", "error", Instant::now());
    Response::Error {
        message: format!("bad request: {e}"),
    }
}

/// Handle one request inside an `ipc.request` span (a child of the client's
/// trace when the envelope carries a `traceparent`), and count it.
async fn serve_request(shared: &Shared, env: Envelope) -> Response {
    let kind = request_type(&env.request);
    let span = info_span!("ipc.request", request.r#type = kind, outcome = Empty);
    propagation::adopt(&span, env.traceparent.as_deref());
    let started = Instant::now();
    let resp = dispatch(shared, env.request).instrument(span.clone()).await;
    let outcome = if matches!(resp, Response::Error { .. }) {
        "error"
    } else {
        "ok"
    };
    span.record("outcome", outcome);
    record_ipc(kind, outcome, started);
    resp
}

async fn dispatch(shared: &Shared, req: Request) -> Response {
    match apply(shared, req).await {
        Ok(resp) => resp,
        Err(e) => Response::Error {
            message: format!("{e:#}"),
        },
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
        Request::GetConfig => {
            return Ok(Response::Config {
                config: inner.config(),
            })
        }
        Request::Apply { config } => {
            let span = info_span!(
                "config.apply",
                key_count = config.keys.len(),
                outcome = Empty
            );
            let res = apply_config(&mut inner, config)
                .instrument(span.clone())
                .await;
            let outcome = if res.is_ok() { "ok" } else { "error" };
            span.record("outcome", outcome);
            metrics()
                .config_applies
                .add(1, &[KeyValue::new("outcome", outcome)]);
            return res;
        }
        Request::Subscribe => unreachable!("handled by the connection loop"),
        Request::SetBrightness { percent } => {
            anyhow::ensure!(percent <= 100, "brightness must be 0-100");
            inner.brightness = percent;
            if let Some((dev, _)) = &inner.device {
                deck_step("set_brightness", dev.set_brightness(percent)).await?;
            }
        }
        Request::SetKey { key, source } => {
            check_key(&inner, key)?;
            let (img, source) =
                tokio::task::spawn_blocking(move || load_source(&source).map(|i| (i, source)))
                    .await??;
            let entry = inner.keys.entry(key).or_insert_with(KeyState::default);
            entry.source = Some(source);
            entry.image = Some(img.clone());
            if let Some((dev, _)) = &inner.device {
                deck_step("set_button_image", dev.set_button_image(key, img)).await?;
                deck_step("flush", dev.flush()).await?;
            }
        }
        Request::ClearKey { key } => {
            check_key(&inner, key)?;
            inner.keys.remove(&key);
            if let Some((dev, _)) = &inner.device {
                deck_step("clear_button_image", dev.clear_button_image(key)).await?;
                deck_step("flush", dev.flush()).await?;
            }
        }
        Request::ClearAll => {
            inner.keys.clear();
            if let Some((dev, _)) = &inner.device {
                deck_step("clear_all", dev.clear_all_button_images()).await?;
                deck_step("flush", dev.flush()).await?;
            }
        }
    }
    Ok(Response::Ok)
}

/// Replace the whole deck setup. Caller holds the state lock.
async fn apply_config(
    inner: &mut crate::state::Inner,
    config: streamctl_core::Config,
) -> Result<Response> {
    if let Some((_, info)) = &inner.device {
        if let Some((&k, _)) = config.keys.iter().find(|(&k, _)| k >= info.key_count) {
            anyhow::bail!("key {k} out of range (deck has {})", info.key_count);
        }
    }
    // The blocking pool does not inherit the span, so carry it over.
    let parent = Span::current();
    let built = tokio::task::spawn_blocking({
        let config = config.clone();
        let parent = parent.clone();
        move || parent.in_scope(|| build_keys(&config))
    })
    .await??;

    let old = inner.config();
    inner.brightness = config.effective_brightness();
    inner.keys = built.keys;
    inner.plugins = built.plugins;
    inner.plugin_cfg = built.plugin_cfg;
    let new = inner.config();

    if let Some((dev, _)) = &inner.device {
        crate::device::redraw(dev, inner, "apply").await?;
    }
    let to_save = new.clone();
    let persist_span = info_span!("config.persist");
    match tokio::task::spawn_blocking(move || persist_span.in_scope(|| persist(&to_save))).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => crate::state::report_config_error("could not save config", &e),
        Err(e) => crate::state::report_config_error("could not save config", &e),
    }
    let changes = diff(&old, &new);
    // The change text names commands, so only its size goes to telemetry.
    info!(
        changes = changes.len(),
        keys = new.keys.len(),
        "config applied"
    );
    Ok(Response::Applied { changes })
}

fn check_key(inner: &crate::state::Inner, key: u8) -> Result<()> {
    if let Some((_, info)) = &inner.device {
        anyhow::ensure!(
            key < info.key_count,
            "key {key} out of range (deck has {})",
            info.key_count
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use streamctl_core::Config;
    use streamctl_telemetry::testing::{capture, Capture};

    const TP: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
    const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";

    fn env(line: &str) -> Envelope {
        serde_json::from_str(line).unwrap()
    }

    /// Points the daemon's state dir at a fresh temp dir so `persist` never
    /// touches the real saved config; undoes that (and deletes the dir) on drop.
    /// Callers hold the capture lock, so the process-wide env change is safe.
    struct TempState {
        dir: std::path::PathBuf,
        old: Option<std::ffi::OsString>,
    }

    impl Drop for TempState {
        fn drop(&mut self) {
            match &self.old {
                Some(v) => std::env::set_var("XDG_STATE_HOME", v),
                None => std::env::remove_var("XDG_STATE_HOME"),
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn temp_state() -> TempState {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("streamctld-test-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let old = std::env::var_os("XDG_STATE_HOME");
        std::env::set_var("XDG_STATE_HOME", &dir);
        TempState { dir, old }
    }

    #[test]
    fn temp_state_is_unique_and_restores_the_env() {
        let _cap = capture();
        let before = std::env::var_os("XDG_STATE_HOME");
        let (a, b);
        {
            let s1 = temp_state();
            let d1 = s1.dir.clone();
            let s2 = temp_state();
            assert_ne!(d1, s2.dir);
            (a, b) = (d1, s2.dir.clone());
        }
        assert!(!a.exists() && !b.exists());
        assert_eq!(std::env::var_os("XDG_STATE_HOME"), before);
    }

    const GOOD: &str = r#"
[plugins.ws604]
host = "clock.example"
[keys.4]
press = { plugin = "ws604", action = "sync_time" }
"#;

    #[tokio::test]
    async fn ipc_request_span_parents_to_traceparent() {
        let cap = capture();
        let shared = Shared::new();
        let resp = serve_request(
            &shared,
            env(&format!(r#"{{"traceparent":"{TP}","type":"status"}}"#)),
        )
        .await;
        assert!(matches!(resp, Response::Status { .. }));
        let spans = cap.spans_named("ipc.request");
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].span_context.trace_id().to_string(), TRACE);
        assert_eq!(
            Capture::span_attr(&spans[0], "request.type").as_deref(),
            Some("status")
        );
        assert_eq!(
            Capture::span_attr(&spans[0], "outcome").as_deref(),
            Some("ok")
        );
    }

    #[tokio::test]
    async fn malformed_traceparent_still_gets_a_reply() {
        let cap = capture();
        let shared = Shared::new();
        let resp = serve_request(
            &shared,
            env(r#"{"traceparent":"nonsense","type":"status"}"#),
        )
        .await;
        assert!(matches!(resp, Response::Status { .. }));
        assert_eq!(cap.spans_named("ipc.request").len(), 1);
    }

    #[tokio::test]
    async fn old_line_without_traceparent_works() {
        let cap = capture();
        let shared = Shared::new();
        let resp = serve_request(&shared, env(r#"{"type":"status"}"#)).await;
        assert!(matches!(resp, Response::Status { .. }));
        assert_eq!(
            cap.counter(
                "streamctl.ipc.requests",
                &[("type", "status"), ("outcome", "ok")]
            ),
            1
        );
        assert_eq!(
            cap.histogram_count("streamctl.ipc.duration", &[("type", "status")]),
            1
        );
    }

    #[tokio::test]
    async fn bad_lines_are_counted_as_invalid() {
        let cap = capture();
        let err = serde_json::from_str::<Envelope>("{").unwrap_err();
        assert!(matches!(bad_request(&err), Response::Error { .. }));
        assert_eq!(
            cap.counter(
                "streamctl.ipc.requests",
                &[("type", "invalid"), ("outcome", "error")]
            ),
            1
        );
    }

    #[tokio::test]
    async fn failed_apply_is_counted_as_error() {
        let cap = capture();
        let _state = temp_state();
        let shared = Shared::new();
        // Plugin key without its [plugins.*] section is rejected.
        let bad =
            Config::from_toml("[keys.4]\npress = { plugin = \"ws604\", action = \"sync_time\" }")
                .unwrap();
        let resp = serve_request(&shared, Envelope::from(Request::Apply { config: bad })).await;
        assert!(matches!(resp, Response::Error { .. }));
        assert_eq!(
            cap.counter(
                "streamctl.ipc.requests",
                &[("type", "apply"), ("outcome", "error")]
            ),
            1
        );
        assert_eq!(
            cap.counter("streamctl.config.applies", &[("outcome", "error")]),
            1
        );
    }

    #[tokio::test]
    async fn apply_has_child_spans_and_logs_no_commands() {
        let cap = capture();
        let _state = temp_state();
        let shared = Shared::new();
        let good = Config::from_toml(&format!(
            "{GOOD}\n[keys.1]\npress = [\"sh\", \"-c\", \"TOPSECRET\"]"
        ))
        .unwrap();
        let resp = serve_request(&shared, Envelope::from(Request::Apply { config: good })).await;
        assert!(matches!(resp, Response::Applied { .. }), "{resp:?}");
        assert_eq!(
            cap.counter("streamctl.config.applies", &[("outcome", "ok")]),
            1
        );
        let apply = cap.spans_named("config.apply");
        assert_eq!(apply.len(), 1);
        for child in ["plugins.build", "keys.build", "config.persist"] {
            let c = cap.spans_named(child);
            assert_eq!(c.len(), 1, "{child}");
            assert_eq!(
                c[0].parent_span_id,
                apply[0].span_context.span_id(),
                "{child} should be under config.apply"
            );
        }
        assert!(cap
            .log_bodies()
            .iter()
            .any(|b| b.contains("config applied")));
        assert!(!cap.all_text().contains("TOPSECRET"));
    }
}
