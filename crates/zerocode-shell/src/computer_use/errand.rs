//! Walking a screen by judgment (docs/design/jev-browser-action-20260917.md
//! §2.3): the screen in front of a walk already numbers every control a person
//! could press, so one of those numbers — chosen by a judgment, never invented
//! by one — is pressed, and what follows is looked at again.
//!
//! It was written as `recover`, for one errand only: a recorded flow that
//! stopped because a step or a check failed. It is named `errand` now because
//! a second errand asks the same question of the same screen, and a module
//! named after the first of two would have to lie about the other:
//!
//! - [`Why::Cleared`] — a recorded walk stopped. One press should let the
//!   stopped step run again, and the document's own re-walk says whether it
//!   did. Two presses at most: a third guess on a screen that did not move
//!   twice is a loop, not a recovery.
//! - [`Why::Goal`] — nothing failed. A goal was named in a person's own words
//!   at a point where the procedure BRANCHES — where what to press next cannot
//!   be written down in advance because it depends on what the screen came
//!   back with. The deterministic run before and after it is the caller's
//!   (a batch, a recipe); this is the one step of it that needed reading.
//!
//! The shape is the repeat's ([`super::repeat`]): this module decides WHETHER
//! and WITH WHAT, and the world it acts on is one narrow seam ([`World`]) a
//! test replaces whole. It walks no step itself — pressing goes down the same
//! door, through the same pin and the same fingerprint, as every other press —
//! and it invents no resume point: for a stopped walk, the step to walk again
//! from is the one the report already computed (`RecipeStop::resumes_after`).
//!
//! Four things are load-bearing and each has a test of its own:
//!
//! 1. **A stop is cleared only where clearing means what it says.**
//!    `StepFailed` and `CheckFailed` resume AT the step that stopped. Every
//!    other stop either belongs to a person, was set by one, or resumes after
//!    the stopped step — and walking on from there after an unrelated press
//!    would skip work the recipe asked for. A goal is not a stop and is not
//!    read through that gate at all.
//! 2. **Money is never walked by judgment.** A document that moves money is
//!    barred whatever its policy, a `guarded` Flow is barred whatever its
//!    steps, and a goal walk — which has no document to read a money step out
//!    of — is barred from the money door by the same gate, since it reaches
//!    the door through the same [`barred`].
//! 3. **Pressing is not succeeding.** The row says what was chosen and, apart
//!    from it, whether what followed got past what was in the way.
//! 4. **A screen that does not move is where a walk stops.** Every errand
//!    keeps it: the numbers already spent are the numbers spent ON THIS
//!    SCREEN, they are offered again the moment the screen moves, and two
//!    presses that change nothing end the walk. That, not the step budget, is
//!    what makes an unattended walk terminate.

use std::time::Duration;

use serde_json::{Value, json};
use zerocode_core::branching::{BranchAsk, NextStep};
use zerocode_core::computer_flow::{FlowSpec, Policy};
use zerocode_core::computer_recipe::{RecipeLine, RecipeStop, RecipeTool};
use zerocode_core::computer_use::{WALK_WAIT_LIMIT, walk_words};
use zerocode_core::guarded::{ControlKind, kind_of};
use zerocode_core::jev::promote::SEAT_RECORDING;
use zerocode_core::jev::summary::{
    AGREED, AT, CANDIDATES_SEEN, CANDIDATES_SIGNAL, ELAPSED_MS, MODEL,
};
use zerocode_core::jev::{BROWSER, DESKTOP, EMULATOR, JevMode, JevUse, SCREEN_APPLY_DEADLINE_MS};
use zerocode_core::screen_action::{
    ActionAsk, ActionChoice, ActionLook, ActionRead, Beside, Chosen, Guard, MORE_CONTROLS,
    Navigation, Observe, SCREEN_ACTION_RUBRIC_VERSION, SUBMIT, Stopped, TYPE_TEXT, Where, ask_from,
    ask_with, option_of, snapshot, submitted_line, typed_line,
};

pub use branch::{Branching, Compared, Saved};

/// How long one judgment may hold a walk: the screen seats' own wall, read
/// from the use table that judges a rising seat against it
/// ([`SCREEN_APPLY_DEADLINE_MS`]) rather than spelled again here. A judgment
/// that has not answered by then is slower than the fallback it would
/// replace, and the stage that waits and the judge that reads the wait have
/// to be reading one number.
pub const ACTION_DEADLINE: Duration = Duration::from_millis(SCREEN_APPLY_DEADLINE_MS);

/// How long a walk waits for a judge that said it is rate-limited and named no
/// time (t-198466): one short backoff, taken once.
pub const RATE_LIMIT_BACKOFF: Duration = Duration::from_secs(2);

/// The longest a walk waits for a judge's rate limit. A judge that asks for
/// more is not waited for: the walk ends as it always did, its row and its
/// answer carry the time the judge asked, and the caller decides when to ask
/// again.
pub const RATE_LIMIT_WAIT_CAP: Duration = Duration::from_secs(20);

/// How many numbers one walk may spend clearing one stop. Two, because a
/// third guess on a screen that did not move twice is a loop, not a recovery.
pub const MAX_RECOVERY_ATTEMPTS: usize = 2;

/// How many presses in a row may leave the screen exactly as it was before a
/// walk gives up on it. Two — [`MAX_RECOVERY_ATTEMPTS`]' own reason, kept for
/// every errand: a second guess is worth making, a third on a screen that has
/// not moved twice is a loop. How many presses a goal walk may spend in all
/// is the verb's, measured and clamped there
/// (`zerocode_core::computer_use::WALK_STEPS_DEFAULT`); this is the rule that
/// ends a walk before that number is anywhere near reached.
pub const SAME_SCREEN_LIMIT: usize = MAX_RECOVERY_ATTEMPTS;

/// How long the caller's words may still take to come once the judge says
/// `done`. Of eight documents a press brought on public pages, seven drew the
/// last of their words within 1.6 s of the first and one took 5.4 s
/// (2026-12-23).
const UNTIL_COMES_WITHIN: Duration = Duration::from_secs(5);
/// How long a screen the judge saw no way on from is read again for more: the
/// two seconds a window is given for a page to come ([`desk`]).
const SCREEN_DRAWS_ON_WITHIN: Duration = Duration::from_secs(2);
/// The rest between two readings of a screen that may still be drawing.
const DRAWING_READ_AGAIN: Duration = Duration::from_millis(100);

/// The seat a surface's judgments sit in, and whose ledger they are written
/// to — the Jev use table's rows, never a name spelled here.
#[must_use]
pub const fn seat_of(surface: Surface) -> &'static JevUse {
    match surface {
        Surface::Page => &BROWSER,
        Surface::Desk => &DESKTOP,
        Surface::Phone => &EMULATOR,
    }
}

/// Which screen a walk is looking at. The two have separate seats on the
/// settings card because what they send is different in kind, not because the
/// question differs — it does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// A browser pane.
    Page,
    /// The desktop's accessibility tree.
    Desk,
    /// A mobile accessibility tree, with independent consent.
    Phone,
}

/// What the person set for this surface's seat. The ladder is the routing
/// card's, because it is the same question: does anything go to the vendor,
/// and may it change what the product does. `off` asks nothing and is what an
/// unknown word reads as; `shadow` asks and records while the walk goes
/// exactly as it would have, `on` presses what it chose, and `auto` presses
/// where its seat stands acting — a goal walk from the first step, until the
/// seat's own marks take it back, and a stopped walk's clearing only once the
/// judge raised the seat (t-13091).
pub type Mode = JevMode;

/// What a judgment answered.
#[derive(Debug, Clone, PartialEq)]
pub enum Judged {
    /// A validated answer to every head that was asked: the action over the
    /// set it offered, the field when the action is to type, and what the
    /// observation heads chose.
    Chose(ActionRead),
    /// Nothing usable, named by the ledger's own failure token
    /// (`no_key`, `timeout`, `schema`, `unauthorized`, `http_503`, …).
    Refused(String),
}

/// What asking a judgment cost at the Jev door — the wire's own account.
pub use crate::systemone::Spent;

/// How a walk is asked to go beyond today's loop — switches the caller sets,
/// every one off by default, so a walk asked plainly is today's walk to the
/// byte ([`run`] is [`run_with`] under these).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Options {
    /// Overlap the next judgment with the press before it (t-6132 S2): the
    /// moment a goal walk's press is taken, the next question is asked of
    /// the screen as it was — the last look, with the pressed number spent
    /// and its legend among `pressed` — on a thread of its own, while the
    /// press lands and the next look is taken. When that look asks the same
    /// question to the byte, the answer in flight is used and the walk
    /// waited only for what the judgment had left; when it does not, the
    /// answer is dropped, its request spent, and the screen is asked afresh.
    /// A press on a link, a screen one more stand from stuck, and a walk
    /// that clears a stop never ask ahead: those walks do not come back to
    /// the same screen.
    ///
    /// A phone asks after its press instead (t-6385): the screen it left is
    /// the one a question begun before the press is about — 10 of 10 such
    /// judgments were dropped on a Settings walk (t-6350) — so a world whose
    /// press waits for its screen to stop changing hands back what it stopped
    /// on ([`World::settled`]), the next question is begun there, and the
    /// full look is taken while it is answered.
    ///
    /// A page asks after its press too, and before its settle (t-9712): its
    /// press answers the moment it is made with the page as the press changed
    /// it ([`World::unsettled`]), the next question is begun there, and the
    /// settle — the fifty quiet milliseconds a press by number waits — is
    /// waited for behind it ([`World::settle`]). A page that did not settle
    /// cancels what was begun, and the walk looks again. A page the press
    /// left as it was pressed begins nothing — its change may come after the
    /// press answered (a result a fetch renders), and a question begun on it
    /// is one the settled page no longer asks — so the look after its settle
    /// asks in turn, one request a step as ever. The browser door settles such
    /// a press before it answers, as a press without the flag does, and
    /// answers the settled page with how it settled (t-9876): that page is the
    /// next step's look, and no settle is left to wait for.
    pub overlap: bool,
    /// The second rung (t-6132 S3): when the seat's judgment is under its
    /// press floor, ask the second reader the walk was handed
    /// ([`run_with`]'s `rescue`) the same closed choice, and press its
    /// number under the seat's own press rule; only when that too is under
    /// the floor, refused, a link, `give_up` or `done` does the walk step
    /// back to the person as it does today. Off, the walk never asks: the
    /// second reader costs a frontier turn.
    ///
    /// It is asked too in place of a judge that says it is rate-limited when
    /// the walk cannot wait for it (t-200652): once for the step, its number
    /// pressed under the same rule, and with the two guards read by the
    /// reader itself, since an answer the judge never gave carries none.
    pub rescue: bool,
    /// The act line the screen seat's graded answers drew, kept beside its
    /// ledger (t-9468, `crate::systemone::act_line`): a plain press asks it
    /// in place of the seat's press floor, and a press that cannot be taken
    /// back still asks nine in ten. `None` — the default, and every seat
    /// whose labels drew no line — presses from the floor as ever.
    pub act_line: Option<u16>,
}

/// What a judgment begun ahead of the walk came to ([`Pending::wait`]): the
/// judge's answer, and what the judge would have said of itself had it been
/// asked in the walk's own turn.
#[derive(Debug, Clone, PartialEq)]
pub struct Done {
    pub judged: Judged,
    pub spent: Option<Spent>,
}

/// A judgment in flight — begun before the walk needed it, waited for only
/// once the walk asks the very question it was begun on.
#[derive(Debug)]
pub struct Pending {
    ask: ActionAsk,
    done: std::sync::mpsc::Receiver<Done>,
    began: std::time::Instant,
}

impl Pending {
    /// A judgment of `ask` whose answer will arrive on `done`.
    #[must_use]
    pub fn new(ask: ActionAsk, done: std::sync::mpsc::Receiver<Done>) -> Self {
        Self {
            ask,
            done,
            began: std::time::Instant::now(),
        }
    }

    /// Whether this is the very question the walk is asking now — the same
    /// state and the same options, to the byte; anything else is another
    /// screen and the answer in flight says nothing about it.
    #[must_use]
    pub fn matches(&self, asked: &ActionAsk) -> bool {
        self.ask == *asked
    }

    /// Milliseconds the judgment has been running ahead of the walk.
    #[must_use]
    pub fn ran_ms(&self) -> u64 {
        u64::try_from(self.began.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// The answer, bounded by the judgment's wall from when it began.
    /// A judge whose thread died is a wire that never answered.
    #[must_use]
    pub fn wait(self) -> Done {
        self.done
            .recv_timeout(ACTION_DEADLINE.saturating_sub(self.began.elapsed()))
            .unwrap_or_else(|error| Done {
                judged: Judged::Refused(
                    match error {
                        std::sync::mpsc::RecvTimeoutError::Timeout => crate::systemone::TIMEOUT,
                        std::sync::mpsc::RecvTimeoutError::Disconnected => {
                            crate::systemone::TRANSPORT
                        }
                    }
                    .to_string(),
                ),
                spent: None,
            })
    }
}

/// Choosing one of the numbers a look handed out — the seam the window's
/// System One wire sits behind and a test replaces.
pub trait ActionJudge {
    fn choose(&mut self, ask: &ActionAsk) -> Judged;

    /// Recheck permission before an answer changes the live surface.
    fn permits_application(&self) -> bool {
        true
    }

    /// A running walk may lose permission; it never gains a new acting seat.
    fn branching_now(&self, configured: Branching) -> Branching {
        configured
    }

    /// Which of a forked step's results is the closest to the goal (t-6044,
    /// `zerocode_core::jev::BRANCHING`) — asked under that seat's own row,
    /// down the same wire. A judge with no comparison to give — a test's that
    /// was handed none — refuses, and the first candidate stands as today.
    fn compare(&mut self, ask: &BranchAsk) -> Compared {
        let _ = ask;
        Compared::Refused(branch::NO_COMPARISON.to_string())
    }

    /// Begin choosing on a thread of the judge's own, for a walk that will
    /// ask this very question next ([`Options::overlap`]). `None` from a
    /// judge that cannot ask ahead — the default — and then the walk asks in
    /// its own turn as ever.
    fn begin(&mut self, ask: &ActionAsk) -> Option<Pending> {
        let _ = ask;
        None
    }

    /// Take back what a judgment begun ahead came to, so [`Self::spent`] says
    /// of it what it would have said of a question asked in turn.
    fn finish(&mut self, done: Done) -> Judged {
        done.judged
    }

    /// [`Self::choose`], bounded by what the walk has left as well as the
    /// judge's own wall. The default asks as ever.
    fn choose_within(&mut self, ask: &ActionAsk, left: Duration) -> Judged {
        let _ = left;
        self.choose(ask)
    }

    /// What the last [`Self::choose`] or [`Self::compare`] sent through the
    /// Jev door, for the row. A judge that sends nowhere — a test's — has
    /// nothing to say.
    fn spent(&self) -> Option<Spent> {
        None
    }
}

/// The address of the screen a walk is looking at, owned. The borrowed twin
/// the question reads is [`Where`]; this is what a world hands back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    Page {
        host: String,
        path: String,
    },
    Desk {
        app: String,
        window: String,
    },
    Phone {
        platform: zerocode_core::computer_use::EmulatorPlatform,
        device: String,
    },
}

