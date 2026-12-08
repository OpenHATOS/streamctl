# Telemetry Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `streamctld`, `streamctl` and `streamctl-gui` send traces, metrics and logs (OTLP/HTTP, env-configured, off by default) so failures can be debugged and real usage measured.

**Architecture:** New crate `streamctl-telemetry` owns SDK setup, a `Metrics` set, trace-context helpers and an in-memory test harness. The three binaries call `init(service)` once. A `traceparent` rides the unix-socket protocol in an optional envelope field so a CLI command and the daemon's handling share one trace. `ws604` only uses the `tracing` crate.

**Tech Stack:** `opentelemetry`, `opentelemetry_sdk`, `opentelemetry-otlp` 0.33 (`default-features = false`, features `http-proto`, `reqwest-blocking-client`, `trace`, `metrics`, `logs`: no TLS), `tracing-opentelemetry` 0.34, `opentelemetry-appender-tracing` 0.33, existing `tracing`/`tracing-subscriber`, `sha2` (already a workspace dep).

**Spec:** `docs/superpowers/specs/2026-12-07-telemetry-design.md`.

## Global Constraints

- Workspace MSRV 1.80, `unsafe_code = "forbid"`, `cargo clippy --workspace --all-targets` clean.
- Telemetry is **off** unless `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`, `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT` or `OTEL_EXPORTER_OTLP_LOGS_ENDPOINT` is set non-empty, and `OTEL_SDK_DISABLED` is not `true`. Disabled means no network, no background threads, and unchanged stderr logging.
- Protocol is OTLP/HTTP protobuf only. No gRPC, no TLS, no auth code, and no URL, token or host name anywhere in the repo.
- Never put these in any span attribute, metric attribute or log field: command argv, plugin `args` values, the clock host, Wi-Fi anything, file contents, the raw deck serial (log `serial_hash`: first 8 hex chars of SHA-256).
- Telemetry must never break the app: init failure logs one `warn` and continues; exporter errors are dropped; flushing on exit is bounded to 2 s.
- Metric names exactly as in the spec: `streamctl.key.presses`, `streamctl.action.duration` (s), `streamctl.action.errors`, `streamctl.deck.connected`, `streamctl.deck.reconnects`, `streamctl.config.applies`, `streamctl.ipc.requests`, `streamctl.ipc.duration` (s), `ws604.requests`, `ws604.request.duration` (s). Metric export interval 30 s.
- Service names: `streamctld`, `streamctl`, `streamctl-gui`. Resource attributes `service.name`, `service.version` (crate version), `host.name`.
- Commit messages end with `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`. Work on a new branch `telemetry`; stage only your own hunks (`git status` must show no unrelated files committed).

## Review Focus

- Collector down or endpoint unreachable: app starts normally and the CLI exits within about 2 s extra (Task 2 test).
- Env unset: no behavior change, no network (Task 2 test).
- Old client lines (no `traceparent`) and a CLI talking to an old daemon still work (Task 1 tests).
- Malformed `traceparent` must not fail a request (Task 4a test).
- Leak check: a key running `["sh","-c","TOPSECRET"]` and a plugin call with `args = { name = "TOPSECRET" }` leave no `TOPSECRET` in any captured span, metric or log (Task 4b test).
- Deck serial appears only hashed (Task 4b test).
- Failed or timed-out plugin actions are counted in `streamctl.action.errors` with `outcome` `error` or `timeout` (Task 4b test).

---

### Task 1: Trace-carrying envelope in the protocol

**Files:**
- Modify: `crates/streamctl-core/src/lib.rs` (add after `Request`; export from the crate root)

**Interfaces:**
- Produces: `pub struct Envelope { pub traceparent: Option<String>, pub request: Request }` with `#[serde(default, skip_serializing_if = "Option::is_none")]` on `traceparent` and `#[serde(flatten)]` on `request`; `impl From<Request> for Envelope`.

