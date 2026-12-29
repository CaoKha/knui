//! Which project a folder belongs to.

use std::path::{Path, PathBuf};

/// The repository that a folder is in, and its `.git`.
pub fn repository(folder: &Path) -> Option<(&Path, PathBuf)> {
    folder.ancestors().find_map(|root| {
        let git = root.join(".git");
        git.exists().then_some((root, git))
    })
}

/// The repository that a folder is in, or else the folder.
pub fn project(folder: &Path) -> &Path {
    repository(folder).map_or(folder, |(root, _)| root)
}

/// The name of a space for a folder.
pub fn name(folder: &Path) -> String {
    let name = folder.file_name().unwrap_or(folder.as_os_str());
    name.to_string_lossy().into_owned()
}
