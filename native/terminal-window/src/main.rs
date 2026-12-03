//! What the shell starts for a terminal opened in a Rust window: no arguments,
//! the line protocol on standard input and output (`channel.rs`).
//!
//!   zerocode-terminal-window [--trace PATH]

use std::path::PathBuf;

use terminal_window::channel::{self, Options};

const USAGE: &str = "usage: zerocode-terminal-window [--trace PATH]";

fn main() {
    let mut options = Options::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--trace", Some(path)) => options.trace = Some(PathBuf::from(path)),
            _ => {
                eprintln!("{USAGE}");
                std::process::exit(2);
            }
        }
    }
    channel::run(options);
}
