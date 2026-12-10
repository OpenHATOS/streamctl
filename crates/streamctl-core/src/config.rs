//! The declarative configuration: what the deck should look like and do.
//!
//! ```toml
//! brightness = 70
//!
//! [keys.0]
//! color = "#ff0000"
//! press = ["notify-send", "hello"]
//!
//! [keys.1]
//! image = "icons/mic.png"   # relative to this file
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Args, KeySource};

pub const DEFAULT_BRIGHTNESS: u8 = 50;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// 0-100. Defaults to 50 when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brightness: Option<u8>,
    /// Key index (0-based, left to right, top to bottom) to its settings.
    /// Keys not listed here are blank.
    #[serde(default, deserialize_with = "key_map")]
    pub keys: BTreeMap<u8, KeyConfig>,
    /// Settings for each plugin, by plugin name (`[plugins.<name>]`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plugins: BTreeMap<String, serde_json::Value>,
}

/// A call into a plugin: `{ plugin = "ws604", action = "button", args = { ... } }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginCall {
    pub plugin: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Args::is_empty")]
    pub args: Args,
}

/// What a key does: run a command, or call a plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum KeyAction {
    Command(Vec<String>),
    Plugin(PluginCall),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyConfig {
    /// Solid colour as `#rrggbb`. Mutually exclusive with `image`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Image file (PNG/JPEG/BMP). Relative paths are relative to the config file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<PathBuf>,
    /// Command to run when the key is pressed: program followed by arguments.
    /// It is executed directly, not through a shell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub press: Option<KeyAction>,
    /// Command to run when the key is held. When set, `press` runs on release
    /// of a short press instead of on the initial touch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_press: Option<KeyAction>,
    /// How long to hold for `long_press`, in milliseconds. Default 500.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_press_ms: Option<u32>,
}

pub const DEFAULT_LONG_PRESS_MS: u32 = 500;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0}")]
    Parse(#[from] toml::de::Error),
    #[error("key {key}: {msg}")]
    Key { key: u8, msg: String },
    #[error("brightness must be 0-100, got {0}")]
    Brightness(u8),
}

/// Map keys arrive as strings in JSON (and inside tagged enums), so accept
/// both and parse them to key indexes ourselves.
fn key_map<'de, D>(d: D) -> Result<BTreeMap<u8, KeyConfig>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = BTreeMap::<String, KeyConfig>::deserialize(d)?;
    raw.into_iter()
        .map(|(k, v)| {
            k.parse::<u8>().map(|k| (k, v)).map_err(|_| {
                serde::de::Error::custom(format!("key index {k:?} is not a number 0-255"))
            })
        })
        .collect()
}

