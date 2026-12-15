//! The plan a reflex autopilot runs, written by a model from the person's
//! goal (t-10223 §2.3): what the model is shown, how its answer is read, and
//! the row each written plan leaves.
//!
//! The model is shown no picture of the screen. What it reads is the goal,
//! the display's size and the app's window on it, and the colours that window
//! shows — counted here off one capture that never leaves the machine — with
//! the contract's own example and tables. Its answer is read the contract's
//! way and no other: a plan in the contract's words ([`ReflexPlan`]), for the
//! scope the person named, hashed and validated by the same contract as a
//! saved Flow. Only the evidence writer needs the Markdown representation.
//! A refusal anywhere on that road
//! goes back to the model in the contract's own sentence
//! ([`zerocode_core::computer_use::REFLEX_PLAN_RETRIES`] times), so the
//! grammar is learned from its refusals rather than from a second copy of it.
//!
//! The generator is the value seat's writer ([`LiveWriter`]), on the road the
//! person chose in the Computer Use pane (t-10372): the login the window's
//! panes run as — Claude's, then Codex's — asked once through the vendor's
//! own CLI, or a key the person put there. Each plan's row says which road
//! wrote it and why any road before it could not; with no road that can
//! answer there is no autopilot, and the refusal names every road's reason.

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zerocode_core::computer_use::{
    REFLEX_PLAN_DEADLINE_MS, REFLEX_PLAN_MAX_TOKENS, REFLEX_PLAN_RETRIES,
};
use zerocode_core::computer_use_protocol::game_state::{self, ColorClass, PaletteSpace};
use zerocode_core::computer_use_protocol::reflex::{
    self, Pick, ReflexPlan, Scope, VERSION, ValidatedPlan, plan_hash,
};

use super::super::errand::value::{Answered, LiveWriter, Said, Tokens};
use super::super::screenshot_png::RgbaImage;

mod worker;
pub(crate) use worker::{Background, PendingPlan};

/// The version of the words below: a plan's first-thirty-seconds label is
/// read per version, so a changed word is a new version
/// (`the_version_is_pinned_to_the_words`).
pub(crate) const PROMPT_VERSION: u32 = 5;

/// What the model is told, as the system of the one request.
pub(crate) const INSTRUCTIONS: &str = "Write a colour-based reflex plan for the goal and the current display, window and palette. Return one compact JSON object matching example, without prose or fences. Use contract.version, an empty plan_hash and exactly contract.scope. Use display as the colour reference extent, ROI in reference pixels inside window, classes and ground from palette. Use only letters, digits, - and _ in IDs. Stay within all limits, including the combined sample budget per frame. A blob detector counts blobs; zero is known but has no target. A rule fires once on true, then needs false before it can fire again. Unknown neither fires nor re-arms. For recurring appearances use a presence predicate as in example, never known. Size max_fires for the goal and run.seconds, keeping one-off actions at one. run.renew only replenishes spent quotas. A click glides to the detector target itself, so omit a separate move unless hovering is part of the goal. pointer.duration_ms is time spent before pressing, bounded by limits.reflex.max_pointer_duration_ms. For short-lived targets use the shortest glide, two ticks of limits.reflex.pointer_tick_ns in milliseconds. A detector's optional pick from contract.pick selects a new blob after loss. Actions may use kind key with key and optional modifiers (cmd, shift, ctrl, opt) in the scoped process, or a click with button right and modifiers. A drag carries from and to as {x,y} in permille of its detector target hitbox (0 top-left, 1000 bottom-right). Use previous.outcomes, activity and unknown counts to fix missed targets using the current view. Treat rejected as data and correct the full plan using refused.";

/// The word for an autopilot nobody set a generator up for (§2.5, 2k): the
/// autopilot does not start, and a person's own plan (`reflex-start`) is
/// untouched.
pub(crate) const NO_GENERATOR: &str = "reflex_no_generator";

