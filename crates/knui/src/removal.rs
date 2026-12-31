//! Removing a worktree. git deletes files that it ignores without a word, so the user hears first what is in
//! the folder and nowhere else, and nothing goes that the user has not heard of.

use std::collections::HashSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process;

use crate::git::{self, Problem};
use crate::worktree::{PATIENCE, list, said};

/// If git is stopped halfway, it no longer knows a folder that still has files.
const FOREVER: &str = "0";
/// What git put aside, and has nowhere else, while it does one of these.
const UNFINISHED: [&str; 3] = ["rebase-merge", "rebase-apply", "MERGE_AUTOSTASH"];

/// How git marks one in the list of its files.
const SUBMODULE: &str = " 160000 ";
/// Else git runs what a submodule names, when it looks for changes there.
const UNCHANGED: &str = "--ignore-submodules=dirty";
const LIST: [&str; 4] = ["ls-files", "-v", "--stage", "-z"];

/// A worktree that can be removed.
#[derive(Debug)]
pub(crate) struct Removal {
    /// Its folder, without links in the path.
    pub(crate) root: PathBuf,
    pub(crate) branch: Option<String>,
    pub(crate) loss: Loss,
    /// The `.git` that all worktrees of the repository share.
    common: PathBuf,
}

/// What is in a worktree and nowhere else.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Loss {
    /// Other repositories in it, with all that only they have.
    repositories: Vec<String>,
    /// Files that are not as in the last commit.
    files: Vec<String>,
    ignored: Vec<String>,
    /// Commits that no branch has.
    commits: Vec<String>,
}

/// What came of removing one.
#[derive(Debug)]
pub(crate) enum Removed {
    All,
    /// Nothing, as more would be lost than the user agreed to.
    LosesMore(Removal),
    /// Nothing.
    Kept {
        root: PathBuf,
        why: Problem,
    },
    /// Git no longer knows it, but could not delete all files.
    Part {
        root: PathBuf,
        why: Problem,
    },
}

impl Removal {
    /// Finds what would be lost with a worktree, or why it can't be removed. The programs that end with the
    /// `shells` are not in the way.
    pub(crate) fn look(folder: &Path, shells: &[u32]) -> Result<Self, Problem> {
        let no = |why: &str| Err(Problem::Said(why.to_owned()));
        let args = [
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-dir",
            "--git-common-dir",
        ];
        let said = names(folder, &args)?;
        let paths: Vec<_> = said.lines().map(PathBuf::from).collect();
        let Ok([root, git, common]) = <[_; 3]>::try_from(paths) else {
            return no("Git doesn't say where this worktree is.");
        };
        let mut known = list(&common)?.into_iter();
        let known = known.find(|known| Path::new(&known.folder) == root);
        let Some(known) = known.filter(|_| git != common) else {
            return no("This is not a worktree that git can remove.");
        };
        if let Some(why) = known.locked {
            return no(format!("This worktree is locked. {why}").trim_end());
        }
        if UNFINISHED.iter().any(|name| git.join(name).exists()) {
            return no("A rebase or a merge is not finished in this worktree.");
        }
        if let Some(program) = program_in(&root, shells) {
            return no(&format!("{program} still works in this folder."));
        }
        let mounts = fs::read("/proc/self/mountinfo");
        let mounts = mounts.map_err(|error| Problem::Said(error.to_string()))?;
        if let Some(mount) = mount_in(&root, &String::from_utf8_lossy(&mounts)) {
            let mount = mount.display();
            return no(&format!("{mount} is mounted, and its files would go too."));
        }
        let head = ask(&root, &["rev-parse", "--quiet", "--verify", "HEAD"])?;
        let has_commit = !head.is_empty();
        let loss = Loss::of(&root, &git, has_commit)?;
        Ok(Self {
            root,
            // Before its first commit there is no branch that could stay.
            branch: known.branch.filter(|_| has_commit),
            loss,
            common,
        })
    }

