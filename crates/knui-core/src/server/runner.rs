//! The thread of one terminal. It owns the program, the screen and the connection of who looks at it,
//! and waits for all of them at once. So a program never waits for the app, and never for a paste that it
//! doesn't read.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::io;
use std::os::fd::AsFd;
use std::panic::{self, AssertUnwindSafe};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use knui_terminal::Report;
use rustix::event::PollFlags;

use super::Event;
use super::agent::{self, Reports};
use super::keeper::{Keep, Keeper, Kept};
use super::link::{Link, flush, is_for_later, unsent};
use super::memory::{Found, Note, Record, records};
use super::post::{Inbox, Post, post, wait};
use super::program::{self, Program};
use crate::console::Console;
use crate::wire::{Agent, FromView, State, Terminal};
use crate::{Colour, Input, Palette, PaneId, Size};

/// The size until somebody looks at it.
const SIZE: Size = Size::new(80, 24);
/// How much of a program's output is read at once.
const PIECE: usize = 1 << 16;
/// How much is worth to take in at once. Smaller pieces are gathered if there are more.
const ENOUGH: usize = 1 << 12;
/// How much of its output still counts after it has ended. Others can go on writing to its terminal.
const LAST: usize = 1 << 20;
/// How much can wait for a program that doesn't read, before it gets no more answers.
const UNREAD: usize = 1 << 20;
/// How long after some output to see what the program is about. It can start another one in that time.
const LOOK: Duration = Duration::from_millis(50);
/// How long to leave a terminal alone that no program has open. One can open it again.
const UNUSED: Duration = Duration::from_secs(1);
/// How long a program can take to end when its pane closes, with all that it started.
const LEAVE: Duration = Duration::from_secs(2);
/// How often to look whether all of that has ended.
const LEFT: Duration = Duration::from_millis(10);

/// How often a new server can try to read what the last one kept of a terminal. After that it is the reason
/// why they crash.
const TRIES: usize = 5;

/// What the app hears about a terminal without a program.
const ENDED: &str = "ended";

pub(super) enum Order {
    /// Somebody looks at the terminal, in this size.
    Show(Link, Size),
    /// The colours of the app changed.
    Paint(Palette),
    /// Ends the program and forgets the terminal.
    Close,
}

pub(super) enum Origin {
    New(Box<New>),
    /// An earlier server started it, and maybe this agent ran there.
    Kept(Kept, Option<Agent>),
}

pub(super) struct New {
    /// What the app hears about it so far.
    pub(super) terminal: Terminal,
    /// Or what is missing for it.
    pub(super) command: Result<Command, String>,
    pub(super) reports: Reports,
    /// For the shell, once it waits for a command.
    pub(super) typed: Option<String>,
    pub(super) palette: Palette,
    /// None without systemd.
    pub(super) keep: Option<Keep>,
}

struct Runner {
    pane: PaneId,
    orders: Inbox<Order>,
    /// Those that it still has to obey. A panic loses only one.
    pending: VecDeque<Order>,
    server: Post<Event>,
    /// What the app hears about it.
    terminal: Terminal,
    /// None once it has ended, or if it could not start. The screen stays until the pane closes.
    program: Option<Program>,
    /// None without systemd. Then the program ends with the server.
    keeper: Option<Keeper>,
    /// None if the program has no token. Then no report counts.
    reports: Option<Reports>,
    typed: Option<String>,
    /// What the program hasn't read yet.
    input: VecDeque<u8>,
    console: Console,
    view: Option<View>,
    /// When to look at what the program is about.
    look: Option<Instant>,
    /// Until when no program has the terminal open.
    unused: Option<Instant>,
    /// Until when the program can end by itself.
    closing: Option<Instant>,
}

/// What a new server needs, but for what happened since. [`Runner::save`] writes the same.
type Snapshot = ((knui_terminal::Terminal, Colour), Terminal);

struct View {
    link: Link,
    /// It took the last news.
    ready: bool,
}

/// Starts the thread, and there the program. The server hears of everything.
pub(super) fn start(pane: PaneId, origin: Origin, server: Post<Event>) -> io::Result<Post<Order>> {
    let (orders, inbox) = post()?;
    let runner = Runner::new(pane, inbox, server);
    let name = format!("pane {}", pane.0);
    thread::Builder::new()
        .name(name)
        .spawn(move || runner.run(origin))?;
    Ok(orders)
}

