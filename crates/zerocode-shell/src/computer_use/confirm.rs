//! The last step is the person's (docs/design/computer-use-full-operator.md
//! §1.5): which kinds are guarded (the settings' policy), the words the
//! helper matches labels against, and the question the window puts to the
//! person — opened here, answered by a command from the page, waited on by
//! the CLI request that needs it, bounded by the table.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zerocode_core::agent_browser::BROWSER_ASK_MS;
use zerocode_core::computer_use::{COMPUTER_CONFIRM_TIMEOUT_MS, ConfirmKind, handoff_ms};
use zerocode_core::computer_use_protocol::error_code;
use zerocode_core::guarded::{COMMIT_WORDS, folded};
use zerocode_core::handoff_code::{CodeLimits, OneTimeCode, reason_names_a_secret};
use zerocode_core::localhost_label::LOOPBACK_HOSTS;

use super::ComputerUseError;
use crate::cmd::browser::Unread;

/// Which kinds ask. On by default — a person who never chose is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    pub payment: bool,
    pub transfer: bool,
    pub delete: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            payment: true,
            transfer: true,
            delete: true,
        }
    }
}

impl Policy {
    #[must_use]
    pub const fn asks(self, kind: ConfirmKind) -> bool {
        match kind {
            ConfirmKind::Payment => self.payment,
            ConfirmKind::Transfer => self.transfer,
            ConfirmKind::Delete => self.delete,
        }
    }

    /// This policy with a payment and a transfer always asked, whatever the person
    /// set: a road that promised the person both stay theirs.
    #[must_use]
    pub const fn money_always_asks(self) -> Self {
        Self {
            payment: true,
            transfer: true,
            delete: self.delete,
        }
    }

    /// What a recipe's money step is asked about as: the payment or the transfer
    /// its control says it makes, or — where the person is not asked about that
    /// one, or it says neither — whichever of the two they are. `None` where they
    /// are asked about neither.
    #[must_use]
    pub fn money_kind(self, said: &str) -> Option<ConfirmKind> {
        let asked = |kind| kind != ConfirmKind::Delete && self.asks(kind);
        let either = || ConfirmKind::ALL.into_iter().find(|kind| asked(*kind));
        ConfirmKind::among(said, asked).or_else(either)
    }

    /// The words the helper matches, for the kinds that ask — nothing when
    /// none does, so an unguarded request carries nothing extra.
    #[must_use]
    pub fn guard_words(self) -> Option<Value> {
        let kinds: serde_json::Map<String, Value> = ConfirmKind::ALL
            .into_iter()
            .filter(|kind| self.asks(*kind))
            .map(|kind| (kind.as_str().to_string(), serde_json::json!(kind.words())))
            .collect();
        (!kinds.is_empty()).then_some(Value::Object(kinds))
    }
}

static POLICY: Mutex<Policy> = Mutex::new(Policy {
    payment: true,
    transfer: true,
    delete: true,
});

pub fn set_policy(policy: Policy) {
    *POLICY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = policy;
}

#[must_use]
pub fn policy() -> Policy {
    *POLICY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Who answers a guarded press: the person, asked now — or the caller the
/// press is handed back to unpressed (a recipe's walk has nobody to wait on
/// a question for; it stops there and says the step is the person's) — or,
/// on a walk the window started for a job, nobody: the press is handed back
/// the same way, and which kinds are guarded is not the person's settings'
/// to say ([`Asking::guards`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asking {
    Person,
    HandBack,
    Unwatched,
}

impl Asking {
    /// Whether a guarded press goes back to the caller unpressed, instead of
    /// to the person as a question.
    #[must_use]
    pub const fn hands_back(self) -> bool {
        matches!(self, Self::HandBack | Self::Unwatched)
    }

    /// The kinds guarded for this press: the person's own choice, except on
    /// a walk nobody is watching — there a payment, a transfer and a deletion
    /// are all guarded whatever they chose. A question switched off in the
    /// settings was switched off for presses made while the person is at the
    /// desk; a job's walk runs when they are not.
    #[must_use]
    pub const fn guards(self, persons: Policy) -> Policy {
        match self {
            Self::Person | Self::HandBack => persons,
            Self::Unwatched => Policy {
                payment: true,
                transfer: true,
                delete: true,
            },
        }
    }

    /// Who answers for this press: the person, where it is a money step's they
    /// have just been asked about ([`just_allowed`]) — a walk does not hand
    /// back to them what they allowed.
    #[must_use]
    pub fn at_the_gate(self) -> Self {
        if just_allowed() { Self::Person } else { self }
    }
}

tokio::task_local! {
    /// The kinds a walk's browser step leaves unpressed ([`holding`]).
    static HELD: Policy;
    /// Whether a walk's browser step is a recording's ([`recorded`]).
    static RECORDED: bool;
    /// What stands unread behind an agent's press ([`behind_unread`]).
    static UNREAD: Option<Unread>;
    /// How an agent's own press stands with the person ([`may_ask`]).
    static ASKS: std::cell::RefCell<Asks>;
    /// There while a Flow's money step stands at its gate.
    static GATED: Gate;
}

/// Where a Flow's money step stands at its gate.
enum Gate {
    /// Its press is read for the person's card and not made
    /// ([`read_at_the_gate`]): what its page says it would press.
    Reads(std::cell::RefCell<Option<HeldPress>>),
    /// It is let through ([`past_the_gate`]): what the control says whose press
    /// the person has just allowed on the step's card, and whether the browser's
    /// door has sent its page an act ([`went_out`]).
    Through {
        allowed: Option<String>,
        sent: std::cell::Cell<bool>,
    },
}

/// How an agent's own browser press stands with the person.
struct Asks {
    /// What the control they have just allowed said.
    allowed: Option<String>,
    /// What its page left to them.
    held: Option<HeldPress>,
}

/// A control its page did not press: what it does, what it says, and the site
/// it stands on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeldPress {
    pub kind: ConfirmKind,
    pub said: String,
    pub site: String,
}

/// Run `press` — an agent's own — told what of its page the agent has not read
/// since its last look: several acts sent in one command, whose last cannot
/// know what the ones before it did. Nothing it could not take back is pressed
/// so ([`held_on_this_walk`]); its agent looks and sends that press again.
pub(crate) fn behind_unread<T>(
    unread: Option<Unread>,
    press: impl std::future::Future<Output = T>,
) -> impl std::future::Future<Output = T> {
    UNREAD.scope(unread, press)
}

/// What stands unread behind this press, if anything does.
pub(crate) fn unread() -> Option<Unread> {
    UNREAD.try_with(|unread| *unread).ok().flatten()
}

