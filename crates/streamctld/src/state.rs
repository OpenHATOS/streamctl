use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use elgato_streamdeck::AsyncStreamDeck;
use image::{DynamicImage, RgbImage};
use streamctl_core::{
    Config, DeviceInfo, Event, KeyAction, KeyConfig, KeySource, DEFAULT_BRIGHTNESS,
};

use crate::plugins::{self, Registry};
use tokio::sync::{broadcast, Mutex};

/// What one key should show and do.
#[derive(Clone, Default)]
pub struct KeyState {
    pub source: Option<KeySource>,
    pub image: Option<DynamicImage>,
    pub press: Option<KeyAction>,
    pub long_press: Option<KeyAction>,
    pub long_press_ms: Option<u32>,
}

/// Everything the daemon knows. Lives behind one lock so that applying a
/// command and (re)applying the saved layout after a reconnect never interleave.
pub struct Inner {
    pub brightness: u8,
    /// Desired key contents, redrawn whenever the deck (re)connects.
    pub keys: BTreeMap<u8, KeyState>,
    /// Running plugins, and the `[plugins.*]` tables they were built from.
    pub plugins: Registry,
    pub plugin_cfg: BTreeMap<String, serde_json::Value>,
    /// The connected deck, if any.
    pub device: Option<(AsyncStreamDeck, DeviceInfo)>,
}

impl Inner {
    /// The running setup expressed as a (normalised) config.
    pub fn config(&self) -> Config {
        let keys = self
            .keys
            .iter()
            .map(|(&k, s)| {
                let mut kc = KeyConfig {
                    press: s.press.clone(),
                    long_press: s.long_press.clone(),
                    long_press_ms: s.long_press_ms,
                    ..Default::default()
                };
                match &s.source {
                    Some(KeySource::Color { r, g, b }) => {
                        kc.color = Some(format!("#{r:02x}{g:02x}{b:02x}"))
                    }
                    Some(KeySource::Image { path }) => kc.image = Some(path.clone()),
                    None => {}
                }
                (k, kc)
            })
            .collect();
        Config {
            brightness: Some(self.brightness),
            keys,
            plugins: self.plugin_cfg.clone(),
        }
    }
}

pub struct Shared {
    pub inner: Mutex<Inner>,
    pub events: broadcast::Sender<Event>,
}

impl Shared {
    pub fn new() -> Self {
        let (events, _) = broadcast::channel(64);
        Self {
            inner: Mutex::new(Inner {
                brightness: DEFAULT_BRIGHTNESS,
                keys: BTreeMap::new(),
                plugins: Registry::new(),
                plugin_cfg: BTreeMap::new(),
                device: None,
            }),
            events,
        }
    }
}

pub fn solid(r: u8, g: u8, b: u8) -> DynamicImage {
    // The driver resizes to the key size, so a tiny image is enough.
    DynamicImage::ImageRgb8(RgbImage::from_pixel(8, 8, image::Rgb([r, g, b])))
}

pub fn load_source(source: &KeySource) -> Result<DynamicImage> {
    match source {
        KeySource::Color { r, g, b } => Ok(solid(*r, *g, *b)),
        KeySource::Image { path } => {
            ensure!(path.is_absolute(), "image path must be absolute");
            image::open(path).with_context(|| format!("loading {}", path.display()))
        }
    }
}

/// Validate `config` and load every image it needs. Blocking (reads files).
/// Nothing is changed on failure, so a bad config can never half-apply.
/// Report a config problem. The full error text (it can quote config lines and
/// file paths) goes to stderr only; telemetry gets just the fixed message.
pub fn report_config_error(msg: &str, e: &dyn std::fmt::Display) {
    tracing::warn!(target: "streamctld::local", "{msg}: {e:#}");
    tracing::warn!(target: "streamctld::export", "{msg}");
}

pub fn build_keys(config: &Config) -> Result<Built> {
    config.validate()?;
    let plugins = tracing::info_span!("plugins.build").in_scope(|| -> Result<_> {
        let plugins = plugins::build(config)?;
        plugins::check_keys(config, &plugins)?;
        Ok(plugins)
    })?;
    let _keys_span = tracing::info_span!("keys.build").entered();
    let mut keys = BTreeMap::new();
    for (&k, kc) in &config.keys {
        let source = kc.source();
        let image = source
            .as_ref()
            .map(load_source)
            .transpose()
            .with_context(|| format!("key {k}"))?;
        keys.insert(
            k,
            KeyState {
                source,
                image,
                press: kc.press.clone(),
                long_press: kc.long_press.clone(),
                long_press_ms: kc.long_press_ms,
            },
        );
    }
    Ok(Built {
        keys,
        plugins,
        plugin_cfg: config.plugins.clone(),
    })
}

/// A validated config, ready to install.
pub struct Built {
    pub keys: BTreeMap<u8, KeyState>,
    pub plugins: Registry,
    pub plugin_cfg: BTreeMap<String, serde_json::Value>,
}

