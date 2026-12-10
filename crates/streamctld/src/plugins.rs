//! The compiled-in plugins, and checking that a config's plugin keys make sense.

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use streamctl_core::{Config, Factory, KeyAction, Plugin};

pub type Registry = BTreeMap<String, Arc<dyn Plugin>>;

/// Every plugin this daemon was built with. Adding one is a dependency plus a line here.
const FACTORIES: &[(&str, Factory)] = &[(ws604::NAME, ws604::factory as Factory)];

/// Instantiate each `[plugins.<name>]` table in the config.
pub fn build(config: &Config) -> Result<Registry> {
    let mut reg = Registry::new();
    for (name, cfg) in &config.plugins {
        let (_, factory) = FACTORIES
            .iter()
            .find(|(n, _)| n == name)
            .ok_or_else(|| anyhow!("unknown plugin {name:?}, this build has: {}", known()))?;
        let plugin = factory(cfg)
            .map_err(|e| anyhow!("{e}"))
            .with_context(|| format!("plugin {name}"))?;
        reg.insert(name.clone(), plugin);
    }
    Ok(reg)
}

fn known() -> String {
    FACTORIES
        .iter()
        .map(|(n, _)| *n)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Every plugin action on a key names a configured plugin and passes its own validation.
pub fn check_keys(config: &Config, reg: &Registry) -> Result<()> {
    for (key, kc) in &config.keys {
        for (what, action) in [("press", &kc.press), ("long_press", &kc.long_press)] {
            let Some(KeyAction::Plugin(call)) = action else {
                continue;
            };
            let plugin = reg.get(&call.plugin).ok_or_else(|| {
                anyhow!(
                    "key {key} {what}: plugin {:?} has no [plugins.{}] section",
                    call.plugin,
                    call.plugin
                )
            })?;
            plugin
                .validate(&call.action, &call.args)
                .map_err(|e| anyhow!("key {key} {what}: {} {}: {e}", call.plugin, call.action))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(toml: &str) -> Config {
        Config::from_toml(toml).unwrap()
    }

    const GOOD: &str = r#"
[plugins.ws604]
host = "clock.example"
[keys.4]
press = { plugin = "ws604", action = "button", args = { name = "play_pause" } }
"#;

    #[test]
    fn accepts_a_valid_config() {
        let c = cfg(GOOD);
        let reg = build(&c).unwrap();
        check_keys(&c, &reg).unwrap();
    }

    #[test]
    fn rejects_unconfigured_plugin() {
        let c = cfg("[keys.4]\npress = { plugin = \"ws604\", action = \"sync_time\" }");
        let err = check_keys(&c, &build(&c).unwrap()).unwrap_err().to_string();
        assert!(err.contains("key 4") && err.contains("ws604"), "{err}");
    }

    #[test]
    fn rejects_unknown_button() {
        let c = cfg(&GOOD.replace("play_pause", "nope"));
        let err = check_keys(&c, &build(&c).unwrap()).unwrap_err().to_string();
        assert!(err.contains("key 4") && err.contains("nope"), "{err}");
    }

    #[test]
    fn build_rejects_unknown_plugin_and_bad_host() {
        assert!(build(&cfg("[plugins.nope]\nx = 1")).is_err());
        assert!(build(&cfg("[plugins.ws604]\nhost = \"http://clock.example\"")).is_err());
    }
}
