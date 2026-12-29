//! The commands of knui-server for scripts. Each asks the server that runs, and starts one if there is none.

use std::collections::BTreeMap;
use std::env;
use std::io::{self, ErrorKind, Write, stdout};
use std::os::unix::net::UnixStream;
use std::path::{self, Component, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail, ensure};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::PaneId;
use crate::launch::{self, launch_missing};
use crate::wire::{self, Activity, Ask, Hello, Known, Life, Name, Run, Script, State};

pub const USAGE: &str = "\
knui-server runs the terminals of Knui. Scripts can use them too, with the window open or closed.

  run --name <name> [--cwd <folder>] [--label <key>=<value>]... -- <program> [argument]...
      starts a program and returns. It gets a tab, and what the window shows stays. When it ends with
      code 0, an open window closes that tab, and only its code is still known.
  ls [--all] [--label <key>=<value>]...   the terminals, with --all also finished ones of scripts
  get <terminal>                          one of them
  read <terminal> [--lines <count>]       its screen, and so many lines above it
  send <terminal> <text> [--force]        pastes the text and presses Enter. Refused while the user types
                                          in it or has to answer something, unless it is forced
  wait <terminal> [--timeout <seconds>]   until it stops working. Fails after 180 seconds, or that many
  kill <terminal>                         ends all that runs in it, and closes its tab
  list                                    what the server has, for tests

A terminal is a name, or an address such as t7. run, ls and get print JSON.";

/// How often to ask again when waiting.
const PAUSE: Duration = Duration::from_millis(100);
/// How long [`wait`] waits, unless it is told.
const WAIT: u32 = 180;
/// The server starts and ends programs sooner than this.
const PATIENCE: Duration = Duration::from_secs(30);
/// Another server is there sooner than this after one died, or when there is a new build.
const RETURN: Duration = Duration::from_secs(3);
/// How often to ask again to end a program, as a server that dies forgets it.
const KILL: Duration = Duration::from_secs(3);
/// Of herdr-core, whose scripts work here too. They change nothing.
const IGNORED: [&str; 5] = [
    "--bg",
    "--json",
    "--keep",
    "--no-parent",
    "--outlive-parent",
];

/// What follows the name of a command.
#[derive(Debug, Default, PartialEq, Eq)]
struct Words {
    /// Those with a value.
    options: Vec<(String, String)>,
    flags: Vec<String>,
    others: Vec<String>,
}

/// A terminal, as scripts read it.
#[derive(Debug, Serialize)]
struct Shown<'a> {
    /// None if the user opened it.
    name: Option<&'a str>,
    address: String,
    state: &'static str,
    status: Option<ShownStatus<'a>>,
    /// None while it runs, and when something killed it.
    exit_code: Option<i32>,
    /// Why it could not start.
    error: Option<&'a str>,
    cwd: &'a str,
    labels: BTreeMap<&'a str, &'a str>,
}

/// What its program says it is doing.
#[derive(Debug, Serialize)]
struct ShownStatus<'a> {
    state: &'static str,
    app: Option<&'a str>,
    msg: Option<&'a str>,
}

