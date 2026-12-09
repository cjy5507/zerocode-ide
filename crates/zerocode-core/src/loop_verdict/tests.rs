//! What the loop question promises, what an answer must be to be one, what a
//! reading may ever do to the gate's verdict, and what the facts may carry.

use serde_json::{Map, Value, json};

use super::*;
use crate::continue_gate::{Allowance, Cap as Budget, StepBook};
use crate::hook::Phase;

/// An answer in the contract's shape: `chosen` with the rest spread evenly.
fn answered(chosen: &str, confidence: f64) -> Value {
    let rest = 0.3 / (LoopVerdict::ALL.len() - 1) as f64;
    let probabilities: Map<String, Value> = LoopVerdict::ALL
        .iter()
        .map(|verdict| {
            let share = if verdict.word() == chosen { 0.7 } else { rest };
            (verdict.word().to_string(), json!(share))
        })
        .collect();
    json!({
        QUESTION: {
            "type": "choice",
            "choice": chosen,
            "probabilities": Value::Object(probabilities),
            "confidence": confidence,
        }
    })
}

fn activity(verb: Tool, target: Option<&str>, phase: Phase) -> Activity {
    Activity {
        verb,
        target: target.map(str::to_string),
        phase,
        reads: Vec::new(),
        writes: Vec::new(),
        vcs: Vec::new(),
        cwd: None,
        call: None,
    }
}