/// Run `step` — a browser step of a walk — with a press it makes told the
/// words the kinds `held` asks about are held by ([`held_on_this_walk`]). The
/// browser's presses have no helper to match a label for them and nobody to
/// ask, so the page itself reads what the control says before it presses.
pub async fn holding<T>(held: Policy, step: impl std::future::Future<Output = T>) -> T {
    HELD.scope(held, step).await
}

/// Run `step` — a browser step of a walk — as a recording's when `replays`
/// says it is one ([`enter_sends`]).
pub async fn recorded<T>(replays: bool, step: impl std::future::Future<Output = T>) -> T {
    RECORDED.scope(replays, step).await
}

/// Whether an Enter also sends its field's form, as a person's does: every
/// one but a recording's. A recording saved while the door's Enter was its
/// keys alone goes on to press the send button itself, so a page that stays
/// where it is would be sent twice — and a Flow's transfer, before the gate
/// that stands at its money step.
#[must_use]
pub fn enter_sends() -> bool {
    !RECORDED.try_with(|replays| *replays).unwrap_or(false)
}

/// Whether this browser step is an agent's own command, no walk's of either
/// kind.
#[must_use]
pub fn agents_own() -> bool {
    RECORDED.try_with(|_| ()).is_err()
}

/// Whether this browser step is a goal walk's, which paces its own looks. A
/// recording does not: no look of the agent whose commands it holds is in it,
/// so each of its own waits as that agent's did.
#[must_use]
pub fn in_a_walk() -> bool {
    RECORDED.try_with(|replays| !*replays).unwrap_or(false)
}

/// What a browser press is told it may not press: each kind held, with its
/// words. On such a walk, the kinds it holds. Behind an act whose page its
/// agent has not read, every kind, whatever the person's settings ask about,
/// and a send or a submit too where that act may have left the page that was
/// read. `None` for every other press.
#[must_use]
pub fn held_on_this_walk() -> Option<Value> {
    let unread = unread();
    let held = match unread {
        Some(_) => Asking::Unwatched.guards(policy()),
        None => HELD.try_with(|held| *held).ok()?,
    };
    let sends =
        matches!(unread, Some(Unread::Leaving | Unread::Left)).then_some(("commit", COMMIT_WORDS));
    Some(rows(held, sends))
}

