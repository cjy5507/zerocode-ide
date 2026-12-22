//! The eyes (docs/design/computer-use-full-operator.md §7.1): one look that
//! merges what the helper knows — the accessibility tree when an app is
//! named, the frame, the text the pixels carry with `--ocr` — and, with
//! `--diff`, what changed since the last look, as rectangles in screen
//! points. The last frames are kept here, one per viewer and place looked at
//! (an app's window, or a desktop display and region), a bounded table of
//! them, so a look at another app never counts as "what changed" in this one
//! — and an agent that names itself (`--viewer`) is never told "nothing
//! changed" against a frame another agent looked at.
//!
//! The look after an act is held to what the act did (t-15517): its picture
//! is taken after the act, its diff counts from the last look before the act
//! whatever was looked at in between, and a change the look's shrunk picture
//! averages under the drift is found where the eye saw the display repaint.
//! Every look leaves its numbers — never its picture or text — in the
//! session's `looks.jsonl`, so a wrong "nothing changed" can be counted.

use std::cell::RefCell;
use std::io::Write as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value};
use zerocode_core::computer_use::{
    OBSERVE_DIFF_CELL, OBSERVE_DIFF_PIXEL_DELTA, OBSERVE_DIFF_RECTS, OBSERVE_FRAMES_MAX,
};
use zerocode_core::computer_use_protocol::error_code;
use zerocode_core::computer_use_protocol::eye::{Changes, SEQ_KEY, STREAM_ID_KEY};
use zerocode_core::computer_use_protocol::frame::ShotFrame;
use zerocode_core::computer_use_protocol::marks::ELEMENT_FRAMES_KEY;
use zerocode_core::computer_use_protocol::render::Rect;

use super::ComputerUseError;
use super::compare::{Diff, changed_regions, decode_png, diff};
use super::screenshot_png::RgbaImage;
use crate::emulator::checks::COUNT_KEY;

/// The file beside the session's steps that holds one line of numbers per
/// look.
pub const LOOKS_FILE: &str = "looks.jsonl";
/// The most a look's line in the session's `looks.jsonl` may weigh: its
/// numbers come to about 250 bytes (t-15517); a line past this is not
/// written.
pub(crate) const LOOK_LINE_MAX_BYTES: usize = 512;
/// The longest word a look's line keeps — which road the look took; every
/// other field is a number.
pub(crate) const LOOK_LINE_WORD_MAX: usize = 16;
/// How far a pixel of the look's picture must move, inside a place the eye
/// saw the display repaint after the act, to count: at all. The eye notes a
/// repaint only when its frame — the look's own size — is not the same to
/// the last bit, and places it where the window server says it drew, so
/// there a moved pixel is the change averaged down, not drift: a
/// 12 × 12-point box whose one-pixel border darkens by 11 moves the look's
/// pixels by at most 6 at 0.85 pixels a point (the built-in display's
/// look), under `OBSERVE_DIFF_PIXEL_DELTA` (t-15517).
pub(crate) const OBSERVE_REPAINTED_PIXEL_DELTA: u8 = 0;

/// The previous look's frame: its PNG and where it sat on the screen, so a
/// change can be placed there; how many acts the window had answered when it
/// was taken; and the last look before an act no diff has answered yet —
/// what the diff after that act counts from, whatever was looked at between.
#[derive(Clone)]
struct LastFrame {
    seq: u64,
    png: std::sync::Arc<Vec<u8>>,
    frame: ShotFrame,
    acts: u64,
    before_act: Option<Box<LastFrame>>,
}

impl LastFrame {
    /// What a diff of this place counts from: the last look before an act no
    /// diff has answered, else the last look.
    fn baseline(&self) -> &Self {
        self.before_act.as_deref().unwrap_or(self)
    }

    /// The look before the act to keep beside a newer look that answers no
    /// diff: the one already kept, or this look when an act came after it.
    fn before(self, acts: u64) -> Option<Box<Self>> {
        match self.before_act {
            Some(before) => Some(before),
            None if self.acts < acts => Some(Box::new(self)),
            None => None,
        }
    }
}

/// A bounded table kept per key, oldest key first, never more than its cap —
/// the last frames, one per place (`OBSERVE_FRAMES_MAX`), and the marked
/// looks' numbers, one per look (`MARK_LOOKS_KEPT`).
#[derive(Debug)]
pub(crate) struct Kept<T> {
    held: Vec<(String, T)>,
    cap: usize,
}

impl<T> Kept<T> {
    pub(crate) const fn new(cap: usize) -> Self {
        Self {
            held: Vec::new(),
            cap,
        }
    }

    /// What is kept for `key`, taken out.
    pub(super) fn take(&mut self, key: &str) -> Option<T> {
        let at = self.held.iter().position(|(held, _)| held == key)?;
        Some(self.held.remove(at).1)
    }

    pub(crate) fn get(&self, key: &str) -> Option<&T> {
        self.held
            .iter()
            .find(|(held, _)| held == key)
            .map(|(_, value)| value)
    }

    /// Oldest first.
    pub(super) fn iter(&self) -> impl DoubleEndedIterator<Item = &(String, T)> {
        self.held.iter()
    }

    /// Remember `value` for `key`, replacing that key's older one and
    /// forgetting the oldest key once the table is full.
    pub(crate) fn keep(&mut self, key: String, value: T) {
        self.held.retain(|(held, _)| held != &key);
        self.held.push((key, value));
        while self.held.len() > self.cap {
            self.held.remove(0);
        }
    }
}

const OBSERVE_SEQ_MAX: usize = 256;

enum CommitOutcome {
    Committed,
    Stale,
    BaselineMoved { latest: Option<LastFrame> },
}

struct FrameLedger {
    frames: Kept<LastFrame>,
    seqs: Kept<u64>,
}

impl FrameLedger {
    const fn new() -> Self {
        Self {
            frames: Kept::new(OBSERVE_FRAMES_MAX),
            seqs: Kept::new(OBSERVE_SEQ_MAX),
        }
    }

    fn peek_before(&self, key: &str, seq: u64) -> Option<LastFrame> {
        self.frames.get(key).filter(|held| held.seq < seq).cloned()
    }

    fn commit(
        &mut self,
        key: String,
        seq: u64,
        png: std::sync::Arc<Vec<u8>>,
        frame: ShotFrame,
        acts: u64,
        clear_before_act: bool,
    ) -> bool {
        matches!(
            self.commit_checked(key, seq, png, frame, acts, clear_before_act, None),
            CommitOutcome::Committed
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_checked(
        &mut self,
        key: String,
        seq: u64,
        png: std::sync::Arc<Vec<u8>>,
        frame: ShotFrame,
        acts: u64,
        clear_before_act: bool,
        expected_baseline_seq: Option<Option<u64>>,
    ) -> CommitOutcome {
        if self.seqs.get(&key).is_some_and(|&current| current >= seq) {
            return CommitOutcome::Stale;
        }
        let previous = self.frames.get(&key).cloned();
        let baseline_moved = expected_baseline_seq
            .is_some_and(|expected| previous.as_ref().map(|f| f.seq) != expected);
        let before_act = if clear_before_act {
            None
        } else {
            previous.clone().and_then(|held| held.before(acts))
        };
        self.seqs.keep(key.clone(), seq);
        self.frames.keep(
            key,
            LastFrame {
                seq,
                png,
                frame,
                acts,
                before_act,
            },
        );
        if baseline_moved {
            CommitOutcome::BaselineMoved { latest: previous }
        } else {
            CommitOutcome::Committed
        }
    }

    fn invalidate_if_not_older(&mut self, key: &str, seq: u64) -> bool {
        if self.seqs.get(key).is_some_and(|&current| current >= seq) {
            return false;
        }
        self.seqs.keep(key.to_owned(), seq);
        self.frames.take(key);
        true
    }
}

static LAST: Mutex<FrameLedger> = Mutex::new(FrameLedger::new());
static NEXT_LAST_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_seq() -> u64 {
    NEXT_LAST_SEQ.fetch_add(1, Ordering::Relaxed)
}

/// How a pane's newest look saw the screen, as the work screen panel tells it
/// (t-59372).
enum Seen {
    /// Its picture, kept.
    Picture(std::sync::Arc<[u8]>),
    /// The screen's structure alone: no picture was taken.
    Tree,
    /// A picture the window no longer keeps.
    Gone,
    /// A picture past the budget every provider holds a screenshot to — only
    /// a full-resolution shot gets there — which the window never kept
    /// (t-63505 ③).
    Oversize,
}

impl Seen {
    /// The picture a look saw, kept for the panel while it is within the
    /// screenshot budget.
    fn picture(png: &[u8]) -> Self {
        if png.len() > zerocode_core::computer_use_protocol::MAX_SCREENSHOT_PNG_BYTES {
            Self::Oversize
        } else {
            Self::Picture(png.into())
        }
    }
}

/// A pane's newest look, under the assignment the pane held when it looked.
struct OwnedLook {
    pane: String,
    scope: String,
    seq: u64,
    at: i64,
    seen: Seen,
}

/// The looks the work screen panel may show: each pane's newest, newest last,
/// numbered in the order they were taken.
struct Owned {
    looks: Vec<OwnedLook>,
    latest_source_seq: Kept<u64>,
    seq: u64,
}

/// How many panes' newest looks are kept; pictures are kept for the newest
/// `OBSERVE_FRAMES_MAX` of them.
const OWNED_PANES_MAX: usize = 64;

static OWNED: Mutex<Owned> = Mutex::new(Owned {
    looks: Vec::new(),
    latest_source_seq: Kept::new(OBSERVE_SEQ_MAX),
    seq: 0,
});

/// The work screen panel's door (t-59372): the newest look the pane `pane`
/// took under the assignment `scope` — its number, when, and its picture
/// while one is kept. Nothing when the pane's newest look is another
/// assignment's: an earlier look is never shown in a later one's place.
pub(crate) fn owned_look(pane: &str, scope: &str) -> Option<Value> {
    use base64::Engine as _;
    let (seq, at, perception, picture) = {
        let owned = OWNED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let look = owned
            .looks
            .iter()
            .find(|look| look.pane == pane && look.scope == scope)?;
        let (perception, picture) = match &look.seen {
            Seen::Picture(png) => ("screenshot", Some(png.clone())),
            Seen::Tree => ("accessibility", None),
            Seen::Gone => ("gone", None),
            Seen::Oversize => ("oversize", None),
        };
        (look.seq, look.at, perception, picture)
    };
    Some(serde_json::json!({
        "seq": seq,
        "at": at,
        "perception": perception,
        "png": picture.map(|png| base64::engine::general_purpose::STANDARD.encode(png)),
    }))
}

/// Keep a look as the newest of the pane this thread acts for, under the
/// assignment the pane holds, and tell the window its number. A look taken
/// for no pane, or for a pane whose assignment the window cannot tell, is
/// nobody's — and the pane's older look goes (t-63505 ④): it is no longer the
/// pane's newest, so it is never shown as that. The window is told it went
/// (t-62872), under its assignment and by a newer number the door has no
/// look for, so a panel still showing it asks, gets nothing and lets it go.
fn own(source_seq: u64, seen: impl FnOnce() -> Seen) {
    let Some(pane) = crate::run_evidence::actor_pane() else {
        return;
    };
    let Some(scope) = crate::run_evidence::actor().and_then(|actor| actor.scope) else {
        let gone = {
            let mut owned = OWNED
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let at = owned.looks.iter().position(|look| look.pane == pane);
            at.map(|at| {
                let look = owned.looks.remove(at);
                owned.seq += 1;
                (look.scope, owned.seq)
            })
        };
        if let (Some((scope, seq)), Some(notice)) = (gone, NOTICE.get()) {
            notice(&pane, &scope, seq);
        }
        return;
    };
    let owned_key = format!("{pane}\0{scope}");
    let seq = {
        let mut owned = OWNED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if owned
            .latest_source_seq
            .get(&owned_key)
            .is_some_and(|&latest| source_seq <= latest)
        {
            return;
        }
        let seen = seen();
        owned.latest_source_seq.keep(owned_key, source_seq);
        owned.seq += 1;
        let seq = owned.seq;
        owned.looks.retain(|look| look.pane != pane);
        owned.looks.push(OwnedLook {
            pane: pane.clone(),
            scope: scope.clone(),
            seq,
            at: crate::now_epoch_ms(),
            seen,
        });
        if owned.looks.len() > OWNED_PANES_MAX {
            owned.looks.remove(0);
        }
        for look in owned
            .looks
            .iter_mut()
            .rev()
            .filter(|look| matches!(look.seen, Seen::Picture(_)))
            .skip(OBSERVE_FRAMES_MAX)
        {
            look.seen = Seen::Gone;
        }
        seq
    };
    if let Some(notice) = NOTICE.get() {
        notice(&pane, &scope, seq);
    }
}

/// What tells the window a pane took a look: the pane, the assignment it
/// held and the look's number — never the picture.
pub(crate) type LookNotice = dyn Fn(&str, &str, u64) + Send + Sync;

static NOTICE: std::sync::OnceLock<Box<LookNotice>> = std::sync::OnceLock::new();

/// Install the window's notice, once.
pub(crate) fn install_notice(notice: Box<LookNotice>) {
    let _ = NOTICE.set(notice);
}

/// Which place a look is of: an app's window (by id, index or the front one)
/// or a desktop display and region — the key its last frame is kept under.
fn frame_key(params: &Map<String, Value>) -> String {
    let text = |key: &str| {
        params
            .get(key)
            .map(Value::to_string)
            .map(|raw| raw.trim_matches('"').to_string())
    };
    let place = if let Some(app) = text("app") {
        let window = if let Some(id) = text("windowId") {
            format!("id:{id}")
        } else if let Some(index) = text("windowIndex") {
            format!("index:{index}")
        } else {
            "front".to_string()
        };
        format!("app:{app}/window:{window}")
    } else {
        let display = text("display").unwrap_or_else(|| "main".to_string());
        let region = text("region").unwrap_or_else(|| "full".to_string());
        format!("desktop:{display}/region:{region}")
    };
    viewers(params, place)
}

/// A place as one viewer keeps it: each model's looks are its own.
fn viewers(params: &Map<String, Value>, place: String) -> String {
    match params.get("viewer").and_then(Value::as_str) {
        Some(viewer) => format!("viewer:{viewer}/{place}"),
        None => place,
    }
}

/// An app look's place by what the helper resolved — the app's bundle id
/// (its pid when it has none) and the window's id — so one window looked at
/// under its English name, its own-language name or its bundle id keeps one
/// last frame (t-37883: a mirrored phone's session named one window three
/// ways). `None` when the helper's answer names neither.
fn resolved_key(params: &Map<String, Value>, frame: &Value) -> Option<String> {
    let app = frame.pointer("/snapshot/app")?;
    let who = app
        .get("bundleId")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            app.get("pid")
                .and_then(Value::as_i64)
                .map(|pid| format!("pid:{pid}"))
        })?;
    let window = frame
        .pointer("/snapshot/window/id")
        .and_then(Value::as_i64)?;
    Some(viewers(params, format!("app:{who}/window:id:{window}")))
}

