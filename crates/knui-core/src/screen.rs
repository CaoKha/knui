//! A terminal's screen, from the bytes its program writes to rows that are ready to draw.

use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::time::{Duration, Instant};

use knui_terminal::{
    Colour as Named, Letter, LineId, Modes, Report, Shape, Slot, Style, Terminal, Text, Underline,
};
pub use knui_terminal::{Size, Theme};
use serde::{Deserialize, Serialize};

use crate::selection::{Reach, Selection, Span, Spot};

/// How many lines a terminal keeps above its screen.
const HISTORY: usize = 10_000;
/// How long a program can hold back its drawing.
const HOLD: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Colour(pub [u8; 3]);

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Palette {
    pub theme: Theme,
    pub selection: Colour,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub column: u16,
    pub row: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ink {
    pub colour: Colour,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

/// Bytes `start..end` of [`Row::text`].
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub start: usize,
    pub end: usize,
    pub ink: Ink,
}

/// Characters that need not be as wide as a cell, so they are drawn on their own.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Glyph {
    pub column: u16,
    pub width: u16,
    pub text: String,
    pub ink: Ink,
}

/// The background of columns `start..end`.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fill {
    pub start: u16,
    pub end: u16,
    pub colour: Colour,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    /// One character for each column. A space where a glyph is.
    pub text: String,
    pub runs: Vec<Run>,
    pub glyphs: Vec<Glyph>,
    pub fills: Vec<Fill>,
    /// Its line goes on in the next row.
    pub wraps: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Caret {
    /// The row has it in its colours already.
    Block,
    Hollow,
    Beam,
    Underline,
}

/// What changed on a screen since the last frame.
#[derive(Debug, Serialize, Deserialize)]
pub struct Frame {
    pub size: Size,
    pub rows: BTreeMap<u16, Row>,
    pub caret: Option<(Place, Caret, Colour)>,
    /// How many lines it is scrolled up, and how many there are above the screen.
    pub scrolled: usize,
    pub history: usize,
}

/// Which cell it is in, how it looks, and its colour.
type PlacedCaret = (Place, Caret, Colour);

pub(crate) struct Screen {
    terminal: Terminal,
    /// Behind selected text.
    highlight: Colour,
    focused: bool,
    /// The line in the first row, if that isn't the top of the terminal's screen.
    scrolled_to: Option<LineId>,
    selection: Option<Selection>,
    /// The program is in the middle of drawing. This is when that shows anyway.
    held: Option<Instant>,
    /// What the last frame had. `None` when the next one must have every row.
    shown: Option<Shown>,
    /// The lines that changed since then.
    changed: BTreeSet<LineId>,
}

#[derive(Clone, Copy)]
struct Shown {
    first_row: LineId,
    selected: Option<Span>,
    caret: Option<PlacedCaret>,
}

impl Frame {
    /// Makes this frame show what `newer` does, for a reader that saw neither.
    pub(crate) fn add(&mut self, newer: Self) {
        let mut rows = std::mem::take(&mut self.rows);
        if self.size == newer.size {
            rows.extend(newer.rows);
        } else {
            rows = newer.rows;
        }
        *self = Self { rows, ..newer };
    }
}

impl Screen {
    pub(crate) fn new(size: Size, palette: Palette) -> Self {
        let terminal = Terminal::new(size, HISTORY, palette.theme);
        Self::restore(terminal, palette.selection)
    }

    /// What it takes to go on later, with [`Screen::restore`]. Not what somebody who looks at it did.
    pub(crate) fn save(&self) -> (&Terminal, Colour) {
        (&self.terminal, self.highlight)
    }

    pub(crate) fn restore(terminal: Terminal, highlight: Colour) -> Self {
        Self {
            terminal,
            highlight,
            focused: false,
            scrolled_to: None,
            selection: None,
            held: None,
            shown: None,
            changed: BTreeSet::new(),
        }
    }

    pub(crate) fn size(&self) -> Size {
        self.terminal.size()
    }

    pub(crate) fn palette(&self) -> Palette {
        Palette {
            theme: self.terminal.theme().clone(),
            selection: self.highlight,
        }
    }

