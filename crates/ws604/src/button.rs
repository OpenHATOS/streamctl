use std::str::FromStr;

use crate::Error;

/// A button on the stock remote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Mute,
    OnOff,
    D0,
    D1,
    D2,
    D3,
    D4,
    D5,
    D6,
    D7,
    D8,
    D9,
    Back,
    Colon,
    M1,
    M2,
    M3,
    M4,
    ModeMinus,
    Fmt12_24,
    NumMinus,
    ModePlus,
    PlayPause,
    NumPlus,
}

const TABLE: [(Button, &str, u16); 24] = [
    (Button::Mute, "mute", 57885),
    (Button::OnOff, "on_off", 41565),
    (Button::D1, "1", 12495),
    (Button::D2, "2", 6375),
    (Button::D3, "3", 31365),
    (Button::D4, "4", 4335),
    (Button::D5, "5", 14535),
    (Button::D6, "6", 23205),
    (Button::D7, "7", 17085),
    (Button::D8, "8", 19125),
    (Button::D9, "9", 21165),
    (Button::Back, "back", 25245),
    (Button::D0, "0", 26775),
    (Button::Colon, "colon", 45135),
    (Button::M1, "m1", 57375),
    (Button::M2, "m2", 45645),
    (Button::M3, "m3", 22695),
    (Button::M4, "m4", 59415),
    (Button::ModeMinus, "mode_minus", 765),
    (Button::Fmt12_24, "fmt_12_24", 8925),
    (Button::NumMinus, "num_minus", 36975),
    (Button::ModePlus, "mode_plus", 49725),
    (Button::PlayPause, "play_pause", 39015),
    (Button::NumPlus, "num_plus", 43095),
];

impl Button {
    /// The code the clock expects.
    pub fn code(self) -> u16 {
        TABLE
            .iter()
            .find(|(b, ..)| *b == self)
            .expect("every button is in the table")
            .2
    }

    /// The text frame the clock expects: `#` and the decimal code.
    pub fn frame(self) -> String {
        format!("#{}", self.code())
    }
}

impl FromStr for Button {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Error> {
        TABLE
            .iter()
            .find(|(_, name, _)| *name == s)
            .map(|(b, ..)| *b)
            .ok_or_else(|| Error::UnknownButton(s.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_match_the_spec() {
        let expected = [
            ("mute", 57885),
            ("on_off", 41565),
            ("1", 12495),
            ("2", 6375),
            ("3", 31365),
            ("4", 4335),
            ("5", 14535),
            ("6", 23205),
            ("7", 17085),
            ("8", 19125),
            ("9", 21165),
            ("back", 25245),
            ("0", 26775),
            ("colon", 45135),
            ("m1", 57375),
            ("m2", 45645),
            ("m3", 22695),
            ("m4", 59415),
            ("mode_minus", 765),
            ("fmt_12_24", 8925),
            ("num_minus", 36975),
            ("mode_plus", 49725),
            ("play_pause", 39015),
            ("num_plus", 43095),
        ];
        assert_eq!(expected.len(), 24);
        for (name, code) in expected {
            assert_eq!(name.parse::<Button>().unwrap().code(), code, "{name}");
        }
    }

    #[test]
    fn frame_is_hash_and_decimal_code() {
        assert_eq!(Button::PlayPause.frame(), "#39015");
    }

    #[test]
    fn unknown_name_errors() {
        assert!(matches!(
            "nope".parse::<Button>(),
            Err(Error::UnknownButton(_))
        ));
    }
}
