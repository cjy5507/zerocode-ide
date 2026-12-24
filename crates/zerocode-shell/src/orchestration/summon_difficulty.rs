//! One difficulty question per successful summons, riding the assign
//! moment's one request (`summon_assign`, t-15554). Recording never delays
//! the pane; an acting request's receipt is carried through reservation
//! instead.
#[cfg(test)]
use crate::agent_teams::Host;
use crate::systemone::Wire;
use serde_json::{Value, json};
use std::path::Path;
use zerocode_core::jev::door::JevSettings;
use zerocode_core::jev::{JevMode, SUMMON_DIFFICULTY};
#[cfg(test)]
use zerocode_core::orchestration::PreparedWorkerStart;
use zerocode_core::summon_difficulty::{self as difficulty, Look};

/// The seat's row before any answer: the task's attempt history, as the
/// judge reads it to count one sample per task, and the ladder it chose on.
pub(super) fn head(look: &Look) -> Value {
    json!({
        "rubricVersion": difficulty::RUBRIC_VERSION,
        "attempt": look.attempt,
        "failures": look.failures,
        "retryOf": look.retry_of,
        "options": difficulty::LADDER.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
        "applied": false,
    })
}

/// What the seat's question got back — `answers`, or the word nothing came
/// back with — written onto its `row`: the pick, and whether it runs.
pub(super) fn answered(wire: &Wire, row: &mut Value, answers: Result<&Value, &str>) {
    let read = answers
        .map_err(str::to_string)
        .and_then(|answers| difficulty::read(answers).map_err(|err| err.token().to_string()));
    match read {
        Ok(pick) => {
            row["outcome"] = json!("answered");
            row["chosen"] = json!(pick.chosen);
            row["confidence"] = json!(pick.confidence);
            row["probabilities"] = json!(pick.probabilities);
            row["applied"] = json!(
                crate::systemone::applies(wire, &SUMMON_DIFFICULTY)
                    && SUMMON_DIFFICULTY.acts_on(
                        pick.confidence,
                        crate::systemone::act_line(wire, &SUMMON_DIFFICULTY)
                    )
            );
        }
        Err(token) => row["outcome"] = json!(token),
    }
}

/// The seat asked alone — how its own tests read one row.
#[cfg(test)]
fn ask(wire: &Wire, look: &Look, checkout: Option<&Path>) -> Value {
    super::summon_assign::ask(
        wire,
        &zerocode_core::summon_assign::AssignAsk {
            difficulty: Some(look.clone()),
            ..Default::default()
        },
        checkout,
    )
    .difficulty
    .unwrap_or_default()
}

