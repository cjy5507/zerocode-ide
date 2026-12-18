//! `AskUserQuestion` in Claude Code's shape, typed into the shipped `zo`
//! (t-95970 C6): a `questions` array of decisions, each with a chip and 2-4
//! options. The overlay moves between them the way Claude Code 2.1.345 does
//! (t-174220, measured: the report folder's `CC-QUESTION-SPEC.md`): a tab per
//! question and a `Submit` tab last, ←/→ · Tab between them, an answer kept
//! per question so the person can go back and change one, and only the
//! questions answered sent. The scrollback keeps one row per question and no
//! `Call AskUserQuestion(…)` cell repeating the input.

use super::*;
use crate::e2e::scripted::body_text_contains;
use serde_json::{json, Value};

const ROWS: usize = 40;
const LEFT: &[u8] = b"\x1b[D";
const RIGHT: &[u8] = b"\x1b[C";
const UP: &[u8] = b"\x1b[A";
const DOWN: &[u8] = b"\x1b[B";
const BACK_TAB: &[u8] = b"\x1b[Z";
/// zo reads no quit key this long after it starts (`STARTUP_QUIT_GRACE` in
/// `tui/app.rs`), so a Ctrl+D sooner shows nothing either way.
const STARTUP_QUIT_GRACE: Duration = Duration::from_millis(800);

/// Three decisions: two single-select, the last multi-select.
fn three_questions() -> Value {
    json!({ "questions": [
        { "question": "Which store keeps the session cache?", "header": "Cache", "options": [
            { "label": "Redis", "description": "Shared by every worker; one more service to run." },
            { "label": "In memory", "description": "Nothing to run; each worker keeps its own copy." }
        ]},
        { "question": "Which checks run before a release?", "header": "Checks", "options": [
            { "label": "Unit only", "description": "Two minutes; misses screen regressions." },
            { "label": "Unit and e2e", "description": "Twelve minutes; catches screen regressions." }
        ]},
        { "question": "Which platforms get a build?", "header": "Targets", "multiSelect": true, "options": [
            { "label": "macOS", "description": "Apple silicon only." },
            { "label": "Linux", "description": "x86-64 and arm64." },
            { "label": "Windows", "description": "x86-64 only." }
        ]}
    ]})
}

const CACHE: &str = "Which store keeps the session cache?";
const CHECKS: &str = "Which checks run before a release?";
const TARGETS: &str = "Which platforms get a build?";

/// zo with a model that asks `calls` in turn, at its first question.
async fn asked(calls: &[(&str, Value)]) -> (Layout, ScriptedAnthropicService, PtyRun) {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::tool_calls(calls, "Answers received.")
        .await
        .expect("start question script");
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Set up the release\r").expect("send prompt");
    wait_screen(&run, "the first question", |rows| shows(rows, CACHE));
    (layout, service, run)
}

/// The screen as it stands: every byte so far, replayed.
fn screen_now(run: &PtyRun) -> Vec<String> {
    let mut screen = Screen::new(ROWS);
    screen.feed(&run.snapshot_output());
    screen.visible()
}