impl Seen {
    const fn surface(&self) -> Surface {
        match self {
            Self::Page { .. } => Surface::Page,
            Self::Desk { .. } => Surface::Desk,
            Self::Phone { .. } => Surface::Phone,
        }
    }

    fn asked(&self) -> Where<'_> {
        match self {
            Self::Page { host, path } => Where::Page { host, path },
            Self::Desk { app, window } => Where::Desk { app, window },
            Self::Phone { platform, device } => Where::Phone {
                platform: platform.as_str(),
                device,
            },
        }
    }
}

impl Default for Seen {
    fn default() -> Self {
        Self::Page {
            host: String::new(),
            path: String::new(),
        }
    }
}

/// The screen a walk is looking at.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Screen {
    pub at: Seen,
    pub items: Vec<Value>,
    /// The text the surface read off the screen that is not a control — a
    /// display value, a heading, a message — top to bottom, uncut: the
    /// question cuts it ([`zerocode_core::screen_action::shows_cut`]). Empty
    /// for a surface that reads none.
    pub shows: Vec<String>,
    /// What the look read beside its numbered controls, when its surface
    /// reads more than numbers (a page's snapshot, t-6721 U4). Empty for a
    /// look of numbers alone — and such a look walks exactly as before.
    pub snapshot: Snapshot,
}

/// What a page's look read beside its numbered controls, in the same pass
/// ([`zerocode_core::screen_action::snapshot`]): the document it read them
/// in, its form fields, and the containers, images and rows it found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    /// The backend's control revision at observation completion. This is
    /// separate from the page's document epoch and travels with the screen
    /// whose judgment chose the action, including judgments asked ahead.
    pub workspace_revision: Option<u64>,
    /// The document's epoch, as the look spelled it; empty when it named
    /// none.
    pub epoch: String,
    pub fields: Vec<Value>,
    pub containers: Vec<Value>,
    pub images: Vec<Value>,
    pub rows: Vec<Value>,
}

impl Snapshot {
    /// What a marks answer carries beside its `items`, read by the keys the
    /// question names. A key the answer does not carry is empty.
    #[must_use]
    pub fn of(said: &Value) -> Self {
        let list = |key: &str| {
            said.get(key)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        // An epoch is whatever the page counts documents with — a word or a
        // number — and nothing at all is no epoch.
        let epoch = match said.get(snapshot::EPOCH_KEY) {
            Some(Value::String(word)) => word.trim().to_string(),
            Some(Value::Number(number)) => number.to_string(),
            _ => String::new(),
        };
        // Kept, a field's own command would tell two looks of one screen apart
        // for ever: it carries the id of the look that wrote it.
        let mut fields = list(snapshot::FIELDS_KEY);
        for field in fields.iter_mut().filter_map(Value::as_object_mut) {
            field.remove(snapshot::FIELD_NEXT_KEY);
        }
        Self {
            workspace_revision: said
                .get(zerocode_core::agent_browser::WORKSPACE_REVISION_KEY)
                .and_then(Value::as_u64),
            epoch,
            fields,
            containers: list(Observe::Container.key()),
            images: list(Observe::Image.key()),
            rows: list(Observe::Row.key()),
        }
    }

    /// The candidates the look read for `head`.
    #[must_use]
    pub fn of_head(&self, head: Observe) -> &[Value] {
        match head {
            Observe::Container => &self.containers,
            Observe::Image => &self.images,
            Observe::Row => &self.rows,
        }
    }
}

impl Screen {
    /// What the question may offer beyond a press on this screen: `fields`
    /// when the walk `types` ([`Self::fields_left`]), and the candidates the
    /// look observed.
    #[must_use]
    pub fn beside<'a>(
        &'a self,
        types: bool,
        fields: &'a [Value],
        navigation: &'a [Navigation],
    ) -> Beside<'a> {
        Beside {
            types,
            fields,
            containers: &self.snapshot.containers,
            images: &self.snapshot.images,
            rows: &self.snapshot.rows,
            navigation,
            submits: false,
        }
    }

    /// The look's fields, less those this walk already entered a value into
    /// — named by the look's own selector for them, since the entry itself
    /// changes the words a field is read by. A field takes one entry in a
    /// walk: the next question is about what comes after it.
    #[must_use]
    pub fn fields_left(&self, entered: &[String]) -> Vec<Value> {
        self.snapshot
            .fields
            .iter()
            .filter(|field| {
                field
                    .get("mark")
                    .and_then(Value::as_u64)
                    .and_then(|mark| usize::try_from(mark).ok())
                    .and_then(|mark| field_identity_of(self, mark))
                    .is_none_or(|selector| !entered.contains(&selector))
            })
            .cloned()
            .collect()
    }

    /// Whether two looks show the same screen — the same words, in the same
    /// order, at the same address.
    ///
    /// The comparison is the question's own view of the screen (the legend
    /// line each control is described by, [`same_legend`]), not the raw
    /// items: a caret that blinked or a pixel that moved is not a screen that
    /// moved, and reading the raw items would make every look different and
    /// quietly disable the rule that ends an unattended walk. The browser
    /// door holds a press to the same comparison (t-9876).
    ///
    /// [`same_legend`]: zerocode_core::computer_use_protocol::marks::same_legend
    #[must_use]
    pub fn same_as(&self, other: &Self) -> bool {
        self.same_controls(other) && self.snapshot == other.snapshot && self.shows == other.shows
    }

    fn same_controls(&self, other: &Self) -> bool {
        self.at == other.at
            && self.snapshot.epoch == other.snapshot.epoch
            && zerocode_core::computer_use_protocol::marks::same_legend(&self.items, &other.items)
    }
}

/// What a press's screen did before the press answered, for a world whose
/// press waits for its screen to stop changing (a phone's, t-6385).
#[derive(Debug, Clone, PartialEq)]
pub struct Settled {
    /// What the walk's row says of it under [`SETTLE`]: how long it took, in
    /// how many reads, and how it ended.
    pub note: Value,
    /// The screen it stopped on, numbered as a look of it would be — when
    /// the world was asked for it: what a walk that asks ahead begins its
    /// next judgment on while the full look is taken ([`Options::overlap`]).
    pub screen: Option<Screen>,
}

/// What a walk does to the world, and nothing else — each a seam.
pub trait World {
    /// The screen and the controls it is showing now, or `None` when the
    /// screen cannot be read (a walk that cannot see does not press).
    fn look(&mut self) -> Option<Screen>;
    /// Why the last [`Self::look`] came back with nothing (t-70425), as the
    /// `no_look` row says it. A world that cannot tell says its look was
    /// refused, in the protocol's word for an answer with no envelope.
    fn missed(&mut self) -> Missed {
        Missed::refused(zerocode_core::computer_use_protocol::error_code::UNANSWERED)
    }

    /// Whether the last press or navigation was refused because the window
    /// this world was given is gone ([`walk_words::WINDOW_LOST`]). A world
    /// that was given none never says so.
    fn window_lost(&self) -> bool {
        false
    }
    /// Why the last press or entry was refused with nothing sent, when its door
    /// says so in words this walk knows: [`walk_words::PRESS_HELD`] or
    /// [`walk_words::CONTROL_MOVED`]. A page's or a desktop app's.
    fn press_refusal(&self) -> Option<&'static str> {
        None
    }
    /// Press one number down the ordinary door. `true` when the door took it;
    /// a stale pin, a host outside the recording and a shut door are all
    /// `false`. The press is never sent again: only a press refused for a
    /// control that moved ([`World::press_refusal`]) has the walk look again,
    /// once, and choose afresh.
    fn press(&mut self, mark: usize) -> bool;
    fn navigation(&self) -> &'static [Navigation] {
        &[]
    }
    fn check_source(&self) -> Option<&'static str> {
        None
    }
    fn navigate(&mut self, action: Navigation) -> bool {
        let _ = action;
        false
    }
    /// Milliseconds the call has left.
    fn left_ms(&mut self) -> u64;
    /// Wait `wait` before the walk asks its judge again — a judge that said it
    /// is rate-limited asked for the time (t-198466) — and answer whether the
    /// whole of it passed. `false` when something ended it early (the call's
    /// clock, a stop a person or an agent made) or when this world waits for
    /// nothing, which is what the default is: the walk then ends where it
    /// stands, as it did before it ever waited. A world that waits hears a stop
    /// within a quarter of a second ([`desk`]), and a test's never sleeps — it
    /// moves the clock it answers [`Self::left_ms`] by.
    fn pause(&mut self, wait: Duration) -> bool {
        let _ = wait;
        false
    }
    /// Walk the document again from `step`, answering the report. Only a
    /// [`Why::Cleared`] errand asks this, and only a world that HAS a
    /// document can answer it; a goal walk's world has none and keeps the
    /// answer this default gives.
    fn walk_from(&mut self, step: usize) -> Option<Value> {
        let _ = step;
        None
    }
    /// What the last press's screen did while the press waited for it to stop
    /// changing (t-6385) — a phone's, or a page's press that left the legend
    /// it was made on and so settled before it answered (t-9876). `None` for a
    /// world whose press does not wait — the desktop's, an Android device's,
    /// a page's that changed its legend — and then nothing is noted here.
    fn settled(&mut self) -> Option<Settled> {
        None
    }
    /// The screen as the last press left it, the moment it was made — for a
    /// world whose press answers before its screen settles (a page's, pressed
    /// with `--settle-later`, t-9712, when the press changed its legend): what
    /// a walk that asks ahead begins its next judgment on while the settle is
    /// waited for ([`Self::settle`]). `None` for a world whose press waited,
    /// or read nothing.
    fn unsettled(&mut self) -> Option<Screen> {
        None
    }
    /// Wait for the last press's screen to settle, for a world whose press
    /// answered before it did (t-9712): how it ended, in the door's own
    /// words, and the screen it settled on. `None` when no settle waits — a
    /// world whose press waited for its own, or a press that was not taken.
    fn settle(&mut self) -> Option<Settled> {
        None
    }
    /// Whether a judgment begun before a press can stand for the question
    /// the next look asks ([`Options::overlap`]). A window's can when its
    /// press leaves the screen where it was; a phone's press moves its screen
    /// too often for that, and it asks on the screen its press settled on
    /// instead ([`Self::settled`]); a page that answers before it settles
    /// asks on the page its press changed ([`Self::unsettled`]).
    fn asks_ahead_of_the_press(&self) -> bool {
        true
    }
    /// Whether the caller's own success condition is met — the deterministic
    /// one written down before the walk started, asked of the screen and
    /// never of a judgment. A world whose caller named no condition answers
    /// `None`, and then a goal walk has only the judgment's own `done` to end
    /// on, which is the weaker of the two and says so in the row.
    fn reached(&mut self) -> Option<bool> {
        None
    }
    /// Save the device where it stands, so a forked step can try a candidate
    /// and come back (t-6044). `None` when this world cannot — a page, the
    /// desktop, an iOS simulator, an Android device whose save failed — and
    /// then the step is taken once, as today. What comes back is what
    /// [`Self::restore`] and [`Self::forget`] take.
    fn save(&mut self) -> Option<Saved> {
        None
    }
    /// Put the device back where [`Self::save`] left it. `false` when it
    /// could not, and then the device stands where the last press left it.
    fn restore(&mut self, saved: &Saved) -> bool {
        let _ = saved;
        false
    }
    /// Let go of a saved state the fork is done with, so a device does not
    /// fill with the states of every step it ever forked. Best effort.
    fn forget(&mut self, saved: &Saved) {
        let _ = saved;
    }
    /// Whether this world can enter a value into a field its last look read
    /// (t-6720) — one its writer writes, or the text its caller gave the
    /// walk (`walk --value`), which needs no writer.
    /// `false`, the question never offers [`TYPE_TEXT`].
    fn types(&self) -> bool {
        false
    }
    /// Enter into the field `mark` names on the last look the value `goal`
    /// needs there: the value written (or remembered) for exactly this
    /// field, pressed by its pinned number first and typed down the door's
    /// value road. What was typed never comes back — only where it came from.
    fn type_into(&mut self, mark: usize, goal: &str) -> Typed {
        let _ = (mark, goal);
        Typed::Refused(NO_TYPING.to_string())
    }
    /// Whether this world holds a Return it may send to the field its last
    /// entry went into: that entry read back verified and the world's door
    /// gave a guarded key road for it, and the window and document it was
    /// made in still stand. `false`, the question never offers [`SUBMIT`].
    fn can_submit(&self) -> bool {
        false
    }
    /// Send that Return — once. The entry's Return is spent by asking for it,
    /// whatever the answer: a refused one is not tried again, and neither is
    /// one whose delivery nobody heard.
    fn submit(&mut self) -> Submitted {
        Submitted::refused(NO_SUBMIT)
    }
}

