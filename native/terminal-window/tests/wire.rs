//! The line protocol as the shell speaks it (`native_screen.rs`, handover A),
//! read by this window.
//!
//! The shell's message types and constants are copied here as its code
//! writes them — the code that runs, not its tests. The first test finds
//! each copy in that code: when the shell's side changes, the copy no longer
//! matches and the test says which. The other tests put real lines through
//! the copies: what the window says is read by the shell's own type, and
//! what the shell's types and constants write is read by the window.

use serde::{Deserialize, Serialize};
use terminal_window::protocol::{self, FromShell};
use zerocode_pty::{PulledScreen, PulledScreens, Terminal};

/// The shell's side of the protocol.
const SHELL: &str = include_str!("../../../crates/zerocode-shell/src/native_screen.rs");

/// The shell's types, each as its code writes it: the type's head, then
/// what its body holds.
const SHELL_TYPES: &[(&str, &[&str])] = &[
    // What a window says: one object a line, its kind in `type`,
    // lowercase; a pull without `resync` is a plain pull.
    (
        "#[derive(Deserialize)]\n#[serde(tag = \"type\", rename_all = \"lowercase\")]\nenum FromWindow {",
        &["    Pull {\n        #[serde(default)]\n        resync: bool,\n    },"],
    ),
    // What the shell says besides frames and notices.
    (
        "#[derive(Serialize)]\n#[serde(tag = \"type\", rename_all = \"lowercase\")]\nenum ToWindow<'a> {",
        &[
            "    Look { look: &'a serde_json::Value },",
            "    Text { text: &'a str },",
        ],
    ),
];

/// The shell's constants and calls, as its code writes them.
const SHELL_LINES: &[&str] = &[
    // The notice, and how an answer is framed (`frames_line`).
    r#"const DIRTY: &[u8] = b"{\"type\":\"dirty\"}\n";"#,
    r#"const OPENS: &[u8] = b"{\"type\":\"frames\",\"pulled\":";"#,
    // The look goes first, before any frame.
    "let _ = queue.try_send(Cow::Owned(message_line(&ToWindow::Look { look })));",
    // Started with no arguments; what the window writes to its error output is dropped.
    ".stderr(crate::proc::Io::Null)",
];

/// The shell's `FromWindow` as written there, its pull alone: the other
/// kinds a window may say are the next handover's.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum FromWindow {
    Pull {
        #[serde(default)]
        resync: bool,
    },
}

/// The shell's `ToWindow` as written there.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum ToWindow<'a> {
    Look { look: &'a serde_json::Value },
    Text { text: &'a str },
}

/// The shell's `DIRTY` and `OPENS`, as written there.
const DIRTY: &[u8] = b"{\"type\":\"dirty\"}\n";
const OPENS: &[u8] = b"{\"type\":\"frames\",\"pulled\":";

/// The part of the shell's file that runs: all of it before its tests.
fn shell_code() -> &'static str {
    let tests = SHELL
        .find("\n#[cfg(test)]\n")
        .expect("the shell's file ends with its tests");
    &SHELL[..tests]
}

/// A type's body in the shell's code, from its head to its closing brace.
fn body(code: &'static str, head: &str) -> Option<&'static str> {
    let start = code.find(head)?;
    let end = code[start..].find("\n}\n")?;
    Some(&code[start..start + end])
}

/// A pull's answer as the shell frames it (`frames_line`).
fn frames_line(pulled: &[u8]) -> String {
    let mut line = OPENS.to_vec();
    line.extend_from_slice(pulled);
    line.push(b'}');
    String::from_utf8(line).expect("text")
}

#[test]
fn the_shells_types_and_constants_are_as_copied_here() {
    let code = shell_code();
    let mut drifted = Vec::new();
    for (head, holds) in SHELL_TYPES {
        match body(code, head) {
            None => drifted.push(*head),
            Some(body) => drifted.extend(holds.iter().filter(|line| !body.contains(*line))),
        }
    }
    drifted.extend(SHELL_LINES.iter().filter(|line| !code.contains(*line)));
    assert!(
        drifted.is_empty(),
        "native_screen.rs's code no longer has these, so this window's copy of the protocol is stale:\n{}",
        drifted.join("\n")
    );
}

#[test]
fn the_window_says_its_pulls_as_the_shell_reads_them() {
    let read = |line: &str| {
        serde_json::from_str::<FromWindow>(line)
            .unwrap_or_else(|why| panic!("the shell cannot read {line:?}: {why}"))
    };
    assert_eq!(
        read(protocol::PULL_RESYNC),
        FromWindow::Pull { resync: true }
    );
    assert_eq!(read(protocol::PULL), FromWindow::Pull { resync: false });
    assert_eq!(protocol::pull_line(true), protocol::PULL_RESYNC);
    assert_eq!(protocol::pull_line(false), protocol::PULL);
}

#[test]
fn every_line_the_shell_says_is_read() {
    let look = serde_json::json!({ "font": "Menlo", "size": 13 });
    let line = serde_json::to_string(&ToWindow::Look { look: &look }).expect("the look serialises");
    match protocol::parse(&line) {
        Ok(FromShell::Look { look: read }) => assert_eq!(read, look),
        other => panic!("{line}: {other:?}"),
    }

    let line = serde_json::to_string(&ToWindow::Text { text: "0:0-0:3" }).expect("text serialises");
    match protocol::parse(&line) {
        Ok(FromShell::Text { text }) => assert_eq!(text, "0:0-0:3"),
        other => panic!("{line}: {other:?}"),
    }

    let line = std::str::from_utf8(DIRTY).expect("text");
    let line = line.strip_suffix('\n').expect("one line");
    assert!(
        matches!(protocol::parse(line), Ok(FromShell::Dirty)),
        "{line}"
    );

    let empty = PulledScreens {
        screens: Vec::new(),
        missing: Vec::new(),
    };
    let empty = serde_json::to_vec(&empty).expect("the answer serialises");
    match protocol::parse(&frames_line(&empty)) {
        Ok(FromShell::Frames { pulled }) => assert!(pulled.screens.is_empty()),
        other => panic!("the empty answer: {other:?}"),
    }
}

/// An answer made the way the shell makes it (`pulled_bytes`: the pool's
/// `PulledScreens`, serialised) is read back frame for frame.
#[test]
fn a_pull_answered_as_the_shell_answers_it_is_read_frame_for_frame() {
    let mut terminal = Terminal::new(5, 20);
    terminal.feed("한글 and ascii\r\nsecond".as_bytes());
    let frames = {
        let (readers, grid) = terminal.readers_mut();
        readers.pull("test", grid, std::time::Instant::now())
    };
    assert!(!frames.is_empty());
    let answer = PulledScreens {
        screens: vec![PulledScreen {
            term: 7,
            frames: frames.clone(),
        }],
        missing: vec![3],
    };
    let bytes = serde_json::to_vec(&answer).expect("the answer serialises");
    match protocol::parse(&frames_line(&bytes)) {
        Ok(FromShell::Frames { pulled }) => {
            assert_eq!(pulled.screens.len(), 1);
            assert_eq!(pulled.screens[0].frames, frames);
        }
        other => panic!("the answer: {other:?}"),
    }
}
