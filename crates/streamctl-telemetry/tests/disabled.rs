//! With no OTEL endpoint in the environment, telemetry is inert.

use std::time::{Duration, Instant};

#[test]
fn disabled_init_is_inert() {
    for k in [
        "OTEL_EXPORTER_OTLP_ENDPOINT",
        "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
        "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT",
        "OTEL_EXPORTER_OTLP_LOGS_ENDPOINT",
    ] {
        std::env::remove_var(k);
    }
    assert!(!streamctl_telemetry::enabled());
    let started = Instant::now();
    let guard = streamctl_telemetry::init("streamctl-test");
    assert!(!guard.is_active());
    tracing::warn!("this goes to stderr only");
    streamctl_telemetry::metrics().key_presses.add(1, &[]);
    assert_eq!(
        streamctl_telemetry::propagation::current_traceparent(),
        None
    );
    drop(guard);
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "took {:?}",
        started.elapsed()
    );
}
