//! Client for the West Ocean WS-604 wifi clock (plain HTTP, no TLS).
//!
//! The device API is described in `docs/ws604-openapi.yaml`. Buttons of the
//! stock remote go over a WebSocket on port 81; time, alarm and countdown
//! presets are HTML form posts.

mod button;
mod client;
mod forms;
mod plugin;

pub use button::Button;
pub use client::Ws604Client;
pub use plugin::{factory, Ws604Plugin, NAME};
pub use forms::{alarm_setup, clock_setup, default_setup, Alarm, AlarmMode, Presets};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("bad host {0:?}: give a bare host name or address, without scheme, port or path")]
    BadHost(String),
    #[error("unknown button {0:?}")]
    UnknownButton(String),
    #[error("{0}")]
    Invalid(String),
    #[error("clock answered with HTTP status {0}")]
    Status(u16),
    #[error("clock did not answer in time")]
    Timeout,
    #[error("io error talking to the clock: {0}")]
    Io(#[from] std::io::Error),
    #[error("websocket error: {0}")]
    Ws(String),
}