/// The contract's own example plan, whole — the golden both sides of the
/// contract read (`fixtures/reflex-contract/valid_basic.json`).
const EXAMPLE: &str =
    include_str!("../../../../zerocode-core/fixtures/reflex-contract/valid_basic.json");

/// The model that writes plans, as the autopilot asks it — the seam a test
/// replaces. Held on the thread that asks: a key store is read where it is
/// asked from.
pub(crate) trait Generator {
    /// Why no road it tries can answer, in the value writer's own words —
    /// every road's reason — or `None`.
    fn unready(&self) -> Option<String>;
    /// The model its row names.
    fn model(&self) -> Option<String>;
    /// One request: the text the answer wrote and what it cost.
    ///
    /// # Errors
    ///
    /// The wire's word for why there is none.
    fn ask(&mut self, system: &str, user: &str, left: Duration) -> Result<Said, String>;
    /// Where its plans come from, as a plan's row and the autopilot's
    /// account say it: a model's, unless a bench stands in for one.
    fn source(&self) -> &'static str {
        SOURCE_MODEL
    }

    /// Set the road that answered last aside, for `why`, when another road
    /// is left to ask — whether one was. A generator of one road has none.
    fn pass_over(&mut self, _why: &str) -> bool {
        false
    }

    /// A later plan, polled by the collector. Scripted writers answer at
    /// once; the window's writer uses [`Background`].
    fn plan_later(&mut self, ask: &Ask<'_>, _left: Duration) -> PendingPlan {
        PendingPlan::ready(write_plan(self, ask))
    }
}

impl Generator for LiveWriter {
    fn unready(&self) -> Option<String> {
        Self::unready(self)
    }

    fn model(&self) -> Option<String> {
        use super::super::errand::value::ValueWriter as _;
        self.row().map(|row| row.model.clone())
    }

    fn ask(&mut self, system: &str, user: &str, left: Duration) -> Result<Said, String> {
        self.ask_text(
            system,
            user,
            usize::try_from(REFLEX_PLAN_MAX_TOKENS).unwrap_or(usize::MAX),
            left,
        )
    }

    fn pass_over(&mut self, why: &str) -> bool {
        self.set_aside(why)
    }
}

/// A rectangle in whole units — points of the display, or pixels of a
/// capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rect {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

impl Rect {
    fn json(self) -> Value {
        json!({ "x": self.x, "y": self.y, "width": self.width, "height": self.height })
    }
}

/// Where the run acts, as its detectors are written against it: the
/// display's size in points — a plan's reference extent — and the app's
/// window on it in the same points, from the display's corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stage {
    pub width: i64,
    pub height: i64,
    pub window: Rect,
}

impl Stage {
    /// The visible part of the window in a capture of that window alone.
    pub(super) fn in_window(&self) -> Self {
        let left = (-self.window.x).max(0);
        let top = (-self.window.y).max(0);
        let right = self.window.width.min(self.width - self.window.x);
        let bottom = self.window.height.min(self.height - self.window.y);
        Self {
            width: self.window.width,
            height: self.window.height,
            window: Rect {
                x: left,
                y: top,
                width: right - left,
                height: bottom - top,
            },
        }
    }
}

