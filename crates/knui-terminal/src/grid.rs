//! The cells of a screen. Scrolling moves the numbers of rows, never cells.

use std::mem;
use std::ops::Range;

use serde::{Deserialize, Serialize};

use unicode_width::UnicodeWidthChar;

use crate::Size;
use crate::cell::{Cell, Cells, Clusters, Content, Line};
use crate::history::{History, Point};
use crate::style::{Style, StyleId, Styles};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Screen {
    Main,
    Alternate,
}

/// Names a line for as long as it exists, also when it scrolls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LineId {
    pub screen: Screen,
    /// Lines further down have higher ones.
    pub number: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) enum Charset {
    #[default]
    Ascii,
    /// Lines and corners instead of small letters.
    Drawing,
}

impl Charset {
    pub(crate) fn map(self, letter: char) -> char {
        const DRAWING: [char; 32] = [
            ' ', '◆', '▒', '␉', '␌', '␍', '␊', '°', '±', '␤', '␋', '┘', '┐', '┌', '└', '┼', '⎺',
            '⎻', '─', '⎼', '⎽', '├', '┤', '┴', '┬', '│', '≤', '≥', 'π', '≠', '£', '·',
        ];
        match (self, letter) {
            (Self::Drawing, '_'..='~') => DRAWING[letter as usize - '_' as usize],
            _ => letter,
        }
    }
}

/// How the next letters look.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub(crate) struct Pen {
    pub(crate) style: Style,
    /// Its id, once something was written with it.
    pub(crate) id: Option<StyleId>,
}

/// Where the next letter goes, and what else a program can save with that.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub(crate) struct Cursor {
    pub(crate) row: usize,
    pub(crate) column: usize,
    /// The last column has its letter, so the next one goes to the next line.
    pub(crate) full: bool,
    pub(crate) pen: Pen,
    pub(crate) charsets: [Charset; 4],
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Row {
    /// Which part of the cells is its.
    slot: usize,
    /// Nothing was written in the cells from here on. Most lines are short, and to look at the rest of each
    /// one that scrolls takes longer than all else.
    end: usize,
    /// The text goes on in the next row. Writing or erasing the last cell ends that, but not a tab or a mark
    /// there, as in other terminals.
    wraps: bool,
    /// It shows something else than when somebody last asked.
    changed: bool,
}

/// One of the two screens of a terminal.
/// The numbers of lines, for [`Changes`](crate::Changes).
pub(crate) struct Changed {
    pub(crate) lines: Vec<u64>,
    pub(crate) from: u64,
    pub(crate) cleared: bool,
}
#[derive(Serialize, Deserialize)]
pub(crate) struct Grid {
    columns: usize,
    cells: Vec<Cell>,
    rows: Vec<Row>,
    history: History,
    /// How many lines went off the top. So it is also the number of the first row's line.
    pub(crate) gone: u64,
    /// The lowest that this was since somebody last asked for the changes.
    lowest: u64,
    /// The end of the screen at that time, and the lines from before it that changed and then went off.
    known: u64,
    left: Vec<u64>,
    /// Whether somebody cleared the history since then.
    cleared: bool,
    pub(crate) cursor: Cursor,
    pub(crate) saved: Cursor,
}

impl Grid {
    pub(crate) fn new(size: Size, history: usize) -> Self {
        let (columns, rows) = (usize::from(size.columns()), usize::from(size.rows()));
        let row = |slot| Row {
            slot,
            end: 0,
            wraps: false,
            changed: true,
        };
        Self {
            columns,
            cells: vec![Cell::default(); columns * rows],
            rows: (0..rows).map(row).collect(),
            history: History::new(history),
            gone: 0,
            lowest: 0,
            known: 0,
            left: Vec::new(),
            cleared: false,
            cursor: Cursor::default(),
            saved: Cursor::default(),
        }
    }

    pub(crate) fn columns(&self) -> usize {
        self.columns
    }

    pub(crate) fn rows(&self) -> usize {
        self.rows.len()
    }

    fn row(&self, row: usize) -> &[Cell] {
        let start = self.rows[row].slot * self.columns;
        &self.cells[start..start + self.columns]
    }

    /// The number of the oldest line there is.
    pub(crate) fn first(&self) -> u64 {
        self.gone - self.history.len() as u64
    }

