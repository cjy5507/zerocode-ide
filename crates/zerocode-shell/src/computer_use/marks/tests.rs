use serde_json::{Map, Value, json};
use zerocode_core::computer_use::{
    MARK_BADGE_BORDER_PX, MARK_BADGE_PAD_PX, MARK_DIGIT_GLYPHS, MARK_FILL_RGBA, MARK_GLYPH_COLUMNS,
    MARK_GLYPH_GAP_PX, MARK_GLYPH_ROWS, MARK_GLYPH_SCALE, MARK_INK_RGBA, MARK_PIN_TOLERANCE_POINTS,
    MARK_SNAPSHOT_SESSION,
};
use zerocode_core::computer_use_protocol::frame::ShotFrame;
use zerocode_core::computer_use_protocol::marks::{
    self as plan, DesktopWindow, ELEMENTS_KEY, ElementFace, MarkInput, PIN_CONTEXT_KEY,
    PIN_FRAME_KEY, PIN_NAME_KEY, PIN_SIGNATURE_KEY, PIN_TOLERANCE_KEY,
};
use zerocode_core::computer_use_protocol::render::Rect;

use super::*;
use crate::computer_use::screenshot_png::RgbaImage;

fn face(index: usize, role: &str, rect: (f64, f64, f64, f64), name: &str) -> ElementFace {
    ElementFace {
        index,
        role: role.into(),
        name: Some(name.into()),
        placeholder: None,
        plain_input: None,
        traits: Vec::new(),
        actions: vec!["AXPress".into()],
        x: rect.0,
        y: rect.1,
        width: rect.2,
        height: rect.3,
        signature: format!("{role}\u{1f}{name}"),
        visible: None,
        context: Some("Keypad".into()),
        near: None,
    }
}

/// A keypad of `count` 40-point buttons, four to a row.
fn keypad(count: usize) -> Vec<ElementFace> {
    (0..count)
        .map(|at| {
            let (column, row) = ((at % 4) as f64, (at / 4) as f64);
            face(
                at + 1,
                "AXButton",
                (10.0 + 44.0 * column, 40.0 + 44.0 * row, 40.0, 40.0),
                &format!("key {at}"),
            )
        })
        .collect()
}

fn picture(width: u32, height: u32, paint: impl Fn(u32, u32) -> [u8; 4]) -> RgbaImage {
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            pixels.extend_from_slice(&paint(x, y));
        }
    }
    RgbaImage::new(width, height, pixels).unwrap()
}

fn pixel(image: &RgbaImage, x: i64, y: i64) -> [u8; 4] {
    let at = ((y * i64::from(image.width) + x) * 4) as usize;
    image.pixels[at..at + 4].try_into().unwrap()
}

/// A test's own reader: each glyph cell of a badge, sampled and matched to
/// the digit table — the numbers as a model would see them.
fn read_badge(image: &RgbaImage, badge: &Rect, digits: usize) -> Option<usize> {
    let inset = i64::from(MARK_BADGE_BORDER_PX + MARK_BADGE_PAD_PX);
    let scale = i64::from(MARK_GLYPH_SCALE);
    let step = i64::from(MARK_GLYPH_COLUMNS * MARK_GLYPH_SCALE + MARK_GLYPH_GAP_PX);
    let (x0, y0) = (badge.x.round() as i64, badge.y.round() as i64);
    let mut number = 0;
    for at in 0..digits as i64 {
        let mut rows = [0u8; 7];
        for (row, bits) in rows.iter_mut().enumerate() {
            for column in 0..i64::from(MARK_GLYPH_COLUMNS) {
                let (x, y) = (
                    x0 + inset + at * step + column * scale,
                    y0 + inset + row as i64 * scale,
                );
                if pixel(image, x, y) == MARK_INK_RGBA {
                    *bits |= 1 << (i64::from(MARK_GLYPH_COLUMNS) - 1 - column);
                }
            }
        }
        number = number * 10 + MARK_DIGIT_GLYPHS.iter().position(|glyph| *glyph == rows)?;
    }
    Some(number)
}

#[test]
fn drawn_marks_read_back_as_their_numbers() {
    let faces = keypad(24);
    let window = Rect::new(0.0, 0.0, 200.0, 320.0);
    type Paint = Box<dyn Fn(u32, u32) -> [u8; 4]>;
    let backgrounds: [(&str, Paint); 3] = [
        ("white", Box::new(|_, _| [255, 255, 255, 255])),
        ("black", Box::new(|_, _| [0, 0, 0, 255])),
        (
            "noise",
            Box::new(|x, y| {
                let mut seed =
                    (x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663)).wrapping_add(1);
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let [a, b, c, _] = seed.to_le_bytes();
                [a, b, c, 255]
            }),
        ),
    ];
    for scale in [1.6, 1280.0 / 1512.0] {
        let size = (
            (window.width * scale) as u32,
            (window.height * scale) as u32,
        );
        let planned = plan::plan(&MarkInput {
            faces: &faces,
            window,
            frame: ShotFrame::new((0.0, 0.0), scale).unwrap(),
            picture: size,
            occluders: Vec::new(),
        });
        assert_eq!(planned.marks.len(), 24, "{scale}");
        for (name, paint) in &backgrounds {
            let mut image = picture(size.0, size.1, paint);
            draw(&mut image, &planned.marks);
            for mark in &planned.marks {
                let digits = plan::digits(mark.mark).len();
                assert_eq!(
                    read_badge(&image, &mark.badge_px, digits),
                    Some(mark.mark),
                    "{name} at {scale}"
                );
                let (x0, y0, x1, y1) = edges(&mark.badge_px);
                for y in y0..y1 {
                    for x in x0..x1 {
                        let seen = pixel(&image, x, y);
                        assert!(
                            seen == MARK_FILL_RGBA || seen == MARK_INK_RGBA,
                            "{name}: a badge is fill and ink only"
                        );
                    }
                }
            }
        }
    }
    assert_eq!(MARK_GLYPH_ROWS as usize, MARK_DIGIT_GLYPHS[0].len());
}

