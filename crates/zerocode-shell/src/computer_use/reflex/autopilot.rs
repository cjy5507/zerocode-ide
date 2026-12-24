//! The reflex autopilot (t-10223 §2.4): a goal and an app in; a palette read
//! off the app's window, a plan a model writes from it with no picture of the
//! screen ([`super::plan`]), the door and the start a person's plan passes
//! ([`super::require_desktop`], [`super::launch`]), and the reflex decision
//! carried out on the run.
//!
//! ```text
//! goal, app, display → palette → plan (asked again ≤ retries) → door → start (epoch 1)
//! every collect: receipts → reading → decision → fit to carry out? (verdict)
//!   continue: nothing more    pause: stop — a new plan when the run found
//!   nothing three collects running, else the end    replan: plan in the
//!   background → door → stop → start (a new run, the next epoch)
//! between collects (every REFLEX_SETTLE_MS, nothing read): an answer that
//!   came back → verdict → carried out; a plan written → door → start
//! the end: the run's wall · escalated · paused · a person's hand or stop
//! ```
//!
//! What never moves: every plan, a re-plan's too, passes the door and the
//! helper's handshake; a re-plan acts in the scope the person named and no
//! other; the run's one wall is the autopilot's whole wall, and a re-plan
//! runs only the time that is left; `shadow` and `off` change no input —
//! their rows say `applied: false` and why; a person's input, the operator's
//! stop or a `reflex-stop` ends the autopilot and nothing re-plans after it;
//! an answer is judged on the run as the pass it settles in has just read it,
//! never on an older reading; no picture of the screen goes to any model. The helper's verbs are the
//! five it answers (`reflexStart`, `reflexStatus`, `reflexStop`,
//! `reflexReceipts`, `reflexAck`): a pause is a stop, and its reason is the
//! autopilot's to say (`ended`), never the helper's to be told.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use zerocode_core::computer_use::{
    REFLEX_APPLY_MAX_AGE_MS, REFLEX_AUTO_L1, REFLEX_COLLECT_MS, REFLEX_COVER_STOP_PERMILLE,
    REFLEX_ESCALATE_AFTER, REFLEX_LABEL_WINDOW_MS, REFLEX_MISSED_OUTCOMES, REFLEX_PLAN_LABEL_MS,
    REFLEX_PLAN_LEDGER, REFLEX_PRESSED_OUTCOME, REFLEX_REPLAN_AFTER_UNKNOWN_PASSES,
    REFLEX_REPLAN_COMPARE_MS, REFLEX_SETTLE_MS, parse_confirmation_required,
};
use zerocode_core::computer_use_protocol::error_code;
use zerocode_core::computer_use_protocol::reflex::{
    ReflexPlan, RunPolicy, Scope, Surface, ValidatedPlan,
};
use zerocode_core::jev::promote::names_a_schema_failure;
use zerocode_core::jev::reflex_decide::{
    self, ANSWERED, CONTINUE, KIND_KEY, LABEL_KIND, NOT_REPLANNED, PAUSE, Pending, REPLAN,
    ROAD_AHEAD, ROAD_DOOR, ROAD_JEV, ROAD_MEMO, ROAD_SURROGATE, Running, Share, Stamp, WINDOW_CUT,
    WITHDRAWN, Why,
};
use zerocode_core::jev::summary::{AT, LABEL, REQUEST_AT};
use zerocode_core::jev::{JevMode, REFLEX_DECIDE, Run as Asking};

use super::plan::{self, Generator, Palette, Previous, Stage};
use super::{Asker, Call, Carrier, DoorFacts, FileSink, ReceiptSink, Watch, launch};
use crate::computer_use::ComputerUseError;
use crate::computer_use::confirm::Decision;
use crate::computer_use::cover::{
    self, Hand, Judge as CoverJudge, LiveJudge as LiveCoverJudge, Needs, Place, Said, Uncovered,
};
use crate::computer_use::errand::value::{LiveWriter, Setup};
use crate::systemone::{self, Wire};
use zerocode_core::computer_use_protocol::cover::cover_of;
use zerocode_core::computer_use_protocol::render::Rect as ScreenRect;
use zerocode_core::computer_use_protocol::{game_state::frame_roi, reflex::PixelExtent};

/// The key a status carries an autopilot's own account under.
pub(crate) const AUTOPILOT: &str = "autopilot";

/// Why an autopilot ended, beyond the helper's own words for a run it ended
/// or held itself (its wall, a person's input, a full queue), which pass
/// through as the helper said them: the reflex decision paused the run and
/// nothing called for a new plan; the decision stopped answering usably
/// while it was carried out; a person or the operator stopped it; the
/// helper's session went; the wall came before a new plan could run.
pub(crate) const PAUSED: &str = "paused";
pub(crate) const ESCALATED: &str = "escalated";
pub(crate) const STOPPED: &str = "request";
pub(crate) const SESSION: &str = "session";
pub(crate) const NO_TIME: &str = "deadline";
/// The app's window was covered while a run stood, and no move of its own
/// uncovered it (t-12979): the person's.
pub(crate) const COVERED: &str = zerocode_core::computer_use_protocol::error_code::COVERED;
/// The helper held a press for the person (t-120197): the point it would
/// press showed a payment, a transfer or a deletion, and the helper ended the
/// run on the verbs' own word — the same plan would reach the same press, so
/// nothing re-plans after it.
pub(crate) const CONFIRMATION_REQUIRED: &str = error_code::CONFIRMATION_REQUIRED;

/// What the account says of a press the helper held for the person
/// (t-120197), from the helper's `<kind>: <label>`: what was not pressed,
/// that only a person confirms it, and that the same reflex is not started
/// again. The one place these words live — zo hands them on as they are.
fn held_for_the_person(confirm: &str) -> String {
    let pressing = match parse_confirmation_required(confirm) {
        Some((kind, label)) => format!("'{label}', a {} control", kind.as_str()),
        None => format!("'{confirm}'"),
    };
    format!(
        "the hand stopped before pressing {pressing}: a payment, a transfer or a deletion is confirmed by a person only — tell the person, and do not start the same reflex again"
    )
}

/// The least of the wall a plan is asked for: one second, the unit the run's
/// policy counts its wall in — with less left there is no run for a plan to
/// have.
const LEAST_PLAN_WALL_MS: u64 = 1_000;

/// Whether the person's setting lets a plan through the door now: the facts
/// a start came with — a moment old for a first plan, as old as the
/// autopilot for a later one — and the setting read again. Either reading
/// closes the door; the setting read now never opens one the facts closed.
fn enabled_now(facts: &DoorFacts, world: &mut World<'_>) -> bool {
    facts.enabled && (world.enabled)()
}

/// The wall's refusal of another plan.
fn no_time() -> ComputerUseError {
    ComputerUseError::new(
        NO_TIME,
        "no second of the run's wall is left for another plan",
    )
}

/// Where one autopilot stands, for a status and for its end (§2.4).
#[derive(Debug, Clone, Default, PartialEq)]
struct Tally {
    /// Carried-out decisions, by the road their answer came down: the memo
    /// and the stand-in are named and answer nothing yet (§2.2).
    roads: BTreeMap<&'static str, u64>,
    /// Carried-out decisions, by what they said.
    applied: BTreeMap<&'static str, u64>,
    /// Answers that came back and were not carried out, by why.
    invalid: BTreeMap<&'static str, u64>,
    /// Questions that went and brought no usable answer inside their wall.
    unanswered: u64,
    /// Questions the door refused, by its word — the person's settings.
    door: BTreeMap<String, u64>,
    /// Questions the wire failed, by its word — the network.
    wire: BTreeMap<String, u64>,
    plans: Vec<Value>,
    ended: Option<Value>,
}

