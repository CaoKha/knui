//! What the app makes of what knui-server says about a terminal.

use std::fs;
use std::path::Path;
use std::time::Instant;

use crate::project::project;
use crate::wire::{self, Activity, State};

const SHELLS: [&str; 7] = ["sh", "bash", "zsh", "fish", "dash", "ksh", "nu"];

/// The terminal of a pane.
#[derive(Debug)]
pub struct Terminal {
    pub known: wire::Terminal,
    /// Since when its program does what it says. None if it did before the app was there.
    pub since: Option<Instant>,
    /// Where the user's shell last waited for a command.
    shell: Option<String>,
}

impl Terminal {
    pub(crate) fn new(known: wire::Terminal) -> Self {
        Self {
            known,
            since: None,
            shell: None,
        }
    }

    pub fn activity(&self) -> Option<Activity> {
        activity(&self.known)
    }

    /// Takes in what changed.
    pub(crate) fn update(&mut self, known: wire::Terminal) {
        if activity(&known) != self.activity() {
            self.since = Some(Instant::now());
        }
        self.known = known;
    }

    /// The project that the user's shell went to since the last call. `alone` says whether the first one
    /// counts too.
    pub(crate) fn moved(&mut self, alone: bool) -> Option<&Path> {
        let folder = self.known.shell_folder()?;
        if self.shell.as_deref() == Some(folder) {
            return None;
        }
        let to = project(Path::new(folder));
        let goes = match self.shell.replace(folder.to_owned()) {
            Some(last) => project(Path::new(&last)) != to,
            None => alone,
        };
        goes.then_some(to)
    }

    /// The name of the program in it, by its own word if it gave one.
    pub fn program(&self) -> Option<&str> {
        let says = self.known.status.as_ref();
        let runs = self.known.foreground.as_ref();
        says.and_then(|status| status.app.as_deref())
            .or(runs.map(|runs| &*runs.name))
    }

    /// The programs that would end with it. A shell that waits for a command is none, but its jobs are.
    pub(crate) fn at_work(&self) -> Vec<String> {
        let State::Running { pid } = self.known.state else {
            return Vec::new();
        };
        let waits = self
            .known
            .foreground
            .as_ref()
            .is_some_and(|runs| runs.pid == pid && SHELLS.contains(&&*runs.name));
        if waits {
            return jobs(pid);
        }
        // The server can't always tell which one it is.
        vec![self.program().unwrap_or("a program").to_owned()]
    }
}

fn activity(terminal: &wire::Terminal) -> Option<Activity> {
    Some(terminal.status.as_ref()?.activity)
}

/// The names of the programs that a shell started and that still run, or are stopped. Those that detached
/// themselves from it end with the terminal too. What a program started goes without saying.
fn jobs(shell: u32) -> Vec<String> {
    let children = fs::read_to_string(format!("/proc/{shell}/task/{shell}/children"));
    let children = numbers(&children.unwrap_or_default());
    let all = in_scope(shell);
    let is_detached =
        |id: &u32| *id != shell && parent(*id).is_some_and(|parent| !all.contains(&parent));
    let detached = all.iter().copied().filter(is_detached);
    let names = children.into_iter().chain(detached).filter_map(|job| {
        let name = fs::read_to_string(format!("/proc/{job}/comm")).ok()?;
        Some(name.trim_end().to_owned())
    });
    names.collect()
}

/// The processes in the scope that the server made for the terminal of a shell. There is none without
/// systemd: then the shell is among other programs.
fn in_scope(shell: u32) -> Vec<u32> {
    let group = fs::read_to_string(format!("/proc/{shell}/cgroup")).unwrap_or_default();
    let group = group.trim_end().strip_prefix("0::");
    let group = group.filter(|group| is_of_terminal(group, &wire::session()));
    let all = group.map(|group| fs::read_to_string(format!("/sys/fs/cgroup{group}/cgroup.procs")));
    numbers(&all.and_then(Result::ok).unwrap_or_default())
}

/// Whether this is the scope of a terminal, such as `knui-<pane>-<time>.scope`.
fn is_of_terminal(group: &str, session: &str) -> bool {
    let name = group.rsplit('/').next().unwrap_or_default();
    let name = name.strip_suffix(".scope");
    let name = name.and_then(|name| name.strip_prefix(session)?.strip_prefix('-'));
    let pane = name.and_then(|name| name.split_once('-'));
    pane.is_some_and(|(pane, _)| pane.parse::<u64>().is_ok())
}

fn parent(process: u32) -> Option<u32> {
    let about = fs::read_to_string(format!("/proc/{process}/stat")).ok()?;
    // The name before it is in brackets, and can have some of its own.
    let (_, about) = about.rsplit_once(')')?;
    about.split_whitespace().nth(1)?.parse().ok()
}

fn numbers(said: &str) -> Vec<u32> {
    let numbers = said.split_whitespace();
    numbers.filter_map(|number| number.parse().ok()).collect()
}

#[cfg(test)]
mod tests {
    use crate::wire::Foreground;

    use super::*;

    #[test]
    fn only_the_scope_of_a_terminal_is_one() {
        let slice = "/user.slice/user-1000.slice/user@1000.service/app.slice";
        let is_one = |name: &str| is_of_terminal(&format!("{slice}/{name}"), "knui");
        assert!(is_one("knui-11-18f56379d3f82814.scope"));
        for name in [
            "app-knui-11-1.scope",
            "knui-server.service",
            "knui-test-11.scope",
            "vte-spawn-1.scope",
        ] {
            assert!(!is_one(name), "{name}");
        }
    }

    #[test]
    fn only_a_shell_that_waits_is_not_at_work() {
        // No process has this number, so its shell has no jobs.
        const NONE: u32 = u32::MAX;
        let at_work = |state: State, front: Option<(u32, &str)>| {
            let known = wire::Terminal {
                state,
                foreground: front.map(|(pid, name)| Foreground {
                    pid,
                    name: name.to_owned(),
                    folder: "/".into(),
                }),
                ..wire::Terminal::default()
            };
            Terminal::new(known).at_work()
        };
        let runs = || State::Running { pid: NONE };
        assert!(at_work(runs(), Some((NONE, "bash"))).is_empty());
        assert_eq!(at_work(runs(), Some((5, "bash"))), ["bash"], "a script");
        assert_eq!(at_work(runs(), Some((NONE, "vim"))), ["vim"], "exec vim");
        assert_eq!(at_work(runs(), None), ["a program"]);
        assert!(at_work(State::Ended { code: Some(1) }, None).is_empty());
    }
}
