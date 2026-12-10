use std::sync::mpsc;
use std::time::Duration;

use opentelemetry::trace::TracerProvider as _;
use opentelemetry::KeyValue;
use opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge;
use opentelemetry_otlp::{LogExporter, MetricExporter, SpanExporter};
use opentelemetry_sdk::logs::SdkLoggerProvider;
use opentelemetry_sdk::metrics::{PeriodicReader, SdkMeterProvider, Temporality};
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::SdkTracerProvider;
use opentelemetry_sdk::Resource;
use tracing_subscriber::filter::{filter_fn, EnvFilter, FilterExt};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::Layer;

const ENDPOINT_VARS: [&str; 4] = [
    "OTEL_EXPORTER_OTLP_ENDPOINT",
    "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
    "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT",
    "OTEL_EXPORTER_OTLP_LOGS_ENDPOINT",
];
const METRIC_INTERVAL: Duration = Duration::from_secs(30);
const FLUSH_LIMIT: Duration = Duration::from_secs(2);

/// Telemetry is on when an OTLP endpoint is configured and the SDK is not disabled.
pub fn enabled_in(get: &dyn Fn(&str) -> Option<String>) -> bool {
    if get("OTEL_SDK_DISABLED").is_some_and(|v| v.trim().eq_ignore_ascii_case("true")) {
        return false;
    }
    ENDPOINT_VARS
        .iter()
        .any(|k| get(k).is_some_and(|v| !v.trim().is_empty()))
}

pub fn enabled() -> bool {
    enabled_in(&|k| std::env::var(k).ok())
}

struct Providers {
    tracer: Option<SdkTracerProvider>,
    logger: Option<SdkLoggerProvider>,
    meter: Option<SdkMeterProvider>,
}

/// Keep alive for the life of the program; dropping it flushes (bounded to 2 s).
pub struct Guard {
    providers: Option<Providers>,
}

impl Guard {
    /// Whether any exporter is running.
    pub fn is_active(&self) -> bool {
        self.providers.is_some()
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let Some(p) = self.providers.take() else {
            return;
        };
        // Shut the three down side by side so one slow export cannot eat the
        // others' share of the time limit.
        let (tx, rx) = mpsc::channel();
        let mut n = 0;
        if let Some(t) = p.tracer {
            n += 1;
            let tx = tx.clone();
            std::thread::spawn(move || {
                let _ = t.shutdown_with_timeout(FLUSH_LIMIT);
                let _ = tx.send(());
            });
        }
        if let Some(l) = p.logger {
            n += 1;
            let tx = tx.clone();
            std::thread::spawn(move || {
                let _ = l.shutdown_with_timeout(FLUSH_LIMIT);
                let _ = tx.send(());
            });
        }
        if let Some(m) = p.meter {
            n += 1;
            let tx = tx.clone();
            std::thread::spawn(move || {
                let _ = m.shutdown_with_timeout(FLUSH_LIMIT);
                let _ = tx.send(());
            });
        }
        let deadline = std::time::Instant::now() + FLUSH_LIMIT;
        for _ in 0..n {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if rx.recv_timeout(left).is_err() {
                break;
            }
        }
    }
}

fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".into())
}

fn resource(service: &'static str) -> Resource {
    resource_in(service, &|k| std::env::var(k).ok())
}

/// The default service name, unless `OTEL_SERVICE_NAME` is set (the builder
/// reads that itself, but an explicit name would override it).
fn resource_in(service: &'static str, get: &dyn Fn(&str) -> Option<String>) -> Resource {
    let mut b = Resource::builder();
    if !get("OTEL_SERVICE_NAME").is_some_and(|v| !v.trim().is_empty()) {
        b = b.with_service_name(service);
    }
    b.with_attributes([
        KeyValue::new("service.version", env!("CARGO_PKG_VERSION")),
        KeyValue::new("host.name", hostname()),
    ])
    .build()
}

/// Targets ending `::local` stay on stderr; `::export` ones go only to telemetry.
/// Targets whose events and spans are exported: our own crates only. Anything
/// else (iced, wgpu, hidapi, the HTTP stack that carries the telemetry itself)
/// may carry paths or device details, and exporting it could feed back into the
/// exporter. A `::local` target is for text that must stay on stderr.
pub fn target_exportable(target: &str) -> bool {
    const OURS: [&str; 5] = [
        "streamctld",
        "streamctl",
        "streamctl_gui",
        "streamctl_telemetry",
        "ws604",
    ];
    if target.ends_with("::local") {
        return false;
    }
    OURS.iter().any(|p| {
        target == *p
            || target
                .strip_prefix(p)
                .is_some_and(|rest| rest.starts_with("::"))
    })
}

fn exportable(meta: &tracing::Metadata<'_>) -> bool {
    *meta.level() <= tracing::Level::INFO && target_exportable(meta.target())
}

/// Default stderr filter when `RUST_LOG` is unset. The exporters' own error
/// reports (a collector that is down) stay off stderr so they cannot garble the
/// CLI's output; set `RUST_LOG=opentelemetry_sdk=warn` to see them.
fn default_filter(service: &str) -> String {
    let base = if service == "streamctld" {
        "streamctld=info"
    } else {
        "warn"
    };
    format!("{base},opentelemetry=off,opentelemetry_sdk=off,opentelemetry_otlp=off,opentelemetry_http=off")
}

