//! The completion claim seat is asked by the core's functions (t-11349:
//! `zerocode_core::jev::claim`). The window finds a turn's claims, builds the
//! one request, reads its reply, comes to a verdict and grades it by them; zo
//! asks no completion claim since t-146106. The window keeps no rule of its
//! own — a function spelled a second time there is a red here.

use crate::support::strip_rust_comments;

const WINDOW: &str = include_str!("../../src/pane_guard.rs");

/// A source's shipped part: what comes before its test module.
fn shipped(text: &'static str) -> String {
    let code = text
        .split("\n#[cfg(test)]\nmod tests")
        .next()
        .unwrap_or(text);
    strip_rust_comments(code)
}

#[test]
fn a_window_pane_asks_and_grades_the_claim_seat_by_the_cores_functions() {
    let window = shipped(WINDOW);
    for function in [
        "scan",
        "questions",
        "read_choices",
        "code_verdicts",
        "answered_verdict",
        "turn_verdict",
        "compared",
        "next_person_failed",
    ] {
        assert!(
            window.contains(&format!("claim::{function}(")),
            "a window pane does not call the core's {function}"
        );
    }
    // The window grades a turn by the one label the core writes.
    assert!(window.contains("self.waiting.label(at)"));
    // It keeps no rule itself: the words a failed turn opens with, the
    // patterns a claim is read by and the check commands live in the core.
    for own in [
        "didn't work",
        "안 됐다",
        "Regex::new",
        "EXEC_CHECK_COMMAND_MARKERS",
    ] {
        assert!(!window.contains(own), "{own} spelled outside the core");
    }
}
