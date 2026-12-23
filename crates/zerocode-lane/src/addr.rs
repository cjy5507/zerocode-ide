//! Which directory identifies a project.
//!
//! One project must be found **the same** from whichever of its directories it
//! was opened.

use std::path::{Path, PathBuf};

/// The directory that identifies this project: the enclosing repository if
/// there is one, else the starting directory itself.
///
/// Walking to the repository root is what lets a window opened from
/// `crates/zerocode-app` stand on the same project as one opened from the top.
#[must_use]
pub fn project_root(start: &Path) -> PathBuf {
    for directory in start.ancestors() {
        if directory.join(".git").exists() {
            return directory.to_path_buf();
        }
    }
    start.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window opened deep in the tree must find the same project as one
    /// opened at the top, or one project would keep a token per directory.
    #[test]
    fn a_subdirectory_resolves_to_the_repository_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("project");
        let nested = root.join("crates").join("zerocode-app");
        std::fs::create_dir_all(root.join(".git")).expect("git dir");
        std::fs::create_dir_all(&nested).expect("nested");

        assert_eq!(project_root(&nested), root);
    }

    /// Outside a repository there is nothing to walk to, and a directory is
    /// still a project — it just identifies itself.
    #[test]
    fn a_directory_outside_a_repository_identifies_itself() {
        let dir = tempfile::tempdir().expect("tempdir");
        let plain = dir.path().join("plain");
        std::fs::create_dir_all(&plain).expect("create");
        assert_eq!(project_root(&plain), plain);
    }
}