fn app_answer(faces: &[ElementFace], app: &str) -> Value {
    json!({
        "snapshot": {
            "id": "S1",
            "app": { "name": app, "bundleId": null, "pid": 4321 },
            "window": { "id": 77, "title": "Keys", "x": 100, "y": 50, "width": 200, "height": 320 },
            "treeText": "App=x",
            ELEMENTS_KEY: faces,
        },
        "screenshot": { "data": "", "width": 320, "height": 512, "scale": 1.6 },
    })
}

fn no_helper() -> impl FnMut(&str, Value) -> Result<Value, ComputerUseError> {
    |method: &str, _params: Value| panic!("no helper call expected, got {method}")
}

/// The stop the fixtures' looks begin under and their clicks are pressed
/// under. The window's own count moves with every test that stops the
/// operator, so these tests never read it.
const FIXTURE_EPOCH: u64 = 0;

fn pinned_click(params: &Value) -> Result<PinnedClick, ComputerUseError> {
    pinned_click_at(params, FIXTURE_EPOCH)
}

fn shot<'a>(
    clean: &'a RgbaImage,
    fingerprint: u64,
    placed: ShotFrame,
    place: &'a str,
) -> Picture<'a> {
    Picture {
        clean,
        fingerprint,
        placed,
        place,
        text: None,
        epoch: FIXTURE_EPOCH,
    }
}

#[test]
fn a_mark_click_is_the_pinned_element_of_the_looks_own_window() {
    let faces = keypad(8);
    let answer = app_answer(&faces, "Calculator-click");
    let placed = ShotFrame::new((100.0, 50.0), 1.6).unwrap();
    let clean = picture(320, 512, |_, _| [255, 255, 255, 255]);
    let mut params = Map::new();
    params.insert("app".into(), "Calculator-click".into());
    let marked = mark_look(
        &params,
        &answer,
        &shot(&clean, 1, placed, "place-click"),
        None,
        &mut no_helper(),
    );
    let look = marked.answer["lookId"].as_str().unwrap().to_string();
    assert!(marked.png.is_some(), "the picture carries the badges");
    assert_eq!(marked.answer["items"].as_array().unwrap().len(), 8);
    let third = &marked.answer["items"][2];
    let click = pinned_click(&json!({ "mark": 3, "look": look, "mouseButton": "left", "clickCount": 1,
                                      "modifiers": "shift", "confirming": "delete", "viewer": "zo-1" }))
        .unwrap();
    assert_eq!(click.params["app"], "pid:4321");
    assert_eq!(click.params["windowId"], 77);
    assert_eq!(click.params["elementIndex"], third["elementIndex"]);
    assert_eq!(click.params["session"], MARK_SNAPSHOT_SESSION);
    assert_eq!(click.params["noScreenshot"], true);
    assert_eq!(click.params["deferObservation"], true);
    assert_eq!(click.params[PIN_TOLERANCE_KEY], MARK_PIN_TOLERANCE_POINTS);
    assert_eq!(click.params[PIN_SIGNATURE_KEY], "AXButton\u{1f}key 2");
    assert_eq!(click.params[PIN_NAME_KEY], "key 2");
    assert_eq!(click.params[PIN_CONTEXT_KEY], "Keypad");
    assert_eq!(
        click.params[PIN_FRAME_KEY],
        json!({ "x": 98.0, "y": 40.0, "width": 40.0, "height": 40.0 }),
        "the window-local frame"
    );
    for key in ["mouseButton", "clickCount", "modifiers", "confirming"] {
        assert!(click.params.contains_key(key), "{key} is carried");
    }
    assert!(!click.params.contains_key("viewer") && !click.params.contains_key("look"));
    let beyond = pinned_click(&json!({ "mark": 9, "look": look })).unwrap_err();
    assert_eq!(beyond.code, "invalid_argument");
    assert!(beyond.message.contains("1–8"), "{}", beyond.message);
    let unknown = pinned_click(&json!({ "mark": 1, "look": "0.0" })).unwrap_err();
    assert_eq!(unknown.code, "element_not_found");
}

/// A `parallel` reads as many apps at once as its groups, each a marked look
/// if the agent asks, and presses by those marks in a later request. The
/// looks of every agent and pane are kept in one table: it held eight — the
/// batches a `parallel` once held — and a ninth look pushed the first out
/// before its mark was pressed (2026-11-16). After more looks than a
/// `parallel` works on at once, the first one's marks are still pressed.
#[test]
fn the_marks_of_a_look_are_pressed_after_as_many_looks_as_a_parallel_makes() {
    let faces = keypad(4);
    let placed = ShotFrame::new((100.0, 50.0), 1.6).unwrap();
    let clean = picture(320, 512, |_, _| [255, 255, 255, 255]);
    let looks: Vec<String> = (0..=crate::agent_tools_runtime::PARALLEL_AT_ONCE)
        .map(|at| {
            let app = format!("Many-{at}");
            let place = format!("place-many-{at}");
            let mut params = Map::new();
            params.insert("app".into(), app.as_str().into());
            let marked = mark_look(
                &params,
                &app_answer(&faces, &app),
                &shot(&clean, 9_000 + at as u64, placed, &place),
                None,
                &mut no_helper(),
            );
            marked.answer["lookId"]
                .as_str()
                .expect("a marked look has an id")
                .to_string()
        })
        .collect();
    let first = pinned_click(&json!({ "mark": 1, "look": looks[0] }))
        .unwrap_or_else(|why| panic!("the first look was pushed out: {}", why.message));
    assert_eq!(first.params["elementIndex"], 1);
    let last = pinned_click(&json!({ "mark": 4, "look": looks[looks.len() - 1] })).unwrap();
    assert_eq!(last.params["elementIndex"], 4);
}

