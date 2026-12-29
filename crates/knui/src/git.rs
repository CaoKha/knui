//! What changed in a repository. The user's own `git` reads it, and only reads: it takes no locks, so it is
//! never in the way of an agent.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rustix::fs::{MemfdFlags, OFlags, SealFlags, fcntl_add_seals, memfd_create};
use rustix::io::Errno;

use crate::lines::{Lines, language};
use crate::programs;

/// How many seconds git may take.
const PATIENCE: &str = "20";
/// How many files of a section show.
const MOST_FILES: usize = 1000;
/// How many changed lines of a file show.
const MOST_LINES: usize = 20_000;
/// How many bytes of a file are read. The same as `core.bigFileThreshold` below.
const LARGEST: u64 = 4 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Group {
    Uncommitted,
    /// In the commits that the default branch doesn't have.
    Committed,
}

/// Names a file: it can be in both groups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Id {
    pub(crate) group: Group,
    /// From the folder of the repository.
    pub(crate) path: PathBuf,
}

pub(crate) struct Question {
    /// The folder of the repository.
    pub(crate) root: PathBuf,
    /// The files whose lines are wanted.
    pub(crate) open: Vec<Id>,
}

pub(crate) struct Answer {
    pub(crate) root: PathBuf,
    pub(crate) took: Duration,
    pub(crate) sections: Result<Vec<Section>, Problem>,
}

/// The files of a group. There is none for a group without files.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Section {
    pub(crate) group: Group,
    pub(crate) name: String,
    pub(crate) files: Vec<File>,
    /// How many there are besides these.
    pub(crate) more: usize,
    /// Why the files are not known.
    pub(crate) problem: Option<Problem>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct File {
    pub(crate) path: PathBuf,
    pub(crate) kind: Kind,
    /// How many lines came and went. None if it is not text, or was not read.
    pub(crate) count: Option<[usize; 2]>,
    /// None unless it was asked for.
    pub(crate) diff: Option<Diff>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Kind {
    New,
    Changed,
    Deleted,
    Renamed { from: PathBuf },
    Conflict,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Diff {
    Lines(Lines),
    /// Why there are no lines.
    Said(&'static str),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Problem {
    NoProgram,
    Slow,
    /// In the words of git.
    Said(String),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoProgram => "This needs git, which is not installed.",
            Self::Slow => "git did not answer.",
            Self::Said(said) => said,
        })
    }
}

pub(crate) fn read(Question { root, open }: Question) -> Answer {
    // Else the time that the user's shell takes would count as git's.
    programs::path();
    let began = Instant::now();
    let sections = Git::new(&root).and_then(|git| git.sections(&open));
    Answer {
        took: began.elapsed(),
        root,
        sections,
    }
}

struct Git<'a> {
    root: &'a Path,
    /// What goes over the settings of the user and of the repository.
    settings: Vec<(OsString, &'static str)>,
}

/// What git says about the files, before anything is counted.
#[derive(Default)]
struct Status {
    /// All that are not as in the last commit, but for new ones.
    touched: HashSet<PathBuf>,
    new: Vec<PathBuf>,
    /// Those whose merge waits for somebody. They are among the touched ones too.
    conflicts: Vec<PathBuf>,
}

impl Status {
    /// Reads `git status --porcelain=v2 -z --no-renames`.
    fn parse(said: &[u8]) -> Self {
        let mut status = Self::default();
        for line in said.split(|byte| *byte == 0) {
            // The path is the last field, and can have spaces.
            let path = |fields| {
                line.splitn(fields, |byte| *byte == b' ')
                    .last()
                    .map(to_path)
            };
            match line.first() {
                Some(b'?') => status.new.extend(path(2)),
                Some(b'1') => status.touched.extend(path(9)),
                Some(b'u') => {
                    status.conflicts.extend(path(11));
                    status.touched.extend(path(11));
                }
                _ => {}
            }
        }
        status
    }
}

impl<'a> Git<'a> {
    fn new(root: &'a Path) -> Result<Self, Problem> {
        let settings = SETTINGS.map(|(name, value)| (name.into(), value));
        let mut git = Self {
            root,
            settings: settings.into(),
        };
        git.settings.extend(git.filters()?);
        Ok(git)
    }

