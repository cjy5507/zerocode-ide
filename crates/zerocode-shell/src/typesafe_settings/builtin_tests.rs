use super::*;
use zerocode_core::jev::{PLACEMENT, builtin};

fn document(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

#[test]
fn the_command_guard_editor_reads_two_typed_questions_and_their_options() {
    use zerocode_core::jev::{COMMAND_GUARD, questions};
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("settings.json");
    let questions = builtin::default_questions(COMMAND_GUARD.id).unwrap();
    let editor = builtin_decision_editor(&path, COMMAND_GUARD.id, questions, None).unwrap();
    let value = serde_json::to_value(editor).unwrap();
    let definitions = value["questions"]
        .as_array()
        .expect("typed questions, not a flattened fingerprint");
    assert_eq!(definitions.len(), 2);
    for [id, ..] in questions::COMMAND_GUARD_QUESTIONS {
        let question = definitions
            .iter()
            .find(|row| row["id"] == id)
            .expect("each named question");
        assert_eq!(question["type"], "noul");
        assert_eq!(question["instructions"], "");
        assert_eq!(question["criteria"]["true"], "");
        assert_eq!(question["criteria"]["false"], "");
    }
}

#[test]
fn builtin_edits_survive_settings_reloads_and_a_delete_is_final() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("settings.json");
    std::fs::write(&path, r#"{"theme":"dark"}"#).unwrap();
    set_enabled(&path, true, false).unwrap();
    let draft = builtin::Decision {
        name: Some("My placement decision".into()),
        question: Some("Which placement helps this task?".into()),
        criteria: Some("Keep related work together.".into()),
        mode: Some(JevMode::Auto.key().into()),
        ..builtin::Decision::default()
    };
    update_builtin_decision(
        &path,
        PLACEMENT.id,
        "save",
        &builtin::Decision::default(),
        Some(draft),
    )
    .unwrap();
    let saved = builtin::in_root(&document(&path), PLACEMENT.id).unwrap();
    assert_eq!(saved.mode.as_deref(), Some(JevMode::Shadow.key()));
    assert_eq!(
        document(&path)["smart"][PLACEMENT.setting],
        JevMode::Off.key()
    );
    assert_eq!(
        saved.question.as_deref(),
        Some("Which placement helps this task?")
    );
    update_builtin_decision(&path, PLACEMENT.id, "delete", &saved, None).unwrap();
    let deleted = builtin::in_root(&document(&path), PLACEMENT.id).unwrap();
    assert!(deleted.deleted);
    set_enabled(&path, false, false).unwrap();
    set_enabled(&path, true, false).unwrap();
    assert_eq!(PLACEMENT.mode_in(&document(&path)), JevMode::Off);
    assert_eq!(
        document(&path)["smart"][PLACEMENT.setting],
        JevMode::Off.key()
    );
    assert!(
        builtin::in_root(&document(&path), PLACEMENT.id)
            .unwrap()
            .deleted,
        "turning every feature on again leaves a deleted decision deleted"
    );
    // No road leads back: restore is no action at all, and save and reset
    // would each write the decision back (save clears the mark, reset removes
    // the whole entry), so each is refused and the file stays as it was.
    let before = std::fs::read(&path).unwrap();
    let wording = builtin::Decision {
        name: Some("Back again".into()),
        ..builtin::Decision::default()
    };
    assert_eq!(
        update_builtin_decision(&path, PLACEMENT.id, "restore", &deleted, None),
        Err("builtin_decision_action".into())
    );
    for action in ["save", "reset"] {
        assert_eq!(
            update_builtin_decision(&path, PLACEMENT.id, action, &deleted, Some(wording.clone())),
            Err("builtin_decision_deleted".into()),
            "{action} on a deleted decision"
        );
    }
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(
        builtin::in_root(&document(&path), PLACEMENT.id)
            .unwrap()
            .deleted
    );
    assert_eq!(PLACEMENT.mode_in(&document(&path)), JevMode::Off);
    assert_eq!(document(&path)["theme"], "dark");
}

#[test]
fn a_stale_builtin_editor_cannot_overwrite_another_windows_choice() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("settings.json");
    let blank = builtin::Decision::default();
    let changed = builtin::Decision {
        name: Some("Another window".into()),
        ..blank.clone()
    };
    update_builtin_decision(&path, PLACEMENT.id, "save", &blank, Some(changed)).unwrap();
    let before = std::fs::read(&path).unwrap();
    for action in ["save", "delete", "reset"] {
        assert_eq!(
            update_builtin_decision(&path, PLACEMENT.id, action, &blank, Some(blank.clone())),
            Err("builtin_decision_changed".into())
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}

#[test]
fn invalid_wording_writes_nothing_and_the_editor_offers_empty_fields() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("settings.json");
    std::fs::write(&path, "{\"theme\":\"light\"}\n").unwrap();
    let before = std::fs::read(&path).unwrap();
    let too_long = builtin::Decision {
        question: Some("x".repeat(builtin::QUESTION_MAX + 1)),
        ..builtin::Decision::default()
    };
    assert_eq!(
        update_builtin_decision(
            &path,
            PLACEMENT.id,
            "save",
            &builtin::Decision::default(),
            Some(too_long)
        ),
        Err("builtin_decision_question".into())
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let questions = builtin::default_questions(PLACEMENT.id).unwrap();
    let editor = builtin_decision_editor(&path, PLACEMENT.id, questions.clone(), None).unwrap();
    assert!(!editor.registered);
    assert_eq!(editor.questions.len(), questions.len());
    assert!(
        editor
            .questions
            .iter()
            .all(|q| q.question.instructions == "")
    );
    assert_eq!(editor.legacy_question_max, builtin::LEGACY_QUESTION_MAX);
    assert_eq!(editor.question_max, builtin::QUESTION_MAX);
    assert!(editor.saved.is_empty());
}

#[test]
fn typed_questions_survive_save_and_reject_reset_and_restore() {
    use zerocode_core::jev::COMMAND_GUARD;
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("settings.json");
    let blank = builtin::Decision::default();
    let mut draft = blank.clone();
    let mut question = builtin::default_questions(COMMAND_GUARD.id)
        .unwrap()
        .remove(0);
    question.question.criteria["true"] =
        serde_json::json!({"what": "The original cannot be recovered."});
    draft
        .questions
        .insert(question.id.clone(), question.question);
    draft.mode = Some("auto".into());
    update_builtin_decision(&path, COMMAND_GUARD.id, "save", &blank, Some(draft.clone())).unwrap();
    let saved = builtin::in_root(&document(&path), COMMAND_GUARD.id).unwrap();
    assert_eq!(saved.mode.as_deref(), Some("shadow"));
    assert_eq!(document(&path)["smart"][COMMAND_GUARD.setting], "off");
    assert!(saved.rubric(COMMAND_GUARD.rubric_version).is_some());
    let before = std::fs::read(&path).unwrap();
    let mut invalid = saved.clone();
    invalid.questions.get_mut(&question.id).unwrap().kind = builtin::QuestionKind::Choice;
    assert!(
        update_builtin_decision(&path, COMMAND_GUARD.id, "save", &saved, Some(invalid)).is_err()
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(update_builtin_decision(&path, COMMAND_GUARD.id, "reset", &saved, None).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    update_builtin_decision(&path, COMMAND_GUARD.id, "delete", &saved, None).unwrap();
    let deleted = builtin::in_root(&document(&path), COMMAND_GUARD.id).unwrap();
    assert!(deleted.deleted);
    let before = std::fs::read(&path).unwrap();
    assert_eq!(
        update_builtin_decision(&path, COMMAND_GUARD.id, "restore", &deleted, None),
        Err("builtin_decision_action".into())
    );
    assert_eq!(
        update_builtin_decision(&path, COMMAND_GUARD.id, "reset", &deleted, None),
        Err("builtin_decision_deleted".into())
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

const EDITED_NAME: &str = "My placement decision";
const EDITED_QUESTION: &str = "Which placement helps this task?";
const EDITED_CRITERIA: &str = "Keep related work together.";

/// A delete is the end of the wording too: what the person wrote does not stay
/// in the settings file, and the editor's definition door does not hand it
/// back. The mark and the feature's `off` stay.
#[test]
fn a_deleted_builtin_decision_keeps_none_of_the_wording_the_person_wrote() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("settings.json");
    std::fs::write(&path, r#"{"theme":"dark"}"#).unwrap();
    set_enabled(&path, true, false).unwrap();
    let draft = builtin::Decision {
        name: Some(EDITED_NAME.into()),
        question: Some(EDITED_QUESTION.into()),
        criteria: Some(EDITED_CRITERIA.into()),
        ..builtin::Decision::default()
    };
    update_builtin_decision(
        &path,
        PLACEMENT.id,
        "save",
        &builtin::Decision::default(),
        Some(draft),
    )
    .unwrap();
    let saved = builtin::in_root(&document(&path), PLACEMENT.id).unwrap();
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains(EDITED_NAME)
    );
    update_builtin_decision(&path, PLACEMENT.id, "delete", &saved, None).unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    for text in [EDITED_NAME, EDITED_QUESTION, EDITED_CRITERIA] {
        assert!(
            !raw.contains(text),
            "the settings file still holds {text:?}"
        );
    }
    let deleted = builtin::in_root(&document(&path), PLACEMENT.id).unwrap();
    assert_eq!(
        deleted,
        builtin::Decision {
            deleted: true,
            mode: deleted.mode.clone(),
            ..builtin::Decision::default()
        },
        "only the mark (and the mode word) is kept"
    );
    assert_eq!(
        document(&path)["smart"][PLACEMENT.setting],
        JevMode::Off.key()
    );
    let editor = builtin_decision_editor(&path, PLACEMENT.id, Vec::new(), None).unwrap();
    assert!(editor.saved.deleted);
    assert_eq!(
        (
            editor.saved.name,
            editor.saved.question,
            editor.saved.criteria
        ),
        (None, None, None),
        "the definition door hands back no wording"
    );
}

/// A shipped question that changed since the person saved their edit makes the
/// stored edit fail core's check; a delete of that decision still goes
/// through, since it keeps none of the stored edit.
#[test]
fn a_delete_goes_through_when_the_stored_questions_no_longer_fit_the_shipped_ones() {
    use zerocode_core::jev::COMMAND_GUARD;
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("settings.json");
    let blank = builtin::Decision::default();
    let mut draft = blank.clone();
    let mut question = builtin::default_questions(COMMAND_GUARD.id)
        .unwrap()
        .remove(0);
    question.question.criteria["true"] = serde_json::json!({"what": "The edit the person made."});
    draft
        .questions
        .insert(question.id.clone(), question.question);
    update_builtin_decision(&path, COMMAND_GUARD.id, "save", &blank, Some(draft)).unwrap();
    let mut stale = builtin::in_root(&document(&path), COMMAND_GUARD.id).unwrap();
    stale.questions.get_mut(&question.id).unwrap().kind = builtin::QuestionKind::Choice;
    assert!(builtin::validate(COMMAND_GUARD.id, &stale).is_err());
    let mut root = document(&path);
    root["smart"][builtin::SETTING][COMMAND_GUARD.id] = builtin::storage_value(&stale).unwrap();
    std::fs::write(&path, serde_json::to_vec(&root).unwrap()).unwrap();
    let expected = builtin::in_root(&document(&path), COMMAND_GUARD.id).unwrap();
    assert_eq!(expected, stale);
    update_builtin_decision(&path, COMMAND_GUARD.id, "delete", &expected, None)
        .expect("a delete of an edit that no longer fits is not refused");
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(!raw.contains("The edit the person made."));
    assert!(
        builtin::in_root(&document(&path), COMMAND_GUARD.id)
            .unwrap()
            .deleted
    );
}

#[test]
fn registering_an_event_requires_all_fields_and_never_inherits_a_previous_mode() {
    use zerocode_core::jev::{COMMAND_GUARD, CUSTOM_DECISIONS};
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("settings.json");
    set_enabled(&path, true, false).unwrap();
    let seat = &COMMAND_GUARD;
    let before = document(&path);
    let blank = builtin::Decision::default();
    assert!(!seat.registered_in(&before));
    assert!(!builtin::registerable(CUSTOM_DECISIONS.id));
    let write = |expected: &builtin::Decision, draft: builtin::Decision| {
        update_builtin_decision(&path, seat.id, "register", expected, Some(draft))
    };
    let mut draft = builtin::Decision {
        name: Some("Before execution".into()),
        mode: Some("on".into()),
        ..blank.clone()
    };
    assert!(write(&blank, draft.clone()).is_err());
    let fields = builtin::default_questions(seat.id).unwrap();
    for field in fields {
        let mut words = field.question;
        words.instructions = Value::from("Does this command change a file?");
        words.criteria = serde_json::json!({"true":"It writes.", "false":"It only reads."});
        draft.questions.insert(field.id, words);
    }
    let mut incomplete = draft.clone();
    incomplete.questions.values_mut().next().unwrap().criteria["true"] = Value::from(" ");
    assert!(write(&blank, incomplete).is_err());
    assert_eq!(document(&path), before);
    write(&blank, draft.clone()).unwrap();
    let saved = builtin::in_root(&document(&path), seat.id).unwrap();
    assert_eq!(saved.questions, draft.questions);
    assert_eq!(seat.mode_in(&document(&path)), JevMode::Shadow);
    assert!(write(&blank, draft.clone()).is_err());
    assert!(write(&saved, draft.clone()).is_err());
    update_builtin_decision(&path, seat.id, "delete", &saved, None).unwrap();
    let deleted = builtin::in_root(&document(&path), seat.id).unwrap();
    assert!(!seat.registered_in(&document(&path)));
    set_enabled(&path, true, false).unwrap();
    assert!(!seat.registered_in(&document(&path)));
    draft.name = Some("New question".into());
    write(&deleted, draft).unwrap();
    let after = document(&path);
    assert_eq!(seat.mode_in(&after), JevMode::Shadow);
    assert_eq!(
        builtin::in_root(&after, seat.id).unwrap().name.as_deref(),
        Some("New question")
    );
}

#[test]
fn the_editor_offers_recommended_wording_beside_blank_fields() {
    use zerocode_core::jev::{AGENT_TOOL, BROWSER};
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("settings.json");
    std::fs::write(&path, r#"{"theme":"dark"}"#).unwrap();
    let before = std::fs::read(&path).unwrap();
    let questions = builtin::default_questions(BROWSER.id).unwrap();
    let suggested = builtin::Suggestion::of(BROWSER.id, &questions);
    let editor = builtin_decision_editor(&path, BROWSER.id, questions, suggested).unwrap();
    assert!(!editor.registered && editor.saved.is_empty());
    let value = serde_json::to_value(&editor).unwrap();
    let fields = value["questions"].as_array().unwrap();
    let words = value["suggested"]["questions"].as_array().unwrap();
    assert_eq!(fields.len(), words.len());
    for (field, words) in fields.iter().zip(words) {
        assert_eq!(field["instructions"], "", "the fields still open blank");
        for key in ["id", "type", "contextual", "dynamicOptions"] {
            assert_eq!(field.get(key), words.get(key), "{key}");
        }
        assert!(
            words["instructions"]
                .as_str()
                .unwrap()
                .contains("built-in browser")
        );
    }
    let dynamic = builtin_decision_editor(
        &path,
        AGENT_TOOL.id,
        Vec::new(),
        builtin::Suggestion::of(AGENT_TOOL.id, &[]),
    )
    .unwrap();
    assert!(dynamic.dynamic);
    let common = dynamic
        .suggested
        .expect("a common question for a dynamic event");
    assert!(common.questions.is_empty() && common.question.is_some() && common.criteria.is_some());
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "opening the editor writes nothing"
    );
}

#[test]
fn an_older_or_mismatched_companion_opens_the_editor_without_wording() {
    use zerocode_core::jev::RECALL;
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("settings.json");
    let mut blank = vec![
        builtin::QuestionDefinition::score(
            "n*",
            "How much does `notes[0]` help?",
            &["None", "Some", "Direct"],
        )
        .contextual(),
    ];
    for field in &mut blank {
        field.clear_wording();
    }
    let words = builtin::Suggestion {
        questions: vec![
            builtin::QuestionDefinition::score(
                "n*",
                "How much does this note help with `request`?",
                &["Unrelated.", "Background only.", "Answers it."],
            )
            .contextual(),
        ],
        ..builtin::Suggestion::default()
    };
    let printed = |suggested: Option<Value>| {
        let mut body = serde_json::json!({"id": RECALL.id, "questions": blank});
        if let Some(suggested) = suggested {
            body["suggested"] = suggested;
        }
        body
    };
    let open = |body: Value| {
        let (questions, suggested) =
            companion_definition(RECALL.id, &body).expect("the fields are read");
        builtin_decision_editor(&path, RECALL.id, questions, suggested).unwrap()
    };
    assert!(
        open(printed(None)).suggested.is_none(),
        "an older companion prints no wording"
    );
    assert_eq!(
        open(printed(Some(serde_json::to_value(&words).unwrap()))).suggested,
        Some(words.clone())
    );
    let mut renamed = words.clone();
    renamed.questions[0].id = "m*".into();
    let mut levels = words.clone();
    levels.questions[0].question.criteria = serde_json::json!(["Unrelated.", "Answers it."]);
    let mut sample = words.clone();
    sample.questions[0].question.instructions = Value::from("How much does `notes[0]` help?");
    for wrong in [
        serde_json::to_value(&renamed).unwrap(),
        serde_json::to_value(&levels).unwrap(),
        serde_json::to_value(&sample).unwrap(),
        Value::from("fill me"),
        serde_json::json!({"questions": 3}),
    ] {
        let editor = open(printed(Some(wrong.clone())));
        assert!(editor.suggested.is_none(), "{wrong}");
        assert_eq!(editor.questions.len(), 1, "the fields still open");
    }
    assert!(companion_definition("skills", &printed(None)).is_none());
    assert!(companion_definition(RECALL.id, &serde_json::json!({"id": RECALL.id})).is_none());
}

#[test]
fn registering_filled_wording_records_first_and_keeps_the_persons_own_words() {
    use zerocode_core::jev::{AGENT_TOOL, COMMAND_GUARD};
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("settings.json");
    std::fs::write(&path, r#"{"theme":"dark"}"#).unwrap();
    set_enabled(&path, true, false).unwrap();
    let blank = builtin::Decision::default();
    for seat in [&COMMAND_GUARD, &AGENT_TOOL] {
        let fields = builtin::default_questions(seat.id).unwrap();
        let words = builtin::Suggestion::of(seat.id, &fields).unwrap();
        let mut draft = builtin::Decision {
            name: Some("명령 실행 전 확인".into()),
            question: words.question.clone(),
            criteria: words.criteria.clone(),
            questions: words
                .questions
                .iter()
                .map(|row| (row.id.clone(), row.question.clone()))
                .collect(),
            mode: Some(JevMode::On.key().into()),
            ..blank.clone()
        };
        if let Some(edit) = draft.questions.values_mut().next() {
            edit.criteria["true"] = Value::from("되돌릴 수 없는 삭제가 보이면 예");
        }
        let before = document(&path);
        update_builtin_decision(&path, seat.id, "register", &blank, Some(draft.clone())).unwrap();
        let after = document(&path);
        let saved = builtin::in_root(&after, seat.id).unwrap();
        assert_eq!(
            (saved.name.as_deref(), &saved.question, &saved.questions),
            (Some("명령 실행 전 확인"), &draft.question, &draft.questions),
            "{}",
            seat.id
        );
        assert_eq!(saved.mode.as_deref(), Some(JevMode::Shadow.key()));
        assert_eq!(seat.mode_in(&after), JevMode::Shadow, "{}", seat.id);
        assert_eq!(after["smart"]["jev"], before["smart"]["jev"]);
        assert_eq!(after["theme"], "dark");
        let editor =
            builtin_decision_editor(&path, seat.id, fields.clone(), Some(words.clone())).unwrap();
        assert_eq!(editor.saved, saved);
        assert!(
            editor
                .questions
                .iter()
                .all(|field| field.question.instructions == "")
        );
        assert_eq!(editor.suggested, Some(words));
    }
}