    /// Removes it, if no more is lost than what the user agreed to.
    pub(crate) fn remove(self) -> Removed {
        let root = self.root;
        let loss = match Self::look(&root, &[]) {
            Ok(now) if now.loss.is_within(&self.loss) => now.loss,
            Ok(now) => return Removed::LosesMore(now),
            Err(why) => return Removed::Kept { root, why },
        };
        // With this setting off, git would delete new files without a word.
        let mut args = vec![
            "-c",
            "status.showUntrackedFiles=normal",
            "worktree",
            "remove",
        ];
        if !loss.files.is_empty() || !loss.repositories.is_empty() {
            args.push("--force");
        }
        let folder = root.to_string_lossy();
        args.push(&folder);
        // git looks at the files once more by itself.
        let git = git::guarded(FOREVER, &root);
        let Err(why) = git.and_then(|git| said(git, &self.common, &args)) else {
            return Removed::All;
        };
        drop(folder);
        // If git can't tell, the user still finds it in the folder.
        let is_known = list(&self.common).map_or(true, |all| {
            all.iter().any(|one| Path::new(&one.folder) == root)
        });
        match is_known {
            true => Removed::Kept { root, why },
            false => Removed::Part { root, why },
        }
    }
}

impl Loss {
    /// `git` is the folder that git has for the worktree alone.
    fn of(root: &Path, git: &Path, has_commit: bool) -> Result<Self, Problem> {
        let mut loss = Self {
            repositories: repositories(root)?,
            ..Self::default()
        };
        // Those of submodules stay there when their folder is emptied.
        for name in modules(git)? {
            if !loss.repositories.contains(&name) {
                loss.repositories.push(name);
            }
        }
        let args = [
            "status",
            "--porcelain",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--ignored=matching",
            UNCHANGED,
        ];
        for line in names(root, &args)?.split_terminator('\0') {
            match line.split_at_checked(3) {
                Some(("!! ", name)) => loss.ignored.push(name.to_owned()),
                Some((_, name)) => loss.files.push(name.to_owned()),
                None => {}
            }
        }
        for line in names(root, &LIST)?.split_terminator('\0') {
            let Some((about, name)) = line.split_once('\t') else {
                continue;
            };
            let file = root.join(name);
            let is_only_here = if about.contains(SUBMODULE) {
                // git doesn't look into it before it has a repository.
                match file.join(".git").exists() {
                    true => is_changed(&file)?,
                    false => has_files(&file),
                }
            } else {
                // The user can have told git to not look at some. These can have changed.
                about.starts_with(|mark: char| mark == 'S' || mark.is_lowercase())
                    && file.symlink_metadata().is_ok()
            };
            // It can also have another commit, which git said above.
            if is_only_here && !loss.files.iter().any(|known| known == name) {
                loss.files.push(name.to_owned());
            }
        }
        if has_commit {
            let args = [
                "rev-list",
                "--oneline",
                "HEAD",
                "--not",
                "--branches",
                "--remotes",
                "--tags",
            ];
            let commits = ask(root, &args)?;
            loss.commits = commits.lines().map(str::to_owned).collect();
        }
        // A folder that git ignores is often made again, a file such as `.env` is not.
        for names in [&mut loss.files, &mut loss.ignored] {
            names.sort_by_key(|name| name.ends_with('/'));
        }
        Ok(loss)
    }

