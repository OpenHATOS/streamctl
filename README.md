<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/header-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/header.svg">
    <img src="assets/header.svg" alt="streamctl: run your Stream Deck from a TOML file" width="100%">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/OpenHATOS/streamctl/actions/workflows/ci.yml"><img src="https://github.com/OpenHATOS/streamctl/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg" alt="License: MIT or Apache 2.0"></a>
  <img src="https://img.shields.io/badge/rust-1.88%2B-orange.svg" alt="Rust 1.88 or newer">
  <img src="https://img.shields.io/badge/platform-linux-informational.svg" alt="Platform: Linux">
</p>

streamctl runs your Elgato Stream Deck on Linux from a small background daemon. You describe every key in one TOML file: its color or icon, and the command that runs when you press it.

<p align="center">
  <img src="assets/deck.svg" alt="Diagram of a Stream Deck Mini: six keys numbered 0 to 5 in two rows of three, each labelled with something a key can do" width="560">
</p>

## ✨ Features

- **📄 One file sets everything.** Colors, icons, brightness, and actions all live in one TOML file. Anything you leave out stays blank.
- **🔁 Live reload.** `streamctl apply --watch` redraws the deck each time you save the file or change an icon.
- **👆 Tap and hold.** Give a key a second action that fires when you hold it.
- **🧩 Plugins.** A key can call a built-in plugin instead of a command. The first one drives a WS-604 wifi clock.
- **💾 Survives restarts.** The daemon remembers the last config you applied and redraws it when the deck reconnects.
- **🔭 Opt-in telemetry.** Send traces, metrics and logs to any OpenTelemetry collector. It is off unless you turn it on.

## 🚀 Quick Start

```bash
# 1. Let your user talk to the deck (one time, needs sudo)
sudo install -Dm644 contrib/udev/70-streamctl.rules \
  /etc/udev/rules.d/70-streamctl.rules
sudo udevadm control --reload && sudo udevadm trigger

# 2. Build and install
cargo build --release
install -Dm755 target/release/streamctld ~/.local/bin/streamctld
install -Dm755 target/release/streamctl ~/.local/bin/streamctl

# 3. Start the daemon as a user service
install -Dm644 contrib/systemd/streamctld.service \
  ~/.config/systemd/user/streamctld.service
systemctl --user daemon-reload && systemctl --user enable --now streamctld

# 4. Draw the example layout
streamctl apply streamctl.example.toml
streamctl status
```

Unplug and replug the deck after step 1 if `streamctl status` does not see it.

## 📋 Table of Contents