/// Does what the words after `knui-server` say.
pub fn command(words: impl IntoIterator<Item = String>) -> anyhow::Result<()> {
    let mut words = words.into_iter();
    let name = words.next().unwrap_or_default();
    let words = |options: &[&str], flags: &[&str]| Words::parse(words, options, flags);
    match &*name {
        "run" => run(words(&["--name", "--cwd", "--label"], &[])?),
        "ls" => ls(words(&["--label"], &["--all"])?),
        "get" => {
            let [terminal] = words(&[], &[])?.others()?;
            print(&find(&known()?, &terminal)?.shown())
        }
        "read" => {
            let words = words(&["--lines"], &[])?;
            let above = words.number("--lines")?.unwrap_or(0);
            let [terminal] = words.others()?;
            let pane = pane(&terminal)?;
            let text: String = ask_until_told(Ask::Read { pane, above })?;
            Ok(writeln!(stdout(), "{text}")?)
        }
        "send" => {
            let words = words(&[], &["--force"])?;
            let force = words.has("--force");
            let [terminal, text] = words.others()?;
            let pane = pane(&terminal)?;
            ask_once(Ask::Send { pane, text, force })
        }
        "wait" => {
            let words = words(&["--timeout"], &[])?;
            let seconds = words.number("--timeout")?.unwrap_or(WAIT);
            let [terminal] = words.others()?;
            let is_done = |known: &Known| !known.is_working();
            let limit = Duration::from_secs(seconds.into());
            let done = follow(find(&known()?, &terminal)?.pane, limit, is_done)?;
            done.ok_or_else(|| anyhow!("{terminal} still works after {seconds} seconds"))?;
            Ok(())
        }
        "kill" => {
            let [terminal] = words(&[], &[])?.others()?;
            kill(pane(&terminal)?).with_context(|| format!("can't end {terminal}"))
        }
        "help" | "--help" | "-h" => Ok(writeln!(stdout(), "{USAGE}")?),
        _ => bail!("knui-server doesn't know {name}\n\n{USAGE}"),
    }
}

fn run(words: Words) -> anyhow::Result<()> {
    let name = words.last("--name").context("run needs a --name")?;
    let folder = whole(words.last("--cwd").unwrap_or("."))?;
    let run = Run {
        name: Name::try_from(name.to_owned())?,
        labels: words.labels()?.into_iter().collect(),
        folder: folder
            .into_os_string()
            .into_string()
            .map_err(|folder| anyhow!("the name of {} is not text", folder.display()))?,
        session: launch::session(),
        command: words.others,
    };
    ensure!(!run.command.is_empty(), "run needs a program, after --");
    let pane = ask_once(Ask::Run(run))?;
    let has_started = |known: &Known| match &known.terminal {
        Some(terminal) => terminal.state != State::Starting,
        None => true,
    };
    let known = follow(pane, PATIENCE, has_started)?;
    let known = known.ok_or_else(|| anyhow!("{} doesn't start", pane.address()))?;
    let shown = known.shown();
    if let Some(why) = shown.error {
        bail!("{} could not start: {why}", shown.address);
    }
    print(&shown)
}

/// The folder in one way of writing, as programs in one folder share a space. It can still have links in it.
fn whole(folder: &str) -> anyhow::Result<PathBuf> {
    let folder = path::absolute(folder)?;
    if folder.components().any(|part| part == Component::ParentDir) {
        let whole = folder.canonicalize();
        return whole.with_context(|| format!("can't open {}", folder.display()));
    }
    Ok(folder.components().collect())
}

fn kill(pane: PaneId) -> anyhow::Result<()> {
    let is_killed = |known: &Known| match &known.terminal {
        Some(terminal) => terminal.state == State::Killed,
        None => true,
    };
    let deadline = Instant::now() + PATIENCE;
    loop {
        ask_until_told::<()>(Ask::Kill(pane))?;
        if follow(pane, KILL, is_killed)?.is_some() {
            return Ok(());
        }
        ensure!(Instant::now() < deadline, "something in it goes on");
    }
}

fn ls(words: Words) -> anyhow::Result<()> {
    #[derive(Serialize)]
    struct List<'a> {
        terminals: Vec<Shown<'a>>,
    }

    let (labels, all) = (words.labels()?, words.has("--all"));
    let [] = words.others()?;
    let known = known()?;
    let shown = known.iter().filter(|known| all || known.is_live());
    let terminals = shown.map(Known::shown).filter(|shown| {
        let mut wanted = labels.iter();
        wanted.all(|(key, value)| shown.labels.get(&**key) == Some(&&**value))
    });
    print(&List {
        terminals: terminals.collect(),
    })
}

fn print(what: &impl Serialize) -> anyhow::Result<()> {
    Ok(writeln!(
        stdout(),
        "{}",
        serde_json::to_string_pretty(what)?
    )?)
}