impl Runner {
    fn new(pane: PaneId, orders: Inbox<Order>, server: Post<Event>) -> Self {
        Self {
            pane,
            orders,
            pending: VecDeque::new(),
            server,
            terminal: Terminal::default(),
            program: None,
            keeper: None,
            reports: None,
            typed: None,
            input: VecDeque::new(),
            console: Console::new(SIZE, Palette::default()),
            view: None,
            look: None,
            unused: None,
            closing: None,
        }
    }

    fn run(mut self, origin: Origin) {
        match origin {
            Origin::New(new) => {
                let New {
                    terminal,
                    command,
                    reports,
                    typed,
                    palette,
                    keep,
                } = *new;
                self.terminal = terminal;
                (self.reports, self.typed) = (Some(reports), typed);
                self.console = Console::new(SIZE, palette);
                let started = command.and_then(|command| {
                    let started = self.begin(command, keep);
                    started.map_err(|why| why.to_string())
                });
                if let Err(why) = started {
                    self.change(|terminal| terminal.state = State::Failed(why));
                }
            }
            Origin::Kept(kept, agent) => {
                if let Err(error) = self.go_on(kept, agent) {
                    let why = format!("knui-server can't go on with it: {error}");
                    self.change(|terminal| terminal.state = State::Failed(why));
                }
            }
        }
        loop {
            match panic::catch_unwind(AssertUnwindSafe(|| self.serve())) {
                Ok(Ok(())) => break,
                Ok(Err(error)) => {
                    eprintln!("knui-server: {:?} is lost: {error}", self.pane);
                    // The pane can start again.
                    self.kill();
                    break;
                }
                // The program must not go for that.
                Err(_) => self.start_blank(),
            }
        }
        if let Some(keeper) = &self.keeper {
            keeper.forget();
        }
        self.server.send(Event::Gone(self.pane));
    }

    fn begin(&mut self, command: Command, keep: Option<Keep>) -> io::Result<()> {
        let pty = program::terminal(SIZE)?;
        if let Some(keep) = keep {
            let snapshot = (self.console.save(), &self.terminal);
            self.keeper = Some(Keeper::new(keep, pty.as_fd(), &snapshot)?);
        }
        let program = Program::start(pty, command)?;
        let pid = program.pid();
        self.change(|terminal| terminal.state = State::Running { pid });
        if let Some(keeper) = &self.keeper {
            keeper.started(program.ended());
        }
        self.program = Some(program);
        Ok(())
    }

    /// Goes on with the terminal of an earlier server.
    fn go_on(&mut self, kept: Kept, agent: Option<Agent>) -> io::Result<()> {
        let (mut keeper, found) = Keeper::open::<Snapshot>(kept.keep, kept.memory)?;
        let is_read = found.is_some_and(|found| {
            let tries = records(&found.since).filter(|record| *record == Record::Note(Note::Read));
            let is_good = tries.count() < TRIES;
            keeper.note(&Note::Read);
            is_good && panic::catch_unwind(AssertUnwindSafe(|| self.replay(found))).is_ok()
        });
        self.keeper = Some(keeper);
        if !is_read {
            self.terminal.agent = agent.map(Box::new);
        }
        let noted = match self.terminal.state {
            State::Ended { .. } | State::Failed(_) => None,
            State::Running { pid } => Some(Some(pid)),
            State::Starting => Some(None),
        };
        if let Some(pid) = noted {
            let (pty, is_stored) = (kept.pty, kept.ended.is_some());
            self.program = pty.and_then(|pty| Program::find(pty, kept.ended, pid));
            self.terminal.state = match (&self.program, pid) {
                (Some(program), _) => State::Running { pid: program.pid() },
                (None, Some(_)) => State::Ended { code: None },
                // It can have run already, so it doesn't start again by itself.
                (None, None) => State::Failed("knui-server died while it started".to_owned()),
            };
            if let (Some(program), Some(keeper), false) = (&self.program, &self.keeper, is_stored) {
                keeper.started(program.ended());
            }
        }
        let first = self.program.as_ref().map(Program::pid);
        self.reports = first.and_then(Reports::find);
        if is_read {
            // The last server can have died before the program heard of its size.
            if let Some(program) = &self.program {
                program.resize(self.console.size());
            }
            // The last thing that it wrote can be lost.
            self.program.iter().for_each(Program::redraw);
            self.save();
        } else {
            self.start_blank();
        }
        if self.program.is_none() {
            self.let_go();
        }
        self.look = Some(Instant::now());
        self.tell();
        Ok(())
    }

