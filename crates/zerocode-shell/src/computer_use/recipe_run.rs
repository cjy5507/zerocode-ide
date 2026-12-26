//! `recipe-run` (docs/design/computer-use-full-operator.md §7.2): a saved
//! recipe walked in one call. Every decision is the core's
//! (`zerocode_core::computer_recipe`), every step goes down the lone
//! command's road the caller hands in — the desktop's or the browser's, by
//! the line's own door; the stop included, which refuses a step at the door
//! and leaves its line — and the loop is the one every walk takes
//! (`zerocode_core::computer_use::walk`): the recipe's lines, a Flow's
//! baseline probe before them and its oracle after them are three walks of
//! that one loop. What is here reads the desk around each step — the
//! pointer, the screen where a press lands, the pages the browser panes show
//! — times what each step spent where (plan D4), binds a Flow's acts to the
//! apps and hosts it was recorded in (D8), asks its event lines once before
//! the first act and every line after the last (D9) — with the verify
//! budget after a walk that reached its end, the probe's zero wait after
//! one cut short —, sends its app acts with or without their picture by its
//! evidence level (D10), stands the money gate before a Flow's money step
//! (docs/design/flow-engine-guarded-money-path.md — the transaction given,
//! unseen by the ledger, shown by the page, allowed by the person on the
//! window's card, one ledger line before the hand), and writes the report the
//! one evidence writer keeps as the walk's record. Nothing here writes
//! evidence: the caller hands the report to the writer. The one file the walk
//! writes itself is a guarded Flow's ledger (`guarded::Ledger`), because its
//! line must be on disk before the hand moves.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde_json::{Map, Value, json};
use zerocode_core::agent_browser::{self, BROWSER_ASK_MS};
use zerocode_core::agent_emulator;
use zerocode_core::card_words::{self, WORD_MAX_CHARS};
use zerocode_core::computer_flow::{
    Check, CheckKind, EvidenceLevel, FLOW_HEADING, FLOW_KEY_MONEY, Fingerprint, FlowRecord,
    FlowSpec, Money, Observed, Policy, Presence, Target, judge, page_host, parse_flow,
};
use zerocode_core::computer_recipe::{
    Plan, RECIPE_CHECKS, RECIPE_MARK_MONEY, RecipeLine, RecipeStop, RecipeTool, TabBindingError,
    TabBindings, browser_tab_target, is_tab_alias, preflight, recipe_landing_box, recipe_line_argv,
    recipe_line_holds_ms, recipe_lines, recipe_step_argv,
};
use zerocode_core::computer_use::{
    COMPUTER_CLI, ComputerCommand, ComputerMethod, FLOW_BASELINE_PROBE_MS, FLOW_VERIFY_MS, Next,
    WALK_UNWATCHED_PARAM, WalkBudget, Walked, hold_of, look_until_settled, named_point,
    parse_command, refusal_delivery, verb_method, walk, walk_budget_ms, walk_step_report,
};
use zerocode_core::computer_use_protocol::frame::ShotFrame;
use zerocode_core::computer_use_protocol::marks::ITEMS_KEY;
use zerocode_core::computer_use_protocol::{
    NOT_DELIVERED, Verification, answer_envelope, error_code, unverified_reason,
};
use zerocode_hookd::TeamAnswer;

use super::confirm::{self, Decision};
use super::guarded::{self, Ledger, Line, Refusal, State, Transaction};
use crate::cmd::browser::{SITE_NAME_CHARS, WAIT_TIMED_OUT, pressed_rect};

/// What a walk reads from the desk besides the steps it runs — each a seam a
/// test replaces.
pub trait Desk {
    /// A picture of the desktop in `region` (`[x, y, width, height]`, screen
    /// points) — of whichever display shows it — and its frame.
    fn picture(&mut self, region: [f64; 4]) -> Option<(Vec<u8>, ShotFrame)>;
    /// Whether anything changed between two pictures of one frame.
    fn changed(&self, before: &[u8], after: &[u8], frame: ShotFrame) -> Option<bool>;
    /// Milliseconds since the walk began.
    fn elapsed_ms(&self) -> u64;
    /// The wall clock, for the record's `at_epoch_ms`.
    fn now_epoch_ms(&self) -> i64;
    fn pause(&mut self, pause: Duration);
    /// The pages the window's browser panes show — `(label, url)` — from the
    /// window's own records, never a webview asked (the URL crash of
    /// 2026-09-07): where a Flow's fingerprint is matched against the tabs
    /// the walk aims at, and what a browser act is bound to before it is sent.
    fn pages(&mut self) -> Vec<(String, String)>;
    /// Ask the person whether the money step `card` names may be pressed, whose
    /// control says `said`. `None` where their settings ask about no such press.
    fn allows(&mut self, said: &str, card: &str) -> Option<Decision>;
}

/// The desk as it is: the helper's pointer and pictures, the one diff
/// `observe --diff` uses — never `observe` itself, whose looks feed the stuck
/// detector and fill the viewers' last-look table — and, in a window, the
/// browser panes' recorded pages.
pub struct LiveDesk {
    began: std::time::Instant,
    window: Option<tauri::AppHandle>,
}

impl LiveDesk {
    #[must_use]
    pub fn new() -> Self {
        Self {
            began: std::time::Instant::now(),
            window: None,
        }
    }

    /// The desk of a window: its browser panes' pages are read from it.
    #[must_use]
    pub fn in_window(mut self, app: tauri::AppHandle) -> Self {
        self.window = Some(app);
        self
    }
}

impl Default for LiveDesk {
    fn default() -> Self {
        Self::new()
    }
}

impl Desk for LiveDesk {
    fn picture(&mut self, [x, y, width, height]: [f64; 4]) -> Option<(Vec<u8>, ShotFrame)> {
        let region = json!({ "x": x, "y": y, "width": width, "height": height });
        let answer = super::call("screenshotDesktop", json!({ "region": region })).ok()?;
        Some((
            super::screenshot_png(&answer)?,
            ShotFrame::from_answer(&answer)?,
        ))
    }

    fn changed(&self, before: &[u8], after: &[u8], frame: ShotFrame) -> Option<bool> {
        super::observe::changes(Some(before), after, frame).map(|(regions, _)| !regions.is_empty())
    }

    fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.began.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn now_epoch_ms(&self) -> i64 {
        crate::project_runtime::now_epoch_ms()
    }

    fn pause(&mut self, pause: Duration) {
        std::thread::sleep(pause);
    }

    fn pages(&mut self) -> Vec<(String, String)> {
        use crate::ShellStateExt;
        use tauri::Manager;
        let Some(app) = &self.window else {
            return Vec::new();
        };
        let mut pages: Vec<(String, String)> = app
            .state::<crate::AppState>()
            .browser_urls()
            .iter()
            .map(|(label, url)| (label.clone(), url.clone()))
            .collect();
        pages.sort();
        pages
    }

    fn allows(&mut self, said: &str, card: &str) -> Option<Decision> {
        let kind = confirm::policy().money_kind(said)?;
        let verb = ComputerMethod::RecipeRun.verb_name();
        Some(confirm::ask_within(BROWSER_ASK_MS, kind, card, verb))
    }
}

/// A walk that could not start: nothing moved. `code` is the error code the
/// answer carries — a recipe that does not read, a fingerprint the live
/// desk does not match (`flow_stale`), a money line without its transaction
/// (`flow_money_unbound`), a confirmation of another transaction
/// (`flow_confirm_unbound`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub code: &'static str,
    pub message: String,
}

impl Refused {
    fn invalid(message: String) -> Self {
        Self {
            code: error_code::INVALID_ARGUMENT,
            message,
        }
    }
}

impl From<TabBindingError> for Refused {
    fn from(error: TabBindingError) -> Self {
        Self {
            code: error.code,
            message: error.message,
        }
    }
}

fn resolve_tabs(
    tabs: &RefCell<TabBindings>,
    tool: RecipeTool,
    argv: &[String],
    desk: &RefCell<impl Desk>,
) -> Result<Vec<String>, Refused> {
    let aliased = tool == RecipeTool::Browser && browser_tab_target(argv).is_some_and(is_tab_alias);
    let pages = if aliased {
        desk.borrow_mut().pages()
    } else {
        Vec::new()
    };
    tabs.borrow()
        .resolve(tool, argv, &pages)
        .map_err(Into::into)
}

/// One walk as the caller asks for it: the command with its values and
/// start, the recipe (the file it was read from, and its text), the bridge's
/// deadline, and the workspace the request came from. Evidence identity is
/// attached to the actual step call, never predicted from the folder's length.
pub struct Run<'a> {
    pub command: &'a ComputerCommand,
    /// An internal recovery cursor, within the original requested range.
    /// The caller's command remains unchanged; a resumed tail is not a new request.
    pub resume_from: Option<usize>,
    pub file: &'a str,
    pub text: &'a str,
    pub deadline_ms: u64,
    pub cwd: Option<&'a Path>,
    /// The evidence folder, when the walk has one — named in a money
    /// ledger's lines, so a transaction points at its proof.
    pub evidence_dir: Option<&'a Path>,
}

/// The transaction `--confirm` named, if the run was given one.
fn confirm_flag(command: &ComputerCommand) -> Option<&str> {
    command.params.get("confirm").and_then(Value::as_str)
}

/// The values `--params` gave the run.
fn values_of(command: &ComputerCommand) -> Map<String, Value> {
    command
        .params
        .get("recipeParams")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn requested_start(command: &ComputerCommand) -> usize {
    command
        .params
        .get("start")
        .and_then(Value::as_u64)
        .and_then(|start| usize::try_from(start).ok())
        .unwrap_or(1)
}

/// A recipe read and decided from `command`'s start with its values — what
/// runs, before anything moves.
pub fn decide(
    command: &ComputerCommand,
    text: &str,
) -> Result<
    (
        Vec<RecipeLine>,
        usize,
        zerocode_core::computer_recipe::Preflight,
    ),
    Refused,
> {
    let mut lines = recipe_lines(text).map_err(Refused::invalid)?;
    // A recording's control interval is never this run's observation. Strip
    // valid recorded stamps before preflight, including its verb/budget reads.
    for line in &mut lines {
        if line.tool == RecipeTool::Browser {
            line.argv = agent_browser::parse_workspace_command(&line.argv, None)
                .map_err(Refused::invalid)?
                .argv;
        }
    }
    let start = requested_start(command);
    let end = command
        .params
        .get("end")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(lines.len());
    if end < start || end > lines.len() {
        return Err(Refused::invalid(
            "--end must name a recipe step at or after --start".into(),
        ));
    }
    let decided = preflight(&lines[..end], start, &values_of(command)).map_err(Refused::invalid)?;
    Ok((lines, start, decided))
}

/// The first action a walk from `command`'s start would take, as it is sent
/// and as its line is logged — what a walk refused at a stopped door leaves,
/// as that action would have left itself alone. None when the walk stops for
/// the person or a look before it acts.
#[must_use]
pub fn first_act(command: &ComputerCommand, text: &str) -> Option<(Vec<String>, Vec<String>)> {
    let (_, _, decided) = decide(command, text).ok()?;
    let framed = walk_level(parse_flow(text).ok().flatten().as_ref()).frames();
    decided
        .planned
        .iter()
        .find_map(|(line, plan)| match plan {
            Plan::Run(argv)
                if line.tool == RecipeTool::Computer
                    && parse_command(argv).is_ok_and(|command| command.method.acts()) =>
            {
                Some(Some((
                    recipe_step_argv(argv, framed),
                    recipe_step_argv(&line.argv, framed),
                )))
            }
            Plan::Run(_) | Plan::Skip(_) => None,
            Plan::Stop(_) => Some(None),
        })
        .flatten()
}

/// The terms a walk goes under (plan D8·D10): the fingerprint its acts are
/// bound to when its recipe is a Flow, and whether the one evidence writer
/// keeps a frame of each step — its evidence level's word, which decides the
/// flags its app acts are sent with (`recipe_line_argv`).
#[derive(Clone, Copy)]
struct Terms<'f> {
    tabs: &'f RefCell<TabBindings>,
    bound: Option<&'f Fingerprint>,
    framed: bool,
    /// The gate before the Flow's money step, when it has one (design §2–§4).
    money: Option<&'f MoneyGate>,
    /// Only a live recipe with a known origin can offer a one-line retry.
    retry: Option<(&'f str, &'f Path)>,
}

/// The evidence level a walk keeps (plan D10): its Flow's, or the default —
/// `full` — for a recipe without one.
fn walk_level(flow: Option<&FlowSpec>) -> EvidenceLevel {
    flow.map_or_else(EvidenceLevel::default, |spec| spec.evidence)
}

/// What one walked step spent where, in milliseconds: the act's round trip
/// down its road, the settle looked through after a press, the read-back
/// judged after a typing, and the pointer read after the step. Their sum is
/// within the walk's own `ms` for the step.
#[derive(Debug, Default, Clone, Copy)]
struct Phases {
    act: u64,
    settle: u64,
    verify: u64,
}

impl Phases {
    fn value(self) -> Value {
        json!({
            "act": self.act,
            "settle": self.settle,
            "verify": self.verify,
        })
    }
}

/// What the person does about a transaction left `acting`: its hand may have
/// gone out and no outcome was read, so the ledger holds it spent until they
/// look.
const MONEY_UNREAD: &str = "nobody read whether this money moved: the person looks at the account — if it did not move, run the Flow again with a new transaction id";

/// What to do at a money step whose transaction the ledger already held spent:
/// not "run again from it", which it refuses as often as it is asked.
const MONEY_SPENT: &str = "this step refuses a spent transaction every time: the person says whether that money moved, and what comes next";

/// What to do at a money step the person did not allow. `next` is that step
/// itself: to go on behind it would take the press for made by hand.
pub(super) const MONEY_NOT_ALLOWED: &str = "nothing was pressed and the transaction is not spent: tell the person, and do not press it another way — if they still want it made, run again from next, this same step";

/// What stands before a Flow's money step (design §1–§4), bound before the
/// walk from the words the run was given: the transaction, whether it was
/// confirmed, the Flow's ledger — and whether the gate let the hand through,
/// for the outcome line.
struct MoneyGate {
    policy: Policy,
    step: usize,
    name: String,
    txn: Transaction,
    /// Whether `--confirm` named the transaction. Whoever runs the walk can type
    /// it, so the person is asked at the step (`asks`).
    confirmed: bool,
    asks: bool,
    ledger: Ledger,
    evidence: Option<String>,
    /// The lines watching the money whose baseline could not be read.
    unread: Vec<usize>,
    acting: Cell<bool>,
    /// Whether the money step's act went out, may have, or was left to the
    /// person to make by hand.
    spent: Cell<bool>,
}

/// The gate's refusal at the money step: the step's error code, its
/// message (the card), and the stop it makes.
type Gated = (&'static str, String, RecipeStop);

impl MoneyGate {
    /// Bind the gate, or refuse the run before anything moves: the three
    /// parameters must have values (`flow_money_unbound`) and a `--confirm`
    /// must name this transaction (`flow_confirm_unbound`).
    fn bind(spec: &FlowSpec, money: &Money, run: &Run<'_>) -> Result<Self, Refused> {
        let txn = guarded::transaction(money, &values_of(run.command)).map_err(|why| Refused {
            code: error_code::FLOW_MONEY_UNBOUND,
            message: why,
        })?;
        let flag = confirm_flag(run.command);
        let confirmed = guarded::confirmation(&txn, flag).map_err(|code| Refused {
            code,
            message: format!(
                "--confirm {} is not a confirmation of this transaction ({}): a confirmation is the transaction's own",
                flag.unwrap_or_default(),
                txn.txn
            ),
        })?;
        // Nobody watches a job's walk, so nobody there can be asked: it waits.
        let unwatched = run.command.params.get(WALK_UNWATCHED_PARAM) == Some(&Value::Bool(true));
        let confirmed = confirmed && !unwatched;
        // The document's ledger says what moved. A rehearsal moves nothing: its
        // ledger is its own, in the folder it leaves.
        let document = Path::new(run.file);
        let rehearsed = run.command.params.get("arena").and(run.evidence_dir);
        let ledger = match rehearsed.zip(document.file_name()) {
            Some((dir, name)) => Ledger::beside(&dir.join(name)),
            None => Ledger::beside(document),
        };
        Ok(Self {
            policy: spec.policy,
            step: money.step,
            name: run
                .command
                .params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            txn,
            confirmed,
            // A rehearsal presses nothing, so it asks nobody.
            asks: confirmed && run.command.params.get("arena").is_none(),
            ledger,
            evidence: run.evidence_dir.map(|dir| dir.display().to_string()),
            unread: Vec::new(),
            acting: Cell::new(false),
            spent: Cell::new(false),
        })
    }

    /// One ledger line for this transaction.
    fn line(&self, state: State, at_epoch_ms: i64) -> Line {
        Line {
            txn: self.txn.txn.clone(),
            amount: self.txn.amount.clone(),
            recipient: self.txn.recipient.clone(),
            at_epoch_ms,
            state,
            evidence: self.evidence.clone(),
            step: Some(self.step),
        }
    }

    /// The transaction as the card names it.
    fn said(&self) -> String {
        format!(
            "transaction {}: {} to {}",
            self.txn.txn, self.txn.amount, self.txn.recipient
        )
    }

    /// The question on the person's card: the site or the app first, where no
    /// word of a page's or an agent's own can stand, then the recipe, the
    /// transaction, its money and whom it goes to, and what the control says.
    fn card(&self, place: &str, said: &str) -> String {
        let money = format!("{} → {}", self.txn.amount, self.txn.recipient);
        let words: [&str; 4] = [&self.name, &self.txn.txn, &money, said];
        let shown = words.map(|words| card_words::shown(words, WORD_MAX_CHARS));
        let place = card_words::shown(place, SITE_NAME_CHARS);
        format!("{place} · {}", shown.join(" · "))
    }

    /// The money step through its gate. Where the person is asked it is here, on
    /// the window's own card, once all that would refuse the step without them
    /// has been read — the control it presses too, as its page tells it. After
    /// their yes it is read again: a page goes on while a person reads. Then the
    /// ledger's lines, on disk before the hand. It comes to what the control says
    /// that they allowed, if they were asked, for its page to press that one and
    /// no other ([`confirm::past_the_gate`]); beside it, the time they took.
    fn through(
        &self,
        line: &RecipeLine,
        argv: &[String],
        deadline_ms: u64,
        step: &mut impl FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
        desk: &RefCell<impl Desk>,
        caller_waits: &impl Fn() -> bool,
    ) -> (Result<Option<String>, Gated>, u64) {
        let mut person_ms = 0;
        let stands = |step: &mut _| {
            self.before(line, |witnesses| {
                check_walk(
                    witnesses.iter(),
                    FLOW_BASELINE_PROBE_MS,
                    deadline_ms,
                    step,
                    desk,
                    caller_waits,
                )
            })
        };
        let mut pass = || -> Result<Option<String>, Gated> {
            stands(&mut *step)?;
            let mut allowed = None;
            if self.asks {
                let place = || money_place(line.tool, argv, &mut *desk.borrow_mut());
                let elsewhere =
                    |why: String| (error_code::FLOW_PAGE_DISAGREES, why, RecipeStop::StepFailed);
                let pressed = money_press(line, argv, &mut *step)?;
                let said = money_said(line, argv, pressed.as_deref());
                let Some(shown) = place() else {
                    return Err(elsewhere(
                        "the window does not know which site or app this step presses in".into(),
                    ));
                };
                let asking = desk.borrow().elapsed_ms();
                let answer = desk.borrow_mut().allows(&said, &self.card(&shown, &said));
                person_ms = desk.borrow().elapsed_ms().saturating_sub(asking);
                if let Some(answer) = answer {
                    if answer != Decision::Allowed {
                        return Err(self.not_allowed(answer));
                    }
                    stands(&mut *step)?;
                    let now = place().unwrap_or_default();
                    if now != shown {
                        return Err(elsewhere(format!(
                            "the person was asked about a press in {shown} and it would go to `{now}` now: nothing was pressed"
                        )));
                    }
                    allowed = pressed.or(Some(said));
                }
            }
            self.opens(desk.borrow().now_epoch_ms())?;
            Ok(allowed)
        };
        let passed = pass();
        (passed, person_ms)
    }

    /// The stop at a money step the person did not allow: theirs to make, with
    /// nothing pressed and no line of it in the ledger.
    fn not_allowed(&self, answer: Decision) -> Gated {
        let (code, why) = match answer {
            Decision::TimedOut => (
                error_code::CONFIRMATION_TIMEOUT,
                "nobody answered the card in time",
            ),
            Decision::Refused | Decision::Allowed => {
                (error_code::CONFIRMATION_REFUSED, "the person said no")
            }
        };
        (
            code,
            format!("{} was not pressed: {why}", self.said()),
            RecipeStop::PersonsLastStep,
        )
    }

    /// The gate before the money step, in the design's order (§2–§4): a
    /// rehearsal ends here; a guarded step needs its confirmation, a
    /// transaction the ledger has not seen spent, a baseline for every line
    /// that watches the money, a page that agrees. Nothing is written yet.
    /// `probe` is the walk's own check road, asked at no wait.
    fn before(
        &self,
        line: &RecipeLine,
        probe: impl FnOnce(&[Check]) -> BTreeMap<usize, Observed>,
    ) -> Result<(), Gated> {
        if self.policy == Policy::Dry {
            return Err((
                error_code::RECIPE_STOPPED,
                format!(
                    "a `{}` Flow rehearses up to its money step and never presses it: {} stays unmoved",
                    Policy::Dry.as_str(),
                    self.said()
                ),
                RecipeStop::MoneyStep,
            ));
        }
        if !self.confirmed {
            return Err((
                error_code::RECIPE_STOPPED,
                format!(
                    "{} waits for the person's yes — `{COMPUTER_CLI} recipe-run --name {} --start {} --confirm {} --params …` asks them on the window's card, and presses it if they allow it",
                    self.said(),
                    self.name,
                    self.step,
                    self.txn.txn
                ),
                RecipeStop::MoneyStep,
            ));
        }
        if let Some(state) = self
            .ledger
            .seen(&self.txn.txn)
            .map_err(|error| self.unwritten(&error))?
            .filter(|state| state.spent())
        {
            return Err(self.seen(state));
        }
        // An event with no baseline cannot be told from one that already
        // stood: the press would go out with nobody able to say it landed.
        if !self.unread.is_empty() {
            return Err((
                error_code::FLOW_PAGE_DISAGREES,
                format!(
                    "check {} could not be read before the walk, so nobody could say whether {} moved: run the Flow again",
                    self.unread
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", "),
                    self.said()
                ),
                RecipeStop::StepFailed,
            ));
        }
        guarded::page_agrees(line, &self.txn, probe)
            .map_err(|why| (error_code::FLOW_PAGE_DISAGREES, why, RecipeStop::StepFailed))
    }

    /// That the hand was let through, then the hand: two lines in one durable
    /// write, refused whole if another writer's acting line came first.
    fn opens(&self, at_epoch_ms: i64) -> Result<(), Gated> {
        self.ledger
            .record(&[
                self.line(State::Confirmed, at_epoch_ms),
                self.line(State::Acting, at_epoch_ms),
            ])
            .map_err(|refusal| match refusal {
                Refusal::Seen(state) => self.seen(state),
                Refusal::Io(error) => self.unwritten(&error),
            })?;
        self.acting.set(true);
        Ok(())
    }

    /// The refusal of a transaction the ledger holds spent.
    fn seen(&self, state: State) -> Gated {
        (
            error_code::FLOW_TXN_SEEN,
            format!(
                "{} is already {} in {}: a transaction moves once{}",
                self.said(),
                state.as_str(),
                self.ledger.path().display(),
                if state == State::Acting {
                    format!(" — unless another run is at it now, {MONEY_UNREAD}")
                } else {
                    String::new()
                }
            ),
            RecipeStop::StepFailed,
        )
    }

    /// The refusal of a ledger that cannot be read or written.
    fn unwritten(&self, why: &std::io::Error) -> Gated {
        (
            error_code::ACCESSIBILITY_ERROR,
            format!(
                "the ledger {} could not be written, so the hand stays still: {why}",
                self.ledger.path().display()
            ),
            RecipeStop::StepFailed,
        )
    }

    /// After the oracle: the outcome line of a transaction the gate let
    /// through — `acted` when every line watching the money passed, `failed`
    /// when nothing was pressed, whatever could not be read — and what the
    /// report says of it. A press that went out, or may have, and whose lines did
    /// not pass writes no outcome: a page can be late, or say it in other words,
    /// so the transaction stays `acting`, spent, and is not pressed a second time.
    /// A ledger that cannot take the outcome is said so, never silently.
    fn after(&self, record: &FlowRecord, at_epoch_ms: i64) -> Option<Value> {
        if !self.acting.get() {
            return None;
        }
        let state = if record.spec.money_acted(&record.verdict) {
            State::Acted
        } else if self.spent.get() {
            State::Acting
        } else {
            State::Failed
        };
        let mut said = json!({
            "txn": self.txn.txn,
            "state": state.as_str(),
            "ledger": self.ledger.path().display().to_string(),
        });
        if state == State::Acting {
            said["next"] = json!(MONEY_UNREAD);
        } else if let Err(refusal) = self.ledger.record(&[self.line(state, at_epoch_ms)]) {
            said["unwritten"] = json!(refusal.to_string());
        }
        Some(said)
    }
}