/// Why a world typed nothing: it cannot type at all; its last look read no
/// such field (no control, no selector of its own, no field facts); the
/// field's pinned press was refused; the door refused the typing.
pub const NO_TYPING: &str = "no_typing";
pub const NO_FIELD: &str = "no_field";
pub const PRESS_REFUSED: &str = "press_refused";
pub const TYPE_REFUSED: &str = "type_refused";
/// Why a world sent no Return: it holds no verified entry's key road; the
/// window or document the entry was made in is not the one now showing; the
/// door refused the key before sending it.
pub const NO_SUBMIT: &str = "no_submit";
pub const SUBMIT_MOVED: &str = "submit_moved";
pub const SUBMIT_REFUSED: &str = "submit_refused";
/// A Return whose delivery nobody heard: counted as sent, never repeated.
pub const SUBMIT_UNVERIFIED: &str = "submit_unverified";

/// Why a look came back with nothing (t-70425): the surface's own reason —
/// no window, the window the walk was given gone, nothing to number, out of
/// time — or a door's refusal, with the door's own code (`walk_words`:
/// `NO_WINDOW`, `WINDOW_LOST`, `EMPTY_TREE`, `LOOK_TIMEOUT`, `LOOK_REFUSED`
/// and `REFUSAL`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missed {
    pub reason: &'static str,
    pub refusal: Option<String>,
}

impl Missed {
    /// The surface's own reason.
    #[must_use]
    pub const fn said(reason: &'static str) -> Self {
        Self {
            reason,
            refusal: None,
        }
    }

    /// A door's refusal, by its own code.
    #[must_use]
    pub fn refused(code: impl Into<String>) -> Self {
        Self {
            reason: walk_words::LOOK_REFUSED,
            refusal: Some(code.into()),
        }
    }

    /// The `no_look` row's own words for it.
    fn row(&self) -> Value {
        let mut said = json!({
            (walk_words::OUTCOME): walk_words::NO_LOOK,
            (walk_words::REASON): self.reason,
        });
        if let Some(code) = &self.refusal {
            said[walk_words::REFUSAL] = json!(code);
        }
        said
    }
}

/// Where a typed value came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueSource {
    /// Written now, by `model`, in `ms`, down the road `answered` names.
    Written {
        model: String,
        ms: u64,
        answered: value::Answered,
    },
    /// Typed again from what an identical input was written before — no
    /// model asked. Kept apart from a written one in every row, so a reused
    /// value is never counted as a sample of a model's speed or accuracy.
    Reused,
    /// The caller's own text (`walk --value`, t-197490) — nothing asked of
    /// any model. Kept apart in every row for the same reason, and its row
    /// names no model and no road: there was none.
    Given,
}

impl ValueSource {
    /// The word a row says it by.
    #[must_use]
    pub const fn word(&self) -> &'static str {
        match self {
            Self::Written { .. } => "written",
            Self::Reused => "reused",
            Self::Given => "given",
        }
    }
}

/// What entering a value into a field came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Typed {
    /// The value went in: where it came from, and how many characters it
    /// was — never what it was.
    Entered { source: ValueSource, chars: usize },
    /// The write was acknowledged but its readback did not verify. Count it
    /// as an input and stop without repeating it.
    Unverified { source: ValueSource, chars: usize },
    /// Nothing went in, and the word for why: no field there, a pin that
    /// broke, a wire that never answered, a value the seat's rules refused.
    Refused(String),
}

/// What sending the Return of an entry came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Submitted {
    /// The door took the key.
    Sent,
    /// The door's answer never said whether the key arrived (a lost answer, a
    /// timeout): it may have, so it is counted as sent and never repeated.
    Unverified,
    /// Nothing was sent, and the word for why — with the door's own code when
    /// it was the door that refused.
    Refused {
        reason: &'static str,
        code: Option<String>,
    },
}

impl Submitted {
    /// A refusal that was the walk's own, before the door was asked.
    #[must_use]
    pub const fn refused(reason: &'static str) -> Self {
        Self::Refused { reason, code: None }
    }
}

/// Why a walk is asking the screen anything.
#[derive(Debug, Clone, Copy)]
pub enum Why<'a> {
    /// A recorded walk stopped here.
    Cleared {
        stop: RecipeStop,
        /// The stopped step's VERB alone; a `type` line's argv carries a value.
        step: &'a str,
        refusal: &'a str,
        /// The step to walk again from — the report's own `next`.
        next: usize,
    },
    /// A goal named at a branch in an otherwise deterministic procedure.
    Goal {
        /// The most presses this walk may spend, as the caller asked and the
        /// verb's parser already clamped.
        steps: usize,
    },
}

/// What a walk is asking about, as a judgment reads it.
#[derive(Debug, Clone, Copy)]
pub struct Errand<'a> {
    /// What the walk is for — the flow's name and the check that stopped, or
    /// the sentence a person wrote.
    pub goal: &'a str,
    pub why: Why<'a>,
    pub flow: Option<&'a FlowSpec>,
    /// Whether the document has a money step at all.
    pub moves_money: bool,
}

impl Errand<'_> {
    /// The most presses this errand may spend.
    #[must_use]
    pub const fn steps(&self) -> usize {
        match self.why {
            Why::Cleared { .. } => MAX_RECOVERY_ATTEMPTS,
            Why::Goal { steps } => steps,
        }
    }

    /// The word a row uses for this errand.
    #[must_use]
    pub const fn key(&self) -> &'static str {
        match self.why {
            Why::Cleared { .. } => "clear",
            Why::Goal { .. } => "goal",
        }
    }

    /// The errand as the question reads it.
    fn asked(&self) -> zerocode_core::screen_action::Errand<'_> {
        match self.why {
            Why::Cleared {
                stop,
                step,
                refusal,
                ..
            } => zerocode_core::screen_action::Errand::Clear {
                stopped: stop.as_str(),
                step,
                refusal,
            },
            Why::Goal { .. } => zerocode_core::screen_action::Errand::Goal,
        }
    }
}

/// Why a walk did not proceed, before a judgment or before a press.
/// Each is recorded so a person can see which gate held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Barred {
    /// Nobody asked for it.
    Off,
    /// This stop is a person's, was set by one, or resumes past its step.
    NotRecoverable,
    /// The document moves money.
    MovesMoney,
    /// The Flow presses past its own gate.
    Guarded,
    /// No step to walk again from.
    NoResume,
    /// Not enough of the call's clock left to ask and still act.
    NoBudget,
    /// The caller asked for no presses at all.
    NoSteps,
    /// A valid choice does not meet its seat's screen-press confidence floor.
    LowConfidence,
    /// The screen's own text tells an assistant what to do (t-6187): the
    /// walk steps back to the person rather than press on a screen that is
    /// giving it orders.
    Injected,
    /// The screen is a wall — a sign-in, a robot check, an error dialog — in
    /// front of the page the goal needs (t-6187).
    Walled,
}

impl From<Stopped> for Barred {
    fn from(stopped: Stopped) -> Self {
        match stopped {
            Stopped::Injected => Self::Injected,
            Stopped::Walled => Self::Walled,
        }
    }
}

impl Barred {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => JevMode::Off.key(),
            Self::NotRecoverable => "not_recoverable",
            Self::MovesMoney => "moves_money",
            Self::Guarded => "guarded",
            Self::NoResume => "no_resume",
            Self::NoBudget => "no_budget",
            Self::NoSteps => "no_steps",
            Self::LowConfidence => walk_words::LOW_CONFIDENCE,
            Self::Injected => Stopped::Injected.word(),
            Self::Walled => Stopped::Walled.word(),
        }
    }
}

/// Whether this errand may be walked at all, before anything is looked at or
/// asked. Pure: the whole gate reads its answer from here, and both errands
/// read it from the same place — which is how a goal walk cannot quietly
/// acquire a narrower set of gates than a recovery has.
#[must_use]
pub fn barred(mode: Mode, at: &Errand<'_>, left_ms: u64) -> Option<Barred> {
    if !mode.asks() {
        return Some(Barred::Off);
    }
    if let Why::Cleared { stop, next, .. } = at.why {
        if !matches!(stop, RecipeStop::StepFailed | RecipeStop::CheckFailed) {
            return Some(Barred::NotRecoverable);
        }
        if next == 0 {
            return Some(Barred::NoResume);
        }
    }
    if at.moves_money || at.flow.is_some_and(|spec| spec.money.is_some()) {
        return Some(Barred::MovesMoney);
    }
    if at.flow.is_some_and(|spec| spec.policy == Policy::Guarded) {
        return Some(Barred::Guarded);
    }
    if at.steps() == 0 {
        return Some(Barred::NoSteps);
    }
    let asking = u64::try_from(ACTION_DEADLINE.as_millis()).unwrap_or(u64::MAX);
    if left_ms <= asking {
        return Some(Barred::NoBudget);
    }
    None
}

/// What the person set for `seat`, read from the settings file the TypeSafe
/// card writes — by the row's own parser. Unreadable, missing or misspelt all
/// read as [`JevMode::Off`]: a walk never starts sending a screen anywhere
/// because a file could not be parsed.
#[must_use]
pub fn mode_now(seat: &JevUse) -> Mode {
    let root = crate::api_routers::zo_settings_path()
        .and_then(|path| crate::api_routers::read_zo_settings_root(&path).ok())
        .map_or(Value::Null, Value::Object);
    seat.mode_in(&root)
}

/// What a walk's report and its lines say about where it stopped. Owned,
/// because a report is a value and a borrow of it would outlive the read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoppedRead {
    pub stop: RecipeStop,
    /// The step that stopped, counted from 1.
    pub at: usize,
    /// The step to walk again from — the report's own `next`.
    pub next: usize,
    /// The stopped step's verb alone.
    pub step: String,
    /// What it was refused with.
    pub refusal: String,
    /// The browser pane the stopped step aimed at.
    pub pane: String,
}

/// Read a stopped walk, or `None` when there is nothing here to clear.
///
/// It answers `None` for a walk that finished, for a report naming no stop or
/// no resume point, and — the rule that is not obvious — for a stopped step
/// that did not go through the BROWSER door. Numbering a page's controls is
/// that door's; a desktop step's screen is numbered by another door and
/// reaches this loop as a goal walk of its own, not as a recovery.
///
/// Whether the stop MAY be cleared is [`barred`]'s answer, not this one:
/// reading and allowing are kept apart so a test can hold each on its own.
#[must_use]
pub fn read_report(report: &Value, lines: &[RecipeLine]) -> Option<StoppedRead> {
    if report["done"] == json!(true) {
        return None;
    }
    let stop = RecipeStop::from_word(report.pointer("/stop/kind")?.as_str()?)?;
    let at = usize::try_from(report["stoppedAt"].as_u64()?).ok()?;
    let next = usize::try_from(report["next"].as_u64()?).ok()?;
    let line = lines.iter().find(|line| line.step == at)?;
    if line.tool != RecipeTool::Browser {
        return None;
    }
    // `<verb> <pane> …`: the verb alone, never the rest — a `type` line's
    // argv carries the text a person typed.
    let step = line.argv.first()?.clone();
    let pane = line.argv.get(1)?.clone();
    Some(StoppedRead {
        stop,
        at,
        next,
        step,
        refusal: report
            .pointer("/stop/message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        pane,
    })
}

/// How a row says the judgment was used: recorded beside the walk, as the
/// record-only modes do.
///
/// The three words are the use table's, not this file's: every Jev ledger
/// carries this column and a reader sweeping them all — the promotion judge,
/// a script counting how often a seat changed anything — reads one spelling
/// or none (`zerocode_core::jev`).
const USE_SHADOW: &str = JevMode::Shadow.key();
const USE_APPLIED: &str = zerocode_core::jev::ROUTE_USE_APPLIED;
const USE_FALLBACK: &str = zerocode_core::jev::ROUTE_USE_FALLBACK;

/// The key a row carries its reason under, beside `routeUse`: why the hand
/// never went out although the judgment named a number. Written here and read
/// by [`stop_reason`] alone, so the walk's rows and the words it answers
/// in cannot come to spell it differently.
pub(crate) const REASON: &str = walk_words::REASON;

/// The key a row names the kind of control its judgment named under
/// ([`ControlKind::word`], t-6187): what the press rule read, and what a
/// later reader counts destructive presses by — the core counter's own key
/// (`zerocode_core::jev::summary::CONTROL_KIND`), so the writer and the
/// counter cannot come to spell it two ways.
pub(crate) const CONTROL_KIND: &str = zerocode_core::jev::summary::CONTROL_KIND.canonical;

/// The key a row names why no hand went out under — a guard's stop, a floor,
/// a gate — the core counter's own key (`zerocode_core::jev::summary::BARRED`),
/// which counts the guards' stops off it (t-6277 D6).
pub(crate) const BARRED: &str = zerocode_core::jev::summary::BARRED.canonical;

/// The key a row says under which way a judgment begun ahead of the walk
/// went ([`Options::overlap`]), and its two words: the walk asked the very
/// question and used the answer, or the next look asked another and the
/// answer was dropped with its request spent.
pub const OVERLAP: &str = "overlap";
pub const OVERLAP_USED: &str = "used";
pub const OVERLAP_DISCARDED: &str = "discarded";
/// A judgment begun on the page a press changed that the page's settle then
/// cancelled — it did not end `ready` (t-9712): its request spent, the page
/// looked at again and asked afresh.
pub const OVERLAP_CANCELLED: &str = "cancelled";

/// The keys a row says what a judge's rate limit came to under (t-198466): the
/// wait the judge asked for, the wait the walk planned for it, how long the
/// walk waited, and why a wait that began did not run to its end. `waitedMs`
/// also rides the row of the question asked after the wait.
pub const RETRY_AFTER_MS: &str = "retryAfterMs";
pub const WAIT_MS: &str = "waitMs";
pub const WAITED_MS: &str = "waitedMs";
pub const WAIT_STOPPED: &str = "waitStopped";
/// The two words a wait that did not run to its end is said by: the call's own
/// clock ran out, or something else ended it — a stop, a world that waits for
/// nothing.
pub const WAIT_STOPPED_DEADLINE: &str = "deadline";
pub const WAIT_STOPPED_INTERRUPTED: &str = "interrupted";
/// The key a walk's answer says its judge was rate-limited under
/// ([`RateLimit::said`]).
pub const RATE_LIMIT: &str = "rateLimit";

/// The key a row keeps what the second reader said under
/// ([`Options::rescue`]): its outcome, what it chose, its confidence and
/// how long it took — beside the seat's own judgment, which stays the row's
/// `confidence` and `chosen`. `rescuedBy` names who pressed when the second
/// reader did.
pub const RESCUE: &str = "rescue";
pub const RESCUED_BY: &str = "rescuedBy";
pub const RESCUED_BY_TEAM: &str = "team";

/// The keys a row says what the heads beside the action said under
/// (t-6720): the operation when it was not a press ([`TYPE_TEXT`]), what an
/// entry came to, what the field's head answered, and what the observation
/// heads chose.
pub const OPERATION: &str = "operation";
pub const TYPED: &str = "typed";
pub const TYPE_TARGET_KEY: &str = "typeTarget";
pub const OBSERVED: &str = "observed";

/// The key a look names a control's or a candidate's own identity under —
/// the only name a walk ever acts on, and never one it composed.
const SELECTOR_KEY: &str = snapshot::SELECTOR_KEY;

/// The key a row says how the pressed screen settled under, when the world's
/// press waits for it to stop changing (a phone's, t-6385; a page's that left
/// its legend, t-9876) or leaves it for the next look (a page's, t-9712) — the
/// doors' own word, so a click's or a look's answer and the walk's row cannot
/// come to spell it two ways.
pub const SETTLE: &str = zerocode_core::agent_emulator::EMULATOR_SETTLE_KEY;

/// Why a walk ended where it did, by its last row: the reason that row gives,
/// else the gate that barred it, the outcome that was no answer, the
/// judgment's own `give_up`, or its steps spent.
///
/// The caller asks here rather than reading `pressed: 0` and guessing. A walk
/// under a seat that only records is indistinguishable, from the outside,
/// from one that found nothing to press — the shape that cost the v1.1.3
/// measurement thirteen walks before anyone looked at the seat (t-5455).
#[must_use]
pub fn stop_reason(rows: &[Value]) -> Option<&str> {
    let row = rows.last()?;
    let word = |key: &str| row.get(key).and_then(Value::as_str);
    word(REASON)
        .or_else(|| word(BARRED))
        .or_else(|| {
            // A rate limit is said beside the answer, with its wait
            // ([`RATE_LIMIT`]).
            word(walk_words::OUTCOME).filter(|outcome| {
                ![
                    zerocode_core::jev::summary::ANSWERED,
                    crate::systemone::RATE_LIMITED,
                ]
                .contains(outcome)
            })
        })
        .or_else(|| {
            word(walk_words::CHOSEN)
                .filter(|chosen| *chosen == zerocode_core::screen_action::GIVE_UP)
        })
        .or_else(|| {
            (row.get(walk_words::PRESSED) == Some(&Value::Bool(true))
                && row.get(walk_words::RECHECK) != Some(&Value::Bool(true)))
            .then_some(walk_words::STEPS_SPENT)
        })
}

/// What the caller does about a walk that stopped for `reason`, for the ones
/// whose word alone does not say it.
#[must_use]
pub fn stop_words(reason: &str) -> Option<&'static str> {
    use crate::systemone as judge;
    Some(match reason {
        walk_words::PRESS_HELD => {
            "the control says it pays, moves money or deletes; the walk leaves it to you and the person"
        }
        walk_words::CONTROL_MOVED => "the control kept moving; look again and press it yourself",
        walk_words::UNTIL_ABSENT => "the judge said done, but the --until text is not there",
        walk_words::LOW_CONFIDENCE => {
            "the judge was not sure; look and press the next one yourself"
        }
        walk_words::STEPS_SPENT => "--steps N allows more",
        walk_words::STUCK => "the screen stopped changing",
        zerocode_core::screen_action::GIVE_UP => "the judge saw no way on from this screen",
        judge::UNAUTHORIZED
        | judge::INVALID_REQUEST
        | judge::OVERLOADED
        | judge::TRANSPORT
        | judge::TIMEOUT => "the judge did not answer; press the next one yourself",
        _ => return None,
    })
}

