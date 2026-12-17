//! The window's half of the marks (docs/design/computer-use-full-operator.md
//! §7.1): a look asked `--marks` gets the controls of one window numbered on
//! its picture, and `click --mark N --look L` presses the control numbered N
//! on that look through the element path, with the pin that refuses it when
//! the control moved or changed since.
//!
//! The core plans (`computer_use_protocol::marks`); this file reads the
//! helper's faces, draws the badges into the picture the agent is shown,
//! keeps each look's numbers under its own id, and turns a mark back into
//! the helper's element click. A look never fails because of its marks: a
//! mark that cannot be made says why in `marks.unavailable`.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use base64::Engine as _;
use serde::Deserialize as _;
use serde_json::{Map, Value, json};
use zerocode_core::computer_use::{
    MARK_BADGE_BORDER_PX, MARK_BADGE_PAD_PX, MARK_DIGIT_GLYPHS, MARK_FILL_RGBA, MARK_GLYPH_COLUMNS,
    MARK_GLYPH_GAP_PX, MARK_GLYPH_ROWS, MARK_GLYPH_SCALE, MARK_INK_RGBA, MARK_LOOKS_KEPT,
    MARK_OUTLINE_PX, MARK_PIN_TOLERANCE_POINTS, MARK_SNAPSHOT_SESSION,
};
use zerocode_core::computer_use_protocol::frame::ShotFrame;
use zerocode_core::computer_use_protocol::marks::{
    self as plan, DesktopWindow, ELEMENT_FRAMES_KEY, ELEMENTS_KEY, EVERY_LAYER_KEY, ElementFace,
    MarkInput, MarkedWindow, PlacedMark,
};
use zerocode_core::computer_use_protocol::render::Rect;
use zerocode_core::computer_use_protocol::{cache, error_code};

use super::ComputerUseError;
use super::observe::Kept;
use super::screenshot_png::RgbaImage;

mod pixels;

/// One marked look's numbers, kept under its id.
#[derive(Debug, Clone)]
pub(super) struct MarkTable {
    /// Which place it was a look at (observe's frame key), and the clean
    /// picture's fingerprint: a later look there with the very same pixels
    /// keeps these numbers.
    place: String,
    session: Option<String>,
    picture: Option<u64>,
    window: MarkedWindow,
    marks: Vec<PlacedMark>,
    fields: Vec<Value>,
    pixels:
        std::collections::BTreeMap<usize, zerocode_core::computer_use_protocol::words::ReadLine>,
    window_frame: Rect,
    candidates: usize,
    omitted: usize,
    frame: ShotFrame,
    made: Instant,
    /// The stop the look began under (`guard::stop_generation`).
    epoch: u64,
}

fn caller_session(params: &Map<String, Value>) -> Option<String> {
    params
        .get("session")
        .or_else(|| params.get("worktree"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != MARK_SNAPSHOT_SESSION)
        .map(str::to_string)
}

impl MarkTable {
    fn has_readable_controls(&self) -> bool {
        !self.fields.is_empty()
            || self.marks.iter().any(|mark| {
                mark.label
                    .as_deref()
                    .is_some_and(|label| !label.trim().is_empty())
            })
    }
}

static TABLES: Mutex<Kept<MarkTable>> = Mutex::new(Kept::new(MARK_LOOKS_KEPT));

/// A clean picture's fingerprint: the same pixels, the same PNG bytes, the
/// same number.
pub(super) fn fingerprint(png: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    png.hash(&mut hasher);
    hasher.finish()
}
static LOOKS: AtomicU64 = AtomicU64::new(0);

/// A new look's id: this window process and a count, so an id read before a
/// restart never names a look made after it.
fn next_look_id() -> String {
    format!(
        "{}.{}",
        std::process::id(),
        LOOKS.fetch_add(1, Ordering::Relaxed) + 1
    )
}

fn tables() -> std::sync::MutexGuard<'static, Kept<MarkTable>> {
    TABLES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What a look with `--marks` adds: the numbers, and the picture with them
/// drawn in (`None` when nothing could be drawn and the clean picture stays).
pub(super) struct Marked {
    pub answer: Value,
    pub png: Option<Vec<u8>>,
}

fn unavailable(why: &ComputerUseError) -> Marked {
    Marked {
        answer: json!({ "unavailable": format!("{}: {}", why.code, why.message) }),
        png: None,
    }
}

/// What a desktop look knew before its picture: every window on the screen,
/// front to back — the target is chosen from it and must stand still.
pub(super) fn desktop_windows(
    call: &mut dyn FnMut(&str, Value) -> Result<Value, ComputerUseError>,
) -> Result<Vec<DesktopWindow>, ComputerUseError> {
    let listed = call("listAllWindows", json!({ EVERY_LAYER_KEY: true }))?;
    Ok(listed
        .get("windows")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(DesktopWindow::from_row).collect())
        .unwrap_or_default())
}