/// Wait until the screen as it stands is `ready`; its rows then.
fn wait_screen(run: &PtyRun, what: &str, ready: impl Fn(&[String]) -> bool) -> Vec<String> {
    let deadline = Instant::now() + TEST_TIMEOUT;
    loop {
        let rows = screen_now(run);
        if ready(&rows) {
            return rows;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}; the screen:\n{}", rows.join("\n"));
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Send `keys`, then wait for `what`.
fn press(run: &mut PtyRun, keys: &[u8], what: &str, ready: impl Fn(&[String]) -> bool) -> Vec<String> {
    run.send(keys).expect("send keys");
    wait_screen(run, what, ready)
}

fn shows(rows: &[String], text: &str) -> bool {
    rows.iter().any(|row| row.contains(text))
}

/// The tab row: the row that names every question and `Submit`.
fn tab_row(rows: &[String]) -> String {
    rows.iter()
        .find(|row| row.contains("Cache") && row.contains("Submit") && !row.contains(':'))
        .map(|row| row.trim().to_string())
        .unwrap_or_default()
}

/// The row under the cursor.
fn cursor_row(rows: &[String]) -> String {
    rows.iter()
        .rev()
        .find(|row| row.starts_with("› "))
        .map(|row| row.trim_end().to_string())
        .unwrap_or_default()
}

fn on_question(rows: &[String], question: &str) -> bool {
    shows(rows, question) && !shows(rows, "Submit answers")
}

fn on_submit_tab(rows: &[String]) -> bool {
    shows(rows, "Submit answers") && shows(rows, "2. Cancel")
}

/// The answers the model read back from request `index`'s tool result.
pub(super) fn sent_answers(bodies: &[String], index: usize) -> Value {
    let body: Value = serde_json::from_str(&bodies[index]).expect("request JSON");
    let messages = body["messages"].as_array().expect("messages");
    for message in messages.iter().rev() {
        for block in message["content"].as_array().into_iter().flatten() {
            if block["type"] != "tool_result" {
                continue;
            }
            let text = match &block["content"] {
                Value::String(text) => text.clone(),
                Value::Array(parts) => parts.iter().filter_map(|part| part["text"].as_str()).collect(),
                _ => String::new(),
            };
            return serde_json::from_str(&text).unwrap_or(Value::String(text));
        }
    }
    panic!("no tool result in request {index}: {}", bodies[index]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_two_questions_are_asked_in_turn_and_answered_together() {
    let layout = Layout::new();
    let questions = json!({ "questions": [
        { "question": "Which store keeps the session cache?", "header": "Cache", "options": [
            { "label": "Redis (Recommended)", "description": "Shared by every worker; one more service to run." },
            { "label": "In memory", "description": "Nothing to run; each worker keeps its own copy." }
        ]},
        { "question": "Which checks run before a release?", "header": "Checks", "options": [
            { "label": "Unit only", "description": "Two minutes; misses screen regressions." },
            { "label": "Unit and e2e", "description": "Twelve minutes; catches screen regressions." }
        ]}
    ]});
    let service = ScriptedAnthropicService::tool_calls(&[("AskUserQuestion", questions)], "Answers received.")
        .await
        .expect("start question script");
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Set up the cache\r").expect("send prompt");
    wait_screen(&run, "the first question", |rows| on_question(rows, CACHE));
    press(&mut run, b"1", "the second question", |rows| on_question(rows, CHECKS));
    press(&mut run, b"2", "the Submit tab", on_submit_tab);
    run.send(b"\r").expect("send the answers");
    run.wait_for_history_row("Answers received.", TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);
    let mut screen = Screen::new(ROWS);
    screen.feed(&run.snapshot_output());
    let rows = screen.transcript();
    let _ = run.finish();

    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 2, "the answers went back in one tool result");
    let result = sent_answers(&bodies, 1);
    assert_eq!(result["status"], "answered");
    assert_eq!(result["answers"], json!({ CACHE: "Redis (Recommended)", CHECKS: "Unit and e2e" }));
    assert!(rows.iter().any(|row| row.trim_end() == "  · Cache → Redis (Recommended)"), "{rows:#?}");
    assert!(rows.iter().any(|row| row.trim_end() == "  · Checks → Unit and e2e"), "{rows:#?}");
    assert!(!rows.iter().any(|row| row.contains("Call AskUserQuestion")), "the input is not repeated: {rows:#?}");
}

/// 명세 H1 · H3 · H9 · K1 · K2 · K21 · K22 · K23 · T9: a tab per question
/// and `Submit` last, no count over them, Claude Code's tips under them;
/// →/Tab and ←/Shift+Tab move without an answer and stop at the ends; a
/// cursor moved is not an answer; Esc on the `Submit` tab declines the call.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_question_tabs_move_both_ways_and_stop_at_the_ends() {
    let (_layout, service, mut run) = asked(&[("AskUserQuestion", three_questions())]).await;
    let rows = wait_screen(&run, "the tab row", |rows| tab_row(rows) == "Cache   Checks   Targets   Submit");
    assert!(!shows(&rows, "Question 1/3"), "no count over the tabs: {rows:#?}");
    assert!(shows(&rows, "↑/↓ to navigate | ←/→ to switch | enter to select | esc to cancel"), "{rows:#?}");

    run.send(LEFT).expect("left");
    run.send(BACK_TAB).expect("shift+tab");
    run.send(DOWN).expect("down");
    let rows = wait_screen(&run, "the cursor on the second option", |rows| cursor_row(rows).contains("2. In memory"));
    assert!(on_question(&rows, CACHE), "← and Shift+Tab on the first question stay: {rows:#?}");

    let rows = press(&mut run, RIGHT, "the second question", |rows| on_question(rows, CHECKS));
    assert_eq!(tab_row(&rows), "Cache   Checks   Targets   Submit", "a cursor moved is not an answer");
    press(&mut run, b"\t", "the third question", |rows| on_question(rows, TARGETS));
    let rows = press(&mut run, b"\t", "the Submit tab", on_submit_tab);
    assert!(shows(&rows, "Cache:    Not answered"), "{rows:#?}");
    assert!(shows(&rows, "Targets:  Not answered"), "{rows:#?}");

    run.send(b"\t").expect("tab on Submit");
    run.send(RIGHT).expect("right on Submit");
    run.send(BACK_TAB).expect("shift+tab from Submit");
    press(&mut run, b"", "back on the last question", |rows| on_question(rows, TARGETS));
    press(&mut run, LEFT, "the second question again", |rows| on_question(rows, CHECKS));
    press(&mut run, RIGHT, "the third question again", |rows| on_question(rows, TARGETS));
    press(&mut run, RIGHT, "the Submit tab again", on_submit_tab);
    run.send(b"\x1b").expect("Esc on the Submit tab");
    run.wait_for_history_row("Answers received.", TEST_TIMEOUT);
    let mut screen = Screen::new(ROWS);
    screen.feed(&run.snapshot_output());
    let rows = screen.transcript();
    let _ = run.finish();

    assert!(rows.iter().any(|row| row.contains("Questions 0/3 answered (interrupted)")), "{rows:#?}");
    let bodies = service.request_bodies().await;
    assert!(body_text_contains(&serde_json::from_str(&bodies[1]).expect("json"), "dismissed"), "{}", bodies[1]);
}

/// 명세 K22, one key at a time (I-209-zoq-3): on the `Submit` tab Tab stays,
/// and so does →. A key only the `Submit` tab reads follows each — ↓ or ↑
/// between its two rows — so a Tab or → that left the tab is caught here.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_tab_and_right_each_stay_on_the_submit_tab() {
    let (_layout, _service, mut run) = asked(&[("AskUserQuestion", three_questions())]).await;
    press(&mut run, RIGHT, "the second question", |rows| on_question(rows, CHECKS));
    press(&mut run, RIGHT, "the third question", |rows| on_question(rows, TARGETS));
    press(&mut run, RIGHT, "the Submit tab", on_submit_tab);
    run.send(b"\t").expect("tab on Submit");
    press(&mut run, DOWN, "Cancel on the Submit tab", |rows| on_submit_tab(rows) && cursor_row(rows) == "› 2. Cancel");
    run.send(RIGHT).expect("right on Submit");
    press(&mut run, UP, "Submit answers on the Submit tab", |rows| {
        on_submit_tab(rows) && cursor_row(rows) == "› 1. Submit answers"
    });
    run.send(b"\x1b").expect("decline");
    run.wait_for_history_row("Answers received.", TEST_TIMEOUT);
    let _ = run.finish();
}

/// 명세 T2 · T3 · T4 · H2 · H5 · K6 · K9 · K19 (통과 기준 3): answer all
/// three, go back to the first, change it, and send — the changed answer
/// goes, and the later answers with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_going_back_changes_an_answer_and_keeps_the_later_ones() {
    let (_layout, service, mut run) = asked(&[("AskUserQuestion", three_questions())]).await;
    let rows = press(&mut run, b"1", "the second question", |rows| on_question(rows, CHECKS));
    assert_eq!(tab_row(&rows), "Cache ✔   Checks   Targets   Submit");
    press(&mut run, b"2", "the third question", |rows| on_question(rows, TARGETS));
    let rows = press(&mut run, b" ", "macOS checked", |rows| shows(rows, "[x] macOS"));
    assert_eq!(tab_row(&rows), "Cache ✔   Checks ✔   Targets ✔   Submit", "a box checked is an answer");
    run.send(DOWN).expect("down");
    press(&mut run, b" ", "Linux checked", |rows| shows(rows, "[x] Linux"));

    let rows = press(&mut run, LEFT, "back on the second question", |rows| on_question(rows, CHECKS));
    assert_eq!(cursor_row(&rows).split("  ").next().unwrap_or_default(), "› 2. Unit and e2e ✔", "{rows:#?}");
    let rows = press(&mut run, LEFT, "back on the first question", |rows| on_question(rows, CACHE));
    assert_eq!(cursor_row(&rows).split("  ").next().unwrap_or_default(), "› 1. Redis ✔", "{rows:#?}");

    let rows = press(&mut run, b"2", "the first changed, on to the second", |rows| on_question(rows, CHECKS));
    assert_eq!(tab_row(&rows), "Cache ✔   Checks ✔   Targets ✔   Submit");
    let rows = press(&mut run, b"\t", "the third question", |rows| on_question(rows, TARGETS));
    assert!(shows(&rows, "[x] macOS") && shows(&rows, "[x] Linux"), "the boxes stay checked: {rows:#?}");
    let rows = press(&mut run, b"\t", "the Submit tab", on_submit_tab);
    assert!(shows(&rows, "Cache:    In memory"), "{rows:#?}");
    assert!(shows(&rows, "Checks:   Unit and e2e"), "{rows:#?}");
    assert!(shows(&rows, "Targets:  macOS, Linux"), "{rows:#?}");
    run.send(b"\r").expect("Submit answers");
    run.wait_for_history_row("Answers received.", TEST_TIMEOUT);
    let _ = run.finish();

    let bodies = service.request_bodies().await;
    let answers = sent_answers(&bodies, 1);
    assert_eq!(answers["answers"][CACHE], "In memory", "the changed answer: {answers}");
    assert_eq!(answers["answers"][CHECKS], "Unit and e2e", "{answers}");
    assert_eq!(answers["answers"][TARGETS], json!(["macOS", "Linux"]), "{answers}");
}