type OriginKey = [String; 3];
#[derive(Clone)]
struct HostOrigin {
    checkout: Option<std::path::PathBuf>,
    settings: Value,
    fresh: bool,
    /// Today's lineups as the window held them when the summons began —
    /// peeked outside the actor, like the settings (t-14437).
    lineup: crate::summon_lineup::Snapshot,
    /// Whether the checkout's justfile writes the recipe a worker runs before it hands in:
    /// read with the rest, since the actor is holding the ledger when a summons asks.
    pre_handin_recipe: bool,
}
fn origins() -> &'static std::sync::Mutex<std::collections::HashMap<OriginKey, HostOrigin>> {
    static ORIGINS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<OriginKey, HostOrigin>>,
    > = std::sync::OnceLock::new();
    ORIGINS.get_or_init(Default::default)
}
/// Ephemeral host observation for one actor call, never a caller-supplied path.
pub(super) struct Origin(OriginKey);
impl Origin {
    pub(super) fn id(&self) -> &str {
        &self.0[2]
    }
}
impl Drop for Origin {
    fn drop(&mut self) {
        origins()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.0);
    }
}
pub(super) fn origin(
    team: &str,
    pane: &str,
    checkout: Option<std::path::PathBuf>,
    fresh: bool,
) -> Origin {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed).to_string();
    // Read the table outside the ledger actor. A handover has already sealed
    // its launch settings, including an explicitly inherited CLI default.
    origin_held(
        [team, pane, &id],
        checkout,
        fresh,
        Wire::of_this_machine().settings_root(),
        crate::summon_lineup::snapshot(),
    )
}
#[cfg(test)]
fn origin_with(
    key: [&str; 3],
    checkout: Option<std::path::PathBuf>,
    fresh: bool,
    settings: Value,
) -> Origin {
    origin_held(
        key,
        checkout,
        fresh,
        settings,
        crate::summon_lineup::Snapshot::default(),
    )
}
fn origin_held(
    key: [&str; 3],
    checkout: Option<std::path::PathBuf>,
    fresh: bool,
    settings: Value,
    lineup: crate::summon_lineup::Snapshot,
) -> Origin {
    let key = key.map(str::to_string);
    // A handover's launch was sealed: it asks nothing on the beat.
    let pre_handin_recipe = fresh
        && checkout
            .as_deref()
            .is_some_and(super::checkout_has_pre_handin_recipe);
    origins()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(
            key.clone(),
            HostOrigin {
                pre_handin_recipe,
                checkout,
                settings,
                fresh,
                lineup,
            },
        );
    Origin(key)
}

/// [`origin`] with the observation handed in — how a test of another seat
/// that reads the same origin registers one.
#[cfg(test)]
pub(super) fn origin_with_for_tests(
    key: [&str; 3],
    checkout: Option<std::path::PathBuf>,
    fresh: bool,
    settings: Value,
) -> Origin {
    origin_with(key, checkout, fresh, settings)
}

/// [`origin`] with the lineup handed in — how a test gives a summons a
/// synthetic lineup.
#[cfg(test)]
pub(super) fn origin_with_lineup_for_tests(
    key: [&str; 3],
    settings: Value,
    lineup: crate::summon_lineup::Snapshot,
) -> Origin {
    origin_held(key, None, true, settings, lineup)
}

/// The launch row a fresh summons under `origin` takes at `level`: the
/// person's, else the lineup's, else the shipped table's (t-14437).
pub(super) fn profile(
    agent: &str,
    level: &str,
    origin: [&str; 3],
) -> Result<Option<difficulty::lineup::Row>, String> {
    let held = origins()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(origin) = held
        .get(&origin.map(str::to_string))
        .filter(|origin| origin.fresh)
    else {
        return Ok(None);
    };
    difficulty::lineup::row_at(
        &origin.settings,
        agent,
        level,
        origin.lineup.lineups.get(agent),
        Some(&origin.lineup.seen),
        crate::usage_runtime::epoch_ms_now(),
    )
}

/// What the model seat reads for `agent` under a fresh summons's origin —
/// its lineup and book as the origin held them, and this ledger's record of
/// each model folded from both summons seats' outcome rows (t-14437).
pub(super) fn model_facts(
    agent: &str,
    origin: [&str; 3],
) -> Option<zerocode_core::summon_model::Facts> {
    let (lineup, seen) = {
        let held = origins()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let origin = held
            .get(&origin.map(str::to_string))
            .filter(|origin| origin.fresh)?;
        (
            origin.lineup.lineups.get(agent)?.clone(),
            origin.lineup.seen.clone(),
        )
    };
    let wire = Wire::of_this_machine();
    let rows: Vec<Value> = [&SUMMON_DIFFICULTY, &zerocode_core::jev::SUMMON_MODEL]
        .into_iter()
        .filter_map(|seat| crate::systemone::ledger_of(&wire, seat))
        .flat_map(|path| crate::systemone::read_rows(&path))
        .collect();
    let records = zerocode_core::summon_model::records(rows.iter(), agent, |model| {
        lineup.canonical(model).to_string()
    });
    Some(zerocode_core::summon_model::Facts {
        lineup,
        seen,
        records,
    })
}

