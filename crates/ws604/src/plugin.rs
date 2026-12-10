//! The streamctl plugin: maps key actions onto the clock client.
//!
//! Actions (`args` in braces):
//! - `button {name}`: press one button
//! - `buttons {names, delay_ms?}`: press several in order
//! - `stopwatch {enter, toggle, delay_ms?}`: the first call presses the `enter`
//!   buttons (to reach stopwatch mode); later calls press `toggle`
//! - `clock_mode {buttons, delay_ms?}`: press the buttons that return to the
//!   normal clock, and forget that we are in stopwatch mode
//! - `sync_time {}`: set the clock from this machine's local time
//! - `set_alarm {mode, time, days}` and `set_presets {m2, m3, m4}`

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use streamctl_core::{Args, BoxFuture, Plugin, PluginError};
use tokio::sync::Mutex;

use crate::{Alarm, AlarmMode, Button, Presets, Ws604Client};

pub const NAME: &str = "ws604";

const DEFAULT_DELAY_MS: u64 = 150;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    host: String,
}

/// Build the plugin from its `[plugins.ws604]` table.
pub fn factory(cfg: &serde_json::Value) -> Result<Arc<dyn Plugin>, PluginError> {
    let s: Settings =
        serde_json::from_value(cfg.clone()).map_err(|e| format!("[plugins.ws604]: {e}"))?;
    let client = Ws604Client::new(&s.host).map_err(|e| e.to_string())?;
    Ok(Arc::new(Ws604Plugin::from_client(client)))
}

pub struct Ws604Plugin {
    client: Ws604Client,
    /// True once a `stopwatch` action has entered stopwatch mode. The mutex is
    /// held for a whole action, so rapid presses run one at a time.
    in_stopwatch: Mutex<bool>,
}

