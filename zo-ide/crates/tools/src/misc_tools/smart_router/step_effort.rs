//! The step effort governor's seat and ledger — the tools-layer half of
//! `runtime::conversation::step_effort` (docs/design/zo-step-effort-governor-20260921.md).
//!
//! The runtime decides a request's effort per step and tells an observer;
//! this module is that observer's pen and the seat the runtime asks. Three
//! kinds of line share one file, `step-effort-zo.jsonl`, beside the routing
//! seat's: the governor's own `step` rows (a decision each; no `outcome`, so
//! the seat's counter never reads one as a request), the `judgment` rows a
//! Jev question left (the same vocabulary every other seat's rows carry), and
//! the `label` rows written one step after a judgment was consulted — the
//! seat's own `agreed`, which is what `auto` rises on.
//!
//! Every judgment goes through the Jev door (`jev_gate`) as the routing seat's
//! does: no key, Jev off, a workspace nobody consented to or a spent day is a
//! row that names the refusal and sends nothing. The question is detached —
//! the runtime reads the answer at its next step — so a slow answer costs the
//! turn nothing, and one that comes after the next step is simply late.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use api::{SystemOneFailure, SYSTEMONE_MODEL};
use runtime::{
    DecisionVerdict, RouteTaskComplexity, StepAskContext, StepEffortSeat, StepEvent, StepJudgment,
    STEP_RUBRIC_VERSION,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zerocode_core::jev::door::{self, Refused, ANSWERED_OUTCOME};
use zerocode_core::jev::promote;
use zerocode_core::jev::{task_fingerprint, JevMode, ZO_STEP_EFFORT};

use super::jev_gate::{self, remember_bounded, JevDoor};
use super::shadow_ledger::{append_shadow_row, now_ms, shadow_ledger_path, unix_millis, SHADOW_LEDGER_MAX_BYTES};
use crate::misc_tools::agent_tools::shared_agent_runtime;

/// The governor's ledger file — the use table's name for the seat's ledger.
pub const STEP_EFFORT_FILE: &str = ZO_STEP_EFFORT.ledger;

/// The settings key the seat's mode is read from, under `smart`.
pub const STEP_EFFORT_SETTING: &str = ZO_STEP_EFFORT.setting;

/// The word a judgment row carries as its kind.
pub const JUDGMENT_ROW_KIND: &str = "judgment";

/// The wall a step judgment is held to: an answer past it is late for the
/// next request, which is the only request it could have moved.
pub const STEP_JUDGMENT_DEADLINE: Duration =
    Duration::from_millis(zerocode_core::jev::STEP_EFFORT_APPLY_DEADLINE_MS);

/// Where a project's step effort ledger lives.
#[must_use]
pub fn step_effort_path(cwd: &Path) -> PathBuf {
    shadow_ledger_path(cwd, STEP_EFFORT_FILE)
}

/// How `smart.zoStepEffort` reads — told apart from an absent key, because the
/// two mean different things to the governor: a word is the seat's mode
/// (the use table's reading, where anything unknown is `off`), and no word
/// at all leaves the table running in shadow and the seat unasked
/// (docs/design/zo-step-effort-governor-20260921.md §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepEffortWord {
    /// The key is not in the merged settings.
    Absent,
    /// The key is set; the mode is the use table's reading of it.
    Set(JevMode),
}

impl StepEffortWord {
    /// Whether the governor's table runs at all: everything but a written
    /// `off`.
    #[must_use]
    pub fn governs(self) -> bool {
        match self {
            Self::Absent => true,
            Self::Set(mode) => mode.asks(),
        }
    }

    /// Whether the seat is asked: only a written mode that asks.
    #[must_use]
    pub fn asks(self) -> bool {
        matches!(self, Self::Set(mode) if mode.asks())
    }

    /// Whether the requests carry the governor's effort, given the seat's
    /// standing for `auto`.
    #[must_use]
    pub fn applies_with(self, raised: bool) -> bool {
        matches!(self, Self::Set(mode) if mode.applies_with(raised))
    }
}

