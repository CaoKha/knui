//! knui-server: runs the terminals and keeps the layout. This thread answers the app, and each terminal
//! has one of its own.

mod agent;
mod keeper;
mod link;
mod memory;
mod post;
mod program;
mod runner;
mod store;
mod systemd;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, TryLockError};
use std::io::{self, ErrorKind, Write};
use std::mem;
use std::os::fd::AsFd;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, bail};
use rustix::event::PollFlags;

use crate::launch;
use crate::wire::{self, FromApp, Hello, State, Terminal, Terminals, ToApp};
use crate::{Palette, PaneId, Size};
use agent::Reports;
use keeper::Keep;
use link::Link;
use post::{Inbox, Post, post, wait};
use runner::{New, Order, Origin};
use store::{Saved, Store};
use systemd::Systemd;

/// How long to wait when the system has no room for a connection.
const RETRY: Duration = Duration::from_millis(100);

struct Server {
    listener: UnixListener,
    events: Inbox<Event>,
    /// For the terminals, to send events.
    post: Post<Event>,
    /// None if it wasn't systemd that started the server.
    systemd: Option<Arc<Systemd>>,
    /// The file of this program.
    program: PathBuf,
    store: Store,
    saved: Saved,
    terminals: BTreeMap<PaneId, Entry>,
    /// None until the first app is there. Nothing starts before that.
    start: Option<Start>,
    app: Option<App>,
    /// Who looks at a pane that has no terminal yet.
    early: BTreeMap<PaneId, (Link, Size)>,
    /// Connections that didn't say yet what they are for.
    unknown: Vec<Link>,
}

/// What programs get from the app.
struct Start {
    session: BTreeMap<String, String>,
    palette: Palette,
}

struct App {
    link: Link,
    /// It took the last changes.
    ready: bool,
    changed: BTreeSet<PaneId>,
}

struct Entry {
    terminal: Terminal,
    runner: Post<Order>,
    closing: bool,
}

/// From the thread of a terminal.
enum Event {
    /// This is what the app hears about it from now on.
    Is(PaneId, Terminal),
    /// The terminal is closed.
    Gone(PaneId),
}

/// Runs until something kills it.
pub fn serve() -> anyhow::Result<()> {
    let systemd = Systemd::find()?.map(Arc::new);
    // First, as nothing else can open a file before that.
    let kept = match &systemd {
        Some(systemd) => keeper::kept(systemd)?,
        None => Vec::new(),
    };
    let socket = wire::socket();
    let folder = socket.parent().expect("it is in a folder");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)
        .with_context(|| format!("could not make {}", folder.display()))?;
    // It ends with this process, also when something kills it.
    let mut lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(wire::lock())?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => bail!("knui-server runs already"),
        Err(TryLockError::Error(error)) => return Err(error).context("can't lock its folder"),
    }
    lock.set_len(0)?;
    lock.write_all(launch::build(Path::new("/proc/self/exe"))?.as_bytes())?;
    match fs::remove_file(&socket) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let mut store = Store::open()?;
    let saved = store.load()?;
    let listener = UnixListener::bind(&socket)?;
    listener.set_nonblocking(true)?;
    let (post, events) = post()?;
    let mut server = Server {
        listener,
        events,
        post,
        systemd,
        program: env::current_exe()?,
        store,
        saved,
        terminals: BTreeMap::new(),
        start: None,
        app: None,
        early: BTreeMap::new(),
        unknown: Vec::new(),
    };
    server.go_on(kept)?;
    if let Some(systemd) = &server.systemd {
        systemd.ready()?;
    }
    loop {
        server.wait()?;
        server.settle();
        server.tell();
    }
}

impl Server {
    /// Takes over the terminals of the last server. The app only hears of them once their state is known.
    fn go_on(&mut self, kept: Vec<(PaneId, keeper::Kept)>) -> io::Result<()> {
        for (pane, kept) in kept {
            let agent = self.store.running(pane).cloned();
            let runner = runner::start(pane, Origin::Kept(kept, agent), self.post.clone())?;
            self.terminals.insert(pane, Entry::new(runner));
        }
        while self.terminals.values().any(Entry::is_starting) {
            wait(&[Some(self.events.watch())], None)?;
            self.follow();
        }
        Ok(())
    }

    /// Takes in what the terminals said.
    fn follow(&mut self) {
        let events: Vec<Event> = self.events.take().collect();
        for event in events {
            self.handle(event);
        }
    }

