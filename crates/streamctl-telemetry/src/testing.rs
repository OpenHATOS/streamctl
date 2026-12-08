//! In-memory exporters so tests (here and in other crates) can look at the
//! spans, logs and metrics their code produced. Enable with feature `testing`.
//!
//! [`capture`] installs a *thread-local* subscriber, so use it from
//! `#[tokio::test]` (current-thread runtime), not a multi-thread runtime.

use std::sync::{Mutex, MutexGuard};

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge;
use opentelemetry_sdk::logs::{InMemoryLogExporter, SdkLoggerProvider};
use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData, ResourceMetrics};
use opentelemetry_sdk::metrics::{InMemoryMetricExporter, SdkMeterProvider};
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};
use tracing_subscriber::layer::SubscriberExt;

static LOCK: Mutex<()> = Mutex::new(());

pub struct Capture {
    _lock: MutexGuard<'static, ()>,
    _default: tracing::subscriber::DefaultGuard,
    spans: InMemorySpanExporter,
    logs: InMemoryLogExporter,
    metrics: InMemoryMetricExporter,
    tracer: SdkTracerProvider,
    logger: SdkLoggerProvider,
    meter: SdkMeterProvider,
}

/// Start capturing. Holds a global lock so captures never overlap.
pub fn capture() -> Capture {
    let lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let spans = InMemorySpanExporter::default();
    let logs = InMemoryLogExporter::default();
    let metrics = InMemoryMetricExporter::default();
    let tracer = SdkTracerProvider::builder().with_simple_exporter(spans.clone()).build();
    let logger = SdkLoggerProvider::builder().with_simple_exporter(logs.clone()).build();
    let meter = SdkMeterProvider::builder().with_periodic_exporter(metrics.clone()).build();

    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
    opentelemetry::global::set_meter_provider(meter.clone());
    crate::metrics::install(&meter);

    let subscriber = tracing_subscriber::registry()
        .with(tracing_opentelemetry::layer().with_tracer(tracer.tracer("test")))
        .with(OpenTelemetryTracingBridge::new(&logger));
    let default = tracing::subscriber::set_default(subscriber);
    Capture { _lock: lock, _default: default, spans, logs, metrics, tracer, logger, meter }
}

type Attr = (&'static str, &'static str);

fn has(attrs: &[opentelemetry::KeyValue], want: &[Attr]) -> bool {
    want.iter().all(|(k, v)| attrs.iter().any(|kv| kv.key.as_str() == *k && kv.value.as_str() == *v))
}

impl Capture {
    pub fn spans(&self) -> Vec<SpanData> {
        let _ = self.tracer.force_flush();
        self.spans.get_finished_spans().unwrap_or_default()
    }

    /// Finished spans with this name.
    pub fn spans_named(&self, name: &str) -> Vec<SpanData> {
        self.spans().into_iter().filter(|s| s.name == name).collect()
    }

    /// The value of a string-ish attribute on a span, rendered as text.
    pub fn span_attr(span: &SpanData, key: &str) -> Option<String> {
        span.attributes.iter().find(|kv| kv.key.as_str() == key).map(|kv| kv.value.to_string())
    }

