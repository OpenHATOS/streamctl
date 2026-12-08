# WS-604 clock plugin: design

## Intent
Let Stream Deck keys control a West Ocean WS-604 wifi clock/timer (plain HTTP,
no HTTPS) by calling a library the daemon links in, with no subprocess.
Source of truth for the device API: `docs/ws604-openapi.yaml`.

## Goals
- New crate `crates/ws604`: a typed client for the clock, usable on its own.
- A small `Plugin` trait in `streamctl-core`; `ws604` implements it; `streamctld`
  registers it in a compiled-in registry. A future plugin is one dependency and one line.
- Keys can invoke plugin actions from `press` and `long_press`.
- Existing configs keep working unchanged.

## Non-goals / anti-goals
- No dynamic loading, no ABI, no `unsafe` (workspace forbids it).
- No firmware update (`/update`) and no Wi-Fi setup (`/wifiSetup`). The wifi
  page leaks the saved password, so the crate never reads or logs it.
- Don't touch the in-progress cache/persist work in `streamctld/state.rs`,
  `server.rs`, `streamctl-core/lib.rs` beyond what the plugin hook needs.

## Approaches considered
- **A. Plugin trait, compiled in (chosen).** Small trait, registry, config
  table per plugin. Trades a little core churn for reuse by later devices.
- B. Hard-wired clock support: less code, but clock-specific fields in the
  core config and rework for the next device.
- C. Library plus CLI invoked via `press` argv: lowest risk, but not a daemon plugin.

## Design
**Trait (`streamctl-core::plugin`)**
```rust
#[async_trait-free: returns boxed future]
trait Plugin: Send + Sync {
    fn name(&self) -> &'static str;
    fn invoke<'a>(&'a self, action: &'a str, args: &'a toml::Table) -> BoxFuture<'a, Result<(), PluginError>>;
}
type Factory = fn(&toml::Table) -> Result<Arc<dyn Plugin>, PluginError>;
```
`validate_action(action, args)` is also on the trait so bad configs are rejected
at apply time, not on first press.

**Config**
```toml
[plugins.ws604]
host = "192.168.1.50"          # optional port override not needed; WS is :81

[keys.4]
press      = { plugin = "ws604", action = "button", args = { name = "play_pause" } }
long_press = { plugin = "ws604", action = "sync_time" }
```
`press`/`long_press` become an untagged enum: `Command(Vec<String>)` or
`Action { plugin, action, args }`. Validation: plugin must be configured and
registered, and the action and args must validate.

**ws604 crate**
- `Button` enum with all 24 codes from `x-websocket.buttonCodes` and name parsing.
- `Ws604Client::new(host)`; `send_button(Button)` opens `ws://host:81/`, sends
  one `#<code>` text frame, closes.
- `set_time(local datetime)` -> POST `/clockSetup` (y mod 100, Sunday = 0).
- `set_alarm`, `set_presets` -> POST `/alarmSetup`, `/defaultSetup`, with the
  checkbox quirk encoded (`weekN=1&weekN=0` checked, `weekN=0` unchecked).
- Plugin actions: `button {name}`, `sync_time`, `set_alarm {...}`, `set_presets {...}`.
- Write responses are unverified on-device, so non-2xx is an error, and the
  body is otherwise ignored.

**Daemon**
- Registry built at startup; `Apply` instantiates configured plugins, validating first.
- `device.rs` dispatches an action key by spawning a task that calls `invoke`,
  with a timeout (5 s) and a `warn!` on error, the same as command failures today.

## My calls (change if you disagree)
- HTTP is a tiny hand-rolled POST over `tokio::net::TcpStream`, so no TLS stack
  and no `reqwest`. WebSocket uses `tokio-tungstenite` with no TLS features.
- A fresh connection per action. The clock sends one frame per press, so no
  persistent connection.
- `sync_time` uses the daemon host's local time via `chrono` (or `time`; builder's choice).
- Tests: unit tests for form encoding and button codes; an in-process mock
  WS/HTTP server for the client; config parse/validate tests. No real-device test.
- Doc committed with the implementation, not before.

## Left to the builder
Exact error types, the `set_alarm`/`set_presets` arg shapes, and the
`streamctl.example.toml` additions.

## Addendum (after implementation and live testing)
- Added actions `stopwatch {enter, toggle}` and `clock_mode {buttons}` (the daemon-side latch
  tracks whether the clock was put in stopwatch mode) and `buttons {names}`.
- The clock drops a press if the WebSocket closes right after the frame, so the client
  keeps the connection open 500 ms and sends sequences over one connection (`send_buttons`).
- The daemon's per-action timeout is 15 s, not 5 s (sequences; each button has its own 5 s limit).
- Device behavior per mode and button: `docs/ws604-remote-behavior.md`.