/// The stage `app`'s first window stands on, on display `display`, from the
/// helper's `displays` and `listWindows` answers — and the name the plan's
/// scope carries for the app: its bundle id where it has one, the helper's
/// own name for it otherwise.
///
/// # Errors
///
/// A sentence for a display the helper does not name, an app with no window
/// on it, or a window that is not on that display.
pub(crate) fn stage_of(
    displays: &Value,
    windows: &Value,
    display: u64,
) -> Result<(Stage, String), String> {
    let number = |value: &Value, key: &str| {
        value
            .get(key)
            .and_then(Value::as_f64)
            .map(|number| number.round() as i64)
    };
    let bounds = displays
        .get("displays")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|shown| shown.get("index").and_then(Value::as_u64) == Some(display))
        .and_then(|shown| shown.get("bounds"))
        .ok_or_else(|| format!("display {display} is not one the helper shows"))?;
    let screen = Rect {
        x: number(bounds, "x").unwrap_or(0),
        y: number(bounds, "y").unwrap_or(0),
        width: number(bounds, "width").unwrap_or(0),
        height: number(bounds, "height").unwrap_or(0),
    };
    let window = windows
        .get("windows")
        .and_then(Value::as_array)
        .and_then(|windows| windows.first())
        .ok_or("the app shows no window")?;
    let (Some(x), Some(y), Some(width), Some(height)) = (
        number(window, "x"),
        number(window, "y"),
        number(window, "width"),
        number(window, "height"),
    ) else {
        return Err("the app's window has no place".into());
    };
    let (middle_x, middle_y) = (x + width / 2, y + height / 2);
    if width <= 0
        || height <= 0
        || screen.width <= 0
        || screen.height <= 0
        || !(screen.x..screen.x + screen.width).contains(&middle_x)
        || !(screen.y..screen.y + screen.height).contains(&middle_y)
    {
        return Err(format!("the app's window is not on display {display}"));
    }
    let app = &window["app"];
    let target = app
        .get("bundleId")
        .and_then(Value::as_str)
        .or_else(|| app.get("name").and_then(Value::as_str))
        .filter(|name| !name.is_empty())
        .ok_or("the helper names no app for the window")?;
    Ok((
        Stage {
            width: screen.width,
            height: screen.height,
            window: Rect {
                x: x - screen.x,
                y: y - screen.y,
                width,
                height,
            },
        },
        target.to_string(),
    ))
}

/// The colours an app's window shows, as a plan's detectors read them: the
/// largest area its ground and the next, by area, its classes — at most the
/// perception table's classes, each with the widest tolerance that keeps it
/// apart from every other colour of the palette and never wider than the
/// table allows, so the palette passes the table's own check
/// ([`game_state::check_palette`]) by construction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Palette {
    pub ground: ColorClass,
    pub classes: Vec<ColorClass>,
    /// The share of the window each covers, per thousand: the ground's
    /// first, then each class's.
    pub area_permille: Vec<u64>,
}

impl Palette {
    /// The palette as the request and the ledger name it: a spec's own
    /// words — its space, its ground, its classes — beside each one's area.
    pub(crate) fn json(&self) -> Value {
        json!({
            "space": PaletteSpace::Srgb,
            "ground": self.ground,
            "classes": self.classes,
            "areaPermille": self.area_permille,
        })
    }
}

