//! How fast this terminal and Alacritty's read text, the memory they need for it, and how long it takes to
//! change the width to 120, 60 and back to 160: `speed <ours|alacritty> <text>`, one at a time.
//! `for t in plain coloured code unicode redraw; do for e in ours alacritty; do speed $e $t; done; done`

use std::fmt::Write;
use std::time::Instant;

use alacritty_terminal::Term;
use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::Config;
use alacritty_terminal::vte::ansi::Processor;
use knui_terminal::{Size, Terminal, Theme};

const SIZE: Size = Size::new(160, 50);
/// Lines. Alacritty has as many without a setting.
const HISTORY: usize = 10_000;
const BYTES: usize = 60_000_000;
/// As much as one read of a terminal gives at most.
const PIECE: usize = 65536;

struct Dimension(Size);

impl Dimensions for Dimension {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
    fn screen_lines(&self) -> usize {
        self.0.rows().into()
    }
    fn columns(&self) -> usize {
        self.0.columns().into()
    }
}

fn text(kind: &str) -> String {
    let mut text = String::with_capacity(BYTES + 1000);
    let mut i = 0;
    while text.len() < BYTES {
        match kind {
            "plain" => writeln!(text, "{i:07} the quick brown fox jumps over the lazy dog, line after line....\r"),
            "coloured" => writeln!(text, "\x1b[3{}m{i:07}\x1b[0m the quick brown fox jumps over the lazy dog, line after line\r", i % 8),
            "code" => writeln!(text, "\x1b[38;2;198;160;246mlet\x1b[0m \x1b[38;2;138;173;244mvalue_{i}\x1b[0m = \x1b[38;2;245;169;127m{i}\x1b[0m; \x1b[3;38;2;128;135;162m// comment\x1b[0m\r"),
            "unicode" => writeln!(text, "{i:07} 日本語のテキスト ├── │ ✓ déjà vu 漢字かな交じり文 ─────────\r"),
            // An agent that draws a few lines again in place.
            "redraw" => write!(text, "\x1b[?2026h\x1b[{};1H\x1b[2K\x1b[38;5;{}m✻\x1b[0m Working… ({i}s · esc to interrupt)\x1b[{};1H\x1b[2K> \x1b[?2026l", 40 + i % 5, i % 256, 47),
            other => panic!("there is no text {other}"),
        }
        .expect("a String takes everything");
        i += 1;
    }
    text
}

/// In MB.
fn memory() -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("this is Linux");
    let mut lines = status.lines();
    let line = lines.find_map(|line| line.strip_prefix("VmRSS:"));
    let kilobytes = line.and_then(|line| line.trim().strip_suffix(" kB")?.parse().ok());
    kilobytes.map_or(0.0, |kilobytes: f64| kilobytes / 1e3)
}

fn milliseconds(work: impl FnOnce()) -> f64 {
    let start = Instant::now();
    work();
    start.elapsed().as_secs_f64() * 1e3
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [terminal, kind] = &arguments[..] else {
        panic!("speed <ours|alacritty> <plain|coloured|code|unicode|redraw>");
    };
    let text = text(kind);
    let pieces = text.as_bytes().chunks(PIECE);
    let before = memory();
    let widths = [120, 60, 160].map(|columns| Size::new(columns, SIZE.rows()));
    let (took, memory, resizes) = match terminal.as_str() {
        "ours" => {
            let mut terminal = Terminal::new(SIZE, HISTORY, Theme::default());
            let took = milliseconds(|| {
                for mut piece in pieces {
                    while !piece.is_empty() {
                        piece = terminal.write(piece);
                    }
                }
            });
            let resize = |size| milliseconds(|| terminal.resize(size, &mut []));
            (took, memory() - before, widths.map(resize))
        }
        "alacritty" => {
            let mut term = Term::new(Config::default(), &Dimension(SIZE), VoidListener);
            let mut parser: Processor = Processor::new();
            let took = milliseconds(|| pieces.for_each(|piece| parser.advance(&mut term, piece)));
            let resize = |size| milliseconds(|| term.resize(Dimension(size)));
            (took, memory() - before, widths.map(resize))
        }
        other => panic!("there is no terminal {other}"),
    };
    println!(
        "{kind:9} {terminal:10} {:5.0} MB/s {memory:4.1} MB, resized in {resizes:4.1?} ms",
        text.len() as f64 / 1e3 / took,
    );
}
