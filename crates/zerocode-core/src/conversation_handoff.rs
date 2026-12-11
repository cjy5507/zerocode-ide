//! Provider-agnostic conversation handoff bundling for mid-chat agent switching.
//!
//! Normalizes recent turns from any wire session into a bounded, chronologically
//! ordered prompt without hardcoding provider names or allocating per-character
//! buffers during UTF-8 truncation.

use std::borrow::Cow;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

/// Speaker role for a normalized handoff turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffRole {
    User,
    Assistant,
    System,
}

impl HandoffRole {
    const fn header_line(self) -> &'static str {
        match self {
            Self::User => "[User]\n",
            Self::Assistant => "[Assistant]\n",
            Self::System => "[System]\n",
        }
    }
}

/// A single borrowed or owned turn to consider for a handoff prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffTurn<'a> {
    pub role: HandoffRole,
    #[serde(borrow)]
    pub text: Cow<'a, str>,
}

/// Byte and turn limits governing handoff bundle construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffPolicy {
    pub max_turns: usize,
    pub max_total_bytes: usize,
    pub max_turn_bytes: usize,
}

impl HandoffPolicy {
    /// Default maximum number of recent non-empty turns retained.
    pub const DEFAULT_MAX_TURNS: usize = 24;
    /// Default maximum total UTF-8 byte budget for the formatted turn bodies.
    pub const DEFAULT_MAX_TOTAL_BYTES: usize = 16_384;
    /// Default maximum UTF-8 byte budget for a single turn's body.
    pub const DEFAULT_MAX_TURN_BYTES: usize = 2_048;
    /// Reserved byte headroom for the structured handoff header and omission note.
    pub const PROMPT_HEADROOM_BYTES: usize = 512;
    /// Suffix appended when a turn is truncated to fit its byte budget.
    pub const TRUNCATION_MARKER: &str = "\n...[truncated]";
}

impl Default for HandoffPolicy {
    fn default() -> Self {
        Self {
            max_turns: Self::DEFAULT_MAX_TURNS,
            max_total_bytes: Self::DEFAULT_MAX_TOTAL_BYTES,
            max_turn_bytes: Self::DEFAULT_MAX_TURN_BYTES,
        }
    }
}

/// Normalized prompt bundle produced for the destination agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffBundle {
    pub prompt: String,
    pub included_turns: usize,
    pub dropped_turns: usize,
    pub truncated: bool,
}

/// Rejection reasons when building a handoff bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffError {
    EmptyFromAgent,
    EmptyToAgent,
}

impl std::fmt::Display for HandoffError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyFromAgent => f.write_str("source agent id cannot be empty"),
            Self::EmptyToAgent => f.write_str("target agent id cannot be empty"),
        }
    }
}

impl std::error::Error for HandoffError {}

struct SelectedTurn<'a> {
    role: HandoffRole,
    slice: &'a str,
    append_marker: bool,
}

impl<'a> SelectedTurn<'a> {
    fn fit(role: HandoffRole, text: &'a str, max_bytes: usize) -> (Self, bool) {
        if text.len() <= max_bytes {
            return (
                Self {
                    role,
                    slice: text,
                    append_marker: false,
                },
                false,
            );
        }
        let marker_len = HandoffPolicy::TRUNCATION_MARKER.len();
        if max_bytes > marker_len {
            let cut = text.floor_char_boundary(max_bytes - marker_len);
            (
                Self {
                    role,
                    slice: &text[..cut],
                    append_marker: true,
                },
                true,
            )
        } else {
            let cut = text.floor_char_boundary(max_bytes);
            (
                Self {
                    role,
                    slice: &text[..cut],
                    append_marker: false,
                },
                cut < text.len(),
            )
        }
    }

    fn rendered_len(&self) -> usize {
        self.role.header_line().len()
            + self.slice.len()
            + if self.append_marker {
                HandoffPolicy::TRUNCATION_MARKER.len()
            } else {
                0
            }
    }
}

