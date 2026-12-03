//! The line protocol between the shell and this window, the window's side.
//!
//! The shell's side is `crates/zerocode-shell/src/native_screen.rs`: one JSON
//! message a line on the window's standard input and output. The shell says
//! the look first, then a `dirty` notice whenever the screen owes frames, a
//! `frames` line answering each pull, and a `text` line answering each
//! `lines`. It closes the window's input when the terminal ends: there is no
//! closing message. This window only reads, so of what a window may say it
//! says `pull` alone (keys, text and the rest are the next handover's).
//!
//! The text of every line below is the shell's own, copied from its tests;
//! `tests/wire.rs` checks each copy is still in that file.

use serde::Deserialize;
use serde::de::IgnoredAny;
use zerocode_pty::GridDelta;

/// The first pull: everything again, as after a lost pull.
pub const PULL_RESYNC: &str = r#"{"type":"pull","resync":true}"#;
/// Every later pull.
pub const PULL: &str = r#"{"type":"pull"}"#;

/// A line from the shell.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum FromShell {
    /// The page's font and colours, before any frame (`theme::Theme::from_look`).
    Look { look: serde_json::Value },
    /// The screen owes frames.
    Dirty,
    /// A pull's answer: the page's own `term_pull` bytes.
    Frames { pulled: Pulled },
    /// A selection's text, the answer to `lines`. This window never asks.
    Text {
        #[allow(dead_code)]
        text: String,
    },
}

/// `term_pull`'s answer (`zerocode_pty::PulledScreens`, which only
/// serialises): one entry per shell that owed frames.
#[derive(Debug, Deserialize)]
pub struct Pulled {
    pub screens: Vec<PulledScreen>,
    #[allow(dead_code)]
    missing: IgnoredAny,
}

#[derive(Debug, Deserialize)]
pub struct PulledScreen {
    #[allow(dead_code)]
    term: IgnoredAny,
    /// Oldest first.
    pub frames: Vec<GridDelta>,
}

/// One line from the shell, its newline already taken off.
pub fn parse(line: &str) -> Result<FromShell, String> {
    serde_json::from_str(line).map_err(|error| error.to_string())
}

/// The line that asks for frames.
pub fn pull_line(resync: bool) -> &'static str {
    if resync { PULL_RESYNC } else { PULL }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pull_line_asks_for_everything_only_when_told() {
        assert_eq!(pull_line(true), r#"{"type":"pull","resync":true}"#);
        assert_eq!(pull_line(false), r#"{"type":"pull"}"#);
    }

    #[test]
    fn an_unknown_line_is_an_error_not_a_message() {
        assert!(parse(r#"{"type":"closed"}"#).is_err());
        assert!(parse("not json").is_err());
    }
}
