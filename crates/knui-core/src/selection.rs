//! What the mouse selected in a terminal. It stays on its text when that scrolls or wraps in another way.

use std::iter;

use knui_terminal::{Letter, Line, LineId, Terminal, Text};
use serde::{Deserialize, Serialize};

/// They end a word.
const SEPARATORS: &str = ",│`|:\"' ()[]{}<>\t";
/// How far tabs go, unless a program changed that.
const TAB: u16 = 8;

/// How much a press selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reach {
    Characters,
    Words,
    Lines,
}

/// Where the mouse was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Spot {
    pub(crate) line: LineId,
    pub(crate) column: u16,
    pub(crate) right_half: bool,
}

pub(crate) struct Selection {
    reach: Reach,
    from: Spot,
    to: Spot,
    /// What that selects. `None` when it has no cells.
    span: Option<Span>,
}

/// The number of a line, and the column that is right of this edge.
type Edge = (u64, u16);

/// The cells between two edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    start: Edge,
    end: Edge,
}

/// A letter, and where it is.
struct Cell {
    start: Edge,
    end: Edge,
    letter: char,
}

impl Spot {
    fn edge(self) -> Edge {
        (self.line.number, self.column + u16::from(self.right_half))
    }
}

impl Span {
    /// Selecting half of a wide character selects it.
    pub(crate) fn has(self, line: LineId, letter: &Letter) -> bool {
        let end = letter.column + letter.width;
        self.start < (line.number, end) && (line.number, letter.column) < self.end
    }

    pub(crate) fn has_line(self, line: LineId) -> bool {
        (self.start.0..=self.end.0).contains(&line.number)
    }
}

impl Selection {
    pub(crate) fn new(reach: Reach, from: Spot, to: Spot, terminal: &Terminal) -> Self {
        Self {
            reach,
            from,
            to,
            span: span(reach, from.min(to), from.max(to), terminal),
        }
    }

    pub(crate) fn extend(&mut self, to: Spot, terminal: &Terminal) {
        *self = Self::new(self.reach, self.from, to, terminal);
    }

    pub(crate) fn places(&self) -> [(LineId, u16); 2] {
        [self.from, self.to].map(|spot| (spot.line, spot.column))
    }

    /// After the terminal has another size.
    pub(crate) fn set_places(
        &mut self,
        from: (LineId, u16),
        to: (LineId, u16),
        terminal: &Terminal,
    ) {
        let moved = |spot: Spot, (line, column)| Spot {
            line,
            column,
            ..spot
        };
        let (from, to) = (moved(self.from, from), moved(self.to, to));
        *self = Self::new(self.reach, from, to, terminal);
    }

    /// `None` when it has no cells, or they are not on the screen that shows or in its history.
    pub(crate) fn span(&self, terminal: &Terminal) -> Option<Span> {
        let first = terminal.first();
        let span = self
            .span
            .filter(|_| self.from.line.screen == first.screen)?;
        // The history forgets the oldest lines.
        let start = span.start.max((first.number, 0));
        (start < span.end).then_some(Span { start, ..span })
    }

    pub(crate) fn text(&self, terminal: &Terminal) -> Option<String> {
        let span = self.span(terminal)?;
        let mut text = String::new();
        for number in span.start.0..=span.end.0 {
            let id = LineId {
                number,
                ..self.from.line
            };
            let line = terminal.line(id)?;
            add_line(&mut text, id, line, span);
            if number < span.end.0 && !line.wraps() {
                text.push('\n');
            }
        }
        if self.reach == Reach::Lines {
            text.push('\n');
        }
        (!text.is_empty()).then_some(text)
    }
}

fn span(reach: Reach, start: Spot, end: Spot, terminal: &Terminal) -> Option<Span> {
    let columns = terminal.size().columns();
    let (start, end) = match reach {
        Reach::Characters => (start.edge(), end.edge()),
        Reach::Words => (
            word(before(terminal, start)).map_or(start.edge(), |cell| cell.start),
            word(after(terminal, end)).map_or(end.edge(), |cell| cell.end),
        ),
        Reach::Lines => {
            let start = lines_up(terminal, start.line).last()?;
            let end = lines_down(terminal, end.line).last()?;
            ((start.number, 0), (end.number, columns))
        }
    };
    // The end of a line and the start of the next one are the same place.
    let start = match start {
        (line, column) if column >= columns => (line + 1, 0),
        start => start,
    };
    let end = match end {
        (line @ 1.., 0) => (line - 1, columns),
        end => end,
    };
    (start < end).then_some(Span { start, end })
}

/// Adds the selected part of a line, without the blanks after its text.
fn add_line(text: &mut String, id: LineId, line: Line, span: Span) {
    let blank = |letter: &Letter| matches!(letter.text, Text::Blank | Text::Letter(' ' | '\t'));
    let last = letters(line).filter(|letter| !blank(letter)).last();
    let used = last.map_or(0, |letter| letter.column + 1);
    let mut in_tab = false;
    for letter in letters(line).filter(|letter| line.wraps() || letter.column < used) {
        // What a tab went over is part of it.
        in_tab &=
            matches!(letter.text, Text::Blank | Text::Letter(' ')) && letter.column % TAB != 0;
        if in_tab || !span.has(id, &letter) {
            continue;
        }
        match letter.text {
            Text::Blank => text.push(' '),
            Text::Letter(letter) => text.push(letter),
            Text::Cluster(cluster) => text.push_str(cluster),
        }
        in_tab = letter.text == Text::Letter('\t');
    }
}