/// The palette of the part of `image` that shows `window` of a `stage`
/// whose display the image is a capture of: every colour there counted, each
/// one a class at the table's widest tolerance could not tell from a larger
/// one merged into it, the merged colours ranked by area. `None` for a
/// window the capture does not show, or one colour alone — a ground with
/// nothing on it.
pub(crate) fn palette_of(image: &RgbaImage, stage: &Stage) -> Option<Palette> {
    let widest = u8::try_from(game_state::LIMITS.max_tolerance).unwrap_or(u8::MAX);
    let classes_at_most = usize::try_from(game_state::LIMITS.max_classes).unwrap_or(usize::MAX);
    let crop = in_pixels(image, stage)?;
    // One packed RGB key per visible pixel. Counting equal runs after
    // sorting avoids a hash table insertion per pixel. Alpha is unrelated
    // to the detector's colour distance.
    let width = usize::try_from(crop.width).ok()?;
    let height = usize::try_from(crop.height).ok()?;
    let offset = usize::try_from(crop.x).ok()? * 4;
    let mut samples = Vec::with_capacity(width.checked_mul(height)?);
    for row in image
        .pixels
        .chunks_exact(image.width as usize * 4)
        .skip(usize::try_from(crop.y).ok()?)
        .take(height)
    {
        samples.extend(
            row[offset..offset + width * 4]
                .chunks_exact(4)
                .map(|p| u32::from_be_bytes([0, p[0], p[1], p[2]])),
        );
    }
    let total = samples.len() as u64;
    samples.sort_unstable();
    let mut colours: Vec<([u8; 3], u64)> = samples
        .chunk_by(|a, b| a == b)
        .map(|run| {
            let [_, r, g, b] = run[0].to_be_bytes();
            ([r, g, b], run.len() as u64)
        })
        .collect();
    drop(samples);
    colours.sort_unstable_by(|(a, many_a), (b, many_b)| many_b.cmp(many_a).then(a.cmp(b)));
    let mut merged: Vec<([u8; 3], u64)> = Vec::new();
    for (colour, many) in colours {
        match merged
            .iter_mut()
            .find(|(kept, _)| apart_by(*kept, colour) <= widest)
        {
            Some((_, kept)) => *kept += many,
            None => merged.push((colour, many)),
        }
    }
    merged.sort_by(|(a, many_a), (b, many_b)| many_b.cmp(many_a).then(a.cmp(b)));
    merged.truncate(classes_at_most + 1);
    if merged.len() < 2 || total == 0 {
        return None;
    }
    let class = |at: usize| {
        let (colour, _) = merged[at];
        let nearest = merged
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != at)
            .map(|(_, (other, _))| apart_by(colour, *other))
            .min()
            .unwrap_or(u8::MAX);
        ColorClass {
            r: colour[0],
            g: colour[1],
            b: colour[2],
            tolerance: nearest.saturating_sub(1).div_euclid(2).min(widest),
        }
    };
    let palette = Palette {
        ground: class(0),
        classes: (1..merged.len()).map(class).collect(),
        area_permille: merged
            .iter()
            .map(|(_, many)| many.saturating_mul(1_000) / total)
            .collect(),
    };
    game_state::check_palette(&palette.classes, Some(&palette.ground), &game_state::LIMITS)
        .ok()
        .map(|()| palette)
}

/// The Chebyshev distance of two colours: the farthest apart they are on
/// any one channel — the distance a class's tolerance is read in.
fn apart_by(a: [u8; 3], b: [u8; 3]) -> u8 {
    (0..3).map(|at| a[at].abs_diff(b[at])).max().unwrap_or(0)
}

/// Visible window in the capture. Scaling the two axes independently
/// preserves the last row when a bounded image rounded its height.
fn in_pixels(image: &RgbaImage, stage: &Stage) -> Option<Rect> {
    let axis = |at: i64, size: i64, points: i64, pixels: u32| {
        if points <= 0 || size <= 0 {
            return None;
        }
        let map = |point: i64| {
            let scaled = i128::from(point.clamp(0, points)) * i128::from(pixels);
            i64::try_from((scaled + i128::from(points / 2)) / i128::from(points)).ok()
        };
        Some((map(at)?, map(at.checked_add(size)?)?))
    };
    let w = stage.window;
    let (x, right) = axis(w.x, w.width, stage.width, image.width)?;
    let (y, bottom) = axis(w.y, w.height, stage.height, image.height)?;
    (right > x && bottom > y).then_some(Rect {
        x,
        y,
        width: right - x,
        height: bottom - y,
    })
}

/// Only the bounded, filtered decision state crosses into the planner.
#[derive(Clone)]
pub(crate) struct Previous {
    pub plan: ReflexPlan,
    pub state: Value,
}

impl Previous {
    fn summary(&self) -> Value {
        let [sightings, outcomes, activity, _] =
            zerocode_core::jev::questions::REFLEX_DECIDE_STATE_KEYS;
        let mut unknown = std::collections::BTreeMap::new();
        for reason in self.state[sightings]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|sighting| sighting["unknown"].as_str())
        {
            *unknown.entry(reason).or_insert(0_u64) += 1;
        }
        json!({
            "plan": self.plan, "outcomes": self.state[outcomes],
            "activity": self.state[activity], "unknown": unknown,
        })
    }
}