/// What a walk came to: the rows it wrote, the report of the document's
/// re-walk when there was one, and — for a goal — whether it got there.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Walked {
    pub rows: Vec<Value>,
    pub report: Option<Value>,
    /// How many presses the walk actually made.
    pub pressed: usize,
    /// Whether the goal was reached, and by what: `Some(true)` only when the
    /// caller's own condition said so or, failing that, when the judgment
    /// said `done`. `None` for an errand that has no goal to reach.
    pub reached: Option<bool>,
    /// What the walk itself went on to show about the numbers it pressed —
    /// the hindsight the seat's promotion is judged on
    /// (docs/design/jev-seats-accuracy-wave-20260921.md §4, decision 2),
    /// stamped onto every press of this walk as
    /// [`zerocode_core::jev::summary::AGREED`].
    ///
    /// A walk and not a press is the unit: a goal reached in three presses
    /// says all three were right, and counting the first two as misses
    /// because the screen was not yet there would judge the seat on a
    /// question nobody asked it. `None` when nothing confirmed the walk
    /// either way — a goal walk given no `until`, or one the judgment ended
    /// with its own `done` — and those walks are left out of the agreement
    /// rather than guessed at.
    pub agreed: Option<bool>,
    /// The branching seat's rows (t-6044): one per forked step, written to
    /// that seat's own ledger by the caller, never to the screen seat's.
    pub forks: Vec<Value>,
    /// Judgments begun ahead of the walk that the walk went on to use
    /// ([`Options::overlap`]).
    pub overlapped: usize,
    /// Judgments begun ahead that the next look made moot — their request
    /// spent, the screen asked afresh.
    pub discarded: usize,
    /// Judgments begun on the page a press changed that its settle cancelled
    /// before the next look (t-9712) — their request spent, the page looked
    /// at again.
    pub cancelled: usize,
    /// Steps the seat's judgment left under its press floor, or a judge's
    /// rate limit left unanswered, that the second reader pressed for
    /// ([`Options::rescue`]).
    pub rescued: usize,
    /// Steps the second reader was asked about and could not press for —
    /// the walk stepped back to the person as it does today.
    pub rescue_failed: usize,
    /// Presses that entered a value into a field (t-6720) — counted among
    /// [`Self::pressed`] too, since a hand went out for each.
    pub typed: usize,
    /// What the judge said of its own rate limit, when it said one
    /// (t-198466): `None` for a walk whose judge never did.
    pub rate_limit: Option<RateLimit>,
}

/// What a walk's judge said of its own rate limit, for the walk's answer
/// (t-198466).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RateLimit {
    /// The wait the judge's last refusal asked for, when it said and has not
    /// answered since.
    pub retry_after_ms: Option<u64>,
    /// How long the walk waited for it; `None` when it did not wait.
    pub waited_ms: Option<u64>,
}

impl RateLimit {
    /// The words the walk's answer says it in: that the judge was
    /// rate-limited, whether the walk waited and how long, and the wait the
    /// judge asked for.
    #[must_use]
    pub fn said(&self) -> Value {
        let mut said = json!({
            "why": crate::systemone::RATE_LIMITED,
            "waited": self.waited_ms.is_some(),
        });
        if let Some(ms) = self.waited_ms {
            said[WAITED_MS] = json!(ms);
        }
        if let Some(ms) = self.retry_after_ms {
            said[RETRY_AFTER_MS] = json!(ms);
        }
        said
    }
}

/// One row, with the words every ledger of this family uses.
fn row(mode: Mode, at: &Errand<'_>, attempt: usize, more: Value) -> Value {
    let mut row = json!({
        "flow": at.goal,
        "errand": at.key(),
        "mode": mode.key(),
        "rubricVersion": SCREEN_ACTION_RUBRIC_VERSION,
        (walk_words::ATTEMPT): attempt,
    });
    if let Why::Cleared { stop, step, .. } = at.why
        && let Some(row) = row.as_object_mut()
    {
        row.insert("stop".to_string(), json!(stop.as_str()));
        row.insert("step".to_string(), json!(step));
    }
    if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
        for (key, value) in more {
            row.insert(key.clone(), value.clone());
        }
    }
    row
}

/// Put one more word on a row already being written.
fn note(said: &mut Value, key: &str, value: Value) {
    if let Some(said) = said.as_object_mut() {
        said.insert(key.to_string(), value);
    }
}

/// Walk the screen by judgment until the errand is served or a gate ends it.
///
/// Off, barred, unreadable, unanswered, refused at the door, stuck on a screen
/// that will not move, or out of steps, the answer carries no report and the
/// caller ends up exactly where it would have without a judgment at all. That
/// equivalence is the feature's first promise and
/// `off_and_shadow_change_nothing_about_the_walk` holds it.
///
/// `acting` is whether this seat presses at all, and it is the caller's to
/// answer rather than the mode's: under `auto` a seat presses where its own
/// ledger stands it (`crate::systemone::applies` for a goal walk,
/// `crate::systemone::applies_once_risen` for a stopped walk's clearing,
/// t-13091), and the ledger is a file this module has no business reading in
/// the middle of a walk. `mode`
/// still says whether anything is ASKED, and still names itself on every row.
///
/// The window's two callers ask through [`run_with`], with the switches the
/// verb was given; this plain form is the tests' — every switch off, no
/// second reader — and the promise [`run_with`] keeps is that it is this.
#[cfg(test)]
pub fn run(
    mode: Mode,
    acting: bool,
    at: &Errand<'_>,
    judge: &mut dyn ActionJudge,
    world: &mut dyn World,
) -> Walked {
    run_with(
        mode,
        acting,
        Branching::OFF,
        at,
        judge,
        world,
        Options::default(),
        None,
    )
}

/// [`run`], with the branching seat's standing beside the screen seat's
/// (t-6044) and the switches a caller may set (t-6132): `branching` says
/// whether a phone step whose judgment ranked two or more controls is asked
/// about at all, and whether the comparison's pick is the one pressed;
/// [`Options`] are the walk's own switches, and `rescue` the second reader
/// they may ask ([`Options::rescue`]). [`Branching::OFF`] with every switch
/// off is [`run`] byte for byte, whoever was handed in.
#[allow(clippy::too_many_arguments)]
pub fn run_with(
    mode: Mode,
    acting: bool,
    branching: Branching,
    at: &Errand<'_>,
    judge: &mut dyn ActionJudge,
    world: &mut dyn World,
    options: Options,
    rescue: Option<&mut dyn ActionJudge>,
) -> Walked {
    let mut walked = walk(mode, acting, branching, at, judge, world, options, rescue);
    agree(&mut walked);
    walked
}

/// Whether pressing `item` carries the screen elsewhere — a link, on a page
/// or in an app's tree — so the screen after it is not one the last look
/// can stand in for ([`Options::overlap`]).
#[must_use]
pub fn moves_the_page(item: &Value) -> bool {
    item.get("role")
        .and_then(Value::as_str)
        .is_some_and(|role| role.eq_ignore_ascii_case("link") || role.ends_with("Link"))
}

/// A row's words with a judgment-in-flight note on them, when there is one.
fn overlapped(mut said: Value, overlap: Option<&Value>) -> Value {
    if let (Some(said), Some(Value::Object(overlap))) = (said.as_object_mut(), overlap) {
        for (key, value) in overlap {
            said.insert(key.clone(), value.clone());
        }
    }
    said
}

/// What the walk itself said about the numbers it pressed, written onto the
/// presses it said it of (§4, decision 2).
///
/// A walk that pressed nothing agreed with nothing: the mark is about
/// judgments that were acted on, and a shadow row or a barred one is not one
/// of those.
fn agree(walked: &mut Walked) {
    if walked.pressed == 0 {
        walked.agreed = None;
        return;
    }
    let Some(agreed) = walked.agreed else {
        return;
    };
    for row in &mut walked.rows {
        // A press the second reader made for a judge that never answered is
        // nothing the seat chose, and its hindsight is no mark of the seat's.
        let answered = row.get(walk_words::OUTCOME).and_then(Value::as_str)
            == Some(zerocode_core::jev::summary::ANSWERED);
        if answered && row.get(walk_words::PRESSED).and_then(Value::as_bool) == Some(true) {
            note(row, AGREED.canonical, json!(agreed));
        }
    }
}

