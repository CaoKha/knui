//! The commands for scripts, with the real program and a server of the test's own, while an app is connected.

#[expect(dead_code, reason = "the other tests use the rest")]
mod app;
#[expect(dead_code, reason = "the other tests use the rest")]
mod exercise;
mod private;
#[expect(dead_code, reason = "the other tests use the rest")]
mod service;

use std::collections::BTreeMap;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, Instant};
use std::{fs, thread};

use app::{App, is_alive, shell, view, wait_for_file, words};
use exercise::{SIZE, Terminal};
use knui_core::wire::{self, FromApp, State};
use knui_core::{Input, Key, Mods, PaneId, Place};
use serde_json::{Value, json};
use service::{Service, systemctl, wait_until};

/// It says what it does as an agent would, and works for a second on each text.
const AGENT: &str = r#"
stty -echo
say() { printf '\033]7501;state=%s:app=stub%s\033\\' "$1" "$2"; }
sleep 1000 &
echo $! > child
printf '\033[?2004h'
say idle
while read -r line; do
  text=${line#??????}
  case $line in
    *'[200~'*'[201~') all=${text%??????} ;;
    *'[200~'*) all=$text; continue ;;
    *'[201~') all="$all+${line%??????}" ;;
    *) all="$all+$line"; continue ;;
  esac
  say working
  sleep 1
  echo "got $all"
  case $all in
    ask*) say blocked ;;
    # "tests: still running"
    *) say working :msg=dGVzdHM6IHN0aWxsIHJ1bm5pbmc=; sleep 1; say done :msg=dGVzdHM6IHN0aWxsIHJ1bm5pbmc= ;;
  esac
done
"#;

/// It asks for something just after a paste, and keeps the keys that it gets then.
const LATE: &str = r#"
stty raw -echo
printf '\033]7501;state=idle\033\\'
head -c 1 > /dev/null
sleep 0.05
printf '\033]7501;state=blocked\033\\'
exec cat > keys
"#;

/// It and what it starts only end when they must.
const STUBBORN: &str = "trap '' HUP TERM; sleep 1000 & echo $! > child; while :; do sleep 1; done";

fn ask(words: &[&str]) -> Output {
    let program = env!("CARGO_BIN_EXE_knui-server");
    Command::new(program).args(words).output().unwrap()
}

/// What it says.
fn said(words: &[&str]) -> String {
    let done = ask(words);
    let why = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{words:?}: {why}");
    String::from_utf8(done.stdout).unwrap()
}

/// Why it doesn't do that.
fn refused(words: &[&str]) -> String {
    let done = ask(words);
    assert_eq!(done.status.code(), Some(1), "{words:?}");
    String::from_utf8(done.stderr).unwrap()
}

fn json(words: &[&str]) -> Value {
    serde_json::from_str(&said(words)).unwrap()
}

fn names(words: &[&str]) -> Vec<String> {
    let list = json(words);
    let terminals = list["terminals"].as_array().unwrap().iter();
    let names = terminals.filter_map(|terminal| terminal["name"].as_str());
    names.map(str::to_owned).collect()
}

fn run(name: &str, folder: &Path, command: &[String]) -> PaneId {
    let folder = folder.to_str().unwrap();
    let mut words = vec!["run", "--name", name, "--cwd", folder, "--"];
    words.extend(command.iter().map(|word| &**word));
    address(&json(&words))
}

fn address(terminal: &Value) -> PaneId {
    PaneId::at(terminal["address"].as_str().unwrap()).unwrap()
}

/// The app is still the one that hears of everything, and its view still shows what the shell writes.
fn is_undisturbed(app: &mut App, view: &mut Terminal, word: &str) {
    view.run(&format!("echo {word}"));
    view.shows(word);
    app.save();
}

/// As the app does for a terminal without a pane.
fn adopt(app: &mut App, pane: PaneId) {
    app.pid(pane);
    let terminal = app.terminals[&pane].clone();
    app.layout.adopt(pane, terminal.command, terminal.folder);
    app.save();
}

fn adopt_ended(app: &mut App, pane: PaneId) {
    let terminal = app.terminals[&pane].clone();
    app.layout.adopt(pane, terminal.command, terminal.folder);
    app.save();
}

