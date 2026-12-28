use serde::{Deserialize, Serialize};

/// What the app does on a key press, whether a page or the app itself has the keyboard. DESIGN.md
/// lists the keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shortcut {
    NewSpace,
    NewTerminal,
    NewPage,
    SplitRight,
    SplitDown,
    NextPane,
    PreviousPane,
    NextTab,
    PreviousTab,
    NextSpace,
    PreviousSpace,
    Close,
    Reload,
    Address,
    /// Shows or hides the panel.
    Panel,
}

/// Keys held down together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keys {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: Key,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// A letter, in upper case, or a digit.
    Char(char),
    PageUp,
    PageDown,
}

impl Shortcut {
    /// Whether holding its keys down does it again and again. Not if it opens or closes something.
    pub fn repeats(self) -> bool {
        match self {
            Self::NextPane
            | Self::PreviousPane
            | Self::NextTab
            | Self::PreviousTab
            | Self::NextSpace
            | Self::PreviousSpace => true,
            Self::NewSpace
            | Self::NewTerminal
            | Self::NewPage
            | Self::SplitRight
            | Self::SplitDown
            | Self::Close
            | Self::Reload
            | Self::Address
            | Self::Panel => false,
        }
    }

    pub fn from_keys(keys: Keys) -> Option<Self> {
        let Keys {
            ctrl: true,
            shift,
            alt: false,
            key,
        } = keys
        else {
            return None;
        };
        Some(match (shift, key) {
            (false, Key::PageDown) => Self::NextTab,
            (false, Key::PageUp) => Self::PreviousTab,
            (true, Key::PageDown) => Self::NextSpace,
            (true, Key::PageUp) => Self::PreviousSpace,
            (true, Key::Char(letter)) => match letter {
                'N' => Self::NewSpace,
                'T' => Self::NewTerminal,
                'B' => Self::NewPage,
                'D' => Self::SplitRight,
                'E' => Self::SplitDown,
                'J' => Self::NextPane,
                'K' => Self::PreviousPane,
                'W' => Self::Close,
                'R' => Self::Reload,
                'L' => Self::Address,
                'G' => Self::Panel,
                _ => return None,
            },
            (false, Key::Char(_)) => return None,
        })
    }
}