/// Keep only observations completed inside this run, by their target tab.
/// A saved stamp, a failed read, or another tab supplies no revision. The
/// ordinary-tab path still sends omission and lets the shared guard decide.
fn observed_browser_steps(
    mut step: impl FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
) -> impl FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer {
    let mut revisions = BTreeMap::<String, u64>::new();
    let mut fresh_forms = std::collections::BTreeSet::<String>::new();
    move |tool, argv, logged| {
        if tool != RecipeTool::Browser {
            return step(tool, argv, logged);
        }
        let command = match agent_browser::parse_workspace_command(argv, None) {
            Ok(command) => command,
            Err(error) => {
                return TeamAnswer {
                    stdout: String::new(),
                    stderr: format!("zerocode-browser: {error}\n"),
                    exit_code: 1,
                };
            }
        };
        let mut argv = command.argv;
        let verb = argv.first().cloned().unwrap_or_default();
        let label = argv.get(1).cloned();
        if agent_browser::replay_needs_fields(&verb)
            && let Some(label) = &label
            && !fresh_forms.contains(label)
        {
            let look = vec!["fields".to_string(), label.clone()];
            let answer = step(RecipeTool::Browser, &look, &look);
            revisions.remove(label);
            if answer.exit_code != 0 {
                return answer;
            }
            if let Some(revision) = agent_browser::observation_revision(&answer.stdout) {
                revisions.insert(label.clone(), revision);
            }
            fresh_forms.insert(label.clone());
        }
        if agent_browser::browser_verb(&verb).is_some_and(|row| row.changes_page) && verb != "open"
        {
            let revision = label
                .as_ref()
                .and_then(|label| revisions.get(label))
                .copied();
            agent_browser::with_workspace_revision(&mut argv, revision);
        }
        let answer = step(tool, &argv, logged);
        if let Some(label) = label {
            if agent_browser::browser_verb(&verb).is_some_and(|row| row.changes_page)
                || answer.exit_code != 0
            {
                fresh_forms.remove(&label);
            } else if verb == "fields" {
                fresh_forms.insert(label.clone());
            }
            if agent_browser::observes(&verb) {
                revisions.remove(&label);
                if answer.exit_code == 0
                    && let Some(revision) = agent_browser::observation_revision(&answer.stdout)
                {
                    revisions.insert(label, revision);
                }
            } else if (answer.exit_code != 0 && !confirm::only_read()) || verb == "close" {
                revisions.remove(&label);
            }
        }
        answer
    }
}

/// Walk the recipe as `run` asks — its values, its start — each step through
/// `step` (the lone command's road for the line's door, handing a guarded
/// press back), given the door, the line to run and the line to log: the
/// recipe's own words, so a value it was given never reaches the log. A walk
/// that stops at the person's step leaves that line with `leave` — the
/// person may do it by hand, and a recipe saved from the log must keep it.
/// `begin` is told the walk's evidence level once the walk may start — after
/// the preflight and a Flow's fingerprint, before its first act — so the
/// caller can tell the writer. Answers the report, or why nothing was walked.
pub fn run(
    run: &Run<'_>,
    step: impl FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
    leave: impl FnOnce(&[String], &[String], &TeamAnswer),
    begin: impl FnOnce(EvidenceLevel),
    desk: impl Desk,
    caller_waits: impl Fn() -> bool,
) -> Result<Value, Refused> {
    let mut step = observed_browser_steps(step);
    let desk = RefCell::new(desk);
    let elapsed = || desk.borrow().elapsed_ms();
    let began = elapsed();
    let mut flow = parse_flow(run.text).map_err(Refused::invalid)?;
    if let Some(spec) = &mut flow {
        for check in &mut spec.checks {
            if check.tool == RecipeTool::Browser {
                check.argv = agent_browser::parse_workspace_command(&check.argv, None)
                    .map_err(Refused::invalid)?
                    .argv;
            }
        }
    }
    // The money gate binds before the preflight: a transaction missing its
    // values is `flow_money_unbound`, not a parameter the preflight lists.
    let mut gate = flow
        .as_ref()
        .and_then(|spec| spec.money.as_ref().map(|money| (spec, money)))
        .map(|(spec, money)| MoneyGate::bind(spec, money, run))
        .transpose()?;
    if gate.is_none() && confirm_flag(run.command).is_some() {
        return Err(Refused::invalid(
            "--confirm confirms a Flow's money step; this recipe has no money line".into(),
        ));
    }
    if run
        .resume_from
        .is_some_and(|step| step < requested_start(run.command))
    {
        return Err(Refused::invalid(
            "a recovery cannot resume before the requested range".into(),
        ));
    }
    let resumed = run.resume_from.map(|step| {
        let mut command = run.command.clone();
        command.params["start"] = json!(step);
        command
    });
    let (lines, start, mut decided) = decide(resumed.as_ref().unwrap_or(run.command), run.text)?;
    if gate.is_none()
        && let Some(line) = lines.iter().find(|line| line.money)
    {
        return Err(Refused::invalid(format!(
            "step {} is marked `{RECIPE_MARK_MONEY}` and no `- {FLOW_KEY_MONEY}:` line under `{FLOW_HEADING}` names its transaction, so the person could not be asked about it",
            line.step
        )));
    }
    let tabs = RefCell::new(
        TabBindings::prepare(
            &decided.planned,
            run.command.params.get("tab").and_then(Value::as_str),
            &values_of(run.command),
        )
        .map_err(Refused::from)?,
    );
    decided
        .unused
        .retain(|name| !tabs.borrow().uses_parameter(name));
    let mut prepared_tabs = std::collections::BTreeSet::new();
    // Checks and money witnesses take the same explicit bindings as recipe
    // lines. The lines resolve before their host gate too, below.
    let mut step =
        |tool, argv: &[String], logged: &[String]| match resolve_tabs(&tabs, tool, argv, &desk) {
            Ok(resolved) => {
                let verb = resolved.first().map_or("", String::as_str);
                let label = resolved.get(1).filter(|label| {
                    tool == RecipeTool::Browser && tabs.borrow().contains_label(label)
                });
                if let Some(label) = label
                    && agent_browser::browser_verb(verb).is_some_and(|row| row.changes_page)
                    && !prepared_tabs.contains(label)
                {
                    // A new bound tab has no observation from this run. Read
                    // through the caller's own browser door before any input;
                    // a missing/paused/other-owner tab stops here, unchanged.
                    let look = if agent_browser::replay_needs_fields(verb) {
                        "fields"
                    } else {
                        "read"
                    };
                    let read = vec![look.to_string(), label.clone()];
                    let answer = step(RecipeTool::Browser, &read, &read);
                    if answer.exit_code != 0 {
                        return answer;
                    }
                    prepared_tabs.insert(label.clone());
                }
                let answer = step(tool, &resolved, logged);
                if answer.exit_code == 0
                    && agent_browser::observes(verb)
                    && let Some(label) = label
                {
                    prepared_tabs.insert(label.clone());
                }
                answer
            }
            Err(error) => TeamAnswer {
                exit_code: 1,
                stdout: String::new(),
                stderr: format!("{}: {}", error.code, error.message),
            },
        };
    if let Some(spec) = &flow {
        let aimed = aimed_tabs(&decided.planned, &spec.checks, &tabs.borrow());
        spec.fingerprint
            .matches(&live_fingerprint(&mut *desk.borrow_mut(), &aimed))
            .map_err(|stale| Refused {
                code: error_code::FLOW_STALE,
                message: stale.said(),
            })?;
    }
    let level = walk_level(flow.as_ref());
    begin(level);
    let mut phases = json!({ "resolve": elapsed().saturating_sub(began) });
    // The baseline (D8): every event line asked once with no wait, so an
    // event that already holds is known to be stale, not this run's.
    let mut baseline: BTreeMap<usize, Presence> = BTreeMap::new();
    if let Some(spec) = &flow {
        let probing = elapsed();
        let events = spec
            .checks
            .iter()
            .filter(|check| check.kind == CheckKind::Event);
        for (id, seen) in check_walk(
            events,
            FLOW_BASELINE_PROBE_MS,
            run.deadline_ms,
            &mut step,
            &desk,
            &caller_waits,
        ) {
            if let Observed::Seen(presence) = seen {
                baseline.insert(id, presence);
            }
        }
        if let Some(gate) = &mut gate {
            gate.unread = spec
                .money_lines()
                .map(|check| check.id)
                .filter(|id| !baseline.contains_key(id))
                .collect();
        }
        phases["baseline"] = json!(elapsed().saturating_sub(probing));
    }
    let at_epoch_ms = desk.borrow().now_epoch_ms();
    let walked = walk_lines(
        &decided.planned,
        run.deadline_ms,
        &mut step,
        &desk,
        &caller_waits,
        Terms {
            tabs: &tabs,
            bound: flow.as_ref().map(|spec| &spec.fingerprint),
            framed: level.frames(),
            money: gate.as_ref(),
            retry: run
                .cwd
                .filter(|_| run.command.params.get("arena").is_none())
                .and_then(|cwd| {
                    let name = run.command.params.get("name")?.as_str()?;
                    (!name.is_empty() && !cwd.as_os_str().is_empty()).then_some((name, cwd))
                }),
        },
    );
    if let Some((n, kind)) = walked.halted
        && matches!(kind, RecipeStop::PersonsTurn | RecipeStop::PersonsLastStep)
        && let Some((line, Plan::Stop(_))) = decided.planned.get(n - 1)
    {
        let words = recipe_step_argv(&line.argv, level.frames());
        let stopped = json!({
            "ok": false,
            "error": { "code": error_code::RECIPE_STOPPED, "message": kind.as_str() },
        });
        leave(
            &words,
            &words,
            &TeamAnswer {
                stdout: String::new(),
                stderr: format!("{stopped}\n"),
                exit_code: 1,
            },
        );
    }
    // The oracle (D9): every line asked again and judged afresh — never from
    // the last verdict — with the verify budget after a walk that reached
    // its end. A walk cut short did not do what its recipe says; its verdict
    // is fail whatever its lines read (`verdict_of`), so they are asked with
    // the probe's zero wait: what is there now, not the verify budget spent
    // waiting for what the walk never did (t-4230).
    let budget_ms = if walked.finished() {
        FLOW_VERIFY_MS
    } else {
        FLOW_BASELINE_PROBE_MS
    };
    let record = flow.map(|spec| {
        let verifying = elapsed();
        let observed = check_walk(
            spec.checks.iter(),
            budget_ms,
            run.deadline_ms,
            &mut step,
            &desk,
            &caller_waits,
        );
        phases["oracle"] = json!(elapsed().saturating_sub(verifying));
        let verdict = judge(&spec.checks, &baseline, &observed);
        FlowRecord {
            spec,
            baseline,
            observed,
            verdict,
        }
    });
    let reporting = elapsed();
    let mut report = report(
        run.command,
        run.file,
        &lines,
        start,
        &decided,
        &walked,
        run.deadline_ms,
    );
    report["kind"] = json!("recipe-run");
    report["evidence_ids"] = json!(true);
    report["at_epoch_ms"] = json!(at_epoch_ms);
    report["browserTabs"] = json!(tabs.borrow().labels());
    // The run's whole time, its verification included: speed is verified
    // completion time.
    report["elapsedMs"] = json!(elapsed());
    if let Some(record) = record {
        if let Some(gate) = &gate
            && let Some(money) = gate.after(&record, desk.borrow().now_epoch_ms())
        {
            // `next` is the step that may have paid: never "run again from it".
            if report["next"] == json!(gate.step) && money["next"].is_string() {
                report["stop"]["advice"] = money["next"].clone();
            }
            report["money"] = money;
        }
        report["flow"] = serde_json::to_value(record).unwrap_or(Value::Null);
    }
    phases["report"] = json!(elapsed().saturating_sub(reporting));
    report["phases"] = phases;
    Ok(report)
}

/// The browser tabs a walk is about to use: the label each line it will run
/// and each check names, an alias read through this run's bindings. A tab the
/// recipe opens for itself has no label before the walk; its page is asked
/// about act by act (`browser_act_outside`), as every browser act is.
fn aimed_tabs(
    planned: &[(RecipeLine, Plan)],
    checks: &[Check],
    tabs: &TabBindings,
) -> std::collections::BTreeSet<String> {
    let lines = planned.iter().filter_map(|(line, plan)| match plan {
        Plan::Run(argv) => Some((line.tool, argv.as_slice())),
        Plan::Skip(_) | Plan::Stop(_) => None,
    });
    let checks = checks
        .iter()
        .map(|check| (check.tool, check.argv.as_slice()));
    lines
        .chain(checks)
        .filter(|(tool, _)| *tool == RecipeTool::Browser)
        .filter_map(|(_, argv)| browser_tab_target(argv))
        .filter_map(|word| {
            if is_tab_alias(word) {
                tabs.labels().get(word).map(String::as_str)
            } else {
                Some(word)
            }
        })
        .map(str::to_string)
        .collect()
}

/// The live fingerprint before the first act: the hosts of the pages the
/// walk's own tabs show (`aimed`; the apps are read from each act's answer
/// as the walk goes), on this build's protocol. A window holds many agents'
/// panes at once, and a page some other pane shows is not this walk's
/// environment: read as one, a tab opened for other work made a Flow with no
/// browser step stale (measured 2026-11-11, a scheduled walk refused over
/// another pane's local page).
fn live_fingerprint(
    desk: &mut impl Desk,
    aimed: &std::collections::BTreeSet<String>,
) -> Fingerprint {
    let pages: Vec<Value> = desk
        .pages()
        .into_iter()
        .filter(|(label, _)| aimed.contains(label))
        .map(|(_, url)| json!({ "url": url }))
        .collect();
    Fingerprint::observe(&[Value::Array(pages)])
}

/// The verdict a walk's report carries for the folder, if it walked a Flow:
/// the judge's word on the oracle lines — and the walk itself finished, since
/// a Flow cut short did not do what its recipe says, whatever its lines
/// read afterwards. When not passed: the stop that cut the walk short, and
/// the lines that did not pass.
#[must_use]
pub fn verdict_of(report: &Value) -> Option<(bool, Option<String>)> {
    let verdict = report.pointer("/flow/verdict")?;
    let pass = verdict.get("pass")?.as_bool()?
        && report["done"] == Value::Bool(true)
        && report
            .get("complete")
            .is_none_or(|complete| complete == &Value::Bool(true));
    if pass {
        return Some((true, None));
    }
    let mut why: Vec<String> = Vec::new();
    if report.get("complete") == Some(&Value::Bool(false)) && report["done"] == Value::Bool(true) {
        why.push("only the selected recipe range ran".into());
    }
    if let Some(stop) = report.get("stop").filter(|stop| !stop.is_null()) {
        why.push(format!(
            "stopped at step {} ({})",
            report["stoppedAt"],
            stop["kind"].as_str().unwrap_or_default()
        ));
    }
    why.extend(
        verdict
            .get("lines")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|line| line.get("status").and_then(Value::as_str) != Some("pass"))
            .map(|line| {
                format!(
                    "{} {}: {}",
                    line["id"],
                    line["status"].as_str().unwrap_or_default(),
                    line["said"].as_str().unwrap_or_default()
                )
            }),
    );
    Some((false, Some(why.join("; "))))
}

/// The kind of stop a refused step makes: the person's press handed back,
/// the operator stopped, a check the screen failed, or a step refused. A
/// browser step is never a check the walk judges (its `wait` is a visibility
/// wait, not an oracle — review 20) and hands nothing back: refused, it
/// failed.
fn stop_for(tool: RecipeTool, code: &str, check: bool) -> RecipeStop {
    match (tool, code) {
        // A browser press left to the person (`browser_envelope`): theirs, as
        // a desktop press handed back is.
        (RecipeTool::Browser, error_code::CONFIRMATION_REQUIRED) => RecipeStop::PersonsLastStep,
        // Browser and emulator checks are judged in the oracle pass;
        // a refusal in the ordinary steps means that step failed.
        (RecipeTool::Browser | RecipeTool::Emulator, _) => RecipeStop::StepFailed,
        // Theirs too once they were asked about it and did not allow it.
        (
            _,
            error_code::CONFIRMATION_REQUIRED
            | error_code::CONFIRMATION_REFUSED
            | error_code::CONFIRMATION_TIMEOUT,
        ) => RecipeStop::PersonsLastStep,
        // A password field: the person types it, then the walk goes on.
        (_, error_code::SECURE_INPUT) => RecipeStop::PersonsTurn,
        (_, error_code::STOPPED | error_code::BUDGET_EXCEEDED | error_code::PERSON_ASKED) => {
            RecipeStop::Stopped
        }
        _ if check => RecipeStop::CheckFailed,
        _ => RecipeStop::StepFailed,
    }
}

/// The browser door's answer as the walk reads it — an envelope like the
/// desktop's: the door answers a sentence (or a JSON object, `find`) on
/// stdout and refuses on stderr with no code of its own.
fn browser_envelope(answer: &TeamAnswer) -> Value {
    if answer.exit_code == 0 {
        let said = answer.stdout.trim();
        let result = serde_json::from_str::<Value>(said)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({ "said": said }));
        json!({ "ok": true, "result": result })
    } else {
        // One refusal is not a failed step: a press the door left to the
        // person. It says so in a fixed clause
        // (`WALK_HELD_PRESS_SAID`), and the walk reads the step as the
        // person's last step — so it goes on after that step and not from it.
        let message = answer.stderr.trim();
        let code = if message.contains(zerocode_core::computer_use::WALK_HELD_PRESS_SAID) {
            error_code::CONFIRMATION_REQUIRED
        } else {
            error_code::UNANSWERED
        };
        json!({ "ok": false, "error": { "code": code, "message": message } })
    }
}

/// A step's report when the walk refused it before sending: an envelope of
/// its own, so the report reads like any refusal's.
fn refused_report(n: usize, argv: &[String], code: &str, message: String) -> Value {
    let envelope = json!({ "ok": false, "error": { "code": code, "message": message } });
    walk_step_report(n, argv, false, Some(&envelope), "")
}

/// Why a browser act may not be sent under `print`: it aims at a host the
/// recording never saw — `goto` by the URL it goes to, the page verbs by
/// the pane's recorded page — or at a page whose host the window does not
/// know (fail closed).
fn browser_act_outside(
    print: &Fingerprint,
    argv: &[String],
    desk: &mut impl Desk,
) -> Option<String> {
    let verb = argv.first().map_or("", String::as_str);
    let host = if verb == "goto" {
        argv.get(2).and_then(|url| page_host(url))
    } else {
        host_shown(desk, argv.get(1)?)
    };
    match host {
        Some(host) if print.allows(&Target::Host(host.clone())) => None,
        Some(host) => Some(format!(
            "{verb} aims at {host}, a host the recording never saw"
        )),
        None => Some(format!(
            "{verb} aims at a page whose host the window does not know"
        )),
    }
}

/// The host of the page the pane `label` shows, by the window's own records.
fn host_shown(desk: &mut impl Desk, label: &str) -> Option<String> {
    let mut pages = desk.pages().into_iter();
    let (_, url) = pages.find(|(shown, _)| shown == label)?;
    page_host(&url)
}

/// Where a money step presses, as the person's card names it: its page's site,
/// or its app.
fn money_place(tool: RecipeTool, argv: &[String], desk: &mut impl Desk) -> Option<String> {
    match tool {
        RecipeTool::Browser => host_shown(desk, argv.get(1)?),
        _ => guarded::flag_value(argv, guarded::APP_FLAG).map(str::to_string),
    }
}

/// What the control says that a money step presses in a page: the press itself,
/// sent for its page to say what it would press and not press it
/// ([`confirm::read_at_the_gate`]). One the page could not press is no question
/// to ask. `None` for a click in an app.
fn money_press(
    line: &RecipeLine,
    argv: &[String],
    step: &mut impl FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
) -> Result<Option<String>, Gated> {
    if line.tool != RecipeTool::Browser {
        return Ok(None);
    }
    let (answer, held) = confirm::read_at_the_gate(|| step(line.tool, argv, &line.argv));
    match held {
        Some(held) => Ok(Some(held.said)),
        None => Err((
            error_code::UNANSWERED,
            format!(
                "its page did not say what this step presses — {}",
                answer.stderr.trim()
            ),
            RecipeStop::StepFailed,
        )),
    }
}

/// What the person's card says a money step presses: what its page's control
/// says (`pressed`), or the words a click in an app looks for. A control that
/// says nothing stands there as the recipe writes its step.
fn money_said(line: &RecipeLine, argv: &[String], pressed: Option<&str>) -> String {
    let mut flags = ["--text", "--label"].iter();
    pressed
        .or_else(|| flags.find_map(|flag| guarded::flag_value(argv, flag)))
        .filter(|said| !said.trim().is_empty())
        .map_or_else(|| line.argv.join(" "), str::to_string)
}

/// The app a desktop act answered from, when it is not one of the
/// recording's: read from the answer the act already gave, never a tree
/// walked again.
fn app_outside(print: &Fingerprint, result: Option<&Value>) -> Option<String> {
    Fingerprint::observe(std::slice::from_ref(result?))
        .apps
        .into_iter()
        .find(|app| !print.allows(&Target::App(app.clone())))
}