    /// A repository can name programs that git then runs for each file. This turns them off. Those that the
    /// user has for all repositories stay.
    fn filters(&self) -> Result<Vec<(OsString, &'static str)>, Problem> {
        let args = [
            "config",
            "--show-scope",
            "--null",
            "--name-only",
            "--get-regexp",
            "^filter\\.",
        ];
        let (said, _) = self.run(&args, &[])?;
        let mut fields = said.split(|byte| *byte == 0);
        let mut off = Vec::new();
        while let (Some(scope), Some(name)) = (fields.next(), fields.next()) {
            if !matches!(scope, b"local" | b"worktree") {
                continue;
            }
            let Some(end) = name.iter().rposition(|byte| *byte == b'.') else {
                continue;
            };
            for (what, value) in [("clean", ""), ("process", ""), ("required", "false")] {
                let name = [&name[..=end], what.as_bytes()].concat();
                off.push((OsString::from_vec(name), value));
            }
        }
        Ok(off)
    }

    fn sections(&self, open: &[Id]) -> Result<Vec<Section>, Problem> {
        let head = self.find(&["rev-parse", "--verify", "--quiet", "HEAD"])?;
        let from = match &head {
            Some(head) => head.clone(),
            // Before the first commit: a tree without files, which git always knows.
            None => self.text(&["hash-object", "-t", "tree", "--stdin"])?,
        };
        let name = "Not committed".to_owned();
        let files = self.uncommitted(&from)?;
        let uncommitted = self.section(Group::Uncommitted, name, files, &[&from], open)?;
        let committed = head.map(|head| self.committed(&head, open));
        // The files that an agent works on show also when these can't be read.
        let committed = committed.unwrap_or(Ok(None)).unwrap_or_else(|problem| {
            Some(Section {
                group: Group::Committed,
                name: "Committed on this branch".to_owned(),
                files: Vec::new(),
                more: 0,
                problem: Some(problem),
            })
        });
        Ok(uncommitted.into_iter().chain(committed).collect())
    }

    fn uncommitted(&self, from: &str) -> Result<Vec<File>, Problem> {
        let args = [
            "status",
            "--porcelain=v2",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            SUBMODULES,
        ];
        let status = Status::parse(&self.run(&args, &[])?.0);
        let mut files = self.changed(&[from])?;
        // Some were only written again as they were.
        files.retain(|file| status.touched.contains(&file.path));
        for path in status.conflicts {
            match files.iter_mut().find(|file| file.path == path) {
                Some(file) => file.kind = Kind::Conflict,
                // It is as in the last commit, but the other side changed it.
                None => files.push(File {
                    path,
                    kind: Kind::Conflict,
                    count: Some([0, 0]),
                    diff: None,
                }),
            }
        }
        files.extend(status.new.into_iter().map(|path| File {
            path,
            kind: Kind::New,
            count: None,
            diff: None,
        }));
        // One that git shall forget is still there, as a new one.
        files.sort_by(|a, b| a.path.cmp(&b.path));
        files.dedup_by(|b, a| a.path == b.path);
        Ok(files)
    }

    fn committed(&self, head: &str, open: &[Id]) -> Result<Option<Section>, Problem> {
        let Some(base) = self.base()? else {
            return Ok(None);
        };
        let fork = self.find(&["merge-base", &base, head])?;
        let Some(fork) = fork.filter(|fork| fork != head) else {
            return Ok(None);
        };
        let short = base.trim_start_matches("refs/heads/");
        let short = short.trim_start_matches("refs/remotes/");
        let range = [&*fork, head];
        let files = self.changed(&range)?;
        let name = format!("Committed since {short}");
        self.section(Group::Committed, name, files, &range, open)
    }

    fn section(
        &self,
        group: Group,
        name: String,
        mut files: Vec<File>,
        range: &[&str],
        open: &[Id],
    ) -> Result<Option<Section>, Problem> {
        let more = files.len().saturating_sub(MOST_FILES);
        files.truncate(MOST_FILES);
        for file in &mut files {
            let asked = open
                .iter()
                .any(|id| id.group == group && id.path == file.path);
            // git doesn't say how many lines a file has that it doesn't know.
            if file.count.is_none() && file.kind == Kind::New && group == Group::Uncommitted {
                (file.count, file.diff) = self.new_file(&file.path, asked);
            } else if asked {
                file.diff = Some(self.diff(file, range)?);
            }
        }
        Ok((!files.is_empty()).then_some(Section {
            group,
            name,
            files,
            more,
            problem: None,
        }))
    }

