//! Agents go on with their conversation after the computer was off. knui-server is a service of the user's
//! systemd, and scripts take the place of the agents.

#[expect(dead_code, reason = "other tests need more of it")]
mod app;
#[expect(dead_code, reason = "other tests need more of it")]
mod exercise;
mod private;
#[expect(dead_code, reason = "other tests need more of it")]
mod service;

use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs, thread};

use app::{App, view};
use exercise::{SIZE, Terminal, palette};
use knui_core::wire::{self, Agent, Hello};
use knui_core::{Key, PaneId, launch};
use service::{Service, systemctl, wait_until};

/// Writes what the real one writes about itself. `quit` ends it.
const CLAUDE: &str = r#"#!/bin/bash
talk=talk-$$
[ "$1" = --resume ] && talk=$2
project=$CLAUDE_CONFIG_DIR/projects/$(pwd | sha256sum | cut -c1-8)
mkdir -p "$project" "$CLAUDE_CONFIG_DIR/sessions"
[ "$1" = silent ] || touch "$project/$talk.jsonl"
started=$(sed 's/.*) //' /proc/$$/stat | cut -d' ' -f20)
echo "{\"sessionId\":\"$talk\",\"cwd\":\"$PWD\",\"procStart\":\"$started\"}" > "$CLAUDE_CONFIG_DIR/sessions/$$.json"
echo "claude $* in $PWD" >> "$LOG"
echo "this is $talk"
while read -r line; do [ "$line" = quit ] && exit; echo "heard $line"; done
"#;

/// Uses the Program Resume Protocol. `quit` ends it, and `wrong` reports without the token.
const PI: &str = r#"#!/bin/bash
report() {
  body="pid=$$:time=$(date +%s):argv=$(for word in "$@"; do printf %s "$word" | base64 -w0; printf ,; done | sed 's/,$//')"
  printf '\033]7577;%s:mac=%s\033\\' "$body" "$(printf %s "$body:$token" | sha256sum | cut -d' ' -f1)"
}
token=$OSC7577_TOKEN
unset OSC7577_TOKEN
printf '%s|' pi "$@" "$PWD" >> "$LOG"; echo >> "$LOG"
report pi --session 'a "b" $(touch bad); `touch bad` é'
echo "this is pi"
while read -r line; do
  [ "$line" = quit ] && exit
  [ "$line" = again ] && report pi --session 2
  [ "$line" = wrong ] && token=other && report pi --session 3 && printf '\033]0;wrong\007'
done
"#;

struct Test {
    service: Service,
    folder: PathBuf,
    program: PathBuf,
}

impl Test {
    /// The app, on a server that runs or starts now.
    fn app(&self) -> App {
        launch(&self.program).unwrap();
        wait_until("server", || UnixStream::connect(wire::socket()).is_ok());
        let home = self.folder.to_str().unwrap().to_owned();
        let session = [
            ("HOME", home.clone()),
            ("SHELL", "/bin/bash".to_owned()),
            ("LOG", format!("{home}/log")),
        ];
        App::greet(&Hello::App {
            session: session.map(|(name, value)| (name.to_owned(), value)).into(),
            palette: palette(),
        })
    }

    /// Ends the server and all programs in one go, as systemd does when the computer turns off.
    fn turn_off(&self) {
        let session = &self.service.session;
        let units = systemctl(&[
            "list-units",
            "--plain",
            "--no-legend",
            &format!("{session}-*"),
        ]);
        let units = units.lines().filter_map(|line| line.split(' ').next());
        let units: Vec<&str> = units.collect();
        assert!(units.len() > 1, "{units:?}");
        let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").unwrap());
        let off = format!("{session}-off.target");
        let file = runtime.join("systemd/user").join(&off);
        fs::write(&file, format!("[Unit]\nConflicts={}\n", units.join(" "))).unwrap();
        systemctl(&["daemon-reload"]);
        systemctl(&["start", &off]);
        let left = || {
            systemctl(&[
                "list-units",
                "--plain",
                "--no-legend",
                &format!("{session}-*.scope"),
            ])
        };
        wait_until("end of all programs", || left().is_empty());
        assert_eq!(self.service.pid(), 0);
        systemctl(&["stop", &off]);
        fs::remove_file(file).unwrap();
        systemctl(&["daemon-reload"]);
    }

