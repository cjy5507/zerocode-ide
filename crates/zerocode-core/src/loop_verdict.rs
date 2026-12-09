//! Whether a worker the continue gate's rework rule has just flagged is stuck
//! or still getting somewhere (t-168954): the question asked of Jev about one
//! worker's latest calls, what makes an answer one, and the one way an answer
//! may ever touch the gate.
//!
//! [`crate::continue_gate`]'s rework rule is a fixed number: more than three
//! in ten of the latest 24 calls (once 16 are in hand) repeated the call
//! before or failed, and the worker is paused for somebody to look. A long
//! edit that re-runs the same check after every fix reads as a loop to it, and
//! so does a worker waiting on one slow command. This puts that one situation
//! to Jev as a closed choice — progress ([`LoopVerdict::Progressing`]), three
//! ways of being stuck or waiting, and `unsure` — and only after the rule has
//! fired: a normal turn asks nothing.
//!
//! Three things keep it from ever being the gate's judgment:
//!
//! - **It sends counts and words the product wrote, nothing else.** The
//!   question's state is [`LoopVerdictFacts`]: how many of the latest calls
//!   repeated or failed, how many changed a file, how many different targets
//!   there were, how long since a file changed, whether the shell's calls are
//!   failing less or more than before, and how many calls of each kind. A
//!   path, a command and a word the worker said are hashed or dropped where
//!   the [`Trace`] sees them and are not in the trace at all afterwards.
//! - **It is shadow only.** The seat ([`crate::jev::LOOP_VERDICT`]) offers
//!   `off | shadow` and stands at `off`; nothing it answers is carried out.
//! - **It can only move toward the rule's own softer word, once.** Whatever
//!   goes wrong — no answer in time, a broken answer, `unsure`, a confidence
//!   under the line — [`resolve_with_fallback`] hands back the rule's verdict
//!   as it stood. A high-confidence `progressing` may at most turn a pause
//!   the rework rule alone held into one warning and carry on
//!   ([`Resolution::Nudge`]), once a turn ([`NUDGES_PER_TURN`]). A pause or a
//!   stop that a person's budget is among the reasons for is never touched: a
//!   budget measures cost and is no opinion about the work, so it is not
//!   negotiable. zo's own turn loop draws the same line between its clock,
//!   token and iteration limits and the heuristics that guess a turn is stuck
//!   (`zo-ide/crates/decision-core/src/turn_continuity.rs`); here the rework
//!   rule is the one heuristic, and the budgets are the limits.
//!
//! Nothing here touches a pane, a file, a clock or the network. The request
//! leaves through [`request`], which is [`crate::jev::door::may_send`] and
//! nothing else.

use std::collections::{BTreeSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};

use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::continue_gate::{Code, Judgement, REWORK_LIMIT_PERMILLE, REWORK_WINDOW_STEPS, Verdict};
use crate::hook::{Activity, Tool};
use crate::jev::choice::{self, ChoiceRefusal};
use crate::jev::door::{self, Asking, Cleared, Refused};
use crate::jev::{JevMode, LOOP_VERDICT, reaches};

/// The one question's name. The endpoint does not show a question's name to
/// the model, so this is the caller's key and nothing more.
const QUESTION: &str = "verdict";

/// The words of the question. The state reaches the model as counts, never as
/// an instruction.
const INSTRUCTIONS: &str = "A coding agent works in a loop of tool calls, and a rule that counts calls which repeated the call before them or failed has fired. `state` holds only counts over its latest `window_calls` calls: how many repeated the call before (`repeat_calls`), how many failed (`failed_calls`), the thousandths the rule counted as rework against the line it holds (`rework_permille`, `rework_limit_permille`), the thousandths of the calls that changed a file (`edit_permille`), how many different targets the calls named (`distinct_targets`), how many calls ago a file last changed (`steps_since_edit`, `null` for none), whether the shell calls such as tests and builds fail less, as often or more than before (`check_trend`: `recovering`, `steady`, `worsening` or `unknown`), and how many calls of each kind there were (`tools`). Choose what the loop is.";

/// The state's keys, in the order the fingerprint reads them.
pub const STATE_KEYS: [&str; 10] = [
    "window_calls",
    "repeat_calls",
    "failed_calls",
    "rework_permille",
    "rework_limit_permille",
    "edit_permille",
    "distinct_targets",
    "steps_since_edit",
    "check_trend",
    "tools",
];