/// The picture a look was taken of, and where; and the stop the look began
/// under.
pub(super) struct Picture<'a> {
    pub clean: &'a RgbaImage,
    pub fingerprint: u64,
    pub placed: ShotFrame,
    pub place: &'a str,
    pub text: Option<&'a Value>,
    pub epoch: u64,
}

struct Layout<'a> {
    size: (u32, u32),
    fingerprint: Option<u64>,
    placed: ShotFrame,
    place: &'a str,
    epoch: u64,
}

impl Picture<'_> {
    fn layout(&self) -> Layout<'_> {
        Layout {
            size: (self.clean.width, self.clean.height),
            fingerprint: Some(self.fingerprint),
            placed: self.placed,
            place: self.place,
            epoch: self.epoch,
        }
    }
}

#[cfg(test)]
pub(super) fn structured_marks(
    frame_answer: &Value,
    place: &str,
    epoch: u64,
) -> Result<Option<Marked>, ComputerUseError> {
    structured_marks_for(None, frame_answer, place, epoch)
}

pub(super) fn structured_marks_for(
    params: Option<&Map<String, Value>>,
    frame_answer: &Value,
    place: &str,
    epoch: u64,
) -> Result<Option<Marked>, ComputerUseError> {
    let snapshot = frame_answer.get("snapshot").ok_or_else(|| {
        ComputerUseError::new(
            error_code::PROVIDER_INCOMPATIBLE,
            "an app look without its snapshot",
        )
    })?;
    let Some(window) = window_rect(snapshot).filter(|window| {
        [window.x, window.y, window.width, window.height]
            .iter()
            .all(|value| value.is_finite())
            && window.width > 0.0
            && window.height > 0.0
            && window.width <= f64::from(u32::MAX)
            && window.height <= f64::from(u32::MAX)
    }) else {
        return Ok(None);
    };
    let Some(placed) = ShotFrame::new((window.x, window.y), 1.0) else {
        return Ok(None);
    };
    let layout = Layout {
        size: (window.width.ceil() as u32, window.height.ceil() as u32),
        fingerprint: None,
        placed,
        place,
        epoch,
    };
    let session = params.and_then(caller_session);
    let table = table(snapshot, window, &layout, Vec::new(), None, session)?;
    if !table.has_readable_controls() {
        return Ok(None);
    }
    tables().keep(table.window.look_id.clone(), table.clone());
    let mut marked = draw_answer(table, None, false);
    marked.answer["perception"] = "accessibility".into();
    Ok(Some(marked))
}

