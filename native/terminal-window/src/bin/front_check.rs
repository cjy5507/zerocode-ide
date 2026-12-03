//! `terminal-window-front-check <setfront-log> <run-log>...`: exits 1 when a
//! window process the runs printed was made the front process, or when the
//! logs name no window process at all.

use std::{env, fs, process::ExitCode};
use terminal_window::policy::verify_front_logs;

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let Some(setfront) = args.next() else {
        eprintln!("usage: terminal-window-front-check <setfront-log> <run-log>...");
        return ExitCode::from(2);
    };
    let read = |path: &str| {
        fs::read_to_string(path).map_err(|error| eprintln!("{path}: {error}"))
    };
    let Ok(setfront) = read(&setfront) else {
        return ExitCode::from(2);
    };
    let mut runs = String::new();
    for path in args {
        let Ok(text) = read(&path) else {
            return ExitCode::from(2);
        };
        runs.push_str(&text);
        runs.push('\n');
    }
    match verify_front_logs(&runs, &setfront) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}
