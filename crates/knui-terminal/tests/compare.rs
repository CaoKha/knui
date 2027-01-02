//! The same random commands for this terminal and for Alacritty's. After each one, both must have the same
//! cells, cursor, modes, colours and answers. Where this one is different on purpose, the commands here
//! leave it out, and `differences.rs` has a test with the reason.
//!
//! `KNUI_COMMANDS=5000000 cargo test --release -p knui-terminal --test compare` runs more of them.

mod alacritty;

use std::collections::HashMap;

use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags};
use fastrand::Rng;
use knui_terminal::{LineId, Size, Style, Terminal, Text, Theme};

use alacritty::{Alacritty, answers, difference, write};

/// How many commands each terminal gets.
const LENGTH: usize = 300;
/// How many lines each of them remembers.
const HISTORY: usize = 25;

/// What a reader knows that only looks at the lines that changed.
#[derive(Default)]
struct Reader(HashMap<LineId, Copied>);

/// Whether the line wraps, and its letters.
type Copied = (bool, Vec<(u16, String, Style)>);

impl Reader {
    fn read(terminal: &Terminal, id: LineId) -> Copied {
        let line = terminal.line(id).expect("it is on the screen");
        let letters = line.letters().map(|letter| {
            let text = match letter.text {
                Text::Blank => String::new(),
                Text::Letter(letter) => letter.into(),
                Text::Cluster(text) => text.into(),
            };
            (letter.column, text, letter.style)
        });
        (line.wraps(), letters.collect())
    }

    fn follow(&mut self, terminal: &mut Terminal) {
        let changes = terminal.take_changes();
        let (first, top) = (terminal.first(), terminal.top());
        let line = |number| LineId { number, ..top };
        let from = changes.from.number.max(first.number);
        let lines = changes.lines.into_iter().filter(|line| *line >= first);
        for id in (from..top.number).map(line).chain(lines) {
            self.0.insert(id, Self::read(terminal, id));
        }
        for number in first.number..top.number + u64::from(terminal.size().rows()) {
            let id = line(number);
            let line = Self::read(terminal, id);
            assert_eq!(self.0.get(&id), Some(&line), "{id:?}");
        }
    }
}

fn number(rng: &mut Rng, size: Size) -> String {
    let near = size.columns().max(size.rows()) + 3;
    match rng.u8(..20) {
        0..3 => String::new(),
        3 => "0".into(),
        4 => rng.u32(..100_000).to_string(),
        _ => rng.u16(1..near).to_string(),
    }
}

fn text(rng: &mut Rng) -> String {
    const LETTERS: &str =
        "日本語한글漢字éßñ─│┌█▒👍🦀✻…·→\u{301}\u{308}\u{200d}\u{fe0f}\u{ad}ａ１ｱﾊ\u{fffd}";
    let other: Vec<char> = LETTERS.chars().collect();
    let wide = rng.u8(..3) == 0;
    let letters = (0..rng.usize(1..30)).map(|_| match rng.u8(..10) {
        0..5 if wide => other[rng.usize(..other.len())],
        5 if wide => rng.char('\u{a0}'..='\u{ffff}'),
        6 => ' ',
        _ => rng.char('!'..='~'),
    });
    letters.collect()
}

/// Text with bytes and characters that don't belong there.
fn bad_text(rng: &mut Rng) -> Vec<u8> {
    let mut all = Vec::new();
    for _ in 0..rng.usize(1..8) {
        match rng.u8(..5) {
            0 => all.push(rng.u8(0x80..)),
            1 => all.extend(rng.char('\u{80}'..='\u{9f}').to_string().bytes()),
            2 => all.extend(&"👍".as_bytes()[..rng.usize(1..4)]),
            3 => all.extend(&"語".as_bytes()[rng.usize(..3)..]),
            _ => all.push(b'a'),
        }
    }
    // Shows a character that isn't complete, so that the next command is chosen for the right cursor.
    all.extend(if rng.bool() { &b"\0"[..] } else { b"\x1b[1m" });
    all
}

fn look(rng: &mut Rng) -> String {
    let piece = |rng: &mut Rng| {
        let (a, b, c) = (rng.u8(..), rng.u8(..), rng.u8(..));
        let kind = [38, 48, 58][rng.usize(..3)];
        match rng.u8(..12) {
            0 => String::new(),
            1 => format!("{kind};5;{a}"),
            2 => format!("{kind};2;{a};{b};{c}"),
            3 => format!("{kind}:2:{a}:{b}:{c}"),
            4 => format!("{kind}:2::{a}:{b}:{c}"),
            5 => format!("{kind}:5:{a}"),
            6 => format!("4:{}", rng.u8(..7)),
            7 => format!("{kind};{a}"),
            _ => rng.u8(..110).to_string(),
        }
    };
    let pieces: Vec<String> = (0..rng.usize(1..4)).map(|_| piece(rng)).collect();
    format!("\x1b[{}m", pieces.join(";"))
}

