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
//!   at that app's tree; a pane walk names one pane. A press that carries the
//!   screen somewhere else shows up as a screen that changed, which the walk
//!   reads, and never as a second surface quietly joining the walk.
//! - It verifies with the caller's words, never its own. [`Aim::reached`]
//!   asks the check verb for a piece of text the CALLER wrote down before the
//!   walk started; no screen's text is compiled in here, and the judgment's
//!   own `done` is recorded as the weaker end that it is.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zerocode_core::agent_browser::{
    BROWSER_SETTLE_KEY, BROWSER_SETTLE_LATER_FLAG, TYPE_VALUE_FLAG, WORKSPACE_LOOK_UNANSWERED,
    settle_said_ready, settle_unheard,
};
use zerocode_core::computer_recipe::{RecipeTool, recipe_line_holds_ms};
use zerocode_core::computer_use::{
    DOOR_UNREACHED, EMULATOR_PREVIEW_FLAG, EmulatorPlatform, FLOW_BASELINE_PROBE_MS, WALK_WAIT_MS,
    walk_words,
};
use zerocode_core::computer_use_protocol::error_code;
use zerocode_core::computer_use_protocol::marks::{ITEMS_KEY, LOOK_ID_KEY};
use zerocode_core::screen_action::{Navigation, snapshot};
use zerocode_core::type_value::{FieldLook, ValueInput};
use zerocode_hookd::TeamAnswer;

use super::value::{ValueWriter, Values, held, window_values};
use super::{
    Missed, NO_FIELD, NO_TYPING, PRESS_REFUSED, Saved, Screen, Seen, Settled, Snapshot, Surface,
    TYPE_REFUSED, Typed, ValueSource, World,
};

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
            // element, and the door refuses a press that names one again.
            Self::App { .. } => vec![
                "click".to_string(),
                "--mark".to_string(),
                mark.to_string(),
                "--look".to_string(),
                look.to_string(),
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
            Self::Pane { label } => vec!["find".to_string(), label.clone(), until.to_string()],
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
    /// The look a reach check took after a press whose screen settled, kept
    /// for the step that looks next: the screen is still, so one tree read
    /// serves both (t-6385).
    kept: Option<(Screen, String)>,
    /// The screen the last look handed the walk — the fields an entry types
    /// into are that look's, by its own numbers and its own selectors.
    seen: Option<Screen>,
    /// Who writes a value a field needs (t-6720): the value seat's writer,
    /// handed in by the caller that holds the login. `None`, the world
    /// types nothing and no question offers an entry.
    writer: Option<Box<dyn ValueWriter>>,
    /// Values written before, for a retry or a replay to type again.
    values: Arc<Mutex<Values>>,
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
}