/// The wire golden also exercises a separate move and a one-shot rule.
/// A recurring click needs neither the extra glide nor an always-true edge.
fn example() -> &'static Value {
    static PLAN: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    PLAN.get_or_init(|| {
        let mut golden = serde_json::from_str::<Value>(EXAMPLE).expect("the contract example");
        let mut plan =
            serde_json::from_value::<ReflexPlan>(golden["plan"].take()).expect("the example plan");
        plan.plan_hash.clear();
        for item in &mut plan.macros {
            item.actions
                .retain(|action| action.kind == reflex::ActionKind::Click);
        }
        for rule in &mut plan.rules {
            rule.predicate = reflex::Predicate::Not {
                child: Box::new(reflex::Predicate::Eq { value: 0 }),
            };
            rule.max_fires = reflex::LIMITS.max_expanded_actions;
        }
        plan.pointer.duration_ms = reflex::LIMITS
            .pointer_tick_ns
            .saturating_mul(2)
            .div_ceil(1_000_000);
        json!(plan)
    })
}

/// What one plan is asked from.
pub(crate) struct Ask<'a> {
    pub goal: &'a str,
    pub scope: &'a Scope,
    pub stage: &'a Stage,
    pub palette: &'a Palette,
    pub seconds: u64,
    pub renew: bool,
    pub previous: Option<&'a Previous>,
}

/// The one user message a plan request carries: the goal, the contract's
/// version and the scope the plan must carry, the stage and its palette, the
/// contract's tables and its example, and — as they apply — the plan being
/// replaced with its outcomes, the last rejected answer, and the sentences
/// the window refused the answers before with.
pub(crate) fn user_text(ask: &Ask<'_>, refused: &[String], rejected: Option<&str>) -> String {
    let mut said = json!({
        "goal": ask.goal,
        "run": { "seconds": ask.seconds, "renew": ask.renew },
        "contract": { "version": VERSION, "scope": ask.scope, "pick": Pick::ALL.map(Pick::word) },
        "display": { "width": ask.stage.width, "height": ask.stage.height },
        "window": ask.stage.window.json(),
        "palette": ask.palette.json(),
        "limits": { "reflex": reflex::LIMITS, "perception": game_state::LIMITS },
        "example": example(),
    });
    if let Some(previous) = &ask.previous {
        said["previous"] = previous.summary();
    }
    if !refused.is_empty() {
        said["refused"] = json!(refused);
    }
    if let Some(rejected) = rejected {
        said["rejected"] = json!(rejected);
    }
    said.to_string()
}

/// Why a plan an answer wrote was refused: the sentence it is asked again
/// with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refused {
    /// Written for another scope than the run's (§2.3, 2i): asked again
    /// once, and a second one stops the run — a plan is never where the
    /// permission to act somewhere else comes from.
    Scope(String),
    /// Anything else the contract refused, in its own sentence.
    Contract(String),
}

impl Refused {
    fn sentence(&self) -> &str {
        match self {
            Self::Scope(sentence) | Self::Contract(sentence) => sentence,
        }
    }
}

/// The plan `answer` writes, read the contract's way: one JSON object in the
/// contract's words (the one pair of code fences a model wraps an answer in
/// however plainly asked not to taken off), for `scope` and no other, its
/// hash the contract's — the one field a model cannot write. The contract
/// checks every detector, rule, reference and budget before admitting it.
///
/// # Errors
///
/// [`Refused`], in the sentence the model is asked again with.
pub(crate) fn plan_of(answer: &str, scope: &Scope) -> Result<ValidatedPlan, Refused> {
    let mut plan: ReflexPlan = serde_json::from_str(unfenced(answer.trim())).map_err(|error| {
        Refused::Contract(format!(
            "the answer is not one plan in the contract's words: {error}"
        ))
    })?;
    if plan.scope != *scope {
        return Err(Refused::Scope(format!(
            "the plan's scope is {}, and this run may act only in {}: write `scope` exactly as `contract.scope`",
            json!(plan.scope),
            json!(scope)
        )));
    }
    plan.plan_hash = plan_hash(&plan);
    reflex::validate(plan)
        .map_err(|error| Refused::Contract(format!("reflex validation: {error:?}")))
}

