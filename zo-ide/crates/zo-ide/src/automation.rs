//! Per-invocation input, output, and runtime limits. No global defaults change.
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Default)]
pub struct Invocation {
    pub prompt: Option<String>,
    pub schema: Option<Arc<OutputSchema>>,
    /// Provider iterations across foreground turns; helpers have independent accounting.
    pub max_turns: Option<usize>,
    pub max_output_tokens: Option<u32>,
    pub additional_roots: Vec<PathBuf>,
    pub review: bool,
    pub used_turns: usize,
    pub used_output_tokens: u32,
    /// Last turn status controls the process result without blocking recovery.
    pub failure: Option<String>,
    /// Only constraints that must stop this invocation block another prompt.
    pub blocked: Option<String>,
}

pub struct OutputSchema {
    validator: jsonschema::Validator,
    raw: String,
}

struct NoRetrieval;
impl jsonschema::Retrieve for NoRetrieval {
    fn retrieve(&self, _: &jsonschema::Uri<String>) -> Result<serde_json::Value, Box<dyn std::error::Error + Send + Sync>> {
        Err("external JSON Schema references are disabled; use references within this schema".into())
    }
}

impl OutputSchema {
    pub fn load(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path).map_err(|e| format!("cannot read output schema {}: {e}", path.display()))?;
        let schema: serde_json::Value = serde_json::from_str(&raw).map_err(|e| format!("invalid output schema JSON: {e}"))?;
        let validator = jsonschema::options().with_retriever(NoRetrieval).build(&schema)
            .map_err(|e| format!("invalid output schema: {e}"))?;
        Ok(Self { validator, raw })
    }

    #[must_use]
    pub fn instruction(&self, input: &str) -> String {
        format!("{input}\n\nReturn your final answer as a single JSON value, without Markdown fences, satisfying this JSON Schema:\n{}", self.raw)
    }

    pub fn validate(&self, answer: &str) -> Result<(), String> {
        let value: serde_json::Value = serde_json::from_str(answer).map_err(|e| format!("final output is not JSON: {e}"))?;
        self.validator.validate(&value).map_err(|e| format!("final output does not match output schema at {}: {e}", e.instance_path))
    }
}

impl Invocation {
    pub fn check_remaining(&self) -> Result<(), String> {
        if let Some(failure) = &self.blocked { return Err(failure.clone()); }
        if self.max_turns.is_some_and(|max| self.used_turns >= max) { return Err("invocation turn budget exhausted".into()); }
        if self.max_output_tokens.is_some_and(|max| self.used_output_tokens >= max) { return Err("invocation output-token budget exhausted".into()); }
        Ok(())
    }

    pub fn observe_turn(&mut self, outcome: &Result<runtime::TurnSummary, String>) {
        match outcome {
            Ok(_) => self.observe_completed(),
            Err(error) => self.observe_failure(error),
        }
    }

    pub(crate) fn observe_turn_outcome(
        &mut self,
        outcome: Result<(), &crate::session::stream::TurnAborted>,
    ) {
        match outcome {
            Ok(()) => self.observe_completed(),
            Err(crate::session::stream::TurnAborted::UserCancelled) => {}
            Err(crate::session::stream::TurnAborted::Failed(error)) => self.observe_failure(error),
        }
    }

    fn observe_completed(&mut self) {
        self.failure = None;
    }

    fn observe_failure(&mut self, error: &str) {
        self.failure = Some(error.to_owned());
        if self.max_turns.is_some()
            || self.max_output_tokens.is_some()
            || self.schema.is_some()
            || self.review
        {
            self.blocked = Some(error.to_owned());
        }
    }

    pub fn record_usage(&mut self, turns: usize, output_tokens: u32) {
        self.used_turns = self.used_turns.saturating_add(turns);
        self.used_output_tokens = self.used_output_tokens.saturating_add(output_tokens);
    }

    pub fn record(&mut self, summary: &runtime::TurnSummary) -> Result<(), String> {
        self.record_usage(summary.iterations, summary.turn_output_tokens);
        let failure = if let Some(kind) = summary.budget_exhausted {
            Some(format!("runtime budget exhausted: {kind:?}"))
        } else if self.max_turns.is_some_and(|max| self.used_turns > max) {
            Some("invocation turn budget exhausted".to_string())
        } else if self.max_output_tokens.is_some_and(|max| self.used_output_tokens > max) {
            Some("invocation output-token budget exhausted".to_string())
        } else { None };
        if let Some(failure) = failure { self.failure = Some(failure.clone()); return Err(failure); }
        Ok(())
    }
}

