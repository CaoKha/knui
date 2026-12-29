//! The worktrees of a repository: folders that each have another branch of it. The user's own `git` makes
//! them, with the user's settings and hooks, as it would in a terminal.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{env, thread};

use rune::Waker;

use crate::git::{self, Problem};
use crate::removal::{Removal, Removed};

/// How many seconds git may take, as it can fetch large files.
pub(crate) const PATIENCE: &str = "600";
/// Where new ones go, in the home folder.
const FOLDER: &str = ".knui/worktrees";

/// Has git work on a thread, so the window never waits for it.
pub(crate) struct Worktrees {
    to: SyncSender<Answer>,
    answers: Receiver<Answer>,
    wake: Waker,
    last: Ticket,
}

/// Which question an answer is for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Ticket(u32);

pub(crate) enum Question {
    /// `branch` as the user typed it. A new one starts from what `beside` has.
    New {
        beside: PathBuf,
        branch: String,
    },
    /// Which ones there are.
    All {
        beside: PathBuf,
    },
    /// What would be lost with the one that has this folder. The space with these `shells` closes first.
    Loss {
        folder: PathBuf,
        shells: Vec<u32>,
    },
    Remove(Removal),
}

pub(crate) struct Answer {
    pub(crate) ticket: Ticket,
    pub(crate) found: Found,
}

pub(crate) enum Found {
    New(Result<New, Problem>),
    All(Result<Vec<Listed>, Problem>),
    Loss(Result<Removal, Problem>),
    Removed(Removed),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Worktree {
    pub(crate) folder: String,
    /// None if a commit is checked out without one.
    pub(crate) branch: Option<String>,
    /// Why the user told git to keep it.
    pub(crate) locked: Option<String>,
    /// The commit that is checked out.
    pub(crate) commit: Option<String>,
}

/// A worktree in the list of those that can be opened.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Listed {
    pub(crate) worktree: Worktree,
    /// Whether the others were made beside it.
    pub(crate) is_main: bool,
    /// When its last commit was made.
    pub(crate) committed: Option<SystemTime>,
}

/// A worktree that git made.
#[derive(Debug)]
pub(crate) struct New {
    pub(crate) folder: String,
    /// What went wrong after that, such as in a hook of the user.
    pub(crate) but: Option<Problem>,
}