/// 명세 T6 · T1 · H7 · H10: the first question passed over with Tab; the
/// second's tab alone has a check; the `Submit` tab says `Not answered`;
/// what is sent leaves the first out, and the scrollback does not call the
/// call interrupted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_question_passed_over_is_left_out_of_the_answers() {
    let (_layout, service, mut run) = asked(&[("AskUserQuestion", three_questions())]).await;
    press(&mut run, b"\t", "the second question", |rows| on_question(rows, CHECKS));
    let rows = press(&mut run, b"1", "the third question", |rows| on_question(rows, TARGETS));
    assert_eq!(tab_row(&rows), "Cache   Checks ✔   Targets   Submit", "{rows:#?}");
    let rows = press(&mut run, b"\t", "the Submit tab", on_submit_tab);
    assert!(shows(&rows, "Cache:    Not answered"), "{rows:#?}");
    assert!(shows(&rows, "Checks:   Unit only"), "{rows:#?}");
    run.send(b"\r").expect("Submit answers");
    run.wait_for_history_row("Answers received.", TEST_TIMEOUT);
    let mut screen = Screen::new(ROWS);
    screen.feed(&run.snapshot_output());
    let rows = screen.transcript();
    let _ = run.finish();

    let bodies = service.request_bodies().await;
    let answers = sent_answers(&bodies, 1);
    assert_eq!(answers["status"], "answered", "{answers}");
    assert_eq!(answers["answers"], json!({ CHECKS: "Unit only" }), "only the one answered: {answers}");
    assert!(rows.iter().any(|row| row.trim_end() == "• Questions 1/3 answered"), "{rows:#?}");
    assert!(rows.iter().any(|row| row.trim_end() == "  · Cache (unanswered)"), "{rows:#?}");
    assert!(!rows.iter().any(|row| row.contains("interrupted")), "{rows:#?}");
}

