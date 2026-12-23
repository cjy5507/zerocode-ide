//! The world a goal walk presses in: the roads it already drives.
//!
//! Nothing new reaches a screen from here, and that is the whole point. A
//! look is the surface's own marked look, a press is `click --mark <n>`, and
//! the success check is the caller's own words put through the check verb the
//! guarded money path already uses as its witness — so the pin, the
//! fingerprint, the person's stop and the door's budget stand in front of a
//! goal walk exactly as they stand in front of a step somebody typed.
//!
//! What a goal walk may NOT do is as load-bearing as what it may:
//!
//! - It presses, scrolls the observed surface, waits for a pending change,
//!   and — on a page or desktop, when its look read a field it may type
//!   into (t-6720) — it types. It does not navigate, run a script or set a
//!   value of its own choosing: the answer space is observed numbers and
//!   supported navigation actions, so there is no road from a judgment to a
//!   value, a selector or an address. A typed value is the value seat's
//!   ([`super::value::ValueWriter`]), entered into the field the look itself
//!   numbered: desktop writes retain the mark's pin and prior value; page
//!   fields are pressed first, then typed through the look's selector
//!   (`type <pane> <selector> --value`, the shape the stdin road sends), with
//!   the log keeping `[n chars]` in its place.
//! - It stays where it was aimed. A desktop walk names one app and looks only
//!   at that app's tree — at one window of it when it was given one, and it
//!   ends when that window is gone; a pane walk names one pane. A press that
//!   carries the screen somewhere else shows up as a screen that changed,
//!   which the walk reads, and never as a second surface quietly joining the
//!   walk.
//! - It verifies with the caller's words, never its own. [`Aim::reached`]
//!   asks the check verb for a piece of text the CALLER wrote down before the
//!   walk started; no screen's text is compiled in here, and the judgment's
//!   own `done` is recorded as the weaker end that it is.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zerocode_core::agent_browser::{
    BROWSER_SETTLE_KEY, BROWSER_SETTLE_LATER_FLAG, FIND_COUNT_FLAG, TYPE_VALUE_FLAG,
    WORKSPACE_LOOK_UNANSWERED, settle_said_ready, settle_unheard,
};
use zerocode_core::computer_recipe::{RecipeTool, recipe_line_holds_ms};
use zerocode_core::computer_use::{
    DOOR_UNREACHED, EMULATOR_PREVIEW_FLAG, EmulatorPlatform, FLOW_BASELINE_PROBE_MS, WALK_WAIT_MS,
    refusal_delivery, walk_words,
};
use zerocode_core::computer_use_protocol::error_code;
use zerocode_core::computer_use_protocol::marks::{ITEMS_KEY, LOOK_ID_KEY};
use zerocode_core::computer_use_protocol::{NOT_DELIVERED, answer_envelope};
use zerocode_core::screen_action::{Navigation, snapshot};
use zerocode_core::type_value::{FieldLook, ValueInput};
use zerocode_hookd::TeamAnswer;

use super::value::{ValueWriter, Values, held, window_values};
use super::{
    Missed, NO_FIELD, NO_SUBMIT, NO_TYPING, PRESS_REFUSED, SUBMIT_MOVED, SUBMIT_REFUSED, Saved,
    Screen, Seen, Settled, Snapshot, Submitted, Surface, TYPE_REFUSED, Typed, ValueSource, World,
};
use crate::agent_tools_runtime::{PendingFieldEdit, pending_edit_from_report};
use crate::computer_use::guarded_submit::{self, GuardedKeyProof};

/// The flag every road here asks its answer as JSON with — the word both
/// CLIs already take, spelled once.
const JSON_FLAG: &str = "--json";

/// What a forked step's saved state is called on the device: this, then a
/// short random tail, so two forks of one device never share a name and a
/// state left behind by a window that died is recognisable for what it is.
const FORK_SNAPSHOT_PREFIX: &str = "zerocode-fork-";

/// A device's saved states, as a forked step drives them (t-6044) — the seam
/// the Android AVD snapshot road sits behind, and a test replaces.
///
/// Only Android has one: an AVD saves and loads a named snapshot through the
/// emulator's own console, an iOS simulator has no such road, and a page or
/// the desktop is not a device. A world with none of these answers
/// [`World::save`] with `None`, and the step is taken once, as today.
pub trait Snapshots {
    /// Save the device as `name`; answer how long it took.
    ///
    /// # Errors
    /// The device's own words for why it could not.
    fn save(&mut self, name: &str) -> Result<u64, String>;
    /// Put the device back to `name`.
    ///
    /// # Errors
    /// The device's own words for why it could not.
    fn load(&mut self, name: &str) -> Result<u64, String>;
    /// Delete `name` from the device. Best effort: a state that stays costs
    /// disk, not correctness.
    fn delete(&mut self, name: &str);
}

/// The flag a look takes when nobody will open its picture.
const NO_PICTURE_FLAG: &str = "--no-screenshot";

/// How long a wait sleeps before it asks again whether to go on (t-198466): a
/// stop a person makes is heard within this, not after the whole wait.
const PAUSE_SLICE: Duration = Duration::from_millis(250);

/// How long a window that a link's press left as it was is read again for its
/// page: past every one of 39 links on 20 public sites (0.84 s to the first
/// byte at most, 2026-12-23).
const PAGE_COMES_WITHIN: Duration = Duration::from_secs(2);
/// The rest between two such reads.
const PAGE_READ_AGAIN: Duration = Duration::from_millis(100);

/// Wait `wait`, in slices of at most [`PAUSE_SLICE`], and answer whether all of
/// it passed. `goes_on` is asked before every slice and once more when the last
/// one ends; the first `false` ends the wait where it stands. `sleep` is how a
/// slice passes — a test's moves a clock and sleeps for none.
fn hold(
    wait: Duration,
    mut goes_on: impl FnMut() -> bool,
    mut sleep: impl FnMut(Duration),
) -> bool {
    let mut left = wait;
    loop {
        if !goes_on() {
            return false;
        }
        if left.is_zero() {
            return true;
        }
        let slice = left.min(PAUSE_SLICE);
        sleep(slice);
        left -= slice;
    }
}

/// What a goal walk is aimed at — one surface, named once, for the whole walk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Aim {
    /// A browser pane, by the label the pane answers to.
    Pane { label: String },
    /// One app on the desktop, by its name.
    App { name: String },
    /// One mobile device; every look, press and check retains this target.
    Phone {
        platform: EmulatorPlatform,
        device: String,
    },
}

