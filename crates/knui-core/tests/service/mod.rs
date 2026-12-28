//! A knui-server that is a service of the user's systemd, with a name of its own.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use crate::private;

/// How long something can take.
const PATIENCE: Duration = Duration::from_secs(10);

/// The service, which goes with the test.
pub struct Service {
    pub session: String,
    runtime: PathBuf,
}

pub fn systemctl(arguments: &[&str]) -> String {
    let done = Command::new("systemctl")
        .arg("--user")
        .args(arguments)
        .output()
        .unwrap();
    String::from_utf8(done.stdout).unwrap().trim().to_owned()
}

impl Service {
    /// The service gets started by `launch`. Also returns a folder for the test. To call once, before any
    /// other thread starts.
    pub fn prepare(name: &str) -> Option<(Self, PathBuf)> {
        let runtime = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        let folder = private::folder()?.join(name);
        fs::create_dir_all(&folder).unwrap();
        let runtime = runtime.expect("a user session");
        let run = env::var("KNUI_TEST_SESSION").expect("tests/core.sh sets it");
        let session = format!("{run}-{name}");
        // SAFETY: no other thread runs yet.
        unsafe {
            env::set_var("XDG_RUNTIME_DIR", &runtime);
            env::set_var("KNUI_SESSION", &session);
        }
        let runtime = runtime.join(&session);
        Some((Self { session, runtime }, folder))
    }

    fn unit(&self) -> String {
        format!("{}-server.service", self.session)
    }

    pub fn show(&self, what: &str) -> u32 {
        let value = systemctl(&["show", "--value", "-p", what, &self.unit()]);
        value.parse().unwrap()
    }

    pub fn pid(&self) -> u32 {
        self.show("MainPID")
    }

    pub fn kill(&self) {
        // None while systemd waits to start it again.
        let pid = self.pid();
        if pid != 0 {
            kill(pid);
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        systemctl(&["stop", &self.unit()]);
        systemctl(&["stop", &format!("{}-*.scope", self.session)]);
        let runtime = self.runtime.parent().unwrap();
        let _ = fs::remove_file(runtime.join("systemd/user").join(self.unit()));
        let _ = fs::remove_dir_all(&self.runtime);
        systemctl(&["daemon-reload"]);
    }
}

pub fn kill(pid: u32) {
    // It can have ended just now.
    let _ = Command::new("kill")
        .args(["-9", &pid.to_string()])
        .output()
        .unwrap();
    wait_until("end", || !Path::new("/proc").join(pid.to_string()).exists());
}

pub fn wait_until(what: &str, is_so: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !is_so() {
        assert!(Instant::now() < deadline, "no {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Good enough to pick random moments.
pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }
}
