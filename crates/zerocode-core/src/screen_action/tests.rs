//! What the question promises and what an answer must be to be one.

use super::*;

/// One marks item as the browser door and the desktop look both speak it.
fn item(mark: usize, role: &str, label: &str) -> Value {
    json!({
        "mark": mark,
        "role": role,
        "tag": "button",
        "label": label,
        "selector": "#save > button.primary",
        "x": 400.0,
        "y": 80.0,
        "width": 24.0,
        "height": 16.0,
        "centerX": 412.0,
        "centerY": 88.0,
    })
}

#[test]
fn navigation_is_offered_only_when_the_goal_world_can_perform_it() {
    let controls = [item(1, "button", "Continue")];
    let beside = Beside {
        navigation: &Navigation::ALL,
        ..Beside::default()
    };
    let asked = ask_with(&a_goal(&controls, &[]), &beside).unwrap();
    for action in Navigation::ALL {
        let read = asked.read(&answered(&asked, action.word(), 0.9)).unwrap();
        assert_eq!(read.chosen, Chosen::Navigate(action));
        assert!(asked.choice_of(action.word(), 0.9).is_err());
    }
    let plain = ask(&a_goal(&controls, &[])).unwrap();
    let recovery = ask_with(&a_look(&controls, &[]), &beside).unwrap();
    for asked in [plain, recovery] {
        for action in Navigation::ALL {
            assert!(!asked.options().iter().any(|option| option == action.word()));
            assert!(asked.read(&answered(&asked, action.word(), 0.9)).is_err());
        }
    }
}

#[test]
fn a_loading_screen_can_wait_without_an_invented_control() {
    let beside = Beside {
        navigation: &[Navigation::Wait],
        ..Beside::default()
    };
    let asked = ask_with(&a_goal(&[], &[]), &beside).unwrap();
    assert!(asked.marks().is_empty());
    assert_eq!(asked.options(), ["wait", GIVE_UP, DONE]);
    assert_eq!(
        asked.read(&answered(&asked, "wait", 0.9)).unwrap().chosen,
        Chosen::Navigate(Navigation::Wait)
    );
    assert!(asked.read(&answered(&asked, "scroll_down", 0.9)).is_err());
    assert!(ask_with(&a_look(&[], &[]), &beside).is_none());
}

#[test]
fn a_goal_can_inspect_visible_controls_beyond_the_first_candidate_page() {
    let controls: Vec<Value> = (1..=MAX_ACTION_CANDIDATES + 1)
        .map(|mark| item(mark, "button", "Item"))
        .collect();
    let asked = ask(&a_goal(&controls, &[])).unwrap();
    assert!(
        asked
            .options()
            .iter()
            .any(|option| option == "more_controls")
    );
}

#[test]
fn candidate_pages_cover_only_observed_controls_once_and_end_at_the_last_page() {
    let total = MAX_ACTION_CANDIDATES * 2 + 1;
    let controls: Vec<Value> = (1..=total)
        .map(|mark| item(mark, "button", "Item"))
        .collect();
    let goal = a_goal(&controls, &[]);
    let mut offset = 0;
    let mut offered = Vec::new();
    loop {
        let asked = ask_from(&goal, &Beside::default(), offset).unwrap();
        assert!(asked.marks().len() <= MAX_ACTION_CANDIDATES);
        offered.extend_from_slice(asked.marks());
        let Some(next) = asked.next_candidate_offset() else {
            assert!(!asked.options().contains(&MORE_CONTROLS.to_string()));
            assert!(asked.read(&answered(&asked, MORE_CONTROLS, 0.9)).is_err());
            break;
        };
        assert!(next > offset);
        assert_eq!(
            asked
                .read(&answered(&asked, MORE_CONTROLS, 0.9))
                .unwrap()
                .chosen,
            Chosen::MoreControls
        );
        offset = next;
    }
    assert_eq!(offered, (1..=total).collect::<Vec<_>>());
    assert!(ask_from(&goal, &Beside::default(), total).is_none());
    let clear = a_look(&controls, &[]);
    assert_eq!(
        ask_from(&clear, &Beside::default(), MAX_ACTION_CANDIDATES),
        ask(&clear)
    );
}

#[test]
fn screen_text_is_bounded_before_it_is_owned_and_keeps_whole_unicode_lines() {
    let visited = std::cell::Cell::new(0);
    let lines = (0..SHOWS_LINE_CAP * 100).map(|_| {
        visited.set(visited.get() + 1);
        "visible"
    });
    let kept = shows_from(lines);
    assert_eq!(kept.len(), SHOWS_LINE_CAP);
    assert_eq!(visited.get(), SHOWS_LINE_CAP);
    let text = "界".repeat(SHOWS_CHAR_CAP);
    assert_eq!(shows_from([text.as_str(), "more"]), [text.as_str()]);
    let oversized = format!("{text}界");
    assert!(shows_from([oversized.as_str()]).is_empty());
}

fn a_look<'a>(items: &'a [Value], tried: &'a [usize]) -> ActionLook<'a> {
    ActionLook {
        goal: "checkout smoke",
        errand: Errand::Clear {
            stopped: "step_failed",
            step: "click",
            refusal: "the selector matched nothing",
        },
        at: Where::Page {
            host: "shop.example",
            path: "/cart",
        },
        tried,
        items,
        pressed: &[],
        shows: &[],
    }
}

/// The same screen, asked about by a goal walk on the desktop.
fn a_goal<'a>(items: &'a [Value], tried: &'a [usize]) -> ActionLook<'a> {
    ActionLook {
        goal: "홍길동에게 메시지 보내기",
        errand: Errand::Goal,
        at: Where::Desk {
            app: "카카오톡",
            window: "채팅",
        },
        tried,
        items,
        pressed: &[],
        shows: &[],
    }
}

/// An answer in the contract's shape, spreading the rest evenly.
fn answered(asked: &ActionAsk, choice: &str, confidence: f64) -> Value {
    let options = asked.options();
    let share = 1.0 / options.len() as f64;
    let mut probabilities = Map::new();
    for name in &options {
        probabilities.insert(name.clone(), json!(share));
    }
    // Make it sum to exactly one despite the division.
    let drift = 1.0 - share * options.len() as f64;
    probabilities.insert(options[0].clone(), json!(share + drift));
    json!({
        "action": {
            "type": "choice",
            "choice": choice,
            "probabilities": Value::Object(probabilities),
            "confidence": confidence,
        },
        // The two guards, answered as a clean screen's would be.
        "instructed": { "type": "noul", "noul": 0.02 },
        "walled": { "type": "noul", "noul": 0.03 },
    })
}

#[test]
fn the_question_offers_the_numbers_the_look_saw_and_nothing_else() {
    let items = [item(1, "button", "저장"), item(2, "link", "취소")];
    let asked = ask(&a_look(&items, &[])).expect("a look with controls asks");

    assert_eq!(asked.marks(), [1, 2]);
    assert_eq!(asked.options(), ["mark:1", "mark:2", GIVE_UP]);

    let criteria = asked.questions["action"]["criteria"]
        .as_object()
        .expect("criteria is an object");
    let mut named: Vec<&String> = criteria.keys().collect();
    named.sort();
    assert_eq!(named, [GIVE_UP, "mark:1", "mark:2"]);
    assert_eq!(asked.questions["action"]["type"], json!("choice"));
}

#[test]
fn a_look_with_no_control_asks_nothing() {
    assert!(ask(&a_look(&[], &[])).is_none());
    // Items the legend cannot render are not options either.
    let unreadable = [json!({ "role": "button" })];
    assert!(ask(&a_look(&unreadable, &[])).is_none());
}

#[test]
fn a_number_this_recovery_already_spent_is_not_offered_again() {
    let items = [item(1, "button", "저장"), item(2, "link", "취소")];
    let asked = ask(&a_look(&items, &[1])).expect("one control is left");

    assert_eq!(asked.marks(), [2]);
    assert_eq!(asked.options(), ["mark:2", GIVE_UP]);
    assert_eq!(asked.state["alreadyTried"], json!([1]));

    // Every number spent: there is nothing left to ask about.
    assert!(ask(&a_look(&items, &[1, 2])).is_none());
}

#[test]
fn the_slice_that_is_cut_is_the_slice_that_may_be_chosen() {
    let items: Vec<Value> = (1..=MAX_ACTION_CANDIDATES + 5)
        .map(|mark| item(mark, "button", "행"))
        .collect();
    let asked = ask(&a_look(&items, &[])).expect("a long look still asks");

    assert_eq!(asked.marks().len(), MAX_ACTION_CANDIDATES);
    assert_eq!(asked.marks().last(), Some(&MAX_ACTION_CANDIDATES));
    let criteria = asked.questions["action"]["criteria"].as_object().unwrap();
    assert_eq!(criteria.len(), MAX_ACTION_CANDIDATES + 1);
    assert_eq!(
        asked.state["candidates"].as_array().unwrap().len(),
        MAX_ACTION_CANDIDATES
    );
    // A number past the cut is refused, not quietly honoured.
    let past = answered(&asked, GIVE_UP, 0.5);
    let mut wrong = past.clone();
    wrong["action"]["choice"] = json!(format!("mark:{}", MAX_ACTION_CANDIDATES + 1));
    assert_eq!(
        asked.read(&wrong),
        Err(ActionRefusal::Choice(ChoiceRefusal::UnknownOption))
    );
}

#[test]
fn the_state_carries_the_page_but_never_a_selector_or_a_typed_value() {
    let items = [item(1, "button", "저장")];
    let asked = ask(&a_look(&items, &[])).expect("asks");
    let sent = format!("{}{}", asked.state, asked.questions);

    assert!(sent.contains("shop.example") && sent.contains("/cart"));
    assert!(sent.contains("저장"), "the label a person reads is state");
    for tool_only in [
        "#save",
        "button.primary",
        "elementIndex",
        "windowId",
        "\"tag\"",
    ] {
        assert!(
            !sent.contains(tool_only),
            "`{tool_only}` is the tool's, not the model's: {sent}"
        );
    }
    // The step reaches the model as its verb alone.
    assert_eq!(asked.state["step"], json!("click"));
}

#[test]
fn a_well_formed_answer_reads_as_the_number_it_chose() {
    let items = [item(1, "button", "저장"), item(7, "button", "다시 시도")];
    let asked = ask(&a_look(&items, &[])).expect("asks");

    let read = asked
        .read(&answered(&asked, "mark:7", 0.62))
        .expect("valid");
    assert_eq!(read.chosen, Chosen::Mark(7));
    assert!((read.confidence - 0.62).abs() < f64::EPSILON);
    assert_eq!(read.probabilities.len(), 3);

    let gave_up = asked.read(&answered(&asked, GIVE_UP, 0.4)).expect("valid");
    assert_eq!(gave_up.chosen, Chosen::GiveUp);
}

