# Telemetry (OpenTelemetry to OpenObserve): design

## Intent
Collect traces, metrics and logs from `streamctld`, `streamctl` (CLI) and `streamctl-gui` so that
(1) a future failure can be debugged from what happened, and (2) the owner can see how the deck is
actually used (which keys, how often, which actions fail or are slow) and decide what to improve.
Data ends up in the owner's OpenObserve (O2).

## Goals
- Shared crate `crates/streamctl-telemetry`: one `init(service_name) -> Guard` used by all three binaries.
- Standard OTLP/HTTP, configured only by the standard `OTEL_*` environment variables. Off unless
  `OTEL_EXPORTER_OTLP_ENDPOINT` (or a per-signal endpoint) is set.
- Existing `tracing` events become OTLP logs, correlated to the active span.
- One trace can span CLI -> daemon (trace context carried over the unix socket).
- Telemetry can never break or noticeably slow the app: exporter failures are dropped silently
  (one `warn` at most), CLI flush on exit is bounded (2 s).

## Non-goals / anti-goals
- No tailnet URL, token, host name or other private detail in the repo. The repo is public.
- No OTLP/gRPC, no auth handling, no TLS code in the apps: they send plain HTTP to a local collector.
- No sampling or tail logic; volume is tiny. No dashboards in this change (docs include example O2 queries).
- Never record command argv, plugin `args` values, Wi-Fi anything, or file contents. A failure of
  this feature must not leak what the keys run.

## Constraints
- Rust 1.80 MSRV in the workspace, `unsafe_code = forbid`, clippy clean.
- `ws604` keeps no TLS dependency and gains no OpenTelemetry SDK dependency: it uses the `tracing`
  crate only (spans and events). Metrics for it are recorded by the daemon around plugin calls.
- Deployment on the owner's machine: a system `otelcol-contrib` already listens on
  `127.0.0.1:4318` and forwards to O2. The daemon's systemd unit gets
  `OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318`, `OTEL_EXPORTER_OTLP_PROTOCOL=http/protobuf`, `OTEL_SERVICE_NAME`.

## Approaches
- **A. OpenTelemetry SDK through `tracing` (chosen).** `tracing-opentelemetry` for spans,
  `opentelemetry-appender-tracing` for logs, the OTel metrics SDK for metrics, OTLP/HTTP exporters.
  Standard, correlated, works with the existing collector; costs a dependency tree.
- B. Structured JSON logs to journald only, picked up by the collector's journald receiver. No
  new deps, but no spans, no real metrics, and usage analysis means parsing log text.
- C. Hand-built JSON POSTs to O2's `_json` endpoint. Simple, but reinvents spans and metrics and
  needs the token and URL in the apps, which breaks the "no private detail" rule.

## Design

**Crate `streamctl-telemetry`**
- `pub fn init(service_name: &'static str) -> Guard`. Builds a `tracing_subscriber` registry with: env-filter
  (as today), a fmt layer to stderr (as today), and, when enabled, the OTel trace layer, the OTel log
  appender layer, and a metrics provider (30 s periodic export). `Guard::drop` flushes with a 2 s bound.
- Resource attributes: `service.name`, `service.version` (crate version), `host.name`.
- A `pub fn meter()` accessor and small helpers for the instruments below.
- Context propagation helpers: inject/extract a W3C `traceparent` string for the socket protocol.

**Protocol (`streamctl-core`)**
- Requests are wrapped on the wire as `Envelope { traceparent: Option<String>, #[serde(flatten)] request: Request }`.
  The field is optional and flattened, so old clients and old daemons still interoperate.

**Spans**
- CLI: root span per command (`streamctl <command>`), child span per socket round trip.
- Daemon: `ipc.request` (child of the CLI's trace when a `traceparent` is present), `config.apply`
  (children: `plugins.build`, `keys.build`, `device.redraw`, `config.persist`), `device.session`,
  `key.press` -> `action.run` (attributes below) -> `ws604.send_buttons` / `ws604.http_post` (from `ws604`).
- GUI: a root span for the app run and one per IPC call it makes (today: startup only).

**Metrics** (all low cardinality; attribute `key` is the key index)
- `streamctl.key.presses` counter: `key`, `kind` (`tap`|`long`), `action` (`command`|`plugin`|`none`), `plugin`, `plugin.action`.
- `streamctl.action.duration` histogram (s): `plugin`, `plugin.action`, `outcome` (`ok`|`error`|`timeout`).
- `streamctl.action.errors` counter: same attributes, error kind.
- `streamctl.deck.connected` up-down counter (1 connected, 0 not); `streamctl.deck.reconnects` counter.
- `streamctl.config.applies` counter: `outcome`; `streamctl.ipc.requests` counter and `streamctl.ipc.duration` histogram: `type`, `outcome`.
- `ws604`-specific: `ws604.requests` counter and `ws604.request.duration` histogram, attributes `operation` (`button`|`set_time`|`set_alarm`|`set_presets`), `outcome`. Recorded in the daemon around `Plugin::invoke`, so `ws604` stays SDK-free.

**Logs**
- Everything already logged through `tracing`, plus new events: deck connected/disconnected (model, serial hash not serial), config applied (diff summary without argv), action failed (error text).
- The CLI and GUI start logging through `tracing` as well (today they only print).

**Docs**
- `docs/telemetry.md`: env variables, the systemd drop-in, what is and isn't recorded, and example O2 SQL for
  "key presses per day", "slowest/failed actions", "reconnects".

## My calls (change if you disagree)
- Opt-in by env, default off, so the public repo and other users never phone home.
- Metric export every 30 s; trace/log batch export defaults.
- Record plugin and action names (they are the thing you want to count) but never `args`, argv or hosts in attributes.
- Hash the deck serial in logs and attributes.
- Collector config and the daemon's systemd drop-in are the owner's machine setup: I add the drop-in under `contrib/systemd/` as an
  example and apply it only with your OK.
- Verified live against O2 by looking at the streams through the collector; no real credentials are used by this repo.

## Left to the builder
Exact crate versions (use current `opentelemetry` 0.3x set that is mutually compatible), instrument
names beyond those listed, span attribute details, and test seams (an in-memory exporter for tests).
