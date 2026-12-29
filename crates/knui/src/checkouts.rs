//! Which repository and git branch the folder of each space is of.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use knui_core::repository;

/// How often the folders are read at most.
const PAUSE: Duration = Duration::from_secs(2);

/// The files of a commit in a folder, to work on.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Checkout {
    /// None if a commit is checked out without one.
    pub(crate) branch: Option<String>,
    /// The `.git` that all worktrees of the repository share, without links in its path.
    pub(crate) common: PathBuf,
    /// Whether it is a worktree that git made beside the main one.
    pub(crate) is_linked: bool,
}

impl Checkout {
    /// None outside of a repository.
    pub(crate) fn of(folder: &Path) -> Option<Self> {
        let (root, git) = repository(folder)?;
        let git = if git.is_dir() {
            git
        } else {
            // A worktree has a file here that names the real folder.
            let file = fs::read_to_string(&git).ok()?;
            root.join(file.strip_prefix("gitdir:")?.trim())
        };
        // Only those beside the main one have this file.
        let common = fs::read_to_string(git.join("commondir"));
        let is_linked = common.is_ok();
        let common = common.map_or_else(|_| git.clone(), |common| git.join(common.trim()));
        let head = fs::read_to_string(git.join("HEAD")).ok()?;
        let branch = head.strip_prefix("ref: refs/heads/");
        Some(Self {
            branch: branch.map(|branch| branch.trim().to_owned()),
            common: common.canonicalize().ok()?,
            is_linked,
        })
    }
}

#[derive(Default)]
pub(crate) struct Checkouts {
    known: Vec<(PathBuf, Option<Checkout>)>,
    read: Option<Instant>,
    /// Whether something happened since then.
    stale: bool,
}

impl Checkouts {
    pub(crate) fn of(&self, folder: &Path) -> Option<&Checkout> {
        self.find(folder)?.as_ref()
    }

    fn find(&self, folder: &Path) -> Option<&Option<Checkout>> {
        let mut known = self.known.iter();
        known.find_map(|(known, checkout)| (known == folder).then_some(checkout))
    }

    /// Reads the folders again if a program may have changed one of them, and at once if one is new.
    /// Returns whether something is different, or how long to wait before the next try.
    pub(crate) fn update<'a>(
        &mut self,
        happened: bool,
        folders: impl Iterator<Item = &'a Path> + Clone,
    ) -> Result<bool, Duration> {
        self.stale |= happened;
        if folders.clone().all(|folder| self.find(folder).is_some()) {
            let pause = self.read.and_then(|read| PAUSE.checked_sub(read.elapsed()));
            match pause {
                _ if !self.stale => return Ok(false),
                Some(pause) => return Err(pause),
                None => {}
            }
        }
        (self.read, self.stale) = (Some(Instant::now()), false);
        let known = folders.map(|folder| (folder.to_owned(), Checkout::of(folder)));
        let known: Vec<_> = known.collect();
        let changed = known != self.known;
        self.known = known;
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use std::{env, process};

    use super::*;

    #[test]
    fn a_folder_inside_a_repository_or_a_worktree_has_a_branch() {
        let root = env::temp_dir().join(format!("knui-checkouts-{}", process::id()));
        let (inside, tree) = (root.join("main/src"), root.join("tree"));
        let of_tree = root.join("main/.git/worktrees/tree");
        for folder in [&inside, &tree, &of_tree] {
            fs::create_dir_all(folder).unwrap();
        }
        let root = root.canonicalize().unwrap();
        let checkout = |branch: Option<&str>, is_linked| {
            Some(Checkout {
                branch: branch.map(str::to_owned),
                common: root.join("main/.git"),
                is_linked,
            })
        };
        fs::write(root.join("main/.git/HEAD"), "ref: refs/heads/fix/a\n").unwrap();
        fs::write(tree.join(".git"), "gitdir: ../main/.git/worktrees/tree\n").unwrap();
        fs::write(of_tree.join("commondir"), "../..\n").unwrap();
        fs::write(of_tree.join("HEAD"), "ref: refs/heads/b\n").unwrap();
        assert_eq!(Checkout::of(&inside), checkout(Some("fix/a"), false));
        assert_eq!(Checkout::of(&tree), checkout(Some("b"), true));

        let mut known = Checkouts::default();
        let folders = [inside.as_path(), &tree];
        assert_eq!(known.update(false, folders[..1].iter().copied()), Ok(true));
        // A new one doesn't wait, a change does.
        assert_eq!(known.update(false, folders.into_iter()), Ok(true));
        assert_eq!(known.update(false, folders.into_iter()), Ok(false));
        fs::write(of_tree.join("HEAD"), "24f2b30c\n").unwrap();
        assert!(known.update(true, folders.into_iter()).is_err());
        assert_eq!(known.of(&tree), checkout(Some("b"), true).as_ref());
        assert_eq!(Checkout::of(&tree), checkout(None, true));
        fs::remove_dir_all(root).unwrap();
    }
}