impl Tally {
    fn new() -> Self {
        let zero = |words: &[&'static str]| words.iter().map(|word| (*word, 0)).collect();
        Self {
            roads: zero(&ANSWERING_ROADS),
            applied: zero(&[CONTINUE, PAUSE, REPLAN]),
            invalid: zero(&Why::ALL.map(Why::word)),
            ..Self::default()
        }
    }
}

/// The roads a carried-out decision's answer may come down: the memo and the
/// stand-in (named, answering nothing yet), the wire, and an answer the wire
/// gave a reading before, held for this one (t-32797).
const ANSWERING_ROADS: [&str; 4] = [ROAD_MEMO, ROAD_SURROGATE, ROAD_JEV, ROAD_AHEAD];

/// A label window still open: one answer, and whether the run it was about
/// found anything since.
#[derive(Debug, Clone, PartialEq)]
struct Open {
    run: String,
    decision: u64,
    request_at: i64,
    chosen: &'static str,
    /// The answer was carried out.
    applied: bool,
    since_ms: u64,
    saw: bool,
}

/// A carried-out re-plan's label: the old plan's last share, waiting on the
/// new plan's first.
#[derive(Debug, Clone, PartialEq)]
struct Replanned {
    run: String,
    decision: u64,
    request_at: i64,
    before: Share,
    /// The new run and the moment it started, once there is one.
    after: Option<(String, u64)>,
    /// No new plan came: there is nothing to compare.
    failed: bool,
}

/// A written plan's own label: its run's share over its first seconds,
/// named by the run in the plan ledger.
#[derive(Debug, Clone, PartialEq)]
struct Written {
    run: String,
    request_at: i64,
    since_ms: u64,
}

/// A decision to carry out after the pass that settled it.
#[derive(Debug, Clone, PartialEq)]
struct Carry {
    run: String,
    decision: u64,
    request_at: i64,
    chosen: &'static str,
}

/// What the autopilot's carrier keeps between questions: the tallies, the
/// streak of unusable answers, the decision to carry out and the label
/// windows open.
#[derive(Debug)]
struct Judge {
    tally: Tally,
    streak: u32,
    carry: Option<Carry>,
    open: Vec<Open>,
}

/// One of the autopilot's runs: its watch and its receipts' sink, the plan
/// it runs and the stamp its questions carry, and what its receipts and
/// readings said.
struct Run {
    id: String,
    stamp: Stamp,
    plan: ReflexPlan,
    /// The plan's click actions: the leaves a pressed target is counted on.
    clicks: BTreeSet<String>,
    watch: Watch,
    sink: Box<dyn ReceiptSink + Send>,
    since_ms: u64,
    /// The last receipt counted.
    counted: u64,
    pressed: u64,
    missed: u64,
    /// `(ms, pressed, missed)` at its start and at each pass.
    series: Vec<(u64, u64, u64)>,
    /// The plan the helper says it runs.
    helper_plan: Option<String>,
    snapshot: Option<reflex_decide::Snapshot>,
    /// Collects running whose reading found nothing.
    blind: u32,
    /// The helper's word once it ended or held the run by itself.
    helper_ended: Option<String>,
    /// The press it ended the run on, held for the person (t-120197): its
    /// `<kind>: <label>`, as the helper's reading said it.
    helper_confirm: Option<String>,
    /// This autopilot stopped it.
    stopped: bool,
    done: bool,
}

impl Run {
    fn new(id: &str, stamp: Stamp, plan: &ReflexPlan, kept: Keeping, now: u64) -> Self {
        let (evidence, sink) = kept;
        let clicks = plan
            .macros
            .iter()
            .flat_map(|item| &item.actions)
            .filter(|action| action.kind.presses())
            .map(|action| action.id.clone())
            .collect();
        Self {
            id: id.to_string(),
            watch: Watch::stamped(id, evidence, stamp.clone()),
            stamp,
            plan: plan.clone(),
            clicks,
            sink,
            since_ms: now,
            counted: 0,
            pressed: 0,
            missed: 0,
            series: vec![(now, 0, 0)],
            helper_plan: None,
            snapshot: None,
            blind: 0,
            helper_ended: None,
            helper_confirm: None,
            stopped: false,
            done: false,
        }
    }

    fn previous(&self) -> Previous {
        Previous {
            plan: self.plan.clone(),
            state: self
                .snapshot
                .as_ref()
                .map_or_else(|| json!({}), |snapshot| snapshot.state.clone()),
        }
    }

    /// What one pass read of the run: its receipts counted once each —
    /// a click that landed pressed, a target the hand went for and lost
    /// missed — where the helper stands, and whether its reading found
    /// anything.
    fn observe(&mut self, read: &Value, now: u64) -> bool {
        let mut snapshot = reflex_decide::snapshot_of(read);
        snapshot.read_ms = Some(now);
        for receipt in read
            .get("receipts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(seq) = receipt.get("seq").and_then(Value::as_u64) else {
                continue;
            };
            if seq <= self.counted {
                continue;
            }
            self.counted = seq;
            let outcome = receipt
                .get("outcome")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let action = receipt
                .get("actionId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if outcome == REFLEX_PRESSED_OUTCOME && self.clicks.contains(action) {
                self.pressed += 1;
            } else if REFLEX_MISSED_OUTCOMES.contains(&outcome) {
                self.missed += 1;
            }
        }
        self.series.push((now, self.pressed, self.missed));
        if let Some(hash) = read.get("planHash").and_then(Value::as_str) {
            self.helper_plan = Some(hash.to_string());
        }
        if self.helper_ended.is_none()
            && let Some(state @ ("stopped" | "paused" | "missing")) =
                read.get("state").and_then(Value::as_str)
        {
            self.helper_ended = Some(
                read.get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or(state)
                    .to_string(),
            );
            self.helper_confirm = read
                .get("confirm")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
        let found = !reflex_decide::finds_nothing(&snapshot.state);
        self.snapshot = Some(snapshot);
        self.blind = if found { 0 } else { self.blind + 1 };
        found
    }

    /// The share the run's receipts say between two moments.
    fn share_between(&self, from: u64, to: u64) -> Share {
        let at = |when: u64| {
            self.series
                .iter()
                .rev()
                .find(|(ms, _, _)| *ms <= when)
                .map_or((0, 0), |(_, pressed, missed)| (*pressed, *missed))
        };
        let (pressed_from, missed_from) = at(from);
        let (pressed_to, missed_to) = at(to);
        Share::Screen {
            pressed: pressed_to.saturating_sub(pressed_from),
            missed: missed_to.saturating_sub(missed_from),
        }
    }

    fn last_ms(&self) -> u64 {
        self.series.last().map_or(self.since_ms, |(ms, _, _)| *ms)
    }

    /// Whether the hand stood still: no press over the last collect it was
    /// read in, and not yet blind for the collects a new plan waits on — a
    /// pause about it has nothing to stop ([`reflex_decide::idle`]).
    fn quiet(&self) -> bool {
        let pressed = match self.series.as_slice() {
            [.., (_, before, _), (_, after, _)] => after > before,
            _ => false,
        };
        !pressed && self.blind < REFLEX_REPLAN_AFTER_UNKNOWN_PASSES
    }

    /// Whether the hand still stands on the run.
    fn standing(&self) -> bool {
        !self.stopped && self.helper_ended.is_none()
    }
}

/// Where a run keeps its receipts: its evidence file, and the sink.
pub(crate) type Keeping = (Option<PathBuf>, Box<dyn ReceiptSink + Send>);

/// Everything the autopilot reaches outside itself, one seam a test
/// replaces whole: the helper, the question's wire, the seat's word, the
/// generator, the two ledgers, where a run keeps its receipts, the clocks,
/// and the operator's stop as this collect read it.
pub(crate) struct World<'a> {
    pub call: Call<'a>,
    pub ask: &'a Asker,
    /// The seat's mode, from the person's settings: whether a pass asks.
    pub mode: &'a mut dyn FnMut() -> JevMode,
    /// The seat's mode and whether it applies, from one reading of the
    /// settings and the ledger ([`systemone::standing_in`]).
    pub standing: &'a mut dyn FnMut() -> (JevMode, bool),
    pub generator: &'a mut dyn Generator,
    pub enabled: &'a mut dyn FnMut() -> bool,
    pub decisions: &'a mut dyn FnMut(Vec<Value>),
    pub plans: &'a mut dyn FnMut(Vec<Value>),
    /// Where a run keeps its receipts: its evidence file, and the sink.
    pub keeper: &'a mut dyn FnMut(&str) -> Keeping,
    /// Milliseconds on the steady clock, and since the epoch.
    pub now_ms: u64,
    pub wall_ms: i64,
    /// Why the operator is stopped, if it is: read each time it is asked,
    /// since a stop can come while a plan is written.
    pub stopped: &'a dyn Fn() -> Option<String>,
    /// The cover seat, the pause before a second look and the person's card
    /// — what a run whose window is covered is uncovered with (t-12979).
    pub cover: &'a mut dyn CoverJudge,
    pub pause: &'a mut dyn FnMut(Duration),
    pub person: &'a mut dyn FnMut(&Said) -> Decision,
}

/// What the person asked for: the goal, the app, the display, the seconds
/// and whether quotas renew, and — for a bench — the decision's forced word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Asked {
    pub goal: String,
    pub app: String,
    pub display: u64,
    pub seconds: u64,
    pub renew: bool,
    pub forced: Option<JevMode>,
}

impl Asked {
    /// `reflex-auto`'s words, as the parser left them.
    pub(crate) fn of(params: &Value) -> Self {
        let text = |key: &str| {
            params
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        Self {
            goal: text("goal"),
            app: text("app"),
            display: params.get("display").and_then(Value::as_u64).unwrap_or(0),
            seconds: params.get("seconds").and_then(Value::as_u64).unwrap_or(0),
            renew: params.get("renew").and_then(Value::as_bool) == Some(true),
            forced: params
                .get("l1")
                .and_then(Value::as_str)
                .and_then(|word| REFLEX_AUTO_L1.into_iter().find(|mode| mode.key() == word)),
        }
    }
}

/// The autopilot's carrier: every question that settles on one of its runs
/// is judged here — the seat's word read once, the answer's grounds, what
/// it is carried out as — and opens the window its label is read over.
struct Seat<'a> {
    judge: &'a mut Judge,
    mode: &'a mut dyn FnMut() -> JevMode,
    standing: &'a mut dyn FnMut() -> (JevMode, bool),
    forced: Option<JevMode>,
    /// The run standing now: its id, its epoch and the plan the helper runs.
    running: Option<(String, u64, String)>,
    /// The hand on the run standing now stood still ([`Run::quiet`]).
    quiet: bool,
    now_ms: u64,
    wall_ms: i64,
}

