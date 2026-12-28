//! How letters look, and the table that lets a cell name a style with a number.

use std::ops::Index;

use serde::{Deserialize, Serialize};

use rustc_hash::FxHashMap;

use crate::parser::Csi;

pub type Rgb = [u8; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Colour {
    /// The one of the terminal.
    #[default]
    Default,
    /// One of the 256.
    Index(u8),
    Rgb(Rgb),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Underline {
    #[default]
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Style {
    pub foreground: Colour,
    pub background: Colour,
    /// The colour of the line under it. `None` is that of the letters.
    pub underline_colour: Option<Colour>,
    pub underline: Underline,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    /// The two colours change places.
    pub inverse: bool,
    pub hidden: bool,
    pub strike: bool,
}

impl Style {
    /// What a cell looks like after it was erased.
    pub(crate) fn erased(self) -> Self {
        Self {
            background: self.background,
            ..Self::default()
        }
    }

    /// Doesn't show on a cell without a letter.
    pub(crate) fn is_empty(self) -> bool {
        let Self {
            foreground,
            background,
            underline,
            inverse,
            strike,
            ..
        } = self;
        (foreground, background, underline) == Default::default() && !inverse && !strike
    }

    /// Follows `CSI … m`.
    pub(crate) fn follow(&mut self, csi: &Csi) {
        let mut groups = csi.groups();
        while let Some(group) = groups.next() {
            // The old form has the numbers of a colour as groups of their own.
            let mut after = || colour(groups.by_ref().map(|group| group[0]));
            match *group {
                [0] => *self = Self::default(),
                [1] => self.bold = true,
                [2] => self.dim = true,
                [3] => self.italic = true,
                [4, 0] | [24] => self.underline = Underline::None,
                [4, 2] => self.underline = Underline::Double,
                [4, 3] => self.underline = Underline::Curly,
                [4, 4] => self.underline = Underline::Dotted,
                [4, 5] => self.underline = Underline::Dashed,
                [4, ..] => self.underline = Underline::Single,
                [7] => self.inverse = true,
                [8] => self.hidden = true,
                [9] => self.strike = true,
                [21] => self.bold = false,
                [22] => (self.bold, self.dim) = (false, false),
                [23] => self.italic = false,
                [27] => self.inverse = false,
                [28] => self.hidden = false,
                [29] => self.strike = false,
                [number @ 30..=37] => self.foreground = Colour::Index((number - 30) as u8),
                [38] => self.foreground = after().unwrap_or(self.foreground),
                [38, ref rest @ ..] => {
                    self.foreground = joined_colour(rest).unwrap_or(self.foreground);
                }
                [39] => self.foreground = Colour::Default,
                [number @ 40..=47] => self.background = Colour::Index((number - 40) as u8),
                [48] => self.background = after().unwrap_or(self.background),
                [48, ref rest @ ..] => {
                    self.background = joined_colour(rest).unwrap_or(self.background);
                }
                [49] => self.background = Colour::Default,
                [58] => self.underline_colour = after().or(self.underline_colour),
                [58, ref rest @ ..] => {
                    self.underline_colour = joined_colour(rest).or(self.underline_colour);
                }
                [59] => self.underline_colour = None,
                [number @ 90..=97] => self.foreground = Colour::Index((number - 82) as u8),
                [number @ 100..=107] => self.background = Colour::Index((number - 92) as u8),
                _ => {}
            }
        }
    }
}

/// `5;index` or `2;red;green;blue`.
fn colour(mut numbers: impl Iterator<Item = u16>) -> Option<Colour> {
    let kind = numbers.next()?;
    let mut next = || u8::try_from(numbers.next()?).ok();
    match kind {
        2 => Some(Colour::Rgb([next()?, next()?, next()?])),
        5 => Some(Colour::Index(next()?)),
        _ => None,
    }
}

/// `5:index`, `2:red:green:blue`, or `2:space:red:green:blue`.
fn joined_colour(numbers: &[u16]) -> Option<Colour> {
    let (kind, rest) = numbers.split_first()?;
    let rest = if rest.len() > 3 { &rest[1..] } else { rest };
    colour(std::iter::once(*kind).chain(rest.iter().copied()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct StyleId(u32);

/// The styles that cells name. It only grows, until [`Terminal`](crate::Terminal) builds a new one from
/// the cells there are.
#[derive(Serialize, Deserialize)]
pub(crate) struct Styles {
    list: Vec<Style>,
    ids: FxHashMap<Style, StyleId>,
    /// When it is worth to look for styles that no cell has any more.
    enough: usize,
}

impl Styles {
    /// Few enough to forget about the memory.
    const FEW: usize = 4096;

    pub(crate) fn id(&mut self, style: Style) -> StyleId {
        // Most cells have this one, and it is always the first.
        if style == Style::default() {
            return StyleId::default();
        }
        *self.ids.entry(style).or_insert_with(|| {
            self.list.push(style);
            StyleId(self.list.len() as u32 - 1)
        })
    }

    pub(crate) fn is_full(&self) -> bool {
        self.list.len() >= self.enough
    }

    /// To call once it has all the styles that are in use.
    pub(crate) fn set_enough(&mut self) {
        self.enough = Self::FEW.max(2 * self.list.len());
    }
}

impl Default for Styles {
    fn default() -> Self {
        Self {
            list: vec![Style::default()],
            ids: FxHashMap::default(),
            enough: Self::FEW,
        }
    }
}

impl Index<StyleId> for Styles {
    type Output = Style;

    #[track_caller]
    fn index(&self, id: StyleId) -> &Style {
        &self.list[id.0 as usize]
    }
}
