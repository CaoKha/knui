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

/// The names of the programs that a shell started and that still run, or are stopped.
fn jobs(shell: u32) -> Vec<String> {
    let jobs = fs::read_to_string(format!("/proc/{shell}/task/{shell}/children"));
    let jobs = jobs.unwrap_or_default();
    let names = jobs.split_whitespace().filter_map(|job| {
        let name = fs::read_to_string(format!("/proc/{job}/comm")).ok()?;
        Some(name.trim_end().to_owned())
    });
    names.collect()
}

#[cfg(test)]
mod tests {
    use crate::wire::Foreground;

    use super::*;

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