/// Mark a look: the app's own window when the look named one, else the
/// frontmost document window on the picture that is not ZeroCode's own
/// (`before`: the windows listed just before the picture). A look at the
/// same place whose pixels are the very ones a kept table was drawn on keeps
/// that table's numbers and draws them again, with no walk.
pub(super) fn mark_look(
    params: &Map<String, Value>,
    frame_answer: &Value,
    picture: &Picture<'_>,
    before: Option<Result<Vec<DesktopWindow>, ComputerUseError>>,
    call: &mut dyn FnMut(&str, Value) -> Result<Value, ComputerUseError>,
) -> Marked {
    // A caller that does not want the picture is not drawn one: the numbers
    // are the answer, and the badges are for a person's eyes.
    let draws = !zerocode_core::computer_use_protocol::params::flag(params, "noScreenshot");
    let session = caller_session(params);
    if !params.contains_key("app")
        && let Some(kept) = latest_at(picture, session.as_deref())
    {
        return draw_answer(kept, draws.then_some(picture.clean), true);
    }
    let made = if params.contains_key("app") {
        app_marks(
            frame_answer,
            picture,
            params.get("ocr") == Some(&Value::Bool(true)),
            session.clone(),
            call,
        )
    } else {
        match before {
            Some(Ok(before)) => desktop_marks(&before, picture, session.clone(), call),
            Some(Err(why)) => Err(why),
            None => Err(ComputerUseError::new(
                error_code::WINDOW_NOT_FOUND,
                "a desktop look is marked only with the windows listed before its picture",
            )),
        }
    };
    match made {
        Ok(Some(table)) => {
            if params.contains_key("app")
                && let Some(kept) = latest_at(picture, session.as_deref())
                && kept.window.pid == table.window.pid
                && kept.window.window_id == table.window.window_id
                && kept.window_frame == table.window_frame
                && kept.marks == table.marks
                && kept.fields == table.fields
                && kept.pixels == table.pixels
            {
                return draw_answer(kept, draws.then_some(picture.clean), true);
            }
            tables().keep(table.window.look_id.clone(), table.clone());
            draw_answer(table, draws.then_some(picture.clean), false)
        }
        Ok(None) => unavailable(&ComputerUseError::new(
            error_code::WINDOW_NOT_FOUND,
            "no window on this picture is one to mark",
        )),
        Err(why) => unavailable(&why),
    }
}

/// The newest fresh table made at this place from these very pixels under the
/// stop this look began under; its clock starts again, since this look saw
/// the same screen. A table from before a stop is never served again: the
/// look after it is walked anew.
fn latest_at(picture: &Picture<'_>, session: Option<&str>) -> Option<MarkTable> {
    let mut held = tables();
    let key = held
        .iter()
        .rev()
        .find(|(_, table)| {
            table.place == picture.place
                && table.session.as_deref() == session
                && table.picture == Some(picture.fingerprint)
                && table.frame == picture.placed
                && table.epoch == picture.epoch
                && !cache::is_expired(table.made, Instant::now())
        })
        .map(|(key, _)| key.clone())?;
    let mut table = held.take(&key)?;
    table.made = Instant::now();
    held.keep(key, table.clone());
    Some(table)
}

fn faces_of(snapshot: &Value) -> Result<Vec<ElementFace>, ComputerUseError> {
    let faces = snapshot.get(ELEMENTS_KEY).ok_or_else(|| {
        ComputerUseError::new(
            error_code::PROVIDER_INCOMPATIBLE,
            "the provider answered no element faces (an older helper?)",
        )
    })?;
    Vec::<ElementFace>::deserialize(faces).map_err(|error| {
        ComputerUseError::new(error_code::PROVIDER_INCOMPATIBLE, error.to_string())
    })
}

fn window_rect(snapshot: &Value) -> Option<Rect> {
    let number = |key: &str| {
        snapshot
            .pointer(&format!("/window/{key}"))
            .and_then(Value::as_f64)
    };
    Some(Rect::new(
        number("x")?,
        number("y")?,
        number("width")?,
        number("height")?,
    ))
}