    /// Lets the settings of new shells wait here, or go on.
    fn hold(&self, name: &str, holds: bool) {
        let file = self.folder.join(name);
        if holds {
            fs::write(file, "").unwrap();
        } else {
            fs::remove_file(file).unwrap();
        }
    }

    /// What the agents that started since the last call said, in any order.
    fn started(&self, count: usize) -> Vec<String> {
        let log = self.folder.join("log");
        let read = || fs::read_to_string(&log).unwrap_or_default();
        wait_until("start", || read().lines().count() >= count);
        // Others would come soon.
        thread::sleep(Duration::from_millis(400));
        let mut lines: Vec<String> = read().lines().map(str::to_owned).collect();
        lines.sort();
        fs::remove_file(log).unwrap();
        lines
    }
}

/// Runs a line once the shell is there.
fn run(app: &mut App, pane: PaneId, line: &str) -> Terminal {
    let own = app.pid(pane);
    app.wait_for("shell", |app| {
        let front = app
            .terminals
            .get(&pane)
            .and_then(|terminal| terminal.foreground.as_ref());
        front.is_some_and(|front| front.pid == own)
    });
    let mut terminal = view(pane, SIZE);
    terminal.shows(">");
    terminal.run(line);
    terminal
}

/// Once claude has the terminal. The shell would take what comes before that.
fn takes_lines(app: &mut App, pane: PaneId) {
    app.wait_for("claude in front", |app| {
        let front = app.terminals[&pane].foreground.as_ref();
        front.is_some_and(|front| front.name == "claude")
    });
}

/// The words that go on with the agent of a pane.
fn known(app: &mut App, pane: PaneId, what: &str, is_it: impl Fn(Option<&Agent>) -> bool) {
    app.wait_for(what, |app| {
        let terminal = app.terminals.get(&pane);
        is_it(terminal.and_then(|terminal| terminal.agent.as_deref()))
    });
}

fn is_session(session: &str) -> impl Fn(Option<&Agent>) -> bool {
    move |agent| agent.is_some_and(|agent| agent.command.last().unwrap() == session)
}

