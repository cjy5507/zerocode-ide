//! Which model a summons runs on, when nobody named one (t-14437).
//!
//! The person's words (2026-09-29): the model and effort a worker runs on
//! are Jev's to judge, for THIS work, among whatever the agent's CLI takes
//! today — a model released this morning included. So a summons that leaves
//! `--model` open asks one closed choice: every model the agent's lineup
//! holds today ([`crate::summon_difficulty::lineup`], folded ones out), each
//! with what its provider's classifier makes of it, the effort it would run
//! at, whether it is new, how much of its quota is spent, and what this
//! ledger saw it do — plus `abstain`, which leaves the ladder's default.
//!
//! What it picks is a pair, a model and the effort it runs at, each option
//! one of the efforts that model says it accepts (the person, 2026-09-29: a
//! model a tier down at its top effort can beat a tier up at a low one, so
//! the two are judged together). Code filters the answer, never the judge: a
//! pair outside the offered set is refused by the reader, and an agent that
//! cannot run a model never had it offered. A model holds a majority of the
//! answer over all its efforts, or the ladder's default runs.
//!
//! A model this ledger has no record of cannot be chosen on evidence, so a
//! share of easy and ordinary summonses tries one first ([`challenger`]); the
//! work it carries is the record the next question reads.
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::jev::{Cap, choice};
use crate::summon_difficulty::lineup::{self, Candidate, Lineup, Seen};
use crate::summon_difficulty::{Look, SPEC_CHAR_CAP, TITLE_CHAR_CAP};

/// The one question's name.
pub const QUESTION: &str = "summon_model";
/// The option that leaves the ladder's default in place.
pub const ABSTAIN: &str = "abstain";
/// The version of the words below; bump it when any of them changes.
pub const RUBRIC_VERSION: u32 = 4;
/// The fewest models that make a choice: one model beside `abstain` is a
/// yes-or-no about a default, not a pick.
pub const FEWEST_MODELS: usize = 2;
/// What joins a model and an effort into one option's word.
pub const PAIR_SEP: &str = "|";
/// The row key a receipt names the chosen effort under.
pub const EFFORT_KEY: &str = "chosenEffort";
/// The row key that marks a summons a challenger's turn launched.
pub const CHALLENGE_KEY: &str = "challenge";

const INSTRUCTIONS: &str = "A worker is about to be summoned to carry out the work in `title` and `spec` (the first 400 characters). Choose the model it runs on and the effort it runs at: each option names one model and one effort that model accepts, as `model|effort`. `models` holds every model this agent's command line accepts today, each under its `id`: where its provider's own classifier ranks it (`band`, by strength: `top`, `second`, `rest`; `rungs`, the implementation work it serves by strength and price; both null when unranked), the `efforts` it accepts from lowest to highest, whether it arrived recently (`new`), how much of its provider's quota is spent (`quotaSpentPercent` of its `quotaWindow`, both null when unread), and this ledger's record of the summonses it carried here: how many (`summoned`), how many have `ended`, how many of those passed on the first attempt (`passedFirstTry`), and the median rework rounds, tokens and minutes of the ended ones (`medianReworkRounds`, `medianTokens`, `medianMinutes`). `byEffort` holds those same measurements separately for each effort that actually ran; null means that pair has no measured history. The model-wide record is only a prior for a pair with little evidence, not a measurement of every effort. A record built on a handful of summonses is weak evidence, and a model with none has not been shown either way. `attempt` counts earlier summonses of this task, `failures` its consecutive failures, and `retryOf` says whether this summons replaces an ended attempt. Choose the least costly pair that will carry this work well on the first attempt. Choose `abstain` when nothing here tells the models apart for this work.";
const OPTION_MEANS: &str =
    "The worker runs on {model} at {effort} effort; the model's facts are its entry in `models`.";
const ABSTAIN_MEANS: &str = "Nothing here tells the models apart for this work; the ladder's model for its difficulty runs at the effort already set for it, else at its command line's default.";
const STATE_KEYS: [&str; 6] = ["title", "spec", "attempt", "failures", "retryOf", "models"];
const MODEL_KEYS: [&str; 14] = [
    "id",
    "band",
    "rungs",
    "efforts",
    "new",
    "quotaSpentPercent",
    "quotaWindow",
    "summoned",
    "ended",
    "passedFirstTry",
    "medianReworkRounds",
    "medianTokens",
    "medianMinutes",
    "byEffort",
];

