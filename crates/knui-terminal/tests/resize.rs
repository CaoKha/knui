//! What stays the same when a terminal gets another size: the whole lines, however they are wrapped, and
//! where the cursor and other places are in them.
//!
//! `KNUI_SCREENS=100000 cargo test --release -p knui-terminal --test resize` tries more of them.

mod alacritty;

use alacritty_terminal::Term;
use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::Line;
use alacritty_terminal::term::Config;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::Processor;
use fastrand::Rng;
use knui_terminal::{Colour, LineId, Size, Style, Terminal, Text, Theme};

use alacritty::Dimension;

const HISTORY: usize = 40;

/// The cells of a line, however many rows it takes. The second half of a wide character is empty.
type Whole = Vec<(String, Style)>;

/// A cell that is `None` is blank.
type Cell = (Option<String>, Style);

/// Everything that a terminal remembers.
#[derive(Debug, Default)]
struct Page {
    lines: Vec<Whole>,
    /// Which line each row belongs to, and how many of its cells are before it.
    rows: Vec<(usize, usize)>,
    cursor: (usize, usize),
    /// The cursor is in the last column. It can be on that letter or right after it, which looks the same.
    at_end: bool,
}

fn text_of(line: &Whole) -> String {
    line.iter().map(|(text, _)| text.as_str()).collect()
}

impl std::fmt::Display for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "{} rows, cursor {:?}", self.rows.len(), self.cursor)?;
        let mut lines = self.lines.iter().enumerate();
        lines.try_for_each(|(at, line)| writeln!(f, "{at:3} {}", text_of(line)))
    }
}

impl Page {
    /// From rows of cells, where `None` is blank, and whether each wraps. The cursor is a row and a column.
    fn new(rows: impl Iterator<Item = (Vec<Cell>, bool)>, cursor: (usize, usize)) -> Self {
        let mut page = Self::default();
        let mut line: Vec<Cell> = Vec::new();
        for (mut row, wraps) in rows {
            page.at_end = cursor.1 + 1 == row.len();
            page.rows.push((page.lines.len(), line.len()));
            if wraps && matches!(row.last(), Some((None, _))) {
                // The wide character after it didn't fit.
                row.pop();
            }
            line.append(&mut row);
            if !wraps {
                page.finish(&mut line);
            }
        }
        page.finish(&mut line);
        while page.lines.last().is_some_and(Vec::is_empty) {
            page.lines.pop();
        }
        page.cursor = page.place(cursor);
        page.lines
            .resize(page.lines.len().max(page.cursor.0 + 1), Whole::new());
        page
    }

    fn finish(&mut self, line: &mut Vec<Cell>) {
        let text = line
            .iter()
            .rposition(|(cell, _)| cell.is_some())
            .map_or(0, |at| at + 1);
        let cells = line.drain(..).take(text);
        self.lines.push(
            cells
                .map(|(cell, style)| (cell.unwrap_or(" ".into()), style))
                .collect(),
        );
    }

    /// The line and the offset in it for a row and a column.
    fn place(&self, (row, column): (usize, usize)) -> (usize, usize) {
        let (line, offset) = self.rows[row];
        (line, offset + column)
    }

    fn of(terminal: &Terminal) -> Self {
        let (first, top) = (terminal.first(), terminal.top());
        let end = top.number + u64::from(terminal.size().rows());
        let rows = (first.number..end).map(|number| {
            let id = LineId { number, ..top };
            let line = terminal.line(id).expect("it is remembered");
            let mut cells = Vec::new();
            for letter in line.letters() {
                let text = match letter.text {
                    Text::Blank => None,
                    Text::Letter(letter) => Some(letter.to_string()),
                    Text::Cluster(text) => Some(text.to_owned()),
                };
                cells.push((text, letter.style));
                let half = (Some(String::new()), letter.style);
                cells.extend((1..letter.width).map(|_| half.clone()));
            }
            assert_eq!(cells.len(), usize::from(terminal.size().columns()));
            (cells, line.wraps())
        });
        let (id, column) = terminal.cursor();
        Self::new(rows, ((id.number - first.number) as usize, column.into()))
    }

