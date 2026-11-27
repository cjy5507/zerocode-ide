//! Dormant single-owner runtime for the orchestration ledger authority.
//!
//! The actor owns [`EffectJournal`] on one thread. Callers exchange bounded,
//! typed messages and never receive the journal or its recovery permits. This
//! stage deliberately has no shell/core/JSON wiring; activation belongs to a
//! later cutover that removes the legacy writer in the same commit.
//! Fresh (non-legacy) initialization and legacy import are distinct boot
//! transactions; a fresh ledger never manufactures a legacy digest.
//! Snapshot construction rejects payloads above the journal's 16 MiB ceiling
//! before they can enter the mailbox. Replies share immutable snapshot bytes;
//! the bound covers queued memory, not a hard realtime guarantee for OS or
//! SQLite stalls.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use sha2::{Digest, Sha256};

use crate::effect_journal::{
    AuthorityLease, BeginEffect, EffectJournal, EffectJournalError, EffectPermit, EffectRequest,
    EffectSettlement, HostEffectFailure, HostEffectKind, HostEffectState, OpenOperation,
    Withdrawal,
};
use crate::workflow_store::{StoreHold, WorkflowStore};
use zerocode_core::ProviderSession;

pub mod gate_session;
mod serving;
pub use serving::{Served, Serving};
use zerocode_core::agent_teams::{Effect, Team};
use zerocode_core::orchestration::{
    Decided, Launcher, Ledger, LedgerProjectionV1, MAX_LIST, MAX_NAME, MAX_PROSE,
    PROJECTION_SCHEMA, PreparedWorkerStart, RebuildError, ReceiptKey, Sweep, Waiting, WorkerState,
    repair_unattempted_dispatched_tasks, tombstone_receipts_of_taken_back_batches,
    tombstone_unverifiable_legacy_receipts,
};

use crate::ledger_store;

/// How many checkouts one landing look may carry: every worker's checkout of a busy day, with room.
const MAX_LANDING_WITNESSES: usize = 1024;

/// At most this many commands may wait for the owner thread. Replies use
/// rendezvous channels and cannot accumulate elsewhere.
pub const MAX_RUNTIME_MAILBOX: usize = 4;

/// How many words one command may carry.
///
/// A verb line is a verb and its flags. Twenty is already past every verb this
/// window has; sixty-four is past any it is likely to grow, and small enough
/// that the arithmetic below stays a number a person can hold.
pub const MAX_COMMAND_WORDS: usize = 64;

/// How many bytes one command may carry, counting every word.
///
/// Derived from what a verb is allowed to WRITE rather than guessed: one piece
/// of prose, one full list of names, and room for the flags that name them.
/// Bounding the total rather than each word is what makes the mailbox's cost a
/// number — `MAX_RUNTIME_MAILBOX * MAX_COMMAND_BYTES` — instead of the count
/// times the largest word, which is how a four-deep mailbox of whole ledger
/// images came to be worth sixty-four megabytes.
pub const MAX_COMMAND_BYTES: usize = MAX_PROSE + MAX_NAME * MAX_LIST + MAX_COMMAND_WORDS * MAX_NAME;

/// How many bytes a presented pane capability may carry.
///
/// The shell mints these as fixed-width random tokens; four kilobytes is past
/// any token this window has ever minted and small enough that a mailbox of
/// waiting commands stays a number. The same ceiling the split lane keeps for
/// the token it carries the other way.
pub const MAX_TOKEN_BYTES: usize = 4 * 1024;

/// One verb, as it arrives at the door.
///
/// The words are the same words a person typed, and the bounds are the door's
/// — `orchestration::plan` still refuses each value for its own reasons once
/// the command is inside. Two nets, and this one exists so that what is
/// WAITING has a size.
#[derive(Clone, PartialEq, Eq)]
pub struct PlanCommand {
    argv: Vec<String>,
    team: String,
    pane: String,
    /// The capability the caller's pane presented, opaque to this crate.
    ///
    /// Carried INTO the actor rather than checked before the send, because the
    /// check and the plan must share one table-lock generation: a respawn
    /// rotates this token, and a token checked outside the lock could be dead
    /// paper by the time the plan runs. [`PaneTable::with_pane_authority`] is
    /// where the implementation verifies it, under its own lock.
    presented: String,
    handover: Option<Box<zerocode_core::orchestration::HandoverPlan>>,
    worker_incarnation: Option<zerocode_core::agent_teams::PaneIncarnation>,
    actor: Option<String>,
    gate_scope: Option<Box<zerocode_core::orchestration::gate_reuse::JobScope>>,
    gate_context: Option<zerocode_core::orchestration::gate_reuse::JobContext>,
    now_ms: i64,
    /// The receipt files the window read for the verb's named evidence, read
    /// before the actor is asked and judged by the plan (t-26587). Empty for
    /// every verb that names none.
    receipts: zerocode_core::orchestration::evidence::ReceiptFiles,
    /// The project the caller's pane works in, as the window recorded the
    /// pane's checkout (t-65286): a `run-create` writes it on its run.
    project: Option<String>,
    summon: Option<Box<zerocode_core::orchestration::SummonObservation>>,
}

impl std::fmt::Debug for PlanCommand {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        /* The verb is the shape of the thing; the rest is what somebody typed
         * — a prompt, a spec, an address — and none of that belongs in a log. */
        formatter
            .debug_struct("PlanCommand")
            .field("verb", &self.argv.first().map_or("<none>", String::as_str))
            .field("team_bytes", &self.team.len())
            .field("words", &self.argv.len())
            .field("bytes", &self.bytes())
            .field("named_caller", &self.actor.is_some())
            .finish()
    }
}

impl PlanCommand {
    /// A command the door will take, or why it will not.
    pub fn checked(
        argv: Vec<String>,
        team: impl Into<String>,
        pane: impl Into<String>,
        presented: impl Into<String>,
        actor: Option<String>,
        now_ms: i64,
    ) -> Result<Self, RuntimeError> {
        let held = Self {
            argv,
            team: team.into(),
            pane: pane.into(),
            presented: presented.into(),
            handover: None,
            worker_incarnation: None,
            actor,
            gate_scope: None,
            gate_context: None,
            now_ms,
            receipts: Default::default(),
            project: None,
            summon: None,
        };
        if held.argv.is_empty()
            || held.argv.len() > MAX_COMMAND_WORDS
            || held.bytes() > MAX_COMMAND_BYTES
            || held.team.is_empty()
            || held.team.len() > MAX_NAME
            || held.pane.len() > MAX_NAME
            || held.presented.is_empty()
            || held.presented.len() > MAX_TOKEN_BYTES
            || held
                .actor
                .as_ref()
                .is_some_and(|held| held.len() > MAX_NAME)
            || held.now_ms < 0
        {
            return Err(RuntimeError::InvalidInput);
        }
        Ok(held)
    }

    /// The same command, carrying the receipt files the window read for it.
    #[must_use]
    pub fn with_receipts(
        mut self,
        receipts: zerocode_core::orchestration::evidence::ReceiptFiles,
    ) -> Self {
        self.receipts = receipts;
        self
    }

    /// The receipt files the window read for this command.
    #[must_use]
    pub fn receipts(&self) -> &zerocode_core::orchestration::evidence::ReceiptFiles {
        &self.receipts
    }

    /// The same command, carrying the project the caller's pane works in
    /// (t-65286). A root no run could hold is refused here, at the door,
    /// rather than dropped by the plan.
    pub fn with_project(mut self, project: Option<String>) -> Result<Self, RuntimeError> {
        use zerocode_core::orchestration::project_scope::PROJECT_ROOT_MAX;
        if project
            .as_ref()
            .is_some_and(|root| root.is_empty() || root.len() > PROJECT_ROOT_MAX)
        {
            return Err(RuntimeError::InvalidInput);
        }
        self.project = project;
        if self.bytes() > MAX_COMMAND_BYTES {
            return Err(RuntimeError::InvalidInput);
        }
        Ok(self)
    }

    /// Bind the window's observations to this invocation.
    pub fn with_summon(
        mut self,
        summon: zerocode_core::orchestration::SummonObservation,
    ) -> Result<Self, RuntimeError> {
        self.summon = Some(Box::new(summon));
        if self.bytes() > MAX_COMMAND_BYTES {
            return Err(RuntimeError::InvalidInput);
        }
        Ok(self)
    }

    /// A command from a pane always has a scope. An unidentified pane carries
    /// an explicit empty scope, distinct from an internal/window-owned
    /// command's None. An empty scope cannot match or create a project root.
    pub fn with_project_scope(self, project: Option<String>) -> Result<Self, RuntimeError> {
        let mut command = self.with_project(project)?;
        if command.project.is_none() {
            command.project = Some(String::new());
        }
        Ok(command)
    }

    /// The project context: None for internal operations, Some("") for an
    /// unidentified pane, or the known project's root.
    #[must_use]
    pub fn project(&self) -> Option<&str> {
        self.project.as_deref()
    }

    /// Internal standing-order fence, carried through the ordinary verb door.
    pub fn for_handover(
        mut self,
        plan: zerocode_core::orchestration::HandoverPlan,
        worker: zerocode_core::agent_teams::PaneIncarnation,
    ) -> Result<Self, RuntimeError> {
        self.handover = Some(Box::new(plan));
        self.worker_incarnation = Some(worker);
        if self.bytes() > MAX_COMMAND_BYTES {
            return Err(RuntimeError::InvalidInput);
        }
        Ok(self)
    }

    /// Everything this command is carrying, which is what the mailbox holds.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.argv.iter().map(String::len).sum::<usize>()
            + self.team.len()
            + self.pane.len()
            + self.presented.len()
            + self.actor.as_ref().map_or(0, String::len)
            + self.project.as_ref().map_or(0, String::len)
            + self.summon.as_ref().map_or(0, |held| held.bytes())
            + self.handover.as_ref().map_or(0, |plan| plan.bytes_held())
            + self
                .worker_incarnation
                .as_ref()
                .map_or(0, |worker| worker.capability.len())
    }

    #[must_use]
    pub fn argv(&self) -> &[String] {
        &self.argv
    }

    #[must_use]
    pub fn team(&self) -> &str {
        &self.team
    }

    #[must_use]
    pub fn pane(&self) -> &str {
        &self.pane
    }

    /// The presented capability, for the one door that verifies it.
    ///
    /// Never logged: [`PlanCommand`]'s Debug does not name this field at all,
    /// and the privacy test renders a command carrying a secret token to hold
    /// that true.
    #[must_use]
    pub fn presented(&self) -> &str {
        &self.presented
    }

    #[must_use]
    pub fn actor(&self) -> Option<&str> {
        self.actor.as_deref()
    }

    #[must_use]
    pub const fn now_ms(&self) -> i64 {
        self.now_ms
    }
}

/// How a runtime comes up.
///
/// Production has ONE word: [`RuntimeBoot::Cutover`] — the shell would have
/// to pick between fresh, reopen, and import at exactly the moment it knows
/// the least, so the choosing lives here. The JSON itself is never parsed in
/// this crate: the shell reads the person's file and hands a projection
/// across, and the boot validates it the way it validates rows —
/// `Ledger::rebuild` — before a byte of it is written.
pub enum RuntimeBoot {
    /// A ledger this window has never written. Refused if one is already
    /// there. Retired from production by `Cutover`; tests keep it because an
    /// exact input is the cheapest fixture.
    #[cfg(test)]
    Fresh { now_ms: i64 },
    /// The ledger the store already holds, and nothing else accepted.
    #[cfg(test)]
    Reopen,
    /// The one production road in.
    ///
    /// If the store already holds this ledger, the store wins and `legacy`
    /// is not looked at — the file was imported once, and `import_legacy`'s
    /// digest identity is what makes saying so safe. Otherwise `Some`
    /// imports the person's ledger under the digest of their file's bytes,
    /// and `None` initializes fresh through the journal's own door. Either
    /// way the boot image is revision zero, and the first verb is one.
    Cutover {
        legacy: Option<Box<(LedgerProjectionV1, String)>>,
        now_ms: i64,
    },
}

impl std::fmt::Debug for RuntimeBoot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            #[cfg(test)]
            Self::Fresh { now_ms } => formatter
                .debug_struct("RuntimeBoot::Fresh")
                .field("now_ms", now_ms)
                .finish(),
            #[cfg(test)]
            Self::Reopen => formatter.write_str("RuntimeBoot::Reopen"),
            /* The projection is the person's whole ledger and the digest
             * names their file; a log learns whether one was offered. */
            Self::Cutover { legacy, now_ms } => formatter
                .debug_struct("RuntimeBoot::Cutover")
                .field("legacy", &legacy.is_some())
                .field("now_ms", now_ms)
                .finish(),
        }
    }
}

/// The one pane table, borrowed under its own lock.
///
/// The actor does not OWN the table — the table's truth is the host's, and
/// the shell keeps it beside the panes it describes. What the actor needs is
/// to stand its reads and its plans under the SAME lock the rest of the
/// window uses, so a seat cannot change meaning between the check and the
/// change. The disk is never touched inside these closures: the ledger's
/// atomicity comes from the actor being one thread, not from this lock.
///
/// The table is not durable, and that is a sentence, not an accident: its
/// truth is the host's, the next boot rebuilds it from the host, and a
/// refused ledger write (`NotDurable`) rewinds the LEDGER only.
pub trait PaneTable: Send {
    /// Run `action` with the named team borrowed mutably under the table
    /// lock — or with `None` if the table holds no such team.
    ///
    /// `&mut`, and not a read borrow that would look sufficient: planning a
    /// `worker-start` calls `Team::take_pane_id`, which ADVANCES the pane
    /// id counter. The counter is an issuer for one namespace — its rule is
    /// "a released id is never lent again" — and a copy of the team would
    /// be a second issuer handing out the same `%2`. Do not simplify this
    /// to `&Team`; it breaks exactly there.
    fn with_team(&self, team: &str, action: &mut dyn FnMut(Option<&mut Team>));
    fn incarnation(
        &self,
        team: &str,
        pane: &str,
    ) -> Option<zerocode_core::agent_teams::PaneIncarnation>;
    /// Resolve which seat a terminal is, under the same lock, and let
    /// `action` settle against that answer before the lock is given back.
    #[allow(clippy::type_complexity)] // One closure parameter; an alias would only move the shape.
    fn with_seat_of_term(&self, term: u32, action: &mut dyn FnMut(Option<(&str, &str)>));
    /// Whether the window's last word on this terminal is still the wait that
    /// began at `since_ms`. Read when the actor serves that wait: a report
    /// writes this record before it tells the actor anything, so the report of
    /// the answer, if it has been served, has already changed it (t-75383).
    fn attention_stands(&self, _term: u32, _since_ms: i64) -> bool {
        true
    }
    /// [`with_team`], behind the caller's own proof.
    ///
    /// Run `action` with the team borrowed mutably ONLY if `presented` is the
    /// capability the named pane holds right now — verified under the same
    /// lock the borrow lives in, so a respawn cannot rotate the token between
    /// the check and the plan. Unknown team, unknown pane and a wrong token
    /// are one `None` on purpose: three different answers would tell a caller
    /// which of the three it guessed.
    ///
    /// The implementation must compare in constant time — the shell's
    /// `authorized_team_mut` is the reference — and must not let the token
    /// reach any log. This crate treats it as opaque bytes.
    ///
    /// [`with_team`]: PaneTable::with_team
    fn with_pane_authority(
        &self,
        team: &str,
        pane: &str,
        presented: &str,
        action: &mut dyn FnMut(Option<&mut Team>),
    );
}

/// A rendezvous at the effect boundary, after the actor has taken the request.
/// The caller keeps host observation locks through the reply (retirement), or
/// completes the host action before replying (split). Dropping either end
/// cancels the rendezvous, including while unwinding a host panic.
pub struct EffectFence {
    entered: SyncSender<()>,
    proceed: Receiver<i64>,
}

impl EffectFence {
    fn enter(self) -> Result<i64, RuntimeError> {
        self.entered
            .send(())
            .map_err(|_| RuntimeError::AuthorityRejected)?;
        self.proceed
            .recv()
            .map_err(|_| RuntimeError::AuthorityRejected)
    }
}

struct PendingEffect {
    entered: Receiver<()>,
    proceed: SyncSender<i64>,
    answer: Receiver<Result<RuntimeReply, RuntimeError>>,
}

/// One caller request. Payload bytes remain opaque to this crate.
pub enum RuntimeRequest {
    GateSession(gate_session::Request),
    /// Show me the ledger.
    View,
    /// Carry out one verb.
    Plan(PlanCommand),
    /// A terminal the host closed: settle whatever attempt sat in it.
    ///
    /// These three carry HOST facts, and they are separate from `Plan` on
    /// purpose: `plan`'s input is argv a person typed, and a host fact in
    /// that vocabulary would be a fact a person could forge.
    TerminalGone {
        term: u32,
        screen: Option<String>,
        now_ms: i64,
    },
    /// A turn ended in a seat: write the worker's silence down, once.
    /// `turn_ended_ms` is when it ended — the pane's own clock for the rest
    /// it came to (`zerocode_core::hook::state_clock`), unmoved while the
    /// rest is reported again.
    PaneTurnEnded {
        term: u32,
        turn_ended_ms: i64,
        interrupted: bool,
        /// The error the turn failed on, when its CLI said it failed
        /// (t-69010): the seat's worker is told that instead of its silence.
        failure: Option<String>,
        now_ms: i64,
    },
    /// Workers whose live panes the window measured as quiet past the stall
    /// grace. The ledger revalidates lifecycle and the episode's one notice.
    QuietSweep {
        stalled: Vec<(String, i64)>,
        now_ms: i64,
    },
    /// Workers whose leads the window saw come to rest, parked `Stop` or
    /// not, and whether each sleeps in its own `check --wait` (t-15313). The
    /// ledger decides from its own mail whether that rest is news.
    IdleSweep {
        idle: Vec<zerocode_core::orchestration::IdleWorker>,
        now_ms: i64,
    },
    /// Workers the window found at their provider's quota wall — with BOTH
    /// witnesses already in hand (`quota_wall_witness` builds nothing with
    /// one). The ledger revalidates lifecycle and writes one notice per
    /// attempt.
    QuotaWalls {
        walled: Vec<zerocode_core::orchestration::QuotaWallWitness>,
        now_ms: i64,
    },
    /// What the window saw of git for the checkouts the ledger's workers sit in (t-34501, t-22105).
    /// The ledger holds its own record against them and writes the late-landing notices and the
    /// worker wake-ups; a pass that finds nothing writes nothing.
    LandingWatch {
        witnesses: Vec<zerocode_core::orchestration::landing_watch::LandingWitness>,
        now_ms: i64,
    },
    /// Walls the wait rung held that lifted while their workers stayed
    /// stopped at them (t-6427) — both witnesses already in hand
    /// (`read_lift` builds nothing with one). The ledger revalidates and
    /// tells each wall once.
    QuotaLifts {
        lifted: Vec<zerocode_core::orchestration::QuotaLift>,
        now_ms: i64,
    },
    /// Workers the window found stopped at a safety classifier's decline —
    /// with BOTH witnesses already in hand (`classifier_decline_witness`
    /// builds nothing with one, t-6747). The ledger revalidates lifecycle and
    /// writes one notice per attempt.
    ClassifierDeclines {
        declined: Vec<zerocode_core::orchestration::ClassifierDeclineWitness>,
        now_ms: i64,
    },
    /// Switches of model the window read in workers' own records — declines
    /// their CLIs answered on the category's route (t-6747). The ledger
    /// writes one row per switch.
    ModelDeviations {
        deviated: Vec<zerocode_core::orchestration::ModelDeviation>,
        now_ms: i64,
    },
    /// What the stall seat read off quiet panes this beat, when the seat
    /// acts. The ledger revalidates lifecycle and writes one notice per
    /// silence.
    StallCauses {
        judged: Vec<zerocode_core::orchestration::StallJudged>,
        now_ms: i64,
    },
    /// The beat reserves one handover before it walks it (§2.3): the
    /// receipt row exists from the first step, so a window that dies
    /// mid-walk leaves a row saying how far it got.
    HandoverBegin {
        plan: Box<zerocode_core::orchestration::HandoverPlan>,
        now_ms: i64,
    },
    /// One step the beat walked, appended to the receipt as it happened.
    HandoverStep {
        run: String,
        handover: String,
        step: zerocode_core::orchestration::HandoverStep,
        now_ms: i64,
    },
    /// The walk is over; the receipt is delivered.
    HandoverSettle {
        run: String,
        handover: String,
        replacement: Option<(String, String)>,
        now_ms: i64,
    },
    /// The beat reserves one transient-error continuation before it types
    /// it (t-4537): the receipt row exists before the words do.
    ResumeBegin {
        plan: Box<zerocode_core::orchestration::ResumePlan>,
        now_ms: i64,
    },
    /// What became of a typed continuation; the receipt is delivered.
    ResumeSettle {
        run: String,
        resume: String,
        outcome: zerocode_core::orchestration::ResumeOutcome,
        now_ms: i64,
    },
    /// The beat's readiness sweep — a fourth host fact: which TERMINALS the
    /// window heard since the last beat (a turn beginning counts, and only
    /// the window sees beginnings), each with when the sound's state began
    /// (the pane's own clock, `zerocode_core::hook::state_clock`) so a
    /// sound is the worker's that sat there then, which installed hook
    /// scripts left a failed-delivery marker, and the clock to judge
    /// silence by.
    ReadinessSweep {
        spoken: Vec<(u32, i64)>,
        delivery_failures: Vec<(u32, i64)>,
        now_ms: i64,
    },
    /// Live worker panes the host could not find after its confirmation
    /// window. Worker ids and first-missing stamps are the only facts crossing
    /// the boundary; the ledger owns every routing field it reports.
    PanesMissing {
        missing: Vec<(String, i64)>,
        now_ms: i64,
    },
    /// Workers whose live panes the host can see again.
    PanesSeen {
        workers: Vec<String>,
        now_ms: i64,
    },
    /// What the window's reclaimer found in a dead worker's checkout. Facts
    /// only: whether that resolves the hold the ledger opened at the death
    /// or tells the coordinator is the ledger's call.
    CheckoutExamined {
        worker: String,
        examined: zerocode_core::orchestration::Examined,
        now_ms: i64,
    },
    /// A fact the window observed about a checkout — CI moved on the review
    /// a worktree is on — for the ledger to mail to whoever sits there. The
    /// eighth host fact: `to` is a ledger address the window composed, never
    /// argv a person typed, and the body is the window's own sentence. `run`
    /// names the one run the letter is filed in; `None` files it in every run
    /// where `to` resolves (t-35823).
    Observation {
        run: Option<String>,
        to: String,
        body: String,
        receipt: Option<String>,
        now_ms: i64,
    },
    /// A fact the window observed for one seat alone (t-67064) — the person
    /// handed back a work browser the agent there holds — for the ledger to
    /// tell that seat once. `to` is the seat's address in `run`, composed by
    /// the window from its own seat index; the body is the window's own
    /// sentence, and `receipt` keeps one hand-back one letter.
    SeatObservation {
        run: String,
        to: String,
        body: String,
        receipt: String,
        now_ms: i64,
    },
    /// The beat's retention sweep — give up what a finished run no longer
    /// has to cost. Carries only a clock, because the policy and the last
    /// sweep's stamp are the ledger's own.
    RetentionSweep {
        now_ms: i64,
    },
    /// A person's hand landed real keys in a terminal — the fifth host
    /// fact. From that moment the pane is theirs, durably. `hand` is the
    /// kind of hand the window saw (`key <Name>`, `words`, `paste`, `ime`),
    /// never what it typed.
    PaneTakenOver {
        term: u32,
        hand: String,
        now_ms: i64,
    },
    /// A hook report said a seat's composer holds a question for the
    /// person since `since_ms` (t-6740): every asker waiting on that seat
    /// is told, once per wait.
    PaneAttention {
        term: u32,
        since_ms: i64,
        now_ms: i64,
    },
    /// A blocking `ask` reached its deadline: look once more, in the woken
    /// look's order — an answer, a closing, a receiver gone, and only then a
    /// timeout carrying the last thing the ledger observed about the
    /// receiver — and remember THAT answer under `receipt`, in the same
    /// transition, so a replay of the ask says what its caller went home
    /// with.
    DeadlineLook {
        waiting: Box<Waiting>,
        receipt: Option<Box<ReceiptKey>>,
        now_ms: i64,
    },
    /// The window is on its way out and every pane goes with it (t-3058):
    /// seated workers sleep now, before their panes' own deaths can settle
    /// them.
    WindowExiting {
        now_ms: i64,
    },
    /// The window resumed a conversation into a terminal: the checkout it
    /// stands in, the agent, and the provider session id — the witness a
    /// sleeper is seated again by (t-3058). The seat is resolved from the
    /// terminal under the pane table, like every host fact about a pane.
    WorkerPaneResumed {
        term: u32,
        checkout: String,
        agent: String,
        session_id: String,
        now_ms: i64,
    },
    /// The pane the window seated a sleeper in never started (t-7812): the
    /// sleeper goes back to sleep. A host fact, like the one above, and the
    /// actor proves the seat is not open before it believes it.
    ResumedPaneNeverStarted {
        worker: String,
        now_ms: i64,
    },
    /// A sleeper the grace ran out on: its attempt ends and its death is
    /// announced with the dispatch id a replacement needs (t-3058).
    SleeperExpired {
        worker: String,
        now_ms: i64,
    },
    /// A sleeper that cannot come back, ended and announced with the reason
    /// the moment that is known rather than at the grace (t-7812).
    SleeperUnrecoverable {
        worker: String,
        reason: String,
        now_ms: i64,
    },
    /// A look saw the program a switch's close left behind gone (t-7538):
    /// the hold on the worker's conversation goes. A host fact about the
    /// witness the row holds, and only that witness lifts it.
    WorkerExitSeen {
        worker: String,
        witness: zerocode_core::orchestration::ExitWitness,
        now_ms: i64,
    },
    /// The provider conversation observed in a terminal. The actor resolves
    /// the terminal to its seat while the pane table is locked, so a respawn
    /// cannot redirect the write between lookup and mutation.
    WorkerSessionReported {
        term: u32,
        session: ProviderSession,
        now_ms: i64,
    },
    /// A terminal's process re-entered a conversation nobody named (t-68069):
    /// the letter its coordinator is told. Resolved to its seat the same way.
    WorkerConversationPicked {
        term: u32,
        session: ProviderSession,
        now_ms: i64,
    },
    /// The window reports where a summoned pane actually sits — the
    /// checkout under it, resolved by the split host. The sixth host fact,
    /// and the only road that fact has into the ledger.
    WorkerSeated {
        team: String,
        pane: String,
        checkout: String,
        now_ms: i64,
    },
    /// A coordinator the window restored — a mounted tab, or a `run-use`
    /// from a conversation already bound to the run — sits again in an EMPTY
    /// or vacated seat. The seventh host fact: the window says which leader
    /// pane came back for which run. A held seat is left alone.
    CoordinatorReturned {
        run: String,
        team: String,
        pane: String,
        actor: Option<String>,
        now_ms: i64,
    },
    /// The conversation that wrote from the pane `old` goes on in the pane
    /// `new` (both `team/pane`), and no pane holds `old` any more — the window
    /// saw the same conversation in `new` after a restart minted it again.
    /// The ledger tells `new` so where `old` spoke (`Ledger::seat_continued`).
    SeatContinued {
        old: String,
        new: String,
        now_ms: i64,
    },
    /// The conversation that holds a run's LIVE seat goes on in another leader
    /// pane, and the pane it sat from is no longer that conversation's pane in
    /// the window (t-57705): the window walks the takeover road for it, naming
    /// the holder it replaces in `from`. The holder it saw is the only one it
    /// may replace — a seat that changed hands since is refused, and answered
    /// as an ordinary `moved: false`.
    CoordinatorFollowed {
        run: String,
        team: String,
        pane: String,
        actor: Option<String>,
        from: String,
        reason: String,
        now_ms: i64,
    },
    /// The project a run belongs to, as the window read it (t-65286): an
    /// INFERRED one for a run made before projects were recorded, read off
    /// its own rows, or a STATED one its live coordinator confirmed from a
    /// pane of that project. A run whose project is stated keeps it.
    RunProjectNoted {
        run: String,
        root: String,
        source: zerocode_core::orchestration::project_scope::ProjectSource,
        seat: Option<String>,
        now_ms: i64,
    },
    /// Where a verb from the pane `team/pane`, working in the project `root`,
    /// reaches (t-65286): the run it answers in and that run's project,
    /// whether the caller holds the run's live seat, and the runs of another
    /// project a window verb reaches. A read: nothing moves, and no copy of
    /// the ledger is made for it.
    ProjectReach {
        argv: Vec<String>,
        team: String,
        pane: String,
        actor: Option<String>,
        root: String,
    },
    /// Build a sleeping worker's replacement split under the coordinator
    /// team's live pane-table borrow. This plans only; no ledger row moves
    /// until `WorkerReseated` arrives after the host walk.
    PrepareWorkerReseat {
        run: String,
        worker: String,
        team: String,
        coordinator_pane: String,
        leader_term: u32,
        resume_nudge: String,
    },
    /// The replacement pane exists: move the sleeping worker's durable seat.
    WorkerReseated {
        worker: String,
        team: String,
        pane: String,
        now_ms: i64,
    },
    /// A permanent preflight failure made a sleeping worker impossible to
    /// restore. Close its existing attempt through its dedicated transition.
    FinishSleepingReseat {
        worker: String,
        reason: String,
        now_ms: i64,
    },
    /// The window is about to close a WALLED worker's pane to seat it again
    /// on another account (t-7538): the row sleeps with its attempt open,
    /// so the pane's exit settles nothing and the restore road seats the
    /// same worker. The ledger checks the approval against the row — the
    /// attempt, the coordinator generation, the conversation, the standing
    /// wall — then, holding the pane's incarnation (`seat`, `term`,
    /// `capability`), meets the window at the fence: the rest is written at
    /// the moment the window's CURRENT observation still sees the wall, or
    /// not at all (astra R2). The pane's model and effort ride in the same
    /// transition (astra R5).
    WorkerRestedForSwitch {
        rest: Box<zerocode_core::orchestration::SwitchRest>,
        seat: (String, String),
        term: u32,
        capability: String,
        fence: EffectFence,
        now_ms: i64,
    },
    /// The window moved a Claude account — the default, or one walled pane —
    /// and the ledger writes its receipt once per key (t-7538).
    AccountSwitched {
        receipt: Box<zerocode_core::orchestration::AccountSwitchReceipt>,
        now_ms: i64,
    },
    /// The window's gate judged an attempt past a line, and the ledger writes
    /// its receipt once per key (t-26583).
    GateJudged {
        receipt: Box<zerocode_core::orchestration::GateReceipt>,
        now_ms: i64,
    },
    /// The window ran a landing check, and the ledger writes its evidence once per check id
    /// (t-34501 stage 3).
    LandCheck {
        receipt: Box<zerocode_core::orchestration::land_check::LandCheckReceipt>,
        now_ms: i64,
    },
    /// The window moved an integration batch, and the ledger judges the record against the
    /// batch's own records before it writes its letter (t-45315).
    LandBatch {
        receipt: Box<zerocode_core::orchestration::land_batch::LandBatchReceipt>,
        now_ms: i64,
    },
    /// The person pressed a settle over what is left behind, through the window's own door
    /// (t-71220): the ledger acts on each named task it still reads the way the press was drawn.
    PersonSettle {
        press: zerocode_core::orchestration::settle::SettlePress,
        named: Vec<zerocode_core::orchestration::settle::Named>,
        by: zerocode_core::orchestration::land_batch::PressedBy,
        now_ms: i64,
    },
    /// A pane the plan asked for never opened: the worker row it minted
    /// goes back, durably — the third host fact, and the rollback half of
    /// the effect round trip.
    SeatNeverOpened {
        worker: String,
        prepared: Option<Box<PreparedWorkerStart>>,
        now_ms: i64,
    },
    /// A pane the plan cut and settled never got its worker ready, and was
    /// closed: the worker row goes back like [`Self::SeatNeverOpened`], and
    /// the split the pane came from stops counting as carried out, so the
    /// request that asked for it may cut again (t-76890). One request, so
    /// the rows and the journal move at one revision.
    SeatNeverReady {
        worker: String,
        operation_id: String,
        tombstone_digest: String,
        now_ms: i64,
    },
    /// One federation call, home or worker-server side — a single statement
    /// because the ten calls share one shape: ledger law in, durable iff it
    /// moved, and the transport stays outside the actor entirely.
    Federation(FederationCall),
    /// Reserve one host effect against the current rows, in one
    /// transaction. The digests inside arrived from the lane that will walk
    /// the effect; this door only brackets them with authority and
    /// revision.
    PrepareEffect {
        request: EffectRequest,
        now_ms: i64,
    },
    /// Keep this standing order current through the split lease's host action.
    HandoverSplit {
        prepared: Box<zerocode_core::orchestration::PreparedWorkerStart>,
        operation: String,
        fence: EffectFence,
    },
    /// The lane walked (or failed to walk) the effect; write how it ended.
    SettleEffect {
        permit: EffectPermit,
        settlement: EffectSettlement,
    },
    /// This window just came up: every terminal the last window had is gone,
    /// so every live worker settles at once. The fourth host fact — the
    /// window itself is the host saying "none of those screens exist".
    ///
    /// Called once at boot, AFTER recovery has settled any in-flight effect:
    /// the recovery fence guards this door like every other mutation.
    WindowRestarted {
        now_ms: i64,
    },
    /// A leader's terminal closed, taking its whole team with it: settle the
    /// team's workers and put its standing orders down. The seat itself goes
    /// through [`TerminalGone`]; this carries the dissolution, which the
    /// table cannot answer for once the team is dropped from it.
    ///
    /// [`TerminalGone`]: RuntimeRequest::TerminalGone
    TeamDissolved {
        team: String,
        now_ms: i64,
    },
    /// A `check --wait` woke up: look once more, and if something arrived,
    /// take the delivery and remember the answer under `receipt` — one
    /// transaction, so a second verb cannot land between the answer and the
    /// record that it was given.
    LookAgain {
        waiting: Box<Waiting>,
        receipt: Option<Box<ReceiptKey>>,
        now_ms: i64,
    },
    /// File the receipt of a decision whose effect has now actually
    /// happened — the close that ended a terminal, the wait that timed out
    /// on its own empty answer. The decision is one this actor handed out;
    /// the shell brings it back once the world matches it.
    ServeReceipt {
        decided: Box<Decided>,
        now_ms: i64,
    },
    HandoverRevoked {
        run: String,
        handover: String,
        now_ms: i64,
    },
    /// Settle a worker only while its actual terminal incarnation still stands.
    WorkerTerminalSettled {
        seat: zerocode_core::orchestration::WorkerSeat,
        term: u32,
        capability: String,
        stop: Option<String>,
        screen: Option<String>,
        handover: Option<Box<zerocode_core::orchestration::HandoverPlan>>,
        fence: Option<EffectFence>,
        now_ms: i64,
    },
    /// A planned release could not prove its caller or target. Settle only
    /// that reservation and file its retry answer in the same transaction.
    ReleaseUnobserved {
        decided: Box<Decided>,
        now_ms: i64,
    },
    /// A release read its screen (or could not): write the worker's end.
    /// `screen: Some` is the shell saying the read completed against the
    /// same incarnation it started on; `None` is `release_unknown` — asked
    /// and not answered.
    ReleaseSettled {
        worker: String,
        screen: Option<String>,
        now_ms: i64,
    },
    /// Remember what a named request was told, for an answer built after the
    /// effect — the release's own JSON, which does not exist until the
    /// screen has been read and the terminal closed.
    RememberServed {
        key: Box<ReceiptKey>,
        stdout: String,
        now_ms: i64,
    },
    /// Settle the ONE in-flight operation this actor recovered at boot.
    ///
    /// The permit for a recovered operation never left the actor — handing
    /// it out would be handing out the journal — so the caller can only
    /// bring the OUTCOME, and the actor pairs it with the permit it already
    /// holds. This is the door that lifts the recovery fence; without it a
    /// window that died mid-effect would refuse every mutation forever.
    SettleRecovered {
        settlement: EffectSettlement,
    },
}

impl std::fmt::Debug for RuntimeRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::View => formatter.write_str("RuntimeRequest::View"),
            Self::Plan(command) => command.fmt(formatter),
            Self::GateSession(request) => request.fmt(formatter),
            Self::TerminalGone {
                term,
                screen,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::TerminalGone")
                .field("term", term)
                .field(
                    "screen",
                    &format_args!("<{} bytes>", screen.as_deref().map_or(0, str::len)),
                )
                .field("now_ms", now_ms)
                .finish(),
            Self::PaneTurnEnded {
                term,
                turn_ended_ms,
                interrupted,
                failure,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::PaneTurnEnded")
                .field("term", term)
                .field("turn_ended_ms", turn_ended_ms)
                .field("interrupted", interrupted)
                .field(
                    "failure",
                    &format_args!("<{} bytes>", failure.as_deref().map_or(0, str::len)),
                )
                .field("now_ms", now_ms)
                .finish(),
            Self::QuietSweep { stalled, now_ms } => formatter
                .debug_struct("RuntimeRequest::QuietSweep")
                .field("workers", &stalled.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::IdleSweep { idle, now_ms } => formatter
                .debug_struct("RuntimeRequest::IdleSweep")
                .field("workers", &idle.len())
                .field("now_ms", now_ms)
                .finish(),
            // A count: the witness carries the agent's own words.
            Self::QuotaWalls { walled, now_ms } => formatter
                .debug_struct("RuntimeRequest::QuotaWalls")
                .field("workers", &walled.len())
                .field("now_ms", now_ms)
                .finish(),
            // A count: a witness names a checkout and a head, which are the person's.
            Self::LandingWatch { witnesses, now_ms } => formatter
                .debug_struct("RuntimeRequest::LandingWatch")
                .field("witnesses", &witnesses.len())
                .field("now_ms", now_ms)
                .finish(),
            // A count, for the same reason: a lift carries the agent's words.
            Self::QuotaLifts { lifted, now_ms } => formatter
                .debug_struct("RuntimeRequest::QuotaLifts")
                .field("workers", &lifted.len())
                .field("now_ms", now_ms)
                .finish(),
            // Counts, for the same reason: both carry the agent's words.
            Self::ClassifierDeclines { declined, now_ms } => formatter
                .debug_struct("RuntimeRequest::ClassifierDeclines")
                .field("workers", &declined.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::ModelDeviations { deviated, now_ms } => formatter
                .debug_struct("RuntimeRequest::ModelDeviations")
                .field("switches", &deviated.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::StallCauses { judged, now_ms } => formatter
                .debug_struct("RuntimeRequest::StallCauses")
                .field("workers", &judged.len())
                .field("now_ms", now_ms)
                .finish(),
            // Ids only: the plan carries a task's spec.
            Self::HandoverBegin { plan, now_ms } => formatter
                .debug_struct("RuntimeRequest::HandoverBegin")
                .field("run", &plan.run)
                .field("dispatch", &plan.dispatch)
                .field("now_ms", now_ms)
                .finish(),
            Self::HandoverStep {
                run,
                handover,
                step,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::HandoverStep")
                .field("run", run)
                .field("handover", handover)
                .field("step", &step.name)
                .field("ok", &step.ok)
                .field("now_ms", now_ms)
                .finish(),
            Self::HandoverSettle {
                run,
                handover,
                replacement,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::HandoverSettle")
                .field("run", run)
                .field("handover", handover)
                .field("replaced", &replacement.is_some())
                .field("now_ms", now_ms)
                .finish(),
            // Ids only: the marker carries the provider's sentence.
            Self::ResumeBegin { plan, now_ms } => formatter
                .debug_struct("RuntimeRequest::ResumeBegin")
                .field("run", &plan.run)
                .field("dispatch", &plan.dispatch)
                .field("attempt", &plan.attempt)
                .field("now_ms", now_ms)
                .finish(),
            Self::ResumeSettle {
                run,
                resume,
                outcome,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::ResumeSettle")
                .field("run", run)
                .field("resume", resume)
                .field("submitted", &outcome.submitted)
                .field("typed", &outcome.typed)
                .field("now_ms", now_ms)
                .finish(),
            // Team and pane ids, not prose — nothing here can spill a word
            // an agent wrote.
            Self::ReadinessSweep {
                spoken,
                delivery_failures,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::ReadinessSweep")
                .field("spoken", spoken)
                .field("delivery_failures", delivery_failures)
                .field("now_ms", now_ms)
                .finish(),
            Self::PanesMissing { missing, now_ms } => formatter
                .debug_struct("RuntimeRequest::PanesMissing")
                .field("workers", &missing.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::CheckoutExamined {
                worker,
                examined,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::CheckoutExamined")
                .field("worker", worker)
                .field("examined", examined)
                .field("now_ms", now_ms)
                .finish(),
            Self::PanesSeen { workers, now_ms } => formatter
                .debug_struct("RuntimeRequest::PanesSeen")
                .field("workers", &workers.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::Observation {
                run,
                to,
                body,
                now_ms,
                ..
            } => formatter
                .debug_struct("RuntimeRequest::Observation")
                .field("run", run)
                .field("to", to)
                .field("body_bytes", &body.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::SeatObservation {
                run,
                to,
                body,
                now_ms,
                ..
            } => formatter
                .debug_struct("RuntimeRequest::SeatObservation")
                .field("run", run)
                .field("to", to)
                .field("body_bytes", &body.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::RetentionSweep { now_ms } => formatter
                .debug_struct("RuntimeRequest::RetentionSweep")
                .field("now_ms", now_ms)
                .finish(),
            Self::PaneTakenOver { term, hand, now_ms } => formatter
                .debug_struct("RuntimeRequest::PaneTakenOver")
                .field("term", term)
                .field("hand", hand)
                .field("now_ms", now_ms)
                .finish(),
            Self::PaneAttention {
                term,
                since_ms,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::PaneAttention")
                .field("term", term)
                .field("since_ms", since_ms)
                .field("now_ms", now_ms)
                .finish(),
            Self::DeadlineLook {
                waiting,
                receipt,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::DeadlineLook")
                .field("run_bytes", &waiting.run.len())
                .field("thread", &waiting.thread.is_some())
                .field("receipt", &receipt.is_some())
                .field("now_ms", now_ms)
                .finish(),
            Self::WindowExiting { now_ms } => formatter
                .debug_struct("RuntimeRequest::WindowExiting")
                .field("now_ms", now_ms)
                .finish(),
            Self::WorkerPaneResumed {
                term,
                checkout,
                agent,
                session_id,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::WorkerPaneResumed")
                .field("term", term)
                .field("checkout_bytes", &checkout.len())
                .field("agent", agent)
                .field("session_id_bytes", &session_id.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::ResumedPaneNeverStarted { worker, now_ms } => formatter
                .debug_struct("RuntimeRequest::ResumedPaneNeverStarted")
                .field("worker", worker)
                .field("now_ms", now_ms)
                .finish(),
            Self::SleeperExpired { worker, now_ms } => formatter
                .debug_struct("RuntimeRequest::SleeperExpired")
                .field("worker", worker)
                .field("now_ms", now_ms)
                .finish(),
            Self::SleeperUnrecoverable {
                worker,
                reason,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::SleeperUnrecoverable")
                .field("worker", worker)
                .field("reason_bytes", &reason.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::WorkerExitSeen {
                worker,
                witness,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::WorkerExitSeen")
                .field("worker", worker)
                .field("group", &witness.group)
                .field("now_ms", now_ms)
                .finish(),
            Self::WorkerConversationPicked {
                term,
                session,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::WorkerConversationPicked")
                .field("term", term)
                // The same reason as the report's: lengths, never the id.
                .field("session_bytes", &session.id.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::WorkerSessionReported {
                term,
                session,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::WorkerSessionReported")
                .field("term", term)
                // A provider id is private restart material. Lengths prove the
                // request is bounded without putting the id in a debug log.
                .field("session_bytes", &session.id.len())
                .field(
                    "transcript_bytes",
                    &session.transcript_path.as_ref().map(String::len),
                )
                .field("now_ms", now_ms)
                .finish(),
            Self::Federation(call) => formatter
                .debug_struct("RuntimeRequest::Federation")
                .field("call", &std::mem::discriminant(call))
                .finish(),
            Self::WorkerSeated {
                team,
                pane,
                checkout,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::WorkerSeated")
                .field("team", &team.len())
                .field("pane", &pane.len())
                .field("checkout", &checkout.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::CoordinatorReturned {
                run,
                team,
                pane,
                actor,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::CoordinatorReturned")
                .field("run", run)
                .field("team", &team.len())
                .field("pane", &pane.len())
                .field("named_actor", &actor.is_some())
                .field("now_ms", now_ms)
                .finish(),
            Self::SeatContinued { old, new, now_ms } => formatter
                .debug_struct("RuntimeRequest::SeatContinued")
                .field("old", &old.len())
                .field("new", &new.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::CoordinatorFollowed {
                run,
                team,
                pane,
                actor,
                from,
                reason,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::CoordinatorFollowed")
                .field("run", run)
                .field("team", &team.len())
                .field("pane", &pane.len())
                .field("named_actor", &actor.is_some())
                .field("from", &from.len())
                .field("reason", &reason.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::RunProjectNoted {
                run,
                root,
                source,
                seat,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::RunProjectNoted")
                .field("run", run)
                .field("root", &root.len())
                .field("source", source)
                .field("seat", &seat.as_ref().map(String::len))
                .field("now_ms", now_ms)
                .finish(),
            Self::ProjectReach {
                argv,
                team,
                pane,
                actor,
                root,
            } => formatter
                .debug_struct("RuntimeRequest::ProjectReach")
                .field("verb", &argv.first().map_or("<none>", String::as_str))
                .field("words", &argv.len())
                .field("team_bytes", &team.len())
                .field("pane_bytes", &pane.len())
                .field("named_actor", &actor.is_some())
                .field("root_bytes", &root.len())
                .finish(),
            Self::PrepareWorkerReseat {
                run,
                worker,
                team,
                coordinator_pane,
                leader_term,
                resume_nudge,
            } => formatter
                .debug_struct("RuntimeRequest::PrepareWorkerReseat")
                .field("run_bytes", &run.len())
                .field("worker_bytes", &worker.len())
                .field("team_bytes", &team.len())
                .field("coordinator_pane_bytes", &coordinator_pane.len())
                .field("leader_term", leader_term)
                .field("resume_nudge_bytes", &resume_nudge.len())
                .finish(),
            Self::WorkerReseated {
                worker,
                team,
                pane,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::WorkerReseated")
                .field("worker_bytes", &worker.len())
                .field("team_bytes", &team.len())
                .field("pane_bytes", &pane.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::WorkerRestedForSwitch {
                rest,
                seat,
                term,
                now_ms,
                ..
            } => formatter
                .debug_struct("RuntimeRequest::WorkerRestedForSwitch")
                .field("worker_bytes", &rest.worker.len())
                .field("session_bytes", &rest.session.len())
                .field("seat_bytes", &(seat.0.len() + seat.1.len()))
                .field("term", term)
                .field("now_ms", now_ms)
                .finish(),
            Self::AccountSwitched { receipt, now_ms } => formatter
                .debug_struct("RuntimeRequest::AccountSwitched")
                .field("key_bytes", &receipt.key.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::GateJudged { receipt, now_ms } => formatter
                .debug_struct("RuntimeRequest::GateJudged")
                .field("key_bytes", &receipt.key.len())
                .field("now_ms", now_ms)
                .finish(),
            // Sizes: the evidence names the person's checkout, files and command.
            Self::LandCheck { receipt, now_ms } => formatter
                .debug_struct("RuntimeRequest::LandCheck")
                .field("check_bytes", &receipt.check.len())
                .field("evidence_bytes", &receipt.evidence.len())
                .field("now_ms", now_ms)
                .finish(),
            // Sizes: a record names the person's checkout and the members' heads.
            Self::LandBatch { receipt, now_ms } => formatter
                .debug_struct("RuntimeRequest::LandBatch")
                .field("batch_bytes", &receipt.batch.len())
                .field("generation", &receipt.generation)
                .field("phase", &receipt.record.phase())
                .field("now_ms", now_ms)
                .finish(),
            // A count: the names are the person's own tasks.
            Self::PersonSettle {
                press,
                named,
                now_ms,
                ..
            } => formatter
                .debug_struct("RuntimeRequest::PersonSettle")
                .field("press", press)
                .field("named", &named.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::FinishSleepingReseat {
                worker,
                reason,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::FinishSleepingReseat")
                .field("worker_bytes", &worker.len())
                .field("reason_bytes", &reason.len())
                .field("now_ms", now_ms)
                .finish(),
            /* A worker id is minted from a counter, not typed by a person —
             * but the habit is lengths for anything that names. */
            Self::SeatNeverOpened { worker, now_ms, .. } => formatter
                .debug_struct("RuntimeRequest::SeatNeverOpened")
                .field("worker_bytes", &worker.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::SeatNeverReady {
                worker,
                operation_id,
                tombstone_digest,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::SeatNeverReady")
                .field("worker_bytes", &worker.len())
                .field("operation_bytes", &operation_id.len())
                .field("tombstone_bytes", &tombstone_digest.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::PrepareEffect { request, now_ms } => formatter
                .debug_struct("RuntimeRequest::PrepareEffect")
                .field("request", request)
                .field("now_ms", now_ms)
                .finish(),
            Self::SettleEffect { permit, settlement } => formatter
                .debug_struct("RuntimeRequest::SettleEffect")
                .field("permit", permit)
                .field("settlement", settlement)
                .finish(),
            Self::WindowRestarted { now_ms } => formatter
                .debug_struct("RuntimeRequest::WindowRestarted")
                .field("now_ms", now_ms)
                .finish(),
            Self::TeamDissolved { team, now_ms } => formatter
                .debug_struct("RuntimeRequest::TeamDissolved")
                .field("team_bytes", &team.len())
                .field("now_ms", now_ms)
                .finish(),
            /* An inbox address is a name somebody chose; sizes only, the
             * habit every named thing here keeps. */
            Self::LookAgain {
                waiting,
                receipt,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::LookAgain")
                .field("run_bytes", &waiting.run.len())
                .field("address_bytes", &waiting.address.len())
                .field("kinds", &waiting.kinds.len())
                .field("receipt", &receipt.is_some())
                .field("now_ms", now_ms)
                .finish(),
            /* The decision carries a reply somebody will read on a screen —
             * prose. A log learns that one came back, not what it said. */
            Self::ServeReceipt { decided, now_ms } => formatter
                .debug_struct("RuntimeRequest::ServeReceipt")
                .field("receipt", &decided.receipt.is_some())
                .field("now_ms", now_ms)
                .finish(),
            Self::HandoverRevoked { now_ms, .. } => formatter
                .debug_struct("RuntimeRequest::HandoverRevoked")
                .field("now_ms", now_ms)
                .finish(),
            Self::WorkerTerminalSettled { now_ms, .. } => formatter
                .debug_struct("RuntimeRequest::WorkerTerminalSettled")
                .field("now_ms", now_ms)
                .finish(),
            Self::HandoverSplit { .. } => formatter.write_str("RuntimeRequest::HandoverSplit"),
            Self::ReleaseUnobserved { now_ms, .. } => formatter
                .debug_struct("RuntimeRequest::ReleaseUnobserved")
                .field("now_ms", now_ms)
                .finish(),
            Self::ReleaseSettled {
                worker,
                screen,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::ReleaseSettled")
                .field("worker_bytes", &worker.len())
                .field("screen_bytes", &screen.as_ref().map(String::len))
                .field("now_ms", now_ms)
                .finish(),
            Self::RememberServed {
                key: _,
                stdout,
                now_ms,
            } => formatter
                .debug_struct("RuntimeRequest::RememberServed")
                .field("key", &"<receipt-key>")
                .field("stdout_bytes", &stdout.len())
                .field("now_ms", now_ms)
                .finish(),
            Self::SettleRecovered { settlement } => formatter
                .debug_struct("RuntimeRequest::SettleRecovered")
                .field("settlement", settlement)
                .finish(),
        }
    }
}

/// Typed answer corresponding to one [`RuntimeRequest`].
///
/// Deliberately neither `Clone` nor comparable: an [`Effect`] answer carries
/// an [`EffectPermit`], and a permit is one-use paper — a reply that could
/// be cloned would be a capability that could.
///
/// [`Effect`]: RuntimeReply::Effect
/// The federation verbs, as the actor takes them. Reads carry no clock;
/// mutations do, and are written through before they answer.
#[derive(Debug, Clone)]
pub enum FederationCall {
    EnsureRun {
        home: String,
        now_ms: i64,
    },
    Attach {
        run: String,
        dispatch: String,
        home: String,
        worker: String,
        now_ms: i64,
    },
    Pull {
        dispatch: String,
        home: String,
        after_seq: i64,
        limit: usize,
    },
    Ack {
        dispatch: String,
        home: String,
        through_seq: i64,
        settlements: Vec<zerocode_core::orchestration::Settlement>,
        now_ms: i64,
    },
    Import {
        dispatch: String,
        home: String,
        items: Vec<zerocode_core::orchestration::RelayItem>,
        now_ms: i64,
    },
    Stop {
        dispatch: String,
        home: String,
        now_ms: i64,
    },
    StopUnknown {
        dispatch: String,
        home: String,
        now_ms: i64,
    },
    Absorb {
        run: String,
        dispatch: String,
        items: Vec<zerocode_core::orchestration::RelayItem>,
        now_ms: i64,
    },
    Outbox {
        run: String,
        dispatch: String,
    },
    /// The attach never reached the server whole: unwind the reservation.
    AbortRemote {
        run: String,
        dispatch: String,
        // Boxed: a `Task` carries its closing reason, and the largest variant
        // would otherwise set the size of every call this enum holds.
        task_preimage: Box<zerocode_core::orchestration::Task>,
        now_ms: i64,
    },
    /// Every live remote seat on the home side, for the relay loop.
    HomeSeats,
    Exported {
        run: String,
        dispatch: String,
        through_seq: i64,
        now_ms: i64,
    },
}

/// What one federation call answered with.
#[derive(Debug, Clone)]
pub enum FederationAnswer {
    Run(String),
    Attached,
    Items(Vec<zerocode_core::orchestration::RelayItem>),
    Cursor(i64),
    Stopped {
        state: zerocode_core::orchestration::AttachmentState,
        worker: Option<String>,
    },
    Done,
    /// `(run, dispatch, server, absorbed_seq)` for every open federated
    /// dispatch — the cursor rides along so the relay loop pulls past it
    /// without a second question.
    Seats(Vec<(String, String, String, i64)>),
    /// The ledger's own sentence, carried whole so the transport can hand
    /// it to the far side verbatim — a refusal is an answer, not a fault.
    Refused(String),
}

#[derive(Debug)]
pub enum RuntimeReply {
    GateSession {
        value: serde_json::Value,
        revision: u64,
    },
    /// The verb was carried out AND made durable. A decision that could not be
    /// written never becomes one of these.
    Planned {
        decided: Box<Decided>,
        revision: u64,
    },
    /// A host-only reseat plan. The inner refusal is ledger/catalog prose and
    /// changes nothing; the outer runtime result still protects authority.
    ReseatPlanned {
        decided: Result<Box<Decided>, String>,
        revision: u64,
    },
    /// The ledger, to look at.
    View(RuntimeImage),
    /// A host fact was applied — and made durable iff it moved anything.
    /// `moved: false` is a real answer: the seat had nothing left to
    /// settle, and the revision did not move for it.
    Settled { moved: bool, revision: u64 },
    /// What a person's settle did, task by task — made durable iff it moved
    /// anything (t-71220).
    PersonSettled {
        settled: zerocode_core::orchestration::settle::Settled,
        revision: u64,
    },
    /// A reservation's answer — a handover's or a continuation's: the
    /// receipt row's id, made durable — or `None`, the ledger's own refusal
    /// (the attempt ended, a person took the pane, the ceiling), with nothing
    /// written.
    Reserved { id: Option<String>, revision: u64 },
    /// What the journal said about a reserved effect.
    Effect { begun: BeginEffect, revision: u64 },
    /// What the restart sweep did, durably.
    Swept {
        swept: zerocode_core::orchestration::Restarted,
        revision: u64,
    },
    /// Whom a resumed pane turned out to be — the sleeper seated again by
    /// that witness, durably, or nobody (t-3058).
    Witnessed {
        worker: Option<String>,
        revision: u64,
    },
    /// What a woken wait found: an answer with its delivery taken and its
    /// receipt remembered, or nothing — still waiting, nothing written.
    Looked {
        found: Option<Box<Decided>>,
        revision: u64,
    },
    /// How a released worker ended, in the ledger's own word for it.
    Release { state: WorkerState, revision: u64 },
    /// What a federation call answered, beside the revision it speaks for.
    Federation {
        answer: FederationAnswer,
        revision: u64,
    },
    /// What a retention sweep gave up, beside the revision it speaks for.
    /// Counts only — a sweep never carries a word anybody wrote.
    Retention { swept: Sweep, revision: u64 },
    /// Where a verb reaches across projects, beside the revision it was read
    /// at (t-65286).
    ProjectReach {
        reach: zerocode_core::orchestration::project_scope::Reach,
        revision: u64,
    },
}

impl RuntimeReply {
    /// Which revision this answer speaks for.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        match self {
            Self::Planned { revision, .. }
            | Self::GateSession { revision, .. }
            | Self::ReseatPlanned { revision, .. }
            | Self::Settled { revision, .. }
            | Self::Effect { revision, .. }
            | Self::Swept { revision, .. }
            | Self::Looked { revision, .. }
            | Self::Release { revision, .. }
            | Self::Federation { revision, .. }
            | Self::Retention { revision, .. }
            | Self::Reserved { revision, .. }
            | Self::Witnessed { revision, .. }
            | Self::ProjectReach { revision, .. }
            | Self::PersonSettled { revision, .. } => *revision,
            Self::View(image) => image.revision,
        }
    }
}

/// Non-secret description of an effect that must be reconciled after reopen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeRecovery {
    kind: HostEffectKind,
    state: HostEffectState,
    attempt: u64,
    prepared_revision: u64,
}

impl RuntimeRecovery {
    fn from_permit(permit: &EffectPermit) -> Self {
        Self {
            kind: permit.kind(),
            state: permit.state(),
            attempt: permit.attempt(),
            prepared_revision: permit.prepared_revision(),
        }
    }

    #[must_use]
    pub const fn kind(&self) -> HostEffectKind {
        self.kind
    }

    #[must_use]
    pub const fn state(&self) -> HostEffectState {
        self.state
    }

    #[must_use]
    pub const fn attempt(&self) -> u64 {
        self.attempt
    }

    #[must_use]
    pub const fn prepared_revision(&self) -> u64 {
        self.prepared_revision
    }
}

/// Cloneable read image. Debug exposes sizes and states, never bytes, digests,
/// operation ids, host bindings, or the private authority path.
///
/// The ledger inside is the actor's own, shared rather than copied
/// (t-81273). An image used to carry an export of the rows, and the window
/// rebuilt a ledger of its own out of that export on every revision: three
/// whole ledgers held at rest — the actor's, the export, the window's — for
/// one ledger's worth of facts. The actor writes copy-on-write, so a reader
/// keeps exactly the revision it was handed.
#[derive(Clone)]
pub struct RuntimeImage {
    revision: u64,
    ledger: Arc<Ledger>,
    /// The same rows as tables, exported the first time somebody asks for
    /// them and shared by every clone of this image. A reader that only
    /// walks the ledger never pays for an export.
    projection: Arc<OnceLock<LedgerProjectionV1>>,
    recoveries: Vec<RuntimeRecovery>,
    repairs: Vec<String>,
    /// Whether the window has said its goodbye (t-9091) — not a row, so not
    /// in the projection: the ledger remembers it in-process.
    said_goodbye: bool,
    /// How many times this runtime has copied its ledger so far, because a
    /// write met a reader still holding it (t-81273). Not a fact of the
    /// revision, so two images of one revision may differ here and are
    /// still equal.
    copies: u64,
    /// How this runtime's first write went, once it has made one. Not a fact
    /// of the revision either.
    first_write: Option<FirstWrite>,
}

/// How a runtime's first write after its boot went (t-85378): whether the
/// lists took the digests the store's open made, and how many rows the request
/// that first wrote serialized and hashed. Numbers alone, so the window can
/// keep them in its log without a word any row says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirstWrite {
    pub lists_carried: bool,
    pub rows_digested: u64,
}

impl std::fmt::Debug for RuntimeImage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        /* Counts and states. What the rows SAY — a name somebody typed, an
         * agent's report, an address — never appears here. */
        let runs = self.ledger.runs();
        formatter
            .debug_struct("RuntimeImage")
            .field("revision", &self.revision)
            .field("ledger", &*self.ledger)
            .field(
                "tasks",
                &runs.iter().map(|run| run.tasks.len()).sum::<usize>(),
            )
            .field(
                "workers",
                &runs.iter().map(|run| run.workers.len()).sum::<usize>(),
            )
            .field(
                "messages",
                &runs.iter().map(|run| run.messages().len()).sum::<usize>(),
            )
            .field("recovery_count", &self.recoveries.len())
            .field("repair_count", &self.repairs.len())
            .field("recoveries", &self.recoveries)
            .field("said_goodbye", &self.said_goodbye)
            .field("copies", &self.copies)
            .finish()
    }
}

/// Two images are equal when they say the same: the same revision, the same
/// rows and the same standing recoveries. One ledger shared is equal without
/// a walk; two copies are compared by their rows.
impl PartialEq for RuntimeImage {
    fn eq(&self, other: &Self) -> bool {
        self.revision == other.revision
            && self.recoveries == other.recoveries
            && self.repairs == other.repairs
            && self.said_goodbye == other.said_goodbye
            && (Arc::ptr_eq(&self.ledger, &other.ledger) || self.projection() == other.projection())
    }
}

impl Eq for RuntimeImage {}

impl RuntimeImage {
    /// Which revision these rows are.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// The ledger at this revision — the actor's own, not a copy of it.
    #[must_use]
    pub fn ledger(&self) -> &Arc<Ledger> {
        &self.ledger
    }

    /// The rows themselves, as tables, to look at. Exported on the first ask
    /// and kept with the image; [`Self::ledger`] is the same facts for free.
    #[must_use]
    pub fn projection(&self) -> &LedgerProjectionV1 {
        self.projection.get_or_init(|| self.ledger.export())
    }

    #[must_use]
    pub fn recoveries(&self) -> &[RuntimeRecovery] {
        &self.recoveries
    }

    /// Repairs committed by this boot, for the window's diagnostic log.
    #[must_use]
    pub fn repairs(&self) -> &[String] {
        &self.repairs
    }

    /// Whether the window has said its goodbye (t-9091): its sleepers are
    /// the next window's to seat, and the grace is that window's to spend.
    #[must_use]
    pub const fn said_goodbye(&self) -> bool {
        self.said_goodbye
    }

    /// How this runtime's first write went; `None` until it has made one.
    #[must_use]
    pub const fn first_write(&self) -> Option<FirstWrite> {
        self.first_write
    }

    /// How many times this runtime had copied its ledger when this image was
    /// taken: each a write that met a reader still holding the revision it
    /// was lent (t-81273).
    #[must_use]
    pub const fn copies(&self) -> u64 {
        self.copies
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RuntimeError {
    #[error("the runtime mailbox capacity is outside its bound")]
    InvalidMailboxCapacity,
    #[error("the orchestration ledger has not been imported")]
    MissingLedger,
    #[error("the runtime actor is closed")]
    Closed,
    #[error("the runtime actor panicked and stopped")]
    Panicked,
    #[error("the runtime actor thread could not be created")]
    SpawnFailed,
    #[error("the authority store is unavailable")]
    StoreUnavailable,
    #[error(
        "the authority store failed storage integrity validation (SQLite rows, byte count, or table digests)"
    )]
    StoreCorrupt,
    #[error("the authority store's ledger content violates an invariant: {0}")]
    LedgerInvariant(RebuildError),
    #[error("the runtime request is invalid")]
    InvalidInput,
    #[error("the runtime does not know this team")]
    UnknownTeam,
    /// One answer for unknown team, unknown pane and wrong capability — the
    /// same single sentence the shell has always given, so a caller cannot
    /// probe which of the three it guessed.
    #[error("stale or unauthorized agent pane")]
    UnauthorizedSeat,
    #[error("{0}")]
    GateJobRefused(String),
    /// The ledger refused an integration batch's record, in its own words (t-45315).
    #[error("{0}")]
    LandBatchRefused(String),
    /// The ledger refused a person's settle, in its own words (t-71220).
    #[error("{0}")]
    PersonSettleRefused(String),
    #[error("the seat this worker sits in is open on the host")]
    SeatStillOpen,
    #[error("the runtime revision is stale or non-monotonic")]
    RevisionMismatch,
    #[error("the legacy import conflicts with the durable authority")]
    ImportConflict,
    #[error("the fresh ledger conflicts with the durable authority")]
    InitializationConflict,
    #[error("host-effect recovery must finish before another mutation")]
    RecoveryRequired,
    /// A pane is being cut on the lane RIGHT NOW — a walk to wait out, not a
    /// crash to recover. Kept apart from [`RuntimeError::RecoveryRequired`]
    /// so a caller can wait in line instead of telling the user a recovery
    /// story that is not true.
    #[error("another pane is still being cut — ask again in a moment")]
    EffectInFlight,
    #[error("more than one host effect is in flight for one ledger")]
    MultipleInFlightEffects,
    #[error("the runtime timestamp would move backwards")]
    TimestampRegression,
    #[error("the durable authority changed outside its owner actor")]
    AuthorityChanged,
    #[error("the durable authority refused this transition")]
    AuthorityRejected,
    /// The verb was carried out in memory and the store would not take it.
    ///
    /// Deliberately NOT fatal. The runtime keeps its thread and refuses every
    /// request — reads included — until it can read the store again, because
    /// its ledger is ahead of the disk by exactly the change that did not
    /// land. A passing fault should not cost a restart, and an actor that
    /// closed on one would take the pane table and the launcher with it.
    #[error("the ledger could not be made durable, and nothing will be answered until it can")]
    NotDurable,
}

impl RuntimeError {
    /// Whether this ends the actor, or is answered and survived.
    ///
    /// [`Self::StoreUnavailable`] is NOT fatal, and the write road next door
    /// says why: a refused write poisons the runtime and the next request
    /// takes the disk's word for it, "so a passing failure does not cost a
    /// restart". A store that could not be OPENED deserves the same reading,
    /// and more easily — a connection that never opened read nothing and
    /// wrote nothing, so this actor's state is exactly what it was. Treating
    /// it as fatal promoted a passing condition into a permanent one: a full
    /// disk stopped one sqlite open, the actor returned, and the ledger
    /// stayed shut after the disk was freed, with the window still running
    /// and the database intact (2026-09-18 — `integrity_check: ok`, WAL 0
    /// bytes, nothing left to reopen it but a restart nobody but a person can
    /// order).
    ///
    /// Continuing would be a lie when stored bytes or ledger content are
    /// invalid, ownership changed, or two effects are in flight at once.
    const fn fatal(&self) -> bool {
        matches!(
            self,
            Self::StoreCorrupt
                | Self::LedgerInvariant(_)
                | Self::AuthorityChanged
                | Self::MultipleInFlightEffects
                | Self::Panicked
        )
    }
}

enum ActorCommand {
    Request {
        /* Boxed for the mailbox: `PrepareEffect` carries an
         * `EffectRequest`, and the box keeps every waiting command the size
         * of a pointer instead of the size of the widest variant. */
        request: Box<RuntimeRequest>,
        reply: SyncSender<Result<RuntimeReply, RuntimeError>>,
    },
    Shutdown {
        reply: SyncSender<Result<RuntimeImage, RuntimeError>>,
    },
    #[cfg(test)]
    Hold {
        entered: SyncSender<()>,
        release: Receiver<()>,
        finished: SyncSender<()>,
    },
    #[cfg(test)]
    Panic,
    #[cfg(test)]
    Close,
}

#[derive(Debug, Clone)]
enum TerminalState {
    Running,
    Closed,
    Failed(RuntimeError),
    Panicked,
}

struct Terminal {
    state: Mutex<TerminalState>,
    changed: Condvar,
}

impl Terminal {
    fn new() -> Self {
        Self {
            state: Mutex::new(TerminalState::Running),
            changed: Condvar::new(),
        }
    }

    fn finish(&self, state: TerminalState) {
        let mut current = self.state.lock().unwrap_or_else(|held| held.into_inner());
        *current = state;
        self.changed.notify_all();
    }

    fn failure(&self) -> RuntimeError {
        let mut current = self.state.lock().unwrap_or_else(|held| held.into_inner());
        while matches!(*current, TerminalState::Running) {
            current = self
                .changed
                .wait(current)
                .unwrap_or_else(|held| held.into_inner());
        }
        match &*current {
            TerminalState::Running => unreachable!(),
            TerminalState::Closed => RuntimeError::Closed,
            TerminalState::Failed(error) => error.clone(),
            TerminalState::Panicked => RuntimeError::Panicked,
        }
    }
}

/// Handle to one single-owner runtime thread.
pub struct RuntimeActor {
    sender: Option<SyncSender<ActorCommand>>,
    join: Option<JoinHandle<Result<RuntimeImage, RuntimeError>>>,
    terminal: Arc<Terminal>,
    serving: Arc<Serving>,
}

impl std::fmt::Debug for RuntimeActor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("RuntimeActor(<single-owner-authority>)")
    }
}

impl RuntimeActor {
    /// Start the one thread that owns this ledger.
    ///
    /// The pane table and the launcher come in here rather than with each
    /// command: they move WITH the ledger, because the road moves all three
    /// together and a copy of either living outside would be a second answer
    /// to the same question.
    pub fn start(
        store: &WorkflowStore,
        ledger_id: impl Into<String>,
        boot: RuntimeBoot,
        mailbox_capacity: usize,
        panes: Box<dyn PaneTable>,
        launcher: Box<dyn Launcher + Send>,
    ) -> Result<Self, RuntimeError> {
        if mailbox_capacity == 0 || mailbox_capacity > MAX_RUNTIME_MAILBOX {
            return Err(RuntimeError::InvalidMailboxCapacity);
        }
        let ledger_id = ledger_id.into();
        let store = store.clone();
        let (sender, receiver) = mpsc::sync_channel(mailbox_capacity);
        // Rendezvous replies prevent processed ledger images from accumulating
        // outside the bounded request mailbox when caller threads are paused.
        let (boot_sender, boot_receiver) = mpsc::sync_channel(0);
        let terminal = Arc::new(Terminal::new());
        let thread_terminal = Arc::clone(&terminal);
        let serving = Arc::new(Serving::default());
        let thread_serving = Arc::clone(&serving);
        let join = thread::Builder::new()
            .name("zerocode-runtime-actor".to_string())
            .spawn(move || {
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    actor_main(
                        store,
                        ledger_id,
                        boot,
                        panes,
                        launcher,
                        Mail {
                            receiver,
                            serving: &thread_serving,
                        },
                        boot_sender,
                    )
                }));
                match outcome {
                    Ok(Ok(image)) => {
                        thread_terminal.finish(TerminalState::Closed);
                        Ok(image)
                    }
                    Ok(Err(error)) => {
                        thread_terminal.finish(TerminalState::Failed(error.clone()));
                        Err(error)
                    }
                    Err(_) => {
                        thread_terminal.finish(TerminalState::Panicked);
                        Err(RuntimeError::Panicked)
                    }
                }
            })
            .map_err(|_| RuntimeError::SpawnFailed)?;
        let mut actor = Self {
            sender: Some(sender),
            join: Some(join),
            terminal,
            serving,
        };
        match boot_receiver.recv() {
            Ok(Ok(_)) => Ok(actor),
            Ok(Err(error)) => {
                actor.sender.take();
                let _ = actor.join_actor();
                Err(error)
            }
            Err(_) => {
                let error = actor.terminal.failure();
                actor.sender.take();
                let _ = actor.join_actor();
                Err(error)
            }
        }
    }

    /// What the actor is serving now, for a watcher that must never ask it.
    #[must_use]
    pub fn serving(&self) -> &Serving {
        &self.serving
    }

    pub fn request(&self, request: RuntimeRequest) -> Result<RuntimeReply, RuntimeError> {
        let (reply, answer) = mpsc::sync_channel(0);
        let command = ActorCommand::Request {
            request: Box::new(request),
            reply,
        };
        let sender = self.sender.as_ref().ok_or(RuntimeError::Closed)?;
        /* A full mailbox WAITS instead of refusing. The bound is backpressure
         * — at most `mailbox_capacity` commands queued, callers past that
         * standing in line — not an answer: a window under a burst of verbs
         * would otherwise scatter refusals across whichever callers lost the
         * race, and every one of them would simply have asked again. The
         * wait is bounded by the actor draining, which it always is: the
         * actor never sends into its own mailbox, and no caller holds the
         * pane table while standing here (the table is the actor's to
         * take). */
        if sender.send(command).is_err() {
            return Err(self.terminal.failure());
        }
        answer
            .recv()
            .unwrap_or_else(|_| Err(self.terminal.failure()))
    }

    fn pending_effect(
        &self,
        request: impl FnOnce(EffectFence) -> RuntimeRequest,
    ) -> Result<PendingEffect, RuntimeError> {
        let (entered, at_effect) = mpsc::sync_channel(0);
        let (proceed, ready) = mpsc::sync_channel(1);
        let (reply, answer) = mpsc::sync_channel(0);
        let request = request(EffectFence {
            entered,
            proceed: ready,
        });
        self.sender
            .as_ref()
            .ok_or(RuntimeError::Closed)?
            .send(ActorCommand::Request {
                request: Box::new(request),
                reply,
            })
            .map_err(|_| self.terminal.failure())?;
        Ok(PendingEffect {
            entered: at_effect,
            proceed,
            answer,
        })
    }

    /// The actor owns the current declaration until `apply` returns. The
    /// callback must not call the actor; pane identity is fenced by the split
    /// lease inside it. No host action runs if the queued authority expired.
    pub fn handover_split<R>(
        &self,
        prepared: zerocode_core::orchestration::PreparedWorkerStart,
        operation: String,
        now_ms: i64,
        apply: impl FnOnce() -> R,
    ) -> Result<R, RuntimeError> {
        let pending = self.pending_effect(|fence| RuntimeRequest::HandoverSplit {
            prepared: Box::new(prepared),
            operation,
            fence,
        })?;
        let applied = if pending.entered.recv().is_ok() {
            let applied = apply();
            let _ = pending.proceed.send(now_ms);
            Some(applied)
        } else {
            None
        };
        pending
            .answer
            .recv()
            .unwrap_or_else(|_| Err(self.terminal.failure()))?;
        applied.ok_or(RuntimeError::AuthorityRejected)
    }

    /// The ledger as it stands.
    pub fn view(&self) -> Result<RuntimeImage, RuntimeError> {
        match self.request(RuntimeRequest::View)? {
            RuntimeReply::View(image) => Ok(image),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// Carry out one verb and hand back what was decided.
    ///
    /// What comes back is a decision the store has already accepted. A verb
    /// whose ledger could not be written comes back as an error and its
    /// decision is never seen — the window must not carry out an effect for a
    /// write the disk refused.
    pub fn plan(&self, command: PlanCommand) -> Result<(Box<Decided>, u64), RuntimeError> {
        match self.request(RuntimeRequest::Plan(command))? {
            RuntimeReply::Planned { decided, revision } => Ok((decided, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    pub fn open_gate_session(
        &self,
        owner: PlanCommand,
        intent: zerocode_core::orchestration::gate_reuse::JobIntent,
        manifest: String,
        bootstrap: zerocode_core::orchestration::gate_reuse::BootstrapIdentity,
    ) -> Result<serde_json::Value, RuntimeError> {
        self.gate_session_request(gate_session::Request::Open {
            owner: Box::new(owner),
            intent: Box::new(intent),
            manifest,
            bootstrap: Box::new(bootstrap),
        })
    }

    pub fn bind_gate_session(
        &self,
        job: String,
        capability: String,
        now_ms: i64,
    ) -> Result<serde_json::Value, RuntimeError> {
        self.gate_session_request(gate_session::Request::Bind {
            job,
            capability,
            now_ms,
        })
    }

    pub fn command_gate_session(
        &self,
        job: String,
        body: serde_json::Value,
        now_ms: i64,
    ) -> Result<serde_json::Value, RuntimeError> {
        self.gate_session_request(gate_session::Request::Command { job, body, now_ms })
    }

    pub fn gate_session_alive(&self, job: String, now_ms: i64) -> Result<bool, RuntimeError> {
        self.gate_session_request(gate_session::Request::Alive { job, now_ms })
            .map(|value| value["ok"] == true)
    }

    pub fn close_gate_session(&self, job: String) -> Result<(), RuntimeError> {
        self.gate_session_request(gate_session::Request::Close { job })
            .map(|_| ())
    }

    fn gate_session_request(
        &self,
        request: gate_session::Request,
    ) -> Result<serde_json::Value, RuntimeError> {
        match self.request(RuntimeRequest::GateSession(request))? {
            RuntimeReply::GateSession { value, .. } => Ok(value),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// A terminal the host closed. Answers whether anything settled, and
    /// the revision that answer speaks for.
    pub fn terminal_gone(&self, term: u32, now_ms: i64) -> Result<(bool, u64), RuntimeError> {
        self.terminal_gone_with_archive(term, None, now_ms)
    }

    pub fn terminal_gone_with_archive(
        &self,
        term: u32,
        screen: Option<String>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::TerminalGone {
            term,
            screen,
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// A turn ended in a seat. Answers whether a silence was written, and
    /// the revision that answer speaks for.
    pub fn pane_turn_ended(
        &self,
        term: u32,
        turn_ended_ms: i64,
        interrupted: bool,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::PaneTurnEnded {
            term,
            turn_ended_ms,
            interrupted,
            failure: None,
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// A turn ended in a seat on an error its CLI named (t-69010): the same
    /// transition as [`Self::pane_turn_ended`], with the worker told the turn
    /// FAILED and why instead of that it went quiet.
    pub fn pane_turn_failed(
        &self,
        term: u32,
        turn_ended_ms: i64,
        error: String,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::PaneTurnEnded {
            term,
            turn_ended_ms,
            interrupted: false,
            failure: Some(error),
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The beat's confirmed stall observations. Answers whether a due notice
    /// was written, and the revision that answer speaks for.
    pub fn quiet_sweep(
        &self,
        stalled: Vec<(String, i64)>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::QuietSweep { stalled, now_ms })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The beat's leads at rest (t-15313). Answers whether an idle notice
    /// was written, and the revision that answer speaks for.
    pub fn idle_sweep(
        &self,
        idle: Vec<zerocode_core::orchestration::IdleWorker>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::IdleSweep { idle, now_ms })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The beat's stall-seat readings. Answers whether a notice was written,
    /// and the revision that answer speaks for; the same reading of the same
    /// silence on the next beat moves nothing.
    pub fn stall_causes(
        &self,
        judged: Vec<zerocode_core::orchestration::StallJudged>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::StallCauses { judged, now_ms })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The beat's quota-wall witnesses. Answers whether a notice was
    /// written, and the revision that answer speaks for; the same wall on
    /// the next beat is the same fact and moves nothing.
    pub fn quota_walls(
        &self,
        walled: Vec<zerocode_core::orchestration::QuotaWallWitness>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::QuotaWalls { walled, now_ms })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The beat's look at late landings and runaway branches (t-34501). Answers whether a notice
    /// was written, and the revision that answer speaks for; the same state on the next look is the
    /// same fact and moves nothing.
    pub fn landing_watch(
        &self,
        witnesses: Vec<zerocode_core::orchestration::landing_watch::LandingWitness>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::LandingWatch { witnesses, now_ms })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The beat's lifted walls (t-6427). Answers whether a notice was
    /// written, and the revision that answer speaks for; a wall already told
    /// moves nothing.
    pub fn quota_lifts(
        &self,
        lifted: Vec<zerocode_core::orchestration::QuotaLift>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::QuotaLifts { lifted, now_ms })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The beat's classifier-decline witnesses (t-6747). Answers whether a
    /// notice was written, and the revision that answer speaks for; the same
    /// decline on the next beat is the same fact and moves nothing.
    pub fn classifier_declines(
        &self,
        declined: Vec<zerocode_core::orchestration::ClassifierDeclineWitness>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::ClassifierDeclines { declined, now_ms })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The switches of model the beat read (t-6747). Answers whether a row
    /// was written; a switch already written moves nothing.
    pub fn model_deviations(
        &self,
        deviated: Vec<zerocode_core::orchestration::ModelDeviation>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::ModelDeviations { deviated, now_ms })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// Reserve one handover. Answers the receipt row's id, or `None` when
    /// the ledger refused (the attempt ended, a person took the pane, the
    /// ceiling) and nothing was written — the beat plans again next tick.
    pub fn handover_begin(
        &self,
        plan: zerocode_core::orchestration::HandoverPlan,
        now_ms: i64,
    ) -> Result<(Option<String>, u64), RuntimeError> {
        match self.request(RuntimeRequest::HandoverBegin {
            plan: Box::new(plan),
            now_ms,
        })? {
            RuntimeReply::Reserved { id, revision } => Ok((id, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    pub fn handover_revoke(
        &self,
        run: String,
        handover: String,
        now_ms: i64,
    ) -> Result<(), RuntimeError> {
        self.request(RuntimeRequest::HandoverRevoked {
            run,
            handover,
            now_ms,
        })?;
        Ok(())
    }

    /// One walked step onto a handover's receipt.
    pub fn handover_step(
        &self,
        run: String,
        handover: String,
        step: zerocode_core::orchestration::HandoverStep,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::HandoverStep {
            run,
            handover,
            step,
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// Reserve one transient-error continuation. Answers the receipt row's
    /// id, or `None` when the ledger refused and nothing was written.
    pub fn resume_begin(
        &self,
        plan: zerocode_core::orchestration::ResumePlan,
        now_ms: i64,
    ) -> Result<(Option<String>, u64), RuntimeError> {
        match self.request(RuntimeRequest::ResumeBegin {
            plan: Box::new(plan),
            now_ms,
        })? {
            RuntimeReply::Reserved { id, revision } => Ok((id, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// Settle and deliver a continuation's receipt.
    pub fn resume_settle(
        &self,
        run: String,
        resume: String,
        outcome: zerocode_core::orchestration::ResumeOutcome,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::ResumeSettle {
            run,
            resume,
            outcome,
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The walk is over: settle and deliver the receipt.
    pub fn handover_settle(
        &self,
        run: String,
        handover: String,
        replacement: Option<(String, String)>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::HandoverSettle {
            run,
            handover,
            replacement,
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The beat's readiness sweep. Answers whether anybody was told, and the
    /// revision that answer speaks for. Delivery failures are level-triggered;
    /// the ledger transition makes repeated markers a no-op. `spoken` pairs
    /// each terminal heard with when that sound's state began.
    pub fn readiness_sweep(
        &self,
        spoken: Vec<(u32, i64)>,
        delivery_failures: Vec<(u32, i64)>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::ReadinessSweep {
            spoken,
            delivery_failures,
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// Reconcile confirmed missing panes without changing worker lifecycle.
    pub fn panes_missing(
        &self,
        missing: Vec<(String, i64)>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::PanesMissing { missing, now_ms })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// Clear missing-pane episodes whose panes the host sees again.
    pub fn panes_seen(
        &self,
        workers: Vec<String>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::PanesSeen { workers, now_ms })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The beat's retention sweep.
    ///
    /// Answers what it gave up and the revision that answer speaks for. A
    /// sweep that was not yet due, or that found nothing old enough, is a
    /// no-op: it writes nothing and reports the revision the caller already
    /// knew, so a beat costs a lock and not a disk.
    pub fn checkout_examined(
        &self,
        worker: String,
        examined: zerocode_core::orchestration::Examined,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::CheckoutExamined {
            worker,
            examined,
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// Mail a window observation to a ledger address (t-2733). `moved` is
    /// whether any run seated a reader for it.
    pub fn observation(
        &self,
        to: String,
        body: String,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        self.observation_once(None, to, body, None, now_ms)
    }

    /// `run` is the one run the letter is filed in, or `None` for every run
    /// where `to` resolves (t-35823).
    pub fn observation_once(
        &self,
        run: Option<String>,
        to: String,
        body: String,
        receipt: Option<String>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::Observation {
            run,
            to,
            body,
            receipt,
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// Tell one seat a window observation (t-67064): `to` is that seat's
    /// address in `run`. `moved` is whether the ledger filed it.
    pub fn seat_observation(
        &self,
        run: String,
        to: String,
        body: String,
        receipt: String,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::SeatObservation {
            run,
            to,
            body,
            receipt,
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    pub fn retention_sweep(&self, now_ms: i64) -> Result<(Sweep, u64), RuntimeError> {
        match self.request(RuntimeRequest::RetentionSweep { now_ms })? {
            RuntimeReply::Retention { swept, revision } => Ok((swept, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// A person's hand landed real keys in a terminal. Answers whether a
    /// worker's pane became theirs, and the revision that answer speaks for.
    /// `hand` is the kind of hand, for the run's letter (t-69526).
    pub fn pane_taken_over(
        &self,
        term: u32,
        hand: &str,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::PaneTakenOver {
            term,
            hand: hand.to_string(),
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// A hook report said a seat's composer is waiting on the person since
    /// `since_ms`. Answers whether any asker was told, and the revision
    /// that answer speaks for.
    pub fn pane_attention(
        &self,
        term: u32,
        since_ms: i64,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::PaneAttention {
            term,
            since_ms,
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// A blocking `ask` reached its deadline: one look settles it, and the
    /// answer it goes home with is remembered under `receipt` in the same
    /// transition. `Some` is that answer, `None` when the wait was not a
    /// question's (or its question is no longer in the ledger).
    pub fn deadline_look(
        &self,
        waiting: Waiting,
        receipt: Option<ReceiptKey>,
        now_ms: i64,
    ) -> Result<(Option<Box<Decided>>, u64), RuntimeError> {
        match self.request(RuntimeRequest::DeadlineLook {
            waiting: Box::new(waiting),
            receipt: receipt.map(Box::new),
            now_ms,
        })? {
            RuntimeReply::Looked { found, revision } => Ok((found, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The window is exiting: every seated worker sleeps now (t-3058).
    /// Answers what slept, and the revision that answer speaks for.
    pub fn window_exiting(
        &self,
        now_ms: i64,
    ) -> Result<(zerocode_core::orchestration::Restarted, u64), RuntimeError> {
        match self.request(RuntimeRequest::WindowExiting { now_ms })? {
            RuntimeReply::Swept { swept, revision } => Ok((swept, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The window resumed a conversation into `term` (t-3058). Answers the
    /// sleeper that conversation was, seated again durably — or `None` for
    /// a pane that is nobody's sleeper — and the revision that speaks for.
    pub fn worker_pane_resumed(
        &self,
        term: u32,
        checkout: impl Into<String>,
        agent: impl Into<String>,
        session_id: impl Into<String>,
        now_ms: i64,
    ) -> Result<(Option<String>, u64), RuntimeError> {
        match self.request(RuntimeRequest::WorkerPaneResumed {
            term,
            checkout: checkout.into(),
            agent: agent.into(),
            session_id: session_id.into(),
            now_ms,
        })? {
            RuntimeReply::Witnessed { worker, revision } => Ok((worker, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The pane the window seated a sleeper in never started (t-7812): the
    /// sleeper goes back to sleep, durably. Answers whether it moved, and
    /// the revision that speaks for it; a seat still open is refused.
    pub fn resumed_pane_never_started(
        &self,
        worker: impl Into<String>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::ResumedPaneNeverStarted {
            worker: worker.into(),
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// A sleeper nothing resumed within the grace ends, announced (t-3058).
    pub fn sleeper_expired(
        &self,
        worker: impl Into<String>,
        now_ms: i64,
    ) -> Result<u64, RuntimeError> {
        match self.request(RuntimeRequest::SleeperExpired {
            worker: worker.into(),
            now_ms,
        })? {
            RuntimeReply::Settled { revision, .. } => Ok(revision),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// A sleeper that cannot come back ends now, announced with `reason`
    /// (t-7812).
    pub fn sleeper_unrecoverable(
        &self,
        worker: impl Into<String>,
        reason: impl Into<String>,
        now_ms: i64,
    ) -> Result<u64, RuntimeError> {
        match self.request(RuntimeRequest::SleeperUnrecoverable {
            worker: worker.into(),
            reason: reason.into(),
            now_ms,
        })? {
            RuntimeReply::Settled { revision, .. } => Ok(revision),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The program a switch's close left behind is gone: the hold on
    /// `worker`'s conversation goes (t-7538). Answers whether a hold was
    /// lifted — `false` when the row holds no hold, or another witness.
    pub fn worker_exit_seen(
        &self,
        worker: impl Into<String>,
        witness: zerocode_core::orchestration::ExitWitness,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::WorkerExitSeen {
            worker: worker.into(),
            witness,
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The provider conversation observed in a pane, written durably when
    /// that pane belongs to a ledger worker.
    pub fn worker_session_reported(
        &self,
        term: u32,
        session: ProviderSession,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::WorkerSessionReported {
            term,
            session,
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// A terminal's process re-entered a conversation nobody named (t-68069).
    /// Answers whether a letter was written, and the revision that speaks for.
    pub fn worker_conversation_picked(
        &self,
        term: u32,
        session: ProviderSession,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::WorkerConversationPicked {
            term,
            session,
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// One federation call, ledger law only — the wire stays with the
    /// caller. Mutations are durable before they answer.
    pub fn federation(
        &self,
        call: FederationCall,
    ) -> Result<(FederationAnswer, u64), RuntimeError> {
        match self.request(RuntimeRequest::Federation(call))? {
            RuntimeReply::Federation { answer, revision } => Ok((answer, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The window reports the checkout under a summoned pane. Answers
    /// whether a worker row took the fact, and the revision that answer
    /// speaks for.
    pub fn worker_seated(
        &self,
        team: impl Into<String>,
        pane: impl Into<String>,
        checkout: impl Into<String>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::WorkerSeated {
            team: team.into(),
            pane: pane.into(),
            checkout: checkout.into(),
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The window says a coordinator's leader pane came back for a run.
    /// Answers whether the seat took it — `false` for a held seat, which is
    /// a twin and not the coordinator — and the revision that speaks for.
    pub fn coordinator_returned(
        &self,
        run: impl Into<String>,
        team: impl Into<String>,
        pane: impl Into<String>,
        actor: Option<String>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::CoordinatorReturned {
            run: run.into(),
            team: team.into(),
            pane: pane.into(),
            actor,
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The window says the conversation that wrote from the pane `old` goes
    /// on in the pane `new` (both `team/pane`). Answers whether the ledger
    /// told `new` anything — `false` once it has, everywhere it owed it.
    pub fn seat_continued(
        &self,
        old: impl Into<String>,
        new: impl Into<String>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::SeatContinued {
            old: old.into(),
            new: new.into(),
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The window says the conversation holding a run's live seat goes on in
    /// the leader pane `team/pane`, and that the pane named `from` is no longer
    /// that conversation's pane in the window (t-57705). Answers whether the
    /// seat moved — `false` for a seat that is not `from`'s any more, or a pane
    /// the ledger will not seat — and the revision that speaks for.
    #[allow(clippy::too_many_arguments)]
    pub fn coordinator_followed(
        &self,
        run: impl Into<String>,
        team: impl Into<String>,
        pane: impl Into<String>,
        actor: Option<String>,
        from: impl Into<String>,
        reason: impl Into<String>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::CoordinatorFollowed {
            run: run.into(),
            team: team.into(),
            pane: pane.into(),
            actor,
            from: from.into(),
            reason: reason.into(),
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The window says which project a run belongs to (t-65286): one read
    /// off a run made before projects were recorded — off its workers'
    /// checkouts or its coordinator's pane, `seat` naming that pane — or an
    /// inferred one its live coordinator confirmed from `seat`. Answers
    /// whether the run moved — `false` for a run whose project this note may
    /// not write — and the revision that speaks for.
    pub fn note_run_project(
        &self,
        run: impl Into<String>,
        root: impl Into<String>,
        source: zerocode_core::orchestration::project_scope::ProjectSource,
        seat: Option<String>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::RunProjectNoted {
            run: run.into(),
            root: root.into(),
            source,
            seat,
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// Where a verb from the pane `team/pane`, working in the project `root`,
    /// reaches (t-65286) — read by this actor off the ledger it holds, so the
    /// window's door asks one question per verb rather than copying the
    /// ledger to answer it. An empty root means an unidentified pane: the
    /// reach still reports its run so the boundary can refuse known projects
    /// while allowing an existing participant of an unscoped legacy run.
    pub fn project_reach(
        &self,
        argv: &[String],
        team: &str,
        pane: &str,
        actor: Option<&str>,
        root: &str,
    ) -> Result<zerocode_core::orchestration::project_scope::Reach, RuntimeError> {
        use zerocode_core::orchestration::project_scope::PROJECT_ROOT_MAX;
        if argv.is_empty()
            || argv.len() > MAX_COMMAND_WORDS
            || argv.iter().map(String::len).sum::<usize>() > MAX_COMMAND_BYTES
            || team.is_empty()
            || team.len() > MAX_NAME
            || pane.len() > MAX_NAME
            || actor.is_some_and(|actor| actor.len() > MAX_NAME)
            || root.len() > PROJECT_ROOT_MAX
        {
            return Err(RuntimeError::InvalidInput);
        }
        match self.request(RuntimeRequest::ProjectReach {
            argv: argv.to_vec(),
            team: team.to_string(),
            pane: pane.to_string(),
            actor: actor.map(str::to_string),
            root: root.to_string(),
        })? {
            RuntimeReply::ProjectReach { reach, .. } => Ok(reach),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// Plan one sleeping worker's replacement pane under its coordinator's
    /// current team table.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_worker_reseat(
        &self,
        run: impl Into<String>,
        worker: impl Into<String>,
        team: impl Into<String>,
        coordinator_pane: impl Into<String>,
        leader_term: u32,
        resume_nudge: impl Into<String>,
    ) -> Result<Result<Box<Decided>, String>, RuntimeError> {
        match self.request(RuntimeRequest::PrepareWorkerReseat {
            run: run.into(),
            worker: worker.into(),
            team: team.into(),
            coordinator_pane: coordinator_pane.into(),
            leader_term,
            resume_nudge: resume_nudge.into(),
        })? {
            RuntimeReply::ReseatPlanned { decided, .. } => Ok(decided),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// Make a successful replacement pane the worker's durable seat.
    pub fn worker_reseated(
        &self,
        worker: impl Into<String>,
        team: impl Into<String>,
        pane: impl Into<String>,
        now_ms: i64,
    ) -> Result<u64, RuntimeError> {
        match self.request(RuntimeRequest::WorkerReseated {
            worker: worker.into(),
            team: team.into(),
            pane: pane.into(),
            now_ms,
        })? {
            RuntimeReply::Settled { revision, .. } => Ok(revision),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// Retire a sleeping attempt that cannot ever be restored.
    pub fn finish_sleeping_reseat(
        &self,
        worker: impl Into<String>,
        reason: impl Into<String>,
        now_ms: i64,
    ) -> Result<u64, RuntimeError> {
        match self.request(RuntimeRequest::FinishSleepingReseat {
            worker: worker.into(),
            reason: reason.into(),
            now_ms,
        })? {
            RuntimeReply::Settled { revision, .. } => Ok(revision),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// Put a walled worker to sleep ahead of closing its pane, so the same
    /// worker can be seated again on another account (t-7538) — at the
    /// fence, like a terminal's settlement: the actor takes the request,
    /// checks the approval against the row while it holds the pane's
    /// incarnation, and only then asks `observe` for the window's current
    /// evidence. `observe` calls `commit` once, with the time of use, under
    /// the host's activity and quota locks, and only while both wall
    /// witnesses stand; it must not re-enter the actor. No `commit` is a
    /// refusal, and so is every refusal of the ledger's — `AuthorityRejected`,
    /// with nothing moved.
    pub fn worker_rested_for_switch_fenced(
        &self,
        rest: zerocode_core::orchestration::SwitchRest,
        seat: (String, String),
        term: u32,
        capability: String,
        now_ms: i64,
        observe: impl FnOnce(&mut dyn FnMut(i64)),
    ) -> Result<(WorkerState, u64), RuntimeError> {
        let pending = self.pending_effect(|fence| RuntimeRequest::WorkerRestedForSwitch {
            rest: Box::new(rest),
            seat,
            term,
            capability,
            fence,
            now_ms,
        })?;
        self.observe_terminal(pending, observe)
    }

    /// The receipt for one account move (t-7538). Answers whether a row was
    /// written — the same key again writes none — and the revision.
    pub fn account_switched(
        &self,
        receipt: zerocode_core::orchestration::AccountSwitchReceipt,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::AccountSwitched {
            receipt: Box::new(receipt),
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// The receipt for one gate judgment (t-26583). Answers whether a row was
    /// written — the same key again writes none — and the revision.
    pub fn gate_judged(
        &self,
        receipt: zerocode_core::orchestration::GateReceipt,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::GateJudged {
            receipt: Box::new(receipt),
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// One landing check's evidence (t-34501 stage 3). Answers whether a row was written — the
    /// same check id again writes none — and the revision.
    pub fn land_checked(
        &self,
        receipt: zerocode_core::orchestration::land_check::LandCheckReceipt,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::LandCheck {
            receipt: Box::new(receipt),
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// One record of an integration batch (t-45315). Answers whether a letter was written — the
    /// same record again writes none — and the revision; a record the batch does not take comes
    /// back as [`RuntimeError::LandBatchRefused`] with the ledger's reason.
    pub fn land_batched(
        &self,
        receipt: zerocode_core::orchestration::land_batch::LandBatchReceipt,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::LandBatch {
            receipt: Box::new(receipt),
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// A person's settle over what is left behind (t-71220). Answers what it did, task by task,
    /// and the revision; a press the ledger does not take comes back as
    /// [`RuntimeError::PersonSettleRefused`] with its reason, with nothing written.
    pub fn person_settle(
        &self,
        press: zerocode_core::orchestration::settle::SettlePress,
        named: Vec<zerocode_core::orchestration::settle::Named>,
        by: zerocode_core::orchestration::land_batch::PressedBy,
        now_ms: i64,
    ) -> Result<(zerocode_core::orchestration::settle::Settled, u64), RuntimeError> {
        match self.request(RuntimeRequest::PersonSettle {
            press,
            named,
            by,
            now_ms,
        })? {
            RuntimeReply::PersonSettled { settled, revision } => Ok((settled, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// A pane the plan asked for never opened; the worker row goes back.
    pub fn seat_never_opened(
        &self,
        worker: impl Into<String>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        self.return_unopened(worker.into(), None, now_ms)
    }

    /// Roll back the exact reservation, including any task a delegate created.
    pub fn worker_start_never_opened(
        &self,
        prepared: &PreparedWorkerStart,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        self.return_unopened(
            prepared.worker.clone(),
            Some(Box::new(prepared.clone())),
            now_ms,
        )
    }

    fn return_unopened(
        &self,
        worker: String,
        prepared: Option<Box<PreparedWorkerStart>>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::SeatNeverOpened {
            worker,
            prepared,
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// A pane the plan cut never got its worker ready and was closed: the
    /// worker row goes back and the split `operation_id` names may be asked
    /// for again.
    pub fn seat_never_ready(
        &self,
        worker: impl Into<String>,
        operation_id: impl Into<String>,
        tombstone_digest: impl Into<String>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::SeatNeverReady {
            worker: worker.into(),
            operation_id: operation_id.into(),
            tombstone_digest: tombstone_digest.into(),
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// Reserve one host effect. What comes back is the journal's word on it.
    pub fn prepare_effect(
        &self,
        request: EffectRequest,
        now_ms: i64,
    ) -> Result<(BeginEffect, u64), RuntimeError> {
        match self.request(RuntimeRequest::PrepareEffect { request, now_ms })? {
            RuntimeReply::Effect { begun, revision } => Ok((begun, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// Write how a reserved effect ended.
    pub fn settle_effect(
        &self,
        permit: EffectPermit,
        settlement: EffectSettlement,
    ) -> Result<u64, RuntimeError> {
        match self.request(RuntimeRequest::SettleEffect { permit, settlement })? {
            RuntimeReply::Settled { revision, .. } => Ok(revision),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// This window just came up; settle every worker the last one had — and
    /// keep the ones it can seat again.
    pub fn window_restarted(
        &self,
        now_ms: i64,
    ) -> Result<(zerocode_core::orchestration::Restarted, u64), RuntimeError> {
        match self.request(RuntimeRequest::WindowRestarted { now_ms })? {
            RuntimeReply::Swept { swept, revision } => Ok((swept, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// A leader's death took its team; settle the team's side of the ledger.
    pub fn team_dissolved(
        &self,
        team: impl Into<String>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::TeamDissolved {
            team: team.into(),
            now_ms,
        })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// A woken wait looks again; `Some` took the delivery and remembered it.
    pub fn look_again(
        &self,
        waiting: Waiting,
        receipt: Option<ReceiptKey>,
        now_ms: i64,
    ) -> Result<(Option<Box<Decided>>, u64), RuntimeError> {
        match self.request(RuntimeRequest::LookAgain {
            waiting: Box::new(waiting),
            receipt: receipt.map(Box::new),
            now_ms,
        })? {
            RuntimeReply::Looked { found, revision } => Ok((found, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// File the receipt of a decision whose effect has now happened.
    pub fn serve_receipt(
        &self,
        decided: Box<Decided>,
        now_ms: i64,
    ) -> Result<(bool, u64), RuntimeError> {
        match self.request(RuntimeRequest::ServeReceipt { decided, now_ms })? {
            RuntimeReply::Settled { moved, revision } => Ok((moved, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    pub fn worker_terminal_settled(
        &self,
        effect: Effect,
        screen: Option<String>,
        now_ms: i64,
    ) -> Result<(WorkerState, u64), RuntimeError> {
        if matches!(
            &effect,
            Effect::WorkerTerminal {
                handover: Some(_),
                ..
            }
        ) {
            return Err(RuntimeError::AuthorityRejected);
        }
        self.worker_terminal_settled_fenced(effect, screen, now_ms, |commit| commit(now_ms))
    }

    /// Ask for current host evidence only after this request reaches the actor.
    /// `observe` calls `commit` once, under the host's activity and quota locks,
    /// and keeps those locks until it returns. It must not re-enter the actor.
    pub fn worker_terminal_settled_fenced(
        &self,
        effect: Effect,
        screen: Option<String>,
        now_ms: i64,
        observe: impl FnOnce(&mut dyn FnMut(i64)),
    ) -> Result<(WorkerState, u64), RuntimeError> {
        let Effect::WorkerTerminal {
            seat,
            incarnation: Some(incarnation),
            stop,
            handover,
            ..
        } = effect
        else {
            return Err(RuntimeError::InvalidInput);
        };
        let pending = self.pending_effect(|fence| RuntimeRequest::WorkerTerminalSettled {
            seat,
            term: incarnation.term,
            capability: incarnation.capability,
            stop,
            screen,
            handover,
            fence: Some(fence),
            now_ms,
        })?;
        self.observe_terminal(pending, observe)
    }

    fn observe_terminal(
        &self,
        pending: PendingEffect,
        observe: impl FnOnce(&mut dyn FnMut(i64)),
    ) -> Result<(WorkerState, u64), RuntimeError> {
        let mut answer = None;
        if pending.entered.recv().is_ok() {
            observe(&mut |at_ms| {
                if answer.is_none() {
                    let _ = pending.proceed.send(at_ms);
                    answer = Some(
                        pending
                            .answer
                            .recv()
                            .unwrap_or_else(|_| Err(self.terminal.failure())),
                    );
                }
            });
        }
        // No observation means refusal. Drop the sender before waiting for
        // the reply so the actor cannot remain parked behind a recovered wall.
        drop(pending.proceed);
        match answer.unwrap_or_else(|| {
            pending
                .answer
                .recv()
                .unwrap_or_else(|_| Err(self.terminal.failure()))
        })? {
            RuntimeReply::Release { state, revision } => Ok((state, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    pub fn release_unobserved(
        &self,
        decided: Box<Decided>,
        now_ms: i64,
    ) -> Result<zerocode_core::agent_teams::Reply, RuntimeError> {
        match self.request(RuntimeRequest::ReleaseUnobserved { decided, now_ms })? {
            RuntimeReply::Planned { decided, .. } => Ok(decided.reply),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// A release's read is over; write how the worker ended.
    pub fn release_settled(
        &self,
        worker: impl Into<String>,
        screen: Option<String>,
        now_ms: i64,
    ) -> Result<(WorkerState, u64), RuntimeError> {
        match self.request(RuntimeRequest::ReleaseSettled {
            worker: worker.into(),
            screen,
            now_ms,
        })? {
            RuntimeReply::Release { state, revision } => Ok((state, revision)),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// Remember what a named request was told, for an answer built after
    /// the effect.
    pub fn remember_served(
        &self,
        key: ReceiptKey,
        stdout: impl Into<String>,
        now_ms: i64,
    ) -> Result<u64, RuntimeError> {
        match self.request(RuntimeRequest::RememberServed {
            key: Box::new(key),
            stdout: stdout.into(),
            now_ms,
        })? {
            RuntimeReply::Settled { revision, .. } => Ok(revision),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    /// Settle the one operation recovered at boot; this lifts the fence.
    pub fn settle_recovered(&self, settlement: EffectSettlement) -> Result<u64, RuntimeError> {
        match self.request(RuntimeRequest::SettleRecovered { settlement })? {
            RuntimeReply::Settled { revision, .. } => Ok(revision),
            _ => Err(RuntimeError::AuthorityRejected),
        }
    }

    pub fn shutdown(mut self) -> Result<RuntimeImage, RuntimeError> {
        let Some(sender) = self.sender.take() else {
            return Err(RuntimeError::Closed);
        };
        let (reply, answer) = mpsc::sync_channel(0);
        let sent = sender.send(ActorCommand::Shutdown { reply });
        drop(sender);
        let reply = match sent {
            Ok(()) => answer
                .recv()
                .unwrap_or_else(|_| Err(self.terminal.failure())),
            Err(_) => Err(self.terminal.failure()),
        };
        let joined = self.join_actor();
        match (reply, joined) {
            (_, Err(error)) => Err(error),
            (Err(error), Ok(_)) => Err(error),
            (Ok(_), Ok(image)) => Ok(image),
        }
    }

    fn join_actor(&mut self) -> Result<RuntimeImage, RuntimeError> {
        let Some(join) = self.join.take() else {
            return Err(RuntimeError::Closed);
        };
        join.join().unwrap_or(Err(RuntimeError::Panicked))
    }
}

impl Drop for RuntimeActor {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Everything `verify_authority` compares about one open operation — the
/// A settlement the runtime refused, and the permit if it is still good.
///
/// `permit` is `Some` whenever the row did not move, which is every refusal
/// the journal itself makes: the last fallible step in those doors is the
/// commit, and a commit that fails rolls back, so the row revision the
/// permit names is still the row's own. It is `None` only past that line,
/// where the settlement SUCCEEDED and the bookkeeping after it did not — a
/// different accident, and one no permit can answer.
struct SettleRefused {
    permit: Option<EffectPermit>,
    why: RuntimeError,
}

impl SettleRefused {
    fn spent(why: RuntimeError) -> Box<Self> {
        Box::new(Self { permit: None, why })
    }
}

/// walked one, whose permit left with the caller.
struct WalkMark {
    operation_id: String,
    state: HostEffectState,
    kind: HostEffectKind,
    attempt: u64,
    operation_authority_epoch: u64,
    prepared_revision: u64,
}

impl WalkMark {
    fn of(permit: &EffectPermit) -> Self {
        Self {
            operation_id: permit.operation_id().to_string(),
            state: permit.state(),
            kind: permit.kind(),
            attempt: permit.attempt(),
            operation_authority_epoch: permit.operation_authority_epoch(),
            prepared_revision: permit.prepared_revision(),
        }
    }

    fn matches(&self, durable: &OpenOperation) -> bool {
        durable.operation_id() == self.operation_id
            && durable.state() == self.state
            && durable.kind() == self.kind
            && durable.attempt() == self.attempt
            && durable.operation_authority_epoch() == self.operation_authority_epoch
            && durable.prepared_revision() == self.prepared_revision
    }
}

impl Drop for RuntimeState {
    fn drop(&mut self) {
        /* The window is ending, and the recoveries it never got to settle end
         * with it. That is not a lost permit — the next boot reads the same
         * rows back and is handed them again — but it IS a permit going
         * unspent, and the guard cannot tell "the process is closing" from
         * "somebody forgot" unless this window says which it was. */
        for permit in self.recovery_permits.drain(..) {
            permit.abandon("the window ended before this recovery was settled");
        }
    }
}

/// The actor's ledger, held once and lent to every reader (t-81273).
///
/// Reading is a plain deref. Writing goes through [`Arc::make_mut`]: a ledger
/// no image holds any more is written in place, and one an image still holds
/// is copied once first, so the reader keeps exactly the revision it was
/// handed and the actor writes on its own copy. An image used to cost an
/// export per revision (t-19506) and the window a rebuild beside it; now it
/// costs a reference count, and a copy only for the write that meets a
/// reader still reading.
///
/// Those copies are counted here, per runtime: how often a write met a
/// reader is the price of this design, and a count kept beside the ledger
/// cannot be moved by another ledger in the same process (review P2-1).
struct SharedLedger {
    ledger: Arc<Ledger>,
    copies: u64,
}

impl SharedLedger {
    fn new(ledger: Ledger) -> Self {
        Self {
            ledger: Arc::new(ledger),
            copies: 0,
        }
    }

    /// The disk's ledger in place of this one; the copies stay counted.
    fn replace(&mut self, ledger: Ledger) {
        self.ledger = Arc::new(ledger);
    }

    /// The ledger as it stands, for an image.
    fn lend(&self) -> Arc<Ledger> {
        Arc::clone(&self.ledger)
    }
}

impl std::ops::Deref for SharedLedger {
    type Target = Ledger;

    fn deref(&self) -> &Ledger {
        &self.ledger
    }
}

impl std::ops::DerefMut for SharedLedger {
    fn deref_mut(&mut self) -> &mut Ledger {
        // Nobody hands out a weak reference, so a ledger this runtime cannot
        // borrow mutably is one a reader holds, and `make_mut` copies it.
        if Arc::get_mut(&mut self.ledger).is_none() {
            self.copies += 1;
        }
        Arc::make_mut(&mut self.ledger)
    }
}

struct RuntimeState {
    gate_jobs: gate_session::Jobs,
    journal: EffectJournal,
    lease: AuthorityLease,
    store: WorkflowStore,
    ledger_id: String,
    /// The ledger itself, not a picture of it.
    ///
    /// The owner thread holds the typed rows, and BORROWS the pane table
    /// under its own lock — [`orchestration::plan`] moves both, and a COPY
    /// of the table living here was a second answer to the same question:
    /// the actor kept answering for panes the host had already replaced.
    /// One table, one lock, and this handle is how the actor stands under
    /// it.
    ///
    /// Shared with every image it hands out, and written copy-on-write
    /// ([`SharedLedger`], t-81273).
    ledger: SharedLedger,
    panes: Box<dyn PaneTable>,
    launcher: Box<dyn Launcher + Send>,
    revision: u64,
    /// The last moment this actor stamped into the store, kept so the next
    /// stamp can never stand behind it.
    ///
    /// The store refuses a timestamp behind its head — rightly, a head that
    /// moves backwards is two clocks arguing — but callers read their clocks
    /// BEFORE the mailbox, so two verbs can arrive with their stamps out of
    /// order through no fault of either. The one writer is the place where
    /// order exists, so the one writer is where the clamp lives: a verb's
    /// rows keep the caller's own time, and only the store's stamp is lifted
    /// to "no earlier than the last write".
    stamp: i64,
    /// The one operation THIS actor handed a permit out for and which is
    /// being walked right now — prepared, not yet settled.
    ///
    /// Kept apart from `recovery_permits` on purpose: both look identical to
    /// the journal (`recoverable` answers Prepared and Unknown either way),
    /// and they mean opposite things. A recovered operation is a crash being
    /// reconciled, and every mutation waits for it. A WALKING operation is a
    /// pane being cut on the lane this actor just authorized — and a window
    /// where one spawn froze every other verb would be a window nobody can
    /// type into for as long as a fork takes. Mutations proceed; only a
    /// second EFFECT is refused, by the journal's own single-flight door.
    walking: Option<WalkMark>,
    /// Why this runtime is refusing everything, once it has had to.
    ///
    /// Set when a decision could not be made durable. From then on the
    /// in-memory ledger is AHEAD of the disk, so answering from it would be
    /// showing somebody an effect that never happened — reads included.
    poison: Option<RuntimeError>,
    recovery_permits: Vec<EffectPermit>,
    repairs: Vec<String>,
    /// Whether the boot's ledger took the digests the store's open made.
    lists_carried: bool,
    /// This thread's write work when the boot ended: everything counted after
    /// it is this runtime's own.
    work_at_boot: ledger_store::WriteWork,
    first_write: Option<FirstWrite>,
    /// This process's attachment to the store, held for the actor's life
    /// (t-37679): the actor opens connections per request and closed them
    /// all before the next, so every request rebuilt the WAL index and
    /// checkpointed and deleted the WAL ([`StoreHold`]). Declared last, so
    /// it closes after everything else.
    _store_hold: StoreHold,
}

/// Rebuild one durable generation, repairing only named historical wounds.
///
/// A pre-retention check receipt has no `filed_ms`. If its delivery history
/// disappeared during a disk-full rewrite, its old answer cannot be replayed
/// and its retry key cannot be freed. Core turns exactly those rows into
/// tombstones. A stale derived byte count is accepted only beside at least
/// one such repair; every other mismatch still fails closed. The canonical
/// generation is written before the actor answers its first request. Task
/// repairs never excuse byte-count or digest damage, and neither repair may
/// waive another content invariant or an unsettled host effect.
fn rebuild_stored_ledger(
    journal: &EffectJournal,
    lease: &AuthorityLease,
    mut held: ledger_store::Held,
    now_ms: i64,
) -> Result<(Ledger, u64, Vec<String>, bool), RuntimeError> {
    let receipts = tombstone_unverifiable_legacy_receipts(&mut held.projection);
    if !held.bytes_match && receipts == 0 {
        return Err(RuntimeError::StoreCorrupt);
    }
    let mut repairs = repair_unattempted_dispatched_tasks(&mut held.projection);
    // A store written before the take-back tombstoned its own receipts
    // (2026-09-20) is repaired by the same narrow rule, and says so.
    repairs.extend(tombstone_receipts_of_taken_back_batches(
        &mut held.projection,
    ));
    let ledger = Ledger::rebuild(held.projection).map_err(RuntimeError::LedgerInvariant)?;
    if receipts == 0 && repairs.is_empty() {
        /* The store's open digested the rows it read. When this ledger exports
         * those very rows, its first write carries those digests on and digests
         * only what moved (t-85378). When it exports anything else, nothing is
         * carried, and the first write digests as it always did. */
        let carried = journal.adopt_lists(lease, &ledger.export_marked());
        return Ok((ledger, held.revision, repairs, carried));
    }

    journal
        .advance_ledger(lease, held.revision, &ledger.export_marked(), now_ms)
        .map_err(runtime_error)?;
    let revision = held
        .revision
        .checked_add(1)
        .ok_or(RuntimeError::RevisionMismatch)?;
    Ok((ledger, revision, repairs, false))
}

impl RuntimeState {
    fn boot(
        store: WorkflowStore,
        ledger_id: String,
        boot: RuntimeBoot,
        panes: Box<dyn PaneTable>,
        launcher: Box<dyn Launcher + Send>,
    ) -> Result<Self, RuntimeError> {
        let store_hold = store.hold().map_err(|_| RuntimeError::StoreUnavailable)?;
        let journal = EffectJournal::new(&store);
        let lease = journal
            .claim_authority(&ledger_id, &random_instance_digest(), boot_now_ms(&boot))
            .map_err(runtime_error)?;
        let connection = store
            .connection()
            .map_err(|_| RuntimeError::StoreUnavailable)?;
        let held = ledger_store::read_repairable(&connection, &ledger_id, PROJECTION_SCHEMA)
            .map_err(runtime_error)?;
        /* Seed the timestamp clamp from the DISK, not from zero. The store
         * refuses a head that moves backwards, so a window reopening after
         * the wall clock stepped back (an NTP correction) would otherwise
         * have every mutation refused until real time caught up with the
         * old head. Boot's own writes ride `boot_now_ms`, so that is the
         * floor when it is the later of the two. */
        let disk_stamp = held
            .as_ref()
            .map_or(0, |held| held.updated_at_ms)
            .max(boot_now_ms(&boot));
        let (ledger, revision, repairs, lists_carried) = match (held, boot) {
            /* A fresh start that adopted somebody's ledger is how work
             * disappears without anybody being told. */
            #[cfg(test)]
            (Some(_), RuntimeBoot::Fresh { .. }) => {
                return Err(RuntimeError::InitializationConflict);
            }
            #[cfg(test)]
            (None, RuntimeBoot::Fresh { now_ms }) => {
                let ledger = Ledger::new();
                ledger_store::write(&connection, &ledger_id, 0, 1, &ledger.export(), now_ms)
                    .map_err(runtime_error)?;
                (ledger, 1, Vec::new(), false)
            }
            #[cfg(test)]
            (None, RuntimeBoot::Reopen) => return Err(RuntimeError::MissingLedger),
            /* The store wins over the file, and `legacy` is not looked at:
             * the file already came in once — that is what the stamped
             * digest means — and reading it AGAIN would let a stale copy
             * argue with every revision written since. */
            #[cfg(test)]
            (Some(held), RuntimeBoot::Reopen) => {
                /* The same validation a file gets anywhere else. Rows that
                 * passed the database's own rules can still add up to a ledger
                 * no verb could have produced. */
                rebuild_stored_ledger(&journal, &lease, held, disk_stamp)?
            }
            (Some(held), RuntimeBoot::Cutover { .. }) => {
                rebuild_stored_ledger(&journal, &lease, held, disk_stamp)?
            }
            (
                None,
                RuntimeBoot::Cutover {
                    legacy: Some(carried),
                    now_ms,
                },
            ) => {
                /* Validated BEFORE it is written, with the same eyes rows
                 * get: a file that adds up to a ledger no verb could have
                 * produced is refused here, not imported and refused on
                 * every later boot. */
                let (initial, legacy_digest) = *carried;
                let ledger = Ledger::rebuild(initial).map_err(|_| RuntimeError::InvalidInput)?;
                journal
                    .import_legacy(&lease, &ledger.export(), &legacy_digest, now_ms)
                    .map_err(runtime_error)?;
                (ledger, 0, Vec::new(), false)
            }
            (
                None,
                RuntimeBoot::Cutover {
                    legacy: None,
                    now_ms,
                },
            ) => {
                /* No store and no file is a first boot with a longer name —
                 * and it walks through the journal's own door rather than
                 * writing rows by hand, so a bare boot and an import leave
                 * the same shape behind: a revision-zero image whose first
                 * verb is one. */
                let ledger = Ledger::new();
                journal
                    .initialize_fresh(&lease, &ledger.export(), now_ms)
                    .map_err(runtime_error)?;
                (ledger, 0, Vec::new(), false)
            }
        };
        drop(connection);
        let recovery_permits = journal.recoverable(&lease).map_err(runtime_error)?;
        if recovery_permits.len() > 1 {
            return Err(RuntimeError::MultipleInFlightEffects);
        }
        Ok(Self {
            gate_jobs: Default::default(),
            journal,
            lease,
            store,
            ledger_id,
            ledger: SharedLedger::new(ledger),
            panes,
            launcher,
            revision,
            stamp: disk_stamp,
            walking: None,
            poison: None,
            recovery_permits,
            repairs,
            lists_carried,
            work_at_boot: ledger_store::write_work_here(),
            first_write: None,
            _store_hold: store_hold,
        })
    }

    /// The store's stamp for a mutation the caller clocked at `now_ms` —
    /// never behind the last one this actor wrote.
    fn stamped(&mut self, now_ms: i64) -> i64 {
        self.stamp = self.stamp.max(now_ms);
        self.stamp
    }
    /// The whole ledger, as a reader may see it: the actor's own, lent.
    fn image(&self) -> RuntimeImage {
        RuntimeImage {
            revision: self.revision,
            ledger: self.ledger.lend(),
            projection: Arc::default(),
            recoveries: self
                .recovery_permits
                .iter()
                .map(RuntimeRecovery::from_permit)
                .collect(),
            repairs: self.repairs.clone(),
            said_goodbye: self.ledger.said_goodbye(),
            copies: self.ledger.copies,
            first_write: self.first_write,
        }
    }

    /// Keep what the first request that wrote cost. Read off this thread's
    /// count rather than at each of the doors that write, of which there are
    /// many: every write this runtime makes is made on its own thread.
    fn note_first_write(&mut self) {
        if self.first_write.is_some() {
            return;
        }
        let spent = ledger_store::write_work_here().since(self.work_at_boot);
        if spent.writes > 0 {
            self.first_write = Some(FirstWrite {
                lists_carried: self.lists_carried,
                rows_digested: spent.rows_digested,
            });
        }
    }

    fn verify_authority(&self) -> Result<(), RuntimeError> {
        /* The head row, not the bytes.
         *
         * What this asks is unchanged — has anything but this actor moved the
         * ledger — but it asks it of the revision the tables carry rather than
         * of a serialized image. Reading every row back to compare it would
         * make a question that runs before EVERY request cost the size of the
         * ledger.
         */
        let mut connection = self
            .store
            .connection()
            .map_err(|_| RuntimeError::StoreUnavailable)?;
        let durable = ledger_store::head_revision(&connection, &self.ledger_id)
            .map_err(runtime_error)?
            .ok_or(RuntimeError::AuthorityChanged)?;
        if durable != self.revision {
            return Err(RuntimeError::AuthorityChanged);
        }
        /* DESCRIBED, not granted. This runs before every request and only
         * ever compares fields; asking for permits here minted one per open
         * row per request and dropped them all — a capability spent on a
         * question. On the connection the head row was just read on: the
         * journal is this store's, and one open per request is the rule,
         * not two (t-80605). */
        let recoverable = self
            .journal
            .open_operations_on(&mut connection, &self.lease)
            .map_err(runtime_error)?;
        if recoverable.len() > 1 {
            return Err(RuntimeError::MultipleInFlightEffects);
        }
        /* Every open operation the journal shows must be one this actor
         * already knows — either the recovery it is fencing for, or the walk
         * it handed a permit out for. Anything else, and anything MISSING,
         * is the authority moving outside its owner. */
        let mut walked_seen = false;
        let mut expected = self.recovery_permits.iter();
        for durable in &recoverable {
            if !walked_seen
                && self
                    .walking
                    .as_ref()
                    .is_some_and(|walk| walk.matches(durable))
            {
                walked_seen = true;
                continue;
            }
            let Some(owned) = expected.next() else {
                return Err(RuntimeError::AuthorityChanged);
            };
            if durable.operation_id() != owned.operation_id()
                || durable.state() != owned.state()
                || durable.kind() != owned.kind()
                || durable.attempt() != owned.attempt()
                || durable.operation_authority_epoch() != owned.operation_authority_epoch()
                || durable.prepared_revision() != owned.prepared_revision()
            {
                return Err(RuntimeError::AuthorityChanged);
            }
        }
        if expected.next().is_some() || (self.walking.is_some() && !walked_seen) {
            return Err(RuntimeError::AuthorityChanged);
        }
        Ok(())
    }

    fn request(&mut self, request: RuntimeRequest) -> Result<RuntimeReply, RuntimeError> {
        /* A runtime that could not make its last decision durable answers
         * nothing — reads included.
         *
         * Its ledger is AHEAD of the disk by exactly the change it failed to
         * write, so answering a reader from memory would show them an effect
         * that never happened. The way back is to take the disk's word for it,
         * tried once here on the next request so a passing failure does not
         * cost a restart.
         */
        if let Some(why) = self.poison.clone() {
            /* An authority violation found during recovery keeps its own name:
             * it is not "the write did not land", it is "this is not the
             * ledger this actor owns", and the caller must be able to tell
             * those apart. */
            self.take_the_disks_word(why).map_err(|found| match found {
                RuntimeError::AuthorityChanged
                | RuntimeError::StoreCorrupt
                | RuntimeError::LedgerInvariant(_) => found,
                _ => RuntimeError::NotDurable,
            })?;
        }
        self.verify_authority()?;
        match request {
            RuntimeRequest::View => Ok(RuntimeReply::View(self.image())),
            RuntimeRequest::Plan(command) => {
                let reply = self.carry_out(command);
                self.prune_gate_jobs();
                reply
            }
            RuntimeRequest::GateSession(request) => self.gate_request(request),
            RuntimeRequest::TerminalGone {
                term,
                screen,
                now_ms,
            } => self.seat_gone(term, screen, now_ms),
            RuntimeRequest::PaneTurnEnded {
                term,
                turn_ended_ms,
                interrupted,
                failure,
                now_ms,
            } => self.turn_ended(term, turn_ended_ms, interrupted, failure.as_deref(), now_ms),
            RuntimeRequest::QuietSweep { stalled, now_ms } => self.quiet_swept(&stalled, now_ms),
            RuntimeRequest::IdleSweep { idle, now_ms } => self.idle_swept(&idle, now_ms),
            RuntimeRequest::QuotaWalls { walled, now_ms } => self.quota_walled(&walled, now_ms),
            RuntimeRequest::LandingWatch { witnesses, now_ms } => {
                self.landing_watched(&witnesses, now_ms)
            }
            RuntimeRequest::QuotaLifts { lifted, now_ms } => self.quota_lifted(&lifted, now_ms),
            RuntimeRequest::ClassifierDeclines { declined, now_ms } => {
                self.classifier_declined(&declined, now_ms)
            }
            RuntimeRequest::ModelDeviations { deviated, now_ms } => {
                self.model_deviated(&deviated, now_ms)
            }
            RuntimeRequest::StallCauses { judged, now_ms } => {
                self.stall_causes_judged(&judged, now_ms)
            }
            RuntimeRequest::HandoverBegin { plan, now_ms } => self.handover_begun(&plan, now_ms),
            RuntimeRequest::HandoverStep {
                run,
                handover,
                step,
                now_ms,
            } => self.handover_stepped(&run, &handover, step, now_ms),
            RuntimeRequest::HandoverSettle {
                run,
                handover,
                replacement,
                now_ms,
            } => self.handover_settled(&run, &handover, replacement, now_ms),
            RuntimeRequest::ResumeBegin { plan, now_ms } => self.resume_begun(&plan, now_ms),
            RuntimeRequest::ResumeSettle {
                run,
                resume,
                outcome,
                now_ms,
            } => self.resume_settled(&run, &resume, &outcome, now_ms),
            RuntimeRequest::ReadinessSweep {
                spoken,
                delivery_failures,
                now_ms,
            } => self.readiness_swept(&spoken, &delivery_failures, now_ms),
            RuntimeRequest::PanesMissing { missing, now_ms } => {
                self.panes_missing(&missing, now_ms)
            }
            RuntimeRequest::PanesSeen { workers, now_ms } => self.panes_seen(&workers, now_ms),
            RuntimeRequest::CheckoutExamined {
                worker,
                examined,
                now_ms,
            } => self.checkout_examined(&worker, &examined, now_ms),
            RuntimeRequest::Observation {
                run,
                to,
                body,
                receipt,
                now_ms,
            } => self.observed(run.as_deref(), &to, &body, receipt.as_deref(), now_ms),
            RuntimeRequest::SeatObservation {
                run,
                to,
                body,
                receipt,
                now_ms,
            } => self.seat_observed(&run, &to, &body, &receipt, now_ms),
            RuntimeRequest::RetentionSweep { now_ms } => self.retention_swept(now_ms),
            RuntimeRequest::PaneTakenOver { term, hand, now_ms } => {
                self.pane_taken(term, &hand, now_ms)
            }
            RuntimeRequest::PaneAttention {
                term,
                since_ms,
                now_ms,
            } => self.pane_attention(term, since_ms, now_ms),
            RuntimeRequest::DeadlineLook {
                waiting,
                receipt,
                now_ms,
            } => self.deadline_look(&waiting, receipt.as_deref(), now_ms),
            RuntimeRequest::WindowExiting { now_ms } => self.window_exiting(now_ms),
            RuntimeRequest::WorkerPaneResumed {
                term,
                checkout,
                agent,
                session_id,
                now_ms,
            } => self.worker_pane_resumed(term, &checkout, &agent, &session_id, now_ms),
            RuntimeRequest::ResumedPaneNeverStarted { worker, now_ms } => {
                self.resumed_pane_never_started(&worker, now_ms)
            }
            RuntimeRequest::SleeperExpired { worker, now_ms } => {
                self.sleeper_expired(&worker, now_ms)
            }
            RuntimeRequest::SleeperUnrecoverable {
                worker,
                reason,
                now_ms,
            } => self.sleeper_unrecoverable(&worker, &reason, now_ms),
            RuntimeRequest::WorkerExitSeen {
                worker,
                witness,
                now_ms,
            } => self.worker_exit_seen(&worker, &witness, now_ms),
            RuntimeRequest::WorkerConversationPicked {
                term,
                session,
                now_ms,
            } => self.worker_conversation_picked(term, &session, now_ms),
            RuntimeRequest::WorkerSessionReported {
                term,
                session,
                now_ms,
            } => self.worker_session_reported(term, session, now_ms),
            RuntimeRequest::Federation(call) => self.federation_called(call),
            RuntimeRequest::WorkerSeated {
                team,
                pane,
                checkout,
                now_ms,
            } => self.worker_seat_reported(&team, &pane, &checkout, now_ms),
            RuntimeRequest::CoordinatorReturned {
                run,
                team,
                pane,
                actor,
                now_ms,
            } => self.coordinator_returned(&run, &team, &pane, actor.as_deref(), now_ms),
            RuntimeRequest::SeatContinued { old, new, now_ms } => {
                self.seat_continued(&old, &new, now_ms)
            }
            RuntimeRequest::CoordinatorFollowed {
                run,
                team,
                pane,
                actor,
                from,
                reason,
                now_ms,
            } => self.coordinator_followed(
                &run,
                &team,
                &pane,
                actor.as_deref(),
                &from,
                &reason,
                now_ms,
            ),
            RuntimeRequest::RunProjectNoted {
                run,
                root,
                source,
                seat,
                now_ms,
            } => self.run_project_noted(&run, &root, source, seat.as_deref(), now_ms),
            RuntimeRequest::ProjectReach {
                argv,
                team,
                pane,
                actor,
                root,
            } => Ok(RuntimeReply::ProjectReach {
                reach: zerocode_core::orchestration::project_scope::reach(
                    &self.ledger,
                    &argv,
                    &team,
                    &pane,
                    actor.as_deref(),
                    &root,
                ),
                revision: self.revision,
            }),
            RuntimeRequest::PrepareWorkerReseat {
                run,
                worker,
                team,
                coordinator_pane,
                leader_term,
                resume_nudge,
            } => self.prepare_worker_reseat(
                &run,
                &worker,
                &team,
                &coordinator_pane,
                leader_term,
                &resume_nudge,
            ),
            RuntimeRequest::WorkerReseated {
                worker,
                team,
                pane,
                now_ms,
            } => self.worker_reseated(&worker, &team, &pane, now_ms),
            RuntimeRequest::FinishSleepingReseat {
                worker,
                reason,
                now_ms,
            } => self.finish_sleeping_reseat(&worker, &reason, now_ms),
            RuntimeRequest::WorkerRestedForSwitch {
                rest,
                seat,
                term,
                capability,
                fence,
                now_ms,
            } => self.worker_rested_for_switch(&rest, &seat, term, &capability, fence, now_ms),
            RuntimeRequest::AccountSwitched { receipt, now_ms } => {
                self.account_switched(&receipt, now_ms)
            }
            RuntimeRequest::GateJudged { receipt, now_ms } => self.gate_judged(&receipt, now_ms),
            RuntimeRequest::LandCheck { receipt, now_ms } => self.land_checked(&receipt, now_ms),
            RuntimeRequest::LandBatch { receipt, now_ms } => self.land_batched(&receipt, now_ms),
            RuntimeRequest::PersonSettle {
                press,
                named,
                by,
                now_ms,
            } => self.person_settled(press, &named, &by, now_ms),
            RuntimeRequest::SeatNeverOpened {
                worker,
                prepared,
                now_ms,
            } => self.seat_returned(&worker, prepared.as_deref(), None, now_ms),
            RuntimeRequest::SeatNeverReady {
                worker,
                operation_id,
                tombstone_digest,
                now_ms,
            } => self.seat_never_ready(&worker, &operation_id, &tombstone_digest, now_ms),
            RuntimeRequest::PrepareEffect { request, now_ms } => {
                self.prepare_effect(&request, now_ms)
            }
            RuntimeRequest::SettleEffect { permit, settlement } => {
                self.settle_effect(permit, settlement).map_err(|refused| {
                    let SettleRefused { permit, why } = *refused;
                    if let Some(permit) = permit {
                        /* The caller across the channel cannot be handed a
                         * permit back — a reply carries facts, not
                         * capabilities — so the road for it is the next
                         * boot's, and this window SAYS so rather than letting
                         * it fall. */
                        permit.abandon(
                            "a settlement the runtime refused for a caller across the channel",
                        );
                    }
                    why
                })
            }
            RuntimeRequest::WindowRestarted { now_ms } => self.window_restarted(now_ms),
            RuntimeRequest::TeamDissolved { team, now_ms } => self.team_dissolved(&team, now_ms),
            RuntimeRequest::LookAgain {
                waiting,
                receipt,
                now_ms,
            } => self.look_again(&waiting, receipt.as_deref(), now_ms),
            RuntimeRequest::ServeReceipt { decided, now_ms } => {
                self.serve_receipt(&decided, now_ms)
            }
            RuntimeRequest::HandoverRevoked {
                run,
                handover,
                now_ms,
            } => {
                if now_ms < 0 || run.len() > MAX_NAME || handover.len() > MAX_NAME {
                    return Err(RuntimeError::InvalidInput);
                }
                if !self.recovery_permits.is_empty() {
                    return Err(RuntimeError::RecoveryRequired);
                }
                self.ledger
                    .handover_revoked(&run, &handover, now_ms)
                    .map_err(|_| RuntimeError::AuthorityRejected)?;
                let revision = self.write_through(now_ms)?;
                Ok(RuntimeReply::Settled {
                    moved: true,
                    revision,
                })
            }
            RuntimeRequest::WorkerTerminalSettled {
                seat,
                term,
                capability,
                stop,
                screen,
                handover,
                fence,
                now_ms,
            } => {
                if now_ms < 0 || screen.as_ref().is_some_and(|value| value.len() > MAX_PROSE) {
                    return Err(RuntimeError::InvalidInput);
                }
                if !self.recovery_permits.is_empty() {
                    return Err(RuntimeError::RecoveryRequired);
                }
                if handover.as_ref().is_some_and(|plan| {
                    !self.ledger.run(&plan.run).is_some_and(|run| {
                        zerocode_core::orchestration::handover_order_current(run, plan, false)
                    })
                }) {
                    return Err(RuntimeError::AuthorityRejected);
                }
                if fence.is_none() && handover.is_some() {
                    return Err(RuntimeError::AuthorityRejected);
                }
                let mut fence = fence;
                let mut settled_at_ms = now_ms;
                let mut settled = None;
                let ledger = &mut self.ledger;
                self.panes
                    .with_pane_authority(&seat.team, &seat.pane, &capability, &mut |team| {
                        if team.is_none_or(|team| team.term_of(&seat.pane) != Some(term))
                            || !ledger.worker_terminal_matches(&seat)
                        {
                            return;
                        }
                        if let Some(fence) = fence.take() {
                            let Ok(at_ms) = fence.enter() else {
                                return;
                            };
                            if at_ms < 0 {
                                return;
                            }
                            settled_at_ms = at_ms;
                        }
                        settled = Some(match stop.as_deref() {
                            Some(reason) => ledger.end_attempt(
                                &seat.worker,
                                zerocode_core::orchestration::Ending::Stopped,
                                reason,
                                settled_at_ms,
                            ),
                            None => Ok(match screen.as_ref() {
                                Some(screen) => {
                                    ledger.finish_release(&seat.worker, Some(screen.clone()))
                                }
                                None => ledger.release_unknown(&seat.worker),
                            }),
                        });
                    });
                let state = settled
                    .ok_or(RuntimeError::AuthorityRejected)?
                    .map_err(|_| RuntimeError::AuthorityRejected)?;
                self.ledger.receivers_reconciled(settled_at_ms);
                let revision = self.write_through(settled_at_ms)?;
                Ok(RuntimeReply::Release { state, revision })
            }
            RuntimeRequest::HandoverSplit {
                prepared,
                operation,
                fence,
            } => {
                if !self.recovery_permits.is_empty() {
                    return Err(RuntimeError::RecoveryRequired);
                }
                if self
                    .walking
                    .as_ref()
                    .is_none_or(|walk| walk.operation_id != operation)
                    || self.ledger.run(&prepared.run).is_none_or(|run| {
                        !zerocode_core::orchestration::handover_start_current(run, &prepared)
                    })
                {
                    return Err(RuntimeError::AuthorityRejected);
                }
                fence.enter()?;
                Ok(RuntimeReply::Settled {
                    moved: false,
                    revision: self.revision,
                })
            }
            RuntimeRequest::ReleaseUnobserved {
                mut decided,
                now_ms,
            } => {
                if now_ms < 0 {
                    return Err(RuntimeError::InvalidInput);
                }
                if !self.recovery_permits.is_empty() {
                    return Err(RuntimeError::RecoveryRequired);
                }
                let Effect::WorkerTerminal {
                    seat, stop: None, ..
                } = &decided.effect
                else {
                    return Err(RuntimeError::InvalidInput);
                };
                // The host incarnation may be gone; only the original ledger
                // seat may lose its pending release. Never settle a reseat.
                let worker = self
                    .ledger
                    .runs()
                    .iter()
                    .find_map(|run| run.worker(&seat.worker))
                    .filter(|worker| seat.matches(worker))
                    .ok_or(RuntimeError::AuthorityRejected)?;
                let state = worker.state;
                let state = if state == WorkerState::ReleasePending {
                    let state = self.ledger.release_unknown(&seat.worker);
                    self.ledger.receivers_reconciled(now_ms);
                    state
                } else {
                    state
                };
                decided.reply = zerocode_core::agent_teams::Reply::ok(format!(
                    "{}\n",
                    serde_json::json!({"workerId": seat.worker, "state": state.as_str(), "archived": false})
                ));
                self.ledger.file_receipt(&decided, now_ms);
                let revision = self.write_through(now_ms)?;
                Ok(RuntimeReply::Planned { decided, revision })
            }
            RuntimeRequest::ReleaseSettled {
                worker,
                screen,
                now_ms,
            } => self.release_settled(&worker, screen, now_ms),
            RuntimeRequest::RememberServed {
                key,
                stdout,
                now_ms,
            } => self.remember_served(&key, &stdout, now_ms),
            RuntimeRequest::SettleRecovered { settlement } => self.settle_recovered(settlement),
        }
    }

    /// A terminal the host closed: settle whatever attempt sat in it.
    ///
    /// The seat is resolved and settled UNDER the table lock, exactly the
    /// fence the shell keeps today — a respawn re-points a pane on purpose,
    /// and in any gap between "which seat is term N" and "settle that seat"
    /// the answer can come to mean a different incarnation. The disk write
    /// happens after the lock is given back: the settlement is already
    /// decided, and a refused write poisons the LEDGER only.
    fn seat_gone(
        &mut self,
        term: u32,
        screen: Option<String>,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let ledger = &mut self.ledger;
        let mut moved = false;
        self.panes.with_seat_of_term(term, &mut |seat| {
            if let Some((team, pane)) = seat {
                moved = ledger
                    .terminal_gone_with_archive(team, pane, screen.clone(), now_ms)
                    .is_some();
            }
        });
        if !moved {
            /* Nothing to settle is an answer, not a failure — and not a
             * revision. Writing the same rows again to say so would wake
             * every reader for a ledger that did not move. */
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// A turn ended in a seat: write the worker's silence down, once.
    ///
    /// One fact, read by three rules under one transition — the sound that
    /// retires a readiness window, the silence of an attempt, and the line
    /// to whoever waits on the seat — and all three read it as the seat
    /// stood when the turn ENDED (t-6740 r3): the worker already sitting
    /// there then, and the attempt it was carrying. A late report is never
    /// split between the attempt it ended in and the one the pane carries
    /// when it lands, and it never moves the pane's next occupant at all.
    fn turn_ended(
        &mut self,
        term: u32,
        turn_ended_ms: i64,
        interrupted: bool,
        failure: Option<&str>,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0 || turn_ended_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let ledger = &mut self.ledger;
        let mut moved = false;
        self.panes.with_seat_of_term(term, &mut |seat| {
            if let Some((team, pane)) = seat {
                // Any sound retires the readiness window — an interrupted
                // turn is still an agent that was THERE for it.
                let spoke = ledger.worker_spoke((team, pane), turn_ended_ms);
                // A failed turn is told as one, and its silence is not told
                // again (t-69010).
                let failed = failure.is_some_and(|error| {
                    ledger
                        .worker_turn_failed((team, pane), turn_ended_ms, error, now_ms)
                        .is_some()
                });
                let quiet = ledger
                    .worker_fell_silent((team, pane), turn_ended_ms, interrupted, now_ms)
                    .is_some();
                // And whoever is waiting on this seat is told (t-6740) —
                // under the same transition, so the notice and the silence
                // reach the disk together or not at all.
                let told = ledger.receivers_told_turn_ended(
                    (team, pane),
                    turn_ended_ms,
                    interrupted,
                    now_ms,
                ) > 0;
                moved = failed || quiet || spoke || told;
            }
        });
        if !moved {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// A person took a pane: the seat table turns the terminal into a seat,
    /// and the ledger marks the worker sitting there as the person's.
    fn pane_taken(
        &mut self,
        term: u32,
        hand: &str,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let ledger = &mut self.ledger;
        let mut moved = false;
        self.panes.with_seat_of_term(term, &mut |seat| {
            if let Some((team, pane)) = seat {
                let taken = ledger.worker_taken_over((team, pane));
                // The run hears it in the same write as the mark (t-69526).
                if taken {
                    tell_run_taken_over(ledger, (team, pane), term, hand, now_ms);
                }
                let told = ledger.receivers_told_taken_over((team, pane), now_ms) > 0;
                moved = taken || told;
            }
        });
        if !moved {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// A seat's composer holds a question for the person: tell whoever is
    /// waiting on that seat, once per wait.
    fn pane_attention(
        &mut self,
        term: u32,
        since_ms: i64,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0 || since_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        // A report leaves its lock before it reaches this line, so what it
        // says of a question can arrive after the report of the answer. The
        // thread's last line is the last state the ledger saw the receiver in.
        if !self.panes.attention_stands(term, since_ms) {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let ledger = &mut self.ledger;
        let mut moved = false;
        self.panes.with_seat_of_term(term, &mut |seat| {
            if let Some((team, pane)) = seat {
                moved = ledger.receivers_told_awaiting_input((team, pane), since_ms, now_ms) > 0;
            }
        });
        if !moved {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// A blocking `ask` reached its deadline: ONE look settles it — an
    /// answer that landed after the sleeper's last empty look, a closing, a
    /// receiver gone, and only then a timeout — and the answer that look
    /// gives is the receipt, filed in the same transition as the look, so a
    /// replay of the same named ask says exactly what its caller was told.
    fn deadline_look(
        &mut self,
        waiting: &Waiting,
        receipt: Option<&ReceiptKey>,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let Some(settled) = zerocode_core::orchestration::deadline_look(&self.ledger, waiting)
        else {
            return Ok(RuntimeReply::Looked {
                found: None,
                revision: self.revision,
            });
        };
        let Some(key) = receipt else {
            /* An unnamed ask files nothing: the answer is a read, and a read
             * that wrote nothing speaks for the revision it read. */
            return Ok(RuntimeReply::Looked {
                found: Some(Box::new(settled)),
                revision: self.revision,
            });
        };
        self.ledger.remember_answer(key, &settled, now_ms);
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Looked {
            found: Some(Box::new(settled)),
            revision,
        })
    }

    /// The window says goodbye: the same sweep as `window_restarted` makes
    /// at the next boot, made now for the workers it can keep (t-3058).
    /// Nothing else moves — the boot sweep stays the authority on the rest.
    fn window_exiting(&mut self, now_ms: i64) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let swept = self.ledger.window_exiting(now_ms);
        if !swept.moved {
            return Ok(RuntimeReply::Swept {
                swept,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Swept { swept, revision })
    }

    /// The witness road (t-3058): the terminal resolves to its seat under
    /// the pane table, as every host fact about a pane does, and the ledger
    /// decides whether a sleeper is that conversation. `None` is the
    /// ordinary answer for a conversation a person reopened.
    fn worker_pane_resumed(
        &mut self,
        term: u32,
        checkout: &str,
        agent: &str,
        session_id: &str,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || checkout.is_empty()
            || checkout.len() > MAX_PROSE
            || agent.is_empty()
            || agent.len() > MAX_NAME
            || session_id.is_empty()
            || session_id.len() > MAX_NAME
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let ledger = &mut self.ledger;
        let mut seated = None;
        self.panes.with_seat_of_term(term, &mut |seat| {
            if let Some((team, pane)) = seat {
                seated =
                    ledger.worker_pane_resumed((team, pane), checkout, agent, session_id, now_ms);
            }
        });
        if seated.is_none() {
            return Ok(RuntimeReply::Witnessed {
                worker: None,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Witnessed {
            worker: seated,
            revision,
        })
    }

    /// The witness road's undo (t-7812): the seat a sleeper was written into
    /// before its pane started, taken back when the pane never did. The same
    /// proof `seat_never_opened` asks for, from the same table: a seat the
    /// pane table still maps to a terminal is a pane that exists, and
    /// putting its worker to sleep would take a live conversation's seat.
    fn resumed_pane_never_started(
        &mut self,
        worker: &str,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if worker.is_empty() || worker.len() > MAX_NAME || now_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let seat = self.ledger.runs().iter().find_map(|run| {
            run.worker(worker)
                .map(|one| (one.team.clone(), one.pane.clone()))
        });
        let Some((team, pane)) = seat else {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        };
        let mut seat_open = false;
        self.panes.with_team(&team, &mut |held| {
            if let Some(held) = held {
                seat_open = held.term_of(&pane).is_some();
            }
        });
        if seat_open {
            return Err(RuntimeError::SeatStillOpen);
        }
        if !self.ledger.resumed_pane_never_started(worker) {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// A sleeper past its grace ends through the ledger's own road and is
    /// announced there (t-3058); the refusal for anything but a sleeper is
    /// the ledger's.
    fn sleeper_expired(&mut self, worker: &str, now_ms: i64) -> Result<RuntimeReply, RuntimeError> {
        if worker.is_empty() || worker.len() > MAX_NAME || now_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        self.ledger
            .sleeper_expired(worker, now_ms)
            .map_err(|_| RuntimeError::AuthorityRejected)?;
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// The same ending as [`Self::sleeper_expired`], for a sleeper known not
    /// to be coming back, with the reason why (t-7812).
    fn sleeper_unrecoverable(
        &mut self,
        worker: &str,
        reason: &str,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if worker.is_empty() || worker.len() > MAX_NAME || reason.is_empty() || now_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        self.ledger
            .sleeper_unrecoverable(worker, reason, now_ms)
            .map_err(|_| RuntimeError::AuthorityRejected)?;
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// The hold a switch's close left on a worker, lifted once a look saw
    /// its program gone (t-7538, astra R3). Nothing to lift is an answer,
    /// not an error: two looks may see the same exit.
    fn worker_exit_seen(
        &mut self,
        worker: &str,
        witness: &zerocode_core::orchestration::ExitWitness,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if worker.is_empty()
            || worker.len() > MAX_NAME
            || witness
                .started
                .as_ref()
                .is_some_and(|started| started.len() > MAX_NAME)
            || now_ms < 0
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        if !self.ledger.worker_exit_seen(worker, witness) {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// A provider session observed in a terminal. Seat resolution and the
    /// ledger mutation share the pane-table borrow, closing the respawn gap;
    /// the disk write follows after the host lock is released.
    fn worker_session_reported(
        &mut self,
        term: u32,
        session: ProviderSession,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let ledger = &mut self.ledger;
        let mut moved = false;
        self.panes.with_seat_of_term(term, &mut |seat| {
            if let Some((team, pane)) = seat {
                moved = ledger.worker_session_reported_at((team, pane), session.clone(), now_ms);
            }
        });
        if !moved {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    fn worker_conversation_picked(
        &mut self,
        term: u32,
        session: &ProviderSession,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let ledger = &mut self.ledger;
        let mut moved = false;
        self.panes.with_seat_of_term(term, &mut |seat| {
            if let Some((team, pane)) = seat {
                moved = ledger.worker_conversation_picked((team, pane), session, now_ms);
            }
        });
        if !moved {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// The seat report: the checkout the split host resolved lands on the
    /// worker row it summoned. `moved: false` is the common case and not an
    /// error — every teammate split walks this lane, and most panes are
    /// nobody's worker.
    fn worker_seat_reported(
        &mut self,
        team: &str,
        pane: &str,
        checkout: &str,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0 || team.is_empty() || pane.is_empty() || checkout.is_empty() {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        if !self.ledger.worker_seated((team, pane), checkout) {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// A pane's conversation goes on in another pane (`Ledger::seat_continued`).
    /// Written through only when the ledger filed something; asked again for a
    /// pair it has already told, it answers `moved: false` and writes nothing.
    fn seat_continued(
        &mut self,
        old: &str,
        new: &str,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        let named = |seat: &str| {
            seat.split_once('/').is_some_and(|(team, pane)| {
                !team.is_empty()
                    && team.len() <= MAX_NAME
                    && !pane.is_empty()
                    && pane.len() <= MAX_NAME
            })
        };
        if now_ms < 0 || !named(old) || !named(new) {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        if !self.ledger.seat_continued(old, new, now_ms) {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// A restored coordinator sits again, if the chair is empty. The same
    /// shape as the seat report: `moved: false` is an ordinary answer — the
    /// chair was held, or this pane already holds it.
    fn coordinator_returned(
        &mut self,
        run: &str,
        team: &str,
        pane: &str,
        actor: Option<&str>,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || run.is_empty()
            || run.len() > MAX_NAME
            || team.is_empty()
            || team.len() > MAX_NAME
            || pane.is_empty()
            || pane.len() > MAX_NAME
            || actor.is_some_and(|actor| actor.is_empty() || actor.len() > MAX_NAME)
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let seat = format!("{team}/{pane}");
        // Asked by reference first: the window hands every chair it sees
        // taken over on every beat (t-81273).
        if !self.ledger.chair_empty(run)
            || !self.ledger.coordinator_returned(run, &seat, actor, now_ms)
        {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// A run's project, as the window read it (t-65286). The same shape as
    /// the seat report: `moved: false` is an ordinary answer — the run holds
    /// a project this note may not write, or the seat that confirms is not
    /// the run's live coordinator. A project is `created` only by the
    /// `run-create` that makes the run, never by a note.
    fn run_project_noted(
        &mut self,
        run: &str,
        root: &str,
        source: zerocode_core::orchestration::project_scope::ProjectSource,
        seat: Option<&str>,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        use zerocode_core::orchestration::project_scope::{PROJECT_ROOT_MAX, ProjectSource};
        if now_ms < 0
            || run.is_empty()
            || run.len() > MAX_NAME
            || root.is_empty()
            || root.len() > PROJECT_ROOT_MAX
            || seat.is_some_and(|seat| seat.is_empty() || seat.len() > MAX_NAME)
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let moved = match (source, seat) {
            (ProjectSource::Workers | ProjectSource::Seat, seat) => self
                .ledger
                .infer_run_project(run, root, source, seat, now_ms),
            (ProjectSource::Confirmed, Some(seat)) => {
                self.ledger.confirm_run_project(run, root, seat, now_ms)
            }
            (ProjectSource::Confirmed, None) | (ProjectSource::Created, _) => {
                return Err(RuntimeError::InvalidInput);
            }
        };
        if !moved {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// A live seat follows its conversation into another leader pane, by the
    /// ledger's one road for replacing a live holder (`run-takeover`), with
    /// the window's reason in the holder's handoff receipt (t-57705). A
    /// refusal is an ordinary answer: the seat changed hands since the window
    /// looked, or `team/pane` is a pane the seat refuses.
    #[allow(clippy::too_many_arguments)]
    fn coordinator_followed(
        &mut self,
        run: &str,
        team: &str,
        pane: &str,
        actor: Option<&str>,
        from: &str,
        reason: &str,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || run.is_empty()
            || run.len() > MAX_NAME
            || team.is_empty()
            || team.len() > MAX_NAME
            || pane.is_empty()
            || pane.len() > MAX_NAME
            || from.is_empty()
            || from.len() > MAX_NAME
            || reason.len() > MAX_PROSE
            || actor.is_some_and(|actor| actor.is_empty() || actor.len() > MAX_NAME)
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let seat = format!("{team}/{pane}");
        if self
            .ledger
            .take_over_coordinator(run, &seat, actor, from, reason, now_ms)
            .is_err()
        {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_worker_reseat(
        &mut self,
        run: &str,
        worker: &str,
        team: &str,
        coordinator_pane: &str,
        leader_term: u32,
        resume_nudge: &str,
    ) -> Result<RuntimeReply, RuntimeError> {
        if run.is_empty()
            || worker.is_empty()
            || team.is_empty()
            || coordinator_pane.is_empty()
            || resume_nudge.len() > MAX_PROSE
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let ledger = &self.ledger;
        let launcher = self.launcher.as_ref();
        let mut planned = None;
        let mut coordinator_stands = false;
        self.panes.with_team(team, &mut |found| {
            let Some(found) = found else { return };
            if found.leader_term != leader_term || found.leader_pane != coordinator_pane {
                return;
            }
            coordinator_stands = true;
            planned = Some(ledger.prepare_worker_reseat(
                run,
                worker,
                found,
                coordinator_pane,
                launcher,
                resume_nudge,
            ));
        });
        if !coordinator_stands {
            return Err(RuntimeError::UnauthorizedSeat);
        }
        Ok(RuntimeReply::ReseatPlanned {
            decided: planned
                .expect("the verified coordinator planned")
                .map(Box::new),
            revision: self.revision,
        })
    }

    fn worker_reseated(
        &mut self,
        worker: &str,
        team: &str,
        pane: &str,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if worker.is_empty() || team.is_empty() || pane.is_empty() || now_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let ledger = &mut self.ledger;
        let mut reseated = None;
        self.panes.with_team(team, &mut |found| {
            if found.is_some_and(|held| held.term_of(pane).is_some()) {
                reseated = Some(ledger.worker_reseated(worker, (team, pane), now_ms));
            }
        });
        reseated
            .ok_or(RuntimeError::UnauthorizedSeat)?
            .map_err(|_| RuntimeError::AuthorityRejected)?;
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    fn finish_sleeping_reseat(
        &mut self,
        worker: &str,
        reason: &str,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if worker.is_empty() || reason.is_empty() || now_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        self.ledger
            .finish_sleeping_reseat(worker, reason, now_ms)
            .map_err(|_| RuntimeError::AuthorityRejected)?;
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    fn worker_rested_for_switch(
        &mut self,
        rest: &zerocode_core::orchestration::SwitchRest,
        seat: &(String, String),
        term: u32,
        capability: &str,
        fence: EffectFence,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if [
            rest.worker.as_str(),
            rest.dispatch.as_str(),
            rest.session.as_str(),
            rest.model.as_str(),
            rest.effort.as_str(),
            seat.0.as_str(),
            seat.1.as_str(),
        ]
        .iter()
        .any(|word| word.is_empty() || word.len() > MAX_NAME)
            || now_ms < 0
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let mut fence = Some(fence);
        let mut rested = None;
        let mut rested_at_ms = now_ms;
        let ledger = &mut self.ledger;
        self.panes
            .with_pane_authority(&seat.0, &seat.1, capability, &mut |team| {
                // The pane this request names is still that pane, the
                // worker still sits in it, and the ledger would rest it —
                // all before the host is asked anything.
                let seated = ledger.runs().iter().any(|run| {
                    run.worker(&rest.worker)
                        .is_some_and(|row| row.team == seat.0 && row.pane == seat.1)
                });
                if !seated
                    || team.is_none_or(|team| team.term_of(&seat.1) != Some(term))
                    || ledger.may_rest_for_account_switch(rest, now_ms).is_err()
                {
                    return;
                }
                let Some(fence) = fence.take() else {
                    return;
                };
                let Ok(at_ms) = fence.enter() else {
                    return;
                };
                if at_ms < 0 {
                    return;
                }
                rested_at_ms = at_ms;
                rested = Some(ledger.worker_rested_for_account_switch(rest, at_ms));
            });
        rested
            .ok_or(RuntimeError::AuthorityRejected)?
            .map_err(|_| RuntimeError::AuthorityRejected)?;
        let revision = self.write_through(rested_at_ms)?;
        Ok(RuntimeReply::Release {
            state: WorkerState::Sleeping,
            revision,
        })
    }

    fn account_switched(
        &mut self,
        receipt: &zerocode_core::orchestration::AccountSwitchReceipt,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || receipt.key.is_empty()
            || receipt.key.len() > MAX_NAME
            || receipt
                .to_account
                .as_ref()
                .is_some_and(|to| to.len() > MAX_NAME)
            || receipt
                .from_account
                .as_ref()
                .is_some_and(|from| from.len() > MAX_NAME)
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let written = self
            .ledger
            .account_switched(receipt, now_ms)
            .map_err(|_| RuntimeError::AuthorityRejected)?;
        if written.is_empty() {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    fn land_checked(
        &mut self,
        receipt: &zerocode_core::orchestration::land_check::LandCheckReceipt,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || [&receipt.run, &receipt.task, &receipt.check]
                .iter()
                .any(|name| name.is_empty() || name.len() > MAX_NAME)
            || receipt.evidence.is_empty()
            || receipt.evidence.len() > MAX_PROSE
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let written = self
            .ledger
            .land_checked(receipt, now_ms)
            .map_err(|_| RuntimeError::AuthorityRejected)?;
        if written.is_none() {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    fn land_batched(
        &mut self,
        receipt: &zerocode_core::orchestration::land_batch::LandBatchReceipt,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || [&receipt.run, &receipt.batch]
                .iter()
                .any(|name| name.is_empty() || name.len() > MAX_NAME)
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let written = self
            .ledger
            .land_batched(receipt, now_ms)
            .map_err(RuntimeError::LandBatchRefused)?;
        if written.letters.is_empty() {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    fn person_settled(
        &mut self,
        press: zerocode_core::orchestration::settle::SettlePress,
        named: &[zerocode_core::orchestration::settle::Named],
        by: &zerocode_core::orchestration::land_batch::PressedBy,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || named.iter().any(|one| {
                [&one.run, &one.task]
                    .iter()
                    .any(|name| name.is_empty() || name.len() > MAX_NAME)
            })
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let settled = self
            .ledger
            .person_settle(press, named, by, now_ms)
            .map_err(RuntimeError::PersonSettleRefused)?;
        if !settled.moved() {
            return Ok(RuntimeReply::PersonSettled {
                settled,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::PersonSettled { settled, revision })
    }

    fn gate_judged(
        &mut self,
        receipt: &zerocode_core::orchestration::GateReceipt,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0 || receipt.key.is_empty() || receipt.key.len() > MAX_NAME {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let written = self
            .ledger
            .gate_judged(receipt, now_ms)
            .map_err(|_| RuntimeError::AuthorityRejected)?;
        if written.is_none() {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// Walk one federation call through the ledger. Refusals become
    /// `LedgerRefused` so the transport can hand the sentence to the far
    /// side verbatim; mutations write through before answering, and a
    /// mutation that moved nothing (a skipped repeat) still answers with
    /// the standing cursor.
    fn federation_called(&mut self, call: FederationCall) -> Result<RuntimeReply, RuntimeError> {
        use FederationAnswer as Answer;
        use FederationCall as Call;
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        macro_rules! law {
            ($fallible:expr) => {
                match $fallible {
                    Ok(value) => value,
                    Err(why) => {
                        return Ok(RuntimeReply::Federation {
                            answer: Answer::Refused(why),
                            revision: self.revision,
                        });
                    }
                }
            };
        }
        let (answer, wrote_ms) = match call {
            Call::EnsureRun { home, now_ms } => {
                let id = self.ledger.ensure_federation_run(&home, now_ms);
                (Answer::Run(id), Some(now_ms))
            }
            Call::Attach {
                run,
                dispatch,
                home,
                worker,
                now_ms,
            } => {
                law!(
                    self.ledger
                        .attach_federated(&run, &dispatch, &home, &worker, now_ms)
                );
                (Answer::Attached, Some(now_ms))
            }
            Call::Pull {
                dispatch,
                home,
                after_seq,
                limit,
            } => {
                let items = law!(
                    self.ledger
                        .federation_pull(&dispatch, &home, after_seq, limit)
                );
                (Answer::Items(items), None)
            }
            Call::Ack {
                dispatch,
                home,
                through_seq,
                settlements,
                now_ms,
            } => {
                let cursor =
                    law!(
                        self.ledger
                            .federation_ack(&dispatch, &home, through_seq, &settlements)
                    );
                (Answer::Cursor(cursor), Some(now_ms))
            }
            Call::Import {
                dispatch,
                home,
                items,
                now_ms,
            } => {
                let cursor = law!(
                    self.ledger
                        .federation_import(&dispatch, &home, &items, now_ms)
                );
                (Answer::Cursor(cursor), Some(now_ms))
            }
            Call::Stop {
                dispatch,
                home,
                now_ms,
            } => {
                let (state, worker) = law!(self.ledger.federation_stop(&dispatch, &home));
                (Answer::Stopped { state, worker }, Some(now_ms))
            }
            Call::StopUnknown {
                dispatch,
                home,
                now_ms,
            } => {
                law!(self.ledger.federation_stop_unknown(&dispatch, &home));
                (Answer::Done, Some(now_ms))
            }
            Call::Absorb {
                run,
                dispatch,
                items,
                now_ms,
            } => {
                let cursor = law!(
                    self.ledger
                        .federation_absorb(&run, &dispatch, &items, now_ms)
                );
                (Answer::Cursor(cursor), Some(now_ms))
            }
            Call::Outbox { run, dispatch } => (
                Answer::Items(self.ledger.federation_outbox(&run, &dispatch)),
                None,
            ),
            Call::AbortRemote {
                run,
                dispatch,
                task_preimage,
                now_ms,
            } => {
                law!(
                    self.ledger
                        .abort_remote_start(&run, &dispatch, &task_preimage)
                );
                (Answer::Done, Some(now_ms))
            }
            Call::HomeSeats => {
                let seats = self
                    .ledger
                    .runs()
                    .iter()
                    .flat_map(|run| {
                        run.dispatches
                            .iter()
                            .filter(|held| held.is_open())
                            .filter_map(|held| {
                                held.remote.as_ref().map(|seat| {
                                    (
                                        run.id.clone(),
                                        held.id.clone(),
                                        seat.server.clone(),
                                        seat.absorbed_seq,
                                    )
                                })
                            })
                            .collect::<Vec<_>>()
                    })
                    .collect();
                (Answer::Seats(seats), None)
            }
            Call::Exported {
                run,
                dispatch,
                through_seq,
                now_ms,
            } => {
                self.ledger
                    .federation_exported(&run, &dispatch, through_seq);
                (Answer::Done, Some(now_ms))
            }
        };
        let revision = match wrote_ms {
            Some(now_ms) => self.write_through(now_ms)?,
            None => self.revision,
        };
        Ok(RuntimeReply::Federation { answer, revision })
    }

    /// The readiness sweep: silent summonses past their window are reported
    /// to their coordinators, once each, and the windows retire with the
    /// report. `spoken` carries panes the window heard since the last beat.
    fn readiness_swept(
        &mut self,
        spoken: &[(u32, i64)],
        delivery_failures: &[(u32, i64)],
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || spoken.iter().any(|(_, heard_ms)| *heard_ms < 0)
            || delivery_failures.iter().any(|(_, since_ms)| *since_ms < 0)
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        // Delivery failures are observed first and sounds second. A marker can
        // disappear between the filesystem sweep and this request because the
        // successful hook that removed it is already queued; when both facts
        // share one beat, the real payload is the later and stronger word.
        //
        // Each fact is asked of the ledger by reference before it is written:
        // this runs on every beat, and a write taken while a reader holds the
        // ledger copies the whole of it (t-81273).
        let ledger = &mut self.ledger;
        let mut retired = false;
        for (term, since_ms) in delivery_failures {
            self.panes.with_seat_of_term(*term, &mut |seat| {
                if let Some(seat) = seat
                    && ledger.hook_failure_due(seat)
                {
                    retired |= ledger.worker_hook_delivery_failed(seat, *since_ms);
                }
            });
        }
        // The window speaks in terminals; the seat table turns each into a
        // `(team, pane)` the ledger knows — the same turning `turn_ended`
        // does, under the same lock — and the ledger reads each sound at the
        // moment its state began, as `turn_ended` reads the turn's end: a
        // late sound from a pane's last occupant never retires the next
        // one's window (t-6740 r3).
        for (term, heard_ms) in spoken {
            self.panes.with_seat_of_term(*term, &mut |seat| {
                if let Some(seat) = seat
                    && ledger.sound_due(seat, *heard_ms)
                {
                    retired |= ledger.worker_spoke(seat, *heard_ms);
                }
            });
        }
        let told = if self.ledger.workers_overdue_due(now_ms) {
            self.ledger.workers_overdue(now_ms)
        } else {
            0
        };
        // `spoken` may have retired windows without telling anybody — that
        // is a write too, and one worth making durable so a restart does not
        // resurrect a window its worker already answered.
        //
        // A beat that retired nothing and told nothing changed nothing, and
        // this runs on EVERY beat: writing through here rewrote the whole
        // ledger and moved its revision once a second on an idle window
        // (t-19506), and every revision is a full export, rebuild and
        // validation for each reader downstream. A sound that retired no
        // window is no write either (t-81273).
        if !retired && told == 0 {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: told > 0,
            revision,
        })
    }

    /// Write only notices that are due in the durable quiet episode.
    fn quiet_swept(
        &mut self,
        stalled: &[(String, i64)],
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || stalled.len() > MAX_LIST
            || stalled.iter().any(|(worker, since_ms)| {
                worker.is_empty() || worker.len() > MAX_NAME || *since_ms < 0
            })
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        if !self.ledger.quiet_news_due(stalled, now_ms) {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let told = self.ledger.workers_stalled(stalled, now_ms)
            + self.ledger.receivers_told_stalled(stalled, now_ms);
        if told == 0 {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// Write the idle notices due in the durable quiet episodes (t-15313):
    /// a notice and nothing else — no attempt, task or terminal moves on a
    /// rest, because idle is not done.
    fn idle_swept(
        &mut self,
        idle: &[zerocode_core::orchestration::IdleWorker],
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || idle.len() > MAX_LIST
            || idle.iter().any(|one| {
                one.worker.is_empty() || one.worker.len() > MAX_NAME || one.rested_ms < 0
            })
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        if !self.ledger.idle_news_due(idle, now_ms) {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let told = self.ledger.workers_idle(idle, now_ms);
        if told == 0 {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// Write one `quota_walled` notice per walled attempt, and nothing for
    /// a wall already written down.
    fn quota_walled(
        &mut self,
        walled: &[zerocode_core::orchestration::QuotaWallWitness],
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || walled.len() > MAX_LIST
            || walled
                .iter()
                .any(|one| one.worker.is_empty() || one.worker.len() > MAX_NAME)
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        if !self.ledger.quota_walls_due(walled, now_ms) {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let told = self.ledger.workers_quota_walled(walled, now_ms);
        if told == 0 {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// Hold the ledger's record against the window's git facts, and write what is late.
    fn landing_watched(
        &mut self,
        witnesses: &[zerocode_core::orchestration::landing_watch::LandingWitness],
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || witnesses.len() > MAX_LANDING_WITNESSES
            || witnesses
                .iter()
                .any(|one| one.checkout.is_empty() || one.checkout.len() > MAX_PROSE)
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let told = self.ledger.landing_watch(witnesses, now_ms);
        if told == 0 {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    fn quota_lifted(
        &mut self,
        lifted: &[zerocode_core::orchestration::QuotaLift],
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || lifted.len() > MAX_LIST
            || lifted.iter().any(|one| {
                [&one.worker, &one.wall, &one.marker.source]
                    .iter()
                    .any(|name| name.is_empty() || name.len() > MAX_NAME)
                    || one.marker.line.as_str().len() > MAX_PROSE
            })
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        if !self.ledger.quota_lifts_due(lifted, now_ms) {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let told = self.ledger.workers_quota_lifted(lifted, now_ms);
        if told == 0 {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    fn classifier_declined(
        &mut self,
        declined: &[zerocode_core::orchestration::ClassifierDeclineWitness],
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || declined.len() > MAX_LIST
            || declined.iter().any(|one| {
                [&one.worker, &one.record.source, &one.record.key]
                    .iter()
                    .any(|name| name.is_empty() || name.len() > MAX_NAME)
                    || one
                        .record
                        .category
                        .as_ref()
                        .is_some_and(|word| word.len() > MAX_NAME)
                    || [&one.screen, &one.record.line]
                        .iter()
                        .any(|line| line.as_str().len() > MAX_PROSE)
            })
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        if !self.ledger.classifier_declines_due(declined, now_ms) {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let told = self.ledger.workers_classifier_declined(declined, now_ms);
        if told == 0 {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    fn model_deviated(
        &mut self,
        deviated: &[zerocode_core::orchestration::ModelDeviation],
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0 || deviated.len() > MAX_LIST || deviated.iter().any(|one| !one.fits()) {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        if !self.ledger.model_deviations_due(deviated, now_ms) {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let told = self.ledger.workers_model_deviated(deviated, now_ms);
        if told == 0 {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    fn stall_causes_judged(
        &mut self,
        judged: &[zerocode_core::orchestration::StallJudged],
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || judged.len() > MAX_LIST
            || judged.iter().any(|one| {
                one.worker.is_empty()
                    || one.worker.len() > MAX_NAME
                    || one.cause.is_empty()
                    || one.cause.len() > MAX_NAME
                    || one.stalled_since_ms < 0
                    || !one.confidence.is_finite()
            })
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        if !self.ledger.judged_news_due(judged, now_ms) {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let told = self.ledger.stall_causes_judged(judged, now_ms)
            + self.ledger.receivers_told_judged(judged, now_ms);
        if told == 0 {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// Reserve a handover's receipt row, durably, before the walk begins.
    fn handover_begun(
        &mut self,
        plan: &zerocode_core::orchestration::HandoverPlan,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || plan.run.is_empty()
            || plan.run.len() > MAX_NAME
            || plan.worker.is_empty()
            || plan.worker.len() > MAX_NAME
            || plan.dispatch.is_empty()
            || plan.dispatch.len() > MAX_NAME
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let Ok(id) = self.ledger.handover_begin(plan, now_ms) else {
            return Ok(RuntimeReply::Reserved {
                id: None,
                revision: self.revision,
            });
        };
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Reserved {
            id: Some(id),
            revision,
        })
    }

    /// One step onto a walking receipt, durably.
    fn handover_stepped(
        &mut self,
        run: &str,
        handover: &str,
        step: zerocode_core::orchestration::HandoverStep,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || run.is_empty()
            || run.len() > MAX_NAME
            || handover.is_empty()
            || handover.len() > MAX_NAME
            || step.name.is_empty()
            || step.name.len() > MAX_NAME
            || step.detail.as_str().len() > MAX_PROSE
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        if self.ledger.handover_step(run, handover, step).is_err() {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// Settle and deliver a receipt, durably.
    fn handover_settled(
        &mut self,
        run: &str,
        handover: &str,
        replacement: Option<(String, String)>,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || run.is_empty()
            || run.len() > MAX_NAME
            || handover.is_empty()
            || handover.len() > MAX_NAME
            || replacement.as_ref().is_some_and(|(worker, dispatch)| {
                worker.is_empty()
                    || worker.len() > MAX_NAME
                    || dispatch.is_empty()
                    || dispatch.len() > MAX_NAME
            })
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        if self
            .ledger
            .handover_settled(run, handover, replacement, now_ms)
            .is_err()
        {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// Reserve a continuation's receipt row, durably, before the words are
    /// typed.
    fn resume_begun(
        &mut self,
        plan: &zerocode_core::orchestration::ResumePlan,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || [
                &plan.run,
                &plan.worker,
                &plan.agent,
                &plan.dispatch,
                &plan.task,
                &plan.worker_team,
                &plan.worker_pane,
                &plan.marker.source,
                &plan.marker.key,
            ]
            .iter()
            .any(|name| name.is_empty() || name.len() > MAX_NAME)
            || plan.marker.line.as_str().len() > MAX_PROSE
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let Ok(id) = self.ledger.resume_begin(plan, now_ms) else {
            return Ok(RuntimeReply::Reserved {
                id: None,
                revision: self.revision,
            });
        };
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Reserved {
            id: Some(id),
            revision,
        })
    }

    /// Settle and deliver a continuation's receipt, durably.
    fn resume_settled(
        &mut self,
        run: &str,
        resume: &str,
        outcome: &zerocode_core::orchestration::ResumeOutcome,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || run.is_empty()
            || run.len() > MAX_NAME
            || resume.is_empty()
            || resume.len() > MAX_NAME
            || outcome.detail.as_str().len() > MAX_PROSE
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        // Asked by reference first: the window asks again on every beat for a
        // settlement it has not seen land (t-81273).
        if !self.ledger.resume_settle_due(run, resume)
            || self
                .ledger
                .resume_settled(run, resume, outcome, now_ms)
                .is_err()
        {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// Write only first transitions for confirmed missing-pane episodes.
    fn checkout_examined(
        &mut self,
        worker: &str,
        examined: &zerocode_core::orchestration::Examined,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0 || worker.is_empty() || worker.len() > MAX_NAME {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let changed = self.ledger.checkout_examined(worker, examined, now_ms);
        if changed == 0 {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    fn observed(
        &mut self,
        run: Option<&str>,
        to: &str,
        body: &str,
        receipt: Option<&str>,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || run.is_some_and(|value| value.is_empty() || value.len() > MAX_NAME)
            || to.is_empty()
            || to.len() > MAX_PROSE
            || body.is_empty()
            || body.len() > MAX_PROSE
            || receipt.is_some_and(|value| value.is_empty() || value.len() > MAX_NAME)
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let filed = self
            .ledger
            .post_observation_once(run, to, body, receipt, now_ms);
        if filed == 0 {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// [`Self::observed`] for one seat (t-67064): the letter carries the
    /// task and dispatch a worker's seat is on.
    fn seat_observed(
        &mut self,
        run: &str,
        to: &str,
        body: &str,
        receipt: &str,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || run.is_empty()
            || run.len() > MAX_NAME
            || to.is_empty()
            || to.len() > MAX_PROSE
            || body.is_empty()
            || body.len() > MAX_PROSE
            || receipt.is_empty()
            || receipt.len() > MAX_NAME
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        if self
            .ledger
            .post_seat_observation(run, to, body, receipt, now_ms)
            == 0
        {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    fn panes_missing(
        &mut self,
        missing: &[(String, i64)],
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || missing.len() > MAX_LIST
            || missing.iter().any(|(worker, since_ms)| {
                worker.is_empty() || worker.len() > MAX_NAME || *since_ms < 0
            })
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        if !self.ledger.panes_missing_due(missing) {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let told = self.ledger.panes_missing(missing, now_ms);
        if told == 0 {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// Clear episodes only when a positive host probe names their workers.
    fn panes_seen(
        &mut self,
        workers: &[String],
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0
            || workers.len() > MAX_LIST
            || workers
                .iter()
                .any(|worker| worker.is_empty() || worker.len() > MAX_NAME)
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        if !self.ledger.panes_seen_due(workers) {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let cleared = self.ledger.panes_seen(workers);
        if cleared == 0 {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// [`Self::seat_returned`] for a pane that WAS cut and settled and
    /// then never got its worker ready: the same row goes back, and in the
    /// same write the split's journal row stops saying "carried out".
    fn seat_never_ready(
        &mut self,
        worker: &str,
        operation_id: &str,
        tombstone_digest: &str,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        self.seat_returned(worker, None, Some((operation_id, tombstone_digest)), now_ms)
    }

    /// The worker row goes back; with a `withdrawn` split, so does the
    /// journal's word that the split was carried out.
    fn seat_returned(
        &mut self,
        worker: &str,
        prepared: Option<&PreparedWorkerStart>,
        withdrawn: Option<(&str, &str)>,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        /* A split that minted no worker row (a plain pane) has no seat to
         * give back, but its cut may still be withdrawn: an empty `worker`
         * is valid for a withdrawal alone. */
        if (worker.is_empty() && withdrawn.is_none())
            || worker.len() > MAX_NAME
            || now_ms < 0
            || withdrawn
                .is_some_and(|(operation, tombstone)| operation.is_empty() || tombstone.is_empty())
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let seat = self.ledger.runs().iter().find_map(|run| {
            run.workers
                .iter()
                .find(|one| one.id == worker)
                .map(|one| (one.team.clone(), one.pane.clone()))
        });
        if let Some((team, pane)) = seat {
            /* The door checks its own name: the actor holds the table, so "the
             * pane never opened" is a question it can ask rather than a promise
             * the caller makes. A recorded seat means the split LANDED — erasing
             * that worker would orphan a live agent — so a lying caller is
             * refused here, not obeyed. The same shape as `recover`: make the
             * false sentence impossible to spell.
             *
             * Strictly, the question this asks is "the seat is not open NOW",
             * not "it never opened": a seat that opened and then lost its
             * terminal answers None here too. The caller calls this door only
             * for the split that just failed — read that sentence before
             * calling it from anywhere else. */
            let mut seat_open = false;
            self.panes.with_team(&team, &mut |held| {
                if let Some(held) = held {
                    seat_open = held.term_of(&pane).is_some();
                }
            });
            if seat_open {
                return Err(RuntimeError::SeatStillOpen);
            }
            // A task or letter another verb already used stays. The ordinary
            // rollback still releases the unopened worker.
            if prepared.is_none_or(|prepared| self.ledger.abort_worker_start(prepared).is_err()) {
                self.ledger.forget_worker(worker);
            }
        } else if withdrawn.is_none() {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let Some((operation_id, tombstone_digest)) = withdrawn else {
            let revision = self.write_through(now_ms)?;
            return Ok(RuntimeReply::Settled {
                moved: true,
                revision,
            });
        };
        /* The same single write `write_through` makes, with the journal row
         * moving in its transaction. A refusal poisons exactly as that door
         * does: the rows in memory are ahead of the disk, and the next
         * request reads the disk's word. */
        let next = self
            .revision
            .checked_add(1)
            .ok_or(RuntimeError::RevisionMismatch)?;
        let at_ms = self.stamped(now_ms);
        let written_rows = self.ledger.export_marked();
        let withdrawal = Withdrawal {
            operation_id: operation_id.to_string(),
            failure: HostEffectFailure::Unavailable,
            tombstone_digest: tombstone_digest.to_string(),
            retry_not_before_ms: at_ms.saturating_add(1),
            at_ms,
        };
        match self
            .journal
            .withdraw_applied(&self.lease, self.revision, &written_rows, &withdrawal)
        {
            Ok(()) => {
                self.revision = next;
                Ok(RuntimeReply::Settled {
                    moved: true,
                    revision: next,
                })
            }
            Err(why) => {
                self.poison = Some(runtime_error(why));
                Err(RuntimeError::NotDurable)
            }
        }
    }

    /// Reserve one host effect against the current rows, in one transaction.
    ///
    /// No recovery gate: reserving is exactly how an in-flight operation is
    /// offered BACK for reconciliation, so this door is the recovery road.
    /// On `Execute` the journal wrote the rows at the next revision, and the
    /// actor's mirror moves with it; every other answer wrote nothing.
    fn prepare_effect(
        &mut self,
        request: &EffectRequest,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        let at_ms = self.stamped(now_ms);
        let begun = self
            .journal
            .prepare(
                &self.lease,
                self.revision,
                &self.ledger.export_marked(),
                request,
                at_ms,
            )
            .map_err(runtime_error)?;
        match &begun {
            BeginEffect::Execute(permit) => {
                self.revision = self
                    .revision
                    .checked_add(1)
                    .ok_or(RuntimeError::RevisionMismatch)?;
                /* The op this actor just handed out is a WALK, not a
                 * recovery: mutations keep flowing while the lane cuts the
                 * pane, and only a second effect is refused — by the
                 * journal's own single-flight door. */
                self.walking = Some(WalkMark::of(permit));
            }
            BeginEffect::Reconcile(permit) => {
                /* The journal handed a pending operation BACK: the caller is
                 * taking its reconciliation over, so it stops being a fence
                 * and becomes the walk. */
                self.walking = Some(WalkMark::of(permit));
                let taken = permit.operation_id().to_string();
                self.recovery_permits
                    .retain(|held| held.operation_id() != taken);
            }
            BeginEffect::Replay(_) | BeginEffect::Refused(_) => {}
        }
        Ok(RuntimeReply::Effect {
            begun,
            revision: self.revision,
        })
    }

    /// The lane walked (or failed to walk) the effect; write how it ended.
    ///
    /// On refusal the permit comes back beside the error, the way the journal
    /// hands it back one layer down. Only one caller can use it —
    /// [`Self::settle_recovered`], which owns the permit it brought — and
    /// that is the point: before this, that caller recovered by asking the
    /// journal to MINT the row a second time.
    fn settle_effect(
        &mut self,
        permit: EffectPermit,
        settlement: EffectSettlement,
    ) -> Result<RuntimeReply, Box<SettleRefused>> {
        /* The settlement carries its own clock, read on the caller's thread —
         * so it gets the same lift every other stamp gets, rebuilt rather
         * than trusted to be in order. */
        let settlement = match settlement {
            EffectSettlement::Applied {
                result_digest,
                settled_at_ms,
            } => EffectSettlement::Applied {
                result_digest,
                settled_at_ms: self.stamped(settled_at_ms),
            },
            EffectSettlement::NotStarted {
                failure,
                tombstone_digest,
                retryable,
                retry_not_before_ms,
                settled_at_ms,
            } => {
                let settled_at_ms = self.stamped(settled_at_ms);
                /* The retry floor rides the same lift: the journal requires
                 * it to sit strictly past the settlement, and a floor the
                 * caller read a beat before the clamp would otherwise turn a
                 * valid settlement into a refused one — leaving the very
                 * operation it closes standing open. The caller's INTENT —
                 * "due this soon after settling" — is what survives. */
                let retry_not_before_ms =
                    retry_not_before_ms.map(|at| at.max(settled_at_ms.saturating_add(1)));
                EffectSettlement::NotStarted {
                    failure,
                    tombstone_digest,
                    retryable,
                    retry_not_before_ms,
                    settled_at_ms,
                }
            }
        };
        if let Err(refused) = self.journal.settle(
            &self.lease,
            permit,
            self.revision,
            &self.ledger.export_marked(),
            settlement,
        ) {
            let (permit, why) = *refused;
            return Err(Box::new(SettleRefused {
                permit: Some(permit),
                why: runtime_error(why),
            }));
        }
        /* Past this line the permit is SPENT — the row moved, durably — so
         * these refusals have nothing to hand back. They are the settlement
         * succeeding and the bookkeeping after it failing, which is a
         * different accident with a different answer. */
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| SettleRefused::spent(RuntimeError::RevisionMismatch))?;
        self.walking = None;
        self.recovery_permits = self
            .journal
            .recoverable(&self.lease)
            .map_err(|why| SettleRefused::spent(runtime_error(why)))?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision: self.revision,
        })
    }

    /// Settle the one operation recovered at boot, with the permit that
    /// never left this thread.
    ///
    /// The same transition as [`settle_effect`], reached differently: the
    /// caller brings only the outcome, because a recovered permit is the
    /// journal's and stays here. Refused when there is nothing to settle —
    /// a recovery settlement with no recovery is a caller that has lost
    /// track of what it is reconciling.
    ///
    /// [`settle_effect`]: RuntimeState::settle_effect
    fn settle_recovered(
        &mut self,
        settlement: EffectSettlement,
    ) -> Result<RuntimeReply, RuntimeError> {
        let Some(permit) = self.recovery_permits.pop() else {
            return Err(RuntimeError::InvalidInput);
        };
        match self.settle_effect(permit, settlement) {
            Ok(reply) => Ok(reply),
            Err(refused) => {
                /* The permit goes back where it was — literally the same one.
                 * A settlement the journal refused has settled nothing, and
                 * dropping the permit here would leave a fence nothing can
                 * ever lift. This used to recover by asking the journal to
                 * MINT the row again, which worked and was also the clearest
                 * proof that a "one-use capability" could be issued twice for
                 * one row. */
                let SettleRefused { permit, why } = *refused;
                if let Some(permit) = permit {
                    self.recovery_permits.push(permit);
                }
                Err(why)
            }
        }
    }

    /// Every terminal the last window had is gone; settle all of them, once.
    ///
    /// The one door that does NOT resolve seats through the table: the table
    /// is empty at the moment this runs — that emptiness is the fact.
    fn window_restarted(&mut self, now_ms: i64) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        self.gate_jobs.clear();
        let swept = self.ledger.window_restarted(now_ms);
        /* Asked of the sweep, not recomputed from its counts. A restart that
         * ended no attempt and put nothing to sleep still converges pending
         * releases and stands standing orders down, and skipping the write
         * for those left them in memory only — the change was real and the
         * next boot made it again, with no symptom either time. */
        if !swept.moved {
            return Ok(RuntimeReply::Swept {
                swept,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Swept { swept, revision })
    }

    /// Give up what a finished run no longer has to cost.
    ///
    /// The rate limit lives HERE rather than in the caller, so a second
    /// window's beat cannot talk this one into walking every run on every
    /// tick — the stamp it reads is the ledger's own, and the ledger is what
    /// both of them share.
    fn retention_swept(&mut self, now_ms: i64) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        if !self.ledger.sweep_due(now_ms) {
            return Ok(RuntimeReply::Retention {
                swept: Sweep::default(),
                revision: self.revision,
            });
        }
        let swept = self.ledger.sweep_retention(now_ms);
        /* A sweep that found nothing still moved the stamp, and the stamp is
         * a rate limit rather than a fact anybody reads — so it rides to disk
         * on the next real mutation instead of spending a write of its own.
         * Nothing else moved, so nothing else has to be told. */
        if !swept.moved() {
            return Ok(RuntimeReply::Retention {
                swept,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Retention { swept, revision })
    }

    /// A team ended with its leader: settle its workers, put its orders down.
    fn team_dissolved(&mut self, team: &str, now_ms: i64) -> Result<RuntimeReply, RuntimeError> {
        if team.is_empty() || team.len() > MAX_NAME || now_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        /* Asked of the dissolution, not recomputed from its counts — the
         * same rule `window_restarted` keeps below: a leader whose team held
         * no worker still vacated the coordinator seat, and a vacated seat
         * left in memory only is a chair the next `run-use` finds held by a
         * pane that died. */
        if !self.ledger.team_dissolved(team, now_ms).moved {
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// A woken wait looks once more — and if something arrived, the delivery
    /// and its receipt are one transition, so a second verb cannot land
    /// between the answer and the record that it was given.
    fn look_again(
        &mut self,
        waiting: &Waiting,
        receipt: Option<&ReceiptKey>,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let Some(found) = zerocode_core::orchestration::look_again(&mut self.ledger, waiting)
        else {
            /* Nothing arrived. Nothing was taken, nothing is written, and the
             * revision this answer speaks for is the one the sleeper already
             * knew — still waiting is not news. */
            return Ok(RuntimeReply::Looked {
                found: None,
                revision: self.revision,
            });
        };
        if let Some(key) = receipt {
            self.ledger.remember_answer(key, &found, now_ms);
        }
        /* A delivery lease was taken whether or not anybody named a retry:
         * the rows moved, so the disk has to agree before the answer goes
         * out — the same rule as a verb. */
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Looked {
            found: Some(Box::new(found)),
            revision,
        })
    }

    /// File the receipt of a decision whose effect has now happened.
    fn serve_receipt(
        &mut self,
        decided: &Decided,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if now_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        if decided.receipt.is_none() {
            /* Nothing to file is an answer: `file_receipt` on a receiptless
             * decision writes nothing, and writing the rows again to say so
             * would wake every reader for a ledger that did not move. */
            return Ok(RuntimeReply::Settled {
                moved: false,
                revision: self.revision,
            });
        }
        self.ledger.file_receipt(decided, now_ms);
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// A release's read is over; write how the worker ended.
    fn release_settled(
        &mut self,
        worker: &str,
        screen: Option<String>,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if worker.is_empty()
            || worker.len() > MAX_NAME
            || screen.as_ref().is_some_and(|held| held.len() > MAX_PROSE)
            || now_ms < 0
        {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        let state = match screen {
            Some(screen) => self.ledger.finish_release(worker, Some(screen)),
            None => self.ledger.release_unknown(worker),
        };
        // A release ends a reader: whoever asked it something is told (t-6740).
        self.ledger.receivers_reconciled(now_ms);
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Release { state, revision })
    }

    /// Remember what a named request was told, for an answer built after
    /// the effect.
    fn remember_served(
        &mut self,
        key: &ReceiptKey,
        stdout: &str,
        now_ms: i64,
    ) -> Result<RuntimeReply, RuntimeError> {
        if stdout.is_empty() || stdout.len() > MAX_PROSE || now_ms < 0 {
            return Err(RuntimeError::InvalidInput);
        }
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        self.ledger.remember_served(key, stdout, now_ms);
        let revision = self.write_through(now_ms)?;
        Ok(RuntimeReply::Settled {
            moved: true,
            revision,
        })
    }

    /// One verb, and then the writing of it.
    fn carry_out(&mut self, command: PlanCommand) -> Result<RuntimeReply, RuntimeError> {
        if !self.recovery_permits.is_empty() {
            return Err(RuntimeError::RecoveryRequired);
        }
        /* Planned UNDER the table lock — and AUTHENTICATED under it, in the
         * same generation. The presented capability is verified by the table
         * implementation inside this very borrow, so a respawn cannot rotate
         * the token between the check and the plan: the check IS part of the
         * plan's lock hold. The DISK stays outside the lock below: the
         * ledger's atomicity comes from this thread being the only writer,
         * and a slow or refusing disk must not stand between every other
         * pane and its table. */
        if let Some(plan) = command.handover.as_ref() {
            let stopped = command
                .argv()
                .first()
                .is_some_and(|verb| verb == "worker-start");
            if command.team() != plan.team
                || command.pane() != plan.pane
                || !self.ledger.run(&plan.run).is_some_and(|run| {
                    zerocode_core::orchestration::handover_order_current(run, plan, stopped)
                })
            {
                return Err(RuntimeError::AuthorityRejected);
            }
            if !stopped
                && self.panes.incarnation(&plan.worker_team, &plan.worker_pane)
                    != command.worker_incarnation
            {
                return Err(RuntimeError::AuthorityRejected);
            }
        }
        let ledger = &mut self.ledger;
        let launcher = self.launcher.as_ref();
        let mut planned: Option<Decided> = None;
        let mut gate_refusal = None;
        self.panes.with_pane_authority(
            command.team(),
            command.pane(),
            command.presented(),
            &mut |team| {
                if let Some(team) = team {
                    if let Some(scope) = &command.gate_scope
                        && let Err(reason) = zerocode_core::orchestration::gate_reuse::validate_job(
                            ledger,
                            team,
                            command.pane(),
                            command.actor().unwrap_or_default(),
                            scope,
                            command.now_ms(),
                        )
                    {
                        gate_refusal = Some(reason);
                        return;
                    }
                    planned = Some(zerocode_core::orchestration::plan_with_summon(
                        ledger,
                        team,
                        launcher,
                        command.argv(),
                        command.pane(),
                        command.now_ms(),
                        command.actor(),
                        command.receipts(),
                        command.gate_context.as_ref(),
                        command.project(),
                        command.summon.as_deref(),
                    ));
                }
            },
        );
        if let Some(reason) = gate_refusal {
            return Err(RuntimeError::GateJobRefused(reason));
        }
        let Some(mut decided) = planned else {
            return Err(RuntimeError::UnauthorizedSeat);
        };
        /* The count `served` cannot keep (t-6742): every verb that reached
         * the plan, by UTC day, with its refusals — counted HERE because this
         * is the one road every verb passes, and the ledger's plan stays the
         * pure decision it is. A read moves no revision for it; the count
         * rides the next durable write, so a window closed before one loses
         * the reads counted since — a bounded loss the tally's doc states. */
        if let Some(verb) = command.argv().first() {
            ledger.note_verb(verb, decided.reply.exit_code != 0, command.now_ms());
        }
        if let Effect::WorkerTerminal {
            seat,
            incarnation,
            handover,
            ..
        } = &mut decided.effect
        {
            *incarnation = command
                .worker_incarnation
                .clone()
                .or_else(|| self.panes.incarnation(&seat.team, &seat.pane));
            *handover = command.handover.clone();
        }
        if let Some(prepared) = decided.prepared_worker_start.as_mut() {
            prepared.handover = command.handover.clone();
        }
        /* A decision whose whole effect is nothing has already "happened", so
         * its receipt is filed HERE, in the same transaction as the plan —
         * the shell used to file it afterwards, and a crash between the two
         * writes left an answered caller with no receipt to replay. Effect
         * verbs cannot do this: their receipt becomes true only when the
         * effect does, and the shell brings the decision back through
         * [`RuntimeRequest::ServeReceipt`] then. */
        let receipt_filed = matches!(decided.effect, Effect::None)
            && decided.waiting.is_none()
            // A remote reservation is an effect the WIRE has not carried out
            // yet — its receipt becomes true the way a split's does, when
            // the shell brings it back through ServeReceipt.
            && decided.prepared_remote_start.is_none()
            && decided.receipt.is_some();
        if receipt_filed {
            ledger.file_receipt(&decided, command.now_ms());
        }
        /* A verb that wrote nothing has nothing to make durable, and bumping
         * the revision for it would tell every other reader the ledger moved
         * when it did not. `requires_durability` is the road's own answer to
         * "did this change anything", set where the change is made — and a
         * receipt just filed is a change wherever the verb itself stood. */
        if !decided.requires_durability && !receipt_filed {
            return Ok(RuntimeReply::Planned {
                decided: Box::new(decided),
                revision: self.revision,
            });
        }
        /* A refused write drops the decision with it — the caller is told
         * NotDurable and never sees a receipt for an answer it was not given;
         * the poisoned runtime rewinds its memory from the disk's word. */
        let revision = self.write_through(command.now_ms())?;
        Ok(RuntimeReply::Planned {
            decided: Box::new(decided),
            revision,
        })
    }

    /// Make what the ledger now says durable, or poison this runtime.
    ///
    /// One door for every mutation — a verb and a host fact are different
    /// callers, but "the disk agrees with the memory or nothing is answered"
    /// is one rule, and it lives in one place.
    fn write_through(&mut self, now_ms: i64) -> Result<u64, RuntimeError> {
        let next = self
            .revision
            .checked_add(1)
            .ok_or(RuntimeError::RevisionMismatch)?;
        let at_ms = self.stamped(now_ms);
        // The write's own rows, gone with it: a reader is lent the ledger,
        // never handed this export (t-81273). Marked, so the store writes only
        // the runs' rows that moved since it last wrote (t-82988).
        let written_rows = self.ledger.export_marked();
        /* One transaction, or nothing. `ledger_store::write` moves the head
         * and the rows that changed, and it does so on whatever connection
         * it is handed — the promise that a ledger is never half of two is
         * the CALLER's transaction. Written without one, each statement
         * committed on its own, and a write that died in the middle
         * (measured 2026-08-27: the head at revision 132408 counting 448,542
         * bytes over rows that stopped twelve workers in) left a store every
         * later read refused as corrupt — first as `NotDurable` until the
         * window was restarted, then as "the authority store is corrupt"
         * once it was. */
        let written = self
            .store
            .connection()
            .map_err(|_| RuntimeError::StoreUnavailable)
            .and_then(|mut connection| {
                let transaction = connection
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                    .map_err(|_| RuntimeError::StoreUnavailable)?;
                ledger_store::write_remembered(
                    &transaction,
                    self.store.written(),
                    &self.ledger_id,
                    self.revision,
                    next,
                    (&written_rows).into(),
                    at_ms,
                )
                .map_err(runtime_error)?;
                transaction
                    .commit()
                    .map_err(|_| RuntimeError::StoreUnavailable)
            });
        match written {
            Ok(()) => {
                self.revision = next;
                Ok(next)
            }
            Err(why) => {
                /* The decision stays here. A write the disk refused is not a
                 * promise the window may keep, and the effect this decision
                 * describes would be exactly that promise. The caller is told
                 * that it did not land — not which part of the store said so,
                 * which is this thread's problem to solve on the next request. */
                self.poison = Some(why);
                Err(RuntimeError::NotDurable)
            }
        }
    }

    /// Become answerable again by reading what the store actually holds.
    ///
    /// The memory that could not be written is dropped. That loses the verb
    /// that failed, which is the point: it never happened as far as anything
    /// outside this thread was told.
    fn take_the_disks_word(&mut self, why: RuntimeError) -> Result<(), RuntimeError> {
        let connection = self.store.connection().map_err(|_| why.clone())?;
        let held = ledger_store::read(&connection, &self.ledger_id, PROJECTION_SCHEMA)
            .map_err(|_| why.clone())?
            .ok_or(why)?;
        self.stamp = self.stamp.max(held.updated_at_ms);
        /* Confirm, do not adopt.
         *
         * This reads the disk to find out whether the change that failed is
         * really absent — not to accept whatever is there now. A head that has
         * moved PAST the last thing this actor made durable was written by
         * something else, and a poisoned runtime quietly taking that over
         * would be a fail-open where a healthy one fails closed. Raised by a
         * mutation that removed the line this replaces: nothing failed,
         * because nothing was asking the question.
         *
         * Removing THIS check cannot be caught either, and that is honest
         * rather than accidental: with the revision no longer copied from the
         * disk, a head that moved leaves the two numbers apart and
         * `verify_authority` refuses a moment later. The check stays because
         * it names the rule where the rule applies — the next reader should
         * not have to derive "recovery does not adopt" from the absence of an
         * assignment two functions away.
         */
        if held.revision != self.revision {
            return Err(RuntimeError::AuthorityChanged);
        }
        let ledger = Ledger::rebuild(held.projection).map_err(RuntimeError::LedgerInvariant)?;
        self.ledger.replace(ledger);
        /* Clearing this is a cost, not a correctness: a runtime that forgot to
         * would simply read the store again on every request and answer the
         * same way. Left as one line rather than defended by a test, because a
         * test for it would be measuring how often a thing is read rather than
         * what anybody is told. */
        self.poison = None;
        Ok(())
    }
}

/// The run of a worker whose pane just became the person's hears it at once
/// (t-69526): one `status` from the ledger to the run's coordinator seat,
/// filed in the same write as the mark, under a receipt naming the worker
/// and the moment so a replay of that one takeover is not a second letter.
///
/// Before it the run learned of a takeover only when its next letter came
/// back unpointed, and a pane a stage switch had put under the person's
/// typing stood as theirs for five hours (w-68712, 2026-10-21). Answers how
/// many letters were filed: none when no worker of a run sits at the seat.
fn tell_run_taken_over(
    ledger: &mut Ledger,
    seat: (&str, &str),
    term: u32,
    hand: &str,
    now_ms: i64,
) -> usize {
    let (team, pane) = seat;
    let Some((run, worker)) = ledger.runs().iter().find_map(|run| {
        run.workers
            .iter()
            .find(|worker| {
                worker.team == team
                    && worker.pane == pane
                    && worker.taken_over
                    && worker.state.may_occupy_pane()
            })
            .map(|worker| (run.id.clone(), worker.id.clone()))
    }) else {
        return 0;
    };
    let letter = taken_over_letter(&worker, term, seat, hand, now_ms);
    ledger.post_observation_once(
        Some(&run),
        &format!("run:{run}"),
        &letter,
        Some(&format!("taken-over:{worker}:{now_ms}")),
        now_ms,
    )
}

/// What the run is told of a takeover: who, where, when and by which kind of
/// hand — `key <Name>`, `words`, `paste`, `ime`, never what it typed — and
/// the one verb that gives the pane back (t-17644: a worker's own letters do
/// not).
fn taken_over_letter(
    worker: &str,
    term: u32,
    (team, pane): (&str, &str),
    hand: &str,
    now_ms: i64,
) -> String {
    format!(
        "worker {worker}'s pane, terminal {term} (seat {team}/{pane}), became the person's \
         at {} by {hand}: the window types no mail pointer there from now on, and the \
         worker's letters wait in its inbox. If no person meant to type there, give the \
         pane back: zerocode-orc worker-return --worker {worker}",
        zerocode_core::civil::iso_utc_of(now_ms)
    )
}

/// The actor's mailbox, and where it says which request it is serving
/// (t-75646) for a watcher that must never send it one.
struct Mail<'a> {
    receiver: Receiver<ActorCommand>,
    serving: &'a Serving,
}

fn actor_main(
    store: WorkflowStore,
    ledger_id: String,
    boot: RuntimeBoot,
    panes: Box<dyn PaneTable>,
    launcher: Box<dyn Launcher + Send>,
    mail: Mail<'_>,
    boot_reply: SyncSender<Result<RuntimeImage, RuntimeError>>,
) -> Result<RuntimeImage, RuntimeError> {
    let Mail { receiver, serving } = mail;
    let mut state = match RuntimeState::boot(store, ledger_id, boot, panes, launcher) {
        Ok(state) => state,
        Err(error) => {
            let _ = boot_reply.send(Err(error.clone()));
            return Err(error);
        }
    };
    if let Err(error) = state.verify_authority() {
        let _ = boot_reply.send(Err(error.clone()));
        return Err(error);
    }
    let image = state.image();
    if boot_reply.send(Ok(image)).is_err() {
        return Err(RuntimeError::Closed);
    }
    loop {
        let command = match receiver.recv() {
            Ok(command) => command,
            Err(_) => return Ok(state.image()),
        };
        match command {
            ActorCommand::Request { request, reply } => {
                let begun = serving.begin(request.verb(), Instant::now());
                let answered = state.request(*request);
                state.note_first_write();
                drop(begun);
                match answered {
                    Ok(answer) => {
                        let _ = reply.send(Ok(answer));
                    }
                    Err(error) if error.fatal() => {
                        let _ = reply.send(Err(error.clone()));
                        return Err(error);
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            }
            ActorCommand::Shutdown { reply } => {
                let _begun = serving.begin("shutdown", Instant::now());
                if let Err(error) = state.verify_authority() {
                    let _ = reply.send(Err(error.clone()));
                    return Err(error);
                }
                let image = state.image();
                if let Err(error) = state
                    .journal
                    .relinquish_authority(&mut state.lease, wall_clock_ms())
                    .map_err(runtime_error)
                    .map_err(|error| {
                        /* The release refuses over ANY open operation. Which
                         * story is true depends on whose operation it is: a
                         * walk this actor authorized, or a dead window's
                         * recovery. */
                        if matches!(error, RuntimeError::EffectInFlight) && state.walking.is_none()
                        {
                            RuntimeError::RecoveryRequired
                        } else {
                            error
                        }
                    })
                {
                    let _ = reply.send(Err(error.clone()));
                    return Err(error);
                }
                let _ = reply.send(Ok(image.clone()));
                return Ok(image);
            }
            #[cfg(test)]
            ActorCommand::Hold {
                entered,
                release,
                finished,
            } => {
                let _ = entered.send(());
                let _ = release.recv();
                let _ = finished.send(());
            }
            #[cfg(test)]
            ActorCommand::Panic => panic!("injected runtime actor panic"),
            #[cfg(test)]
            ActorCommand::Close => return Ok(state.image()),
        }
    }
}

fn runtime_error(error: EffectJournalError) -> RuntimeError {
    match error {
        EffectJournalError::Database => RuntimeError::StoreUnavailable,
        EffectJournalError::Corrupt => RuntimeError::StoreCorrupt,
        EffectJournalError::InvalidInput { .. } => RuntimeError::InvalidInput,
        EffectJournalError::RevisionMismatch => RuntimeError::RevisionMismatch,
        EffectJournalError::ImportConflict => RuntimeError::ImportConflict,
        EffectJournalError::InitializationConflict => RuntimeError::InitializationConflict,
        EffectJournalError::EffectInFlight => RuntimeError::EffectInFlight,
        EffectJournalError::TimestampRegression => RuntimeError::TimestampRegression,
        EffectJournalError::RequestConflict
        | EffectJournalError::InvalidTransition
        | EffectJournalError::ConcurrentTransition => RuntimeError::AuthorityRejected,
        EffectJournalError::OwnerBusy => RuntimeError::AuthorityChanged,
        EffectJournalError::OwnerLockUnsupported => RuntimeError::StoreUnavailable,
        EffectJournalError::StaleAuthority => RuntimeError::AuthorityChanged,
        EffectJournalError::ReleaseInFlight => RuntimeError::EffectInFlight,
    }
}

fn boot_now_ms(boot: &RuntimeBoot) -> i64 {
    match boot {
        #[cfg(test)]
        RuntimeBoot::Fresh { now_ms } => *now_ms,
        #[cfg(test)]
        RuntimeBoot::Reopen => wall_clock_ms(),
        RuntimeBoot::Cutover { now_ms, .. } => *now_ms,
    }
}

fn wall_clock_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or(i64::MAX)
}

fn random_instance_digest() -> String {
    let mut random = [0_u8; 32];
    rand::fill(&mut random);
    let mut digest = Sha256::new();
    digest.update(b"zerocode.runtime-owner-instance.v1");
    digest.update(random);
    format!("{:x}", digest.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerocode_core::orchestration::{Auto, NoLauncher};

    #[cfg(unix)]
    mod outside_reader;

    #[cfg(unix)]
    mod gate_reuse;
    /// t-34501 stage 3 (t-42447): the window's evidence reaches the ledger through the actor.
    mod land_check;

    /// A store that could not be opened is answered, not the end of the actor.
    ///
    /// The write road already says how a passing failure should be read: a
    /// refused write poisons the runtime and the next request takes the
    /// disk's word for it, "so a passing failure does not cost a restart". A
    /// connection that never opened deserves the same and needs less — it
    /// read nothing and wrote nothing, so this actor's state is untouched.
    ///
    /// It was fatal, and that promoted a passing condition into a permanent
    /// one: on 2026-09-18 a full disk refused one sqlite open, the actor
    /// returned, and the ledger stayed shut long after the disk was freed —
    /// window still running, database intact, and nothing able to reopen it
    /// but a restart only a person can order.
    #[test]
    fn a_store_that_could_not_be_opened_is_answered_and_the_actor_lives() {
        assert!(
            !RuntimeError::StoreUnavailable.fatal(),
            "a store this actor could not open right now is not a store it has lost"
        );

        /* The ones that stay fatal are the ones where carrying on would be a
         * lie about what this actor is holding. */
        for ending in [
            RuntimeError::StoreCorrupt,
            RuntimeError::AuthorityChanged,
            RuntimeError::MultipleInFlightEffects,
            RuntimeError::Panicked,
        ] {
            assert!(ending.fatal(), "{ending} must still end the actor");
        }

        /* And the ordinary refusals were never fatal; naming them here keeps
         * the set from growing by accident. */
        for answered in [
            RuntimeError::NotDurable,
            RuntimeError::InvalidInput,
            RuntimeError::UnknownTeam,
            RuntimeError::RevisionMismatch,
        ] {
            assert!(!answered.fatal(), "{answered} must be answered, not fatal");
        }
    }

    /// The door takes a command at its bound and refuses the one past it.
    ///
    /// Each of these is a separate reason, and the door has to have all of
    /// them: the arithmetic that says a full mailbox costs about a megabyte
    /// and a third is only true while every one of them holds.
    #[test]
    fn the_door_takes_a_command_at_its_bound_and_refuses_the_one_past_it() {
        let a_word = || "w".repeat(MAX_NAME);
        let at_the_bound = vec!["send".to_string(); MAX_COMMAND_WORDS];
        assert!(PlanCommand::checked(at_the_bound.clone(), "team-1", "%1", "c", None, 1).is_ok());

        let mut one_too_many = at_the_bound;
        one_too_many.push("send".to_string());
        assert_eq!(
            PlanCommand::checked(one_too_many, "team-1", "%1", "c", None, 1).unwrap_err(),
            RuntimeError::InvalidInput,
            "a command past the word count was taken"
        );

        let too_much = vec!["b".repeat(MAX_COMMAND_BYTES + 1)];
        assert_eq!(
            PlanCommand::checked(too_much, "team-1", "%1", "c", None, 1).unwrap_err(),
            RuntimeError::InvalidInput,
            "a command past the byte count was taken"
        );

        assert_eq!(
            PlanCommand::checked(Vec::new(), "team-1", "%1", "c", None, 1).unwrap_err(),
            RuntimeError::InvalidInput,
            "a command with no verb at all was taken"
        );
        assert_eq!(
            PlanCommand::checked(
                vec!["send".to_string()],
                "team-1",
                a_word() + "x",
                "c",
                None,
                1
            )
            .unwrap_err(),
            RuntimeError::InvalidInput,
            "a pane longer than a name was taken"
        );
        assert_eq!(
            PlanCommand::checked(vec!["send".to_string()], "team-1", "%1", "", None, 1)
                .unwrap_err(),
            RuntimeError::InvalidInput,
            "a command with no capability at all was taken"
        );
        assert_eq!(
            PlanCommand::checked(
                vec!["send".to_string()],
                "team-1",
                "%1",
                "c".repeat(MAX_TOKEN_BYTES + 1),
                None,
                1
            )
            .unwrap_err(),
            RuntimeError::InvalidInput,
            "a capability past the token bound was taken"
        );
        assert_eq!(
            PlanCommand::checked(
                vec!["send".to_string()],
                "team-1",
                "%1",
                "c",
                Some(a_word() + "x"),
                1
            )
            .unwrap_err(),
            RuntimeError::InvalidInput,
            "a caller longer than a name was taken"
        );
        assert_eq!(
            PlanCommand::checked(vec!["send".to_string()], "team-1", "%1", "c", None, -1)
                .unwrap_err(),
            RuntimeError::InvalidInput,
            "a command from before the epoch was taken"
        );
    }

    /// What a full mailbox costs is a number, and the number is small.
    ///
    /// This is the whole point of taking verbs instead of ledger images: four
    /// waiting commands used to be four whole ledgers.
    #[test]
    fn a_full_mailbox_of_commands_is_bounded_by_a_number_a_person_can_hold() {
        let waiting = MAX_RUNTIME_MAILBOX * MAX_COMMAND_BYTES;
        assert!(
            waiting < 2 * 1024 * 1024,
            "a full mailbox is {waiting} bytes, which is not a bound anybody \
             can reason about"
        );
        /* And a command really cannot exceed its share of that. The pane and
         * the presented capability are counted too — they are bytes the
         * mailbox holds like any other. */
        let biggest = PlanCommand::checked(
            vec!["send".to_string(), "b".repeat(MAX_COMMAND_BYTES - 13)],
            "team-1",
            "%1",
            "c",
            None,
            1,
        )
        .expect("a command at the bound");
        assert_eq!(biggest.bytes(), MAX_COMMAND_BYTES);
        assert_eq!(
            PlanCommand::checked(
                vec!["send".to_string(), "b".repeat(MAX_COMMAND_BYTES - 12)],
                "team-1",
                "%1",
                "c",
                None,
                1,
            )
            .unwrap_err(),
            RuntimeError::InvalidInput,
            "one byte past the bound was taken"
        );
    }

    /// What somebody typed does not appear in a log — and neither does the
    /// capability the pane proved itself with.
    #[test]
    fn a_command_printed_says_its_shape_and_not_its_words() {
        let held = PlanCommand::checked(
            vec![
                "send".to_string(),
                "--body".to_string(),
                "the-prose-nobody-should-see".to_string(),
            ],
            "team-1",
            "%1",
            "token-nobody-should-see",
            Some("caller-nobody-should-see".to_string()),
            1,
        )
        .expect("a command");
        let printed = format!("{held:?}");
        assert!(!printed.contains("nobody-should-see"), "{printed}");
        assert!(printed.contains("send"), "the verb is the shape: {printed}");
    }
    use std::sync::mpsc;

    use tempfile::TempDir;

    use crate::effect_journal::{
        BeginEffect, EffectRequest, HostEffectFailure, HostEffectKind, ImportResult,
    };

    struct Fixture {
        _root: TempDir,
        store: WorkflowStore,
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().expect("private runtime root");
            let private = root.path().join("authority");
            std::fs::create_dir(&private).expect("private authority directory");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;

                std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700))
                    .expect("private authority permissions");
            }
            let store =
                WorkflowStore::open(private.join("authority.sqlite")).expect("workflow authority");
            Self { _root: root, store }
        }
    }

    fn digest(byte: u8) -> String {
        format!("{byte:02x}").repeat(32)
    }

    /// A distinct, valid projection per (revision, word) — the rows the
    /// journal writes now that the serialized image is gone. For the tests
    /// that are about the JOURNAL rather than about the actor.
    fn snapshot(revision: u64, word: &str) -> LedgerProjectionV1 {
        let mut held = Ledger::new().export();
        held.next_id =
            revision * 1009 + word.bytes().fold(0_u64, |sum, byte| sum + u64::from(byte));
        held
    }

    /// The pane table an actor is handed at the door.
    fn a_team() -> Team {
        Team::new("team-1", "leader-capability", 1)
    }

    /// The fixture's deterministic capability for a pane, registered by
    /// [`TableFixture::holding`] for every pane the team already has.
    fn capability_of(pane: &str) -> String {
        format!("cap-{pane}")
    }

    /// One verb, as a caller would send it.
    ///
    /// It carries a caller name because several verbs refuse without one — a
    /// pane with no session identity cannot be given a retryable answer, which
    /// is the ledger's rule and not this actor's. And it presents the leader
    /// pane's capability, because the door authenticates before it plans.
    fn a_command(argv: &[&str], now_ms: i64) -> PlanCommand {
        PlanCommand::checked(
            argv.iter().map(|word| (*word).to_string()).collect(),
            "team-1",
            "%1",
            capability_of("%1"),
            Some(format!("actor-v1:{}", "a".repeat(64))),
            now_ms,
        )
        .expect("a command inside the door's bounds")
    }

    /// The one table, as a test stands it up: the same shape the shell
    /// implements over its process-global mutex — teams beside their pane
    /// capabilities, taken in that order.
    #[derive(Clone)]
    struct TableFixture {
        teams: Arc<Mutex<std::collections::HashMap<String, Team>>>,
        tokens: Arc<Mutex<std::collections::HashMap<(String, String), String>>>,
    }

    impl TableFixture {
        fn holding(team: Team) -> Box<Self> {
            let mut tokens = std::collections::HashMap::new();
            for pane in team.panes() {
                tokens.insert((team.id.clone(), pane.id.clone()), capability_of(&pane.id));
            }
            let mut held = std::collections::HashMap::new();
            held.insert(team.id.clone(), team);
            Box::new(Self {
                teams: Arc::new(Mutex::new(held)),
                tokens: Arc::new(Mutex::new(tokens)),
            })
        }
    }

    impl PaneTable for TableFixture {
        fn incarnation(
            &self,
            team: &str,
            pane: &str,
        ) -> Option<zerocode_core::agent_teams::PaneIncarnation> {
            let teams = self.teams.lock().unwrap_or_else(|held| held.into_inner());
            let term = teams.get(team)?.term_of(pane)?;
            let tokens = self.tokens.lock().unwrap_or_else(|held| held.into_inner());
            Some(zerocode_core::agent_teams::PaneIncarnation {
                term,
                capability: tokens.get(&(team.to_string(), pane.to_string()))?.clone(),
            })
        }

        fn with_team(&self, team: &str, action: &mut dyn FnMut(Option<&mut Team>)) {
            let mut held = self
                .teams
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            action(held.get_mut(team));
        }

        fn with_seat_of_term(&self, term: u32, action: &mut dyn FnMut(Option<(&str, &str)>)) {
            let held = self
                .teams
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let seat = held.iter().find_map(|(id, team)| {
                team.panes()
                    .find(|pane| pane.term == term)
                    .map(|pane| (id.clone(), pane.id.clone()))
            });
            match &seat {
                Some((team, pane)) => action(Some((team, pane))),
                None => action(None),
            }
        }

        fn with_pane_authority(
            &self,
            team: &str,
            pane: &str,
            presented: &str,
            action: &mut dyn FnMut(Option<&mut Team>),
        ) {
            let mut held = self
                .teams
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            /* A test double compares plainly; the constant-time requirement
             * binds the shell's implementation, which is the one an
             * adversary can time. Tokens under teams — the shell's order. */
            let authorized = held.get(team).is_some_and(|held| held.pane(pane).is_some())
                && self
                    .tokens
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .get(&(team.to_string(), pane.to_string()))
                    .is_some_and(|expected| expected == presented);
            match authorized {
                true => action(held.get_mut(team)),
                false => action(None),
            }
        }
    }

    fn start(fixture: &Fixture, boot: RuntimeBoot, capacity: usize) -> RuntimeActor {
        RuntimeActor::start(
            &fixture.store,
            "main-ledger",
            boot,
            capacity,
            TableFixture::holding(a_team()),
            Box::new(NoLauncher),
        )
        .expect("runtime actor")
    }

    /// A ledger's revision moves with the verbs that changed it, and with
    /// nothing else.
    ///
    /// The caller used to hand in the next revision itself, so this test used
    /// to check three refusals — a skipped number, a repeated one, a stamp
    /// from the past. None of them can be asked for any more: the actor is the
    /// only thing that numbers a ledger. What is left to prove is that it
    /// numbers it once per durable verb, not at all for a read, and that the
    /// number survives a shutdown.
    #[test]
    fn a_verb_that_wrote_moves_the_revision_and_a_read_does_not() {
        let fixture = Fixture::new();
        let actor = start(&fixture, RuntimeBoot::Fresh { now_ms: 10 }, 4);
        assert_eq!(actor.view().expect("initial image").revision(), 1);

        let (decided, revision) = actor
            .plan(a_command(
                &["run-create", "--name", "nightly", "--retry-request", "r-1"],
                20,
            ))
            .expect("a run is created");
        assert_eq!(decided.reply.exit_code, 0, "{}", decided.reply.stderr);
        assert_eq!(revision, 2, "a verb that wrote did not move the revision");

        let (read, unchanged) = actor
            .plan(a_command(&["run-list"], 21))
            .expect("a read of the runs");
        assert_eq!(read.reply.exit_code, 0, "{}", read.reply.stderr);
        assert_eq!(unchanged, 2, "a read moved the revision");

        assert_eq!(actor.shutdown().expect("joined actor").revision(), 2);

        let reopened = start(&fixture, RuntimeBoot::Reopen, 4);
        let image = reopened.view().expect("reopened image");
        assert_eq!(image.revision(), 2);
        assert_eq!(image.projection().runs.len(), 1, "the run did not survive");
        reopened.shutdown().expect("join reopened actor");
    }

    /// A fresh boot will not adopt a ledger that is already there, and a
    /// reopen will not invent one that is not.
    ///
    /// Both halves are the same rule from opposite sides: a runtime says which
    /// of the two it means, and the store is what decides whether it can have
    /// it. A fresh boot that quietly took over an existing ledger is how a
    /// person's work would disappear with nobody told.
    #[test]
    fn a_fresh_boot_will_not_adopt_a_ledger_and_a_reopen_will_not_invent_one() {
        let fixture = Fixture::new();
        let actor = start(&fixture, RuntimeBoot::Fresh { now_ms: 10 }, 2);
        assert_eq!(actor.view().expect("fresh image").revision(), 1);
        actor.shutdown().expect("fresh shutdown");

        assert_eq!(
            RuntimeActor::start(
                &fixture.store,
                "main-ledger",
                RuntimeBoot::Fresh { now_ms: 11 },
                2,
                TableFixture::holding(a_team()),
                Box::new(NoLauncher),
            )
            .expect_err("a second fresh boot"),
            RuntimeError::InitializationConflict
        );

        assert_eq!(
            RuntimeActor::start(
                &fixture.store,
                "a-ledger-nobody-made",
                RuntimeBoot::Reopen,
                2,
                TableFixture::holding(a_team()),
                Box::new(NoLauncher),
            )
            .expect_err("reopening what is not there"),
            RuntimeError::MissingLedger
        );

        let reopened = start(&fixture, RuntimeBoot::Reopen, 2);
        assert_eq!(reopened.view().expect("reopened image").revision(), 1);
        reopened.shutdown().expect("reopened shutdown");
    }

    /// A command too big for the door never reaches the mailbox, and the
    /// ledger does not move for it.
    ///
    /// This used to be about IMAGES: a caller handed in a whole ledger and the
    /// journal refused one above sixteen megabytes. Commands are verbs now, so
    /// the question moved with them — what must not get in is a command past
    /// the bound the mailbox's arithmetic depends on.
    #[test]
    fn an_oversized_command_never_enters_the_mailbox_or_moves_the_ledger() {
        let fixture = Fixture::new();
        let actor = start(&fixture, RuntimeBoot::Fresh { now_ms: 10 }, 2);
        let before = actor.view().expect("image before").revision();

        let refused = PlanCommand::checked(
            vec!["send".to_string(), "b".repeat(MAX_COMMAND_BYTES)],
            "team-1",
            "%1",
            capability_of("%1"),
            None,
            20,
        )
        .expect_err("a command past the door");
        assert_eq!(refused, RuntimeError::InvalidInput);

        // The door is not the only net: the actor answers the same way.
        let (decided, revision) = actor
            .plan(a_command(
                &["run-create", "--name", "nightly", "--retry-request", "r-1"],
                20,
            ))
            .expect("a command inside the bound still works");
        assert_eq!(decided.reply.exit_code, 0, "{}", decided.reply.stderr);
        assert_eq!(revision, before + 1);
        actor.shutdown().expect("shutdown");
    }

    #[test]
    fn reopen_reports_prepared_and_unknown_recovery_and_blocks_mutation() {
        for unknown in [false, true] {
            let fixture = Fixture::new();
            let journal = EffectJournal::new(&fixture.store);
            let lease = journal
                .claim_authority("main-ledger", &digest(0xf5), 1)
                .expect("setup authority");
            assert_eq!(
                journal
                    .import_legacy(&lease, &snapshot(0, "legacy"), &digest(0xaa), 10)
                    .expect("legacy import"),
                ImportResult::Imported
            );
            let request = EffectRequest::new(
                "main-ledger",
                digest(0x11),
                digest(0x21),
                digest(0xb1),
                digest(0xe1),
                HostEffectKind::Split,
            )
            .expect("effect request");
            let BeginEffect::Execute(prepared) = journal
                .prepare(&lease, 0, &snapshot(1, "prepared"), &request, 20)
                .expect("prepare effect")
            else {
                panic!("expected prepared effect");
            };
            if unknown {
                journal
                    .mark_unknown(
                        &lease,
                        prepared,
                        1,
                        &snapshot(2, "unknown"),
                        HostEffectFailure::Timeout,
                        30,
                    )
                    .expect("unknown effect")
                    .abandon("fixture: this arm only needed the row to read `unknown`");
            } else {
                prepared
                    .abandon("fixture: this arm leaves the row prepared for the reopen to find");
            }
            drop(lease);
            drop(journal);

            let actor = start(&fixture, RuntimeBoot::Reopen, 2);
            let image = actor.view().expect("recovery image");
            assert_eq!(image.recoveries().len(), 1);
            assert_eq!(
                image.recoveries()[0].state(),
                if unknown {
                    HostEffectState::Unknown
                } else {
                    HostEffectState::Prepared
                }
            );
            assert_eq!(
                actor
                    .plan(a_command(
                        &[
                            "run-create",
                            "--name",
                            "blocked",
                            "--retry-request",
                            "r-blocked"
                        ],
                        40
                    ))
                    .expect_err("a mutation while a host effect is unfinished"),
                RuntimeError::RecoveryRequired
            );
            assert_eq!(actor.shutdown(), Err(RuntimeError::RecoveryRequired));
        }
    }

    #[test]
    fn database_fences_cross_slot_effects_before_actor_reopen() {
        let fixture = Fixture::new();
        let journal = EffectJournal::new(&fixture.store);
        let lease = journal
            .claim_authority("main-ledger", &digest(0xf6), 1)
            .expect("setup authority");
        journal
            .import_legacy(&lease, &snapshot(0, "legacy"), &digest(0xaa), 10)
            .expect("legacy import");
        let first = EffectRequest::new(
            "main-ledger",
            digest(0x31),
            digest(0x41),
            digest(0xb1),
            digest(0xe1),
            HostEffectKind::Split,
        )
        .expect("first request");
        let begun = journal
            .prepare(&lease, 0, &snapshot(1, "prepared"), &first, 20)
            .expect("first prepare");
        assert!(matches!(begun, BeginEffect::Execute(_)));
        if let BeginEffect::Execute(permit) = begun {
            permit.abandon("fixture: this test wanted the row read, not the row moved");
        }
        let second = EffectRequest::new(
            "main-ledger",
            digest(0x32),
            digest(0x42),
            digest(0xb1),
            digest(0xe1),
            HostEffectKind::Split,
        )
        .expect("second request");
        assert!(matches!(
            journal.prepare(&lease, 1, &snapshot(2, "second"), &second, 21),
            Err(EffectJournalError::EffectInFlight)
        ));
        assert_eq!(journal.open_operations(&lease).expect("open rows").len(), 1);
        drop(lease);
        drop(journal);
        let actor = start(&fixture, RuntimeBoot::Reopen, 2);
        assert_eq!(actor.view().expect("recovery image").recoveries().len(), 1);
        assert_eq!(actor.shutdown(), Err(RuntimeError::RecoveryRequired));
    }

    /// A window reopening after the wall clock stepped BACK still writes.
    ///
    /// The store refuses a head that moves backwards — the right rule. The
    /// clamp that satisfies it used to be seeded from zero, so a reopened
    /// window whose wall clock sat behind the head (an NTP correction, or a
    /// head written by a machine ahead of this one) had every mutation
    /// refused until real time caught up with the old head. The clamp is
    /// seeded from the head itself now.
    #[test]
    fn a_reopened_window_accepts_a_clock_behind_the_heads() {
        let fixture = Fixture::new();
        /* The AUTHORITY is claimed and released on an honest clock; only the
         * HEAD is written by a fast caller — which is the shape the defect
         * needs, since the head's own clock is what the reopened clamp must
         * inherit. */
        let ahead = wall_clock_ms().saturating_add(1_000_000);
        {
            let actor = start(&fixture, RuntimeBoot::Fresh { now_ms: 10 }, 4);
            actor
                .plan(a_command(
                    &[
                        "run-create",
                        "--name",
                        "ahead",
                        "--retry-request",
                        "r-ahead",
                    ],
                    ahead,
                ))
                .expect("a run written at the fast clock");
            actor.shutdown().expect("a clean close");
        }
        let actor = start(&fixture, RuntimeBoot::Reopen, 4);
        let planned = actor.plan(a_command(
            &[
                "run-create",
                "--name",
                "behind",
                "--retry-request",
                "r-behind",
            ],
            50,
        ));
        assert!(
            planned.is_ok(),
            "a wall clock behind the head refused a mutation: {planned:?}"
        );
    }

    /// An operation the journal hands BACK (`Reconcile`) can be settled by
    /// the arm that receives it — and once settled, the same request name is
    /// offered a fresh attempt instead of the old refusal.
    ///
    /// Two halves. The VALIDATOR half: a retryable settlement with no retry
    /// floor is refused before the database is touched — the exact shape the
    /// shell's reconcile arm used to send and discard, leaving standing the
    /// very fence it was written to lift. The ROAD half: the valid shape
    /// settles, lowers the walk, and the next ask of the SAME name begins
    /// attempt two.
    #[test]
    fn a_reconciled_operation_settles_and_frees_its_name() {
        let fixture = Fixture::new();
        let actor = start(&fixture, RuntimeBoot::Fresh { now_ms: 10 }, 4);
        let ask = || {
            EffectRequest::new(
                "main-ledger",
                digest(0x51),
                digest(0x61),
                digest(0xb5),
                digest(0xe5),
                HostEffectKind::Split,
            )
            .expect("a request")
        };
        let (begun, _) = actor.prepare_effect(ask(), 20).expect("the reservation");
        assert!(
            matches!(begun, BeginEffect::Execute(_)),
            "a fresh slot must Execute"
        );
        /* The crash shape: a window that took a permit and died without
         * settling it. It is ABANDONED rather than dropped now that the
         * difference can be said — this is the one fixture where letting a
         * permit go IS the thing under test. The next ask of the same slot
         * must get the operation handed back. */
        if let BeginEffect::Execute(permit) = begun {
            permit.abandon("fixture: the crash shape — this window never settles this one");
        }
        let (begun, _) = actor.prepare_effect(ask(), 21).expect("the second ask");
        let BeginEffect::Reconcile(permit) = begun else {
            panic!("an open operation must be handed back, got {begun:?}");
        };
        assert_eq!(
            actor.settle_effect(
                permit,
                EffectSettlement::NotStarted {
                    failure: HostEffectFailure::Disconnected,
                    tombstone_digest: digest(0x71),
                    retryable: true,
                    retry_not_before_ms: None,
                    settled_at_ms: 22,
                },
            ),
            Err(RuntimeError::InvalidInput),
            "a retryable settlement with no floor must be refused whole"
        );
        /* The refused settlement moved nothing durable: the operation is
         * still open and the journal hands it back once more. */
        let (begun, _) = actor.prepare_effect(ask(), 23).expect("the third ask");
        let BeginEffect::Reconcile(permit) = begun else {
            panic!("the operation must still be open after the refused shape");
        };
        actor
            .settle_effect(
                permit,
                EffectSettlement::NotStarted {
                    failure: HostEffectFailure::Disconnected,
                    tombstone_digest: digest(0x71),
                    retryable: true,
                    retry_not_before_ms: Some(25),
                    settled_at_ms: 24,
                },
            )
            .expect("the valid shape settles");
        let (begun, _) = actor
            .prepare_effect(ask(), 26)
            .expect("the name asked again");
        let BeginEffect::Execute(permit) = begun else {
            panic!("a settled retryable name must begin again, got {begun:?}");
        };
        assert_eq!(permit.attempt(), 2, "the fresh walk is attempt two");
        /* Close what this test opened, so nothing stays walking. */
        actor
            .settle_effect(
                permit,
                EffectSettlement::NotStarted {
                    failure: HostEffectFailure::Refused,
                    tombstone_digest: digest(0x72),
                    retryable: false,
                    retry_not_before_ms: None,
                    settled_at_ms: 27,
                },
            )
            .expect("the cleanup settles");
    }

    #[test]
    fn bounded_mailbox_holds_the_line_and_shutdown_joins() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<RuntimeActor>();
        let fixture = Fixture::new();
        let actor = start(&fixture, RuntimeBoot::Fresh { now_ms: 10 }, 1);
        let sender = actor.sender.as_ref().expect("actor sender");
        let (entered, entered_rx) = mpsc::sync_channel(1);
        let (release, release_rx) = mpsc::sync_channel(1);
        let (finished, finished_rx) = mpsc::sync_channel(1);
        sender
            .try_send(ActorCommand::Hold {
                entered,
                release: release_rx,
                finished,
            })
            .expect("hold command");
        entered_rx.recv().expect("actor entered hold");
        let (queued_reply, queued_answer) = mpsc::sync_channel(0);
        sender
            .try_send(ActorCommand::Request {
                request: Box::new(RuntimeRequest::View),
                reply: queued_reply,
            })
            .expect("fill one mailbox slot");
        /* The mailbox is full and the actor is held: the next caller WAITS
         * its turn rather than losing it. A refusal here was the first
         * design, and under a burst of verbs it scattered `MailboxFull`
         * across whichever callers lost the race — every one of which would
         * simply have asked again. */
        std::thread::scope(|turns| {
            let parked = turns.spawn(|| actor.view());
            release.send(()).expect("release actor");
            finished_rx.recv().expect("hold finished");
            assert!(matches!(
                queued_answer.recv().expect("queued reply"),
                Ok(RuntimeReply::View(_))
            ));
            assert!(
                parked.join().expect("the waiter").is_ok(),
                "the caller that stood in line was never answered"
            );
        });
        actor.shutdown().expect("shutdown through bounded mailbox");

        assert!(matches!(
            RuntimeActor::start(
                &fixture.store,
                "other-ledger",
                RuntimeBoot::Reopen,
                0,
                TableFixture::holding(a_team()),
                Box::new(NoLauncher)
            ),
            Err(RuntimeError::InvalidMailboxCapacity)
        ));
        assert!(matches!(
            RuntimeActor::start(
                &fixture.store,
                "other-ledger",
                RuntimeBoot::Reopen,
                MAX_RUNTIME_MAILBOX + 1,
                TableFixture::holding(a_team()),
                Box::new(NoLauncher),
            ),
            Err(RuntimeError::InvalidMailboxCapacity)
        ));
    }

    /// The coordinator made its review command while the actor was waiting;
    /// the worker's hand-in entered the mailbox first. The actor must compare
    /// the review with the source it has WHEN it commits the command (t-6815).
    #[test]
    fn a_queued_review_cannot_approve_the_source_that_preceded_a_hand_in() {
        let fixture = Fixture::new();
        let actor = start_with(
            &fixture,
            cutover(Some(a_seated_legacy()), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let image = actor.view().expect("the seated run");
        let run = image.projection().runs[0].id.clone();
        let task = image.projection().tasks[0].id.clone();
        let attempt = image.projection().dispatches[0].id.clone();
        let (seated, _) = actor
            .plan(a_command(
                &["run-use", &run, "--retry-request", "seat-for-review"],
                11,
            ))
            .expect("the leader seats the legacy run");
        assert_eq!(seated.reply.exit_code, 0, "{}", seated.reply.stderr);
        let stale_review = a_command(
            &[
                "task-update",
                "--run",
                &run,
                "--task",
                &task,
                "--result",
                r#"{"verified":true,"testedHead":"abc1234"}"#,
                "--attempt",
                &attempt,
                "--source",
                "abc1234",
                "--retry-request",
                "queued-review",
            ],
            31,
        );
        let hand_in = PlanCommand::checked(
            vec![
                "send".to_string(),
                "--run".to_string(),
                run.clone(),
                "--type".to_string(),
                "worker_done".to_string(),
                "--body".to_string(),
                r#"{"ok":true,"head":"def5678"}"#.to_string(),
                "--retry-request".to_string(),
                "queued-hand-in".to_string(),
            ],
            "team-1",
            "%2",
            capability_of("%2"),
            Some(format!("actor-v1:{}", "b".repeat(64))),
            30,
        )
        .expect("the worker's command");

        let sender = actor.sender.as_ref().expect("actor sender");
        let (entered, entered_rx) = mpsc::sync_channel(1);
        let (release, release_rx) = mpsc::sync_channel(1);
        let (finished, finished_rx) = mpsc::sync_channel(1);
        sender
            .try_send(ActorCommand::Hold {
                entered,
                release: release_rx,
                finished,
            })
            .expect("hold the actor");
        entered_rx.recv().expect("actor is held");
        let (report_reply, reported) = mpsc::sync_channel(1);
        sender
            .try_send(ActorCommand::Request {
                request: Box::new(RuntimeRequest::Plan(hand_in)),
                reply: report_reply,
            })
            .expect("the hand-in stands first");
        let (review_reply, reviewed) = mpsc::sync_channel(1);
        sender
            .try_send(ActorCommand::Request {
                request: Box::new(RuntimeRequest::Plan(stale_review)),
                reply: review_reply,
            })
            .expect("the earlier observation stands second");
        release.send(()).expect("release the actor");
        finished_rx.recv().expect("actor has resumed");
        let RuntimeReply::Planned {
            decided: report,
            revision: report_revision,
        } = reported
            .recv()
            .expect("hand-in reply")
            .expect("hand-in decision")
        else {
            panic!("the hand-in was not planned");
        };
        assert_eq!(report.reply.exit_code, 0, "{}", report.reply.stderr);
        let RuntimeReply::Planned {
            decided: review,
            revision: review_revision,
        } = reviewed
            .recv()
            .expect("review reply")
            .expect("review decision")
        else {
            panic!("the review was not planned");
        };
        assert_ne!(review.reply.exit_code, 0, "the old source was accepted");
        assert!(
            review.reply.stderr.contains("source"),
            "{}",
            review.reply.stderr
        );
        assert_eq!(
            review_revision, report_revision,
            "a refusal wrote a success receipt"
        );
        let image = actor.view().expect("the ledger after both requests");
        let task_row = image
            .projection()
            .tasks
            .iter()
            .find(|one| one.id == task)
            .expect("the task");
        assert!(task_row.result.as_str().contains("def5678"));
        actor.shutdown().expect("join the actor");
    }

    #[test]
    fn a_live_actor_fences_external_authority_claims() {
        let fixture = Fixture::new();
        let actor = start(&fixture, RuntimeBoot::Fresh { now_ms: 10 }, 2);
        let journal = EffectJournal::new(&fixture.store);
        assert!(matches!(
            journal.claim_authority("main-ledger", &digest(0xf7), 20),
            Err(EffectJournalError::OwnerBusy)
        ));
        assert_eq!(actor.view().expect("owner remains live").revision(), 1);
        actor.shutdown().expect("release owner");
    }

    #[test]
    fn a_duplicate_actor_loses_the_durable_cas_and_closes() {
        let fixture = Fixture::new();
        let owner = start(&fixture, RuntimeBoot::Fresh { now_ms: 10 }, 2);
        assert!(matches!(
            RuntimeActor::start(
                &fixture.store,
                "main-ledger",
                RuntimeBoot::Reopen,
                2,
                TableFixture::holding(a_team()),
                Box::new(NoLauncher)
            ),
            Err(RuntimeError::AuthorityChanged)
        ));
        assert_eq!(owner.shutdown().expect("join owner").revision(), 1);
    }

    /// A runtime that could not write does not adopt somebody else's ledger
    /// while it is trying to recover.
    ///
    /// The healthy path refuses a ledger that moved underneath it. The
    /// recovering path reads the disk on purpose, so without a rule of its own
    /// it would take whatever it found — a fail-open reachable only after a
    /// fault, which is the worst place to have one.
    #[test]
    fn a_recovering_runtime_will_not_take_over_a_ledger_that_moved() {
        let fixture = Fixture::new();
        let actor = start(&fixture, RuntimeBoot::Fresh { now_ms: 10 }, 2);

        let connection = fixture.store.connection().expect("store connection");
        connection
            .execute_batch(
                "CREATE TRIGGER fail_runtime_advance
                    AFTER UPDATE OF revision ON orchestration_ledger_heads
                    BEGIN SELECT RAISE(ABORT, 'injected runtime failure'); END;",
            )
            .expect("runtime fault");
        assert_eq!(
            actor
                .plan(a_command(
                    &["run-create", "--name", "lost", "--retry-request", "r-lost"],
                    20,
                ))
                .expect_err("a write the disk refuses"),
            RuntimeError::NotDurable
        );
        connection
            .execute_batch("DROP TRIGGER fail_runtime_advance;")
            .expect("remove runtime fault");

        // Somebody else moves the ledger while this one is poisoned.
        ledger_store::write(
            &connection,
            "main-ledger",
            1,
            2,
            &Ledger::new().export(),
            21,
        )
        .expect("an outside writer");
        drop(connection);

        assert_eq!(
            actor
                .view()
                .expect_err("a recovering runtime reading somebody else's ledger"),
            RuntimeError::AuthorityChanged
        );
    }

    /// Every verb that reaches the plan is counted by UTC day with its
    /// refusals (t-6742) — the reads too, which file no receipt and move no
    /// revision — and the count rides the next durable write. Receipts name
    /// their verb on the same road.
    #[test]
    fn a_verb_call_is_counted_by_day_and_rides_the_next_durable_write() {
        let fixture = Fixture::new();
        let actor = start(&fixture, RuntimeBoot::Fresh { now_ms: 10 }, 2);
        let day = 1_790_208_000_000_i64; // 2026-09-24T00:00:00Z
        let (_, opened) = actor
            .plan(a_command(
                &["run-create", "--name", "counted", "--retry-request", "r-1"],
                day + 1,
            ))
            .expect("a run");
        let (read, after_read) = actor
            .plan(a_command(&["worker-read", "--worker", "w-404"], day + 2))
            .expect("planned");
        assert_ne!(read.reply.exit_code, 0, "an unknown worker is refused");
        assert_eq!(after_read, opened, "a read moved the revision");
        let (_, after_write) = actor
            .plan(a_command(
                &["task-create", "--spec", "x", "--retry-request", "r-2"],
                day + 3,
            ))
            .expect("a write");
        assert!(after_write > opened);

        // Read back off the store, as JSON: a store that keeps no tallies and
        // no verbs compiles this and fails it on the assertion (t-6742 R4).
        let connection = fixture.store.connection().expect("store connection");
        let held = ledger_store::read(&connection, "main-ledger", PROJECTION_SCHEMA)
            .expect("the store reads")
            .expect("and the ledger is there");
        let stored = serde_json::to_value(&held.projection).expect("a projection");
        let rows: Vec<serde_json::Value> = stored
            .get("verb_tallies")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            rows,
            vec![
                serde_json::json!({"verb": "run-create", "day_start_ms": day, "calls": 1, "refused": 0}),
                serde_json::json!({"verb": "worker-read", "day_start_ms": day, "calls": 1, "refused": 1}),
                serde_json::json!({"verb": "task-create", "day_start_ms": day, "calls": 1, "refused": 0}),
            ]
        );
        assert_eq!(
            stored["served"]
                .as_array()
                .expect("receipts")
                .iter()
                .map(|row| row.get("verb").and_then(serde_json::Value::as_str))
                .collect::<Vec<_>>(),
            vec![Some("run-create"), Some("task-create")],
            "a read filed no receipt, and each receipt names its verb"
        );
    }

    /// A letter sent through the runtime adds its one row and touches no other
    /// letter (t-82988): the runtime writes an export that says how each run's
    /// rows last changed, through the store's memory of what it last wrote.
    /// The first letter after the seeded boot and the one after it, both.
    #[test]
    fn a_letter_sent_through_the_runtime_adds_its_one_row() {
        const LETTERS: usize = 1_000;
        let fixture = Fixture::new();
        let seeded = ledger_store::a_ledger_with_mail(LETTERS);
        let busy = seeded.runs()[0].id.clone();
        let actor = start(
            &fixture,
            RuntimeBoot::Cutover {
                legacy: Some(Box::new((seeded.export(), digest(7)))),
                now_ms: 10,
            },
            2,
        );
        let connection = fixture.store.connection().expect("store connection");
        ledger_store::count_letter_rows(&connection);
        for (at, name) in ["r-first-letter", "r-second-letter"]
            .into_iter()
            .enumerate()
        {
            let (sent, _) = actor
                .plan(a_command(
                    &[
                        "send",
                        "--run",
                        &busy,
                        "--to",
                        &format!("run:{busy}"),
                        "--type",
                        "status",
                        "--body",
                        "one more",
                        "--retry-request",
                        name,
                    ],
                    20 + at as i64,
                ))
                .expect("the letter");
            assert_eq!(sent.reply.exit_code, 0, "{}", sent.reply.stderr);
        }
        assert_eq!(
            ledger_store::letter_rows_touched(&connection),
            (2, 0, 0),
            "(inserted, updated, deleted) letters for two new letters"
        );
        drop(connection);
        actor.shutdown().expect("release owner");
    }

    /// A store left on disk holding `letters` letters of `body_bytes` bytes in
    /// its first run and a few in its second, its own handle and runtime gone:
    /// what a window finds when it opens (t-85378). Answers the folder that
    /// keeps it, and its path.
    fn a_store_left_on_disk(letters: usize, body_bytes: usize) -> (TempDir, std::path::PathBuf) {
        let mut seeded = ledger_store::a_ledger_with_mail_of(letters, body_bytes);
        for at in 0..3 {
            ledger_store::a_letter_to(&mut seeded, 1, 3 + at);
        }
        a_store_holding(&seeded)
    }

    /// A store left on disk holding `seeded`, its own handle and runtime gone.
    fn a_store_holding(seeded: &Ledger) -> (TempDir, std::path::PathBuf) {
        let fixture = Fixture::new();
        let actor = start(
            &fixture,
            RuntimeBoot::Cutover {
                legacy: Some(Box::new((seeded.export(), digest(7)))),
                now_ms: 10,
            },
            2,
        );
        actor.shutdown().expect("release owner");
        let Fixture { _root: root, store } = fixture;
        drop(store);
        let path = root.path().join("authority").join("authority.sqlite");
        (root, path)
    }

    /// What a window's boot does with a store it has just opened, on this
    /// thread so a write's work can be read here. Dropped without a word, it is
    /// a window killed where it stands: the lock goes with the process, and the
    /// authority row stays claimed.
    struct Opened {
        store: WorkflowStore,
        journal: EffectJournal,
        lease: AuthorityLease,
        ledger: Ledger,
        revision: u64,
    }

    fn booted(store: WorkflowStore) -> Opened {
        let journal = EffectJournal::new(&store);
        let lease = journal
            .claim_authority("main-ledger", &digest(9), 100)
            .expect("the authority");
        let held = ledger_store::read_repairable(
            &store.connection().expect("store connection"),
            "main-ledger",
            PROJECTION_SCHEMA,
        )
        .expect("the store reads")
        .expect("the ledger is there");
        let (ledger, revision, repairs, _) =
            rebuild_stored_ledger(&journal, &lease, held, 100).expect("a sound ledger");
        assert!(repairs.is_empty(), "nothing here needs repair: {repairs:?}");
        Opened {
            store,
            journal,
            lease,
            ledger,
            revision,
        }
    }

    fn opened(path: &std::path::Path) -> Opened {
        booted(WorkflowStore::open(path).expect("the open checks the store"))
    }

    impl Opened {
        /// One more letter, written the way the runtime writes one. Answers
        /// what the write cost.
        fn a_letter(&mut self, now_ms: i64) -> ledger_store::WriteWork {
            ledger_store::one_more_letter(&mut self.ledger, now_ms);
            let export = self.ledger.export_marked();
            let before = ledger_store::write_work_here();
            self.journal
                .advance_ledger(&self.lease, self.revision, &export, now_ms)
                .expect("the write");
            self.revision += 1;
            ledger_store::write_work_here().since(before)
        }
    }

    /// A real runtime on the store at `path`, one letter through it, and a
    /// clean shutdown.
    fn a_letter_through_a_runtime(path: &std::path::Path, name: &str, now_ms: i64) {
        let store = WorkflowStore::open(path).expect("the open checks the store");
        let actor = RuntimeActor::start(
            &store,
            "main-ledger",
            RuntimeBoot::Reopen,
            4,
            TableFixture::holding(a_team()),
            Box::new(NoLauncher),
        )
        .expect("runtime actor");
        let sent = a_letter_by(&actor, name, now_ms).expect("the letter");
        assert_eq!(sent.reply.exit_code, 0, "{}", sent.reply.stderr);
        actor.shutdown().expect("release owner");
    }

    fn a_letter_by(
        actor: &RuntimeActor,
        name: &str,
        now_ms: i64,
    ) -> Result<Box<Decided>, RuntimeError> {
        let busy = actor.view().expect("an image").projection().runs[0]
            .id
            .clone();
        actor
            .plan(a_command(
                &[
                    "send",
                    "--run",
                    &busy,
                    "--to",
                    &format!("run:{busy}"),
                    "--type",
                    "status",
                    "--body",
                    "one more",
                    "--retry-request",
                    name,
                ],
                now_ms,
            ))
            .map(|(decision, _)| decision)
    }

    /// A clock past the hour a first sweep waits for, and before any letter of
    /// these ledgers is old enough for it to give up.
    const WINDOW_NOW_MS: i64 = 4_000_000;

    /// What a window does with a store on its way up, in its order
    /// (`orchestration::open_with_headroom` in the shell): the open, the
    /// runtime, a look for what the last window left unsettled, the restart
    /// sweep.
    fn a_windows_boot(path: &std::path::Path, now_ms: i64) -> (WorkflowStore, RuntimeActor) {
        let store = WorkflowStore::open(path).expect("the open checks the store");
        let actor = RuntimeActor::start(
            &store,
            "main-ledger",
            RuntimeBoot::Cutover {
                legacy: None,
                now_ms,
            },
            4,
            TableFixture::holding(a_team()),
            Box::new(NoLauncher),
        )
        .expect("runtime actor");
        let image = actor.view().expect("an image");
        assert!(image.recoveries().is_empty(), "nothing here was in flight");
        actor.window_restarted(now_ms).expect("the restart sweep");
        (store, actor)
    }

    /// The sweeps of a window's beat with nothing to tell (`orchestration::tick`
    /// in the shell), the hourly one due.
    fn a_windows_first_beat(actor: &RuntimeActor, now_ms: i64) {
        actor
            .readiness_sweep(Vec::new(), Vec::new(), now_ms)
            .expect("the readiness sweep");
        actor
            .quiet_sweep(Vec::new(), now_ms)
            .expect("the quiet sweep");
        actor
            .idle_sweep(Vec::new(), now_ms)
            .expect("the idle sweep");
        actor
            .panes_missing(Vec::new(), now_ms)
            .expect("the missing panes");
        actor
            .panes_seen(Vec::new(), now_ms)
            .expect("the seen panes");
        actor.retention_sweep(now_ms).expect("the hourly sweep");
    }

    /// The first letter of a window that came up as a window does digests what
    /// moved (t-85378 r2): its restart sweep and its first beat found nothing
    /// to do, and reached for no list.
    #[test]
    fn the_first_letter_after_a_windows_boot_digests_only_what_moved() {
        const LETTERS: usize = 2_000;
        let (_root, path) = a_store_left_on_disk(LETTERS, 500);
        let (store, actor) = a_windows_boot(&path, WINDOW_NOW_MS);
        a_windows_first_beat(&actor, WINDOW_NOW_MS);
        let image = actor.view().expect("an image");
        assert_eq!(image.first_write(), None, "nothing here needed a write");

        let sent = a_letter_by(&actor, "r-first", WINDOW_NOW_MS + 1).expect("the letter");
        assert_eq!(sent.reply.exit_code, 0, "{}", sent.reply.stderr);

        let first = actor
            .view()
            .expect("an image")
            .first_write()
            .expect("the letter was written");
        assert!(first.lists_carried, "the open's digests were not carried");
        assert!(
            first.rows_digested < (LETTERS / 10) as u64,
            "the first letter digested {} rows of a ledger of {LETTERS} letters",
            first.rows_digested
        );
        actor.shutdown().expect("release owner");
        drop(store);
        WorkflowStore::open(&path).expect("the next open checks every witness the write left");
    }

    /// A restart with rows to settle writes them, and digests the run they sit
    /// in, not the run with the mail (t-85378 r2). What it settled is what it
    /// always settled, and the next open passes the store.
    #[test]
    fn a_restart_that_settles_rows_digests_only_the_run_they_sit_in() {
        const LETTERS: usize = 2_000;
        let (_root, path) = a_store_holding(&ledger_store::a_ledger_with_every_table(LETTERS, 500));
        let (store, actor) = a_windows_boot(&path, WINDOW_NOW_MS);
        let image = actor.view().expect("an image");
        let first = image.first_write().expect("the sweep wrote");
        assert!(first.lists_carried, "the open's digests were not carried");
        assert!(
            first.rows_digested < (LETTERS / 10) as u64,
            "the sweep digested {} rows of a ledger of {LETTERS} letters",
            first.rows_digested
        );
        let rows = image.projection();
        let walked = rows
            .messages
            .iter()
            .find(|held| held.id == "m-walking")
            .expect("the handover row");
        let body: serde_json::Value = serde_json::from_str(walked.body.as_str()).expect("json");
        assert_eq!(body["status"], "interrupted");
        assert_eq!(body["interruptedMs"], WINDOW_NOW_MS);
        assert_eq!(
            rows.runs[1]
                .coordinator
                .as_ref()
                .and_then(|held| held.vacated_ms),
            Some(WINDOW_NOW_MS)
        );
        let state_of = |id: &str| {
            rows.workers
                .iter()
                .find(|worker| worker.id == id)
                .map(|worker| worker.state.as_str())
                .expect("the worker")
        };
        assert_eq!(state_of("w-asleep"), "sleeping");
        assert_eq!(state_of("w-far"), "released");
        assert!(
            rows.messages
                .iter()
                .any(|held| held.from == "worker:w-far" && held.body.as_str().contains("borrowed")),
            "the borrowed pane's ending was not queued for its home"
        );
        actor.shutdown().expect("release owner");
        drop(store);
        WorkflowStore::open(&path).expect("the next open checks what the sweep left");
    }

    /// The first write after a window opens digests what moved, not the whole
    /// ledger a second time (t-85378, review t-85335 P3-2): the open has just
    /// digested these very rows.
    #[test]
    fn the_first_write_after_an_open_digests_only_what_moved() {
        const LETTERS: usize = 2_000;
        let (_root, path) = a_store_left_on_disk(LETTERS, 500);
        let mut window = opened(&path);
        let connection = window.store.connection().expect("store connection");
        ledger_store::count_letter_rows(&connection);

        let spent = window.a_letter(101);

        assert_eq!(
            ledger_store::letter_rows_touched(&connection),
            (1, 0, 0),
            "(inserted, updated, deleted) letters for one new letter"
        );
        assert!(
            spent.rows_digested < (LETTERS / 10) as u64,
            "the first write digested {spent:?} of a ledger of {LETTERS} letters"
        );
        let held = ledger_store::read(&connection, "main-ledger", PROJECTION_SCHEMA)
            .expect("it reads")
            .expect("it is there");
        assert_eq!(held.projection, window.ledger.export());
        drop((connection, window));
        WorkflowStore::open(&path).expect("the next open checks every witness the write left");
    }

    /// Damage done after the first write of a window is refused by the next
    /// open, whichever row or witness it fell on: the first write leaves the
    /// witnesses a whole digest would (t-85378).
    #[test]
    fn damage_after_the_first_write_is_refused_by_the_next_open() {
        for damage in [
            "UPDATE ledger_messages SET body = 'tampered' WHERE ordinal = 0",
            "DELETE FROM ledger_messages WHERE ordinal = 1",
            "UPDATE ledger_runs SET name = 'tampered' WHERE ordinal = 0",
            "UPDATE ledger_table_digests SET digest = zeroblob(32)
              WHERE table_name = 'ledger_messages'",
            "UPDATE orchestration_ledger_heads SET table_digest_root = zeroblob(32)",
        ] {
            let (_root, path) = a_store_left_on_disk(100, 50);
            let mut window = opened(&path);
            window.a_letter(101);
            window
                .store
                .connection()
                .expect("store connection")
                .execute(damage, [])
                .expect("private damage fixture");
            drop(window);
            assert_eq!(
                WorkflowStore::open(&path).err(),
                Some(crate::workflow_store::WorkflowStoreError::Corrupt),
                "{damage}"
            );
        }
    }

    /// A row that changed between the open and the boot's read is not the row
    /// the open digested, so nothing the open made is carried over: the first
    /// write digests the ledger whole and takes the row, and the next open
    /// passes the store, as it always has (t-85378).
    #[test]
    fn a_row_changed_between_the_open_and_the_boot_is_digested_as_it_always_was() {
        const LETTERS: usize = 100;
        let (_root, path) = a_store_left_on_disk(LETTERS, 50);
        let store = WorkflowStore::open(&path).expect("the open checks the store");
        store
            .connection()
            .expect("store connection")
            // The same length: the head's byte count would refuse any other.
            .execute(
                "UPDATE ledger_messages SET body = substr('x' || body, 1, length(body))
                  WHERE ordinal = 0",
                [],
            )
            .expect("a change behind the store");
        let mut window = booted(store);
        let spent = window.a_letter(101);
        assert!(
            spent.rows_digested >= LETTERS as u64,
            "{spent:?}: rows the open never saw took its digests"
        );
        drop(window);
        WorkflowStore::open(&path).expect("the first write digested what it holds");
    }

    /// Whatever format a store comes up from — this build's, generation one's
    /// digests and dense places, digests with no generation on them, columns a
    /// later build added — a window killed before its first write leaves a
    /// store the next open passes, and so do the writes after it (t-85378).
    #[test]
    fn a_store_of_any_format_opens_after_a_kill_before_the_first_write_and_after_the_writes() {
        const NO_GENERATION: &str =
            "ALTER TABLE ledger_table_digests DROP COLUMN format_generation;
             ALTER TABLE orchestration_ledger_heads DROP COLUMN table_digest_root;
             ALTER TABLE orchestration_ledger_heads DROP COLUMN table_digest_format_generation;";
        const FEWER_COLUMNS: &str = "ALTER TABLE ledger_messages DROP COLUMN payload;
             ALTER TABLE ledger_workers DROP COLUMN session;";
        for (format, generation_one, sql) in [
            ("this build's", false, ""),
            ("generation one", true, ""),
            ("no generation", true, NO_GENERATION),
            ("fewer columns", false, FEWER_COLUMNS),
        ] {
            let (_root, path) = a_store_left_on_disk(60, 50);
            let aging = WorkflowStore::open(&path).expect("the store to age");
            let connection = aging.connection().expect("store connection");
            if generation_one {
                let held = ledger_store::read(&connection, "main-ledger", PROJECTION_SCHEMA)
                    .expect("it reads")
                    .expect("it is there");
                ledger_store::as_generation_one_wrote_it(
                    &connection,
                    "main-ledger",
                    &held.projection,
                );
            }
            connection
                .execute_batch(sql)
                .unwrap_or_else(|why| panic!("{format}: {why}"));
            drop((connection, aging));

            for _kill in 0..2 {
                drop(opened(&path));
            }
            let mut window = opened(&path);
            window.a_letter(101);
            let holds = window.ledger.export();
            drop(window);
            a_letter_through_a_runtime(&path, "r-after-the-first", 102);
            let reopened = WorkflowStore::open(&path)
                .unwrap_or_else(|why| panic!("{format}: the last open refused it: {why}"));
            let held = ledger_store::read(
                &reopened.connection().expect("store connection"),
                "main-ledger",
                PROJECTION_SCHEMA,
            )
            .expect("it reads")
            .expect("it is there");
            assert_eq!(
                held.projection.messages.len(),
                holds.messages.len() + 1,
                "{format}"
            );
        }
    }

    /// A boot that repairs writes the repair before anything else, and what it
    /// wrote passes the next open (t-85378).
    #[test]
    fn a_boot_that_repairs_leaves_a_store_the_next_open_passes() {
        let fixture = Fixture::new();
        ledger_store::write(
            &fixture.store.connection().expect("private store"),
            "main-ledger",
            0,
            7,
            &an_unattempted_dispatched_legacy(),
            7,
        )
        .expect("historical generation");
        let Fixture { _root: root, store } = fixture;
        drop(store);
        let path = root.path().join("authority").join("authority.sqlite");
        for round in 0..2 {
            let store = WorkflowStore::open(&path)
                .unwrap_or_else(|why| panic!("round {round}: the open refused it: {why}"));
            let actor = RuntimeActor::start(
                &store,
                "main-ledger",
                RuntimeBoot::Reopen,
                4,
                a_seated_table(),
                Box::new(NoLauncher),
            )
            .expect("runtime actor");
            assert_eq!(
                actor.view().expect("an image").revision(),
                8,
                "round {round}: the repair is written once"
            );
            actor.shutdown().expect("release owner");
        }
        WorkflowStore::open(&path).expect("the last open checks it");
    }

    /// A retention sweep as a window's first write, folding letters out of a
    /// working run, leaves a store the next open passes (t-85378).
    #[test]
    fn a_sweep_as_the_first_write_leaves_a_store_the_next_open_passes() {
        let (_root, path) = a_store_left_on_disk(200, 50);
        let store = WorkflowStore::open(&path).expect("the open checks the store");
        let actor = RuntimeActor::start(
            &store,
            "main-ledger",
            RuntimeBoot::Reopen,
            4,
            TableFixture::holding(a_team()),
            Box::new(NoLauncher),
        )
        .expect("runtime actor");
        let before = actor.view().expect("an image").projection().messages.len();
        actor
            .retention_sweep(i64::from(u32::MAX) * 1_000)
            .expect("the sweep");
        let after = actor.view().expect("an image");
        assert!(
            after.projection().messages.len() < before,
            "the sweep took no letter"
        );
        actor.shutdown().expect("release owner");
        WorkflowStore::open(&path).expect("the next open checks what the sweep left");
    }

    /// Another handle or another writer between the open and the boot: the
    /// boot reads what that writer left, nothing the open made is carried over
    /// a row it did not digest, and the next open passes (t-85378).
    #[test]
    fn another_writer_between_the_open_and_the_boot_leaves_a_store_the_next_open_passes() {
        const LETTERS: usize = 100;
        let (_root, path) = a_store_left_on_disk(LETTERS, 50);
        let store = WorkflowStore::open(&path).expect("the open checks the store");
        drop(WorkflowStore::open(&path).expect("a second opener checks it too"));
        let connection = store.connection().expect("another connection");
        let held = ledger_store::read(&connection, "main-ledger", PROJECTION_SCHEMA)
            .expect("it reads")
            .expect("it is there");
        let mut ledger = Ledger::rebuild(held.projection).expect("a sound ledger");
        ledger_store::one_more_letter(&mut ledger, 50);
        ledger_store::write(
            &connection,
            "main-ledger",
            held.revision,
            held.revision + 1,
            &ledger.export(),
            50,
        )
        .expect("the other writer");
        drop(connection);

        let mut window = booted(store);
        assert_eq!(window.revision, held.revision + 1);
        let spent = window.a_letter(101);
        assert!(
            spent.rows_digested >= LETTERS as u64,
            "{spent:?}: rows the open never saw took its digests"
        );
        drop(window);
        WorkflowStore::open(&path).expect("the next open checks it");
    }

    /// Another writer between the boot and the first write: that write is
    /// refused by the head's revision, the other writer's ledger stands, and
    /// the next open passes it (t-85378).
    #[test]
    fn another_writer_before_the_first_write_refuses_it_and_the_next_open_passes() {
        let (_root, path) = a_store_left_on_disk(100, 50);
        let mut window = opened(&path);
        let connection = window.store.connection().expect("another connection");
        let mut theirs = window.ledger.clone();
        ledger_store::a_letter_to(&mut theirs, 1, 50);
        ledger_store::write(
            &connection,
            "main-ledger",
            window.revision,
            window.revision + 1,
            &theirs.export(),
            50,
        )
        .expect("the other writer");
        ledger_store::one_more_letter(&mut window.ledger, 101);
        let refused = window
            .journal
            .advance_ledger(
                &window.lease,
                window.revision,
                &window.ledger.export_marked(),
                101,
            )
            .expect_err("a write against a revision that moved");
        assert_eq!(refused, EffectJournalError::RevisionMismatch);
        drop((connection, window));
        let reopened = WorkflowStore::open(&path).expect("the other writer's ledger stands");
        let held = ledger_store::read(
            &reopened.connection().expect("store connection"),
            "main-ledger",
            PROJECTION_SCHEMA,
        )
        .expect("it reads")
        .expect("it is there");
        assert_eq!(held.projection, theirs.export());
    }

    /// A first write the store refuses is rolled back, the runtime takes the
    /// disk's word, its next write goes through and the next open passes
    /// (t-85378).
    #[test]
    fn a_first_write_that_fails_leaves_a_store_the_next_open_passes() {
        let (_root, path) = a_store_left_on_disk(100, 50);
        let store = WorkflowStore::open(&path).expect("the open checks the store");
        let actor = RuntimeActor::start(
            &store,
            "main-ledger",
            RuntimeBoot::Reopen,
            4,
            TableFixture::holding(a_team()),
            Box::new(NoLauncher),
        )
        .expect("runtime actor");
        let connection = store.connection().expect("store connection");
        connection
            .execute_batch(
                "CREATE TRIGGER fail_row_insert
                    AFTER INSERT ON ledger_messages
                    BEGIN SELECT RAISE(ABORT, 'injected row failure'); END;",
            )
            .expect("row fault");
        assert_eq!(
            a_letter_by(&actor, "r-lost", 200).expect_err("a write the rows refused"),
            RuntimeError::NotDurable
        );
        connection
            .execute_batch("DROP TRIGGER fail_row_insert;")
            .expect("remove row fault");
        let sent = a_letter_by(&actor, "r-kept", 201).expect("the letter after the fault");
        assert_eq!(sent.reply.exit_code, 0, "{}", sent.reply.stderr);
        drop(connection);
        actor.shutdown().expect("release owner");
        WorkflowStore::open(&path).expect("the next open checks it");
    }

    /// What a window that opens a store three times leaves, line by line, on a
    /// ledger nothing random went into and with rows in every table: the root,
    /// the rows and where each table's rows sit. Printed, never asserted: the
    /// same lines read on the tree before a change to the write and after it
    /// (t-85378).
    #[test]
    #[ignore = "a comparison: prints what a reopened runtime leaves, to diff across two trees"]
    fn print_what_a_reopened_runtime_leaves() {
        use sha2::{Digest as _, Sha256};
        let (_root, path) = a_store_holding(&ledger_store::a_ledger_with_every_table(300, 500));
        let say = |step: &str, store: &WorkflowStore| {
            let connection = store.connection().expect("store connection");
            let held = ledger_store::read(&connection, "main-ledger", PROJECTION_SCHEMA)
                .expect("it reads")
                .expect("it is there");
            let root: Vec<u8> = connection
                .query_row(
                    "SELECT table_digest_root FROM orchestration_ledger_heads",
                    [],
                    |row| row.get(0),
                )
                .expect("the root");
            let rows = serde_json::to_vec(&held.projection).expect("the rows");
            let mut places = String::new();
            for table in [
                "ledger_runs",
                "ledger_tasks",
                "ledger_dispatches",
                "ledger_workers",
                "ledger_attachments",
                "ledger_gates",
                "ledger_messages",
                "ledger_inboxes",
                "ledger_acked",
                "ledger_bound",
                "ledger_served",
            ] {
                let (count, sum): (i64, i64) = connection
                    .query_row(
                        &format!("SELECT COUNT(*), COALESCE(SUM(ordinal), 0) FROM {table}"),
                        [],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .expect("the table's places");
                places.push_str(&format!(" {table}={count}/{sum}"));
            }
            eprintln!(
                "leaves: {step} revision={} root={} rows={:x}{places}",
                held.revision,
                root.iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>(),
                Sha256::digest(&rows),
            );
        };
        let mut now_ms = WINDOW_NOW_MS;
        for opening in 0..3 {
            let (store, actor) = a_windows_boot(&path, now_ms);
            say(&format!("opening {opening}, restarted"), &store);
            a_windows_first_beat(&actor, now_ms);
            say(&format!("opening {opening}, first beat"), &store);
            let busy = actor.view().expect("an image").projection().runs[0]
                .id
                .clone();
            let address = format!("run:{busy}");
            for (step, argv) in [
                (
                    "a letter",
                    vec!["send", "--run", &busy, "--to", &address, "--type", "status"],
                ),
                ("a run", vec!["run-create", "--name", "another"]),
                ("a task", vec!["task-create", "--spec", "something to do"]),
                (
                    "another letter",
                    vec!["send", "--run", &busy, "--to", &address, "--type", "status"],
                ),
            ] {
                let name = format!("r-{opening}-{now_ms}");
                let mut argv = argv;
                if argv[0] == "send" {
                    argv.extend(["--body", "one more"]);
                }
                argv.extend(["--retry-request", &name]);
                let (done, _) = actor.plan(a_command(&argv, now_ms)).expect("the verb");
                assert_eq!(done.reply.exit_code, 0, "{step}: {}", done.reply.stderr);
                now_ms += 1;
                say(&format!("opening {opening}, {step}"), &store);
            }
            actor.shutdown().expect("release owner");
        }
    }

    /// What the first write costs on a window's way up, on a ledger of the
    /// person's letters and bytes (t-85378 r2): the open, the boot, the restart
    /// sweep, the first letter and the one after it, a round for each opening.
    /// The first round's sweep has seats, workers and a handover to settle, and
    /// the rounds after it have nothing. Prints, never asserts: the same lines
    /// read on the tree before the change and after it. Run it alone, as the
    /// work it reads is the whole process's, and under `taskpolicy -b` for the
    /// low-spec profile.
    #[test]
    #[ignore = "a measurement: prints what the first write after an open costs"]
    fn measure_the_first_write_after_an_open() {
        const LETTERS: usize = 43_540;
        const BODY_BYTES: usize = 1_000;
        const ROUNDS: usize = 6;
        let (_root, path) = a_store_holding(&ledger_store::a_ledger_with_every_table(
            LETTERS, BODY_BYTES,
        ));
        let mut now_ms = WINDOW_NOW_MS;
        let cost = |spent: ledger_store::WriteWork| {
            format!(
                "digests={:.1}ms rows={:.1}ms digested={} rows, {} bytes, written={} rows, writes={}",
                spent.digest_ns as f64 / 1e6,
                spent.rows_ns as f64 / 1e6,
                spent.rows_digested,
                spent.bytes_digested,
                spent.rows_written,
                spent.writes,
            )
        };
        for round in 0..ROUNDS {
            let opening = std::time::Instant::now();
            let store = WorkflowStore::open(&path).expect("the open checks the store");
            let open_ms = opening.elapsed().as_secs_f64() * 1000.0;
            let booting = std::time::Instant::now();
            let actor = RuntimeActor::start(
                &store,
                "main-ledger",
                RuntimeBoot::Cutover {
                    legacy: None,
                    now_ms,
                },
                4,
                TableFixture::holding(a_team()),
                Box::new(NoLauncher),
            )
            .expect("runtime actor");
            let boot_ms = booting.elapsed().as_secs_f64() * 1000.0;
            let work = ledger_store::write_work();
            let sweeping = std::time::Instant::now();
            actor.window_restarted(now_ms).expect("the restart sweep");
            let sweep_ms = sweeping.elapsed().as_secs_f64() * 1000.0;
            let swept = cost(ledger_store::write_work().since(work));
            a_windows_first_beat(&actor, now_ms);
            let busy = actor.view().expect("an image").projection().runs[0]
                .id
                .clone();
            let address = format!("run:{busy}");
            let mut letters = String::new();
            for which in ["first", "second"] {
                let name = format!("r-{round}-{which}");
                let command = a_command(
                    &[
                        "send",
                        "--run",
                        &busy,
                        "--to",
                        &address,
                        "--type",
                        "status",
                        "--body",
                        "one more",
                        "--retry-request",
                        &name,
                    ],
                    now_ms,
                );
                now_ms += 1;
                let work = ledger_store::write_work();
                let sending = std::time::Instant::now();
                let (sent, _) = actor.plan(command).expect("the letter");
                let wall_ms = sending.elapsed().as_secs_f64() * 1000.0;
                assert_eq!(sent.reply.exit_code, 0, "{}", sent.reply.stderr);
                let spent = ledger_store::write_work().since(work);
                letters.push_str(&format!(" {which}: wall={wall_ms:.1}ms {};", cost(spent)));
            }
            actor.shutdown().expect("release owner");
            eprintln!(
                "measure: round {round}, {LETTERS} letters of {BODY_BYTES} bytes: \
                 open={open_ms:.1}ms boot={boot_ms:.1}ms sweep={sweep_ms:.1}ms ({swept});{letters}"
            );
        }
    }

    /// A write that dies half-way leaves the ledger that was there, whole.
    ///
    /// `ledger_store::write` moves the head, then deletes and re-inserts the
    /// rows that changed, on the caller's connection. Without a transaction
    /// around it each statement commits alone, so a fault after the head and
    /// the deleting leaves a head counting prose whose rows are gone — a store
    /// every read from then on refuses as corrupt, across restarts. The fault here lands
    /// on the first row insert, where the real one did; the ledger the disk
    /// holds afterwards must be the one from before, and the runtime must be
    /// able to take the disk's word and answer again once the fault is gone.
    #[test]
    fn a_write_that_dies_half_way_leaves_the_previous_ledger_whole() {
        let fixture = Fixture::new();
        let actor = start(&fixture, RuntimeBoot::Fresh { now_ms: 10 }, 2);

        let connection = fixture.store.connection().expect("store connection");
        connection
            .execute_batch(
                "CREATE TRIGGER fail_row_insert
                    AFTER INSERT ON ledger_runs
                    BEGIN SELECT RAISE(ABORT, 'injected row failure'); END;",
            )
            .expect("row fault");
        assert_eq!(
            actor
                .plan(a_command(
                    &["run-create", "--name", "lost", "--retry-request", "r-lost"],
                    20,
                ))
                .expect_err("a write the rows refused"),
            RuntimeError::NotDurable
        );
        connection
            .execute_batch("DROP TRIGGER fail_row_insert;")
            .expect("remove row fault");

        let held = ledger_store::read(&connection, "main-ledger", PROJECTION_SCHEMA)
            .expect("the store still reads as one ledger")
            .expect("and the ledger is there");
        assert_eq!(held.revision, 1, "the head moved without its rows");
        assert!(held.projection.runs.is_empty(), "the lost run half-landed");
        drop(connection);

        assert_eq!(
            actor
                .view()
                .expect("a recovering runtime takes the disk's word")
                .revision(),
            1
        );
    }

    /// A ledger that moved under the actor is noticed before anything else
    /// happens, and the actor closes rather than writing over it.
    ///
    /// The lease says who OWNS the ledger; this says whether the ledger is
    /// still where the owner left it. They answer different questions: a
    /// second writer that somehow held no lease would leave the lease intact
    /// and the rows changed, and the next verb from this actor would be built
    /// on a ledger that no longer exists.
    #[test]
    fn a_ledger_moved_by_something_else_is_noticed_and_the_actor_closes() {
        let fixture = Fixture::new();
        let actor = start(&fixture, RuntimeBoot::Fresh { now_ms: 10 }, 2);
        assert_eq!(
            actor.view().expect("the image it booted with").revision(),
            1
        );

        {
            let connection = fixture.store.connection().expect("store connection");
            ledger_store::write(
                &connection,
                "main-ledger",
                1,
                2,
                &Ledger::new().export(),
                20,
            )
            .expect("somebody else writes the same ledger");
        }

        assert_eq!(
            actor.view().expect_err("a ledger that moved underneath"),
            RuntimeError::AuthorityChanged
        );
    }

    /// A store that refuses the write keeps its refusal: nothing lands, the
    /// decision never leaves, and the runtime answers nothing until the disk
    /// speaks again — then it carries on.
    ///
    /// Four promises in one fault, because they are one promise seen from four
    /// sides. The verb happened in memory and nowhere else; a decision handed
    /// back would have told the window to carry out an effect for a write the
    /// disk refused; a READ answered from that memory would show somebody the
    /// same phantom; and a passing fault must not cost the pane table, the
    /// launcher, and the thread that owns them.
    #[test]
    fn a_write_the_store_refuses_lands_nothing_answers_nothing_and_then_recovers() {
        let fixture = Fixture::new();
        let actor = start(&fixture, RuntimeBoot::Fresh { now_ms: 10 }, 2);
        let before = actor.view().expect("image before the fault").revision();

        let connection = fixture.store.connection().expect("fault connection");
        connection
            .execute_batch(
                "CREATE TRIGGER fail_runtime_advance
                    AFTER UPDATE OF revision ON orchestration_ledger_heads
                    BEGIN SELECT RAISE(ABORT, 'injected runtime failure'); END;",
            )
            .expect("runtime fault");

        // ① The verb does not land, and what comes back is a refusal — never
        //    a decision the window could act on.
        let refused = actor
            .plan(a_command(
                &[
                    "run-create",
                    "--name",
                    "must-not-land",
                    "--retry-request",
                    "r-lost",
                ],
                20,
            ))
            .expect_err("a write the disk refuses");
        assert_eq!(refused, RuntimeError::NotDurable);

        /* ② The next request is answered from the DISK, not from the memory
         *    that ran ahead of it. The store can still be read here, so the
         *    runtime takes its word at once and the phantom run is simply not
         *    there — which is the whole point of refusing to answer from a
         *    ledger it could not write. */
        let image = actor.view().expect("a read after taking the disk's word");
        assert_eq!(image.revision(), before, "recovery invented a revision");
        assert!(
            image.projection().runs.is_empty(),
            "the run that never landed came back anyway"
        );

        /* ③ Take the fault away and it carries on — same thread, same pane
         *    table, same launcher. A passing fault costing a restart is the
         *    thing this refusal exists to avoid. */
        connection
            .execute_batch("DROP TRIGGER fail_runtime_advance;")
            .expect("remove runtime fault");
        let (decided, revision) = actor
            .plan(a_command(
                &[
                    "run-create",
                    "--name",
                    "after-the-fault",
                    "--retry-request",
                    "r-after",
                ],
                30,
            ))
            .expect("a verb after recovery");
        assert_eq!(decided.reply.exit_code, 0, "{}", decided.reply.stderr);
        assert_eq!(revision, before + 1);

        let connection = fixture.store.connection().expect("store connection");
        assert_eq!(
            ledger_store::head_revision(&connection, "main-ledger").expect("head"),
            Some(before + 1)
        );
        drop(connection);
        actor
            .shutdown()
            .expect("the actor is still alive to be shut down");
    }

    #[test]
    fn actor_panic_and_closed_channel_are_terminal_fail_closed_states() {
        let fixture = Fixture::new();
        let actor = start(&fixture, RuntimeBoot::Fresh { now_ms: 10 }, 2);
        actor
            .sender
            .as_ref()
            .expect("panic sender")
            .try_send(ActorCommand::Panic)
            .expect("panic command");
        assert_eq!(actor.view(), Err(RuntimeError::Panicked));
        assert_eq!(actor.shutdown(), Err(RuntimeError::Panicked));

        let closed = start(&fixture, RuntimeBoot::Reopen, 2);
        closed
            .sender
            .as_ref()
            .expect("close sender")
            .try_send(ActorCommand::Close)
            .expect("close command");
        assert_eq!(closed.view(), Err(RuntimeError::Closed));
        assert_eq!(closed.shutdown(), Err(RuntimeError::Closed));
    }

    #[test]
    fn runtime_debug_never_discloses_snapshot_bytes_digests_or_store_paths() {
        let fixture = Fixture::new();
        let secret = "/private/project raw-session --token";
        let legacy = digest(0xdd);
        let initial = snapshot(0, secret);
        let boot = RuntimeBoot::Fresh { now_ms: 10 };
        let boot_rendered = format!("{boot:?}");
        let request = RuntimeRequest::Plan(
            PlanCommand::checked(
                vec!["send".to_string(), "--body".to_string(), secret.to_string()],
                secret.to_string(),
                "%1",
                secret.to_string(),
                Some(secret.to_string()),
                20,
            )
            .expect("a command carrying what nobody should see"),
        );
        let actor = start(&fixture, boot, 2);
        /* The secret has to actually LAND in rows before anything renders,
         * or every absence below is an empty container counted redacted. A
         * run NAMED the secret puts it in the projection, and the planned
         * reply carries the decision that named it. */
        let (planned, _) = actor
            .plan(
                PlanCommand::checked(
                    vec![
                        "run-create".to_string(),
                        "--name".to_string(),
                        secret.to_string(),
                        "--retry-request".to_string(),
                        "r-privacy".to_string(),
                    ],
                    "team-1",
                    "%1",
                    capability_of("%1"),
                    Some(secret.to_string()),
                    20,
                )
                .expect("a verb carrying what nobody should see"),
            )
            .expect("the secret lands in rows");
        assert_eq!(planned.reply.exit_code, 0, "{}", planned.reply.stderr);
        /* And in MORE than one table: a redaction that hand-picks counts is
         * broken per field, so every field this fixture can reach carries
         * the secret — a run named it, a message says it, a task specs it. */
        for argv in [
            vec![
                "send".to_string(),
                "--type".to_string(),
                "status".to_string(),
                "--body".to_string(),
                secret.to_string(),
                "--retry-request".to_string(),
                "r-privacy-2".to_string(),
            ],
            vec![
                "task-create".to_string(),
                "--spec".to_string(),
                secret.to_string(),
                "--retry-request".to_string(),
                "r-privacy-3".to_string(),
            ],
        ] {
            let (spoke, _) = actor
                .plan(
                    PlanCommand::checked(
                        argv,
                        "team-1",
                        "%1",
                        capability_of("%1"),
                        Some(secret.to_string()),
                        21,
                    )
                    .expect("a verb carrying what nobody should see"),
                )
                .expect("the secret lands in another table");
            assert_eq!(spoke.reply.exit_code, 0, "{}", spoke.reply.stderr);
        }
        let image = actor.view().expect("runtime image");
        assert!(
            image
                .projection()
                .runs
                .iter()
                .any(|run| run.name.as_str() == secret),
            "the fixture has to actually carry the secret in a row"
        );
        assert!(
            !image.projection().messages.is_empty() && !image.projection().tasks.is_empty(),
            "the fixture has to carry the secret in messages and tasks too"
        );
        /* And the ROWS' own Debug — the string a `dbg!(projection)` prints.
         *
         * Without this the leaf redaction has no witness at all: every
         * surface above renders counts and shapes, so a `Text` that stopped
         * hiding would never be reached by anything this test looks at, and
         * a row field that was never a `Text` would not be reached either.
         * Both were true at once here — `BoundRow::caller` was a bare
         * `String` holding the caller's own name, in the same projection
         * where `ServedRow::caller` hid it. Two guards covering for each
         * other look exactly like one guard working. */
        let rows = format!("{:?}", image.projection());
        assert!(
            !rows.contains(secret),
            "a row's own Debug disclosed the caller"
        );
        let reply = RuntimeReply::View(image.clone());
        let cutover_boot = RuntimeBoot::Cutover {
            legacy: Some(Box::new((snapshot(0, secret), legacy.clone()))),
            now_ms: 10,
        };
        /* The new doors' own Debug, each fed the secret everywhere a caller
         * could put one. The receipt key is a REAL one — its fields cannot
         * be built by hand, so it is taken from a decision whose caller and
         * retry name carry the secret. */
        let (waiting_decided, _) = actor
            .plan(
                PlanCommand::checked(
                    vec![
                        "check".to_string(),
                        "--wait".to_string(),
                        "--retry-request".to_string(),
                        secret.to_string(),
                    ],
                    "team-1",
                    "%1",
                    capability_of("%1"),
                    Some(secret.to_string()),
                    22,
                )
                .expect("a wait whose key carries the secret"),
            )
            .expect("the wait decision");
        let secret_key = waiting_decided
            .receipt
            .clone()
            .expect("a named retry has a key");
        let look_again_request = RuntimeRequest::LookAgain {
            waiting: Box::new(Waiting {
                run: secret.to_string(),
                address: secret.to_string(),
                kinds: Vec::new(),
                peek: false,
                deadline_ms: None,
                acked: false,
                format: false,
                thread: Some(secret.to_string()),
                seat: "team-secret/%1".to_string(),
            }),
            receipt: Some(Box::new(secret_key.clone())),
            now_ms: 22,
        };
        let serve_request = RuntimeRequest::ServeReceipt {
            decided: Box::new(*waiting_decided),
            now_ms: 22,
        };
        let release_request = RuntimeRequest::ReleaseSettled {
            worker: secret.to_string(),
            screen: Some(secret.to_string()),
            now_ms: 22,
        };
        let remember_request = RuntimeRequest::RememberServed {
            key: Box::new(secret_key),
            stdout: secret.to_string(),
            now_ms: 22,
        };
        let dissolved_request = RuntimeRequest::TeamDissolved {
            team: secret.to_string(),
            now_ms: 22,
        };
        let missing_request = RuntimeRequest::PanesMissing {
            missing: vec![(secret.to_string(), 20)],
            now_ms: 22,
        };
        let seen_request = RuntimeRequest::PanesSeen {
            workers: vec![secret.to_string()],
            now_ms: 22,
        };
        let never_opened = RuntimeRequest::SeatNeverOpened {
            worker: secret.to_string(),
            prepared: None,
            now_ms: 20,
        };
        let never_ready = RuntimeRequest::SeatNeverReady {
            worker: secret.to_string(),
            operation_id: secret.to_string(),
            tombstone_digest: secret.to_string(),
            now_ms: 20,
        };
        let gone = RuntimeRequest::TerminalGone {
            term: 7,
            screen: Some(secret.to_string()),
            now_ms: 20,
        };
        let settled = RuntimeReply::Settled {
            moved: true,
            revision: 1,
        };
        let rendered = format!(
            "{boot_rendered} {cutover_boot:?} {actor:?} {image:?} {reply:?} {request:?} \
             {planned:?} {never_opened:?} {never_ready:?} {gone:?} {settled:?} {look_again_request:?} \
             {serve_request:?} {release_request:?} {remember_request:?} \
             {dissolved_request:?} {missing_request:?} {seen_request:?} {:?}",
            initial.next_id
        );
        assert!(!rendered.contains(secret));
        assert!(!rendered.contains(&legacy));
        assert!(!rendered.contains(&fixture._root.path().to_string_lossy().into_owned()));
        actor.shutdown().expect("join redaction actor");
    }

    /* ---- cutover v2: the one table, the host's facts, and the effect
     * round trip ------------------------------------------------------- */

    /// A launcher that answers, so a `worker-start` can actually decide.
    struct AnsweringLauncher;

    impl Launcher for AnsweringLauncher {
        fn command_for(
            &self,
            agent: &str,
            prompt: &str,
            _tuning: &[String],
        ) -> Result<String, String> {
            Ok(format!("{agent} --prompt {prompt}"))
        }
    }

    /// The table with a second seat: pane `%2` at term 7, split from the
    /// leader — through the same door the shell records a real split.
    fn a_seated_table() -> Box<TableFixture> {
        let mut team = a_team();
        team.record_split(
            "%2",
            7,
            "%1",
            zerocode_core::agent_teams::Direction::Horizontal,
        );
        TableFixture::holding(team)
    }

    /// A legacy ledger with a worker seated at ("team-1", "%2"), on a task,
    /// exactly as a person's file would hold one.
    fn a_seated_legacy() -> LedgerProjectionV1 {
        let mut legacy = Ledger::new();
        let run = legacy.create_run("nightly", 5);
        let task = legacy
            .create_task(
                &run,
                "carry the wall".to_string(),
                "wall".to_string(),
                Vec::new(),
                None,
                5,
            )
            .expect("a task for the seat");
        legacy
            .start_worker(&run, "codex", ("team-1", "%2"), Some(&task), 6)
            .expect("a seated worker");
        legacy.export()
    }

    fn cutover(legacy: Option<LedgerProjectionV1>, now_ms: i64) -> RuntimeBoot {
        RuntimeBoot::Cutover {
            legacy: legacy.map(|initial| Box::new((initial, digest(0xaa)))),
            now_ms,
        }
    }

    fn start_with(
        fixture: &Fixture,
        boot: RuntimeBoot,
        panes: Box<TableFixture>,
        launcher: Box<dyn Launcher + Send>,
    ) -> RuntimeActor {
        RuntimeActor::start(&fixture.store, "main-ledger", boot, 4, panes, launcher)
            .expect("runtime actor")
    }

    /// The three ways a cutover boot comes up: import the file once, reopen
    /// from the store thereafter — the file no longer argued with — and
    /// fresh when there is neither. Import and bare fresh leave the SAME
    /// shape: a revision-zero image whose first verb is one.
    #[test]
    fn a_cutover_boot_imports_once_then_the_store_wins() {
        let fixture = Fixture::new();
        let legacy = a_seated_legacy();
        let actor = start_with(
            &fixture,
            cutover(Some(legacy.clone()), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let imported = actor.view().expect("the imported image");
        assert_eq!(imported.revision(), 0, "an import is revision zero");
        assert!(
            *imported.projection() == legacy,
            "the imported rows are the file's rows"
        );
        let (decided, revision) = actor
            .plan(a_command(
                &["run-create", "--name", "second", "--retry-request", "r-2"],
                20,
            ))
            .expect("a verb on the imported ledger");
        assert_eq!(decided.reply.exit_code, 0, "{}", decided.reply.stderr);
        assert_eq!(revision, 1);
        actor.shutdown().expect("join cutover actor");

        /* The same boot again, carrying a STALE copy of the file. The store
         * holds revision one now; a boot that read the file again would
         * hand the person a ledger with their second run missing. */
        let again = start_with(
            &fixture,
            cutover(Some(legacy), 30),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let reopened = again.view().expect("the reopened image");
        assert_eq!(reopened.revision(), 1, "the store's revision won");
        assert_eq!(
            reopened.projection().runs.len(),
            2,
            "the run planned after the import survived the stale file"
        );
        again.shutdown().expect("join reopened actor");

        // And with neither store nor file: the journal's own fresh door,
        // leaving the same revision-zero shape an import leaves.
        let bare = Fixture::new();
        let fresh = start_with(
            &bare,
            cutover(None, 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let image = fresh.view().expect("the fresh image");
        assert_eq!(image.revision(), 0, "a bare boot image is revision zero");
        assert!(image.projection().runs.is_empty());
        let (_, revision) = fresh
            .plan(a_command(
                &["run-create", "--name", "first", "--retry-request", "r-f"],
                20,
            ))
            .expect("the first verb");
        assert_eq!(revision, 1, "the first verb is one");
        fresh.shutdown().expect("join fresh actor");
    }

    /// A terminal the host closed settles its seat durably, exactly once —
    /// addressed by TERM, resolved under the table's own lock.
    #[test]
    fn a_terminal_gone_settles_the_seat_durably_and_only_once() {
        let fixture = Fixture::new();
        let actor = start_with(
            &fixture,
            cutover(Some(a_seated_legacy()), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        assert_eq!(
            actor.terminal_gone(7, 20).expect("the settlement"),
            (true, 1),
            "the seat had an attempt to settle"
        );
        assert_eq!(
            actor.terminal_gone(7, 21).expect("the second settlement"),
            (false, 1),
            "a seat settles once, and a no-op does not move the revision"
        );
        assert_eq!(
            actor.terminal_gone(99, 22).expect("an unknown terminal"),
            (false, 1),
            "a terminal no table knows settles nothing"
        );
        actor.shutdown().expect("join settling actor");

        // The settlement survives the window: a reopen still has nothing to
        // settle, at the same revision.
        let again = start_with(
            &fixture,
            RuntimeBoot::Reopen,
            a_seated_table(),
            Box::new(NoLauncher),
        );
        assert_eq!(
            again
                .terminal_gone(7, 30)
                .expect("a settlement after reopen"),
            (false, 1),
            "the settlement did not survive the window"
        );
        again.shutdown().expect("join reopened actor");
    }

    /// A turn's silence is written once; the same turn again and an
    /// interrupted one write nothing.
    #[test]
    fn a_turn_that_ended_is_written_once_and_an_interrupted_one_is_not() {
        let fixture = Fixture::new();
        let actor = start_with(
            &fixture,
            cutover(Some(a_seated_legacy()), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        assert_eq!(
            actor
                .pane_turn_ended(7, 15, false, 20)
                .expect("the silence"),
            (true, 1),
            "a finished turn writes the worker's silence"
        );
        assert_eq!(
            actor
                .pane_turn_ended(7, 15, false, 21)
                .expect("the silence again"),
            (false, 1),
            "the same turn does not write twice"
        );
        assert_eq!(
            actor
                .pane_turn_ended(7, 16, true, 22)
                .expect("an interrupted turn"),
            (false, 1),
            "an interrupted turn is the person typing, not the worker quiet"
        );
        actor.shutdown().expect("join quiet actor");
    }

    /// t-69010: a turn its CLI said failed is told as failed — in the same
    /// transition, and in place of its silence: the same turn's end heard
    /// again writes nothing.
    #[test]
    fn a_turn_that_failed_is_told_as_failed_and_never_again_as_quiet() {
        let fixture = Fixture::new();
        let actor = start_with(
            &fixture,
            cutover(Some(a_seated_legacy()), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        assert_eq!(
            actor
                .pane_turn_failed(7, 15, "api failed after 3 attempts".to_string(), 20)
                .expect("the failure"),
            (true, 1),
            "a failed turn writes the failure"
        );
        assert_eq!(
            actor
                .pane_turn_ended(7, 15, false, 21)
                .expect("the same turn's end"),
            (false, 1),
            "the failed turn was told again as a silence"
        );
        actor.shutdown().expect("join failed-turn actor");
    }

    /// A seat somebody has a question open to (t-6740): an interrupted
    /// turn writes no silence and still moves the ledger, because the asker
    /// is told; a wait on the person is told once per wait; and the
    /// deadline answer reads the last word back without moving anything.
    #[test]
    fn a_receivers_state_moves_the_ledger_for_its_asker_and_the_deadline_reads_it() {
        let fixture = Fixture::new();
        let mut legacy = Ledger::new();
        let run = legacy.create_run("asking", 5);
        let seated = legacy
            .start_worker(&run, "codex", ("team-1", "%2"), None, 6)
            .expect("a seated worker");
        let run_address = legacy.run(&run).expect("the run").address();
        let question = legacy
            .post(
                &run,
                zerocode_core::orchestration::Draft {
                    from: run_address.clone(),
                    to: zerocode_core::orchestration::worker_address(&seated.worker),
                    kind: zerocode_core::orchestration::MessageKind::Question,
                    body: "which branch?".into(),
                    subject: Default::default(),
                    priority: zerocode_core::orchestration::Priority::Normal,
                    payload: Default::default(),
                    thread: None,
                    task: None,
                    dispatch: None,
                },
                7,
            )
            .expect("the coordinator's question");
        let actor = start_with(
            &fixture,
            cutover(Some(legacy.export()), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        assert_eq!(
            actor
                .pane_turn_ended(7, 15, true, 20)
                .expect("an interrupted turn"),
            (true, 1),
            "the asker was not told the receiver's turn was interrupted"
        );
        assert_eq!(
            actor
                .pane_attention(7, 30, 31)
                .expect("a wait on the person"),
            (true, 2)
        );
        assert_eq!(
            actor
                .pane_attention(7, 30, 32)
                .expect("the same wait again"),
            (false, 2),
            "one wait was told twice"
        );
        let waiting = Waiting {
            run: run.clone(),
            address: run_address,
            kinds: Vec::new(),
            peek: false,
            deadline_ms: None,
            acked: false,
            format: false,
            thread: Some(question),
            seat: "team-1/%1".to_string(),
        };
        let (timed, revision) = actor
            .deadline_look(waiting.clone(), None, 40)
            .expect("a deadline answer");
        assert_eq!(revision, 2, "a deadline read moved the ledger");
        let timed: serde_json::Value =
            serde_json::from_str(&timed.expect("a question's wait has an answer").reply.stdout)
                .expect("JSON");
        assert_eq!(timed["timedOut"], true, "{timed}");
        assert_eq!(timed["receiver"]["reason"], "awaiting_input", "{timed}");
        assert_eq!(timed["receiver"]["factMs"], 30);
        let inbox_wait = Waiting {
            thread: None,
            ..waiting
        };
        let (none, _) = actor
            .deadline_look(inbox_wait, None, 41)
            .expect("an inbox wait's deadline");
        assert!(none.is_none(), "an inbox wait spoke of a receiver");
        actor.shutdown().expect("join receiver actor");
    }

    /// A legacy ledger with a worker seated at ("team-1", "%2") and nothing
    /// else: the receiver a coordinator's question is put to.
    fn a_receiver_at_the_second_seat() -> (LedgerProjectionV1, String, String) {
        let mut legacy = Ledger::new();
        let run = legacy.create_run("asking", 5);
        let seated = legacy
            .start_worker(&run, "codex", ("team-1", "%2"), None, 6)
            .expect("a seated worker");
        (legacy.export(), run, seated.worker)
    }

    /// The deadline is settled in ONE transition (astra R2, t-6740 r2). The
    /// sleeper's last look finds nothing; the worker replies before the
    /// deadline is read; the deadline's look answers the REPLY — never a
    /// timeout over an answer already in the log — and files that answer as
    /// the ask's receipt, so the same named ask replays those bytes. A
    /// question nobody answers times out and replays its timeout the same
    /// way.
    #[test]
    fn the_deadline_look_settles_a_late_reply_and_files_what_it_served() {
        let fixture = Fixture::new();
        let (legacy, run, worker) = a_receiver_at_the_second_seat();
        let actor = start_with(
            &fixture,
            cutover(Some(legacy), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let to = zerocode_core::orchestration::worker_address(&worker);
        let ask = |name: &str, body: &str, at: i64| {
            let (asked, _) = actor
                .plan(a_command(
                    &[
                        "ask",
                        "--run",
                        &run,
                        "--to",
                        &to,
                        "--body",
                        body,
                        "--timeout-ms",
                        "1000",
                        "--retry-request",
                        name,
                    ],
                    at,
                ))
                .expect("the ask");
            assert_eq!(asked.reply.exit_code, 0, "{}", asked.reply.stderr);
            asked
        };

        let asked = ask("r-late", "which-branch", 11);
        let waiting = asked.waiting.clone().expect("an unanswered ask waits");
        let receipt = asked.receipt.clone().expect("a named ask has a key");
        let question = waiting.thread.clone().expect("a question's wait");
        let (found, _) = actor
            .look_again(waiting.clone(), Some(receipt.clone()), 12)
            .expect("the last look");
        assert!(found.is_none(), "the last look found an answer nobody gave");
        let (replied, _) = actor
            .plan(
                PlanCommand::checked(
                    [
                        "reply",
                        "--run",
                        run.as_str(),
                        "--to-message",
                        question.as_str(),
                        "--body",
                        "main",
                        "--retry-request",
                        "r-answer",
                    ]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                    "team-1",
                    "%2",
                    capability_of("%2"),
                    Some(format!("actor-v1:{}", "b".repeat(64))),
                    13,
                )
                .expect("a reply inside the door's bounds"),
            )
            .expect("the reply lands");
        assert_eq!(replied.reply.exit_code, 0, "{}", replied.reply.stderr);

        let (settled, _) = actor
            .deadline_look(waiting, Some(receipt), 14)
            .expect("the deadline's look");
        let settled = settled.expect("a question's deadline answers");
        let said: serde_json::Value = serde_json::from_str(&settled.reply.stdout).expect("JSON");
        assert_eq!(
            said["answered"], true,
            "a reply in the log went home as {said}"
        );
        assert_eq!(said["answer"]["body"], "main", "{said}");
        let replayed = ask("r-late", "which-branch", 15);
        assert!(replayed.waiting.is_none(), "a replay slept again");
        assert_eq!(
            replayed.reply.stdout, settled.reply.stdout,
            "the named ask replayed another answer than the one it went home with"
        );

        let asked = ask("r-plain", "which-tag", 16);
        let (timed, _) = actor
            .deadline_look(
                asked.waiting.clone().expect("an unanswered ask waits"),
                asked.receipt.clone(),
                17,
            )
            .expect("the deadline's look");
        let timed = timed.expect("a question's deadline answers");
        let said: serde_json::Value = serde_json::from_str(&timed.reply.stdout).expect("JSON");
        assert_eq!(said["timedOut"], true, "{said}");
        assert_eq!(said["answered"], false, "{said}");
        let replayed = ask("r-plain", "which-tag", 18);
        assert_eq!(
            replayed.reply.stdout, timed.reply.stdout,
            "the named ask replayed another answer than its timeout"
        );
        actor.shutdown().expect("join deadline actor");
    }

    /// A named `ask` retried while its first wait is still out joins that
    /// wait's question (t-8938). The receipt of an ask is filed only when a
    /// wait settles, so on 2026-09-25 a reviewer's retry eleven seconds into
    /// its first wait found no receipt and posted the same question again;
    /// the coordinator answered the first copy, the second was never
    /// answered, and the retry's wait timed out on a thread nobody wrote in.
    /// Now the retry waits on the one question, one answer settles both
    /// waits, and the name replays what the first went home with. Asking
    /// something else under the name while it waits is refused.
    #[test]
    fn a_named_ask_retried_while_its_wait_is_out_joins_its_question() {
        let fixture = Fixture::new();
        let (legacy, run, worker) = a_receiver_at_the_second_seat();
        let actor = start_with(
            &fixture,
            cutover(Some(legacy), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let to = zerocode_core::orchestration::worker_address(&worker);
        let ask = |body: &str, at: i64| {
            let (asked, _) = actor
                .plan(a_command(
                    &[
                        "ask",
                        "--run",
                        &run,
                        "--to",
                        &to,
                        "--body",
                        body,
                        "--timeout-ms",
                        "60000",
                        "--retry-request",
                        "r-same",
                    ],
                    at,
                ))
                .expect("the ask reaches the plan");
            asked
        };
        let questions = || {
            actor
                .view()
                .expect("an image")
                .projection()
                .messages
                .iter()
                .filter(|row| {
                    row.kind == zerocode_core::orchestration::MessageKind::Question
                        && row.thread.is_none()
                })
                .count()
        };

        let first = ask("which-branch", 11);
        assert_eq!(first.reply.exit_code, 0, "{}", first.reply.stderr);
        let first_wait = first.waiting.clone().expect("an unanswered ask waits");
        let question = first_wait.thread.clone().expect("a question's wait");

        let again = ask("which-branch", 12);
        assert_eq!(again.reply.exit_code, 0, "{}", again.reply.stderr);
        let again_wait = again.waiting.clone().expect("the retry waits as well");
        assert_eq!(
            again_wait.thread.as_deref(),
            Some(question.as_str()),
            "the retry posted a second question instead of joining the first"
        );
        assert_eq!(questions(), 1, "one named ask left two questions");

        let other = ask("which-tag", 13);
        assert_ne!(
            other.reply.exit_code, 0,
            "another question passed under a name still waiting"
        );
        assert!(
            other
                .reply
                .stderr
                .contains("a retry has to repeat the request it retries"),
            "{}",
            other.reply.stderr
        );
        assert_eq!(questions(), 1, "a refused retry posted a question");

        let (replied, _) = actor
            .plan(
                PlanCommand::checked(
                    [
                        "reply",
                        "--run",
                        run.as_str(),
                        "--to-message",
                        question.as_str(),
                        "--body",
                        "main",
                        "--retry-request",
                        "r-answer",
                    ]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                    "team-1",
                    "%2",
                    capability_of("%2"),
                    Some(format!("actor-v1:{}", "b".repeat(64))),
                    14,
                )
                .expect("a reply inside the door's bounds"),
            )
            .expect("the reply lands");
        assert_eq!(replied.reply.exit_code, 0, "{}", replied.reply.stderr);

        let (settled, _) = actor
            .look_again(first_wait, first.receipt.clone(), 15)
            .expect("the first wait's look");
        let settled = settled.expect("the answer is in the thread");
        let (joined, _) = actor
            .look_again(again_wait, again.receipt.clone(), 16)
            .expect("the joined wait's look");
        let joined = joined.expect("the joined wait sees the same answer");
        for woken in [&settled, &joined] {
            let said: serde_json::Value = serde_json::from_str(&woken.reply.stdout).expect("JSON");
            assert_eq!(said["answered"], true, "{said}");
            assert_eq!(said["answer"]["body"], "main", "{said}");
        }

        let replayed = ask("which-branch", 17);
        assert!(replayed.waiting.is_none(), "a settled name slept again");
        assert_eq!(
            replayed.reply.stdout, settled.reply.stdout,
            "the name replayed another answer than the one its wait went home with"
        );
        actor.shutdown().expect("join asking actor");
    }

    /// A turn end is told at the moment the turn ENDED (astra R3, t-6740
    /// r2), from the window's clock to the asker's inbox and the deadline
    /// answer: a turn that began at 100 and ended at 1_000 goes home as
    /// ended at 1_000, seen at 1_000 — and reported again at 1_500, the same
    /// rest, it is not told twice and its time does not move.
    #[test]
    fn a_turn_end_goes_home_at_the_moment_the_turn_ended() {
        use zerocode_core::hook::{HookState, state_clock};
        let fixture = Fixture::new();
        let (legacy, run, worker) = a_receiver_at_the_second_seat();
        let actor = start_with(
            &fixture,
            cutover(Some(legacy), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let to = zerocode_core::orchestration::worker_address(&worker);
        let (asked, _) = actor
            .plan(a_command(
                &[
                    "ask",
                    "--run",
                    &run,
                    "--to",
                    &to,
                    "--body",
                    "which-branch",
                    "--retry-request",
                    "r-turn",
                ],
                11,
            ))
            .expect("the ask");
        assert_eq!(asked.reply.exit_code, 0, "{}", asked.reply.stderr);
        let waiting = asked.waiting.clone().expect("an unanswered ask waits");

        // The window's clock for the pane: working from 100, at rest from
        // 1_000, the rest reported again at 1_500.
        let began = state_clock(None, HookState::Working, 100);
        let ended = state_clock(Some((HookState::Working, began)), HookState::Done, 1_000);
        let again = state_clock(Some((HookState::Done, ended)), HookState::Done, 1_500);
        assert_eq!(
            (began, ended, again),
            (100, 1_000, 1_000),
            "the rest's clock moved"
        );
        let (moved, revision) = actor
            .pane_turn_ended(7, ended, false, 1_000)
            .expect("the turn end");
        assert!(moved, "the asker was not told the receiver's turn ended");
        assert_eq!(
            actor
                .pane_turn_ended(7, again, false, 1_500)
                .expect("the same rest again"),
            (false, revision),
            "one turn end was told twice"
        );

        let image = actor.view().expect("the image");
        let told: Vec<serde_json::Value> = image
            .projection()
            .messages
            .iter()
            .filter(|row| row.from == zerocode_core::orchestration::LEDGER_ITSELF)
            .filter(|row| row.thread == waiting.thread)
            .map(|row| serde_json::from_str(row.body.as_str()).expect("a notice is JSON"))
            .collect();
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["reason"], "turn_ended");
        assert_eq!(
            told[0]["factMs"], 1_000,
            "the turn's end went home as {}",
            told[0]
        );
        assert_eq!(told[0]["observedAtMs"], 1_000);

        let (timed, _) = actor
            .deadline_look(waiting, None, 2_000)
            .expect("the deadline's look");
        let timed: serde_json::Value =
            serde_json::from_str(&timed.expect("a question's deadline answers").reply.stdout)
                .expect("JSON");
        assert_eq!(timed["receiver"]["reason"], "turn_ended", "{timed}");
        assert_eq!(timed["receiver"]["factMs"], 1_000, "{timed}");
        assert_eq!(timed["receiver"]["observedAtMs"], 1_000, "{timed}");
        actor.shutdown().expect("join turn-end actor");
    }

    /// A verb from the worker's own pane (`%2`), as its shim sends one.
    fn a_worker_command(argv: &[&str], now_ms: i64) -> PlanCommand {
        PlanCommand::checked(
            argv.iter().map(|word| (*word).to_string()).collect(),
            "team-1",
            "%2",
            capability_of("%2"),
            Some(format!("actor-v1:{}", "b".repeat(64))),
            now_ms,
        )
        .expect("a worker's command inside the door's bounds")
    }

    /// The ledger's turn-end lines in one question's thread, as
    /// `(factMs, the attempt the line names)`.
    fn turn_end_lines(actor: &RuntimeActor, question: &str) -> Vec<(i64, String)> {
        actor
            .view()
            .expect("the image")
            .projection()
            .messages
            .iter()
            .filter(|row| row.from == zerocode_core::orchestration::LEDGER_ITSELF)
            .filter(|row| row.thread.as_deref() == Some(question))
            .map(|row| {
                serde_json::from_str::<serde_json::Value>(row.body.as_str())
                    .expect("a notice is JSON")
            })
            .filter(|body| body["reason"] == "turn_ended")
            .map(|body| {
                (
                    body["factMs"].as_i64().expect("a fact time"),
                    body["receiverSeat"]["dispatchId"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                )
            })
            .collect()
    }

    /// What the ledger holds about one worker's silence and hearing:
    /// the `went_quiet` rows naming `attempt`, its quiet watermark, and its
    /// readiness window and channel mark.
    fn quiet_and_heard(
        actor: &RuntimeActor,
        worker: &str,
        attempt: &str,
    ) -> (usize, Option<i64>, Option<i64>, Option<i64>) {
        let image = actor.view().expect("the image");
        let rows = image.projection();
        let quiet = rows
            .messages
            .iter()
            .filter(|row| row.kind == zerocode_core::orchestration::MessageKind::WentQuiet)
            .filter(|row| row.dispatch.as_deref() == Some(attempt))
            .count();
        let held = rows
            .workers
            .iter()
            .find(|row| row.id == worker)
            .expect("the worker's row");
        (
            quiet,
            held.quiet_at,
            held.ready_by_ms,
            held.hook_unreachable_since_ms,
        )
    }

    /// One turn end is one attempt's, on the actor's own road (astra R3,
    /// t-6740 r3 — the coordinator's case, verbatim). A worker carries D1;
    /// Q1 is asked of it; a turn ends inside D1 and its report is late: D1
    /// ends, the same pane takes D2, Q2 is asked — and only then does the
    /// turn end arrive. It is D1's alone: no `went_quiet` names D2 and D2's
    /// quiet watermark does not move; Q1 hears it labelled D1; Q2, asked
    /// after D1 was over, does not hear it. D2's own turn end is D2's: its
    /// silence, and both askers' news, labelled D2.
    #[test]
    fn a_late_turn_end_is_one_attempts_news_on_the_actor_road() {
        let fixture = Fixture::new();
        let mut legacy = Ledger::new();
        let run = legacy.create_run("attempts", 5);
        let first = legacy
            .create_task(
                &run,
                "first".to_string(),
                "first".to_string(),
                Vec::new(),
                None,
                5,
            )
            .expect("the first task");
        let second = legacy
            .create_task(
                &run,
                "second".to_string(),
                "second".to_string(),
                Vec::new(),
                None,
                5,
            )
            .expect("the second task");
        let seated = legacy
            .start_worker(&run, "codex", ("team-1", "%2"), Some(&first), 6)
            .expect("a seated worker");
        let worker = seated.worker;
        let d1 = seated.dispatch.expect("the first attempt");
        let actor = start_with(
            &fixture,
            cutover(Some(legacy.export()), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let to = zerocode_core::orchestration::worker_address(&worker);
        let ask = |name: &str, now_ms: i64| {
            let (asked, _) = actor
                .plan(a_command(
                    &[
                        "ask",
                        "--run",
                        &run,
                        "--to",
                        &to,
                        "--body",
                        "which-branch",
                        "--retry-request",
                        name,
                    ],
                    now_ms,
                ))
                .expect("the ask");
            assert_eq!(asked.reply.exit_code, 0, "{}", asked.reply.stderr);
            asked
                .waiting
                .and_then(|waiting| waiting.thread)
                .expect("an unanswered ask waits on its question")
        };
        let q1 = ask("r-q1", 11);

        // The turn ends inside D1 at 12; its report will be late.
        let ended = 12;
        let (done, _) = actor
            .plan(a_worker_command(
                &[
                    "send",
                    "--run",
                    &run,
                    "--type",
                    "worker_done",
                    "--body",
                    r#"{"ok":true}"#,
                    "--retry-request",
                    "r-done",
                ],
                13,
            ))
            .expect("the report");
        assert_eq!(done.reply.exit_code, 0, "{}", done.reply.stderr);
        let (dispatched, _) = actor
            .plan(a_command(
                &[
                    "dispatch",
                    "--run",
                    &run,
                    "--task",
                    &second,
                    "--to",
                    "%2",
                    "--retry-request",
                    "r-dispatch",
                ],
                14,
            ))
            .expect("the dispatch");
        assert_eq!(dispatched.reply.exit_code, 0, "{}", dispatched.reply.stderr);
        let d2: serde_json::Value =
            serde_json::from_str(&dispatched.reply.stdout).expect("the dispatch answers JSON");
        let d2 = d2["dispatchId"].as_str().expect("D2").to_string();
        assert_ne!(d1, d2);
        let q2 = ask("r-q2", 15);
        let before = quiet_and_heard(&actor, &worker, &d2);

        actor
            .pane_turn_ended(7, ended, false, 16)
            .expect("the late turn end");
        let mut missed = Vec::new();
        let after = quiet_and_heard(&actor, &worker, &d2);
        if (after.0, after.1) != (before.0, before.1) {
            missed.push(format!(
                "D1's late turn end moved D2's silence: {before:?} → {after:?}"
            ));
        }
        if turn_end_lines(&actor, &q1) != vec![(ended, d1.clone())] {
            missed.push(format!(
                "Q1 heard {:?}, not D1's turn end labelled D1",
                turn_end_lines(&actor, &q1)
            ));
        }
        if !turn_end_lines(&actor, &q2).is_empty() {
            missed.push(format!(
                "Q2, asked after D1 was over, heard {:?}",
                turn_end_lines(&actor, &q2)
            ));
        }
        assert!(missed.is_empty(), "{missed:#?}");

        // D2's own turn end is D2's.
        let own = 20;
        let (moved, _) = actor
            .pane_turn_ended(7, own, false, 21)
            .expect("D2's turn end");
        assert!(moved, "D2's own turn end moved nothing");
        let (quiet, quiet_at, _, _) = quiet_and_heard(&actor, &worker, &d2);
        assert_eq!((quiet, quiet_at), (1, Some(own)), "D2's silence");
        assert_eq!(
            turn_end_lines(&actor, &q1),
            vec![(ended, d1), (own, d2.clone())]
        );
        assert_eq!(turn_end_lines(&actor, &q2), vec![(own, d2)]);
        actor.shutdown().expect("join attempts actor");
    }

    /// A legacy ledger whose `%2` (term 7) changed hands: the last occupant,
    /// on the first task, came to rest at 7 and was stopped at 8; the next
    /// was seated at 9 on the second task, and the window has not heard from
    /// it — its readiness window open until [`A_FRESH_WINDOW`] and its
    /// channel marked at 9, as such a row reads. Answers the rows, the run,
    /// the next worker, its attempt, and when the last one rested.
    fn a_pane_seated_again() -> (LedgerProjectionV1, String, String, String, i64) {
        let mut legacy = Ledger::new();
        let run = legacy.create_run("occupants", 5);
        let mut task = |spec: &str| {
            legacy
                .create_task(
                    &run,
                    spec.to_string(),
                    spec.to_string(),
                    Vec::new(),
                    None,
                    5,
                )
                .expect("a task")
        };
        let (first, second) = (task("first"), task("second"));
        let last = legacy
            .start_worker(&run, "codex", ("team-1", "%2"), Some(&first), 6)
            .expect("the last occupant")
            .worker;
        let rested = 7;
        legacy
            .end_attempt(
                &last,
                zerocode_core::orchestration::Ending::Stopped,
                "moved",
                8,
            )
            .expect("the last occupant stopped");
        let next = legacy
            .start_worker(&run, "codex", ("team-1", "%2"), Some(&second), 9)
            .expect("the pane seated again");
        let attempt = next.dispatch.clone().expect("the next attempt");
        let mut rows = legacy.export();
        for row in rows.workers.iter_mut().filter(|row| row.id == next.worker) {
            row.ready_by_ms = Some(A_FRESH_WINDOW);
            row.hook_unreachable_since_ms = Some(9);
        }
        (rows, run, next.worker, attempt, rested)
    }

    /// The readiness deadline [`a_pane_seated_again`] gives its next
    /// occupant.
    const A_FRESH_WINDOW: i64 = 9 + 60_000;

    /// A pane's next occupant is never moved by the last one's late turn
    /// end, on the actor's own road (astra R3): the turn ended before it was
    /// summoned, so its readiness window stays open, its channel mark
    /// stands, no `went_quiet` names its attempt and its asker is told
    /// nothing — the whole report moves nothing. Its own turn end retires
    /// the window, is its silence and is its asker's news.
    #[test]
    fn a_late_turn_end_never_moves_the_panes_next_occupant() {
        let fixture = Fixture::new();
        let (rows, run, next, attempt, rested) = a_pane_seated_again();
        let actor = start_with(
            &fixture,
            cutover(Some(rows), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let to = zerocode_core::orchestration::worker_address(&next);
        let (asked, _) = actor
            .plan(a_command(
                &[
                    "ask",
                    "--run",
                    &run,
                    "--to",
                    &to,
                    "--body",
                    "which-tag",
                    "--retry-request",
                    "r-next",
                ],
                11,
            ))
            .expect("the ask");
        assert_eq!(asked.reply.exit_code, 0, "{}", asked.reply.stderr);
        let question = asked
            .waiting
            .and_then(|waiting| waiting.thread)
            .expect("an unanswered ask waits on its question");
        let before = quiet_and_heard(&actor, &next, &attempt);
        assert_eq!(before, (0, None, Some(A_FRESH_WINDOW), Some(9)));

        let (moved, _) = actor
            .pane_turn_ended(7, rested, false, 12)
            .expect("the last occupant's late turn end");
        let after = quiet_and_heard(&actor, &next, &attempt);
        let told = turn_end_lines(&actor, &question);
        assert_eq!(
            (moved, after, told.len()),
            (false, before, 0),
            "the last occupant's late turn end moved the next one"
        );

        let own = 20;
        let (moved, _) = actor
            .pane_turn_ended(7, own, false, 21)
            .expect("the next occupant's turn end");
        assert!(moved, "the next occupant's own turn end moved nothing");
        assert_eq!(
            quiet_and_heard(&actor, &next, &attempt),
            (1, Some(own), None, None),
            "its own turn end is its silence and its sound"
        );
        assert_eq!(turn_end_lines(&actor, &question), vec![(own, attempt)]);
        actor.shutdown().expect("join occupants actor");
    }

    /// The beat's readiness sweep reads a sound as the seat stood when the
    /// sound's state began (t-6740 r3), the way the turn's own road reads its
    /// end: the last occupant's late sound, drained on the next beat, never
    /// retires the next one's window or clears its channel mark — and the
    /// next one's own sound does.
    #[test]
    fn the_readiness_sweep_hears_a_sound_as_the_seat_stood_when_it_began() {
        let fixture = Fixture::new();
        let (rows, _run, next, attempt, rested) = a_pane_seated_again();
        let actor = start_with(
            &fixture,
            cutover(Some(rows), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let before = quiet_and_heard(&actor, &next, &attempt);
        assert_eq!(before, (0, None, Some(A_FRESH_WINDOW), Some(9)));

        actor
            .readiness_sweep(vec![(7, rested)], Vec::new(), 12)
            .expect("the beat after the late sound");
        assert_eq!(
            quiet_and_heard(&actor, &next, &attempt),
            before,
            "the last occupant's late sound retired the next one's window"
        );

        actor
            .readiness_sweep(vec![(7, 13)], Vec::new(), 14)
            .expect("the beat after its own sound");
        assert_eq!(
            quiet_and_heard(&actor, &next, &attempt),
            (0, None, None, None),
            "the next occupant's own sound did not retire its window"
        );
        assert_eq!(
            actor.readiness_sweep(vec![(7, -1)], Vec::new(), 15),
            Err(RuntimeError::InvalidInput),
            "a sound from before the epoch was taken"
        );
        actor.shutdown().expect("join sweep actor");
    }

    #[test]
    fn readiness_records_a_failed_delivery_and_a_sound_on_the_same_beat_wins() {
        let fixture = Fixture::new();
        let actor = start_with(
            &fixture,
            cutover(Some(a_seated_legacy()), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );

        assert_eq!(
            actor
                .readiness_sweep(Vec::new(), vec![(7, 15)], 20)
                .expect("failed delivery"),
            (false, 1),
            "channel evidence was mistaken for coordinator mail"
        );
        assert_eq!(
            actor.view().expect("marked image").projection().workers[0].hook_unreachable_since_ms,
            Some(15)
        );
        actor
            .readiness_sweep(vec![(7, 21)], vec![(7, 15)], 21)
            .expect("sound after the stale marker");
        assert_eq!(
            actor.view().expect("recovered image").projection().workers[0]
                .hook_unreachable_since_ms,
            None,
            "the marker beat a payload the window actually received"
        );
        actor.shutdown().expect("join hearing actor");
    }

    #[test]
    fn missing_and_seen_pane_facts_are_level_triggered_and_durable() {
        let fixture = Fixture::new();
        let actor = start_with(
            &fixture,
            cutover(Some(a_seated_legacy()), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let worker = actor.view().expect("the worker image").projection().workers[0]
            .id
            .clone();

        assert_eq!(
            actor
                .panes_missing(vec![(worker.clone(), 15)], 20)
                .expect("the missing pane"),
            (true, 1)
        );
        assert_eq!(
            actor
                .panes_missing(vec![(worker.clone(), 16)], 21)
                .expect("the same missing pane"),
            (false, 1),
            "a level-triggered miss wrote twice"
        );
        let marked = actor.view().expect("the marked image");
        assert_eq!(
            marked.projection().workers[0].pane_missing_since_ms,
            Some(15)
        );
        assert_eq!(
            marked
                .projection()
                .messages
                .iter()
                .filter(|message| message.body.as_str().contains("pane_missing"))
                .count(),
            1
        );
        actor.shutdown().expect("join missing-pane actor");

        let actor = start_with(
            &fixture,
            RuntimeBoot::Reopen,
            a_seated_table(),
            Box::new(NoLauncher),
        );
        assert_eq!(
            actor
                .view()
                .expect("the reopened missing image")
                .projection()
                .workers[0]
                .pane_missing_since_ms,
            Some(15),
            "the missing episode did not survive the window"
        );

        assert_eq!(
            actor
                .panes_seen(vec![worker.clone()], 22)
                .expect("the returned pane"),
            (true, 2)
        );
        assert_eq!(
            actor
                .panes_seen(vec![worker], 23)
                .expect("the same returned pane"),
            (false, 2)
        );
        actor.shutdown().expect("join pane actor");

        let again = start_with(
            &fixture,
            RuntimeBoot::Reopen,
            a_seated_table(),
            Box::new(NoLauncher),
        );
        assert_eq!(
            again
                .view()
                .expect("the reopened image")
                .projection()
                .workers[0]
                .pane_missing_since_ms,
            None,
            "the positive probe was not durable"
        );
        again.shutdown().expect("join reopened pane actor");
    }

    /// The rollback fact: a worker whose pane never opened goes back,
    /// durably — a worker nobody seated is a no-op answer — and a worker
    /// whose seat IS open is refused, because erasing it would orphan a
    /// live agent.
    #[test]
    fn a_seat_that_never_opened_takes_its_worker_row_back() {
        let fixture = Fixture::new();
        /* The table holds only the leader pane: the worker's `%2` never
         * opened, which is the exact world this door exists for. */
        let actor = start_with(
            &fixture,
            cutover(Some(a_seated_legacy()), 10),
            TableFixture::holding(a_team()),
            Box::new(NoLauncher),
        );
        let seated = actor.view().expect("before the rollback");
        let worker = seated.projection().workers[0].id.clone();
        assert_eq!(
            actor
                .seat_never_opened(worker.clone(), 20)
                .expect("the rollback"),
            (true, 1),
        );
        assert!(
            actor
                .view()
                .expect("after the rollback")
                .projection()
                .workers
                .is_empty(),
            "the worker row survived a pane that never opened"
        );
        assert_eq!(
            actor
                .seat_never_opened(worker, 21)
                .expect("the second rollback"),
            (false, 1),
            "a worker already gone is an answer, not a revision"
        );
        actor.shutdown().expect("join rollback actor");

        /* And the refusal arm, on a table where the seat DID open: the door
         * checks its own name, so a caller lying about the host cannot
         * erase a live agent's worker row. */
        let open_fixture = Fixture::new();
        let open_actor = start_with(
            &open_fixture,
            cutover(Some(a_seated_legacy()), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let live = open_actor.view().expect("the live seat");
        let live_worker = live.projection().workers[0].id.clone();
        assert_eq!(
            open_actor
                .seat_never_opened(live_worker.clone(), 20)
                .expect_err("a seat that opened must refuse its own erasure"),
            RuntimeError::SeatStillOpen,
        );
        assert_eq!(
            open_actor
                .view()
                .expect("the ledger afterwards")
                .projection()
                .workers[0]
                .id,
            live_worker,
            "the refusal erased the worker anyway"
        );
        open_actor.shutdown().expect("join refusing actor");
    }

    /// The witness the review asked for by name: the actor can see the
    /// worker it just made. The whole round trip in one test — plan mints
    /// the worker and the effect, the caller executes and records the seat
    /// under the ONE table, the journal brackets it, and the next verb
    /// counts the worker as live.
    #[test]
    fn the_actor_can_see_the_worker_it_just_made() {
        let fixture = Fixture::new();
        let shared = TableFixture::holding(a_team());
        let actor = start_with(
            &fixture,
            cutover(None, 10),
            Box::new((*shared).clone()),
            Box::new(AnsweringLauncher),
        );
        actor
            .plan(a_command(
                &["run-create", "--name", "nightly", "--retry-request", "r-1"],
                20,
            ))
            .expect("a run");
        let task = actor
            .plan(a_command(
                &["task-create", "--spec", "carry", "--retry-request", "r-2"],
                21,
            ))
            .expect("a task");
        let task_id = task.0.reply.stdout;
        let task_id = task_id
            .split("\"taskId\":\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("a task id in the reply")
            .to_string();
        let (started, _) = actor
            .plan(a_command(
                &[
                    "worker-start",
                    "--agent",
                    "claude",
                    "--task",
                    &task_id,
                    "--retry-request",
                    "r-3",
                ],
                22,
            ))
            .expect("the worker starts in the ledger");
        assert_eq!(started.reply.exit_code, 0, "{}", started.reply.stderr);
        let zerocode_core::agent_teams::Effect::Split {
            pane,
            from,
            direction,
            ..
        } = started.effect
        else {
            panic!("a worker start carries a split effect");
        };

        /* Before the pane opens, the roster is honestly empty — the exact
         * line the review's demo printed as a lie is the truth here,
         * because nothing has recorded the seat yet. */
        let (roster, _) = actor
            .plan(a_command(&["worker-list"], 23))
            .expect("a roster before the seat");
        assert!(
            roster.reply.stdout.contains("\"workers\":[]"),
            "before the seat lands the roster is honestly empty: out={} err={} exit={}",
            roster.reply.stdout,
            roster.reply.stderr,
            roster.reply.exit_code
        );

        /* The caller's half, exactly as CUT-2's run() will do it: the
         * journal brackets the effect, the host opens the pane, the seat is
         * recorded into the ONE table — the same object the actor borrows —
         * and the outcome is settled. */
        let request = EffectRequest::new(
            "main-ledger",
            digest(0x31),
            digest(0x41),
            digest(0xb1),
            digest(0xe1),
            HostEffectKind::Split,
        )
        .expect("an effect request");
        let (begun, _) = actor.prepare_effect(request, 24).expect("the reservation");
        let BeginEffect::Execute(permit) = begun else {
            panic!("a fresh effect executes, got {begun:?}");
        };
        shared.with_team("team-1", &mut |team| {
            team.expect("the one team")
                .record_split(&pane, 7, &from, direction);
        });
        actor
            .settle_effect(
                permit,
                EffectSettlement::Applied {
                    result_digest: digest(0x91),
                    settled_at_ms: 25,
                },
            )
            .expect("the settlement");

        let worker_id = started
            .reply
            .stdout
            .split("\"workerId\":\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("a worker id in the start reply")
            .to_string();
        let (after, _) = actor
            .plan(a_command(&["worker-list"], 26))
            .expect("a roster after the seat");
        /* Asserted in the POSITIVE: the roster answers, and it contains the
         * worker by name. The negative form (`!contains("workers\":[]")`)
         * was green for a roster that REFUSED outright — an empty stdout
         * contains nothing, including the emptiness marker. */
        assert_eq!(after.reply.exit_code, 0, "{}", after.reply.stderr);
        assert!(
            after.reply.stdout.contains(&worker_id),
            "the actor cannot see the worker it just made: {}",
            after.reply.stdout
        );
        actor.shutdown().expect("join witness actor");
    }

    /// A host fact the disk refuses poisons the runtime exactly like a verb:
    /// nothing lands, nothing answers, and the disk's word recovers it.
    #[test]
    fn a_host_fact_the_disk_refuses_lands_nothing_and_recovers() {
        let fixture = Fixture::new();
        let actor = start_with(
            &fixture,
            cutover(Some(a_seated_legacy()), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let connection = fixture.store.connection().expect("fault connection");
        connection
            .execute_batch(
                "CREATE TRIGGER fail_seat_settlement
                    AFTER UPDATE OF revision ON orchestration_ledger_heads
                    BEGIN SELECT RAISE(ABORT, 'injected settlement failure'); END;",
            )
            .expect("settlement fault");
        assert_eq!(
            actor
                .terminal_gone(7, 20)
                .expect_err("a settlement the disk refuses"),
            RuntimeError::NotDurable,
        );
        /* The next read answers from the DISK, where the worker is still
         * seated — the settlement that could not be written is not shown. */
        let image = actor.view().expect("a read after the disk's word");
        assert_eq!(image.revision(), 0);
        connection
            .execute_batch("DROP TRIGGER fail_seat_settlement;")
            .expect("remove settlement fault");
        assert_eq!(
            actor
                .terminal_gone(7, 30)
                .expect("the settlement after the fault"),
            (true, 1),
            "the seat was still settleable because the refused write never half-landed"
        );
        actor.shutdown().expect("join recovered actor");
    }

    /// While a host effect is half-finished, a host fact is refused like a
    /// verb is — the reconciliation about to run must not have the ledger
    /// move underneath it. The effect doors themselves stay open: they ARE
    /// the recovery road.
    #[test]
    fn a_host_fact_meets_the_same_recovery_fence_a_verb_does() {
        let fixture = Fixture::new();
        let journal = EffectJournal::new(&fixture.store);
        let lease = journal
            .claim_authority("main-ledger", &digest(0xf7), 1)
            .expect("setup authority");
        journal
            .import_legacy(&lease, &a_seated_legacy(), &digest(0xaa), 10)
            .expect("legacy import");
        let request = EffectRequest::new(
            "main-ledger",
            digest(0x33),
            digest(0x43),
            digest(0xb3),
            digest(0xe3),
            HostEffectKind::Split,
        )
        .expect("an effect request");
        let begun = journal
            .prepare(&lease, 0, &a_seated_legacy(), &request, 20)
            .expect("prepare");
        assert!(matches!(begun, BeginEffect::Execute(_)));
        if let BeginEffect::Execute(permit) = begun {
            permit.abandon("fixture: this test wanted the row read, not the row moved");
        }
        drop(lease);
        drop(journal);

        let actor = start_with(
            &fixture,
            RuntimeBoot::Reopen,
            a_seated_table(),
            Box::new(NoLauncher),
        );
        assert_eq!(
            actor
                .terminal_gone(7, 30)
                .expect_err("a fact while a host effect is unfinished"),
            RuntimeError::RecoveryRequired,
        );
        /* The boot-time sweep and the dissolution meet the SAME fence: the
         * boot drives recovery first, and a door that slipped past it would
         * have the ledger move under the reconciliation. */
        assert_eq!(
            actor
                .window_restarted(30)
                .expect_err("a sweep while a host effect is unfinished"),
            RuntimeError::RecoveryRequired,
        );
        assert_eq!(
            actor
                .team_dissolved("team-1", 30)
                .expect_err("a dissolution while a host effect is unfinished"),
            RuntimeError::RecoveryRequired,
        );
        assert_eq!(
            actor
                .panes_missing(vec![("w-1".to_string(), 20)], 30)
                .expect_err("a pane reconciliation while a host effect is unfinished"),
            RuntimeError::RecoveryRequired,
        );
        assert_eq!(
            actor
                .panes_seen(vec!["w-1".to_string()], 30)
                .expect_err("a pane recovery while a host effect is unfinished"),
            RuntimeError::RecoveryRequired,
        );
        /* And the door that LIFTS the fence: the recovered permit never left
         * the actor, so the caller brings only the outcome. A window that
         * died mid-effect can prove exactly one thing about the old backend
         * — it is gone — which is a fence, not an application. */
        /* First a settlement the runtime REFUSES. It has settled nothing, so
         * the recovery must still be there to settle — with the very permit
         * the refusal handed back. Before the doors returned their permits,
         * this was recovered by asking the journal to MINT the row a second
         * time, which worked and was also the clearest proof that a one-use
         * capability could be issued twice for one row. */
        assert_eq!(
            actor
                .settle_recovered(EffectSettlement::NotStarted {
                    failure: HostEffectFailure::Disconnected,
                    tombstone_digest: digest(0xdc),
                    retryable: true,
                    retry_not_before_ms: None,
                    settled_at_ms: 31,
                })
                .expect_err("a retryable settlement with no floor is refused whole"),
            RuntimeError::InvalidInput,
        );
        assert_eq!(
            actor
                .view()
                .expect("the image after a refused recovery settlement")
                .recoveries()
                .len(),
            1,
            "a refused settlement carried the recovery away with it"
        );
        let settled = actor
            .settle_recovered(EffectSettlement::NotStarted {
                failure: HostEffectFailure::Disconnected,
                tombstone_digest: digest(0xdd),
                retryable: false,
                retry_not_before_ms: None,
                settled_at_ms: 31,
            })
            .expect("the recovered operation settles through its own door");
        assert_eq!(settled, 2, "the settlement is one durable revision");
        assert!(
            actor
                .view()
                .expect("the image after recovery")
                .recoveries()
                .is_empty(),
            "the fence did not lift"
        );
        assert_eq!(
            actor.terminal_gone(7, 32).expect("a fact after recovery"),
            (true, 3),
            "the seat settles once the fence is down"
        );
        /* Settling again with nothing recovered is a caller that lost track. */
        assert_eq!(
            actor
                .settle_recovered(EffectSettlement::NotStarted {
                    failure: HostEffectFailure::Disconnected,
                    tombstone_digest: digest(0xde),
                    retryable: false,
                    retry_not_before_ms: None,
                    settled_at_ms: 33,
                })
                .expect_err("a second recovery settlement"),
            RuntimeError::InvalidInput,
        );
        actor.shutdown().expect("join recovered-settlement actor");
    }

    /// Unknown team, unknown pane and a wrong capability are ONE refusal —
    /// three different answers would tell a caller which of the three it
    /// guessed — and none of them moves the ledger. The check happens under
    /// the same table borrow the plan runs in, so there is no generation in
    /// which a rotated token still plans.
    #[test]
    fn a_verb_without_authority_gets_one_answer_and_plans_nothing() {
        let fixture = Fixture::new();
        let actor = start_with(
            &fixture,
            cutover(None, 10),
            TableFixture::holding(a_team()),
            Box::new(NoLauncher),
        );
        let argv = || {
            vec![
                "run-create".to_string(),
                "--name".to_string(),
                "nightly".to_string(),
                "--retry-request".to_string(),
                "r-1".to_string(),
            ]
        };
        let caller = Some(format!("actor-v1:{}", "a".repeat(64)));
        for (team, pane, presented, wrong) in [
            ("team-9", "%1", capability_of("%1"), "a team nobody made"),
            ("team-1", "%9", capability_of("%9"), "a pane nobody cut"),
            (
                "team-1",
                "%1",
                "rotated-away".to_string(),
                "a dead capability",
            ),
        ] {
            let command = PlanCommand::checked(argv(), team, pane, presented, caller.clone(), 20)
                .expect("a command inside the door's bounds");
            assert_eq!(
                actor.plan(command).expect_err(wrong),
                RuntimeError::UnauthorizedSeat,
                "{wrong} got a different refusal"
            );
        }
        assert_eq!(
            actor.view().expect("the ledger afterwards").revision(),
            0,
            "a refused seat moved the ledger"
        );
        actor.shutdown().expect("join authority actor");
    }

    fn handover_at_stop(
        fixture: &Fixture,
    ) -> (
        RuntimeActor,
        Box<TableFixture>,
        zerocode_core::orchestration::HandoverPlan,
        Effect,
    ) {
        let legacy = a_seated_legacy();
        let run_id = legacy.runs[0].id.clone();
        let shared = a_seated_table();
        let actor = start_with(
            fixture,
            cutover(Some(legacy), 10),
            Box::new((*shared).clone()),
            Box::new(AnsweringLauncher),
        );
        for argv in [
            vec!["run-use", &run_id, "--retry-request", "use"],
            vec![
                "handover-policy",
                "--on-quota-wall",
                "claude",
                "--retry-request",
                "policy",
            ],
        ] {
            let (decided, _) = actor.plan(a_command(&argv, 20)).unwrap();
            assert_eq!(decided.reply.exit_code, 0, "{}", decided.reply.stderr);
        }
        actor.worker_seated("team-1", "%2", "/tmp", 21).unwrap();
        let image = actor.view().unwrap();
        let run = &image.projection().runs[0];
        let worker = &image.projection().workers[0];
        let task = &image.projection().tasks[0];
        let policy = run.handover.clone().unwrap();
        let plan = zerocode_core::orchestration::HandoverPlan {
            run: run_id,
            worker: worker.id.clone(),
            agent: worker.agent.clone(),
            dispatch: worker.dispatch.clone().unwrap(),
            task: task.id.clone(),
            spec: task.spec.clone(),
            checkout: "/tmp".to_string(),
            cause: zerocode_core::orchestration::HandoverCause::QuotaWall {
                provider: "codex".to_string(),
                used_percent: 98,
                resets_at_ms: Some(60),
            },
            to: policy.on_quota_wall.clone().unwrap(),
            wip_commit: policy.wip_commit,
            team: "team-1".to_string(),
            pane: "%1".to_string(),
            worker_team: worker.team.clone(),
            worker_pane: worker.pane.clone(),
            worker_started_ms: worker.started_ms,
            policy: Some(policy),
            coordinator_generation: run.coordinator.as_ref().unwrap().generation,
        };
        let command = a_command(
            &[
                "worker-stop",
                "--worker",
                &plan.worker,
                "--retry-request",
                "stop",
            ],
            22,
        )
        .for_handover(plan.clone(), shared.incarnation("team-1", "%2").unwrap())
        .unwrap();
        let (stopping, _) = actor.plan(command).unwrap();
        assert_eq!(stopping.reply.exit_code, 0, "{}", stopping.reply.stderr);
        (actor, shared, plan, stopping.effect)
    }

    /// Park a real mailbox request ahead of the effect. The send returns only
    /// once the actor is parked, so subsequent queued requests cannot run early.
    fn hold_effect_mailbox(actor: &RuntimeActor) -> (SyncSender<()>, Receiver<()>) {
        let (entered, entered_rx) = mpsc::sync_channel(1);
        let (release, release_rx) = mpsc::sync_channel(1);
        let (finished, finished_rx) = mpsc::sync_channel(1);
        actor
            .sender
            .as_ref()
            .unwrap()
            .send(ActorCommand::Hold {
                entered,
                release: release_rx,
                finished,
            })
            .unwrap();
        entered_rx.recv().unwrap();
        (release, finished_rx)
    }

    #[test]
    fn queued_terminal_settlement_observes_recovery_and_time_only_after_the_mailbox() {
        use zerocode_core::orchestration::{
            Headroom, QuotaWallMarker, QuotaWindow, quota_wall_witness,
        };
        for recovery in ["activity", "headroom", "reset", "stale", "current"] {
            let fixture = Fixture::new();
            let (actor, _shared, plan, effect) = handover_at_stop(&fixture);
            let marker = QuotaWallMarker {
                source: "screen".into(),
                line: "usage_limit_exceeded".into(),
            };
            let evidence = Mutex::new((
                false,
                Headroom {
                    provider: "codex".into(),
                    used_percent: 98,
                    window: QuotaWindow::Session,
                    resets_at_ms: Some(60),
                    updated_at_ms: 20,
                    status: "ok".into(),
                    failure_kind: None,
                },
                30,
            ));
            assert!(
                quota_wall_witness(
                    &plan.worker,
                    Some(marker.clone()),
                    Some(&evidence.lock().unwrap().1),
                    30
                )
                .is_some()
            );
            let (release, finished) = hold_effect_mailbox(&actor);
            let Effect::WorkerTerminal {
                seat,
                incarnation: Some(incarnation),
                stop,
                handover,
                ..
            } = effect
            else {
                panic!("a stop carries its terminal");
            };
            let pending = actor
                .pending_effect(|fence| RuntimeRequest::WorkerTerminalSettled {
                    seat,
                    term: incarnation.term,
                    capability: incarnation.capability,
                    stop,
                    screen: None,
                    handover,
                    fence: Some(fence),
                    now_ms: 30,
                })
                .unwrap();
            // The final pre-mailbox probe saw a wall. The SAME terminal now
            // recovers, or its numeric witness expires, before dequeue.
            {
                let mut evidence = evidence.lock().unwrap();
                match recovery {
                    "activity" => evidence.0 = true,
                    "headroom" => evidence.1.used_percent = 20,
                    "reset" => evidence.2 = 61,
                    "stale" => {
                        evidence.1.resets_at_ms = None;
                        evidence.2 =
                            21 + zerocode_core::orchestration::QUOTA_POLICY.snapshot_max_age_ms;
                    }
                    "current" => {}
                    _ => unreachable!(),
                }
            }
            release.send(()).unwrap();
            finished.recv().unwrap();
            let mut committed = false;
            let settled = actor.observe_terminal(pending, |commit| {
                let evidence = evidence.lock().unwrap();
                if !evidence.0
                    && quota_wall_witness(&plan.worker, Some(marker), Some(&evidence.1), evidence.2)
                        .is_some()
                {
                    commit(evidence.2);
                    committed = true;
                }
            });
            let image = actor.view().unwrap();
            let dispatch = image
                .projection()
                .dispatches
                .iter()
                .find(|row| row.id == plan.dispatch)
                .unwrap();
            if recovery == "current" {
                assert_eq!(settled.unwrap().0, WorkerState::Released);
                assert!(committed);
                assert_eq!(dispatch.ended_ms, Some(30));
            } else {
                assert_eq!(settled, Err(RuntimeError::AuthorityRejected), "{recovery}");
                assert!(!committed, "{recovery}");
                assert_eq!(dispatch.ended_ms, None, "{recovery}");
                assert_eq!(
                    image.projection().workers[0].state,
                    WorkerState::Active,
                    "{recovery}"
                );
            }
            actor.shutdown().unwrap();
        }
    }

    #[test]
    fn a_policy_change_queued_ahead_of_prepare_effect_cannot_authorize_the_old_split() {
        let fixture = Fixture::new();
        let (actor, shared, plan, effect) = handover_at_stop(&fixture);
        actor
            .worker_terminal_settled_fenced(effect, None, 30, |commit| commit(30))
            .unwrap();
        shared.with_team("team-1", &mut |team| {
            team.unwrap().remove_pane("%2");
        });
        let command = a_command(
            &[
                "worker-start",
                "--agent",
                "claude",
                "--task",
                &plan.task,
                "--retry-of",
                &plan.dispatch,
                "--inherit-checkout",
                "--retry-request",
                "start",
            ],
            31,
        )
        .for_handover(
            plan,
            zerocode_core::agent_teams::PaneIncarnation {
                term: 7,
                capability: capability_of("%2"),
            },
        )
        .unwrap();
        let (decided, _) = actor.plan(command).unwrap();
        assert_eq!(decided.reply.exit_code, 0, "{}", decided.reply.stderr);
        let prepared = decided.prepared_worker_start.unwrap();
        let (release, finished) = hold_effect_mailbox(&actor);
        let (policy_reply, policy_answer) = mpsc::sync_channel(1);
        actor
            .sender
            .as_ref()
            .unwrap()
            .send(ActorCommand::Request {
                request: Box::new(RuntimeRequest::Plan(a_command(
                    &["handover-policy", "--off", "--retry-request", "off"],
                    32,
                ))),
                reply: policy_reply,
            })
            .unwrap();
        let (effect_reply, effect_answer) = mpsc::sync_channel(1);
        actor
            .sender
            .as_ref()
            .unwrap()
            .send(ActorCommand::Request {
                request: Box::new(RuntimeRequest::PrepareEffect {
                    request: EffectRequest::new(
                        "main-ledger",
                        digest(0x31),
                        digest(0x41),
                        digest(0x51),
                        digest(0x61),
                        HostEffectKind::Split,
                    )
                    .unwrap(),
                    now_ms: 31,
                }),
                reply: effect_reply,
            })
            .unwrap();
        release.send(()).unwrap();
        finished.recv().unwrap();
        let RuntimeReply::Planned { decided, .. } = policy_answer.recv().unwrap().unwrap() else {
            panic!("policy reply");
        };
        assert_eq!(decided.reply.exit_code, 0, "{}", decided.reply.stderr);
        let RuntimeReply::Effect {
            begun: BeginEffect::Execute(permit),
            ..
        } = effect_answer.recv().unwrap().unwrap()
        else {
            panic!("the queued effect reserves after the policy changed");
        };
        let mut spawned = false;
        assert_eq!(
            actor.handover_split(
                prepared.clone(),
                permit.operation_id().to_string(),
                33,
                || {
                    spawned = true;
                }
            ),
            Err(RuntimeError::AuthorityRejected)
        );
        assert!(!spawned);
        actor
            .settle_effect(
                permit,
                EffectSettlement::NotStarted {
                    failure: HostEffectFailure::Refused,
                    tombstone_digest: digest(0x71),
                    retryable: false,
                    retry_not_before_ms: None,
                    settled_at_ms: 34,
                },
            )
            .unwrap();
        actor
            .seat_never_opened(prepared.worker.clone(), 35)
            .unwrap();
        let image = actor.view().unwrap();
        assert!(
            !image
                .projection()
                .workers
                .iter()
                .any(|worker| worker.id == prepared.worker)
        );
        assert_eq!(
            image.projection().tasks[0].status,
            zerocode_core::orchestration::TaskStatus::Ready
        );
        actor.shutdown().unwrap();
    }

    /// A legacy ledger whose one run is over: task completed, attempt
    /// closed, terminal let go.
    ///
    /// Built through the ledger's own doors and then aged by editing the
    /// PROJECTION, whose rows are the file's rows: reaching this shape by
    /// replaying verbs would need a pane table, a launcher and a worker that
    /// reports, none of which is what these tests are about.
    fn a_finished_legacy() -> LedgerProjectionV1 {
        use zerocode_core::orchestration::TaskStatus;

        let mut legacy = Ledger::new();
        let run = legacy.create_run("nightly", 5);
        let task = legacy
            .create_task(
                &run,
                "carry the wall".to_string(),
                "carry the wall".to_string(),
                Vec::new(),
                None,
                5,
            )
            .expect("a task");
        legacy
            .start_worker(&run, "codex", ("team-1", "%2"), Some(&task), 6)
            .expect("a seated worker");
        let mut held = legacy.export();
        for row in &mut held.tasks {
            row.status = TaskStatus::Completed;
        }
        for row in &mut held.dispatches {
            row.ended_ms = Some(7);
            row.succeeded = Some(true);
        }
        for row in &mut held.workers {
            row.state = WorkerState::Released;
            /* A worker whose attempt has ended does not still name it —
             * `validate_loaded` refuses that shape, because every road that
             * asks whether a seat is free reads a named dispatch as "no". */
            row.dispatch = None;
        }
        held
    }

    fn an_unattempted_dispatched_legacy() -> LedgerProjectionV1 {
        use zerocode_core::orchestration::TaskStatus;

        let mut ledger = Ledger::new();
        let run = ledger.create_run("repair", 1);
        let task = ledger
            .create_task(&run, "work".into(), "work".into(), Vec::new(), None, 2)
            .expect("task");
        ledger
            .update_task(
                &run,
                &task,
                None,
                Some(r#"{"note":"original","ok":false}"#.into()),
                zerocode_core::orchestration::ResultAuthor::Ledger,
                2,
            )
            .expect("prior result");
        let other = ledger
            .create_task(&run, "other".into(), "other".into(), Vec::new(), None, 3)
            .expect("unrelated task");
        ledger
            .start_worker(&run, "codex", ("team-1", "%2"), Some(&other), 4)
            .expect("an unrelated live attempt");
        let mut projection = ledger.export();
        // Reproduce a historical verb's output, without requiring the fixed
        // live verb to accept it or touching any real authority store.
        projection.tasks[0].status = TaskStatus::Dispatched;
        projection
    }

    #[test]
    fn boot_repairs_only_a_dispatched_task_without_an_attempt_once() {
        use zerocode_core::orchestration::TaskStatus;

        for dependent in [false, true] {
            let fixture = Fixture::new();
            let mut projection = an_unattempted_dispatched_legacy();
            let expected_status = if dependent {
                let dependency = projection.tasks[1].id.clone();
                projection.tasks[0].deps.push(dependency);
                TaskStatus::Pending
            } else {
                TaskStatus::Ready
            };
            let connection = fixture.store.connection().expect("private store");
            ledger_store::write(&connection, "main-ledger", 0, 7, &projection, 4)
                .expect("historical generation");
            let held = ledger_store::read(&connection, "main-ledger", PROJECTION_SCHEMA)
                .expect("SQLite and digests are valid")
                .expect("stored ledger");
            assert!(held.bytes_match);
            assert!(Ledger::rebuild(held.projection).is_err());
            drop(connection);

            let actor = start_with(
                &fixture,
                RuntimeBoot::Reopen,
                a_seated_table(),
                Box::new(NoLauncher),
            );
            let repaired = actor.view().expect("repaired boot");
            assert_eq!(repaired.revision(), 8);
            assert_eq!(repaired.repairs().len(), 1);
            assert!(repaired.repairs()[0].contains(&projection.tasks[0].id));
            assert!(!repaired.repairs()[0].contains("original"));
            let row = &repaired.projection().tasks[0];
            assert_eq!(row.status, expected_status);
            let result: serde_json::Value =
                serde_json::from_str(row.result.as_str()).expect("JSON result");
            assert_eq!(result["ok"], false);
            assert!(result["note"].as_str().expect("note").contains("original"));
            assert!(row.result.contains("dispatched"));
            assert!(row.result.contains("attempt"));
            projection.tasks[0].status = expected_status;
            projection.tasks[0].result = row.result.clone();
            assert_eq!(*repaired.projection(), projection, "other rows changed");
            actor.shutdown().expect("join repaired actor");

            let connection = fixture.store.connection().expect("private store");
            let held = ledger_store::read(&connection, "main-ledger", PROJECTION_SCHEMA)
                .expect("strict read after repair")
                .expect("stored ledger");
            Ledger::rebuild(held.projection).expect("repaired generation rebuilds");
            drop(connection);
            let actor = start_with(
                &fixture,
                RuntimeBoot::Reopen,
                a_seated_table(),
                Box::new(NoLauncher),
            );
            let reopened = actor.view().expect("second boot");
            assert_eq!(reopened.revision(), repaired.revision());
            assert_eq!(reopened.projection(), repaired.projection());
            assert!(reopened.repairs().is_empty());
            actor.shutdown().expect("join reopened actor");
        }
    }

    #[test]
    fn boot_does_not_publish_a_repair_when_another_content_invariant_fails() {
        use zerocode_core::orchestration::TaskStatus;

        let fixture = Fixture::new();
        let mut projection = an_unattempted_dispatched_legacy();
        projection.tasks[1].status = TaskStatus::Ready;
        let connection = fixture.store.connection().unwrap();
        ledger_store::write(&connection, "main-ledger", 0, 7, &projection, 7).unwrap();
        let error = RuntimeActor::start(
            &fixture.store,
            "main-ledger",
            RuntimeBoot::Reopen,
            4,
            a_seated_table(),
            Box::new(NoLauncher),
        )
        .expect_err("a second violation still prevents boot");
        assert!(matches!(error, RuntimeError::LedgerInvariant(_)));
        assert!(error.to_string().contains(&projection.tasks[1].id));
        assert!(error.fatal());
        let after = ledger_store::read(&connection, "main-ledger", PROJECTION_SCHEMA)
            .unwrap()
            .unwrap();
        assert_eq!(after.revision, 7);
        assert_eq!(after.projection, projection);
    }

    #[test]
    fn boot_repair_does_not_waive_byte_counts_or_table_digests() {
        for damage in [
            "UPDATE orchestration_ledger_heads SET bytes_held = bytes_held + 1",
            "UPDATE ledger_tasks SET result = 'tampered' WHERE ordinal = 0",
        ] {
            let fixture = Fixture::new();
            let projection = an_unattempted_dispatched_legacy();
            let connection = fixture.store.connection().expect("private store");
            ledger_store::write(&connection, "main-ledger", 0, 7, &projection, 7)
                .expect("historical generation");
            connection
                .execute(damage, [])
                .expect("private corruption fixture");
            let error = RuntimeActor::start(
                &fixture.store,
                "main-ledger",
                RuntimeBoot::Reopen,
                4,
                a_seated_table(),
                Box::new(NoLauncher),
            )
            .expect_err("byte corruption is not a task repair");
            assert_eq!(error, RuntimeError::StoreCorrupt, "{damage}");
            assert_eq!(
                ledger_store::head_revision(&connection, "main-ledger").unwrap(),
                Some(7)
            );
        }
    }

    #[test]
    fn boot_repair_preserves_pending_gates_and_closed_attempt_history() {
        use zerocode_core::orchestration::TaskStatus;

        for gated in [false, true] {
            let fixture = Fixture::new();
            let mut projection = if gated {
                let mut held = an_unattempted_dispatched_legacy();
                held.tasks[0].status = TaskStatus::Ready;
                let run = held.tasks[0].run.clone();
                let task = held.tasks[0].id.clone();
                let mut ledger = Ledger::rebuild(held).expect("valid fixture before gate");
                ledger
                    .create_gate(&run, &task, "decision".into(), Vec::new(), 6)
                    .expect("pending gate");
                ledger.export()
            } else {
                a_finished_legacy()
            };
            projection.tasks[0].status = TaskStatus::Dispatched;
            let connection = fixture.store.connection().expect("private store");
            ledger_store::write(&connection, "main-ledger", 0, 7, &projection, 7)
                .expect("historical generation");
            RuntimeActor::start(
                &fixture.store,
                "main-ledger",
                RuntimeBoot::Reopen,
                4,
                a_seated_table(),
                Box::new(NoLauncher),
            )
            .expect_err("a different contradiction needs its own decision");
            let after = ledger_store::read(&connection, "main-ledger", PROJECTION_SCHEMA)
                .expect("valid bytes remain")
                .expect("ledger");
            assert_eq!(after.revision, 7);
            assert_eq!(after.projection, projection);
        }
    }

    #[test]
    fn boot_repair_cannot_advance_past_an_unsettled_host_effect() {
        let fixture = Fixture::new();
        let projection = an_unattempted_dispatched_legacy();
        let journal = EffectJournal::new(&fixture.store);
        let lease = journal
            .claim_authority("main-ledger", &digest(0xf5), 1)
            .unwrap();
        journal
            .import_legacy(&lease, &Ledger::new().export(), &digest(0xaa), 2)
            .unwrap();
        let request = EffectRequest::new(
            "main-ledger",
            digest(0x11),
            digest(0x21),
            digest(0xb1),
            digest(0xe1),
            HostEffectKind::Split,
        )
        .unwrap();
        let BeginEffect::Execute(permit) = journal
            .prepare(&lease, 0, &projection, &request, 7)
            .unwrap()
        else {
            panic!("fixture effect was not prepared");
        };
        permit.abandon("leave an unfinished fixture effect for boot");
        drop(lease);
        let connection = fixture.store.connection().unwrap();
        let before: String = connection
            .query_row(
                "SELECT effect_state FROM host_effect_operations",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let error = RuntimeActor::start(
            &fixture.store,
            "main-ledger",
            RuntimeBoot::Reopen,
            4,
            a_seated_table(),
            Box::new(NoLauncher),
        )
        .expect_err("repair must respect the effect fence");
        assert_eq!(error, RuntimeError::EffectInFlight);
        let after = ledger_store::read(&connection, "main-ledger", PROJECTION_SCHEMA)
            .unwrap()
            .unwrap();
        assert_eq!(after.revision, 1);
        assert_eq!(after.projection, projection);
        let state: String = connection
            .query_row(
                "SELECT effect_state FROM host_effect_operations",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state, before);
    }

    #[test]
    fn boot_names_an_unrepairable_content_invariant_apart_from_store_corruption() {
        use zerocode_core::orchestration::TaskStatus;

        let fixture = Fixture::new();
        let mut projection = a_seated_legacy();
        projection.tasks[0].status = TaskStatus::Ready;
        let connection = fixture.store.connection().expect("private store");
        ledger_store::write(&connection, "main-ledger", 0, 7, &projection, 7)
            .expect("valid bytes, invalid content");
        let before = ledger_store::read(&connection, "main-ledger", PROJECTION_SCHEMA)
            .expect("valid digests")
            .expect("ledger");
        let expected = Ledger::rebuild(before.projection.clone()).expect_err("invalid content");
        drop(connection);
        let error = match RuntimeActor::start(
            &fixture.store,
            "main-ledger",
            RuntimeBoot::Reopen,
            4,
            a_seated_table(),
            Box::new(NoLauncher),
        ) {
            Ok(actor) => {
                let _ = actor.shutdown();
                panic!("unrelated invariant was repaired");
            }
            Err(error) => error,
        };
        let diagnostic = error.to_string();
        assert!(diagnostic.contains("invariant"), "{diagnostic}");
        assert!(diagnostic.contains(&expected.to_string()), "{diagnostic}");
        assert_ne!(diagnostic, RuntimeError::StoreCorrupt.to_string());
        let connection = fixture.store.connection().expect("private store");
        let after = ledger_store::read(&connection, "main-ledger", PROJECTION_SCHEMA)
            .expect("still readable")
            .expect("still present");
        assert_eq!(after.revision, before.revision);
        assert_eq!(after.projection, before.projection);
    }

    /// An unstamped check receipt whose delivery rows disappeared becomes a
    /// tombstone, while its retry key remains spent. The stale derived byte
    /// count is rewritten in the same canonical generation before the actor
    /// answers anything.
    #[test]
    fn boot_tombstones_an_unverifiable_legacy_receipt_and_repairs_its_derived_count() {
        use zerocode_core::orchestration::{
            CheckV1, InboxRow, MessageKind, MessageRow, Priority, RunRow, ServedAnswer, ServedRow,
            Text,
        };

        let fixture = Fixture::new();
        let mut projection = Ledger::new().export();
        projection.next_id = 4;
        projection.runs.push(RunRow {
            id: "run-1".to_string(),
            name: Text::from("legacy".to_string()),
            created_ms: 1,
            auto: None,
            summary: None,
            coordinator: None,
            handover: None,
            project: None,
            folded: None,
            room: None,
        });
        projection.messages.push(MessageRow {
            run: "run-1".to_string(),
            id: "m-2".to_string(),
            from: "worker".to_string(),
            to: "run:run-1".to_string(),
            kind: MessageKind::Status,
            body: Text::from("done".to_string()),
            subject: Text::default(),
            priority: Priority::Normal,
            payload: Text::default(),
            thread: None,
            task: None,
            dispatch: None,
            author_seat: None,
            from_run: None,
            room: None,
            created_ms: 2,
        });
        projection.inboxes.push(InboxRow {
            run: "run-1".to_string(),
            address: "run:run-1".to_string(),
            pending: Vec::new(),
            open: None,
        });
        projection.served.push(ServedRow {
            caller: Some(Text::from(format!("actor-v1:{}", "a".repeat(64)))),
            request: Text::from("legacy-look".to_string()),
            answer: ServedAnswer::Check(CheckV1 {
                run: "run-1".to_string(),
                address: "run:run-1".to_string(),
                delivery: Some("d-3".to_string()),
                messages: vec!["m-2".to_string()],
            }),
            fingerprint: Some(Text::from("f".repeat(64))),
            verb: None,
            filed_ms: None,
            expired: false,
        });

        let connection = fixture.store.connection().expect("the authority store");
        ledger_store::write(&connection, "main-ledger", 0, 7, &projection, 3)
            .expect("the historical generation");
        connection
            .execute(
                "UPDATE orchestration_ledger_heads
                    SET bytes_held = bytes_held + 1
                  WHERE ledger_id = 'main-ledger'",
                [],
            )
            .expect("the stale derived count");
        assert!(
            matches!(
                ledger_store::read(&connection, "main-ledger", PROJECTION_SCHEMA),
                Err(EffectJournalError::Corrupt)
            ),
            "the ordinary reader accepted the wound"
        );
        drop(connection);

        let actor = start_with(
            &fixture,
            cutover(None, 4),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let image = actor.view().expect("the repaired ledger");
        assert_eq!(
            image.revision(),
            8,
            "the repair was not one durable generation"
        );
        let receipt = &image.projection().served[0];
        assert!(receipt.expired, "the unverifiable answer is still live");
        assert!(matches!(&receipt.answer, ServedAnswer::Inline(held) if held.is_empty()));
        actor.shutdown().expect("join the repaired actor");

        let connection = fixture.store.connection().expect("the repaired store");
        let held = ledger_store::read(&connection, "main-ledger", PROJECTION_SCHEMA)
            .expect("strict read after repair")
            .expect("the ledger remains");
        assert!(held.bytes_match);
        Ledger::rebuild(held.projection).expect("the canonical generation rebuilds");
    }

    /// The beat's retention door: it asks at most once an hour, it spends a
    /// write only when something actually moved, and what it gave up is on
    /// the disk before the answer goes out.
    #[test]
    fn a_retention_sweep_is_rate_limited_durable_and_silent_when_nothing_moved() {
        let fixture = Fixture::new();
        let legacy = a_finished_legacy();
        let counter = legacy.next_id;
        Ledger::rebuild(legacy.clone()).expect("the fixture has to be a legal ledger");
        let actor = start_with(
            &fixture,
            cutover(Some(legacy), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        assert_eq!(actor.view().expect("the imported image").revision(), 0);

        // Too soon after the last sweep, and nothing is even looked at.
        let (swept, revision) = actor.retention_sweep(1_000).expect("an early sweep");
        assert_eq!(swept, Sweep::default(), "a sweep ran before it was due");
        assert_eq!(revision, 0, "an early sweep spent a write");

        // Due, but the run is younger than the policy: nothing moves, and the
        // revision does not move for it either — a beat must not wake every
        // reader once an hour to say it found nothing.
        let (swept, revision) = actor
            .retention_sweep(zerocode_core::orchestration::SWEEP_INTERVAL_MS)
            .expect("a due sweep");
        assert_eq!(swept.runs, 0);
        assert_eq!(revision, 0, "a sweep that gave up nothing spent a write");

        // Past the policy, and the run's rows go — durably.
        let aged = 40 * 86_400_000_i64;
        let (swept, revision) = actor.retention_sweep(aged).expect("the sweep that bites");
        assert_eq!(swept.runs, 1, "the finished run was spared: {swept:?}");
        assert_eq!(revision, 1, "the sweep did not reach the disk");

        actor.shutdown().expect("join the sweeping actor");
        let reopened = start_with(
            &fixture,
            cutover(None, aged + 1),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let image = reopened.view().expect("the image after a restart");
        let held = image.projection();
        assert_eq!(held.runs.len(), 1, "the restart lost the run row itself");
        assert!(
            held.runs[0].summary.is_some(),
            "the summary did not survive the restart"
        );
        assert!(held.tasks.is_empty(), "a detail row survived the restart");
        assert_eq!(
            held.next_id, counter,
            "the counter moved across a sweep and a restart"
        );
        assert_eq!(
            held.retention_days,
            zerocode_core::orchestration::RETENTION_DEFAULT_DAYS,
            "a ledger with no policy came back with something other than the default"
        );
        assert!(
            held.swept_at_ms >= aged,
            "the sweep's stamp did not persist"
        );
        reopened.shutdown().expect("join the reopened actor");
    }

    /// The fourth host fact: the window itself restarted, so every worker
    /// the last one had settles at once — durably, and exactly once.
    ///
    /// Without this door the actor's cutover boot rebuilt the rows and left
    /// every old dispatch open, counting against a standing order's ceiling
    /// forever — the exact bug `window_restarted` was built for, reintroduced
    /// by the cutover that forgot to give it a door.
    #[test]
    fn a_restarted_window_sweeps_every_seat_at_once() {
        let fixture = Fixture::new();
        let actor = start_with(
            &fixture,
            cutover(Some(a_seated_legacy()), 10),
            TableFixture::holding(a_team()),
            Box::new(NoLauncher),
        );
        let (swept, revision) = actor.window_restarted(20).expect("the sweep");
        assert_eq!(
            (swept.ended, swept.sleeping, swept.moved, revision),
            (1, 0, true, 1),
            "the seated worker settles, durably"
        );
        let image = actor.view().expect("the swept image");
        assert!(
            image
                .projection()
                .workers
                .iter()
                .all(|worker| !worker.state.is_live()),
            "a worker survived the restart with its pane gone"
        );
        assert!(
            image
                .projection()
                .dispatches
                .iter()
                .all(|dispatch| dispatch.ended_ms.is_some()),
            "a dispatch stayed open across the restart"
        );
        // Sweeping the already-swept says so without moving anything.
        assert_eq!(
            actor.window_restarted(30).expect("the second sweep"),
            (zerocode_core::orchestration::Restarted::default(), 1),
            "an empty sweep moved the ledger"
        );
        actor.shutdown().expect("join swept actor");
    }

    /// The seatable half of the restart fork must survive the real SQLite
    /// store, not merely the actor's in-memory image. The next process rebuilds
    /// the projection before it can answer any command.
    #[test]
    fn a_sleeping_attempt_reopens_from_the_authority_store() {
        let fixture = Fixture::new();
        let mut legacy = a_seated_legacy();
        legacy.workers[0].checkout = Some("/wt/nightly".to_string());
        let worker = legacy.workers[0].id.clone();
        let dispatch = legacy.workers[0]
            .dispatch
            .clone()
            .expect("the worker carries an attempt");
        let actor = start_with(
            &fixture,
            cutover(Some(legacy), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let (swept, revision) = actor.window_restarted(20).expect("the sweep");
        assert_eq!((swept.ended, swept.sleeping, revision), (0, 1, 1));
        actor.shutdown().expect("join sleeping actor");

        let reopened = start_with(
            &fixture,
            RuntimeBoot::Reopen,
            TableFixture::holding(a_team()),
            Box::new(NoLauncher),
        );
        let image = reopened.view().expect("the reopened image");
        let projection = image.projection();
        let kept = projection
            .workers
            .iter()
            .find(|held| held.id == worker)
            .expect("the sleeping worker was stored");
        assert_eq!(kept.state, WorkerState::Sleeping);
        let open = projection
            .dispatches
            .iter()
            .find(|held| held.id == dispatch)
            .expect("the dispatch was stored");
        assert!(open.ended_ms.is_none());
        reopened.shutdown().expect("join reopened actor");
    }

    /// A provider session is a restart fact, so the actor test crosses the
    /// actual SQLite authority store and starts a second actor. An in-memory
    /// image alone would not catch a projection that strict rebuild rejects.
    #[test]
    fn a_worker_session_reopens_from_the_authority_store() {
        let fixture = Fixture::new();
        let legacy = a_seated_legacy();
        let worker = legacy.workers[0].id.clone();
        let session = ProviderSession {
            key: zerocode_core::provider_session::SessionKey::SessionId,
            id: "0199a-session".to_string(),
            transcript_path: Some("/transcripts/0199a.jsonl".to_string()),
        };
        let actor = start_with(
            &fixture,
            cutover(Some(legacy), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        assert_eq!(
            actor
                .worker_session_reported(7, session.clone(), 20)
                .expect("the pane reports its session"),
            (true, 1)
        );
        actor.shutdown().expect("join session actor");

        let reopened = start_with(
            &fixture,
            RuntimeBoot::Reopen,
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let image = reopened.view().expect("the reopened image");
        let carried = image
            .projection()
            .workers
            .iter()
            .find(|held| held.id == worker)
            .and_then(|held| held.session.as_ref())
            .expect("the stored worker has its conversation");
        assert_eq!(carried, &session);
        reopened.shutdown().expect("join reopened actor");
    }

    #[test]
    fn an_attempt_session_history_survives_authority_reopen_without_completing_legacy_history() {
        let fixture = Fixture::new();
        let mut old = serde_json::to_value(a_seated_legacy()).expect("the old projection");
        for dispatch in old["dispatches"].as_array_mut().expect("dispatch rows") {
            dispatch
                .as_object_mut()
                .expect("a row")
                .remove("session_history");
        }
        let legacy = serde_json::from_value(old).expect("the legacy shape reads");
        let first = ProviderSession {
            key: zerocode_core::provider_session::SessionKey::SessionId,
            id: "conversation-first".into(),
            transcript_path: None,
        };
        let second = ProviderSession {
            key: zerocode_core::provider_session::SessionKey::SessionId,
            id: "conversation-second".into(),
            transcript_path: Some("/transcripts/second.jsonl".into()),
        };
        let actor = start_with(
            &fixture,
            cutover(Some(legacy), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        assert!(
            actor
                .worker_session_reported(7, first.clone(), 20)
                .expect("first session")
                .0
        );
        assert!(
            actor
                .worker_session_reported(7, second.clone(), 30)
                .expect("second session")
                .0
        );
        actor.shutdown().expect("the first actor closes");
        let reopened = start_with(
            &fixture,
            RuntimeBoot::Reopen,
            a_seated_table(),
            Box::new(NoLauncher),
        );
        let image = reopened.view().expect("the actor reopens");
        let projected = serde_json::to_value(image.projection()).expect("the durable projection");
        assert_eq!(
            projected["dispatches"][0]["session_history"]["sessions"],
            serde_json::json!([first, second])
        );
        assert_eq!(
            projected["dispatches"][0]["session_history"]["complete"],
            false
        );
        reopened.shutdown().expect("the reopened actor closes");
    }

    /// Stage one and stage two meet in this exact durable shape: an open
    /// dispatch held by a sleeping worker that also carries the provider
    /// session needed for reseating. Crossing the real SQLite store in one
    /// test prevents either isolated round-trip from hiding a combined
    /// `validate_loaded` refusal on the next window.
    #[test]
    fn a_sleeping_open_attempt_reopens_with_its_provider_session() {
        let fixture = Fixture::new();
        let mut legacy = a_seated_legacy();
        legacy.workers[0].checkout = Some("/wt/session-survival".to_string());
        let worker = legacy.workers[0].id.clone();
        let dispatch = legacy.workers[0]
            .dispatch
            .clone()
            .expect("the worker carries an attempt");
        let task = legacy.dispatches[0].task.clone();
        let session = ProviderSession {
            key: zerocode_core::provider_session::SessionKey::SessionId,
            id: "0199a-sleeping-session".to_string(),
            transcript_path: Some("/transcripts/sleeping.jsonl".to_string()),
        };

        let actor = start_with(
            &fixture,
            cutover(Some(legacy), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        assert_eq!(
            actor
                .worker_session_reported(7, session.clone(), 20)
                .expect("write the provider session"),
            (true, 1)
        );
        let (swept, revision) = actor.window_restarted(30).expect("sleep the attempt");
        assert_eq!((swept.ended, swept.sleeping, revision), (0, 1, 2));
        actor.shutdown().expect("join sleeping actor");

        let reopened = start_with(
            &fixture,
            RuntimeBoot::Reopen,
            TableFixture::holding(a_team()),
            Box::new(NoLauncher),
        );
        let image = reopened.view().expect("the combined shape reopens");
        let projection = image.projection();
        let kept = projection
            .workers
            .iter()
            .find(|held| held.id == worker)
            .expect("the sleeping worker stands");
        assert_eq!(kept.state, WorkerState::Sleeping);
        assert_eq!(kept.session.as_ref(), Some(&session));
        assert!(
            projection
                .dispatches
                .iter()
                .find(|held| held.id == dispatch)
                .is_some_and(|held| held.ended_ms.is_none())
        );
        let kept_task = projection
            .tasks
            .iter()
            .find(|held| held.id == task)
            .expect("the dispatched task stands");
        assert_eq!(
            kept_task.status,
            zerocode_core::orchestration::TaskStatus::Dispatched
        );
        assert_eq!(kept_task.failures, 0);
        reopened.shutdown().expect("join reopened combined actor");
    }

    fn assert_reseat_refused_for_native_leader(worker_history: bool) {
        let fixture = Fixture::new();
        let mut ledger = Ledger::rebuild(a_seated_legacy()).expect("the fixture ledger");
        let run = ledger.runs()[0].id.clone();
        let worker = ledger.runs()[0].workers[0].id.clone();
        assert!(ledger.worker_seated(("team-1", "%2"), "/wt/reseat-authority"));
        if worker_history {
            // A historical worker may now look like a native leader, but
            // its row still prevents it from becoming a coordinator.
            ledger
                .start_worker(&run, "codex", ("team-other", "%1"), None, 7)
                .expect("the leader's worker history");
        }
        assert_eq!(ledger.window_restarted(8).sleeping, 1);
        if !worker_history {
            ledger
                .seat_coordinator(&run, "team-1/%1", None, 9)
                .expect("the legitimate coordinator");
        }
        let table = TableFixture::holding(Team::new("team-other", "token", 70));
        let native = table.clone();
        let actor = start_with(
            &fixture,
            cutover(Some(ledger.export()), 10),
            table,
            Box::new(AnsweringLauncher),
        );
        let (bound, _) = actor
            .plan(
                PlanCommand::checked(
                    vec![
                        "run-use".into(),
                        run.clone(),
                        "--retry-request".into(),
                        "bind-reseat".into(),
                    ],
                    "team-other",
                    "%1",
                    capability_of("%1"),
                    Some(format!("actor-v1:{}", "b".repeat(64))),
                    11,
                )
                .expect("the other leader's command"),
            )
            .expect("a binding is allowed");
        assert_eq!(bound.reply.exit_code, 0, "{}", bound.reply.stderr);
        let bound: serde_json::Value = serde_json::from_str(&bound.reply.stdout).unwrap();
        assert_eq!(bound["seated"], false, "{bound}");
        assert!(
            !actor
                .coordinator_returned(&run, "team-other", "%1", None, 12)
                .expect("the native return witness")
                .0
        );
        let before = actor.view().expect("before refusal");
        let next_pane = native.teams.lock().unwrap()["team-other"].clone();

        let planned = actor
            .prepare_worker_reseat(&run, &worker, "team-other", "%1", 70, "continue")
            .expect("a valid native leader request");
        assert!(
            planned.is_err(),
            "a refused coordinator planned a split (worker history: {worker_history})"
        );
        let after = actor.view().expect("after refusal");
        assert_eq!(after.revision(), before.revision());
        assert_eq!(after.projection(), before.projection());
        assert_eq!(
            native.teams.lock().unwrap()["team-other"],
            next_pane,
            "refusal allocated a pane"
        );
        actor.shutdown().expect("join private actor");
    }

    #[test]
    fn a_native_leader_cannot_plan_a_reseat_after_the_coordinator_refuses_it() {
        assert_reseat_refused_for_native_leader(false);
    }

    /// t-57705: the window walks the takeover road for a seat whose
    /// conversation went on in another pane, naming the holder it saw. The
    /// seat moves once, one generation up, durably, and the holder is told in
    /// its own pane inbox; the same ask again names a holder that is not the
    /// seat any more, and is an ordinary `false` that writes nothing.
    #[test]
    fn a_followed_seat_moves_once_and_tells_the_holder_it_replaced() {
        let fixture = Fixture::new();
        let conversation = format!("actor-v1:{}", "c".repeat(64));
        let mut ledger = Ledger::new();
        let run = ledger.create_run("follows", 5);
        ledger
            .seat_coordinator(&run, "team-old/%1", Some(conversation.as_str()), 6)
            .expect("the first seat");
        let actor = start_with(
            &fixture,
            cutover(Some(ledger.export()), 7),
            TableFixture::holding(Team::new("team-new", "token", 71)),
            Box::new(AnsweringLauncher),
        );
        let (moved, revision) = actor
            .coordinator_followed(
                &run,
                "team-new",
                "%1",
                Some(conversation.clone()),
                "team-old/%1",
                "the same conversation goes on in terminal 71",
                8,
            )
            .expect("the follow is answered");
        assert!(moved, "the seat did not follow its conversation");
        let view = actor.view().expect("the rows");
        let seat = view.projection().runs[0]
            .coordinator
            .clone()
            .expect("a seat");
        assert_eq!(
            (seat.seat.as_str(), seat.generation, seat.actor.as_deref()),
            ("team-new/%1", 2, Some(conversation.as_str()))
        );
        assert_eq!(
            view.projection()
                .messages
                .iter()
                .filter(|message| {
                    message.to == "pane:team-old/%1"
                        && message.kind == zerocode_core::orchestration::MessageKind::Handoff
                })
                .count(),
            1,
            "the holder was not told in its own inbox"
        );
        let (again, unchanged) = actor
            .coordinator_followed(
                &run,
                "team-new",
                "%1",
                Some(conversation),
                "team-old/%1",
                "the same conversation goes on in terminal 71",
                9,
            )
            .expect("a second ask is answered");
        assert!(!again, "a seat that changed hands moved again");
        assert_eq!(unchanged, revision, "a refused follow wrote something");
        actor.shutdown().expect("join private actor");
    }

    #[test]
    fn a_former_worker_cannot_plan_a_reseat_after_the_coordinator_refuses_it() {
        assert_reseat_refused_for_native_leader(true);
    }

    /// The durable reseat is not merely an in-memory routing update. It crosses
    /// the real authority SQLite store and reopens with the same attempt under
    /// the replacement team's pane.
    #[test]
    fn restored_workers_rejoin_the_coordinators_new_team() {
        let fixture = Fixture::new();
        let mut legacy = Ledger::new();
        let run = legacy.create_run("durable reseat", 5);
        let task = legacy
            .create_task(
                &run,
                "carry on".to_string(),
                String::new(),
                Vec::new(),
                None,
                6,
            )
            .expect("a task");
        let worker = legacy
            .start_worker(&run, "codex", ("team-old", "%2"), Some(&task), 7)
            .expect("a worker")
            .worker;
        assert!(legacy.worker_seated(("team-old", "%2"), "/wt/durable-reseat"));
        assert_eq!(legacy.window_restarted(8).sleeping, 1);
        let dispatch = legacy
            .run(&run)
            .and_then(|held| held.worker(&worker))
            .and_then(|held| held.dispatch.clone())
            .expect("the open dispatch");

        let new_table = || {
            let mut team = Team::new("team-new", "new-capability", 70);
            team.record_split(
                "%2",
                71,
                "%1",
                zerocode_core::agent_teams::Direction::Vertical,
            );
            TableFixture::holding(team)
        };
        let actor = start_with(
            &fixture,
            cutover(Some(legacy.export()), 10),
            new_table(),
            Box::new(NoLauncher),
        );
        assert_eq!(
            actor
                .worker_reseated(&worker, "team-new", "%2", 20)
                .expect("the durable reseat"),
            1
        );
        actor.shutdown().expect("join reseated actor");

        let reopened = start_with(
            &fixture,
            RuntimeBoot::Reopen,
            new_table(),
            Box::new(NoLauncher),
        );
        let image = reopened.view().expect("the reopened reseat");
        let projection = image.projection();
        let kept = projection
            .workers
            .iter()
            .find(|held| held.id == worker)
            .expect("the worker remains");
        assert_eq!(kept.state, WorkerState::Active);
        assert_eq!((kept.team.as_str(), kept.pane.as_str()), ("team-new", "%2"));
        assert_eq!(kept.dispatch.as_deref(), Some(dispatch.as_str()));
        let kept_task = projection
            .tasks
            .iter()
            .find(|held| held.id == task)
            .expect("the task remains");
        assert_eq!(
            kept_task.status,
            zerocode_core::orchestration::TaskStatus::Dispatched
        );
        assert_eq!(kept_task.failures, 0);
        assert!(
            projection
                .bound
                .iter()
                .any(|held| { held.caller.as_str() == "team-new/%2" && held.run == run })
        );
        assert!(
            !projection
                .bound
                .iter()
                .any(|held| held.caller.as_str() == "team-old/%2")
        );
        reopened.shutdown().expect("join reopened reseat actor");
    }

    /// `moved` is not derivable from the worker counts. With no live worker,
    /// release convergence and auto stand-down must still spend one durable
    /// revision, including the status mail generated by the stand-down.
    #[test]
    fn restart_convergence_without_live_workers_is_durable() {
        let fixture = Fixture::new();
        let mut ledger = Ledger::new();
        let run = ledger.create_run("converge", 5);
        ledger
            .start_worker(&run, "codex", ("team-1", "%2"), None, 6)
            .expect("a worker");
        let mut legacy = ledger.export();
        legacy.workers[0].state = WorkerState::ReleasePending;
        legacy.runs[0].auto = Some(Auto {
            max: 1,
            agent: "codex".to_string(),
            team: "team-1".to_string(),
            pane: "%1".to_string(),
            armed_ms: 7,
        });
        let actor = start_with(
            &fixture,
            cutover(Some(legacy), 10),
            TableFixture::holding(a_team()),
            Box::new(NoLauncher),
        );

        let (swept, revision) = actor.window_restarted(20).expect("the sweep");
        assert_eq!((swept.ended, swept.sleeping, swept.moved), (0, 0, true));
        assert_eq!(revision, 1);
        actor.shutdown().expect("join converged actor");

        let reopened = start_with(
            &fixture,
            RuntimeBoot::Reopen,
            TableFixture::holding(a_team()),
            Box::new(NoLauncher),
        );
        let projection = reopened.view().expect("the reopened image");
        assert_eq!(projection.revision(), 1);
        assert_eq!(
            projection.projection().workers[0].state,
            WorkerState::Released
        );
        assert!(projection.projection().runs[0].auto.is_none());
        assert_eq!(projection.projection().messages.len(), 1);
        reopened.shutdown().expect("join reopened actor");
    }

    /// A leader's death ends its whole team: the workers settle and the
    /// standing orders go down, through a door — and a team the ledger never
    /// heard of settles nothing.
    #[test]
    fn a_dissolved_team_puts_down_what_its_leader_watched() {
        let fixture = Fixture::new();
        let actor = start_with(
            &fixture,
            cutover(Some(a_seated_legacy()), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        assert_eq!(
            actor.team_dissolved("team-9", 20).expect("a stranger team"),
            (false, 0),
            "a team with nothing here moved the ledger"
        );
        assert_eq!(
            actor.team_dissolved("team-1", 21).expect("the dissolution"),
            (true, 1),
            "the team's worker settles, durably"
        );
        /* Settled as KEPT (t-2512): the worker was carrying a task, so the
         * leader's exit orphans it rather than ending it — the attempt stays
         * open for the child's own report or the next coordinator's adoption,
         * and that is what reached the disk. */
        let image = actor.view().expect("the dissolved image");
        let worker = &image.projection().workers[0];
        assert_eq!(
            worker.state,
            WorkerState::Orphaned,
            "the dissolved team's carrying worker lost its attempt to its leader's exit"
        );
        assert!(
            worker.dispatch.is_some(),
            "the orphan's dispatch closed under it"
        );
        assert!(
            image.projection().runs[0].auto.is_none(),
            "the standing order kept standing on a seat that is gone"
        );
        actor.shutdown().expect("join dissolved actor");
    }

    /// The wait road, in the actor's grammar: the first look leaves a
    /// `waiting`, mail arrives, and the woken look takes the delivery AND
    /// remembers the answer in one transition — so the same retry name
    /// replays that answer instead of running again.
    #[test]
    fn a_wait_that_wakes_takes_the_answer_and_its_receipt_in_one_transition() {
        let fixture = Fixture::new();
        let actor = start_with(
            &fixture,
            cutover(None, 10),
            a_seated_table(),
            Box::new(AnsweringLauncher),
        );
        actor
            .plan(a_command(
                &["run-create", "--name", "nightly", "--retry-request", "r-1"],
                20,
            ))
            .expect("a run");
        let (asked, after_ask) = actor
            .plan(a_command(
                &["check", "--wait", "--retry-request", "r-w"],
                21,
            ))
            .expect("the first look");
        let waiting = asked.waiting.clone().expect("an empty inbox leaves a wait");
        let receipt = asked.receipt.clone().expect("a named retry has a key");
        /* Nothing has arrived: the woken look says so and writes nothing. */
        let (found, unchanged) = actor
            .look_again(waiting.clone(), Some(receipt.clone()), 22)
            .expect("a look at a still-empty inbox");
        assert!(found.is_none(), "an empty inbox answered");
        assert_eq!(unchanged, after_ask, "an empty look moved the ledger");
        actor
            .plan(
                PlanCommand::checked(
                    [
                        "send",
                        "--run",
                        "run-1",
                        "--to",
                        "run:run-1",
                        "--type",
                        "status",
                        "--body",
                        "the-wall-stands",
                        "--retry-request",
                        "r-s",
                    ]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                    "team-1",
                    "%2",
                    capability_of("%2"),
                    Some(format!("actor-v1:{}", "b".repeat(64))),
                    23,
                )
                .expect("peer mail inside the door's bounds"),
            )
            .expect("mail into the waited-on inbox");
        let (found, moved) = actor
            .look_again(waiting, Some(receipt), 24)
            .expect("the woken look");
        let found = found.expect("the delivery this wait was sleeping for");
        assert_eq!(found.reply.exit_code, 0, "{}", found.reply.stderr);
        assert!(
            found.reply.stdout.contains("the-wall-stands"),
            "the woken look answered something else: {}",
            found.reply.stdout
        );
        assert!(
            moved > unchanged,
            "a taken delivery did not move the ledger"
        );
        /* The same retry name now REPLAYS — the receipt was remembered in
         * the same transition as the delivery, so there is no window in
         * which the answer exists and the record of it does not. */
        let (replayed, after_replay) = actor
            .plan(a_command(
                &["check", "--wait", "--retry-request", "r-w"],
                25,
            ))
            .expect("the replay");
        assert_eq!(replayed.reply.exit_code, 0, "{}", replayed.reply.stderr);
        assert!(
            replayed.reply.stdout.contains("the-wall-stands"),
            "the replay answered something else: {}",
            replayed.reply.stdout
        );
        assert!(
            replayed.waiting.is_none(),
            "a replayed answer put the caller back to sleep"
        );
        assert_eq!(
            after_replay,
            moved + 1,
            "a replay re-proves the disk still agrees — exactly one revision"
        );
        actor.shutdown().expect("join waiting actor");
    }

    /// The timeout half of the wait road: the empty answer the first look
    /// already wrote is served as the receipt once the wait gives up, and
    /// the same retry name replays it.
    #[test]
    fn a_wait_that_times_out_serves_its_own_empty_answer() {
        let fixture = Fixture::new();
        let actor = start_with(
            &fixture,
            cutover(None, 10),
            TableFixture::holding(a_team()),
            Box::new(NoLauncher),
        );
        actor
            .plan(a_command(
                &["run-create", "--name", "nightly", "--retry-request", "r-1"],
                20,
            ))
            .expect("a run");
        let (asked, after_ask) = actor
            .plan(a_command(
                &["check", "--wait", "--retry-request", "r-t"],
                21,
            ))
            .expect("the first look");
        assert!(asked.waiting.is_some(), "an empty inbox leaves a wait");
        let empty_answer = asked.reply.stdout.clone();
        let (moved, revision) = actor
            .serve_receipt(Box::new(*asked.clone()), 22)
            .expect("the timeout files what the first look wrote");
        assert!(moved, "a named retry filed nothing");
        assert_eq!(revision, after_ask + 1);
        let (replayed, _) = actor
            .plan(a_command(
                &["check", "--wait", "--retry-request", "r-t"],
                23,
            ))
            .expect("the replay");
        assert_eq!(replayed.reply.exit_code, 0, "{}", replayed.reply.stderr);
        assert_eq!(
            replayed.reply.stdout, empty_answer,
            "the replay is the answer the wait actually gave"
        );
        /* And a decision with no receipt to file says so without writing. */
        let (bare, _) = actor
            .plan(a_command(&["run-list"], 24))
            .expect("a read with no retry name");
        assert_eq!(
            actor
                .serve_receipt(Box::new(*bare), 25)
                .expect("nothing to file"),
            (false, actor.view().expect("image").revision()),
        );
        actor.shutdown().expect("join timeout actor");
    }

    /// A release's end walks through the door with the screen the shell
    /// read — or without one, which is `release_unknown`: asked and not
    /// answered, the terminal left alone.
    #[test]
    fn a_release_settles_with_the_screen_it_read_or_says_unknown() {
        let fixture = Fixture::new();
        let shared = TableFixture::holding(a_team());
        let actor = start_with(
            &fixture,
            cutover(None, 10),
            Box::new((*shared).clone()),
            Box::new(AnsweringLauncher),
        );
        actor
            .plan(a_command(
                &["run-create", "--name", "nightly", "--retry-request", "r-1"],
                20,
            ))
            .expect("a run");
        let (started, _) = actor
            .plan(a_command(
                &[
                    "worker-start",
                    "--agent",
                    "claude",
                    "--retry-request",
                    "r-2",
                ],
                21,
            ))
            .expect("a worker in the ledger");
        assert_eq!(started.reply.exit_code, 0, "{}", started.reply.stderr);
        let worker_id = started
            .reply
            .stdout
            .split("\"workerId\":\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("a worker id in the start reply")
            .to_string();
        let request = EffectRequest::new(
            "main-ledger",
            digest(0x35),
            digest(0x45),
            digest(0xb5),
            digest(0xe5),
            HostEffectKind::Split,
        )
        .expect("an effect request");
        let (begun, _) = actor.prepare_effect(request, 22).expect("the reservation");
        let BeginEffect::Execute(permit) = begun else {
            panic!("a fresh effect executes, got {begun:?}");
        };
        let zerocode_core::agent_teams::Effect::Split {
            pane,
            from,
            direction,
            ..
        } = started.effect
        else {
            panic!("a worker start carries a split effect");
        };
        shared.with_team("team-1", &mut |team| {
            team.expect("the one team")
                .record_split(&pane, 7, &from, direction);
        });
        shared
            .tokens
            .lock()
            .unwrap()
            .insert(("team-1".to_string(), pane.clone()), capability_of(&pane));
        actor
            .settle_effect(
                permit,
                EffectSettlement::Applied {
                    result_digest: digest(0x95),
                    settled_at_ms: 23,
                },
            )
            .expect("the settlement");
        /* The release is PLANNED first — the verb is what moves the worker
         * into its pending state and asks for the capture; the door below is
         * only the settlement of what the shell then read. */
        let (releasing, before) = actor
            .plan(a_command(
                &[
                    "worker-release",
                    "--worker",
                    &worker_id,
                    "--retry-request",
                    "r-3",
                ],
                24,
            ))
            .expect("the release plan");
        assert_eq!(releasing.reply.exit_code, 0, "{}", releasing.reply.stderr);
        assert!(matches!(&releasing.effect,
            Effect::WorkerTerminal { seat, stop: None, incarnation: Some(_), .. }
                if seat.worker == worker_id));
        let (state, revision) = actor
            .worker_terminal_settled(releasing.effect, Some("the last screen".to_string()), 25)
            .expect("the release settles");
        assert_eq!(state, WorkerState::Released);
        assert_eq!(revision, before + 1);
        let image = actor.view().expect("the released image");
        let released = image
            .projection()
            .workers
            .iter()
            .find(|worker| worker.id == worker_id)
            .expect("the released worker's row");
        assert_eq!(released.state, WorkerState::Released);
        /* Asked again without a screen: `release_unknown` answers the state
         * it already reached rather than inventing a second retirement. */
        let (again, _) = actor
            .release_settled(worker_id, None, 25)
            .expect("the unknown arm");
        assert_eq!(again, WorkerState::Released);
        actor.shutdown().expect("join release actor");
    }

    /// An answer built after the effect — the release's own JSON — is
    /// remembered under the caller's retry name through its own door, and
    /// replays from there.
    #[test]
    fn an_answer_built_after_the_effect_is_remembered_and_replays() {
        let fixture = Fixture::new();
        let actor = start_with(
            &fixture,
            cutover(None, 10),
            TableFixture::holding(a_team()),
            Box::new(NoLauncher),
        );
        actor
            .plan(a_command(
                &["run-create", "--name", "nightly", "--retry-request", "r-1"],
                20,
            ))
            .expect("a run");
        /* A key only ever comes out of a decision this actor handed back —
         * the wait shape leaves one unfiled, which is exactly the state an
         * after-the-effect answer is in. */
        let (asked, after_ask) = actor
            .plan(a_command(
                &["check", "--wait", "--retry-request", "r-r"],
                21,
            ))
            .expect("a decision carrying an unfiled key");
        let key = asked.receipt.clone().expect("a named retry has a key");
        let said = "{\"workerId\":\"w-1\",\"state\":\"released\",\"archived\":true}\n";
        let revision = actor
            .remember_served(key, said, 22)
            .expect("the answer is remembered");
        assert_eq!(revision, after_ask + 1);
        let (replayed, _) = actor
            .plan(a_command(
                &["check", "--wait", "--retry-request", "r-r"],
                23,
            ))
            .expect("the replay");
        assert_eq!(replayed.reply.exit_code, 0, "{}", replayed.reply.stderr);
        assert_eq!(
            replayed.reply.stdout, said,
            "the replay is the answer that was remembered"
        );
        actor.shutdown().expect("join remembered actor");
    }
    #[test]
    fn scm_observation_retries_a_refused_sql_write_and_replays_after_restart() {
        let fixture = Fixture::new();
        let actor = start_with(
            &fixture,
            cutover(Some(a_seated_legacy()), 10),
            a_seated_table(),
            Box::new(NoLauncher),
        );
        actor.worker_seated("team-1", "%2", "/wt/scm", 11).unwrap();
        let connection = fixture.store.connection().unwrap();
        connection.execute_batch("CREATE TRIGGER fail_scm AFTER UPDATE OF revision ON orchestration_ledger_heads BEGIN SELECT RAISE(ABORT, 'scm write failure'); END;").unwrap();
        let send = |actor: &RuntimeActor, now| {
            actor.observation_once(
                None,
                "@worktree:/wt/scm".into(),
                "ci failed".into(),
                Some("scm:receipt".into()),
                now,
            )
        };
        assert_eq!(send(&actor, 12).unwrap_err(), RuntimeError::NotDurable);
        assert!(
            actor
                .view()
                .unwrap()
                .projection()
                .messages
                .iter()
                .all(|row| row.subject.as_str() != "scm:receipt")
        );
        connection.execute_batch("DROP TRIGGER fail_scm;").unwrap();
        assert!(send(&actor, 13).unwrap().0);
        actor.shutdown().unwrap();
        let again = start_with(
            &fixture,
            RuntimeBoot::Reopen,
            a_seated_table(),
            Box::new(NoLauncher),
        );
        assert!(send(&again, 14).unwrap().0);
        assert_eq!(
            again
                .view()
                .unwrap()
                .projection()
                .messages
                .iter()
                .filter(|row| row.subject.as_str() == "scm:receipt")
                .count(),
            1
        );
        again.shutdown().unwrap();
    }

    /// t-35823: a letter named to one run is filed there and nowhere else,
    /// and an empty run name is refused before anything is written.
    #[test]
    fn a_letter_named_to_one_run_is_filed_there_and_an_empty_name_is_refused() {
        let fixture = Fixture::new();
        let actor = start_with(
            &fixture,
            cutover(None, 10),
            TableFixture::holding(a_team()),
            Box::new(NoLauncher),
        );
        let mut runs = Vec::new();
        for (name, at) in [("first", 20), ("second", 21)] {
            let retry = format!("r-{name}");
            let (opened, _) = actor
                .plan(a_command(
                    &[
                        "run-create",
                        "--name",
                        name,
                        "--retry-request",
                        retry.as_str(),
                    ],
                    at,
                ))
                .expect("a run");
            let answer: serde_json::Value =
                serde_json::from_str(&opened.reply.stdout).expect("the run's answer is JSON");
            runs.push(answer["runId"].as_str().expect("a run id").to_string());
        }
        let (filed, _) = actor
            .observation_once(
                Some(runs[1].clone()),
                "pane:%9".into(),
                "was NOT pointed".into(),
                Some("pointer-held:m-scope".into()),
                30,
            )
            .expect("the letter is filed");
        assert!(filed);
        let homes: Vec<String> = actor
            .view()
            .expect("the rows")
            .projection()
            .messages
            .iter()
            .filter(|row| row.subject.as_str() == "pointer-held:m-scope")
            .map(|row| row.run.clone())
            .collect();
        assert_eq!(homes, vec![runs[1].clone()], "the letter left its run");
        assert_eq!(
            actor
                .observation_once(
                    Some(String::new()),
                    "pane:%9".into(),
                    "was NOT pointed".into(),
                    Some("pointer-held:m-scope".into()),
                    31,
                )
                .unwrap_err(),
            RuntimeError::InvalidInput
        );
        actor.shutdown().expect("join the actor");
    }
}