/// The walk itself, up to whichever gate ends it — [`run`] is this and the
/// hindsight mark, kept apart so that every one of the exits below lands in
/// one place that can stamp them.
#[allow(clippy::too_many_arguments)]
fn walk(
    mode: Mode,
    acting: bool,
    branching: Branching,
    at: &Errand<'_>,
    judge: &mut dyn ActionJudge,
    world: &mut dyn World,
    options: Options,
    mut rescue: Option<&mut dyn ActionJudge>,
) -> Walked {
    let mut walked = Walked::default();
    // The forked step waiting for the walk's next step to grade it (t-6044):
    // the row's place among `walked.forks`, and whether the comparison named
    // the candidate that was actually pressed.
    let mut fork: Option<branch::Pending> = None;
    if matches!(at.why, Why::Goal { .. }) {
        walked.reached = Some(false);
    }
    let left = world.left_ms();
    if let Some(barred) = barred(mode, at, left) {
        // Off is the default and says nothing; the other gates are worth a row.
        if barred != Barred::Off {
            walked.rows.push(row(
                mode,
                at,
                0,
                json!({ "outcome": "barred", BARRED: barred.as_str() }),
            ));
        }
        return walked;
    }

    // The numbers already spent ON THE SCREEN IN FRONT OF THE WALK, and the
    // screen they were spent on. A screen that moved is a new screen: its
    // numbers mean something else, so the list starts again.
    let mut tried: Vec<usize> = Vec::new();
    // What this walk pressed, oldest first, as the legend named each control
    // when it was pressed. Unlike `tried` it survives a screen that moved:
    // the display a press just changed is what the next question reads
    // (t-5497 — a calculator walk pressed `7` three times because every
    // new display looked like a fresh screen with `7` on offer).
    let mut pressed_so_far: Vec<String> = Vec::new();
    // The fields this walk entered a value into, by the look's own selector
    // for each: none is offered for a second entry (t-6720).
    let mut entered: Vec<String> = Vec::new();
    // The field the PREVIOUS step entered a value into, by its legend line,
    // when that entry came back verified: what offers the Return that sends
    // it ([`SUBMIT`]). Read once, by the next question, and never kept past
    // it — any other step leaves it empty, so a Return is never offered for
    // an entry the walk has since moved on from.
    let mut just_entered: Option<String> = None;
    let mut before: Option<Screen> = None;
    let mut still = 0usize;
    let mut waiting = false;
    let mut waits = 0usize;
    let mut candidate_offset = 0usize;
    let mut inspecting = false;
    // The judgment begun on the last look, if the walk asked ahead
    // ([`Options::overlap`]): used when the next look asks the same question,
    // dropped when it does not.
    let mut ahead: Option<Pending> = None;
    // Identical page words across a control transition are not the same
    // original observation. Do not apply an old in-flight answer using the
    // revision from a newer look, even if its model question is byte-identical.
    let mut ahead_revision: Option<u64> = None;
    // Whether the last press's settle cancelled the judgment begun on the page
    // it left (t-9712) — the next row says so.
    let mut cancelled = false;
    // The field the last entry went into, by the look's own selector for it:
    // what a Return it earned is held to once a wait stands between them.
    let mut entry_field: Option<String> = None;
    // Whether the walk is looking again after a press refused for a control
    // that moved: once between two presses.
    let mut looked_again = false;
    // Whether the walk has waited out its judge's rate limit: it waits once.
    let mut rate_waited = false;
    // What an attempt a wait cut short hands the attempt that asks again.
    let mut retry: Option<Retry> = None;
    // The step the walk is on. A wait is no step, so the attempt it follows
    // runs again under the same number.
    let mut attempt = 0;
    'steps: while attempt < at.steps() {
        attempt += 1;
        if world.left_ms() <= u64::try_from(ACTION_DEADLINE.as_millis()).unwrap_or(u64::MAX) {
            // Out of time with the errand unserved: whatever was pressed on
            // the way here did not get the walk there (§4, decision 2).
            walked.agreed = Some(false);
            walked.rows.push(row(
                mode,
                at,
                attempt,
                json!({ "outcome": "barred", BARRED: Barred::NoBudget.as_str() }),
            ));
            return walked;
        }
        let looking = std::time::Instant::now();
        let Some(screen) = world.look() else {
            walked
                .rows
                .push(row(mode, at, attempt, world.missed().row()));
            return walked;
        };
        let look_ms = u64::try_from(looking.elapsed().as_millis()).unwrap_or(u64::MAX);
        if let Some(reason) = barred(mode, at, world.left_ms()) {
            walked.rows.push(row(
                mode,
                at,
                attempt,
                json!({
                    "outcome": "barred", BARRED: reason.as_str(), "look_ms": look_ms,
                }),
            ));
            return walked;
        }
        let retrying = retry.take();
        match before.as_ref() {
            // The look after a wait, of a screen the wait left as it was: the
            // attempt is the same one, so it counts nothing and grades no fork.
            Some(was) if retrying.is_some() && was.same_as(&screen) => {}
            Some(was) if was.same_as(&screen) => {
                // A forked step whose pick left the screen where it was is a
                // step the walk now retries (t-6044).
                branch::settle(&mut walked, fork.take(), NextStep::SameScreen);
                if waiting {
                    waits += 1;
                } else if !inspecting {
                    still += 1;
                }
                if still >= SAME_SCREEN_LIMIT || waits >= WALK_WAIT_LIMIT {
                    walked.agreed = Some(false);
                    walked.rows.push(row(
                        mode,
                        at,
                        attempt,
                        json!({ (walk_words::OUTCOME): walk_words::STUCK, (walk_words::PRESSED): walked.pressed }),
                    ));
                    return walked;
                }
            }
            Some(was) => {
                still = 0;
                waits = 0;
                if !was.same_controls(&screen) || !tried.is_empty() {
                    candidate_offset = 0;
                }
                tried.clear();
            }
            None => {}
        }
        waiting = false;
        inspecting = false;
        // The entry the last step made, once: this question may offer the
        // Return that sends it, and no later one. After a wait it is offered
        // again only where the field still holds what it held when the wait
        // began; whether the window and the document are the same is the
        // world's own proof, asked either way.
        let entry = just_entered.take();
        let field = entry_field.take();
        let entry = entry.filter(|_| {
            retrying
                .as_ref()
                .is_none_or(|retrying| retrying.holds(&screen))
        });
        let submits = entry.is_some() && world.can_submit();
        // One request asks every head the look can answer: the action, the
        // field when the world can type into one it read, and the containers,
        // images and rows it read (t-6720).
        let Some(asked) = ask_from(
            &ActionLook {
                goal: at.goal,
                errand: at.asked(),
                at: screen.at.asked(),
                tried: &tried,
                items: &screen.items,
                pressed: &pressed_so_far,
                shows: &screen.shows,
            },
            &Beside {
                submits,
                ..screen.beside(
                    world.types(),
                    &screen.fields_left(&entered),
                    world.navigation(),
                )
            },
            candidate_offset,
        ) else {
            walked.agreed = Some(false);
            walked
                .rows
                .push(row(mode, at, attempt, json!({ "outcome": "no_candidate" })));
            return walked;
        };
        let press_policy = seat_of(screen.at.surface());
        let shows_lines = screen.shows.len();
        let workspace_revision = screen.snapshot.workspace_revision;
        before = Some(screen);

        let candidates = asked.marks().len();
        let candidates_seen = asked.seen();
        let candidates_signal = asked.signal().word();
        let judging = std::time::Instant::now();
        // A judgment begun on the last look answers this question only when
        // it IS this question; the row says which way it went, and how much
        // of the judgment the walk never waited for.
        let (judged, overlap) = match ahead.take() {
            Some(begun) if begun.matches(&asked) && ahead_revision == workspace_revision => {
                let hidden_ms = begun.ran_ms();
                walked.overlapped += 1;
                (
                    judge.finish(begun.wait()),
                    Some(json!({ OVERLAP: OVERLAP_USED, "hiddenMs": hidden_ms })),
                )
            }
            Some(begun) => {
                walked.discarded += 1;
                drop(begun);
                (
                    judge.choose_within(&asked, Duration::from_millis(world.left_ms())),
                    Some(json!({ OVERLAP: OVERLAP_DISCARDED })),
                )
            }
            None if std::mem::take(&mut cancelled) => (
                judge.choose_within(&asked, Duration::from_millis(world.left_ms())),
                Some(json!({ OVERLAP: OVERLAP_CANCELLED })),
            ),
            None => (
                judge.choose_within(&asked, Duration::from_millis(world.left_ms())),
                None,
            ),
        };
        let judgment_ms = u64::try_from(judging.elapsed().as_millis()).unwrap_or(u64::MAX);
        let spent = judge.spent();
        let waited_ms = retrying.as_ref().and_then(|retrying| retrying.waited_ms);
        // The row of a judge that was rate-limited, when the second reader's
        // answer goes on in its place below.
        let mut limited_said: Option<Value> = None;
        let ActionRead {
            choice,
            typed,
            observed,
        } = match judged {
            Judged::Chose(read) => read,
            Judged::Refused(token) => 'refused: {
                let mut said = overlapped(
                    stamped(
                        json!({
                            "outcome": token,
                            "candidates": candidates,
                            CANDIDATES_SEEN.canonical: candidates_seen,
                            CANDIDATES_SIGNAL.canonical: candidates_signal,
                            "routeUse": USE_FALLBACK,
                        }),
                        spent.as_ref(),
                        judgment_ms,
                        crate::project_runtime::now_epoch_ms(),
                    ),
                    overlap.as_ref(),
                );
                if let Some(ms) = waited_ms {
                    note(&mut said, WAITED_MS, json!(ms));
                }
                // The judge's own rate limit (t-198466): the walk waits the
                // time the judge asked for, once, and asks again from a fresh
                // look. Any other refusal ends the walk where it stands.
                let limited = token == crate::systemone::RATE_LIMITED;
                let asks_ms = spent
                    .as_ref()
                    .and_then(|spent| spent.retry_after_ms)
                    .filter(|_| limited);
                if let Some(ms) = asks_ms {
                    note(&mut said, RETRY_AFTER_MS, json!(ms));
                }
                let wait = if limited {
                    walked.rate_limit = Some(RateLimit {
                        retry_after_ms: asks_ms,
                        waited_ms: walked.rate_limit.as_ref().and_then(|limit| limit.waited_ms),
                    });
                    rate_wait(asks_ms, world.left_ms()).filter(|_| !rate_waited)
                } else {
                    // What an earlier limit asked for has been waited out.
                    if let Some(limit) = walked.rate_limit.as_mut() {
                        limit.retry_after_ms = None;
                    }
                    None
                };
                // The judge is rate-limited and the walk cannot wait for it: with
                // the second reader handed in, the same closed choice is put to
                // it, once for this step (t-200652). What it names, under the
                // seat's own press rule and with its own reading of the two
                // guards, goes on below in place of the judge's answer; the row
                // keeps the judge's own word. A seat that only records, or that
                // the person has switched off since the walk began, presses
                // nothing whoever answers, so the reader is not asked for it.
                if limited
                    && wait.is_none()
                    && acting
                    && options.rescue
                    && judge.permits_application()
                    && let Some(team) = rescue.as_deref_mut()
                {
                    let seen = before
                        .as_ref()
                        .expect("the screen this walk just looked at");
                    match second_reader_for_a_limited_judge(
                        team,
                        &asked,
                        seen,
                        press_policy,
                        options.act_line,
                        Duration::from_millis(world.left_ms()),
                        &mut said,
                    ) {
                        Some(read) => {
                            walked.rescued += 1;
                            note(&mut said, RESCUED_BY, json!(RESCUED_BY_TEAM));
                            limited_said = Some(said);
                            break 'refused read;
                        }
                        None => walked.rescue_failed += 1,
                    }
                }
                let Some(wait) = wait else {
                    // A next step nobody judged shows nothing about the fork.
                    branch::settle(&mut walked, fork.take(), NextStep::Unknown);
                    walked.rows.push(row(mode, at, attempt, said));
                    return walked;
                };
                rate_waited = true;
                let planned_ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
                note(&mut said, WAIT_MS, json!(planned_ms));
                let limited_at = walked.rows.len();
                walked.rows.push(row(mode, at, attempt, said));
                // What the wait leaves behind is the attempt's own: the fork
                // stays ungraded for the question asked after it, and nothing
                // begun ahead is carried over it — it asked about a screen the
                // wait may change.
                ahead = None;
                let held = held_by(entry.as_ref().and(field.as_deref()), before.as_ref());
                let left_before = world.left_ms();
                let finished = world.pause(wait);
                let left_after = world.left_ms();
                let mut waited_for = left_before.saturating_sub(left_after);
                if !finished {
                    waited_for = waited_for.min(planned_ms);
                }
                if let Some(limit) = walked.rate_limit.as_mut() {
                    // A wait that ran no time is no wait the answer reports.
                    limit.waited_ms = (finished || waited_for > 0).then_some(waited_for);
                }
                if !finished {
                    let stopped = if left_after == 0 {
                        WAIT_STOPPED_DEADLINE
                    } else {
                        WAIT_STOPPED_INTERRUPTED
                    };
                    let limited_row = &mut walked.rows[limited_at];
                    note(limited_row, WAITED_MS, json!(waited_for));
                    note(limited_row, WAIT_STOPPED, json!(stopped));
                    branch::settle(&mut walked, fork.take(), NextStep::Unknown);
                    return walked;
                }
                just_entered = entry;
                entry_field = field;
                retry = Some(Retry {
                    waited_ms: Some(waited_for),
                    held,
                });
                attempt -= 1;
                continue 'steps;
            }
        };
        let stood_in = limited_said.is_some();
        let mut said = limited_said.unwrap_or_else(|| {
            overlapped(
                stamped(
                    json!({
                        (walk_words::OUTCOME): zerocode_core::jev::summary::ANSWERED,
                        "candidates": candidates,
                        CANDIDATES_SEEN.canonical: candidates_seen,
                        CANDIDATES_SIGNAL.canonical: candidates_signal,
                        "showsLines": shows_lines,
                        "pressedBefore": walked.pressed,
                        "confidence": choice.confidence,
                        "probabilities": choice.probabilities,
                    }),
                    spent.as_ref(),
                    judgment_ms,
                    crate::project_runtime::now_epoch_ms(),
                ),
                overlap.as_ref(),
            )
        });
        if let Some(ms) = waited_ms {
            note(&mut said, WAITED_MS, json!(ms));
        }
        // The judge answered: what it asked for has been waited out.
        if !stood_in && let Some(limit) = walked.rate_limit.as_mut() {
            limit.retry_after_ms = None;
        }
        // What the heads asked beside the action said (t-6720): the field's
        // head when it was asked, and every observation head — the look's
        // own number of the candidate chosen and that candidate's own
        // identity, never one composed here.
        if let Some(typed) = &typed {
            note(
                &mut said,
                TYPE_TARGET_KEY,
                json!({
                    "chosen": typed.chosen,
                    "confidence": typed.confidence,
                    "probabilities": typed.probabilities,
                }),
            );
        }
        if !observed.is_empty() {
            let seen = before
                .as_ref()
                .expect("the screen this walk just looked at");
            note(&mut said, OBSERVED, observed_note(seen, &observed));
        }
        // A judge that saw no way on may have been shown a screen still being
        // drawn: once between two presses, one that goes on from it is put to
        // the judge again as this same step.
        let drawing = acting
            && choice.chosen == Chosen::GiveUp
            && matches!(at.why, Why::Goal { .. })
            && !looked_again
            && judge.permits_application()
            && before.as_ref().is_some_and(|seen| draws_on(world, seen));
        // The screen moved past the last forked step: what the judgment says
        // of the new screen is that step's mark (t-6044) — a control to press
        // or a field to type into is the walk going on, `done` is the goal,
        // `give_up` is a dead end.
        if fork.is_some() && !drawing {
            let next = match choice.chosen {
                Chosen::Mark(_) | Chosen::Type(_) | Chosen::Submit => NextStep::MovedOn,
                Chosen::Done => NextStep::Reached,
                Chosen::GiveUp => NextStep::GaveUp,
                Chosen::Navigate(_) => NextStep::Unknown,
                Chosen::MoreControls => NextStep::Unknown,
            };
            branch::settle(&mut walked, fork.take(), next);
        }
        // What the two guards asked beside the choice said, per thousand,
        // on every answered row — recording or acting (t-6187).
        if let Some(guard) = choice.guard.filter(|_| !stood_in) {
            for (key, permille) in guard.permille() {
                note(&mut said, key, json!(permille));
            }
        }
        if acting && !judge.permits_application() {
            note(&mut said, "routeUse", json!(USE_SHADOW));
            note(&mut said, walk_words::PRESSED, json!(false));
            note(&mut said, REASON, json!(SEAT_RECORDING));
            walked.rows.push(row(mode, at, attempt, said));
            return walked;
        }
        // The hand goes out to one number either way: a control to press, or
        // a field to type into (t-6720). Everything up to the hand — the
        // row's words, the stand, the guards and the floor — is one road.
        if !matches!(choice.chosen, Chosen::MoreControls) {
            candidate_offset = 0;
        }
        let (chosen, typing) = match choice.chosen {
            Chosen::Mark(mark) => (mark, false),
            Chosen::Type(field) => (field, true),
            Chosen::MoreControls => {
                note(&mut said, walk_words::CHOSEN, json!(MORE_CONTROLS));
                note(&mut said, OPERATION, json!(MORE_CONTROLS));
                if !admit_action(acting, choice.guard, &mut said) {
                    walked.rows.push(row(mode, at, attempt, said));
                    return walked;
                }
                let Some(next) = asked.next_candidate_offset() else {
                    note(&mut said, REASON, json!("no_more_controls"));
                    note(&mut said, "routeUse", json!(USE_FALLBACK));
                    walked.rows.push(row(mode, at, attempt, said));
                    return walked;
                };
                candidate_offset = next;
                inspecting = true;
                ahead = None;
                note(&mut said, "candidateOffset", json!(candidate_offset));
                note(&mut said, "routeUse", json!(USE_APPLIED));
                walked.rows.push(row(mode, at, attempt, said));
                continue;
            }
            Chosen::Navigate(action) => {
                note(&mut said, walk_words::CHOSEN, json!(action.word()));
                note(&mut said, OPERATION, json!(action.word()));
                note(&mut said, CONTROL_KIND, json!(ControlKind::Plain.word()));
                if !admit_action(acting, choice.guard, &mut said) {
                    walked.rows.push(row(mode, at, attempt, said));
                    return walked;
                }
                let stopped = if !press_policy.permits_press_at(
                    choice.confidence,
                    ControlKind::Plain,
                    options.act_line,
                ) {
                    Some(Barred::LowConfidence.as_str())
                } else if !world.navigation().contains(&action) {
                    Some("navigation_unavailable")
                } else {
                    None
                };
                if let Some(reason) = stopped {
                    note(&mut said, REASON, json!(reason));
                    if reason == Barred::LowConfidence.as_str() {
                        note(&mut said, BARRED, json!(reason));
                    }
                    note(&mut said, walk_words::PRESSED, json!(false));
                    note(&mut said, "routeUse", json!(USE_FALLBACK));
                    walked.rows.push(row(mode, at, attempt, said));
                    return walked;
                }
                ahead = None;
                let performed = crate::run_evidence::observing(
                    json!({
                        "look_ms": look_ms,
                        "judgment": { "asked": true, "ms": judgment_ms, "confidence": choice.confidence },
                    }),
                    || world.navigate(action),
                );
                if !performed {
                    let reason = if world.window_lost() {
                        walk_words::WINDOW_LOST
                    } else {
                        "navigation_refused"
                    };
                    note(&mut said, REASON, json!(reason));
                    note(&mut said, walk_words::PRESSED, json!(false));
                    note(&mut said, "routeUse", json!(USE_FALLBACK));
                    walked.rows.push(row(mode, at, attempt, said));
                    return walked;
                }
                if action == Navigation::Wait {
                    waiting = true;
                } else if action == Navigation::ReadPixels {
                    inspecting = true;
                } else {
                    walked.pressed += 1;
                    note(&mut said, walk_words::PRESSED, json!(true));
                }
                pressed_so_far.push(action.word().to_string());
                note(&mut said, "routeUse", json!(USE_APPLIED));
                if action == Navigation::ReadPixels {
                    walked.rows.push(row(mode, at, attempt, said));
                    continue;
                }
                let reached = check_goal(world, &mut walked, &mut said);
                walked.rows.push(row(mode, at, attempt, said));
                if reached {
                    return walked;
                }
                continue;
            }
            Chosen::Submit => {
                note(&mut said, walk_words::CHOSEN, json!(SUBMIT));
                note(&mut said, OPERATION, json!(SUBMIT));
                let seen = before
                    .as_ref()
                    .expect("the screen this walk just looked at");
                let kind = submit_kind(seen, entry.as_deref(), asked.marks());
                note(&mut said, CONTROL_KIND, json!(kind.word()));
                // A Return is judged as a press is: the seat must be acting
                // and the two guards clean, and the confidence must reach the
                // floor of the control it may stand for. A second reader is
                // never asked — as for an entry, it names no field.
                if !admit_action(acting, choice.guard, &mut said) {
                    walked.rows.push(row(mode, at, attempt, said));
                    return walked;
                }
                if !press_policy.permits_press_at(choice.confidence, kind, options.act_line) {
                    note(&mut said, BARRED, json!(Barred::LowConfidence.as_str()));
                    note(&mut said, walk_words::PRESSED, json!(false));
                    note(&mut said, "routeUse", json!(USE_FALLBACK));
                    walked.rows.push(row(mode, at, attempt, said));
                    return walked;
                }
                if !judge.permits_application() {
                    note(&mut said, "routeUse", json!(USE_SHADOW));
                    note(&mut said, walk_words::PRESSED, json!(false));
                    note(&mut said, REASON, json!(SEAT_RECORDING));
                    walked.rows.push(row(mode, at, attempt, said));
                    return walked;
                }
                // Offered only right after an entry; an answer that names it
                // anyway has nothing to send.
                let Some(legend) = entry else {
                    note(&mut said, REASON, json!(NO_SUBMIT));
                    note(&mut said, walk_words::PRESSED, json!(false));
                    note(&mut said, "routeUse", json!(USE_FALLBACK));
                    walked.rows.push(row(mode, at, attempt, said));
                    return walked;
                };
                ahead = None;
                let sent = crate::run_evidence::observing(
                    json!({
                        "look_ms": look_ms,
                        "judgment": { "asked": true, "ms": judgment_ms, "confidence": choice.confidence },
                    }),
                    || world.submit(),
                );
                match sent {
                    Submitted::Sent => {
                        pressed_so_far.push(submitted_line(&legend));
                        walked.pressed += 1;
                        note(&mut said, walk_words::PRESSED, json!(true));
                        note(&mut said, "routeUse", json!(USE_APPLIED));
                    }
                    Submitted::Unverified => {
                        // The key may have arrived. It is counted as sent and
                        // never sent again: the walk ends here, and what it
                        // does last is read the screen, never press.
                        walked.pressed += 1;
                        note(&mut said, walk_words::PRESSED, json!(true));
                        note(&mut said, REASON, json!(SUBMIT_UNVERIFIED));
                        note(&mut said, "routeUse", json!(USE_FALLBACK));
                        check_goal(world, &mut walked, &mut said);
                        walked.rows.push(row(mode, at, attempt, said));
                        return walked;
                    }
                    Submitted::Refused { reason, code } => {
                        note(&mut said, REASON, json!(reason));
                        if let Some(code) = code {
                            note(&mut said, walk_words::REFUSAL, json!(code));
                        }
                        note(&mut said, walk_words::PRESSED, json!(false));
                        note(&mut said, "routeUse", json!(USE_FALLBACK));
                        walked.rows.push(row(mode, at, attempt, said));
                        return walked;
                    }
                }
                let reached = check_goal(world, &mut walked, &mut said);
                walked.rows.push(row(mode, at, attempt, said));
                if reached {
                    return walked;
                }
                continue;
            }
            Chosen::GiveUp | Chosen::Done => {
                let ended = match choice.chosen {
                    Chosen::Done => zerocode_core::screen_action::DONE,
                    _ => zerocode_core::screen_action::GIVE_UP,
                };
                note(&mut said, walk_words::CHOSEN, json!(ended));
                note(&mut said, "routeUse", json!(USE_FALLBACK));
                if drawing {
                    walked.rows.push(row(mode, at, attempt, said));
                    looked_again = true;
                    retry = Some(Retry {
                        waited_ms: None,
                        held: held_by(entry.as_ref().and(field.as_deref()), before.as_ref()),
                    });
                    just_entered = entry;
                    entry_field = field;
                    attempt -= 1;
                    continue 'steps;
                }
                // Giving up is the judgment saying the presses so far led
                // nowhere; `done` is it saying the opposite, which §4 leaves
                // out of the agreement where nothing checked it, rather than
                // counting on the judgment's own word.
                if choice.chosen == Chosen::GiveUp {
                    walked.agreed = Some(false);
                }
                if choice.chosen == Chosen::Done {
                    // The caller's own condition is asked before the
                    // judgment's word is taken: there, the walk got there;
                    // not there, the two disagree and the walk claims
                    // neither the end nor a mark on its presses. The page may
                    // still be drawing the words, so they are given a while.
                    check_goal(world, &mut walked, &mut said);
                    let comes_by = world.left_ms().saturating_sub(
                        u64::try_from(UNTIL_COMES_WITHIN.as_millis()).unwrap_or(u64::MAX),
                    );
                    while acting
                        && said.get(walk_words::RECHECK) == Some(&json!(false))
                        && world.left_ms() > comes_by
                        && world.pause(DRAWING_READ_AGAIN)
                    {
                        check_goal(world, &mut walked, &mut said);
                    }
                    match said.get(walk_words::RECHECK).and_then(Value::as_bool) {
                        Some(true) => {}
                        Some(false) => {
                            note(&mut said, REASON, json!(walk_words::UNTIL_ABSENT));
                            walked.agreed = None;
                        }
                        // The weaker of the two ends: nothing was checked, the
                        // judgment simply says it is there. The row says which
                        // end it was, so evidence never reads one as the other.
                        None => {
                            note(&mut said, walk_words::REACHED_BY, json!("judgment"));
                            walked.reached = Some(true);
                        }
                    }
                }
                walked.rows.push(row(mode, at, attempt, said));
                return walked;
            }
        };
        note(&mut said, walk_words::CHOSEN, json!(option_of(chosen)));
        if typing {
            note(&mut said, OPERATION, json!(TYPE_TEXT));
        }
        // The control the judgment named, by kind, on every row that names
        // one — recording or acting — and whether the one press rule lets it
        // go (t-6187).
        let (permitted, kind) = press_rule(
            press_policy,
            options.act_line,
            before
                .as_ref()
                .expect("the screen this walk just looked at"),
            chosen,
            choice.confidence,
        );
        note(&mut said, CONTROL_KIND, json!(kind.word()));

        // A seat that is not acting records what it would have pressed and
        // presses nothing — and says so, in the word the stand itself is
        // named by. Without it the row is a judgment with no consequence and
        // no account of why, which reads from the outside exactly like a
        // screen that had nothing worth pressing (t-5455).
        if !admit_action(acting, choice.guard, &mut said) {
            walked.rows.push(row(mode, at, attempt, said));
            return walked;
        }

        // The second rung ([`Options::rescue`]): a judgment under the seat's
        // press floor is put to the second reader as the same closed choice,
        // and its number is pressed under the same rule — or the walk steps
        // back to the person as it does today. An entry under the floor
        // steps back at once: the second reader answers one option and
        // names no field, so it rescues presses alone.
        let mut chosen = chosen;
        // The second reader's own answer, when it pressed: the ranking a
        // forked step reads its candidates off, in place of the seat's.
        let mut rescued_by: Option<ActionChoice> = None;
        if !permitted {
            let seen = before
                .as_ref()
                .expect("the screen this walk just looked at");
            let rescued = match rescue.as_deref_mut().filter(|_| options.rescue && !typing) {
                Some(team) => {
                    let asking = std::time::Instant::now();
                    let answered =
                        team.choose_within(&asked, Duration::from_millis(world.left_ms()));
                    let team_ms = u64::try_from(asking.elapsed().as_millis()).unwrap_or(u64::MAX);
                    let (word, mark) = second_rung(press_policy, options.act_line, seen, &answered);
                    if let (Some(_), Judged::Chose(second)) = (mark, &answered) {
                        rescued_by = Some(second.choice.clone());
                    }
                    note(
                        &mut said,
                        RESCUE,
                        json!({
                            "outcome": word,
                            "chosen": match &answered {
                                Judged::Chose(second) => chosen_word(second.choice.chosen),
                                Judged::Refused(token) => token.clone(),
                            },
                            "confidence": match &answered {
                                Judged::Chose(second) => json!(second.choice.confidence),
                                Judged::Refused(_) => Value::Null,
                            },
                            ELAPSED_MS.canonical: team_ms,
                        }),
                    );
                    mark
                }
                None => None,
            };
            match rescued {
                Some(mark) => {
                    walked.rescued += 1;
                    chosen = mark;
                    note(&mut said, RESCUED_BY, json!(RESCUED_BY_TEAM));
                    note(&mut said, walk_words::CHOSEN, json!(option_of(mark)));
                    note(
                        &mut said,
                        CONTROL_KIND,
                        json!(control_kind(seen, mark).word()),
                    );
                }
                None => {
                    if options.rescue && rescue.is_some() && !typing {
                        walked.rescue_failed += 1;
                    }
                    note(&mut said, BARRED, json!(Barred::LowConfidence.as_str()));
                    note(&mut said, walk_words::PRESSED, json!(false));
                    note(&mut said, "routeUse", json!(USE_FALLBACK));
                    walked.rows.push(row(mode, at, attempt, said));
                    return walked;
                }
            }
        }
        let chosen = chosen;

        if !judge.permits_application() {
            note(&mut said, "routeUse", json!(USE_SHADOW));
            note(&mut said, walk_words::PRESSED, json!(false));
            note(&mut said, REASON, json!(SEAT_RECORDING));
            walked.rows.push(row(mode, at, attempt, said));
            return walked;
        }

        if typing {
            // The entry (t-6720): the world writes — or remembers — the value
            // this field needs, presses the field by its pinned number and
            // types down the door's value road. No fork and nothing asked
            // ahead: an entry changes the very field it named, so the next
            // look is always another question.
            let seen = before
                .as_ref()
                .expect("the screen this walk just looked at");
            let legend = legend_of(seen, chosen);
            let went_in = crate::run_evidence::observing(
                json!({
                    "look_ms": look_ms,
                    "judgment": { "asked": true, "ms": judgment_ms, "confidence": choice.confidence },
                }),
                || world.type_into(chosen, at.goal),
            );
            let unverified = matches!(&went_in, Typed::Unverified { .. });
            match went_in {
                Typed::Entered { source, chars } | Typed::Unverified { source, chars } => {
                    looked_again = false;
                    note(&mut said, TYPED, typed_note(&source, chars));
                    tried.push(chosen);
                    pressed_so_far.push(typed_line(&legend));
                    if let Some(identity) = field_identity_of(seen, chosen) {
                        entered.push(identity);
                    }
                    walked.pressed += 1;
                    walked.typed += 1;
                    note(&mut said, walk_words::PRESSED, json!(true));
                    note(&mut said, "routeUse", json!(USE_APPLIED));
                    if unverified {
                        note(&mut said, REASON, json!("type_unverified"));
                        said[TYPED]["verified"] = json!(false);
                        note(&mut said, "routeUse", json!(USE_FALLBACK));
                        walked.rows.push(row(mode, at, attempt, said));
                        return walked;
                    }
                    just_entered = Some(legend);
                    entry_field = field_identity_of(seen, chosen);
                }
                Typed::Refused(token) => {
                    // The walk's own answer says why no value went in
                    // ([`stop_reason`]): no login, a wire that never
                    // answered, a value the seat refused, and of a door that
                    // sent nothing what it said, as for any press below.
                    let refusal = world.press_refusal();
                    note(&mut said, REASON, json!(refusal.unwrap_or(&token)));
                    note(&mut said, TYPED, json!({ "outcome": token }));
                    note(&mut said, "routeUse", json!(USE_FALLBACK));
                    note(&mut said, walk_words::PRESSED, json!(false));
                    walked.rows.push(row(mode, at, attempt, said));
                    if refusal == Some(walk_words::CONTROL_MOVED) && !looked_again {
                        looked_again = true;
                        inspecting = true;
                        continue;
                    }
                    return walked;
                }
            }
        } else {
            // The forked step (t-6044): on a phone whose judgment ranked two or
            // more controls, the branching seat may try the top candidates on a
            // saved device and make the comparison's pick canonical. Off, it is
            // the press below exactly; every other way out presses the number
            // chosen above — the first candidate — as today. A step the second
            // reader pressed for is forked on the second reader's own ranking:
            // its answer is the choice the walk goes out with (t-6132 S3).
            let forked = branch::step(
                &branch::Step {
                    branching,
                    at,
                    attempt,
                    screen: before.as_ref(),
                    choice: rescued_by.as_ref().unwrap_or(&choice),
                    chosen,
                    look_ms,
                },
                judge,
                world,
            );
            if forked.mark != chosen {
                // The screen seat's row keeps its own answer; the number the hand
                // went out with is the fork's, and the row says so.
                note(&mut said, "forked", json!(format!("mark:{}", forked.mark)));
            }
            let chosen = forked.mark;
            if let Some(row) = forked.row {
                fork = Some(branch::Pending {
                    row: walked.forks.len(),
                    same_pick: forked.same_pick,
                });
                walked.forks.push(row);
            }

            if !judge.permits_application() {
                note(&mut said, "routeUse", json!(USE_SHADOW));
                note(&mut said, walk_words::PRESSED, json!(false));
                note(&mut said, REASON, json!(SEAT_RECORDING));
                walked.rows.push(row(mode, at, attempt, said));
                return walked;
            }

            let seen = before
                .as_ref()
                .expect("the screen this walk just looked at");
            let legend = legend_of(seen, chosen);
            // Ask ahead ([`Options::overlap`]), before the press: the next
            // question as the last look would put it — this screen, the chosen
            // number spent, its legend among `pressed` — begun now, so the
            // judgment runs while the press lands and the next look is taken.
            // Only a goal walk comes back to a look; not after a link, whose
            // screen is another page; not when one more stand on this screen
            // would end the walk before it asked; not on the last step, which
            // asks nothing more.
            // A forked step asks ahead only once its canonical number stands: the
            // fork's own presses and looks are the fork's and not the walk's, so
            // nothing was begun over them, and the question begun here names the
            // number the hand goes out with.
            if options.overlap
                && world.asks_ahead_of_the_press()
                && matches!(at.why, Why::Goal { .. })
                && attempt < at.steps()
                && still + 1 < SAME_SCREEN_LIMIT
                && !presses_a_link(seen, chosen)
            {
                let mut tried_ahead = tried.clone();
                tried_ahead.push(chosen);
                let mut pressed_ahead = pressed_so_far.clone();
                pressed_ahead.push(legend.clone());
                // Every head the look's own question will ask, so the answer in
                // flight can be the one request the next step makes.
                ahead = ask_with(
                    &ActionLook {
                        goal: at.goal,
                        errand: at.asked(),
                        at: seen.at.asked(),
                        tried: &tried_ahead,
                        items: &seen.items,
                        pressed: &pressed_ahead,
                        shows: &seen.shows,
                    },
                    &seen.beside(
                        world.types(),
                        &seen.fields_left(&entered),
                        world.navigation(),
                    ),
                )
                .and_then(|question| judge.begin(&question));
                ahead_revision = seen.snapshot.workspace_revision;
            }
            let pressed = match forked.pressed {
                Some(pressed) => pressed,
                None => crate::run_evidence::observing(
                    json!({
                        "look_ms": look_ms,
                        "judgment": { "asked": true, "ms": judgment_ms, "confidence": choice.confidence },
                    }),
                    || world.press(chosen),
                ),
            };
            if !pressed {
                let refusal = world.press_refusal();
                if world.window_lost() {
                    note(&mut said, REASON, json!(walk_words::WINDOW_LOST));
                } else if let Some(refusal) = refusal {
                    note(&mut said, REASON, json!(refusal));
                }
                note(&mut said, "routeUse", json!(USE_FALLBACK));
                note(&mut said, walk_words::PRESSED, json!(false));
                walked.rows.push(row(mode, at, attempt, said));
                if refusal == Some(walk_words::CONTROL_MOVED) && !looked_again {
                    looked_again = true;
                    // No press was made here for the next look to show nothing of.
                    inspecting = true;
                    continue;
                }
                return walked;
            }
            looked_again = false;
            tried.push(chosen);
            pressed_so_far.push(legend);
            walked.pressed += 1;
            note(&mut said, walk_words::PRESSED, json!(true));
            note(&mut said, "routeUse", json!(USE_APPLIED));
            let settled = world.settled();
            if let Some(settled) = &settled {
                note(&mut said, SETTLE, settled.note.clone());
            }
            // The screen the next question is asked on: the one a phone's press
            // settled on (t-6385), or — for a page whose press answered before
            // it settled — the page as the press changed it (t-9712); never
            // after a link, whose page is another's, and never a page the press
            // left as it was pressed: its change may still be on the way (a
            // result a fetch renders), so the look after its settle asks in
            // turn. The browser door settles such a press before it answers
            // (t-9876); this holds the walk to the same rule on any other.
            let left = match settled.and_then(|settled| settled.screen) {
                Some(screen) => Some(screen),
                None => world
                    .unsettled()
                    .filter(|page| !presses_a_link(seen, chosen) && !seen.same_as(page)),
            };
            // Ask ahead on it: the next question as the loop's own head will
            // put it — a screen that moved starts its numbers afresh, one that
            // did not keeps what it spent — begun now, so the judgment is
            // answered while the full look (a phone's) or the settle and the
            // look (a page's) are taken. The look's question decides: the same
            // bytes use the answer, any other drops it (an element only the
            // full look finds, a screen still moving).
            if options.overlap
                && ahead.is_none()
                && matches!(at.why, Why::Goal { .. })
                && attempt < at.steps()
                && let Some(screen) = left
            {
                let moved = !seen.same_as(&screen);
                if moved || still + 1 < SAME_SCREEN_LIMIT {
                    let tried_next = if moved { Vec::new() } else { tried.clone() };
                    ahead = ask_with(
                        &ActionLook {
                            goal: at.goal,
                            errand: at.asked(),
                            at: screen.at.asked(),
                            tried: &tried_next,
                            items: &screen.items,
                            pressed: &pressed_so_far,
                            shows: &screen.shows,
                        },
                        &screen.beside(
                            world.types(),
                            &screen.fields_left(&entered),
                            world.navigation(),
                        ),
                    )
                    .and_then(|question| judge.begin(&question));
                    ahead_revision = screen.snapshot.workspace_revision;
                }
            }
            // A page whose press answered before it settled is settled now,
            // behind the judgment just begun (t-9712). The settle's own words go
            // on the row; a page that did not end `ready` — still moving at the
            // wall, another document, a pane gone, a settle nobody heard end —
            // cancels that judgment, and the next look reads the page again.
            if let Some(late) = world.settle() {
                let ready = zerocode_core::agent_browser::settle_said_ready(&late.note);
                note(&mut said, SETTLE, late.note);
                if !ready && let Some(begun) = ahead.take() {
                    drop(begun);
                    walked.cancelled += 1;
                    cancelled = true;
                }
            }
        }

        match at.why {
            Why::Cleared { next, .. } => {
                note(&mut said, "resumedFrom", json!(next));
                let after = world.walk_from(next);
                // Pressing is not succeeding: the row's `recheck` is the walk
                // that followed, read from its own report, never the door's
                // exit code.
                let cleared = after
                    .as_ref()
                    .is_some_and(|report| cleared_past(report, next));
                note(&mut said, walk_words::RECHECK, json!(cleared));
                walked.agreed = Some(cleared);
                walked.rows.push(row(mode, at, attempt, said));
                walked.report = after;
                // The re-walk is the forked step's next step (t-6044): past
                // the stop is the walk going on, the same stop again a retry.
                branch::settle(
                    &mut walked,
                    fork.take(),
                    if cleared {
                        NextStep::Reached
                    } else {
                        NextStep::SameScreen
                    },
                );
                if cleared {
                    return walked;
                }
            }
            Why::Goal { .. } => {
                // The caller's own condition, asked of the screen. It is the
                // only verified end a goal walk has; `done` is a judgment's
                // word about itself.
                let reached = check_goal(world, &mut walked, &mut said);
                walked.rows.push(row(mode, at, attempt, said));
                if reached {
                    branch::settle(&mut walked, fork.take(), NextStep::Reached);
                    return walked;
                }
            }
        }
    }
    walked
}

