//! What colours look like: the theme, and what the program made of it.

use std::str;

use serde::{Deserialize, Serialize};

use crate::style::Rgb;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Index(u8),
    Foreground,
    Background,
    Cursor,
}

impl Slot {
    const COUNT: usize = 256 + 3;

    const fn place(self) -> usize {
        match self {
            Self::Index(index) => index as usize,
            Self::Foreground => 256,
            Self::Background => 257,
            Self::Cursor => 258,
        }
    }

    /// How commands name it.
    pub(crate) fn name(self) -> String {
        match self {
            Self::Index(index) => format!("4;{index}"),
            Self::Foreground => "10".to_owned(),
            Self::Background => "11".to_owned(),
            Self::Cursor => "12".to_owned(),
        }
    }
}

/// The colours until a program asks for others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Theme {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    /// The first 16 of the 256. The others are the same everywhere.
    pub ansi: [Rgb; 16],
}

/// The colours of xterm.
impl Default for Theme {
    fn default() -> Self {
        let (dark, light) = ([0; 3], [255; 3]);
        Self {
            foreground: light,
            background: dark,
            cursor: light,
            ansi: [
                dark,
                [205, 0, 0],
                [0, 205, 0],
                [205, 205, 0],
                [0, 0, 238],
                [205, 0, 205],
                [0, 205, 205],
                [229, 229, 229],
                [127, 127, 127],
                [255, 0, 0],
                [0, 255, 0],
                [255, 255, 0],
                [92, 92, 255],
                [255, 0, 255],
                [0, 255, 255],
                light,
            ],
        }
    }
}

impl Theme {
    pub fn colour(&self, slot: Slot) -> Rgb {
        match slot {
            Slot::Foreground => self.foreground,
            Slot::Background => self.background,
            Slot::Cursor => self.cursor,
            Slot::Index(index @ 0..16) => self.ansi[usize::from(index)],
            // A cube of 6 steps for each of red, green and blue.
            Slot::Index(index @ 16..232) => {
                let step = |digit| if digit == 0 { 0 } else { 55 + 40 * digit };
                let index = index - 16;
                [step(index / 36), step(index / 6 % 6), step(index % 6)]
            }
            Slot::Index(index @ 232..) => [8 + 10 * (index - 232); 3],
        }
    }
}
#[derive(Serialize, Deserialize)]
pub(crate) struct Colours {
    pub(crate) theme: Theme,
    /// Those that the program gave.
    set: Box<[Option<Rgb>]>,
    /// Since the last time somebody asked.
    pub(crate) changed: bool,
}

impl Colours {
    pub(crate) fn new(theme: Theme) -> Self {
        Self {
            theme,
            set: vec![None; Slot::COUNT].into(),
            changed: false,
        }
    }

    pub(crate) fn get(&self, slot: Slot) -> Rgb {
        self.set[slot.place()].unwrap_or_else(|| self.theme.colour(slot))
    }

    pub(crate) fn set(&mut self, slot: Slot, colour: Option<Rgb>) {
        let place = &mut self.set[slot.place()];
        self.changed |= *place != colour;
        *place = colour;
    }
}

/// `rgb:r/g/b` or `#rgb`, with 1 to 4 hexadecimal digits for each.
pub(crate) fn parse(text: &[u8]) -> Option<Rgb> {
    let text = str::from_utf8(text).ok()?;
    let number = |digits: &str| {
        let good = matches!(digits.len(), 1..=4) && digits.bytes().all(|c| c.is_ascii_hexdigit());
        good.then(|| u32::from_str_radix(digits, 16).ok()).flatten()
    };
    if let Some(parts) = text.strip_prefix("rgb:") {
        let mut parts = parts.split('/').map(|digits| {
            // The highest number is full, however many digits it has.
            Some((255 * number(digits)? / (16_u32.pow(digits.len() as u32) - 1)) as u8)
        });
        let colour = [parts.next()??, parts.next()??, parts.next()??];
        return parts.next().is_none().then_some(colour);
    }
    let digits = text.strip_prefix('#')?;
    let len = digits.len() / 3;
    // The first digits count, and one digit is the high half.
    let part = |at: usize| {
        Some((number(digits.get(at * len..(at + 1) * len)?)? << 4 >> (4 * (len - 1))) as u8)
    };
    (digits.len() == 3 * len && len > 0).then(|| Some([part(0)?, part(1)?, part(2)?]))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_can_have_any_number_of_digits() {
        for text in ["#f08", "#f0008f", "#f00000008fff"] {
            let [r, g, b] = parse(text.as_bytes()).unwrap();
            assert_eq!((r, g, b & 0xf0), (0xf0, 0, 0x80), "{text}");
        }
        assert_eq!(parse(b"rgb:f/00/8080"), Some([255, 0, 128]));
        for bad in [
            "",
            "#",
            "#ff",
            "#fffff",
            "rgb:",
            "rgb:1/2",
            "rgb:1/2/3/4",
            "rgb:+1/2/3",
            "#é1",
        ] {
            assert_eq!(parse(bad.as_bytes()), None, "{bad}");
        }
    }
}