impl<'a, Road> GoalWorld<'a, Road> {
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
            kept: None,
            seen: None,
            writer: None,
            values: window_values(),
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
        }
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
        if !self.drive || self.drive_activated {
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

    fn note_background(&mut self, answer: Option<&Value>) {
        if self.background && !self.may_borrow_desktop {
            self.background_interrupted |= answer
                .and_then(|answer| answer.pointer("/action/background/foregroundUnchanged"))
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
        let said = answer_value(&answer);
        self.note_background(said.as_ref());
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
        if let Some((screen, look)) = self.kept.take() {
            self.look = look;
            self.seen = self.remember_fields(&screen);
            return Some(screen);
        }
        self.seen = None;
        let (said, mut screen, look) = loop {
            let mut argv = self.aim.look_argv();
            self.background_argv(&mut argv);
            if self.pixels {
                argv.push("--ocr".into());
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
                self.missed = Some(missed);
                return None;
            };
            self.pixels |= said.pointer("/marks/perception").and_then(Value::as_str)
                == Some("accessibility+ocr");
            // A CLI answer is `{ ok, result }` when it went through the door's
            // envelope and the bare answer when it did not; both are read here so
            // the walk is not one envelope's prisoner.
            let Some((screen, look)) = screen_of(&self.aim, &said) else {
                let missed = unnumbered(&said);
                if self.drive
                    && !self.pixels
                    && matches!(self.aim, Aim::App { .. })
                    && missed.reason == walk_words::EMPTY_TREE
                {
                    self.pixels = true;
                    continue;
                }
                self.missed = Some(missed);
                return None;
            };
            break (said, screen, look);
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
            self.background_argv(&mut argv);
            let answer = read_unjudged(self.road, self.aim.tool(), &argv);
            screen.shows = answer_value(&answer)
                .and_then(|read| Some(shows_of(read.get("text")?.as_str()?)))
                .unwrap_or_default();
        }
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
        if self.pixels && self.pixel_baseline.is_none() {
            self.pixel_baseline = Some(self.reached());
        }
        Some(screen)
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
        if action != Navigation::Wait {
            self.note_background(answer_value(&answer).as_ref());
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

    /// A surface whose last look read an ordinary field, with a configured
    /// writer. A surface with no eligible field never touches the key store.
    fn types(&self) -> bool {
        !matches!(self.aim, Aim::Phone { .. })
            && self.seen.as_ref().is_some_and(|seen| {
                seen.items
                    .iter()
                    .filter_map(|item| item.get("mark").and_then(Value::as_u64))
                    .filter_map(|mark| usize::try_from(mark).ok())
                    .any(|mark| zerocode_core::screen_action::typeable(&seen.snapshot.fields, mark))
            })
            && self.writer.as_ref().is_some_and(|writer| writer.ready())
    }

    fn type_into(&mut self, mark: usize, goal: &str) -> Typed {
        if self.background_interrupted {
            return Typed::Refused(TYPE_REFUSED.to_string());
        }
        if matches!(self.aim, Aim::Phone { .. }) {
            return Typed::Refused(NO_TYPING.to_string());
        }
        let Some(entry) = self.seen.as_ref().and_then(|seen| Entry::read(seen, mark)) else {
            return Typed::Refused(NO_FIELD.to_string());
        };
        let target_field_non_secret = self.seen.as_ref().is_some_and(|seen| {
            seen.snapshot
                .fields
                .iter()
                .find(|field| field.get("mark").and_then(Value::as_u64) == u64::try_from(mark).ok())
                .and_then(|field| field.get("secret"))
                .and_then(Value::as_bool)
                == Some(false)
        });
        let mut target_item = self.seen.as_ref().and_then(|seen| {
            seen.items
                .iter()
                .find(|item| item.get("mark").and_then(Value::as_u64) == u64::try_from(mark).ok())
                .cloned()
        });
        if let Some(Value::Object(map)) = target_item.as_mut() {
            if !map.contains_key("placeholder") && !entry.placeholder.is_empty() {
                map.insert(
                    "placeholder".into(),
                    Value::String(entry.placeholder.clone()),
                );
            }
            if !map.contains_key("label") && !entry.label.is_empty() {
                map.insert("label".into(), Value::String(entry.label.clone()));
            }
            if !map.contains_key("secret") {
                map.insert("secret".into(), Value::Bool(!target_field_non_secret));
            }
        }
        // The wall a value is written within: its road's own, never more
        // than the call has left.
        let left = Duration::from_millis(self.left_ms());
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
        let (value, source) = if let Some(value) = remembered {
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
        };
        // The field is pressed by its pinned number first — the pin and the
        // look's age stand in front of an entry as they stand in front of a
        // press — and typed at once, by the look's own selector for it: a
        // press that settles before it answers, since the typing follows it.
        let chars = value.chars().count();
        let written = value.clone();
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
        let answer = (self.road)(tool, &argv, &logged);
        self.note_background(answer_value(&answer).as_ref());
        if answer.exit_code != 0 {
            return Typed::Refused(TYPE_REFUSED.to_string());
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
        if matches!(self.aim, Aim::App { .. })
            && written != entry.now
            && target_field_non_secret
            && let Some(said) = answer_value(&answer).as_ref()
            && self.verified_autosubmit_window(said).is_some()
            && target_item
                .as_ref()
                .is_some_and(|item| is_safe_search_autosubmit(item, goal, &written))
        {
            let mut submit = vec![
                "press-key".into(),
                "--mark".into(),
                mark.to_string(),
                "--look".into(),
                self.look.clone(),
                "--key".into(),
                "Return".into(),
                "--expected-sha256".into(),
                expected_sha256_hex(&written),
                NO_PICTURE_FLAG.into(),
                JSON_FLAG.into(),
            ];
            self.background_argv(&mut submit);
            self.drive_argv(&mut submit, false);
            self.workspace_argv(RecipeTool::Computer, &mut submit);
            let logged = crate::run_evidence::redacted(RecipeTool::Computer.as_str(), &submit);
            let holds = recipe_line_holds_ms(RecipeTool::Computer, &submit);
            let left = self.left_ms();
            if left == 0 || left < holds {
                return Typed::Unverified { source, chars };
            }
            let submit_answer = (self.road)(RecipeTool::Computer, &submit, &logged);
            let submit_said = answer_value(&submit_answer);
            self.note_background(submit_said.as_ref());
            if self.background_interrupted || submit_answer.exit_code != 0 || submit_said.is_none()
            {
                return Typed::Unverified { source, chars };
            }
        }
        Typed::Entered { source, chars }
    }

    fn verified_autosubmit_window(&self, said: &Value) -> Option<u64> {
        if self.look.trim().is_empty() {
            return None;
        }
        let observed_window_id = self
            .scroll_window
            .map(|(id, _, _)| id)
            .filter(|&id| id > 0)?;
        let mut saw_result_window = false;
        for ptr in [
            "/action/targetWindowId",
            "/action/actedWindow/id",
            "/snapshot/window/id",
        ] {
            if let Some(val) = said.pointer(ptr) {
                if val.is_null() {
                    continue;
                }
                let wid = val.as_u64().filter(|&id| id > 0)?;
                if wid != observed_window_id {
                    return None;
                }
                saw_result_window = true;
            }
        }
        if !saw_result_window {
            return None;
        }
        let ver = said.pointer("/action/verification")?;
        if ver.get("state").and_then(Value::as_str) != Some("verified") {
            return None;
        }
        Some(observed_window_id)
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
        let mut argv = self.aim.reached_argv(&until);
        self.background_argv(&mut argv);
        self.workspace_argv(self.aim.tool(), &mut argv);
        if self.pixels && matches!(self.aim, Aim::App { .. }) {
            argv.extend(["--ocr".into(), JSON_FLAG.into()]);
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

fn expected_sha256_hex(value: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(value.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Whether a desktop `set-value` into `item` can safely chain a guarded
/// `Return` press in the same walk step to submit an explicit search request.
fn is_safe_search_autosubmit(item: &Value, goal: &str, written: &str) -> bool {
    if written.trim().is_empty()
        || written.contains('\n')
        || written.contains('\r')
        || written.chars().any(char::is_control)
    {
        return false;
    }
    if item.get("secret").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    let str_field = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default();
    let role = str_field("role");
    let subrole = str_field("subrole");
    let label = str_field("label");
    let placeholder = str_field("placeholder");
    let description = str_field("description");
    let has_confirm_word =
        |text: &str| zerocode_core::computer_use::confirm_kind_of(text).is_some();
    if [goal, label, placeholder, description]
        .iter()
        .any(|text| has_confirm_word(text))
    {
        return false;
    }
    let field_looks_secret = [role, subrole, label, placeholder, description]
        .iter()
        .any(|text| zerocode_core::computer_use_protocol::render::looks_like_secure_text(text));
    if field_looks_secret {
        return false;
    }
    if !is_explicit_search_submit_goal(goal) {
        return false;
    }
    let canon_role = zerocode_core::computer_use_protocol::render::canonical_role(role);
    let canon_subrole = zerocode_core::computer_use_protocol::render::canonical_role(subrole);
    if canon_role == "axsearchfield"
        || matches!(
            role.trim().to_ascii_lowercase().as_str(),
            "searchbox" | "search"
        )
        || canon_subrole == "axsearchfield"
        || matches!(
            subrole.trim().to_ascii_lowercase().as_str(),
            "searchbox" | "search"
        )
    {
        return true;
    }
    let is_text_field = canon_role == "axtextfield" || role.trim().eq_ignore_ascii_case("textbox");
    let has_ascii_word = |text: &str, words: &[&str]| {
        text.to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|tok| words.contains(&tok))
    };
    let field_is_search = [label, placeholder, description]
        .iter()
        .any(|text| text.contains("검색") || has_ascii_word(text, &["search"]));
    is_text_field && field_is_search
}

fn has_english_search_intent(tokens: &[&str]) -> bool {
    let Some(first) = tokens.first().copied() else {
        return false;
    };
    let rest = &tokens[1..];
    let non_query_head = |word: &str| {
        matches!(
            word,
            "out"
                | "if"
                | "whether"
                | "the"
                | "a"
                | "an"
                | "my"
                | "your"
                | "this"
                | "that"
                | "box"
                | "bar"
                | "field"
                | "input"
                | "page"
                | "tab"
                | "button"
                | "form"
                | "results"
                | "window"
                | "menu"
                | "link"
                | "icon"
                | "draft"
        )
    };
    if first == "search" && rest.first().is_none_or(|w| !non_query_head(w)) {
        return true;
    }
    first == "find"
        && rest
            .first()
            .copied()
            .is_some_and(|next| !non_query_head(next))
}

/// Narrow positive search action grammar: only explicit unambiguous search
/// submission requests match, rejecting questions, negations, input-only/draft
/// requests, and substring accidents (`'찾'`, `'검색창'`, `'find'`).
fn is_explicit_search_submit_goal(goal: &str) -> bool {
    let trimmed = goal.trim();
    if trimmed.is_empty() || trimmed.contains('?') {
        return false;
    }
    let normalized: String = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    let stripped = normalized.trim_end_matches(['.', '!', '。']).trim();
    if stripped.is_empty() {
        return false;
    }
    let lower = stripped.to_ascii_lowercase();
    let en_tokens: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '\'' && c != '’')
        .filter(|t| !t.is_empty())
        .collect();
    if en_tokens.iter().any(|tok| {
        matches!(
            *tok,
            "not"
                | "don't"
                | "don’t"
                | "never"
                | "without"
                | "skip"
                | "no"
                | "only"
                | "just"
                | "draft"
                | "maybe"
                | "perhaps"
                | "whether"
                | "fill"
                | "type"
                | "focus"
        )
    }) || lower.contains("or not")
    {
        return false;
    }
    const KO_BLOCKS: &[&str] = &[
        "하지 마",
        "하지마",
        "치지 마",
        "치지마",
        "누르지",
        "보내지",
        "말고",
        "않고",
        "없이",
        "안 함",
        "안함",
        "금지",
        "초안",
        "임시",
        "할까",
        "말지",
        "인지",
        "혹시",
        "아마",
        "입력",
        "작성",
        "기입",
        "적기",
        "적어",
        "채우",
    ];
    if KO_BLOCKS.iter().any(|marker| stripped.contains(marker))
        || stripped.split_whitespace().any(|tok| {
            matches!(tok, "검색만" | "검색어만" | "텍스트만" | "내용만") || tok.ends_with("기만")
        })
    {
        return false;
    }
    if has_english_search_intent(&en_tokens) {
        return true;
    }
    const KO_SEARCH_ENDINGS: &[&str] = &[
        "검색",
        "검색해",
        "검색해줘",
        "검색해 줘",
        "검색해주세요",
        "검색해 주세요",
        "검색해요",
        "검색하세요",
        "검색하기",
        "검색하자",
        "검색함",
        "검색 실행",
        "검색 제출",
        "찾기",
        "찾아줘",
        "찾아 줘",
        "찾아주세요",
        "찾아 주세요",
        "찾아봐",
        "찾아봐줘",
    ];
    KO_SEARCH_ENDINGS.iter().any(|ending| {
        stripped == *ending
            || stripped
                .strip_suffix(ending)
                .is_some_and(|prefix| prefix.ends_with(' '))
    })
}

#[cfg(test)]
mod tests;
