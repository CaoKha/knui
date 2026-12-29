//! The colours and letters of the window, by the names that Herdr gives them.

use rune::tok::{Family, TextStyle};
use rune::{Color, ColorScheme};

/// Names of spaces, agents and panes.
pub(crate) const NAME: TextStyle = TextStyle::new(14.0, 500.0);
/// The same, when it matters less.
pub(crate) const PLAIN: TextStyle = TextStyle::new(14.0, 400.0);
/// What a page says or saves.
pub(crate) const SAID: TextStyle = TextStyle::new(13.0, 500.0);
/// The title of a dialog, and what it says.
pub(crate) const TITLE: TextStyle = TextStyle::new(13.0, 600.0);
pub(crate) const TOLD: TextStyle = TextStyle::new(13.0, 400.0);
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

/// How much small text and marks stand out at least. Some themes are paler.
const CONTRAST: f32 = 3.0;
/// The same for the background of a chosen line.
const RAISED: f32 = 1.12;

/// The colours of the window and of what is in it.
pub(crate) struct Look {
    /// Whether it is dark text on light panes.
    pub(crate) light: bool,
    /// Behind everything.
    pub(crate) chrome: Color,
    /// A pane.
    pub(crate) surface: Color,
    /// A chosen line.
    pub(crate) raised: Color,
    /// A menu, which has to stand out from a pane.
    pub(crate) menu: Color,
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
    /// Constants, operators and escapes, in code.
    constant: Color,
    /// Black, red, green, yellow, blue, magenta, cyan and white, then the bright ones.
    pub(crate) ansi: [Color; 16],
}

/// What a theme brings.
pub(crate) struct Palette {
    pub(crate) light: bool,
    /// The colours from `chrome` to `done`, as [`Look::from`] names them.
    pub(crate) window: [u32; 11],
    pub(crate) ansi: [u32; 16],
}

impl From<Palette> for Look {
    fn from(palette: Palette) -> Self {
        let [
            chrome,
            surface,
            raised,
            text,
            muted,
            dim,
            accent,
            selection,
            cursor,
            blocked,
            done,
        ] = palette.window.map(Color::srgb);
        let ansi = palette.ansi.map(Color::srgb);
        let [_, red, _, _, _, magenta, cyan, ..] = ansi;
        let raised = if contrast(raised, chrome) < RAISED {
            chrome.mix(text, 0.2)
        } else {
            raised
        };
        // On light panes the lightest colour stands out already.
        let menu = if palette.light {
            surface
        } else {
            surface.mix(raised, 0.5)
        };
        let readable = |colour| readable(colour, palette.light, [chrome, surface, raised]);
        Self {
            light: palette.light,
            chrome,
            surface,
            raised,
            menu,
            border: raised,
            text,
            muted: readable(muted),
            dim: readable(dim),
            accent: readable(accent),
            selection,
            cursor,
            blocked: readable(blocked),
            error: readable(red),
            done: readable(done),
            merged: readable(magenta),
            claude: readable(Color::srgb(0xd97757)),
            constant: readable(cyan),
            ansi,
        }
    }
}

/// The colour, darker on `light` panes and lighter on others until it can be read on all of `fills`.
fn readable(colour: Color, light: bool, fills: [Color; 3]) -> Color {
    let end = Color::srgb(if light { 0x000000 } else { 0xffffff });
    let mut shades = (0..50).map(|step| colour.mix(end, step as f32 / 50.0));
    let is_readable = |shade: &Color| fills.iter().all(|fill| contrast(*shade, *fill) >= CONTRAST);
    shades.find(is_readable).unwrap_or(end)
}

/// From 1 for the same to 21 for black on white, as the WCAG has it.
pub(crate) fn contrast(one: Color, other: Color) -> f32 {
    let [one, other] = [one, other].map(|colour| colour.luminance() + 0.05);
    one.max(other) / one.min(other)
}

impl Look {
    /// What Rune draws by itself has to fit.
    pub(crate) fn scheme(&self) -> ColorScheme {
        if self.light {
            ColorScheme::Light
        } else {
            ColorScheme::Dark
        }
    }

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
        // For dark panes, and for light ones.
        const COLOURS: [[u32; 2]; 18] = [
            [0x9ca3af, 0x4b5563],
            [0xf87171, 0xdc2626],
            [0xfb923c, 0xea580c],
            [0xfbbf24, 0xd97706],
            [0xfacc15, 0xca8a04],
            [0xa3e635, 0x65a30d],
            [0x4ade80, 0x16a34a],
            [0x34d399, 0x059669],
            [0x2dd4bf, 0x0d9488],
            [0x22d3ee, 0x0891b2],
            [0x38bdf8, 0x0284c7],
            [0x60a5fa, 0x2563eb],
            [0x818cf8, 0x4f46e5],
            [0xa78bfa, 0x7c3aed],
            [0xc084fc, 0x9333ea],
            [0xe879f9, 0xc026d3],
            [0xf472b6, 0xdb2777],
            [0xfb7185, 0xe11d48],
        ];
        let letters = name.trim().chars().flat_map(char::to_lowercase);
        let at = letters.fold(0, |at, letter| (at * 31 + letter as usize) % COLOURS.len());
        let [on_dark, on_light] = COLOURS[at];
        let colour = Color::srgb(if self.light { on_light } else { on_dark });
        readable(colour, self.light, [self.chrome, self.surface, self.raised])
    }

    /// The colour of a part of code, by the name that Zed gives such parts. None for what is as other text.
    pub(crate) fn of_code(&self, name: &str) -> Option<Color> {
        let kind = name.split_once('.').map_or(name, |(kind, _)| kind);
        Some(match (name, kind) {
            ("string.escape" | "string.regex" | "string.special" | "string.special.symbol", _) => {
                self.constant
            }
            ("variable.parameter" | "variable.special" | "diff.minus", _) => self.error,
            ("diff.plus" | "text.literal", _) | (_, "string") => self.done,
            ("keyword.operator", _)
            | (_, "operator" | "constant" | "enum" | "variant" | "label") => self.constant,
            (_, "keyword" | "preproc" | "title") => self.merged,
            (_, "number" | "boolean" | "tag") => self.error,
            (_, "function" | "link_text" | "link_uri") => self.accent,
            (_, "type" | "constructor" | "attribute" | "namespace" | "selector" | "property") => {
                self.blocked
            }
            (_, "comment" | "punctuation") => self.dim,
            _ => return None,
        })
    }
}
