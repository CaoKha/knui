//! A program on a terminal of its own.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use rustix::io::Errno;
use rustix::ioctl::{Opcode, Updater, ioctl, opcode};
use rustix::process::{
    Pid, PidfdFlags, Signal, WaitId, WaitIdOptions, kill_process_group, pidfd_open, waitid,
};
use rustix::pty::{OpenptFlags, ioctl_tiocgptpeer, openpt, unlockpt};
use rustix::termios::{Winsize, tcgetpgrp, tcgetsid, tcgetwinsize, tcsetwinsize};

use super::keeper::Keep;
use crate::Size;
use crate::wire::Foreground;

const FLAGS: OpenptFlags = OpenptFlags::RDWR
    .union(OpenptFlags::NOCTTY)
    .union(OpenptFlags::CLOEXEC);
/// What systemd tells the server about itself. Programs would take it for their own.
const OF_SYSTEMD: [&str; 13] = [
    "FDSTORE",
    "INVOCATION_ID",
    "JOURNAL_STREAM",
    "LISTEN_FDNAMES",
    "LISTEN_FDS",
    "LISTEN_PID",
    "LISTEN_PIDFDID",
    "MANAGERPID",
    "MANAGERPIDFDID",
    "MEMORY_PRESSURE_WATCH",
    "MEMORY_PRESSURE_WRITE",
    "NOTIFY_SOCKET",
    "SYSTEMD_EXEC_PID",
];

/// The flag of `pidfd_info` that says that it has the code.
const PIDFD_INFO_EXIT: u64 = 1 << 3;
/// How long the system can take to say how a program ended.
const CODE: Duration = Duration::from_secs(1);

/// Where a process works. Only text can be sent and kept, so a folder whose name is none gets one that is
/// not there, as if it was deleted.
fn folder(process: &Path) -> Option<PathBuf> {
    let folder = fs::read_link(process.join("cwd")).ok()?;
    Some(folder.to_string_lossy().into_owned().into())
}

/// It hangs up when this is dropped.
pub(super) struct Program {
    pty: OwnedFd,
    pid: Pid,
    /// Ready when the program has ended.
    ended: OwnedFd,
}

/// The start of `pidfd_info` in linux/pidfd.h.
#[repr(C)]
#[derive(Default)]
struct PidfdInfo {
    mask: u64,
    cgroup: u64,
    /// Of the process, its parent and its users.
    ids: [u32; 11],
    /// As `wait` gives it.
    status: i32,
}

/// What a pane runs: its command, or the user's shell if that is empty. An error says what is missing.
pub(super) fn command(
    words: &[String],
    folder: &str,
    session: &BTreeMap<String, String>,
    keep: Option<&Keep>,
) -> Result<Command, String> {
    let variable = |name: &str| match session.get(name) {
        Some(value) => Some(value.into()),
        None => env::var_os(name),
    };
    let (program, arguments) = match words {
        [program, arguments @ ..] => (program.into(), arguments),
        [] => {
            let shell = variable("SHELL").filter(|shell| !shell.is_empty());
            (shell.unwrap_or_else(|| "/bin/sh".into()), words)
        }
    };
    let folder = Path::new(folder);
    if !folder.is_dir() {
        return Err(format!("there is no folder {}", folder.display()));
    }
    let path = variable("PATH").unwrap_or_default();
    let mut places = env::split_paths(&path);
    let is_there = match program.as_encoded_bytes().contains(&b'/') {
        true => folder.join(&program).is_file(),
        false => places.any(|place| place.join(&program).is_file()),
    };
    if !is_there {
        return Err(format!("there is no program {}", program.display()));
    }
    let mut command = match keep {
        Some(keep) => {
            let mut command = keep.systemd.run_in(&keep.name);
            command.arg(program);
            command
        }
        None => Command::new(program),
    };
    command.args(arguments);
    for name in OF_SYSTEMD {
        command.env_remove(name);
    }
    command
        .envs(session)
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("TERM_PROGRAM", knui_terminal::NAME)
        .env("TERM_PROGRAM_VERSION", knui_terminal::VERSION)
        // As it is written in the layout, also if a link is part of it.
        .env("PWD", folder)
        .current_dir(folder);
    Ok(command)
}

/// The outer side of a new terminal.
pub(super) fn terminal(size: Size) -> io::Result<OwnedFd> {
    let pty = openpt(FLAGS)?;
    unlockpt(&pty)?;
    rustix::io::ioctl_fionbio(&pty, true)?;
    tcsetwinsize(&pty, winsize(size))?;
    Ok(pty)
}