#[cfg(test)]
fn take_last(key: &str) -> Option<LastFrame> {
    LAST.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .frames
        .take(key)
}

fn peek_last_before(key: &str, seq: u64) -> Option<LastFrame> {
    LAST.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .peek_before(key, seq)
}

/// How many acts the window had answered when `key`'s last look was taken.
fn held_acts(key: &str) -> Option<u64> {
    LAST.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .frames
        .get(key)
        .map(|held| held.acts)
}

fn commit_last_checked(
    key: String,
    seq: u64,
    png: std::sync::Arc<Vec<u8>>,
    frame: ShotFrame,
    acts: u64,
    clear_before_act: bool,
    expected_baseline_seq: Option<Option<u64>>,
) -> CommitOutcome {
    LAST.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .commit_checked(
            key,
            seq,
            png,
            frame,
            acts,
            clear_before_act,
            expected_baseline_seq,
        )
}

fn commit_last(
    key: String,
    seq: u64,
    png: std::sync::Arc<Vec<u8>>,
    frame: ShotFrame,
    acts: u64,
    clear_before_act: bool,
) -> bool {
    LAST.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .commit(key, seq, png, frame, acts, clear_before_act)
}

fn invalidate_last_if_not_older(key: &str, seq: u64) -> bool {
    LAST.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .invalidate_if_not_older(key, seq)
}

/// How many acts the window has answered, and when the last one was — what
/// "an act since this look" is judged by (`guard::note_action`).
fn last_act() -> (u64, i64) {
    let report = super::guard::activity_report(None);
    (
        report["actions"].as_u64().unwrap_or(0),
        report["at"].as_i64().unwrap_or(0),
    )
}

/// Where a frame sits on the screen and how many pixels make a point: an
/// app's picture sits at its window, a desktop look says its own origin —
/// the one `ShotFrame` reading of an answer.
fn placement(answer: &Value) -> ShotFrame {
    ShotFrame::from_answer(answer).unwrap_or(ShotFrame::UNIT)
}

/// What changed between the last frame and this one, in screen points,
/// with the share of pixels that differ. `None` when there was no last frame.
pub(crate) fn changes(
    previous: Option<&[u8]>,
    current: &[u8],
    frame: ShotFrame,
) -> Option<(Vec<Value>, f64)> {
    let after = decode_png(current)?;
    let before = decode_png(previous?)?;
    Some(answered_diff(
        &diff(&before, &after, OBSERVE_DIFF_PIXEL_DELTA),
        frame,
    ))
}

/// A diff as a look answers it: the changed areas in screen points, and the
/// share of pixels that differ.
fn answered_diff(report: &Diff, frame: ShotFrame) -> (Vec<Value>, f64) {
    let total = (report.width as usize * report.height as usize).max(1);
    #[allow(clippy::cast_precision_loss)]
    let share = report.different as f64 / total as f64;
    let regions = changed_regions(report, OBSERVE_DIFF_CELL, OBSERVE_DIFF_RECTS)
        .into_iter()
        .map(|region| {
            let [x, y, width, height] = frame.rect_to_point([
                f64::from(region.x),
                f64::from(region.y),
                f64::from(region.width),
                f64::from(region.height),
            ]);
            serde_json::json!({ "x": x, "y": y, "width": width, "height": height })
        })
        .collect();
    (regions, share)
}

/// What changed where the eye saw the display repaint (`repainted`, screen
/// points): the look's pixels there that moved at all
/// (`OBSERVE_REPAINTED_PIXEL_DELTA`), answered like any diff — only those
/// pixels are compared. A repaint that came and went leaves the picture as
/// it was, and is not a change. `None` when the two pictures differ in size.
fn changes_where_repainted(
    before: &RgbaImage,
    after: &RgbaImage,
    frame: ShotFrame,
    repainted: &[Rect],
) -> Option<(Vec<Value>, f64)> {
    if (before.width, before.height) != (after.width, after.height) {
        return None;
    }
    let (width, height) = (after.width as usize, after.height as usize);
    let mut mask = vec![false; width * height];
    let mut different = 0;
    for rect in repainted {
        let [left, top] = frame.to_pixel([rect.x, rect.y]);
        let [right, bottom] = frame.to_pixel([rect.max_x(), rect.max_y()]);
        let within = |edge: f64, most: usize| (edge.max(0.0) as usize).min(most);
        let columns = within(left.floor(), width)..within(right.ceil(), width);
        for row in within(top.floor(), height)..within(bottom.ceil(), height) {
            let first = row * width + columns.start;
            for (at, moved) in (first..).zip(&mut mask[first..row * width + columns.end]) {
                let pixel = at * 4..at * 4 + 4;
                if !*moved
                    && before.pixels[pixel.clone()]
                        .iter()
                        .zip(&after.pixels[pixel])
                        .any(|(&was, &is)| was.abs_diff(is) > OBSERVE_REPAINTED_PIXEL_DELTA)
                {
                    *moved = true;
                    different += 1;
                }
            }
        }
    }
    let report = Diff {
        width: after.width,
        height: after.height,
        different,
        mask,
    };
    Some(answered_diff(&report, frame))
}

/// A desktop `screenshot` is a look too: its frame becomes the viewer's last
/// one at its place, so a later `--diff` says what changed since the caller
/// last saw the screen, whichever verb showed it — except that the first
/// diff after an act still counts from the last look before it. A
/// full-resolution shot is not the picture `observe` takes there, so it is
/// not the one to diff.
/// Keep a `screenshot` command's frame as the baseline for a following
/// `observe --diff` on the same place, using a sequence minted before capture.
pub fn remember_at(seq: u64, params: &Map<String, Value>, answer: &Value, png: Vec<u8>) {
    if params.contains_key("app") || params.get("fullRes").and_then(Value::as_bool) == Some(true) {
        own(seq, || Seen::picture(&png));
        return;
    }
    let key = frame_key(params);
    let (acts, _) = last_act();
    let png = std::sync::Arc::new(png);
    if commit_last(
        key,
        seq,
        std::sync::Arc::clone(&png),
        placement(answer),
        acts,
        false,
    ) {
        own(seq, || Seen::picture(&png));
    }
}

/// Keep a `screenshot` command's frame as the baseline for a following
/// `observe --diff` on the same place.
#[cfg_attr(not(test), allow(dead_code))]
pub fn remember(params: &Map<String, Value>, answer: &Value, png: Vec<u8>) {
    remember_at(next_seq(), params, answer, png);
}

thread_local! {
    /// The lines the looks on this thread left, until `observe` writes them.
    static LOOK_LINES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// How many looks this window has taken: a look's number in its line, so
/// two looks in one millisecond are two lines.
static LOOKS: AtomicU64 = AtomicU64::new(0);

/// The lines the looks on this thread left, taken out.
fn drain_looks() -> Vec<String> {
    LOOK_LINES.with(|lines| std::mem::take(&mut *lines.borrow_mut()))
}

/// Append the looks' lines to the session's `looks.jsonl` — once the window
/// has answered an act, so its session folder stands (the act's step made
/// it). Best effort: the lines are an observation, never a gate on the look.
fn write_looks(lines: &[String]) {
    if lines.is_empty() || last_act().0 == 0 {
        return;
    }
    let Some(dir) = super::evidence::session_dir(crate::now_epoch_ms()) else {
        return;
    };
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(LOOKS_FILE))
    else {
        return;
    };
    let _ = file.write_all(format!("{}\n", lines.join("\n")).as_bytes());
}

