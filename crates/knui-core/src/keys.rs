//! What a terminal program receives for keys, pastes and the mouse. It depends on the modes that the
//! program has turned on.

use knui_terminal::{Modes, Mouse as Wanted, MouseForm};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Key {
    /// What the key types, without Ctrl and Alt.
    Text(String),
    Enter,
    Tab,
    Backspace,
    Escape,
    Up,
    Down,
    Right,
    Left,
    Home,
    End,
    Insert,
    Delete,
    PageUp,
    PageDown,
    /// F1 to F12.
    Function(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Button {
    Left,
    Middle,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mouse {
    Press(Button),
    Release(Button),
    Drag(Button),
    WheelUp,
    WheelDown,
}

impl Mods {
    fn any(self) -> bool {
        self != Self::default()
    }

    /// As xterm and the kitty protocol number them.
    fn number(self) -> u8 {
        1 + u8::from(self.shift) + 2 * u8::from(self.alt) + 4 * u8::from(self.ctrl)
    }
}

/// How keys that move or edit are sent.
enum Sequence {
    /// `CSI letter`, or `SS3 letter` in application mode, or `CSI 1;mods letter`.
    Letter { letter: char, application: bool },
    /// `CSI number ~` or `CSI number;mods ~`.
    Number(u8),
}

/// `exact` is for programs that want to tell all combinations apart.
pub(crate) fn key(key: &Key, mods: Mods, modes: Modes, exact: bool) -> Vec<u8> {
    let cursor = |letter| Sequence::Letter {
        letter,
        application: modes.application_cursor,
    };
    let sequence = match key {
        Key::Text(text) => return self::text(text, mods, exact),
        Key::Enter => return edit(b'\r', b'\r', mods, exact),
        Key::Tab
            if mods
                == (Mods {
                    shift: true,
                    ..Mods::default()
                }) =>
        {
            return b"\x1b[Z".to_vec();
        }
        Key::Tab => return edit(b'\t', b'\t', mods, exact),
        Key::Backspace => return edit(0x7f, 0x08, mods, exact),
        Key::Escape if exact => return unicode(27, mods),
        Key::Escape => return edit(0x1b, 0x1b, mods, false),
        Key::Up => cursor('A'),
        Key::Down => cursor('B'),
        Key::Right => cursor('C'),
        Key::Left => cursor('D'),
        Key::Home => cursor('H'),
        Key::End => cursor('F'),
        Key::Insert => Sequence::Number(2),
        Key::Delete => Sequence::Number(3),
        Key::PageUp => Sequence::Number(5),
        Key::PageDown => Sequence::Number(6),
        // The form of the others would be a cursor position report.
        Key::Function(3) if exact => Sequence::Number(13),
        Key::Function(number) => match number {
            1..=4 => Sequence::Letter {
                letter: char::from(b'P' + number - 1),
                application: true,
            },
            5 => Sequence::Number(15),
            6..=10 => Sequence::Number(number + 11),
            11 | 12 => Sequence::Number(number + 12),
            _ => return Vec::new(),
        },
    };
    let mods = mods.any().then(|| mods.number());
    match (sequence, mods) {
        (Sequence::Letter { letter, .. }, Some(mods)) => format!("\x1b[1;{mods}{letter}"),
        (
            Sequence::Letter {
                letter,
                application: true,
            },
            None,
        ) => format!("\x1bO{letter}"),
        (
            Sequence::Letter {
                letter,
                application: false,
            },
            None,
        ) => format!("\x1b[{letter}"),
        (Sequence::Number(number), Some(mods)) => format!("\x1b[{number};{mods}~"),
        (Sequence::Number(number), None) => format!("\x1b[{number}~"),
    }
    .into_bytes()
}

/// Enter, Tab, Backspace and Escape: `plain`, or `with_ctrl`, after an escape for Alt. Programs that
/// ask for exact keys can tell each combination apart.
fn edit(plain: u8, with_ctrl: u8, mods: Mods, exact: bool) -> Vec<u8> {
    if exact && mods.any() {
        return unicode(u32::from(plain), mods);
    }
    let byte = if mods.ctrl { with_ctrl } else { plain };
    if mods.alt {
        vec![0x1b, byte]
    } else {
        vec![byte]
    }
}

fn text(text: &str, mods: Mods, exact: bool) -> Vec<u8> {
    let mut characters = text.chars();
    let (Some(character), None) = (characters.next(), characters.next()) else {
        return text.into();
    };
    if exact && (mods.ctrl || mods.alt) {
        return unicode(u32::from(character.to_ascii_lowercase()), mods);
    }
    let mut bytes = Vec::new();
    if mods.alt {
        bytes.push(0x1b);
    }
    match control(character).filter(|_| mods.ctrl) {
        Some(control) => bytes.push(control),
        None => bytes.extend(text.as_bytes()),
    }
    bytes
}

/// What Ctrl makes of a character.
fn control(character: char) -> Option<u8> {
    match character {
        ' ' | '2' => Some(0),
        'a'..='z' | 'A'..='Z' | '@' | '[' | '\\' | ']' | '^' | '_' => Some(character as u8 & 0x1f),
        '3'..='7' => Some(character as u8 - b'3' + 0x1b),
        '8' | '?' => Some(0x7f),
        '/' | '-' => Some(0x1f),
        _ => None,
    }
}

/// The kitty protocol's form.
fn unicode(code: u32, mods: Mods) -> Vec<u8> {
    match mods.any() {
        true => format!("\x1b[{code};{}u", mods.number()),
        false => format!("\x1b[{code}u"),
    }
    .into_bytes()
}

pub(crate) fn paste(text: &str, modes: Modes) -> Vec<u8> {
    // Control characters could end the paste, or press Ctrl+C, and then type a command.
    let text: String = text
        .replace("\r\n", "\r")
        .replace('\n', "\r")
        .chars()
        .filter(|character| matches!(character, '\t' | '\r') || !character.is_control())
        .collect();
    if !modes.bracketed_paste {
        return text.into_bytes();
    }
    format!("\x1b[200~{text}\x1b[201~").into_bytes()
}

/// None when the program doesn't want to know. `column` and `row` start at 0.
pub(crate) fn mouse(
    mouse: Mouse,
    column: u16,
    row: u16,
    mods: Mods,
    modes: Modes,
) -> Option<Vec<u8>> {
    if modes.mouse? == Wanted::Clicks && matches!(mouse, Mouse::Drag(_)) {
        return None;
    }
    let button = |button| match button {
        Button::Left => 0,
        Button::Middle => 1,
        Button::Right => 2,
    };
    let sgr = modes.mouse_form == MouseForm::Sgr;
    let code = match mouse {
        Mouse::Press(pressed) => button(pressed),
        Mouse::Release(released) if sgr => button(released),
        Mouse::Release(_) => 3,
        Mouse::Drag(pressed) => button(pressed) + 32,
        Mouse::WheelUp => 64,
        Mouse::WheelDown => 65,
    };
    let code = code + 4 * u8::from(mods.shift) + 8 * u8::from(mods.alt) + 16 * u8::from(mods.ctrl);
    let (column, row) = (column.saturating_add(1), row.saturating_add(1));
    if sgr {
        let end = if let Mouse::Release(_) = mouse {
            'm'
        } else {
            'M'
        };
        return Some(format!("\x1b[<{code};{column};{row}{end}").into_bytes());
    }
    // The old form has one byte for each, and no way to name a cell further away.
    let place = |cell: u16| u8::try_from(cell + 32).ok();
    Some(vec![
        0x1b,
        b'[',
        b'M',
        code + 32,
        place(column)?,
        place(row)?,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Mods = Mods {
        shift: false,
        alt: false,
        ctrl: false,
    };
    const SHIFT: Mods = Mods {
        shift: true,
        ..PLAIN
    };
    const CTRL: Mods = Mods {
        ctrl: true,
        ..PLAIN
    };
    const ALT: Mods = Mods { alt: true, ..PLAIN };

    #[test]
    fn keys_are_sent_as_the_program_asked() {
        // Whether the program turned on application mode, and exact keys.
        let (none, application, exact) = ((false, false), (true, false), (false, true));
        let typed = |text: &str| Key::Text(text.into());
        for (pressed, mods, mode, bytes) in [
            (typed("é"), PLAIN, none, "é"),
            (typed("c"), CTRL, none, "\x03"),
            (typed("c"), CTRL, exact, "\x1b[99;5u"),
            (typed("b"), ALT, none, "\x1bb"),
            (typed(" "), CTRL, none, "\0"),
            (typed("4"), CTRL, none, "\x1c"),
            (Key::Enter, SHIFT, none, "\r"),
            (Key::Enter, SHIFT, exact, "\x1b[13;2u"),
            (Key::Enter, PLAIN, exact, "\r"),
            (Key::Tab, SHIFT, exact, "\x1b[Z"),
            (Key::Backspace, PLAIN, none, "\x7f"),
            (Key::Backspace, CTRL, none, "\x08"),
            (Key::Escape, PLAIN, none, "\x1b"),
            (Key::Escape, PLAIN, exact, "\x1b[27u"),
            (Key::Up, PLAIN, none, "\x1b[A"),
            (Key::Up, PLAIN, application, "\x1bOA"),
            (Key::Left, CTRL, application, "\x1b[1;5D"),
            (Key::Delete, PLAIN, none, "\x1b[3~"),
            (Key::Function(1), PLAIN, none, "\x1bOP"),
            (Key::Function(3), SHIFT, none, "\x1b[1;2R"),
            (Key::Function(3), SHIFT, exact, "\x1b[13;2~"),
            (Key::Function(5), SHIFT, none, "\x1b[15;2~"),
            (Key::Function(10), PLAIN, none, "\x1b[21~"),
            (Key::Function(12), PLAIN, none, "\x1b[24~"),
        ] {
            let mut modes = Modes::default();
            modes.application_cursor = mode.0;
            let sent = String::from_utf8(key(&pressed, mods, modes, mode.1)).unwrap();
            assert_eq!(sent, bytes, "{pressed:?} {mods:?} {mode:?}");
        }
    }

    #[test]
    fn a_paste_can_not_end_itself() {
        let mut modes = Modes::default();
        assert_eq!(paste("a\nb", modes), b"a\rb");
        modes.bracketed_paste = true;
        let sent = paste("a\nb\x1b[201~\x03\trm\r\n", modes);
        assert_eq!(
            String::from_utf8(sent).unwrap(),
            "\x1b[200~a\rb[201~\trm\r\x1b[201~"
        );
    }

    #[test]
    fn the_mouse_is_only_reported_to_programs_that_ask() {
        let modes = |mouse, mouse_form| {
            let mut modes = Modes::default();
            (modes.mouse, modes.mouse_form) = (mouse, mouse_form);
            modes
        };
        let none = modes(None, MouseForm::Sgr);
        let sgr = modes(Some(Wanted::Clicks), MouseForm::Sgr);
        let bytes = modes(Some(Wanted::Clicks), MouseForm::Bytes);
        let sent = |event, modes| {
            mouse(event, 4, 300, CTRL, modes).map(|sent| String::from_utf8(sent).unwrap())
        };
        assert_eq!(sent(Mouse::Press(Button::Left), none), None);
        assert_eq!(
            sent(Mouse::Press(Button::Right), sgr).unwrap(),
            "\x1b[<18;5;301M"
        );
        assert_eq!(
            sent(Mouse::Release(Button::Left), sgr).unwrap(),
            "\x1b[<16;5;301m"
        );
        assert_eq!(sent(Mouse::Drag(Button::Left), sgr), None);
        assert_eq!(sent(Mouse::WheelUp, sgr).unwrap(), "\x1b[<80;5;301M");
        assert_eq!(
            sent(Mouse::WheelUp, bytes),
            None,
            "too far for the old form"
        );
    }
}