    /// Follows what the program wrote. Stops where the program ends an update of its screen, so that this can
    /// show before the next one starts. Returns the bytes that are left.
    #[must_use = "these bytes haven't been read yet"]
    pub(crate) fn write<'a>(&mut self, bytes: &'a [u8]) -> &'a [u8] {
        let rest = self.terminal.write(bytes);
        let held = || self.held.unwrap_or_else(|| Instant::now() + HOLD);
        self.held = self.modes().updating.then(held);
        rest
    }

    /// What the program has to get for its questions.
    pub(crate) fn answers(&mut self) -> Vec<u8> {
        self.terminal.take_answers()
    }

    /// Text that the program put on the clipboard.
    pub(crate) fn take_copied(&mut self) -> Option<String> {
        self.terminal.take_copied()
    }

    /// The program can't hold back its drawing any more.
    pub(crate) fn release(&mut self) {
        self.held = None;
    }

    /// Until when a program holds back its drawing.
    pub(crate) fn held_until(&self) -> Option<Instant> {
        self.held
    }

    pub(crate) fn modes(&self) -> Modes {
        self.terminal.modes()
    }

    pub(crate) fn exact_keys(&self) -> bool {
        self.terminal.exact_keys()
    }

    pub(crate) fn take_title(&mut self) -> Option<String> {
        self.terminal.take_title()
    }

    pub(crate) fn take_report(&mut self) -> Option<Report> {
        self.terminal.take_report()
    }

    pub(crate) fn resize(&mut self, size: Size) {
        self.follow();
        let screen = self.terminal.top().screen;
        self.scrolled_to = self.scrolled_to.filter(|line| line.screen == screen);
        let mut places = vec![(self.first_row(), 0)];
        places.extend(self.selection.iter().flat_map(Selection::places));
        self.terminal.resize(size, &mut places);
        let first_row = places[0].0;
        let scrolled = self.scrolled_to.is_some() && first_row < self.terminal.top();
        self.scrolled_to = scrolled.then_some(first_row);
        if let (Some(selection), &[_, from, to]) = (&mut self.selection, &places[..]) {
            selection.set_places(from, to, &self.terminal);
        }
        // The lines have another size now, but the same text.
        self.terminal.take_changes();
        self.shown = None;
    }

    /// Returns what the program gets for it.
    pub(crate) fn focus(&mut self, focused: bool) -> &'static [u8] {
        let changed = mem::replace(&mut self.focused, focused) != focused;
        match focused {
            _ if !changed || !self.modes().focus => b"",
            true => b"\x1b[I",
            false => b"\x1b[O",
        }
    }

    /// Has other colours from now on, but for those that the program chose.
    pub(crate) fn paint(&mut self, palette: Palette) {
        self.terminal.set_theme(palette.theme);
        self.highlight = palette.selection;
        self.shown = None;
    }

    /// The next frame has every row, for somebody who saw none of the others.
    pub(crate) fn show_all(&mut self) {
        self.shown = None;
    }

    /// Up for positive numbers.
    pub(crate) fn scroll(&mut self, lines: i32) {
        self.follow();
        let (first, top) = (self.terminal.first(), self.terminal.top());
        let row = self.first_row().number;
        let number = row.saturating_add_signed(-i64::from(lines));
        let number = number.clamp(first.number, top.number);
        self.scrolled_to = (number < top.number).then_some(LineId { number, ..top });
    }

    pub(crate) fn scroll_to_end(&mut self) {
        self.scrolled_to = None;
    }

    pub(crate) fn select(&mut self, from: Place, right_half: bool, reach: Reach) {
        // What changed before now doesn't end this selection.
        self.follow();
        let at = self.spot(from, right_half);
        self.selection = Some(Selection::new(reach, at, at, &self.terminal));
    }

    pub(crate) fn select_to(&mut self, to: Place, right_half: bool) {
        self.follow();
        let spot = self.spot(to, right_half);
        if let Some(selection) = &mut self.selection {
            selection.extend(spot, &self.terminal);
        }
    }

    pub(crate) fn unselect(&mut self) {
        self.selection = None;
    }

    pub(crate) fn selected_text(&self) -> Option<String> {
        self.selection.as_ref()?.text(&self.terminal)
    }

    /// What is on it and in so many lines above it, without the blank lines at the end.
    pub(crate) fn text(&self, above: usize) -> String {
        let (top, size) = (self.terminal.top(), self.terminal.size());
        let start = top.number.saturating_sub(above as u64);
        let spot = |number, column, right_half| Spot {
            line: LineId { number, ..top },
            column,
            right_half,
        };
        let from = spot(start.max(self.terminal.first().number), 0, false);
        let end = top.number + u64::from(size.rows()) - 1;
        let to = spot(end, size.columns() - 1, true);
        let all = Selection::new(Reach::Characters, from, to, &self.terminal);
        let text = all.text(&self.terminal).unwrap_or_default();
        text.trim_end().to_owned()
    }

    /// What changed since the last time.
    pub(crate) fn frame(&mut self) -> Frame {
        self.follow();
        let size = self.terminal.size();
        let (first_row, top) = (self.first_row(), self.terminal.top());
        let now = Shown {
            first_row,
            selected: self.selected(),
            caret: self.caret(),
        };
        let changed = mem::take(&mut self.changed);
        let row_of = |line: &LineId| line.number.checked_sub(first_row.number)?.try_into().ok();
        let rows: BTreeSet<u16> = match self.shown.replace(now) {
            Some(shown) if (shown.first_row, shown.selected) == (first_row, now.selected) => {
                let carets = [shown.caret, now.caret].into_iter().flatten();
                let carets = carets.filter(|_| shown.caret != now.caret);
                let rows = changed.iter().filter_map(row_of);
                rows.chain(carets.map(|(place, ..)| place.row)).collect()
            }
            _ => (0..size.rows()).collect(),
        };
        let rows = rows.into_iter().filter(|row| *row < size.rows());
        Frame {
            size,
            rows: rows.map(|row| (row, self.row(row, now))).collect(),
            caret: now.caret,
            scrolled: (top.number - first_row.number) as usize,
            history: (top.number - self.terminal.first().number) as usize,
        }
    }

    /// Looks at what the program changed since the last time.
    fn follow(&mut self) {
        let changes = self.terminal.take_changes();
        let top = self.terminal.top();
        if changes.cleared
            && self
                .scrolled_to
                .is_some_and(|line| line.screen == top.screen)
        {
            self.scrolled_to = None;
        }
        let changed = |span: Span| changes.lines.iter().any(|line| span.has_line(*line));
        let other_screen = |selection: &Selection| selection.places()[0].0.screen != top.screen;
        if self.selection.as_ref().is_some_and(other_screen) || self.selected().is_some_and(changed)
        {
            self.selection = None;
        }
        if changes.colours {
            self.shown = None;
        }
        // The rows can also have lines that came after the last frame and are above the screen by now.
        if let Some(Shown { first_row, .. }) = self.shown {
            let end = first_row.number + u64::from(self.terminal.size().rows());
            let above = changes.from.number.max(first_row.number)..top.number.min(end);
            self.changed
                .extend(above.map(|number| LineId { number, ..top }));
        }
        self.changed.extend(changes.lines);
    }

    fn selected(&self) -> Option<Span> {
        self.selection.as_ref()?.span(&self.terminal)
    }

    /// The line in the first row.
    fn first_row(&self) -> LineId {
        let (first, top) = (self.terminal.first(), self.terminal.top());
        let scrolled = self.scrolled_to.filter(|line| line.screen == top.screen);
        scrolled.map_or(top, |line| line.clamp(first, top))
    }

    fn line_in(&self, row: u16) -> LineId {
        let first = self.first_row();
        LineId {
            number: first.number + u64::from(row),
            ..first
        }
    }

    fn spot(&self, place: Place, right_half: bool) -> Spot {
        let size = self.terminal.size();
        Spot {
            line: self.line_in(place.row.min(size.rows() - 1)),
            column: place.column.min(size.columns() - 1),
            right_half,
        }
    }

    fn caret(&self) -> Option<PlacedCaret> {
        if !self.modes().cursor {
            return None;
        }
        let (line, column) = self.terminal.cursor();
        let row = u16::try_from(line.number - self.first_row().number).ok();
        let row = row.filter(|row| *row < self.terminal.size().rows())?;
        // On the second half of a wide character it shows on the first.
        let letters = self.terminal.line(line)?.letters();
        let letter = letters
            .take_while(|letter| letter.column <= column)
            .last()?;
        let place = Place {
            column: letter.column,
            row,
        };
        let caret = match self.terminal.caret().shape {
            _ if !self.focused => Caret::Hollow,
            Shape::Block => Caret::Block,
            Shape::Beam => Caret::Beam,
            Shape::Underline => Caret::Underline,
        };
        Some((place, caret, Colour(self.terminal.colour(Slot::Cursor))))
    }

    fn row(&self, row: u16, shown: Shown) -> Row {
        let id = self.line_in(row);
        let line = self.terminal.line(id);
        let line = line.expect("the first row is not below the top of the screen");
        let block = shown
            .caret
            .filter(|(place, caret, _)| place.row == row && *caret == Caret::Block);
        let mut built = Row {
            text: String::with_capacity(self.terminal.size().columns().into()),
            wraps: line.wraps(),
            ..Row::default()
        };
        // Most letters look like the one before them.
        let mut style = Style::default();
        let mut looks = colours(style, &self.terminal);
        let paper = Colour(self.terminal.theme().background);
        for letter in line.letters() {
            if letter.style != style {
                style = letter.style;
                looks = colours(style, &self.terminal);
            }
            let (mut ink, mut background) = looks;
            if shown.selected.is_some_and(|span| span.has(id, &letter)) {
                background = self.highlight;
            }
            if let Some((place, _, colour)) = block
                && place.column == letter.column
            {
                (ink.colour, background) = (background, colour);
            }
            built.push(&letter, ink);
            if background != paper {
                built.fill(&letter, background);
            }
        }
        built
    }
}