/// What the table of kept looks can come to. A kept look holds no picture —
/// its marks' places and words — so with names as long as a legend line a
/// full look (`MARK_CAP` marks) stays under 64 KiB, and the whole table
/// (`MARK_LOOKS_KEPT` looks, every one of them full) under 16 MiB.
#[test]
fn a_kept_look_holds_its_marks_places_and_words_and_no_picture() {
    use zerocode_core::computer_use::{MARK_CAP, MARK_LOOKS_KEPT};
    let faces: Vec<ElementFace> = keypad(24)
        .into_iter()
        .map(|mut face| {
            let name = format!("a control whose name fills a legend line {:02}", face.index);
            face.signature = format!("{}\u{1f}{name}", face.role);
            face.name = Some(name);
            face
        })
        .collect();
    let placed = ShotFrame::new((100.0, 50.0), 1.6).unwrap();
    let clean = picture(320, 512, |_, _| [255, 255, 255, 255]);
    let mut params = Map::new();
    params.insert("app".into(), "Weigh".into());
    let marked = mark_look(
        &params,
        &app_answer(&faces, "Weigh"),
        &shot(&clean, 9_900, placed, "place-weigh"),
        None,
        &mut no_helper(),
    );
    let look = marked.answer["lookId"].as_str().unwrap();
    let (marks, bytes) = {
        let held = tables();
        let table = held.get(look).expect("the look is kept");
        let bytes: usize = table
            .marks
            .iter()
            .map(|mark| {
                std::mem::size_of_val(mark)
                    + mark.role.len()
                    + mark.label.as_ref().map_or(0, String::len)
                    + mark.signature.len()
                    + mark.name.len()
                    + mark.context.len()
            })
            .sum();
        (table.marks.len(), bytes)
    };
    assert!(marks > 0, "the look placed no mark");
    let a_full_look = bytes / marks * MARK_CAP;
    assert!(
        a_full_look < 64 * 1024,
        "a full look holds {a_full_look} bytes"
    );
    assert!(
        a_full_look * MARK_LOOKS_KEPT < 16 * 1024 * 1024,
        "the table of kept looks comes to {} bytes",
        a_full_look * MARK_LOOKS_KEPT
    );
}

#[test]
fn a_marked_value_is_bound_to_the_observed_field_and_its_old_value() {
    let mut field = face(3, "AXTextField", (10.0, 50.0, 130.0, 30.0), "Query");
    field.plain_input = Some("before".into());
    let clean = picture(320, 512, |_, _| [255, 255, 255, 255]);
    let placed = ShotFrame::new((100.0, 50.0), 1.6).unwrap();
    let marked = mark_look(
        &json!({"app": "Editor"}).as_object().unwrap().clone(),
        &app_answer(&[field], "Editor"),
        &shot(&clean, 41, placed, "input-pin"),
        None,
        &mut no_helper(),
    );
    assert_eq!(marked.answer["fields"][0]["secret"], false);
    let pinned =
        pinned_click(&json!({"look": marked.answer["lookId"], "mark": 1, "value": "after"}))
            .unwrap();
    assert_eq!(pinned.params["plainInputOnly"], true);
    assert_eq!(pinned.params["expectedPlainValue"], "before");
    assert_eq!(pinned.params["value"], "after");
    assert_eq!(pinned.params["elementIndex"], 3);
}

#[test]
fn a_button_cannot_be_written_even_when_a_caller_supplies_a_value() {
    let clean = picture(320, 512, |_, _| [255, 255, 255, 255]);
    let placed = ShotFrame::new((100.0, 50.0), 1.6).unwrap();
    let marked = mark_look(
        &json!({"app": "Editor"}).as_object().unwrap().clone(),
        &app_answer(&keypad(1), "Editor"),
        &shot(&clean, 42, placed, "not-input"),
        None,
        &mut no_helper(),
    );
    assert_eq!(
        pinned_click(&json!({"look": marked.answer["lookId"], "mark": 1, "value": "after"}))
            .unwrap_err()
            .code,
        "value_not_settable"
    );
}

#[test]
fn identical_pixels_do_not_reuse_a_fields_changed_value() {
    let mut field = face(3, "AXTextField", (10.0, 50.0, 130.0, 30.0), "Query");
    field.plain_input = Some("before".into());
    let clean = picture(320, 512, |_, _| [255, 255, 255, 255]);
    let placed = ShotFrame::new((100.0, 50.0), 1.6).unwrap();
    let params = json!({"app": "Editor"}).as_object().unwrap().clone();
    let first = mark_look(
        &params,
        &app_answer(&[field.clone()], "Editor"),
        &shot(&clean, 44, placed, "changed-field"),
        None,
        &mut no_helper(),
    );
    field.plain_input = Some("after".into());
    let second = mark_look(
        &params,
        &app_answer(&[field], "Editor"),
        &shot(&clean, 44, placed, "changed-field"),
        None,
        &mut no_helper(),
    );
    assert_ne!(first.answer["lookId"], second.answer["lookId"]);
    assert_eq!(second.answer["fields"][0]["value"], "after");
}

/// A field record says whether its element held the keyboard focus in the
/// same snapshot that read it — the helper's own `focusedElementId` — and says
/// it of no other look: focus is never carried from one look to the next, not
/// even by the table kept for identical pixels.
#[test]
fn a_field_record_says_whether_its_element_held_the_focus_in_the_look_that_read_it() {
    let mut query = face(3, "AXTextField", (10.0, 50.0, 130.0, 30.0), "Query");
    query.plain_input = Some(String::new());
    let mut notes = face(4, "AXTextField", (10.0, 90.0, 130.0, 30.0), "Notes");
    notes.plain_input = Some("held".into());
    let go = face(5, "AXButton", (10.0, 130.0, 60.0, 30.0), "Go");
    let clean = picture(320, 512, |_, _| [255, 255, 255, 255]);
    let placed = ShotFrame::new((100.0, 50.0), 1.6).unwrap();
    let params = json!({"app": "Editor"}).as_object().unwrap().clone();
    let look = |focused: Option<Value>| {
        let mut answer = app_answer(&[query.clone(), notes.clone(), go.clone()], "Editor");
        if let Some(focused) = focused {
            answer["snapshot"]["focusedElementId"] = focused;
        }
        mark_look(
            &params,
            &answer,
            &shot(&clean, 45, placed, "focused-field"),
            None,
            &mut no_helper(),
        )
        .answer
    };
    // Which of the two fields the look says held the focus, by their words.
    let focused = |answer: &Value| -> Vec<(String, Value)> {
        answer["fields"]
            .as_array()
            .expect("fields")
            .iter()
            .map(|field| {
                (
                    field["label"].as_str().expect("a label").to_string(),
                    field["focused"].clone(),
                )
            })
            .collect()
    };
    let says = |query: bool, notes: bool| {
        vec![
            ("Query".to_string(), json!(query)),
            ("Notes".to_string(), json!(notes)),
        ]
    };

    let on_query = look(Some(json!(3)));
    assert_eq!(focused(&on_query), says(true, false));
    let on_notes = look(Some(json!(4)));
    assert_eq!(focused(&on_notes), says(false, true));
    assert_ne!(
        on_query["lookId"], on_notes["lookId"],
        "identical pixels, another focus: another look, not the table kept for the first"
    );
    // The focus is a control that is no field, nothing, or unsaid: no field has it.
    for elsewhere in [Some(json!(5)), Some(Value::Null), Some(json!(99)), None] {
        assert_eq!(
            focused(&look(elsewhere.clone())),
            says(false, false),
            "{elsewhere:?}"
        );
    }
    // The focus names the helper's element, not the look's number for a mark:
    // element 3 is the first field, whose mark is 1 — mark 3 is the button.
    let marks: Vec<u64> = on_query["fields"]
        .as_array()
        .expect("fields")
        .iter()
        .map(|field| field["mark"].as_u64().expect("a mark"))
        .collect();
    assert_eq!(marks, [1, 2]);
}