/// Extract the final assistant message's concatenated text blocks using the
/// exact rule output-schema validation applies to a completed turn.
#[must_use]
pub fn final_assistant_text(summary: &runtime::TurnSummary) -> String {
    summary
        .assistant_messages
        .last()
        .map_or_else(String::new, |message| {
            message
                .blocks
                .iter()
                .filter_map(|block| match block {
                    core_types::ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect()
        })
}

pub fn canonical_roots(cwd: &Path, roots: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut canonical = Vec::new();
    for path in roots {
        let path = if path.is_absolute() { path.clone() } else { cwd.join(path) };
        let path = path.canonicalize().map_err(|e| format!("cannot open --add-dir {}: {e}", path.display()))?;
        if !path.is_dir() { return Err(format!("--add-dir {} is not a directory", path.display())); }
        if !canonical.contains(&path) { canonical.push(path); }
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use runtime::BudgetExhausted;

    use super::{Invocation, OutputSchema};
    use crate::session::stream::{tests::test_summary, TurnAborted};

    const ALL_BUDGET_KINDS: [BudgetExhausted; 7] = [
        BudgetExhausted::Iterations,
        BudgetExhausted::Deadline,
        BudgetExhausted::ToolCalls,
        BudgetExhausted::OutputTokens,
        BudgetExhausted::InputTokens,
        BudgetExhausted::VerificationTreadmill,
        BudgetExhausted::ToolRepetition,
    ];

    fn summary_with_budget(
        iterations: usize,
        turn_output_tokens: u32,
        budget_exhausted: Option<BudgetExhausted>,
    ) -> runtime::TurnSummary {
        let mut summary = test_summary(turn_output_tokens);
        summary.iterations = iterations;
        summary.budget_exhausted = budget_exhausted;
        summary
    }

    fn record_and_observe(
        invocation: &mut Invocation,
        summary: &runtime::TurnSummary,
    ) -> Result<(), TurnAborted> {
        let outcome = invocation.record(summary).map_err(TurnAborted::Failed);
        invocation.observe_turn_outcome(outcome.as_ref().copied());
        outcome
    }

    fn sample_output_schema() -> Arc<OutputSchema> {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("schema.json");
        std::fs::write(&path, r#"{"type":"object"}"#).expect("write schema");
        Arc::new(OutputSchema::load(&path).expect("load schema"))
    }

    #[test]
    fn user_cancel_leaves_failure_and_blocked_unchanged_unlike_real_failure() {
        let mut constrained = Invocation {
            max_turns: Some(3),
            ..Default::default()
        };
        constrained.observe_turn_outcome(Err(&TurnAborted::UserCancelled));
        assert_eq!((constrained.failure.as_deref(), constrained.blocked.as_deref()), (None, None));
        assert!(constrained.check_remaining().is_ok());

        constrained.failure = Some("prior error".into());
        constrained.observe_turn_outcome(Err(&TurnAborted::UserCancelled));
        assert_eq!(constrained.failure.as_deref(), Some("prior error"));
        assert_eq!(constrained.blocked.as_deref(), None);

        constrained.observe_turn_outcome(Err(&TurnAborted::Failed("provider 500".into())));
        assert_eq!(constrained.failure.as_deref(), Some("provider 500"));
        assert_eq!(constrained.blocked.as_deref(), Some("provider 500"));

        constrained.observe_turn_outcome(Err(&TurnAborted::UserCancelled));
        assert_eq!(constrained.failure.as_deref(), Some("provider 500"));
        assert_eq!(constrained.blocked.as_deref(), Some("provider 500"));

        constrained.observe_turn_outcome(Ok(()));
        assert_eq!(constrained.failure, None);
        assert_eq!(constrained.blocked.as_deref(), Some("provider 500"));
    }

    #[test]
    fn legacy_observe_turn_string_api_keeps_existing_contract() {
        let mut invocation = Invocation {
            review: true,
            ..Default::default()
        };
        invocation.observe_turn(&Err("boom".into()));
        assert_eq!(invocation.failure.as_deref(), Some("boom"));
        assert_eq!(invocation.blocked.as_deref(), Some("boom"));
        invocation.observe_turn(&Ok(test_summary(2)));
        assert_eq!(invocation.failure, None);
        assert_eq!(invocation.blocked.as_deref(), Some("boom"));
    }

    #[test]
    fn unconstrained_budget_exhausted_allows_followup_and_clears_failure_after_success() {
        for kind in ALL_BUDGET_KINDS {
            let mut invocation = Invocation::default();
            let expected = format!("runtime budget exhausted: {kind:?}");
            let exhausted = summary_with_budget(2, 15, Some(kind));

            let err = record_and_observe(&mut invocation, &exhausted)
                .expect_err("budget exhaustion reports turn failure");
            assert_eq!(err, TurnAborted::Failed(expected.clone()));
            assert_eq!((invocation.used_turns, invocation.used_output_tokens), (2, 15));
            assert_eq!(invocation.failure.as_deref(), Some(expected.as_str()));
            assert_eq!(invocation.blocked, None);
            assert!(
                invocation.check_remaining().is_ok(),
                "unconstrained conversation must allow next input after {kind:?}"
            );

            let followup = summary_with_budget(1, 5, None);
            record_and_observe(&mut invocation, &followup).expect("follow-up turn succeeds");
            assert_eq!((invocation.used_turns, invocation.used_output_tokens), (3, 20));
            assert_eq!(invocation.failure, None);
            assert_eq!(invocation.blocked, None);
            assert!(invocation.check_remaining().is_ok());
        }
    }

    #[test]
    fn explicit_constraints_still_block_after_budget_exhausted() {
        let schema = sample_output_schema();
        for kind in ALL_BUDGET_KINDS {
            let expected = format!("runtime budget exhausted: {kind:?}");
            let exhausted = summary_with_budget(2, 15, Some(kind));
            let cases = [
                (
                    "max_turns",
                    Invocation {
                        max_turns: Some(5),
                        ..Default::default()
                    },
                ),
                (
                    "max_output_tokens",
                    Invocation {
                        max_output_tokens: Some(100),
                        ..Default::default()
                    },
                ),
                (
                    "review",
                    Invocation {
                        review: true,
                        ..Default::default()
                    },
                ),
                (
                    "schema",
                    Invocation {
                        schema: Some(Arc::clone(&schema)),
                        ..Default::default()
                    },
                ),
            ];
            for (label, mut invocation) in cases {
                let err = record_and_observe(&mut invocation, &exhausted)
                    .expect_err("constrained invocation reports budget exhaustion");
                assert_eq!(err, TurnAborted::Failed(expected.clone()), "{label} ({kind:?})");
                assert_eq!(
                    invocation.failure.as_deref(),
                    Some(expected.as_str()),
                    "{label} ({kind:?})"
                );
                assert_eq!(
                    invocation.blocked.as_deref(),
                    Some(expected.as_str()),
                    "{label} ({kind:?})"
                );
                assert_eq!(
                    invocation.check_remaining(),
                    Err(expected.clone()),
                    "{label} ({kind:?})"
                );
            }
        }
    }

    #[test]
    fn invocation_budget_limits_still_block_after_exceeding_max() {
        let cases = [
            (
                "max_turns",
                Invocation {
                    max_turns: Some(2),
                    ..Default::default()
                },
                summary_with_budget(3, 10, None),
                "invocation turn budget exhausted",
            ),
            (
                "max_output_tokens",
                Invocation {
                    max_output_tokens: Some(10),
                    ..Default::default()
                },
                summary_with_budget(1, 15, None),
                "invocation output-token budget exhausted",
            ),
        ];
        for (label, mut invocation, summary, expected) in cases {
            let err = record_and_observe(&mut invocation, &summary)
                .expect_err("exceeding invocation limit fails");
            assert_eq!(err, TurnAborted::Failed(expected.to_string()), "{label}");
            assert_eq!(invocation.failure.as_deref(), Some(expected), "{label}");
            assert_eq!(invocation.blocked.as_deref(), Some(expected), "{label}");
            assert_eq!(
                invocation.check_remaining(),
                Err(expected.to_string()),
                "{label}"
            );
        }
    }

    #[test]
    fn already_blocked_unconstrained_invocation_stays_blocked_on_budget_exhausted() {
        for kind in ALL_BUDGET_KINDS {
            let mut invocation = Invocation {
                blocked: Some("prior block".to_string()),
                ..Default::default()
            };
            let expected = format!("runtime budget exhausted: {kind:?}");
            let exhausted = summary_with_budget(1, 5, Some(kind));
            let err = record_and_observe(&mut invocation, &exhausted)
                .expect_err("budget exhaustion reports turn failure");
            assert_eq!(err, TurnAborted::Failed(expected.clone()));
            assert_eq!(invocation.failure.as_deref(), Some(expected.as_str()));
            assert_eq!(invocation.blocked.as_deref(), Some("prior block"));
            assert_eq!(invocation.check_remaining(), Err("prior block".to_string()));
        }
    }

    #[test]
    fn record_usage_accumulates_with_saturation_and_gates_only_explicit_limits() {
        let mut turns_limited = Invocation {
            max_turns: Some(1),
            ..Default::default()
        };
        turns_limited.record_usage(1, 0);
        turns_limited.observe_turn_outcome(Err(&TurnAborted::UserCancelled));
        assert_eq!((turns_limited.failure.as_deref(), turns_limited.blocked.as_deref()), (None, None));
        assert_eq!(
            turns_limited.check_remaining(),
            Err("invocation turn budget exhausted".to_string())
        );

        let mut tokens_limited = Invocation {
            max_output_tokens: Some(4),
            ..Default::default()
        };
        tokens_limited.record_usage(0, 4);
        tokens_limited.observe_turn_outcome(Err(&TurnAborted::UserCancelled));
        assert_eq!((tokens_limited.failure.as_deref(), tokens_limited.blocked.as_deref()), (None, None));
        assert_eq!(
            tokens_limited.check_remaining(),
            Err("invocation output-token budget exhausted".to_string())
        );

        let mut unconstrained = Invocation {
            used_turns: usize::MAX,
            used_output_tokens: u32::MAX,
            ..Default::default()
        };
        unconstrained.record_usage(2, 10);
        unconstrained.observe_turn_outcome(Err(&TurnAborted::UserCancelled));
        assert_eq!((unconstrained.used_turns, unconstrained.used_output_tokens), (usize::MAX, u32::MAX));
        assert_eq!((unconstrained.failure.as_deref(), unconstrained.blocked.as_deref()), (None, None));
        assert!(unconstrained.check_remaining().is_ok());
    }

    #[test]
    fn final_assistant_text_joins_split_text_blocks_of_last_message_only() {
        use core_types::{ContentBlock, ConversationMessage};

        let empty = test_summary(0);
        assert_eq!(super::final_assistant_text(&empty), "");

        let mut split = test_summary(8);
        split.assistant_messages = vec![
            ConversationMessage::assistant(vec![
                ContentBlock::Text { text: "tool preamble".into() },
                ContentBlock::ToolUse {
                    id: "toolu_1".into(),
                    name: "read_file".into(),
                    input: "{}".into(),
                },
            ]),
            ConversationMessage::assistant(vec![
                ContentBlock::Text { text: r#"{"count":"#.into() },
                ContentBlock::Thinking {
                    thinking: "internal".into(),
                    signature: String::new(),
                },
                ContentBlock::Text { text: "2}".into() },
            ]),
        ];
        let answer = super::final_assistant_text(&split);
        assert_eq!(answer, r#"{"count":2}"#);
        let schema = sample_output_schema();
        assert!(schema.validate(&answer).is_ok());

        let mut tool_only_final = test_summary(4);
        tool_only_final.assistant_messages = vec![
            ConversationMessage::assistant(vec![ContentBlock::Text { text: "earlier preamble".into() }]),
            ConversationMessage::assistant(vec![ContentBlock::ToolUse {
                id: "toolu_2".into(),
                name: "read_file".into(),
                input: "{}".into(),
            }]),
        ];
        assert_eq!(super::final_assistant_text(&tool_only_final), "");
    }
}