impl Row {
    fn push(&mut self, letter: &Letter, ink: Ink) {
        let start = self.text.len();
        let (printed, glyph) = match letter.text {
            _ if letter.style.hidden => (' ', None),
            Text::Letter(printed @ ' '..='~') => (printed, None),
            Text::Letter(letter) if !letter.is_ascii() => (' ', Some(letter.into())),
            Text::Cluster(text) => (' ', Some(text.into())),
            Text::Blank | Text::Letter(_) => (' ', None),
        };
        self.text.push(printed);
        if letter.width == 2 {
            self.text.push(' ');
        }
        if let Some(text) = glyph {
            self.glyphs.push(Glyph {
                column: letter.column,
                width: letter.width,
                text,
                ink,
            });
        }
        let end = self.text.len();
        match self.runs.last_mut() {
            Some(run) if run.ink == ink => run.end = end,
            _ => self.runs.push(Run { start, end, ink }),
        }
    }

    fn fill(&mut self, letter: &Letter, colour: Colour) {
        let (start, end) = (letter.column, letter.column + letter.width);
        match self.fills.last_mut() {
            Some(fill) if fill.end == start && fill.colour == colour => fill.end = end,
            _ => self.fills.push(Fill { start, end, colour }),
        }
    }
}

/// The ink and the background of letters in a style.
fn colours(style: Style, terminal: &Terminal) -> (Ink, Colour) {
    let colour = |colour, default| {
        Colour(match colour {
            Named::Default => terminal.colour(default),
            Named::Index(index) => terminal.colour(Slot::Index(index)),
            Named::Rgb(rgb) => rgb,
        })
    };
    let mut ink = colour(style.foreground, Slot::Foreground);
    let mut background = colour(style.background, Slot::Background);
    if style.inverse {
        mem::swap(&mut ink, &mut background);
    }
    if style.dim {
        ink = ink.towards(background);
    }
    let ink = Ink {
        colour: ink,
        bold: style.bold,
        italic: style.italic,
        underline: style.underline != Underline::None,
        strike: style.strike,
    };
    (ink, background)
}

