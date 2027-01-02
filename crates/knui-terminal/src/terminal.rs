//! What each command of a program does to its terminal.

use std::collections::VecDeque;
use std::fmt;
use std::io::Write;
use std::mem;
use std::ops::{ControlFlow, Range};

use serde::{Deserialize, Serialize};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;

use crate::Size;
use crate::cell::{Cell, Clusters, Content, Line};
use crate::colour::{self, Colours, Slot, Theme};
use crate::grid::{Charset, Cursor, Grid, LineId, Screen, width};
use crate::modes::{Caret, Keyboard, Modes, Mouse, MouseForm, Shape};
use crate::parser::{Csi, Parser, Sink};
use crate::status::{Report, SUPPORTED};
use crate::style::{Rgb, Style, StyleId, Styles};

/// How far tab stops are from each other, until the program moves them.
const TAB: usize = 8;

/// Who programs think this is. Many only use what a terminal can do when they know its name.
pub const NAME: &str = "ghostty";
pub const VERSION: &str = "1.3.2-dev";
/// A VT220 with colours that takes text for the clipboard, for programs that ask what this is.
const KIND: &str = "\x1b[?62;22;52c";

/// How many characters of a title are kept.
const LONGEST_TITLE: usize = 1024;
/// It can be saved at any moment, and goes on as if nothing happened.
#[derive(Serialize, Deserialize)]
pub struct Terminal {
    parser: Parser,
    state: State,
}

/// What readers have to look at again.
#[derive(Debug, PartialEq, Eq)]
pub struct Changes {
    /// The lines whose text or style is another one: those of the screen, and those that were on it at the
    /// last call and went off since. Lines that only moved aren't here: [`Terminal::top`] tells about those.
    pub lines: Vec<LineId>,
    /// The lines from this one to the top of the screen went off it since the last call. They can have
    /// changed before that, but never do again.
    pub from: LineId,
    /// The history was cleared. What is in it now came later.
    pub cleared: bool,
    /// The program changed what colours look like, so every line can look different.
    pub colours: bool,
}
#[derive(Serialize, Deserialize)]
struct State {
    /// The screen that shows, and the other one.
    grid: Grid,
    hidden: Grid,
    region: Region,
    /// For each column, whether tabs stop there.
    tabs: Vec<bool>,
    modes: Modes,
    /// Which of the cursor's charsets counts.
    charset: usize,
    keyboard: Keyboard,
    hidden_keyboard: Keyboard,
    caret: Option<Caret>,
    styles: Styles,
    clusters: Clusters,
    colours: Colours,
    /// For the command that repeats it.
    last_letter: Option<char>,
    answers: Vec<u8>,
    copied: Option<String>,
    title: Titles,
    report: Option<Report>,
}

#[derive(Default)]
struct Titles {
    current: Option<String>,
    pending: bool,
    saved: VecDeque<Option<String>>,
}

#[derive(Serialize)]
enum TitlesRef<'a> {
    None,
    Some(&'a str),
    Full {
        current: Option<&'a str>,
        pending: bool,
        saved: &'a VecDeque<Option<String>>,
    },
}

#[derive(Deserialize)]
enum TitlesWire {
    None,
    Some(String),
    Full {
        current: Option<String>,
        pending: bool,
        saved: VecDeque<Option<String>>,
    },
}

impl Serialize for Titles {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match (&self.current, self.pending) {
            (None, false) if self.saved.is_empty() => TitlesRef::None.serialize(serializer),
            (Some(title), true) if self.saved.is_empty() => {
                TitlesRef::Some(title).serialize(serializer)
            }
            _ => TitlesRef::Full {
                current: self.current.as_deref(),
                pending: self.pending,
                saved: &self.saved,
            }
            .serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Titles {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match TitlesWire::deserialize(deserializer)? {
            TitlesWire::None => Self::default(),
            TitlesWire::Some(title) => Self {
                current: Some(title),
                pending: true,
                saved: VecDeque::new(),
            },
            TitlesWire::Full {
                current,
                pending,
                saved,
            } => Self {
                current,
                pending,
                saved,
            },
        })
    }
}

impl Titles {
    /// A program that never takes them back only loses the oldest.
    const MOST: usize = 256;

    fn set(&mut self, title: String) {
        self.current = Some(title);
        self.pending = true;
    }

    fn save(&mut self) {
        if self.saved.len() == Self::MOST {
            self.saved.pop_front();
        }
        self.saved.push_back(self.current.clone());
    }

    fn restore(&mut self) {
        if let Some(saved) = self.saved.pop_back() {
            self.current = Some(saved.unwrap_or_default());
            self.pending = true;
        }
    }