/// The version of the words in this module. Bump it when any of them changes:
/// a judgment read under one wording is not evidence about another. The test
/// `the_version_is_pinned_to_the_words` holds it to
/// [`crate::jev::rubric_fingerprint`].
pub const LOOP_VERDICT_RUBRIC_VERSION: u32 = 1;

/// The confidence, in thousandths, from which a `progressing` answer may turn
/// the rework rule's pause into a warning: nine in ten. A first line, chosen
/// to be hard to reach rather than measured — the seat records first, and the
/// line is moved by what its rows show.
pub const NUDGE_FROM_PERMILLE: u16 = 900;

/// How many pauses one turn may have turned into a warning. One: the rule's
/// next fire in the same turn is the rule's own to make.
pub const NUDGES_PER_TURN: u32 = 1;

/// The fewest shell calls the window must hold before their trend is read:
/// two in each half. Fewer is `unknown`, never a trend.
pub const TREND_MIN_RUNS: usize = 4;

/// How far apart, in thousandths, the share of failed shell calls in the
/// window's two halves must be for the trend to say better or worse: a quarter.
pub const TREND_MARGIN_PERMILLE: u32 = 250;

/// The most calls ago a file's last change is counted: a number that has grown
/// past a thousand says nothing a hundred did not.
pub const STEPS_SINCE_EDIT_MAX: u32 = 999;

/// What the loop is — the question's closed answer space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopVerdict {
    Progressing,
    StuckRepeat,
    Oscillating,
    SlowTool,
    Unsure,
}

impl LoopVerdict {
    /// Every verdict, in the order the question offers them.
    pub const ALL: [Self; 5] = [
        Self::Progressing,
        Self::StuckRepeat,
        Self::Oscillating,
        Self::SlowTool,
        Self::Unsure,
    ];

    /// The option's name — the word a ledger row keeps.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Progressing => "progressing",
            Self::StuckRepeat => "stuck_repeat",
            Self::Oscillating => "oscillating",
            Self::SlowTool => "slow_tool",
            Self::Unsure => "unsure",
        }
    }

    /// What the option means, written as the situation the counts show.
    const fn means(self) -> &'static str {
        match self {
            Self::Progressing => {
                "Calls repeat or fail, but the work moves: files keep changing, the calls name different targets, or the shell calls fail less than before. A retry loop that is getting somewhere."
            }
            Self::StuckRepeat => {
                "The same few targets are called again and again, no file has changed for many calls, and the shell calls fail as often as before or more. The agent is repeating itself."
            }
            Self::Oscillating => {
                "Files keep changing, yet the shell calls fail as often as before or more, over the same few targets. The agent undoes and redoes the same work without it getting better."
            }
            Self::SlowTool => {
                "Mostly shell or delegated calls, repeating at a steady pace and not failing more than before. The agent is waiting on a command or a helper that has not finished, not looping."
            }
            Self::Unsure => "The counts do not show which of these it is.",
        }
    }

    /// The verdict an option names, if it names one.
    #[must_use]
    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|verdict| verdict.word() == word)
    }

    /// The verdict a word names, and `unsure` for a word that names none: a
    /// reading that is not one of the options has said nothing.
    #[must_use]
    pub fn or_unsure(word: &str) -> Self {
        Self::from_word(word).unwrap_or(Self::Unsure)
    }
}

/// The editor reads the same question and option meanings as the wire.
#[must_use]
pub fn question_definitions() -> Vec<crate::jev::builtin::QuestionDefinition> {
    let options = LoopVerdict::ALL
        .into_iter()
        .map(|one| (one.word(), one.means()))
        .collect::<Vec<_>>();
    vec![crate::jev::builtin::QuestionDefinition::choice(
        QUESTION,
        INSTRUCTIONS,
        &options,
    )]
}

/// The words that define the question, as one string. The version is pinned
/// to this, not to a date or to a reviewer's memory.
#[must_use]
pub fn rubric_words() -> String {
    let mut words = String::from(INSTRUCTIONS);
    for verdict in LoopVerdict::ALL {
        words.push('\n');
        words.push_str(verdict.word());
        words.push('\n');
        words.push_str(verdict.means());
    }
    words.push('\n');
    words.push_str(&STATE_KEYS.join(","));
    words
}