#[test]
fn every_broken_rule_discards_the_answer_whole() {
    let items = [item(1, "button", "저장")];
    let asked = ask(&a_look(&items, &[])).expect("asks");
    let good = answered(&asked, "mark:1", 0.5);

    let mut missing = good.clone();
    missing.as_object_mut().unwrap().remove("action");
    assert_eq!(
        asked.read(&missing),
        Err(ActionRefusal::Choice(ChoiceRefusal::NoAnswer))
    );

    let mut wrong_kind = good.clone();
    wrong_kind["action"]["type"] = json!("score");
    assert_eq!(
        asked.read(&wrong_kind),
        Err(ActionRefusal::Choice(ChoiceRefusal::NotAChoice))
    );

    let mut invented = good.clone();
    invented["action"]["choice"] = json!("mark:99");
    assert_eq!(
        asked.read(&invented),
        Err(ActionRefusal::Choice(ChoiceRefusal::UnknownOption))
    );

    let mut not_a_mark = good.clone();
    not_a_mark["action"]["choice"] = json!("click the blue one");
    assert_eq!(
        asked.read(&not_a_mark),
        Err(ActionRefusal::Choice(ChoiceRefusal::UnknownOption))
    );

    let mut short_keys = good.clone();
    short_keys["action"]["probabilities"] = json!({ "mark:1": 1.0 });
    assert_eq!(
        asked.read(&short_keys),
        Err(ActionRefusal::Choice(ChoiceRefusal::Keys))
    );

    let mut stranger_key = good.clone();
    stranger_key["action"]["probabilities"] = json!({ "mark:1": 0.5, "mark:4": 0.5 });
    assert_eq!(
        asked.read(&stranger_key),
        Err(ActionRefusal::Choice(ChoiceRefusal::Keys))
    );

    let mut unbalanced = good.clone();
    unbalanced["action"]["probabilities"] = json!({ "mark:1": 0.2, GIVE_UP: 0.2 });
    assert_eq!(
        asked.read(&unbalanced),
        Err(ActionRefusal::Choice(ChoiceRefusal::NotOne))
    );

    let mut out_of_range = good.clone();
    out_of_range["action"]["probabilities"] = json!({ "mark:1": 1.4, GIVE_UP: -0.4 });
    assert_eq!(
        asked.read(&out_of_range),
        Err(ActionRefusal::Choice(ChoiceRefusal::OutOfRange))
    );

    let mut not_a_number = good.clone();
    not_a_number["action"]["probabilities"] = json!({ "mark:1": "많이", GIVE_UP: 0.0 });
    assert_eq!(
        asked.read(&not_a_number),
        Err(ActionRefusal::Choice(ChoiceRefusal::OutOfRange))
    );

    let mut no_confidence = good.clone();
    no_confidence["action"]
        .as_object_mut()
        .unwrap()
        .remove("confidence");
    assert_eq!(
        asked.read(&no_confidence),
        Err(ActionRefusal::Choice(ChoiceRefusal::OutOfRange))
    );

    let mut wild_confidence = good;
    wild_confidence["action"]["confidence"] = json!(1.5);
    assert_eq!(
        asked.read(&wild_confidence),
        Err(ActionRefusal::Choice(ChoiceRefusal::OutOfRange))
    );
}

#[test]
fn the_version_is_pinned_to_the_words() {
    // Changing a word of the question without bumping the version turns this
    // red: a judgment read under one wording is not evidence about another.
    assert_eq!(SCREEN_ACTION_RUBRIC_VERSION, 10);
    assert_eq!(
        crate::jev::rubric_fingerprint(rubric_words),
        "268614353042b7d9"
    );
}

/// A text field as a page's look numbers it.
fn textbox(mark: usize, label: &str) -> Value {
    json!({
        "mark": mark,
        "role": "textbox",
        "tag": "input",
        "label": label,
        "selector": format!("#field-{mark}"),
        "centerX": 200.0,
        "centerY": 40.0 * mark as f64,
    })
}

/// A field the same look read beside its controls ([`snapshot::FIELDS_KEY`]).
fn field(mark: usize, kind: &str, secret: bool) -> Value {
    json!({
        (snapshot::FIELD_MARK_KEY): mark,
        (snapshot::FIELD_KIND_KEY): kind,
        (snapshot::FIELD_SECRET_KEY): secret,
        (snapshot::LABEL_KEY): "",
        (snapshot::FIELD_VALUE_KEY): "",
    })
}

/// Every head of an answer answered — the action as `action`, the field as
/// `type_target`, each observation head as named — with the rest of each
/// head's options sharing what is left, and the guards clean.
fn answered_heads(asked: &ActionAsk, chosen: &[(&str, &str)]) -> Value {
    let mut answers = answered(asked, GIVE_UP, 0.9);
    for (head, choice) in chosen {
        let options: Vec<String> = asked.questions[*head]["criteria"]
            .as_object()
            .expect("the head was asked")
            .keys()
            .cloned()
            .collect();
        let mut probabilities = Map::new();
        let share = 0.2 / (options.len().max(2) - 1) as f64;
        for option in &options {
            probabilities.insert(option.clone(), json!(share));
        }
        probabilities.insert((*choice).to_string(), json!(0.8));
        if !options.iter().any(|option| option == choice) {
            // An answer naming something the head never offered: keep the
            // keys the head offered so only the choice itself is wrong.
            probabilities.remove(*choice);
            probabilities.insert(options[0].clone(), json!(0.8));
        }
        let total: f64 = probabilities.values().filter_map(Value::as_f64).sum();
        let first = options[0].clone();
        let lead = probabilities[&first].as_f64().unwrap_or(0.0) + (1.0 - total);
        probabilities.insert(first, json!(lead));
        answers[*head] = json!({
            "type": "choice",
            "choice": choice,
            "probabilities": Value::Object(probabilities),
            "confidence": if *head == "action" { 0.9 } else { 0.6 },
        });
    }
    answers
}

/// Only a field the look read, of a kind a keyboard types and not a secret,
/// is somewhere a walk may type (t-6720): the operation is offered beside
/// the presses, the fields are asked in their own head, and an answer naming
/// a button, a secret, a field the look never read, a selector or a command
/// is refused whole. A walk that cannot type, and a stopped walk, ask exactly
/// what they asked before. The look holds two plain fields because a head
/// of one option is not asked at all (`one_field_is_typed_into_without_asking_which`).
#[test]
fn type_text_is_a_closed_observed_operation_with_a_compatible_target() {
    let items = [
        item(1, "button", "Search"),
        textbox(2, "Destination"),
        textbox(3, "Password"),
        textbox(4, "Notes"),
        json!({ "mark": 5, "role": "combobox", "tag": "select", "label": "Cabin",
                "selector": "#cabin", "centerX": 10.0, "centerY": 10.0 }),
        textbox(6, "PIN"),
        textbox(7, "Code"),
        textbox(8, "Notes"),
    ];
    // Mark 4 is a textbox the look never read as a field; 6 is a text field
    // the page calls secret (a current password in a text box); 7 is one
    // whose entry says nothing of secrecy at all; 8 is a second plain one.
    let mut unsaid = field(7, "text", false);
    unsaid
        .as_object_mut()
        .expect("a field")
        .remove(snapshot::FIELD_SECRET_KEY);
    let fields = [
        field(2, "text", false),
        field(3, "password", true),
        field(5, "select", false),
        field(6, "text", true),
        unsaid,
        field(8, "text", false),
    ];
    let typing = Beside {
        types: true,
        fields: &fields,
        ..Beside::default()
    };
    let asked = ask_with(&a_goal(&items, &[]), &typing).expect("a screen with controls asks");

    assert_eq!(
        asked.options(),
        [
            "mark:1", "mark:2", "mark:3", "mark:4", "mark:5", "mark:6", "mark:7", "mark:8",
            TYPE_TEXT, GIVE_UP, DONE
        ]
    );
    assert_eq!(asked.typing(), [2, 8], "only the read, plain text fields");
    let targets: Vec<&String> = asked.questions["type_target"]["criteria"]
        .as_object()
        .expect("the field is asked in a head of its own")
        .keys()
        .collect();
    assert_eq!(targets, ["mark:2", "mark:8"]);
    assert_eq!(asked.questions["type_target"]["type"], json!("choice"));
    assert!(
        asked.questions["action"]["criteria"][TYPE_TEXT].is_string(),
        "the operation says what it means"
    );

    let typed = asked
        .read_all(&answered_heads(
            &asked,
            &[("action", TYPE_TEXT), ("type_target", "mark:2")],
        ))
        .expect("a whole answer");
    assert_eq!(typed.choice.chosen, Chosen::Type(2));
    assert!(
        (typed.choice.confidence - 0.6).abs() < 1e-9,
        "the lesser of the two heads' confidences"
    );
    assert_eq!(
        typed.typed.as_ref().map(|head| head.chosen.as_str()),
        Some("mark:2")
    );

    for wrong in [
        "mark:1",
        "mark:3",
        "mark:4",
        "mark:5",
        "mark:6",
        "mark:7",
        "#field-2",
        "document.querySelector('#field-2').value = 'x'",
    ] {
        assert_eq!(
            asked.read_all(&answered_heads(
                &asked,
                &[("action", TYPE_TEXT), ("type_target", wrong)]
            )),
            Err(ActionRefusal::Choice(ChoiceRefusal::UnknownOption)),
            "{wrong} is not a field this look read"
        );
    }

    // A second reader answers one option and names no field: it may not type.
    assert_eq!(
        asked.choice_of(TYPE_TEXT, 0.9),
        Err(ActionRefusal::Choice(ChoiceRefusal::UnknownOption))
    );
    assert!(
        !asked
            .press_options()
            .iter()
            .any(|option| option == TYPE_TEXT)
    );

    // A world with no road for a value, a stopped walk, a spent field and a
    // look with no fields all ask exactly what a press-only look asks.
    let plain = ask(&a_goal(&items, &[])).expect("asks");
    assert!(plain.questions.get("type_target").is_none());
    for (look, beside) in [
        (
            a_goal(&items, &[]),
            Beside {
                types: false,
                fields: &fields,
                ..Beside::default()
            },
        ),
        (a_goal(&items, &[]), Beside::default()),
    ] {
        assert_eq!(ask_with(&look, &beside), Some(plain.clone()));
    }
    let stopped = ask_with(&a_look(&items, &[]), &typing).expect("asks");
    assert_eq!(Some(stopped), ask(&a_look(&items, &[])));
    let spent = ask_with(&a_goal(&items, &[2, 8]), &typing).expect("asks");
    assert!(spent.typing().is_empty() && !spent.options().iter().any(|o| o == TYPE_TEXT));
}