    fn take(&mut self) -> Option<String> {
        if !self.pending {
            return None;
        }
        self.pending = false;
        self.current.clone()
    }
}

/// The rows that scroll: at least two, or the whole screen.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Region {
    start: usize,
    end: usize,
}

impl Region {
    fn rows(self) -> Range<usize> {
        self.start..self.end
    }
}

impl Terminal {
    /// `history` is how many lines it remembers that went off the top of the screen.
    pub fn new(size: Size, history: usize, theme: Theme) -> Self {
        let rows = usize::from(size.rows());
        Self {
            parser: Parser::default(),
            state: State {
                grid: Grid::new(size, history),
                hidden: Grid::new(size, 0),
                region: Region {
                    start: 0,
                    end: rows,
                },
                tabs: tabs(0..size.columns().into()),
                modes: Modes::default(),
                charset: 0,
                keyboard: Keyboard::default(),
                hidden_keyboard: Keyboard::default(),
                caret: None,
                styles: Styles::default(),
                clusters: Clusters::default(),
                colours: Colours::new(theme),
                last_letter: None,
                answers: Vec::new(),
                copied: None,
                title: Titles::default(),
                report: None,
            },
        }
    }

    /// Follows what the program wrote. When it ends an update of its screen, this stops there, so that the
    /// reader can show it before the next one starts. Returns the bytes that are left, to pass again.
    #[must_use = "these bytes haven't been read yet"]
    pub fn write<'a>(&mut self, bytes: &'a [u8]) -> &'a [u8] {
        &bytes[self.parser.advance(&mut self.state, bytes)..]
    }

    pub fn size(&self) -> Size {
        let grid = &self.state.grid;
        Size::new(grid.columns() as u16, grid.rows() as u16)
    }

    pub fn modes(&self) -> Modes {
        self.state.modes
    }

    /// Whether the program wants the keys that would be ambiguous as `CSI u`.
    pub fn exact_keys(&self) -> bool {
        self.state.keyboard.flags() != 0
    }

    pub fn caret(&self) -> Caret {
        self.state.caret.unwrap_or_default()
    }

    /// Where the next letter goes: a line, and a column, which can be the second half of a wide character.
    pub fn cursor(&self) -> (LineId, u16) {
        let Cursor { row, column, .. } = self.state.grid.cursor;
        (self.state.line_id(row), column as u16)
    }

    /// The first line of the screen. The ones below it have the numbers after its number.
    pub fn top(&self) -> LineId {
        self.state.line_id(0)
    }

    /// The oldest line there is. It is above [`Self::top`] if the screen has a history.
    pub fn first(&self) -> LineId {
        LineId {
            number: self.state.grid.first(),
            ..self.top()
        }
    }

    /// A line of the screen that shows, or of its history.
    pub fn line(&self, id: LineId) -> Option<Line<'_>> {
        let State {
            grid,
            styles,
            clusters,
            ..
        } = &self.state;
        let shows = id.screen == self.top().screen;
        shows.then(|| grid.line(id.number, styles, clusters))?
    }

    /// Changes the size. The lines of the main screen and its history are wrapped again when the width
    /// changes, and then they are other lines, with other numbers. `places`, on the screen that shows, become
    /// where the same letters are now, or the nearest end if those are lost.
    pub fn resize(&mut self, size: Size, places: &mut [(LineId, u16)]) {
        if size == self.size() {
            return;
        }
        let state = &mut self.state;
        // The lines come back with new entries in these tables.
        if state.styles.is_full() {
            state.tidy_styles();
        }
        if state.clusters.is_full() {
            state.tidy_clusters();
        }
        let (styles, clusters) = (&mut state.styles, &mut state.clusters);
        let main = !state.modes.alternate_screen;
        state.grid.resize(size, main, places, styles, clusters);
        state.hidden.resize(size, !main, &mut [], styles, clusters);
        state.region = Region {
            start: 0,
            end: size.rows().into(),
        };
        let columns = size.columns().into();
        state.tabs.truncate(columns);
        state.tabs.extend(tabs(state.tabs.len()..columns));
        if state.modes.sizes {
            state.tell_size();
        }
    }

    /// The colour that the program gave this, or else the one of the theme.
    pub fn colour(&self, slot: Slot) -> Rgb {
        self.state.colours.get(slot)
    }

    pub fn theme(&self) -> &Theme {
        &self.state.colours.theme
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.state.colours.theme = theme;
    }

    /// What changed since the last call.
    pub fn take_changes(&mut self) -> Changes {
        let top = self.top();
        let changed = self.state.grid.take_changed();
        let line = |number| LineId { number, ..top };
        Changes {
            lines: changed.lines.into_iter().map(line).collect(),
            from: line(changed.from),
            cleared: changed.cleared,
            colours: mem::take(&mut self.state.colours.changed),
        }
    }

    /// What the program has to get for its questions.
    pub fn take_answers(&mut self) -> Vec<u8> {
        mem::take(&mut self.state.answers)
    }

    /// Text that the program put on the clipboard.
    pub fn take_copied(&mut self) -> Option<String> {
        self.state.copied.take()
    }

    /// The title that the program gave its window, if it did since the last call.
    pub fn take_title(&mut self) -> Option<String> {
        self.state.title.take()
    }

    /// The last thing that the program said about what it is doing, if it did since the last call.
    pub fn take_report(&mut self) -> Option<Report> {
        self.state.report.take()
    }
}

