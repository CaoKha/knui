//! The connection to knui-server that isn't about one terminal. Threads read and write, so nothing here
//! holds up the window.

use std::collections::BTreeMap;
use std::io::{BufReader, ErrorKind};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};

use crate::launch::launch;
use crate::wire::{self, FromApp, Hello, Terminal, ToApp};
use crate::{Layout, Palette, PaneId};

/// How long to wait before connecting again. systemd starts a server that died a little sooner.
const RETRY: Duration = Duration::from_millis(300);
/// The longest wait after several tries that failed.
const SLOWEST: Duration = Duration::from_secs(5);
/// How long the app may stay for what it said last.
const QUIT: Duration = Duration::from_millis(500);

pub(crate) struct Client {
    // Not bounded, but short: the workspace asks for one save at a time.
    inbox: Sender<Inbox>,
    // Not bounded either: the server waits for `Taken`.
    events: Receiver<Event>,
}

enum Inbox {
    Request(FromApp),
    /// The server says nothing more.
    Deaf,
    Quit,
}

pub(crate) enum Event {
    Connected {
        layout: Layout,
        /// What became of a saved layout that could not be read.
        unreadable: Option<String>,
        terminals: Vec<(PaneId, Terminal)>,
    },
    /// It tries again by itself.
    Disconnected(String),
    Saved(Result<(), String>),
    Changed(Vec<(PaneId, Option<Terminal>)>),
}

struct Worker {
    server: PathBuf,
    session: BTreeMap<String, String>,
    /// The newest, for the next connection too.
    palette: Palette,
    inbox: Receiver<Inbox>,
    deaf: Sender<Inbox>,
    outbox: Outbox,
}

#[derive(Clone)]
struct Outbox {
    events: Sender<Event>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Client {
    /// Connects, and starts the server if this build of it doesn't run. Calls `wake` after each event.
    pub(crate) fn start(
        server: PathBuf,
        session: BTreeMap<String, String>,
        palette: Palette,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let (inbox, requests) = mpsc::channel();
        let (events, receiver) = mpsc::channel();
        let worker = Worker {
            server,
            session,
            palette,
            inbox: requests,
            deaf: inbox.clone(),
            outbox: Outbox { events, wake },
        };
        thread::spawn(move || worker.run());
        Self {
            inbox,
            events: receiver,
        }
    }

    pub(crate) fn send(&self, request: FromApp) {
        self.inbox
            .send(Inbox::Request(request))
            .expect("its thread runs until Quit");
    }

    pub(crate) fn next_event(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    /// Returns once the server got everything, unless that takes too long.
    pub(crate) fn quit(&self) {
        // It fails only if the thread is gone already.
        let _ = self.inbox.send(Inbox::Quit);
        let until = Instant::now() + QUIT;
        while let Ok(_unheard) = self
            .events
            .recv_timeout(until.saturating_duration_since(Instant::now()))
        {}
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.inbox.send(Inbox::Quit);
    }
}

impl Outbox {
    fn send(&self, event: Event) {
        // Nobody listens once the app is gone.
        let _ = self.events.send(event);
        (self.wake)();
    }
}

impl Worker {
    fn run(mut self) {
        let mut pause = RETRY;
        loop {
            let end = self.connect().and_then(|(stream, reader)| {
                pause = RETRY;
                let end = self.serve(&stream);
                let _ = stream.shutdown(Shutdown::Both);
                let _ = reader.join();
                end
            });
            let Err(error) = end else { return };
            self.outbox.send(Event::Disconnected(format!("{error:#}")));
            thread::sleep(pause);
            pause = SLOWEST.min(2 * pause);
            // What still waits was asked over the old connection.
            while let Ok(waiting) = self.inbox.try_recv() {
                match waiting {
                    Inbox::Quit => return,
                    Inbox::Request(FromApp::Paint(palette)) => self.palette = palette,
                    Inbox::Request(_) | Inbox::Deaf => {}
                }
            }
        }
    }

    /// Returns once the app knows what the server has. A thread of its own reads from then on.
    fn connect(&self) -> anyhow::Result<(UnixStream, JoinHandle<()>)> {
        launch(&self.server)?;
        let stream = UnixStream::connect(wire::socket());
        let mut stream = stream.context("can't connect to knui-server")?;
        let hello = Hello::App {
            session: self.session.clone(),
            palette: self.palette.clone(),
        };
        wire::send(&mut stream, &hello)?;
        let mut from = BufReader::new(stream.try_clone()?);
        let welcome = wire::receive(&mut from).context("knui-server doesn't answer")?;
        let ToApp::Welcome {
            layout,
            unreadable,
            terminals,
        } = welcome
        else {
            bail!("knui-server sent something unexpected");
        };
        let layout = layout.map(|text| serde_json::from_str(&text)).transpose()?;
        let terminals = terminals.into_iter();
        self.outbox.send(Event::Connected {
            layout: layout.unwrap_or_default(),
            unreadable: unreadable.map(Into::into),
            terminals: terminals
                .map(|(pane, terminal)| (pane, terminal.into_owned()))
                .collect(),
        });
        let (outbox, deaf) = (self.outbox.clone(), self.deaf.clone());
        let reader = thread::spawn(move || {
            read(&mut from, &outbox);
            let _ = deaf.send(Inbox::Deaf);
        });
        Ok((stream, reader))
    }

    /// Returns when the app is gone, or with an error when the server is.
    fn serve(&mut self, mut to: &UnixStream) -> anyhow::Result<()> {
        loop {
            match self.inbox.recv().expect("the worker has a sender itself") {
                Inbox::Quit => return Ok(()),
                Inbox::Deaf => bail!("knui-server closed the connection"),
                Inbox::Request(request) => {
                    if let FromApp::Paint(palette) = &request {
                        self.palette.clone_from(palette);
                    }
                    wire::send(&mut to, &request).context("knui-server closed the connection")?;
                }
            }
        }
    }
}

/// Passes on what the server says until the connection ends.
fn read(from: &mut BufReader<UnixStream>, outbox: &Outbox) {
    loop {
        let event = match wire::receive(from) {
            Ok(ToApp::Saved(saved)) => Event::Saved(saved),
            Ok(ToApp::Changed(changed)) => Event::Changed(
                changed
                    .into_iter()
                    .map(|(pane, terminal)| (pane, terminal.map(|terminal| terminal.into_owned())))
                    .collect(),
            ),
            Ok(ToApp::Welcome { .. }) => continue,
            Err(error) => {
                if error.kind() != ErrorKind::UnexpectedEof {
                    eprintln!("knui: the connection to knui-server ends: {error}");
                }
                return;
            }
        };
        outbox.send(event);
    }
}
