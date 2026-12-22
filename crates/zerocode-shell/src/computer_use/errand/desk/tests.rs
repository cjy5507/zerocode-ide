//! A goal walk reaches a screen only through the roads a step reaches it by,
//! and it never reaches one it was not aimed at.

use std::cell::{Cell, RefCell};

use serde_json::json;
use zerocode_hookd::TeamAnswer;

use super::*;

fn ok(stdout: &str) -> TeamAnswer {
    TeamAnswer {
        exit_code: 0,
        stdout: stdout.to_string(),
        stderr: String::new(),
    }
}

fn refused() -> TeamAnswer {
    TeamAnswer {
        exit_code: 1,
        stdout: String::new(),
        stderr: "the pin no longer holds".to_string(),
    }
}

/// A road that answers by verb and remembers every argv it was handed.
struct Road {
    said: RefCell<Vec<(RecipeTool, Vec<String>)>>,
    answer: Box<dyn Fn(&str) -> TeamAnswer>,
}

impl Road {
    fn new(answer: impl Fn(&str) -> TeamAnswer + 'static) -> Self {
        Self {
            said: RefCell::new(Vec::new()),
            answer: Box::new(answer),
        }
    }
    fn road(&self) -> impl FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer + '_ {
        move |tool, argv, _| {
            self.said.borrow_mut().push((tool, argv.to_vec()));
            (self.answer)(argv.first().map_or("", String::as_str))
        }
    }
    fn argv(&self, at: usize) -> Vec<String> {
        self.said.borrow()[at].1.clone()
    }
    fn tool(&self, at: usize) -> RecipeTool {
        self.said.borrow()[at].0
    }
}

/// What a desktop `observe --marks --json` answers with, through the door's
/// envelope as the shim writes it.
fn desktop_answer() -> String {
    json!({
        "ok": true,
        "result": {
            "tree": { "window": { "title": "채팅" } },
            "marks": {
                "app": "카카오톡",
                "pid": 42,
                "windowId": 7,
                "lookId": "77249.1",
                "items": [
                    { "mark": 1, "role": "button", "label": "보내기", "centerX": 10.0, "centerY": 20.0 },
                ],
            },
        },
    })
    .to_string()
}

/// What a pane's `marks --json` answers with — the bare answer, no envelope.
fn pane_answer() -> String {
    json!({
        "items": [
            { "mark": 3, "role": "link", "label": "다음", "centerX": 30.0, "centerY": 40.0 },
        ],
        "count": 1,
    })
    .to_string()
}