/// The words of the kinds `held` asks about, as a page looks for them.
fn rows(held: Policy, sends: Option<(&'static str, &'static [&'static str])>) -> Value {
    ConfirmKind::ALL
        .into_iter()
        .filter(|kind| held.asks(*kind))
        .map(|kind| (kind.as_str(), kind.words()))
        .chain(sends)
        .map(|(kind, words)| serde_json::json!({ "kind": kind, "words": words }))
        .collect()
}

/// Run `command` — an agent's own, over its bridge — so that its page leaves
/// a control the person's settings ask about to them, unpressed, and say what
/// that was. `allowed`: they have just said yes to it, and the page is to
/// press it if it still says so.
pub(crate) async fn may_ask<T>(
    allowed: Option<&HeldPress>,
    command: impl std::future::Future<Output = T>,
) -> (T, Option<HeldPress>) {
    let asks = std::cell::RefCell::new(Asks {
        allowed: allowed.map(|held| held.said.clone()),
        held: None,
    });
    ASKS.scope(asks, async {
        let answer = command.await;
        (answer, ASKS.with(|asks| asks.borrow_mut().held.take()))
    })
    .await
}

/// Run `step`, a press in a page that is a Flow's money step, up to the press
/// itself: its page finds what it presses, sees that it can, and says what that
/// is ([`hold_press`]). `None` where there is no such press, as the answer says.
pub(crate) fn read_at_the_gate<T>(step: impl FnOnce() -> T) -> (T, Option<HeldPress>) {
    GATED.sync_scope(Gate::Reads(None.into()), || {
        let answer = step();
        let held = GATED.with(|gate| match gate {
            Gate::Reads(held) => held.borrow_mut().take(),
            Gate::Through { .. } => None,
        });
        (answer, held)
    })
}

/// Whether this press is read, and not made ([`read_at_the_gate`]): it is no
/// step of its walk's.
pub(crate) fn only_read() -> bool {
    GATED
        .try_with(|gate| matches!(gate, Gate::Reads(_)))
        .unwrap_or(false)
}

/// Run `step`, a Flow's money step its gate has let through: the transaction
/// is confirmed and the ledger says so. `allowed` is what its control says on
/// the card the person said yes to, where they were asked: its page presses
/// that one and no other. Beside its answer, whether the browser's door sent
/// the page an act: one whose answer never came may still have paid.
pub fn past_the_gate<T>(allowed: Option<String>, step: impl FnOnce() -> T) -> (T, bool) {
    let sent = false.into();
    GATED.sync_scope(Gate::Through { allowed, sent }, || {
        let answer = step();
        let sent = GATED.with(|gate| matches!(gate, Gate::Through { sent, .. } if sent.get()));
        (answer, sent)
    })
}

/// The browser's door has sent a page an act, or cannot say that it has not.
pub(crate) fn went_out() {
    let _ = GATED.try_with(|gate| {
        if let Gate::Through { sent, .. } = gate {
            sent.set(true);
        }
    });
}

/// Whether the press in hand is a money step's that the person has just allowed
/// on its card ([`past_the_gate`]).
#[must_use]
pub fn just_allowed() -> bool {
    let asked = |gate: &Gate| {
        matches!(
            gate,
            Gate::Through {
                allowed: Some(_),
                ..
            }
        )
    };
    GATED.try_with(asked).unwrap_or(false)
}

/// Whether the person's yes to the money step in hand is for the press of a
/// control that says `label`: it says what their card did, and nothing more.
fn allowed_at_the_gate(label: &str) -> bool {
    let named = |gate: &Gate| match gate {
        Gate::Through {
            allowed: Some(allowed),
            ..
        } => folded(allowed) == folded(label),
        _ => false,
    };
    GATED.try_with(named).unwrap_or(false)
}

/// Tell a browser press which controls it is not to press by itself
/// (`zcHeldPress`). On a walk or behind an act not yet read they are left
/// alone ([`held_on_this_walk`]); an agent's own press and a saved recipe's
/// leave them to the person — on any page but this machine's own, where an
/// agent tries what it builds. A Flow's money step is held whatever its control
/// says and wherever it stands: read for the person's card, then pressed if it
/// is still the one they allowed.
pub(crate) fn hold_press(request: &mut Value) {
    let gate = GATED.try_with(|gate| match gate {
        Gate::Reads(_) => Some(None),
        Gate::Through { allowed, .. } => allowed.clone().map(Some),
    });
    if let Ok(Some(allowed)) = &gate {
        request["held"] = rows(Policy::default(), None);
        request["asks"] = serde_json::json!({ "allowed": allowed, "every": true });
    } else if let Some(held) = held_on_this_walk() {
        request["held"] = held;
    } else if gate.is_err()
        && let Ok(allowed) = ASKS.try_with(|asks| asks.borrow().allowed.clone())
    {
        request["held"] = rows(policy(), None);
        request["asks"] = serde_json::json!({ "allowed": allowed, "own": LOOPBACK_HOSTS });
    }
}

/// Keep what a page `held` back, unpressed, for [`may_ask`] and
/// [`read_at_the_gate`] to say, if that is the person's to allow.
pub(crate) fn left_to_person(held: &Value) {
    if held_on_this_walk().is_some() {
        return;
    }
    let word = |key: &str| held[key].as_str().unwrap_or_default().to_string();
    let held = ConfirmKind::parse(&word("kind")).map(|kind| HeldPress {
        kind,
        said: word("said"),
        site: word("site"),
    });
    let _ = GATED.try_with(|gate| {
        if let Gate::Reads(read) = gate {
            *read.borrow_mut() = held.clone();
        }
    });
    let _ = ASKS.try_with(|asks| asks.borrow_mut().held = held);
}

/// Whether this command's press waits for the person's word.
pub(crate) fn waits_for_person() -> bool {
    ASKS.try_with(|asks| asks.borrow().held.is_some())
        .unwrap_or(false)
}

/// [`holding`] for a press made on the thread that asks for it.
pub fn holding_here<T>(held: Policy, step: impl FnOnce() -> T) -> T {
    HELD.sync_scope(held, step)
}

/// What the person said, or did not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Allowed,
    Refused,
    TimedOut,
}

/// One question, as the page sees it.
#[derive(Debug, Clone, Serialize)]
pub struct Ask {
    pub id: String,
    pub kind: ConfirmKind,
    pub label: String,
    pub verb: String,
    #[serde(rename = "timeoutMs")]
    pub timeout_ms: u64,
}

/// What may be sent into an open question: a yes or a no — or, for a card
/// that offers its line (`handoff --ask-code`), the code the person typed.
#[derive(Debug)]
pub enum Reply {
    Said(bool),
    Code(OneTimeCode),
}

/// A question waiting for its answer: where the answer goes, and whether the
/// card offers a line for a code. A card with a line is answered by a code or
/// a cancel, never by a bare "done" — nothing but a code can stand for one.
struct Waiting {
    reply: mpsc::Sender<Reply>,
    takes_code: bool,
}

/// Questions waiting for an answer, by id.
static PENDING: Mutex<Option<HashMap<String, Waiting>>> = Mutex::new(None);
static NEXT_ID: Mutex<u64> = Mutex::new(0);

/// The window's way of putting a question to the person — installed at boot
/// with the page in hand; a process without one (a test) has nobody to ask.
type Asker = dyn Fn(&Ask) -> Decision + Send + Sync;
static ASKER: OnceLock<Box<Asker>> = OnceLock::new();

pub fn install_asker(asker: Box<Asker>) {
    let _ = ASKER.set(asker);
}

/// The person's turn (§7.4): the desk is theirs until they say they are
/// done — a 2FA code, a CAPTCHA, the press the operator may not make.
#[derive(Debug, Clone, Serialize)]
pub struct Handoff {
    pub id: String,
    pub reason: String,
    /// The page's words for the reason, when the window wrote it rather than
    /// an agent: an i18n key and what fills it — `reason` stays the words for
    /// a page that does not know the key.
    #[serde(rename = "reasonKey", skip_serializing_if = "Option::is_none")]
    pub reason_key: Option<&'static str>,
    #[serde(rename = "reasonArgs", skip_serializing_if = "Value::is_null")]
    pub reason_args: Value,
    #[serde(rename = "timeoutMs")]
    pub timeout_ms: u64,
    /// The line the card offers for a one-time code, when it offers one: what
    /// the page may type in and how much. Absent on the plain card — the
    /// page never decides whether a card takes a value, the window does.
    #[serde(rename = "codeAsk", skip_serializing_if = "Option::is_none")]
    pub code_ask: Option<CodeLimits>,
}

/// What a person's turn came back with: what they said, and the code they
/// typed when the card offered a line for one. The code is in no other
/// place — not the page's closing notice, not a record, not a log line.
#[derive(Debug)]
pub struct Handed {
    pub decision: Decision,
    pub code: Option<OneTimeCode>,
}

impl Handed {
    #[must_use]
    pub const fn said(decision: Decision) -> Self {
        Self {
            decision,
            code: None,
        }
    }
}

/// What an agent that asked for a code is told, in the envelope, when the
/// reason it gave named a secret, so the card it got was the plain one and
/// nothing was taken.
pub const CODE_REFUSED_SECRET_REASON: &str = "secret_reason";

/// The error a script gets in text mode when none was taken. The turn went by —
/// the person had the plain card and typed the secret themselves — and there
/// is nothing to go on from: an error, so a `&&` after it stops.
pub const NO_CODE_TAKEN: &str = "no code was taken: the reason names a password, a card number or a security code, which the person types themselves — they had the plain card and the turn is over; look at the screen and go on, and do not ask again";

type HandoffAsker = dyn Fn(&Handoff) -> Handed + Send + Sync;
static HANDOFF_ASKER: OnceLock<Box<HandoffAsker>> = OnceLock::new();

pub fn install_handoff_asker(asker: Box<HandoffAsker>) {
    let _ = HANDOFF_ASKER.set(asker);
}

/// [`persons_turn`], with the reason in the page's own words: `key`
/// and `args` for the page, `reason` for a reader that has only the words.
/// The window's own hand-overs (a covered press) never ask for a code.
#[must_use]
pub fn handoff_said(reason: &str, key: &'static str, args: Value, timeout_ms: u64) -> Decision {
    hand_over(&Handoff {
        id: next_id(),
        reason: reason.to_string(),
        reason_key: Some(key),
        reason_args: args,
        timeout_ms,
        code_ask: None,
    })
    .decision
}

/// Give the desk to the person and wait for their word. With nobody to
/// hand to, the answer is a refusal — the work does not pretend it went on.
fn hand_over(ask: &Handoff) -> Handed {
    HANDOFF_ASKER
        .get()
        .map_or(Handed::said(Decision::Refused), |asker| asker(ask))
}

/// What a person's turn that the person finished came to: the plain answer, a
/// code the person typed, or — when a code was asked for under a reason that
/// names a secret — nothing typed, the person having had the plain card. The
/// code is in no place but here until it is typed into its field.
#[derive(Debug)]
pub enum Turn {
    Plain(Value),
    Code { reason: String, code: OneTimeCode },
    NoCode { reason: String },
}

/// Give the desk to the person, as a `handoff` command asks, and wait for
/// what they do with it. The card has a line for a code only when the agent
/// asked for one and its reason does not name a secret; every other turn is
/// the plain card. A cancel and a silence read the same either way.
pub fn persons_turn(params: &Value) -> Result<Turn, ComputerUseError> {
    persons_turn_through(params, &hand_over)
}

/// [`persons_turn`] with whoever asks the person handed in — the window's
/// asker in the app, a script in a test.
fn persons_turn_through(
    params: &Value,
    over: &dyn Fn(&Handoff) -> Handed,
) -> Result<Turn, ComputerUseError> {
    let reason = params
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let timeout = handoff_ms(params.get("timeoutMs").and_then(Value::as_u64));
    let asked_code = params.get("askCode").and_then(Value::as_bool) == Some(true);
    let handed = over(&Handoff {
        id: next_id(),
        reason: reason.to_string(),
        reason_key: None,
        reason_args: Value::Null,
        timeout_ms: timeout,
        code_ask: (asked_code && !reason_names_a_secret(reason)).then_some(CodeLimits::TABLE),
    });
    match handed.decision {
        Decision::Allowed => Ok(match (asked_code, handed.code) {
            (true, Some(code)) => Turn::Code {
                reason: reason.to_string(),
                code,
            },
            (true, None) => Turn::NoCode {
                reason: reason.to_string(),
            },
            (false, _) => Turn::Plain(serde_json::json!({ "resumed": true, "reason": reason })),
        }),
        Decision::Refused => Err(ComputerUseError::new(
            error_code::CONFIRMATION_REFUSED,
            format!("the person cancelled the handoff ({reason})"),
        )),
        Decision::TimedOut => Err(ComputerUseError::new(
            error_code::CONFIRMATION_TIMEOUT,
            format!("nobody took over within {timeout} ms ({reason})"),
        )),
    }
}

/// What the page is told when a person's turn is over — who, and how it
/// ended. Never what was typed.
#[must_use]
pub fn closed_said(id: &str, decision: Decision) -> Value {
    serde_json::json!({ "id": id, "decision": decision })
}

#[must_use]
pub fn next_id() -> String {
    let mut held = NEXT_ID
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *held += 1;
    format!("confirm-{}-{}", std::process::id(), *held)
}

fn open_with(id: &str, takes_code: bool) -> mpsc::Receiver<Reply> {
    let (reply, receiver) = mpsc::channel();
    PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert_with(HashMap::new)
        .insert(id.to_string(), Waiting { reply, takes_code });
    receiver
}

/// Open a question: the receiver the asker waits on.
#[must_use]
pub fn open(id: &str) -> mpsc::Receiver<Reply> {
    open_with(id, false)
}

/// Open a person's turn: with a line for a code when the card offers one.
#[must_use]
pub fn open_handoff(card: &Handoff) -> mpsc::Receiver<Reply> {
    open_with(&card.id, card.code_ask.is_some())
}

/// The person's answer to a question — false when no such question waits. A
/// card with a line for a code takes a cancel, never a bare "done": that is
/// left standing for the code it asked for.
pub fn answer(id: &str, allow: bool) -> bool {
    let mut pending = PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(pending) = pending.as_mut() else {
        return false;
    };
    if allow && pending.get(id).is_some_and(|waiting| waiting.takes_code) {
        return false;
    }
    pending
        .remove(id)
        .is_some_and(|waiting| waiting.reply.send(Reply::Said(allow)).is_ok())
}

/// What became of a code the person typed on a card's line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CodeVerdict {
    /// The code is on its way to the handoff that waits, once: the window
    /// types it into the field that handoff named, and the agent is told how
    /// many characters went in.
    Delivered,
    /// What was typed is not a code: the card stays, the person types again.
    Invalid,
    /// No card with a line waits under that id — answered, timed out, or a
    /// card that asks yes or no.
    Gone,
}