/// A view change rebuilds the conversation from receipts, not from the
/// prompts that drew the live cards.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_question_cards_survive_a_view_change_without_repeating_the_calls() {
    let lone = json!({ "questions": [three_questions()["questions"][0]] });
    let (_layout, _service, mut run) = asked(&[
        ("AskUserQuestion", three_questions()), ("AskUserQuestion", lone),
    ]).await;
    press(&mut run, b"\t", "the second question", |rows| on_question(rows, CHECKS));
    press(&mut run, b"1", "the third question", |rows| on_question(rows, TARGETS));
    press(&mut run, b"\t", "the Submit tab", on_submit_tab);
    press(&mut run, b"\r", "the next call", |rows| on_question(rows, CACHE));
    run.send(b"\x1b").expect("dismiss the second call");
    run.wait_for_history_row("1 interrupted", TEST_TIMEOUT);
    for question in ["> Set up the release", "› Set up the release"] {
        let rows = press(&mut run, b"\x0f", question, |rows| shows(rows, question) && shows(rows, "Answers received."));
        assert!(!shows(&rows, "view ·"));
        let text = rows.join("\n");
        assert_eq!(text.matches("Questions ").count(), 2, "{text}");
        assert!(text.contains("Questions 1/3 answered") && text.contains("Checks → Unit only"), "{text}");
        assert!(text.contains("Targets (unanswered)") && text.contains("Questions 0/1 answered (interrupted)"), "{text}");
        assert!(text.contains("1 interrupted") && !text.contains("failed"), "{text}");
        assert!(!text.contains("AskUserQuestion") && !text.contains("interrupted before its result"), "{text}");
    }
    let _ = run.finish();
}

