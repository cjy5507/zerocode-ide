//! Run one test of a test binary in a child process of its own (t-136206).
//!
//! A test that sets the process environment holds its crate's environment lock for its whole
//! run, so such tests run one after another. Started in a child process of its own, the test
//! takes that lock in a process where nobody else wants it, so such tests run side by side.
//!
//! The child is the same test binary started again with `--exact <test>`, which is how
//! `rusty-fork` starts its children (<https://github.com/AltSysrq/rusty-fork>). That crate is
//! not used: its test macro takes no `async` test (its issue 9), and its `fork` runs the test's
//! body in a closure, so each test would have to be rewritten around it. The comparison is in
//! `reports/ci-green-1127/28a/continuous-reasoning.md`.

use std::process::{Command, Stdio};

/// Set in the environment of each child process that [`run`] starts.
const CHILD: &str = "ZO_TEST_OWN_PROCESS";

/// Whether this process is a child process that [`run`] started.
#[must_use]
pub fn is_child() -> bool {
    std::env::var_os(CHILD).is_some()
}

/// Run the calling test in a child process of this test binary, and assert that the child passed
/// that one test. The test is the one this thread runs: libtest names each test's thread after
/// the test's path, so no test writes its own name, and none can name another by mistake.
///
/// `prepare` adds what the child needs to its command (its environment, its working folder) and
/// returns what to hold while the child starts: the child copies the environment of this process
/// as it stands at that moment. The child's standard error is passed on as this test's own.
///
/// A child never starts a child of its own: `run` refuses in a child, and the child is marked
/// after `prepare`, so nothing `prepare` does to the command's environment can unmark it.
pub fn run<Held>(prepare: impl FnOnce(&mut Command) -> Held) {
    let thread = std::thread::current();
    let test = thread.name().expect(
        "test_own_process::run runs on the test's own thread, \
         which libtest names after the test",
    );
    assert!(
        !is_child(),
        "{test}: test_own_process::run was called in the child process it started; \
         a child runs the test's body"
    );
    let mut command = Command::new(std::env::current_exe().expect("the test binary"));
    command
        .args(["--exact", test, "--nocapture"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = {
        let _held = prepare(&mut command);
        command.env(CHILD, "1").spawn().expect("start the test in its own process")
    };
    let output = child.wait_with_output().expect("wait for the test's process");
    let stdout = String::from_utf8_lossy(&output.stdout);
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    assert!(
        output.status.success() && stdout.contains(" 1 passed;"),
        "{test} in its own process: {}\n{stdout}",
        output.status
    );
}

#[cfg(test)]
mod tests {
    use super::{CHILD, is_child, run};
    use std::any::Any;
    use std::thread::Builder;

    /// The words a panic carried.
    fn words(payload: &(dyn Any + Send)) -> &str {
        payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied())
            .unwrap_or_default()
    }

    /// Off the thread libtest named after a test, `run` cannot tell which test to start. It fails
    /// in its own words rather than start another test, or none, and pass.
    #[test]
    fn off_the_tests_own_thread_run_fails_in_its_own_words() {
        let fails = |thread: Builder| {
            thread
                .spawn(|| run(|_| ()))
                .expect("a thread")
                .join()
                .expect_err("run fails off the test's own thread")
        };
        let unnamed = fails(Builder::new());
        assert!(words(&*unnamed).contains("the test's own thread"), "{}", words(&*unnamed));
        let misnamed = fails(Builder::new().name("tests::no_test_has_this_name".to_owned()));
        assert!(
            words(&*misnamed).starts_with("tests::no_test_has_this_name in its own process"),
            "{}",
            words(&*misnamed)
        );
    }

    /// A child never starts a child of its own, even when its command dropped the mark. `DEPTH`
    /// bounds this test if that ever breaks: a grandchild fails instead of starting another.
    #[test]
    fn a_child_never_starts_a_child_even_when_its_command_dropped_the_mark() {
        const DEPTH: &str = "TEST_OWN_PROCESS_TEST_DEPTH";
        match std::env::var(DEPTH).as_deref() {
            Err(_) => run(|child| {
                child.env_remove(CHILD).env(DEPTH, "1");
            }),
            Ok("1") => {
                assert!(is_child(), "the child lost its mark when its command dropped it");
                let refusal = std::panic::catch_unwind(|| {
                    run(|grandchild| {
                        grandchild.env(DEPTH, "2");
                    });
                })
                .expect_err("run refuses in a child");
                assert!(
                    words(&*refusal).contains("in the child process it started"),
                    "{}",
                    words(&*refusal)
                );
            }
            Ok(depth) => panic!("a child started a child of its own (depth {depth})"),
        }
    }
}
