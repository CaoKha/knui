//! A terminal as a person uses it: what the keys and the mouse do to it, and when to show what changed.

use std::time::{Duration, Instant};

use knui_terminal::{Modes, Report, Terminal};
use serde::{Deserialize, Serialize};

use crate::keys::{self, Button, Key, Mods, Mouse};
use crate::screen::{Colour, Frame, Palette, Place, Screen, Size};
use crate::selection::Reach;

/// The least time between two frames while a program keeps writing.
const FRAME: Duration = Duration::from_millis(8);
/// How many lines a step of the wheel scrolls.
const WHEEL: u16 = 3;

/// What a person does to a terminal.
#[derive(Debug, Serialize, Deserialize)]
pub enum Input {
    Key(Key, Mods),
    Paste(String),
    Resize(Size),
    Focus(bool),
    Press {
        at: Place,
        /// On which side of the character it is.
        right_half: bool,
        button: Button,
        reach: Reach,
        mods: Mods,
    },
    Drag {
        at: Place,
        right_half: bool,
        button: Button,
        mods: Mods,
    },
    Release {
        at: Place,
        button: Button,
        mods: Mods,
    },
    /// Steps of the wheel, up for positive ones.
    Wheel {
        at: Place,
        steps: i32,
        mods: Mods,
    },
    /// Puts the selected text in [`News::copied`].
    Copy,
}

/// What happened since the app looked last.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct News {
    pub frame: Option<Frame>,
    /// What the mouse selected.
    pub selected: Option<String>,
    /// Text for the clipboard, from the program or from [`Input::Copy`].
    pub copied: Option<String>,
    /// The middle button was pressed, and the program doesn't use the mouse.
    pub paste: bool,
    /// Why nothing more will come.
    pub ended: Option<String>,
}

pub(crate) struct Console {
    screen: Screen,
    /// Whether the pressed button selects text, and isn't for the program.
    selecting: bool,
    /// What the app has to hear, without a frame.
    news: Option<News>,
    /// When the last frame was.
    shown: Instant,
    /// When to show what changed since then.
    due: Option<Instant>,
}

impl News {
    /// Takes in what is newer.
    pub(crate) fn add(&mut self, newer: Self) {
        match (&mut self.frame, newer.frame) {
            (Some(frame), Some(newer)) => frame.add(newer),
            (frame, newer @ Some(_)) => *frame = newer,
            (_, None) => {}
        }
        self.selected = newer.selected.or(self.selected.take());
        self.copied = newer.copied.or(self.copied.take());
        self.paste |= newer.paste;
        self.ended = newer.ended.or(self.ended.take());
    }
}

impl Console {
    pub(crate) fn new(size: Size, palette: Palette) -> Self {
        Self::with(Screen::new(size, palette))
    }

    /// Goes on with what [`Console::save`] gave.
    pub(crate) fn restore((terminal, highlight): (Terminal, Colour)) -> Self {
        Self::with(Screen::restore(terminal, highlight))
    }

    pub(crate) fn save(&self) -> (&Terminal, Colour) {
        self.screen.save()
    }

    pub(crate) fn size(&self) -> Size {
        self.screen.size()
    }

    pub(crate) fn palette(&self) -> Palette {
        self.screen.palette()
    }

    fn with(screen: Screen) -> Self {
        Self {
            screen,
            selecting: false,
            news: None,
            shown: Instant::now(),
            due: None,
        }
    }