/// What this ledger saw one model do: every summons that ran on it and the
/// outcome of those whose work ended — read off the outcome rows the
/// summons seats already keep, never kept a second time.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRecord {
    #[serde(flatten)]
    pub overall: ModelPerformance,
    #[serde(default)]
    pub by_effort: BTreeMap<String, ModelPerformance>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPerformance {
    pub summoned: usize,
    pub ended: usize,
    pub passed_first_try: usize,
    pub median_rework_rounds: Option<u64>,
    pub median_tokens: Option<u64>,
    pub median_minutes: Option<u64>,
}

/// `agent`'s records by model, folded from outcome rows (`executionModel`
/// beside [`crate::summon_difficulty::outcomes::KEY`]); `canonical` names the
/// model a launched word meant, so an alias and its release are one record.
/// A summons two seats both labeled counts once.
#[must_use]
pub fn records<'a>(
    rows: impl IntoIterator<Item = &'a Value>,
    agent: &str,
    canonical: impl Fn(&str) -> String,
) -> BTreeMap<String, ModelRecord> {
    use crate::summon_difficulty::outcomes::KEY;
    // One outcome per summons: the newest row either seat wrote for it.
    let mut by_summons: BTreeMap<(&str, &str), &Value> = BTreeMap::new();
    for row in rows {
        if row["agent"].as_str() != Some(agent) || row.get(KEY).is_none() {
            continue;
        }
        // Every attempt of a work tried twice says that its first one failed,
        // so a later one is no mark of the model that took the work up.
        if row["attempt"].as_u64().is_some_and(|before| before > 0) || row["retryOf"] == true {
            continue;
        }
        let (Some(run), Some(dispatch)) = (row["run"].as_str(), row["dispatch"].as_str()) else {
            continue;
        };
        let newest = by_summons.entry((run, dispatch)).or_insert(row);
        if row["at"].as_i64().unwrap_or(0) >= newest["at"].as_i64().unwrap_or(0) {
            *newest = row;
        }
    }
    let mut models: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    for row in by_summons.into_values() {
        let Some(model) = row["executionModel"].as_str().map(&canonical) else {
            continue;
        };
        models.entry(model).or_default().push(row);
    }
    models
        .into_iter()
        .map(|(model, rows)| {
            let mut efforts: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
            for row in &rows {
                if let Some(effort) = row["effort"]
                    .as_str()
                    .filter(|effort| !effort.trim().is_empty())
                {
                    efforts.entry(effort).or_default().push(row);
                }
            }
            let record = ModelRecord {
                overall: performance_of(&rows),
                by_effort: efforts
                    .into_iter()
                    .map(|(effort, rows)| (effort.to_string(), performance_of(&rows)))
                    .collect(),
            };
            (model, record)
        })
        .collect()
}

fn performance_of(rows: &[&Value]) -> ModelPerformance {
    let mut record = ModelPerformance::default();
    let mut samples: [Vec<u64>; 3] = Default::default();
    for row in rows {
        let outcome = &row[crate::summon_difficulty::outcomes::KEY];
        record.summoned += 1;
        let Some(first) = outcome["firstAttemptSuccess"].as_bool() else {
            continue;
        };
        record.ended += 1;
        record.passed_first_try += usize::from(first);
        for (at, sample) in [
            outcome["reworkRounds"].as_u64(),
            outcome["tokens"].as_u64(),
            outcome["wallMs"].as_u64().map(|wall| wall / MS_A_MINUTE),
        ]
        .into_iter()
        .enumerate()
        {
            samples[at].extend(sample);
        }
    }
    let [rework, tokens, minutes] = samples.map(|mut samples| {
        samples.sort_unstable();
        crate::jev::summary::percentile(&samples, 0.50)
    });
    record.median_rework_rounds = rework;
    record.median_tokens = tokens;
    record.median_minutes = minutes;
    record
}

/// Milliseconds in the minute a record's wall time is said in.
const MS_A_MINUTE: u64 = 60_000;

