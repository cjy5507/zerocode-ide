//! The one unattended driver both frontends run.
//!
//! A `/goal`, `/loop` or cron turn is dispatched by its controller
//! ([`PlainSession::dispatch_goal_turn`] / [`PlainSession::dispatch_loop_turn`]
//! / [`PlainSession::dispatch_cron_turn`]), run as an ordinary turn under the
//! autonomous permission clamp, receipted ([`TurnReceipt`]) and recorded —
//! and the driver goes again until nothing is due. A `ScheduleWakeup` is a
//! loop turn: the session folds the tool's records into its wakeup loop
//! before dispatching. That sequence is the same in the TUI and in the
//! append-only frontend. What differs is how a turn is run and how its
//! outcome is shown, and that is all `AutonomyFrontend` asks of a frontend.

use std::time::{Duration, Instant};

use runtime::message_stream::SystemLevel;

use super::crons;
use super::loops::LoopTurn;
use super::runner::{elapsed_millis, TurnReceipt};
use super::scheduler::now_unix_ms;
use super::TurnWrites;
use crate::session::plain_session::PlainSession;

/// What one turn came back with, in the frontend's own terms.
#[derive(Debug, Default)]
pub struct TurnOutcome {
    pub summary: Option<runtime::TurnSummary>,
    pub error: Option<String>,
    pub permission_blocked: bool,
    pub question_blocked: bool,
    pub cancelled: bool,
}

/// How a `/loop` turn ended, for the frontend to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopTurnEnd<'a> {
    Recorded {
        /// The turn's own `ScheduleWakeup` said nothing changed.
        noop: bool,
        quiet_streak: u32,
        notice: &'a str,
    },
    /// Not recorded: the frontend left mid-turn, or the loop state could
    /// not be saved (the driver has already said so).
    Dropped,
}

/// Why the driver returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drive {
    /// Nothing is due — back to waiting for input or the next wakeup.
    Idle,
    /// The frontend takes no turn now, or is on its way out (EOF, `/exit`,
    /// session gone).
    Leaving,
}

/// What a frontend lends the driver. `pub(crate)`: an `async fn` in a public
/// trait would want auto-trait bounds neither frontend needs.
pub(crate) trait AutonomyFrontend {
    fn session(&mut self) -> Option<&mut PlainSession>;
    /// Whether a turn may start now. Asked again before every one.
    fn may_start(&self) -> bool;
    fn note(&mut self, level: SystemLevel, text: &str);
    /// Run `prompt` as one autonomous turn that may write what `writes` says;
    /// `None` when the frontend is leaving. `check`: the turn runs the command
    /// that decides whether a goal or a loop is done.
    async fn run_turn(&mut self, prompt: &str, writes: TurnWrites, check: bool) -> Option<TurnOutcome>;
    /// The turn is over: what the person typed while it ran goes before the
    /// next one is dispatched. `interrupted`: they stopped it.
    async fn turn_recorded(&mut self, interrupted: bool);
    /// The goal/loop status changed — a turn was dispatched or recorded.
    fn status_changed(&mut self);
    /// A loop turn is about to run; `dynamic_iteration` is a self-paced
    /// iteration whose quiet outcome the TUI folds into one row.
    fn loop_turn_started(&mut self, turn: &LoopTurn, dynamic_iteration: bool);
    fn loop_turn_ended(&mut self, turn: &LoopTurn, dynamic_iteration: bool, end: LoopTurnEnd<'_>);
}

/// Run every due turn, one at a time: a `/goal` turn before a `/loop` (or
/// wakeup) turn before a cron turn. Each look starts again at the goal, so a
/// turn armed meanwhile, by the last one or by the person's words behind it,
/// is found in its place.
pub(crate) async fn drive<F: AutonomyFrontend>(front: &mut F) -> Drive {
    while front.may_start() {
        let mut step = goal_turn(front).await;
        if step == Step::Idle {
            step = loop_turn(front).await;
        }
        if step == Step::Idle {
            step = cron_turn(front).await;
        }
        match step {
            Step::Idle => return Drive::Idle,
            Step::Ran { interrupted } => front.turn_recorded(interrupted).await,
            Step::Leaving => break,
        }
    }
    Drive::Leaving
}

/// What one look for a due turn came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// None is due, or its start could not be saved: paused, and said already.
    Idle,
    /// One ran. That its end could not be saved is said already; the next
    /// start saves the whole state. `interrupted`: the person stopped it.
    Ran { interrupted: bool },
    /// The frontend is on its way out.
    Leaving,
}