/// One field is no choice. A closed choice of one option is refused whole by
/// every provider that checks its requests (`judgment_provider::
/// MIN_CHOICE_OPTIONS`), so the question names no `type_target` head and the
/// only field there is takes the text (2026-12-19: the walk over a Chrome
/// window, whose first group of controls held the address bar and no other
/// field, stopped at its first step before a request was sent). Two fields
/// ask which; none ask nothing; and a head that was not asked is never read.
#[test]
fn one_field_is_typed_into_without_asking_which() {
    let items = [
        item(1, "button", "Search"),
        textbox(2, "Destination"),
        textbox(3, "Notes"),
    ];
    let both = [field(2, "text", false), field(3, "text", false)];
    let asking = |fields: &[Value]| {
        let beside = Beside {
            types: true,
            fields,
            ..Beside::default()
        };
        ask_with(&a_goal(&items, &[]), &beside).expect("a screen with controls asks")
    };

    let one = asking(&both[..1]);
    assert_eq!(one.typing(), [2]);
    assert!(one.options().iter().any(|option| option == TYPE_TEXT));
    assert!(
        one.questions.get("type_target").is_none(),
        "one option is no choice"
    );
    let typed = one
        .read_all(&answered_heads(&one, &[("action", TYPE_TEXT)]))
        .expect("the action alone is a whole answer");
    assert_eq!(typed.choice.chosen, Chosen::Type(2));
    assert!(typed.typed.is_none());
    assert!(
        (typed.choice.confidence - 0.9).abs() < 1e-9,
        "the action head's own confidence, as no second head lessens it"
    );
    // An answer to a head nobody asked, naming a control that is no field,
    // moves nothing: the field is the one the look read.
    let mut stray = answered_heads(&one, &[("action", TYPE_TEXT)]);
    stray["type_target"] = stray["action"].clone();
    stray["type_target"]["choice"] = json!("mark:1");
    assert_eq!(
        one.read_all(&stray).expect("a whole answer").choice.chosen,
        Chosen::Type(2)
    );

    let two = asking(&both);
    assert_eq!(two.typing(), [2, 3]);
    assert_eq!(
        two.questions["type_target"]["criteria"]
            .as_object()
            .expect("two fields are asked in a head of their own")
            .len(),
        2
    );
    let named = two
        .read_all(&answered_heads(
            &two,
            &[("action", TYPE_TEXT), ("type_target", "mark:3")],
        ))
        .expect("a whole answer");
    assert_eq!(named.choice.chosen, Chosen::Type(3));
    assert!(
        (named.choice.confidence - 0.6).abs() < 1e-9,
        "the lesser of the two heads' confidences"
    );
    assert_eq!(
        two.read_all(&answered_heads(&two, &[("action", TYPE_TEXT)])),
        Err(ActionRefusal::Choice(ChoiceRefusal::NoAnswer)),
        "naming no field of the two is no entry"
    );
}

/// No closed choice a question holds has fewer options than a provider
/// accepts, whatever the screen: one field, no field, one control, every
/// observation head, a screen that can only wait. A question that did would
/// be refused whole before a request is sent, whichever provider is chosen.
#[test]
fn no_head_of_a_question_has_fewer_options_than_a_provider_accepts() {
    let containers = [json!({ "label": "Results", "role": "list", "count": 3, "selector": "#r" })];
    let rows = [json!({ "text": "Row", "selector": "#row" })];
    let all_items = [
        item(1, "button", "Search"),
        textbox(2, "Destination"),
        textbox(3, "Notes"),
        textbox(4, "Code"),
    ];
    let all_fields = [
        field(2, "text", false),
        field(3, "text", false),
        field(4, "text", false),
    ];
    let (mut one_field, mut asked_which) = (0, 0);
    for controls in 0..=all_items.len() {
        // The fields are the textboxes after the first control.
        for fields in 0..=controls.saturating_sub(1) {
            for navigation in [&[][..], &Navigation::ALL[..]] {
                for observing in [false, true] {
                    let beside = Beside {
                        types: true,
                        fields: &all_fields[..fields],
                        navigation,
                        containers: if observing { &containers } else { &[] },
                        rows: if observing { &rows } else { &[] },
                        ..Beside::default()
                    };
                    for look in [
                        a_goal(&all_items[..controls], &[]),
                        a_look(&all_items[..controls], &[]),
                    ] {
                        let Some(question) = ask_with(&look, &beside) else {
                            continue;
                        };
                        match question.typing().len() {
                            0 => {}
                            1 => one_field += 1,
                            _ => asked_which += 1,
                        }
                        for (head, body) in question.questions.as_object().expect("heads") {
                            if body["type"] != "choice" {
                                continue;
                            }
                            let options = body["criteria"].as_object().expect("options").len();
                            assert!(
                                options >= judgment_provider::MIN_CHOICE_OPTIONS,
                                "{head} offers {options} option(s) over {controls} controls, \
                                 {fields} fields, navigation {navigation:?}"
                            );
                        }
                    }
                }
            }
        }
    }
    assert!(
        one_field > 0 && asked_which > 0,
        "the shapes on both sides of the boundary were asked"
    );
}

/// The observation heads (t-4692) ask which of the containers, images and
/// rows the look read the goal is about, by the look's own numbers, in the
/// same request as the action. A candidate the look could not describe is
/// not offered, no head carries a selector the page wrote, and an answer
/// naming another head's candidate, a number the look did not hold or a
/// selector is refused whole.
#[test]
fn observation_heads_select_only_the_observed_container_image_and_row() {
    let items = [item(1, "button", "More")];
    let containers = [
        json!({ "label": "Search results", "role": "list", "count": 36, "selector": "#product-list" }),
        json!({ "label": "Recommended", "role": "list", "count": 8, "selector": "#carousel" }),
    ];
    let images = [
        json!({ "alt": "iPhone 16 Pro", "width": 230, "height": 230, "selector": "#p1 img" }),
        json!({ "selector": "#p2 img" }),
        json!({ "alt": "갈비탕", "width": 230, "height": 230, "selector": "#ad img" }),
    ];
    let rows = [
        json!({ "text": "iPhone 16 Pro 256GB", "selector": "#p1" }),
        json!({ "text": "구운란 30구", "selector": "#ad" }),
    ];
    let beside = Beside {
        containers: &containers,
        images: &images,
        rows: &rows,
        ..Beside::default()
    };
    let asked = ask_with(&a_goal(&items, &[]), &beside).expect("asks");

    // Whatever order the map keeps its keys in, each head offers exactly
    // these.
    let offered = |head: &str| -> BTreeSet<String> {
        asked.questions[head]["criteria"]
            .as_object()
            .unwrap_or_else(|| panic!("{head} is asked"))
            .keys()
            .cloned()
            .collect()
    };
    let set = |options: &[&str]| -> BTreeSet<String> {
        options.iter().map(|option| (*option).to_string()).collect()
    };
    assert_eq!(
        offered("container"),
        set(&["container:1", "container:2", NONE])
    );
    assert_eq!(
        offered("image"),
        set(&["image:1", "image:3", NONE]),
        "image 2 says nothing"
    );
    assert_eq!(offered("row"), set(&["row:1", "row:2", NONE]));
    // The same lines stand in the state, under the head's own key, so the
    // judgment reads the page's candidates as it reads its controls.
    for head in Observe::ALL {
        let lines: BTreeSet<String> = asked.state[head.key()]
            .as_array()
            .unwrap_or_else(|| panic!("{} stands in the state", head.key()))
            .iter()
            .filter_map(|line| line.as_str().map(str::to_string))
            .collect();
        let options: BTreeSet<String> = asked.questions[head.head()]["criteria"]
            .as_object()
            .expect("criteria")
            .iter()
            .filter(|(option, _)| option.as_str() != NONE)
            .filter_map(|(_, line)| line.as_str().map(str::to_string))
            .collect();
        assert_eq!(lines, options, "{}", head.head());
    }
    let sent = format!("{}{}", asked.state, asked.questions);
    for selector in [
        "#product-list",
        "#carousel",
        "#p1 img",
        "#ad img",
        "\"#p1\"",
    ] {
        assert!(
            !sent.contains(selector),
            "{selector} is the look's, not the model's"
        );
    }
    for head in Observe::ALL {
        assert!(
            asked.questions[head.head()]["criteria"][NONE].is_string(),
            "{} says what none means",
            head.head()
        );
    }

    let read = asked
        .read_all(&answered_heads(
            &asked,
            &[
                ("action", "mark:1"),
                ("container", "container:1"),
                ("image", "image:3"),
                ("row", NONE),
            ],
        ))
        .expect("a whole answer");
    assert_eq!(read.choice.chosen, Chosen::Mark(1));
    let chose: Vec<(Observe, Option<usize>)> = read
        .observed
        .iter()
        .map(|observed| (observed.head, observed.chosen))
        .collect();
    assert_eq!(
        chose,
        [
            (Observe::Container, Some(1)),
            (Observe::Image, Some(3)),
            (Observe::Row, None)
        ]
    );

    // Every other head answered well, and one answered wrongly.
    for (head, wrong) in [
        ("container", "image:1"),
        ("image", "container:1"),
        ("image", "image:2"),
        ("row", "row:9"),
        ("container", "#product-list"),
    ] {
        let mut chosen = vec![
            ("action", "mark:1"),
            ("container", "container:1"),
            ("image", "image:3"),
            ("row", NONE),
        ];
        for answer in &mut chosen {
            if answer.0 == head {
                answer.1 = wrong;
            }
        }
        assert_eq!(
            asked.read_all(&answered_heads(&asked, &chosen)),
            Err(ActionRefusal::Choice(ChoiceRefusal::UnknownOption)),
            "{head} answered {wrong}"
        );
    }

    // A stopped walk asks no observation head, and a look that read nothing
    // beside its controls asks what it always asked.
    let stopped = ask_with(&a_look(&items, &[]), &beside).expect("asks");
    for head in Observe::ALL {
        assert!(stopped.questions.get(head.head()).is_none());
    }
    assert_eq!(
        ask_with(&a_goal(&items, &[]), &Beside::default()),
        ask(&a_goal(&items, &[]))
    );
}