- [ ] **Step 1: Write failing tests** in `lib.rs` tests: `envelope_without_traceparent_is_plain_request_json` (`serde_json::to_string(&Envelope::from(Request::Status))` equals `{"type":"status"}`); `envelope_parses_old_client_line` (`{"type":"set_brightness","percent":7}` parses to `Envelope { traceparent: None, request: Request::SetBrightness { percent: 7 } }`); `envelope_carries_traceparent` (`{"traceparent":"00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01","type":"status"}` parses with `Some(..)`, and re-serialises to JSON containing the same field); `envelope_roundtrips_apply` (an `Apply` request carrying a config with a plugin key, with a `traceparent`, round-trips equal).
- [ ] **Step 2: Run** `cargo test -p streamctl-core envelope` → FAIL (type missing).
- [ ] **Step 3: Implement** `Envelope` as described.
- [ ] **Step 4: Run** `cargo test -p streamctl-core` → PASS.
- [ ] **Step 5: Commit** `Add trace-carrying envelope to the socket protocol`.

### Task 2: `streamctl-telemetry` crate

**Files:**
- Create: `crates/streamctl-telemetry/Cargo.toml`, `src/lib.rs`, `src/init.rs`, `src/metrics.rs`, `src/propagation.rs`, `src/testing.rs` (behind feature `testing`)
- Modify: root `Cargo.toml` `[workspace.dependencies]`: add `streamctl-telemetry = { path = "crates/streamctl-telemetry" }` and the OpenTelemetry crates with the versions and features in the header.