/// 명세 K3 · K4 · K5 · K7 · K16 · K6(자유 답 행 번호): ↓ stops at the last
/// row; ↑ on the first goes to the last, the own-answer row; an answer
/// erased leaves the input open on its placeholder; `k` and `j` pressed on
/// an option, its input closed, open the own answer with that letter instead
/// of moving the cursor (검수 6); a digit past the options is a letter too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_question_letters_and_digits_type_an_answer_as_in_claude_code() {
    let (_layout, service, mut run) = asked(&[("AskUserQuestion", three_questions())]).await;
    run.send(DOWN).expect("down");
    run.send(DOWN).expect("down");
    let rows = press(&mut run, DOWN, "the cursor on the last row", |rows| cursor_row(rows).contains("3. None of the above"));
    assert!(on_question(&rows, CACHE), "{rows:#?}");
    run.send(UP).expect("up");
    let rows = press(&mut run, UP, "the cursor on the first row", |rows| cursor_row(rows).contains("1. Redis"));
    assert!(!shows(&rows, "enter to submit |"), "off the own-answer row its input closes: {rows:#?}");
    press(&mut run, UP, "the cursor on the own-answer row", |rows| cursor_row(rows).contains("3. None of the above"));
    press(&mut run, b"x", "a letter typed", |rows| shows(rows, "› x"));
    let rows = press(&mut run, b"\x7f", "the input open on its placeholder", |rows| shows(rows, "› Type your answer"));
    assert!(shows(&rows, "enter to submit"), "{rows:#?}");
    let rows = press(&mut run, UP, "off the own-answer row", |rows| cursor_row(rows).contains("2. In memory"));
    assert!(!shows(&rows, "enter to submit |"), "on an option the input is closed: {rows:#?}");
    let rows = press(&mut run, b"k", "k on an option opens the own answer", |rows| shows(rows, "› k"));
    assert!(on_question(&rows, CACHE), "k moved nothing: {rows:#?}");
    let rows = press(&mut run, UP, "off the own-answer row again", |rows| cursor_row(rows).contains("2. In memory"));
    assert!(shows(&rows, "3. k"), "the letter stays on its row: {rows:#?}");
    let rows = press(&mut run, b"j", "j on an option goes on with the own answer", |rows| shows(rows, "› kj"));
    assert!(on_question(&rows, CACHE), "j moved nothing: {rows:#?}");
    press(&mut run, b"\r", "the second question", |rows| on_question(rows, CHECKS));

    press(&mut run, b"9", "the digit typed", |rows| shows(rows, "› 9"));
    press(&mut run, b"\r", "the third question", |rows| on_question(rows, TARGETS));
    let rows = press(&mut run, b"4", "the own-answer row by its number", |rows| cursor_row(rows).contains("4. None of the above"));
    assert!(shows(&rows, "enter to submit"), "{rows:#?}");
    run.send(BACK_TAB).expect("shift+tab types nothing");
    press(&mut run, DOWN, "the Next row", |rows| cursor_row(rows).contains("Next"));
    let rows = press(&mut run, b"\r", "the Submit tab", on_submit_tab);
    assert!(shows(&rows, "Cache:    kj"), "{rows:#?}");
    assert!(shows(&rows, "Checks:   9"), "{rows:#?}");
    assert!(shows(&rows, "Targets:  Not answered"), "{rows:#?}");
    run.send(b"\r").expect("Submit answers");
    run.wait_for_history_row("Answers received.", TEST_TIMEOUT);
    let _ = run.finish();

    let answers = sent_answers(&service.request_bodies().await, 1);
    assert_eq!(answers["answers"], json!({ CACHE: "kj", CHECKS: "9" }), "{answers}");
}

/// 명세 K12 · K13 · K14 · K15 · K16 · T5 · K10 · K17: in the own-answer
/// input ← and → edit the text and Tab does nothing; Enter sends it and
/// moves on, and does nothing on an empty row; ↑ leaves the row with its
/// text; back on a question its typed answer stands on the row; Esc on an
/// option declines the call and every typed text goes to the composer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_an_own_answer_keeps_its_keys_and_esc_hands_the_text_back() {
    let (_layout, service, mut run) = asked(&[("AskUserQuestion", three_questions())]).await;
    press(&mut run, b"Valkey", "the answer typed", |rows| shows(rows, "› Valkey"));
    run.send(LEFT).expect("left in the text");
    let rows = press(&mut run, b"X", "a letter before the last", |rows| shows(rows, "› ValkeXy"));
    assert!(on_question(&rows, CACHE), "← moved the cursor, not the tab: {rows:#?}");
    run.send(RIGHT).expect("right in the text");
    run.send(b"\t").expect("tab in the text");
    let rows = press(&mut run, b"!", "a letter at the end", |rows| shows(rows, "› ValkeXy!"));
    assert!(on_question(&rows, CACHE), "→ and Tab stay on the question: {rows:#?}");
    run.send(b"\x7f").expect("erase the bang");
    let rows = press(&mut run, b"\r", "the second question", |rows| on_question(rows, CHECKS));
    assert_eq!(tab_row(&rows), "Cache ✔   Checks   Targets   Submit");

    run.send(DOWN).expect("down");
    run.send(DOWN).expect("down");
    run.send(b"\r").expect("Enter on an empty own answer");
    let rows = press(&mut run, b"abc", "a second text typed", |rows| shows(rows, "› abc"));
    assert!(on_question(&rows, CHECKS), "Enter on an empty row stays: {rows:#?}");
    let rows = press(&mut run, UP, "off the row", |rows| cursor_row(rows).contains("2. Unit and e2e"));
    assert!(shows(&rows, "3. abc"), "the text stays on its row: {rows:#?}");

    let rows = press(&mut run, LEFT, "back on the first question", |rows| on_question(rows, CACHE));
    assert!(shows(&rows, "3. ValkeXy ✔"), "the typed answer stands on its row: {rows:#?}");
    assert!(cursor_row(&rows).contains("1. Redis"), "{rows:#?}");
    run.send(b"\x1b").expect("Esc on an option");
    let rows = wait_screen(&run, "the texts in the composer", |rows| {
        shows(rows, "Questions 1/3 answered (interrupted)") && shows(rows, "ValkeXy") && shows(rows, "abc") && !shows(rows, CACHE)
    });
    run.wait_for_history_row("Answers received.", TEST_TIMEOUT);
    let _ = run.finish();

    let composer: Vec<&String> = rows.iter().filter(|row| row.contains("ValkeXy") || row.contains("abc")).collect();
    assert!(composer.iter().any(|row| row.contains("ValkeXy") && !row.contains("Cache")), "{rows:#?}");
    let bodies = service.request_bodies().await;
    assert!(body_text_contains(&serde_json::from_str(&bodies[1]).expect("json"), "dismissed"), "{}", bodies[1]);
}

