//! The plugin interface: a compiled-in integration (a clock, a light, ...)
//! that keys can call instead of running a command.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// Free-form action arguments, as written in the config.
pub type Args = serde_json::Map<String, serde_json::Value>;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct PluginError(pub String, pub bool);

impl PluginError {
    /// An action that failed because something did not answer in time.
    pub fn timeout(msg: impl Into<String>) -> Self {
        Self(msg.into(), true)
    }

    pub fn is_timeout(&self) -> bool {
        self.1
    }
}

impl From<String> for PluginError {
    fn from(s: String) -> Self {
        Self(s, false)
    }
}

impl From<&str> for PluginError {
    fn from(s: &str) -> Self {
        Self(s.into(), false)
    }
}

pub trait Plugin: Send + Sync {
    /// Check an action and its arguments without running it, so a bad
    /// config is rejected when applied rather than on the first key press.
    fn validate(&self, action: &str, args: &Args) -> Result<(), PluginError>;

    /// Run an action.
    fn invoke<'a>(
        &'a self,
        action: &'a str,
        args: &'a Args,
    ) -> BoxFuture<'a, Result<(), PluginError>>;
}

/// Builds a plugin from its `[plugins.<name>]` table.
pub type Factory = fn(&serde_json::Value) -> Result<Arc<dyn Plugin>, PluginError>;
