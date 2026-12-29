//! What a terminal has to do for a person, whoever runs it.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use knui_core::{Button, Colour, Input, Key, Mods, News, Palette, Place, Reach, Row, Size, Theme};

pub const SIZE: Size = Size::new(100, 30);
pub const PATIENCE: Duration = Duration::from_secs(10);
/// How many lines the flood has.
const FLOOD: u32 = 2_000_000;
/// The most time from a key to the row it changes. Half of the goal, as drawing comes on top.
const KEY: Duration = Duration::from_millis(25);

/// The app's side of a terminal.
pub trait Attachment {
    fn send(&self, input: Input);
    fn news(&self) -> Option<News>;
}

pub struct Terminal {
    pub attached: Box<dyn Attachment>,
    woken: Receiver<()>,
    pub size: Size,
    pub rows: BTreeMap<u16, Row>,
    copied: Option<String>,
    pub ended: Option<String>,
    pub frames: u32,
}

pub fn waker() -> (Arc<dyn Fn() + Send + Sync>, Receiver<()>) {
    let (wake, woken) = mpsc::sync_channel(1);
    let wake = Arc::new(move || {
        let _ = wake.try_send(());
    });
    (wake, woken)
}

pub fn palette() -> Palette {
    Palette {
        theme: Theme {
            foreground: [220; 3],
            background: [16; 3],
            cursor: [255; 3],
            ansi: [[128; 3]; 16],
        },
        selection: Colour([60; 3]),
    }
}

impl Terminal {
    pub fn new(attached: Box<dyn Attachment>, woken: Receiver<()>, size: Size) -> Self {
        Self {
            attached,
            woken,
            size,
            rows: BTreeMap::new(),
            copied: None,
            ended: None,
            frames: 0,
        }
    }

    pub fn wait_for(&mut self, what: &str, is_there: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !is_there(self) {
            assert!(
                Instant::now() < deadline,
                "no {what}: {:#?} {:?}",
                self.text(),
                self.ended
            );
            let _ = self.woken.recv_timeout(Duration::from_millis(100));
            let Some(News {
                frame,
                copied,
                ended,
                ..
            }) = self.attached.news()
            else {
                continue;
            };
            self.copied = copied.or(self.copied.take());
            self.ended = ended.or(self.ended.take());
            if let Some(frame) = frame {
                self.frames += 1;
                if frame.size != self.size {
                    self.rows.clear();
                }
                self.size = frame.size;
                self.rows.extend(frame.rows);
            }
        }
    }

    pub fn text(&self) -> Vec<&str> {
        self.rows.values().map(|row| row.text.trim_end()).collect()
    }

    pub fn shows(&mut self, line: &str) {
        self.wait_for(line, |terminal| terminal.text().contains(&line));
    }

    pub fn key(&self, key: Key) {
        self.attached.send(Input::Key(key, Mods::default()));
    }

    pub fn run(&self, line: &str) {
        self.attached
            .send(Input::Key(Key::Text(line.into()), Mods::default()));
        self.key(Key::Enter);
    }
}

