//! What a program turned on and off.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

/// What a program gets of the mouse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mouse {
    Clicks,
    /// Also moves with a button down.
    Drags,
    Moves,
}

/// How places are written for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MouseForm {
    #[default]
    Bytes,
    Utf8,
    Sgr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Modes {
    pub cursor: bool,
    pub alternate_screen: bool,
    pub application_cursor: bool,
    pub application_keypad: bool,
    pub bracketed_paste: bool,
    pub focus: bool,
    pub mouse: Option<Mouse>,
    pub mouse_form: MouseForm,
    /// On the alternate screen the wheel sends arrow keys.
    pub alternate_scroll: bool,
    /// The program wants a message for each new size.
    pub sizes: bool,
    /// The program is in the middle of drawing, and what the screen has now isn't meant to be seen.
    pub updating: bool,
    pub(crate) insert: bool,
    pub(crate) new_line: bool,
    pub(crate) origin: bool,
    pub(crate) wrap: bool,
}

impl Default for Modes {
    fn default() -> Self {
        Self {
            cursor: true,
            alternate_screen: false,
            application_cursor: false,
            application_keypad: false,
            bracketed_paste: false,
            focus: false,
            mouse: None,
            mouse_form: MouseForm::default(),
            alternate_scroll: true,
            sizes: false,
            updating: false,
            insert: false,
            new_line: false,
            origin: false,
            wrap: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Shape {
    #[default]
    Block,
    Underline,
    Beam,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Caret {
    pub shape: Shape,
    pub blinking: bool,
}

/// The flags of the kitty keyboard protocol that programs put on top of each other. The last one counts.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Keyboard(VecDeque<u8>);

impl Keyboard {
    /// The flags that are kept, for programs must know what they get: only exact keys.
    const KNOWN: u8 = 1;
    /// A program that never takes them back only loses the oldest.
    const MOST: usize = 256;

    pub(crate) fn flags(&self) -> u8 {
        self.0.back().copied().unwrap_or_default()
    }

    pub(crate) fn push(&mut self, flags: u8) {
        if self.0.len() == Self::MOST {
            self.0.pop_front();
        }
        self.0.push_back(flags & Self::KNOWN);
    }

    pub(crate) fn pop(&mut self, count: usize) {
        self.0.truncate(self.0.len().saturating_sub(count));
    }

    /// `how` is 1 to replace the flags, 2 to add these, and 3 to take these away.
    pub(crate) fn change(&mut self, flags: u8, how: u16) {
        let old = self.flags();
        let new = match how {
            2 => old | flags,
            3 => old & !flags,
            _ => flags,
        } & Self::KNOWN;
        match self.0.back_mut() {
            Some(last) => *last = new,
            None => self.0.push_back(new),
        }
    }
}
