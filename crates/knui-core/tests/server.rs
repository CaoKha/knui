//! knui-server, as the app uses it.

mod app;
mod exercise;
mod private;

use std::collections::BTreeMap;
use std::io::{ErrorKind, Write};
use std::net::Shutdown;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, mem, thread};

use app::{App, hello, is_alive, shell, view, wait_for_file, words};
use exercise::{PATIENCE, SIZE, Terminal, exercise, palette, waker};
use knui_core::wire::{self, Activity, FromApp, FromView, Hello, State, ToApp};
use knui_core::{Colour, Core, Input, Key, Layout, News, Palette, PaneId, Size, Theme};

/// The most memory that the server may take, in MB, whatever the app or a program does.
const MEMORY: u64 = 120;

struct Server(Child);

impl Server {
    /// As systemd starts it.
    fn start() -> Self {
        let server = Command::new(env!("CARGO_BIN_EXE_knui-server"))
            .env("INVOCATION_ID", "of the server")
            .env("NOTIFY_SOCKET", "/nowhere")
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + PATIENCE;
        while UnixStream::connect(wire::socket()).is_err() {
            assert!(Instant::now() < deadline, "the server doesn't listen");
            thread::sleep(Duration::from_millis(5));
        }
        Self(server)
    }

    /// The processor time that it took, in ticks of 10 ms.
    fn work(&self) -> u64 {
        let status = fs::read_to_string(format!("/proc/{}/stat", self.0.id())).unwrap();
        let fields: Vec<&str> = status.split_whitespace().collect();
        fields[13].parse::<u64>().unwrap() + fields[14].parse::<u64>().unwrap()
    }

