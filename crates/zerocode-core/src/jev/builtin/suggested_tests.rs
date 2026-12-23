use super::*;
use crate::jev::{
    AGENT_TOOL, BROWSER, CLAIM, COMMAND_GUARD, CUSTOM_DECISIONS, DESKTOP, EMULATOR, FILE_PICK,
    JEV_USES, PLACEMENT, PROJECT_RULES, ROUTING, project_rules,
};
use serde_json::json;

fn owned(id: &str) -> Vec<QuestionDefinition> {
    default_questions(id).unwrap_or_else(|| panic!("{id} has core definitions"))
}

fn offered(id: &str) -> Suggestion {
    Suggestion::of(id, &owned(id)).unwrap_or_else(|| panic!("{id} offers no suggestion"))
}

fn text(value: &Value) -> &str {
    value.as_str().expect("text wording")
}

fn draft(suggestion: &Suggestion) -> Decision {
    Decision {
        name: Some("내 판단".into()),
        question: suggestion.question.clone(),
        criteria: suggestion.criteria.clone(),
        questions: suggestion
            .questions
            .iter()
            .map(|row| (row.id.clone(), row.question.clone()))
            .collect(),
        ..Decision::default()
    }
}

/// A request body in the owner's shape, a wildcard id standing for item 7.
fn request(fields: &[QuestionDefinition]) -> Value {
    let questions: serde_json::Map<String, Value> = fields
        .iter()
        .map(|field| {
            let id = field.id.replace('*', "7");
            let body = json!({"type": field.question.kind.key(),
                "instructions": field.question.instructions, "criteria": field.question.criteria});
            (id, body)
        })
        .collect();
    json!({"state": {}, "questions": questions})
}

#[test]
fn every_core_owned_registerable_event_offers_framed_owner_wording() {
    let mut events = 0;
    for seat in &JEV_USES {
        let Some(fields) = default_questions(seat.id) else {
            continue;
        };
        if !registerable(seat.id) {
            assert_eq!(Suggestion::of(seat.id, &fields), None, "{}", seat.id);
            continue;
        }
        events += 1;
        let suggestion = Suggestion::of(seat.id, &fields)
            .unwrap_or_else(|| panic!("{} offers no suggestion", seat.id));
        assert!(suggestion.fits(seat.id, &fields), "{}", seat.id);
        assert!(validate_registration(seat.id, &draft(&suggestion), &fields).is_ok());
        if fields.is_empty() {
            assert!(suggestion.questions.is_empty(), "{}", seat.id);
            assert!(
                suggestion
                    .question
                    .as_deref()
                    .is_some_and(|q| q.starts_with("Event: "))
            );
            continue;
        }
        for (field, words) in fields.iter().zip(&suggestion.questions) {
            assert_eq!(words.id, field.id);
            let asks = text(&words.question.instructions);
            assert!(asks.starts_with("Event: "), "{}/{}", seat.id, field.id);
            if !field.question.contextual || !asks.contains("`item_context`") {
                assert!(
                    asks.contains(text(&field.question.instructions)),
                    "{}/{}",
                    seat.id,
                    field.id
                );
            }
            if let (Some(shipped), Some(said)) = (
                field.question.criteria.as_object(),
                words.question.criteria.as_object(),
            ) {
                assert_eq!(
                    said.keys().collect::<Vec<_>>(),
                    shipped.keys().collect::<Vec<_>>()
                );
                for (key, means) in shipped {
                    assert!(
                        text(&said[key]).starts_with(text(means)),
                        "{}/{}/{key}",
                        seat.id,
                        field.id
                    );
                }
            }
        }
    }
    // 20 of the 26 registerable events have core-owned definitions; zo's CLI owns the rest.
    assert_eq!(events, 20);
    assert_eq!(Suggestion::of(CUSTOM_DECISIONS.id, &[]), None);
}

