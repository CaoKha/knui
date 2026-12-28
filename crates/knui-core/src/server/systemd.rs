//! systemd starts the server again when it dies, and keeps files open in between. It also has a group of
//! processes for each terminal, a scope, so that all that a program started can be ended.

use std::env;
use std::fs;
use std::io::{self, IoSlice, PipeReader, Read};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};

use rustix::io::{FdFlags, fcntl_setfd};
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use rustix::process::Pid;

use crate::wire;

/// The number of the first file that a service gets.
const FIRST: RawFd = 3;

pub(super) struct Systemd {
    socket: UnixDatagram,
    /// The server's own unit.
    unit: String,
    /// The folder of the kernel where that is, and the scopes too.
    scopes: PathBuf,
}

impl Systemd {
    /// None if the server isn't one of its services that can keep files. To call once, before anything
    /// opens files.
    pub(super) fn find() -> io::Result<Option<Self>> {
        let Some(address) = env::var_os("NOTIFY_SOCKET").filter(|_| has("FDSTORE")) else {
            return Ok(None);
        };
        let address = match address.as_encoded_bytes() {
            [b'@', name @ ..] => SocketAddr::from_abstract_name(name)?,
            _ => SocketAddr::from_pathname(&address)?,
        };
        let socket = UnixDatagram::unbound()?;
        socket.connect_addr(&address)?;
        let groups = fs::read_to_string("/proc/self/cgroup")?;
        let own = groups.trim_end().strip_prefix("0::/").unwrap_or_default();
        let (slice, unit) = own.rsplit_once('/').unwrap_or_default();
        Ok(Some(Self {
            socket,
            unit: unit.to_owned(),
            scopes: Path::new("/sys/fs/cgroup").join(slice),
        }))
    }

    /// The files that it kept, with their names. To call once.
    pub(super) fn kept(&self) -> io::Result<Vec<(String, OwnedFd)>> {
        let is_for_us = env::var("LISTEN_PID").is_ok_and(|pid| pid == process::id().to_string());
        let names = env::var("LISTEN_FDNAMES").ok().filter(|_| is_for_us);
        let names = names.as_deref().unwrap_or_default();
        let names = names.split(':').filter(|name| !name.is_empty());
        let files = names.zip(FIRST..).map(|(name, number)| {
            // SAFETY: systemd opened this file for us, and nothing else here has its number.
            let file = unsafe { OwnedFd::from_raw_fd(number) };
            // Programs must not get it.
            fcntl_setfd(&file, FdFlags::CLOEXEC)?;
            Ok((name.to_owned(), file))
        });
        files.collect()
    }

    /// The server has what it needs.
    pub(super) fn ready(&self) -> io::Result<()> {
        self.socket.send(b"READY=1").map(drop)
    }

    /// Also keeps a terminal that no program has open.
    pub(super) fn keep(&self, name: &str, file: BorrowedFd<'_>) -> io::Result<()> {
        self.send(&format!("FDSTORE=1\nFDPOLL=0\nFDNAME={name}"), file)
    }

    pub(super) fn forget(&self, name: &str) -> io::Result<()> {
        let message = format!("FDSTOREREMOVE=1\nFDNAME={name}");
        self.socket.send(message.as_bytes()).map(drop)
    }

    /// Returns once it has done all that was asked before.
    pub(super) fn wait(&self) -> io::Result<()> {
        let (mut end, theirs): (PipeReader, _) = io::pipe()?;
        self.send("BARRIER=1", theirs.as_fd())?;
        drop(theirs);
        // It closes its copy when it comes to this.
        end.read_to_end(&mut Vec::new()).map(drop)
    }

    fn send(&self, message: &str, file: BorrowedFd<'_>) -> io::Result<()> {
        let files = [file];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        assert!(control.push(SendAncillaryMessage::ScmRights(&files)));
        let message = [IoSlice::new(message.as_bytes())];
        sendmsg(&self.socket, &message, &mut control, SendFlags::empty())?;
        Ok(())
    }

    /// Runs the rest of its arguments in a new scope, in the place of itself. The program keeps the process
    /// number, the folder and the variables.
    pub(super) fn run_in(&self, name: &str) -> Command {
        let mut command = Command::new("systemd-run");
        command
            .args(["--user", "--scope", "--quiet", "--collect"])
            .arg("--expand-environment=no")
            .args(["--no-ask-password", &format!("--unit={}", scope(name))])
            .arg("--description=A terminal of knui")
            // For when the computer turns off. A shell only goes for this one.
            .args(["-p", "SendSIGHUP=yes", "-p", "TimeoutStopSec=2"])
            // When the computer turns off, the server ends first. Else it tells the app that programs ended,
            // and the app closes their panes.
            .args(["-p", &format!("Before={}", self.unit)])
            .arg("--");
        command
    }

    /// The processes in it, which can end and start others meanwhile. None are left once it is gone.
    pub(super) fn processes(&self, name: &str) -> Vec<Pid> {
        let list = fs::read_to_string(self.scopes.join(scope(name)).join("cgroup.procs"));
        let list = list.unwrap_or_default();
        let numbers = list.lines().filter_map(|line| line.parse().ok());
        numbers.filter_map(Pid::from_raw).collect()
    }

    /// Ends all of them at once. This doesn't ask systemd to stop the scope: a server that starts would
    /// have to wait for that, as it comes after its scopes.
    pub(super) fn kill(&self, name: &str) {
        // It fails if the scope is gone.
        let _ = fs::write(self.scopes.join(scope(name)).join("cgroup.kill"), "1");
    }

    /// Removes a scope that nothing runs in. That is mostly gone by itself, but systemd never notices the
    /// end of a program that died on its way there.
    pub(super) fn remove(&self, name: &str) {
        let scope = scope(name);
        if !self.scopes.join(&scope).exists() {
            return;
        }
        let mut stop = Command::new("systemctl");
        stop.args(["--user", "--no-block", "stop", &scope]);
        // It can have gone just now, which isn't worth a line in the log.
        if let Err(error) = stop.stderr(Stdio::null()).status() {
            eprintln!("knui-server: can't remove {scope}: {error}");
        }
    }
}

#[cfg(test)]
impl Systemd {
    /// One that nobody listens to.
    pub(super) fn deaf() -> Self {
        Self {
            socket: UnixDatagram::unbound().unwrap(),
            unit: String::new(),
            scopes: PathBuf::new(),
        }
    }
}

fn scope(name: &str) -> String {
    format!("{}-{name}.scope", wire::session())
}

fn has(name: &str) -> bool {
    env::var_os(name).is_some_and(|value| !value.is_empty() && value != "0")
}
