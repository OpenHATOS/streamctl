//! A collector that is down must not hang or break the app.

use std::time::{Duration, Instant};

#[test]
fn unreachable_endpoint_does_not_hang() {
    std::env::set_var("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:9");
    std::env::set_var("OTEL_EXPORTER_OTLP_PROTOCOL", "http/protobuf");
    let started = Instant::now();
    let guard = streamctl_telemetry::init("streamctl-test");
    assert!(guard.is_active());
    {
        let span = tracing::info_span!("a span");
        let _e = span.enter();
        tracing::info!("a log");
    }
    streamctl_telemetry::metrics().key_presses.add(1, &[]);
    drop(guard);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "took {:?}",
        started.elapsed()
    );
}