    fn of_alacritty(term: &Term<VoidListener>) -> Self {
        let grid = term.grid();
        let history = grid.history_size();
        let rows = (0..history + grid.screen_lines()).map(|row| {
            let cells = &grid[Line(row as i32 - history as i32)][..];
            let wraps = cells
                .last()
                .is_some_and(|cell| cell.flags.contains(Flags::WRAPLINE));
            let cells = cells.iter().map(|cell| {
                let text = match cell.c {
                    _ if cell.flags.contains(Flags::WIDE_CHAR_SPACER) => Some(String::new()),
                    _ if cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) => None,
                    letter => Some(String::from_iter(
                        std::iter::once(&letter).chain(cell.zerowidth().unwrap_or_default()),
                    )),
                };
                // Only the text is compared.
                (text, Style::default())
            });
            (cells.collect(), wraps)
        });
        let point = grid.cursor.point;
        Self::new(rows, (history + point.line.0 as usize, point.column.0))
    }

    /// What is wrong if this comes from `before`. Its history can be too short for all lines, and its
    /// screen too small for what is below the cursor.
    fn is_wrong(&self, before: &Self, full: bool) -> Option<String> {
        let ((line, offset), (old_line, old_offset)) = (self.cursor, before.cursor);
        let Some(missing) = old_line.checked_sub(line) else {
            return Some("there are more lines above the cursor".into());
        };
        if missing > 0 && !full {
            return Some(format!("{missing} lines are missing"));
        }
        for (at, new) in self.lines.iter().enumerate() {
            let Some(old) = before.lines.get(at + missing) else {
                return Some(format!("line {at} is new"));
            };
            let cut_start = at == 0 && full && old.ends_with(new);
            let cut_end = at + 1 == self.lines.len() && at >= line && old.starts_with(new);
            // One line can be longer than all that is remembered.
            let cut_both = at == 0
                && full
                && self.lines.len() == 1
                && old.windows(new.len().max(1)).any(|part| part == new);
            if old != new && !cut_start && !cut_end && !cut_both {
                let same = new.iter().zip(old).take_while(|(new, old)| new == old);
                let same = same.count();
                let from = same.saturating_sub(3);
                return Some(format!(
                    "line {at} is another one after {same} cells: {:?}, now {:?}",
                    &old[from..old.len().min(from + 9)],
                    &new[from..new.len().min(from + 9)],
                ));
            }
        }
        // After the text it comes closer if the terminal is too narrow.
        let text = before.lines[old_line].len();
        if old_offset > text && (text..old_offset).contains(&(offset + usize::from(self.at_end))) {
            return None;
        }
        let near = |a: usize, b: usize, last: bool| a == b || last && a + 1 == b;
        // The start of its line can be forgotten.
        let same = near(offset, old_offset, self.at_end)
            || near(old_offset, offset, before.at_end)
            || line == 0 && full && offset < old_offset;
        (!same).then(|| format!("the cursor was at {old_offset} and is at {offset}"))
    }
}

/// Text with colours, that also goes back and writes over itself. Both terminals show the same for it.
fn text(rng: &mut Rng, size: Size) -> String {
    const WIDE: [char; 7] = ['日', '本', '語', '한', '👍', '漢', '\u{301}'];
    let mut text = String::new();
    for _ in 0..rng.usize(1..40) {
        match rng.u8(..12) {
            0..5 => {
                let wide = rng.u8(..3) == 0;
                for _ in 0..rng.usize(1..50) {
                    text.push(match rng.u8(..6) {
                        0 => ' ',
                        1..4 if wide => WIDE[rng.usize(..WIDE.len())],
                        _ => rng.char('!'..='~'),
                    });
                }
            }
            5..9 => text.push_str("\r\n"),
            9 => text.push_str(&format!("\x1b[{}m", rng.u8(30..48))),
            10 => text.push_str(["\x1b[K", "\t", "\x1b[1m", "\x1b[m"][rng.usize(..4)]),
            _ => text.push_str(&format!("\x1b[{}G", rng.u16(1..=size.columns()))),
        }
    }
    text
}

fn size(rng: &mut Rng) -> Size {
    Size::new(rng.u16(2..40), rng.u16(1..12))
}

fn write(terminal: &mut Terminal, text: &str) {
    assert!(terminal.write(text.as_bytes()).is_empty());
}

fn screens() -> u64 {
    let screens = std::env::var("KNUI_SCREENS").ok();
    screens.and_then(|text| text.parse().ok()).unwrap_or(3000)
}