/// Set up logging to stderr (as before) and, when [`enabled`], OTLP export of
/// spans, logs and metrics. Call once, first thing in `main`, and keep the guard.
pub fn init(service: &'static str) -> Guard {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(default_filter(service)));
    // `::export` events are fixed-text twins of a `::local` event: stderr gets
    // the detailed one, so it should not also print the twin.
    let fmt = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_filter(filter.and(filter_fn(|m| !m.target().ends_with("::export"))));

    if !enabled() {
        let _ = tracing_subscriber::registry().with(fmt).try_init();
        return Guard { providers: None };
    }

    let res = resource(service);
    let mut errors = Vec::new();

    let tracer = match SpanExporter::builder().with_http().build() {
        Ok(e) => Some(
            SdkTracerProvider::builder()
                .with_batch_exporter(e)
                .with_resource(res.clone())
                .build(),
        ),
        Err(e) => {
            errors.push(format!("traces: {e}"));
            None
        }
    };
    let logger = match LogExporter::builder().with_http().build() {
        Ok(e) => Some(
            SdkLoggerProvider::builder()
                .with_batch_exporter(e)
                .with_resource(res.clone())
                .build(),
        ),
        Err(e) => {
            errors.push(format!("logs: {e}"));
            None
        }
    };
    let meter = match MetricExporter::builder()
        .with_http()
        .with_temporality(Temporality::Delta)
        .build()
    {
        Ok(e) => {
            let reader = PeriodicReader::builder(e)
                .with_interval(METRIC_INTERVAL)
                .build();
            Some(
                SdkMeterProvider::builder()
                    .with_reader(reader)
                    .with_resource(res)
                    .build(),
            )
        }
        Err(e) => {
            errors.push(format!("metrics: {e}"));
            None
        }
    };

    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
    if let Some(m) = &meter {
        opentelemetry::global::set_meter_provider(m.clone());
        crate::metrics::install(m);
    }

    let trace_layer = tracer.as_ref().map(|t| {
        tracing_opentelemetry::layer()
            .with_tracer(t.tracer(service))
            .with_filter(filter_fn(exportable))
    });
    let log_layer = logger
        .as_ref()
        .map(|l| OpenTelemetryTracingBridge::new(l).with_filter(filter_fn(exportable)));
    let _ = tracing_subscriber::registry()
        .with(fmt)
        .with(trace_layer)
        .with(log_layer)
        .try_init();

    for e in errors {
        tracing::warn!("telemetry: could not start exporter ({e}); continuing without it");
    }
    Guard {
        providers: Some(Providers {
            tracer,
            logger,
            meter,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| m.get(k).cloned()
    }

    #[test]
    fn default_filter_silences_exporter_internals() {
        for svc in ["streamctld", "streamctl", "streamctl-gui"] {
            let f = default_filter(svc);
            assert!(
                f.contains("opentelemetry_sdk=off") && f.contains("opentelemetry_otlp=off"),
                "{f}"
            );
        }
        assert!(default_filter("streamctld").starts_with("streamctld=info,"));
        assert!(
            !default_filter("streamctld").contains("ws604"),
            "stderr filter should match the old daemon default"
        );
        assert!(default_filter("streamctl").starts_with("warn"));
    }

    #[test]
    fn service_name_default_and_override() {
        use opentelemetry::Key;
        let name = |r: &Resource| {
            r.get(&Key::from_static_str("service.name"))
                .map(|v| v.to_string())
        };
        assert_eq!(
            name(&resource_in("streamctld", &env(&[]))).as_deref(),
            Some("streamctld")
        );
        // The env detector reads the real process env; the rule here is only
        // that we do not set a name of our own when the variable is present.
        std::env::set_var("OTEL_SERVICE_NAME", "custom");
        let r = resource_in("streamctld", &|k| std::env::var(k).ok());
        std::env::remove_var("OTEL_SERVICE_NAME");
        assert_eq!(name(&r).as_deref(), Some("custom"));
    }

    #[test]
    fn only_our_crates_are_exported() {
        for t in [
            "streamctld",
            "streamctld::device",
            "streamctl",
            "streamctl_gui",
            "streamctl_telemetry",
            "ws604::client",
        ] {
            assert!(target_exportable(t), "{t}");
        }
        for t in [
            "iced_winit",
            "wgpu_core::device",
            "fontdb",
            "tungstenite::protocol",
            "hidapi",
            "opentelemetry_sdk",
            "streamctld::local",
            "ws604::local",
            "streamctldx",
        ] {
            assert!(!target_exportable(t), "{t}");
        }
    }

    #[test]
    fn enabled_rules() {
        assert!(!enabled_in(&env(&[])));
        assert!(!enabled_in(&env(&[("OTEL_EXPORTER_OTLP_ENDPOINT", "")])));
        assert!(enabled_in(&env(&[(
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "http://127.0.0.1:4318"
        )])));
        assert!(enabled_in(&env(&[(
            "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
            "http://x"
        )])));
        assert!(!enabled_in(&env(&[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://x"),
            ("OTEL_SDK_DISABLED", "true")
        ])));
    }
}