/// What a call is, for the counts: the kinds the question names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Changed a file.
    Edit,
    /// Read, searched or fetched.
    Read,
    /// Ran a command: tests, builds, everything a shell does.
    Run,
    /// Handed work to a helper.
    Delegate,
    Other,
}

impl Kind {
    fn of(activity: &Activity) -> Self {
        if !activity.writes.is_empty() {
            return Self::Edit;
        }
        match &activity.verb {
            Tool::Edit | Tool::Write => Self::Edit,
            Tool::Read | Tool::Grep | Tool::Web | Tool::WebSearch => Self::Read,
            Tool::Bash => Self::Run,
            Tool::Task => Self::Delegate,
            Tool::Other(_) => Self::Other,
        }
    }
}

/// How many calls of each kind the window holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct KindCounts {
    pub edit: u32,
    pub read: u32,
    pub run: u32,
    pub delegate: u32,
    pub other: u32,
}

/// Whether the shell's calls — tests, builds, linters — fail less, as often or
/// more than they did earlier in the window. Red turning green is
/// `recovering`; green turning red is `worsening`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckTrend {
    /// Too few shell calls to say.
    #[default]
    Unknown,
    Recovering,
    Steady,
    Worsening,
}

/// The one thing the question is asked of: counts over a worker's latest
/// calls, and the words of a closed set. No path, no command, no text a worker
/// wrote is a field of it, and none can become one without a field of another
/// type: its serialization is the question's state, whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct LoopVerdictFacts {
    /// How many calls the window holds, at most [`REWORK_WINDOW_STEPS`].
    pub window_calls: u32,
    /// How many of them repeated the call before them.
    pub repeat_calls: u32,
    /// How many of them failed. A call that did both is in both counts.
    pub failed_calls: u32,
    /// The thousandths of the window the rule counted as rework.
    pub rework_permille: u32,
    /// The line the rule holds that to ([`REWORK_LIMIT_PERMILLE`]).
    pub rework_limit_permille: u32,
    /// The thousandths of the window's calls that changed a file.
    pub edit_permille: u32,
    /// How many different targets the window's calls named.
    pub distinct_targets: u32,
    /// How many calls ago a file last changed, at most
    /// [`STEPS_SINCE_EDIT_MAX`]; `None` when none has since the attempt began.
    pub steps_since_edit: Option<u32>,
    pub check_trend: CheckTrend,
    pub tools: KindCounts,
}

/// One call, as little of it as the counts read.
#[derive(Clone, Copy, Debug)]
struct Mark {
    kind: Kind,
    /// A hash of the call's target, never the target: two calls name the same
    /// one when the hashes are equal.
    target: Option<u64>,
    repeat: bool,
    failed: bool,
}

/// What the window has seen a worker call, as the [`LoopVerdictFacts`] read
/// it. Bounded — [`REWORK_WINDOW_STEPS`] marks and a counter — and fed by
/// [`crate::continue_gate::StepBook`] beside its own record, which it never
/// reads and never changes: the gate's verdicts are what they were before
/// this existed.
#[derive(Clone, Debug, Default)]
pub struct Trace {
    marks: VecDeque<Mark>,
    since_edit: Option<u32>,
}

