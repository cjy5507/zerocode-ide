//! Every road out of this window, by name (t-6428).
//!
//! Leaving the window cuts what runs in its panes — a worker's turn, the
//! gate it left running in the background — so each road is named where it
//! begins, and the goodbye says which one it was
//! (`orchestration::window_exiting`). Measured before this module existed,
//! over 37 hours of the window's own log (2026-09-22 12:13 – 09-24 01:32):
//! nine exits with workers seated, twenty sleeping panes, and every one of
//! the nine the main window closing — `window destroyed: main`, then tauri's
//! `ExitRequested` without a code — none of them through a restart button.
//!
//! On a Mac the main window's close is no road out by itself: it hides the
//! window and the work goes on (`native_tray`), unless the person asked a close
//! to quit (`quit_on_close`) or the Quit guard could not be installed.

use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use crate::orchestration::restart_census::Busy;

/// A road out of this window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExitRoad {
    /// A restart button (`relaunch_window`), by the door it stands in when
    /// the window named one.
    Restart(Option<RestartDoor>),
    /// The last window closed — its red button, ⌘W. tauri says so only
    /// once the window is gone (`ExitRequested` without a code). A Mac's main
    /// window hides instead, unless its close was asked to quit.
    Close,
    /// `terminate:` — ⌘Q, the Dock's Quit, a logout or a shutdown.
    Terminate,
    /// The menu-bar icon's Quit.
    Tray,
    /// The window's own `app.exit(code)`, with no road named before it.
    App,
}

/// The four restart buttons: the lane's 「새 빌드 준비됨」 toast (t-3005),
/// the update feed's install (t-3191), the settings notice beside them, and
/// the window material's relaunch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RestartDoor {
    UpdateToast,
    UpdateInstall,
    SettingsNotice,
    WindowMaterial,
}

/// Each door's word, in one table: the window names its door with it, and
/// the goodbye's line says it back.
const DOORS: [(RestartDoor, &str); 4] = [
    (RestartDoor::UpdateToast, "update-toast"),
    (RestartDoor::UpdateInstall, "update-install"),
    (RestartDoor::SettingsNotice, "settings-notice"),
    (RestartDoor::WindowMaterial, "window-material"),
];

impl RestartDoor {
    /// The door a word names, or `None` for a word no door wears.
    pub(crate) fn named(word: &str) -> Option<Self> {
        DOORS
            .iter()
            .find(|(_, held)| *held == word)
            .map(|(door, _)| *door)
    }

    pub(crate) fn word(self) -> &'static str {
        DOORS
            .iter()
            .find(|(door, _)| *door == self)
            .map_or("", |(_, word)| word)
    }
}

impl fmt::Display for ExitRoad {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Restart(Some(door)) => write!(out, "restart:{}", door.word()),
            Self::Restart(None) => out.write_str("restart"),
            Self::Close => out.write_str("close"),
            Self::Terminate => out.write_str("terminate"),
            Self::Tray => out.write_str("tray"),
            Self::App => out.write_str("app"),
        }
    }
}

/// A restart button, or the main window's close (also used by macOS Quit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asking {
    Restart(Option<RestartDoor>),
    Close,
}

impl Asking {
    /// A road by the window's word for it — `restart`, with the door it
    /// stands in, or `close`.
    pub(crate) fn named(road: &str, door: Option<&str>) -> Option<Self> {
        match road {
            "restart" => Some(Self::Restart(door.and_then(RestartDoor::named))),
            "close" => Some(Self::Close),
            _ => None,
        }
    }

    pub(crate) fn patience(self) -> Patience {
        match self {
            Self::Restart(_) => RESTART_PATIENCE,
            Self::Close => CLOSE_PATIENCE,
        }
    }

    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Restart(_) => "restart",
            Self::Close => "close",
        }
    }
}

/// A second, in the table's milliseconds.
pub(crate) const SECOND_MS: i64 = 1_000;

/// A minute, in the table's milliseconds.
pub(crate) const MINUTE_MS: i64 = 60_000;

/// How long a road that asks will wait, in one table (t-6428).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Patience {
    /// The longest 「끝나면」 waits for the first gap: nothing running under
    /// any worker's pane and nothing the window could not read.
    pub(crate) gap_wait_ms: i64,
    /// How long the road's notice stands on the screen before a wait that
    /// found its gap goes (t-67936); `None` goes at once, as a press does.
    pub(crate) notice_ms: Option<i64>,
    /// How long the person's hands must have rested before a standing notice
    /// may end (t-67936): a key they pressed inside it holds the road until
    /// they have been still this long.
    pub(crate) rest_ms: i64,
}

/// A restart waits half an hour for the first gap, then asks again. Measured
/// over the workers' own transcripts (09-16 – 09-24, 780 background
/// commands): half end within 3.2 minutes, nine in ten within 14.7, and 97 %
/// within 30 — a turn is not waited out (half run past 56 minutes), only
/// what runs under it.
///
/// And a wait never goes unseen (t-67936). On 2026-10-21 the window
/// restarted twice by this road (05:05 and 12:37, each a clean exit), and the
/// person saw both as 「갑자기 꺼짐」: a wait goes at a gap the census finds,
/// which can come half an hour after the press, in the middle of a sentence.
/// So the road shows its notice ten seconds first — long enough to read one
/// line and reach its 취소 — and a key pressed inside it holds the road until
/// the hands have rested five seconds: five of the window's typing-run gaps
/// (`TYPING_RUN_GAP_MS`, the longest pause inside a word), so a person who
/// stopped that long is reading, not mid-word. A restart pressed 「지금」, or
/// with nothing to cut, goes at once: the person is looking at it.
const RESTART_PATIENCE: Patience = Patience {
    gap_wait_ms: 30 * MINUTE_MS,
    notice_ms: Some(10 * SECOND_MS),
    rest_ms: 5 * SECOND_MS,
};

/// A close waits ten minutes (82 % of those commands end within it) and
/// then asks again. Silence is not permission to interrupt work.
const CLOSE_PATIENCE: Patience = Patience {
    gap_wait_ms: 10 * MINUTE_MS,
    notice_ms: None,
    rest_ms: 0,
};

/// What the person chose when asked, said back in the goodbye's line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Choice {
    /// Nothing asked: nothing was busy, or the road asks nobody.
    #[default]
    Unasked,
    /// 「지금」: leave now, whatever runs.
    Now,
    /// 「끝나면」, and the first gap came.
    Gap,
}

/// Each choice's word in the goodbye's line, in one table.
const CHOICES: [(Choice, &str); 3] = [
    (Choice::Unasked, "unasked"),
    (Choice::Now, "now"),
    (Choice::Gap, "gap"),
];

impl Choice {
    pub(crate) fn word(self) -> &'static str {
        CHOICES
            .iter()
            .find(|(held, _)| *held == self)
            .map_or("", |(_, word)| word)
    }
}

/// A 「끝나면」 armed: which road, since when, and the line it last said.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wait {
    asking: Asking,
    since_ms: i64,
    told: Option<WaitLine>,
    /// Whether the log has said this wait's census went unanswered
    /// (t-49062): said once, until a census answers it again.
    unread_said: bool,
}

/// The line a wait stands on the screen as: what still runs, the turns under
/// way it waits out (a restart waits out no worker's turn), what nobody could
/// read, how many whole minutes it has waited and the most it will. Said again
/// when any of them moves — at most once a minute while nothing else does — so
/// the window keeps no clock of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WaitLine {
    pub(crate) request_id: u64,
    pub(crate) road: &'static str,
    pub(crate) running: usize,
    pub(crate) unknown: usize,
    pub(crate) turning: usize,
    pub(crate) conversations: usize,
    pub(crate) unheard_conversations: usize,
    pub(crate) waited_min: i64,
    pub(crate) wait_min: i64,
}

impl WaitLine {
    /// The line for a wait on `asking` that has waited `waited_ms` with
    /// this census.
    pub(crate) fn of(
        request_id: u64,
        asking: Asking,
        busy: crate::orchestration::restart_census::Busy,
        waited_ms: i64,
    ) -> Self {
        Self {
            request_id,
            road: asking.word(),
            running: busy.running,
            unknown: busy.unknown,
            turning: if asking == Asking::Close {
                busy.turning
            } else {
                0
            },
            conversations: busy.conversations,
            unheard_conversations: busy.unheard_conversations,
            waited_min: waited_ms / MINUTE_MS,
            wait_min: asking.patience().gap_wait_ms / MINUTE_MS,
        }
    }
}

/// A wait that found its gap and has not gone yet (t-67936): its notice
/// stands on the screen — which road, when it was raised and the earliest it
/// may go, and what its line last said (whole seconds left, and whether the
/// person's typing holds it).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Notice {
    asking: Asking,
    raised_ms: i64,
    due_ms: i64,
    told: Option<(i64, bool)>,
}

/// The line a notice stands on the screen as (t-67936): its road and door,
/// the whole seconds left, and whether the person's typing is holding it.
/// Said again when either moves, so the window keeps no clock of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NoticeLine {
    pub(crate) request_id: u64,
    pub(crate) road: &'static str,
    pub(crate) door: Option<&'static str>,
    pub(crate) seconds: i64,
    pub(crate) held: bool,
}

impl NoticeLine {
    fn of(request_id: u64, asking: Asking, seconds: i64, held: bool) -> Self {
        Self {
            request_id,
            road: asking.word(),
            door: match asking {
                Asking::Restart(door) => door.map(RestartDoor::word),
                Asking::Close => None,
            },
            seconds,
            held,
        }
    }
}

/// How a notice ended (t-67936), for the door's line: how long it stood,
/// and how much of that the person's typing held it past its time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Went {
    stood_ms: i64,
    held_ms: i64,
}

/// What the beat does about the way out, this second.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ExitBeat {
    Nothing,
    /// The wait's line moved.
    Tell(WaitLine),
    /// The notice's line moved — or it was just raised (t-67936).
    Notice(NoticeLine),
    /// The wait ran out on a road that asks again.
    AskAgain(Asking, Busy, u64),
    /// Go, by this road.
    Leave(Asking),
    /// The census did not answer the wait on this road within
    /// [`LEDGER_PATIENCE`] (t-49062): unknown counts as busy, so the wait
    /// stands — said once, until a census answers it again.
    Unread(Asking),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Display {
    Pending,
    Web,
    Native,
}

#[derive(Clone, Copy, Debug)]
struct Question {
    busy: Busy,
    display: Display,
}

/// The window's way out, as far as it has got.
#[derive(Debug, Default)]
struct Exiting {
    road: Option<ExitRoad>,
    question: Option<Question>,
    /// A cancelled census or a late answer must not authorize a later close.
    request: u64,
    /// Quit ends the app even if another window is open. It is not an exit
    /// road until the shared close decision has actually approved it.
    quit: Option<ExitRoad>,
    wait: Option<Wait>,
    choice: Choice,
    /// The person chose to go, or the census found
    /// nothing a close would cut: the next close passes without a question.
    confirmed: bool,
    /// A close's census being read off the close event (t-49062): the close
    /// is held until it answers, and a second press waits for the same
    /// answer rather than reading it twice.
    reading: bool,
    /// A road decided and showing its notice (t-67936).
    notice: Option<Notice>,
    /// When the person's hands last moved while the notice stood, as the
    /// window saw them (t-67936).
    hand_ms: Option<i64>,
    /// Whose hand pressed or armed a road, in the window's own word
    /// (`person click`, `person keydown Enter +40ms`, `synthetic click`),
    /// and the road it was said for — said in the door's line (t-67936).
    by: Option<(Asking, String)>,
    /// How the last notice ended, said in the door's line (t-67936).
    went: Option<Went>,
    /// Whether the door's line has been said: a road heard twice — a close,
    /// then the browser's own `app.exit(0)` finishing it — says it once.
    door_told: bool,
}