#[test]
fn whole_lines_and_places_stay() {
    for seed in 0..screens() {
        let mut rng = Rng::with_seed(seed);
        let mut now = size(&mut rng);
        // One block of the history has 256 lines.
        let history = [0, 1, 40, 40, 40, 255, 256, 257, 512][rng.usize(..9)];
        let mut terminal = Terminal::new(now, history, Theme::default());
        for _ in 0..8 {
            let mut text = text(&mut rng, now);
            if rng.u8(..4) == 0 {
                let (row, column) = (rng.u16(1..=now.rows()), rng.u16(1..=now.columns()));
                text.push_str(&format!("\x1b[{row};{column}H"));
            }
            write(&mut terminal, &text);
            let (before, first) = (Page::of(&terminal), terminal.first());
            let rows = terminal.top().number - first.number + u64::from(now.rows());
            let (row, column) = (rng.u64(..rows), rng.u16(..now.columns()));
            let mut place = (first, column);
            place.0.number += row;
            let old_place = before.place((row as usize, column.into()));
            // The program can be on the other screen meanwhile.
            let other = rng.u8(..4) == 0;
            let new = size(&mut rng);
            if other {
                write(&mut terminal, "\x1b[?1049h\x1b[Hother");
                terminal.resize(new, &mut []);
                write(&mut terminal, "\x1b[?1049l");
            } else {
                terminal.resize(new, std::slice::from_mut(&mut place));
            }
            let after = Page::of(&terminal);
            let (first, top) = (terminal.first(), terminal.top());
            let full = top.number - first.number == history as u64;
            assert!(top.number - first.number <= history as u64);
            let wrong = after.is_wrong(&before, full);
            assert!(
                wrong.is_none(),
                "seed {seed}, from {now:?} to {new:?}, other {other}, full {full}\n{}\nbefore {before}\nafter {after}",
                wrong.unwrap_or_default(),
            );
            assert_eq!(terminal.size(), new);
            now = new;

            let letter = |page: &Page, (line, offset): (usize, usize)| {
                page.lines
                    .get(line)
                    .and_then(|line| line.get(offset))
                    .cloned()
            };
            let missing = before.cursor.0 - after.cursor.0;
            // Not if the line or its start is forgotten, or it was below what the screen has now.
            let kept = old_place.0 > missing && old_place.0 - missing + 1 < after.lines.len();
            if !other
                && kept
                && let Some(old) = letter(&before, old_place)
            {
                let row = (place.0.number - first.number) as usize;
                let new_place = after.place((row, place.1.into()));
                assert_eq!(
                    new_place,
                    (old_place.0 - missing, old_place.1),
                    "seed {seed}"
                );
                assert_eq!(letter(&after, new_place), Some(old), "seed {seed}");
            }
        }
    }
}

/// Alacritty now and then moves the cursor to another letter, or adds a space where a wide character didn't
/// fit, also when something is written over that character. In all other cases both have the same.
#[test]
fn whole_lines_are_the_same_as_in_alacritty() {
    let (mut same, screens) = (0, screens());
    for seed in 0..screens {
        let mut rng = Rng::with_seed(seed);
        let (old, new) = (size(&mut rng), size(&mut rng));
        let text = text(&mut rng, old);
        let mut ours = Terminal::new(old, 1000, Theme::default());
        write(&mut ours, &text);
        let config = Config {
            scrolling_history: 1000,
            ..Config::default()
        };
        let mut theirs = Term::new(config, &Dimension(old), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut theirs, text.as_bytes());

        // It has spaces where nothing was written, and moves a cursor differently that is after the text.
        let normal = |page: Page| {
            let text = |line: &Whole| text_of(line).trim_end().to_owned();
            let mut lines: Vec<String> = page.lines.iter().map(text).collect();
            while lines.last().is_some_and(String::is_empty) {
                lines.pop();
            }
            let (line, offset) = page.cursor;
            let cells = &page.lines[line];
            let end = cells
                .iter()
                .rposition(|(cell, _)| cell != " ")
                .map_or(0, |at| at + 1);
            (lines, line, (offset + usize::from(page.at_end)).min(end))
        };
        let before = normal(Page::of_alacritty(&theirs));
        let kept = before == normal(Page::of(&ours));
        ours.resize(new, &mut []);
        theirs.resize(Dimension(new));
        let (ours, theirs) = (normal(Page::of(&ours)), normal(Page::of_alacritty(&theirs)));
        if kept && theirs == before {
            assert_eq!(ours, theirs, "seed {seed}, from {old:?} to {new:?}");
            same += 1;
        }
    }
    assert!(same > screens * 9 / 10);
}

/// All that is remembered, with a line where the screen starts.
fn show(terminal: &Terminal) -> String {
    let (first, top) = (terminal.first(), terminal.top());
    let mut shown = String::new();
    for number in first.number..top.number + u64::from(terminal.size().rows()) {
        if number == top.number {
            shown.push_str("--\n");
        }
        let line = terminal
            .line(LineId { number, ..top })
            .expect("it is remembered");
        let letters = line.letters().map(|letter| match letter.text {
            Text::Letter(letter) => letter,
            _ => ' ',
        });
        shown.push_str(letters.collect::<String>().trim_end());
        shown.push('\n');
    }
    shown
}

