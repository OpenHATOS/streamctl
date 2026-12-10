use std::sync::{Arc, RwLock};

use opentelemetry::metrics::{Counter, Histogram, Meter, MeterProvider, UpDownCounter};

/// Every instrument the streamctl binaries record. Built from the global
/// meter provider, so they do nothing until [`crate::init`] enables telemetry.
pub struct Metrics {
    pub key_presses: Counter<u64>,
    pub action_duration: Histogram<f64>,
    pub action_errors: Counter<u64>,
    pub deck_connected: UpDownCounter<i64>,
    pub deck_reconnects: Counter<u64>,
    pub deck_disconnects: Counter<u64>,
    pub deck_open_failures: Counter<u64>,
    pub deck_scans: Counter<u64>,
    pub deck_session_duration: Histogram<f64>,
    pub deck_step_duration: Histogram<f64>,
    pub deck_step_errors: Counter<u64>,
    pub deck_redraw_duration: Histogram<f64>,
    pub daemon_starts: Counter<u64>,
    pub daemon_shutdowns: Counter<u64>,
    pub config_applies: Counter<u64>,
    pub ipc_requests: Counter<u64>,
    pub ipc_duration: Histogram<f64>,
    pub ws604_requests: Counter<u64>,
    pub ws604_duration: Histogram<f64>,
}

impl Metrics {
    pub(crate) fn new(meter: &Meter) -> Self {
        Self {
            key_presses: meter
                .u64_counter("streamctl.key.presses")
                .with_description("Deck key presses that ran something")
                .build(),
            action_duration: meter
                .f64_histogram("streamctl.action.duration")
                .with_unit("s")
                .with_description("Time to run a key's plugin action")
                .build(),
            action_errors: meter
                .u64_counter("streamctl.action.errors")
                .with_description("Plugin actions that failed or timed out")
                .build(),
            deck_connected: meter
                .i64_up_down_counter("streamctl.deck.connected")
                .with_description("1 while a deck is connected")
                .build(),
            deck_reconnects: meter
                .u64_counter("streamctl.deck.reconnects")
                .with_description("Deck connections after the first")
                .build(),
            deck_disconnects: meter
                .u64_counter("streamctl.deck.disconnects")
                .with_description("Deck sessions that ended")
                .build(),
            deck_open_failures: meter
                .u64_counter("streamctl.deck.open.failures")
                .with_description("Decks found but not openable")
                .build(),
            deck_scans: meter
                .u64_counter("streamctl.deck.scans")
                .with_description("Device scans, by result (found, none, error)")
                .build(),
            deck_session_duration: meter
                .f64_histogram("streamctl.deck.session.duration")
                .with_unit("s")
                .with_description("How long a deck connection lasted")
                .build(),
            deck_step_duration: meter
                .f64_histogram("streamctl.deck.step.duration")
                .with_unit("s")
                .with_description("Time for one write to the deck")
                .build(),
            deck_step_errors: meter
                .u64_counter("streamctl.deck.step.errors")
                .with_description("Writes to the deck that failed")
                .build(),
            deck_redraw_duration: meter
                .f64_histogram("streamctl.deck.redraw.duration")
                .with_unit("s")
                .with_description("Time to redraw the whole deck")
                .build(),
            daemon_starts: meter
                .u64_counter("streamctl.daemon.starts")
                .with_description("Daemon process starts")
                .build(),
            daemon_shutdowns: meter
                .u64_counter("streamctl.daemon.shutdowns")
                .with_description("Daemon process shutdowns, by reason")
                .build(),
            config_applies: meter
                .u64_counter("streamctl.config.applies")
                .with_description("Config apply requests")
                .build(),
            ipc_requests: meter
                .u64_counter("streamctl.ipc.requests")
                .with_description("Requests handled on the control socket")
                .build(),
            ipc_duration: meter
                .f64_histogram("streamctl.ipc.duration")
                .with_unit("s")
                .with_description("Time to handle a control socket request")
                .build(),
            ws604_requests: meter
                .u64_counter("ws604.requests")
                .with_description("Requests to the WS-604 clock")
                .build(),
            ws604_duration: meter
                .f64_histogram("ws604.request.duration")
                .with_unit("s")
                .with_description("Time for a WS-604 clock request")
                .build(),
        }
    }
}

static CURRENT: RwLock<Option<Arc<Metrics>>> = RwLock::new(None);

/// Use `provider` for all instruments handed out from now on.
pub(crate) fn install(provider: &impl MeterProvider) {
    let m = Arc::new(Metrics::new(&provider.meter("streamctl")));
    *CURRENT.write().unwrap_or_else(|e| e.into_inner()) = Some(m);
}

/// The instruments. Cheap to call; before telemetry is initialised (or when it
/// is disabled) they are no-ops.
pub fn metrics() -> Arc<Metrics> {
    if let Some(m) = CURRENT.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return m.clone();
    }
    let m = Arc::new(Metrics::new(&opentelemetry::global::meter("streamctl")));
    let mut w = CURRENT.write().unwrap_or_else(|e| e.into_inner());
    w.get_or_insert(m).clone()
}
