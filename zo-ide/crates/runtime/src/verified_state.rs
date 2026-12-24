//! The open turn's verified-state ledger — what the harness ITSELF observed
//! about this turn's checks, for the line that says which of them passed after
//! the last edit.
//!
//! ## What this ledger claims, and what it refuses to claim
//!
//! It records exactly two runtime-owned IO facts, in order:
//!
//! 1. a check-shaped `bash` call ran to completion with exit 0 (the executor
//!    recorded the exit — not a model claim about it), and
//! 2. a later `edit_file`/`write_file` succeeded on some path.
//!
//! It deliberately does NOT claim to know which files a check *covers*. That
//! mapping is unknowable to the harness (a `cargo test -p runtime` covers
//! files no argument names), and a harness that guessed it would produce
//! confident nonsense — the failure mode the whole attestation discipline
//! exists to prevent. So a check counts until any later edit, whatever it
//! touched.
//!
//! ## Recorded in real time, not at turn end
//!
//! Every fact is folded in the moment the tool result settles
//! ([`VerifiedStateLedger::record_event`]), not when the turn completes: the
//! turn's own receipt reads the ledger before that, and must know about the
//! edit the turn has just made.

/// One ordered fact the conversation layer hands to the ledger. The classifier
/// that decides what qualifies lives in `conversation::verified_state`, on the
/// turn loop's one definition of "is this a check?".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifiedStateEvent {
    /// A check-shaped bash command that exited 0 in the foreground. Already
    /// capped in length by the producer.
    GreenCheck(String),
    /// A successful `edit_file`/`write_file` target path, as the tool reported it.
    Edit(String),
}

/// The open turn's green checks, as far as they ran after its last edit.
#[derive(Debug, Default)]
pub struct VerifiedStateLedger {
    /// Whether the open turn has edited a file. Until it has, a check has
    /// nothing to vouch for and is not kept.
    edited: bool,
    /// Checks that ran green after the last edit, oldest first, each command
    /// once.
    checks: Vec<String>,
}

impl VerifiedStateLedger {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Fold ONE settled tool result's fact into the ledger, at the moment the
    /// executor settled it. Arrival order is load-bearing: an edit takes away
    /// the checks before it. An empty command or path is ignored.
    pub fn record_event(&mut self, event: &VerifiedStateEvent) {
        match event {
            VerifiedStateEvent::GreenCheck(command) => {
                let command = command.trim();
                if self.edited && !command.is_empty() {
                    self.checks.retain(|check| check != command);
                    self.checks.push(command.to_string());
                }
            }
            VerifiedStateEvent::Edit(path) => {
                if !path.trim().is_empty() {
                    self.edited = true;
                    self.checks.clear();
                }
            }
        }
    }

    /// Close the current turn: the next one starts with nothing.
    pub fn note_turn_boundary(&mut self) {
        *self = Self::default();
    }

    /// Checks that ran green in the open turn AFTER its last edit — the
    /// receipt's evidence half, oldest first. Empty when the turn edited
    /// nothing (a check with nothing to vouch for is not a receipt).
    #[must_use]
    pub fn receipt_checks_this_turn(&self) -> Vec<&str> {
        self.checks.iter().map(String::as_str).collect()
    }
}

/// One display line for a possibly multi-line command (heredoc check scripts are
/// routinely 1.9k chars): the first line, marked so the model can tell a
/// truncation from a one-liner rather than mistaking a prefix for the whole
/// command.
#[must_use]
pub fn first_line(command: &str) -> String {
    let mut lines = command.lines();
    let head = lines.next().unwrap_or_default().trim_end();
    if lines.next().is_some() {
        format!("{head} …")
    } else {
        head.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{VerifiedStateEvent, VerifiedStateLedger};

    /// A check that ran green after this turn's last edit is its receipt, once
    /// however often it ran; an edit after the check voids it, and the next
    /// turn starts with nothing.
    #[test]
    fn the_open_turn_knows_its_receipt() {
        let mut ledger = VerifiedStateLedger::new();
        ledger.record_event(&VerifiedStateEvent::GreenCheck("cargo build".into()));
        ledger.record_event(&VerifiedStateEvent::Edit("/ws/a.rs".into()));
        ledger.record_event(&VerifiedStateEvent::Edit("/ws/b.rs".into()));
        assert!(ledger.receipt_checks_this_turn().is_empty());
        for command in ["cargo test", "cargo clippy", "cargo test"] {
            ledger.record_event(&VerifiedStateEvent::GreenCheck(command.into()));
        }
        assert_eq!(ledger.receipt_checks_this_turn(), vec!["cargo clippy", "cargo test"]);
        ledger.record_event(&VerifiedStateEvent::Edit("/ws/c.rs".into()));
        assert!(ledger.receipt_checks_this_turn().is_empty(), "an edit after the check voids it");
        ledger.record_event(&VerifiedStateEvent::GreenCheck("cargo test".into()));
        ledger.note_turn_boundary();
        assert!(ledger.receipt_checks_this_turn().is_empty(), "the last turn's check is not this turn's");
        ledger.record_event(&VerifiedStateEvent::GreenCheck("just gate".into()));
        assert!(ledger.receipt_checks_this_turn().is_empty(), "a check with no edit this turn receipts nothing");
    }
}