fn osc(rng: &mut Rng) -> String {
    let (a, b) = (rng.u8(..), rng.u8(..));
    let text = match rng.u8(..13) {
        0 => format!("4;{a};#{b:02x}00ff"),
        1 => format!("4;{a};rgb:{b:x}/0/ff;{b};rgb:1/2/3"),
        2 => format!("{};#0000{a:02x}", 10 + a % 3),
        3 => format!("10;#{a:02x}{b:02x}00;#{b:02x}{b:02x}00"),
        4 => format!("104;{a}"),
        5 => "104".into(),
        6 => format!("{}", 110 + a % 3),
        7 => "52;c;aGVsbG8=".into(),
        8 => format!("50;CursorShape={}", a % 4),
        9 => format!("4;{a};?;{b};?"),
        10 => format!("{};?", 10 + a % 3),
        11 => "10;?;?;?".into(),
        _ => "0;a title; with more".into(),
    };
    let end = if a % 2 == 0 { "\x07" } else { "\x1b\\" };
    format!("\x1b]{text}{end}")
}

/// The next command, or `None` for one that Alacritty is known to do differently.
fn command(rng: &mut Rng, size: Size, theirs: &Alacritty, margins: &mut bool) -> Option<String> {
    let (n, m) = (number(rng, size), number(rng, size));
    let (row, column, full) = theirs.cursor();
    let origin = theirs.has(TermMode::ORIGIN);
    let count: usize = n.parse().unwrap_or(1).max(1);
    Some(match rng.u8(..64) {
        0..14 => {
            let text = text(rng);
            if theirs.has(TermMode::INSERT) && (!text.is_ascii() || theirs.has_wide()) {
                return None;
            }
            text
        }
        14..20 => look(rng),
        20..24 => "\r\n".into(),
        24 => ["\r", "\n", "\x0b", "\x0c", "\x07"][rng.usize(..5)].into(),
        25 => ["\x08", "\x0e", "\x0f", "\0"][rng.usize(..4)].into(),
        26 => "\t".into(),
        27..31 => format!("\x1b[{n};{m}H"),
        31..36 => {
            let last = char::from(*rng.choice(b"ABCDEFGade`f")?);
            // In origin mode Alacritty adds the start of the region again.
            if (origin && "ABEFGe`".contains(last)) || (*margins && "ABEF".contains(last)) {
                return None;
            }
            format!("\x1b[{n}{last}")
        }
        36..39 => {
            let what = rng.u8(..4);
            // Alacritty leaves the first line.
            if what == 1 && row == 1 {
                return None;
            }
            // Alacritty then remembers an empty line.
            if what == 2 && theirs.history() == 0 && theirs.is_empty() {
                return None;
            }
            format!("\x1b[{what}J")
        }
        39..43 => format!("\x1b[{}K", rng.u8(..3)),
        43..48 => {
            let last = char::from(*rng.choice(b"X@PLMST")?);
            // Alacritty also erases left of the cursor, or joins halves of two characters.
            let cells = theirs.row(row as isize);
            let half = |cell: &Cell| cell.flags.contains(Flags::WIDE_CHAR_SPACER);
            let joins = half(&cells[column]) && cells.get(column + count).is_some_and(half);
            if last == 'P' && (column + count > cells.len() || joins) {
                return None;
            }
            format!("\x1b[{n}{last}")
        }
        48 if theirs.has(TermMode::INSERT) => return None,
        48 if rng.u8(..4) == 0 => format!("\x1b[{}b", rng.u16(..5000)),
        48 => format!("\x1b[{}b", rng.u8(..40)),
        49 | 50 => {
            let (end, rows) = (m.parse().unwrap_or(0), usize::from(size.rows()));
            // Alacritty then has a region with one row or none.
            if count >= rows && end > rows {
                return None;
            }
            let param = |text: &str| -> u16 {
                text.bytes().fold(0_u16, |value, byte| {
                    value
                        .saturating_mul(10)
                        .saturating_add((byte - b'0').into())
                })
            };
            let top = param(&n);
            let start = usize::from(if top == 0 { 1 } else { top }) - 1;
            let bottom = param(&m);
            let end = usize::from(if bottom == 0 { u16::MAX } else { bottom }).min(rows);
            if start + 1 < end {
                *margins = start != 0 || end != rows;
            }
            format!("\x1b[{n};{m}r")
        }
        51 | 52 => {
            // Alacritty doesn't go to the first column for 3 if there is one row.
            let width = if size.rows() == 1 { 1 } else { 3 };
            let modes = [
                1, width, 6, 7, 7, 7, 12, 25, 1000, 1002, 1003, 1004, 1005, 1006, 1007, 1049, 1049,
                2004, 999,
            ];
            let on = if rng.u8(..3) > 0 { 'h' } else { 'l' };
            let (a, b) = (rng.choice(modes)?, rng.choice(modes)?);
            if a == 3 || b == 3 {
                *margins = false;
            }
            format!("\x1b[?{a};{b}{on}")
        }
        53 => format!("\x1b[4{}", if rng.bool() { 'h' } else { 'l' }),
        54 => rng
            .choice(["\x1b(0", "\x1b(B", "\x1b)0", "\x1b*0", "\x1b)B"])?
            .into(),
        55 => rng.choice(["\x1bD", "\x1bE", "\x1bM", "\x1bH"])?.into(),
        56 => rng.choice(["\x1b7", "\x1b8", "\x1b[s", "\x1b[u"])?.into(),
        57 => {
            let last = char::from(*rng.choice(b"IZ")?);
            // Alacritty goes back, but still thinks that the line is full.
            if last == 'Z' && full {
                return None;
            }
            format!("\x1b[{n}{last}")
        }
        58 => rng
            .choice([
                "\x1b[g", "\x1b[3g", "\x1b[ q", "\x1b[3 q", "\x1b[6 q", "\x1b[2 q",
            ])?
            .into(),
        59 => osc(rng),
        60 => {
            let mode = rng.choice([
                1, 3, 6, 7, 12, 25, 1000, 1002, 1003, 1004, 1005, 1006, 1007, 1049, 2004, 9,
            ])?;
            match rng.u8(..7) {
                // Alacritty also says the row of the whole screen in origin mode.
                0 if !origin => "\x1b[6n".into(),
                0 => return None,
                1 => "\x1b[5n\x1b[c\x1b[>c\x1bZ\x1b[18t".into(),
                2 => "\x1b[4$p\x1b[5$p".into(),
                _ => format!("\x1b[?{mode}$p"),
            }
        }
        61 => match rng.u8(..4) {
            0 => format!("\x1b[>{}u", rng.u8(..2)),
            1 => format!("\x1b[<{}u", rng.u8(..3)),
            2 => "\x1b[?u".into(),
            _ => rng.choice(["\x1b=", "\x1b>"])?.into(),
        },
        // Some of these end early, and the rest is text.
        62 if theirs.has(TermMode::INSERT) => return None,
        62 => {
            let start = rng.choice([
                "\x1b[",
                "\x1b[?",
                "\x1b[>",
                "\x1b[!",
                "\x1b#",
                "\x1bP1;2q",
                "\x1b_Ga=1;",
            ])?;
            let last = rng.choice(["y", "~", "|", "\x18", "\x1b\\", "1?2z", "\x1b[1\r2C"])?;
            let end = if start.starts_with("\x1b[") || start == "\x1b#" {
                ""
            } else {
                "\x1b\\"
            };
            format!("{start}{n}{last}{end}")
        }
        _ => match rng.u8(..20) {
            0 => {
                *margins = false;
                "\x1bc".into()
            }
            1 => "\x1b#8".into(),
            _ => return None,
        },
    })
}

