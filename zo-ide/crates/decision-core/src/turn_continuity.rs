//! Turn-continuity gate: whether a *behavioral* stop heuristic may end the
//! current turn, or must first spend one advisory round.
//!
//! A turn can stop for two very different kinds of reason, and conflating them
//! is what makes an agent loop feel unreliable:
//!
//! - **Resource breakers** — the wall clock, the output/input token budgets, the
//!   iteration cap. These meter *cost*. They are not opinions about the work, so
//!   they are absolute: when one trips, the turn stops.
//! - **Behavior heuristics** — the verification treadmill (too many
//!   plan/validate/spawn rounds with no file change) and the tool-call
//!   repetition guards. These *infer* that the turn is stuck from a proxy
//!   signal, and a proxy can be wrong: an orchestrator that delegates every edit
//!   looks exactly like a treadmill, and a long editing session legitimately
//!   re-runs the same probe. When one of these fires on a turn that has
//!   demonstrably been producing work, ending the turn throws away a productive
//!   run on a guess.
//!
//! Only the heuristics ask here: a resource breaker ends the turn without this
//! gate, so a cost limit is never softened. A heuristic that fires on a turn with
//! fresh objective progress buys exactly one [`TurnContinuity::Nudge`] — the
//! guard's advisory is delivered, the turn keeps going, and the caller advances
//! its progress watermark so the *next* firing needs genuinely new progress to be
//! spared again. Everything else stops. Pure and total, so the policy is unit
//! tested in isolation and shared verbatim by both turn loops.

/// What the turn loop should do about a stop signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnContinuity {
    /// No stop condition applies — keep looping. Returned by the *callers* (a
    /// guard whose threshold was not reached); [`decide_turn_continuity`] itself
    /// is only asked once a signal has already fired.
    Continue,
    /// Deliver the guard's advisory but keep the turn alive: the heuristic fired
    /// on a turn that is demonstrably still producing work.
    Nudge,
    /// End the turn now.
    Stop,
}

/// Decide whether a fired behavior heuristic ends the turn.
///
/// `progress_since_last_signal` must be derived from *objective* progress —
/// successful file mutations / plan transitions, never reads or probes — so a
/// grind that produces plenty of output while converging nowhere cannot buy
/// itself extra rounds. `nudges_spent`/`max_nudges` are turn-scoped and shared
/// across every heuristic, so the total extra work one turn can win is bounded
/// no matter how many different guards fire.
#[must_use]
pub fn decide_turn_continuity(
    progress_since_last_signal: bool,
    nudges_spent: u32,
    max_nudges: u32,
) -> TurnContinuity {
    if progress_since_last_signal && nudges_spent < max_nudges {
        return TurnContinuity::Nudge;
    }
    TurnContinuity::Stop
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heuristic_with_fresh_progress_nudges_once() {
        assert_eq!(decide_turn_continuity(true, 0, 1), TurnContinuity::Nudge);
        // The budget is spent: the next firing stops.
        assert_eq!(decide_turn_continuity(true, 1, 1), TurnContinuity::Stop);
    }

    #[test]
    fn heuristic_without_fresh_progress_always_stops() {
        // The no-progress spawn loop / re-read loop these guards exist to catch:
        // no objective progress means no reprieve, even with budget remaining.
        assert_eq!(decide_turn_continuity(false, 0, 1), TurnContinuity::Stop);
    }

    #[test]
    fn zero_nudge_budget_restores_the_unconditional_stop() {
        assert_eq!(
            decide_turn_continuity(true, 0, 0),
            TurnContinuity::Stop,
            "max_nudges = 0 must behave exactly like the pre-nudge guard"
        );
    }
}