#[test]
fn an_older_helper_cannot_turn_unpinned_ocr_into_clickable_marks() {
    let clean = picture(320, 512, |_, _| [255, 255, 255, 255]);
    let placed = ShotFrame::new((100.0, 50.0), 1.6).unwrap();
    let marked = mark_look(
        &json!({"app": "Canvas"}).as_object().unwrap().clone(),
        &app_answer(&[], "Canvas"),
        &shot(&clean, 45, placed, "old-helper"),
        None,
        &mut |_, _| {
            Ok(
                json!({"lines": [{"text": "Next", "confidence": 0.99, "x": 120, "y": 100, "width": 60, "height": 20}]}),
            )
        },
    );
    assert!(marked.answer["items"].as_array().unwrap().is_empty());
}

fn captured_ocr_reading(text: &str) -> Value {
    json!({
        "capturedFrame": true,
        "pixelTextPins": true,
        "lines": [{
            "text": text,
            "confidence": 0.95,
            "x": 120,
            "y": 100,
            "width": 90,
            "height": 30,
        }],
    })
}

#[test]
fn an_empty_accessibility_tree_reads_the_already_captured_frame_and_pins_ocr_clicks() {
    let clean = picture(320, 512, |_, _| [255, 255, 255, 255]);
    let placed = ShotFrame::new((100.0, 50.0), 1.6).unwrap();
    let mut called = Vec::new();
    let marked = mark_look(
        &json!({"app": "Canvas", "noScreenshot": true})
            .as_object()
            .unwrap()
            .clone(),
        &app_answer(&[], "Canvas"),
        &shot(&clean, 43, placed, "ocr-pin"),
        None,
        &mut |method, params| {
            called.push((method.to_string(), params));
            Ok(captured_ocr_reading("Next view"))
        },
    );
    assert_eq!(called.len(), 1);
    assert_eq!(called[0].0, "readText");
    assert!(called[0].1.get("capturedFrame").is_some());
    assert_eq!(marked.answer["perception"], "accessibility+ocr");
    assert_eq!(marked.answer["items"][0]["source"], "ocr");
    let pinned = pinned_click(&json!({"look": marked.answer["lookId"], "mark": 1})).unwrap();
    assert_eq!(pinned.params["ocrPin"]["text"], "Next view");
    assert_eq!(pinned.params["windowId"], 77);
    assert_eq!(pinned.params["x"], 65.0);
    assert!(!pinned.params.contains_key("elementIndex"));
    assert!(marked.answer["fields"].as_array().unwrap().is_empty());
}

/// A look keeps a table's numbers only for the very pixels they were drawn
/// on: another screen at the same place — another app come to the front —
/// is walked again, never served an old window's badges.
#[test]
fn a_look_keeps_its_numbers_only_for_the_very_same_picture() {
    let faces = keypad(4);
    let answer = app_answer(&faces, "Calculator-same");
    let placed = ShotFrame::new((100.0, 50.0), 1.6).unwrap();
    let clean = picture(320, 512, |_, _| [255, 255, 255, 255]);
    let mut params = Map::new();
    params.insert("app".into(), "Calculator-same".into());
    let first = mark_look(
        &params,
        &answer,
        &shot(&clean, 7, placed, "place-same"),
        None,
        &mut no_helper(),
    );
    let again = mark_look(
        &params,
        &answer,
        &shot(&clean, 7, placed, "place-same"),
        None,
        &mut no_helper(),
    );
    assert_eq!(
        again.answer["lookId"], first.answer["lookId"],
        "the same pixels: the same numbers, with no walk"
    );
    assert_eq!(again.answer["sameAsLastLook"], true);
    assert_eq!(again.png, first.png, "drawn again on the new clean frame");
    let changed = mark_look(
        &params,
        &answer,
        &shot(&clean, 8, placed, "place-same"),
        None,
        &mut no_helper(),
    );
    assert_ne!(
        changed.answer["lookId"], first.answer["lookId"],
        "other pixels at the same place: a new walk"
    );
    assert!(changed.answer.get("sameAsLastLook").is_none());
    let other = mark_look(
        &params,
        &answer,
        &shot(&clean, 7, placed, "place-other"),
        None,
        &mut no_helper(),
    );
    assert_ne!(
        other.answer["lookId"], first.answer["lookId"],
        "a table for another place is not this one's"
    );
}

fn list(rows: &[Value]) -> Result<Vec<DesktopWindow>, ComputerUseError> {
    Ok(rows.iter().filter_map(DesktopWindow::from_row).collect())
}

/// A stop moves the window's stop count (t-59372): a look taken before it is
/// never pressed after it, however young — the screen it read may have
/// changed under the person's hand.
#[test]
fn a_look_taken_before_a_stop_is_never_pressed_after_it() {
    let clean = picture(320, 512, |_, _| [255, 255, 255, 255]);
    let placed = ShotFrame::new((100.0, 50.0), 1.6).unwrap();
    let marked = mark_look(
        &json!({"app": "Stopped-before"})
            .as_object()
            .unwrap()
            .clone(),
        &app_answer(&keypad(2), "Stopped-before"),
        &Picture {
            epoch: 41,
            ..shot(&clean, 61, placed, "stop-before")
        },
        None,
        &mut no_helper(),
    );
    let click = json!({"look": marked.answer["lookId"], "mark": 1});
    assert!(
        pinned_click_at(&click, 41).is_ok(),
        "pressed under the stop it was taken under"
    );
    let refused = pinned_click_at(&click, 42).unwrap_err();
    assert_eq!(refused.code, "element_not_found");
    assert!(refused.message.contains("stopped"), "{}", refused.message);
}

