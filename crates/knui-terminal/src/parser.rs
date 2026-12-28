//! Splits what a program writes into text and commands, also when a piece ends in the middle of one.

use std::ops::ControlFlow;
use std::str;

use serde::{Deserialize, Serialize};

/// What the parser finds, in order.
pub(crate) trait Sink {
    /// Printable ASCII, at least one character.
    fn ascii(&mut self, text: &[u8]);
    /// Characters without control characters, except those above ASCII, which nothing uses.
    fn letters(&mut self, text: &str);
    fn control(&mut self, byte: u8);
    fn escape(&mut self, marks: &[u8], last: u8);
    /// Says whether to go on with the bytes after it.
    fn csi(&mut self, csi: &Csi) -> ControlFlow<()>;
    /// `end` is how it ended, for the answer to end the same way.
    fn osc(&mut self, text: &[u8], end: &str);
}

const ESCAPE: u8 = 0x1b;
const BELL: u8 = 0x07;
/// CAN and SUB, which end any sequence.
const CANCEL: [u8; 2] = [0x18, 0x1a];

/// What shows for bytes that aren't text.
const REPLACEMENT: &str = "\u{fffd}";

/// The longest OSC that is kept: text for the clipboard can be long.
const LONGEST_OSC: usize = 8 << 20;
/// How much of its buffer stays for the next one.
const USUAL_OSC: usize = 4 << 10;

/// The bytes before the last one that aren't numbers, such as `?` and `$`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
struct Marks {
    list: [u8; 2],
    len: usize,
    /// There were more, which no command has.
    too_many: bool,
}

impl Marks {
    fn push(&mut self, mark: u8) {
        match self.list.get_mut(self.len) {
            Some(place) => {
                *place = mark;
                self.len += 1;
            }
            None => self.too_many = true,
        }
    }

    fn list(&self) -> &[u8] {
        &self.list[..self.len]
    }
}

/// `ESC [`, numbers, and a last byte that says what to do.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Csi {
    pub(crate) last: u8,
    marks: Marks,
    numbers: [u16; Self::MOST],
    /// The one that is being read. The ones before it are complete.
    at: usize,
    /// Bit n: number n belongs to the one before it, after a `:`.
    joined: u32,
}

impl Csi {
    const MOST: usize = 32;

    pub(crate) fn marks(&self) -> &[u8] {
        self.marks.list()
    }

    /// Each number with the ones that belong to it. There is always one, which is 0 when none was sent.
    pub(crate) fn groups(&self) -> impl Iterator<Item = &[u16]> {
        let mut start = 0;
        std::iter::from_fn(move || {
            let first = start;
            (first <= self.at).then(|| {
                start = (first + 1..=self.at)
                    .find(|next| self.joined & (1 << next) == 0)
                    .unwrap_or(self.at + 1);
                &self.numbers[first..start]
            })
        })
    }

    /// The first number of a group, or `default` when it is missing or 0.
    pub(crate) fn number(&self, group: usize, default: u16) -> u16 {
        // Commands with `:` are rare, and then the slow way is fine.
        let number = match self.joined {
            0 if group <= self.at => self.numbers[group],
            0 => 0,
            _ => self.groups().nth(group).map_or(0, |group| group[0]),
        };
        if number == 0 { default } else { number }
    }

    /// Starts the next number. Fails when there are too many.
    fn next(&mut self, joined: bool) -> Option<()> {
        self.at = Some(self.at + 1).filter(|at| *at < Self::MOST)?;
        self.joined |= u32::from(joined) << self.at;
        self.numbers[self.at] = 0;
        Some(())
    }