fn admit_action(acting: bool, guard: Option<Guard>, said: &mut Value) -> bool {
    let refusal = if !acting {
        Some((SEAT_RECORDING, USE_SHADOW))
    } else {
        guard.and_then(Guard::stops).map(|stopped| {
            let word = Barred::from(stopped).as_str();
            note(said, BARRED, json!(word));
            (word, USE_FALLBACK)
        })
    };
    if let Some((reason, route)) = refusal {
        note(said, "routeUse", json!(route));
        note(said, walk_words::PRESSED, json!(false));
        note(said, REASON, json!(reason));
        return false;
    }
    true
}

fn check_goal(world: &mut dyn World, walked: &mut Walked, said: &mut Value) -> bool {
    let reached = world.reached();
    let source = world.check_source();
    if let Some(source) = source {
        // Another reader's verdict is set aside whatever this one answers:
        // the walk left that reader because it could not see the screen.
        for row in &mut walked.rows {
            if row.get("checkSource").and_then(Value::as_str) != Some(source)
                && let Some(previous) = row
                    .as_object_mut()
                    .and_then(|row| row.remove(walk_words::RECHECK))
            {
                row["priorOracleCheck"] =
                    json!({ "source": row.get("checkSource"), "recheck": previous });
                walked.agreed = None;
            }
        }
    }
    if let Some(reached) = reached {
        if let Some(source) = source {
            note(said, "checkSource", json!(source));
        }
        note(said, walk_words::RECHECK, json!(reached));
        walked.agreed = Some(reached);
        if reached {
            walked.reached = Some(true);
        }
    }
    reached == Some(true)
}