    /// The branch that work goes to, by its full name.
    fn base(&self) -> Result<Option<String>, Problem> {
        const BRANCHES: [&str; 5] = [
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
            "refs/remotes/origin/master",
            "refs/heads/main",
            "refs/heads/master",
        ];
        let mut args = vec!["for-each-ref", "--format=%(refname) %(symref)"];
        args.extend(BRANCHES);
        let said = self.text(&args)?;
        let known: HashMap<_, _> = said
            .lines()
            .map(|line| line.split_once(' ').unwrap_or((line, "")))
            .collect();
        // The first one stands for another.
        let found = BRANCHES.iter().find_map(|name| {
            let (name, stands_for) = known.get_key_value(name)?;
            Some(if stands_for.is_empty() {
                name
            } else {
                stands_for
            })
        });
        Ok(found.map(|name| (*name).to_owned()))
    }

    fn changed(&self, range: &[&str]) -> Result<Vec<File>, Problem> {
        let mut args = vec!["diff", "--raw", "--numstat", "-z"];
        args.extend(DIFF);
        args.extend(range);
        args.push("--");
        Ok(files(&self.run(&args, &[])?.0))
    }

    /// How many lines a file has that git doesn't know, and these lines if they are `asked` for.
    fn new_file(&self, path: &Path, asked: bool) -> (Option<[usize; 2]>, Option<Diff>) {
        let text = match read_file(&self.root.join(path)) {
            Ok(text) => text,
            Err(why) => return (None, asked.then_some(Diff::Said(why))),
        };
        let count = text.lines().count();
        if count > MOST_LINES {
            return (None, asked.then_some(Diff::Said(TOO_LARGE)));
        }
        let lines = asked.then(|| {
            Diff::Lines(Lines::all_new(&text, language(path, text.len())))
                .or_said("This file is empty.")
        });
        (Some([count, 0]), lines)
    }

    fn diff(&self, file: &File, range: &[&str]) -> Result<Diff, Problem> {
        match file.count {
            None => return Ok(Diff::Said(NO_TEXT)),
            Some([added, removed]) if added + removed > MOST_LINES => {
                return Ok(Diff::Said(TOO_LARGE));
            }
            Some(_) => {}
        }
        let mut args = vec!["diff", ALL_LINES];
        args.extend(DIFF);
        args.extend(range);
        args.push("--");
        let from = match &file.kind {
            Kind::Renamed { from } => Some(from.as_os_str()),
            _ => None,
        };
        let paths: Vec<&OsStr> = from.into_iter().chain([file.path.as_os_str()]).collect();
        let said = self.run(&args, &paths)?.0;
        // The attributes of a file can say that it is text, whatever its size. Both versions are in there,
        // and each line has a sign.
        if said.len() as u64 > 4 * LARGEST {
            return Ok(Diff::Said(TOO_LARGE));
        }
        let said = String::from_utf8_lossy(&said);
        let lines = Lines::parse(&said, language(&file.path, said.len()));
        Ok(Diff::Lines(lines).or_said("No line changed."))
    }

    fn text(&self, args: &[&str]) -> Result<String, Problem> {
        let (said, _) = self.run(args, &[])?;
        Ok(String::from_utf8_lossy(&said).trim().to_owned())
    }

    /// None if git says that there is no such thing.
    fn find(&self, args: &[&str]) -> Result<Option<String>, Problem> {
        let (said, found) = self.run(args, &[])?;
        Ok(found.then(|| String::from_utf8_lossy(&said).trim().to_owned()))
    }

    /// What git writes, and whether it found what it was asked for.
    fn run(&self, args: &[&str], paths: &[&OsStr]) -> Result<(Vec<u8>, bool), Problem> {
        let mut git = command(PATIENCE);
        git.arg("--literal-pathspecs")
            .args(args)
            .args(paths)
            .current_dir(self.root)
            // It would win over the number of lines that is asked for.
            .env_remove("GIT_DIFF_OPTS");
        self.guard(&mut git);
        output(git)
    }