/// Types into a shell with the prompt `>` in `folder`. Returns the terminal at its prompt.
pub fn exercise(folder: &Path, mut attach: impl FnMut(Size) -> Terminal) -> Terminal {
    let mut terminal = attach(SIZE);
    terminal.shows(">");

    terminal.run("clear; cat");
    terminal.wait_for("empty screen", |terminal| {
        terminal.text().iter().all(|row| row.is_empty())
    });
    let mut took: Vec<Duration> = "the quick brown fox jumps over the lazy dog"
        .char_indices()
        .map(|(index, letter)| {
            // Fast for a person.
            thread::sleep(Duration::from_millis(20));
            let pressed = Instant::now();
            terminal.key(Key::Text(letter.into()));
            let typed = &"the quick brown fox jumps over the lazy dog"[..=index];
            terminal.shows(typed.trim_end());
            pressed.elapsed()
        })
        .collect();
    took.sort();
    let (median, most) = (took[took.len() / 2], took[took.len() - 1]);
    println!("PASS: a key shows after {median:.1?} in the middle and {most:.1?} at most");
    assert!(most < KEY);

    let at = |column| Place { column, row: 0 };
    let (button, mods) = (Button::Left, Mods::default());
    terminal.attached.send(Input::Press {
        at: at(5),
        right_half: false,
        button,
        reach: Reach::Words,
        mods,
    });
    terminal.attached.send(Input::Drag {
        at: at(12),
        right_half: true,
        button,
        mods,
    });
    terminal.attached.send(Input::Copy);
    terminal.wait_for("copied text", |terminal| terminal.copied.is_some());
    assert_eq!(terminal.copied.as_deref(), Some("quick brown"));
    println!("PASS: words are selected and copied");

    terminal.attached.send(Input::Key(
        Key::Text("c".into()),
        Mods { ctrl: true, ..mods },
    ));
    terminal.shows(">");
    terminal.frames = 0;
    let began = Instant::now();
    terminal.run(&format!("seq {FLOOD}; echo done"));
    terminal.shows("done");
    let took = began.elapsed();
    assert!(terminal.text().contains(&FLOOD.to_string().as_str()));
    println!(
        "PASS: {FLOOD} lines in {took:.1?}, with {} frames",
        terminal.frames
    );

    terminal.attached.send(Input::Wheel {
        at: at(0),
        steps: 1,
        mods,
    });
    let before_last = (FLOOD - 30).to_string();
    terminal.shows(&before_last);
    println!("PASS: scrolls back");

    terminal.run("clear; yes");
    terminal.wait_for("flood", |terminal| terminal.text().contains(&"y"));
    let pressed = Instant::now();
    terminal.attached.send(Input::Key(
        Key::Text("c".into()),
        Mods { ctrl: true, ..mods },
    ));
    terminal.wait_for("end of the flood", |terminal| {
        terminal.text().last().is_some_and(|row| *row == ">")
    });
    println!("PASS: Ctrl+C ends a flood after {:.1?}", pressed.elapsed());

    terminal.run("vi -u NONE -c 'set nocp nu nuw=8 ru' file");
    terminal.shows("      1");
    terminal
        .attached
        .send(Input::Key(Key::Text("ihello".into()), mods));
    terminal.shows("      1 hello");
    let smaller = Size::new(60, 20);
    terminal.attached.send(Input::Resize(smaller));
    // Its last line has the place of the caret, which is on another row at each size.
    terminal.wait_for("smaller vim", |terminal| {
        let text = terminal.text();
        terminal.size == smaller && text[18] == "~" && text[19].contains("1,")
    });
    terminal.key(Key::Escape);
    terminal.run(":wq");
    terminal.wait_for("shell after vim", |terminal| terminal.text().contains(&">"));
    assert_eq!(
        std::fs::read_to_string(folder.join("file")).unwrap(),
        "hello\n"
    );
    println!("PASS: vim edits a file, also after a resize");

    terminal.run("clear; stty -icanon min 1 -echo; printf '\\033[?2048h'; cat -v");
    let told = |size: Size| format!("^[[48;{};{};0;0t", size.rows(), size.columns());
    let is_told = |terminal: &mut Terminal, size| {
        terminal.wait_for("size", |terminal| {
            terminal.text().concat().ends_with(&told(size))
        });
    };
    is_told(&mut terminal, smaller);
    terminal.attached.send(Input::Resize(SIZE));
    is_told(&mut terminal, SIZE);
    drop(terminal);
    let mut terminal = attach(smaller);
    is_told(&mut terminal, smaller);
    println!("PASS: a program hears of each size, also when the terminal is on screen again");
    terminal.attached.send(Input::Key(
        Key::Text("c".into()),
        Mods { ctrl: true, ..mods },
    ));
    terminal.shows(">");
    terminal
}
