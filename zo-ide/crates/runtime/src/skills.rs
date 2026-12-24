//! The mark on the note that names a skill for the turn
//! ([`crate::skill_rank::suggestion_note`]).

/// Reminder prefix so the live turn loop can replace a prior turn's
/// recommendation with [`crate::ConversationRuntime::replace_transient_system_reminder_by_prefix`]
/// (no stale skill nudge lingers across turns).
pub const SKILL_RECOMMENDATION_REMINDER_PREFIX: &str = "[zo:skill-routing]";
