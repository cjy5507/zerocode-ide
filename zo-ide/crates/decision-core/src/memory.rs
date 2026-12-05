//! Shared, IO-free memory primitives (`LessonKind` and evidence citation parsing).

use serde::{Deserialize, Serialize};

/// The category of a distilled lesson, preserved for slug prefix parsing and
/// metadata classification of existing memory entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LessonKind {
    /// A stable user/project preference (style, format, workflow choice).
    Preference,
    /// A hard-won gotcha or recurring failure mode to avoid.
    Gotcha,
    /// An effective workflow or approach worth repeating.
    Workflow,
    /// A durable project constraint or invariant.
    Constraint,
}

impl LessonKind {
    /// Lowercase token used on slug prefixes and JSON boundaries.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Preference => "preference",
            Self::Gotcha => "gotcha",
            Self::Workflow => "workflow",
            Self::Constraint => "constraint",
        }
    }
}

impl std::fmt::Display for LessonKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Targets text cites: `[[wikilink]]` bodies first, then path-shaped tokens.
/// Deduped, in first-seen order.
#[must_use]
pub fn cited_targets(evidence: &str) -> Vec<String> {
    let mut targets: Vec<String> = Vec::new();
    let mut push = |value: &str| {
        let value = value.trim().trim_matches('/');
        if !value.is_empty() && !targets.iter().any(|existing| existing == value) {
            targets.push(value.to_string());
        }
    };
    // Wikilinks first, and the text they occupied is dropped from what the
    // path scan then reads — otherwise `[[wiki/a|label]]` is cited twice, once
    // as its target and once as the path-shaped word `wiki/a|label`.
    let mut rest = evidence;
    let mut prose = String::with_capacity(evidence.len());
    while let Some(open) = rest.find("[[") {
        let after = &rest[open + 2..];
        let Some(close) = after.find("]]") else {
            break;
        };
        // An alias (`[[slug|label]]`) points at the slug, never at the label.
        push(after[..close].split('|').next().unwrap_or_default());
        prose.push_str(&rest[..open]);
        prose.push(' ');
        rest = &after[close + 2..];
    }
    prose.push_str(rest);
    for word in prose.split_whitespace() {
        let word = word.trim_matches(|ch: char| {
            !ch.is_alphanumeric() && !matches!(ch, '/' | '.' | '_' | '-')
        });
        // A URL is a citation of the internet, not of a local path or vault page.
        if word.contains('/') && !word.contains("://") {
            push(word);
        }
    }
    targets
}

#[cfg(test)]
mod tests {
    use super::{cited_targets, LessonKind};

    #[test]
    fn cited_targets_parses_wikilinks_and_paths_without_urls() {
        let targets = cited_targets(
            "follows [[wiki/zo-teammate-panes|the pane note]] and touches \
             crates/runtime/src/memory/recall.rs — see https://example.com/x/y",
        );
        assert_eq!(
            targets,
            vec![
                "wiki/zo-teammate-panes".to_string(),
                "crates/runtime/src/memory/recall.rs".to_string(),
            ],
            "an alias points at the slug, and a URL is not a vault citation"
        );
    }

    #[test]
    fn lesson_kind_tokens_are_stable() {
        assert_eq!(LessonKind::Preference.as_str(), "preference");
        assert_eq!(LessonKind::Gotcha.as_str(), "gotcha");
        assert_eq!(LessonKind::Workflow.as_str(), "workflow");
        assert_eq!(LessonKind::Constraint.as_str(), "constraint");
        assert_eq!(LessonKind::Gotcha.to_string(), "gotcha");
    }
}