static EXITING: Mutex<Exiting> = Mutex::new(Exiting {
    road: None,
    question: None,
    request: 0,
    quit: None,
    wait: None,
    choice: Choice::Unasked,
    confirmed: false,
    reading: false,
    notice: None,
    hand_ms: None,
    by: None,
    went: None,
    door_told: false,
});

/// A wait's census still out (t-49062): the beat does not ask the actor a
/// second time over a reading it has not answered.
static WAIT_CENSUS_OUT: AtomicBool = AtomicBool::new(false);

fn exiting() -> std::sync::MutexGuard<'static, Exiting> {
    lock(&EXITING)
}

fn lock(cell: &Mutex<Exiting>) -> std::sync::MutexGuard<'_, Exiting> {
    cell.lock().unwrap_or_else(|held| held.into_inner())
}

/// Name the road this window is leaving by, and answer the road it is.
///
/// The first road named is the road. A close is followed by the window's
/// own `app.exit(0)` once the embedded browser has shut down, and then by
/// tauri's `Exit`: all three reach the goodbye, and the person closed the
/// window.
pub(crate) fn begin(road: ExitRoad) -> ExitRoad {
    // From here the main thread waits on purpose, and the hang watch is told
    // so before any of it (t-113326).
    crate::hang_watchdog::on_the_way_out();
    first(&mut exiting().road, road)
}

fn first(held: &mut Option<ExitRoad>, road: ExitRoad) -> ExitRoad {
    *held.get_or_insert(road)
}

/// Whether this window is on its way out — a road has been named (t-7812 D).
///
/// From that moment the pane layouts on disk are the list the next window
/// restores: what the panes do on their way out — a shell ending, a tab
/// pruned around it — describes the window dying, not the one coming back.
pub(crate) fn leaving() -> bool {
    exiting().road.is_some()
}

/// Whether the window's close belongs to a road already in hand: one named, a
/// close approved, its census being read or its question asked. Hiding instead
/// would swallow an approved close or put away the question it asks. A restart
/// that waits, or shows its notice, is not in hand.
#[cfg(target_os = "macos")]
pub(crate) fn quit_in_hand() -> bool {
    in_hand(&exiting())
}

#[cfg(any(target_os = "macos", test))]
fn in_hand(state: &Exiting) -> bool {
    state.road.is_some() || state.confirmed || state.reading || state.question.is_some()
}

/// What `terminate:` must get done before the process is gone, one step
/// each, so the order is a thing a test can hold (t-7812 D1).
pub(crate) trait Terminating {
    /// The ledger's goodbye: seated workers sleep with their dispatches
    /// open, so a pane that exits after this settles nothing.
    fn goodbye(&self, road: ExitRoad);
    /// Every remembered leaf's screen, into the layouts file.
    fn keep_screens(&self);
    /// The last statuses, flushed past their debounce.
    fn keep_statuses(&self);
    /// Every agent pane's process group told to go — hangup, TERM, KILL by
    /// the deadline, on a thread of its own — and written down for the next
    /// window (t-76434, `pane_leftovers`). After the goodbye, so the ledger
    /// settles nothing as they go.
    fn hang_up_panes(&self);
    /// Every pane ended, here, rather than whenever the process happens to.
    fn end_panes(&self);
    /// The embedded browser's own shutdown.
    fn shut_browser(&self);
    /// The crash watchdog's word that this exit was a clean one.
    fn mark_clean_exit(&self);
}

/// `terminate:` — ⌘Q, the Dock's Quit, a logout — in the order that keeps
/// the next window's list (t-7812 D1).
///
/// The goodbye first; then the screens and statuses the next window reopens
/// from; then the panes; and only then the embedded browser, the one step
/// measured to stall. On 2026-09-25 01:02 a ⌘Q spent twenty seconds inside
/// the browser's shutdown (the crash record's `main_scope=event_exit`), the
/// panes ended in that time, and the ledger — whose goodbye stood behind the
/// browser — wrote three of them down as dead workers. The clean-exit mark
/// is last: a quit that never got that far was not a clean one.
pub(crate) fn terminate(steps: &dyn Terminating) {
    leave_in_order(begin(ExitRoad::Terminate), steps);
}

/// A restart button's way out (`relaunch_window`), which tauri follows with
/// no exit event at all — tauri's restart replaces the process — so what the
/// next window restores from is written here or nowhere (t-7812 D): the
/// goodbye, then the screens and the statuses, then the panes' agents told
/// to go (t-76434). On 2026-10-26 nothing here ended a pane: the closing
/// terminals' hangup was all three zo processes heard, and they turned on
/// without one for over an hour. The browser ends with the process.
pub(crate) fn relaunch(road: ExitRoad, steps: &dyn Terminating) {
    steps.goodbye(road);
    steps.keep_screens();
    steps.keep_statuses();
    steps.hang_up_panes();
}

/// [`terminate`]'s order, for the road already named.
fn leave_in_order(road: ExitRoad, steps: &dyn Terminating) {
    steps.goodbye(road);
    steps.keep_screens();
    steps.keep_statuses();
    steps.hang_up_panes();
    steps.end_panes();
    steps.shut_browser();
    steps.mark_clean_exit();
}

/// What the person chose on the way out, for the goodbye's line.
pub(crate) fn choice() -> Choice {
    exiting().choice
}

/// Invalidate outstanding reads and webview replies together, under the lock.
fn next_request(state: &mut Exiting) {
    state.request += 1;
    state.reading = false;
    state.question = None;
}

fn asked(state: &mut Exiting, busy: Busy) -> u64 {
    state.question = Some(Question {
        busy,
        display: Display::Pending,
    });
    state.wait = None;
    state.notice = None;
    state.request
}

fn current(state: &Exiting, id: u64, display: Display) -> bool {
    state.request == id
        && !state.confirmed
        && state.road.is_none()
        && state
            .question
            .is_some_and(|question| question.display == display)
}

pub(crate) fn close_shown(id: u64) -> bool {
    claim(&mut exiting(), id, Display::Web)
}

/// Only one of the visible web question and the native fallback can win.
fn claim(state: &mut Exiting, id: u64, display: Display) -> bool {
    if !current(state, id, Display::Pending) {
        return false;
    }
    if let Some(question) = &mut state.question {
        question.display = display;
    }
    true
}

/// Only the answer to the current question can authorize a close. Restart
/// buttons ask in the webview and must not inherit a pending system quit.
fn answer(state: &mut Exiting, asking: Asking, close_id: Option<u64>) -> Result<(), String> {
    let valid = match asking {
        Asking::Close => close_id.is_some_and(|id| current(state, id, Display::Web)),
        Asking::Restart(_) => close_id.is_none() && !state.reading && state.question.is_none(),
    };
    if !valid || state.road.is_some() || state.confirmed {
        return Err("이미 끝난 종료 요청입니다".into());
    }
    if asking != Asking::Close {
        state.quit = None;
    }
    next_request(state);
    Ok(())
}

/// 「끝나면」: wait on this road for the first gap, from now — armed by
/// `by`, the window's word for the hand that pressed it (t-67936).
pub(crate) fn arm(
    asking: Asking,
    now_ms: i64,
    by: Option<&str>,
    close_id: Option<u64>,
) -> Result<(u64, Option<Busy>), String> {
    let mut state = exiting();
    let busy = state.question.map(|question| question.busy);
    answer(&mut state, asking, close_id)?;
    state.notice = None;
    state.by = Some((asking, crate::cmd::board::window_word(by)));
    state.wait = Some(Wait {
        asking,
        since_ms: now_ms,
        told: None,
        unread_said: false,
    });
    // A restart may still need a census after the lock is released. Its
    // reply belongs to this wait, not whichever request is current then.
    Ok((state.request, busy))
}

/// 「지금」 — or a door that asked nothing, because nothing it would cut was
/// running (`Choice::Unasked`): this road is settled, pressed by `by`, and
/// the caller goes.
pub(crate) fn leave_now(
    asking: Asking,
    choice: Choice,
    by: Option<&str>,
    close_id: Option<u64>,
) -> Result<(), String> {
    let mut state = exiting();
    answer(&mut state, asking, close_id)?;
    state.by = Some((asking, crate::cmd::board::window_word(by)));
    settle(&mut state, asking, choice);
    Ok(())
}

/// 「지금」 pressed by `by` on the line a wait stands as: the road it goes by
/// is the one that wait remembers, not one the page says, and the caller goes.
/// A wait that has ended or been replaced takes no press.
pub(crate) fn leave_waiting(wait_id: u64, by: Option<&str>) -> Result<Asking, String> {
    leave_wait(&mut exiting(), wait_id, by)
}

/// [`leave_waiting`], on the way out `state` holds.
fn leave_wait(state: &mut Exiting, wait_id: u64, by: Option<&str>) -> Result<Asking, String> {
    let asking = state
        .wait
        .as_ref()
        .filter(|_| state.request == wait_id && state.road.is_none() && !state.confirmed)
        .map(|wait| wait.asking)
        .ok_or("이미 끝난 종료 요청입니다")?;
    next_request(state);
    state.by = Some((asking, crate::cmd::board::window_word(by)));
    settle(state, asking, Choice::Now);
    Ok(asking)
}

/// A wait can become a question or a notice without changing its ID.
/// Accept cancellation only from the control the person actually pressed.
pub(crate) fn cancel(close_id: Option<u64>, wait_id: Option<u64>, notice_id: Option<u64>) {
    cancel_request(&mut exiting(), close_id, wait_id, notice_id);
}

fn cancel_request(
    state: &mut Exiting,
    close_id: Option<u64>,
    wait_id: Option<u64>,
    notice_id: Option<u64>,
) {
    let valid = match (close_id, wait_id, notice_id) {
        (Some(id), None, None) => {
            current(state, id, Display::Pending) || current(state, id, Display::Web)
        }
        (None, Some(id), None) => state.request == id && state.wait.is_some(),
        (None, None, Some(id)) => state.request == id && state.notice.is_some(),
        _ => false,
    };
    if !valid || state.confirmed || state.road.is_some() {
        return;
    }
    reset(state);
}

fn reset(state: &mut Exiting) {
    next_request(state);
    state.quit = None;
    state.wait = None;
    state.notice = None;
    state.hand_ms = None;
    state.by = None;
}

pub(crate) fn approved_quit() -> Option<ExitRoad> {
    let state = exiting();
    state.quit.filter(|_| state.confirmed)
}

/// Failing to post an approved close must not let a future press skip its census.
pub(crate) fn close_failed() {
    let mut state = exiting();
    if state.road.is_none() {
        state.confirmed = false;
        state.choice = Choice::Unasked;
        reset(&mut state);
    }
}

/// The person's hands moved at `at_ms`, as the window saw them (t-67936): a
/// standing notice holds its road until they have rested.
pub(crate) fn hands_moved(at_ms: i64) {
    hands_at(&mut exiting(), at_ms);
}

/// [`hands_moved`], on the way out `state` holds. With no notice standing
/// there is nothing to hold, and nothing is kept.
fn hands_at(state: &mut Exiting, at_ms: i64) {
    if state.notice.is_some() {
        state.hand_ms = Some(state.hand_ms.map_or(at_ms, |held| held.max(at_ms)));
    }
}

/// Every road out's own line in the window's log, said once per exit
/// (t-67936): the road taken, whose hand moved it, what the person chose,
/// and for a restart how long its notice stood and their typing held it — or
/// that it went with none, as a pressed one does; a `gap` with none would be a
/// restart nobody saw coming. `None` once it has been said.
pub(crate) fn door_line(road: ExitRoad) -> Option<String> {
    let mut state = exiting();
    if std::mem::replace(&mut state.door_told, true) {
        return None;
    }
    Some(door_said(&state, road))
}

/// The hand a road names when the window said none for it: the restart's is
/// always said, so a silent one is unsaid; the others are heard from outside
/// the page — the window's close, a quit, the tray's quit, the window's own
/// exit — and say which.
const ROAD_HANDS: [(ExitRoad, &str); 4] = [
    (ExitRoad::Close, "window close"),
    (ExitRoad::Terminate, "system quit"),
    (ExitRoad::Tray, "tray quit"),
    (ExitRoad::App, "window exit"),
];