    /// The line with this number, on the screen or before it.
    pub(crate) fn line<'a>(
        &'a self,
        number: u64,
        styles: &'a Styles,
        clusters: &'a Clusters,
    ) -> Option<Line<'a>> {
        let line = usize::try_from(number.checked_sub(self.first())?).ok()?;
        let (cells, clusters, wraps) = match line.checked_sub(self.history.len()) {
            None => {
                let (contents, runs, clusters, wraps) = self.history.line(line);
                (Cells::History(contents, runs), clusters, wraps)
            }
            Some(row) => {
                let wraps = self.rows.get(row)?.wraps;
                (Cells::Screen(self.row(row), styles), clusters, wraps)
            }
        };
        Some(Line {
            cells,
            clusters,
            columns: self.columns,
            wraps,
        })
    }

    pub(crate) fn clear_history(&mut self) {
        self.cleared |= self.history.len() > 0;
        self.history.clear();
    }

    /// How many rows there are without the empty ones at the end.
    pub(crate) fn used(&self, styles: &Styles) -> usize {
        let empty = |row: usize| self.row(row).iter().all(|cell| cell.is_empty(styles));
        let last = (0..self.rows()).rfind(|row| self.rows[*row].wraps || !empty(*row));
        last.map_or(0, |last| last + 1)
    }

    /// The next letter goes to the next row.
    pub(crate) fn wrap(&mut self, row: usize) {
        let Row {
            slot,
            end,
            wraps,
            changed,
        } = &mut self.rows[row];
        if !*wraps {
            *end = self.columns;
            (*wraps, *changed) = (true, true);
            self.cells[(*slot + 1) * self.columns - 1].content.fill();
        }
    }

    /// The next letter goes to the next row, for it is too wide for the last cell.
    pub(crate) fn wrap_early(&mut self, row: usize, style: StyleId) {
        self.put(row, self.columns - 1, Content::BLANK, style);
        self.rows[row].wraps = true;
    }

    /// Every cell, in no order that means anything.
    pub(crate) fn cells_mut(&mut self) -> &mut [Cell] {
        &mut self.cells
    }

    /// What changed since the last call.
    pub(crate) fn take_changed(&mut self) -> Changed {
        let gone = self.gone;
        let rows = self.rows.iter_mut().zip(gone..);
        let rows = rows.filter_map(|(row, line)| mem::take(&mut row.changed).then_some(line));
        let mut lines = mem::take(&mut self.left);
        lines.extend(rows);
        self.known = gone + self.rows.len() as u64;
        Changed {
            lines,
            from: mem::replace(&mut self.lowest, gone).min(gone),
            cleared: mem::take(&mut self.cleared),
        }
    }

    /// The cells in `columns` of a row, to write all of them. Halves of wide characters that stay outside
    /// become spaces, and the row no longer goes on if its end is written.
    fn part(&mut self, row: usize, columns: Range<usize>) -> &mut [Cell] {
        let Row {
            slot,
            end,
            wraps,
            changed,
        } = &mut self.rows[row];
        *end = columns.end.max(*end);
        *changed = true;
        *wraps &= columns.end < self.columns;
        let start = *slot * self.columns;
        let cells = &mut self.cells[start..start + self.columns];
        for edge in [columns.start, columns.end] {
            split(cells, edge);
        }
        &mut cells[columns]
    }

    /// Writes ASCII that fits in the row.
    pub(crate) fn put_ascii(&mut self, row: usize, column: usize, text: &[u8], style: StyleId) {
        let cells = self.part(row, column..column + text.len());
        for (cell, letter) in cells.iter_mut().zip(text) {
            *cell = Cell {
                content: Content::from(*letter),
                style,
            };
        }
    }

    /// Writes the characters at the start of `text` that need nothing special and fit in the row. Returns
    /// how many cells that were, and the rest of the text.
    pub(crate) fn put_letters<'a>(
        &mut self,
        row: usize,
        column: usize,
        text: &'a str,
        style: StyleId,
    ) -> (usize, &'a str) {
        let Row {
            slot,
            end,
            wraps,
            changed,
        } = &mut self.rows[row];
        let start = *slot * self.columns;
        let cells = &mut self.cells[start..start + self.columns];
        let (mut at, mut letters) = (column, text.chars());
        let rest = loop {
            let rest = letters.as_str();
            let Some(letter) = letters.next() else {
                break rest;
            };
            match (width(letter), &mut cells[at..]) {
                (Some(1), [cell, ..]) => {
                    let content = Content::new(letter, false);
                    *cell = Cell { content, style };
                    at += 1;
                }
                (Some(2), [cell, half, ..]) => {
                    let content = Content::new(letter, true);
                    *cell = Cell { content, style };
                    let content = Content::REST;
                    *half = Cell { content, style };
                    at += 2;
                }
                _ => break rest,
            }
        };
        if at == column {
            return (0, rest);
        }
        // Half of these was written over.
        if let Some(cell) = cells[..column].last_mut()
            && cell.content.is_wide()
        {
            cell.content = Content::SPACE;
        }
        if let Some(cell) = cells.get_mut(at)
            && cell.content == Content::REST
        {
            cell.content = Content::SPACE;
        }
        *end = at.max(*end);
        *changed = true;
        *wraps &= at < self.columns;
        (at - column, rest)
    }

    /// Writes a character that fits in the row.
    pub(crate) fn put(&mut self, row: usize, column: usize, content: Content, style: StyleId) {
        let width = 1 + usize::from(content.is_wide());
        let cells = self.part(row, column..column + width);
        cells.fill(Cell {
            content: Content::REST,
            style,
        });
        cells[0].content = content;
    }

    /// Adds a mark to the character at or before `column`.
    pub(crate) fn mark(&mut self, row: usize, column: usize, mark: char, clusters: &mut Clusters) {
        let Row {
            slot, end, changed, ..
        } = &mut self.rows[row];
        *end = (column + 1).max(*end);
        *changed = true;
        let at = *slot * self.columns + column;
        let half = self.cells[at].content == Content::REST;
        let content = &mut self.cells[at - usize::from(half)].content;
        *content = clusters.add(*content, mark);
    }

    /// A tab leaves a trace when it goes over nothing, so that copied text has it.
    pub(crate) fn tab(&mut self, row: usize, column: usize) {
        let Row {
            slot, end, changed, ..
        } = &mut self.rows[row];
        *end = (column + 1).max(*end);
        let content = &mut self.cells[*slot * self.columns + column].content;
        if *content == Content::BLANK || *content == Content::SPACE {
            (*content, *changed) = (Content::from(b'\t'), true);
        }
    }

    pub(crate) fn erase(&mut self, row: usize, columns: Range<usize>, blank: Cell) {
        if columns.is_empty() {
            return;
        }
        let end = self.rows[row].end;
        let cells = self.part(row, columns.clone());
        if blank != Cell::default() {
            cells.fill(blank);
            return;
        }
        let written = end.saturating_sub(columns.start).min(cells.len());
        cells[..written].fill(blank);
        self.rows[row].end = match columns.end >= end {
            true => end.min(columns.start),
            false => end,
        };
    }

    pub(crate) fn erase_rows(&mut self, rows: Range<usize>, blank: Cell) {
        for row in rows {
            self.erase(row, 0..self.columns, blank);
        }
    }

    /// Moves the end of a row to the right, for `count` blank cells.
    pub(crate) fn insert(&mut self, row: usize, column: usize, count: usize, blank: Cell) {
        let (columns, count) = (self.columns, count.min(self.columns - column));
        split(self.part(row, 0..columns), columns - count);
        let cells = self.part(row, column..columns);
        cells.rotate_right(count);
        cells[..count].fill(blank);
    }

    /// Takes `count` cells out of a row. Blank ones come in at its end.
    pub(crate) fn delete(&mut self, row: usize, column: usize, count: usize, blank: Cell) {
        let (columns, count) = (self.columns, count.min(self.columns - column));
        split(self.part(row, 0..columns), column + count);
        let cells = self.part(row, column..columns);
        cells.rotate_left(count);
        let end = cells.len() - count;
        cells[end..].fill(blank);
    }

    /// Puts rows at the end of the history. They are no longer good for anything else.
    fn remember(&mut self, rows: Range<usize>, styles: &Styles, clusters: &mut Clusters) {
        for Row {
            slot, end, wraps, ..
        } in &self.rows[rows]
        {
            let start = slot * self.columns;
            let cells = &self.cells[start..start + end];
            self.history.push(cells, *wraps, styles, clusters);
        }
    }

    /// The lines in `rows` go up. The ones that leave the top of the screen go to the history.
    pub(crate) fn scroll_up(
        &mut self,
        rows: Range<usize>,
        count: usize,
        blank: Cell,
        styles: &Styles,
        clusters: &mut Clusters,
    ) {
        let count = count.min(rows.len());
        let (top, end) = (rows.start == 0, rows.end);
        if top && self.history.limit() > 0 {
            self.remember(0..count, styles, clusters);
            self.history.forget();
        }
        if top {
            let leaving = self.rows[..count].iter().zip(self.gone..self.known);
            let changed = leaving.filter(|(row, _)| row.changed);
            self.left.extend(changed.map(|(_, number)| number));
        }
        self.rows[rows.clone()].rotate_left(count);
        if top {
            // These keep their number, and the ones below get another.
            self.gone += count as u64;
        }
        let moved = if top { end..self.rows.len() } else { rows };
        self.rows[moved]
            .iter_mut()
            .for_each(|row| row.changed = true);
        self.erase_rows(end - count..end, blank);
    }

    pub(crate) fn scroll_down(&mut self, rows: Range<usize>, count: usize, blank: Cell) {
        let count = count.min(rows.len());
        let start = rows.start;
        let moved = &mut self.rows[rows];
        moved.rotate_right(count);
        moved.iter_mut().for_each(|row| row.changed = true);
        self.erase_rows(start..start + count, blank);
    }

    /// Gives the screen another size. Its lines are wrapped again if `wrap`, and cut if not. `places` are
    /// lines and columns that stay at their letters, or go to the nearest end if those are lost.
    pub(crate) fn resize(
        &mut self,
        size: Size,
        wrap: bool,
        places: &mut [(LineId, u16)],
        styles: &mut Styles,
        clusters: &mut Clusters,
    ) {
        let (columns, rows) = (usize::from(size.columns()), usize::from(size.rows()));
        let (old_rows, before) = (self.rows(), self.history.len());
        // All lines go to the history, are wrapped there, and the last ones come back.
        let used = self.used(styles).max(self.cursor.row + 1);
        let first = self.first();
        self.remember(0..used, styles, clusters);
        let lines = self.history.len();
        let point = |row: usize, column: usize| match row.checked_sub(lines) {
            None => Point::Old { row, column },
            Some(rows) => Point::After { rows, column },
        };
        let after = |cursor: &Cursor| cursor.column + usize::from(cursor.full);
        let mut points = vec![
            point(before + self.cursor.row, after(&self.cursor)),
            point(before + self.saved.row, after(&self.saved)),
            point(before, 0),
        ];
        points.extend(places.iter().map(|(id, column)| {
            let row = id.number.saturating_sub(first) as usize;
            point(row, (*column).into())
        }));
        let mut first = first;
        let rewraps = wrap && columns != self.columns;
        if rewraps {
            self.history.rewrap(self.columns, columns, &mut points);
            // These are other lines, so they get other numbers.
            first = self.gone + old_rows as u64;
        }
        let place = |point: &Point| match *point {
            Point::Old { row, column } | Point::New { row, column } => (row, column),
            Point::After { rows, column } => (self.history.len() + rows, column),
            Point::Read { .. } => unreachable!("each line that was read is also finished"),
        };
        let places_now: Vec<(usize, usize)> = points.iter().map(place).collect();
        let mut points = places_now.into_iter();
        let mut next = || points.next().expect("there are at least three");
        let (cursor, saved, (old_top, _)) = (next(), next(), next());

        // The program sees the end of its text, and the cursor. The history only comes back if there
        // was no space below the text.
        let end = match wrap {
            true => self.history.len(),
            false => cursor.0 + 1,
        };
        let top = end.saturating_sub(rows);
        let top = if used == old_rows {
            top
        } else {
            top.max(old_top)
        };
        let top = top.min(cursor.0);

        self.cells = vec![Cell::default(); columns * rows];
        let lines = self.history.len() - top;
        let cut = !wrap && columns != self.columns;
        let load = |(slot, cells): (usize, &mut [Cell])| {
            let wraps = slot < lines && self.history.load(top + slot, cells, styles, clusters);
            // Half of it was cut off.
            if let Some(last) = cells.last_mut()
                && last.content.is_wide()
            {
                last.content = Content::BLANK;
            }
            // What comes after the last row is lost.
            let lost = cut || slot + 1 == rows && lines > rows;
            Row {
                slot,
                end: columns,
                wraps: wraps && !lost,
                changed: true,
            }
        };
        let cells = self.cells.chunks_exact_mut(columns).enumerate();
        self.rows = cells.map(load).collect();
        self.columns = columns;
        self.history.truncate(top);
        self.history.forget();
        self.gone = first + top as u64;
        // The readers get all of them again.
        (self.known, self.left) = (0, Vec::new());
        self.lowest = match rewraps {
            true => first,
            false => self.lowest.min(self.gone),
        };

        for (cursor, (row, column)) in [(&mut self.cursor, cursor), (&mut self.saved, saved)] {
            cursor.row = row.saturating_sub(top).min(rows - 1);
            cursor.full = column >= columns && (rewraps || cursor.full);
            cursor.column = column.min(columns - 1);
        }
        let (oldest, last) = (self.first(), self.gone + rows as u64 - 1);
        for ((id, column), (row, new_column)) in places.iter_mut().zip(points) {
            (id.number, *column) = match first + row as u64 {
                forgotten if forgotten < oldest => (oldest, 0),
                lost if lost > last => (last, columns as u16 - 1),
                number => (number, new_column.min(columns - 1) as u16),
            };
        }
    }
}

/// In cells. Marks have none, and control characters aren't characters.
pub(crate) fn width(letter: char) -> Option<usize> {
    match letter {
        ' '..='~' => Some(1),
        _ => letter.width(),
    }
}

/// Makes two spaces of a wide character that has its halves on both sides of `edge`.
fn split(cells: &mut [Cell], edge: usize) {
    if let Some([.., first, second]) = cells.get_mut(..=edge)
        && second.content == Content::REST
    {
        (first.content, second.content) = (Content::SPACE, Content::SPACE);
    }
}
