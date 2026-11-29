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

/// Run the test `name` of the module `module` (its `module_path!()`) in a child process of this
/// test binary, and assert that the child passed that one test.
///
/// `prepare` adds what the child needs to its command (its environment, its working folder) and
/// returns what to hold while the child starts: the child copies the environment of this process
/// as it stands at that moment. The child's standard error is passed on as this test's own.
pub fn run<Held>(module: &str, name: &str, prepare: impl FnOnce(&mut Command) -> Held) {
    let test = match module.split_once("::") {
        Some((_crate, path)) => format!("{path}::{name}"),
        None => name.to_owned(),
    };
    let mut command = Command::new(std::env::current_exe().expect("the test binary"));
    command
        .args(["--exact", test.as_str(), "--nocapture"])
        .env(CHILD, "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = {
        let _held = prepare(&mut command);
        command.spawn().expect("start the test in its own process")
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