fn marked_window(snapshot: &Value) -> MarkedWindow {
    MarkedWindow {
        look_id: next_look_id(),
        app: snapshot
            .pointer("/app/name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        pid: snapshot
            .pointer("/app/pid")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
        window_id: snapshot
            .pointer("/window/id")
            .and_then(Value::as_u64)
            .unwrap_or_default(),
    }
}

fn table(
    snapshot: &Value,
    window: Rect,
    picture: &Layout<'_>,
    occluders: Vec<Rect>,
    text: Option<&Value>,
    session: Option<String>,
) -> Result<MarkTable, ComputerUseError> {
    let mut faces = faces_of(snapshot)?;
    let mut pixels = text
        .map(|text| pixels::add_faces(&mut faces, text, window))
        .unwrap_or_default();
    let planned = plan::plan(&MarkInput {
        faces: &faces,
        window,
        frame: picture.placed,
        picture: picture.size,
        occluders,
    });
    pixels.retain(|index, _| {
        planned
            .marks
            .iter()
            .any(|mark| mark.element_index == *index)
    });
    let marked_win = marked_window(snapshot);
    let fields = planned
        .marks
        .iter()
        .filter_map(|mark| {
            let face = faces.iter().find(|face| face.index == mark.element_index)?;
            let value = face.plain_input.as_deref()?;
            Some(json!({
                "mark": mark.mark, "kind": "text", "secret": false,
                "value": value, "label": face.name, "placeholder": face.placeholder,
                "near": face.context, "identity": [face.index, face.signature, face.context],
                "next": format!("set-value --mark {} --look {} --value <text>", mark.mark, marked_win.look_id),
            }))
        })
        .collect();
    Ok(MarkTable {
        place: picture.place.to_string(),
        session,
        picture: picture.fingerprint,
        window: marked_win,
        candidates: planned.candidates,
        omitted: planned.omitted,
        marks: planned.marks,
        fields,
        pixels,
        window_frame: window,
        frame: picture.placed,
        made: Instant::now(),
        epoch: picture.epoch,
    })
}

/// An app look: the helper walked the named window already and answered its
/// faces beside the tree.
fn app_marks(
    frame_answer: &Value,
    picture: &Picture<'_>,
    read_pixels: bool,
    session: Option<String>,
    call: &mut dyn FnMut(&str, Value) -> Result<Value, ComputerUseError>,
) -> Result<Option<MarkTable>, ComputerUseError> {
    let snapshot = frame_answer.get("snapshot").ok_or_else(|| {
        ComputerUseError::new(
            error_code::PROVIDER_INCOMPATIBLE,
            "an app look without its snapshot",
        )
    })?;
    let Some(window) = window_rect(snapshot) else {
        return Ok(None);
    };
    let layout = picture.layout();
    let accessible = table(snapshot, window, &layout, Vec::new(), None, session.clone())?;
    if !read_pixels && accessible.has_readable_controls() {
        return Ok(Some(accessible));
    }
    let reading = if picture.text.is_none() {
        call(
            "readText",
            json!({
                "app": format!("pid:{}", accessible.window.pid),
                "windowId": accessible.window.window_id,
                "ocr": true,
                "capturedFrame": {
                    "screenshot": frame_answer.get("screenshot"),
                    "window": snapshot.get("window"),
                },
            }),
        )
        .ok()
    } else {
        None
    };
    match picture.text.or(reading.as_ref()) {
        Some(text)
            if text.get("capturedFrame") == Some(&Value::Bool(true))
                && text.get("pixelTextPins") == Some(&Value::Bool(true)) =>
        {
            table(snapshot, window, &layout, Vec::new(), Some(text), session).map(Some)
        }
        _ => Ok(Some(accessible)),
    }
}

/// A desktop look: the frontmost document window on the picture that is not
/// ZeroCode's own, walked in the marks' own helper namespace; every window
/// in front of it — menus, panels, the Dock — hides what it covers. The
/// windows down to it must stand still from before the picture to after the
/// walk, and the walk must find the window where the list put it: otherwise
/// its badges would sit on pixels of another moment.
fn desktop_marks(
    before: &[DesktopWindow],
    picture: &Picture<'_>,
    session: Option<String>,
    call: &mut dyn FnMut(&str, Value) -> Result<Value, ComputerUseError>,
) -> Result<Option<MarkTable>, ComputerUseError> {
    let placed = picture.placed;
    let [x, y] = placed.to_point([0.0, 0.0]);
    let shown = Rect::new(
        x,
        y,
        placed.length_to_point(f64::from(picture.clean.width)),
        placed.length_to_point(f64::from(picture.clean.height)),
    );
    let Some(target) = plan::desktop_target(before, shown) else {
        return Ok(None);
    };
    let row = &before[target];
    let mut ask = Map::new();
    ask.insert("app".into(), format!("pid:{}", row.pid).into());
    ask.insert("windowId".into(), row.id.into());
    ask.insert("noScreenshot".into(), true.into());
    ask.insert(ELEMENT_FRAMES_KEY.into(), true.into());
    ask.insert("session".into(), MARK_SNAPSHOT_SESSION.into());
    let walked = call("getAppState", Value::Object(ask))?;
    let snapshot = walked.get("snapshot").ok_or_else(|| {
        ComputerUseError::new(
            error_code::PROVIDER_INCOMPATIBLE,
            "an app look without its snapshot",
        )
    })?;
    let Some(window) = window_rect(snapshot) else {
        return Ok(None);
    };
    let after = desktop_windows(call)?;
    if !window.matches_within(&row.rect, MARK_PIN_TOLERANCE_POINTS)
        || !plan::stood_still(before, &after, row.id, MARK_PIN_TOLERANCE_POINTS)
    {
        return Err(ComputerUseError::new(
            error_code::WINDOW_STALE,
            format!(
                "{} or a window in front of it moved while it was looked at; look again",
                row.app
            ),
        ));
    }
    table(
        snapshot,
        window,
        &picture.layout(),
        plan::occluders(before, target),
        None,
        session,
    )
    .map(Some)
}

/// Draw a table's marks into a copy of the clean picture and answer them in
/// screen points (the look speaks them in the picture's pixels later). A
/// picture that cannot be encoded carries no numbers: a legend with no
/// badges would name what the agent cannot see.
/// The table as an answer, and — unless the caller said it did not want the
/// picture — the same pixels with the badges drawn on them.
///
/// Drawing is what a PERSON reads; the numbers are what a caller spends. A
/// walk that presses by number never opens the picture, and copying the frame,
/// painting ninety-nine badges on it and encoding a PNG cost 262 ms of every
/// look on this machine (measured 2026-09-18, Finder's 291-element tree: a
/// marked look 645 ms, the same frame and tree without the drawing 383 ms).
/// Over a thirty-step walk that is 7.8 seconds spent on pictures nobody opens,
/// so `--no-screenshot` skips it and the answer carries the numbers alone.
fn draw_answer(table: MarkTable, clean: Option<&RgbaImage>, same: bool) -> Marked {
    let png = if let Some(clean) = clean {
        let mut picture = clean.clone();
        draw(&mut picture, &table.marks);
        let Some(png) = picture.encode() else {
            return unavailable(&ComputerUseError::new(
                error_code::SCREENSHOT_FAILED,
                "the marked picture could not be encoded",
            ));
        };
        Some(png)
    } else {
        None
    };
    let planned = plan::MarkPlan {
        marks: table.marks,
        candidates: table.candidates,
        omitted: table.omitted,
    };
    let mut answer = plan::answer(&planned, &table.window);
    answer["fields"] = Value::Array(table.fields);
    answer["documentEpoch"] = json!([table.window.pid, table.window.window_id])
        .to_string()
        .into();
    if !table.pixels.is_empty() {
        answer["perception"] = "accessibility+ocr".into();
        answer["text"] = json!(table.pixels.values().map(|line| json!({
            "text": line.text, "x": line.x, "y": line.y, "width": line.width, "height": line.height,
        })).collect::<Vec<_>>());
        if let Some(items) = answer.get_mut("items").and_then(Value::as_array_mut) {
            for (item, placed) in items.iter_mut().zip(&planned.marks) {
                if table.pixels.contains_key(&placed.element_index) {
                    item["source"] = "ocr".into();
                    if let Some(item) = item.as_object_mut() {
                        item.remove("elementIndex");
                    }
                }
            }
        }
    }
    if same {
        answer["sameAsLastLook"] = Value::Bool(true);
    }
    Marked { answer, png }
}

fn paint(picture: &mut RgbaImage, x0: i64, y0: i64, x1: i64, y1: i64, rgba: [u8; 4]) {
    let (width, height) = (i64::from(picture.width), i64::from(picture.height));
    for y in y0.max(0)..y1.min(height) {
        for x in x0.max(0)..x1.min(width) {
            let at = usize::try_from((y * width + x) * 4).unwrap_or_default();
            picture.pixels[at..at + 4].copy_from_slice(&rgba);
        }
    }
}

fn edges(rect: &Rect) -> (i64, i64, i64, i64) {
    #[allow(clippy::cast_possible_truncation)]
    let round = |value: f64| value.round() as i64;
    (
        round(rect.x),
        round(rect.y),
        round(rect.max_x()),
        round(rect.max_y()),
    )
}

/// Draw a desktop look's marks: each `PlacedMark`'s outline and badge, down
/// the one badge renderer ([`draw_badges`]).
pub(super) fn draw(picture: &mut RgbaImage, marks: &[PlacedMark]) {
    let placed: Vec<(Rect, Rect, usize)> = marks
        .iter()
        .map(|mark| (mark.element_px, mark.badge_px, mark.mark))
        .collect();
    draw_badges(picture, &placed);
}

/// The one badge renderer the desktop look and the browser marks share: each
/// control's outline first (so no outline crosses a badge), then each badge —
/// fill, an ink border, the digits — from a triple of `(element_px, badge_px,
/// number)` in the picture's own pixels. Every pixel is the table's fill or
/// ink.
pub(crate) fn draw_badges(picture: &mut RgbaImage, placed: &[(Rect, Rect, usize)]) {
    let line = i64::from(MARK_OUTLINE_PX);
    for (element_px, _, _) in placed.iter().filter(|_| line > 0) {
        let (x0, y0, x1, y1) = edges(element_px);
        paint(picture, x0, y0, x1, y0 + line, MARK_FILL_RGBA);
        paint(picture, x0, y1 - line, x1, y1, MARK_FILL_RGBA);
        paint(picture, x0, y0, x0 + line, y1, MARK_FILL_RGBA);
        paint(picture, x1 - line, y0, x1, y1, MARK_FILL_RGBA);
    }
    let border = i64::from(MARK_BADGE_BORDER_PX);
    let inset = border + i64::from(MARK_BADGE_PAD_PX);
    let scale = i64::from(MARK_GLYPH_SCALE);
    let step = i64::from(MARK_GLYPH_COLUMNS * MARK_GLYPH_SCALE + MARK_GLYPH_GAP_PX);
    for (_, badge_px, number) in placed {
        let (x0, y0, x1, y1) = edges(badge_px);
        paint(picture, x0, y0, x1, y1, MARK_INK_RGBA);
        paint(
            picture,
            x0 + border,
            y0 + border,
            x1 - border,
            y1 - border,
            MARK_FILL_RGBA,
        );
        for (at, digit) in plan::digits(*number).into_iter().enumerate() {
            let left = x0 + inset + i64::try_from(at).unwrap_or_default() * step;
            for (row, bits) in MARK_DIGIT_GLYPHS[digit].iter().enumerate() {
                for column in 0..MARK_GLYPH_COLUMNS {
                    if bits & (1 << (MARK_GLYPH_COLUMNS - 1 - column)) != 0 {
                        let x = left + i64::from(column) * scale;
                        let y = y0 + inset + i64::try_from(row).unwrap_or_default() * scale;
                        paint(picture, x, y, x + scale, y + scale, MARK_INK_RGBA);
                    }
                }
            }
        }
    }
    debug_assert!(MARK_GLYPH_ROWS as usize == MARK_DIGIT_GLYPHS[0].len());
}

/// A marked picture as the look answers it: the base64 PNG in the frame.
pub(super) fn put_picture(answer: &mut Value, png: &[u8]) {
    if let Some(screenshot) = answer.get_mut("screenshot").and_then(Value::as_object_mut) {
        screenshot.insert(
            "data".into(),
            base64::engine::general_purpose::STANDARD.encode(png).into(),
        );
    }
}

/// A click by mark, resolved: the helper's element click and what it names.
#[derive(Debug, Clone)]
pub struct PinnedClick {
    pub params: Map<String, Value>,
    pub mark: usize,
    pub look: String,
    pub role: String,
    pub label: Option<String>,
    pub element_index: usize,
    pub app: String,
    /// The mark's rectangle in screen points, as the look placed it — what
    /// a walk rings on the frame after the press (plan D11), read from the
    /// table, never from the tree again.
    pub frame: zerocode_core::computer_use_protocol::render::Rect,
    /// The look's window, and the mark's rectangle from its top-left corner:
    /// where the press lands wherever that window stands now, which is what a
    /// covered press uncovers (t-12979).
    pub window_id: u64,
    pub local: zerocode_core::computer_use_protocol::render::Rect,
}

/// Turn `click --mark N --look L` into the element click on the look's
/// window, pinned by what the look saw.
pub fn pinned_click(params: &Value) -> Result<PinnedClick, ComputerUseError> {
    pinned_click_at(params, super::guard::stop_generation())
}

/// The app a marked look was of, while the look stands.
pub(super) fn app_of_look(look: &str) -> Option<String> {
    tables().get(look).map(|table| table.window.app.clone())
}

/// [`pinned_click`] under the stop `epoch` stands at now: the only door a
/// mark is pressed through.
pub(super) fn pinned_click_at(params: &Value, epoch: u64) -> Result<PinnedClick, ComputerUseError> {
    if params.get("drive").is_some_and(|v| !v.is_boolean()) {
        return Err(ComputerUseError::invalid_argument(
            "--drive must be a boolean",
        ));
    }
    if params.get("drive") == Some(&Value::Bool(true))
        && params.get("background") == Some(&Value::Bool(true))
    {
        return Err(ComputerUseError::invalid_argument(
            "--drive and --background cannot go together",
        ));
    }
    if params.get("foreground") == Some(&Value::Bool(true))
        && params.get("background") == Some(&Value::Bool(true))
    {
        return Err(ComputerUseError::invalid_argument(
            "--background cannot be combined with --foreground",
        ));
    }
    if let Some(speed) = params.get("speed")
        && speed
            .as_str()
            .is_none_or(|s| !zerocode_core::computer_use::DRIVE_SPEED_VALUES.contains(&s))
    {
        return Err(ComputerUseError::invalid_argument(
            "--speed must be human or fast",
        ));
    }
    let look = params
        .get("look")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mark = params
        .get("mark")
        .and_then(Value::as_u64)
        .and_then(|mark| usize::try_from(mark).ok())
        .unwrap_or_default();
    let held = tables();
    let table = held.get(look).ok_or_else(|| {
        ComputerUseError::new(
            error_code::ELEMENT_NOT_FOUND,
            format!("no marked look {look} (a newer look replaced it, or the window restarted); look again with --marks"),
        )
    })?;
    let caller_session = params.as_object().and_then(caller_session);
    if table.session.as_deref() != caller_session.as_deref() {
        return Err(ComputerUseError::new(
            error_code::ELEMENT_NOT_FOUND,
            format!("marked look {look} belongs to another session; look again with --marks"),
        ));
    }
    if cache::is_expired(table.made, Instant::now()) {
        return Err(ComputerUseError::new(
            error_code::ELEMENT_NOT_FOUND,
            format!(
                "marked look {look} is older than {} s; look again with --marks",
                cache::MAX_AGE.as_secs()
            ),
        ));
    }
    if table.epoch != epoch {
        return Err(ComputerUseError::new(
            error_code::ELEMENT_NOT_FOUND,
            format!(
                "marked look {look} was taken before the operator was stopped; look again with --marks"
            ),
        ));
    }
    let placed = mark
        .checked_sub(1)
        .and_then(|at| table.marks.get(at))
        .ok_or_else(|| {
            ComputerUseError::invalid_argument(format!(
                "mark {mark} is not on look {look} (1–{})",
                table.marks.len()
            ))
        })?;
    let is_guarded_key = params.get("expectedValueSha256").is_some() || params.get("key").is_some();
    if (params.get("value").is_some() || is_guarded_key)
        && !table
            .fields
            .iter()
            .any(|field| field.get("mark").and_then(Value::as_u64) == u64::try_from(mark).ok())
    {
        return Err(ComputerUseError::new(
            error_code::VALUE_NOT_SETTABLE,
            "the marked look did not read this control as a non-secret text field",
        ));
    }
    if is_guarded_key {
        if table.pixels.contains_key(&placed.element_index) {
            return Err(ComputerUseError::new(
                error_code::UNSUPPORTED_CAPABILITY,
                "guarded key delivery requires an accessibility-pinned field; no key was sent",
            ));
        }
        if table.window.window_id == 0 {
            return Err(ComputerUseError::new(
                error_code::WINDOW_NOT_FOUND,
                "guarded key delivery requires a positive pinned window id; no key was sent",
            ));
        }
        let Some(key) = params.get("key").and_then(Value::as_str) else {
            return Err(ComputerUseError::invalid_argument(
                "guarded mark press-key requires --key Return",
            ));
        };
        if !key.trim().eq_ignore_ascii_case("Return") {
            return Err(ComputerUseError::invalid_argument(
                "guarded mark press-key only supports --key Return",
            ));
        }
        let Some(sha) = params.get("expectedValueSha256").and_then(Value::as_str) else {
            return Err(ComputerUseError::invalid_argument(
                "guarded mark press-key requires --expected-sha256",
            ));
        };
        if sha.len() != 64 || !sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(ComputerUseError::invalid_argument(
                "--expected-sha256 must be 64 lowercase hex characters",
            ));
        }
    }
    let mut helper = Map::new();
    helper.insert("app".into(), format!("pid:{}", table.window.pid).into());
    helper.insert("windowId".into(), table.window.window_id.into());
    helper.insert("session".into(), MARK_SNAPSHOT_SESSION.into());
    helper.insert("noScreenshot".into(), true.into());
    helper.insert("deferObservation".into(), true.into());
    if let Some(line) = table.pixels.get(&placed.element_index) {
        helper.insert(
            "x".into(),
            (line.x + line.width / 2.0 - table.window_frame.x).into(),
        );
        helper.insert(
            "y".into(),
            (line.y + line.height / 2.0 - table.window_frame.y).into(),
        );
        helper.insert("ocrPin".into(), pixels::pin(line, table.window_frame));
        if let Some(kind) = zerocode_core::guarded::confirm_kind_of(&line.text) {
            helper.insert("confirming".into(), kind.as_str().into());
        }
    } else {
        helper.insert("elementIndex".into(), placed.element_index.into());
        placed.pin(MARK_PIN_TOLERANCE_POINTS).write(&mut helper);
    }
    if let Some(value) = params.get("value") {
        helper.insert("value".into(), value.clone());
        helper.insert("plainInputOnly".into(), true.into());
        helper.insert(
            "expectedPlainValue".into(),
            table
                .fields
                .iter()
                .find(|field| field.get("mark").and_then(Value::as_u64) == u64::try_from(mark).ok())
                .and_then(|field| field.get("value"))
                .cloned()
                .unwrap_or(Value::Null),
        );
    }
    for key in [
        "mouseButton",
        "clickCount",
        "modifiers",
        "confirming",
        "background",
        "drive",
        "speed",
        "key",
        "expectedValueSha256",
    ] {
        if let Some(value) = params.get(key) {
            helper.insert(key.into(), value.clone());
        }
    }
    Ok(PinnedClick {
        params: helper,
        mark,
        look: look.to_string(),
        role: placed.role.clone(),
        label: placed.label.clone(),
        element_index: placed.element_index,
        app: table.window.app.clone(),
        frame: placed.screen,
        window_id: table.window.window_id,
        local: placed.local,
    })
}