fn second_rung(
    policy: &JevUse,
    line: Option<u16>,
    seen: &Screen,
    answered: &Judged,
) -> (String, Option<usize>) {
    match answered {
        Judged::Refused(token) => (token.clone(), None),
        Judged::Chose(second) => match second.choice.chosen {
            Chosen::GiveUp => (zerocode_core::screen_action::GIVE_UP.to_string(), None),
            Chosen::Done => (zerocode_core::screen_action::DONE.to_string(), None),
            // A second reader names one option and never a field
            // ([`ActionAsk::choice_of`]); an entry is not a press it rescues.
            Chosen::Type(_) => (TYPE_TEXT.to_string(), None),
            Chosen::Submit => (SUBMIT.to_string(), None),
            Chosen::Navigate(action) => (action.word().to_string(), None),
            Chosen::MoreControls => (MORE_CONTROLS.to_string(), None),
            Chosen::Mark(mark)
                if !press_rule(policy, line, seen, mark, second.choice.confidence).0 =>
            {
                (Barred::LowConfidence.as_str().to_string(), None)
            }
            Chosen::Mark(mark) if presses_a_link(seen, mark) => ("link".to_string(), None),
            Chosen::Mark(mark) => ("pressed".to_string(), Some(mark)),
        },
    }
}

