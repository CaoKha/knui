//! Which git branch the folder of each space is on.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How often the folders are read at most.
const PAUSE: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(crate) struct Branches {
    /// Only the folders that are on one.
    known: Vec<(PathBuf, String)>,
    read: Option<Instant>,
    /// Whether something happened since then.
    stale: bool,
}

impl Branches {
    pub(crate) fn of(&self, folder: &Path) -> Option<&str> {
        let (_, branch) = self.known.iter().find(|(known, _)| known == folder)?;
        Some(branch)
    }

    /// Reads the folders again if a program may have changed one of them. Returns whether a branch
    /// changed, or how long to wait before the next try.
    pub(crate) fn update<'a>(
        &mut self,
        happened: bool,
        folders: impl Iterator<Item = &'a Path>,
    ) -> Result<bool, Duration> {
        self.stale |= happened;
        let pause = self.read.and_then(|read| PAUSE.checked_sub(read.elapsed()));
        match pause {
            _ if !self.stale && self.read.is_some() => return Ok(false),
            Some(pause) => return Err(pause),
            None => {}
        }
        (self.read, self.stale) = (Some(Instant::now()), false);
        let known = folders.filter_map(|folder| Some((folder.to_owned(), branch(folder)?)));
        let known: Vec<_> = known.collect();
        let changed = known != self.known;
        self.known = known;
        Ok(changed)
    }
}

/// The repository that a folder is in, and its `.git`.
pub(crate) fn repository(folder: &Path) -> Option<(&Path, PathBuf)> {
    folder.ancestors().find_map(|root| {
        let git = root.join(".git");
        git.exists().then_some((root, git))
    })
}

/// None outside of a repository, and when no branch is checked out.
pub(crate) fn branch(folder: &Path) -> Option<String> {
    let (root, git) = repository(folder)?;
    let git = if git.is_dir() {
        git
    } else {
        // A worktree has a file here that names the real folder.
        let file = fs::read_to_string(&git).ok()?;
        root.join(file.strip_prefix("gitdir:")?.trim())
    };
    let head = fs::read_to_string(git.join("HEAD")).ok()?;
    let branch = head.strip_prefix("ref: refs/heads/")?;
    Some(branch.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use std::{env, process};

    use super::*;

    #[test]
    fn a_folder_inside_a_repository_or_a_worktree_has_a_branch() {
        let root = env::temp_dir().join(format!("knui-branches-{}", process::id()));
        let (inside, tree) = (root.join("main/src"), root.join("tree"));
        let of_tree = root.join("main/.git/worktrees/tree");
        for folder in [&inside, &tree, &of_tree] {
            fs::create_dir_all(folder).unwrap();
        }
        fs::write(root.join("main/.git/HEAD"), "ref: refs/heads/fix/a\n").unwrap();
        fs::write(tree.join(".git"), "gitdir: ../main/.git/worktrees/tree\n").unwrap();
        fs::write(of_tree.join("HEAD"), "ref: refs/heads/b\n").unwrap();
        assert_eq!(branch(&inside).as_deref(), Some("fix/a"));
        assert_eq!(branch(&tree).as_deref(), Some("b"));
        fs::write(of_tree.join("HEAD"), "24f2b30c\n").unwrap();
        assert_eq!(branch(&tree), None);
        fs::remove_dir_all(root).unwrap();
    }
}