/// Human-readable difference between two normalised configs.
pub fn diff(old: &Config, new: &Config) -> Vec<String> {
    fn action(a: &KeyAction) -> String {
        match a {
            KeyAction::Command(argv) => argv.join(" "),
            KeyAction::Plugin(c) => format!("{}:{}", c.plugin, c.action),
        }
    }
    fn desc(k: &KeyConfig) -> String {
        let mut parts = vec![];
        if let Some(c) = &k.color {
            parts.push(format!("color {c}"));
        }
        if let Some(i) = &k.image {
            parts.push(format!("image {}", i.display()));
        }
        if let Some(p) = &k.press {
            parts.push(format!("press {}", action(p)));
        }
        if let Some(p) = &k.long_press {
            parts.push(format!("long_press {}", action(p)));
        }
        if parts.is_empty() {
            "blank".into()
        } else {
            parts.join(", ")
        }
    }

    let mut out = vec![];
    if old.brightness != new.brightness {
        out.push(format!(
            "brightness: {} -> {}",
            old.effective_brightness(),
            new.effective_brightness()
        ));
    }
    if old.plugins != new.plugins {
        out.push("plugins: settings changed".into());
    }
    let all: std::collections::BTreeSet<_> =
        old.keys.keys().chain(new.keys.keys()).copied().collect();
    for k in all {
        match (old.keys.get(&k), new.keys.get(&k)) {
            (None, Some(n)) => out.push(format!("key {k}: added ({})", desc(n))),
            (Some(_), None) => out.push(format!("key {k}: removed")),
            (Some(o), Some(n)) if o != n => {
                out.push(format!("key {k}: {} -> {}", desc(o), desc(n)))
            }
            _ => {}
        }
    }
    out
}

/// Copy `src` into the cache, named by a hash of its contents so identical
/// files share one copy and an edited file gets a new name. Returns the cached path.
fn cache_file(cache: &Path, src: &Path) -> Result<PathBuf> {
    use sha2::{Digest, Sha256};
    let bytes = std::fs::read(src).with_context(|| format!("reading {}", src.display()))?;
    let hash: String = Sha256::digest(&bytes)
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect();
    let name = match src.extension().and_then(|e| e.to_str()) {
        Some(ext) => format!("{hash}.{}", ext.to_ascii_lowercase()),
        None => hash,
    };
    let dest = cache.join(name);
    if !dest.exists() {
        let tmp = dest.with_extension("tmp");
        std::fs::write(&tmp, &bytes)?;
        std::fs::rename(&tmp, &dest)?;
    }
    Ok(dest)
}

/// Remember the applied config so a daemon restart comes back the same.
///
/// Images are copied into the cache and the saved config points at the
/// copies; cache files the saved config no longer uses are deleted.
pub fn persist(config: &Config) -> Result<()> {
    let dir = streamctl_core::state_dir()?;
    let cache = streamctl_core::cache_dir()?;
    std::fs::create_dir_all(&cache)?;

    let mut saved = config.clone();
    for (k, kc) in saved.keys.iter_mut() {
        if let Some(img) = &kc.image {
            kc.image = Some(cache_file(&cache, img).with_context(|| format!("key {k}"))?);
        }
    }

    let path = streamctl_core::saved_config_path()?;
    let tmp = dir.join("config.toml.tmp");
    std::fs::write(&tmp, saved.to_toml())?;
    std::fs::rename(&tmp, &path)?;

    let keep: std::collections::HashSet<_> = saved.image_paths().map(Path::to_path_buf).collect();
    for entry in std::fs::read_dir(&cache)?.flatten() {
        if !keep.contains(&entry.path()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    Ok(())
}

pub fn load_saved() -> Result<Option<(u8, Built)>> {
    let path = streamctl_core::saved_config_path()?;
    if !Path::new(&path).exists() {
        return Ok(None);
    }
    let config = Config::from_toml(&std::fs::read_to_string(&path)?)?;
    Ok(Some((config.effective_brightness(), build_keys(&config)?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_error_reports_keep_paths_and_text_out_of_telemetry() {
        let cap = streamctl_telemetry::testing::capture();
        let e = anyhow::anyhow!("key 1: reading /home/user/pics/SECRETIMG.png: not found");
        report_config_error("could not save config", &e);
        let text = cap.all_text();
        assert!(
            !text.contains("SECRETIMG") && !text.contains("/home/user"),
            "{text}"
        );
        assert!(cap
            .log_bodies()
            .iter()
            .any(|b| b.contains("could not save config")));
    }

    #[test]
    fn plugin_config_survives_build_and_save() {
        let _cap = streamctl_telemetry::testing::capture(); // build_keys makes spans
        let toml = r#"
[plugins.ws604]
host = "clock.example"

[keys.4]
press = { plugin = "ws604", action = "stopwatch", args = { enter = ["mode_plus"], toggle = "play_pause" } }
long_press = { plugin = "ws604", action = "clock_mode", args = { buttons = ["mode_minus"] } }
"#;
        let config = Config::from_toml(toml).unwrap();
        let built = build_keys(&config).unwrap();
        let inner = Inner {
            brightness: 50,
            keys: built.keys,
            plugins: built.plugins,
            plugin_cfg: built.plugin_cfg,
            device: None,
        };
        let mut expected = config.clone();
        expected.brightness = Some(50);
        assert_eq!(inner.config(), expected);
        assert_eq!(
            Config::from_toml(&inner.config().to_toml()).unwrap(),
            expected
        );
    }
}