/// Waits until this is so. None if that takes too long.
fn follow(
    pane: PaneId,
    limit: Duration,
    is_so: impl Fn(&Known) -> bool,
) -> anyhow::Result<Option<Known<'static>>> {
    let deadline = Instant::now() + limit;
    loop {
        let known = known()?.into_iter().find(|known| known.pane == pane);
        // One of the user, which the server forgets.
        let known = known.unwrap_or(Known {
            pane,
            script: None,
            terminal: None,
            message: None,
        });
        if is_so(&known) {
            return Ok(Some(known));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        thread::sleep(PAUSE);
    }
}

fn known() -> anyhow::Result<Vec<Known<'static>>> {
    ask_until_told(Ask::List)
}

fn pane(terminal: &str) -> anyhow::Result<PaneId> {
    match PaneId::at(terminal) {
        Some(pane) => Ok(pane),
        None => Ok(find(&known()?, terminal)?.pane),
    }
}

/// By its address or its name. Of those with one name, that is the one that runs, or else the last one.
fn find<'a>(known: &'a [Known<'static>], terminal: &str) -> anyhow::Result<&'a Known<'static>> {
    let pane = PaneId::at(terminal);
    let is_it = |known: &&Known| match pane {
        Some(pane) => known.pane == pane,
        None => known.name() == Some(terminal),
    };
    let found = known.iter().filter(is_it);
    let found = found.max_by_key(|known| (known.is_live(), known.pane));
    found.ok_or_else(|| anyhow!("there is no terminal {terminal}"))
}

/// For what can be asked twice. A server that doesn't answer can be one that another one takes over from.
fn ask_until_told<T: DeserializeOwned>(what: Ask) -> anyhow::Result<T> {
    let hello = Hello::Ask(what);
    let deadline = Instant::now() + RETURN;
    loop {
        if let Some(answer) = ask(&hello)? {
            return Ok(answer);
        }
        ensure!(
            Instant::now() < deadline,
            "the knui-server that runs is older than this one: start Knui again"
        );
        thread::sleep(PAUSE);
    }
}

fn ask_once<T: DeserializeOwned>(what: Ask) -> anyhow::Result<T> {
    if let Some(answer) = ask(&Hello::Ask(what))? {
        return Ok(answer);
    }
    // An older one doesn't know this either.
    known()?;
    bail!("knui-server ended before it answered, so it may have done this or not")
}

/// None if the server went without an answer.
fn ask<T: DeserializeOwned>(hello: &Hello) -> anyhow::Result<Option<T>> {
    let mut server = connect()?;
    let sent = wire::send(&mut server, hello);
    let answer: io::Result<Result<T, String>> = sent.and_then(|()| wire::receive(&mut server));
    match answer {
        Ok(answer) => answer.map(Some).map_err(|why| anyhow!(why)),
        Err(error) => match error.kind() {
            ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe => {
                Ok(None)
            }
            _ => Err(error.into()),
        },
    }
}

fn connect() -> anyhow::Result<UnixStream> {
    let deadline = Instant::now() + RETURN;
    loop {
        match UnixStream::connect(wire::socket()) {
            Ok(server) => return Ok(server),
            // One ran since the computer started, so the next one comes by itself.
            Err(_) if wire::lock().exists() && Instant::now() < deadline => thread::sleep(PAUSE),
            Err(_) => break,
        }
    }
    launch_missing(&env::current_exe()?)?;
    UnixStream::connect(wire::socket()).context("no knui-server runs")
}

impl Words {
    fn parse(
        words: impl Iterator<Item = String>,
        options: &[&str],
        flags: &[&str],
    ) -> anyhow::Result<Self> {
        let mut parsed = Self::default();
        let mut words = words;
        while let Some(word) = words.next() {
            if word == "--" {
                parsed.others.extend(words);
                break;
            } else if options.contains(&&*word) {
                let value = words.next();
                let value = value.with_context(|| format!("{word} needs a value"))?;
                parsed.options.push((word, value));
            } else if flags.contains(&&*word) {
                parsed.flags.push(word);
            } else if word.starts_with("--") && !word.contains(char::is_whitespace) {
                // Any other word with them is a text to send.
                ensure!(IGNORED.contains(&&*word), "there is no option {word} here");
            } else {
                parsed.others.push(word);
            }
        }
        Ok(parsed)
    }