    /// Does everything again that happened since the snapshot.
    fn replay(&mut self, found: Found<Snapshot>) {
        let (console, terminal) = found.snapshot;
        (self.console, self.terminal) = (Console::restore(console), terminal);
        for record in records(&found.since) {
            match record {
                Record::Output(mut bytes) => {
                    while !bytes.is_empty() {
                        bytes = self.console.write(bytes);
                    }
                }
                Record::Note(Note::Is(terminal)) => {
                    // That has these already.
                    self.console.take_title();
                    self.console.take_report();
                    self.console.take_resume();
                    self.terminal = terminal.into_owned();
                }
                Record::Note(Note::Resized(size)) => {
                    self.console.handle(Input::Resize(size));
                }
                Record::Note(Note::Answered) => {
                    self.console.answers();
                }
                Record::Note(Note::Read) => {}
            }
        }
        // What the program still waits for.
        self.answer();
    }

    /// Goes on with an empty screen. The program can draw it again.
    fn start_blank(&mut self) {
        let size = self.program.as_ref().and_then(Program::size);
        let size = size.unwrap_or(self.console.size());
        self.console = Console::new(size, self.console.palette());
        self.console.show_all();
        self.program.iter().for_each(Program::redraw);
        self.save();
    }

    /// Whether something runs in it.
    fn is_used(&self) -> bool {
        self.program.is_some() || self.keeper.as_ref().is_some_and(Keeper::is_used)
    }

    /// Ends all that runs in it.
    fn kill(&self) {
        self.program.iter().for_each(Program::kill);
        self.keeper.iter().for_each(Keeper::kill);
    }

    fn save(&mut self) {
        if let Some(keeper) = &mut self.keeper {
            keeper.save(&(self.console.save(), &self.terminal));
        }
    }

    /// The program has ended.
    fn let_go(&mut self) {
        if let Some(keeper) = &self.keeper {
            keeper.ended();
        }
    }

    fn change(&mut self, change: impl FnOnce(&mut Terminal)) {
        let before = self.terminal.clone();
        change(&mut self.terminal);
        if self.terminal != before {
            if let Some(keeper) = &mut self.keeper {
                keeper.note(&Note::Is(Cow::Borrowed(&self.terminal)));
            }
            self.tell();
        }
    }

    fn note(&mut self, note: &Note<'_>) {
        if let Some(keeper) = &mut self.keeper {
            keeper.note(note);
        }
    }

    fn tell(&self) {
        let terminal = self.terminal.clone();
        self.server.send(Event::Is(self.pane, terminal));
    }

    /// Returns when the terminal is closed.
    fn serve(&mut self) -> io::Result<()> {
        let mut piece = vec![0; PIECE];
        while self.closing.is_none() || self.is_used() {
            while let Some(order) = self.pending.pop_front() {
                self.obey(order);
            }
            let now = Instant::now();
            if self.look.is_some_and(|look| look <= now) {
                self.look();
            }
            self.unused = self.unused.filter(|until| *until > now);
            if self.closing.is_some_and(|until| until <= now) {
                self.kill();
                self.closing = Some(now + LEAVE);
            }
            self.show();
            self.wait(&mut piece)?;
        }
        Ok(())
    }

    /// Waits for the next thing to happen, and does what it asks for.
    fn wait(&mut self, piece: &mut [u8]) -> io::Result<()> {
        let view = self.view.as_ref();
        let frame = view.filter(|view| view.ready);
        let frame = frame.and_then(|_| self.console.next_frame());
        // Nothing else tells when the last one ends.
        let left = self.closing.filter(|_| self.program.is_none());
        let left = left.map(|_| Instant::now() + LEFT);
        let until = [self.look, self.closing, left, self.unused, frame];
        let program = self.program.as_ref();
        let output = PollFlags::IN | unsent(&self.input);
        let ready = wait(
            &[
                Some(self.orders.watch()),
                view.map(|view| view.link.watch()),
                program
                    .filter(|_| self.unused.is_none())
                    .map(|program| (program.pty(), output)),
                program.map(|program| (program.ended(), PollFlags::IN)),
            ],
            until.into_iter().flatten().min(),
        )?;
        let [orders, view, terminal, ended] = ready[..] else {
            unreachable!("it tells of each file");
        };
        if orders {
            self.pending.extend(self.orders.take());
        }
        if view {
            self.hear();
        }
        if terminal {
            self.write();
            self.read(piece);
        }
        if ended {
            self.end(piece);
        }
        Ok(())
    }