/// 명세 K8 · H6 · K18 · K20: in a multi-select question Enter checks the
/// row and stays, a digit checks its option without moving the cursor, the
/// `Next` row moves on; on the `Submit` tab ↓ reaches `Cancel`, and Enter
/// there declines the call.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_multi_select_question_checks_on_enter_and_moves_on_from_next() {
    let (_layout, service, mut run) = asked(&[("AskUserQuestion", three_questions())]).await;
    press(&mut run, b"\t", "the second question", |rows| on_question(rows, CHECKS));
    press(&mut run, b"\t", "the third question", |rows| on_question(rows, TARGETS));
    let rows = press(&mut run, b"2", "Linux checked by its number", |rows| shows(rows, "[x] Linux"));
    assert!(cursor_row(&rows).contains("[ ] macOS"), "the cursor stays: {rows:#?}");
    let rows = press(&mut run, b"\r", "macOS checked by Enter", |rows| shows(rows, "[x] macOS"));
    assert!(on_question(&rows, TARGETS), "Enter stays on the question: {rows:#?}");
    let rows = press(&mut run, b"2", "Linux unchecked", |rows| shows(rows, "[ ] Linux"));
    assert_eq!(tab_row(&rows), "Cache   Checks   Targets ✔   Submit");
    let rows = press(&mut run, b"\r", "macOS unchecked", |rows| shows(rows, "[ ] macOS"));
    assert_eq!(tab_row(&rows), "Cache   Checks   Targets   Submit", "no box checked, no answer");
    run.send(b"3").expect("Windows");
    for _ in 0..4 {
        run.send(DOWN).expect("down");
    }
    let rows = wait_screen(&run, "the Next row", |rows| cursor_row(rows).contains("Next"));
    assert!(shows(&rows, "enter to confirm"), "{rows:#?}");
    let rows = press(&mut run, DOWN, "the Next row is the last", |rows| cursor_row(rows).contains("Next"));
    assert!(shows(&rows, "[x] Windows"), "{rows:#?}");
    let rows = press(&mut run, b"\r", "the Submit tab", on_submit_tab);
    assert!(shows(&rows, "Targets:  Windows"), "{rows:#?}");
    press(&mut run, DOWN, "Cancel focused", |rows| cursor_row(rows).contains("2. Cancel"));
    press(&mut run, UP, "Submit answers focused", |rows| cursor_row(rows).contains("1. Submit answers"));
    press(&mut run, DOWN, "Cancel focused again", |rows| cursor_row(rows).contains("2. Cancel"));
    run.send(b"\r").expect("Enter on Cancel");
    run.wait_for_history_row("Answers received.", TEST_TIMEOUT);
    let mut screen = Screen::new(ROWS);
    screen.feed(&run.snapshot_output());
    let rows = screen.transcript();
    let _ = run.finish();

    assert!(rows.iter().any(|row| row.contains("(interrupted)")), "{rows:#?}");
    let bodies = service.request_bodies().await;
    assert!(body_text_contains(&serde_json::from_str(&bodies[1]).expect("json"), "dismissed"), "{}", bodies[1]);
}

/// 명세 T8 · H8 · H6 · H9: a call of one question has no tabs and no
/// `←/→ to switch`; one single-select question is sent on its answer; one
/// multi-select question has its `Submit` row, and Enter there sends the
/// boxes checked.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_lone_question_sends_on_its_answer_or_from_its_submit_row() {
    let lone = |index: usize| json!({ "questions": [three_questions()["questions"][index].clone()] });
    let layout = Layout::new();
    let service = ScriptedAnthropicService::tool_calls(
        &[("AskUserQuestion", lone(0)), ("AskUserQuestion", lone(2))],
        "Answers received.",
    )
    .await
    .expect("start question script");
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Pick a store and targets\r").expect("send prompt");
    let rows = wait_screen(&run, "the lone single-select question", |rows| shows(rows, CACHE));
    assert!(!shows(&rows, "Submit"), "no Submit tab: {rows:#?}");
    assert!(shows(&rows, "↑/↓ to navigate | enter to select | esc to cancel"), "no ←/→ to switch: {rows:#?}");
    run.send(b"2").expect("answer");
    let rows = wait_screen(&run, "the lone multi-select question", |rows| shows(rows, TARGETS));
    assert!(!shows(&rows, "Submit answers"), "{rows:#?}");
    run.send(b" ").expect("check macOS");
    run.send(b"3").expect("check Windows");
    for _ in 0..4 {
        run.send(DOWN).expect("down");
    }
    wait_screen(&run, "the Submit row", |rows| cursor_row(rows).contains("Submit"));
    run.send(b"\r").expect("send");
    run.wait_for_history_row("Answers received.", TEST_TIMEOUT);
    let _ = run.finish();

    let bodies = service.request_bodies().await;
    assert_eq!(sent_answers(&bodies, 1)["answer"], "In memory", "sent on the answer");
    assert_eq!(sent_answers(&bodies, 2)["answer"], json!(["macOS", "Windows"]));
}