    fn others<const COUNT: usize>(self) -> anyhow::Result<[String; COUNT]> {
        let others = <[String; COUNT]>::try_from(self.others);
        others.map_err(|others| anyhow!("this takes {COUNT} words, not {}", others.len()))
    }

    fn has(&self, flag: &str) -> bool {
        self.flags.iter().any(|other| other == flag)
    }

    fn all(&self, option: &str) -> impl DoubleEndedIterator<Item = &str> {
        let all = self.options.iter().filter(move |(name, _)| name == option);
        all.map(|(_, value)| &**value)
    }

    fn last(&self, option: &str) -> Option<&str> {
        self.all(option).next_back()
    }

    fn number<T: std::str::FromStr>(&self, option: &str) -> anyhow::Result<Option<T>> {
        let number = self.last(option).map(|value| {
            let number = value.parse().ok();
            number.with_context(|| format!("{option} needs a number, not {value}"))
        });
        number.transpose()
    }

    fn labels(&self) -> anyhow::Result<Vec<(String, String)>> {
        let labels = self.all("--label").map(|label| {
            let (key, value) = label
                .split_once('=')
                .with_context(|| format!("a label is <key>=<value>, not {label}"))?;
            Ok((key.to_owned(), value.to_owned()))
        });
        labels.collect()
    }
}

impl Known<'_> {
    fn name(&self) -> Option<&str> {
        self.script.as_ref().map(|script| script.name.as_str())
    }

    fn is_live(&self) -> bool {
        let terminal = self.terminal.as_ref();
        terminal.is_some_and(|terminal| !terminal.is_over())
    }

    /// A program that says nothing about itself works until it ends, and the user's shell while it runs one.
    fn is_working(&self) -> bool {
        let Some(terminal) = self.terminal.as_ref().filter(|_| self.is_live()) else {
            return false;
        };
        match &terminal.status {
            Some(status) => status.activity == Activity::Working,
            None => terminal.shell_folder().is_none(),
        }
    }

    fn shown(&self) -> Shown<'_> {
        let script = self.script.as_deref();
        let terminal = self.terminal.as_deref();
        let status = terminal.and_then(|terminal| terminal.status.as_ref());
        let code = script.and_then(Script::code);
        Shown {
            name: self.name(),
            address: self.pane.address(),
            state: if self.is_live() { "live" } else { "exited" },
            status: status.map(|status| ShownStatus {
                state: word(status.activity),
                app: status.app.as_deref(),
                msg: self.message.as_deref(),
            }),
            exit_code: terminal.and_then(wire::Terminal::code).or(code),
            error: match terminal.map(|terminal| &terminal.state) {
                Some(State::Failed(why)) => Some(why),
                _ => None,
            },
            cwd: match (terminal, script) {
                (Some(terminal), _) => terminal.shell_folder().unwrap_or(&terminal.folder),
                (None, Some(script)) => &script.folder,
                (None, None) => "",
            },
            labels: script.map_or_else(BTreeMap::new, |script| {
                let labels = script.labels.iter();
                labels.map(|(key, value)| (&**key, &**value)).collect()
            }),
        }
    }
}

impl Script {
    fn code(&self) -> Option<i32> {
        match self.life {
            Life::Runs => None,
            Life::Over { code } => code,
        }
    }
}