    fn obey(&mut self, order: Order) {
        match order {
            Order::Show(link, size) => {
                self.leave();
                if size != self.console.size() {
                    self.handle(Input::Resize(size));
                }
                self.console.show_all();
                if self.program.is_none() {
                    self.console.end(ENDED.to_owned());
                }
                self.view = Some(View { link, ready: true });
                // It can have said something already.
                self.hear();
            }
            Order::Paint(palette) => {
                if palette != self.console.palette() {
                    self.console.paint(palette);
                }
            }
            Order::Close => {
                if let Some(program) = &self.program {
                    program.hang_up();
                }
                if let Some(keeper) = &self.keeper {
                    keeper.hang_up();
                }
                self.closing = Some(Instant::now() + LEAVE);
            }
        }
    }

    /// Nobody looks at it any more.
    fn leave(&mut self) {
        if self.view.take().is_some() {
            self.handle(Input::Focus(false));
        }
    }

    fn hear(&mut self) {
        if let Some(view) = &mut self.view {
            view.link.serve();
        }
        while let Some(view) = &mut self.view {
            match view.link.next() {
                Ok(Some(FromView::Input(input))) => self.handle(input),
                Ok(Some(FromView::Taken)) => view.ready = true,
                Ok(None) => break,
                Err(_) => self.leave(),
            }
        }
    }

    fn show(&mut self) {
        if let Some(view) = &mut self.view
            && view.ready
            && let Some(news) = self.console.news()
        {
            view.ready = false;
            view.link.send(&news);
        }
    }

    fn handle(&mut self, input: Input) {
        if matches!(input, Input::Key(..) | Input::Paste(_)) {
            // Else it would end up in the middle of that. The agent stays for the next time.
            self.typed = None;
        }
        if let Input::Resize(size) = input {
            self.note(&Note::Resized(size));
            if let Some(program) = &self.program {
                program.resize(size);
            }
        }
        let bytes = self.console.handle(input);
        self.input.extend(bytes);
        self.answer();
        self.write();
    }

    /// Gives the program what it asked for.
    fn answer(&mut self) {
        let answers = self.console.answers();
        if answers.is_empty() {
            return;
        }
        self.note(&Note::Answered);
        if self.input.len() < UNREAD {
            self.input.extend(answers);
        }
    }

    /// Gives the program as much as it takes now.
    fn write(&mut self) {
        let program = self.program.as_ref();
        if !program
            .is_some_and(|program| flush(&mut self.input, |bytes| program.write(bytes)).is_ok())
        {
            self.input.clear();
        }
    }

    /// Takes in what the program wrote. Returns how much that was, or none if nothing is left for now.
    fn read(&mut self, piece: &mut [u8]) -> Option<usize> {
        let program = self.program.as_ref()?;
        let count = match program.read(piece) {
            Ok(mut count) if count > 0 => {
                // A program that writes line after line has the next ones already.
                while count < ENOUGH
                    && let Ok(more @ 1..) = program.read(&mut piece[count..])
                {
                    count += more;
                }
                count
            }
            Err(error) if is_for_later(&error) => return None,
            Ok(_) | Err(_) => {
                self.unused = Some(Instant::now() + UNUSED);
                return None;
            }
        };
        self.unused = None;
        let mut rest = &piece[..count];
        if let Some(keeper) = &mut self.keeper {
            keeper.output(rest);
        }
        while !rest.is_empty() {
            rest = self.console.write(rest);
            self.show();
        }
        self.answer();
        self.write();
        if self.keeper.as_ref().is_some_and(Keeper::is_long) {
            self.save();
        }
        self.look = self.look.or(Some(Instant::now() + LOOK));
        Some(count)
    }