fn terminal(columns: u16, rows: u16, text: &str) -> Terminal {
    let mut terminal = Terminal::new(Size::new(columns, rows), HISTORY, Theme::default());
    write(&mut terminal, text);
    terminal
}

#[test]
fn a_full_screen_takes_lines_back_and_gives_them() {
    let mut terminal = terminal(10, 3, "one\r\ntwo\r\nthree\r\nfour");
    let (four, place) = (terminal.cursor().0, (terminal.first(), 1));
    assert_eq!(show(&terminal), "one\n--\ntwo\nthree\nfour\n");
    let mut places = [place];
    terminal.resize(Size::new(10, 2), &mut places);
    assert_eq!(show(&terminal), "one\ntwo\n--\nthree\nfour\n");
    terminal.resize(Size::new(10, 5), &mut places);
    assert_eq!(show(&terminal), "--\none\ntwo\nthree\nfour\n\n");
    // They are the same lines, for they have the same width.
    assert_eq!((terminal.cursor().0, places), (four, [place]));
}

#[test]
fn an_empty_end_is_used_first() {
    let mut terminal = terminal(10, 5, "old\r\n\x1b[2J\x1b[H$ a command");
    assert_eq!(show(&terminal), "old\n--\n$ a comman\nd\n\n\n\n");
    terminal.resize(Size::new(6, 4), &mut []);
    assert_eq!(show(&terminal), "old\n--\n$ a co\nmmand\n\n\n");
    // What was there before doesn't come back either.
    terminal.resize(Size::new(20, 9), &mut []);
    assert_eq!(show(&terminal), "old\n--\n$ a command\n\n\n\n\n\n\n\n\n");
}

#[test]
fn colours_after_the_text_never_take_another_line() {
    let mut terminal = terminal(10, 3, "\x1b[41mred\x1b[K\r\n\x1b[mnext");
    terminal.resize(Size::new(5, 3), &mut []);
    assert_eq!(show(&terminal), "--\nred\nnext\n\n");
    let line = terminal.line(terminal.top()).expect("it is on the screen");
    let red = Colour::Index(1);
    assert!(line.letters().all(|letter| letter.style.background == red));
}

#[test]
fn the_other_screen_is_only_cut() {
    let mut terminal = terminal(10, 3, "\x1b[?1049h0123456789\x1b[2;9H日\x1b[1;3H");
    terminal.resize(Size::new(9, 2), &mut []);
    assert_eq!(show(&terminal), "--\n012345678\n\n");
    assert_eq!(terminal.cursor(), (terminal.top(), 2));
}

#[test]
fn a_program_is_told_the_new_size_if_it_wants() {
    let mut terminal = terminal(10, 3, "\x1b[?2048h");
    terminal.take_answers();
    terminal.resize(Size::new(20, 4), &mut []);
    terminal.resize(Size::new(20, 4), &mut []);
    assert_eq!(terminal.take_answers(), b"\x1b[48;4;20;0;0t");
}

#[test]
fn the_history_can_be_cleared_and_has_a_limit() {
    let mut terminal = terminal(10, 3, &"line\r\n".repeat(1000));
    assert_eq!(
        terminal.top().number - terminal.first().number,
        HISTORY as u64
    );
    write(&mut terminal, "\x1b[3J");
    assert_eq!(
        (terminal.first(), show(&terminal).as_str()),
        (terminal.top(), "--\nline\nline\n\n")
    );
}

#[test]
fn a_row_that_was_erased_and_wraps_is_as_long_as_before_in_the_history() {
    // The cursor comes back to the end of a full row, which is empty by then.
    let mut terminal = terminal(10, 3, "0123456789\x1b7\x1b[2K\x1b8next");
    let before = Page::of(&terminal);
    write(&mut terminal, "\r\n\r\n\r\n");
    assert!(terminal.first() < terminal.top());
    assert_eq!(Page::of(&terminal).lines[0], before.lines[0]);
    assert_eq!(before.lines[0].len(), 14);
}