/// One look, through the helper.
pub fn observe(params: &Map<String, Value>) -> Result<Value, ComputerUseError> {
    let answer = observe_with(
        params,
        &super::eye::MEMORY,
        &mut super::call,
        &mut std::thread::sleep,
    );
    write_looks(&drain_looks());
    answer
}

/// One look, through `call` (the helper, or a test's script). With
/// `settle`, first wait for what the last act did to finish painting — on
/// the eye's repaints, or, without the eye, by looking until the table's
/// settle the way a look after an act always did.
pub(super) fn observe_with(
    params: &Map<String, Value>,
    memory: &super::eye::Memory,
    call: &mut dyn FnMut(&str, Value) -> Result<Value, ComputerUseError>,
    pause: &mut dyn FnMut(std::time::Duration),
) -> Result<Value, ComputerUseError> {
    if params.get("settle").and_then(Value::as_bool) != Some(true) {
        return look(params, memory, call, Some(pause));
    }
    let display = params.get("display").and_then(Value::as_u64);
    if let Some(settled) = super::eye::settle(memory, display, call, pause) {
        // The eye's settle waited for the act's repaint: its newest frame
        // is the screen after it, and the look does not wait again.
        let mut answer = look(params, memory, call, None)?;
        answer["settle"] = settled.answer();
        return Ok(answer);
    }
    let asked_diff = params.get("diff").and_then(Value::as_bool) == Some(true);
    let mut diffed = params.clone();
    diffed.insert("diff".into(), Value::Bool(true));
    let started = std::time::Instant::now();
    let mut looks = 0_u32;
    let mut answer = zerocode_core::computer_use::look_until_settled(
        || {
            looks += 1;
            look(&diffed, memory, call, None)
        },
        |seen| {
            seen.get("changed")
                .and_then(Value::as_array)
                .map(|regions| !regions.is_empty())
        },
        || started.elapsed(),
        pause,
    )?;
    if !asked_diff {
        answer["changed"] = Value::Null;
        answer["changedShare"] = Value::Null;
    }
    answer["settle"] = serde_json::json!({
        // The fallback waits for a visible response, not a proven quiet
        // interval. Lost stream history must not become a success claim.
        "settled": false,
        "waitedMs": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "looks": looks,
    });
    Ok(answer)
}

/// Which road a look's picture came by — the word its line keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Road {
    /// An app's window, through its tree.
    App,
    /// The eye's newest frame.
    Eye,
    /// The eye's newest frame was from before the act: captured instead.
    EyeBehind,
    /// A capture: a region, a marked look, or no eye.
    Capture,
}

impl Road {
    const fn word(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Eye => "eye",
            Self::EyeBehind => "eye-behind",
            Self::Capture => "capture",
        }
    }
}

/// Whether the eye's frame `seen` shows the screen after the act the eye's
/// `standing` marks: a repaint of the same stream numbered after the act's
/// mark. With no act the eye saw, its frames all follow the last act.
fn after_the_act(seen: &Value, standing: &Changes) -> bool {
    let Some(act) = standing.act else {
        return true;
    };
    let same_stream = seen
        .get(STREAM_ID_KEY)
        .and_then(Value::as_str)
        .is_none_or(|stream| standing.stream_id.as_deref() == Some(stream));
    same_stream
        && seen
            .get(SEQ_KEY)
            .and_then(Value::as_u64)
            .is_some_and(|seq| seq > act.seq)
}

fn tree_answer(frame: &Value) -> Value {
    frame.get("snapshot").map_or(Value::Null, |snapshot| {
        serde_json::json!({
            "id": snapshot.get("id"),
            "window": snapshot.get("window"),
            "text": snapshot.get("treeText"),
            "elementCount": snapshot.get("elementCount"),
        })
    })
}

enum Structured {
    Answer(Value),
    Captured(Value),
    NeedPicture,
}

fn structured_look(
    params: &Map<String, Value>,
    mut ask: Map<String, Value>,
    call: &mut dyn FnMut(&str, Value) -> Result<Value, ComputerUseError>,
    epoch: u64,
    seq: u64,
) -> Result<Structured, ComputerUseError> {
    let began = std::time::Instant::now();
    ask.insert("noScreenshot".into(), true.into());
    if let Some(text) = params.get("text") {
        ask.insert("text".into(), text.clone());
    }
    if params.get("marks") == Some(&Value::Bool(true)) {
        ask.insert(ELEMENT_FRAMES_KEY.into(), true.into());
        ask.insert(
            "session".into(),
            zerocode_core::computer_use::MARK_SNAPSHOT_SESSION.into(),
        );
        if cfg!(target_os = "macos") {
            ask.insert("captureIfEmpty".into(), true.into());
        }
    }
    let frame = call("getAppState", Value::Object(ask))?;
    // A helper that found no controls can include the same window's
    // capture with the first look. A failed capture also ends that look.
    if frame.pointer("/screenshot/data").is_some() {
        return Ok(Structured::Captured(frame));
    }
    if frame
        .pointer("/screenshotStatus/state")
        .and_then(Value::as_str)
        == Some("failed")
    {
        return pictureless_look(params, &frame, epoch, seq, began).map(Structured::Answer);
    }
    Ok(
        tree_look(params, &frame, epoch, seq, began, "app-structured")?
            .map_or(Structured::NeedPicture, Structured::Answer),
    )
}

/// An app's look answered from its tree alone — asked so, or read without a
/// picture (t-66753 C1) — with the road it came by on its line. `None`: marks
/// were asked and the tree gives none.
fn tree_look(
    params: &Map<String, Value>,
    frame: &Value,
    epoch: u64,
    seq: u64,
    began: std::time::Instant,
    road: &str,
) -> Result<Option<Value>, ComputerUseError> {
    let key = resolved_key(params, frame).unwrap_or_else(|| frame_key(params));
    let marked = if params.get("marks") == Some(&Value::Bool(true)) {
        let Some(marked) = super::marks::structured_marks_for(Some(params), frame, &key, epoch)?
        else {
            return Ok(None);
        };
        Some(marked.answer)
    } else {
        if frame.get("snapshot").is_none() {
            return Err(ComputerUseError::new(
                error_code::PROVIDER_INCOMPATIBLE,
                "an app look without its snapshot",
            ));
        }
        None
    };
    let invalidated = invalidate_last_if_not_older(&key, seq);
    note_line(&serde_json::json!({
        "n": LOOKS.fetch_add(1, Ordering::Relaxed) + 1,
        "atEpochMs": crate::now_epoch_ms(),
        "ms": u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
        "road": road,
        "diff": false,
        "imageBytes": 0,
    }));
    if invalidated {
        own(seq, || Seen::Tree);
    }
    let mut answer = serde_json::json!({
        "app": frame.pointer("/snapshot/app"),
        "screenshot": null,
        "origin": {
            "x": frame.pointer("/snapshot/window/x"),
            "y": frame.pointer("/snapshot/window/y"),
        },
        "scale": 1.0,
        "tree": tree_answer(frame),
        "text": null,
        "changed": null,
        "changedShare": null,
        "marks": marked,
        "perception": "accessibility",
    });
    // How many elements show the words the look was asked to count (`--text`),
    // as the helper counted them in this reading.
    if let Some(count) = frame.get(COUNT_KEY) {
        answer[COUNT_KEY] = count.clone();
    }
    Ok(Some(answer))
}

/// An app's look the helper answered with its tree and no picture (t-66753
/// C1): the tree, its marks when the tree gives some, and the helper's own
/// `screenshotStatus` saying why there is no picture.
fn pictureless_look(
    params: &Map<String, Value>,
    frame: &Value,
    epoch: u64,
    seq: u64,
    began: std::time::Instant,
) -> Result<Value, ComputerUseError> {
    const ROAD: &str = "app-tree-only";
    let why = frame
        .get("screenshotStatus")
        .cloned()
        .unwrap_or(Value::Null);
    let mut answer = if let Some(answer) = tree_look(params, frame, epoch, seq, began, ROAD)? {
        answer
    } else {
        // Marks were asked, and neither the tree nor a picture gives any.
        let mut unmarked = params.clone();
        unmarked.remove("marks");
        let mut answer = tree_look(&unmarked, frame, epoch, seq, began, ROAD)?.unwrap_or_default();
        answer["marks"] = serde_json::json!({ "unavailable": why.clone() });
        answer
    };
    answer["screenshotStatus"] = why;
    Ok(answer)
}