/// [`door_line`], of the way out `state` holds.
fn door_said(state: &Exiting, road: ExitRoad) -> String {
    let said = state.by.as_ref().filter(|(asking, by)| {
        !by.is_empty()
            && match road {
                ExitRoad::Restart(_) => matches!(asking, Asking::Restart(_)),
                ExitRoad::Close => *asking == Asking::Close,
                ExitRoad::Terminate | ExitRoad::Tray if state.quit == Some(road) => {
                    *asking == Asking::Close
                }
                _ => false,
            }
    });
    let by = said.map_or_else(
        || {
            ROAD_HANDS
                .iter()
                .find(|(held, _)| *held == road)
                .map_or("unsaid", |(_, hand)| *hand)
        },
        |(_, by)| by.as_str(),
    );
    let notice = match (road, state.went) {
        (_, Some(went)) => format!(
            " · notice {} s · held {} s",
            went.stood_ms / SECOND_MS,
            went.held_ms / SECOND_MS
        ),
        (ExitRoad::Restart(_), None) => " · no notice".to_string(),
        _ => String::new(),
    };
    format!(
        "exit door {road} · by {by} · choice {}{notice}",
        state.choice.word()
    )
}

/// The note a restart leaves for the window it starts (t-67936): the door it
/// went by, whose hand, and the build it left — so the next window says once
/// which build it came back as, and why it went. A restart the person sees
/// coming and then sees land is not 「갑자기 꺼짐」.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RestartNote {
    pub(crate) door: Option<String>,
    pub(crate) by: Option<String>,
    pub(crate) from_version: String,
    pub(crate) from_commit: String,
    pub(crate) at_ms: i64,
}

/// Where the note waits, under the window's own data root.
const RESTART_NOTE_FILE: &str = "restart-note.json";

/// How old a note may be and still be the restart that started this window.
/// A restart is back up in seconds — the slowest start this machine has
/// logged took half a minute (2026-10-01, t-20078) — so a note ten minutes
/// old was left by a restart that never came back, and says nothing of this
/// start.
const RESTART_NOTE_FRESH_MS: i64 = 10 * MINUTE_MS;

/// The note this road leaves (t-67936): its door, whose hand, and this build.
pub(crate) fn restart_note_of(
    road: ExitRoad,
    stamp: &crate::update_runtime::BuildStamp,
    now_ms: i64,
) -> RestartNote {
    RestartNote {
        door: match road {
            ExitRoad::Restart(door) => door.map(|door| door.word().to_string()),
            _ => None,
        },
        by: exiting().by.as_ref().map(|(_, by)| by.clone()),
        from_version: stamp.version.clone(),
        from_commit: stamp.commit.clone(),
        at_ms: now_ms,
    }
}

/// Leave the note for the next window, on the restart road right before the
/// process is replaced (t-67936).
pub(crate) fn leave_restart_note(root: &Path, note: &RestartNote) -> Result<(), String> {
    let bytes = serde_json::to_vec(note).map_err(|error| error.to_string())?;
    crate::durable_file::replace_bytes(&root.join(RESTART_NOTE_FILE), &bytes)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// The note the last window left, taken (t-67936): read once and removed
/// whatever it says, and answered only when it is fresh.
pub(crate) fn take_restart_note(root: &Path, now_ms: i64) -> Option<RestartNote> {
    let path = root.join(RESTART_NOTE_FILE);
    let bytes = crate::durable_file::read_plain_file(&path).ok()?;
    let _ = crate::durable_file::remove_file(&path);
    let note: RestartNote = serde_json::from_slice(&bytes).ok()?;
    (now_ms.saturating_sub(note.at_ms) <= RESTART_NOTE_FRESH_MS).then_some(note)
}

/// How long a way out waits on the ledger's actor before it goes on without
/// it (t-49062): the close's census, a wait's census on the beat, and the
/// goodbye (`orchestration::goodbye_within`). Over the eleven goodbyes the
/// window's log held on 2026-10-12 the census answered in 46 ms at the median
/// and 313 ms at the slowest; twice that day it never answered, and the
/// window stood until it was started again 20 and 34 s later. 1.5 s is about
/// five times the slowest answer seen, and stays under the hang watchdog's
/// first threshold (2 s, `crash::Limits::DEFAULT`), so a goodbye that waits it
/// out on the main thread is never filed as a hang.
pub(crate) const LEDGER_PATIENCE: Duration = Duration::from_millis(1_500);

/// A census read on a thread named `thread`, and its answer if it came within
/// [`LEDGER_PATIENCE`] (t-49062). `None` is a census that did not answer — it
/// may still stand in the actor's mailbox, and its answer, if it ever comes,
/// goes nowhere — or one that panicked.
pub(crate) fn census_within(
    thread: &str,
    read: impl FnOnce() -> crate::orchestration::restart_census::Busy + Send + 'static,
) -> Option<crate::orchestration::restart_census::Busy> {
    let (answer, answered) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name(thread.to_string())
        .spawn(move || {
            let _ = answer.send(read());
        })
        .ok()?;
    answered.recv_timeout(LEDGER_PATIENCE).ok()
}

/// What a press of the main window's close needs from the window: who a
/// close would cut, and the two ways that census answers — one door each,
/// so where each one runs is a thing a test can hold, as [`Terminating`]
/// holds the order of the way out.
pub(crate) trait Closing: Send + Sync + 'static {
    /// No separate application or tray Quit can replace a stalled wait.
    fn window_is_only_exit(&self) -> bool;
    /// Who leaving would cut. It asks the ledger's actor, whose mailbox
    /// holds four commands and waits when full, and runs the host's `ps` —
    /// so it is read on a thread of its own, never in the close event.
    fn census(&self) -> Busy;
    fn withdraw_notice(&self, request_id: u64);
    fn ask(&self, busy: Busy, close_id: u64, overdue: bool) -> bool;
    /// False if there is no native prompt or it couldn't be scheduled.
    fn fallback(&self, close_id: u64) -> bool;
    /// Nothing in progress: the window closes again, and passes.
    fn close(&self);
}