fn compare(seed: u64) {
    let mut rng = Rng::with_seed(seed);
    let size = Size::new(rng.u16(2..40), rng.u16(1..12));
    let (mut ours, mut theirs) = (
        Terminal::new(size, HISTORY, Theme::default()),
        Alacritty::new(size, HISTORY),
    );
    let (mut reader, mut all) = (Reader::default(), Vec::new());
    let mut margins = false;
    for _ in 0..LENGTH {
        let command = match rng.u8(..40) {
            0 if theirs.has(TermMode::INSERT) => None,
            0 => Some(bad_text(&mut rng)),
            _ => command(&mut rng, size, &theirs, &mut margins).map(String::into_bytes),
        };
        let Some(command) = command else {
            continue;
        };
        all.extend_from_slice(&command);
        write(&mut ours, &command);
        theirs.write(&command);
        let answers = (answers(&mut ours), ours.take_copied());
        let (difference, their_answers) = (difference(&ours, &theirs), theirs.answers());
        assert!(
            difference.is_none() && answers == their_answers,
            "seed {seed}, {size:?}, after {:?}\n{}\nanswers: ours {answers:?}, theirs {their_answers:?}\nlast commands: {:?}",
            String::from_utf8_lossy(&command),
            difference.unwrap_or_default(),
            String::from_utf8_lossy(&all[all.len().saturating_sub(300)..]),
        );
        if rng.u8(..10) == 0 {
            reader.follow(&mut ours);
        }
    }
    // The same bytes, cut anywhere, by a terminal that is saved in between.
    let mut cut = Terminal::new(size, HISTORY, Theme::default());
    let mut rest = all.as_slice();
    while !rest.is_empty() {
        let (now, later) = rest.split_at(rng.usize(1..=rest.len().min(50)));
        write(&mut cut, now);
        if rng.u8(..20) == 0 {
            let saved = postcard::to_stdvec(&cut).unwrap();
            cut = postcard::from_bytes(&saved).unwrap();
        }
        rest = later;
    }
    let difference = difference(&cut, &theirs);
    assert!(difference.is_none(), "seed {seed}, cut: {difference:?}");
}

#[test]
fn random_commands_do_the_same_as_in_alacritty() {
    let commands = std::env::var("KNUI_COMMANDS").ok();
    let commands: usize = commands
        .and_then(|text| text.parse().ok())
        .unwrap_or(300_000);
    let terminals = (commands / LENGTH) as u64;
    let threads = 4;
    std::thread::scope(|scope| {
        for thread in 0..threads {
            scope.spawn(move || {
                (thread..terminals)
                    .step_by(threads as usize)
                    .for_each(compare);
            });
        }
    });
}