/// Build a bounded, chronologically ordered handoff prompt from `from_agent` to `to_agent`.
///
/// Filters blank/whitespace-only turns, retains the most recent turns that fit
/// within `policy.max_turns` and `policy.max_total_bytes`, and truncates any
/// oversized turn cleanly on UTF-8 character boundaries.
pub fn build_handoff_bundle(
    from_agent: &str,
    to_agent: &str,
    turns: &[HandoffTurn<'_>],
    policy: &HandoffPolicy,
) -> Result<HandoffBundle, HandoffError> {
    let from_agent = from_agent.trim();
    if from_agent.is_empty() {
        return Err(HandoffError::EmptyFromAgent);
    }
    let to_agent = to_agent.trim();
    if to_agent.is_empty() {
        return Err(HandoffError::EmptyToAgent);
    }

    let non_empty: Vec<(HandoffRole, &str)> = turns
        .iter()
        .filter_map(|turn| {
            let trimmed = turn.text.trim();
            (!trimmed.is_empty()).then_some((turn.role, trimmed))
        })
        .collect();

    let mut selected: Vec<SelectedTurn<'_>> =
        Vec::with_capacity(non_empty.len().min(policy.max_turns));
    let mut used_bytes = 0usize;
    let mut truncated = false;

    if policy.max_turns > 0 && policy.max_total_bytes > 0 {
        for &(role, text) in non_empty.iter().rev() {
            if selected.len() >= policy.max_turns {
                break;
            }
            let sep_len = if selected.is_empty() { 0 } else { 2 };
            let (candidate, turn_truncated) = SelectedTurn::fit(role, text, policy.max_turn_bytes);
            let needed = sep_len + candidate.rendered_len();
            if used_bytes + needed <= policy.max_total_bytes {
                used_bytes += needed;
                truncated |= turn_truncated;
                selected.push(candidate);
            } else if selected.is_empty() {
                let header_len = role.header_line().len();
                if policy.max_total_bytes > header_len {
                    let body_budget =
                        (policy.max_total_bytes - header_len).min(policy.max_turn_bytes);
                    let (clamped, clamped_truncated) = SelectedTurn::fit(role, text, body_budget);
                    used_bytes = clamped.rendered_len();
                    truncated |= clamped_truncated;
                    selected.push(clamped);
                }
                break;
            } else {
                break;
            }
        }
    }

    selected.reverse();
    let included_turns = selected.len();
    let dropped_turns = non_empty.len().saturating_sub(included_turns);

    let header_estimate = 128 + from_agent.len() + to_agent.len();
    let estimated = header_estimate + used_bytes;
    let mut prompt = String::with_capacity(
        estimated.min(
            policy
                .max_total_bytes
                .saturating_add(HandoffPolicy::PROMPT_HEADROOM_BYTES),
        ),
    );

    let _ = writeln!(
        prompt,
        "Conversation handoff from `{from_agent}` to `{to_agent}`.\nContinue seamlessly from the prior conversation context below."
    );
    if dropped_turns > 0 {
        let _ = writeln!(
            prompt,
            "Omitted {dropped_turns} earlier turn(s) due to handoff context budget."
        );
    }
    prompt.push('\n');

    if selected.is_empty() {
        prompt.push_str("(No prior conversation turns.)");
    } else {
        for (index, turn) in selected.iter().enumerate() {
            if index > 0 {
                prompt.push_str("\n\n");
            }
            prompt.push_str(turn.role.header_line());
            prompt.push_str(turn.slice);
            if turn.append_marker {
                prompt.push_str(HandoffPolicy::TRUNCATION_MARKER);
            }
        }
    }

    Ok(HandoffBundle {
        prompt,
        included_turns,
        dropped_turns,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(role: HandoffRole, text: &str) -> HandoffTurn<'_> {
        HandoffTurn {
            role,
            text: Cow::Borrowed(text),
        }
    }

    #[test]
    fn preserves_multi_turn_chronological_order() {
        let turns = [
            turn(HandoffRole::User, "First user ask"),
            turn(HandoffRole::Assistant, "First assistant answer"),
            turn(HandoffRole::System, "Workspace switched to feature branch"),
            turn(HandoffRole::User, "Second user follow-up"),
        ];

        let bundle =
            build_handoff_bundle("claude", "codex", &turns, &HandoffPolicy::default()).unwrap();

        assert_eq!(bundle.included_turns, 4);
        assert_eq!(bundle.dropped_turns, 0);
        assert!(!bundle.truncated);
        assert!(bundle.prompt.contains("from `claude` to `codex`"));

        let p1 = bundle.prompt.find("First user ask").unwrap();
        let p2 = bundle.prompt.find("First assistant answer").unwrap();
        let p3 = bundle
            .prompt
            .find("Workspace switched to feature branch")
            .unwrap();
        let p4 = bundle.prompt.find("Second user follow-up").unwrap();
        assert!(p1 < p2 && p2 < p3 && p3 < p4);
    }

    #[test]
    fn truncates_utf8_hangul_and_emoji_on_char_boundaries() {
        let hangul = "가나다라마바사아자차카타파하".repeat(12);
        let emoji = "🚀🔥✅🧪🦀".repeat(20);
        let mixed = format!("{hangul} {emoji}");
        let turns = [turn(HandoffRole::Assistant, &mixed)];
        let policy = HandoffPolicy {
            max_turns: 4,
            max_total_bytes: 512,
            max_turn_bytes: 64,
        };

        let bundle = build_handoff_bundle("gemini", "claude", &turns, &policy).unwrap();

        assert_eq!(bundle.included_turns, 1);
        assert_eq!(bundle.dropped_turns, 0);
        assert!(bundle.truncated);
        assert!(bundle.prompt.contains(HandoffPolicy::TRUNCATION_MARKER));

        let body_start = bundle.prompt.find("[Assistant]\n").unwrap() + "[Assistant]\n".len();
        let body = &bundle.prompt[body_start..];
        assert!(body.len() <= policy.max_turn_bytes);
        assert!(std::str::from_utf8(body.as_bytes()).is_ok());

        let emoji_only = [turn(HandoffRole::User, &emoji)];
        let tiny_policy = HandoffPolicy {
            max_turns: 4,
            max_total_bytes: 64,
            max_turn_bytes: 11,
        };
        let tiny = build_handoff_bundle("codex", "zo", &emoji_only, &tiny_policy).unwrap();
        assert!(tiny.truncated);
        let tiny_start = tiny.prompt.find("[User]\n").unwrap() + "[User]\n".len();
        assert!(tiny.prompt[tiny_start..].len() <= 11);
    }

    #[test]
    fn filters_empty_and_whitespace_only_turns() {
        let turns = [
            turn(HandoffRole::User, ""),
            turn(HandoffRole::Assistant, "   \n\t  "),
            turn(HandoffRole::User, "  Actual question  "),
            turn(HandoffRole::System, "\n"),
        ];

        let bundle =
            build_handoff_bundle("claude", "gemini", &turns, &HandoffPolicy::default()).unwrap();

        assert_eq!(bundle.included_turns, 1);
        assert_eq!(bundle.dropped_turns, 0);
        assert!(!bundle.truncated);
        assert!(bundle.prompt.contains("[User]\nActual question"));
        assert!(!bundle.prompt.contains("[Assistant]"));
        assert!(!bundle.prompt.contains("[System]"));
    }

    #[test]
    fn enforces_turn_and_byte_budgets_and_counts_drops() {
        let turns = [
            turn(HandoffRole::User, "turn-1-oldest"),
            turn(HandoffRole::Assistant, "turn-2-older"),
            turn(HandoffRole::User, "turn-3-recent"),
            turn(HandoffRole::Assistant, "turn-4-newest"),
        ];

        let turn_capped = HandoffPolicy {
            max_turns: 2,
            max_total_bytes: 4_096,
            max_turn_bytes: 512,
        };
        let by_count = build_handoff_bundle("codex", "claude", &turns, &turn_capped).unwrap();
        assert_eq!(by_count.included_turns, 2);
        assert_eq!(by_count.dropped_turns, 2);
        assert!(by_count.prompt.contains("Omitted 2 earlier turn(s)"));
        assert!(!by_count.prompt.contains("turn-1-oldest"));
        assert!(!by_count.prompt.contains("turn-2-older"));
        let p3 = by_count.prompt.find("turn-3-recent").unwrap();
        let p4 = by_count.prompt.find("turn-4-newest").unwrap();
        assert!(p3 < p4);

        let byte_capped = HandoffPolicy {
            max_turns: 10,
            max_total_bytes: 36,
            max_turn_bytes: 512,
        };
        let by_bytes = build_handoff_bundle("codex", "claude", &turns, &byte_capped).unwrap();
        assert_eq!(by_bytes.included_turns, 1);
        assert_eq!(by_bytes.dropped_turns, 3);
        assert!(by_bytes.prompt.contains("turn-4-newest"));
        assert!(!by_bytes.prompt.contains("turn-3-recent"));
    }

    #[test]
    fn handles_zero_turns_gracefully() {
        let bundle =
            build_handoff_bundle("claude", "codex", &[], &HandoffPolicy::default()).unwrap();

        assert_eq!(bundle.included_turns, 0);
        assert_eq!(bundle.dropped_turns, 0);
        assert!(!bundle.truncated);
        assert!(bundle.prompt.contains("from `claude` to `codex`"));
        assert!(bundle.prompt.contains("(No prior conversation turns.)"));
    }

    #[test]
    fn rejects_empty_or_whitespace_agent_ids() {
        let turns = [turn(HandoffRole::User, "hello")];
        let policy = HandoffPolicy::default();

        assert_eq!(
            build_handoff_bundle("", "codex", &turns, &policy),
            Err(HandoffError::EmptyFromAgent)
        );
        assert_eq!(
            build_handoff_bundle("   ", "codex", &turns, &policy),
            Err(HandoffError::EmptyFromAgent)
        );
        assert_eq!(
            build_handoff_bundle("claude", "", &turns, &policy),
            Err(HandoffError::EmptyToAgent)
        );
        assert_eq!(
            build_handoff_bundle("claude", "\t\n", &turns, &policy),
            Err(HandoffError::EmptyToAgent)
        );
    }
}
