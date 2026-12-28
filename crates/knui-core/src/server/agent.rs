//! Which agent runs in a terminal, and what goes on with its conversation. Pi and Codex tell that with the
//! Program Resume Protocol (`OSC 7577`). Claude Code doesn't, but has a file for each of its processes.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::alphabet::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use rustix::rand::{GetRandomFlags, getrandom};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::wire::{Agent, Foreground};

/// The variable that programs get the token in.
pub(super) const TOKEN: &str = "OSC7577_TOKEN";
/// What a report can ask for with `need`.
const KEYS: [&str; 7] = ["pid", "time", "mac", "argv", "cwd", "clear", "need"];
/// How old a report can be, in seconds. Else a recording of a terminal could send it again.
const RECENT: u64 = 60;
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// Tells the reports of a terminal's own programs from text that only looks like one, as they know a token.
pub(super) struct Reports {
    token: String,
    /// The process and the time of the last one.
    last: (u32, u64),
}

#[derive(Debug, PartialEq)]
pub(super) struct Report {
    pid: u32,
    /// None if nothing goes on with it any more.
    resume: Option<Resume>,
}

#[derive(Debug, PartialEq)]
struct Resume {
    command: Vec<String>,
    folder: Option<String>,
}

/// What Claude Code writes about one of its processes. That isn't documented, so without any of these there
/// is just nothing to go on with.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Claude {
    session_id: String,
    cwd: String,
    proc_start: String,
}

struct Process {
    /// The first process of its terminal.
    session: u32,
    started: u64,
}

impl Reports {
    pub(super) fn new() -> io::Result<Self> {
        let mut random = [0; 16];
        getrandom(&mut random, GetRandomFlags::empty())?;
        Ok(Self {
            token: hex(&random),
            last: (0, 0),
        })
    }

    /// Those of the terminal that this process was the first of.
    pub(super) fn find(first: u32) -> Option<Self> {
        let token = variable(first, TOKEN)?.into_string().ok()?;
        Some(Self {
            token,
            last: (0, 0),
        })
    }

    pub(super) fn token(&self) -> &str {
        &self.token
    }

    pub(super) fn hear(&mut self, body: &str) -> Option<Report> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        self.hear_at(body, now.as_secs())
    }

    fn hear_at(&mut self, body: &str, now: u64) -> Option<Report> {
        let (body, sum) = body.rsplit_once(":mac=")?;
        if sum != hex(&Sha256::digest(format!("{body}:{}", self.token))) {
            return None;
        }
        let number = |name| {
            let mut pairs = body.split(':').filter_map(|pair| pair.split_once('='));
            pairs.find(|(other, _)| *other == name)?.1.parse().ok()
        };
        let (pid, time) = (u32::try_from(number("pid")?).ok()?, number("time")?);
        let is_older = self.last.0 == pid && time < self.last.1;
        if now.abs_diff(time) > RECENT || is_older {
            return None;
        }
        self.last = (pid, time);
        let resume = Resume::parse(body);
        Some(Report { pid, resume })
    }
}

impl Resume {
    /// Also none for a report that makes no sense: what the program said before no longer counts then.
    fn parse(body: &str) -> Option<Self> {
        let (mut command, mut folder) = (None, None);
        let mut keys = vec!["mac"];
        for pair in body.split(':') {
            let (key, value) = pair.split_once('=')?;
            if keys.contains(&key) {
                return None;
            }
            keys.push(key);
            match key {
                "argv" => command = Some(value.split(',').map(text).collect::<Option<Vec<_>>>()?),
                "cwd" => folder = Some(text(value).filter(|folder| folder.starts_with('/'))?),
                "clear" => return None,
                "need" if !value.split(',').all(|key| KEYS.contains(&key)) => return None,
                _ => {}
            }
        }
        let command = command?;
        let program = command.first()?;
        let is_name = !program.is_empty() && !program.starts_with('-') && !program.contains('/');
        (is_name || program.starts_with('/')).then_some(Self { command, folder })
    }
}

/// Keeps `agent` up to date. `front` has the terminal now, and `first` is its first process.
pub(super) fn follow(
    agent: &mut Option<Box<Agent>>,
    report: Option<Report>,
    front: Option<&Foreground>,
    first: u32,
) {
    if let Some(Report { pid, resume }) = report {
        agent.take_if(|agent| agent.pid == pid);
        *agent = resume
            .and_then(|resume| reported(pid, resume, first))
            .map(Box::new)
            .or(agent.take());
    }
    if let Some(front) = front.filter(|front| front.name == "claude") {
        claude(agent, front.pid);
    }
    agent.take_if(|agent| {
        let process = Process::find(agent.pid);
        process.is_none_or(|process| process.started != agent.started)
    });
}

fn reported(pid: u32, resume: Resume, first: u32) -> Option<Agent> {
    let process = Process::find(pid).filter(|process| process.session == first)?;
    let folder = resume.folder.or_else(|| {
        let folder = fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
        folder.into_os_string().into_string().ok()
    });
    Some(Agent {
        pid,
        started: process.started,
        command: resume.command,
        folder: folder?,
    })
}