/// `smart.zoStepEffort` in a merged settings document. No word of the seat's
/// own is the seat's recommendation while Jev is switched on — the use
/// table's own reading ([`zerocode_core::jev::JevUse::mode_in`]) — and
/// [`StepEffortWord::Absent`] otherwise.
#[must_use]
pub fn step_effort_word_in(root: &Value) -> StepEffortWord {
    match ZO_STEP_EFFORT.word_in(root) {
        None if !door::switched_on(root) => StepEffortWord::Absent,
        _ => StepEffortWord::Set(ZO_STEP_EFFORT.mode_in(root)),
    }
}

/// `smart.zoStepEffort` for a project; `None` when the merged settings cannot
/// be read, which installs no governor at all.
#[must_use]
pub fn step_effort_word(cwd: &Path) -> Option<StepEffortWord> {
    super::settings::merged_settings_root(cwd).map(|root| step_effort_word_in(&root))
}

/// Whether the seat has been raised to acting by its own evidence, read from
/// the ledger it writes.
#[must_use]
pub fn step_effort_raised(cwd: &Path) -> bool {
    super::jev_summary::raised_in(&ZO_STEP_EFFORT, &step_effort_path(cwd))
}

/// Append one of the governor's events — a decision, or a progress mark —
/// to the project's ledger.
pub fn record_step_event(cwd: &Path, event: &StepEvent) -> std::io::Result<()> {
    append_shadow_row(&step_effort_path(cwd), event, SHADOW_LEDGER_MAX_BYTES)
}

/// One judgment the seat asked, as the ledger keeps it: the seat table's
/// vocabulary, so the one counter every seat shares reads it unchanged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepJudgmentRow {
    pub kind: String,
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<String>,
    pub step: u32,
    /// The version of the words the judgment was asked ([`STEP_RUBRIC_VERSION`],
    /// t-10010): a row that names none was asked the first version's.
    pub rubric_version: u32,
    /// Why the seat was asked: the governor's own word.
    pub why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub outcome: String,
    pub elapsed_ms: u64,
    pub retries: u32,
    pub cached: bool,
    pub requests: u32,
    pub redacted_lines: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jev: Option<BTreeMap<String, JudgedAxis>>,
    /// What the server said beside a refusal (t-58193).
    #[serde(flatten)]
    pub server_said: jev_gate::ServerSaid,
}

/// One axis of the typed judgment as the ledger keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JudgedAxis {
    pub choice: String,
    pub probabilities: BTreeMap<String, f64>,
    pub confidence: f64,
}

/// The ledger's axes for a verdict: each token and its probability by name.
pub(super) fn judged_axes(verdict: &DecisionVerdict) -> BTreeMap<String, JudgedAxis> {
    verdict
        .readings()
        .iter()
        .map(|reading| {
            let axis = reading.axis;
            let judged = JudgedAxis {
                choice: axis.tokens[reading.position].to_string(),
                probabilities: axis
                    .tokens
                    .iter()
                    .zip(reading.probabilities)
                    .map(|(token, probability)| ((*token).to_string(), *probability))
                    .collect(),
                confidence: reading.confidence,
            };
            (axis.name.to_string(), judged)
        })
        .collect()
}

impl StepJudgmentRow {
    fn new(ask: &OwnedAsk, outcome: String) -> Self {
        Self {
            kind: JUDGMENT_ROW_KIND.to_string(),
            at: unix_millis(),
            attempt: ask.attempt.clone(),
            step: ask.step,
            rubric_version: STEP_RUBRIC_VERSION,
            why: ask.why.clone(),
            model: None,
            outcome,
            elapsed_ms: 0,
            retries: 0,
            cached: false,
            requests: 0,
            redacted_lines: 0,
            input_tokens: None,
            jev: None,
            server_said: jev_gate::ServerSaid::default(),
        }
    }
}

/// One question, owned: it outlives the runtime's borrow.
#[derive(Debug, Clone)]
struct OwnedAsk {
    step: u32,
    why: String,
    /// The seat's state for the step (`runtime::step_state`).
    state: Value,
    attempt: Option<String>,
}