    fn guard(&self, git: &mut Command) {
        // It would write the index, and then run a hook.
        git.env("GIT_OPTIONAL_LOCKS", "0")
            // It would load what a partial clone left out, with a program that the repository can name.
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_CONFIG_COUNT", self.settings.len().to_string());
        for (at, (name, value)) in self.settings.iter().enumerate() {
            git.env(format!("GIT_CONFIG_KEY_{at}"), name);
            git.env(format!("GIT_CONFIG_VALUE_{at}"), value);
        }
    }
}

/// The user's own git, which only looks at the repository around `root`, and runs no program that this names.
pub(crate) fn guarded(patience: &str, root: &Path) -> Result<Command, Problem> {
    let mut git = command(patience);
    Git::new(root)?.guard(&mut git);
    Ok(git)
}

/// The user's own git, which may take so many seconds.
pub(crate) fn command(patience: &str) -> Command {
    let mut git = Command::new("timeout");
    git.args([patience, "git"]).stdin(Stdio::null());
    if let Some(path) = programs::path() {
        git.env("PATH", path);
    }
    git
}

/// What git writes, and whether it found what it was asked for.
pub(crate) fn output(mut git: Command) -> Result<(Vec<u8>, bool), Problem> {
    let mut run = || -> io::Result<_> {
        // Not pipes: a program that a hook leaves running would keep them open.
        let flags = MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING;
        let file = || memfd_create("knui-git", flags).map(fs::File::from);
        let (mut said, mut wrong) = (file()?, file()?);
        git.stdout(said.try_clone()?).stderr(wrong.try_clone()?);
        let status = git.status()?;
        Ok((status, read_all(&mut said)?, read_all(&mut wrong)?))
    };
    let (status, said, wrong) = run().map_err(|error| Problem::Said(error.to_string()))?;
    match status.code() {
        Some(0) => Ok((said, true)),
        Some(1) if wrong.is_empty() => Ok((said, false)),
        Some(124) => Err(Problem::Slow),
        Some(126 | 127) if wrong.starts_with(b"timeout: ") => Err(Problem::NoProgram),
        _ => {
            let wrong = String::from_utf8_lossy(&wrong);
            Err(Problem::Said(wrong.trim().to_owned()))
        }
    }
}

fn read_all(file: &mut fs::File) -> io::Result<Vec<u8>> {
    let mut all = Vec::new();
    // Such a program could fill the memory.
    fcntl_add_seals(&*file, SealFlags::WRITE)?;
    file.rewind()?;
    file.read_to_end(&mut all)?;
    Ok(all)
}

/// So that the user's settings don't change what git writes.
const DIFF: [&str; 7] = [
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--no-relative",
    "--find-renames",
    "--submodule=short",
    SUBMODULES,
];
/// More than a file of the largest size has.
const ALL_LINES: &str = "--unified=10000000";
/// What is not committed in a submodule is its own matter. git would run there with that one's settings.
const SUBMODULES: &str = "--ignore-submodules=dirty";
const SETTINGS: [(&str, &str); 4] = [
    // A program that the repository names.
    ("core.fsmonitor", "false"),
    // It would take the lock of the index, and write it.
    ("diff.autoRefreshIndex", "false"),
    ("diff.suppressBlankEmpty", "false"),
    // Larger files count as not text.
    ("core.bigFileThreshold", "4m"),
];
const NO_TEXT: &str = "This is not a text file, or a very large one.";
const TOO_LARGE: &str = "This is too much to show here.";

impl Diff {
    fn or_said(self, said: &'static str) -> Self {
        match self {
            Self::Lines(lines) if lines.len() == 0 => Self::Said(said),
            diff => diff,
        }
    }
}

fn read_file(path: &Path) -> Result<String, &'static str> {
    const NO_FILE: &str = "This is not a file, but a link, a folder or something else.";
    // Without these a pipe would hold this up for ever.
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let mut options = OpenOptions::new();
    let file = options
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(path);
    let file = file.map_err(|error| match error.raw_os_error() {
        Some(code) if code == Errno::LOOP.raw_os_error() => NO_FILE,
        _ => "This file can't be read.",
    })?;
    if !file.metadata().is_ok_and(|file| file.is_file()) {
        return Err(NO_FILE);
    }
    let mut bytes = Vec::new();
    let read = file.take(LARGEST + 1).read_to_end(&mut bytes);
    if read.is_err() {
        return Err("This file can't be read.");
    }
    if bytes.len() as u64 > LARGEST {
        return Err(TOO_LARGE);
    }
    if bytes.contains(&0) {
        return Err(NO_TEXT);
    }
    Ok(String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()))
}

