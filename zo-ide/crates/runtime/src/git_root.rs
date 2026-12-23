//! Where a folder's git work tree begins, asked of `git` at most once.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The git work-tree root for `cwd` via `git rev-parse --show-toplevel`,
/// decoding stdout strictly (non-UTF-8 → `None`) and rejecting an empty result.
///
/// Two things keep `git` itself off the hot path (t-2902). A fork+exec of
/// `git` costs 15–28 ms on macOS (`/usr/bin/git` is Apple's `xcrun` shim,
/// so it is two execs), and every sub-agent spawn asked this question twice —
/// once for the prompt's project root, once for the skill roots — inside the
/// window between the parent's `Agent` call and the child's first provider
/// request. So:
///
/// 1. a `cwd` with no `.git` entry on itself or any ancestor is in no
///    repository, and is answered `None` without asking `git` at all —
///    unless `GIT_DIR`/`GIT_WORK_TREE`/`GIT_COMMON_DIR` name one elsewhere,
///    in which case `git` is asked as before;
/// 2. a root `git` did name is remembered for the life of the process, per
///    `cwd`: a work tree's top level cannot move while zo runs in it. Only
///    positive answers are kept, so a `.git` that `git` refuses today
///    (dubious ownership, a broken link) is asked again tomorrow.
#[must_use]
pub fn read_git_root(cwd: &Path) -> Option<PathBuf> {
    read_git_root_with(cwd, git_toplevel)
}

/// [`read_git_root`] with the `git` call injected — the memo and the ancestry
/// precheck, testable without a repository or a subprocess.
fn read_git_root_with(
    cwd: &Path,
    git_toplevel: impl FnOnce(&Path) -> Option<PathBuf>,
) -> Option<PathBuf> {
    if !repository_ancestry_possible(cwd) {
        return None;
    }
    if let Some(root) = remembered_git_roots()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(cwd)
    {
        return Some(root.clone());
    }
    let root = git_toplevel(cwd)?;
    remembered_git_roots()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(cwd.to_path_buf(), root.clone());
    Some(root)
}

/// Whether `git` could possibly find a repository from `cwd`: a `.git` entry
/// (a directory, or the file a linked work tree or submodule carries) on `cwd`
/// or an ancestor, or an environment variable that points `git` somewhere
/// else entirely. `false` is a definite "not in a repository".
fn repository_ancestry_possible(cwd: &Path) -> bool {
    if ["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR"]
        .iter()
        .any(|name| std::env::var_os(name).is_some())
    {
        return true;
    }
    cwd.ancestors().any(|dir| dir.join(".git").exists())
}

/// Process-lifetime memo of `cwd → work-tree root`, positive answers only.
fn remembered_git_roots() -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, PathBuf>>
{
    static ROOTS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<PathBuf, PathBuf>>,
    > = std::sync::OnceLock::new();
    ROOTS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// One `git rev-parse --show-toplevel`, strictly decoded.
fn git_toplevel(cwd: &Path) -> Option<PathBuf> {
    let output = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(cwd)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A directory with no `.git` on itself or any ancestor is answered
    /// without a `git` process (t-2902): the ancestry precheck says "not a
    /// repository" and the injected `git` is never called.
    #[test]
    fn a_cwd_outside_every_repository_never_spawns_git() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a").join("b");
        fs::create_dir_all(&nested).unwrap();
        let mut asked = 0;
        let root = read_git_root_with(&nested, |_| {
            asked += 1;
            Some(PathBuf::from("/never"))
        });
        assert_eq!(root, None);
        assert_eq!(asked, 0, "no `.git` anywhere above → git is not asked");
    }

    /// The `.git` a linked work tree carries is a FILE, and it still marks the
    /// tree as a repository: the precheck lets `git` answer.
    #[test]
    fn a_git_file_marks_a_linked_work_tree_as_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".git"), "gitdir: /elsewhere/.git/worktrees/x\n").unwrap();
        let nested = dir.path().join("src");
        fs::create_dir_all(&nested).unwrap();
        let mut asked = 0;
        let root = read_git_root_with(&nested, |cwd| {
            asked += 1;
            assert_eq!(cwd, nested.as_path());
            Some(dir.path().to_path_buf())
        });
        assert_eq!(root.as_deref(), Some(dir.path()));
        assert_eq!(asked, 1);
    }

    /// A root `git` named once is remembered for that `cwd`; a refusal is not,
    /// so the next caller asks again.
    #[test]
    fn a_named_root_is_remembered_and_a_refusal_is_not() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".git")).unwrap();
        let refused = dir.path().join("refused");
        let named = dir.path().join("named");
        fs::create_dir_all(&refused).unwrap();
        fs::create_dir_all(&named).unwrap();

        let mut asked = 0;
        for _ in 0..2 {
            let root = read_git_root_with(&refused, |_| {
                asked += 1;
                None
            });
            assert_eq!(root, None);
        }
        assert_eq!(asked, 2, "a refusal is asked again");

        let mut asked = 0;
        for _ in 0..3 {
            let root = read_git_root_with(&named, |_| {
                asked += 1;
                Some(dir.path().to_path_buf())
            });
            assert_eq!(root.as_deref(), Some(dir.path()));
        }
        assert_eq!(asked, 1, "a named root is asked once per process");
    }
}