    /// Each kind, with what it has.
    pub(crate) fn kinds(&self) -> [(&'static str, &[String]); 4] {
        [
            ("Repositories in it", &self.repositories),
            ("Not committed", &self.files),
            ("Ignored by git", &self.ignored),
            ("Commits on no branch", &self.commits),
        ]
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.kinds().iter().all(|(_, names)| names.is_empty())
    }

    fn is_within(&self, agreed: &Self) -> bool {
        let mut kinds = self.kinds().into_iter().zip(agreed.kinds());
        kinds.all(|((_, these), (_, agreed))| {
            let agreed: HashSet<_> = agreed.iter().collect();
            these.iter().all(|this| agreed.contains(this))
        })
    }
}

/// What git says, if all names in it are text. Else some would not be found, or look the same.
fn names(root: &Path, args: &[&str]) -> Result<String, Problem> {
    let said = ask(root, args)?;
    match said.contains(char::REPLACEMENT_CHARACTER) {
        true => Err(Problem::Said(
            "The name of a file in it is not text.".into(),
        )),
        false => Ok(said),
    }
}

fn ask(root: &Path, args: &[&str]) -> Result<String, Problem> {
    said(git::guarded(PATIENCE, root)?, root, args)
}

/// Whether a submodule has something that is not committed, also in those in it.
fn is_changed(module: &Path) -> Result<bool, Problem> {
    let status = [
        "status",
        "--porcelain",
        "--untracked-files=normal",
        UNCHANGED,
    ];
    if !ask(module, &status)?.is_empty() {
        return Ok(true);
    }
    for line in names(module, &LIST)?.split_terminator('\0') {
        if let Some((about, name)) = line.split_once('\t')
            && about.contains(SUBMODULE)
            && module.join(name).join(".git").exists()
            && is_changed(&module.join(name))?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The folders in this one that are repositories.
fn repositories(root: &Path) -> Result<Vec<String>, Problem> {
    let mut found = Vec::new();
    let mut waiting = vec![root.to_owned()];
    while let Some(folder) = waiting.pop() {
        if folder != root && folder.join(".git").symlink_metadata().is_ok() {
            found.push(inside(root, &folder));
        }
        let folders = folders(&folder)?.into_iter();
        waiting.extend(folders.filter(|folder| !folder.ends_with(".git")));
    }
    Ok(found)
}

/// The names of the submodules whose files git keeps with the worktree.
fn modules(git: &Path) -> Result<Vec<String>, Problem> {
    let root = git.join("modules");
    let mut found = Vec::new();
    let mut waiting = vec![root.clone()];
    while let Some(folder) = waiting.pop() {
        match folder.join("HEAD").exists() {
            true => found.push(inside(&root, &folder)),
            // A name can have slashes.
            false => waiting.extend(folders(&folder)?),
        }
    }
    Ok(found)
}

fn inside(root: &Path, folder: &Path) -> String {
    folder
        .strip_prefix(root)
        .unwrap_or(folder)
        .display()
        .to_string()
}

/// The folders right in this one. A program can delete some meanwhile.
fn folders(folder: &Path) -> Result<Vec<PathBuf>, Problem> {
    let is_gone = |error: &io::Error| error.kind() == ErrorKind::NotFound;
    let why = |error| Problem::Said(format!("Can't look into {}: {error}", folder.display()));
    let entries = match fs::read_dir(folder) {
        Err(error) if is_gone(&error) => return Ok(Vec::new()),
        entries => entries.map_err(why)?,
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(why)?;
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => found.push(entry.path()),
            Err(error) if !is_gone(&error) => return Err(why(error)),
            Ok(_) | Err(_) => {}
        }
    }
    Ok(found)
}

fn has_files(folder: &Path) -> bool {
    match fs::read_dir(folder) {
        Ok(mut files) => files.next().is_some(),
        Err(error) => error.kind() != ErrorKind::NotFound,
    }
}

/// What is mounted in a folder, by `/proc/self/mountinfo`. git would empty that too.
fn mount_in(root: &Path, mounts: &str) -> Option<PathBuf> {
    let points = mounts.lines().filter_map(|line| line.split(' ').nth(4));
    let mut points = points.map(|point| {
        // The kernel writes these so.
        let codes = [
            ("\\040", " "),
            ("\\011", "\t"),
            ("\\012", "\n"),
            ("\\134", "\\"),
        ];
        let read = codes.into_iter();
        PathBuf::from(read.fold(point.to_owned(), |point, (code, is)| {
            point.replace(code, is)
        }))
    });
    points.find(|point| point.starts_with(root))
}

/// A program that works in a folder. Those of Knui and those that end with the `shells` don't count.
fn program_in(root: &Path, shells: &[u32]) -> Option<String> {
    let of = |pid: u32, what: &str| Path::new("/proc").join(pid.to_string()).join(what);
    let group = |pid| fs::read_to_string(of(pid, "cgroup")).ok();
    let parent = |pid| {
        let stat = fs::read_to_string(of(pid, "stat")).ok()?;
        // The name before that can have anything in it.
        stat.rsplit_once(')')?
            .1
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()
    };
    let ends: Vec<_> = shells.iter().filter_map(|shell| group(*shell)).collect();
    let processes = fs::read_dir("/proc").ok()?.flatten();
    let mut pids = processes.filter_map(|entry| entry.file_name().to_str()?.parse().ok());
    pids.find_map(|pid: u32| {
        // This can't be read for those of others.
        let works = fs::read_link(of(pid, "cwd")).ok()?;
        let mut line = std::iter::successors(Some(pid), |pid| parent(*pid));
        if !works.starts_with(root)
            || line.any(|pid| pid == process::id())
            || group(pid).is_some_and(|group| ends.contains(&group))
        {
            return None;
        }
        let name = fs::read_to_string(of(pid, "comm")).ok()?;
        Some(format!("{} (process {pid})", name.trim_end()))
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs::Permissions;
    use std::io::Read;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};
    use std::time::SystemTime;

    use super::*;
    use crate::worktree::run;
    use crate::worktree::tests::Place;

    /// A repository with a worktree `a` that has a file `kept`.
    fn place(name: &str) -> (Place, PathBuf) {
        let place = Place::new(name);
        fs::write(place.main().join("kept"), "as it was").unwrap();
        fs::write(place.main().join(".gitignore"), ".env\nbuilt\n").unwrap();
        place.git(&["add", "."]);
        place.git(&["commit", "-q", "-m", "second"]);
        let root = place.add("a").unwrap().into();
        (place, root)
    }

    fn look(root: &Path) -> Removal {
        Removal::look(root, &[]).unwrap()
    }

    fn refusal(root: &Path) -> String {
        Removal::look(root, &[]).unwrap_err().to_string()
    }

    fn write(root: &Path, names: &[&str]) {
        for name in names {
            let file = root.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "only here").unwrap();
        }
    }

    #[test]
    fn a_worktree_goes_and_its_branch_stays() {
        let (place, root) = place("goes");
        fs::create_dir(root.join("src")).unwrap();
        let removal = look(&root.join("src"));
        assert_eq!(
            (&removal.root, removal.branch.as_deref()),
            (&root, Some("a"))
        );
        assert_eq!(removal.loss, Loss::default());
        assert!(matches!(removal.remove(), Removed::All));
        assert!(!root.exists());
        assert_eq!(place.git(&["branch", "--list", "a"]).trim(), "a");
        assert!(place.main().join("kept").exists());
    }

    #[test]
    fn all_that_is_nowhere_else_is_named() {
        let (_place, root) = place("named");
        let git = |args: &[&str]| run(&root, args).unwrap();
        // git doesn't look at these two.
        git(&["config", "status.showUntrackedFiles", "no"]);
        git(&["update-index", "--assume-unchanged", "kept"]);
        write(
            &root,
            &["kept", "new", "src/deep", ".env", "built/a", "built/b"],
        );
        git(&["init", "-q", "built/inner"]);
        git(&["checkout", "-q", "--detach"]);
        git(&["commit", "-q", "--allow-empty", "-m", "on no branch"]);
        write(&root, &["staged"]);
        git(&["add", "staged"]);
        let removal = look(&root);
        let mut loss = removal.loss;
        loss.files.sort();
        assert_eq!(loss.files, ["kept", "new", "src/deep", "staged"]);
        assert_eq!(loss.ignored, [".env", "built/"]);
        assert_eq!(loss.repositories, ["built/inner"]);
        let [commit] = &loss.commits[..] else {
            panic!("{:?}", loss.commits);
        };
        assert!(commit.ends_with(" on no branch"));
        assert_eq!(removal.branch, None);
        assert!(matches!(
            Removal {
                loss,
                ..look(&root)
            }
            .remove(),
            Removed::All
        ));
        assert!(!root.exists());
    }

    #[test]
    fn nothing_goes_that_the_user_has_not_heard_of() {
        for new in ["new", ".env", "built/a"] {
            let (_place, root) = place("more");
            write(&root, &["known"]);
            let removal = look(&root);
            write(&root, &[new]);
            let Removed::LosesMore(removal) = removal.remove() else {
                panic!("{new} is not agreed to");
            };
            assert!(root.join(new).exists() && root.join("known").exists());
            assert!(matches!(removal.remove(), Removed::All));
            assert!(!root.exists());
        }
    }

    #[test]
    fn what_is_in_a_submodule_is_named() {
        let (place, root) = place("submodule");
        let git = |args: &[&str]| run(&root, args).unwrap();
        let from = place.main().join(".git");
        let from = from.to_str().unwrap();
        let add = [
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "--quiet",
            "add",
        ];
        git(&[&add[..], &[from, "lib"]].concat());
        git(&["commit", "-q", "-m", "a submodule"]);
        let removal = look(&root);
        assert_eq!(removal.loss.repositories, ["lib"]);
        assert!(removal.loss.files.is_empty());

        // The user has not heard of this.
        write(&root, &["lib/new"]);
        assert_eq!(look(&root).loss.files, ["lib"]);
        assert!(matches!(removal.remove(), Removed::LosesMore(_)));
        fs::remove_file(root.join("lib/new")).unwrap();

        // Its commits are still there when its folder is empty.
        git(&["submodule", "--quiet", "deinit", "-f", "lib"]);
        let loss = look(&root).loss;
        assert_eq!(
            (loss.repositories, loss.files),
            (vec!["lib".to_owned()], vec![])
        );

        // Another worktree has just an empty folder, and git doesn't look into it.
        place.git(&["merge", "-q", "a"]);
        let other = PathBuf::from(place.add("b").unwrap());
        assert_eq!(look(&other).loss, Loss::default());
        write(&other, &["lib/new"]);
        assert_eq!(look(&other).loss.files, ["lib"]);
    }

    #[test]
    fn removing_runs_no_program_of_the_repository() {
        let (place, root) = place("safe");
        let (program, ran) = place.program();
        let git = |folder: &Path, args: &[&str]| run(folder, args).unwrap();
        let from = place.main().join(".git");
        let from = from.to_str().unwrap();
        let from = [
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "--quiet",
            "add",
            from,
            "lib",
        ];
        git(&root, &from);
        git(&root, &["commit", "-q", "-m", "a submodule"]);
        let other = PathBuf::from(place.add("b").unwrap());
        // So that git looks at what is in the file.
        let touch = |root: &Path| {
            let file = fs::File::options().append(true).open(root.join("kept"));
            file.unwrap().set_modified(SystemTime::UNIX_EPOCH).unwrap();
        };
        for (repository, filter) in [(&root, "x=y"), (&root.join("lib"), "z")] {
            let folder = git(
                repository,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            );
            let folder = Path::new(folder.trim());
            fs::create_dir_all(folder.join("info")).unwrap();
            let attributes = format!("kept filter={filter}\n");
            fs::write(folder.join("info/attributes"), attributes).unwrap();
            let clean = format!("filter.{filter}.clean");
            git(repository, &["config", &clean, &program]);
            git(repository, &["config", "core.fsmonitor", &program]);
            let hook = folder.join("hooks/post-index-change");
            fs::create_dir_all(folder.join("hooks")).unwrap();
            fs::copy(&program, hook).unwrap();
            touch(repository);
        }
        touch(&other);
        for (root, repositories) in [(&root, &["lib"][..]), (&other, &[])] {
            let removal = look(root);
            assert_eq!(removal.loss.repositories, repositories);
            assert!(removal.loss.files.is_empty());
            assert!(!ran.exists(), "a look at {root:?} ran it");
            assert!(matches!(removal.remove(), Removed::All));
            assert!(!ran.exists(), "removing {root:?} ran it");
        }
    }

    #[test]
    fn a_file_comes_before_a_folder() {
        let (_place, root) = place("order");
        write(&root, &["a/built", "z.env"]);
        fs::write(root.join(".gitignore"), "a/\nz.env\n").unwrap();
        assert_eq!(look(&root).loss.ignored, ["z.env", "a/"]);
    }

    #[test]
    fn a_name_that_is_not_text_is_refused() {
        let (_place, root) = place("text");
        fs::write(root.join(OsStr::from_bytes(b"n\xffm")), "").unwrap();
        assert_eq!(refusal(&root), "The name of a file in it is not text.");
    }

    #[test]
    fn a_mount_in_the_folder_is_found() {
        let mounts = "22 1 252:1 / / rw - ext4 /dev/a rw\n\
            40 22 0:33 / /home/a/tree\\040b/data rw - fuse.sshfs b: rw\n";
        let mount = |root: &str| mount_in(Path::new(root), mounts);
        assert_eq!(mount("/home/a/tree b"), Some("/home/a/tree b/data".into()));
        assert_eq!(mount("/home/a/tree"), None);
    }

    #[test]
    fn some_are_not_removed() {
        let (place, root) = place("refused");
        assert_eq!(
            refusal(&place.main()),
            "This is not a worktree that git can remove."
        );

        // It is refused also when that comes after the question.
        let removal = look(&root);
        let folder = root.to_str().unwrap();
        place.git(&["worktree", "lock", "--reason", "It is on a stick.", folder]);
        assert_eq!(refusal(&root), "This worktree is locked. It is on a stick.");
        assert!(matches!(removal.remove(), Removed::Kept { .. }));
        place.git(&["worktree", "unlock", folder]);

        let git = place.main().join(".git/worktrees/a/rebase-merge");
        fs::create_dir(&git).unwrap();
        assert_eq!(
            refusal(&root),
            "A rebase or a merge is not finished in this worktree."
        );
        fs::remove_dir(&git).unwrap();
        assert!(root.join("kept").exists());
    }

    #[test]
    fn a_program_in_the_folder_is_in_the_way() {
        let (_place, root) = place("program");
        let mut fork = Command::new("setsid");
        fork.args(["--fork", "tail", "-f", "kept"])
            .current_dir(&root);
        let mut fork = fork.stdout(Stdio::piped()).spawn().unwrap();
        // It is in the folder as "setsid" already before it is "tail", which writes what is in the file.
        let mut wrote = [0];
        let mut output = fork.stdout.take().unwrap();
        output.read_exact(&mut wrote).unwrap();
        assert!(fork.wait().unwrap().success());
        let said = refusal(&root);
        let pid = said
            .split(|c: char| !c.is_ascii_digit())
            .find(|pid| !pid.is_empty())
            .unwrap();
        // Unless it ends with the space.
        let ends = Removal::look(&root, &[pid.parse().unwrap()]).is_ok();
        assert!(Command::new("kill").arg(pid).status().unwrap().success());
        assert_eq!(
            said,
            format!("tail (process {pid}) still works in this folder.")
        );
        assert!(ends);
    }

    #[test]
    fn the_user_hears_what_could_not_be_deleted() {
        let (_place, root) = place("part");
        write(&root, &["built/a"]);
        let removal = look(&root);
        let built = root.join("built");
        fs::set_permissions(&built, Permissions::from_mode(0o555)).unwrap();
        let removed = removal.remove();
        fs::set_permissions(&built, Permissions::from_mode(0o755)).unwrap();
        assert!(built.join("a").exists());
        let (Removed::Part { why, .. } | Removed::Kept { why, .. }) = &removed else {
            panic!("{removed:?}");
        };
        assert!(why.to_string().contains("ermission"), "{why}");
        assert_eq!(matches!(removed, Removed::Part { .. }), look_fails(&root));
    }

    fn look_fails(root: &Path) -> bool {
        Removal::look(root, &[]).is_err()
    }
}