fn agents(test: &Test) {
    let mut app = test.app();
    let place = |name: &str| {
        let place = test.folder.join(name);
        fs::create_dir_all(&place).unwrap();
        place
    };
    let (one, two) = (place("o'ne é_1"), place("two"));
    let some = |agent: Option<&Agent>| agent.is_some();

    let in_shell = app.open(&test.folder, Vec::new());
    run(
        &mut app,
        in_shell,
        &format!("cd \"{}\"; claude", one.display()),
    );
    known(&mut app, in_shell, "claude", some);
    let command = ["/bin/bash", "-lic", "exec claude"].map(str::to_owned);
    let alone = app.open(&two, command.to_vec());
    known(&mut app, alone, "claude", some);
    let pi = app.open(&two, Vec::new());
    run(&mut app, pi, "pi");
    known(&mut app, pi, "pi", some);
    let [first, second] = [in_shell, alone].map(|pane| {
        let agent = app.terminals[&pane].agent.as_ref().unwrap();
        agent.command.last().unwrap().clone()
    });

    // None of these has something to go on with.
    let left = app.open(&two, Vec::new());
    let terminal = run(&mut app, left, "claude");
    known(&mut app, left, "claude", some);
    takes_lines(&mut app, left);
    terminal.run("quit");
    known(&mut app, left, "end of claude", |agent| agent.is_none());
    let silent = app.open(&two, Vec::new());
    let mut terminal = run(&mut app, silent, "claude silent");
    takes_lines(&mut app, silent);
    terminal.run("hello");
    terminal.shows("heard hello");
    let gone = app.open(&test.folder, Vec::new());
    let line = format!("cd {}; claude", place("gone").display());
    run(&mut app, gone, &line);
    known(&mut app, gone, "claude", some);
    test.started(6);
    drop(app);
    test.turn_off();
    fs::rename(test.folder.join("gone"), test.folder.join("moved")).unwrap();

    let mut app = test.app();
    let expected = |in_first: &Path| {
        let mut expected = vec![
            format!("claude --resume {first} in {}", in_first.display()),
            format!("claude --resume {second} in {}", two.display()),
            format!(
                "pi|--session|a \"b\" $(touch bad); `touch bad` é|{}|",
                two.display()
            ),
        ];
        expected.sort();
        expected
    };
    assert_eq!(test.started(3), expected(&one));
    assert!(!two.join("bad").exists());
    view(gone, SIZE).wait_for("reason", |terminal| {
        let mut lines = terminal.text().into_iter();
        lines.any(|line| line.starts_with("Error: can't run [\"claude\", \"--resume\", "))
    });
    println!("PASS: agents go on with their conversation, each in its folder");

    for (pane, talk) in [(in_shell, &first), (alone, &second)] {
        view(pane, SIZE).shows(&format!("this is {talk}"));
    }
    known(&mut app, in_shell, "claude", is_session(&first));
    let mut terminal = view(in_shell, SIZE);
    terminal.key(Key::Text("\u{1a}".to_owned()));
    let own = app.pid(in_shell);
    app.wait_for("shell", |app| {
        let front = app.terminals[&in_shell].foreground.as_ref();
        front.is_some_and(|front| front.pid == own)
    });
    known(&mut app, in_shell, "claude that waits", is_session(&first));
    terminal.run("fg");
    takes_lines(&mut app, in_shell);
    terminal.run("hello");
    terminal.shows("heard hello");
    terminal.run("quit");
    known(&mut app, in_shell, "end of claude", |agent| agent.is_none());
    terminal.run("echo o; echo k");
    terminal.shows("k");
    println!("PASS: the shell can suspend it, and is there when it ends");

    // The next server knows the token.
    test.service.kill();
    drop(app);
    let mut app = test.app();
    known(&mut app, pi, "pi", some);
    view(pi, SIZE).run("again");
    known(&mut app, pi, "new report", is_session("2"));
    view(pi, SIZE).run("wrong");
    app.wait_for("title", |app| app.terminals[&pi].title == "wrong");
    known(&mut app, pi, "old report", is_session("2"));
    println!("PASS: only reports with the token count, also after a crash of the server");

    drop(app);
    test.turn_off();
    let mut app = test.app();
    let again = [
        format!("claude --resume {second} in {}", two.display()),
        format!("pi|--session|2|{}|", two.display()),
    ];
    assert_eq!(test.started(2), again);
    println!("PASS: they do so each time, but not once the user ended them");
    for pane in app.layout.panes().map(|pane| pane.id).collect::<Vec<_>>() {
        app.close(pane);
    }
}

/// Keys that come before the prompt are the user's.
fn early_keys(test: &Test) {
    let mut app = test.app();
    let pane = app.open(&test.folder, Vec::new());
    run(&mut app, pane, "claude");
    known(&mut app, pane, "claude", |agent| agent.is_some());
    test.started(1);
    drop(app);
    test.turn_off();
    test.hold("slow", true);
    let mut app = test.app();
    app.pid(pane);
    let mut terminal = view(pane, SIZE);
    terminal.run("echo mi''ne");
    // It has to be there before the prompt.
    thread::sleep(Duration::from_millis(200));
    test.hold("slow", false);
    terminal.shows("mine");
    thread::sleep(Duration::from_millis(500));
    assert!(!test.folder.join("log").exists());
    app.close(pane);
    println!("PASS: what the user types before the prompt stays whole");
}