/// What a judgment left for the runtime to read at its next step.
#[derive(Debug, Clone)]
struct Remembered {
    model: String,
    complexity: RouteTaskComplexity,
    jev: BTreeMap<String, JudgedAxis>,
}

/// What the memo keys a step's judgment by: the model the door asks for
/// ([`jev_gate::model_key`]) and the step's state, so a judgment one pin
/// answered is never recalled under another.
type StepKey = (u64, u64);

fn memo() -> &'static Mutex<HashMap<StepKey, Remembered>> {
    static MEMO: OnceLock<Mutex<HashMap<StepKey, Remembered>>> = OnceLock::new();
    MEMO.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The seat the host installs on the runtime: asked detached, read at the
/// next step. The answer slot is shared with the detached task that fills
/// it, so the seat itself never has to be cloned into a future.
pub struct StepSeat {
    cwd: PathBuf,
    ledger: PathBuf,
    answer: SlotHandle,
    door: JevDoor,
}

impl std::fmt::Debug for StepSeat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StepSeat").field("ledger", &self.ledger).finish_non_exhaustive()
    }
}

impl StepSeat {
    /// The seat for a project — its ledger resolved now, while the process
    /// still stands where the caller does (the judgment runs detached).
    #[must_use]
    pub fn open(cwd: &Path) -> Arc<Self> {
        Arc::new(Self {
            cwd: cwd.to_path_buf(),
            ledger: step_effort_path(cwd),
            answer: SlotHandle::default(),
            door: JevDoor::open(cwd),
        })
    }
}

impl StepEffortSeat for StepSeat {
    fn ask(&self, ask: &StepAskContext<'_>) {
        if telemetry::attest_ablated(telemetry::HarnessFeature::DecisionShadow) {
            return;
        }
        if !self.judgment_current() { return; }
        let owned = OwnedAsk {
            step: ask.step,
            why: ask.why.token().to_string(),
            state: ask.state.clone(),
            attempt: Some(ask.attempt.trim())
                .filter(|attempt| !attempt.is_empty())
                .map(str::to_string),
        };
        let door = self.door.clone();
        let ledger = self.ledger.clone();
        let slot = self.answer.clone();
        shared_agent_runtime().spawn(async move {
            let gate = jev_gate::GateClient::open().await;
            let (mut row, answer) = judge_step(&door, gate.as_option(), &owned).await;
            gate.override_refusal(&mut row.outcome);
            if let Some(answer) = answer {
                slot.leave(answer);
            }
            let _ = tokio::task::spawn_blocking(move || {
                let _ = append_shadow_row(&ledger, &row, SHADOW_LEDGER_MAX_BYTES);
                let _ = judge_ledger(&ledger, now_ms());
            })
            .await;
        });
    }

    fn take(&self) -> Option<StepJudgment> {
        let answer = self.answer.take()?;
        self.judgment_current().then_some(answer)
    }

    fn judgment_current(&self) -> bool {
        self.door.permits_application_now() && step_effort_word(&self.cwd).is_some_and(StepEffortWord::asks)
    }

    fn permits_application(&self) -> bool {
        self.door.permits_application_for(&self.cwd, &ZO_STEP_EFFORT)
    }
}

/// The answer slot a seat and its detached questions share: written by the
/// task that judged, read once by the runtime at its next step.
#[derive(Clone, Default)]
struct SlotHandle(Arc<Mutex<Option<StepJudgment>>>);

impl SlotHandle {
    fn leave(&self, judgment: StepJudgment) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some(judgment);
        }
    }

    fn take(&self) -> Option<StepJudgment> {
        self.0.lock().ok().and_then(|mut slot| slot.take())
    }
}

