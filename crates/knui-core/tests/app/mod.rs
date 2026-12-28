//! The app's side of knui-server, without a window.

use std::collections::BTreeMap;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};
use std::{fs, thread};

use knui_core::wire::{self, FromApp, Hello, State, ToApp};
use knui_core::{Input, Layout, News, Palette, PaneId, Size, Viewer};

use crate::exercise::{Attachment, PATIENCE, Terminal, palette, waker};

impl Attachment for Viewer {
    fn send(&self, input: Input) {
        self.send(input);
    }

    fn news(&self) -> Option<News> {
        self.news()
    }
}

/// The connection of the app that isn't about one terminal.
pub struct App {
    pub stream: UnixStream,
    pub layout: Layout,
    pub unreadable: Option<String>,
    pub terminals: BTreeMap<PaneId, wire::Terminal>,
}

pub fn hello(palette: Palette) -> Hello {
    Hello::App {
        session: BTreeMap::from([("DISPLAY".to_owned(), ":7".to_owned())]),
        palette,
    }
}

pub fn words(line: &str) -> Vec<String> {
    line.split(' ').map(String::from).collect()
}

pub fn shell(script: &str) -> Vec<String> {
    ["sh", "-c", script].map(String::from).to_vec()
}

impl App {
    pub fn connect() -> Self {
        Self::connect_with(palette())
    }

    pub fn connect_with(palette: Palette) -> Self {
        Self::greet(&hello(palette))
    }

    pub fn greet(hello: &Hello) -> Self {
        let mut stream = UnixStream::connect(wire::socket()).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        wire::send(&mut stream, hello).unwrap();
        let ToApp::Welcome {
            layout,
            unreadable,
            terminals,
        } = wire::receive(&mut stream).unwrap()
        else {
            panic!("no welcome");
        };
        let layout = layout.map(|text| serde_json::from_str(&text).unwrap());
        let terminals = terminals.into_iter();
        Self {
            stream,
            layout: layout.unwrap_or_default(),
            unreadable: unreadable.map(Into::into),
            terminals: terminals
                .map(|(pane, terminal)| (pane, terminal.into_owned()))
                .collect(),
        }
    }

    pub fn say(&mut self, message: &FromApp) {
        wire::send(&mut self.stream, message).unwrap();
    }

    /// Takes in the next message. Returns whether it was the answer to a save.
    pub fn hear(&mut self) -> bool {
        match wire::receive(&mut self.stream).unwrap() {
            ToApp::Welcome { .. } => panic!("a second welcome"),
            ToApp::Saved(saved) => {
                saved.unwrap();
                true
            }
            ToApp::Changed(changed) => {
                for (pane, terminal) in changed {
                    match terminal {
                        Some(terminal) => self.terminals.insert(pane, terminal.into_owned()),
                        None => self.terminals.remove(&pane),
                    };
                }
                self.say(&FromApp::Taken);
                false
            }
        }
    }

    pub fn save_text(&mut self, layout: String) {
        self.say(&FromApp::Save(layout));
        while !self.hear() {}
    }

    pub fn save(&mut self) {
        self.save_text(serde_json::to_string(&self.layout).unwrap());
    }

    pub fn open(&mut self, folder: &Path, command: Vec<String>) -> PaneId {
        let folder = folder.to_str().unwrap().to_owned();
        let pane = self.layout.open_space("t".into(), folder, command);
        self.save();
        pane
    }

    pub fn close(&mut self, pane: PaneId) {
        self.layout.close(pane);
        self.save();
        self.wait_for("closed pane", |app| !app.terminals.contains_key(&pane));
    }

    pub fn wait_for(&mut self, what: &str, is_there: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !is_there(self) {
            let terminals = &self.terminals;
            assert!(Instant::now() < deadline, "no {what}: {terminals:#?}");
            self.hear();
        }
    }

    pub fn is(&mut self, pane: PaneId, state: State) {
        self.wait_for(&format!("{state:?}"), |app| {
            let terminal = app.terminals.get(&pane);
            terminal.is_some_and(|terminal| terminal.state == state)
        });
    }

    pub fn pid(&mut self, pane: PaneId) -> u32 {
        let pid = |app: &Self| match app.terminals.get(&pane)?.state {
            State::Running { pid } => Some(pid),
            _ => None,
        };
        self.wait_for("program", |app| pid(app).is_some());
        pid(self).unwrap()
    }
}

pub fn view(pane: PaneId, size: Size) -> Terminal {
    let (wake, woken) = waker();
    Terminal::new(Box::new(Viewer::open(pane, size, wake)), woken, size)
}

pub fn wait_for_file(file: &Path) -> String {
    let deadline = Instant::now() + PATIENCE;
    loop {
        match fs::read_to_string(file) {
            Ok(text) if text.ends_with('\n') => return text,
            _ => assert!(Instant::now() < deadline, "no {}", file.display()),
        }
        thread::sleep(Duration::from_millis(5));
    }
}

pub fn is_alive(pid: u32) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}
