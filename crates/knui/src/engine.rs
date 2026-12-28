//! The app's side of the web engine process. Threads do the reading, writing and waiting, so nothing
//! here holds up the window.

use std::env;
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdout, Command as Program, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Context;
use knui_wire::{Command, Event};
use rune::Waker;
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};

/// How many commands can wait. The engine reads them all the time, so a full queue means it hangs.
const COMMANDS: usize = 256;
/// How many events can wait. A full queue holds up the engine until the app has read some.
const EVENTS: usize = 256;
/// How long an engine that sends no more events may take to quit.
const EXIT: Duration = Duration::from_secs(1);

/// A running engine. It closes its pages and quits when this, or the whole app, is gone.
pub(crate) struct Engine {
    commands: SyncSender<Command>,
    events: Receiver<Event>,
    process: OwnedFd,
}

struct EventReader {
    process: Child,
    from: ChildStdout,
    to: SyncSender<Event>,
}

impl Engine {
    /// Starts the engine that is beside the app, with its logins in `profile`. It saves files in
    /// `downloads`, and finds the rules for ads in `adblock`. Calls `wake` after each event, and when the engine has quit.
    pub(crate) fn start(
        profile: &Path,
        downloads: &Path,
        adblock: &Path,
        wake: Waker,
    ) -> anyhow::Result<Self> {
        let program = env::current_exe()?.with_file_name("knui-web");
        let mut process = Program::new(&program)
            .args([profile, downloads])
            .env(knui_wire::ADBLOCK, adblock)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Ctrl-C in a terminal then only reaches the app, and the engine can still save logins.
            .process_group(0)
            .spawn()
            .with_context(|| format!("could not start {}", program.display()))?;
        // Stays right when the process is gone and another one has its number.
        let handle = pidfd_open(Pid::from_child(&process), PidfdFlags::empty())?;
        let mut input = process.stdin.take().expect("its input is a pipe");
        let from = process.stdout.take().expect("its output is a pipe");

        let (commands, waiting) = mpsc::sync_channel::<Command>(COMMANDS);
        thread::spawn(move || {
            for command in waiting {
                if knui_wire::send(&mut input, &command).is_err() {
                    break;
                }
            }
        });
        let (to, events) = mpsc::sync_channel(EVENTS);
        thread::spawn(move || EventReader { process, from, to }.run(&*wake));
        Ok(Self {
            commands,
            events,
            process: handle,
        })
    }

    /// An error means the engine has quit or hangs.
    pub(crate) fn send(&self, command: Command) -> Result<(), TrySendError<Command>> {
        self.commands.try_send(command)
    }

    /// The next event, if there is one already. Disconnected once the engine has quit.
    pub(crate) fn next_event(&self) -> Result<Event, TryRecvError> {
        self.events.try_recv()
    }

    /// Ends an engine that hangs.
    pub(crate) fn kill(&self) {
        // It only fails when the engine has quit already.
        let _ = pidfd_send_signal(&self.process, Signal::KILL);
    }
}

impl EventReader {
    fn run(self, wake: &dyn Fn()) {
        let Self {
            mut process,
            from,
            to,
        } = self;
        for event in knui_wire::receive(from) {
            let event = match event {
                Ok(event) => event,
                Err(error) => {
                    eprintln!("knui: bad event from the web engine: {error}");
                    break;
                }
            };
            if to.send(event).is_err() {
                break;
            }
            wake();
        }
        let deadline = Instant::now() + EXIT;
        while matches!(process.try_wait(), Ok(None)) {
            if Instant::now() > deadline {
                eprintln!("knui: the web engine hangs");
                let _ = process.kill();
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        match process.wait() {
            Ok(status) => eprintln!("knui: the web engine quit: {status}"),
            Err(error) => eprintln!("knui: could not wait for the web engine: {error}"),
        }
        drop(to);
        wake();
    }
}