fn target_print(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// `part` of `whole`, in thousandths.
fn share_permille(part: usize, whole: usize) -> u32 {
    let share = part.saturating_mul(1_000) / whole.max(1);
    u32::try_from(share).unwrap_or(u32::MAX)
}

fn count(marks: &VecDeque<Mark>, keep: impl Fn(&Mark) -> bool) -> u32 {
    u32::try_from(marks.iter().filter(|mark| keep(mark)).count()).unwrap_or(u32::MAX)
}

impl Trace {
    /// A tool call starting, and whether it repeated the call before it — the
    /// gate's own reading of that, handed over so the two never disagree.
    pub fn note_call(&mut self, activity: &Activity, repeat: bool) {
        let kind = Kind::of(activity);
        self.since_edit = if kind == Kind::Edit {
            Some(0)
        } else {
            self.since_edit
                .map(|steps| steps.saturating_add(1).min(STEPS_SINCE_EDIT_MAX))
        };
        self.marks.push_back(Mark {
            kind,
            target: activity.target.as_deref().map(target_print),
            repeat,
            failed: false,
        });
        while self.marks.len() > REWORK_WINDOW_STEPS {
            self.marks.pop_front();
        }
    }

    /// The call that just started failed.
    pub fn note_failure(&mut self) {
        if let Some(newest) = self.marks.back_mut() {
            newest.failed = true;
        }
    }

    fn check_trend(&self) -> CheckTrend {
        let runs: Vec<bool> = self
            .marks
            .iter()
            .filter(|mark| mark.kind == Kind::Run)
            .map(|mark| mark.failed)
            .collect();
        if runs.len() < TREND_MIN_RUNS {
            return CheckTrend::Unknown;
        }
        let (earlier, later) = runs.split_at(runs.len() / 2);
        let failed_share = |half: &[bool]| {
            share_permille(half.iter().filter(|failed| **failed).count(), half.len())
        };
        let (before, now) = (failed_share(earlier), failed_share(later));
        if now.saturating_add(TREND_MARGIN_PERMILLE) <= before {
            CheckTrend::Recovering
        } else if before.saturating_add(TREND_MARGIN_PERMILLE) <= now {
            CheckTrend::Worsening
        } else {
            CheckTrend::Steady
        }
    }

    /// The counts over the window, for the rework share the rule fired at.
    #[must_use]
    pub fn facts(&self, rework_permille: u32) -> LoopVerdictFacts {
        let targets: BTreeSet<u64> = self.marks.iter().filter_map(|mark| mark.target).collect();
        let of = |kind: Kind| count(&self.marks, |mark| mark.kind == kind);
        let edits = of(Kind::Edit);
        LoopVerdictFacts {
            window_calls: u32::try_from(self.marks.len()).unwrap_or(u32::MAX),
            repeat_calls: count(&self.marks, |mark| mark.repeat),
            failed_calls: count(&self.marks, |mark| mark.failed),
            rework_permille,
            rework_limit_permille: REWORK_LIMIT_PERMILLE,
            edit_permille: share_permille(
                usize::try_from(edits).unwrap_or(usize::MAX),
                self.marks.len(),
            ),
            distinct_targets: u32::try_from(targets.len()).unwrap_or(u32::MAX),
            steps_since_edit: self.since_edit,
            check_trend: self.check_trend(),
            tools: KindCounts {
                edit: edits,
                read: of(Kind::Read),
                run: of(Kind::Run),
                delegate: of(Kind::Delegate),
                other: of(Kind::Other),
            },
        }
    }
}

/// Whether the rework rule alone holds this judgment at a pause — the one
/// situation a loop reading is asked about, and the one it may ever soften.
///
/// Not a stop, and not a pause with a person's budget among its reasons: those
/// are the caps no reading negotiates ([`Code::is_cap`]).
#[must_use]
pub fn rework_alone_pauses(rule: &Judgement) -> bool {
    rule.verdict == Verdict::Pause
        && rule
            .reasons
            .iter()
            .any(|reason| reason.code == Code::ReworkLoop)
        && !rule.reasons.iter().any(|reason| reason.code.is_cap())
}

/// One question, ready for the wire.
#[derive(Debug, Clone, PartialEq)]
pub struct LoopAsk {
    /// The request's `state`.
    pub state: Value,
    /// The request's `questions`.
    pub questions: Value,
}

/// A validated answer.
#[derive(Debug, Clone, PartialEq)]
pub struct LoopChoice {
    pub verdict: LoopVerdict,
    pub confidence: f64,
}

/// The question these facts ask, or `None` when `mode` asks nothing: a seat
/// that is off sends no request, whatever fired.
#[must_use]
pub fn ask(mode: JevMode, facts: &LoopVerdictFacts) -> Option<LoopAsk> {
    if !mode.asks() {
        return None;
    }
    let mut criteria = Map::new();
    for verdict in LoopVerdict::ALL {
        criteria.insert(
            verdict.word().to_string(),
            Value::String(verdict.means().to_string()),
        );
    }
    Some(LoopAsk {
        state: serde_json::to_value(facts).ok()?,
        questions: choice::asked(QUESTION, INSTRUCTIONS, criteria),
    })
}

impl LoopAsk {
    /// The request body, as the endpoint takes it. The model the person pinned
    /// is written into it at the door ([`request`]).
    #[must_use]
    pub fn body(&self) -> Value {
        json!({ "state": self.state, "questions": self.questions })
    }

    /// What the endpoint's `answers` map says about this question. One broken
    /// rule discards the answer whole.
    ///
    /// # Errors
    ///
    /// [`ChoiceRefusal`] names which rule the answer broke.
    pub fn read(&self, answers: &Value) -> Result<LoopChoice, ChoiceRefusal> {
        let offered: BTreeSet<String> = LoopVerdict::ALL
            .iter()
            .map(|verdict| verdict.word().to_string())
            .collect();
        let choice = choice::read(answers, QUESTION, &offered)?;
        Ok(LoopChoice {
            verdict: LoopVerdict::from_word(&choice.chosen).ok_or(ChoiceRefusal::UnknownOption)?,
            confidence: choice.confidence,
        })
    }

    /// [`Self::read`] as the gate's reading of it: an answer that is not one
    /// — malformed, an option nobody offered — is an `unsure` with no
    /// confidence, which [`resolve_with_fallback`] leaves the rule's verdict
    /// for.
    #[must_use]
    pub fn reading(&self, answers: &Value) -> Reading {
        match self.read(answers) {
            Ok(choice) => Reading::Answered {
                verdict: choice.verdict,
                confidence: choice.confidence,
            },
            Err(_) => Reading::Answered {
                verdict: LoopVerdict::Unsure,
                confidence: 0.0,
            },
        }
    }
}

/// Ask the door about one loop question: [`crate::jev::door::may_send`] with
/// this seat's row, and no other road to the wire.
///
/// # Errors
///
/// The first of the door's questions the request fails.
pub fn request(asking: &Asking<'_>, ask: &LoopAsk) -> Result<Cleared, Refused> {
    door::may_send(&LOOP_VERDICT, asking, ask.body())
}

/// What came of asking, as the gate reads it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reading {
    /// No answer inside [`crate::jev::LOOP_VERDICT_DEADLINE_MS`].
    TimedOut,
    /// The door refused it, the wire failed, or the key was missing.
    Failed,
    Answered {
        verdict: LoopVerdict,
        confidence: f64,
    },
}

