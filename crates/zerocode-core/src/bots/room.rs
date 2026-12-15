//! A room's persistent choices and the outcome of a single group question.

use serde::{Deserialize, Serialize};

use super::{MAX_BOTS, MAX_MEMORY_BYTES, parallel_discussion_max_turns};

/// How to handle an unaddressed message. Explicit recipients always take priority.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomMode {
    #[default]
    Auto,
    Free,
    Everyone,
    Discuss,
    Delegate,
    Review,
}

impl RoomMode {
    /// The order of the options in the room editor.
    pub const ALL: &'static [Self] = &[
        Self::Auto,
        Self::Free,
        Self::Everyone,
        Self::Discuss,
        Self::Delegate,
        Self::Review,
    ];

    /// Only routing and assigning work need a decision before the members can speak.
    #[must_use]
    pub const fn starts_together(self) -> bool {
        matches!(
            self,
            Self::Free | Self::Everyone | Self::Review | Self::Discuss
        )
    }

    /// A chair routes the question, assigns work or writes a closing synthesis.
    #[must_use]
    pub const fn uses_chair(self) -> bool {
        matches!(self, Self::Auto | Self::Discuss | Self::Delegate)
    }

    /// A registry-backed default room can exceed the limit for a manually selected roster.
    /// Each admitted member has one opening, even in that room.
    #[must_use]
    pub fn group_turns(self, members: usize) -> usize {
        let count = members.min(MAX_BOTS);
        if self == Self::Discuss {
            parallel_discussion_max_turns(count)
        } else {
            count
        }
    }
}

/// Shared notes are editable by the person. They never grant permission to act.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoomPreferences {
    pub mode: RoomMode,
    pub memory: String,
}

impl RoomPreferences {
    /// Only the person sees the editable source. Group prompts use the same redaction as the roster.
    #[must_use]
    pub fn for_member(&self) -> String {
        if self.memory.trim().is_empty() || self.validate().is_err() {
            String::new()
        } else {
            crate::private_data::mask(&self.memory).text
        }
    }

    #[must_use]
    pub fn is_default(&self) -> bool {
        self.mode == RoomMode::Auto && self.memory.is_empty()
    }

    /// Refuse an oversized note instead of losing the oldest lines.
    ///
    /// # Errors
    /// Returns a stable error code for an invalid note.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.memory.len() > MAX_MEMORY_BYTES {
            return Err("room_memory_full");
        }
        if self.memory.contains('\0') {
            return Err("room_memory_invalid");
        }
        Ok(())
    }
}

/// Statuses are recorded by the runtime, never inferred from model text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberState {
    Pending,
    Answered,
    Passed,
    Failed,
    Stopped,
    HandedOff,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberOutcome {
    pub bot_id: String,
    pub state: MemberState,
    pub seq: Option<u64>,
}

/// References the actual replies so the room can compare them without copying their text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomResult {
    pub mode: RoomMode,
    pub members: Vec<MemberOutcome>,
}

impl RoomResult {
    #[must_use]
    pub fn new(mode: RoomMode, members: &[String]) -> Self {
        Self {
            mode,
            members: members
                .iter()
                .map(|id| MemberOutcome {
                    bot_id: id.clone(),
                    state: MemberState::Pending,
                    seq: None,
                })
                .collect(),
        }
    }

    /// Settle only the named member and only once. A late event cannot overwrite an answer.
    pub fn settle(&mut self, bot_id: &str, state: MemberState, seq: Option<u64>) {
        if let Some(member) = self.members.iter_mut().find(|m| m.bot_id == bot_id)
            && member.state == MemberState::Pending
        {
            member.state = state;
            member.seq = seq;
        }
    }

    #[must_use]
    pub fn active(&self) -> Vec<String> {
        self.members
            .iter()
            .filter(|m| m.state == MemberState::Pending)
            .map(|m| m.bot_id.clone())
            .collect()
    }

    #[must_use]
    pub fn answered(&self) -> usize {
        self.members
            .iter()
            .filter(|m| m.state == MemberState::Answered)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bots::MAX_ROOM_MEMBERS;

    #[test]
    fn automatic_rooms_allow_every_member_and_only_debates_add_turns() {
        let count = MAX_ROOM_MEMBERS + 1;
        for mode in [RoomMode::Free, RoomMode::Everyone, RoomMode::Review] {
            assert_eq!(mode.group_turns(count), count);
        }
        assert!(RoomMode::Discuss.group_turns(count) > count);
    }

    #[test]
    fn settled_and_answered_are_distinct_and_stable() {
        let mut result = RoomResult::new(RoomMode::Everyone, &["a".into(), "b".into(), "c".into()]);
        result.settle("b", MemberState::Failed, None);
        result.settle("a", MemberState::Answered, Some(42));
        result.settle("b", MemberState::Answered, Some(43));
        assert_eq!(result.answered(), 1);
        assert_eq!(result.active(), ["c"]);
        assert_eq!(result.members[0].seq, Some(42));
        assert_eq!(result.members[1].state, MemberState::Failed);
    }
}