fn tabs(columns: Range<usize>) -> Vec<bool> {
    columns.map(|column| column % TAB == 0).collect()
}

/// The modes that are only on or off.
fn switch(modes: &mut Modes, number: u16) -> Option<&mut bool> {
    Some(match number {
        1 => &mut modes.application_cursor,
        6 => &mut modes.origin,
        7 => &mut modes.wrap,
        25 => &mut modes.cursor,
        1004 => &mut modes.focus,
        1007 => &mut modes.alternate_scroll,
        2004 => &mut modes.bracketed_paste,
        2026 => &mut modes.updating,
        2048 => &mut modes.sizes,
        _ => return None,
    })
}

fn mouse(number: u16) -> Option<Mouse> {
    match number {
        1000 => Some(Mouse::Clicks),
        1002 => Some(Mouse::Drags),
        1003 => Some(Mouse::Moves),
        _ => None,
    }
}

fn mouse_form(number: u16) -> Option<MouseForm> {
    match number {
        1005 => Some(MouseForm::Utf8),
        1006 => Some(MouseForm::Sgr),
        _ => None,
    }
}

impl State {
    fn line_id(&self, row: usize) -> LineId {
        LineId {
            screen: match self.modes.alternate_screen {
                true => Screen::Alternate,
                false => Screen::Main,
            },
            number: self.grid.gone + row as u64,
        }
    }

    fn style_id(&mut self, style: Style) -> StyleId {
        if self.styles.is_full() {
            self.tidy_styles();
        }
        self.styles.id(style)
    }

    /// The style to write with. Only good until the next call that needs one.
    fn ink(&mut self) -> StyleId {
        let pen = self.grid.cursor.pen;
        pen.id.unwrap_or_else(|| {
            let id = self.style_id(pen.style);
            self.grid.cursor.pen.id = Some(id);
            id
        })
    }

    /// What erased cells become. Only good until the next call that needs a style.
    fn blank(&mut self) -> Cell {
        let style = self.grid.cursor.pen.style.erased();
        Cell {
            style: self.style_id(style),
            ..Cell::default()
        }
    }

    /// Forgets the styles that no cell has any more.
    fn tidy_styles(&mut self) {
        let old = mem::take(&mut self.styles);
        for grid in [&mut self.grid, &mut self.hidden] {
            for cell in grid.cells_mut() {
                cell.style = self.styles.id(old[cell.style]);
            }
            (grid.cursor.pen.id, grid.saved.pen.id) = (None, None);
        }
        self.styles.set_enough();
    }

    fn tidy_clusters(&mut self) {
        let mut old = mem::take(&mut self.clusters);
        for grid in [&mut self.grid, &mut self.hidden] {
            for cell in grid.cells_mut() {
                cell.content = self.clusters.take(cell.content, &mut old);
            }
        }
        self.clusters.set_enough();
    }

    fn answer(&mut self, text: fmt::Arguments<'_>) {
        self.answers
            .write_fmt(text)
            .expect("a Vec takes everything");
    }

    /// Follows a command that gives a colour, or asks for it.
    fn colour(&mut self, slot: Slot, text: &[u8], end: &str) {
        if text == b"?" {
            let ([r, g, b], name) = (self.colours.get(slot), slot.name());
            self.answer(format_args!(
                "\x1b]{name};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}{end}"
            ));
        } else if let Some(colour) = colour::parse(text) {
            self.colours.set(slot, Some(colour));
        }
    }

    fn scroll_up(&mut self, rows: Range<usize>, count: usize) {
        let blank = self.blank();
        let (styles, clusters) = (&self.styles, &mut self.clusters);
        self.grid.scroll_up(rows, count, blank, styles, clusters);
    }