fn phone_argv(verb: &str, platform: EmulatorPlatform, device: &str) -> Vec<String> {
    [
        verb,
        "--platform",
        platform.as_str(),
        "--device",
        device,
        JSON_FLAG,
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

/// The lines of a surface's text answer, as the screen carries them —
/// trimmed, blanks dropped; the question does the cutting.
fn shows_of(text: &str) -> Vec<String> {
    zerocode_core::screen_action::shows_from(text.lines())
        .into_iter()
        .map(str::to_string)
        .collect()
}

fn answer_value(answer: &TeamAnswer) -> Option<Value> {
    if answer.exit_code != 0 {
        return None;
    }
    let said: Value = serde_json::from_str(answer.stdout.trim()).ok()?;
    if said.get("ok") == Some(&Value::Bool(false)) {
        return None;
    }
    Some(said.get("result").cloned().unwrap_or(said))
}

/// The Return a desktop entry earned, by the rule the CLI's batch holds a
/// dependent Return to ([`pending_edit_from_report`]): the write read back
/// verified and was delivered verified, it names one window, and the helper
/// gave the proof of the field it wrote — the receiver's element pinned and
/// the digest of what it holds. Anything less earns none, and the walk is
/// never offered one.
fn earned_by(
    argv: &[String],
    answer: &TeamAnswer,
    proof: Option<GuardedKeyProof>,
    field: String,
) -> Option<Earned> {
    let command = zerocode_core::computer_use::parse_command(argv).ok()?;
    let report = json!({ "result": answer_value(answer)? });
    match pending_edit_from_report(&command, &report, proof)? {
        PendingFieldEdit::Verified(edit) => Some(Earned::Proven {
            window: edit.window_id?,
            proof: edit.proof,
            field,
        }),
        PendingFieldEdit::Blocked(_) => None,
    }
}

/// Whether `seen` still shows the field `identity` names — the same field of
/// the same document, whatever number the look gave it this time.
fn shows_field(seen: &Screen, identity: &str) -> bool {
    seen.snapshot
        .fields
        .iter()
        .filter_map(|field| field.get("mark").and_then(Value::as_u64))
        .filter_map(|mark| usize::try_from(mark).ok())
        .any(|mark| super::field_identity_of(seen, mark).as_deref() == Some(identity))
}

/// Why a look's answer held no screen (t-70425), in the walk's four words:
/// an answer that came back says what stood in its numbers' place
/// ([`unnumbered`]); a refusal says its code — off its envelope, or first on
/// a line its CLI said it on — or, where the browser's door has no code for
/// it, a pane it cannot reach or a page that did not answer in time or
/// answered nothing it could read, which a look a second later may see. A
/// door that could not reach the window says so in a code of its own
/// (t-70855).
pub(super) fn missed_of(answer: &TeamAnswer) -> Missed {
    use crate::cmd::browser::{
        PAGE_ANSWER_UNREADABLE, PAGE_GONE, PAGE_SEND_FAILED, PAGE_TIMED_OUT,
    };
    if let Some(said) = answer_value(answer) {
        return unnumbered(&said);
    }
    let envelope = |text: &str| {
        let said: Value = serde_json::from_str(text.trim()).ok()?;
        said.pointer("/error/code")?.as_str().map(str::to_string)
    };
    if let Some(code) = envelope(&answer.stderr).or_else(|| envelope(&answer.stdout)) {
        return missed_by(&code);
    }
    let unreached = crate::agent_tools_runtime::NOT_A_PANE.trim();
    for line in answer.stderr.lines().chain(answer.stdout.lines()) {
        // `<cli>: <words>`: the words after the CLI's own name.
        let words = line
            .split_once(": ")
            .map_or(line, |(_, words)| words)
            .trim();
        if line.trim() == unreached || [PAGE_GONE, PAGE_SEND_FAILED].contains(&words) {
            return Missed::said(walk_words::NO_WINDOW);
        }
        if [PAGE_TIMED_OUT, PAGE_ANSWER_UNREADABLE].contains(&words) {
            return Missed::said(walk_words::LOOK_TIMEOUT);
        }
        if unconnected(words) {
            return Missed::refused(walk_words::DOOR_CONNECTION_FAILED);
        }
        if let Some(code) = code_word(words) {
            return missed_by(code);
        }
    }
    Missed::refused(error_code::UNANSWERED)
}

/// A refusal by its code: the surface's own not-found and out-of-time codes
/// are its own reasons — a page that did not answer its look among them, as
/// a look a second later may see it — and every other code is a door's.
fn missed_by(code: &str) -> Missed {
    match code {
        error_code::APP_NOT_FOUND | error_code::WINDOW_NOT_FOUND => {
            Missed::said(walk_words::NO_WINDOW)
        }
        error_code::TIMEOUT | error_code::ACTION_TIMEOUT | WORKSPACE_LOOK_UNANSWERED => {
            Missed::said(walk_words::LOOK_TIMEOUT)
        }
        code => Missed::refused(code),
    }
}

/// How curl, the POSIX door's road to the window, begins the words of its
/// own failure: its exit status in parentheses (`curl: (7) Failed to
/// connect …`).
const CURL_FAILED: &str = "curl: (";

/// Whether a refusal's words are its door's own connection failing — the
/// door's sentence for it, or its transport's words relayed after the
/// door's name — words that carry no code of the window's: the `curl`
/// before their colon is a program, not a refusal (t-70855).
fn unconnected(words: &str) -> bool {
    words == DOOR_UNREACHED || words.starts_with(CURL_FAILED)
}

/// The code a refusal's words begin with — `workspace_actor_required: …`,
/// `workspace_paused[resume=person]: …` — when its first word is one:
/// lowercase letters, digits and underscores, ended by `:` or `[`.
fn code_word(words: &str) -> Option<&str> {
    let code = &words[..words.find([':', '['])?];
    (code.starts_with(|first: char| first.is_ascii_lowercase())
        && code
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'))
    .then_some(code)
}

/// What a look that came back without its numbers said in their place: an
/// app's marked look says it under `marks.unavailable`, in words its code
/// begins (`window_not_found: …`, `permission_denied: …`) or in the
/// helper's picture status (`{state, code}`). That code is the look's reason
/// as a refusal's code would be — no window on its picture to mark, or a
/// helper that refused the look, its code beside (t-70855) — and only a look
/// that says no code, or none but a picture that could not be read, stood
/// with nothing to number (t-66753 C1): the skill sends that one to the
/// picture and the app's name box, where a helper's refusal would be met
/// again.
fn unnumbered(said: &Value) -> Missed {
    let unavailable = said.pointer("/marks/unavailable");
    match unavailable
        .and_then(Value::as_str)
        .and_then(code_word)
        .or_else(|| unavailable?.get("code")?.as_str())
    {
        None | Some(error_code::SCREENSHOT_FAILED) => Missed::said(walk_words::EMPTY_TREE),
        Some(code) => missed_by(code),
    }
}

/// Why a door left a press or an entry unsent: by the clause its sentence
/// carries — a held control's own words ride in its sentence, so that clause is
/// read first — or, of a desktop's that answers in JSON, only by its code for a
/// control or a window that is not as the look saw it, where it says another
/// try is safe.
fn left_unsent(answer: &TeamAnswer) -> Option<&'static str> {
    let said = &answer.stderr;
    if said.contains(zerocode_core::computer_use::WALK_HELD_PRESS_SAID) {
        return Some(walk_words::PRESS_HELD);
    }
    let moved = match answer_envelope(&answer.stdout, said) {
        None => said.contains(zerocode_core::computer_use_protocol::marks::PIN_BROKEN_SAID),
        Some(said) => {
            let word = |at: &str| said.pointer(at).and_then(Value::as_str);
            word("/error/retry") == Some("safe")
                && matches!(
                    word("/error/code"),
                    Some(error_code::ELEMENT_NOT_FOUND | error_code::WINDOW_STALE)
                )
        }
    };
    moved.then_some(walk_words::CONTROL_MOVED)
}

/// Whether a door says of a refusal that it came before any input was sent. A
/// lost answer, a timeout or a code that does not say may have been heard.
fn never_sent(answer: &TeamAnswer) -> bool {
    answer.exit_code != 0
        && answer_envelope(&answer.stdout, &answer.stderr)
            .is_some_and(|said| refusal_delivery(&said) == NOT_DELIVERED)
}

fn read_unjudged(
    road: &mut impl FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
    tool: RecipeTool,
    argv: &[String],
) -> TeamAnswer {
    crate::run_evidence::observing(json!({"judgment": {"asked": false}}), || {
        road(tool, argv, argv)
    })
}

impl Aim {
    /// Which seat's consent this walk is under.
    #[must_use]
    pub const fn surface(&self) -> Surface {
        match self {
            Self::Pane { .. } => Surface::Page,
            Self::App { .. } => Surface::Desk,
            Self::Phone { .. } => Surface::Phone,
        }
    }

    const fn tool(&self) -> RecipeTool {
        match self {
            Self::Pane { .. } => RecipeTool::Browser,
            Self::App { .. } => RecipeTool::Computer,
            Self::Phone { .. } => RecipeTool::Emulator,
        }
    }

    fn look_argv(&self) -> Vec<String> {
        match self {
            Self::Pane { label } => vec!["marks".to_string(), label.clone(), JSON_FLAG.to_string()],
            Self::Phone { platform, device } => phone_argv("marks", *platform, device),
            // `--no-screenshot`: a walk presses by number and never opens
            // the picture, and drawing ninety-nine badges on the frame and
            // encoding a PNG is 262 ms of a 645 ms look (measured 2026-09-18,
            // `marks::draw_answer`).
            Self::App { name } => vec![
                "observe".to_string(),
                "--app".to_string(),
                name.clone(),
                "--marks".to_string(),
                NO_PICTURE_FLAG.to_string(),
                JSON_FLAG.to_string(),
            ],
        }
    }

    /// `look` is the id the marked look handed out: the desktop door refuses a
    /// number without the look it was read from, because a number means
    /// nothing apart from the table that drew it. A pane's label IS that
    /// identity, so the browser door asks for no id.
    /// The verb that reads the screen's own text beside its controls, when
    /// this surface has one worth a round trip. The desktop reads its
    /// window's accessibility text (`read --app`): a calculator's display,
    /// a dialog's message — what a walk pressed the wrong key for want of
    /// (t-5497, 3/4 wrong on "7×6=42"). A page's legend already names
    /// its controls and the browser walk read 10/10 without it (2026-09-20),
    /// and a phone's `tree` is a heavier answer than its marks — both are
    /// `None` until a measurement says otherwise.
    fn shows_argv(&self) -> Option<Vec<String>> {
        match self {
            Self::App { name } => Some(vec![
                "read".to_string(),
                "--app".to_string(),
                name.clone(),
                JSON_FLAG.to_string(),
            ]),
            Self::Pane { .. } | Self::Phone { .. } => None,
        }
    }

    fn press_argv(&self, mark: usize, look: &str) -> Vec<String> {
        match self {
            Self::Phone { platform, device } => {
                let mut argv = phone_argv("click", *platform, device);
                argv.extend([
                    "--mark".into(),
                    mark.to_string(),
                    "--look".into(),
                    look.into(),
                ]);
                argv
            }
            Self::Pane { label } => vec![
                "click".to_string(),
                label.clone(),
                "--mark".to_string(),
                mark.to_string(),
            ],
            // No `--app`: a mark already names its own app, window and
            // element, and the door refuses a press that names one again. In
            // JSON, the only answer that carries a refusal's code.
            Self::App { .. } => vec![
                "click".to_string(),
                "--mark".to_string(),
                mark.to_string(),
                "--look".to_string(),
                look.to_string(),
                JSON_FLAG.to_string(),
            ],
        }
    }

    /// The check verb that says whether the caller's own condition holds, at
    /// no wait — the guarded money path's witness, asked the same way.
    fn reached_argv(&self, until: &str) -> Vec<String> {
        match self {
            Self::Phone { platform, device } => {
                let mut argv = phone_argv("find", *platform, device);
                argv.extend(["--text".into(), until.into()]);
                argv
            }
            Self::Pane { label } => vec![
                "find".to_string(),
                label.clone(),
                until.to_string(),
                FIND_COUNT_FLAG.to_string(),
            ],
            Self::App { name } => vec![
                "wait-for".to_string(),
                "--app".to_string(),
                name.clone(),
                "--text".to_string(),
                until.to_string(),
                "--timeout-ms".to_string(),
                FLOW_BASELINE_PROBE_MS.to_string(),
            ],
        }
    }
}

/// Whether a line of a look's tree is a wrapper with no words of its own: its
/// number, and the word every nameless group is called by.
fn says_nothing(line: &str) -> bool {
    line.trim()
        .trim_start_matches(|digit: char| digit.is_ascii_digit())
        == " container"
}

/// The screen a marked look answered with, and the id that look handed out.
/// Pure: the two surfaces' answers differ in shape and this is the one place
/// that knows how.
#[must_use]
pub fn screen_of(aim: &Aim, said: &Value) -> Option<(Screen, String)> {
    match aim {
        Aim::Phone { platform, device } => {
            let look = said.get(LOOK_ID_KEY)?.as_str()?.trim();
            if look.is_empty() {
                return None;
            }
            Some((
                Screen {
                    at: Seen::Phone {
                        platform: *platform,
                        device: device.clone(),
                    },
                    items: said.get(ITEMS_KEY)?.as_array()?.clone(),
                    shows: Vec::new(),
                    snapshot: Snapshot::default(),
                },
                look.to_string(),
            ))
        }
        Aim::Pane { .. } => Some((
            Screen {
                // A pane's address is not in its `marks` answer, and a second
                // round trip for it would spend the clock the walk still needs;
                // the caller reads it once before the walk and hands it in.
                at: Seen::default(),
                items: said.get(ITEMS_KEY)?.as_array()?.clone(),
                shows: Vec::new(),
                // What the page read beside its numbers in the same pass
                // (t-6721 U4) — the fields a walk may type into and the
                // candidates the observation heads ask about. A marks answer
                // that carries none walks as it always did.
                snapshot: Snapshot::of(said),
            },
            String::new(),
        )),
        Aim::App { name } => {
            let marks = said.get("marks")?;
            Some((
                Screen {
                    at: Seen::Desk {
                        app: marks
                            .get("app")
                            .and_then(Value::as_str)
                            .unwrap_or(name)
                            .to_string(),
                        window: said
                            .pointer("/tree/window/title")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    },
                    items: marks.get(ITEMS_KEY)?.as_array()?.clone(),
                    shows: zerocode_core::screen_action::shows_from(
                        said.pointer("/tree/text")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .lines()
                            .filter(|line| !says_nothing(line))
                            .chain(
                                marks
                                    .get("text")
                                    .and_then(Value::as_array)
                                    .into_iter()
                                    .flatten()
                                    .filter_map(|line| line.get("text").and_then(Value::as_str)),
                            ),
                    )
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                    snapshot: Snapshot::of(marks),
                },
                marks
                    .get(LOOK_ID_KEY)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            ))
        }
    }
}

/// A field one look read, as an entry into it needs it: the control's own
/// selector, the words around it, what it holds, and the document it was
/// read in — every piece the look's own, none composed here.
struct Entry {
    selector: String,
    label: String,
    placeholder: String,
    near: String,
    now: String,
    epoch: String,
    /// The field's identity in its document: its selector, tag and role as
    /// the look wrote them — what tells one field from another for a value
    /// written before.
    target: String,
}

impl Entry {
    /// The field `mark` names on `seen`, when the look read it as one: a
    /// numbered control with a selector of its own and the page's facts
    /// about it.
    fn read(seen: &Screen, mark: usize) -> Option<Self> {
        if !zerocode_core::screen_action::typeable(&seen.snapshot.fields, mark) {
            return None;
        }
        let numbered =
            |value: &Value| value.get("mark").and_then(Value::as_u64) == u64::try_from(mark).ok();
        let item = seen.items.iter().find(|item| numbered(item))?;
        let field = seen.snapshot.fields.iter().find(|field| numbered(field))?;
        let said = |value: &Value, key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let selector = said(item, snapshot::SELECTOR_KEY);
        if selector.trim().is_empty() && !matches!(seen.at, Seen::Desk { .. }) {
            return None;
        }
        Some(Self {
            target: if matches!(seen.at, Seen::Desk { .. }) {
                field.get("identity")?.to_string()
            } else {
                json!([
                    selector,
                    said(item, snapshot::TAG_KEY),
                    said(item, snapshot::ROLE_KEY)
                ])
                .to_string()
            },
            selector,
            label: said(field, snapshot::LABEL_KEY),
            placeholder: said(field, snapshot::FIELD_PLACEHOLDER_KEY),
            near: said(field, snapshot::FIELD_NEAR_KEY),
            now: said(field, snapshot::FIELD_VALUE_KEY),
            epoch: seen.snapshot.epoch.clone(),
        })
    }
}

/// The Return a verified entry earned, held in memory for the one step after
/// the entry; it never reaches a row, a log or an answer.
enum Earned {
    /// A desktop field's: the helper's own proof of the field it wrote (the
    /// receiver pinned to its window, and the digest of what it holds —
    /// [`GuardedKeyProof`]), the window the entry was made in and the field's
    /// identity in its document ([`super::field_identity_of`]).
    Proven {
        proof: GuardedKeyProof,
        window: u64,
        field: String,
    },
    /// A page's search field's: the look's own selector for it, and the
    /// document it stands in.
    Search { selector: String, epoch: String },
}

/// The roads a goal walk drives, as a world.
pub struct GoalWorld<'a, Road> {
    road: &'a mut Road,
    aim: Aim,
    /// The pane's address, read once before the walk (a `marks` answer does
    /// not carry it). Empty for a desktop walk, which reads its own.
    page: Seen,
    /// What the caller wrote down as "this worked", if they wrote one.
    until: Option<String>,
    /// The id the last look handed out — what a press by number is read
    /// against. A press before any look has none, and the door refuses it.
    look: String,
    /// The call's whole clock, and what was spent before the walk began.
    deadline_ms: u64,
    spent_ms: u64,
    began: Instant,
    /// The device's saved states, when this surface has them (t-6044).
    snapshots: Option<Box<dyn Snapshots>>,
    /// What the last press said of its screen settling, when its door waits
    /// for the screen to stop changing (a phone's, t-6385).
    settled: Option<Settled>,
    /// Whether a press hands back the screen a walk that asks ahead begins
    /// its next judgment on: a phone's, the screen it settled on (`click
    /// --preview`, t-6385); a page's, the page as the press left it, its
    /// settle left for the next look (`click --settle-later`, t-9712).
    previewing: bool,
    /// The page as the last press left it, the moment it was made — a
    /// settle-later press's own answer (t-9712), taken once.
    unsettled: Option<Screen>,
    /// Whether the last press left its settle for the pane's next look.
    settling: bool,
    /// How many of the caller's words that press counted in the tree it
    /// settled on — the walk alone, so a count proves they are there and a
    /// zero proves nothing.
    counted: Option<u64>,
    /// A window's last look, whole: what the check after a press tells a
    /// window still showing what the press was made on by.
    last: Option<Screen>,
    /// When the last act asked for another page — a link's press, a Return
    /// that sent an entry — until the window is read after it.
    page_asked: Option<Instant>,
    /// Whether a look of this window says how many of its controls show the
    /// caller's words. Until one answers without saying, the check for them
    /// is the look the next step takes ([`Self::counted_look`]).
    look_counts: bool,
    /// The look a reach check took after a press whose screen settled, kept
    /// for the step that looks next: the screen is still, so one tree read
    /// serves both (t-6385).
    kept: Option<(Screen, String)>,
    /// The screen the last look handed the walk — the fields an entry types
    /// into are that look's, by its own numbers and its own selectors.
    seen: Option<Screen>,
    /// The Return the last entry earned, while it stands: set by a desktop
    /// entry that read back verified and came with the helper's guarded-key
    /// proof, or by an entry into a page's search field, and cleared by
    /// anything else the world does.
    earned: Option<Earned>,
    /// Who writes a value a field needs (t-6720): the value seat's writer,
    /// handed in by the caller that holds the login. `None`, the world
    /// types nothing and no question offers an entry.
    writer: Option<Box<dyn ValueWriter>>,
    /// Values written before, for a retry or a replay to type again.
    values: Arc<Mutex<Values>>,
    /// The text the caller gave this walk to type (`walk --value`), until an
    /// entry of it goes in. Never in a row, a log, or the memory above.
    given: Option<String>,
    /// Whether the writer's road was opened ahead of this walk's first entry.
    warmed: bool,
    scroll_window: Option<(u64, f64, f64)>,
    pixels: bool,
    pixel_baseline: Option<Option<bool>>,
    background: bool,
    drive: bool,
    speed: Option<String>,
    drive_activated: bool,
    background_interrupted: bool,
    /// The person's setting lets a step borrow the desktop, so the app in front
    /// changing during an act stops nothing.
    may_borrow_desktop: bool,
    /// Why the last look came back with nothing (t-70425).
    missed: Option<Missed>,
    /// The one window of its app this walk was given (`walk --window-id`).
    /// Without one, a look is of whichever window the app holds focused.
    window: Option<u64>,
    /// Whether the last act was refused because that window was not found.
    window_lost: bool,
    /// Why the last press or entry was left unsent ([`World::press_refusal`]).
    press_refusal: Option<&'static str>,
    /// Whether the caller's text has been there since before the walk, or was
    /// not read then: it shows nothing until a check finds it gone.
    until_stood: bool,
}

impl<'a, Road> GoalWorld<'a, Road> {
    /// What the caller's own check said before the walk's first look.
    pub fn until_stood(&mut self, before: Option<bool>) {
        self.until_stood = before != Some(false);
    }

    pub fn until_before(&self, original: Option<bool>) -> Option<bool> {
        if self.pixels {
            self.pixel_baseline.flatten()
        } else {
            original
        }
    }
    fn remember_fields(&self, screen: &Screen) -> Option<Screen> {
        match self.aim {
            Aim::Pane { .. } => Some(screen.clone()),
            Aim::App { .. } if !screen.snapshot.fields.is_empty() => Some(Screen {
                at: screen.at.clone(),
                items: screen
                    .items
                    .iter()
                    .filter(|item| {
                        item.get("mark")
                            .and_then(Value::as_u64)
                            .and_then(|mark| usize::try_from(mark).ok())
                            .is_some_and(|mark| {
                                zerocode_core::screen_action::typeable(
                                    &screen.snapshot.fields,
                                    mark,
                                )
                            })
                    })
                    .cloned()
                    .collect(),
                shows: Vec::new(),
                snapshot: screen.snapshot.clone(),
            }),
            Aim::App { .. } | Aim::Phone { .. } => None,
        }
    }

    pub fn new(
        road: &'a mut Road,
        aim: Aim,
        page: Seen,
        until: Option<String>,
        deadline_ms: u64,
        spent_ms: u64,
    ) -> Self {
        Self {
            road,
            aim,
            page,
            until,
            look: String::new(),
            deadline_ms,
            spent_ms,
            began: Instant::now(),
            snapshots: None,
            settled: None,
            previewing: false,
            unsettled: None,
            settling: false,
            counted: None,
            last: None,
            page_asked: None,
            look_counts: true,
            kept: None,
            seen: None,
            earned: None,
            writer: None,
            values: window_values(),
            given: None,
            warmed: false,
            scroll_window: None,
            pixels: false,
            pixel_baseline: None,
            background: false,
            drive: false,
            speed: None,
            drive_activated: false,
            background_interrupted: false,
            may_borrow_desktop: false,
            missed: None,
            window: None,
            window_lost: false,
            press_refusal: None,
            until_stood: false,
        }
    }

    /// The same world, kept to one window of its app: every line that looks,
    /// reads or checks names it, and the walk ends when it is gone.
    #[must_use]
    pub fn window(mut self, given: Option<u64>) -> Self {
        self.window = given.filter(|_| matches!(self.aim, Aim::App { .. }));
        self
    }

    #[must_use]
    pub fn background(mut self, requested: bool) -> Self {
        self.background = requested && !self.drive && matches!(self.aim, Aim::App { .. });
        self
    }

    #[must_use]
    pub fn drive(mut self, requested: bool) -> Self {
        self.drive = requested && matches!(self.aim, Aim::App { .. });
        if self.drive {
            self.background = false;
        }
        self
    }

    #[must_use]
    pub fn speed(mut self, speed: Option<String>) -> Self {
        self.speed = speed.filter(|word| !word.trim().is_empty());
        self
    }

    #[must_use]
    pub const fn may_borrow_desktop(mut self, allowed: bool) -> Self {
        self.may_borrow_desktop = allowed;
        self
    }

    pub const fn background_interrupted(&self) -> bool {
        self.background_interrupted
    }

    fn background_argv(&self, argv: &mut Vec<String>) {
        if self.background {
            argv.push("--background".into());
        }
    }

    fn window_argv(&self, argv: &mut Vec<String>) {
        if let Some(window) = self.window {
            argv.extend(["--window-id".into(), window.to_string()]);
        }
    }

    /// Why a look came back with nothing or an act was refused, as this walk
    /// says it: a window that was not found is the one the walk was given, when
    /// it was given one. The helper says `window_stale` both of a window that
    /// closed under a request and of one that only moved, so that window is
    /// looked at once more, and it is gone only when that look finds none.
    fn missed_here(&mut self, missed: Missed) -> Missed
    where
        Road: FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
    {
        if self.window.is_none() {
            return missed;
        }
        let mut reason = missed.reason;
        if missed.refusal.as_deref() == Some(error_code::WINDOW_STALE) {
            let mut argv = self.aim.look_argv();
            self.window_argv(&mut argv);
            self.background_argv(&mut argv);
            let left = self.left_ms();
            if left > 0 && left >= recipe_line_holds_ms(self.aim.tool(), &argv) {
                reason = missed_of(&read_unjudged(self.road, self.aim.tool(), &argv)).reason;
            }
        }
        if reason == walk_words::NO_WINDOW {
            Missed::said(walk_words::WINDOW_LOST)
        } else {
            missed
        }
    }

    /// Whether a look's answer is of another window than the one this walk was
    /// given: an id in it is another's, or it numbered controls and says no
    /// window at all.
    fn strayed(&self, said: &Value, numbered: bool) -> bool {
        let Some(given) = self.window else {
            return false;
        };
        let mut ids = ["/marks/windowId", "/tree/window/id"]
            .into_iter()
            .filter_map(|id| said.pointer(id))
            .peekable();
        (numbered && ids.peek().is_none()) || ids.any(|id| id.as_u64() != Some(given))
    }

    /// Note whether an act was refused because the window this walk was given
    /// is gone, and answer whether it was.
    fn note_window(&mut self, answer: &TeamAnswer) -> bool
    where
        Road: FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
    {
        self.window_lost = answer.exit_code != 0
            && self.missed_here(missed_of(answer)).reason == walk_words::WINDOW_LOST;
        self.window_lost
    }

    fn drive_argv(&self, argv: &mut Vec<String>, accepts_speed: bool) {
        if self.drive && matches!(self.aim, Aim::App { .. }) {
            argv.push("--drive".into());
            if accepts_speed && let Some(speed) = &self.speed {
                argv.push("--speed".into());
                argv.push(speed.clone());
            }
        }
    }

    fn ensure_drive_activated(&mut self)
    where
        Road: FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
    {
        // `activate` takes no window and raises the one its app lists first; a
        // driven press brings its own window forward, so a walk that was given
        // a window sends none.
        if !self.drive || self.drive_activated || self.window.is_some() {
            return;
        }
        let Aim::App { name } = &self.aim else {
            return;
        };
        let argv = vec![
            "activate".into(),
            "--app".into(),
            name.clone(),
            "--foreground".into(),
            JSON_FLAG.into(),
        ];
        let left = self.left_ms();
        if left == 0 || left < recipe_line_holds_ms(RecipeTool::Computer, &argv) {
            return;
        }
        let _ = (self.road)(RecipeTool::Computer, &argv, &argv);
        self.drive_activated = true;
    }

    fn workspace_argv(&self, tool: RecipeTool, argv: &mut Vec<String>) {
        if tool == RecipeTool::Browser {
            let revision = self
                .seen
                .as_ref()
                .and_then(|seen| seen.snapshot.workspace_revision);
            zerocode_core::agent_browser::with_workspace_revision(argv, revision);
        }
    }

    /// Whether the window and the document an entry was made in are the ones
    /// the last look read — an app's window by its number and its document by
    /// the field's identity in it, a page's document by its epoch — with the
    /// field still in it. The helper pins the receiver again when an app's key
    /// is sent; this is the walk refusing, before it asks, a Return for
    /// another screen.
    fn stands(&self, earned: &Earned) -> bool {
        let Some(seen) = self.seen.as_ref() else {
            return false;
        };
        match (&self.aim, earned) {
            (Aim::App { .. }, Earned::Proven { window, field, .. }) => {
                !self.background_interrupted
                    && self.scroll_window.is_some_and(|(at, ..)| at == *window)
                    && shows_field(seen, field)
            }
            (Aim::Pane { .. }, Earned::Search { selector, epoch }) => {
                seen.snapshot.epoch == *epoch && shows_field(seen, selector)
            }
            _ => false,
        }
    }

    /// An input that may have been sent must say that the app in front held.
    /// One its door never sent left that app alone and has no receipt to give.
    fn note_background(&mut self, answer: &TeamAnswer) {
        if self.background && !self.may_borrow_desktop && !never_sent(answer) {
            self.background_interrupted |= answer_value(answer)
                .as_ref()
                .and_then(|said| said.pointer("/action/background/foregroundUnchanged"))
                != Some(&Value::Bool(true));
        }
    }

    /// Enable ordinary observed page or desktop fields through the configured
    /// value writer. Phones keep their existing input capabilities.
    #[must_use]
    pub fn writing(mut self, writer: Box<dyn ValueWriter>) -> Self {
        self.writer = Some(writer);
        self
    }

    /// The same world, holding the text its caller gave it to type
    /// (`walk --value`): the first entry that goes in types exactly it and
    /// asks no writer — it is offered, and typed, whether or not a person set
    /// a writer up — and every later entry asks the writer as ever. An entry
    /// that is refused enters nothing, so the text is still the next one's. A
    /// walk's judgment still chooses whether and where to type — holding a
    /// value types nothing.
    #[must_use]
    pub fn given(mut self, value: Option<String>) -> Self {
        self.given = value;
        self
    }

    /// The same world, remembering written values in `values` rather than
    /// the window's — how a test holds a memory of its own.
    #[cfg(test)]
    #[must_use]
    pub fn remembering(mut self, values: Arc<Mutex<Values>>) -> Self {
        self.values = values;
        self
    }

    /// The same world, asking each press for the screen a walk that asks
    /// ahead begins its next judgment on ([`super::Options::overlap`]): a
    /// phone's press for a preview of the screen it settles on (t-6385), a
    /// page's to answer before it settles, with the page it left (t-9712).
    /// The desktop's door answers neither.
    #[must_use]
    pub const fn previewing(mut self, on: bool) -> Self {
        self.previewing = on;
        self
    }

    /// A press's preview as the screen a look of it would be.
    fn preview_screen(&self, preview: &Value) -> Option<Screen> {
        let Aim::Phone { platform, device } = &self.aim else {
            return None;
        };
        Some(Screen {
            at: Seen::Phone {
                platform: *platform,
                device: device.clone(),
            },
            items: preview.get(ITEMS_KEY)?.as_array()?.clone(),
            shows: Vec::new(),
            snapshot: Snapshot::default(),
        })
    }

    /// Press `mark` by number down the surface's own door — a page's press
    /// `later` answering before it settles, with the page it left (t-9712).
    fn press_by(&mut self, mark: usize, later: bool) -> bool
    where
        Road: FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
    {
        // By number, never by selector or a point: the surface re-measures the
        // element it handed that number to and refuses a press whose pin no
        // longer holds. A phone's press is asked to count the caller's words
        // in the screen it settles on, so a walk that got there looks no more.
        let mut argv = self.aim.press_argv(mark, &self.look);
        self.earned = None;
        self.press_refusal = None;
        if self.background_interrupted {
            return false;
        }
        self.ensure_drive_activated();
        self.background_argv(&mut argv);
        self.drive_argv(&mut argv, true);
        if let (Aim::Phone { .. }, Some(until)) = (&self.aim, &self.until) {
            argv.extend(["--text".to_string(), until.clone()]);
        }
        if self.previewing && matches!(self.aim, Aim::Phone { .. }) {
            argv.push(format!("--{EMULATOR_PREVIEW_FLAG}"));
        }
        let later = later && matches!(self.aim, Aim::Pane { .. });
        if later {
            argv.push(BROWSER_SETTLE_LATER_FLAG.to_string());
        }
        let workspace_revision = self
            .seen
            .as_ref()
            .and_then(|seen| seen.snapshot.workspace_revision);
        self.workspace_argv(self.aim.tool(), &mut argv);
        let holds = recipe_line_holds_ms(self.aim.tool(), &argv);
        let left = self.left_ms();
        if left == 0 || left < holds {
            return false;
        }
        self.kept = None;
        self.unsettled = None;
        let answer = (self.road)(self.aim.tool(), &argv, &argv);
        let link = |seen: &Screen| super::presses_a_link(seen, mark);
        self.page_asked =
            (answer.exit_code == 0 && self.last.as_ref().is_some_and(link)).then(Instant::now);
        let lost = self.note_window(&answer);
        if answer.exit_code != 0 && !lost && !matches!(self.aim, Aim::Phone { .. }) {
            self.press_refusal = left_unsent(&answer);
        }
        let said = answer_value(&answer);
        self.note_background(&answer);
        self.settled = said.as_ref().and_then(|said| {
            Some(Settled {
                note: said
                    .get(zerocode_core::agent_emulator::EMULATOR_SETTLE_KEY)?
                    .clone(),
                screen: said
                    .get(EMULATOR_PREVIEW_FLAG)
                    .and_then(|preview| self.preview_screen(preview)),
            })
        });
        self.counted = said
            .as_ref()
            .and_then(|said| said.get(crate::emulator::checks::COUNT_KEY)?.as_u64());
        // A page's press that answered before it settled (t-9712): the page it
        // changed, read as a look of it would be, and a settle the next look
        // finishes — held from the moment the door took the press. One whose
        // legend stood settled before it answered and says how (t-9876): its
        // page is settled, the next step's look once it settled `ready` — as a
        // page a held settle's look finished is — and nothing is held.
        if later {
            let page = said
                .as_ref()
                .and_then(|said| screen_of(&self.aim, said))
                .map(|(mut screen, look)| {
                    screen.at = self.page.clone();
                    // A click preview is not a new stamped read. Keep the
                    // original observation; never trust a page's root key.
                    screen.snapshot.workspace_revision = workspace_revision;
                    (screen, look)
                });
            match &self.settled {
                Some(settled) => {
                    self.kept = page.filter(|_| settle_said_ready(&settled.note));
                    self.settling = false;
                }
                None => {
                    self.unsettled = page.map(|(screen, _)| screen);
                    self.settling = answer.exit_code == 0;
                }
            }
        }
        answer.exit_code == 0
    }

    /// Whether the caller's text is on the screen now, whenever it came there.
    fn until_seen(&mut self) -> Option<bool>
    where
        Road: FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
    {
        if self.background_interrupted {
            return None;
        }
        let until = self.until.clone()?;
        // A page's press that settled before it answered (t-9876) counted no
        // words: a page asks `find`, as ever.
        if self.settled.is_some() && matches!(self.aim, Aim::Phone { .. }) {
            // The press waited for its screen to stop changing and counted
            // the caller's words in the tree it stopped on: found there, the
            // walk got there and looks no more.
            if self.counted.is_some_and(|count| count > 0) {
                return Some(true);
            }
            // Not found in the walk alone: the look the next step takes is
            // the screen to count them in — only its grid finds some
            // elements — so it is taken now, counted by the check's own rule
            // and kept for that step: one tree read where a `find` read the
            // same screen again (946 ms a step, t-6350).
            let mut argv = self.aim.look_argv();
            argv.extend(["--text".to_string(), until]);
            let answer = read_unjudged(self.road, self.aim.tool(), &argv);
            let said = answer_value(&answer);
            let count = said
                .as_ref()
                .and_then(|said| said.get(crate::emulator::checks::COUNT_KEY)?.as_u64());
            self.kept = said.as_ref().and_then(|said| screen_of(&self.aim, said));
            return Some(count.is_some_and(|count| count > 0));
        }
        if self.look_counts && !self.pixels && matches!(self.aim, Aim::App { .. }) {
            let counted = self.counted_look();
            // Words that do not stand cost no read of their own. Words that
            // do, and a look that did not count them, are `wait-for`'s to say
            // as ever: its line is the check the run's log keeps. A window
            // that turned out to have nothing but its pixels to read is
            // unknown here: the look that takes this one asks them what stood
            // there before.
            if counted == Some(false) || self.pixels {
                return counted;
            }
        }
        let mut argv = self.aim.reached_argv(&until);
        self.window_argv(&mut argv);
        self.background_argv(&mut argv);
        self.workspace_argv(self.aim.tool(), &mut argv);
        if self.pixels && matches!(self.aim, Aim::App { .. }) {
            argv.extend(["--ocr".into(), JSON_FLAG.into()]);
        }
        if matches!(self.aim, Aim::Pane { .. }) {
            // A page being replaced may not answer one `find`: it is asked
            // once more, and a count nobody read is unknown, not zero.
            let mut count = || {
                answer_value(&read_unjudged(self.road, self.aim.tool(), &argv))?
                    .get("count")?
                    .as_u64()
            };
            return count().or_else(&mut count).map(|count| count > 0);
        }
        let answer = read_unjudged(self.road, self.aim.tool(), &argv);
        if matches!(self.aim, Aim::App { .. }) {
            if answer.exit_code == 0 {
                Some(true)
            } else if self.pixels {
                let error = serde_json::from_str::<Value>(answer.stderr.trim())
                    .or_else(|_| serde_json::from_str::<Value>(answer.stdout.trim()))
                    .ok()?;
                (error.pointer("/error/code").and_then(Value::as_str)
                    == Some(zerocode_core::computer_use_protocol::error_code::TIMEOUT))
                .then_some(false)
            } else {
                Some(false)
            }
        } else {
            Some(
                answer_value(&answer)
                    .and_then(|value| value.get("count").and_then(Value::as_u64))
                    .is_some_and(|count| count > 0),
            )
        }
    }

    /// The caller's words counted in the look the next step takes: one read of
    /// the window where a `wait-for` and that look read it twice (0.30 s and
    /// 0.32 s of a 1.14 s step, 2026-12-22). A window that still shows what
    /// the press was made on is read once more, since its change may be on
    /// the way. `None` when no look came, or when it did not count.
    fn counted_look(&mut self) -> Option<bool>
    where
        Road: FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
    {
        let mut read_again = self.last.is_some();
        loop {
            self.kept = None;
            let (screen, look, count) = self.read_page().ok()?;
            let as_it_was = self.as_it_was(&screen);
            self.kept = Some((screen, look));
            let stands = count? > 0;
            if stands || !as_it_was || !std::mem::take(&mut read_again) {
                return Some(stands);
            }
        }
    }

    /// Take a screen as the walk's look: what a press names, the fields an
    /// entry may be made in, and what the next check tells a change by.
    fn looked(&mut self, screen: Screen, look: String) -> Screen
    where
        Road: FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
    {
        self.look = look;
        self.seen = self.remember_fields(&screen);
        // The first look that read a field opens the value seat's road, so a
        // first entry is written over a connection the judgment's own wait
        // has already paid for.
        if !self.warmed
            && self.types()
            && let Some(writer) = &self.writer
        {
            writer.warm();
            self.warmed = true;
        }
        if matches!(self.aim, Aim::App { .. }) {
            self.last = Some(screen.clone());
        }
        screen
    }

    /// Whether a window still shows what the last act was made on.
    fn as_it_was(&self, screen: &Screen) -> bool {
        self.last.as_ref().is_some_and(|was| was.same_as(screen))
    }

    /// [`Self::read_screen`], read on while the page a link's press asked for
    /// may be on its way: until it comes the window shows the old one and says
    /// nothing of it, and a judge asked then presses on the page being left.
    fn read_page(&mut self) -> Result<(Screen, String, Option<u64>), Missed>
    where
        Road: FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
    {
        let asked = self.page_asked.take();
        loop {
            let read = self.read_screen()?;
            if asked.is_none_or(|asked| asked.elapsed() >= PAGE_COMES_WITHIN)
                || !self.as_it_was(&read.0)
                || !self.pause(PAGE_READ_AGAIN)
            {
                return Ok(read);
            }
        }
    }

    /// One read of the surface as a look: the screen, the look's id and, when
    /// it was asked to count them ([`Self::look_counts`]), how many controls
    /// show the caller's words.
    fn read_screen(&mut self) -> Result<(Screen, String, Option<u64>), Missed>
    where
        Road: FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
    {
        let (said, mut screen, look, asked) = loop {
            let mut argv = self.aim.look_argv();
            self.window_argv(&mut argv);
            self.background_argv(&mut argv);
            let counts = self.look_counts && !self.pixels && matches!(self.aim, Aim::App { .. });
            let until = self.until.clone().filter(|_| counts);
            if self.pixels {
                argv.push("--ocr".into());
            } else if let Some(until) = &until {
                argv.extend(["--text".to_string(), until.clone()]);
            }
            let answer = read_unjudged(self.road, self.aim.tool(), &argv);
            let Some(said) = answer_value(&answer) else {
                let missed = missed_of(&answer);
                if self.drive
                    && !self.pixels
                    && matches!(self.aim, Aim::App { .. })
                    && missed.reason == walk_words::EMPTY_TREE
                {
                    self.pixels = true;
                    continue;
                }
                return Err(missed);
            };
            self.pixels |= said.pointer("/marks/perception").and_then(Value::as_str)
                == Some("accessibility+ocr");
            // A CLI answer is `{ ok, result }` when it went through the door's
            // envelope and the bare answer when it did not; both are read here so
            // the walk is not one envelope's prisoner.
            let screen = screen_of(&self.aim, &said);
            if self.strayed(&said, screen.is_some()) {
                return Err(Missed::said(walk_words::WINDOW_LOST));
            }
            let Some((screen, look)) = screen else {
                let missed = unnumbered(&said);
                if self.drive
                    && !self.pixels
                    && matches!(self.aim, Aim::App { .. })
                    && missed.reason == walk_words::EMPTY_TREE
                {
                    self.pixels = true;
                    continue;
                }
                return Err(missed);
            };
            break (said, screen, look, until.is_some());
        };
        self.scroll_window = (|| {
            let window = said.pointer("/tree/window")?;
            let identifier = window.get("id")?.as_u64()?;
            let width = window.get("width")?.as_f64()?;
            let height = window.get("height")?.as_f64()?;
            (identifier > 0
                && width.is_finite()
                && height.is_finite()
                && width > 0.0
                && height > 0.0)
                .then_some((identifier, width, height))
        })();
        if matches!(self.aim, Aim::Pane { .. }) {
            screen.at = self.page.clone();
        }
        if said.pointer("/tree/text").and_then(Value::as_str).is_none()
            && screen.shows.is_empty()
            && let Some(mut argv) = self.aim.shows_argv()
        {
            self.window_argv(&mut argv);
            self.background_argv(&mut argv);
            let answer = read_unjudged(self.road, self.aim.tool(), &argv);
            screen.shows = answer_value(&answer)
                .and_then(|read| Some(shows_of(read.get("text")?.as_str()?)))
                .unwrap_or_default();
        }
        let count = said
            .get(crate::emulator::checks::COUNT_KEY)
            .and_then(Value::as_u64)
            .filter(|_| asked);
        self.look_counts &= !asked || count.is_some();
        Ok((screen, look, count))
    }

    /// The same world, able to save and load the device it is aimed at — an
    /// Android AVD's snapshot road, or a test's stand-in. A world aimed at
    /// anything but an Android device keeps no road however it is built: a
    /// forked step never saves what it cannot load.
    #[must_use]
    pub fn with_snapshots(mut self, snapshots: Box<dyn Snapshots>) -> Self {
        if matches!(
            self.aim,
            Aim::Phone {
                platform: EmulatorPlatform::Android,
                ..
            }
        ) {
            self.snapshots = Some(snapshots);
        }
        self
    }
}

impl<Road> World for GoalWorld<'_, Road>
where
    Road: FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
{
    fn look(&mut self) -> Option<Screen> {
        self.missed = None;
        if self.background_interrupted {
            self.missed = Some(Missed::refused(walk_words::BACKGROUND_INTERRUPTED));
            return None;
        }
        let (screen, look) = match self.kept.take() {
            Some(kept) => kept,
            None => {
                self.seen = None;
                match self.read_page() {
                    Ok((screen, look, _)) => (screen, look),
                    Err(missed) => {
                        self.missed = Some(self.missed_here(missed));
                        return None;
                    }
                }
            }
        };
        let screen = self.looked(screen, look);
        if self.pixels && self.pixel_baseline.is_none() {
            self.until_stood = false;
            let before = self.reached();
            self.until_stood(before);
            self.pixel_baseline = Some(before);
        }
        Some(screen)
    }

    fn window_lost(&self) -> bool {
        self.window_lost
    }

    fn press_refusal(&self) -> Option<&'static str> {
        self.press_refusal
    }

    fn missed(&mut self) -> Missed {
        self.missed
            .take()
            .unwrap_or_else(|| Missed::refused(error_code::UNANSWERED))
    }

    fn press(&mut self, mark: usize) -> bool {
        // A walk that asks ahead has a page's press answer before it settles
        // (t-9712); an entry's own press settles as ever ([`Self::type_into`]).
        let later = self.previewing && matches!(self.aim, Aim::Pane { .. });
        self.press_by(mark, later)
    }

    fn navigation(&self) -> &'static [Navigation] {
        if self.seen.is_none() && self.look.is_empty() {
            return &[];
        }
        match self.aim {
            Aim::Pane { .. } => &Navigation::PAGE,
            Aim::App { .. }
                if self.background
                    && (!cfg!(target_os = "macos") || self.pixels)
                    && self.scroll_window.is_some() =>
            {
                &Navigation::PAGE
            }
            Aim::App { .. } if self.scroll_window.is_some() => {
                if cfg!(target_os = "macos") && !self.pixels {
                    &Navigation::ALL
                } else {
                    &Navigation::DESKTOP
                }
            }
            Aim::App { .. } => &[Navigation::Wait],
            Aim::Phone { .. } => &[],
        }
    }

    fn check_source(&self) -> Option<&'static str> {
        matches!(self.aim, Aim::App { .. }).then_some(if self.pixels {
            "ocr"
        } else {
            "accessibility"
        })
    }

    fn navigate(&mut self, action: Navigation) -> bool {
        self.earned = None;
        if self.background_interrupted || !self.navigation().contains(&action) {
            return false;
        }
        if action == Navigation::ReadPixels {
            self.pixels = true;
            self.kept = None;
            return true;
        }
        let (tool, mut argv) = if action == Navigation::Wait {
            (
                RecipeTool::Computer,
                vec![
                    "wait".into(),
                    "--ms".into(),
                    WALK_WAIT_MS.to_string(),
                    JSON_FLAG.into(),
                ],
            )
        } else if !Navigation::PAGE.contains(&action) {
            let Aim::App { name } = &self.aim else {
                return false;
            };
            let Some((window, _, _)) = self.scroll_window else {
                return false;
            };
            let key = match action {
                Navigation::FocusNext => "tab".to_string(),
                Navigation::FocusPrevious => "shift+tab".to_string(),
                Navigation::Escape => "escape".to_string(),
                Navigation::Find => "cmdorctrl+f".to_string(),
                Navigation::SelectAll => "cmdorctrl+a".to_string(),
                _ => return false,
            };
            (
                RecipeTool::Computer,
                vec![
                    if key.contains('+') {
                        "hotkey"
                    } else {
                        "press-key"
                    }
                    .into(),
                    "--app".into(),
                    name.clone(),
                    "--window-id".into(),
                    window.to_string(),
                    "--key".into(),
                    key,
                    "--no-screenshot".into(),
                    JSON_FLAG.into(),
                ],
            )
        } else {
            let direction = if action == Navigation::ScrollDown {
                "down"
            } else {
                "up"
            };
            match &self.aim {
                Aim::Pane { label } => (
                    RecipeTool::Browser,
                    vec!["scroll".into(), label.clone(), format!("page-{direction}")],
                ),
                Aim::App { name } => {
                    let Some((window, width, height)) = self.scroll_window else {
                        return false;
                    };
                    (
                        RecipeTool::Computer,
                        vec![
                            "scroll".into(),
                            "--app".into(),
                            name.clone(),
                            "--window-id".into(),
                            window.to_string(),
                            "--x".into(),
                            (width / 2.0).to_string(),
                            "--y".into(),
                            (height / 2.0).to_string(),
                            "--direction".into(),
                            direction.into(),
                            "--no-screenshot".into(),
                            JSON_FLAG.into(),
                        ],
                    )
                }
                Aim::Phone { .. } => return false,
            }
        };
        if action != Navigation::Wait {
            self.background_argv(&mut argv);
            self.drive_argv(&mut argv, false);
        }
        self.workspace_argv(tool, &mut argv);
        let left = self.left_ms();
        if left == 0 || left < recipe_line_holds_ms(tool, &argv) {
            return false;
        }
        self.kept = None;
        self.settled = None;
        self.unsettled = None;
        self.settling = false;
        self.counted = None;
        let answer = (self.road)(tool, &argv, &argv);
        self.note_window(&answer);
        if action != Navigation::Wait {
            self.note_background(&answer);
        }
        answer.exit_code == 0
    }

    fn settled(&mut self) -> Option<Settled> {
        self.settled.clone()
    }

    fn unsettled(&mut self) -> Option<Screen> {
        self.unsettled.take()
    }

    /// The pane's next look finishes the settle its last press left (t-9712):
    /// the look is taken now, while the walk's judgment runs, and it says how
    /// the settle ended. A settled page's look is kept for the step that looks
    /// next — the page is still, so one read serves both; a page that did not
    /// settle, or a look that failed (a settle nobody heard end), keeps
    /// nothing, and the next look reads the page again.
    fn settle(&mut self) -> Option<Settled> {
        if !std::mem::take(&mut self.settling) {
            return None;
        }
        let argv = self.aim.look_argv();
        let answer = read_unjudged(self.road, self.aim.tool(), &argv);
        let said = answer_value(&answer);
        let note = said
            .as_ref()
            .and_then(|said| said.get(BROWSER_SETTLE_KEY))
            .cloned()
            .unwrap_or_else(settle_unheard);
        let looked = said.as_ref().and_then(|said| screen_of(&self.aim, said));
        let screen = looked.as_ref().map(|(screen, _)| {
            let mut screen = screen.clone();
            screen.at = self.page.clone();
            screen
        });
        self.kept = screen
            .clone()
            .zip(looked.map(|(_, look)| look))
            .filter(|_| settle_said_ready(&note));
        Some(Settled { note, screen })
    }

    /// A surface whose last look read an ordinary field, and a text to enter
    /// into it: the caller's own, still unspent (`walk --value`), which needs
    /// no writer, or one a configured writer writes. A surface with no
    /// eligible field never touches the key store, and neither does a text a
    /// caller gave.
    fn types(&self) -> bool {
        !matches!(self.aim, Aim::Phone { .. })
            && self.seen.as_ref().is_some_and(|seen| {
                seen.items
                    .iter()
                    .filter_map(|item| item.get("mark").and_then(Value::as_u64))
                    .filter_map(|mark| usize::try_from(mark).ok())
                    .any(|mark| zerocode_core::screen_action::typeable(&seen.snapshot.fields, mark))
            })
            && (self.given.is_some() || self.writer.as_ref().is_some_and(|writer| writer.ready()))
    }

    fn type_into(&mut self, mark: usize, goal: &str) -> Typed {
        self.earned = None;
        self.press_refusal = None;
        if self.background_interrupted {
            return Typed::Refused(TYPE_REFUSED.to_string());
        }
        if matches!(self.aim, Aim::Phone { .. }) {
            return Typed::Refused(NO_TYPING.to_string());
        }
        let Some(entry) = self.seen.as_ref().and_then(|seen| Entry::read(seen, mark)) else {
            return Typed::Refused(NO_FIELD.to_string());
        };
        let field = self
            .seen
            .as_ref()
            .and_then(|seen| super::field_identity_of(seen, mark));
        // The wall a value is written within: its road's own, never more
        // than the call has left.
        let left = Duration::from_millis(self.left_ms());
        let (value, source) = if let Some(value) = self.given.clone() {
            // The caller's own text (`walk --value`): no writer, whether or
            // not a person set one up, and no memory — the memory below is a
            // model's, so what a caller gave never goes into it. It stays the
            // caller's until an entry of it has gone in (below): an entry that
            // was refused entered nothing.
            (value, ValueSource::Given)
        } else {
            let Some(writer) = self.writer.as_mut() else {
                return Typed::Refused(NO_TYPING.to_string());
            };
            let left = left.min(writer.wall());
            let look = FieldLook {
                goal,
                label: &entry.label,
                placeholder: &entry.placeholder,
                near: &entry.near,
            };
            let identity = writer.row().and_then(|row| {
                zerocode_core::type_value::identity(
                    &ValueInput {
                        look,
                        now: &entry.now,
                        epoch: &entry.epoch,
                        target: &entry.target,
                    },
                    row,
                )
            });
            let remembered = identity
                .as_deref()
                .and_then(|identity| held(&self.values).recall(identity));
            if let Some(value) = remembered {
                (value, ValueSource::Reused)
            } else {
                match writer.write(&look, left) {
                    Ok(written) => {
                        if let Some(identity) = identity {
                            held(&self.values).keep(identity, written.value.clone());
                        }
                        (
                            written.value,
                            ValueSource::Written {
                                model: written.model,
                                ms: written.ms,
                                answered: written.answered,
                            },
                        )
                    }
                    Err(token) => return Typed::Refused(token),
                }
            }
        };
        // The field is pressed by its pinned number first — the pin and the
        // look's age stand in front of an entry as they stand in front of a
        // press — and typed at once, by the look's own selector for it: a
        // press that settles before it answers, since the typing follows it.
        let chars = value.chars().count();
        if matches!(self.aim, Aim::App { .. }) {
            self.ensure_drive_activated();
        }
        let (tool, mut argv) = match &self.aim {
            Aim::Pane { label } => {
                let pane = label.clone();
                if !self.press_by(mark, false) {
                    return Typed::Refused(PRESS_REFUSED.to_string());
                }
                (
                    RecipeTool::Browser,
                    vec![
                        "type".into(),
                        pane,
                        entry.selector,
                        TYPE_VALUE_FLAG.into(),
                        value,
                    ],
                )
            }
            Aim::App { .. } => (
                RecipeTool::Computer,
                vec![
                    "set-value".into(),
                    "--mark".into(),
                    mark.to_string(),
                    "--look".into(),
                    self.look.clone(),
                    "--value".into(),
                    value,
                    JSON_FLAG.into(),
                ],
            ),
            Aim::Phone { .. } => return Typed::Refused(NO_TYPING.to_string()),
        };
        self.background_argv(&mut argv);
        self.drive_argv(&mut argv, true);
        self.workspace_argv(tool, &mut argv);
        let logged = crate::run_evidence::redacted(tool.as_str(), &argv);
        let holds = recipe_line_holds_ms(tool, &argv);
        let left = self.left_ms();
        if left == 0 || left < holds {
            return Typed::Refused(TYPE_REFUSED.to_string());
        }
        // A desktop entry asks the helper for the proof a Return to this very
        // field is held to, as the CLI's batch does for an edit followed by
        // one (`guarded_submit`): the walk cannot know yet whether a Return
        // will be wanted, and a proof nobody uses is dropped with the world.
        let scope = (tool == RecipeTool::Computer).then(guarded_submit::Scope::enter);
        let proving = scope.as_ref().map(|_| guarded_submit::with_proof_request());
        let answer = (self.road)(tool, &argv, &logged);
        drop(proving);
        let proof = scope.as_ref().and_then(|_| guarded_submit::take_captured());
        drop(scope);
        self.note_background(&answer);
        if self.note_window(&answer) {
            return Typed::Refused(walk_words::WINDOW_LOST.to_string());
        }
        if answer.exit_code != 0 {
            self.press_refusal = left_unsent(&answer);
            return Typed::Refused(TYPE_REFUSED.to_string());
        }
        if matches!(source, ValueSource::Given) {
            // The text is in the field, read back or not: it is entered, and
            // spent. Any later entry asks the writer, as every entry did.
            self.given = None;
        }
        if self.background_interrupted
            || (tool == RecipeTool::Computer
                && answer_value(&answer)
                    .and_then(|said| said.pointer("/action/verification/state").cloned())
                    .as_ref()
                    .and_then(Value::as_str)
                    != Some("verified"))
        {
            return Typed::Unverified { source, chars };
        }
        self.earned = field.and_then(|field| match &self.aim {
            Aim::App { .. } => earned_by(&argv, &answer, proof, field),
            _ => self.seen.as_ref().and_then(|seen| {
                zerocode_core::screen_action::searches(&seen.snapshot.fields, mark).then(|| {
                    Earned::Search {
                        selector: field,
                        epoch: seen.snapshot.epoch.clone(),
                    }
                })
            }),
        });
        Typed::Entered { source, chars }
    }

    /// A Return goes only where the verified entry went: the helper holds
    /// the proof of the field, and the window and document it was made in are
    /// the ones the last look read. A phone is never typed into. A page's own
    /// key road (`press`) holds no such proof of what the field holds, so a
    /// page's Return goes to a search field alone, by its selector: what that
    /// sends is a question. A form whose button pays, transfers or deletes is
    /// held there as a press on that button is.
    fn can_submit(&self) -> bool {
        self.earned
            .as_ref()
            .is_some_and(|earned| self.stands(earned))
    }

    fn submit(&mut self) -> Submitted {
        // The Return is spent by asking for it: whatever comes of it, the
        // walk has no second one to send for the same entry.
        let Some(earned) = self.earned.take() else {
            return Submitted::refused(NO_SUBMIT);
        };
        if !self.stands(&earned) {
            return Submitted::refused(SUBMIT_MOVED);
        }
        let (tool, mut argv): (RecipeTool, Vec<String>) = match (&self.aim, &earned) {
            (Aim::App { name }, Earned::Proven { window, .. }) => (
                RecipeTool::Computer,
                vec![
                    "press-key".into(),
                    "--app".into(),
                    name.clone(),
                    "--window-id".into(),
                    window.to_string(),
                    "--key".into(),
                    "Return".into(),
                    "--no-screenshot".into(),
                    JSON_FLAG.into(),
                ],
            ),
            (Aim::Pane { label }, Earned::Search { selector, .. }) => (
                RecipeTool::Browser,
                vec![
                    "press".into(),
                    label.clone(),
                    "enter".into(),
                    selector.clone(),
                ],
            ),
            _ => return Submitted::refused(NO_SUBMIT),
        };
        self.background_argv(&mut argv);
        self.drive_argv(&mut argv, false);
        self.workspace_argv(tool, &mut argv);
        let left = self.left_ms();
        if left == 0 || left < recipe_line_holds_ms(tool, &argv) {
            return Submitted::refused(SUBMIT_REFUSED);
        }
        self.kept = None;
        self.settled = None;
        self.unsettled = None;
        self.settling = false;
        self.counted = None;
        // The proof rides this one key and no other: the door attaches it to
        // the next `pressKey` it sends and drops it when the guard does.
        let scope = guarded_submit::Scope::enter();
        let outbound = match &earned {
            Earned::Proven { proof, .. } => Some(guarded_submit::with_outbound(proof)),
            Earned::Search { .. } => None,
        };
        let answer = (self.road)(tool, &argv, &argv);
        drop(outbound);
        drop(scope);
        self.note_background(&answer);
        if answer.exit_code == 0 {
            self.page_asked = Some(Instant::now());
            return Submitted::Sent;
        }
        // A page says in words what it held before any key.
        if tool == RecipeTool::Browser
            && let Some(reason) = left_unsent(&answer)
        {
            return Submitted::refused(reason);
        }
        let said = answer_envelope(&answer.stdout, &answer.stderr);
        let code = said
            .as_ref()
            .and_then(|said| said.pointer("/error/code"))
            .and_then(Value::as_str)
            .map(str::to_string);
        // Anything but a key that was never sent is not tried again.
        if never_sent(&answer) {
            Submitted::Refused {
                reason: if self.note_window(&answer) {
                    walk_words::WINDOW_LOST
                } else {
                    SUBMIT_REFUSED
                },
                code,
            }
        } else {
            Submitted::Unverified
        }
    }

    fn asks_ahead_of_the_press(&self) -> bool {
        // A phone asks on the screen its press settled on (t-6385); a page
        // that answers before it settles asks on the page its press left
        // (t-9712) — a question begun before either press is about a screen
        // the press is about to change.
        match self.aim {
            Aim::Phone { .. } => false,
            Aim::Pane { .. } => !self.previewing,
            Aim::App { .. } => true,
        }
    }

    fn reached(&mut self) -> Option<bool> {
        let seen = self.until_seen();
        match seen {
            Some(true) if self.until_stood => return None,
            Some(false) => self.until_stood = false,
            _ => {}
        }
        seen
    }

    fn left_ms(&mut self) -> u64 {
        if crate::computer_use::caller_disconnected() {
            return 0;
        }
        let spent = self
            .spent_ms
            .saturating_add(u64::try_from(self.began.elapsed().as_millis()).unwrap_or(u64::MAX));
        let local_left = self.deadline_ms.saturating_sub(spent);
        crate::computer_use::remaining_request_ms()
            .map_or(local_left, |scope_left| local_left.min(scope_left))
    }

    /// A wait ends the moment the call has nothing left — the caller went away
    /// or the deadline came — or a stop stands: a person's, their chord
    /// included, or an agent's.
    fn pause(&mut self, wait: Duration) -> bool {
        hold(
            wait,
            || self.left_ms() > 0 && crate::computer_use::guard::observe_stop().is_none(),
            std::thread::sleep,
        )
    }

    fn save(&mut self) -> Option<Saved> {
        let snapshots = self.snapshots.as_mut()?;
        let name = format!(
            "{FORK_SNAPSHOT_PREFIX}{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        match snapshots.save(&name) {
            Ok(took_ms) => Some(Saved { name, took_ms }),
            Err(why) => {
                eprintln!("walk: the device was not saved for a fork: {why}");
                None
            }
        }
    }

    fn restore(&mut self, saved: &Saved) -> bool {
        let Some(snapshots) = self.snapshots.as_mut() else {
            return false;
        };
        match snapshots.load(&saved.name) {
            Ok(_) => true,
            Err(why) => {
                eprintln!("walk: the device was not put back after a fork: {why}");
                false
            }
        }
    }

    fn forget(&mut self, saved: &Saved) {
        if let Some(snapshots) = self.snapshots.as_mut() {
            snapshots.delete(&saved.name);
        }
    }
}

#[cfg(test)]
mod tests;