    /// In MB.
    fn memory(&self) -> u64 {
        let status = fs::read_to_string(format!("/proc/{}/status", self.0.id())).unwrap();
        let line = status.lines().find(|line| line.starts_with("VmRSS:"));
        let kilobytes = line.unwrap().split_whitespace().nth(1).unwrap();
        kilobytes.parse::<u64>().unwrap() / 1024
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

fn programs(app: &mut App, folder: &Path) {
    let pane = app.open(folder, shell("env > env.new; mv env.new env; exit 3"));
    app.is(pane, State::Ended { code: Some(3) });
    let environment = wait_for_file(&folder.join("env"));
    for line in [
        "TERM=xterm-256color",
        "COLORTERM=truecolor",
        "TERM_PROGRAM=ghostty",
        "TERM_PROGRAM_VERSION=1.3.2-dev",
        "DISPLAY=:7",
        &format!("PWD={}", folder.display()),
    ] {
        assert!(environment.lines().any(|other| other == line), "no {line}");
    }
    for name in ["INVOCATION_ID", "NOTIFY_SOCKET"] {
        assert!(!environment.contains(name), "{name} is of the server");
    }
    println!("PASS: a program gets its variables, and none of the server's");

    fs::remove_file(folder.join("env")).unwrap();
    app.say(&FromApp::Restart(pane));
    wait_for_file(&folder.join("env"));
    app.is(pane, State::Ended { code: Some(3) });
    println!("PASS: an ended program starts again when the user wants that");

    let killed = app.open(folder, words("sleep 1000"));
    let pid = app.pid(killed);
    let kill = Command::new("kill").args(["-9", &pid.to_string()]).status();
    assert!(kill.unwrap().success());
    app.is(killed, State::Ended { code: None });
    let missing = app.open(folder, words("no-such-program"));
    let why = "there is no program no-such-program".to_owned();
    app.is(missing, State::Failed(why));
    let nowhere = app.open(Path::new("/no/such/folder"), words("cat"));
    let why = "there is no folder /no/such/folder".to_owned();
    app.is(nowhere, State::Failed(why));
    println!("PASS: says why a program is not there");
    let shell_there = app.open(Path::new("/usr/gone/folder"), Vec::new());
    app.wait_for("shell", |app| works_in(app, shell_there, Path::new("/usr")));
    app.close(shell_there);
    println!("PASS: a shell opens in the nearest folder that is still there");

    let last = app.open(folder, shell("seq 100000; echo the end"));
    app.is(last, State::Ended { code: Some(0) });
    view(last, SIZE).shows("the end");
    println!("PASS: the last output of an ended program is still there");
    for pane in [pane, killed, missing, nowhere, last] {
        app.close(pane);
    }

    let pane = app.open(folder, words("env PS1=> sh"));
    let shell = app.pid(pane);
    let mut terminal = view(pane, SIZE);
    terminal.shows(">");
    terminal.run("cd /");
    terminal.run("sh -c 'printf \"\\033]7501;state=working:app=claude-code\\007\\033]0;Work\\007\"; sleep 1'");
    app.wait_for("report", |app| {
        let terminal = &app.terminals[&pane];
        let status = terminal.status.as_ref();
        status.is_some_and(|status| {
            status.activity == Activity::Working && status.app.as_deref() == Some("claude-code")
        }) && terminal.title == "Work"
    });
    app.wait_for("other program in front", |app| {
        let front = app.terminals[&pane].foreground.as_ref();
        front.is_some_and(|front| front.pid != shell && front.folder == Path::new("/"))
    });
    app.wait_for("forgotten report", |app| {
        let terminal = &app.terminals[&pane];
        let front = terminal.foreground.as_ref();
        terminal.status.is_none() && front.is_some_and(|front| front.pid == shell)
    });
    println!("PASS: tells what a program says about itself, until the shell is back");
    app.close(pane);
}

fn layouts(app: &mut App, folder: &Path) {
    let stubborn = "trap '' HUP TERM INT; echo go > ready; while :; do sleep 1; done";
    let pane = app.open(folder, shell(stubborn));
    let pid = app.pid(pane);
    wait_for_file(&folder.join("ready"));
    let began = Instant::now();
    app.close(pane);
    assert!(!is_alive(pid));
    let took = began.elapsed();
    let polite = app.open(folder, words("cat"));
    let pid = app.pid(polite);
    let began = Instant::now();
    app.close(polite);
    assert!(!is_alive(pid));
    println!(
        "PASS: a closed pane ends its program after {:.1?}, or {took:.1?} if that doesn't want to",
        began.elapsed()
    );

    let pane = app.open(folder, shell("echo go >> starts; exec cat"));
    let pid = app.pid(pane);
    for _ in 0..50 {
        app.save();
    }
    let everything = serde_json::to_string(&app.layout).unwrap();
    app.save_text(serde_json::to_string(&Layout::default()).unwrap());
    let mut next = App::connect();
    assert_eq!(next.pid(pane), pid);
    let left = wire::receive::<ToApp<'_>>(&mut app.stream);
    assert_eq!(left.unwrap_err().kind(), ErrorKind::UnexpectedEof);
    *app = next;
    app.save_text(everything);
    assert_eq!(app.pid(pane), pid);
    assert_eq!(fs::read_to_string(folder.join("starts")).unwrap(), "go\n");
    println!("PASS: a program starts once, and stays when a layout forgets it");
    *app = App::connect();
    app.close(pane);
}

/// The app does things at once, or goes away in the middle of them.
fn races(app: &mut App, server: &Server, folder: &Path) {
    let save = |layout: &Layout| FromApp::Save(serde_json::to_string(layout).unwrap());
    for round in 0..20 {
        app.layout.open_space("a".into(), "/".into(), words("cat"));
        app.say(&save(&app.layout));
        let last = app.layout.open_space("b".into(), "/".into(), words("cat"));
        app.say(&save(&app.layout));
        let layout = mem::take(&mut app.layout);
        app.stream.shutdown(Shutdown::Both).unwrap();
        *app = App::connect();
        assert!(app.layout == layout, "round {round} lost {last:?}");
        let panes: Vec<PaneId> = app.layout.panes().map(|pane| pane.id).collect();
        for pane in panes {
            app.layout.close(pane);
        }
        app.save();
    }
    app.wait_for("closed panes", |app| app.terminals.is_empty());
    println!("PASS: everything that an app saved stays when it quits at once");

    let mut stream = UnixStream::connect(wire::socket()).unwrap();
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    let mut both = Vec::new();
    wire::send(&mut both, &hello(palette())).unwrap();
    wire::send(&mut both, &save(&app.layout)).unwrap();
    stream.write_all(&both).unwrap();
    let welcome = wire::receive(&mut stream).unwrap();
    assert!(matches!(welcome, ToApp::Welcome { .. }));
    let saved = wire::receive(&mut stream).unwrap();
    assert!(matches!(saved, ToApp::Saved(Ok(()))));
    println!("PASS: hears what comes together with the first message");
    *app = App::connect();

    let pane = app.open(folder, shell("echo again; exit 3"));
    app.is(pane, State::Ended { code: Some(3) });
    for _ in 0..10 {
        app.say(&FromApp::Restart(pane));
        view(pane, SIZE).shows("again");
    }
    println!("PASS: a terminal that starts again shows for who asked before");
    app.close(pane);

    let hides = "exec </dev/null >/dev/null 2>&1; sleep 0.1; exec >/dev/tty; sleep 1000";
    let pane = app.open(folder, shell(hides));
    app.pid(pane);
    thread::sleep(Duration::from_millis(1500));
    let before = server.work();
    thread::sleep(Duration::from_millis(500));
    let work = server.work() - before;
    assert!(work < 5, "{work} ticks of work for nothing");
    println!("PASS: a terminal that nobody writes to costs nothing");
    app.close(pane);

    let pane = app.open(
        folder,
        shell("printf '\\033]7501;state=working\\007'; sleep 0.2; exit 1"),
    );
    app.is(pane, State::Ended { code: Some(1) });
    assert_eq!(app.terminals[&pane].status, None);
    app.close(pane);

    let pane = app.open(folder, words("cat"));
    app.pid(pane);
    *app = App::connect_with(coloured(1));
    let mut terminal = view(pane, SIZE);
    terminal.wait_for("new colours", |terminal| has_colour(terminal, 1));
    println!("PASS: the colours are those of the newest app");
    app.say(&FromApp::Paint(coloured(2)));
    terminal.wait_for("next colours", |terminal| has_colour(terminal, 2));
    let next = app.open(folder, words("cat"));
    app.pid(next);
    view(next, SIZE).wait_for("next colours", |terminal| has_colour(terminal, 2));
    println!("PASS: they can change, also for the programs that start later");
    *app = App::connect();
    app.close(next);
    app.close(pane);
}

fn coloured(number: u8) -> Palette {
    Palette {
        theme: Theme {
            foreground: [number; 3],
            ..palette().theme
        },
        ..palette()
    }
}

fn has_colour(terminal: &Terminal, number: u8) -> bool {
    let mut runs = terminal.rows.values().flat_map(|row| &row.runs);
    runs.any(|run| run.ink.colour == Colour([number; 3]))
}

fn stuck(app: &mut App, server: &Server, folder: &Path) {
    let quiet = app.open(folder, words("env PS1=> sh"));
    let mut quiet_terminal = view(quiet, SIZE);
    quiet_terminal.shows(">");
    quiet_terminal.run("clear; cat");
    let mut slowest = Duration::ZERO;
    let mut typed = String::new();
    let mut type_a_letter = || {
        if typed.len() == 50 {
            quiet_terminal.key(Key::Enter);
            typed.clear();
        }
        thread::sleep(Duration::from_millis(10));
        let pressed = Instant::now();
        quiet_terminal.key(Key::Text("x".into()));
        typed.push('x');
        quiet_terminal.shows(&typed);
        slowest = slowest.max(pressed.elapsed());
    };

    let line = "0123456789 abcdefghijklmnopqrstuvwxyz\n";
    let text = line.repeat((16 << 20) / line.len());
    // It shows what it gets, so as much comes back. Line by line the kernel only takes 1 MB per second.
    let length = text.len();
    let take = format!("stty -icanon min 1; echo go; head -c {length} > pasted; echo got it");
    let pane = app.open(folder, shell(&take));
    app.pid(pane);
    let mut terminal = view(pane, SIZE);
    terminal.shows("go");
    let began = Instant::now();
    terminal.attached.send(Input::Paste(text.clone()));
    for _ in 0..20 {
        type_a_letter();
    }
    terminal.shows("got it");
    let took = began.elapsed();
    assert!(fs::read_to_string(folder.join("pasted")).unwrap() == text);
    println!("PASS: 16 MB are pasted in {took:.1?}");
    app.close(pane);

    let pane = app.open(folder, words("sleep 1000"));
    app.pid(pane);
    let mut terminal = view(pane, SIZE);
    terminal.attached.send(Input::Paste(text));
    let small = Size::new(50, 10);
    terminal.attached.send(Input::Resize(small));
    terminal.wait_for("new size", |terminal| terminal.size == small);
    type_a_letter();
    app.close(pane);
    println!("PASS: a program that reads nothing holds up nothing");

    let questions = "stty raw -echo; yes \"$(printf '\\033[c\\033[6n')\"";
    let asking = app.open(folder, shell(questions));
    let flood = app.open(folder, shell("seq 3000000; echo > flooded"));
    app.pid(flood);
    let mut stuck = UnixStream::connect(wire::socket()).unwrap();
    let hello = Hello::View {
        pane: flood,
        size: SIZE,
    };
    wire::send(&mut stuck, &hello).unwrap();
    // Nobody reads the changes from now on, and there are many.
    let titles = "while :; do printf '\\033]0;%05000d\\007' 1; done";
    let titled = app.open(folder, shell(titles));
    let began = Instant::now();
    wait_for_file(&folder.join("flooded"));
    let took = began.elapsed();
    while began.elapsed() < Duration::from_secs(3) {
        type_a_letter();
    }
    let is_quiet = |stream: &mut UnixStream| {
        stream
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        wire::receive::<News>(stream).unwrap_err().kind() == ErrorKind::WouldBlock
    };
    wire::receive::<News>(&mut stuck).unwrap();
    assert!(is_quiet(&mut stuck), "more news than it took");
    wire::send(&mut stuck, &FromView::Taken).unwrap();
    let News { frame, .. } = wire::receive(&mut stuck).unwrap();
    assert!(frame.is_some());
    let changed = wire::receive(&mut app.stream).unwrap();
    assert!(matches!(changed, ToApp::Changed(_)));
    assert!(is_quiet(&mut app.stream), "more changes than it took");
    let memory = server.memory();
    assert!(memory < MEMORY, "{memory} MB");
    println!("PASS: 3000000 lines in {took:.1?} for an app that hangs, and {memory} MB of memory");
    view(flood, SIZE).shows("3000000");
    *app = App::connect();
    assert!(!app.terminals[&titled].title.is_empty());
    println!("PASS: the next app gets everything");
    for pane in [asking, flood, titled, quiet] {
        app.close(pane);
    }
    println!("PASS: a key shows after {slowest:.1?} at most, during all that");
}

fn works_in(app: &App, pane: PaneId, folder: &Path) -> bool {
    let terminal = app.terminals.get(&pane);
    let runs = terminal.and_then(|terminal| terminal.foreground.as_ref());
    runs.is_some_and(|runs| runs.folder == folder)
}

fn restarts(mut app: App, server: Server, folder: &Path, layout: &Path) -> Server {
    let again = Command::new(env!("CARGO_BIN_EXE_knui-server"))
        .stderr(Stdio::null())
        .status();
    assert!(!again.unwrap().success());
    println!("PASS: there is one server");

    let pane = app.open(folder, shell("echo go >> restarts; exec cat"));
    app.pid(pane);
    drop(server);
    let server = Server::start();
    thread::sleep(Duration::from_millis(100));
    let starts = || fs::read_to_string(folder.join("restarts")).unwrap();
    assert_eq!(starts(), "go\n", "nothing starts without the app");
    let mut next = App::connect();
    assert_eq!(next.layout, app.layout);
    next.pid(pane);
    next.close(pane);

    // As after the computer was off.
    let (last, gone) = (folder.join("last"), folder.join("gone"));
    let shells = [&last, &gone].map(|place| {
        fs::create_dir_all(place).unwrap();
        let shell = next.open(folder, Vec::new());
        next.pid(shell);
        view(shell, SIZE).run(&format!("cd '{}'", place.display()));
        next.wait_for("folder", |app| works_in(app, shell, place));
        shell
    });
    drop(server);
    fs::remove_dir(gone).unwrap();
    let server = Server::start();
    let mut next = App::connect();
    for (shell, place) in shells.into_iter().zip([&*last, folder]) {
        next.wait_for("folder", |app| works_in(app, shell, place));
        next.close(shell);
    }
    println!("PASS: a shell opens where the last one was, or in the folder of its space");
    drop(server);

    fs::write(layout, "{ this is no layout").unwrap();
    let folders = serde_json::json!({ "0": last }).to_string();
    fs::write(layout.with_file_name("folders.json"), folders).unwrap();
    let server = Server::start();
    let mut app = App::connect();
    assert_eq!(app.layout, Layout::default());
    let aside = layout.with_file_name("layout-unreadable.json");
    let why = app.unreadable.take().unwrap();
    assert!(why.contains(aside.to_str().unwrap()), "{why}");
    assert_eq!(fs::read_to_string(aside).unwrap(), "{ this is no layout");
    let shell = app.open(folder, Vec::new());
    assert_eq!(shell, PaneId(0));
    app.wait_for("folder", |app| works_in(app, shell, folder));
    app.close(shell);
    println!("PASS: the layout stays, and one that can't be read is set aside, with its folders");
    server
}

/// The app itself, which quits right after a change and while the one before is being saved.
fn quits(layout: &Path) {
    // There is none before the first save.
    let saved = || {
        let layout: Layout = serde_json::from_slice(&fs::read(layout).ok()?).unwrap();
        Some(layout.panes().count())
    };
    for round in 0..20 {
        let (wake, woken) = waker();
        let server = env!("CARGO_BIN_EXE_knui-server").into();
        let mut core = Core::start(server, BTreeMap::new(), palette(), wake);
        while core.workspace().is_none() {
            woken.recv_timeout(PATIENCE).unwrap();
            core.update();
        }
        for _ in 0..2 {
            let layout = core.workspace_mut().unwrap().change();
            layout.open_space("s".into(), "/".into(), words("cat"));
            core.update();
            thread::sleep(Duration::from_millis(round % 4));
        }
        let panes = core.workspace().unwrap().layout().panes().count();
        core.quit();
        let deadline = Instant::now() + PATIENCE;
        while saved() != Some(panes) {
            assert!(Instant::now() < deadline, "round {round}: a change is lost");
            thread::sleep(Duration::from_millis(5));
        }
    }
    println!("PASS: the last changes of an app that quits are saved");
}

/// The app itself, which gets other colours while there is no server.
fn paints(server: Server, folder: &Path) {
    let program = folder.join("knui-server");
    symlink(env!("CARGO_BIN_EXE_knui-server"), &program).unwrap();
    let (wake, woken) = waker();
    let mut core = Core::start(program.clone(), BTreeMap::new(), palette(), wake);
    let until = |core: &mut Core, is_there: &dyn Fn(&Core) -> bool| {
        while !is_there(core) {
            woken.recv_timeout(PATIENCE).unwrap();
            core.update();
        }
    };
    until(&mut core, &|core| core.workspace().is_some());
    let layout = core.workspace_mut().unwrap().change();
    let pane = layout.open_space("s".into(), "/".into(), words("cat"));
    core.update();
    let runs = |core: &Core| core.workspace().unwrap().is_running(pane);
    until(&mut core, &runs);

    // Now it can't start another one.
    fs::remove_file(&program).unwrap();
    drop(server);
    until(&mut core, &|core| core.problem().is_some());
    core.paint(coloured(3));
    thread::sleep(Duration::from_secs(1));
    symlink(env!("CARGO_BIN_EXE_knui-server"), &program).unwrap();
    until(&mut core, &runs);
    view(pane, SIZE).wait_for("colours", |terminal| has_colour(terminal, 3));
    println!("PASS: a server gets the colours that changed while there was none");
}

fn main() {
    let Some(folder) = private::folder() else {
        return;
    };
    let state = PathBuf::from(env::var_os("XDG_STATE_HOME").unwrap());
    let folder = folder.join("server");
    fs::create_dir_all(&folder).unwrap();
    let server = Server::start();
    let mut app = App::connect();
    let pane = app.open(&folder, words("env PS1=> sh"));
    app.pid(pane);
    let mut terminal = exercise(&folder, |size| view(pane, size));
    terminal.run("exit 0");
    terminal.wait_for("end", |terminal| terminal.ended.is_some());
    app.is(pane, State::Ended { code: Some(0) });
    app.close(pane);
    programs(&mut app, &folder);
    layouts(&mut app, &folder);
    races(&mut app, &server, &folder);
    stuck(&mut app, &server, &folder);
    let layout = state.join("knui/layout.json");
    let server = restarts(app, server, &folder, &layout);
    quits(&layout);
    paints(server, &folder);
}
