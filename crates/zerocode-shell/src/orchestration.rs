//! The window's half of the orchestration ledger.
//!
//! [`zerocode_core::orchestration`] decides everything; the decisions live in
//! ONE place now — the [`RuntimeActor`] that owns the durable authority — and
//! this file does the three things the actor cannot do by itself: speak the
//! shim's answer shape, carry out the [`Effect`] a decision asked for against
//! the real host, and ring the window's own bell when the ledger moves.
//!
//! **Why it shares a road with the teams shim.** The ledger's verbs and tmux's
//! verbs arrive the same way and want the same answer shape: an argv from a
//! blocked CLI, and a stdout/stderr/exit it can print. So there is one door
//! ([`crate::agent_teams::run`]) that reads the verb and hands it to whichever
//! dialect owns it. The two vocabularies do not overlap, and
//! [`speaks_here`] settles the question against the one table that lists them.
//!
//! **Why the effects are not carried out in the actor.** A `worker-start`
//! becomes the same [`Effect::Split`] a `split-window` becomes, and the pane
//! is cut by the same host either way — but a spawn can take longer than the
//! gap between two verbs, and an actor that forked processes would stand
//! between every other pane and its ledger. So the actor RESERVES the effect
//! in its journal, this file walks it against the host through the split
//! lane, and the outcome is settled back through the actor's own door —
//! prepared, walked, settled, with a durable record at every step a crash
//! could interrupt.
//!
//! [`RuntimeActor`]: zerocode_orchestrator::runtime_actor::RuntimeActor

mod continue_gate;
pub(crate) mod coordinator_handover;
pub(crate) mod cost_book;
pub(crate) mod desk;
pub(crate) mod gate_book;
mod gate_meter;
mod gate_snapshot;
pub(crate) mod hand_in_keep;
pub(crate) mod inbox;
mod line_ends;
pub(crate) mod peer_room;
mod project_scope;
pub(crate) mod release_reap;
pub(crate) mod restart_census;
mod stall_cause;
pub(crate) mod step_effort;
mod summon_assign;
mod summon_choice;
mod summon_difficulty;
mod summon_model;
pub(crate) mod superseded;
pub(crate) mod wall_press;
mod writing_book;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use zerocode_core::agent::{Injected, agent_spec, prompt_injection};
use zerocode_core::agent_teams::{Effect, capture_reply};
use zerocode_core::launch::{LaunchOverride, join_command_line, launch_plan};
use zerocode_core::orchestration::{
    CONVERSATION_FILE_GONE, Decided, Launcher, Ledger, LedgerProjectionV1, NO_SESSION_RECORDED,
    PANE_ADDRESS_PREFIX, RESEAT_GRACE_MS, RESUME_UNSUPPORTED, RestCause, Restarted,
    SummonObservation, VERBS, WAIT_SECONDS, Worker, WorkerState, summon_arguments,
};
use zerocode_orchestrator::effect_journal::{
    BeginEffect, EffectPermit, EffectRequest, EffectSettlement, HostEffectFailure, HostEffectKind,
};
use zerocode_orchestrator::runtime_actor::{FederationAnswer, FederationCall};
use zerocode_orchestrator::runtime_actor::{
    MAX_RUNTIME_MAILBOX, PaneTable, PlanCommand, RuntimeActor, RuntimeBoot, RuntimeError,
    RuntimeImage,
};
use zerocode_orchestrator::workflow_store::WorkflowStore;

use crate::agent_teams::Host;
use crate::durable_split::{SplitEffectResult, SplitLeaseDraft, digest};
use crate::seat_triage::Triage;

/* ---- the ledger OUTLIVES the window ----------------------------------
 *
 * It used to die with the process, and that was the difference between an
 * orchestration and a session: the person had codex driving claude across
 * three panes, the window restarted, and the run, its tasks, its dispatches
 * and its mail were simply not there any more — a resumed coordinator asking
 * for any of them got `stale or unauthorized agent team`. Reported as the
 * thing it is: "아까 codex를 수동으로 내가 해서 오케스트레이션을 claude
 * 구현시켜서 돌앗짜나".
 *
 * The design already expected this. Lifecycle authority sits on the dispatch
 * and not on the worker precisely because "a terminal handle is routing
 * metadata that a restart replaces" — so a run survives a restart by
 * definition. The file this paragraph used to introduce has become the
 * store: the actor below owns it, and this window's copy of the rows lives
 * on the actor's thread rather than in a static anybody can lock. */

/// The overrides the actor's launcher reads at plan time.
///
/// A cell beside the actor because the actor's launcher is fixed at boot
/// while the person's launch settings are not: [`run`] writes the overrides
/// it was handed into the cell, and the launcher reads the cell at plan
/// time. The cell is its own lock, taken INSIDE the team-table lock by the
/// planning thread and never the other way around.
type LiveOverrides = Arc<Mutex<Vec<(String, LaunchOverride)>>>;

/// The revision this window last noted for the crash report
/// (`crash::note_ledger`), so each revision is noted once. Never the ledger
/// itself (t-81273): the actor lends its own ledger with every image, and a
/// cache holding that `Arc` would make every write the actor makes a
/// copy-on-write copy of the whole ledger. It lives beside the actor rather
/// than globally: a test or a restarted window can have the same revision
/// number while holding a different authority.
#[derive(Default)]
struct LedgerCache {
    noted: Option<u64>,
}

impl LedgerCache {
    /// The ledger an image carries — the actor's own, lent and not rebuilt
    /// (t-81273). The window used to rebuild a ledger of its own out of the
    /// image's export on every revision, and held it beside the actor's
    /// ledger and the export: three whole ledgers at rest for one ledger's
    /// worth of facts (34,343 letters on the person's machine, 2026-10-29).
    fn ledger(&mut self, image: &RuntimeImage) -> Arc<Ledger> {
        let ledger = Arc::clone(image.ledger());
        let revision = image.revision();
        if self.noted != Some(revision) {
            let workers = ledger
                .runs()
                .iter()
                .flat_map(|run| &run.workers)
                .filter(|worker| worker.state == WorkerState::Active)
                .count();
            let dispatches = ledger
                .runs()
                .iter()
                .map(|run| run.dispatches.len())
                .sum::<usize>();
            crate::crash::note_ledger(revision, workers as u64, dispatches as u64);
            self.noted = Some(revision);
        }
        ledger
    }
}

type LiveLedgerCache = Arc<Mutex<LedgerCache>>;

/// The pane incarnation one worker claimed on the last liveness probe.
///
/// A worker can be reseated without changing its id. A missing observation
/// from the old seat must not help the new seat reach the confirmation
/// threshold, so all three routing facts belong to the streak even though
/// only the worker id and first-missing stamp cross into the ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PaneIncarnation {
    team: String,
    pane: String,
    term: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MissingPaneStreak {
    incarnation: PaneIncarnation,
    since_ms: i64,
    confirmations: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct KnownPane {
    incarnation: PaneIncarnation,
    /// The pane actor observed while the team table still proved ownership.
    /// When present, it fences a recycled terminal number after that table is
    /// gone. Some agents have no actor identity; their cached term remains a
    /// weak probe suitable for reporting only, never automatic adoption.
    actor: Option<String>,
}

/// The two level-triggered facts one beat hands to the ledger.
///
/// `missing` stays present after confirmation so a refused actor write is
/// retried on the next beat; the ledger owns durable event de-duplication.
/// `seen` deliberately names every live pane observed on this beat, so a
/// restarted window can clear a missing stamp written by its predecessor.
#[derive(Debug, Default, PartialEq, Eq)]
struct PaneReconciliation {
    missing: Vec<(String, i64)>,
    seen: Vec<String>,
}

#[derive(Default)]
struct PaneReconciler {
    missing: std::collections::HashMap<String, MissingPaneStreak>,
    /// Last machine-addressable incarnation for each live ledger worker.
    /// Leader teardown drops its whole team table while child terminals may
    /// remain alive; retaining the term lets later beats ask the host instead
    /// of turning an absent routing row into a fictional death.
    known: std::collections::HashMap<String, KnownPane>,
}

/// The one runtime this window drives: the actor, the launcher's overrides
/// cell beside it, and the revision-keyed image cache every reader shares.
/// Named fields rather than a tuple, so a road reads `held.actor` and not a
/// position it has to look up.
struct RuntimeSeat {
    actor: Arc<RuntimeActor>,
    overrides: LiveOverrides,
    cache: LiveLedgerCache,
    board: std::sync::RwLock<Arc<BoardLedgerSnapshot>>,
    pane_reconciler: Mutex<PaneReconciler>,
    /// The same gauges the actor's launcher reads, for the beat's half of
    /// the quota-wall witness — read outside the actor, so the sweep asks
    /// the cache rather than the ledger for a number.
    usage: UsageSource,
    /// The silences this window put to Jev and the answers still waiting for
    /// what followed them (t-4538) — shared with the question asked off the
    /// beat, which writes its answer down when it arrives.
    stalls: Arc<Mutex<stall_cause::StallBook>>,
    /// The between-turn effort moves this window has judged, typed and not
    /// yet graded (t-5637) — shared with the question asked off the beat.
    moves: Arc<Mutex<step_effort::MoveBook>>,
}

type LiveRuntime = Arc<RuntimeSeat>;

/// The one runtime this window drives, and the overrides cell beside it.
///
/// A `static` for the same reason the team table is one: a run belongs to no
/// workspace and outlives no window. Set at boot by
/// [`open_behind_the_window`], and left empty in a window whose boot could not
/// stand the authority up — every road asks [`runtime`] and answers the boot's
/// own sentence when there is nothing behind it.
///
/// An `Arc` in a mutex rather than a `OnceLock`: production installs exactly
/// one and never looks back, and the tests — which share this process — get
/// to stand up a runtime of their own and put the old one away. The actor
/// inside is never handed out by value, so the single-owner discipline holds
/// wherever the handle travels.
fn runtime_cell() -> &'static Mutex<Option<LiveRuntime>> {
    static RUNTIME: OnceLock<Mutex<Option<LiveRuntime>>> = OnceLock::new();
    RUNTIME.get_or_init(|| Mutex::new(None))
}

/// What a verb, or a press on a chip, is told in a window whose runtime never
/// came up.
const NO_RUNTIME: &str = "orchestration is unavailable in this window — the runtime never started";

/// What the ledger actor is serving now (t-75646), for the hang watch: read
/// without asking the actor and without waiting on any lock — `None` when one
/// was held at this very moment.
pub(crate) fn actor_serving() -> Option<Option<zerocode_orchestrator::runtime_actor::Served>> {
    let cell = runtime_cell().try_lock().ok()?;
    cell.as_ref()
        .map_or(Some(None), |seat| seat.actor.serving().peek())
}

/// Whether the ledger is still being opened behind the window (t-221555).
///
/// The store of a long-lived machine takes about two seconds to open, and
/// while the setup hook stood on it the page could neither load nor paint. It
/// is opened on a thread of its own now, and who asks for it meanwhile waits
/// here. Nobody is told "there is no ledger" by a ledger that is only late:
/// that answer wakes a conversation a second time.
///
/// Open unless somebody shut it, so a window that never opens a ledger — and
/// every test — passes at once.
struct LedgerGate {
    opening: Mutex<bool>,
    opened: std::sync::Condvar,
}

impl LedgerGate {
    const fn new() -> Self {
        Self {
            opening: Mutex::new(false),
            opened: std::sync::Condvar::new(),
        }
    }

    fn shut(&self) {
        *self.opening.lock().unwrap_or_else(|held| held.into_inner()) = true;
    }

    fn open(&self) {
        *self.opening.lock().unwrap_or_else(|held| held.into_inner()) = false;
        self.opened.notify_all();
    }

    /// Whether the asker may read what the opening left: at once when nothing
    /// is being opened, after the wait when something is, and `false` for one
    /// that `may_wait` keeps out of the line.
    fn pass(&self, may_wait: bool) -> bool {
        let opening = self.opening.lock().unwrap_or_else(|held| held.into_inner());
        if !*opening {
            return true;
        }
        if !may_wait {
            return false;
        }
        drop(opening);
        // The async runtime's own threads ask too, and there are as many of
        // them as cores: one that waits hands its queue to another, or a few
        // early questions would hold back the commands the first paint needs.
        tokio::task::block_in_place(|| {
            let opening = self.opening.lock().unwrap_or_else(|held| held.into_inner());
            drop(
                self.opened
                    .wait_while(opening, |opening| *opening)
                    .unwrap_or_else(|held| held.into_inner()),
            );
        });
        true
    }
}

static LEDGER_GATE: LedgerGate = LedgerGate::new();

/// What the main thread is told while the ledger is being opened: it draws the
/// window and waits for nobody.
const STILL_OPENING: &str =
    "orchestration is not ready in this window yet: its ledger is still being opened";

/// Wait until the ledger is open or has said why it is not. `false` is the
/// main thread's answer while neither has happened.
///
/// The team table may be held while waiting here — the opening does not take
/// it before the gate is open — but nothing the opening itself needs may be.
fn ledger_opened() -> bool {
    let passed = LEDGER_GATE.pass(!crate::crumbs::is_main_thread());
    if !passed {
        crate::boot_timeline::step("ledger_asked_on_main_thread");
    }
    passed
}

/// [`ledger_opened`] for an async road that takes no request before then, so
/// nothing it holds while it answers one is held through the opening.
pub(crate) async fn ledger_opens() {
    let _ = tauri::async_runtime::spawn_blocking(ledger_opened).await;
}

/// The runtime, if this window has one — asked after the opening is over.
fn runtime() -> Option<LiveRuntime> {
    // The actor may be waiting for the team table: a thread that asks it with
    // the table held can wait for ever, and the ledger with it (2026-12-24).
    #[cfg(test)]
    assert!(
        !crate::agent_teams::table_is_held_by_current_thread(),
        "the ledger was asked with the team table held"
    );
    if !ledger_opened() {
        return None;
    }
    seated_runtime()
}

/// The runtime as it stands this moment, for a reader that takes "not yet" as
/// its answer.
fn seated_runtime() -> Option<LiveRuntime> {
    runtime_cell()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .clone()
}

/// Read one runtime image through the cache belonging to the same runtime.
/// `runtime()` has already cloned the handle and released its cell lock before
/// callers reach here, so this lock serializes only the short cache lookup.
///
/// The ledger handed back is the actor's own at the image's revision. Hold it
/// for the reading and no longer: an actor that writes while a reader still
/// holds its ledger copies the whole of it first (t-81273).
fn cached_ledger(held: &LiveRuntime, image: &RuntimeImage) -> Arc<Ledger> {
    held.cache
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .ledger(image)
}

/// The active assignment carried by one authenticated pane before a lifecycle
/// verb mutates it. Captured before `worker_done`, whose successful arrival
/// clears `Worker::dispatch` by design.
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct SeatAssignment {
    pub(crate) run_id: String,
    pub(crate) worker_id: String,
    pub(crate) task_id: String,
    pub(crate) dispatch_id: String,
    pub(crate) checkout: Option<String>,
    pub(crate) agent: String,
    pub(crate) auto_release: bool,
}

pub(crate) fn seat_assignment(team: &str, pane: &str) -> Option<SeatAssignment> {
    let held = runtime()?;
    let image = held.actor.view().ok()?;
    let ledger = cached_ledger(&held, &image);
    for run in ledger.runs() {
        if let Some(worker) = run.worker_in_pane(team, pane)
            && let Some(dispatch_id) = worker.dispatch.as_deref()
            && let Some(dispatch) = run.dispatch(dispatch_id)
        {
            return Some(SeatAssignment {
                run_id: run.id.clone(),
                worker_id: worker.id.clone(),
                task_id: dispatch.task.clone(),
                dispatch_id: dispatch.id.clone(),
                checkout: worker.checkout.clone(),
                agent: worker.agent.clone(),
                auto_release: worker.closes_pane_on_report(),
            });
        }
    }
    None
}

/// Which Run a coordinator seat's next verb lands in.
pub(crate) fn bound_run(team: &str, pane: &str, actor: Option<&str>) -> Option<String> {
    let held = runtime()?;
    let image = held.actor.view().ok()?;
    let ledger = cached_ledger(&held, &image);
    actor
        .and_then(|actor| ledger.bound_run(actor))
        .or_else(|| ledger.bound_run(&format!("{team}/{pane}")))
        .map(str::to_string)
}

/// One restore at a time: every road that seats a sleeper again, the
/// grace's expiry of the ones nothing seated, and the account switch's
/// rest → close → reseat (t-7538), which must not let either of the others
/// in between — a restore walking a worker the switch has just rested
/// would open a second pane on a conversation whose first process is still
/// alive, and the grace would end it outright.
static RESTORE_LINE: Mutex<()> = Mutex::new(());

/// Proof that the caller holds [`RESTORE_LINE`] — what the in-line reseat
/// asks for instead of taking the (non-reentrant) lock a second time.
pub(crate) struct RestoreLine<'a> {
    _held: std::sync::MutexGuard<'a, ()>,
}

/// Run `walk` holding the restore line.
pub(crate) fn in_restore_line<R>(walk: impl FnOnce(&RestoreLine<'_>) -> R) -> R {
    let line = RestoreLine {
        _held: RESTORE_LINE.lock().unwrap_or_else(|held| held.into_inner()),
    };
    walk(&line)
}

/// Restore every sleeping worker belonging to the run bound to this
/// coordinator leader, one at a time.
///
/// The renderer supplies only a terminal number to the native trigger. By the
/// time this function runs the backend has resolved that term to the current
/// team's leader and derived `actor` from the provider session; neither the
/// run nor a checkout path crosses the renderer boundary.
pub(crate) fn reseat_sleeping(
    host: &dyn Host,
    overrides: Vec<(String, LaunchOverride)>,
    leader_term: u32,
    actor: Option<&str>,
) -> usize {
    in_restore_line(|line| reseat_sleeping_in_line(line, host, overrides, leader_term, actor, None))
}

/// Seat ONE sleeping worker again, the caller already holding the restore
/// line — the account switch's reseat of the worker it rested, and no other
/// sleeper of the run (t-7538).
pub(crate) fn reseat_one_in_line(
    line: &RestoreLine<'_>,
    host: &dyn Host,
    overrides: Vec<(String, LaunchOverride)>,
    leader_term: u32,
    actor: Option<&str>,
    worker: &str,
) -> usize {
    reseat_sleeping_in_line(line, host, overrides, leader_term, actor, Some(worker))
}

fn reseat_sleeping_in_line(
    _line: &RestoreLine<'_>,
    host: &dyn Host,
    overrides: Vec<(String, LaunchOverride)>,
    leader_term: u32,
    actor: Option<&str>,
    only: Option<&str>,
) -> usize {
    if unavailable().is_some() {
        return 0;
    }
    let Some(held) = runtime() else { return 0 };
    *held
        .overrides
        .lock()
        .unwrap_or_else(|held| held.into_inner()) = overrides;
    let coordinator = {
        let teams = crate::agent_teams::teams();
        teams.iter().find_map(|(id, team)| {
            (team.leader_term == leader_term).then(|| (id.clone(), team.leader_pane.clone()))
        })
    };
    let Some((team, pane)) = coordinator else {
        return 0;
    };
    let image = match held.actor.view() {
        Ok(image) => image,
        Err(_) => return 0,
    };
    // A window on its way out cuts no pane (t-9091): its sleepers are the
    // next window's, whose coordinator will ask. The ledger refuses the
    // reseat itself; this is the road not walking up to that refusal.
    if image.said_goodbye() {
        return 0;
    }
    let ledger = cached_ledger(&held, &image);
    let seat = format!("{team}/{pane}");
    let Some(run_id) = actor
        .and_then(|actor| ledger.bound_run(actor))
        .or_else(|| ledger.bound_run(&seat))
        .map(str::to_string)
    else {
        return 0;
    };
    drop(ledger);
    drop(image);
    /* The coordinator is BACK, in this pane. A restart or a leader exit
     * vacated the run's seat; the window proving which leader pane returned
     * for which run is what fills it again — and only an empty chair is
     * taken, so a second copy of the same conversation restored beside the
     * first reads its own pane inbox until somebody types `run-takeover`
     * (t-2512). Asked before the walk below so the sleepers it seats are
     * adopted under the generation that seated them. */
    let Ok((moved, _)) = held.actor.coordinator_returned(
        &run_id,
        &team,
        &pane,
        actor.map(str::to_string),
        crate::now_epoch_ms(),
    ) else {
        return 0;
    };
    rang(moved);
    let image = match held.actor.view() {
        Ok(image) => image,
        Err(_) => return 0,
    };
    let ledger = cached_ledger(&held, &image);
    // A binding identifies the run; only its live seat may restore or end
    // its sleepers. A refused return must not reach either transition.
    let Some(run) = ledger
        .run(&run_id)
        .filter(|run| run.seat_is_coordinator(&seat) == Some(true))
    else {
        return 0;
    };
    // Sleeping rows, and orphans the window has CONFIRMED have no pane. Not
    // every orphan: a leader's exit leaves its children running in panes
    // that are still there, and cutting a second pane for an agent already
    // working is how one session becomes two. The proof of absence is the
    // reconciler's — five beats without the pane, written on the row by the
    // ledger as `pane_missing_since_ms` — and it is read here, at the
    // moment of the decision, off the ledger as it stands.
    let mut sleeping: Vec<(i64, String, String, Option<String>, bool)> = run
        .workers
        .iter()
        .filter(|worker| only.is_none_or(|only| worker.id == only))
        .filter(|worker| match worker.state {
            WorkerState::Sleeping => true,
            WorkerState::Orphaned => worker.pane_missing_since_ms.is_some(),
            _ => false,
        })
        .map(|worker| {
            (
                worker.started_ms,
                worker.id.clone(),
                worker.agent.clone(),
                worker.checkout.clone(),
                worker.taken_over,
            )
        })
        .collect();
    sleeping.sort_by_key(|(started, ..)| *started);
    drop(ledger);
    drop(image);
    let installed = installed_agent_ids();
    let mut restored = 0;
    for (_, worker, agent, checkout, _taken_over) in sleeping {
        /* Three roads end here without a pane being cut, each with its own
         * sentence for the task's record. An orphan whose pane the window
         * proved gone and whose row never learned a checkout has nowhere to
         * be seated — that is the row a leader's exit used to abandon on the
         * spot, and it is retired now, after the proof, not before. */
        /* A person's hand on a sleeper's pane no longer keeps the ledger
         * out (t-7812): the window never kept this tab to reopen. What still
         * does is the conversation already coming back in another pane, no
         * conversation at all, or an orphan the person may still be typing
         * in — `reseat_admission` asks all three, and holds the conversation
         * for this reseat until its pane answers for it. */
        // A close of its last pane whose program was not seen to leave
        // holds every restore of this worker until it has (t-7538, R3) —
        // asked before the admission, so a held worker takes no claim on its
        // conversation.
        if !exit_hold_lifted(&worker, &|witness| host.exit_seen(witness)) {
            continue;
        }
        let Some(_hold) = reseat_admission(host, &worker) else {
            continue;
        };
        let permanent = match &checkout {
            None => Some(
                "its pane is gone and no checkout was ever reported for it — nowhere to \
                 seat it again"
                    .to_string(),
            ),
            Some(checkout) if !Path::new(checkout).is_dir() => Some(format!(
                "the checkout this worker sat in is gone ({checkout})"
            )),
            Some(_) if !installed.contains(&agent) => {
                Some(format!("{agent} is not installed on this machine"))
            }
            Some(_) => None,
        };
        if let Some(reason) = permanent {
            if held
                .actor
                .finish_sleeping_reseat(&worker, reason, crate::now_epoch_ms())
                .is_ok()
            {
                rang(true);
            }
            continue;
        }
        // The same words a resumed pane's witness road carries (t-3058), by
        // the same policy (t-7812 E): nothing unless the goodbye cut its turn
        // or the commands under its pane (t-6428 ⑤) — or, for a worker an
        // account switch rested, the switch's own words in their place
        // (t-7538), out of the same note.
        let nudge = reseat_nudge(&worker, checkout.as_deref());
        let decided = match held.actor.prepare_worker_reseat(
            &run_id,
            &worker,
            &team,
            &pane,
            leader_term,
            &nudge,
        ) {
            Ok(Ok(decided)) => *decided,
            Ok(Err(_)) | Err(_) => continue,
        };
        let now_ms = crate::now_epoch_ms();
        let answered = carried(host, &held.actor, decided, (&team, &pane, ""), None, now_ms);
        if answered.exit_code == 0 {
            restored += 1;
            forget_switch_mark(&worker);
        } else {
            tell_reseat_refused_once(&worker, &answered.stderr);
        }
    }
    restored
}

/// The pane a reseat claims its conversation for before any pane exists
/// (t-7812): no terminal carries id 0, so a door told the conversation is
/// held here finds no tab to go to and opens nothing — the reseat's own tab
/// arrives with `term:worker`.
pub(crate) const RESEAT_CLAIM_TERM: u32 = 0;

/// The hold one sleeper's reseat keeps on its conversation, from before its
/// pane is cut until the pane answers for it (t-7812). Dropped at the end of
/// the reseat, whatever became of it.
pub(crate) struct ReseatHold {
    _claim: Option<crate::conversation_wake::WakeClaim<'static>>,
}

/// Whether this sleeper is the ledger's to reseat now, and the hold it is
/// reseated under (t-7812) — asked once per sleeper, before its pane is cut.
///
/// One conversation is one process, and a restart has two roads that can
/// bring it back: this reseat, and a door or restored tab resuming the same
/// conversation (`resume_session`), whose pane then seats the worker as its
/// witness. Both take the same claim ([`crate::conversation_wake::WAKES`]),
/// and the one that finds it taken — or finds a live pane already holding
/// the conversation — starts nothing: `None` here, `standing` there. Before
/// this, the reseat never asked, and a door that resumed a sleeper while its
/// reseat was cutting a pane put two processes on one transcript.
///
/// A sleeper whose conversation cannot come back is not reseated at all
/// ([`sleeper_unresumable`]): its agent started fresh is an empty
/// conversation where the work was, and one resumed into a file that is not
/// there dies a second later — what the run's coordinator must hear about is
/// the loss, once, now, with the dispatch id a `--retry-of` needs, rather
/// than find either. An orphan keeps the road it had: its process may still
/// be running, and the ledger has not lost it the way a restart loses a pane.
/// A taken-over orphan is not reseated at all, as before.
pub(crate) fn reseat_admission(host: &dyn Host, worker: &str) -> Option<ReseatHold> {
    let held = runtime()?;
    let image = held.actor.view().ok()?;
    let ledger = cached_ledger(&held, &image);
    let row = ledger.runs().iter().find_map(|run| run.worker(worker))?;
    let (agent, session, sleeping, persons) = (
        row.agent.clone(),
        row.session.clone(),
        row.state == WorkerState::Sleeping,
        row.taken_over,
    );
    drop(ledger);
    // A person's orphan stays where it stands: its pane may still be running
    // with the person in it (`worker_reseated` refuses it for that reason),
    // and a tab that never comes back is the grace's to end.
    if persons && !sleeping {
        return None;
    }
    if sleeping && let Some(why) = sleeper_unresumable(&agent, session.as_ref()) {
        sleeper_cannot_come_back(worker, why);
        return None;
    }
    let Some(session) = session else {
        return Some(ReseatHold { _claim: None });
    };
    let Some(wanted) = zerocode_core::conversation_key(&agent, &session) else {
        return Some(ReseatHold { _claim: None });
    };
    match crate::conversation_wake::WAKES.claim(wanted, RESEAT_CLAIM_TERM, |_| {
        host.conversation_standing(&agent, &session)
    }) {
        Ok(claim) => Some(ReseatHold {
            _claim: Some(claim),
        }),
        Err(holder) => {
            if let Some(root) = BLACKBOX.get() {
                crate::note_window_event(
                    root,
                    &format!(
                        "orchestration: sleeping worker {worker}'s conversation is already \
                         coming back in terminal {holder}; that pane seats it, not a second one"
                    ),
                );
            }
            None
        }
    }
}

/// Why a sleeper's recorded conversation cannot come back, when it cannot
/// (t-7812) — asked by both roads that bring a sleeper back, the ledger's
/// reseat and the door whose pane would be its witness, before either cuts a
/// pane: none was recorded ([`NO_SESSION_RECORDED`]), its agent has no
/// resume for it ([`RESUME_UNSUPPORTED`]), or its file is not on disk
/// ([`CONVERSATION_FILE_GONE`]). Each is a CLI that would not be the
/// conversation — an empty one, or one that dies at the missing file.
pub(crate) fn sleeper_unresumable(
    agent: &str,
    session: Option<&zerocode_core::ProviderSession>,
) -> Option<&'static str> {
    let Some(session) = session else {
        return Some(NO_SESSION_RECORDED);
    };
    let Some(kind) = zerocode_core::AgentKind::from_slug(agent)
        .filter(|kind| zerocode_core::resume_argv(*kind, session).is_some())
    else {
        return Some(RESUME_UNSUPPORTED);
    };
    zerocode_core::conversation_never_written(kind, session, crate::cmd::board::transcript_absent)
        .then_some(CONVERSATION_FILE_GONE)
}

/// A sleeper known not to be coming back ends now and its run hears why,
/// once (t-7812): the ledger's `sleeper_unrecoverable`, and the window's line
/// beside it. Nothing is started in its place.
pub(crate) fn sleeper_cannot_come_back(worker: &str, why: &str) {
    let Some(held) = runtime() else {
        return;
    };
    if held
        .actor
        .sleeper_unrecoverable(worker, why, crate::now_epoch_ms())
        .is_ok()
    {
        if let Some(root) = BLACKBOX.get() {
            crate::note_window_event(
                root,
                &format!(
                    "orchestration: sleeping worker {worker} cannot come back ({why}); nothing \
                     was started in its place and its attempt ended"
                ),
            );
        }
        rang(true);
    }
}

/// The words a reseated worker is told once its seat is durable (t-7812 E):
/// [`crate::restart_nudge_runtime::worker_nudge`], or nothing — an empty
/// continuation is delivered as no input at all ([`deliver_continuation`]).
/// Read, not spent: the goodbye's note is spent only by the wake that hands
/// these words to a seated pane, so a reseat that never gets that far leaves
/// them for the road that does (t-7812 R2).
pub(crate) fn reseat_nudge(worker: &str, checkout: Option<&str>) -> String {
    BLACKBOX
        .get()
        .and_then(|root| {
            crate::restart_nudge_runtime::worker_nudge(root, worker, checkout.map(Path::new))
        })
        .unwrap_or_default()
}

/// Deliver a restored worker's continuation, or nothing when it has none
/// (t-7812 E): an idle worker is not typed at, not even an empty line —
/// and one the goodbye saw at rest is written down at rest again
/// ([`resumed_at_rest`]), so its mail is pointed at like any pane's.
///
/// The goodbye's note is spent when the words reached the pane or their
/// delivery is unknown. A delivery known to have typed nothing keeps it.
pub(crate) fn deliver_continuation(
    host: &dyn Host,
    term: u32,
    words: &str,
    worker: &str,
) -> Option<zerocode_pty::DeliveryOutcome> {
    let idle = words.trim().is_empty();
    let delivered = if idle {
        Some(zerocode_pty::DeliveryOutcome::Delivered)
    } else {
        host.paste_continuation(term, words, worker)
    };
    if let Some(root) = BLACKBOX.get() {
        if idle {
            resumed_at_rest(root, term, worker);
        }
        if idle || delivered.is_none_or(zerocode_pty::DeliveryOutcome::pasted) {
            crate::restart_nudge_runtime::nudge_spent(root, worker);
        }
    }
    delivered
}

/// The panes a reseated worker's continuation is owed to and has not yet
/// been answered at (t-52566) — from before the worker's seat is durable,
/// the first moment the mail pointer can see the pane as the worker's,
/// until the continuation's own delivery answers.
///
/// A zo's `SessionStart` lands as the rest it is ([`pane_turns`]) while its
/// pane waits for its composer, a breath before the continuation begins the
/// turn it carries. The wake road keeps its words in its own table
/// ([`Host::wake_words_pending`]); the reseat kept none, and the pointer
/// read that rest: its line queued behind the continuation, took the line
/// inside the turn the continuation began, ran out its eight seconds against
/// the spinner and came back to the person as words they had lost
/// (2026-10-14, terms 11 and 14).
fn continuations_owed() -> &'static Mutex<std::collections::HashSet<u32>> {
    static OWED: OnceLock<Mutex<std::collections::HashSet<u32>>> = OnceLock::new();
    OWED.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// One reseat's hold on its pane for the continuation it owes (t-52566):
/// taken before the seat is durable, let go when the reseat's walk is done
/// with the pane, whichever way it ends. A worker owed no words holds
/// nothing: its pane is written down at rest, and its mail is pointed at
/// like any pane's.
struct ContinuationOwed(Option<u32>);

impl ContinuationOwed {
    fn hold(term: u32, words: &str) -> Self {
        if words.trim().is_empty() {
            return Self(None);
        }
        continuations_owed()
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .insert(term);
        Self(Some(term))
    }
}

impl Drop for ContinuationOwed {
    fn drop(&mut self) {
        if let Some(term) = self.0 {
            continuations_owed()
                .lock()
                .unwrap_or_else(|held| held.into_inner())
                .remove(&term);
        }
    }
}

fn continuation_status(
    outcome: Option<zerocode_pty::DeliveryOutcome>,
    idle: bool,
) -> (&'static str, Option<&'static str>) {
    use zerocode_pty::{DeliveryOutcome, ready::Refusal};
    match (idle, outcome) {
        (true, _) => ("idle", None),
        (false, Some(DeliveryOutcome::Delivered)) => ("submitted", None),
        (false, Some(DeliveryOutcome::TimedOut)) => ("not_typed", Some("not_ready")),
        (false, Some(DeliveryOutcome::Refused(why))) => ("not_typed", Some(why.token())),
        (
            false,
            Some(DeliveryOutcome::Unsubmitted(why @ (Refusal::NotTaken | Refusal::LaunchChanged))),
        ) => ("unknown", Some(why.token())),
        (false, Some(DeliveryOutcome::Unsubmitted(why))) => ("pasted", Some(why.token())),
        (false, None) => ("unknown", Some("delivery_unknown")),
    }
}

fn continuation_answer(
    mut reply: zerocode_core::agent_teams::Reply,
    outcome: Option<zerocode_pty::DeliveryOutcome>,
    idle: bool,
) -> zerocode_hookd::TeamAnswer {
    use zerocode_pty::DeliveryOutcome;
    let (status, reason) = continuation_status(outcome, idle);
    if let Ok(mut body) = serde_json::from_str::<serde_json::Value>(&reply.stdout)
        && let Some(object) = body.as_object_mut()
    {
        object.insert(
            "continuation".to_string(),
            serde_json::json!({
                "status": status,
                "pasted": if idle { Some(false) } else { outcome.map(DeliveryOutcome::pasted) },
                "reason": reason,
            }),
        );
        reply.stdout = format!("{body}\n");
    }
    if status == "unknown" {
        reply.stderr = "the continuation's delivery is unknown; observe the restored worker or confirm with a person before sending more input\n".to_string();
    }
    answer(reply)
}

/// A resumed pane the last goodbye saw at rest is at rest again (t-11548).
///
/// The turn map ([`pane_turns`]) is process memory, so a window that
/// restarts has heard nothing from any pane — and a vendor whose resume says
/// nothing before its next turn stayed unheard for as long as nobody gave it
/// one. Codex's `SessionStart` is no report at all (only Claude's and zo's
/// land, as the idle boundary they are — `session_boundary`), so mail for a
/// resumed Codex worker waited behind "the window has heard nothing from
/// this pane" until its coordinator replaced it: w-11242, 2026-09-28, five
/// minutes. The goodbye heard that pane's last turn end; the same
/// conversation resumed without words is at that same rest. So the wake
/// that seats it writes the goodbye's own reading back down — the one value
/// the turn map already has for it — and spends it.
///
/// Only a silence is filled: a pane already heard in THIS window keeps what
/// it said. Only rest: words owed start a turn, and that turn is theirs to
/// speak for ([`restart_census::Cut::rest`]); a rest a person's hand made is
/// kept as theirs. Nothing is typed here, and readiness is not decided here:
/// the pointer's own door waits for the composer to stand ([`Host::point`]).
pub(crate) fn resumed_at_rest(root: &Path, term: u32, key: &str) {
    let Some(rest) = restart_census::peek_cut(root, key).rest() else {
        return;
    };
    pane_turns()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .entry(term)
        .or_insert(rest);
    restart_census::spend_cut(root, key);
}

/// What a resumed coordinator's run stood at, as its wake is told it
/// (t-11537): the goodbye's word about the coordinator's own pane, and three
/// counts off the ledger — never a body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CoordinatorStanding {
    /// The run's address — the key the goodbye filed the coordinator under.
    pub(crate) address: String,
    /// What the goodbye read of the coordinator's pane.
    pub(crate) cut: restart_census::Cut,
    /// Workers still carrying a dispatch.
    pub(crate) workers: usize,
    /// Tasks dispatched and not yet reported.
    pub(crate) dispatched: usize,
    /// Mail waiting for the run that its seat did not write.
    pub(crate) unread: usize,
}

/// The run whose coordinator this conversation was when the window went,
/// if the goodbye wrote it down (t-11537).
///
/// A coordinator's tab is the person's conversation, so no worker row names
/// it; the run's seat does — its actor is the conversation's own identity
/// ([`zerocode_core::orchestration::receipt_actor`]), kept on the seat a
/// restart vacated. The goodbye's entry under the run's address is what says
/// this pane held that seat in the window before, and how its turn stood;
/// a run it wrote nothing for — no seat here, a pane asking the person, a
/// pane never heard — is not this wake's to speak for.
pub(crate) fn coordinator_awaiting(
    root: &Path,
    agent: &str,
    session: &zerocode_core::ProviderSession,
    folder: &Path,
) -> Option<CoordinatorStanding> {
    let actor = zerocode_core::orchestration::receipt_actor(agent, session.key, &session.id);
    let held = runtime()?;
    let image = held.actor.view().ok()?;
    let ledger = cached_ledger(&held, &image);
    // The project the conversation comes back in (t-65286): a run whose
    // project was stated elsewhere is not this pane's to be told about.
    let project = project_scope::folder_root(folder);
    ledger
        .runs()
        .iter()
        .filter(|run| !run.scope(project.as_deref()).holds())
        .filter_map(|run| {
            let seat = run
                .coordinator
                .as_ref()
                .filter(|seat| seated_as(Some(*seat), &actor))?;
            let address = run.address();
            let cut = restart_census::peek_cut(root, &address);
            cut.kept().then(|| {
                (
                    seat.since_ms,
                    CoordinatorStanding {
                        workers: run
                            .workers
                            .iter()
                            .filter(|worker| worker.state.reads_mail() && worker.dispatch.is_some())
                            .count(),
                        dispatched: run
                            .tasks
                            .iter()
                            .filter(|task| {
                                task.status == zerocode_core::orchestration::TaskStatus::Dispatched
                            })
                            .count(),
                        unread: run
                            .pointer_wanted(&address, Some(seat.seat.as_str()))
                            .unwrap_or(0),
                        address,
                        cut,
                    },
                )
            })
        })
        .max_by_key(|(since, _)| *since)
        .map(|(_, standing)| standing)
}

/// Write the conversation a reseated pane IS into the window's own pane
/// table, the moment its seat is durable (t-7812): a resume door that asks
/// before the agent's first report is then told the conversation stands in
/// this pane, rather than finding it free and starting a second process on
/// its transcript. The row's session is the resume argv's, by construction.
pub(crate) fn seed_reseated_session(host: &dyn Host, worker: &str, term: u32) {
    let Some(held) = runtime() else { return };
    let Ok(image) = held.actor.view() else { return };
    let ledger = cached_ledger(&held, &image);
    let session = ledger
        .runs()
        .iter()
        .find_map(|run| run.worker(worker))
        .and_then(|row| row.session.clone());
    drop(ledger);
    if let Some(session) = session {
        host.carry_session(term, &session);
    }
}

/// Whether the person has taken `worker`'s pane, as its row holds it now — a
/// row this window cannot read is answered as taken, so nothing of the
/// person's is moved on a guess (t-46882).
pub(crate) fn worker_taken_over_now(worker: &str) -> bool {
    let Some(held) = runtime() else { return true };
    let Ok(image) = held.actor.view() else {
        return true;
    };
    let ledger = cached_ledger(&held, &image);
    ledger
        .runs()
        .iter()
        .find_map(|run| run.worker(worker))
        .is_none_or(|row| row.taken_over)
}

/// The launch words the sleeper `worker` comes back with when the window's
/// own resume road reopens its conversation (t-7812 B): the model, effort and
/// peer name its row holds, the same words the ledger's reseat would have cut
/// the pane with ([`zerocode_core::orchestration::Ledger::sleeper_resume_tuning`]).
pub(crate) fn sleeper_launch_tuning(worker: &str) -> Result<Vec<String>, String> {
    let held = runtime().ok_or_else(|| "the orchestration ledger is not open".to_string())?;
    let image = held
        .actor
        .view()
        .map_err(|_| "the orchestration ledger could not be read".to_string())?;
    let ledger = cached_ledger(&held, &image);
    ledger.sleeper_resume_tuning(worker, &current_release, workers_refuse_prompts())
}

/// Whether the person had summoned workers refuse a permission prompt nobody
/// is watching (the harness card's 「소환한 Claude 워커가 허락을 물을 때」).
/// Off until they say otherwise, and read by every road that cuts a worker's
/// launch words: the fresh summons, the restart's reseat and the window's own
/// resume of a sleeper.
static WORKERS_REFUSE_PROMPTS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// What a person set, at boot and at each save.
pub(crate) fn set_workers_refuse_prompts(on: bool) {
    WORKERS_REFUSE_PROMPTS.store(on, std::sync::atomic::Ordering::SeqCst);
}

fn workers_refuse_prompts() -> bool {
    WORKERS_REFUSE_PROMPTS.load(std::sync::atomic::Ordering::SeqCst)
}

/// The model those words name for the sleeper `worker`, when they name one —
/// what the window shows on the pane its resume road opens (t-46882).
pub(crate) fn sleeper_launch_model(worker: &str) -> Option<String> {
    let held = runtime()?;
    let image = held.actor.view().ok()?;
    let ledger = cached_ledger(&held, &image);
    ledger.sleeper_resume_model(worker, &current_release)
}

/// The release that stands today for `model` in `agent`'s lineup, when the
/// classifier superseded it (t-46882) — the one question every road that
/// brings a ledger pane back asks of the catalog: the ledger's reseat (the
/// actor's launcher), a door's wake and the beat's turn-end pass. Peeked
/// off the lineup this window last read ([`crate::summon_lineup::snapshot`]),
/// never fetched; `None` before the first read, for a current model, and for
/// one the lineup does not list.
pub(crate) fn current_release(agent: &str, model: &str) -> Option<String> {
    crate::summon_lineup::current_release(&lineup_now(), agent, model)
}

/// Whether the window has read a lineup for `agent` at all — the difference
/// between "this release stands" and "nothing has said yet" that
/// [`current_release`] answers alike (t-46882).
pub(crate) fn lineup_held(agent: &str) -> bool {
    lineup_now().lineups.contains_key(agent)
}

/// The lineup the restore roads read: the window's own, or a private test
/// window's.
fn lineup_now() -> crate::summon_lineup::Snapshot {
    #[cfg(test)]
    if let Some(held) = private_lineup()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .clone()
    {
        return held;
    }
    crate::summon_lineup::snapshot()
}

/// The lineup a private test window holds in place of the window's own
/// read — set and cleared only under that window's exclusive turn, so no
/// other scenario's roads read it.
#[cfg(test)]
fn private_lineup() -> &'static Mutex<Option<crate::summon_lineup::Snapshot>> {
    static HELD: OnceLock<Mutex<Option<crate::summon_lineup::Snapshot>>> = OnceLock::new();
    HELD.get_or_init(Mutex::default)
}

/// Hold `lineup` for the private window in front, or forget the one held.
#[cfg(test)]
pub(crate) fn hold_lineup_for_tests(lineup: Option<crate::summon_lineup::Snapshot>) {
    *private_lineup()
        .lock()
        .unwrap_or_else(|held| held.into_inner()) = lineup;
}

/// Whether this conversation is a run's coordinator — a run's seat names it
/// (its actor is the conversation's own identity, kept on the seat a restart
/// vacated) — whatever the goodbye wrote of its turn (t-46882). The ledger
/// half of [`coordinator_awaiting`], without the goodbye's.
pub(crate) fn coordinates_a_run(agent: &str, session: &zerocode_core::ProviderSession) -> bool {
    let actor = zerocode_core::orchestration::receipt_actor(agent, session.key, &session.id);
    let Some(held) = runtime() else {
        return false;
    };
    let Ok(image) = held.actor.view() else {
        return false;
    };
    let ledger = cached_ledger(&held, &image);
    seats(&ledger, &actor)
}

/// Whether some run's coordinator seat names `actor` (t-76489): held, or
/// vacated by a restart and kept for whoever sits next. One reading for every
/// road that must not take a coordinator's conversation for a worker's.
fn seats(ledger: &Ledger, actor: &str) -> bool {
    ledger
        .runs()
        .iter()
        .any(|run| seated_as(run.coordinator.as_ref(), actor))
}

/// Whether `seat` is the chair `actor` — one conversation — holds.
fn seated_as(seat: Option<&zerocode_core::orchestration::CoordinatorSeat>, actor: &str) -> bool {
    seat.is_some_and(|seat| seat.actor.as_deref() == Some(actor))
}

/* ---- the account switch's half of the ledger (t-7538) ------------------ */

/// What the account-switch road leaves for the restore of the worker it
/// rested (t-7538), read by every restore of that worker in this window
/// until one lands.
#[derive(Debug, Clone)]
pub(crate) struct SwitchMark {
    /// The switch's own key, mixed into the reseat's effect identity. The
    /// restore journal allows one reseat per worker per window incarnation
    /// — right for a restart, which happens once — and a worker the window
    /// restored this morning and a switch moves this afternoon would meet
    /// that morning's operation as "already carried out" and be left
    /// asleep with its pane closed. One switch, one operation; the same
    /// switch retried reconciles the same one.
    pub(crate) occasion: String,
}

/// An account switch rested `worker` (t-7538): the words its next wake is
/// told in place of the restart's go into the goodbye's note, where both
/// roads that bring a sleeper back read them ([`reseat_nudge`] and the
/// door's `wake_conversation`) and spend them once they may have reached a
/// pane — and a window that restarts before that carries them on, like any
/// word a sleeper is still owed. A worker moved between turns is owed no
/// words (t-46106): its turn had ended, and the note says so instead, so
/// its resumed pane is at the same rest and its mail is pointed at as
/// before. The switch's key marks this window's reseat of it.
pub(crate) fn switch_rested(worker: &str, words: Option<String>, occasion: &str) {
    if let Some(root) = BLACKBOX.get() {
        restart_census::leave_switch_words(root, worker, words);
    }
    leave_switch_mark(
        worker,
        SwitchMark {
            occasion: occasion.to_string(),
        },
    );
}

fn switch_marks() -> &'static Mutex<std::collections::HashMap<String, SwitchMark>> {
    static HELD: std::sync::OnceLock<Mutex<std::collections::HashMap<String, SwitchMark>>> =
        std::sync::OnceLock::new();
    HELD.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

pub(crate) fn leave_switch_mark(worker: &str, mark: SwitchMark) {
    switch_marks()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .insert(worker.to_string(), mark);
}

fn switch_mark(worker: &str) -> Option<SwitchMark> {
    switch_marks()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .get(worker)
        .cloned()
}

pub(crate) fn forget_switch_mark(worker: &str) {
    switch_marks()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .remove(worker);
}

/* ---- a closed pane whose program was not seen to leave (t-7538, R3) ----- */

/// The ledger the holds are read from (t-7538, astra R3-1): `Ok(None)` is a
/// window with no durable ledger at all — nothing on its disk can hold a
/// conversation — and `Err` is one that has a ledger it cannot read now: a
/// boot that stood down beside it, or a runtime whose image did not answer.
/// The two are never the same answer: a hold nobody could read is not a hold
/// that is not there.
fn holds_ledger() -> Result<Option<(LiveRuntime, Arc<Ledger>)>, String> {
    let Some(held) = runtime() else {
        return ledger_left_unread().map_or(Ok(None), Err);
    };
    let image = held
        .actor
        .view()
        .map_err(|why| format!("the ledger did not answer ({why})"))?;
    let ledger = cached_ledger(&held, &image);
    Ok(Some((held, ledger)))
}

/// Whether a road may open `worker`'s conversation again: yes when its row
/// holds no program a switch's close has not seen leave, or when `seen` says
/// that program is gone now — which the ledger is told, and the hold goes.
/// A program still there, a ledger that cannot be read, or one that will
/// not write the lift, answers no, and the next look asks again. Every road
/// that brings a sleeper back asks here first — the ledger's reseat with its
/// host, a door with its window — and the ledger itself refuses the seat and
/// the grace while the hold stands.
pub(crate) fn exit_hold_lifted(
    worker: &str,
    seen: &dyn Fn(&crate::agent_teams::ExitWitness) -> bool,
) -> bool {
    let (held, ledger) = match holds_ledger() {
        Ok(Some(read)) => read,
        Ok(None) => return true,
        Err(_) => return false,
    };
    let Some(witness) = ledger
        .runs()
        .iter()
        .find_map(|run| run.worker(worker))
        .and_then(|row| row.exit_unconfirmed.clone())
    else {
        return true;
    };
    if !seen(&witness) {
        return false;
    }
    match held
        .actor
        .worker_exit_seen(worker, witness, crate::now_epoch_ms())
    {
        Ok((moved, _)) => {
            rang(moved);
            if let Some(root) = BLACKBOX.get() {
                crate::note_window_event(
                    root,
                    &format!(
                        "orchestration: worker {worker}'s last pane's program has left; its \
                         conversation may be opened again"
                    ),
                );
            }
            true
        }
        Err(_) => false,
    }
}

/// The worker whose conversation `agent`'s `session_id` is and whose last
/// program is not seen gone yet, if any — asked by a door before it opens
/// that conversation, whether or not it would seat the worker (t-7538,
/// astra R3): a second process on one transcript is the same fault from
/// every door. Answers `Ok(None)` once `seen` lifts every such hold, and
/// for a window with no durable ledger at all.
///
/// A ledger this window cannot read answers `Err` with why (astra R3-1):
/// the door opens nothing — no launch built, no process, no words — and a
/// look once the ledger reads again asks the same question.
pub(crate) fn held_by_an_unseen_exit(
    agent: &str,
    session_id: &str,
    seen: &dyn Fn(&crate::agent_teams::ExitWitness) -> bool,
) -> Result<Option<String>, String> {
    let Some((_, ledger)) = holds_ledger()? else {
        return Ok(None);
    };
    let holding: Vec<String> = ledger
        .runs()
        .iter()
        .flat_map(|run| run.workers.iter())
        .filter(|worker| {
            worker.exit_unconfirmed.is_some()
                && worker.agent == agent
                && worker
                    .session
                    .as_ref()
                    .is_some_and(|session| session.id == session_id)
        })
        .map(|worker| worker.id.clone())
        .collect();
    Ok(holding
        .into_iter()
        .find(|worker| !exit_hold_lifted(worker, seen)))
}

/// One live Claude worker in its own seat, with the terminal its seat
/// resolves to — the list both of an account switch's moves are read from
/// (t-46106): the walled workers ([`walled_claude_workers`]) and the ones
/// that follow the default to another account. A worker the person took
/// over is on it, and says so: a switch counts it and never moves it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct ClaudeWorkerSeat {
    pub(crate) run: String,
    pub(crate) worker: String,
    pub(crate) team: String,
    pub(crate) pane: String,
    pub(crate) term: u32,
    /// The open attempt it carries — `None` for a worker between attempts,
    /// which no switch can move: its conversation belongs to no dispatch.
    pub(crate) dispatch: Option<String>,
    pub(crate) generation: Option<u32>,
    pub(crate) checkout: Option<String>,
    /// The model the row says the worker runs — the summons' word, or the
    /// pane's own once observed.
    pub(crate) model: Option<String>,
    pub(crate) taken_over: bool,
}

/// Every [`ClaudeWorkerSeat`] right now that `keep` keeps — asked with the
/// run and the row it was read off. Empty for a window with no durable
/// runtime.
fn claude_worker_seats(
    mut keep: impl FnMut(&zerocode_core::orchestration::Run, &Worker, &ClaudeWorkerSeat) -> bool,
) -> Vec<ClaudeWorkerSeat> {
    let Some(held) = runtime() else {
        return Vec::new();
    };
    let Ok(image) = held.actor.view() else {
        return Vec::new();
    };
    let ledger = cached_ledger(&held, &image);
    let teams = crate::agent_teams::teams();
    let seats = index_team_seats(&teams);
    drop(teams);
    let mut kept = Vec::new();
    for run in ledger.runs() {
        for worker in &run.workers {
            if worker.agent != zerocode_core::AgentKind::Claude.slug()
                || !worker.state.is_live()
                || !worker.state.may_occupy_pane()
            {
                continue;
            }
            if run
                .worker_in_pane(&worker.team, &worker.pane)
                .is_none_or(|current| current.id != worker.id)
            {
                continue;
            }
            let dispatch = worker
                .dispatch
                .as_deref()
                .and_then(|id| run.dispatch(id))
                .filter(|dispatch| dispatch.is_open())
                .map(|dispatch| dispatch.id.clone());
            let Some(term) = seats
                .get(worker.team.as_str())
                .and_then(|team| team.get(worker.pane.as_str()))
                .copied()
            else {
                continue;
            };
            let seat = ClaudeWorkerSeat {
                run: run.id.clone(),
                worker: worker.id.clone(),
                team: worker.team.clone(),
                pane: worker.pane.clone(),
                term,
                dispatch,
                generation: run.coordinator_live().map(|seat| seat.generation),
                checkout: worker.checkout.clone(),
                model: worker.model.clone(),
                taken_over: worker.taken_over,
            };
            if keep(run, worker, &seat) {
                kept.push(seat);
            }
        }
    }
    kept
}

/// Every live Claude worker in its own seat right now (t-46106): the census
/// an account switch reads its followers off.
pub(crate) fn claude_workers_seated() -> Vec<ClaudeWorkerSeat> {
    claude_worker_seats(|_, _, _| true)
}

/// Every walled Claude worker right now — as the ledger holds it (its own
/// seat, an open attempt, its newest `quota_walled` row still standing, not
/// the person's) AND as the window sees it now (its pane quiet, its own words
/// at the wall, its account's number at the wall). The switch's wall road
/// moves these and nothing else. Empty for a window with no durable runtime.
///
/// A standing row is where the list starts, not what it ends on (astra
/// R2): the row says the two witnesses met ONCE, and a worker that went
/// back to work after it keeps the row until the wall's time runs out.
/// So each is asked the stall sweep's own two questions again, now — the
/// pane quiet ([`Host::quiet_since`]), its words at the wall
/// ([`Host::quota_wall_marker`]), the gauge of the account the pane runs
/// as at the wall ([`quota_wall_witness`]) — and a worker that no longer
/// answers both is not on the list, nor a trigger for the default. The
/// rest itself asks once more, at the fence ([`rest_worker_for_switch`]).
///
/// [`quota_wall_witness`]: zerocode_core::orchestration::quota_wall_witness
pub(crate) fn walled_claude_workers(host: &dyn Host, now_ms: i64) -> Vec<ClaudeWorkerSeat> {
    let Some(held) = runtime() else {
        return Vec::new();
    };
    let usage = &held.usage;
    claude_worker_seats(|run, worker, seat| {
        !seat.taken_over
            && seat.dispatch.as_deref().is_some_and(|dispatch| {
                zerocode_core::orchestration::newest_wall(run, dispatch)
                    .is_some_and(|wall| wall.stands(now_ms))
            })
            && wall_seen_now(host, usage, worker, seat.term, now_ms)
    })
}

/// Whether the window sees `worker`'s wall NOW, by the stall sweep's own
/// two questions asked again: its pane quiet, its words at the wall, and
/// the gauge of the account the pane runs as at the wall.
fn wall_seen_now(
    host: &dyn Host,
    usage: &UsageSource,
    worker: &zerocode_core::orchestration::Worker,
    term: u32,
    now_ms: i64,
) -> bool {
    if host.quiet_since(term, worker.started_ms, now_ms).is_none() {
        return false;
    }
    let Some(marker) = host.quota_wall_marker(term, &worker.agent) else {
        return false;
    };
    let pane = host.pane_login(term);
    let headroom =
        usage_headroom_of_account(usage, &worker.agent, worker.model.as_deref(), pane.as_ref());
    zerocode_core::orchestration::quota_wall_witness(
        &worker.id,
        Some(marker),
        headroom.as_ref(),
        now_ms,
    )
    .is_some()
}

/// Put one walled worker to sleep so its pane may close without settling
/// it (t-7538) — and only while its wall stands NOW and its approval still
/// stands (astra R2). A worker that follows its default to another account
/// (t-46106) is put to sleep only while its pane is between turns NOW, read
/// at the same fence through [`Host::with_between_turns_observation`]: a
/// pane that took its next prompt, or holds a person's words, stays exactly
/// where it is, and its move waits for the next end of a turn.
///
/// A `quota_walled` row says the two witnesses met once; a worker that
/// went back to work after it keeps that row until the wall's time runs
/// out. So the ledger checks the approval against the row (the attempt,
/// the coordinator generation, the conversation, the standing row) and
/// then, holding the pane's incarnation, meets this call at the fence
/// ([`RuntimeActor::worker_rested_for_switch_fenced`]), where the window's
/// CURRENT observation is asked through the same door the handover's
/// settlement asks ([`Host::with_quota_wall_observation`], then
/// [`quota_wall_witness`] against the reading of the login the pane was
/// launched as): the pane quiet, its own words at the wall, the number at
/// the wall at the moment of use. `approved` is asked there too — the mode
/// and the logins the yes was given under — before any usage lock is taken.
/// Anything less, and the worker stays exactly where it is. The pane's model
/// and effort, and the program running in it, ride in the same transition
/// (astra R5, R3).
///
/// [`quota_wall_witness`]: zerocode_core::orchestration::quota_wall_witness
pub(crate) fn rest_worker_for_switch(
    host: &dyn Host,
    rest: &zerocode_core::orchestration::SwitchRest,
    pane_login: &crate::agent_teams::PaneLogin,
    approved: &dyn Fn() -> Result<(), String>,
    time_of_use: &dyn Fn() -> i64,
    now_ms: i64,
) -> Result<(), String> {
    if let Some(why) = unavailable() {
        return Err(why);
    }
    let held = runtime().ok_or_else(|| "이 창에는 열린 원장이 없습니다".to_string())?;
    let (team, pane, agent, started_ms) = {
        let image = held
            .actor
            .view()
            .map_err(|why| format!("원장을 읽지 못했습니다: {why:?}"))?;
        let ledger = cached_ledger(&held, &image);
        // The ledger's own words for a refusal, before the fence is asked.
        ledger.may_rest_for_account_switch(rest, now_ms)?;
        let row = ledger
            .runs()
            .iter()
            .find_map(|run| run.worker(&rest.worker))
            .ok_or_else(|| format!("unknown worker: {}", rest.worker))?;
        (
            row.team.clone(),
            row.pane.clone(),
            row.agent.clone(),
            row.started_ms,
        )
    };
    let term = crate::agent_teams::teams()
        .get(&team)
        .and_then(|held| held.term_of(&pane))
        .ok_or_else(|| format!("worker {}'s pane is not in this window", rest.worker))?;
    let capability = crate::agent_teams::current_pane_capability(&team, &pane)
        .ok_or_else(|| format!("worker {}'s pane holds no capability", rest.worker))?;
    let witnessed = std::cell::Cell::new(false);
    let withdrawn = std::cell::RefCell::new(None);
    let rested = held.actor.worker_rested_for_switch_fenced(
        rest.clone(),
        (team, pane),
        term,
        capability,
        now_ms,
        |commit| match rest.cause {
            RestCause::Walled => {
                host.with_quota_wall_observation(term, started_ms, &agent, &mut |marker| {
                    if let Err(why) = approved() {
                        withdrawn.replace(Some(why));
                        return;
                    }
                    with_usage_headroom_of_account(
                        &held.usage,
                        &agent,
                        Some(rest.model.as_str()),
                        Some(pane_login),
                        |headroom| {
                            let at_ms = time_of_use();
                            if zerocode_core::orchestration::quota_wall_witness(
                                &rest.worker,
                                Some(marker),
                                headroom.as_ref(),
                                at_ms,
                            )
                            .is_some()
                            {
                                witnessed.set(true);
                                commit(at_ms);
                            }
                        },
                    );
                });
            }
            RestCause::Follows => host.with_between_turns_observation(term, &mut || {
                if let Err(why) = approved() {
                    withdrawn.replace(Some(why));
                    return;
                }
                witnessed.set(true);
                commit(time_of_use());
            }),
        },
    );
    if rested.is_err()
        && let Some(why) = withdrawn.into_inner()
    {
        return Err(why);
    }
    match rested {
        Ok(_) => Ok(()),
        Err(_) if !witnessed.get() => Err(match rest.cause {
            RestCause::Walled => format!(
                "worker {} is not at its wall now — its pane went back to work, or its words \
                 or its account's number no longer say so — not moved",
                rest.worker
            ),
            RestCause::Follows => format!(
                "worker {} {NOT_BETWEEN_TURNS} — its pane took its next turn, or a person's \
                 words wait on its line — not moved yet",
                rest.worker
            ),
        }),
        Err(why) => Err(format!(
            "원장이 {}의 쉼을 거절했습니다: {why:?}",
            rest.worker
        )),
    }
}

/// What a following worker's refused rest says when the window did not see
/// its pane between turns at the fence (t-46106) — the one refusal that
/// leaves the move owed for the pane's next turn end rather than given up.
pub(crate) const NOT_BETWEEN_TURNS: &str = "is not between turns now";

/// Everything the switch must know holds BEFORE it touches a pane
/// (t-7538, astra B2): the ledger would rest this worker on this approval
/// (its own guard, read off the image, in its own words), and the restore
/// road that seats it again would take it — the run's coordinator sits in
/// the worker's team's leader pane, the checkout is still there, the agent
/// is still installed. Anything else is found out after the old pane is
/// gone, when the only road left is the grace's.
pub(crate) fn switch_move_ready(
    rest: &zerocode_core::orchestration::SwitchRest,
    now_ms: i64,
) -> Result<(), String> {
    if let Some(why) = unavailable() {
        return Err(why);
    }
    let worker = rest.worker.as_str();
    let held = runtime().ok_or_else(|| "이 창에는 열린 원장이 없습니다".to_string())?;
    let image = held
        .actor
        .view()
        .map_err(|why| format!("원장을 읽지 못했습니다: {why:?}"))?;
    let ledger = cached_ledger(&held, &image);
    ledger.may_rest_for_account_switch(rest, now_ms)?;
    let (run, row) = ledger
        .runs()
        .iter()
        .find_map(|run| run.worker(worker).map(|row| (run, row)))
        .ok_or_else(|| format!("unknown worker: {worker}"))?;
    let leader_pane = crate::agent_teams::teams()
        .get(&row.team)
        .map(|team| team.leader_pane.clone())
        .ok_or_else(|| format!("worker {worker}'s team has no leader pane in this window"))?;
    if run.seat_is_coordinator(&format!("{}/{leader_pane}", row.team)) != Some(true) {
        return Err(format!(
            "run {}'s coordinator does not sit in worker {worker}'s team, so nothing here \
             could seat it again",
            run.id
        ));
    }
    let checkout = row.checkout.as_deref().unwrap_or_default();
    if !Path::new(checkout).is_dir() {
        return Err(format!("worker {worker}'s checkout is gone"));
    }
    if !installed_agent_ids().contains(&row.agent) {
        return Err(format!("{} is not installed on this machine", row.agent));
    }
    Ok(())
}

/// The agents this machine can run — what a restore and a pane move ask
/// before they cut a pane for one. A test window has no PATH of its own to
/// speak for: the fixtures seat claude and codex workers, and a clean CI
/// runner has neither CLI installed, so a verdict read off the machine made
/// thirty tests pass on a developer's Mac and fail on the runner (t-20432).
/// Under test every registered agent is installed; the verdict itself is
/// `agent_presence`'s, tested in `zerocode-core`.
fn installed_agent_ids() -> std::collections::HashSet<String> {
    #[cfg(test)]
    {
        zerocode_core::AGENT_SPECS
            .iter()
            .map(|spec| spec.id.to_string())
            .collect()
    }
    #[cfg(not(test))]
    {
        crate::detected_agents(false)
            .into_iter()
            .filter(|agent| agent.installed)
            .map(|agent| agent.id.to_string())
            .collect()
    }
}

/// The receipt for one account move, in the ledger's own voice. Answers
/// whether a row was written (the same key again writes none).
pub(crate) fn record_account_switch(
    receipt: zerocode_core::orchestration::AccountSwitchReceipt,
    now_ms: i64,
) -> Result<bool, String> {
    if let Some(why) = unavailable() {
        return Err(why);
    }
    let held = runtime().ok_or_else(|| "이 창에는 열린 원장이 없습니다".to_string())?;
    held.actor
        .account_switched(receipt, now_ms)
        .map(|(moved, _)| moved)
        .map_err(|why| format!("원장이 전환 영수증을 거절했습니다: {why:?}"))
}

/// The receipt for one gate judgment, in the ledger's own voice (t-26583).
/// Answers whether a row was written (the same key again writes none).
pub(crate) fn record_gate_judgement(
    receipt: zerocode_core::orchestration::GateReceipt,
    now_ms: i64,
) -> Result<bool, String> {
    if let Some(why) = unavailable() {
        return Err(why);
    }
    let held = runtime().ok_or_else(|| "이 창에는 열린 원장이 없습니다".to_string())?;
    held.actor
        .gate_judged(receipt, now_ms)
        .map(|(moved, _)| moved)
        .map_err(|why| format!("원장이 판정 영수증을 거절했습니다: {why:?}"))
}

/// One worker as the ledger holds it now, with the terminal its seat
/// resolves to (when it does) — what the switch road compares its plan
/// and its journal with: the seat, the state, the attempt and the
/// conversation (a later seat of the same worker on another attempt or in
/// another conversation is not this switch's move, astra R4), the model
/// word the row carries, and its run's coordinator generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkerNow {
    pub(crate) team: String,
    pub(crate) pane: String,
    pub(crate) term: Option<u32>,
    pub(crate) state: WorkerState,
    pub(crate) dispatch: Option<String>,
    pub(crate) session: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) generation: Option<u32>,
}

pub(crate) fn worker_now(worker_id: &str) -> Option<WorkerNow> {
    let held = runtime()?;
    let image = held.actor.view().ok()?;
    let ledger = cached_ledger(&held, &image);
    let teams = crate::agent_teams::teams();
    let seats = index_team_seats(&teams);
    drop(teams);
    ledger.runs().iter().find_map(|run| {
        let worker = run.worker(worker_id)?;
        Some(WorkerNow {
            term: seats
                .get(worker.team.as_str())
                .and_then(|team| team.get(worker.pane.as_str()))
                .copied(),
            team: worker.team.clone(),
            pane: worker.pane.clone(),
            state: worker.state,
            dispatch: worker.dispatch.clone(),
            session: worker.session.as_ref().map(|held| held.id.clone()),
            model: worker.model.clone(),
            effort: worker.effort.clone(),
            generation: run.coordinator_live().map(|seat| seat.generation),
        })
    })
}

/// The leader terminal of one team, for the restore road.
pub(crate) fn leader_term_of_team(team: &str) -> Option<u32> {
    crate::agent_teams::teams()
        .get(team)
        .map(|held| held.leader_term)
}

/// Renderer-safe view of current orchestration state. Message bodies, task
/// specs, capabilities and receipts deliberately stay behind the native
/// boundary; this report exists for status/ownership observability, not audit
/// transcript export.
/// The agent the ledger seated in a checkout and has not let go of.
///
/// Asked by the window when a workspace comes back with nothing stored for it.
/// A worker's tab is the ledger's to persist, never the pane layout's
/// (`persistPaneLayouts` skips `ledgerManaged`), so a checkout cut for a Codex
/// worker restores as an EMPTY workspace — and an empty workspace opened the
/// default agent, which is how a Codex worktree came back wearing Claude after
/// a restart. The ledger still knows who is coming back. A sleeping OR orphaned
/// seat wins over all history because both reserve the checkout against a
/// generic launch: a sleeper will be restored, while an orphan may still be
/// running there and must not be given a second owner. Among seats with the
/// same reservation state, the newest wins when a checkout was handed on.
///
/// A worker the ledger released is nobody's seat (t-19779). A restart puts a
/// worker whose attempt still stands to sleep rather than releasing it, so a
/// released row is one the ledger is finished with — its work handed in, or its
/// attempt ended and its coordinator told — and a checkout with no other seat
/// answers nothing, which leaves the window to open what the person chose for a
/// new workspace. This used to answer the released worker's agent, and the
/// window launched that agent again on every visit: five finished workers'
/// checkouts each held an empty Claude a few minutes after their last turn, and
/// the reclaimer waited on it with the checkout and its build output.
#[derive(Clone, serde::Serialize)]
pub(crate) struct LastAgentInCheckout {
    agent: String,
    /// The established wire spelling for "reserved by the ledger". It also
    /// covers every still-summoned worker without a seat; renderer callers
    /// withhold a generic launch while the ledger still owns that checkout.
    sleeping: bool,
    /// A current seat, read on the existing asynchronous restore road.
    term: Option<u32>,
}

pub(crate) fn last_agent_in_checkout(checkout: &str) -> Option<LastAgentInCheckout> {
    let wanted = checkout.trim_end_matches('/');
    let held = runtime()?;
    let image = held.actor.view().ok()?;
    let ledger = cached_ledger(&held, &image);
    let teams = crate::agent_teams::teams();
    let seats = index_team_seats(&teams);
    drop(teams);
    ledger
        .runs()
        .iter()
        .flat_map(|run| run.workers.iter().map(move |worker| (run, worker)))
        .filter(|(_, worker)| worker.state.still_summoned())
        .filter(|(_, worker)| {
            worker
                .checkout
                .as_deref()
                .map(|at| at.trim_end_matches('/'))
                == Some(wanted)
        })
        .max_by_key(|(_, worker)| {
            (
                matches!(worker.state, WorkerState::Sleeping | WorkerState::Orphaned),
                worker.started_ms,
            )
        })
        .map(|(run, worker)| {
            let term = seats
                .get(&worker.team)
                .and_then(|team| team.get(&worker.pane))
                .copied()
                .filter(|_| {
                    run.worker_in_pane(&worker.team, &worker.pane)
                        .is_some_and(|current| current.id == worker.id)
                });
            LastAgentInCheckout {
                agent: worker.agent.clone(),
                sleeping: matches!(worker.state, WorkerState::Sleeping | WorkerState::Orphaned)
                    || term.is_none(),
                term,
            }
        })
}

/// A checkout the ledger is finished with, and whose worker it was.
///
/// The sibling of [`LastAgentInCheckout`] asked from the other end: that one
/// answers "who was here" for a checkout somebody is opening, and this one
/// answers "is anybody still coming back" for every checkout at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SettledCheckout {
    /// The path as the ledger holds it, with a trailing separator shed so two
    /// spellings of one checkout are one entry. Everything downstream still
    /// resolves it through git's own worktree list.
    pub(crate) path: String,
    /// The last worker to sit in it — the name a reclaim gets reported under,
    /// because "reclaimed /wt/t-1140" without it makes a person go and look
    /// up whose it was.
    pub(crate) worker: String,
    pub(crate) agent: String,
    /// That worker's run — where a removal the window did on its own is told
    /// (t-73910).
    pub(crate) run: String,
}

/// Every checkout the ledger named and has now let go of.
///
/// A checkout is settled when at least one worker row names it and NOT ONE of
/// them is still summoned. [`WorkerState::still_summoned`] is the widest of
/// the four readings on purpose and that is exactly why it is the one asked
/// here: `Released` is the single word that ends the relationship, and every
/// other state — a sleeper waiting for its coordinator to come back and seat
/// it, a release nobody confirmed, a terminal whose fate is unknown — is a
/// worker somebody may still be owed. A narrower reading would hand a
/// reclaim the checkout a sleeper is reserved against, which is the checkout
/// `reseat_sleeping` is about to walk back into.
///
/// The row's own state, not `Run::seen_state`: the pane check makes a
/// reading LIVELIER than the record, and every direction this answer can be
/// wrong in has to point at keeping the directory.
///
/// Empty for a window with no durable runtime, which is the same answer it
/// gives everywhere else — a window that cannot read the ledger knows of no
/// finished worker, and must therefore reclaim nothing.
/// Tell the ledger what the reclaimer found in a dead worker's checkout.
///
/// The reclaimer already reads every settled checkout on the beat; this is
/// the one line that lets what it read reach the hold the ledger opened at
/// the worker's death (`Ledger::checkout_examined`). Rings the window when
/// the ledger moved — a task freed or a coordinator told is board news — and
/// says nothing when the runtime is down: the reclaimer's own verdict still
/// stands, and the hold is looked at again on a later beat.
pub(crate) fn checkout_examined(
    worker: &str,
    examined: zerocode_core::orchestration::Examined,
    now_ms: i64,
) {
    if let Some(held) = runtime()
        && let Ok((moved, _)) = held
            .actor
            .checkout_examined(worker.to_string(), examined, now_ms)
    {
        rang(moved);
    }
}

/// Mail a window observation to a ledger address (t-2733): CI moved on the
/// review a checkout is on, told to `@worktree:<path>` as one `status` line
/// from the ledger itself. `run` names the one run the letter is filed in
/// (t-35823); `None` files it in every run where the address resolves. Rings
/// the window when a letter was filed; silent when the runtime is down or
/// nobody is seated there — the panel already shows the change, and an agent
/// that is not there has nobody to tell.
pub(crate) fn post_observation_once(
    run: Option<&str>,
    to: &str,
    body: &str,
    receipt: &str,
    now_ms: i64,
) -> bool {
    let Some(held) = runtime() else {
        return false;
    };
    match held.actor.observation_once(
        run.map(str::to_string),
        to.to_string(),
        body.to_string(),
        Some(receipt.to_string()),
        now_ms,
    ) {
        Ok((moved, _)) => {
            rang(moved);
            moved
        }
        Err(_) => {
            note_ledger_unwritten("a window observation");
            false
        }
    }
}

/// Tell the agent seated at `term` a fact the window observed for it alone
/// (t-67064): the person handed back a work browser it holds. The ledger
/// files one `status` from itself at that seat — a live worker's address in
/// its run, carrying the task and dispatch it is on, or the run's
/// coordinator seat — and the mail pointer carries the line to the pane as
/// it carries any letter's. False when no run seats the pane here, or the
/// ledger cannot be written.
pub(crate) fn tell_seat_of_term(term: u32, body: &str, receipt: &str, now_ms: i64) -> bool {
    let Some(held) = runtime() else {
        return false;
    };
    let Some((run, address)) = seat_of_term(term) else {
        return false;
    };
    match held
        .actor
        .seat_observation(run, address, body.to_string(), receipt.to_string(), now_ms)
    {
        Ok((moved, _)) => {
            rang(moved);
            true
        }
        Err(_) => {
            note_ledger_unwritten("a work browser's hand-back");
            false
        }
    }
}

/// The ledger as a beat of worker questions reads it (t-82296, t-84470):
/// every fact the beat needs — the worker's seat at a pane, the pane a
/// worker sits at, where a question stands — out of ONE snapshot
/// ([`read_questions`]), so ten questions waiting are one reading a beat, not
/// twenty.
pub(crate) struct QuestionLedger<'a> {
    ledger: &'a Ledger,
    seats: &'a TeamSeatIndex,
}

impl QuestionLedger<'_> {
    /// The run side of the worker seated at `term`, for a question its CLI
    /// asks: its run, its seat, the run's coordinator address and whether
    /// somebody sits there, whether the person has taken the pane, and the
    /// dispatch it is on. `None` where no run's live worker sits at `term` —
    /// a coordinator's own pane, or one a person opened.
    pub(crate) fn ask_seat(&self, term: u32) -> Option<crate::worker_question::AskSeat> {
        self.ledger.runs().iter().find_map(|run| {
            let worker = run
                .workers
                .iter()
                .filter(|worker| worker.state.is_live() && worker.state.may_occupy_pane())
                .find(|worker| {
                    self.seats
                        .get(worker.team.as_str())
                        .and_then(|panes| panes.get(worker.pane.as_str()))
                        == Some(&term)
                })?;
            Some(crate::worker_question::AskSeat {
                run: run.id.clone(),
                worker: worker.id.clone(),
                team: worker.team.clone(),
                pane: worker.pane.clone(),
                coordinator: run.address(),
                coordinator_live: run.coordinator_live().is_some(),
                taken: worker.taken_over,
                dispatch: worker.dispatch.clone(),
            })
        })
    }

    /// The term this window seats `worker` of `run` at while it is a live
    /// worker in a pane — how a question it asked before the window
    /// restarted finds its pane again. Read as the board reads it
    /// ([`seated_term`]): only the worker in that pane now.
    pub(crate) fn seated_term(&self, run: &str, worker: &str) -> Option<u32> {
        let run = self.ledger.run(run)?;
        let worker = run
            .workers
            .iter()
            .find(|one| one.id == worker && one.state.is_live() && one.state.may_occupy_pane())?;
        seated_term(run, worker, self.seats)
    }

    /// Where a question the window filed for a worker stands in `run`: the
    /// coordinator's answer once one landed, closed when it can no longer be
    /// answered or is gone, waiting otherwise.
    pub(crate) fn standing(&self, run: &str, question: &str) -> crate::worker_question::Standing {
        use crate::worker_question::Standing;
        let Some(run) = self.ledger.run(run) else {
            return Standing::Closed;
        };
        let Some(asked) = run.message(question) else {
            return Standing::Closed;
        };
        match run.answer_to(asked) {
            Some(answer) => Standing::Answered(answer.body.as_str().to_string()),
            None if run.question_is_answerable(asked).is_err() => Standing::Closed,
            None => Standing::Waiting,
        }
    }
}

/// Read the ledger once for a beat of worker questions. `None` where this
/// window has no orchestration runtime to ask — the beat reads every
/// question as waiting and looks again.
pub(crate) fn read_questions<T>(read: impl FnOnce(&QuestionLedger<'_>) -> T) -> Option<T> {
    with_ledger_seats(|ledger, seats| read(&QuestionLedger { ledger, seats }))
}

/// [`QuestionLedger::ask_seat`] on its own reading, for the moment a pane
/// first asks (t-82296).
pub(crate) fn worker_ask_seat(term: u32) -> Option<crate::worker_question::AskSeat> {
    read_questions(|ledger| ledger.ask_seat(term))?
}

/// The run and the address of the seat this window holds at `term`: a live
/// worker's before a coordinator's, read as [`seated_live_workers`] and
/// [`seated_coordinators`] read them.
fn seat_of_term(term: u32) -> Option<(String, String)> {
    with_ledger_seats(|ledger, seats| {
        let runs = ledger.runs();
        runs.iter()
            .find_map(|run| {
                run.workers
                    .iter()
                    .filter(|worker| worker.state.is_live() && worker.state.may_occupy_pane())
                    .find(|worker| {
                        seats
                            .get(worker.team.as_str())
                            .and_then(|panes| panes.get(worker.pane.as_str()))
                            == Some(&term)
                    })
                    .map(|worker| {
                        (
                            run.id.clone(),
                            zerocode_core::orchestration::worker_address(&worker.id),
                        )
                    })
            })
            .or_else(|| {
                runs.iter().find_map(|run| {
                    (seat_term(seats, &run.coordinator_live()?.seat) == Some(term))
                        .then(|| (run.id.clone(), run.address()))
                })
            })
    })?
}

/// Every checkout a worker of this ledger sat in, once each: the folders the beat looks up in the
/// landing cache to hold the ledger's record against git's (t-34501 stage 2).
pub(crate) fn watched_checkouts() -> Vec<String> {
    let Some(held) = runtime() else {
        return Vec::new();
    };
    let Ok(image) = held.actor.view() else {
        return Vec::new();
    };
    let ledger = cached_ledger(&held, &image);
    drop(image);
    let paths: std::collections::BTreeSet<&str> = ledger
        .runs()
        .iter()
        .flat_map(|run| run.workers.iter())
        .filter_map(|worker| worker.checkout.as_deref())
        .collect();
    paths.into_iter().map(str::to_string).collect()
}

/// The orchestration's own data root: where a landing check keeps its folders, rows and logs.
fn land_check_root() -> Option<std::path::PathBuf> {
    BLACKBOX.get().cloned()
}

/// One landing check's evidence, written as the ledger's own letter (t-34501 stage 3). Rings the
/// bell when the letter is new; a repeat of a check id writes nothing.
pub(crate) fn record_land_check(
    receipt: zerocode_core::orchestration::land_check::LandCheckReceipt,
    now_ms: i64,
) {
    let Some(held) = runtime() else {
        return;
    };
    if let Ok((moved, _)) = held.actor.land_checked(receipt, now_ms) {
        rang(moved);
    }
}

/// One record of an integration batch, judged by the ledger against the batch's records and
/// written as its letter (t-45315). Rings the bell when a letter is new; a record the batch does
/// not take comes back in the ledger's own words.
pub(crate) fn record_land_batch(
    receipt: zerocode_core::orchestration::land_batch::LandBatchReceipt,
    now_ms: i64,
) -> Result<(), String> {
    let held = runtime().ok_or(NO_RUNTIME)?;
    let (moved, _) = held
        .actor
        .land_batched(receipt, now_ms)
        .map_err(|why| why.to_string())?;
    rang(moved);
    Ok(())
}

/// Every batch of one run as the ledger holds it now: what a press settles and is judged against.
fn land_batches_of(run: &str) -> Vec<zerocode_core::orchestration::land_batch::BatchState> {
    let Some(held) = runtime() else {
        return Vec::new();
    };
    let Ok(image) = held.actor.view() else {
        return Vec::new();
    };
    let ledger = cached_ledger(&held, &image);
    ledger
        .run(run)
        .map(zerocode_core::orchestration::land_batch::batches)
        .unwrap_or_default()
}

/// A person's press on a batch's card (t-45315): the ledger judges it by the rules the
/// coordinator's verb meets, and the same road carries it. `by` comes from the board's command,
/// the one place a press is the person's.
pub(crate) fn press_land_batch(
    run: &str,
    batch: &str,
    asked: zerocode_core::orchestration::land_batch::Press,
    by: zerocode_core::orchestration::land_batch::PressedBy,
    now_ms: i64,
) -> Result<serde_json::Value, String> {
    let held = runtime().ok_or(NO_RUNTIME)?;
    let image = held.actor.view().map_err(|why| why.to_string())?;
    let ledger = cached_ledger(&held, &image);
    let ask = zerocode_core::orchestration::land_batch::press(&ledger, run, batch, asked, by)?;
    let batches = ledger
        .run(run)
        .map(zerocode_core::orchestration::land_batch::batches)
        .unwrap_or_default();
    let root = land_check_root().ok_or("the orchestration data root is not open")?;
    let said = crate::land_batch::carry(&root, &ask, &batches, now_ms)?;
    serde_json::from_str(&said)
        .map_err(|_| format!("the integration queue answered what is not JSON: {said}"))
}

/// A person's settle over what is left behind (t-71220): the ledger reads each task the window
/// drew again ([`zerocode_core::orchestration::settle::left_behind`]), acts where its reading
/// still agrees and answers the rest as kept. `by` comes from the board's command, the one place
/// a press is the person's.
pub(crate) fn press_settle(
    press: zerocode_core::orchestration::settle::SettlePress,
    named: Vec<zerocode_core::orchestration::settle::Named>,
    by: zerocode_core::orchestration::land_batch::PressedBy,
    now_ms: i64,
) -> Result<zerocode_core::orchestration::settle::Settled, String> {
    let held = runtime().ok_or(NO_RUNTIME)?;
    let (settled, _) = held
        .actor
        .person_settle(press, named, by, now_ms)
        .map_err(|why| why.to_string())?;
    rang(settled.moved());
    Ok(settled)
}

/// The integration queue's next run at the window's start (t-45315): every run's batches settled
/// and swept as the next `land-batch` call would, on a thread of its own — git is a process.
pub(crate) fn settle_land_batches_at_start(now_ms: i64) {
    let Some(root) = land_check_root() else {
        return;
    };
    let Some(held) = runtime() else {
        return;
    };
    let Ok(image) = held.actor.view() else {
        return;
    };
    let ledger = cached_ledger(&held, &image);
    let runs: Vec<(
        String,
        Vec<zerocode_core::orchestration::land_batch::BatchState>,
    )> = ledger
        .runs()
        .iter()
        .map(|run| {
            (
                run.id.clone(),
                zerocode_core::orchestration::land_batch::batches(run),
            )
        })
        .filter(|(_, batches)| !batches.is_empty())
        .collect();
    if runs.is_empty() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("land-batch-settle".to_string())
        .spawn(move || crate::land_batch::settle_at_start(&root, &runs, now_ms));
}

/// Hand the ledger what the window saw of git, so it can write what is late. A pass that finds
/// nothing writes nothing; one that wrote rings the bell for whoever sleeps on the mail.
pub(crate) fn watch_landings(
    witnesses: Vec<zerocode_core::orchestration::landing_watch::LandingWitness>,
    now_ms: i64,
) {
    let Some(held) = runtime() else {
        return;
    };
    if let Ok((told, _)) = held.actor.landing_watch(witnesses, now_ms) {
        rang(told);
    }
}

pub(crate) fn settled_checkouts() -> Vec<SettledCheckout> {
    let Some(held) = runtime() else {
        return Vec::new();
    };
    let Ok(image) = held.actor.view() else {
        return Vec::new();
    };
    let ledger = cached_ledger(&held, &image);
    drop(image);
    let mut answered: Vec<SettledCheckout> = settled_workers(&ledger)
        .into_iter()
        .map(|(run, worker, at)| SettledCheckout {
            path: at.to_string(),
            worker: worker.id.clone(),
            agent: worker.agent.clone(),
            run: run.id.clone(),
        })
        .collect();
    // Sorted so a sweep that judges only a few per pass walks them in the
    // same order every time rather than in a hash map's.
    answered.sort_by(|left, right| left.path.cmp(&right.path));
    answered
}

/// Every settled checkout ([`settled_checkouts`]) with the last worker to sit
/// in it and that worker's run — the one walk behind the reclaim's listing and
/// the board's rows for finished work ([`ledger_agents_for_seats`], t-10993).
fn settled_workers(ledger: &Ledger) -> Vec<(&zerocode_core::orchestration::Run, &Worker, &str)> {
    let mut summoned: std::collections::HashSet<&str> = std::collections::HashSet::new();
    // Keyed by path, holding the newest settled worker seen for it — a
    // checkout handed from one worker to the next reports the last one.
    let mut settled: std::collections::HashMap<
        &str,
        (&zerocode_core::orchestration::Run, &Worker),
    > = std::collections::HashMap::new();
    for run in ledger.runs() {
        for worker in &run.workers {
            let Some(checkout) = worker.checkout.as_deref() else {
                continue;
            };
            let at = checkout.trim_end_matches('/');
            if at.is_empty() {
                continue;
            }
            if worker.state.still_summoned() {
                summoned.insert(at);
                continue;
            }
            let entry = settled.entry(at).or_insert((run, worker));
            if worker.started_ms >= entry.1.started_ms {
                *entry = (run, worker);
            }
        }
    }
    settled
        .into_iter()
        .filter(|(at, _)| !summoned.contains(at))
        .map(|(at, (run, worker))| (run, worker, at))
        .collect()
}

/// Ask the same question again about ONE checkout, right before acting on it.
///
/// The gap between a sweep listing its candidates and reaching a removal is
/// long enough for a coordinator to come back and seat a sleeper: the answer
/// is re-read against the ledger as it stands, and the removal only follows a
/// second yes.
pub(crate) fn checkout_is_settled(checkout: &str) -> bool {
    let wanted = checkout.trim_end_matches('/');
    settled_checkouts().iter().any(|one| one.path == wanted)
}

/// A commit a worker handed in, and the checkout it sat in (t-45336): what the
/// reclaim measures the task's OTHER checkouts against — the red, the verify,
/// the evidence checkout a worker cut beside its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HandedIn {
    pub(crate) task: String,
    pub(crate) worker: String,
    pub(crate) agent: String,
    pub(crate) run: String,
    /// The worker's own checkout, as the ledger holds it, trailing separator
    /// shed.
    pub(crate) checkout: String,
    /// The commit the report named under `head`, as the ledger wrote it.
    pub(crate) head: String,
}

/// Every task whose newest attempt ended in `worker_done ok:true` naming a
/// commit, with the checkout its worker sat in (t-45336).
///
/// The newest attempt only: a task sent back and handed in again is measured
/// against the head it stands at now. A dispatch whose worker lives in another
/// window is left out — its checkout is on another machine — and so is an
/// attempt whose report named no commit: there is nothing to measure against.
/// Sorted, so a sweep that judges a few per pass walks them in the same order
/// every time. Empty for a window with no durable runtime, the answer
/// [`settled_checkouts`] gives too.
pub(crate) fn handed_in_heads() -> Vec<HandedIn> {
    let Some(held) = runtime() else {
        return Vec::new();
    };
    let Ok(image) = held.actor.view() else {
        return Vec::new();
    };
    let ledger = cached_ledger(&held, &image);
    drop(image);
    let mut answered: Vec<HandedIn> = ledger
        .runs()
        .iter()
        .flat_map(|run| {
            run.tasks.iter().filter_map(move |task| {
                let attempt = run.newest_attempt(&task.id)?;
                if attempt.succeeded != Some(true) || attempt.remote.is_some() {
                    return None;
                }
                let head = zerocode_core::orchestration::commit_named(attempt.source.as_deref()?)?;
                let worker = run.worker(&attempt.worker)?;
                let checkout = worker.checkout.as_deref()?.trim_end_matches('/');
                (!checkout.is_empty()).then(|| HandedIn {
                    task: task.id.clone(),
                    worker: worker.id.clone(),
                    agent: worker.agent.clone(),
                    run: run.id.clone(),
                    checkout: checkout.to_string(),
                    head,
                })
            })
        })
        .collect();
    answered.sort_by(|left, right| {
        left.checkout
            .cmp(&right.checkout)
            .then_with(|| left.task.cmp(&right.task))
    });
    answered
}

/// Whether a worker the ledger still counts summoned sits in `checkout` — the
/// question a checkout beside a hand-in is asked before it goes and again
/// right before (t-45336): a coordinator can seat a retry in it at any moment.
/// Compared the way the hand-in keeping compares a ledger path with git's
/// (last component first, then the filesystem), because the ledger holds the
/// path a pane reported and git hands back the resolved one.
pub(crate) fn checkout_is_summoned(checkout: &str) -> bool {
    let Some(held) = runtime() else {
        // No ledger to ask: somebody may be seated, so the answer that keeps
        // the directory.
        return true;
    };
    let Ok(image) = held.actor.view() else {
        return true;
    };
    let ledger = cached_ledger(&held, &image);
    drop(image);
    let wanted = Path::new(checkout.trim_end_matches('/'));
    ledger
        .runs()
        .iter()
        .flat_map(|run| run.workers.iter())
        .filter(|worker| worker.state.still_summoned())
        .filter_map(|worker| worker.checkout.as_deref())
        .any(|at| {
            let at = Path::new(at.trim_end_matches('/'));
            at.file_name() == wanted.file_name()
                && (at == wanted || zerocode_orchestrator::same_worktree_path(at, wanted))
        })
}

/// The ledger's own word for every terminal it seated a worker in.
///
/// The board draws a card from what the AGENT last reported about itself. That
/// report is the only thing it has for a pane a person opened, and it is the
/// right answer there. It is the wrong answer for a seat this window summoned
/// and has since retired: the agent's last word was `working`, nothing will
/// ever correct it, and the board kept saying a finished worker was busy.
///
/// So the ledger gets a say. `Run::seen_state` is the same reading
/// `worker-list` prints — the record checked against the pane table, so a
/// worker whose terminal is gone reads `released` however the row was last
/// written. Only seats the ledger knows appear here; a pane it never summoned
/// is absent, and absence leaves the card's own report untouched.
///
/// Published together with the worker list on the existing background beat.
/// The renderer reads an Arc; authority waits and revision rebuilds belong
/// to [`refresh_board_ledger`], never to a board paint.
pub(crate) fn ledger_states_by_term() -> Arc<std::collections::HashMap<u32, LedgerPaneState>> {
    Arc::clone(&board_ledger_snapshot().states)
}

/// The actor facts board paint needs for one seated pane. Kept together so
/// the existing actor view and retained-worker walk answer lifecycle and hook
/// reachability in one pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LedgerPaneState {
    pub(crate) ledger: String,
    pub(crate) started_ms: i64,
    pub(crate) ready_by_ms: Option<i64>,
    pub(crate) hook_unreachable_since_ms: Option<i64>,
    /// When this seat's dispatch closed, if it has: the ledger's own word that
    /// the WORK ended, stamped when it was written. An agent that speaks no
    /// hooks (zo) never tells the window it finished, and a live pty with no
    /// hook fact reads as `working` forever — so this is the one fact that
    /// can say `done` for such a pane, and it is a stored epoch, not a guess.
    pub(crate) work_ended_ms: Option<i64>,
}

/// The ledger and this window's seat index, gathered once, for one reader.
///
/// [`refresh_board_ledger`] builds both board readings from this pair, and
/// internal fresh readers such as [`seated_live_workers_read`] share the same
/// ordering.
/// The main-thread commands read the published board view instead.
///
/// Ask the actor for its ledger image BEFORE taking the teams lock. The actor
/// owns the ledger on its thread and may be serving an earlier plan that needs
/// this same pane table; a reader that held the table while waiting on the
/// actor would meet that plan head-on.
///
/// The lock is then held for as short a walk as can be arranged, because the
/// actor wants it to PLAN under and this runs on every board paint. The seats
/// are indexed once — O(panes) — and each worker is afterwards a lookup rather
/// than a scan of its team's panes. Written the other way round it was
/// O(workers x panes) per paint over every run this window has ever held, and
/// the window holds nine of them with dozens of workers each. The owned index
/// lets the guard go before any run's rows are walked; cloning the handful of
/// live seat names is the bounded price.
///
/// `None` is "this window has no orchestration runtime to ask", which every
/// caller reads as an empty answer — never as a fact about any worker.
fn with_ledger_seats<T>(read: impl FnOnce(&Ledger, &TeamSeatIndex) -> T) -> Option<T> {
    let held = runtime()?;
    let image = held.actor.view().ok()?;
    let ledger = cached_ledger(&held, &image);
    let teams = crate::agent_teams::teams();
    let seats = index_team_seats(&teams);
    drop(teams);
    Some(read(&ledger, &seats))
}

/// A failed turn as a ledger row carries it (t-69010), with the attempt and
/// the failure's letter: a press names the failure the person was shown (the
/// review R2, P2-10).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub(crate) struct TurnFailed {
    pub(crate) error: String,
    pub(crate) at_ms: i64,
    pub(crate) dispatch: String,
    pub(crate) letter: String,
}

impl TurnFailed {
    /// The board and the stall sweep use the same dispatch and failure.
    fn standing(run: &zerocode_core::orchestration::Run, dispatch: &str) -> Option<Self> {
        let newest = zerocode_core::orchestration::standing_turn_failure(run, dispatch)?;
        let said: serde_json::Value =
            serde_json::from_str(newest.body.as_str()).unwrap_or_default();
        Some(Self {
            error: said["error"].as_str().unwrap_or_default().to_string(),
            at_ms: said["turnEndedMs"].as_i64().unwrap_or(newest.created_ms),
            dispatch: dispatch.to_owned(),
            letter: newest.id.clone(),
        })
    }

    /// Reading past the continuation receipt keeps one marker per failure.
    fn transient_marker(
        self,
        agent: &str,
    ) -> Option<zerocode_core::orchestration::TransientErrorMarker> {
        crate::quota_wall::transient_turn_failure(agent, &self.error).then(|| {
            zerocode_core::orchestration::TransientErrorMarker {
                source: "turn_failed".to_string(),
                line: self.error.into(),
                key: format!("turn_failed:{}", self.letter),
            }
        })
    }
}

/// The board's THIRD source. Its first two — the panes this window opened and
/// the lanes it supervises — are both answers to "what is this window
/// holding", so a worker whose seat this window does not have (a run whose
/// coordinator restarted, a pane that closed under a worker still carrying a
/// dispatch, a summons whose terminal never came up) appeared on no surface at
/// all. The ledger is the one place that knows every worker that was summoned,
/// and its rows already carry the [`checkout`](Self::checkout) the board hangs
/// a card's workspace and project off — so this is a third source in the
/// SAME ontology, not a fourth layer.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub(crate) struct LedgerAgent {
    /// The run that summoned it, so a person can go and ask about it.
    pub(crate) run: String,
    pub(crate) worker: String,
    pub(crate) agent: String,
    /// The board's own state vocabulary, from the RECORDED row — see
    /// [`board_word`].
    pub(crate) state: String,
    /// And what is actually true about its terminal, in the ledger's own word
    /// (`Run::seen_state_at_seat`). The same field a pane's card carries for
    /// the same purpose: `zerocode_core::board` lets this take a claim of work
    /// away and never add one, so a row that says `active` over a terminal
    /// nobody can find does not draw as "작업 중" (t-612).
    pub(crate) ledger: String,
    /// Whether hook silence is startup, a proven channel failure, a report
    /// that arrived, or a terminal this window no longer holds.
    pub(crate) hearing: &'static str,
    /// When that verdict began, in the board's epoch-millisecond clock.
    pub(crate) hearing_at: i64,
    /// The checkout its pane sat in, or empty where the row never said. Empty
    /// is absence of the fact, never a fact of absence — the same contract
    /// `Worker::checkout` keeps.
    pub(crate) checkout: String,
    /// What it was given to do, in the coordinator's own words. Empty for a
    /// worker nobody dispatched to, and for one whose task a sweep compacted.
    pub(crate) task: String,
    /// The task's id, so a row can say which piece of work it is beside the
    /// title. Empty where there is no dispatch.
    pub(crate) task_id: String,
    /// The topmost task of that task's `parent` chain (`Run::root_task`): the piece of
    /// work this one was broken out of, so the sidebar's team view can stand the workers
    /// of one piece of work under one row (t-60498). A task with no parent is its own
    /// root. Worked out on every read and never stored; empty where there is no task.
    pub(crate) root_id: String,
    /// That root task's name, as `task` is this task's.
    pub(crate) root_title: String,
    /// Whether the dispatch carrying that task has CLOSED — the worker
    /// reported, and the ledger wrote the ending down. This is the worker's
    /// own claim of being done; what a coordinator made of it is `review`.
    pub(crate) reported: bool,
    /// Whether that closed dispatch ended on the worker's own word that it
    /// failed — a `worker_done` saying `ok:false` (`Dispatch::succeeded` is
    /// `Some(false)`). The row then says the attempt failed rather than that
    /// it waits for review.
    pub(crate) failed: bool,
    /// Whether that closed dispatch ended with no result anybody saw — stopped,
    /// abandoned, its terminal gone (`Dispatch::succeeded` is `None`, t-73910).
    /// The row says the attempt was stopped, never that it failed: on
    /// 2026-10-25 two released workers stood painted 「실패」 in the sidebar
    /// while the ledger held neither as failed.
    pub(crate) stopped: bool,
    /// A row for a worker the ledger RELEASED, kept because the work it
    /// finished still stands in its checkout ([`settled_workers`]): no seat, no
    /// summons — the board shows the work, and the roster of summoned workers
    /// leaves it out (t-10993).
    pub(crate) settled: bool,
    /// The provider conversation the worker ran in (`Worker::session`), by id —
    /// what lets a surface holding that conversation's own row name the row
    /// after the task instead of after the prompt.
    pub(crate) session: Option<String>,
    pub(crate) dispatch_id: String,
    pub(crate) dispatch_started_ms: i64,
    pub(crate) retry_of: Option<String>,
    /// What the attempt handed in for review (`Dispatch::source`): the commit the worker named, or the
    /// report's own id where it named none. A card reads a commit id off it and never a report's id
    /// (t-44016). `None` while nothing was handed in.
    pub(crate) handed_in: Option<String>,
    /// What a coordinator wrote about the task's outcome, beyond the worker's
    /// claim: verified, merged, deployed — or nothing yet. Never inferred
    /// from a provider's turn ending or from `reported` above.
    pub(crate) review: zerocode_core::orchestration::ReviewFacts,
    /// Since when the work waits where the sidebar's word says it waits (t-22105, t-34501): a
    /// report nobody has verified is counted from the report, a verification nobody merged from the
    /// verification. `None` where the ledger holds no time to count from — a verification an older
    /// window wrote has none — and the sidebar then says no time at all, never zero.
    pub(crate) review_since_ms: Option<i64>,
    /// Where the work stands, read once from `review` and the attempt
    /// (`Run::progress_from`, t-47538) — the stage every surface draws.
    /// `None` for a worker with neither a task nor an attempt.
    pub(crate) progress: Option<zerocode_core::orchestration::WorkProgress>,
    /// The ledger's own reasons this attempt's head is late on its way to
    /// main (`landing_stalled`, t-22105), newest first and each once — what
    /// the sidebar says in one word beside the stage (t-45336). The window
    /// keeps the one that still fits where the work stands; the ledger never
    /// takes a told reason back.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) stalled: Vec<String>,
    /// The newest turn of this open attempt that FAILED (t-69010), while
    /// nothing the worker or the ledger said of the attempt since stands after
    /// it: the error's words and when the turn ended. The team view says it
    /// where the worker's last status would stand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) turn_failed: Option<TurnFailed>,
    /// Why the task is closed — folded into a task, handed to a run, or
    /// outdated — when it is. A closed task is neither reported nor failed:
    /// the board says 닫힘 and its reason, and the card leaves the open lanes.
    pub(crate) closed: Option<zerocode_core::orchestration::Closure>,
    /// The seat this window holds for it, when it holds one. `Some` means a
    /// pane card already speaks for this worker and the window drops this row
    /// rather than drawing the agent twice.
    pub(crate) term: Option<u32>,
    pub(crate) at: i64,
    /// What the summons asked it to run as — the launch receipt `worker-list`
    /// prints, `None` where the agent's own default was taken. The task
    /// board's worker roster reads these and the facts below (t-6588).
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    /// The pane id inside its team (`%3`) — the half of the seat a person
    /// types `worker-read` with when this window holds no terminal for it.
    pub(crate) pane: String,
    /// Whether the person took its pane over (`Worker::taken_over`, the
    /// `takenOver` `worker-list` prints): the pane is then the person's, and
    /// the sidebar and the desk name it 사람 rather than 워커 (t-45938).
    pub(crate) taken_over: bool,
    /// Whether it asked a question nobody has answered yet
    /// (`Run::awaiting_reply`, the silence the stall sweep keeps quiet).
    pub(crate) asking: bool,
    /// The newest quota wall its current attempt met, as the ledger reads it
    /// back (`newest_wall`): the reset the provider named and until when the
    /// wall explains its silence. Standing is the reader's `now` against
    /// `stands_until_ms`.
    pub(crate) wall: Option<zerocode_core::orchestration::WallAt>,
    /// The chip the worker wears while it stands at that wall, and what its two
    /// buttons may do (t-39771, [`zerocode_core::orchestration::wall_chip_for`]):
    /// the sidebar row's and the task board's. `None` when the wall lifted, when
    /// the worker is not live in a pane this window holds (asleep for an account
    /// move included), when the person took its pane, or when an account switch
    /// seated it again after the wall — no chip then, and no button. Read from
    /// the same rows as [`Self::wall`]; nothing here is a fact of its own.
    pub(crate) quota_wall: Option<zerocode_core::orchestration::QuotaWallChip>,
    /// The last quiet turn its hook reported (`Worker::quiet_at`).
    pub(crate) quiet_at: Option<i64>,
    /// The reconciler's proof that its pane is gone (`Worker::pane_missing_since_ms`).
    pub(crate) pane_missing_since_ms: Option<i64>,
    /// The first line of the last `status` letter a live worker sent since it was summoned
    /// (t-56141, [`zerocode_core::orchestration::last_status`]): what the sidebar's team view says
    /// it is doing. `None` while it has sent none, and for finished work.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last_status: Option<zerocode_core::orchestration::LastStatus>,
    /// What the newest landing check of its task said since this attempt began (t-56141,
    /// [`zerocode_core::orchestration::land_check::newest_land_check`]): the team view's check
    /// cell. `None` where no check ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) land_check: Option<zerocode_core::orchestration::land_check::LandCheckSeen>,
    /// What its task cost, once the task is finished (t-9470) — laid on by
    /// the board's beat from the window's cost book ([`cost_book::CostBook::dress`]);
    /// `None` for a task still moving, and on every row read another way.
    pub(crate) cost: Option<zerocode_core::orchestration::task_cost::TaskCost>,
    /// What the continue gate last judged of this worker (t-26583) — the verdict
    /// and every fact behind it, with the numbers — laid on by the board's beat
    /// ([`gate_book::dress`]); `None` for a worker nobody watches and for a gate
    /// that is off.
    pub(crate) gate: Option<gate_book::GateReading>,
    /// What the writing lint counted in the summary its task's own worker
    /// handed in, once the task is finished (t-32786) — laid on by the board's
    /// beat from the window's writing book ([`writing_book::WritingBook`]),
    /// beside the cost. `None` for a task still moving, for a worker who wrote
    /// no summary, and on every row read another way.
    pub(crate) writing: Option<zerocode_core::plain_text::TextLint>,
    /// What was kept of what this worker handed in (t-32798) — laid on by the
    /// board's beat from the artifact store ([`hand_in_keep::dress`]); `None` for
    /// a worker that handed nothing in by name, and on every row read another way.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) kept: Option<zerocode_core::hand_in::Facts>,
    /// Why the release sweep left this finished worker's pane standing
    /// (t-94842, [`release_held_reason`]): one short line the board and the
    /// sidebar show beside 끝남. `None` while nothing held it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) release_held: Option<String>,
}

/// Volatile relations layered over the board's two permanent graph edges.
/// Bodies and task prose deliberately do not cross this wire: the canvas only
/// needs endpoints, counts and recency; detail remains in the ledger/inspector.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub(crate) struct GraphOverlaySnapshot {
    pub(crate) latest: Option<String>,
    pub(crate) mail: Vec<GraphOverlayEdge>,
    pub(crate) dependencies: Vec<GraphOverlayEdge>,
    /// Task facts survive an upstream worker's release. They are not phantom
    /// agent nodes; the inspector can still explain the declared prerequisite.
    pub(crate) task_dependencies: Vec<GraphTaskDependency>,
    pub(crate) merge: Vec<GraphMergeOverlay>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct GraphOverlayEdge {
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) count: u32,
    pub(crate) unread: u32,
    pub(crate) at: i64,
    pub(crate) verb: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last_message: Option<GraphMessageReference>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct GraphMessageReference {
    pub(crate) id: String,
    pub(crate) run: String,
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) kind: String,
    pub(crate) created_ms: i64,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct GraphTaskDependency {
    pub(crate) run: String,
    pub(crate) task: String,
    pub(crate) dependency: String,
    pub(crate) task_state: &'static str,
    pub(crate) dependency_state: Option<&'static str>,
    pub(crate) task_created_ms: i64,
    pub(crate) from: Option<String>,
    pub(crate) to: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct GraphMergeOverlay {
    pub(crate) workspace: String,
    pub(crate) base: String,
    pub(crate) ahead: u32,
    pub(crate) behind: u32,
    pub(crate) landed: bool,
}

/// Project unread mail and task dependencies onto the exact card ids the
/// window already draws. One worker is either seated (`term:N`) or represented
/// by its ledger-only card (`worker:id`); never both.
pub(crate) fn graph_overlay_snapshot() -> Arc<GraphOverlaySnapshot> {
    Arc::clone(&board_ledger_snapshot().overlays)
}

fn graph_overlay_snapshot_for_seats(
    ledger: &Ledger,
    seats: &TeamSeatIndex,
) -> GraphOverlaySnapshot {
    use std::collections::{BTreeMap, HashMap, HashSet};

    let listed = ledger_agents_for_seats(ledger, seats);
    let cards: HashMap<String, String> = listed
        .iter()
        .map(|row| {
            let card = row.term.map_or_else(
                || format!("worker:{}", row.worker),
                |term| format!("term:{term}"),
            );
            (row.worker.clone(), card)
        })
        .collect();
    let projected = ledger.export();
    let mut addresses: HashMap<String, String> = cards
        .iter()
        .map(|(worker, card)| {
            (
                zerocode_core::orchestration::worker_address(worker),
                card.clone(),
            )
        })
        .collect();
    for (team, panes) in seats {
        for (pane, term) in panes {
            addresses.insert(format!("pane:{team}/{pane}"), format!("term:{term}"));
        }
    }
    for run in ledger.runs() {
        if let Some(seat) = run
            .coordinator
            .as_ref()
            .filter(|seat| seat.vacated_ms.is_none())
            && let Some(card) = addresses.get(&format!("pane:{}", seat.seat)).cloned()
        {
            addresses.insert(run.address(), card);
        }
    }
    let card_at = |address: &str| addresses.get(address).cloned();

    let pending: HashMap<(&str, &str), HashSet<&str>> = projected
        .inboxes
        .iter()
        .map(|inbox| {
            (
                (inbox.run.as_str(), inbox.address.as_str()),
                inbox.pending.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    let mut mail: BTreeMap<(String, String), GraphOverlayEdge> = BTreeMap::new();
    let mut latest: Option<(i64, String)> = listed.iter().max_by_key(|row| row.at).map(|row| {
        (
            row.at,
            row.term.map_or_else(
                || format!("worker:{}", row.worker),
                |term| format!("term:{term}"),
            ),
        )
    });
    for message in &projected.messages {
        let (Some(from), Some(to)) = (card_at(&message.from), card_at(&message.to)) else {
            continue;
        };
        let unread = u32::from(
            pending
                .get(&(message.run.as_str(), message.to.as_str()))
                .is_some_and(|ids| ids.contains(message.id.as_str())),
        );
        let edge = mail
            .entry((from.clone(), to.clone()))
            .or_insert(GraphOverlayEdge {
                from,
                to: to.clone(),
                count: 0,
                unread: 0,
                at: 0,
                verb: "mail",
                last_message: None,
            });
        edge.count = edge.count.saturating_add(1);
        edge.unread = edge.unread.saturating_add(unread);
        if message.created_ms >= edge.at {
            edge.at = message.created_ms;
            edge.last_message = Some(GraphMessageReference {
                id: message.id.clone(),
                run: message.run.clone(),
                from: message.from.clone(),
                to: message.to.clone(),
                kind: message.kind.as_str().to_string(),
                created_ms: message.created_ms,
            });
        }
        if latest
            .as_ref()
            .is_none_or(|(at, _)| *at < message.created_ms)
        {
            latest = Some((message.created_ms, to));
        }
    }

    // Choose the latest attempt even if its worker has already been released.
    // Falling back to an older retained attempt would connect the wrong agent.
    let mut latest_dispatch: HashMap<(&str, &str), &zerocode_core::orchestration::DispatchRow> =
        HashMap::new();
    for dispatch in &projected.dispatches {
        let key = (dispatch.run.as_str(), dispatch.task.as_str());
        if latest_dispatch
            .get(&key)
            .is_none_or(|held| dispatch.started_ms >= held.started_ms)
        {
            latest_dispatch.insert(key, dispatch);
        }
    }
    let current_cards: HashMap<(&str, &str), &String> = listed
        .iter()
        .filter_map(|row| {
            cards
                .get(&row.worker)
                .map(|card| ((row.run.as_str(), row.dispatch_id.as_str()), card))
        })
        .collect();
    let task_card = |run: &str, task: &str| {
        latest_dispatch
            .get(&(run, task))
            .and_then(|dispatch| current_cards.get(&(run, dispatch.id.as_str())))
            .map(|card| (*card).clone())
    };
    let tasks: HashMap<(&str, &str), &zerocode_core::orchestration::TaskRow> = projected
        .tasks
        .iter()
        .map(|task| ((task.run.as_str(), task.id.as_str()), task))
        .collect();
    let mut dependencies: BTreeMap<(String, String), GraphOverlayEdge> = BTreeMap::new();
    let mut task_dependencies = Vec::new();
    for task in &projected.tasks {
        let Some(to) = task_card(&task.run, &task.id) else {
            continue;
        };
        for dependency in &task.deps {
            let from = task_card(&task.run, dependency);
            task_dependencies.push(GraphTaskDependency {
                run: task.run.clone(),
                task: task.id.clone(),
                dependency: dependency.clone(),
                task_state: task.status.as_str(),
                dependency_state: tasks
                    .get(&(task.run.as_str(), dependency.as_str()))
                    .map(|held| held.status.as_str()),
                task_created_ms: task.created_ms,
                from: from.clone(),
                to: to.clone(),
            });
            let Some(from) = from else {
                continue;
            };
            if from == to {
                continue;
            }
            let edge = dependencies
                .entry((from.clone(), to.clone()))
                .or_insert(GraphOverlayEdge {
                    from: from.clone(),
                    to: to.clone(),
                    count: 0,
                    unread: 0,
                    at: task.created_ms,
                    verb: "blocks",
                    last_message: None,
                });
            edge.count = edge.count.saturating_add(1);
        }
    }

    GraphOverlaySnapshot {
        latest: latest.map(|(_, card)| card),
        mail: mail.into_values().collect(),
        dependencies: dependencies.into_values().collect(),
        task_dependencies,
        // Git ahead/behind is workspace state, not orchestration state. The
        // renderer accepts it in this shape once the catalog carries a cached
        // reading; returning none is preferable to inventing distance here.
        merge: Vec::new(),
    }
}

/// A small, owned board view published by the existing standing-order beat.
/// A UI read never asks the actor, rebuilds a revision or takes the team table.
#[derive(Default)]
pub(crate) struct BoardLedgerSnapshot {
    pub(crate) agents: Arc<Vec<LedgerAgent>>,
    states: Arc<std::collections::HashMap<u32, LedgerPaneState>>,
    overlays: Arc<GraphOverlaySnapshot>,
    /// The checkouts live workers hold, counted the way a `--worktree`
    /// summons counts them ([`zerocode_core::orchestration::held_checkouts`]) —
    /// what the task board's machine strip judges the disk beside (t-6588).
    pub(crate) held_checkouts: usize,
    /// The task board's coordinator desk of each project: the runs in play,
    /// their tasks by pipeline stage (t-6588, [`desk::Desks`]).
    pub(crate) desks: desk::Desks,
}

/// The last published view, and the empty one until the ledger is open: a
/// picture is drawn again when the beat says the ledger moved, so it never
/// waits for the opening.
pub(crate) fn board_ledger_snapshot() -> Arc<BoardLedgerSnapshot> {
    let Some(held) = seated_runtime() else {
        return Arc::default();
    };
    Arc::clone(&held.board.read().unwrap_or_else(|held| held.into_inner()))
}

/// The coordinator desk of the project `checkout` belongs to, from the
/// published reading — the empty desk for a folder that is not there.
pub(crate) fn project_desk(checkout: &Path) -> Arc<desk::DeskSnapshot> {
    let published = board_ledger_snapshot();
    project_scope::root_of(checkout)
        .map_or_else(desk::Desks::empty, |root| published.desks.of(&root))
}

pub(crate) fn refresh_board_ledger() {
    let Some(held) = runtime() else {
        return;
    };
    let Some((next, outcomes)) = with_ledger_seats(|ledger, seats| {
        // A finished task's cost is worked out once and remembered; the
        // beat only asks (t-9470, [`cost_book`]).
        let mut costs = cost_book::book();
        costs.begin(ledger);
        // What the writing lint counted in a finished task's summary is worked
        // out once and remembered the same way (t-32786, [`writing_book`]).
        let mut writing = writing_book::book();
        writing.begin();
        let next = BoardLedgerSnapshot {
            agents: Arc::new(gate_book::dress(writing.dress_agents(
                ledger,
                costs.dress(ledger, ledger_agents_for_seats(ledger, seats)),
            ))),
            states: Arc::new(ledger_states_for_seats(ledger, seats)),
            overlays: Arc::new(graph_overlay_snapshot_for_seats(ledger, seats)),
            held_checkouts: zerocode_core::orchestration::held_checkouts(ledger).len(),
            desks: desk::Desks::read(ledger, |project| {
                writing.dress_desk(
                    ledger,
                    desk::desk_snapshot_of(
                        ledger,
                        |run| desk::project_of(run) == project,
                        |seat| seat_term(seats, seat),
                        |run, task| costs.cost(run, task),
                    ),
                )
            }),
        };
        let outcomes = summon_difficulty::observations(ledger, &mut costs);
        let model_outcomes = summon_model::observations(ledger, &mut costs);
        let agent_outcomes = summon_choice::observations(ledger, &mut costs);
        costs.end();
        writing.end();
        (next, (outcomes, model_outcomes, agent_outcomes))
    }) else {
        return;
    };
    let (outcomes, model_outcomes, agent_outcomes) = outcomes;
    summon_difficulty::record_observations(outcomes, crate::now_epoch_ms());
    summon_model::record_observations(model_outcomes, crate::now_epoch_ms());
    summon_choice::record_observations(agent_outcomes, crate::now_epoch_ms());
    // What was kept of what workers handed in is laid over the rows here, from the
    // store's book in memory, outside the ledger's view (t-32798).
    let mut next = next;
    hand_in_keep::dress(&mut next);
    for desk in next.desks.each_mut() {
        // Whether each batch's repository has the integration queue on is the project's setting,
        // laid over the desk the same way, outside the ledger's view (t-45315).
        crate::land_batch::dress_desk(desk);
        // Whether each landed task's commit is on the remote, from the answers the beat's
        // look kept (t-73910 W4-2) — no git here.
        crate::remote_landing::dress_desk(desk);
    }
    // Build, allocate and drop old rows outside the publication lock. The
    // main-thread reader holds it only long enough to clone an Arc.
    let next = Arc::new(next);
    let old = std::mem::replace(
        &mut *held.board.write().unwrap_or_else(|held| held.into_inner()),
        next,
    );
    drop(old);
}

/// Which word the BOARD's vocabulary has for a worker's recorded state.
///
/// The recorded row is the coordinator's side of the story — what it asked for
/// and has not been released from — and it is the only side that exists for a
/// worker whose pane this window never had: nothing ever reported a hook for
/// it, so there is no agent's own word to prefer. Two answers, because the
/// board only has two that matter here:
///
/// - the states that mean a terminal is running are `working`, which is the
///   coordinator's honest reading of a summons it is still waiting on;
/// - the rest — a sleeper waiting to be seated, a release nobody confirmed —
///   are `waiting`, the column for what will not move until a person moves it.
///
/// This never says `done`. Ending is the ledger's verdict, and it travels as
/// [`LedgerAgent::ledger`] where the tested rule can apply it; inventing it
/// here would be a second copy of that rule, and the copy that runs first.
fn board_word(state: zerocode_core::orchestration::WorkerState) -> &'static str {
    match state.is_live() {
        true => "working",
        false => "waiting",
    }
}

// A completed dispatch is unlinked from Worker, but remains the execution
// represented by its retained board row. Index once per run, not once per card.
fn latest_worker_dispatches(
    run: &zerocode_core::orchestration::Run,
) -> std::collections::HashMap<&str, &zerocode_core::orchestration::Dispatch> {
    let mut latest: std::collections::HashMap<&str, &zerocode_core::orchestration::Dispatch> =
        std::collections::HashMap::new();
    for dispatch in &run.dispatches {
        if latest
            .get(dispatch.worker.as_str())
            .is_none_or(|held| dispatch.started_ms >= held.started_ms)
        {
            latest.insert(dispatch.worker.as_str(), dispatch);
        }
    }
    latest
}

/// The terminal of this window `worker` sits in NOW. Pane names are reusable,
/// so a seat only belongs to the worker occupying it now — the same filter
/// `worker-list` applies for the same reason: a historical row that kept the
/// pane name must not borrow its replacement's terminal. One reading for the
/// board's rows and for a press on a quota-wall chip (t-39771).
fn seated_term(
    run: &zerocode_core::orchestration::Run,
    worker: &Worker,
    seats: &TeamSeatIndex,
) -> Option<u32> {
    seats
        .get(worker.team.as_str())
        .and_then(|team| team.get(worker.pane.as_str()))
        .copied()
        .filter(|_| {
            run.worker_in_pane(&worker.team, &worker.pane)
                .is_some_and(|current| current.id == worker.id)
        })
}

/// What this window holds of a walled worker's two seats (t-39771): its pane,
/// and the run's live coordinator seat the handover's verbs are presented from
/// — one reading for the row a chip is drawn on and for the press made on it.
fn wall_chip_seat(
    run: &zerocode_core::orchestration::Run,
    worker_term: Option<u32>,
    seats: &TeamSeatIndex,
) -> zerocode_core::orchestration::WallChipSeat {
    zerocode_core::orchestration::WallChipSeat {
        worker_here: worker_term.is_some(),
        coordinator_here: run
            .coordinator_live()
            .is_some_and(|held| seat_term(seats, &held.seat).is_some()),
    }
}

/// Every worker the ledger still holds, seat or no seat — and the work a
/// released worker finished, while it still stands.
///
/// Bounded by the ledger's OUTSTANDING rows, not its history: a released
/// worker is a summons somebody answered and is not drawn. One run in this
/// window holds sixty-five released rows beside two live ones. The one
/// exception is the last worker of a checkout nobody holds any more
/// ([`settled_workers`]) whose last attempt closed, in a run still in play,
/// while that checkout stands on disk (t-10993): its pane went with the
/// `worker_done`, but its work is still there waiting for a coordinator, and
/// a board without it showed finished work by vanishing. That row is
/// `settled`, seatless, and leaves when the checkout is reclaimed or the run
/// goes quiet — five on this machine the day it was written.
///
/// Read by the board's publisher ([`refresh_board_ledger`]) and by nothing
/// that answers a command: every reader of these rows takes the published
/// view ([`board_ledger_snapshot`]) — the session history was the last to
/// ask afresh, each time its panel was come to (t-103659).
fn ledger_agents_for_seats(ledger: &Ledger, seats: &TeamSeatIndex) -> Vec<LedgerAgent> {
    // A wall's chip stands only while the wall does: one clock for the list.
    let now_ms = crate::now_epoch_ms();
    let mut listed = Vec::new();
    // The released workers whose work may still stand (t-10993), by run and
    // worker; which of them does is asked below, once their run is in play.
    let settled: std::collections::HashMap<(&str, &str), &str> = settled_workers(ledger)
        .into_iter()
        .map(|(run, worker, at)| ((run.id.as_str(), worker.id.as_str()), at))
        .collect();
    for run in ledger.runs() {
        let latest_dispatches = latest_worker_dispatches(run);
        let in_play = desk::in_play(run);
        for worker in &run.workers {
            let finished = !worker.state.still_summoned();
            if finished
                && !(in_play
                    && settled
                        .get(&(run.id.as_str(), worker.id.as_str()))
                        .is_some_and(|at| std::path::Path::new(at).is_dir()))
            {
                continue;
            }
            // A released worker has no seat: its pane went with it.
            let term = seated_term(run, worker, seats).filter(|_| !finished);
            let dispatch = worker
                .dispatch
                .as_ref()
                .and_then(|id| run.dispatch(id))
                .or_else(|| latest_dispatches.get(worker.id.as_str()).copied());
            // Finished work is an attempt that closed; a released worker whose
            // last attempt never did has nothing here to show.
            if finished && dispatch.is_none_or(|one| one.is_open()) {
                continue;
            }
            let carried = dispatch.and_then(|one| run.task(&one.task));
            let task = carried
                .map(|held| held.display_name().to_string())
                .unwrap_or_default();
            let task_id = carried.map(|held| held.id.clone()).unwrap_or_default();
            let root = carried.and_then(|held| run.root_task(&held.id));
            let root_id = root.map(|held| held.id.clone()).unwrap_or_default();
            let root_title = root
                .map(|held| held.display_name().to_string())
                .unwrap_or_default();
            let reported = dispatch.is_some_and(|one| !one.is_open());
            let failed = dispatch.is_some_and(|one| !one.is_open() && one.succeeded == Some(false));
            let stopped = dispatch.is_some_and(|one| !one.is_open() && one.succeeded.is_none());
            let dispatch_id = dispatch.map(|one| one.id.clone()).unwrap_or_default();
            let dispatch_started_ms = dispatch.map_or(0, |one| one.started_ms);
            let retry_of = dispatch.and_then(|one| one.retry_of.clone());
            let review = carried.map(|held| run.review_of(held)).unwrap_or_default();
            let progress = (carried.is_some() || dispatch.is_some())
                .then(|| run.progress_from(carried, &review, dispatch));
            let review_since_ms = match (reported && !failed && !stopped, dispatch) {
                (true, Some(attempt)) if !review.verified => run
                    .messages()
                    .iter()
                    .filter(|one| {
                        one.kind == zerocode_core::orchestration::MessageKind::WorkerDone
                            && one.dispatch.as_deref() == Some(attempt.id.as_str())
                    })
                    .map(|one| one.created_ms)
                    .max()
                    .or(attempt.ended_ms),
                (true, Some(_)) if !review.merged && !review.nothing_to_land => review.verified_ms,
                _ => None,
            };
            // The reasons the ledger told the coordinator this attempt's head
            // is late (t-45336): read off this run's letters like the time
            // above, newest first, each reason once.
            let stalled: Vec<String> = match dispatch {
                Some(attempt) if attempt.source.is_some() => {
                    let head = attempt.source.as_deref();
                    let mut told: Vec<String> = Vec::new();
                    for one in run.messages().iter().rev().filter(|one| {
                        one.kind == zerocode_core::orchestration::MessageKind::LandingStalled
                            && one.dispatch.as_deref() == Some(attempt.id.as_str())
                    }) {
                        let said: serde_json::Value =
                            serde_json::from_str(one.body.as_str()).unwrap_or_default();
                        if said["head"].as_str() != head {
                            continue;
                        }
                        if let Some(reason) = said["reason"].as_str()
                            && !told.iter().any(|held| held == reason)
                        {
                            told.push(reason.to_string());
                        }
                    }
                    told
                }
                _ => Vec::new(),
            };
            // The attempt's failed turn while it stands (t-69010).
            let turn_failed = dispatch
                .filter(|one| one.is_open())
                .and_then(|attempt| TurnFailed::standing(run, &attempt.id));
            let wall =
                dispatch.and_then(|one| zerocode_core::orchestration::newest_wall(run, &one.id));
            // Asked only of a row with a wall: the chip is that wall's.
            let quota_wall = wall.as_ref().and_then(|_| {
                zerocode_core::orchestration::wall_chip_for(
                    run,
                    worker,
                    wall_chip_seat(run, term, seats),
                    now_ms,
                )
                .ok()
            });
            listed.push(LedgerAgent {
                run: run.id.clone(),
                worker: worker.id.clone(),
                agent: worker.agent.clone(),
                state: board_word(worker.state).to_string(),
                ledger: run
                    .seen_state_at_seat(worker, term.is_some())
                    .as_str()
                    .to_string(),
                hearing: if term.is_none() {
                    "gone"
                } else if worker.hook_unreachable_since_ms.is_some() {
                    "unreachable"
                } else {
                    // A takeover also retires readiness. This ledger-only row
                    // has no pane report with which to tell that from sound.
                    "pending"
                },
                hearing_at: if term.is_none() {
                    worker.started_ms
                } else {
                    worker
                        .hook_unreachable_since_ms
                        .unwrap_or(worker.started_ms)
                },
                checkout: worker.checkout.clone().unwrap_or_default(),
                task,
                task_id,
                root_id,
                root_title,
                reported,
                failed,
                stopped,
                settled: finished,
                session: worker.session.as_ref().map(|session| session.id.clone()),
                dispatch_id,
                dispatch_started_ms,
                retry_of,
                handed_in: dispatch.and_then(|one| one.source.clone()),
                review,
                review_since_ms,
                progress,
                stalled,
                turn_failed,
                closed: carried.and_then(|held| held.closed.clone()),
                term,
                // Finished work is dated by when its attempt ended — the
                // moment the board's card and the sidebar's clock count from.
                at: if finished {
                    dispatch
                        .and_then(|one| one.ended_ms)
                        .unwrap_or(worker.started_ms)
                } else {
                    worker.started_ms
                },
                model: worker.model.clone(),
                effort: worker.effort.clone(),
                pane: worker.pane.clone(),
                taken_over: worker.taken_over,
                asking: run.awaiting_reply(&worker.id),
                wall,
                quota_wall,
                quiet_at: worker.quiet_at,
                pane_missing_since_ms: worker.pane_missing_since_ms,
                // Read back only as far as this worker's own summons and attempt: nothing older
                // can be its words or its head's check.
                last_status: if finished {
                    None
                } else {
                    zerocode_core::orchestration::last_status(run, &worker.id, worker.started_ms)
                },
                land_check: dispatch.zip(carried).and_then(|(attempt, held)| {
                    zerocode_core::orchestration::land_check::newest_land_check(
                        run,
                        &held.id,
                        attempt.started_ms,
                    )
                }),
                cost: None,
                gate: None,
                writing: None,
                kept: None,
                release_held: (worker.state == WorkerState::Reclaimable)
                    .then(|| release_held_reason(&worker.id))
                    .flatten(),
            });
        }
    }
    listed
}

/// The runtime's current ledger revision, for a reader that wants to know
/// whether anything moved since it last looked — the beat, which tells the
/// window so surfaces reading ledger facts (the navigator's task titles and
/// review labels) follow the ledger rather than a boot-time snapshot.
/// `None` where there is no runtime to ask.
pub(crate) fn ledger_revision() -> Option<u64> {
    let held = runtime()?;
    held.actor.view().ok().map(|image| image.revision())
}

type TeamSeatIndex = std::collections::HashMap<String, std::collections::HashMap<String, u32>>;

/// The terminal of this window that the pane a seat names (`team/pane`) is,
/// or `None` where this window does not hold that pane — whether this window
/// holds the seat, and which of its panes sits in it (t-45938).
fn seat_term(seats: &TeamSeatIndex, seat: &str) -> Option<u32> {
    let (team, pane) = seat.split_once('/')?;
    seats.get(team)?.get(pane).copied()
}

fn index_team_seats(
    teams: &std::collections::HashMap<String, zerocode_core::agent_teams::Team>,
) -> TeamSeatIndex {
    let mut seats = TeamSeatIndex::new();
    for (id, team) in teams.iter() {
        let indexed = seats.entry(id.clone()).or_default();
        for pane in team.panes() {
            indexed.insert(pane.id.clone(), pane.term);
        }
    }
    seats
}

fn ledger_states_for_seats(
    ledger: &Ledger,
    seats: &TeamSeatIndex,
) -> std::collections::HashMap<u32, LedgerPaneState> {
    let mut found = std::collections::HashMap::new();
    for run in ledger.runs() {
        let latest_dispatches = latest_worker_dispatches(run);
        for worker in &run.workers {
            if !worker.state.may_occupy_pane() {
                continue;
            }
            let Some(term) = seats
                .get(worker.team.as_str())
                .and_then(|team| team.get(worker.pane.as_str()))
                .copied()
            else {
                continue;
            };
            // The seat's newest attempt, read off the run's own list: a
            // closed dispatch is unlinked from the worker row, so the row
            // cannot say when its work ended — the dispatch can.
            let work_ended_ms = latest_dispatches
                .get(worker.id.as_str())
                .and_then(|held| if held.is_open() { None } else { held.ended_ms });
            found.insert(
                term,
                LedgerPaneState {
                    ledger: worker.state.as_str().to_string(),
                    started_ms: worker.started_ms,
                    ready_by_ms: worker.ready_by_ms,
                    hook_unreachable_since_ms: worker.hook_unreachable_since_ms,
                    work_ended_ms,
                },
            );
        }
    }
    found
}

/// The opening is over, one way or the other: everybody waiting may read.
fn ledger_is_open() {
    crate::boot_timeline::mark(crate::boot_timeline::Phase::LedgerReady);
    LEDGER_GATE.open();
}

/// Put a booted runtime where every road finds it.
fn install_runtime(actor: RuntimeActor, overrides: LiveOverrides, usage: UsageSource) {
    *runtime_cell()
        .lock()
        .unwrap_or_else(|held| held.into_inner()) = Some(Arc::new(RuntimeSeat {
        actor: Arc::new(actor),
        overrides,
        cache: Arc::new(Mutex::new(LedgerCache::default())),
        board: std::sync::RwLock::default(),
        pane_reconciler: Mutex::new(PaneReconciler::default()),
        usage,
        stalls: Arc::default(),
        moves: Arc::default(),
    }));
    // The first picture reads the team table, which somebody waiting for this
    // runtime may hold: they are let through before it is drawn.
    ledger_is_open();
    refresh_board_ledger();
}

/// This window's host generation, minted once at boot.
///
/// Every effect the journal reserves is bound to the epoch that reserved it,
/// so an operation recovered by a LATER window can prove the one thing that
/// is true of it — the backend that was walking it is gone — instead of
/// guessing what that backend reached.
static HOST_EPOCH: OnceLock<String> = OnceLock::new();

pub(crate) fn host_epoch() -> Option<&'static str> {
    HOST_EPOCH.get().map(String::as_str)
}

/// Where the window's black box lives — the data root [`prepare`] was given.
///
/// One writer, one sentence, and only for the settlements that have no
/// second chance in this window: `terminal_gone` runs once, right before
/// `forget_term` takes away the seat that names the worker, so a settlement
/// the store refuses there is a dispatch held open until the next boot with
/// no line anywhere saying why. The old road's whole-ledger save healed
/// that by accident; the actor's row-writes do not, so the black box is the
/// honest remainder.
static BLACKBOX: OnceLock<std::path::PathBuf> = OnceLock::new();

/// Whether this process has said its goodbye's road line (t-6428). The
/// goodbye is heard up to three times on one way out — a close, the
/// embedded browser's own `app.exit(0)`, tauri's `Exit` — and the road is
/// said once; the workers are named whenever a call still finds them.
static GOODBYE_SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The authority store this window opened, for readers that only read it.
///
/// Set once, where the store is opened, and never derived a second time: a
/// reader that rebuilt `<data root>/authority/authority.sqlite` for itself
/// would be a second authority for where the store lives, and the first time
/// the vault moved the two would disagree. `None` is a window whose runtime
/// never started, which every reader answers as "there is no store here".
static AUTHORITY_STORE: OnceLock<std::path::PathBuf> = OnceLock::new();
static TERMINAL_EXITS: OnceLock<zerocode_orchestrator::terminal_exit::TerminalExitJournal> =
    OnceLock::new();

pub(crate) fn terminal_exit_journal()
-> Option<&'static zerocode_orchestrator::terminal_exit::TerminalExitJournal> {
    ledger_opened();
    TERMINAL_EXITS.get()
}

/// Where this window's authority store is, when it has one.
pub(crate) fn authority_store_path() -> Option<std::path::PathBuf> {
    ledger_opened();
    AUTHORITY_STORE.get().cloned()
}

/// The ledger's own rows, as this window holds them.
///
/// An `Arc` clone of the image cached for the current revision — the same one
/// every board paint reads — so a caller takes the runtime's lock for the
/// clone and not for whatever it does with the rows afterwards. `None` is a
/// window with no orchestration runtime, which readers answer as an absence
/// of the SOURCE, never as a fact about any checkout.
pub(crate) fn ledger_image() -> Option<Arc<Ledger>> {
    let held = runtime()?;
    let image = held.actor.view().ok()?;
    Some(cached_ledger(&held, &image))
}

/// Says once, in the window's log, how this window's first ledger write went:
/// whether its lists took the digests the store's open made, and how many rows
/// that write digested (t-85378). Numbers alone. A saving nobody can see gone
/// is one that can go without anybody knowing, as it did once already.
fn note_first_write(image: &RuntimeImage) {
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let Some(first) = image.first_write() else {
        return;
    };
    if SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let Some(root) = BLACKBOX.get() else { return };
    crate::note_window_event(
        root,
        &format!(
            "orchestration: first ledger write after the open: lists carried={} rows digested={}",
            u8::from(first.lists_carried),
            first.rows_digested
        ),
    );
}

fn note_ledger_unwritten(what: &str) {
    let Some(root) = BLACKBOX.get() else { return };
    crate::note_window_event(root, &format!("orchestration: {what} was not written"));
}

/// The pointer had mail to name and did not name it, and why.
///
/// Two reasons reach here and they are the same news: mail is waiting, the one
/// mechanism that tells a pane about it without being asked did not fire, and
/// until this line existed nothing anywhere said so. Said once per pane per
/// watermark — a beat is a second long, and a line a second would bury the
/// very thing it reports — which is what the marks in [`pointed`] are for.
///
/// `check` still owns delivery either way: this is the window admitting its
/// advice did not go out, never the ledger giving up on the mail.
/// A pointer left where a working pane's own hook will collect it.
///
/// Written once per watermark rather than per beat — [`park`] answers whether
/// the shelf changed — so a long turn costs one line and not one line a
/// second. It is deliberately a different sentence from the typed road's: a
/// reader looking for why nothing was typed into a composer needs to find the
/// answer, and "nothing was typed because the agent is being told a better
/// way" is that answer.
///
/// [`park`]: crate::orchestration_pointer_mailbox::park
fn note_pointer_parked(run: &str, address: &str, term: u32) {
    let Some(root) = BLACKBOX.get() else { return };
    crate::note_window_event(
        root,
        &format!(
            "orchestration: mail waiting for {address} in {run} is parked for \
             terminal {term}'s own turn-end hook; no composer was used"
        ),
    );
}

/// Mail waiting for a worker whose pane the person took over: the window
/// types nothing there, and says so once per message (t-21565).
fn note_pointer_held_by_takeover(run: &str, address: &str, term: u32) {
    let Some(root) = BLACKBOX.get() else { return };
    crate::note_window_event(
        root,
        &format!(
            "orchestration: mail waiting for {address} in {run} was not pointed at \
             terminal {term}: its person took the pane over, so it is theirs and \
             nothing is typed there; `check` reads the mail"
        ),
    );
}

/// A parked pointer whose hook never came for it.
///
/// The other half of [`note_pointer_parked`], and the line a reader needs when
/// the native road quietly does not work on some machine: it says the window
/// tried the road that needs no keystroke, waited, and went back to the one
/// that does. Written once per abandonment, because the pointer is taken away
/// in the same breath.
fn note_pointer_uncollected(run: &str, address: &str, term: u32) {
    let Some(root) = BLACKBOX.get() else { return };
    crate::note_window_event(
        root,
        &format!(
            "orchestration: terminal {term}'s turn-end hook never collected the \
             pointer for {address} in {run}; the composer road has it back"
        ),
    );
}

/// A hook DID collect the pointer — the agent was shown it — and the mail is
/// still unread once the offer's minute ran out (t-14585).
///
/// Not [`note_pointer_uncollected`]'s fact, and until this line existed it
/// wore that one's words: the log said the hook never collected a pointer
/// the hook had shown every turn, and a reader went looking for a broken
/// hook road that was working. Collecting is the window's to observe; reading
/// the mail is only the ledger's `check` to prove.
fn note_pointer_collected_unread(run: &str, address: &str, term: u32) {
    let Some(root) = BLACKBOX.get() else { return };
    crate::note_window_event(
        root,
        &format!(
            "orchestration: terminal {term}'s hook collected the pointer for \
             {address} in {run}, and the mail is still unread a minute on; the \
             composer road has it back"
        ),
    );
}

/// Mail is waiting for a pane whose own last answer was a wall, and the
/// pointer holds its line back (t-6560).
///
/// Said when the hold begins — for this mail, at this pane — and not once a
/// beat: the reader looking for why a coordinator at its limit was not told
/// about its mail needs the wall's own words and how long the window will
/// wait on them, once.
fn note_pointer_walled(
    run: &str,
    address: &str,
    term: u32,
    wall: &crate::quota_wall::PaneWall,
    now_ms: i64,
) {
    let Some(root) = BLACKBOX.get() else { return };
    let minutes =
        zerocode_core::orchestration::minutes_up(wall.stands_until_ms.saturating_sub(now_ms));
    crate::note_window_event(
        root,
        &format!(
            "orchestration: mail waiting for {address} in {run} is held at terminal \
             {term}: its last answer was its {} wall (\"{}\"), and a line typed there \
             would only meet it again — nothing is typed until it answers again, or \
             for {minutes} min at most",
            wall.cause.word(),
            wall.line.as_str()
        ),
    );
}

/// A held pointer's wall stopped standing: the pane is pointed at again, once.
fn note_pointer_wall_lifted(
    run: &str,
    address: &str,
    term: u32,
    cause: crate::quota_wall::StallCause,
) {
    let Some(root) = BLACKBOX.get() else { return };
    crate::note_window_event(
        root,
        &format!(
            "orchestration: terminal {term}'s {} wall stopped standing; the pointer \
             for {address} in {run} is offered again",
            cause.word()
        ),
    );
}

/// A held pointer's wall came down before its own window ran out
/// (t-123972): the login the pane runs as read under it after the wall was
/// written. The pane is pointed at once; the same wall met again after this
/// line is held for its own window.
fn note_pointer_wall_came_down(
    run: &str,
    address: &str,
    term: u32,
    wall: &crate::quota_wall::PaneWall,
    reading: &zerocode_core::orchestration::Headroom,
) {
    let Some(root) = BLACKBOX.get() else { return };
    let after =
        zerocode_core::orchestration::minutes_up(reading.updated_at_ms.saturating_sub(wall.at_ms));
    crate::note_window_event(
        root,
        &format!(
            "orchestration: terminal {term}'s {} wall came down before its own window ran \
             out — the login it runs as read {}% of its {} window {after} min after the \
             wall was written — and mail waiting for {address} in {run} is pointed at \
             once; the same wall met again after this line is held for its own window",
            wall.cause.word(),
            reading.used_percent,
            reading.window.as_str(),
        ),
    );
}

/// Mail is waiting for a pane held mid-turn inside its own question
/// ([`Standing::Asking`], t-8938). Said when the hold begins — for this mail,
/// at this pane — so a reader looking for why nothing was parked finds the
/// wait that held it.
fn note_pointer_asking(run: &str, address: &str, term: u32) {
    let Some(root) = BLACKBOX.get() else { return };
    crate::note_window_event(
        root,
        &format!(
            "orchestration: mail waiting for {address} in {run} is held at terminal \
             {term}: it is waiting in its own turn on a question it asked — nothing \
             is parked or typed until that wait or that turn ends"
        ),
    );
}

/// A pane's hold on its own question ended: the pointer is offered again.
fn note_pointer_asking_ended(run: &str, address: &str, term: u32) {
    let Some(root) = BLACKBOX.get() else { return };
    crate::note_window_event(
        root,
        &format!(
            "orchestration: terminal {term} is no longer held in its own question; \
             the pointer for {address} in {run} is offered again"
        ),
    );
}

fn note_pointer_silent(run: &str, address: &str, term: u32, why: &str) {
    let Some(root) = BLACKBOX.get() else { return };
    crate::note_window_event(
        root,
        &format!(
            "orchestration: mail waiting for {address} in {run} could not be \
             pointed at terminal {term} {why}"
        ),
    );
}

/// Mail is waiting for a holder this window has no seat for at all.
///
/// The sibling of [`note_pointer_silent`] for the case that has no terminal to
/// name. The pane table is process memory: a window that restarts comes back
/// with it empty, so every address of every run it was carrying is suddenly
/// seatless — and until this line existed, the pointer's loop simply had
/// nothing to iterate and the mail piled up in a silence that no surface, no
/// log and no verb reported.
///
/// Said once per address per watermark, like every other line here: a beat is
/// a second long, and a run left seatless overnight would otherwise write the
/// same sentence thirty thousand times.
///
/// `check` still owns delivery: this mail is not lost, it is unannounced. A
/// pane that comes back and binds to the run reads all of it.
fn note_seatless_mail(run: &str, address: &str) {
    let Some(root) = BLACKBOX.get() else { return };
    crate::note_window_event(
        root,
        &format!(
            "orchestration: mail waiting for {address} in {run} has no seat in \
             this window — nothing can be pointed at it until a pane binds to \
             the run; open that agent's conversation in a pane here again"
        ),
    );
}

/// A conversation bound to `run` came back into the pane at `term`, and the
/// run's empty chair is sat from there (t-21908). Its sleeping workers are asked
/// for their seats next, the way a restored coordinator tab asks at mount.
fn note_chair_sat(run: &str, term: u32) {
    let Some(root) = BLACKBOX.get() else { return };
    crate::note_window_event(
        root,
        &format!(
            "orchestration: run {run}'s empty coordinator chair was sat again from \
             terminal {term}; its sleeping workers are asked for their seats"
        ),
    );
}

/// The facts this window has already said once, in this process, keyed by the
/// facts themselves. A beat is a second long, so a repeat is the same line
/// over again (t-21908).
fn said_once() -> &'static Mutex<std::collections::HashSet<String>> {
    static TOLD: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    TOLD.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// A conversation bound to `run` stands in terminal `term`, and the run's live
/// chair stays with `holder`: this same conversation, still open in the pane
/// at terminal `twin`, or a pane this conversation did not sit (`None`). The
/// chair is not taken from its holder, and the person is told once which pane
/// holds it (t-21908): a beat is a second long, so a repeat of the same fact
/// is the same line over again. The line names the HOLDER — until t-57705 it
/// named this pane's own chair, and the `--from` it suggested was refused.
fn tell_chair_held_once(run: &str, holder: &str, term: u32, twin: Option<u32>) {
    let key = format!("{run}\u{1f}{holder}\u{1f}{term}");
    let first = said_once()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .insert(key);
    if !first {
        return;
    }
    let Some(root) = BLACKBOX.get() else { return };
    let line = match twin {
        Some(open) => format!(
            "orchestration: run {run}'s coordinator seat stays with pane {holder} (terminal \
             {open}), where the same conversation is still open; terminal {term} did not take \
             it. To move it here, close the pane of terminal {open} or run-takeover --run {run} \
             --from {holder} --reason <why>"
        ),
        None => format!(
            "orchestration: run {run}'s coordinator seat is held by pane {holder}, which this \
             conversation did not sit; terminal {term} did not take it. To replace that holder: \
             run-takeover --run {run} --from {holder} --reason <why>"
        ),
    };
    crate::note_window_event(root, &line);
}

/// A conversation bound to `run` stands in terminal `term`, and the run's empty
/// chair waits for the conversation that held it
/// ([`zerocode_core::orchestration::Ledger::chair_awaits_its_holder`]). Said
/// once per run and pane, like [`tell_chair_held_once`]: the beat asks every
/// second, and the fact holds until that conversation comes back or the grace
/// runs out.
fn tell_chair_awaits_holder_once(run: &str, term: u32) {
    let first = said_once()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .insert(format!("awaits\u{1f}{run}\u{1f}{term}"));
    if !first {
        return;
    }
    let Some(root) = BLACKBOX.get() else { return };
    crate::note_window_event(
        root,
        &format!(
            "orchestration: run {run}'s empty coordinator chair waits for the conversation that \
             held it, for {} min after it was vacated; terminal {term}, another conversation \
             bound to the run, did not take it. To sit there now: run-use {run}",
            zerocode_core::orchestration::minutes_up(RESEAT_GRACE_MS)
        ),
    );
}

/// Why a run's live chair is no longer its conversation's pane in this window
/// (t-57705): the three facts on which the chair follows its conversation
/// into the pane it went on in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SeatLeft {
    /// No pane by the chair's name stands in this window's table.
    Gone,
    /// The chair's pane shows another conversation now.
    Another,
    /// The person closed the chair's pane, and its agent kept running.
    Closed,
}

impl SeatLeft {
    /// The fact, as the pane the chair left reads it in its handoff receipt
    /// and the window's log says it after the move.
    const fn why(self) -> &'static str {
        match self {
            Self::Gone => "the pane this seat was sat from is not in the window any more",
            Self::Another => "the pane this seat was sat from shows another conversation now",
            Self::Closed => {
                "the pane this seat was sat from was closed while its agent kept running"
            }
        }
    }
}

/// What the beat makes of a run's live chair for a conversation the ledger
/// binds to that run, standing in another leader pane (t-57705).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chair {
    /// The chair follows the conversation into its pane.
    Follows(SeatLeft),
    /// The chair stays: its holder is this same conversation, still open in
    /// the pane at this terminal — a twin the person has in front of them,
    /// whose seat is theirs to move.
    Twin(u32),
    /// The chair stays: the holder is not this conversation, or nothing here
    /// says which conversation it is.
    Held,
    /// The pane this conversation shows in is itself closed: no tab shows it,
    /// so nothing moves into it and nobody is told about it.
    Unseen,
}

/// Where `holder` — a run's live chair — stands for `conversation`, which the
/// ledger binds to that run and which shows in the leader pane at `here`.
///
/// The chair follows only its OWN conversation: a seat whose recorded actor is
/// another one, or none, is somebody's to replace by `run-takeover`. And only
/// out of a pane that is no longer that conversation's pane in this window —
/// a pane the table does not hold, a pane showing another conversation, or a
/// pane the person closed while its agent ran on (2026-10-15 19:15 and
/// 2026-10-16 07:29, both at a quota wall). A pane the conversation still
/// shows in a tab is a twin, and stays (t-21908). A conversation in a pane
/// that is itself closed takes nothing: the person is not looking at it.
fn chair_for(
    host: &dyn Host,
    tables: &std::collections::HashMap<String, zerocode_core::agent_teams::Team>,
    holder: &zerocode_core::orchestration::CoordinatorSeat,
    conversation: &str,
    here: u32,
) -> Chair {
    if host.pane_detached(here) {
        return Chair::Unseen;
    }
    if holder.actor.as_deref() != Some(conversation) {
        return Chair::Held;
    }
    let Some(term) = holder
        .seat
        .split_once('/')
        .and_then(|(team, pane)| tables.get(team)?.term_of(pane))
    else {
        return Chair::Follows(SeatLeft::Gone);
    };
    if term == here {
        return Chair::Held;
    }
    match host.actor_for(term) {
        Some(shown) if shown != conversation => Chair::Follows(SeatLeft::Another),
        _ if host.pane_detached(term) => Chair::Follows(SeatLeft::Closed),
        _ => Chair::Twin(term),
    }
}

/// A run's live chair followed its conversation from the pane `from` into the
/// pane at terminal `term` (t-57705). Said once per move: the next beat finds
/// the chair where the conversation is.
fn note_seat_followed(run: &str, from: &str, term: u32, left: SeatLeft) {
    let Some(root) = BLACKBOX.get() else { return };
    crate::note_window_event(
        root,
        &format!(
            "orchestration: run {run}'s coordinator seat followed its conversation from pane \
             {from} to terminal {term}: {}",
            left.why()
        ),
    );
}

/// The terminals whose pane the person closed while the agent in it kept
/// running (t-57705), as the window's surface reports them
/// (`note_term_detached`): no tab shows them, and their programs go on with
/// their conversations. Keyed by a terminal number this process never mints
/// twice, and emptied of a terminal when it ends ([`forget_detached_term`]).
fn detached_terms() -> &'static Mutex<std::collections::HashSet<u32>> {
    static DETACHED: OnceLock<Mutex<std::collections::HashSet<u32>>> = OnceLock::new();
    DETACHED.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// The surface says the pane at `term` was closed with its agent left running
/// (`detached`), or brought back into a tab. Answers whether the fact changed.
pub(crate) fn note_term_detached(term: u32, detached: bool) -> bool {
    let mut held = detached_terms()
        .lock()
        .unwrap_or_else(|held| held.into_inner());
    if detached {
        held.insert(term)
    } else {
        held.remove(&term)
    }
}

/// Whether the person closed the pane at `term` and left its agent running.
pub(crate) fn term_detached(term: u32) -> bool {
    detached_terms()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .contains(&term)
}

/// A terminal ended, so nothing of it stands detached any more.
pub(crate) fn forget_detached_term(term: u32) {
    note_term_detached(term, false);
}

/// A sleeper the window could not seat again in its pane, and the refusal that
/// said why (t-21908). A refusal used to pass in silence, so its mail waited
/// with nobody told why; now the reason is written down once per worker and
/// reason, and the mail stays where it is.
fn tell_reseat_refused_once(worker: &str, why: &str) {
    let reason: String = why
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect();
    let key = format!("reseat\u{1f}{worker}\u{1f}{reason}");
    let first = said_once()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .insert(key);
    if !first {
        return;
    }
    let Some(root) = BLACKBOX.get() else { return };
    crate::note_window_event(
        root,
        &format!("orchestration: sleeping worker {worker} was not put back in its pane: {reason}"),
    );
}

/// No road would carry the advice: the native fast path is a hint that falls
/// back, and the fallback is a write at a pty. When BOTH decline there is
/// nothing left to try. The beat still retries on the next tick.
const NO_ROAD_CARRIED_IT: &str = "by any road";

/// Nothing has ever been heard from this pane, so it can never pass the
/// pointer's first door — see [`pane_turns`]. An agent whose hooks are not
/// installed reports nothing, ever.
const NOTHING_WAS_EVER_HEARD: &str = "— the window has heard nothing from this pane";

/// The pane's last turn ended under a person's hand, which makes it theirs.
/// Only their next finished turn hands it back, so unlike a running turn this
/// does not come undone on its own.
const THE_PERSON_HOLDS_IT: &str = "— a person interrupted the last turn in it";

/// The pane's last turn ended at rest, and then its agent left: the pane's own
/// shell is in front ([`Host::shell_in_front`]). Advice typed there would run
/// as a command, so nothing is typed until an agent holds the terminal again.
const NO_AGENT_IN_FRONT: &str = "— its shell is in front; the agent that ended the last turn left";

/// The pane's turn is under way, or a question of its own is parked in it —
/// [`pane_turn_began`] writes both down as running.
const A_TURN_IS_RUNNING: &str = "— a turn is under way in it";

/// Why the window may not type at a pane's composer on its own: one per door
/// [`composer_at_rest`] keeps — a code a person's screen says in its own
/// language (t-47935), and the sentence the window's log and a coordinator
/// read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ComposerBusy {
    NeverHeard,
    HeldByPerson,
    ShellInFront,
    TurnRunning,
}

impl ComposerBusy {
    const fn sentence(self) -> &'static str {
        match self {
            Self::NeverHeard => NOTHING_WAS_EVER_HEARD,
            Self::HeldByPerson => THE_PERSON_HOLDS_IT,
            Self::ShellInFront => NO_AGENT_IN_FRONT,
            Self::TurnRunning => A_TURN_IS_RUNNING,
        }
    }
}

/// Whether the window may type at this pane's composer on its own, off the
/// turn facts it measured: `Ok` for a pane whose last turn ended at rest with
/// its agent still in front, and otherwise the reason it may not.
///
/// ONE reading for the two producers that type unasked — the mail pointer
/// ([`point_at_waiting_mail`]) and the transient-error continuation
/// ([`resume_stalled_workers`]) — so a door one of them learns to respect is
/// a door both keep. Only a measured, uninterrupted end licenses a keystroke
/// (see [`pane_turns`]); a turn ended by the person's hand is theirs, a pane
/// never heard from may have no hook at all, and a shell in front would run
/// the words as a command.
fn composer_at_rest(
    host: &dyn Host,
    term: u32,
    heard: Option<PaneTurn>,
) -> Result<(), ComposerBusy> {
    match heard {
        Some(PaneTurn::Ended { interrupted: false }) => {
            if host.shell_in_front(term) {
                Err(ComposerBusy::ShellInFront)
            } else {
                Ok(())
            }
        }
        Some(PaneTurn::Ended { interrupted: true }) => Err(ComposerBusy::HeldByPerson),
        Some(PaneTurn::Running { .. }) => Err(ComposerBusy::TurnRunning),
        None => Err(ComposerBusy::NeverHeard),
    }
}

/// Whether `term`'s last turn ended at rest by the window's own measure — the
/// reading [`composer_at_rest`] gives the two producers that type unasked,
/// asked by the third that acts between turns: an account switch moving a
/// pane to the account its default moved to (t-46106). The turn as heard,
/// never as a silent screen would guess it: a pane is closed on this answer.
pub(crate) fn turn_rests(host: &dyn Host, term: u32) -> bool {
    let heard = pane_turns()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .get(&term)
        .copied();
    composer_at_rest(host, term, heard).is_ok()
}

/// The one pane table, as the actor borrows it: the process-global team
/// table, under its own lock, with the pane capabilities beside it.
///
/// The actor plans UNDER this lock, which is what closes the gap between a
/// capability check and the plan it authorizes — the same generation of the
/// same lock holds both. The disk is never touched inside these closures.
struct ShellPaneTable;

impl PaneTable for ShellPaneTable {
    fn incarnation(
        &self,
        team: &str,
        pane: &str,
    ) -> Option<zerocode_core::agent_teams::PaneIncarnation> {
        let teams = crate::agent_teams::teams();
        let term = teams.get(team)?.term_of(pane)?;
        let capability = crate::agent_teams::current_pane_capability(team, pane)?;
        Some(zerocode_core::agent_teams::PaneIncarnation { term, capability })
    }

    fn with_team(
        &self,
        team: &str,
        action: &mut dyn FnMut(Option<&mut zerocode_core::agent_teams::Team>),
    ) {
        let mut held = crate::agent_teams::teams();
        action(held.get_mut(team));
    }

    fn with_seat_of_term(&self, term: u32, action: &mut dyn FnMut(Option<(&str, &str)>)) {
        let held = crate::agent_teams::teams();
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

    fn attention_stands(&self, term: u32, since_ms: i64) -> bool {
        pane_attention()
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .get(&term)
            == Some(&Some(since_ms))
    }

    fn with_pane_authority(
        &self,
        team: &str,
        pane: &str,
        presented: &str,
        action: &mut dyn FnMut(Option<&mut zerocode_core::agent_teams::Team>),
    ) {
        let mut held = crate::agent_teams::teams();
        action(crate::agent_teams::authorized_team_mut(
            &mut held, team, pane, presented,
        ));
    }
}

/// The launcher the actor holds: [`Catalog`], read through the overrides
/// cell so the person's launch settings reach a launcher that was moved into
/// the actor at boot.
struct LiveCatalog {
    overrides: Arc<Mutex<Vec<(String, LaunchOverride)>>>,
    /// The window's data root, where each conversation's launch limits are
    /// kept for its resume (t-112277, `conversation_limits`).
    limits_root: PathBuf,
    /// Where the ledger's store lives — the volume a `--worktree` summons is
    /// measured against, because that is the volume an `ENOSPC` would take
    /// the ledger down on.
    ledger_dir: PathBuf,
    headroom: HeadroomSource,
    usage: UsageSource,
}

/// Where a runtime reads the provider gauges it reports to the ledger.
///
/// The product reads the window's own usage caches — the same snapshots the
/// status bar shows, filled by the window's poll and by nothing on this road.
/// Tests hand the rows over: a summons judged against whatever the
/// developer's account stood at that minute would be a summons judged by luck.
#[derive(Clone)]
enum UsageSource {
    Cached {
        local_data_root: PathBuf,
    },
    /// Rows a test handed over — behind a lock, because a wall is reached
    /// AFTER a summons, and a scenario has to be able to move the number
    /// between the two without rebooting the window.
    #[cfg(test)]
    Fixed(Arc<Mutex<Vec<(&'static str, crate::usage::ProviderUsage)>>>),
}

#[cfg(test)]
impl UsageSource {
    fn fixed(rows: Vec<(&'static str, crate::usage::ProviderUsage)>) -> Self {
        Self::Fixed(Arc::new(Mutex::new(rows)))
    }

    /// Replace every row — the provider's number moving under a live pane.
    fn replace(&self, rows: Vec<(&'static str, crate::usage::ProviderUsage)>) {
        if let Self::Fixed(held) = self {
            *held.lock().unwrap_or_else(|held| held.into_inner()) = rows;
        }
    }
}

/// The cache one gauge name reads, by the name `quota_gauge_for` answers.
///
/// A lookup and nothing else — the accessor hands back the process-global
/// cell the poll writes, loading the last snapshot off disk the first time it
/// is asked (a file read, never a request). A name outside this table is a
/// gauge this window does not keep.
fn cached_usage(
    local_data_root: &Path,
    gauge: &str,
) -> Option<&'static Mutex<Option<crate::usage::ProviderUsage>>> {
    use crate::usage_runtime as caches;
    Some(match gauge {
        "claude" => caches::claude_usage_cache(local_data_root),
        "codex" => caches::codex_usage_cache(local_data_root),
        "opencode" => caches::opencode_usage_cache(local_data_root),
        "grok" => caches::grok_usage_cache(local_data_root),
        "kimi" => caches::kimi_usage_cache(local_data_root),
        _ => return None,
    })
}

/// One snapshot as a [`zerocode_core::orchestration::Headroom`]: the binding
/// window is the fullest of session, week and month, session first on a tie.
///
/// A snapshot with no window figures — a failed read, a signed-out account —
/// is `None`: "nobody knows" is what it says, and 0% is what it must not.
pub(crate) fn headroom_of(
    snapshot: &crate::usage::ProviderUsage,
) -> Option<zerocode_core::orchestration::Headroom> {
    use zerocode_core::orchestration::{Headroom, QuotaWindow};
    let (window, figures) = [
        (QuotaWindow::Session, snapshot.session.as_ref()),
        (QuotaWindow::Weekly, snapshot.weekly.as_ref()),
        (QuotaWindow::Monthly, snapshot.monthly.as_ref()),
    ]
    .into_iter()
    .filter_map(|(window, figures)| figures.map(|held| (window, held)))
    // `max_by_key` keeps the LAST maximum; the fold keeps the first, so a
    // session and a week both at 98% report the session.
    .fold(
        None,
        |best: Option<(QuotaWindow, &crate::usage::UsageWindow)>, next| match best {
            Some(held) if held.1.used_percent >= next.1.used_percent => Some(held),
            _ => Some(next),
        },
    )?;
    Some(Headroom {
        provider: snapshot.provider.clone(),
        used_percent: figures.used_percent,
        window,
        resets_at_ms: figures.resets_at,
        updated_at_ms: snapshot.updated_at,
        status: snapshot.status.clone(),
        failure_kind: snapshot.failure_kind,
    })
}

/// Where a runtime gets the disk headroom it reports to the ledger.
///
/// The product measures the volume holding its authority store. Tests name
/// their disk explicitly: consulting the developer's filesystem would make a
/// scenario's answer depend on what else happened to be built that day.
#[derive(Clone, Copy)]
enum HeadroomSource {
    Measured,
    #[cfg(test)]
    Fixed(u64),
}

/// Whether the justfile of `checkout` writes the recipe a worker runs before it
/// hands in. `just` reads either spelling of the name.
fn checkout_has_pre_handin_recipe(checkout: &Path) -> bool {
    ["justfile", "Justfile"].iter().any(|name| {
        std::fs::read_to_string(checkout.join(name))
            .is_ok_and(|text| zerocode_core::orchestration::evidence::has_pre_handin_recipe(&text))
    })
}

impl Launcher for LiveCatalog {
    /// The summon seat's own pick for `--agent auto` — the live road to it.
    /// Until t-11989 only [`Catalog`] answered this, and the actor holds a
    /// `LiveCatalog`: every `--agent auto` in the window was refused by the
    /// trait's default, whatever the seat's mode said.
    fn difficulty_profile(
        &self,
        agent: &str,
        difficulty: &str,
        origin: [&str; 3],
    ) -> Result<Option<zerocode_core::summon_difficulty::lineup::Row>, String> {
        summon_difficulty::profile(agent, difficulty, origin)
    }

    fn summon_rows(
        &self,
        agent: &str,
    ) -> Option<Vec<zerocode_core::summon_difficulty::lineup::Row>> {
        summon_difficulty::rows(agent)
    }

    fn summon_judgment(&self) -> Option<zerocode_core::orchestration::SummonJudgment> {
        Some(summon_difficulty::judgment())
    }

    fn model_facts(
        &self,
        agent: &str,
        origin: [&str; 3],
    ) -> Option<zerocode_core::summon_model::Facts> {
        summon_difficulty::model_facts(agent, origin)
    }

    /// The lineup this window holds, peeked inside the actor (t-46882).
    fn current_release(&self, agent: &str, model: &str) -> Option<String> {
        current_release(agent, model)
    }

    fn choose_assign(
        &self,
        asked: &zerocode_core::summon_assign::AssignAsk,
        origin: [&str; 3],
    ) -> zerocode_core::summon_assign::Receipts {
        summon_assign::choose(asked, origin)
    }

    fn command_for(&self, agent: &str, prompt: &str, tuning: &[String]) -> Result<String, String> {
        let overrides = self
            .overrides
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .clone();
        Catalog::new(overrides).command_for(agent, prompt, tuning)
    }

    /// The person's own setting, read off a cell — a lookup, as this trait
    /// requires of everything the actor asks under the ledger.
    fn workers_refuse_unwatched_prompts(&self) -> bool {
        workers_refuse_prompts()
    }

    /// The person's 「에이전트 판끼리 편지」 switch, read off its cell.
    fn peer_mail_on(&self) -> bool {
        peer_room::peer_mail()
    }

    /// The agent panes of `project` as the mail pass last read them.
    fn live_panes(
        &self,
        project: Option<&str>,
    ) -> Option<Vec<zerocode_core::orchestration::room::PeerPane>> {
        peer_room::live_panes(project)
    }

    /// When the person last typed in a pane, read off the mail pass's cells.
    fn person_input_ms(&self, seat: &str) -> Option<i64> {
        peer_room::person_input_ms(seat)
    }

    fn command_for_resume(
        &self,
        agent: &str,
        session: &zerocode_core::ProviderSession,
        nudge: &str,
        tuning: &[String],
    ) -> Result<String, String> {
        let overrides = self
            .overrides
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .clone();
        Catalog::new(overrides)
            .keeping_limits_in(&self.limits_root)
            .command_for_resume(agent, session, nudge, tuning)
    }

    fn presence(&self) -> Option<Vec<zerocode_core::AgentPresence>> {
        machine_presence()
    }

    /// What the window last saw of the agent's binary and login (t-3996) —
    /// peeked, never probed: the actor is holding the ledger, and a witness
    /// that spawns `security` or `gh` under it would stall every verb. A
    /// stale row is refreshed on its own thread for the next reader.
    fn readiness(&self, agent: &str) -> Option<zerocode_core::readiness::AgentReadinessSnapshot> {
        crate::readiness_runtime::observe(agent)
    }

    /// What the agent's models were last read as (t-124593): its own CLI's
    /// list or zo's catalog, from the lineup the summons reads — peeked,
    /// never asked here; an old read sends one more for the next reader.
    fn model_list(&self, agent: &str) -> Option<zerocode_core::cli_models::Snapshot> {
        crate::summon_lineup::models_of(agent)
    }

    /// One `stat`, no subprocess — the actor is holding the ledger. A path
    /// that is not a directory is a checkout that is gone; a path that is
    /// one may still be refused by the placement road for its own reasons.
    fn checkout_present(&self, path: &str) -> Option<bool> {
        Some(Path::new(path).is_dir())
    }

    fn pre_handin_recipe(&self, origin: [&str; 3]) -> bool {
        summon_difficulty::origin_has_pre_handin_recipe(origin)
    }

    fn worktree_headroom(&self) -> Option<zerocode_core::orchestration::DiskHeadroom> {
        let free_bytes = match self.headroom {
            HeadroomSource::Measured => free_bytes_at(&self.ledger_dir)?,
            #[cfg(test)]
            HeadroomSource::Fixed(free_bytes) => free_bytes,
        };
        Some(zerocode_core::orchestration::DiskHeadroom {
            free_bytes,
            at: self.ledger_dir.display().to_string(),
        })
    }

    /// The gauge, read off the cache the status bar reads — and nothing
    /// fetched: no scan, no subprocess, no request. `MIN_REFETCH` is the
    /// poll's rule and is honoured here by construction, since this road
    /// never asks a provider at all. The cache cell is a leaf lock held for
    /// one clone, inside the actor that is already holding the ledger.
    fn provider_headroom(
        &self,
        agent: &str,
        model: Option<&str>,
    ) -> Option<zerocode_core::orchestration::Headroom> {
        usage_headroom(&self.usage, agent, model)
    }
}

/// The gauge `agent` (launched with `model`) draws on, read off `usage` —
/// the one reading both the launcher's probe and the beat's witness make,
/// so the summons and the wall are judged against the same number.
fn usage_headroom(
    usage: &UsageSource,
    agent: &str,
    model: Option<&str>,
) -> Option<zerocode_core::orchestration::Headroom> {
    with_usage_headroom(usage, agent, model, |headroom| headroom)
}

/// The same cache read, with its writer excluded through the committed effect.
fn with_usage_headroom<R>(
    usage: &UsageSource,
    agent: &str,
    model: Option<&str>,
    read: impl FnOnce(Option<zerocode_core::orchestration::Headroom>) -> R,
) -> R {
    with_usage_headroom_of_account(usage, agent, model, None, read)
}

/// The gauge of the LOGIN a pane runs as (t-7538), for the wall witness: a
/// pane the window launched as account A keeps A's login after the default
/// moves to B, so its wall is A's number and not B's — and only the reading
/// stamped with the login A named when the pane started (astra R6): an id
/// that has since come to name another login has another login's number.
/// With no login recorded — a pane opened before the record existed, or one
/// this window did not launch — the provider's gauge answers as it always
/// has.
fn usage_headroom_of_account(
    usage: &UsageSource,
    agent: &str,
    model: Option<&str>,
    pane: Option<&crate::agent_teams::PaneLogin>,
) -> Option<zerocode_core::orchestration::Headroom> {
    with_usage_headroom_of_account(usage, agent, model, pane, |headroom| headroom)
}

fn with_usage_headroom_of_account<R>(
    usage: &UsageSource,
    agent: &str,
    model: Option<&str>,
    pane: Option<&crate::agent_teams::PaneLogin>,
    read: impl FnOnce(Option<zerocode_core::orchestration::Headroom>) -> R,
) -> R {
    let Some(gauge) = zerocode_core::orchestration::quota_gauge_for(agent, model) else {
        return read(None);
    };
    match usage {
        UsageSource::Cached { local_data_root } => {
            let Some(cache) = cached_usage(local_data_root, gauge) else {
                return read(None);
            };
            let Some(pane) = pane.filter(|_| gauge == "claude") else {
                let snapshot = cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                return read(snapshot.as_ref().and_then(headroom_of));
            };
            // This login's own number, out of the one map every account's
            // reading lands in stamped with its login — the selected
            // account's own gauge included — or nothing: never another
            // account's reading, nor another login's under the same id.
            let map = crate::usage_runtime::claude_account_usage_cache(local_data_root)
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            read(crate::usage_runtime::reading_of_login(&map, pane).and_then(headroom_of))
        }
        #[cfg(test)]
        UsageSource::Fixed(rows) => {
            let rows = rows.lock().unwrap_or_else(|held| held.into_inner());
            read(
                rows.iter()
                    .filter(|(named, _)| *named == gauge)
                    .find(|(_, snapshot)| {
                        pane.is_none_or(|pane| {
                            snapshot.account.as_deref() == Some(pane.account.as_str())
                        })
                    })
                    .and_then(|(_, snapshot)| headroom_of(snapshot)),
            )
        }
    }
}

/// Bytes an unprivileged writer could still put on the volume holding `path`.
///
/// One `statvfs`, no subprocess: this runs inside the actor while it holds
/// the ledger, where a `git` or a `df` would be the main-thread stall this
/// window has already been bitten by. `f_bavail` rather than `f_bfree` —
/// the blocks a non-root process can actually use, which is what `df`
/// reports as available and what the ledger's own writes are bounded by.
///
/// `None` is "nobody looked": a path that does not exist, a NUL in it, a
/// platform with no `statvfs` — all answered as unmeasured, never as empty.
pub(crate) fn free_bytes_at(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: `statvfs` writes into the zeroed struct we hand it and reads
        // only the NUL-terminated path; both live for the whole call.
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        let answered = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
        if answered != 0 {
            return None;
        }
        // `f_bavail` is 32 bits wide on macOS and 64 on Linux, and `f_frsize`
        // is `c_ulong` on both: a lossless widening on one platform is an
        // identity cast on the other, so the cast is spelled once and the
        // identity lint waived rather than the spelling forked per OS. The
        // product is what can overflow, never either factor.
        #[allow(clippy::unnecessary_cast)]
        let blocks = stat.f_bavail as u64;
        #[allow(clippy::unnecessary_cast)]
        let block_size = stat.f_frsize as u64;
        Some(blocks.saturating_mul(block_size))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

const LEDGER_FILE: &str = "orchestration.json";

/// The durable authority's directory under the orchestration data root, and
/// its store's file in it — one spelling for the boot that opens the store
/// and for the look that asks whether one is on disk (t-7538, astra R3-1).
const AUTHORITY_DIR: &str = "authority";
const AUTHORITY_STORE_FILE: &str = "authority.sqlite";

/// Whether a durable ledger is on disk under `root` — the legacy file or
/// the authority store — or may be: a look that cannot tell is not an
/// absence (t-7538, astra R3-1). A window whose boot stood down beside one
/// cannot read the holds it keeps; a root with neither holds nothing.
fn ledger_on_disk(root: &Path) -> bool {
    [
        root.join(LEDGER_FILE),
        root.join(AUTHORITY_DIR).join(AUTHORITY_STORE_FILE),
    ]
    .iter()
    .any(|path| !crate::cmd::board::definitely_absent(path))
}

/// How long a second spawn waits in line while the journal walks one pane,
/// and the step it waits in. Cutting a pane is a few host calls — the line
/// moves in milliseconds — so the ceiling is for a walk that has died with
/// its permit, and hitting it earns an honest refusal, not a recovery story.
const EFFECT_LINE_CEILING: std::time::Duration = std::time::Duration::from_secs(5);
const EFFECT_LINE_STEP: std::time::Duration = std::time::Duration::from_millis(25);

/// What the ledger file had to say for itself.
#[derive(Debug)]
enum Loaded {
    /// There is no file. A first boot, and an empty ledger is not a guess — it
    /// is the truth.
    Fresh,
    /// The last window's ledger, read whole — beside the digest of the exact
    /// bytes it was read from, which is the name the import goes in under.
    /// The digest of the BYTES and not of any reserialization: the person's
    /// file is the identity, and two windows reading the same file must
    /// arrive at the same name whatever their serializers do.
    Read(Box<Ledger>, String),
    /// The file is THERE and could not be understood: the read failed, or the
    /// bytes are not the JSON this window knows how to read. Carries the
    /// sentence a person will be shown, because by the time anyone asks, the
    /// `io::Error` is long gone.
    Unreadable(String),
}

/// Read the ledger file, without deciding anything about it.
///
/// Split out from [`prepare`] so the three answers can be tested without a window
/// around them, and — the reason it exists at all — so that "the file is
/// missing" and "the file is damaged" stop being the same answer.
///
/// They were the same answer, and the consequence was not a degraded boot: it
/// was DATA LOSS. `open` folded both into an empty ledger, and then wrote that
/// empty ledger back over the file — so a single unreadable byte, a permission
/// the installer got wrong, a half-written file from a power cut, became a
/// window that silently deleted every run, task, dispatch and message the
/// person had, at boot, with no way back.
fn read_ledger(path: &Path) -> Loaded {
    let bytes = match crate::durable_file::read_plain_file(path) {
        Ok(bytes) => bytes,
        // The one benign failure, and the only one. Everything else — a
        // permission, an I/O fault, a directory where the file should be — is a
        // file we must assume is real and must not touch.
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Loaded::Fresh,
        Err(why) => return Loaded::Unreadable(format!("it could not be read ({why})")),
    };
    // Invalid UTF-8 arrives here too: `from_slice` is given bytes and answers
    // for both the encoding and the shape, which is why this reads the file as
    // bytes rather than as a string.
    let read = match serde_json::from_slice::<Ledger>(&bytes) {
        Ok(read) => read,
        Err(why) => {
            return Loaded::Unreadable(format!(
                "its {} bytes are not a ledger this window can read ({why})",
                bytes.len()
            ));
        }
    };
    /* Parsing it is not the same as being able to act on it.
     *
     * Raised by the Codex session, with two files that parse perfectly and
     * still cost the person their ledger. A counter standing below an id the
     * file already holds mints that id a second time — two runs with one name,
     * neither addressable apart from the other. A reference to something that
     * is not there sends a verb into a run that does not exist.
     *
     * Neither is repairable from here. Guessing a counter or dropping a
     * dangling reference is this window deciding what the person's ledger
     * should have said, so it is refused with the file untouched, exactly like
     * bytes we could not parse at all.
     */
    if let Err(wrong) = read.validate_loaded() {
        return Loaded::Unreadable(format!("it parses, and then {wrong}"));
    }
    let named = digest(b"zerocode.orchestration.legacy-file.v1", &[&bytes]);
    Loaded::Read(Box::new(read), named)
}

/// What a boot that could not stand the authority up left behind: the
/// sentence every road answers with, and — when a durable ledger stays on
/// disk that this window could not read — the same sentence as the reason a
/// door cannot say what that ledger holds (t-7538, astra R3-1).
#[derive(Debug, Clone)]
struct StoodDown {
    said: String,
    unread: Option<String>,
}

/// Why orchestration is unavailable in this window, or `None` if it is not.
///
/// Set once at boot by [`open_behind_the_window`] and never cleared, because
/// nothing this window can do repairs the file — the person has to fix or move
/// it and start again, and a window that quietly recovered halfway through
/// would be a window with half a ledger.
static UNAVAILABLE: Mutex<Option<StoodDown>> = Mutex::new(None);

/// The boot's word, if it stood down.
///
/// Per-THREAD in tests, because a process-global switch would put every other
/// test sharing this binary into a degraded window, and one of them would
/// duly fail. A boot a test runs for real records its word there too
/// ([`stand_down`]).
fn stood_down() -> Option<StoodDown> {
    #[cfg(test)]
    if let Some(here) = tests::stood_down_here() {
        return Some(here);
    }
    if !ledger_opened() {
        // A ledger on the disk that this asker cannot read now — never "none".
        return Some(StoodDown {
            said: STILL_OPENING.to_string(),
            unread: Some(STILL_OPENING.to_string()),
        });
    }
    UNAVAILABLE
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .clone()
}

/// What every road asks before it plans anything.
fn unavailable() -> Option<String> {
    stood_down().map(|stood| stood.said)
}

/// Why this window cannot read a durable ledger that is on its disk — the
/// boot stood down beside it — or `None`: a window whose ledger stands, or
/// one with no ledger to read at all (t-7538, astra R3-1).
fn ledger_left_unread() -> Option<String> {
    stood_down().and_then(|stood| stood.unread)
}

/// The whole of what a caller is told, and it says all three things.
///
/// That the ledger is gone, that the FILE is not — nobody should go looking for
/// a backup that was never overwritten — and what actually ends this state.
fn ledger_is_unavailable(why: &str) -> String {
    // `concat!` and not a backslash-continued literal: rustfmt leaves this
    // alone, and the continued form is one stray edit away from carrying its
    // own indentation into what a person reads on their terminal.
    format!(
        concat!(
            "orchestration is unavailable in this window because the ledger {why}. ",
            "The file has been left exactly as it was, byte for byte — nothing ",
            "has been written over it. Repair or move it and restart the window.",
        ),
        why = why
    )
}

/// The same whole answer, for the durable authority rather than the file.
///
/// The file's sentence is kept word for word where the file is the problem;
/// this one exists because "the store could not be opened" is not a fact
/// about the person's ledger file, and telling them to repair THAT file
/// would send them to the wrong door.
fn authority_is_unavailable(why: &str) -> String {
    format!(
        concat!(
            "orchestration is unavailable in this window because the durable ",
            "authority {why}. The ledger file has been left exactly as it was ",
            "— nothing has been written over it. Restart the window; if this ",
            "repeats, the authority store beside the ledger file needs repair. ",
            "With all windows using that store closed, preserve authority.sqlite ",
            "and its WAL/SHM files as an authority-before-<UTC timestamp>.sqlite ",
            "backup set. Work on a separate consistent SQLite backup copy. ",
            "Validate the copy with PRAGMA integrity_check, a strict ",
            "ledger_store::read (byte counts and table digests), and Ledger::rebuild. ",
            "Apply only a supported content repair and repeat those checks; ",
            "raw SQL updates invalidate the table digests. After checkpointing and ",
            "closing the verified copy, replace the original by an atomic ",
            "rename in the same directory, with old sidecars kept with the backup ",
            "and no windows running. Keep the backup until restart succeeds.",
        ),
        why = why
    )
}

/// Refuse to orchestrate in this window, with the sentence that says why —
/// and whether a durable ledger stays on disk under `root` that this window
/// could not read, which a door asks before it opens a conversation that
/// ledger may hold (t-7538, astra R3-1).
fn stand_down(local_data_root: &Path, root: &Path, said: String) {
    crate::note_window_event(local_data_root, &format!("orchestration: {said}"));
    let stood = StoodDown {
        unread: ledger_on_disk(root).then(|| said.clone()),
        said,
    };
    #[cfg(test)]
    tests::stand_down_here(stood);
    #[cfg(not(test))]
    {
        *UNAVAILABLE.lock().unwrap_or_else(|held| held.into_inner()) = Some(stood);
    }
}

/// The environment variable that moves this window's orchestration files.
const ORCHESTRATION_DATA_ROOT_ENV: &str = "ZEROCODE_ORCHESTRATION_DATA_ROOT";

/// Where this window's orchestration files live — the legacy ledger file,
/// the durable authority under `authority/`, the federation book under
/// `federation/`, the blackbox — resolved in this one place.
///
/// The window's own data root, unless `ZEROCODE_ORCHESTRATION_DATA_ROOT`
/// names another directory. The override is for a harness that runs more
/// than one window, or more than one test process, on one machine: each
/// gets a ledger of its own instead of writing into the same one. Every
/// other reader of these paths goes through `BLACKBOX`, which [`prepare`] sets
/// from this answer, so the override cannot be honoured here and missed
/// there. With the variable unset or empty the answer is the root given,
/// byte for byte — the product's behaviour is unchanged. The window's own
/// event log stays where the window keeps it: that file is the window's,
/// not the ledger's.
fn orchestration_data_root(local_data_root: &Path) -> PathBuf {
    resolve_orchestration_data_root(
        local_data_root,
        std::env::var_os(ORCHESTRATION_DATA_ROOT_ENV),
    )
}

/// `orchestration_data_root` with the environment's word passed in, so a
/// test can ask without touching the process environment.
fn resolve_orchestration_data_root(
    local_data_root: &Path,
    named: Option<std::ffi::OsString>,
) -> PathBuf {
    match named {
        Some(named) if !named.is_empty() => PathBuf::from(named),
        _ => local_data_root.to_path_buf(),
    }
}

/// Stand the durable authority up, and say how many terminals the last
/// window lost.
///
/// Called once at boot, before any verb can arrive. The person's legacy file
/// is read HERE and never again: its bytes are digested, its rows are handed
/// to the actor's cutover boot, and from then on the store answers — a stale
/// copy of the file cannot argue with a revision written since. Every worker
/// the last window had running is settled through the actor's own restart
/// door — its pane died with that window — while the runs, the tasks and the
/// mail stand exactly as they were. That asymmetry is the point: an
/// orchestration is a plan, and a plan does not stop being true because the
/// screen showing it went away.
///
/// A file that is not there is a first boot. A file that cannot be READ
/// stops orchestration for this window rather than starting it over: see
/// [`read_ledger`] for what that used to cost. A store or an actor that
/// cannot come up stops it the same way, with its own sentence — the file
/// has still not been touched.
///
/// Everything slow in it runs on a thread of its own (t-221555, [`LedgerGate`]):
/// what other roads read without asking the runtime — the black box's folder,
/// this window's epoch, when it booted — is set before this returns, and the
/// store is opened behind the window. `then` runs on that thread once the
/// ledger is open or has said why it is not.
pub(crate) fn open_behind_the_window(
    local_data_root: &Path,
    now_ms: i64,
    then: impl FnOnce(Restarted) + Send + 'static,
) {
    let Some(prepared) = prepare(local_data_root, now_ms) else {
        ledger_is_open();
        return;
    };
    let mut opening = StillOpening::begin(&LEDGER_GATE, &prepared);
    // A thread that cannot start drops the closure, and `opening` with it.
    let _ = std::thread::Builder::new()
        .name("zerocode-ledger-open".to_string())
        .spawn(move || {
            let swept = stand_up(prepared, now_ms, HeadroomSource::Measured);
            opening.settled = true;
            drop(opening);
            then(swept);
        });
}

/// The same opening on the caller's own thread, on a disk the test names.
#[cfg(test)]
fn open_with_headroom(local_data_root: &Path, now_ms: i64, headroom: HeadroomSource) -> Restarted {
    prepare(local_data_root, now_ms).map_or_else(Restarted::default, |prepared| {
        stand_up(prepared, now_ms, headroom)
    })
}

/// What [`prepare`] leaves for [`stand_up`].
struct Prepared {
    local_data_root: std::path::PathBuf,
    root: std::path::PathBuf,
    vault: std::path::PathBuf,
    legacy: Option<Box<(LedgerProjectionV1, String)>>,
}

/// An opening under way. However it ends, the gate opens behind it: an opening
/// that panicked, or never got its thread, stands the window down first, so
/// who waited is refused in words instead of being told there is no ledger.
struct StillOpening {
    gate: &'static LedgerGate,
    local_data_root: std::path::PathBuf,
    root: std::path::PathBuf,
    settled: bool,
}

impl StillOpening {
    fn begin(gate: &'static LedgerGate, prepared: &Prepared) -> Self {
        gate.shut();
        Self {
            gate,
            local_data_root: prepared.local_data_root.clone(),
            root: prepared.root.clone(),
            settled: false,
        }
    }
}

impl Drop for StillOpening {
    fn drop(&mut self) {
        if !self.settled {
            stand_down(
                &self.local_data_root,
                &self.root,
                authority_is_unavailable("its opening ended before it was done"),
            );
        }
        crate::boot_timeline::mark(crate::boot_timeline::Phase::LedgerReady);
        self.gate.open();
    }
}

/// The part of the opening that costs nothing and that other roads read
/// without waiting: the folders, the black box and this window's epoch.
/// `None` is a window that has stood down.
fn prepare(local_data_root: &Path, now_ms: i64) -> Option<Prepared> {
    let root = orchestration_data_root(local_data_root);
    let path = root.join(LEDGER_FILE);
    let legacy = match read_ledger(&path) {
        Loaded::Fresh => None,
        Loaded::Read(read, named) => Some(Box::new((read.export(), named))),
        Loaded::Unreadable(why) => {
            stand_down(local_data_root, &root, ledger_is_unavailable(&why));
            // And nothing else — nothing is written over a file this window
            // refuses to trust.
            return None;
        }
    };
    let Some(epoch_seed) = crate::hooks::random_token() else {
        stand_down(
            local_data_root,
            &root,
            authority_is_unavailable("this window could not mint a host epoch"),
        );
        return None;
    };
    let _ = BLACKBOX.set(root.clone());
    let _ = BOOTED_AT_MS.set(now_ms);
    let _ = HOST_EPOCH.set(digest(
        b"zerocode.orchestration.host-epoch.v1",
        &[epoch_seed.as_bytes()],
    ));
    /* The store demands a private parent (its preflight refuses anything
     * else), and the app's data root is not one — so the authority gets a
     * directory of its own, made private before the store ever opens it. */
    let vault = root.join(AUTHORITY_DIR);
    if let Err(why) = std::fs::create_dir_all(&vault) {
        stand_down(
            local_data_root,
            &root,
            authority_is_unavailable(&format!("its directory could not be made ({why})")),
        );
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if let Err(why) = std::fs::set_permissions(&vault, std::fs::Permissions::from_mode(0o700)) {
            stand_down(
                local_data_root,
                &root,
                authority_is_unavailable(&format!(
                    "its directory could not be made private ({why})"
                )),
            );
            return None;
        }
    }
    Some(Prepared {
        local_data_root: local_data_root.to_path_buf(),
        root,
        vault,
        legacy,
    })
}

/// Open the store and boot the runtime on what [`prepare`] left.
fn stand_up(prepared: Prepared, now_ms: i64, headroom: HeadroomSource) -> Restarted {
    let Prepared {
        local_data_root,
        root,
        vault,
        legacy,
    } = prepared;
    let authority = vault.join(AUTHORITY_STORE_FILE);
    let store = match WorkflowStore::open(&authority) {
        Ok(store) => {
            crate::boot_timeline::step("ledger_store_open");
            let _ = AUTHORITY_STORE.set(authority);
            store
        }
        Err(why) => {
            stand_down(
                &local_data_root,
                &root,
                authority_is_unavailable(&format!("its SQLite store could not be opened ({why})")),
            );
            return Restarted::default();
        }
    };
    let overrides = Arc::new(Mutex::new(Vec::new()));
    let usage = UsageSource::Cached {
        local_data_root: local_data_root.clone(),
    };
    let actor = match RuntimeActor::start(
        &store,
        "main-ledger",
        RuntimeBoot::Cutover { legacy, now_ms },
        MAX_RUNTIME_MAILBOX,
        Box::new(ShellPaneTable),
        Box::new(LiveCatalog {
            overrides: Arc::clone(&overrides),
            limits_root: local_data_root.clone(),
            ledger_dir: vault,
            headroom,
            usage: usage.clone(),
        }),
    ) {
        Ok(actor) => actor,
        Err(why) => {
            stand_down(
                &local_data_root,
                &root,
                authority_is_unavailable(&format!("its runtime could not start ({why})")),
            );
            return Restarted::default();
        }
    };
    crate::boot_timeline::step("ledger_runtime_started");
    let _ = TERMINAL_EXITS
        .set(zerocode_orchestrator::terminal_exit::TerminalExitJournal::new(store.clone()));
    /* An effect the last window died inside of is reconciled FIRST — the
     * actor fences every mutation until it is, the restart sweep below
     * included. What this window can prove about that operation is exactly
     * one thing: the backend that was walking it died with its window. That
     * is a fence — the old epoch can never act again — so the operation is
     * settled `NotStarted` for the world this window can see, and the sweep
     * puts down whatever rows the old attempt had already written. */
    let recoveries = match actor.view() {
        Ok(image) => {
            for note in image.repairs() {
                crate::note_window_event(&local_data_root, &format!("orchestration: {note}"));
            }
            image.recoveries().len()
        }
        Err(why) => {
            stand_down(
                &local_data_root,
                &root,
                authority_is_unavailable(&format!("its runtime could not be read ({why})")),
            );
            return Restarted::default();
        }
    };
    for _ in 0..recoveries {
        let tombstone = digest(
            b"zerocode.orchestration.window-died-tombstone.v1",
            &[host_epoch().unwrap_or_default().as_bytes()],
        );
        /* Retryable: the request name whose effect died with the old
         * window may be asked again in this one — a dead window must not
         * burn its callers' names for good. */
        if let Err(why) = actor.settle_recovered(EffectSettlement::NotStarted {
            failure: HostEffectFailure::Disconnected,
            tombstone_digest: tombstone,
            retryable: true,
            retry_not_before_ms: Some(now_ms.saturating_add(1)),
            settled_at_ms: now_ms,
        }) {
            stand_down(
                &local_data_root,
                &root,
                authority_is_unavailable(&format!(
                    "an effect from the last window could not be reconciled ({why})"
                )),
            );
            return Restarted::default();
        }
    }
    let swept = match actor.window_restarted(now_ms) {
        Ok((swept, _)) => swept,
        Err(why) => {
            stand_down(
                &local_data_root,
                &root,
                authority_is_unavailable(&format!(
                    "the last window's terminals could not be settled ({why})"
                )),
            );
            return Restarted::default();
        }
    };
    crate::boot_timeline::step("ledger_last_window_settled");
    install_runtime(actor, overrides, usage);
    /* The federation heartbeat starts with the authority it relays for —
     * in production. The test binary shares one process across a thousand
     * parallel worlds, and a background thread knocking on the actor once
     * a second is weather every timing test would have to survive; the
     * tests that need a pass call it themselves. */
    #[cfg(not(test))]
    spawn_federation_relay();
    swept
}

/// Ring the bell for an answer whose revision moved the ledger.
///
/// The wake lives HERE and in the actor's replies nowhere else: an answer
/// that says it moved something is the one place that already knows, and a
/// `check` that read an empty inbox and changed nothing wakes no one — which
/// is what keeps a window full of pollers from waking a window full of
/// sleepers. The actor has already made the change durable by the time any
/// reply exists, so there is no "rung but not written" state left to hold a
/// second cell for.
fn rang(moved: bool) {
    if moved {
        mail_arrived();
    }
}

/// A refusal in the runtime's words, in the shim's shape.
///
/// One mapping so the sentences stay the file's own: a write the disk
/// refused keeps the exact sentence this road has always given for it, and
/// everything else speaks the runtime error's display — including
/// `UnauthorizedSeat`, whose display IS the one answer this road has always
/// given for a seat it will not plan for.
fn refused_by_runtime(why: RuntimeError) -> zerocode_hookd::TeamAnswer {
    match why {
        RuntimeError::NotDurable => {
            refused("the ledger could not be written — the change is not durable")
        }
        other => refused(other),
    }
}

/// A count of ledger writes, and the bell that goes with it.
///
/// `check --wait` is not a poll: it sleeps here until something is written and
/// then looks again. A counter rather than a flag because a sleeper has to be
/// able to say "since I last looked" — a flag that was set and cleared while it
/// was being woken is a message it would sleep straight through.
///
/// **This is the LAST lock: nothing is ever taken while holding it.** Every
/// verb takes the team table then the ledger; a reader of this counter may take
/// it under the ledger (that is how a sleeper reads the count without a write
/// slipping past between its look and its sleep), and the bell-ringer takes it
/// alone. One direction only, so there is no cycle to deadlock on.
///
/// And a sleeper never holds the LEDGER, which the `Condvar` guarantees by
/// giving up this lock while it sleeps: a waiter holding the ledger would be a
/// window where nothing can arrive, because it would be blocking the very write
/// it is waiting for.
///
/// `Condvar` and not a channel because the waiters are on blocking threads
/// (`teams_loop` spawns each verb as one) and because it is the same primitive
/// on every platform this ships to.
fn mail() -> &'static (Mutex<u64>, std::sync::Condvar) {
    static MAIL: OnceLock<(Mutex<u64>, std::sync::Condvar)> = OnceLock::new();
    MAIL.get_or_init(|| (Mutex::new(0), std::sync::Condvar::new()))
}

/// Ring the bell: the ledger moved.
fn mail_arrived() {
    let (count, bell) = mail();
    let mut held = count
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *held = held.wrapping_add(1);
    // Every sleeper, not one: several coordinators can be waiting on several
    // inboxes, and this bell does not know whose mail arrived. Each wakes,
    // looks in its own inbox, and goes back to sleep if the write was not for
    // it.
    bell.notify_all();
}

/// What the bell has rung up to, right now.
fn mail_seen() -> u64 {
    *mail()
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Sleep until the ledger moves past `seen`, or until `deadline`.
///
/// Answers the new count, which the caller passes back as `seen` if it looked
/// and found nothing — otherwise a write that lands between the look and the
/// next sleep is a wake-up nobody ever gets.
fn wait_for_mail(seen: u64, deadline: std::time::Instant) -> u64 {
    let (count, bell) = mail();
    let mut held = count
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    while *held == seen {
        let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) else {
            break;
        };
        let (next, timed_out) = bell
            .wait_timeout(held, left)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        held = next;
        if timed_out.timed_out() {
            break;
        }
    }
    *held
}

/* ---- the mail pointer --------------------------------------------------
 *
 * The one mechanism by which an idle pane learns it has mail without asking:
 * a single advice line typed at its composer, and Enter one beat later. The
 * design note refused pane-typing once ("§4-B: 판에 타이핑하지 않는다") and
 * the reversal is a work-order decision (2026-08-25) carrying three
 * conditions, each a door below: only panes THIS window's teams hold, never
 * after an interrupted turn, never while the holder waits on a question or a
 * sleeper of its own. The pointer carries no mail — `Run::pointer_wanted` is
 * the ledger's half, and the lease machinery stays the one delivery road. */

/// What the window last OBSERVED about a pane's turn.
#[derive(Clone, Copy)]
enum PaneTurn {
    /// A turn is under way — the window heard this pane say something that
    /// was not a turn ending, the last time at `heard`.
    Running { heard: std::time::Instant },
    /// The last turn ended, and how it ended.
    Ended { interrupted: bool },
}

impl PaneTurn {
    /// The turn as a door that types reads it.
    ///
    /// A running turn nothing has spoken for in
    /// [`zerocode_core::interrupt::STALE_AFTER_MS`] is not a turn — the decay
    /// the board already applies to the same reports ([`pane_turn_is_alive`]),
    /// for the same reason. A turn at work speaks at every tool it reaches
    /// for; one that has said nothing for half an hour lost its ending on the
    /// way — the hook script gives a turn end one and a half seconds to reach
    /// a loaded window and says nothing when it does not (t-11233). Read as
    /// running, that pane's mail waited on its shelf for a turn end that had
    /// already happened; read at rest, the pointer's other doors still stand
    /// (a person's words in the line, a shell in front).
    ///
    /// [`pane_turn_is_alive`]: crate::pane_runtime::pane_turn_is_alive
    fn as_read(self) -> Self {
        let stale = std::time::Duration::from_millis(
            zerocode_core::interrupt::STALE_AFTER_MS.unsigned_abs(),
        );
        match self {
            Self::Running { heard }
                if crate::standing_clock::now().saturating_duration_since(heard) > stale =>
            {
                Self::Ended { interrupted: false }
            }
            turn => turn,
        }
    }
}

/// How long a pane's pty stays silent, with its provider's own ready prompt
/// as the composer on screen, before the pointer reads the turn as over
/// (t-21565).
///
/// A turn at work redraws its spinner many times a second; a composer that
/// stays still for this long is waiting for a person or a pointer. Short
/// enough that mail lands a few seconds after the turn ended whether or not
/// its end hook ever reached the window, long enough that the frame gap
/// between a tool's last line and the next spinner tick never reads as rest.
pub(crate) const PROMPT_REST_SETTLE_MS: i64 = 3_000;

/// How long a pane's pty stays silent, with nothing the window can name as
/// its provider's prompt, before the pointer reads the turn as over
/// (t-21565).
///
/// The floor for providers whose catalog row has no prompt mark, and for a
/// screen the window could not read. A working provider animates something —
/// a spinner, an elapsed-time counter — so ten minutes of nothing is a turn
/// that ended without telling the window, not a long tool call. The hook-fact
/// bound ([`zerocode_core::interrupt::STALE_AFTER_MS`]) cannot stand in for it:
/// a pane's background helpers keep speaking, and every word they say starts
/// that clock again.
pub(crate) const PROVIDER_SILENCE_ENDS_TURN_MS: i64 = 10 * 60 * 1000;

/// Whether the pane's own terminal says its provider is at rest, whatever the
/// hook facts still say. One reading for every agent: the row's mark has
/// already decided, in [`ready_prompt_shown`], whether `prompt_shown` can be
/// true at all.
fn provider_rest_ends_turn(rest: crate::agent_teams::ProviderRest) -> bool {
    let bound = if rest.prompt_shown {
        PROMPT_REST_SETTLE_MS
    } else {
        PROVIDER_SILENCE_ENDS_TURN_MS
    };
    rest.silent_ms.is_some_and(|silent| silent >= bound)
}

/// How many of the screen's last non-empty lines may hold the composer. A
/// composer sits under a status line or two; further up is the transcript.
const COMPOSER_LINES: usize = 6;

/// Whether a provider's own ready prompt is the composer on this screen, read
/// off its catalog row's mark (t-21565): the glyph at the start of one of the
/// last lines — a box border in front of it does not count against it — or
/// the cursor shown again for a row whose prompt is the cursor. A `Quiet` row
/// draws no prompt anyone could name, so only silence ends its turn.
pub(crate) fn ready_prompt_shown(
    mark: zerocode_core::ReadyMark,
    screen: &str,
    cursor_visible: bool,
) -> bool {
    match mark {
        zerocode_core::ReadyMark::Quiet => false,
        zerocode_core::ReadyMark::CursorShown => cursor_visible,
        zerocode_core::ReadyMark::ComposerPrompt(glyph)
        | zerocode_core::ReadyMark::AltScreenPrompt(glyph) => screen
            .lines()
            .map(|line| line.trim_start_matches(|c: char| c.is_whitespace() || "│┃".contains(c)))
            .filter(|line| !line.trim().is_empty())
            .rev()
            .take(COMPOSER_LINES)
            .any(|line| line.starts_with(glyph)),
    }
}

/// The turn as the pointer reads it: the hook facts, unless the pane's own
/// terminal says the provider is at rest ([`provider_rest_ends_turn`]), in
/// which case a turn the window never heard end is an ended one.
fn turn_for_pointing(
    host: &dyn Host,
    term: u32,
    heard: Option<PaneTurn>,
    held_inside_question: bool,
) -> Option<PaneTurn> {
    match heard {
        Some(PaneTurn::Running { .. })
            if !held_inside_question && provider_rest_ends_turn(host.provider_rest(term)) =>
        {
            Some(PaneTurn::Ended { interrupted: false })
        }
        other => other,
    }
}

/// What each pane's turn was last measured doing, off the same hook event that
/// stamps a worker quiet.
///
/// Three-valued on purpose, the discipline [`pane_attention`] already keeps for
/// its own half of the same reports: **absent from this map is NEVER HEARD** —
/// an agent whose hooks are not installed, a pane before its first report, a
/// window that has only just restarted — and never-heard is not the same fact
/// as [`PaneTurn::Running`]. Only a measured, uninterrupted [`PaneTurn::Ended`]
/// licenses typing at a pane; the other two both mean "do not type", but they
/// mean it for different reasons and for different lengths of time. A running
/// turn ends and is measured; a silence nobody wired can outlast the run, and
/// [`point_at_waiting_mail`] says so out loud rather than waiting forever.
///
/// In memory on purpose, and rebuilt from nothing: rest is a fact about a live
/// pane in THIS window, so a restart is right to forget it. What a restart must
/// not do is go on looking like a pane at work.
fn pane_turns() -> &'static Mutex<std::collections::HashMap<u32, PaneTurn>> {
    static TURNS: OnceLock<Mutex<std::collections::HashMap<u32, PaneTurn>>> = OnceLock::new();
    TURNS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// When each pane's LEAD came to rest, and whether a person's interrupt
/// ended that turn, for as long as it stays there (t-15313) — on the pane's
/// own clock.
///
/// Beside [`pane_turns`] rather than inside [`PaneTurn::Ended`], whose shape a
/// restart's note keeps on disk. Written by every rest — the one a finished
/// turn reports and the one a `Stop` held back by work the lead left running
/// reports ([`pane_lead_rested`]) — and struck by the next turn's first word
/// and by the terminal going. The beat reads it to tell the ledger which
/// leads are at rest ([`notify_idle_workers`]); nothing that ends, releases
/// or cleans up a worker reads it, because a lead at rest beside a running
/// build is not a finished worker (t-11233).
type PaneRests = std::collections::HashMap<u32, (i64, bool)>;

fn pane_rests() -> &'static Mutex<PaneRests> {
    static RESTS: OnceLock<Mutex<PaneRests>> = OnceLock::new();
    RESTS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// How many waits of one kind each `(run, address)` has out right now.
type AddressCounts = Mutex<std::collections::HashMap<(String, String), usize>>;

/// One more wait counted under `key`.
fn count_in(counts: &AddressCounts, key: &(String, String)) {
    *counts
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .entry(key.clone())
        .or_insert(0) += 1;
}

/// One wait fewer under `key`, and the key gone with its last one.
fn count_out(counts: &AddressCounts, key: &(String, String)) {
    let mut held = counts.lock().unwrap_or_else(|held| held.into_inner());
    if let Some(count) = held.get_mut(key) {
        *count -= 1;
        if *count == 0 {
            held.remove(key);
        }
    }
}

/// How many `check --wait` sleepers each address currently has.
///
/// A sleeper IS the better pointer: the bell answers it the instant mail
/// lands, with the mail itself. Typing advice at a pane whose agent is
/// blocked inside a wait would land the advice in a composer nobody is
/// reading — so an address with a sleeper is skipped, and the registry is
/// kept by the sleep loop itself.
fn address_waiters() -> &'static AddressCounts {
    static WAITERS: OnceLock<AddressCounts> = OnceLock::new();
    WAITERS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// How many `ask` waits each address has out in this window right now — a
/// question its holder asked, slept on by the loop in [`carried`] (t-8938).
///
/// The pointer's witness that a pane is held inside its own question
/// ([`Standing::Asking`]). First-hand, because this window runs the wait,
/// and it ends exactly when the wait does — with the answer, at the
/// deadline, on an unwind. The question row the ledger keeps is no such
/// witness: it outlives every wait on it, and a question asked twice is
/// answered once.
fn question_waiters() -> &'static AddressCounts {
    static ASKING: OnceLock<AddressCounts> = OnceLock::new();
    ASKING.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// One `ask` wait's presence in [`question_waiters`], given back on every
/// exit road including an unwind. Not a [`WaiterCard`]: an ask leases
/// nothing, so it is no sleeper the one-sleeper rule counts.
struct AskingCard {
    key: (String, String),
}

impl AskingCard {
    fn hold(run: &str, address: &str) -> Self {
        let key = (run.to_string(), address.to_string());
        count_in(question_waiters(), &key);
        Self { key }
    }
}

impl Drop for AskingCard {
    fn drop(&mut self) {
        count_out(question_waiters(), &self.key);
    }
}

/// Which SEATS sleep on which address — the one-sleeper rule's own key.
///
/// Per seat rather than per address since t-2512: `run:<id>` is read by
/// exactly one seat at a time, but the seat can change under a sleeper
/// (`run-takeover`), and the new coordinator's first `check --wait` used to
/// be refused as "a second sleeper" because the unseated pane's card was
/// still in the map — its wait ends on the next bell, but the bell and the
/// refusal raced. Two seats may hold cards on one address; only the seat's
/// look ever hands mail over (`look_again` asks), so the race the address
/// rule guarded against — two leases cut from one queue — cannot happen
/// between two seats.
fn seat_waiters() -> &'static Mutex<std::collections::HashSet<(String, String, String)>> {
    static SEATS: OnceLock<Mutex<std::collections::HashSet<(String, String, String)>>> =
        OnceLock::new();
    SEATS.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// One sleeper's presence in [`address_waiters`] and [`seat_waiters`], given
/// back on every exit road including an unwind.
struct WaiterCard {
    key: (String, String),
    seat: (String, String, String),
}

impl WaiterCard {
    fn hold(run: &str, address: &str, seat: &str) -> Self {
        let key = (run.to_string(), address.to_string());
        count_in(address_waiters(), &key);
        let seat = (run.to_string(), address.to_string(), seat.to_string());
        seat_waiters()
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .insert(seat.clone());
        Self { key, seat }
    }

    /// Whether THIS seat already sleeps on this address — the first-come
    /// rule behind refusing a second waiter. Asked before holding, and the
    /// small race between asking and holding is harmless in the one
    /// direction it can go: two callers passing the gate together each hold
    /// a card, and the bell simply answers both, which is exactly the world
    /// before this rule existed.
    fn occupied(run: &str, address: &str, seat: &str) -> bool {
        seat_waiters()
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .contains(&(run.to_string(), address.to_string(), seat.to_string()))
    }
}

impl Drop for WaiterCard {
    fn drop(&mut self) {
        count_out(address_waiters(), &self.key);
        seat_waiters()
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .remove(&self.seat);
    }
}

/// Where each address's pointer stands: what it was pointed at, at which
/// terminal, and how far the pointing got.
///
/// In memory on purpose. The map is derivable advice — the ledger holds the
/// mail, the idle map holds the pane — so a restart forgetting it costs one
/// repeated pointer line, and persisting it would be a second authority over
/// facts two other tables already own.
#[derive(Clone)]
struct Pointed {
    newest: String,
    /// The terminal the pointer stood at, and `None` where there was none to
    /// stand at — a run this window holds no seat for at all. Optional rather
    /// than a sentinel because every `u32` here is a real terminal id.
    term: Option<u32>,
    standing: Standing,
}

/// How far one address's pointer has got with the mail it names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// The advice is registered with the pump as one guarded delivery — the
    /// paste and its Enter — and its receipt is in [`pointer_receipts`]. The
    /// next beats read the receipt; nothing is retyped while it stands.
    /// The history keeps the prior log and notice separately while the pump
    /// carries the line. A successful line ends only a notice actually shown.
    Advised { history: AdviceHistory },
    /// Advice and Enter both landed — nothing more is owed for this mail.
    Delivered,
    /// Advice was pasted but its Enter was withheld. Keep this transient
    /// marker to avoid stacking text; unread mail still needs notification
    /// through a later native hook or after recovery.
    Unsubmitted,
    /// The guard refused the advice at the write for anything but a draft: a
    /// parked question, a relaunched pane. Written down once; the next beat
    /// offers the same line again, because each of those clears on its own —
    /// the question answered, the launch settled — and the guard is the door
    /// that will know. A draft is [`Standing::HeldByADraft`].
    Withheld,
    /// The guard refused the advice because the line holds a person's
    /// unsent words (t-14585), and the window has said so once. Held against
    /// the watermark like `Unattended`, and looked at again only when that
    /// draft is gone — the same fact the guard reads
    /// ([`crate::human_input::line_of`]), read here without typing — or new
    /// mail moves the watermark.
    ///
    /// Not `Withheld`, whose every beat offers the line again: while the
    /// draft stands the guard refuses the same line the same way, so each
    /// offer was one more refusal, one more `term:prompt` and one more toast
    /// — nine in thirty seconds while a person typed at terminal 1.
    HeldByADraft,
    /// No road would carry the advice, and the window has said so once. The
    /// next beat tries the same line again; the black box is not told twice.
    Unreachable,
    /// No advice was composed at all — nobody this pointer may speak to is at
    /// this pane, and nothing it can wait for will change that — and the
    /// window has said so once. Held against the watermark like the rest: the
    /// next message waiting behind the same silence is new news and earns its
    /// own line, while the beats in between cost nothing.
    Unattended,
    /// This window holds no seat for this address at all, and the window has
    /// said so once. The pointer never got as far as a door: there is no
    /// terminal to try. Only `check` can reach this mail now, and only from a
    /// pane that comes back.
    Seatless,
    /// The person took this worker's pane over, and the window has said so
    /// once for this mail (t-21565): nothing is typed there, the sender was
    /// told the mail is filed and not pointed, and only `check` reaches it.
    PaneTaken,
    /// The pane's own last answer was a wall that answers every prompt the
    /// same way — a quota, an expired login (t-6560) — and the window has
    /// said so once. Nothing is typed: a line typed there opens a turn the
    /// CLI ends at once, that turn's own start strikes these marks out, and
    /// the next beat at rest used to type the same line again — every two to
    /// five seconds, 1,391 times on the coordinator's pane in four days.
    ///
    /// Held until `until_ms`, the wall's own window (`QUOTA_WAIT_POLICY`,
    /// through `wall_stands_until`), and looked at again only then: a pane
    /// that answers again or new mail strikes the mark out and is looked at
    /// afresh, and a wall still standing at its deadline is held anew.
    ///
    /// Or sooner, once (t-123972): a wall `seen` names — a quota wall whose
    /// record names the provider's window — came down when the login the
    /// pane runs as reads under it after the record was written. The window
    /// asks the gauge's cache for that each beat, and the transcript only
    /// when the number says so.
    Walled {
        until_ms: i64,
        cause: crate::quota_wall::StallCause,
        seen: Option<WallSeen>,
    },
    /// The pane is mid-turn inside its own `ask` — a wait this window runs
    /// for it, on a question it asked ([`question_waiters`]) — and the window
    /// has said so once (t-8938). Nothing is parked for its hook: the wait
    /// ends on its own, with the answer or at its deadline, and advice about
    /// other mail landing on that tool call's result would read as part of
    /// the answer.
    ///
    /// Judged on the pane as it stands and never on the question row: a
    /// question outlives every wait on it — an `ask` at its deadline leaves
    /// it standing, and a question asked twice is answered once — and a
    /// holder silenced by the row went two hours without a word about three
    /// messages. So the hold lasts exactly as long as the wait AND the turn:
    /// a pane at rest is not held in anything, whatever runs in its
    /// background. Kept across the turn's own reports (the wait is the
    /// window's fact, not the hook's), struck with the pane, and looked at
    /// again when either ends.
    Asking,
}

impl Standing {
    /// Whether the person was told at this pane that mail waits unpointed, and
    /// that line still stands: the window said it once for the whole condition
    /// (t-45801), so the condition ends when this mark goes.
    fn told_not_typed(self) -> bool {
        match self {
            Standing::Advised { history } => history.notified,
            _ => matches!(
                self,
                Standing::Withheld | Standing::HeldByADraft | Standing::PaneTaken
            ),
        }
    }
}

fn pointed() -> &'static Mutex<std::collections::HashMap<(String, String), Pointed>> {
    static POINTED: OnceLock<Mutex<std::collections::HashMap<(String, String), Pointed>>> =
        OnceLock::new();
    POINTED.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// One wall a pane's record ended at, by the two facts its early lift is
/// judged by (t-123972): when the record was written, and the provider's
/// reset it names — the window the wall belongs to. A pane meets the same
/// window's wall with the same reset: of 875 walls met again in one
/// transcript on this machine, 836 named the same second as the wall before
/// them and the other 39 a reset an hour or more away (2026-11-21).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WallSeen {
    at_ms: i64,
    resets_at_ms: i64,
}

/// The wall each pane was pointed past early, by terminal (t-123972).
///
/// Beside [`pointed`] and not inside it: the line the early lift types opens
/// a turn, and the turn's own start strikes that pane's marks out
/// ([`pane_turn_began`]) — the very shape of the 1,391 lines of t-6560. A
/// pane that meets the same wall again after its early line is held for the
/// wall's own window, whatever a number says next: that number was wrong
/// about this pane once. In memory, like the marks: a restart may cost one
/// more early line per wall, and the terminal's going takes its entry.
fn walls_lowered_early() -> &'static Mutex<std::collections::HashMap<u32, WallSeen>> {
    static LOWERED: OnceLock<Mutex<std::collections::HashMap<u32, WallSeen>>> = OnceLock::new();
    LOWERED.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// The wall `term`'s record ends at, as an early lift would judge it — or
/// `None` for one no number may lift early (t-123972): not a quota wall, a
/// record that names no reset of the provider's (a model's own cap, a
/// monthly spend cap), or the same wall met again after an early line here.
fn early_lift_watch(term: u32, wall: &crate::quota_wall::PaneWall) -> Option<WallSeen> {
    if wall.cause != crate::quota_wall::StallCause::QuotaWall {
        return None;
    }
    let seen = WallSeen {
        at_ms: wall.at_ms,
        resets_at_ms: wall.resets_at_ms?,
    };
    let lowered = walls_lowered_early()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .get(&term)
        .copied();
    let met_again = lowered.is_some_and(|lowered| {
        lowered.resets_at_ms == seen.resets_at_ms && lowered.at_ms < seen.at_ms
    });
    (!met_again).then_some(seen)
}

/// The provider's number for the login `term`'s pane runs as, under the
/// wall `seen` names and read after its record — the reading that brought
/// it down (t-123972) — or `None`.
///
/// Only the login the window recorded at the pane's launch (t-7538), read
/// off the one map that keeps each login's number: a pane whose login
/// nobody recorded has no number of its own, and the selected account's is
/// another login's. Claude's gauge is the only one kept per login.
fn wall_lowered_by(
    host: &dyn Host,
    usage: &UsageSource,
    term: u32,
    seen: WallSeen,
    now_ms: i64,
) -> Option<zerocode_core::orchestration::Headroom> {
    let agent = host.agent_of(term)?;
    if zerocode_core::orchestration::quota_gauge_for(&agent, None) != Some("claude") {
        return None;
    }
    let login = host.pane_login(term)?;
    let reading = usage_headroom_of_account(usage, &agent, None, Some(&login))?;
    zerocode_core::orchestration::wall_came_down(
        seen.at_ms,
        Some(seen.resets_at_ms),
        Some(&reading),
        now_ms,
    )
    .then_some(reading)
}

/// The receipt of each advice line the pump is carrying, by the mail it is
/// about.
type PointerReceipts = std::collections::HashMap<
    (String, String),
    std::sync::mpsc::Receiver<zerocode_pty::DeliveryOutcome>,
>;

/// The receipts, beside [`pointed`] rather than inside it because a receiver
/// is not `Clone` and the marks are; taken out the moment it answers.
fn pointer_receipts() -> &'static Mutex<PointerReceipts> {
    static RECEIPTS: OnceLock<Mutex<PointerReceipts>> = OnceLock::new();
    RECEIPTS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// What the pump has said about an advice line in flight, if anything yet.
enum Receipt {
    /// Still being carried — the composer has not settled, or the gap has
    /// not passed.
    Pending,
    /// The pump answered.
    Settled(zerocode_pty::DeliveryOutcome),
    /// The delivery was dropped without an answer: the pane died under it,
    /// or the window forgot the terminal. Nothing landed that anybody knows
    /// of, and the next beat looks again.
    Lost,
}

fn read_pointer_receipt(key: &(String, String)) -> Receipt {
    let mut receipts = pointer_receipts()
        .lock()
        .unwrap_or_else(|held| held.into_inner());
    let Some(receipt) = receipts.get(key) else {
        return Receipt::Lost;
    };
    match receipt.try_recv() {
        Ok(outcome) => {
            receipts.remove(key);
            Receipt::Settled(outcome)
        }
        Err(std::sync::mpsc::TryRecvError::Empty) => Receipt::Pending,
        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
            receipts.remove(key);
            Receipt::Lost
        }
    }
}

/// The log and the person's waiting notice are independent facts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct AdviceHistory {
    noted: bool,
    notified: bool,
}

/// What the pump's answer about an advice line makes of its standing.
///
/// `None` while the pump has not answered; the caller leaves the mark as it
/// is. A delivery that landed is spoken for, and so is one that pasted and
/// withheld its Enter — the line is on the person's screen, the Enter is
/// theirs, and retyping would stack a second copy under it. One the guard
/// refused, or that no road carried, is written down once and offered again
/// on the next beat — except a refusal for a person's draft, which is held
/// until the draft goes or the watermark moves ([`Standing::HeldByADraft`]).
/// `Lost` clears the mark so the next beat looks afresh.
///
/// One of its callers holds the team table, so a pane that has to be told is
/// put into `unsaid`, for the caller to tell once no lock of its own is held
/// ([`tell_unpointed`]).
fn advice_standing(
    host: &dyn Host,
    run: &str,
    address: &str,
    term: u32,
    newest: &str,
    history: AdviceHistory,
    unsaid: &mut Vec<Unsaid>,
) -> Option<Option<Standing>> {
    let stood = match read_pointer_receipt(&(run.to_string(), address.to_string())) {
        Receipt::Pending => return None,
        Receipt::Lost => return Some(None),
        Receipt::Settled(outcome) => outcome,
    };
    Some(Some(match stood {
        zerocode_pty::DeliveryOutcome::Delivered => {
            note_delivered(run, address, newest);
            if history.notified {
                host.mail_waiting_cleared(term);
            }
            Standing::Delivered
        }
        zerocode_pty::DeliveryOutcome::Unsubmitted(_) => {
            note_pointer_withheld(run, address, term, stood);
            if history.notified {
                host.mail_waiting_cleared(term);
            }
            Standing::Unsubmitted
        }
        zerocode_pty::DeliveryOutcome::Refused(why) => {
            if !history.noted {
                note_pointer_withheld(run, address, term, stood);
            }
            // The standing below says the pane was told, so a refusal after a
            // line no road carried — written down, nobody told — tells it
            // now (t-74974).
            if !history.notified {
                unsaid.push(Unsaid {
                    run: run.to_string(),
                    address: address.to_string(),
                    term: Some(term),
                    newest: newest.to_string(),
                    why: Unpointed::Guard(why),
                });
            }
            if why == zerocode_pty::ready::Refusal::HoldsADraft {
                Standing::HeldByADraft
            } else {
                Standing::Withheld
            }
        }
        zerocode_pty::DeliveryOutcome::TimedOut => {
            if !history.noted {
                note_pointer_silent(run, address, term, NO_ROAD_CARRIED_IT);
            }
            Standing::Unreachable
        }
    }))
}

/// The window event that tells the person, at a pane, that mail is waiting for
/// its agent and was not typed (t-21017). Its words are the window's own
/// table (`term.mailWaiting.*`), keyed by the guard's token.
pub(crate) const MAIL_WAITING_NOT_TYPED_EVENT: &str = "term:mail-waiting";

/// The window event that ends the condition named by
/// [`MAIL_WAITING_NOT_TYPED_EVENT`] at a pane: its pointer landed there, or no
/// mail waits for it any longer (t-45801).
pub(crate) const MAIL_WAITING_CLEARED_EVENT: &str = "term:mail-waiting-cleared";

/// The receipt a sender's "filed, not pointed" letter is filed under, so one
/// held message costs its sender one letter however many beats offer it.
fn unpointed_receipt(newest: &str) -> String {
    format!("pointer-held:{newest}")
}

/// Why a message's pointer was not typed, in the one vocabulary the pane's
/// notice, the sender's letter and the window's log share (t-21017, t-21565).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unpointed {
    /// The pane's guard refused the line.
    Guard(zerocode_pty::ready::Refusal),
    /// The person took the pane over: its composer is theirs, and the window
    /// types nothing there (the takeover rules are unchanged).
    PaneTaken,
    /// This window holds no pane for the address — a restart left it unbound.
    NoSeat,
    /// The only pane holding the address works in another project than the
    /// run's (t-65286): nothing is typed there, and the pane is not told.
    OtherProject,
}

impl Unpointed {
    /// The token the pane's notice is keyed by. The UI words the ones it
    /// knows and reads the rest as its general "not typed" line.
    fn token(self) -> &'static str {
        match self {
            Self::Guard(why) => why.token(),
            Self::PaneTaken => "pane_taken",
            Self::NoSeat => "no_seat",
            Self::OtherProject => "other_project",
        }
    }

    fn reason(self) -> &'static str {
        match self {
            Self::Guard(zerocode_pty::ready::Refusal::HoldsADraft) => {
                "the line holds words its person typed and has not sent"
            }
            Self::Guard(zerocode_pty::ready::Refusal::Parked) => {
                "a question or an approval is waiting on that pane for its person"
            }
            Self::Guard(zerocode_pty::ready::Refusal::HandReached) => {
                "its person reached the line as it was typed"
            }
            Self::Guard(zerocode_pty::ready::Refusal::LaunchChanged) => {
                "the pane now runs a different program"
            }
            Self::Guard(zerocode_pty::ready::Refusal::InputRejected) => {
                "the terminal did not accept the input"
            }
            Self::Guard(zerocode_pty::ready::Refusal::LaunchRefused) => {
                "the pane's program refused its launch"
            }
            Self::Guard(zerocode_pty::ready::Refusal::NotTaken) => {
                "the pane's program never reported taking it"
            }
            Self::PaneTaken => {
                "its person took the pane over, so its composer is theirs and nothing is typed there"
            }
            Self::NoSeat => {
                "this window holds no pane for it — it restarted and the pane has not bound \
                 to the run again"
            }
            Self::OtherProject => {
                "the pane that holds its seat works in another project than the run's, and a \
                 run's mail is pointed only at panes of its own project"
            }
        }
    }
}

/// What the sender of a message is told when its pointer could not be typed:
/// plain words, the pane it waited for and the reason's kind — never the
/// message's body and never anything on the person's line.
fn unpointed_letter(
    run: &str,
    newest: &str,
    address: &str,
    term: Option<u32>,
    why: Unpointed,
) -> String {
    let at = term.map_or_else(|| "any pane".to_string(), |term| format!("terminal {term}"));
    format!(
        "message {newest} to {address} in {run} is filed in its inbox but was NOT pointed \
         at {at}: {}. It is not lost: `check` there reads it.",
        why.reason()
    )
}

/// A pointer the pass could not type and has not told anyone about: told
/// after the locks are down ([`tell_unpointed`]).
struct Unsaid {
    run: String,
    address: String,
    term: Option<u32>,
    newest: String,
    why: Unpointed,
}

/// A pointer was not typed: say so where each side can see it, once per
/// waiting message. The person gets the pane's own notice (when there is a
/// pane); the sender gets a letter from the ledger where it reads its mail
/// ([`writer_inbox`]), so a coordinator knows the reply sits unpointed rather
/// than waiting for an answer that cannot come.
///
/// Never while this thread holds the team table: the letter asks the ledger,
/// and the request its actor is on may be waiting for that very table. On
/// 2026-12-24 the two stood so, and the ledger answered nobody until the
/// window was started again.
fn tell_unpointed(
    host: &dyn Host,
    Unsaid {
        run,
        address,
        term,
        newest,
        why,
    }: Unsaid,
) {
    if let Some(term) = term {
        host.mail_waiting_not_typed(term, why.token());
    }
    let Some((reads_in, sender)) = writer_inbox(&run, &newest) else {
        return;
    };
    // The ledger's own letters are never answered with a letter: a worker
    // left seatless by a restart would otherwise be told about the telling.
    if sender == zerocode_core::orchestration::LEDGER_ITSELF {
        return;
    }
    post_observation_once(
        Some(&reads_in),
        &sender,
        &unpointed_letter(&run, &newest, &address, term, why),
        &unpointed_receipt(&newest),
        crate::now_epoch_ms(),
    );
}

/// Who wrote this message, as the run and the address a letter reaches it at
/// ([`zerocode_core::orchestration::Ledger::writer_inbox`]): a pane that wrote
/// into another run hears back where it reads, not where it wrote.
fn writer_inbox(run: &str, message: &str) -> Option<(String, String)> {
    let held = runtime()?;
    let image = held.actor.view().ok()?;
    let rows = cached_ledger(&held, &image);
    rows.writer_inbox(run, message)
}

/// A pointer's advice reached the composer and stopped there: the guard
/// withheld the Enter, or refused the paste. Said once per refusal, in the
/// guard's own words, beside the line that would have carried it.
fn note_pointer_withheld(
    run: &str,
    address: &str,
    term: u32,
    outcome: zerocode_pty::DeliveryOutcome,
) {
    let Some(root) = BLACKBOX.get() else { return };
    let what = match outcome {
        zerocode_pty::DeliveryOutcome::Refused(why) => {
            format!("was not typed at terminal {term}: {}", why.says())
        }
        zerocode_pty::DeliveryOutcome::Unsubmitted(why) => format!(
            "was pasted at terminal {term} and left unsubmitted: {}",
            why.says()
        ),
        zerocode_pty::DeliveryOutcome::Delivered | zerocode_pty::DeliveryOutcome::TimedOut => {
            return;
        }
    };
    crate::note_window_event(
        root,
        &format!("orchestration: the pointer for {address} in {run} {what}"),
    );
}

/// How long a waiting message counts as news the pointer may type about.
/// Past this it is history: `check` still delivers it, the black box notes it
/// once, and no composer hears about it.
const POINTER_NEWS_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;

/// Whether a waiting message is still news a letter may be written about:
/// inside [`POINTER_NEWS_WINDOW_MS`]. A run's history is not told to its
/// senders each time a window restarts.
fn is_news(run: &zerocode_core::orchestration::Run, message: &str, now_ms: i64) -> bool {
    run.message(message)
        .is_some_and(|mail| now_ms.saturating_sub(mail.created_ms) <= POINTER_NEWS_WINDOW_MS)
}

/// How many delivered watermarks the window keeps on disk. A watermark is one
/// message id per address; a run's mail is a few dozen lines, so this holds
/// weeks of them and bounds the file either way.
const DELIVERED_WATERMARKS_KEPT: usize = 512;

/// The file, under the window's data root, naming every `(run, address,
/// message)` a pointer reached Enter for. Absent when there is no root yet
/// (tests without a window, a beat before startup finished).
fn delivered_watermarks_path() -> Option<std::path::PathBuf> {
    BLACKBOX
        .get()
        .map(|root| root.join("orchestration-pointed.json"))
}

/// `(run, address, message)` triples a pointer reached Enter for, oldest first.
type DeliveredWatermarks = std::collections::VecDeque<(String, String, String)>;

fn delivered_store() -> &'static Mutex<Option<DeliveredWatermarks>> {
    static DELIVERED: OnceLock<Mutex<Option<DeliveredWatermarks>>> = OnceLock::new();
    DELIVERED.get_or_init(|| Mutex::new(None))
}

fn load_delivered_watermarks() -> DeliveredWatermarks {
    let Some(path) = delivered_watermarks_path() else {
        return DeliveredWatermarks::new();
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return DeliveredWatermarks::new();
    };
    serde_json::from_str::<Vec<(String, String, String)>>(&raw)
        .map(DeliveredWatermarks::from)
        .unwrap_or_default()
}

/// Whether a pointer already reached Enter for `newest` at `address` in
/// `run` — in this life of the window or an earlier one.
fn delivered_before(run: &str, address: &str, newest: &str) -> bool {
    let mut store = delivered_store()
        .lock()
        .unwrap_or_else(|held| held.into_inner());
    let known = store.get_or_insert_with(load_delivered_watermarks);
    known.iter().any(|(held_run, held_address, held_newest)| {
        held_run == run && held_address == address && held_newest == newest
    })
}

/// Write down that a pointer reached Enter for `newest`, so no later beat —
/// and no later window — types it again.
pub(crate) fn note_delivered(run: &str, address: &str, newest: &str) {
    let mut store = delivered_store()
        .lock()
        .unwrap_or_else(|held| held.into_inner());
    let known = store.get_or_insert_with(load_delivered_watermarks);
    let mark = (run.to_string(), address.to_string(), newest.to_string());
    if known.contains(&mark) {
        return;
    }
    known.push_back(mark);
    while known.len() > DELIVERED_WATERMARKS_KEPT {
        known.pop_front();
    }
    let Some(path) = delivered_watermarks_path() else {
        return;
    };
    let rows: Vec<&(String, String, String)> = known.iter().collect();
    if let Ok(payload) = serde_json::to_vec(&rows) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, payload).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

/// Forget every pointer this process remembers and read the watermarks back
/// from disk — what a window restart does, minus the window.
#[cfg(test)]
pub(crate) fn restart_pointer_memory_for_tests() {
    pointed()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .clear();
    pointer_receipts()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .clear();
    *delivered_store()
        .lock()
        .unwrap_or_else(|held| held.into_inner()) = None;
}

fn note_pointer_stale(run: &str, address: &str, newest: &str) {
    let Some(root) = BLACKBOX.get() else { return };
    crate::note_window_event(
        root,
        &format!(
            "orchestration: {newest} for {address} in {run} is older than the pointer's news \
             window — left to `check`, nothing typed"
        ),
    );
}

/// A new turn began in this pane: it is not idle, and whatever pointer state
/// it carried is stale.
/// Terminals the window has HEARD since the last beat — a turn beginning or
/// ending, either is a sound — each with when the latest sound's state
/// began, on the pane's own clock ([`zerocode_core::hook::state_clock`]).
/// Only the window sees beginnings, so only the window can carry them; the
/// readiness sweep drains this on the beat and hands it to the actor, whose
/// seat table knows whose worker each is and whose ledger reads each sound
/// as the seat stood when it began — a late sound from a pane's last
/// occupant is never its next one's (t-6740 r3).
fn spoken_terms() -> &'static Mutex<std::collections::HashMap<u32, i64>> {
    static SPOKEN: OnceLock<Mutex<std::collections::HashMap<u32, i64>>> = OnceLock::new();
    SPOKEN.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Write a sound down for the beat's sweep. A later sound in the same beat
/// stands for the terminal: it is the one the pane's present occupant is
/// likelier to have made, and one sound is all the window ever asks for.
fn heard(term: u32, began_ms: i64) {
    spoken_terms()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .entry(term)
        .and_modify(|held| *held = (*held).max(began_ms))
        .or_insert(began_ms);
}

/// What the hooks last said about each terminal's need for a PERSON —
/// the window's half of `agentWait`. Three values on purpose (Orca's own
/// contract, `orchestration-worker-observation.ts`): absent from the map is
/// "never evaluated" — an agent that wires no hooks, a pane before its first
/// report — and absence is never "not waiting"; `None` is "looked, nothing
/// waiting"; `Some(since)` is a composer holding a question for the person,
/// stamped with when that state began.
fn pane_attention() -> &'static Mutex<std::collections::HashMap<u32, Option<i64>>> {
    static ATTENTION: OnceLock<Mutex<std::collections::HashMap<u32, Option<i64>>>> =
        OnceLock::new();
    ATTENTION.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// A hook report said whether this terminal is waiting on the person: the
/// window's own record of it, written under `pane_states` so it stands in the
/// order the words do. Asks the ledger nothing: its worker can be waiting for
/// an observation that needs that lock (t-75383). [`pane_attention_told`] is
/// the other half.
pub(crate) fn pane_attention_seen(term: u32, waiting_since: Option<i64>) {
    pane_attention()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .insert(term, waiting_since);
}

/// Tell the ledger of a wait [`pane_attention_seen`] wrote down, with no lock
/// held: this stands in the actor's line, and a move's commit can be ahead.
///
/// The map records what the window SAW; it is not the record of what the
/// ledger was TOLD (t-6740). Every sighting of a wait goes to the actor, and
/// the ledger's own lines decide whether it is news: the same wait — the
/// same seat, word and `since` — is one line however often it is seen
/// ([`zerocode_core::orchestration::ReceiverNews`]). So a sighting the
/// ledger could not write down — a degraded window, a runtime not up yet, a
/// store that refused the write — is told on the next sighting of the same
/// wait, with nothing in this window's memory standing in its way. Only a
/// report that says the pane waits on the person reaches the actor — that
/// wait's own events (the question, its permission request, its
/// notification), never a working turn's tool events — and a look at a
/// fact already told writes nothing.
pub(crate) fn pane_attention_told(term: u32, since_ms: i64, now_ms: i64) {
    // A hook event, not a verb: as in [`pane_turn_ended`], a degraded
    // window has nobody to refuse and simply does not tell — this time.
    if unavailable().is_some() {
        return;
    }
    if let Some(held) = runtime()
        && let Ok((moved, _)) = held.actor.pane_attention(term, since_ms, now_ms)
    {
        rang(moved);
    }
}

/// The terminal is gone; its number's next life starts unevaluated.
pub(crate) fn forget_pane_attention(term: u32) {
    pane_attention()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .remove(&term);
}

/// Lay the window's word for each row's PANE over a worker-observation answer.
///
/// `seat: live | gone | unknown` (t-2512 §1.4). The ledger's rows travel
/// untouched; this adds the one fact only the window holds — whether the
/// terminal behind `team/pane` is there — resolved against whichever table
/// holds that seat, the caller's or another leader's. `live` and `gone` are
/// the window's own machine answer; `unknown` is a seat no table maps, which
/// is where the ledger's `paneMissingSinceMs` (the reconciler's proof, written
/// on the row) is the only word left, and where nobody has looked otherwise.
/// A foreign row's `term` is filled in here too, so `agentWait` and the
/// coordinator reading the roster get the terminal the ledger could not name.
fn garnish_seats(host: &dyn Host, verb: Option<&str>, reply: &mut zerocode_hookd::TeamAnswer) {
    if reply.exit_code != 0 || !matches!(verb, Some("worker-show") | Some("worker-list")) {
        return;
    }
    let Ok(mut answer) = serde_json::from_str::<serde_json::Value>(&reply.stdout) else {
        return;
    };
    // Resolve every seat under one table lock, then let the lock go before
    // the host is asked anything — the lock order the file keeps everywhere.
    let resolved: Vec<Option<u32>> = {
        let tables = crate::agent_teams::teams();
        let seat_of = |worker: &serde_json::Value| -> Option<u32> {
            let team = worker["team"].as_str()?;
            let pane = worker["pane"].as_str()?;
            tables.get(team)?.term_of(pane)
        };
        match answer["workers"].as_array() {
            Some(workers) => workers.iter().map(seat_of).collect(),
            None => vec![seat_of(&answer)],
        }
    };
    let garnish = |worker: &mut serde_json::Value, term: Option<u32>| {
        let seat = match term {
            Some(term) => {
                if worker["term"].is_null() {
                    worker["term"] = serde_json::json!(term);
                }
                if host.pane_exists(term) {
                    "live"
                } else {
                    "gone"
                }
            }
            None if worker["paneMissingSinceMs"].is_number() => "gone",
            None => "unknown",
        };
        worker["seat"] = serde_json::json!(seat);
    };
    match answer["workers"].as_array_mut() {
        Some(workers) => {
            for (worker, term) in workers.iter_mut().zip(resolved) {
                garnish(worker, term);
            }
        }
        None => garnish(&mut answer, resolved.into_iter().next().flatten()),
    }
    reply.stdout = format!("{answer}\n");
}

/// Lay the window's `agentWait` verdict over a worker-observation answer.
///
/// The ledger's rows travel untouched — this adds ONE field the ledger
/// cannot know, keyed off the `term` the answer already carries, and only
/// for the two verbs that observe workers. The three-valued contract is the
/// map's own (see [`pane_attention`]); a worker whose pane has no terminal
/// stays absent, because an unattached pane was never looked at.
fn garnish_agent_wait(verb: Option<&str>, reply: &mut zerocode_hookd::TeamAnswer) {
    if reply.exit_code != 0 || !matches!(verb, Some("worker-show") | Some("worker-list")) {
        return;
    }
    let Ok(mut answer) = serde_json::from_str::<serde_json::Value>(&reply.stdout) else {
        return;
    };
    let looked = pane_attention()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .clone();
    let garnish = |worker: &mut serde_json::Value| {
        let Some(term) = worker["term"].as_u64() else {
            return;
        };
        match looked.get(&(term as u32)) {
            Some(Some(since)) => {
                let source = match worker["agent"].as_str() {
                    Some("zo") => "channel",
                    _ => "hook",
                };
                worker["agentWait"] = serde_json::json!({ "source": source, "since": since });
            }
            Some(None) => worker["agentWait"] = serde_json::Value::Null,
            // Never evaluated: the field stays ABSENT, which must not print
            // the same as an evaluated "none".
            None => {}
        }
    };
    match answer["workers"].as_array_mut() {
        Some(workers) => workers.iter_mut().for_each(garnish),
        None => garnish(&mut answer),
    }
    reply.stdout = format!("{answer}\n");
}

/// Lay `idleSinceMs` over a worker-observation answer (t-15313): when the
/// worker's lead came to rest, or `null` while it is at work — the pane's
/// fact ([`pane_rests`]), beside the `unreadMail` the ledger answered. The
/// two together are the idle notice's facts, readable before any notice
/// is due; a worker whose pane has no terminal here is left without the
/// field, because nothing here measured it.
fn garnish_idle_since(verb: Option<&str>, reply: &mut zerocode_hookd::TeamAnswer) {
    if reply.exit_code != 0 || !matches!(verb, Some("worker-show") | Some("worker-list")) {
        return;
    }
    let Ok(mut answer) = serde_json::from_str::<serde_json::Value>(&reply.stdout) else {
        return;
    };
    let rests = pane_rests()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .clone();
    let garnish = |worker: &mut serde_json::Value| {
        let Some(term) = worker["term"]
            .as_u64()
            .and_then(|term| u32::try_from(term).ok())
        else {
            return;
        };
        worker["idleSinceMs"] = serde_json::json!(rests.get(&term).map(|(since, _)| since));
    };
    match answer["workers"].as_array_mut() {
        Some(workers) => workers.iter_mut().for_each(garnish),
        None => garnish(&mut answer),
    }
    reply.stdout = format!("{answer}\n");
}

/// Terminals already reported taken, so the hot key path pays one set probe
/// after the first report instead of an actor round trip per keystroke.
/// Cleared with the terminal (`agent_teams::forget_term` calls back here):
/// the NEXT incarnation of that number is a different pane.
fn taken_terms() -> &'static Mutex<std::collections::HashSet<u32>> {
    static TAKEN: OnceLock<Mutex<std::collections::HashSet<u32>>> = OnceLock::new();
    TAKEN.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// Provider sessions already written for each terminal incarnation.
///
/// The whole value is the key: a later hook can attach a transcript path to
/// the same provider id. An entry lands only after the actor confirms a
/// durable move, so a store refusal or a session observed before a worker is
/// seated is retried by the next hook report.
type ReportedSessions = std::collections::HashMap<u32, zerocode_core::ProviderSession>;

fn reported_sessions() -> &'static Mutex<ReportedSessions> {
    static REPORTED: OnceLock<Mutex<ReportedSessions>> = OnceLock::new();
    REPORTED.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// A person's hand landed real keys in this terminal.
///
/// Called from the window's OWN key road — never from paste delivery or any
/// programmatic write — because "the person took this pane" must mean a
/// hand, not a machine — and only a hand that put the person's own words on
/// the line (`human_write`'s answer, t-17644). One report per terminal while
/// it stays taken: the ledger marks the worker sitting there as the
/// person's, and the gate keeps every later keystroke to a lock-and-probe
/// until the beat sees the pane returned ([`forget_returned_terms`]).
///
/// Answers the seat this report marked, `team/pane`, for the window log's
/// takeover line (t-57712), and `None` when it marked nothing. `hand` is
/// that line's kind of hand — `key <Name>`, `words`, `paste`, `ime` — and
/// never what it typed.
pub(crate) fn pane_taken_over(term: u32, hand: &str, now_ms: i64) -> Option<String> {
    {
        let mut taken = taken_terms()
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        if !taken.insert(term) {
            return None;
        }
    }
    if unavailable().is_some() {
        return None;
    }
    let held = runtime()?;
    let (moved, _) = held.actor.pane_taken_over(term, hand, now_ms).ok()?;
    rang(moved);
    let mut seat = None;
    if moved {
        ShellPaneTable.with_seat_of_term(term, &mut |found| {
            seat = found.map(|(team, pane)| format!("{team}/{pane}"));
        });
    }
    seat
}

/// The window event that tells the person their words went into a worker's
/// pane and made it theirs (t-69526): `{ term, worker }`, said once per
/// takeover through the window's toast.
pub(crate) const TAKEN_OVER_EVENT: &str = "term:taken-over";

/// The live worker seated at `term`, by id — the toast's name for the pane a
/// takeover just marked (t-69526). `None` where no worker of a run sits.
pub(crate) fn worker_at_term(term: u32) -> Option<String> {
    let (_, address) = seat_of_term(term)?;
    address
        .strip_prefix(zerocode_core::orchestration::WORKER_ADDRESS_PREFIX)
        .map(str::to_string)
}

/// The terminal a live worker sits in, read from its row and the seats.
fn term_of_worker(ledger: &Ledger, seats: &TeamSeatIndex, worker_id: &str) -> Option<u32> {
    let worker = ledger
        .runs()
        .iter()
        .flat_map(|run| run.workers.iter())
        .find(|one| one.id == worker_id && one.state.is_live())?;
    seats
        .get(worker.team.as_str())?
        .get(worker.pane.as_str())
        .copied()
}

/// `worker-return` is the ledger's verb, but only the window can see the
/// line (t-17644): a pane holding a draft of the person's own words is
/// genuinely theirs, and handing it back would type the next pointer on top
/// of what they are writing.
///
/// The field is looked at again first (t-94842): words the person erased, or a
/// composition they let go of, leave the mark standing until the live field is
/// seen empty, and nothing else looks at a pane the ledger delivers nothing to.
fn return_refused(host: &dyn Host, argv: &[String]) -> Option<String> {
    if argv.first().map(String::as_str) != Some("worker-return") {
        return None;
    }
    let worker = argv
        .windows(2)
        .find(|pair| pair[0] == "--worker")
        .map(|pair| pair[1].as_str())?;
    let term =
        with_ledger_seats(|ledger, seats| term_of_worker(ledger, seats, worker)).flatten()?;
    host.reread_line(term);
    // The verb itself is the only road back (t-17644): a worker's own letters
    // leave the pane the person's (t-69526).
    crate::human_input::holds_own_words(term).then(|| {
        format!(
            "worker {worker}'s pane holds words the person typed and has not sent — \
             it is still theirs; once they send or clear them, `worker-return --worker \
             {worker}` gives it back"
        )
    })
}

/// Let the key gate forget every pane the ledger holds as its own again
/// (t-17644): one handed back with `worker-return`. The next hand of the
/// person's own words in that pane is a takeover again, reported afresh.
fn forget_returned_terms() {
    let Some(returned) = with_ledger_seats(|ledger, seats| {
        ledger
            .runs()
            .iter()
            .flat_map(|run| run.workers.iter())
            .filter(|worker| worker.state.is_live() && !worker.taken_over)
            .filter_map(|worker| {
                seats
                    .get(worker.team.as_str())?
                    .get(worker.pane.as_str())
                    .copied()
            })
            .collect::<std::collections::HashSet<u32>>()
    }) else {
        return;
    };
    taken_terms()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .retain(|term| !returned.contains(term));
}

/// The window is on its way out, and every pane in it goes with it (t-3058).
///
/// Said at the first exit signal — a relaunch, a quit, the run loop's own
/// exit — and idempotent after it. Seated workers sleep NOW, with their
/// dispatch open and their task still dispatched, so a pane that exits on
/// the way out settles nothing: before this road existed, the pane reaper
/// could reach `terminal_gone` first and the worker was written down as
/// dead (`the terminal holding this worker exited`, a gate on its task)
/// while the next window resumed the very same conversation into the very
/// same checkout with no seat to report from.
///
/// And before any seat sleeps, the census is read (t-6428): the goodbye
/// names the road the window is leaving by and, for every live worker, the
/// turn and the commands it cuts — `census` is the window's reading
/// ([`restart_census::take`]), asked on every call and cheap on every call
/// after the first, when nobody live is left to read.
pub(crate) fn window_exiting(
    now_ms: i64,
    road: crate::exit_runtime::ExitRoad,
    census: &dyn Fn() -> restart_census::RestartCensus,
) {
    // A landing check the window still runs goes with it; its row waits for the next sweep.
    crate::land_check::stop_running();
    let taken = census();
    // Once per exit for the road, and whenever there are workers to name:
    // the first call is the one that finds them, before they sleep.
    let first = !GOODBYE_SAID.swap(true, std::sync::atomic::Ordering::SeqCst);
    if (first
        || !taken.workers.is_empty()
        || !taken.coordinators.is_empty()
        || !taken.tabs.is_empty())
        && let Some(root) = BLACKBOX.get()
    {
        // What each worker's wake will be told was cut (t-6428 ⑤) — left
        // before the lines. An older note is stale for every worker this
        // goodbye read; what it said of a worker still asleep — one no road
        // brought back in this window — is still the last word about that
        // worker's cut turn, and goes on to the next (t-7812 R2).
        let asleep = sleeping_workers();
        if let Err(error) =
            restart_census::leave_cut(root, &taken, &|worker| asleep.contains(worker))
        {
            crate::note_window_event(
                root,
                &format!("exit: the cut commands were not left for the wakes: {error}"),
            );
        }
        for line in restart_census::goodbye_lines(
            &road.to_string(),
            crate::exit_runtime::choice().word(),
            &taken,
        ) {
            crate::note_window_event(root, &line);
        }
    }
    if unavailable().is_some() {
        return;
    }
    let Some(held) = runtime() else {
        return;
    };
    match held.actor.window_exiting(now_ms) {
        Ok((swept, _)) => {
            if swept.sleeping > 0
                && let Some(root) = BLACKBOX.get()
            {
                crate::note_window_event(
                    root,
                    &format!(
                        "orchestration: {} terminals go to sleep with the window",
                        swept.sleeping
                    ),
                );
            }
            rang(swept.moved);
        }
        Err(_) => note_ledger_unwritten("the window's goodbye"),
    }
}

/// Whether a goodbye on this way out went unanswered for its whole
/// patience (t-49062): every later call on the same way out goes without
/// waiting again.
static GOODBYE_UNANSWERED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// [`window_exiting`] on a road out of the window (t-49062): said on a thread
/// of its own, and waited for at most [`crate::exit_runtime::LEDGER_PATIENCE`].
/// Every road calls this on the main thread — the close's exit, ⌘Q, a restart
/// button, the menu-bar Quit — and the goodbye asks the ledger's actor, which
/// twice on 2026-10-12 never answered. A goodbye that does not answer in time
/// is left to finish if it can; the window goes on and says so in one line,
/// and the next boot's sweep puts every seat the ledger still holds live to
/// sleep, as it does after a crash ([`RuntimeActor::window_restarted`]). What
/// is lost is the census's note of what each turn was cut in.
/// Whether the ledger answered this way out's goodbye (t-76489): a road
/// after it on the way out reads the ledger only then — a ledger that did
/// not answer the goodbye would hold the exit's own write past its patience.
pub(crate) fn goodbye_answered() -> bool {
    !GOODBYE_UNANSWERED.load(std::sync::atomic::Ordering::Acquire)
}

pub(crate) fn goodbye_within(
    now_ms: i64,
    road: crate::exit_runtime::ExitRoad,
    census: impl Fn() -> restart_census::RestartCensus + Send + 'static,
) {
    goodbye_on(now_ms, road, census, &GOODBYE_UNANSWERED);
}

/// [`goodbye_within`], with `unanswered` marking a goodbye that went
/// unanswered on this way out.
fn goodbye_on(
    now_ms: i64,
    road: crate::exit_runtime::ExitRoad,
    census: impl Fn() -> restart_census::RestartCensus + Send + 'static,
    unanswered: &std::sync::atomic::AtomicBool,
) {
    if unanswered.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let (said, answered) = std::sync::mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("zerocode-goodbye".to_string())
        .spawn(move || {
            window_exiting(now_ms, road, &census);
            let _ = said.send(());
        });
    if spawned.is_ok()
        && answered
            .recv_timeout(crate::exit_runtime::LEDGER_PATIENCE)
            .is_ok()
    {
        return;
    }
    unanswered.store(true, std::sync::atomic::Ordering::Release);
    if let Some(root) = BLACKBOX.get() {
        crate::note_window_event(
            root,
            &format!(
                "exit by {road} · census unread · the goodbye did not answer within {} ms: the \
                 window goes without it, and the next boot puts the seats the ledger still \
                 holds to sleep",
                crate::exit_runtime::LEDGER_PATIENCE.as_millis()
            ),
        );
    }
}

/// Every worker the ledger holds asleep right now — what a goodbye may still
/// owe a continuation to (t-7812 R2). Empty when the ledger cannot be read:
/// nothing is carried on a guess.
fn sleeping_workers() -> std::collections::HashSet<String> {
    let Some(held) = runtime() else {
        return std::collections::HashSet::new();
    };
    let Ok(image) = held.actor.view() else {
        return std::collections::HashSet::new();
    };
    let ledger = cached_ledger(&held, &image);
    ledger
        .runs()
        .iter()
        .flat_map(|run| run.workers.iter())
        .filter(|worker| worker.state == WorkerState::Sleeping)
        .map(|worker| worker.id.clone())
        .collect()
}

/// The conversation the ledger recorded for `worker` — what its reseat would
/// resume — read for a door that is about to resume the same conversation
/// from a record that may know less of it (t-7812).
pub(crate) fn sleeper_record(worker: &str) -> Option<zerocode_core::ProviderSession> {
    let held = runtime()?;
    let image = held.actor.view().ok()?;
    let ledger = cached_ledger(&held, &image);
    ledger
        .runs()
        .iter()
        .find_map(|run| run.worker(worker))
        .and_then(|row| row.session.clone())
}

/// The sleeper a conversation the window is about to resume would be, if
/// it is one — asked before the pane exists, so the resume nudge can say
/// so in words (t-3058). A read; [`pane_resumed`] is the write.
pub(crate) fn sleeper_awaiting(checkout: &str, agent: &str, session_id: &str) -> Option<String> {
    if unavailable().is_some() {
        return None;
    }
    let held = runtime()?;
    let image = held.actor.view().ok()?;
    let ledger = cached_ledger(&held, &image);
    ledger
        .sleeper_awaiting(checkout, agent, session_id)
        .map(|worker| worker.id.clone())
}

/// The ledger's word on a conversation a door is about to bring back
/// (t-57717): the worker row it is ([`Ledger::worker_of_conversation`]), that
/// row's state — `taken` for a pane the person took — and whether its worker
/// is finished with it ([`Ledger::finished_worker_of`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConversationWorker {
    pub(crate) worker: String,
    pub(crate) word: &'static str,
    pub(crate) finished: bool,
}

/// [`ConversationWorker`] for `agent`'s `session_id`, read now. `Ok(None)` for
/// a conversation no worker reported, and for a window with no durable ledger
/// at all; `Err` with why for a ledger on this disk that does not answer now
/// ([`holds_ledger`]) — never read as "nobody's".
///
/// A conversation that holds a run's coordinator seat is never `finished`
/// (t-76489), whatever worker row once carried it: it is the person's, and a
/// road that read it off a stored record brings it back.
pub(crate) fn worker_of_conversation(
    agent: &str,
    session: &zerocode_core::ProviderSession,
) -> Result<Option<ConversationWorker>, String> {
    let Some((_, ledger)) = holds_ledger()? else {
        return Ok(None);
    };
    let seated = seats(
        &ledger,
        &zerocode_core::orchestration::receipt_actor(agent, session.key, &session.id),
    );
    Ok(ledger
        .worker_of_conversation(agent, &session.id)
        .map(|row| ConversationWorker {
            worker: row.id.clone(),
            word: if row.taken_over {
                "taken"
            } else {
                row.state.as_str()
            },
            finished: !seated && ledger.finished_worker_of(agent, &session.id).is_some(),
        }))
}

/// Which stored conversations are finished workers' (t-57717), the ledger read
/// once for a whole set of records: the worker, by `agent`, the record's key
/// word (`session_id`, `conversation_id`) and the id. A conversation that
/// holds a run's coordinator seat is the person's, whatever worker row once
/// carried it (t-76489) — the same exception [`worker_conversations`] makes.
/// `None` when this window has no ledger to ask or cannot read it now — the
/// records then pass as they stand, so a ledger fault never takes a person's
/// own conversation out of what a workspace opens with.
pub(crate) fn finished_conversations() -> Option<impl Fn(&str, &str, &str) -> Option<String>> {
    let (_, ledger) = holds_ledger().ok()??;
    Some(move |agent: &str, key: &str, session_id: &str| {
        if seats(&ledger, &stored_actor(agent, key, session_id)) {
            return None;
        }
        ledger
            .finished_worker_of(agent, session_id)
            .map(|worker| worker.id.clone())
    })
}

/// The receipt identity of a stored record's conversation: `agent`, the
/// record's key word and the id (t-57717, t-76489).
fn stored_actor(agent: &str, key: &str, session_id: &str) -> String {
    let key = if key == "conversation_id" {
        zerocode_core::SessionKey::ConversationId
    } else {
        zerocode_core::SessionKey::SessionId
    };
    zerocode_core::orchestration::receipt_actor(agent, key, session_id)
}

/// Which run's coordinator seat a conversation holds (t-76489), the ledger
/// read once for a whole set of panes: the run id, by `agent`, the record's
/// key word and the id. `None` when this window has no ledger to ask or
/// cannot read it now.
pub(crate) fn seated_conversations() -> Option<impl Fn(&str, &str, &str) -> Option<String>> {
    let (_, ledger) = holds_ledger().ok()??;
    Some(move |agent: &str, key: &str, session_id: &str| {
        let actor = stored_actor(agent, key, session_id);
        ledger
            .runs()
            .iter()
            .find(|run| seated_as(run.coordinator.as_ref(), &actor))
            .map(|run| run.id.clone())
    })
}

/// Which stored conversations are any worker's (t-57717), whatever its row
/// stands at — a worker's conversation is the ledger's to bring back, never
/// the window's file — save a pane the person took and a conversation that
/// holds a run's seat: both are the person's. By `agent`, the record's key
/// word (`session_id`, `conversation_id`) and the id; `None` as
/// [`finished_conversations`] answers it.
pub(crate) fn worker_conversations() -> Option<impl Fn(&str, &str, &str) -> Option<String>> {
    let (_, ledger) = holds_ledger().ok()??;
    Some(move |agent: &str, key: &str, session_id: &str| {
        if seats(&ledger, &stored_actor(agent, key, session_id)) {
            return None;
        }
        ledger
            .worker_of_conversation(agent, session_id)
            .filter(|row| !row.taken_over)
            .map(|row| row.id.clone())
    })
}

/// The window is resuming a conversation into `term` (t-3058): this
/// checkout, this agent, this provider session. If a sleeper is that
/// conversation, the ledger seats it there as the same worker — dispatch and
/// task kept, no handover — and the window says so in its log. The witness
/// is the window's own fact about the pane it is opening; nothing is
/// inferred. Asked before the pane's process starts (t-7812): the seat is
/// durable before anything in the pane can type or report.
///
/// Answers the worker seated, `Ok(None)` for a pane that seats nobody — the
/// ordinary conversation a person reopened — and `Err` when the ledger could
/// not be asked or would not write: a wake that expected a worker must not
/// take that for a person's tab (t-7812 R1).
pub(crate) fn pane_resumed(
    term: u32,
    checkout: &str,
    agent: &str,
    session_id: &str,
    now_ms: i64,
) -> Result<Option<String>, String> {
    if let Some(why) = unavailable() {
        return Err(why);
    }
    let held = runtime().ok_or_else(|| "the orchestration ledger is not open".to_string())?;
    let seated = match held
        .actor
        .worker_pane_resumed(term, checkout, agent, session_id, now_ms)
    {
        Ok((seated, _)) => seated,
        Err(why) => {
            note_ledger_unwritten("a resumed pane's seat");
            return Err(format!("the ledger did not write the seat ({why:?})"));
        }
    };
    if let Some(worker) = &seated {
        // Seated by its door: an account switch's mark for this window's
        // own reseat of it has nothing left to name (t-7538).
        forget_switch_mark(worker);
        if let Some(root) = BLACKBOX.get() {
            crate::note_window_event(
                root,
                &format!(
                    "orchestration: worker {worker} is seated again by its resumed pane, \
                     terminal {term} in {checkout}"
                ),
            );
        }
        rang(true);
    }
    Ok(seated)
}

/// The pane `pane_resumed` seated `worker` in never started (t-7812): the
/// sleeper goes back to sleep, so the ledger's reseat or another door can
/// still bring it back. Called only after the pane's seat is gone from the
/// team table — the actor refuses a seat that is still open. Answers whether
/// the sleeper went back.
pub(crate) fn resumed_pane_never_started(worker: &str) -> bool {
    let Some(held) = runtime() else {
        return false;
    };
    match held
        .actor
        .resumed_pane_never_started(worker, crate::now_epoch_ms())
    {
        Ok((moved, _)) => {
            rang(moved);
            moved
        }
        Err(_) => {
            note_ledger_unwritten("a resumed pane that never started");
            false
        }
    }
}

/// When this window booted, on the ledger's clock — the moment from which
/// a sleeper's grace ([`RESEAT_GRACE_MS`]) is measured (t-3058).
///
/// Set once by [`prepare`]. A test binary never opens the production window,
/// so a test that drives the grace names its own boot on its own thread.
static BOOTED_AT_MS: OnceLock<i64> = OnceLock::new();

fn booted_at_ms() -> Option<i64> {
    #[cfg(test)]
    if let Some(named) = tests::booted_at_override() {
        return Some(named);
    }
    BOOTED_AT_MS.get().copied()
}

/// Ask every live coordinator team to seat its own run's sleepers, once,
/// before the grace kills them.
///
/// The overrides cell is handed back exactly as it stands: [`reseat_sleeping`]
/// takes ownership of what a caller passes and writes it into the cell, so a
/// sweep that passed an empty list would erase the launcher's stored
/// overrides on its way past. Reading them out and handing them straight back
/// makes this call a no-op for that cell.
///
/// The native host supplies the returned conversation's actor, just as it
/// does for a mounted tab. A new team need not have a seat binding yet.
fn seat_what_the_grace_would_kill(host: &dyn Host, held: &RuntimeSeat) {
    let leaders: Vec<u32> = {
        let teams = crate::agent_teams::teams();
        teams.values().map(|team| team.leader_term).collect()
    };
    for leader in leaders {
        let overrides = held
            .overrides
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .clone();
        let actor = host.actor_for(leader);
        let seated = reseat_sleeping(host, overrides, leader, actor.as_deref());
        if seated > 0
            && let Some(root) = BLACKBOX.get()
        {
            crate::note_window_event(
                root,
                &format!(
                    "orchestration: the grace seated {seated} sleeping worker(s) under                      leader term {leader} instead of ending them"
                ),
            );
        }
    }
}

/// The grace, on the beat (t-3058): a sleeper that nothing seated again —
/// neither the ledger's own reseat nor a resumed pane as its witness —
/// within [`RESEAT_GRACE_MS`] of this window's boot dies, announced to its
/// run with the dispatch id a `--retry-of` needs.
///
/// Measured from the boot rather than from the exit that put it to sleep:
/// the grace is the time THIS window had to bring the pane back, and a
/// window that stayed closed overnight has had none of it. A sleeper the
/// beat finds under a window younger than the grace is left exactly as it
/// is — and so is every sleeper once this window has said its goodbye
/// (t-9091): the beat keeps running for as long as the way out takes, and
/// the sleepers that goodbye made belong to the next window's boot.
///
/// The grace ends with one more attempt, not with the killing.
/// [`reseat_sleeping`] is what a returned coordinator tab calls, and until
/// now nothing else called it: a window could boot with a live coordinator
/// team and three sleepers on its run, and the beat would announce all three
/// dead without once asking that team to seat them. It happened
/// (2026-09-18): the work was finished and committed in every one of them,
/// and a person had to notice and say so. So the sweep now walks the live
/// teams first and only expires what is still asleep afterwards. A reseat
/// that seats nothing — no coordinator for that run, no empty chair — leaves
/// the sleeper exactly where the killing finds it, which is the old
/// behaviour and the right one.
fn expire_sleepers(host: &dyn Host, now_ms: i64) {
    let Some(booted) = booted_at_ms() else {
        return;
    };
    if now_ms < booted.saturating_add(RESEAT_GRACE_MS) {
        return;
    }
    let Some(held) = runtime() else {
        return;
    };
    seat_what_the_grace_would_kill(host, &held);
    // The overdue read and the endings in the restore line: an account
    // switch holds it from the rest of its worker to that worker's new
    // pane (t-7538), and a sleeper read between the two is a worker in
    // the middle of moving, not one nothing seated.
    let _line = RESTORE_LINE.lock().unwrap_or_else(|held| held.into_inner());
    let Ok(image) = held.actor.view() else {
        return;
    };
    // The grace is the NEXT window's once this one has said its goodbye
    // (t-9091): read off the same image as the sleepers, so a sleeper this
    // window's own goodbye made is never in the list below.
    if image.said_goodbye() {
        return;
    }
    let ledger = cached_ledger(&held, &image);
    let overdue: Vec<String> = ledger
        .runs()
        .iter()
        .flat_map(|run| run.workers.iter())
        .filter(|worker| worker.state == WorkerState::Sleeping)
        // A sleeper whose last pane's program was not seen to leave is not
        // one nothing seated: it waits for that program (t-7538, R3).
        .filter(|worker| worker.exit_unconfirmed.is_none())
        .map(|worker| worker.id.clone())
        .collect();
    drop(ledger);
    drop(image);
    for worker in overdue {
        if held.actor.sleeper_expired(&worker, now_ms).is_ok() {
            if let Some(root) = BLACKBOX.get() {
                crate::note_window_event(
                    root,
                    &format!(
                        "orchestration: sleeping worker {worker} was not resumed within the \
                         grace and its attempt ended"
                    ),
                );
            }
            rang(true);
        }
    }
}

/// The live workers seated in THIS window's panes, each with the terminal
/// that holds it — who leaving the window would cut (t-3058, t-6428). A live
/// row with a seat this window maps; sleepers, orphans nobody maps and
/// released rows are not panes a restart would cut. The restart census
/// ([`restart_census::take`]) reads its workers here and nowhere else.
pub(crate) fn seated_live_workers() -> Vec<restart_census::Seated> {
    seated_live_workers_read().unwrap_or_default()
}

/// [`seated_live_workers`], or `None` when the ledger cannot be read now. A
/// caller that must not mistake a worker's pane for a person's refuses on
/// `None` (`cmd::wire::ledger_pane_refusal`, t-84850 r4).
pub(crate) fn seated_live_workers_read() -> Option<Vec<restart_census::Seated>> {
    with_ledger_seats(|ledger, seats| {
        ledger
            .runs()
            .iter()
            .flat_map(|run| run.workers.iter())
            .filter(|worker| worker.state.is_live() && worker.state.may_occupy_pane())
            .filter_map(|worker| {
                let term = seats
                    .get(worker.team.as_str())
                    .and_then(|panes| panes.get(worker.pane.as_str()))?;
                Some(restart_census::Seated {
                    worker: worker.id.clone(),
                    agent: worker.agent.clone(),
                    term: *term,
                })
            })
            .collect()
    })
}

/// Every run's coordinator seated in THIS window's panes, with the terminal
/// that holds it (t-11537): the run's live seat, where this window's team
/// table maps it. What the goodbye writes down beside the workers, so the
/// wake that brings the coordinator's conversation back knows it was here.
pub(crate) fn seated_coordinators() -> Vec<restart_census::KeyedPane> {
    seated_coordinators_read().unwrap_or_default()
}

/// [`seated_coordinators`], or `None` when the ledger cannot be read now — a
/// runtime that is not up, or a view that failed. A caller that must not
/// mistake a coordinator's pane for a person's refuses on `None`
/// (`cmd::wire::pane_the_ledger_drives`, t-84850 r2).
pub(crate) fn seated_coordinators_read() -> Option<Vec<restart_census::KeyedPane>> {
    with_ledger_seats(|ledger, seats| {
        ledger
            .runs()
            .iter()
            .filter_map(|run| {
                let (team, pane) = run.coordinator_live()?.seat.split_once('/')?;
                let term = seats.get(team).and_then(|panes| panes.get(pane))?;
                Some(restart_census::KeyedPane {
                    key: run.address(),
                    term: *term,
                })
            })
            .collect()
    })
}

/// A hook observed a provider session in this terminal.
///
/// Ordinary panes and reports that race ahead of worker seating answer
/// `moved: false` and are deliberately not cached. The same event can then be
/// replayed once the term is a ledger worker. Errors follow the same rule.
pub(crate) fn pane_session_reported(
    term: u32,
    session: &zerocode_core::ProviderSession,
    now_ms: i64,
) {
    if reported_sessions()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .get(&term)
        == Some(session)
    {
        return;
    }
    if unavailable().is_some() {
        return;
    }
    let Some(held) = runtime() else {
        return;
    };
    if let Ok((true, _)) = held
        .actor
        .worker_session_reported(term, session.clone(), now_ms)
    {
        reported_sessions()
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .insert(term, session.clone());
        rang(true);
    }
}

/// A pane re-entered a conversation no door named (t-68069): the ledger tells
/// its worker's coordinator which, once. A pane no worker sits in has no run to
/// tell, and the window's log keeps its line.
pub(crate) fn pane_conversation_picked(
    term: u32,
    session: &zerocode_core::ProviderSession,
    now_ms: i64,
) {
    if unavailable().is_some() {
        return;
    }
    let Some(held) = runtime() else {
        return;
    };
    if let Ok((true, _)) = held
        .actor
        .worker_conversation_picked(term, session.clone(), now_ms)
    {
        rang(true);
    }
}

/// The terminal is gone; its number may be minted again for a fresh pane.
pub(crate) fn forget_taken_term(term: u32) {
    taken_terms()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .remove(&term);
    reported_sessions()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .remove(&term);
}

/// `began_ms` is when the pane's present state began — the pane's own clock
/// ([`zerocode_core::hook::state_clock`]), unmoved while the state repeats.
pub(crate) fn pane_turn_began(term: u32, began_ms: i64) {
    heard(term, began_ms);
    /* Written down as RUNNING rather than struck out. Both readings refuse to
     * type here, so the old erasure looked equivalent — but it threw away the
     * one fact that separates a pane which will be measured at rest in a
     * minute from a pane nothing will ever measure at all. Only removal, on
     * the roads where the terminal itself is gone, may leave this map. */
    pane_turns()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .insert(
            term,
            PaneTurn::Running {
                heard: crate::standing_clock::now(),
            },
        );
    pane_rests()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .remove(&term);
    // A hold on the pane's own question stands: the wait is this window's
    // fact, and a report from inside the same turn does not end it.
    pointed()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .retain(|_, held| held.term != Some(term) || held.standing == Standing::Asking);
}

/// A pane's LEAD ended its turn: the window's own half of a turn end, and
/// the whole of it when work the lead left running holds its card at working
/// (t-11233).
///
/// The hook loop holds such a `Stop` back — a background shell or helper is
/// still going, so the card must not ring a completion, and the ledger must
/// not hear that a worker went quiet (the parked all-clear tells it when that
/// work ends). Both are about the WORK. The composer is a different fact: the
/// lead is back at its prompt, a line typed there is read, and its next turn
/// end comes only once somebody gives it a turn. Written down as running, a
/// coordinator whose `until` shell waited on a gate chain had its workers'
/// questions parked for that turn end for two hours (2026-09-27).
///
/// So this writes the window's facts and nothing else: the sound, and the
/// rest. An interrupted end is remembered AS interrupted — the person typed,
/// and the second condition says that pane is theirs, not ours.
pub(crate) fn pane_lead_rested(term: u32, turn_ended_ms: i64, interrupted: bool) {
    heard(term, turn_ended_ms);
    pane_turns()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .insert(term, PaneTurn::Ended { interrupted });
    /* The rest the beat reports to the ledger (t-15313) — both rests,
     * because a lead back at its prompt beside its own `check --wait` loop
     * is exactly the worker nobody was told about on 2026-09-29. A turn the
     * person cut short is kept too, and marked: it is theirs, and it counts
     * only for a worker they have taken over, whose unread mail nothing
     * else will ever tell. */
    pane_rests()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .insert(term, (turn_ended_ms, interrupted));
}

/// A pane's turn ended. Tell the ledger, in case that pane is a worker's.
///
/// The window is where the two vocabularies meet: a hook report names a
/// TERMINAL, the ledger names a `(team, pane)` seat, and nothing but the team
/// table can turn one into the other. The actor does that turning ITSELF,
/// under the same table lock it settles in — the fence this road used to keep
/// by hand ("the seat has to still mean THIS term at the moment it is
/// settled") is structural there, and reports arrive for every pane in the
/// window — most of them nobody's worker — so a seat that resolves to nothing
/// is the ordinary case and not a failure.
///
/// `turn_ended_ms` is the pane's own clock for the rest it came to
/// ([`zerocode_core::hook::state_clock`]): when the turn ended, unmoved
/// while the rest is reported again.
pub(crate) fn pane_turn_ended(term: u32, turn_ended_ms: i64, interrupted: bool, now_ms: i64) {
    // A sound is a sound: the actor road below also retires the readiness
    // window, but it does not run in a degraded window — the beat's sweep
    // still must not report a pane the window plainly heard. Heard at the
    // moment the turn ended, the moment the actor road reads it at too.
    //
    // Nobody to refuse on this road — it is a hook event, not a verb — so it
    // simply does not run in a degraded window. See [`unavailable`]; the
    // window already said why, once, at boot. A silence the store refuses is
    // the same nobody-to-answer shape: the actor keeps the fact out of its
    // rows entirely (poison rewinds), so the next turn's end reports it
    // again rather than a half-written silence surviving.
    /* The idle fact is written down whatever the runtime's state: it is a
     * window fact, not a ledger one, and the pointer pass reads it on the
     * next beat. */
    pane_lead_rested(term, turn_ended_ms, interrupted);
    if unavailable().is_some() {
        return;
    }
    let Some(held) = runtime() else {
        return;
    };
    let actor = &held.actor;
    let failure = failed_turns()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .remove(&term);
    let told = match failure {
        Some(error) => actor.pane_turn_failed(term, turn_ended_ms, error, now_ms),
        None => actor.pane_turn_ended(term, turn_ended_ms, interrupted, now_ms),
    };
    if let Ok((moved, _)) = told {
        rang(moved);
    }
}

/// The error a pane's turn failed on, as its CLI's own channel said it at
/// the turn's end (t-69010), held only while that end is reported:
/// [`pane_turn_ended`] takes it for the same pane and tells the ledger the
/// turn FAILED, and why, instead of that it went quiet.
fn failed_turns() -> &'static Mutex<std::collections::HashMap<u32, String>> {
    static FAILED: OnceLock<Mutex<std::collections::HashMap<u32, String>>> = OnceLock::new();
    FAILED.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Hold `error` for `term`'s turn end for the length of `report` — the call
/// that carries that end to [`pane_turn_ended`]. Whatever it did not take
/// goes with it, so a failure never waits for a later turn's end.
pub(crate) fn with_turn_failure(term: u32, error: Option<String>, report: impl FnOnce()) {
    let held = error.is_some();
    if let Some(error) = error {
        failed_turns()
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .insert(term, error);
    }
    report();
    if held {
        failed_turns()
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .remove(&term);
    }
}

/// One beat of every standing order, and how many workers it summoned.
///
/// This is the whole of "automatic": the decision is `next_dispatch`, which
/// is pure and tested without a pane; the carrying-out is the SAME verb a
/// coordinator would have typed, through the same door, cutting the pane with
/// the same tmux. Nothing new opens a terminal — an automatic worker and a
/// typed one are the same code, which is the only way they can be trusted to
/// end the same way.
///
/// **One per run per beat.** The window-side cost of cutting a pane grows with
/// how many are already open, so N cut inside one beat is quadratic in IPC and
/// visibly janks the layout. The next beat takes the next one, and a coordinator
/// that wanted five workers gets them over five beats.
///
/// **A seat that is gone stops the order without ending it.** The team table
/// answers `None` for a coordinator that closed its pane or a window that
/// restarted, and this simply does nothing that beat. Standing an order down
/// for a missing seat would be inferring a decision from an absence, which is
/// the mistake this whole road is written to avoid.
/// Whether a beat is already being carried out.
///
/// Cutting a pane forks and execs, which takes longer than the gap between two
/// beats. Without this, a slow spawn would have the next beat plan against a
/// ledger the previous one has not written to yet, and the same task would be
/// dispatched twice — the second one arriving as a surprise worker on work
/// already being done.
static BEATING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Ownership of the one standing-order beat this window may run at a time.
///
/// An atomic has no poison state, and `Drop` gives the door back on both a
/// normal return and an unwind through a host effect.
struct BeatTurn;

impl BeatTurn {
    fn enter() -> Option<Self> {
        use std::sync::atomic::Ordering;
        if BEATING.swap(true, Ordering::SeqCst) {
            None
        } else {
            Some(Self)
        }
    }
}

impl Drop for BeatTurn {
    fn drop(&mut self) {
        BEATING.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// A terminal closed, so whatever attempt was sitting in it is over.
///
/// Called BEFORE the team table forgets the pane, because the seat is how the
/// ledger finds the worker — after `forget_term` there is no longer a pane id
/// to look up, and the attempt would stay open with nothing left that could
/// name it.
///
/// This is the single-terminal twin of `window_restarted`. That one settled
/// every live worker when the whole window came back; this one had no caller
/// at all, so a teammate's pane exiting was reflected only in the live table:
/// the ledger's dispatch stayed open, and a standing order counted it against
/// its ceiling for the rest of the session — the run quietly stopped
/// dispatching and nothing on screen said why.
/// A seat's terminal ended while its pane record lives on — the respawn and
/// kill-pane roads, whose PANE bookkeeping stays with the caller.
///
/// The narrow half of `terminal_gone`: the seat settles, and nothing else.
/// No dissolution is read here on purpose — a respawned leader pane keeps
/// its team, and reading `leader_term` against a terminal the caller is
/// deliberately replacing would dissolve a team that is standing right
/// there. The actor resolves the seat by THIS term under its own table
/// lock, so a seat re-pointed in the caller's gap resolves to nothing and
/// nothing settles — the wrong incarnation cannot be settled, only
/// possibly none.
pub(crate) fn seat_left_its_terminal(term: u32, now_ms: i64) {
    if unavailable().is_some() {
        return;
    }
    let Some(held) = runtime() else {
        return;
    };
    let actor = &held.actor;
    match actor.terminal_gone(term, now_ms) {
        Ok((moved, _)) => rang(moved),
        Err(_) => note_ledger_unwritten("a terminal's settlement"),
    }
}

#[cfg(test)]
pub(crate) fn terminal_gone(term: u32, now_ms: i64) {
    terminal_gone_with_archive(term, None, now_ms);
}

pub(crate) fn terminal_gone_with_archive(term: u32, screen: Option<String>, now_ms: i64) {
    // As in [`pane_turn_ended`]: a window with no durable authority settles
    // nothing, because the ledger it would settle INTO is not the person's.
    if unavailable().is_some() {
        return;
    }
    let Some(held) = runtime() else {
        return;
    };
    let actor = &held.actor;
    /* The SEAT settles inside the actor, which resolves "which seat is term
     * N" and writes the settlement under one table-lock generation — the
     * respawn fence this road used to keep by holding both locks by hand is
     * structural there (`respawn-pane` keeps a pane id on purpose and
     * re-points it; a gap between resolve and settle lands the settlement on
     * the wrong incarnation).
     *
     * Whether this shell was somebody's LEADER is read here, from the table,
     * BEFORE the caller's next line drops the team (`forget_term`) — after
     * that there is no table left to ask. A leader's death ends its whole
     * team, and a road that settled only the leader's own seat left every
     * child worker `Active` with its dispatch open, counting against a
     * standing order's ceiling forever.
     *
     * Two doors, two revisions, where one transaction stood: the seat and
     * the dissolution land separately now. A window that dies between them
     * leaves the dissolution unwritten — and the next boot's restart sweep
     * settles every worker regardless, so the gap heals instead of
     * lingering. */
    /* A dead terminal is not idle and owes nobody an Enter — its pointer
     * state goes with it, so the maps cannot grow by one entry per pane the
     * window has ever closed. Removal, not `Running`: the next pane minted as
     * this number is a different terminal that has said nothing yet, and
     * absence is exactly how [`pane_turns`] spells that. */
    pane_turns()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .remove(&term);
    pane_rests()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .remove(&term);
    pointed()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .retain(|_, held| held.term != Some(term));
    walls_lowered_early()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .remove(&term);
    superseded::forget(term);
    let dissolving: Vec<String> = {
        let tables = crate::agent_teams::teams();
        tables
            .iter()
            .filter(|(_, team)| team.leader_term == term)
            .map(|(id, _)| id.clone())
            .collect()
    };
    match actor.terminal_gone_with_archive(term, screen, now_ms) {
        Ok((moved, _)) => rang(moved),
        Err(_) => note_ledger_unwritten("a terminal's settlement"),
    }
    for team in dissolving {
        match actor.team_dissolved(team, now_ms) {
            Ok((moved, _)) => rang(moved),
            Err(_) => note_ledger_unwritten("a team's dissolution"),
        }
    }
}

/// Five accepted one-second beats keep a pane absent across four complete
/// intervals, long enough for a loaded window's short respawn/reseat gap not
/// to become noisy news. A delayed beat does not advance this count by time:
/// the cheap host question must actually answer `false` five times. Waiting
/// about five seconds is still prompt beside the manual recovery this replaces,
/// while a shorter three-beat grace made transient reports plausible enough
/// that people could learn to ignore them. This confirms a contradiction only
/// — it never settles or restarts the worker from absence.
const MISSING_PANE_CONFIRMATIONS: u8 = 5;

impl PaneReconciler {
    fn observe(
        &mut self,
        host: &dyn Host,
        ledger: &Ledger,
        seats: &TeamSeatIndex,
        now_ms: i64,
    ) -> PaneReconciliation {
        let mut answer = PaneReconciliation::default();
        let mut candidates = std::collections::HashSet::new();
        // Pane ids are scoped to a team, but terminal ids are window-wide. If
        // corrupt or retained history names one term twice, ask the host once
        // and apply that one machine fact to both claims.
        let mut terms = std::collections::HashMap::new();

        for run in ledger.runs() {
            for worker in &run.workers {
                if !worker.state.is_live() || !worker.state.may_occupy_pane() {
                    continue;
                }
                candidates.insert(worker.id.clone());
                let mapped_term = seats
                    .get(worker.team.as_str())
                    .and_then(|team| team.get(worker.pane.as_str()))
                    .copied();
                let remembered = self
                    .known
                    .get(&worker.id)
                    .filter(|known| {
                        known.incarnation.team == worker.team
                            && known.incarnation.pane == worker.pane
                    })
                    .cloned();
                let remembered_term = remembered.as_ref().and_then(|known| known.incarnation.term);
                let mut term = mapped_term.or(remembered_term);
                if let Some(term) = mapped_term {
                    self.known.insert(
                        worker.id.clone(),
                        KnownPane {
                            incarnation: PaneIncarnation {
                                team: worker.team.clone(),
                                pane: worker.pane.clone(),
                                term: Some(term),
                            },
                            actor: host.actor_for(term),
                        },
                    );
                } else if let Some(known) = remembered {
                    /* A terminal number can be reused after the team table
                     * that proved its owner is gone. Where the host knew an
                     * actor while that proof stood, require the same actor
                     * now; otherwise this is somebody else's pane. `None`
                     * cannot fence reuse — some agents never publish an
                     * actor — so that cached term is a weak liveness probe
                     * used only for news, never as automatic-adoption proof. */
                    if let (Some(term_id), Some(expected)) = (term, known.actor.as_deref())
                        && host.actor_for(term_id).as_deref() != Some(expected)
                    {
                        term = None;
                        self.known.remove(&worker.id);
                    }
                } else {
                    // A prior incarnation under another seat is not evidence
                    // about this one.
                    self.known.remove(&worker.id);
                }

                /* A routing row can disappear while its terminal stays alive
                 * (leader teardown proves that for orphans). Without a
                 * current or remembered term there is no machine question we
                 * can ask, so every live state is UNKNOWN, not absent.
                 * Folding unknown into missing would make a bookkeeping gap
                 * look like process evidence and eventually teach adoption
                 * to spawn a second pane beside a live first one. */
                if term.is_none() {
                    self.missing.remove(&worker.id);
                    continue;
                }
                let incarnation = PaneIncarnation {
                    team: worker.team.clone(),
                    pane: worker.pane.clone(),
                    term,
                };
                let pane_exists = term.is_some_and(|term| {
                    *terms.entry(term).or_insert_with(|| host.pane_exists(term))
                });
                if pane_exists {
                    self.missing.remove(&worker.id);
                    answer.seen.push(worker.id.clone());
                    continue;
                }

                // A reseat begins a new observation. Absence at an old term
                // is no evidence at all about the new pane incarnation.
                let new_streak = self
                    .missing
                    .get(&worker.id)
                    .is_none_or(|streak| streak.incarnation != incarnation);
                if new_streak {
                    self.missing.insert(
                        worker.id.clone(),
                        MissingPaneStreak {
                            incarnation,
                            since_ms: now_ms,
                            confirmations: 1,
                        },
                    );
                } else if let Some(streak) = self.missing.get_mut(&worker.id) {
                    streak.confirmations = streak.confirmations.saturating_add(1);
                }
                let streak = self
                    .missing
                    .get(&worker.id)
                    .expect("the missing pane was just observed");
                if streak.confirmations >= MISSING_PANE_CONFIRMATIONS {
                    answer.missing.push((worker.id.clone(), streak.since_ms));
                }
            }
        }

        // Ended and sleeping workers make no pane claim. Forget their partial
        // streak so becoming live again must earn fresh confirmations.
        self.missing.retain(|worker, _| candidates.contains(worker));
        self.known.retain(|worker, _| candidates.contains(worker));
        answer
    }
}

fn reconcile_pane_liveness(host: &dyn Host, now_ms: i64) {
    // The test ledger is process-global and retains live rows from many
    // independent scenarios whose tiny hosts model only their own pane. One
    // end-to-end test opts this pass in on its thread; production has one
    // window/host and always runs it.
    #[cfg(test)]
    if !tests::pane_reconciliation_enabled() {
        return;
    }
    let Some(held) = runtime() else {
        return;
    };
    // The actor can need the team table while serving an earlier request, so
    // preserve the established lock order: actor image first, owned seat
    // index second, then release the pane table before probing the host.
    let Ok(image) = held.actor.view() else {
        return;
    };
    let ledger = cached_ledger(&held, &image);
    let teams = crate::agent_teams::teams();
    let seats = index_team_seats(&teams);
    drop(teams);
    let observed = held
        .pane_reconciler
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .observe(host, &ledger, &seats, now_ms);
    // The reads go back before the writes: an image still held here would
    // have the actor copy the whole ledger to clear a stamp (t-81273).
    drop(ledger);
    drop(image);
    let mut moved = false;
    for workers in observed.seen.chunks(zerocode_core::orchestration::MAX_LIST) {
        if let Ok((cleared, _)) = held.actor.panes_seen(workers.to_vec(), now_ms) {
            moved |= cleared;
        }
    }
    for missing in observed
        .missing
        .chunks(zerocode_core::orchestration::MAX_LIST)
    {
        if let Ok((reported, _)) = held.actor.panes_missing(missing.to_vec(), now_ms) {
            moved |= reported;
        }
    }
    rang(moved);
}

/// One quiet worker, as the stall probe found it, with what the wall
/// witness needs to ask its second question.
struct Stalled {
    run: String,
    worker: String,
    since_ms: i64,
    term: u32,
    agent: String,
    model: Option<String>,
    /// The managed login this pane was launched as, when the window
    /// recorded one (t-7538): its wall is judged against THAT login's
    /// reading, not against whichever account is selected by now.
    pane: Option<crate::agent_teams::PaneLogin>,
    /// Whether this attempt's wall is already written down and still stands
    /// — a walled worker is not asked again, and is not ALSO a quiet one,
    /// until its wall stops standing (t-6427).
    walled_already: bool,
    /// Its newest wall and what the beat owes it now (t-6427): the wait
    /// rung's gauge question while it stands, its word about the lift after.
    wall: Option<(
        zerocode_core::orchestration::WallAt,
        zerocode_core::orchestration::WallPhase,
    )>,
    /// Whether the run declared `--on-transient-error resume` — asked before
    /// a transcript is read, so an undeclared run costs nothing more.
    resume_declared: bool,
    /// The attempt's newest letter, when it is a turn that failed on a fault
    /// the next request may well not meet (t-69010): zo writes no provider
    /// error into a transcript the window could read, and its channel's
    /// failure reaches the ledger instead — so the marker is read there.
    failed_turn: Option<zerocode_core::orchestration::TransientErrorMarker>,
    /// The record keys of this attempt's declines told already (t-6747):
    /// the same decline's silence is ordinary quiet news after that,
    /// reminded as any other — and a decline on another record of the same
    /// attempt is news again (t-7153, R4).
    declines_told: Vec<String>,
    /// The attempt it carries, and that attempt's task.
    dispatch: String,
    task: String,
    /// The checkout its pane sits in, as the window reported it.
    checkout: Option<String>,
    /// Whether it waits on an answer it asked for — a silence the ledger keeps
    /// out of `went_quiet`, and so one nobody asks Jev about either.
    awaiting_reply: bool,
    /// Whether it waits on work of its own (t-158340): its pane last told
    /// background work still running, or an open build line job will tell
    /// it its end. Counted from what is open now — once the last of it ends
    /// the silence is a silence again. Told as waiting, not as stalled, and
    /// asked of nobody.
    waiting: bool,
    /// Whether some of that work is a build line job: the line tells the
    /// worker its end, by the job's cap at the latest, so its wait is no news.
    on_the_line: bool,
}

/// The addresses the build line's open jobs will tell their ends to
/// (t-158340): a worker one of them names waits on it. Read again only when
/// the line moved, as [`line_ends`] reads it.
pub(crate) fn line_waiters(
    line: Option<zerocode_core::line::Line>,
) -> std::collections::HashSet<String> {
    type Seen = Option<((PathBuf, u64), std::collections::HashSet<String>)>;
    static SEEN: OnceLock<Mutex<Seen>> = OnceLock::new();
    let Some(line) = line else {
        return std::collections::HashSet::new();
    };
    let stamp = (line.root().to_path_buf(), line.stamp());
    let mut seen = SEEN
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|held| held.into_inner());
    if let Some((at, waiters)) = seen.as_ref()
        && *at == stamp
    {
        return waiters.clone();
    }
    let waiters: std::collections::HashSet<String> = line
        .jobs()
        .into_iter()
        .filter(|job| !job.state.ended())
        .filter_map(|job| job.notify)
        .collect();
    *seen = Some((stamp, waiters.clone()));
    waiters
}

/// Ask the window which active worker panes have truly stalled, then let the
/// ledger decide whether their durable quiet episodes are due to notify —
/// and, for a stalled pane, ask the ONE more question §2.2 adds: is this
/// the quota wall? Two witnesses (the agent's words, the provider's number)
/// make it `quota_walled` news instead of a `went_quiet` one; anything less
/// is the silence it always was.
/// Hand the ledger every worker this window seats whose LEAD is at rest,
/// and whether it sleeps in its own `check --wait` (t-15313).
///
/// The stall sweep cannot see these: it trusts a hook that says `working`,
/// and a lead that ended its turn beside work it left running says exactly
/// that for as long as the work runs (t-11233). On 2026-09-29 that work was
/// the worker's own wait for its coordinator's go-ahead — already in its
/// inbox — and nobody was told for seven minutes. The rest is the window's
/// fact ([`pane_rests`]) and the wait is the window's too
/// ([`address_waiters`]); the mail, the episode and whether any of it is
/// news are the ledger's, so this hands both facts over and decides
/// nothing. Asked every beat and answered once per episode; a notice and
/// nothing else — idle is not done.
fn notify_idle_workers(now_ms: i64) {
    let Some(held) = runtime() else {
        return;
    };
    let Ok(image) = held.actor.view() else {
        return;
    };
    let ledger = cached_ledger(&held, &image);
    let teams = crate::agent_teams::teams();
    let seats = index_team_seats(&teams);
    drop(teams);
    let rests: PaneRests = pane_rests()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .clone();
    let waiting: std::collections::HashSet<(String, String)> = address_waiters()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .keys()
        .cloned()
        .collect();
    let idle: Vec<zerocode_core::orchestration::IdleWorker> = ledger
        .runs()
        .iter()
        .flat_map(|run| {
            run.workers.iter().filter_map(|worker| {
                if !worker.state.is_live() || !worker.state.may_occupy_pane() {
                    return None;
                }
                let dispatch = run.dispatch(worker.dispatch.as_deref()?)?;
                if !dispatch.is_open()
                    || run
                        .worker_in_pane(&worker.team, &worker.pane)
                        .is_none_or(|current| current.id != worker.id)
                {
                    return None;
                }
                let term = seats
                    .get(worker.team.as_str())?
                    .get(worker.pane.as_str())
                    .copied()?;
                // A person's interrupt is their hand on the pane: a rest
                // only for a worker they have taken over (its unread mail
                // is told, and nothing is typed there), never news about a
                // worker at work on its own.
                let (rested_ms, interrupted) = *rests.get(&term)?;
                if interrupted && !worker.taken_over {
                    return None;
                }
                let address = zerocode_core::orchestration::worker_address(&worker.id);
                Some(zerocode_core::orchestration::IdleWorker {
                    worker: worker.id.clone(),
                    rested_ms,
                    waiting_on_mail: waiting.contains(&(run.id.clone(), address)),
                })
            })
        })
        .collect();
    drop(ledger);
    drop(image);
    for workers in idle.chunks(zerocode_core::orchestration::MAX_LIST) {
        if let Ok((told, _)) = held.actor.idle_sweep(workers.to_vec(), now_ms) {
            rang(told);
        }
    }
}

fn notify_stalled_workers(host: &dyn Host, now_ms: i64) {
    let Some(held) = runtime() else {
        return;
    };
    // Preserve the established lock order: actor image first, then a short
    // seat snapshot, and no host probe while the team table is held.
    let Ok(image) = held.actor.view() else {
        return;
    };
    let ledger = cached_ledger(&held, &image);
    let teams = crate::agent_teams::teams();
    let seats = index_team_seats(&teams);
    drop(teams);
    let line_waiters = line_waiters(host.build_line());
    let stalled: Vec<Stalled> = ledger
        .runs()
        .iter()
        .flat_map(|run| {
            run.workers.iter().filter_map(|worker| {
                if !worker.state.is_live() || !worker.state.may_occupy_pane() || worker.taken_over {
                    return None;
                }
                let dispatch = run.dispatch(worker.dispatch.as_deref()?)?;
                if !dispatch.is_open()
                    || run
                        .worker_in_pane(&worker.team, &worker.pane)
                        .is_none_or(|current| current.id != worker.id)
                {
                    return None;
                }
                let term = seats
                    .get(worker.team.as_str())?
                    .get(worker.pane.as_str())
                    .copied()?;
                let since_ms = host.quiet_since(term, worker.started_ms, now_ms)?;
                let on_the_line = line_waiters.contains(&format!(
                    "{}{}",
                    zerocode_core::orchestration::WORKER_ADDRESS_PREFIX,
                    worker.id
                ));
                let failure = TurnFailed::standing(run, &dispatch.id);
                // The coordinator already knows why this turn stopped. A
                // generic stall notice would replace that failure and let
                // the classifier retry it. New activity clears the marker.
                if worker.agent == "zo"
                    && failure.as_ref().is_some_and(|failed| {
                        zerocode_core::orchestration::parse_unanswered_turn_failure(&failed.error)
                            .is_some()
                    })
                {
                    return None;
                }
                let wall =
                    zerocode_core::orchestration::wall_phase(run, worker, &dispatch.id, now_ms);
                let walled_already = wall.as_ref().is_some_and(|(_, phase)| {
                    matches!(
                        phase,
                        zerocode_core::orchestration::WallPhase::Stands { .. }
                            | zerocode_core::orchestration::WallPhase::Lifting
                    )
                });
                Some(Stalled {
                    run: run.id.clone(),
                    worker: worker.id.clone(),
                    since_ms,
                    term,
                    agent: worker.agent.clone(),
                    model: worker.model.clone(),
                    pane: host.pane_login(term),
                    walled_already,
                    wall,
                    resume_declared: run
                        .handover
                        .as_ref()
                        .is_some_and(|policy| policy.on_transient_error.is_some()),
                    failed_turn: failure.and_then(|failed| failed.transient_marker(&worker.agent)),
                    declines_told: zerocode_core::orchestration::declines_told(run, &dispatch.id),
                    dispatch: dispatch.id.clone(),
                    task: dispatch.task.clone(),
                    checkout: worker.checkout.clone(),
                    awaiting_reply: run.awaiting_reply(&worker.id),
                    waiting: on_the_line || host.background_running(term),
                    on_the_line,
                })
            })
        })
        .collect();
    // What followed the silences put to Jev on earlier beats, read off this
    // same image before anything below moves it (t-4538).
    stall_cause::label(host, &held.stalls, &ledger, now_ms);
    drop(ledger);
    drop(image);
    let still_quiet: std::collections::HashSet<String> =
        stalled.iter().map(|one| one.dispatch.clone()).collect();
    /* The wall witness, asked of the quiet panes only and outside every
     * lock: the agent's words from the host, the provider's number from the
     * same cache the summons was judged by. Both or nothing — the pure
     * function decides, and a pane with less stays on the quiet road. A
     * wall already written down is asked nothing and reminded of nothing. */
    /* The seat's own readings of silences asked about on earlier beats, for
     * the coordinator's inbox — gathered before the loop below moves each
     * silence, sent after the quiet news so a reading never outruns the
     * silence it reads. */
    let judged = stall_cause::acting_judgments(
        host,
        &held.stalls,
        stalled
            .iter()
            .filter(|one| !one.walled_already && !one.waiting)
            .map(|one| (one.worker.clone(), one.dispatch.clone(), one.since_ms)),
    );
    let mut waiting: Vec<zerocode_core::orchestration::StallJudged> = Vec::new();
    let mut quiet: Vec<(String, i64)> = Vec::new();
    let mut walled: Vec<zerocode_core::orchestration::QuotaWallWitness> = Vec::new();
    let mut declined: Vec<zerocode_core::orchestration::ClassifierDeclineWitness> = Vec::new();
    let mut stopped: Vec<(Stalled, zerocode_core::orchestration::TransientErrorMarker)> =
        Vec::new();
    let mut unmarked: Vec<stall_cause::Silence> = Vec::new();
    let mut lifted: Vec<zerocode_core::orchestration::QuotaLift> = Vec::new();
    let mut asks: Vec<&'static str> = Vec::new();
    for one in stalled {
        use zerocode_core::orchestration::{LiftReading, WallPhase};
        let ask = |asks: &mut Vec<&'static str>| {
            if let Some(gauge) =
                zerocode_core::orchestration::quota_gauge_for(&one.agent, one.model.as_deref())
                && !asks.contains(&gauge)
            {
                asks.push(gauge);
            }
        };
        /* The wall's own road first (t-6427): while it stands the silence is
         * the wall's, and under a declared wait the gauge is asked for a
         * reading from the reset on; once it stops standing the wait rung
         * judges the lift — words still at the wall and a number read after
         * the reset under it are told, a number not read yet is waited for,
         * and anything else is the ordinary road below. */
        let mut read_already = None;
        match &one.wall {
            Some((_, WallPhase::Stands { reread })) => {
                if *reread {
                    ask(&mut asks);
                }
                continue;
            }
            Some((wall, WallPhase::Lifting)) => {
                let marker = host.quota_wall_marker(one.term, &one.agent);
                let headroom = usage_headroom_of_account(
                    &held.usage,
                    &one.agent,
                    one.model.as_deref(),
                    one.pane.as_ref(),
                );
                match zerocode_core::orchestration::read_lift(
                    &one.worker,
                    wall,
                    one.since_ms,
                    marker.clone(),
                    headroom.as_ref(),
                    now_ms,
                ) {
                    LiftReading::Lifted(lift) => {
                        lifted.push(lift);
                        continue;
                    }
                    LiftReading::Unread => {
                        ask(&mut asks);
                        continue;
                    }
                    LiftReading::StillWalled | LiftReading::MovedOn => read_already = Some(marker),
                }
            }
            Some((_, WallPhase::Past)) | None => {}
        }
        let marker = read_already.unwrap_or_else(|| host.quota_wall_marker(one.term, &one.agent));
        // The wall's own words name the silence even when the provider's
        // number does not make it news.
        let wall_words = marker.is_some();
        let witness = marker.and_then(|marker| {
            let headroom = usage_headroom_of_account(
                &held.usage,
                &one.agent,
                one.model.as_deref(),
                one.pane.as_ref(),
            );
            zerocode_core::orchestration::quota_wall_witness(
                &one.worker,
                Some(marker),
                headroom.as_ref(),
                now_ms,
            )
        });
        if let Some(witness) = witness {
            walled.push(witness);
            continue;
        }
        /* No wall: a decline, next (t-6747). The CLI's sentence on the
         * screen AND its record as the conversation's last word — or its
         * pause dialog, stood past every dialog a person answered here. Both
         * or nothing, the pure function decides; a pane at a decline is not
         * quiet news until its notice is told, and ordinary quiet news after
         * that — told by the RECORD (t-7153, R4): the pane is read again
         * every beat, and a decline on a record not told yet is news, where
         * the one told already is the silence it was. */
        if !wall_words {
            let witness = host
                .classifier_decline_reading(one.term, &one.agent)
                .and_then(|reading| {
                    zerocode_core::orchestration::classifier_decline_witness(
                        &one.worker,
                        &one.dispatch,
                        reading.screen,
                        reading.record,
                        one.since_ms,
                        now_ms,
                    )
                })
                .filter(|witness| !one.declines_told.contains(&witness.record.key));
            if let Some(witness) = witness {
                declined.push(witness);
                continue;
            }
        }
        /* No wall: under a declared `--on-transient-error resume`, ask the
         * table's second cause of the same transcript tail (t-4537). The wall
         * was asked first and wins; a pane with neither stays quiet, and a
         * run that declared nothing reads no transcript for it. */
        let asked = one.resume_declared
            && crate::quota_wall::has_rule(
                &one.agent,
                crate::quota_wall::StallCause::TransientApiError,
            );
        let transient = asked
            .then(|| host.provider_session(one.term)?.transcript_path)
            .flatten()
            .and_then(|path| crate::quota_wall::transient_error_for(&one.agent, Path::new(&path)))
            /* The stall seat's own answer, when the seat acts (§4): a silence
             * the provider's words did not name, that the seat read as a
             * transient error, is typed a continuation exactly as a marker
             * would be — the same plan, the same receipts — with the seat as
             * the standing order (`JEV_MARKER_SOURCE`). Keyed by the silence,
             * so one answer is typed once however many beats see it. */
            .or_else(|| {
                (stall_cause::acting_cause(host, &held.stalls, &one.dispatch)
                    == Some(zerocode_core::stall_cause::Cause::TransientApiError))
                .then(|| zerocode_core::orchestration::TransientErrorMarker {
                    source: zerocode_core::orchestration::JEV_MARKER_SOURCE.to_string(),
                    line: zerocode_core::stall_cause::Cause::TransientApiError
                        .word()
                        .into(),
                    key: format!(
                        "{}:{}@{}",
                        zerocode_core::orchestration::JEV_MARKER_SOURCE,
                        one.dispatch,
                        one.since_ms
                    ),
                })
            });
        // zo's failed turn, as the ledger holds it (t-69010): the table's
        // transcript rows read no zo file.
        let transient = transient.or_else(|| {
            one.resume_declared
                .then(|| one.failed_turn.clone())
                .flatten()
        });
        match transient {
            Some(marker) => stopped.push((one, marker)),
            None if one.on_the_line => {}
            // What it waits on is the window's fact, not a guess (t-158340).
            None if one.waiting => waiting.push(zerocode_core::orchestration::StallJudged {
                worker: one.worker,
                stalled_since_ms: one.since_ms,
                cause: zerocode_core::stall_cause::Cause::LongRunningTool
                    .word()
                    .to_string(),
                confidence: 1.0,
            }),
            None => {
                if !wall_words && !one.awaiting_reply {
                    unmarked.push(stall_cause::Silence {
                        run: one.run,
                        worker: one.worker.clone(),
                        dispatch: one.dispatch,
                        task: one.task,
                        agent: one.agent,
                        term: one.term,
                        since_ms: one.since_ms,
                        checkout: one.checkout,
                    });
                }
                quiet.push((one.worker, one.since_ms));
            }
        }
    }
    let mut moved = false;
    for workers in walled.chunks(zerocode_core::orchestration::MAX_LIST) {
        if let Ok((told, _)) = held.actor.quota_walls(workers.to_vec(), now_ms) {
            moved |= told;
        }
    }
    for lifts in lifted.chunks(zerocode_core::orchestration::MAX_LIST) {
        if let Ok((told, _)) = held.actor.quota_lifts(lifts.to_vec(), now_ms) {
            moved |= told;
        }
    }
    for workers in declined.chunks(zerocode_core::orchestration::MAX_LIST) {
        if let Ok((told, _)) = held.actor.classifier_declines(workers.to_vec(), now_ms) {
            moved |= told;
        }
    }
    // Never forced, never waited on: the answer is the cache a later beat
    // reads (t-6427).
    for gauge in asks {
        host.ask_usage(gauge);
    }
    moved |= resume_stalled_workers(host, stopped, &mut quiet, now_ms);
    for workers in quiet.chunks(zerocode_core::orchestration::MAX_LIST) {
        if let Ok((notified, _)) = held.actor.quiet_sweep(workers.to_vec(), now_ms) {
            moved |= notified;
        }
    }
    waiting.extend(judged);
    for readings in waiting.chunks(zerocode_core::orchestration::MAX_LIST) {
        if let Ok((told, _)) = held.actor.stall_causes(readings.to_vec(), now_ms) {
            moved |= told;
        }
    }
    rang(moved);
    /* The silences the table could not name, put to Jev under the person's
     * stall switch — after the news is written, so a question changes
     * nothing the coordinator hears, and off the beat (t-4538). */
    stall_cause::ask_about(host, &held.stalls, unmarked, &still_quiet, now_ms);
}

/* ---- a classifier decline's switch of model (t-6747) ------------------ */

/// A live worker this window seats in its pane now, with the open attempt it
/// carries — one reading of a ledger image ([`with_ledger_seats`]) for the
/// beats that ask each such pane a question of their own (t-6747).
struct SeatedAttempt {
    worker: String,
    agent: String,
    started_ms: i64,
    term: u32,
    dispatch: String,
    /// When the attempt began — the interval a switch of model is read
    /// against, never the worker's summons (t-7153, R3).
    dispatch_started_ms: i64,
    /// Where the LEDGER holds this worker's conversation is written, when
    /// it has heard (t-7153, R3).
    transcript: Option<String>,
    taken_over: bool,
    /// The record keys of this attempt's classifier declines told already.
    declines_told: Vec<String>,
}

fn seated_open_attempts(ledger: &Ledger, seats: &TeamSeatIndex) -> Vec<SeatedAttempt> {
    ledger
        .runs()
        .iter()
        .flat_map(|run| {
            run.workers.iter().filter_map(|worker| {
                if !worker.state.is_live() {
                    return None;
                }
                let dispatch = run.dispatch(worker.dispatch.as_deref()?)?;
                if !dispatch.is_open()
                    || run
                        .worker_in_pane(&worker.team, &worker.pane)
                        .is_none_or(|current| current.id != worker.id)
                {
                    return None;
                }
                let term = seats
                    .get(worker.team.as_str())?
                    .get(worker.pane.as_str())
                    .copied()?;
                Some(SeatedAttempt {
                    worker: worker.id.clone(),
                    agent: worker.agent.clone(),
                    started_ms: worker.started_ms,
                    term,
                    dispatch: dispatch.id.clone(),
                    dispatch_started_ms: dispatch.started_ms,
                    transcript: worker
                        .session
                        .as_ref()
                        .and_then(|session| session.transcript_path.clone()),
                    taken_over: worker.taken_over,
                    declines_told: zerocode_core::orchestration::declines_told(run, &dispatch.id),
                })
            })
        })
        .collect()
}

/// Tell a classifier decline its pause dialog is hiding behind a stale
/// `working` hook (t-6747). Claude Code's pause dialog ends no turn, so the
/// stall sweep — which reads quiet panes only — never sees the pane; but its
/// pty goes still, where a turn that is working redraws its spinner
/// (measured on 2.1.281 against a local stand-in for the API: a pane waiting
/// on a slow answer wrote 135 times in 20 s; the dialog's pane wrote once in
/// the 75 s after it, and nothing after its 17th second). The dialog on
/// screen and a pty silent past every dialog a person answered here are the
/// two witnesses ([`zerocode_core::orchestration::classifier_decline_witness`]);
/// a pane the sweep can read is the sweep's. A notice is one RECORD's
/// (t-7153, R4): a told dialog — one notice per attempt, its key the
/// attempt's — is not told again, and a record the reading finds, told
/// already, is not told again either; but the pane is read again every
/// beat it stands behind the stale hook, because the record the CLI writes
/// once a key answers the dialog — or another request declined — is news
/// of its own, told and planned on its own key. Before this a told dialog
/// closed the reading, and a record behind a hook that stayed `working`
/// was never seen by either sweep.
fn note_paused_declines(host: &dyn Host, now_ms: i64) {
    let (Some(seated), Some(held)) = (with_ledger_seats(seated_open_attempts), runtime()) else {
        return;
    };
    let mut declined = Vec::new();
    for one in seated {
        if one.taken_over
            || !crate::quota_wall::witnesses_declines(&one.agent)
            || host.quiet_since(one.term, one.started_ms, now_ms).is_some()
        {
            continue;
        }
        let Some(since_ms) = host.decline_quiet_since(
            one.term,
            one.started_ms,
            now_ms,
            zerocode_core::orchestration::DECLINE_DIALOG_UNANSWERED_MS,
        ) else {
            continue;
        };
        let witness = host
            .classifier_decline_reading(one.term, &one.agent)
            .and_then(|reading| {
                zerocode_core::orchestration::classifier_decline_witness(
                    &one.worker,
                    &one.dispatch,
                    reading.screen,
                    reading.record,
                    since_ms,
                    now_ms,
                )
            })
            .filter(|witness| !one.declines_told.contains(&witness.record.key));
        declined.extend(witness);
    }
    let mut moved = false;
    for chunk in declined.chunks(zerocode_core::orchestration::MAX_LIST) {
        if let Ok((told, _)) = held.actor.classifier_declines(chunk.to_vec(), now_ms) {
            moved |= told;
        }
    }
    rang(moved);
}

/// Where a live worker's switch scan stands (t-7153): the transcript path
/// its pane reported, the attempt it read under, the cursor into THAT file
/// — the bytes the LEDGER holds the switches of, moved only after the rows
/// are durable, never on the read — and what it read that the ledger has
/// not yet held.
#[derive(Clone)]
struct HeldScan {
    path: String,
    /// The attempt the scan is bound to: the cursor and what waits on it
    /// are this attempt's, and die with it (t-7153, R3).
    dispatch: String,
    cursor: crate::quota_wall::ScanCursor,
    /// A beat's switches the ledger refused to hold — recovering, its store
    /// full — with where the cursor stands once it does: kept here, bound to
    /// this file and attempt, asked again first on the next beat, and
    /// nothing more is read while they wait (t-7153, R3). Before this a
    /// refused beat's switches were let go and read again from the file —
    /// which a rotation could have replaced by then, and the switch was in
    /// the ledger never.
    pending: Option<PendingSwitches>,
}

/// Switches read and not yet held, each bound to the attempt and the file
/// it was read under, and the cursor into THAT file that follows them.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingSwitches {
    switches: Vec<zerocode_core::orchestration::ModelDeviation>,
    /// The file they were read from.
    source: String,
    next: crate::quota_wall::ScanCursor,
}

/// Each live worker's switch scan, by worker (t-7153, R3): a scan is an
/// ATTEMPT's own and dies with it — a worker seated later at the same path,
/// a session another summons resumed, the same worker handed a second task,
/// begins its own count, and reads as its own only what was written inside
/// its attempt ([`record_scanned_switches`]), and what the ended attempt's
/// scan still held waiting is let go with it, never written for the next.
/// A path that changed under the same attempt — its CLI began another
/// session — begins a fresh cursor, and what waits, bound to the file it
/// was read from, is still asked first; the ledger's fence says whether
/// that file is still the worker's. In memory on purpose — the ledger keys
/// each row by its record, so a restart that reads a file again from the
/// start writes nothing twice.
fn deviation_scans() -> &'static Mutex<std::collections::HashMap<String, HeldScan>> {
    static READ: OnceLock<Mutex<std::collections::HashMap<String, HeldScan>>> = OnceLock::new();
    READ.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// What a beat's reading of a worker's transcript is bound to (t-7153, R3):
/// the worker, the attempt that was open when it read, the file it read
/// and when that attempt began. Every switch carries the first three to
/// the ledger's fence ([`zerocode_core::orchestration::ModelDeviation::is_bound_to`]),
/// which re-reads them against its own rows as it writes.
struct SwitchBinding<'a> {
    worker: &'a str,
    dispatch: &'a str,
    source: &'a str,
    attempt_started_ms: i64,
}

/// Write down every switch of model a live worker's CLI made to answer a
/// classifier decline on the category's route (t-6747). A summons' model is
/// a binding choice; leaving it, however well, is the coordinator's to read —
/// the two models, the category, how long the CLI keeps the switch, why.
///
/// Read off each worker's own transcript from where the ledger's holdings
/// end ([`crate::quota_wall::scan_fallbacks`]), one window a beat, outside
/// every lock — the scan table is taken to read a cursor and again to keep
/// one, never across the file or the actor — for every live worker whose CLI
/// records such switches; each beat is [`scan_switches_a_beat`]'s, and the
/// scans of workers no longer seated, or seated on another attempt, are let
/// go. The file read is the one the LEDGER holds the worker's conversation
/// is written in, and the pane's own report only while the ledger has heard
/// none (t-7153, R3): the ledger's fence writes a switch only for the file
/// it names, so a reading of a file the pane reported first — a session
/// the ledger has not yet heard of — would be refused there and its cursor
/// moved past it; read once the ledger names it, it is read from its start
/// and lands.
fn note_model_deviations(host: &dyn Host, now_ms: i64) {
    let (Some(seated), Some(held)) = (with_ledger_seats(seated_open_attempts), runtime()) else {
        return;
    };
    let mut moved = false;
    let mut live = std::collections::HashSet::new();
    for SeatedAttempt {
        worker,
        term,
        dispatch,
        dispatch_started_ms,
        transcript,
        ..
    } in seated
        .into_iter()
        .filter(|one| crate::quota_wall::reads_fallbacks(&one.agent))
    {
        live.insert(worker.clone());
        let Some(path) = transcript.or_else(|| {
            host.provider_session(term)
                .and_then(|session| session.transcript_path)
        }) else {
            continue;
        };
        let (cursor, pending) = deviation_scans()
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .get(&worker)
            .filter(|standing| standing.dispatch == dispatch)
            .map_or_else(
                || (crate::quota_wall::ScanCursor::default(), None),
                |standing| {
                    let cursor = if standing.path == path {
                        standing.cursor.clone()
                    } else {
                        crate::quota_wall::ScanCursor::default()
                    };
                    (cursor, standing.pending.clone())
                },
            );
        let binding = SwitchBinding {
            worker: &worker,
            dispatch: &dispatch,
            source: &path,
            attempt_started_ms: dispatch_started_ms,
        };
        let (cursor, pending, moved_here) = scan_switches_a_beat(
            &binding,
            Path::new(&path),
            cursor,
            pending,
            &mut |switches| {
                held.actor
                    .model_deviations(switches, now_ms)
                    .map(|(told, _)| told)
            },
        );
        moved |= moved_here;
        deviation_scans()
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .insert(
                worker,
                HeldScan {
                    path,
                    dispatch,
                    cursor,
                    pending,
                },
            );
    }
    deviation_scans()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .retain(|worker, _| live.contains(worker));
    rang(moved);
}

/// One beat of one worker's switch scan (t-7153): what an earlier beat read
/// and the ledger refused is asked of `record` again FIRST, and the beat
/// reads nothing more until it is held — so what waits is ever one beat's
/// reading, never a file's; once held, the cursor stands where that reading
/// ended, in the file it read, and the beat reads on from there — the file
/// at `path` now, when it is another, from its start
/// ([`crate::quota_wall::scan_fallbacks`]), its own cursor untouched by a
/// reading of another path. Answers the cursor to keep — with the round of
/// its checks the reading walked on — what still waits, and whether a row
/// moved.
fn scan_switches_a_beat(
    binding: &SwitchBinding<'_>,
    path: &Path,
    cursor: crate::quota_wall::ScanCursor,
    pending: Option<PendingSwitches>,
    record: &mut dyn FnMut(
        Vec<zerocode_core::orchestration::ModelDeviation>,
    ) -> Result<bool, RuntimeError>,
) -> (crate::quota_wall::ScanCursor, Option<PendingSwitches>, bool) {
    let mut moved = false;
    let cursor = match pending {
        Some(waiting) => {
            let (unheld, told) = hold_switches(waiting.switches, record);
            moved |= told;
            if !unheld.is_empty() {
                return (
                    cursor,
                    Some(PendingSwitches {
                        switches: unheld,
                        ..waiting
                    }),
                    moved,
                );
            }
            if waiting.source == binding.source {
                waiting.next
            } else {
                cursor
            }
        }
        None => cursor,
    };
    let scan = crate::quota_wall::scan_fallbacks(path, &cursor);
    let (keep, pending, moved_here) = record_scanned_switches(binding, scan, cursor, record);
    (keep, pending, moved || moved_here)
}

/// Ask `record` to hold `switches`, a list's worth at a time: answers the
/// switches it has not held — every one from the first chunk it refused —
/// and whether a row moved.
fn hold_switches(
    switches: Vec<zerocode_core::orchestration::ModelDeviation>,
    record: &mut dyn FnMut(
        Vec<zerocode_core::orchestration::ModelDeviation>,
    ) -> Result<bool, RuntimeError>,
) -> (Vec<zerocode_core::orchestration::ModelDeviation>, bool) {
    let mut moved = false;
    let mut chunks = switches.chunks(zerocode_core::orchestration::MAX_LIST);
    while let Some(chunk) = chunks.next() {
        match record(chunk.to_vec()) {
            Ok(told) => moved |= told,
            Err(_) => {
                return (
                    chunk.iter().chain(chunks.flatten()).cloned().collect(),
                    moved,
                );
            }
        }
    }
    (Vec::new(), moved)
}

/// Where a switch scan's cursor may stand after `record` was asked to hold
/// its switches (t-7153, P2): at `scan.next` when every chunk was answered —
/// or when there was nothing to hold — and back at `held_at`, where it was,
/// when any chunk was refused (the actor recovering, its store full): the
/// chunks not yet held are answered as PENDING, with `scan.next` for the
/// cursor to take once they are, and [`scan_switches_a_beat`] asks them
/// again first on the next beat; the ledger writes each switch once
/// (`workers_model_deviated` keys a row by its record's uuid). Before this
/// the cursor moved on the read, and a refused row was gone until a
/// restart.
///
/// A switch is the ATTEMPT's that was open when the CLI wrote it (t-7153,
/// R3): one dated before the attempt began — an earlier worker's, in a
/// session this one resumed; the same worker's, on the task it carried
/// before — is not this attempt's, and a record with no time of its own
/// cannot say whose it is; neither is asked of the ledger, and the cursor
/// moves past both, since neither will ever be this attempt's — nor is a
/// row the ledger could never hold ([`zerocode_core::orchestration::ModelDeviation::fits`]).
/// What is asked carries the binding it was read under, for the ledger's
/// own fence. Answers the cursor to keep, what waits, and whether a row
/// moved.
fn record_scanned_switches(
    binding: &SwitchBinding<'_>,
    scan: crate::quota_wall::DeviationScan,
    held_at: crate::quota_wall::ScanCursor,
    record: &mut dyn FnMut(
        Vec<zerocode_core::orchestration::ModelDeviation>,
    ) -> Result<bool, RuntimeError>,
) -> (crate::quota_wall::ScanCursor, Option<PendingSwitches>, bool) {
    let crate::quota_wall::DeviationScan { switches, next } = scan;
    let named: Vec<zerocode_core::orchestration::ModelDeviation> = switches
        .into_iter()
        .filter(|switch| {
            zerocode_core::orchestration::switch_is_the_attempts(
                switch.at_ms,
                binding.attempt_started_ms,
            )
        })
        .map(|mut switch| {
            switch.worker = binding.worker.to_string();
            switch.dispatch = binding.dispatch.to_string();
            switch.source = binding.source.to_string();
            switch
        })
        .filter(zerocode_core::orchestration::ModelDeviation::fits)
        .collect();
    if named.is_empty() {
        return (next, None, false);
    }
    let (unheld, moved) = hold_switches(named, record);
    if unheld.is_empty() {
        return (next, None, moved);
    }
    (
        held_at,
        Some(PendingSwitches {
            switches: unheld,
            source: binding.source.to_string(),
            next,
        }),
        moved,
    )
}

/* ---- the transient-error continuation (t-4537) ------------------------ */

/// A continuation the beat typed and has not settled: the pump's receipt,
/// what it answered once read, and whether the provider has since reported a
/// prompt going in at the pane.
struct Resuming {
    run: String,
    term: u32,
    delivery: Option<std::sync::mpsc::Receiver<zerocode_pty::DeliveryOutcome>>,
    /// The delivery's answer, and when this beat first read it.
    answered: Option<(Option<zerocode_pty::DeliveryOutcome>, i64)>,
    /// A prompt event arrived at the pane after the words went to the door.
    prompt_seen: bool,
    outcome: Option<zerocode_core::orchestration::ResumeOutcome>,
}

impl Resuming {
    fn new(
        run: String,
        term: u32,
        delivery: Option<std::sync::mpsc::Receiver<zerocode_pty::DeliveryOutcome>>,
        not_addressed: &str,
    ) -> Self {
        let outcome = delivery
            .is_none()
            .then(|| zerocode_core::orchestration::ResumeOutcome {
                submitted: false,
                typed: false,
                detail: not_addressed.to_string().into(),
            });
        Self {
            run,
            term,
            delivery,
            answered: None,
            prompt_seen: false,
            outcome,
        }
    }
}

/// The continuations being typed, by receipt row id. In memory on purpose:
/// the row in the ledger is the durable half, and a restart that forgets
/// these reports every one of them `interrupted` ([`Ledger::window_restarted`]).
fn resumes_in_flight() -> &'static Mutex<std::collections::HashMap<String, Resuming>> {
    static FLYING: OnceLock<Mutex<std::collections::HashMap<String, Resuming>>> = OnceLock::new();
    FLYING.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// The provider reported a prompt going in at this pane — the submission
/// evidence a typed continuation waits for (the same `UserPromptSubmit` a
/// launch waits on to know its briefing was consumed).
pub(crate) fn pane_prompt_submitted(term: u32) {
    for one in resumes_in_flight()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .values_mut()
        .filter(|one| one.term == term)
    {
        one.prompt_seen = true;
    }
}

/// Type one continuation at each quiet worker whose own transcript ends on
/// a transient API error, under its run's declared order (t-4537).
///
/// Asked outside every lock, after the wall's road wrote what it had. The
/// composer has to be at rest by the pointer's own reading
/// ([`composer_at_rest`]) — never a pane at a question of its own, never one
/// a person's hand interrupted — and the ledger has to agree
/// ([`zerocode_core::orchestration::resume_plan`]): a continuation already
/// being typed is neither typed again nor quiet news; any other refusal
/// (the ceiling, a marker whose words may be on the line, the spacing) leaves
/// the silence the news it always was. The receipt row is reserved BEFORE
/// the words go to the pump, through the one guarded typed-prompt door
/// ([`Host::point`], the pointer's), and nothing here waits on it.
fn resume_stalled_workers(
    host: &dyn Host,
    stopped: Vec<(Stalled, zerocode_core::orchestration::TransientErrorMarker)>,
    quiet: &mut Vec<(String, i64)>,
    now_ms: i64,
) -> bool {
    use zerocode_core::orchestration::{NotResumed, RESUME_LINE, resume_plan};
    if stopped.is_empty() {
        return false;
    }
    let Some(held) = runtime() else {
        quiet.extend(
            stopped
                .into_iter()
                .map(|(one, _)| (one.worker, one.since_ms)),
        );
        return false;
    };
    let actor = &held.actor;
    let mut moved = false;
    for (one, marker) in stopped {
        let heard = pane_turns()
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .get(&one.term)
            .copied()
            .map(PaneTurn::as_read);
        if composer_at_rest(host, one.term, heard).is_err() {
            quiet.push((one.worker, one.since_ms));
            continue;
        }
        // A fresh image per candidate: the reservation just above it moved
        // the revision, and the plan must read that row.
        let planned = actor.view().ok().and_then(|image| {
            let rows = cached_ledger(&held, &image);
            let run = rows.run(&one.run)?;
            Some(resume_plan(run, &one.worker, &marker, now_ms))
        });
        let plan = match planned {
            Some(Ok(plan)) => plan,
            Some(Err(NotResumed::InFlight)) => continue,
            Some(Err(NotResumed::Refused(_))) | None => {
                quiet.push((one.worker, one.since_ms));
                continue;
            }
        };
        let run = plan.run.clone();
        let Ok((Some(receipt), _)) = actor.resume_begin(plan, now_ms) else {
            quiet.push((one.worker, one.since_ms));
            continue;
        };
        moved = true;
        let delivery = host.point(one.term, RESUME_LINE, true);
        let not_addressed = delivery.is_none();
        resumes_in_flight()
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .insert(
                receipt,
                Resuming::new(
                    run,
                    one.term,
                    delivery,
                    "the pane could not be addressed; nothing was typed",
                ),
            );
        if not_addressed {
            settle_resumes(now_ms);
        }
    }
    moved
}

/// What a typed continuation came to, once there is something to say.
///
/// `None` while the pump is still carrying the words, or while a delivered
/// paste still has [`zerocode_pty::ready::SUBMIT_ACK_TIMEOUT`] — the window's
/// one budget for a provider's prompt-submit report — to be heard. Only a
/// door that refused or timed out before it pasted says `typed: false`.
fn resume_outcome(
    one: &Resuming,
    now_ms: i64,
) -> Option<zerocode_core::orchestration::ResumeOutcome> {
    use zerocode_pty::DeliveryOutcome;
    let (answer, read_ms) = one.answered?;
    let settled = |submitted: bool, typed: bool, detail: String| {
        Some(zerocode_core::orchestration::ResumeOutcome {
            submitted,
            typed,
            detail: detail.into(),
        })
    };
    match answer {
        Some(DeliveryOutcome::Delivered) if one.prompt_seen => settled(
            true,
            true,
            "typed and entered; the provider reported the prompt going in".into(),
        ),
        Some(DeliveryOutcome::Delivered) => {
            let waited = now_ms.saturating_sub(read_ms);
            let budget = i64::try_from(zerocode_pty::ready::SUBMIT_ACK_TIMEOUT.as_millis())
                .unwrap_or(i64::MAX);
            (waited >= budget).then(|| zerocode_core::orchestration::ResumeOutcome {
                submitted: false,
                typed: true,
                detail: format!(
                    "typed and entered, and no prompt report came within {budget} ms — the \
                     words may be sitting in the composer"
                )
                .into(),
            })
        }
        Some(DeliveryOutcome::Unsubmitted(why)) => settled(
            false,
            true,
            format!("pasted and not entered: {}", why.says()),
        ),
        Some(DeliveryOutcome::Refused(why)) => {
            settled(false, false, format!("nothing was typed: {}", why.says()))
        }
        Some(DeliveryOutcome::TimedOut) => settled(
            false,
            false,
            "nothing was typed: the composer never showed ready".into(),
        ),
        None => settled(
            false,
            true,
            "the pane's door closed without an answer; whether the words landed is unknown".into(),
        ),
    }
}

/// Read every in-flight continuation's receipt and settle the ones that
/// have something to say — on the beat, before the stall sweep plans new
/// ones, so a settled row is what that sweep reads.
fn settle_resumes(now_ms: i64) {
    let Some(held) = runtime() else {
        return;
    };
    let settled: Vec<(String, String, zerocode_core::orchestration::ResumeOutcome)> = {
        let mut flying = resumes_in_flight()
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        let mut settled = Vec::new();
        for (receipt, one) in flying.iter_mut() {
            if one.outcome.is_none() {
                if one.answered.is_none() {
                    one.answered =
                        one.delivery
                            .as_ref()
                            .and_then(|delivery| match delivery.try_recv() {
                                Ok(answer) => Some((Some(answer), now_ms)),
                                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                    Some((None, now_ms))
                                }
                            });
                }
                one.outcome = resume_outcome(one, now_ms);
            }
            if let Some(outcome) = &one.outcome {
                settled.push((one.run.clone(), receipt.clone(), outcome.clone()));
            }
        }
        settled
    };
    for (run, receipt, outcome) in settled {
        let accepted =
            match held
                .actor
                .resume_settle(run.clone(), receipt.clone(), outcome.clone(), now_ms)
            {
                Ok((moved, _)) => {
                    rang(moved);
                    moved || resume_settlement_recorded(&held, &run, &receipt, &outcome)
                }
                Err(_) => false,
            };
        if accepted {
            let mut flying = resumes_in_flight()
                .lock()
                .unwrap_or_else(|held| held.into_inner());
            if flying
                .get(&receipt)
                .is_some_and(|one| one.run == run && one.outcome.as_ref() == Some(&outcome))
            {
                flying.remove(&receipt);
            }
        }
    }
}

fn resume_settlement_recorded(
    held: &LiveRuntime,
    run: &str,
    receipt: &str,
    outcome: &zerocode_core::orchestration::ResumeOutcome,
) -> bool {
    let Ok(image) = held.actor.view() else {
        return false;
    };
    image
        .ledger()
        .run(run)
        .and_then(|run| run.message(receipt))
        .filter(|message| message.kind == zerocode_core::orchestration::MessageKind::Resumed)
        .is_some_and(|message| {
            let Ok(body) = serde_json::from_str::<serde_json::Value>(message.body.as_str()) else {
                return false;
            };
            let status = if outcome.submitted {
                "submitted"
            } else {
                "not_submitted"
            };
            body["status"] == status
                && body["typed"] == outcome.typed
                && body["detail"] == outcome.detail.as_str()
                && body["settledMs"].as_i64().is_some()
        })
}

/// How long the release sweep leaves a finished pane it could not close before
/// it asks again (t-94842): a refusal is about the run or the pane, and neither
/// changes from one second to the next.
pub(crate) const RELEASE_RETRY_MS: i64 = 60_000;

/// Why the sweep left a finished worker's pane standing (t-94842): the line
/// the board and the sidebar show beside the worker, and what its run's
/// coordinator was told once.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReleaseHeld {
    dispatch: String,
    reason: String,
    at_ms: i64,
}

/// The finished panes the sweep could not close, by worker. Process memory:
/// a restart asks again, and the letter's receipt keeps the run from being
/// told the same reason twice.
fn release_held() -> &'static Mutex<std::collections::HashMap<String, ReleaseHeld>> {
    static HELD: OnceLock<Mutex<std::collections::HashMap<String, ReleaseHeld>>> = OnceLock::new();
    HELD.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Why the sweep left `worker`'s finished pane standing, if it did.
pub(crate) fn release_held_reason(worker: &str) -> Option<String> {
    release_held()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .get(worker)
        .map(|held| held.reason.clone())
}

/// The words the sweep holds a pane for when the person typed on its line.
pub(crate) const RELEASE_HELD_OWN_WORDS: &str =
    "its line holds words the person typed and has not sent";

/// Keep why a finished pane was not closed, and tell its run's coordinator
/// once per reason: one `status` from the ledger to `run:<id>`, filed under a
/// receipt of the attempt and the reason.
fn hold_release(run: &str, worker: &str, dispatch: &str, reason: &str, now_ms: i64) {
    use sha2::{Digest as _, Sha256};
    let told = {
        let mut held = release_held()
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        let told = held
            .get(worker)
            .is_some_and(|one| one.dispatch == dispatch && one.reason == reason);
        held.insert(
            worker.to_string(),
            ReleaseHeld {
                dispatch: dispatch.to_string(),
                reason: reason.to_string(),
                at_ms: now_ms,
            },
        );
        told
    };
    if told {
        return;
    }
    let body = format!(
        "worker {worker}'s finished pane was not reclaimed: {reason}. The window asks again \
         every {} s.",
        RELEASE_RETRY_MS / 1000
    );
    if let Some(root) = BLACKBOX.get() {
        crate::note_window_event(root, &format!("orchestration: {body}"));
    }
    let digest = Sha256::digest(reason.as_bytes());
    let receipt = format!(
        "release-held:{dispatch}:{}",
        digest
            .iter()
            .take(8)
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    post_observation_once(Some(run), &format!("run:{run}"), &body, &receipt, now_ms);
    // The board and the sidebar read the reason off the same rows.
    rang(true);
}

fn release_cleared(worker: &str) {
    let gone = release_held()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .remove(worker)
        .is_some();
    if gone {
        rang(true);
    }
}

/// The first line of a refusal, as the board shows it.
fn refusal_line(answer: &zerocode_hookd::TeamAnswer) -> String {
    let said = if answer.stderr.trim().is_empty() {
        answer.stdout.trim()
    } else {
        answer.stderr.trim()
    };
    let line = said.lines().next().unwrap_or_default().trim();
    let line = line.strip_prefix("orchestration: ").unwrap_or(line);
    match line.is_empty() {
        true => format!("worker-release ended with {}", answer.exit_code),
        false => line.chars().take(300).collect(),
    }
}

/// A finished report can leave its pane open after a failed attempt or a
/// delegated summons. Retire one unclaimed pane per beat through the normal
/// release verb, which rechecks ownership and archives the final screen.
///
/// The verb is the window's own, made for the run from what the ledger says
/// of it (t-94842): it answers for the run's recorded project, not for the
/// folder its coordinator's pane stands in, which a coordinator may have moved
/// out of the project's worktrees. A refusal is kept — its reason shown beside
/// the worker and told to the run once — and asked again a minute later, while
/// the next finished pane is tried on the same beat. A pane whose line holds
/// the person's own unsent words is theirs and stays; one only a key reached,
/// or whose field is seen empty again, is closed with its screen archived.
fn release_finished_panes(host: &dyn Host, overrides: &[(String, LaunchOverride)], now_ms: i64) {
    struct FinishedPane {
        run: String,
        project: Option<String>,
        worker: String,
        dispatch: String,
        coordinator: String,
        term: u32,
        ended_ms: i64,
    }
    let Some(mut candidates) = with_ledger_seats(|ledger, seats| {
        let mut candidates = Vec::new();
        for run in ledger.runs() {
            let Some(coordinator) = run
                .coordinator_live()
                .filter(|held| seat_term(seats, &held.seat).is_some())
            else {
                continue;
            };
            let latest = latest_worker_dispatches(run);
            for worker in &run.workers {
                if worker.state != WorkerState::Reclaimable || worker.taken_over {
                    continue;
                }
                let Some(dispatch) = latest.get(worker.id.as_str()) else {
                    continue;
                };
                let Some(ended_ms) = dispatch.ended_ms else {
                    continue;
                };
                if now_ms.saturating_sub(ended_ms) < RESEAT_GRACE_MS {
                    continue;
                }
                let Some(term) = seated_term(run, worker, seats) else {
                    continue;
                };
                candidates.push(FinishedPane {
                    run: run.id.clone(),
                    project: run.project.as_ref().map(|project| project.root.clone()),
                    worker: worker.id.clone(),
                    dispatch: dispatch.id.clone(),
                    coordinator: coordinator.seat.clone(),
                    term,
                    ended_ms,
                });
            }
        }
        candidates
    }) else {
        return;
    };
    candidates.sort_by_key(|candidate| candidate.ended_ms);
    for candidate in candidates {
        let asked_lately = release_held()
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .get(&candidate.worker)
            .is_some_and(|held| {
                // The person's words are looked at on every beat: the pane
                // goes on the beat after they are sent or cleared. Only a
                // refused verb waits its minute.
                held.dispatch == candidate.dispatch
                    && held.reason != RELEASE_HELD_OWN_WORDS
                    && now_ms.saturating_sub(held.at_ms) < RELEASE_RETRY_MS
            });
        if asked_lately {
            continue;
        }
        host.reread_line(candidate.term);
        if crate::human_input::holds_own_words(candidate.term) {
            hold_release(
                &candidate.run,
                &candidate.worker,
                &candidate.dispatch,
                RELEASE_HELD_OWN_WORDS,
                now_ms,
            );
            continue;
        }
        let Some((team, pane)) = candidate.coordinator.split_once('/') else {
            continue;
        };
        let Some(capability) = crate::agent_teams::current_pane_capability(team, pane) else {
            continue;
        };
        // No ledger or pane-table read lock crosses the command. A new
        // dispatch or a person's takeover makes worker-release refuse it.
        let answered = run_seated(
            host,
            overrides.to_vec(),
            (team, pane, &capability),
            &[
                "worker-release".to_string(),
                "--run".to_string(),
                candidate.run.clone(),
                "--worker".to_string(),
                candidate.worker.clone(),
                "--retry-request".to_string(),
                format!("finished-release-{}", candidate.dispatch),
            ],
            now_ms,
            None,
            candidate.project.as_deref(),
        );
        if answered.exit_code == 0 {
            let said: serde_json::Value =
                serde_json::from_str(answered.stdout.trim()).unwrap_or_default();
            if said["archived"] == false {
                // Answered, and not closed: the pane moved while its screen
                // was read, and the ledger wrote `release_unknown`.
                hold_release(
                    &candidate.run,
                    &candidate.worker,
                    &candidate.dispatch,
                    "the pane changed while its last screen was read, so it was left standing \
                     and the ledger marked the release unknown",
                    now_ms,
                );
            } else {
                release_cleared(&candidate.worker);
            }
            break;
        }
        hold_release(
            &candidate.run,
            &candidate.worker,
            &candidate.dispatch,
            &refusal_line(&answered),
            now_ms,
        );
    }
}

pub(crate) fn tick(host: &dyn Host, overrides: &[(String, LaunchOverride)], now_ms: i64) -> usize {
    // The installed scripts leave level-triggered evidence outside the bridge
    // precisely because a broken bridge cannot report itself through that
    // bridge. Read it on this existing beat, even when orchestration is
    // degraded; board paint reads the resulting memory and never polls disk.
    let delivery_failures = crate::hooks::sweep_delivery_failures(now_ms);
    // Before the beat, so the host is never asked to cut a pane for a dispatch
    // that lives only in this window's empty copy of a ledger it could not read.
    if unavailable().is_some() {
        return 0;
    }
    let Some(_turn) = BeatTurn::enter() else {
        return 0;
    };
    coordinator_handover::walk(host, now_ms);
    let summoned = beat(host, overrides, now_ms);
    // What the continuations typed on earlier beats came to, before the
    // sweep below reads their rows (t-4537).
    settle_resumes(now_ms);
    // A turn ending is only a row. The existing beat revisits it after the
    // grace interval, and the stall sweep and the idle sweep beside it are
    // the only producers of quiet notifications — one per episode between
    // them.
    notify_stalled_workers(host, now_ms);
    notify_idle_workers(now_ms);
    // A decline whose pause dialog stands behind a stale `working` hook, which
    // the sweep cannot see, is told on its own two witnesses (t-6747).
    note_paused_declines(host, now_ms);
    // A pane the ledger holds as its own again reopens the key gate.
    forget_returned_terms();
    // Every switch of model a worker's CLI made to answer a classifier
    // decline is written down, whether or not the worker went quiet (t-6747).
    note_model_deviations(host, now_ms);
    // And a wall with a standing order behind it is walked — one handover
    // per beat, outside every lock, through the one door (§2.3).
    walk_handovers(host, overrides, now_ms);
    // A worker whose turn just ended is read, and its effort moved before
    // the pointer below can start its next turn (t-5637).
    step_effort::sweep(host, now_ms);
    // Every live worker judged on what the window holds of it — its calls, what
    // its model calls cost, the budget a person set — and what the judgment calls
    // for done: a restore point, a word to the coordinator, a stop (t-26583).
    continue_gate::sweep(host, overrides, now_ms);
    // And the placement seat's quiet labels: a pane the person left where
    // the seat put it for the whole window is graded on this beat (t-5806).
    crate::cmd::worker_room::sweep(host, now_ms);
    // A worker an account switch found at work is moved at its first turn
    // end — here, before the pointer below can start its next turn
    // (t-46106).
    host.follow_account_switch(now_ms);
    // A pane a restore brought back on a superseded release is moved at its
    // first rest, here, before the pointer below can start its next turn
    // (t-46882).
    superseded::sweep(host);
    // A build line job's end its line could not tell for a seat a restart
    // retired is told by the ledger, before the pointer below names the
    // letter (t-131644).
    line_ends::sweep(host, now_ms);
    point_at_waiting_mail(host, now_ms);
    // The readiness sweep, on the beat that already exists: the sounds heard
    // since the last one retire their windows, and whoever stayed silent past
    // their own is reported to their coordinator — once, as news (§7.2).
    let spoken: Vec<(u32, i64)> = spoken_terms()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .drain()
        .collect();
    if let Some(held) = runtime()
        && let Ok((moved, _)) = held
            .actor
            .readiness_sweep(spoken, delivery_failures, now_ms)
    {
        rang(moved);
    }
    // Reconcile the ledger's live-pane claims on this same beat. The shell
    // confirms absence over several probes; the actor owns durable one-event
    // de-duplication and deliberately changes no lifecycle state.
    reconcile_pane_liveness(host, now_ms);
    // And the sleepers' grace, on the same beat (t-3058).
    expire_sleepers(host, now_ms);
    release_finished_panes(host, overrides, now_ms);
    // And what the releases left running, ended by pid (t-94842).
    release_reap::sweep(now_ms);
    /* And retention, on the same beat.
     *
     * The actor decides whether it is DUE — once an hour, judged against the
     * ledger's own stamp rather than against anything this window
     * remembers — so on the three thousand five hundred and ninety-nine
     * beats out of every three thousand six hundred where it is not, this
     * costs a lock and nothing else. A sweep that gave something up rings
     * the window, because a roster that just lost a month of runs is news to
     * anything showing one.
     */
    if let Some(held) = runtime()
        && let Ok((swept, _)) = held.actor.retention_sweep(now_ms)
    {
        rang(swept.moved());
    }
    // And the artifact store, on the ledger's own hour: one pass per ledger
    // sweep, with the days the artifact table (or its settings overlay) says
    // — a second retention clock would be a second number to keep honest.
    if let Some(store) = crate::artifact_runtime::store()
        && let Some((swept_at, days)) =
            with_ledger_seats(|ledger, _| (ledger.swept_at_ms(), ledger.retention_days()))
    {
        // The recall trace (t-2931) rides the same sweep with the same
        // days: one retention clock for everything an agent left behind.
        if store
            .sweep_beside_ledger((swept_at > 0).then_some(swept_at), days, now_ms)
            .is_some()
        {
            let effective = store.limits().effective_retention_days(days);
            let _ = crate::cmd::second_brain::sweep_recall_trace(now_ms, effective);
        }
    }
    summoned
}

/// One pass of the mail pointer, on the beat that already exists.
///
/// One move at most per address per beat: the advice line, registered with
/// the pump as ONE guarded delivery — the paste and its Enter — through the
/// same typed-prompt door every other producer uses ([`Host::point`]). The
/// beat never writes a byte itself and never blocks on the outcome; it reads
/// the receipt on later beats. No new loop, no timer thread; §6.10's rule
/// against fresh polling stands.
///
/// The pass used to write the advice with a raw `Host::send` and the Enter
/// with another on the next beat, revalidating its OWN doors in between —
/// and consulting nobody about the composer: a draft on the line before the
/// first beat, or a hand between the two, was appended to and submitted
/// (integration review 2026-09-05, item 1). Now the delivery's guard decides
/// at each write, with the line facts the pump holds: a draft refuses the
/// paste, a hand after it withholds the Enter, a parked question or a
/// relaunch refuses either. An advice line left unsubmitted in a composer is
/// a person's decision to make, which is where the reversal of "판에
/// 타이핑하지 않는다" ends.
///
/// The first door refuses two panes for two reasons, and the difference is
/// what this pass says out loud. A pane at WORK is refused for a second: its
/// turn will end, the end is measured, and the next beat points at it. A pane
/// the window has never heard from is refused for as long as the run lasts —
/// no hook of that vendor's is installed, or none has fired yet — and mail
/// piling up behind that silence is the one outcome nothing anywhere reported.
/// Neither is typed at. Only one is news.
///
/// Two more refusals, both about time. Mail older than [`POINTER_NEWS_WINDOW_MS`]
/// is not news — it is what `check` is for — so it is never typed at, only
/// written down once. And a pointer that reached Enter is written down in the
/// window's own data root ([`delivered_before`]), so a restart does not type
/// the same line about the same message into the same composer again: that
/// was the pointer's one repeated cost, and a window that restarts several
/// times a day paid it several times a day.
///
/// And one refusal about the pane's own last answer (t-6560). A pane whose
/// CLI answered its last prompt with a wall — a quota, an expired login —
/// answers the next one the same way, at once, without asking any model: a
/// line typed there is a turn that ends before the next beat, and that turn's
/// own start strikes the marks this pass keeps. The coordinator's pane took
/// the same line 1,391 times in four days that way, every two to five
/// seconds. So a fresh line is not typed at a pane standing at its wall
/// ([`Standing::Walled`]): the window says so once, and speaks again when the
/// pane answers again or the wall's own window runs out.
/// One native notice's admission or final result. Mail remains in the inbox
/// until `check`; these observations describe only its fixed notification.
#[derive(Clone)]
struct NoticeDelivery {
    run: String,
    address: String,
    newest: String,
    term: u32,
    offered: crate::orchestration_notify::PointerOffer,
    notice_only: bool,
    notice: zerocode_hookd::session_notify::PointerNotice,
}

/// The notices whose admission the black box holds and whose end it does
/// not yet, one a terminal (t-158340). The beat that told `deferred` is the
/// only one that would tell the end, and only if it offers the same notice
/// again — which it does not once the pane's turn has taken the mail. Read
/// after every pass ([`settle_owed_notices`]), so each `deferred` line is
/// followed by exactly one end.
fn notice_ends_owed() -> &'static Mutex<std::collections::HashMap<u32, NoticeDelivery>> {
    static OWED: OnceLock<Mutex<std::collections::HashMap<u32, NoticeDelivery>>> = OnceLock::new();
    OWED.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn notice_without_composer(
    run: &zerocode_core::orchestration::Run,
    address: &str,
    term: u32,
    seat: &str,
    running: bool,
    now_ms: i64,
) -> Option<Option<NoticeDelivery>> {
    if !crate::orchestration_notify::has_route(term) {
        return None;
    }
    let newest = if running {
        run.newest_pending(address)
    } else {
        run.newest_unread(address)
    }?;
    if !is_news(run, newest, now_ms) {
        return None;
    }
    let notice_only = crate::orchestration_notify::notice_only(term);
    if notice_only && delivered_before(&run.id, address, newest) {
        return Some(None);
    }
    let count = if running {
        run.pointer_wanted(address, Some(seat))
    } else {
        run.unread_wanted(address, Some(seat))
    }?;
    let notice =
        zerocode_hookd::session_notify::PointerNotice::new(run.id.clone(), address, newest, count)?;
    let offered = crate::orchestration_notify::offer(term, notice.clone());
    if offered.needs_pty() {
        return None;
    }
    Some(
        crate::orchestration_notify::changed(term, &notice, offered).then(|| NoticeDelivery {
            run: run.id.clone(),
            address: address.to_string(),
            newest: newest.to_string(),
            term,
            offered,
            notice_only,
            notice,
        }),
    )
}

/// One line in the black box for a notice at a terminal: its admission, or
/// one end ([`tell_notice_delivery`], [`settle_owed_notices`]).
fn note_notice(delivery: &NoticeDelivery, status: &str) -> String {
    let body = format!(
        "message {} to {}: native notice {status} at terminal {}. \
        The inbox keeps the message until its agent reads it with `check`.",
        delivery.newest, delivery.address, delivery.term
    );
    if let Some(root) = BLACKBOX.get() {
        crate::note_window_event(root, &format!("orchestration: {body}"));
    }
    body
}

fn tell_notice_delivery(host: &dyn Host, delivery: NoticeDelivery, now_ms: i64) {
    use crate::orchestration_notify::PointerOffer;
    let status = match delivery.offered {
        PointerOffer::NativePending => "deferred",
        PointerOffer::Confirmed => "accepted",
        PointerOffer::NativeFailed(_) => "failed",
        // Only an end read off the hub comes here this way: a beat that
        // offers falls back to the composer before it tells anything.
        PointerOffer::PtyFallback(_) => "handed to the composer",
    };
    if delivery.offered == PointerOffer::Confirmed {
        if delivery.notice_only {
            note_delivered(&delivery.run, &delivery.address, &delivery.newest);
        }
        host.mail_waiting_cleared(delivery.term);
    }
    // One end a notice (t-158340): the end of an admission still owed, or
    // else the end of a retry after its end was told — said as the retry it
    // is, never as a second first end.
    let (owed_end, replaced) = {
        let mut owed = notice_ends_owed()
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        if delivery.offered == PointerOffer::NativePending {
            let newest = delivery.newest.clone();
            let replaced = owed
                .insert(delivery.term, delivery.clone())
                .filter(|before| before.newest != newest);
            (true, replaced)
        } else {
            let owed_end = owed
                .get(&delivery.term)
                .is_some_and(|held| held.newest == delivery.newest);
            if owed_end {
                owed.remove(&delivery.term);
            }
            (owed_end, None)
        }
    };
    if let Some(before) = replaced {
        note_notice(&before, "replaced");
    }
    let body = if owed_end {
        note_notice(&delivery, status)
    } else {
        note_notice(&delivery, &format!("{status} on a retry"))
    };
    // Routine admission and acceptance stay in the black box; only failures
    // need the sender's attention and another agent turn.
    if matches!(delivery.offered, PointerOffer::NativeFailed(_))
        && let Some((reads_in, sender)) = writer_inbox(&delivery.run, &delivery.newest)
        && sender != zerocode_core::orchestration::LEDGER_ITSELF
    {
        post_observation_once(
            Some(&reads_in),
            &sender,
            &body,
            &format!("notice:{}:{}:{status}", delivery.newest, delivery.term),
            now_ms,
        );
    }
}

/// Tell the end of every notice whose admission was told and that no beat
/// told the end of this pass (t-158340) — `told` holds the terminals this
/// pass told something about. A notice still on its way stays owed; every
/// other gets its one end, with its cause.
fn settle_owed_notices(host: &dyn Host, told: &std::collections::HashSet<u32>, now_ms: i64) {
    use crate::orchestration_notify::NoticeEnd;
    let owed: Vec<NoticeDelivery> = notice_ends_owed()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .values()
        .filter(|one| !told.contains(&one.term))
        .cloned()
        .collect();
    for one in owed {
        let cause = match crate::orchestration_notify::settle(one.term, &one.notice) {
            NoticeEnd::Open => continue,
            NoticeEnd::Ended(offered) => {
                tell_notice_delivery(host, NoticeDelivery { offered, ..one }, now_ms);
                continue;
            }
            // Its answer never came and its retry was due with nobody to
            // make it; a beat that finds the mail still waiting tries again,
            // and that end is told as the retry's.
            NoticeEnd::Unconfirmed => "unconfirmed",
            NoticeEnd::Replaced => "replaced",
            NoticeEnd::Closed => "closed with its route",
        };
        notice_ends_owed()
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .remove(&one.term);
        note_notice(&one, cause);
    }
}

fn park_session_starting_pointer(
    host: &dyn Host,
    run_id: &str,
    address: &str,
    term: u32,
    newest: &str,
    count: usize,
) {
    if !crate::orchestration_pointer_mailbox::agent_has_hook_route(host.agent_of(term).as_deref()) {
        return;
    }
    if let Some(notice) = zerocode_hookd::session_notify::PointerNotice::new(
        run_id.to_string(),
        address.to_string(),
        newest.to_string(),
        count,
    ) && crate::orchestration_pointer_mailbox::park(
        term,
        run_id,
        address,
        newest,
        host.launch_token_of(term),
        notice,
    ) {
        note_pointer_parked(run_id, address, term);
    }
}

fn point_at_waiting_mail(host: &dyn Host, now_ms: i64) {
    let Some(held) = runtime() else {
        return;
    };
    let Ok(image) = held.actor.view() else {
        return;
    };
    let rows = cached_ledger(&held, &image);
    drop(image);
    // The turn facts, copied out so no pointer types under a lock.
    let turns: std::collections::HashMap<u32, PaneTurn> = pane_turns()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .clone();
    let attention: std::collections::HashMap<u32, Option<i64>> = pane_attention()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .clone();
    let waiting: std::collections::HashSet<(String, String)> = address_waiters()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .keys()
        .cloned()
        .collect();
    let asking: std::collections::HashSet<(String, String)> = question_waiters()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .keys()
        .cloned()
        .collect();
    // The panes words are still on their way to (t-52566), copied out after
    // the ledger like the turn facts: a reseated worker's continuation,
    // owed from before its seat is durable, and whatever the window is
    // typing at a pane or holds queued for it. A line typed at such a pane
    // waits behind those words and takes the line inside whatever they
    // begin.
    let owed: std::collections::HashSet<u32> = continuations_owed()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .clone();
    let on_their_way = host.prompts_on_their_way();
    // The agent panes `peers` lists, from the facts just copied out.
    peer_room::note_panes(host, &turns, &attention);
    // A window waiting to leave wakes nobody. No mark is written on the way
    // out, so the mail stays the ledger's to say: after a cancel, or in the
    // next window.
    if crate::exit_runtime::watching() {
        return;
    }
    // Asked once a pass: with no room open the wake budget reads nothing.
    let rooms_open = rows
        .runs()
        .iter()
        .any(zerocode_core::orchestration::Run::is_room);
    /// Advice one pass decided to type: the pane, and the line.
    struct Pointing {
        run: String,
        address: String,
        term: u32,
        newest: String,
        text: String,
        notice: Option<zerocode_hookd::session_notify::PointerNotice>,
        /// Whether an earlier beat already wrote down that this pane cannot
        /// be reached, so a pane that stays shut costs one line and not one
        /// line per second.
        history: AdviceHistory,
    }
    let mut pointing: Vec<Pointing> = Vec::new();
    let mut notices = Vec::new();
    let mut unsaid: Vec<Unsaid> = Vec::new();
    /// A conversation bound to a run came back into the run's empty chair from
    /// this pane (t-21908). Sat once the marks are let go, like every ledger
    /// write in this pass.
    struct Sitting {
        run: String,
        team: String,
        pane: String,
        actor: Option<String>,
        leader_term: u32,
    }
    let mut sitting: Vec<Sitting> = Vec::new();
    /// A conversation bound to a run holds the run's live chair from a pane
    /// that is no longer that conversation's pane here, and goes on in this
    /// one (t-57705). Moved once the marks are let go, by the takeover road.
    struct Following {
        run: String,
        team: String,
        pane: String,
        actor: Option<String>,
        from: String,
        leader_term: u32,
        left: SeatLeft,
    }
    let mut following: Vec<Following> = Vec::new();
    // Conversations bound to a run that stand beside another live pane's
    // chair: the run, the chair's holder, this pane's terminal, and the
    // holder's terminal when the holder is this same conversation.
    let mut held_chairs: Vec<(String, String, u32, Option<u32>)> = Vec::new();
    // Conversations bound to a run whose empty chair waits for the
    // conversation that held it: the run, and this pane's terminal.
    let mut awaiting_chairs: Vec<(String, u32)> = Vec::new();
    // The project each pane works in, read once a beat (t-65286).
    let mut roots: std::collections::HashMap<u32, Option<String>> =
        std::collections::HashMap::new();
    // Panes whose conversation wrote from a pane no longer here: the old
    // seat, the new one, and the conversation (`project_scope::continuing`).
    let continuing: Vec<project_scope::Continuing>;
    {
        let tables = crate::agent_teams::teams();
        continuing = project_scope::continuing(host, &tables);
        let mut marks = pointed().lock().unwrap_or_else(|held| held.into_inner());
        let mut hook_mail: std::collections::HashMap<_, Vec<_>> =
            crate::orchestration_pointer_mailbox::tracked_terms()
                .into_iter()
                .map(|term| (term, Vec::new()))
                .collect();
        for run in rows.runs() {
            /* Which teams this run has actually cut panes in. A worker sits
             * in a pane its coordinator cut, so `worker.team` names the
             * coordinator's own team — the run says who its coordinator is,
             * without anybody having to have written a binding down.
             *
             * That matters because the binding is filed under the
             * coordinator's ACTOR, and an actor is its provider session: a
             * `/clear`, a resume, a respawn-pane, and the same agent at the
             * same pane comes back under a new name. `bound_run` then misses,
             * the leader never gets a seat, and its run's mail goes quiet
             * for as long as the coordinator does not happen to type a bound
             * verb — which a coordinator waiting on mail has no reason to do.
             * Built per run and read below; O(workers) with no lock of its
             * own. */
            let cut_panes_in: std::collections::HashSet<&str> = run
                .workers
                .iter()
                .filter(|worker| worker.state.still_summoned())
                .map(|worker| worker.team.as_str())
                .collect();
            // Every holder with a seat: the coordinator at each bound
            // leader's pane, and every live worker at its own.
            /* Address, pane, and the SEAT behind it. The seat is what tells
             * two readers of one address apart — `run:<id>` is read by every
             * leader pane bound to the run — so it is what the ledger is
             * asked with, and the pointer then counts exactly the mail this
             * seat's own `check` would be handed. */
            let mut seats: Vec<(String, u32, String)> = Vec::new();
            let mut leader_seated = false;
            /* A bound leader pane of another project than the run's
             * (t-65286): not seated, so the run's mail is told as held there
             * rather than as seatless. */
            let mut held_leader: Option<(u32, &zerocode_core::orchestration::RunProject, String)> =
                None;
            for (id, team) in tables.iter() {
                /* A leaderless team — its leader exited, its orphans still
                 * work in it — has no leader pane to point at; and where the
                 * run has a coordinator SEAT, a bound leader that is not the
                 * seat does not read `run:` and is not pointed at its mail
                 * (t-2512). A run with no seat keeps the rule below. */
                if team.pane(&team.leader_pane).is_none() {
                    continue;
                }
                let chair = format!("{id}/{}", team.leader_pane);
                let conversation = host.actor_for(team.leader_term);
                let bound_here = conversation
                    .as_deref()
                    .is_some_and(|actor| rows.bound_run(actor) == Some(run.id.as_str()));
                if run.seat_is_coordinator(&chair) == Some(false) {
                    /* A live chair its holder keeps is not taken here
                     * (t-21908) — unless its holder is this same conversation
                     * and the pane it sat from is no longer that
                     * conversation's pane in this window: gone from the table,
                     * showing another conversation, or closed with its agent
                     * left running. Then the chair follows the conversation
                     * into this pane, by the takeover road, once the marks are
                     * let go (t-57705). Otherwise this pane is told once, in
                     * the window's own log, which pane holds the chair. */
                    if let (true, Some(actor), Some(holder)) =
                        (bound_here, conversation.as_deref(), run.coordinator_live())
                    {
                        match chair_for(host, &tables, holder, actor, team.leader_term) {
                            /* Not into a pane of another project than the
                             * run's (t-65286): the chair stays where it is,
                             * and the window says why once. */
                            Chair::Follows(left) => match project_scope::pane_scope(
                                host,
                                &mut roots,
                                run,
                                &run.address(),
                                team.leader_term,
                            ) {
                                project_scope::PaneScope::Unknown => {}
                                project_scope::PaneScope::Held(project, root) => {
                                    project_scope::note_chair_held(
                                        &run.id,
                                        team.leader_term,
                                        project,
                                        &root,
                                    );
                                }
                                project_scope::PaneScope::Noted
                                | project_scope::PaneScope::Pass => following.push(Following {
                                    run: run.id.clone(),
                                    team: id.clone(),
                                    pane: team.leader_pane.clone(),
                                    actor: conversation.clone(),
                                    from: holder.seat.clone(),
                                    leader_term: team.leader_term,
                                    left,
                                }),
                            },
                            Chair::Twin(open) => held_chairs.push((
                                run.id.clone(),
                                holder.seat.clone(),
                                team.leader_term,
                                Some(open),
                            )),
                            Chair::Held => held_chairs.push((
                                run.id.clone(),
                                holder.seat.clone(),
                                team.leader_term,
                                None,
                            )),
                            Chair::Unseen => {}
                        }
                    }
                    continue;
                }
                /* Two spellings, and the run has to be recognised under
                 * either. `run-create` is a mutation, a mutation requires an
                 * actor, and `bind` files under that actor — so the actor key
                 * is the only spelling a binding is ever WRITTEN under, and it
                 * is the first thing asked. What it is not is stable: see
                 * `cut_panes_in` above. The second reading is derived rather
                 * than written, which is why no seat-key fallback could ever
                 * have worked here; a team id is minted fresh each launch, and
                 * the ledger's worker rows are the only place it survives.
                 *
                 * A beat where the actor is momentarily unknown and the run
                 * has cut no panes yet skips the seat, and the next beat
                 * recovers it. */
                let leader_bound = bound_here || cut_panes_in.contains(id.as_str());
                /* A leader pane that works in another project than the run's
                 * is no seat for its mail and sits in none of its chairs
                 * (t-65286): the run's project was stated where it was made,
                 * and a letter for its coordinator typed here would be read by
                 * another project's agent. Inferred projects hold the same
                 * boundary; a placed pane cannot receive an unscoped run. */
                if leader_bound {
                    match project_scope::pane_scope(
                        host,
                        &mut roots,
                        run,
                        &run.address(),
                        team.leader_term,
                    ) {
                        project_scope::PaneScope::Unknown => continue,
                        project_scope::PaneScope::Held(project, root) => {
                            if bound_here && run.coordinator_live().is_none() {
                                project_scope::note_chair_held(
                                    &run.id,
                                    team.leader_term,
                                    project,
                                    &root,
                                );
                            }
                            if held_leader.is_none() {
                                held_leader = Some((team.leader_term, project, root));
                            }
                            continue;
                        }
                        project_scope::PaneScope::Noted | project_scope::PaneScope::Pass => {}
                    }
                }
                /* A conversation bound to this run is back in its pane and the
                 * run's chair is empty. A restart vacated every chair, and only a
                 * restored tab's mount sat one again, so a conversation that came
                 * back any other way left its run's sleepers asleep (t-21908).
                 * The chair is sat after the marks are let go, by the door the
                 * mount uses — by the conversation that held it, while that one
                 * may still come back (`Ledger::chair_awaits_its_holder`). */
                // `Some(own)` for a vacated chair: whether this pane held it.
                let vacated = run
                    .coordinator
                    .as_ref()
                    .filter(|held| !held.is_held())
                    .map(|held| held.seat == chair);
                let awaits_holder = vacated.is_some()
                    && bound_here
                    && rows.chair_awaits_its_holder(&run.id, conversation.as_deref(), now_ms);
                let sits_now = bound_here && run.coordinator_live().is_none() && !awaits_holder;
                /* A vacated chair is read only from the pane that held it
                 * (the ledger's `sender`), and that pane is gone with the
                 * window or the exit that vacated it — so the pane that sits
                 * it in this pass is the seat for its mail, and no other. */
                if leader_bound && (vacated != Some(false) || sits_now) {
                    leader_seated = true;
                    seats.push((run.address(), team.leader_term, chair.clone()));
                }
                if sits_now {
                    sitting.push(Sitting {
                        run: run.id.clone(),
                        team: id.clone(),
                        pane: team.leader_pane.clone(),
                        actor: conversation.clone(),
                        leader_term: team.leader_term,
                    });
                } else if awaits_holder {
                    awaiting_chairs.push((run.id.clone(), team.leader_term));
                }
            }
            /* Addresses whose mail has a READER but no seat in this window.
             *
             * The silence nothing anywhere reported. Every refusal below is
             * about a door this window can see and will not open; this is the
             * case where there is no door — the pane table is process memory,
             * so a window that restarted comes back holding no seats at all,
             * and the loop over `seats` then has nothing to iterate and says
             * nothing about a run whose mail is piling up. */
            let mut seatless: Vec<String> = Vec::new();
            // Live workers whose pane the person took over, and the pane.
            let mut taken: Vec<(String, u32)> = Vec::new();
            /* Addresses whose only pane works in another project than the
             * run's (t-65286): the pane, the run's project, the pane's. */
            let mut crossed: Vec<(
                String,
                u32,
                &zerocode_core::orchestration::RunProject,
                String,
            )> = Vec::new();
            if !leader_seated {
                match held_leader.take() {
                    Some((term, project, root)) => {
                        crossed.push((run.address(), term, project, root));
                    }
                    None => seatless.push(run.address()),
                }
            }
            for worker in &run.workers {
                if !worker.state.is_live() {
                    /* Not `is_live`'s opposite: a sleeper still READS. Its
                     * mail is not lost — the coordinator's return seats it
                     * again — so a sleeper is neither pointed at nor reported
                     * on, and only a row that has ENDED is neither. */
                    if worker.state.reads_mail() {
                        seatless.push(zerocode_core::orchestration::worker_address(&worker.id));
                    }
                    continue;
                }
                /* A taken pane is the person's composer: advice typed there
                 * would land under their hands. Not typed, and no longer
                 * silent either (t-21565): the mail's sender is told it is
                 * filed, once, below. */
                if worker.taken_over {
                    if let Some(term) = tables
                        .get(&worker.team)
                        .and_then(|team| team.term_of(&worker.pane))
                    {
                        if crate::orchestration_notify::notice_only(term) {
                            let address = zerocode_core::orchestration::worker_address(&worker.id);
                            match project_scope::pane_scope(host, &mut roots, run, &address, term) {
                                project_scope::PaneScope::Noted
                                | project_scope::PaneScope::Pass => {
                                    seats.push((
                                        address,
                                        term,
                                        format!("{}/{}", worker.team, worker.pane),
                                    ));
                                    continue;
                                }
                                project_scope::PaneScope::Held(project, root) => {
                                    crossed.push((address, term, project, root));
                                    continue;
                                }
                                project_scope::PaneScope::Unknown => {}
                            }
                        }
                        taken.push((
                            zerocode_core::orchestration::worker_address(&worker.id),
                            term,
                        ));
                    }
                    continue;
                }
                match tables
                    .get(&worker.team)
                    .and_then(|team| team.term_of(&worker.pane))
                {
                    Some(term) => {
                        let address = zerocode_core::orchestration::worker_address(&worker.id);
                        match project_scope::pane_scope(host, &mut roots, run, &address, term) {
                            project_scope::PaneScope::Unknown => {}
                            project_scope::PaneScope::Held(project, root) => {
                                crossed.push((address, term, project, root));
                            }
                            project_scope::PaneScope::Noted | project_scope::PaneScope::Pass => {
                                seats.push((
                                    address,
                                    term,
                                    format!("{}/{}", worker.team, worker.pane),
                                ));
                            }
                        }
                    }
                    // The plan wrote this worker and its first letter before the window opened its pane
                    // (t-34501): not seatless, only not seated yet.
                    None if delegate_is_seating(&worker.id) => {}
                    None => seatless.push(zerocode_core::orchestration::worker_address(&worker.id)),
                }
            }
            /* Letters to a pane's own address, for a pane no run seats — no
             * chair, no worker — which reads them with `check --run <run>`
             * (its `check` names the run). Seated in this one list, so every
             * door the pointer keeps applies to them. A pane that sits
             * somewhere reads a copy there (t-97078) and is not pointed twice;
             * a pane whose `check` here reads another inbox is not pointed at
             * this one. Until now no pane address was ever pointed at: two
             * days of the window's log hold 250 lines for chairs and workers
             * and none for a pane (2026-11-08). */
            for address in run.pane_addresses_with_unread() {
                let Some(seat) = address.strip_prefix(PANE_ADDRESS_PREFIX) else {
                    continue;
                };
                let Some((team_id, pane)) = seat.split_once('/') else {
                    continue;
                };
                let Some((term, leader_pane)) = tables
                    .get(team_id)
                    .and_then(|team| Some((team.term_of(pane)?, team.leader_pane.as_str())))
                else {
                    continue;
                };
                if rows.seat_reader(seat).is_some()
                    || rows.inbox_of_seat(&run.id, leader_pane, (team_id, pane)) != address
                {
                    continue;
                }
                match project_scope::pane_scope(host, &mut roots, run, address, term) {
                    project_scope::PaneScope::Unknown => {}
                    project_scope::PaneScope::Held(project, root) => {
                        crossed.push((address.to_string(), term, project, root));
                    }
                    project_scope::PaneScope::Noted | project_scope::PaneScope::Pass => {
                        seats.push((address.to_string(), term, seat.to_string()));
                    }
                }
            }
            for address in seatless {
                let key = (run.id.clone(), address.clone());
                /* One lookup per seatless address per beat, and nothing else:
                 * `newest_pending` walks a run's handful of inboxes and reads
                 * the back of one queue. The walk that COUNTS the mail
                 * (`pointer_wanted`) is deliberately not reached here — there
                 * is no line to compose, so there is nothing to count. */
                let Some(newest) = run.newest_pending(&address) else {
                    marks.remove(&key);
                    continue;
                };
                let said = marks
                    .get(&key)
                    .is_some_and(|stood| stood.newest == newest && stood.term.is_none());
                if said {
                    continue;
                }
                note_seatless_mail(&run.id, &address);
                if is_news(run, newest, now_ms) {
                    unsaid.push(Unsaid {
                        run: run.id.clone(),
                        address: address.clone(),
                        term: None,
                        newest: newest.to_string(),
                        why: Unpointed::NoSeat,
                    });
                }
                marks.insert(
                    key,
                    Pointed {
                        newest: newest.to_string(),
                        term: None,
                        standing: Standing::Seatless,
                    },
                );
            }
            /* Held, not seatless: a pane holds this address, and it works in
             * another project than the run's (t-65286). Nothing is typed
             * there and the pane is not told; the black box hears it once,
             * and the mail's sender once per message — the same posture as a
             * seat this window does not hold, under the mark that keeps it
             * from being said twice. */
            for (address, term, project, root) in crossed {
                let key = (run.id.clone(), address.clone());
                let Some(newest) = run.newest_pending(&address) else {
                    marks.remove(&key);
                    continue;
                };
                let said = marks.get(&key).is_some_and(|stood| {
                    stood.newest == newest
                        && stood.term == Some(term)
                        && stood.standing == Standing::Seatless
                });
                if said {
                    continue;
                }
                project_scope::note_pointer_held(&run.id, &address, term, project, &root);
                if is_news(run, newest, now_ms) {
                    unsaid.push(Unsaid {
                        run: run.id.clone(),
                        address: address.clone(),
                        term: None,
                        newest: newest.to_string(),
                        why: Unpointed::OtherProject,
                    });
                }
                marks.insert(
                    key,
                    Pointed {
                        newest: newest.to_string(),
                        term: Some(term),
                        standing: Standing::Seatless,
                    },
                );
            }
            for (address, term) in taken {
                let key = (run.id.clone(), address.clone());
                let Some(newest) = run.newest_pending(&address) else {
                    if marks
                        .remove(&key)
                        .is_some_and(|stood| stood.standing.told_not_typed())
                    {
                        host.mail_waiting_cleared(term);
                    }
                    continue;
                };
                let said = marks.get(&key).is_some_and(|stood| {
                    stood.newest == newest
                        && stood.term == Some(term)
                        && stood.standing == Standing::PaneTaken
                });
                if said {
                    continue;
                }
                note_pointer_held_by_takeover(&run.id, &address, term);
                if is_news(run, newest, now_ms) {
                    unsaid.push(Unsaid {
                        run: run.id.clone(),
                        address: address.clone(),
                        term: Some(term),
                        newest: newest.to_string(),
                        why: Unpointed::PaneTaken,
                    });
                }
                marks.insert(
                    key,
                    Pointed {
                        newest: newest.to_string(),
                        term: Some(term),
                        standing: Standing::PaneTaken,
                    },
                );
            }
            for (address, term, seat) in seats {
                if let Some(mail) = hook_mail.get_mut(&term)
                    && let Some(newest) = run.newest_unread(&address)
                {
                    mail.push((run.id.as_str(), address.clone(), newest));
                }
                let key = (run.id.clone(), address.clone());
                /* A wake's words own this composer until the pane takes them
                 * (t-11537): the continuation says what is waiting, and a
                 * pointer beside it is the same news twice. Nothing is marked
                 * — the next beat after the receipt reads the pane afresh.
                 * A ledger reseat's continuation owns it the same way, from
                 * before its seat is durable until its delivery answers
                 * (t-52566): a zo's `SessionStart` reads as rest a breath
                 * before that continuation begins its turn. */
                if host.wake_words_pending(term) || owed.contains(&term) {
                    continue;
                }
                /* A letter written in a project's room wakes a pane within the
                 * person's budget, and a room reply wakes nobody
                 * ([`peer_room::held_back`]). Nothing is marked: the letter
                 * stays filed for the pane's next `check`, and the person's
                 * next input there lets the pointer go on the next beat. */
                if peer_room::held_back(run, &address, term, rooms_open).is_some() {
                    continue;
                }
                /* The first two conditions, and the line between them: a door
                 * that a turn's own ending will open needs no report, and a
                 * door that only a person can open is news.
                 *
                 * All three of these refuse to type, and refusing is right in
                 * all three. What was wrong was that they refused the same
                 * way. A running turn ends, the end is measured, and the next
                 * beat points at it — a second's wait nobody needs telling
                 * about. The other two wait on a person who may never come:
                 * an interrupted pane is handed back only by their next
                 * finished turn, and a pane the window has never heard from
                 * may have no hook wired at all, in which case its silence
                 * outlasts the run. */
                /* The hook facts, unless the pane's own terminal says its
                 * provider is at rest while they still say mid-turn
                 * (t-21565): a pane that waits on its person or inside its own
                 * question is silent too, and keeps the hook's reading. */
                let held_inside_question =
                    asking.contains(&key) || attention.get(&term).copied().flatten().is_some();
                let heard = turn_for_pointing(
                    host,
                    term,
                    turns.get(&term).copied().map(PaneTurn::as_read),
                    held_inside_question,
                );
                if !waiting.contains(&key)
                    && !held_inside_question
                    && let Some(delivery) = notice_without_composer(
                        run,
                        &address,
                        term,
                        &seat,
                        matches!(heard, Some(PaneTurn::Running { .. })),
                        now_ms,
                    )
                {
                    notices.extend(delivery);
                    continue;
                }
                /* The moment a WORKING pane can be reached without a
                 * keystroke, and the one this pass used to have nothing to
                 * say about.
                 *
                 * A running turn was skipped outright: wait, it will end, and
                 * the next beat types the advice into whatever composer is
                 * then on screen. That wait is exactly where the person kept
                 * finding a draft — the composer took the words and the Enter
                 * did not follow — and it is also the moment the agent is
                 * most reachable, because its own hook is about to knock at
                 * the window's door.
                 *
                 * So the pointer is left on the shelf for that knock. The
                 * measured providers answer a turn-end hook with a
                 * continuation, and the agent goes and reads its mail itself.
                 *
                 * Nothing is marked. If the turn is interrupted, if the pane
                 * exits, if the hook never comes, this beat promised nothing:
                 * the mail is still pending, `check` still owns delivery, and
                 * the ordinary road below speaks about it the moment the turn
                 * is over. A parked pointer can only make the composer road
                 * unnecessary; it can never make it unavailable. */
                if matches!(heard, Some(PaneTurn::Running { .. })) {
                    /* Unless the turn is held inside the pane's own question
                     * (t-8938): the wait this window runs for it is out, and
                     * a pointer handed over at that tool call's end would
                     * ride in on the answer. Held, said once per watermark,
                     * and offered again the beat the wait is over. */
                    let held_asking = asking.contains(&key);
                    if !held_asking
                        && marks.get(&key).is_some_and(|stood| {
                            stood.term == Some(term) && stood.standing == Standing::Asking
                        })
                    {
                        marks.remove(&key);
                        note_pointer_asking_ended(&run.id, &address, term);
                    }
                    let hooked = crate::orchestration_pointer_mailbox::agent_has_hook_route(
                        host.agent_of(term).as_deref(),
                    );
                    if (held_asking || hooked)
                        && let Some(newest) = run.newest_pending(&address)
                        && let Some(count) = run.pointer_wanted(&address, Some(&seat))
                    {
                        if held_asking {
                            let told = marks.get(&key).is_some_and(|stood| {
                                stood.newest == newest
                                    && stood.term == Some(term)
                                    && stood.standing == Standing::Asking
                            });
                            if !told {
                                note_pointer_asking(&run.id, &address, term);
                                marks.insert(
                                    key,
                                    Pointed {
                                        newest: newest.to_string(),
                                        term: Some(term),
                                        standing: Standing::Asking,
                                    },
                                );
                            }
                        } else if let Some(notice) =
                            zerocode_hookd::session_notify::PointerNotice::new(
                                run.id.clone(),
                                address.clone(),
                                newest.to_string(),
                                count,
                            )
                            && crate::orchestration_pointer_mailbox::park(
                                term,
                                &run.id,
                                &address,
                                newest,
                                host.launch_token_of(term),
                                notice,
                            )
                        {
                            note_pointer_parked(&run.id, &address, term);
                        }
                    }
                    continue;
                }
                /* Not mid-turn, so not held inside its own question either,
                 * whatever wait of its runs on in the background (t-8938):
                 * the hold ends with the turn, said once, whichever mail it
                 * was said about. */
                if marks.get(&key).is_some_and(|stood| {
                    stood.term == Some(term) && stood.standing == Standing::Asking
                }) {
                    marks.remove(&key);
                    note_pointer_asking_ended(&run.id, &address, term);
                }
                // At rest, and still the agent's only while it holds the
                // terminal: a hand-started agent quit after its last turn
                // leaves the shell in front, and nothing reports that. A
                // running turn was answered above.
                let unattended = composer_at_rest(host, term, heard)
                    .err()
                    .map(ComposerBusy::sentence);
                // The third: a sleeper is already the better pointer — for an
                // unattended pane most of all. An agent asleep in a
                // `check --wait` is told the instant mail lands, with the mail
                // itself, whether or not a hook of its vendor's was ever
                // wired; there is nothing wrong here to report.
                if waiting.contains(&key) {
                    continue;
                }
                /* The watermark before the walk. `newest_unread` is a lookup
                 * and `unread_wanted` walks the whole run's mail, so an
                 * unattended pane already named for this mail turns back
                 * here — one walk per message rather than one per beat, which
                 * is the cost that walk was written to avoid.
                 *
                 * UNREAD, not pending, because this pane's turn is over
                 * (t-15313): a batch it was handed and never acknowledged is
                 * mail its model may never have seen — a `check --ack <d>
                 * >/dev/null` leases the next batch into /dev/null — and its
                 * next `check` replays it. The running branch above still
                 * counts only the queue: mid-turn the holder may be reading
                 * that batch right now. */
                let Some(newest) = run.newest_unread(&address).map(str::to_owned) else {
                    if marks
                        .remove(&key)
                        .is_some_and(|stood| stood.standing.told_not_typed())
                    {
                        host.mail_waiting_cleared(term);
                    }
                    continue;
                };
                let standing = marks
                    .get(&key)
                    .filter(|stood| stood.newest == newest && stood.term == Some(term))
                    .map(|stood| stood.standing);
                if unattended.is_some() && standing == Some(Standing::Unattended) {
                    continue;
                }
                /* Spoken for in an earlier life of this window: the advice and
                 * its Enter both landed for this very message before a restart
                 * emptied the map above. Nothing more is owed, and saying it
                 * again would be the line the person keeps finding in their
                 * composer. */
                /* The hook road's turn to answer for this mail, if it has
                 * one standing. A pointer on the shelf is a knock either
                 * arriving now or never coming, and one already handed over
                 * is an answer this process cannot watch land — so the pass
                 * holds off for exactly as long as each of those can honestly
                 * take, and then takes it back and speaks the ordinary way.
                 * Two roads carrying the same sentence is a person reading
                 * the window's stutter; neither carrying it is mail nobody
                 * hears about, and only the second is unrecoverable. */
                match crate::orchestration_pointer_mailbox::collect_stale(
                    term,
                    &run.id,
                    &address,
                    &newest,
                    crate::orchestration_pointer_mailbox::HOOK_COLLECTION_GRACE,
                ) {
                    crate::orchestration_pointer_mailbox::Parked::Fresh => continue,
                    crate::orchestration_pointer_mailbox::Parked::Uncollected => {
                        note_pointer_uncollected(&run.id, &address, term);
                    }
                    crate::orchestration_pointer_mailbox::Parked::CollectedUnread => {
                        note_pointer_collected_unread(&run.id, &address, term);
                    }
                    crate::orchestration_pointer_mailbox::Parked::Empty => {}
                }
                if standing.is_none() && delivered_before(&run.id, &address, &newest) {
                    marks.insert(
                        key,
                        Pointed {
                            newest,
                            term: Some(term),
                            standing: Standing::Delivered,
                        },
                    );
                    continue;
                }
                /* Old mail is not news. A message that has waited longer than
                 * the news window belongs to `check`, which replays it whenever
                 * the reader asks; a pointer typed about it now would be the
                 * window announcing history into somebody's composer. Written
                 * down once, then held like a delivered pointer. */
                let stale = run.message(&newest).is_some_and(|message| {
                    now_ms.saturating_sub(message.created_ms) > POINTER_NEWS_WINDOW_MS
                });
                if stale {
                    if standing != Some(Standing::Delivered) {
                        note_pointer_stale(&run.id, &address, &newest);
                    }
                    marks.insert(
                        key,
                        Pointed {
                            newest,
                            term: Some(term),
                            standing: Standing::Delivered,
                        },
                    );
                    continue;
                }
                let Some(count) = run.unread_wanted(&address, Some(&seat)) else {
                    if marks
                        .remove(&key)
                        .is_some_and(|stood| stood.standing.told_not_typed())
                    {
                        host.mail_waiting_cleared(term);
                    }
                    continue;
                };
                /* Nothing may be typed here, and no beat will change that on
                 * its own — so the window says once that mail is waiting where
                 * its advice cannot reach, and leaves the mail to `check`,
                 * which owns delivery whether or not a pointer was ever made.
                 * A pointer is only a pointer; its failure is still news. */
                if let Some(why) = unattended {
                    note_pointer_silent(&run.id, &address, term, why);
                    marks.insert(
                        key,
                        Pointed {
                            newest: newest.clone(),
                            term: Some(term),
                            standing: Standing::Unattended,
                        },
                    );
                    if heard.is_none() {
                        park_session_starting_pointer(
                            host, &run.id, &address, term, &newest, count,
                        );
                    }
                    continue;
                }
                match standing {
                    // Said and submitted: this mail is spoken for.
                    Some(Standing::Delivered | Standing::Unsubmitted) => continue,
                    /* Pointed at this very mail already: the pump is carrying
                     * the line, and this beat reads what it has to say. A
                     * delivery that landed is spoken for; one the guard
                     * refused is written down once and offered again next
                     * beat; one that pasted and withheld its Enter is on the
                     * person's screen, which is as far as advice goes — the
                     * Enter is theirs now, and retyping the line would only
                     * stack a second copy under it. */
                    Some(Standing::Advised { history }) => {
                        match advice_standing(
                            host,
                            &run.id,
                            &address,
                            term,
                            &newest,
                            history,
                            &mut unsaid,
                        ) {
                            None => continue,
                            Some(None) => {
                                marks.remove(&key);
                            }
                            Some(Some(standing)) => {
                                marks.insert(
                                    key,
                                    Pointed {
                                        newest,
                                        term: Some(term),
                                        standing,
                                    },
                                );
                            }
                        }
                    }
                    /* Held at a wall whose own window has not run out —
                     * unless the login the pane runs as read under it since
                     * (t-123972). That is asked of the gauge's cache, never of
                     * the transcript, and the arm below looks again, once. */
                    Some(Standing::Walled { until_ms, seen, .. })
                        if now_ms < until_ms
                            && seen.is_none_or(|seen| {
                                wall_lowered_by(host, &held.usage, term, seen, now_ms).is_none()
                            }) =>
                    {
                        continue;
                    }
                    /* Held behind a person's draft while it stands (t-14585):
                     * the guard would refuse the same line on the same fact,
                     * and every refusal is a toast. Once the draft is sent or
                     * gone, the arm below offers the line again, once. */
                    Some(Standing::HeldByADraft) if host.line_holds_a_draft(term) => {
                        continue;
                    }
                    /* New mail, a new pane, nothing yet — or an advice line
                     * that no road would carry, which is the same beat over
                     * again minus the black-box line it has already earned.
                     * `Unattended` lands here too, and lands as new: a pane
                     * whose person came back, or one that ended a turn without
                     * the window ever hearing it begin one, has just become
                     * pointable — and the line it earned while nobody was
                     * there was a different line about a different failure.
                     * `Withheld` is the same beat over again too: what the
                     * guard refused clears on its own, and the guard is the
                     * door that will know. A wall whose window ran out lands
                     * here as well, to be looked at again. (A hold on the
                     * pane's own question never does: it was lifted on the
                     * way in, the moment the turn was over.) */
                    Some(
                        Standing::Unreachable
                        | Standing::Withheld
                        | Standing::HeldByADraft
                        | Standing::Unattended
                        | Standing::Seatless
                        | Standing::PaneTaken
                        | Standing::Walled { .. }
                        | Standing::Asking,
                    )
                    | None => {
                        /* Words already on their way to this pane own its
                         * line until they land (t-52566): a line typed now
                         * would queue behind them and take the line inside
                         * whatever they begin — a turn, which a pointer is
                         * never typed into. Nothing is marked; the beat after
                         * they land reads the pane afresh. */
                        if on_their_way.contains(&term) {
                            continue;
                        }
                        /* The wall's door (t-6560), asked where this pass
                         * would type a FRESH line — new mail, a pane just
                         * become pointable, a wall whose window ran out — and
                         * never on a retry of a line the guard or the roads
                         * refused, which this same look already let through:
                         * the pane's record moves only with a turn, and a
                         * turn strikes the mark out. One bounded read of the
                         * pane's transcript, never once a beat. */
                        let was_walled = match standing {
                            Some(Standing::Walled { cause, .. }) => Some(cause),
                            _ => None,
                        };
                        let fresh = matches!(
                            standing,
                            None | Some(
                                Standing::Unattended | Standing::Walled { .. } | Standing::Asking
                            )
                        );
                        if fresh
                            && let Some(wall) = host
                                .agent_of(term)
                                .and_then(|agent| host.pane_wall(term, &agent))
                                .filter(|wall| wall.stands(now_ms))
                        {
                            /* Unless the wall came down before its own window
                             * ran out (t-123972): the login the pane runs as
                             * read under it after the record was written. The
                             * pane is pointed at once, and the same wall met
                             * again after that line is held for its window. */
                            let seen = early_lift_watch(term, &wall);
                            let lowered = seen.and_then(|seen| {
                                wall_lowered_by(host, &held.usage, term, seen, now_ms)
                                    .map(|reading| (seen, reading))
                            });
                            let Some((seen, reading)) = lowered else {
                                if was_walled.is_none() {
                                    note_pointer_walled(&run.id, &address, term, &wall, now_ms);
                                }
                                marks.insert(
                                    key,
                                    Pointed {
                                        newest,
                                        term: Some(term),
                                        standing: Standing::Walled {
                                            until_ms: wall.stands_until_ms,
                                            cause: wall.cause,
                                            seen,
                                        },
                                    },
                                );
                                continue;
                            };
                            walls_lowered_early()
                                .lock()
                                .unwrap_or_else(|held| held.into_inner())
                                .insert(term, seen);
                            note_pointer_wall_came_down(&run.id, &address, term, &wall, &reading);
                        } else if let Some(cause) = was_walled {
                            note_pointer_wall_lifted(&run.id, &address, term, cause);
                        }
                        let notice = crate::orchestration_notify::has_route(term)
                            .then(|| {
                                zerocode_hookd::session_notify::PointerNotice::new(
                                    run.id.clone(),
                                    address.clone(),
                                    newest.clone(),
                                    count,
                                )
                            })
                            .flatten();
                        let text = notice.as_ref().map_or_else(
                            || zerocode_core::orchestration::pointer_text(count),
                            |notice| notice.text().to_string(),
                        );
                        pointing.push(Pointing {
                            run: run.id.clone(),
                            address: address.clone(),
                            term,
                            newest,
                            text,
                            notice,
                            history: AdviceHistory {
                                notified: marks
                                    .get(&key)
                                    .filter(|stood| stood.term == Some(term))
                                    .is_some_and(|stood| stood.standing.told_not_typed()),
                                noted: matches!(
                                    standing,
                                    Some(
                                        Standing::Unreachable
                                            | Standing::Withheld
                                            | Standing::HeldByADraft
                                    )
                                ),
                            },
                        });
                    }
                }
            }
        }
        crate::orchestration_pointer_mailbox::retain_unread(|term, run, address, newest| {
            // A term first parked during this pass has no previous pointers to retire.
            hook_mail.get(&term).is_none_or(|mail| {
                mail.iter()
                    .any(|(r, a, m)| *r == run && a == address && *m == newest)
            })
        });
    }
    // Everything below writes, and the ledger read above goes back first:
    // a chair taken again on every beat would otherwise copy it (t-81273).
    // The project reading at the end reads it again, from the next image.
    drop(rows);
    for one in continuing {
        project_scope::continue_seat(&held, &one, now_ms);
    }
    let told: std::collections::HashSet<u32> = notices.iter().map(|one| one.term).collect();
    for delivery in notices {
        tell_notice_delivery(host, delivery, now_ms);
    }
    settle_owed_notices(host, &told, now_ms);
    for told in unsaid {
        tell_unpointed(host, told);
    }
    for chair in sitting {
        let Ok((moved, _)) = held.actor.coordinator_returned(
            &chair.run,
            &chair.team,
            &chair.pane,
            chair.actor,
            now_ms,
        ) else {
            continue;
        };
        rang(moved);
        if moved {
            note_chair_sat(&chair.run, chair.leader_term);
            host.coordinator_sat(chair.leader_term);
        }
    }
    for one in following {
        let reason = format!(
            "the same conversation goes on in terminal {}; {}",
            one.leader_term,
            one.left.why()
        );
        let Ok((moved, _)) = held.actor.coordinator_followed(
            &one.run, &one.team, &one.pane, one.actor, &one.from, reason, now_ms,
        ) else {
            continue;
        };
        rang(moved);
        if moved {
            note_seat_followed(&one.run, &one.from, one.leader_term, one.left);
            host.coordinator_sat(one.leader_term);
        }
    }
    for (run, holder, term, twin) in held_chairs {
        tell_chair_held_once(&run, &holder, term, twin);
    }
    for (run, term) in awaiting_chairs {
        tell_chair_awaits_holder_once(&run, term);
    }
    for one in pointing {
        let key = (one.run, one.address);
        if one
            .notice
            .is_some_and(|notice| !crate::orchestration_notify::offer(one.term, notice).needs_pty())
        {
            continue;
        }
        /* A `cursor` composer submits what lands in it on its own, so the
         * Enter never follows — typed advice is the whole delivery there. */
        let submits_itself =
            host.agent_of(one.term).as_deref() == Some(zerocode_core::AgentKind::Cursor.slug());
        /* Through the guarded door, as one delivery. Nothing is written on
         * this beat; the receipt is read on the next ones. */
        let Some(receipt) = host.point(one.term, &one.text, !submits_itself) else {
            /* The fast road declined and the proven one refused, so this
             * pane has mail nothing told it about. Remembered as unreachable
             * — the next beat tries the same line again, and the black box
             * hears about it once. */
            if !one.history.noted {
                note_pointer_silent(&key.0, &key.1, one.term, NO_ROAD_CARRIED_IT);
            }
            pointed()
                .lock()
                .unwrap_or_else(|held| held.into_inner())
                .insert(
                    key,
                    Pointed {
                        newest: one.newest,
                        term: Some(one.term),
                        standing: Standing::Unreachable,
                    },
                );
            continue;
        };
        pointer_receipts()
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .insert(key.clone(), receipt);
        /* Read once right away: the pump has not turned yet in the real
         * window, so this is `Pending` there and the next beats read it —
         * but a host that answers on the spot (a `send-keys` dialect, a
         * test's fake) is settled on this very beat, exactly as the raw
         * road used to be. */
        let mut unsaid = Vec::new();
        let standing = match advice_standing(
            host,
            &key.0,
            &key.1,
            one.term,
            &one.newest,
            one.history,
            &mut unsaid,
        ) {
            None => Standing::Advised {
                history: one.history,
            },
            Some(None) => continue,
            Some(Some(standing)) => standing,
        };
        for told in unsaid {
            tell_unpointed(host, told);
        }
        pointed()
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .insert(
                key,
                Pointed {
                    newest: one.newest,
                    term: Some(one.term),
                    standing,
                },
            );
    }
    /* The runs made before projects were recorded are read for one
     * (t-65286), with every lock above let go: the ledger is written through
     * the actor, and the team table is taken one lookup at a time. */
    if let Ok(image) = held.actor.view() {
        let rows = cached_ledger(&held, &image);
        drop(image);
        project_scope::infer_projects(host, &held, rows, now_ms);
    }
}

/* ---- the handover walk (§2.3) ------------------------------------------ */

/// A current wall on one exact terminal incarnation. Never persisted as
/// authority: every destructive boundary asks the existing witnesses again.
pub(crate) struct HandoverWall {
    term: u32,
    capability: String,
    witness: HandoverWitness,
}

/// The two witnesses a walk re-reads before each step, for its cause: the
/// wall's (§2.2), whose numbers the receipt carries as read today, or the
/// decline's (t-6747) — which IS the plan's cause, re-proven the same at
/// every reading (`HandoverCause::is_witnessed_by`, t-7153), so nothing of
/// it travels here.
#[derive(Clone, Debug)]
pub(crate) enum HandoverWitness {
    Quota(zerocode_core::orchestration::QuotaWallWitness),
    Decline,
}

fn current_handover_wall(
    host: &dyn Host,
    plan: &zerocode_core::orchestration::HandoverPlan,
    now_ms: i64,
) -> Option<HandoverWall> {
    let held = runtime()?;
    let image = held.actor.view().ok()?;
    let rows = cached_ledger(&held, &image);
    let run = rows.run(&plan.run)?;
    if !zerocode_core::orchestration::handover_order_current(run, plan, false) {
        return None;
    }
    let worker = run.worker(&plan.worker)?;
    let model = worker.model.clone();
    drop(rows);
    let (term, capability) = {
        let teams = crate::agent_teams::teams();
        let term = teams.get(&plan.worker_team)?.term_of(&plan.worker_pane)?;
        let capability =
            crate::agent_teams::current_pane_capability(&plan.worker_team, &plan.worker_pane)?;
        (term, capability)
    };
    // A decline's pause dialog stands behind a stale `working` hook: its
    // pane is quiet by the decline's own rule (t-6747).
    let quiet = || match &plan.cause {
        zerocode_core::orchestration::HandoverCause::QuotaWall { .. } => {
            host.quiet_since(term, plan.worker_started_ms, now_ms)
        }
        zerocode_core::orchestration::HandoverCause::ClassifierDecline { .. } => host
            .decline_quiet_since(
                term,
                plan.worker_started_ms,
                now_ms,
                zerocode_core::orchestration::DECLINE_DIALOG_UNANSWERED_MS,
            ),
    };
    let since_ms = quiet()?;
    let witness = match &plan.cause {
        zerocode_core::orchestration::HandoverCause::QuotaWall { .. } => {
            let marker = host.quota_wall_marker(term, &plan.agent)?;
            let headroom = usage_headroom(&held.usage, &plan.agent, model.as_deref());
            HandoverWitness::Quota(zerocode_core::orchestration::quota_wall_witness(
                &plan.worker,
                Some(marker),
                headroom.as_ref(),
                now_ms,
            )?)
        }
        zerocode_core::orchestration::HandoverCause::ClassifierDecline { .. } => {
            let reading = host.classifier_decline_reading(term, &plan.agent)?;
            let witness = zerocode_core::orchestration::classifier_decline_witness(
                &plan.worker,
                &plan.dispatch,
                reading.screen,
                reading.record,
                since_ms,
                now_ms,
            )?;
            // The decline the plan was made on, and no other (t-7153): the
            // same record, the same routed category, never the screen alone.
            if !plan.cause.is_witnessed_by(&witness) {
                return None;
            }
            HandoverWitness::Decline
        }
    };
    // Activity and respawn may race the marker/cache reads. Ask quiet again
    // and prove both host and ledger identities after the probes return.
    quiet()?;
    let image = held.actor.view().ok()?;
    let rows = cached_ledger(&held, &image);
    if !zerocode_core::orchestration::handover_order_current(rows.run(&plan.run)?, plan, false) {
        return None;
    }
    drop(rows);
    let mut teams = crate::agent_teams::teams();
    crate::agent_teams::authorized_team_mut(
        &mut teams,
        &plan.worker_team,
        &plan.worker_pane,
        &capability,
    )
    .filter(|team| team.term_of(&plan.worker_pane) == Some(term))?;
    Some(HandoverWall {
        term,
        capability,
        witness,
    })
}

fn settle_handover_terminal(
    host: &dyn Host,
    actor: &RuntimeActor,
    decided: &Decided,
    plan: &zerocode_core::orchestration::HandoverPlan,
    term: u32,
    now_ms: i64,
) -> Result<(WorkerState, u64), RuntimeError> {
    let held = runtime().ok_or(RuntimeError::Closed)?;
    let image = actor.view()?;
    let rows = cached_ledger(&held, &image);
    let model = rows
        .run(&plan.run)
        .and_then(|run| run.worker(&plan.worker))
        .ok_or(RuntimeError::AuthorityRejected)?
        .model
        .clone();
    drop(rows);
    drop(image);
    actor.worker_terminal_settled_fenced(decided.effect.clone(), None, now_ms, |commit| {
        match &plan.cause {
            zerocode_core::orchestration::HandoverCause::QuotaWall { .. } => host
                .with_quota_wall_observation(
                    term,
                    plan.worker_started_ms,
                    &plan.agent,
                    &mut |marker| {
                        with_usage_headroom(
                            &held.usage,
                            &plan.agent,
                            model.as_deref(),
                            |headroom| {
                                // Time of use, after the actor mailbox and the
                                // witness locks.
                                let at_ms = crate::now_epoch_ms();
                                if zerocode_core::orchestration::quota_wall_witness(
                                    &plan.worker,
                                    Some(marker),
                                    headroom.as_ref(),
                                    at_ms,
                                )
                                .is_some()
                                {
                                    commit(at_ms);
                                }
                            },
                        );
                    },
                ),
            zerocode_core::orchestration::HandoverCause::ClassifierDecline { .. } => host
                .with_classifier_decline_observation(
                    term,
                    plan.worker_started_ms,
                    &plan.agent,
                    &mut |reading, since_ms| {
                        let at_ms = crate::now_epoch_ms();
                        // The last boundary re-proves the SAME decline the
                        // plan was made on (t-7153): a witness that changed
                        // — its category gone or another, another request's
                        // record, the screen alone — commits nothing, and the
                        // beat plans again from what it reads next.
                        if let Some(witness) =
                            zerocode_core::orchestration::classifier_decline_witness(
                                &plan.worker,
                                &plan.dispatch,
                                reading.screen,
                                reading.record,
                                since_ms,
                                at_ms,
                            )
                            && plan.cause.is_witnessed_by(&witness)
                        {
                            commit(at_ms);
                        }
                    },
                ),
        }
    })
}

fn handover_order_still_current(
    actor: &RuntimeActor,
    plan: &zerocode_core::orchestration::HandoverPlan,
    capability: &str,
    stopped: bool,
) -> bool {
    let Ok(image) = actor.view() else {
        return false;
    };
    let Some(held) = runtime() else {
        return false;
    };
    let rows = cached_ledger(&held, &image);
    if !rows
        .run(&plan.run)
        .is_some_and(|run| zerocode_core::orchestration::handover_order_current(run, plan, stopped))
    {
        return false;
    }
    drop(rows);
    let mut teams = crate::agent_teams::teams();
    crate::agent_teams::authorized_team_mut(&mut teams, &plan.team, &plan.pane, capability)
        .is_some()
}

/// The two things a handover does to the world, behind one door so a test
/// can stand in for either: a commit in a checkout, and a verb through the
/// ledger's one road from the coordinator's seat.
pub(crate) trait HandoverDoor {
    fn current_wall(
        &self,
        plan: &zerocode_core::orchestration::HandoverPlan,
        now_ms: i64,
    ) -> Option<HandoverWall>;

    /// Step ①: `Ok(None)` clean, `Ok(Some(sha))` committed, `Err` git's word.
    fn wip_commit(&self, checkout: &Path, message: &str) -> Result<Option<String>, String>;
    /// Between ① and ②, while the walled worker's pane still stands: its
    /// transcript's path and the bounded tail of it, for the recap the
    /// replacement is briefed with. A door that cannot see transcripts (every
    /// test door but one) answers nothing, and the walk goes on without it.
    fn predecessor_tail(
        &self,
        _plan: &zerocode_core::orchestration::HandoverPlan,
    ) -> Option<(String, Vec<String>)> {
        None
    }
    /// Steps ② and ③: one verb, presented with the seat's capability.
    fn verb(
        &self,
        team: &str,
        pane: &str,
        capability: &str,
        argv: &[String],
        now_ms: i64,
        authority: (&zerocode_core::orchestration::HandoverPlan, &HandoverWall),
    ) -> zerocode_hookd::TeamAnswer;
}

/// The production door: git in the checkout, [`run`] for the verbs.
struct LiveDoor<'a> {
    host: &'a dyn Host,
    overrides: &'a [(String, LaunchOverride)],
}

impl HandoverDoor for LiveDoor<'_> {
    fn current_wall(
        &self,
        plan: &zerocode_core::orchestration::HandoverPlan,
        now_ms: i64,
    ) -> Option<HandoverWall> {
        current_handover_wall(self.host, plan, now_ms)
    }

    fn wip_commit(&self, checkout: &Path, message: &str) -> Result<Option<String>, String> {
        crate::quota_wall::wip_commit(checkout, message)
    }

    fn predecessor_tail(
        &self,
        plan: &zerocode_core::orchestration::HandoverPlan,
    ) -> Option<(String, Vec<String>)> {
        // The worker's pane, read off the team table and the table let go
        // before the host is asked anything — the same order the stall probe
        // keeps (`index_team_seats`).
        let term = {
            let teams = crate::agent_teams::teams();
            let seats = index_team_seats(&teams);
            seats
                .get(plan.worker_team.as_str())?
                .get(plan.worker_pane.as_str())
                .copied()?
        };
        let path = self.host.provider_session(term)?.transcript_path?;
        let tail = zerocode_core::transcript::tail_lines(Path::new(&path))?;
        Some((path, tail))
    }

    fn verb(
        &self,
        team: &str,
        pane: &str,
        capability: &str,
        argv: &[String],
        now_ms: i64,
        authority: (&zerocode_core::orchestration::HandoverPlan, &HandoverWall),
    ) -> zerocode_hookd::TeamAnswer {
        run_from_seat(
            self.host,
            self.overrides.to_vec(),
            (team, pane, capability),
            argv,
            now_ms,
            Some(authority),
        )
    }
}

/// What one beat's handover walk did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Walked {
    /// No wall under a standing order, no seat to present, or a reservation
    /// the ledger refused — nothing moved.
    Nothing,
    /// Every step walked; the replacement sits.
    Done {
        handover: String,
        replacement: String,
    },
    /// A step refused; the receipt says which and why.
    Failed { handover: String, at: String },
}

/// The beat's half: plan from a snapshot, then walk one handover.
///
/// One per beat, for the standing order's O(N²) reason and one more: a walk
/// is a commit and two verbs, and the second wall can wait a second. The
/// seat is the run's live coordinator seat, presented like the standing
/// order presents its own (`beat`); a seat whose capability is gone is a
/// pane that is gone, and nothing walks until somebody sits.
fn walk_handovers(host: &dyn Host, overrides: &[(String, LaunchOverride)], now_ms: i64) -> Walked {
    let Some(held) = runtime() else {
        return Walked::Nothing;
    };
    let Ok(image) = held.actor.view() else {
        return Walked::Nothing;
    };
    let rows = cached_ledger(&held, &image);
    let mut candidates = Vec::new();
    for run in rows.runs() {
        let _ = zerocode_core::orchestration::next_handover_witnessed(run, now_ms, |plan| {
            candidates.push(plan.clone());
            false
        });
    }
    drop(rows);
    let Some(plan) = candidates
        .into_iter()
        .find(|plan| current_handover_wall(host, plan, now_ms).is_some())
    else {
        return Walked::Nothing;
    };
    let Some(capability) = crate::agent_teams::current_pane_capability(&plan.team, &plan.pane)
    else {
        return Walked::Nothing;
    };
    let door = LiveDoor { host, overrides };
    walk_handover(&held.actor, &door, &plan, &capability, now_ms)
}

/// Where a handed-over worker left off: the recap its transcript's tail makes
/// and, beside it, the kept sections of the newest compaction summary its CLI
/// wrote ([`zerocode_core::transcript::latest_compact_summary`]) — the
/// decisions and the approaches already ruled out, which last words cannot
/// carry. Read while the pane still stands, by both roads that hand work over
/// (the beat's walk and the person's press on the wall chip).
pub(crate) fn predecessor_recap(
    transcript: &str,
    tail: &[String],
) -> Option<zerocode_core::orchestration::HandoverRecap> {
    let summary =
        zerocode_core::transcript::latest_compact_summary(std::path::Path::new(transcript));
    zerocode_core::orchestration::handover_recap_with_summary(transcript, tail, summary)
}

/// Walk one handover: reserve → ① WIP commit → ② `worker-stop` → ③
/// `worker-start --retry-of … --inherit-checkout` → settle (§2.3).
///
/// The order is structural, not stylistic: `--retry-of` follows an ENDED
/// attempt only, so the stop comes before the start, and the tree is
/// committed before the worker whose tree it is has its pane closed. Every
/// step lands on the receipt as it happens, so a window that dies between
/// two of them leaves a row that says so; a refused step ends the walk and
/// settles the receipt `failed` — the coordinator reads what stopped it. The
/// two verbs are argv through [`HandoverDoor::verb`] and nothing else: no
/// second ledger API, the same names a person would type, each with its own
/// `--retry-request` so a walk asked twice is answered once.
pub(crate) fn walk_handover(
    actor: &RuntimeActor,
    door: &dyn HandoverDoor,
    plan: &zerocode_core::orchestration::HandoverPlan,
    capability: &str,
    now_ms: i64,
) -> Walked {
    use zerocode_core::orchestration::{HANDOVER_STEPS, HandoverStep, Text, handover_paragraph};
    let began = std::time::Instant::now();
    let current_time =
        || now_ms.saturating_add(i64::try_from(began.elapsed().as_millis()).unwrap_or(i64::MAX));
    let Some(wall) = door.current_wall(plan, current_time()) else {
        return Walked::Nothing;
    };
    if !handover_order_still_current(actor, plan, capability, false) {
        return Walked::Nothing;
    }
    // Receipt/briefing describe today's witness, while the retained mail is
    // left exactly as it was. The declaration and seats remain unchanged.
    let mut current = plan.clone();
    match &wall.witness {
        HandoverWitness::Quota(witness) => {
            current.cause = zerocode_core::orchestration::HandoverCause::QuotaWall {
                provider: witness.headroom.provider.clone(),
                used_percent: witness.headroom.used_percent,
                resets_at_ms: witness.headroom.resets_at_ms,
            };
        }
        // A decline's witness is the plan's own or the wall above answered
        // nothing (`HandoverCause::is_witnessed_by`, t-7153): the same
        // record in the same routed category, so the cause stands as read.
        HandoverWitness::Decline => {}
    }
    let plan = &current;
    // The reservation: refused, nothing moved and the next beat plans again.
    let Ok((Some(handover), _)) = actor.handover_begin(plan.clone(), now_ms) else {
        return Walked::Nothing;
    };
    let step = |name: &str, ok: bool, detail: String| {
        let _ = actor.handover_step(
            plan.run.clone(),
            handover.clone(),
            HandoverStep {
                name: name.to_string(),
                ok,
                detail: Text::from(detail),
            },
            now_ms,
        );
    };
    let failed = |at: &str| {
        let _ = actor.handover_settle(plan.run.clone(), handover.clone(), None, now_ms);
        Walked::Failed {
            handover: handover.clone(),
            at: at.to_string(),
        }
    };
    let [wip, stop, start] = HANDOVER_STEPS;
    let authorized = || {
        door.current_wall(plan, current_time())
            .is_some_and(|current| {
                current.term == wall.term && current.capability == wall.capability
            })
            && handover_order_still_current(actor, plan, capability, false)
    };
    let revoked = |at: &str| {
        step(
            at,
            false,
            "current handover order, seat, or witness changed".into(),
        );
        let _ = actor.handover_revoke(plan.run.clone(), handover.clone(), current_time());
        Walked::Failed {
            handover: handover.clone(),
            at: at.into(),
        }
    };
    if !authorized() {
        return revoked(wip);
    }
    // ① The tree, before the worker whose tree it is loses its pane.
    let wip_sha = if plan.wip_commit {
        let message = crate::quota_wall::wip_message(
            &plan.worker,
            &plan.cause,
            crate::automation_runtime::local_offset_secs(),
        );
        match door.wip_commit(Path::new(&plan.checkout), &message) {
            Ok(Some(sha)) => {
                step(wip, true, format!("committed {sha} in {}", plan.checkout));
                Some(sha)
            }
            Ok(None) => {
                step(wip, true, "skipped: the checkout was clean".to_string());
                None
            }
            Err(why) => {
                step(wip, false, why);
                return failed(wip);
            }
        }
    } else {
        step(
            wip,
            true,
            "skipped: not asked (handover-policy --wip-commit arms it); the tree is left as \
             it is"
                .to_string(),
        );
        None
    };
    // Where it left off, read while its pane still stands: ② closes the pane
    // and, with it, the window's record of which transcript was its own.
    let recap = door
        .predecessor_tail(plan)
        .and_then(|(transcript, tail)| predecessor_recap(&transcript, &tail));
    if !authorized() {
        return revoked(stop);
    }
    // ② The attempt ends — now `--retry-of` will take it.
    let stopped = door.verb(
        &plan.team,
        &plan.pane,
        capability,
        &handover_stop_argv(&plan.worker, plan.cause.reason(), &plan.dispatch),
        current_time(),
        (plan, &wall),
    );
    if stopped.exit_code != 0 {
        if actor.view().ok().is_some_and(|image| {
            image
                .ledger()
                .runs()
                .iter()
                .filter_map(|run| run.dispatch(&plan.dispatch))
                .any(|dispatch| dispatch.ended_ms.is_none())
        }) {
            return revoked(stop);
        }
        step(stop, false, first_line(&stopped.stderr));
        return failed(stop);
    }
    step(
        stop,
        true,
        format!("dispatch {} ended; the pane was closed", plan.dispatch),
    );
    // ③ The replacement, in the same checkout, linked to the ended attempt,
    // briefed as a continuation.
    let argv = handover_start_argv(
        &plan.to,
        &plan.task,
        &plan.dispatch,
        format!(
            "{}{}",
            handover_paragraph(plan, wip_sha.as_deref(), recap.as_ref(), now_ms),
            plan.spec.as_str()
        ),
    );
    if !handover_order_still_current(actor, plan, capability, true) {
        step(
            start,
            false,
            "handover order or coordinator changed after stop; task remains ready".into(),
        );
        return failed(start);
    }
    let started = door.verb(
        &plan.team,
        &plan.pane,
        capability,
        &argv,
        current_time(),
        (plan, &wall),
    );
    if started.exit_code != 0 {
        step(start, false, first_line(&started.stderr));
        return failed(start);
    }
    let said: serde_json::Value = serde_json::from_str(&started.stdout).unwrap_or_default();
    let replacement = said["workerId"].as_str().unwrap_or_default().to_string();
    let dispatch = said["dispatchId"].as_str().unwrap_or_default().to_string();
    if replacement.is_empty() || dispatch.is_empty() {
        step(
            start,
            false,
            "the ledger answered without a worker id".to_string(),
        );
        return failed(start);
    }
    step(
        start,
        true,
        format!("{replacement} on {dispatch} in {}", plan.checkout),
    );
    let _ = actor.handover_settle(
        plan.run.clone(),
        handover.clone(),
        Some((replacement.clone(), dispatch)),
        now_ms,
    );
    Walked::Done {
        handover,
        replacement,
    }
}

/// The first line of a verb's refusal — the sentence, not the usage after it.
fn first_line(said: &str) -> String {
    said.lines().next().unwrap_or_default().to_string()
}

/// Step ②'s argv (§2.3): the attempt's stop, with its cause's own reason word
/// and the request name that answers a stop asked twice once. One builder for
/// the beat's walk and for a person's press on a quota-wall chip (t-39771), so
/// the two cannot come to name one attempt's stop apart.
pub(crate) fn handover_stop_argv(worker: &str, reason: &str, dispatch: &str) -> Vec<String> {
    vec![
        "worker-stop".to_string(),
        "--worker".to_string(),
        worker.to_string(),
        "--reason".to_string(),
        reason.to_string(),
        "--retry-request".to_string(),
        format!("handover-{dispatch}-stop"),
    ]
}

/// Step ③'s argv (§2.3): `to` on the task, in the ended attempt's checkout,
/// linked to it and briefed with `prompt` — under the request name that
/// answers a start asked twice once, for the walk and for a press alike.
pub(crate) fn handover_start_argv(
    to: &zerocode_core::orchestration::Pinned,
    task: &str,
    dispatch: &str,
    prompt: String,
) -> Vec<String> {
    let mut argv = vec![
        "worker-start".to_string(),
        "--agent".to_string(),
        to.agent.clone(),
    ];
    if let Some(model) = to.model.as_ref() {
        argv.push("--model".to_string());
        argv.push(model.clone());
        if let Some(effort) = to.effort.as_ref() {
            argv.push("--effort".to_string());
            argv.push(effort.clone());
        }
    }
    argv.extend([
        "--task".to_string(),
        task.to_string(),
        "--retry-of".to_string(),
        dispatch.to_string(),
        "--inherit-checkout".to_string(),
        "--retry-request".to_string(),
        format!("handover-{dispatch}-start"),
        "--prompt".to_string(),
        prompt,
    ]);
    argv
}

/// The seat a run's coordinator holds, as a verb presents it to [`run`]:
/// `(since, team, pane, capability)` — or `None` for a run whose chair is empty
/// or proven gone (`vacated_ms`: a chair, not a caller), or whose leader pane
/// this window cannot sign for.
fn presentable_seat(
    run: &zerocode_core::orchestration::Run,
) -> Option<(i64, String, String, String)> {
    let held_seat = run
        .coordinator
        .as_ref()
        .filter(|one| one.vacated_ms.is_none())?;
    let (team, pane) = held_seat.seat.split_once('/')?;
    let capability = crate::agent_teams::current_pane_capability(team, pane)?;
    Some((
        held_seat.since_ms,
        team.to_string(),
        pane.to_string(),
        capability,
    ))
}

/// What the gate ends a worker for (t-26583): whose attempt, which task, and why.
struct GateStop<'a> {
    run: &'a str,
    worker: &'a str,
    dispatch: &'a str,
    task: &'a str,
    why: &'a str,
}

/// Ends a worker the gate judged past its budget, through the same seat and the
/// same verb a coordinator ends one with, and puts a decision gate in front of
/// the task — so the next summons is somebody's answer and not a loop (the
/// task is `blocked` until the gate is answered, and `run-auto` does not take a
/// blocked task). The verb names the attempt, so a worker that has since moved
/// on to another is not the one ended.
fn stop_worker_for_gate(
    host: &dyn Host,
    overrides: &[(String, LaunchOverride)],
    stop: &GateStop<'_>,
    now_ms: i64,
) -> Result<(), String> {
    let held = runtime().ok_or_else(|| "the runtime never started".to_string())?;
    let image = held
        .actor
        .view()
        .map_err(|_| "the ledger could not be read".to_string())?;
    let rows = cached_ledger(&held, &image);
    let (_, team, pane, capability) = rows
        .run(stop.run)
        .and_then(presentable_seat)
        .ok_or_else(|| "no seated coordinator of that run sits in this window".to_string())?;
    drop(rows);
    let word = |text: &str| text.to_string();
    let stopped = run(
        host,
        overrides.to_vec(),
        &team,
        &pane,
        &capability,
        &[
            word("worker-stop"),
            word("--worker"),
            word(stop.worker),
            word("--dispatch"),
            word(stop.dispatch),
            word("--reason"),
            word(stop.why),
            word("--retry-request"),
            format!("gate-stop-{}", stop.dispatch),
        ],
        now_ms,
    );
    if stopped.exit_code != 0 {
        return Err(stopped
            .stderr
            .lines()
            .next()
            .unwrap_or_default()
            .to_string());
    }
    let question = format!(
        "The window's gate ended this attempt ({}). Raise the budget in the window's settings \
         and answer this to go on, or close the task.",
        stop.why
    );
    // The worker is already ended; a gate the ledger refuses leaves the task
    // `ready`, which is the coordinator's to read in the notice that follows.
    let _ = run(
        host,
        overrides.to_vec(),
        &team,
        &pane,
        &capability,
        &[
            word("gate-create"),
            word("--task"),
            word(stop.task),
            word("--question"),
            question,
            word("--retry-request"),
            format!("gate-ask-{}", stop.dispatch),
        ],
        now_ms,
    );
    Ok(())
}

/// The crash that becomes a task, walked down the ledger's one door
/// (t-3014 §2.4).
///
/// The same road the standing-order beat takes for `worker-start`, for the
/// same reason (`agent_teams.rs:293`): the window has no request behind it,
/// so it reads a seat's own capability and presents it like anybody else.
/// The seat is a coordinator's — the leader pane of a team standing in this
/// window that holds a run's seat — because `task-create` lands in the run
/// its caller is standing in, and a task nobody is coordinating is a row
/// nobody reads. Nothing here reaches past `run`: the argv is the whole of
/// what this function knows how to say to the ledger.
///
/// `Nothing` when no incident wants filing — none shown, a kill, already
/// stamped, stale; the item is the report id, which is also the request
/// name, and `triaged.json` beside the report is the stamp.
pub(crate) fn file_crash_task(
    host: &dyn Host,
    overrides: &[(String, LaunchOverride)],
    local_data_root: &Path,
    now_ms: i64,
) -> Triage {
    let Some(pending) = crate::crash::pending_triage(local_data_root, now_ms.max(0) as u64) else {
        return Triage::Nothing;
    };
    let answered = file_task_through_seat(host, overrides, &pending.argv, now_ms);
    crate::seat_triage::triage(pending.report, answered, |report, task| {
        crate::crash::note_triaged(local_data_root, report, task)
    })
}

/// Why a task could not be filed through the seat — sorted by what the
/// caller should do: wait a beat, give up for this boot, or count a refusal
/// (`seat_triage` does each).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SeatFiling {
    Waiting(String),
    Unavailable(String),
    Refused(String),
}

/// File a `task-create` through the newest seated coordinator whose leader
/// pane this window can sign for (the one argv door), and answer the task
/// id the ledger gave. The crash, QA and scoreboard roads all file here.
pub(crate) fn file_task_through_seat(
    host: &dyn Host,
    overrides: &[(String, LaunchOverride)],
    argv: &[String],
    now_ms: i64,
) -> Result<String, SeatFiling> {
    if let Some(why) = unavailable() {
        return Err(SeatFiling::Unavailable(why));
    }
    let Some(held) = runtime() else {
        return Err(SeatFiling::Unavailable(
            "the runtime never started".to_string(),
        ));
    };
    let Ok(image) = held.actor.view() else {
        return Err(SeatFiling::Waiting(
            "the ledger could not be read".to_string(),
        ));
    };
    let rows = cached_ledger(&held, &image);
    // The newest seated coordinator whose leader pane this window can sign
    // for.
    let mut seat: Option<(i64, String, String, String)> = None;
    for run in rows.runs() {
        let Some(found) = presentable_seat(run) else {
            continue;
        };
        if seat.as_ref().is_none_or(|(since, ..)| found.0 > *since) {
            seat = Some(found);
        }
    }
    drop(rows);
    let Some((_, team, pane, capability)) = seat else {
        return Err(SeatFiling::Waiting(
            "no seated coordinator in this window yet".to_string(),
        ));
    };
    let answered = run(
        host,
        overrides.to_vec(),
        &team,
        &pane,
        &capability,
        argv,
        now_ms,
    );
    if answered.exit_code != 0 {
        return Err(SeatFiling::Refused(
            answered
                .stderr
                .lines()
                .next()
                .unwrap_or_default()
                .to_string(),
        ));
    }
    serde_json::from_str::<serde_json::Value>(&answered.stdout)
        .ok()
        .and_then(|answer| answer["taskId"].as_str().map(str::to_string))
        .ok_or_else(|| SeatFiling::Refused("the ledger answered without a task id".to_string()))
}

/// The newest task still open — not final either way — whose name carries
/// `needle`, read off this window's own ledger view; `None` when there is
/// none, or no ledger to ask. The scoreboard inbox asks before it files, so a
/// regression that stays is the task already open for it (whichever road
/// filed that one), not a new task every refile window.
pub(crate) fn open_task_titled(needle: &str) -> Option<String> {
    if unavailable().is_some() {
        return None;
    }
    let held = runtime()?;
    let image = held.actor.view().ok()?;
    let ledger = cached_ledger(&held, &image);
    open_task_titled_in(&ledger, needle)
}

fn open_task_titled_in(ledger: &Ledger, needle: &str) -> Option<String> {
    ledger
        .runs()
        .iter()
        .flat_map(|run| run.tasks.iter())
        .filter(|task| !task.status.is_final() && task.display_name().contains(needle))
        .max_by_key(|task| task.created_ms)
        .map(|task| task.id.clone())
}

/// What the beat calls its own request.
///
/// One function so a test can hold it to the property that matters: the SAME
/// string for the same summoning, a different one for the next attempt. A beat
/// has no agent to choose a name for it, and a name that changed between the
/// first try and the retry would be no name at all — the retry would cut a
/// second pane for work already being done.
fn beat_request_name(one: &zerocode_core::orchestration::Dispatchable) -> String {
    format!("beat-{}-{}", one.task, one.attempt)
}

/// One beat, with the door already held.
fn beat(host: &dyn Host, overrides: &[(String, LaunchOverride)], now_ms: i64) -> usize {
    #[cfg(test)]
    tests::a_beat_has_begun();
    // The plans are taken from a snapshot and carried out against the doors:
    // the image is the actor's answer at one revision, and a dispatch that
    // goes stale between this look and the verb below earns the verb's own
    // refusal, which is the correct answer to a beat planned against a world
    // that moved. The rebuild is a validation walk over rows this window's
    // own actor wrote — a snapshot's cost, paid once per beat, not per verb.
    let Some(held) = runtime() else {
        return 0;
    };
    let actor = &held.actor;
    let Ok(image) = actor.view() else {
        return 0;
    };
    note_first_write(&image);
    let rows = cached_ledger(&held, &image);
    let planned: Vec<zerocode_core::orchestration::Dispatchable> = rows
        .runs()
        .iter()
        .filter_map(zerocode_core::orchestration::next_dispatch)
        .collect();
    let mut summoned = 0;
    for one in planned {
        // The verb, built element by element rather than as a line: a task's
        // spec is a sentence, and a line split on whitespace would hand the
        // worker the first word of its own instructions.
        // The beat's own name for this summoning. It has no agent to choose
        // one for it, and the road now requires a name from everything that
        // changes the ledger — for the beat above all, because a beat whose
        // save failed comes back on the very next tick and would otherwise cut
        // a SECOND pane for work already being done. Task plus attempt is the
        // same string for the same summoning and a different one for the next.
        let named = beat_request_name(&one);
        // A worktree of its own: the beat summons a worker to do the task,
        // and a summons that says no placement is refused while another
        // agent works in the seat's checkout (t-133029) — the seat's own
        // chair, for one.
        let argv = vec![
            "worker-start".to_string(),
            "--agent".to_string(),
            one.agent.clone(),
            "--task".to_string(),
            one.task.clone(),
            "--worktree".to_string(),
            "--retry-request".to_string(),
            named,
            "--prompt".to_string(),
            one.spec.as_str().to_string(),
        ];
        // The beat has no request behind it, so it reads the seat's own
        // capability and presents it like anybody else. Cloned, with the token
        // guard given back before `run` takes the team table — the other order
        // is the deadlock `forget_term` would win. A seat whose capability is
        // gone is a pane that is gone: nothing is summoned. And a capability
        // that rotates between here and there earns a refusal inside `run`,
        // which is the correct answer to a beat planned against a pane that has
        // since been respawned.
        let Some(capability) = crate::agent_teams::current_pane_capability(&one.team, &one.pane)
        else {
            continue;
        };
        // The identity is not the beat's business: it goes down the same road
        // a typed verb does, and that road asks the host under its own guard.
        // A seat whose agent has not reported yet is refused there, which is
        // the same answer a coordinator would get.
        let answered = run(
            host,
            overrides.to_vec(),
            &one.team,
            &one.pane,
            &capability,
            &argv,
            now_ms,
        );
        if answered.exit_code == 0 {
            summoned += 1;
        }
        // A refusal is left where it fell. There is nobody to hand it to — the
        // coordinator did not ask for this one — and the ledger has already
        // written down whatever it decided. The next beat asks again, and the
        // three-attempt circuit is what stops that being forever.
    }
    summoned
}

/* `seat_of` used to live here, and it is gone rather than merely unused.
 *
 * It answered "which team's pane is this terminal" by taking the team table,
 * reading one row out of it, and GIVING IT BACK — so every caller settled
 * against a seat it no longer held. That is the gap a `respawn-pane` fits in,
 * and both callers now read the seat under a guard they keep through the write.
 * Left as a helper it is a ready-made way to reintroduce the bug in the next
 * road that needs a seat.
 */

/// Whether this command line is the ledger's to answer.
///
/// Asked of the verb table itself rather than of a second list kept in step
/// with it: a verb added to [`VERBS`] is answerable the moment it is added, and
/// one that was only added to a private list here would be advertised by `help`
/// and refused by the door.
///
/// The two vocabularies cannot collide. tmux's verbs are hyphenated around a
/// noun it owns (`split-window`, `capture-pane`, `send-keys`); the ledger's are
/// hyphenated around nouns tmux has never heard of (`run-`, `task-`,
/// `worker-`). The one bare word each has — `send` here, `send-keys` there — is
/// not the same word.
pub fn speaks_here(argv: &[String]) -> bool {
    argv.first()
        .is_some_and(|verb| VERBS.iter().any(|(name, _, _)| name == verb))
}

/// Builds a worker's command line out of the agent catalog.
///
/// Constructed with the person's own launch overrides rather than reading the
/// defaults, and that is a decision worth naming: [`launch_plan`] with no
/// override hands back the measured YOLO arguments, so a catalog built without
/// them would give every coordinator-summoned worker
/// `--dangerously-skip-permissions` — a permission answer nobody was asked for,
/// arrived at by omission. A worker gets exactly what a launch from the window
/// would give the same agent.
pub struct Catalog {
    overrides: Vec<(String, LaunchOverride)>,
    /// Where each conversation's launch limits are kept, when this catalog
    /// resumes for a window that keeps them (t-112277); `None` resumes with
    /// none, as before.
    limits_root: Option<PathBuf>,
}

impl Catalog {
    pub fn new(overrides: Vec<(String, LaunchOverride)>) -> Self {
        Self {
            overrides,
            limits_root: None,
        }
    }

    /// This catalog, giving a resumed conversation back the tool limits its
    /// launch put on it, as the window's record under `root` keeps them —
    /// the ledger's reseat and a door's wake give back the same.
    #[must_use]
    pub fn keeping_limits_in(mut self, root: &Path) -> Self {
        self.limits_root = Some(root.to_path_buf());
        self
    }

    fn override_for(&self, agent: &str) -> Option<&LaunchOverride> {
        self.overrides
            .iter()
            .find(|(id, _)| id == agent)
            .map(|(_, held)| held)
    }
}

impl Launcher for Catalog {
    fn command_for(&self, agent: &str, prompt: &str, tuning: &[String]) -> Result<String, String> {
        let Some(spec) = agent_spec(agent) else {
            return Err(format!("no agent is called {agent}"));
        };
        if !spec.runs_on(std::env::consts::OS) {
            return Err(format!("{agent} does not run on {}", std::env::consts::OS));
        }
        let mut words: Vec<String> = spec.launch_argv().map(str::to_string).collect();
        // A summons is a new conversation whatever the launch args saved
        // (t-68069): a saved `--continue` started a worker on the newest
        // conversation of a folder a neighbour was writing.
        let saved = launch_plan(agent, self.override_for(agent)).args;
        words.extend(
            spec.capabilities()
                .resume
                .launch_args_without_selectors(&saved),
        );
        // The ledger's launch tuning — `--model`, and effort where the agent
        // takes one — rides after the launch flags and BEFORE the prompt:
        // past the separator it would be part of the instruction, and an
        // agent would read its own model id as work.
        // The agent's own default model stays off a line whose saved
        // arguments already chose a model or an effort (t-148144).
        words.extend(zerocode_core::orchestration::tuning_after_saved_args(
            agent, &saved, tuning,
        ));
        match prompt_injection(spec, prompt) {
            Some(Injected::Argv(said)) => words.extend(said),
            // The typed road needs the readiness machine, which belongs to the
            // launcher and is not on this road yet. Refused rather than
            // silently dropped: a worker started without the instruction it was
            // summoned for would sit at an empty composer looking exactly like
            // a worker that is thinking.
            Some(Injected::AfterStart(_)) => {
                return Err(format!(
                    "{agent} takes its prompt after it starts — start it bare and speak to it"
                ));
            }
            None => {}
        }
        // This line is parsed back into argv by the native PTY launcher, not
        // by a POSIX shell. The codec has to be that parser's exact inverse:
        // `resume_word` is shell quoting and its apostrophe escape was split
        // into many Claude positional arguments on this road.
        Ok(join_command_line(&words))
    }

    fn command_for_resume(
        &self,
        agent: &str,
        session: &zerocode_core::ProviderSession,
        nudge: &str,
        tuning: &[String],
    ) -> Result<String, String> {
        let Some(spec) = agent_spec(agent) else {
            return Err(format!("no agent is called {agent}"));
        };
        if !spec.runs_on(std::env::consts::OS) {
            return Err(format!("{agent} does not run on {}", std::env::consts::OS));
        }
        let limits = match &self.limits_root {
            Some(root) => crate::conversation_limits::resume_words(root, agent, session)?,
            None => Vec::new(),
        };
        let command = crate::cmd::board::resume_command(
            agent,
            session,
            (!nudge.is_empty()).then_some(nudge),
            tuning,
            &limits,
            self.override_for(agent),
        )?;
        Ok(join_command_line(&command.argv))
    }

    /// What this machine has, measured against the PATH a worker would be
    /// LAUNCHED with.
    ///
    /// That is the whole point of taking the hydrated shell PATH here:
    /// `hooks::pty_env` hands the child `shell_path::hydrated()` — or the
    /// process's own when hydration has not landed — so this answer and the
    /// launch resolve the same binary against the same list. Measuring some
    /// other PATH would answer honestly about a machine nobody is going to
    /// launch on.
    ///
    /// `hydrated`, never `hydrate`: this runs inside the ledger actor, which
    /// holds the ledger while it plans, and hydration spawns a login shell
    /// with a five-second ceiling. A verb that answers late is a verb that
    /// blocks every other verb, so the un-hydrated case falls back to the
    /// process PATH exactly as a launch before hydration does. The window's
    /// own picker asks `detected_agents`, which MAY wait — that is a person
    /// pressing a button, not a verb holding a lock.
    fn presence(&self) -> Option<Vec<zerocode_core::AgentPresence>> {
        machine_presence()
    }

    /// The same peek [`LiveCatalog`] takes: one snapshot, whichever launcher
    /// answers the verb.
    fn readiness(&self, agent: &str) -> Option<zerocode_core::readiness::AgentReadinessSnapshot> {
        crate::readiness_runtime::observe(agent)
    }

    /// What the agent's models were last read as (t-124593): its own CLI's
    /// list or zo's catalog, from the lineup the summons reads — peeked,
    /// never asked here; an old read sends one more for the next reader.
    fn model_list(&self, agent: &str) -> Option<zerocode_core::cli_models::Snapshot> {
        crate::summon_lineup::models_of(agent)
    }
}

/// The measurement behind [`Launcher::presence`], as a free function because
/// two launchers answer with it and neither of them varies it: launch
/// overrides change how an agent is STARTED, never whether it is here.
///
/// `None` — nobody looked — is reachable: a process with no `PATH` at all and
/// no hydrated answer has nothing to resolve a name against, and saying "not
/// installed" for all thirty-six would be an invention.
fn machine_presence() -> Option<Vec<zerocode_core::AgentPresence>> {
    let path = crate::shell_path::launch_path()?;
    Some(zerocode_core::agent_presence(
        Some(path.as_os_str()),
        std::env::consts::OS,
    ))
}

/// Carry out one ledger verb, and say what the shim should print.
///
/// The shape [`crate::agent_teams::run`] already has, for the same reason: an
/// agent is blocked on the answer, and what it reads decides whether it
/// believes a worker started.
///
/// Both locks are held across the plan AND the write-down, and dropped before
/// anything that could reach back into them. That is not caution, it is a
/// measured bug: a close called under the team lock walks
/// `forget_term_state → forget_term`, which takes that same `Mutex`, and froze
/// the whole window once (live report 2026-08-17).
pub fn run(
    host: &dyn Host,
    overrides: Vec<(String, LaunchOverride)>,
    team_id: &str,
    pane: &str,
    pane_token: &str,
    argv: &[String],
    now_ms: i64,
) -> zerocode_hookd::TeamAnswer {
    run_from_seat(
        host,
        overrides,
        (team_id, pane, pane_token),
        argv,
        now_ms,
        None,
    )
}

fn run_from_seat(
    host: &dyn Host,
    overrides: Vec<(String, LaunchOverride)>,
    seat: (&str, &str, &str),
    argv: &[String],
    now_ms: i64,
    authority: Option<(&zerocode_core::orchestration::HandoverPlan, &HandoverWall)>,
) -> zerocode_hookd::TeamAnswer {
    let answered = run_seated(host, overrides, seat, argv, now_ms, authority, None);
    /* One door out for the one verb whose failures are structured.
     *
     * A refusal can be written in five places before this — the window being
     * down, the capability, the actor, the plan, the carrying of the effect —
     * and all but the last speak the sentence every other verb speaks. Asking
     * each of them to know which verb they are refusing would be five copies
     * of one exception; this is the single place that knows it. */
    match argv.first().map(String::as_str) {
        Some(zerocode_core::orchestration::WORKTREE_EVIDENCE_VERB) => {
            crate::worktree_evidence_runtime::structured_refusal(answered)
        }
        _ => answered,
    }
}

/// The receipt files a `worker_done` names, read here so the ledger judges what
/// was read and not what the worker says it holds (t-26587). A receipt that is
/// not a plain file (missing, a link, a folder) or does not read as text is left
/// out, and the ledger refuses a report that names it.
fn read_receipts(argv: &[String]) -> zerocode_core::orchestration::evidence::ReceiptFiles {
    let mut files = zerocode_core::orchestration::evidence::ReceiptFiles::default();
    if !crate::agent_tools_runtime::is_worker_done(argv) {
        return files;
    }
    let payload =
        crate::agent_tools_runtime::orchestration_arg(argv, "--payload").unwrap_or_default();
    for path in zerocode_core::orchestration::evidence::receipts_named(payload) {
        if let Some(text) = read_receipt_text(&path) {
            files.insert(path, text);
        }
    }
    files
}

/// What git says about the commits a coordinator's `hand-in` or `task-backfill` names (t-78075),
/// read here, outside the ledger, so the ledger judges what git said and never runs it.
///
/// The checkout asked is `--checkout` when the verb names one, else the project the caller's
/// pane works in. A backfill's commits are the ones its run's results name, read off the ledger
/// as it stands; the plan reads the same rows again and judges only commits asked about here.
/// `Ok(None)` for every other verb, and when there is no checkout to ask in.
///
/// What would reach git as it was typed is refused here, before git is asked: a value that starts
/// with `-` (git could read it as an option), a `--head` that names no commit, and a `--checkout`
/// that is not an absolute path (it would be found from the window's own folder, not the
/// caller's).
fn read_commits(
    argv: &[String],
    root: Option<&str>,
    (team, pane): (&str, &str),
    caller: Option<&str>,
) -> Result<Option<zerocode_core::orchestration::coordinator_take::CommitsSeen>, String> {
    use zerocode_core::orchestration::commit_named;
    use zerocode_core::orchestration::coordinator_take::{
        BACKFILL_VERB, DEFAULT_BASE, HAND_IN_VERB, RELEASE_REMOTE_FLAG, RELEASE_TAGS,
        backfill_commits, backfill_heads,
    };
    let arg = |flag| crate::agent_tools_runtime::orchestration_arg(argv, flag);
    if argv.first().map(String::as_str) == Some(TASK_UPDATE_VERB) {
        return Ok(read_rebase(arg("--result"), arg("--source"), root));
    }
    let Some(verb) = argv
        .first()
        .map(String::as_str)
        .filter(|verb| *verb == HAND_IN_VERB || *verb == BACKFILL_VERB)
    else {
        return Ok(None);
    };
    for flag in ["--head", "--base", "--tags", RELEASE_REMOTE_FLAG] {
        if let Some(value) = arg(flag).filter(|value| value.trim_start().starts_with('-')) {
            return Err(format!(
                "{flag} {value:?} starts with '-', which git would read as an option — name a ref"
            ));
        }
    }
    let checkout = arg("--checkout");
    if let Some(path) = checkout.filter(|path| !std::path::Path::new(path).is_absolute()) {
        return Err(format!(
            "--checkout names a checkout by its absolute path, and {path:?} is not one"
        ));
    }
    let Some(repo) = checkout.or(root).map(std::path::PathBuf::from) else {
        return Ok(None);
    };
    if verb == HAND_IN_VERB {
        let Some(named) = arg("--head") else {
            return Ok(None);
        };
        let head = commit_named(named).ok_or_else(|| {
            format!("--head names a commit, seven hex digits or more, and {named:?} is not one")
        })?;
        return Ok(Some(crate::commit_witness::see(
            &repo,
            &[head],
            arg("--base"),
            None,
            None,
        )));
    }
    let named = || {
        let run_id = arg("--run")
            .map(str::to_string)
            .or_else(|| bound_run(team, pane, caller))?;
        let held = runtime()?;
        let image = held.actor.view().ok()?;
        let ledger = cached_ledger(&held, &image);
        let run = ledger.run(&run_id)?;
        Some((backfill_commits(run), backfill_heads(run)))
    };
    Ok(named().map(|(commits, heads)| {
        let base = arg("--base").unwrap_or(DEFAULT_BASE);
        let tags = arg("--tags").unwrap_or(RELEASE_TAGS);
        // Where releases are published, as the caller names it — no default (t-119569).
        let release = arg(RELEASE_REMOTE_FLAG);
        let mut seen = crate::commit_witness::see(&repo, &commits, Some(base), Some(tags), release);
        // And the range each verified review read (t-119569): what its landing is proven by.
        crate::commit_witness::see_ranges(&mut seen, &repo, &heads, base, tags, release);
        seen
    }))
}

/// The verb a coordinator writes a review with.
const TASK_UPDATE_VERB: &str = "task-update";

/// What the tested head and the source a `task-update` names each change, when its result's
/// `testedHead` and its `--source` are two commits (t-97078) — read in the project the caller's
/// pane works in, so the ledger can take a source that is the tested head rebased. `None` when
/// they are one commit, when either is not a commit's name, and when there is no project to ask.
fn read_rebase(
    result: Option<&str>,
    source: Option<&str>,
    root: Option<&str>,
) -> Option<zerocode_core::orchestration::coordinator_take::CommitsSeen> {
    use zerocode_core::orchestration::commit_named;
    let tested = serde_json::from_str::<serde_json::Value>(result?).ok()?["testedHead"]
        .as_str()
        .and_then(commit_named)?;
    let source = commit_named(source?)?;
    if tested.eq_ignore_ascii_case(&source) {
        return None;
    }
    crate::commit_witness::see_heads(std::path::Path::new(root?), &tested, &source)
}

/// The first bytes of one receipt, when it is a plain file that reads as text.
/// A link is not followed: `symlink_metadata` describes the link itself.
fn read_receipt_text(path: &str) -> Option<String> {
    use std::io::Read;
    let path = std::path::Path::new(path);
    if !std::fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    // Opened as a text file is (t-84800 r2 P3-6): between the look above and the open the name may
    // have become a pipe nobody writes, which a plain open would wait on; the open file is looked
    // at again, since it is the file that is read.
    let file = zerocode_core::orchestration::text_file::open_plain(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(zerocode_core::orchestration::evidence::RECEIPT_BYTES_MAX)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

pub(super) fn open_gate_session(
    host: &dyn Host,
    team: &str,
    pane: &str,
    capability: &str,
    body: &str,
) -> zerocode_hookd::TeamAnswer {
    let result = runtime().ok_or("authority_unavailable").and_then(|held| {
        let caller = crate::agent_teams::teams()
            .get(team)
            .and_then(|team| team.term_of(pane))
            .and_then(|term| host.actor_for(term));
        zerocode_orchestrator::runtime_actor::gate_session::open_native(
            &held.actor,
            team,
            pane,
            capability,
            caller,
            body,
        )
    });
    match result {
        Ok(value) => zerocode_hookd::TeamAnswer {
            stdout: value.to_string(),
            stderr: String::new(),
            exit_code: 0,
        },
        Err(code) => zerocode_hookd::TeamAnswer {
            stdout: String::new(),
            stderr: format!("{code}: native gate session refused"),
            exit_code: 1,
        },
    }
}

/// `for_run` is the project a window's own verb answers for (t-94842,
/// [`project_scope::verb_gate`]); `None` for every verb a pane typed.
fn run_seated(
    host: &dyn Host,
    overrides: Vec<(String, LaunchOverride)>,
    seat: (&str, &str, &str),
    argv: &[String],
    now_ms: i64,
    authority: Option<(&zerocode_core::orchestration::HandoverPlan, &HandoverWall)>,
    for_run: Option<&str>,
) -> zerocode_hookd::TeamAnswer {
    let (team_id, pane, pane_token) = seat;
    if argv.first().is_some_and(|verb| {
        matches!(
            verb.as_str(),
            zerocode_core::orchestration::coordinator_handover::POLICY_VERB
                | zerocode_core::orchestration::coordinator_handover::APPLY_VERB
                | zerocode_core::orchestration::coordinator_handover::CLAIM_VERB
        )
    }) {
        return refused("coordinator handover requires a human declaration through the window");
    }
    /* A text that came as a file is read here, before anything reads the verb.
     *
     * The briefing a shell would have run (t-80615) never reaches this far as
     * words: it is a path, and the window opens the file. Every reader below —
     * the project gate, the commits, the difficulty origin, the plan, the
     * receipt's fingerprint — sees `--prompt <text>` as if it had been typed. */
    let argv = match with_text_files(argv) {
        Ok(expanded) => expanded,
        Err(answer) => return answer,
    };
    let argv: &[String] = &argv;
    if let Some(verb) = argv.first().filter(|_| speaks_here(argv)) {
        crate::crumbs::record("ledger", format_args!("{verb}"));
    }
    /* Fail closed, and fail BEFORE the plan.
     *
     * Not after: a refusal written at the bottom of this function would already
     * have summoned panes, killed terminals and moved the ledger, and "the
     * change did not reach the disk" would be the smallest part of what had
     * gone wrong. The host is not called, the actor is not asked, and the
     * agent is told what actually ends this.
     */
    if let Some(why) = unavailable() {
        return refused(why);
    }
    /* The address-book verbs live HERE, before any seat is proved: they
     * touch the machine's federation files, never the ledger, and the
     * transport token that admitted this request is the trust boundary the
     * files themselves live behind — the same secret every launched pane
     * already carries in its environment. */
    if let Some(said) = federation_book_verbs(argv) {
        return said;
    }
    if let Some(why) = return_refused(host, argv) {
        return refused(why);
    }
    let Some(held) = runtime() else {
        return refused(NO_RUNTIME);
    };
    let (actor, live_overrides) = (&held.actor, &held.overrides);
    // The launcher reads these at plan time, inside the actor; written before
    // the plan so a settings change the person just made reaches the very
    // next worker.
    *live_overrides
        .lock()
        .unwrap_or_else(|held| held.into_inner()) = overrides;
    /* WHO is in that seat, read here and pinned by the token.
     *
     * The capability proves the pane; it does not prove the incarnation. This
     * read happens one hop before the actor plans, and the gap is closed by
     * the presented token: the actor re-verifies it under the SAME table-lock
     * generation that plans, and a respawn rotates the token — so a caller
     * whose incarnation changed in the hop is refused before anything is
     * planned under the wrong name. What remains is an agent handing its seat
     * to another agent inside one incarnation, which is the same one-hop
     * staleness the old single-guard read had on the other side of its plan.
     *
     * NEVER call into the actor while holding this table: the actor takes it
     * itself, and a caller that held it while waiting on the mailbox would
     * deadlock the window. The guard ends at the end of this statement.
     */
    let (leader, term, caller) =
        crate::agent_teams::teams()
            .get(team_id)
            .map_or((None, None, None), |team| {
                let term = team.term_of(pane);
                (
                    Some(team.leader_term),
                    term,
                    term.and_then(|term| host.actor_for(term)),
                )
            });
    /* The project boundary (t-65286), asked before the plan for the reason
     * the capability is: a refusal written after it would come after the
     * effect. What comes back is the project the caller's pane works in,
     * which a `run-create` writes on the run it makes. */
    let gate = match project_scope::verb_gate(
        host,
        team_id,
        pane,
        argv,
        caller.as_deref(),
        for_run,
        now_ms,
    ) {
        Ok(gate) => gate,
        Err(why) => return refused(why),
    };
    let commits = match read_commits(
        argv,
        gate.root.as_deref(),
        (team_id, pane),
        caller.as_deref(),
    ) {
        Ok(commits) => commits,
        Err(why) => return refused(why),
    };
    let command =
        match PlanCommand::checked(argv.to_vec(), team_id, pane, pane_token, caller, now_ms)
            .and_then(|command| command.with_project_scope(gate.root.clone()))
        {
            Ok(command) => command.with_receipts(read_receipts(argv).with_commits(commits)),
            Err(why) => return refused_by_runtime(why),
        };
    /* What comes back has already been carried out against the rows AND made
     * durable — a verb the disk refused arrives here as an error, and its
     * decision is never seen. The window's remaining half is the effect. */
    let command = match authority {
        Some((plan, wall)) => match command.for_handover(
            plan.clone(),
            zerocode_core::agent_teams::PaneIncarnation {
                term: wall.term,
                capability: wall.capability.clone(),
            },
        ) {
            Ok(command) => command,
            Err(why) => return refused_by_runtime(why),
        },
        None => command,
    };
    let summon = summon_arguments(argv);
    let delegating =
        argv.first().map(String::as_str) == Some(zerocode_core::orchestration::delegate::VERB);
    let waiting = if delegating {
        match zerocode_core::orchestration::delegate::wait_budget(argv) {
            Ok(budget) => budget,
            Err(why) => return refused(why),
        }
    } else {
        None
    };
    // A delegate files its receipt after opening the pane. Hold its name
    // through that effect so a retry cannot create a second task and letter.
    let flight = if let Some(args) = summon.as_ref().filter(|_| delegating) {
        match DelegateFlight::enter(format!("{team_id}\u{1f}{pane}\u{1f}{}", args.retry_request)) {
            Some(flight) => Some(flight),
            None => {
                return refused(
                    "a delegate under this --retry-request is still being carried out — ask \
                     again in a moment and you will be given its answer",
                );
            }
        }
    } else {
        None
    };
    let origin = summon.as_ref().map(|_| {
        summon_difficulty::origin(
            team_id,
            pane,
            term.and_then(|term| host.worktree_of(term)),
            authority.is_none(),
        )
    });
    let implicit = summon
        .as_ref()
        .filter(|args| args.check_checkout)
        .and_then(|_| {
            Some((
                term?,
                leader.and_then(|leader| host.worker_destination(leader)),
            ))
        });
    let observe = || {
        let (summoner, path) = implicit.as_ref()?;
        let path = path.as_deref()?;
        let ledger = actor.view().ok().map(|image| cached_ledger(&held, &image));
        peer_room::checkout_beside(host, path, *summoner, ledger.as_deref())
    };
    let checkout = observe();
    let retry = checkout
        .as_ref()
        .filter(|seen| !seen.panes.is_empty())
        .map(|seen| (command.clone(), seen.clone()));
    let plan = |command: PlanCommand, checkout| {
        let command = if let Some(origin) = &origin {
            command
                .with_summon(SummonObservation {
                    origin: Some(origin.id().to_string()),
                    checkout,
                })
                .map_err(refused_by_runtime)?
        } else {
            command
        };
        actor
            .plan(command)
            .map(|(decided, _)| *decided)
            .map_err(refused_by_runtime)
    };
    #[cfg(test)]
    tests::before_summon_plan();
    let mut decided = match plan(command, checkout) {
        Ok(decided) => decided,
        Err(answer) => return answer,
    };
    if let Some((command, before)) = retry
        && decided.reply.exit_code != 0
    {
        // A neighbour can leave while the actor plans. Retry a refusal once
        // when the observation itself changed, using the same destination.
        let checkout = observe();
        if checkout.as_ref() != Some(&before) {
            decided = match plan(command, checkout) {
                Ok(decided) => decided,
                Err(answer) => return answer,
            };
        }
    }
    if let Some(flight) = &flight
        && let Ok(said) = serde_json::from_str::<serde_json::Value>(decided.reply.stdout.trim())
        && let Some(worker) = said["workerId"].as_str()
    {
        flight.seating(worker);
    }
    rang(decided.requires_durability);
    let mut answered = carried(host, actor, decided, seat, implicit.as_ref(), now_ms);
    drop(flight);
    project_scope::listing(team_id, pane, argv, &gate, &mut answered);
    // The window's own half of a worker observation, laid over the answer on
    // the way out. `seat` first — it resolves a foreign row's terminal, which
    // `agentWait` then reads — and `agentWait` is a hook fact no ledger row
    // carries.
    garnish_seats(host, argv.first().map(String::as_str), &mut answered);
    garnish_agent_wait(argv.first().map(String::as_str), &mut answered);
    garnish_idle_since(argv.first().map(String::as_str), &mut answered);
    garnish_federation_help(argv.first().map(String::as_str), &mut answered);
    garnish_artifacts(argv.first().map(String::as_str), &mut answered);
    hand_in_keep::after_send(argv, &answered);
    match waiting {
        Some(budget_ms) => delegate_waited(&held, answered, budget_ms),
        None => answered,
    }
}

/// How long a second `delegate` under a name already being carried out waits for the first before it
/// gives up: opening a pane and handing the worker its briefing is seconds, never minutes.
const DELEGATE_FLIGHT_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// A `delegate` that is being carried out, held under its `team, pane, --retry-request`.
///
/// In memory only, because what it guards is the window between the plan (durable, rows written) and
/// the receipt (filed once the pane is open); a restart ends that window by itself (the sweep takes
/// the reservation back).
struct DelegateFlight(String, Mutex<Vec<String>>);

fn delegate_flights() -> &'static (Mutex<std::collections::HashSet<String>>, std::sync::Condvar) {
    static FLIGHTS: OnceLock<(Mutex<std::collections::HashSet<String>>, std::sync::Condvar)> =
        OnceLock::new();
    FLIGHTS.get_or_init(|| {
        (
            Mutex::new(std::collections::HashSet::new()),
            std::sync::Condvar::new(),
        )
    })
}

impl DelegateFlight {
    /// Take the name, waiting for an earlier carrying of it. `None` when that one has not finished
    /// within [`DELEGATE_FLIGHT_WAIT`].
    fn enter(key: String) -> Option<Self> {
        let (held, bell) = delegate_flights();
        let deadline = std::time::Instant::now() + DELEGATE_FLIGHT_WAIT;
        let mut flights = held.lock().unwrap_or_else(|held| held.into_inner());
        while flights.contains(&key) {
            let left = deadline.checked_duration_since(std::time::Instant::now())?;
            flights = bell
                .wait_timeout(flights, left)
                .unwrap_or_else(|held| held.into_inner())
                .0;
        }
        flights.insert(key.clone());
        Some(Self(key, Mutex::new(Vec::new())))
    }
}

/// The workers a `delegate` is still opening a pane for: the plan wrote the worker and its letter,
/// the window has no seat for it yet. The beat leaves them out of its seatless reckoning.
fn delegate_seating() -> &'static Mutex<std::collections::HashSet<String>> {
    static SEATING: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    SEATING.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

impl DelegateFlight {
    /// Say which worker this carrying is still seating. It is let go with the flight, whether the
    /// pane opened or the carrying failed.
    fn seating(&self, worker: &str) {
        delegate_seating()
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .insert(worker.to_string());
        self.1
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .push(worker.to_string());
    }
}

/// Whether a delegate is still opening this worker's pane.
fn delegate_is_seating(worker: &str) -> bool {
    delegate_seating()
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .contains(worker)
}

impl Drop for DelegateFlight {
    fn drop(&mut self) {
        let mut seating = delegate_seating()
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        for worker in self
            .1
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .iter()
        {
            seating.remove(worker);
        }
        drop(seating);
        let (held, bell) = delegate_flights();
        held.lock()
            .unwrap_or_else(|held| held.into_inner())
            .remove(&self.0);
        bell.notify_all();
    }
}

/// `delegate --wait`: hold the answer until the worker reports, asks or its attempt ends silently,
/// or until the budget runs out, and say which in the answer's `waited`.
///
/// Reads the ledger's rows and sleeps on the same bell `check --wait` does; it takes nothing from the
/// coordinator's inbox and acknowledges nothing, so other workers' mail is still the coordinator's.
fn delegate_waited(
    held: &LiveRuntime,
    mut answered: zerocode_hookd::TeamAnswer,
    budget_ms: u32,
) -> zerocode_hookd::TeamAnswer {
    if answered.exit_code != 0 {
        return answered;
    }
    let Ok(said) = serde_json::from_str::<serde_json::Value>(answered.stdout.trim()) else {
        return answered;
    };
    let (Some(worker), Some(dispatch)) = (said["workerId"].as_str(), said["dispatchId"].as_str())
    else {
        return answered;
    };
    let began = std::time::Instant::now();
    let deadline = began + std::time::Duration::from_millis(u64::from(budget_ms));
    let outcome = loop {
        // The bell is read BEFORE the look, so a write that lands between the two is a wake-up and
        // not a sleep through it.
        let seen = mail_seen();
        if let Some(found) = delegate_outcome_now(held, worker, dispatch) {
            break Some(found);
        }
        if std::time::Instant::now() >= deadline {
            break None;
        }
        wait_for_mail(seen, deadline);
    };
    let waited_ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
    answered.stdout = zerocode_core::orchestration::delegate::with_waited(
        &answered.stdout,
        outcome.as_ref(),
        waited_ms,
        budget_ms,
    );
    answered
}

fn delegate_outcome_now(
    held: &LiveRuntime,
    worker: &str,
    dispatch: &str,
) -> Option<zerocode_core::orchestration::delegate::Outcome> {
    let image = held.actor.view().ok()?;
    let rows = cached_ledger(held, &image);
    rows.runs()
        .iter()
        .find(|run| run.dispatch(dispatch).is_some())
        .and_then(|run| zerocode_core::orchestration::delegate::outcome(run, worker, dispatch))
}

/// Lay the artifact store's rows over a worker-observation answer (t-2720
/// §4): `artifacts`, the ids this worker left, newest first, and `report`,
/// the newest report among them — the id 「보고서 보기」 opens. The ledger's
/// rows travel untouched; a window without a store adds nothing.
fn garnish_artifacts(verb: Option<&str>, reply: &mut zerocode_hookd::TeamAnswer) {
    if reply.exit_code != 0 || !matches!(verb, Some("worker-show") | Some("worker-list")) {
        return;
    }
    let Some(store) = crate::artifact_runtime::store() else {
        return;
    };
    let Ok(mut answer) = serde_json::from_str::<serde_json::Value>(&reply.stdout) else {
        return;
    };
    let garnish = |worker: &mut serde_json::Value| {
        let Some(id) = worker["workerId"].as_str() else {
            return;
        };
        let rows = store.ids_for_worker(id);
        let report = rows
            .iter()
            .find(|(_, kind)| *kind == zerocode_core::artifact::ArtifactKind::Report)
            .map(|(id, _)| id.clone());
        worker["artifacts"] = serde_json::json!(rows.iter().map(|(id, _)| id).collect::<Vec<_>>());
        worker["report"] = serde_json::json!(report);
    };
    match answer["workers"].as_array_mut() {
        Some(workers) => workers.iter_mut().for_each(garnish),
        None => garnish(&mut answer),
    }
    reply.stdout = format!("{answer}\n");
}

/// Carry out the EFFECT of one decision, and say what the shim should print.
///
/// The decision itself is behind this function — authenticated, planned and
/// made durable on the actor's thread, under the same table-lock generation
/// that verified the caller's capability. Every arm here is the window's
/// half: hosts, panes, sleeps, and the receipts that only become true once
/// those have happened.
fn carried(
    host: &dyn Host,
    actor: &RuntimeActor,
    decided: Decided,
    (team_id, pane, pane_token): (&str, &str, &str),
    implicit: Option<&(u32, Option<PathBuf>)>,
    now_ms: i64,
) -> zerocode_hookd::TeamAnswer {
    match decided.effect.clone() {
        Effect::None => match decided.waiting.clone() {
            None => {
                // A remote reservation's effect is the WIRE, not nothing:
                // walk it, and only a far answer that came back whole files
                // the receipt (the abort road unwinds the claim otherwise).
                if let Some(prepared) = decided.prepared_remote_start.clone() {
                    return federation_attach_from_home(actor, decided, prepared, now_ms);
                }
                // The effect for this verb is nothing at all, so it has
                // already "happened" — and its receipt was filed by the actor
                // in the same transaction as the plan, so a crash between the
                // answer and the record cannot separate them.
                answer(decided.reply)
            }
            // The inbox was empty and the caller would rather sleep than ask
            // again. A `check --ack D --wait` has already spent D — and the
            // actor made that spend durable before this decision came back,
            // which is what the pre-sleep save on this road used to buy.
            Some(waiting) => {
                /* One sleeper per address, first come. Two sleepers on one
                 * inbox would race the same batch: the bell wakes both, one
                 * takes the delivery, and the other's look re-serves the SAME
                 * open lease — two callers each holding "their" batch, one
                 * ack retiring both copies. The second caller is told to look
                 * without waiting instead; its `--ack`, if it carried one,
                 * was spent and made durable before this refusal, and the
                 * refusal says so rather than letting "refused" read as
                 * "nothing happened".
                 *
                 * A THREAD wait is exempt on the same ground the rule stands
                 * on: it leases nothing — a woken `ask` reads its answer out
                 * of the log — so two askers on one inbox cost two looks and
                 * no race, and neither takes the seat an inbox sleeper needs. */
                if waiting.thread.is_none()
                    && WaiterCard::occupied(&waiting.run, &waiting.address, &waiting.seat)
                {
                    return refused(match waiting.acked {
                        true => {
                            "this inbox already has a sleeper — the \
                             acknowledgement stood; check again without --wait, \
                             or let the sleeper drain the mail"
                        }
                        false => {
                            "this inbox already has a sleeper — check without \
                             --wait, or let the sleeper drain the mail"
                        }
                    });
                }
                let mut seen = mail_seen();
                // The pointer pass skips an address somebody already sleeps
                // on — the bell will answer them with the mail itself. Held
                // as a card so an unwind gives the seat back. A thread wait
                // holds no waiter card: it is not the sleeper the pointer
                // defers to, and it must not make the next `check --wait` a
                // "second" sleeper on an inbox nobody is actually draining.
                let _waiting_here = waiting
                    .thread
                    .is_none()
                    .then(|| WaiterCard::hold(&waiting.run, &waiting.address, &waiting.seat));
                // What a thread wait IS to the pointer: the asker held inside
                // its own question, for exactly as long as this loop runs
                // (`Standing::Asking`, t-8938).
                let _asking_here = waiting
                    .thread
                    .is_some()
                    .then(|| AskingCard::hold(&waiting.run, &waiting.address));
                // Past the first empty look, and every card held: this caller
                // is now certainly going to sleep. The tests that have to land
                // a message INTO a sleeping wait — or read the pointer beside
                // one — count this rather than guessing with a clock: a sleep
                // long enough "under load" is not a proof, and a message that
                // arrives before the wait begins is answered by the first
                // look, which is the old deadlock passing by luck.
                #[cfg(test)]
                tests::a_wait_has_begun();
                // The caller's own budget when it brought one — already
                // clamped by the ledger to a range the bridge and the shim
                // outwait — and the window's short default when it did not.
                let deadline = std::time::Instant::now()
                    + waiting.deadline_ms.map_or(
                        std::time::Duration::from_secs(u64::from(WAIT_SECONDS)),
                        |budget| std::time::Duration::from_millis(u64::from(budget)),
                    );
                loop {
                    /* LOOK first, wait second. The bell baseline above was
                     * read after the plan's empty look, so a message landing
                     * in that gap has already rung: waiting on the bell first
                     * would sleep through it until the deadline. Looking
                     * first answers it now, and a message that lands after an
                     * empty look moves the counter past `seen`, so the wait
                     * below returns at once.
                     *
                     * The woken look, the delivery it takes and the receipt
                     * that records it are ONE actor transition — a second
                     * verb cannot land between the answer and the record of
                     * it, which is what this road used to hold the ledger
                     * across the pair for. A look the store refuses is a
                     * refusal to the caller: the delivery never happened
                     * (the actor rewinds to the disk's word), so the caller
                     * asks again and the delivery is taken again. */
                    match actor.look_again(waiting.clone(), decided.receipt.clone(), now_ms) {
                        Ok((Some(found), _)) => {
                            rang(true);
                            return answer(found.reply);
                        }
                        Ok((None, _)) => {}
                        Err(why) => return refused_by_runtime(why),
                    }
                    if std::time::Instant::now() >= deadline {
                        /* A question's deadline is settled by ONE look
                         * (t-6740): the woken look once more — an answer
                         * that landed after the last empty look above is
                         * the answer, then a closing, then a receiver
                         * gone — and only a question still waiting goes
                         * home timed out, with the last word about its
                         * receiver. What that look answers is what this
                         * caller goes home with AND what its receipt
                         * holds, filed in the same transition: a replay of
                         * the same ask says what the caller was told, never
                         * the first look this wait began from. */
                        if waiting.thread.is_some() {
                            match actor.deadline_look(
                                waiting.clone(),
                                decided.receipt.clone(),
                                now_ms,
                            ) {
                                Ok((Some(settled), _)) => {
                                    rang(decided.receipt.is_some());
                                    return answer(settled.reply);
                                }
                                // The question is not in the ledger any more
                                // (its run went away): the first answer
                                // stands, as for any other wait.
                                Ok((None, _)) => {}
                                Err(why) => return refused_by_runtime(why),
                            }
                        }
                        // Silence is not failure — the ninth invariant, and
                        // the reason this is the answer the first look
                        // already wrote rather than a refusal. A coordinator
                        // reads `{"count":0}` and asks again; a refusal
                        // would have it killing healthy workers. The empty
                        // answer is served as the receipt now that it is the
                        // answer the wait actually gave.
                        match actor.serve_receipt(Box::new(decided.clone()), now_ms) {
                            Ok((moved, _)) => rang(moved),
                            Err(why) => return refused_by_runtime(why),
                        }
                        return answer(decided.reply);
                    }
                    seen = wait_for_mail(seen, deadline);
                }
            }
        },
        Effect::Split {
            pane: new_pane,
            from,
            direction,
            command,
            // A ledger worker is a seat, never a zo helper's pane: the
            // journaled split carries no helper, and the lane hands none on.
            helper: _,
        } => {
            /* The journaled effect, walked through the split lane.
             *
             * The ledger already carries the worker row — the actor wrote it,
             * durably, when it planned — so every refusal below has the same
             * second half: the row goes back through `seat_never_opened`,
             * because a worker row pointing at a pane that never opened is a
             * roster entry nobody can click and an `@all` that waits forever
             * for an answer from nothing.
             *
             * The child's capability is minted HERE, before the journal binds
             * the effect: the lane digests it into the destination generation,
             * so the recorded operation names the exact incarnation the pane
             * will hold — and the host receives the token instead of minting
             * its own, or the record and the pane would name two different
             * children. */
            let reseating = decided.prepared_worker_reseat.clone();
            let minted = reseating
                .is_none()
                .then(|| worker_named(&decided.reply.stdout))
                .flatten();
            /* A summoned worker's checkout is opened only in its run's project
             * (t-65286). The pane opens in the checkout the summons named, or
             * in its leader's — a fresh worktree is cut from the leader's
             * repository — so a leader of another project, or a summons naming
             * another project's tree, gets no worker for a run whose project
             * was stated: the reservation goes back, with the reason. A
             * restart's reseat puts a worker back where it already was. */
            let leader_checkout = decided
                .prepared_worker_start
                .as_ref()
                .filter(|prepared| prepared.inherit_checkout.is_none())
                .and_then(|_| {
                    implicit.and_then(|(_, path)| path.clone()).or_else(|| {
                        let leader = crate::agent_teams::teams().get(team_id)?.leader_term;
                        host.worker_destination(leader)
                    })
                });
            if let Some(prepared) = decided.prepared_worker_start.as_ref() {
                let checkout = prepared
                    .inherit_checkout
                    .as_deref()
                    .map(Path::new)
                    .or(leader_checkout.as_deref());
                if let Err(why) = project_scope::worker_checkout(
                    prepared.project.as_ref(),
                    &prepared.run,
                    &prepared.worker,
                    checkout,
                ) {
                    return roll_back_the_seat(actor, minted.as_deref(), now_ms, &why);
                }
            }
            let Some(epoch) = host_epoch() else {
                return roll_back_the_seat(
                    actor,
                    minted.as_deref(),
                    now_ms,
                    "this window has no host epoch",
                );
            };
            let Some(child_token) = crate::hooks::random_token() else {
                return roll_back_the_seat(
                    actor,
                    minted.as_deref(),
                    now_ms,
                    "could not mint a capability for the new pane",
                );
            };
            let worker_host = decided
                .prepared_worker_start
                .as_ref()
                .map(|prepared| crate::agent_teams::WorkerHostSpec {
                    run: prepared.run.clone(),
                    worker: prepared.worker.clone(),
                    // An inherited checkout is the reseat's placement — the
                    // exact existing tree — for a pane that is not a reseat:
                    // the ended attempt's tree under a new pair of hands
                    // (`--inherit-checkout`, §2.3). The host refuses a tree
                    // that is gone by now with this reservation's rollback.
                    placement: match (&prepared.inherit_checkout, prepared.worktree) {
                        (Some(path), _) => {
                            crate::agent_teams::WorkerHostPlacement::Existing(path.clone())
                        }
                        (None, true) => crate::agent_teams::WorkerHostPlacement::New(
                            prepared.worktree_title.clone(),
                        ),
                        (None, false) => crate::agent_teams::WorkerHostPlacement::Inherited,
                    },
                    leader_checkout: leader_checkout.clone(),
                    check_checkout: implicit.is_some(),
                    in_worktree: prepared.in_worktree,
                    prompt: prepared.prompt.clone(),
                    timeout_ms: prepared.prompt_timeout_ms,
                    resumed: None,
                    session: None,
                    seat: Some(crate::agent_teams::WorkerSeatWords::of(prepared)),
                })
                .or_else(|| {
                    reseating
                        .as_ref()
                        .map(|prepared| crate::agent_teams::WorkerHostSpec {
                            run: prepared.run.clone(),
                            worker: prepared.worker.clone(),
                            placement: crate::agent_teams::WorkerHostPlacement::Existing(
                                prepared.checkout.clone(),
                            ),
                            leader_checkout: None,
                            check_checkout: false,
                            in_worktree: prepared.in_worktree,
                            prompt: prepared.prompt.clone(),
                            timeout_ms: prepared.prompt_timeout_ms,
                            resumed: Some(prepared.resumed),
                            session: sleeper_record(&prepared.worker),
                            seat: None,
                        })
                });
            let _worker_host = worker_host
                .map(|spec| crate::agent_teams::WorkerHostAsk::place(&child_token, spec));
            // The same key opens both sidechannels: the ask rides out on it,
            // and the host's seat answer rides back on it below.
            let seat_token = child_token.clone();
            let draft = match SplitLeaseDraft::capture(
                team_id,
                &from,
                &new_pane,
                child_token,
                epoch.to_string(),
                direction,
                command.clone(),
            ) {
                Ok(draft) => draft,
                Err(why) => {
                    return roll_back_the_seat(
                        actor,
                        minted.as_deref(),
                        now_ms,
                        &format!("the pane changed while the worker was starting ({why:?})"),
                    );
                }
            };
            /* The request's durable identity is the caller's retry identity
             * when one was named — the journal is what makes a worker-start
             * replayable across a crash — and the worker id itself otherwise:
             * unique per attempt, so an unnamed start simply has no replay to
             * find, which is the same promise the receipts make. */
            let (slot, fingerprint) = match (decided.receipt.as_ref(), reseating.as_ref()) {
                (Some(key), _) => (
                    key.durable_identity().slot().to_string(),
                    key.durable_identity().fingerprint().to_string(),
                ),
                (None, Some(prepared)) => {
                    // One restore attempt per worker per host incarnation. A
                    // later window has a new epoch and may try the sleeping
                    // row again; two calls in this window reconcile the same
                    // journaled split instead of opening siblings. A worker
                    // an account switch rested is restored once per SWITCH
                    // (its mark's occasion, t-7538): the same window may
                    // have restored it once already.
                    let restore = match switch_mark(&prepared.worker) {
                        Some(mark) => digest(
                            b"zerocode.orchestration.worker-reseat-for-switch.v1",
                            &[
                                prepared.worker.as_bytes(),
                                epoch.as_bytes(),
                                mark.occasion.as_bytes(),
                            ],
                        ),
                        None => digest(
                            b"zerocode.orchestration.worker-reseat.v1",
                            &[prepared.worker.as_bytes(), epoch.as_bytes()],
                        ),
                    };
                    (restore.clone(), restore)
                }
                (None, None) => {
                    let unnamed = digest(
                        b"zerocode.orchestration.unnamed-split.v1",
                        &[minted.as_deref().unwrap_or_default().as_bytes()],
                    );
                    (unnamed.clone(), unnamed)
                }
            };
            let queued_at = std::time::Instant::now();
            /* The journal cuts one pane at a time. A second spawn arriving
             * while one is mid-walk is not an error and not a recovery — it
             * waits in line, the way the mailbox already makes callers wait,
             * and is refused honestly only if the line never moves. */
            let begun = loop {
                let request = match EffectRequest::new(
                    "main-ledger",
                    slot.clone(),
                    fingerprint.clone(),
                    draft.binding_digest().to_string(),
                    epoch.to_string(),
                    HostEffectKind::Split,
                ) {
                    Ok(request) => request,
                    Err(why) => {
                        return roll_back_the_seat(
                            actor,
                            minted.as_deref(),
                            now_ms,
                            &format!("the effect could not be described ({why:?})"),
                        );
                    }
                };
                match actor.prepare_effect(request, now_ms) {
                    Err(RuntimeError::EffectInFlight)
                        if queued_at.elapsed() < EFFECT_LINE_CEILING =>
                    {
                        std::thread::sleep(EFFECT_LINE_STEP);
                    }
                    answer => break answer,
                }
            };
            let permit = match begun {
                Ok((BeginEffect::Execute(permit), _)) => permit,
                Ok((BeginEffect::Replay(_), _)) => {
                    /* The journal already carried this exact request out — a
                     * crash fell between its settlement and its receipt. The
                     * plan above minted a SECOND row for it; that row goes
                     * back, and the caller is pointed at the roster where the
                     * first answer lives. */
                    return roll_back_the_seat(
                        actor,
                        minted.as_deref(),
                        now_ms,
                        "this request's pane was already cut once and its worker may still be getting ready — look it up with worker-list --run <the run the request named> (the plain worker-list shows only your own run), and ask again under the same --retry-request name, never a new one",
                    );
                }
                Ok((BeginEffect::Refused(refusal), _)) => {
                    /* A refusal is not always final: a worker that never became
                     * ready leaves a retry floor a moment past its failure, and
                     * a request that arrives before that floor is refused with
                     * `retryable`. Naming a new request there would seat a
                     * second worker beside the first once the floor passes. */
                    let why = match (refusal.retryable(), refusal.retry_not_before_ms()) {
                        (true, Some(floor)) => format!(
                            "this request's first attempt just failed and may be asked again from {floor} ms on — wait until then and ask again under the same --retry-request name, never a new one; until then look it up with worker-list --run <the run the request named>"
                        ),
                        (true, None) => "this request's first attempt just failed and may be asked again shortly — wait a moment and ask again under the same --retry-request name, never a new one; until then look it up with worker-list --run <the run the request named>".to_string(),
                        (false, _) => "this request was already refused for good".to_string(),
                    };
                    return roll_back_the_seat(actor, minted.as_deref(), now_ms, &why);
                }
                Ok((BeginEffect::Reconcile(permit), _)) => {
                    /* An earlier attempt of this very request is still open in
                     * the journal. In one process that can only be a crash
                     * this window survived without dying; the honest move is
                     * to close the old attempt as fenced — its lease never
                     * outlived its walk — and have the caller ask again. The
                     * permit MUST be settled, not dropped: a dropped permit is
                     * a fence nothing ever lifts. */
                    let tombstone = digest(
                        b"zerocode.orchestration.reconciled-in-window-tombstone.v1",
                        &[epoch.as_bytes()],
                    );
                    /* `retry_not_before_ms` MUST be present when retryable —
                     * the journal's validator refuses `(true, None)` before
                     * touching the database, and a refused settlement here
                     * would leave exactly the fence this arm exists to lift.
                     * Best-effort beyond that: if the store itself refuses,
                     * the operation stays open for the next boot's road. */
                    if let Err(why) = actor.settle_effect(
                        permit,
                        EffectSettlement::NotStarted {
                            failure: HostEffectFailure::Disconnected,
                            tombstone_digest: tombstone,
                            retryable: true,
                            retry_not_before_ms: Some(now_ms.saturating_add(1)),
                            settled_at_ms: now_ms,
                        },
                    ) {
                        /* The old attempt would not close — say THAT, not
                         * "ask again": asking again meets the same open
                         * operation until the store takes the settlement or
                         * the next boot reconciles it. */
                        let said = refused_by_runtime(why);
                        let _ = roll_back_the_seat(actor, minted.as_deref(), now_ms, "");
                        return said;
                    }
                    return roll_back_the_seat(
                        actor,
                        minted.as_deref(),
                        now_ms,
                        "an earlier attempt of this request was being reconciled — ask again",
                    );
                }
                Err(why) => {
                    let said = refused_by_runtime(why);
                    let _ = roll_back_the_seat(actor, minted.as_deref(), now_ms, "");
                    return said;
                }
            };
            let lease = match draft.finalize(permit) {
                Ok(lease) => lease,
                /* Unreachable by construction — the permit was minted for
                 * this very draft's digests one call ago — and left as a
                 * refusal rather than a panic.
                 *
                 * The door hands the permit back now rather than eating it,
                 * and the promise every other arm of this walk keeps is that
                 * the operation is settled HERE, not left standing open for
                 * the next boot: an arm that leaves it open refuses every
                 * spawn behind it until a restart. */
                Err(refused) => {
                    let (permit, why) = *refused;
                    settle_permit_unstarted(actor, permit, HostEffectFailure::Disconnected, now_ms);
                    return roll_back_the_seat(
                        actor,
                        minted.as_deref(),
                        now_ms,
                        &format!("the effect lease did not match its own draft ({why:?})"),
                    );
                }
            };
            /* The host runs INSIDE the lane's fence: the source incarnation
             * and the empty destination are re-proved under the table lock,
             * the pane is cut, and the seat is recorded into the same table —
             * one generation, exactly the shape the old single-guard arm had.
             * The spawn under the table lock is today's cost kept, not a new
             * one; the host must not reach back into the table (its own
             * contract, `Host::split`). */
            /* What the host's launch waits for — the Codex mirror's launch
             * lease — is taken here, before the fence's table lock and the
             * actor's fence, never under them (t-51380): a lease holder, a
             * resume opening its team, may itself be waiting for that table. */
            let launch = host.prepare_launch(lease.command());
            if let Some((summoner, _)) = implicit
                && let Some(root) = leader_checkout.as_deref()
            {
                // Other splits could have completed while this one queued.
                let ledger = runtime().and_then(|held| {
                    held.actor
                        .view()
                        .ok()
                        .map(|image| cached_ledger(&held, &image))
                });
                if let Some(reason) =
                    peer_room::checkout_beside(host, root, *summoner, ledger.as_deref())
                        .and_then(|checkout| checkout.refusal(ledger.as_deref(), ""))
                {
                    drop(launch);
                    settle_unstarted(actor, lease, HostEffectFailure::Refused, now_ms);
                    return roll_back_unopened_summon(actor, &decided, now_ms, &reason);
                }
            }
            /* A host that PANICS mid-walk must not take the permit down
             * with it: a dropped permit is a fence nothing ever lifts, and
             * every later spawn in this window would wait out the line and be
             * refused for a pane nobody is cutting. The walk is caught, the
             * operation settled the way boot recovery settles a dead
             * window's — Disconnected, retryable — and the panic resumes. */
            let walked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let apply = || {
                    lease.apply_fenced(epoch, |team, binding, token, command| {
                        let spawned = host.split(
                            &team.id.clone(),
                            binding.leader_term(),
                            binding.source().term(),
                            binding.destination_pane(),
                            binding.direction(),
                            command,
                            token,
                        );
                        if let Some(term) = spawned {
                            team.record_split(
                                binding.destination_pane(),
                                term,
                                binding.source().pane(),
                                binding.direction(),
                            );
                            /* The capability is registered HERE, where the seat is —
                             * not left to the host's discretion. The recorded
                             * generation is a digest of this exact token, and a host
                             * that spawned without registering would leave a pane
                             * whose incarnation nothing can verify. The window's own
                             * host registers it too, with its spawn-failure rollback;
                             * the same value twice is the same value. Tokens under
                             * teams — the established order. */
                            let _ = crate::agent_teams::remember_pane_token(
                                &team.id,
                                binding.destination_pane(),
                                token.to_string(),
                            );
                        }
                        spawned
                    })
                };
                if let Some(prepared) = decided
                    .prepared_worker_start
                    .as_ref()
                    .filter(|prepared| prepared.handover.is_some())
                {
                    actor
                        .handover_split(
                            prepared.clone(),
                            lease.binding().operation_id().to_string(),
                            now_ms,
                            apply,
                        )
                        .unwrap_or(Err(crate::durable_split::SplitLeaseError::StaleIncarnation))
                } else {
                    apply()
                }
            }));
            // Spent by the spawn, or let go here: an untaken lease must not
            // outlive the walk into the readiness wait below.
            drop(launch);
            let walked = match walked {
                Ok(walked) => walked,
                Err(panic) => {
                    settle_unstarted(actor, lease, HostEffectFailure::Disconnected, now_ms);
                    let _ = roll_back_the_seat(actor, minted.as_deref(), now_ms, "");
                    std::panic::resume_unwind(panic);
                }
            };
            /* The host's seat answer, taken on every road out — a refusal
             * below simply drops it, the way a refused split's worktree ask
             * is taken back. Where the pane actually sits is the window's
             * placement fact, and this is the one road that fact has into
             * the ledger (`worker_seated`): the ledger cannot derive it,
             * because the cut runs through the person's own
             * workspace-creation preferences. */
            let seated = crate::agent_teams::take_seat_checkout(&seat_token);
            let host_failure = crate::agent_teams::take_worker_host_failure(&seat_token);
            match walked {
                Ok(Some(term)) => {
                    if let Some(prepared) = reseating.as_ref()
                        && seated.as_deref() != Some(prepared.checkout.as_str())
                    {
                        let destination = lease.binding().destination_pane().to_string();
                        {
                            let mut tables = crate::agent_teams::teams();
                            if let Some(team) = tables.get_mut(team_id)
                                && team.term_of(&destination) == Some(term)
                            {
                                team.remove_pane(&destination);
                            }
                        }
                        host.close(term);
                        settle_unstarted(actor, lease, HostEffectFailure::Disconnected, now_ms);
                        return refused(
                            "the restored pane did not open in the worker's durable checkout",
                        );
                    }
                    /* Spawning is the fenced effect; waiting for a TUI is not.
                     * The production waiter can time out and clean the term,
                     * which walks `forget_term_state → forget_term` back into
                     * the team table. Calling it from `apply_fenced` would
                     * re-acquire this same non-reentrant mutex and freeze the
                     * entire window. At this point the fence guard is gone.
                     *
                     * A failed waiter owns host cleanup. We defensively remove
                     * the recorded seat if it still names this term so a fake
                     * or future host cannot leave a ghost table row behind. */
                    /* A restore waits here, with its split still open in the
                     * journal: it is a window-start road, it is retried under
                     * the same name, and a failed wait must settle it as
                     * retryable, which an applied split cannot be. A summons
                     * waits after the split is settled, below (t-76680). */
                    if reseating.is_some()
                        && let Err(failure) = host.await_worker_ready(term)
                    {
                        let destination = lease.binding().destination_pane().to_string();
                        {
                            let mut tables = crate::agent_teams::teams();
                            if let Some(team) = tables.get_mut(team_id)
                                && team.term_of(&destination) == Some(term)
                            {
                                team.remove_pane(&destination);
                            }
                        }
                        settle_unstarted(actor, lease, HostEffectFailure::Refused, now_ms);
                        return roll_back_the_seat(
                            actor,
                            minted.as_deref(),
                            now_ms,
                            &failure.to_string(),
                        );
                    }
                    let result = match SplitEffectResult::applied(lease.binding(), term) {
                        Ok(result) => result,
                        Err(why) => {
                            /* The pane EXISTS — the walk cut and recorded it —
                             * but its identity can no longer be proven into an
                             * Applied result. Undo what the walk did (the
                             * recorded seat, then the pane itself), and settle
                             * the permit: the rule above is absolute — a
                             * dropped permit is a fence nothing ever lifts,
                             * and every sibling arm of this match settles.
                             *
                             * A `--worktree` checkout cut for this pane is
                             * NOT swept here, on purpose: the host spent the
                             * ask and owns the tree, and this layer has no
                             * handle to it. An orphan from this hair-thin arm
                             * stands in the workspace list where a person can
                             * see and remove it — a wrong `remove` from the
                             * wrong layer could take a tree that gained work. */
                            let destination = lease.binding().destination_pane().to_string();
                            {
                                let mut tables = crate::agent_teams::teams();
                                if let Some(team) = tables.get_mut(team_id)
                                    && team.term_of(&destination) == Some(term)
                                {
                                    team.remove_pane(&destination);
                                }
                            }
                            host.close(term);
                            settle_unstarted(actor, lease, HostEffectFailure::Disconnected, now_ms);
                            return roll_back_the_seat(
                                actor,
                                minted.as_deref(),
                                now_ms,
                                &format!("the pane opened and then changed ({why:?})"),
                            );
                        }
                    };
                    let operation_id = result.operation_id().to_string();
                    let outcome = digest(
                        b"zerocode.orchestration.split-applied.v1",
                        &[result.operation_id().as_bytes(), &term.to_le_bytes()],
                    );
                    let (permit, _) = match lease.finish(result) {
                        Ok(finished) => finished,
                        Err(returned) => {
                            /* Unreachable by construction — the result was
                             * built from this very lease's binding one call
                             * ago — and treated exactly like the arm above if
                             * it ever happens: the pane exists, so it is
                             * undone, and the permit is settled, not
                             * dropped. */
                            let (lease, why) = *returned;
                            let destination = lease.binding().destination_pane().to_string();
                            {
                                let mut tables = crate::agent_teams::teams();
                                if let Some(team) = tables.get_mut(team_id)
                                    && team.term_of(&destination) == Some(term)
                                {
                                    team.remove_pane(&destination);
                                }
                            }
                            host.close(term);
                            settle_unstarted(actor, lease, HostEffectFailure::Disconnected, now_ms);
                            return roll_back_the_seat(
                                actor,
                                minted.as_deref(),
                                now_ms,
                                &format!(
                                    "the pane opened but its effect could not be closed ({why:?})"
                                ),
                            );
                        }
                    };
                    if let Err(why) = actor.settle_effect(
                        permit,
                        EffectSettlement::Applied {
                            result_digest: outcome,
                            settled_at_ms: now_ms,
                        },
                    ) {
                        return refused_by_runtime(why);
                    }
                    rang(true);
                    /* The pane is cut and the split is settled as applied: the
                     * journal lets one pane be cut at a time, and cutting is
                     * all this walk was. Waiting for the new worker's TUI can
                     * take minutes (a login screen, a slow start), and holding
                     * the split open through it made every other seat's
                     * summons answer "another pane is still being cut" until
                     * it ended (t-76680). The wait is the summoner's own: a
                     * worker that never gets ready is closed and refused here
                     * with its reason, its seat row goes back, and the split
                     * stops counting as carried out: the pane is gone, so the
                     * same request name may cut again — the beat asks under
                     * one name until it works (t-76890). */
                    if reseating.is_none()
                        && let Err(failure) = host.await_worker_ready(term)
                    {
                        {
                            let mut tables = crate::agent_teams::teams();
                            if let Some(team) = tables.get_mut(team_id)
                                && team.term_of(&new_pane) == Some(term)
                            {
                                team.remove_pane(&new_pane);
                            }
                        }
                        return roll_back_the_unready_seat(
                            actor,
                            minted.as_deref(),
                            &operation_id,
                            now_ms,
                            &failure.to_string(),
                        );
                    }
                    if let Some(prepared) = reseating.as_ref() {
                        // The continuation owns this pane from before the
                        // seat it is owed to is durable — the moment the mail
                        // pointer can first see the pane as the worker's —
                        // until its delivery answers (t-52566).
                        let _owed = ContinuationOwed::hold(term, &prepared.prompt);
                        if let Err(why) =
                            actor.worker_reseated(&prepared.worker, team_id, &new_pane, now_ms)
                        {
                            // The pane exists but never acquired dispatch
                            // authority. Close it before anything in it can
                            // report as a coordinator; the durable worker row
                            // remains Sleeping when the write did not land.
                            {
                                let mut tables = crate::agent_teams::teams();
                                if let Some(team) = tables.get_mut(team_id)
                                    && team.term_of(&new_pane) == Some(term)
                                {
                                    team.remove_pane(&new_pane);
                                }
                            }
                            host.close(term);
                            return refused_by_runtime(why);
                        }
                        rang(true);
                        // A fresh process can report its session between spawn
                        // and the durable move. Replay the backend's whole
                        // value now that the term resolves to the worker.
                        if let Some(session) = host.provider_session(term)
                            && let Ok((moved, _)) =
                                actor.worker_session_reported(term, session, now_ms)
                        {
                            rang(moved);
                        }
                        seed_reseated_session(host, &prepared.worker, term);
                        // A worker the person took over comes back theirs,
                        // model and all (t-46882): only the ledger's own is
                        // read at its first rest.
                        if !worker_taken_over_now(&prepared.worker) {
                            superseded::came_back(
                                term,
                                &prepared.agent,
                                sleeper_record(&prepared.worker)
                                    .and_then(|session| session.transcript_path)
                                    .as_deref(),
                                now_ms,
                            );
                        }
                        /* The replacement was started at an idle composer.
                         * Only now, after the row and run binding are durable,
                         * may it see the interrupted work. A tiny task can run
                         * `worker_done` synchronously from this callback; that
                         * is the adversarial ordering this fence exists for. */
                        let continuation =
                            deliver_continuation(host, term, &prepared.prompt, &prepared.worker);
                        let idle = prepared.prompt.trim().is_empty();
                        if let Some(root) = BLACKBOX.get() {
                            let (status, reason) = continuation_status(continuation, idle);
                            crate::note_window_event(
                                root,
                                &format!(
                                    "orchestration: worker {} terminal {term} continuation {status} ({})",
                                    prepared.worker,
                                    reason.unwrap_or("none"),
                                ),
                            );
                        }
                        host.announce_reseated_worker(
                            term,
                            &prepared.checkout,
                            &prepared.agent,
                            prepared.resumed,
                            prepared.model.as_deref(),
                        );
                        return continuation_answer(decided.reply, continuation, idle);
                    }
                    /* The judgment's row, beside what was actually summoned
                     * (t-4711). Here rather than at the plan, because a
                     * summons whose split was refused is not a decision
                     * anybody made — and the checkout the pane landed in is
                     * the workspace the Jev door asks consent for. Off the
                     * beat, and nothing below waits on it. */
                    if let Some(prepared) = decided.prepared_worker_start.as_ref() {
                        summon_choice::record(host, prepared, seated.as_deref(), now_ms);
                        summon_assign::record(host, prepared, seated.as_deref(), now_ms);
                    }
                    /* The seat report lands beside the receipt, best-effort:
                     * the pane is open and the answer below stands whatever
                     * happens here, and a report that could not land leaves
                     * the row honestly UNREPORTED — `@worktree:`'s refusal
                     * counts such rows out loud rather than guessing. */
                    let mut sharing = None;
                    if let Some(checkout) = seated
                        && let Ok((moved, _)) =
                            actor.worker_seated(team_id, &new_pane, &checkout, now_ms)
                    {
                        rang(moved);
                        /* Two workers in one folder (t-68069) are said in
                         * the answer. A summons that did not choose it was
                         * refused before the plan (t-133029); this one said
                         * `--shared` or inherited the tree. Read off the rows
                         * the report above just wrote. */
                        sharing = worker_named(&decided.reply.stdout).and_then(|worker| {
                            let image = actor.view().ok()?;
                            let others =
                                image.ledger().workers_sharing_checkout(&checkout, &worker);
                            Some((checkout, others))
                        });
                    }
                    // The pane really opened. NOW the receipt may be written —
                    // the failure arms are the whole reason it could not be
                    // written earlier (`Decided::receipt`).
                    match actor.serve_receipt(Box::new(decided.clone()), now_ms) {
                        Ok((moved, _)) => rang(moved),
                        Err(why) => return refused_by_runtime(why),
                    }
                    answer(match sharing {
                        Some((checkout, others)) => {
                            with_shared_checkout(decided.reply, &checkout, &others)
                        }
                        None => decided.reply,
                    })
                }
                Ok(None) => {
                    // The host refused to spawn. The refusal is itself the
                    // evidence the journal keeps: the backend answered and
                    // said no, so nothing started.
                    settle_unstarted(actor, lease, HostEffectFailure::Refused, now_ms);
                    let reason = host_failure.as_ref().map_or_else(
                        || "could not open a pane".to_string(),
                        |failure| failure.to_string(),
                    );
                    if let (Some(prepared), Some(failure)) =
                        (reseating.as_ref(), host_failure.as_ref())
                        && failure.permanent
                    {
                        match actor.finish_sleeping_reseat(
                            &prepared.worker,
                            &failure.reason,
                            now_ms,
                        ) {
                            Ok(_) => rang(true),
                            Err(why) => return refused_by_runtime(why),
                        }
                    }
                    if implicit.is_some() {
                        roll_back_unopened_summon(actor, &decided, now_ms, &reason)
                    } else {
                        roll_back_the_seat(actor, minted.as_deref(), now_ms, &reason)
                    }
                }
                Err(why) => {
                    // The fence refused to run the host at all — the source
                    // incarnation moved or the destination filled between the
                    // plan and the walk. Nothing started, provably: the fence
                    // is the tombstone.
                    settle_unstarted(actor, lease, HostEffectFailure::Refused, now_ms);
                    roll_back_the_seat(
                        actor,
                        minted.as_deref(),
                        now_ms,
                        &format!("the pane changed while the worker was starting ({why:?})"),
                    )
                }
            }
        }
        Effect::WorkerTerminal {
            seat,
            incarnation,
            stop,
            lines,
            handover,
        } => {
            let unobserved = || match actor.release_unobserved(Box::new(decided.clone()), now_ms) {
                Ok(reply) => {
                    rang(true);
                    answer(reply)
                }
                Err(why) => refused_by_runtime(why),
            };
            let Some(incarnation) = incarnation else {
                return if stop.is_none() {
                    unobserved()
                } else {
                    refused("worker is gone")
                };
            };
            let term = incarnation.term;
            let generation = incarnation.capability;
            // Prove the actor's planned incarnation before even reading it.
            let still_ours = || {
                let mut tables = crate::agent_teams::teams();
                crate::agent_teams::authorized_team_mut(&mut tables, team_id, pane, pane_token)
                    .is_some()
                    && crate::agent_teams::authorized_team_mut(
                        &mut tables,
                        &seat.team,
                        &seat.pane,
                        &generation,
                    )
                    .is_some_and(|team| team.term_of(&seat.pane) == Some(term))
            };
            if !still_ours() {
                return if stop.is_none() {
                    unobserved()
                } else {
                    refused("worker changed before its terminal was retired")
                };
            }
            let screen = if stop.is_none() {
                host.capture(term).map(|tail| screen_tail(&tail, lines))
            } else {
                None
            };
            let archived = screen.is_some();
            let settled = if !still_ours() {
                Err(RuntimeError::AuthorityRejected)
            } else if let Some(plan) = handover.as_ref() {
                settle_handover_terminal(host, actor, &decided, plan, term, now_ms)
            } else {
                actor.worker_terminal_settled(decided.effect.clone(), screen, now_ms)
            };
            let (state, _) = match settled {
                Ok(answer) => answer,
                Err(RuntimeError::AuthorityRejected) if stop.is_none() => return unobserved(),
                Err(why) => return refused_by_runtime(why),
            };
            rang(true);
            if state == zerocode_core::orchestration::WorkerState::Released {
                let mut tables = crate::agent_teams::teams();
                let Some(target) = crate::agent_teams::authorized_team_mut(
                    &mut tables,
                    &seat.team,
                    &seat.pane,
                    &generation,
                )
                .filter(|target| target.term_of(&seat.pane) == Some(term)) else {
                    return refused("worker changed while its terminal was being retired");
                };
                target.remove_pane(&seat.pane);
                drop(tables);
                host.close(term);
                // What the worker handed in is kept before anything else can take
                // its checkout (t-32798): asynchronous, and idempotent.
                hand_in_keep::note_release(&seat.worker);
            }
            let reply = zerocode_core::agent_teams::Reply::ok(format!(
                "{}\n",
                if stop.is_some() {
                    serde_json::json!({"workerId": seat.worker, "state": state.as_str(), "outcome": "stopped"})
                } else {
                    serde_json::json!({"workerId": seat.worker, "state": state.as_str(), "archived": archived})
                }
            ));
            if let Some(key) = decided.receipt.clone()
                && let Err(why) = actor.remember_served(key, reply.stdout.clone(), now_ms)
            {
                return refused_by_runtime(why);
            }
            answer(reply)
        }
        Effect::CaptureSeat {
            team,
            pane: seat,
            lines,
        } => {
            /* A read by SEAT — another leader's pane, resolved against the
             * table that holds it rather than the caller's (t-2512). The
             * same shape as the ordinary read below: remember the incarnation
             * first, capture with no lock held, then prove the seat still
             * names the same terminal before the screen is answered. No
             * receipt: `worker-read` is a `HostRead`. */
            let resolve = || {
                let tables = crate::agent_teams::teams();
                tables.get(&team).and_then(|held| held.term_of(&seat))
            };
            let Some(term) = resolve() else {
                return refused("worker is gone");
            };
            match host.capture(term) {
                Some(tail) => {
                    let reply = capture_reply_of(&decided, &screen_tail(&tail, lines));
                    if resolve() != Some(term) {
                        return refused("worker changed while its screen was read — ask again");
                    }
                    answer(reply)
                }
                None => refused("worker is gone"),
            }
        }
        /* A landing check (t-34501 stage 3). The window merges the head in a throwaway checkout
         * of the compare ref and runs the project's check there. The verb answers the first
         * word the check has — the merge's evidence, or `started` when the check runs on — and
         * the evidence follows as the ledger's letter. The answer is filed as the receipt, so
         * a retry with the same name is told the same thing and nothing runs twice. */
        Effect::LandCheck(ask) => {
            let Some(root) = land_check_root() else {
                return refused("the orchestration data root is not open");
            };
            match crate::land_check::carry(&root, &ask, now_ms) {
                Ok(said) => {
                    let text = format!("{said}\n");
                    if let Some(key) = decided.receipt.clone()
                        && let Err(why) = actor.remember_served(key, text.clone(), now_ms)
                    {
                        return refused_by_runtime(why);
                    }
                    answer(zerocode_core::agent_teams::Reply::ok(text))
                }
                Err(why) => refused(why),
            }
        }
        /* The integration queue (t-45315). The ledger judged the press; the window does its git
         * and hands every record back through the actor, which judges it again against the
         * batch's records. The answer is filed as the receipt, as land-check's is. */
        Effect::LandBatch(ask) => {
            let Some(root) = land_check_root() else {
                return refused("the orchestration data root is not open");
            };
            let held = land_batches_of(&ask.run);
            match crate::land_batch::carry(&root, &ask, &held, now_ms) {
                Ok(said) => {
                    let text = format!("{said}\n");
                    if let Some(key) = decided.receipt.clone()
                        && let Err(why) = actor.remember_served(key, text.clone(), now_ms)
                    {
                        return refused_by_runtime(why);
                    }
                    answer(zerocode_core::agent_teams::Reply::ok(text))
                }
                Err(why) => refused(why),
            }
        }
        /* A stray process, listed or ended (t-78914). The window reads the table, asks the
         * protection judgment and signals one pid at a time; an end call's line goes to its run
         * as the ledger's own letter, once under its receipt. The answer is filed as the receipt,
         * so a retry with the same name is told the same thing and nothing is signalled twice. */
        Effect::ProcessSweep(ask) => {
            let caller = crate::agent_teams::teams()
                .get(team_id)
                .and_then(|team| team.term_of(pane));
            let roots = host.kill_roots(caller);
            let trees = crate::process_sweep::coordinator_trees(ask.coordinator_seats(), host);
            match crate::process_sweep::carry(&ask, roots, &trees, team_id, pane) {
                Ok(carried) => {
                    if let Some(filed) = carried.filed {
                        match actor.observation_once(
                            Some(filed.run.clone()),
                            format!("run:{}", filed.run),
                            filed.line,
                            Some(filed.receipt),
                            now_ms,
                        ) {
                            Ok((moved, _)) => rang(moved),
                            Err(_) => note_ledger_unwritten("a process-sweep line"),
                        }
                    }
                    let text = format!("{}\n", carried.said);
                    if let Some(key) = decided.receipt.clone()
                        && let Err(why) = actor.remember_served(key, text.clone(), now_ms)
                    {
                        return refused_by_runtime(why);
                    }
                    answer(zerocode_core::agent_teams::Reply::ok(text))
                }
                Err(why) => refused(why),
            }
        }
        /* One checkout's evidence, assembled where the sources live.
         *
         * The decision named the tree; this resolves it and reads. Three
         * things are deliberately NOT here. No test is run — the receipts are
         * whatever the verifier already wrote. No GitHub call is made — `ci`
         * comes back unsupported and says so. And nothing is written: the
         * authority store is opened read-only and never created, so a window
         * that has none answers "there is no store" instead of making one.
         *
         * A refusal is the structured shape the sections use, not a bare
         * sentence: this verb's whole contract is that a caller can tell an
         * absence from a failure.
         */
        Effect::WorktreeEvidence { checkout } => {
            let own = crate::agent_teams::teams()
                .get(team_id)
                .and_then(|team| team.term_of(pane))
                .and_then(|term| host.worktree_of(term));
            match crate::worktree_evidence_runtime::for_seat(checkout, own, now_ms) {
                Ok(evidence) => match serde_json::to_string(&evidence) {
                    Ok(said) => answer(capture_reply_of(&decided, &said)),
                    Err(_) => refused("the evidence could not be written as JSON"),
                },
                Err(why) => refused(zerocode_core::orchestration::evidence_refusal(
                    why.code,
                    why.message,
                    why.retryable,
                )),
            }
        }
        /* A worker's conversation as structured turns (t-6742).
         *
         * The plan named the file: the worker ROW's own reported session,
         * never the pane's current one (a pane is reused; a row is not) and
         * never the screen a release archived. The window reads it with the
         * conversation view's own reader, walking back a bounded number of
         * chunks, and core shapes what was read — masked, cut at its caps,
         * the newest turns kept. Nothing is written and nothing remembered:
         * a read, like `worker-read`, and no receipt for the same reason.
         * A file the window cannot open is said as unavailable, without
         * the path — the row's session is private (`worker-show` hides it
         * for the same reason). */
        Effect::WorkerTranscript {
            worker,
            agent,
            path,
            ask,
        } => match crate::cmd::terminal::transcript_turns_back(std::path::Path::new(&path), &ask) {
            Ok((records, scan)) => {
                let shaped =
                    zerocode_core::worker_transcript::shape(&worker, &agent, &records, scan, &ask);
                answer(capture_reply_of(&decided, &shaped.render(ask.json)))
            }
            Err(why) => refused(format!(
                "{}: worker {worker}'s transcript could not be read — {why}",
                zerocode_core::worker_transcript::UNAVAILABLE
            )),
        },
        Effect::Capture { term, lines } => {
            let Some(worker) = decided.releasing.clone() else {
                // An ordinary read. No lock is held across it: a capture
                // reaches the pty, and holding the table across it would
                // block every other agent in the window behind one screen.
                //
                // Remember both halves of the target incarnation first. A
                // respawn may reuse the pane name (and, after a process
                // restart, even a terminal number); its unlogged capability is
                // the generation that distinguishes the replacement.
                let target_pane = {
                    let tables = crate::agent_teams::teams();
                    tables.get(team_id).and_then(|team| {
                        team.panes()
                            .find(|one| one.term == term)
                            .map(|one| one.id.clone())
                    })
                };
                let Some(target_pane) = target_pane else {
                    return refused("worker is gone");
                };
                let Some(target_generation) =
                    crate::agent_teams::current_pane_capability(team_id, &target_pane)
                else {
                    return refused("worker is gone");
                };
                return match host.capture(term) {
                    Some(tail) => {
                        let reply = capture_reply_of(&decided, &screen_tail(&tail, lines));
                        /* The screen came back; now prove it still belongs to
                         * the request that captured it.
                         *
                         * BOTH checks matter. The caller capability may have
                         * rotated while the request was in flight, and the
                         * target pane may have been respawned behind the same
                         * name. The target's token is checked with the same
                         * constant-time authorization door as a request, then
                         * its exact terminal is checked too. A missing token is
                         * not guessed through.
                         *
                         * The receipt is filed while this table guard still
                         * pins both incarnations. The lock order is the file's
                         * established one — team table, then ledger — and no
                         * host call happens under either. */
                        let mut tables = crate::agent_teams::teams();
                        let caller_is_same = crate::agent_teams::authorized_team_mut(
                            &mut tables,
                            team_id,
                            pane,
                            pane_token,
                        )
                        .is_some();
                        let target_is_same = crate::agent_teams::authorized_team_mut(
                            &mut tables,
                            team_id,
                            &target_pane,
                            &target_generation,
                        )
                        .is_some_and(|team| team.term_of(&target_pane) == Some(term));
                        if !caller_is_same || !target_is_same {
                            return refused("worker changed while its screen was read — ask again");
                        }
                        /* Unreachable since `worker-read` became a
                         * `Doing::HostRead`: a read that writes nothing down
                         * is refused a retry name before it ever gets here, so
                         * `decided.receipt` is always `None` on this road. Left
                         * standing rather than deleted because the refusal is
                         * new and the shape of this arm is not — if a later
                         * verb reads a host AND files receipts, this is where
                         * it would go. */
                        drop(tables);
                        if let Some(key) = decided.receipt.clone() {
                            match actor.remember_served(key, reply.stdout.clone(), now_ms) {
                                Ok(_) => rang(true),
                                Err(why) => return refused_by_runtime(why),
                            }
                        }
                        answer(reply)
                    }
                    None => refused("worker is gone"),
                };
            };
            // A release. The read happens FIRST and its answer is kept, and
            // only then is the terminal closed — that order is the whole
            // difference between a release and a close, and it is why the two
            // are one verb.
            // The SEAT, not a bare pane id. A pane id is unique only inside
            // its team — every team numbers its first teammate `%2` — and the
            // worker row carries the team for exactly this reason. Read from
            // the actor's snapshot: the seat was true at the revision that
            // planned this release, and everything below re-proves the
            // incarnation before acting on it.
            let seat = actor.view().ok().and_then(|image| {
                image
                    .ledger()
                    .runs()
                    .iter()
                    .find_map(|run| run.worker(&worker))
                    .map(|one| (one.team.clone(), one.pane.clone()))
            });
            let screen = host.capture(term).map(|tail| screen_tail(&tail, lines));

            /* Reading a screen takes time, and everything can move while it
             * does. So the table is taken AGAIN and what comes next is checked
             * against the incarnation this read belonged to.
             *
             * Two defects lived in the version without these checks, and both
             * were found by review rather than by a failing test:
             *
             * · It removed the pane id from EVERY team. Pane ids repeat across
             *   teams, so releasing team A's `%2` silently unseated team B's
             *   live `%2` — and a worker with no seat can never be settled by
             *   `terminal_gone` again: its dispatch stays open for the rest of
             *   the session.
             *
             * · It acted on a stale incarnation. A `respawn-pane` during the
             *   capture keeps the pane id and replaces the terminal behind it,
             *   so the release would mark the ledger released, delete the
             *   REPLACEMENT pane, and close only the old term — retiring a
             *   worker that had just been started.
             *
             * A read that cannot be completed is `release_unknown`, which is
             * the state this road already had for "we asked and were not
             * answered". It is the honest answer here too: the terminal is left
             * alone rather than a retirement being claimed that did not happen.
             */
            let retiring = {
                let mut tables = crate::agent_teams::teams();
                let still_ours =
                    crate::agent_teams::authorized_team_mut(&mut tables, team_id, pane, pane_token)
                        .is_some();
                let same_incarnation = seat.as_ref().is_some_and(|(team, seat_pane)| {
                    tables.get(team).and_then(|held| held.term_of(seat_pane)) == Some(term)
                });
                screen.is_some() && still_ours && same_incarnation
            };
            /* The settlement goes through the actor's door — and the table is
             * NOT held across that call: the actor takes the table itself for
             * other requests, and a caller that held it while waiting on the
             * mailbox would deadlock the window. The pane's removal below
             * re-proves the incarnation after the door answers; a respawn
             * that lands in between leaves the replacement pane standing,
             * which is the honest side to fail on. */
            let settled = actor.release_settled(
                worker.clone(),
                match retiring {
                    true => screen,
                    false => None,
                },
                now_ms,
            );
            let now = match settled {
                Ok((state, _)) => {
                    rang(true);
                    state
                }
                Err(why) => return refused_by_runtime(why),
            };
            let removed = retiring
                && seat.as_ref().is_some_and(|(team, seat_pane)| {
                    let mut tables = crate::agent_teams::teams();
                    let current = tables.get(team).and_then(|held| held.term_of(seat_pane));
                    match current == Some(term) {
                        true => {
                            if let Some(held) = tables.get_mut(team) {
                                held.remove_pane(seat_pane);
                            }
                            true
                        }
                        false => false,
                    }
                });
            if removed {
                // The pane's tree is read while its child still stands, so what
                // the close leaves running is ended by the pids the window
                // started for it on the beats after (t-94842).
                let tree = host
                    .exit_witness(term)
                    .map(|witness| release_reap::tree_before_close(&witness));
                // Outside every lock. The window's close walks back into
                // `forget_term`, which takes the team table — calling it under
                // that guard froze the whole window once.
                host.close(term);
                if let Some(tree) = tree {
                    release_reap::watch(&format!("worker {worker}"), term, tree, now_ms);
                }
            }
            // A release is a read AND a close, and both have now happened —
            // so this is the moment its receipt becomes true. The answer filed
            // is the one this arm built, not the empty one `plan` wrote before
            // the screen was in hand.
            let said = zerocode_core::agent_teams::Reply::ok(format!(
                "{}\n",
                serde_json::json!({
                    "workerId": worker,
                    "state": now.as_str(),
                    "archived": retiring,
                })
            ));
            if let Some(key) = decided.receipt.clone() {
                match actor.remember_served(key, said.stdout.clone(), now_ms) {
                    Ok(_) => rang(true),
                    Err(why) => return refused_by_runtime(why),
                }
            }
            answer(said)
        }
        // A stop. The ledger has already written the attempt off — that is what
        // `worker-stop` means and it happens before this — so the terminal has
        // to actually end, or the record and the screen say different things
        // about the same worker. Until this arm existed they did: the ledger
        // spent the attempt and marked the worker released, and the agent read
        // `this window cannot carry out Close` while the pane stayed open.
        Effect::Close {
            pane: gone_pane,
            term,
        } => {
            /* The pane leaves the table only while it still means THIS term.
             * The plan ran one hop ago on the actor's thread; a respawn in
             * the hop keeps the pane id and replaces the terminal behind it,
             * and removing — worse, closing — the replacement would retire an
             * agent that just started. A mismatch refuses WITHOUT touching
             * the host; a team already dissolved has no pane left to remove
             * and its terminal died with it, so the close below is a no-op
             * the host can absorb. */
            {
                let mut tables = crate::agent_teams::teams();
                if let Some(team) = tables.get_mut(team_id) {
                    match team.term_of(&gone_pane) == Some(term) {
                        true => team.remove_pane(&gone_pane),
                        false => {
                            return refused(
                                "the pane changed while the worker was being stopped — ask again",
                            );
                        }
                    }
                }
            }
            // Outside every lock: the window's close walks back into
            // `forget_term`, which takes the team table. Calling it under
            // that guard froze the whole window once (live report
            // 2026-08-17), which is why the release arm above does the same
            // thing in the same order.
            host.close(term);
            match actor.serve_receipt(Box::new(decided.clone()), now_ms) {
                Ok((moved, _)) => rang(moved),
                Err(why) => return refused_by_runtime(why),
            }
            answer(decided.reply)
        }
        /* A `dispatch --inject`: the preamble pasted at the worker's own
         * terminal. The attachment was made durable on the actor's thread and
         * stands whatever happens here — the paste is delivery, not
         * authority, and a pane that dies in the hop is settled by
         * `terminal_gone` like any other death. The receipt is filed only
         * once the paste has actually landed, so a caller that never heard
         * back retries into the attach guard's own sentence rather than into
         * a second attempt. `host.paste` is the liveness check: a respawn
         * retires the term it replaces, and a retired term answers false.
         *
         * The sanitizing happens HERE, where a fake host can witness it: a
         * task's spec is prose nobody vetted for key grammar, and an escape
         * left in it would close the window's paste envelope early and have
         * the rest read as live typing. Made inert on this side of the trait,
         * every host — real or fake — receives text that cannot steer a
         * terminal, and the window's own paste road (which sanitizes again,
         * idempotently) only adds the envelope the pane really asked for. */
        Effect::Paste { term, text } => {
            // A pane whose exact launch zo refused holds a program that will
            // not run this briefing (t-2773): the window says why instead of
            // typing at it. The attach stands, as it does for a paste the
            // terminal lost — the refusal is the pane's, not the task's.
            if let Some(why) = host.delivery_refusal(term) {
                return refused(format!(
                    "{why} — the dispatch stands; give the pane a launch zo can honour, \
                     or stop the worker"
                ));
            }
            if !host.paste(term, &zerocode_pty::sanitize_paste(&text)) {
                return refused(
                    "the terminal is gone, so the preamble was not pasted — the \
                     dispatch stands, and the pane's death will settle it",
                );
            }
            match actor.serve_receipt(Box::new(decided.clone()), now_ms) {
                Ok((moved, _)) => rang(moved),
                Err(why) => return refused_by_runtime(why),
            }
            answer(decided.reply)
        }
        // The ledger plans no other effect. Said rather than silently
        // ignored, so the day one is added and this arm is not, an agent is
        // told instead of being handed a success it did not get.
        other => refused(format!("this window cannot carry out {other:?}")),
    }
}

/// Put a minted worker row back and refuse — the shared tail of every road
/// where the pane this plan asked for never opened.
///
/// The rollback is best-effort ON PURPOSE: the refusals it rides already
/// carry the honest answer, and a rollback the actor cannot take (the seat
/// somehow open, the store refusing) leaves a row the restart sweep or a
/// person's `worker-stop` can still reach. An empty `why` answers with the
/// caller's own sentence already built — the runtime-error road uses it.
fn roll_back_the_seat(
    actor: &RuntimeActor,
    minted: Option<&str>,
    now_ms: i64,
    why: &str,
) -> zerocode_hookd::TeamAnswer {
    if let Some(worker) = minted
        && let Ok((moved, _)) = actor.seat_never_opened(worker, now_ms)
    {
        rang(moved);
    }
    refused(why)
}

fn roll_back_unopened_summon(
    actor: &RuntimeActor,
    decided: &Decided,
    now_ms: i64,
    why: &str,
) -> zerocode_hookd::TeamAnswer {
    if let Some(prepared) = decided.prepared_worker_start.as_ref()
        && let Ok((moved, _)) = actor.worker_start_never_opened(prepared, now_ms)
    {
        rang(moved);
    }
    refused(why)
}

/// [`roll_back_the_seat`] for a pane that was cut and settled, then closed
/// because its worker never got ready: the split `operation_id` is taken back
/// as retryable in the same write, or the request that asked for it would
/// meet "already cut once" under every name it can spell (t-76890).
///
/// Best-effort like its sibling: the refusal it rides carries the answer, and
/// a write the store refuses leaves the row for the restart sweep.
fn roll_back_the_unready_seat(
    actor: &RuntimeActor,
    minted: Option<&str>,
    operation_id: &str,
    now_ms: i64,
    why: &str,
) -> zerocode_hookd::TeamAnswer {
    let tombstone = digest(
        b"zerocode.orchestration.split-unready-tombstone.v1",
        &[operation_id.as_bytes()],
    );
    if let Ok((moved, _)) =
        actor.seat_never_ready(minted.unwrap_or_default(), operation_id, tombstone, now_ms)
    {
        rang(moved);
    }
    refused(why)
}

/// Settle a walked lease as not-started, with the fence as its tombstone.
///
/// Best-effort like the rollback beside it: the caller is already refusing,
/// and a settlement the store refuses leaves the operation for the next
/// boot's reconciliation road rather than losing it.
/// The one name a fenced split's tombstone has.
///
/// Read twice — once to build the result a lease is finished with, once to
/// settle the permit that comes out of it — and they must be the same value
/// or the journal refuses the settlement it was handed. One function so
/// there is one answer.
fn split_tombstone(operation_id: &str) -> String {
    digest(
        b"zerocode.orchestration.split-fenced-tombstone.v1",
        &[operation_id.as_bytes()],
    )
}

/// Settle a permit this window holds and has no road for.
///
/// The INNER door. It takes the bare permit rather than a lease because the
/// lease's pairing dance proves that a result belongs to a lease, and a
/// permit needs no such proof: the actor's own `require_permit` compares the
/// row revision the permit names. Every arm that ends up holding a permit
/// and nowhere to walk ends here — which is what makes "every arm settles"
/// a shape rather than a habit.
fn settle_permit_unstarted(
    actor: &RuntimeActor,
    permit: EffectPermit,
    failure: HostEffectFailure,
    now_ms: i64,
) {
    let tombstone = split_tombstone(permit.operation_id());
    /* Retryable, due at once. The beat asks again under a DETERMINISTIC
     * name (`beat-{task}-{attempt}`), and a spawn that failed once — a full
     * pty table, a fork refusal, a pane that moved mid-walk — is not a
     * request that must never run: `retryable: false` here would pin that
     * name to `Refused` forever, silently parking the task and every task
     * behind it. The journal re-proves everything on the next attempt. */
    if let Err(_why) = actor.settle_effect(
        permit,
        EffectSettlement::NotStarted {
            failure,
            tombstone_digest: tombstone,
            retryable: true,
            retry_not_before_ms: Some(now_ms.saturating_add(1)),
            settled_at_ms: now_ms,
        },
    ) {
        /* Still best-effort — the caller is already refusing — but no longer
         * SILENT: this was the one settlement of its kind with no sentence
         * anywhere when the disk refused it, and unlike a terminal's, the
         * permit is spent, so this window cannot try again. */
        note_ledger_unwritten("a failed spawn's settlement");
    }
}

/// The OUTER door: the same settlement, reached with a lease in hand.
fn settle_unstarted(
    actor: &RuntimeActor,
    lease: crate::durable_split::SplitLease,
    failure: HostEffectFailure,
    now_ms: i64,
) {
    let binding = lease.binding().clone();
    let tombstone = split_tombstone(binding.operation_id());
    let Ok(result) = SplitEffectResult::not_started(&binding, failure, tombstone) else {
        return;
    };
    match lease.finish(result) {
        Ok((permit, _)) => settle_permit_unstarted(actor, permit, failure, now_ms),
        Err(returned) => {
            /* The settlement result itself would not pair with the permit —
             * nothing further can be settled from this window. The
             * abandonment is explicit and final here: the operation stays
             * open for the next boot's road, which is the honest remainder.
             * It is SAID rather than dropped, so that every unsaid drop
             * stays loud. */
            let (lease, _why) = *returned;
            lease.abandon("a not-started settlement would not pair with its permit");
        }
    }
}

/// The last `lines` lines of a screen.
///
/// `capture-pane` answers a whole screen and the ledger's `--lines` asks for
/// less of it. Trimmed here rather than in the host, because the host is the
/// tmux road's too and its answer is already the right one for that road.
/// [`capture_reply`] fills the placeholder in a tmux plan. Ours is a
/// [`Decided`], which is the same two fields plus one — so it is handed the
/// pair it actually reads rather than being taught a second type.
fn capture_reply_of(decided: &Decided, tail: &str) -> zerocode_core::agent_teams::Reply {
    capture_reply(
        &zerocode_core::agent_teams::Planned {
            effect: decided.effect.clone(),
            reply: decided.reply.clone(),
        },
        tail,
    )
}

fn screen_tail(tail: &str, lines: usize) -> String {
    let held: Vec<&str> = tail.lines().collect();
    held[held.len().saturating_sub(lines)..].join("\n")
}

/// The worker a `worker-start` answer named, for the rollback.
///
/// Read back out of the reply rather than threaded through the plan: the plan's
/// job is to decide, and giving it a second output channel for one caller's
/// undo would put a rollback concern inside a pure function.
fn worker_named(stdout: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(stdout)
        .ok()?
        .get("workerId")?
        .as_str()
        .map(str::to_string)
}

/// A `worker-start` answer that names the other workers already seated in
/// the checkout its pane opened in (t-68069): `sharedCheckout` beside the
/// answer's own fields, and one line on stderr for a coordinator reading
/// the text. With nobody beside it, or an answer that is not an object,
/// the answer is left as it is.
///
/// On 2026-10-21 two workers shared one checkout; after a tab closed, one
/// pane was continued and ran its neighbour's conversation, for an agent's
/// own "continue" picks the newest conversation of its folder.
pub(crate) fn with_shared_checkout(
    mut reply: zerocode_core::agent_teams::Reply,
    checkout: &str,
    sharing: &[(String, String, String)],
) -> zerocode_core::agent_teams::Reply {
    if sharing.is_empty() {
        return reply;
    }
    let Ok(mut body) = serde_json::from_str::<serde_json::Value>(&reply.stdout) else {
        return reply;
    };
    let Some(object) = body.as_object_mut() else {
        return reply;
    };
    let workers: Vec<_> = sharing
        .iter()
        .map(|(run, worker, agent)| {
            serde_json::json!({ "run": run, "workerId": worker, "agent": agent })
        })
        .collect();
    object.insert(
        "sharedCheckout".to_string(),
        serde_json::json!({ "checkout": checkout, "workers": workers }),
    );
    reply.stdout = format!("{body}\n");
    let names: Vec<String> = sharing
        .iter()
        .map(|(run, worker, _)| format!("{worker} ({run})"))
        .collect();
    reply.stderr.push_str(&format!(
        "this worker shares the checkout {checkout} with {} — an agent's own continue picks \
         the newest conversation of its folder, which may be a neighbour's; --worktree gives \
         each worker a folder of its own\n",
        names.join(", ")
    ));
    reply
}

fn answer(reply: zerocode_core::agent_teams::Reply) -> zerocode_hookd::TeamAnswer {
    zerocode_hookd::TeamAnswer {
        stdout: reply.stdout,
        stderr: reply.stderr,
        exit_code: reply.exit_code,
    }
}

/* ---- federation: the wire ---------------------------------------------
 *
 * One ledger per machine, so this whole section is about the far side of
 * an ssh. The transport is deliberately narrow: HTTP/1.1 over a loopback
 * TCP address — the远 server is reached through an ssh tunnel
 * (`ssh -L 7791:127.0.0.1:<port> box`), so no plaintext ever leaves the
 * machine and no TLS stack rides along for it. The address book and the
 * home identity live under the data root's `federation/` directory; the
 * identity is minted once and holds, because it is the OWNERSHIP key the
 * far ledger checks per dispatch. */

/// The one protocol this window speaks. The original negotiates v1/v2/v3
/// off a capability list; our v1 already carries what its v2 added
/// (coordinator control mail rides `federation-import` from the first
/// day), so the number exists for the FUTURE: a newer home names a higher
/// one, is refused by name, and lowers — no capability table to drift.
pub(crate) const FEDERATION_PROTOCOL: u64 = 1;

/// Where the machine's federation files live.
fn federation_root() -> Option<std::path::PathBuf> {
    BLACKBOX.get().map(|root| root.join("federation"))
}

/// This machine's federation identity, minted on first use and held.
/// 64 hex chars, file mode 0600 — the same trust boundary as the hook
/// token: same OS user, same secrets.
///
/// Held, not rotated, and carried without a nonce — and that is a decision,
/// not an omission. The wire's retry road IS replay: `receive_federation_call`
/// answers 503 when the window is slow and the home resends the same durable
/// request, `attach` lands on one `--retry-request` name so a replayed summons
/// answers the standing seat, and `pull`/`ack`/`import` are cursored by
/// sequence. A nonce that refused a duplicate would refuse the retry, and the
/// seen-nonce window it needs is per-home state this side deliberately does not
/// keep. An expiry needs a clock two machines do not share and a renewal verb
/// on a wire whose only distribution channel is a person pasting
/// `federation-invite` output.
///
/// What replay would buy an attacker is bounded by the transport instead:
/// someone placed to capture a request already holds the loopback socket, which
/// is this same OS user — the boundary the 0600 above names, and the one
/// [`loopback_only`] exists to keep. The remote leg is ssh's, and ssh already
/// gives confidentiality, integrity and anti-replay. The blast radius is
/// narrowed independently: `federation-invite` derives a one-way scoped bearer
/// that the bridge accepts only on `/federation`. A bridge-wide token from an
/// older invite remains accepted there during migration, but new homes no
/// longer receive the key to `/hook`, `/agent-teams` or `/browser`.
pub(crate) fn home_identity() -> Option<String> {
    let root = federation_root()?;
    let path = root.join("identity");
    if let Ok(held) = std::fs::read_to_string(&path) {
        let held = held.trim().to_string();
        if !held.is_empty() {
            return Some(held);
        }
    }
    let minted = crate::hooks::random_token()?;
    std::fs::create_dir_all(&root).ok()?;
    std::fs::write(&path, &minted).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Some(minted)
}

/// One worker server the home can name: a canonical numeric loopback (or SSH
/// tunnel) address and the far window's transport token.
#[derive(Clone, serde::Deserialize)]
pub(crate) struct ServerEntry {
    pub addr: String,
    pub token: String,
}

impl std::fmt::Debug for ServerEntry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The address is routing metadata, but the bearer is private transport
        // material. Keep the same diagnostic shape as ProviderSession: retain
        // its byte size without putting the secret in a debug log.
        formatter
            .debug_struct("ServerEntry")
            .field("addr", &self.addr)
            .field("token_bytes", &self.token.len())
            .finish()
    }
}

/// The address book: `federation/servers.json`, `{"<name>": {"addr":
/// "127.0.0.1:7791", "token": "…"}}`. Read per use — an edit lands on the
/// next call, and a book that fails to parse reads as empty rather than
/// half-read. New entries are canonical numeric endpoints; older entries stay
/// visible so `federation-servers` can explain how to migrate them.
pub(crate) fn server_book() -> std::collections::HashMap<String, ServerEntry> {
    federation_root()
        .and_then(|root| std::fs::read_to_string(root.join("servers.json")).ok())
        .and_then(|held| serde_json::from_str(&held).ok())
        .unwrap_or_default()
}

/// A minimal HTTP/1.1 POST to a loopback address. `Connection: close`, so
/// the read runs to EOF and no keep-alive state survives a call.
fn http_post(
    addr: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
    read_timeout: std::time::Duration,
) -> Result<(u16, String), String> {
    use std::io::{Read as _, Write as _};
    let mut stream = std::net::TcpStream::connect(addr)
        .map_err(|why| format!("could not reach {addr}: {why}"))?;
    stream
        .set_read_timeout(Some(read_timeout))
        .map_err(|why| format!("socket refused a deadline: {why}"))?;
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream
        .write_all(request.as_bytes())
        .map_err(|why| format!("could not write to {addr}: {why}"))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|why| format!("could not read from {addr}: {why}"))?;
    let text = String::from_utf8_lossy(&raw);
    let mut lines = text.splitn(2, "\r\n\r\n");
    let head = lines.next().unwrap_or_default();
    let body = lines.next().unwrap_or_default().to_string();
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| format!("no HTTP status from {addr}"))?;
    Ok((status, body))
}

/// One federation call to a named server, addressed by the book and signed
/// by this machine's identity. The far refusal comes back verbatim.
fn call_server(
    server: &str,
    body: &serde_json::Value,
    read_timeout: std::time::Duration,
) -> Result<serde_json::Value, String> {
    let book = server_book();
    let entry = book.get(server).ok_or_else(|| {
        format!(
            "unknown federation server: {server} — add it to federation/servers.json \
             beside this window's data"
        )
    })?;
    let endpoint = canonical_server_address(server, &entry.addr)?;
    let home = home_identity().ok_or("this machine could not mint a federation identity")?;
    let (status, said) = http_post(
        &endpoint.to_string(),
        zerocode_hookd::FEDERATION_PATH,
        &[
            (zerocode_hookd::HOOK_TOKEN_HEADER, entry.token.as_str()),
            (zerocode_hookd::FEDERATION_HOME_HEADER, home.as_str()),
        ],
        &body.to_string(),
        read_timeout,
    )?;
    if status != 200 {
        let migration = legacy_federation_token_warning(server, &entry.token)
            .map(|warning| format!("; {warning}"))
            .unwrap_or_default();
        return Err(format!("{server} answered {status}: {said}{migration}"));
    }
    serde_json::from_str(&said).map_err(|_| format!("{server} answered non-JSON: {said}"))
}

/// The home half of `worker-start --on`: walk the wire, and keep the
/// reservation honest either way — the receipt is served only when the far
/// side answered whole, and an attach that never landed is unwound so the
/// task goes back to ready.
fn federation_attach_from_home(
    actor: &RuntimeActor,
    decided: Decided,
    prepared: zerocode_core::orchestration::PreparedRemoteStart,
    now_ms: i64,
) -> zerocode_hookd::TeamAnswer {
    let asked = serde_json::json!({
        "verb": "attach",
        "protocol": FEDERATION_PROTOCOL,
        "dispatch": prepared.dispatch,
        "agent": prepared.agent,
        "prompt": prepared.prompt,
        "model": prepared.model,
        "effort": prepared.effort,
        "timeoutMs": prepared.timeout_ms,
    });
    let attach_deadline =
        std::time::Duration::from_millis(u64::from(prepared.timeout_ms).saturating_add(15_000));
    match call_server(&prepared.server, &asked, attach_deadline) {
        Ok(remote) => {
            /* The far side answered whole. NOW the receipt may be written —
             * a receipt filed before this moment would replay a reservation
             * the abort below may have already unwound. */
            match actor.serve_receipt(Box::new(decided.clone()), now_ms) {
                Ok((moved, _)) => rang(moved),
                Err(why) => return refused_by_runtime(why),
            }
            let mut said: serde_json::Value = serde_json::from_str(&decided.reply.stdout)
                .unwrap_or_else(|_| serde_json::json!({}));
            said["stage"] = serde_json::Value::from("ready");
            said["remote"] = remote;
            answer(zerocode_core::agent_teams::Reply::ok(format!("{said}\n")))
        }
        Err(why) => {
            /* The wire never carried it whole. The reservation is unwound —
             * durably — and the caller is refused with the transport's own
             * sentence; the same retry name asks fresh, which is exactly
             * what an unserved receipt means. */
            let unwound = actor.federation(FederationCall::AbortRemote {
                run: prepared.run.clone(),
                dispatch: prepared.dispatch.clone(),
                task_preimage: Box::new(prepared.task_preimage.clone()),
                now_ms,
            });
            match unwound {
                Ok((FederationAnswer::Done, _)) => rang(true),
                Ok((FederationAnswer::Refused(stale), _)) => {
                    return refused(format!(
                        "the attach failed ({why}) and the reservation could not be \
                         unwound ({stale}) — read task-list before retrying"
                    ));
                }
                Ok(_) => {}
                Err(dead) => return refused_by_runtime(dead),
            }
            refused(format!("could not attach on {}: {why}", prepared.server))
        }
    }
}

/// The lines `help` grows in a window that can federate: the book verbs
/// are the shell's, not the planner's, so the planner's own table cannot
/// print them — and a guide the binary does not print is a guide that
/// drifts.
fn garnish_federation_help(verb: Option<&str>, reply: &mut zerocode_hookd::TeamAnswer) {
    if verb != Some("help") || reply.exit_code != 0 {
        return;
    }
    reply.stdout.push_str(
        "federation-invite · this window's own address and federation-scoped token, for a home's book\n\
         federation-join <name> --addr <loopback:port> --token <token> · add a worker server\n\
         federation-servers · the address book, tokens shortened\n\
         federation-forget <name> · drop one entry\n",
    );
}

/// The address book on disk, written whole and private. The read half is
/// [`server_book`]; both halves tolerate a missing directory, and neither
/// ever prints a full token back out.
fn write_server_book(
    book: &std::collections::BTreeMap<String, serde_json::Value>,
) -> Result<(), String> {
    let root = federation_root().ok_or("this window has no data root")?;
    std::fs::create_dir_all(&root).map_err(|why| format!("could not make {root:?}: {why}"))?;
    let path = root.join("servers.json");
    let held = serde_json::to_string_pretty(book).map_err(|why| why.to_string())?;
    std::fs::write(&path, held).map_err(|why| format!("could not write the book: {why}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

const FEDERATION_PLAINTEXT_REASON: &str = "the federation wire is plaintext and has no TLS";
const FEDERATION_TUNNEL_HINT: &str = "reach a remote window through an ssh tunnel (ssh -L <port>:127.0.0.1:<far-port> <box>) and join the tunnel's loopback endpoint";

/// A transport token travels as an HTTP header value, written into the
/// request verbatim by [`http_post`]. A token that is not visible ASCII
/// therefore does not travel as ONE header: a line break forges a second one
/// on the socket that carries the far window's whole bridge, and a stray byte
/// makes a request the far side cannot read at all. The far bridge only ever
/// compares visible ASCII (`HeaderValue::to_str`), so that is the alphabet —
/// and, like the address, it is refused at JOIN, where the person can re-copy
/// it, rather than at relay time, where nobody is watching.
fn usable_transport_token(token: &str) -> Result<(), String> {
    match token
        .bytes()
        .all(|byte| byte.is_ascii_graphic() || byte == b' ')
    {
        true => Ok(()),
        false => Err(
            "that transport token is not header material — a federation token is \
             the visible-ASCII string federation-invite printed on the far window; re-copy \
             it without the line break"
                .to_string(),
        ),
    }
}

/// Explain how to replace a bridge-wide token written by an older invite.
/// The old bearer remains usable on `/federation`; this warning makes the
/// wider grant visible while a person still has the coordinates to replace it.
fn legacy_federation_token_warning(server: &str, token: &str) -> Option<String> {
    if zerocode_hookd::is_scoped_federation_token(token) {
        return None;
    }
    Some(format!(
        "{server} uses a legacy bridge-wide token; on that worker run \
         federation-invite again, then run federation-forget {server} and \
         federation-join {server} with the new scoped token"
    ))
}

fn with_legacy_federation_token_warning(
    mut answer: serde_json::Value,
    server: &str,
    token: &str,
) -> serde_json::Value {
    if let Some(warning) = legacy_federation_token_warning(server, token) {
        answer["warning"] = serde_json::Value::String(warning);
    }
    answer
}

/// The one address predicate for the federation wire. `IpAddr::is_loopback`
/// answers ordinary IPv4/IPv6 addresses; an IPv4-MAPPED IPv6 address
/// (`::ffff:127.0.0.1`) is an IPv4 address wearing a v6 coat, so unwrap it and
/// ask the IPv4 type the same question.
///
/// `to_ipv4` is the wrong unwrapper for that: it also answers `Some` for the
/// deprecated IPv4-COMPATIBLE form (`::127.0.0.1`, RFC 4291 §2.5.5.1), which is
/// an ordinary v6 address inside `::/96` that no kernel routes to 127.0.0.1.
/// Calling that loopback would be this predicate lying about the one thing it
/// exists to say, so ask for the mapped form by name.
fn is_loopback_ip(ip: std::net::IpAddr) -> bool {
    if ip.is_loopback() {
        return true;
    }
    matches!(
        ip,
        std::net::IpAddr::V6(ip)
            if ip.to_ipv4_mapped().is_some_and(|mapped| mapped.is_loopback())
    )
}

fn checked_loopback_socket(
    endpoint: std::net::SocketAddr,
    address: &str,
) -> Result<std::net::SocketAddr, String> {
    if is_loopback_ip(endpoint.ip()) {
        return Ok(endpoint);
    }
    Err(format!(
        "{address} is not a loopback address — {FEDERATION_PLAINTEXT_REASON}; {FEDERATION_TUNNEL_HINT}"
    ))
}

/// Which of a name's resolutions the address book may keep — or why none of
/// them may be.
///
/// Every result must be loopback: accepting one loopback answer from a name
/// that also resolves publicly would leave the transport's destination
/// ambiguous, and that ambiguity would resolve at relay time, where nobody is
/// watching.
///
/// Among the survivors the choice is not free either. The book stores ONE
/// endpoint and the relay dials exactly that one — `TcpStream::connect` on a
/// NAME walks every answer until one is reached, but a stored `SocketAddr` has
/// no second answer to fall back to. The far end is a `zerocode_hookd` bridge,
/// which binds IPv4 loopback and nothing else, while `getaddrinfo` answers
/// `localhost` with `::1` first on most hosts. So prefer the IPv4 answer, and
/// keep the head of the list only when the person named a v6 endpoint
/// themselves.
fn chosen_loopback_endpoint(
    resolved: &[std::net::SocketAddr],
    address: &str,
) -> Result<std::net::SocketAddr, String> {
    for endpoint in resolved {
        checked_loopback_socket(*endpoint, address)?;
    }
    resolved
        .iter()
        .find(|endpoint| endpoint.is_ipv4())
        .or_else(|| resolved.first())
        .copied()
        .ok_or_else(|| {
            format!(
                "{address} did not resolve to a loopback endpoint — \
                 {FEDERATION_PLAINTEXT_REASON}"
            )
        })
}

/// Resolve and validate one address before it enters the address book. The
/// chosen socket is stored canonically, so normal relay calls do not do a fresh
/// DNS lookup or put this check inside the blocking HTTP write.
fn loopback_only(addr: &str) -> Result<std::net::SocketAddr, String> {
    use std::net::ToSocketAddrs as _;

    let resolved: Vec<std::net::SocketAddr> = addr
        .to_socket_addrs()
        .map_err(|why| {
            format!(
                "{addr} is not a usable loopback endpoint — {FEDERATION_PLAINTEXT_REASON}; \
                 address resolution failed: {why}"
            )
        })?
        .collect();
    chosen_loopback_endpoint(&resolved, addr)
}

/// A new address-book entry is canonical numeric loopback. Existing entries
/// from the pre-validation format are refused at use, with an actionable
/// migration message, instead of being sent to an untrusted destination.
fn canonical_server_address(server: &str, address: &str) -> Result<std::net::SocketAddr, String> {
    let endpoint = address.parse::<std::net::SocketAddr>().map_err(|why| {
        format!(
            "{server} uses a legacy federation address ({address}: {why}); \
             run federation-forget {server}, then federation-join with a numeric \
             loopback endpoint"
        )
    })?;
    checked_loopback_socket(endpoint, address).map_err(|why| {
        format!(
            "{server}: {why}; run federation-forget {server}, then federation-join with a \
             numeric loopback endpoint"
        )
    })
}

/// The four address-book verbs, or `None` when the argv is the planner's
/// business. Answers in the shim's own JSON voice.
fn federation_book_verbs(argv: &[String]) -> Option<zerocode_hookd::TeamAnswer> {
    let verb = argv.first().map(String::as_str)?;
    let value_of = |flag: &str| {
        argv.iter()
            .position(|word| word == flag)
            .and_then(|at| argv.get(at + 1))
            .map(String::as_str)
    };
    let ok = |said: serde_json::Value| {
        Some(answer(zerocode_core::agent_teams::Reply::ok(format!(
            "{said}\n"
        ))))
    };
    match verb {
        "federation-invite" => {
            let Some(bridge) = crate::hooks::bridge() else {
                return Some(refused("this window has no bridge to invite through"));
            };
            let token = zerocode_hookd::federation_token(&bridge.token);
            ok(serde_json::json!({
                "addr": format!("127.0.0.1:{}", bridge.port),
                "token": token.as_str(),
                "hint": "on the home machine: zerocode-orc federation-join <name> \
                         --addr 127.0.0.1:<forwarded-port> --token <this token>",
            }))
        }
        "federation-servers" => {
            let book = server_book();
            let listed: Vec<serde_json::Value> = book
                .iter()
                .map(|(name, entry)| {
                    let mut listed = serde_json::json!({
                        "name": name,
                        "addr": entry.addr,
                        "token": format!(
                            "{}…",
                            entry.token.chars().take(8).collect::<String>()
                        ),
                    });
                    if let Err(why) = canonical_server_address(name, &entry.addr) {
                        listed["warning"] = serde_json::Value::String(why);
                    } else if let Some(warning) =
                        legacy_federation_token_warning(name, &entry.token)
                    {
                        listed["warning"] = serde_json::Value::String(warning);
                    }
                    listed
                })
                .collect();
            ok(serde_json::json!({ "servers": listed }))
        }
        "federation-join" => {
            let Some(name) = argv.get(1).filter(|held| !held.starts_with("--")) else {
                return Some(refused("federation-join needs a name first"));
            };
            let Some(addr) = value_of("--addr") else {
                return Some(refused("federation-join needs --addr"));
            };
            let endpoint = match loopback_only(addr) {
                Ok(endpoint) => endpoint,
                Err(why) => return Some(refused(why)),
            };
            let canonical_addr = endpoint.to_string();
            let Some(token) = value_of("--token").filter(|held| !held.is_empty()) else {
                return Some(refused("federation-join needs --token"));
            };
            if let Err(why) = usable_transport_token(token) {
                return Some(refused(why));
            }
            let mut book: std::collections::BTreeMap<String, serde_json::Value> = federation_root()
                .and_then(|root| std::fs::read_to_string(root.join("servers.json")).ok())
                .and_then(|held| serde_json::from_str(&held).ok())
                .unwrap_or_default();
            if let Some(standing) = book.get(name.as_str()) {
                let Some(standing_addr) = standing["addr"].as_str() else {
                    return Some(refused(format!(
                        "{name} has an invalid saved federation address — run \
                         federation-forget {name} before joining it again"
                    )));
                };
                let standing_endpoint = match loopback_only(standing_addr) {
                    Ok(endpoint) => endpoint,
                    Err(why) => {
                        return Some(refused(format!(
                            "{name} has an unsafe saved federation address — {why}; \
                             run federation-forget {name}, then join the SSH tunnel's \
                             numeric loopback endpoint"
                        )));
                    }
                };
                let same = standing_endpoint == endpoint && standing["token"] == token;
                return match same {
                    // The retry road: the entry already says this.
                    true if standing_addr == canonical_addr => {
                        ok(with_legacy_federation_token_warning(
                            serde_json::json!({ "joined": name, "already": true }),
                            name,
                            token,
                        ))
                    }
                    true => {
                        // Upgrade a pre-validation hostname entry after proving
                        // its current resolution is loopback-only.
                        book.insert(
                            name.to_string(),
                            serde_json::json!({ "addr": canonical_addr, "token": token }),
                        );
                        if let Err(why) = write_server_book(&book) {
                            Some(refused(why))
                        } else {
                            ok(with_legacy_federation_token_warning(
                                serde_json::json!({
                                    "joined": name,
                                    "addr": canonical_addr,
                                    "upgraded": true,
                                }),
                                name,
                                token,
                            ))
                        }
                    }
                    false => Some(refused(format!(
                        "{name} is already joined with different coordinates — \
                         federation-forget {name} first, so a typo cannot silently \
                         repoint a standing relay"
                    ))),
                };
            }
            book.insert(
                name.to_string(),
                serde_json::json!({ "addr": canonical_addr, "token": token }),
            );
            if let Err(why) = write_server_book(&book) {
                return Some(refused(why));
            }
            ok(with_legacy_federation_token_warning(
                serde_json::json!({ "joined": name, "addr": canonical_addr }),
                name,
                token,
            ))
        }
        "federation-forget" => {
            let Some(name) = argv.get(1).filter(|held| !held.starts_with("--")) else {
                return Some(refused("federation-forget needs a name"));
            };
            let mut book: std::collections::BTreeMap<String, serde_json::Value> = federation_root()
                .and_then(|root| std::fs::read_to_string(root.join("servers.json")).ok())
                .and_then(|held| serde_json::from_str(&held).ok())
                .unwrap_or_default();
            let stood = book.remove(name.as_str()).is_some();
            if stood && let Err(why) = write_server_book(&book) {
                return Some(refused(why));
            }
            ok(serde_json::json!({ "forgot": name, "stood": stood }))
        }
        _ => None,
    }
}

/// The leader seat of one team, as a federated verb presents it to `run`:
/// the team, its leader pane, and the capability that pane holds — or the
/// sentence for a table nobody can sign for.
fn leader_seat_of(team: &str) -> Result<(String, String, String), String> {
    let leader = zerocode_core::agent_teams::LEADER_PANE;
    let Some(capability) = crate::agent_teams::current_pane_capability(team, leader) else {
        return Err(format!(
            "this window's leader pane of {team} holds no capability"
        ));
    };
    Ok((team.to_string(), leader.to_string(), capability))
}

/// The seat a federated worker is released from: the leader of the team
/// that OWNS it, read off the worker's own ledger row.
///
/// The row, and not the team table. A pane id is unique only inside its
/// team, and the table holds every team standing in this window — other
/// runs', and since t-2512 every LEADERLESS table a leader's exit left over
/// its children — so any pick from it is a guess. The pick used to be
/// whichever entry the map yielded first, and a leaderless one has no
/// capability to present: the runtime refused the empty request as invalid
/// and the home was told `stop_unknown` for a pane that was still there
/// (2026-09-05: red on four of six concurrent `cargo test -p zerocode-shell`
/// rounds). The attach wrote the team on the row when it summoned through
/// that team's `worker-start`; the stop reads the same fact back from the
/// same authority, and nothing here walks the table.
fn federated_worker_seat(
    actor: &RuntimeActor,
    worker: &str,
) -> Result<(String, String, String), String> {
    let image = actor
        .view()
        .map_err(|why| format!("the ledger could not be read ({why})"))?;
    let team = image
        .ledger()
        .runs()
        .iter()
        .find_map(|run| run.worker(worker))
        .map(|row| row.team.clone())
        .ok_or_else(|| format!("no ledger row names worker {worker}"))?;
    leader_seat_of(&team)
}

/// The worker-server half: one federation call from a home window, walked
/// through ledger law — and, for the two verbs that touch a screen, through
/// the same verbs a local coordinator would type, so the summons and the
/// stop keep every local rule (journal, rollback, archive) for free.
pub(crate) fn federation_serve(host: &dyn Host, home: &str, body: &serde_json::Value) -> String {
    let refuse = |why: String| serde_json::json!({ "refused": why }).to_string();
    if unavailable().is_some() {
        return refuse("this window's orchestration is unavailable".to_string());
    }
    let Some(held) = runtime() else {
        return refuse("this window has no ledger authority".to_string());
    };
    let actor = &held.actor;
    let now_ms = crate::now_epoch_ms();
    if let Some(spoken) = body["protocol"].as_u64()
        && spoken != FEDERATION_PROTOCOL
    {
        return refuse(format!(
            "this window speaks federation v{FEDERATION_PROTOCOL} — asked for v{spoken}"
        ));
    }
    let verb = body["verb"].as_str().unwrap_or_default();
    let dispatch = body["dispatch"].as_str().unwrap_or_default().to_string();
    let call = |call: FederationCall| -> Result<FederationAnswer, String> {
        match actor.federation(call) {
            Ok((FederationAnswer::Refused(why), _)) => Err(why),
            Ok((answer, _)) => Ok(answer),
            Err(why) => Err(format!("{why:?}")),
        }
    };
    match verb {
        "attach" => {
            let agent = body["agent"].as_str().unwrap_or_default();
            let prompt = body["prompt"].as_str().unwrap_or_default();
            if dispatch.is_empty() || agent.is_empty() || prompt.is_empty() {
                return refuse("attach needs dispatch, agent and prompt".to_string());
            }
            let fed_run = match call(FederationCall::EnsureRun {
                home: home.to_string(),
                now_ms,
            }) {
                Ok(FederationAnswer::Run(id)) => id,
                Ok(_) => return refuse("the ledger answered out of shape".to_string()),
                Err(why) => return refuse(why),
            };
            /* Whose screen may a federated summons cut? A NAMED team's —
             * `federation/host-team` beside the address book — or, with no
             * name written, the only team standing. Several leaders and no
             * name is a refusal: this window cannot guess whose layout to
             * grow, and guessing is how a borrowed pane lands on somebody's
             * presentation. */
            let named = federation_root()
                .and_then(|root| std::fs::read_to_string(root.join("host-team")).ok())
                .map(|held| held.trim().to_string())
                .filter(|held| !held.is_empty());
            let (team_id, leader_pane, capability) = {
                let tables = crate::agent_teams::teams();
                let id = match &named {
                    Some(wanted) => match tables.contains_key(wanted) {
                        true => wanted.clone(),
                        false => {
                            return refuse(format!(
                                "the named host team ({wanted}) is not standing in this \
                                 window — fix federation/host-team or start it"
                            ));
                        }
                    },
                    None => {
                        // A leaderless team — its leader exited and its
                        // orphans are still working — is not a team a
                        // borrowed pane can be cut from: nobody sits in
                        // its leader pane to hold the capability.
                        let mut standing = tables
                            .iter()
                            .filter(|(_, team)| team.pane(&team.leader_pane).is_some());
                        let Some((id, _)) = standing.next() else {
                            return refuse(
                                "this window has no standing team to seat a federated \
                                 worker — open an orchestration run here first"
                                    .to_string(),
                            );
                        };
                        if standing.next().is_some() {
                            return refuse(
                                "this window runs several teams — name one in \
                                 federation/host-team so a borrowed pane cannot land on \
                                 the wrong screen"
                                    .to_string(),
                            );
                        }
                        id.clone()
                    }
                };
                drop(tables);
                match leader_seat_of(&id) {
                    Ok(seat) => seat,
                    Err(why) => return refuse(why),
                }
            };
            if let Err(why) = project_scope::place_federation_run(
                host,
                &held,
                &fed_run,
                &team_id,
                &leader_pane,
                now_ms,
            ) {
                return refuse(why);
            }
            // Where the borrowed pane sits is this window's word, and it
            // says a worktree of its own: the server's leader seat sits in
            // its checkout, and a summons that names no placement is refused
            // beside another agent (t-133029).
            let mut argv = vec![
                "worker-start".to_string(),
                "--run".to_string(),
                fed_run.clone(),
                "--agent".to_string(),
                agent.to_string(),
                "--worktree".to_string(),
                "--prompt".to_string(),
                prompt.to_string(),
                "--retry-request".to_string(),
                format!("fed-{}-{dispatch}", &home[..home.len().min(8)]),
            ];
            if let Some(model) = body["model"].as_str() {
                argv.extend(["--model".to_string(), model.to_string()]);
            }
            if let Some(effort) = body["effort"].as_str() {
                argv.extend(["--effort".to_string(), effort.to_string()]);
            }
            if let Some(timeout) = body["timeoutMs"].as_u64() {
                argv.extend(["--timeout-ms".to_string(), timeout.to_string()]);
            }
            let summoned = run(
                host,
                Vec::new(),
                &team_id,
                &leader_pane,
                &capability,
                &argv,
                now_ms,
            );
            if summoned.exit_code != 0 {
                return refuse(format!(
                    "the summons was refused: {}",
                    summoned.stderr.trim()
                ));
            }
            let said: serde_json::Value = match serde_json::from_str(&summoned.stdout) {
                Ok(said) => said,
                Err(_) => return refuse("the summons answered non-JSON".to_string()),
            };
            let worker = said["workerId"].as_str().unwrap_or_default().to_string();
            match call(FederationCall::Attach {
                run: fed_run.clone(),
                dispatch: dispatch.clone(),
                home: home.to_string(),
                worker: worker.clone(),
                now_ms,
            }) {
                Ok(_) => {}
                /* The home replayed an attach that already stands — the
                 * summons above replayed too (same durable retry name), so
                 * the honest answer is the standing seat, not a refusal. */
                Err(why) if why.contains("already attached") => {}
                Err(why) => return refuse(why),
            }
            serde_json::json!({
                "dispatchId": dispatch,
                "state": "ready",
                "protocol": FEDERATION_PROTOCOL,
                "workerId": worker,
                "pane": said["pane"],
                "run": fed_run,
            })
            .to_string()
        }
        "pull" => {
            let after = body["afterSeq"].as_i64().unwrap_or(0);
            let limit = body["limit"].as_u64().unwrap_or(50) as usize;
            match call(FederationCall::Pull {
                dispatch,
                home: home.to_string(),
                after_seq: after,
                limit,
            }) {
                Ok(FederationAnswer::Items(items)) => {
                    serde_json::json!({ "items": items }).to_string()
                }
                Ok(_) => refuse("the ledger answered out of shape".to_string()),
                Err(why) => refuse(why),
            }
        }
        "ack" => {
            let through = body["throughSeq"].as_i64().unwrap_or(0);
            let settlements: Vec<zerocode_core::orchestration::Settlement> =
                serde_json::from_value(body["settlements"].clone()).unwrap_or_default();
            match call(FederationCall::Ack {
                dispatch,
                home: home.to_string(),
                through_seq: through,
                settlements,
                now_ms,
            }) {
                Ok(FederationAnswer::Cursor(seq)) => {
                    serde_json::json!({ "acknowledgedThrough": seq }).to_string()
                }
                Ok(_) => refuse("the ledger answered out of shape".to_string()),
                Err(why) => refuse(why),
            }
        }
        "import" => {
            let items: Vec<zerocode_core::orchestration::RelayItem> =
                match serde_json::from_value(body["items"].clone()) {
                    Ok(items) => items,
                    Err(_) => return refuse("import items are not relay items".to_string()),
                };
            match call(FederationCall::Import {
                dispatch,
                home: home.to_string(),
                items,
                now_ms,
            }) {
                Ok(FederationAnswer::Cursor(seq)) => {
                    serde_json::json!({ "acknowledgedThrough": seq }).to_string()
                }
                Ok(_) => refuse("the ledger answered out of shape".to_string()),
                Err(why) => refuse(why),
            }
        }
        "stop" => {
            let (state, worker) = match call(FederationCall::Stop {
                dispatch: dispatch.clone(),
                home: home.to_string(),
                now_ms,
            }) {
                Ok(FederationAnswer::Stopped { state, worker }) => (state, worker),
                Ok(_) => return refuse("the ledger answered out of shape".to_string()),
                Err(why) => return refuse(why),
            };
            let Some(worker) = worker else {
                return serde_json::json!({
                    "dispatchId": dispatch,
                    "state": state.as_str(),
                    "alreadySettled": true,
                })
                .to_string();
            };
            /* The pane ends the way a local release ends it: screen read and
             * archived first. A release this window cannot confirm leaves the
             * honest word — stop_unknown — rather than a pretended ending. */
            let (team_id, leader_pane, capability) = match federated_worker_seat(actor, &worker) {
                Ok(seat) => seat,
                Err(why) => {
                    let _ = call(FederationCall::StopUnknown {
                        dispatch: dispatch.clone(),
                        home: home.to_string(),
                        now_ms,
                    });
                    return serde_json::json!({
                        "dispatchId": dispatch,
                        "state": "stop_unknown",
                        "lastError": why,
                    })
                    .to_string();
                }
            };
            // The same home always answers the same federation run, so the
            // release names its run without anybody being bound to it.
            let fed_run = match call(FederationCall::EnsureRun {
                home: home.to_string(),
                now_ms,
            }) {
                Ok(FederationAnswer::Run(id)) => id,
                _ => String::new(),
            };
            if let Err(why) = project_scope::place_federation_run(
                host,
                &held,
                &fed_run,
                &team_id,
                &leader_pane,
                now_ms,
            ) {
                let _ = call(FederationCall::StopUnknown {
                    dispatch: dispatch.clone(),
                    home: home.to_string(),
                    now_ms,
                });
                return serde_json::json!({
                    "dispatchId": dispatch,
                    "state": "stop_unknown",
                    "lastError": why,
                })
                .to_string();
            }
            let argv = vec![
                "worker-release".to_string(),
                "--run".to_string(),
                fed_run,
                "--worker".to_string(),
                worker.clone(),
                "--retry-request".to_string(),
                format!("fed-stop-{dispatch}"),
            ];
            let released = run(
                host,
                Vec::new(),
                &team_id,
                &leader_pane,
                &capability,
                &argv,
                now_ms,
            );
            if released.exit_code != 0 {
                let _ = call(FederationCall::StopUnknown {
                    dispatch: dispatch.clone(),
                    home: home.to_string(),
                    now_ms,
                });
                return serde_json::json!({
                    "dispatchId": dispatch,
                    "state": "stop_unknown",
                    "lastError": released.stderr.trim(),
                })
                .to_string();
            }
            serde_json::json!({
                "dispatchId": dispatch,
                "state": "stopped",
                "workerId": worker,
            })
            .to_string()
        }
        other => refuse(format!("unknown federation verb: {other}")),
    }
}

/// One relay pass for every open remote seat this home holds: pull what the
/// worker said, absorb it exactly once, acknowledge the cursor (with the
/// settlement when a `worker_done` rode in), then carry the home's own
/// outbox over. Errors are per-seat and quiet — the far window may simply
/// be off, and the next pass asks again.
pub(crate) fn federation_relay_pass() {
    // An empty address book is the common case and the cheap one: no
    // actor round trip a second, every second, for a window that never
    // federates.
    if server_book().is_empty() {
        return;
    }
    let Some(held) = runtime() else { return };
    let actor = &held.actor;
    let now_ms = crate::now_epoch_ms();
    let seats = match actor.federation(FederationCall::HomeSeats) {
        Ok((FederationAnswer::Seats(seats), _)) => seats,
        _ => return,
    };
    for (run_id, dispatch, server, absorbed) in seats {
        let pulled = call_server(
            &server,
            &serde_json::json!({
                "verb": "pull", "dispatch": dispatch, "afterSeq": absorbed, "limit": 50,
            }),
            std::time::Duration::from_secs(10),
        );
        let Ok(pulled) = pulled else { continue };
        let items: Vec<zerocode_core::orchestration::RelayItem> =
            serde_json::from_value(pulled["items"].clone()).unwrap_or_default();
        if !items.is_empty() {
            let settlements: Vec<serde_json::Value> = items
                .iter()
                .filter(|item| item.kind == zerocode_core::orchestration::MessageKind::WorkerDone)
                .filter_map(|item| {
                    serde_json::from_str::<serde_json::Value>(item.body.as_str())
                        .ok()
                        .and_then(|body| body["ok"].as_bool())
                        .map(|ok| serde_json::json!({ "seq": item.seq, "ok": ok }))
                })
                .collect();
            let through = items.last().map(|item| item.seq).unwrap_or(absorbed);
            let landed = actor.federation(FederationCall::Absorb {
                run: run_id.clone(),
                dispatch: dispatch.clone(),
                items,
                now_ms,
            });
            if !matches!(landed, Ok((FederationAnswer::Cursor(_), _))) {
                continue;
            }
            let _ = call_server(
                &server,
                &serde_json::json!({
                    "verb": "ack", "dispatch": dispatch,
                    "throughSeq": through, "settlements": settlements,
                }),
                std::time::Duration::from_secs(10),
            );
        }
        let outbox = match actor.federation(FederationCall::Outbox {
            run: run_id.clone(),
            dispatch: dispatch.clone(),
        }) {
            Ok((FederationAnswer::Items(items), _)) => items,
            _ => continue,
        };
        if outbox.is_empty() {
            continue;
        }
        let through = outbox.last().map(|item| item.seq).unwrap_or(0);
        let carried = call_server(
            &server,
            &serde_json::json!({ "verb": "import", "dispatch": dispatch, "items": outbox }),
            std::time::Duration::from_secs(10),
        );
        if let Ok(said) = carried
            && said["acknowledgedThrough"].as_i64() == Some(through)
        {
            let _ = actor.federation(FederationCall::Exported {
                run: run_id.clone(),
                dispatch: dispatch.clone(),
                through_seq: through,
                now_ms,
            });
        }
    }
}

/// The relay heartbeat: one thread, one pass a second — the original's own
/// cadence — living as long as the window does.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn spawn_federation_relay() {
    std::thread::Builder::new()
        .name("federation-relay".to_string())
        .spawn(|| {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                federation_relay_pass();
            }
        })
        .ok();
}

/// A verb's text that came as a file, read here (t-80615), or the refusal in the window's own
/// words. The one road to [`zerocode_core::orchestration::text_file::expand`] from the window, for
/// the door that answers a verb and for the readers beside it that look at the verb's own words.
pub(super) fn with_text_files(
    argv: &[String],
) -> Result<std::borrow::Cow<'_, [String]>, zerocode_hookd::TeamAnswer> {
    zerocode_core::orchestration::text_file::expand(argv).map_err(refused)
}

/// A refusal in this road's own name, said the way the shim expects.
fn refused(why: impl std::fmt::Display) -> zerocode_hookd::TeamAnswer {
    zerocode_hookd::TeamAnswer {
        stdout: String::new(),
        stderr: format!("orchestration: {why}\n"),
        exit_code: 1,
    }
}

#[cfg(test)]
pub(crate) mod tests;
// t-26587: the receipts a worker_done names, and the board's condition rows.
#[cfg(test)]
mod evidence_tests;