    /// The program has ended. Its last output is still to be read.
    fn end(&mut self, piece: &mut [u8]) {
        let mut left = LAST;
        while let Some(count) = self.read(piece)
            && let Some(less) = left.checked_sub(count)
        {
            left = less;
        }
        self.look();
        let Some(program) = self.program.take() else {
            return;
        };
        let code = program.code();
        self.change(|terminal| {
            (terminal.status, terminal.foreground) = (None, None);
            terminal.agent = None;
            terminal.state = State::Ended { code };
        });
        self.let_go();
        self.console.end(ENDED.to_owned());
    }

    /// Tells what the program says about itself, and which one it is.
    fn look(&mut self) {
        self.look = None;
        let (title, report) = (self.console.take_title(), self.console.take_report());
        let resume = self.console.take_resume();
        let resume = self.reports.as_mut().zip(resume);
        let resume = resume.and_then(|(reports, body)| reports.hear(&body));
        let program = self.program.as_ref();
        let (own, front) = (
            program.map(Program::pid),
            program.and_then(Program::foreground),
        );
        self.change(|terminal| {
            if let Some(title) = title {
                terminal.title = title;
            }
            match report {
                Some(Report::Status(status)) => terminal.status = Some(status),
                Some(Report::Cleared) => terminal.status = None,
                None => {}
            }
            if let Some(own) = own {
                agent::follow(&mut terminal.agent, resume, front.as_ref(), own);
            }
            // None if it has just ended, and then the next one is soon there.
            let Some(front) = front else {
                return;
            };
            let before = terminal.foreground.as_ref().map(|before| before.pid);
            // The one that said something about itself is gone.
            if own == Some(front.pid) && before.is_some_and(|before| before != front.pid) {
                terminal.status = None;
            }
            terminal.foreground = Some(front);
        });
        let front = self.terminal.foreground.as_ref().map(|front| front.pid);
        // Shells ask for this while they wait for a command, and not for what their settings run.
        let is_prompt = front == own && self.console.bracketed_paste();
        if is_prompt && let Some(text) = self.typed.take() {
            self.input.extend(text.into_bytes());
            self.write();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;

    use super::*;
    use crate::server::memory::Memory;
    use crate::server::systemd::Systemd;
    use crate::wire;
    use crate::{Key, Mods, News};

    fn snapshot(text: &str) -> Vec<u8> {
        let mut console = Console::new(SIZE, Palette::default());
        assert_eq!(console.write(text.as_bytes()), b"");
        postcard::to_stdvec(&console.save()).unwrap()
    }

    /// A terminal whose cursor is below its screen. Each letter there is a panic.
    fn bad_console() -> (knui_terminal::Terminal, Colour) {
        let (mut bad, other) = (snapshot("\x1b[2;1H\x1b[m"), snapshot("\x1b[3;1H\x1b[m"));
        let mut bytes = bad.iter_mut().zip(&other);
        let row = bytes.find(|(byte, other)| byte != other).unwrap().0;
        assert_eq!(*row, 1);
        *row = 100;
        postcard::from_bytes(&bad).unwrap()
    }

    /// A program and what its last server left.
    fn left(
        console: &(knui_terminal::Terminal, Colour),
        notes: &[Note<'_>],
        output: &str,
        script: &str,
    ) -> (Program, Kept) {
        let pty = program::terminal(SIZE).unwrap();
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        let program = Program::start(pty.try_clone().unwrap(), command).unwrap();
        let state = State::Running { pid: program.pid() };
        let terminal = Terminal {
            state,
            ..Terminal::default()
        };
        let mut memory = Memory::new().unwrap();
        memory.save(&(console, terminal)).unwrap();
        for note in notes {
            memory.note(note).unwrap();
        }
        memory.output(output.as_bytes()).unwrap();
        let kept = Kept {
            keep: Keep::new(&Arc::new(Systemd::deaf()), PaneId(1)),
            memory: memory
                .files()
                .each_ref()
                .map(|file| file.try_clone().unwrap().into()),
            pty: Some(pty),
            ended: Some(program.ended().try_clone_to_owned().unwrap()),
        };
        (program, kept)
    }

    /// Goes on with a program whose last server left this. Returns what shows once somebody types.
    fn go_on(
        console: &(knui_terminal::Terminal, Colour),
        notes: &[Note<'_>],
        output: &str,
        script: &str,
    ) -> String {
        let (program, kept) = left(console, notes, output, script);
        let pid = program.pid();
        let (server, events) = post().unwrap();
        let orders = start(PaneId(1), Origin::Kept(kept, None), server).unwrap();
        wait(&[Some(events.watch())], None).unwrap();
        let Some(Event::Is(_, terminal)) = events.take().next() else {
            panic!("it is gone");
        };
        assert_eq!(terminal.state, State::Running { pid });

        // For what the program writes by itself.
        thread::sleep(Duration::from_millis(100));
        let (mut app, link) = UnixStream::pair().unwrap();
        app.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        orders.send(Order::Show(Link::new(link).unwrap(), SIZE));
        let input = Input::Key(Key::Text("typed".into()), Mods::default());
        wire::send(&mut app, &FromView::Input(input)).unwrap();
        loop {
            let news: News = wire::receive(&mut app).unwrap();
            wire::send(&mut app, &FromView::Taken).unwrap();
            let rows = news.frame.into_iter().flat_map(|frame| frame.rows);
            let text: String = rows
                .map(|(_, row)| row.text.trim_end().to_owned())
                .collect();
            if text.contains("typed") {
                program.kill();
                return text;
            }
        }
    }

    #[test]
    fn a_screen_that_can_not_be_followed_is_lost_but_not_its_program() {
        let good = || postcard::from_bytes(&snapshot("before ")).unwrap();
        let all = "before after typed";
        assert_eq!(go_on(&good(), &[], "after ", "exec cat"), all);
        // The panic comes with what the last server read, or later.
        assert_eq!(go_on(&bad_console(), &[], "after ", "exec cat"), "typed");
        let writes = "echo now; exec cat";
        assert_eq!(go_on(&bad_console(), &[], "", writes), "typed");
        // It killed almost too many servers, or too many.
        let tries = [const { Note::Read }; TRIES];
        assert_eq!(go_on(&good(), &tries[1..], "after ", "exec cat"), all);
        assert_eq!(go_on(&good(), &tries, "after ", "exec cat"), "typed");
    }

    #[test]
    fn an_agent_is_still_known_without_the_screen() {
        let (program, kept) = left(&bad_console(), &[], "after ", "exec cat");
        let pid = program.pid();
        let facts = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let started = facts
            .rsplit(") ")
            .next()
            .unwrap()
            .split(' ')
            .nth(19)
            .unwrap();
        let agent = Agent {
            pid,
            started: started.parse().unwrap(),
            command: vec!["pi".to_owned()],
            folder: "/".to_owned(),
        };
        let origin = Origin::Kept(kept, Some(agent.clone()));
        let (server, events) = post().unwrap();
        let _orders = start(PaneId(1), origin, server).unwrap();
        thread::sleep(Duration::from_millis(300));
        let last = events.take().last();
        let Some(Event::Is(_, terminal)) = last else {
            panic!("it is gone");
        };
        assert_eq!(terminal.agent.as_deref(), Some(&agent));
        program.kill();
    }

    #[test]
    fn a_program_hears_of_a_size_that_the_last_server_only_noted() {
        let console = postcard::from_bytes(&snapshot("")).unwrap();
        let size = Size::new(100, 30);
        let (program, kept) = left(&console, &[Note::Resized(size)], "", "exec cat");
        let (server, events) = post().unwrap();
        let _orders = start(PaneId(1), Origin::Kept(kept, None), server).unwrap();
        wait(&[Some(events.watch())], None).unwrap();
        assert_eq!(program.size(), Some(size));
        program.kill();
    }

    #[test]
    fn a_panic_loses_only_one_order() {
        let (program, kept) = left(&bad_console(), &[], "", "exec cat");
        let (server, events) = post().unwrap();
        let (orders, inbox) = post().unwrap();
        // Both are there before the thread looks.
        let (_app, link) = UnixStream::pair().unwrap();
        orders.send(Order::Show(Link::new(link).unwrap(), Size::new(100, 5)));
        orders.send(Order::Close);
        let runner = Runner::new(PaneId(1), inbox, server);
        let thread = thread::spawn(move || runner.run(Origin::Kept(kept, None)));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !thread.is_finished() {
            assert!(Instant::now() < deadline, "it doesn't close");
            thread::sleep(Duration::from_millis(5));
        }
        assert!(events.take().any(|event| matches!(event, Event::Gone(_))));
        assert!(wait(&[Some((program.ended(), PollFlags::IN))], Some(deadline)).unwrap()[0]);
    }
}