    /// Follows what the program wrote. Stops where [`Console::news`] should be asked before the rest.
    #[must_use = "these bytes haven't been read yet"]
    pub(crate) fn write<'a>(&mut self, bytes: &'a [u8]) -> &'a [u8] {
        let rest = self.screen.write(bytes);
        self.due = Some(self.shown + FRAME);
        if let Some(text) = self.screen.take_copied() {
            self.tell().copied = Some(text);
        }
        rest
    }

    /// What the program has to get for its questions.
    pub(crate) fn answers(&mut self) -> Vec<u8> {
        self.screen.answers()
    }

    /// The screen and so many lines above it.
    pub(crate) fn text(&self, above: usize) -> String {
        self.screen.text(above)
    }

    /// What the program gets for a paste. Who looks at it doesn't notice.
    pub(crate) fn paste(&self, text: &str) -> Vec<u8> {
        keys::paste(text, self.screen.modes())
    }

    /// The same for Enter.
    pub(crate) fn enter(&self) -> Vec<u8> {
        let (modes, exact) = (self.screen.modes(), self.screen.exact_keys());
        keys::key(&Key::Enter, Mods::default(), modes, exact)
    }

    /// Whether the program can tell a paste from what is typed.
    pub(crate) fn knows_pastes(&self) -> bool {
        self.screen.modes().bracketed_paste
    }

    pub(crate) fn take_title(&mut self) -> Option<String> {
        self.screen.take_title()
    }

    pub(crate) fn take_report(&mut self) -> Option<Report> {
        self.screen.take_report()
    }

    /// Nothing more will come from the program.
    pub(crate) fn end(&mut self, why: String) {
        self.screen.release();
        self.due = Some(self.shown);
        self.tell().ended = Some(why);
    }

    pub(crate) fn paint(&mut self, palette: Palette) {
        self.screen.paint(palette);
        self.due = Some(self.shown);
    }

    /// Somebody else looks at it from now on, who has seen nothing.
    pub(crate) fn show_all(&mut self) {
        self.screen.show_all();
        self.due = Some(self.shown);
        self.selecting = false;
        self.news = None;
    }

    /// When something changed: once it is due, and the program doesn't hold it back.
    pub(crate) fn next_frame(&self) -> Option<Instant> {
        let due = self.due?;
        Some(self.screen.held_until().map_or(due, |held| due.max(held)))
    }

    /// What the app has to hear now. It has a frame if one is due.
    pub(crate) fn news(&mut self) -> Option<News> {
        let now = Instant::now();
        let mut news = self.news.take();
        if self.next_frame().is_some_and(|next| next <= now) {
            news.get_or_insert_default().frame = Some(self.screen.frame());
            (self.shown, self.due) = (now, None);
        }
        news
    }

    fn tell(&mut self) -> &mut News {
        self.news.get_or_insert_default()
    }

    /// Returns what the program gets for it. A new size can also give it an answer.
    pub(crate) fn handle(&mut self, input: Input) -> Vec<u8> {
        // The program's answer to it often comes sooner, and then shows at once.
        self.due = self.due.or(Some(Instant::now() + FRAME));
        let modes = self.screen.modes();
        match input {
            Input::Key(key, mods) => {
                self.screen.unselect();
                self.screen.scroll_to_end();
                return keys::key(&key, mods, modes, self.screen.exact_keys());
            }
            Input::Paste(text) => {
                self.screen.scroll_to_end();
                return self.paste(&text);
            }
            Input::Resize(size) => self.screen.resize(size),
            Input::Focus(focused) => return self.screen.focus(focused).to_vec(),
            Input::Press {
                at,
                right_half,
                button,
                reach,
                mods,
            } => {
                self.selecting = false;
                if let Some(report) = report(Mouse::Press(button), at, mods, modes) {
                    return report;
                }
                match button {
                    Button::Left => {
                        self.selecting = true;
                        self.screen.select(at, right_half, reach);
                    }
                    Button::Middle => self.tell().paste = true,
                    Button::Right => {}
                }
            }
            Input::Drag { at, right_half, .. } if self.selecting => {
                self.screen.select_to(at, right_half);
            }
            Input::Drag {
                at, button, mods, ..
            } => return report(Mouse::Drag(button), at, mods, modes).unwrap_or_default(),
            Input::Release { .. } if self.selecting => {
                if let Some(text) = self.screen.selected_text() {
                    self.tell().selected = Some(text);
                }
            }
            Input::Release { at, button, mods } => {
                return report(Mouse::Release(button), at, mods, modes).unwrap_or_default();
            }
            Input::Wheel { at, steps, mods } => return self.wheel(at, steps, mods, modes),
            Input::Copy => {
                if let Some(text) = self.screen.selected_text() {
                    self.tell().copied = Some(text);
                }
            }
        }
        Vec::new()
    }

    /// Scrolls the program if it wants that, or else what is above the screen.
    fn wheel(&mut self, at: Place, steps: i32, mods: Mods, modes: Modes) -> Vec<u8> {
        let count = steps.unsigned_abs() as usize;
        let mouse = if steps > 0 {
            Mouse::WheelUp
        } else {
            Mouse::WheelDown
        };
        if let Some(report) = report(mouse, at, mods, modes) {
            return report.repeat(count);
        }
        if modes.alternate_screen && modes.alternate_scroll {
            let key = if steps > 0 { Key::Up } else { Key::Down };
            let lines = count * usize::from(WHEEL);
            let key = keys::key(&key, Mods::default(), modes, self.screen.exact_keys());
            return key.repeat(lines);
        }
        self.screen.scroll(steps * i32::from(WHEEL));
        Vec::new()
    }
}

/// What the program gets for the mouse. With Shift the mouse always selects and scrolls here.
fn report(mouse: Mouse, at: Place, mods: Mods, modes: Modes) -> Option<Vec<u8>> {
    if mods.shift {
        return None;
    }
    keys::mouse(mouse, at.column, at.row, mods, modes)
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;
    use crate::Theme;

    fn console() -> Console {
        let palette = Palette {
            theme: Theme::default(),
            selection: Colour([100; 3]),
        };
        Console::new(Size::new(10, 1), palette)
    }

    fn write(console: &mut Console, text: &str) {
        assert_eq!(console.write(text.as_bytes()), b"");
    }

    fn first_row(news: News) -> Option<String> {
        Some(news.frame?.rows[&0].text.trim_end().to_owned())
    }

    /// The first row of the next frame, unless there is none in that time.
    fn next(console: &mut Console, time: u64) -> Option<String> {
        let end = Instant::now() + Duration::from_millis(time);
        while Instant::now() < end {
            if let Some(news) = console.news() {
                return first_row(news);
            }
            thread::sleep(Duration::from_millis(1));
        }
        None
    }

    #[test]
    fn a_frame_waits_for_the_end_of_an_update_but_not_for_long() {
        let mut console = console();
        write(&mut console, "one");
        assert_eq!(next(&mut console, 5000).as_deref(), Some("one"));
        write(&mut console, "\x1b[?2026h\r\x1b[K");
        let during = next(&mut console, 50);
        assert_eq!(during, None, "it is in the middle of an update");
        let rest = console.write(b"two\x1b[?2026l\x1b[?2026h\r\x1b[K");
        assert_eq!(next(&mut console, 100).as_deref(), Some("two"));
        assert_eq!(console.write(rest), b"");
        write(&mut console, "three");
        assert_eq!(next(&mut console, 50), None);
        let late = next(&mut console, 5000);
        assert_eq!(late.as_deref(), Some("three"), "it never ends");
        assert_eq!(next(&mut console, 50), None, "nothing changed");
    }

    #[test]
    fn the_last_frame_comes_with_the_end() {
        let mut console = console();
        write(&mut console, "\x1b[?2026hlast");
        console.end("ended".to_owned());
        let news = console.news().unwrap();
        assert_eq!(news.ended.as_deref(), Some("ended"));
        assert_eq!(first_row(news).as_deref(), Some("last"));
    }
}