/// The difficulty seat as `agent-list` shows it (t-45961): its mode on this
/// machine, whether its answers run, and how its last recorded question ended
/// — the outcome word only (an HTTP status, a refusal, a wall), never a key.
pub(super) fn judgment() -> zerocode_core::orchestration::SummonJudgment {
    judgment_on(&Wire::of_this_machine())
}

/// [`judgment`] on `wire`. The seat's ledger holds what became of the work
/// beside the questions, and such a row, mostly its last, has no outcome word.
fn judgment_on(wire: &Wire) -> zerocode_core::orchestration::SummonJudgment {
    let last = crate::systemone::ledger_of(wire, &SUMMON_DIFFICULTY)
        .map(|path| crate::systemone::read_rows(&path))
        .and_then(|rows| {
            rows.into_iter()
                .rev()
                .find(|row| row["outcome"].is_string())
        });
    // With all of Jev switched off the seat is off, whatever its own word.
    let root = wire.settings_root();
    let mode = if JevSettings::from_root(&root).enabled {
        SUMMON_DIFFICULTY.mode_in(&root)
    } else {
        JevMode::Off
    };
    zerocode_core::orchestration::SummonJudgment {
        mode: mode.key().to_string(),
        applies: crate::systemone::applies(wire, &SUMMON_DIFFICULTY),
        last_outcome: last
            .as_ref()
            .and_then(|row| row["outcome"].as_str().map(str::to_string)),
        last_at_ms: last.as_ref().and_then(|row| row["at"].as_i64()),
    }
}

/// Every difficulty's launch row for `agent` as the window reads today —
/// `agent-list`'s peek (t-14437). `None` while no lineup has been read at
/// all, which is "nobody looked" and not "no choices".
pub(super) fn rows(agent: &str) -> Option<Vec<difficulty::lineup::Row>> {
    // `agent-list` asks once per catalog agent; one that cannot launch a
    // difficulty at all has no rows, and costs no settings read.
    zerocode_core::orchestration::takes_effort(agent).then_some(())?;
    rows_in(
        &Wire::of_this_machine().settings_root(),
        agent,
        &crate::summon_lineup::snapshot(),
    )
}

fn rows_in(
    settings: &Value,
    agent: &str,
    lineup: &crate::summon_lineup::Snapshot,
) -> Option<Vec<difficulty::lineup::Row>> {
    if lineup.lineups.is_empty() {
        return None;
    }
    difficulty::lineup::rows(
        settings,
        agent,
        lineup.lineups.get(agent),
        Some(&lineup.seen),
        crate::usage_runtime::epoch_ms_now(),
    )
    .ok()
}

/// The workspace a question asked on a summons's own path under `origin`
/// asks consent for — `None` when the window observed a handover whose
/// launch was sealed, which asks nothing on the beat; an origin nobody
/// observed asks with no workspace, which the door consents to nothing for.
pub(super) fn beat_checkout(origin: [&str; 3]) -> Option<Option<std::path::PathBuf>> {
    let context = origins()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&origin.map(str::to_string))
        .cloned();
    if context.as_ref().is_some_and(|origin| !origin.fresh) {
        return None;
    }
    Some(context.and_then(|origin| origin.checkout))
}

/// Whether the checkout observed for `origin` writes the pre-hand-in recipe, as read when the
/// origin was written. No origin observed, no recipe.
pub(super) fn origin_has_pre_handin_recipe(origin: [&str; 3]) -> bool {
    origins()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&origin.map(str::to_string))
        .is_some_and(|origin| origin.pre_handin_recipe)
}

/// The seat's receipt on a summons's own path, asked alone — how its own
/// tests ask it.
#[cfg(test)]
fn choose_with(wire: &Wire, look: &Look, origin: [&str; 3]) -> Option<Value> {
    super::summon_assign::choose_with(
        wire,
        &zerocode_core::summon_assign::AssignAsk {
            difficulty: Some(look.clone()),
            ..Default::default()
        },
        origin,
    )
    .difficulty
}

