//! What the person said in a conversation: which user messages are the person's
//! own words.
//!
//! A user message is not always the person speaking. The harness writes some in
//! the person's place, and a turn the window's notice opened speaks the window's
//! pointer. Every reader that needs what the person said reads it here.

use crate::session::{ContentBlock, ConversationMessage, MessageRole};

/// What every message zo writes into the conversation in the person's place
/// opens with (`[zo:turn-end-gate]`, `[zo:goal-plan]`, …): a user message
/// that opens with it is the harness speaking, and the person's task is the
/// newest one that does not.
const HARNESS_TAG_OPEN: &str = "[zo:";

/// The person's newest words in `messages`: the newest user message that
/// spoke, does not open with the harness's tag (`[zo:`) and carries no origin — a
/// turn the window's notice opened speaks the window's pointer, not the
/// person's words (t-75726).
#[must_use]
pub fn persons_words(messages: &[ConversationMessage]) -> String {
    messages
        .iter()
        .rev()
        .filter(|message| message.role == MessageRole::User && message.origin.is_none())
        .map(spoken)
        .find(|words| !words.trim().is_empty() && is_persons(words))
        .unwrap_or_default()
}

/// The text a message carries, its text blocks joined — what a request or a
/// reply said, with no tool traffic in it.
fn spoken(message: &ConversationMessage) -> String {
    message
        .blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether a user message's words are the person's own — not what the
/// harness wrote in their place ([`HARNESS_TAG_OPEN`]).
fn is_persons(words: &str) -> bool {
    !words.trim_start().starts_with(HARNESS_TAG_OPEN)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::MessageOrigin;

    fn user_text(text: &str) -> ConversationMessage {
        ConversationMessage::user_text(text)
    }

    fn answer(text: &str) -> ConversationMessage {
        ConversationMessage::assistant(vec![ContentBlock::Text { text: text.to_string() }])
    }

    /// A turn the window's notice opened is not the person's (t-75726): its
    /// words are the window's pointer, and neither is what the harness writes
    /// in the person's place, so the person's newest words stay what the person
    /// last said. The same words typed without the mark are the person's.
    #[test]
    fn a_notice_or_a_harness_message_is_not_the_persons_words() {
        const POINTER: &str = "You have 1 orchestration message. Run `zerocode-orc check`.";
        let messages = vec![
            user_text("fix the parser"),
            user_text("[zo:turn-end-gate] <system-reminder>go on</system-reminder>"),
            user_text(POINTER).with_origin(MessageOrigin::Notice),
            answer("read the mail"),
        ];
        assert_eq!(persons_words(&messages), "fix the parser");

        let mut typed = messages;
        typed[2] = user_text(POINTER);
        assert_eq!(persons_words(&typed), POINTER, "the same words without the mark are the person's");
    }
}
