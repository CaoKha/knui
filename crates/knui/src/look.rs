//! The colours and letters of the window: Catppuccin Macchiato, by the names that Herdr gives them.

use std::sync::LazyLock;

use rune::Color;
use rune::tok::{Family, TextStyle};

/// Names of spaces, agents and panes.
pub(crate) const NAME: TextStyle = TextStyle::new(14.0, 500.0);
/// The same, when it matters less.
pub(crate) const PLAIN: TextStyle = TextStyle::new(14.0, 400.0);
/// What a page says or saves.
pub(crate) const SAID: TextStyle = TextStyle::new(13.0, 500.0);
/// Everything beside them.
pub(crate) const SMALL: TextStyle = TextStyle::new(12.0, 400.0);
/// Headings, and names on a tab.
pub(crate) const HEADING: TextStyle = TextStyle::new(12.0, 500.0);
/// The mark of an agent that waits, and the letter of a space.
pub(crate) const BADGE: TextStyle = TextStyle::new(11.0, 700.0);
pub(crate) const LETTER: TextStyle = TextStyle::new(8.5, 700.0);
/// The fonts for terminals. The last one is the system's own.
pub(crate) const MONO: &str = "\"JetBrainsMonoNL Nerd Font\", ui-monospace";
pub(crate) const TERMINAL: TextStyle = TextStyle::new(12.0, 500.0).family(Family::Mono);

/// The colours of the window and of what is in it.
pub(crate) struct Look {
    /// Behind everything.
    pub(crate) chrome: Color,
    /// A pane, and a hovered line of the sidebar.
    pub(crate) surface: Color,
    /// A chosen line.
    pub(crate) raised: Color,
    pub(crate) border: Color,
    pub(crate) text: Color,
    pub(crate) muted: Color,
    pub(crate) dim: Color,
    pub(crate) accent: Color,
    /// What the mouse selects in a terminal.
    pub(crate) selection: Color,
    pub(crate) cursor: Color,
    pub(crate) blocked: Color,
    pub(crate) error: Color,
    pub(crate) done: Color,
    pub(crate) merged: Color,
    pub(crate) claude: Color,
    /// Black, red, green, yellow, blue, magenta, cyan and white, then the bright ones.
    pub(crate) ansi: [Color; 16],
}

pub(crate) static MACCHIATO: LazyLock<Look> = LazyLock::new(|| Look {
    chrome: Color::srgb(0x1e2030),
    surface: Color::srgb(0x24273a),
    raised: Color::srgb(0x363a4f),
    border: Color::srgb(0x363a4f),
    text: Color::srgb(0xcad3f5),
    muted: Color::srgb(0xa5adcb),
    dim: Color::srgb(0x8087a2),
    accent: Color::srgb(0x8aadf4),
    selection: Color::srgb(0x3a3e53),
    cursor: Color::srgb(0xf4dbd6),
    blocked: Color::srgb(0xeed49f),
    error: Color::srgb(0xed8796),
    done: Color::srgb(0xa6da95),
    merged: Color::srgb(0xc6a0f6),
    claude: Color::srgb(0xd97757),
    ansi: [
        0x494d64, 0xed8796, 0xa6da95, 0xeed49f, 0x8aadf4, 0xf5bde6, 0x8bd5ca, 0xa5adcb, 0x5b6078,
        0xec7486, 0x8ccf7f, 0xe1c682, 0x78a1f6, 0xf2a9dd, 0x63cbc0, 0xb8c0e0,
    ]
    .map(Color::srgb),
});

impl Look {
    /// What lights up under the pointer.
    pub(crate) fn hovered(&self) -> Color {
        self.text.alpha(0.07)
    }

    /// What is on, such as the shown tab.
    pub(crate) fn on(&self) -> Color {
        self.text.alpha(0.12)
    }

    /// The colour of a space, always the same for a name.
    pub(crate) fn of_name(&self, name: &str) -> Color {
        const COLOURS: [u32; 18] = [
            0x9ca3af, 0xf87171, 0xfb923c, 0xfbbf24, 0xfacc15, 0xa3e635, 0x4ade80, 0x34d399,
            0x2dd4bf, 0x22d3ee, 0x38bdf8, 0x60a5fa, 0x818cf8, 0xa78bfa, 0xc084fc, 0xe879f9,
            0xf472b6, 0xfb7185,
        ];
        let letters = name.trim().chars().flat_map(char::to_lowercase);
        let at = letters.fold(0, |at, letter| (at * 31 + letter as usize) % COLOURS.len());
        Color::srgb(COLOURS[at])
    }

    /// The colour of a part of code, by the name that Zed gives such parts. None for what is as other text.
    pub(crate) fn of_code(&self, name: &str) -> Option<Color> {
        let kind = name.split_once('.').map_or(name, |(kind, _)| kind);
        Some(Color::srgb(match (name, kind) {
            ("string.escape" | "string.regex" | "string.special" | "string.special.symbol", _) => {
                0xf5bde6
            }
            ("keyword.operator", _) | (_, "operator") => 0x91d7e3,
            ("variable.parameter", _) => 0xee99a0,
            ("variable.special", _) | ("diff.minus", _) => 0xed8796,
            ("diff.plus", _) | (_, "string") | ("text.literal", _) => 0xa6da95,
            (_, "keyword" | "preproc" | "title") => 0xc6a0f6,
            (_, "number" | "boolean" | "constant") => 0xf5a97f,
            (_, "function" | "tag" | "link_text" | "link_uri") => 0x8aadf4,
            (_, "type" | "constructor" | "attribute" | "namespace" | "selector") => 0xeed49f,
            (_, "property") => 0xb7bdf8,
            (_, "enum" | "variant" | "label") => 0x8bd5ca,
            (_, "comment" | "punctuation") => 0x939ab7,
            _ => return None,
        }))
    }
}