impl Program {
    pub(super) fn start(pty: OwnedFd, mut command: Command) -> io::Result<Self> {
        let inside = ioctl_tiocgptpeer(&pty, FLAGS)?;
        command
            .stdin(inside.try_clone()?)
            .stdout(inside.try_clone()?)
            .stderr(inside);
        // SAFETY: these are only system calls, which are allowed between fork and exec.
        unsafe {
            command.pre_exec(|| {
                rustix::process::setsid()?;
                rustix::process::ioctl_tiocsctty(rustix::stdio::stdin())?;
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        let pid = Pid::from_child(&child);
        match pidfd_open(pid, PidfdFlags::empty()) {
            Ok(ended) => Ok(Self { pty, pid, ended }),
            Err(error) => {
                child.kill()?;
                child.wait()?;
                Err(error.into())
            }
        }
    }

    /// One that an earlier server started, or none if it isn't there any more. `ended` is missing if that
    /// server died right after the start. `pid` is what it noted.
    pub(super) fn find(pty: OwnedFd, ended: Option<OwnedFd>, pid: Option<u32>) -> Option<Self> {
        // It has the terminal as long as it runs.
        let running = tcgetsid(&pty).ok();
        if let Some(ended) = ended {
            let noted = pid.and_then(|pid| Pid::from_raw(pid.cast_signed()));
            let pid = running.or(noted)?;
            return Some(Self { pty, pid, ended });
        }
        let pid = running?;
        let ended = pidfd_open(pid, PidfdFlags::empty()).ok()?;
        Some(Self { pty, pid, ended })
    }

    pub(super) fn pid(&self) -> u32 {
        self.pid.as_raw_pid().unsigned_abs()
    }

    pub(super) fn pty(&self) -> BorrowedFd<'_> {
        self.pty.as_fd()
    }

    pub(super) fn ended(&self) -> BorrowedFd<'_> {
        self.ended.as_fd()
    }

    pub(super) fn read(&self, bytes: &mut [u8]) -> io::Result<usize> {
        Ok(rustix::io::read(&self.pty, bytes)?)
    }

    pub(super) fn write(&self, bytes: &[u8]) -> io::Result<usize> {
        Ok(rustix::io::write(&self.pty, bytes)?)
    }

    pub(super) fn size(&self) -> Option<Size> {
        let size = tcgetwinsize(&self.pty).ok()?;
        Some(Size::new(size.ws_col, size.ws_row))
    }

    pub(super) fn resize(&self, size: Size) {
        // It only fails for something that is no terminal.
        let _ = tcsetwinsize(&self.pty, winsize(size));
    }

    /// Its code, or none if something killed it. Only for a program that has ended.
    pub(super) fn code(&self) -> Option<i32> {
        match waitid(WaitId::PidFd(self.ended()), WaitIdOptions::EXITED) {
            Ok(status) => return status?.exit_status(),
            // An earlier server started it, so systemd waits for it.
            Err(Errno::CHILD) => {}
            Err(_) => return None,
        }
        let until = Instant::now() + CODE;
        while Instant::now() < until {
            let info = end(&self.ended).ok()?;
            if info.mask & PIDFD_INFO_EXIT != 0 {
                let was_killed = info.status & 0x7f != 0;
                return (!was_killed).then_some(info.status >> 8 & 0xff);
            }
            thread::sleep(Duration::from_millis(1));
        }
        None
    }

    pub(super) fn foreground(&self) -> Option<Foreground> {
        let pid = tcgetpgrp(&self.pty).ok()?.as_raw_pid();
        let process = Path::new("/proc").join(pid.to_string());
        let name = fs::read_to_string(process.join("comm")).ok()?;
        Some(Foreground {
            pid: pid.unsigned_abs(),
            name: name.trim_end().to_owned(),
            folder: folder(&process)?,
        })
    }

    /// Makes the program in the foreground draw everything again.
    pub(super) fn redraw(&self) {
        if let Ok(front) = tcgetpgrp(&self.pty) {
            let _ = kill_process_group(front, Signal::WINCH);
        }
    }

    /// Tells it that its terminal goes.
    pub(super) fn hang_up(&self) {
        self.signal(Signal::HUP);
        // A stopped one doesn't hear it.
        self.signal(Signal::CONT);
    }

    pub(super) fn kill(&self) {
        self.signal(Signal::KILL);
    }

    /// Its own processes and those in the foreground, which can be of another program.
    fn signal(&self, signal: Signal) {
        let front = tcgetpgrp(&self.pty).ok().filter(|front| *front != self.pid);
        for group in front.into_iter().chain([self.pid]) {
            // It can be gone already.
            let _ = kill_process_group(group, signal);
        }
    }
}

fn winsize(size: Size) -> Winsize {
    Winsize {
        ws_row: size.rows(),
        ws_col: size.columns(),
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

/// What the system knows about how a process ended.
fn end(process: &OwnedFd) -> io::Result<PidfdInfo> {
    const GET_INFO: Opcode = opcode::read_write::<PidfdInfo>(0xff, 11);
    let mut info = PidfdInfo {
        mask: PIDFD_INFO_EXIT,
        ..PidfdInfo::default()
    };
    // SAFETY: this is PIDFD_GET_INFO, and the struct is the first version of what it takes. The kernel
    // reads the size of it from the opcode.
    unsafe { ioctl(process, Updater::<GET_INFO, _>::new(&mut info))? };
    Ok(info)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;
    use std::process;

    use super::*;
    use crate::wire;

    /// Such as from an archive of an old system. The server would end while it tells the app.
    #[test]
    fn a_folder_whose_name_is_no_text_can_be_sent() {
        let process = env::temp_dir().join(format!("knui-folder-{}", process::id()));
        fs::create_dir_all(&process).unwrap();
        let name = OsStr::from_bytes(b"/caf\xe9");
        symlink(name, process.join("cwd")).unwrap();
        let there = folder(&process).unwrap();
        fs::remove_dir_all(&process).unwrap();
        assert_eq!(there, Path::new("/caf\u{fffd}"));
        assert!(wire::encode(&Path::new(name)).is_err());
        assert!(wire::encode(&there).is_ok());
    }
}
