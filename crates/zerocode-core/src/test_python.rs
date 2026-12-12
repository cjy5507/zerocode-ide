//! The `python3` a test starts, named by its absolute path and found once per
//! test process.
//!
//! A test that starts `python3` by name runs whichever one PATH puts first: an
//! installer stub that cannot run, or a 3.9 without `sys.orig_argv`. Each door
//! here gives the first `python3` on PATH that passes its own check, and keeps
//! it: a search starts every candidate it passes over, so it runs once, not
//! once a test. A candidate that has not answered within `PROBE_LIMIT` is
//! passed over too, so a stub that hangs costs that once instead of the run.
//!
//! Only for tests: built under the `test-support` feature, which the crates
//! that use it turn on in their `[dev-dependencies]` alone.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// How long one candidate has to answer its check: well past a slow start (a
/// Windows CI runner took over 600 ms to start python, t-21270), short of a
/// hang.
const PROBE_LIMIT: Duration = Duration::from_secs(10);

/// The first `python3` on PATH that runs.
pub fn python3() -> &'static Path {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOUND
        .get_or_init(|| first_on(&path_var(), "pass", PROBE_LIMIT))
        .as_deref()
        .expect("no python3 on PATH that runs")
}

/// The first `python3` on PATH that is 3.11 or later (`hashlib.file_digest`,
/// `sys.orig_argv`).
pub fn python3_3_11() -> &'static Path {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOUND
        .get_or_init(|| {
            first_on(
                &path_var(),
                "import sys; sys.exit(sys.version_info < (3, 11))",
                PROBE_LIMIT,
            )
        })
        .as_deref()
        .expect("no python3 of 3.11 or later on PATH")
}

fn path_var() -> std::ffi::OsString {
    std::env::var_os("PATH").unwrap_or_default()
}

/// The first `python3` in the directories of `path` (a PATH value) whose
/// `-I -S -B -c <check>` exits 0 within `limit`.
fn first_on(path: &OsStr, check: &str, limit: Duration) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|dir| dir.join(format!("python3{}", std::env::consts::EXE_SUFFIX)))
        .filter(|candidate| candidate.is_absolute() && candidate.is_file())
        .find(|candidate| passes(candidate, check, limit))
}

/// Whether `candidate` answers `check` with success within `limit`. Nothing is
/// piped, so a child it leaves behind holds no pipe this waits on; one that has
/// not answered by then is killed.
fn passes(candidate: &Path, check: &str, limit: Duration) -> bool {
    let Ok(mut child) = Command::new(candidate)
        .args(["-I", "-S", "-B", "-c", check])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

// macOS only: its BSD `yes` repeats its first word whatever it is, where GNU
// `yes` refuses `-I` and ends at once; CI runs tests on macOS and Windows.
#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// A directory holding one candidate: `python3`, a link to `target`.
    fn candidate(target: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(target, dir.path().join("python3")).unwrap();
        dir
    }

    /// One that cannot run and one that never ends (`yes` writes its words
    /// forever) are passed over, the second at the limit, and the search lands
    /// on the next one that answers.
    #[test]
    fn a_candidate_that_fails_or_hangs_is_passed_over_within_the_limit() {
        let fails = candidate("/usr/bin/false");
        let hangs = candidate("/usr/bin/yes");
        let answers = candidate("/usr/bin/true");
        let path = std::env::join_paths([fails.path(), hangs.path(), answers.path()]).unwrap();
        let limit = Duration::from_millis(300);
        let began = Instant::now();
        assert_eq!(
            first_on(&path, "pass", limit),
            Some(answers.path().join("python3"))
        );
        let took = began.elapsed();
        assert!(took >= limit && took < Duration::from_secs(5), "{took:?}");
    }
}