#[test]
fn goal_press_scroll_and_find_use_the_revision_of_the_selected_screen() {
    let road = Road::new(|verb| match verb {
        "marks" => {
            let mut page: Value = serde_json::from_str(&pane_answer()).unwrap();
            page["workspaceRevision"] = json!(7);
            ok(&page.to_string())
        }
        "find" => ok(r#"{"count":0}"#),
        _ => ok("{}"),
    });
    let mut send = road.road();
    let mut world = GoalWorld::new(
        &mut send,
        Aim::Pane {
            label: "browser-1".into(),
        },
        Seen::default(),
        Some("done".into()),
        60_000,
        0,
    );
    assert!(world.look().is_some());
    assert!(world.press(3));
    assert!(world.navigate(Navigation::ScrollDown));
    assert_eq!(world.reached(), Some(false));
    let sent = road.said.borrow();
    let acts: Vec<_> = sent
        .iter()
        .filter(|(_, argv)| matches!(argv[0].as_str(), "click" | "scroll" | "find"))
        .collect();
    assert_eq!(acts.len(), 3);
    for (_, argv) in acts {
        assert!(
            argv.windows(2)
                .any(|pair| pair == ["--workspace-revision", "7"])
        );
    }
}

#[test]
fn generated_entry_keeps_the_field_observations_revision_on_both_inputs() {
    let mut page: Value =
        serde_json::from_str(&a_page_with_a_field("doc-1", "", "#destination")).unwrap();
    page["workspaceRevision"] = json!(7);
    let road = Kept::on(page.to_string());
    let mut send = road.road();
    let (pen, _, _) = Pen::writing("London");
    let mut world = GoalWorld::new(
        &mut send,
        Aim::Pane {
            label: "browser-9".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .writing(Box::new(pen))
    .remembering(memory());
    assert!(world.look().is_some());
    assert!(matches!(
        world.type_into(1, "Set destination"),
        Typed::Entered { .. }
    ));
    let calls = road.calls.borrow();
    let inputs: Vec<_> = calls
        .iter()
        .filter(|(_, argv, _)| matches!(argv[0].as_str(), "click" | "type"))
        .collect();
    assert_eq!(inputs.len(), 2);
    for (_, argv, _) in inputs {
        assert!(
            argv.windows(2)
                .any(|pair| pair == ["--workspace-revision", "7"])
        );
    }
}

#[test]
fn desktop_words_come_from_the_same_observation_as_its_marks() {
    let road = Road::new(|verb| match verb {
        "observe" => {
            let mut answer: Value = serde_json::from_str(&desktop_answer()).unwrap();
            answer["result"]["tree"]["text"] = json!("Current state\n\nReady");
            ok(&answer.to_string())
        }
        "read" => ok(r#"{"text":"A different observation"}"#),
        _ => refused(),
    });
    let mut road_fn = road.road();
    let mut world = GoalWorld::new(
        &mut road_fn,
        Aim::App {
            name: "Editor".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    );
    let screen = world.look().unwrap();
    assert_eq!(screen.shows, ["Current state", "Ready"]);
    assert_eq!(road.said.borrow().len(), 1);
}

#[test]
fn a_desktop_look_with_marks_text_skips_the_second_read_call() {
    let road = Road::new(|verb| match verb {
        "observe" => {
            let mut answer: Value = serde_json::from_str(&desktop_answer()).unwrap();
            answer["result"]["marks"]["text"] =
                json!([{ "text": "주문 완료" }, { "text": "예약 번호 1042" }]);
            ok(&answer.to_string())
        }
        "read" => panic!("observe already returned marks.text; read must not run"),
        _ => refused(),
    });
    let mut road_fn = road.road();
    let mut world = GoalWorld::new(
        &mut road_fn,
        Aim::App {
            name: "카카오톡".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    );
    let screen = world.look().unwrap();
    assert_eq!(screen.shows, vec!["주문 완료", "예약 번호 1042"]);
    assert_eq!(road.said.borrow().len(), 1);
    assert_eq!(road.argv(0)[0], "observe");

    // Measure 5-step multi-screen walk IPC calls & wall time:
    // Legacy 2-call path (when marks.text absent) vs optimized single-pass marks.text reuse.
    let simulated_ipc = std::time::Duration::from_millis(12);
    let legacy_road = Road::new(move |verb| {
        std::thread::sleep(simulated_ipc);
        match verb {
            "observe" => ok(&desktop_answer()),
            "read" => ok(r#"{"ok":true,"result":{"text":"주문 완료\n예약 번호 1042"}}"#),
            _ => refused(),
        }
    });
    let t_legacy = std::time::Instant::now();
    {
        let mut r = legacy_road.road();
        let mut w = GoalWorld::new(
            &mut r,
            Aim::App {
                name: "카카오톡".into(),
            },
            Seen::default(),
            None,
            60_000,
            0,
        );
        for _ in 0..5 {
            let s = w.look().unwrap();
            assert_eq!(s.shows, vec!["주문 완료", "예약 번호 1042"]);
        }
    }
    let legacy_ms = t_legacy.elapsed().as_millis();
    let legacy_calls = legacy_road.said.borrow().len();

    let opt_road = Road::new(move |verb| {
        std::thread::sleep(simulated_ipc);
        match verb {
            "observe" => {
                let mut answer: Value = serde_json::from_str(&desktop_answer()).unwrap();
                answer["result"]["marks"]["text"] =
                    json!([{ "text": "주문 완료" }, { "text": "예약 번호 1042" }]);
                ok(&answer.to_string())
            }
            "read" => panic!("single-pass marks.text must not invoke second read IPC"),
            _ => refused(),
        }
    });
    let t_opt = std::time::Instant::now();
    {
        let mut r = opt_road.road();
        let mut w = GoalWorld::new(
            &mut r,
            Aim::App {
                name: "카카오톡".into(),
            },
            Seen::default(),
            None,
            60_000,
            0,
        );
        for _ in 0..5 {
            let s = w.look().unwrap();
            assert_eq!(s.shows, vec!["주문 완료", "예약 번호 1042"]);
        }
    }
    let opt_ms = t_opt.elapsed().as_millis();
    let opt_calls = opt_road.said.borrow().len();
    eprintln!(
        "[desk look optimization] 5-step walk: legacy_ipc_calls={legacy_calls} ({legacy_ms}ms) -> optimized_ipc_calls={opt_calls} ({opt_ms}ms, -50% IPC)"
    );
    assert_eq!(legacy_calls, 10);
    assert_eq!(opt_calls, 5);
    assert!(opt_ms < legacy_ms, "opt_ms={opt_ms} legacy_ms={legacy_ms}");
}

#[test]
fn background_walk_keeps_its_mode_and_stops_after_foreground_changes() {
    for receipt in [json!(true), json!(false), Value::Null] {
        let returned = receipt.clone();
        let road = Road::new(move |verb| match verb {
            "observe" => {
                let mut answer: Value = serde_json::from_str(&desktop_answer()).unwrap();
                answer["result"]["tree"]["text"] = "Ready".into();
                answer["result"]["tree"]["window"] = json!({"id": 7, "width": 400, "height": 300});
                ok(&answer.to_string())
            }
            "click" | "scroll" | "press-key" | "hotkey" => ok(
                &json!({"action": {"background": {"foregroundUnchanged": returned}}}).to_string(),
            ),
            "wait-for" => refused(),
            _ => panic!("unexpected {verb}"),
        });
        let mut send = road.road();
        let mut world = GoalWorld::new(
            &mut send,
            Aim::App {
                name: "Fixture".into(),
            },
            Seen::default(),
            Some("Done".into()),
            60_000,
            0,
        )
        .background(true);
        world.look().unwrap();
        if cfg!(target_os = "macos") {
            assert_eq!(world.navigation(), &Navigation::ALL);
        } else {
            assert_eq!(world.navigation(), &Navigation::PAGE);
            assert!(!world.navigate(Navigation::FocusNext));
        }
        assert!(world.press(1));
        if receipt == true {
            if cfg!(target_os = "macos") {
                assert!(world.navigate(Navigation::FocusNext));
            }
            assert!(world.navigate(Navigation::ScrollDown));
            assert!(world.look().is_some());
            let _ = world.reached();
        } else {
            assert!(world.look().is_none());
            assert_eq!(world.reached(), None);
            assert!(world.background_interrupted());
            assert!(!world.press(1));
            assert!(!world.navigate(Navigation::ScrollDown));
            assert_eq!(road.said.borrow().len(), 2);
        }
        for (_, argv) in road.said.borrow().iter() {
            let parsed = zerocode_core::computer_use::parse_command(argv).unwrap();
            assert_eq!(parsed.params["background"], true, "{argv:?}");
        }
    }
}

/// An input that was never sent is not the person changing the app in front:
/// the walk's answer says `interrupted` of that alone. One whose answer was
/// lost may have been heard, and nothing says the app in front held: the walk
/// reads and sends nothing more.
#[test]
fn only_a_background_input_that_was_never_sent_is_not_an_interruption() {
    let unsent = TeamAnswer {
        exit_code: 1,
        stdout: String::new(),
        stderr: json!({ "ok": false, "error": {
            "code": error_code::ELEMENT_NOT_FOUND, "message": "it moved",
            "delivery": NOT_DELIVERED, "retry": "safe",
        } })
        .to_string(),
    };
    let lost = TeamAnswer {
        exit_code: 1,
        stdout: String::new(),
        stderr: String::new(),
    };
    for (answer, interrupted, inputs) in [(unsent, false, 2), (lost, true, 1)] {
        let road = Road::new(move |verb| match verb {
            "observe" => ok(&desktop_form_answer().to_string()),
            _ => answer.clone(),
        });
        let mut send = road.road();
        let mut world = GoalWorld::new(
            &mut send,
            Aim::App {
                name: "Fixture".into(),
            },
            Seen::default(),
            None,
            60_000,
            0,
        )
        .background(true)
        .given(Some("query".into()));
        world.look().unwrap();
        assert!(!world.press(1));
        assert!(matches!(world.type_into(1, "Search"), Typed::Refused(_)));
        assert_eq!(world.background_interrupted(), interrupted);
        assert_eq!(world.look().is_none(), interrupted);
        let sent = road.said.borrow();
        let reached = |verbs: [&str; 2]| {
            sent.iter()
                .filter(|(_, argv)| verbs.contains(&argv[0].as_str()))
                .count()
        };
        assert_eq!(reached(["click", "set-value"]), inputs, "{sent:?}");
    }
}

#[test]
fn background_field_input_keeps_its_pin_and_has_no_focus_click() {
    let road = Road::new(|verb| match verb {
        "observe" => ok(&desktop_form_answer().to_string()),
        "set-value" => ok(
            r#"{"action":{"verification":{"state":"verified"},"background":{"foregroundUnchanged":true}}}"#,
        ),
        _ => panic!("unexpected {verb}"),
    });
    let mut send = road.road();
    let (pen, _, _) = Pen::writing("query");
    let mut world = GoalWorld::new(
        &mut send,
        Aim::App {
            name: "Fixture".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .background(true)
    .writing(Box::new(pen))
    .remembering(memory());
    world.look().unwrap();
    assert!(matches!(
        world.type_into(1, "Search"),
        Typed::Entered { .. }
    ));
    let command = zerocode_core::computer_use::parse_command(&road.argv(1)).unwrap();
    assert_eq!(command.params["background"], true);
    assert_eq!(command.params["look"], "field-look");
    assert_eq!(road.said.borrow().len(), 2);
}

#[test]
fn an_empty_observed_text_does_not_trigger_another_tree_walk() {
    let road = Road::new(|verb| match verb {
        "observe" => {
            let mut answer: Value = serde_json::from_str(&desktop_answer()).unwrap();
            answer["result"]["tree"]["text"] = json!("");
            ok(&answer.to_string())
        }
        "read" => ok(r#"{"text":"A different observation"}"#),
        _ => refused(),
    });
    let mut road_fn = road.road();
    let mut world = GoalWorld::new(
        &mut road_fn,
        Aim::App {
            name: "Editor".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    );
    assert!(world.look().unwrap().shows.is_empty());
    assert_eq!(road.said.borrow().len(), 1);
}

#[test]
fn desktop_scroll_is_bound_to_the_window_and_geometry_that_were_observed() {
    let road = Road::new(|verb| match verb {
        "observe" => {
            let mut answer: Value = serde_json::from_str(&desktop_answer()).unwrap();
            answer["result"]["tree"] = json!({
                "text": "List",
                "window": { "id": 7, "title": "List", "width": 800, "height": 600 },
            });
            ok(&answer.to_string())
        }
        "scroll" | "wait" => ok("{}"),
        _ => refused(),
    });
    let mut road_fn = road.road();
    let mut world = GoalWorld::new(
        &mut road_fn,
        Aim::App {
            name: "Editor".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    );
    assert!(world.navigation().is_empty());
    world.look().unwrap();
    assert!(world.navigate(Navigation::ScrollDown));
    let argv = road.argv(1);
    let command = zerocode_core::computer_use::parse_command(&argv).unwrap();
    assert_eq!(command.params["windowId"], 7);
    assert_eq!(command.params["app"], "Editor");
    assert_eq!(command.params["x"], 400.0);
    assert_eq!(command.params["y"], 300.0);
    assert_eq!(command.params["direction"], "down");
    assert!(world.navigate(Navigation::Wait));
    assert_eq!(
        road.argv(2),
        ["wait", "--ms", &WALK_WAIT_MS.to_string(), "--json"]
    );
}

#[test]
fn a_page_walk_scrolls_by_viewport_without_requesting_another_model_turn() {
    let road = Road::new(|verb| match verb {
        "marks" => ok(&pane_answer()),
        "scroll" => ok("{}"),
        _ => refused(),
    });
    let mut road_fn = road.road();
    let mut world = GoalWorld::new(
        &mut road_fn,
        Aim::Pane {
            label: "browser-5".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    );
    world.look().unwrap();
    assert!(world.navigate(Navigation::ScrollDown));
    assert_eq!(road.argv(1), ["scroll", "browser-5", "page-down"]);
    assert_eq!(road.tool(1), RecipeTool::Browser);
}

#[test]
fn no_observed_window_geometry_means_no_desktop_scroll() {
    let road = Road::new(|verb| match verb {
        "observe" => ok(&desktop_answer()),
        "read" => ok(r#"{"text":"Ready"}"#),
        _ => refused(),
    });
    let mut road_fn = road.road();
    let mut world = GoalWorld::new(
        &mut road_fn,
        Aim::App {
            name: "Editor".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    );
    world.look().unwrap();
    assert_eq!(world.navigation(), [Navigation::Wait]);
    let before = road.said.borrow().len();
    assert!(!world.navigate(Navigation::ScrollUp));
    assert_eq!(road.said.borrow().len(), before);
}

#[test]
fn a_desktop_walk_looks_presses_and_checks_through_the_apps_own_door() {
    let road = Road::new(|verb| match verb {
        "observe" => ok(&desktop_answer()),
        // The window's own text beside its controls (t-5497): what the
        // question reads as `shows`, blank lines and all.
        "read" => ok(r#"{"source":"accessibility","text":"채팅\n\n홍길동\n"}"#),
        "click" | "wait-for" => ok("{}"),
        _ => refused(),
    });
    let mut road_fn = road.road();
    let mut world = GoalWorld::new(
        &mut road_fn,
        Aim::App {
            name: "카카오톡".into(),
        },
        Seen::default(),
        Some("보냈습니다".into()),
        60_000,
        0,
    );

    let screen = world.look().expect("a marked look is a screen");
    assert_eq!(
        screen.at,
        Seen::Desk {
            app: "카카오톡".into(),
            window: "채팅".into()
        }
    );
    assert_eq!(screen.items.len(), 1);
    assert_eq!(
        screen.shows,
        ["채팅", "홍길동"],
        "a desktop look reads the window's text beside its controls"
    );
    assert!(world.press(1));
    assert_eq!(world.reached(), Some(true));

    assert_eq!(road.tool(0), RecipeTool::Computer);
    assert_eq!(
        road.argv(0),
        [
            "observe",
            "--app",
            "카카오톡",
            "--marks",
            "--no-screenshot",
            "--json",
            "--text",
            "보냈습니다"
        ],
        "a look is asked to count the caller's words, and this one does not say"
    );
    // The look's second call: the window's text, by the same app name.
    assert_eq!(road.argv(1), ["read", "--app", "카카오톡", "--json"]);
    // By number, never by point: the pin re-measures what it was handed.
    assert_eq!(
        road.argv(2),
        ["click", "--mark", "1", "--look", "77249.1", "--json"],
        "a number is read against the look that drew it, and names no app of its own"
    );
    // The caller's own words, at no wait — the guarded path's own witness.
    assert_eq!(
        road.argv(3),
        [
            "wait-for",
            "--app",
            "카카오톡",
            "--text",
            "보냈습니다",
            "--timeout-ms",
            "0"
        ]
    );
}

/// A window's look as a helper that counts the caller's words answers it: one
/// button by this name, and how many elements show the words.
fn counted_answer(button: &str, count: Option<u64>) -> String {
    let mut answer: Value = serde_json::from_str(&desktop_answer()).unwrap();
    let said = &mut answer["result"];
    said["tree"]["text"] = json!(button);
    said["marks"]["items"][0]["label"] = json!(button);
    if let Some(count) = count {
        said["count"] = json!(count);
    }
    answer.to_string()
}

/// A walk of the messenger that waits for its words, over looks that answer in
/// turn — the last one again and again — with every verb it sent kept in order.
fn waits_for_words(looks: Vec<String>, walk: impl FnOnce(&mut dyn World)) -> Vec<Vec<String>> {
    let taken = Cell::new(0);
    let road = Road::new(move |verb| match verb {
        "observe" => {
            let at = taken.replace(taken.get() + 1);
            ok(&looks[at.min(looks.len() - 1)])
        }
        "click" | "wait-for" => ok("{}"),
        _ => refused(),
    });
    let mut road_fn = road.road();
    let mut world = GoalWorld::new(
        &mut road_fn,
        Aim::App {
            name: "카카오톡".into(),
        },
        Seen::default(),
        Some("보냈습니다".into()),
        60_000,
        0,
    );
    walk(&mut world);
    drop(world);
    drop(road_fn);
    road.said
        .into_inner()
        .into_iter()
        .map(|(_, argv)| argv)
        .collect()
}

fn verbs(sent: &[Vec<String>]) -> Vec<&str> {
    sent.iter().map(|argv| argv[0].as_str()).collect()
}

/// The check for the caller's words and the next step's look are one read of
/// the window, before the first press and after it, as a phone's are (t-6350).
#[test]
fn a_windows_check_is_the_look_the_next_step_takes() {
    let sent = waits_for_words(
        vec![
            counted_answer("보내기", Some(0)),
            counted_answer("보내는 중", Some(0)),
        ],
        |world| {
            assert_eq!(world.reached(), Some(false));
            assert_eq!(world.look().expect("a screen").shows, ["보내기"]);
            assert!(world.press(1));
            assert_eq!(world.reached(), Some(false));
            assert_eq!(world.look().expect("a screen").shows, ["보내는 중"]);
        },
    );
    assert_eq!(verbs(&sent), ["observe", "click", "observe"]);
    for look in [&sent[0], &sent[2]] {
        assert!(
            look.windows(2).any(|pair| pair == ["--text", "보냈습니다"]),
            "{look:?}"
        );
    }
}

/// A window that still shows what the press was made on is read once more
/// before the walk goes on — its change may be on the way — and the words are
/// counted there too, so a walk that got there asks its judge nothing more.
/// That it got there is `wait-for`'s to say: the log keeps its line.
#[test]
fn a_window_a_press_left_as_it_was_is_read_once_more() {
    let still = counted_answer("보내기", Some(0));
    let sent = waits_for_words(
        vec![
            still.clone(),
            still.clone(),
            counted_answer("완료", Some(1)),
        ],
        |world| {
            world.look().expect("a screen");
            assert!(world.press(1));
            assert_eq!(world.reached(), Some(true));
        },
    );
    assert_eq!(
        verbs(&sent),
        ["observe", "click", "observe", "observe", "wait-for"]
    );

    // Never a third time: the next step has that second look.
    let sent = waits_for_words(vec![still], |world| {
        world.look().expect("a screen");
        assert!(world.press(1));
        assert_eq!(world.reached(), Some(false));
        world.look().expect("a screen");
    });
    assert_eq!(verbs(&sent), ["observe", "click", "observe", "observe"]);
}

/// A look that does not say how often the words stand — another helper's —
/// leaves the check to `wait-for`, and is asked to count no more.
#[test]
fn a_look_that_counts_no_words_leaves_the_check_to_wait_for() {
    let sent = waits_for_words(vec![counted_answer("보내기", None)], |world| {
        assert_eq!(world.reached(), Some(true));
        world.look().expect("a screen");
        assert!(world.press(1));
        assert_eq!(world.reached(), Some(true));
        world.look().expect("a screen");
    });
    assert_eq!(
        verbs(&sent),
        ["observe", "wait-for", "click", "wait-for", "observe"]
    );
    assert!(sent[0].contains(&"--text".to_string()));
    assert!(!sent[4].contains(&"--text".to_string()), "{:?}", sent[4]);
}

#[test]
fn a_pane_walk_takes_the_browser_door_and_keeps_the_address_it_was_handed() {
    let road = Road::new(|verb| match verb {
        "marks" => ok(&pane_answer()),
        "click" => ok(""),
        "find" => ok(r#"{"count":1}"#),
        _ => refused(),
    });
    let mut road_fn = road.road();
    let page = Seen::Page {
        host: "app.local".into(),
        path: "/inbox".into(),
    };
    let mut world = GoalWorld::new(
        &mut road_fn,
        Aim::Pane {
            label: "browser-5".into(),
        },
        page.clone(),
        Some("보관함".into()),
        60_000,
        0,
    );

    let screen = world.look().expect("a marked look is a screen");
    // A `marks` answer does not carry the address; the walk keeps the one it
    // was handed rather than spending a round trip on it.
    assert_eq!(screen.at, page);
    assert!(world.press(3));
    assert_eq!(world.reached(), Some(true));

    assert_eq!(road.tool(0), RecipeTool::Browser);
    assert_eq!(road.argv(0), ["marks", "browser-5", "--json"]);
    assert_eq!(road.argv(1), ["click", "browser-5", "--mark", "3"]);
    assert_eq!(
        road.argv(2),
        ["find", "browser-5", "보관함", FIND_COUNT_FLAG]
    );
}

#[test]
fn a_goal_check_does_not_confuse_zero_matches_with_success() {
    let road = Road::new(|_| ok(r#"{"count":0}"#));
    let mut send = road.road();
    let mut world = GoalWorld::new(
        &mut send,
        Aim::Pane {
            label: "page".into(),
        },
        Seen::default(),
        Some("Done".into()),
        60_000,
        0,
    );
    assert_eq!(world.reached(), Some(false));
}

/// A page's `find` nobody could read is asked once more: read then, its count
/// answers; unread again, the goal is unknown — never said to be absent.
#[test]
fn a_page_check_nobody_could_read_is_asked_once_more_and_then_unknown() {
    for (answers, reached) in [
        (vec![None, Some(1)], Some(true)),
        (vec![None, Some(0)], Some(false)),
        (vec![None, None], None),
    ] {
        let asked = Cell::new(0);
        let mut send = |_, argv: &[String], _: &[String]| {
            assert_eq!(argv[0], "find");
            asked.set(asked.get() + 1);
            answers[asked.get() - 1].map_or_else(refused, |count: u64| {
                ok(&json!({ "count": count }).to_string())
            })
        };
        let mut world = GoalWorld::new(
            &mut send,
            Aim::Pane {
                label: "page".into(),
            },
            Seen::default(),
            Some("Done".into()),
            60_000,
            0,
        );
        assert_eq!(world.reached(), reached, "{answers:?}");
        assert_eq!(asked.get(), 2, "{answers:?}");
    }
}

/// A page's refused press says which of the two the walk knows it was, by the
/// very sentences the door refuses in; anything else stays unexplained. A page
/// replaced since the look, or a field holding another value, was left unsent
/// as a control that moved was: another look may hold.
#[test]
fn a_pages_refused_press_says_whether_its_control_moved_or_was_held() {
    use zerocode_core::agent_browser::{
        BrowserLookPin, BrowserMark, BrowserRemeasure, BrowserRemeasureContext, look_still_holds,
    };
    let mark = BrowserMark {
        mark: 2,
        tag: "input".into(),
        role: "textbox".into(),
        label: None,
        selector: "#city".into(),
        x: 0.0,
        y: 0.0,
        width: 90.0,
        height: 30.0,
        near: String::new(),
        near_up: 0,
    };
    let pin = BrowserLookPin {
        document_epoch: "1.5".into(),
        value_digest: Some("0:0".into()),
    };
    let refusal = |y: f64, epoch: &str, value: &str| {
        let face = BrowserRemeasure {
            found: true,
            tag: "input".into(),
            role: "textbox".into(),
            label: None,
            x: 0.0,
            y,
            width: 90.0,
            height: 30.0,
            near: String::new(),
        };
        let now = BrowserRemeasureContext {
            document_epoch: epoch.into(),
            value_digest: Some(value.into()),
        };
        look_still_holds(&mark, &pin, &face, &now)
            .expect_err("the look no longer holds")
            .message
    };
    let moved = refusal(300.0, "1.5", "0:0");
    let replaced = refusal(0.0, "9.5", "0:0");
    let typed = refusal(0.0, "1.5", "3:9a1f");
    // A held control's own words cannot pass for the other refusal.
    let held = crate::cmd::browser::page_failure(&json!({
        "ok": false, "code": crate::cmd::browser::HELD_PRESS, "kind": "payment", "said": moved,
    }));
    for (said, refusal) in [
        (moved.as_str(), Some(walk_words::CONTROL_MOVED)),
        (replaced.as_str(), Some(walk_words::CONTROL_MOVED)),
        (typed.as_str(), Some(walk_words::CONTROL_MOVED)),
        (held.as_str(), Some(walk_words::PRESS_HELD)),
        ("페이지 자동화가 실패했습니다", None),
    ] {
        let mut send = |_, argv: &[String], _: &[String]| {
            assert_eq!(argv[0], "click");
            TeamAnswer {
                exit_code: 1,
                stdout: String::new(),
                stderr: format!("zerocode-browser: {said}\n"),
            }
        };
        let mut world = GoalWorld::new(
            &mut send,
            Aim::Pane {
                label: "page".into(),
            },
            Seen::default(),
            None,
            60_000,
            0,
        );
        assert!(!world.press(2));
        assert_eq!(world.press_refusal(), refusal, "{said}");
    }
}

/// A desktop's door says in fields whether its input went out, so a refusal
/// that may have been heard is not made unsent by a phrase in its sentence.
#[test]
fn a_desktops_refusal_is_unsent_by_its_fields_and_never_by_its_sentence() {
    let refusal = |code: &str, retry: &str| {
        left_unsent(&TeamAnswer {
            exit_code: 1,
            stdout: String::new(),
            stderr: json!({ "ok": false, "error": {
                "code": code, "message": "it moved since that look", "retry": retry,
            } })
            .to_string(),
        })
    };
    let moved = Some(walk_words::CONTROL_MOVED);
    assert_eq!(refusal(error_code::ELEMENT_NOT_FOUND, "safe"), moved);
    assert_eq!(refusal(error_code::WINDOW_STALE, "safe"), moved);
    assert_eq!(refusal(error_code::ELEMENT_NOT_FOUND, "look"), None);
    assert_eq!(refusal(error_code::ACTION_TIMEOUT, "look"), None);
}

/// The caller's text, there before the walk began or read by nobody then,
/// shows nothing until a check finds it gone.
#[test]
fn a_text_that_stood_before_the_walk_shows_nothing_until_it_goes() {
    // A page that does not answer is asked once more, so nobody read it twice.
    for (first, before) in [(vec![Some(1u64)], Some(true)), (vec![None, None], None)] {
        let counts = RefCell::new(first.into_iter().chain([Some(1), Some(0), Some(1)]));
        let mut send = |_, _: &[String], _: &[String]| {
            ok(&json!({ "count": counts.borrow_mut().next().flatten() }).to_string())
        };
        let mut world = GoalWorld::new(
            &mut send,
            Aim::Pane {
                label: "page".into(),
            },
            Seen::default(),
            Some("Done".into()),
            60_000,
            0,
        );
        let said = world.reached();
        assert_eq!(said, before);
        world.until_stood(said);
        assert_eq!(world.reached(), None, "{before:?}: it says nothing");
        assert_eq!(world.reached(), Some(false));
        assert_eq!(world.reached(), Some(true), "it went and came back");
    }
}

#[test]
fn mobile_goal_uses_the_same_device_and_its_look_for_every_road() {
    for platform in [EmulatorPlatform::Ios, EmulatorPlatform::Android] {
        let road = Road::new(|verb| match verb {
            "marks" => ok(&json!({"ok": true, "result": {
                "lookId": "mobile-look", "items": [{"mark": 2, "role": "button", "label": "일반"}]
            }})
            .to_string()),
            "click" => ok(r#"{"ok":true}"#),
            "find" => ok(r#"{"ok":true,"result":{"count":0}}"#),
            _ => refused(),
        });
        let mut send = road.road();
        let aim = Aim::Phone {
            platform,
            device: "phone".into(),
        };
        let mut world = GoalWorld::new(
            &mut send,
            aim.clone(),
            Seen::default(),
            Some("완료".into()),
            60_000,
            0,
        );
        let screen = world.look().unwrap();
        assert_eq!(
            screen.at,
            Seen::Phone {
                platform,
                device: "phone".into()
            }
        );
        assert_eq!(super::super::seat_of(aim.surface()).id, "emulator");
        assert!(world.press(2));
        assert_eq!(world.reached(), Some(false));
        assert_eq!(road.tool(0), RecipeTool::Emulator);
        assert_eq!(
            road.argv(0),
            [
                "marks",
                "--platform",
                platform.as_str(),
                "--device",
                "phone",
                "--json"
            ]
        );
        assert_eq!(
            road.argv(1),
            [
                "click",
                "--platform",
                platform.as_str(),
                "--device",
                "phone",
                "--json",
                "--mark",
                "2",
                "--look",
                "mobile-look",
                "--text",
                "완료"
            ]
        );
        assert_eq!(
            road.argv(2),
            [
                "find",
                "--platform",
                platform.as_str(),
                "--device",
                "phone",
                "--json",
                "--text",
                "완료"
            ]
        );
        assert!(screen_of(&aim, &json!({"items": []})).is_none());
    }
}

/// A press that waited for its screen to stop changing (an iOS click,
/// t-6385) is checked in the look the next step takes: one `marks --text`
/// counts the caller's words by the check's own rule and is kept, the next
/// look takes no road, and the next press goes out against the kept look.
#[test]
fn a_settled_press_is_checked_in_the_look_the_next_step_takes() {
    let settle = json!({ "ms": 1_080, "reads": 18, "settle": "still" });
    let answer_settle = settle.clone();
    let road = Road::new(move |verb| match verb {
        "marks" => ok(&json!({"ok": true, "result": {
            "lookId": "after-press", "count": 0,
            "items": [{"mark": 1, "role": "button", "label": "정보"}]
        }})
        .to_string()),
        "click" => ok(&json!({"ok": true, "result": {
            "performed": true, "settle": answer_settle
        }})
        .to_string()),
        _ => refused(),
    });
    let mut send = road.road();
    let aim = Aim::Phone {
        platform: EmulatorPlatform::Ios,
        device: "phone".into(),
    };
    let mut world = GoalWorld::new(
        &mut send,
        aim,
        Seen::default(),
        Some("iOS 버전".into()),
        60_000,
        0,
    );
    world.look().unwrap();
    assert!(world.press(1));
    assert_eq!(
        world.settled(),
        Some(Settled {
            note: settle,
            screen: None
        })
    );
    assert_eq!(world.reached(), Some(false));
    let calls = || road.said.borrow().len();
    assert_eq!(
        road.argv(2),
        [
            "marks",
            "--platform",
            "ios",
            "--device",
            "phone",
            "--json",
            "--text",
            "iOS 버전"
        ],
        "the reach check is the next look, counting"
    );
    let next = world.look().unwrap();
    assert_eq!(calls(), 3, "the next look took no road");
    assert_eq!(next.items[0]["label"], json!("정보"));
    assert!(world.press(1));
    let press = road.argv(3);
    let look = press.iter().position(|word| word == "--look").unwrap();
    assert_eq!(
        press[look + 1],
        "after-press",
        "the press goes out against the kept look"
    );
    assert_eq!(press[press.len() - 2..], ["--text", "iOS 버전"]);
}

/// A press that counted the caller's words in the tree it settled on ends the
/// walk on that count: nothing is looked at again (t-6385).
#[test]
fn a_settled_press_that_counted_the_words_ends_the_walk_without_a_look() {
    let road = Road::new(|verb| match verb {
        "click" => ok(&json!({"ok": true, "result": {
            "settle": { "ms": 900, "reads": 15, "settle": "still" }, "count": 1
        }})
        .to_string()),
        "marks" => ok(&json!({"ok": true, "result": {
            "lookId": "first", "items": [{"mark": 1, "role": "button", "label": "정보"}]
        }})
        .to_string()),
        _ => refused(),
    });
    let mut send = road.road();
    let mut world = GoalWorld::new(
        &mut send,
        Aim::Phone {
            platform: EmulatorPlatform::Ios,
            device: "phone".into(),
        },
        Seen::default(),
        Some("iOS 버전".into()),
        60_000,
        0,
    );
    world.look().unwrap();
    assert!(world.press(1));
    assert_eq!(world.reached(), Some(true));
    assert_eq!(
        road.said.borrow().len(),
        2,
        "a look and a press, nothing more"
    );
}

/// A press asked for a preview (a walk asking ahead, t-6385) hands back the
/// screen it settled on, numbered as a look of it would be; a phone's world
/// never asks ahead of its press, and neither does a page's that asks ahead
/// (t-9712): it asks on the page its press changed. A window's still does.
#[test]
fn a_press_asked_for_a_preview_hands_back_the_screen_it_settled_on() {
    let road = Road::new(|verb| match verb {
        "marks" => ok(&json!({"ok": true, "result": {
            "lookId": "first", "items": [{"mark": 3, "role": "button", "label": "일반"}]
        }})
        .to_string()),
        "click" => ok(&json!({"ok": true, "result": {
            "settle": { "ms": 740, "reads": 3, "settle": "still" },
            "preview": {
                "items": [{"mark": 2, "role": "button", "label": "정보"}],
                "legend": "2 button 정보 @201,396"
            }
        }})
        .to_string()),
        _ => refused(),
    });
    let mut send = road.road();
    let mut world = GoalWorld::new(
        &mut send,
        Aim::Phone {
            platform: EmulatorPlatform::Ios,
            device: "phone".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .previewing(true);
    assert!(!world.asks_ahead_of_the_press());
    world.look().unwrap();
    assert!(world.press(3));
    assert_eq!(road.argv(1).last().map(String::as_str), Some("--preview"));
    let screen = world.settled().and_then(|settled| settled.screen).unwrap();
    assert_eq!(
        screen.at,
        Seen::Phone {
            platform: EmulatorPlatform::Ios,
            device: "phone".into()
        }
    );
    assert_eq!(screen.items[0]["label"], json!("정보"));

    let road = Road::new(|_| refused());
    let mut send = road.road();
    let page = GoalWorld::new(
        &mut send,
        Aim::Pane {
            label: "main".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .previewing(true);
    assert!(!page.asks_ahead_of_the_press());
    drop(page);

    let road = Road::new(|_| refused());
    let mut send = road.road();
    let window = GoalWorld::new(
        &mut send,
        Aim::App {
            name: "계산기".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .previewing(true);
    assert!(window.asks_ahead_of_the_press());
}

/// The count a look answers decides the check as `find`'s did.
#[test]
fn a_settled_press_that_reached_the_words_ends_on_the_looks_own_count() {
    let road = Road::new(|verb| match verb {
        "marks" => ok(&json!({"ok": true, "result": {
            "lookId": "about", "count": 1, "items": []
        }})
        .to_string()),
        "click" => ok(&json!({"ok": true, "result": {
            "settle": { "ms": 900, "reads": 15, "settle": "still" }
        }})
        .to_string()),
        _ => refused(),
    });
    let mut send = road.road();
    let mut world = GoalWorld::new(
        &mut send,
        Aim::Phone {
            platform: EmulatorPlatform::Ios,
            device: "phone".into(),
        },
        Seen::default(),
        Some("iOS 버전".into()),
        60_000,
        0,
    );
    world.look().unwrap();
    assert!(world.press(1));
    assert_eq!(world.reached(), Some(true));
}

#[test]
fn a_press_cannot_outlive_the_goal_budget_after_its_look() {
    let road = Road::new(|verb| match verb {
        "observe" => ok(&desktop_answer()),
        _ => ok("{}"),
    });
    let mut send = road.road();
    let mut world = GoalWorld::new(
        &mut send,
        Aim::App {
            name: "Settings".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    );
    assert!(world.look().is_some());
    world.spent_ms = world.deadline_ms;
    assert!(!world.press(1));
    assert_eq!(
        road.said.borrow().len(),
        2,
        "an expired goal sends no input — the look's two reads and nothing after"
    );
}

#[test]
fn a_caller_who_wrote_no_condition_is_asked_nothing_and_is_told_nothing() {
    let road = Road::new(|verb| match verb {
        "observe" => ok(&desktop_answer()),
        _ => ok("{}"),
    });
    let mut road_fn = road.road();
    let mut world = GoalWorld::new(
        &mut road_fn,
        Aim::App { name: "x".into() },
        Seen::default(),
        None,
        60_000,
        0,
    );

    assert_eq!(world.reached(), None, "no condition, no verdict");
    assert!(
        road.said.borrow().is_empty(),
        "and no check verb was asked either"
    );
}

#[test]
fn a_screen_that_will_not_answer_is_not_a_screen() {
    for answer in [refused(), ok("not json"), ok("{}")] {
        let road = Road::new(move |_| answer.clone());
        let mut road_fn = road.road();
        let mut world = GoalWorld::new(
            &mut road_fn,
            Aim::App { name: "x".into() },
            Seen::default(),
            None,
            60_000,
            0,
        );
        assert!(world.look().is_none());
    }
    // A door that refuses the press is a press that did not happen.
    let road = Road::new(|_| refused());
    let mut road_fn = road.road();
    let mut world = GoalWorld::new(
        &mut road_fn,
        Aim::App { name: "x".into() },
        Seen::default(),
        Some("x".into()),
        60_000,
        0,
    );
    assert!(!world.press(1));
    assert_eq!(world.reached(), Some(false));
}

#[test]
fn what_is_left_of_the_calls_clock_counts_what_was_spent_before_the_walk() {
    let road = Road::new(|_| ok("{}"));
    let mut road_fn = road.road();
    let mut world = GoalWorld::new(
        &mut road_fn,
        Aim::App { name: "x".into() },
        Seen::default(),
        None,
        10_000,
        9_000,
    );
    assert!(world.left_ms() <= 1_000);

    let mut road_fn = road.road();
    let mut spent = GoalWorld::new(
        &mut road_fn,
        Aim::App { name: "x".into() },
        Seen::default(),
        None,
        1_000,
        9_000,
    );
    assert_eq!(spent.left_ms(), 0, "a clock past its deadline has nothing");
}

// ---- Entering a written value into a field the look read (t-6720) ----

use std::sync::Arc;

use zerocode_core::agent_browser::TYPE_VALUE_FLAG;
use zerocode_core::screen_action::{ActionChoice, Chosen, Guard};

use super::super::tests::{FakeJudge, Pen, entry, goal, memory, pick};
use super::super::value::{Answered, Written};
use super::super::{Judged, Mode, TYPED, Typed, ValueSource, run};

/// The one field a page's look read — a city box — and a button beside it,
/// with what the page read beside its numbers in the same pass (U4's
/// snapshot): the document, and the field's own words and value.
fn a_page_with_a_field(epoch: &str, now: &str, selector: &str) -> String {
    json!({
        "items": [
            { "mark": 1, "role": "textbox", "tag": "input", "label": "City",
              "selector": selector, "centerX": 120.0, "centerY": 40.0 },
            { "mark": 2, "role": "button", "tag": "button", "label": "Advance",
              "selector": "#advance", "centerX": 300.0, "centerY": 40.0 },
        ],
        "count": 2,
        (zerocode_core::screen_action::snapshot::EPOCH_KEY): epoch,
        (zerocode_core::screen_action::snapshot::FIELDS_KEY): [{
            "mark": 1, "kind": "text", "secret": false,
            "label": "Destination", "placeholder": "City",
            "near": "Travel search", "value": now,
        }],
    })
    .to_string()
}

/// One call a road was handed: the tool, the argv it ran, the argv it logged.
type Call = (RecipeTool, Vec<String>, Vec<String>);

fn desktop_form_answer() -> Value {
    json!({
        "tree": {"text": "Search", "window": {"id": 7, "title": "Editor", "width": 800, "height": 600}},
        "marks": {
            "lookId": "field-look", "app": "Editor", "documentEpoch": "[42,7]",
            "items": [{"mark": 1, "role": "text field", "label": "Search", "centerX": 40, "centerY": 80}],
            "fields": [{"mark": 1, "kind": "text", "secret": false, "label": "Search",
                "value": "", "placeholder": "Words", "near": "Document", "identity": [3, "field", "Document"]}]
        }
    })
}

/// A look reads every control and every word at its own place, so a page's
/// wrappers stand between them as lines that say nothing.
#[test]
fn a_looks_empty_wrappers_take_no_room_in_what_the_question_shows() {
    let mut lines: Vec<String> = (0..zerocode_core::screen_action::SHOWS_LINE_CAP)
        .map(|index| format!("\t\t{} container", 4_000 + index))
        .collect();
    lines.push("\t\t\t4100 text Order received".into());
    lines.push("\t\t4101 container Receipt".into());
    let mut answer = desktop_form_answer();
    answer["tree"]["text"] = json!(lines.join("\n"));
    let aim = Aim::App {
        name: "Editor".into(),
    };
    let (seen, _) = screen_of(&aim, &answer).unwrap();
    assert_eq!(
        seen.shows,
        ["4100 text Order received", "4101 container Receipt"]
    );
}

#[test]
fn a_desktop_field_is_not_entered_twice_when_its_mark_number_changes() {
    let mut answer = desktop_form_answer();
    let aim = Aim::App {
        name: "Editor".into(),
    };
    let (seen, _) = screen_of(&aim, &answer).unwrap();
    let identity = super::super::field_identity_of(&seen, 1).unwrap();
    answer["marks"]["items"][0]["mark"] = json!(5);
    answer["marks"]["fields"][0]["mark"] = json!(5);
    answer["marks"]["fields"][0]["value"] = json!("entered");
    let (after, _) = screen_of(&aim, &answer).unwrap();
    assert!(after.fields_left(&[identity]).is_empty());
}

#[test]
fn desktop_typing_is_one_pinned_verified_write_without_global_keys() {
    let calls = RefCell::new(Vec::<Call>::new());
    let mut send = |tool, argv: &[String], logged: &[String]| {
        calls
            .borrow_mut()
            .push((tool, argv.to_vec(), logged.to_vec()));
        match argv[0].as_str() {
            "observe" => ok(&desktop_form_answer().to_string()),
            "set-value" => ok(r#"{"action":{"verification":{"state":"verified"}}}"#),
            _ => refused(),
        }
    };
    let (pen, writes, _) = Pen::writing("a new query");
    let mut world = GoalWorld::new(
        &mut send,
        Aim::App {
            name: "Editor".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .writing(Box::new(pen))
    .remembering(memory());
    world.look().unwrap();
    assert!(world.types());
    assert!(matches!(
        world.type_into(1, "Search for a new query"),
        Typed::Entered { chars: 11, .. }
    ));
    assert_eq!(writes.get(), 1);
    let calls = calls.borrow();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].0, RecipeTool::Computer);
    let command = zerocode_core::computer_use::parse_command(&calls[1].1).unwrap();
    assert_eq!(command.params["mark"], 1);
    assert_eq!(command.params["look"], "field-look");
    assert!(!command.params.as_object().unwrap().contains_key("app"));
    assert!(!calls[1].2.join(" ").contains("a new query"));
}

#[test]
fn desktop_typing_never_reports_unverified_input_as_typed_or_retries_it() {
    for state in [json!("unverified"), Value::Null] {
        let writes = std::cell::Cell::new(0);
        let mut send = |_, argv: &[String], _: &[String]| {
            if argv[0] == "observe" {
                return ok(&desktop_form_answer().to_string());
            }
            writes.set(writes.get() + 1);
            ok(&json!({"action": {"verification": {"state": state}}}).to_string())
        };
        let (pen, _, _) = Pen::writing("query");
        let mut world = GoalWorld::new(
            &mut send,
            Aim::App {
                name: "Editor".into(),
            },
            Seen::default(),
            None,
            60_000,
            0,
        )
        .writing(Box::new(pen))
        .remembering(memory());
        world.look().unwrap();
        assert!(matches!(
            world.type_into(1, "Search"),
            Typed::Unverified { .. }
        ));
        assert_eq!(writes.get(), 1);
    }
}

#[test]
fn desktop_unclassified_or_secret_fields_never_reach_the_value_writer() {
    for secret in [Value::Null, json!(true)] {
        let mut answer = desktop_form_answer();
        answer["marks"]["fields"][0]["secret"] = secret;
        let road = Road::new(move |_| ok(&answer.to_string()));
        let mut send = road.road();
        let (pen, writes, _) = Pen::writing("never sent");
        let mut world = GoalWorld::new(
            &mut send,
            Aim::App {
                name: "Editor".into(),
            },
            Seen::default(),
            None,
            60_000,
            0,
        )
        .writing(Box::new(pen))
        .remembering(memory());
        world.look().unwrap();
        assert!(matches!(world.type_into(1, "Search"), Typed::Refused(_)));
        assert_eq!(writes.get(), 0);
        assert_eq!(road.said.borrow().len(), 1);
    }
}

#[test]
fn a_desktop_write_with_unverified_readback_counts_once_and_stops_the_walk() {
    let road = Road::new(|verb| match verb {
        "observe" => ok(&desktop_form_answer().to_string()),
        "set-value" => ok(r#"{"action":{"verification":{"state":"unverified"}}}"#),
        _ => refused(),
    });
    let mut send = road.road();
    let (pen, writes, _) = Pen::writing("query");
    let mut world = GoalWorld::new(
        &mut send,
        Aim::App {
            name: "Editor".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .writing(Box::new(pen))
    .remembering(memory());
    let mut judge = FakeJudge::saying(vec![entry(1), entry(1)]);
    let walked = run(Mode::On, true, &goal(4), &mut judge, &mut world);
    assert_eq!(walked.pressed, 1);
    assert_eq!(walked.typed, 1);
    assert_eq!(walked.rows.len(), 1);
    assert_eq!(walked.rows[0]["reason"], "type_unverified");
    assert_eq!(writes.get(), 1);
    assert_eq!(road.said.borrow().len(), 2);
}

#[test]
fn desktop_shortcuts_keep_the_observed_window_and_never_accept_model_key_strings() {
    let road = Road::new(|verb| {
        if verb == "observe" {
            ok(&desktop_form_answer().to_string())
        } else {
            ok("{}")
        }
    });
    let mut send = road.road();
    let mut world = GoalWorld::new(
        &mut send,
        Aim::App {
            name: "Editor".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    );
    world.look().unwrap();
    for action in [
        Navigation::FocusNext,
        Navigation::FocusPrevious,
        Navigation::Escape,
        Navigation::Find,
        Navigation::SelectAll,
    ] {
        assert!(world.navigate(action));
    }
    for (_, argv) in road.said.borrow().iter().skip(1) {
        let command = zerocode_core::computer_use::parse_command(argv).unwrap();
        assert_eq!(command.params["app"], "Editor");
        assert_eq!(command.params["windowId"], 7);
        assert!(matches!(
            command.method,
            zerocode_core::computer_use::ComputerMethod::PressKey
                | zerocode_core::computer_use::ComputerMethod::Hotkey
        ));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_pixel_inspection_adds_ocr_to_the_next_look_and_to_independent_success_checks() {
    let road = Road::new(|verb| {
        if verb == "observe" {
            ok(&desktop_form_answer().to_string())
        } else {
            ok("{}")
        }
    });
    let mut send = road.road();
    let mut world = GoalWorld::new(
        &mut send,
        Aim::App {
            name: "Editor".into(),
        },
        Seen::default(),
        Some("Finished".into()),
        60_000,
        0,
    );
    world.look().unwrap();
    assert!(world.navigate(Navigation::ReadPixels));
    assert_eq!(road.said.borrow().len(), 1);
    assert!(!world.navigation().contains(&Navigation::ReadPixels));
    world.look().unwrap();
    assert!(road.argv(1).iter().any(|word| word == "--ocr"));
    assert_eq!(world.until_before(Some(false)), Some(true));
    assert!(road.argv(2).iter().any(|word| word == "--ocr"));
    world.reached();
    assert!(road.argv(3).iter().any(|word| word == "--ocr"));
}

#[cfg(target_os = "macos")]
#[test]
fn switching_readers_does_not_count_an_existing_pixel_result_as_a_new_success() {
    let drawn = std::cell::Cell::new(true);
    let mut send = |_, argv: &[String], _: &[String]| {
        if argv[0] == "observe" {
            ok(&desktop_form_answer().to_string())
        } else if argv.iter().any(|word| word == "--ocr") {
            if drawn.get() {
                ok("{}")
            } else {
                TeamAnswer {
                    exit_code: 1,
                    stdout: String::new(),
                    stderr: json!({ "error": { "code":
                        zerocode_core::computer_use_protocol::error_code::TIMEOUT } })
                    .to_string(),
                }
            }
        } else {
            refused()
        }
    };
    let mut world = GoalWorld::new(
        &mut send,
        Aim::App {
            name: "Editor".into(),
        },
        Seen::default(),
        Some("Finished".into()),
        60_000,
        0,
    );
    world.look().unwrap();
    let mut walked = super::super::Walked::default();
    let mut earlier = json!({});
    assert!(!super::super::check_goal(
        &mut world,
        &mut walked,
        &mut earlier
    ));
    walked.rows.push(earlier);
    assert!(world.navigate(Navigation::ReadPixels));
    world.look().unwrap();
    assert_eq!(walked.agreed, Some(false));
    let mut check = |drawn_now: bool, walked: &mut super::super::Walked| {
        drawn.set(drawn_now);
        let mut row = json!({});
        let reached = super::super::check_goal(&mut world, walked, &mut row);
        (reached, row)
    };
    // The text the new reader finds may have stood all along: no arrival, and
    // the blind reader's "not there" is no mark on the presses either.
    let (reached, row) = check(true, &mut walked);
    assert!(!reached);
    assert!(row.get("recheck").is_none(), "{row}");
    assert_eq!(walked.agreed, None);
    assert!(walked.rows[0].get("recheck").is_none());
    assert_eq!(walked.rows[0]["priorOracleCheck"]["recheck"], false);
    // Gone and back, it came of the walk.
    assert!(!check(false, &mut walked).0);
    let (reached, row) = check(true, &mut walked);
    assert!(reached);
    assert_eq!(row["checkSource"], "ocr");
    assert_eq!(world.until_before(Some(false)), Some(true));
}

#[cfg(target_os = "macos")]
#[test]
fn an_unreadable_pixel_oracle_is_unknown_not_proof_that_the_goal_was_absent() {
    let mut send = |_, argv: &[String], _: &[String]| {
        if argv[0] == "observe" {
            ok(&desktop_form_answer().to_string())
        } else {
            refused()
        }
    };
    let mut world = GoalWorld::new(
        &mut send,
        Aim::App {
            name: "Editor".into(),
        },
        Seen::default(),
        Some("Finished".into()),
        60_000,
        0,
    );
    world.look().unwrap();
    assert!(world.navigate(Navigation::ReadPixels));
    world.look().unwrap();
    assert_eq!(world.until_before(Some(false)), None);
    assert_eq!(world.reached(), None);
}

/// A road that keeps what it was handed to run AND what it was handed to
/// log, and answers from what the test's page says now.
struct Kept {
    calls: RefCell<Vec<Call>>,
    page: RefCell<String>,
}

impl Kept {
    fn on(page: String) -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            page: RefCell::new(page),
        }
    }
    fn road(&self) -> impl FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer + '_ {
        move |tool, argv, logged| {
            self.calls
                .borrow_mut()
                .push((tool, argv.to_vec(), logged.to_vec()));
            match argv.first().map(String::as_str) {
                Some("marks") => ok(&self.page.borrow()),
                Some("click" | "type") => ok("{}"),
                Some("find") => ok(r#"{"count":0}"#),
                _ => refused(),
            }
        }
    }
    fn verbs(&self) -> Vec<String> {
        self.calls
            .borrow()
            .iter()
            .map(|(_, argv, _)| argv[0].clone())
            .collect()
    }
}

/// The value seat is asked only when the walk's judgment chose to TYPE
/// and the walk goes on to type: a press, `give_up` and `done` write
/// nothing — there is no scroll operation to ask about — and neither does
/// a seat that only records, a guard that stops the step, or an entry under
/// the press floor. An entry writes once.
#[test]
fn only_type_text_calls_the_value_generator() {
    let walk = |answer: Judged, acting: bool| -> (usize, Vec<String>) {
        let road = Kept::on(a_page_with_a_field("doc-1", "", "#destination"));
        let mut send = road.road();
        let (pen, writes, _) = Pen::writing("London");
        let mut world = GoalWorld::new(
            &mut send,
            Aim::Pane {
                label: "browser-9".into(),
            },
            Seen::default(),
            None,
            60_000,
            0,
        )
        .writing(Box::new(pen))
        .remembering(memory());
        let mut judge = FakeJudge::saying(vec![answer]);
        let _ = run(Mode::On, acting, &goal(1), &mut judge, &mut world);
        drop(world);
        (writes.get(), road.verbs())
    };
    let ended = |chosen: Chosen| {
        Judged::Chose(
            ActionChoice {
                chosen,
                probabilities: std::collections::BTreeMap::new(),
                confidence: 0.9,
                guard: None,
            }
            .into(),
        )
    };
    for (name, answer) in [
        ("click", pick(2)),
        ("give_up", ended(Chosen::GiveUp)),
        ("done", ended(Chosen::Done)),
    ] {
        let (writes, verbs) = walk(answer, true);
        assert_eq!(writes, 0, "{name} wrote a value");
        assert!(!verbs.iter().any(|verb| verb == "type"), "{name} typed");
    }
    let (writes, verbs) = walk(entry(1), true);
    assert_eq!(writes, 1, "an entry writes once");
    assert_eq!(verbs, ["marks", "click", "type"]);

    // A seat that only records, an entry under the floor and an entry on a
    // screen whose guard stops it write nothing and type nothing.
    let (writes, verbs) = walk(entry(1), false);
    assert_eq!((writes, verbs.len()), (0, 1), "a recording seat");
    let mut unsure = entry(1);
    if let Judged::Chose(read) = &mut unsure {
        read.choice.confidence = 0.29;
    }
    let (writes, verbs) = walk(unsure, true);
    assert_eq!((writes, verbs.len()), (0, 1), "under the floor");
    let mut walled = entry(1);
    if let Judged::Chose(read) = &mut walled {
        read.choice.guard = Some(Guard {
            instructed: 0.0,
            walled: 0.95,
        });
    }
    let (writes, verbs) = walk(walled, true);
    assert_eq!((writes, verbs.len()), (0, 1), "a wall");
}

/// What makes a second write the same write: the same goal, the same words
/// around the same field holding the same value, in the same document. A
/// retry and a replay of that write type the value from memory with no
/// model asked; a changed document, value, field or goal asks afresh, and a
/// look that named no document never reuses anything.
#[test]
fn identical_value_input_reuses_but_changed_document_or_value_does_not() {
    let road = Kept::on(a_page_with_a_field("doc-1", "", "#destination"));
    let mut send = road.road();
    let (pen, writes, _) = Pen::writing("London");
    let values = memory();
    let mut world = GoalWorld::new(
        &mut send,
        Aim::Pane {
            label: "browser-9".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .writing(Box::new(pen))
    .remembering(Arc::clone(&values));
    let goal = "Set the destination to London";
    let enter = |world: &mut GoalWorld<'_, _>, page: String, goal: &str| {
        *road.page.borrow_mut() = page;
        world.look().expect("a look");
        world.type_into(1, goal)
    };

    let first = enter(
        &mut world,
        a_page_with_a_field("doc-1", "", "#destination"),
        goal,
    );
    assert!(
        matches!(
            &first,
            Typed::Entered {
                source: ValueSource::Written { .. },
                chars: 6
            }
        ),
        "{first:?}"
    );
    assert_eq!(writes.get(), 1);
    // The same input again — a retry: typed from memory, no write.
    let retried = enter(
        &mut world,
        a_page_with_a_field("doc-1", "", "#destination"),
        goal,
    );
    assert_eq!(
        retried,
        Typed::Entered {
            source: ValueSource::Reused,
            chars: 6
        }
    );
    assert_eq!(writes.get(), 1, "a retry of the same input writes nothing");

    // Anything that changed asks afresh.
    let changed = [
        (
            "another document",
            a_page_with_a_field("doc-2", "", "#destination"),
            goal,
        ),
        (
            "another value in the field",
            a_page_with_a_field("doc-2", "Lon", "#destination"),
            goal,
        ),
        (
            "another field",
            a_page_with_a_field("doc-2", "Lon", "#origin"),
            goal,
        ),
        (
            "another goal",
            a_page_with_a_field("doc-2", "Lon", "#origin"),
            "Set the destination to Paris",
        ),
    ];
    for (at, (why, page, goal)) in changed.into_iter().enumerate() {
        let typed = enter(&mut world, page, goal);
        assert!(
            matches!(
                typed,
                Typed::Entered {
                    source: ValueSource::Written { .. },
                    ..
                }
            ),
            "{why}: {typed:?}"
        );
        assert_eq!(writes.get(), 2 + at, "{why} is a new write");
    }
    // A look that named no document is never vouched for.
    for _ in 0..2 {
        let before = writes.get();
        let typed = enter(
            &mut world,
            a_page_with_a_field("", "", "#destination"),
            goal,
        );
        assert!(matches!(
            typed,
            Typed::Entered {
                source: ValueSource::Written { .. },
                ..
            }
        ));
        assert_eq!(writes.get(), before + 1, "no document, no reuse");
    }
    drop(world);

    // A replay — another walk, the same window's memory, the same input —
    // types the first write's value without asking.
    let (pen, rewrites, _) = Pen::writing("never asked");
    let replay_road = Kept::on(a_page_with_a_field("doc-1", "", "#destination"));
    let mut replay_send = replay_road.road();
    let mut replay = GoalWorld::new(
        &mut replay_send,
        Aim::Pane {
            label: "browser-9".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .writing(Box::new(pen))
    .remembering(values);
    replay.look().expect("a look");
    assert_eq!(
        replay.type_into(1, goal),
        Typed::Entered {
            source: ValueSource::Reused,
            chars: 6
        }
    );
    assert_eq!(
        rewrites.get(),
        0,
        "a replay of the same input writes nothing"
    );
    let typed_argv = replay_road
        .calls
        .borrow()
        .iter()
        .find(|(_, argv, _)| argv[0] == "type")
        .map(|(_, argv, _)| argv.clone())
        .expect("typed");
    assert_eq!(typed_argv[4], "London", "the value the first write wrote");
}

/// A written value reaches the page down the door's value road — `type
/// <pane> <selector> --value`, the shape the stdin road sends — into the
/// field the look itself named, pressed first by its pinned number. It is
/// never in what the log keeps (`[6 chars]` in its place), never on a
/// walk's row, never in what a writer's debug line prints, and the model is
/// asked about the words around the box, never the box's value.
#[test]
fn generated_value_reaches_stdin_and_is_never_in_argv_or_logs() {
    let road = Kept::on(a_page_with_a_field("doc-1", "Zur", "#destination"));
    let mut send = road.road();
    let (pen, writes, asked) = Pen::writing("London");
    let mut world = GoalWorld::new(
        &mut send,
        Aim::Pane {
            label: "browser-9".into(),
        },
        Seen::default(),
        Some("Arrived".into()),
        60_000,
        0,
    )
    .writing(Box::new(pen))
    .remembering(memory());
    let mut judge = FakeJudge::saying(vec![entry(1)]);
    let walked = run(Mode::On, true, &goal(1), &mut judge, &mut world);
    drop(world);

    assert_eq!(writes.get(), 1);
    assert_eq!(walked.typed, 1);
    let calls = road.calls.borrow();
    let verbs: Vec<&str> = calls.iter().map(|(_, argv, _)| argv[0].as_str()).collect();
    assert_eq!(verbs, ["marks", "click", "type", "find"]);
    // The field is pressed by its pinned number, then typed by the look's
    // own selector for it — nothing composed.
    assert_eq!(calls[1].1, ["click", "browser-9", "--mark", "1"]);
    assert_eq!(
        calls[2].1,
        [
            "type",
            "browser-9",
            "#destination",
            TYPE_VALUE_FLAG,
            "London"
        ],
        "the value rides the door's value slot, the stdin road's shape"
    );
    assert_eq!(
        calls[2].2,
        [
            "type",
            "browser-9",
            "#destination",
            TYPE_VALUE_FLAG,
            "[6 chars]"
        ],
        "the log keeps the flag and hides the value"
    );
    for (_, _, logged) in calls.iter() {
        assert!(
            !logged.iter().any(|word| word.contains("London")),
            "a logged line holds the value: {logged:?}"
        );
    }
    let rows = serde_json::to_string(&walked.rows).expect("rows");
    assert!(!rows.contains("London"), "a row holds the value: {rows}");
    assert!(
        !rows.contains("Zur"),
        "a row holds the field's value: {rows}"
    );
    assert_eq!(walked.rows[0][TYPED]["source"], json!("written"));
    assert_eq!(walked.rows[0][TYPED]["chars"], json!(6));
    // The row says which road wrote the value and which it passed over, and
    // why (t-10372): a road `auto` passed over is never a quiet one.
    assert_eq!(walked.rows[0][TYPED]["road"], json!("codex_login"));
    assert_eq!(
        walked.rows[0][TYPED]["passedOver"],
        json!(["claude_login=quota_wall"])
    );
    // The model was asked about the words around the box — never what the
    // box held.
    let question = asked.borrow().join("\n");
    assert!(question.contains("Destination") && question.contains("Travel search"));
    assert!(!question.contains("Zur"), "{question}");
    let written = Written {
        value: "London".into(),
        model: "m".into(),
        ms: 1,
        answered: Answered::default(),
    };
    assert!(!format!("{written:?}").contains("London"));
}

/// A walk given the text it will type (`walk --value`, t-197490) enters
/// exactly that text and asks the writer for nothing. Its row says where the
/// text came from and how long it was — never what it was: not in a row, not
/// in the line the log keeps, not in what the judge is asked, not in what the
/// writer would have been asked, not in the memory a retry types from.
#[test]
fn a_given_value_is_typed_as_given_and_the_writer_is_asked_for_nothing() {
    let road = Kept::on(a_page_with_a_field("doc-1", "Zur", "#destination"));
    let mut send = road.road();
    let (pen, writes, asked) = Pen::writing("London");
    let values = memory();
    let mut world = GoalWorld::new(
        &mut send,
        Aim::Pane {
            label: "browser-9".into(),
        },
        Seen::default(),
        Some("Arrived".into()),
        60_000,
        0,
    )
    .given(Some("Reykjavik".into()))
    .writing(Box::new(pen))
    .remembering(Arc::clone(&values));
    let mut judge = FakeJudge::saying(vec![entry(1)]);
    let walked = run(Mode::On, true, &goal(1), &mut judge, &mut world);
    drop(world);

    assert_eq!(writes.get(), 0, "the writer was asked for a given value");
    assert!(asked.borrow().is_empty(), "{:?}", asked.borrow());
    assert_eq!(walked.typed, 1);
    let calls = road.calls.borrow();
    let verbs: Vec<&str> = calls.iter().map(|(_, argv, _)| argv[0].as_str()).collect();
    assert_eq!(verbs, ["marks", "click", "type", "find"]);
    assert_eq!(
        calls[2].1,
        [
            "type",
            "browser-9",
            "#destination",
            TYPE_VALUE_FLAG,
            "Reykjavik"
        ],
        "exactly the given text, down the door's value road"
    );
    assert_eq!(
        calls[2].2,
        [
            "type",
            "browser-9",
            "#destination",
            TYPE_VALUE_FLAG,
            "[9 chars]"
        ],
        "the log keeps the flag and hides the text"
    );
    for (_, _, logged) in calls.iter() {
        assert!(
            !logged.iter().any(|word| word.contains("Reykjavik")),
            "a logged line holds the text: {logged:?}"
        );
    }
    assert_eq!(
        walked.rows[0][TYPED],
        json!({ "source": "given", "chars": 9 }),
        "where it came from and how long it was, and no model or road: there was none"
    );
    let rows = serde_json::to_string(&walked.rows).expect("rows");
    assert!(!rows.contains("Reykjavik"), "a row holds the text: {rows}");
    let questions = judge
        .questions
        .iter()
        .map(Value::to_string)
        .collect::<String>();
    assert!(!questions.contains("Reykjavik"), "the judge was told it");
    assert!(
        !format!("{:?}", *held(&values)).contains("Reykjavik"),
        "the memory a retry types from is the writer's, not the caller's"
    );
}

/// The given text is spent by the entry that took it: a second entry in the
/// same walk asks the writer, as every entry did before, and what the writer
/// wrote is what a third types from memory — the given text was never kept.
#[test]
fn a_given_value_is_spent_by_its_entry_and_the_next_entry_asks_the_writer() {
    const GOAL: &str = "Set destination";
    let road = Kept::on(a_page_with_a_field("doc-1", "", "#destination"));
    let mut send = road.road();
    let (pen, writes, _) = Pen::writing("London");
    let values = memory();
    let mut world = GoalWorld::new(
        &mut send,
        Aim::Pane {
            label: "browser-9".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .given(Some("Reykjavik".into()))
    .writing(Box::new(pen))
    .remembering(Arc::clone(&values));
    world.look().expect("a look");

    assert_eq!(
        world.type_into(1, GOAL),
        Typed::Entered {
            source: ValueSource::Given,
            chars: 9
        }
    );
    assert_eq!(writes.get(), 0, "the first entry is the caller's text");
    assert!(
        matches!(
            world.type_into(1, GOAL),
            Typed::Entered {
                source: ValueSource::Written { .. },
                chars: 6
            }
        ),
        "the second entry is written"
    );
    assert_eq!(writes.get(), 1, "and the writer was asked for it");
    assert_eq!(
        world.type_into(1, GOAL),
        Typed::Entered {
            source: ValueSource::Reused,
            chars: 6
        },
        "the third types what the writer wrote"
    );
    assert_eq!(writes.get(), 1);
    drop(world);

    let typed: Vec<String> = road
        .calls
        .borrow()
        .iter()
        .filter(|(_, argv, _)| argv[0] == "type")
        .map(|(_, argv, _)| argv[4].clone())
        .collect();
    assert_eq!(typed, ["Reykjavik", "London", "London"]);
    let memory = format!("{:?}", *held(&values));
    assert!(
        memory.contains("London") && !memory.contains("Reykjavik"),
        "{memory}"
    );
}

/// A field that moved between the look and its press took nothing: the walk
/// looks again, once, and types into it where it stands now, as it presses any
/// control that moved. A second refusal in a row, or any other, ends it.
#[test]
fn a_field_that_moved_is_looked_at_once_more_and_typed_into() {
    let moved = zerocode_core::computer_use_protocol::marks::pin_broken(1).message;
    let other = "페이지 자동화가 실패했습니다".to_string();
    for (refusals, clicks, typed, reason) in [
        (vec![&moved], 2, 1, walk_words::STEPS_SPENT),
        (vec![&moved, &moved], 2, 0, walk_words::CONTROL_MOVED),
        (vec![&other], 1, 0, PRESS_REFUSED),
    ] {
        let page = a_page_with_a_field("doc-1", "", "#destination");
        let left = RefCell::new(refusals.iter());
        let sent = RefCell::new(Vec::<String>::new());
        let mut send = |_: RecipeTool, argv: &[String], _: &[String]| {
            let verb = argv[0].as_str();
            sent.borrow_mut().push(verb.to_string());
            match verb {
                "marks" => ok(&page),
                "click" => match left.borrow_mut().next() {
                    Some(said) => TeamAnswer {
                        exit_code: 1,
                        stdout: String::new(),
                        stderr: format!("zerocode-browser: {said}\n"),
                    },
                    None => ok("{}"),
                },
                "type" => ok("{}"),
                _ => refused(),
            }
        };
        let mut world = GoalWorld::new(
            &mut send,
            Aim::Pane {
                label: "browser-9".into(),
            },
            Seen::default(),
            None,
            60_000,
            0,
        )
        .given(Some("Reykjavik".into()))
        .remembering(memory());
        let mut judge = FakeJudge::saying(vec![entry(1), entry(1)]);
        let walked = run(Mode::On, true, &goal(2), &mut judge, &mut world);
        let count = |verb: &str| sent.borrow().iter().filter(|one| *one == verb).count();
        assert_eq!(
            (count("click"), count("type"), walked.typed),
            (clicks, typed, typed),
            "{refusals:?}"
        );
        assert_eq!(
            super::super::stop_reason(&walked.rows),
            Some(reason),
            "{refusals:?}"
        );
        assert_eq!(
            walked.rows[0][TYPED]["outcome"],
            json!(PRESS_REFUSED),
            "{refusals:?}"
        );
    }
}

/// An entry that was refused entered nothing, so the caller's text is still
/// the next entry's: a press that did not land, or a door that did not take
/// the text, never hands the caller's words over to a model's.
#[test]
fn a_refused_entry_leaves_the_given_value_for_the_next_one() {
    const GOAL: &str = "Set destination";
    for (refusing, why) in [("click", PRESS_REFUSED), ("type", TYPE_REFUSED)] {
        let page = a_page_with_a_field("doc-1", "", "#destination");
        let typed = RefCell::new(Vec::<String>::new());
        let refused_once = std::cell::Cell::new(false);
        let mut send = |_: RecipeTool, argv: &[String], _: &[String]| {
            let verb = argv[0].as_str();
            if verb == "type" {
                typed.borrow_mut().push(argv[4].clone());
            }
            if verb == refusing && !refused_once.replace(true) {
                return refused();
            }
            match verb {
                "marks" => ok(&page),
                "click" | "type" => ok("{}"),
                "find" => ok(r#"{"count":0}"#),
                _ => refused(),
            }
        };
        let (pen, writes, _) = Pen::writing("London");
        let mut world = GoalWorld::new(
            &mut send,
            Aim::Pane {
                label: "browser-9".into(),
            },
            Seen::default(),
            None,
            60_000,
            0,
        )
        .given(Some("Reykjavik".into()))
        .writing(Box::new(pen))
        .remembering(memory());
        world.look().expect("a look");

        assert_eq!(
            world.type_into(1, GOAL),
            Typed::Refused(why.to_string()),
            "{refusing} refused"
        );
        assert_eq!(
            writes.get(),
            0,
            "{refusing}: a refused entry asked the writer"
        );
        assert_eq!(
            world.type_into(1, GOAL),
            Typed::Entered {
                source: ValueSource::Given,
                chars: 9
            },
            "{refusing}: the caller's text is the next entry's"
        );
        assert_eq!(writes.get(), 0, "{refusing}");
        assert!(
            matches!(
                world.type_into(1, GOAL),
                Typed::Entered {
                    source: ValueSource::Written { .. },
                    chars: 6
                }
            ),
            "{refusing}: and the entry after that is written"
        );
        assert_eq!(writes.get(), 1, "{refusing}");
        drop(world);
        let said = typed.borrow();
        let want: &[&str] = if refusing == "type" {
            &["Reykjavik", "Reykjavik", "London"]
        } else {
            &["Reykjavik", "London"]
        };
        assert_eq!(*said, want, "{refusing}: what was typed, in order");
    }
}

/// A walk is given a value to type, not told to type: what the walk's own
/// judgment chose is what is done, and a value nobody chose to enter stays
/// where it is. And the person's switch for typing — a writer set up — is not
/// one a caller's text turns on.
#[test]
fn a_given_value_never_makes_a_walk_type() {
    struct Off;
    impl ValueWriter for Off {
        fn row(&self) -> Option<&'static zerocode_core::type_value::ValueRow> {
            None
        }
        fn ready(&self) -> bool {
            false
        }
        fn write(&mut self, _: &FieldLook<'_>, _: Duration) -> Result<Written, String> {
            panic!("a writer nobody set up was asked");
        }
    }
    let the_page = a_page_with_a_field("doc-1", "", "#destination");
    let aim = || Aim::Pane {
        label: "browser-9".into(),
    };

    // The judgment pressed a button, gave up, or said it was done: nothing
    // was entered, nothing was asked of the writer, and the value is still
    // the caller's, waiting for the entry that the judgment may yet choose.
    let ended = |chosen: Chosen| {
        Judged::Chose(
            ActionChoice {
                chosen,
                probabilities: std::collections::BTreeMap::new(),
                confidence: 0.9,
                guard: None,
            }
            .into(),
        )
    };
    for (name, answer) in [
        ("click", pick(2)),
        ("give_up", ended(Chosen::GiveUp)),
        ("done", ended(Chosen::Done)),
    ] {
        let road = Kept::on(the_page.clone());
        let mut send = road.road();
        let (pen, writes, _) = Pen::writing("London");
        let mut world = GoalWorld::new(&mut send, aim(), Seen::default(), None, 60_000, 0)
            .given(Some("Reykjavik".into()))
            .writing(Box::new(pen))
            .remembering(memory());
        let mut judge = FakeJudge::saying(vec![answer]);
        let walked = run(Mode::On, true, &goal(1), &mut judge, &mut world);
        assert_eq!((walked.typed, writes.get()), (0, 0), "{name} typed");
        assert!(
            !road.verbs().iter().any(|verb| verb == "type"),
            "{name}: {:?}",
            road.verbs()
        );
        world.look().expect("a look");
        assert_eq!(
            world.type_into(1, "Set destination"),
            Typed::Entered {
                source: ValueSource::Given,
                chars: 9
            },
            "{name} spent a value nobody entered"
        );
    }

    // No writer, or one the person never set up: the caller's text is enough
    // to offer an entry — it needs no writer — and offering types nothing.
    let road = Kept::on(the_page);
    let mut send = road.road();
    let mut bare = GoalWorld::new(&mut send, aim(), Seen::default(), None, 60_000, 0)
        .given(Some("Reykjavik".into()));
    bare.look().expect("a look");
    assert!(bare.types(), "a given value is enough to offer an entry");
    assert!(
        !road.verbs().iter().any(|verb| verb == "type"),
        "{:?}",
        road.verbs()
    );
    drop(bare);
    let mut send = road.road();
    let mut off = GoalWorld::new(&mut send, aim(), Seen::default(), None, 60_000, 0)
        .given(Some("Reykjavik".into()))
        .writing(Box::new(Off));
    off.look().expect("a look");
    assert!(off.types(), "whatever writer stands behind the world");
    assert!(
        !road.verbs().iter().any(|verb| verb == "type"),
        "{:?}",
        road.verbs()
    );
    // The text goes in without asking the writer nobody set up, and once it
    // is spent that writer stays off: nothing is offered, nothing is asked.
    assert_eq!(
        off.type_into(1, "Set destination"),
        Typed::Entered {
            source: ValueSource::Given,
            chars: 9
        }
    );
    assert!(!off.types(), "a writer nobody set up stays off");
    drop(off);
    let mut send = road.road();
    let mut spent =
        GoalWorld::new(&mut send, aim(), Seen::default(), None, 60_000, 0).writing(Box::new(Off));
    spent.look().expect("a look");
    assert!(!spent.types(), "no text and no writer: no entry");
}

/// A given value on the desktop goes in as a written one does: pinned to the
/// mark and the look the walk read, down the set-value road, its log line
/// keeping only the count — and asking the helper, as every desktop entry does,
/// for the proof a Return to that very field is held to.
#[test]
fn a_given_value_on_the_desktop_is_one_pinned_write_that_asks_for_the_returns_proof() {
    let calls = RefCell::new(Vec::<Call>::new());
    let proofs = std::cell::Cell::new(0);
    let mut send = |tool, argv: &[String], logged: &[String]| {
        calls
            .borrow_mut()
            .push((tool, argv.to_vec(), logged.to_vec()));
        match argv[0].as_str() {
            "observe" => ok(&desktop_form_answer().to_string()),
            "set-value" => {
                let mut params = json!({});
                crate::computer_use::guarded_submit::apply_outbound("setValue", &mut params);
                if params["requestGuardedKeyProof"] == true {
                    proofs.set(proofs.get() + 1);
                }
                ok(r#"{"action":{"verification":{"state":"verified"}}}"#)
            }
            _ => refused(),
        }
    };
    let (pen, writes, _) = Pen::writing("never written");
    let mut world = GoalWorld::new(
        &mut send,
        Aim::App {
            name: "Editor".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .given(Some("a given query".into()))
    .writing(Box::new(pen))
    .remembering(memory());
    world.look().unwrap();
    assert!(
        matches!(
            world.type_into(1, "Search for it"),
            Typed::Entered {
                source: ValueSource::Given,
                chars: 13
            }
        ),
        "a given value is entered like a written one"
    );
    assert_eq!(writes.get(), 0);
    assert_eq!(
        proofs.get(),
        1,
        "the entry asked the helper for the field's proof, given or written"
    );
    let calls = calls.borrow();
    let command = zerocode_core::computer_use::parse_command(&calls[1].1).unwrap();
    assert_eq!(command.params["mark"], 1);
    assert_eq!(command.params["look"], "field-look");
    assert_eq!(command.params["value"], "a given query");
    assert!(!calls[1].2.join(" ").contains("a given query"));
    assert!(
        calls[1].2.contains(&"[13 chars]".to_string()),
        "{:?}",
        calls[1].2
    );
}

/// A caller's text needs no writer (`walk --value`, t-198057): a walk whose
/// person never set a writer up types it down the same pinned write, offers
/// the entry only while it is unspent, and has nothing to offer once it went
/// in. Its log line keeps the count and no more, and a look that read no
/// field to enter it into offers nothing to anyone.
#[test]
fn a_given_value_is_all_a_desktop_entry_needs_and_is_spent_by_it() {
    let calls = RefCell::new(Vec::<Call>::new());
    let mut send = |tool, argv: &[String], logged: &[String]| {
        calls
            .borrow_mut()
            .push((tool, argv.to_vec(), logged.to_vec()));
        match argv[0].as_str() {
            "observe" => ok(&desktop_form_answer().to_string()),
            "set-value" => ok(r#"{"action":{"verification":{"state":"verified"}}}"#),
            _ => refused(),
        }
    };
    let mut world = GoalWorld::new(
        &mut send,
        Aim::App {
            name: "Editor".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .given(Some("a given query".into()))
    .remembering(memory());
    assert!(!world.types(), "no look yet read a field to enter into");
    world.look().unwrap();
    assert!(world.types(), "the caller's text is enough to offer it");
    assert_eq!(
        world.type_into(1, "Search for it"),
        Typed::Entered {
            source: ValueSource::Given,
            chars: 13
        },
        "and to enter it"
    );
    assert!(!world.types(), "spent by the entry that took it");
    world.look().unwrap();
    assert!(!world.types(), "a look after the entry offers none either");
    assert_eq!(
        world.type_into(1, "Search for it"),
        Typed::Refused(NO_TYPING.to_string()),
        "no text and no writer: nothing is entered, and nothing is guessed"
    );
    drop(world);
    let calls = calls.borrow();
    let entries: Vec<&Call> = calls
        .iter()
        .filter(|(_, argv, _)| argv[0] == "set-value")
        .collect();
    assert_eq!(entries.len(), 1, "one entry, one write");
    let command = zerocode_core::computer_use::parse_command(&entries[0].1).unwrap();
    assert_eq!(command.params["value"], "a given query");
    assert!(entries[0].2.contains(&"[13 chars]".to_string()));
    assert!(!entries[0].2.join(" ").contains("a given query"));
}

/// An entry that was refused entered nothing, so with no writer behind the
/// walk the caller's text is still the next entry's — and still the only text
/// there is.
#[test]
fn with_no_writer_a_refused_entry_leaves_the_given_value_for_the_next_one() {
    for (refusing, why) in [("click", PRESS_REFUSED), ("type", TYPE_REFUSED)] {
        let page = a_page_with_a_field("doc-1", "", "#destination");
        let typed = RefCell::new(Vec::<String>::new());
        let refused_once = std::cell::Cell::new(false);
        let mut send = |_: RecipeTool, argv: &[String], _: &[String]| {
            let verb = argv[0].as_str();
            if verb == "type" {
                typed.borrow_mut().push(argv[4].clone());
            }
            if verb == refusing && !refused_once.replace(true) {
                return refused();
            }
            match verb {
                "marks" => ok(&page),
                "click" | "type" => ok("{}"),
                _ => refused(),
            }
        };
        let mut world = GoalWorld::new(
            &mut send,
            Aim::Pane {
                label: "browser-9".into(),
            },
            Seen::default(),
            None,
            60_000,
            0,
        )
        .given(Some("Reykjavik".into()))
        .remembering(memory());
        world.look().expect("a look");
        assert!(world.types(), "{refusing}");
        assert_eq!(
            world.type_into(1, "Set destination"),
            Typed::Refused(why.to_string()),
            "{refusing} refused"
        );
        assert!(world.types(), "{refusing}: nothing was spent");
        assert_eq!(
            world.type_into(1, "Set destination"),
            Typed::Entered {
                source: ValueSource::Given,
                chars: 9
            },
            "{refusing}: the caller's text is the next entry's"
        );
        assert!(!world.types(), "{refusing}: now it is spent");
        assert_eq!(
            world.type_into(1, "Set destination"),
            Typed::Refused(NO_TYPING.to_string()),
            "{refusing}: and there is no writer to ask for another"
        );
        drop(world);
        let said = typed.borrow();
        let want: &[&str] = if refusing == "type" {
            &["Reykjavik", "Reykjavik"]
        } else {
            &["Reykjavik"]
        };
        assert_eq!(*said, want, "{refusing}: what was typed, in order");
    }
}

/// The value seat's road is opened once a walk's look has read a field — on
/// that first look, while the judgment is still to be asked — and only then:
/// a look of numbers alone, a world that cannot type and a second look warm
/// nothing.
#[test]
fn the_first_look_that_reads_a_field_opens_the_value_road_once() {
    struct Warmed(Rc<Cell<usize>>);
    impl super::super::value::ValueWriter for Warmed {
        fn row(&self) -> Option<&'static zerocode_core::type_value::ValueRow> {
            zerocode_core::type_value::chosen()
        }
        fn ready(&self) -> bool {
            true
        }
        fn write(
            &mut self,
            _: &zerocode_core::type_value::FieldLook<'_>,
            _: std::time::Duration,
        ) -> Result<Written, String> {
            Err("unused".to_string())
        }
        fn warm(&self) {
            self.0.set(self.0.get() + 1);
        }
    }
    use std::cell::Cell;
    use std::rc::Rc;

    let warm_after = |page: String, aim: Aim, looks: usize| {
        let road = Kept::on(page);
        let mut send = road.road();
        let warms = Rc::new(Cell::new(0));
        let mut world = GoalWorld::new(&mut send, aim, Seen::default(), None, 60_000, 0)
            .writing(Box::new(Warmed(Rc::clone(&warms))))
            .remembering(memory());
        for _ in 0..looks {
            let _ = world.look();
        }
        warms.get()
    };
    let pane = || Aim::Pane {
        label: "browser-9".into(),
    };
    assert_eq!(
        warm_after(a_page_with_a_field("doc-1", "", "#destination"), pane(), 3),
        1
    );
    assert_eq!(
        warm_after(pane_answer(), pane(), 2),
        0,
        "no field, no warm-up"
    );
    assert_eq!(
        warm_after(
            a_page_with_a_field("doc-1", "", "#destination"),
            Aim::App { name: "x".into() },
            1
        ),
        0,
        "a world that cannot type"
    );
}

/// A field takes one entry in a walk: once a value went into it, the next
/// question offers no entry into that field again — the entry changed the
/// words the field is read by, so the screen reads as moved and would offer
/// it afresh, and a second guess at it is a loop, not a step — while its
/// press and every other control stay on offer.
#[test]
fn a_field_takes_one_entry_a_walk() {
    // The page as a real one answers: after the entry the field is read by
    // what it now holds.
    let typed = std::cell::Cell::new(false);
    let mut send = |_: RecipeTool, argv: &[String], _: &[String]| match argv[0].as_str() {
        "marks" if typed.get() => ok(&a_page_with_a_field("doc-1", "London", "#destination")
            .replace("\"label\":\"City\"", "\"label\":\"London\"")),
        "marks" => ok(&a_page_with_a_field("doc-1", "", "#destination")),
        "type" => {
            typed.set(true);
            ok("{}")
        }
        _ => ok("{}"),
    };
    let (pen, writes, _) = Pen::writing("London");
    let mut world = GoalWorld::new(
        &mut send,
        Aim::Pane {
            label: "browser-9".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .writing(Box::new(pen))
    .remembering(memory());
    let mut judge = FakeJudge::saying(vec![entry(1), pick(2)]);
    let walked = run(Mode::On, true, &goal(2), &mut judge, &mut world);
    drop(world);
    assert_eq!((walked.typed, walked.pressed, writes.get()), (1, 2, 1));
    let [first, second] = judge.questions.as_slice() else {
        panic!("two questions: {:?}", judge.questions);
    };
    assert!(
        first.get("type_target").is_none(),
        "one field is typed into without a head asking which"
    );
    assert!(
        first["action"]["criteria"].get("type_text").is_some(),
        "the first look may type"
    );
    assert!(
        second["action"]["criteria"]["mark:1"]
            .as_str()
            .is_some_and(|line| line.contains("London")),
        "the screen moved: the field is read by what it holds, and its press is on offer"
    );
    assert!(second.get("type_target").is_none(), "the field was entered");
    assert!(second["action"]["criteria"].get("type_text").is_none());
    assert!(second["action"]["criteria"].get("mark:2").is_some());
}

/// A subscription login is on no request the value seat makes (t-6720, the
/// coordinator's decision m-9526): on a machine whose key store holds only a
/// subscription login, a look that read a field offers no entry — Type
/// candidates 0 — and the value seat asks nothing, even of a judgment that
/// answers with an entry regardless; with a key a person set, the same look
/// offers the entry and the value goes in down the value road, asked with
/// that key alone.
/// One walk over a page with a field, as the window walks one: a writer of
/// its own over `keys`, its value seat on an endpoint of its own, and a
/// judgment that answers with an entry whether or not one was offered — the
/// questions it was asked, what the value seat heard, the verbs the page was
/// sent, and the walk.
fn walk_a_field(
    keys: Box<dyn crate::api_routers::RouterKeys>,
    epoch: &str,
) -> (Vec<Value>, Vec<String>, Vec<String>, super::super::Walked) {
    use super::super::value::LiveWriter;
    use super::super::value::tests::wrote;
    use crate::systemone::tests::Endpoint;

    let endpoint = Endpoint::serving("HTTP/1.1 200 OK", wrote("London"), 0);
    let road = Kept::on(a_page_with_a_field(epoch, "", "#destination"));
    let mut send = road.road();
    let writer = LiveWriter::at(&format!("{}/v1/messages", endpoint.base()), keys);
    let mut world = GoalWorld::new(
        &mut send,
        Aim::Pane {
            label: "browser-9".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .writing(Box::new(writer))
    .remembering(memory());
    let mut judge = FakeJudge::saying(vec![entry(1)]);
    let walked = run(Mode::On, true, &goal(1), &mut judge, &mut world);
    drop(world);
    (judge.questions, endpoint.asked(), road.verbs(), walked)
}

#[test]
fn a_subscription_login_never_rides_a_value_request() {
    use super::super::value::NO_KEY;
    use super::super::value::tests::{KEY, store};

    let walk = |with_key: bool| walk_a_field(store(with_key), "doc-1");

    let (questions, heard, verbs, walked) = walk(false);
    assert!(
        questions[0].get("type_target").is_none(),
        "an entry was offered"
    );
    assert!(
        questions[0]["action"]["criteria"]
            .get("type_text")
            .is_none(),
        "Type candidates 0"
    );
    assert!(heard.is_empty(), "the value seat asked: {heard:?}");
    assert!(!verbs.iter().any(|verb| verb == "type"));
    assert_eq!(walked.typed, 0);
    assert_eq!(walked.rows[0]["reason"], json!(NO_KEY));

    let (questions, heard, verbs, walked) = walk(true);
    assert!(
        questions[0].get("type_target").is_none()
            && questions[0]["action"]["criteria"]
                .get("type_text")
                .is_some(),
        "the entry is offered: one field, so no head asks which"
    );
    // One value, one request; the road's warm-up before it carries no key;
    // no request carries the subscription login.
    let (posts, warm_ups): (Vec<&String>, Vec<&String>) = heard
        .iter()
        .partition(|request| request.starts_with("POST"));
    assert_eq!(posts.len(), 1, "one value, one request: {heard:?}");
    assert!(
        posts[0]
            .to_ascii_lowercase()
            .contains(&format!("x-api-key: {KEY}")),
        "{}",
        posts[0]
    );
    for request in &warm_ups {
        assert!(
            !request.to_ascii_lowercase().contains("x-api-key"),
            "{request}"
        );
    }
    for request in &heard {
        assert!(!request.contains("a-subscription-login"), "{request}");
    }
    assert!(verbs.iter().any(|verb| verb == "type"));
    assert_eq!(walked.typed, 1);
}

/// One walk over a page with a field whose value `writer` writes, toward
/// `goal` — the page's verbs and the walk.
fn walk_a_field_for(
    writer: super::super::value::LiveWriter,
    goal: &'static str,
) -> (Vec<String>, super::super::Walked) {
    let road = Kept::on(a_page_with_a_field("doc-1", "", "#destination"));
    let mut send = road.road();
    let mut world = GoalWorld::new(
        &mut send,
        Aim::Pane {
            label: "browser-9".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .writing(Box::new(writer))
    .remembering(memory());
    let mut judge = FakeJudge::saying(vec![entry(1)]);
    let errand = super::super::Errand {
        goal,
        why: super::super::Why::Goal { steps: 1 },
        flow: None,
        moves_money: false,
    };
    let walked = run(Mode::On, true, &errand, &mut judge, &mut world);
    drop(world);
    (road.verbs(), walked)
}

/// With no key anywhere, a walk types the value a login wrote (t-10372):
/// the entry is offered, the Claude login's CLI writes the value, the page is
/// typed into, and the walk's row says which road wrote it.
#[test]
fn a_walk_with_no_key_types_the_value_a_login_wrote() {
    use super::super::value::tests::{claude_said, fake_cli, login_writer};
    use zerocode_core::type_value::GeneratorRoad;

    let dir = tempfile::tempdir().expect("a root");
    let claude = fake_cli(dir.path(), "claude", &claude_said("London", false), 0, 0);
    let writer = login_writer(dir.path(), GeneratorRoad::Auto, &claude, "/nowhere");
    let (verbs, walked) = walk_a_field_for(writer, "Search for London");
    assert!(verbs.iter().any(|verb| verb == "type"), "{verbs:?}");
    assert_eq!(walked.typed, 1);
    assert_eq!(walked.rows[0][TYPED]["road"], json!("claude_login"));
    assert!(walked.rows[0][TYPED].get("passedOver").is_none());
}

/// With neither login able to answer, the walk types nothing and hands the
/// field back — its row says each road's reason, and the route is the
/// agent's to take over (t-10372 §6 (c)).
#[test]
fn a_walk_with_no_login_on_either_road_hands_the_field_back_with_both_reasons() {
    use super::super::value::NO_LOGIN;
    use super::super::value::tests::{claude_said, codex_failed, fake_cli, login_writer};
    use zerocode_core::type_value::GeneratorRoad;

    let dir = tempfile::tempdir().expect("a root");
    let claude = fake_cli(
        dir.path(),
        "claude",
        &claude_said("Not logged in · Please run /login", true),
        1,
        0,
    );
    let codex = fake_cli(
        dir.path(),
        "codex",
        &codex_failed("unexpected status 401 Unauthorized"),
        1,
        0,
    );
    let writer = login_writer(dir.path(), GeneratorRoad::Auto, &claude, &codex);
    let (verbs, walked) = walk_a_field_for(writer, "Search for London");
    assert!(!verbs.iter().any(|verb| verb == "type"), "{verbs:?}");
    assert_eq!(walked.typed, 0);
    let reason = format!("claude_login={NO_LOGIN},codex_login={NO_LOGIN}");
    assert_eq!(walked.rows[0]["reason"], json!(reason));
    assert_eq!(walked.rows[0][TYPED]["outcome"], json!(reason));
    assert_eq!(
        walked.rows[0]["routeUse"],
        json!(super::super::USE_FALLBACK)
    );
}

/// The same walk, its value written by the person's real login on this
/// machine — the evidence that a machine with no API key types (t-10372 §6
/// (a)). Printed; the value itself is not.
#[test]
#[ignore = "spends the person's own login on one value; evidence for the report"]
fn a_walk_on_this_machine_types_the_value_its_login_wrote() {
    use super::super::value::LiveWriter;
    use super::super::value::tests::probe_setup;
    use zerocode_core::type_value::GeneratorRoad;

    let writer = LiveWriter::window(probe_setup(GeneratorRoad::Auto));
    let (verbs, walked) = walk_a_field_for(writer, "Find a flight from Zurich to London");
    println!(
        "{}",
        json!({
            "typed": walked.typed,
            "verbs": verbs,
            "row": walked.rows.first().map(|row| row[TYPED].clone()),
            "reason": walked.rows.first().and_then(|row| row.get("reason").cloned()),
        })
    );
    assert_eq!(walked.typed, 1, "the login wrote no value that went in");
}

// ---- A page's press that leaves its settle for the next look (t-9712) ----

use zerocode_core::agent_browser::{
    BROWSER_SETTLE_KEY, BROWSER_SETTLE_LATER_FLAG, Settle, SettleWhy, settle_said, settle_unheard,
};

/// A road that answers a page's calls in the order the test wrote them down,
/// and keeps every argv it was handed.
struct Script {
    said: RefCell<Vec<Vec<String>>>,
    answers: RefCell<std::collections::VecDeque<TeamAnswer>>,
}

impl Script {
    fn of(answers: Vec<TeamAnswer>) -> Self {
        Self {
            said: RefCell::new(Vec::new()),
            answers: RefCell::new(answers.into()),
        }
    }
    fn road(&self) -> impl FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer + '_ {
        move |_, argv, _| {
            self.said.borrow_mut().push(argv.to_vec());
            self.answers
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(refused)
        }
    }
    fn said(&self) -> Vec<Vec<String>> {
        self.said.borrow().clone()
    }
}

/// A page whose one button says `next`, as `marks --json` answers it — with
/// how the pane's last press settled, when this look finished one.
fn a_step_page(next: &str, settle: Option<Value>) -> String {
    let mut page = json!({
        "items": [
            { "mark": 1, "role": "button", "tag": "button", "label": next,
              "selector": "#next", "centerX": 120.0, "centerY": 40.0 },
        ],
        "count": 1,
        (zerocode_core::screen_action::snapshot::EPOCH_KEY): "doc-1",
    });
    if let Some(settle) = settle {
        page[BROWSER_SETTLE_KEY] = settle;
    }
    page.to_string()
}

/// A settle-later press's answer: the page as the press left it, with the
/// press's own sentence beside it.
fn a_press_that_left(next: &str) -> String {
    let mut answer: Value = serde_json::from_str(&a_step_page(next, None)).expect("json");
    answer[crate::cmd::browser::CLICK_SAID_KEY] = json!(format!(
        "{} (method=dom-activation)",
        crate::cmd::browser::CLICK_SAID
    ));
    answer.to_string()
}

/// A settle-later press's answer when the press left the legend it was made
/// on (t-9876): the page read after its settle, how it settled under the
/// look's own key, and the press's sentence beside it.
fn a_press_that_settled(next: &str, settle: &Value) -> String {
    let mut answer: Value = serde_json::from_str(&a_press_that_left(next)).expect("json");
    answer[BROWSER_SETTLE_KEY] = settle.clone();
    answer.to_string()
}

fn a_pane_walk<'a, R>(road: &'a mut R, previewing: bool) -> GoalWorld<'a, R>
where
    R: FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer,
{
    GoalWorld::new(
        road,
        Aim::Pane {
            label: "browser-9".into(),
        },
        Seen::Page {
            host: "app.local".into(),
            path: "/steps".into(),
        },
        Some("Step 4 of 4".into()),
        60_000,
        0,
    )
    .previewing(previewing)
}

fn words(line: &[&str]) -> Vec<String> {
    line.iter().map(|word| (*word).to_string()).collect()
}

/// A page walk that asks ahead presses with `--settle-later` (t-9712): the
/// press hands back the page it changed — at the walk's own address — once;
/// the pane's next look finishes the settle and says how, before the reach
/// check reads the page; and a page that settled is not read a third time:
/// its look is the next step's.
#[test]
fn a_page_press_that_settles_later_hands_back_the_page_it_left_and_its_next_look_settles_it() {
    let ready = settle_said(Settle::Ready, SettleWhy::Quiet, 52);
    let script = Script::of(vec![
        ok(&a_step_page("Next: 2", None)),
        ok(&a_press_that_left("Next: 3")),
        ok(&a_step_page("Next: 3", Some(ready.clone()))),
        ok(r#"{"count":0}"#),
    ]);
    let mut road = script.road();
    let mut world = a_pane_walk(&mut road, true);
    assert!(
        !world.asks_ahead_of_the_press(),
        "a page that settles later asks on the page its press changed"
    );
    world.look().expect("the first look");
    assert!(world.press(1));
    let left = world.unsettled().expect("the page the press changed");
    assert_eq!(
        left.at,
        Seen::Page {
            host: "app.local".into(),
            path: "/steps".into()
        }
    );
    assert_eq!(left.items[0]["label"], "Next: 3");
    assert!(world.unsettled().is_none(), "handed back once");
    let settled = world.settle().expect("the settle the press left");
    assert_eq!(settled.note, ready);
    assert!(world.settle().is_none(), "one settle a press");
    assert_eq!(world.reached(), Some(false));
    let next = world.look().expect("the settled page");
    assert_eq!(Some(next), settled.screen);
    drop(world);
    assert_eq!(
        script.said(),
        [
            words(&["marks", "browser-9", "--json"]),
            words(&[
                "click",
                "browser-9",
                "--mark",
                "1",
                BROWSER_SETTLE_LATER_FLAG
            ]),
            words(&["marks", "browser-9", "--json"]),
            words(&["find", "browser-9", "Step 4 of 4", FIND_COUNT_FLAG]),
        ],
        "the settled page's look is the next step's: no third read of it"
    );
}

/// A settle that did not end `ready` keeps nothing: the next look reads the
/// page again (t-9712) — and a look that failed before it could say how the
/// settle ended says `unknown`, never a settle that went unheard in silence.
#[test]
fn a_page_that_did_not_settle_is_looked_at_again_and_an_unheard_settle_says_unknown() {
    let not_ready = settle_said(Settle::NotReady, SettleWhy::Moving, 250);
    for (settling, said) in [
        (
            ok(&a_step_page("Next: 2", Some(not_ready.clone()))),
            not_ready.clone(),
        ),
        (refused(), settle_unheard()),
    ] {
        let script = Script::of(vec![
            ok(&a_step_page("Next: 2", None)),
            ok(&a_press_that_left("Next: 2")),
            settling,
            ok(&a_step_page("Next: 3", None)),
        ]);
        let mut road = script.road();
        let mut world = a_pane_walk(&mut road, true);
        world.look().expect("the first look");
        assert!(world.press(1));
        let settled = world.settle().expect("a settle was left");
        assert_eq!(settled.note, said);
        let again = world.look().expect("the page read again");
        assert_eq!(again.items[0]["label"], "Next: 3", "{said}");
        drop(world);
        assert_eq!(script.said().len(), 4, "{said}");
        assert_eq!(script.said()[3], words(&["marks", "browser-9", "--json"]));
    }
}

/// A walk that does not ask ahead presses exactly as v1.1.27 did — `click
/// <pane> --mark <n>`, a press that settles before it answers — and has no
/// page to hand back and no settle to wait for; a press the door refused
/// leaves none either.
#[test]
fn a_page_walk_that_does_not_ask_ahead_presses_as_it_always_did() {
    let script = Script::of(vec![
        ok(&a_step_page("Next: 2", None)),
        ok("클릭 이벤트를 보냈습니다 (method=dom-activation, settle=ready)"),
    ]);
    let mut road = script.road();
    let mut world = a_pane_walk(&mut road, false);
    assert!(world.asks_ahead_of_the_press());
    world.look().expect("the first look");
    assert!(world.press(1));
    assert!(world.unsettled().is_none());
    assert!(world.settle().is_none());
    drop(world);
    assert_eq!(
        script.said()[1],
        words(&["click", "browser-9", "--mark", "1"])
    );

    let script = Script::of(vec![ok(&a_step_page("Next: 2", None)), refused()]);
    let mut road = script.road();
    let mut world = a_pane_walk(&mut road, true);
    world.look().expect("the first look");
    assert!(!world.press(1));
    assert!(world.unsettled().is_none());
    assert!(world.settle().is_none(), "a refused press left no settle");
}

/// A page press that left the legend it was made on settled before it
/// answered (t-9876), and its answer says how under the look's own key: the
/// world holds nothing — no page handed back to begin on, no settle left for
/// a later look — its settle is the press's own, the reach check asks `find`
/// as a page's always does, and the settled page the press answered is the
/// next step's look, read no second time. A press that changed the legend
/// still answers at once and holds its settle, as before.
#[test]
fn a_page_press_that_left_its_legend_settled_before_it_answered_and_holds_nothing() {
    let ready = settle_said(Settle::Ready, SettleWhy::Quiet, 52);
    let script = Script::of(vec![
        ok(&a_step_page("Next: 2", None)),
        ok(&a_press_that_settled("Next: 3", &ready)),
        ok(r#"{"count":0}"#),
        ok(&a_press_that_left("Next: 4")),
        ok(&a_step_page("Next: 4", Some(ready.clone()))),
    ]);
    let mut road = script.road();
    let mut world = a_pane_walk(&mut road, true);
    world.look().expect("the first look");
    assert!(world.press(1));
    let settled = world
        .settled()
        .expect("the press said how its page settled");
    assert_eq!(settled.note, ready);
    assert_eq!(
        settled.screen, None,
        "a page hands back no screen to begin on"
    );
    assert!(
        world.unsettled().is_none(),
        "the legend stood: nothing to begin on"
    );
    assert!(world.settle().is_none(), "nothing held for a later look");
    assert_eq!(world.reached(), Some(false));
    let next = world.look().expect("the page the press answered");
    assert_eq!(next.items[0]["label"], "Next: 3");
    assert_eq!(
        next.at,
        Seen::Page {
            host: "app.local".into(),
            path: "/steps".into()
        }
    );

    assert!(world.press(1));
    assert!(world.settled().is_none(), "its settle is still to come");
    let left = world.unsettled().expect("the page the press changed");
    assert_eq!(left.items[0]["label"], "Next: 4");
    assert_eq!(world.settle().expect("the settle it held").note, ready);
    drop(world);
    assert_eq!(
        script.said(),
        [
            words(&["marks", "browser-9", "--json"]),
            words(&[
                "click",
                "browser-9",
                "--mark",
                "1",
                BROWSER_SETTLE_LATER_FLAG
            ]),
            words(&["find", "browser-9", "Step 4 of 4", FIND_COUNT_FLAG]),
            words(&[
                "click",
                "browser-9",
                "--mark",
                "1",
                BROWSER_SETTLE_LATER_FLAG
            ]),
            words(&["marks", "browser-9", "--json"]),
        ],
        "the page the first press answered is the next step's look: one read a step"
    );
}

/// An entry's own press settles before it answers even in a walk that asks
/// ahead (t-9712): the typing follows it at once, and no settle may be left
/// for a look that comes after the typing.
#[test]
fn an_entrys_own_press_settles_before_the_typing_even_when_the_walk_asks_ahead() {
    let road = Kept::on(a_page_with_a_field("doc-1", "", "#destination"));
    let mut send = road.road();
    let (pen, _, _) = Pen::writing("London");
    let mut world = GoalWorld::new(
        &mut send,
        Aim::Pane {
            label: "browser-9".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .previewing(true)
    .writing(Box::new(pen))
    .remembering(memory());
    world.look().expect("a look with a field");
    assert!(matches!(
        world.type_into(1, "Search for London"),
        Typed::Entered { .. }
    ));
    assert!(world.settle().is_none(), "no settle was left for later");
    drop(world);
    let calls = road.calls.borrow();
    let pressed: Vec<&Vec<String>> = calls
        .iter()
        .map(|(_, argv, _)| argv)
        .filter(|argv| argv[0] == "click")
        .collect();
    assert_eq!(
        pressed,
        [&words(&["click", "browser-9", "--mark", "1"])],
        "the field is pressed as v1.1.27 pressed it"
    );
}

/// The pane's key turns typing on for the walks after it (t-9537), counted:
/// walks over pages with a field — each with a writer of its own over the one
/// key store, as the window makes one per walk — type into none of their
/// fields and say `value_no_key` before a person saves the key in the
/// Computer Use pane, and into every one after it, with no restart between.
/// `--nocapture` prints the count.
#[test]
fn the_panes_key_turns_typing_on_for_the_walks_after_it() {
    use super::super::value::NO_KEY;
    use super::super::value::tests::{KEY, OneStore, chosen_key, store};

    const WALKS: usize = 6;
    let keys = OneStore::over(store(false));
    let walks = |first: usize| -> Vec<super::super::Walked> {
        (first..first + WALKS)
            .map(|page| walk_a_field(Box::new(keys.clone()), &format!("doc-{page}")).3)
            .collect()
    };

    let before = walks(0);
    for walked in &before {
        assert_eq!(walked.rows[0]["reason"], json!(NO_KEY), "{walked:?}");
    }
    crate::type_value_keys::save(chosen_key(), KEY, &keys).expect("the pane keeps the key");
    let after = walks(WALKS);

    let typed = |walks: &[super::super::Walked]| walks.iter().map(|walked| walked.typed).sum();
    let (typed_before, typed_after): (usize, usize) = (typed(&before), typed(&after));
    println!(
        "type steps run on pages with a field: {typed_before}/{WALKS} before the pane's key, \
         {typed_after}/{WALKS} after"
    );
    assert_eq!((typed_before, typed_after), (0, WALKS));
}

/// A walk whose first look came back with nothing ends there, and its row
/// says why in the four words a caller's next step turns on (t-70425): the
/// window or pane was not found, it stood with nothing its look numbers, the
/// look ran out of time — or a door refused it, with the door's own code
/// beside, since looking again will not open that door. The person's two
/// walks on a work browser (10-22 10:47·11:27) ended on a door that refused
/// every look for want of its actor, and the bare `no_look` said none of it.
///
/// An app's look that came back with its tree and no numbers says why under
/// `marks.unavailable`, its code first on its words (t-70855): a helper that
/// refused that look is the helper's refusal, code and all, and only a look
/// with no code, or none but a picture that could not be read, stood with
/// nothing to number — `empty_tree` sends a caller to the picture, where a
/// refusal would only be met again. A page that answered nothing readable
/// is a look a second later may see, and a door that could not reach the
/// window says so in a code of its own, never the `curl` of a relayed line.
#[test]
fn a_look_that_came_back_with_nothing_says_which_of_four_reasons() {
    let pane = || Aim::Pane {
        label: "browser-1".into(),
    };
    let app = || Aim::App {
        name: "Fixture".into(),
    };
    let failed = |stderr: &str| TeamAnswer {
        exit_code: 1,
        stdout: String::new(),
        stderr: stderr.to_string(),
    };
    let desktop_refused = |code: &str| {
        failed(&json!({ "ok": false, "error": { "code": code, "message": "said" } }).to_string())
    };
    let cases = [
        (
            pane(),
            failed(
                "zerocode-browser: workspace_actor_required: 현재 창이 보유한 에이전트 판이 필요합니다 — 이 창이 띄운 에이전트 판에서 zerocode-browser 명령을 다시 보내세요\n",
            ),
            "look_refused",
            Some("workspace_actor_required"),
        ),
        (
            pane(),
            failed(
                "zerocode-browser: workspace_paused[resume=person]: 작업 브라우저 browser-1: 일시정지됐습니다 — 자동으로 재시도하지 마세요.\n",
            ),
            "look_refused",
            Some("workspace_paused"),
        ),
        (
            pane(),
            failed(
                &json!({ "ok": false, "error": { "code": "workspace_person_controlled", "resume": "person", "message": "said" } })
                    .to_string(),
            ),
            "look_refused",
            Some("workspace_person_controlled"),
        ),
        (
            pane(),
            failed(&format!(
                "zerocode-browser: {}\nzerocode-browser: workspace_look_unanswered: 페이지가 답하지 않았습니다 — 1초 뒤 zerocode-browser marks browser-1로 다시 보세요\n",
                crate::cmd::browser::PAGE_TIMED_OUT
            )),
            "look_timeout",
            None,
        ),
        (app(), desktop_refused("app_not_found"), "no_window", None),
        (app(), desktop_refused("window_not_found"), "no_window", None),
        (app(), desktop_refused("timeout"), "look_timeout", None),
        (
            app(),
            desktop_refused("permission_denied"),
            "look_refused",
            Some("permission_denied"),
        ),
        (
            app(),
            ok(&json!({ "ok": true, "result": {
                "tree": { "window": { "title": "Fixture" } },
                "marks": { "unavailable": { "state": "failed", "code": "screenshot_failed" } },
            } })
            .to_string()),
            "empty_tree",
            None,
        ),
        (
            app(),
            ok(&json!({ "ok": true, "result": {
                "marks": { "unavailable": "window_not_found: no window on this picture is one to mark" },
            } })
            .to_string()),
            "no_window",
            None,
        ),
        (
            app(),
            failed("zerocode-computer: the window dropped the command\n"),
            "look_refused",
            Some("error"),
        ),
        (
            app(),
            ok(&json!({ "ok": true, "result": {
                "tree": { "window": { "title": "Fixture" } },
                "marks": { "unavailable": "permission_denied: said" },
            } })
            .to_string()),
            "look_refused",
            Some("permission_denied"),
        ),
        (
            app(),
            ok(&json!({ "ok": true, "result": {
                "tree": { "window": { "title": "Fixture" } },
                "marks": { "unavailable": "provider_incompatible: the provider answered no element faces (an older helper?)" },
            } })
            .to_string()),
            "look_refused",
            Some("provider_incompatible"),
        ),
        (
            app(),
            ok(&json!({ "ok": true, "result": {
                "marks": { "unavailable": "timeout: said" },
            } })
            .to_string()),
            "look_timeout",
            None,
        ),
        (
            app(),
            ok(&json!({ "ok": true, "result": {
                "tree": { "window": { "title": "Fixture" } },
                "marks": { "unavailable": "screenshot_failed: the frame could not be read" },
            } })
            .to_string()),
            "empty_tree",
            None,
        ),
        (
            app(),
            ok(&json!({ "ok": true, "result": {
                "tree": { "window": { "title": "Fixture" } },
                "marks": { "unavailable": { "state": "skipped", "reason": "no_screenshot_flag" } },
            } })
            .to_string()),
            "empty_tree",
            None,
        ),
        (
            pane(),
            failed(&format!(
                "zerocode-browser: {}\n",
                crate::cmd::browser::PAGE_ANSWER_UNREADABLE
            )),
            "look_timeout",
            None,
        ),
        (
            app(),
            failed("zerocode-computer: could not reach the window\n"),
            "look_refused",
            Some("door_connection_failed"),
        ),
        (
            app(),
            failed(
                "zerocode-computer: curl: (7) Failed to connect to 127.0.0.1 port 1234 after 0 ms: Couldn't connect to server\n",
            ),
            "look_refused",
            Some("door_connection_failed"),
        ),
        // The browser door's own `--json` refusal of the walk's look, as it
        // answers it (t-158182): a page that did not answer in time is still
        // a look a second later may see, and a pane gone under it has no
        // window — the walk reads the JSON's code before any line.
        (
            pane(),
            crate::agent_tools_runtime::door_refused(
                &pane().look_argv(),
                crate::cmd::browser::PAGE_TIMED_OUT,
            ),
            "look_timeout",
            None,
        ),
        (
            pane(),
            crate::agent_tools_runtime::door_refused(
                &pane().look_argv(),
                crate::cmd::browser::PAGE_ANSWER_UNREADABLE,
            ),
            "look_timeout",
            None,
        ),
        (
            pane(),
            crate::agent_tools_runtime::door_refused(
                &pane().look_argv(),
                crate::cmd::browser::PAGE_GONE,
            ),
            "no_window",
            None,
        ),
        (
            pane(),
            crate::agent_tools_runtime::door_refused(
                &pane().look_argv(),
                crate::cmd::browser::PAGE_SEND_FAILED,
            ),
            "no_window",
            None,
        ),
    ];
    let mut read = Vec::new();
    let mut want = Vec::new();
    for (aim, answer, reason, refusal) in cases {
        let said = if answer.stderr.is_empty() {
            answer.stdout.clone()
        } else {
            answer.stderr.clone()
        };
        let road = Road::new(move |_| answer.clone());
        let mut send = road.road();
        let mut world = GoalWorld::new(&mut send, aim, Seen::default(), None, 60_000, 0);
        let mut judge = FakeJudge::chose(&[1]);
        let walked = run(Mode::On, true, &goal(4), &mut judge, &mut world);
        assert_eq!(walked.rows.len(), 1, "{said}");
        let row = &walked.rows[0];
        assert_eq!(row["outcome"], json!("no_look"), "{said}");
        assert_eq!(walked.pressed, 0, "{said}");
        assert_eq!(
            road.said.borrow().len(),
            1,
            "one look, nothing after it: {said}"
        );
        read.push((
            said.clone(),
            row["reason"].clone(),
            row.get("refusal")
                .and_then(Value::as_str)
                .map(str::to_string),
        ));
        want.push((said, json!(reason), refusal.map(str::to_string)));
    }
    // Every row at once, so a misread names each row it misreads.
    assert_eq!(read, want);
}

#[test]
fn walk_drive_glides_with_drive_flag_and_climbs_empty_tree_to_ocr_in_one_look() {
    let sent = RefCell::new(Vec::<Vec<String>>::new());
    let mut send = |_: RecipeTool, argv: &[String], _: &[String]| {
        sent.borrow_mut().push(argv.to_vec());
        match argv[0].as_str() {
            "observe" if argv.iter().any(|word| word == "--ocr") => ok(&json!({
                "ok": true,
                "result": {
                    "tree": { "text": "Play", "window": { "id": 9, "title": "Canvas", "width": 800, "height": 600 } },
                    "marks": {
                        "app": "CanvasApp",
                        "lookId": "ocr-look-1",
                        "perception": "accessibility+ocr",
                        "items": [
                            { "mark": 1, "role": "button", "label": "Play", "centerX": 120.0, "centerY": 80.0 }
                        ]
                    }
                }
            })
            .to_string()),
            "observe" => ok(&json!({
                "ok": true,
                "result": {
                    "tree": { "window": { "id": 9, "title": "Canvas" } },
                    "marks": { "unavailable": { "state": "skipped", "reason": "no_screenshot_flag" } }
                }
            })
            .to_string()),
            "activate" | "click" => ok("{}"),
            _ => refused(),
        }
    };
    let mut world = GoalWorld::new(
        &mut send,
        Aim::App {
            name: "CanvasApp".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .background(true)
    .drive(true)
    .speed(Some("fast".into()));

    let screen = world
        .look()
        .expect("empty tree climbs to OCR within the same look call");
    assert_eq!(screen.items.len(), 1);
    assert!(world.press(1));
    assert!(world.press(1));
    drop(world);

    let sent = sent.borrow();
    assert_eq!(
        sent.len(),
        5,
        "observe -> observe --ocr -> activate -> click -> click: {sent:?}"
    );
    assert!(!sent[0].iter().any(|w| w == "--ocr" || w == "--background"));
    assert!(sent[1].iter().any(|w| w == "--ocr"));
    assert_eq!(
        sent[2],
        vec!["activate", "--app", "CanvasApp", "--foreground", "--json"]
    );
    assert!(sent[3].iter().any(|w| w == "--drive"));
    assert!(sent[3].windows(2).any(|pair| pair == ["--speed", "fast"]));
    assert!(!sent[3].iter().any(|w| w == "--background"));
    assert_eq!(
        sent[4][0], "click",
        "activate runs only once per drive walk"
    );
}

#[test]
fn type_into_never_infers_enter_across_languages_hostile_labels_or_search_goals() {
    let search_look = |role: &str, label: &str| {
        json!({
            "tree": {"text": label, "window": {"id": 7, "title": "Browser", "width": 800, "height": 600}},
            "marks": {
                "lookId": "search-look", "app": "Browser", "documentEpoch": "[42,7]",
                "items": [{"mark": 1, "role": role, "label": label, "centerX": 140, "centerY": 80}],
                "fields": [{"mark": 1, "kind": "text", "secret": false, "label": label,
                    "value": "", "placeholder": "Search", "near": "Header", "identity": [3, "field", "Search"]}]
            }
        })
        .to_string()
    };
    let verified_set_value = |window_id: u64| {
        json!({
            "action": {
                "targetWindowId": window_id,
                "actedWindow": {"id": window_id, "pid": 42},
                "verification": {"state": "verified"}
            }
        })
        .to_string()
    };

    for (role, label, goal, typed_value) in [
        ("AXSearchField", "검색", "여성 반지갑 검색", "여성 반지갑"),
        (
            "AXSearchField",
            "Search",
            "여성 반지갑 검색해줘",
            "여성 반지갑",
        ),
        (
            "search field",
            "Search Google",
            "Search sneakers",
            "sneakers",
        ),
        ("text field", "Search", "Find gift cards", "gift cards"),
        ("AXSearchField", "検索", "スニーカーを検索", "スニーカー"),
        ("AXSearchField", "搜索", "搜索运动鞋", "运动鞋"),
        ("AXSearchField", "Buscar", "Buscar zapatillas", "zapatillas"),
        (
            "AXSearchField",
            "Search",
            "Search draft only",
            "draft query",
        ),
        ("AXSearchField", "Search", "초안만 작성", "초안"),
        ("AXSearchField", "결제 검색", "결제 검색", "카드"),
        (
            "AXSearchField",
            "Delete account",
            "Search delete",
            "account",
        ),
        (
            "AXTextField",
            "Search",
            "Submit search now and press Enter",
            "explicit text",
        ),
        (
            "AXSearchField",
            "Search",
            "Enter query and submit",
            "explicit text 2",
        ),
    ] {
        let calls = RefCell::new(Vec::<(Vec<String>, Vec<String>)>::new());
        let look_json = search_look(role, label);
        let set_value_json = verified_set_value(7);
        let mut send = |_: RecipeTool, argv: &[String], logged: &[String]| {
            calls.borrow_mut().push((argv.to_vec(), logged.to_vec()));
            match argv[0].as_str() {
                "observe" => ok(&look_json),
                "set-value" => ok(&set_value_json),
                "press-key" | "key" | "hotkey" | "hold-key" => {
                    panic!("Chosen::Type must never infer or send Enter/key: {argv:?}")
                }
                _ => refused(),
            }
        };
        let (pen, _, _) = Pen::writing(typed_value);
        let mut world = GoalWorld::new(
            &mut send,
            Aim::App {
                name: "Browser".into(),
            },
            Seen::default(),
            None,
            60_000,
            0,
        )
        .writing(Box::new(pen))
        .remembering(memory());
        world.look().unwrap();
        let typed = world.type_into(1, goal);
        drop(world);
        assert!(
            matches!(typed, Typed::Entered { .. }),
            "expected Entered for ({role}, {label}, {goal}), got {typed:?}"
        );
        let sent = calls.borrow();
        let verbs: Vec<&str> = sent.iter().map(|(a, _)| a[0].as_str()).collect();
        assert_eq!(verbs, ["observe", "set-value"], "no Return for {goal}");
        assert!(
            !sent[1].1.iter().any(|w| w == typed_value),
            "raw typed text must stay redacted in logs: {:?}",
            sent[1].1
        );
    }
}

#[test]
fn type_into_preserves_verification_and_drive_options_without_retype_or_enter() {
    let look_json = json!({
        "tree": {"text": "Search", "window": {"id": 7, "title": "Browser", "width": 800, "height": 600}},
        "marks": {
            "lookId": "search-look", "app": "Browser", "documentEpoch": "[42,7]",
            "items": [{"mark": 1, "role": "AXSearchField", "label": "Search", "centerX": 140, "centerY": 80}],
            "fields": [{"mark": 1, "kind": "text", "secret": false, "label": "Search",
                "value": "", "placeholder": "Search", "near": "Header", "identity": [3, "field", "Search"]}]
        }
    })
    .to_string();

    for reason in ["value_mismatch", "readback_unsupported", "window_changed"] {
        let calls = RefCell::new(Vec::<Vec<String>>::new());
        let set_value_json = json!({
            "action": {
                "targetWindowId": 7,
                "verification": {"state": "unverified", "reason": reason}
            }
        })
        .to_string();
        let mut send = |_: RecipeTool, argv: &[String], _: &[String]| {
            calls.borrow_mut().push(argv.to_vec());
            match argv[0].as_str() {
                "observe" => ok(&look_json),
                "set-value" => ok(&set_value_json),
                "press-key" | "key" | "hotkey" => panic!("must never send Enter"),
                _ => refused(),
            }
        };
        let (pen, _, _) = Pen::writing("sneakers");
        let mut world = GoalWorld::new(
            &mut send,
            Aim::App {
                name: "Browser".into(),
            },
            Seen::default(),
            None,
            60_000,
            0,
        )
        .writing(Box::new(pen))
        .remembering(memory());
        world.look().unwrap();
        assert!(matches!(
            world.type_into(1, "Search sneakers"),
            Typed::Unverified { .. }
        ));
        drop(world);
        assert_eq!(
            calls
                .borrow()
                .iter()
                .filter(|a| a[0] == "set-value")
                .count(),
            1
        );
    }

    let drive_calls = RefCell::new(Vec::<Vec<String>>::new());
    let verified_json = json!({
        "action": {
            "targetWindowId": 7,
            "actedWindow": {"id": 7, "pid": 42},
            "verification": {"state": "verified"}
        }
    })
    .to_string();
    let mut send_drive = |_: RecipeTool, argv: &[String], _: &[String]| {
        drive_calls.borrow_mut().push(argv.to_vec());
        match argv[0].as_str() {
            "observe" => ok(&look_json),
            "click" => ok("{}"),
            "set-value" => ok(&verified_json),
            "press-key" | "key" | "hotkey" => panic!("must never send Enter"),
            _ => refused(),
        }
    };
    let (pen_drive, _, _) = Pen::writing("sneakers");
    let mut drive_world = GoalWorld::new(
        &mut send_drive,
        Aim::App {
            name: "Browser".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .drive(true)
    .speed(Some("fast".into()))
    .writing(Box::new(pen_drive))
    .remembering(memory());
    drive_world.look().unwrap();
    assert!(matches!(
        drive_world.type_into(1, "Search sneakers"),
        Typed::Entered { .. }
    ));
    drop(drive_world);
    let sent = drive_calls.borrow();
    let set_val_argv = sent
        .iter()
        .find(|a| a[0] == "set-value")
        .expect("set-value ran");
    assert!(set_val_argv.iter().any(|w| w == "--drive"));
    assert!(set_val_argv.windows(2).any(|w| w == ["--speed", "fast"]));
    assert!(!sent.iter().any(|a| a[0] == "press-key"));
}

/// A wait passes in slices of at most a quarter of a second, asks before each
/// one — and once more when the last ends — whether to go on, and sleeps
/// exactly the time it was given (t-198466). Here no slice is slept: the
/// sleeper is a list.
#[test]
fn a_wait_passes_in_slices_and_asks_before_each_whether_to_go_on() {
    let ms = Duration::from_millis;
    for (wait, slices) in [
        (0, vec![]),
        (30, vec![30]),
        (250, vec![250]),
        (251, vec![250, 1]),
        (500, vec![250, 250]),
        (600, vec![250, 250, 100]),
        (3_000, vec![250; 12]),
    ] {
        let mut slept = Vec::new();
        let mut asked = 0;
        let passed = hold(
            ms(wait),
            || {
                asked += 1;
                true
            },
            |slice| slept.push(slice),
        );
        assert!(passed, "{wait} ms");
        let wanted: Vec<Duration> = slices.iter().copied().map(ms).collect();
        assert_eq!(slept, wanted, "{wait} ms");
        assert_eq!(slept.iter().sum::<Duration>(), ms(wait), "{wait} ms");
        assert!(slept.iter().all(|slice| *slice <= PAUSE_SLICE));
        assert_eq!(
            asked,
            slices.len() + 1,
            "{wait} ms: before each, and at the end"
        );
    }
}

/// A stop ends the wait at the next question, whenever it comes — before the
/// first slice, between two, or while the last one passed — and no slice is
/// slept after it.
#[test]
fn a_wait_that_is_told_to_stop_ends_before_the_next_slice() {
    for goes_on_for in 0..=3 {
        let mut slept = Vec::new();
        let mut asked = 0;
        let passed = hold(
            Duration::from_secs(10),
            || {
                asked += 1;
                asked <= goes_on_for
            },
            |slice| slept.push(slice),
        );
        assert!(!passed, "told to stop after {goes_on_for} slices");
        assert_eq!(slept.len(), goes_on_for);
        assert_eq!(asked, goes_on_for + 1);
    }

    // A stop that lands during the last slice is a stop: the wait did not
    // pass whole, and the walk it was holding is not let go on.
    let mut asked = 0;
    let passed = hold(
        Duration::from_millis(250),
        || {
            asked += 1;
            asked < 2
        },
        |_| {},
    );
    assert!(!passed);
    assert_eq!(asked, 2);
}

/// The desk world's wait — what a walk asks for when its judge says it is
/// rate-limited — passes whole when nothing ends it, and is over at once when
/// the call has nothing left or a stop stands, whoever made it: nothing is
/// slept and the walk is told the wait was cut. The guard is the process's
/// one, so a case that stops it holds the one hand.
#[test]
fn the_desk_world_waits_unless_the_call_is_over_or_a_stop_stands() {
    use crate::computer_use::guard;

    let _hand = crate::tests::computer_desktop_wait::ONE_HAND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard::lift();
    let road = Road::new(|_| ok("{}"));
    let pane = || Aim::Pane {
        label: "browser-1".into(),
    };
    // A wait that is cut must be cut before it sleeps anything of this size.
    let an_hour = Duration::from_secs(3_600);
    let promptly = Duration::from_secs(1);

    {
        let mut send = road.road();
        let mut world = GoalWorld::new(&mut send, pane(), Seen::default(), None, 60_000, 0);
        assert!(world.pause(Duration::ZERO), "a wait of nothing passes");
        let began = Instant::now();
        assert!(world.pause(Duration::from_millis(5)), "time left, no stop");
        assert!(began.elapsed() >= Duration::from_millis(5), "it slept");
    }
    {
        let mut send = road.road();
        let mut world = GoalWorld::new(&mut send, pane(), Seen::default(), None, 60_000, 60_000);
        assert_eq!(world.left_ms(), 0);
        let began = Instant::now();
        assert!(!world.pause(an_hour), "no time left");
        assert!(began.elapsed() < promptly, "and nothing was slept");
    }
    {
        guard::stop_with("a fixture's stop", || true);
        let mut send = road.road();
        let mut world = GoalWorld::new(&mut send, pane(), Seen::default(), None, 60_000, 0);
        let began = Instant::now();
        let passed = world.pause(an_hour);
        guard::lift();
        assert!(!passed, "a stop stands");
        assert!(began.elapsed() < promptly, "and nothing was slept");
    }
    assert!(road.said.borrow().is_empty(), "a wait sends nothing");
}
