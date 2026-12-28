//! Keeps a terminal for the next server: its files are with systemd, and its program is in a scope.

use std::collections::BTreeMap;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use rustix::process::{Signal, kill_process};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::memory::{Found, Memory, Note};
use super::systemd::Systemd;
use crate::PaneId;

/// The files of a terminal. The memory is stored last, so a terminal without that never had a program.
const PTY: &str = "pty";
const ENDED: &str = "ended";
const MEMORY: [&str; 2] = ["a", "b"];

/// How a terminal is kept.
#[derive(Clone)]
pub(super) struct Keep {
    pub(super) systemd: Arc<Systemd>,
    /// The number of the pane, and when it started: a pane can start again while its last scope ends.
    pub(super) name: String,
}

/// What systemd has of a terminal.
pub(super) struct Kept {
    pub(super) keep: Keep,
    pub(super) memory: [OwnedFd; 2],
    /// Missing once the program has ended.
    pub(super) pty: Option<OwnedFd>,
    pub(super) ended: Option<OwnedFd>,
}

pub(super) struct Keeper {
    keep: Keep,
    memory: Memory,
}

impl Keep {
    pub(super) fn new(systemd: &Arc<Systemd>, pane: PaneId) -> Self {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        Self {
            systemd: Arc::clone(systemd),
            name: format!("{}-{:x}", pane.0, now.unwrap_or_default().as_nanos()),
        }
    }

    fn store(&self, part: &str, file: BorrowedFd<'_>) -> io::Result<()> {
        self.systemd.keep(&format!("{}-{part}", self.name), file)
    }

    fn forget(&self, part: &str) {
        if let Err(error) = self.systemd.forget(&format!("{}-{part}", self.name)) {
            eprintln!(
                "knui-server: systemd keeps {part} of {}: {error}",
                self.name
            );
        }
    }
}

/// The terminals of the last server.
pub(super) fn kept(systemd: &Arc<Systemd>) -> io::Result<Vec<(PaneId, Kept)>> {
    let mut all: BTreeMap<String, BTreeMap<String, OwnedFd>> = BTreeMap::new();
    for (file, descriptor) in systemd.kept()? {
        if let Some((name, part)) = file.rsplit_once('-') {
            let files = all.entry(name.to_owned()).or_default();
            files.insert(part.to_owned(), descriptor);
        }
    }
    let terminals = all.into_iter().filter_map(|(name, mut files)| {
        let pane = name.split('-').next().and_then(|pane| pane.parse().ok());
        let keep = Keep {
            systemd: Arc::clone(systemd),
            name,
        };
        let memory = MEMORY.map(|part| files.remove(part));
        let (Some(pane), [Some(a), Some(b)]) = (pane, memory) else {
            [PTY, ENDED]
                .iter()
                .chain(&MEMORY)
                .for_each(|part| keep.forget(part));
            return None;
        };
        let kept = Kept {
            keep,
            memory: [a, b],
            pty: files.remove(PTY),
            ended: files.remove(ENDED),
        };
        Some((PaneId(pane), kept))
    });
    Ok(terminals.collect())
}

impl Keeper {
    /// Returns once a new server would find the terminal, so its program can start.
    pub(super) fn new(
        keep: Keep,
        pty: BorrowedFd<'_>,
        snapshot: &impl Serialize,
    ) -> io::Result<Self> {
        let mut memory = Memory::new()?;
        memory.save(snapshot)?;
        keep.store(PTY, pty)?;
        for (part, file) in MEMORY.iter().zip(memory.files()) {
            keep.store(part, file.as_fd())?;
        }
        keep.systemd.wait()?;
        Ok(Self { keep, memory })
    }

    pub(super) fn open<T: DeserializeOwned>(
        keep: Keep,
        memory: [OwnedFd; 2],
    ) -> io::Result<(Self, Option<Found<T>>)> {
        let (memory, found) = Memory::open(memory)?;
        Ok((Self { keep, memory }, found))
    }

    /// Also keeps how the program ends.
    pub(super) fn started(&self, ended: BorrowedFd<'_>) {
        // Else a new server finds it by its terminal.
        said(self.keep.store(ENDED, ended));
    }

    /// The program has ended, so its terminal can go.
    pub(super) fn ended(&self) {
        self.keep.forget(PTY);
        self.keep.forget(ENDED);
    }

    /// Whether something runs that the program started, or the program itself.
    pub(super) fn is_used(&self) -> bool {
        !self.keep.systemd.processes(&self.keep.name).is_empty()
    }

    /// Asks all of that to end.
    pub(super) fn hang_up(&self) {
        let processes = self.keep.systemd.processes(&self.keep.name);
        // Shells only go for the first, and stopped ones need the last.
        for signal in [Signal::HUP, Signal::TERM, Signal::CONT] {
            for process in &processes {
                // It can be gone already.
                let _ = kill_process(*process, signal);
            }
        }
    }

    /// Ends what doesn't want to.
    pub(super) fn kill(&self) {
        self.keep.systemd.kill(&self.keep.name);
    }

    /// Nothing runs in it any more.
    pub(super) fn forget(&self) {
        // First, as a server that dies in between has to find it again.
        self.keep.systemd.remove(&self.keep.name);
        self.ended();
        MEMORY.iter().for_each(|part| self.keep.forget(part));
    }

    pub(super) fn output(&mut self, bytes: &[u8]) {
        said(self.memory.output(bytes));
    }

    pub(super) fn note(&mut self, note: &Note<'_>) {
        said(self.memory.note(note));
    }

    pub(super) fn save(&mut self, snapshot: &impl Serialize) {
        said(self.memory.save(snapshot));
    }

    pub(super) fn is_long(&self) -> bool {
        self.memory.is_long()
    }
}

/// The terminal goes on without it, and only a crash would show that something is missing.
fn said(kept: io::Result<()>) {
    if let Err(error) = kept {
        eprintln!("knui-server: can't keep a terminal: {error}");
    }
}