/// One model offered, with every fact its entry carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOption {
    pub id: String,
    pub band: Option<lineup::Band>,
    pub rungs: BTreeSet<lineup::Rung>,
    /// The efforts it accepts, lowest first — one option each.
    pub efforts: Vec<String>,
    pub fresh: bool,
    pub quota_spent_percent: Option<u8>,
    pub quota_window: Option<&'static str>,
    pub record: ModelRecord,
}

/// Every live model of `lineup` with the efforts it accepts — each of
/// `ladder`'s for a model that names none; `quota` reads a model's gauge the
/// way the quota gate does. A model of the person's own connections is left
/// out: no rank, price or effort is known of it to choose it by.
#[must_use]
pub fn options(
    agent: &str,
    lineup: &Lineup,
    seen: Option<&Seen>,
    records: &BTreeMap<String, ModelRecord>,
    ladder: &[&str],
    quota: impl Fn(&str) -> Option<(u8, &'static str)>,
    now_ms: i64,
) -> Vec<ModelOption> {
    lineup
        .models
        .iter()
        .filter(|model| !model.folded() && !model.connection)
        .map(|model| {
            let (spent, window) = quota(&model.id).unzip();
            ModelOption {
                id: model.id.clone(),
                band: model.band,
                rungs: model.rungs.clone(),
                efforts: model
                    .efforts
                    .clone()
                    .filter(|efforts| !efforts.is_empty())
                    .unwrap_or_else(|| ladder.iter().map(|effort| (*effort).to_string()).collect()),
                fresh: seen.is_some_and(|seen| seen.fresh(agent, &model.id, now_ms)),
                quota_spent_percent: spent,
                quota_window: window,
                record: records.get(&model.id).cloned().unwrap_or_default(),
            }
        })
        .collect()
}

/// Offer each of `options` at the one effort `effort_on` says binds its
/// model, for a summons whose effort the seat may not move — the request's,
/// or the person's (t-74181): the pair question becomes a model question,
/// so the answer that runs is the answer given and is graded as such.
pub fn bind_effort(options: &mut [ModelOption], effort_on: impl Fn(&str) -> String) {
    for option in options {
        option.efforts = vec![effort_on(&option.id)];
    }
}

/// What the window holds for one agent's model question — today's lineup,
/// the book of models seen, and this ledger's records — peeked, never
/// fetched.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    pub lineup: Lineup,
    pub seen: Seen,
    pub records: BTreeMap<String, ModelRecord>,
}

/// The model question's ledger half, recorded after the summons opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shadow {
    /// The question, for a seat that only records to ask off the beat.
    pub ask: ModelAsk,
    /// An acting request's receipt; its presence prevents a second request.
    pub receipt: Option<Value>,
    /// A challenger's turn launched the summons: the answer is recorded, not
    /// carried out, and its outcome grades no answer.
    pub challenge: bool,
}

/// One question and the models its answer is judged against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelAsk {
    pub state: Value,
    pub questions: Value,
    offered: Vec<(String, String)>,
    /// The question's own name: [`QUESTION`], or [`QUESTION`] scoped to one
    /// agent ([`ask_for`]).
    question: String,
    /// The agent this question was scoped to, when the agent was still open
    /// as it was asked.
    scope: Option<String>,
}

/// A validated answer: the model that holds a majority of it and the effort
/// it runs at, or `None` where no model does.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelPick {
    pub chosen: Option<(String, String)>,
    pub probabilities: BTreeMap<String, f64>,
    pub confidence: f64,
}

/// The question for `look` over `options`; `None` under [`FEWEST_MODELS`].
#[must_use]
pub fn ask(look: &Look, options: &[ModelOption]) -> Option<ModelAsk> {
    ask_in(None, look, options)
}

/// The question for `look` over `options` as `agent`'s — asked while the
/// agent is still open (t-16578), beside the agent question and one such
/// question for each agent its answer may choose. Each is named and keyed
/// for its agent ([`scoped_question`], [`scoped_models_key`]) so several ride
/// one request without sharing a name or a `models` list; its words are
/// the seat's own instructions word for word with that key spelled where they say
/// `models`, which is why the version stands.
#[must_use]
pub fn ask_for(agent: &str, look: &Look, options: &[ModelOption]) -> Option<ModelAsk> {
    ask_in(Some(agent), look, options)
}