/// zo 고유(명세 밖): keys typed in one burst after an answer belong to the
/// next question, not to the turn — the second question arrives a moment
/// after the first is answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_keys_typed_while_a_question_moves_reach_the_next_question() {
    let (_layout, service, mut run) = asked(&[("AskUserQuestion", three_questions())]).await;
    run.send(b"2\x1b[C").expect("answer the first and move past the second at once");
    let rows = wait_screen(&run, "the third question", |rows| on_question(rows, TARGETS));
    assert_eq!(tab_row(&rows), "Cache ✔   Checks   Targets   Submit", "{rows:#?}");
    run.send(b"\t").expect("to Submit");
    wait_screen(&run, "the Submit tab", on_submit_tab);
    run.send(b"\r").expect("Submit answers");
    run.wait_for_history_row("Answers received.", TEST_TIMEOUT);
    let _ = run.finish();

    let answers = sent_answers(&service.request_bodies().await, 1);
    assert_eq!(answers["answers"], json!({ CACHE: "In memory" }), "{answers}");
}

/// 검수 1 · 명세 T3 · T5: back from the `Submit` tab on a last single-select
/// question answered in its own words, the question stands as any question
/// come back to — the own answer on its row, the cursor on the first option —
/// so Enter answers that option and never the own-answer row's name.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_back_from_submit_enter_never_answers_with_the_own_answer_rows_name() {
    let questions = three_questions();
    let two = json!({ "questions": [questions["questions"][0].clone(), questions["questions"][1].clone()] });
    let (_layout, service, mut run) = asked(&[("AskUserQuestion", two)]).await;
    press(&mut run, b"1", "the second question", |rows| on_question(rows, CHECKS));
    press(&mut run, b"custom", "the own answer typed", |rows| shows(rows, "› custom"));
    let rows = press(&mut run, b"\r", "the Submit tab", on_submit_tab);
    assert!(shows(&rows, "Checks:  custom"), "{rows:#?}");
    let rows = press(&mut run, LEFT, "back on the last question", |rows| on_question(rows, CHECKS));
    assert!(shows(&rows, "3. custom ✔"), "the own answer stands on its row: {rows:#?}");
    let rows = press(&mut run, b"\r", "the Submit tab again", on_submit_tab);
    assert!(!shows(&rows, "None of the above"), "the own-answer row's name is no answer: {rows:#?}");
    assert!(shows(&rows, "Checks:  Unit only"), "Enter answered the option under the cursor: {rows:#?}");
    run.send(b"\r").expect("Submit answers");
    run.wait_for_history_row("Answers received.", TEST_TIMEOUT);
    let _ = run.finish();

    let answers = sent_answers(&service.request_bodies().await, 1);
    assert_eq!(answers["answers"], json!({ CACHE: "Redis", CHECKS: "Unit only" }), "{answers}");
}

/// 검수 2 · 명세 T10: an own answer typed on a multi-select question and left
/// with ↑, no Enter, is a draft — it stays on its row, but the tab has no
/// check, the `Submit` tab says `Not answered`, and it is not sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_an_own_answer_left_unsent_on_a_multi_select_question_is_no_answer() {
    let (_layout, service, mut run) = asked(&[("AskUserQuestion", three_questions())]).await;
    press(&mut run, b"\t", "the second question", |rows| on_question(rows, CHECKS));
    press(&mut run, b"\t", "the third question", |rows| on_question(rows, TARGETS));
    for _ in 0..3 {
        run.send(DOWN).expect("down");
    }
    press(&mut run, b"draft", "the draft typed", |rows| shows(rows, "› draft"));
    let rows = press(&mut run, UP, "off the own-answer row", |rows| cursor_row(rows).contains("[ ] Windows"));
    assert!(shows(&rows, "4. draft"), "the draft stays on its row: {rows:#?}");
    assert_eq!(tab_row(&rows), "Cache   Checks   Targets   Submit", "a draft is no answer: {rows:#?}");
    let rows = press(&mut run, RIGHT, "the Submit tab", on_submit_tab);
    assert!(shows(&rows, "Targets:  Not answered"), "{rows:#?}");
    run.send(b"\r").expect("Submit answers");
    run.wait_for_history_row("Answers received.", TEST_TIMEOUT);
    let _ = run.finish();

    let answers = sent_answers(&service.request_bodies().await, 1);
    assert!(answers["answers"].get(TARGETS).is_none(), "the draft was not sent: {answers}");
}