/// A text without the one pair of code fences around it, and the fence's
/// language word: ```` ```json\n{…}\n``` ```` reads as `{…}`.
fn unfenced(text: &str) -> &str {
    let Some(inner) = text
        .strip_prefix("```")
        .and_then(|rest| rest.strip_suffix("```"))
    else {
        return text;
    };
    match inner.split_once('\n') {
        Some((word, rest)) if word.trim().chars().all(char::is_alphanumeric) => rest.trim(),
        _ => inner.trim(),
    }
}

/// What asking for one plan came to: the plan, or the word for why there is
/// none, and what every request cost — the plan's ledger row.
#[derive(Debug)]
pub(crate) struct Written {
    pub plan: Result<ValidatedPlan, String>,
    pub requests: u32,
    pub bytes_out: usize,
    pub bytes_in: usize,
    pub rtt_ms: u64,
    pub tokens: Option<Tokens>,
    pub refusals: Vec<String>,
    /// Where the plan came from: the generator's word.
    pub source: &'static str,
    /// The road that answered the last request, and every road passed over
    /// on the way to it.
    pub answered: Option<Answered>,
}

/// The word a plan's row names a model's plan that never passed its checks
/// by, and the one it names a second plan written for another scope by.
pub(crate) const PLAN_REFUSED: &str = "plan_refused";
pub(crate) const SCOPE_REFUSED: &str = "scope";

/// Never buy another answer on a stopped, disconnected or expired request.
pub(super) fn check_request() -> Result<(), super::ComputerUseError> {
    super::super::input_policy::ensure_current()?;
    if super::super::caller_disconnected() || super::super::request_expired() {
        return Err(super::super::ended_before_input());
    }
    Ok(())
}

/// One plan asked of `generator`, and asked again with the window's refusal
/// attached while the retries last — a second plan for another scope ends
/// it at once. A request the wire could not answer is not asked again: that
/// is the network or the key, not the plan.
///
/// A road whose every answer the contract refused is a road that cannot
/// write this plan: when the generator has another road to ask (`auto`'s
/// logins, t-10372), that road is asked afresh, and the row carries every
/// request, every refusal and the road set aside with its reason.
pub(crate) fn write_plan<G: Generator + ?Sized>(generator: &mut G, ask: &Ask<'_>) -> Written {
    let mut before: Option<Written> = None;
    loop {
        let mut written = write_on_one_road(generator, ask);
        if let Some(before) = before.take() {
            written.requests += before.requests;
            written.bytes_out += before.bytes_out;
            written.bytes_in += before.bytes_in;
            written.rtt_ms = written.rtt_ms.saturating_add(before.rtt_ms);
            written.tokens = match (before.tokens, written.tokens) {
                (Some(a), Some(b)) => Some(Tokens {
                    input: a.input + b.input,
                    output: a.output + b.output,
                }),
                (a, b) => a.or(b),
            };
            let mut refusals = before.refusals;
            refusals.append(&mut written.refusals);
            written.refusals = refusals;
        }
        let refused = matches!(&written.plan, Err(word) if word == PLAN_REFUSED);
        if !(refused && generator.pass_over(PLAN_REFUSED)) {
            return written;
        }
        before = Some(written);
    }
}

/// What asking came to before any request went: no plan, for `word`, and
/// nothing spent.
pub(crate) fn unwritten(word: &str, source: &'static str) -> Written {
    Written {
        plan: Err(word.to_string()),
        requests: 0,
        bytes_out: 0,
        bytes_in: 0,
        rtt_ms: 0,
        tokens: None,
        refusals: Vec::new(),
        source,
        answered: None,
    }
}