/// Hold the close while the census runs. Only known idle or an explicit
/// decision lets the window close; a missing census counts as unknown.
///
/// The close event runs on the main thread, so nothing here waits on
/// another thread (t-49062): twice on 2026-10-12 a close's census put its
/// first question to the ledger's actor and waited for room in a full
/// mailbox, the window stood frozen from the hang watchdog's first word
/// (2,027 ms) until it was started again 20 and 34 s later, and the person
/// saw a crash.
pub(crate) fn close_pressed(window: impl Closing) -> bool {
    press_close(&EXITING, window, None)
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn quit_pressed(window: impl Closing, road: ExitRoad) -> bool {
    press_close(&EXITING, window, Some(road))
}

/// The thread a close's census is read on, by the name a sample shows.
const CENSUS_THREAD: &str = "zerocode-close-census";
/// The thread a close waits for its census on.
const CLOSE_THREAD: &str = "zerocode-close";
/// The thread a wait's census is read on.
const WAIT_CENSUS_THREAD: &str = "zerocode-wait-census";

/// [`close_pressed`], on the way out `cell` holds.
fn press_close(
    cell: &'static Mutex<Exiting>,
    window: impl Closing,
    quit: Option<ExitRoad>,
) -> bool {
    let only_exit = window.window_is_only_exit();
    let (reading, question, withdrawn) = {
        let mut state = lock(cell);
        if state.road.is_some() {
            return false;
        }
        if state.confirmed {
            // Let the approved window.close() through. A concurrent Quit
            // must not preempt the already scheduled close or restart.
            return quit.is_some();
        }
        // Without a separate Quit, the window must be able to retry a wait
        // even if the page froze. Retire it under the same lock as next_request
        // so a late idle beat cannot settle it. A restart notice still stands.
        let withdrawn = if state.wait.is_some() || state.notice.is_some() {
            let retry_wait = only_exit && state.wait.is_some();
            if !retry_wait && !matches!(quit, Some(ExitRoad::Terminate | ExitRoad::Tray)) {
                return true;
            }
            state.wait = None;
            state.notice = None;
            state.hand_ms = None;
            state.by = None;
            Some(state.request)
        } else {
            None
        };
        if !state.reading && state.question.is_none() {
            state.quit = quit;
        } else {
            state.quit = state.quit.or(quit);
        }
        // Never postpone a pending fallback or stack native dialogs. If the
        // page froze *after* displaying the question, retry with a fresh ID.
        if state.reading || state.question.is_some_and(|q| q.display != Display::Web) {
            return true;
        }
        let question = state.question.map(|q| q.busy);
        next_request(&mut state);
        state.reading = true;
        (
            Reading {
                cell,
                id: state.request,
            },
            question,
            withdrawn,
        )
    };
    // Even if spawning fails the closure drops Reading and the next press
    // can retry. Never turn an unavailable thread into permission to quit.
    if let Err(error) = std::thread::Builder::new()
        .name(CLOSE_THREAD.to_string())
        .spawn(move || {
            if let Some(id) = withdrawn {
                window.withdraw_notice(id);
            }
            read_close(reading, question, window);
        })
    {
        eprintln!("exit: cannot start close census: {error}");
    }
    true
}

/// A close's census, read off the close event, and what it answers.
fn read_close(reading: Reading, question: Option<Busy>, window: impl Closing) {
    let window = Arc::new(window);
    let busy = question.unwrap_or_else(|| {
        let reader = Arc::clone(&window);
        census_within(CENSUS_THREAD, move || reader.census()).unwrap_or(UNREAD)
    });
    {
        let mut state = lock(reading.cell);
        if state.request != reading.id || state.road.is_some() || state.confirmed {
            return;
        }
        if busy.busy {
            asked(&mut state, busy);
        } else {
            settle(&mut state, Asking::Close, Choice::Unasked);
        }
    }
    if busy.busy {
        let (cell, id) = (reading.cell, reading.id);
        drop(reading);
        show_question(cell, window, busy, id, false);
    } else {
        window.close();
    }
}

pub(crate) fn ask_overdue(window: impl Closing, busy: Busy, id: u64) {
    show_question(&EXITING, Arc::new(window), busy, id, true);
}

const DISPLAY_PATIENCE: Duration = Duration::from_secs(3);

/// Arm before emitting: a stuck delivery and a successful emit to a dead
/// webview both need a way out. No deadline ever approves a close.
fn show_question(
    cell: &'static Mutex<Exiting>,
    window: Arc<impl Closing>,
    busy: Busy,
    id: u64,
    overdue: bool,
) {
    let pending = Arc::clone(&window);
    let timer = std::thread::Builder::new()
        .name("zerocode-close-display".into())
        .spawn(move || {
            std::thread::sleep(DISPLAY_PATIENCE);
            fallback(cell, &*pending, id);
        });
    if timer.is_err() || !window.ask(busy, id, overdue) {
        fallback(cell, &*window, id);
    }
}

fn fallback(cell: &Mutex<Exiting>, window: &impl Closing, id: u64) {
    if !claim(&mut lock(cell), id, Display::Native) {
        return;
    }
    if !window.fallback(id) {
        let mut state = lock(cell);
        if current(&state, id, Display::Native) {
            reset(&mut state);
        }
    }
}

pub(crate) fn confirm_native(id: u64, ask: impl FnOnce() -> bool) -> bool {
    native_answer(&EXITING, id, ask)
}

fn native_answer(cell: &Mutex<Exiting>, id: u64, ask: impl FnOnce() -> bool) -> bool {
    if !current(&lock(cell), id, Display::Native) {
        return false;
    }
    // A native modal loop can re-enter the application. Never hold the
    // exit lock across it, and check ownership again before committing.
    let approved = ask();
    let mut state = lock(cell);
    if !current(&state, id, Display::Native) {
        return false;
    }
    if approved {
        next_request(&mut state);
        state.by = Some((Asking::Close, "native quit".into()));
        settle(&mut state, Asking::Close, Choice::Now);
    } else {
        reset(&mut state);
    }
    approved
}

/// A close's census being read, until the reading ends however it ends —
/// answered, unanswered, or a door that panicked — so the press after it
/// reads again rather than being held by a reading nobody is doing.
struct Reading {
    cell: &'static Mutex<Exiting>,
    id: u64,
}

impl Drop for Reading {
    fn drop(&mut self) {
        let mut state = lock(self.cell);
        if state.request == self.id {
            state.reading = false;
        }
    }
}

/// Only waits and restart notices need the beat. While one stands, mail opens
/// no turn either: the window does not wake what it is waiting to see at rest.
pub(crate) fn watching() -> bool {
    if crate::exit_wait::here() {
        return true;
    }
    let state = exiting();
    state.wait.is_some() || state.notice.is_some()
}

/// The beat's second (t-6428): `read` is the census, read only while a wait
/// is armed — on a thread of its own, within [`LEDGER_PATIENCE`] (t-49062).
/// A wait goes by itself, nobody pressing anything at that moment, so a
/// census that does not answer is unknown, and unknown counts as busy
/// ([`UNREAD`]): never a gap, so the wait does not go on it, while its own
/// patience still runs out on it as on any busy census. The window's log is
/// told once ([`ExitBeat::Unread`]), and while that reading is still out
/// the actor is not asked again.
pub(crate) fn beat_reading(
    now_ms: i64,
    read: impl FnOnce() -> crate::orchestration::restart_census::Busy + Send + 'static,
) -> ExitBeat {
    beat_on(&EXITING, &WAIT_CENSUS_OUT, now_ms, read)
}

/// A wait's census that did not answer (t-49062): the reading itself is the
/// one thing nobody could read, and unknown counts as busy.
const UNREAD: crate::orchestration::restart_census::Busy =
    crate::orchestration::restart_census::Busy {
        busy: true,
        workers: 0,
        turning: 0,
        background: 0,
        unknown: 1,
        conversations: 0,
        unheard_conversations: 0,
        running: 0,
        gap: false,
    };

/// [`beat_reading`], on the way out `cell` holds, with `out` marking a
/// wait's census still out.
fn beat_on(
    cell: &Mutex<Exiting>,
    out: &'static AtomicBool,
    now_ms: i64,
    read: impl FnOnce() -> crate::orchestration::restart_census::Busy + Send + 'static,
) -> ExitBeat {
    let request = {
        let mut state = lock(cell);
        if state.wait.is_none() {
            return step(&mut state, now_ms, None);
        }
        state.request
    };
    let busy = if out.swap(true, Ordering::AcqRel) {
        None
    } else {
        // Held by the reading itself, so a thread that never starts lets go
        // of it too.
        let held = Out(out);
        census_within(WAIT_CENSUS_THREAD, move || {
            let _held = held;
            read()
        })
    };
    let mut state = lock(cell);
    if state.request != request || state.road.is_some() {
        return ExitBeat::Nothing;
    }
    let Some(asking) = state.wait.as_ref().map(|wait| wait.asking) else {
        return step(&mut state, now_ms, None);
    };
    let busy = match busy {
        Some(busy) => {
            if let Some(wait) = state.wait.as_mut() {
                wait.unread_said = false;
            }
            busy
        }
        None => {
            let said = state
                .wait
                .as_mut()
                .is_some_and(|wait| std::mem::replace(&mut wait.unread_said, true));
            if !said {
                return ExitBeat::Unread(asking);
            }
            UNREAD
        }
    };
    step(&mut state, now_ms, Some(busy))
}

/// A wait's census still out, until its reading ends however it ends — or
/// never starts.
struct Out(&'static AtomicBool);

impl Drop for Out {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn step(
    state: &mut Exiting,
    now_ms: i64,
    busy: Option<crate::orchestration::restart_census::Busy>,
) -> ExitBeat {
    if state.notice.is_some() {
        return noticed(state, now_ms);
    }
    let (Some(wait), Some(busy)) = (state.wait.clone(), busy) else {
        return ExitBeat::Nothing;
    };
    // A restart can resume a worker between commands. Quit cannot.
    if busy.gap && (wait.asking != Asking::Close || !busy.busy) {
        return go(state, wait.asking, now_ms);
    }
    let patience = wait.asking.patience();
    if now_ms.saturating_sub(wait.since_ms) >= patience.gap_wait_ms {
        state.wait = None;
        if wait.asking == Asking::Close {
            asked(state, busy);
        }
        return ExitBeat::AskAgain(wait.asking, busy, state.request);
    }
    let line = WaitLine::of(
        state.request,
        wait.asking,
        busy,
        now_ms.saturating_sub(wait.since_ms),
    );
    if wait.told == Some(line) {
        return ExitBeat::Nothing;
    }
    if let Some(held) = state.wait.as_mut() {
        held.told = Some(line);
    }
    ExitBeat::Tell(line)
}

/// A wait that found its gap goes (t-67936): at once when its table shows no
/// notice, else its notice is raised from now and its first line answered.
fn go(state: &mut Exiting, asking: Asking, now_ms: i64) -> ExitBeat {
    let Some(notice_ms) = asking.patience().notice_ms else {
        return settle(state, asking, Choice::Gap);
    };
    state.question = None;
    state.wait = None;
    state.hand_ms = None;
    state.notice = Some(Notice {
        asking,
        raised_ms: now_ms,
        due_ms: now_ms.saturating_add(notice_ms),
        told: None,
    });
    noticed(state, now_ms)
}

/// A standing notice, this second (t-67936): it goes once its time is up and
/// the person's hands have rested its road's `rest_ms`; until then its line
/// is told whenever the whole seconds left, or whether typing holds it, move.
fn noticed(state: &mut Exiting, now_ms: i64) -> ExitBeat {
    let Some(notice) = state.notice.clone() else {
        return ExitBeat::Nothing;
    };
    let rested_ms = state.hand_ms.map_or(i64::MIN, |at| {
        at.saturating_add(notice.asking.patience().rest_ms)
    });
    let goes_ms = notice.due_ms.max(rested_ms);
    if now_ms >= goes_ms {
        state.went = Some(Went {
            stood_ms: now_ms.saturating_sub(notice.raised_ms),
            held_ms: goes_ms.saturating_sub(notice.due_ms),
        });
        return settle(state, notice.asking, Choice::Gap);
    }
    let left_ms = goes_ms.saturating_sub(now_ms);
    let told = (
        left_ms.saturating_add(SECOND_MS - 1) / SECOND_MS,
        rested_ms > notice.due_ms,
    );
    if notice.told == Some(told) {
        return ExitBeat::Nothing;
    }
    if let Some(standing) = state.notice.as_mut() {
        standing.told = Some(told);
    }
    ExitBeat::Notice(NoticeLine::of(state.request, notice.asking, told.0, told.1))
}

fn settle(state: &mut Exiting, asking: Asking, choice: Choice) -> ExitBeat {
    state.question = None;
    state.wait = None;
    state.notice = None;
    state.choice = choice;
    state.confirmed = true;
    ExitBeat::Leave(asking)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestration::restart_census::Busy;
    use zerocode_orchestrator::runtime_actor::MAX_RUNTIME_MAILBOX;

    const MINUTE: i64 = 60_000;

    /// A census as the beat reads it: `running` commands under the panes,
    /// `unknown` workers nobody could read, and whether that is a gap.
    fn census(running: usize, unknown: usize) -> Busy {
        Busy {
            busy: running + unknown > 0,
            workers: 2,
            turning: 1,
            background: 0,
            running,
            unknown,
            conversations: 0,
            unheard_conversations: 0,
            gap: running == 0 && unknown == 0,
        }
    }

    fn waiting_on(asking: Asking) -> Exiting {
        Exiting {
            wait: Some(Wait {
                asking,
                since_ms: 0,
                told: None,
                unread_said: false,
            }),
            ..Exiting::default()
        }
    }

    #[test]
    fn a_wait_leaves_at_the_first_gap_and_tells_its_line_only_when_it_moves() {
        let toast = Asking::Restart(Some(RestartDoor::UpdateToast));
        let mut state = waiting_on(toast);
        assert_eq!(
            step(&mut state, 1_000, Some(census(2, 0))),
            ExitBeat::Tell(WaitLine {
                request_id: 0,
                road: "restart",
                running: 2,
                unknown: 0,
                turning: 0,
                conversations: 0,
                unheard_conversations: 0,
                waited_min: 0,
                wait_min: 30,
            })
        );
        // The same numbers again: the line stands as it is.
        assert_eq!(
            step(&mut state, 2_000, Some(census(2, 0))),
            ExitBeat::Nothing
        );
        // A whole minute more with the same numbers: said once, for the
        // minute — the window keeps no clock of its own.
        assert!(matches!(
            step(&mut state, MINUTE + 2_000, Some(census(2, 0))),
            ExitBeat::Tell(line) if line.waited_min == 1 && line.running == 2
        ));
        assert_eq!(
            step(&mut state, MINUTE + 3_000, Some(census(2, 0))),
            ExitBeat::Nothing
        );
        assert!(matches!(
            step(&mut state, MINUTE + 4_000, Some(census(1, 0))),
            ExitBeat::Tell(line) if line.running == 1
        ));
        // A second nobody read a census for says nothing.
        assert_eq!(step(&mut state, MINUTE + 5_000, None), ExitBeat::Nothing);
        // The first gap: the road armed raises its notice (t-67936) — the
        // wait is over, nothing is confirmed yet.
        assert_eq!(
            step(&mut state, MINUTE + 6_000, Some(census(0, 0))),
            ExitBeat::Notice(NoticeLine {
                request_id: 0,
                road: "restart",
                door: Some("update-toast"),
                seconds: 10,
                held: false,
            })
        );
        assert!(state.wait.is_none() && state.notice.is_some() && !state.confirmed);
        // Its ten seconds out, the road goes, and the goodbye says why.
        assert_eq!(
            step(&mut state, MINUTE + 16_000, Some(census(2, 0))),
            ExitBeat::Leave(toast)
        );
        assert_eq!(state.choice, Choice::Gap);
        assert!(state.confirmed && state.wait.is_none() && state.notice.is_none());
    }

    /// t-67936: 2026-10-21's two restarts went by this road at a gap nobody
    /// was watching for, and the person read both as 「갑자기 꺼짐」. A wait
    /// that found its gap raises a notice of the table's ten seconds first,
    /// says it once a second, and a key the person presses inside it holds
    /// the road until their hands have rested the table's five.
    #[test]
    fn a_wait_goes_only_after_its_notice_and_the_persons_typing_holds_it() {
        let toast = Asking::Restart(Some(RestartDoor::UpdateToast));
        let mut state = Exiting::default();
        let line = |seconds, held| {
            ExitBeat::Notice(NoticeLine {
                request_id: 0,
                road: "restart",
                door: Some("update-toast"),
                seconds,
                held,
            })
        };
        assert_eq!(go(&mut state, toast, 0), line(10, false));
        assert!(!state.confirmed && state.notice.is_some());
        // The same whole second again says nothing; the next one says itself.
        assert_eq!(step(&mut state, 500, None), ExitBeat::Nothing);
        assert_eq!(step(&mut state, 1_000, None), line(9, false));
        // A key at eight seconds: the road holds until the hands have rested
        // five, and the line says it is held.
        hands_at(&mut state, 8_000);
        assert_eq!(step(&mut state, 8_000, None), line(5, true));
        assert_eq!(step(&mut state, 10_000, None), line(3, true));
        assert_eq!(step(&mut state, 12_999, None), line(1, true));
        assert_eq!(step(&mut state, 13_000, None), ExitBeat::Leave(toast));
        assert_eq!(state.choice, Choice::Gap);
        assert_eq!(
            state.went,
            Some(Went {
                stood_ms: 13_000,
                held_ms: 3_000,
            })
        );
        assert!(state.confirmed && state.notice.is_none());
        // Hands with no notice standing hold nothing.
        let mut idle = Exiting::default();
        hands_at(&mut idle, 5_000);
        assert_eq!(idle.hand_ms, None);
    }

    /// An explicit close needs no notice. A question must never leave a
    /// notice counting down behind it.
    #[test]
    fn a_close_goes_without_a_notice_and_a_question_takes_a_notices_place() {
        let mut close = Exiting::default();
        assert_eq!(
            go(&mut close, Asking::Close, 0),
            ExitBeat::Leave(Asking::Close)
        );
        assert!(close.notice.is_none() && close.confirmed);
        let mut state = Exiting::default();
        let _ = go(&mut state, Asking::Restart(None), 0);
        assert!(state.notice.is_some());
        asked(&mut state, UNREAD);
        assert!(state.notice.is_none() && state.question.is_some());
    }

    /// t-67936: every road out's own line says the road, whose hand, the
    /// choice, and for a restart how long the notice stood and the typing
    /// held it — a restart that went with no notice says so in so many words,
    /// a hand said for one road is not borrowed by another, and the line is
    /// said once however often the road is heard.
    #[test]
    fn the_door_line_says_whose_hand_and_how_long_the_notice_stood() {
        let toast = Asking::Restart(Some(RestartDoor::UpdateToast));
        let mut state = Exiting {
            by: Some((toast, "person click".to_string())),
            choice: Choice::Now,
            went: Some(Went {
                stood_ms: 13_400,
                held_ms: 3_000,
            }),
            ..Exiting::default()
        };
        assert_eq!(
            door_said(&state, ExitRoad::Restart(Some(RestartDoor::UpdateToast))),
            "exit door restart:update-toast · by person click · choice now · notice 13 s · held 3 s"
        );
        // The restart's hand is not the close's.
        state.went = None;
        assert_eq!(
            door_said(&state, ExitRoad::Close),
            "exit door close · by window close · choice now"
        );
        state.by = None;
        assert_eq!(
            door_said(&state, ExitRoad::Restart(None)),
            "exit door restart · by unsaid · choice now · no notice"
        );
        for (road, hand) in ROAD_HANDS {
            assert!(door_said(&state, road).contains(&format!(" · by {hand} · ")));
        }
        state.by = Some((Asking::Close, "person click +40ms".to_string()));
        assert_eq!(
            door_said(&state, ExitRoad::Close),
            "exit door close · by person click +40ms · choice now"
        );
    }

    /// t-67936: the note a restart leaves is taken once by the window it
    /// starts — and a note too old to be this start's is taken and dropped.
    #[test]
    fn a_restart_note_is_taken_once_and_only_while_fresh() {
        let root = tempfile::tempdir().unwrap();
        let note = RestartNote {
            door: Some("update-toast".to_string()),
            by: Some("person click".to_string()),
            from_version: "1.1.85".to_string(),
            from_commit: "9be7b2a47".to_string(),
            at_ms: 1_000,
        };
        leave_restart_note(root.path(), &note).unwrap();
        assert_eq!(take_restart_note(root.path(), 6_000), Some(note.clone()));
        assert_eq!(take_restart_note(root.path(), 7_000), None);
        leave_restart_note(root.path(), &note).unwrap();
        assert_eq!(
            take_restart_note(root.path(), 1_000 + RESTART_NOTE_FRESH_MS + 1),
            None
        );
        assert!(!root.path().join(RESTART_NOTE_FILE).exists());
    }

    #[test]
    fn a_wait_that_runs_out_asks_again_instead_of_cutting_work() {
        let mut restart = waiting_on(Asking::Restart(None));
        assert_eq!(
            step(&mut restart, 30 * MINUTE, Some(census(1, 0))),
            ExitBeat::AskAgain(Asking::Restart(None), census(1, 0), 0)
        );
        assert!(restart.wait.is_none() && !restart.confirmed);
        assert_eq!(restart.choice, Choice::Unasked);
        let mut close = waiting_on(Asking::Close);
        assert_eq!(
            step(&mut close, 10 * MINUTE, Some(census(1, 0))),
            ExitBeat::AskAgain(Asking::Close, census(1, 0), 0)
        );
        assert!(!close.confirmed && close.wait.is_none());
        // A worker nobody could read holds the gap back: unknown is busy.
        let mut unread = waiting_on(Asking::Close);
        assert!(matches!(
            step(&mut unread, 1_000, Some(census(0, 1))),
            ExitBeat::Tell(line) if line.unknown == 1 && line.running == 0
        ));
        assert!(unread.wait.is_some());
    }

    #[test]
    fn a_close_question_nobody_answers_never_gives_consent() {
        let mut close = Exiting::default();
        asked(&mut close, UNREAD);
        assert_eq!(step(&mut close, MINUTE - 1, None), ExitBeat::Nothing);
        assert_eq!(step(&mut close, MINUTE, None), ExitBeat::Nothing);
        assert_eq!(step(&mut close, 24 * 60 * MINUTE, None), ExitBeat::Nothing);
        assert!(!close.confirmed && close.question.is_some());
    }

    #[test]
    fn a_close_wait_does_not_mistake_a_worker_between_commands_for_idle() {
        let mut waiting = waiting_on(Asking::Close);
        let worker = Busy {
            busy: true,
            turning: 1,
            workers: 1,
            ..Busy::default()
        };
        assert!(worker.gap && worker.running == 0);
        assert!(matches!(
            step(&mut waiting, MINUTE, Some(worker)),
            ExitBeat::Tell(_)
        ));
        assert!(!waiting.confirmed);
        assert_eq!(
            step(&mut waiting, 2 * MINUTE, Some(Busy::default())),
            ExitBeat::Leave(Asking::Close)
        );
        assert!(waiting.confirmed && waiting.wait.is_none());
        assert_eq!(waiting.choice, Choice::Gap);
        let mut restart = waiting_on(Asking::Restart(None));
        assert!(matches!(
            step(&mut restart, MINUTE, Some(worker)),
            ExitBeat::Notice(_)
        ));
    }

    #[test]
    fn a_close_waits_line_says_every_turn_it_waits_out_and_moves_with_them() {
        let talking = |conversations| Busy {
            busy: true,
            workers: 1,
            turning: 1,
            conversations,
            unheard_conversations: 1,
            gap: false,
            ..Busy::default()
        };
        let line = |conversations| {
            ExitBeat::Tell(WaitLine {
                request_id: 0,
                road: "close",
                running: 0,
                unknown: 0,
                turning: 1,
                conversations,
                unheard_conversations: 1,
                waited_min: 0,
                wait_min: 10,
            })
        };
        let mut close = waiting_on(Asking::Close);
        assert_eq!(step(&mut close, 1_000, Some(talking(2))), line(2));
        // The same census again: the line stands as it is.
        assert_eq!(step(&mut close, 2_000, Some(talking(2))), ExitBeat::Nothing);
        // Only the conversations moved, with nothing running: said again.
        assert_eq!(step(&mut close, 3_000, Some(talking(1))), line(1));
        assert_eq!(
            step(&mut close, 4_000, Some(Busy::default())),
            ExitBeat::Leave(Asking::Close)
        );
        // A restart waits out no worker's turn, so its line says none.
        let restart = WaitLine::of(0, Asking::Restart(None), talking(2), 0);
        assert_eq!(
            (
                restart.turning,
                restart.conversations,
                restart.unheard_conversations
            ),
            (0, 2, 1)
        );
    }

    /// 「지금」 on a wait's line goes by the road that wait remembers. A number
    /// from before it, one pressed after 「취소」 and a second press take
    /// nothing and leave the way out as it was.
    #[test]
    fn now_on_a_waits_line_leaves_by_that_waits_road_once() {
        for asking in [
            Asking::Close,
            Asking::Restart(Some(RestartDoor::UpdateToast)),
        ] {
            let mut state = waiting_on(asking);
            state.request = 7;
            let standing = state.wait.clone();
            assert!(leave_wait(&mut state, 6, Some("person click")).is_err());
            assert_eq!(state.request, 7);
            assert_eq!(state.wait, standing);
            assert_eq!(state.choice, Choice::Unasked);
            assert!(!state.confirmed && state.by.is_none());

            assert_eq!(leave_wait(&mut state, 7, Some("person click")), Ok(asking));
            assert!(state.confirmed && state.wait.is_none());
            assert_eq!(state.choice, Choice::Now);
            assert_eq!(state.by, Some((asking, "person click".to_string())));

            let (request, by) = (state.request, state.by.clone());
            assert!(leave_wait(&mut state, 7, None).is_err());
            assert!(leave_wait(&mut state, request, None).is_err());
            assert_eq!((state.request, state.by.clone()), (request, by));
            assert!(state.confirmed && state.choice == Choice::Now);

            let mut cancelled = waiting_on(asking);
            cancel_request(&mut cancelled, None, Some(0), None);
            let request = cancelled.request;
            assert!(leave_wait(&mut cancelled, 0, None).is_err());
            assert!(leave_wait(&mut cancelled, request, None).is_err());
            assert_eq!(cancelled.request, request);
            assert_eq!(cancelled.choice, Choice::Unasked);
            assert!(!cancelled.confirmed && cancelled.wait.is_none() && cancelled.by.is_none());
        }
    }

    #[test]
    fn the_window_names_a_road_and_the_goodbye_says_every_choice_by_one_word() {
        assert_eq!(
            Asking::named("restart", Some("update-toast")),
            Some(Asking::Restart(Some(RestartDoor::UpdateToast)))
        );
        assert_eq!(Asking::named("close", None), Some(Asking::Close));
        assert_eq!(Asking::named("quit", None), None);
        for (choice, word) in CHOICES {
            assert_eq!(choice.word(), word);
        }
        assert_eq!(Choice::default(), Choice::Unasked);
    }

    #[test]
    fn the_first_road_named_is_the_road_the_window_left_by() {
        let mut held = None;
        assert_eq!(first(&mut held, ExitRoad::Close), ExitRoad::Close);
        // The browser's own `app.exit(0)` and tauri's `Exit` come after.
        assert_eq!(first(&mut held, ExitRoad::App), ExitRoad::Close);
        assert_eq!(first(&mut held, ExitRoad::Terminate), ExitRoad::Close);
    }

    #[test]
    fn every_door_is_named_by_one_word_and_said_back_by_it() {
        for (door, word) in DOORS {
            assert_eq!(RestartDoor::named(word), Some(door));
            assert_eq!(
                ExitRoad::Restart(Some(door)).to_string(),
                format!("restart:{word}")
            );
        }
        assert_eq!(RestartDoor::named("a-door-nobody-built"), None);
        assert_eq!(ExitRoad::Restart(None).to_string(), "restart");
        for (road, word) in [
            (ExitRoad::Close, "close"),
            (ExitRoad::Terminate, "terminate"),
            (ExitRoad::Tray, "tray"),
            (ExitRoad::App, "app"),
        ] {
            assert_eq!(road.to_string(), word);
        }
    }

    /// Each step a road out takes, written down as it is taken, and the
    /// road its goodbye named.
    #[derive(Default)]
    struct Steps {
        taken: std::cell::RefCell<Vec<&'static str>>,
        road: std::cell::Cell<Option<ExitRoad>>,
    }

    impl Terminating for Steps {
        fn goodbye(&self, road: ExitRoad) {
            self.road.set(Some(road));
            self.taken.borrow_mut().push("goodbye");
        }
        fn keep_screens(&self) {
            self.taken.borrow_mut().push("screens");
        }
        fn keep_statuses(&self) {
            self.taken.borrow_mut().push("statuses");
        }
        fn hang_up_panes(&self) {
            self.taken.borrow_mut().push("hangup");
        }
        fn end_panes(&self) {
            self.taken.borrow_mut().push("panes");
        }
        fn shut_browser(&self) {
            // The stall: whatever ends in here ends after everything above.
            self.taken.borrow_mut().push("browser");
        }
        fn mark_clean_exit(&self) {
            self.taken.borrow_mut().push("clean");
        }
    }

    /// t-7812 D1: the goodbye, the screens, the statuses and the panes all
    /// come before the embedded browser's shutdown — the step that stalled
    /// twenty seconds while the panes died and the ledger, its goodbye
    /// still queued behind it, heard three workers as dead.
    #[test]
    fn terminate_says_goodbye_and_keeps_the_list_before_the_browser_can_stall() {
        let steps = Steps::default();
        leave_in_order(ExitRoad::Terminate, &steps);
        assert_eq!(steps.road.get(), Some(ExitRoad::Terminate));
        assert_eq!(
            *steps.taken.borrow(),
            [
                "goodbye", "screens", "statuses", "hangup", "panes", "browser", "clean"
            ]
        );
    }

    /// The restart button's road: the goodbye and what the next window
    /// restores from, before tauri's restart replaces the process — which
    /// no exit event follows — and then the panes' agents told to go
    /// (t-76434): the 2026-10-26 restart ended none, and three zo processes
    /// outlived the window by an hour.
    #[test]
    fn a_restart_button_says_goodbye_and_keeps_the_list_before_it_restarts() {
        let steps = Steps::default();
        let road = ExitRoad::Restart(Some(RestartDoor::UpdateToast));
        relaunch(road, &steps);
        assert_eq!(steps.road.get(), Some(road));
        assert_eq!(
            *steps.taken.borrow(),
            ["goodbye", "screens", "statuses", "hangup"]
        );
    }

    /// The layouts file stops being the window's to rewrite the moment a
    /// road is named, and not before: a question asked and cancelled is not
    /// leaving.
    #[test]
    fn a_window_is_leaving_once_a_road_is_named_and_not_while_it_only_asks() {
        let mut state = Exiting::default();
        assert!(state.road.is_none(), "a fresh window is already leaving");
        asked(&mut state, UNREAD);
        state.question = None;
        assert!(state.road.is_none(), "an answered question is leaving");
        assert_eq!(
            first(&mut state.road, ExitRoad::Terminate),
            ExitRoad::Terminate
        );
        assert!(state.road.is_some());
    }

    #[test]
    fn a_quit_is_in_hand_from_its_census_to_its_road_and_not_while_a_restart_waits() {
        assert!(!in_hand(&Exiting::default()));
        assert!(!in_hand(&waiting_on(Asking::Restart(None))));
        let mut noticed = Exiting::default();
        let _ = go(&mut noticed, Asking::Restart(None), 0);
        assert!(noticed.notice.is_some() && !in_hand(&noticed));

        assert!(in_hand(&Exiting {
            reading: true,
            ..Exiting::default()
        }));
        let mut questioned = Exiting::default();
        asked(&mut questioned, UNREAD);
        assert!(in_hand(&questioned));
        let mut approved = Exiting::default();
        settle(&mut approved, Asking::Close, Choice::Now);
        assert!(in_hand(&approved));
        assert!(in_hand(&Exiting {
            road: Some(ExitRoad::Terminate),
            ..Exiting::default()
        }));
    }

    /// The longest a close event may stand in a press of the close
    /// (t-49062): far under the hang watchdog's first threshold, and far
    /// over a press that only reads its own state.
    const PRESS: Duration = Duration::from_millis(50);
    /// How long a test lets a press stand before the ledger's actor drains:
    /// ten times [`PRESS`], so a press that waited on its census stood at
    /// least this long.
    const STANDING: Duration = Duration::from_millis(500);
    /// How long a census, once nothing holds it, is given to answer.
    const ANSWER: Duration = Duration::from_secs(10);

    /// A way out of its own, so a test that presses the close never touches
    /// the window's.
    fn a_window() -> &'static Mutex<Exiting> {
        Box::leak(Box::new(Mutex::new(Exiting::default())))
    }

    /// The main window as a press of its close reaches it: its census, and
    /// what the close said through each door.
    struct Window {
        only_exit: bool,
        census: Census,
        read: mpsc::Sender<std::thread::Thread>,
        asked: mpsc::Sender<Busy>,
        native: mpsc::Sender<u64>,
        withdrawn: mpsc::Sender<u64>,
        closed: mpsc::Sender<()>,
    }

    /// How a test's census answers.
    enum Census {
        /// Its first question stands in the ledger's actor's mailbox the
        /// way `RuntimeActor::request` does — a full mailbox waits for room
        /// — and then it says `Busy`.
        Mailbox(mpsc::SyncSender<()>, Busy),
        /// The actor never answers it.
        Never,
        /// It panics, as a bug in it would.
        Panics,
    }

    /// What a test hears from the window's doors: the thread each census
    /// was read on, each question, each close.
    struct Said {
        read: mpsc::Receiver<std::thread::Thread>,
        asked: mpsc::Receiver<Busy>,
        native: mpsc::Receiver<u64>,
        withdrawn: mpsc::Receiver<u64>,
        closed: mpsc::Receiver<()>,
    }

    impl Window {
        fn new(mailbox: mpsc::SyncSender<()>, busy: Busy) -> (Self, Said) {
            Self::answering(Census::Mailbox(mailbox, busy))
        }

        fn answering(census: Census) -> (Self, Said) {
            let (read, reads) = mpsc::channel();
            let (asked, asks) = mpsc::channel();
            let (closed, closes) = mpsc::channel();
            let (native, alerts) = mpsc::channel();
            let (withdrawn, notices) = mpsc::channel();
            (
                Self {
                    only_exit: false,
                    census,
                    read,
                    asked,
                    native,
                    withdrawn,
                    closed,
                },
                Said {
                    read: reads,
                    asked: asks,
                    native: alerts,
                    withdrawn: notices,
                    closed: closes,
                },
            )
        }
    }

    impl Closing for Window {
        fn window_is_only_exit(&self) -> bool {
            self.only_exit
        }

        fn census(&self) -> Busy {
            let _ = self.read.send(std::thread::current());
            match &self.census {
                Census::Mailbox(mailbox, busy) => {
                    let _ = mailbox.send(());
                    *busy
                }
                Census::Never => never(),
                Census::Panics => panic!("a census that panics on purpose (t-49062 test)"),
            }
        }

        fn withdraw_notice(&self, id: u64) {
            let _ = self.withdrawn.send(id);
        }

        fn fallback(&self, id: u64) -> bool {
            self.native.send(id).is_ok()
        }

        fn ask(&self, busy: Busy, _: u64, _: bool) -> bool {
            self.asked.send(busy).is_ok()
        }

        fn close(&self) {
            let _ = self.closed.send(());
        }
    }

    /// The ledger's actor, busy: its mailbox full, and nothing taken from it
    /// until the test drops it.
    fn a_busy_actor() -> (mpsc::SyncSender<()>, mpsc::Receiver<()>) {
        let (mailbox, actor) = mpsc::sync_channel(MAX_RUNTIME_MAILBOX);
        for _ in 0..MAX_RUNTIME_MAILBOX {
            let _ = mailbox.try_send(());
        }
        (mailbox, actor)
    }

    /// Press the close on a thread standing in for the main thread: what the
    /// press answered and how long it stood in it.
    fn press_on_main(
        cell: &'static Mutex<Exiting>,
        window: Window,
    ) -> (
        mpsc::Receiver<(bool, Duration)>,
        std::thread::JoinHandle<()>,
    ) {
        let (answer, answered) = mpsc::channel();
        let main = std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let held = press_close(cell, window, None);
            let _ = answer.send((held, started.elapsed()));
        });
        (answered, main)
    }

    /// t-49062: a press of the close never waits on its census. The close
    /// event runs on the main thread, and the census asks the ledger's actor
    /// — whose mailbox holds four commands and waits when full — and runs
    /// the host's `ps`: on 2026-10-12 a close stood in that mailbox
    /// (`event_window_close` → `leave_census` → `restart_census::take` →
    /// `RuntimeActor::request`) from the hang watchdog's first word at
    /// 2,027 ms until the window was started again 20 s later.
    /// Here the actor is busy and its mailbox full: the press comes back held
    /// within 50 ms, the census is read on a thread of its own, and once the
    /// actor drains the census still asks.
    #[test]
    fn a_close_press_never_waits_on_its_census_in_the_close_event() {
        let cell = a_window();
        let (mailbox, actor) = a_busy_actor();
        let (window, said) = Window::new(mailbox, census(1, 0));
        let (answered, main) = press_on_main(cell, window);
        // A press that waits on its census is still standing here.
        let early = answered.recv_timeout(STANDING);
        drop(actor);
        let Ok((held, stood)) = early.or_else(|_| answered.recv_timeout(ANSWER)) else {
            panic!("the press never came back, even once the ledger's actor drained");
        };
        assert!(
            stood <= PRESS,
            "the close event stood {} ms in a press of the close while the ledger's actor had a \
             full mailbox — the press waited on its census on the main thread (t-49062)",
            stood.as_millis()
        );
        assert!(held, "a press with work in progress let the close go");
        let reader = said.read.recv_timeout(ANSWER);
        assert!(
            reader
                .as_ref()
                .is_ok_and(|reader| reader.id() != main.thread().id()
                    && reader.name() == Some("zerocode-close-census")),
            "the census was not read on a thread of its own: {reader:?}"
        );
        assert_eq!(
            said.asked.recv_timeout(ANSWER),
            Ok(census(1, 0)),
            "the census, read off the close event, never asked"
        );
        assert!(
            lock(cell).question.is_some(),
            "the question it asked does not hold the next press"
        );
        assert!(
            said.closed.try_recv().is_err(),
            "a close with work in progress went"
        );
        assert!(
            said.read.try_recv().is_err(),
            "one press read the census twice"
        );
        assert!(main.join().is_ok(), "the press panicked");
    }

    /// The ledger's actor, idle: its mailbox empty, so a census's question
    /// goes straight in.
    fn an_idle_actor() -> (mpsc::SyncSender<()>, mpsc::Receiver<()>) {
        mpsc::sync_channel(MAX_RUNTIME_MAILBOX)
    }

    /// t-49062: a close nothing would cut is held only while its census is
    /// read, then goes unasked — and the close that makes passes, with
    /// nothing read for it.
    #[test]
    fn a_close_nothing_would_cut_goes_unasked_once_its_census_answers() {
        let cell = a_window();
        let (mailbox, _actor) = an_idle_actor();
        let (window, said) = Window::new(mailbox, Busy::default());
        assert!(
            press_close(cell, window, None),
            "the close went before its census was read"
        );
        assert_eq!(
            said.closed.recv_timeout(ANSWER),
            Ok(()),
            "the census never let the close go"
        );
        assert!(
            said.asked.try_recv().is_err(),
            "a close nothing would cut asked"
        );
        {
            let state = lock(cell);
            assert!(
                state.confirmed && state.question.is_none(),
                "the close the census let go is held: {state:?}"
            );
            assert_eq!(
                state.choice,
                Choice::Unasked,
                "the goodbye would say the person chose"
            );
        }
        let (mailbox, _actor) = an_idle_actor();
        let (window, again) = Window::new(mailbox, Busy::default());
        assert!(
            !press_close(cell, window, None),
            "the close the census let go was held again"
        );
        assert!(
            again.read.try_recv().is_err(),
            "the close the census let go read the census again"
        );
    }

    /// t-49062: a second press while the census is still being read is held
    /// as the first was and reads nothing more — one census, one question.
    #[test]
    fn a_second_press_while_the_census_is_read_waits_for_the_same_answer() {
        let cell = a_window();
        let (mailbox, actor) = a_busy_actor();
        let (window, said) = Window::new(mailbox, census(1, 0));
        assert!(
            press_close(cell, window, Some(ExitRoad::Terminate)),
            "the first press let the close go"
        );
        // The census stands in the actor's full mailbox from here on.
        assert!(
            said.read.recv_timeout(ANSWER).is_ok(),
            "the census was never read"
        );
        let (mailbox, _idle) = an_idle_actor();
        let (window, again) = Window::new(mailbox, Busy::default());
        assert!(
            press_close(cell, window, Some(ExitRoad::Terminate)),
            "a second press let the close go while its census was read"
        );
        assert!(
            again.read.try_recv().is_err(),
            "a second press read the census again"
        );
        drop(actor);
        assert_eq!(
            said.asked.recv_timeout(ANSWER),
            Ok(census(1, 0)),
            "the census never asked"
        );
        assert!(
            again.asked.try_recv().is_err() && again.closed.try_recv().is_err(),
            "the second press answered on its own"
        );
    }

    #[test]
    fn only_quit_or_the_sole_window_exit_replaces_a_wait_before_its_idle_reply() {
        for asking in [
            Asking::Close,
            Asking::Restart(Some(RestartDoor::UpdateToast)),
        ] {
            for (quit, only_exit) in [
                (None, false),
                (None, true),
                (Some(ExitRoad::Terminate), false),
                (Some(ExitRoad::Tray), false),
            ] {
                let cell = a_window();
                let wait_id = 17;
                *lock(cell) = Exiting {
                    request: wait_id,
                    quit: (!only_exit && asking == Asking::Close).then_some(ExitRoad::Terminate),
                    by: Some((asking, "first press".into())),
                    ..waiting_on(asking)
                };
                let out = Box::leak(Box::new(AtomicBool::new(false)));
                let (entered, reading) = mpsc::sync_channel(0);
                let (release, held) = mpsc::sync_channel(0);
                let beat = std::thread::spawn(move || {
                    beat_on(cell, out, SECOND_MS, move || {
                        entered.send(()).unwrap();
                        held.recv_timeout(ANSWER).unwrap()
                    })
                });
                reading.recv_timeout(ANSWER).unwrap();
                let (mailbox, actor) = a_busy_actor();
                let (mut window, said) = Window::new(mailbox, UNREAD);
                window.only_exit = only_exit;
                assert!(press_close(cell, window, quit));
                release.send(Busy::default()).unwrap();
                let old = beat.join().unwrap();
                if quit.is_none() && !only_exit {
                    assert!(said.read.try_recv().is_err() && said.withdrawn.try_recv().is_err());
                    assert_eq!(lock(cell).request, wait_id);
                    match asking {
                        Asking::Close => assert_eq!(old, ExitBeat::Leave(asking)),
                        Asking::Restart(_) => assert!(matches!(old, ExitBeat::Notice(_))),
                    }
                    continue;
                }
                assert_eq!(old, ExitBeat::Nothing, "{asking:?} superseded by {quit:?}");
                assert_eq!(said.withdrawn.recv_timeout(ANSWER), Ok(wait_id));
                said.read.recv_timeout(ANSWER).unwrap();
                let (mut window, again) = Window::answering(Census::Panics);
                window.only_exit = only_exit;
                let second = (!only_exit).then_some(ExitRoad::Terminate);
                assert!(press_close(cell, window, second));
                drop(actor);
                assert_eq!(said.asked.recv_timeout(ANSWER), Ok(UNREAD));
                assert!(again.read.try_recv().is_err() && said.closed.try_recv().is_err());
                let mut state = lock(cell);
                let fresh = state.request;
                assert_ne!(fresh, wait_id);
                assert_eq!(state.quit, quit);
                assert!(state.by.is_none() && state.wait.is_none() && state.notice.is_none());
                assert!(current(&state, fresh, Display::Pending));
                assert!(claim(&mut state, fresh, Display::Web));
                cancel_request(&mut state, Some(fresh), None, None);
                assert!(!state.confirmed && state.quit.is_none());
            }
        }
    }

    #[test]
    fn the_only_window_can_retry_a_failed_web_prompt_but_needs_fresh_native_approval() {
        let cell = a_window();
        *lock(cell) = waiting_on(Asking::Close);
        let press = |busy| {
            let (mailbox, _actor) = an_idle_actor();
            let (mut window, said) = Window::new(mailbox, busy);
            window.only_exit = true;
            drop(said.asked); // The page cannot display the question.
            assert!(press_close(cell, window, None));
            let id = said.native.recv_timeout(ANSWER).unwrap();
            assert!(said.closed.try_recv().is_err() && !lock(cell).confirmed);
            id
        };

        let first = press(UNREAD);
        assert!(!native_answer(cell, first, || false));
        let retry = press(census(1, 0));
        assert_ne!(retry, first);
        assert!(!native_answer(cell, first, || panic!("stale dialog")));
        assert!(native_answer(cell, retry, || {
            let (mut window, again) = Window::answering(Census::Panics);
            window.only_exit = true;
            assert!(press_close(cell, window, None));
            assert!(again.read.try_recv().is_err() && !lock(cell).confirmed);
            true
        }));
        let (mut window, _) = Window::answering(Census::Panics);
        window.only_exit = true;
        assert!(!press_close(cell, window, None));
        let state = lock(cell);
        assert!(state.confirmed && state.quit.is_none() && state.choice == Choice::Now);
    }

    #[test]
    fn replacing_a_wait_with_quit_withdraws_even_if_the_web_question_fails() {
        let cell = a_window();
        *lock(cell) = waiting_on(Asking::Restart(None));
        let (mailbox, _actor) = an_idle_actor();
        let (window, said) = Window::new(mailbox, census(1, 0));
        drop(said.asked);
        assert!(press_close(cell, window, Some(ExitRoad::Tray)));
        assert_eq!(said.withdrawn.recv_timeout(ANSWER), Ok(0));
        let id = said.native.recv_timeout(ANSWER).unwrap();
        assert!(!lock(cell).confirmed && said.closed.try_recv().is_err());
        assert!(!native_answer(cell, id, || false));

        *lock(cell) = waiting_on(Asking::Close);
        let (mailbox, _actor) = an_idle_actor();
        let (window, idle) = Window::new(mailbox, Busy::default());
        assert!(press_close(cell, window, Some(ExitRoad::Terminate)));
        assert_eq!(idle.closed.recv_timeout(ANSWER), Ok(()));
        let state = lock(cell);
        assert_eq!(state.quit, Some(ExitRoad::Terminate));
        assert!(state.confirmed && state.choice == Choice::Unasked);
    }

    #[test]
    fn an_unscoped_cancel_does_not_clear_a_new_wait() {
        let mut state = waiting_on(Asking::Close);
        state.request = 7;
        cancel_request(&mut state, None, None, None);
        cancel_request(&mut state, None, Some(5), None);
        cancel_request(&mut state, Some(7), None, None);
        cancel_request(&mut state, None, None, Some(7));
        cancel_request(&mut state, None, Some(7), Some(7));
        assert!(state.wait.is_some());
        cancel_request(&mut state, None, Some(7), None);
        assert!(state.wait.is_none() && !state.confirmed);
    }

    #[test]
    fn a_wait_cancel_cannot_dismiss_its_overdue_question_or_restart_notice() {
        let mut state = waiting_on(Asking::Close);
        state.request = 7;
        assert!(
            matches!(step(&mut state, MINUTE, Some(UNREAD)), ExitBeat::Tell(line) if line.request_id == 7)
        );
        assert_eq!(
            step(&mut state, 10 * MINUTE, Some(UNREAD)),
            ExitBeat::AskAgain(Asking::Close, UNREAD, 7)
        );
        cancel_request(&mut state, None, Some(7), None);
        assert!(current(&state, 7, Display::Pending));
        cancel_request(&mut state, Some(7), None, None);
        assert!(state.question.is_none());

        let mut state = waiting_on(Asking::Restart(None));
        let id = state.request;
        assert!(matches!(
            step(&mut state, SECOND_MS, Some(Busy::default())),
            ExitBeat::Notice(_)
        ));
        cancel_request(&mut state, None, Some(id), None);
        cancel_request(&mut state, None, None, None);
        assert!(state.notice.is_some());
        cancel_request(&mut state, None, None, Some(id));
        assert!(state.notice.is_none());
        state.wait = waiting_on(Asking::Close).wait;
        cancel_request(&mut state, None, None, Some(id));
        assert!(state.wait.is_some());
    }

    #[test]
    fn an_ordinary_close_can_retry_a_visible_quit_question_but_not_answer_it() {
        let cell = a_window();
        let old = {
            let mut state = lock(cell);
            state.quit = Some(ExitRoad::Tray);
            let old = asked(&mut state, UNREAD);
            assert!(claim(&mut state, old, Display::Web));
            old
        };
        let (window, said) = Window::answering(Census::Panics);
        assert!(press_close(cell, window, None));
        assert_eq!(said.asked.recv_timeout(ANSWER), Ok(UNREAD));
        assert!(said.read.try_recv().is_err());
        let mut state = lock(cell);
        assert_eq!(state.quit, Some(ExitRoad::Tray));
        assert!(answer(&mut state, Asking::Close, Some(old)).is_err());
        let fresh = state.request;
        assert_ne!(fresh, old);
        assert!(claim(&mut state, fresh, Display::Web));
        answer(&mut state, Asking::Close, Some(fresh)).unwrap();
        assert_eq!(
            settle(&mut state, Asking::Close, Choice::Now),
            ExitBeat::Leave(Asking::Close)
        );
    }

    #[test]
    fn a_cancelled_quits_late_idle_census_cannot_close_the_window() {
        let cell = a_window();
        let (mailbox, actor) = a_busy_actor();
        let (window, first) = Window::new(mailbox, Busy::default());
        assert!(press_close(cell, window, Some(ExitRoad::Terminate)));
        first.read.recv_timeout(ANSWER).unwrap();
        reset(&mut lock(cell));

        let (mailbox, _idle) = an_idle_actor();
        let (window, retry) = Window::new(mailbox, UNREAD);
        assert!(press_close(cell, window, None));
        assert_eq!(retry.asked.recv_timeout(ANSWER), Ok(UNREAD));
        drop(actor);
        assert_eq!(
            first.closed.recv_timeout(ANSWER),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        let state = lock(cell);
        assert!(
            !state.confirmed
                && state.quit.is_none()
                && state.question.map(|q| q.busy) == Some(UNREAD)
        );
    }

    #[test]
    fn failed_delivery_and_cancellation_allow_retry_but_only_the_current_answer_can_quit() {
        let cell = a_window();
        let (mailbox, _idle) = an_idle_actor();
        let (window, failed) = Window::new(mailbox, UNREAD);
        drop(failed.asked);
        drop(failed.native);
        assert!(press_close(cell, window, Some(ExitRoad::Terminate)));
        assert_eq!(
            failed.closed.recv_timeout(ANSWER),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        assert!(lock(cell).question.is_none());

        let busy = Busy {
            busy: true,
            conversations: 1,
            workers: 1,
            turning: 1,
            gap: false,
            ..Busy::default()
        };
        let (mailbox, _idle) = an_idle_actor();
        let (window, retry) = Window::new(mailbox, busy);
        assert!(press_close(cell, window, Some(ExitRoad::Terminate)));
        assert_eq!(retry.asked.recv_timeout(ANSWER), Ok(busy));
        let stale = lock(cell).request;
        assert!(claim(&mut lock(cell), stale, Display::Web));
        cancel_request(&mut lock(cell), Some(stale), None, None);
        let (mailbox, _idle) = an_idle_actor();
        let (window, current) = Window::new(mailbox, UNREAD);
        assert!(press_close(cell, window, Some(ExitRoad::Terminate)));
        assert_eq!(current.asked.recv_timeout(ANSWER), Ok(UNREAD));
        let mut state = lock(cell);
        let id = state.request;
        assert_ne!(id, stale);
        assert!(!claim(&mut state, stale, Display::Web));
        assert!(answer(&mut state, Asking::Close, Some(id)).is_err());
        assert!(claim(&mut state, id, Display::Web));
        assert!(!claim(&mut state, id, Display::Web));
        assert!(!claim(&mut state, id, Display::Native));
        cancel_request(&mut state, Some(stale), None, None);
        assert!(answer(&mut state, Asking::Close, Some(stale)).is_err());
        assert!(answer(&mut state, Asking::Close, None).is_err());
        assert!(!state.confirmed && state.road.is_none());
        answer(&mut state, Asking::Close, Some(id)).unwrap();
        state.by = Some((Asking::Close, "person".into()));
        assert_eq!(
            settle(&mut state, Asking::Close, Choice::Now),
            ExitBeat::Leave(Asking::Close)
        );
        assert!(state.confirmed && state.quit == Some(ExitRoad::Terminate));
        assert!(door_said(&state, ExitRoad::Terminate).contains("person"));
        assert!(answer(&mut state, Asking::Close, Some(id)).is_err());
    }

    #[test]
    fn cancelling_before_display_blocks_native_fallback_and_leaves_a_retry_to_its_own_answer() {
        let mut state = Exiting {
            quit: Some(ExitRoad::Terminate),
            ..Exiting::default()
        };
        let id = asked(&mut state, UNREAD);
        assert!(answer(&mut state, Asking::Close, Some(id)).is_err());
        cancel_request(&mut state, Some(id), None, None);
        assert!(!claim(&mut state, id, Display::Native));
        assert!(state.question.is_none() && state.quit.is_none() && !state.confirmed);

        let retry = asked(&mut state, UNREAD);
        assert_ne!(retry, id);
        cancel_request(&mut state, Some(id), None, None);
        assert!(!claim(&mut state, id, Display::Web));
        assert!(answer(&mut state, Asking::Close, Some(id)).is_err());
        assert!(current(&state, retry, Display::Pending));
        assert!(claim(&mut state, retry, Display::Web));
        answer(&mut state, Asking::Close, Some(retry)).unwrap();
    }

    #[test]
    fn a_silent_webview_hands_both_initial_and_overdue_questions_to_native_once() {
        let cell = a_window();
        let (mailbox, _actor) = an_idle_actor();
        let (window, first) = Window::new(mailbox, UNREAD);
        assert!(press_close(cell, window, Some(ExitRoad::Tray)));
        assert_eq!(first.asked.recv_timeout(ANSWER), Ok(UNREAD));
        let id = lock(cell).request;
        let (window, again) = Window::answering(Census::Panics);
        assert!(press_close(cell, window, Some(ExitRoad::Tray)));
        assert!(again.read.try_recv().is_err());

        let overdue = a_window();
        *lock(overdue) = waiting_on(Asking::Close);
        let ExitBeat::AskAgain(Asking::Close, busy, late) =
            step(&mut lock(overdue), 10 * MINUTE, Some(UNREAD))
        else {
            panic!("an expired close must ask again");
        };
        let (window, second) = Window::answering(Census::Panics);
        show_question(overdue, Arc::new(window), busy, late, true);
        assert_eq!(second.asked.recv_timeout(ANSWER), Ok(UNREAD));
        assert_eq!(first.native.recv_timeout(ANSWER), Ok(id));
        assert_eq!(second.native.recv_timeout(ANSWER), Ok(late));
        for (cell, id) in [(cell, id), (overdue, late)] {
            let mut state = lock(cell);
            assert!(!claim(&mut state, id, Display::Web));
            assert!(!claim(&mut state, id, Display::Native));
            assert!(answer(&mut state, Asking::Close, Some(id)).is_err());
            assert!(answer(&mut state, Asking::Restart(None), None).is_err());
            cancel_request(&mut state, Some(id), None, None);
            cancel_request(&mut state, None, None, None);
            assert!(current(&state, id, Display::Native));
            assert!(!state.confirmed && state.road.is_none());
        }
        assert!(!native_answer(overdue, late, || false));
        assert!(!native_answer(overdue, late, || panic!("stale alert")));
        let (mailbox, _actor) = an_idle_actor();
        let (window, retry) = Window::new(mailbox, Busy::default());
        assert!(press_close(overdue, window, Some(ExitRoad::Tray)));
        assert_eq!(retry.closed.recv_timeout(ANSWER), Ok(()));
        assert_eq!(lock(overdue).choice, Choice::Unasked);
        assert!(native_answer(cell, id, || true));
        assert!(!native_answer(cell, id, || panic!("duplicate alert")));
        let state = lock(cell);
        assert!(state.confirmed && state.quit == Some(ExitRoad::Tray));
        assert_eq!(state.choice, Choice::Now);
        assert!(door_said(&state, ExitRoad::Tray).contains("exit door tray · by native quit"));
    }

    #[test]
    fn failed_delivery_asks_natively_and_stale_modal_results_cannot_approve_a_retry() {
        let cell = a_window();
        let (mailbox, _actor) = an_idle_actor();
        let (window, failed) = Window::new(mailbox, UNREAD);
        drop(failed.asked);
        assert!(press_close(cell, window, Some(ExitRoad::Tray)));
        let id = failed.native.recv_timeout(ANSWER).unwrap();
        assert!(!native_answer(cell, id, || {
            // The modal can process events: the lock must be available here.
            reset(&mut cell.try_lock().unwrap());
            true
        }));
        let (mailbox, _actor) = an_idle_actor();
        let (window, retry) = Window::new(mailbox, UNREAD);
        assert!(press_close(cell, window, None));
        assert_eq!(retry.asked.recv_timeout(ANSWER), Ok(UNREAD));
        let mut state = lock(cell);
        assert!(!state.confirmed && state.quit.is_none());
        let fresh = state.request;
        assert!(claim(&mut state, fresh, Display::Web));
        cancel_request(&mut state, Some(id), None, None);
        assert!(current(&state, fresh, Display::Web));
    }

    #[test]
    fn a_page_stalled_after_ack_can_be_replaced_without_a_second_census() {
        let cell = a_window();
        go(&mut lock(cell), Asking::Restart(None), 0);
        let (mailbox, _actor) = an_idle_actor();
        let (window, asked) = Window::new(mailbox, UNREAD);
        assert!(press_close(cell, window, Some(ExitRoad::Tray)));
        assert_eq!(asked.withdrawn.recv_timeout(ANSWER), Ok(0));
        assert_eq!(asked.asked.recv_timeout(ANSWER), Ok(UNREAD));
        let old = lock(cell).request;
        assert!(claim(&mut lock(cell), old, Display::Web));
        let (window, retry) = Window::answering(Census::Panics);
        assert!(press_close(cell, window, Some(ExitRoad::Terminate)));
        assert_eq!(retry.asked.recv_timeout(ANSWER), Ok(UNREAD));
        assert!(retry.read.try_recv().is_err());
        let mut state = lock(cell);
        assert_eq!(step(&mut state, 10 * SECOND_MS, None), ExitBeat::Nothing);
        assert!(!state.confirmed && state.quit == Some(ExitRoad::Tray));
        let fresh = state.request;
        assert_ne!(fresh, old);
        assert!(!claim(&mut state, old, Display::Native));
        assert!(claim(&mut state, fresh, Display::Web));
        cancel_request(&mut state, Some(fresh), None, None);
        assert!(state.road.is_none() && state.quit.is_none() && state.question.is_none());
    }

    #[test]
    fn quit_retracts_a_restart_notice_but_does_not_interrupt_teardown() {
        let cell = a_window();
        let restart = Asking::Restart(Some(RestartDoor::UpdateToast));
        go(&mut lock(cell), restart, 0);
        let (mailbox, _idle) = an_idle_actor();
        let (window, said) = Window::new(mailbox.clone(), Busy::default());
        assert!(press_close(cell, window, Some(ExitRoad::Terminate)));
        assert_eq!(said.withdrawn.recv_timeout(ANSWER), Ok(0));
        assert_eq!(said.closed.recv_timeout(ANSWER), Ok(()));
        assert_eq!(
            step(&mut lock(cell), 10 * SECOND_MS, None),
            ExitBeat::Nothing
        );
        assert_eq!(lock(cell).quit, Some(ExitRoad::Terminate));

        let cell = a_window();
        go(&mut lock(cell), restart, 0);
        assert_eq!(
            step(&mut lock(cell), 10 * SECOND_MS, None),
            ExitBeat::Leave(restart)
        );
        let (window, _) = Window::new(mailbox.clone(), UNREAD);
        assert!(press_close(cell, window, Some(ExitRoad::Terminate)));
        lock(cell).road = Some(ExitRoad::Restart(Some(RestartDoor::UpdateToast)));
        let (window, _) = Window::new(mailbox, UNREAD);
        assert!(!press_close(cell, window, Some(ExitRoad::Terminate)));
        assert!(lock(cell).quit.is_none());
    }

    /// A census the ledger's actor never answers: its thread parks for good,
    /// as one standing in a mailbox nobody drains does.
    fn never() -> Busy {
        loop {
            std::thread::park();
        }
    }

    #[test]
    fn a_close_whose_census_never_answers_asks_about_unknown_work() {
        let cell = a_window();
        let (window, said) = Window::answering(Census::Never);
        let pressed = std::time::Instant::now();
        assert!(
            press_close(cell, window, Some(ExitRoad::Terminate)),
            "the close went before its census was read"
        );
        assert_eq!(
            said.asked.recv_timeout(LEDGER_PATIENCE + ANSWER),
            Ok(UNREAD),
            "silence from the ledger is not permission to quit"
        );
        let waited = pressed.elapsed();
        assert!(
            waited >= LEDGER_PATIENCE,
            "the close asked before the ledger's patience was out: {} ms",
            waited.as_millis()
        );
        assert!(said.closed.try_recv().is_err());
        let state = lock(cell);
        assert!(!state.confirmed && state.question.is_some());
    }

    #[test]
    fn a_census_that_panics_is_unknown_not_idle() {
        let cell = a_window();
        let (window, said) = Window::answering(Census::Panics);
        assert!(
            press_close(cell, window, None),
            "the close went before its census was read"
        );
        assert_eq!(said.asked.recv_timeout(ANSWER), Ok(UNREAD));
        assert!(said.closed.try_recv().is_err());
        // The reading ends as the close's thread lets go of it.
        let deadline = std::time::Instant::now() + ANSWER;
        while lock(cell).reading && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        let state = lock(cell);
        assert!(!state.reading && !state.confirmed && state.question.is_some());
    }

    /// t-49062: a wait — 「끝나면」, which goes by itself with nobody pressing
    /// anything — whose census the ledger's actor never answers stands. The
    /// census is unknown and unknown counts as busy: never a gap, so the
    /// restart does not go on it, and when the wait's own patience is out it
    /// asks the person again rather than restarting. The log is told once,
    /// and the beats after it neither ask the actor again nor wait on it.
    #[test]
    fn a_wait_whose_census_never_answers_stands_as_busy_and_is_said_once() {
        static OUT: AtomicBool = AtomicBool::new(false);
        let restart = Asking::Restart(None);
        let cell: &'static Mutex<Exiting> = Box::leak(Box::new(Mutex::new(waiting_on(restart))));
        assert_eq!(
            beat_on(cell, &OUT, MINUTE, never),
            ExitBeat::Unread(restart),
            "a census nobody answered did not stand the wait"
        );
        let again = std::time::Instant::now();
        assert_eq!(
            beat_on(cell, &OUT, MINUTE + 1_000, never),
            ExitBeat::Tell(WaitLine {
                request_id: 0,
                road: "restart",
                running: 0,
                unknown: 1,
                turning: 0,
                conversations: 0,
                unheard_conversations: 0,
                waited_min: 1,
                wait_min: 30,
            }),
            "the wait's line does not say its census is unknown"
        );
        assert_eq!(
            beat_on(cell, &OUT, MINUTE + 2_000, never),
            ExitBeat::Nothing
        );
        assert!(
            again.elapsed() < PRESS,
            "a beat waited on a census it had already left out: {} ms",
            again.elapsed().as_millis()
        );
        assert_eq!(
            beat_on(cell, &OUT, 30 * MINUTE, never),
            ExitBeat::AskAgain(restart, UNREAD, 0),
            "a restart whose census nobody read went by itself"
        );
        assert!(!lock(cell).confirmed, "a wait went on a census nobody read");
    }
}