impl Carrier for Seat<'_> {
    fn mode(&mut self) -> JevMode {
        self.forced.unwrap_or_else(|| (self.mode)())
    }

    fn now_ms(&self) -> u64 {
        self.now_ms
    }

    /// The run standing, as this pass has just read it: the plan the helper
    /// says it runs now, and no run at all once the helper ended, held or
    /// forgot it — so an answer that lands inside this very pass is judged on
    /// the same reading the next pass would judge it on. A finishing run's
    /// reading says nothing about the run standing.
    fn reading(&mut self, read: &Value) {
        let read_run = read.get("runId").and_then(Value::as_str);
        if self
            .running
            .as_ref()
            .is_none_or(|(id, _, _)| read_run != Some(id.as_str()))
        {
            return;
        }
        if let Some("stopped" | "paused" | "missing") = read.get("state").and_then(Value::as_str) {
            self.running = None;
            return;
        }
        if let (Some((_, _, plan_hash)), Some(hash)) = (
            self.running.as_mut(),
            read.get("planHash").and_then(Value::as_str),
        ) {
            *plan_hash = hash.to_string();
        }
    }

    fn settled(&mut self, pending: &Pending, row: &mut Value) {
        // A bench's word stands as though the seat had risen (D5): its rows
        // say it was forced, and nothing is read of the person's ledger.
        let (mode, applies) = match self.forced {
            Some(mode) => (mode, mode.applies_with(true)),
            None => (self.standing)(),
        };
        row["mode"] = json!(mode.key());
        row[AT.canonical] = json!(self.wall_ms);
        let run = row["run"].as_str().unwrap_or_default().to_string();
        let outcome = row["outcome"].as_str().unwrap_or_default().to_string();
        let chosen = row.get("chosen").and_then(Value::as_str).and_then(|word| {
            [CONTINUE, PAUSE, REPLAN]
                .into_iter()
                .find(|option| *option == word)
        });
        let judge = &mut *self.judge;
        match (outcome.as_str(), chosen) {
            (ANSWERED, Some(chosen)) => {
                let running = self
                    .running
                    .as_ref()
                    .map(|(run, epoch, plan_hash)| Running {
                        run,
                        epoch: *epoch,
                        plan_hash,
                    });
                let verdict = Stamp::of(row).map_or(Err(Why::EpochMismatch), |stamp| {
                    reflex_decide::verdict(
                        &run,
                        &stamp,
                        running,
                        reflex_decide::age_at(&pending.snapshot, self.now_ms),
                        reflex_decide::idle(chosen, &pending.snapshot.state, self.quiet),
                        applies,
                    )
                });
                reflex_decide::carried(row, verdict);
                match verdict {
                    Ok(()) => {
                        let road = ANSWERING_ROADS
                            .into_iter()
                            .find(|road| row["road"] == json!(road))
                            .unwrap_or(ROAD_JEV);
                        *judge.tally.applied.entry(chosen).or_default() += 1;
                        *judge.tally.roads.entry(road).or_default() += 1;
                        judge.streak = 0;
                        if chosen != CONTINUE {
                            judge.carry = Some(Carry {
                                run: run.clone(),
                                decision: pending.id,
                                request_at: self.wall_ms,
                                chosen,
                            });
                        }
                    }
                    Err(why) => {
                        *judge.tally.invalid.entry(why.word()).or_default() += 1;
                        // A pause with nothing to stop was a usable answer
                        // not carried out: it neither escalates nor clears.
                        judge.streak = if !applies {
                            0
                        } else if matches!(why, Why::NotAuto | Why::Idle) {
                            judge.streak
                        } else {
                            judge.streak + 1
                        };
                    }
                }
                // Every answer is graded on what the hand did after it; a
                // carried-out re-plan across its two runs, elsewhere.
                if !(verdict.is_ok() && chosen == REPLAN) {
                    judge.open.push(Open {
                        run,
                        decision: pending.id,
                        request_at: self.wall_ms,
                        chosen,
                        applied: verdict.is_ok(),
                        since_ms: self.now_ms,
                        saw: false,
                    });
                }
            }
            (WITHDRAWN, _) => {}
            _ if row["road"] == json!(ROAD_DOOR) => {
                *judge.tally.door.entry(outcome).or_default() += 1;
            }
            (word, _) if word == systemone::TIMEOUT || names_a_schema_failure(word) => {
                judge.tally.unanswered += 1;
                judge.streak = if applies { judge.streak + 1 } else { 0 };
            }
            _ => *judge.tally.wire.entry(outcome).or_default() += 1,
        }
    }
}

enum NextPlan {
    /// A blank frame during a transition waits for the next ordinary collect.
    Screen {
        previous: Box<Previous>,
        waiting: bool,
    },
    Writing(plan::PendingPlan),
    Ready(Box<plan::Written>),
}

/// A plan being written while a run stands: its answer, polled; the run it
/// was asked beside and the scene that run's reading showed, both of which
/// must still stand for the answer to run; whether the reflex decision asked
/// for it — the seat must still apply when it comes — and when it was asked.
struct Replanning {
    next: NextPlan,
    run: Option<String>,
    scene: Option<reflex_decide::Scene>,
    judged: bool,
    request_at: i64,
}

impl Replanning {
    fn receive(&mut self) -> Result<(), String> {
        if let NextPlan::Writing(answer) = &self.next
            && let Some(written) = answer.poll()?
        {
            self.next = NextPlan::Ready(Box::new(written));
        }
        Ok(())
    }
}

/// One autopilot: the goal and the scope it acts in, what it read of the
/// app's window, its runs, and the reflex decision's account of them.
pub(crate) struct Autopilot {
    id: String,
    asked: Asked,
    scope: Scope,
    observed: Observed,
    workspace: Option<PathBuf>,
    facts: DoorFacts,
    /// The steady moment the whole autopilot's wall comes.
    deadline_ms: u64,
    /// The same steady clock as `World::now_ms`, sampled again after I/O.
    clock: Box<dyn Fn() -> u64 + Send>,
    epoch: u64,
    current: Option<Run>,
    /// Runs stopped or ended: their watch until it has every receipt, and
    /// their readings until the labels are written.
    finishing: Vec<Run>,
    judge: Judge,
    replanned: Vec<Replanned>,
    written: Vec<Written>,
    planning: Option<Replanning>,
    cancelled_plans: u64,
    stop: Arc<AtomicBool>,
}

/// An autopilot as the window keeps it: its stop, the run it stands on, its
/// account, and every run it started.
struct Registered {
    stop: Arc<AtomicBool>,
    current: Option<String>,
    /// The previous run has stopped. Stop can reach the replacement before
    /// the helper answers its start and before the next report is published.
    pending: Option<String>,
    report: Value,
    runs: Vec<String>,
}

impl Registered {
    fn owns(&self, run: &str) -> bool {
        self.pending.as_deref() == Some(run) || self.runs.iter().any(|owned| owned == run)
    }
}

fn registry() -> &'static Mutex<BTreeMap<String, Registered>> {
    static AUTOPILOTS: OnceLock<Mutex<BTreeMap<String, Registered>>> = OnceLock::new();
    AUTOPILOTS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// The account of the autopilot that started `run`, if one did.
pub(crate) fn report(run: &str) -> Option<Value> {
    registry()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
        .find(|registered| registered.owns(run))
        .map(|registered| registered.report.clone())
}

/// A stop named one of an autopilot's runs: the autopilot ends at its next
/// collect and writes no plan after it. Answers the run it stands on now,
/// to be stopped at once — `None` for a run no autopilot started.
pub(crate) fn stop_owner(run: &str) -> Option<Option<String>> {
    registry()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
        .find(|registered| registered.owns(run))
        .map(|registered| {
            registered.stop.store(true, Ordering::SeqCst);
            registered
                .pending
                .as_ref()
                .or(registered.current.as_ref())
                .cloned()
        })
}

