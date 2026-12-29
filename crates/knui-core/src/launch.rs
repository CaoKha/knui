//! Starts knui-server as a service of systemd, which starts it again when it dies. When there is a new
//! build of it, that takes over, and the programs go on.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};

use crate::wire;

/// How long the server can take until it listens, without systemd.
const START: Duration = Duration::from_secs(5);
/// What the server has to know about this session. systemd has its own variables.
const VARIABLES: [&str; 2] = ["KNUI_SESSION", "XDG_STATE_HOME"];
/// What programs in terminals need to reach this login's display, sound and keys.
const LOGIN: [&str; 5] = [
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "DBUS_SESSION_BUS_ADDRESS",
    "SSH_AUTH_SOCK",
];

/// The variables that programs get, as the server can be older than this login.
pub fn session() -> BTreeMap<String, String> {
    let variables = LOGIN.iter();
    variables
        .filter_map(|name| Some((name.to_string(), env::var(name).ok()?)))
        .collect()
}

/// Returns once this build of the server runs.
pub fn launch(program: &Path) -> anyhow::Result<()> {
    let wanted = build(program).with_context(|| format!("no {}", program.display()))?;
    let is_there = UnixStream::connect(wire::socket()).is_ok();
    if is_there && fs::read_to_string(wire::lock()).is_ok_and(|running| running == wanted) {
        return Ok(());
    }
    if !has_systemd() {
        ensure!(
            !is_there,
            "another version of knui-server runs, and its programs would end with it"
        );
        return start(program);
    }
    have_served(program, "restart")
}

/// Starts the server for a script, if none runs. One that is just starting stays.
pub(crate) fn launch_missing(program: &Path) -> anyhow::Result<()> {
    if has_systemd() {
        have_served(program, "start")
    } else {
        start(program)
    }
}

fn has_systemd() -> bool {
    wire::runtime().join("systemd/private").exists()
}

/// Has systemd run it, with this command of systemctl.
fn have_served(program: &Path, how: &str) -> anyhow::Result<()> {
    let unit = format!("{}-server.service", wire::session());
    let folder = wire::runtime().join("systemd/user");
    fs::create_dir_all(&folder)?;
    fs::write(folder.join(&unit), service(program))?;
    // Also if the file is the same: an app can have died before this.
    systemctl(&["daemon-reload"])?;
    systemctl(&[how, &unit])
}

/// Tells one build of a program from another, also the same one in another place: systemd starts it there.
pub(crate) fn build(program: &Path) -> io::Result<String> {
    let file = fs::metadata(program)?;
    let (seconds, nanoseconds) = (file.mtime(), file.mtime_nsec());
    let (device, number, size) = (file.dev(), file.ino(), file.size());
    let place = fs::canonicalize(program)?;
    let place = place.display();
    Ok(format!(
        "{device} {number} {size} {seconds}.{nanoseconds} {place}"
    ))
}

fn service(program: &Path) -> String {
    let variables = VARIABLES.iter().filter_map(|name| {
        let value = env::var(name).ok()?;
        Some(format!(
            "Environment={}\n",
            quoted(&format!("{name}={value}"))
        ))
    });
    let variables: String = variables.collect();
    let program = quoted(&program.display().to_string());
    // Only the server is in it: each program has a scope. `KillMode` is for one that isn't there yet.
    format!(
        "[Unit]
Description=Runs the terminals of Knui
StartLimitIntervalSec=0

[Service]
Type=notify
ExecStart=:{program}
{variables}Restart=always
RestartSec=200ms
KillMode=process
FileDescriptorStoreMax=4096
"
    )
}

/// For systemd, which has a meaning for some characters.
fn quoted(text: &str) -> String {
    let text = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{}\"", text.replace('%', "%%"))
}

fn systemctl(arguments: &[&str]) -> anyhow::Result<()> {
    let done = Command::new("systemctl")
        .arg("--user")
        .args(arguments)
        .stdin(Stdio::null())
        .output()
        .context("can't run systemctl")?;
    if !done.status.success() {
        let why = String::from_utf8_lossy(&done.stderr);
        bail!("systemctl {} failed: {}", arguments.join(" "), why.trim());
    }
    Ok(())
}

/// Without systemd it can't survive a crash, but it still outlives the app.
fn start(program: &Path) -> anyhow::Result<()> {
    let mut command = Command::new(program);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: this is only a system call, which is allowed between fork and exec.
    unsafe {
        command.pre_exec(|| {
            rustix::process::setsid()?;
            Ok(())
        });
    }
    let mut server = command.spawn()?;
    let deadline = Instant::now() + START;
    while UnixStream::connect(wire::socket()).is_err() {
        if let Some(status) = server.try_wait()? {
            bail!("knui-server ended: {status}");
        }
        ensure!(Instant::now() < deadline, "knui-server doesn't listen");
        thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemd_reads_any_path_as_it_is() {
        assert_eq!(quoted(r#"/a "b"\c 100%"#), r#""/a \"b\"\\c 100%%""#);
    }
}