pub fn parse_color(s: &str) -> Option<(u8, u8, u8)> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some(((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

impl KeyConfig {
    /// What to draw, if anything.
    pub fn source(&self) -> Option<KeySource> {
        match (&self.color, &self.image) {
            (Some(c), _) => parse_color(c).map(|(r, g, b)| KeySource::Color { r, g, b }),
            (None, Some(path)) => Some(KeySource::Image { path: path.clone() }),
            (None, None) => None,
        }
    }
}

impl Config {
    /// Parse and validate TOML text. Image paths are left as written; call
    /// [`Config::resolve_paths`] before sending to the daemon.
    pub fn from_toml(text: &str) -> Result<Self, ConfigError> {
        let cfg: Config = toml::from_str(text)?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).expect("config is always serialisable")
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if let Some(b) = self.brightness {
            if b > 100 {
                return Err(ConfigError::Brightness(b));
            }
        }
        for (&key, k) in &self.keys {
            let err = |msg: &str| ConfigError::Key {
                key,
                msg: msg.into(),
            };
            if k.color.is_some() && k.image.is_some() {
                return Err(err("set either `color` or `image`, not both"));
            }
            if let Some(c) = &k.color {
                if parse_color(c).is_none() {
                    return Err(err(&format!("invalid colour {c:?}, expected \"#rrggbb\"")));
                }
            }
            for (name, cmd) in [("press", &k.press), ("long_press", &k.long_press)] {
                match cmd {
                    Some(KeyAction::Command(p)) if p.is_empty() || p[0].is_empty() => {
                        return Err(err(&format!(
                            "`{name}` needs a program name as its first element"
                        )));
                    }
                    Some(KeyAction::Plugin(c)) if c.plugin.is_empty() || c.action.is_empty() => {
                        return Err(err(&format!(
                            "`{name}` needs a non-empty `plugin` and `action`"
                        )));
                    }
                    _ => {}
                }
            }
            if let Some(ms) = k.long_press_ms {
                if k.long_press.is_none() {
                    return Err(err("`long_press_ms` is set but `long_press` is not"));
                }
                if !(50..=10_000).contains(&ms) {
                    return Err(err("`long_press_ms` must be between 50 and 10000"));
                }
            }
        }
        Ok(())
    }

    /// Make image paths absolute, relative to `base` (the config's directory).
    pub fn resolve_paths(&mut self, base: &Path) {
        for k in self.keys.values_mut() {
            if let Some(p) = &mut k.image {
                if p.is_relative() {
                    *p = base.join(&*p);
                }
            }
        }
    }

    /// Every file this config reads, for `--watch`.
    pub fn image_paths(&self) -> impl Iterator<Item = &Path> {
        self.keys.values().filter_map(|k| k.image.as_deref())
    }

    pub fn effective_brightness(&self) -> u8 {
        self.brightness.unwrap_or(DEFAULT_BRIGHTNESS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r##"
brightness = 70

[keys.0]
color = "#ff0000"
press = ["notify-send", "hi"]

[keys.5]
image = "icons/a.png"
"##;

    #[test]
    fn parses_sample() {
        let c = Config::from_toml(SAMPLE).unwrap();
        assert_eq!(c.brightness, Some(70));
        assert_eq!(
            c.keys[&0].source(),
            Some(KeySource::Color { r: 255, g: 0, b: 0 })
        );
        assert_eq!(c.keys[&5].image.as_deref(), Some(Path::new("icons/a.png")));
    }

    #[test]
    fn toml_roundtrip() {
        let c = Config::from_toml(SAMPLE).unwrap();
        assert_eq!(Config::from_toml(&c.to_toml()).unwrap(), c);
    }

    #[test]
    fn json_roundtrip() {
        let c = Config::from_toml(SAMPLE).unwrap();
        let j = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<Config>(&j).unwrap(), c);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(Config::from_toml("brightnes = 1").is_err()); // typo'd field
        assert!(Config::from_toml("brightness = 101").is_err());
        assert!(Config::from_toml("[keys.0]\ncolor = \"red\"").is_err());
        assert!(Config::from_toml("[keys.0]\ncolor = \"#000000\"\nimage = \"a.png\"").is_err());
        assert!(Config::from_toml("[keys.0]\npress = []").is_err());
        assert!(Config::from_toml("[keys.0]\nlong_press = []").is_err());
        assert!(Config::from_toml("[keys.0]\nlong_press_ms = 500").is_err());
        assert!(Config::from_toml("[keys.0]\nlong_press = [\"x\"]\nlong_press_ms = 5").is_err());
        assert!(Config::from_toml("[keys.0]\nlong_press = [\"x\"]\nlong_press_ms = 800").is_ok());
    }

    const PLUGIN_SAMPLE: &str = r##"
[plugins.ws604]
host = "clock.example"

[keys.4]
press = { plugin = "ws604", action = "button", args = { name = "play_pause" } }
long_press = { plugin = "ws604", action = "sync_time" }
"##;

    #[test]
    fn parses_plugin_action() {
        let c = Config::from_toml(PLUGIN_SAMPLE).unwrap();
        assert_eq!(c.plugins["ws604"]["host"], "clock.example");
        match c.keys[&4].press.as_ref().unwrap() {
            KeyAction::Plugin(p) => {
                assert_eq!((p.plugin.as_str(), p.action.as_str()), ("ws604", "button"));
                assert_eq!(p.args["name"], "play_pause");
            }
            other => panic!("expected plugin action, got {other:?}"),
        }
    }

    #[test]
    fn plugin_config_roundtrips_toml_and_json() {
        let c = Config::from_toml(PLUGIN_SAMPLE).unwrap();
        assert_eq!(Config::from_toml(&c.to_toml()).unwrap(), c);
        let j = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<Config>(&j).unwrap(), c);
    }

    #[test]
    fn argv_press_still_parses() {
        let c = Config::from_toml(SAMPLE).unwrap();
        assert_eq!(
            c.keys[&0].press,
            Some(KeyAction::Command(vec!["notify-send".into(), "hi".into()]))
        );
    }

    #[test]
    fn rejects_empty_plugin_or_action() {
        assert!(Config::from_toml("[keys.0]\npress = { plugin = \"\", action = \"a\" }").is_err());
        assert!(Config::from_toml("[keys.0]\npress = { plugin = \"a\", action = \"\" }").is_err());
    }

    #[test]
    fn rejects_unknown_field_in_call() {
        assert!(Config::from_toml(
            "[keys.0]\npress = { plugin = \"a\", action = \"b\", typo = 1 }"
        )
        .is_err());
    }

    #[test]
    fn example_config_parses() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../streamctl.example.toml"
        ))
        .unwrap();
        Config::from_toml(&text).unwrap();
        // The commented plugin example must also stay valid when enabled.
        let enabled: String = text
            .lines()
            .skip_while(|l| !l.starts_with("# [plugins.ws604]"))
            .take_while(|l| !l.starts_with("# Other ws604"))
            .filter_map(|l| l.strip_prefix("# "))
            .filter(|l| l.starts_with('[') || l.contains(" = "))
            .collect::<Vec<_>>()
            .join("\n");
        let c = Config::from_toml(&enabled).unwrap();
        assert!(c.plugins.contains_key("ws604") && c.keys.contains_key(&4));
    }

    #[test]
    fn resolves_relative_paths() {
        let mut c = Config::from_toml(SAMPLE).unwrap();
        c.resolve_paths(Path::new("/etc/deck"));
        assert_eq!(
            c.keys[&5].image.as_deref(),
            Some(Path::new("/etc/deck/icons/a.png"))
        );
    }
}
