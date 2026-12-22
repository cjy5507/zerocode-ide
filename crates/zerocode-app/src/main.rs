//! `zerocode` — the shell IDE's command line.
//!
//! ```text
//! zerocode status            whether the agent harness is on this machine
//! zerocode vault-lint         the second brain's lint table, exit 1 on findings
//! zerocode vault-types        give untyped wiki pages a type: key, a dry run unless --write
//! zerocode gate-bootstrap     verify runtime and launcher pins before a gate receipt
//! ```
//!
//! `status` is the one that proves the independence contract: on a machine with
//! no `zo` it reports that plainly and exits 0, because an IDE that cannot find
//! an agent is still an IDE.

use std::process::ExitCode;

use zerocode_pty::ZoBinary;

mod gate_bootstrap;
mod vault_lint;
mod vault_types;

const USAGE: &str = "\
zerocode — shell IDE for parallel agent lanes

    zerocode status              report the agent harness
    zerocode vault-lint          lint the second-brain vault (exit 1 on findings)
    zerocode vault-types         give untyped wiki pages a type: key (a dry run unless --write)
    zerocode gate-bootstrap      verify runtime and launcher pins before a gate receipt
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "gate-bootstrap") {
        return gate_bootstrap::run(&args[1..]);
    }
    let mut positional: Vec<String> = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            _ => positional.push(arg),
        }
    }

    let command = positional.first().map(String::as_str).unwrap_or("status");

    match command {
        // Its own arguments, its own usage.
        "vault-lint" => vault_lint::run(&positional[1..]),
        "vault-types" => vault_types::run(&positional[1..]),
        "status" => run_status(),
        other => fail(&format!("unknown command `{other}`\n\n{USAGE}")),
    }
}

fn run_status() -> ExitCode {
    match ZoBinary::discover() {
        Some(zo) => println!("agent harness : {}", zo.path.display()),
        None => {
            // The independence contract: no agent, but the IDE is fine.
            println!("agent harness : not found on PATH");
            println!();
            println!("Lanes are unavailable; every other surface still works.");
            println!("Install `zo` to enable them.");
        }
    }
    ExitCode::SUCCESS
}

fn fail(message: &str) -> ExitCode {
    eprintln!("zerocode: {message}");
    ExitCode::FAILURE
}