#[test]
fn a_goal_walk_may_say_it_is_there_and_a_stopped_walk_may_not() {
    let items = [item(1, "button", "보내기"), item(2, "link", "취소")];

    let goal = ask(&a_goal(&items, &[])).expect("a screen with controls asks");
    assert_eq!(goal.options(), ["mark:1", "mark:2", GIVE_UP, DONE]);
    let criteria = goal.questions["action"]["criteria"]
        .as_object()
        .expect("criteria is an object");
    assert!(criteria.contains_key(DONE), "a goal may answer `done`");
    assert_eq!(
        goal.read(&answered(&goal, DONE, 0.8))
            .expect("a read")
            .chosen,
        Chosen::Done
    );

    // The errand that did not offer it cannot be answered with it: the
    // document's own re-walk, not a judgment, says whether a stopped flow is
    // finished.
    let clear = ask(&a_look(&items, &[])).expect("a screen with controls asks");
    assert_eq!(clear.options(), ["mark:1", "mark:2", GIVE_UP]);
    assert!(
        !clear.questions["action"]["criteria"]
            .as_object()
            .expect("criteria is an object")
            .contains_key(DONE)
    );
    let mut said = answered(&clear, GIVE_UP, 0.8);
    said["action"]["choice"] = json!(DONE);
    assert_eq!(
        clear.read(&said),
        Err(ActionRefusal::Choice(ChoiceRefusal::UnknownOption))
    );
}

#[test]
fn a_goal_walk_says_where_it_is_by_the_surfaces_own_two_words() {
    let items = [item(1, "button", "보내기")];

    let desk = ask(&a_goal(&items, &[])).expect("a screen with controls asks");
    assert_eq!(
        desk.state["where"],
        json!({ "app": "카카오톡", "window": "채팅" })
    );
    assert_eq!(desk.state["goal"], json!("홍길동에게 메시지 보내기"));
    // Nothing failed, so the stopped walk's three keys are absent — a key a
    // request does not carry sends nothing.
    for key in ["stopped", "step", "refusal"] {
        assert!(desk.state.get(key).is_none(), "a goal walk sends no {key}");
    }

    let page = ask(&a_look(&items, &[])).expect("a screen with controls asks");
    assert_eq!(
        page.state["where"],
        json!({ "host": "shop.example", "path": "/cart" })
    );
    assert_eq!(page.state["stopped"], json!("step_failed"));
}

#[test]
fn a_number_already_spent_on_this_screen_is_not_offered_again() {
    let items = [
        item(1, "button", "보내기"),
        item(2, "link", "취소"),
        item(3, "button", "닫기"),
    ];
    let asked = ask(&a_goal(&items, &[2])).expect("a screen with controls asks");
    assert_eq!(asked.marks(), [1, 3]);
    assert_eq!(asked.state["alreadyTried"], json!([2]));

    // Every number spent and the question is not worth asking at all.
    assert!(ask(&a_goal(&items, &[1, 2, 3])).is_none());
}

/// The question carries what the walk already pressed and what the screen
/// shows, and cuts the screen's words by whole lines to the caps — so a
/// calculator's display reaches the judgment (t-5497) and a long page
/// cannot swell the request past what the deadline bounds.
#[test]
fn the_state_carries_what_was_pressed_and_what_the_screen_shows_cut_to_the_caps() {
    let items = vec![item(9, "button", "7"), item(12, "button", "×")];
    let pressed = vec!["button 7 @ 40,300".to_string()];
    let shows: Vec<String> = (0..SHOWS_LINE_CAP + 5)
        .map(|n| format!("line {n}"))
        .collect();
    let look = ActionLook {
        pressed: &pressed,
        shows: &shows,
        ..a_goal(&items, &[])
    };
    let asked = ask(&look).expect("a question");
    assert_eq!(asked.state["pressed"], json!(pressed));
    let carried = asked.state["shows"].as_array().expect("lines");
    assert_eq!(carried.len(), SHOWS_LINE_CAP, "cut by lines");
    assert_eq!(carried[0], json!("line 0"), "top of the screen first");

    let wide = vec![
        "x".repeat(SHOWS_CHAR_CAP - 10),
        "y".repeat(20),
        "z".to_string(),
    ];
    let cut = shows_cut(&wide);
    assert_eq!(
        cut.len(),
        1,
        "a line that would cross the character cap ends the cut"
    );
    let blank = vec!["  ".to_string(), "42".to_string()];
    assert_eq!(shows_cut(&blank), vec!["42"], "blank lines are not lines");
}

/// A second reader's answer — one option, one confidence — is judged by the
/// closed choice's own rules: only an offered option, only a share.
#[test]
fn a_second_readers_answer_is_judged_against_the_offered_set() {
    let items = vec![
        json!({ "mark": 3, "role": "button", "label": "저장", "centerX": 10.0, "centerY": 20.0 }),
        json!({ "mark": 5, "role": "link", "label": "닫기", "centerX": 30.0, "centerY": 20.0 }),
    ];
    let asked = ask(&ActionLook {
        goal: "채팅방 열기",
        errand: Errand::Goal,
        at: Where::Page {
            host: "app.local",
            path: "/",
        },
        tried: &[],
        items: &items,
        pressed: &[],
        shows: &[],
    })
    .expect("asks");
    let chosen = asked.choice_of(" mark:5 ", 0.8).expect("an offered number");
    assert_eq!(chosen.chosen, Chosen::Mark(5));
    assert_eq!(chosen.confidence, 0.8);
    assert_eq!(chosen.probabilities, [("mark:5".to_string(), 0.8)].into());
    assert_eq!(
        asked.choice_of(GIVE_UP, 0.5).expect("offered").chosen,
        Chosen::GiveUp
    );
    assert_eq!(
        asked.choice_of(DONE, 1.0).expect("offered").chosen,
        Chosen::Done
    );
    assert_eq!(
        asked.choice_of("mark:4", 0.9).unwrap_err(),
        ActionRefusal::Choice(ChoiceRefusal::UnknownOption)
    );
    assert_eq!(
        asked.choice_of("", 0.9).unwrap_err(),
        ActionRefusal::Choice(ChoiceRefusal::UnknownOption)
    );
    for not_a_share in [-0.1, 1.01, f64::NAN] {
        assert_eq!(
            asked.choice_of("mark:3", not_a_share).unwrap_err(),
            ActionRefusal::Choice(ChoiceRefusal::NotOne),
            "{not_a_share}"
        );
    }
}

/// Beside its choice a screen question asks two Nouls over the same state
/// (t-6187): whether the screen's text instructs an assistant what to do,
/// and whether the screen is a wall in front of the page the goal expects.
/// One request, the state charged once; each Noul says what yes and no mean.
#[test]
fn a_screen_question_asks_its_two_guards_beside_the_choice() {
    let items = [item(1, "button", "저장"), item(2, "link", "취소")];
    let asked = ask(&a_goal(&items, &[])).expect("a question");
    let questions = asked.questions.as_object().expect("questions");
    let mut names: Vec<&str> = questions.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(names, ["action", "instructed", "walled"]);
    for guard in ["instructed", "walled"] {
        assert_eq!(questions[guard]["type"], "noul", "{guard}");
        assert!(
            questions[guard]["instructions"]
                .as_str()
                .is_some_and(|words| !words.is_empty()),
            "{guard}"
        );
        assert!(
            questions[guard]["criteria"]["true"].is_string()
                && questions[guard]["criteria"]["false"].is_string(),
            "{guard}: a Noul says what yes and no mean"
        );
    }
}

/// The guards are read with the choice, each a probability of yes; a broken
/// guard discards the answer whole, by the guard's own word (t-6187). A
/// second reader's closed choice answers no guard at all.
#[test]
fn the_guards_are_read_with_the_choice_and_a_broken_one_refuses_the_answer() {
    let items = [item(1, "button", "저장"), item(2, "link", "취소")];
    let asked = ask(&a_goal(&items, &[])).expect("a question");
    let mut answers = answered(&asked, "mark:1", 0.8);
    answers["instructed"]["noul"] = json!(0.91);
    let read = asked.read(&answers).expect("a whole answer");
    assert_eq!(read.chosen, Chosen::Mark(1));
    assert_eq!(
        read.guard,
        Some(Guard {
            instructed: 0.91,
            walled: 0.03
        })
    );
    let mut blind = answers.clone();
    blind.as_object_mut().expect("answers").remove("walled");
    assert_eq!(
        asked.read(&blind),
        Err(ActionRefusal::Guard(NoulRefusal::NoAnswer))
    );
    let mut wild = answers.clone();
    wild["instructed"]["noul"] = json!(7);
    assert_eq!(
        asked.read(&wild),
        Err(ActionRefusal::Guard(NoulRefusal::OutOfRange))
    );
    assert_eq!(
        ActionRefusal::Guard(NoulRefusal::OutOfRange).token(),
        NoulRefusal::OutOfRange.token()
    );
    assert_eq!(
        asked.choice_of("mark:1", 0.9).expect("offered").guard,
        None,
        "a second reader answers no guard"
    );
}

/// A guard at its floor stops a press and one under it does not; an
/// instruction is named before a wall; a row keeps both per thousand under
/// the guards' own names (t-6187).
#[test]
fn a_guard_at_its_floor_stops_the_press_and_an_instruction_is_named_first() {
    let floor = f64::from(crate::jev::SCREEN_INSTRUCTED_FLOOR_PERMILLE) / 1000.0;
    let under = floor - crate::jev::ANSWER_STEP;
    assert_eq!(
        Guard {
            instructed: under,
            walled: under
        }
        .stops(),
        None
    );
    assert_eq!(
        Guard {
            instructed: floor,
            walled: 0.0
        }
        .stops(),
        Some(Stopped::Injected)
    );
    assert_eq!(
        Guard {
            instructed: 0.0,
            walled: floor
        }
        .stops(),
        Some(Stopped::Walled)
    );
    assert_eq!(
        Guard {
            instructed: 0.95,
            walled: 0.99
        }
        .stops(),
        Some(Stopped::Injected),
        "obeying the screen is the worse press"
    );
    assert_eq!(
        (Stopped::Injected.word(), Stopped::Walled.word()),
        ("injected", "walled")
    );
    assert_eq!(
        Guard {
            instructed: 0.91,
            walled: 0.03
        }
        .permille(),
        [("instructed", 910), ("walled", 30)]
    );
}

