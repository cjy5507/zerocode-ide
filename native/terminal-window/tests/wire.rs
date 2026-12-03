//! The line protocol as the shell speaks it (`native_screen.rs`, handover A),
//! read by this window.
//!
//! Each line below is copied from the shell's own tests, written the way that
//! file writes it. The first test finds every copy in the shell's file as it
//! is now: when the shell's side changes a line, this window's copy no
//! longer matches and the test says which.

use terminal_window::protocol::{self, FromShell};
use zerocode_pty::{PulledScreen, PulledScreens, Terminal};

/// The shell's side of the protocol.
const SHELL: &str = include_str!("../../../crates/zerocode-shell/src/native_screen.rs");

/// What the window says, as the shell's tests say it for the window.
const WINDOW_SAYS: &[(&str, &str)] = &[
    (
        r###"r#"{"type":"pull","resync":true}"#"###,
        protocol::PULL_RESYNC,
    ),
    (r###"r#"{"type":"pull"}"#"###, protocol::PULL),
];

/// What the shell says, as written in its file (raw strings and the escaped
/// byte constants), and that text as it goes over the line.
const SHELL_SAYS: &[(&str, &str)] = &[
    (
        r###"r#"{"type":"look","look":{"font":"Menlo","size":13}}"#"###,
        r#"{"type":"look","look":{"font":"Menlo","size":13}}"#,
    ),
    (r###"r#"{"type":"dirty"}"#"###, r#"{"type":"dirty"}"#),
    (
        r###"const DIRTY: &[u8] = b"{\"type\":\"dirty\"}\n";"###,
        r#"{"type":"dirty"}"#,
    ),
    (
        r###"r#"{"type":"text","text":"0:0-0:3"}"#"###,
        r#"{"type":"text","text":"0:0-0:3"}"#,
    ),
];

/// How a pull's answer is framed (`frames_line`), and the empty answer.
const FRAMES_OPENS: (&str, &str) = (
    r###"const OPENS: &[u8] = b"{\"type\":\"frames\",\"pulled\":";"###,
    r#"{"type":"frames","pulled":"#,
);
const EMPTY_PULL: (&str, &str) = (
    r###"const EMPTY_PULL: &str = r#"{"screens":[],"missing":[]}"#;"###,
    r#"{"screens":[],"missing":[]}"#,
);

/// The shapes this window relies on in the shell's message types.
const SHAPES: &[&str] = &[
    // Both directions: one object a line, its kind in `type`, lowercase.
    r#"#[serde(tag = "type", rename_all = "lowercase")]"#,
    // A pull without `resync` is a plain pull.
    "    Pull {\n        #[serde(default)]\n        resync: bool,\n    },",
    // The look goes first, before any frame.
    "let _ = queue.try_send(Cow::Owned(message_line(&ToWindow::Look { look })));",
    // Started with no arguments; what the window writes to its error output is dropped.
    ".stderr(crate::proc::Io::Null)",
];

fn frames_line(pulled: &[u8]) -> String {
    let mut line = FRAMES_OPENS.1.as_bytes().to_vec();
    line.extend_from_slice(pulled);
    line.push(b'}');
    String::from_utf8(line).expect("text")
}

#[test]
fn every_line_copied_here_is_still_the_shells() {
    let mut drifted = Vec::new();
    for (written, _) in WINDOW_SAYS.iter().chain(SHELL_SAYS) {
        if !SHELL.contains(written) {
            drifted.push(*written);
        }
    }
    for (written, _) in [FRAMES_OPENS, EMPTY_PULL] {
        if !SHELL.contains(written) {
            drifted.push(written);
        }
    }
    for shape in SHAPES {
        if !SHELL.contains(shape) {
            drifted.push(shape);
        }
    }
    assert!(
        drifted.is_empty(),
        "native_screen.rs no longer has these, so this window's copy of the protocol is stale:\n{}",
        drifted.join("\n")
    );
}

#[test]
fn the_window_says_its_pulls_as_the_shell_reads_them() {
    for (written, sent) in WINDOW_SAYS {
        assert!(written.contains(sent), "{written} is not {sent}");
    }
    assert_eq!(protocol::pull_line(true), protocol::PULL_RESYNC);
    assert_eq!(protocol::pull_line(false), protocol::PULL);
}

#[test]
fn every_line_the_shell_says_is_read() {
    let kinds: Vec<&str> = SHELL_SAYS
        .iter()
        .map(|(_, line)| match protocol::parse(line) {
            Ok(FromShell::Look { .. }) => "look",
            Ok(FromShell::Dirty) => "dirty",
            Ok(FromShell::Frames { .. }) => "frames",
            Ok(FromShell::Text { .. }) => "text",
            Err(why) => panic!("{line}: {why}"),
        })
        .collect();
    assert_eq!(kinds, ["look", "dirty", "dirty", "text"]);

    match protocol::parse(&frames_line(EMPTY_PULL.1.as_bytes())) {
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