/// The row the window writes for a summons: `row` — the path's receipt, or
/// the answer asked after the pane opened — beside what was launched.
pub(super) fn write(
    mut row: Value,
    shadow: &difficulty::Shadow,
    launched: &super::summon_assign::Launched,
    mode: zerocode_core::jev::JevMode,
    ledger: &Path,
    now_ms: i64,
) {
    launched.stamp(&mut row, mode, now_ms);
    row["pinnedEffort"] = json!(shadow.teacher_effort);
    row["baselineHigh"] = json!(shadow.baseline_high);
    if row["outcome"] == "answered" {
        difficulty::compare(&mut row, shadow.teacher_effort.as_deref());
    }
    crate::systemone::record_rows(&SUMMON_DIFFICULTY, ledger, &[row], now_ms);
}

/// The seats' rows beside what the summons launched, off the beat — how
/// this seat's own tests record one.
#[cfg(test)]
fn record(host: &dyn Host, prepared: &PreparedWorkerStart, checkout: Option<&str>, now_ms: i64) {
    super::summon_assign::record(host, prepared, checkout, now_ms);
}

/// Current observations, including revisions after a retry or late usage scan.
/// Request identity and the launch fields are carried, never reconstructed
/// from mutable worker tuning. No transcript or human ledger is written.
pub(super) fn observations(
    ledger: &zerocode_core::orchestration::Ledger,
    costs: &mut super::cost_book::CostBook,
) -> Option<(std::path::PathBuf, Vec<Value>)> {
    observations_of(&SUMMON_DIFFICULTY, ledger, costs)
}

/// [`observations`] of either summons seat that is graded by the work its
/// answers launched — difficulty, or the model (t-14437).
pub(super) fn observations_of(
    seat: &zerocode_core::jev::JevUse,
    ledger: &zerocode_core::orchestration::Ledger,
    costs: &mut super::cost_book::CostBook,
) -> Option<(std::path::PathBuf, Vec<Value>)> {
    let wire = Wire::of_this_machine();
    let path = crate::systemone::ledger_of(&wire, seat)?;
    // A seat graded by comparison already marks its rows when it asks; only
    // the answers that RAN carry the outcome of what they launched
    // (t-16578), and none of them is marked by it — the rest keep the marks
    // they have.
    let applied_only = seat.agreement_kind == zerocode_core::jev::AgreementKind::Comparison;
    observations_in(path, seat.rubric_version, applied_only, ledger, costs)
}

/// [`observations`] of the seat's ledger at `path`.
#[cfg(test)]
fn observations_at(
    path: std::path::PathBuf,
    ledger: &zerocode_core::orchestration::Ledger,
    costs: &mut super::cost_book::CostBook,
) -> Option<(std::path::PathBuf, Vec<Value>)> {
    observations_in(path, difficulty::RUBRIC_VERSION, false, ledger, costs)
}