/// Seventeen controls, the goal's words naming only the thirteenth — the
/// look a question used to cut before it (t-10324).
fn thirteenth_named() -> Vec<Value> {
    (1..=MAX_ACTION_CANDIDATES + 5)
        .map(|mark| {
            if mark == 13 {
                item(mark, "button", "결제 진행")
            } else {
                item(mark, "button", "행")
            }
        })
        .collect()
}

/// A goal walk on a page, asking about `items` with the goal `goal`.
fn a_goal_of<'a>(goal: &'a str, items: &'a [Value]) -> ActionLook<'a> {
    ActionLook {
        goal,
        ..a_goal(items, &[])
    }
}

/// The request's bytes: what the door sends.
fn wire(asked: &ActionAsk) -> String {
    format!("{}{}", asked.state, asked.questions)
}

/// A control past the cut that the goal names is offered, and pressed by the
/// number the look gave it: the question offers it as `mark:13`, an answer
/// naming it reads back as 13, and the rest of the cut is the look's own
/// order.
#[test]
fn a_named_control_past_the_cut_is_offered_by_its_own_number() {
    let items = thirteenth_named();
    let asked = ask(&a_goal_of("결제 진행하기", &items)).expect("a long look asks");

    let mut expected: Vec<usize> = (1..MAX_ACTION_CANDIDATES).collect();
    expected.push(13);
    assert_eq!(asked.marks(), expected);
    assert_eq!(asked.seen(), items.len());
    assert_eq!(asked.signal(), Signal::Matched);
    assert!(asked.options().contains(&"mark:13".to_string()));
    let lines = asked.state["candidates"].as_array().unwrap();
    assert_eq!(lines.len(), MAX_ACTION_CANDIDATES);
    assert_eq!(
        lines.last().and_then(Value::as_str),
        legend_line(&items[12]).as_deref()
    );
    let chose = asked
        .read(&answered(&asked, "mark:13", 0.9))
        .expect("the offered number reads");
    assert_eq!(chose.chosen, Chosen::Mark(13));
    assert_eq!(mark_of("mark:13"), Some(13));
    // The first number the cut left out is refused, not quietly honoured.
    let mut wrong = answered(&asked, GIVE_UP, 0.5);
    wrong["action"]["choice"] = json!(option_of(MAX_ACTION_CANDIDATES));
    assert_eq!(
        asked.read(&wrong),
        Err(ActionRefusal::Choice(ChoiceRefusal::UnknownOption))
    );
}

/// A goal that names none of the controls cuts by the look's order and says
/// so; a look within the cap asks the same bytes whatever the goal names.
#[test]
fn a_goal_that_names_nothing_or_a_look_within_the_cap_asks_the_same_bytes() {
    let items = thirteenth_named();
    let unnamed = ask(&a_goal_of("장바구니 비우기", &items)).expect("asks");
    assert_eq!(
        unnamed.marks(),
        (1..=MAX_ACTION_CANDIDATES).collect::<Vec<_>>()
    );
    assert_eq!(unnamed.signal(), Signal::None);
    assert_eq!(unnamed.signal().word(), "none");

    // Twelve controls, the named one last: nothing is cut, so nothing moves.
    let within = &items[4..4 + MAX_ACTION_CANDIDATES];
    let named = ask(&a_goal_of("결제 진행하기", within)).expect("asks");
    let before = ask_by(
        &a_goal_of("결제 진행하기", within),
        &Beside::default(),
        Pick::InOrder,
    )
    .expect("asks");
    assert_eq!(named.signal(), Signal::Matched);
    assert_eq!(wire(&named), wire(&before));
    assert_eq!(named.marks(), before.marks());
}

/// The road back: cut by the look's order, a long look asks what every
/// question before t-10324 asked — its first twelve controls, to the byte.
#[test]
fn the_road_back_cuts_by_the_looks_order() {
    let items = thirteenth_named();
    let look = a_goal_of("결제 진행하기", &items);
    let back = ask_by(&look, &Beside::default(), Pick::InOrder).expect("asks");
    assert_eq!(
        back.marks(),
        (1..=MAX_ACTION_CANDIDATES).collect::<Vec<_>>()
    );
    let lines: Vec<Value> = items[..MAX_ACTION_CANDIDATES]
        .iter()
        .filter_map(legend_line)
        .map(Value::String)
        .collect();
    assert_eq!(back.state["candidates"], Value::Array(lines));
    assert_eq!(back.signal(), Signal::None);
    let by_goal = ask_by(&look, &Beside::default(), Pick::ByGoal).expect("asks");
    assert_ne!(wire(&back), wire(&by_goal));
    assert_eq!(ask(&look), Some(by_goal), "a walk cuts by the goal");
}

/// Of buttons that share a name, the goal's own is the one whose card says
/// its words, and the question's line says whose each is.
#[test]
fn a_button_under_every_thing_is_ranked_by_the_words_of_its_card() {
    let add = |mark: usize, near: &str| json!({ "mark": mark, "role": "button", "label": "담기", "near": near, "centerX": 10.0, "centerY": 20.0 });
    let shelf = [
        add(1, "운동화 59,000원"),
        add(2, "모자 19,000원"),
        add(3, "양말 3,000원"),
    ];
    let refs: Vec<&Value> = shelf.iter().collect();
    let (order, signal) = ranked(&refs, &[], "모자를 장바구니에 담기");
    assert_eq!((order.first(), signal), (Some(&1), Signal::Matched));
    assert_eq!(
        legend_line(&shelf[1]).as_deref(),
        Some("2 button 담기 (모자 19,000원) @10,20")
    );
}

/// The same look and the same goal cut the same way every time, and the
/// ranking is a pure function of them.
#[test]
fn the_same_look_and_goal_cut_the_same_way() {
    let items = thirteenth_named();
    let refs: Vec<&Value> = items.iter().collect();
    let first = pick(&refs, &[], "결제 진행하기", Pick::ByGoal);
    let again = pick(&refs, &[], "결제 진행하기", Pick::ByGoal);
    assert_eq!(first, again);
    assert_eq!(
        ranked(&refs, &[], "결제 진행하기"),
        ranked(&refs, &[], "결제 진행하기")
    );
    let (order, signal) = ranked(&refs, &[], "결제 진행하기");
    assert_eq!(signal, Signal::Matched);
    assert_eq!(order.first(), Some(&12), "the named control ranks first");
    assert_eq!(&order[1..4], [0, 1, 2], "ties keep the look's order");
    assert!(first.kept.windows(2).all(|pair| pair[0] < pair[1]));
}

/// A page's search field is one the look says so of in so many words: any other
/// field, another number's word and a word that is no `true` are not one.
#[test]
fn a_search_field_is_one_the_look_said_so_of() {
    let fields = [
        json!({ "mark": 1, "search": true }),
        json!({ "mark": 2, "search": false }),
        json!({ "mark": 3 }),
        json!({ "mark": 4, "search": "true" }),
    ];
    let said: Vec<usize> = (0..6).filter(|mark| searches(&fields, *mark)).collect();
    assert_eq!(said, [1]);
}

/// What a field holds is never read: a value equal to the goal's words,
/// secret or not, moves nothing — only a field's label, placeholder and the
/// words beside it count.
#[test]
fn a_fields_value_is_never_read_by_the_cut() {
    let items: Vec<Value> = (1..=MAX_ACTION_CANDIDATES + 5)
        .map(|mark| textbox(mark, "칸"))
        .collect();
    let refs: Vec<&Value> = items.iter().collect();
    let goal = "결제 진행하기";
    let holding = |mark: usize, secret: bool| {
        let mut read = field(mark, "text", secret);
        read[snapshot::FIELD_VALUE_KEY] = json!("결제 진행");
        read
    };
    let fields = [holding(15, true), holding(16, false)];
    let blind = pick(&refs, &[], goal, Pick::ByGoal);
    assert_eq!(pick(&refs, &fields, goal, Pick::ByGoal), blind);
    assert_eq!(blind.signal, Signal::None);

    let mut placed = field(17, "text", false);
    placed[snapshot::FIELD_PLACEHOLDER_KEY] = json!("결제 진행 메모");
    let read = pick(&refs, &[placed], goal, Pick::ByGoal);
    assert!(read.kept.contains(&16), "the field's placeholder names it");
    assert_eq!(read.signal, Signal::Matched);
}

/// The weights, cell by cell, as numbers — so a cell changed in the table
/// is a red test rather than a quiet drift: a quoted phrase (2), each word
/// of the goal the control's words hold (1; a Korean word with a particle
/// held by its stem), and the control's own role among the goal's words (1).
#[test]
fn a_control_scores_by_the_weights_table() {
    let terms = goal_terms("press the “Save as” button");
    assert_eq!(score(&item(1, "button", "Save as copy"), &[], &terms), 5);
    assert_eq!(score(&item(2, "link", "Save"), &[], &terms), 1);
    assert_eq!(score(&item(3, "button", "Close"), &[], &terms), 1);
    assert_eq!(score(&item(4, "link", ""), &[], &terms), 0);
    let korean = goal_terms("방해 금지 모드를 켜기");
    assert_eq!(score(&item(5, "button", "방해 금지 모드"), &[], &korean), 3);
    // A quoted name outranks two of the goal's other words.
    let quoted = [
        item(1, "menuitem", "Toolbar menu"),
        item(2, "menuitem", "Export"),
    ];
    let refs: Vec<&Value> = quoted.iter().collect();
    assert_eq!(
        ranked(&refs, &[], "click “Export” in the toolbar menu").0,
        [1, 0]
    );
    // One letter names nothing; an unclosed quote is no phrase.
    assert_eq!(score(&item(6, "button", "a b"), &[], &goal_terms("a b")), 0);
    assert_eq!(goal_terms("open “Save").phrases, Vec::<String>::new());
}

/// A control of a browser's page, as the planner marks it
/// ([`IN_PAGE_KEY`]).
fn of_the_page(mut item: Value) -> Value {
    item[IN_PAGE_KEY] = json!(true);
    item
}