/// What a new worktree has.
#[derive(Debug, PartialEq, Eq)]
enum Start<'a> {
    /// A branch that is there.
    Branch(&'a str),
    /// A new branch that follows one of a remote.
    Follows { branch: &'a str, remote: String },
    /// A new branch.
    New(&'a str),
}

impl Worktrees {
    pub(crate) fn new(wake: Waker) -> Self {
        let (to, answers) = mpsc::sync_channel(1);
        Self {
            to,
            answers,
            wake,
            last: Ticket::default(),
        }
    }

    pub(crate) fn ask(&mut self, question: Question) -> Ticket {
        let ticket = self.ticket();
        self.ask_as(ticket, question);
        ticket
    }

    /// Asks with a ticket from before.
    pub(crate) fn ask_as(&self, ticket: Ticket, question: Question) {
        let (to, wake) = (self.to.clone(), self.wake.clone());
        thread::spawn(move || {
            let found = question.answer();
            if to.send(Answer { ticket, found }).is_ok() {
                wake();
            }
        });
    }

    /// One that no other question has.
    pub(crate) fn ticket(&mut self) -> Ticket {
        self.last.0 += 1;
        self.last
    }

    pub(crate) fn answer(&self) -> Option<Answer> {
        self.answers.try_recv().ok()
    }
}

impl Question {
    fn answer(self) -> Found {
        match self {
            Self::New { beside, branch } => Found::New(add(&beside, &branch, &folder())),
            Self::All { beside } => Found::All(all(&beside)),
            Self::Loss { folder, shells } => Found::Loss(Removal::look(&folder, &shells)),
            Self::Remove(removal) => Found::Removed(removal.remove()),
        }
    }
}

/// In which each repository has a folder with its worktrees.
pub(crate) fn folder() -> PathBuf {
    env::home_dir().unwrap_or_default().join(FOLDER)
}

/// Makes a worktree in a folder of the repository's name.
fn add(beside: &Path, typed: &str, folder: &Path) -> Result<New, Problem> {
    let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    let common = run(beside, &args)?;
    let refs = run(beside, &["for-each-ref", "--format=%(refname)"])?;
    let start = Start::of(typed, &refs)?;
    let (Start::Branch(branch) | Start::Follows { branch, .. } | Start::New(branch)) = start;
    let folder = folder.join(project(Path::new(common.trim())));
    let folder = folder.join(branch.replace('/', "-"));
    let folder = folder.into_os_string().into_string();
    let folder = folder.map_err(|_| Problem::Said("The home folder's name is not text.".into()))?;
    let args = match &start {
        Start::Branch(_) => vec![&*folder, branch],
        Start::Follows { remote, .. } => vec!["--track", "-b", branch, &folder, remote],
        Start::New(_) => vec!["-b", branch, &folder, "HEAD"],
    };
    let was_there = Path::new(&folder).exists();
    let made = run(
        beside,
        &[&["worktree", "add", "--quiet"], &args[..]].concat(),
    );
    match made {
        Ok(_) => Ok(New { folder, but: None }),
        // git fails too when only a hook does.
        Err(problem) if !was_there && Path::new(&folder).join(".git").exists() => Ok(New {
            folder,
            but: Some(problem),
        }),
        Err(problem) => Err(problem),
    }
}

impl<'a> Start<'a> {
    /// Finds what the user means among all refs of the repository.
    fn of(typed: &'a str, refs: &'a str) -> Result<Self, Problem> {
        if typed.starts_with('-') {
            // git would take it for an option.
            return Err(Problem::Said(format!(
                "'{typed}' is not a valid branch name"
            )));
        }
        let is_there = |branch: &str| {
            let mut branches = refs
                .lines()
                .filter_map(|name| name.strip_prefix("refs/heads/"));
            branches.any(|name| name == branch)
        };
        if is_there(typed) {
            return Ok(Self::Branch(typed));
        }
        let remotes = refs.lines().filter_map(|name| {
            let name = name.strip_prefix("refs/remotes/")?;
            let (remote, branch) = name.split_once('/')?;
            (branch != "HEAD").then_some((name, remote, branch))
        });
        if let Some((name, _, branch)) = remotes.clone().find(|(name, ..)| *name == typed) {
            return Ok(match is_there(branch) {
                true => Self::Branch(branch),
                false => Self::follows(branch, name),
            });
        }
        let same: Vec<_> = remotes.filter(|(.., branch)| *branch == typed).collect();
        let origin = same.iter().find(|(_, remote, _)| *remote == "origin");
        match (origin, &same[..]) {
            (None, []) => Ok(Self::New(typed)),
            (Some((name, ..)), _) | (None, [(name, ..)]) => Ok(Self::follows(typed, name)),
            (None, several) => {
                let names: Vec<_> = several.iter().map(|(name, ..)| *name).collect();
                let names = names.join(" or ");
                Err(Problem::Said(format!(
                    "Several remotes have it. Type {names}."
                )))
            }
        }
    }

    fn follows(branch: &'a str, remote: &str) -> Self {
        Self::Follows {
            branch,
            remote: remote.to_owned(),
        }
    }
}

/// All worktrees of the repository: the main one, then those with the latest commits.
fn all(beside: &Path) -> Result<Vec<Listed>, Problem> {
    let mut all = list(beside)?;
    let main = all.first().map(|main| main.folder.clone());
    // git also names folders that are gone, and its own ones.
    all.retain(|worktree| Path::new(&worktree.folder).join(".git").exists());
    let commits = all.iter().filter_map(|worktree| worktree.commit.as_deref());
    let times = commit_times(beside, commits);
    let all = all.into_iter().map(|worktree| Listed {
        is_main: Some(&worktree.folder) == main.as_ref(),
        committed: worktree
            .commit
            .as_ref()
            .and_then(|commit| times.get(commit).copied()),
        worktree,
    });
    let mut all: Vec<_> = all.collect();
    all.sort_by_key(|listed| (!listed.is_main, Reverse(listed.committed)));
    Ok(all)
}

/// When each of these commits was made. Those that git can't tell are missing.
fn commit_times<'a>(
    beside: &Path,
    commits: impl Iterator<Item = &'a str>,
) -> HashMap<String, SystemTime> {
    // Before its first commit, a worktree has only zeros.
    let commits = commits.filter(|commit| commit.contains(|digit| digit != '0'));
    // The repository can name the program that looks at a signature.
    let args = ["log", "--no-walk", "--no-show-signature", "--format=%H %ct"].into_iter();
    let args: Vec<_> = args.chain(commits).collect();
    let git = git::guarded(PATIENCE, beside);
    let said = git.and_then(|git| said(git, beside, &args));
    let said = said.unwrap_or_default();
    let times = said.lines().filter_map(|line| {
        let (commit, seconds) = line.split_once(' ')?;
        let since = Duration::from_secs(seconds.parse().ok()?);
        Some((commit.to_owned(), UNIX_EPOCH + since))
    });
    times.collect()
}

/// All that git knows of the repository.
pub(crate) fn list(folder: &Path) -> Result<Vec<Worktree>, Problem> {
    Ok(parse(&run(
        folder,
        &["worktree", "list", "--porcelain", "-z"],
    )?))
}

/// Reads `git worktree list --porcelain -z`.
fn parse(said: &str) -> Vec<Worktree> {
    let entries = said.split("\0\0").filter_map(|entry| {
        let mut lines = entry.split('\0');
        let folder = lines.next()?.strip_prefix("worktree ")?.to_owned();
        let (mut branch, mut locked, mut commit) = (None, None, None);
        for line in lines {
            if let Some(name) = line.strip_prefix("branch refs/heads/") {
                branch = Some(name.to_owned());
            } else if let Some(name) = line.strip_prefix("HEAD ") {
                commit = Some(name.to_owned());
            } else if let Some(why) = line.strip_prefix("locked") {
                locked = Some(why.trim_start().to_owned());
            }
        }
        Some(Worktree {
            folder,
            branch,
            locked,
            commit,
        })
    });
    entries.collect()
}

/// The name of a repository, by the folder that all its worktrees share.
pub(crate) fn project(common: &Path) -> &Path {
    let hidden = common
        .file_name()
        .is_some_and(|name| name == ".git" || name == ".bare");
    let named = common.parent().filter(|_| hidden).unwrap_or(common);
    named.file_name().map_or(named, Path::new)
}

pub(crate) fn run(folder: &Path, args: &[&str]) -> Result<String, Problem> {
    said(git::command(PATIENCE), folder, args)
}

/// What this git says in a folder.
pub(crate) fn said(mut git: Command, folder: &Path, args: &[&str]) -> Result<String, Problem> {
    git.args(args)
        .current_dir(folder)
        .env("GIT_TERMINAL_PROMPT", "0");
    match git::output(git) {
        Ok((said, _)) => Ok(String::from_utf8_lossy(&said).into_owned()),
        Err(Problem::Said(said)) => Err(Problem::Said(without_hints(&said))),
        Err(problem) => Err(problem),
    }
}

/// What git says, without the advice for a terminal.
fn without_hints(said: &str) -> String {
    let lines = said.lines().filter(|line| !line.starts_with("hint:"));
    let lines = lines.map(|line| line.strip_prefix("fatal: ").unwrap_or(line));
    lines.collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;
    use std::{fs, process};

    use super::*;
    use crate::checkouts::Checkout;

    /// A folder with a repository in it, in which one commit is made.
    pub(crate) struct Place(PathBuf);

    impl Place {
        pub(crate) fn new(name: &str) -> Self {
            let place = env::temp_dir().join(format!("knui-worktree-{name}-{}", process::id()));
            fs::create_dir_all(place.join("app/src")).unwrap();
            let place = Self(place.canonicalize().unwrap());
            place.git(&["init", "-q", "-b", "main"]);
            for (name, value) in [
                ("user.name", "a"),
                ("user.email", "a@example.com"),
                ("commit.gpgsign", "false"),
            ] {
                place.git(&["config", name, value]);
            }
            place.git(&["commit", "-q", "--allow-empty", "-m", "first"]);
            place
        }

        pub(crate) fn main(&self) -> PathBuf {
            self.0.join("app")
        }

        pub(crate) fn git(&self, args: &[&str]) -> String {
            run(&self.main(), args).unwrap()
        }

        /// A program that a repository can name, and the file that is there once it ran.
        pub(crate) fn program(&self) -> (String, PathBuf) {
            let (program, ran) = (self.0.join("program"), self.0.join("ran"));
            fs::write(
                &program,
                format!("#!/bin/sh\ntouch '{}'\ntimeout 5 cat\n", ran.display()),
            )
            .unwrap();
            fs::set_permissions(&program, Permissions::from_mode(0o755)).unwrap();
            (program.to_str().unwrap().to_owned(), ran)
        }

        pub(crate) fn add(&self, branch: &str) -> Result<String, String> {
            let added = add(&self.main().join("src"), branch, &self.0.join("trees"));
            let added = added.map_err(|problem| problem.to_string())?;
            assert_eq!(added.but, None);
            Ok(added.folder)
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn a_worktree_has_a_new_branch_or_one_that_is_there() {
        let place = Place::new("add");
        let trees = place.0.join("trees/app");
        let on =
            |folder: &str| Checkout::of(Path::new(folder)).and_then(|checkout| checkout.branch);
        let new = place.add("fix/a").unwrap();
        assert_eq!(Path::new(&new), trees.join("fix-a"));
        assert_eq!(on(&new).as_deref(), Some("fix/a"));
        place.git(&["branch", "old"]);
        let old = place.add("old").unwrap();
        assert_eq!(on(&old).as_deref(), Some("old"));

        // One that only a remote has.
        place.git(&["update-ref", "refs/remotes/origin/far/b", "HEAD"]);
        let url = place.main().to_str().unwrap().to_owned();
        place.git(&["remote", "add", "origin", &url]);
        let far = place.add("far/b").unwrap();
        assert_eq!(on(&far).as_deref(), Some("far/b"));
        let follows = ["rev-parse", "--abbrev-ref", "far/b@{upstream}"];
        assert_eq!(place.git(&follows).trim(), "origin/far/b");

        let used = place.add("old").unwrap_err();
        assert!(used.contains("already"), "{used}");
        let wrong = place.add("a b").unwrap_err();
        assert_eq!(wrong, "'a b' is not a valid branch name");
        assert!(!trees.join("a b").exists());
    }

    #[test]
    fn a_worktree_opens_also_when_a_hook_fails_or_leaves_a_program() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Instant;
        let place = Place::new("hook");
        let hook = place.main().join(".git/hooks/post-checkout");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(
            &hook,
            "#!/bin/sh\nsleep 20 &\necho no install >&2\nexit 127\n",
        )
        .unwrap();
        fs::set_permissions(&hook, PermissionsExt::from_mode(0o755)).unwrap();
        let began = Instant::now();
        let made = add(&place.main(), "a", &place.0.join("trees")).unwrap();
        assert!(
            began.elapsed().as_secs() < 10,
            "it doesn't wait for the program"
        );
        assert!(Path::new(&made.folder).join(".git").exists());
        assert_eq!(made.but, Some(Problem::Said("no install".to_owned())));
    }

    #[test]
    fn a_typed_branch_can_be_one_of_a_remote() {
        let refs = "refs/heads/main\nrefs/remotes/origin/HEAD\nrefs/remotes/origin/main\n\
            refs/remotes/origin/fix/a\nrefs/remotes/fork/fix/a\nrefs/remotes/fork/b\n\
            refs/remotes/fork/c\nrefs/remotes/other/c\nrefs/tags/v1";
        let start = |typed| Start::of(typed, refs).unwrap();
        assert_eq!(start("main"), Start::Branch("main"));
        assert_eq!(start("origin/main"), Start::Branch("main"));
        assert_eq!(start("fix/a"), Start::follows("fix/a", "origin/fix/a"));
        assert_eq!(start("fork/fix/a"), Start::follows("fix/a", "fork/fix/a"));
        assert_eq!(start("b"), Start::follows("b", "fork/b"));
        assert_eq!(start("other/c"), Start::follows("c", "other/c"));
        for new in ["fix", "v1", "HEAD", "origin/new"] {
            assert_eq!(start(new), Start::New(new));
        }
        let several = Start::of("c", refs).unwrap_err().to_string();
        assert_eq!(several, "Several remotes have it. Type fork/c or other/c.");
        assert!(Start::of("-f", refs).is_err());
    }

    #[test]
    fn all_worktrees_that_are_there_are_listed_the_last_used_first() {
        let place = Place::new("all");
        let main = place.main().to_str().unwrap().to_owned();
        let [a, b, gone] = ["a", "b", "gone"].map(|branch| place.add(branch).unwrap());
        let later = ["-c", "user.name=a", "-c", "user.email=a", "commit", "-q"];
        let later = [&later[..], &["--allow-empty", "--no-gpg-sign", "-m", "b"]].concat();
        std::thread::sleep(Duration::from_millis(1100));
        run(Path::new(&b), &later).unwrap();
        run(Path::new(&b), &["checkout", "-q", "--detach"]).unwrap();
        fs::remove_dir_all(&gone).unwrap();
        let all = all(Path::new(&a)).unwrap();
        let seen = all.iter().map(|listed| {
            let Worktree { folder, branch, .. } = &listed.worktree;
            (&**folder, branch.as_deref(), listed.is_main)
        });
        let seen: Vec<_> = seen.collect();
        let expected = [
            (&*main, Some("main"), true),
            (&*b, None, false),
            (&*a, Some("a"), false),
        ];
        assert_eq!(seen, expected);
        assert!(all.iter().all(|listed| listed.committed.is_some()));
    }

    #[test]
    fn a_list_runs_no_program_of_the_repository() {
        let place = Place::new("signed");
        let (program, ran) = place.program();
        let commit = "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\n\
            author a <a@example.com> 1700000000 +0000\n\
            committer a <a@example.com> 1700000000 +0000\n\
            gpgsig -----BEGIN PGP SIGNATURE-----\n \n iQ==\n -----END PGP SIGNATURE-----\n\nsigned\n";
        fs::write(place.0.join("commit"), commit).unwrap();
        let signed = place.git(&["hash-object", "-t", "commit", "-w", "../commit"]);
        place.git(&["update-ref", "refs/heads/main", signed.trim()]);
        place.git(&["config", "gpg.program", &program]);
        place.git(&["config", "log.showSignature", "true"]);
        place.git(&["log", "-1"]);
        assert!(ran.exists(), "git itself runs it");
        fs::remove_file(&ran).unwrap();
        let all = all(&place.main()).unwrap();
        assert!(all[0].committed.is_some());
        assert!(!ran.exists());

        // A partial clone, which lacks the commit of a worktree.
        for (name, value) in [
            ("core.repositoryFormatVersion", "1"),
            ("extensions.partialClone", "origin"),
            ("remote.origin.url", "/nowhere"),
            ("remote.origin.promisor", "true"),
            ("remote.origin.uploadpack", &*program),
        ] {
            place.git(&["config", name, value]);
        }
        let main = place.main().join(".git/refs/heads/main");
        fs::write(main, format!("{}\n", "1".repeat(40))).unwrap();
        assert!(super::all(&place.main()).unwrap()[0].committed.is_none());
        assert!(!ran.exists());
    }

    #[test]
    fn what_git_keeps_for_itself_is_no_worktree() {
        let place = Place::new("inner");
        let at = |name: &str| place.0.join(name).to_str().unwrap().to_owned();
        let folders = |beside: &str| {
            let all = all(Path::new(&at(beside))).unwrap();
            assert!(all.iter().all(|listed| !listed.is_main));
            let folders = all.into_iter().map(|listed| listed.worktree.folder);
            folders.collect::<Vec<_>>()
        };
        // The files of git are elsewhere, as those of a submodule are.
        place.git(&["init", "-q", "--separate-git-dir", &at("git"), &at("apart")]);
        assert_eq!(folders("apart"), [""; 0]);
        // A folder of worktrees around the files of git.
        place.git(&["clone", "-q", "--bare", ".", &at("around/.bare")]);
        fs::write(at("around/.git"), "gitdir: ./.bare").unwrap();
        let bare = at("around/.bare");
        for name in ["a", "locked"] {
            place.git(&[
                "-C",
                &bare,
                "worktree",
                "add",
                "-q",
                &at(&format!("around/{name}")),
            ]);
        }
        assert_eq!(folders("around"), [at("around/a"), at("around/locked")]);
        // Such as on a disk that is not there.
        place.git(&["-C", &bare, "worktree", "lock", &at("around/locked")]);
        fs::remove_dir_all(at("around/locked")).unwrap();
        assert_eq!(folders("around/a"), [at("around/a")]);
    }

    #[test]
    fn a_repository_has_the_name_of_its_folder() {
        let name = |common: &str| project(Path::new(common)).to_str().unwrap().to_owned();
        assert_eq!(name("/work/app/.git"), "app");
        assert_eq!(name("/work/app/.bare"), "app");
        assert_eq!(name("/work/app.git"), "app.git");
    }
}
