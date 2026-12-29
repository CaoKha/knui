//! knui-server: runs the terminals and keeps the layout. This thread answers the app, and each terminal
//! has one of its own.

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
use std::fs::{self, DirBuilder, File, TryLockError};
use std::io::{self, ErrorKind, Write};
use std::mem;
use std::os::fd::AsFd;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, bail};
use rustix::event::PollFlags;

use crate::launch;
use crate::wire::{
    self, Ask, FromApp, Hello, Known, Life, Run, Script, State, Terminal, Terminals, ToApp,
};
use crate::{Palette, PaneId, Size};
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
    store: Store,
    saved: Saved,
    terminals: BTreeMap<PaneId, Entry>,
    /// None until the first app is there. Nothing starts before that.
    start: Option<Start>,
    app: Option<App>,
    /// The panes whose program the user wants to start again.
    again: BTreeSet<PaneId>,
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
    /// A script has to get what is left of its answer.
    Answered(Link),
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
        store,
        saved,
        terminals: BTreeMap::new(),
        start: None,
        app: None,
        again: BTreeSet::new(),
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
            let runner = runner::start(pane, Origin::Kept(kept), self.post.clone())?;
            let entry = Entry::new(runner, Terminal::default());
            self.terminals.insert(pane, entry);
        }
        while self.terminals.values().any(Entry::is_starting) {
            wait(&[Some(self.events.watch())], None)?;
            self.follow();
        }
        let scripts: Vec<PaneId> = self.store.scripts().keys().copied().collect();
        for pane in scripts {
            if !self.terminals.contains_key(&pane) {
                // Nobody told how it ended.
                self.store.script_is_over(pane, None);
            }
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
        // Before the terminals add more.
        let links = mem::take(&mut self.unknown);
        if *events {
            self.follow();
            // A script can ask next, and one that starts again is not there in between.
            self.settle();
        }
        if *app {
            self.hear();
        }
        for (link, ready) in links.into_iter().zip(unknown) {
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
            Ok(Some(Hello::Ask(ask))) => self.answer(link, ask),
            Ok(Some(Hello::App { session, palette })) => {
                // The last app can have said more before it went.
                self.hear();
                self.paint(&palette);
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

    /// Does what a script asks for.
    fn answer(&mut self, mut link: Link, ask: Ask) {
        match ask {
            Ask::Run(run) => link.send(&self.run(run)),
            Ask::List => link.send(&Ok::<_, String>(self.known())),
            Ask::Kill(pane) => {
                let killed = self.runner(pane).map(|runner| runner.send(Order::Kill));
                link.send(&killed);
            }
            Ask::Send { pane, text, force } => match self.runner(pane) {
                Ok(runner) => return runner.send(Order::Send { link, text, force }),
                Err(why) => link.send(&Err::<(), _>(why)),
            },
            Ask::Read { pane, above } => match self.runner(pane) {
                Ok(runner) => return runner.send(Order::Read { link, above }),
                Err(why) => link.send(&Err::<(), _>(why)),
            },
        }
        // Until it is read.
        self.unknown.push(link);
    }

    fn runner(&self, pane: PaneId) -> Result<&Post<Order>, String> {
        let entry = self.terminals.get(&pane);
        let entry = entry.ok_or_else(|| format!("there is no terminal {}", pane.address()))?;
        Ok(&entry.runner)
    }

    /// Starts a program for a script. It has no pane until an app gives it one.
    fn run(&mut self, run: Run) -> Result<PaneId, String> {
        self.store.is_free(&run.name)?;
        let layout = &self.saved.layout;
        let panes = layout.panes().map(|pane| pane.id);
        let used = panes.chain(layout.closing().iter().copied());
        let used = used.chain(self.terminals.keys().copied());
        let used = used.chain(self.store.scripts().keys().copied());
        let last = used.max().filter(|last| last.is_of_script());
        let pane = last.map_or(PaneId::FIRST_OF_SCRIPTS, |last| PaneId(last.0 + 1));
        // First, as a terminal that a new server finds needs its name.
        let script = Script {
            name: run.name,
            labels: run.labels,
            folder: run.folder.clone(),
            life: Life::Runs,
        };
        self.store.add_script(pane, script);
        let palette = self.start.as_ref().map(|start| start.palette.clone());
        let palette = palette.unwrap_or_default();
        match self.open(pane, &run.command, &run.folder, Ok(&run.session), palette) {
            Ok(entry) => {
                self.terminals.insert(pane, entry);
                Ok(pane)
            }
            Err(error) => {
                self.store.script_is_over(pane, None);
                Err(error.to_string())
            }
        }
    }

    /// Each terminal, and each script whose terminal is gone.
    fn known(&self) -> Vec<Known<'_>> {
        let scripts = self.store.scripts();
        let panes: BTreeSet<PaneId> = self
            .terminals
            .keys()
            .chain(scripts.keys())
            .copied()
            .collect();
        let known = panes.into_iter().map(|pane| {
            let terminal = self.terminals.get(&pane).map(|entry| &entry.terminal);
            let status = terminal.and_then(|terminal| terminal.status.as_ref());
            Known {
                pane,
                script: scripts.get(&pane).map(Cow::Borrowed),
                terminal: terminal.map(Cow::Borrowed),
                message: status.and_then(|status| status.message.as_deref().map(Cow::from)),
            }
        });
        known.collect()
    }

    /// Makes a terminal. Its program gets the variables of `session`, or doesn't start for the reason there.
    fn open(
        &self,
        pane: PaneId,
        command: &[String],
        folder: &str,
        session: Result<&BTreeMap<String, String>, String>,
        palette: Palette,
    ) -> io::Result<Entry> {
        let keep = self.systemd.as_ref();
        let keep = keep.map(|systemd| Keep::new(systemd, pane));
        let terminal = Terminal {
            command: command.to_vec(),
            folder: folder.to_owned(),
            ..Terminal::default()
        };
        let origin = Origin::New(Box::new(New {
            terminal: terminal.clone(),
            command: session
                .and_then(|session| program::command(command, folder, session, keep.as_ref())),
            palette,
            keep,
        }));
        let runner = runner::start(pane, origin, self.post.clone())?;
        Ok(Entry::new(runner, terminal))
    }

    fn paint(&self, palette: &Palette) {
        for entry in self.terminals.values() {
            entry.runner.send(Order::Paint(palette.clone()));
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
                        self.again.insert(pane);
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
                FromApp::Paint(palette) => {
                    self.paint(&palette);
                    if let Some(start) = &mut self.start {
                        start.palette = palette;
                    }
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
                if terminal.is_over() {
                    self.store.script_is_over(pane, terminal.code());
                }
                entry.terminal = terminal;
                Some(pane)
            }
            Event::Gone(pane) => {
                self.store.script_is_over(pane, None);
                self.terminals.remove(&pane).map(|_| pane)
            }
            Event::Answered(link) => {
                self.unknown.push(link);
                None
            }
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
            // Nothing but the user starts the program of a script again, as its first words can be a task.
            let is_wanted = self.again.remove(&pane);
            let session = if !pane.is_of_script() {
                Ok(&start.session)
            } else if is_wanted {
                self.store.script_runs(pane).map(|()| &start.session)
            } else {
                Err("it ended with the computer or with knui-server".to_owned())
            };
            // The user's shell opens where the last one was, also after the computer was off. An agent
            // must not work in another folder than its own.
            let folder = match command {
                [] => self.store.last(pane).unwrap_or_else(|| nearest(folder)),
                _ => folder,
            };
            let palette = start.palette.clone();
            let entry = match self.open(pane, command, folder, session, palette) {
                Ok(entry) => entry,
                Err(error) => {
                    // The next event tries it again.
                    eprintln!("knui-server: can't start {pane:?}: {error}");
                    continue;
                }
            };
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

/// The folder, or else the first one above it that is still there.
fn nearest(folder: &str) -> &str {
    let mut above = Path::new(folder).ancestors();
    let there = above.find(|folder| folder.is_dir());
    there.and_then(Path::to_str).unwrap_or("/")
}

impl Entry {
    fn new(runner: Post<Order>, terminal: Terminal) -> Self {
        Self {
            terminal,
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
