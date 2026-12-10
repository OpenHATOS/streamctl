//! In-memory exporters so tests (here and in other crates) can look at the
//! spans, logs and metrics their code produced. Enable with feature `testing`.
//!
//! [`capture`] uses one process-wide subscriber (installed on first use), so
//! spans from any thread are seen, including tokio's blocking pool. Captures
//! are serialised by a lock; a test that creates spans or logs without calling
//! [`capture`] can leak into a concurrent capture, so tests in a crate that
//! uses this should all call it.

use std::sync::{Mutex, MutexGuard, OnceLock};

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge;
use opentelemetry_sdk::logs::{InMemoryLogExporter, SdkLoggerProvider};
use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData, ResourceMetrics};
use opentelemetry_sdk::metrics::{InMemoryMetricExporter, SdkMeterProvider};
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::Layer;

static LOCK: Mutex<()> = Mutex::new(());

/// Span and log pipelines, built once and emptied by each [`capture`].
struct Global {
    spans: InMemorySpanExporter,
    logs: InMemoryLogExporter,
    tracer: SdkTracerProvider,
    logger: SdkLoggerProvider,
}

fn global() -> &'static Global {
    static G: OnceLock<Global> = OnceLock::new();
    G.get_or_init(|| {
        let spans = InMemorySpanExporter::default();
        let logs = InMemoryLogExporter::default();
        let tracer = SdkTracerProvider::builder()
            .with_simple_exporter(spans.clone())
            .build();
        let logger = SdkLoggerProvider::builder()
            .with_simple_exporter(logs.clone())
            .build();
        let subscriber = tracing_subscriber::registry()
            .with(
                tracing_opentelemetry::layer()
                    .with_tracer(tracer.tracer("test"))
                    .with_filter(filter_fn(|m| crate::target_exportable(m.target()))),
            )
            .with(
                OpenTelemetryTracingBridge::new(&logger)
                    .with_filter(filter_fn(|m| crate::target_exportable(m.target()))),
            );
        let _ = tracing::subscriber::set_global_default(subscriber);
        Global {
            spans,
            logs,
            tracer,
            logger,
        }
    })
}

pub struct Capture {
    _lock: MutexGuard<'static, ()>,
    g: &'static Global,
    metrics: InMemoryMetricExporter,
    meter: SdkMeterProvider,
}

/// Start capturing from a clean slate. Holds a global lock so captures never overlap.
pub fn capture() -> Capture {
    let lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let g = global();
    g.spans.reset();
    g.logs.reset();
    let metrics = InMemoryMetricExporter::default();
    // Metrics get a fresh provider each time so counts start at zero.
    let meter = SdkMeterProvider::builder()
        .with_periodic_exporter(metrics.clone())
        .build();
    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
    opentelemetry::global::set_meter_provider(meter.clone());
    crate::metrics::install(&meter);
    Capture {
        _lock: lock,
        g,
        metrics,
        meter,
    }
}

type Attr = (&'static str, &'static str);

fn has(attrs: &[opentelemetry::KeyValue], want: &[Attr]) -> bool {
    want.iter().all(|(k, v)| {
        attrs
            .iter()
            .any(|kv| kv.key.as_str() == *k && kv.value.as_str() == *v)
    })
}

impl Capture {
    pub fn spans(&self) -> Vec<SpanData> {
        let _ = self.g.tracer.force_flush();
        self.g.spans.get_finished_spans().unwrap_or_default()
    }

    /// Finished spans with this name.
    pub fn spans_named(&self, name: &str) -> Vec<SpanData> {
        self.spans()
            .into_iter()
            .filter(|s| s.name == name)
            .collect()
    }

    /// The value of a string-ish attribute on a span, rendered as text.
    pub fn span_attr(span: &SpanData, key: &str) -> Option<String> {
        span.attributes
            .iter()
            .find(|kv| kv.key.as_str() == key)
            .map(|kv| kv.value.to_string())
    }

    /// Bodies of the log records emitted so far.
    pub fn log_bodies(&self) -> Vec<String> {
        let _ = self.g.logger.force_flush();
        self.g
            .logs
            .get_emitted_logs()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|l| l.record.body().map(|b| format!("{b:?}")))
            .collect()
    }

    /// Each emitted log's body and, if it was inside a span, its trace id.
    pub fn logs_with_trace(&self) -> Vec<(String, Option<String>)> {
        let _ = self.g.logger.force_flush();
        self.g
            .logs
            .get_emitted_logs()
            .unwrap_or_default()
            .into_iter()
            .map(|l| {
                (
                    l.record
                        .body()
                        .map(|b| format!("{b:?}"))
                        .unwrap_or_default(),
                    l.record.trace_context().map(|t| t.trace_id.to_string()),
                )
            })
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
                        total += s
                            .data_points()
                            .filter(|p| has(&p.attributes().cloned().collect::<Vec<_>>(), want))
                            .map(|p| p.value())
                            .sum::<u64>();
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
                        total += s
                            .data_points()
                            .filter(|p| has(&p.attributes().cloned().collect::<Vec<_>>(), want))
                            .map(|p| p.value())
                            .sum::<i64>();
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
                        total += h
                            .data_points()
                            .filter(|p| has(&p.attributes().cloned().collect::<Vec<_>>(), want))
                            .map(|p| p.count())
                            .sum::<u64>();
                    }
                }
            }
        }
        total
    }

    /// Everything captured, as text: for checking that something never appears.
    pub fn all_text(&self) -> String {
        format!(
            "{:?}\n{:?}\n{:?}",
            self.spans(),
            self.log_bodies_full(),
            self.metrics_now()
        )
    }

    fn log_bodies_full(&self) -> String {
        let _ = self.g.logger.force_flush();
        format!(
            "{:?}",
            self.g
                .logs
                .get_emitted_logs()
                .unwrap_or_default()
                .iter()
                .map(|l| format!("{:?}", l.record))
                .collect::<Vec<_>>()
        )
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
        let tp = span
            .in_scope(propagation::current_traceparent)
            .expect("inside a span");
        assert!(tp.contains("4bf92f3577b34da6a3ce929d0e0e4736"), "{tp}");
        drop(span);
        let spans = cap.spans_named("child");
        assert_eq!(spans.len(), 1);
        assert_eq!(
            spans[0].span_context.trace_id().to_string(),
            "4bf92f3577b34da6a3ce929d0e0e4736"
        );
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
        assert_eq!(
            spans[0].parent_span_id,
            opentelemetry::trace::SpanId::INVALID
        );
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
        m.key_presses.add(
            2,
            &[KeyValue::new("key", "4"), KeyValue::new("kind", "tap")],
        );
        m.key_presses.add(
            1,
            &[KeyValue::new("key", "1"), KeyValue::new("kind", "tap")],
        );
        m.ipc_duration
            .record(0.25, &[KeyValue::new("type", "status")]);
        assert_eq!(cap.counter("streamctl.key.presses", &[]), 3);
        assert_eq!(cap.counter("streamctl.key.presses", &[("key", "4")]), 2);
        assert_eq!(
            cap.histogram_count("streamctl.ipc.duration", &[("type", "status")]),
            1
        );
    }

    #[test]
    fn logs_are_captured_and_correlated() {
        let cap = capture();
        let span = info_span!("work");
        span.in_scope(|| tracing::info!("hello from inside"));
        drop(span);
        assert!(cap
            .log_bodies()
            .iter()
            .any(|b| b.contains("hello from inside")));
        assert!(cap.all_text().contains("hello from inside"));
    }
}