/// 검수 3: keys typed in one burst carry the person past a question the moment
/// it arrives; the window, which was shown that question too, takes it down —
/// every question it was shown but the one on screen is resolved there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_question_passed_by_held_keys_is_taken_down_in_the_window() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::tool_calls(&[("AskUserQuestion", three_questions())], "Answers received.")
        .await
        .expect("start question script");
    let address = layout.root.path().join("events.addr");
    let address_text = address.to_string_lossy().to_string();
    let mut run = PtyRun::spawn_with_env(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &interactive_args(),
        &[("ZO_EVENTS_ADDR_FILE", &address_text), ("ZO_SERVE_TOKEN", HELPER_STOP_TOKEN)],
    )
    .expect("spawn zo in PTY");
    run.wait_for(READY, TEST_TIMEOUT);
    let mut client = connect_to_addr_file(&address, HELPER_STOP_TOKEN).await;
    let info = client.call(method::INFO, json!({})).await.expect("session info");
    let session = info["id"].as_str().expect("session id").to_string();
    let (frames, watcher) = watch_frames(&address, &session).await;
    run.send(b"Set up the release\r").expect("send prompt");
    wait_screen(&run, "the first question", |rows| shows(rows, CACHE));
    run.send(b"2\x1b[C").expect("answer the first and move past the second at once");
    wait_screen(&run, "the third question", |rows| on_question(rows, TARGETS));

    let ids = |kind: &str| -> Vec<u64> {
        frames.lock().unwrap().iter().filter(|frame| frame["type"] == kind).filter_map(|frame| frame["prompt_id"].as_u64()).collect()
    };
    let deadline = Instant::now() + TEST_TIMEOUT;
    let (shown, resolved) = loop {
        let (shown, resolved) = (ids("user_question_prompt"), ids("prompt_resolved"));
        if shown.len() == 3 && shown[..2].iter().all(|id| resolved.contains(id)) {
            break (shown, resolved);
        }
        assert!(Instant::now() < deadline, "the window still shows a question passed: shown {shown:?}, taken down {resolved:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(!resolved.contains(&shown[2]), "the question on screen stays up in the window: {resolved:?}");
    run.send(b"\x1b").expect("decline");
    run.wait_for_history_row("Answers received.", TEST_TIMEOUT);
    watcher.abort();
    let _ = run.finish();
}

/// 검수 5 · 명세 K5: on an option `?` is the first letter of an own answer —
/// not zo's shortcuts card, which never opens, during the question or after.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_question_mark_on_an_option_is_the_first_letter_of_an_answer() {
    let (_layout, service, mut run) = asked(&[("AskUserQuestion", three_questions())]).await;
    let rows = press(&mut run, b"?", "the question mark typed", |rows| shows(rows, "› ?"));
    assert!(on_question(&rows, CACHE), "{rows:#?}");
    press(&mut run, b"\r", "the second question", |rows| on_question(rows, CHECKS));
    run.send(b"\x1b").expect("decline");
    run.wait_for_history_row("Answers received.", TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);
    let rows = screen_now(&run);
    // Counted before finish(): Esc handed `?` back to the composer, and the
    // `/exit` finish() types after it would be a request of its own.
    let requests = service.request_bodies().await.len();
    let _ = run.finish();

    assert!(!shows(&rows, strings::SHORTCUTS_TITLE), "no shortcuts card: {rows:#?}");
    assert_eq!(requests, 2, "the question was declined, zo went on");
}

/// 검수 5: Ctrl+D in an own-answer input left empty is no key of zo's — the
/// question stays, what is typed next is its answer, and zo is still there
/// once the turn has ended (zo's own Ctrl+D quits when that turn ends).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_ctrl_d_in_an_empty_own_answer_does_not_quit_zo() {
    let (_layout, _service, mut run) = asked(&[("AskUserQuestion", three_questions())]).await;
    run.send(DOWN).expect("down");
    press(&mut run, DOWN, "the own-answer input open", |rows| shows(rows, "› Type your answer"));
    // Past zo's first moments, when it reads no quit key at all: the
    // question came after READY, so this is past them.
    std::thread::sleep(STARTUP_QUIT_GRACE);
    run.send(b"\x04").expect("ctrl+d in the empty input");
    let rows = press(&mut run, b"Valkey", "the answer typed after ctrl+d", |rows| shows(rows, "› Valkey"));
    assert!(on_question(&rows, CACHE), "{rows:#?}");
    press(&mut run, b"\r", "the second question", |rows| on_question(rows, CHECKS));
    run.send(b"\x1b").expect("decline");
    run.wait_for_history_row("Answers received.", TEST_TIMEOUT);
    let left = run.exit_code(Duration::from_secs(3));
    let _ = run.finish();

    assert_eq!(left, None, "zo quit after the turn on a Ctrl+D typed into the question");
}