/// A tool event's payload as a hook delivers it.
fn payload(tool: &str, input: &str) -> String {
    format!(r#"{{"hook_event_name":"PreToolUse","tool_name":"{tool}","tool_input":{input}}}"#)
}

/// One call, started the way the window drives a real worker.
fn call(book: &mut StepBook, verb: Tool, target: &str, input: &str) {
    let name = verb.as_str().to_string();
    book.note_activity(
        &activity(verb, Some(target), Phase::Started),
        &payload(&name, input),
    );
}

fn fail(book: &mut StepBook) {
    book.note_activity(&activity(Tool::Bash, None, Phase::Failed), "{}");
}

/// A worker that reads the same file over and over: every call after the
/// first repeats the one before it.
fn looping(calls: usize) -> StepBook {
    let mut book = StepBook::default();
    for _ in 0..calls {
        call(&mut book, Tool::Read, "a.rs", r#"{"file_path":"a.rs"}"#);
    }
    book
}

/// A worker that goes on: each call is a different one.
fn working(calls: usize) -> StepBook {
    let mut book = StepBook::default();
    for at in 0..calls {
        let file = format!("f{at}.rs");
        call(
            &mut book,
            Tool::Edit,
            &file,
            &format!(r#"{{"file_path":"{file}"}}"#),
        );
    }
    book
}

fn judged(book: &StepBook) -> Judgement {
    book.judge(&Allowance::default(), 0)
}

fn spent(limit: f64, spent: f64, ahead: f64) -> Option<Budget> {
    Some(Budget {
        limit_usd: limit,
        spent_usd: spent,
        ahead_usd: ahead,
    })
}

fn progressing(confidence: f64) -> Reading {
    Reading::Answered {
        verdict: LoopVerdict::Progressing,
        confidence,
    }
}

/// A fixed, well-formed set of facts for the tests of the question: what the
/// hook hands over for a worker that reads one file twenty times.
fn some_facts() -> LoopVerdictFacts {
    let book = looping(20);
    book.loop_facts(&judged(&book)).expect("the rule fired")
}

/// One call straight into a trace, with the repeat flag the gate would give.
fn note(trace: &mut Trace, verb: Tool, target: &str, repeat: bool) {
    trace.note_call(&activity(verb, Some(target), Phase::Started), repeat);
}

#[test]
fn the_version_is_pinned_to_the_words() {
    // Changing a word of the question without bumping the version turns this
    // red: a judgment read under one wording is not evidence about another.
    assert_eq!(LOOP_VERDICT_RUBRIC_VERSION, 1);
    assert_eq!(
        crate::jev::rubric_fingerprint(rubric_words),
        "9f1c73b757a71165"
    );
    for key in STATE_KEYS {
        assert!(INSTRUCTIONS.contains(&format!("`{key}`")), "{key}");
    }
}

// ---- the closed choice -------------------------------------------------------

#[test]
fn every_verdict_roundtrips_through_its_word_and_the_set_is_closed() {
    let words: Vec<&str> = LoopVerdict::ALL.iter().map(|one| one.word()).collect();
    assert_eq!(
        words,
        [
            "progressing",
            "stuck_repeat",
            "oscillating",
            "slow_tool",
            "unsure"
        ]
    );
    for verdict in LoopVerdict::ALL {
        assert_eq!(LoopVerdict::from_word(verdict.word()), Some(verdict));
        assert_eq!(LoopVerdict::or_unsure(verdict.word()), verdict);
    }
    // Closed: a word that is not an option is none, and reads as unsure —
    // never as the nearest option, a case variant or a padded one.
    for stranger in ["", "Progressing", " progressing", "progress", "stuck", "ok"] {
        assert_eq!(LoopVerdict::from_word(stranger), None, "{stranger:?}");
        assert_eq!(LoopVerdict::or_unsure(stranger), LoopVerdict::Unsure);
    }
}

#[test]
fn the_question_offers_every_verdict_and_nothing_else() {
    let asked = ask(JevMode::Shadow, &some_facts()).expect("shadow asks");
    let question = &asked.questions[QUESTION];
    assert_eq!(question["type"], "choice");
    assert_eq!(question["instructions"], INSTRUCTIONS);
    let mut offered: Vec<&str> = question["criteria"]
        .as_object()
        .expect("the criteria")
        .keys()
        .map(String::as_str)
        .collect();
    let mut expected: Vec<&str> = LoopVerdict::ALL.iter().map(|one| one.word()).collect();
    offered.sort_unstable();
    expected.sort_unstable();
    assert_eq!(offered, expected);
    // The editor reads the same question as the wire.
    let definitions = question_definitions();
    assert_eq!(definitions.len(), 1);
}

#[test]
fn an_answer_names_one_offered_verdict_or_is_refused_whole() {
    let asked = ask(JevMode::Shadow, &some_facts()).expect("asks");
    for verdict in LoopVerdict::ALL {
        let read = asked
            .read(&answered(verdict.word(), 0.8))
            .expect("a well-formed answer");
        assert_eq!(read.verdict, verdict);
        assert!((read.confidence - 0.8).abs() < 1e-9);
    }
    // An option nobody offered, no answer to this question, an answer that is
    // not a choice, and a confidence outside [0, 1] each break a rule.
    let mut unknown = answered("progressing", 0.9);
    unknown[QUESTION]["choice"] = json!("banana");
    assert_eq!(asked.read(&unknown), Err(ChoiceRefusal::UnknownOption));
    assert_eq!(asked.read(&json!({})), Err(ChoiceRefusal::NoAnswer));
    let mut not_a_choice = answered("progressing", 0.9);
    not_a_choice[QUESTION]["type"] = json!("noul");
    assert_eq!(asked.read(&not_a_choice), Err(ChoiceRefusal::NotAChoice));
    assert_eq!(
        asked.read(&answered("progressing", 1.5)),
        Err(ChoiceRefusal::OutOfRange)
    );
}

#[test]
fn a_malformed_or_unknown_answer_is_read_as_unsure_with_no_confidence() {
    let asked = ask(JevMode::Shadow, &some_facts()).expect("asks");
    let mut unknown = answered("progressing", 0.99);
    unknown[QUESTION]["choice"] = json!("banana");
    let mut missing_probabilities = answered("progressing", 0.99);
    missing_probabilities[QUESTION]
        .as_object_mut()
        .expect("an object")
        .remove("probabilities");
    for broken in [
        unknown,
        missing_probabilities,
        json!({}),
        json!(null),
        json!("progressing"),
        json!({ QUESTION: "progressing" }),
        answered("progressing", f64::MAX),
    ] {
        assert_eq!(
            asked.reading(&broken),
            Reading::Answered {
                verdict: LoopVerdict::Unsure,
                confidence: 0.0
            },
            "{broken}"
        );
    }
    assert_eq!(
        asked.reading(&answered("oscillating", 0.7)),
        Reading::Answered {
            verdict: LoopVerdict::Oscillating,
            confidence: 0.7
        }
    );
}

#[test]
fn a_seat_that_is_off_asks_nothing() {
    assert_eq!(ask(JevMode::Off, &some_facts()), None);
    assert!(ask(JevMode::Shadow, &some_facts()).is_some());
}

// ---- the fallback ------------------------------------------------------------

/// The rule's own judgment of a worker that loops and nothing else: a pause.
fn rule_pause() -> Judgement {
    let rule = judged(&looping(20));
    assert_eq!(rule.verdict, Verdict::Pause);
    assert!(rework_alone_pauses(&rule));
    rule
}

#[test]
fn a_timeout_a_failure_and_an_abstention_leave_the_rules_pause() {
    let rule = rule_pause();
    let kept = Resolution::Keep(Verdict::Pause);
    assert_eq!(resolve_with_fallback(&rule, Reading::TimedOut, 0), kept);
    assert_eq!(resolve_with_fallback(&rule, Reading::Failed, 0), kept);
    for verdict in LoopVerdict::ALL {
        if verdict == LoopVerdict::Progressing {
            continue;
        }
        // Whatever it is and however sure: only `progressing` is heard.
        for confidence in [0.0, 0.5, 0.99, 1.0] {
            assert_eq!(
                resolve_with_fallback(
                    &rule,
                    Reading::Answered {
                        verdict,
                        confidence
                    },
                    0
                ),
                kept,
                "{} at {confidence}",
                verdict.word()
            );
        }
    }
}

#[test]
fn a_progressing_answer_under_its_line_or_out_of_range_leaves_the_pause() {
    let rule = rule_pause();
    let kept = Resolution::Keep(Verdict::Pause);
    assert_eq!(NUDGE_FROM_PERMILLE, 900);
    for confidence in [0.0, 0.5, 0.89, 0.8999, -0.1, 1.2, f64::NAN, f64::INFINITY] {
        assert_eq!(
            resolve_with_fallback(&rule, progressing(confidence), 0),
            kept,
            "{confidence}"
        );
    }
}

#[test]
fn a_confident_progressing_answer_turns_the_rework_pause_into_one_warning() {
    let rule = rule_pause();
    for confidence in [0.9, 0.95, 1.0] {
        assert_eq!(
            resolve_with_fallback(&rule, progressing(confidence), 0),
            Resolution::Nudge {
                remaining: Verdict::Continue
            },
            "{confidence}"
        );
    }
    // Once a turn: the second pause in the same turn is the rule's own.
    assert_eq!(NUDGES_PER_TURN, 1);
    assert_eq!(
        resolve_with_fallback(&rule, progressing(1.0), NUDGES_PER_TURN),
        Resolution::Keep(Verdict::Pause)
    );
    assert_eq!(
        resolve_with_fallback(&rule, progressing(1.0), 7),
        Resolution::Keep(Verdict::Pause)
    );
}

#[test]
fn a_warning_leaves_a_checkpoint_that_was_due_due() {
    let rule = judged(&looping(
        crate::continue_gate::CHECKPOINT_EVERY_STEPS as usize,
    ));
    let codes: Vec<Code> = rule.reasons.iter().map(|reason| reason.code).collect();
    assert!(codes.contains(&Code::ReworkLoop));
    assert!(codes.contains(&Code::CheckpointDue));
    assert_eq!(
        resolve_with_fallback(&rule, progressing(1.0), 0),
        Resolution::Nudge {
            remaining: Verdict::Checkpoint
        }
    );
}

#[test]
fn a_persons_budget_is_never_softened_by_any_reading() {
    // Every budget fact, with the rework rule firing beside it: the stops
    // (the next calls would spend it) and the pauses (it is nearly spent).
    let cases = [
        (
            "task budget near",
            Allowance {
                task: spent(10.0, 8.5, 0.0),
                day: None,
            },
            Verdict::Pause,
        ),
        (
            "day budget near",
            Allowance {
                task: None,
                day: spent(10.0, 8.5, 0.0),
            },
            Verdict::Pause,
        ),
        (
            "task budget stop",
            Allowance {
                task: spent(10.0, 9.9, 0.5),
                day: None,
            },
            Verdict::Stop,
        ),
        (
            "day budget stop",
            Allowance {
                task: None,
                day: spent(10.0, 9.9, 0.5),
            },
            Verdict::Stop,
        ),
        (
            "both",
            Allowance {
                task: spent(10.0, 8.5, 0.0),
                day: spent(10.0, 9.9, 0.5),
            },
            Verdict::Stop,
        ),
    ];
    let book = looping(20);
    for (what, allowance, verdict) in cases {
        let rule = book.judge(&allowance, 0);
        assert_eq!(rule.verdict, verdict, "{what}");
        assert!(
            rule.reasons
                .iter()
                .any(|reason| reason.code == Code::ReworkLoop),
            "{what}: the rework rule fires beside the budget"
        );
        assert!(rule.reasons.iter().any(|reason| reason.code.is_cap()));
        assert!(!rework_alone_pauses(&rule), "{what}");
        assert_eq!(book.loop_facts(&rule), None, "{what}: nothing is asked");
        for confidence in [0.9, 1.0] {
            assert_eq!(
                resolve_with_fallback(&rule, progressing(confidence), 0),
                Resolution::Keep(verdict),
                "{what} at {confidence}"
            );
        }
    }
    // Only the budget codes are caps.
    let caps: Vec<Code> = Code::ALL.into_iter().filter(|code| code.is_cap()).collect();
    assert_eq!(
        caps,
        [
            Code::TaskBudgetNear,
            Code::DayBudgetNear,
            Code::TaskBudgetStop,
            Code::DayBudgetStop
        ]
    );
}

#[test]
fn a_judgment_the_rework_rule_did_not_pause_has_nothing_to_soften() {
    // A worker that goes on: nothing fired, nothing is asked, nothing changes.
    let book = working(20);
    let quiet = judged(&book);
    assert_eq!(quiet.verdict, Verdict::Continue);
    assert_eq!(book.loop_facts(&quiet), None);
    assert_eq!(
        resolve_with_fallback(&quiet, progressing(1.0), 0),
        Resolution::Keep(Verdict::Continue)
    );
    // A checkpoint alone is the gate's own.
    let due = working(crate::continue_gate::CHECKPOINT_EVERY_STEPS as usize);
    let checkpoint = judged(&due);
    assert_eq!(checkpoint.verdict, Verdict::Checkpoint);
    assert_eq!(due.loop_facts(&checkpoint), None);
    assert_eq!(
        resolve_with_fallback(&checkpoint, progressing(1.0), 0),
        Resolution::Keep(Verdict::Checkpoint)
    );
    // A pause a person's budget alone holds is not the rework rule's: a
    // worker that goes on is paused at its limit all the same, and no reading
    // of its loop is asked or heard.
    let nearly_spent = Allowance {
        task: spent(10.0, 8.5, 0.0),
        day: None,
    };
    let budget = working(20).judge(&nearly_spent, 0);
    assert_eq!(budget.verdict, Verdict::Pause);
    assert!(!rework_alone_pauses(&budget));
    assert_eq!(working(20).loop_facts(&budget), None);
    assert_eq!(
        resolve_with_fallback(&budget, progressing(1.0), 0),
        Resolution::Keep(Verdict::Pause)
    );
}

// ---- the hook ----------------------------------------------------------------

#[test]
fn the_hook_asks_only_when_the_rework_rule_fires() {
    let rule = judged(&looping(20));
    let facts = looping(20).loop_facts(&rule).expect("the rule fired");
    assert_eq!(facts.window_calls, 20);
    assert_eq!(facts.repeat_calls, 19);
    assert_eq!(facts.rework_permille, 950);
    assert_eq!(facts.rework_limit_permille, REWORK_LIMIT_PERMILLE);
    assert_eq!(facts.distinct_targets, 1);
    assert_eq!(facts.edit_permille, 0);
    assert_eq!(facts.steps_since_edit, None);
    assert_eq!(facts.tools.read, 20);
    // Short of the rule's own minimum of calls it has not fired: no facts.
    let few = looping(5);
    assert_eq!(few.loop_facts(&judged(&few)), None);
}

#[test]
fn asking_for_facts_changes_no_verdict() {
    let book = looping(30);
    let before = judged(&book);
    for _ in 0..3 {
        let _ = book.loop_facts(&before);
    }
    assert_eq!(judged(&book), before);
}

#[test]
fn the_facts_count_calls_edits_targets_and_the_distance_from_the_last_edit() {
    let mut trace = Trace::default();
    note(&mut trace, Tool::Edit, "a.rs", false);
    note(&mut trace, Tool::Bash, "make", false);
    trace.note_failure();
    note(&mut trace, Tool::Bash, "make", true);
    trace.note_failure();
    note(&mut trace, Tool::Read, "b.rs", false);
    note(&mut trace, Tool::Task, "helper", false);
    note(&mut trace, Tool::Other("custom".into()), "t", false);
    let facts = trace.facts(0);
    assert_eq!(facts.window_calls, 6);
    assert_eq!(
        facts.repeat_calls, 1,
        "the second `make` repeated the first"
    );
    assert_eq!(facts.failed_calls, 2);
    assert_eq!(facts.edit_permille, 166, "one edit in six calls");
    assert_eq!(facts.distinct_targets, 5, "a.rs, make, b.rs, helper, t");
    assert_eq!(facts.steps_since_edit, Some(5));
    assert_eq!(
        facts.tools,
        KindCounts {
            edit: 1,
            read: 1,
            run: 2,
            delegate: 1,
            other: 1
        }
    );
    // A call that wrote files through a shell or a patch is an edit.
    let mut patch = activity(Tool::Bash, Some("apply"), Phase::Started);
    patch.writes = vec!["a.rs".to_string()];
    trace.note_call(&patch, false);
    assert_eq!(trace.facts(0).steps_since_edit, Some(0));
    assert_eq!(trace.facts(0).tools.edit, 2);
}

#[test]
fn the_window_is_bounded_and_the_distance_from_an_edit_is_clamped() {
    let mut trace = Trace::default();
    note(&mut trace, Tool::Edit, "a.rs", false);
    for _ in 0..2_000 {
        note(&mut trace, Tool::Read, "b.rs", false);
    }
    let facts = trace.facts(0);
    assert_eq!(usize::try_from(facts.window_calls), Ok(REWORK_WINDOW_STEPS));
    assert_eq!(facts.steps_since_edit, Some(STEPS_SINCE_EDIT_MAX));
    assert_eq!(facts.tools.edit, 0, "the edit left the window");
}

#[test]
fn the_check_trend_reads_red_turning_green_and_green_turning_red() {
    // Shell calls in order, `true` for a failed one.
    let trend = |runs: &[bool]| {
        let mut trace = Trace::default();
        for failed in runs {
            note(&mut trace, Tool::Bash, "check", false);
            if *failed {
                trace.note_failure();
            }
        }
        trace.facts(0).check_trend
    };
    assert_eq!(trend(&[true, true, false, false]), CheckTrend::Recovering);
    assert_eq!(trend(&[false, false, true, true]), CheckTrend::Worsening);
    assert_eq!(trend(&[true, false, true, false]), CheckTrend::Steady);
    assert_eq!(trend(&[false, false, false, false]), CheckTrend::Steady);
    assert_eq!(trend(&[true, false, false]), CheckTrend::Unknown);
    assert_eq!(trend(&[]), CheckTrend::Unknown);
}

// ---- what the facts may carry ------------------------------------------------

/// Every leaf of a value: a number, a null, or one of the product's own words.
fn leaves(value: &Value, closed: &[&str], found: &mut Vec<String>) {
    match value {
        Value::Null | Value::Number(_) => {}
        Value::String(word) => {
            assert!(closed.contains(&word.as_str()), "{word:?} is not a word");
            found.push(word.clone());
        }
        Value::Array(items) => items.iter().for_each(|item| leaves(item, closed, found)),
        Value::Object(fields) => fields.values().for_each(|item| leaves(item, closed, found)),
        Value::Bool(_) => panic!("a flag is not a count"),
    }
}

#[test]
fn the_facts_carry_no_path_no_command_and_no_word_a_worker_wrote() {
    let mut book = StepBook::default();
    let secret_path = "/Users/dev/private-project/src/needle_file.rs";
    let secret_command = "needle_command --flag needle_argument";
    for _ in 0..10 {
        call(
            &mut book,
            Tool::Edit,
            secret_path,
            &format!(r#"{{"file_path":"{secret_path}"}}"#),
        );
        call(
            &mut book,
            Tool::Bash,
            secret_command,
            &format!(r#"{{"command":"{secret_command}"}}"#),
        );
        fail(&mut book);
    }
    let mut patch = activity(Tool::Bash, Some(secret_command), Phase::Started);
    patch.writes = vec![secret_path.to_string()];
    patch.reads = vec![secret_path.to_string()];
    patch.cwd = Some("/Users/dev/private-project".to_string());
    book.note_activity(&patch, &payload("Bash", r#"{"command":"needle"}"#));

    let rule = judged(&book);
    let facts = book.loop_facts(&rule).expect("the rule fired");
    let sent = serde_json::to_string(&facts).expect("serializes");
    let body = ask(JevMode::Shadow, &facts)
        .expect("asks")
        .body()
        .to_string();
    for needle in [
        "needle", "private", "Users", "dev", "src", ".rs", "--flag", "/",
    ] {
        assert!(!sent.contains(needle), "{needle} in {sent}");
    }
    for secret in ["needle", "private-project", "needle_file", "--flag"] {
        assert!(!body.contains(secret), "{secret} in the body");
    }

    // Every key is one the question declares, and every value is a number, a
    // null or a word of the closed trend set.
    let state = serde_json::to_value(facts).expect("a value");
    let mut keys: Vec<&str> = state
        .as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect();
    let mut declared = STATE_KEYS.to_vec();
    keys.sort_unstable();
    declared.sort_unstable();
    assert_eq!(keys, declared);
    let mut words = Vec::new();
    leaves(
        &state,
        &["unknown", "recovering", "steady", "worsening"],
        &mut words,
    );
    assert_eq!(words.len(), 1, "one word, the trend");
    assert_eq!(
        state["tools"]
            .as_object()
            .expect("the kinds")
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .len(),
        5
    );
}

// ---- the road to the wire ----------------------------------------------------

#[test]
fn every_request_goes_through_the_door_and_the_door_answers_for_it() {
    let folder = tempfile::tempdir().expect("a folder");
    let workspace = folder.path().to_string_lossy().into_owned();
    let settings = door::JevSettings {
        decisions: std::collections::BTreeMap::new(),
        enabled: true,
        workspaces: vec![workspace.clone()],
        daily_requests: None,
        model: "fixture-model".into(),
    }
    .resolved();
    let facts = some_facts();
    let asked = ask(JevMode::Shadow, &facts).expect("asks");
    fn asking<'a>(
        settings: &'a door::JevSettings,
        key: bool,
        workspace: Option<&'a str>,
    ) -> door::Asking<'a> {
        door::Asking {
            key,
            settings,
            workspace,
            sent_today: 0,
        }
    }

    let cleared =
        request(&asking(&settings, true, Some(&workspace)), &asked).expect("the door lets it by");
    let sent: Value = serde_json::from_slice(cleared.bytes()).expect("a body");
    assert_eq!(sent["state"], serde_json::to_value(facts).expect("facts"));
    assert_eq!(sent["questions"], asked.questions);
    assert_eq!(sent[door::WIRE_MODEL_KEY], "fixture-model");
    assert_eq!(cleared.withheld_lines(), 0, "no line of text to withhold");

    // The door's own questions are asked of this seat's request.
    assert_eq!(
        request(&asking(&settings, false, Some(&workspace)), &asked),
        Err(Refused::NoKey)
    );
    assert_eq!(
        request(&asking(&settings, true, Some("/not/consented")), &asked),
        Err(Refused::NotConsented)
    );
    assert_eq!(
        request(&asking(&settings, true, None), &asked),
        Err(Refused::NotConsented)
    );
    let off = door::JevSettings {
        enabled: false,
        ..settings.clone()
    };
    let refused = door::Asking {
        key: true,
        settings: &off,
        workspace: Some(&workspace),
        sent_today: 0,
    };
    assert_eq!(request(&refused, &asked), Err(Refused::Off));
}

/// The seat has one road to the wire, and it is the door's: this module names
/// `may_send` once and no other way to send, and the settings card it is
/// switched on from is the table's own.
#[test]
fn the_module_has_no_road_to_the_wire_but_the_doors() {
    let source = include_str!("../loop_verdict.rs");
    let code: String = source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(code.matches("door::may_send(").count(), 1);
    for other in [
        "decide_body",
        "reqwest",
        "ureq",
        "TcpStream",
        "std::net",
        "std::fs",
        "Command::new",
    ] {
        assert!(!code.contains(other), "{other}");
    }
}