    /// Goes on in the next line if this one is full.
    fn wrap_if_full(&mut self) {
        if self.grid.cursor.full && self.modes.wrap {
            self.grid.wrap(self.grid.cursor.row);
            self.line_feed();
            self.carriage_return();
        }
    }

    /// After `count` cells were written.
    fn step(&mut self, count: usize) {
        let last = self.grid.columns() - 1;
        let cursor = &mut self.grid.cursor;
        cursor.column += count;
        if cursor.column > last {
            (cursor.column, cursor.full) = (last, true);
        }
    }

    fn mark(&mut self, mark: char) {
        if self.clusters.is_full() {
            self.tidy_clusters();
        }
        let Cursor {
            row, column, full, ..
        } = self.grid.cursor;
        let column = column.saturating_sub(usize::from(!full));
        self.grid.mark(row, column, mark, &mut self.clusters);
    }

    fn put(&mut self, letter: char) {
        let width = match width(letter) {
            None => return,
            Some(0) => return self.mark(letter),
            Some(1) => 1,
            Some(_) => 2,
        };
        self.wrap_if_full();
        if self.grid.cursor.column + width > self.grid.columns() {
            if !self.modes.wrap {
                self.grid.cursor.full = true;
                return;
            }
            // It doesn't fit in the last column, which stays blank.
            let style = self.ink();
            self.grid.wrap_early(self.grid.cursor.row, style);
            self.line_feed();
            self.carriage_return();
        }
        let style = self.ink();
        let Cursor {
            row,
            column,
            charsets,
            ..
        } = self.grid.cursor;
        if self.modes.insert {
            // All of these are written right after.
            self.grid.insert(row, column, width, Cell::default());
        }
        let letter = charsets[self.charset].map(letter);
        self.grid
            .put(row, column, Content::new(letter, width == 2), style);
        self.step(width);
    }

    fn line_feed(&mut self) {
        let next = self.grid.cursor.row + 1;
        if next == self.region.end {
            self.scroll_up(self.region.rows(), 1);
        } else if next < self.grid.rows() {
            self.grid.cursor.row = next;
        }
    }

    fn reverse_line_feed(&mut self) {
        if self.grid.cursor.row == self.region.start {
            let blank = self.blank();
            self.grid.scroll_down(self.region.rows(), 1, blank);
        } else {
            self.grid.cursor.row = self.grid.cursor.row.saturating_sub(1);
        }
    }

    fn carriage_return(&mut self) {
        self.go_to_column(0);
    }

    fn go_to_column(&mut self, column: usize) {
        let last = self.grid.columns() - 1;
        let cursor = &mut self.grid.cursor;
        (cursor.column, cursor.full) = (column.min(last), false);
    }

    /// The rows that the cursor can go to.
    fn reach(&self) -> Range<usize> {
        match self.modes.origin {
            true => self.region.rows(),
            false => 0..self.grid.rows(),
        }
    }

    /// Counts from the first row that the cursor can go to.
    fn go_to_row(&mut self, row: usize) {
        let reach = self.reach();
        self.grid.cursor.row = (reach.start + row).min(reach.end - 1);
        self.grid.cursor.full = false;
    }

    fn go_to(&mut self, row: usize, column: usize) {
        self.go_to_row(row);
        self.go_to_column(column);
    }

    /// Down for positive numbers.
    fn move_rows(&mut self, count: isize) {
        let row = self.grid.cursor.row;
        let next = if count < 0 {
            let min = if row < self.region.start {
                0
            } else {
                self.region.start
            };
            row.saturating_sub(count.unsigned_abs()).max(min)
        } else {
            let max = if row >= self.region.end {
                self.grid.rows() - 1
            } else {
                self.region.end - 1
            };
            row.saturating_add(count as usize).min(max)
        };
        self.grid.cursor.row = next;
        self.grid.cursor.full = false;
    }

    fn tab(&mut self) {
        if self.grid.cursor.full {
            return self.wrap_if_full();
        }
        let Cursor { row, column, .. } = self.grid.cursor;
        self.grid.tab(row, column);
        self.next_tab();
    }

    fn next_tab(&mut self) {
        let column = self.grid.cursor.column;
        let after = self.tabs.iter().skip(column + 1);
        let distance = after.take_while(|stops| !**stops).count() + 1;
        let last = self.grid.columns() - 1;
        self.grid.cursor.column = (column + distance).min(last);
    }

    fn previous_tab(&mut self) {
        let before = &self.tabs[..self.grid.cursor.column];
        if let Some(stop) = before.iter().rposition(|stops| *stops) {
            self.go_to_column(stop);
        }
    }