/// What a mark click answers: what it pressed, and the window its evidence
/// frame is taken by — not the tree or a picture (the caller looks again).
#[must_use]
pub fn click_answer(mut answer: Value, mark: &PinnedClick) -> Value {
    if let Some(snapshot) = answer.get_mut("snapshot").and_then(Value::as_object_mut) {
        snapshot.remove("treeText");
    }
    let plain_field = !mark.params.contains_key("ocrPin")
        && !mark.params.contains_key("value")
        && tables().get(&mark.look).is_some_and(|table| {
            table.fields.iter().any(|field| {
                field.get("mark").and_then(Value::as_u64) == u64::try_from(mark.mark).ok()
            })
        });
    if let Some(object) = answer.as_object_mut() {
        object.remove("screenshot");
        object.insert(
            "mark".into(),
            json!({ "mark": mark.mark, "look": mark.look, "role": mark.role, "label": mark.label,
                    "elementIndex": mark.element_index, "app": mark.app,
                    "frame": { "x": mark.frame.x, "y": mark.frame.y,
                               "width": mark.frame.width, "height": mark.frame.height } }),
        );
        if mark.params.contains_key("ocrPin")
            && let Some(metadata) = object.get_mut("mark").and_then(Value::as_object_mut)
        {
            metadata.remove("elementIndex");
            metadata.insert("source".into(), "ocr".into());
        }
        if plain_field {
            object.insert(
                "next".into(),
                format!(
                    "this mark is a non-secret text field; write directly with set-value --mark {} --look {} --value <text> (no second click needed)",
                    mark.mark, mark.look
                )
                .into(),
            );
        }
    }
    answer
}

/// A mark click the pin refused says which mark, in the model's words.
#[must_use]
pub fn click_refusal(error: ComputerUseError, mark: &PinnedClick) -> ComputerUseError {
    if error.code != error_code::ELEMENT_NOT_FOUND {
        return error;
    }
    let named = [Some(mark.role.as_str()), mark.label.as_deref()]
        .into_iter()
        .flatten()
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    ComputerUseError::new(
        error_code::ELEMENT_NOT_FOUND,
        format!(
            "mark {} ({named}) moved or changed since look {}; look again with --marks",
            mark.mark, mark.look
        ),
    )
}

#[cfg(test)]
mod tests;