**Interfaces:**
- Produces:
  - `pub fn init(service: &'static str) -> Guard`: always installs the subscriber (env-filter default `{service_crate}=info`, fmt layer to stderr, as today); adds OTel trace, log and metrics pipelines only when `enabled()`. Sets the global text-map propagator to `TraceContextPropagator` and the global meter provider.
  - `pub struct Guard`: `Drop` flushes and shuts down providers, bounded to 2 s (run on a helper thread, `join` with timeout).
  - `pub fn enabled() -> bool` (rule in Global Constraints; implemented as a pure `fn enabled_in(get: &dyn Fn(&str) -> Option<String>) -> bool` for testing).
  - `pub fn metrics() -> &'static Metrics` with public fields `key_presses: Counter<u64>`, `action_duration: Histogram<f64>`, `action_errors: Counter<u64>`, `deck_connected: UpDownCounter<i64>`, `deck_reconnects: Counter<u64>`, `config_applies: Counter<u64>`, `ipc_requests: Counter<u64>`, `ipc_duration: Histogram<f64>`, `ws604_requests: Counter<u64>`, `ws604_duration: Histogram<f64>`. Instruments come from the global meter, so they are no-ops when disabled.
  - `pub mod propagation { pub fn current_traceparent() -> Option<String>; pub fn adopt(span: &tracing::Span, traceparent: Option<&str>); }` (`adopt` sets the span's parent from a W3C `traceparent`; a malformed or absent value leaves the span as a root and never panics).
  - `pub fn hash_serial(serial: &str) -> String` (first 8 hex chars of SHA-256).
  - Feature `testing`: `pub fn capture() -> Capture` takes a global test mutex, installs a scoped subscriber with OTel layers backed by in-memory span, log and metric exporters, and a fresh global meter provider. `Capture` has `spans() -> Vec<SpanData>`, `logs() -> Vec<LogRecordData>`, `metrics() -> Vec<ResourceMetrics>` (flushes first), and `all_text() -> String` (every attribute value, event, log body and metric attribute concatenated, for leak checks).

- [ ] **Step 1: Write failing tests**: `enabled_rules` (unset → false; empty string → false; `OTEL_EXPORTER_OTLP_ENDPOINT` set → true; only `..._TRACES_ENDPOINT` set → true; endpoint set with `OTEL_SDK_DISABLED=true` → false); `hash_serial_is_8_hex_and_stable`; `traceparent_roundtrip` (inside `capture()`, a span with a known parent injected via `adopt` yields `current_traceparent()` with the same trace id, and the exported child span has that trace id); `malformed_traceparent_is_ignored` (`adopt(&span, Some("garbage"))` does not panic and the span exports as a root); `metrics_record_into_capture` (add to `key_presses` with attributes, `capture.metrics()` shows the sum); `disabled_init_is_inert` (with no OTEL env, `init("t")` returns a guard whose drop takes under 100 ms and spawns no network connection); `unreachable_endpoint_does_not_hang` (endpoint `http://127.0.0.1:9`, emit a span, a log and a metric, drop the guard: total under 3 s).
- [ ] **Step 2: Run** `cargo test -p streamctl-telemetry --features testing` → FAIL.
- [ ] **Step 3: Implement.** Use the batch processors/periodic reader with default threads (no tokio runtime needed, so the CLI and GUI can use it). `init` reads endpoint and headers only from the standard env, which the SDK exporters already do; do not parse them yourself. Build the log layer with `opentelemetry-appender-tracing`'s `OpenTelemetryTracingBridge` and filter out the SDK's own crates from it to avoid feedback loops.
- [ ] **Step 4: Run** the tests → PASS; `cargo clippy -p streamctl-telemetry --all-targets --features testing` clean.
- [ ] **Step 5: Commit** `Add streamctl-telemetry crate`.

### Task 3: `ws604` spans

**Files:**
- Modify: `crates/ws604/Cargo.toml` (add `tracing.workspace = true`; dev-dependency `streamctl-telemetry = { workspace = true, features = ["testing"] }`), `crates/ws604/src/client.rs`

**Interfaces:**
- Consumes: `tracing` spans picked up by the subscriber from Task 2.
- Produces: span `ws604.send_buttons` with fields `operation = "button"`, `button_count`, `outcome` (`ok`|`error`|`timeout`); span `ws604.http_post` with `operation` (`set_time`|`set_alarm`|`set_presets`), `http.status_code` when known, `outcome`. No host, port, body or button names in any field. Failures also emit one `warn!` event with the error text (the error text contains no host).

- [ ] **Step 1: Write failing tests** using the existing mock servers: `send_buttons_span_has_no_host_and_records_outcome` (after a successful call `capture().spans()` contains `ws604.send_buttons` with `outcome=ok`, `button_count=3`; `all_text()` contains neither `127.0.0.1` nor `play_pause`); `http_error_span_records_status_and_error_outcome` (mock replies 500 → span has `http.status_code=500`, `outcome=error`); `timeout_span_outcome` (silent server → `outcome=timeout`).
- [ ] **Step 2: Run** `cargo test -p ws604` → FAIL.
- [ ] **Step 3: Implement** with `tracing::info_span!` plus `Span::record` for `outcome`; keep the public API unchanged.
- [ ] **Step 4: Run** `cargo test -p ws604` → PASS.
- [ ] **Step 5: Commit** `Trace ws604 requests`.

### Task 4a: Daemon, protocol and config apply

**Files:**
- Modify: `crates/streamctld/Cargo.toml` (add `streamctl-telemetry`, dev-dep with `testing`, `opentelemetry` if needed for `KeyValue`), `src/main.rs`, `src/server.rs`

**Interfaces:**
- Consumes: `init`, `metrics()`, `propagation::adopt`, `Envelope`.
- Produces: `main` replaces its own subscriber setup with `let _telemetry = streamctl_telemetry::init("streamctld");`. In `server.rs`, `handle` parses each line as `Envelope`; a failed parse still returns `Response::Error`. Each request runs inside span `ipc.request` (field `request.type`, `outcome`), whose parent comes from `adopt(&span, envelope.traceparent.as_deref())`. It records `streamctl.ipc.requests` and `streamctl.ipc.duration` with attributes `type` and `outcome` (`ok`|`error`). `apply` for `Request::Apply` runs inside `config.apply` with child spans `plugins.build`, `keys.build`, `device.redraw`, `config.persist`, and increments `streamctl.config.applies{outcome}`. Logs the diff summary (change count and which keys), never argv.

- [ ] **Step 1: Write failing tests** (module tests in `server.rs`, using `capture()` and `dispatch`): `ipc_request_span_parents_to_traceparent` (a request line with a valid `traceparent` yields an `ipc.request` span with that trace id); `malformed_traceparent_still_gets_a_reply` (`{"traceparent":"nonsense","type":"status"}` returns `Response::Status`); `old_line_without_traceparent_works`; `ipc_metrics_recorded` (status request increments `streamctl.ipc.requests` with `type=status`, `outcome=ok`; a bad config apply records `outcome=error` in both `ipc` and `config.applies`); `apply_has_child_spans`.
- [ ] **Step 2: Run** `cargo test -p streamctld` → FAIL.
- [ ] **Step 3: Implement.** Keep `dispatch`/`apply` signatures; wrap with `tracing::Instrument`. Time with `Instant`.
- [ ] **Step 4: Run** `cargo test --workspace` → PASS.
- [ ] **Step 5: Commit** `Instrument daemon requests and config apply`.

### Task 4b: Daemon, deck sessions, key presses and actions

**Files:**
- Modify: `crates/streamctld/src/device.rs`

**Interfaces:**
- Consumes: Task 2 helpers; existing `run_action`, `call_plugin`, `session`.
- Produces: span `device.session` for each connected deck with fields `model`, `serial_hash`; `streamctl.deck.connected` +1 on connect and -1 on disconnect, `streamctl.deck.reconnects` +1 on every connect after the first in this process; events for connect/disconnect (fields `model`, `serial_hash`, never the raw serial). Each key press that has an action runs in span `key.press` (fields `key`, `kind` = `tap`|`long`, `action_kind` = `command`|`plugin`, `plugin`, `plugin.action`); the action runs in child span `action.run`; `streamctl.key.presses` increments once per press with `key`, `kind`, `action_kind`, `plugin`, `plugin.action` (plugin fields empty for commands). `streamctl.action.duration` and `streamctl.action.errors` record for plugin calls with `plugin`, `plugin.action`, `outcome` (`ok`|`error`|`timeout`); `ws604.requests` / `ws604.request.duration` are recorded around plugin calls whose `plugin == "ws604"`, with `operation` = the plugin action name mapped to `button` (for `button`, `buttons`, `stopwatch`, `clock_mode`) or the action name for `sync_time`, `set_alarm`, `set_presets`, and the same `outcome`. A command action's span records the program name only (`command.program`, argv[0]), never arguments.

- [ ] **Step 1: Write failing tests** with the existing fake plugins and `capture()`: `plugin_press_records_span_and_metrics` (a `Fake` plugin press yields spans `key.press` > `action.run`, `key_presses`=1 with the attributes, `action_duration` count 1 with `outcome=ok`); `failed_action_counts_error` and `timed_out_action_counts_timeout` (use `call_plugin` with a short limit; assert `action_errors` and the `outcome` attribute); `no_secrets_in_telemetry` (a command key `["sh","-c","TOPSECRET"]` and a plugin call with `args = { name = "TOPSECRET" }`, run through `run_action`: `capture().all_text()` does not contain `TOPSECRET`, and does contain `sh` as `command.program`); `serial_is_hashed` (the connect-event helper given serial `A00DA5091251MF` emits `serial_hash` of 8 hex chars and `all_text()` does not contain the serial).
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement.** Factor the connect/disconnect telemetry into small functions so tests need no hardware. Keep `spawn_command` behavior unchanged.
- [ ] **Step 4: Run** `cargo test --workspace` and clippy → PASS, clean.
- [ ] **Step 5: Commit** `Instrument deck sessions, key presses and actions`.

### Task 5: CLI

**Files:**
- Modify: `crates/streamctl-cli/Cargo.toml` (add `streamctl-telemetry`, `tracing`), `src/main.rs`

**Interfaces:**
- Consumes: `init`, `current_traceparent`, `Envelope`.
- Produces: `main` calls `let _telemetry = streamctl_telemetry::init("streamctl");` first (so every early `return` flushes on drop; the existing `println!`/`eprintln!` output stays exactly as is). A root span `streamctl.command` (field `command` = subcommand name, no file paths, no config contents) wraps the run; `connect` sends `Envelope { traceparent: current_traceparent(), request }` and records a child span `ipc.call` with `request.type`. Failures record `outcome=error` and the error text as a log event.

- [ ] **Step 1: Write failing tests**: unit test `request_line_carries_traceparent` (a helper `fn request_line(req: &Request) -> Vec<u8>` called inside `capture()` within an active span produces a line that parses as `Envelope` with `Some(traceparent)` whose trace id equals the span's); `request_line_without_telemetry_is_plain_json` (telemetry disabled → exactly the old JSON, no `traceparent` key); integration test `cli_exit_is_fast_when_endpoint_is_dead` (spawn the built `streamctl validate <tempfile>` with `OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:9`, assert it exits 0 within 4 s and prints the same stdout as without the variable).
- [ ] **Step 2: Run** `cargo test -p streamctl-cli` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test --workspace` → PASS.
- [ ] **Step 5: Commit** `Instrument the CLI`.

### Task 6: GUI

**Files:**
- Modify: `crates/streamctl-gui/Cargo.toml`, `src/main.rs`

**Interfaces:**
- Produces: `main` calls `init("streamctl-gui")`, opens root span `gui.run`, logs `info!("gui started")` and `info!("gui exited")`, and drops the guard after `iced::run` returns so telemetry flushes on window close. No metrics yet (the GUI has no actions); the span and logs make later work correlate.

- [ ] **Step 1: Write a failing check**: `cargo build -p streamctl-gui` already passes, so the failing test is a unit test in `main.rs`, `startup_logs_are_emitted` (calls a small `fn announce_start()` inside `capture()` and asserts a log record `gui started` plus span `gui.run`).
- [ ] **Step 2: Run** `cargo test -p streamctl-gui` → FAIL.
- [ ] **Step 3: Implement** `announce_start()` and wire `main`.
- [ ] **Step 4: Run** `cargo test --workspace`, `cargo build --workspace` → PASS.
- [ ] **Step 5: Commit** `Instrument the GUI`.

### Task 7: Docs, systemd drop-in, live verification

**Files:**
- Create: `docs/telemetry.md`, `contrib/systemd/streamctld-telemetry.conf` (drop-in example)

**Interfaces:**
- Produces: `docs/telemetry.md` covering the env variables (`OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_EXPORTER_OTLP_PROTOCOL=http/protobuf`, `OTEL_SERVICE_NAME` override), what is and is not recorded (the Global Constraints list), the metric/span catalogue, and example OpenObserve SQL for: key presses per day per key, slowest and failed actions, deck reconnects per week, config applies. Drop-in sets `OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318` and `OTEL_EXPORTER_OTLP_PROTOCOL=http/protobuf`. Use neutral wording: the doc names the endpoint as "a local OpenTelemetry collector", never thor's URL or tailnet names.

- [ ] **Step 1: Write the docs and the drop-in.**
- [ ] **Step 2: Verify docs** with `grep -rIn "tailb56d83\|ts.net\|thor" docs/telemetry.md contrib crates` returns nothing, and `cargo test --workspace` passes.
- [ ] **Step 3: Live check (ask the owner first; it restarts their daemon).** Install the drop-in under `~/.config/systemd/user/streamctld.service.d/`, `systemctl --user daemon-reload && restart streamctld`, press a few keys (ask the owner to press key 4 and run `streamctl status`, `streamctl dump`), wait 60 s, then query O2 read-only with the `o2man` tools: `list_streams` should show the `streamctl.*` metric streams, a traces stream with spans `key.press`, `action.run`, `ipc.request`, and a log stream with the daemon's events; confirm the CLI span and the daemon's `ipc.request` share one trace id.
- [ ] **Step 4: Commit** `Document telemetry and add a systemd drop-in example`.