/// A rectangle `{x, y, width, height}` as `[x, y, width, height]`.
fn rect_of(frame: &Value) -> Option<[f64; 4]> {
    Some([
        frame.get("x")?.as_f64()?,
        frame.get("y")?.as_f64()?,
        frame.get("width")?.as_f64()?,
        frame.get("height")?.as_f64()?,
    ])
}

/// What an act pressed, for the report's ring (plan D11): a browser click's
/// rect in CSS pixels with the page's ratio, read from the door's sentence;
/// a mark click's rect from the mark table the answer carries, with its
/// label and number; a point press's landing box — the one the walk judges
/// the press in. Nothing is asked of the page or the tree.
fn target_of(
    tool: RecipeTool,
    argv: &[String],
    command: Option<&ComputerCommand>,
    result: Option<&Value>,
    answer: &TeamAnswer,
    landing: Option<[f64; 4]>,
) -> Option<Value> {
    match tool {
        RecipeTool::Browser => {
            if argv.first().map(String::as_str) != Some("click") {
                return None;
            }
            let (rect, dpr) = pressed_rect(&answer.stdout)?;
            Some(json!({ "space": "css", "rect": rect, "dpr": dpr, "label": argv.get(2) }))
        }
        // The emulator answers device pixels when it names a pressed rect:
        // its picture is the device, so the report rings it 1:1 (`space: px`).
        RecipeTool::Emulator => {
            let rect = result
                .and_then(|result| result.get("rect"))
                .and_then(rect_of)?;
            Some(json!({ "space": "px", "rect": rect }))
        }
        RecipeTool::Computer => {
            let command = command.filter(|command| command.method.acts())?;
            let mark = result.and_then(|result| result.get("mark"));
            let rect = mark
                .and_then(|mark| mark.get("frame"))
                .and_then(rect_of)
                .or(landing)?;
            let label = mark
                .and_then(|mark| mark.get("label"))
                .and_then(Value::as_str)
                .or_else(|| {
                    ["text", "label"]
                        .into_iter()
                        .find_map(|key| command.params.get(key).and_then(Value::as_str))
                });
            let number = mark
                .and_then(|mark| mark.get("mark"))
                .and_then(Value::as_u64);
            Some(json!({ "space": "points", "rect": rect, "label": label, "mark": number }))
        }
    }
}

/// The marks a look answered, as the report draws them: each mark's number,
/// its label and its rectangle as the look spoke it — kept from the step
/// before the act, never walked again.
fn marks_of(result: &Value) -> Option<Value> {
    let items = result.get(ITEMS_KEY)?.as_array()?;
    let marks: Vec<Value> = items
        .iter()
        .filter_map(|item| {
            Some(json!({
                "mark": item.get("mark")?.as_u64()?,
                "label": item.get("label"),
                "element_px": rect_of(item)?,
            }))
        })
        .collect();
    Some(Value::Array(marks))
}

/// A check's command line asked with `budget_ms`: a desktop check's hold
/// flag set to it (the table's flag for its verb), a browser `wait`'s
/// timeout word set to it within the door's bounds, a `find` as it is.
fn check_argv(check: &Check, budget_ms: u64) -> Vec<String> {
    let mut argv = check.argv.clone();
    match check.tool {
        RecipeTool::Computer => {
            if let Some(flag) = argv
                .first()
                .and_then(|verb| verb_method(verb))
                .and_then(hold_of)
                .and_then(|hold| hold.asked_by)
                .map(|asked_by| format!("--{}", asked_by.flag))
            {
                if let Some(at) = argv.iter().position(|word| *word == flag) {
                    argv.drain(at..(at + 2).min(argv.len()));
                }
                argv.extend([flag, budget_ms.to_string()]);
            }
            // A check frames nothing (`captures`): sent as an unframed step.
            recipe_step_argv(&argv, false)
        }
        RecipeTool::Browser => {
            if argv.first().is_some_and(|verb| verb == "wait") {
                let bounded = budget_ms.clamp(
                    agent_browser::BROWSER_WAIT_MIN_MS,
                    agent_browser::BROWSER_WAIT_MAX_MS,
                );
                argv.truncate(3);
                argv.push(bounded.to_string());
            }
            argv
        }
        // Mobile checks use the same JSON envelope as every emulator step.
        RecipeTool::Emulator => recipe_line_argv(RecipeTool::Emulator, &argv, false),
    }
}

/// What one asked check came to: a desktop check answers ok when its
/// subject is there and `timeout` when not; a browser `wait` likewise by
/// exit code and its named refusal; a `find` answers how many. Any other
/// refusal is no observation.
fn presence_of(check: &Check, answer: &TeamAnswer) -> Observed {
    let seen = |present: bool, count: Option<usize>| Observed::Seen(Presence { present, count });
    match check.tool {
        RecipeTool::Computer => {
            let envelope = answer_envelope(&answer.stdout, &answer.stderr);
            let code = envelope
                .as_ref()
                .and_then(|envelope| envelope.pointer("/error/code"))
                .and_then(Value::as_str);
            if answer.exit_code == 0
                && envelope
                    .as_ref()
                    .and_then(|envelope| envelope.get("ok"))
                    .and_then(Value::as_bool)
                    == Some(true)
            {
                seen(true, None)
            } else if code == Some(error_code::TIMEOUT) {
                seen(false, None)
            } else {
                Observed::NotEvaluable(
                    envelope
                        .as_ref()
                        .and_then(|envelope| envelope.pointer("/error/message"))
                        .and_then(Value::as_str)
                        .unwrap_or("the check answered nothing")
                        .to_string(),
                )
            }
        }
        RecipeTool::Browser => {
            let verb = check.argv.first().map_or("", String::as_str);
            let refused = answer.stderr.trim();
            match (verb, answer.exit_code == 0) {
                ("wait", true) => seen(true, None),
                ("wait", false) if refused.contains(WAIT_TIMED_OUT) => seen(false, None),
                ("find", true) => serde_json::from_str::<Value>(answer.stdout.trim())
                    .ok()
                    .and_then(|found| found.get("count")?.as_u64())
                    .and_then(|count| usize::try_from(count).ok())
                    .map_or_else(
                        || Observed::NotEvaluable("find answered no count".to_string()),
                        |count| seen(count > 0, Some(count)),
                    ),
                _ => Observed::NotEvaluable(if refused.is_empty() {
                    "the check answered nothing".to_string()
                } else {
                    refused.to_string()
                }),
            }
        }
        RecipeTool::Emulator => {
            let envelope = answer_envelope(&answer.stdout, &answer.stderr);
            let count = envelope
                .as_ref()
                .filter(|value| {
                    answer.exit_code == 0 && value.get("ok").and_then(Value::as_bool) == Some(true)
                })
                .and_then(|value| value.pointer("/result/count"))
                .and_then(Value::as_u64)
                .and_then(|count| usize::try_from(count).ok());
            count.map_or_else(
                || {
                    Observed::NotEvaluable(
                        envelope
                            .as_ref()
                            .and_then(|value| value.pointer("/error/message"))
                            .and_then(Value::as_str)
                            .unwrap_or("the mobile check answered no count")
                            .to_string(),
                    )
                },
                |count| seen(count > 0, Some(count)),
            )
        }
    }
}

/// The checks asked once each — the one walk, each line held by its door's
/// table with `budget_ms` — and what each came to. A check the walk could
/// not begin (out of time, the caller gone) is not evaluable.
fn check_walk<'c>(
    checks: impl Iterator<Item = &'c Check>,
    budget_ms: u64,
    deadline_ms: u64,
    step: &mut impl FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
    desk: &RefCell<impl Desk>,
    caller_waits: &impl Fn() -> bool,
) -> BTreeMap<usize, Observed> {
    let checks: Vec<&Check> = checks.collect();
    let mut observed = BTreeMap::new();
    let walked = walk(
        &checks,
        &WalkBudget {
            deadline_ms,
            out_of_time: RecipeStop::Budget,
            clips_waits: false,
        },
        |check: &&Check, argv| recipe_line_holds_ms(check.tool, argv),
        |_, check| Next::Run(check_argv(check, budget_ms)),
        |n, check, argv| {
            let answer =
                crate::run_evidence::observing(json!({"judgment": {"asked": false}}), || {
                    step(check.tool, argv, argv)
                });
            observed.insert(check.id, presence_of(check, &answer));
            (json!({ "n": n }), None)
        },
        caller_waits,
        || desk.borrow().elapsed_ms(),
    );
    if let Some((n, _)) = walked.halted {
        for check in &checks[n - 1..] {
            observed.entry(check.id).or_insert_with(|| {
                Observed::NotEvaluable("the run had no time left to ask".to_string())
            });
        }
    }
    observed
}

/// One check line asked once, past the walk's own two askings — the seam a
/// repeat's trigger takes (`repeat`): the same road, the same table and the
/// same reading as the baseline probe and the oracle, with `budget_ms` as
/// its wait, on the caller's clock (`desk`) against the call's deadline. A
/// trigger's look is nobody's step, so it names no evidence line.
pub fn ask(
    check: &Check,
    budget_ms: u64,
    deadline_ms: u64,
    step: &mut impl FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
    desk: &RefCell<impl Desk>,
    caller_waits: &impl Fn() -> bool,
) -> Observed {
    check_walk(
        std::iter::once(check),
        budget_ms,
        deadline_ms,
        step,
        desk,
        caller_waits,
    )
    .remove(&check.id)
    .unwrap_or_else(|| Observed::NotEvaluable("the check was not asked".to_string()))
}

/// The walk over the decided lines. Each step runs down its door's road,
/// then its landing is judged — a press by the pixels about its point, a
/// typed text by the helper's read-back. The person's pointer moving does not stop
/// a walk: they may work beside it, and the stop chord and the band are theirs.
/// Under a Flow's fingerprint (`terms.bound`) a browser act aimed
/// outside the recorded hosts is refused before it is sent, and a desktop
/// act that answered from an app outside the recording stops the walk after
/// it; each app act is sent with its picture or without by whether the
/// walk's steps are framed (`terms.framed`); and the Flow's money gate
/// (`terms.money`) stands before its money step.
fn walk_lines(
    planned: &[(RecipeLine, Plan)],
    deadline_ms: u64,
    step: &mut impl FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
    desk: &RefCell<impl Desk>,
    caller_waits: &impl Fn() -> bool,
    terms: Terms<'_>,
) -> Walked<RecipeStop> {
    let Terms {
        tabs,
        bound,
        framed,
        money: gate,
        retry,
    } = terms;
    // The marks the step before answered, for the act that follows it.
    let mut marks: Option<Value> = None;
    let elapsed = || desk.borrow().elapsed_ms();
    walk(
        planned,
        &WalkBudget {
            deadline_ms,
            out_of_time: RecipeStop::Budget,
            clips_waits: false,
        },
        |(line, _), argv| {
            // The person's card stands its whole time, or is not raised.
            let asks = line.money && gate.is_some_and(|gate| gate.asks);
            recipe_line_holds_ms(line.tool, argv) + if asks { BROWSER_ASK_MS } else { 0 }
        },
        |_, (line, plan)| match plan {
            Plan::Run(argv) => Next::Run(recipe_line_argv(line.tool, argv, framed)),
            Plan::Skip(why) => Next::Skip(why),
            Plan::Stop(kind) => Next::Halt(*kind),
        },
        |n, (line, _), argv| {
            let tool = line.tool;
            let resolved = match resolve_tabs(tabs, tool, argv, desk) {
                Ok(resolved) => resolved,
                Err(error) => {
                    return (
                        refused_report(n, argv, error.code, error.message),
                        Some(RecipeStop::StepFailed),
                    );
                }
            };
            let argv = &resolved;
            let verb = argv.first().map_or("", String::as_str);
            // A browser verb is never a desktop method, whatever it is called.
            let command = (tool == RecipeTool::Computer)
                .then(|| parse_command(argv).ok())
                .flatten();
            let method = command.as_ref().map(|command| command.method);
            let check = method.is_some_and(|method| RECIPE_CHECKS.contains(&method));
            let point = command.as_ref().and_then(named_point);
            let region = point
                .filter(|_| method == Some(ComputerMethod::MouseClick))
                .map(|(x, y)| recipe_landing_box(x, y));
            let mut phases = Phases::default();
            let finish = |mut report: Value, phases: Phases| {
                report["tool"] = json!(tool.as_str());
                report["phases"] = phases.value();
                report
            };
            if let Some(print) = bound
                && tool == RecipeTool::Browser
                && agent_browser::acts(verb)
                && let Some(why) = browser_act_outside(print, argv, &mut *desk.borrow_mut())
            {
                let report = refused_report(n, argv, error_code::FLOW_ENV_MISMATCH, why);
                return (finish(report, phases), Some(RecipeStop::StepFailed));
            }
            // The money gate (design §2–§4), at the money step alone: what it
            // spent, the person's own time aside, is the step's `gate` ms,
            // beside its four phases.
            let mut gate_ms = None;
            let mut allowed = None;
            if let Some(gate) = gate.filter(|_| line.money) {
                let gating = elapsed();
                let (passed, person_ms) =
                    gate.through(line, argv, deadline_ms, &mut *step, desk, caller_waits);
                gate_ms = Some(elapsed().saturating_sub(gating + person_ms));
                match passed {
                    Ok(said) => allowed = said,
                    Err((code, message, kind)) => {
                        let mut report = refused_report(n, argv, code, message);
                        report["gate"] = json!(gate_ms);
                        return (finish(report, phases), Some(kind));
                    }
                }
            }
            let seed = region.and_then(|region| desk.borrow_mut().picture(region));
            let acting = elapsed();
            // This token travels with the one observation the road hands to
            // the writer. A lost append loses its mapping, not the next line's.
            let evidence_id = uuid::Uuid::new_v4().to_string();
            let mut observed = json!({"judgment": {"asked": false}, "evidence_id": evidence_id});
            if !(check || tool == RecipeTool::Browser && agent_browser::is_check(verb))
                && let Some((name, cwd)) = retry
            {
                observed["retry"] = json!({"name": name, "step": line.step, "cwd": cwd});
            }
            let mut send = || step(tool, argv, &recipe_line_argv(tool, &line.argv, framed));
            let (answer, sent) = crate::run_evidence::observing(observed, || match gate_ms {
                Some(_) => confirm::past_the_gate(allowed, send),
                None => (send(), false),
            });
            phases.act = elapsed().saturating_sub(acting);
            let envelope = match tool {
                // The emulator door, asked with `--json`, answers the same
                // `{ok,result}` envelope the desktop does.
                RecipeTool::Computer | RecipeTool::Emulator => {
                    answer_envelope(&answer.stdout, &answer.stderr)
                }
                RecipeTool::Browser => Some(browser_envelope(&answer)),
            };
            let mut report = walk_step_report(
                n,
                argv,
                answer.exit_code == 0,
                envelope.as_ref(),
                &answer.stderr,
            );
            // The walk's answer is where it stopped; a step's result is the
            // lone command's to show.
            let result = report
                .as_object_mut()
                .and_then(|report| report.remove("result"));
            report["evidence_id"] = json!(evidence_id);
            if let Some(gate_ms) = gate_ms {
                report["gate"] = json!(gate_ms);
            }
            if let Some(gate) = gate.filter(|_| line.money) {
                let sent = match tool {
                    RecipeTool::Browser => sent || report["ok"] == true,
                    _ => refusal_delivery(&report) != NOT_DELIVERED,
                };
                let left = report["error"]["code"] == error_code::CONFIRMATION_REQUIRED;
                gate.spent.set(sent || left);
            }
            if check {
                report["check"] = Value::Bool(true);
            }
            if let Some(shown) = marks.take() {
                report["marks"] = shown;
            }
            marks = result.as_ref().and_then(marks_of);
            if let Some(target) = target_of(
                tool,
                argv,
                command.as_ref(),
                result.as_ref(),
                &answer,
                region,
            ) {
                report["target"] = target;
            }
            if report["ok"] != Value::Bool(true) {
                let code = report
                    .pointer("/error/code")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let kind = stop_for(tool, code, check);
                return (finish(report, phases), Some(kind));
            }
            if let Some(alias) = &line.opens_tab
                && let Err(error) = tabs.borrow_mut().opened(alias, &answer.stdout)
            {
                report["ok"] = Value::Bool(false);
                report["error"] = json!({ "code": error.code, "message": error.message });
                return (finish(report, phases), Some(RecipeStop::StepFailed));
            }
            // A desktop or emulator act that answered from an app outside the
            // recording stops the walk after it — bound act by act, the app
            // read from the answer the act already gave (D8, the same path).
            let acts_on_app = method.is_some_and(ComputerMethod::acts)
                || (tool == RecipeTool::Emulator && agent_emulator::acts(verb));
            if let Some(print) = bound
                && acts_on_app
                && let Some(app) = app_outside(print, result.as_ref())
            {
                report["error"] = json!({
                    "code": error_code::FLOW_ENV_MISMATCH,
                    "message": format!("the act answered from {app}, an app the recording never saw"),
                });
                return (finish(report, phases), Some(RecipeStop::NeedsALook));
            }
            let landed = match (seed, region) {
                // Pixels about the pressed point changed within the settle.
                (Some((before, frame)), Some(region)) => {
                    let began = elapsed();
                    let landed = look_until_settled(
                        || desk.borrow_mut().picture(region).ok_or(()),
                        |(now, _)| desk.borrow().changed(&before, now, frame),
                        || Duration::from_millis(elapsed().saturating_sub(began)),
                        |pause| desk.borrow_mut().pause(pause),
                    )
                    .ok()
                    .and_then(|(now, _)| desk.borrow().changed(&before, &now, frame));
                    phases.settle = elapsed().saturating_sub(began);
                    landed
                }
                // The helper read the field back: what it says, it saw — and
                // a field that still reads what it read before the keys is one
                // they never reached.
                _ => {
                    let began = elapsed();
                    let landed = result
                        .as_ref()
                        .and_then(|result| {
                            result
                                .get("verification")
                                .or_else(|| result.pointer("/action/verification"))
                        })
                        .cloned()
                        .and_then(|said| serde_json::from_value::<Verification>(said).ok())
                        .and_then(|said| match said {
                            Verification::Verified { .. } => Some(true),
                            Verification::Unverified { reason, .. }
                                if reason == unverified_reason::VALUE_UNCHANGED =>
                            {
                                Some(false)
                            }
                            Verification::Unverified { .. } => None,
                        });
                    phases.verify = elapsed().saturating_sub(began);
                    landed
                }
            };
            report["landed"] = landed.map_or(Value::Null, Value::Bool);
            (
                finish(report, phases),
                (landed == Some(false)).then_some(RecipeStop::NothingChanged),
            )
        },
        caller_waits,
        elapsed,
    )
}

