//! The zo terminal and its host must agree on how an empty prompt is drawn.

pub const CARET: &str = "›";
pub const ULTRA_CARET: &str = "»";
pub const SMART_CARET: &str = "◆";
pub const PLACEHOLDER: &str = "Ask zo to do anything";

/// Recognize only the single-cell prompt marks emitted by the composer.
#[must_use]
pub fn after_caret(line: &str) -> Option<&str> {
    [CARET, ULTRA_CARET, SMART_CARET]
        .into_iter()
        .find_map(|caret| line.strip_prefix(caret))?
        .strip_prefix(' ')
}