    /// Bodies of the log records emitted so far.
    pub fn log_bodies(&self) -> Vec<String> {
        let _ = self.logger.force_flush();
        self.logs
            .get_emitted_logs()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|l| l.record.body().map(|b| format!("{b:?}")))
            .collect()
    }

    fn metrics_now(&self) -> Vec<ResourceMetrics> {
        self.metrics.reset();
        let _ = self.meter.force_flush();
        self.metrics.get_finished_metrics().unwrap_or_default()
    }

    /// Sum of a counter over data points whose attributes include all of `want`.
    pub fn counter(&self, name: &str, want: &[Attr]) -> u64 {
        let mut total = 0;
        for rm in self.metrics_now() {
            for sm in rm.scope_metrics() {
                for m in sm.metrics().filter(|m| m.name() == name) {
                    if let AggregatedMetrics::U64(MetricData::Sum(s)) = m.data() {
                        total += s.data_points().filter(|p| has(&p.attributes().cloned().collect::<Vec<_>>(), want)).map(|p| p.value()).sum::<u64>();
                    }
                }
            }
        }
        total
    }

    /// Sum of an up-down counter over data points whose attributes include all of `want`.
    pub fn up_down(&self, name: &str, want: &[Attr]) -> i64 {
        let mut total = 0;
        for rm in self.metrics_now() {
            for sm in rm.scope_metrics() {
                for m in sm.metrics().filter(|m| m.name() == name) {
                    if let AggregatedMetrics::I64(MetricData::Sum(s)) = m.data() {
                        total += s.data_points().filter(|p| has(&p.attributes().cloned().collect::<Vec<_>>(), want)).map(|p| p.value()).sum::<i64>();
                    }
                }
            }
        }
        total
    }

    /// Number of recordings in a float histogram, over data points matching `want`.
    pub fn histogram_count(&self, name: &str, want: &[Attr]) -> u64 {
        let mut total = 0;
        for rm in self.metrics_now() {
            for sm in rm.scope_metrics() {
                for m in sm.metrics().filter(|m| m.name() == name) {
                    if let AggregatedMetrics::F64(MetricData::Histogram(h)) = m.data() {
                        total += h.data_points().filter(|p| has(&p.attributes().cloned().collect::<Vec<_>>(), want)).map(|p| p.count()).sum::<u64>();
                    }
                }
            }
        }
        total
    }

    /// Everything captured, as text: for checking that something never appears.
    pub fn all_text(&self) -> String {
        format!("{:?}\n{:?}\n{:?}", self.spans(), self.log_bodies_full(), self.metrics_now())
    }

    fn log_bodies_full(&self) -> String {
        let _ = self.logger.force_flush();
        format!("{:?}", self.logs.get_emitted_logs().unwrap_or_default().iter().map(|l| format!("{:?}", l.record)).collect::<Vec<_>>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{metrics, propagation};
    use opentelemetry::KeyValue;
    use tracing::info_span;

    const PARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

    #[test]
    fn traceparent_roundtrip() {
        let cap = capture();
        let span = info_span!("child");
        propagation::adopt(&span, Some(PARENT));
        let tp = span.in_scope(propagation::current_traceparent).expect("inside a span");
        assert!(tp.contains("4bf92f3577b34da6a3ce929d0e0e4736"), "{tp}");
        drop(span);
        let spans = cap.spans_named("child");
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].span_context.trace_id().to_string(), "4bf92f3577b34da6a3ce929d0e0e4736");
    }

    #[test]
    fn malformed_traceparent_is_ignored() {
        let cap = capture();
        let span = info_span!("root_span");
        propagation::adopt(&span, Some("garbage"));
        propagation::adopt(&span, Some(""));
        drop(span);
        let spans = cap.spans_named("root_span");
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].parent_span_id, opentelemetry::trace::SpanId::INVALID);
    }

    #[test]
    fn no_traceparent_without_a_span() {
        let _cap = capture();
        assert_eq!(propagation::current_traceparent(), None);
    }

    #[test]
    fn metrics_record_into_capture() {
        let cap = capture();
        let m = metrics();
        m.key_presses.add(2, &[KeyValue::new("key", "4"), KeyValue::new("kind", "tap")]);
        m.key_presses.add(1, &[KeyValue::new("key", "1"), KeyValue::new("kind", "tap")]);
        m.ipc_duration.record(0.25, &[KeyValue::new("type", "status")]);
        assert_eq!(cap.counter("streamctl.key.presses", &[]), 3);
        assert_eq!(cap.counter("streamctl.key.presses", &[("key", "4")]), 2);
        assert_eq!(cap.histogram_count("streamctl.ipc.duration", &[("type", "status")]), 1);
    }

    #[test]
    fn logs_are_captured_and_correlated() {
        let cap = capture();
        let span = info_span!("work");
        span.in_scope(|| tracing::info!("hello from inside"));
        drop(span);
        assert!(cap.log_bodies().iter().any(|b| b.contains("hello from inside")));
        assert!(cap.all_text().contains("hello from inside"));
    }
}