/// It can have another conversation now, or one that nobody said anything in: that can't go on.
fn claude(agent: &mut Option<Box<Agent>>, pid: u32) {
    let home = variable(pid, "CLAUDE_CONFIG_DIR").map(PathBuf::from);
    let home = home.or_else(|| Some(Path::new(&variable(pid, "HOME")?).join(".claude")));
    let known = home.as_ref().and_then(|home| Claude::read(home, pid));
    // None while it writes that file.
    let (Some(home), Some(known)) = (home, known) else {
        return;
    };
    let command = ["claude", "--resume", &known.session_id];
    let is_same =
        |agent: &Agent| agent.pid == pid && agent.command == command && agent.folder == known.cwd;
    if agent.as_deref().is_some_and(is_same) {
        return;
    }
    agent.take_if(|agent| agent.pid == pid);
    if known.has_talk(&home)
        && let Some(process) = Process::find(pid)
    {
        *agent = Some(Box::new(Agent {
            pid,
            started: process.started,
            command: command.map(str::to_owned).into(),
            folder: known.cwd,
        }));
    }
}

impl Claude {
    fn read(home: &Path, pid: u32) -> Option<Self> {
        let known = fs::read(home.join(format!("sessions/{pid}.json"))).ok()?;
        let known: Self = serde_json::from_slice(&known).ok()?;
        // The file can be of a process that had this number before.
        let process = Process::find(pid)?;
        (process.started.to_string() == known.proc_start).then_some(known)
    }

    /// Whether somebody said something. How it names the folder of a project isn't documented.
    fn has_talk(&self, home: &Path) -> bool {
        let talk = format!("{}.jsonl", self.session_id);
        let projects = fs::read_dir(home.join("projects"));
        let mut projects = projects.into_iter().flatten().flatten();
        projects.any(|project| project.path().join(&talk).is_file())
    }
}

impl Process {
    /// None once it has ended.
    fn find(pid: u32) -> Option<Self> {
        let facts = fs::read(Path::new("/proc").join(pid.to_string()).join("stat")).ok()?;
        let facts = String::from_utf8_lossy(&facts);
        // Its name can have anything in it.
        let mut facts = facts.rsplit_once(')')?.1.split_whitespace();
        let state = facts.next()?;
        let session = facts.nth(2)?.parse().ok()?;
        let started = facts.nth(15)?.parse().ok()?;
        (state != "Z").then_some(Self { session, started })
    }
}

/// What a process got in a variable when it started.
fn variable(pid: u32, name: &str) -> Option<OsString> {
    let all = fs::read(format!("/proc/{pid}/environ")).ok()?;
    let mut all = all.split(|byte| *byte == 0);
    let value = all.find_map(|one| one.strip_prefix(name.as_bytes())?.strip_prefix(b"="))?;
    (!value.is_empty()).then(|| OsString::from_vec(value.to_vec()))
}

fn text(base64: &str) -> Option<String> {
    let text = String::from_utf8(BASE64.decode(base64).ok()?).ok()?;
    (!text.contains(char::is_control)).then_some(text)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIME: u64 = 1795543200;

    /// With the token of the examples.
    fn reports() -> Reports {
        Reports {
            token: "dummy-token-replace-me".to_owned(),
            last: (0, 0),
        }
    }

    /// Hears a report of process 5 with the right sum.
    fn hear(reports: &mut Reports, fields: &str) -> Option<Report> {
        let body = format!("pid=5:time={TIME}:{fields}");
        let sum = hex(&Sha256::digest(format!("{body}:{}", reports.token)));
        reports.hear_at(&format!("{body}:mac={sum}"), TIME)
    }

    #[test]
    fn reads_the_examples_of_the_protocol() {
        let nvim = "pid=74877:time=1795543200:argv=bnZpbQ==,LVM=,L2hvbWUvdXNlci8ubG9jYWwvc3RhdGUvbnZpbS9zZXNzaW9ucy84ZjJjMWQudmlt:mac=9dbb99bfb856749a87563839d7ce9062818d78cf25909db93f309e0cd3b1909b";
        let report = reports().hear_at(nvim, TIME).unwrap();
        let command = [
            "nvim",
            "-S",
            "/home/user/.local/state/nvim/sessions/8f2c1d.vim",
        ];
        let resume = Resume {
            command: command.map(str::to_owned).into(),
            folder: None,
        };
        assert_eq!((report.pid, report.resume), (74877, Some(resume)));

        let clear = "pid=74877:time=1795543200:clear=1:mac=c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93";
        let heard = |now| reports().hear_at(clear, now).is_some();
        let times = [TIME - 61, TIME - 60, TIME + 60, TIME + 61];
        assert_eq!(times.map(heard), [false, true, true, false]);
        let mut other = Reports::new().unwrap();
        assert_eq!(
            other.hear_at(clear, TIME),
            None,
            "it doesn't know the token"
        );
        assert_eq!(reports().hear_at("?", TIME), None);

        let mut later = reports();
        later.last = (74877, TIME + 1);
        assert_eq!(later.hear_at(clear, TIME), None, "there was a later one");
    }

    #[test]
    fn a_report_that_makes_no_sense_clears_what_was_there() {
        let mut reports = reports();
        let mut resume = |fields| hear(&mut reports, fields).unwrap().resume;
        for wrong in [
            "clear=1",
            "argv=Yg==:clear=1",
            "argv=Yg==:argv=Yg==",
            "argv=Yg==:pid=6",
            "argv=Yg==:need=later",
            "argv=Yg==:cwd=cmVs",
            "argv=Yg==,wqA=,AA==",
            "argv=Yg==,woA=",
            "argv=Yg==,f4A=",
            "argv=Yg==:nothing",
            "argv=",
            "argv=Li9h",
            "argv=LWE=",
            "cwd=Lw==",
        ] {
            assert_eq!(resume(wrong), None, "{wrong}");
        }
        let expected = Resume {
            command: vec!["b".to_owned(), ",".to_owned(), String::new()],
            folder: Some("/".to_owned()),
        };
        assert_eq!(
            resume("argv=Yg,LA==,:cwd=Lw:new=1:need=cwd"),
            Some(expected)
        );
    }
}