    fn erase_line(&mut self, what: u16) {
        let columns = self.grid.columns();
        let Cursor {
            row, column, full, ..
        } = self.grid.cursor;
        let columns = match what {
            // The cursor is after the last letter, so nothing is right of it.
            0 if full => return,
            0 => column..columns,
            1 => 0..column + 1,
            2 => 0..columns,
            _ => return,
        };
        let blank = self.blank();
        self.grid.erase(row, columns, blank);
    }

    fn erase_screen(&mut self, what: u16) {
        let (columns, rows) = (self.grid.columns(), self.grid.rows());
        let Cursor { row, column, .. } = self.grid.cursor;
        if what == 2 && !self.modes.alternate_screen {
            // What was there can still be found.
            let used = self.grid.used(&self.styles);
            self.scroll_up(0..rows, used);
        }
        let blank = self.blank();
        match what {
            0 => {
                self.grid.erase(row, column..columns, blank);
                self.grid.erase_rows(row + 1..rows, blank);
            }
            1 => {
                self.grid.erase_rows(0..row, blank);
                self.grid.erase(row, 0..column + 1, blank);
            }
            2 => self.grid.erase_rows(0..rows, blank),
            3 => self.grid.clear_history(),
            _ => {}
        }
    }

    fn set_region(&mut self, csi: &Csi) {
        let rows = self.grid.rows();
        let start = usize::from(csi.number(0, 1)) - 1;
        let end = usize::from(csi.number(1, u16::MAX)).min(rows);
        // One row can't scroll.
        if start + 1 < end {
            self.region = Region { start, end };
            self.go_to(0, 0);
        }
    }

    fn set_private_mode(&mut self, number: u16, on: bool) {
        if let Some(mode) = switch(&mut self.modes, number) {
            *mode = on;
        }
        let set = |old, new| if on { Some(new) } else { old };
        if let Some(mouse) = mouse(number) {
            // Turning off another one than the last changes nothing.
            let old = self.modes.mouse.filter(|old| *old != mouse);
            self.modes.mouse = set(old, mouse);
        }
        if let Some(form) = mouse_form(number) {
            let old = Some(self.modes.mouse_form).filter(|old| *old != form);
            self.modes.mouse_form = if on { form } else { old.unwrap_or_default() };
        }
        match number {
            3 => {
                // Another width isn't possible, but the rest of it is.
                self.region = Region {
                    start: 0,
                    end: self.grid.rows(),
                };
                self.go_to(0, 0);
                let blank = self.blank();
                self.grid.erase_rows(self.region.rows(), blank);
            }
            6 if on => self.go_to(0, 0),
            12 => self.caret.get_or_insert_default().blinking = on,
            1049 if on != self.modes.alternate_screen => self.switch_screen(),
            2048 if on => self.tell_size(),
            _ => {}
        }
    }

    /// Whether a mode is on, or `None` if it isn't known here.
    fn private_mode(&self, number: u16) -> Option<bool> {
        let mut modes = self.modes;
        if let Some(mode) = switch(&mut modes, number) {
            return Some(*mode);
        }
        match number {
            12 => Some(self.caret.unwrap_or_default().blinking),
            1049 => Some(modes.alternate_screen),
            _ => mouse(number)
                .map(|mouse| modes.mouse == Some(mouse))
                .or_else(|| mouse_form(number).map(|form| modes.mouse_form == form)),
        }
    }

    fn switch_screen(&mut self) {
        if !self.modes.alternate_screen {
            // The other screen starts empty, with the same cursor.
            self.grid.saved = self.grid.cursor;
            self.hidden.cursor = self.grid.cursor;
            let blank = self.blank();
            self.hidden.erase_rows(0..self.hidden.rows(), blank);
        }
        mem::swap(&mut self.grid, &mut self.hidden);
        mem::swap(&mut self.keyboard, &mut self.hidden_keyboard);
        self.modes.alternate_screen ^= true;
    }

    fn tell_size(&mut self) {
        let (rows, columns) = (self.grid.rows(), self.grid.columns());
        // The last two are for the size in pixels, which nobody here knows.
        self.answer(format_args!("\x1b[48;{rows};{columns};0;0t"));
    }

    fn reset(&mut self) {
        if self.modes.alternate_screen {
            mem::swap(&mut self.grid, &mut self.hidden);
        }
        for grid in [&mut self.grid, &mut self.hidden] {
            grid.erase_rows(0..grid.rows(), Cell::default());
            grid.clear_history();
            (grid.cursor, grid.saved) = (Cursor::default(), Cursor::default());
        }
        self.region = Region {
            start: 0,
            end: self.grid.rows(),
        };
        self.tabs = tabs(0..self.grid.columns());
        self.modes = Modes::default();
        self.charset = 0;
        (self.keyboard, self.hidden_keyboard) = (Keyboard::default(), Keyboard::default());
        self.caret = None;
    }

