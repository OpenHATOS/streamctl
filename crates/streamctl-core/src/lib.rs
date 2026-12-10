//! Shared types and IPC protocol used by the daemon, CLI and GUI.
//!
//! Transport: a Unix stream socket at [`socket_path`]. Each message is one
//! line of JSON (`\n` terminated). The client sends a [`Request`] and reads one
//! [`Response`]. After a [`Request::Subscribe`] the daemon keeps the connection
//! open and pushes [`Response::Event`] lines.

use std::path::PathBuf;

mod config;
pub use config::{
    parse_color, Config, ConfigError, KeyAction, KeyConfig, PluginCall, DEFAULT_BRIGHTNESS,
    DEFAULT_LONG_PRESS_MS,
};

mod plugin;
pub use plugin::{Args, BoxFuture, Factory, Plugin, PluginError};

use serde::{Deserialize, Serialize};

/// File name of the control socket inside `$XDG_RUNTIME_DIR`.
pub const SOCKET_NAME: &str = "streamctl.sock";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("protocol error: {0}")]
    Protocol(#[from] serde_json::Error),
    #[error("XDG_RUNTIME_DIR is not set")]
    NoRuntimeDir,
    #[error("neither XDG_STATE_HOME nor HOME is set")]
    NoStateDir,
}

pub type Result<T> = std::result::Result<T, Error>;

/// Path of the daemon's control socket (`$XDG_RUNTIME_DIR/streamctl.sock`).
pub fn socket_path() -> Result<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").ok_or(Error::NoRuntimeDir)?;
    Ok(PathBuf::from(dir).join(SOCKET_NAME))
}

/// The daemon's state directory (`$XDG_STATE_HOME/streamctl`).
pub fn state_dir() -> Result<PathBuf> {
    let base = match std::env::var_os("XDG_STATE_HOME") {
        Some(d) => PathBuf::from(d),
        None => {
            PathBuf::from(std::env::var_os("HOME").ok_or(Error::NoStateDir)?).join(".local/state")
        }
    };
    Ok(base.join("streamctl"))
}

/// File where the daemon remembers the last applied config across restarts.
pub fn saved_config_path() -> Result<PathBuf> {
    Ok(state_dir()?.join("config.toml"))
}

/// Where the daemon keeps copies of files the saved config refers to, so a
/// restart does not depend on the originals still being where they were.
pub fn cache_dir() -> Result<PathBuf> {
    Ok(state_dir()?.join("cache"))
}

/// What to draw on a key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KeySource {
    /// Solid colour.
    Color { r: u8, g: u8, b: u8 },
    /// Image file, read by the daemon. Must be an absolute path.
    Image { path: PathBuf },
}

/// A request sent from a client (CLI/GUI) to the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    Status,
    SetBrightness {
        percent: u8,
    },
    SetKey {
        key: u8,
        source: KeySource,
    },
    ClearKey {
        key: u8,
    },
    ClearAll,
    /// Replace the whole deck setup with this config (paths already absolute).
    Apply {
        config: Config,
    },
    /// Return the config the daemon is currently running.
    GetConfig,
    /// Turn this connection into an event stream.
    Subscribe,
}

/// A [`Request`] as it travels on the socket: the request itself plus an
/// optional W3C `traceparent`, so a client's trace continues in the daemon.
/// The request fields are flattened, so a line without `traceparent` is
/// exactly the old format and old clients and daemons keep working.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    #[serde(
        default,
        deserialize_with = "lenient_traceparent",
        skip_serializing_if = "Option::is_none"
    )]
    pub traceparent: Option<String>,
    #[serde(flatten)]
    pub request: Request,
}

/// A trace header is a courtesy: anything that is not a string is dropped
/// rather than failing the request it came with.
fn lenient_traceparent<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) => Some(s),
        _ => None,
    })
}

impl From<Request> for Envelope {
    fn from(request: Request) -> Self {
        Self {
            traceparent: None,
            request,
        }
    }
}

/// Description of the connected deck.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub model: String,
    pub serial: String,
    pub key_count: u8,
    pub columns: u8,
    pub rows: u8,
}

/// Something that happened on the deck.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    ButtonDown { key: u8 },
    ButtonUp { key: u8 },
    DeviceConnected { device: DeviceInfo },
    DeviceDisconnected,
}

/// A response sent from the daemon to a client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Status {
        version: String,
        device: Option<DeviceInfo>,
    },
    Ok,
    /// Result of [`Request::Apply`]: human-readable list of what changed.
    Applied {
        changes: Vec<String>,
    },
    Config {
        config: Config,
    },
    Error {
        message: String,
    },
    Event(Event),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_roundtrip() {
        let req = Request::SetKey {
            key: 2,
            source: KeySource::Color { r: 1, g: 2, b: 3 },
        };
        let json = serde_json::to_string(&req).unwrap();
        assert_eq!(
            json,
            r#"{"type":"set_key","key":2,"source":{"kind":"color","r":1,"g":2,"b":3}}"#
        );
        assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), req);
    }

    #[test]
    fn apply_request_roundtrip() {
        let config = Config::from_toml("[keys.3]\ncolor = \"#010203\"").unwrap();
        let req = Request::Apply { config };
        let json = serde_json::to_string(&req).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), req);
    }

    const TP: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

    #[test]
    fn envelope_without_traceparent_is_plain_request_json() {
        let json = serde_json::to_string(&Envelope::from(Request::Status)).unwrap();
        assert_eq!(json, r#"{"type":"status"}"#);
    }

    #[test]
    fn envelope_parses_old_client_line() {
        let e: Envelope = serde_json::from_str(r#"{"type":"set_brightness","percent":7}"#).unwrap();
        assert_eq!(
            e,
            Envelope {
                traceparent: None,
                request: Request::SetBrightness { percent: 7 }
            }
        );
    }

    #[test]
    fn envelope_carries_traceparent() {
        let line = format!(r#"{{"traceparent":"{TP}","type":"status"}}"#);
        let e: Envelope = serde_json::from_str(&line).unwrap();
        assert_eq!(e.traceparent.as_deref(), Some(TP));
        assert!(serde_json::to_string(&e).unwrap().contains(TP));
    }

    #[test]
    fn envelope_ignores_a_non_string_traceparent() {
        for bad in ["123", "{\"a\":1}", "[1]", "true", "null"] {
            let line = format!(r#"{{"traceparent":{bad},"type":"status"}}"#);
            let e: Envelope =
                serde_json::from_str(&line).unwrap_or_else(|err| panic!("{bad}: {err}"));
            assert_eq!(e.traceparent, None, "{bad}");
            assert_eq!(e.request, Request::Status);
        }
    }

    #[test]
    fn envelope_roundtrips_apply() {
        let config = Config::from_toml(
            "[plugins.ws604]\nhost = \"x\"\n[keys.4]\npress = { plugin = \"ws604\", action = \"sync_time\" }",
        )
        .unwrap();
        let e = Envelope {
            traceparent: Some(TP.into()),
            request: Request::Apply { config },
        };
        let json = serde_json::to_string(&e).unwrap();
        assert_eq!(serde_json::from_str::<Envelope>(&json).unwrap(), e);
    }

    #[test]
    fn event_roundtrip() {
        let resp = Response::Event(Event::ButtonDown { key: 4 });
        let json = serde_json::to_string(&resp).unwrap();
        assert_eq!(serde_json::from_str::<Response>(&json).unwrap(), resp);
    }
}
