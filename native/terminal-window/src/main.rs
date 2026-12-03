//! What the shell starts for a terminal opened in a Rust window: no arguments,
//! the line protocol on standard input and output (`channel.rs`).
//!
//!   zerocode-terminal-window [--trace PATH [--close-after-draw N]]

use std::path::PathBuf;

use terminal_window::channel::{self, Options};

const USAGE: &str = "usage: zerocode-terminal-window [--trace PATH [--close-after-draw N]]";

fn main() {
    let mut options = Options::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--trace", Some(path)) => options.trace = Some(PathBuf::from(path)),
            ("--close-after-draw", Some(n)) => match n.parse() {
                Ok(n) => options.close_after_draw = Some(n),
                Err(_) => usage(),
            },
            _ => usage(),
        }
    }
    if options.close_after_draw.is_some() && options.trace.is_none() {
        usage();
    }
    channel::run(options);
}

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}
