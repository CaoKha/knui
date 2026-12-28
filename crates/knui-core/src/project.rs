//! Which project a folder belongs to.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The repository that a folder is in, and its `.git`.
pub fn repository(folder: &Path) -> Option<(&Path, PathBuf)> {
    folder.ancestors().find_map(|root| {
        let git = root.join(".git");
        git.exists().then_some((root, git))
    })
}

/// The repository that a folder is in, or else the folder.
pub(crate) fn project(folder: &Path) -> &Path {
    repository(folder).map_or(folder, |(root, _)| root)
}

/// The name of a space for a folder.
pub fn name(folder: &str) -> String {
    let name = Path::new(folder).file_name().and_then(OsStr::to_str);
    name.unwrap_or(folder).to_owned()
}