/// The same pixels seen after a stop are walked again and numbered anew
/// (t-59372): a kept table serves only a look under the stop it was made
/// under, so an old look's id never comes back to life — neither for an
/// app's look nor for a desktop look of the very same picture.
#[test]
fn the_same_pixels_seen_after_a_stop_are_numbered_anew() {
    let answer = app_answer(&keypad(4), "Same-after-stop");
    let placed = ShotFrame::new((100.0, 50.0), 1.6).unwrap();
    let clean = &picture(320, 512, |_, _| [255, 255, 255, 255]);
    let params = json!({"app": "Same-after-stop"})
        .as_object()
        .unwrap()
        .clone();
    let under = move |epoch| Picture {
        epoch,
        ..shot(clean, 71, placed, "same-after-stop")
    };
    let before = mark_look(&params, &answer, &under(51), None, &mut no_helper());
    let after = mark_look(&params, &answer, &under(52), None, &mut no_helper());
    assert_ne!(after.answer["lookId"], before.answer["lookId"]);
    assert!(after.answer.get("sameAsLastLook").is_none());
    let old = json!({"look": before.answer["lookId"], "mark": 1});
    let new = json!({"look": after.answer["lookId"], "mark": 1});
    assert!(pinned_click_at(&old, 52).is_err());
    assert!(pinned_click_at(&new, 52).is_ok());
    let desktop = mark_look(&Map::new(), &answer, &under(53), None, &mut no_helper());
    assert_ne!(
        desktop.answer["lookId"], after.answer["lookId"],
        "a desktop look after another stop is not served the kept numbers"
    );
}