/// Ask the door and the wire about one step, and say what happened: the row
/// for the ledger and, when the judgment answered, the band for the runtime.
async fn judge_step(
    door: &JevDoor,
    client: Option<&api::SystemOneClient>,
    ask: &OwnedAsk,
) -> (StepJudgmentRow, Option<StepJudgment>) {
    let key: StepKey = (door.model_key(), task_fingerprint("", &ask.state.to_string()));
    let recalled = memo().lock().ok().and_then(|memo| memo.get(&key).cloned());
    if let Some(remembered) = recalled {
        telemetry::attest_fired(telemetry::HarnessFeature::DecisionShadow);
        let mut row = StepJudgmentRow::new(ask, ANSWERED_OUTCOME.to_string());
        row.cached = true;
        row.model = Some(remembered.model);
        row.jev = Some(remembered.jev);
        let answer = StepJudgment {
            complexity: remembered.complexity,
            at_step: ask.step,
        };
        return (row, Some(answer));
    }
    let request = runtime::step_request(SYSTEMONE_MODEL, &ask.state);
    let Some(body) = jev_gate::body_of(&request) else {
        let failure = SystemOneFailure::InvalidRequest;
        telemetry::attest_failed(telemetry::HarnessFeature::DecisionShadow, failure.token());
        return (StepJudgmentRow::new(ask, failure.ledger_token()), None);
    };
    let (cleared, client) = match (door.pass(&ZO_STEP_EFFORT, client.is_some(), body), client) {
        (Ok(cleared), Some(client)) => (cleared, client),
        (passed, _) => {
            let refused = passed.err().unwrap_or(Refused::NoKey);
            telemetry::attest_declined(telemetry::HarnessFeature::DecisionShadow, refused.token());
            return (StepJudgmentRow::new(ask, refused.token().to_string()), None);
        }
    };
    let withheld = u32::try_from(cleared.withheld_lines()).unwrap_or(u32::MAX);
    let call = jev_gate::send(client, cleared, STEP_JUDGMENT_DEADLINE).await;
    let judged = match &call.outcome {
        Err(failure) => Err(*failure),
        Ok(response) => runtime::validate_decision(response)
            .map(|verdict| (response, verdict))
            .map_err(|_| SystemOneFailure::Schema),
    };
    let (mut row, answer) = match judged {
        Ok((response, verdict)) => {
            telemetry::attest_fired(telemetry::HarnessFeature::DecisionShadow);
            let jev = judged_axes(&verdict);
            let complexity = verdict.complexity.choice;
            if let Ok(mut memo) = memo().lock() {
                remember_bounded(
                    &mut memo,
                    vec![(
                        key,
                        Remembered {
                            model: response.model.clone(),
                            complexity,
                            jev: jev.clone(),
                        },
                    )],
                );
            }
            let mut row = StepJudgmentRow::new(ask, ANSWERED_OUTCOME.to_string());
            row.model = Some(response.model.clone());
            row.input_tokens = Some(response.usage.input_tokens);
            row.jev = Some(jev);
            (
                row,
                Some(StepJudgment {
                    complexity,
                    at_step: ask.step,
                }),
            )
        }
        Err(failure) => {
            telemetry::attest_failed(telemetry::HarnessFeature::DecisionShadow, failure.token());
            let mut row = StepJudgmentRow::new(ask, failure.ledger_token());
            if let Ok(response) = &call.outcome {
                row.model = Some(response.model.clone());
                row.input_tokens = Some(response.usage.input_tokens);
            }
            (row, None)
        }
    };
    row.elapsed_ms = jev_gate::millis(call.elapsed);
    row.retries = call.retries;
    row.requests = call.requests;
    row.redacted_lines = withheld;
    row.server_said = jev_gate::ServerSaid::of(&call);
    (row, answer)
}