/// One look: the app's window through its tree, or the desktop — the eye's
/// newest frame when the eye is open, a capture otherwise: always for a
/// region, which is looked at closer than the eye sees, for a marked look,
/// whose badges must sit on pixels taken after the windows were listed (the
/// eye's newest frame can be older than that list), and for the look after
/// an act whose repaint the eye has not delivered in `EYE_QUIET_MS`. `wait`
/// paces that wait; a look after the eye's settle has waited already.
#[allow(clippy::too_many_lines)]
fn look(
    params: &Map<String, Value>,
    memory: &super::eye::Memory,
    call: &mut dyn FnMut(&str, Value) -> Result<Value, ComputerUseError>,
    wait: Option<&mut dyn FnMut(std::time::Duration)>,
) -> Result<Value, ComputerUseError> {
    let began = std::time::Instant::now();
    let seq = next_seq();
    // The stop the look began under, read before the helper is asked
    // anything: its marks are pressed only while no stop came after it.
    let epoch = super::guard::stop_generation();
    let app = params.contains_key("app");
    let marks = params.get("marks").and_then(Value::as_bool) == Some(true);
    let diffing = params.get("diff").and_then(Value::as_bool) == Some(true);
    let key = frame_key(params);
    let mut ask = Map::new();
    for key in [
        "app",
        "windowId",
        "windowIndex",
        "display",
        "region",
        "background",
    ] {
        if let Some(value) = params.get(key) {
            ask.insert(key.to_string(), value.clone());
        }
    }
    if !marks {
        for key in ["session", "worktree"] {
            if let Some(value) = params.get(key)
                && value.as_str() != Some(zerocode_core::computer_use::MARK_SNAPSHOT_SESSION)
            {
                ask.insert(key.to_string(), value.clone());
            }
        }
    }
    let captured = if app
        && params.get("noScreenshot") == Some(&Value::Bool(true))
        && !diffing
        && params.get("ocr") != Some(&Value::Bool(true))
        && params.get("settle") != Some(&Value::Bool(true))
    {
        match structured_look(params, ask.clone(), call, epoch, seq)? {
            Structured::Answer(answer) => return Ok(answer),
            Structured::Captured(frame) => Some(frame),
            Structured::NeedPicture => None,
        }
    } else {
        None
    };
    let display = ask.get("display").and_then(Value::as_u64);
    let whole_display = !app && !ask.contains_key("region") && !marks;
    let (acts, act_at_ms) = last_act();
    // An act since this place's last look: the look after it.
    let after_act = held_acts(&key).is_some_and(|held| held < acts);
    // Where the eye stands on the act, asked once, when a look needs it.
    let mut standing: Option<Changes> = None;
    // A marked desktop look lists the windows before its picture: the window
    // it marks is chosen from what the picture shows, and must stand still.
    let before = (marks && !app).then(|| super::marks::desktop_windows(call));
    let (mut frame, road) = if let Some(frame) = captured {
        (frame, Road::App)
    } else if app {
        let mut look = ask.clone();
        if marks {
            look.insert(ELEMENT_FRAMES_KEY.into(), Value::Bool(true));
            look.insert(
                "session".into(),
                zerocode_core::computer_use::MARK_SNAPSHOT_SESSION.into(),
            );
        }
        (call("getAppState", Value::Object(look))?, Road::App)
    } else if let Some(seen) = whole_display
        .then(|| super::eye::frame(memory, display, call))
        .flatten()
    {
        if after_act && wait.is_some() {
            standing = super::eye::standing(memory, display, call);
        }
        match (standing.as_ref(), wait) {
            (Some(standing), Some(wait)) if !after_the_act(&seen, standing) => {
                // The act's repaint is not in the eye's frame yet: wait for
                // it, and read the frame that has it — or capture.
                let fresh = standing
                    .act
                    .is_some_and(|act| {
                        super::eye::repainted_after(
                            memory,
                            display,
                            (act, standing.stream_id.as_deref()),
                            call,
                            wait,
                        )
                    })
                    .then(|| super::eye::frame(memory, display, call))
                    .flatten()
                    .filter(|frame| after_the_act(frame, standing));
                match fresh {
                    Some(frame) => (frame, Road::Eye),
                    None => (
                        call("screenshotDesktop", Value::Object(ask.clone()))?,
                        Road::EyeBehind,
                    ),
                }
            }
            _ => (seen, Road::Eye),
        }
    } else {
        (
            call("screenshotDesktop", Value::Object(ask.clone()))?,
            Road::Capture,
        )
    };
    // An app's window the helper read without its picture — Screen
    // Recording not granted, or a window the window server keeps from
    // capture (t-66753 C1): the look answers the tree and the helper's reason
    // for no picture, never a picture it does not have.
    let png = super::screenshot_png(&frame);
    if road == Road::App && frame.get("snapshot").is_some() && png.is_none() {
        return pictureless_look(params, &frame, epoch, seq, began);
    }
    let png = png.ok_or_else(|| {
        ComputerUseError::new(
            error_code::SCREENSHOT_FAILED,
            "the helper answered without a frame",
        )
    })?;
    // Decoded once, for the diff and for the marks alike; a plain look needs neither.
    let clean = (diffing || marks).then(|| decode_png(&png)).flatten();
    let placed = placement(&frame);
    let text = if params.get("ocr").and_then(Value::as_bool) == Some(true) {
        let mut read = ask.clone();
        read.insert("ocr".into(), Value::Bool(true));
        if app {
            read.insert(
                "capturedFrame".into(),
                serde_json::json!({
                    "screenshot": frame.get("screenshot"),
                    "window": frame.pointer("/snapshot/window"),
                }),
            );
        }
        let read = super::eye::reading_with(memory, &Value::Object(read), call);
        Some(call("readText", read)?)
    } else {
        None
    };
    // An app's window is kept under who the helper says it is, whatever
    // name it was asked by.
    let key = if app {
        resolved_key(params, &frame).unwrap_or(key)
    } else {
        key
    };
    // Cloned non-destructively once the picture and its text are had: another
    // overlapping look still sees the baseline, and an older look finishing
    // late cannot overwrite a newer committed frame or read a future baseline.
    let held = peek_last_before(&key, seq);
    #[cfg(test)]
    AFTER_BASELINE_READ.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook();
        }
    });
    let expected_baseline_seq = diffing.then(|| held.as_ref().map(|h| h.seq));
    let frame_seq = (road == Road::Eye)
        .then(|| frame.get(SEQ_KEY).and_then(Value::as_u64))
        .flatten();
    let mut by = None;
    let (mut changed, mut share) = if diffing {
        // A diff is only honest against a look at the same place: a frame of
        // another window or another scale is not "what changed".
        let baseline = held
            .as_ref()
            .map(LastFrame::baseline)
            .filter(|held| held.frame == placed);
        let counted = clean.as_ref().and_then(|after| {
            let before = decode_png(&baseline?.png)?;
            let (regions, share) =
                answered_diff(&diff(&before, after, OBSERVE_DIFF_PIXEL_DELTA), placed);
            by = Some("pixels");
            // Nothing at the look's size after an act, on a whole display:
            // where the eye saw the display repaint, any pixel that moved.
            let since_act = baseline.is_some_and(|held| held.acts < acts);
            if !regions.is_empty() || !since_act || !whole_display {
                return Some((regions, share));
            }
            if standing.is_none() {
                standing = super::eye::standing(memory, display, call);
            }
            let repainted = standing.as_ref().and_then(|standing| {
                super::eye::repainted_since(
                    memory,
                    display,
                    (standing.act?, standing.stream_id.as_deref()),
                    frame_seq,
                    call,
                )
            });
            match repainted
                .filter(|rects| !rects.is_empty())
                .and_then(|rects| changes_where_repainted(&before, after, placed, &rects))
            {
                Some(found) if !found.0.is_empty() => {
                    by = Some("repainted");
                    Some(found)
                }
                _ => Some((regions, share)),
            }
        });
        match counted {
            Some((regions, share)) => (Value::Array(regions), Some(share)),
            None => (Value::Null, None),
        }
    } else {
        (Value::Null, None)
    };
    let from_before_act = diffing && held.as_ref().is_some_and(|held| held.before_act.is_some());
    let fingerprint = marks.then(|| super::marks::fingerprint(&png));
    // The diff's baseline is always the clean frame, never the marked one; a
    // look that answers no diff keeps the last look before an act for the
    // diff after it, and a diff answers that act.
    let png = std::sync::Arc::new(png);
    match commit_last_checked(
        key.clone(),
        seq,
        std::sync::Arc::clone(&png),
        placed,
        acts,
        diffing,
        expected_baseline_seq,
    ) {
        CommitOutcome::Committed => {
            own(seq, || Seen::picture(&png));
        }
        CommitOutcome::BaselineMoved { latest } => {
            own(seq, || Seen::picture(&png));
            if diffing {
                let fresh = latest
                    .as_ref()
                    .map(LastFrame::baseline)
                    .filter(|held| held.frame == placed);
                match clean.as_ref().and_then(|after| {
                    let before = decode_png(&fresh?.png)?;
                    Some(answered_diff(
                        &diff(&before, after, OBSERVE_DIFF_PIXEL_DELTA),
                        placed,
                    ))
                }) {
                    Some((regions, new_share)) => {
                        changed = Value::Array(regions);
                        share = Some(new_share);
                    }
                    None => {
                        changed = Value::Null;
                        share = None;
                    }
                }
            }
        }
        CommitOutcome::Stale => {
            // A newer observation already superseded this look; do not publish
            // its stale preview or report a diff for an act this look did not
            // consume in LAST.
            if diffing {
                changed = Value::Null;
                share = None;
            }
        }
    }
    let mut answer = serde_json::json!({
        "screenshot": null,
        "origin": { "x": placed.origin().0, "y": placed.origin().1 },
        "scale": placed.scale(),
        "tree": tree_answer(&frame),
        "text": text.as_ref().and_then(|read| read.get("lines").cloned()).unwrap_or(Value::Null),
        "changed": changed,
        "changedShare": share,
    });
    // Who an app look saw, as the helper resolved it — one name to keep
    // asking by.
    if let Some(resolved) = frame.pointer("/snapshot/app").filter(|_| app) {
        answer["app"] = resolved.clone();
    }
    if let Some(share) = share {
        let stuck = super::state::note_look(
            share > 0.0,
            super::evidence::session_dir(crate::now_epoch_ms()).as_deref(),
        );
        answer["stuck"] = Value::Bool(stuck);
    }
    note_line(&serde_json::json!({
        "n": LOOKS.fetch_add(1, Ordering::Relaxed) + 1,
        "atEpochMs": crate::now_epoch_ms(),
        "ms": u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
        "road": road.word(),
        "diff": diffing,
        "changed": answer["changed"].as_array().map(Vec::len),
        "changedShare": share,
        "by": by,
        "fromBeforeAct": from_before_act,
        "width": frame.pointer("/screenshot/width"),
        "height": frame.pointer("/screenshot/height"),
        "scale": placed.scale(),
        "frameSeq": frame_seq,
        "actSeq": standing.as_ref().and_then(|standing| standing.act).map(|act| act.seq),
        "actAtMs": standing.as_ref().and_then(|standing| standing.act).map(|act| act.at_ms),
        "eyeNowMs": standing.as_ref().map(|standing| standing.now_ms),
        "acts": acts,
        "lastActEpochMs": act_at_ms,
    }));
    let mut annotated = None;
    if marks {
        answer["marks"] = match (&clean, fingerprint) {
            (Some(clean), Some(fingerprint)) => {
                let picture = super::marks::Picture {
                    clean,
                    fingerprint,
                    placed,
                    place: &key,
                    text: text.as_ref(),
                    epoch,
                };
                let marked = super::marks::mark_look(params, &frame, &picture, before, call);
                annotated = marked.png;
                marked.answer
            }
            _ => {
                serde_json::json!({ "unavailable": "screenshot_failed: the frame could not be read" })
            }
        };
    }
    // All readers are done with the original. Move its metadata and data
    // once, and only when a picture is meant to leave the window.
    if params.get("noScreenshot") != Some(&Value::Bool(true)) {
        answer["screenshot"] = frame.get_mut("screenshot").map_or(Value::Null, Value::take);
        if let Some(png) = annotated {
            super::marks::put_picture(&mut answer, &png);
        }
    }
    Ok(answer)
}

/// Leave a look's line for `observe` to write: flat, its fields numbers,
/// booleans and words no longer than `LOOK_LINE_WORD_MAX` — never a picture,
/// a text or a name — and never past `LOOK_LINE_MAX_BYTES`.
fn note_line(line: &Value) {
    let flat = line.as_object().is_some_and(|fields| {
        fields.values().all(|value| {
            !value.is_object()
                && !value.is_array()
                && value
                    .as_str()
                    .is_none_or(|word| word.len() <= LOOK_LINE_WORD_MAX)
        })
    });
    let line = line.to_string();
    if flat && line.len() <= LOOK_LINE_MAX_BYTES {
        LOOK_LINES.with(|lines| lines.borrow_mut().push(line));
    }
}

#[cfg(test)]
mod structured_tests;

#[cfg(test)]
mod owned_tests;

