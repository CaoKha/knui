//! knui-server as a service of the user's systemd, killed at random moments. It is a service of the test's
//! own, with its own name, layout and terminals.

mod app;
mod exercise;
mod private;
mod service;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process;
use std::time::{Duration, Instant};
use std::{fs, mem, thread};

use app::{App, is_alive, shell, view, wait_for_file, words};
use exercise::{PATIENCE, SIZE, exercise, palette, waker};
use knui_core::wire::{self, Activity, FromApp, State};
use knui_core::{Core, Input, Key, Layout, Mods, PaneId, Place, launch};
use service::{Random, Service, kill, systemctl, wait_until};

const ROUNDS: u32 = 90;
const MOST_PANES: usize = 8;

/// The app, once a server is there again.
fn next() -> App {
    let socket = wire::socket();
    wait_until("server", || UnixStream::connect(&socket).is_ok());
    let app = App::connect();
    assert_eq!(app.unreadable, None);
    app
}

fn read(file: &Path) -> String {
    fs::read_to_string(file).unwrap_or_default()
}

fn scopes(service: &Service) -> String {
    let scopes = format!("{}-*.scope", service.session);
    systemctl(&["list-units", "--all", "--plain", "--no-legend", &scopes])
}

fn no_scopes(service: &Service) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let left = scopes(service);
        if left.is_empty() {
            return;
        }
        assert!(Instant::now() < deadline, "scopes stay: {left}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// It writes down all that happens, which must not make it slow.
fn works(folder: &Path) {
    let mut app = next();
    let pane = app.open(folder, words("env PS1=> sh"));
    app.pid(pane);
    exercise(folder, |size| view(pane, size));
    app.close(pane);
}

/// The server dies, and the next one has everything.
fn goes_on(service: &Service, folder: &Path) {
    let mut app = next();
    let pane = app.open(folder, words("env PS1=> sh"));
    let pid = app.pid(pane);
    let mut terminal = view(pane, SIZE);
    terminal.shows(">");
    terminal.run("clear; seq 100; echo before");
    terminal.shows("before");
    terminal.run("printf '\\033]0;Work\\007\\033[?2004h'; echo blue > colour");
    wait_for_file(&folder.join("colour"));
    app.wait_for("title", |app| app.terminals[&pane].title == "Work");

    for _ in 0..3 {
        let killed = service.pid();
        kill(killed);
        let began = Instant::now();
        app = next();
        assert_ne!(service.pid(), killed);
        assert_eq!(app.pid(pane), pid);
        assert_eq!(app.terminals[&pane].title, "Work");
        println!(
            "PASS: the next server is there after {:.0?}",
            began.elapsed()
        );
    }
    let mut terminal = view(pane, SIZE);
    terminal.shows("before");
    terminal.attached.send(Input::Wheel {
        at: Place { column: 0, row: 0 },
        steps: 20,
        mods: Mods::default(),
    });
    terminal.shows("20");
    terminal.run("echo after");
    terminal.shows("after");
    // The program asked for the marks around it before the first crash.
    terminal.run("cat -v");
    terminal.attached.send(Input::Paste("pasted".into()));
    terminal.key(Key::Enter);
    terminal.shows("^[[200~pasted^[[201~");
    println!("PASS: the screen, its history, the modes and the title are still there");
    app.close(pane);
}

/// Things that are in the middle of something when the server dies.
fn half_done(service: &Service, folder: &Path) {
    let mut app = next();
    let asks = "stty raw -echo; printf '\\033[c'; echo > asked; exec cat > answers";
    let asking = app.open(folder, shell(asks));
    wait_for_file(&folder.join("asked"));
    let answers = folder.join("answers");
    wait_until("answer", || !read(&answers).is_empty());
    service.kill();
    app = next();
    app.pid(asking);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(read(&answers), "\x1b[?62;22;52c");
    println!("PASS: a question isn't answered again");
    app.close(asking);

    let waits = "while [ ! -e go ]; do sleep 0.01; done; echo the end; exit 7";
    let ends = app.open(folder, shell(waits));
    app.pid(ends);
    service.kill();
    fs::write(folder.join("go"), "").unwrap();
    app = next();
    app.is(ends, State::Ended { code: Some(7) });
    view(ends, SIZE).shows("the end");
    service.kill();
    app = next();
    app.is(ends, State::Ended { code: Some(7) });
    println!("PASS: says how a program ended while there was no server");
    app.say(&FromApp::Restart(ends));
    app.wait_for("restart", |app| {
        app.terminals
            .get(&ends)
            .is_some_and(|ends| ends.state != State::Ended { code: Some(7) })
    });
    app.is(ends, State::Ended { code: Some(7) });
    app.close(ends);

    let works = app.open(folder, words("env PS1=> sh"));
    let own = app.pid(works);
    let terminal = view(works, SIZE);
    terminal.run(
        "sh -c 'printf \"\\033]7501;state=working:app=claude-code\\007\"; echo > works; sleep 2'",
    );
    wait_for_file(&folder.join("works"));
    app.wait_for("report", |app| app.terminals[&works].status.is_some());
    service.kill();
    app = next();
    app.pid(works);
    let status = app.terminals[&works].status.as_ref().unwrap();
    assert_eq!(status.activity, Activity::Working);
    app.wait_for("shell in front", |app| {
        let terminal = &app.terminals[&works];
        let front = terminal.foreground.as_ref();
        terminal.status.is_none() && front.is_some_and(|front| front.pid == own)
    });
    println!("PASS: what an agent does is still known, until the shell is back");
    app.close(works);
}

fn closing(service: &Service, folder: &Path) {
    let mut app = next();
    let pane = app.open(folder, words("env PS1=> bash --norc -i"));
    app.pid(pane);
    let terminal = view(pane, SIZE);
    let stays = "trap '' HUP TERM INT; echo $$ > $1; while :; do sleep 0.1; done";
    fs::write(folder.join("stays"), stays).unwrap();
    terminal.run("setsid sh ./stays away &");
    terminal.run("sh ./stays job");
    let programs = ["away", "job"].map(|name| {
        let pid = wait_for_file(&folder.join(name));
        pid.trim().parse::<u32>().unwrap()
    });
    let began = Instant::now();
    app.layout.close(pane);
    app.save();
    let layout = mem::take(&mut app.layout);
    service.kill();
    app = next();
    let took = began.elapsed();
    assert!(
        took < Duration::from_secs(1),
        "the next server takes {took:.1?}"
    );
    assert_eq!(app.layout, layout);
    app.wait_for("closed pane", |app| !app.terminals.contains_key(&pane));
    assert!(!programs.iter().any(|pid| is_alive(*pid)));
    println!(
        "PASS: a closed pane ends all that it started after {:.1?}, and a server that starts then takes {took:.0?}",
        began.elapsed()
    );

    let script = "setsid sh ./stays left & while [ ! -e left ]; do sleep 0.01; done";
    let pane = app.open(folder, shell(script));
    let left = wait_for_file(&folder.join("left"));
    let left = left.trim().parse().unwrap();
    app.is(pane, State::Ended { code: Some(0) });
    let layout = mem::take(&mut app.layout);
    app.save();
    thread::sleep(Duration::from_millis(300));
    assert!(is_alive(left));
    app.layout = layout;
    app.close(pane);
    assert!(!is_alive(left));
    println!("PASS: what a program left behind only ends with its pane");
}

/// The app asks before it closes a space with these.
fn names_what_ends(folder: &Path, program: &Path) {
    let (wake, woken) = waker();
    let mut core = Core::start(program.into(), BTreeMap::new(), palette(), wake);
    let wait_for = |core: &mut Core, is_there: &dyn Fn(&Core) -> bool| {
        while !is_there(core) {
            woken.recv_timeout(PATIENCE).unwrap();
            core.update();
        }
    };
    wait_for(&mut core, &|core| core.workspace().is_some());
    let layout = core.workspace_mut().unwrap().change();
    let pane = layout.open_space("s".into(), folder.to_str().unwrap().into(), Vec::new());
    core.update();
    let at_work = |core: &Core| {
        let workspace = core.workspace().unwrap();
        workspace.at_work(workspace.layout().space_of(pane).unwrap())
    };
    let is_ready =
        |core: &Core| core.workspace().unwrap().is_running(pane) && at_work(core).is_empty();
    wait_for(&mut core, &is_ready);
    let terminal = view(pane, SIZE);
    terminal.run("sh -c 'sleep 60; :' & setsid --fork tail -f /dev/null; echo > detached");
    wait_for_file(&folder.join("detached"));
    let deadline = Instant::now() + PATIENCE;
    loop {
        core.update();
        let mut names = at_work(&core);
        names.sort();
        if names == ["sh", "tail"] {
            break;
        }
        assert!(Instant::now() < deadline, "at work: {names:?}");
        thread::sleep(Duration::from_millis(20));
    }
    core.workspace_mut().unwrap().change().close_space(pane);
    core.update();
    wait_for(&mut core, &|core| {
        core.workspace().unwrap().layout().closing().is_empty()
    });
    core.quit();
    println!("PASS: a program that detached itself is named before its space closes");
}

/// A shell in a folder whose name is no text, such as from an old archive.
fn odd_folder(service: &Service, folder: &Path) {
    let odd = folder.join(OsStr::from_bytes(b"caf\xe9"));
    fs::create_dir(&odd).unwrap();
    let mut app = next();
    let pane = app.open(folder, words("env PS1=> sh"));
    app.pid(pane);
    let server = service.pid();
    view(pane, SIZE).run("cd caf*");
    app.wait_for("folder", |app| {
        let front = app.terminals[&pane].foreground.as_ref();
        front.is_some_and(|front| front.folder == folder.join("caf\u{fffd}"))
    });
    assert_eq!(service.pid(), server);
    println!("PASS: a folder whose name is no text doesn't end the server");
    app.close(pane);
}

/// The layout doesn't have a program that runs.
fn without_a_pane(service: &Service, folder: &Path) {
    let mut app = next();
    let pane = app.open(folder, words("cat"));
    let pid = app.pid(pane);
    app.layout = Layout::default();
    app.save();
    service.kill();
    app = next();
    assert_eq!(app.pid(pane), pid);
    let terminal = app.terminals[&pane].clone();
    assert_eq!(terminal.command, words("cat"));
    app.layout.adopt(pane, terminal.command, terminal.folder);
    app.save();
    assert_eq!(app.pid(pane), pid);
    println!("PASS: a program that the layout forgot can have a pane again");
    app.close(pane);
}

/// What the last server left can't be read.
fn broken(service: &Service, folder: &Path) {
    let mut app = next();
    let pane = app.open(folder, words("env PS1=> sh"));
    let pid = app.pid(pane);
    let mut terminal = view(pane, SIZE);
    terminal.shows(">");
    terminal.run("trap 'echo drawn again' WINCH; echo > trapped");
    wait_for_file(&folder.join("trapped"));
    let files = Path::new("/proc")
        .join(service.pid().to_string())
        .join("fd");
    let mut broken = 0;
    for file in fs::read_dir(files).unwrap() {
        let file = file.unwrap().path();
        if fs::read_link(&file).is_ok_and(|link| link.starts_with("/memfd:knui (deleted)")) {
            let file = fs::File::options().write(true).open(file).unwrap();
            file.write_all_at(&[0xff; 500], 24).unwrap();
            broken += 1;
        }
    }
    assert_eq!(broken, 2);
    service.kill();
    app = next();
    assert_eq!(app.pid(pane), pid);
    let mut terminal = view(pane, SIZE);
    terminal.run("echo still here");
    terminal.shows("still here");
    terminal.shows("drawn again");
    println!("PASS: a program goes on when its screen is lost");
    app.close(pane);
}

/// There is another build of the server.
fn update(service: &Service, folder: &Path, program: &Path) {
    let mut app = next();
    let pane = app.open(folder, shell("echo go >> update; echo old; exec cat"));
    let pid = app.pid(pane);
    view(pane, SIZE).shows("old");
    let server = service.pid();
    launch(program).unwrap();
    assert_eq!(service.pid(), server, "the same build isn't started again");
    let new = program.with_extension("new");
    fs::copy(program, &new).unwrap();
    fs::rename(&new, program).unwrap();
    let began = Instant::now();
    launch(program).unwrap();
    let took = began.elapsed();
    assert_ne!(service.pid(), server);
    app = next();
    assert_eq!(app.pid(pane), pid);
    view(pane, SIZE).shows("old");
    assert_eq!(read(&folder.join("update")), "go\n");
    println!("PASS: a new build takes over in {took:.0?}, and the programs go on");
    let moved = program.with_file_name("moved 100% $HOME");
    fs::rename(program, &moved).unwrap();
    launch(&moved).unwrap();
    app = next();
    assert_eq!(app.pid(pane), pid);
    println!("PASS: also from another place");
    app.close(pane);
}

fn random_kills(service: &Service, folder: &Path) {
    let seed = u64::from(process::id()) << 8 | 1;
    println!("seed {seed}");
    let mut random = Random(seed);
    let mut app = next();
    let counts = "i=0; while :; do i=$((i+1)); echo line $i; done";
    let busy = app.open(folder, shell(counts));
    app.pid(busy);
    // The file where each program writes that it started, and its process once that is known.
    let mut programs: BTreeMap<PaneId, (PathBuf, Option<u32>)> = BTreeMap::new();
    let (mut opened, mut kept, mut failed) = (0, 0, 0);
    let mut slowest = Duration::ZERO;
    for round in 0..ROUNDS {
        for _ in 0..random.below(3) {
            let panes: Vec<PaneId> = programs.keys().copied().collect();
            if !panes.is_empty() && (panes.len() >= MOST_PANES || random.below(3) == 0) {
                let pane = panes[random.below(panes.len() as u64) as usize];
                programs.remove(&pane);
                app.layout.close(pane);
            } else {
                let file = folder.join(format!("started-{opened}"));
                opened += 1;
                let script = format!("echo $$ >> {}; exec cat", file.display());
                let layout = &mut app.layout;
                let pane = layout.open_space("s".into(), "/".into(), shell(&script));
                programs.insert(pane, (file, None));
            }
            let layout = serde_json::to_string(&app.layout).unwrap();
            app.say(&FromApp::Save(layout));
        }
        // Often while programs start.
        let most = if round % 2 == 0 { 20_000 } else { 300_000 };
        thread::sleep(Duration::from_micros(random.below(most)));
        let began = Instant::now();
        service.kill();
        let layout = app.layout;
        app = next();
        slowest = slowest.max(began.elapsed());
        app.layout = layout;
        app.save();
        for (pane, (file, known)) in &mut programs {
            let is_over = |app: &App| {
                let terminal = app.terminals.get(pane);
                terminal.is_some_and(|terminal| terminal.state != State::Starting)
            };
            app.wait_for("terminal", is_over);
            match (&app.terminals[pane].state, *known) {
                (State::Running { pid }, None) => *known = Some(*pid),
                (State::Running { pid }, Some(known)) => {
                    assert_eq!(*pid, known, "round {round}: {pane:?}");
                    kept += 1;
                }
                (State::Failed(why), None) => {
                    assert_eq!(read(file), "", "round {round}: {pane:?} ran: {why}");
                    failed += 1;
                    app.say(&FromApp::Restart(*pane));
                    app.wait_for("restart", |app| {
                        let terminal = app.terminals.get(pane);
                        terminal
                            .is_some_and(|terminal| matches!(terminal.state, State::Running { .. }))
                    });
                    *known = Some(app.pid(*pane));
                }
                (state, known) => panic!("round {round}: {pane:?} {known:?} is {state:?}"),
            }
        }
        app.pid(busy);
    }
    for (file, known) in programs.values() {
        assert_eq!(wait_for_file(file), format!("{}\n", known.unwrap()));
    }
    let mut terminal = view(busy, SIZE);
    let numbers = |rows: &[&str]| -> Vec<u64> {
        let numbers = rows.iter().filter_map(|row| row.strip_prefix("line "));
        numbers.filter_map(|number| number.parse().ok()).collect()
    };
    terminal.wait_for("lines", |terminal| {
        let lines = numbers(&terminal.text());
        lines.len() > 20 && lines.is_sorted()
    });
    println!(
        "PASS: {ROUNDS} kills of the server, {opened} programs: {kept} times one was still the same, \
         none started twice, {failed} had to be started by hand, and the app waited {slowest:.0?} at most"
    );

    let panes: Vec<PaneId> = app.layout.panes().map(|pane| pane.id).collect();
    for pane in panes {
        app.close(pane);
    }
    let started = (0..opened).filter_map(|number| {
        let started = read(&folder.join(format!("started-{number}")));
        assert!(started.lines().count() <= 1, "started twice: {started:?}");
        started.trim().parse::<u32>().ok()
    });
    let started: Vec<u32> = started.collect();
    wait_until("end of all programs", || {
        !started.iter().any(|pid| is_alive(*pid))
    });
    wait_until("empty store", || service.show("NFileDescriptorStore") == 0);
    no_scopes(service);
    println!("PASS: nothing is left of the closed ones");
}

/// Panes that close while their program is on the way to its scope.
fn closed_at_once(service: &Service, folder: &Path) {
    let mut app = next();
    for delay in 0..100 {
        let pane = app.open(folder, words("cat"));
        thread::sleep(Duration::from_micros(200) * delay);
        app.close(pane);
    }
    no_scopes(service);
    println!("PASS: nothing is left of panes that closed at once");
}

fn main() {
    let Some((service, folder)) = Service::prepare("recovery") else {
        return;
    };
    let program = folder.join("knui-server");
    fs::copy(env!("CARGO_BIN_EXE_knui-server"), &program).unwrap();
    launch(&program).unwrap();
    works(&folder);
    goes_on(&service, &folder);
    half_done(&service, &folder);
    closing(&service, &folder);
    closed_at_once(&service, &folder);
    without_a_pane(&service, &folder);
    broken(&service, &folder);
    odd_folder(&service, &folder);
    names_what_ends(&folder, &program);
    update(&service, &folder, &program);
    random_kills(&service, &folder);
}