/// The name of `agent`'s own pair question: [`QUESTION`] and the agent's id
/// with every character a name may not carry made `_`.
#[must_use]
pub fn scoped_question(agent: &str) -> String {
    format!("{QUESTION}_{}", word_of(agent))
}

/// The state key `agent`'s own pair question reads its models under.
#[must_use]
pub fn scoped_models_key(agent: &str) -> String {
    format!("{MODELS_KEY}_{}", word_of(agent))
}

/// The key every pair question reads today's models under.
const MODELS_KEY: &str = STATE_KEYS[5];

fn word_of(agent: &str) -> String {
    agent
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn ask_in(scope: Option<&str>, look: &Look, options: &[ModelOption]) -> Option<ModelAsk> {
    if options.len() < FEWEST_MODELS {
        return None;
    }
    let question = scope.map_or_else(|| QUESTION.to_string(), scoped_question);
    let models_key = scope.map_or_else(|| MODELS_KEY.to_string(), scoped_models_key);
    let mut criteria = Map::new();
    let mut models = Vec::new();
    let mut offered = Vec::new();
    for option in options {
        for effort in &option.efforts {
            criteria.insert(
                option_word(&option.id, effort),
                Value::from(
                    OPTION_MEANS
                        .replace("{model}", &option.id)
                        .replace("{effort}", effort),
                ),
            );
            offered.push((option.id.clone(), effort.clone()));
        }
        let record = &option.record.overall;
        models.push(Value::Object(Map::from_iter(
            MODEL_KEYS.map(String::from).into_iter().zip([
                Value::from(option.id.as_str()),
                serde_json::to_value(option.band).unwrap_or_default(),
                if option.band.is_some() {
                    serde_json::to_value(&option.rungs).unwrap_or_default()
                } else {
                    Value::Null
                },
                Value::from(option.efforts.clone()),
                Value::from(option.fresh),
                Value::from(option.quota_window.and(option.quota_spent_percent)),
                Value::from(option.quota_spent_percent.and(option.quota_window)),
                Value::from(record.summoned),
                Value::from(record.ended),
                Value::from(record.passed_first_try),
                Value::from(record.median_rework_rounds),
                Value::from(record.median_tokens),
                Value::from(record.median_minutes),
                Value::Object(
                    option
                        .efforts
                        .iter()
                        .map(|effort| {
                            (
                                effort.clone(),
                                serde_json::to_value(option.record.by_effort.get(effort))
                                    .unwrap_or_default(),
                            )
                        })
                        .collect(),
                ),
            ]),
        )));
    }
    criteria.insert(ABSTAIN.to_string(), Value::from(ABSTAIN_MEANS));
    let mut keys = STATE_KEYS.map(String::from);
    keys[5] = models_key.clone();
    let state = Value::Object(Map::from_iter(keys.into_iter().zip([
        Value::from(crate::jev::brief_shape(&look.title, Cap::Chars(TITLE_CHAR_CAP)).0),
        Value::from(crate::jev::brief_shape(&look.spec, Cap::Chars(SPEC_CHAR_CAP)).0),
        Value::from(look.attempt),
        Value::from(look.failures),
        Value::from(look.retry_of),
        Value::Array(models),
    ])));
    let instructions = INSTRUCTIONS.replace(&format!("`{MODELS_KEY}`"), &format!("`{models_key}`"));
    Some(ModelAsk {
        state,
        questions: choice::asked(&question, &instructions, criteria),
        offered,
        question,
        scope: scope.map(str::to_string),
    })
}

impl ModelAsk {
    /// What `answers` says, read against the models offered and `abstain`.
    /// A model stands in the question once for every effort it takes, which
    /// splits its share of the answer: the model is read by the sum of its
    /// shares, the effort by the largest of them.
    ///
    /// # Errors
    /// The first rule the answer broke.
    pub fn read(&self, answers: &Value) -> Result<ModelPick, choice::ChoiceRefusal> {
        let words: BTreeSet<String> = self
            .offered
            .iter()
            .map(|(model, effort)| option_word(model, effort))
            .chain([ABSTAIN.to_string()])
            .collect();
        let read = choice::read(answers, &self.question, &words)?;
        let share =
            |(model, effort): &(String, String)| read.probabilities[&option_word(model, effort)];
        let has_majority = |model: &str| {
            let of_model = self.offered.iter().filter(|(offered, _)| offered == model);
            of_model.map(share).sum::<f64>() > 0.5
        };
        Ok(ModelPick {
            // The efforts lie lowest first, and `max_by` keeps the last of
            // equals: read backwards, an even split runs the lower one.
            chosen: self
                .offered
                .iter()
                .rev()
                .filter(|(model, _)| has_majority(model))
                .max_by(|a, b| share(a).total_cmp(&share(b)))
                .cloned(),
            probabilities: read.probabilities,
            confidence: read.confidence,
        })
    }

    /// The agent this question was scoped to, when it was.
    #[must_use]
    pub fn scope(&self) -> Option<&str> {
        self.scope.as_deref()
    }

    /// The models this question offered, each at its effort.
    #[must_use]
    pub fn offered(&self) -> &[(String, String)] {
        &self.offered
    }
}

/// One option's word: the model and the effort it runs at.
#[must_use]
pub fn option_word(model: &str, effort: &str) -> String {
    format!("{model}{PAIR_SEP}{effort}")
}

/// The words that define the question, for the version's fingerprint.
#[must_use]
pub fn rubric_words() -> String {
    [
        INSTRUCTIONS,
        OPTION_MEANS,
        ABSTAIN_MEANS,
        &STATE_KEYS.join(","),
        &MODEL_KEYS.join(","),
    ]
    .join("\n")
}

/// The model a summons at `row`'s difficulty tries instead of its default
/// when it is a challenger's turn — the `summonses`-th of this agent's here,
/// one in [`lineup::CHALLENGE_ONE_IN`] — among the row's candidates with
/// fewer than [`lineup::CHALLENGE_MIN_SAMPLES`] ended summonses, the least
/// tried first. Only [`lineup::CHALLENGED`] difficulties take a turn.
#[must_use]
pub fn challenger<'a>(
    row: &'a lineup::Row,
    records: &BTreeMap<String, ModelRecord>,
    summonses: usize,
) -> Option<&'a Candidate> {
    if !summonses.is_multiple_of(lineup::CHALLENGE_ONE_IN)
        || !lineup::CHALLENGED.contains(&row.difficulty)
    {
        return None;
    }
    let ended = |model: &str| records.get(model).map_or(0, |record| record.overall.ended);
    row.candidates
        .iter()
        .filter(|candidate| ended(&candidate.model) < lineup::CHALLENGE_MIN_SAMPLES)
        .min_by_key(|candidate| ended(&candidate.model))
}