    /// Makes it ready for the next one. Numbers after the first are cleared once they come.
    fn start(&mut self) {
        (self.marks, self.at, self.joined, self.numbers[0]) = (Marks::default(), 0, 0, 0);
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
enum State {
    #[default]
    Text,
    Escape,
    /// Right after `ESC [`, where `?` and such can be.
    CsiStart,
    Csi,
    /// One that makes no sense, until its end.
    CsiSkipped,
    Osc,
    /// One of the other strings, which nothing here reads.
    String,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Parser {
    state: State,
    marks: Marks,
    csi: Csi,
    osc: Vec<u8>,
    /// The start of a character whose other bytes haven't come yet.
    letter: [u8; 4],
    letter_len: usize,
}

impl Parser {
    /// Returns how many bytes it read: all, unless the sink stopped it.
    pub(crate) fn advance(&mut self, sink: &mut impl Sink, bytes: &[u8]) -> usize {
        let mut rest = bytes;
        while let [byte, after @ ..] = rest {
            rest = match self.state {
                State::Text => self.text(sink, rest),
                State::Csi => {
                    let (after, flow) = self.csi(sink, rest);
                    if flow.is_break() {
                        return bytes.len() - after.len();
                    }
                    after
                }
                State::Osc => self.osc(sink, rest),
                State::String => {
                    let end = rest.iter().position(|byte| ends_string(*byte));
                    let end = end.unwrap_or(rest.len());
                    self.anywhere(rest.get(end));
                    rest.get(end + 1..).unwrap_or_default()
                }
                State::Escape => {
                    self.escape(sink, *byte);
                    after
                }
                State::CsiStart => {
                    self.state = State::Csi;
                    match byte {
                        b'<'..=b'?' => {
                            self.csi.marks.push(*byte);
                            after
                        }
                        _ => rest,
                    }
                }
                State::CsiSkipped => {
                    match byte {
                        0x40..=0x7e => self.state = State::Text,
                        _ => self.inside(sink, *byte),
                    }
                    after
                }
            };
        }
        bytes.len()
    }

    fn text<'a>(&mut self, sink: &mut impl Sink, bytes: &'a [u8]) -> &'a [u8] {
        if self.letter_len > 0 {
            return self.finish_letter(sink, bytes);
        }
        let (text, rest) = bytes.split_at(printable(bytes));
        if !text.is_empty() {
            sink.ascii(text);
            return rest;
        }
        match bytes {
            [ESCAPE, rest @ ..] => {
                self.start_escape();
                rest
            }
            [byte @ ..0x20, rest @ ..] => {
                sink.control(*byte);
                rest
            }
            [0x7f, rest @ ..] => rest,
            _ => self.letters(sink, bytes),
        }
    }

    /// `bytes` starts with a character that isn't ASCII.
    fn letters<'a>(&mut self, sink: &mut impl Sink, bytes: &'a [u8]) -> &'a [u8] {
        let end = bytes.iter().position(u8::is_ascii_control);
        let (text, rest) = bytes.split_at(end.unwrap_or(bytes.len()));
        let mut chunks = text.utf8_chunks().peekable();
        while let Some(chunk) = chunks.next() {
            if !chunk.valid().is_empty() {
                sink.letters(chunk.valid());
            }
            let bad = chunk.invalid();
            let last = rest.is_empty() && chunks.peek().is_none();
            if last && str::from_utf8(bad).is_err_and(|error| error.error_len().is_none()) {
                self.letter[..bad.len()].copy_from_slice(bad);
                self.letter_len = bad.len();
            } else if !matches!(bad, [] | [..0xa0]) {
                // Alone the lower ones are control characters.
                sink.letters(REPLACEMENT);
            }
        }
        rest
    }

    fn finish_letter<'a>(&mut self, sink: &mut impl Sink, bytes: &'a [u8]) -> &'a [u8] {
        for (read, byte) in bytes.iter().enumerate() {
            self.letter[self.letter_len] = *byte;
            let error = match str::from_utf8(&self.letter[..=self.letter_len]) {
                Ok(text) => {
                    sink.letters(text);
                    self.letter_len = 0;
                    return &bytes[read + 1..];
                }
                Err(error) => error,
            };
            if error.error_len().is_some() {
                // This byte starts something else.
                sink.letters(REPLACEMENT);
                self.letter_len = 0;
                return &bytes[read..];
            }
            self.letter_len += 1;
        }
        &[]
    }

    fn start_escape(&mut self) {
        self.state = State::Escape;
        self.marks = Marks::default();
    }

    fn escape(&mut self, sink: &mut impl Sink, byte: u8) {
        self.state = match byte {
            b' '..=b'/' => {
                self.marks.push(byte);
                return;
            }
            b'[' if self.marks.len == 0 => {
                self.csi.start();
                State::CsiStart
            }
            b']' if self.marks.len == 0 => State::Osc,
            b'P' | b'X' | b'^' | b'_' if self.marks.len == 0 => State::String,
            b'0'..=b'~' => {
                if !self.marks.too_many {
                    sink.escape(self.marks.list(), byte);
                }
                State::Text
            }
            _ => return self.inside(sink, byte),
        };
    }

    fn csi<'a>(&mut self, sink: &mut impl Sink, bytes: &'a [u8]) -> (&'a [u8], ControlFlow<()>) {
        let csi = &mut self.csi;
        for (read, byte) in bytes.iter().enumerate() {
            let after = &bytes[read + 1..];
            // Numbers can't come after one of these.
            let closed = csi.marks.list().last().is_some_and(|mark| *mark < b'0');
            let good = match byte {
                b'0'..=b'9' if !closed => {
                    let number = &mut csi.numbers[csi.at];
                    *number = number
                        .saturating_mul(10)
                        .saturating_add((byte - b'0').into());
                    Some(())
                }
                b';' | b':' if !closed => csi.next(*byte == b':'),
                b'0'..=b'?' => None,
                b' '..=b'/' => {
                    csi.marks.push(*byte);
                    Some(())
                }
                b'@'..=b'~' => {
                    self.state = State::Text;
                    csi.last = *byte;
                    let flow = match csi.marks.too_many {
                        true => ControlFlow::Continue(()),
                        false => sink.csi(csi),
                    };
                    return (after, flow);
                }
                _ => {
                    self.inside(sink, *byte);
                    return (after, ControlFlow::Continue(()));
                }
            };
            if good.is_none() {
                self.state = State::CsiSkipped;
                return (after, ControlFlow::Continue(()));
            }
        }
        (&[], ControlFlow::Continue(()))
    }

    fn osc<'a>(&mut self, sink: &mut impl Sink, bytes: &'a [u8]) -> &'a [u8] {
        let ends = |byte: &u8| *byte == BELL || ends_string(*byte);
        let end = bytes.iter().position(ends);
        let text = &bytes[..end.unwrap_or(bytes.len())];
        if self.osc.len() <= LONGEST_OSC {
            self.osc.extend(text.iter().filter(|byte| **byte >= b' '));
        }
        let Some(end) = end else { return &[] };
        if self.osc.len() <= LONGEST_OSC && !CANCEL.contains(&bytes[end]) {
            let end = match bytes[end] {
                BELL => "\x07",
                _ => "\x1b\\",
            };
            sink.osc(&self.osc, end);
        }
        self.osc.clear();
        self.osc.shrink_to(USUAL_OSC);
        self.state = State::Text;
        self.anywhere(bytes.get(end));
        &bytes[end + 1..]
    }

    /// A byte that isn't part of the command it is in.
    fn inside(&mut self, sink: &mut impl Sink, byte: u8) {
        if ends_string(byte) {
            self.anywhere(Some(&byte));
        } else if byte < b' ' {
            sink.control(byte);
        }
    }

    /// The bytes that mean the same everywhere.
    fn anywhere(&mut self, byte: Option<&u8>) {
        match byte {
            Some(&ESCAPE) => self.start_escape(),
            Some(byte) if CANCEL.contains(byte) => self.state = State::Text,
            _ => {}
        }
    }
}