#[cfg(test)]
thread_local! {
    static AFTER_BASELINE_READ: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        std::cell::RefCell::new(None);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::computer_use::screenshot_png::RgbaImage;

    #[test]
    fn a_fallback_picture_does_not_claim_quiet_after_stream_history_was_lost() {
        use base64::Engine as _;
        let shot = png(4, 4, |_, _| [9, 9, 9, 255]);
        let frame = serde_json::json!({
            "screenshot": { "data": base64::engine::general_purpose::STANDARD.encode(&shot), "width": 4, "height": 4, "scale": 1.0 },
            "origin": { "x": 0, "y": 0 }
        });
        let mut polls = 0;
        let mut call = |method: &str, _: Value| match method {
            "eyeChanges" => {
                polls += 1;
                Ok(
                    serde_json::json!({ "streaming": true, "streamId": "eye", "seq": polls,
                    "nowMs": 1_000 + polls * 100, "whole": polls == 1, "changes": [] }),
                )
            }
            "listAllWindows" => Ok(serde_json::json!({ "windows": [] })),
            "eyeFrame" => Ok(frame.clone()),
            other => panic!("unexpected {other}"),
        };
        let params = serde_json::json!({ "settle": true, "viewer": "lost-history-fallback" });
        let answer = observe_with(
            params.as_object().unwrap(),
            &super::super::eye::Memory::new(),
            &mut call,
            &mut |_| panic!("the first fallback frame has no previous comparison"),
        )
        .unwrap();
        assert_eq!(answer["settle"]["settled"], false);
        assert_eq!(answer["screenshot"]["width"], 4);
        assert_eq!(answer["settle"]["looks"], 1);
    }

    /// A marked desktop look lists the windows, then takes its picture: the
    /// eye's newest frame may predate the list, so the badges would sit on
    /// another moment's pixels. It captures; a plain look reads the eye.
    #[test]
    fn a_marked_desktop_look_captures_and_a_plain_one_reads_the_eye() {
        use base64::Engine as _;
        let shot = png(4, 4, |_, _| [9, 9, 9, 255]);
        let answer = serde_json::json!({
            "screenshot": { "data": base64::engine::general_purpose::STANDARD.encode(&shot), "width": 4, "height": 4, "scale": 1.0 },
            "origin": { "x": 0, "y": 0 },
        });
        for (marks, looked) in [(true, "screenshotDesktop"), (false, "eyeFrame")] {
            let mut asked = Vec::new();
            let mut call = |method: &str, _: Value| -> Result<Value, ComputerUseError> {
                asked.push(method.to_string());
                match method {
                    "screenshotDesktop" | "eyeFrame" => Ok(answer.clone()),
                    "listAllWindows" => Ok(serde_json::json!({ "windows": [] })),
                    other => panic!("unexpected {other}"),
                }
            };
            let mut params = Map::new();
            params.insert("viewer".into(), format!("marked-{marks}").into());
            params.insert("marks".into(), marks.into());
            let memory = super::super::eye::Memory::new();
            observe_with(&params, &memory, &mut call, &mut |_| {
                panic!("no settle asked")
            })
            .unwrap();
            assert!(
                asked.contains(&looked.to_string()),
                "marks {marks}: {asked:?}"
            );
            assert!(
                !asked.contains(
                    &if marks {
                        "eyeFrame"
                    } else {
                        "screenshotDesktop"
                    }
                    .to_string()
                ),
                "{asked:?}"
            );
        }
    }

    fn png(width: u32, height: u32, paint: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let mut pixels = Vec::new();
        for y in 0..height {
            for x in 0..width {
                pixels.extend_from_slice(&paint(x, y));
            }
        }
        RgbaImage::new(width, height, pixels)
            .unwrap()
            .encode()
            .unwrap()
    }

    #[test]
    fn a_look_is_keyed_by_its_app_and_window_or_by_its_desktop_place() {
        let key = |json: &str| {
            frame_key(
                serde_json::from_str::<Value>(json)
                    .unwrap()
                    .as_object()
                    .unwrap(),
            )
        };
        assert_eq!(key(r#"{"app":"Safari"}"#), "app:Safari/window:front");
        assert_eq!(
            key(r#"{"app":"Safari","windowId":42}"#),
            "app:Safari/window:id:42"
        );
        assert_eq!(
            key(r#"{"app":"Safari","windowIndex":1}"#),
            "app:Safari/window:index:1"
        );
        assert_ne!(key(r#"{"app":"Safari"}"#), key(r#"{"app":"Finder"}"#));
        assert_eq!(key("{}"), "desktop:main/region:full");
        assert_eq!(
            key(r#"{"display":1,"region":"0,0,100,100"}"#),
            "desktop:1/region:0,0,100,100"
        );
        assert_ne!(key("{}"), key(r#"{"app":"Safari"}"#));
        assert_eq!(
            key(r#"{"viewer":"zo-1"}"#),
            "viewer:zo-1/desktop:main/region:full",
            "a named viewer keeps its own last look"
        );
        assert_ne!(key(r#"{"viewer":"zo-1"}"#), key(r#"{"viewer":"zo-2"}"#));
    }

    #[test]
    fn frames_are_kept_per_key_and_the_oldest_key_leaves_first() {
        let mut frames = Kept::new(OBSERVE_FRAMES_MAX);
        let held = |tag: u8| LastFrame {
            seq: u64::from(tag),
            png: std::sync::Arc::new(vec![tag]),
            frame: ShotFrame::new((0.0, 0.0), 1.0).unwrap(),
            acts: 0,
            before_act: None,
        };
        frames.keep("a".into(), held(1));
        frames.keep("b".into(), held(2));
        assert_eq!(frames.take("a").map(|f| (*f.png).clone()), Some(vec![1]));
        assert!(frames.take("a").is_none(), "taking consumes the frame");
        assert_eq!(frames.take("b").map(|f| (*f.png).clone()), Some(vec![2]));
        for tag in 0..=OBSERVE_FRAMES_MAX {
            frames.keep(format!("k{tag}"), held(u8::try_from(tag).unwrap()));
        }
        assert!(
            frames.take("k0").is_none(),
            "the oldest key leaves past the table's cap"
        );
        assert!(frames.take(&format!("k{OBSERVE_FRAMES_MAX}")).is_some());
        frames.keep("same".into(), held(7));
        frames.keep("same".into(), held(8));
        assert_eq!(
            frames.take("same").map(|f| (*f.png).clone()),
            Some(vec![8]),
            "a key keeps only its latest frame"
        );
    }

    #[test]
    fn what_changed_is_placed_on_the_screen_by_origin_and_scale() {
        let before = png(48, 48, |_, _| [0, 0, 0, 255]);
        let after = png(48, 48, |x, y| {
            if x >= 24 && y >= 24 {
                [255, 255, 255, 255]
            } else {
                [0, 0, 0, 255]
            }
        });
        let frame = |origin, scale| ShotFrame::new(origin, scale).unwrap();
        let (regions, share) =
            changes(Some(&before), &after, frame((100.0, 200.0), 2.0)).expect("a diff");
        assert!((share - 0.25).abs() < 1e-9, "{share}");
        assert_eq!(regions.len(), 1);
        assert_eq!(
            regions[0]["x"], 112.0,
            "24 px at scale 2 is 12 points past the origin"
        );
        assert_eq!(regions[0]["y"], 212.0);
        assert_eq!(regions[0]["width"], 12.0);
        assert!(
            changes(None, &after, frame((0.0, 0.0), 1.0)).is_none(),
            "no last frame, no diff"
        );
        assert!(changes(Some(b"not png"), &after, frame((0.0, 0.0), 1.0)).is_none());
    }

    // t-15517: a look that answers "nothing changed" when the act did change
    // the screen. Synthetic frames only — `Drawn` is a display these tests
    // paint, `desk` a helper that answers from it, `act` what the window
    // notes when an act is answered.

    /// Two pixels a point: a Retina display at its own resolution.
    const FULL_SCALE: f64 = 2.0;
    /// The built-in display's width in points: its look is these points
    /// brought to the ladder's first rung, about 0.85 pixels a point.
    const BUILT_IN_POINTS_WIDE: f64 = 1512.0;

    /// A display drawn at its own resolution before and after an act, and
    /// the picture a desktop look answers at its size.
    struct Drawn {
        full: [Vec<[u8; 4]>; 2],
        full_size: (u32, u32),
        full_scale: f64,
        look: [Vec<u8>; 2],
        look_size: (u32, u32),
        look_scale: f64,
        /// Where the act repainted, in points: the eye's repaint rect.
        repainted: [f64; 4],
        /// Whether the eye notes that repaint: as the helper's eye does, when
        /// its frame — the look's picture — is not the same to the last bit.
        eye_notes: bool,
    }

    /// A display of `points` on the built-in Retina display's scales.
    fn drawn(
        points: (u32, u32),
        paint: impl Fn(bool, u32, u32) -> [u8; 4],
        repainted: [f64; 4],
    ) -> Drawn {
        drawn_on((FULL_SCALE, BUILT_IN_POINTS_WIDE), points, paint, repainted)
    }

    /// A display of `points`, drawn at `full_scale` pixels a point, whose
    /// look is the ladder's first rung over a display `points_wide` wide.
    fn drawn_on(
        (full_scale, points_wide): (f64, f64),
        points: (u32, u32),
        paint: impl Fn(bool, u32, u32) -> [u8; 4],
        repainted: [f64; 4],
    ) -> Drawn {
        let look_scale =
            zerocode_core::computer_use_protocol::SCREENSHOT_RESIZE_START_PX / points_wide;
        let sized = |scale: f64| {
            (
                (f64::from(points.0) * scale).round() as u32,
                (f64::from(points.1) * scale).round() as u32,
            )
        };
        let (full_size, look_size) = (sized(full_scale), sized(look_scale));
        let full = [false, true].map(|after| {
            (0..full_size.1)
                .flat_map(|y| (0..full_size.0).map(move |x| (x, y)))
                .map(|(x, y)| paint(after, x, y))
                .collect::<Vec<_>>()
        });
        let look =
            [0_usize, 1].map(|at| encoded(&shrink(&full[at], full_size, look_size), look_size));
        let eye_notes = look[0] != look[1];
        Drawn {
            full,
            full_size,
            full_scale,
            look,
            look_size,
            look_scale,
            repainted,
            eye_notes,
        }
    }

    fn encoded(pixels: &[[u8; 4]], (width, height): (u32, u32)) -> Vec<u8> {
        RgbaImage::new(width, height, pixels.iter().flatten().copied().collect())
            .unwrap()
            .encode()
            .unwrap()
    }

    /// `pixels` brought down to `to` by averaging what each output pixel
    /// covers: how a downscale spreads a thin change over its neighbours.
    fn shrink(pixels: &[[u8; 4]], from: (u32, u32), to: (u32, u32)) -> Vec<[u8; 4]> {
        let (sx, sy) = (
            f64::from(from.0) / f64::from(to.0),
            f64::from(from.1) / f64::from(to.1),
        );
        let mut out = Vec::with_capacity(to.0 as usize * to.1 as usize);
        for oy in 0..to.1 {
            let (y0, y1) = (f64::from(oy) * sy, f64::from(oy + 1) * sy);
            for ox in 0..to.0 {
                let (x0, x1) = (f64::from(ox) * sx, f64::from(ox + 1) * sx);
                let (mut sum, mut area) = ([0.0_f64; 4], 0.0);
                for y in (y0.floor() as u32)..(y1.ceil() as u32).min(from.1) {
                    let dy = f64::from(y + 1).min(y1) - f64::from(y).max(y0);
                    for x in (x0.floor() as u32)..(x1.ceil() as u32).min(from.0) {
                        let dx = f64::from(x + 1).min(x1) - f64::from(x).max(x0);
                        let pixel = pixels[(y * from.0 + x) as usize];
                        for (total, channel) in sum.iter_mut().zip(pixel) {
                            *total += f64::from(channel) * dx * dy;
                        }
                        area += dx * dy;
                    }
                }
                out.push(sum.map(|total| (total / area).round() as u8));
            }
        }
        out
    }

    /// The part of a drawn display a region asks for, at its own resolution.
    fn cut(
        pixels: &[[u8; 4]],
        (size, scale): ((u32, u32), f64),
        [x, y, width, height]: [f64; 4],
    ) -> (Vec<[u8; 4]>, (u32, u32)) {
        let at = |points: f64, most: u32| ((points * scale).round() as u32).min(most);
        let (left, top) = (at(x, size.0), at(y, size.1));
        let (right, bottom) = (at(x + width, size.0), at(y + height, size.1));
        let kept = (top..bottom)
            .flat_map(|row| {
                (left..right).map(move |column| pixels[(row * size.0 + column) as usize])
            })
            .collect();
        (kept, (right - left, bottom - top))
    }

    /// A picture as the helper answers one: at `origin`, `scale` pixels a point.
    fn answered(png: &[u8], (width, height): (u32, u32), origin: (f64, f64), scale: f64) -> Value {
        use base64::Engine as _;
        serde_json::json!({
            "screenshot": {
                "data": base64::engine::general_purpose::STANDARD.encode(png),
                "width": width,
                "height": height,
                "scale": scale,
            },
            "origin": { "x": origin.0, "y": origin.1 },
        })
    }

    /// The eye never delivers the act's repaint.
    const EYE_NEVER_CATCHES_UP: u32 = u32::MAX;

    /// A helper over `drawn`: the eye's newest frame (`eyeFrame` — still the
    /// one before the act until the eye was asked about it `behind` times,
    /// its repaint not delivered yet),
    /// a capture at the look's size (`screenshotDesktop`) or at the display's
    /// own resolution (`fullRes`, or a region), and the eye's account
    /// (`eyeChanges`: the act's mark, and where the act repainted once the
    /// eye has it).
    fn desk<'d>(
        drawn: &'d Drawn,
        acted: &'d std::cell::Cell<bool>,
        behind: u32,
    ) -> impl FnMut(&str, Value) -> Result<Value, ComputerUseError> + 'd {
        let mut asked = 0_u32;
        move |method: &str, params: Value| {
            let now = usize::from(acted.get());
            // The eye delivers the act's repaint once it was asked about
            // the act `behind` times.
            let seen = if acted.get() && asked < behind {
                0
            } else {
                now
            };
            if method == "eyeChanges" && acted.get() {
                asked = asked.saturating_add(1);
            }
            match method {
                "eyeFrame" => {
                    let mut frame = answered(
                        &drawn.look[seen],
                        drawn.look_size,
                        (0.0, 0.0),
                        drawn.look_scale,
                    );
                    frame["seq"] = (seen + 1).into();
                    Ok(frame)
                }
                "screenshotDesktop" => {
                    let region = params.get("region").and_then(|region| {
                        Some([
                            region.get("x")?.as_f64()?,
                            region.get("y")?.as_f64()?,
                            region.get("width")?.as_f64()?,
                            region.get("height")?.as_f64()?,
                        ])
                    });
                    Ok(if let Some(asked) = region {
                        let (piece, size) =
                            cut(&drawn.full[now], (drawn.full_size, drawn.full_scale), asked);
                        answered(
                            &encoded(&piece, size),
                            size,
                            (asked[0], asked[1]),
                            drawn.full_scale,
                        )
                    } else if params.get("fullRes").and_then(Value::as_bool) == Some(true) {
                        let png = encoded(&drawn.full[now], drawn.full_size);
                        answered(&png, drawn.full_size, (0.0, 0.0), drawn.full_scale)
                    } else {
                        answered(
                            &drawn.look[now],
                            drawn.look_size,
                            (0.0, 0.0),
                            drawn.look_scale,
                        )
                    })
                }
                "eyeChanges" => {
                    let act = acted
                        .get()
                        .then(|| serde_json::json!({ "seq": 1, "atMs": 1_000 }));
                    let changes = if seen == 1 && drawn.eye_notes {
                        serde_json::json!([{ "seq": 2, "atMs": 1_050, "rects": [drawn.repainted] }])
                    } else {
                        serde_json::json!([])
                    };
                    Ok(serde_json::json!({
                        "streaming": true,
                        "streamId": "drawn",
                        "whole": true,
                        "seq": seen + 1,
                        "nowMs": 2_000,
                        "act": act,
                        "changes": changes,
                    }))
                }
                "listAllWindows" => Ok(serde_json::json!({ "windows": [] })),
                other => Err(ComputerUseError::new(
                    error_code::UNSUPPORTED_CAPABILITY,
                    format!("the drawn desk does not answer {other}"),
                )),
            }
        }
    }

    /// An act answered, noted where the window notes one, and the drawn
    /// screen turned to its after.
    fn act(acted: &std::cell::Cell<bool>) {
        let now = crate::now_epoch_ms();
        super::super::guard::note_action("mouse-click", now);
        super::super::state::note_action(
            "mouse-click",
            &["mouse-click".to_string()],
            true,
            None,
            now,
            None,
        );
        acted.set(true);
    }

    fn diff_look(viewer: &str) -> Map<String, Value> {
        let mut params = Map::new();
        params.insert("viewer".into(), viewer.into());
        params.insert("diff".into(), true.into());
        params
    }

    /// A 12 x 12-point square at (20, 12) that turns from dark to white.
    fn square(after: bool, x: u32, y: u32) -> [u8; 4] {
        if after && (40..64).contains(&x) && (24..48).contains(&y) {
            [255, 255, 255, 255]
        } else {
            [40, 40, 40, 255]
        }
    }

    fn says_changed(answer: &Value) -> bool {
        answer["changed"]
            .as_array()
            .is_some_and(|changed| !changed.is_empty())
    }

    /// A: the eye's newest frame is still the one before the act — its
    /// repaint not delivered yet — and a desktop look answers from it, so the
    /// look after the act compares two frames from before it.
    #[test]
    fn a_look_after_an_act_does_not_answer_from_a_frame_taken_before_it() {
        let drawn = drawn((64, 40), square, [20.0, 12.0, 12.0, 12.0]);
        let acted = std::cell::Cell::new(false);
        let mut call = desk(&drawn, &acted, EYE_NEVER_CATCHES_UP);
        let memory = super::super::eye::Memory::new();
        let params = diff_look("t-15517-a");
        observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
        act(&acted);
        let answer = observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
        assert!(
            says_changed(&answer),
            "the look after the act answered from the eye's frame before it: changed {}",
            answer["changed"]
        );
    }

    /// B: a 12 x 12-point box whose one-pixel border darkens by 11 — past
    /// the diff's drift at the display's own resolution, under it once the
    /// look averages about 2.4 display pixels into one of its own.
    #[test]
    fn a_small_change_a_retina_display_shows_is_not_nothing_at_the_looks_size() {
        let border = |after: bool, x: u32, y: u32| {
            let on_box = (40..64).contains(&x) && (24..48).contains(&y);
            let edge = x == 40 || x == 63 || y == 24 || y == 47;
            if after && on_box && edge {
                [189, 189, 189, 255]
            } else {
                [200, 200, 200, 255]
            }
        };
        let drawn = drawn((64, 40), border, [20.0, 12.0, 12.0, 12.0]);
        let full = |at: usize| encoded(&drawn.full[at], drawn.full_size);
        let seen = changes(
            Some(&full(0)),
            &full(1),
            ShotFrame::new((0.0, 0.0), FULL_SCALE).unwrap(),
        );
        assert!(
            seen.is_some_and(|(regions, _)| !regions.is_empty()),
            "the drawn change is past the drift at the display's own resolution"
        );
        let acted = std::cell::Cell::new(false);
        let mut call = desk(&drawn, &acted, 0);
        let memory = super::super::eye::Memory::new();
        let params = diff_look("t-15517-b");
        observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
        act(&acted);
        let answer = observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
        let changed = answer["changed"].as_array().cloned().unwrap_or_default();
        assert!(
            changed.iter().any(|rect| {
                let at = |key: &str| rect[key].as_f64().unwrap_or(f64::NAN);
                (at("x")..=at("x") + at("width")).contains(&26.0)
                    && (at("y")..=at("y") + at("height")).contains(&18.0)
            }),
            "a 12 x 12-point change at {:.2} px a point was answered as {}",
            drawn.look_scale,
            answer["changed"]
        );
    }

    /// C: a desktop screenshot between the act and the diff becomes the
    /// viewer's last frame (`remember`), so the diff compares after with
    /// after. The act's own baseline is the look before it.
    #[test]
    fn a_screenshot_between_the_act_and_the_diff_does_not_hide_what_the_act_changed() {
        let drawn = drawn((64, 40), square, [20.0, 12.0, 12.0, 12.0]);
        let acted = std::cell::Cell::new(false);
        let mut call = desk(&drawn, &acted, 0);
        let memory = super::super::eye::Memory::new();
        let params = diff_look("t-15517-c");
        observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
        act(&acted);
        // The agent's own desktop screenshot of the same place, after the act.
        let mut shot = Map::new();
        shot.insert("viewer".into(), "t-15517-c".into());
        let screenshot = call("eyeFrame", Value::Object(Map::new())).unwrap();
        remember(&shot, &screenshot, drawn.look[1].clone());
        let answer = observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
        assert!(
            says_changed(&answer),
            "a screenshot after the act made the diff compare after with after: changed {}",
            answer["changed"]
        );
    }

    /// D: a look that cannot be compared — another scale, another window —
    /// answers `changed: null`, unknown; it is not counted as a look that saw
    /// nothing change.
    #[test]
    fn a_look_that_cannot_be_compared_answers_unknown_not_nothing() {
        let pictures = [
            (png(8, 8, |_, _| [9, 9, 9, 255]), (8, 8), 1.0),
            (png(16, 16, |_, _| [9, 9, 9, 255]), (16, 16), 2.0),
        ];
        let mut looks = 0;
        let mut call = |method: &str, _: Value| -> Result<Value, ComputerUseError> {
            match method {
                "eyeFrame" => {
                    let (png, size, scale) = &pictures[looks.min(1)];
                    looks += 1;
                    Ok(answered(png, *size, (0.0, 0.0), *scale))
                }
                other => Err(ComputerUseError::new(
                    error_code::UNSUPPORTED_CAPABILITY,
                    format!("not asked here: {other}"),
                )),
            }
        };
        let memory = super::super::eye::Memory::new();
        let params = diff_look("t-15517-d");
        observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
        let answer = observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
        assert!(answer["changed"].is_null(), "{}", answer["changed"]);
        assert!(answer["changedShare"].is_null());
        assert!(
            answer.get("stuck").is_none(),
            "an unknown look is not counted as one that saw nothing change"
        );
    }

    /// t-37883: one window asked for by its English name, its own-language
    /// name and its bundle id is one place — the next look compares with the
    /// first — and the look says who it saw.
    #[test]
    fn an_apps_window_named_three_ways_keeps_one_last_frame() {
        let picture = png(8, 8, |_, _| [9, 9, 9, 255]);
        let mut call = |method: &str, _: Value| -> Result<Value, ComputerUseError> {
            match method {
                "getAppState" => {
                    let mut frame = answered(&picture, (8, 8), (742.0, 61.0), 1.0);
                    frame["snapshot"] = serde_json::json!({
                        "app": { "name": "iPhone Mirroring", "bundleId": "com.apple.ScreenContinuity", "pid": 4243 },
                        "window": { "id": 77, "title": "iPhone Mirroring" },
                        "treeText": "",
                        "elementCount": 1,
                    });
                    Ok(frame)
                }
                other => Err(ComputerUseError::new(
                    error_code::UNSUPPORTED_CAPABILITY,
                    format!("not asked here: {other}"),
                )),
            }
        };
        let memory = super::super::eye::Memory::new();
        let look = |name: &str| {
            let mut params = diff_look("t-37883-names");
            params.insert("app".into(), name.into());
            params
        };
        let first =
            observe_with(&look("iPhone Mirroring"), &memory, &mut call, &mut |_| {}).unwrap();
        assert_eq!(
            first["app"]["bundleId"], "com.apple.ScreenContinuity",
            "the look says who it saw"
        );
        for name in ["iPhone 미러링", "com.apple.ScreenContinuity"] {
            let again = observe_with(&look(name), &memory, &mut call, &mut |_| {}).unwrap();
            assert_eq!(
                again["changed"],
                serde_json::json!([]),
                "{name}: the same window, and nothing changed"
            );
        }
    }

    /// The words a walk waits for go to the helper with a look of the tree
    /// alone, and how many elements show them comes back beside it. A look
    /// that asked for none says none.
    #[test]
    fn a_look_of_the_tree_answers_how_often_the_words_stand() {
        let mut call = |method: &str, ask: Value| -> Result<Value, ComputerUseError> {
            assert_eq!(method, "getAppState");
            let mut frame = serde_json::json!({ "snapshot": {
                "app": { "name": "Mail" }, "window": { "id": 7 }, "treeText": "1 text Sent", "elementCount": 1,
            }});
            if ask["text"] == "Sent" {
                frame["count"] = 1.into();
            }
            Ok(frame)
        };
        let memory = super::super::eye::Memory::new();
        let mut params = Map::new();
        params.insert("app".into(), "Mail".into());
        params.insert("noScreenshot".into(), true.into());
        let plain = observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
        assert!(plain.get("count").is_none(), "{plain}");
        params.insert("text".into(), "Sent".into());
        let counted = observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
        assert_eq!(counted["count"], 1, "{counted}");
    }

    /// The measurement: every look leaves one line of numbers — how many
    /// rectangles changed and what share, the frame's and the last act's
    /// stamps, the picture's size and scale — and nothing it saw: no
    /// picture, no text, no window's name.
    #[test]
    fn a_look_leaves_its_numbers_and_nothing_it_saw() {
        let drawn = drawn((64, 40), square, [20.0, 12.0, 12.0, 12.0]);
        let acted = std::cell::Cell::new(false);
        let mut call = desk(&drawn, &acted, 0);
        let memory = super::super::eye::Memory::new();
        let params = diff_look("t-15517-m");
        drain_looks();
        observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
        act(&acted);
        observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
        let lines = drain_looks();
        assert_eq!(lines.len(), 2, "a look leaves one line: {lines:?}");
        let read = |line: &String| serde_json::from_str::<Map<String, Value>>(line).unwrap();
        let (first, after) = (read(&lines[0]), read(&lines[1]));
        for (line, fields) in lines.iter().zip([&first, &after]) {
            assert!(line.len() <= LOOK_LINE_MAX_BYTES, "{} bytes", line.len());
            for (key, value) in fields {
                assert!(
                    ![
                        "screenshot",
                        "data",
                        "text",
                        "tree",
                        "title",
                        "app",
                        "window"
                    ]
                    .contains(&key.as_str()),
                    "a look's line keeps no {key}"
                );
                assert!(
                    value
                        .as_str()
                        .is_none_or(|word| word.len() <= LOOK_LINE_WORD_MAX),
                    "a look's line keeps numbers and short words only: {key} = {value}"
                );
            }
        }
        assert!(first["changed"].is_null(), "no earlier look: unknown");
        assert!(
            after["n"].as_u64() > first["n"].as_u64(),
            "looks are numbered"
        );
        assert!(after["changed"].as_u64().is_some_and(|rects| rects > 0));
        assert!(
            after["changedShare"]
                .as_f64()
                .is_some_and(|share| share > 0.0)
        );
        assert_eq!(after["width"], drawn.look_size.0);
        assert_eq!(after["height"], drawn.look_size.1);
        assert_eq!(after["scale"], drawn.look_scale);
        assert_eq!(after["frameSeq"], 2, "the eye's frame after the act");
        assert_eq!(after["actSeq"], 1, "the helper's mark of the act");
        assert!(
            after["lastActEpochMs"].as_i64().is_some_and(|at| at > 0),
            "the last act's time, to join the step log"
        );
    }

    /// The other side of B: where the eye saw the display repaint after the
    /// act but the picture is as it was — a highlight that came and went —
    /// nothing changed, and the look says so.
    #[test]
    fn a_repaint_that_came_and_went_is_not_a_change() {
        let mut drawn = drawn(
            (64, 40),
            |_, _, _| [200, 200, 200, 255],
            [20.0, 12.0, 12.0, 12.0],
        );
        // The eye noted the highlight's repaints; the picture is as it was.
        drawn.eye_notes = true;
        let acted = std::cell::Cell::new(false);
        let mut call = desk(&drawn, &acted, 0);
        let memory = super::super::eye::Memory::new();
        let params = diff_look("t-15517-e");
        observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
        act(&acted);
        let answer = observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
        assert_eq!(answer["changed"], serde_json::json!([]));
        assert_eq!(answer["changedShare"], 0.0);
    }

    /// C, once: the diff after an act answers the act, and the next diff
    /// counts from that one — the act's baseline is not kept past it.
    #[test]
    fn the_diff_after_an_act_answers_it_once() {
        let drawn = drawn((64, 40), square, [20.0, 12.0, 12.0, 12.0]);
        let acted = std::cell::Cell::new(false);
        let mut call = desk(&drawn, &acted, 0);
        let memory = super::super::eye::Memory::new();
        let params = diff_look("t-15517-f");
        observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
        act(&acted);
        let mut shot = Map::new();
        shot.insert("viewer".into(), "t-15517-f".into());
        let screenshot = call("eyeFrame", Value::Object(Map::new())).unwrap();
        remember(&shot, &screenshot, drawn.look[1].clone());
        let first = observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
        assert!(says_changed(&first), "{}", first["changed"]);
        let again = observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
        assert_eq!(
            again["changed"],
            serde_json::json!([]),
            "the second diff counts from the first"
        );
    }

    /// The displays the scenes are drawn on: a name, pixels a point at the
    /// display's own resolution, and its width in points (its look is the
    /// ladder's first rung over it) — an external 1920 × 1080 at 1×, the
    /// built-in 1512 × 982 at 2×, and an external 3008 × 1692 at 2×, where
    /// the look takes 0.43 pixels a point.
    const SCENE_DISPLAYS: [(&str, f64, f64); 3] = [
        ("1920@1", 1.0, 1920.0),
        ("1512@2", 2.0, 1512.0),
        ("3008@2", 2.0, 3008.0),
    ];
    /// The part of the display a scene draws, in points.
    const SCENE_POINTS: (u32, u32) = (96, 64);
    /// The side of what an act changes in a scene, in points: a control.
    const SCENE_BOX: f64 = 12.0;
    /// Where the box sits: off the look's pixel grid in every way.
    const SCENE_AT: [(f64, f64); 6] = [
        (8.3, 6.1),
        (22.0, 14.0),
        (35.7, 21.9),
        (49.4, 29.8),
        (63.1, 37.7),
        (76.8, 45.6),
    ];

    /// What an act does to a 12 × 12-point control at `at`, painted at the
    /// display's own pixels (`x`, `y` at `scale` pixels a point): before
    /// the act and after it. Every kind but `none` changes the screen.
    fn scene_paint(
        kind: &str,
        (scale, at): (f64, (f64, f64)),
        after: bool,
        x: u32,
        y: u32,
    ) -> [u8; 4] {
        let grey = |level: u8| [level, level, level, 255];
        let (px, py) = (f64::from(x) / scale, f64::from(y) / scale);
        let inside = |left: f64, top: f64, side: f64| {
            (at.0 + left..at.0 + left + side).contains(&px)
                && (at.1 + top..at.1 + top + side).contains(&py)
        };
        let on_box = inside(0.0, 0.0, SCENE_BOX);
        // The box's edge, one of the display's own pixels wide.
        let edge = on_box && !inside(1.0 / scale, 1.0 / scale, SCENE_BOX - 2.0 / scale);
        match kind {
            // A control that turns from dark to white.
            "square" if after && on_box => grey(255),
            "square" => grey(40),
            // A focus ring: the box's one-pixel border darkens by 11.
            "border" if after && edge => grey(189),
            "border" => grey(200),
            // A checkbox checked: its inner 6 points fill.
            "check" if after && inside(3.0, 3.0, 6.0) => grey(60),
            "check" => grey(245),
            // A caret: one point wide, the box's height.
            "caret" if after && on_box && px < at.0 + 1.0 => grey(0),
            "caret" => grey(255),
            // A label's glyphs: one-pixel strokes every third pixel.
            "strokes" if after && on_box && x.is_multiple_of(3) => grey(60),
            "strokes" => grey(250),
            // A hover tint under the drift: the box shifts by 6.
            "tint" if after && on_box => grey(234),
            "tint" => grey(240),
            // Nothing: the act changed nothing.
            _ => grey(128),
        }
    }

    /// Acceptance (spec item 4), in synthetic frames: on every display, for
    /// every kind of change, place and road — the eye's frame after the act,
    /// the eye still behind it, a screenshot between the act and the diff —
    /// the look after the act never says "nothing changed" when it did, and
    /// never "changed" when nothing did.
    #[test]
    fn no_wrong_word_in_the_synthetic_scenes() {
        const KINDS: [&str; 7] = [
            "square", "border", "check", "caret", "strokes", "tint", "none",
        ];
        const ROADS: [&str; 3] = ["eye", "eye-behind", "shot-between"];
        let mut wrong = Vec::new();
        let mut counted = Vec::new();
        for (name, scale, wide) in SCENE_DISPLAYS {
            let mut acts = 0;
            for (kind, road, at) in KINDS.iter().flat_map(|kind| {
                ROADS
                    .iter()
                    .flat_map(move |road| SCENE_AT.iter().map(move |at| (*kind, *road, *at)))
            }) {
                let drawn = drawn_on(
                    (scale, wide),
                    SCENE_POINTS,
                    |after, x, y| scene_paint(kind, (scale, at), after, x, y),
                    [at.0, at.1, SCENE_BOX, SCENE_BOX],
                );
                let acted = std::cell::Cell::new(false);
                let mut call = desk(&drawn, &acted, u32::from(road == "eye-behind"));
                let memory = super::super::eye::Memory::new();
                let viewer = format!("t-15517-scene-{name}-{kind}-{road}-{}", at.0);
                let params = diff_look(&viewer);
                observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
                act(&acted);
                if road == "shot-between" {
                    let mut shot = Map::new();
                    shot.insert("viewer".into(), viewer.clone().into());
                    let screenshot = call("eyeFrame", Value::Object(Map::new())).unwrap();
                    remember(&shot, &screenshot, drawn.look[1].clone());
                }
                let answer = observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
                drain_looks();
                acts += 1;
                let truly = drawn.full[0] != drawn.full[1];
                let said = answer["changed"].as_array().map(|rects| !rects.is_empty());
                if said != Some(truly) {
                    wrong.push(format!(
                        "{name} {kind} {road} at {at:?}: {}",
                        answer["changed"]
                    ));
                }
            }
            counted.push(format!("{name}: {acts} acts"));
        }
        eprintln!("t-15517 scenes: {counted:?}, wrong {}", wrong.len());
        assert!(wrong.is_empty(), "{} wrong words: {wrong:#?}", wrong.len());
    }

    #[test]
    fn in_flight_look_keeps_baseline_and_stale_diff_does_not_duplicate_act_report() {
        let viewer = "t-161253-overlap-r2";
        let params = diff_look(viewer);
        let key = frame_key(&params);
        let baseline_png = png(8, 8, |_, _| [10, 10, 10, 255]);
        let changed_png = png(8, 8, |_, _| [240, 240, 240, 255]);
        let memory = super::super::eye::Memory::new();

        // 1) Seed baseline before an act.
        let mut seed_call = |method: &str, _: Value| -> Result<Value, ComputerUseError> {
            match method {
                "eyeFrame" => Ok(answered(&baseline_png, (8, 8), (0.0, 0.0), 1.0)),
                other => Err(ComputerUseError::new(
                    error_code::UNSUPPORTED_CAPABILITY,
                    format!("unexpected: {other}"),
                )),
            }
        };
        observe_with(&params, &memory, &mut seed_call, &mut |_| {}).unwrap();
        assert!(held_acts(&key).is_some(), "baseline seeded");

        // 2) Record an act, then run a diff look whose post-baseline hook
        // injects a newer non-diff look (preserving before_act in LAST).
        super::super::guard::note_action("click", crate::now_epoch_ms());

        let hook_ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let baseline_still_present = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hook_ran_clone = std::sync::Arc::clone(&hook_ran);
        let baseline_clone = std::sync::Arc::clone(&baseline_still_present);
        let key_clone = key.clone();
        let newer_png = changed_png.clone();
        AFTER_BASELINE_READ.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                hook_ran_clone.store(true, Ordering::SeqCst);
                baseline_clone.store(held_acts(&key_clone).is_some(), Ordering::SeqCst);
                let mut shot = Map::new();
                shot.insert("viewer".into(), viewer.into());
                let shot_answer = answered(&newer_png, (8, 8), (0.0, 0.0), 1.0);
                remember(&shot, &shot_answer, newer_png.clone());
            }));
        });

        let mut overlapping_call = |method: &str, _: Value| -> Result<Value, ComputerUseError> {
            match method {
                "eyeFrame" => Ok(answered(&changed_png, (8, 8), (0.0, 0.0), 1.0)),
                other => Err(ComputerUseError::new(
                    error_code::UNSUPPORTED_CAPABILITY,
                    format!("unexpected: {other}"),
                )),
            }
        };
        let stale_answer = observe_with(&params, &memory, &mut overlapping_call, &mut |_| {});
        AFTER_BASELINE_READ.with(|slot| *slot.borrow_mut() = None);
        let stale_answer = stale_answer.unwrap();

        assert!(
            hook_ran.load(Ordering::SeqCst),
            "post-baseline hook must run between peek_last_before and commit"
        );
        assert!(
            baseline_still_present.load(Ordering::SeqCst),
            "reading baseline must be non-destructive while look is in flight"
        );
        assert!(
            stale_answer["changed"].is_null(),
            "stale diff whose commit was superseded must return changed: null instead of duplicating the act diff"
        );

        // 3) The next diff look consumes the preserved pre-act baseline ONCE.
        let mut next_call = |method: &str, _: Value| -> Result<Value, ComputerUseError> {
            match method {
                "eyeFrame" | "screenshotDesktop" => {
                    Ok(answered(&changed_png, (8, 8), (0.0, 0.0), 1.0))
                }
                other => Err(ComputerUseError::new(
                    error_code::UNSUPPORTED_CAPABILITY,
                    format!("unexpected: {other}"),
                )),
            }
        };
        let next_answer = observe_with(&params, &memory, &mut next_call, &mut |_| {}).unwrap();
        assert!(
            next_answer["changed"]
                .as_array()
                .is_some_and(|regions| !regions.is_empty()),
            "the subsequent diff look must report the act's change once"
        );
    }

    #[test]
    fn owned_look_rejects_older_source_seq_panel_updates() {
        let pane = "pane-t-161253-seq";
        let scope = "scope-t-161253-seq";
        let _acting = crate::run_evidence::acting_for(crate::run_evidence::Actor {
            pane: Some(pane.into()),
            task: None,
            scope: Some(scope.into()),
        });
        let older_png = png(4, 4, |_, _| [10, 10, 10, 255]);
        let newer_png = png(4, 4, |_, _| [220, 220, 220, 255]);
        let older_seq = next_seq();
        let newer_seq = next_seq();

        own(newer_seq, || Seen::picture(&newer_png));
        let first_panel = owned_look(pane, scope).expect("newer panel published");

        // Older look finishing late must NOT overwrite the newer panel preview.
        own(older_seq, || Seen::picture(&older_png));
        let after_stale = owned_look(pane, scope).expect("panel still present");
        assert_eq!(
            after_stale["seq"], first_panel["seq"],
            "stale source_seq must not bump or overwrite OwnedLook"
        );
        assert_eq!(
            after_stale["png"], first_panel["png"],
            "stale source_seq must not replace newer panel image"
        );
    }

    #[test]
    fn frame_ledger_rejects_stale_commits_across_eviction_and_tree_invalidation() {
        let mut ledger = FrameLedger::new();
        let unit = ShotFrame::new((0.0, 0.0), 1.0).unwrap();

        // Commit seq 20 for key "k", then reject stale seq 10 and equal seq 20.
        assert!(ledger.commit("k".into(), 20, std::sync::Arc::new(vec![2]), unit, 0, false));
        assert!(
            !ledger.commit("k".into(), 10, std::sync::Arc::new(vec![1]), unit, 0, false),
            "stale seq must not overwrite newer seq"
        );
        assert!(
            !ledger.commit("k".into(), 20, std::sync::Arc::new(vec![9]), unit, 0, false),
            "equal seq must not overwrite existing commit"
        );
        assert!(
            ledger.peek_before("k", 15).is_none(),
            "older observation must never read a future baseline"
        );
        assert_eq!(
            ledger.peek_before("k", 25).map(|f| f.seq),
            Some(20),
            "newer observation reads prior baseline non-destructively"
        );

        // Evict "k" from the 8-entry frame cache with 8 other keys; LAST_SEQ
        // (cap 256) still remembers seq 20 and rejects a late seq 15 commit.
        for i in 0..OBSERVE_FRAMES_MAX {
            assert!(ledger.commit(
                format!("other-{i}"),
                30 + i as u64,
                std::sync::Arc::new(vec![i as u8]),
                unit,
                0,
                false
            ));
        }
        assert!(ledger.frames.get("k").is_none(), "k evicted from frame LRU");
        assert!(
            !ledger.commit("k".into(), 15, std::sync::Arc::new(vec![5]), unit, 0, false),
            "stale seq must remain rejected even after key was evicted from LAST frames"
        );

        // Newer tree_look invalidation (seq 50) clears the frame and blocks
        // an older picture commit (seq 45), while a stale tree_look (seq 40)
        // cannot wipe a newer picture commit (seq 60).
        assert!(ledger.commit(
            "tree-key".into(),
            40,
            std::sync::Arc::new(vec![4]),
            unit,
            0,
            false
        ));
        assert!(ledger.invalidate_if_not_older("tree-key", 50));
        assert!(ledger.frames.get("tree-key").is_none());
        assert!(
            !ledger.commit(
                "tree-key".into(),
                45,
                std::sync::Arc::new(vec![45]),
                unit,
                0,
                false
            ),
            "older picture finishing after newer tree_look must not resurrect frame"
        );
        assert!(ledger.commit(
            "tree-key".into(),
            60,
            std::sync::Arc::new(vec![60]),
            unit,
            0,
            false
        ));
        assert!(
            !ledger.invalidate_if_not_older("tree-key", 55),
            "stale tree_look finishing after newer picture must not wipe newer frame"
        );
        assert_eq!(ledger.frames.get("tree-key").map(|f| f.seq), Some(60));
    }

    /// What the fix adds to a look, at the look's real size (the built-in
    /// display's 1280 × 831): the look after an act that changed a control
    /// (the frame's stamp is checked), and after one whose change is under
    /// the drift at the look's size (checked where the eye saw the repaint),
    /// against a look with no act before it. The helper here answers at
    /// once, so what is timed is the window's own work; the helper's round
    /// trips are measured on a real display. Not part of the gate: run it
    /// with `--ignored --nocapture`.
    #[test]
    #[ignore = "times the look's own work on frames of a real display's size"]
    fn what_the_fix_adds_to_a_look() {
        const RUNS: usize = 60;
        let (wide, high) = (1280_u32, 831_u32);
        let look_scale =
            zerocode_core::computer_use_protocol::SCREENSHOT_RESIZE_START_PX / BUILT_IN_POINTS_WIDE;
        let paint = |shift: i16| {
            let pixels: Vec<[u8; 4]> = (0..high)
                .flat_map(|y| (0..wide).map(move |x| (x, y)))
                .map(|(x, y)| {
                    // A desktop's texture: bands and edges, not a flat fill.
                    let base = 180 + ((x / 7 + y / 5) % 40) as i16;
                    let on_box = (200..210).contains(&x) && (100..110).contains(&y);
                    let level = if on_box { base + shift } else { base };
                    let level = u8::try_from(level.clamp(0, 255)).unwrap();
                    [level, level, level, 255]
                })
                .collect();
            encoded(&pixels, (wide, high))
        };
        let before = paint(0);
        let cases = [
            ("no act", 0, false),
            ("act, a control", 60, true),
            ("act, under the drift", -5, true),
        ];
        for (name, shift, acting) in cases {
            let after = paint(shift);
            let drawn = Drawn {
                full: [Vec::new(), Vec::new()],
                full_size: (wide, high),
                full_scale: look_scale,
                eye_notes: before != after,
                look: [before.clone(), after],
                look_size: (wide, high),
                look_scale,
                repainted: [
                    200.0 / look_scale,
                    100.0 / look_scale,
                    10.0 / look_scale,
                    10.0 / look_scale,
                ],
            };
            let mut times = Vec::with_capacity(RUNS);
            for run in 0..RUNS {
                let acted = std::cell::Cell::new(false);
                let mut call = desk(&drawn, &acted, 0);
                let memory = super::super::eye::Memory::new();
                let params = diff_look(&format!("t-15517-bench-{name}-{run}"));
                observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
                if acting {
                    act(&acted);
                } else {
                    // The same picture after, with no act: the old look.
                    acted.set(true);
                }
                let began = std::time::Instant::now();
                let answer = observe_with(&params, &memory, &mut call, &mut |_| {}).unwrap();
                times.push(began.elapsed().as_micros());
                drain_looks();
                assert_eq!(
                    answer["changed"]
                        .as_array()
                        .is_some_and(|rects| !rects.is_empty()),
                    shift != 0,
                    "{name}"
                );
            }
            times.sort_unstable();
            eprintln!(
                "t-15517 bench {name}: p50 {} us, p95 {} us ({RUNS} looks)",
                times[RUNS / 2],
                times[RUNS * 95 / 100]
            );
        }
    }
}