#[test]
fn desktop_marks_skip_zerocodes_own_windows_and_say_why_when_none_is_left() {
    let faces = vec![
        face(1, "AXButton", (20.0, 20.0, 60.0, 24.0), "Under"),
        face(2, "AXButton", (600.0, 20.0, 60.0, 24.0), "Clear"),
        face(3, "AXButton", (600.0, 400.0, 60.0, 24.0), "Menu covers"),
    ];
    let window = json!({ "id": 9, "title": "Mail", "app": { "name": "Mail", "pid": 30 }, "x": 100, "y": 100, "width": 800, "height": 600, "own": false, "layer": 0, "alpha": 1.0 });
    let own = json!({ "id": 1, "title": "ZeroCode", "app": { "name": "ZeroCode", "pid": 10 }, "x": 0, "y": 0, "width": 400, "height": 400, "own": true, "layer": 0, "alpha": 1.0 });
    let menu = json!({ "id": 5, "title": "", "app": { "name": "Mail", "pid": 30 }, "x": 650, "y": 450, "width": 200, "height": 300, "own": false, "layer": 101, "alpha": 1.0 });
    let rows = [menu.clone(), own.clone(), window.clone()];
    let walked = json!({ "snapshot": { "id": "S", "app": { "name": "Mail", "pid": 30 },
        "window": { "id": 9, "x": 100, "y": 100, "width": 800, "height": 600 }, ELEMENTS_KEY: faces } });
    let desk = ShotFrame::new((0.0, 0.0), 1280.0 / 1512.0).unwrap();
    let clean = picture(1280, 831, |_, _| [240, 240, 240, 255]);
    let mut asked = Vec::new();
    let mut call = |method: &str, params: Value| -> Result<Value, ComputerUseError> {
        asked.push((method.to_string(), params.clone()));
        Ok(match method {
            "listAllWindows" => json!({ "windows": rows }),
            "getAppState" => walked.clone(),
            other => panic!("unexpected {other}"),
        })
    };
    let before = desktop_windows(&mut call);
    let marked = mark_look(
        &Map::new(),
        &json!({}),
        &shot(&clean, 1, desk, "desk-own"),
        Some(before),
        &mut call,
    );
    let indexes: Vec<u64> = marked.answer["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["elementIndex"].as_u64().unwrap())
        .collect();
    assert_eq!(
        indexes,
        vec![2],
        "under ZeroCode's window and under the menu: hidden: {}",
        marked.answer
    );
    let lists: Vec<&Value> = asked
        .iter()
        .filter(|(method, _)| method == "listAllWindows")
        .map(|(_, params)| params)
        .collect();
    assert_eq!(lists.len(), 2, "before the picture and after the walk");
    assert!(
        lists.iter().all(|params| params["everyLayer"] == true),
        "every layer covers"
    );
    let (_, walk) = asked
        .iter()
        .find(|(method, _)| method == "getAppState")
        .unwrap();
    assert_eq!(walk["app"], "pid:30");
    assert_eq!(walk["windowId"], 9, "the document window, not its menu");
    assert_eq!(walk["session"], MARK_SNAPSHOT_SESSION);
    assert_eq!(walk["noScreenshot"], true);
    assert_eq!(walk["elementFrames"], true);

    let none = mark_look(
        &Map::new(),
        &json!({}),
        &shot(&clean, 2, desk, "desk-alone"),
        Some(list(std::slice::from_ref(&own))),
        &mut no_helper(),
    );
    assert!(
        none.answer["unavailable"]
            .as_str()
            .unwrap()
            .starts_with("window_not_found"),
        "{}",
        none.answer
    );
    assert!(none.png.is_none());
    // ZeroCode fills the screen and Mail sits whole behind it: nothing of
    // Mail is on the picture, so it is not walked at all.
    let filling = json!({ "id": 1, "title": "ZeroCode", "app": { "name": "ZeroCode", "pid": 10 }, "x": 0, "y": 0, "width": 1512, "height": 982, "own": true, "layer": 0, "alpha": 1.0 });
    let hidden = mark_look(
        &Map::new(),
        &json!({}),
        &shot(&clean, 5, desk, "desk-hidden"),
        Some(list(&[filling, window.clone()])),
        &mut no_helper(),
    );
    assert!(
        hidden.answer["unavailable"]
            .as_str()
            .unwrap()
            .starts_with("window_not_found"),
        "a window hidden whole is not walked: {}",
        hidden.answer
    );
    let unlisted = mark_look(
        &Map::new(),
        &json!({}),
        &shot(&clean, 3, desk, "desk-unlisted"),
        Some(Err(ComputerUseError::new("accessibility_error", "no list"))),
        &mut no_helper(),
    );
    assert_eq!(
        unlisted.answer["unavailable"],
        "accessibility_error: no list"
    );

    let mut refused = |method: &str, _: Value| -> Result<Value, ComputerUseError> {
        match method {
            "listAllWindows" => Ok(json!({ "windows": [window.clone()] })),
            _ => Err(ComputerUseError::new("app_blocked", "not that one")),
        }
    };
    let blocked = mark_look(
        &Map::new(),
        &json!({}),
        &shot(&clean, 4, desk, "desk-blocked"),
        Some(list(std::slice::from_ref(&window))),
        &mut refused,
    );
    assert_eq!(
        blocked.answer["unavailable"], "app_blocked: not that one",
        "a look never fails because of its marks"
    );

    // The window moved after the picture: the list before it and the list
    // after the walk disagree, even though the walk agrees with the second.
    let moved_row = json!({ "id": 9, "title": "Mail", "app": { "name": "Mail", "pid": 30 }, "x": 300, "y": 100, "width": 800, "height": 600, "own": false });
    let moved_walk = json!({ "snapshot": { "id": "S", "app": { "name": "Mail", "pid": 30 },
        "window": { "id": 9, "x": 300, "y": 100, "width": 800, "height": 600 }, ELEMENTS_KEY: [] } });
    let mut raced = |method: &str, _: Value| -> Result<Value, ComputerUseError> {
        Ok(match method {
            "listAllWindows" => json!({ "windows": [moved_row.clone()] }),
            _ => moved_walk.clone(),
        })
    };
    let stale = mark_look(
        &Map::new(),
        &json!({}),
        &shot(&clean, 5, desk, "desk-moved"),
        Some(list(std::slice::from_ref(&window))),
        &mut raced,
    );
    assert!(
        stale.answer["unavailable"]
            .as_str()
            .unwrap()
            .starts_with("window_stale"),
        "{}",
        stale.answer
    );
}

#[test]
fn a_mark_click_answers_what_it_pressed_and_keeps_the_window_for_evidence() {
    let click = PinnedClick {
        params: Map::new(),
        mark: 7,
        look: "1.2".into(),
        role: "button".into(),
        label: Some("Save".into()),
        element_index: 12,
        app: "TextEdit".into(),
        frame: zerocode_core::computer_use_protocol::render::Rect::new(10.0, 20.0, 30.0, 40.0),
        window_id: 3,
        local: zerocode_core::computer_use_protocol::render::Rect::new(5.0, 5.0, 30.0, 40.0),
    };
    let answered = click_answer(
        json!({ "snapshot": { "window": { "id": 3 }, "treeText": "long" }, "screenshot": { "data": "x" },
                "action": { "path": "accessibility" } }),
        &click,
    );
    assert!(answered["snapshot"].get("treeText").is_none() && answered.get("screenshot").is_none());
    assert_eq!(
        answered.pointer("/snapshot/window/id"),
        Some(&json!(3)),
        "evidence frames by the window"
    );
    assert_eq!(answered["mark"]["label"], "Save");
    assert_eq!(
        answered["mark"]["frame"],
        json!({ "x": 10.0, "y": 20.0, "width": 30.0, "height": 40.0 }),
        "the pressed mark's rectangle rides the answer, for the walk's ring"
    );
    let refused = click_refusal(
        ComputerUseError::new("element_not_found", "element 12 is no longer…"),
        &click,
    );
    assert_eq!(
        refused.message,
        "mark 7 (button Save) moved or changed since look 1.2; look again with --marks"
    );
    let other = click_refusal(
        ComputerUseError::new("stopped", "the operator is stopped"),
        &click,
    );
    assert_eq!(other.code, "stopped", "only the pin's refusal is rewritten");
}

/// Behind the person nothing is uncovered, so a mark under something is told
/// so: "moved or changed" sent an agent back to look at the same place. In
/// front the window list says whose window it is, and the helper's own words,
/// which may name what that window shows, are not repeated.
#[test]
fn a_mark_covered_behind_the_person_is_told_so() {
    let mut click = PinnedClick {
        params: Map::from_iter([("background".to_string(), json!(true))]),
        mark: 7,
        look: "1.2".into(),
        role: "button".into(),
        label: Some("Save".into()),
        element_index: 12,
        app: "TextEdit".into(),
        frame: zerocode_core::computer_use_protocol::render::Rect::new(10.0, 20.0, 30.0, 40.0),
        window_id: 3,
        local: zerocode_core::computer_use_protocol::render::Rect::new(5.0, 5.0, 30.0, 40.0),
    };
    let said = |click: &PinnedClick, words: &str| {
        let refused = click_refusal(ComputerUseError::new("element_not_found", words), click);
        assert_eq!(refused.code, "element_not_found");
        refused.message
    };
    let covered = "element 12 is covered at its centre by AXSheet Open; look again with --marks";
    assert_eq!(
        said(&click, covered),
        "mark 7 (button Save) is covered at its centre by AXSheet Open; look again with --marks"
    );
    let moved = "mark 7 (button Save) moved or changed since look 1.2; look again with --marks";
    assert_eq!(said(&click, "element 12 is no longer the control"), moved);
    click.params.clear();
    assert_eq!(said(&click, covered), moved);
}

#[test]
fn a_marked_look_keeps_the_clean_frame_for_the_diff() {
    use base64::Engine as _;
    let faces = keypad(4);
    let clean = picture(320, 512, |_, _| [250, 250, 250, 255])
        .encode()
        .unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(&clean);
    let mut answer = app_answer(&faces, "Calculator-diff");
    answer["screenshot"]["data"] = data.clone().into();
    let mut call = |method: &str, params: Value| -> Result<Value, ComputerUseError> {
        assert_eq!(method, "getAppState");
        assert_eq!(
            params["elementFrames"], true,
            "a marked look asks for the faces"
        );
        Ok(answer.clone())
    };
    let mut params = Map::new();
    params.insert("app".into(), "Calculator-diff".into());
    params.insert("viewer".into(), "marks-diff-test".into());
    params.insert("diff".into(), true.into());
    params.insert("marks".into(), true.into());
    let memory = crate::computer_use::eye::Memory::new();
    let mut pause = |_: std::time::Duration| panic!("a look without --settle does not wait");
    let first = crate::computer_use::observe::observe_with(&params, &memory, &mut call, &mut pause)
        .unwrap();
    assert_ne!(
        first["screenshot"]["data"], data,
        "the agent is shown the marked picture"
    );
    let second =
        crate::computer_use::observe::observe_with(&params, &memory, &mut call, &mut pause)
            .unwrap();
    assert_eq!(
        second["changed"],
        json!([]),
        "the badges are not a change: the diff's baseline is the clean frame"
    );
    assert_eq!(second["marks"]["sameAsLastLook"], true);
    assert_eq!(second["marks"]["lookId"], first["marks"]["lookId"]);
}

/// What the badges cost on a real frame — the work `--no-screenshot` skips.
///
/// Not part of the gate: it needs a frame a real look left on disk, named by
/// `ZEROCODE_MARK_BENCH_PNG`, and how many badges to draw in
/// `ZEROCODE_MARK_BENCH_MARKS`. Run it with `--ignored` beside a capture.
#[test]
#[ignore = "measures a real frame named by the environment"]
fn what_drawing_the_badges_costs_on_a_real_frame() {
    let Ok(path) = std::env::var("ZEROCODE_MARK_BENCH_PNG") else {
        panic!("ZEROCODE_MARK_BENCH_PNG names a png a real marked look left");
    };
    let count: usize = std::env::var("ZEROCODE_MARK_BENCH_MARKS")
        .ok()
        .and_then(|marks| marks.parse().ok())
        .unwrap_or(99);
    let bytes = std::fs::read(&path).expect("the frame");
    let rounds = 20;

    let began = std::time::Instant::now();
    for _ in 0..rounds {
        crate::computer_use::compare::decode_png(&bytes).expect("a frame decodes");
    }
    let decode = began.elapsed() / rounds;

    let clean = crate::computer_use::compare::decode_png(&bytes).expect("a frame decodes");
    let marks: Vec<plan::PlacedMark> = (1..=count)
        .map(|mark| {
            #[allow(clippy::cast_precision_loss)]
            let at = (mark % 30) as f64 * 24.0;
            #[allow(clippy::cast_precision_loss)]
            let down = (mark / 30) as f64 * 24.0;
            plan::PlacedMark {
                mark,
                element_index: mark,
                role: "button".into(),
                label: None,
                screen: Rect::new(at, down, 16.0, 16.0),
                local: Rect::new(at, down, 16.0, 16.0),
                signature: String::new(),
                name: String::new(),
                context: String::new(),
                near: String::new(),
                in_page: false,
                element_px: Rect::new(at, down, 16.0, 16.0),
                badge_px: Rect::new(at, down, 14.0, 12.0),
            }
        })
        .collect();

    let began = std::time::Instant::now();
    for _ in 0..rounds {
        let mut picture = clean.clone();
        draw(&mut picture, &marks);
        picture.encode().expect("a marked frame encodes");
    }
    let drawn = began.elapsed() / rounds;

    println!(
        "frame {}x{} · {count} badges · decode {:.1} ms · clone+draw+encode {:.1} ms · both {:.1} ms",
        clean.width,
        clean.height,
        decode.as_secs_f64() * 1_000.0,
        drawn.as_secs_f64() * 1_000.0,
        (decode + drawn).as_secs_f64() * 1_000.0,
    );
}

#[test]
fn pinned_click_preserves_drive_and_speed_for_ax_ocr_and_set_value_and_rejects_conflicts() {
    let mut ax_field = face(4, "AXTextField", (40.0, 80.0, 180.0, 32.0), "Search");
    ax_field.plain_input = Some(String::new());
    let clean = picture(600, 400, |_, _| [255, 255, 255, 255]);
    let placed = ShotFrame::new((0.0, 0.0), 1.0).unwrap();
    let ax_params = json!({"app": "Safari"}).as_object().unwrap().clone();
    let ax_marked = mark_look(
        &ax_params,
        &app_answer(&[ax_field], "Safari"),
        &shot(&clean, 91, placed, "drive-ax"),
        None,
        &mut no_helper(),
    );
    let ax_look_id = ax_marked.answer["lookId"].as_str().unwrap().to_string();

    let ax_pin = pinned_click_at(
        &json!({
            "mark": 1,
            "look": ax_look_id,
            "drive": true,
            "speed": "fast",
        }),
        FIXTURE_EPOCH,
    )
    .expect("drive mark click");
    assert_eq!(ax_pin.params["drive"], true);
    assert_eq!(ax_pin.params["speed"], "fast");
    use zerocode_core::computer_use_protocol::execution::InputPolicy;
    for flag in ["--foreground", "--drive"] {
        let mut argv = vec!["click", "--mark", "1", "--look", &ax_look_id, flag];
        if flag == "--drive" {
            argv.extend(["--speed", "human"]);
        }
        let mut request = zerocode_core::computer_use::parse_command(
            &argv.into_iter().map(String::from).collect::<Vec<_>>(),
        )
        .unwrap();
        InputPolicy::SharedDesktop.prepare(&mut request).unwrap();
        let pin = pinned_click_at(&request.params, FIXTURE_EPOCH).unwrap();
        let sent = InputPolicy::SharedDesktop
            .prepare_provider("click", Value::Object(pin.params))
            .unwrap();
        assert_eq!(sent[&flag[2..]], true, "{sent}");
        assert_ne!(sent["background"], true, "{sent}");
        if flag == "--drive" {
            assert_eq!(sent["speed"], "human");
        }
        assert!(
            InputPolicy::Background
                .prepare_provider("click", sent)
                .is_err()
        );
    }
    let ax_answer = click_answer(json!({}), &ax_pin);
    assert_eq!(ax_answer["mark"]["mark"], 1);
    assert!(
        ax_answer["next"]
            .as_str()
            .is_some_and(|s| s.contains("set-value")),
        "text field click should still advertise set-value: {ax_answer}"
    );

    let sv_pin = pinned_click_at(
        &json!({
            "mark": 1,
            "look": ax_look_id,
            "value": "hello",
            "drive": true,
            "speed": "human",
        }),
        FIXTURE_EPOCH,
    )
    .expect("drive set-value mark");
    assert_eq!(sv_pin.params["drive"], true);
    assert_eq!(sv_pin.params["speed"], "human");
    assert_eq!(sv_pin.params["value"], "hello");

    let conflict = pinned_click_at(
        &json!({
            "mark": 1,
            "look": ax_look_id,
            "drive": true,
            "background": true,
        }),
        FIXTURE_EPOCH,
    )
    .expect_err("drive + background conflict must fail before executing");
    assert_eq!(
        conflict.code,
        zerocode_core::computer_use_protocol::error_code::INVALID_ARGUMENT
    );
}

#[test]
fn ocr_mark_preserves_drive_and_sets_ocr_pin() {
    let clean = picture(320, 512, |_, _| [255, 255, 255, 255]);
    let placed = ShotFrame::new((100.0, 50.0), 1.6).unwrap();
    let ocr_text = captured_ocr_reading("Next view");
    let ocr_pic = Picture {
        text: Some(&ocr_text),
        ..shot(&clean, 92, placed, "drive-ocr")
    };
    let ocr_params = json!({"app": "Canvas", "ocr": true})
        .as_object()
        .unwrap()
        .clone();
    let ocr_marked = mark_look(
        &ocr_params,
        &app_answer(&[], "Canvas"),
        &ocr_pic,
        None,
        &mut no_helper(),
    );
    assert_eq!(ocr_marked.answer["perception"], "accessibility+ocr");
    assert_eq!(ocr_marked.answer["candidates"], 1);
    let items = ocr_marked.answer["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["source"], "ocr");
    assert_eq!(items[0]["label"], "Next view");
    let ocr_look_id = ocr_marked.answer["lookId"].as_str().unwrap().to_string();
    let ocr_pin = pinned_click(&json!({
        "mark": 1,
        "look": ocr_look_id,
        "drive": true,
        "speed": "human",
    }))
    .expect("ocr drive mark click");
    assert_eq!(ocr_pin.params["drive"], true);
    assert_eq!(ocr_pin.params["speed"], "human");
    assert_eq!(ocr_pin.params["app"], "pid:4321");
    assert_eq!(ocr_pin.params["windowId"], 77);
    assert_eq!(ocr_pin.params["x"], 65.0);
    assert_eq!(ocr_pin.params["y"], 65.0);
    assert!(!ocr_pin.params.contains_key("elementIndex"));
    assert_eq!(ocr_pin.params["ocrPin"]["text"], "Next view");
    assert_eq!(
        ocr_pin.params["ocrPin"]["frame"],
        json!({ "x": 120.0, "y": 100.0, "width": 90.0, "height": 30.0 })
    );
    assert_eq!(
        ocr_pin.params["ocrPin"]["window"],
        json!({ "x": 100.0, "y": 50.0, "width": 200.0, "height": 320.0 })
    );
}

#[test]
fn pinned_click_enforces_exact_caller_session_scope_both_ways() {
    let clean = picture(320, 512, |_, _| [255, 255, 255, 255]);
    let placed = ShotFrame::new((100.0, 50.0), 1.6).unwrap();
    let mut sess_a_field = face(9, "AXTextField", (20.0, 90.0, 100.0, 28.0), "Search");
    sess_a_field.plain_input = Some(String::new());
    let answer = app_answer(&[sess_a_field], "Chrome");

    let mut obs_params = zerocode_core::computer_use::parse_command(&[
        "observe".into(),
        "--app".into(),
        "Chrome".into(),
        "--marks".into(),
        "--json".into(),
    ])
    .expect("observe --marks parses")
    .params
    .as_object()
    .unwrap()
    .clone();
    obs_params.insert("session".into(), "sess-a".into());
    let scoped_marked = mark_look(
        &obs_params,
        &answer,
        &shot(&clean, 93, placed, "scoped-a"),
        None,
        &mut no_helper(),
    );
    assert_eq!(scoped_marked.answer["items"].as_array().unwrap().len(), 1);
    let scoped_look_id = scoped_marked.answer["lookId"].as_str().unwrap().to_string();

    let click_cmd = zerocode_core::computer_use::parse_command(&[
        "click".into(),
        "--mark".into(),
        "1".into(),
        "--look".into(),
        scoped_look_id.clone(),
        "--session".into(),
        "sess-a".into(),
    ])
    .expect("click --mark --session parses");
    let matched = pinned_click(&click_cmd.params).expect("matching session succeeds");
    assert_eq!(matched.params["elementIndex"], 9);

    let cross_session = pinned_click(&json!({
        "mark": 1,
        "look": scoped_look_id,
        "session": "sess-b",
    }))
    .expect_err("cross-session mark click must fail");
    assert_eq!(
        cross_session.code,
        zerocode_core::computer_use_protocol::error_code::ELEMENT_NOT_FOUND
    );

    let unscoped_on_scoped = pinned_click(&json!({
        "mark": 1,
        "look": scoped_look_id,
    }))
    .expect_err("unscoped caller must not access scoped mark table");
    assert_eq!(
        unscoped_on_scoped.code,
        zerocode_core::computer_use_protocol::error_code::ELEMENT_NOT_FOUND
    );

    let unscoped_marked = mark_look(
        json!({"app": "Chrome"}).as_object().unwrap(),
        &answer,
        &shot(&clean, 94, placed, "unscoped"),
        None,
        &mut no_helper(),
    );
    assert_eq!(unscoped_marked.answer["items"].as_array().unwrap().len(), 1);
    let unscoped_look_id = unscoped_marked.answer["lookId"]
        .as_str()
        .unwrap()
        .to_string();
    let unscoped_ok = pinned_click(&json!({
        "mark": 1,
        "look": unscoped_look_id,
    }))
    .expect("unscoped caller accesses unscoped mark table");
    assert_eq!(unscoped_ok.params["elementIndex"], 9);

    let scoped_on_unscoped = pinned_click(&json!({
        "mark": 1,
        "look": unscoped_look_id,
        "session": "sess-a",
    }))
    .expect_err("scoped caller must not access unscoped mark table");
    assert_eq!(
        scoped_on_unscoped.code,
        zerocode_core::computer_use_protocol::error_code::ELEMENT_NOT_FOUND
    );
}