fn ends_string(byte: u8) -> bool {
    byte == ESCAPE || CANCEL.contains(&byte)
}

/// How many bytes at the start are printable ASCII.
fn printable(bytes: &[u8]) -> usize {
    let other = |byte: &u8| !matches!(byte, b' '..=b'~');
    // Without a way out inside a piece, the compiler checks its bytes together.
    let whole = |piece: &&[u8; 16]| !piece.iter().fold(false, |any, byte| any | other(byte));
    let (pieces, _) = bytes.as_chunks();
    let start = 16 * pieces.iter().take_while(whole).count();
    let rest = &bytes[start..];
    start + rest.iter().position(other).unwrap_or(rest.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Log(Vec<String>);

    impl Sink for Log {
        fn ascii(&mut self, text: &[u8]) {
            text.iter()
                .for_each(|byte| self.0.push(char::from(*byte).into()));
        }
        fn letters(&mut self, text: &str) {
            self.0.extend(text.chars().map(String::from));
        }
        fn control(&mut self, byte: u8) {
            self.0.push(format!("control {byte}"));
        }
        fn escape(&mut self, marks: &[u8], last: u8) {
            let marks = String::from_utf8_lossy(marks);
            self.0.push(format!("escape {marks}{}", char::from(last)));
        }
        fn csi(&mut self, csi: &Csi) -> ControlFlow<()> {
            let marks = String::from_utf8_lossy(csi.marks());
            let groups: Vec<_> = csi.groups().collect();
            let last = char::from(csi.last);
            self.0.push(format!("csi {marks}{groups:?}{last}"));
            match last {
                'z' => ControlFlow::Break(()),
                _ => ControlFlow::Continue(()),
            }
        }
        fn osc(&mut self, text: &[u8], _: &str) {
            self.0
                .push(format!("osc {}", String::from_utf8_lossy(text)));
        }
    }

    fn found(bytes: &[u8]) -> Vec<String> {
        let mut log = Log::default();
        Parser::default().advance(&mut log, bytes);
        log.0
    }

    #[test]
    fn finds_the_same_wherever_the_bytes_are_cut() {
        let bytes = "a日é\x1b[1;38:2::3m\x1b[?25h\x1b[ q\x1b(0\x1b]0;tïtle\x07b\x1b]52;c;\x1b\\\x1bPq1\x07\x1b\\\r\n\x1bM\x1b[1\n2H.";
        let whole = found(bytes.as_bytes());
        assert_eq!(
            whole,
            [
                "a",
                "日",
                "é",
                "csi [[1], [38, 2, 0, 3]]m",
                "csi ?[[25]]h",
                "csi  [[0]]q",
                "escape (0",
                "osc 0;tïtle",
                "b",
                "osc 52;c;",
                "escape \\",
                "escape \\",
                "control 13",
                "control 10",
                "escape M",
                "control 10",
                "csi [[12]]H",
                ".",
            ]
        );
        for cut in 0..bytes.len() {
            let (start, end) = bytes.as_bytes().split_at(cut);
            let (mut parser, mut log) = (Parser::default(), Log::default());
            parser.advance(&mut log, start);
            parser.advance(&mut log, end);
            assert_eq!(log.0, whole, "cut at {cut}");
        }
    }

    #[test]
    fn skips_what_makes_no_sense() {
        assert_eq!(found(b"\x1b[1?2ma"), ["a"]);
        assert_eq!(found(b"\x1b[!1pa"), ["a"]);
        assert_eq!(found(b"\x1b[   qa"), ["a"]);
        assert_eq!(found(b"\x1b[1\x18a\x1b]0;b\x1ac"), ["a", "c"]);
        assert_eq!(found(b"\x1b[1\x1b[2ma"), ["csi [[2]]m", "a"]);
        let numbers =
            |count: usize| found(format!("\x1b[{}m", "1;".repeat(count)).as_bytes()).len();
        assert_eq!((numbers(31), numbers(32)), (1, 0));
    }

    #[test]
    fn shows_bad_text_as_such() {
        assert_eq!(found(b"\xe6\x97a"), ["\u{fffd}", "a"]);
        assert_eq!(
            found(b"\xffa\xe6\x1b[m"),
            ["\u{fffd}", "a", "\u{fffd}", "csi [[0]]m"]
        );
        assert_eq!(found(b"\x90a\x9fb"), ["a", "b"]);
    }

    #[test]
    fn stops_where_the_sink_says() {
        let mut log = Log::default();
        assert_eq!(Parser::default().advance(&mut log, b"a\x1b[zb"), 4);
    }

    #[test]
    fn a_string_that_is_too_long_is_dropped() {
        let mut bytes = b"\x1b]52;c;".to_vec();
        bytes.resize(LONGEST_OSC + 100, b'a');
        bytes.extend(b"\x07b");
        assert_eq!(found(&bytes), ["b"]);
    }
}