- [Features](#-features)
- [Quick Start](#-quick-start)
- [Why streamctl?](#-why-streamctl)
- [Installation](#-installation)
- [Usage](#-usage)
- [Plugins](#-plugins)
- [Telemetry](#-telemetry)
- [Documentation](#-documentation)
- [Getting Help](#-getting-help)
- [Contributing](#-contributing)
- [License](#-license)
- [Acknowledgements](#-acknowledgements)

## 🎯 Why streamctl?

Elgato's own Stream Deck app does not run on Linux. You still want your keys
to switch workspaces, launch tools, or start a timer.

streamctl keeps the setup small and easy to review. The config is plain text
that you can put in version control. The daemon is a single process. Each
action runs a program directly, with no shell in between unless you ask for
one, so a key does exactly what its config says.

## 🛠️ Installation

You need Rust 1.88 or newer and the udev development headers
(`systemd-devel` on Fedora, `libudev-dev` on Debian and Ubuntu).

The project is tested on a Stream Deck Mini on Fedora. The hardware library
supports other Elgato models, but they are untested here. Windows and macOS
are not supported.

<details>
<summary><b>Build from source</b></summary>

```bash
git clone https://github.com/OpenHATOS/streamctl
cd streamctl
cargo build --release
```

The build produces three programs in `target/release/`:

| Program | Purpose |
|---|---|
| `streamctld` | The daemon. It owns the deck and listens on a local socket. |
| `streamctl` | The command line tool that talks to the daemon. |
| `streamctl-gui` | A window built with iced. It is a placeholder for now. |

</details>

<details>
<summary><b>Give your user access to the deck</b></summary>

The udev rule in `contrib/udev/70-streamctl.rules` tags Elgato devices
(vendor `0fd9`) so the logged-in user can open them without root:

```bash
sudo install -Dm644 contrib/udev/70-streamctl.rules \
  /etc/udev/rules.d/70-streamctl.rules
sudo udevadm control --reload && sudo udevadm trigger
```

</details>

<details>
<summary><b>Run the daemon under systemd</b></summary>

```bash
install -Dm755 target/release/streamctld ~/.local/bin/streamctld
install -Dm644 contrib/systemd/streamctld.service \
  ~/.config/systemd/user/streamctld.service
systemctl --user daemon-reload && systemctl --user enable --now streamctld
journalctl --user -u streamctld -f
```

</details>

### Running Tests

```bash
cargo test --workspace
```

The tests run without a deck attached.

## 📖 Usage

Copy the example and edit it. Your copy is named `streamctl.toml`, which Git
ignores so personal settings stay out of the repository.

```bash
cp streamctl.example.toml streamctl.toml
streamctl validate            # check the file without sending it
streamctl apply --watch       # draw it, then redraw on every change
```

A key can have a color or an image, plus a command for a tap and another for a
hold. Keys are numbered from 0, left to right and top to bottom.

```toml
brightness = 70

[keys.0]
color = "#d62828"
press = ["notify-send", "streamctl", "key 0 pressed"]

[keys.1]
image = "icons/home.png"          # PNG, JPEG or BMP
press = ["wmctrl", "-s", "0"]
long_press = ["sh", "-c", "pkill -TERM firefox"]
long_press_ms = 600               # hold time, 500 by default
```

Commands are lists, not strings. They run without a shell. Start one with
`["sh", "-c", "..."]` when you want pipes or variables.

| Command | What it does |
|---|---|
| `streamctl status` | Show the daemon version and the connected deck |
| `streamctl apply [FILE] [--watch]` | Replace the whole deck setup from a file |
| `streamctl validate [FILE]` | Check a config file without sending it |
| `streamctl dump` | Print the config the daemon is running, as TOML |
| `streamctl brightness PERCENT` | Set brightness from 0 to 100 for now |
| `streamctl set-key KEY --color HEX` | Set one key to a color for now |
| `streamctl set-key KEY --image FILE` | Set one key to an image for now |
| `streamctl clear [KEY]` | Blank one key, or all keys, for now |
| `streamctl watch` | Print button events as they happen |

"For now" means the change lasts until the next `apply`. The file name
defaults to `streamctl.toml`. Pass `--socket PATH` to talk to a daemon on a
different socket.

## 🧩 Plugins

A key action can name a plugin instead of a command. The WS-604 plugin
controls a West Ocean WS-604 wifi clock over plain HTTP. It can press the
clock's buttons, set the time, and set alarms. The example config shows a
stopwatch key built from it.

```toml
[plugins.ws604]
host = "clock.example.com"

[keys.4]
color = "#2a9d8f"
press = { plugin = "ws604", action = "stopwatch", args = { enter = ["m1", "mode_plus", "mode_plus", "mode_plus", "mode_plus", "mode_plus", "play_pause"], toggle = "play_pause" } }
long_press = { plugin = "ws604", action = "clock_mode", args = { buttons = ["m1"] } }
```

Try a button before you wire it up:

```bash
cargo run -p ws604 --example button -- clock.example.com mode_plus
```

## 🔭 Telemetry

Telemetry is off by default. Set `OTEL_EXPORTER_OTLP_ENDPOINT` to point at a
local OpenTelemetry collector, and the daemon and tools send traces, metrics
and logs over OTLP/HTTP. Every deck write becomes its own span, which helps
when the keys go blank and you need to know why.

Exported data never includes your command arguments, file paths, host names
or the deck's serial number. See [docs/telemetry.md](docs/telemetry.md) for
the full list and example queries.

## 📚 Documentation

- [Telemetry](docs/telemetry.md): what is recorded, metrics, and queries
- [WS-604 remote behavior](docs/ws604-remote-behavior.md): what each clock
  button does in each mode, measured on a real clock
- [WS-604 API description](docs/ws604-openapi.yaml)
- [Example config](streamctl.example.toml): every option, with comments

## 💬 Getting Help

- Found a bug, or have a question or idea? Open an
  [issue](https://github.com/OpenHATOS/streamctl/issues). For bugs, include
  your deck model and the output of `journalctl --user -u streamctld`.

## 🤝 Contributing

Contributions are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) covers the
build, `cargo test --workspace`, and `just scan` for secret and vulnerability
checks. Please read the [Code of Conduct](CODE_OF_CONDUCT.md) first, and report
security problems as described in [SECURITY.md](SECURITY.md).

## 📄 License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.

## 🙏 Acknowledgements

- [`elgato-streamdeck`](https://crates.io/crates/elgato-streamdeck) talks to
  the hardware.
- [iced](https://iced.rs) draws the GUI window.
- [OpenTelemetry](https://opentelemetry.io) powers the optional telemetry.