fn an_agent(app: &mut App, view: &mut Terminal, folder: &Path) {
    let labels = ["--label", "issue=ABC-7", "--label", "herdr.space=sp1"];
    let mut words = vec!["run", "--bg", "--no-parent", "--outlive-parent", "--keep"];
    words.extend(["--name", "abc-7", "--cwd", folder.to_str().unwrap()]);
    words.extend(labels);
    words.extend(["--", "sh", "-c", AGENT]);
    let start = Instant::now();
    let ran = json(&words);
    assert!(start.elapsed().as_secs() < 5);
    let pane = address(&ran);
    assert_eq!(ran["state"], "live");
    adopt(app, pane);
    is_undisturbed(app, view, "first");
    println!("PASS: a script starts a program, and the app gets it and stays the app");

    assert!(refused(&words).contains("abc-7 runs already"));
    let known = json(&["get", "abc-7"]);
    let labels = json!({"issue": "ABC-7", "herdr.space": "sp1"});
    for (key, value) in [
        ("name", json!("abc-7")),
        ("cwd", json!(folder)),
        ("labels", labels),
        ("exit_code", Value::Null),
    ] {
        assert_eq!(known[key], value);
    }
    assert_eq!(
        json(&["get", ran["address"].as_str().unwrap()])["name"],
        "abc-7"
    );
    assert_eq!(
        names(&["ls", "--json", "--label", "issue=ABC-7"]),
        ["abc-7"]
    );
    assert_eq!(names(&["ls", "--label", "issue=ABC-8"]), [""; 0]);
    let all = json(&["ls"]);
    assert_eq!(all["terminals"].as_array().unwrap().len(), 2);
    assert_eq!(all["terminals"][0]["name"], Value::Null);
    println!("PASS: a script finds it by its name, address and labels");

    let status = || json(&["get", "abc-7"])["status"].clone();
    wait_until("idle agent", || status()["state"] == "idle");
    said(&["send", "abc-7", "- one\ntwo \"$x\"\nthree"]);
    wait_until("agent at work", || status()["state"] == "working");
    assert!(refused(&["wait", "abc-7", "--timeout", "0"]).contains("still works"));
    said(&["wait", "abc-7", "--timeout", "10"]);
    let done = json!({"state": "done", "app": "stub", "msg": "tests: still running"});
    assert_eq!(status(), done);
    let screen = said(&["read", "abc-7", "--lines", "40"]);
    assert_eq!(screen, "got - one+two \"$x\"+three\n");
    is_undisturbed(app, view, "second");
    println!("PASS: a script sends a text of some lines, waits and reads what came of it");

    said(&["send", "abc-7", "ask me"]);
    wait_until("question", || status()["state"] == "blocked");
    assert!(refused(&["send", "abc-7", "yes"]).contains("waits for an answer"));
    said(&["send", "abc-7", "forced", "--force"]);
    said(&["wait", "abc-7", "--timeout", "10"]);
    let looks = view_of(pane);
    looks.key(Key::Escape);
    said(&["send", "abc-7", "after a key that types nothing"]);
    looks.key(Key::Text("half a line".into()));
    let is_typed = || !ask(&["send", "abc-7", "other"]).status.success();
    wait_until("draft", is_typed);
    let enter = Mods {
        shift: true,
        ..Mods::default()
    };
    looks.attached.send(Input::Key(Key::Enter, enter));
    assert!(refused(&["send", "abc-7", "other"]).contains("types something"));
    looks.key(Key::Enter);
    wait_until("no draft", || {
        ask(&["send", "abc-7", "other"]).status.success()
    });
    println!("PASS: a script doesn't answer for the user, or write into what they type");

    let (pid, child) = (app.pid(pane), wait_for_file(&folder.join("child")));
    let child = child.trim().parse().unwrap();
    assert!(is_alive(child));
    said(&["kill", "abc-7"]);
    assert!(!is_alive(pid) && !is_alive(child));
    app.is(pane, State::Killed);
    app.close(pane);
    let gone = json(&["get", "abc-7"]);
    assert_eq!(
        (&gone["state"], &gone["exit_code"]),
        (&json!("exited"), &Value::Null)
    );
    assert_eq!(gone["labels"]["issue"], "ABC-7");
    assert_eq!(names(&["ls"]), [""; 0]);
    assert_eq!(names(&["ls", "--all"]), ["abc-7"]);
    for words in [
        &["read", "abc-7"][..],
        &["send", "abc-7", "a"],
        &["kill", "abc-7"],
    ] {
        assert!(refused(words).contains("there is no terminal"));
    }
    is_undisturbed(app, view, "third");
    println!("PASS: a script ends all that runs in it, and it is still known");
}

fn late_question(folder: &Path) {
    run("late", folder, &shell(LATE));
    let is_idle = || json(&["get", "late"])["status"]["state"] == "idle";
    wait_until("idle program", is_idle);
    assert!(refused(&["send", "late", "a text"]).contains("without Enter"));
    let keys = || fs::read_to_string(folder.join("keys")).unwrap_or_default();
    wait_until("the rest of the paste", || keys().ends_with("text"));
    said(&["send", "late", "!", "--force"]);
    wait_until("Enter", || keys().ends_with("!\r"));
    said(&["kill", "late"]);
    println!("PASS: Enter doesn't answer what a program asked after the paste");
}