#[test]
fn browser_desktop_and_phone_differ_in_what_each_answer_means() {
    let surfaces = [BROWSER.id, DESKTOP.id, EMULATOR.id].map(offered);
    let shipped = owned(BROWSER.id);
    let answer = |suggestion: &Suggestion, question: &str, key: &str| -> String {
        let row = suggestion
            .questions
            .iter()
            .find(|row| row.id == question)
            .unwrap();
        text(&row.question.criteria[key]).to_string()
    };
    for (question, key) in [
        ("walled", "true"),
        ("walled", "false"),
        ("instructed", "true"),
        ("action", "give_up"),
        ("action", "done"),
    ] {
        let owner = text(
            &shipped
                .iter()
                .find(|row| row.id == question)
                .unwrap()
                .question
                .criteria[key],
        )
        .to_string();
        let said: Vec<String> = surfaces
            .iter()
            .map(|one| answer(one, question, key))
            .collect();
        for words in &said {
            assert!(
                words.starts_with(&owner) && words.len() > owner.len() + 40,
                "{question}/{key}: {words}"
            );
        }
        assert!(
            said[0] != said[1] && said[1] != said[2] && said[0] != said[2],
            "{question}/{key}"
        );
    }
    let asks: Vec<&str> = surfaces
        .iter()
        .map(|one| text(&one.questions[0].question.instructions))
        .collect();
    assert!(
        asks[0].contains("browser") && asks[1].contains("desktop") && asks[2].contains("phone")
    );
}

#[test]
fn a_repeated_question_never_asks_every_item_about_the_sample_item() {
    for id in [CLAIM.id, FILE_PICK.id] {
        let fields = owned(id);
        let shipped = Suggestion {
            questions: fields.clone(),
            ..Suggestion::default()
        };
        // The shipped wording names one item (`{claim}`, `{file}`).
        assert!(!shipped.fits(id, &fields), "{id}");
        let suggestion = offered(id);
        for (field, words) in fields.iter().zip(&suggestion.questions) {
            assert_eq!(
                (&words.id, words.question.contextual),
                (&field.id, field.question.contextual)
            );
            if field.question.contextual {
                assert!(
                    text(&words.question.instructions).contains("`item_context`"),
                    "{id}"
                );
            }
        }
    }
}

#[test]
fn a_suggestion_that_no_longer_fits_its_event_is_not_offered() {
    let fields = owned(COMMAND_GUARD.id);
    let good = offered(COMMAND_GUARD.id);
    let secret = ["unit", "fixture", "placeholder"].join("-");
    let broken: [fn(&mut Suggestion, &str); 9] = [
        |one, _| {
            one.questions.pop();
        },
        |one, _| {
            let extra = one.questions[0].clone();
            one.questions.push(extra);
        },
        |one, _| one.questions[0].question.kind = QuestionKind::Choice,
        |one, _| one.questions[0].question.criteria["true"] = json!("  "),
        |one, _| {
            one.questions[0]
                .question
                .criteria
                .as_object_mut()
                .unwrap()
                .remove("false");
        },
        |one, _| one.questions[0].question.contextual = true,
        |one, _| one.questions[0].question.instructions = json!(""),
        |one, _| one.question = Some("A common question beside typed ones".into()),
        |one, secret| {
            one.questions[0].question.criteria["true"] =
                json!(format!("Authorization: Bearer {secret}"));
        },
    ];
    for (at, change) in broken.iter().enumerate() {
        let mut one = good.clone();
        change(&mut one, &secret);
        assert!(!one.fits(COMMAND_GUARD.id, &fields), "change {at}");
    }
    let choice = owned(PLACEMENT.id);
    let mut extra = offered(PLACEMENT.id);
    extra.questions[0].question.criteria["elsewhere"] = json!("An option the event never offers.");
    assert!(!extra.fits(PLACEMENT.id, &choice));
    let mut fewer = offered(PLACEMENT.id);
    fewer.questions[0]
        .question
        .criteria
        .as_object_mut()
        .unwrap()
        .remove("tab");
    assert!(!fewer.fits(PLACEMENT.id, &choice));
    let levels = vec![QuestionDefinition::score(
        "risk",
        "How much harm if done wrong?",
        &["Low", "High", "Critical"],
    )];
    let mut scale = Suggestion::of(ROUTING.id, &levels).expect("a scale fits");
    scale.questions[0]
        .question
        .criteria
        .as_array_mut()
        .unwrap()
        .pop();
    assert!(!scale.fits(ROUTING.id, &levels));
    // A dynamic event takes its options from the caller: no typed questions, a nonblank question.
    let mut common = offered(AGENT_TOOL.id);
    assert!(common.fits(AGENT_TOOL.id, &[]));
    common.questions = fields.clone();
    assert!(!common.fits(AGENT_TOOL.id, &[]));
    let mut blank = offered(AGENT_TOOL.id);
    blank.question = Some(" ".into());
    assert!(!blank.fits(AGENT_TOOL.id, &[]));
    // An unregisterable event and a shape it does not have are refused whole.
    assert!(!good.fits(CUSTOM_DECISIONS.id, &fields));
    assert!(!good.fits(AGENT_TOOL.id, &[]));
    assert_eq!(Suggestion::of("unknown-feature", &fields), None);
}