/// The computer or the server can stop again before the agents are back.
fn interrupted(test: &Test) {
    let mut app = test.app();
    let in_shell = app.open(&test.folder, Vec::new());
    run(&mut app, in_shell, "claude");
    let command = ["/bin/bash", "-lic", "exec claude"].map(str::to_owned);
    let alone = app.open(&test.folder, command.to_vec());
    let panes = [in_shell, alone];
    let [first, second] = panes.map(|pane| {
        known(&mut app, pane, "claude", |agent| agent.is_some());
        let agent = app.terminals[&pane].agent.as_ref().unwrap();
        let folder = test.folder.display();
        format!("claude --resume {} in {folder}", agent.command[2])
    });
    test.started(2);
    drop(app);
    test.turn_off();
    test.hold("slow", true);
    for _ in 0..2 {
        let mut app = test.app();
        for pane in panes {
            app.pid(pane);
        }
        drop(app);
        test.turn_off();
    }
    let mut app = test.app();
    for pane in panes {
        app.pid(pane);
    }
    test.service.kill();
    drop(app);
    let app = test.app();
    test.hold("slow", false);
    // Nobody knows what the user typed in the shell by now.
    assert_eq!(test.started(1), std::slice::from_ref(&second));
    drop(app);
    test.turn_off();
    let mut app = test.app();
    let mut all = [first, second];
    all.sort();
    assert_eq!(test.started(2), all);
    for pane in panes {
        app.close(pane);
    }
    println!(
        "PASS: a conversation is not lost if the computer or the server stops before it is back"
    );
}

/// The settings of a shell can ask something, which knui must not answer.
fn question(test: &Test) {
    let mut app = test.app();
    let pane = app.open(&test.folder, Vec::new());
    run(&mut app, pane, "claude");
    known(&mut app, pane, "claude", |agent| agent.is_some());
    test.started(1);
    drop(app);
    test.turn_off();
    test.hold("asks", true);
    let mut app = test.app();
    app.pid(pane);
    view(pane, SIZE).shows("answer <>");
    test.started(1);
    test.hold("asks", false);
    app.close(pane);
    println!("PASS: a question of the shell's settings is left to the user");
}

/// The panes of a new layout have the numbers of the old ones again.
fn new_layout(test: &Test) {
    let mut app = test.app();
    let pane = app.open(&test.folder, Vec::new());
    run(&mut app, pane, "claude");
    known(&mut app, pane, "claude", |agent| agent.is_some());
    test.started(1);
    drop(app);
    test.turn_off();
    let state = PathBuf::from(env::var_os("XDG_STATE_HOME").unwrap());
    let state = state.join(&test.service.session);
    fs::write(state.join("layout.json"), "broken").unwrap();
    let mut app = test.app();
    for _ in 0..=pane.0 {
        let new = app.open(&test.folder, Vec::new());
        run(&mut app, new, "echo o; echo k").shows("k");
    }
    thread::sleep(Duration::from_millis(400));
    assert!(!test.folder.join("log").exists());
    println!("PASS: a new layout has nothing of the old one");
}

fn main() {
    let Some((service, folder)) = Service::prepare("agents") else {
        return;
    };
    let programs = folder.join("programs");
    fs::create_dir_all(&programs).unwrap();
    for (name, script) in [("claude", CLAUDE), ("pi", PI)] {
        let file = programs.join(name);
        fs::write(&file, script).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    // Only the settings of the shell know where they are.
    let home = folder.display();
    let settings = format!(
        "export PATH=\"{home}/programs:$PATH\" CLAUDE_CONFIG_DIR=\"{home}/claude\"\n\
         while [ -e \"{home}/slow\" ]; do sleep 0.05; done\n\
         [ -e \"{home}/asks\" ] && {{ read -rsn1 -t 1; echo \"answer <$REPLY>\"; }}\nPS1='>\n'\n"
    );
    for file in [".bashrc", ".bash_profile"] {
        fs::write(folder.join(file), &settings).unwrap();
    }
    // A shell has to read this too.
    let program = folder.join("the knui-server");
    fs::copy(env!("CARGO_BIN_EXE_knui-server"), &program).unwrap();
    let test = Test {
        service,
        folder,
        program,
    };
    agents(&test);
    early_keys(&test);
    interrupted(&test);
    question(&test);
    new_layout(&test);
}