/// The user's own shell, which they scrolled up in.
fn shell_of_user(app: &mut App, folder: &Path) {
    let pane = app.open(folder, Vec::new());
    app.pid(pane);
    let mut view = view_of(pane);
    view.run("seq 9000");
    view.shows("9000");
    let screen = said(&["read", &pane.address(), "--lines", "9000"]);
    let numbers: Vec<String> = (1..=9000).map(|number| number.to_string()).collect();
    assert!(screen.contains(&numbers.join("\n")));
    println!("PASS: a script reads all that a terminal has");

    view.attached.send(Input::Wheel {
        at: Place { column: 0, row: 0 },
        steps: 20,
        mods: Mods::default(),
    });
    view.wait_for("lines above", |view| !view.text().contains(&"9000"));
    let before = view.text().join("\n");
    let start = Instant::now();
    said(&["send", &pane.address(), "sleep 1; echo waited"]);
    said(&["wait", &pane.address()]);
    assert!(start.elapsed().as_secs_f32() > 0.9);
    assert!(said(&["read", &pane.address()]).contains("\nwaited\n"));
    let frames = view.frames;
    view.wait_for("frame", |view| view.frames > frames);
    assert_eq!(view.text().join("\n"), before);
    println!("PASS: a script waits for what the user's shell runs");
    drop(view);

    let address = pane.address();
    said(&["send", &address, "sleep 1000"]);
    thread::scope(|scope| {
        let wait = scope.spawn(|| said(&["wait", &address, "--timeout", "10"]));
        thread::sleep(Duration::from_millis(300));
        assert!(!wait.is_finished());
        app.close(pane);
        wait.join().unwrap();
    });
    for address in [&*address, "t999999"] {
        assert!(refused(&["wait", address]).contains("there is no terminal"));
    }
    println!("PASS: a wait ends with its terminal, and needs one to start");
}

fn view_of(pane: PaneId) -> Terminal {
    view(pane, SIZE)
}

fn ends(app: &mut App, folder: &Path) {
    let pane = run("short", folder, &shell("echo the end; exit 3"));
    app.is(pane, State::Ended { code: Some(3) });
    let known = json(&["get", "short"]);
    assert_eq!(
        (&known["state"], &known["exit_code"]),
        (&json!("exited"), &json!(3))
    );
    assert_eq!(said(&["read", "short"]), "the end\n");
    // The second one has the name now, and the first one its code.
    let second = run("short", folder, &words("cat"));
    assert_eq!(second, PaneId(pane.0 + 1));
    assert_eq!(address(&json(&["get", "short"])), second);
    // Which the first one can't have again before the second one ends.
    adopt_ended(app, pane);
    app.say(&FromApp::Restart(pane));
    app.is(pane, State::Failed("short runs already".into()));
    said(&["kill", "short"]);
    let why = refused(&["run", "--name", "bad", "--", "no-such-program"]);
    assert!(why.contains("there is no program no-such-program"));
    // Each line would be a command.
    let shell = run("shell", folder, &words("sh"));
    assert!(refused(&["send", "shell", "a\nb"]).contains("each line"));
    said(&["send", "shell", "exit 4"]);
    said(&["wait", "shell", "--timeout", "10"]);
    assert_eq!(json(&["get", "shell"])["exit_code"], 4);
    println!("PASS: a script hears how a program ended, or why it did not start");

    app.is(shell, State::Ended { code: Some(4) });
    let panes: Vec<PaneId> = app.terminals.keys().copied().collect();
    for pane in panes {
        if app.layout.pane(pane).is_none() {
            app.layout.adopt(pane, Vec::new(), "/".into());
            app.close(pane);
        }
    }
    let code = |pane: PaneId| json(&["get", &pane.address()])["exit_code"].clone();
    assert_eq!([code(pane), code(shell)], [json!(3), json!(4)]);
}

