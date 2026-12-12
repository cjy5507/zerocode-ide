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

    pub fn record(&mut self, summary: &runtime::TurnSummary) -> Result<(), String> {
        self.used_turns = self.used_turns.saturating_add(summary.iterations);
        self.used_output_tokens = self.used_output_tokens.saturating_add(summary.turn_output_tokens);
        let failure = if let Some(kind) = summary.budget_exhausted {
            Some(format!("runtime budget exhausted: {kind:?}"))
        } else if self.max_turns.is_some_and(|max| self.used_turns > max) {
            Some("invocation turn budget exhausted".to_string())
        } else if self.max_output_tokens.is_some_and(|max| self.used_output_tokens > max) {
            Some("invocation output-token budget exhausted".to_string())
        } else { None };
        if let Some(failure) = failure { self.failure = Some(failure.clone()); self.blocked = Some(failure.clone()); return Err(failure); }
        Ok(())
    }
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
    use super::Invocation;
    use crate::session::stream::{tests::test_summary, TurnAborted};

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
}