fn to_path(bytes: &[u8]) -> PathBuf {
    OsString::from_vec(bytes.to_vec()).into()
}

/// Reads `git diff --raw --numstat -z`: first what happened to each file, then how many lines changed.
fn files(said: &[u8]) -> Vec<File> {
    let mut files: Vec<File> = Vec::new();
    let mut counts = HashMap::new();
    let mut fields = said.split(|byte| *byte == 0);
    while let Some(field) = fields.next() {
        if field.starts_with(b":") {
            let status = field.rsplit(|byte| *byte == b' ').next();
            let status = status.and_then(|status| status.first());
            let Some(path) = fields.next() else { break };
            let (path, kind) = match status {
                Some(b'R' | b'C') => {
                    let from = to_path(path);
                    let Some(path) = fields.next() else { break };
                    (path, Kind::Renamed { from })
                }
                Some(b'A') => (path, Kind::New),
                Some(b'D') => (path, Kind::Deleted),
                _ => (path, Kind::Changed),
            };
            files.push(File {
                path: to_path(path),
                kind,
                count: None,
                diff: None,
            });
            continue;
        }
        let mut parts = field.splitn(3, |byte| *byte == b'\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        // A new name comes on its own, after the old one.
        let path = if path.is_empty() {
            fields.nth(1)
        } else {
            Some(path)
        };
        let number = |digits: &[u8]| str::from_utf8(digits).ok()?.parse::<usize>().ok();
        if let Some(path) = path {
            // Without numbers it is not text.
            let count = number(added).zip(number(removed)).map(<[usize; 2]>::from);
            counts.insert(path, count);
        }
    }
    for file in &mut files {
        let count = counts.get(file.path.as_os_str().as_bytes());
        // Nothing is said of one without other lines.
        file.count = count.copied().unwrap_or(Some([0, 0]));
    }
    files
}

#[cfg(test)]
mod tests {
    use std::{env, fs, process};

    use std::os::unix::fs::PermissionsExt;
    use std::time::UNIX_EPOCH;

    use super::*;
    use crate::lines::{LONGEST, Side};

    struct Repository(PathBuf);

    impl Repository {
        fn new(name: &str) -> Self {
            let root = env::temp_dir().join(format!("knui-git-{name}-{}", process::id()));
            fs::create_dir_all(&root).unwrap();
            let repository = Self(root);
            repository.git(&["init", "-q", "-b", "main"]);
            repository
        }

        fn git(&self, args: &[&str]) -> bool {
            let mut git = Command::new("git");
            git.args(["-c", "user.name=a", "-c", "user.email=a@example.com"]);
            git.args(["-c", "commit.gpgsign=false"]);
            let output = git.args(args).current_dir(&self.0).output().unwrap();
            output.status.success()
        }

        fn write(&self, file: &str, text: impl AsRef<[u8]>) {
            let file = self.0.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }

        fn commit(&self) {
            assert!(self.git(&["add", "-A"]) && self.git(&["commit", "-qm", "a"]));
        }

        fn read(&self, open: &[(Group, &str)]) -> Vec<Section> {
            let open = open.iter().map(|(group, path)| Id {
                group: *group,
                path: path.into(),
            });
            let question = Question {
                root: self.0.clone(),
                open: open.collect(),
            };
            read(question).sections.unwrap()
        }
    }

    impl Drop for Repository {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    /// The path, the kind and the counts of each file.
    fn names(section: &Section) -> Vec<(&str, &Kind, Option<[usize; 2]>)> {
        let files = section.files.iter();
        files
            .map(|file| (file.path.to_str().unwrap(), &file.kind, file.count))
            .collect()
    }

    fn lines(section: &Section, at: usize) -> Vec<(Side, usize, &str)> {
        match section.files[at].diff.as_ref().unwrap() {
            Diff::Lines(lines) => (0..lines.len())
                .filter_map(|at| lines.get(at))
                .map(|line| (line.side, line.number, line.text))
                .collect(),
            Diff::Said(said) => panic!("{said}"),
        }
    }

    #[test]
    fn a_repository_without_commits_has_only_new_files() {
        let repository = Repository::new("first");
        assert_eq!(repository.read(&[]), []);
        repository.write("in/a b", "one\n\ttwo");
        repository.write("staged", "");
        repository.git(&["add", "staged"]);
        let sections = repository.read(&[(Group::Uncommitted, "in/a b")]);
        assert_eq!(sections.len(), 1);
        assert_eq!(
            names(&sections[0]),
            [
                ("in/a b", &Kind::New, Some([2, 0])),
                ("staged", &Kind::New, Some([0, 0]))
            ]
        );
        assert_eq!(
            lines(&sections[0], 0),
            [(Side::Added, 1, "one"), (Side::Added, 2, "\ttwo")]
        );
        assert_eq!(sections[0].files[1].diff, None);
    }

    #[test]
    fn work_is_in_two_groups() {
        let repository = Repository::new("groups");
        let numbers: String = (1..=20).map(|number| format!("{number}\n")).collect();
        repository.write("numbers", &numbers);
        repository.write("old", "the same\nin both\n");
        repository.write("gone", "x\n");
        repository.write("image", b"\0\x01");
        repository.commit();
        repository.git(&["checkout", "-qb", "work"]);
        repository.write("numbers", numbers.replace("10\n", "ten\n"));
        repository.commit();
        repository.git(&["mv", "old", "ünew"]);
        repository.write("image", b"\0\x02");
        fs::remove_file(repository.0.join("gone")).unwrap();

        let open = [
            (Group::Committed, "numbers"),
            (Group::Uncommitted, "image"),
            (Group::Uncommitted, "ünew"),
        ];
        let sections = repository.read(&open);
        let renamed = Kind::Renamed { from: "old".into() };
        let [uncommitted, committed] = &sections[..] else {
            panic!("{sections:?}");
        };
        assert_eq!(
            names(uncommitted),
            [
                ("gone", &Kind::Deleted, Some([0, 1])),
                ("image", &Kind::Changed, None),
                ("ünew", &renamed, Some([0, 0])),
            ]
        );
        assert_eq!(uncommitted.files[1].diff, Some(Diff::Said(NO_TEXT)));
        assert!(matches!(uncommitted.files[2].diff, Some(Diff::Said(_))));
        assert_eq!(committed.name, "Committed since main");
        assert_eq!(
            names(committed),
            [("numbers", &Kind::Changed, Some([1, 1]))]
        );
        let lines = lines(committed, 0);
        assert_eq!(lines[1], (Side::Same, 7, "7"));
        assert_eq!(lines[4], (Side::Removed, 10, "10"));
        assert_eq!(lines[5], (Side::Added, 10, "ten"));
        assert_eq!(lines[8], (Side::Same, 13, "13"));
        assert_eq!(lines.len(), 9);
    }

    #[test]
    fn a_conflict_is_there_once() {
        let repository = Repository::new("conflict");
        repository.write("a", "one\n");
        repository.write("b", "one\n");
        repository.commit();
        repository.git(&["checkout", "-qb", "work"]);
        repository.write("a", "two\n");
        repository.git(&["rm", "-q", "b"]);
        repository.commit();
        repository.git(&["checkout", "-q", "main"]);
        repository.write("a", "three\n");
        repository.write("b", "three\n");
        repository.commit();
        assert!(!repository.git(&["merge", "work"]));
        let sections = repository.read(&[(Group::Uncommitted, "a")]);
        assert_eq!(
            names(&sections[0]),
            [
                ("a", &Kind::Conflict, Some([4, 0])),
                ("b", &Kind::Conflict, Some([0, 0]))
            ]
        );
        assert_eq!(lines(&sections[0], 0).len(), 5);
    }

    #[test]
    fn what_is_too_large_or_no_file_says_so() {
        let repository = Repository::new("large");
        repository.write("long", "x".repeat(LONGEST + 5));
        repository.write("many", "x\n".repeat(MOST_LINES + 1));
        std::os::unix::fs::symlink("/", repository.0.join("link")).unwrap();
        let open = ["link", "long", "many"].map(|path| (Group::Uncommitted, path));
        let sections = repository.read(&open);
        let files = &sections[0].files;
        assert!(matches!(files[0].diff, Some(Diff::Said(_))));
        assert_eq!(files[2].diff, Some(Diff::Said(TOO_LARGE)));
        assert_eq!(files[2].count, None);
        let (_, _, text) = lines(&sections[0], 1)[0];
        assert_eq!(text.chars().count(), LONGEST + 1);
    }

    /// What the user is not told, and an agent would trip over.
    #[test]
    fn reading_changes_nothing_and_runs_nothing_of_the_repository() {
        let repository = Repository::new("safe");
        repository.write("a", "one\n");
        repository.write("b", b"\0\x01");
        repository.write("c", "one\n");
        repository.write(".gitattributes", "c filter=x=y\n");
        repository.commit();
        let ran = repository.0.join(".git/ran");
        let program = format!("touch {}; cat", ran.display());
        repository.git(&["config", "filter.x=y.clean", &program]);
        repository.write(
            ".git/hooks/post-index-change",
            format!("#!/bin/sh\n{program}\n"),
        );
        let hook = repository.0.join(".git/hooks/post-index-change");
        fs::set_permissions(hook, PermissionsExt::from_mode(0o755)).unwrap();
        repository.write("c", "two\n");
        // The same as before, with another time.
        for file in ["a", "b"] {
            let file = fs::File::options()
                .append(true)
                .open(repository.0.join(file));
            file.unwrap().set_modified(UNIX_EPOCH).unwrap();
        }
        let index = || fs::read(repository.0.join(".git/index")).unwrap();
        let before = index();
        let sections = repository.read(&[(Group::Uncommitted, "c")]);
        assert_eq!(names(&sections[0]), [("c", &Kind::Changed, Some([1, 1]))]);
        assert!(index() == before, "the index was written");
        assert!(!ran.exists(), "a program of the repository ran");
    }

    #[test]
    fn a_file_that_became_a_folder_has_only_its_own_lines() {
        let repository = Repository::new("folder");
        repository.write("a", "one\n\ntwo\n");
        repository.commit();
        fs::remove_file(repository.0.join("a")).unwrap();
        repository.write("a/b", "other\n");
        repository.git(&["add", "-A"]);
        repository.git(&["config", "diff.suppressBlankEmpty", "true"]);
        let sections = repository.read(&[(Group::Uncommitted, "a")]);
        let removed = [(1, "one"), (2, ""), (3, "two")];
        let removed = removed.map(|(number, text)| (Side::Removed, number, text));
        assert_eq!(lines(&sections[0], 0), removed);
    }

    #[test]
    fn an_empty_line_does_not_end_the_others() {
        let repository = Repository::new("blank");
        repository.write("a", "one\n\ntwo\n");
        repository.commit();
        repository.git(&["config", "diff.suppressBlankEmpty", "true"]);
        repository.write("a", "one\n\nthree\n");
        let sections = repository.read(&[(Group::Uncommitted, "a")]);
        assert_eq!(lines(&sections[0], 0).len(), 4);
    }

    #[test]
    fn commits_that_cannot_be_read_leave_the_rest() {
        let repository = Repository::new("partial");
        repository.write("a", "one\n");
        repository.commit();
        repository.git(&["checkout", "-qb", "work"]);
        repository.write("a", "two\n");
        repository.commit();
        // The first version of the file is gone, as in a clone without old files.
        let object = repository
            .0
            .join(".git/objects/56/26abf0f72e58d7a153368ba57db4c673c0e171");
        fs::remove_file(object).unwrap();
        repository.write("a", "three\n");
        let sections = repository.read(&[]);
        assert_eq!(names(&sections[0]).len(), 1);
        assert!(sections[1].problem.is_some());
    }

    #[test]
    fn a_large_file_that_counts_as_text_says_so() {
        let repository = Repository::new("attribute");
        let text = "x".repeat(99) + "\n";
        let text = text.repeat(LARGEST as usize * 4 / 100);
        repository.write(".gitattributes", "a diff\n");
        repository.write("a", &text);
        repository.commit();
        repository.write("a", text + "y\n");
        let sections = repository.read(&[(Group::Uncommitted, "a")]);
        assert_eq!(sections[0].files[0].count, Some([1, 0]));
        assert_eq!(sections[0].files[0].diff, Some(Diff::Said(TOO_LARGE)));
    }

    #[test]
    fn a_folder_that_is_no_repository_is_a_problem() {
        let question = Question {
            root: "/".into(),
            open: Vec::new(),
        };
        assert!(matches!(read(question).sections, Err(Problem::Said(_))));
    }
}