    /// Writes a letter again. After a few screens full of it, more of them only change the column.
    fn repeat(&mut self, letter: char, count: usize) {
        let in_row = self.grid.columns() / width(letter).unwrap_or_default().max(1);
        // Also enough for all the marks that a cell takes.
        let enough = in_row * (2 * self.grid.rows()).max(64);
        let count = match count.checked_sub(enough) {
            Some(more) => enough + more % in_row,
            None => count,
        };
        let mut letter_bytes = [0; 4];
        self.letters(&letter.encode_utf8(&mut letter_bytes).repeat(count));
    }
}

/// A number of an OSC.
fn number(text: &[u8]) -> Option<u8> {
    str::from_utf8(text).ok()?.parse().ok()
}

impl Sink for State {
    fn ascii(&mut self, mut text: &[u8]) {
        self.last_letter = text.last().map(|letter| char::from(*letter));
        let plain = self.grid.cursor.charsets[self.charset] == Charset::Ascii;
        if self.modes.insert || !plain {
            return text.iter().for_each(|letter| self.put((*letter).into()));
        }
        while let [.., last] = text {
            if self.grid.cursor.full && !self.modes.wrap {
                // They all go to the last column, on top of each other.
                text = std::slice::from_ref(last);
            }
            self.wrap_if_full();
            let style = self.ink();
            let Cursor { row, column, .. } = self.grid.cursor;
            let fits = text.len().min(self.grid.columns() - column);
            let (now, later) = text.split_at(fits);
            self.grid.put_ascii(row, column, now, style);
            self.step(fits);
            text = later;
        }
    }

    fn letters(&mut self, mut text: &str) {
        let letter = text.chars().rfind(|letter| !letter.is_control());
        self.last_letter = letter.or(self.last_letter);
        let plain = self.grid.cursor.charsets[self.charset] == Charset::Ascii;
        while !text.is_empty() {
            if plain && !self.modes.insert && !self.grid.cursor.full {
                let style = self.ink();
                let Cursor { row, column, .. } = self.grid.cursor;
                let (count, rest) = self.grid.put_letters(row, column, text, style);
                self.step(count);
                text = rest;
            }
            // This one has a mark, or needs the next line.
            let mut letters = text.chars();
            letters
                .next()
                .into_iter()
                .for_each(|letter| self.put(letter));
            text = letters.as_str();
        }
    }

    fn control(&mut self, byte: u8) {
        match byte {
            0x08 if self.grid.cursor.column > 0 => self.go_to_column(self.grid.cursor.column - 1),
            b'\t' => self.tab(),
            b'\n' | 0x0b | 0x0c => {
                self.line_feed();
                if self.modes.new_line {
                    self.carriage_return();
                }
            }
            b'\r' => self.carriage_return(),
            0x0e => self.charset = 1,
            0x0f => self.charset = 0,
            _ => {}
        }
    }

    fn escape(&mut self, marks: &[u8], last: u8) {
        match (marks, last) {
            ([mark @ b'('..=b'+'], b'0' | b'B') => {
                self.grid.cursor.charsets[usize::from(mark - b'(')] = match last {
                    b'0' => Charset::Drawing,
                    _ => Charset::Ascii,
                };
            }
            ([], b'D') => self.line_feed(),
            ([], b'E') => {
                self.line_feed();
                self.carriage_return();
            }
            ([], b'H') => self.tabs[self.grid.cursor.column] = true,
            ([], b'M') => self.reverse_line_feed(),
            ([], b'Z') => self.answer(format_args!("{KIND}")),
            ([], b'c') => self.reset(),
            ([], b'7') => self.grid.saved = self.grid.cursor,
            ([], b'8') => self.grid.cursor = self.grid.saved,
            ([], b'=') => self.modes.application_keypad = true,
            ([], b'>') => self.modes.application_keypad = false,
            ([b'#'], b'8') => {
                let letter = Cell {
                    content: Content::from(b'E'),
                    ..Cell::default()
                };
                self.grid.erase_rows(0..self.grid.rows(), letter);
            }
            _ => {}
        }
    }