/// Judge the seat on what it has just written, and write down a rise or a
/// fall — the one judge every seat that carries its own `agreed` marks
/// takes (`shadow_ledger::judge_seat_ledger`).
#[must_use]
pub fn judge_ledger(ledger: &Path, now_ms: i64) -> Option<promote::Verdict> {
    super::shadow_ledger::judge_seat_ledger(&ZO_STEP_EFFORT, ledger, now_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use zerocode_core::jev::SMART_SETTINGS_KEY;

    #[test]
    fn the_word_is_told_apart_from_no_word_and_reads_the_tables_modes() {
        assert_eq!(step_effort_word_in(&json!({})), StepEffortWord::Absent);
        assert_eq!(
            step_effort_word_in(&zerocode_core::jev::fixtures::selected(json!({ SMART_SETTINGS_KEY: { STEP_EFFORT_SETTING: "shadow" } }))),
            StepEffortWord::Set(JevMode::Shadow)
        );
        assert_eq!(
            step_effort_word_in(&json!({ SMART_SETTINGS_KEY: { STEP_EFFORT_SETTING: "shadwo" } })),
            StepEffortWord::Set(JevMode::Off),
            "a slip is off, as every seat reads it"
        );
        // No word: the table runs and records, the seat is not asked, nothing
        // applies. A written `off` stops the table too.
        let absent = StepEffortWord::Absent;
        assert!(absent.governs() && !absent.asks() && !absent.applies_with(true));
        let off = StepEffortWord::Set(JevMode::Off);
        assert!(!off.governs() && !off.asks() && !off.applies_with(true));
        let shadow = StepEffortWord::Set(JevMode::Shadow);
        assert!(shadow.governs() && shadow.asks() && !shadow.applies_with(true));
        let on = StepEffortWord::Set(JevMode::On);
        assert!(on.governs() && on.asks() && on.applies_with(false));
        let auto = StepEffortWord::Set(JevMode::Auto);
        assert!(auto.governs() && auto.asks());
        assert!(!auto.applies_with(false) && auto.applies_with(true));
    }

    #[test]
    fn switching_on_does_not_register_step_effort() {
        use zerocode_core::jev::door::{ENABLED_SETTING, JEV_SETTINGS_KEY};
        let switched = |on: bool| json!({ SMART_SETTINGS_KEY: { JEV_SETTINGS_KEY: { ENABLED_SETTING: on } } });
        assert_eq!(step_effort_word_in(&switched(true)), StepEffortWord::Set(JevMode::Off));
        assert!(!step_effort_word_in(&switched(true)).asks());
        assert_eq!(step_effort_word_in(&switched(false)), StepEffortWord::Absent);
        let written = zerocode_core::jev::fixtures::selected(json!({ SMART_SETTINGS_KEY: {
            JEV_SETTINGS_KEY: { ENABLED_SETTING: true }, STEP_EFFORT_SETTING: "shadow" } }));
        assert_eq!(step_effort_word_in(&written), StepEffortWord::Set(JevMode::Shadow));
    }

    /// A decision row as the governor files it, for a step that ran on the
    /// chat model `model`.
    fn step_row(step: u32, model: Option<&str>) -> runtime::StepRow {
        runtime::StepRow {
            kind: runtime::STEP_ROW_KIND,
            at: u64::from(step),
            attempt: "s@1".to_string(),
            step,
            step_model: model.map(str::to_string),
            band: "medium",
            batch: "none",
            repeats: 0,
            error_streak: 0,
            check_red: false,
            routine_streak: 0,
            delta: 0,
            effort_before: "xhigh",
            effort_after: "xhigh",
            ceiling_before: None,
            ceiling_after: None,
            reason: "working",
            applied: false,
            held: None,
            ask: None,
            jev: None,
            rung_move: None,
        }
    }

    /// The mark for the judgment asked at `judged`, written one step later
    /// and naming that judgment as the writer names it (t-6877).
    fn label_row(judged: u32, agreed: bool) -> StepEvent {
        StepEvent::Label(runtime::StepLabel {
            kind: runtime::LABEL_ROW_KIND,
            at: u64::from(judged) + 2,
            label: format!("s@1:{judged}"),
            attempt: "s@1".to_string(),
            step: judged + 1,
            agreed: Some(agreed),
            not_compared: None,
            baseline_agreed: None,
        })
    }

    fn ask_at(step: u32) -> OwnedAsk {
        OwnedAsk {
            step,
            why: "cadence".to_string(),
            state: runtime::step_state("words", step, &runtime::StepSignals::default()),
            attempt: Some("s@1".to_string()),
        }
    }

    /// Written at an explicit path: `record_step_event(cwd)` resolves the
    /// project's state directory under the config home, and a test that
    /// handed it a temporary cwd would leave a row in the person's own home
    /// (one did, 2026-09-21).
    #[test]
    fn a_decision_row_is_not_a_request_and_a_judgment_row_is() {
        let dir = tempfile::tempdir().expect("tmp");
        let ledger = dir.path().join(STEP_EFFORT_FILE);
        append_shadow_row(&ledger, &StepEvent::Step(Box::new(step_row(1, None))), SHADOW_LEDGER_MAX_BYTES)
            .expect("row");
        append_shadow_row(&ledger, &label_row(1, true), SHADOW_LEDGER_MAX_BYTES).expect("label");
        let judgment = StepJudgmentRow::new(&ask_at(1), ANSWERED_OUTCOME.to_string());
        append_shadow_row(&ledger, &judgment, SHADOW_LEDGER_MAX_BYTES).expect("judgment");
        let rows = super::super::jev_summary::read_rows(&ledger);
        assert_eq!(rows.len(), 3);
        let asked: Vec<&Value> = rows
            .iter()
            .filter(|row| zerocode_core::jev::summary::asked_something(row).is_some())
            .collect();
        assert_eq!(asked.len(), 1, "only the judgment row is a request");
        assert_eq!(asked[0]["kind"], JUDGMENT_ROW_KIND);
        // The step's mark is a later observation: a proxy, withheld from the agreement (t-26584, ①).
        let agreement = zerocode_core::jev::summary::agreement_since(&rows, i64::MIN);
        assert_eq!((agreement.compared, agreement.agreed, agreement.proxied), (0, 0, 1));
        assert!(!super::super::jev_summary::raised_in(&ZO_STEP_EFFORT, &ledger));
    }

    /// The seat's summary reads its judgments and labels whole, whatever
    /// model each step between them ran on (t-6284): a step row names its
    /// chat model under a key of its own, and the rows already on disk that
    /// named it under `model` cut nothing either. Before, every step read as
    /// a change of version, and this machine's summary said the window was
    /// cut at `claude-fable-5-1` with nothing compared.
    #[test]
    fn the_seats_summary_is_not_cut_by_the_models_its_steps_ran_on() {
        const TURNS: u32 = 3;
        let dir = tempfile::tempdir().expect("tmp");
        let ledger = dir.path().join(STEP_EFFORT_FILE);
        for turn in 0..TURNS {
            let step = turn * 10;
            let mut judgment = StepJudgmentRow::new(&ask_at(step), ANSWERED_OUTCOME.to_string());
            judgment.at = u64::from(step);
            judgment.model = Some("jev-1.13.0".to_string());
            append_shadow_row(&ledger, &judgment, SHADOW_LEDGER_MAX_BYTES).expect("judgment");
            // A step as the governor filed it before: its chat model under `model`.
            let mut filed_before = serde_json::to_value(StepEvent::Step(Box::new(step_row(step + 1, None)))).expect("row");
            filed_before[zerocode_core::jev::summary::MODEL.canonical] = json!("claude-fable-5-1");
            append_shadow_row(&ledger, &filed_before, SHADOW_LEDGER_MAX_BYTES).expect("an old step");
            append_shadow_row(&ledger, &label_row(step, true), SHADOW_LEDGER_MAX_BYTES).expect("label");
            let filed_now = StepEvent::Step(Box::new(step_row(step + 2, Some("claude-opus-5"))));
            append_shadow_row(&ledger, &filed_now, SHADOW_LEDGER_MAX_BYTES).expect("a step");
        }
        let seats = super::super::jev_summary::report(&[dir.path().to_path_buf()], None, None, now_ms(), 0);
        let seat = seats.iter().find(|seat| seat.id == ZO_STEP_EFFORT.id).expect("the step seat");
        assert_eq!((seat.model.as_deref(), seat.cut.as_deref()), (Some("jev-1.13.0"), None));
        let judged = seat.judged.as_ref().expect("the step seat rises");
        let turns = usize::try_from(TURNS).expect("a few turns");
        assert_eq!(judged.window.rows, turns);
        // Every mark is a later observation, a proxy: all of them are withheld, and
        // counted as withheld whatever model the steps ran on (t-26584, ①).
        assert_eq!((judged.agreement.compared, judged.agreement.proxied), (0, turns));
        assert_eq!(judged.cut, None);
    }

    #[tokio::test]
    async fn a_keyless_question_is_refused_at_the_door_and_leaves_no_answer() {
        let home = tempfile::tempdir().expect("tmp");
        let settings = zerocode_core::jev::door::JevSettings {
            decisions: zerocode_core::jev::fixtures::asking(),
            enabled: true,
            workspaces: vec![home.path().display().to_string()],
            daily_requests: None,
            model: zerocode_core::jev::DEFAULT_MODEL.to_string(),
        };
        let door = JevDoor::at(settings, home.path(), home.path());
        let counts = runtime::StepSignals {
            batch: runtime::StepBatch::ReadOnly,
            repeats: 1,
            ..runtime::StepSignals::default()
        };
        let ask = OwnedAsk {
            step: 5,
            why: "cadence".to_string(),
            state: runtime::step_state("rename one variable", 5, &counts),
            attempt: None,
        };
        let (row, answer) = judge_step(&door, None, &ask).await;
        assert_eq!(answer, None);
        assert_eq!(row.outcome, Refused::NoKey.token());
        assert_eq!(row.kind, JUDGMENT_ROW_KIND);
        assert_eq!((row.step, row.requests, row.cached), (5, 0, false));
        assert!(row.jev.is_none());
    }

    /// A contract-shaped answer to the seat's three questions: a large,
    /// risky piece of implementation work.
    fn judged_large() -> String {
        json!({
            "model": "jev-test",
            "answers": {
                "complexity": { "type": "choice", "choice": "large", "confidence": 0.64,
                    "probabilities": { "trivial": 0.05, "small": 0.05, "medium": 0.2, "large": 0.7 } },
                "risk": { "type": "choice", "choice": "high", "confidence": 0.41,
                    "probabilities": { "low": 0.1, "medium": 0.2, "high": 0.6, "critical": 0.1 } },
                "intent": { "type": "choice", "choice": "implementation", "confidence": 0.88,
                    "probabilities": { "design": 0.05, "implementation": 0.9, "analysis": 0.03, "other": 0.02 } },
            },
            "usage": { "input_tokens": 300, "output_tokens": 0 },
        })
        .to_string()
    }

    /// A step judgment sends the step's counts as fields beside the turn's
    /// words, and its row names the version of the words it asked (t-10010).
    /// The door cuts a long turn's words by their own pointer and the counts
    /// still go; version 1 wrote them as a line after the words, which the
    /// cut of a turn past the cap took, and its rows named no version, so a
    /// row asked in other words was read as one of these.
    #[test]
    fn a_step_judgment_sends_its_counts_as_fields_and_names_its_version() {
        // A workspace consented by name at a door that reads no machine's
        // settings.
        const WORKSPACE: &str = "/work/zo";
        let mock = super::super::jev_mock::Mock::serving(200, judged_large());
        let home = tempfile::tempdir().expect("tmp");
        let settings = zerocode_core::jev::door::JevSettings {
            decisions: zerocode_core::jev::fixtures::asking(),
            enabled: true,
            workspaces: vec![WORKSPACE.to_string()],
            daily_requests: None,
            model: zerocode_core::jev::DEFAULT_MODEL.to_string(),
        };
        let door = JevDoor::at(settings, Path::new(WORKSPACE), home.path());
        let client = api::SystemOneClient::new(&mock.base_url, "test-key");
        let words = "w".repeat(zerocode_core::jev::ROUTING_TASK_CHAR_CAP + 500);
        let counts = runtime::StepSignals {
            batch: runtime::StepBatch::ReadOnly,
            repeats: 2,
            error_streak: 1,
            check_red: false,
            routine_streak: 3,
            screen_streak: 0,
            band: RouteTaskComplexity::Medium,
        };
        let ask = OwnedAsk {
            step: 5,
            why: "conflict".to_string(),
            state: runtime::step_state(&words, 5, &counts),
            attempt: Some("s@1".to_string()),
        };
        let (row, answer) = api::sync_bridge::run_blocking(judge_step(&door, Some(&client), &ask));
        assert_eq!(row.outcome, ANSWERED_OUTCOME);
        assert_eq!(answer.map(|judged| judged.complexity), Some(RouteTaskComplexity::Large));
        let written = serde_json::to_value(&row).expect("a row");
        assert_eq!(written["rubricVersion"], json!(runtime::STEP_RUBRIC_VERSION), "{written}");
        let sent = mock.requests();
        assert_eq!(sent.len(), 1);
        let body: Value = serde_json::from_str(&sent[0]).expect("a JSON body");
        assert_eq!(
            body["state"]["signals"],
            json!({ "batch": "read_only", "repeats": 2, "errors_in_a_row": 1, "check_red": false }),
            "{}",
            body["state"]
        );
        assert_eq!(body["state"]["step"], 5);
        assert_eq!(
            body["state"]["task"].as_str().map(|task| task.chars().count()),
            Some(zerocode_core::jev::ROUTING_TASK_CHAR_CAP),
            "the door cuts the turn's words by their own pointer, and nothing else"
        );
    }

    #[test]
    fn the_seat_hands_an_answer_over_once() {
        super::super::jev_mock::machine(&ZO_STEP_EFFORT, "on", "http://127.0.0.1:9", |cwd| {
            let seat = StepSeat::open(cwd);
            assert_eq!(seat.take(), None);
            seat.answer.leave(StepJudgment {
                complexity: RouteTaskComplexity::Large,
                at_step: 5,
            });
            assert_eq!(seat.take(), Some(StepJudgment { complexity: RouteTaskComplexity::Large, at_step: 5 }));
            assert_eq!(seat.take(), None, "an answer is read once");
        });
    }

    #[test]
    fn a_step_rechecks_pending_and_cached_judgments_before_the_next_request() {
        use super::super::jev_mock::{machine, Mock, SettingsChange, APPLICATION_CHANGES};
        for change in APPLICATION_CHANGES {
            let changed = SettingsChange::new(&ZO_STEP_EFFORT, change);
            let during_reply = changed.clone();
            let mock = Mock::answering(move |_| {
                during_reply.apply();
                (200, judged_large())
            });
            machine(&ZO_STEP_EFFORT, "on", &mock.base_url, |cwd| {
                changed.bind(&runtime::default_config_home());
                let seat = StepSeat::open(cwd);
                let state = runtime::step_state(&format!("step settings {change}"), 5, &runtime::StepSignals::default());
                let ask = runtime::StepAskContext { step: 5, why: runtime::StepAsk::Cadence, state: &state, attempt: "settings-step" };
                let wait_rows = |count| {
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    loop {
                        let rows = super::super::jev_summary::read_rows(&step_effort_path(cwd));
                        if rows.iter().filter(|row| row["kind"] == JUDGMENT_ROW_KIND).count() >= count { break; }
                        assert!(std::time::Instant::now() < until, "step did not settle: {change}");
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                };
                seat.ask(&ask);
                wait_rows(1);
                assert_eq!(seat.take().is_some(), matches!(change, "none" | "shadow"), "{change}");
                assert_eq!(seat.permits_application(), change == "none", "{change}");
                if change == "none" {
                    seat.ask(&ask);
                    wait_rows(2);
                    let revoke = SettingsChange::new(&ZO_STEP_EFFORT, "global_off");
                    revoke.bind(&runtime::default_config_home());
                    revoke.apply();
                    assert!(seat.take().is_none());
                    assert!(!seat.permits_application());
                    assert_eq!(mock.requests().len(), 1, "second judgment was cached");
                }
            });
        }
    }
}