/// What the gate does with the rule's judgment after the reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// The rule's verdict stands, exactly as it was.
    Keep(Verdict),
    /// The pause the rework rule held becomes one warning, and the worker
    /// goes on. `remaining` is what the rule's other reasons still ask — a
    /// checkpoint that was due stays due.
    Nudge { remaining: Verdict },
}

/// The rule's judgment, after a reading of it. Only ever the rule's own
/// verdict or one warning in place of its pause:
///
/// - no answer, a failed one, `unsure` and every verdict but `progressing`
///   leave the rule's verdict;
/// - so does a confidence under [`NUDGE_FROM_PERMILLE`] (or outside `0..=1`),
///   and a turn that has already had [`NUDGES_PER_TURN`] warning;
/// - so does every judgment [`rework_alone_pauses`] says no to: a stop, a
///   checkpoint, and above all a pause with a person's budget among its
///   reasons. A reading is not asked about those, and is not heard on them.
#[must_use]
pub fn resolve_with_fallback(
    rule: &Judgement,
    reading: Reading,
    nudges_this_turn: u32,
) -> Resolution {
    let keep = Resolution::Keep(rule.verdict);
    let Reading::Answered {
        verdict: LoopVerdict::Progressing,
        confidence,
    } = reading
    else {
        return keep;
    };
    if nudges_this_turn >= NUDGES_PER_TURN
        || !reaches(confidence, NUDGE_FROM_PERMILLE)
        || !rework_alone_pauses(rule)
    {
        return keep;
    }
    let remaining = rule
        .reasons
        .iter()
        .filter(|reason| reason.code != Code::ReworkLoop)
        .map(|reason| reason.code.verdict())
        .max()
        .unwrap_or(Verdict::Continue);
    Resolution::Nudge { remaining }
}

#[cfg(test)]
mod tests;
