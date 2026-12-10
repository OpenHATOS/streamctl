use chrono::{Datelike, NaiveDateTime, Timelike};

use crate::Error;

/// Percent-encode everything but the URL-unreserved characters.
fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Join pairs into a form body. The stock UI's submit button adds an empty
/// `submit` field, so we do too.
fn form(pairs: &[(&str, String)]) -> String {
    let mut parts: Vec<String> = pairs
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect();
    parts.push("submit=".into());
    parts.join("&")
}

/// Body for `POST /clockSetup`: the local date and time, year modulo 100,
/// Sunday as weekday 0.
pub fn clock_setup(t: NaiveDateTime) -> String {
    form(&[
        ("y", (t.year().rem_euclid(100)).to_string()),
        ("m", t.month().to_string()),
        ("d", t.day().to_string()),
        ("w", t.weekday().num_days_from_sunday().to_string()),
        ("h", t.hour().to_string()),
        ("min", t.minute().to_string()),
        ("s", t.second().to_string()),
    ])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlarmMode {
    Daily = 1,
    Hourly = 2,
    Disabled = 3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alarm {
    pub mode: AlarmMode,
    /// Hour and minute of the daily alarm.
    pub time: (u8, u8),
    /// Monday first, Sunday last.
    pub days: [bool; 7],
}

/// Body for `POST /alarmSetup`. A checked weekday is sent as `1` then `0`
/// under the same name, an unchecked one as just `0`, as the browser does.
pub fn alarm_setup(a: &Alarm) -> Result<String, Error> {
    let (h, m) = a.time;
    if h > 23 || m > 59 {
        return Err(Error::Invalid(format!(
            "alarm time {h:02}:{m:02} is out of range"
        )));
    }
    let mut pairs = vec![
        ("mode", (a.mode as u8).to_string()),
        ("utime", format!("{h:02}:{m:02}")),
        ("umin", m.to_string()),
    ];
    const NAMES: [&str; 7] = [
        "week1", "week2", "week3", "week4", "week5", "week6", "week7",
    ];
    for (name, on) in NAMES.iter().zip(a.days) {
        if on {
            pairs.push((name, "1".into()));
        }
        pairs.push((name, "0".into()));
    }
    Ok(form(&pairs))
}

/// Countdown presets: M2 is seconds and hundredths, M3 minutes and seconds,
/// M4 hours and minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Presets {
    pub m2: (u8, u8),
    pub m3: (u8, u8),
    pub m4: (u8, u8),
}

/// Body for `POST /defaultSetup`.
pub fn default_setup(p: &Presets) -> Result<String, Error> {
    let check = |name: &str, v: u8, max: u8| {
        if v > max {
            Err(Error::Invalid(format!("{name} must be 0-{max}, got {v}")))
        } else {
            Ok(())
        }
    };
    check("M2 seconds", p.m2.0, 99)?;
    check("M2 hundredths", p.m2.1, 99)?;
    check("M3 minutes", p.m3.0, 99)?;
    check("M3 seconds", p.m3.1, 59)?;
    check("M4 hours", p.m4.0, 99)?;
    check("M4 minutes", p.m4.1, 59)?;
    Ok(form(&[
        ("m22", p.m2.0.to_string()),
        ("m21", p.m2.1.to_string()),
        ("m32", p.m3.0.to_string()),
        ("m31", p.m3.1.to_string()),
        ("m42", p.m4.0.to_string()),
        ("m41", p.m4.1.to_string()),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn at(y: i32, m: u32, d: u32, h: u32, mi: u32, s: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(h, mi, s)
            .unwrap()
    }

    #[test]
    fn clock_setup_monday() {
        assert_eq!(
            clock_setup(at(2026, 12, 7, 9, 5, 3)),
            "y=26&m=12&d=7&w=1&h=9&min=5&s=3&submit="
        );
    }

    #[test]
    fn clock_setup_sunday_is_zero() {
        assert!(clock_setup(at(2026, 12, 6, 0, 0, 0)).contains("&w=0&"));
    }

    #[test]
    fn alarm_encodes_checkbox_pairs() {
        let a = Alarm {
            mode: AlarmMode::Daily,
            time: (7, 30),
            days: [true, false, true, false, false, false, false],
        };
        assert_eq!(
            alarm_setup(&a).unwrap(),
            "mode=1&utime=07%3A30&umin=30&week1=1&week1=0&week2=0&week3=1&week3=0&week4=0&week5=0&week6=0&week7=0&submit="
        );
    }

    #[test]
    fn alarm_rejects_out_of_range() {
        let mut a = Alarm {
            mode: AlarmMode::Disabled,
            time: (7, 60),
            days: [false; 7],
        };
        assert!(alarm_setup(&a).is_err());
        a.time = (24, 0);
        assert!(alarm_setup(&a).is_err());
    }

    #[test]
    fn presets_validate_and_encode() {
        let ok = Presets {
            m2: (10, 5),
            m3: (3, 30),
            m4: (1, 15),
        };
        assert_eq!(
            default_setup(&ok).unwrap(),
            "m22=10&m21=5&m32=3&m31=30&m42=1&m41=15&submit="
        );
        assert!(default_setup(&Presets { m2: (100, 0), ..ok }).is_err());
        assert!(default_setup(&Presets { m3: (0, 60), ..ok }).is_err());
        assert!(default_setup(&Presets { m4: (0, 60), ..ok }).is_err());
    }
}