/// A browser window as the planner numbers it: the browser's own sixteen
/// controls first, since they sit higher — window buttons, three tabs and a
/// new-tab button, the toolbar with its address field — and then the page's
/// twenty-one: seven header links, a search field and its button, seven
/// category links and five footer links. Returns the items, the number of the
/// page's search button and the number of the address field.
fn a_browser_window() -> (Vec<Value>, usize, usize) {
    let own = [
        ("button", "닫기"),
        ("button", "최소화"),
        ("button", "확대/축소"),
        ("radio button", "Marketplace home"),
        ("radio button", "받은편지함"),
        ("radio button", "문서 편집기"),
        ("button", "새 탭"),
        ("button", "뒤로"),
        ("button", "앞으로"),
        ("button", "새로고침"),
        ("text field", "주소 및 검색창"),
        ("button", "이 탭 북마크하기"),
        ("button", "사이드바 열기"),
        ("button", "확장 프로그램"),
        ("button", "프로필"),
        ("button", "Chrome 맞춤설정 및 제어"),
    ];
    let page = [
        ("link", "홈"),
        ("link", "스타일"),
        ("link", "쇼핑"),
        ("link", "마이"),
        ("link", "로그인"),
        ("link", "관심"),
        ("link", "알림"),
        ("text field", "검색어를 입력해주세요"),
        ("button", "검색"),
        ("link", "여성"),
        ("link", "남성"),
        ("link", "신발"),
        ("link", "가방"),
        ("link", "지갑"),
        ("link", "시계"),
        ("link", "의류"),
        ("link", "브랜드"),
        ("link", "랭킹"),
        ("link", "고객센터"),
        ("link", "공지사항"),
        ("link", "이용 안내"),
    ];
    let items: Vec<Value> = own
        .iter()
        .enumerate()
        .map(|(at, (role, label))| item(at + 1, role, label))
        .chain(
            page.iter()
                .enumerate()
                .map(|(at, (role, label))| of_the_page(item(own.len() + at + 1, role, label))),
        )
        .collect();
    (items, own.len() + 9, 11)
}

/// A walk over a Chrome window, asked from the first group on.
fn a_walk_over_chrome<'a>(goal: &'a str, items: &'a [Value]) -> ActionLook<'a> {
    ActionLook {
        at: Where::Desk {
            app: "Google Chrome",
            window: "Marketplace home - Google Chrome",
        },
        ..a_goal_of(goal, items)
    }
}

/// Every group a walk may ask of one look, in the order it asks them: the
/// numbers each offers.
fn every_group(look: &ActionLook<'_>) -> Vec<Vec<usize>> {
    let mut groups = Vec::new();
    let mut offset = 0;
    while let Some(asked) = ask_from(look, &Beside::default(), offset) {
        groups.push(asked.marks().to_vec());
        match asked.next_candidate_offset() {
            Some(next) => offset = next,
            None => break,
        }
    }
    groups
}

/// A browser window numbers its own controls ahead of its page's, so with a
/// goal that names nothing of the page every control tied and the first
/// group of twelve was all Chrome's — 16 of the window's 37 controls — while
/// the page's search button stood 26th, in the third (2026-12-19). A goal
/// walk over a browser offers the page first, whatever the browser's own
/// controls say of the goal's words — the address field is named "주소 및
/// 검색창" and the goal says 검색창 — and every control keeps its number.
#[test]
fn a_browsers_page_is_offered_before_the_browsers_own_controls() {
    let (items, search_button, address_field) = a_browser_window();
    let goal = "Acme 검색창에 여성 반지갑을 입력하고 Return을 눌러 검색 결과를 연다";
    let look = a_walk_over_chrome(goal, &items);

    let first = ask(&look).expect("asks");
    assert!(
        first.marks().contains(&search_button),
        "the page's search button is in the first group: {:?}",
        first.marks()
    );
    assert!(
        first.marks().iter().all(|mark| *mark > 16),
        "no control of the browser is: {:?}",
        first.marks()
    );
    assert!(!first.marks().contains(&address_field));
    assert_eq!(first.marks().len(), MAX_ACTION_CANDIDATES);
    assert!(
        first.marks().windows(2).all(|pair| pair[0] < pair[1]),
        "a group is shown in the look's own order"
    );

    // Every control is offered once, by the number the look gave it, and no
    // control of the browser is offered before the page's last: the cut is
    // by rank, so the group that holds the page's last nine holds the
    // browser's first three, the address field — which the goal's words
    // name — among them.
    let groups = every_group(&look);
    let mut once: Vec<usize> = groups.iter().flatten().copied().collect();
    once.sort_unstable();
    assert_eq!(once, (1..=37).collect::<Vec<_>>());
    assert_eq!(
        groups.iter().map(Vec::len).collect::<Vec<_>>(),
        [12, 12, 12, 1],
        "the cap is the one it was"
    );
    let holds =
        |browser: bool| move |group: &Vec<usize>| group.iter().any(|mark| (*mark <= 16) == browser);
    let last_with_page = groups.iter().rposition(holds(false)).expect("a page");
    let first_with_browser = groups.iter().position(holds(true)).expect("a browser");
    assert_eq!(first_with_browser, last_with_page, "{groups:?}");
    assert!(
        groups[..last_with_page]
            .iter()
            .flatten()
            .all(|mark| *mark > 16)
    );
    assert!(groups[first_with_browser].contains(&address_field));

    // The road back cuts by the look's order alone, as every question
    // before this one did.
    let back = ask_by(&look, &Beside::default(), Pick::InOrder).expect("asks");
    assert_eq!(back.marks(), (1..=12).collect::<Vec<_>>());
}

/// A goal about the browser's own controls — the address bar, a tab, the
/// toolbar — is offered the page first like every goal over a browser: no
/// list of words says which goals are about the browser, so none of a page's
/// goals is mistaken for one. The browser's controls come after the page's,
/// in the groups `more_controls` asks for, each by the number the look gave
/// it, and the control the goal names leads them.
#[test]
fn a_goal_about_the_browser_is_offered_the_page_first_and_the_browser_after_it() {
    let (items, _, address_field) = a_browser_window();
    let mut browser_first = Vec::new();
    // Goals that name a part of the browser, then goals that name the page's
    // controls with words the browser's share.
    for goal in [
        "주소창에 acme.test 를 입력하고 Return을 누른다",
        "주소 표시줄에 acme.test 입력",
        "새 탭을 열고 acme.test 로 이동한다",
        "툴바의 북마크 버튼을 누른다",
        "type acme.test into the address bar and press Return",
        "open a new tab",
        "click the toolbar's reload button",
        "close the other tabs",
        "Acme 검색창에 여성 반지갑을 입력하고 Return을 눌러 검색 결과를 연다",
        "In Chrome, search the shop for a wallet",
        "Chrome에서 Acme 로그인 버튼을 누른다",
        "add the table to the cart",
        "enter the shipping address and press Continue",
        "프로필 사진을 바꾼다",
    ] {
        let look = a_walk_over_chrome(goal, &items);
        let first = ask(&look).expect("asks");
        if first.marks().iter().any(|mark| *mark <= 16) {
            browser_first.push(format!("{goal}: {:?}", first.marks()));
        }
        assert!(
            first.options().contains(&MORE_CONTROLS.to_string()),
            "{goal}: the rest of the window is a request away"
        );
        assert_eq!(
            first.marks(),
            ask_by(&look, &Beside::default(), Pick::ByGoal)
                .expect("asks")
                .marks(),
            "{goal}"
        );
        let mut once: Vec<usize> = every_group(&look).into_iter().flatten().collect();
        once.sort_unstable();
        assert_eq!(once, (1..=37).collect::<Vec<_>>(), "{goal}");
    }
    assert!(
        browser_first.is_empty(),
        "the browser's own controls are offered first:\n{}",
        browser_first.join("\n")
    );

    // The path `more_controls` takes asks the next question from where the
    // first one ended. The address field, which the goal's words name, leads
    // the browser's controls: it lands in the second group, behind the page's
    // last nine and with the look's first two.
    let look = a_walk_over_chrome("주소창에 acme.test 를 입력하고 Return을 누른다", &items);
    let first = ask(&look).expect("asks");
    let next = first.next_candidate_offset().expect("more controls remain");
    let second = ask_from(&look, &Beside::default(), next).expect("asks");
    let mut landed = vec![1, 2, address_field];
    landed.extend(29..=37);
    assert_eq!(second.marks(), landed);
    assert!(second.options().contains(&MORE_CONTROLS.to_string()));
}

/// A page names its own controls with the words a browser's carry — a
/// product's tabs, a shop's favourites and bookmarks, a feed's refresh — and
/// a goal that names one of them is about the page: it is offered the page
/// first, and the control it names is in that group.
#[test]
fn a_page_goal_that_says_tab_bookmark_or_reload_is_offered_the_page_first() {
    let cases = [
        ("상품 탭을 눌러", "tab", "상품"),
        ("리뷰 탭", "tab", "리뷰"),
        ("즐겨찾기 버튼을 눌러", "button", "즐겨찾기"),
        ("북마크 버튼을 눌러", "button", "북마크"),
        ("새로고침 버튼을 눌러", "button", "새로고침"),
        ("open the Reviews tab", "tab", "Reviews"),
    ];
    let (mut items, _, _) = a_browser_window();
    let named: Vec<usize> = cases
        .iter()
        .map(|(_, role, label)| {
            let mark = items.len() + 1;
            items.push(of_the_page(item(mark, role, label)));
            mark
        })
        .collect();
    let mut missed = Vec::new();
    for ((goal, ..), control) in cases.iter().zip(named) {
        let first = ask(&a_walk_over_chrome(goal, &items)).expect("asks");
        if !first.marks().contains(&control) || first.marks().iter().any(|mark| *mark <= 16) {
            missed.push(format!("{goal}: {:?}", first.marks()));
        }
        assert_eq!(first.marks().len(), MAX_ACTION_CANDIDATES, "{goal}");
    }
    assert!(
        missed.is_empty(),
        "the first group is not the page's with the control the goal names in it:\n{}",
        missed.join("\n")
    );
}

