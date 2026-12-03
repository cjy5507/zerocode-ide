//! The run's front-process check is the binary the job script calls; with no
//! window pid in the logs it must fail (the old shell loop passed there).

use std::{fs, process::Command};

fn run(runs: &str, setfront: &str) -> i32 {
    let dir = std::env::temp_dir().join(format!("tw-front-check-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (r, s) = (dir.join("run.log"), dir.join("setfront.txt"));
    fs::write(&r, runs).unwrap();
    fs::write(&s, setfront).unwrap();
    let code = Command::new(env!("CARGO_BIN_EXE_terminal-window-front-check"))
        .arg(&s)
        .arg(&r)
        .status()
        .unwrap()
        .code()
        .unwrap();
    let _ = fs::remove_dir_all(&dir);
    code
}

#[test]
fn front_check_binary_fails_with_no_pids_and_on_a_hit() {
    assert_eq!(run("nothing\n", ""), 1);
    assert_eq!(run("terminal-window pid 42\n", ""), 0);
    assert_eq!(run("terminal-window pid 42\n", "SETFRONT pid=42\n"), 1);
}