/// The walk's answer: every step it ran or skipped (by its position and the
/// number a person reads), where it stopped and why, and the step to run
/// again from.
fn report(
    command: &ComputerCommand,
    file: &str,
    lines: &[RecipeLine],
    start: usize,
    decided: &zerocode_core::computer_recipe::Preflight,
    walked: &Walked<RecipeStop>,
    deadline_ms: u64,
) -> Value {
    let line_of = |n: usize| decided.planned.get(n - 1).map(|(line, _)| line);
    let steps: Vec<Value> = walked
        .reports
        .iter()
        .map(|report| {
            let mut report = report.clone();
            if let Some(line) = report["n"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .and_then(line_of)
            {
                report["step"] = json!(line.step);
                report["shown"] = json!(line.shown);
                report["tool"] = json!(line.tool.as_str());
            }
            if let Some(object) = report.as_object_mut() {
                object.remove("n");
            }
            report
        })
        .collect();
    let (stopped_at, stop) = match &walked.halted {
        Some((n, kind)) => {
            let line = line_of(*n);
            let error = walked
                .reports
                .iter()
                .find(|report| report["n"] == json!(n))
                .and_then(|report| report.get("error"))
                .cloned();
            let code = error.as_ref().and_then(|error| error.get("code")).cloned();
            let advice = match code.as_ref().and_then(Value::as_str) {
                Some(error_code::FLOW_TXN_SEEN) => MONEY_SPENT,
                Some(error_code::CONFIRMATION_REFUSED | error_code::CONFIRMATION_TIMEOUT)
                    if line.is_some_and(|line| line.money) =>
                {
                    MONEY_NOT_ALLOWED
                }
                _ => kind.advice(),
            };
            (
                line.map(|line| line.step),
                Some(json!({
                    "kind": kind.as_str(),
                    "shown": line.map(|line| line.shown),
                    "code": code,
                    "message": error.as_ref().and_then(|error| error.get("message")).cloned(),
                    "advice": advice,
                })),
            )
        }
        None => (None, None),
    };
    let next = match (&walked.halted, stopped_at) {
        (Some((_, kind)), Some(at)) => {
            let again = stop
                .as_ref()
                .is_some_and(|stop| stop["advice"] == MONEY_NOT_ALLOWED);
            let next = at + usize::from(kind.resumes_after() && !again);
            (next <= lines.len()).then_some(next)
        }
        _ => None,
    };
    json!({
        "name": command.params.get("name").cloned().unwrap_or(Value::Null),
        "file": file,
        "steps": lines.len(),
        "start": start,
        "ran": steps,
        "done": walked.finished(),
        "complete": walked.finished() && requested_start(command) == 1
            && command.params.get("end").and_then(Value::as_u64)
                .is_none_or(|end| usize::try_from(end).ok() == Some(lines.len())),
        "stoppedAt": stopped_at,
        "stop": stop,
        "next": next,
        "elapsedMs": walked.elapsed_ms,
        "budgetMs": walk_budget_ms(deadline_ms),
        "unusedParams": decided.unused,
        "laterParams": decided.later,
    })
}

/// The report as a person reads it in a terminal.
#[must_use]
pub fn text(report: &Value) -> String {
    let mut out: Vec<String> = report["ran"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|step| {
            let (at, verb) = (&step["shown"], step["verb"].as_str().unwrap_or_default());
            match step.get("skipped").and_then(Value::as_str) {
                Some(why) => format!("{at}. skipped ({why})"),
                None if step["ok"] == Value::Bool(true) => {
                    format!("{at}. {verb} ok {} ms", step["ms"])
                }
                None => format!(
                    "{at}. {verb} refused {}",
                    step.pointer("/error/code")
                        .and_then(Value::as_str)
                        .unwrap_or(error_code::UNANSWERED)
                ),
            }
        })
        .collect();
    if let Some((pass, reason)) = verdict_of(report) {
        out.push(format!(
            "flow verdict: {}{}",
            if pass { "pass" } else { "fail" },
            reason.map(|why| format!(" — {why}")).unwrap_or_default()
        ));
    }
    if let Some(money) = report["money"].as_object() {
        out.push(format!(
            "money: transaction {} {} (ledger {}){}",
            money["txn"].as_str().unwrap_or_default(),
            money["state"].as_str().unwrap_or_default(),
            money["ledger"].as_str().unwrap_or_default(),
            money
                .get("next")
                .and_then(Value::as_str)
                .map(|next| format!(" — {next}"))
                .unwrap_or_default()
        ));
    }
    match report["stop"].as_object() {
        Some(stop) => out.push(format!(
            "stopped at step {}: {}{} — {} (next: {})",
            report["stoppedAt"],
            stop["kind"].as_str().unwrap_or_default(),
            stop["message"]
                .as_str()
                .map(|said| format!(" — {said}"))
                .unwrap_or_default(),
            stop["advice"].as_str().unwrap_or_default(),
            report["next"]
        )),
        None => out.push(format!(
            "done: {} steps in {} ms",
            report["steps"], report["elapsedMs"]
        )),
    }
    out.join("\n")
}

/// The fake desk the walk's tests read, and the documents they walk —
/// shared with the recipes' tests, which replay a saved document through
/// the same walk.
#[cfg(test)]
pub(crate) mod bench {
    use super::*;
    use std::cell::{Cell, RefCell};
    use zerocode_core::computer_flow::FlowSpec;
    use zerocode_core::computer_recipe::{RECIPE_HEADING_STEPS, RecipeTool};
    use zerocode_core::computer_use::COMPUTER_USE_DEADLINE_SECONDS;

    pub(crate) const DEADLINE: u64 = COMPUTER_USE_DEADLINE_SECONDS * 1_000;
    /// The fake clock's epoch: what `now_epoch_ms` answers at clock zero.
    const EPOCH_MS: i64 = 1_000;

    /// A desk that answers what the test says, and counts what was asked. The
    /// pages are the window's browser panes as the test sets them.
    pub(crate) struct FakeDesk<'a> {
        pub(crate) picture: bool,
        pub(crate) changed: Option<bool>,
        pub(crate) clock: &'a Cell<u64>,
        pub(crate) pictures: &'a Cell<usize>,
        pub(crate) regions: &'a RefCell<Vec<[f64; 4]>>,
        pub(crate) pages: &'a RefCell<Vec<(String, String)>>,
        pub(crate) person: &'a Person,
    }

    /// The person at the bench: the cards they were shown, each with what its
    /// control says, what they answer to each and how long they take.
    pub(crate) struct Person {
        pub(crate) cards: RefCell<Vec<(String, String)>>,
        pub(crate) answer: Cell<Option<Decision>>,
        pub(crate) thinks_ms: Cell<u64>,
    }

    impl Desk for FakeDesk<'_> {
        fn picture(&mut self, region: [f64; 4]) -> Option<(Vec<u8>, ShotFrame)> {
            self.pictures.set(self.pictures.get() + 1);
            self.regions.borrow_mut().push(region);
            self.picture.then(|| (vec![0], ShotFrame::UNIT))
        }
        fn changed(&self, _: &[u8], _: &[u8], _: ShotFrame) -> Option<bool> {
            self.changed
        }
        fn elapsed_ms(&self) -> u64 {
            self.clock.get()
        }
        fn now_epoch_ms(&self) -> i64 {
            EPOCH_MS + i64::try_from(self.clock.get()).unwrap_or(i64::MAX)
        }
        fn pause(&mut self, pause: Duration) {
            self.clock
                .set(self.clock.get() + u64::try_from(pause.as_millis()).unwrap());
        }
        fn pages(&mut self) -> Vec<(String, String)> {
            self.pages.borrow().clone()
        }
        fn allows(&mut self, said: &str, card: &str) -> Option<Decision> {
            let shown = (said.to_string(), card.to_string());
            self.person.cards.borrow_mut().push(shown);
            self.pause(Duration::from_millis(self.person.thinks_ms.get()));
            self.person.answer.get()
        }
    }

    pub(crate) struct Bench {
        pub(crate) clock: Cell<u64>,
        pub(crate) pictures: Cell<usize>,
        pub(crate) regions: RefCell<Vec<[f64; 4]>>,
        pub(crate) pages: RefCell<Vec<(String, String)>>,
        pub(crate) person: Person,
    }

    impl Bench {
        pub(crate) fn new() -> Self {
            Self {
                clock: Cell::new(0),
                pictures: Cell::new(0),
                regions: RefCell::new(Vec::new()),
                pages: RefCell::new(Vec::new()),
                person: Person {
                    cards: RefCell::new(Vec::new()),
                    answer: Cell::new(Some(Decision::Refused)),
                    thinks_ms: Cell::new(0),
                },
            }
        }
        /// The person says yes to a money step's card.
        pub(crate) fn allowing(self) -> Self {
            self.person.answer.set(Some(Decision::Allowed));
            self
        }
        /// The browser panes the window shows, `(label, url)`.
        pub(crate) fn showing(self, pages: &[(&str, &str)]) -> Self {
            self.show(pages);
            self
        }
        pub(crate) fn show(&self, pages: &[(&str, &str)]) {
            *self.pages.borrow_mut() = pages
                .iter()
                .map(|(label, url)| ((*label).to_string(), (*url).to_string()))
                .collect();
        }
        pub(crate) fn desk(&self, picture: bool, changed: Option<bool>) -> FakeDesk<'_> {
            FakeDesk {
                picture,
                changed,
                clock: &self.clock,
                pictures: &self.pictures,
                regions: &self.regions,
                pages: &self.pages,
                person: &self.person,
            }
        }
    }

    /// A recipe of desktop lines.
    pub(crate) fn doc(lines: &[&str]) -> String {
        let lines: Vec<(RecipeTool, &str)> = lines
            .iter()
            .map(|line| (RecipeTool::Computer, *line))
            .collect();
        mixed_doc(&lines)
    }

    /// A recipe whose lines name their door.
    pub(crate) fn mixed_doc(lines: &[(RecipeTool, &str)]) -> String {
        let steps: String = lines
            .iter()
            .enumerate()
            .map(|(at, (tool, line))| format!("{}. `{} {line}`\n", at + 1, tool.command_word()))
            .collect();
        format!("# Test\n\n{RECIPE_HEADING_STEPS}\n\n{steps}")
    }

    /// A Flow: the recipe's lines and the two sections its spec writes.
    pub(crate) fn flow_doc(lines: &[(RecipeTool, &str)], spec: &FlowSpec) -> String {
        format!("{}\n{}", mixed_doc(lines), spec.written())
    }

    pub(crate) fn command(extra: &[&str]) -> ComputerCommand {
        let mut argv = vec!["recipe-run".to_string(), "--name".into(), "test".into()];
        argv.extend(extra.iter().map(|word| (*word).to_string()));
        parse_command(&argv).expect("a recipe run")
    }

    /// The walk of `text` from `command`, with no evidence folder.
    pub(crate) fn walk_of<'a>(command: &'a ComputerCommand, text: &'a str) -> Run<'a> {
        Run {
            command,
            resume_from: None,
            file: "f.md",
            text,
            deadline_ms: DEADLINE,
            cwd: None,
            evidence_dir: None,
        }
    }

    pub(crate) fn said(result: &Value) -> zerocode_hookd::TeamAnswer {
        zerocode_hookd::TeamAnswer {
            stdout: format!("{}\n", json!({ "ok": true, "result": result })),
            stderr: String::new(),
            exit_code: 0,
        }
    }

    pub(crate) fn ok() -> zerocode_hookd::TeamAnswer {
        said(&json!({}))
    }

    pub(crate) fn refused(code: &str) -> zerocode_hookd::TeamAnswer {
        zerocode_hookd::TeamAnswer {
            stdout: String::new(),
            stderr: format!(
                "{}\n",
                json!({ "ok": false, "error": { "code": code, "message": "no" } })
            ),
            exit_code: 1,
        }
    }

    /// The browser door's answer: a sentence, no envelope.
    pub(crate) fn browser_said(text: &str) -> zerocode_hookd::TeamAnswer {
        zerocode_hookd::TeamAnswer {
            stdout: format!("{text}\n"),
            stderr: String::new(),
            exit_code: 0,
        }
    }

    pub(crate) fn browser_refused(why: &str) -> zerocode_hookd::TeamAnswer {
        zerocode_hookd::TeamAnswer {
            stdout: String::new(),
            stderr: format!("zerocode-browser: {why}\n"),
            exit_code: 1,
        }
    }

    pub(crate) fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| (*word).to_string()).collect()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_secret_recipe_stops_for_the_person_and_keeps_its_opened_tab_for_resume() {
        use super::bench::{Bench, browser_said, command, walk_of};
        let text = "## Steps\n1. `zerocode-browser open https://example.test/login` — opens $tab\n2. `zerocode-browser type $tab #code --value $secret_code`\n3. `zerocode-browser click $tab #continue`\n";
        let bench = Bench::new();
        let mut calls = Vec::new();
        let report = super::run(
            &walk_of(&command(&[]), text),
            |_, argv, _| {
                calls.push(argv[0].clone());
                bench.show(&[("browser-901", "https://example.test/login")]);
                browser_said(&crate::cmd::browser::open_answer("browser-901", true))
            },
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .unwrap();
        assert_eq!(calls, ["open"]);
        assert_eq!(report["stop"]["kind"], "persons_turn");
        assert_eq!(report["browserTabs"]["$tab"], "browser-901");
        let missing = "## Steps\n1. `zerocode-browser type $tab #code --value $secret_code`\n";
        calls.clear();
        let report = super::run(
            &walk_of(&command(&["--tab", "browser-901"]), missing),
            |_, argv, _| {
                calls.push(argv[0].clone());
                browser_said("unexpected")
            },
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .unwrap();
        assert!(calls.is_empty());
        assert_eq!(report["stop"]["kind"], "persons_turn");
    }
    #[test]
    fn a_saved_upload_file_is_given_by_params_or_the_walk_stops_for_the_person() {
        use super::bench::{Bench, browser_said, command, walk_of};
        let text = "## Steps\n1. `zerocode-browser upload browser-901 #receipt $file_1`\n2. `zerocode-browser click browser-901 #done`\n";
        let bench = Bench::new();
        bench.show(&[("browser-901", "https://example.test/form")]);
        let calls = std::cell::RefCell::new(Vec::<Vec<String>>::new());
        let run = |given: &[&str]| {
            calls.borrow_mut().clear();
            super::run(
                &walk_of(&command(given), text),
                |_, argv, _| {
                    calls.borrow_mut().push(argv.to_vec());
                    browser_said("{}")
                },
                |_, _, _| {},
                |_| {},
                bench.desk(false, None),
                || true,
            )
            .unwrap()
        };
        // No value: the person's turn, and no path is guessed.
        let report = run(&[]);
        assert_eq!(report["stop"]["kind"], "persons_turn");
        assert!(calls.borrow().is_empty());
        let report = run(&["--params", r#"{"file_1":""}"#]);
        assert_eq!(report["stop"]["kind"], "persons_turn");
        assert!(calls.borrow().is_empty());
        // Given: the walk uploads that file and goes on.
        let report = run(&[
            "--params",
            r#"{"file_1":"/Users/dev/Documents/receipt.pdf"}"#,
        ]);
        assert_eq!(report["done"], true, "{report}");
        let calls = calls.borrow();
        let upload = calls
            .iter()
            .find(|argv| argv[0] == "upload")
            .expect("the upload ran");
        assert_eq!(
            upload[..4],
            [
                "upload",
                "browser-901",
                "#receipt",
                "/Users/dev/Documents/receipt.pdf"
            ]
        );
    }

    #[test]
    fn a_recipe_refreshes_a_form_after_a_press_and_refuses_input_when_that_read_fails() {
        use super::bench::{browser_refused, browser_said, words};
        let calls = std::cell::RefCell::new(Vec::new());
        let mut wrapped = super::observed_browser_steps(|_, argv, _| {
            calls.borrow_mut().push(argv.to_vec());
            browser_said(r#"{"workspaceRevision":7}"#)
        });
        for argv in [
            words(&["fields", "browser-1"]),
            words(&["fill", "browser-1", "{}"]),
            words(&["click", "browser-1", "#next"]),
            words(&["upload", "browser-1", "#file", "/tmp/receipt.txt"]),
        ] {
            assert_eq!(wrapped(RecipeTool::Browser, &argv, &argv).exit_code, 0);
        }
        let verbs: Vec<_> = calls.borrow().iter().map(|argv| argv[0].clone()).collect();
        assert_eq!(verbs, ["fields", "fill", "click", "fields", "upload"]);
        assert!(
            calls.borrow()[4]
                .windows(2)
                .any(|pair| pair == ["--workspace-revision", "7"])
        );
        let denied = std::cell::RefCell::new(Vec::new());
        let mut wrapped = super::observed_browser_steps(|_, argv, _| {
            denied.borrow_mut().push(argv[0].clone());
            browser_refused("workspace_person_controlled")
        });
        let fill = words(&["fill", "browser-2", "{}"]);
        assert_eq!(wrapped(RecipeTool::Browser, &fill, &fill).exit_code, 1);
        assert_eq!(*denied.borrow(), ["fields"]);
    }
    #[test]
    fn browser_tab_alias_external_requires_a_fresh_owned_read_and_never_guesses() {
        use super::bench::{Bench, browser_refused, command, walk_of};
        let text = "## Steps\n1. `zerocode-browser click $tab #continue`\n";
        let mut calls = Vec::new();
        let bench = Bench::new().showing(&[("browser-9", "https://example.test")]);
        let missing = super::run(
            &walk_of(&command(&[]), text),
            |_, argv, _| {
                calls.push(argv.to_vec());
                browser_refused("unexpected")
            },
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .unwrap_err();
        assert_eq!(missing.code, "recipe_tab_required");
        assert!(calls.is_empty());
        let report = super::run(
            &walk_of(&command(&["--tab", "browser-9"]), text),
            |_, argv, _| {
                calls.push(argv.to_vec());
                browser_refused("workspace_person_controlled")
            },
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .unwrap();
        assert_eq!(
            calls,
            vec![vec!["read".to_string(), "browser-9".to_string()]],
            "no click after a refused look"
        );
        assert_eq!(report["done"], false);
        calls.clear();
        let report = super::run(
            &walk_of(&command(&["--tab", "browser-8"]), text),
            |_, argv, _| {
                calls.push(argv.to_vec());
                browser_refused("unexpected")
            },
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .unwrap();
        assert_eq!(report["stop"]["code"], "recipe_tab_closed");
        assert!(calls.is_empty(), "a different tab was never tried");
    }
    #[test]
    fn browser_tab_alias_uses_this_runs_opened_tab() {
        use super::bench::{Bench, browser_refused, browser_said, command, walk_of};
        let text = "# Tabs\n\n## Steps\n\n1. `zerocode-browser open https://example.test/work` — opens $tab\n2. `zerocode-browser wait $tab #ready`\n";
        let bench = Bench::new().showing(&[("browser-42", "https://example.test/work")]);
        let mut targets = Vec::new();
        let report = super::run(
            &walk_of(&command(&[]), text),
            |_, argv, _| {
                if argv[0] == "open" {
                    browser_said(&crate::cmd::browser::open_answer("browser-42", true))
                } else {
                    targets.push(argv[1].clone());
                    if argv[1] == "browser-42" {
                        browser_said("ready")
                    } else {
                        browser_refused("closed tab")
                    }
                }
            },
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .unwrap();
        assert_eq!(report["done"], true, "{report}");
        assert_eq!(targets, ["browser-42"]);
        assert_eq!(report["browserTabs"]["$tab"], "browser-42");
    }

    use super::bench::*;
    use super::*;
    use crate::computer_use::confirm::Asking;
    use crate::computer_use::guarded::{LEDGER_EXTENSION, Line, State};
    use std::cell::Cell;
    use std::collections::{BTreeMap, BTreeSet};
    use zerocode_core::computer_flow::{
        Check, CheckKind, EvidenceLevel, Fingerprint, FlowSpec, Money, Policy,
    };
    use zerocode_core::computer_recipe::{
        RECIPE_HEADING_STEPS, RECIPE_MARK_MONEY, RECIPE_MARK_SEPARATOR, RecipeTool,
    };
    use zerocode_core::computer_use::{
        COMPUTER_USE_PROTOCOL_VERSION, FLOW_BASELINE_PROBE_MS, FLOW_VERIFY_MS,
        WALK_HELD_PRESS_SAID, WALKED_STEP_FLAGS, WALKED_STEP_UNFRAMED_FLAGS, parsed_deadline_ms,
    };

    #[test]
    fn a_recipe_uses_this_runs_observation_instead_of_the_recorded_revision() {
        let bench = Bench::new();
        let text = mixed_doc(&[
            (RecipeTool::Browser, "marks browser-1 --json"),
            (
                RecipeTool::Browser,
                "click browser-1 #submit --workspace-revision 3",
            ),
        ]);
        let mut sent = Vec::new();
        let result = run_lines(
            &command(&[]),
            ("f.md", &text),
            DEADLINE,
            |argv, _| {
                sent.push(argv.to_vec());
                if argv[0] == "marks" {
                    TeamAnswer {
                        stdout: "{\"items\":[],\"workspaceRevision\":7}\n".into(),
                        stderr: String::new(),
                        exit_code: 0,
                    }
                } else {
                    ok()
                }
            },
            |_, _, _| {},
            bench.desk(false, None),
            || true,
        );
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(sent.len(), 2);
        assert!(
            sent[1]
                .windows(2)
                .any(|words| words == ["--workspace-revision", "7"])
        );
        assert!(
            !sent[1]
                .windows(2)
                .any(|words| words == ["--workspace-revision", "3"])
        );
    }

    /// The walk as the older tests call it: desktop lines, one road, no
    /// evidence folder, no Flow.
    fn run_lines(
        command: &ComputerCommand,
        (file, text): (&str, &str),
        deadline_ms: u64,
        mut step: impl FnMut(&[String], &[String]) -> zerocode_hookd::TeamAnswer,
        leave: impl FnOnce(&[String], &[String], &zerocode_hookd::TeamAnswer),
        desk: impl Desk,
        caller_waits: impl Fn() -> bool,
    ) -> Result<Value, Refused> {
        run(
            &Run {
                command,
                resume_from: None,
                file,
                text,
                deadline_ms,
                cwd: None,
                evidence_dir: None,
            },
            |_, argv, logged| step(argv, logged),
            leave,
            |_| {},
            desk,
            caller_waits,
        )
    }

    /// The hermetic half of the exit number: an N-step recipe with no stop is
    /// one call, each step down the runner once, filled and answering an
    /// envelope — one report — and each logged in the recipe's own words.
    #[test]
    fn a_recipe_walks_every_step_through_the_one_runner_in_one_call() {
        let bench = Bench::new();
        let text = doc(&[
            "activate --app TextEdit",
            "key --key cmd+n",
            "type --text {{text-3}}",
            "wait-for --app TextEdit --text {{text-3}} --timeout-ms 2000",
            "key --key cmd+a",
            "type --text {{text-6}}",
            "key --key cmd+s",
            "wait --ms 10",
        ]);
        let mut ran: Vec<Vec<String>> = Vec::new();
        let mut logged: Vec<Vec<String>> = Vec::new();
        let report = run_lines(
            &command(&["--params", r#"{"text-3":"hello","text-6":"bye"}"#]),
            ("f.md", &text),
            DEADLINE,
            |argv, line| {
                ran.push(argv.to_vec());
                logged.push(line.to_vec());
                if argv[0] == "type-text" {
                    said(&json!({ "verification": { "state": "verified", "property": "value" } }))
                } else {
                    ok()
                }
            },
            |_, _, _| {},
            bench.desk(true, Some(true)),
            || true,
        )
        .expect("walked");
        assert_eq!(ran.len(), 8, "every step, once");
        assert!(
            ran.iter()
                .all(|argv| argv.last().is_some_and(|word| word == "--json"))
        );
        // The keys go to the app the recipe brought up, not to the focus (t-89036).
        assert_eq!(
            ran[2][..5],
            ["type-text", "--app", "TextEdit", "--text", "hello"]
        );
        assert_eq!(ran[1][..3], ["press-key", "--app", "TextEdit"]);
        assert_eq!(
            ran[3][4], "hello",
            "a check looks for the value it was given"
        );
        assert_eq!(
            (logged[2][2].as_str(), logged[3][4].as_str()),
            ("{{text-3}}", "{{text-3}}"),
            "the log keeps the recipe's words, never a value it was given"
        );
        assert_eq!(
            (report["done"].clone(), report["next"].clone()),
            (json!(true), Value::Null)
        );
        assert_eq!(report["ran"].as_array().map(Vec::len), Some(8));
        assert_eq!(
            report["ran"][2]["landed"], true,
            "a typed text read back from its field"
        );
        assert_eq!(
            bench.pictures.get(),
            0,
            "a typed text is not looked for in pixels"
        );
        assert_eq!(report["ran"][3]["check"], true);
        assert!(
            report["ran"][0].get("result").is_none(),
            "a step's result is the lone command's"
        );
        assert!(text_mentions(&report, "done: 8 steps"));
    }

    fn text_mentions(report: &Value, words: &str) -> bool {
        text(report).contains(words)
    }

    #[test]
    fn a_recipe_stops_before_the_persons_turn_and_resumes_after_it() {
        let bench = Bench::new();
        let text = doc(&[
            "key --key tab",
            "key --key tab",
            "handoff --reason 2FA",
            "type --text {{code}}",
        ]);
        let mut ran = 0;
        let report = run_lines(
            &command(&[]),
            ("f.md", &text),
            DEADLINE,
            |_, _| {
                ran += 1;
                ok()
            },
            |_, _, _| {},
            bench.desk(false, None),
            || true,
        )
        .expect("walked up to the person's turn, though a later value is missing");
        assert_eq!(ran, 2, "the runner never sees the handoff");
        assert_eq!(report["stoppedAt"], 3);
        assert_eq!(report["stop"]["kind"], "persons_turn");
        assert_eq!(report["next"], 4);
        assert_eq!(report["laterParams"], json!(["code"]));
        let mut typed = Vec::new();
        let resumed = run_lines(
            &command(&["--start", "4", "--params", r#"{"code":"123456"}"#]),
            ("f.md", &text),
            DEADLINE,
            |argv, _| {
                typed.push(argv[2].clone());
                ok()
            },
            |_, _, _| {},
            bench.desk(false, None),
            || true,
        )
        .expect("resumed");
        assert_eq!(typed, ["123456"]);
        assert_eq!(resumed["done"], true);
    }

    /// A walk that stops at the person's step leaves that line — the person
    /// may do it by hand, and a recipe saved from the log keeps it; a stop for
    /// a fresh look leaves nothing (the look's own command will).
    #[test]
    fn a_walk_stopped_at_the_persons_step_leaves_that_line() {
        for (line, left) in [
            ("handoff --reason 2FA", Some("persons_turn")),
            (
                "mouse-click --x 1 --y 1 --confirming payment",
                Some("persons_last_step"),
            ),
            ("click --app X --element-index 3", None),
        ] {
            let bench = Bench::new();
            let mut seen = Vec::new();
            run_lines(
                &command(&[]),
                ("f.md", &doc(&["key --key tab", line])),
                DEADLINE,
                |_, _| ok(),
                |argv, logged, answer| {
                    assert_eq!(argv, logged, "the line as the recipe says it");
                    let said = zerocode_core::computer_use_protocol::answer_envelope(
                        &answer.stdout,
                        &answer.stderr,
                    )
                    .expect("an envelope");
                    assert_eq!(said["error"]["code"], error_code::RECIPE_STOPPED);
                    seen.push((argv[0].clone(), said["error"]["message"].clone()));
                },
                bench.desk(false, None),
                || true,
            )
            .expect("walked");
            assert_eq!(
                seen.first().and_then(|(_, kind)| kind.as_str()),
                left,
                "{line}"
            );
            assert!(seen.len() <= 1);
        }
    }

    #[test]
    fn a_failed_check_a_refused_step_and_a_held_press_stop_the_walk_at_once() {
        for (code, line, kind, next) in [
            (
                "timeout",
                "wait-for --app X --text Done --timeout-ms 100",
                "check_failed",
                2,
            ),
            (
                "element_not_found",
                "click --app X --x 1 --y 1",
                "step_failed",
                2,
            ),
            (
                "confirmation_required",
                "mouse-click --x 1 --y 1",
                "persons_last_step",
                3,
            ),
            ("secure_input", "type --text hunter2", "persons_turn", 3),
            ("stopped", "key --key a", "stopped", 2),
            ("budget_exceeded", "key --key a", "stopped", 2),
            ("person_asked", "key --key a", "stopped", 2),
        ] {
            let bench = Bench::new();
            let text = doc(&["key --key tab", line, "key --key tab"]);
            let mut ran = 0;
            let report = run_lines(
                &command(&[]),
                ("f.md", &text),
                DEADLINE,
                |argv, _| {
                    ran += 1;
                    if argv[0] == "key" && argv[2] == "tab" {
                        ok()
                    } else {
                        refused(code)
                    }
                },
                |_, _, _| {},
                bench.desk(false, None),
                || true,
            )
            .expect("walked");
            assert_eq!(ran, 2, "{code}: no step after the stop runs");
            assert_eq!(report["stop"]["kind"], kind, "{code}");
            assert_eq!(report["stop"]["code"], code);
            assert_eq!(report["next"], next, "{code}");
        }
    }

    /// A browser press the door left to the person — the walk reached a
    /// control that says it pays — stops the walk as the
    /// person's last step, and the walk goes on AFTER it, as after a desktop
    /// press handed back. Read as any refused step, `next` named the held
    /// step itself, and running again from it pressed the payment with no
    /// guard on (the independent check t-105889, B1). Any other refusal of
    /// the door is still a failed step, to be run again.
    #[test]
    fn a_browser_press_left_to_the_person_is_the_persons_last_step() {
        use super::bench::{browser_refused, browser_said, mixed_doc};
        let held = crate::cmd::browser::page_failure(&json!({
            "ok": false, "code": crate::cmd::browser::HELD_PRESS, "kind": "payment", "said": "지금 결제하기",
        }));
        for (why, kind, code, next) in [
            (
                held.as_str(),
                "persons_last_step",
                error_code::CONFIRMATION_REQUIRED,
                3,
            ),
            (
                "셀렉터와 맞는 요소가 없습니다",
                "step_failed",
                error_code::UNANSWERED,
                2,
            ),
        ] {
            let bench = Bench::new().showing(&[("browser-1", "https://example.test")]);
            let text = mixed_doc(&[
                (RecipeTool::Computer, "key --key tab"),
                (RecipeTool::Browser, "click browser-1 #pay"),
                (RecipeTool::Computer, "key --key tab"),
            ]);
            let mut clicks = 0;
            let report = run_lines(
                &command(&[]),
                ("f.md", &text),
                DEADLINE,
                |argv, _| match argv[0].as_str() {
                    "key" => ok(),
                    "click" => {
                        clicks += 1;
                        browser_refused(why)
                    }
                    _ => browser_said("ok"),
                },
                |_, _, _| {},
                bench.desk(false, None),
                || true,
            )
            .expect("walked");
            assert_eq!(clicks, 1, "{kind}: the press is asked for once");
            assert_eq!(report["stop"]["kind"], kind);
            assert_eq!(report["stop"]["code"], code, "{kind}");
            assert_eq!(report["next"], next, "{kind}");
        }
    }

    /// An ok answer is not a finished step: a program the table stopped, or
    /// an app that showed no window, stops the walk where it happened.
    #[test]
    fn a_step_whose_work_did_not_happen_stops_the_walk() {
        for (line, result) in [
            (
                "run --program /bin/sh --timeout-ms 100",
                json!({ "spawned": true, "exitCode": null, "timedOut": true }),
            ),
            ("launch --app Mail", json!({ "ready": false, "windows": 0 })),
            ("quit --app TextEdit", json!({ "terminated": false })),
        ] {
            let bench = Bench::new();
            let mut ran = 0;
            let report = run_lines(
                &command(&[]),
                ("f.md", &doc(&[line, "type --text hi"])),
                DEADLINE,
                |_, _| {
                    ran += 1;
                    said(&result)
                },
                |_, _, _| {},
                bench.desk(false, None),
                || true,
            )
            .expect("walked");
            assert_eq!(ran, 1, "{line}: the next step never runs on it");
            assert_eq!(report["stop"]["kind"], "step_failed", "{line}");
            assert_eq!(report["stop"]["code"], error_code::UNFINISHED, "{line}");
            assert_eq!(report["next"], 1, "{line}");
        }
    }

    #[test]
    fn an_act_that_changed_nothing_about_its_point_stops_the_walk_and_an_unseen_screen_does_not() {
        let bench = Bench::new();
        let text = doc(&["mouse-click --x 5 --y 5", "key --key tab"]);
        let report = run_lines(
            &command(&[]),
            ("f.md", &text),
            DEADLINE,
            |_, _| ok(),
            |_, _, _| {},
            bench.desk(true, Some(false)),
            || true,
        )
        .expect("walked");
        assert_eq!(report["stop"]["kind"], "nothing_changed");
        assert_eq!(
            report["next"], 2,
            "the click ran: fix it by hand, then go on"
        );
        assert!(
            bench.pictures.get() > 2,
            "a mark is looked for until the settle: {}",
            bench.pictures.get()
        );
        assert!(
            bench
                .regions
                .borrow()
                .iter()
                .all(|region| *region == recipe_landing_box(5.0, 5.0)),
            "only the box about the pressed point is looked at"
        );

        let bench = Bench::new();
        let report = run_lines(
            &command(&[]),
            ("f.md", &doc(&["key --key tab", "key --key tab"])),
            DEADLINE,
            |_, _| ok(),
            |_, _, _| {},
            bench.desk(true, Some(false)),
            || true,
        )
        .expect("walked");
        assert_eq!(bench.pictures.get(), 0, "a key's effect is not looked for");
        assert_eq!(report["done"], true);

        let bench = Bench::new();
        let report = run_lines(
            &command(&[]),
            ("f.md", &text),
            DEADLINE,
            |_, _| ok(),
            |_, _, _| {},
            bench.desk(false, None),
            || true,
        )
        .expect("walked");
        assert_eq!(
            report["done"], true,
            "a screen the walk cannot see does not stop it"
        );
        assert_eq!(report["ran"][0]["landed"], Value::Null);
    }

    /// A typed text the field still does not show — the keys never reached
    /// it — stops the walk after the typing, as a press that changed nothing
    /// does; a read-back the helper could not make does not.
    #[test]
    fn a_typed_text_the_field_never_showed_stops_the_walk() {
        for (reason, kind) in [
            ("value_unchanged", json!("nothing_changed")),
            ("readback_unsupported", Value::Null),
        ] {
            let bench = Bench::new();
            let report = run_lines(
                &command(&[]),
                ("f.md", &doc(&["type --text hi", "key --key return"])),
                DEADLINE,
                |argv, _| {
                    if argv[0] == "type" {
                        said(
                            &json!({ "verification": { "state": "unverified", "reason": reason } }),
                        )
                    } else {
                        ok()
                    }
                },
                |_, _, _| {},
                bench.desk(false, None),
                || true,
            )
            .expect("walked");
            assert_eq!(report["stop"]["kind"].clone(), kind, "{reason}");
        }
    }

    #[test]
    fn isolated_steps_continue_while_the_person_moves_the_desktop_pointer() {
        let cases = [
            vec![
                (
                    RecipeTool::Computer,
                    "click --app Fixture --x 20 --y 30 --background",
                ),
                (
                    RecipeTool::Computer,
                    "type-text --app Fixture --text hello --background",
                ),
                (
                    RecipeTool::Computer,
                    "press-key --app Fixture --key left --background",
                ),
            ],
            vec![
                (RecipeTool::Browser, "click page #first"),
                (RecipeTool::Browser, "click page #second"),
            ],
            vec![
                (
                    RecipeTool::Emulator,
                    "tap --platform android --device phone --x 0.5 --y 0.5",
                ),
                (
                    RecipeTool::Emulator,
                    "tap --platform android --device phone --x 0.2 --y 0.2",
                ),
            ],
            vec![
                (RecipeTool::Browser, "click page #first"),
                (
                    RecipeTool::Computer,
                    "click --app Fixture --x 20 --y 30 --background",
                ),
                (
                    RecipeTool::Emulator,
                    "tap --platform android --device phone --x 0.5 --y 0.5",
                ),
            ],
        ];
        for lines in cases {
            let bench = Bench::new();
            let text = mixed_doc(&lines);
            let given = command(&[]);
            let mut sent = 0;
            let report = run(
                &walk_of(&given, &text),
                |tool, _, _| {
                    sent += 1;
                    if tool == RecipeTool::Browser {
                        browser_said("clicked")
                    } else {
                        ok()
                    }
                },
                |_, _, _| {},
                |_| {},
                bench.desk(false, None),
                || true,
            )
            .expect("isolated walk");
            assert_eq!(report["done"], true, "{lines:?}: {report}");
            assert_eq!(sent, lines.len());
        }
    }

    /// A step that cannot end inside the run waits for the next call — never
    /// cut to fit — and a stop lands at a step's own door, which leaves its
    /// line like any refused action.
    #[test]
    fn a_walk_ends_inside_its_budget_and_at_the_persons_stop() {
        let bench = Bench::new();
        let text = doc(&["key --key a", "wait-for --app X --text Done", "key --key b"]);
        let mut sent = Vec::new();
        let report = run_lines(
            &command(&[]),
            ("f.md", &text),
            DEADLINE,
            |argv, _| {
                bench.clock.set(walk_budget_ms(DEADLINE) - 3_000);
                sent.push(argv.to_vec());
                ok()
            },
            |_, _, _| {},
            bench.desk(false, None),
            || true,
        )
        .expect("walked");
        assert_eq!(sent.len(), 1, "the check would outlast the run: {sent:?}");
        assert_eq!(
            (report["stop"]["kind"].clone(), report["next"].clone()),
            (json!("budget"), json!(2))
        );

        let late = Bench::new();
        late.clock.set(walk_budget_ms(DEADLINE) + 1);
        let report = run_lines(
            &command(&[]),
            ("f.md", &text),
            DEADLINE,
            |_, _| ok(),
            |_, _, _| {},
            late.desk(false, None),
            || true,
        )
        .expect("walked");
        assert_eq!(
            (report["stop"]["kind"].clone(), report["next"].clone()),
            (json!("budget"), json!(1))
        );

        let stopped = Bench::new();
        let mut ran = 0;
        let report = run_lines(
            &command(&[]),
            ("f.md", &text),
            DEADLINE,
            |_, _| {
                ran += 1;
                refused(error_code::STOPPED)
            },
            |_, _, _| {},
            stopped.desk(false, None),
            || true,
        )
        .expect("walked");
        assert_eq!(
            (ran, report["stop"]["kind"].clone(), report["next"].clone()),
            (1, json!("stopped"), json!(1)),
            "the first act went to its door, was refused there, and nothing after it ran"
        );
        let gone = Bench::new();
        let report = run_lines(
            &command(&[]),
            ("f.md", &text),
            DEADLINE,
            |_, _| ok(),
            |_, _, _| {},
            gone.desk(false, None),
            || false,
        )
        .expect("walked");
        assert_eq!(
            report["ran"].as_array().map(Vec::len),
            Some(0),
            "a caller gone gets no steps"
        );
    }

    #[test]
    fn an_automatic_resume_completes_the_original_full_request() {
        let host = "example.test";
        let page = format!("https://{host}");
        let mut spec = flow(vec![check(
            1,
            CheckKind::State,
            true,
            RecipeTool::Browser,
            &["find", "page", "Done"],
        )]);
        spec.fingerprint.hosts.insert(host.into());
        let text = flow_doc(
            &[
                (RecipeTool::Browser, "click page #first"),
                (RecipeTool::Browser, "click page #second"),
            ],
            &spec,
        );
        let given = command(&[]);
        let bench = Bench::new().showing(&[("page", &page)]);
        let mut sent = Vec::new();
        let first = run(
            &walk_of(&given, &text),
            |_, argv, _| {
                sent.push(argv.to_vec());
                if argv[0] == "find" {
                    browser_said(r#"{"count":0}"#)
                } else if argv[2] == "#second" {
                    browser_refused("missing")
                } else {
                    browser_said("clicked")
                }
            },
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .unwrap();
        assert_eq!(first["done"], false);
        assert_eq!(first["stoppedAt"], 2);
        assert!(!verdict_of(&first).unwrap().0);

        // The recovery cursor is separate from the person's full request.
        let resumed = Run {
            resume_from: Some(2),
            ..walk_of(&given, &text)
        };
        let second = run(
            &resumed,
            |_, argv, _| {
                sent.push(argv.to_vec());
                if argv[0] == "find" {
                    browser_said(r#"{"count":1}"#)
                } else {
                    browser_said("clicked")
                }
            },
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .unwrap();
        assert_eq!(second["done"], true);
        assert_eq!(second["flow"]["verdict"]["pass"], true);
        assert_eq!(sent.iter().filter(|argv| argv[0] == "find").count(), 2);
        assert_eq!(second["complete"], true);
        assert!(verdict_of(&second).unwrap().0);
        assert!(given.params.get("start").is_none());

        let tail = command(&["--start", "2"]);
        let manual = run(
            &walk_of(&tail, &text),
            |_, argv, _| {
                if argv[0] == "find" {
                    browser_said(r#"{"count":1}"#)
                } else {
                    browser_said("clicked")
                }
            },
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .unwrap();
        assert_eq!(manual["done"], true);
        assert_eq!(manual["complete"], false);
        assert!(!verdict_of(&manual).unwrap().0);
        assert!(
            run(
                &Run {
                    resume_from: Some(1),
                    ..walk_of(&tail, &text)
                },
                |_, _, _| panic!("an out-of-range recovery must not act"),
                |_, _, _| {},
                |_| {},
                bench.desk(false, None),
                || true,
            )
            .is_err()
        );
    }

    #[test]
    fn a_single_step_retry_walks_only_that_line_and_cannot_pass_the_whole_flow() {
        let bench = Bench::new();
        let text = doc(&["key --key a", "key --key b", "key --key c"]);
        let mut pressed = Vec::new();
        let report = run_lines(
            &command(&["--start", "2", "--end", "2"]),
            ("f.md", &text),
            DEADLINE,
            |_, argv| {
                pressed.push(argv.to_vec());
                ok()
            },
            |_, _, _| {},
            bench.desk(false, None),
            || true,
        )
        .unwrap();
        assert_eq!(pressed.len(), 1);
        assert_eq!(report["ran"][0]["step"], 2);
        assert_eq!(report["complete"], false);
        let mut with_verdict = report;
        with_verdict["flow"] = json!({ "verdict": { "pass": true, "lines": [] } });
        assert_eq!(verdict_of(&with_verdict).map(|(pass, _)| pass), Some(false));
        assert!(decide(&command(&["--start", "3", "--end", "2"]), &text).is_err());
        assert!(decide(&command(&["--end", "9"]), &text).is_err());
    }

    #[test]
    fn missing_parameters_and_unreadable_lines_refuse_before_anything_moves() {
        let bench = Bench::new();
        let mut ran = 0;
        let mut walk_it = |text: &str, extra: &[&str]| {
            run_lines(
                &command(extra),
                ("f.md", text),
                DEADLINE,
                |_, _| {
                    ran += 1;
                    ok()
                },
                |_, _, _| {},
                bench.desk(false, None),
                || true,
            )
        };
        let missing = walk_it(&doc(&["type --text {{a}}", "type --text {{b}}"]), &[]).unwrap_err();
        assert!(
            missing.message.contains("{{a}}") && missing.message.contains("{{b}}"),
            "{missing:?}"
        );
        let broken = walk_it(&doc(&["key --key a", "mouse-click --x one --y 1"]), &[]).unwrap_err();
        assert!(broken.message.starts_with("step 2"), "{broken:?}");
        assert!(walk_it(&doc(&["key --key a"]), &["--start", "5"]).is_err());
        let lifted =
            walk_it(&doc(&["key --key a", "key --key return --allow-self"]), &[]).unwrap_err();
        assert!(lifted.message.contains("allow-self"), "{lifted:?}");
        let unused =
            walk_it(&doc(&["key --key a"]), &["--params", r#"{"spare":"x"}"#]).expect("walked");
        assert_eq!(unused["unusedParams"], json!(["spare"]));
        assert_eq!(ran, 1, "only the walk that could start moved anything");
        assert_eq!(
            first_act(
                &command(&["--params", r#"{"k":"a"}"#]),
                &doc(&["screenshot", "wait --ms 1", "key --key {{k}}"])
            ),
            Some((
                vec![
                    "key".to_string(),
                    "--key".into(),
                    "a".into(),
                    "--json".into()
                ],
                vec![
                    "key".to_string(),
                    "--key".into(),
                    "{{k}}".into(),
                    "--json".into()
                ]
            )),
            "a refused walk's first act, as sent and as logged"
        );
        assert_eq!(
            first_act(&command(&[]), &doc(&["handoff --reason x", "key --key a"])),
            None,
            "a walk that stops first sends nothing"
        );
    }

    fn set(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|word| (*word).to_string()).collect()
    }

    /// The Flow every Flow test walks under: one desktop app, one host, this
    /// build's protocol, and the checks given.
    fn flow(checks: Vec<Check>) -> FlowSpec {
        FlowSpec {
            policy: Policy::Dry,
            evidence: EvidenceLevel::Full,
            fingerprint: Fingerprint {
                apps: set(&["com.apple.mail"]),
                hosts: set(&["stg.example"]),
                protocol: COMPUTER_USE_PROTOCOL_VERSION,
                assets: BTreeSet::new(),
            },
            checks,
            money: None,
            trigger: None,
        }
    }

    fn check(id: usize, kind: CheckKind, required: bool, tool: RecipeTool, line: &[&str]) -> Check {
        Check {
            id,
            kind,
            required,
            tool,
            argv: words(line),
        }
    }

    #[test]
    fn emulator_checks_distinguish_absence_from_an_unreadable_answer() {
        for verb in ["find", "foreground"] {
            let check = check(1, CheckKind::State, true, RecipeTool::Emulator, &[verb]);
            for count in [0, 1, 3] {
                let answer = said(&json!({"count": count}));
                assert_eq!(
                    presence_of(&check, &answer),
                    Observed::Seen(Presence {
                        present: count > 0,
                        count: Some(count)
                    })
                );
            }
            for answer in [
                said(&json!({})),
                said(&json!({"count": -1})),
                refused("emulator_error"),
            ] {
                assert!(matches!(
                    presence_of(&check, &answer),
                    Observed::NotEvaluable(_)
                ));
            }
            assert!(check_argv(&check, 500).contains(&"--json".to_string()));
        }
    }

    #[test]
    fn emulator_checks_judge_after_two_mobile_steps_and_rejudge_the_record() {
        for count in [0, 1] {
            let spec = flow(vec![check(
                1,
                CheckKind::State,
                true,
                RecipeTool::Emulator,
                &[
                    "find",
                    "--platform",
                    "ios",
                    "--device",
                    "phone",
                    "--text",
                    "Done",
                ],
            )]);
            let text = flow_doc(
                &[
                    (
                        RecipeTool::Emulator,
                        "button --platform ios --device phone --name home",
                    ),
                    (
                        RecipeTool::Emulator,
                        "button --platform ios --device phone --name home",
                    ),
                ],
                &spec,
            );
            let command = command(&[]);
            let bench = Bench::new();
            let mut sent = Vec::new();
            let report = run(
                &walk_of(&command, &text),
                |tool, argv, _| {
                    assert_eq!(tool, RecipeTool::Emulator);
                    sent.push(argv[0].clone());
                    if argv[0] == "find" {
                        said(&json!({"count": count}))
                    } else {
                        ok()
                    }
                },
                |_, _, _| {},
                |_| {},
                bench.desk(false, None),
                || true,
            )
            .unwrap();
            assert_eq!(sent, ["button", "button", "find"]);
            assert_eq!(report["done"], true);
            assert_eq!(report["flow"]["verdict"]["pass"], count > 0);
            let record: zerocode_core::computer_flow::FlowRecord =
                serde_json::from_value(report["flow"].clone()).unwrap();
            assert_eq!(record.rejudged(), record.verdict);
        }
    }

    /// The value a `--flag` carries in a sent line.
    fn flag_value<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
        argv.iter()
            .position(|word| word == flag)
            .and_then(|at| argv.get(at + 1))
            .map(String::as_str)
    }

    #[test]
    fn flow_retry_requires_a_live_recipe_and_its_original_workspace() {
        for extra in [vec![], vec!["--arena", "/recorded"]] {
            for cwd in [None, Some(Path::new("/original"))] {
                let command = command(&extra);
                let text = doc(&["key --key tab", "wait-for --app Mail --text ready"]);
                let mut walk = walk_of(&command, &text);
                walk.cwd = cwd;
                let bench = Bench::new();
                let mut observations = Vec::new();
                run(
                    &walk,
                    |_, _, _| {
                        observations.push(crate::run_evidence::observation().unwrap());
                        ok()
                    },
                    |_, _, _| {},
                    |_| {},
                    bench.desk(false, None),
                    || true,
                )
                .unwrap();
                assert_eq!(
                    observations[0].get("retry").is_some(),
                    extra.is_empty() && cwd.is_some()
                );
                assert!(
                    observations[1].get("retry").is_none(),
                    "a check is not a retry action"
                );
                assert!(crate::run_evidence::observation().is_none());
            }
        }
    }

    /// Every walked step reports what it spent where — the act's round trip
    /// down the road, the settle looked through after a press, the read-back
    /// judged, the pointer read — in the four phases, whose sum never exceeds
    /// the walk's own `ms` for the step; the walk says when it began and what
    /// it spent before and after its steps; and each step names the evidence
    /// identity its actual call passed to the writer.
    #[test]
    fn each_walked_step_reports_its_phases_and_the_walk_keeps_ms() {
        let bench = Bench::new();
        let lines: Vec<String> = (0..20)
            .map(|at| match at % 4 {
                0 => "mouse-click --x 5 --y 5".to_string(),
                1 => "type --text hi".to_string(),
                2 => "key --key tab".to_string(),
                _ => "wait --ms 1".to_string(),
            })
            .collect();
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let text = doc(&refs);
        let command = command(&[]);
        let walk = walk_of(&command, &text);
        let report = run(
            &walk,
            |_, argv, _| {
                // The road takes its time: the fake clock moves for every act.
                bench.clock.set(bench.clock.get() + 7);
                if argv[0] == "type" {
                    said(&json!({ "verification": { "state": "verified", "property": "value" } }))
                } else {
                    ok()
                }
            },
            |_, _, _| {},
            |_| {},
            bench.desk(true, Some(true)),
            || true,
        )
        .expect("walked");
        assert_eq!(report["kind"], "recipe-run");
        assert!(report["at_epoch_ms"].is_i64(), "{report}");
        assert!(
            report["phases"]["resolve"].is_u64() && report["phases"]["report"].is_u64(),
            "the walk's own stages: {}",
            report["phases"]
        );
        let ran = report["ran"].as_array().expect("steps");
        assert_eq!(ran.len(), 20);
        let (mut phases_total, mut ms_total) = (0, 0);
        for step in ran {
            assert_eq!(step["tool"], "computer");
            let phases = step["phases"].as_object().expect("phases");
            assert_eq!(
                phases.keys().cloned().collect::<BTreeSet<_>>(),
                set(&["act", "settle", "verify"]),
                "{step}"
            );
            let spent: u64 = phases.values().map(|ms| ms.as_u64().unwrap()).sum();
            let ms = step["ms"].as_u64().expect("the walk's ms");
            assert!(spent <= ms, "phases add up past the step: {step}");
            assert!(
                phases["act"].as_u64().unwrap() >= 7,
                "the act is the road's round trip: {step}"
            );
            assert!(
                step["evidence_id"].is_string() && step.get("evidence_n").is_none(),
                "{step}"
            );
            phases_total += spent;
            ms_total += ms;
        }
        eprintln!("20 steps: phases {phases_total} ms of {ms_total} ms walked");
        assert!(phases_total <= ms_total);
    }

    /// A Flow is walked only where it was recorded: a page on a host the
    /// recording never saw — read from the window's records, no pane asked —
    /// refuses the run by name before its first act, and so does a policy
    /// this wave does not build; the same pages on the recorded host walk.
    #[test]
    fn a_flow_run_refuses_a_stale_fingerprint_before_the_first_act() {
        let spec = flow(vec![check(
            1,
            CheckKind::State,
            true,
            RecipeTool::Computer,
            &["wait-for", "--app", "Mail", "--text", "Done"],
        )]);
        let text = flow_doc(&[(RecipeTool::Browser, "click browser-1 #pay")], &spec);
        let command = command(&[]);
        let bench = Bench::new().showing(&[("browser-1", "https://other.example/login")]);
        let mut sent = 0;
        let mut begun = None;
        let refused = run(
            &walk_of(&command, &text),
            |_, _, _| {
                sent += 1;
                ok()
            },
            |_, _, _| {},
            |level| begun = Some(level),
            bench.desk(false, None),
            || true,
        )
        .expect_err("a host the recording never saw");
        assert_eq!(refused.code, error_code::FLOW_STALE);
        assert!(refused.message.contains("other.example"), "{refused:?}");
        assert_eq!((sent, begun), (0, None), "nothing moved, no walk began");

        let guarded = FlowSpec {
            policy: Policy::Guarded,
            ..spec.clone()
        };
        let text = flow_doc(&[(RecipeTool::Browser, "click browser-1 #pay")], &guarded);
        let bench = Bench::new().showing(&[("browser-1", "https://stg.example/pay")]);
        let refused = run(
            &walk_of(&command, &text),
            |_, _, _| {
                sent += 1;
                ok()
            },
            |_, _, _| {},
            |level| begun = Some(level),
            bench.desk(false, None),
            || true,
        )
        .expect_err("a guarded Flow without a money line has nothing to guard");
        assert_eq!(refused.code, error_code::INVALID_ARGUMENT);
        assert!(refused.message.contains("money"), "{refused:?}");
        assert_eq!((sent, begun), (0, None));

        let text = flow_doc(&[(RecipeTool::Browser, "click browser-1 #pay")], &spec);
        let report = run(
            &walk_of(&command, &text),
            |tool, argv, _| {
                sent += 1;
                if tool == RecipeTool::Browser {
                    browser_said("클릭 이벤트를 보냈습니다")
                } else {
                    assert_eq!(argv[0], "wait-for");
                    ok()
                }
            },
            |_, _, _| {},
            |level| begun = Some(level),
            bench.desk(false, None),
            || true,
        )
        .expect("the recorded host walks");
        assert_eq!(report["done"], true, "{report}");
        assert_eq!(
            begun,
            Some(EvidenceLevel::Full),
            "the walk began at its level"
        );
        assert_eq!(sent, 2, "the click, then the one state line judged");
        assert_eq!(report["ran"][0]["tool"], "browser");
        assert_eq!(
            report["flow"]["verdict"]["pass"], true,
            "{}",
            report["flow"]
        );
    }

    /// A Flow's start check reads the tabs the walk aims at and no others: a
    /// window holds many agents' panes, and a page some other pane shows is
    /// not this walk's environment — a Flow with no browser step was refused
    /// over one (2026-11-11). The walk's own tabs are the labels its lines
    /// and its checks name, an alias through this run's bindings, and one of
    /// those on a host the recording never saw still refuses the run before
    /// its first act.
    #[test]
    fn a_flow_run_is_stale_only_for_the_tabs_it_aims_at() {
        fn walked(
            text: &str,
            command: &ComputerCommand,
            bench: &Bench,
        ) -> (Result<Value, Refused>, usize) {
            let mut sent = 0;
            let outcome = run(
                &walk_of(command, text),
                |tool, _, _| {
                    sent += 1;
                    if tool == RecipeTool::Browser {
                        browser_said("클릭 이벤트를 보냈습니다")
                    } else {
                        ok()
                    }
                },
                |_, _, _| {},
                |_| {},
                bench.desk(false, None),
                || true,
            );
            (outcome, sent)
        }
        let on_the_desktop = flow(vec![check(
            1,
            CheckKind::State,
            true,
            RecipeTool::Computer,
            &["wait-for", "--app", "Mail", "--text", "Done"],
        )]);
        let other_work = ("browser-9", "http://127.0.0.1:5173/preview");

        // No browser step and no browser check: no pane is this walk's.
        let text = flow_doc(&[(RecipeTool::Computer, "key --key a")], &on_the_desktop);
        let (report, _) = walked(&text, &command(&[]), &Bench::new().showing(&[other_work]));
        let report = report.expect("another pane's page is not this walk's environment");
        assert_eq!(report["done"], true, "{report}");
        assert_eq!(report["flow"]["verdict"]["pass"], true, "{report}");

        // Its own tab on the recorded host, beside another pane's page.
        let text = flow_doc(
            &[(RecipeTool::Browser, "click browser-1 #pay")],
            &on_the_desktop,
        );
        let beside =
            || Bench::new().showing(&[("browser-1", "https://stg.example/pay"), other_work]);
        let (report, _) = walked(&text, &command(&[]), &beside());
        assert_eq!(report.expect("the recorded host walks")["done"], true);

        // An alias is aimed at through the label this run bound to it.
        let text = flow_doc(&[(RecipeTool::Browser, "click $tab #pay")], &on_the_desktop);
        let bound = command(&["--tab", "browser-1"]);
        let (report, _) = walked(&text, &bound, &beside());
        assert_eq!(report.expect("the bound tab is on its host")["done"], true);
        let elsewhere = Bench::new().showing(&[("browser-1", "https://other.example/login")]);
        let (refused, sent) = walked(&text, &bound, &elsewhere);
        let refused = refused.expect_err("the bound tab left the recorded hosts");
        assert_eq!(refused.code, error_code::FLOW_STALE);
        assert!(refused.message.contains("other.example"), "{refused:?}");
        assert_eq!(sent, 0, "nothing moved");

        // A check's tab is the walk's too: its verdict is read there.
        let read_on_a_page = flow(vec![check(
            1,
            CheckKind::State,
            true,
            RecipeTool::Browser,
            &["find", "browser-2", "Done"],
        )]);
        let text = flow_doc(&[(RecipeTool::Computer, "key --key a")], &read_on_a_page);
        let judged_elsewhere = Bench::new().showing(&[("browser-2", "https://other.example/done")]);
        let (refused, sent) = walked(&text, &command(&[]), &judged_elsewhere);
        let refused = refused.expect_err("the page the verdict is read on left the recording");
        assert_eq!(refused.code, error_code::FLOW_STALE);
        assert_eq!(sent, 0, "nothing moved");
    }

    /// The environment is bound act by act: a browser press aimed at a pane
    /// that has left the recorded hosts is refused before it is sent, and a
    /// desktop act that answered an app outside the recording stops the walk
    /// right after it — found after the fact, said after the fact.
    #[test]
    fn a_flow_run_refuses_an_act_outside_its_recorded_hosts_and_apps() {
        let spec = flow(vec![check(
            1,
            CheckKind::State,
            true,
            RecipeTool::Computer,
            &["wait-for", "--app", "Mail", "--text", "Done"],
        )]);
        let text = flow_doc(
            &[
                (RecipeTool::Browser, "click browser-1 #login"),
                (RecipeTool::Browser, "click browser-1 #pay"),
                (RecipeTool::Computer, "key --key a"),
            ],
            &spec,
        );
        let command = command(&[]);
        let bench = Bench::new().showing(&[("browser-1", "https://stg.example/login")]);
        let mut acts: Vec<Vec<String>> = Vec::new();
        let report = run(
            &walk_of(&command, &text),
            |tool, argv, _| {
                if tool == RecipeTool::Browser {
                    acts.push(argv.to_vec());
                    // The login sent the pane somewhere the recording never saw.
                    bench.show(&[("browser-1", "https://phish.example/pay")]);
                    browser_said("클릭 이벤트를 보냈습니다")
                } else if argv[0] == "wait-for" {
                    ok()
                } else {
                    acts.push(argv.to_vec());
                    ok()
                }
            },
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .expect("walked");
        assert_eq!(
            acts.len(),
            1,
            "only the first press reached its pane: {acts:?}"
        );
        assert_eq!(report["ran"][1]["ok"], false);
        assert_eq!(
            report["ran"][1]["error"]["code"],
            error_code::FLOW_ENV_MISMATCH,
            "{report}"
        );
        assert!(
            report["ran"][1]["error"]["message"]
                .as_str()
                .is_some_and(|said| said.contains("phish.example")),
            "{report}"
        );
        assert_eq!(report["stop"]["kind"], "step_failed");
        assert_eq!(report["stop"]["code"], error_code::FLOW_ENV_MISMATCH);
        assert_eq!(
            report["next"], 2,
            "fix the environment, then run the press again"
        );
        let (pass, reason) = verdict_of(&report).expect("a Flow leaves a verdict");
        assert!(
            !pass,
            "a stopped Flow is not green, whatever its lines read"
        );
        assert!(
            reason
                .as_deref()
                .is_some_and(|why| why.contains("stopped at step 2")),
            "{reason:?}"
        );

        let text = flow_doc(
            &[
                (RecipeTool::Computer, "click --app Mail --x 1 --y 1"),
                (RecipeTool::Computer, "key --key a"),
            ],
            &spec,
        );
        let bench = Bench::new();
        let mut acts = 0;
        let report = run(
            &walk_of(&command, &text),
            |_, argv, _| match argv[0].as_str() {
                "click" => {
                    acts += 1;
                    said(&json!({ "app": { "name": "Other", "bundleId": "com.other.app", "pid": 3 } }))
                }
                "wait-for" => ok(),
                _ => {
                    acts += 1;
                    ok()
                }
            },
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .expect("walked");
        assert_eq!(acts, 1, "the key never follows a press into the wrong app");
        assert_eq!(report["ran"][0]["ok"], true, "the press happened: {report}");
        assert_eq!(report["stop"]["kind"], "needs_a_look", "{report}");
        assert_eq!(report["stop"]["code"], error_code::FLOW_ENV_MISMATCH);
        assert!(
            report["stop"]["message"]
                .as_str()
                .is_some_and(|said| said.contains("com.other.app")),
            "{report}"
        );
        assert_eq!(report["next"], 2);
    }

    /// Before its first act a Flow asks every event line once with no wait —
    /// the baseline — and after its last step asks every line again with the
    /// verify budget; the judge is the core's: an event already there at the
    /// baseline is stale, one that appeared is this run's, a state line is
    /// judged as found; and the verdict the folder gets is the judge's.
    #[test]
    fn a_flow_run_probes_the_baseline_then_judges_each_oracle_line() {
        let spec = flow(vec![
            check(
                1,
                CheckKind::Event,
                true,
                RecipeTool::Computer,
                &["wait-for", "--app", "Mail", "--text", "Sent"],
            ),
            check(
                2,
                CheckKind::Event,
                false,
                RecipeTool::Browser,
                &["find", "browser-1", "RCPT-"],
            ),
            check(
                3,
                CheckKind::State,
                false,
                RecipeTool::Computer,
                &["wait-for", "--app", "Mail", "--text", "Inbox"],
            ),
        ]);
        let text = flow_doc(&[(RecipeTool::Computer, "key --key a")], &spec);
        let command = command(&[]);
        let bench = Bench::new().showing(&[("browser-1", "https://stg.example/")]);
        let mut sent: Vec<Vec<String>> = Vec::new();
        let mut observations = Vec::new();
        // Already there before the walk: the event is not this run's.
        let mut walk = walk_of(&command, &text);
        walk.cwd = Some(Path::new("/original"));
        let report = run(
            &walk,
            |_, argv, _| {
                sent.push(argv.to_vec());
                observations.push(crate::run_evidence::observation().unwrap());
                match argv[0].as_str() {
                    "find" => browser_said(r#"{"count":2,"index":1}"#),
                    _ => ok(),
                }
            },
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .expect("walked");
        let verbs: Vec<&str> = sent.iter().map(|argv| argv[0].as_str()).collect();
        assert_eq!(
            verbs,
            ["wait-for", "find", "key", "wait-for", "find", "wait-for"],
            "the event lines probed, the walk, then every line judged"
        );
        assert_eq!(
            flag_value(&sent[0], "--timeout-ms"),
            Some(FLOW_BASELINE_PROBE_MS.to_string().as_str()),
            "the probe waits nothing: {:?}",
            sent[0]
        );
        assert_eq!(
            flag_value(&sent[3], "--timeout-ms"),
            Some(FLOW_VERIFY_MS.to_string().as_str()),
            "a verify line gets the verify budget: {:?}",
            sent[3]
        );
        assert_eq!(
            flag_value(&sent[5], "--timeout-ms"),
            Some(FLOW_VERIFY_MS.to_string().as_str())
        );
        assert!(report["ran"][0]["evidence_id"].is_string());
        assert!(
            report["ran"][0].get("evidence_n").is_none(),
            "the writer assigns the physical row"
        );
        assert_eq!(
            observations[2]["retry"],
            json!({"name": "test", "step": 1, "cwd": "/original"})
        );
        assert!(
            observations
                .iter()
                .enumerate()
                .all(|(at, observation)| at == 2 || observation.get("retry").is_none()),
            "baseline and oracle are not recipe lines"
        );
        assert!(
            crate::run_evidence::observation().is_none(),
            "retry origin cannot leak into recovery or a later call"
        );
        let flow = &report["flow"];
        let baseline = flow["baseline"].as_object().expect("the baseline");
        assert_eq!(
            baseline.keys().cloned().collect::<Vec<_>>(),
            ["1", "2"],
            "only the event lines are probed: {flow}"
        );
        assert_eq!(flow["baseline"]["2"]["count"], 2);
        let status = |id: usize| flow["verdict"]["lines"][id - 1]["status"].clone();
        assert_eq!(
            (status(1), status(2), status(3)),
            (json!("stale"), json!("stale"), json!("pass")),
            "{flow}"
        );
        assert_eq!(flow["verdict"]["pass"], false);
        let (pass, reason) = verdict_of(&report).expect("a Flow leaves a verdict");
        assert!(!pass);
        assert!(
            reason.as_deref().is_some_and(|why| why.contains('1')),
            "the failing required line is named: {reason:?}"
        );
        assert!(
            report["phases"]["baseline"].is_u64() && report["phases"]["oracle"].is_u64(),
            "the verify time is written apart from the acts: {}",
            report["phases"]
        );

        // Absent before, present after: this run's event — and the judge
        // runs afresh, never from the last verdict.
        let mut sent: Vec<Vec<String>> = Vec::new();
        let report = run(
            &walk_of(&command, &text),
            |_, argv, _| {
                let probing = flag_value(argv, "--timeout-ms")
                    == Some(FLOW_BASELINE_PROBE_MS.to_string().as_str());
                sent.push(argv.to_vec());
                match argv[0].as_str() {
                    "wait-for" if probing => refused(error_code::TIMEOUT),
                    "find" if sent.len() == 2 => browser_said(r#"{"count":0,"index":0}"#),
                    "find" => browser_said(r#"{"count":1,"index":1}"#),
                    _ => ok(),
                }
            },
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .expect("walked");
        let flow = &report["flow"];
        assert_eq!(flow["baseline"]["1"]["present"], false);
        let status = |id: usize| flow["verdict"]["lines"][id - 1]["status"].clone();
        assert_eq!(
            (status(1), status(2), status(3)),
            (json!("pass"), json!("pass"), json!("pass")),
            "{flow}"
        );
        assert_eq!(verdict_of(&report), Some((true, None)));
        assert_eq!(report["done"], true);
        let record: zerocode_core::computer_flow::FlowRecord =
            serde_json::from_value(flow.clone()).expect("the record verify re-judges");
        assert_eq!(record.rejudged(), record.verdict);
        let _: BTreeMap<usize, zerocode_core::computer_flow::Presence> = record.baseline;
    }

    /// An emulator step is walked through the emulator door: it is sent with
    /// `--json` so the device answers an envelope, it reports its four phases,
    /// a pressed rect the answer carries is the report's ring in device pixels,
    /// and — bound act by act like a desktop act — a tap that answered from an
    /// app the recording never saw stops the walk right after it (found after
    /// the fact, said after the fact).
    #[test]
    fn an_emulator_step_reports_its_phases_and_binds_to_the_recorded_package() {
        let spec = FlowSpec {
            money: None,
            trigger: None,
            policy: Policy::Dry,
            evidence: EvidenceLevel::Full,
            fingerprint: Fingerprint {
                apps: set(&["com.example.wallet"]),
                hosts: BTreeSet::new(),
                protocol: COMPUTER_USE_PROTOCOL_VERSION,
                assets: BTreeSet::new(),
            },
            // A Flow names at least one oracle line; a state check, judged in
            // the oracle pass, leaves the acts' binding the point of the test.
            checks: vec![check(
                1,
                CheckKind::State,
                true,
                RecipeTool::Computer,
                &["wait-for", "--app", "Mail", "--text", "Done"],
            )],
        };
        let text = flow_doc(
            &[
                (
                    RecipeTool::Emulator,
                    "tap --platform android --device phone --x 0.5 --y 0.5",
                ),
                (
                    RecipeTool::Emulator,
                    "tap --platform android --device phone --x 0.1 --y 0.1",
                ),
                (RecipeTool::Computer, "key --key a"),
            ],
            &spec,
        );
        let command = command(&[]);
        let bench = Bench::new();
        let mut acts: Vec<Vec<String>> = Vec::new();
        let report = run(
            &walk_of(&command, &text),
            |tool, argv, _| match tool {
                RecipeTool::Emulator => {
                    acts.push(argv.to_vec());
                    if acts.len() == 1 {
                        // Lands in the recorded app and answers a pressed rect
                        // in device pixels.
                        said(&json!({
                            "performed": true,
                            "app": { "package": "com.example.wallet" },
                            "rect": { "x": 40, "y": 80, "width": 20, "height": 10 },
                        }))
                    } else {
                        said(&json!({
                            "performed": true,
                            "app": { "package": "com.phish.app" },
                        }))
                    }
                }
                RecipeTool::Computer => ok(),
                RecipeTool::Browser => unreachable!("no browser step"),
            },
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .expect("walked");
        assert!(
            acts[0].contains(&"--json".to_string()),
            "an emulator step is sent with --json: {:?}",
            acts[0]
        );
        assert_eq!(report["ran"][0]["tool"], "emulator");
        let phases = report["ran"][0]["phases"].as_object().expect("phases");
        assert_eq!(
            phases.keys().cloned().collect::<BTreeSet<_>>(),
            set(&["act", "settle", "verify"]),
            "{}",
            report["ran"][0]
        );
        // The pressed rect is device pixels — 1:1, its own space.
        assert_eq!(report["ran"][0]["target"]["space"], "px");
        assert_eq!(
            report["ran"][0]["target"]["rect"],
            json!([40.0, 80.0, 20.0, 10.0])
        );
        // The second tap answered from an app the recording never saw: the
        // walk stops after it, and the key never follows into the wrong app.
        assert_eq!(acts.len(), 2, "the key never runs: {acts:?}");
        assert_eq!(report["ran"][1]["ok"], true, "the press happened: {report}");
        assert_eq!(
            report["ran"][1]["error"]["code"],
            error_code::FLOW_ENV_MISMATCH,
            "{report}"
        );
        assert!(
            report["ran"][1]["error"]["message"]
                .as_str()
                .is_some_and(|said| said.contains("com.phish.app")),
            "{report}"
        );
        assert_eq!(report["stop"]["kind"], "needs_a_look");
        assert_eq!(report["stop"]["code"], error_code::FLOW_ENV_MISMATCH);
        assert_eq!(report["next"], 3, "fix the app, then run the tap again");
    }

    /// Twenty emulator taps walked with a mock clock: the phases each step
    /// reports and the walk's own `ms`, summed — printed, not checked
    /// (plan §5 numbers, simulated).
    #[test]
    #[ignore = "a measurement, printed; not a check"]
    fn measure_emulator_walk_of_twenty_steps() {
        let bench = Bench::new();
        let lines: Vec<(RecipeTool, &str)> = (0..20)
            .map(|_| {
                (
                    RecipeTool::Emulator,
                    "tap --platform android --device phone --x 0.5 --y 0.5",
                )
            })
            .collect();
        let text = mixed_doc(&lines);
        let command = command(&[]);
        let report = run(
            &walk_of(&command, &text),
            |_, _, _| {
                // The road takes its time: the mock clock moves each act.
                bench.clock.set(bench.clock.get() + 7);
                said(&json!({
                    "performed": true,
                    "app": { "package": "com.example.wallet" },
                    "rect": { "x": 40, "y": 80, "width": 20, "height": 10 },
                }))
            },
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .expect("walked");
        let ran = report["ran"].as_array().expect("steps");
        let (mut phases_total, mut ms_total) = (0u64, 0u64);
        for step in ran {
            phases_total += step["phases"]
                .as_object()
                .expect("phases")
                .values()
                .map(|ms| ms.as_u64().unwrap_or(0))
                .sum::<u64>();
            ms_total += step["ms"].as_u64().unwrap_or(0);
        }
        eprintln!(
            "20 emulator steps: phases {phases_total} ms of {ms_total} ms walked ({} steps)",
            ran.len()
        );
    }

    /// The guarded Flow of the design (docs/design/flow-engine-guarded-money-
    /// path.md §6): the recipient and the amount typed from the parameters,
    /// the press marked money, one event line watching the transfer.
    fn money_flow(policy: Policy) -> FlowSpec {
        FlowSpec {
            policy,
            money: Some(Money {
                id: "txn".into(),
                amount: "amount".into(),
                recipient: "recipient".into(),
                step: 3,
            }),
            ..flow(vec![check(
                1,
                CheckKind::Event,
                true,
                RecipeTool::Browser,
                &["find", "browser-1", "송금이 완료되었습니다"],
            )])
        }
    }

    fn money_doc(spec: &FlowSpec) -> String {
        format!(
            "# Pay\n\n{RECIPE_HEADING_STEPS}\n\n\
             1. `zerocode-browser type browser-1 #recipient {{{{recipient}}}}`\n\
             2. `zerocode-browser type browser-1 #amount {{{{amount}}}}`\n\
             3. `zerocode-browser click browser-1 #send`{RECIPE_MARK_SEPARATOR}{RECIPE_MARK_MONEY}\n\n{}",
            spec.written()
        )
    }

    const PARAMS: &str = r#"{"txn":"TXN-1","amount":"50000","recipient":"Kim"}"#;

    /// The pane as a fake bank shows it: it agrees with the transaction (or
    /// not), its button says what it does, and the transfer completes once the
    /// press lands (or never). What was sent is kept, and the ledger's text at
    /// the moment of the press.
    struct Bank {
        agrees: bool,
        completes: bool,
        says: Cell<&'static str>,
        /// The transfer line's finds, by their order, that the page does not
        /// answer: sent, and unread.
        unread: Option<usize>,
        watched: Cell<usize>,
        sent: RefCell<Vec<Vec<String>>>,
        pressed: Cell<bool>,
        ledger_at_press: RefCell<Option<String>>,
        ledger: std::path::PathBuf,
    }

    impl Bank {
        fn new(dir: &std::path::Path, agrees: bool, completes: bool) -> Self {
            Self {
                agrees,
                completes,
                says: Cell::new("송금하기"),
                unread: None,
                watched: Cell::new(0),
                sent: RefCell::new(Vec::new()),
                pressed: Cell::new(false),
                ledger_at_press: RefCell::new(None),
                ledger: dir.join(format!("pay.{LEDGER_EXTENSION}")),
            }
        }

        /// A press as its page takes it (`zcHeldPress`): told to hold it, the
        /// page says what it would press; told what the person allowed, it
        /// presses that and nothing else.
        fn press(&self) -> zerocode_hookd::TeamAnswer {
            let mut request = json!({});
            confirm::hold_press(&mut request);
            let says = self.says.get();
            match request["asks"]["allowed"].as_str() {
                Some(allowed) if allowed != says => return browser_refused("held_changed"),
                None if request["held"].is_array() => {
                    confirm::left_to_person(&json!({ "kind": "transfer", "said": says }));
                    return browser_refused(WALK_HELD_PRESS_SAID);
                }
                _ => {}
            }
            *self.ledger_at_press.borrow_mut() = std::fs::read_to_string(&self.ledger).ok();
            self.pressed.set(true);
            browser_said("클릭 이벤트를 보냈습니다")
        }

        fn road(&self, argv: &[String]) -> zerocode_hookd::TeamAnswer {
            let mut sent = argv.to_vec();
            if confirm::only_read() {
                sent[0].push_str(" unpressed");
            }
            self.sent.borrow_mut().push(sent);
            match argv[0].as_str() {
                "type" => browser_said("입력했습니다"),
                "click" => self.press(),
                "find" => {
                    if argv[2] == "송금이 완료되었습니다" {
                        self.watched.set(self.watched.get() + 1);
                        if self.unread == Some(self.watched.get()) {
                            return zerocode_hookd::TeamAnswer {
                                stdout: String::new(),
                                stderr: "zerocode-browser: 찾기 결과를 읽을 수 없습니다\n".into(),
                                exit_code: 1,
                            };
                        }
                    }
                    let count = match argv[2].as_str() {
                        "송금이 완료되었습니다" => {
                            usize::from(self.pressed.get() && self.completes)
                        }
                        _ => usize::from(self.agrees),
                    };
                    browser_said(&format!(r#"{{"count":{count},"index":0}}"#))
                }
                other => panic!("the bank was asked {other}"),
            }
        }

        fn verbs(&self) -> Vec<String> {
            self.sent
                .borrow()
                .iter()
                .map(|argv| {
                    if argv[0] == "find" {
                        format!("find {}", argv[2])
                    } else {
                        argv[0].clone()
                    }
                })
                .collect()
        }

        fn ledger_lines(&self) -> Vec<Line> {
            std::fs::read_to_string(&self.ledger)
                .map(|held| {
                    held.lines()
                        .map(|row| serde_json::from_str(row).expect(row))
                        .collect()
                })
                .unwrap_or_default()
        }
    }

    fn pay<'a>(
        command: &'a ComputerCommand,
        text: &'a str,
        file: &'a str,
        dir: &'a std::path::Path,
    ) -> Run<'a> {
        Run {
            command,
            resume_from: None,
            file,
            text,
            deadline_ms: parsed_deadline_ms(Some(command)),
            cwd: None,
            evidence_dir: Some(dir),
        }
    }

    /// A dry Flow rehearses up to its money step and never presses it: the
    /// walk stops before the step, says why, and writes no ledger.
    #[test]
    fn a_dry_flow_stops_before_its_money_step() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pay.md").display().to_string();
        let text = money_doc(&money_flow(Policy::Dry));
        let given = bench::command(&["--params", PARAMS]);
        let bench = Bench::new().showing(&[("browser-1", "https://stg.example/pay")]);
        let bank = Bank::new(dir.path(), true, true);
        let report = run(
            &pay(&given, &text, &file, dir.path()),
            |_, argv, _| bank.road(argv),
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .expect("walked");
        assert_eq!(
            bank.verbs(),
            [
                "find 송금이 완료되었습니다",
                "type",
                "type",
                "find 송금이 완료되었습니다"
            ],
            "the baseline, the two typings, the oracle — never the press, and no witness asked of a rehearsal"
        );
        assert_eq!(report["stoppedAt"], 3, "{report}");
        assert_eq!(report["stop"]["kind"], "money_step");
        assert_eq!(
            report["next"], 3,
            "the money step is where a guarded run goes on from"
        );
        assert!(
            report["stop"]["message"]
                .as_str()
                .is_some_and(|said| said.contains(Policy::Dry.as_str())),
            "the card says the rehearsal ended before the money: {}",
            report["stop"]
        );
        assert!(!bank.ledger.exists(), "a rehearsal writes no ledger");
        let (pass, reason) = verdict_of(&report).expect("a Flow leaves a verdict");
        assert!(!pass);
        assert!(
            reason
                .as_deref()
                .is_some_and(|why| why.contains("stopped at step 3")),
            "{reason:?}"
        );
        assert!(text_mentions(&report, "money_step"));
    }

    /// A guarded Flow walks only with its transaction given — the three
    /// parameters, the amount a plain number — and a confirmation that is
    /// the transaction's own; before the press the page must show the amount
    /// and the recipient, or the hand stays still.
    #[test]
    fn a_guarded_flow_needs_its_money_parameters_and_stops_when_the_page_disagrees() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pay.md").display().to_string();
        let text = money_doc(&money_flow(Policy::Guarded));
        let bench = Bench::new().showing(&[("browser-1", "https://stg.example/pay")]);
        let mut begun = None;
        for (why, extra, code, names) in [
            (
                "no parameters",
                vec![],
                error_code::FLOW_MONEY_UNBOUND,
                vec!["{{txn}}", "{{amount}}", "{{recipient}}"],
            ),
            (
                "an amount with a thousands mark",
                vec![
                    "--params",
                    r#"{"txn":"TXN-1","amount":"50,000","recipient":"Kim"}"#,
                ],
                error_code::FLOW_MONEY_UNBOUND,
                vec!["50,000"],
            ),
            (
                "a confirmation of another transaction",
                vec!["--params", PARAMS, "--confirm", "TXN-9"],
                error_code::FLOW_CONFIRM_UNBOUND,
                vec!["TXN-9", "TXN-1"],
            ),
        ] {
            let bank = Bank::new(dir.path(), true, true);
            let given = bench::command(&extra);
            let refused = run(
                &pay(&given, &text, &file, dir.path()),
                |_, argv, _| bank.road(argv),
                |_, _, _| {},
                |level| begun = Some(level),
                bench.desk(false, None),
                || true,
            )
            .expect_err(why);
            assert_eq!(refused.code, code, "{why}: {refused:?}");
            for name in names {
                assert!(refused.message.contains(name), "{why}: {refused:?}");
            }
            assert!(bank.sent.borrow().is_empty(), "{why}: nothing moved");
            assert_eq!(begun, None, "{why}: no walk began");
        }

        // Bound but unconfirmed: the walk goes up to the money step and
        // stops there with the transaction on the card and the way on.
        let bank = Bank::new(dir.path(), true, true);
        let given = bench::command(&["--params", PARAMS]);
        let report = run(
            &pay(&given, &text, &file, dir.path()),
            |_, argv, _| bank.road(argv),
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .expect("walked to the money step");
        assert_eq!(
            bank.verbs(),
            [
                "find 송금이 완료되었습니다",
                "type",
                "type",
                "find 송금이 완료되었습니다"
            ],
            "the press waits for the person; no witness is asked before their word"
        );
        assert_eq!(report["stop"]["kind"], "money_step", "{report}");
        assert!(bench.person.cards.borrow().is_empty(), "nobody was asked");
        assert_eq!(
            (report["stoppedAt"].clone(), report["next"].clone()),
            (json!(3), json!(3))
        );
        let card = report["stop"]["message"].as_str().expect("a card");
        for word in ["TXN-1", "50000", "Kim", "--confirm TXN-1", "--start 3"] {
            assert!(card.contains(word), "the card lacks {word}: {card}");
        }
        assert!(!bank.ledger.exists(), "nothing acted, nothing written");

        // Confirmed, but the page shows another amount: the witness says so
        // and the hand never moves.
        let bank = Bank::new(dir.path(), false, true);
        let given = bench::command(&["--params", PARAMS, "--confirm", "TXN-1"]);
        let report = run(
            &pay(&given, &text, &file, dir.path()),
            |_, argv, _| bank.road(argv),
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .expect("walked to the money step");
        assert_eq!(
            bank.verbs(),
            [
                "find 송금이 완료되었습니다",
                "type",
                "type",
                "find 50000",
                "find Kim",
                "find 송금이 완료되었습니다"
            ],
            "both witnesses asked at the pane the press aims at, then no press"
        );
        assert_eq!(report["stop"]["kind"], "step_failed", "{report}");
        assert_eq!(report["stop"]["code"], error_code::FLOW_PAGE_DISAGREES);
        assert!(
            report["stop"]["message"]
                .as_str()
                .is_some_and(|said| said.contains("50000") && said.contains("Kim")),
            "{}",
            report["stop"]
        );
        assert_eq!(report["next"], 3);
        assert!(
            bench.person.cards.borrow().is_empty(),
            "the person is not asked about a step that would be refused"
        );
        assert!(
            bank.ledger_lines().is_empty(),
            "a disagreeing page writes no ledger line"
        );
        assert_eq!(report["ran"][2]["ok"], false);
        assert_eq!(verdict_of(&report).map(|(pass, _)| pass), Some(false));
    }

    /// `--confirm` is typed by whoever runs the walk, an agent too, so the press
    /// waits for the person's own yes on the window's card. A no, and no answer,
    /// press nothing, write nothing and leave the transaction unspent. Their yes
    /// lets one press through; a transaction already spent is not asked about.
    #[test]
    fn a_typed_confirmation_asks_the_person_and_only_their_yes_presses() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pay.md").display().to_string();
        let text = money_doc(&money_flow(Policy::Guarded));
        let bench = Bench::new().showing(&[("browser-1", "https://stg.example/pay")]);
        let given = bench::command(&["--params", PARAMS, "--confirm", "TXN-1"]);
        let walk = |answer, thinks_ms| {
            bench.clock.set(0);
            bench.person.answer.set(Some(answer));
            bench.person.thinks_ms.set(thinks_ms);
            let bank = Bank::new(dir.path(), true, true);
            let report = run(
                &pay(&given, &text, &file, dir.path()),
                |_, argv, _| bank.road(argv),
                |_, _, _| {},
                |_| {},
                bench.desk(false, None),
                || true,
            )
            .expect("walked");
            (bank, report)
        };
        for (answer, thinks_ms, code) in [
            (Decision::Refused, 3_000, error_code::CONFIRMATION_REFUSED),
            (
                Decision::TimedOut,
                BROWSER_ASK_MS,
                error_code::CONFIRMATION_TIMEOUT,
            ),
        ] {
            let (bank, report) = walk(answer, thinks_ms);
            assert!(!bank.pressed.get() && !bank.ledger.exists(), "{report}");
            let stop = &report["stop"];
            assert_eq!(stop["kind"], "persons_last_step", "{report}");
            assert_eq!(stop["code"], code, "{report}");
            assert_eq!(stop["advice"], MONEY_NOT_ALLOWED, "{report}");
            assert_eq!(report["next"], 3, "{report}");
            assert!(report.get("money").is_none(), "{report}");
            assert_eq!(report["ran"][2]["gate"], 0, "the wait is the person's");
            assert_eq!(
                bank.verbs().last().map(String::as_str),
                Some("find 송금이 완료되었습니다"),
                "the time left holds the report"
            );
        }
        let (bank, report) = walk(Decision::Allowed, 3_000);
        assert_eq!(report["done"], true, "{report}");
        let presses = bank.verbs().iter().filter(|verb| *verb == "click").count();
        assert_eq!((presses, bank.ledger_lines().len()), (1, 3), "{report}");
        let (bank, report) = walk(Decision::Allowed, 0);
        assert!(!bank.pressed.get(), "{report}");
        assert_eq!(report["stop"]["code"], error_code::FLOW_TXN_SEEN);
        let card = "stg.example · test · TXN-1 · 50000 → Kim · 송금하기";
        let shown = ("송금하기".to_string(), card.to_string());
        assert_eq!(*bench.person.cards.borrow(), vec![shown; 3]);
    }

    /// A step marked money with no money line has no gate to stand at: nothing of
    /// its walk is sent, whether its document is a Flow or a plain recipe.
    #[test]
    fn a_step_marked_money_without_its_money_line_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pay.md").display().to_string();
        let unnamed = money_doc(&FlowSpec {
            money: None,
            ..money_flow(Policy::Dry)
        });
        let (plain, _) = unnamed.split_once(FLOW_HEADING).expect("a Flow");
        let given = bench::command(&["--params", PARAMS]);
        for text in [unnamed.as_str(), plain] {
            let refused = run(
                &pay(&given, text, &file, dir.path()),
                |_, argv, _| panic!("{argv:?} was sent"),
                |_, _, _| {},
                |_| {},
                Bench::new().desk(false, None),
                || true,
            )
            .expect_err(text);
            assert_eq!(refused.code, error_code::INVALID_ARGUMENT, "{refused:?}");
            assert!(refused.message.contains("step 3"), "{refused:?}");
        }
    }

    /// With no window to put the card in, the live desk lets nothing through.
    #[test]
    fn a_card_with_nobody_to_ask_is_a_no() {
        let _hand = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let answer = LiveDesk::new().allows("송금하기", "a card");
        assert_eq!(answer, Some(Decision::Refused));
    }

    /// The card says what the control says, or the words a click in an app looks
    /// for, and of a control that says nothing what the recipe says of its step.
    #[test]
    fn the_card_says_what_the_control_says() {
        for (step, pressed, shown) in [
            (
                "zerocode-browser click browser-1 #send",
                Some("송금하기"),
                "송금하기",
            ),
            (
                "zerocode-browser click browser-1 #send",
                Some(""),
                "click browser-1 #send",
            ),
            (
                "zerocode-computer click --app Mail --text 송금",
                None,
                "송금",
            ),
            (
                "zerocode-computer click --app Mail --label 송금",
                None,
                "송금",
            ),
        ] {
            let text = format!("{RECIPE_HEADING_STEPS}\n\n1. `{step}`\n");
            let line = recipe_lines(&text).expect(step).remove(0);
            assert_eq!(money_said(&line, &line.argv, pressed), shown, "{step}");
        }
    }

    /// The person allows what they were shown: that control, on that page, for
    /// the walk that asked. Where one of them is another by the time they answer,
    /// nothing is pressed and the transaction is not spent.
    #[test]
    fn what_changed_while_the_person_read_the_card_is_not_pressed() {
        let text = money_doc(&money_flow(Policy::Guarded));
        let given = bench::command(&["--params", PARAMS, "--confirm", "TXN-1"]);
        let disagrees = error_code::FLOW_PAGE_DISAGREES;
        let spent = [State::Confirmed, State::Acting, State::Acted];
        let failed = [State::Confirmed, State::Acting, State::Failed];
        // What is another, what stops the walk, and the ledger's lines of it.
        type Row<'a> = (&'a str, Option<&'a str>, &'a [State]);
        let rows: [Row; 5] = [
            ("nothing", None, &spent),
            ("the amount", Some(disagrees), &[]),
            ("the site", Some(disagrees), &[]),
            ("the caller", Some(disagrees), &[]),
            ("the control", Some(error_code::UNANSWERED), &failed),
        ];
        for (changed, code, states) in rows {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("pay.md").display().to_string();
            let bench = Bench::new()
                .showing(&[("browser-1", "https://stg.example/pay")])
                .allowing();
            let bank = Bank::new(dir.path(), true, true);
            let asked = || !bench.person.cards.borrow().is_empty();
            let report = run(
                &pay(&given, &text, &file, dir.path()),
                |_, argv, _| {
                    match changed {
                        "the amount" if asked() && argv.iter().any(|word| word == "50000") => {
                            return browser_said(r#"{"count":0,"index":0}"#);
                        }
                        "the site" if asked() => {
                            bench.show(&[("browser-1", "https://other.example/pay")]);
                        }
                        "the control" if asked() => bank.says.set("모두 송금하기"),
                        _ => {}
                    }
                    bank.road(argv)
                },
                |_, _, _| {},
                |_| {},
                bench.desk(false, None),
                || changed != "the caller" || !asked(),
            )
            .expect("walked");
            assert_eq!(bench.person.cards.borrow().len(), 1, "{changed}: {report}");
            assert_eq!(bank.pressed.get(), code.is_none(), "{changed}: {report}");
            assert_eq!(report["stop"]["code"], json!(code), "{changed}: {report}");
            assert_eq!(
                report["next"],
                json!(code.map(|_| 3)),
                "{changed}: {report}"
            );
            let lines = bank.ledger_lines();
            let written: Vec<State> = lines.iter().map(|line| line.state).collect();
            assert_eq!(written, states, "{changed}: {report}");
        }
    }

    /// The card is raised only while it can stand its whole time, and only where
    /// somebody watches: a walk whose steps before it took too long stops out of
    /// time, and a job's stops at its money step as one nobody confirmed.
    #[test]
    fn a_card_nobody_could_answer_in_time_is_not_raised() {
        let text = money_doc(&money_flow(Policy::Guarded));
        for (extra, typing_ms, stop) in [
            (None, 40_000, "budget"),
            (Some("--unwatched"), 0, "money_step"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("pay.md").display().to_string();
            let mut words = vec!["--params", PARAMS, "--confirm", "TXN-1"];
            words.extend(extra);
            let given = bench::command(&words);
            let bench = Bench::new()
                .showing(&[("browser-1", "https://stg.example/pay")])
                .allowing();
            let bank = Bank::new(dir.path(), true, true);
            let report = run(
                &pay(&given, &text, &file, dir.path()),
                |_, argv, _| {
                    if argv[0] == "type" {
                        bench.clock.set(bench.clock.get() + typing_ms);
                    }
                    bank.road(argv)
                },
                |_, _, _| {},
                |_| {},
                bench.desk(false, None),
                || true,
            )
            .expect("walked");
            assert_eq!(report["stop"]["kind"], stop, "{report}");
            assert_eq!(report["next"], 3, "{report}");
            assert!(bench.person.cards.borrow().is_empty(), "{report}");
            assert!(!bank.pressed.get() && !bank.ledger.exists(), "{report}");
        }
    }

    /// The line watching the money must be read on both sides of the press.
    /// Unread before it, the press does not go out and the ledger stays empty;
    /// unread after it, nobody knows whether the money moved, so the
    /// transaction stays `acting` and a second run of it is refused.
    #[test]
    fn a_money_step_whose_event_line_could_not_be_read_is_never_open_to_a_second_press() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pay.md").display().to_string();
        let text = money_doc(&money_flow(Policy::Guarded));
        let bench = Bench::new()
            .showing(&[("browser-1", "https://stg.example/pay")])
            .allowing();
        let given = bench::command(&["--params", PARAMS, "--confirm", "TXN-1"]);
        let walk = |bank: &Bank| {
            run(
                &pay(&given, &text, &file, dir.path()),
                |_, argv, _| bank.road(argv),
                |_, _, _| {},
                |_| {},
                bench.desk(false, None),
                || true,
            )
            .expect("walked")
        };

        let before = Bank {
            unread: Some(1),
            ..Bank::new(dir.path(), true, true)
        };
        let report = walk(&before);
        assert_eq!(
            report["stop"]["code"],
            error_code::FLOW_PAGE_DISAGREES,
            "{report}"
        );
        assert!(!before.pressed.get(), "{:?}", before.verbs());
        assert!(before.ledger_lines().is_empty(), "nothing moved");

        let after = Bank {
            unread: Some(2),
            ..Bank::new(dir.path(), true, true)
        };
        let report = walk(&after);
        assert!(after.pressed.get(), "{report}");
        assert_eq!(report["money"]["state"], "acting", "{}", report["money"]);
        assert_eq!(report["money"]["next"], MONEY_UNREAD);
        assert_eq!(
            after
                .ledger_lines()
                .iter()
                .map(|row| row.state)
                .collect::<Vec<_>>(),
            [State::Confirmed, State::Acting],
        );

        let again = Bank::new(dir.path(), true, true);
        let report = walk(&again);
        assert_eq!(
            report["stop"]["code"],
            error_code::FLOW_TXN_SEEN,
            "{report}"
        );
        assert!(
            report["stop"]["message"]
                .as_str()
                .is_some_and(|said| said.contains(MONEY_UNREAD)),
            "the refusal says what the person does: {}",
            report["stop"]
        );
        assert!(!again.pressed.get());
    }

    /// The same at the desktop door: an app whose event line the helper could
    /// not read. Nor does a line that is still not there when its wait ends
    /// open the transaction: the press went out all the same.
    #[test]
    fn an_app_money_step_whose_event_line_could_not_be_read_is_never_open_to_a_second_press() {
        let refused = |code: &str| zerocode_hookd::TeamAnswer {
            stdout: String::new(),
            stderr: format!(
                "{}\n",
                json!({ "ok": false, "error": { "code": code, "message": "no answer" } })
            ),
            exit_code: 1,
        };
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pay.md").display().to_string();
        let spec = FlowSpec {
            checks: vec![check(
                1,
                CheckKind::Event,
                true,
                RecipeTool::Computer,
                &["wait-for", "--app", "Mail", "--text", "Sent"],
            )],
            ..money_flow(Policy::Guarded)
        };
        let text = format!(
            "# Pay\n\n{RECIPE_HEADING_STEPS}\n\n\
             1. `zerocode-computer type-text --app Mail --text {{{{recipient}}}}`\n\
             2. `zerocode-computer type-text --app Mail --text {{{{amount}}}}`\n\
             3. `zerocode-computer click --app Mail --text Send`{RECIPE_MARK_SEPARATOR}{RECIPE_MARK_MONEY}\n\n{}",
            spec.written()
        );
        let bench = Bench::new().allowing();
        // One run of `txn`: how its event line answers before and after the
        // press. Whether the press went out, and the report.
        let walk = |txn: &str, before: &str, after: &str| {
            let params = format!(r#"{{"txn":"{txn}","amount":"50000","recipient":"Kim"}}"#);
            let given = bench::command(&["--params", &params, "--confirm", txn]);
            let pressed = Cell::new(false);
            let report = run(
                &pay(&given, &text, &file, dir.path()),
                |_, argv, _| match argv[0].as_str() {
                    "click" => {
                        assert_eq!(Asking::HandBack.at_the_gate(), Asking::Person);
                        pressed.set(true);
                        ok()
                    }
                    "wait-for" if argv.iter().any(|word| word == "Sent") => {
                        match if pressed.get() { after } else { before } {
                            "seen" => ok(),
                            code => refused(code),
                        }
                    }
                    _ => ok(),
                },
                |_, _, _| {},
                |_| {},
                bench.desk(false, None),
                || true,
            )
            .expect("walked");
            (pressed.get(), report)
        };
        let (absent, unread) = (error_code::TIMEOUT, error_code::ACCESSIBILITY_ERROR);

        let (pressed, report) = walk("TXN-1", unread, "seen");
        assert!(!pressed, "{report}");
        assert_eq!(report["stop"]["code"], error_code::FLOW_PAGE_DISAGREES);

        let (pressed, report) = walk("TXN-1", absent, unread);
        assert!(pressed, "{report}");
        assert_eq!(report["money"]["state"], "acting", "{report}");
        let (pressed, report) = walk("TXN-1", absent, "seen");
        assert!(!pressed, "{report}");
        assert_eq!(report["stop"]["code"], error_code::FLOW_TXN_SEEN);

        let (pressed, report) = walk("TXN-2", absent, absent);
        assert!(pressed, "{report}");
        assert_eq!(report["money"]["state"], "acting", "{report}");
        let (pressed, report) = walk("TXN-3", absent, "seen");
        assert!(pressed, "{report}");
        assert_eq!(report["money"]["state"], "acted", "{report}");
        let card = "Mail · test · TXN-3 · 50000 → Kim · Send".to_string();
        let last = bench.person.cards.borrow().last().cloned();
        assert_eq!(last, Some(("Send".to_string(), card)));
    }

    /// A web page leaves a press that says it pays to the person — but not the
    /// money step its gate has just let through: that goes once, and its
    /// outcome is the ledger's. One before the gate stops the walk with
    /// nothing written.
    #[test]
    fn a_confirmed_money_step_is_pressed_though_its_button_says_it_pays() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pay.md").display().to_string();
        let spec = money_flow(Policy::Guarded);
        let bench = Bench::new()
            .showing(&[("browser-1", "https://stg.example/pay")])
            .allowing();
        let given = bench::command(&["--params", PARAMS, "--confirm", "TXN-1"]);
        let walk = |text: &str| {
            let bank = Bank::new(dir.path(), true, true);
            let report = run(
                &pay(&given, text, &file, dir.path()),
                |_, argv, _| {
                    let on_the_page = async { bank.road(argv) };
                    tauri::async_runtime::block_on(confirm::may_ask(None, on_the_page)).0
                },
                |_, _, _| {},
                |_| {},
                bench.desk(false, None),
                || true,
            )
            .expect("walked");
            (bank.pressed.get(), bank.ledger_lines(), report)
        };

        let ordering = money_doc(&spec).replace("type browser-1 #recipient", "click browser-1");
        let (pressed, ledger, report) = walk(&ordering);
        assert!(!pressed && ledger.is_empty(), "{report}");
        assert_eq!(report["stop"]["kind"], "persons_last_step", "{report}");
        assert_eq!(report["next"], 2, "{report}");

        let (pressed, ledger, report) = walk(&money_doc(&spec));
        assert!(pressed && report["done"] == true, "{report}");
        assert_eq!(
            ledger.iter().map(|row| row.state).collect::<Vec<_>>(),
            [State::Confirmed, State::Acting, State::Acted]
        );
    }

    /// What moved stands in the document's ledger, and a rehearsal over a
    /// recorded folder moves nothing: it keeps a ledger in its own folder, so
    /// neither spends a transaction of the other, and it asks nobody.
    #[test]
    fn a_rehearsal_spends_no_transaction_of_the_documents() {
        let recipes = tempfile::tempdir().unwrap();
        let file = recipes.path().join("pay.md").display().to_string();
        let text = money_doc(&money_flow(Policy::Guarded));
        let bench = Bench::new()
            .showing(&[("browser-1", "https://stg.example/pay")])
            .allowing();
        let rehearsed: &[&str] = &["--arena", "/recorded"];
        for (extra, lines) in [(rehearsed, 0), (&[], 3), (rehearsed, 3)] {
            let confirmed: &[&str] = &["--params", PARAMS, "--confirm", "TXN-1"];
            let given = bench::command(&[confirmed, extra].concat());
            let own = tempfile::tempdir().unwrap();
            let bank = Bank::new(recipes.path(), true, true);
            let report = run(
                &pay(&given, &text, &file, own.path()),
                |_, argv, _| bank.road(argv),
                |_, _, _| {},
                |_| {},
                bench.desk(false, None),
                || true,
            )
            .expect("walked");
            assert_eq!(report["money"]["state"], "acted", "{report}");
            assert_eq!(bank.ledger_lines().len(), lines, "{report}");
            assert_eq!(
                own.path().join(bank.ledger.file_name().unwrap()).exists(),
                !extra.is_empty(),
                "{report}"
            );
        }
        let cards = bench.person.cards.borrow().len();
        assert_eq!(cards, 1, "only the run that presses asks");
    }

    /// Whatever stops a walk at its money step or behind it, a transaction
    /// whose press went out, may have, or was left to the person stays spent,
    /// and its report never says to run that step again. One that was surely
    /// not pressed may be tried again, though nobody could read its event line.
    #[test]
    fn a_money_press_that_may_have_gone_out_leaves_the_transaction_spent() {
        let held = || browser_refused(WALK_HELD_PRESS_SAID);
        let nowhere = || browser_refused("no element matches #send");
        let unheard = || {
            confirm::went_out();
            browser_refused("the page did not answer")
        };
        let gone = || refused(error_code::ELEMENT_NOT_FOUND);
        let left = || refused(error_code::CONFIRMATION_REQUIRED);
        let denied = || refused(error_code::CONFIRMATION_REFUSED);
        let late = || refused(error_code::ACTION_TIMEOUT);
        // The step, how it is answered, where the walk stops, and what it says
        // to do. Only a step told to be run again leaves its transaction open.
        type Row<'a> = (&'a str, &'a dyn Fn() -> TeamAnswer, usize, &'a str);
        let theirs = RecipeStop::PersonsLastStep.advice();
        let again = RecipeStop::StepFailed.advice();
        let rows: [Row; 8] = [
            ("#receipt", &held, 4, theirs),
            ("#send", &held, 3, theirs),
            ("#send", &unheard, 3, MONEY_UNREAD),
            ("#send", &nowhere, 3, again),
            ("Mail", &left, 3, theirs),
            ("Mail", &denied, 3, MONEY_NOT_ALLOWED),
            ("Mail", &late, 3, MONEY_UNREAD),
            ("Mail", &gone, 3, again),
        ];

        let mark = format!("{RECIPE_MARK_SEPARATOR}{RECIPE_MARK_MONEY}\n");
        let page = money_doc(&money_flow(Policy::Guarded)).replace(
            &mark,
            &format!("{mark}4. `zerocode-browser click browser-1 #receipt`\n"),
        );
        let app = page.replace(
            "zerocode-browser click browser-1 #send",
            "zerocode-computer click --app Mail --text Send",
        );
        let bench = Bench::new()
            .showing(&[("browser-1", "https://stg.example/pay")])
            .allowing();
        let given = bench::command(&["--params", PARAMS, "--confirm", "TXN-1"]);
        let rows = rows.into_iter().enumerate();
        for ((row, (at, answer, stopped_at, advice)), unread) in
            rows.flat_map(|row| [(row, None), (row, Some(2))])
        {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("pay.md").display().to_string();
            let bank = Bank {
                unread,
                ..Bank::new(dir.path(), true, false)
            };
            let text = if at == "Mail" { &app } else { &page };
            let report = run(
                &pay(&given, text, &file, dir.path()),
                |tool, argv, _| {
                    let presses = argv[0] == "click" && !confirm::only_read();
                    if presses && argv.iter().any(|word| word == at) {
                        answer()
                    } else if tool == RecipeTool::Browser {
                        bank.road(argv)
                    } else {
                        ok()
                    }
                },
                |_, _, _| {},
                |_| {},
                bench.desk(false, None),
                || true,
            )
            .expect("walked");
            let row = format!("row {row}, unread {unread:?}: {report}");
            let states: Vec<State> = bank.ledger_lines().iter().map(|line| line.state).collect();
            let mut wanted = vec![State::Confirmed, State::Acting];
            if [again, MONEY_NOT_ALLOWED].contains(&advice) {
                wanted.push(State::Failed);
            }
            assert_eq!(states, wanted, "{row}");
            assert_eq!(report["stoppedAt"], stopped_at, "{row}");
            assert_eq!(report["stop"]["advice"], advice, "{row}");
            let persons = [theirs, MONEY_NOT_ALLOWED].contains(&advice);
            let kind = report["stop"]["kind"] == RecipeStop::PersonsLastStep.as_str();
            assert!(!persons || kind, "{row}");
        }
    }

    /// A press read for the person's card is no act on its tab: the press itself
    /// still names the look its walk had of it. One that was refused is.
    #[test]
    fn a_press_only_read_keeps_the_look_its_walk_had_of_the_tab() {
        let sent = RefCell::new(Vec::new());
        let mut step = observed_browser_steps(|_, argv, _| {
            sent.borrow_mut().push(argv.join(" "));
            match argv[0].as_str() {
                "marks" => browser_said(r#"{"items":[],"workspaceRevision":7}"#),
                _ => browser_refused("held"),
            }
        });
        let mut send = |argv: &[&str]| {
            let argv = words(argv);
            step(RecipeTool::Browser, &argv, &argv)
        };
        let press = ["click", "browser-1", "#send"];
        send(&["marks", "browser-1", "--json"]);
        confirm::read_at_the_gate(|| send(&press));
        send(&press);
        send(&press);
        let named = |line: &String| line.contains("--workspace-revision 7");
        let named: Vec<bool> = sent.borrow()[1..].iter().map(named).collect();
        assert_eq!(named, [true, true, false], "{sent:?}");
    }

    /// The ledger line comes before the hand: `acting` is on disk when the
    /// press goes down the road, and `acted` follows when the event line
    /// watching the money passes: when it does not, `acting` stays; a
    /// transaction the ledger has seen acting or acted is refused at the money
    /// step; and nothing its document says lets one through without the person.
    #[test]
    fn a_guarded_money_step_writes_acting_before_the_hand_and_acted_after_its_event_line() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pay.md").display().to_string();
        let text = money_doc(&money_flow(Policy::Guarded));
        let bench = Bench::new()
            .showing(&[("browser-1", "https://stg.example/pay")])
            .allowing();
        let bank = Bank::new(dir.path(), true, true);
        let given = bench::command(&["--params", PARAMS, "--confirm", "TXN-1"]);
        let began = std::time::Instant::now();
        let report = run(
            &pay(&given, &text, &file, dir.path()),
            |_, argv, _| bank.road(argv),
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .expect("walked");
        let guarded_ms = began.elapsed().as_secs_f64() * 1_000.0;
        assert_eq!(report["done"], true, "{report}");
        assert_eq!(
            bank.verbs(),
            [
                "find 송금이 완료되었습니다",
                "type",
                "type",
                "find 50000",
                "find Kim",
                "click unpressed",
                "find 50000",
                "find Kim",
                "click",
                "find 송금이 완료되었습니다"
            ],
            "the page is read before the person is asked, and again after their yes"
        );
        let at_press = bank
            .ledger_at_press
            .borrow()
            .clone()
            .expect("the ledger was on disk before the press");
        let acting: Vec<Line> = at_press
            .lines()
            .map(|row| serde_json::from_str(row).expect(row))
            .collect();
        assert_eq!(
            acting.iter().map(|row| row.state).collect::<Vec<_>>(),
            [State::Confirmed, State::Acting],
            "that the hand was let through, then the hand: {at_press}"
        );
        assert_eq!(
            (
                acting[1].txn.as_str(),
                acting[1].amount.as_str(),
                acting[1].recipient.as_str(),
                acting[1].step,
                acting[1].evidence.as_deref(),
            ),
            (
                "TXN-1",
                "50000",
                "Kim",
                Some(3),
                Some(dir.path().display().to_string().as_str()),
            )
        );
        let lines = bank.ledger_lines();
        assert_eq!(
            lines.iter().map(|row| row.state).collect::<Vec<_>>(),
            [State::Confirmed, State::Acting, State::Acted],
            "the event line passed: acted"
        );
        assert_eq!(report["money"]["txn"], "TXN-1");
        assert_eq!(report["money"]["state"], "acted", "{}", report["money"]);
        assert_eq!(
            report["money"]["ledger"],
            bank.ledger.display().to_string(),
            "{}",
            report["money"]
        );
        assert_eq!(verdict_of(&report), Some((true, None)));
        assert!(
            report["ran"][2]["gate"].is_u64(),
            "the gate's cost rides the money step's report: {}",
            report["ran"][2]
        );

        // The same transaction again: refused at the money step, nothing pressed.
        let again = Bank::new(dir.path(), true, true);
        let report = run(
            &pay(&given, &text, &file, dir.path()),
            |_, argv, _| again.road(argv),
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .expect("walked to the money step");
        assert_eq!(
            report["stop"]["code"],
            error_code::FLOW_TXN_SEEN,
            "{report}"
        );
        assert_eq!(report["stop"]["kind"], "step_failed");
        assert_eq!(report["stop"]["advice"], MONEY_SPENT);
        assert!(
            !again.verbs().iter().any(|verb| verb == "click"),
            "{:?}",
            again.verbs()
        );
        assert_eq!(bank.ledger_lines().len(), 3, "a refusal writes nothing");

        assert_eq!(bench.person.cards.borrow().len(), 1, "nor asked about");

        // A document that names an amount nobody is asked about is refused, and
        // without `--confirm` the walk waits at the step: neither presses.
        let waits = Bank::new(dir.path(), true, true);
        let given = bench::command(&[
            "--params",
            r#"{"txn":"TXN-2","amount":"50000","recipient":"Kim"}"#,
        ]);
        let walk = |text: &str| {
            run(
                &pay(&given, text, &file, dir.path()),
                |_, argv, _| waits.road(argv),
                |_, _, _| {},
                |_| {},
                bench.desk(false, None),
                || true,
            )
        };
        let capped = text.replacen("- money:", "- confirm: auto cap=60000\n- money:", 1);
        let refused = walk(&capped).expect_err("an amount nobody is asked about");
        assert!(refused.message.contains("auto cap=60000"), "{refused:?}");
        assert!(waits.sent.borrow().is_empty(), "nothing moved");
        let report = walk(&text).expect("walked to the money step");
        assert_eq!(report["stop"]["kind"], "money_step", "{report}");
        assert!(!waits.pressed.get(), "{report}");
        assert_eq!(waits.ledger_lines().len(), 3, "{report}");
        assert_eq!(bench.person.cards.borrow().len(), 1);

        // The page never says the transfer is done: the transaction stays
        // spent, the verdict is not green, and the person looks.
        let stuck = Bank::new(dir.path(), true, false);
        let given = bench::command(&[
            "--params",
            r#"{"txn":"TXN-3","amount":"50000","recipient":"Kim"}"#,
            "--confirm",
            "TXN-3",
        ]);
        let report = run(
            &pay(&given, &text, &file, dir.path()),
            |_, argv, _| stuck.road(argv),
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .expect("walked");
        let lines = stuck.ledger_lines();
        assert_eq!(
            lines[3..].iter().map(|row| row.state).collect::<Vec<_>>(),
            [State::Confirmed, State::Acting],
            "{lines:?}"
        );
        assert_eq!(report["money"]["state"], "acting");
        assert_eq!(verdict_of(&report).map(|(pass, _)| pass), Some(false));

        // The gate's cost against the same walk with nothing to guard.
        let plain = money_doc(&money_flow(Policy::Dry));
        let rehearsal = Bank::new(dir.path(), true, true);
        let given = bench::command(&["--params", PARAMS]);
        let began = std::time::Instant::now();
        run(
            &pay(&given, &plain, &file, dir.path()),
            |_, argv, _| rehearsal.road(argv),
            |_, _, _| {},
            |_| {},
            bench.desk(false, None),
            || true,
        )
        .expect("walked");
        let dry_ms = began.elapsed().as_secs_f64() * 1_000.0;
        eprintln!(
            "guarded walk {guarded_ms:.3} ms (two witnesses at no wait, one ledger line before the press, one after) vs dry rehearsal {dry_ms:.3} ms"
        );
    }

    /// A Flow at `evidence: full` sends each app act without the walk's
    /// picture refusal, so the helper's look after the act rides the answer
    /// and the writer keeps it as the step's frame (t-4229); a Flow that
    /// keeps no frames (`verdict-only`, `off`) sends the refusal as before.
    /// Every act still answers an envelope, and the log keeps the line as it
    /// was sent. Twenty acts: 20 of 20 with a picture at `full`, 0 of 20 at
    /// the other levels.
    #[test]
    fn a_full_flow_walk_sends_each_act_with_its_own_picture_and_a_frameless_flow_without() {
        let spelled = |flags: &[&str]| -> Vec<String> {
            flags.iter().map(|flag| format!("--{flag}")).collect()
        };
        let (envelope, refusal) = (
            spelled(WALKED_STEP_FLAGS),
            spelled(WALKED_STEP_UNFRAMED_FLAGS),
        );
        let lines: Vec<(RecipeTool, &str)> = (0..20)
            .map(|_| (RecipeTool::Computer, "click --app Mail --x 1 --y 1"))
            .collect();
        let state = check(
            1,
            CheckKind::State,
            true,
            RecipeTool::Computer,
            &["wait-for", "--app", "Mail", "--text", "Done"],
        );
        let command = command(&[]);
        let mut pictured: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
        for level in EvidenceLevel::ALL {
            let mut spec = flow(vec![state.clone()]);
            spec.evidence = level;
            let text = flow_doc(&lines, &spec);
            let bench = Bench::new();
            let mut acts: Vec<Vec<String>> = Vec::new();
            let mut begun = None;
            let report = run(
                &walk_of(&command, &text),
                |_, argv, logged| {
                    if argv[0] == "click" {
                        assert_eq!(argv, logged, "the log keeps the line as it was sent");
                        acts.push(argv.to_vec());
                        said(&json!({ "app": { "name": "Mail", "bundleId": "com.apple.mail", "pid": 3 } }))
                    } else {
                        ok()
                    }
                },
                |_, _, _| {},
                |level| begun = Some(level),
                bench.desk(false, None),
                || true,
            )
            .expect("walked");
            assert_eq!(report["done"], true, "{report}");
            assert_eq!(begun, Some(level), "the walk began at its level");
            assert!(
                acts.iter()
                    .all(|argv| envelope.iter().all(|flag| argv.contains(flag))),
                "every act answers an envelope: {acts:?}"
            );
            let with_picture = acts
                .iter()
                .filter(|argv| !refusal.iter().any(|flag| argv.contains(flag)))
                .count();
            pictured.insert(level.as_str(), (with_picture, acts.len()));
        }
        assert_eq!(
            pictured["full"],
            (20, 20),
            "a framed walk keeps every act's picture: {pictured:?}"
        );
        assert_eq!(
            (pictured["verdict-only"], pictured["off"]),
            ((0, 20), (0, 20)),
            "a frameless walk takes none: {pictured:?}"
        );
    }

    /// A walk cut short — its first act refused — did not do what its recipe
    /// says, so its verdict is fail already (`verdict_of`); the oracle still
    /// asks every line afresh, but with the probe's zero wait, never the
    /// verify budget (t-4230): what is there now, not thirty seconds of
    /// waiting for what the walk never did. A walk that reached its end asks
    /// with the verify budget, as the test above says.
    #[test]
    fn a_walk_cut_short_judges_its_lines_from_a_zero_wait_probe() {
        let spec = flow(vec![
            check(
                1,
                CheckKind::Event,
                true,
                RecipeTool::Computer,
                &["wait-for", "--app", "Mail", "--text", "Sent"],
            ),
            check(
                2,
                CheckKind::State,
                false,
                RecipeTool::Computer,
                &["wait-for", "--app", "Mail", "--text", "Inbox"],
            ),
        ]);
        let text = flow_doc(
            &[
                (RecipeTool::Computer, "key --key a"),
                (RecipeTool::Computer, "key --key b"),
            ],
            &spec,
        );
        let command = command(&[]);
        let bench = Bench::new();
        let judged = |cut_short: bool| {
            let mut sent: Vec<Vec<String>> = Vec::new();
            let report = run(
                &walk_of(&command, &text),
                |_, argv, _| {
                    sent.push(argv.to_vec());
                    match argv[0].as_str() {
                        "key" if cut_short => refused(error_code::UNANSWERED),
                        "wait-for" => refused(error_code::TIMEOUT),
                        _ => ok(),
                    }
                },
                |_, _, _| {},
                |_| {},
                bench.desk(false, None),
                || true,
            )
            .expect("walked");
            // The baseline probe asks the event line first; the oracle asks
            // every line after the walk.
            let oracle: Vec<String> = sent
                .iter()
                .filter(|argv| argv[0] == "wait-for")
                .skip(1)
                .map(|argv| {
                    flag_value(argv, "--timeout-ms")
                        .expect("a budget")
                        .to_string()
                })
                .collect();
            (report, oracle)
        };
        let (report, oracle) = judged(true);
        assert_eq!(report["done"], false, "{report}");
        assert_eq!(report["stoppedAt"], 1);
        assert_eq!(
            oracle,
            vec![FLOW_BASELINE_PROBE_MS.to_string(); 2],
            "the oracle of a walk cut short waits nothing: {oracle:?}"
        );
        let (pass, reason) = verdict_of(&report).expect("a Flow leaves a verdict");
        assert!(!pass);
        assert!(
            reason
                .as_deref()
                .is_some_and(|why| why.contains("stopped at step 1")),
            "{reason:?}"
        );
        assert_eq!(
            report["flow"]["verdict"]["lines"][0]["status"], "fail",
            "judged afresh, from what is there: {}",
            report["flow"]
        );
        let (report, oracle) = judged(false);
        assert_eq!(report["done"], true, "{report}");
        assert_eq!(
            oracle,
            vec![FLOW_VERIFY_MS.to_string(); 2],
            "a walk that reached its end verifies with the verify budget: {oracle:?}"
        );
    }
}