fn observations_in(
    path: std::path::PathBuf,
    rubric: u32,
    applied_only: bool,
    ledger: &zerocode_core::orchestration::Ledger,
    costs: &mut super::cost_book::CostBook,
) -> Option<(std::path::PathBuf, Vec<Value>)> {
    let rows = crate::systemone::read_rows(&path);
    let latest = difficulty::outcomes::latest(rows.iter());
    let mut changed = Vec::new();
    for request in rows
        .iter()
        .filter(|row| row["outcome"] == "answered" && row["rubricVersion"] == rubric)
        .filter(|row| !applied_only || row["applied"] == true)
    {
        let Some(run) = request["run"].as_str().and_then(|id| ledger.run(id)) else {
            continue;
        };
        let Some(dispatch) = request["dispatch"].as_str().and_then(|id| run.dispatch(id)) else {
            continue;
        };
        let generation = costs.attempt_generation(run, dispatch);
        let total = costs.cost(run, run.task(&dispatch.task)?);
        let Some(outcome) = difficulty::outcomes::observe(run, dispatch, &generation, &total)
        else {
            continue;
        };
        let outcome = serde_json::to_value(outcome).ok()?;
        if latest.iter().any(|row| {
            row["run"] == request["run"]
                && row["dispatch"] == request["dispatch"]
                && row["requestAt"] == request["requestAt"]
                && row[difficulty::outcomes::KEY] == outcome
        }) {
            continue;
        }
        let mut row = json!({"label": request["dispatch"], difficulty::outcomes::KEY: outcome});
        for key in [
            "run",
            "worker",
            "task",
            "dispatch",
            "requestAt",
            "rubricVersion",
            "chosen",
            "agent",
            "executionModel",
            "effort",
            "pinnedEffort",
            "baselineHigh",
            "applied",
            "attempt",
            "retryOf",
            zerocode_core::summon_model::CHALLENGE_KEY,
        ] {
            row[key] = request[key].clone();
        }
        // A seat graded by comparison keeps its own marks: the outcome rides
        // its row for the reader that grades by hindsight, and says nothing
        // about agreement (t-16578).
        if !applied_only {
            mark(request, &mut row);
        }
        changed.push(row);
    }
    Some((path, changed))
}

/// The mark a hindsight seat's outcome `row` takes for the `request` it
/// grades: a challenger's turn grades no answer, an answer that ran is
/// agreed with when the work passed first time, and one that did not run is
/// the baseline's.
fn mark(request: &Value, row: &mut Value) {
    if request[zerocode_core::summon_model::CHALLENGE_KEY] == true {
        // A challenger's turn ran another model than any answer named:
        // its outcome is the model's record, and grades no answer.
        row[zerocode_core::jev::summary::NOT_COMPARED.canonical] =
            json!(zerocode_core::summon_model::CHALLENGE_KEY);
    } else if request["applied"] == true {
        if let Some(success) = row[difficulty::outcomes::KEY]["firstAttemptSuccess"].as_bool() {
            row[zerocode_core::jev::summary::AGREED.canonical] = json!(success);
        }
    } else if let Some(success) = row[difficulty::outcomes::KEY]["firstAttemptSuccess"].as_bool() {
        row[zerocode_core::jev::summary::BASELINE_AGREED.canonical] = json!(success);
    }
}

pub(super) fn record_observations(
    observations: Option<(std::path::PathBuf, Vec<Value>)>,
    now_ms: i64,
) {
    record_observations_of(&SUMMON_DIFFICULTY, observations, now_ms);
}

/// [`record_observations`] into `seat`'s own ledger.
pub(super) fn record_observations_of(
    seat: &'static zerocode_core::jev::JevUse,
    observations: Option<(std::path::PathBuf, Vec<Value>)>,
    now_ms: i64,
) {
    static WRITER: std::sync::Mutex<()> = std::sync::Mutex::new(());
    if let Some((path, mut rows)) = observations.filter(|(_, rows)| !rows.is_empty()) {
        let _writer = WRITER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let held = crate::systemone::read_rows(&path);
        let latest = difficulty::outcomes::latest(&held);
        rows.retain(|row| {
            !latest.iter().any(|old| {
                old["run"] == row["run"]
                    && old["dispatch"] == row["dispatch"]
                    && old["requestAt"] == row["requestAt"]
                    && old[difficulty::outcomes::KEY] == row[difficulty::outcomes::KEY]
            })
        });
        if rows.is_empty() {
            return;
        }
        for row in &mut rows {
            row["at"] = json!(now_ms);
        }
        crate::systemone::record_rows(seat, &path, &rows, now_ms);
    }
}

#[cfg(test)]
pub(super) mod tests;
