# Telemetry

`streamctld`, `streamctl` and `streamctl-gui` can send traces, metrics and
logs over OpenTelemetry (OTLP/HTTP). It is **off by default**. It turns on only
when an OTLP endpoint is set in the environment, and the apps send to a local
OpenTelemetry collector, which holds any credentials and forwards the data on.

The purpose is to make future problems easier to debug and to show how the deck
is actually used.

## Turning it on

| Variable | Meaning |
|---|---|
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Collector base URL, for example `http://127.0.0.1:4318`. Unset or empty means off. |
| `OTEL_EXPORTER_OTLP_PROTOCOL` | Use `http/protobuf`. |
| `OTEL_SDK_DISABLED` | `true` forces telemetry off even if an endpoint is set. |
| `OTEL_SERVICE_NAME` | Overrides the service name (`streamctld`, `streamctl`, `streamctl-gui`). |
| `RUST_LOG` | Stderr log filter. Exporter internals are hidden unless you ask, for example `opentelemetry_sdk=warn`. |

Per-signal endpoint variables (`OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` and the
metrics and logs equivalents) also turn it on. For the daemon, install
`contrib/systemd/streamctld-telemetry.conf` as a systemd user drop-in:

```sh
mkdir -p ~/.config/systemd/user/streamctld.service.d
cp contrib/systemd/streamctld-telemetry.conf ~/.config/systemd/user/streamctld.service.d/telemetry.conf
systemctl --user daemon-reload && systemctl --user restart streamctld
```

A collector that is down never breaks or slows the apps: failed exports are
dropped, and the CLI waits at most 2 seconds on exit to flush.

## What is recorded

Key numbers, key kind (tap or long), plugin and action names, durations,
outcomes (`ok`, `error`, `timeout`), counts, the deck model, and a short hash
of the deck serial.

## What is never recorded

Command arguments or argv (only the program name), config contents, config
change text, image paths, file paths, the clock's host or port, button names
sent to the clock, request bodies, the raw deck serial, and error text in the
CLI's own telemetry.

## Traces

Each key press is its own trace (it is not nested under the deck session, which can last for days). The CLI sends its trace context in the request line (an optional `traceparent`
field), so a command and the daemon's work for it share one trace.

- `streamctl.command` > `ipc.call` (CLI) → `ipc.request` (daemon)
- `config.apply` > `plugins.build`, `keys.build`, `device.redraw`, `config.persist`
- `device.session` (one per deck connection)
- `device.redraw` (attrs: reason `connect` or `apply`, keys_wanted, keys_with_image, brightness, outcome) > `deck.step` (attr `step`: `set_brightness`, `clear_all`, `set_button_image` under a `deck.key` span, `flush`; plus `firmware_version` right after a connect). Every write to the deck is a `deck.step` with its own duration, outcome and `error.kind`.
- `key.press` > `action.run` > `ws604.send_buttons` / `ws604.http_post`
- `gui.run`

## Metrics

| Name | Type | Notes |
|---|---|---|
| `streamctl.key.presses` | counter | key, kind, action_kind, plugin, plugin.action |
| `streamctl.action.duration` | histogram (s) | plugin, plugin.action, outcome |
| `streamctl.action.errors` | counter | same labels; failures and timeouts |
| `streamctl.deck.connected` | up-down counter | 1 while a deck is connected |
| `streamctl.deck.reconnects` | counter | connections after the first |
| `streamctl.deck.disconnects` | counter | end |
| `streamctl.deck.session.duration` | histogram (s) | end; how long a connection lasted |
| `streamctl.deck.scans` | counter | result (`found`, `none`, `error`), every 2 s |
| `streamctl.deck.open.failures` | counter | deck found but could not be opened |
| `streamctl.deck.step.duration` | histogram (s) | step, outcome |
| `streamctl.deck.step.errors` | counter | step, error.kind |
| `streamctl.deck.redraw.duration` | histogram (s) | reason, outcome |
| `streamctl.daemon.starts` | counter | one per process start |
| `streamctl.daemon.shutdowns` | counter | reason (`signal`, `server_exited`, `device_manager_exited`) |
| `streamctl.config.applies` | counter | outcome |
| `streamctl.ipc.requests` | counter | type, outcome |
| `streamctl.ipc.duration` | histogram (s) | type, outcome |
| `ws604.requests` | counter | operation, outcome |
| `ws604.request.duration` | histogram (s) | operation, outcome |

Metrics export every 30 seconds as **deltas**: each point is the change since the previous export, so `sum(value)` over a time range gives the total for that range. The exception is `streamctl.deck.connected`, an up-down counter, which stays cumulative; read its latest value rather than summing it.

## Example OpenObserve queries

Field names depend on your collector's mapping; check the stream schema first.

Key presses per day per key:

```sql
SELECT date_trunc('day', to_timestamp_micros(_timestamp)) AS day,
       key, sum(value) AS presses
FROM "streamctl_key_presses"
GROUP BY day, key ORDER BY day DESC, presses DESC
```

Slowest actions (traces):

```sql
SELECT operation_name, max(duration) AS slowest_us, count(*) AS n
FROM "default"
WHERE operation_name IN ('action.run', 'ws604.send_buttons', 'ws604.http_post')
GROUP BY operation_name ORDER BY slowest_us DESC
```

Failed actions:

```sql
SELECT plugin_action, outcome, sum(value) AS failures
FROM "streamctl_action_errors"
GROUP BY plugin_action, outcome ORDER BY failures DESC
```

Deck reconnects per week:

```sql
SELECT date_trunc('week', to_timestamp_micros(_timestamp)) AS week, sum(value) AS reconnects
FROM "streamctl_deck_reconnects" GROUP BY week ORDER BY week DESC
```

Config applies:

```sql
SELECT outcome, sum(value) AS applies FROM "streamctl_config_applies" GROUP BY outcome
```

## Debugging a blank deck

The deck cannot be read back, so a blank deck looks healthy from the host.
What is recorded instead is the context around each draw. After it happens,
look at the minutes around it:

Logs land in the collector's app-log stream (`kudzu_app_logs` here); the
message is `body` and each field is its own column. Every log line carries the
`trace_id` of the span it happened in, so a log joins to its trace.

Daemon starts and shutdowns (rapid restarts show as several starts close
together; `shutting down` carries `reason` and `uptime_s`):

```sql
SELECT _timestamp, body, reason, uptime_s FROM "kudzu_app_logs"
WHERE service_name = 'streamctld' AND body IN ('daemon started', 'shutting down')
ORDER BY _timestamp DESC
```

Each connect logs `since_disconnect_ms` (the text `None` on the first connect
of a process) and `daemon_uptime_ms`; each `deck redrawn` logs `keys_wanted`,
`keys_with_image` and `took_ms`; `deck answered after redraw` carries the
firmware version. Compare a blank run with a good one: step timings in
`deck.step` spans (a `clear_all` or `set_button_image` far faster or slower
than usual), a missing `deck answered after redraw` line, or a
`streamctl.deck.step.errors` count above zero.

Slowest steps:

```sql
SELECT step, max(duration) AS slowest_us, count(*) AS n
FROM "default" WHERE operation_name = 'deck.step' GROUP BY step ORDER BY slowest_us DESC
```
