//! Shared types and IPC protocol used by the daemon, CLI and GUI.
//!
//! Transport: a Unix stream socket at [`socket_path`]. Each message is one
//! line of JSON (`\n` terminated). The client sends a [`Request`] and reads one
//! [`Response`]. After a [`Request::Subscribe`] the daemon keeps the connection
//! open and pushes [`Response::Event`] lines.

use std::path::PathBuf;

mod config;
pub use config::{
    parse_color, Config, ConfigError, KeyAction, KeyConfig, PluginCall, DEFAULT_BRIGHTNESS, DEFAULT_LONG_PRESS_MS,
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
        None => PathBuf::from(std::env::var_os("HOME").ok_or(Error::NoStateDir)?).join(".local/state"),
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
    SetBrightness { percent: u8 },
    SetKey { key: u8, source: KeySource },
    ClearKey { key: u8 },
    ClearAll,
    /// Replace the whole deck setup with this config (paths already absolute).
    Apply { config: Config },
    /// Return the config the daemon is currently running.
    GetConfig,
    /// Turn this connection into an event stream.
    Subscribe,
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
    Status { version: String, device: Option<DeviceInfo> },
    Ok,
    /// Result of [`Request::Apply`]: human-readable list of what changed.
    Applied { changes: Vec<String> },
    Config { config: Config },
    Error { message: String },
    Event(Event),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_roundtrip() {
        let req = Request::SetKey { key: 2, source: KeySource::Color { r: 1, g: 2, b: 3 } };
        let json = serde_json::to_string(&req).unwrap();
        assert_eq!(json, r#"{"type":"set_key","key":2,"source":{"kind":"color","r":1,"g":2,"b":3}}"#);
        assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), req);
    }

    #[test]
    fn apply_request_roundtrip() {
        let config = Config::from_toml("[keys.3]\ncolor = \"#010203\"").unwrap();
        let req = Request::Apply { config };
        let json = serde_json::to_string(&req).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), req);
    }

    #[test]
    fn event_roundtrip() {
        let resp = Response::Event(Event::ButtonDown { key: 4 });
        let json = serde_json::to_string(&resp).unwrap();
        assert_eq!(serde_json::from_str::<Response>(&json).unwrap(), resp);
    }
}