/// Sleep until `at_unix_ms`; never, when nothing is scheduled.
pub(crate) async fn wait_for_wakeup(at_unix_ms: Option<u64>) {
    let Some(at_unix_ms) = at_unix_ms else {
        return std::future::pending().await;
    };
    tokio::time::sleep(Duration::from_millis(at_unix_ms.saturating_sub(now_unix_ms()))).await;
}

/// The next turn of a `/goal <objective>`, which has one until a gate succeeds
/// (a goal with none never completes itself) or one of the limits / permission
/// / no-change guards pauses it.
async fn goal_turn<F: AutonomyFrontend>(front: &mut F) -> Step {
    let Some(session) = front.session() else {
        return Step::Leaving;
    };
    if !session.goal_running() {
        return Step::Idle;
    }
    let turn = match session.dispatch_goal_turn() {
        Ok(Some(turn)) => turn,
        Ok(None) => {
            // A spent limit pauses the run at its dispatch, with no turn
            // to report it: say once what stopped it (t-122771).
            let stopped = (!session.goal_running())
                .then(|| session.goal_stop_line())
                .flatten();
            if let Some(line) = stopped {
                front.note(SystemLevel::Info, &line);
            }
            front.status_changed();
            return Step::Idle;
        }
        Err(error) => {
            session.pause_unsaved_goal(&error);
            front.note(
                SystemLevel::Error,
                &format!("goal state could not be saved: {error} · paused · /goal resume to keep going"),
            );
            front.status_changed();
            return Step::Idle;
        }
    };
    let expected_gate = session.expected_goal_gate(&turn).map(str::to_string);
    let started = TurnStart::capture(session);
    front.status_changed();
    front.note(SystemLevel::Info, &format!("autonomous → {}", turn.kind.label()));
    let Some(outcome) = front.run_turn(&turn.prompt, turn.writes(), expected_gate.is_some()).await else {
        return Step::Leaving;
    };
    let Some(session) = front.session() else {
        return Step::Leaving;
    };
    let receipt = started.receipt(session, expected_gate.as_deref(), outcome);
    let interrupted = receipt.interrupted();
    match session.record_goal_turn(&turn, receipt.into_goal_report()) {
        Ok(notice) => {
            front.note(SystemLevel::Info, &notice);
            front.status_changed();
        }
        Err(error) => {
            front.note(SystemLevel::Error, &format!("goal state could not be saved: {error}"));
        }
    }
    Step::Ran { interrupted }
}

/// Print what the scheduler did while nobody was looking — the notices a
/// dispatch or a receipt queued on the session. `true` when there were any:
/// each one is a loop armed, re-armed or stopped, so the status changed too.
fn flush_notices<F: AutonomyFrontend>(front: &mut F) -> bool {
    let notices = front
        .session()
        .map(PlainSession::take_autonomy_notices)
        .unwrap_or_default();
    let any = !notices.is_empty();
    for notice in notices {
        front.note(SystemLevel::Info, &notice);
    }
    any
}

