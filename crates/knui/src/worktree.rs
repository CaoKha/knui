//! The worktrees of a repository: folders that each have another branch of it. The user's own `git` makes
//! them, with the user's settings and hooks, as it would in a terminal.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::{env, thread};

use knui_core::repository;
use rune::Waker;

use crate::git::{self, Problem};
use crate::removal::{Removal, Removed};

/// How many seconds git may take, as it can fetch large files.
const PATIENCE: &str = "600";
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
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Ticket(pub(crate) u32);

pub(crate) enum Question {
    /// `branch` as the user typed it. A new one starts from what `beside` has.
    New {
        beside: PathBuf,
        branch: String,
    },
    /// Which others there are.
    Others {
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
    Others(Result<Vec<Worktree>, Problem>),
    Loss(Result<Removal, Problem>),
    Removed(Removed),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Worktree {
    pub(crate) folder: String,
    /// None if a commit is checked out without one.
    pub(crate) branch: Option<String>,
    /// Why the user told git to keep it.
    pub(crate) locked: Option<String>,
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
        let (to, wake) = (self.to.clone(), self.wake.clone());
        thread::spawn(move || {
            let found = question.answer();
            if to.send(Answer { ticket, found }).is_ok() {
                wake();
            }
        });
        ticket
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
            Self::New { beside, branch } => {
                let home = env::home_dir().unwrap_or_default();
                Found::New(add(&beside, &branch, &home.join(FOLDER)))
            }
            Self::Others { beside } => Found::Others(others(&beside)),
            Self::Loss { folder, shells } => Found::Loss(Removal::look(&folder, &shells)),
            Self::Remove(removal) => Found::Removed(removal.remove()),
        }
    }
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

/// All worktrees of the repository but the one that `beside` is in.
fn others(beside: &Path) -> Result<Vec<Worktree>, Problem> {
    let real = |folder: &Path| folder.canonicalize().ok();
    let here = repository(beside).and_then(|(root, _)| real(root));
    let mut all = list(beside)?;
    // git also names folders that are gone, and its own ones.
    all.retain(|worktree| {
        let folder = Path::new(&worktree.folder);
        folder.join(".git").exists() && real(folder) != here
    });
    Ok(all)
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
        let (mut branch, mut locked) = (None, None);
        for line in lines {
            if let Some(name) = line.strip_prefix("branch refs/heads/") {
                branch = Some(name.to_owned());
            } else if let Some(why) = line.strip_prefix("locked") {
                locked = Some(why.trim_start().to_owned());
            }
        }
        Some(Worktree {
            folder,
            branch,
            locked,
        })
    });
    entries.collect()
}

/// The name of a repository, by the folder that all its worktrees share.
fn project(common: &Path) -> &Path {
    let hidden = common
        .file_name()
        .is_some_and(|name| name == ".git" || name == ".bare");
    let named = common.parent().filter(|_| hidden).unwrap_or(common);
    named.file_name().map_or(named, Path::new)
}

pub(crate) fn run(folder: &Path, args: &[&str]) -> Result<String, Problem> {
    run_for(PATIENCE, folder, args)
}

pub(crate) fn run_for(patience: &str, folder: &Path, args: &[&str]) -> Result<String, Problem> {
    let mut git = git::command(patience);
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
    fn the_others_are_those_that_are_there() {
        let place = Place::new("others");
        let main = place.main().to_str().unwrap().to_owned();
        let [a, b, gone] = ["a", "b", "gone"].map(|branch| place.add(branch).unwrap());
        run(Path::new(&b), &["checkout", "-q", "--detach"]).unwrap();
        fs::remove_dir_all(&gone).unwrap();
        let worktree = |folder: String, branch: Option<&str>| Worktree {
            folder,
            branch: branch.map(str::to_owned),
            locked: None,
        };
        let from_main = others(&place.main().join("src")).unwrap();
        let from_a = others(Path::new(&a)).unwrap();
        assert_eq!(from_main, [worktree(a, Some("a")), worktree(b, None)]);
        assert_eq!(from_a[0], worktree(main, Some("main")));
    }

    #[test]
    fn what_git_keeps_for_itself_is_no_worktree() {
        let place = Place::new("inner");
        let at = |name: &str| place.0.join(name).to_str().unwrap().to_owned();
        let folders = |beside: &str| {
            let others = others(Path::new(&at(beside))).unwrap();
            others.into_iter().map(|one| one.folder).collect::<Vec<_>>()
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
        assert_eq!(folders("around"), [at("around/a")]);
        std::os::unix::fs::symlink(at("around"), at("link")).unwrap();
        assert_eq!(folders("link/a"), [""; 0]);
    }

    #[test]
    fn a_repository_has_the_name_of_its_folder() {
        let name = |common: &str| project(Path::new(common)).to_str().unwrap().to_owned();
        assert_eq!(name("/work/app/.git"), "app");
        assert_eq!(name("/work/app/.bare"), "app");
        assert_eq!(name("/work/app.git"), "app.git");
    }
}