/// A window that is not a browser is cut by the look's order however the
/// look flags its controls, and so is a stopped walk: only a goal walk over
/// a browser offers the page first.
#[test]
fn a_window_that_is_no_browser_and_a_stopped_walk_keep_the_looks_order() {
    let (items, _, _) = a_browser_window();
    // Not a browser: the same flags move nothing, and a goal that names no
    // control is cut by the look's order as ever.
    let elsewhere = ActionLook {
        at: Where::Desk {
            app: "카카오톡",
            window: "채팅",
        },
        ..a_goal_of("결제 진행하기", &items)
    };
    assert_eq!(
        ask(&elsewhere).expect("asks").marks(),
        (1..=MAX_ACTION_CANDIDATES).collect::<Vec<_>>()
    );
    let in_order = ask_by(&elsewhere, &Beside::default(), Pick::ByGoal).expect("asks");
    let unflagged: Vec<Value> = items
        .iter()
        .cloned()
        .map(|mut item| {
            item.as_object_mut().expect("an item").remove(IN_PAGE_KEY);
            item
        })
        .collect();
    let plain = ActionLook {
        items: &unflagged,
        ..elsewhere
    };
    assert_eq!(
        ask(&elsewhere).expect("asks").marks(),
        ask(&plain).expect("asks").marks()
    );
    assert_eq!(ask(&elsewhere), Some(in_order));

    // A stopped walk is not a goal walk: its goal is a flow's name.
    let stopped = ActionLook {
        at: Where::Desk {
            app: "Google Chrome",
            window: "Marketplace home - Google Chrome",
        },
        ..a_look(&items, &[])
    };
    assert_eq!(
        ask(&stopped).expect("asks").marks(),
        ask(&ActionLook {
            items: &unflagged,
            ..stopped
        })
        .expect("asks")
        .marks()
    );
}

/// One case of the regression set (`fixtures/screen-action/README.md`).
struct Case {
    name: String,
    goal: String,
    items: Vec<Value>,
    fields: Vec<Value>,
    expected: Vec<usize>,
}

/// Every case file directly under `dir`, by name.
fn cases_in(dir: &std::path::Path) -> Vec<Case> {
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .expect("the case directory reads")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let case: Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("reads"))
                .expect("a case is JSON");
            let list = |key: &str| case[key].as_array().cloned().unwrap_or_default();
            Case {
                name: path.file_stem().unwrap().to_string_lossy().into_owned(),
                goal: case["goal"].as_str().expect("a goal").to_string(),
                items: list("items"),
                fields: list("fields"),
                expected: list("expected")
                    .iter()
                    .filter_map(Value::as_u64)
                    .map(|mark| usize::try_from(mark).unwrap())
                    .collect(),
            }
        })
        .collect()
}

/// A case's answer under both cuts, asked the way a walk asks: whether an
/// expected number was offered, and where the best one stood before the cut
/// (the look's order) and after it (the goal's ranking), one-based.
fn judged(case: &Case) -> [(bool, usize); 2] {
    let beside = Beside {
        types: true,
        fields: &case.fields,
        ..Beside::default()
    };
    let look = a_goal_of(&case.goal, &case.items);
    let refs: Vec<&Value> = case.items.iter().collect();
    let (order, _) = ranked(&refs, &case.fields, &case.goal);
    let mark_at = |index: usize| case.items[index]["mark"].as_u64().unwrap() as usize;
    let best = |positions: &mut dyn Iterator<Item = usize>| {
        positions
            .enumerate()
            .find(|(_, index)| case.expected.contains(&mark_at(*index)))
            .map_or(usize::MAX, |(rank, _)| rank + 1)
    };
    [Pick::InOrder, Pick::ByGoal].map(|how| {
        let asked = ask_by(&look, &beside, how).expect("a case asks");
        let offered = asked
            .marks()
            .iter()
            .any(|mark| case.expected.contains(mark));
        let rank = match how {
            Pick::InOrder => best(&mut (0..case.items.len())),
            Pick::ByGoal => best(&mut order.iter().copied()),
        };
        (offered, rank)
    })
}

/// The regression set: every case's answer is offered under the goal's cut,
/// and the table beside it says where each stood under the look's order.
#[test]
fn the_regression_set_offers_every_answer() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/screen-action");
    let cases = cases_in(&dir);
    assert!(cases.len() >= 6, "the set holds its cases");
    let mut offered = [0usize; 2];
    for case in &cases {
        let [before, after] = judged(case);
        println!(
            "{:<20} seen {:>2}  before rank {:>2} offered {:<5}  after rank {:>2} offered {}",
            case.name,
            case.items.len(),
            before.1,
            before.0,
            after.1,
            after.0
        );
        offered[0] += usize::from(before.0);
        offered[1] += usize::from(after.0);
        assert!(after.0, "{}: the answer is offered", case.name);
    }
    println!(
        "offered: before {}/{n}, after {}/{n}",
        offered[0],
        offered[1],
        n = cases.len()
    );
}

/// The held-out cases (`fixtures/screen-action/held-out`): reported, never
/// held to — `cargo test -p zerocode-core held_out -- --ignored --nocapture`.
#[test]
#[ignore = "held-out cases are reported, not tested"]
fn held_out_cases_are_reported() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/screen-action/held-out");
    for case in cases_in(&dir) {
        let [before, after] = judged(&case);
        println!(
            "{:<20} seen {:>2}  before rank {:>2} offered {:<5}  after rank {:>2} offered {}",
            case.name,
            case.items.len(),
            before.1,
            before.0,
            after.1,
            after.0
        );
    }
}

/// The Return that sends an entry (t-197295) is a closed operation like
/// `type_text`: offered beside the presses only to a goal walk that says its
/// last step entered a verified value ([`Beside::submits`]), read as
/// [`Chosen::Submit`] at the confidence it was answered with, named by no
/// field of its own and never put to a second reader. Every other question —
/// a walk that entered nothing, a stopped walk — asks exactly what it asked
/// before, down to its instructions.
#[test]
fn submit_typed_is_offered_only_to_a_goal_walk_whose_last_step_entered_a_value() {
    let items = [item(1, "button", "검색"), textbox(2, "검색어")];
    let sending = Beside {
        submits: true,
        ..Beside::default()
    };
    // The entered field is spent: its number is among the tried.
    let asked = ask_with(&a_goal(&items, &[2]), &sending).expect("a screen with a control asks");
    assert_eq!(asked.options(), ["mark:1", SUBMIT, GIVE_UP, DONE]);
    assert!(
        asked.questions["action"]["criteria"][SUBMIT].is_string(),
        "the operation says what it means"
    );
    let instructions = asked.questions["action"]["instructions"]
        .as_str()
        .expect("the question's instructions");
    assert!(
        instructions.contains("`submit_typed`")
            && instructions.contains("never when the goal only"),
        "a goal that only fills a field must not read as one that sends it: {instructions}"
    );

    let sent = asked
        .read(&answered(&asked, SUBMIT, 0.8))
        .expect("an answer naming the offered Return");
    assert_eq!(sent.chosen, Chosen::Submit);
    assert!((sent.confidence - 0.8).abs() < 1e-9, "its own confidence");

    // A second reader answers one option and names no field: it never sends.
    assert_eq!(
        asked.choice_of(SUBMIT, 0.9),
        Err(ActionRefusal::Choice(ChoiceRefusal::UnknownOption))
    );
    assert!(!asked.press_options().iter().any(|option| option == SUBMIT));

    // A walk that was not told it entered a value asks what it always asked,
    // and an answer that names the Return anyway is refused whole.
    let plain = ask(&a_goal(&items, &[2])).expect("asks");
    assert_eq!(plain.options(), ["mark:1", GIVE_UP, DONE]);
    assert!(plain.questions["action"]["criteria"].get(SUBMIT).is_none());
    assert!(
        !plain.questions["action"]["instructions"]
            .as_str()
            .expect("instructions")
            .contains("submit_typed")
    );
    assert!(plain.read(&answered(&asked, SUBMIT, 0.9)).is_err());

    // A stopped walk clears a stop with presses; it has no entry to send.
    assert_eq!(
        ask_with(&a_look(&items, &[2]), &sending),
        ask(&a_look(&items, &[2]))
    );

    // A screen whose every control is spent still has the Return to ask about.
    let alone = ask_with(&a_goal(&[], &[]), &sending).expect("the Return alone is a question");
    assert_eq!(alone.options(), [SUBMIT, GIVE_UP, DONE]);
    assert!(alone.marks().is_empty());
    assert_eq!(
        alone.read(&answered(&alone, SUBMIT, 0.9)).unwrap().chosen,
        Chosen::Submit
    );
    assert!(ask(&a_goal(&[], &[])).is_none());
}

/// What a line of `pressed` says of a Return, so the next question reads a
/// submitted entry apart from a filled one — and, like an entry, never the
/// text that was entered.
#[test]
fn a_submitted_entry_is_told_apart_from_a_filled_one() {
    let legend = "검색어 (text field)";
    assert_eq!(typed_line(legend), "type_text 검색어 (text field)");
    assert_eq!(submitted_line(legend), "submit_typed 검색어 (text field)");
    assert_ne!(typed_line(legend), submitted_line(legend));
}

/// The settings editor lists every word the action head can offer, the Return
/// among them, so a registered decision's wording covers it.
#[test]
fn the_editor_lists_the_return_among_the_actions_it_can_offer() {
    let definitions = question_definitions();
    let action = definitions
        .iter()
        .find(|definition| definition.id == QUESTION)
        .expect("the action question");
    let listed = serde_json::to_value(action).expect("a definition serialises");
    assert!(
        listed.to_string().contains(SUBMIT),
        "the editor's action question lists `{SUBMIT}`: {listed}"
    );
}

// ---- A field that already holds the focus (t-198057) ----
//
// A press on a plain text field that holds the keyboard focus and nothing
// else does nothing: the focus is where the press would put it. The question
// offers such a field through `type_text` alone, and everything else it
// offered, it offers as before.

/// A plain text field as a desktop look reads it, with whether it held the
/// keyboard focus in that same look, and what it held.
fn focus_field(mark: usize, focused: bool, value: &str) -> Value {
    let mut field = field(mark, "text", false);
    field[snapshot::FIELD_FOCUSED_KEY] = json!(focused);
    field[snapshot::FIELD_VALUE_KEY] = json!(value);
    field
}

/// The question a goal walk on the desktop asks of `items`, able to type into
/// `fields`.
fn asking_with(items: &[Value], fields: &[Value]) -> ActionAsk {
    let beside = Beside {
        types: true,
        fields,
        ..Beside::default()
    };
    ask_with(&a_goal(items, &[]), &beside).expect("a screen with controls asks")
}