impl Colour {
    /// A third of the way to `other`.
    fn towards(self, other: Self) -> Self {
        let mix = |(own, other)| ((u16::from(own) * 2 + u16::from(other)) / 3) as u8;
        let ([r, g, b], [r2, g2, b2]) = (self.0, other.0);
        Self([(r, r2), (g, g2), (b, b2)].map(mix))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: Size = Size::new(10, 3);

    fn palette() -> Palette {
        Palette {
            theme: Theme {
                foreground: [200; 3],
                background: [0; 3],
                cursor: [250; 3],
                ansi: std::array::from_fn(|index| [index as u8; 3]),
            },
            selection: Colour([60; 3]),
        }
    }

    /// Returns what the program gets for it.
    fn write(screen: &mut Screen, mut bytes: &[u8]) -> String {
        while !bytes.is_empty() {
            bytes = screen.write(bytes);
        }
        String::from_utf8(screen.answers()).unwrap()
    }

    fn resize(screen: &mut Screen, size: Size) -> String {
        screen.resize(size);
        String::from_utf8(screen.answers()).unwrap()
    }

    fn text(frame: &Frame) -> Vec<(u16, &str)> {
        frame
            .rows
            .iter()
            .map(|(row, built)| (*row, built.text.trim_end()))
            .collect()
    }

    #[test]
    fn only_rows_that_changed_are_built_again() {
        let mut screen = Screen::new(SIZE, palette());
        write(&mut screen, b"one\r\ntwo");
        assert_eq!(text(&screen.frame()), [(0, "one"), (1, "two"), (2, "")]);
        write(&mut screen, b"!");
        assert_eq!(text(&screen.frame()), [(1, "two!")]);
        write(&mut screen, b"\r\nthree\r\nfour");
        assert_eq!(
            text(&screen.frame()),
            [(0, "two!"), (1, "three"), (2, "four")]
        );
        screen.scroll(1);
        let frame = screen.frame();
        assert_eq!(text(&frame), [(0, "one"), (1, "two!"), (2, "three")]);
        assert_eq!((frame.scrolled, frame.history), (1, 1));
    }

    #[test]
    fn a_late_reader_sees_every_change_once() {
        let mut screen = Screen::new(SIZE, palette());
        write(&mut screen, b"one");
        let mut late = screen.frame();
        write(&mut screen, b"\r\ntwo");
        late.add(screen.frame());
        assert_eq!(text(&late), [(0, "one"), (1, "two"), (2, "")]);
        screen.resize(Size::new(20, 1));
        late.add(screen.frame());
        assert_eq!(text(&late), [(0, "two")]);
    }

    #[test]
    fn a_row_keeps_columns_and_colours() {
        let mut screen = Screen::new(SIZE, palette());
        write(&mut screen, "a\x1b[31;1m日b\x1b[0;7mc".as_bytes());
        let frame = screen.frame();
        let row = &frame.rows[&0];
        assert_eq!(row.text, "a  bc     ");
        assert_eq!(row.glyphs.len(), 1);
        let glyph = &row.glyphs[0];
        assert_eq!(
            (glyph.column, glyph.width, glyph.text.as_str()),
            (1, 2, "日")
        );
        assert!(glyph.ink.bold && glyph.ink.colour == Colour([1; 3]));
        let bounds: Vec<_> = row.runs.iter().map(|run| (run.start, run.end)).collect();
        assert_eq!(bounds, [(0, 1), (1, 4), (4, 5), (5, 10)]);
        assert_eq!(
            row.fills,
            [Fill {
                start: 4,
                end: 5,
                colour: Colour([200; 3])
            }]
        );
    }

    #[test]
    fn the_focused_caret_and_the_selection_are_in_the_rows() {
        let mut screen = Screen::new(SIZE, palette());
        write(&mut screen, b"some words");
        screen.select(Place { column: 6, row: 0 }, false, Reach::Words);
        assert_eq!(screen.selected_text().as_deref(), Some("words"));
        let frame = screen.frame();
        assert_eq!(
            frame.rows[&0].fills,
            [Fill {
                start: 5,
                end: 10,
                colour: Colour([60; 3])
            }]
        );
        assert!(matches!(frame.caret, Some((_, Caret::Hollow, _))));
        screen.unselect();
        write(&mut screen, b"\r\n");
        screen.focus(true);
        let frame = screen.frame();
        assert_eq!(
            frame.caret,
            Some((Place { column: 0, row: 1 }, Caret::Block, Colour([250; 3])))
        );
        assert_eq!(
            frame.rows[&1].fills,
            [Fill {
                start: 0,
                end: 1,
                colour: Colour([250; 3])
            }]
        );
        assert_eq!(frame.rows[&0].fills, []);
    }

    #[test]
    fn a_selection_that_the_program_overwrites_goes_from_all_its_rows() {
        let mut screen = Screen::new(SIZE, palette());
        write(&mut screen, b"one\r\ntwo\r\nthree");
        screen.select(Place { column: 0, row: 0 }, false, Reach::Characters);
        screen.select_to(Place { column: 4, row: 2 }, true);
        assert!(!screen.frame().rows[&0].fills.is_empty());
        write(&mut screen, b"\x1b[K");
        assert_eq!(screen.frame().rows[&0].fills, []);
    }

    #[test]
    fn the_caret_can_be_on_half_a_character_and_have_a_colour_of_its_own() {
        let mut screen = Screen::new(SIZE, palette());
        screen.focus(true);
        write(&mut screen, "日本\r\x1b[1P\x1b]12;#010203\x07".as_bytes());
        let place = Place { column: 0, row: 0 };
        let caret = screen.frame().caret;
        assert_eq!(caret, Some((place, Caret::Block, Colour([1, 2, 3]))));
    }

    #[test]
    fn a_wide_character_fits_in_the_smallest_screen() {
        let mut screen = Screen::new(SIZE, palette());
        write(&mut screen, "日本".as_bytes());
        screen.resize(Size::new(0, 0));
        assert_eq!(screen.frame().size, Size::new(2, 1));
    }

    #[test]
    fn questions_of_programs_are_answered() {
        let mut screen = Screen::new(SIZE, palette());
        assert_eq!(write(&mut screen, b"ab\x1b[6n"), "\x1b[1;3R");
        assert_eq!(write(&mut screen, b"\x1b[>31u\x1b[?u"), "\x1b[?1u");
        write(&mut screen, b"\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(screen.take_copied().as_deref(), Some("hello"));
    }

    #[test]
    fn a_script_reads_whole_lines_and_no_blank_end() {
        let mut screen = Screen::new(Size::new(4, 3), palette());
        assert_eq!(screen.text(9), "");
        write(&mut screen, b"one\r\ntwo\r\n\r\nabcdef\r\n");
        assert_eq!(screen.text(0), "abcdef");
        assert_eq!(screen.text(2), "two\n\nabcdef");
        assert_eq!(screen.text(usize::MAX), "one\ntwo\n\nabcdef");
    }

    #[test]
    fn a_program_that_asks_for_its_size_gets_each_new_one() {
        let mut screen = Screen::new(SIZE, palette());
        assert_eq!(resize(&mut screen, Size::new(20, 5)), "");
        assert_eq!(write(&mut screen, b"\x1b[?20"), "");
        assert_eq!(write(&mut screen, b"48h"), "\x1b[48;5;20;0;0t");
        assert_eq!(write(&mut screen, b"text"), "");
        assert_eq!(resize(&mut screen, SIZE), "\x1b[48;3;10;0;0t");
        write(&mut screen, b"\x1b[?2048l");
        assert_eq!(resize(&mut screen, Size::new(20, 5)), "");
    }

    #[test]
    fn a_selection_stays_on_its_text() {
        let mut screen = Screen::new(SIZE, palette());
        write(&mut screen, b"one two\r\nthree");
        screen.select(Place { column: 5, row: 0 }, false, Reach::Words);
        for _ in 0..5 {
            write(&mut screen, b"\r\nmore");
        }
        assert_eq!(screen.selected_text().as_deref(), Some("two"));
        screen.scroll(10);
        let selected = |frame: &Frame, row| frame.rows[&row].fills.len();
        assert_eq!(selected(&screen.frame(), 0), 1);
        screen.resize(Size::new(4, 3));
        assert_eq!(screen.selected_text().as_deref(), Some("two"));
        let frame = screen.frame();
        assert_eq!(text(&frame), [(0, "one"), (1, "two"), (2, "thre")]);
        assert_eq!((selected(&frame, 0), selected(&frame, 1)), (0, 1));
        write(&mut screen, b"\x1b[?1049h");
        assert_eq!(selected(&screen.frame(), 1), 0);
        write(&mut screen, b"\x1b[?1049l");
        assert_eq!(screen.selected_text(), None);
    }

    #[test]
    fn output_from_before_a_selection_does_not_end_it() {
        let mut screen = Screen::new(SIZE, palette());
        write(&mut screen, b"one");
        screen.select(Place { column: 0, row: 0 }, false, Reach::Lines);
        assert_eq!(screen.frame().rows[&0].fills.len(), 1);
        assert_eq!(screen.selected_text().as_deref(), Some("one\n"));
    }

    #[test]
    fn rows_stay_while_scrolled_up() {
        let mut screen = Screen::new(SIZE, palette());
        write(&mut screen, b"1\r\n2\r\n3\r\n4\r\n5");
        screen.scroll(1);
        assert_eq!(text(&screen.frame()), [(0, "2"), (1, "3"), (2, "4")]);
        // The last of these rows changes, and goes off the screen at once.
        write(&mut screen, b"\x1b[2;1Hfour\x1b[3;1H\r\n6\r\n7");
        let frame = screen.frame();
        assert_eq!(
            (frame.rows[&2].text.trim_end(), frame.scrolled),
            ("four", 3)
        );
        write(&mut screen, b"\x1b[3J");
        write(&mut screen, b"\r\n8");
        let frame = screen.frame();
        assert_eq!((frame.scrolled, frame.history), (0, 1));
        // The rows that are empty now show what was above them.
        screen.scroll(1);
        screen.resize(Size::new(10, 5));
        write(&mut screen, b"\r\n9\r\n10");
        assert_eq!(screen.frame().scrolled, 0);
    }

    #[test]
    fn the_caret_leaves_nothing_behind() {
        let mut screen = Screen::new(SIZE, palette());
        screen.focus(true);
        write(&mut screen, b"one");
        screen.frame();
        write(&mut screen, b"\x1b[3;1H");
        let frame = screen.frame();
        let fills: Vec<_> = frame
            .rows
            .iter()
            .map(|(row, built)| (*row, built.fills.len()))
            .collect();
        assert_eq!(fills, [(0, 0), (2, 1)]);
    }

    #[test]
    fn a_program_can_hold_back_its_drawing() {
        let mut screen = Screen::new(SIZE, palette());
        assert_eq!(screen.write(b"\x1b[?2026hab"), b"");
        let held = screen.held_until();
        assert!(held.is_some());
        assert_eq!(screen.write(b"c"), b"");
        assert_eq!(screen.held_until(), held);
        assert_eq!(screen.write(b"\x1b[?2026l\x1b[?2026hd"), b"\x1b[?2026hd");
        assert_eq!(screen.held_until(), None);
        assert_eq!(screen.frame().rows[&0].text.trim_end(), "abc");
    }

    #[test]
    fn a_line_that_changed_and_went_off_is_not_selected_and_is_built_again() {
        let mut screen = Screen::new(SIZE, palette());
        write(&mut screen, b"one\r\ntwo\r\nthree");
        screen.frame();
        screen.select(Place { column: 0, row: 0 }, false, Reach::Words);
        assert!(screen.selected_text().is_some());
        write(&mut screen, b"\x1b[1;1HONE\x1b[3;1H\r\nfour");
        // The rows are the same ones as in the last frame.
        screen.scroll(1);
        let frame = screen.frame();
        assert_eq!((text(&frame)[0], frame.scrolled), ((0, "ONE"), 1));
        assert_eq!(frame.rows[&0].fills, []);
        assert_eq!(screen.selected_text(), None);
    }
}