    /// Waits for the next thing to happen, and does what it asks for.
    fn wait(&mut self) -> io::Result<()> {
        let mut files = vec![
            Some((self.listener.as_fd(), PollFlags::IN)),
            Some(self.events.watch()),
            self.app.as_ref().map(|app| app.link.watch()),
        ];
        files.extend(self.unknown.iter().map(|link| Some(link.watch())));
        let ready = wait(&files, None)?;
        let [new, events, app, unknown @ ..] = &ready[..] else {
            unreachable!("it tells of each file");
        };
        if *events {
            self.follow();
        }
        if *app {
            self.hear();
        }
        for (link, ready) in mem::take(&mut self.unknown).into_iter().zip(unknown) {
            if *ready {
                self.meet(link);
            } else {
                self.unknown.push(link);
            }
        }
        if *new {
            match self.listener.accept().and_then(|(new, _)| Link::new(new)) {
                Ok(link) => self.unknown.push(link),
                Err(error) => {
                    eprintln!("knui-server: can't take a connection: {error}");
                    // It is still there, so this would go on at once.
                    thread::sleep(RETRY);
                }
            }
        }
        Ok(())
    }

    /// A new connection says what it is for.
    fn meet(&mut self, mut link: Link) {
        link.serve();
        match link.next() {
            Ok(None) => self.unknown.push(link),
            Ok(Some(Hello::View { pane, size })) => {
                match self.terminals.get(&pane) {
                    Some(entry) if !entry.closing => entry.runner.send(Order::Show(link, size)),
                    // It starts soon, or again. Else nobody will answer.
                    _ if self.saved.layout.pane(pane).is_some() => {
                        self.early.insert(pane, (link, size));
                    }
                    _ => {}
                }
            }
            Ok(Some(Hello::List)) => {
                let terminals = self.terminals.iter();
                let terminals: Terminals<'_> = terminals
                    .map(|(pane, entry)| (*pane, Cow::Borrowed(&entry.terminal)))
                    .collect();
                link.send(&terminals);
                // Until it is read.
                self.unknown.push(link);
            }
            Ok(Some(Hello::Resume(pane))) => {
                link.send(&self.store.ask(pane));
                self.unknown.push(link);
            }
            Ok(Some(Hello::App { session, palette })) => {
                // The last app can have said more before it went.
                self.hear();
                for entry in self.terminals.values() {
                    entry.runner.send(Order::Paint(palette.clone()));
                }
                self.start = Some(Start { session, palette });
                let terminals = self.terminals.iter();
                let welcome = ToApp::Welcome {
                    layout: self.saved.text.as_deref().map(Cow::from),
                    unreadable: self.saved.unreadable.as_deref().map(Cow::from),
                    terminals: terminals
                        .map(|(pane, entry)| (*pane, Cow::Borrowed(&entry.terminal)))
                        .collect(),
                };
                link.send(&welcome);
                self.app = Some(App {
                    link,
                    ready: true,
                    changed: BTreeSet::new(),
                });
                // It can have said more already.
                self.hear();
            }
            Err(_) => {}
        }
    }

    fn hear(&mut self) {
        if let Some(app) = &mut self.app {
            app.link.serve();
        }
        while let Some(app) = &mut self.app {
            let message = match app.link.next() {
                Ok(Some(message)) => message,
                Ok(None) => return,
                Err(_) => {
                    self.app = None;
                    return;
                }
            };
            match message {
                FromApp::Taken => app.ready = true,
                FromApp::Restart(pane) => {
                    // Its pane is still in the layout, so it starts again once it is gone.
                    if let Some(entry) = self.terminals.get_mut(&pane)
                        && entry.terminal.is_over()
                    {
                        entry.close();
                    }
                }
                FromApp::Save(text) => {
                    let saved = save(&mut self.store, text).map(|saved| self.saved = saved);
                    // They can have been closed before they started.
                    let closing = self.saved.layout.closing().iter();
                    let gone = closing.filter(|pane| !self.terminals.contains_key(pane));
                    app.changed.extend(gone);
                    let saved = saved.map_err(|error| format!("{error:#}"));
                    app.link.send(&ToApp::Saved(saved));
                }
            }
        }
    }

    fn handle(&mut self, event: Event) {
        let changed = match event {
            Event::Is(pane, terminal) => {
                let entry = self.terminals.get_mut(&pane);
                let entry = entry.expect("its thread has not said yet that it is gone");
                if let Some(folder) = terminal.shell_folder() {
                    self.store.visit(pane, folder);
                }
                self.store.follow(pane, &terminal);
                entry.terminal = terminal;
                Some(pane)
            }
            Event::Gone(pane) => self.terminals.remove(&pane).map(|_| pane),
        };
        if let Some(app) = &mut self.app {
            app.changed.extend(changed);
        }
    }