/// The person's code for a card that offers a line for one. What is typed is
/// judged here, by core's one rule; a wrong code leaves the card standing, a
/// right one goes to the handoff that waits, once, and closes the card. A card
/// that asks yes or no is never answered by a code.
pub fn answer_code(id: &str, typed: &str) -> CodeVerdict {
    let mut pending = PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(pending) = pending.as_mut() else {
        return CodeVerdict::Gone;
    };
    if !pending.get(id).is_some_and(|waiting| waiting.takes_code) {
        return CodeVerdict::Gone;
    }
    let Ok(code) = OneTimeCode::parse(typed) else {
        return CodeVerdict::Invalid;
    };
    let Some(waiting) = pending.remove(id) else {
        return CodeVerdict::Gone;
    };
    if waiting.reply.send(Reply::Code(code)).is_ok() {
        CodeVerdict::Delivered
    } else {
        CodeVerdict::Gone
    }
}

/// How many questions are open now — what `status` says, so a caller that
/// has gone (a bench run past its budget) waits for them before it looks.
#[must_use]
pub fn open_questions() -> usize {
    PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .map_or(0, HashMap::len)
}

/// Whether the person is being asked something — a press's question or the
/// desk's handoff. While they are, no other action goes (§1.5): one sent
/// meanwhile could answer the question for them.
#[must_use]
pub fn asking() -> bool {
    PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|pending| !pending.is_empty())
}

/// Whether a card with a line for a code stands: the person is typing
/// something that shows in clear, and no picture of the display may be taken
/// while it does.
#[must_use]
pub fn taking_a_code() -> bool {
    PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|pending| pending.values().any(|waiting| waiting.takes_code))
}

/// Wait for the answer, for at most the table.
#[must_use]
pub fn wait(receiver: &mpsc::Receiver<Reply>, timeout: Duration) -> Decision {
    wait_handed(receiver, timeout).decision
}

