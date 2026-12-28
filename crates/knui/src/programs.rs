//! The programs that the user has installed.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{Read, Seek};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::thread;

use rustix::fs::{MemfdFlags, memfd_create};

/// How many seconds the shell may take to start.
const PATIENCE: &str = "20";

/// Read once, by whoever needs it first.
static PATH: OnceLock<Option<OsString>> = OnceLock::new();

/// A coding agent, and the program that starts it.
pub(crate) struct Agent {
    pub(crate) name: &'static str,
    pub(crate) program: &'static str,
}

const AGENTS: [Agent; 5] = [
    Agent::new("Claude Code", "claude"),
    Agent::new("Codex", "codex"),
    Agent::new("OpenCode", "opencode"),
    Agent::new("Pi", "pi"),
    Agent::new("Gemini", "gemini"),
];

impl Agent {
    const fn new(name: &'static str, program: &'static str) -> Self {
        Self { name, program }
    }

    /// The user's shell starts it, as that knows where it is and what it needs.
    pub(crate) fn command(&self) -> Option<Vec<String>> {
        let shell = shell().into_string().ok()?;
        let start = format!("exec {}", self.program);
        Some(vec![shell, "-lic".to_owned(), start])
    }
}

/// Those that are installed.
pub(crate) fn agents() -> impl Iterator<Item = &'static Agent> {
    // Until the shell has answered, with what the app itself knows.
    let path = PATH.get().cloned().flatten();
    let path = path.or_else(|| env::var_os("PATH")).unwrap_or_default();
    let folders: Vec<_> = env::split_paths(&path).collect();
    let is_there = move |agent: &&Agent| {
        folders.iter().any(|folder| {
            let file = fs::metadata(folder.join(agent.program));
            file.is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
        })
    };
    AGENTS.iter().filter(is_there)
}

/// Asks the shell already now, as it can be slow.
pub(crate) fn prepare() {
    thread::spawn(path);
}

/// Where the user's shell looks for programs. An app that the desktop starts doesn't know of those that
/// a shell's own settings add. None if the shell doesn't say. Waits for it.
pub(crate) fn path() -> Option<&'static OsStr> {
    PATH.get_or_init(ask_shell).as_deref()
}

fn shell() -> OsString {
    env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into())
}

fn ask_shell() -> Option<OsString> {
    const MARK: &str = "knui looks for PATH";
    // Not a pipe: programs that its settings leave running would keep that open.
    let mut said = File::from(memfd_create("knui-path", MemfdFlags::CLOEXEC).ok()?);
    // A shell for a user takes over the terminal that the app was started from, if it has one, and only
    // ends when it is killed.
    Command::new("timeout")
        .args(["--signal=KILL", PATIENCE, "setsid"])
        .arg(shell())
        .args(["-lic", &format!("echo '{MARK}'; printenv PATH")])
        .stdin(Stdio::null())
        .stdout(said.try_clone().ok()?)
        .stderr(Stdio::null())
        .status()
        .ok()?;
    let mut text = Vec::new();
    said.rewind().ok()?;
    said.read_to_end(&mut text).ok()?;
    let mut lines = text.split(|byte| *byte == b'\n');
    // Its settings can print something first.
    lines.find(|line| *line == MARK.as_bytes())?;
    let path = lines.next()?;
    (!path.is_empty()).then(|| OsString::from_vec(path.to_vec()))
}