#[test]
fn any_number_of_resizes_is_fine() {
    for text in ["", "\x1b[?1049h"] {
        let mut terminal = terminal(150, 50, &format!("{text}{}", "e\u{301}".repeat(7499)));
        let before = Page::of(&terminal);
        for time in 0..700 {
            let other = Size::new(150 + time % 2, 50 + time / 2 % 2);
            terminal.resize(other, &mut []);
        }
        terminal.resize(Size::new(150, 50), &mut []);
        assert_eq!(Page::of(&terminal).lines.concat(), before.lines.concat());
    }
}

#[test]
fn more_marks_than_a_line_can_have_are_lost() {
    // The blocks of the history are of 256 lines, and these get as wide as possible.
    let mut terminal = Terminal::new(Size::new(210, 50), 10_100, Theme::default());
    write(&mut terminal, &"e\u{301}".repeat(2_110_000));
    terminal.resize(Size::new(9000, 50), &mut []);
    let line = terminal.line(terminal.first()).expect("it is remembered");
    assert!(
        line.letters()
            .all(|letter| letter.text == Text::Cluster("e\u{301}"))
    );
    let line = terminal.line(terminal.top()).expect("it is on the screen");
    let first = line.letters().next().expect("it has letters");
    assert!(matches!(
        first.text,
        Text::Letter('e') | Text::Cluster("e\u{301}")
    ));
}

#[test]
fn places_below_the_text_stay_there() {
    for new in [Size::new(20, 12), Size::new(25, 10), Size::new(25, 9)] {
        let mut terminal = terminal(20, 10, "hello world\r\n$ ls\x1b[8;5H\x1b7\x1b[2;5H");
        let top = terminal.top();
        let place = |top: LineId, row, column| {
            let number = top.number + row;
            (LineId { number, ..top }, column)
        };
        let mut places = [place(top, 1, 3), place(top, 6, 0)];
        terminal.resize(new, &mut places);
        let top = terminal.top();
        assert_eq!(places, [place(top, 1, 3), place(top, 6, 0)]);
        write(&mut terminal, "\x1b8");
        assert_eq!(terminal.cursor(), place(top, 7, 4));
    }
}

#[test]
fn lost_places_go_to_the_nearest_end() {
    let mut terminal = terminal(4, 2, "abcdefgh");
    let mut places = [(terminal.first(), 2), (terminal.cursor().0, 1)];
    let before = terminal.first().number;
    terminal.resize(Size::new(2, 1), &mut places);
    assert_eq!(show(&terminal), "ab\ncd\nef\n--\ngh\n");
    assert!(places[0].0.number > before + 1 && places[0].1 == 0);
    let old = places[0];
    write(&mut terminal, "\x1b[3J");
    let mut places = [old, places[1]];
    terminal.resize(Size::new(3, 1), &mut places);
    assert_eq!(places, [(terminal.first(), 0), (terminal.first(), 1)]);
}

/// Alacritty joins them.
#[test]
fn text_after_a_line_that_was_cut_is_not_part_of_it() {
    let mut terminal = terminal(10, 4, "$\r\n0123456789abcdefghij\x1b[H");
    terminal.resize(Size::new(10, 2), &mut []);
    write(&mut terminal, "\x1b[2;1H\r\nnext");
    terminal.resize(Size::new(30, 2), &mut []);
    assert_eq!(show(&terminal), "$\n--\n0123456789\nnext\n");
}

#[test]
fn a_cursor_far_after_the_text_stays_in_its_row() {
    let mut terminal = terminal(30, 4, "abc\x1b[20G");
    terminal.resize(Size::new(10, 4), &mut []);
    write(&mut terminal, "x");
    assert_eq!(show(&terminal), "--\nabc      x\n\n\n\n");
}

#[test]
fn a_colour_has_no_hole_where_a_wide_character_does_not_fit() {
    let mut terminal = terminal(10, 3, "\x1b[41mabcd日本");
    terminal.resize(Size::new(5, 3), &mut []);
    let line = terminal.line(terminal.top()).expect("it is on the screen");
    let red = Colour::Index(1);
    assert!(line.letters().all(|letter| letter.style.background == red));
}

/// Growing takes lines back from the history, where a reader thinks that they never change.
#[test]
fn a_line_that_comes_back_and_changes_is_told() {
    let mut terminal = terminal(10, 3, "a\r\nb\r\nc\r\nd\r\ne");
    let a = terminal.first();
    terminal.take_changes();
    terminal.resize(Size::new(10, 5), &mut []);
    write(&mut terminal, "\x1b[HNEW\x1b[5;1H\r\n\r\n");
    let changes = terminal.take_changes();
    assert_eq!(
        (changes.from, show(&terminal).lines().next()),
        (a, Some("NEW"))
    );
}