#[test]
fn structured_owner_values_keep_their_json_shape_and_order() {
    let intent = QuestionDefinition::new(
        "intent",
        QuestionKind::Choice,
        "What does the request mainly ask?",
        json!({"debugging": {"what": "Fix a failure.", "examples": ["A failing build"]},
            "implementation": {"what": "Build something new."}}),
    );
    let mut brief = QuestionDefinition::noul("brief", "", "Yes", "No");
    brief.question.instructions = json!({"task": "Read the brief", "scope": ["title", "spec"]});
    let risk = QuestionDefinition::score(
        "risk",
        "How much harm if done wrong?",
        &["Low", "Medium", "High", "Critical"],
    );
    let fields = vec![intent, brief, risk];
    let suggestion = Suggestion::of(ROUTING.id, &fields).expect("a mixed shape still fits");
    let [intent, brief, risk] = &suggestion.questions[..] else {
        panic!("three questions");
    };
    assert_eq!(intent.question.criteria, fields[0].question.criteria);
    assert!(text(&intent.question.instructions).starts_with("Event: "));
    assert_eq!(brief.question.instructions, fields[1].question.instructions);
    assert!(text(&risk.question.instructions).ends_with("it grants no permission."));
    assert_eq!(
        risk.question.criteria,
        json!(["Low", "Medium", "High", "Critical"])
    );
}

#[test]
fn filled_suggestions_round_trip_through_storage_and_reach_the_request() {
    for seat in JEV_USES.iter().filter(|seat| registerable(seat.id)) {
        let Some(fields) = default_questions(seat.id) else {
            continue;
        };
        let suggestion = offered(seat.id);
        let saved = draft(&suggestion);
        let root = json!({"smart": {(SETTING): {(seat.id): storage_value(&saved).unwrap()}}});
        assert_eq!(in_root(&root, seat.id), Some(saved.clone()), "{}", seat.id);
        assert!(validate(seat.id, &saved).is_ok(), "{}", seat.id);
        if fields.is_empty() {
            let mut body = json!({"state": {}, "questions": {"r1": {"type": "choice",
                "instructions": "Evaluate rule r1.", "criteria": {"followed": "Followed.", "violated": "Violated."}}}});
            apply(&saved, &mut body).unwrap();
            assert_eq!(
                body["state"][DECISION_STATE_KEY]["question"],
                json!(suggestion.question)
            );
            assert_eq!(
                body["state"][DECISION_STATE_KEY]["criteria"],
                json!(suggestion.criteria)
            );
            assert!(text(&body["questions"]["r1"]["instructions"]).contains("Evaluate rule r1."));
            continue;
        }
        let mut body = request(&fields);
        apply(&saved, &mut body).unwrap_or_else(|error| panic!("{}: {error}", seat.id));
        for (field, words) in fields.iter().zip(&suggestion.questions) {
            let sent = &body["questions"][field.id.replace('*', "7")];
            assert_eq!(sent["type"], field.question.kind.key());
            if field.question.contextual {
                assert_eq!(
                    sent["instructions"]["instructions"],
                    words.question.instructions
                );
                assert_eq!(
                    sent["instructions"]["item_context"],
                    field.question.instructions
                );
            } else {
                assert_eq!(
                    sent["instructions"], words.question.instructions,
                    "{}",
                    seat.id
                );
            }
        }
    }
}

#[test]
fn project_rules_suggest_the_owner_verdicts_and_evidence_sentence() {
    let suggestion = offered(PROJECT_RULES.id);
    let question = suggestion.question.as_deref().unwrap();
    assert!(question.contains(project_rules::EVIDENCE_RULES));
    assert!(question.chars().count() <= LEGACY_QUESTION_MAX);
    let criteria = suggestion.criteria.as_deref().unwrap();
    for (verdict, means) in project_rules::CRITERIA {
        assert!(
            criteria.contains(&format!("{verdict}: {means}")),
            "{verdict}"
        );
    }
    assert_ne!(Some(question), offered(AGENT_TOOL.id).question.as_deref());
}