    fn csi(&mut self, csi: &Csi) -> ControlFlow<()> {
        let count = usize::from(csi.number(0, 1));
        let Cursor { row, column, .. } = self.grid.cursor;
        match (csi.marks(), csi.last) {
            ([], b'A') => self.move_rows(-(count as isize)),
            ([], b'B') => self.move_rows(count as isize),
            ([], b'e') => {
                let start = self.reach().start;
                let row = self
                    .grid
                    .cursor
                    .row
                    .saturating_sub(start)
                    .saturating_add(count);
                self.go_to_row(row);
            }
            ([], b'C' | b'a') => self.go_to_column(column + count),
            ([], b'D') => self.go_to_column(column.saturating_sub(count)),
            ([], b'E') => {
                self.move_rows(count as isize);
                self.carriage_return();
            }
            ([], b'F') => {
                self.move_rows(-(count as isize));
                self.carriage_return();
            }
            ([], b'G' | b'`') => self.go_to_column(count - 1),
            ([], b'd') => self.go_to_row(count - 1),
            ([], b'H' | b'f') => self.go_to(count - 1, usize::from(csi.number(1, 1)) - 1),
            ([], b'I') => (0..count.min(self.tabs.len())).for_each(|_| self.next_tab()),
            ([], b'Z') => (0..count.min(self.tabs.len())).for_each(|_| self.previous_tab()),
            ([], b'g') => match csi.number(0, 0) {
                0 => self.tabs[column] = false,
                3 => self.tabs.fill(false),
                _ => {}
            },
            ([], b'J') => self.erase_screen(csi.number(0, 0)),
            ([], b'K') => self.erase_line(csi.number(0, 0)),
            ([], b'X') => {
                let blank = self.blank();
                let end = (column + count).min(self.grid.columns());
                self.grid.erase(row, column..end, blank);
            }
            ([], b'@') => {
                let blank = self.blank();
                self.grid.insert(row, column, count, blank);
            }
            ([], b'P') => {
                let blank = self.blank();
                self.grid.delete(row, column, count, blank);
            }
            ([], b'L') if self.region.rows().contains(&row) => {
                let blank = self.blank();
                self.grid.scroll_down(row..self.region.end, count, blank);
            }
            ([], b'M') if self.region.rows().contains(&row) => {
                self.scroll_up(row..self.region.end, count);
            }
            ([], b'S') => {
                self.scroll_up(self.region.rows(), count);
            }
            ([], b'T') => {
                let blank = self.blank();
                self.grid.scroll_down(self.region.rows(), count, blank);
            }
            ([], b'b') => {
                if let Some(letter) = self.last_letter {
                    self.repeat(letter, count);
                }
            }
            ([], b'm') => {
                let pen = &mut self.grid.cursor.pen;
                pen.style.follow(csi);
                pen.id = None;
            }
            ([], b'r') => self.set_region(csi),
            ([], b's') => self.grid.saved = self.grid.cursor,
            ([], b'u') => self.grid.cursor = self.grid.saved,
            ([], set @ (b'h' | b'l')) => {
                for group in csi.groups() {
                    match group[0] {
                        4 => self.modes.insert = set == b'h',
                        20 => self.modes.new_line = set == b'h',
                        _ => {}
                    }
                }
            }
            (b"?", set @ (b'h' | b'l')) => {
                let updating = self.modes.updating;
                csi.groups()
                    .for_each(|group| self.set_private_mode(group[0], set == b'h'));
                if updating && !self.modes.updating {
                    return ControlFlow::Break(());
                }
            }
            (b"$", b'p') => {
                let number = csi.number(0, 0);
                let on = match number {
                    4 => Some(self.modes.insert),
                    20 => Some(self.modes.new_line),
                    _ => None,
                };
                self.answer(format_args!("\x1b[{number};{}$y", mode_number(on)));
            }
            (b"?$", b'p') => {
                let number = csi.number(0, 0);
                let on = mode_number(self.private_mode(number));
                self.answer(format_args!("\x1b[?{number};{on}$y"));
            }
            (b"!", b'p') => {
                self.modes.cursor = true;
                self.modes.application_cursor = false;
                self.modes.application_keypad = false;
                self.modes.insert = false;
                self.modes.origin = false;
                self.modes.wrap = true;
                self.region = Region {
                    start: 0,
                    end: self.grid.rows(),
                };
                for index in 0..=u8::MAX {
                    self.colours.set(Slot::Index(index), None);
                }
                self.charset = 0;
                self.caret = None;
                for grid in [&mut self.grid, &mut self.hidden] {
                    grid.cursor.pen.style = Style::default();
                    grid.cursor.pen.id = None;
                    grid.cursor.charsets = [Charset::Ascii; 4];
                }
                self.grid.saved = Cursor::default();
            }
            ([], b'c') if csi.number(0, 0) == 0 => self.answer(format_args!("{KIND}")),
            // The number is the version, which programs use to guess what works.
            (b">", b'c') if csi.number(0, 0) == 0 => self.answer(format_args!("\x1b[>0;2600;1c")),
            (b">", b'q') if csi.number(0, 0) == 0 => {
                self.answer(format_args!("\x1bP>|{NAME} {VERSION}\x1b\\"));
            }
            ([], b'n') => match csi.number(0, 0) {
                5 => self.answer(format_args!("\x1b[0n")),
                6 => {
                    let row = row.saturating_sub(self.reach().start);
                    self.answer(format_args!("\x1b[{};{}R", row + 1, column + 1));
                }
                _ => {}
            },
            ([], b't') => match csi.number(0, 0) {
                18 => {
                    let (rows, columns) = (self.grid.rows(), self.grid.columns());
                    self.answer(format_args!("\x1b[8;{rows};{columns}t"));
                }
                22 => self.title.save(),
                23 => self.title.restore(),
                _ => {}
            },
            (b" ", b'q') => {
                let number = csi.number(0, 0);
                let shape = match number {
                    0 => None,
                    1 | 2 => Some(Shape::Block),
                    3 | 4 => Some(Shape::Underline),
                    5 | 6 => Some(Shape::Beam),
                    _ => return ControlFlow::Continue(()),
                };
                let blinking = number % 2 == 1;
                self.caret = shape.map(|shape| Caret { shape, blinking });
            }
            (b"?", b'u') => {
                let flags = self.keyboard.flags();
                self.answer(format_args!("\x1b[?{flags}u"));
            }
            (b">", b'u') => self.keyboard.push(csi.number(0, 0) as u8),
            (b"<", b'u') => self.keyboard.pop(count),
            (b"=", b'u') => self
                .keyboard
                .change(csi.number(0, 0) as u8, csi.number(1, 1)),
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn osc(&mut self, text: &[u8], end: &str) {
        let mut parts = text.split(|byte| *byte == b';');
        let dynamic = [Slot::Foreground, Slot::Background, Slot::Cursor];
        match parts.next().unwrap_or_default() {
            b"0" | b"2" => {
                // A title can have a `;` too.
                if let Some(title) = text.get(2..) {
                    let title = String::from_utf8_lossy(title);
                    let title = title.chars().filter(|letter| !letter.is_control());
                    self.title.set(title.take(LONGEST_TITLE).collect());
                }
            }
            b"4" => {
                // Enough for all of them. More would only be a flood of answers.
                for _ in 0..=u8::MAX {
                    let (Some(index), Some(colour)) = (parts.next(), parts.next()) else {
                        break;
                    };
                    if let Some(index) = number(index) {
                        self.colour(Slot::Index(index), colour, end);
                    }
                }
            }
            first @ (b"10" | b"11" | b"12") => {
                // More colours are for the ones after it.
                let slots = &dynamic[usize::from(first[1] - b'0')..];
                for (slot, colour) in slots.iter().zip(parts) {
                    self.colour(*slot, colour, end);
                }
            }
            b"104" if matches!(text, b"104" | b"104;") => {
                (0..=u8::MAX).for_each(|index| self.colours.set(Slot::Index(index), None));
            }
            b"104" => parts
                .filter_map(number)
                .for_each(|index| self.colours.set(Slot::Index(index), None)),
            last @ (b"110" | b"111" | b"112") => {
                self.colours.set(dynamic[usize::from(last[2] - b'0')], None);
            }
            b"50" => {
                let shape = match text {
                    b"50;CursorShape=0" => Shape::Block,
                    b"50;CursorShape=1" => Shape::Beam,
                    b"50;CursorShape=2" => Shape::Underline,
                    _ => return,
                };
                self.caret.get_or_insert_default().shape = shape;
            }
            b"52" => {
                let (Some(kind), Some(text)) = (parts.next(), parts.next()) else {
                    return;
                };
                if matches!(kind.first(), None | Some(b'c' | b'p' | b's'))
                    && let Ok(text) = BASE64.decode(text)
                    && let Ok(text) = String::from_utf8(text)
                {
                    self.copied = Some(text);
                }
            }
            b"7501" => match text.get(5..).map(str::from_utf8) {
                Some(Ok("?")) => self.answer(format_args!("\x1b]7501;{SUPPORTED}{end}")),
                Some(Ok(text)) => {
                    if let Some(report) = Report::parse(text) {
                        self.report = Some(report);
                    }
                }
                Some(Err(_)) | None => {}
            },
            _ => {}
        }
    }
}

/// How an answer says that a mode is unknown, on or off.
fn mode_number(on: Option<bool>) -> u8 {
    match on {
        None => 0,
        Some(true) => 1,
        Some(false) => 2,
    }
}