impl Ws604Plugin {
    pub fn from_client(client: Ws604Client) -> Self {
        Self {
            client,
            in_stopwatch: Mutex::new(false),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ButtonArgs {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SequenceArgs {
    #[serde(alias = "buttons")]
    names: Vec<String>,
    delay_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StopwatchArgs {
    enter: Vec<String>,
    toggle: String,
    delay_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AlarmArgs {
    mode: String,
    time: String,
    #[serde(default)]
    days: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetArgs {
    m2: (u8, u8),
    m3: (u8, u8),
    m4: (u8, u8),
}

enum Action {
    Button(Button),
    Buttons(Vec<Button>, Duration),
    Stopwatch {
        enter: Vec<Button>,
        toggle: Button,
        delay: Duration,
    },
    ClockMode(Vec<Button>, Duration),
    SyncTime,
    SetAlarm(Alarm),
    SetPresets(Presets),
}

/// A clock error as the plugin interface's error, keeping "timed out" visible.
fn plugin_err(e: crate::Error) -> PluginError {
    match e {
        crate::Error::Timeout => PluginError::timeout(e.to_string()),
        other => PluginError::from(other.to_string()),
    }
}

fn buttons(names: &[String]) -> Result<Vec<Button>, PluginError> {
    names
        .iter()
        .map(|n| {
            n.parse::<Button>()
                .map_err(|e| PluginError::from(e.to_string()))
        })
        .collect()
}

fn delay(ms: Option<u64>) -> Duration {
    Duration::from_millis(ms.unwrap_or(DEFAULT_DELAY_MS))
}

fn args_of<T: serde::de::DeserializeOwned>(action: &str, args: &Args) -> Result<T, PluginError> {
    serde_json::from_value(serde_json::Value::Object(args.clone()))
        .map_err(|e| PluginError::from(format!("{action}: {e}")))
}

fn parse(action: &str, args: &Args) -> Result<Action, PluginError> {
    Ok(match action {
        "button" => Action::Button(buttons(&[args_of::<ButtonArgs>(action, args)?.name])?[0]),
        "buttons" => {
            let a: SequenceArgs = args_of(action, args)?;
            Action::Buttons(buttons(&a.names)?, delay(a.delay_ms))
        }
        "stopwatch" => {
            let a: StopwatchArgs = args_of(action, args)?;
            Action::Stopwatch {
                enter: buttons(&a.enter)?,
                toggle: buttons(&[a.toggle])?[0],
                delay: delay(a.delay_ms),
            }
        }
        "clock_mode" => {
            let a: SequenceArgs = args_of(action, args)?;
            Action::ClockMode(buttons(&a.names)?, delay(a.delay_ms))
        }
        "sync_time" => {
            if !args.is_empty() {
                return Err("sync_time takes no args".into());
            }
            Action::SyncTime
        }
        "set_alarm" => {
            let a: AlarmArgs = args_of(action, args)?;
            Action::SetAlarm(parse_alarm(a)?)
        }
        "set_presets" => {
            let a: PresetArgs = args_of(action, args)?;
            let p = Presets {
                m2: a.m2,
                m3: a.m3,
                m4: a.m4,
            };
            crate::default_setup(&p).map_err(|e| e.to_string())?;
            Action::SetPresets(p)
        }
        other => return Err(format!("unknown ws604 action {other:?}").into()),
    })
}

fn parse_alarm(a: AlarmArgs) -> Result<Alarm, PluginError> {
    let mode = match a.mode.as_str() {
        "daily" => AlarmMode::Daily,
        "hourly" => AlarmMode::Hourly,
        "disabled" => AlarmMode::Disabled,
        m => return Err(format!("alarm mode must be daily, hourly or disabled, got {m:?}").into()),
    };
    let (h, m) = a.time.split_once(':').ok_or("alarm time must be HH:MM")?;
    let time = (
        h.parse::<u8>().map_err(|_| "alarm time must be HH:MM")?,
        m.parse::<u8>().map_err(|_| "alarm time must be HH:MM")?,
    );
    const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
    let mut days = [false; 7];
    for d in &a.days {
        let i = DAYS
            .iter()
            .position(|n| n == d)
            .ok_or_else(|| format!("unknown day {d:?}, use mon..sun"))?;
        days[i] = true;
    }
    let alarm = Alarm { mode, time, days };
    crate::alarm_setup(&alarm).map_err(|e| e.to_string())?;
    Ok(alarm)
}

impl Ws604Plugin {
    async fn press_all(&self, list: &[Button], gap: Duration) -> Result<(), PluginError> {
        self.client
            .send_buttons(list, gap)
            .await
            .map_err(plugin_err)
    }

    async fn run(&self, action: Action) -> Result<(), PluginError> {
        let err = plugin_err;
        match action {
            Action::Button(b) => self.client.send_button(b).await.map_err(err),
            Action::Buttons(list, gap) => self.press_all(&list, gap).await,
            Action::Stopwatch {
                enter,
                toggle,
                delay,
            } => {
                let mut in_sw = self.in_stopwatch.lock().await;
                if *in_sw {
                    self.client.send_button(toggle).await.map_err(err)
                } else {
                    self.press_all(&enter, delay).await?;
                    *in_sw = true;
                    Ok(())
                }
            }
            Action::ClockMode(list, gap) => {
                let mut in_sw = self.in_stopwatch.lock().await;
                let r = self.press_all(&list, gap).await;
                // Whatever happened, the next stopwatch press starts from the
                // top: that is the best guess when the clock was unreachable.
                *in_sw = false;
                r
            }
            Action::SyncTime => self
                .client
                .set_time(chrono::Local::now().naive_local())
                .await
                .map_err(err),
            Action::SetAlarm(a) => self.client.set_alarm(&a).await.map_err(err),
            Action::SetPresets(p) => self.client.set_presets(&p).await.map_err(err),
        }
    }
}

impl Plugin for Ws604Plugin {
    fn validate(&self, action: &str, args: &Args) -> Result<(), PluginError> {
        parse(action, args).map(|_| ())
    }

    fn invoke<'a>(
        &'a self,
        action: &'a str,
        args: &'a Args,
    ) -> BoxFuture<'a, Result<(), PluginError>> {
        Box::pin(async move { self.run(parse(action, args)?).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use streamctl_telemetry::testing::capture;
    use tokio::net::TcpListener;

    fn args(v: serde_json::Value) -> Args {
        v.as_object().unwrap().clone()
    }

    /// A WebSocket server that records every text frame it receives.
    async fn ws_mock() -> (u16, Arc<std::sync::Mutex<Vec<String>>>) {
        use futures_util::StreamExt;
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let frames = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = frames.clone();
        tokio::spawn(async move {
            loop {
                let (s, _) = l.accept().await.unwrap();
                let sink = sink.clone();
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
                    if let Some(Ok(tokio_tungstenite::tungstenite::Message::Text(t))) =
                        ws.next().await
                    {
                        sink.lock().unwrap().push(t.to_string());
                    }
                });
            }
        });
        (port, frames)
    }

    /// Wait until the mock has seen `n` frames (it records after the client returns).
    async fn frames_seen(frames: &Arc<std::sync::Mutex<Vec<String>>>, n: usize) -> Vec<String> {
        for _ in 0..200 {
            if frames.lock().unwrap().len() >= n {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        frames.lock().unwrap().clone()
    }

    fn plugin(port: u16) -> Ws604Plugin {
        Ws604Plugin::from_client(
            Ws604Client::new("127.0.0.1")
                .unwrap()
                .with_ports(1, port)
                .with_linger(Duration::ZERO),
        )
    }

    fn stopwatch_args() -> Args {
        args(json!({"enter": ["mode_plus"], "toggle": "play_pause", "delay_ms": 1}))
    }

    #[test]
    fn clock_timeout_stays_a_timeout() {
        assert!(plugin_err(crate::Error::Timeout).is_timeout());
        assert!(!plugin_err(crate::Error::Status(500)).is_timeout());
    }

    #[tokio::test]
    async fn stopwatch_enters_once_then_toggles() {
        let _cap = capture();
        let (port, frames) = ws_mock().await;
        let p = plugin(port);
        p.invoke("stopwatch", &stopwatch_args()).await.unwrap();
        assert_eq!(frames_seen(&frames, 1).await, ["#49725"]);
        p.invoke("stopwatch", &stopwatch_args()).await.unwrap();
        p.invoke("stopwatch", &stopwatch_args()).await.unwrap();
        assert_eq!(
            frames_seen(&frames, 3).await,
            ["#49725", "#39015", "#39015"]
        );
    }

    #[tokio::test]
    async fn clock_mode_resets_the_latch() {
        let _cap = capture();
        let (port, frames) = ws_mock().await;
        let p = plugin(port);
        p.invoke("stopwatch", &stopwatch_args()).await.unwrap();
        p.invoke(
            "clock_mode",
            &args(json!({"buttons": ["mode_minus"], "delay_ms": 1})),
        )
        .await
        .unwrap();
        p.invoke("stopwatch", &stopwatch_args()).await.unwrap();
        assert_eq!(frames_seen(&frames, 3).await, ["#49725", "#765", "#49725"]);
    }

    #[tokio::test]
    async fn failed_enter_leaves_latch_unset() {
        let _cap = capture();
        let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_port = dead.local_addr().unwrap().port();
        drop(dead);
        let p = plugin(dead_port);
        assert!(p.invoke("stopwatch", &stopwatch_args()).await.is_err());
        assert!(!*p.in_stopwatch.lock().await);
    }

    #[tokio::test]
    async fn concurrent_stopwatch_presses_serialise() {
        let _cap = capture();
        let (port, frames) = ws_mock().await;
        let p = plugin(port);
        let a = stopwatch_args();
        let (r1, r2) = tokio::join!(p.invoke("stopwatch", &a), p.invoke("stopwatch", &a));
        r1.unwrap();
        r2.unwrap();
        assert_eq!(frames_seen(&frames, 2).await, ["#49725", "#39015"]);
    }

    #[test]
    fn validate_rejects_bad_actions() {
        let p = plugin(1);
        assert!(p
            .validate("button", &args(json!({"name": "nope"})))
            .is_err());
        assert!(p.validate("bogus", &args(json!({}))).is_err());
        assert!(p
            .validate("button", &args(json!({"name": "m1", "extra": 1})))
            .is_err());
        assert!(p.validate("sync_time", &args(json!({"x": 1}))).is_err());
        assert!(p
            .validate(
                "set_alarm",
                &args(json!({"mode": "daily", "time": "25:00"}))
            )
            .is_err());
        assert!(p
            .validate(
                "set_presets",
                &args(json!({"m2": [100, 0], "m3": [0, 0], "m4": [0, 0]}))
            )
            .is_err());
    }

    #[test]
    fn validate_accepts_good_actions() {
        let p = plugin(1);
        assert!(p
            .validate(
                "stopwatch",
                &args(json!({"enter": [], "toggle": "play_pause"}))
            )
            .is_ok());
        assert!(p.validate("sync_time", &args(json!({}))).is_ok());
        assert!(p
            .validate(
                "set_alarm",
                &args(json!({"mode": "daily", "time": "07:30", "days": ["mon", "fri"]}))
            )
            .is_ok());
        assert!(p
            .validate(
                "set_presets",
                &args(json!({"m2": [10, 0], "m3": [3, 0], "m4": [1, 0]}))
            )
            .is_ok());
    }

    #[test]
    fn factory_rejects_bad_settings() {
        assert!(factory(&json!({"host": "http://clock"})).is_err());
        assert!(factory(&json!({})).is_err());
        assert!(factory(&json!({"host": "clock.example", "port": 1})).is_err());
        assert!(factory(&json!({"host": "clock.example"})).is_ok());
    }
}