/// An autopilot's id: unique in this window.
fn new_autopilot_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!(
        "ra-{}-{}",
        crate::project_runtime::now_epoch_ms(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// The local screen data a plan was written from. Preparation and
/// model time are measured separately from actual input receipts.
struct Observed {
    view: View,
    palette: Palette,
    began: std::time::Instant,
    read_ms: u64,
}

impl Observed {
    fn read(asked: &Asked, call: Call<'_>, prior: Option<&View>) -> Result<Self, ComputerUseError> {
        let began = std::time::Instant::now();
        let view = match prior {
            Some(view) => view.latest(asked, call)?,
            None => View::read(asked, call, None)?,
        };
        let palette = view.palette(call)?;
        let read_ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(Self {
            view,
            palette,
            began,
            read_ms,
        })
    }
}

/// One concrete surface for the whole run. App names alone cannot
/// distinguish an app restart or a second window in the same process.
#[derive(Debug, PartialEq, Eq)]
struct View {
    id: u64,
    owner: u64,
    started: u64,
    display: u64,
    target: String,
    stage: Stage,
    origin: (i32, i32),
    separate_handshake: bool,
}

impl View {
    fn stale() -> ComputerUseError {
        ComputerUseError::new(
            error_code::WINDOW_STALE,
            "the app window changed while planning",
        )
    }

    fn read(
        asked: &Asked,
        call: Call<'_>,
        selected: Option<u64>,
    ) -> Result<Self, ComputerUseError> {
        let mut windows = call(
            "listWindows",
            json!({
                "app": asked.app, "includeProcessStart": true, "includeReflexContext": true
            }),
        )?;
        if let Some(id) = selected {
            let listed = windows["windows"].as_array_mut().ok_or_else(Self::stale)?;
            listed.retain(|window| window["id"] == id);
            if listed.len() != 1 {
                return Err(Self::stale());
            }
        }
        // A helper predating the combined reply needs the separate reads.
        // A present but incomplete reply is not a reason to change helpers.
        let legacy;
        let displays = if let Some(context) = windows.get("reflexContext") {
            super::require_reflex(&context["reflex"])?;
            context
        } else {
            legacy = call("displays", json!({}))?;
            &legacy
        };
        let (stage, target) = plan::stage_of(displays, &windows, asked.display)
            .map_err(ComputerUseError::invalid_argument)?;
        let window = &windows["windows"][0];
        let pin = |value: &Value| value.as_u64().filter(|id| *id > 0).ok_or_else(Self::stale);
        let display = displays["displays"]
            .as_array()
            .and_then(|all| all.iter().find(|item| item["index"] == asked.display))
            .ok_or_else(Self::stale)?;
        if window["isOffscreen"] == true || window["isMinimized"] == true {
            return Err(Self::stale());
        }
        Ok(Self {
            id: pin(&window["id"])?,
            separate_handshake: windows.get("reflexContext").is_none(),
            owner: pin(&window["app"]["pid"])?,
            started: pin(&windows["processStart"])?,
            display: pin(&display["id"])?,
            origin: (
                i32::try_from(window["x"].as_i64().ok_or_else(Self::stale)?)
                    .map_err(|_| Self::stale())?,
                i32::try_from(window["y"].as_i64().ok_or_else(Self::stale)?)
                    .map_err(|_| Self::stale())?,
            ),
            target,
            stage,
        })
    }

    /// Re-read a moved window, never a replacement process, window or display.
    fn latest(&self, asked: &Asked, call: Call<'_>) -> Result<Self, ComputerUseError> {
        let next = Self::read(asked, call, Some(self.id))?;
        if self.id != next.id
            || self.owner != next.owner
            || self.started != next.started
            || self.display != next.display
            || self.target != next.target
        {
            return Err(Self::stale());
        }
        Ok(next)
    }

    fn pin(&self) -> Value {
        json!({
            "id": self.id, "pid": self.owner, "started": self.started,
            "x": self.origin.0, "y": self.origin.1,
            "width": self.stage.window.width, "height": self.stage.window.height,
        })
    }

    /// Request just this window. The provider checks its owner before the
    /// capture. Never substitute the desktop or another app's pixels.
    fn palette(&self, call: Call<'_>) -> Result<Palette, ComputerUseError> {
        let frame = call(
            "screenshotDesktop",
            json!({ "windowOnly": self.id, "windowOwner": self.owner, "reflexWindow": self.pin() }),
        )?;
        if frame["windowOnly"] != self.id
            || frame["windowProcessStart"] != self.started
            || frame["display"]["id"] != self.display
            // listWindows reports points rounded to the nearest integer.
            || frame["origin"]["x"].as_f64().map(f64::round) != Some(f64::from(self.origin.0))
            || frame["origin"]["y"].as_f64().map(f64::round) != Some(f64::from(self.origin.1))
        {
            return Err(Self::stale());
        }
        let image = crate::computer_use::screenshot_png(&frame)
            .and_then(|png| crate::computer_use::compare::decode_png(&png))
            .ok_or_else(|| {
                ComputerUseError::new(
                    error_code::SCREENSHOT_FAILED,
                    "the app window capture does not read",
                )
            })?;
        let visible = self.stage.in_window();
        plan::palette_of(&image, &visible).ok_or_else(|| {
            ComputerUseError::new(
                error_code::SCREENSHOT_FAILED,
                "the visible part of the app window has no distinct colours to follow",
            )
        })
    }
}

/// Map the reference pixels by the same rule the detector uses, with a
/// point-sized frame. A missing or inconsistent mapping falls back to
/// checking the whole window.
fn acting_place(plan: &ReflexPlan, stage: &Stage) -> Option<ScreenRect> {
    let display = PixelExtent {
        width: u32::try_from(stage.width).ok()?,
        height: u32::try_from(stage.height).ok()?,
    };
    let mut around: Option<(i64, i64, i64, i64)> = None;
    for detector in &plan.detectors {
        let (roi, _) = frame_roi(&detector.roi, detector.color.as_ref()?, &display)?;
        let edges = (roi.x, roi.y, roi.x + roi.width, roi.y + roi.height);
        around = Some(around.map_or(edges, |(left, top, right, bottom)| {
            (
                left.min(edges.0),
                top.min(edges.1),
                right.max(edges.2),
                bottom.max(edges.3),
            )
        }));
    }
    let (left, top, right, bottom) = around?;
    if left < stage.window.x
        || top < stage.window.y
        || right > stage.window.x.checked_add(stage.window.width)?
        || bottom > stage.window.y.checked_add(stage.window.height)?
    {
        return None;
    }
    // Points on a display are well inside f64's whole numbers.
    #[allow(clippy::cast_precision_loss)]
    let place = ScreenRect::new(
        (left - stage.window.x) as f64,
        (top - stage.window.y) as f64,
        (right - left) as f64,
        (bottom - top) as f64,
    );
    Some(place)
}

impl Autopilot {
    /// The autopilot's first plan, run: a generator a person set up, the
    /// door's own questions, the app's window and its palette, the plan the
    /// model writes — asked again with the window's refusal while the
    /// retries last — and the door and the start every plan passes. Nothing
    /// is asked of the helper, the screen or the generator before a
    /// generator is set up and the door is open.
    ///
    /// # Errors
    ///
    /// Why the autopilot did not start — the generator, the door, the app,
    /// the plan — before any hand moved.
    pub(crate) fn start(
        asked: Asked,
        facts: DoorFacts,
        workspace: Option<PathBuf>,
        world: &mut World<'_>,
    ) -> Result<(Self, Value), ComputerUseError> {
        Self::start_with_clock(asked, facts, workspace, world, super::steady_ms)
    }

    fn start_with_clock(
        asked: Asked,
        facts: DoorFacts,
        workspace: Option<PathBuf>,
        world: &mut World<'_>,
        clock: impl Fn() -> u64 + Send + 'static,
    ) -> Result<(Self, Value), ComputerUseError> {
        super::door_opens(&DoorFacts {
            enabled: enabled_now(&facts, world),
            ..facts.clone()
        })?;
        if asked.seconds == 0 {
            return Err(no_time());
        }
        super::run_policy(asked.seconds, asked.renew)?;
        plan::check_request()?;
        if let Some(why) = world.generator.unready() {
            return Err(ComputerUseError::new(
                error_code::UNSUPPORTED_CAPABILITY,
                format!(
                    "{}: the reflex autopilot writes its plans with the generator the Computer Use pane sets up — the Claude or Codex login the window runs its panes with, or a key the person chose — and no road of it can answer ({why}); reflex-start runs a plan of your own",
                    plan::NO_GENERATOR
                ),
            ));
        }
        let observed = Observed::read(&asked, world.call, None).inspect_err(|error| {
            if error.code == error_code::UNSUPPORTED_CAPABILITY {
                let refused = plan::unwritten(&error.code, world.generator.source());
                (world.plans)(vec![plan::ledger_row(
                    world.wall_ms,
                    None,
                    1,
                    &asked.goal,
                    None,
                    None,
                    &refused,
                    &error.code,
                )]);
            }
        })?;
        let mut autopilot = Self {
            id: new_autopilot_id(),
            scope: Scope {
                surface: Surface::MacosDesktop,
                target: observed.view.target.clone(),
            },
            deadline_ms: 0,
            clock: Box::new(clock),
            asked,
            observed,
            workspace,
            facts,
            epoch: 0,
            current: None,
            finishing: Vec::new(),
            judge: Judge {
                tally: Tally::new(),
                streak: 0,
                carry: None,
                open: Vec::new(),
            },
            replanned: Vec::new(),
            written: Vec::new(),
            planning: None,
            cancelled_plans: 0,
            stop: Arc::new(AtomicBool::new(false)),
        };
        let answer = autopilot.plan_and_start(world)?;
        autopilot.publish();
        Ok((autopilot, answer))
    }

    /// Ask for a plan and start it: the model's plan, the door, the helper's
    /// start, a new run under the next epoch — and the plan's ledger row,
    /// whatever became of it.
    fn plan_and_start(&mut self, world: &mut World<'_>) -> Result<Value, ComputerUseError> {
        // Capture can take longer than the caller has left.
        self.permitted(world)?;
        let written = plan::write_plan(
            world.generator,
            &plan::Ask {
                goal: &self.asked.goal,
                scope: &self.scope,
                stage: &self.observed.view.stage,
                palette: &self.observed.palette,
                seconds: self.asked.seconds,
                renew: self.asked.renew,
                previous: None,
            },
        );
        let request_at = world.wall_ms;
        self.start_written(world, written, request_at)
    }

    /// A written plan through the door and onto the helper: the wall it has
    /// left, the door every plan passes read as it stands now, the run
    /// standing — if one still stands — stopped only once the door let the
    /// new plan through, the new run under the next epoch, and the plan's
    /// ledger row whatever became of it. `request_at` is when it was asked.
    fn start_written(
        &mut self,
        world: &mut World<'_>,
        written: plan::Written,
        request_at: i64,
    ) -> Result<Value, ComputerUseError> {
        self.epoch += 1;
        let model = if written
            .answered
            .as_ref()
            .is_some_and(|row| !row.model.is_empty())
        {
            None
        } else {
            world.generator.model()
        };
        let row = |pilot: &Self, run: Option<&str>, outcome: &str| {
            plan::ledger_row(
                request_at,
                run,
                pilot.epoch,
                &pilot.asked.goal,
                Some(&pilot.observed.palette),
                model.as_deref(),
                &written,
                outcome,
            )
        };
        let validated = match &written.plan {
            Ok(validated) => validated,
            Err(word) => {
                (world.plans)(vec![row(self, None, word)]);
                return Err(ComputerUseError::new(
                    word.clone(),
                    format!(
                        "no plan passed the contract after {} requests: {}",
                        written.requests,
                        written
                            .refusals
                            .last()
                            .map_or("the generator did not answer", String::as_str)
                    ),
                ));
            }
        };
        let (run, answer, policy) = match self.start_run(validated, world) {
            Ok(started) => started,
            Err(refusal) => {
                (world.plans)(vec![row(self, None, &refusal.code)]);
                return Err(refusal);
            }
        };
        let id = run.id.clone();
        let plan_hash = run.stamp.plan_hash.clone();
        let start_ms = run.since_ms;
        let evidence = run.watch.report().evidence.clone();
        (world.plans)(vec![row(self, Some(&id), ANSWERED)]);
        let ready_ms = u64::try_from(self.observed.began.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.judge.tally.plans.push(json!({
            "run": id,
            "epoch": self.epoch,
            "planHash": plan_hash,
            "source": written.source,
            "promptVersion": plan::PROMPT_VERSION,
            "requests": written.requests,
            "readMs": self.observed.read_ms,
            "rttMs": written.rtt_ms,
            "readyMs": ready_ms,
            "refusals": written.refusals.len(),
        }));
        self.written.push(Written {
            run: id.clone(),
            request_at,
            since_ms: start_ms,
        });
        for replanned in self
            .replanned
            .iter_mut()
            .filter(|replanned| replanned.after.is_none())
        {
            replanned.after = Some((id.clone(), start_ms));
        }
        if let Some(old) = self.current.take() {
            self.finishing.push(old);
        }
        self.current = Some(run);
        Ok(json!({
            "runId": id,
            "state": answer.get("state").cloned().unwrap_or(Value::Null),
            AUTOPILOT: self.id,
            "epoch": self.epoch,
            "planHash": plan_hash,
            "renew": policy.renew,
            "runNs": policy.run_ns,
            "evidence": evidence,
            "plan": {
                "requests": written.requests,
                "refusals": written.refusals,
                "readMs": self.observed.read_ms,
                "rttMs": written.rtt_ms,
                "readyMs": ready_ms,
            },
        }))
    }

    fn check_stop(&self) -> Result<(), ComputerUseError> {
        if self.stop.load(Ordering::SeqCst) {
            return Err(ComputerUseError::new(
                STOPPED,
                "a person stopped the autopilot",
            ));
        }
        plan::check_request()
    }

    fn permitted(&self, world: &mut World<'_>) -> Result<(), ComputerUseError> {
        // A racing stop must not wait for a settings read. If the stop
        // happens during that read, check it again before dispatch.
        self.check_stop()?;
        super::door_opens(&DoorFacts {
            enabled: enabled_now(&self.facts, world),
            stopped: (world.stopped)().or_else(|| self.facts.stopped.clone()),
            ..self.facts.clone()
        })?;
        self.check_stop()
    }

    /// The first run gets the full request. Every replacement draws from
    /// the deadline fixed at the first dispatch, including time spent in I/O.
    fn start_budget(&self, world: &mut World<'_>) -> Result<(u64, u64), ComputerUseError> {
        self.permitted(world)?;
        let now = (self.clock)();
        let seconds = if self.epoch == 1 {
            self.asked.seconds
        } else {
            Duration::from_millis(self.deadline_ms.saturating_sub(now)).as_secs()
        };
        if seconds == 0 {
            return Err(no_time());
        }
        Ok((now, seconds))
    }

    fn start_run(
        &mut self,
        plan: &ValidatedPlan,
        world: &mut World<'_>,
    ) -> Result<(Run, Value, RunPolicy), ComputerUseError> {
        self.start_budget(world)?;
        super::require_desktop(plan)?;
        if let Some(workspace) = &self.workspace {
            let _ = std::fs::write(
                workspace.join(format!("reflex-auto-{}-{}.md", self.id, self.epoch)),
                plan.plan().written_sections(),
            );
        }
        let id = super::new_run_id();
        let mut params = super::start_params(plan, self.asked.display, &id);
        params["reflexWindow"] = self.observed.view.pin();
        if self.observed.view.latest(&self.asked, world.call)? != self.observed.view {
            return Err(View::stale());
        }
        if self.observed.view.separate_handshake {
            self.check_stop()?;
            super::handshake(world.call)?;
        }
        if self.epoch > 1 {
            self.start_budget(world)?;
        }
        if let Some(run) = &mut self.current
            && !run.stopped
        {
            (world.call)("reflexStop", json!({ "run": run.id }))?;
            run.stopped = true;
        }
        if self.epoch > 1 {
            // Stop and registration use the same lock. A stop before this
            // point sets the flag checked below. A later stop sees this id.
            let mut pilots = registry().lock().unwrap_or_else(PoisonError::into_inner);
            let pilot = pilots.get_mut(&self.id).ok_or_else(|| {
                ComputerUseError::new(STOPPED, "the autopilot is no longer registered")
            })?;
            pilot.pending = Some(id.clone());
        }
        let (start_ms, seconds) = self.start_budget(world)?;
        let policy = super::run_policy(seconds, self.asked.renew)?;
        if self.epoch == 1 {
            self.deadline_ms = start_ms.saturating_add(seconds.saturating_mul(1_000));
        }
        self.check_stop()?;
        let answer = launch(&id, params, &policy, world.call);
        // Stop can reach the helper before it has registered the start.
        // Stop this id again on return and drain even a refused start:
        // the helper may have issued receipts before it saw cancellation.
        let result = if self.epoch > 1 {
            self.permitted(world).and_then(|()| {
                if (self.clock)() >= self.deadline_ms {
                    Err(no_time())
                } else {
                    answer
                }
            })
        } else {
            answer
        };
        let plan = plan.plan();
        let stamp = Stamp {
            epoch: self.epoch,
            plan_hash: plan.plan_hash.clone(),
            forced: self.asked.forced.is_some(),
        };
        let make_run =
            |world: &mut World<'_>| Run::new(&id, stamp, plan, (world.keeper)(&id), start_ms);
        match result {
            Ok(answer) => Ok((make_run(world), answer, policy)),
            Err(error) if self.epoch == 1 => Err(error),
            Err(error) => {
                let _ = (world.call)("reflexStop", json!({ "run": id }));
                let mut run = make_run(world);
                run.stopped = true;
                run.watch.cancel();
                self.finishing.push(run);
                Err(error)
            }
        }
    }

    /// Why the autopilot ended, once it has: `{reason, said}`.
    #[cfg(test)]
    pub(crate) fn ended(&self) -> Option<&Value> {
        self.judge.tally.ended.as_ref()
    }

    /// End the autopilot: the run standing now is stopped, a decision not
    /// yet carried out never is, and a re-plan with no new run has nothing
    /// to be compared with.
    fn end(&mut self, world: &mut World<'_>, reason: &str, said: &str) {
        if self.judge.tally.ended.is_some() {
            return;
        }
        self.judge.tally.ended = Some(json!({ "reason": reason, "said": said }));
        self.cancel_plan();
        self.judge.carry = None;
        if let Some(mut run) = self.current.take() {
            if !run.stopped {
                let _ = (world.call)("reflexStop", json!({ "run": run.id }));
                run.stopped = true;
            }
            self.finishing.push(run);
        }
        for replanned in &mut self.replanned {
            if replanned.after.is_none() {
                replanned.failed = true;
            }
        }
    }

    /// End the autopilot on a press the helper held for the person
    /// (t-120197): the account says what was not pressed — `confirm`, the
    /// helper's `<kind>: <label>` — beside the helper's word and the
    /// sentence a person is told.
    fn end_held(&mut self, world: &mut World<'_>, confirm: &str) {
        let first = self.judge.tally.ended.is_none();
        self.end(world, CONFIRMATION_REQUIRED, &held_for_the_person(confirm));
        if first && let Some(ended) = self.judge.tally.ended.as_mut() {
            ended["confirm"] = json!(confirm);
        }
    }

    fn check_controls(&mut self, world: &mut World<'_>) {
        if self.judge.tally.ended.is_none() {
            if !(world.enabled)() {
                self.end(
                    world,
                    error_code::UNSUPPORTED_CAPABILITY,
                    "live reflex is switched off",
                );
            } else if self.stop.load(Ordering::SeqCst) {
                self.end(world, STOPPED, "a person stopped the autopilot");
            } else if let Some(reason) = (world.stopped)() {
                self.end(world, &reason, "the operator is stopped");
            } else if let Err(error) = super::super::input_policy::ensure_current() {
                self.end(world, &error.code, &error.message);
            } else if (self.clock)() >= self.deadline_ms {
                self.end(world, NO_TIME, "the autopilot's wall ended");
            }
        }
    }

    /// One collect: every run's watch passes — a stopped run's until its
    /// receipts are on disk — the decision the pass settled carried out, the
    /// escalation counted, the labels whose window closed written. True
    /// once the autopilot ended and every run's watch is done.
    pub(crate) fn tick(&mut self, world: &mut World<'_>) -> bool {
        self.check_controls(world);
        self.pass_every_run(world);
        if super::super::input_policy::capture().revoked() || self.stop.load(Ordering::SeqCst) {
            self.check_controls(world);
        }
        self.mind_the_cover(world);
        if self.judge.tally.ended.is_none()
            && let Some(run) = self.current.as_ref()
            && let Some(reason) = run.helper_ended.clone()
        {
            // The helper ended or held the run by itself — its wall, a
            // person's input, a full queue, a press held for the person —
            // and nothing re-plans after it.
            let confirm = run.helper_confirm.clone();
            match confirm.filter(|_| reason == CONFIRMATION_REQUIRED) {
                Some(confirm) => self.end_held(world, &confirm),
                None => self.end(world, &reason, "the helper ended the run"),
            }
        }
        self.act_on_what_settled(world, true);
        let done = self.judge.tally.ended.is_some()
            && self.current.is_none()
            && self.finishing.iter().all(|run| run.done);
        self.close_labels(world, done);
        self.publish();
        done
    }

    /// Between two collects (t-22110, every `REFLEX_SETTLE_MS`): a reflex
    /// decision's answer that came back since the last collect is judged and
    /// carried out now, and a plan a model finished writing since is started
    /// now — nothing is read from the helper, and the run's reading stays the
    /// last collect's: the answer is judged against the scene that reading
    /// showed, and its age is the reading's. Only the run standing settles
    /// here; a run finishing settles at its collect, as before.
    pub(crate) fn settle(&mut self, world: &mut World<'_>) {
        if self.judge.tally.ended.is_some()
            || (self.planning.is_none()
                && self.judge.carry.is_none()
                && self
                    .current
                    .as_ref()
                    .is_none_or(|run| run.watch.in_flight.is_none()))
        {
            return;
        }
        self.check_controls(world);
        if self.judge.tally.ended.is_some() {
            self.publish();
            return;
        }
        let running = self.running();
        let forced = self.asked.forced;
        let quiet = self.current.as_ref().is_some_and(Run::quiet);
        if let Some(run) = self.current.as_mut().filter(|run| run.standing()) {
            let scene = run
                .snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.scene.clone());
            let mut seat = Seat {
                judge: &mut self.judge,
                mode: &mut *world.mode,
                standing: &mut *world.standing,
                forced,
                running,
                quiet,
                now_ms: world.now_ms,
                wall_ms: world.wall_ms,
            };
            if run
                .watch
                .settle(scene.as_ref(), world.ask, &mut seat, &mut *world.decisions)
            {
                super::publish(&run.id, run.watch.report().clone());
            }
        }
        self.act_on_what_settled(world, false);
        self.publish();
    }

    /// What a collect or a settle left to do: the decision it settled is
    /// carried out, three unusable answers running end the autopilot, and a
    /// plan written meanwhile is started.
    fn act_on_what_settled(&mut self, world: &mut World<'_>, collected: bool) {
        if let Some(carry) = self.judge.carry.take()
            && self.judge.tally.ended.is_none()
            && self.current.as_ref().is_some_and(|run| run.id == carry.run)
        {
            self.carry_out(world, &carry);
        }
        if self.judge.tally.ended.is_none() && self.judge.streak >= REFLEX_ESCALATE_AFTER {
            self.end(
                world,
                ESCALATED,
                "the reflex decision came back unanswered or unfit to carry out three times running while it was carried out: the run stopped for a person",
            );
        }
        if self.judge.tally.ended.is_none() {
            self.poll_plan(world, collected);
        }
    }

    /// The run standing now — its id, its epoch and the plan the helper says
    /// it runs — as every question's verdict reads it.
    fn running(&self) -> Option<(String, u64, String)> {
        self.current
            .as_ref()
            .filter(|run| run.standing())
            .map(|run| {
                (
                    run.id.clone(),
                    run.stamp.epoch,
                    run.helper_plan
                        .clone()
                        .unwrap_or_else(|| run.stamp.plan_hash.clone()),
                )
            })
    }

    fn pass_every_run(&mut self, world: &mut World<'_>) {
        let running = self.running();
        let forced = self.asked.forced;
        let quiet = self.current.as_ref().is_some_and(Run::quiet);
        let runs = self
            .finishing
            .iter_mut()
            .filter(|run| !run.done)
            .chain(self.current.as_mut());
        for run in runs {
            let mut seat = Seat {
                judge: &mut self.judge,
                mode: &mut *world.mode,
                standing: &mut *world.standing,
                forced,
                running: running.clone(),
                quiet,
                now_ms: world.now_ms,
                wall_ms: world.wall_ms,
            };
            let passed = run.watch.pass_carried(
                &mut *world.call,
                run.sink.as_mut(),
                &mut seat,
                world.ask,
                &mut *world.decisions,
            );
            if let Some(read) = &passed.read
                && run.observe(read, world.now_ms)
            {
                for open in self.judge.open.iter_mut().filter(|open| open.run == run.id) {
                    open.saw = true;
                }
            }
            run.done = passed.done;
            super::publish(&run.id, run.watch.report().clone());
        }
    }

    /// A pause stops the hand at once. A re-plan leaves a valid run standing
    /// while its writer works; only a validated answer replaces that run.
    fn carry_out(&mut self, world: &mut World<'_>, carry: &Carry) {
        let Some(run) = self.current.as_ref() else {
            return;
        };
        let blind = run.blind >= REFLEX_REPLAN_AFTER_UNKNOWN_PASSES;
        if carry.chosen == REPLAN {
            let to = run.last_ms();
            self.replanned.push(Replanned {
                run: carry.run.clone(),
                decision: carry.decision,
                request_at: carry.request_at,
                before: run.share_between(to.saturating_sub(REFLEX_REPLAN_COMPARE_MS), to),
                after: None,
                failed: false,
            });
        }
        let previous = run.previous();
        if carry.chosen == PAUSE {
            self.cancel_plan();
            if let Some(mut run) = self.current.take() {
                let _ = (world.call)("reflexStop", json!({ "run": run.id }));
                run.stopped = true;
                self.finishing.push(run);
            }
            if !blind {
                self.end(world, PAUSED, "the reflex decision paused the run while its detectors still found something: it waits for a person");
                return;
            }
        }
        self.queue_plan(world, previous, true);
    }

    /// Ask for a later plan without waiting for it: one at a time — a plan
    /// already being written is not asked again — for what is left of the
    /// wall, remembered beside the run and the scene it was asked on.
    /// `judged` says the reflex decision asked for it, so the seat must
    /// still apply when its answer comes.
    fn queue_plan(&mut self, world: &mut World<'_>, previous: Previous, judged: bool) {
        if self.planning.is_some() {
            return;
        }
        self.planning = Some(Replanning {
            next: NextPlan::Screen {
                previous: Box::new(previous),
                waiting: false,
            },
            run: self.current.as_ref().map(|run| run.id.clone()),
            scene: self
                .current
                .as_ref()
                .and_then(|run| run.snapshot.as_ref())
                .and_then(|snapshot| snapshot.scene.clone()),
            judged,
            request_at: world.wall_ms,
        });
    }

    /// Refresh once, then give only the remaining wall to the writer. A
    /// transient blank never replays the initial palette or stops a valid
    /// run. An identity or permission failure is terminal.
    fn read_for_plan(&mut self, world: &mut World<'_>) -> Result<(), ComputerUseError> {
        let Some(planning) = self.planning.as_mut() else {
            return Ok(());
        };
        let NextPlan::Screen { previous, waiting } = &mut planning.next else {
            return Ok(());
        };
        let left = self.deadline_ms.saturating_sub((self.clock)());
        if left < LEAST_PLAN_WALL_MS {
            return Err(no_time());
        }
        self.observed = match Observed::read(&self.asked, world.call, Some(&self.observed.view)) {
            Ok(observed) => observed,
            Err(error) if error.code == error_code::SCREENSHOT_FAILED => {
                *waiting = true;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        if !(world.enabled)() || self.stop.load(Ordering::SeqCst) {
            return Err(super::super::input_policy::revoked());
        }
        super::super::input_policy::ensure_current()?;
        let left = self.deadline_ms.saturating_sub((self.clock)());
        if left < LEAST_PLAN_WALL_MS {
            return Err(no_time());
        }
        planning.request_at = world.wall_ms;
        planning.next = NextPlan::Writing(world.generator.plan_later(
            &plan::Ask {
                goal: &self.asked.goal,
                scope: &self.scope,
                stage: &self.observed.view.stage,
                palette: &self.observed.palette,
                seconds: left / 1_000,
                renew: self.asked.renew,
                previous: Some(previous),
            },
            Duration::from_millis(left).min(Duration::from_secs(self.asked.seconds)),
        ));
        planning.receive().map_err(|word| {
            ComputerUseError::new(word, "the background plan writer ended without an answer")
        })
    }

    /// Withdraw the plan being written, if one is: its answer is never
    /// read, and the status counts it.
    fn cancel_plan(&mut self) {
        if self.planning.take().is_some() {
            self.cancelled_plans += 1;
        }
    }

    /// Look, without waiting, whether the plan being written has come, and
    /// run it only if what it was asked on still stands: the seat still
    /// applies (for a plan the decision asked for), and the run it was
    /// asked beside is the one standing, on the plan and the scene it was
    /// then. A premise that changed ends the autopilot — a plan for another
    /// scene is never run — a reading too old to prove the scene holds the
    /// plan for the next one, and a writer that went ends it by its word.
    fn poll_plan(&mut self, world: &mut World<'_>, collected: bool) {
        let Some(planning) = self.planning.as_mut() else {
            return;
        };
        if let Err(word) = planning.receive() {
            self.end(
                world,
                &word,
                "the background plan writer ended without an answer",
            );
            return;
        }
        // Recheck the standing seat at every collect and immediately upon
        // a reply. A blank frame is sampled only once per collect.
        if !collected
            && matches!(
                planning.next,
                NextPlan::Writing(_) | NextPlan::Screen { waiting: true, .. }
            )
        {
            return;
        }
        let applicable = !planning.judged
            || match self.asked.forced {
                Some(mode) => mode.applies_with(true),
                None => (world.standing)().1,
            };
        // The premises the plan was asked on, as the run's newest reading
        // shows them: the same run, the plan the helper says it runs, the
        // scene the reading was of, and a capture the window can date and
        // trust — the reflex table's own age for a reading a decision may
        // act on.
        let premises = planning.run.as_deref().map_or(Ok(()), |id| {
            let run = self
                .current
                .as_ref()
                .filter(|run| run.id == id)
                .ok_or(Why::EpochMismatch)?;
            if run.helper_plan.as_deref() != Some(run.stamp.plan_hash.as_str()) {
                return Err(Why::PlanMismatch);
            }
            let snapshot = run.snapshot.as_ref().ok_or(Why::Stale)?;
            if planning.scene.is_none() || snapshot.scene != planning.scene {
                return Err(Why::EpochMismatch);
            }
            if snapshot.capture.is_none()
                || reflex_decide::age_at(snapshot, (self.clock)())
                    .is_none_or(|age| age > REFLEX_APPLY_MAX_AGE_MS)
            {
                return Err(Why::Stale);
            }
            Ok(())
        });
        let fit = if applicable {
            premises
        } else {
            Err(Why::NotAuto)
        };
        match fit {
            Ok(()) => {}
            // A reading the window cannot date, or one older than the table
            // lets a decision act on, proves nothing about the scene the
            // plan was written for: the plan waits for a fresh reading, and
            // a run that stays blind ends by its own rules, not by its plan.
            Err(Why::Stale) => return,
            Err(why) => {
                self.end(
                    world,
                    why.word(),
                    "the pending plan's execution context no longer stands",
                );
                return;
            }
        }
        if matches!(planning.next, NextPlan::Screen { .. }) {
            self.check_controls(world);
            if self.judge.tally.ended.is_some() {
                return;
            }
            if let Err(error) = self.read_for_plan(world) {
                self.end(world, &error.code, &error.message);
                return;
            }
        }
        if !self
            .planning
            .as_ref()
            .is_some_and(|plan| matches!(plan.next, NextPlan::Ready(_)))
        {
            return;
        }
        let Some(Replanning {
            next: NextPlan::Ready(written),
            request_at,
            ..
        }) = self.planning.take()
        else {
            return;
        };
        if let Some(run) = &self.current {
            let to = run.last_ms();
            let before = run.share_between(to.saturating_sub(REFLEX_REPLAN_COMPARE_MS), to);
            for replan in self
                .replanned
                .iter_mut()
                .filter(|replan| replan.run == run.id && replan.after.is_none())
            {
                replan.before = before;
            }
        }
        if let Err(refusal) = self.start_written(world, *written, request_at) {
            self.end(world, &refusal.code, &refusal.message);
        }
    }

    /// The run standing now, whose place in the app's window another window
    /// hides — at least [`REFLEX_COVER_STOP_PERMILLE`] of it (t-12979): the
    /// hand is stopped before it presses again, the
    /// window is uncovered — to the front, moved clear, or by the person —
    /// and a plan is written for where it stands now; or the autopilot ends
    /// for the person, the hand still. A window list that does not read, or
    /// a window not on it, is the helper's own boundary to answer, as before.
    fn mind_the_cover(&mut self, world: &mut World<'_>) {
        let window = self.observed.view.id;
        let Some(run) = self.current.as_ref().filter(|run| run.standing()) else {
            return;
        };
        if self.judge.tally.ended.is_some() {
            return;
        }
        let local = acting_place(&run.plan, &self.observed.view.stage);
        let needs = Needs::Under(REFLEX_COVER_STOP_PERMILLE);
        let covered = crate::computer_use::marks::desktop_windows(world.call)
            .ok()
            .and_then(|listed| cover_of(&listed, window, local))
            .is_some_and(|cover| !needs.met(&cover));
        if !covered {
            return;
        }
        let Some(mut run) = self.current.take() else {
            return;
        };
        self.cancel_plan();
        let _ = (world.call)("reflexStop", json!({ "run": run.id }));
        run.stopped = true;
        let previous = run.previous();
        self.finishing.push(run);
        let wall = world.wall_ms;
        let at = move || wall;
        let uncovered = cover::uncover(
            Place {
                window,
                local,
                needs,
            },
            &mut Hand {
                call: &mut *world.call,
                pause: &mut *world.pause,
                person: &mut *world.person,
                wall_ms: &at,
            },
            &mut *world.cover,
        );
        match uncovered {
            Ok(Uncovered::Clear { .. }) => self.queue_plan(world, previous, false),
            Ok(Uncovered::Held { held, over }) => self.end(
                world,
                COVERED,
                &format!(
                    "the app's window was covered{} and no move of its own uncovered it ({}): the hand stopped for a person",
                    if over.is_empty() {
                        String::new()
                    } else {
                        format!(" by a window of {over}")
                    },
                    held.word()
                ),
            ),
            Err(refusal) => self.end(world, &refusal.code, &refusal.message),
        }
    }

    /// The run named `id`, standing or finished.
    fn run(&self, id: &str) -> Option<&Run> {
        self.current
            .iter()
            .chain(&self.finishing)
            .find(|run| run.id == id)
    }

    /// Write every label whose window closed — or all of them, once the
    /// autopilot is done: a decision's on what its run did in the window
    /// after it, a re-plan's on its two runs, a plan's on its run's first
    /// seconds.
    fn close_labels(&mut self, world: &mut World<'_>, all: bool) {
        let now = world.now_ms;
        let mut decided = Vec::new();
        let mut open = Vec::new();
        for window in std::mem::take(&mut self.judge.open) {
            let run = self.run(&window.run);
            let standing = run.is_some_and(Run::standing);
            let due = now >= window.since_ms + REFLEX_LABEL_WINDOW_MS;
            if standing && !due && !all {
                open.push(window);
                continue;
            }
            let share = run.map_or(
                Share::Screen {
                    pressed: 0,
                    missed: 0,
                },
                |run| {
                    run.share_between(window.since_ms, if standing { now } else { run.last_ms() })
                },
            );
            // A window a run's end cut short grades nothing — unless the end
            // was the answer's own: a pause carried out.
            let marks = if standing || (window.applied && window.chosen == PAUSE) {
                reflex_decide::marks_on(
                    window.chosen,
                    &reflex_decide::Window {
                        share,
                        wrong: 0,
                        blind: !window.saw,
                        live: standing,
                    },
                )
            } else {
                Err(WINDOW_CUT)
            };
            decided.push(reflex_decide::label_row(
                &window.run,
                window.decision,
                window.request_at,
                share.json(),
                marks,
            ));
        }
        self.judge.open = open;
        let mut replanned = Vec::new();
        for label in std::mem::take(&mut self.replanned) {
            let (marks, measured) = match &label.after {
                Some((after, since)) => {
                    let run = self.run(after);
                    if run.is_some_and(Run::standing)
                        && now < since + REFLEX_REPLAN_COMPARE_MS
                        && !all
                    {
                        replanned.push(label);
                        continue;
                    }
                    let after = run.map_or(
                        Share::Screen {
                            pressed: 0,
                            missed: 0,
                        },
                        |run| run.share_between(*since, since + REFLEX_REPLAN_COMPARE_MS),
                    );
                    (
                        reflex_decide::replan_marks(label.before, after),
                        json!({ "before": label.before.json(), "after": after.json() }),
                    )
                }
                None if label.failed || all => {
                    (Err(NOT_REPLANNED), json!({ "before": label.before.json() }))
                }
                None => {
                    replanned.push(label);
                    continue;
                }
            };
            decided.push(reflex_decide::label_row(
                &label.run,
                label.decision,
                label.request_at,
                measured,
                marks,
            ));
        }
        self.replanned = replanned;
        if !decided.is_empty() {
            (world.decisions)(decided);
        }
        let mut written = Vec::new();
        let mut plans = Vec::new();
        for label in std::mem::take(&mut self.written) {
            let run = self.run(&label.run);
            let due = now >= label.since_ms + REFLEX_PLAN_LABEL_MS;
            if run.is_some_and(Run::standing) && !due && !all {
                written.push(label);
                continue;
            }
            let share = run.map_or(
                Share::Screen {
                    pressed: 0,
                    missed: 0,
                },
                |run| run.share_between(label.since_ms, label.since_ms + REFLEX_PLAN_LABEL_MS),
            );
            plans.push(json!({
                (AT.canonical): world.wall_ms,
                (LABEL.canonical): label.run,
                (REQUEST_AT.canonical): label.request_at,
                (KIND_KEY): LABEL_KIND,
                "share": share.json(),
                "cut": !due,
            }));
        }
        self.written = written;
        if !plans.is_empty() {
            (world.plans)(plans);
        }
    }

    /// The autopilot's account, as a status of any of its runs carries it.
    pub(crate) fn rendered(&self) -> Value {
        let tally = &self.judge.tally;
        json!({
            "id": self.id,
            "goalHash": zerocode_core::jev::fingerprint_of(&self.asked.goal),
            "scope": self.scope,
            "current": self.current.as_ref().map(|run| json!({
                "run": run.id, "epoch": run.stamp.epoch, "planHash": run.stamp.plan_hash,
            })),
            "planning": self.planning.is_some(),
            "waitingForScreen": self.planning.as_ref().is_some_and(|plan| matches!(plan.next, NextPlan::Screen { waiting: true, .. })),
            "cancelledPlans": self.cancelled_plans,
            "planAccountingComplete": self.planning.is_none() && self.cancelled_plans == 0,
            "l1": { "forced": self.asked.forced.map(JevMode::key) },
            "roads": tally.roads,
            "applied": tally.applied,
            "invalid": tally.invalid,
            "unanswered": tally.unanswered,
            "door": tally.door,
            "wire": tally.wire,
            "plans": tally.plans,
            "ended": tally.ended,
        })
    }

    fn publish(&self) {
        let registration = Registered {
            stop: Arc::clone(&self.stop),
            current: self.current.as_ref().map(|run| run.id.clone()),
            pending: None,
            report: self.rendered(),
            runs: self
                .finishing
                .iter()
                .chain(&self.current)
                .map(|run| run.id.clone())
                .collect(),
        };
        registry()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(self.id.clone(), registration);
    }

    /// The helper's session went: nothing more can be read of any run, and
    /// the autopilot ends on it.
    fn lost_the_session(&mut self) {
        self.cancel_plan();
        if let Some(run) = self.current.take() {
            self.finishing.push(run);
        }
        for run in self.finishing.iter_mut().filter(|run| !run.done) {
            run.watch.unverified();
            run.done = true;
            super::publish(&run.id, run.watch.report().clone());
        }
        if self.judge.tally.ended.is_none() {
            self.judge.tally.ended = Some(json!({
                "reason": SESSION, "said": "the helper's session ended",
            }));
        }
        self.publish();
    }
}

/// Wait for a decision or plan, at most until the next session check.
fn wait_for_reply(next_collect: std::time::Instant) -> bool {
    let Some(left) = next_collect.checked_duration_since(std::time::Instant::now()) else {
        return false;
    };
    std::thread::park_timeout(left.min(Duration::from_millis(REFLEX_SETTLE_MS)));
    std::time::Instant::now() < next_collect
}

/// `reflex-auto`, as the window answers it: the first plan run on this
/// thread — its refusals said at once — and the autopilot then carried on a
/// thread of its own, every collect, while the helper's session stands.
///
/// # Errors
///
/// Why nothing started.
pub(crate) fn begin(
    params: &Value,
    facts: DoorFacts,
    generator: Setup,
    mut enabled: impl FnMut() -> bool + Send + 'static,
    call: Call<'_>,
) -> Result<Value, ComputerUseError> {
    let asked = Asked::of(params);
    let workspace = super::super::evidence::session_dir(crate::project_runtime::now_epoch_ms());
    let wire = Wire::of_this_machine();
    let ask = super::asker(wire.clone(), workspace.clone());
    let setup = generator;
    let mut epoch = super::super::session_epoch();
    let (autopilot, answer) = {
        // Bind the collector when the helper answers. Writing the plan's
        // ledger row can outlast this session.
        let mut starting = |method: &str, params: Value| {
            let answer = call(method, params)?;
            if method == "reflexStart" {
                epoch = super::super::session_epoch();
            }
            Ok(answer)
        };
        let mut generator = LiveWriter::window(setup.clone());
        let mut roads = Roads::of(&wire, workspace.clone());
        let mut world = roads.world(&mut starting, &ask, &mut generator, &mut enabled);
        Autopilot::start(asked, facts, workspace.clone(), &mut world)?
    };
    let input_policy = super::super::input_policy::capture();
    std::thread::spawn(move || {
        let _input_policy = super::super::input_policy::enter_captured(input_policy);
        let mut autopilot = autopilot;
        let id = autopilot.id.clone();
        let mut call = super::collector_call(epoch, |run| {
            registry()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&id)
                .is_some_and(|registered| registered.owns(run))
        });
        let mut generator = plan::Background::window(setup);
        let mut roads = Roads::of(&wire, workspace);
        loop {
            if !super::super::session_stands() || super::super::session_epoch() != epoch {
                autopilot.lost_the_session();
                return;
            }
            let mut world = roads.world(&mut call, &ask, &mut generator, &mut enabled);
            let next = std::time::Instant::now() + Duration::from_millis(REFLEX_COLLECT_MS);
            if autopilot.tick(&mut world) {
                return;
            }
            // A reply unblocks this thread after sending. A pending unpark
            // token also covers replies that arrived just before the wait.
            // An early wake never advances the regular collection deadline.
            while wait_for_reply(next) {
                if !super::super::session_stands() || super::super::session_epoch() != epoch {
                    autopilot.lost_the_session();
                    return;
                }
                let mut world = roads.world(&mut call, &ask, &mut generator, &mut enabled);
                autopilot.settle(&mut world);
            }
        }
    });
    Ok(answer)
}

/// The window's own roads for an autopilot: the seat's word and standing
/// read off this machine's settings and ledger, the reflex decision's
/// ledger and the plans' beside it, and each run's receipts in the evidence
/// folder.
struct Roads {
    mode: Box<dyn FnMut() -> JevMode + Send>,
    standing: Box<dyn FnMut() -> (JevMode, bool) + Send>,
    decisions: Box<dyn FnMut(Vec<Value>) + Send>,
    plans: Box<dyn FnMut(Vec<Value>) + Send>,
    keeper: Box<dyn FnMut(&str) -> Keeping + Send>,
    cover: LiveCoverJudge,
    pause: fn(Duration),
    person: fn(&Said) -> Decision,
}

impl Roads {
    fn of(wire: &Wire, workspace: Option<PathBuf>) -> Self {
        let decisions = systemone::ledger_of(wire, &REFLEX_DECIDE);
        let plans = decisions
            .as_deref()
            .and_then(std::path::Path::parent)
            .map(|dir| dir.join(REFLEX_PLAN_LEDGER));
        let (for_mode, for_standing) = (wire.clone(), wire.clone());
        let cover = LiveCoverJudge::here(workspace.as_deref());
        Self {
            cover,
            pause: std::thread::sleep,
            person: cover::ask_the_person,
            mode: Box::new(move || {
                REFLEX_DECIDE.mode_in_run(&for_mode.settings_root(), Asking::Fresh)
            }),
            standing: Box::new(move || {
                systemone::standing_in(&for_standing, &REFLEX_DECIDE, Asking::Fresh)
            }),
            decisions: Box::new(move |rows| super::record_decisions(decisions.as_deref(), rows)),
            plans: Box::new(move |rows| {
                if let Some(ledger) = &plans {
                    systemone::append_rows(ledger, &rows);
                }
            }),
            keeper: Box::new(move |run| {
                let evidence = workspace
                    .as_deref()
                    .map(|dir| super::receipts_file(dir, run));
                (
                    evidence.clone(),
                    Box::new(FileSink(evidence)) as Box<dyn ReceiptSink + Send>,
                )
            }),
        }
    }

    fn world<'a>(
        &'a mut self,
        call: Call<'a>,
        ask: &'a Asker,
        generator: &'a mut dyn Generator,
        enabled: &'a mut dyn FnMut() -> bool,
    ) -> World<'a> {
        World {
            call,
            ask,
            mode: &mut *self.mode,
            standing: &mut *self.standing,
            generator,
            enabled,
            decisions: &mut *self.decisions,
            plans: &mut *self.plans,
            keeper: &mut *self.keeper,
            now_ms: super::steady_ms(),
            wall_ms: crate::project_runtime::now_epoch_ms(),
            stopped: &super::super::guard::stopped_reason,
            cover: &mut self.cover,
            pause: &mut self.pause,
            person: &mut self.person,
        }
    }
}

#[cfg(test)]
mod tests;
