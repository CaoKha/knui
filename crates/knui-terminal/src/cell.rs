//! One place on the screen, and the lines that readers get.

use std::ops::Index;

use serde::{Deserialize, Serialize};

use crate::history::Run;
use crate::style::{Style, StyleId, Styles};

/// What is in a cell: nothing, a character, or a character with marks, which [`Clusters`] has.
/// A wide character has its second half in the next cell, always.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct Content(u32);

impl Content {
    /// Nothing was written here. In the last cell of a row that wraps it means that the wide character
    /// after it didn't fit.
    pub(crate) const BLANK: Self = Self(0);
    pub(crate) const SPACE: Self = Self(b' ' as u32);
    /// The second half of the character before it.
    pub(crate) const REST: Self = Self(1 << 22);
    /// Bits 0 to 20 are a character, or the place of a cluster.
    const VALUE: u32 = (1 << 21) - 1;
    const WIDE: u32 = 1 << 21;
    const CLUSTER: u32 = 1 << 23;

    pub(crate) fn new(letter: char, wide: bool) -> Self {
        Self(u32::from(letter) | if wide { Self::WIDE } else { 0 })
    }

    /// Makes a space of nothing.
    pub(crate) fn fill(&mut self) {
        if *self == Self::BLANK {
            *self = Self::SPACE;
        }
    }

    pub(crate) fn is_wide(self) -> bool {
        self.0 & Self::WIDE != 0
    }

    /// The same with these letters, or `None` when there are too many clusters.
    fn with_cluster(self, place: usize) -> Option<Self> {
        let place = u32::try_from(place)
            .ok()
            .filter(|place| *place <= Self::VALUE)?;
        Some(Self(place | self.0 & Self::WIDE | Self::CLUSTER))
    }

    fn cluster(self) -> Option<usize> {
        (self.0 & Self::CLUSTER != 0).then_some((self.0 & Self::VALUE) as usize)
    }

    /// The character, unless it is a cluster. A cell with nothing has a space.
    fn letter(self) -> char {
        match self {
            Self::BLANK | Self::REST => ' ',
            Self(content) => char::from_u32(content & Self::VALUE)
                .expect("only characters and clusters are put in cells"),
        }
    }
}

impl From<u8> for Content {
    fn from(ascii: u8) -> Self {
        Self(ascii.into())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct Cell {
    pub(crate) content: Content,
    pub(crate) style: StyleId,
}

impl Cell {
    /// Looks the same as one that nothing was written in.
    pub(crate) fn is_empty(self, styles: &Styles) -> bool {
        let empty = [Content::BLANK, Content::SPACE, Content::from(b'\t')];
        empty.contains(&self.content) && styles[self.style].is_empty()
    }
}

/// Characters with marks. Each belongs to one cell. It only grows, like [`Styles`].
#[derive(Serialize, Deserialize)]
pub(crate) struct Clusters {
    list: Vec<String>,
    enough: usize,
}

impl Clusters {
    const FEW: usize = 1024;
    /// In bytes. The longest emoji have about half.
    const LONGEST: usize = 64;

    /// What the cell has once `mark` is added to it.
    pub(crate) fn add(&mut self, content: Content, mark: char) -> Content {
        if let Some(place) = content.cluster() {
            let text = &mut self.list[place];
            if text.len() + mark.len_utf8() <= Self::LONGEST {
                text.push(mark);
            }
            return content;
        }
        let Some(new) = content.with_cluster(self.list.len()) else {
            return content;
        };
        self.list.push(String::from_iter([content.letter(), mark]));
        new
    }

    /// Takes the text of a cell from the table before this one.
    pub(crate) fn take(&mut self, content: Content, old: &mut Self) -> Content {
        let Some(place) = content.cluster() else {
            return content;
        };
        let text = std::mem::take(&mut old.list[place]);
        let Some(new) = content.with_cluster(self.list.len()) else {
            // There are more than two million of them. This one goes on without its marks.
            let letter = text.chars().next().unwrap_or(' ');
            return Content::new(letter, content.is_wide());
        };
        self.list.push(text);
        new
    }

    pub(crate) fn len(&self) -> usize {
        self.list.len()
    }

    /// Forgets the newest ones.
    pub(crate) fn truncate(&mut self, len: usize) {
        self.list.truncate(len);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub(crate) fn is_full(&self) -> bool {
        self.list.len() >= self.enough
    }

    pub(crate) fn set_enough(&mut self) {
        self.enough = Self::FEW.max(2 * self.list.len());
    }
}

impl Default for Clusters {
    fn default() -> Self {
        Self {
            list: Vec::new(),
            enough: Self::FEW,
        }
    }
}

impl Index<usize> for Clusters {
    type Output = str;

    #[track_caller]
    fn index(&self, place: usize) -> &str {
        &self.list[place]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Text<'a> {
    /// Nothing was written here, or it was erased.
    Blank,
    Letter(char),
    /// With its marks.
    Cluster(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Letter<'a> {
    pub column: u16,
    /// 1 or 2.
    pub width: u16,
    pub text: Text<'a>,
    pub style: Style,
}

/// One line of a terminal, on its screen or in its history.
#[derive(Clone, Copy)]
pub struct Line<'a> {
    pub(crate) cells: Cells<'a>,
    pub(crate) clusters: &'a Clusters,
    pub(crate) columns: usize,
    pub(crate) wraps: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Cells<'a> {
    Screen(&'a [Cell], &'a Styles),
    /// Without the blank end.
    History(&'a [Content], &'a [Run]),
}

impl<'a> Line<'a> {
    /// The text goes on in the next line.
    pub fn wraps(self) -> bool {
        self.wraps
    }

    /// From left to right. Together they are as wide as the terminal.
    pub fn letters(self) -> Letters<'a> {
        Letters {
            line: self,
            column: 0,
            style: Style::default(),
            id: StyleId::default(),
            left: 0,
        }
    }
}

/// The letters of a [`Line`].
pub struct Letters<'a> {
    line: Line<'a>,
    column: usize,
    /// Of the last letter. Most of the others look like the one before them.
    style: Style,
    id: StyleId,
    /// How many more cells of the history's run have it.
    left: usize,
}

impl Letters<'_> {
    /// What the next cell has, whose style becomes `self.style`.
    fn content(&mut self) -> Content {
        match &mut self.line.cells {
            Cells::Screen(cells, styles) => {
                let cell = cells[self.column];
                if cell.style != self.id {
                    (self.id, self.style) = (cell.style, styles[cell.style]);
                }
                cell.content
            }
            Cells::History(contents, runs) => {
                let Some(content) = contents.get(self.column) else {
                    self.style = Style::default();
                    return Content::BLANK;
                };
                if self.left == 0
                    && let Some((run, rest)) = runs.split_first()
                {
                    (self.style, self.left) = (run.style, run.cells.into());
                    *runs = rest;
                }
                self.left -= 1;
                *content
            }
        }
    }
}

impl<'a> Iterator for Letters<'a> {
    type Item = Letter<'a>;

    fn next(&mut self) -> Option<Letter<'a>> {
        while self.column < self.line.columns {
            let column = self.column as u16;
            let content = self.content();
            self.column += 1;
            if content == Content::REST {
                continue;
            }
            return Some(Letter {
                column,
                width: 1 + u16::from(content.is_wide()),
                text: match content.cluster() {
                    Some(place) => Text::Cluster(&self.line.clusters[place]),
                    None if content == Content::BLANK => Text::Blank,
                    None => Text::Letter(content.letter()),
                },
                style: self.style,
            });
        }
        None
    }
}