/// [`wait`] for a person's turn: what they said, and the code they typed
/// when the card had a line for one.
#[must_use]
pub fn wait_handed(receiver: &mpsc::Receiver<Reply>, timeout: Duration) -> Handed {
    const POLL: Duration = Duration::from_millis(50);
    let effective =
        crate::computer_use::remaining_request_duration().map_or(timeout, |left| timeout.min(left));
    let deadline = std::time::Instant::now() + effective;
    loop {
        if crate::computer_use::caller_disconnected() || crate::computer_use::request_expired() {
            return Handed::said(Decision::TimedOut);
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return match receiver.try_recv() {
                Ok(Reply::Said(true)) => Handed::said(Decision::Allowed),
                Ok(Reply::Said(false)) => Handed::said(Decision::Refused),
                Ok(Reply::Code(code)) => Handed {
                    decision: Decision::Allowed,
                    code: Some(code),
                },
                Err(_) => Handed::said(Decision::TimedOut),
            };
        }
        match receiver.recv_timeout(left.min(POLL)) {
            Ok(Reply::Said(true)) => return Handed::said(Decision::Allowed),
            Ok(Reply::Said(false)) => return Handed::said(Decision::Refused),
            Ok(Reply::Code(code)) => {
                return Handed {
                    decision: Decision::Allowed,
                    code: Some(code),
                };
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Handed::said(Decision::TimedOut),
        }
    }
}

/// Forget a question nobody will answer any more.
pub fn close(id: &str) {
    if let Some(pending) = PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
    {
        pending.remove(id);
    }
}

/// Put the question to the person and wait. With nobody to ask, the answer
/// is a refusal — a press is never let through on silence.
#[must_use]
pub fn ask(kind: ConfirmKind, label: &str, verb: &str) -> Decision {
    // Their yes to a money step stands for the control its card named. One that
    // says something else, or deletes, is asked about in its own words.
    if kind != ConfirmKind::Delete && allowed_at_the_gate(label) {
        return Decision::Allowed;
    }
    ask_within(COMPUTER_CONFIRM_TIMEOUT_MS, kind, label, verb)
}

/// [`ask`], with a card that stands `limit_ms` at most.
#[must_use]
pub(crate) fn ask_within(limit_ms: u64, kind: ConfirmKind, label: &str, verb: &str) -> Decision {
    if crate::computer_use::caller_disconnected() || crate::computer_use::request_expired() {
        return Decision::TimedOut;
    }
    let timeout_ms =
        crate::computer_use::remaining_request_ms().map_or(limit_ms, |left| limit_ms.min(left));
    let ask = Ask {
        id: next_id(),
        kind,
        label: label.to_string(),
        verb: verb.to_string(),
        timeout_ms,
    };
    ASKER.get().map_or(Decision::Refused, |asker| asker(&ask))
}

/// Put a `question` about a press in a page, away from the threads commands
/// run on, for [`BROWSER_ASK_MS`] at most. It ends when its command does: the
/// card of a caller that has left is taken away, and a late yes presses
/// nothing.
pub(crate) async fn ask_apart(question: impl FnOnce() -> Decision + Send + 'static) -> Decision {
    struct Caller(Arc<AtomicBool>);
    impl Drop for Caller {
        fn drop(&mut self) {
            self.0.store(false, Ordering::SeqCst);
        }
    }
    let waits = Arc::new(AtomicBool::new(true));
    let _caller = Caller(Arc::clone(&waits));
    let asked = std::time::Instant::now();
    tauri::async_runtime::spawn_blocking(move || {
        let _scope = crate::computer_use::enter_request_scope(asked, BROWSER_ASK_MS, move || {
            waits.load(Ordering::SeqCst)
        });
        question()
    })
    .await
    .unwrap_or(Decision::TimedOut)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_policy_names_the_words_for_the_kinds_that_ask() {
        let all = Policy::default();
        let words = all.guard_words().expect("three kinds ask");
        assert!(
            words["payment"]
                .as_array()
                .is_some_and(|list| list.iter().any(|w| w == "결제"))
        );
        assert!(
            words["delete"]
                .as_array()
                .is_some_and(|list| list.iter().any(|w| w == "delete"))
        );
        let none = Policy {
            payment: false,
            transfer: false,
            delete: false,
        };
        assert_eq!(none.guard_words(), None, "nothing guarded, nothing sent");
        // A walk nobody is watching guards every kind whatever the person
        // chose, and hands the press back as any walk does; the person's
        // choice stands for a press they are asked about and for a walk they
        // started themselves.
        assert_eq!(
            Asking::Unwatched
                .guards(none)
                .guard_words()
                .and_then(|words| words.as_object().map(serde_json::Map::len)),
            Some(ConfirmKind::ALL.len()),
        );
        assert_eq!(Asking::HandBack.guards(none), none);
        assert_eq!(Asking::Person.guards(none), none);
        assert!(Asking::Unwatched.hands_back() && Asking::HandBack.hands_back());
        assert!(!Asking::Person.hands_back());
        let only_transfer = Policy {
            payment: false,
            transfer: true,
            delete: false,
        };
        // A recipe's money step is asked about while either kind that moves money
        // is, whatever its control says: as the one it says, if that is asked.
        let only_delete = Policy {
            delete: true,
            ..none
        };
        for (policy, said, kind) in [
            (all, "결제하기", Some(ConfirmKind::Payment)),
            (all, "송금하기", Some(ConfirmKind::Transfer)),
            (all, "다음", Some(ConfirmKind::Payment)),
            (only_transfer, "결제하기", Some(ConfirmKind::Transfer)),
            (only_transfer, "다음", Some(ConfirmKind::Transfer)),
            (only_delete, "송금 내역 삭제", None),
            (none, "송금하기", None),
        ] {
            assert_eq!(policy.money_kind(said), kind, "{policy:?}: {said}");
        }
        let words = only_transfer.guard_words().expect("one kind");
        assert!(words.get("payment").is_none() && words.get("transfer").is_some());
        assert!(
            only_transfer.asks(ConfirmKind::Transfer) && !only_transfer.asks(ConfirmKind::Payment)
        );
    }

    #[test]
    fn a_question_is_answered_by_id_or_times_out_and_silence_refuses() {
        // An open question refuses every action in this binary.
        let _hand = crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = next_id();
        let receiver = open(&id);
        assert!(asking(), "an open question is the person's attention");
        assert!(!answer("no-such-question", true));
        assert!(answer(&id, true));
        assert!(!asking(), "an answered question is closed");
        assert_eq!(
            wait(&receiver, Duration::from_millis(50)),
            Decision::Allowed
        );

        let id = next_id();
        let receiver = open(&id);
        assert!(answer(&id, false));
        assert_eq!(
            wait(&receiver, Duration::from_millis(50)),
            Decision::Refused
        );

        let id = next_id();
        let receiver = open(&id);
        assert_eq!(
            wait(&receiver, Duration::from_millis(10)),
            Decision::TimedOut
        );
        close(&id);
        assert!(!answer(&id, true), "a closed question takes no answer");
        assert_eq!(
            ask(ConfirmKind::Payment, "Pay", "mouse-click"),
            Decision::Refused,
            "nobody installed to ask"
        );
    }

    /// An agent's own browser press leaves what the settings ask about to the
    /// person, and goes to its page with their yes. One behind an act not yet
    /// read, and a walk's, are refused as before with nobody asked, and a step
    /// of neither kind is told nothing.
    #[test]
    fn an_agents_own_browser_press_is_the_persons_to_allow() {
        let _hand = one_hand();
        let held = serde_json::json!({
            "ok": false, "code": crate::cmd::browser::HELD_PRESS, "kind": "delete", "said": "모두 삭제",
            "site": "shop.example",
        });
        let press = || async {
            let mut request = serde_json::json!({});
            hold_press(&mut request);
            left_to_person(&held);
            (request, waits_for_person())
        };
        // One switch is off for this one press alone: other tests read them too.
        let persons = policy();
        set_policy(Policy {
            payment: false,
            ..Policy::default()
        });
        let ((told, waits), left) = tauri::async_runtime::block_on(may_ask(None, press()));
        set_policy(persons);
        let kinds: Vec<&Value> = told["held"].as_array().expect("rows").iter().collect();
        assert_eq!(
            kinds.iter().map(|row| &row["kind"]).collect::<Vec<_>>(),
            ["transfer", "delete"],
            "the kinds the settings ask about"
        );
        assert!(told["asks"]["allowed"].is_null(), "{told}");
        assert_eq!(told["asks"]["own"][0], "localhost");
        let asked = HeldPress {
            kind: ConfirmKind::Delete,
            said: "모두 삭제".to_string(),
            site: "shop.example".to_string(),
        };
        assert!(waits && left.as_ref() == Some(&asked), "{left:?}");

        tauri::async_runtime::block_on(async {
            let ((told, _), _) = may_ask(Some(&asked), press()).await;
            assert_eq!(told["asks"]["allowed"], "모두 삭제");

            let behind = behind_unread(Some(Unread::Written), press());
            let walk = holding(policy(), press());
            for ((told, waits), left) in [may_ask(None, behind).await, may_ask(None, walk).await] {
                assert!(told["held"].is_array() && told["asks"].is_null(), "{told}");
                assert!(!waits && left.is_none(), "{left:?}");
            }
            assert_eq!(press().await, (serde_json::json!({}), false));

            // A saved recipe's step: the same rule, and the walk's own words.
            let ((told, _), _) = may_ask(None, recorded(true, press())).await;
            assert!(
                told["held"].is_array() && told["asks"]["allowed"].is_null(),
                "{told}"
            );
            assert_eq!(unread(), None);
        });
    }

    /// A money step its Flow's gate has let through is held back by no page —
    /// but on a walk nobody is watching.
    #[test]
    fn a_step_past_its_money_gate_is_held_only_on_an_unwatched_walk() {
        let told = || {
            let mut request = serde_json::json!({});
            hold_press(&mut request);
            request
        };
        let stepping = || tauri::async_runtime::block_on(may_ask(None, async { told() })).0;
        assert!(stepping()["held"].is_array());
        let through = || past_the_gate(None, stepping);
        assert_eq!(through(), (serde_json::json!({}), false));
        let (unwatched, _) = holding_here(policy(), through);
        assert!(unwatched["held"].is_array(), "{unwatched}");
        went_out();
        assert!(past_the_gate(None, went_out).1 && !past_the_gate(None, || ()).1);
    }

    /// Read for the person's card, a money step's press is held whatever the walk
    /// is told and whatever they are asked about: no page may go on with it. Then
    /// it is sent with what they allowed.
    #[test]
    fn a_money_step_is_read_unpressed_and_sent_with_what_the_person_allowed() {
        let told = || {
            let mut request = serde_json::json!({});
            hold_press(&mut request);
            request
        };
        let nothing = Policy {
            payment: false,
            transfer: false,
            delete: false,
        };
        let page = serde_json::json!({
            "kind": "payment", "said": "다음", "site": "shop.example",
        });
        let every = |allowed: Value| serde_json::json!({ "allowed": allowed, "every": true });
        let (asked, held) = read_at_the_gate(|| {
            assert!(only_read());
            let stepping = may_ask(None, async { told() });
            let told = [
                told(),
                tauri::async_runtime::block_on(stepping).0,
                holding_here(nothing, told),
            ];
            left_to_person(&page);
            told
        });
        for request in asked {
            let rows = request["held"].as_array().map_or(0, Vec::len);
            assert_eq!(rows, ConfirmKind::ALL.len(), "{request}");
            assert_eq!(request["asks"], every(Value::Null));
        }
        assert_eq!(held.map(|held| held.said).as_deref(), Some("다음"));
        assert!(!only_read() && read_at_the_gate(|| ()).1.is_none());
        let (sent, _) = past_the_gate(Some("다음".into()), || {
            assert!(!only_read());
            told()
        });
        assert_eq!(sent["asks"], every("다음".into()));
    }

    /// The card of a command whose caller has left goes away by itself, and a
    /// yes that comes after is nobody's. One that waits hears the answer.
    #[test]
    fn a_question_about_a_page_ends_with_the_command_that_asked_it() {
        let _hand = one_hand();
        for stays in [true, false] {
            let id = next_id();
            let _open = Open(id.clone());
            let (ended, heard) = mpsc::channel();
            let receiver = open(&id);
            let asked = id.clone();
            let question = move || {
                let decision = wait(&receiver, Duration::from_secs(60));
                close(&asked);
                let _ = ended.send(decision);
                decision
            };
            tauri::async_runtime::block_on(async {
                let asking = ask_apart(question);
                if stays {
                    assert!(answer(&id, true));
                    assert_eq!(asking.await, Decision::Allowed);
                } else {
                    let left = tokio::time::timeout(Duration::from_millis(100), asking).await;
                    assert!(left.is_err(), "nobody has answered");
                }
            });
            let decision = heard.recv_timeout(Duration::from_secs(10));
            let wanted = if stays {
                Decision::Allowed
            } else {
                Decision::TimedOut
            };
            assert_eq!(decision, Ok(wanted), "stays: {stays}");
            assert!(!answer(&id, true), "a yes after the card has gone");
        }
    }

    /// A question that closes itself when its test ends — passed or failed —
    /// so one that fails never leaves the person "being asked" for the tests
    /// that run after it.
    struct Open(String);

    impl Drop for Open {
        fn drop(&mut self) {
            close(&self.0);
        }
    }

    const PERSONS_TURN_FOR_A_CODE: &str = "카카오톡 인증번호";
    const A_CODE: &str = "493021";
    const SOON: Duration = Duration::from_millis(50);

    fn one_hand() -> std::sync::MutexGuard<'static, ()> {
        crate::tests::computer_desktop_wait::ONE_HAND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn card(id: &str, line: bool) -> Handoff {
        Handoff {
            id: id.to_string(),
            reason: PERSONS_TURN_FOR_A_CODE.to_string(),
            reason_key: None,
            reason_args: Value::Null,
            timeout_ms: 1_000,
            code_ask: line.then_some(CodeLimits::TABLE),
        }
    }

    /// A card with a line takes the code the person types, once, and the
    /// handoff that waits holds it for the window to type. A code is no yes
    /// either: it never answers a card that asks yes or no.
    #[test]
    fn a_code_card_takes_one_code_and_then_it_is_gone() {
        let _hand = one_hand();
        let id = next_id();
        let _open = Open(id.clone());
        let receiver = open_handoff(&card(&id, true));
        assert!(
            asking(),
            "a card with a line is the person's attention like any other"
        );
        assert_eq!(answer_code(&id, "493 021"), CodeVerdict::Delivered);
        assert!(!asking(), "a delivered code closes its card");
        let handed = wait_handed(&receiver, SOON);
        assert_eq!(handed.decision, Decision::Allowed);
        assert_eq!(
            handed.code.as_ref().map(OneTimeCode::reveal),
            Some(A_CODE),
            "the code arrives as the person wrote it, groups dropped"
        );
        assert_eq!(
            answer_code(&id, A_CODE),
            CodeVerdict::Gone,
            "a code goes once"
        );

        let asked_yes_or_no = next_id();
        let _yes_or_no = Open(asked_yes_or_no.clone());
        let _waiting = open(&asked_yes_or_no);
        assert_eq!(
            answer_code(&asked_yes_or_no, A_CODE),
            CodeVerdict::Gone,
            "a code is not a yes"
        );
        assert!(
            asking(),
            "the card that asks yes or no is still waiting for its person"
        );
    }

    /// What is typed that is not a code leaves the card standing, so the
    /// person types again; nothing is refused for good.
    #[test]
    fn a_wrong_code_leaves_the_card_open_and_the_next_one_is_taken() {
        let _hand = one_hand();
        let id = next_id();
        let _open = Open(id.clone());
        let receiver = open_handoff(&card(&id, true));
        for typed in ["", "12", "12!456", "12345678901"] {
            assert_eq!(
                answer_code(&id, typed),
                CodeVerdict::Invalid,
                "{typed:?} is not a code"
            );
            assert!(asking(), "a wrong code does not close the card: {typed:?}");
        }
        assert_eq!(answer_code(&id, A_CODE), CodeVerdict::Delivered);
        assert_eq!(
            wait_handed(&receiver, SOON).code.map(|code| code.chars()),
            Some(6)
        );
    }

    /// A bare "done" is the person saying they did a thing on their own
    /// device; on a card that asked for a code it says nothing the window
    /// can type, so only a code or a cancel closes it.
    #[test]
    fn a_bare_done_cannot_stand_in_for_a_code_but_a_cancel_can() {
        let _hand = one_hand();
        let id = next_id();
        let _open = Open(id.clone());
        let receiver = open_handoff(&card(&id, true));
        assert!(!answer(&id, true), "'done' is not a code");
        assert!(asking(), "a refused 'done' leaves the card standing");
        assert!(answer(&id, false), "a cancel closes a card with a line");
        assert_eq!(wait_handed(&receiver, SOON).decision, Decision::Refused);
        assert!(!asking());
    }

    /// Silence is a timeout with nothing in its hand; the card is forgotten
    /// and takes no late code.
    #[test]
    fn silence_on_a_code_card_is_a_timeout_with_no_code() {
        let _hand = one_hand();
        let id = next_id();
        let _open = Open(id.clone());
        let receiver = open_handoff(&card(&id, true));
        let handed = wait_handed(&receiver, Duration::from_millis(10));
        assert_eq!(handed.decision, Decision::TimedOut);
        assert!(handed.code.is_none(), "silence carries no code");
        close(&id);
        assert_eq!(
            answer_code(&id, A_CODE),
            CodeVerdict::Gone,
            "a card that timed out takes no late code"
        );
    }

    /// What the page is told: the limits it may show, from the window's one
    /// table, on the card that has a line and on no other.
    #[test]
    fn what_the_page_is_told_carries_the_limits_and_never_a_value() {
        let with_line = serde_json::to_value(card("confirm-1-1", true)).expect("a card is data");
        assert_eq!(
            with_line["codeAsk"],
            serde_json::json!({ "min": 4, "max": 10, "typedMax": 20 })
        );
        let plain = serde_json::to_value(card("confirm-1-2", false)).expect("a card is data");
        assert!(
            plain.get("codeAsk").is_none(),
            "the plain card has no line: {plain}"
        );
        assert!(
            !with_line.to_string().contains(A_CODE),
            "no value rides on a card"
        );
    }

    /// The page hears who and how it ended, and nothing a person typed.
    #[test]
    fn the_closing_notice_names_the_card_and_how_it_ended_and_nothing_else() {
        assert_eq!(
            closed_said("confirm-1-1", Decision::Allowed),
            serde_json::json!({ "id": "confirm-1-1", "decision": "allowed" })
        );
    }

    fn asked_with(
        params: &Value,
        answer: impl Fn(&Handoff) -> Handed,
    ) -> (Result<Turn, ComputerUseError>, Vec<Handoff>) {
        let seen = Mutex::new(Vec::new());
        let result = persons_turn_through(params, &|card| {
            seen.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(card.clone());
            answer(card)
        });
        let seen = seen
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (result, seen)
    }

    /// The line is offered when an agent asks for it and the reason does not
    /// name a secret; every other turn is the plain card it always was.
    #[test]
    fn a_reason_naming_a_secret_gets_the_card_without_the_line() {
        let mut shown = Vec::new();
        for (reason, asks) in [
            ("카카오톡 인증번호", true),
            ("일회용 비밀번호(OTP)", true),
            ("비밀번호", true),
            ("the card number", true),
            ("CVC", true),
            ("카카오톡 인증번호", false),
        ] {
            let params = if asks {
                serde_json::json!({ "reason": reason, "askCode": true })
            } else {
                serde_json::json!({ "reason": reason })
            };
            let (answered, cards) = asked_with(&params, |_| Handed::said(Decision::Allowed));
            assert!(answered.is_ok(), "{reason}: {answered:?}");
            shown.push((
                reason,
                asks,
                cards.iter().all(|card| card.code_ask.is_some()),
            ));
        }
        assert_eq!(
            shown,
            [
                ("카카오톡 인증번호", true, true),
                ("일회용 비밀번호(OTP)", true, true),
                ("비밀번호", true, false),
                ("the card number", true, false),
                ("CVC", true, false),
                ("카카오톡 인증번호", false, false),
            ],
            "(reason, asked for a code, the card had a line)"
        );
    }

    fn handed_a_code(_card: &Handoff) -> Handed {
        Handed {
            decision: Decision::Allowed,
            code: OneTimeCode::parse("493 021").ok(),
        }
    }

    /// The code is what the turn comes to for the handoff that asked for it —
    /// once, held for the window to type — and never an answer: a turn that
    /// asked for no code is never handed one, and the plain answer is the
    /// plain one.
    #[test]
    fn a_code_comes_back_as_the_turn_of_the_handoff_that_asked_for_it_and_no_other() {
        let asked = serde_json::json!({ "reason": PERSONS_TURN_FOR_A_CODE, "askCode": true });
        let (answered, _) = asked_with(&asked, handed_a_code);
        assert!(
            matches!(
                &answered,
                Ok(Turn::Code { reason, code })
                    if reason == PERSONS_TURN_FOR_A_CODE && code.reveal() == A_CODE && code.chars() == 6
            ),
            "{answered:?}"
        );
        let plain = serde_json::json!({ "reason": PERSONS_TURN_FOR_A_CODE });
        let (answered, _) = asked_with(&plain, handed_a_code);
        assert!(
            matches!(
                &answered,
                Ok(Turn::Plain(answer))
                    if *answer == serde_json::json!({ "resumed": true, "reason": PERSONS_TURN_FOR_A_CODE })
            ),
            "a turn that asked for no code hands none over: {answered:?}"
        );
    }

    /// A reason that names a secret got the plain card; nothing was typed, and
    /// the turn says so — whoever answers for the agent says what it must.
    #[test]
    fn an_agent_that_asked_for_a_secret_is_told_no_code_was_taken() {
        let asked = serde_json::json!({ "reason": "비밀번호를 입력", "askCode": true });
        let (answered, _) = asked_with(&asked, |_| Handed::said(Decision::Allowed));
        assert!(
            matches!(&answered, Ok(Turn::NoCode { reason }) if reason == "비밀번호를 입력"),
            "{answered:?}"
        );
    }

    /// A cancel and a silence read the same whether or not the card had a
    /// line: the codes and the messages of the plain turn.
    #[test]
    fn a_card_with_a_line_answers_a_cancel_and_a_silence_as_the_plain_card_does() {
        for decision in [Decision::Refused, Decision::TimedOut] {
            let said = |params: Value| {
                let (answered, _) = asked_with(&params, |_| Handed::said(decision));
                answered.err().map(|error| (error.code, error.message))
            };
            let plain = said(serde_json::json!({ "reason": "2FA", "timeoutMs": 180_000 }));
            let coded =
                said(serde_json::json!({ "reason": "2FA", "timeoutMs": 180_000, "askCode": true }));
            assert!(
                plain.is_some(),
                "{decision:?} is an error for the plain card"
            );
            assert_eq!(coded, plain, "{decision:?}");
        }
    }

    /// One round of a card with a line, as the window plays it: opened, a code
    /// judged and handed over (or a cancel, or silence), and the entry gone.
    fn one_card(round: u32) {
        let id = next_id();
        let receiver = open_handoff(&card(&id, true));
        match round % 3 {
            0 => assert_eq!(answer_code(&id, "493 021"), CodeVerdict::Delivered),
            1 => assert!(answer(&id, false)),
            _ => close(&id),
        }
        let handed = wait_handed(&receiver, Duration::from_millis(1));
        assert_eq!(
            handed.code.is_some(),
            round.is_multiple_of(3),
            "only a delivered code carries one"
        );
        close(&id);
    }

    /// Cards come and go by the thousand over a long session; each leaves
    /// nothing in the table.
    #[test]
    fn ten_thousand_cards_leave_the_table_empty() {
        let _hand = one_hand();
        for round in 0..10_000 {
            one_card(round);
        }
        assert_eq!(open_questions(), 0, "a card left its entry behind");
        assert!(!asking());
    }

    /// A measurement, not a gate (t-40807): what one card with a line costs the
    /// window — its entry opened, a code judged and handed over, the entry
    /// gone — and what the rule costs once per handoff, in microseconds; and
    /// what ten thousand cards leave in the table and in memory. Run as it is
    /// and under `taskpolicy -b` (the efficiency cores):
    ///
    ///   cargo test -p zerocode-shell --bin zerocode-shell -- --ignored --nocapture a_card_with_a_line_costs
    #[test]
    #[ignore = "a measurement, not a gate"]
    fn a_card_with_a_line_costs_microseconds_and_leaves_nothing_behind() {
        let _hand = one_hand();
        const ROUNDS: u32 = 10_000;
        const RULE_CALLS: u32 = 100_000;
        let rss_kib = || -> u64 {
            let out = crate::proc::quiet_command("ps")
                .args(["-o", "rss=", "-p", &std::process::id().to_string()])
                .output()
                .expect("ps");
            String::from_utf8_lossy(&out.stdout)
                .trim()
                .parse()
                .unwrap_or(0)
        };
        let micros = |began: std::time::Instant, calls: u32| {
            began.elapsed().as_secs_f64() * 1_000_000.0 / f64::from(calls)
        };
        for round in 0..300 {
            one_card(round);
        }
        let before = rss_kib();
        let began = std::time::Instant::now();
        for round in 0..ROUNDS {
            one_card(round);
        }
        let per_card = micros(began, ROUNDS);
        let after = rss_kib();

        // The plain card, as it was before the line: the same table, a yes.
        let began = std::time::Instant::now();
        for _ in 0..ROUNDS {
            let id = next_id();
            let receiver = open(&id);
            assert!(answer(&id, true));
            assert_eq!(wait(&receiver, Duration::from_millis(1)), Decision::Allowed);
        }
        let per_plain = micros(began, ROUNDS);

        let began = std::time::Instant::now();
        let mut named = 0_u32;
        for _ in 0..RULE_CALLS {
            named += u32::from(reason_names_a_secret(std::hint::black_box(
                PERSONS_TURN_FOR_A_CODE,
            )));
        }
        let per_reason = micros(began, RULE_CALLS);
        let began = std::time::Instant::now();
        let mut judged = 0_u32;
        for _ in 0..RULE_CALLS {
            judged += u32::from(OneTimeCode::parse(std::hint::black_box("493 021")).is_ok());
        }
        let per_code = micros(began, RULE_CALLS);
        assert_eq!((named, judged), (0, RULE_CALLS));
        println!(
            "HANDOFF_CARD_NUMBERS {}",
            serde_json::json!({
                "rounds": ROUNDS,
                "microsPerPlainCard": (per_plain * 100.0).round() / 100.0,
                "microsPerCardWithLine": (per_card * 100.0).round() / 100.0,
                "microsPerReasonJudged": (per_reason * 1000.0).round() / 1000.0,
                "microsPerCodeJudged": (per_code * 1000.0).round() / 1000.0,
                "openAfter": open_questions(),
                "rssKibBefore": before,
                "rssKibAfter": after,
            })
        );
    }
}