    /// Starts and ends what the layout asks for. A program that runs without a pane is left alone: only a
    /// pane that the app closed ends it.
    fn settle(&mut self) {
        let Some(start) = &self.start else {
            return;
        };
        let layout = &self.saved.layout;
        for (pane, command, folder) in layout.terminals() {
            if self.terminals.contains_key(&pane) {
                continue;
            }
            let reports = match Reports::new() {
                Ok(reports) => reports,
                Err(error) => {
                    eprintln!("knui-server: can't make a token for {pane:?}: {error}");
                    continue;
                }
            };
            let resumes = self.store.starts(pane);
            let line = resumes.then(|| resume_line(&self.program, pane));
            // The user's shell opens where the last one was, also after the computer was off.
            let last = self.store.last(pane).filter(|_| command.is_empty());
            let folder = last.unwrap_or(folder);
            let (words, typed) = match line {
                // The shell can suspend the agent, and is there when it ends.
                Some(line) if command.is_empty() => (Vec::new(), Some(format!(" {line}\r"))),
                Some(line) => {
                    let line = format!("exec {line}");
                    let shell = program::shell(&start.session);
                    (vec![shell, "-lic".into(), line.into()], None)
                }
                None => (command.iter().map(OsString::from).collect(), None),
            };
            let keep = self.systemd.as_ref();
            let keep = keep.map(|systemd| Keep::new(systemd, pane));
            let origin = Origin::New(Box::new(New {
                terminal: Terminal {
                    command: command.to_vec(),
                    folder: folder.to_owned(),
                    ..Terminal::default()
                },
                command: program::command(
                    &words,
                    folder,
                    &start.session,
                    reports.token(),
                    keep.as_ref(),
                ),
                reports,
                typed,
                palette: start.palette.clone(),
                keep,
            }));
            let runner = match runner::start(pane, origin, self.post.clone()) {
                Ok(runner) => runner,
                Err(error) => {
                    // The next event tries it again.
                    eprintln!("knui-server: can't start {pane:?}: {error}");
                    continue;
                }
            };
            let entry = Entry::new(runner);
            if let Some((link, size)) = self.early.remove(&pane) {
                entry.runner.send(Order::Show(link, size));
            }
            self.terminals.insert(pane, entry);
            if let Some(app) = &mut self.app {
                app.changed.insert(pane);
            }
        }
        self.early.retain(|pane, _| layout.pane(*pane).is_some());
        for (pane, entry) in &mut self.terminals {
            if layout.closing().contains(pane) {
                entry.close();
            }
        }
    }

    /// Sends the app what changed, once it took the changes before.
    fn tell(&mut self) {
        let Some(app) = &mut self.app else {
            return;
        };
        if !app.ready || app.changed.is_empty() {
            return;
        }
        let changed = mem::take(&mut app.changed).into_iter().map(|pane| {
            let entry = self.terminals.get(&pane);
            (pane, entry.map(|entry| Cow::Borrowed(&entry.terminal)))
        });
        app.ready = false;
        app.link.send(&ToApp::Changed(changed.collect()));
    }
}

fn save(store: &mut Store, text: String) -> anyhow::Result<Saved> {
    let layout = serde_json::from_str(&text).context("knui-server can't read it")?;
    store.save(&layout, &text)?;
    Ok(Saved {
        layout,
        text: Some(text),
        unreadable: None,
    })
}

/// What a shell runs to go on with the agent of a pane. The command of the agent isn't in it, as a shell
/// would read more into that.
fn resume_line(program: &Path, pane: PaneId) -> String {
    let program = program.display().to_string().replace('\'', r"'\''");
    format!("'{program}' resume {}", pane.0)
}

impl Entry {
    fn new(runner: Post<Order>) -> Self {
        Self {
            terminal: Terminal::default(),
            runner,
            closing: false,
        }
    }

    /// Its thread has said nothing yet.
    fn is_starting(&self) -> bool {
        self.terminal.state == State::Starting
    }

    fn close(&mut self) {
        if !mem::replace(&mut self.closing, true) {
            self.runner.send(Order::Close);
        }
    }
}

impl Terminal {
    /// Whether nothing runs in it.
    fn is_over(&self) -> bool {
        matches!(self.state, State::Ended { .. } | State::Failed(_))
    }

    /// Where the user's shell is, while it waits for a command.
    fn shell_folder(&self) -> Option<&str> {
        let front = self.foreground.as_ref()?;
        let waits = self.command.is_empty() && self.state == State::Running { pid: front.pid };
        front.folder.to_str().filter(|_| waits)
    }
}