/// The letters of a line, without the cell at its end that a wide character didn't fit in.
fn letters(line: Line<'_>) -> impl Iterator<Item = Letter<'_>> {
    let mut letters = line.letters().peekable();
    iter::from_fn(move || {
        let letter = letters.next()?;
        let left_over = letter.text == Text::Blank && line.wraps() && letters.peek().is_none();
        (!left_over).then_some(letter)
    })
}

/// This line, and the ones above it that go on in it.
fn lines_up(terminal: &Terminal, line: LineId) -> impl Iterator<Item = LineId> {
    iter::successors(Some(line), |line| {
        let above = LineId {
            number: line.number.checked_sub(1)?,
            ..*line
        };
        terminal.line(above)?.wraps().then_some(above)
    })
}

/// This line, and the ones below it that it goes on in.
fn lines_down(terminal: &Terminal, line: LineId) -> impl Iterator<Item = LineId> {
    iter::successors(Some(line), |line| {
        let below = LineId {
            number: line.number + 1,
            ..*line
        };
        let wraps = terminal.line(*line)?.wraps();
        (wraps && terminal.line(below).is_some()).then_some(below)
    })
}

fn cells(terminal: &Terminal, id: LineId) -> Vec<Cell> {
    let letters = terminal.line(id).into_iter().flat_map(letters);
    let cells = letters.map(|letter| Cell {
        start: (id.number, letter.column),
        end: (id.number, letter.column + letter.width),
        letter: match letter.text {
            Text::Blank => ' ',
            Text::Letter(letter) => letter,
            Text::Cluster(text) => text.chars().next().unwrap_or(' '),
        },
    });
    cells.collect()
}

/// The text from a place to its start, backwards.
fn before(terminal: &Terminal, spot: Spot) -> impl Iterator<Item = Cell> {
    lines_up(terminal, spot.line)
        .flat_map(|line| cells(terminal, line).into_iter().rev())
        .skip_while(move |cell| cell.start > (spot.line.number, spot.column))
}

/// The text from a place to its end.
fn after(terminal: &Terminal, spot: Spot) -> impl Iterator<Item = Cell> {
    lines_down(terminal, spot.line)
        .flat_map(|line| cells(terminal, line))
        .skip_while(move |cell| cell.end <= (spot.line.number, spot.column))
}

/// The last letter of the word at the start of `cells`. A separator is on its own.
fn word(mut cells: impl Iterator<Item = Cell>) -> Option<Cell> {
    let in_word = |cell: &Cell| !SEPARATORS.contains(cell.letter);
    let first = cells.next()?;
    if !in_word(&first) {
        return Some(first);
    }
    Some(cells.take_while(in_word).last().unwrap_or(first))
}

#[cfg(test)]
mod tests {
    use knui_terminal::{Size, Theme};

    use super::*;

    /// Selects from a row and column to another one, both included.
    fn select(text: &str, reach: Reach, from: (u64, u16), to: (u64, u16)) -> Option<String> {
        let mut terminal = Terminal::new(Size::new(10, 5), 10, Theme::default());
        assert_eq!(terminal.write(text.as_bytes()), b"");
        let top = terminal.top();
        let spot = |(row, column), right_half| Spot {
            line: LineId {
                number: top.number + row,
                ..top
            },
            column,
            right_half,
        };
        let backwards = to < from;
        let (from, to) = (spot(from, backwards), spot(to, !backwards));
        Selection::new(reach, from, to, &terminal).text(&terminal)
    }

    #[test]
    fn text_is_copied_as_it_was_written() {
        let characters = |text, from, to| select(text, Reach::Characters, from, to);
        for (text, from, to, copied) in [
            ("one two", (0, 1), (0, 4), "ne t"),
            ("one two", (0, 4), (0, 1), "ne t"),
            // Not what is after the text, but the empty line.
            ("one  \r\n\r\ntwo", (0, 1), (2, 9), "ne\n\ntwo"),
            // A long line has no end where it wraps, not even before a wide character.
            ("123456789日本", (0, 7), (1, 1), "89日"),
            ("1234567890abc", (0, 8), (1, 9), "90abc"),
            // Half a character is all of it, with its marks.
            ("日e\u{301}x", (0, 1), (0, 2), "日e\u{301}"),
            ("a\tb", (0, 0), (0, 9), "a\tb"),
            ("x       y\ra\tb", (0, 0), (0, 9), "a\tb"),
        ] {
            assert_eq!(
                characters(text, from, to).as_deref(),
                Some(copied),
                "{text:?}"
            );
        }
        assert_eq!(characters("one", (3, 0), (3, 5)), None);
    }

    #[test]
    fn words_and_lines_can_wrap() {
        for (reach, at, copied) in [
            (Reach::Words, (0, 5), "two-three"),
            (Reach::Words, (1, 1), "two-three"),
            (Reach::Words, (0, 3), " "),
            (Reach::Words, (1, 4), "("),
            (Reach::Lines, (1, 1), "one two-three (x)\n"),
        ] {
            let selected = select("one two-three (x)\r\nnext", reach, at, at);
            assert_eq!(selected.as_deref(), Some(copied), "{at:?}");
        }
        // The last row wraps, and has nothing below it.
        let text = "one\x1b[1;4r\x1b[5;1Hstatus that is long";
        let selected = select(text, Reach::Lines, (4, 0), (4, 0));
        assert_eq!(selected.as_deref(), Some("t is longa\n"));
        let text = "one two three";
        let selected = select(text, Reach::Words, (1, 1), (0, 5));
        assert_eq!(selected.as_deref(), Some("two three"));
    }
}