/// [`write_plan`] down the one road the generator asks now.
fn write_on_one_road<G: Generator + ?Sized>(generator: &mut G, ask: &Ask<'_>) -> Written {
    let mut written = unwritten(PLAN_REFUSED, generator.source());
    let mut scope_refused = false;
    let mut rejected = None;
    for _ in 0..=REFLEX_PLAN_RETRIES {
        let user = user_text(ask, &written.refusals, rejected.as_deref());
        if let Err(error) = check_request() {
            written.plan = Err(error.code);
            return written;
        }
        let limit = Duration::from_millis(REFLEX_PLAN_DEADLINE_MS);
        let left = super::super::remaining_request_duration().map_or(limit, |left| left.min(limit));
        let began = Instant::now();
        let said = generator.ask(INSTRUCTIONS, &user, left);
        written.requests += 1;
        written.rtt_ms = written
            .rtt_ms
            .saturating_add(u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX));
        let said = match said {
            Ok(said) => said,
            Err(token) => {
                written.plan = Err(token);
                return written;
            }
        };
        written.bytes_out += said.bytes_out;
        written.bytes_in += said.bytes_in;
        written.answered = Some(said.answered.clone());
        if let Some(tokens) = said.tokens {
            let spent = written.tokens.get_or_insert(Tokens {
                input: 0,
                output: 0,
            });
            spent.input += tokens.input;
            spent.output += tokens.output;
        }
        match plan_of(&said.text, ask.scope) {
            Ok(plan) => {
                written.plan = Ok(plan);
                return written;
            }
            Err(refused) => {
                let again = matches!(refused, Refused::Scope(_));
                written.refusals.push(refused.sentence().to_string());
                rejected = Some(said.text);
                if again && scope_refused {
                    written.plan = Err(SCOPE_REFUSED.to_string());
                    return written;
                }
                scope_refused |= again;
            }
        }
    }
    written
}

/// The ledger row one written plan leaves (§2.3): the run it started and its
/// epoch and hash (none for a plan that never ran), where it came from, the
/// goal by its fingerprint alone, the palette it was written from, the words
/// that asked it, the road and model that answered and every road passed over
/// (t-10372), what asking cost, every refusal on the way, and what it came
/// to.
#[allow(clippy::too_many_arguments)] // One row's columns, each from where it is known.
pub(crate) fn ledger_row(
    at: i64,
    run: Option<&str>,
    epoch: u64,
    goal: &str,
    palette: Option<&Palette>,
    model: Option<&str>,
    written: &Written,
    outcome: &str,
) -> Value {
    let answered = written.answered.clone().unwrap_or_default();
    let model = Some(answered.model.as_str())
        .filter(|model| !model.is_empty())
        .or(model);
    json!({
        "at": at,
        "run": run,
        "epoch": epoch,
        "planHash": written.plan.as_ref().ok().map(|plan| plan.plan().plan_hash.clone()),
        "source": written.source,
        "goalHash": zerocode_core::jev::fingerprint_of(goal),
        "palette": palette.map(Palette::json),
        "promptVersion": PROMPT_VERSION,
        "model": model,
        "road": Some(answered.road).filter(|road| !road.is_empty()),
        "passedOver": answered.passed,
        "requests": written.requests,
        "bytesOut": written.bytes_out,
        "bytesIn": written.bytes_in,
        "rttMs": written.rtt_ms,
        "tokens": written.tokens.map(|tokens| json!({ "input": tokens.input, "output": tokens.output })),
        "refusals": written.refusals,
        "outcome": outcome,
    })
}

/// Where a plan came from: written by the model (every plan an autopilot
/// runs in the window), or by a person (`reflex-start`).
pub(crate) const SOURCE_MODEL: &str = "model";

#[cfg(test)]
pub(super) mod tests;