/// The app is closed, and another server takes over.
fn alone(service: &Service, folder: &Path) {
    let pane = run("alone", folder, &shell(AGENT));
    wait_until("idle agent", || {
        json(&["get", "alone"])["status"]["state"] == "idle"
    });
    said(&["send", "alone", "work"]);
    said(&["wait", "alone"]);
    let known = json(&["get", "alone"]);
    assert_eq!(known["status"]["msg"], "tests: still running");
    let server = service.pid();
    service.kill();
    wait_until("next server", || ![0, server].contains(&service.pid()));
    wait_until("server", || UnixStream::connect(wire::socket()).is_ok());
    assert_eq!(json(&["get", "alone"]), known);
    println!("PASS: scripts need no app, and what they know outlives the server");

    // They ask while there is no server, and must not start it over each other.
    let starts = service.show("NRestarts");
    said(&["send", "alone", "work"]);
    let server = service.pid();
    thread::scope(|scope| {
        let waits = [(); 8].map(|()| scope.spawn(|| said(&["wait", "alone"])));
        thread::sleep(Duration::from_millis(300));
        service.kill();
        for wait in waits {
            wait.join().unwrap();
        }
    });
    assert_ne!(service.pid(), server);
    assert_eq!(service.show("NRestarts"), starts + 1);
    println!("PASS: scripts that wait go on with the next server");
    stubborn(service, folder);

    let mut app = App::connect();
    adopt(&mut app, pane);
    // What a computer that goes off leaves.
    systemctl(&["stop", &format!("{}-server.service", service.session)]);
    systemctl(&["stop", &format!("{}-*.scope", service.session)]);
    assert_eq!(names(&["ls"]), [""; 0]);
    assert!(names(&["ls", "--all"]).contains(&"alone".to_owned()));
    fs::remove_file(folder.join("child")).unwrap();
    app = App::connect();
    let has_failed = |app: &App| matches!(app.terminals.get(&pane), Some(terminal) if matches!(terminal.state, State::Failed(_)));
    app.wait_for("terminal that isn't started", has_failed);
    assert!(!folder.join("child").exists());
    assert_eq!(json(&["get", "alone"])["state"], "exited");
    app.say(&FromApp::Restart(pane));
    app.pid(pane);
    wait_for_file(&folder.join("child"));
    assert_eq!(json(&["get", "alone"])["state"], "live");
    println!("PASS: only the user starts the program of a script again");
    said(&["kill", "alone"]);
}

fn stubborn(service: &Service, folder: &Path) {
    let mut children = Vec::new();
    for name in ["stubborn", "stubborn-2"] {
        fs::remove_file(folder.join("child")).unwrap();
        run(name, folder, &shell(STUBBORN));
        let child = wait_for_file(&folder.join("child"));
        children.push(child.trim().parse().unwrap());
    }
    let start = Instant::now();
    thread::scope(|scope| {
        for wait in 0..4 {
            scope.spawn(move || {
                thread::sleep(Duration::from_millis(700 * wait));
                // The last ones can come after its end, which is no error.
                said(&["kill", "stubborn"]);
            });
        }
    });
    assert!(start.elapsed().as_secs() < 5);
    thread::scope(|scope| {
        let kill = scope.spawn(|| said(&["kill", "stubborn-2"]));
        thread::sleep(Duration::from_millis(500));
        service.kill();
        kill.join().unwrap();
    });
    assert!(!children.into_iter().any(is_alive));
    println!("PASS: what doesn't want to end does, also when the server dies in between");
}

fn at_once(app: &mut App, folder: &Path) {
    let names: Vec<String> = (0..8).map(|number| format!("many-{number}")).collect();
    let panes: BTreeMap<PaneId, &String> = thread::scope(|scope| {
        let starts = names
            .iter()
            .map(|name| scope.spawn(move || (run(name, folder, &words("cat")), name)));
        let starts: Vec<_> = starts.collect();
        starts
            .into_iter()
            .map(|start| start.join().unwrap())
            .collect()
    });
    assert_eq!(panes.len(), names.len());
    thread::scope(|scope| {
        for name in &names {
            scope.spawn(move || said(&["kill", name]));
        }
    });
    app.wait_for("killed programs", |app| {
        let state = |pane| app.terminals.get(pane).map(|terminal| &terminal.state);
        panes.keys().all(|pane| state(pane) == Some(&State::Killed))
    });
    println!("PASS: scripts can start and end programs at once");
}

fn main() {
    let Some((service, folder)) = Service::prepare("script") else {
        return;
    };
    // Nothing runs yet.
    assert_eq!(json(&["ls"]), json!({"terminals": []}));
    let mut app = App::connect();
    let pane = app.open(&folder, words("env PS1=> sh"));
    app.pid(pane);
    let mut view = view_of(pane);
    view.shows(">");
    an_agent(&mut app, &mut view, &folder);
    late_question(&folder);
    shell_of_user(&mut app, &folder);
    at_once(&mut app, &folder);
    ends(&mut app, &folder);
    is_undisturbed(&mut app, &mut view, "last");
    drop(view);
    drop(app);
    alone(&service, &folder);
}