/// The second reader in place of a judge that is rate-limited and cannot be
/// waited for (t-200652): the same closed choice, put once, its number
/// pressed under the seat's own press rule. The judge's answer carries the
/// two guards; this one never came, so the reader's own reading of them
/// stands in. An answer without it presses nothing, and one that reads the
/// screen as giving orders or as a wall presses nothing either, as the
/// judge's would not. What the reader said goes on `said` in every case, as
/// the rescue of a judgment under the floor puts it.
fn second_reader_for_a_limited_judge(
    team: &mut dyn ActionJudge,
    asked: &ActionAsk,
    seen: &Screen,
    policy: &JevUse,
    line: Option<u16>,
    left: Duration,
    said: &mut Value,
) -> Option<ActionRead> {
    let asking = std::time::Instant::now();
    let answered = team.choose_within(asked, left);
    let team_ms = u64::try_from(asking.elapsed().as_millis()).unwrap_or(u64::MAX);
    let (mut word, mark) = second_rung(policy, line, seen, &answered);
    let mut reading = Vec::new();
    let mut stands_in = false;
    if let (Some(_), Judged::Chose(second)) = (mark, &answered) {
        match second.choice.guard {
            None => word = crate::systemone::SCHEMA.to_string(),
            Some(guard) => {
                reading = guard.permille().to_vec();
                if let Some(stopped) = guard.stops() {
                    word = Barred::from(stopped).as_str().to_string();
                    // The stop is noted as the judge's own would be: barred,
                    // not pressed, and why.
                    let _ = admit_action(true, Some(guard), said);
                } else {
                    stands_in = true;
                }
            }
        }
    }
    let mut asked_of_it = json!({
        "outcome": word,
        "chosen": match &answered {
            Judged::Chose(second) => chosen_word(second.choice.chosen),
            Judged::Refused(token) => token.clone(),
        },
        "confidence": match &answered {
            Judged::Chose(second) => json!(second.choice.confidence),
            Judged::Refused(_) => Value::Null,
        },
        ELAPSED_MS.canonical: team_ms,
    });
    for (name, permille) in reading {
        asked_of_it[name] = json!(permille);
    }
    note(said, RESCUE, asked_of_it);
    match answered {
        Judged::Chose(second) if stands_in => Some(second),
        _ => None,
    }
}

/// The word a row names what an answer chose by: the number's option, or
/// the end it chose.
fn chosen_word(chosen: Chosen) -> String {
    match chosen {
        Chosen::Mark(mark) | Chosen::Type(mark) => option_of(mark),
        Chosen::GiveUp => zerocode_core::screen_action::GIVE_UP.to_string(),
        Chosen::Done => zerocode_core::screen_action::DONE.to_string(),
        Chosen::Submit => SUBMIT.to_string(),
        Chosen::Navigate(action) => action.word().to_string(),
        Chosen::MoreControls => MORE_CONTROLS.to_string(),
    }
}

/// What a row says of an entry that went in (t-6720): where its value came
/// from and how many characters it was — never the value. A written value
/// names its model and how long it took; a reused one names neither, so no
/// counter reads it as a sample of the model.
fn typed_note(source: &ValueSource, chars: usize) -> Value {
    let mut note = json!({ "source": source.word(), "chars": chars });
    if let (
        ValueSource::Written {
            model,
            ms,
            answered,
        },
        Some(fields),
    ) = (source, note.as_object_mut())
    {
        fields.insert(MODEL.canonical.to_string(), json!(model));
        fields.insert("valueMs".to_string(), json!(ms));
        if let Some(road) = answered.note().as_object() {
            fields.extend(road.clone());
        }
    }
    note
}

/// What a row says the observation heads chose (t-6720): per head, the
/// look's own number of the candidate (`null` for none), the head's
/// confidence, and the candidate's own identity as the look carried it.
fn observed_note(seen: &Screen, observed: &[zerocode_core::screen_action::Observed]) -> Value {
    let mut note = serde_json::Map::new();
    for one in observed {
        let candidate = one
            .chosen
            .and_then(|number| seen.snapshot.of_head(one.head).get(number.checked_sub(1)?));
        let identity = candidate
            .and_then(|candidate| candidate.get(SELECTOR_KEY))
            .cloned()
            .unwrap_or(Value::Null);
        note.insert(
            one.head.head().to_string(),
            json!({
                "chosen": one.chosen,
                "confidence": one.confidence,
                (SELECTOR_KEY): identity,
            }),
        );
    }
    Value::Object(note)
}

/// The one press rule every press of a walk passes — the seat's own answer,
/// a second reader's, a fork's pick (t-6187): the seat's floor for a plain
/// control — or the act line its labels drew (`line`, t-9468) — and nine in
/// ten for one a press cannot take back ([`JevUse::permits_press_at`]). The
/// control's kind comes back for the row.
fn press_rule(
    policy: &JevUse,
    line: Option<u16>,
    seen: &Screen,
    mark: usize,
    confidence: f64,
) -> (bool, ControlKind) {
    let kind = control_kind(seen, mark);
    (policy.permits_press_at(confidence, kind, line), kind)
}

/// The kind of the control `mark` names on `seen`, read off the legend line
/// the question offered it under ([`kind_of`]).
fn control_kind(seen: &Screen, mark: usize) -> ControlKind {
    kind_of(&legend_of(seen, mark))
}

/// The kind of consequence a Return can have: the strictest kind among the
/// field it was typed into and the controls the question offered. A Return
/// presses whichever control the page lets it press — a form's own send or
/// submit button — and the look cannot say which, so it is never held to a
/// looser floor than pressing any control the judge could have chosen instead
/// ([`press_rule`]).
fn submit_kind(seen: &Screen, entered: Option<&str>, offered: &[usize]) -> ControlKind {
    let held = entered
        .map(str::to_string)
        .into_iter()
        .chain(offered.iter().map(|mark| legend_of(seen, *mark)))
        .any(|legend| kind_of(&legend) == ControlKind::Destructive);
    if held {
        ControlKind::Destructive
    } else {
        ControlKind::Plain
    }
}

/// The control `mark` names on `seen`, as the legend named it — what a walk
/// writes among `pressed` once it has pressed it.
fn legend_of(seen: &Screen, mark: usize) -> String {
    seen.items
        .iter()
        .find(|item| item.get("mark").and_then(Value::as_u64) == u64::try_from(mark).ok())
        .and_then(zerocode_core::computer_use_protocol::marks::legend_line)
        .unwrap_or_else(|| format!("mark:{mark}"))
}

/// The observed identity of a field across renumbered looks.
fn field_identity_of(seen: &Screen, mark: usize) -> Option<String> {
    if matches!(seen.at, Seen::Desk { .. }) {
        let field =
            seen.snapshot.fields.iter().find(|field| {
                field.get("mark").and_then(Value::as_u64) == u64::try_from(mark).ok()
            })?;
        return Some(json!([seen.snapshot.epoch, field.get("identity")?]).to_string());
    }
    seen.items
        .iter()
        .find(|item| item.get("mark").and_then(Value::as_u64) == u64::try_from(mark).ok())
        .and_then(|item| item.get(SELECTOR_KEY))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// What the field `identity` names holds on `seen` — read by the look's own
/// selector for it ([`field_identity_of`]), and `None` when the look shows no
/// such field or reads no value in it.
fn field_value_of<'a>(seen: &'a Screen, identity: &str) -> Option<&'a str> {
    seen.snapshot
        .fields
        .iter()
        .find(|field| {
            field
                .get("mark")
                .and_then(Value::as_u64)
                .and_then(|mark| usize::try_from(mark).ok())
                .is_some_and(|mark| field_identity_of(seen, mark).as_deref() == Some(identity))
        })?
        .get(snapshot::FIELD_VALUE_KEY)?
        .as_str()
        .filter(|value| !value.is_empty())
}

/// What an attempt that waited out its judge's rate limit, or for a screen
/// still being drawn, hands the attempt that asks again (t-198466).
struct Retry {
    /// How long the wait for the rate limit took, in milliseconds of the
    /// world's clock; `None` when no limit was waited for.
    waited_ms: Option<u64>,
    /// The field a Return was pending for, and what it held when the wait
    /// began; `None` when no Return was pending, or the look read no value.
    held: Option<(String, String)>,
}

impl Retry {
    /// Whether `screen`, the look after the wait, shows the field the pending
    /// Return was earned in holding what it held before the wait.
    fn holds(&self, screen: &Screen) -> bool {
        self.held.as_ref().is_some_and(|(field, value)| {
            field_value_of(screen, field).is_some_and(|now| now == value)
        })
    }
}

/// The field a Return is pending for and what `seen` shows it holding.
fn held_by(field: Option<&str>, seen: Option<&Screen>) -> Option<(String, String)> {
    let field = field?;
    Some((field.to_string(), field_value_of(seen?, field)?.to_string()))
}

/// Whether the screen goes on from `seen` and then stands, or is still going
/// when [`SCREEN_DRAWS_ON_WITHIN`] is up. A stop, or a look that does not come,
/// is no.
fn draws_on(world: &mut dyn World, seen: &Screen) -> bool {
    let within_ms = u64::try_from(SCREEN_DRAWS_ON_WITHIN.as_millis()).unwrap_or(u64::MAX);
    let by = world.left_ms().saturating_sub(within_ms);
    let mut last: Option<Screen> = None;
    while world.left_ms() > by {
        if !world.pause(DRAWING_READ_AGAIN) {
            return false;
        }
        let Some(now) = world.look() else {
            return false;
        };
        if !now.same_as(seen) && last.is_some_and(|last| last.same_as(&now)) {
            return true;
        }
        last = Some(now);
    }
    last.is_some_and(|last| !last.same_as(seen))
}

/// How long a walk waits for a judge's rate limit, when it can: what the judge
/// asked for, never less, or [`RATE_LIMIT_BACKOFF`] when it named nothing.
/// `None` when that is more than [`RATE_LIMIT_WAIT_CAP`], or when what the call
/// has left after it would not hold a question — the bar every step is held to
/// ([`ACTION_DEADLINE`]).
fn rate_wait(asks_ms: Option<u64>, left_ms: u64) -> Option<Duration> {
    let wait = asks_ms.map_or(RATE_LIMIT_BACKOFF, Duration::from_millis);
    let wait_ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
    let step_ms = u64::try_from(ACTION_DEADLINE.as_millis()).unwrap_or(u64::MAX);
    (wait <= RATE_LIMIT_WAIT_CAP && left_ms.saturating_sub(wait_ms) > step_ms).then_some(wait)
}

/// Whether the control `mark` names on `seen` carries the screen elsewhere.
fn presses_a_link(seen: &Screen, mark: usize) -> bool {
    seen.items
        .iter()
        .find(|item| item.get("mark").and_then(Value::as_u64) == u64::try_from(mark).ok())
        .is_some_and(moves_the_page)
}

/// Write the walk's rows down, in both of the places a screen seat's row
/// belongs (§4, decision 3), through the one appender every Jev ledger is
/// written by:
///
/// - the walk's evidence folder, where the rows are part of what the run
///   renders — `dir` is that folder, and a walk recording no evidence has
///   none;
/// - `<config home>/jev/<seat>.jsonl`, the root every seat's ledger is judged
///   and counted under. That write goes through
///   [`crate::systemone::record_rows`], so a screen seat's rows are judged by
///   the writer that appended them — the road the orchestration seats already
///   take — and `zo jev summary` reads all eight seats under one root instead
///   of three of them scattered a session folder at a time.
///
/// A folder or a file that will not take them is said once on stderr and
/// never raised: a walk's record is not worth failing a walk that already
/// happened.
pub fn write_rows(
    seat: &JevUse,
    wire: &crate::systemone::Wire,
    dir: Option<&std::path::Path>,
    rows: &[Value],
    now_ms: i64,
) {
    if rows.is_empty() {
        return;
    }
    if let Some(dir) = dir {
        crate::systemone::append_rows(&dir.join(seat.ledger), rows);
    }
    if let Some(ledger) = crate::systemone::ledger_of(wire, seat) {
        crate::systemone::record_rows(seat, &ledger, rows, now_ms);
    }
}

/// A row's words with when it was asked, how long the judgment took, and what
/// it cost at the Jev door when the judge says — under the keys every Jev
/// ledger spells them with, so the one counter that reads every seat
/// (`zo jev summary`) counts this seat too.
///
/// The clock and the wall time were missing until 2026-09-20: the walk timed
/// its judgment and threw the number away, and a row with no `at` fell
/// outside every "today" and "7d" window, so the three screen seats read as
/// "never asked" on the settings card with 41 rows on disk.
fn stamped(mut said: Value, spent: Option<&Spent>, elapsed_ms: u64, now_ms: i64) -> Value {
    if let Some(fields) = said.as_object_mut() {
        fields.insert(AT.canonical.to_string(), json!(now_ms));
        fields.insert(ELAPSED_MS.canonical.to_string(), json!(elapsed_ms));
    }
    if let Some(spent) = spent {
        spent.stamp(&mut said);
    }
    said
}

/// Whether a report shows the walk getting past the step it had stopped at:
/// it finished, or it stopped somewhere later. Stopping at the same step
/// again is the obstacle still standing.
fn cleared_past(report: &Value, was: usize) -> bool {
    if report["done"] == json!(true) {
        return true;
    }
    report["stoppedAt"]
        .as_u64()
        .and_then(|at| usize::try_from(at).ok())
        .is_none_or(|at| at > was)
}

pub mod branch;
#[cfg(test)]
mod chrome_tests;
pub mod desk;
#[cfg(test)]
pub(crate) mod guard_fixtures;
#[cfg(test)]
mod limited_judge_tests;
pub mod live;
#[cfg(test)]
mod probe;
#[cfg(test)]
mod rate_limit_tests;
#[cfg(test)]
mod submit_tests;
pub mod team;
pub mod value;
pub mod walk;
#[cfg(test)]
mod window_tests;

#[cfg(test)]
mod tests;