fn word(activity: Activity) -> &'static str {
    match activity {
        Activity::Idle => "idle",
        Activity::Working => "working",
        Activity::Done => "done",
        Activity::Blocked => "blocked",
        Activity::Error => "error",
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::path::Path;

    use super::*;
    use crate::wire::Terminal;

    fn words(words: &[&str]) -> anyhow::Result<Words> {
        let words = words.iter().map(|word| word.to_string());
        Words::parse(words, &["--name", "--label"], &["--force"])
    }

    #[test]
    fn options_can_be_anywhere_before_the_program() {
        let run = words(&[
            "--bg", "--name", "a", "--label", "k=v=w", "--", "claude", "--name", "--", "b",
        ]);
        let run = run.unwrap();
        assert_eq!(run.last("--name"), Some("a"));
        assert_eq!(run.labels().unwrap(), [("k".into(), "v=w".into())]);
        assert_eq!(run.others, ["claude", "--name", "--", "b"]);
        let send = words(&["a", "- one\n- two", "--force"]).unwrap();
        assert_eq!(send.others, ["a", "- one\n- two"]);
        assert!(send.has("--force"));
        assert_eq!(words(&["a", "--- one\ntwo"]).unwrap().others.len(), 2);
        assert!(words(&["--model", "a"]).is_err());
        assert!(words(&["--name"]).is_err());
        assert!(words(&["--label", "k"]).unwrap().labels().is_err());
    }

    #[test]
    fn a_name_is_no_address_and_no_text() {
        for (name, is_one) in [
            ("abc-123_x", true),
            ("t7x", true),
            ("t7", false),
            ("", false),
            ("A", false),
            ("a b", false),
            (&"a".repeat(32), true),
            (&"a".repeat(33), false),
        ] {
            assert_eq!(Name::try_from(name.to_owned()).is_ok(), is_one, "{name}");
        }
    }

    #[test]
    fn a_name_means_the_terminal_that_runs_or_the_last_one() {
        let known = |pane, name: &str, state| Known {
            pane: PaneId(pane),
            script: Some(Cow::Owned(Script {
                name: name.to_owned().try_into().unwrap(),
                labels: BTreeMap::new(),
                folder: "/".into(),
                life: Life::Runs,
            })),
            terminal: Some(Cow::Owned(Terminal {
                state,
                ..Terminal::default()
            })),
            message: None,
        };
        let runs = || State::Running { pid: 1 };
        let all = [
            known(1, "a", State::Killed),
            known(2, "a", runs()),
            known(3, "a", State::Killed),
            known(4, "b", State::Killed),
            known(5, "b", State::Killed),
        ];
        let pane = |terminal: &str| find(&all, terminal).map(|known| known.pane.0).ok();
        assert_eq!(
            ["a", "b", "t1", "c", "t9"].map(pane),
            [Some(2), Some(5), Some(1), None, None]
        );
    }

    #[test]
    fn what_says_nothing_works_until_it_ends() {
        const SHELL: u32 = 1;
        let is_working = |command: &[&str], front: Option<u32>, activity: Option<Activity>| {
            let known = Known {
                pane: PaneId(1),
                script: None,
                terminal: Some(Cow::Owned(Terminal {
                    command: command.iter().map(|word| word.to_string()).collect(),
                    state: match front {
                        Some(_) => State::Running { pid: SHELL },
                        None => State::Ended { code: Some(0) },
                    },
                    foreground: front.map(|pid| wire::Foreground {
                        pid,
                        name: "a".into(),
                        folder: "/".into(),
                    }),
                    status: activity.map(|activity| wire::Status {
                        activity,
                        app: None,
                        message: None,
                    }),
                    ..Terminal::default()
                })),
                message: None,
            };
            known.is_working()
        };
        let shell = Some(SHELL);
        assert!(is_working(&["make"], shell, None));
        assert!(is_working(&["pi"], shell, Some(Activity::Working)));
        assert!(is_working(&[], Some(2), Some(Activity::Working)));
        assert!(is_working(&[], Some(2), None));
        assert!(!is_working(&["pi"], shell, Some(Activity::Blocked)));
        assert!(!is_working(&[], shell, None));
        assert!(!is_working(&["make"], None, None));
    }

    #[test]
    fn a_folder_has_one_name() {
        for folder in ["/usr/", "/usr/.", "//usr", "/usr/lib/.."] {
            assert_eq!(whole(folder).unwrap(), Path::new("/usr"), "{folder}");
        }
    }
}