/// The next due `/loop` (or wakeup) turn.
async fn loop_turn<F: AutonomyFrontend>(front: &mut F) -> Step {
    let Some(session) = front.session() else {
        return Step::Leaving;
    };
    let dispatched = session.dispatch_loop_turn();
    if flush_notices(front) {
        front.status_changed();
    }
    let Some(session) = front.session() else {
        return Step::Leaving;
    };
    let turn = match dispatched {
        Ok(Some(turn)) => turn,
        Ok(None) => return Step::Idle,
        Err(error) => {
            session.pause_unsaved_loops(&error);
            front.note(
                SystemLevel::Error,
                &format!("loop state could not be saved: {error} · paused · /loop resume to keep going"),
            );
            front.status_changed();
            return Step::Idle;
        }
    };
    let expected_gate = session.expected_loop_gate(&turn).map(str::to_string);
    let started = TurnStart::capture(session);
    let dynamic_iteration = turn.dynamic && PlainSession::loop_turn_is_iteration(&turn);
    front.loop_turn_started(&turn, dynamic_iteration);
    front.note(
        SystemLevel::Info,
        &format!("autonomous → {} · {}", turn.id, turn.kind.label()),
    );
    let Some(outcome) = front.run_turn(&turn.prompt, turn.writes(), expected_gate.is_some()).await else {
        front.loop_turn_ended(&turn, dynamic_iteration, LoopTurnEnd::Dropped);
        return Step::Leaving;
    };
    let Some(session) = front.session() else {
        front.loop_turn_ended(&turn, dynamic_iteration, LoopTurnEnd::Dropped);
        return Step::Leaving;
    };
    let receipt = started.receipt(session, expected_gate.as_deref(), outcome);
    let interrupted = receipt.interrupted();
    match session.record_loop_turn(&turn, receipt) {
        Ok((notice, noop)) => {
            let quiet_streak = session.loop_quiet_streak(&turn.id).unwrap_or_default();
            front.loop_turn_ended(
                &turn,
                dynamic_iteration,
                LoopTurnEnd::Recorded { noop, quiet_streak, notice: &notice },
            );
            let _ = flush_notices(front);
            front.status_changed();
        }
        Err(error) => {
            front.loop_turn_ended(&turn, dynamic_iteration, LoopTurnEnd::Dropped);
            front.note(SystemLevel::Error, &format!("loop state could not be saved: {error}"));
        }
    }
    Step::Ran { interrupted }
}

/// The next due cron record's turn, under the session's own permission mode
/// (registering a cron already took full access). The run was recorded in
/// the registry at dispatch, so a blocked or failed turn is said, not retried
/// for the same minute.
async fn cron_turn<F: AutonomyFrontend>(front: &mut F) -> Step {
    let Some(session) = front.session() else {
        return Step::Leaving;
    };
    let turn = match session.dispatch_cron_turn() {
        Ok(Some(turn)) => turn,
        Ok(None) => return Step::Idle,
        Err(refusal) => {
            front.note(SystemLevel::Warn, &refusal);
            return Step::Idle;
        }
    };
    let started = TurnStart::capture(session);
    front.status_changed();
    front.note(
        SystemLevel::Info,
        &format!("autonomous → {} {}", crons::TURN_LABEL, turn.id),
    );
    let Some(outcome) = front.run_turn(&turn.prompt, TurnWrites::Session, false).await else {
        return Step::Leaving;
    };
    let Some(session) = front.session() else {
        return Step::Leaving;
    };
    let receipt = started.receipt(session, None, outcome);
    match session.record_cron_turn(&turn, &receipt) {
        Ok(notice) => {
            front.note(SystemLevel::Info, &notice);
            front.status_changed();
        }
        Err(error) => {
            front.note(SystemLevel::Error, &format!("cron budget could not be saved: {error}"));
        }
    }
    Step::Ran { interrupted: receipt.interrupted() }
}

/// The two things a receipt needs from before the turn ran.
struct TurnStart {
    workspace_before: String,
    at: Instant,
}

impl TurnStart {
    fn capture(session: &PlainSession) -> Self {
        Self {
            workspace_before: tokio::task::block_in_place(|| {
                TurnReceipt::capture_workspace(&session.cwd)
            }),
            at: Instant::now(),
        }
    }

    fn receipt(
        self,
        session: &PlainSession,
        expected_gate: Option<&str>,
        outcome: TurnOutcome,
    ) -> TurnReceipt {
        // The attempt the turn that just ended was spent on — still the
        // runtime's current one, since the next turn has not begun.
        let attempt = session
            .runtime
            .try_runtime()
            .map(|runtime| runtime.attempt().to_string())
            .unwrap_or_default();
        TurnReceipt::from_turn_outcome(
            &session.cwd,
            self.workspace_before,
            expected_gate,
            elapsed_millis(self.at),
            outcome,
            &attempt,
        )
    }
}