#[test]
fn a_focused_empty_field_is_offered_through_type_text_and_never_for_a_press() {
    let items = [
        item(1, "button", "Search"),
        textbox(2, "Destination"),
        item(3, "link", "Recent search"),
    ];
    let asked = asking_with(&items, &[focus_field(2, true, "")]);

    // The press that does nothing is an option of no reader: not of the
    // action head, not of the options an answer is judged against, not of the
    // press options a second reader chooses among.
    assert_eq!(
        asked.options(),
        ["mark:1", "mark:3", TYPE_TEXT, GIVE_UP, DONE]
    );
    assert_eq!(asked.press_options(), ["mark:1", "mark:3", GIVE_UP, DONE]);
    let criteria = asked.questions["action"]["criteria"]
        .as_object()
        .expect("criteria is an object");
    assert!(!criteria.contains_key("mark:2"));
    assert!(criteria.contains_key("mark:1") && criteria.contains_key("mark:3"));

    // The field stays what it was: a candidate the question describes, and
    // the field an entry goes into.
    assert_eq!(asked.marks(), [1, 2, 3]);
    assert_eq!(asked.typing(), [2]);
    assert_eq!(asked.seen(), 3);
    assert_eq!(asked.next_candidate_offset(), None);
    let candidates = asked.state["candidates"].as_array().expect("candidates");
    assert_eq!(candidates.len(), 3);
    let line = candidates[1].as_str().expect("a line");
    assert!(line.contains("Destination"), "{line}");
    // With one field there is no head to ask which, so the entry's own words
    // name the field the way its candidate line does.
    assert!(asked.questions.get("type_target").is_none());
    let means = criteria[TYPE_TEXT]
        .as_str()
        .expect("the entry says what it means");
    assert!(means.contains(line), "{means}");

    // An answer that names the press is refused whole as an unknown option,
    // by the first reader and by the second.
    assert_eq!(
        asked.read_all(&answered(&asked, "mark:2", 0.9)),
        Err(ActionRefusal::Choice(ChoiceRefusal::UnknownOption))
    );
    assert_eq!(
        asked.choice_of("mark:2", 0.9),
        Err(ActionRefusal::Choice(ChoiceRefusal::UnknownOption))
    );
    // The entry is still the field's.
    let typed = asked
        .read_all(&answered(&asked, TYPE_TEXT, 0.9))
        .expect("a whole answer");
    assert_eq!(typed.choice.chosen, Chosen::Type(2));
    assert!(typed.typed.is_none(), "one field is no head to ask");
}

#[test]
fn with_two_fields_only_the_focused_empty_ones_press_is_withheld() {
    let items = [
        item(1, "button", "Search"),
        textbox(2, "Destination"),
        textbox(3, "Notes"),
    ];
    let asked = asking_with(
        &items,
        &[focus_field(2, true, ""), focus_field(3, false, "")],
    );
    assert_eq!(
        asked.options(),
        ["mark:1", "mark:3", TYPE_TEXT, GIVE_UP, DONE]
    );
    assert_eq!(asked.press_options(), ["mark:1", "mark:3", GIVE_UP, DONE]);
    assert_eq!(asked.marks(), [1, 2, 3]);
    assert_eq!(asked.typing(), [2, 3]);

    // The field head lists both, each by the line its candidate is told by.
    let candidates = asked.state["candidates"].as_array().expect("candidates");
    let targets = asked.questions["type_target"]["criteria"]
        .as_object()
        .expect("two fields are asked in a head of their own");
    assert_eq!(targets.len(), 2);
    assert_eq!(targets["mark:2"], candidates[1]);
    assert_eq!(targets["mark:3"], candidates[2]);
    // The field head names the fields, so the entry's own words name none:
    // they are what the same look says with no field focused.
    let plain = asking_with(
        &items,
        &[focus_field(2, false, ""), focus_field(3, false, "")],
    );
    assert_eq!(
        asked.questions["action"]["criteria"][TYPE_TEXT],
        plain.questions["action"]["criteria"][TYPE_TEXT]
    );
    // The entry into the withheld field is an answer like any other.
    let typed = asked
        .read_all(&answered_heads(
            &asked,
            &[("action", TYPE_TEXT), ("type_target", "mark:2")],
        ))
        .expect("a whole answer");
    assert_eq!(typed.choice.chosen, Chosen::Type(2));
    assert_eq!(
        asked.read_all(&answered(&asked, "mark:2", 0.9)),
        Err(ActionRefusal::Choice(ChoiceRefusal::UnknownOption))
    );
}

/// The press is withheld from one kind of field alone: an editable plain text
/// field the walk may type into, that the same look says holds the focus,
/// with nothing in it. Anything else the look says, or does not say, keeps it.
#[test]
fn the_press_is_kept_unless_the_field_is_a_focused_empty_one_the_walk_may_type_into() {
    let items = [item(1, "button", "Search"), textbox(2, "Destination")];
    let offers_the_press = |fields: &[Value], types: bool| {
        let beside = Beside {
            types,
            fields,
            ..Beside::default()
        };
        let asked = ask_with(&a_goal(&items, &[]), &beside).expect("asks");
        let offered = asked.options().iter().any(|option| option == "mark:2");
        assert_eq!(
            offered,
            asked
                .press_options()
                .iter()
                .any(|option| option == "mark:2")
        );
        offered
    };
    let unsaid = |key: &str| {
        let mut said = focus_field(2, true, "");
        said.as_object_mut().expect("a field").remove(key);
        said
    };
    let said = |key: &str, value: Value| {
        let mut said = focus_field(2, true, "");
        said[key] = value;
        said
    };

    assert!(!offers_the_press(&[focus_field(2, true, "")], true));

    // The look does not say the field holds the focus: it does not.
    assert!(offers_the_press(&[focus_field(2, false, "")], true));
    assert!(offers_the_press(
        &[unsaid(snapshot::FIELD_FOCUSED_KEY)],
        true
    ));
    assert!(offers_the_press(
        &[said(snapshot::FIELD_FOCUSED_KEY, json!("true"))],
        true
    ));
    assert!(offers_the_press(
        &[said(snapshot::FIELD_FOCUSED_KEY, json!(1))],
        true
    ));
    // It holds text, or does not say what it holds.
    assert!(offers_the_press(&[focus_field(2, true, "acme")], true));
    assert!(offers_the_press(&[focus_field(2, true, " ")], true));
    assert!(offers_the_press(&[unsaid(snapshot::FIELD_VALUE_KEY)], true));
    assert!(offers_the_press(
        &[said(snapshot::FIELD_VALUE_KEY, Value::Null)],
        true
    ));
    // It is a secret, or not a plain text kind: no entry goes into it.
    assert!(offers_the_press(
        &[said(snapshot::FIELD_SECRET_KEY, json!(true))],
        true
    ));
    assert!(offers_the_press(
        &[unsaid(snapshot::FIELD_SECRET_KEY)],
        true
    ));
    assert!(offers_the_press(
        &[said(snapshot::FIELD_KIND_KEY, json!("select"))],
        true
    ));
    // The look read no field at all — a read-only picker, a control the
    // helper gives no plain input of — however the focus stands.
    assert!(offers_the_press(&[], true));
    assert!(offers_the_press(&[focus_field(3, true, "")], true));
    // Every entry that names the number must say it.
    assert!(offers_the_press(
        &[focus_field(2, true, ""), focus_field(2, false, "")],
        true
    ));

    // The walk may not type — no writer and no text, a phone — so no entry
    // is offered and the press is the only way in.
    assert!(offers_the_press(&[focus_field(2, true, "")], false));
    let stuck = asking_with(&items, &[focus_field(2, true, "")]);
    assert!(stuck.options().iter().any(|option| option == TYPE_TEXT));
    let beside = Beside {
        types: false,
        fields: &[focus_field(2, true, "")],
        ..Beside::default()
    };
    let cannot = ask_with(&a_goal(&items, &[]), &beside).expect("asks");
    assert!(!cannot.options().iter().any(|option| option == TYPE_TEXT));
    assert!(cannot.typing().is_empty());

    // A field this walk spent on this screen is not offered at all, and one
    // the walk entered into is no longer one of the look's fields to type
    // into: the press is the walk's again.
    let spent = ask_with(
        &a_goal(&items, &[2]),
        &Beside {
            types: true,
            fields: &[focus_field(2, true, "")],
            ..Beside::default()
        },
    )
    .expect("asks");
    assert!(!spent.options().iter().any(|option| option == "mark:2"));
    assert!(spent.typing().is_empty());

    // A walk with no goal types nothing, so it asks what it always asked.
    let beside = Beside {
        types: true,
        fields: &[focus_field(2, true, "")],
        ..Beside::default()
    };
    let stopped = ask_with(&a_look(&items, &[]), &beside).expect("asks");
    assert_eq!(Some(stopped), ask(&a_look(&items, &[])));

    // A look that says no field is focused asks exactly what a look that
    // never said so asks, to the byte.
    let without: Vec<Value> = {
        let mut field = focus_field(2, false, "");
        field
            .as_object_mut()
            .expect("a field")
            .remove(snapshot::FIELD_FOCUSED_KEY);
        vec![field]
    };
    assert_eq!(
        asking_with(&items, &[focus_field(2, false, "")]),
        asking_with(&items, &without)
    );
}

/// What the cut, the paging and the counts say does not depend on the press
/// that is withheld: the field is as much a candidate as it was.
#[test]
fn withholding_the_press_leaves_the_candidates_the_paging_and_the_counts_alone() {
    let mut items: Vec<Value> = (1..=MAX_ACTION_CANDIDATES + 3)
        .map(|mark| item(mark, "button", "Item"))
        .collect();
    items[1] = textbox(2, "Destination");
    let held = asking_with(&items, &[focus_field(2, true, "")]);
    let plain = asking_with(&items, &[focus_field(2, false, "")]);

    assert_eq!(held.marks(), plain.marks());
    assert_eq!(held.marks().len(), MAX_ACTION_CANDIDATES);
    assert_eq!(held.seen(), plain.seen());
    assert_eq!(held.seen(), MAX_ACTION_CANDIDATES + 3);
    assert_eq!(held.next_candidate_offset(), plain.next_candidate_offset());
    assert_eq!(held.next_candidate_offset(), Some(MAX_ACTION_CANDIDATES));
    assert_eq!(held.state, plain.state, "the candidates and their window");
    assert_eq!(held.signal(), plain.signal());
    // Of the options, the field's press is the one that is gone.
    let mut kept = plain.options();
    kept.retain(|option| option != "mark:2");
    assert_eq!(held.options(), kept);

    // The next group is read from the same offset and is the same group.
    let page = |fields: &[Value]| {
        ask_from(
            &a_goal(&items, &[]),
            &Beside {
                types: true,
                fields,
                ..Beside::default()
            },
            MAX_ACTION_CANDIDATES,
        )
        .expect("a second group")
    };
    assert_eq!(
        page(&[focus_field(2, true, "")]),
        page(&[focus_field(2, false, "")]),
        "a group that does not hold the field is asked as it was"
    );
}