/// Structured editor fields, using the same words and answer keys as requests.
#[must_use]
pub fn question_definitions() -> Vec<crate::jev::builtin::QuestionDefinition> {
    use crate::jev::builtin::QuestionDefinition as D;
    vec![
        D::choice(
            &format!("{QUESTION}*"),
            INSTRUCTIONS,
            &[(ABSTAIN, ABSTAIN_MEANS)],
        )
        .contextual()
        .dynamic_options(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::summon_difficulty::LADDER;
    use crate::summon_difficulty::lineup::{Row, Source};
    use serde_json::json;

    const NOW: i64 = 1_790_000_000_000;

    fn look() -> Look {
        Look {
            title: "task".into(),
            spec: "가".repeat(SPEC_CHAR_CAP + 1),
            attempt: 0,
            failures: 0,
            retry_of: false,
        }
    }

    fn lineup() -> Lineup {
        Lineup::from_catalog(
            &json!({"models": [
                {"provider": "claude", "id": "model-a", "builtin": true,
                 "band": "second", "rungs": ["hard"], "efforts": ["low", "medium", "high", "max"]},
                {"provider": "claude", "id": "model-b", "builtin": false,
                 "band": "rest", "rungs": ["easy", "medium"], "efforts": ["low", "medium", "high"]},
                {"provider": "claude", "id": "model-old", "builtin": true, "band": "superseded"},
            ], "aliases": [{"alias": "model-alias", "canonical": "model-a"}]}),
            "claude",
        )
        .unwrap()
    }

    fn outcome(
        agent: &str,
        model: &str,
        dispatch: &str,
        first: Option<bool>,
        tokens: i64,
    ) -> Value {
        json!({
            "run": "run-1", "dispatch": dispatch, "requestAt": 1, "agent": agent,
            "executionModel": model,
            crate::summon_difficulty::outcomes::KEY: {
                "firstAttemptSuccess": first, "reworkRounds": u64::from(first == Some(false)),
                "tokens": tokens,
            },
        })
    }

    #[test]
    fn a_record_is_folded_from_the_outcome_rows_already_kept() {
        let rows = [
            outcome("claude", "model-alias", "dp-1", Some(true), 100),
            outcome("claude", "model-a", "dp-2", Some(false), 300),
            outcome("claude", "model-a", "dp-2", Some(false), 300),
            outcome("claude", "model-a", "dp-3", None, 0),
            outcome("codex", "model-a", "dp-4", Some(true), 1),
        ];
        let held = lineup();
        let records = records(rows.iter(), "claude", |model| {
            held.canonical(model).to_string()
        });
        let a = records.get("model-a");
        assert!(a.is_some(), "the release's record: {records:?}");
        let a = &a.unwrap().overall;
        assert_eq!(
            a.summoned, 3,
            "an alias is its release; one summons counted once"
        );
        assert_eq!(a.ended, 2);
        assert_eq!(a.passed_first_try, 1);
        assert!(a.median_tokens.is_some());
        assert!(!records.contains_key("model-alias"));
    }

    /// A work tried twice failed for the model that began it, and not for the
    /// one that took it up: whatever that one did, its row says "failed" too.
    #[test]
    fn a_work_taken_up_again_is_no_mark_of_the_model_that_took_it_up() {
        let attempt = |model: &str, dispatch: &str, before: u64, retry: bool| {
            let mut row = outcome("claude", model, dispatch, Some(false), 100);
            row["attempt"] = json!(before);
            row["retryOf"] = json!(retry);
            row
        };
        let rows = [
            attempt("model-a", "dp-1", 0, false),
            attempt("model-b", "dp-2", 1, false),
            attempt("model-b", "dp-3", 0, true),
        ];
        let records = records(rows.iter(), "claude", str::to_string);
        assert_eq!(records["model-a"].overall.ended, 1);
        assert!(!records.contains_key("model-b"), "{records:?}");
    }

    #[test]
    fn every_live_model_is_offered_with_every_effort_it_accepts() {
        let mut seen = Seen::default();
        seen.observe("claude", &lineup(), NOW);
        let options = options(
            "claude",
            &lineup(),
            Some(&seen),
            &BTreeMap::new(),
            &["max"],
            |model| (model == "model-b").then_some((40, "weekly")),
            NOW,
        );
        let ids: Vec<&str> = options.iter().map(|option| option.id.as_str()).collect();
        assert_eq!(
            ids,
            ["model-a", "model-b"],
            "folded models are nobody's choice"
        );
        let b = &options[1];
        assert_eq!(
            b.efforts,
            ["low", "medium", "high"],
            "what it accepts, no more"
        );
        assert!(b.fresh, "a discovered model is new");
        assert_eq!(
            (b.quota_spent_percent, b.quota_window),
            (Some(40), Some("weekly"))
        );
        assert!(!options[0].fresh, "a shipped model is not");
    }

    #[test]
    fn the_model_question_distinguishes_the_efforts_that_actually_ran() {
        let mut low = outcome("claude", "model-b", "dp-low", Some(true), 100);
        low["effort"] = json!("low");
        low["chosenEffort"] = json!("high");
        let mut high = outcome("claude", "model-b", "dp-high", Some(false), 900);
        high["effort"] = json!("high");
        let legacy = outcome("claude", "model-b", "dp-legacy", Some(true), 500);
        let records = records([&low, &high, &legacy], "claude", str::to_string);
        let options = options(
            "claude",
            &lineup(),
            None,
            &records,
            &["medium"],
            |_| None,
            NOW,
        );
        let asked = ask(&look(), &options).expect("two models are offered");
        let model = asked.state["models"]
            .as_array()
            .expect("model evidence")
            .iter()
            .find(|model| model["id"] == "model-b")
            .expect("model-b is offered");
        assert_eq!(model["byEffort"]["low"]["passedFirstTry"], json!(1));
        assert_eq!(model["byEffort"]["low"]["medianTokens"], json!(100));
        assert_eq!(model["byEffort"]["high"]["passedFirstTry"], json!(0));
        assert_eq!(model["byEffort"]["high"]["medianTokens"], json!(900));
        assert_eq!(model["byEffort"]["medium"], Value::Null);
        assert_eq!(model["summoned"], json!(3));
    }

    #[test]
    fn repeated_observations_keep_the_newest_result_for_each_executed_pair() {
        let mut earlier = outcome("claude", "model-alias", "dp-1", Some(true), 100);
        earlier["at"] = json!(10);
        earlier["effort"] = json!("high");
        let mut later = outcome("claude", "model-a", "dp-1", Some(false), 300);
        later["at"] = json!(20);
        later["effort"] = json!("high");
        let lineup = lineup();
        let records = records([&later, &earlier], "claude", |model| {
            lineup.canonical(model).to_string()
        });
        let held = &records["model-a"].by_effort["high"];
        assert_eq!(held.summoned, 1);
        assert_eq!(held.passed_first_try, 0);
        assert_eq!(held.median_tokens, Some(300));
    }

    #[test]
    fn the_question_offers_every_model_and_abstain_and_reads_only_those() {
        let options = options(
            "claude",
            &lineup(),
            None,
            &BTreeMap::new(),
            &["high"],
            |_| None,
            NOW,
        );
        let asked = ask(&look(), &options).expect("two models make a choice");
        let criteria = asked.questions[QUESTION]["criteria"].as_object().unwrap();
        let pairs: usize = options.iter().map(|option| option.efforts.len()).sum();
        assert_eq!(
            criteria.len(),
            pairs + 1,
            "every model at every effort it takes, and abstain"
        );
        assert!(criteria.contains_key(ABSTAIN));
        assert_eq!(
            asked.state["spec"].as_str().unwrap().chars().count(),
            SPEC_CHAR_CAP,
            "the spec's head only"
        );
        let models = asked.state["models"].as_array().unwrap();
        assert_eq!(models[0].as_object().unwrap().len(), MODEL_KEYS.len());
        let answer = |word: &str| {
            let mut probabilities = Map::new();
            for key in criteria.keys() {
                probabilities.insert(
                    key.clone(),
                    json!(if key == word {
                        0.9
                    } else {
                        0.1 / f64::from(u16::try_from(criteria.len() - 1).unwrap())
                    }),
                );
            }
            json!({QUESTION: {
                "type": "choice", "choice": word, "probabilities": probabilities, "confidence": 0.9,
            }})
        };
        let pick = asked.read(&answer(&option_word("model-b", "low"))).unwrap();
        assert_eq!(
            pick.chosen,
            Some(("model-b".to_string(), "low".to_string())),
            "the model and the effort the pair names"
        );
        assert_eq!(
            asked.read(&answer(ABSTAIN)).unwrap().chosen,
            None,
            "abstain is the default"
        );
        let mut outside = answer(&option_word("model-b", "low"));
        outside[QUESTION]["choice"] = json!(option_word("model-b", "max"));
        assert!(
            asked.read(&outside).is_err(),
            "an effort the model does not take is no option"
        );
        assert!(
            ask(&look(), &options[..1]).is_none(),
            "one model is no choice"
        );
    }

    /// What a model gets is spread over its efforts, so the largest single
    /// share says little: the model runs when its shares add up to a majority,
    /// and short of one the ladder's default does.
    #[test]
    fn a_model_runs_when_its_efforts_together_hold_a_majority() {
        let options = options(
            "claude",
            &lineup(),
            None,
            &BTreeMap::new(),
            &["high"],
            |_| None,
            NOW,
        );
        let asked = ask(&look(), &options).expect("two models make a choice");
        let chosen = |word: &str, shares: &[(&str, f64)]| {
            let mut probabilities: Map<String, Value> = asked.questions[QUESTION]["criteria"]
                .as_object()
                .unwrap()
                .keys()
                .map(|option| (option.clone(), json!(0.0)))
                .collect();
            for (option, share) in shares {
                probabilities.insert((*option).to_string(), json!(share));
            }
            let answer = json!({QUESTION: {
                "type": "choice", "choice": word, "probabilities": probabilities, "confidence": 0.3,
            }});
            asked.read(&answer).unwrap().chosen
        };
        let [low, medium, high] =
            ["low", "medium", "high"].map(|effort| option_word("model-b", effort));
        let other = option_word("model-a", "max");
        assert_eq!(
            chosen(
                ABSTAIN,
                &[(&low, 0.15), (&medium, 0.25), (&high, 0.2), (ABSTAIN, 0.4)],
            ),
            Some(("model-b".to_string(), "medium".to_string())),
            "0.6 is for the model, most of it at medium effort"
        );
        assert_eq!(
            chosen(ABSTAIN, &[(&medium, 0.3), (&high, 0.3), (ABSTAIN, 0.4)],),
            Some(("model-b".to_string(), "medium".to_string())),
            "an even split runs the lower effort"
        );
        assert_eq!(
            chosen(
                &medium,
                &[
                    (&low, 0.05),
                    (&medium, 0.3),
                    (&high, 0.05),
                    (&other, 0.35),
                    (ABSTAIN, 0.25),
                ],
            ),
            None,
            "0.4 is no majority, though it is more than any other answer got"
        );
    }

    #[test]
    fn the_version_is_pinned_to_the_words() {
        assert_eq!(RUBRIC_VERSION, 4);
        assert_eq!(
            crate::jev::rubric_fingerprint(rubric_words),
            "5048865da9ea5771"
        );
    }

    #[test]
    fn a_challengers_turn_tries_the_least_tried_new_model_at_easy_and_ordinary_work() {
        let row = |difficulty: &'static str| Row {
            difficulty,
            model: Some("model-a".into()),
            effort: None,
            from: Source::Lineup,
            band: None,
            tier_from: None,
            tier_confidence_permille: None,
            effort_rule: lineup::EffortRule::CliDefault,
            effort_clamped: None,
            candidates: vec![
                Candidate {
                    model: "model-b".into(),
                    effort: None,
                    fresh: true,
                },
                Candidate {
                    model: "model-c".into(),
                    effort: None,
                    fresh: true,
                },
            ],
            auto_model: Some("model-a".into()),
            auto_effort: None,
            written_model: None,
            written_effort: None,
            written_superseded: None,
            standing: None,
            launch: Vec::new(),
        };
        let mut records = BTreeMap::new();
        records.insert(
            "model-b".to_string(),
            ModelRecord {
                overall: ModelPerformance {
                    ended: 1,
                    ..ModelPerformance::default()
                },
                ..ModelRecord::default()
            },
        );
        let turn = lineup::CHALLENGE_ONE_IN * 3;
        let low = row(LADDER[0].0);
        assert_eq!(
            challenger(&low, &records, turn).map(|c| c.model.as_str()),
            Some("model-c"),
            "the least tried"
        );
        assert!(
            challenger(&low, &records, turn + 1).is_none(),
            "one in CHALLENGE_ONE_IN"
        );
        assert!(
            challenger(&row(LADDER[2].0), &records, turn).is_none(),
            "hard work takes no turn"
        );
        records.insert(
            "model-c".to_string(),
            ModelRecord {
                overall: ModelPerformance {
                    ended: lineup::CHALLENGE_MIN_SAMPLES,
                    ..ModelPerformance::default()
                },
                ..ModelRecord::default()
            },
        );
        assert_eq!(
            challenger(&low, &records, turn).map(|c| c.model.as_str()),
            Some("model-b"),
            "a model with a record no longer takes the turn"
        );
        records.insert(
            "model-b".to_string(),
            ModelRecord {
                overall: ModelPerformance {
                    ended: lineup::CHALLENGE_MIN_SAMPLES,
                    ..ModelPerformance::default()
                },
                ..ModelRecord::default()
            },
        );
        assert!(challenger(&low, &records, turn).is_none());
    }
}
