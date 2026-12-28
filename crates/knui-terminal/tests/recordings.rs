//! What real programs wrote, with the sizes they got meanwhile. `recordings/record.py` makes more of these.
//!
//! `KNUI_SHOW=htop cargo test --release -p knui-terminal --test recordings -- --nocapture` prints the screen
//! before each new size.

mod alacritty;

use std::path::Path;

use knui_terminal::{LineId, Size, Terminal, Text, Theme};

use alacritty::{Alacritty, LISTENS, NAME, answers, difference, difference_in_text, write};

const HISTORY: usize = 1000;

/// The sizes, each with what the program wrote until the next one.
fn parts(recording: &[u8]) -> Vec<(Size, &[u8])> {
    let mut parts = Vec::new();
    let mut rest = recording;
    while let Some((size, after)) = new_size(rest) {
        let end = (0..after.len())
            .find(|at| new_size(&after[*at..]).is_some())
            .unwrap_or(after.len());
        parts.push((size, &after[..end]));
        rest = &after[end..];
    }
    assert!(
        rest.is_empty() && !parts.is_empty(),
        "a recording starts with a size"
    );
    parts
}

/// `APC size=<columns>x<rows> ST`, and what comes after it.
fn new_size(bytes: &[u8]) -> Option<(Size, &[u8])> {
    let bytes = bytes.strip_prefix(b"\x1b_size=")?;
    let end = bytes.iter().position(|byte| *byte == b'\x1b')?;
    let (columns, rows) = str::from_utf8(&bytes[..end]).ok()?.split_once('x')?;
    let size = Size::new(columns.parse().ok()?, rows.parse().ok()?);
    Some((size, bytes[end..].strip_prefix(b"\x1b\\")?))
}

fn print(terminal: &Terminal) {
    let top = terminal.top();
    for row in 0..u64::from(terminal.size().rows()) {
        let id = LineId {
            number: top.number + row,
            ..top
        };
        let letters = terminal.line(id).expect("it is on the screen").letters();
        let text = letters.map(|letter| match letter.text {
            Text::Blank => " ".into(),
            Text::Letter(letter) => letter.to_string(),
            Text::Cluster(text) => text.to_owned(),
        });
        println!("|{}|", text.collect::<String>());
    }
}

/// How many pieces of a recording showed the same.
struct Replayed {
    compared: usize,
    /// In the middle of an update, which Alacritty shows once it is complete.
    held: usize,
}

fn replay(name: &str) -> Replayed {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/recordings");
    let recording = std::fs::read(folder.join(name)).expect("the recording is in the repository");
    let show = std::env::var("KNUI_SHOW").is_ok_and(|show| show == name);
    let parts = parts(&recording);
    let first = parts[0].0;
    let (mut ours, mut theirs) = (
        Terminal::new(first, HISTORY, Theme::default()),
        Alacritty::new(first, HISTORY),
    );
    let mut replayed = Replayed {
        compared: 0,
        held: 0,
    };
    let mut moved = false;
    for (size, bytes) in parts {
        assert!(
            !ours.modes().updating,
            "{name}: a new size in the middle of an update"
        );
        moved |= size != ours.size() && !ours.modes().alternate_screen;
        ours.resize(size, &mut []);
        theirs.resize(size);
        let mut rest = bytes;
        while !rest.is_empty() {
            // It stops at the end of each update.
            let piece = &rest[..rest.len().min(500)];
            let read = piece.len() - ours.write(piece).len();
            let at = bytes.len() - rest.len();
            theirs.write(&rest[..read]);
            rest = &rest[read..];
            if ours.modes().updating {
                replayed.held += 1;
                continue;
            }
            replayed.compared += 1;
            let difference = match moved {
                true => difference_in_text(&ours, &theirs),
                false => difference(&ours, &theirs),
            };
            assert!(
                difference.is_none(),
                "{name}, {size:?}, byte {at}: {difference:?}"
            );
            assert_eq!(
                answers(&mut ours),
                theirs.answers().0,
                "{name}, {size:?}, byte {at}"
            );
        }
        if show {
            print(&ours);
        }
    }
    replayed
}

/// For programs that hold back their drawing until it is complete.
fn replay_with_updates(name: &str) {
    let Replayed { compared, held } = replay(name);
    assert!(
        compared > 0 && held > 0,
        "{name}: {compared} compared, {held} held"
    );
}

#[test]
fn git_log() {
    replay("git-log");
}

#[test]
fn git_diff() {
    replay("git-diff");
}

#[test]
fn htop() {
    replay("htop");
}

#[test]
fn lazyvim() {
    replay_with_updates("lazyvim");
}

#[test]
fn claude_code() {
    replay("claude-code");
}

/// Without the other screen, so its lines go to the history.
#[test]
fn claude_code_inline() {
    replay_with_updates("claude-code-inline");
}

/// All that a program got for its questions, in order.
fn told(name: &str) -> String {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/recordings");
    let recording = std::fs::read(folder.join(name)).expect("the recording is in the repository");
    let parts = parts(&recording);
    let mut terminal = Terminal::new(parts[0].0, HISTORY, Theme::default());
    for (size, bytes) in parts {
        terminal.resize(size, &mut []);
        write(&mut terminal, bytes);
    }
    String::from_utf8(terminal.take_answers()).expect("answers are text")
}

const KIND: &str = "\x1b[?62;22;52c";

/// It asks whether anybody listens to its reports, and says nothing about what it is doing otherwise.
#[test]
fn claude_code_gets_its_answers() {
    let expected = [
        NAME,
        "\x1b[?0u",
        LISTENS,
        KIND,
        "\x1b[?2026;2$y",
        // The mouse in pixels, which there isn't.
        "\x1b[?1016;0$y",
        KIND,
    ];
    for name in ["claude-code", "claude-code-inline"] {
        assert_eq!(told(name), expected.concat(), "{name}");
    }
}

/// It looks at the background for whether to be dark, and `52` lets it use the clipboard.
#[test]
fn lazyvim_gets_its_answers() {
    let background = "\x1b]11;rgb:0000/0000/0000\x07\x1b[0n";
    let expected = [
        "\x1b[?69;0$y\x1b[?2026;2$y\x1b[?2027;0$y\x1b[?2031;0$y\x1b[?2048;2$y\x1b[?0u",
        KIND,
        background,
        background,
        KIND,
        NAME,
        KIND,
    ];
    assert_eq!(told("lazyvim"), expected.concat());
}
