//! Portable benchmark/eval decision core for the Zo meta-harness.
//!
//! Holds the decision state machines — among them the deep-lane plan/verifier
//! parsing ([`deep_lane`]). Extracted from `core-types` so any crate can reuse
//! the logic without depending on `compat-harness`, and so `core-types` stays
//! a pure shared-types crate.

pub mod deep_lane;
pub mod dreamer;
pub mod goal_contract;
pub mod loop_fanout;
pub mod spec_literal;
pub mod turn_continuity;

// Re-export the pure deep-lane policy seams so runtime and harness code cannot
// drift into separate accept/retry implementations.
pub use deep_lane::{
    decide, decide_with_progress, failures_match, fold_verification_attempt, parse_lens_verifier,
    parse_verifier, validate_plan, DeepDecision, PlanVerdict, VerificationAttempt, VerifierParse,
    VerifierVerdict, MAX_SUMMARY_CHARS, REQUIRED_PLAN_SECTIONS,
};
pub use dreamer::{
    curate, curate_with_existing_summaries, lessons_from_turns, slug_for, CurationPlan,
    LessonKind, LessonObservation, PromotedLesson, PromotionPolicy, SkipReason, SkippedLesson,
    TurnDigest,
};
pub use goal_contract::{pin_goal_criterion, screen_goal, AmbiguityCue, GoalAmbiguity};
pub use loop_fanout::{fold_lens_verdicts, ConsensusPolicy, LensVerdict};
pub use spec_literal::{
    apply_case_fixes, detect_case_mismatched_literals, has_candidate_spec_literals, CaseMismatch,
};
// The live turn loops' stop policy: which guards may end a turn outright and
// which must first spend an advisory round. Shared so the runtime cannot drift
// into a second copy of the cost-breaker-vs-heuristic rule.
pub use turn_continuity::{
    decide_turn_continuity, signal_is_heuristic, TurnContinuity, TurnStopSignal,
};
