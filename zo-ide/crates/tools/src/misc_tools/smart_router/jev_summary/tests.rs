use std::fmt::Write as _;
use std::fs;

use serde_json::json;

use super::*;

/// One seat counted the card's way — its numbers and days, no recent list.
fn one(
    seat: &'static JevUse,
    roots: &[PathBuf],
    sessions: Option<&Path>,
    settings: Option<&Value>,
    now_ms: i64,
    offset_s: i64,
) -> SeatReport {
    super::one_with(seat, roots, sessions, settings, now_ms, offset_s, 0).0
}

/// `row` stamped with the rubric `seat` asks now — what its writer stamps on
/// every request row, and what the card and the judge read a seat's series by
/// (t-6877).
fn asked_by(seat: &JevUse, mut row: Value) -> Value {
    row["rubricVersion"] = json!(seat.rubric_version);
    row
}

/// A rise as the judge writes it for `seat`, at `at`: naming the rubric.
fn rise_of(seat: &JevUse, at: i64) -> Value {
    use zerocode_core::jev::promote::ROSE;
    use zerocode_core::jev::summary::TRANSITION;
    json!({"at": at, (TRANSITION.canonical): ROSE, "rubricVersions": [seat.rubric_version]})
}

fn write(dir: &std::path::Path, name: &str, rows: &[Value]) {
    fs::create_dir_all(dir).expect("dir");
    let mut text = String::new();
    for row in rows {
        let _ = writeln!(text, "{row}");
    }
    fs::write(dir.join(name), text).expect("write");
}

#[test]
fn a_line_that_does_not_parse_does_not_take_the_ledger_with_it() {
    let home = tempfile::tempdir().expect("tmp");
    let path = home.path().join("ledger.jsonl");
    fs::write(&path, "{\"at\":1,\"outcome\":\"answered\"}\n{half\n{\"at\":2,\"outcome\":\"answered\"}\n")
        .expect("write");
    assert_eq!(read_rows(&path).len(), 2, "a crash's half line is not a refusal");
}

#[test]
fn the_local_day_starts_where_the_person_is_and_a_millisecond_decides_the_side() {
    let offset = 9 * 3_600; // Seoul
    let midnight = start_of_day_ms(1_789_700_000_000, offset);
    assert_eq!(start_of_day_ms(midnight, offset), midnight, "midnight belongs to its own day");
    assert_eq!(start_of_day_ms(midnight - 1, offset), midnight - 24 * 60 * 60 * 1000);
    assert_eq!(start_of_day_ms(midnight + 1, offset), midnight);
    assert_ne!(
        start_of_day_ms(midnight, 0),
        midnight,
        "a UTC reading of the same instant names a different day boundary"
    );
}

#[test]
fn a_bound_is_compared_in_the_lines_own_units() {
    assert!(clears(0.95, 950));
    assert!(clears(0.9509, 950));
    assert!(!clears(0.9499, 950));
    assert!(clears(1.0, 1000));
}

#[test]
fn every_seat_in_the_table_gets_a_row_whether_or_not_it_has_a_ledger() {
    let home = tempfile::tempdir().expect("tmp");
    let roots = [home.path().to_path_buf(), home.path().join("other")];
    let kept = &zerocode_core::jev::ZO_STEP_EFFORT;
    write(
        home.path(),
        kept.ledger,
        &[asked_by(kept, json!({"at": 10, "outcome": "answered", "elapsedMs": 40, "requests": 1}))],
    );
    let seats: Vec<SeatReport> = zerocode_core::jev::JEV_USES
        .iter()
        .map(|seat| one(seat, &roots, None, None, 1_000, 0))
        .collect();
    assert_eq!(seats.len(), zerocode_core::jev::JEV_USES.len());
    let counted = seats.iter().find(|seat| seat.id == kept.id).expect("the step seat");
    assert_eq!(counted.week.rows, 1);
    assert!(counted.found.is_some());
    assert_eq!(counted.rise_floor_permille, kept.answer_floor_permille);
    let unused: Vec<&SeatReport> = seats.iter().filter(|seat| seat.found.is_none()).collect();
    assert!(!unused.is_empty(), "the table has seats no ledger has been written for");
    for seat in unused {
        assert_eq!(seat.week.rows, 0);
        assert_eq!(seat.week.answered_share(), None, "never asked is not zero percent");
        assert_eq!(seat.clears_rise_floor, None);
    }
}

#[test]
fn the_custom_row_reads_the_config_store_and_uses_the_lower_mode() {
    use zerocode_core::jev::custom::{Answer, Definition, Point, store};
    use zerocode_core::jev::{CUSTOM_DECISIONS, SMART_SETTINGS_KEY, door};

    let decision = Definition::new(
        "d-0000000a".to_string(),
        "Release notes".to_string(),
        "Did the product change?".to_string(),
        Answer::YesNo {
            yes: "A visible change.".to_string(),
            no: "No visible change.".to_string(),
        },
        Point::TurnEnd,
    );
    let other = tempfile::tempdir().unwrap();
    store::create(other.path(), &decision, JevMode::On, 1_000).unwrap();
    let roots = [other.path().to_path_buf()];
    let cases = [
        ("empty", None, JevMode::On, JevMode::Off),
        ("one on", Some(JevMode::On), JevMode::On, JevMode::On),
        ("one off", Some(JevMode::Off), JevMode::On, JevMode::Off),
        ("one shadow", Some(JevMode::Shadow), JevMode::On, JevMode::Shadow),
        ("row shadow", Some(JevMode::On), JevMode::Shadow, JevMode::Shadow),
        ("row off", Some(JevMode::On), JevMode::Off, JevMode::Off),
    ];
    let mut actual = Vec::new();
    let mut expected = Vec::new();
    let mut rows_to_compare = Vec::new();
    for (case, decision_mode, row_mode, expected_mode) in cases {
        let home = tempfile::tempdir().unwrap();
        if let Some(mode) = decision_mode {
            store::create(home.path(), &decision, mode, 1_000).unwrap();
        }
        let settings = json!({
            (SMART_SETTINGS_KEY): {
                (door::JEV_SETTINGS_KEY): { (door::ENABLED_SETTING): true },
                (CUSTOM_DECISIONS.setting): row_mode.key(),
            }
        });
        let rows = read_ledgers::<false>(home.path(), &roots, None, Some(&settings), 1_000, 0, 0).seats;
        let row = rows.into_iter().find(|row| row.id == CUSTOM_DECISIONS.id).unwrap();
        actual.push((case, row.mode, row.applies));
        expected.push((case, expected_mode, expected_mode.applies()));
        let mut expected_settings = settings;
        expected_settings[SMART_SETTINGS_KEY][CUSTOM_DECISIONS.setting] = json!(expected_mode.key());
        rows_to_compare.push((row, one(&CUSTOM_DECISIONS, &roots, None, Some(&expected_settings), 1_000, 0)));
    }
    assert_eq!(actual, expected, "the store's home is independent of the ledger roots");
    for (actual_row, expected_row) in rows_to_compare {
        assert_eq!(actual_row, expected_row, "the custom row matches the effective mode's report in every field");
    }
}

/// What each decision did (2026-11-13, 「jev는 언제 개선돼 된건가?」): its
/// asks today and over the week, how many handed its line — read by the one
/// reader of `applied` — and how many the hour's bound refused, counted by
/// the counter the seats' table reads, off rows in the shape zo writes them.
/// A decision nothing asked counts zero, not nothing.
#[test]
fn each_decision_says_what_it_handed_and_what_the_hour_refused() {
    use zerocode_core::jev::custom::{Answer, Definition, Point, store};
    use zerocode_core::jev::door::{ANSWERED_OUTCOME, Refused};

    let home = tempfile::tempdir().unwrap();
    let ledgers = tempfile::tempdir().unwrap();
    let made = |id: &str, name: &str| {
        let decision = Definition::new(
            id.to_string(),
            name.to_string(),
            "Did the product change?".to_string(),
            Answer::YesNo { yes: "A visible change.".to_string(), no: "No visible change.".to_string() },
            Point::TurnEnd,
        );
        let version = store::create(home.path(), &decision, JevMode::On, 1_000).unwrap();
        (decision.id, version)
    };
    let (asked_id, version) = made("d-0000000d", "Release notes");
    let (quiet_id, _) = made("d-0000000e", "Never asked");
    let now = 10 * MS_PER_DAY + MS_PER_DAY / 2;
    let hour_full = Refused::HourlyBudget.token();
    let row = |at: i64, outcome: &str, applied: bool, requests: u32| {
        asked_by(
            &CUSTOM_DECISIONS,
            json!({
                "at": at, "from": "zo", "decision": asked_id, "definition": version, "point": "turn_end",
                "mode": "on", "rubricVersion": CUSTOM_DECISIONS.rubric_version, "outcome": outcome,
                "applied": applied, "elapsedMs": 40, "requests": requests, "retries": 0, "redactedLines": 0,
            }),
        )
    };
    write(
        ledgers.path(),
        CUSTOM_DECISIONS.ledger,
        &[
            row(now - 3 * MS_PER_DAY, ANSWERED_OUTCOME, true, 1),
            row(now - 3 * MS_PER_DAY + 1, hour_full, false, 0),
            row(now - 3_000, ANSWERED_OUTCOME, true, 2),
            row(now - 2_000, ANSWERED_OUTCOME, false, 1),
            row(now - 1_000, hour_full, false, 0),
        ],
    );
    let snapshot = read_ledgers::<false>(home.path(), &[ledgers.path().to_path_buf()], None, None, now, 0, 0);
    let reports = custom_reports(home.path(), snapshot.entries, &snapshot.custom_rows, now, 0);
    let of = |id: &str| reports.iter().find(|report| report.id == id).expect("every decision is reported");
    let hourly = |tally: &SeatTally| {
        tally.failures.iter().find(|(token, _)| token == hour_full).map_or(0, |(_, rows)| *rows)
    };
    let current = &of(&asked_id).current;
    assert_eq!((current.today.rows, current.week.rows), (3, 5), "asks today · week");
    assert_eq!((current.today.applied, current.week.applied), (1, 2), "handed its line");
    assert_eq!((hourly(&current.today), hourly(&current.week)), (1, 2), "refused by the hour's bound");
    assert_eq!((current.today.requests, current.week.requests), (3, 4), "requests sent, retries included");
    let quiet = &of(&quiet_id).current;
    assert_eq!((quiet.week.rows, quiet.week.applied, quiet.latest.is_none()), (0, 0, true), "never asked counts zero");
}

/// A refusal that repeats counts once a span, whoever wrote its rows
/// (t-107587): the 57 rows one project's ledger took in one full hour are one
/// ask and one hour's bound, rows of two hours are two, three programs' one
/// row each for the same hour is one, a spent day's rows are one, and the
/// answer and the one-off failure beside them count as they did.
#[test]
fn a_repeating_refusal_counts_once_a_span_whoever_wrote_it() {
    use zerocode_core::jev::custom::{Answer, Definition, Point, store};
    use zerocode_core::jev::door::{ANSWERED_OUTCOME, Refused};

    let home = tempfile::tempdir().unwrap();
    let ledgers = tempfile::tempdir().unwrap();
    let decision = Definition::new(
        "d-0000000f".to_string(),
        "Cleanup".to_string(),
        "Does this change what a person sees?".to_string(),
        Answer::YesNo { yes: "A visible change.".to_string(), no: "No visible change.".to_string() },
        Point::BeforeCommand,
    );
    let version = store::create(home.path(), &decision, JevMode::On, 1_000).unwrap();
    // Noon on the clock the summary reads (offset zero), so ten and eleven
    // o'clock are today's.
    let now = 10 * MS_PER_DAY + MS_PER_DAY / 2;
    let hour = MS_PER_DAY / 24;
    let (full, spent) = (Refused::HourlyBudget.token(), Refused::Budget.token());
    let row = |at: i64, from: &str, outcome: &str, requests: u32| {
        asked_by(
            &CUSTOM_DECISIONS,
            json!({
                "at": at, "from": from, "decision": decision.id, "definition": version, "point": "before_command",
                "mode": "on", "outcome": outcome, "applied": outcome == ANSWERED_OUTCOME, "requests": requests,
            }),
        )
    };
    let ten = now - 2 * hour;
    let mut rows: Vec<Value> = (0..57).map(|at| row(ten + at * 20_000, "zo", full, 0)).collect();
    rows.push(row(ten + 30 * 60_000, "zo", ANSWERED_OUTCOME, 1));
    rows.push(row(ten + 31 * 60_000, "zo", "timeout", 1));
    rows.push(row(ten + 32 * 60_000, "zo", "timeout", 1));
    rows.extend(["zo", "claude", "codex"].map(|from| row(now - hour + 5 * 60_000, from, full, 0)));
    rows.extend((0..4).map(|at| row(now - hour + (10 + at) * 60_000, "zo", spent, 0)));
    rows.extend((0..5).map(|at| row(ten - MS_PER_DAY + at * 1_000, "zo", full, 0)));
    write(ledgers.path(), CUSTOM_DECISIONS.ledger, &rows);
    let snapshot = read_ledgers::<false>(home.path(), &[ledgers.path().to_path_buf()], None, None, now, 0, 0);
    let reports = custom_reports(home.path(), snapshot.entries, &snapshot.custom_rows, now, 0);
    assert_eq!(reports.len(), 1, "{reports:?}");
    let current = &reports[0].current;
    let failed = |tally: &SeatTally, token: &str| {
        tally.failures.iter().find(|(failure, _)| failure == token).map_or(0, |(_, rows)| *rows)
    };
    assert_eq!(
        (failed(&current.today, full), failed(&current.week, full)),
        (2, 3),
        "two full hours today, three this week, however many rows said so"
    );
    assert_eq!((failed(&current.today, spent), failed(&current.today, "timeout")), (1, 2), "one spent day; each timeout");
    assert_eq!((current.today.rows, current.week.rows), (6, 7), "asks today · week");
    assert_eq!((current.today.applied, current.today.requests), (1, 3), "the answer and the requests as they were");
}

/// A person's decisions are counted off the one ledger every decision writes
/// (t-62170): each by its id, the version it asks with now apart from each
/// earlier version a row names — a changed question's answers are never
/// added to the old one's — and another decision's rows not at all.
#[test]
fn each_decision_is_counted_apart_by_version() {
    use zerocode_core::jev::custom::{Answer, Definition, Point, store};
    use zerocode_core::jev::door::ANSWERED_OUTCOME;

    let home = tempfile::tempdir().unwrap();
    let ledgers = tempfile::tempdir().unwrap();
    let mut decision = Definition::new(
        "d-0000000b".to_string(),
        "Release notes".to_string(),
        "Did the product change?".to_string(),
        Answer::YesNo {
            yes: "A visible change.".to_string(),
            no: "No visible change.".to_string(),
        },
        Point::TurnEnd,
    );
    let first = store::create(home.path(), &decision, JevMode::On, 1_000).unwrap();
    decision.question = "Did what a person sees change?".to_string();
    let second = store::edit(home.path(), &decision, 2_000).unwrap();
    assert_ne!(first, second, "a changed question is a new version");
    let now = 10 * MS_PER_DAY + MS_PER_DAY / 2;
    let asked = |id: &str, version: &str, at: i64| {
        asked_by(
            &CUSTOM_DECISIONS,
            json!({"at": at, "decision": id, "definition": version, "outcome": ANSWERED_OUTCOME, "requests": 1}),
        )
    };
    write(
        ledgers.path(),
        CUSTOM_DECISIONS.ledger,
        &[
            asked(&decision.id, &first, now - 3 * MS_PER_DAY),
            asked(&decision.id, &first, now - 2_000),
            asked(&decision.id, &second, now - 1_000),
            asked("d-0000000c", &second, now - 500),
        ],
    );
    let snapshot = read_ledgers::<false>(home.path(), &[ledgers.path().to_path_buf()], None, None, now, 0, 0);
    let reports = custom_reports(home.path(), snapshot.entries, &snapshot.custom_rows, now, 0);
    let counted = |version: &VersionReport| {
        (version.definition.clone(), version.today.requests, version.week.requests, version.latest.is_some())
    };
    assert_eq!(reports.len(), 1, "{reports:?}");
    let report = &reports[0];
    assert_eq!((report.id.as_str(), report.name.as_str(), report.mode), (decision.id.as_str(), "Release notes", JevMode::On));
    assert_eq!(counted(&report.current), (second, 1, 1, true), "the version it asks with now");
    assert_eq!(report.earlier.iter().map(counted).collect::<Vec<_>>(), [(first, 1, 2, true)], "the one before it");
}

/// A raised bound asks the same question (t-107869): the version that moved
/// only its hourly bound counts on with the one before it, while a changed
/// question starts its own and leaves the old ones as earlier versions. The
/// words the decision asks on, and the moments they left out today and over
/// the week, are said beside it.
#[test]
fn a_raised_bound_keeps_its_series_and_the_words_and_left_outs_are_said() {
    use zerocode_core::jev::count;
    use zerocode_core::jev::custom::{store, Answer, AskWhen, Definition, Point};
    use zerocode_core::jev::door::ANSWERED_OUTCOME;

    let home = tempfile::tempdir().unwrap();
    let ledgers = tempfile::tempdir().unwrap();
    let mut decision = Definition::new(
        "d-00000010".to_string(),
        "Deletes".to_string(),
        "Does this command delete files?".to_string(),
        Answer::YesNo { yes: "It deletes files.".to_string(), no: "It deletes nothing.".to_string() },
        Point::BeforeCommand,
    );
    let first = store::create(home.path(), &decision, JevMode::On, 1_000).unwrap();
    decision.max_per_hour = 60;
    let raised = store::edit(home.path(), &decision, 2_000).unwrap();
    assert_ne!(first, raised, "a raised bound is a new version");
    let now = 10 * MS_PER_DAY + MS_PER_DAY / 2;
    let asked = |version: &str, at: i64| {
        asked_by(
            &CUSTOM_DECISIONS,
            json!({"at": at, "decision": decision.id, "definition": version, "outcome": ANSWERED_OUTCOME, "requests": 1}),
        )
    };
    write(
        ledgers.path(),
        CUSTOM_DECISIONS.ledger,
        &[asked(&first, now - 3 * MS_PER_DAY), asked(&first, now - 2_000), asked(&raised, now - 1_000)],
    );
    let said = AskWhen { words: vec!["rm".to_string(), "git clean".to_string()], edited: false };
    store::set_ask_when(home.path(), &decision.id, &said).unwrap();
    let today = count::day_of(now, 0);
    let yesterday = count::day_before(&today).unwrap();
    for day in [&today, &today, &yesterday] {
        count::count_left_out(home.path(), &decision.id, day).unwrap();
    }
    let counted = |version: &VersionReport| {
        (version.definition.clone(), version.today.requests, version.week.requests)
    };

    let snapshot = read_ledgers::<false>(home.path(), &[ledgers.path().to_path_buf()], None, None, now, 0, 0);
    let reports = custom_reports(home.path(), snapshot.entries, &snapshot.custom_rows, now, 0);
    assert_eq!(reports.len(), 1, "{reports:?}");
    let report = &reports[0];
    assert_eq!(counted(&report.current), (raised.clone(), 2, 3), "one series across the raised bound");
    assert!(report.earlier.is_empty(), "{:?}", report.earlier);
    assert_eq!(report.ask_when, said);
    assert_eq!(report.left_out, LeftOut { today: 2, week: 3 });

    decision.question = "Does this command remove anything?".to_string();
    let asked_anew = store::edit(home.path(), &decision, 3_000).unwrap();
    let snapshot = read_ledgers::<false>(home.path(), &[ledgers.path().to_path_buf()], None, None, now, 0, 0);
    let reports = custom_reports(home.path(), snapshot.entries, &snapshot.custom_rows, now, 0);
    let report = &reports[0];
    assert_eq!(counted(&report.current), (asked_anew, 0, 0), "a changed question counts anew");
    assert_eq!(
        report.earlier.iter().map(counted).collect::<Vec<_>>(),
        [(raised, 1, 1), (first, 1, 2)],
        "the old question's versions are earlier ones, the newest first"
    );
}

/// A row a pane's agent asked a decision with (t-106308) — the core's row,
/// `from` naming the agent, written as the window writes it — is counted in
/// the decision's week as zo's own rows are.
#[test]
fn a_panes_row_is_counted_in_its_decisions_week() {
    use zerocode_core::jev::custom::{store, Answer, DecisionRow, Definition, Point};
    use zerocode_core::jev::door::ANSWERED_OUTCOME;
    use zerocode_core::jev::provenance;

    let home = tempfile::tempdir().unwrap();
    let ledgers = tempfile::tempdir().unwrap();
    let decision = Definition::new(
        "d-0000000d".to_string(),
        "Visible".to_string(),
        "Does this change what a person sees?".to_string(),
        Answer::YesNo { yes: "A visible change.".to_string(), no: "No visible change.".to_string() },
        Point::BeforeCommand,
    );
    store::create(home.path(), &decision, JevMode::On, 1_000).unwrap();
    let entry = store::list(home.path()).unwrap().remove(0);
    let now = 10 * MS_PER_DAY + MS_PER_DAY / 2;
    let ledger = ledgers.path().join(CUSTOM_DECISIONS.ledger);
    let written = |from: &str, at: i64| {
        let mut row = DecisionRow::of(
            u64::try_from(at).unwrap(),
            from,
            &entry,
            &decision,
            JevMode::On,
            ANSWERED_OUTCOME,
        );
        row.requests = 1;
        let mut row = serde_json::to_value(row).unwrap();
        if provenance::needs_source(&row) {
            provenance::stamp_for_ledger(&ledger, &mut row);
        }
        row
    };
    write(ledgers.path(), CUSTOM_DECISIONS.ledger, &[written("zo", now - 2_000), written("claude", now - 1_000)]);
    let snapshot = read_ledgers::<false>(home.path(), &[ledgers.path().to_path_buf()], None, None, now, 0, 0);
    let reports = custom_reports(home.path(), snapshot.entries, &snapshot.custom_rows, now, 0);
    assert_eq!(reports.len(), 1, "{reports:?}");
    let current = &reports[0].current;
    assert_eq!((current.today.rows, current.week.rows), (2, 2), "asks today · week, the pane's among them");
    assert_eq!((current.today.requests, current.week.requests), (2, 2), "requests sent");
}

#[test]
fn a_screen_seats_rows_are_counted_across_its_session_folders() {
    // The window's screen seats append beside each walk's evidence:
    // <sessions>/<session>/<ledger>. Counted from every folder, oldest first,
    // and named by the first — never "never asked" with rows on disk.
    let home = tempfile::tempdir().expect("tmp");
    let roots = [home.path().join("nowhere")];
    let sessions = home.path().join("computer-use").join("sessions");
    let seat = &zerocode_core::jev::BROWSER;
    write(
        &sessions.join("20260920-065957-3951"),
        seat.ledger,
        &[asked_by(seat, json!({"at": 10, "outcome": "answered", "elapsedMs": 40, "requests": 1}))],
    );
    write(
        &sessions.join("20260919-040538-16330"),
        seat.ledger,
        &[
            asked_by(seat, json!({"at": 5, "outcome": "no_look"})),
            asked_by(seat, json!({"at": 6, "outcome": "answered", "elapsedMs": 60, "requests": 1})),
        ],
    );
    write(&sessions.join("20260918-000000-1"), "unrelated.txt", &[json!({"at": 1})]);
    let report = one(seat, &roots, Some(&sessions), None, 1_000, 0);
    assert_eq!(report.week.rows, 3, "every session folder's rows");
    assert_eq!(report.week.answered, 2);
    assert_eq!(report.week.p95_ms, Some(60));
    assert_eq!(
        report.found.as_deref(),
        Some(sessions.join("20260919-040538-16330").join(seat.ledger).as_path()),
        "named by the oldest session that has the file"
    );
    assert_eq!(
        one(seat, &roots, None, None, 1_000, 0).found,
        None,
        "without a sessions folder the seat is as unread as before"
    );
    assert!(super::session_ledgers(&home.path().join("missing"), seat.ledger).is_empty());
}

#[test]
fn explicit_providers_do_not_borrow_unscoped_session_history() {
    let home = tempfile::tempdir().expect("tmp");
    let roots = [home.path().join("no-provider-ledger")];
    let sessions = home.path().join("sessions");
    let seat = &zerocode_core::jev::BROWSER;
    write(
        &sessions.join("historical-walk"),
        seat.ledger,
        &[asked_by(seat, json!({"at": 10, "outcome": "answered", "requests": 1}))],
    );
    let local = judgment_provider::Provider {
        kind: judgment_provider::ProviderKind::Local,
        protocol: judgment_provider::Protocol::SystemOne,
        base_url: "http://127.0.0.1:1234".to_string(),
        model: "acme/decision-model".to_string(),
        requires_auth: false,
        connection: None,
    };
    for provider in [local, judgment_provider::Provider::jev(judgment_provider::JEV_DEFAULT_MODEL)] {
        let settings = json!({"smart": {(judgment_provider::SETTINGS_KEY): provider}});
        let report = one(seat, &roots, Some(&sessions), Some(&settings), 1_000, 0);
        assert_eq!(report.week.rows, 0);
        assert_eq!(report.found, None);
    }
}

#[test]
fn a_screen_seat_is_counted_once_when_its_root_ledger_holds_what_a_session_copied() {
    // Both places hold the same rows (§4, decision 3). The root is the one
    // counted: a counter that added them would say a walk that answered
    // thirty-five times answered seventy.
    let home = tempfile::tempdir().expect("tmp");
    let roots = [home.path().join("jev")];
    let sessions = home.path().join("computer-use").join("sessions");
    let seat = &zerocode_core::jev::BROWSER;
    let walk: Vec<Value> = (0..35)
        .map(|n| asked_by(seat, json!({"at": 10 + n, "outcome": "answered", "elapsedMs": 40, "requests": 1, "pressed": true, "agreed": true})))
        .collect();
    write(&roots[0], seat.ledger, &walk);
    write(&sessions.join("20260921-000000-1"), seat.ledger, &walk);

    let report = one(seat, &roots, Some(&sessions), None, 1_000, 0);

    assert_eq!(report.week.rows, walk.len(), "one ledger, counted once");
    assert_eq!(report.found.as_deref(), Some(roots[0].join(seat.ledger).as_path()));
    assert_eq!(report.asked_toward_judgment, walk.len());
}

/// A guard seat zo and the window both ask counts its week by who asked it
/// (t-10916), and the machine's one ledger is the seat's even where a project
/// kept a file of the same name before its rows moved there.
#[test]
fn a_guard_seats_week_is_counted_by_who_asked_it_from_the_machines_ledger() {
    let home = tempfile::tempdir().expect("tmp");
    let machine = home.path().join("jev");
    let project = home.path().join("project-state");
    let seat = &zerocode_core::jev::COMMAND_GUARD;
    let asked = |at: i64, from: &str| {
        asked_by(
            seat,
            json!({"at": at, "outcome": "answered", "elapsedMs": 40, "requests": 1, "from": from}),
        )
    };
    write(&machine, seat.ledger, &[asked(10, "zo"), asked(11, "claude"), asked(12, "claude"), asked(13, "codex")]);
    write(&project, seat.ledger, &[asked(9, "zo")]);

    let report = one(seat, &[machine.clone(), project], None, None, 1_000, 0);

    assert_eq!(report.found.as_deref(), Some(machine.join(seat.ledger).as_path()));
    assert_eq!(report.week.rows, 4);
    assert_eq!(
        report.askers_week,
        BTreeMap::from([("claude".to_string(), 2), ("codex".to_string(), 1), ("zo".to_string(), 1)])
    );
}

/// The machine's place is asked before the project's: a seat whose rows the
/// machine keeps is the same seat whichever project asks.
///
/// The machine's place is the requests folder of zo's config home as the
/// chosen judgment provider files it — the folder itself for Jev, a folder of
/// the provider's own under it otherwise — so the case reads it down the same
/// road instead of assuming the provider this machine happens to have.
#[test]
fn the_machines_place_is_asked_before_the_projects() {
    let _env = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let cwd = Path::new("/w/project");
    let requests = runtime::default_config_home().join(REQUESTS_DIR);
    let roots = ledger_roots(cwd);
    assert!(roots[0].starts_with(&requests), "{roots:?}");
    assert_eq!(roots, [runtime::judgment_evidence_dir(&requests), shadow_ledger_dir(cwd)]);
}

/// The rows a walk writes under `~/.zo/jev` are read by the same counter the
/// orchestration seats' are, and they carry the seat to the line that holds
/// it (§4, decision 3 and 5). A screen seat has no baseline and no pairs
/// (ADR-150), and its act line has no calibration record (t-26584, ③), so
/// the card names that line and draws no rise.
#[test]
fn a_screen_seats_root_ledger_carries_it_to_the_line_that_holds_it_and_the_card_names_it() {
    use zerocode_core::jev::promote::FELL;
    use zerocode_core::jev::summary::TRANSITION;
    let home = tempfile::tempdir().expect("tmp");
    let roots = [home.path().join("jev")];
    let seat = &zerocode_core::jev::BROWSER;
    let wanted = promote::window_wanted_for(seat).expect("a rise line");
    // The oldest few presses left the walk stuck: a label that never says no
    // is not evidence (t-6342).
    let misses = seat.negatives_wanted.expect("a rise line");
    let fell = json!({"at": 1, (TRANSITION.canonical): FELL, "rubricVersions": [seat.rubric_version]});
    let walk: Vec<Value> = std::iter::once(fell)
        .chain((0..wanted).map(|n| {
            asked_by(seat, json!({
                "at": 10 + i64::try_from(n).unwrap_or_default(),
                "outcome": "answered",
                "elapsedMs": 300,
                "requests": 1,
                "pressed": true,
                "agreed": n >= misses,
            }))
        }))
        .collect();
    write(&roots[0], seat.ledger, &walk);
    let settings = json!({
        zerocode_core::jev::SMART_SETTINGS_KEY: { seat.setting: JevMode::Auto.key() }
    });

    let report = one(seat, &roots, None, Some(&settings), 1_000, 0);

    let judged = report.judged.as_ref().expect("a rising seat is judged");
    assert_eq!(judged.window_wanted, wanted, "a screen seat's own width, not routing's");
    assert_eq!(judged.window.asked(), wanted);
    assert_eq!(
        report.verdict(),
        Some(Verdict::Hold(zerocode_core::jev::promote::Line::Calibration {
            miss: zerocode_core::jev::provenance::CalibrationMiss::NoRecord,
        }))
    );
    assert_eq!(report.clears_rise_floor, Some(true));
    assert_eq!(report.rows_to_next_judgment(), Some(JUDGED_EVERY_ROWS), "a full window owes a full cadence");
    // It has not risen yet — nothing has written the transition — so the card
    // still draws it as recording, and says what it is waiting on.
    assert_eq!(report.stand, Stand::Recording);
    assert!(!report.applies);
}

#[test]
fn a_seat_that_never_rises_is_never_asked_to_clear_a_line() {
    let home = tempfile::tempdir().expect("tmp");
    let roots = [home.path().to_path_buf(), home.path().join("other")];
    // `.iter()` and not the table itself: `JEV_USES` is a static array of a
    // `Copy` type, so walking it by value hands out copies and these take a
    // `&'static JevUse`.
    #[allow(clippy::explicit_iter_loop)]
    for seat in zerocode_core::jev::JEV_USES.iter() {
        let answered = [asked_by(seat, json!({"at": 10, "outcome": "answered", "elapsedMs": 1}))];
        write(home.path(), seat.ledger, &answered);
        let row = one(seat, &roots, None, None, 1_000, 0);
        assert_eq!(
            row.clears_rise_floor.is_some(),
            seat.promotes,
            "{} promotes={}",
            seat.id,
            seat.promotes
        );
        assert_eq!(row.rows_to_next_judgment().is_some(), seat.promotes);
    }
}

#[test]
fn a_seat_that_can_rise_has_a_stage_to_time_it() {
    // A rise line with no deadline is a promotion nobody can fail on latency.
    // `.iter()` and not the table itself: `JEV_USES` is a static array of a
    // `Copy` type, so walking it by value hands out copies and these take a
    // `&'static JevUse`.
    #[allow(clippy::explicit_iter_loop)]
    for seat in zerocode_core::jev::JEV_USES.iter() {
        assert_eq!(
            deadline_ms_for(seat).is_some(),
            seat.promotes,
            "{} promotes={} deadline={:?}",
            seat.id,
            seat.promotes,
            deadline_ms_for(seat)
        );
    }
}

#[test]
fn a_seat_starts_recording_and_a_rise_row_in_its_own_ledger_makes_it_act() {
    use zerocode_core::jev::promote::{ROSE, Stand};
    use zerocode_core::jev::summary::TRANSITION;
    let home = tempfile::tempdir().expect("tmp");
    let roots = [home.path().to_path_buf()];
    let seat = &zerocode_core::jev::ZO_STEP_EFFORT;
    let auto = zerocode_core::jev::fixtures::selected(json!({ "smart": { seat.setting: "auto" } }));

    let answered = asked_by(seat, json!({"at": 1, "outcome": "answered", "elapsedMs": 5}));
    write(home.path(), seat.ledger, std::slice::from_ref(&answered));
    let quiet = one(seat, &roots, None, Some(&auto), 1_000, 0);
    assert_eq!(quiet.stand, Stand::Recording);
    assert!(!quiet.applies, "auto starts recording");

    write(home.path(), seat.ledger, &[answered.clone(), rise_of(seat, 2)]);
    let raised = one(seat, &roots, None, Some(&auto), 1_000, 0);
    assert_eq!(raised.stand, Stand::Applying);
    assert!(raised.applies, "a rise its own ledger recorded makes auto act");

    // A rise the judge wrote before transitions named a rubric was decided
    // under the first rubric (t-6877): not this seat's, which asks the
    // second — it records until its own words have earned their place.
    write(home.path(), seat.ledger, &[answered, json!({"at": 2, (TRANSITION.canonical): ROSE})]);
    let older = one(seat, &roots, None, Some(&auto), 1_000, 0);
    assert_eq!(older.stand, Stand::Recording, "a rise under other words is not this seat's");
    assert!(!older.applies);
}

#[test]
fn a_thin_window_holds_and_says_which_line_it_is_short_of() {
    use zerocode_core::jev::promote::{Line, Stand, Verdict};
    let home = tempfile::tempdir().expect("tmp");
    let roots = [home.path().to_path_buf()];
    let seat = &zerocode_core::jev::ZO_STEP_EFFORT;
    write(home.path(), seat.ledger, &[asked_by(seat, json!({"at": 1, "outcome": "answered", "elapsedMs": 5}))]);
    let row = one(seat, &roots, None, None, 1_000, 0);
    assert!(matches!(row.verdict(), Some(Verdict::Hold(Line::TooFewRows { rows: 1, .. }))));

    // Recall rises too now (t-5806), on its own labels: an empty ledger is a
    // window short of every row, not a seat nobody judges.
    let quiet = one(&zerocode_core::jev::RECALL, &roots, None, None, 1_000, 0);
    assert!(matches!(quiet.verdict(), Some(Verdict::Hold(Line::TooFewRows { rows: 0, .. }))), "{:?}", quiet.verdict());
    // An orchestration seat is judged by the table on its own rows: thin here.
    // The agent choice starts acting (t-11989), and a thin window is a line
    // that only holds, so the acting seat keeps rather than holding.
    write(
        home.path(),
        zerocode_core::jev::SUMMON.ledger,
        &[asked_by(&zerocode_core::jev::SUMMON, json!({"at": 1, "outcome": "answered", "elapsedMs": 5, "agreed": true}))],
    );
    let summon = one(&zerocode_core::jev::SUMMON, &roots, None, None, 1_000, 0);
    assert_eq!(summon.stand, Stand::Applying);
    assert_eq!(summon.verdict(), Some(Verdict::Keep));
    assert_eq!(summon.judged.as_ref().map(|judged| judged.agreement.compared), Some(1));
}

/// A judgment of zo's step seat, as its writer names one: the turn's attempt
/// and the step it was asked at.
fn answered(at: i64) -> Value {
    asked_by(
        &zerocode_core::jev::ZO_STEP_EFFORT,
        json!({"at": at, "attempt": "s@1", "step": at, "outcome": "answered", "elapsedMs": 400, "requests": 1}),
    )
}

#[test]
fn the_screen_and_the_judge_read_one_window() {
    // The summary once judged the week with no labels while the judge judged
    // the last twenty with them, and the two could say different things of
    // the same file. The seat's report now carries the judge's own reading.
    let home = tempfile::tempdir().expect("tmp");
    let roots = [home.path().to_path_buf()];
    let seat = &zerocode_core::jev::ZO_STEP_EFFORT;
    let label = |step: i64| {
        json!({"at": 100 + step, "label": format!("s@1:{step}"), "attempt": "s@1", "step": step + 1, "agreed": true, "labelSource": "executed"})
    };
    let rows: Vec<Value> = (0..30).map(answered).chain((0..30).map(label)).collect();
    write(home.path(), seat.ledger, &rows);
    let report = one(seat, &roots, None, None, i64::MAX / 2, 0);
    let judged = report.judged.as_ref().expect("the step seat is judged");
    assert_eq!(Some(judged.clone()), promote::judge_seat(seat, &rows));
    assert_eq!(judged.window.rows, 30, "a label was counted as a request");
    assert_eq!(judged.agreement.compared, 30);
    assert_eq!(report.asked_toward_judgment, 30);
    assert_eq!(
        report.rows_to_next_judgment(),
        promote::rows_to_next_judgment(seat, 30),
        "cadence counts every request, not the week's"
    );
    assert_eq!(report.verdict(), judged.verdict.into());
}

#[test]
fn a_seat_reads_its_standing_from_the_ledger_it_writes() {
    use zerocode_core::jev::promote::{FELL, ROSE};
    use zerocode_core::jev::summary::TRANSITION;
    let work = tempfile::tempdir().expect("tmp");
    let seat = &zerocode_core::jev::ZO_STEP_EFFORT;
    let ledger = work.path().join(seat.ledger);
    assert!(!raised_in(seat, &ledger), "a seat with no ledger has never risen");
    let fall = json!({"at": 2, (TRANSITION.canonical): FELL, "rubricVersions": [seat.rubric_version]});
    // A rise the judge wrote before transitions named a rubric is the first
    // rubric's and not this seat's (t-6877), and a request of newer words
    // after the rise puts the seat behind its own series, recording.
    let unnamed = json!({"at": 1, (TRANSITION.canonical): ROSE});
    let newer = json!({"at": 2, "outcome": "answered", "elapsedMs": 5, "rubricVersion": seat.rubric_version + 1});
    for (rows, raised, why) in [
        (vec![rise_of(seat, 1)], true, "its own rise"),
        (vec![rise_of(seat, 1), fall], false, "a fall takes it back"),
        (vec![unnamed], false, "a rise under the first rubric is not the second's"),
        (vec![rise_of(seat, 1), newer], false, "a rollback starts recording"),
    ] {
        write(work.path(), seat.ledger, &rows);
        assert_eq!(raised_in(seat, &ledger), raised, "{why}");
    }
}

/// The step seat's ledger holding `rows`, under `home`.
fn ledger_with(home: &std::path::Path, rows: &[Value]) -> PathBuf {
    let seat = &zerocode_core::jev::ZO_STEP_EFFORT;
    write(home, seat.ledger, rows);
    home.join(seat.ledger)
}

/// And the first judgment waits for the window the seat's own floor can be
/// cleared on, not for the cadence alone: a verdict read off a window
/// arithmetic has already decided cannot be full has one thing it can say.
#[test]
fn the_lines_are_judged_once_a_window_and_not_at_the_end_of_every_turn() {
    let work = tempfile::tempdir().expect("tmp");
    let wanted = i64::try_from(
        promote::window_wanted_for(&zerocode_core::jev::ZO_STEP_EFFORT).expect("the step seat rises"),
    )
    .expect("a window fits");
    let short: Vec<Value> = (0..wanted - 1).map(answered).collect();
    let ledger = ledger_with(work.path(), &short);
    assert_eq!(
        super::super::step_effort::judge_ledger(&ledger, 9),
        None,
        "a window one row short was judged anyway"
    );
    let full: Vec<Value> = (0..wanted).map(answered).collect();
    let ledger = ledger_with(work.path(), &full);
    assert!(
        super::super::step_effort::judge_ledger(&ledger, 9).is_some(),
        "a full window was not judged"
    );
}

#[test]
fn a_verdict_that_changed_nothing_writes_nothing_down() {
    let work = tempfile::tempdir().expect("tmp");
    let wanted = i64::try_from(
        promote::window_wanted_for(&zerocode_core::jev::ZO_STEP_EFFORT).expect("the step seat rises"),
    )
    .expect("a window fits");
    let full: Vec<Value> = (0..wanted).map(answered).collect();
    let ledger = ledger_with(work.path(), &full);
    let before = fs::read_to_string(&ledger).expect("read");
    // Clean rows, but nobody has labelled anything: §4 holds, and a hold is
    // not news.
    assert!(matches!(
        super::super::step_effort::judge_ledger(&ledger, 9),
        Some(zerocode_core::jev::promote::Verdict::Hold(_))
    ));
    assert_eq!(fs::read_to_string(&ledger).expect("read"), before, "a hold was written down");
}

#[test]
fn three_fallbacks_in_a_row_take_an_acting_seat_back_without_waiting_for_a_window() {
    use zerocode_core::jev::promote::{FELL, FALLBACKS_THAT_END_IT, Verdict};
    let work = tempfile::tempdir().expect("tmp");
    let seat = &zerocode_core::jev::ZO_STEP_EFFORT;
    let mut rows: Vec<Value> = vec![rise_of(seat, 1)];
    rows.extend((0..i64::from(FALLBACKS_THAT_END_IT)).map(|at| {
        asked_by(seat, json!({"at": 10 + at, "outcome": "timeout", "elapsedMs": 1_500, "requests": 1}))
    }));
    let ledger = ledger_with(work.path(), &rows);
    // Three requests, not twenty: the rule that ends it does not wait.
    let verdict = super::super::step_effort::judge_ledger(&ledger, 99);
    assert!(
        matches!(verdict, Some(Verdict::Fall(_))),
        "an acting seat kept acting through three fallbacks: {verdict:?}"
    );
    let written = fs::read_to_string(&ledger).expect("read");
    assert!(written.contains(FELL), "the fall was not written down");
    assert!(!raised_in(seat, &ledger), "the seat is still standing after its fall");
}

#[test]
fn a_recording_seat_is_not_ended_by_fallbacks_it_never_acted_on() {
    use zerocode_core::jev::promote::FALLBACKS_THAT_END_IT;
    let work = tempfile::tempdir().expect("tmp");
    let rows: Vec<Value> = (0..i64::from(FALLBACKS_THAT_END_IT) + 2)
        .map(|at| asked_by(&zerocode_core::jev::ZO_STEP_EFFORT, json!({"at": at, "outcome": "timeout", "elapsedMs": 1_500})))
        .collect();
    let ledger = ledger_with(work.path(), &rows);
    assert_eq!(
        super::super::step_effort::judge_ledger(&ledger, 9),
        None,
        "a seat that never rose was taken back from somewhere it had not been"
    );
}

#[test]
fn a_windows_cost_is_read_from_the_judgment_rate_and_not_the_chat_table() {
    // The two tables are kept apart on purpose: a judgment bills input only
    // and is never a chat model a route could pick. Asked of the chat
    // table this answered `None` for every seat, and the card drew no cost at
    // all against a price written down since the launch post.
    let rate = api::systemone_rate(api::SYSTEMONE_MODEL).expect("the judgment rate is written down");
    let alias = api::SYSTEMONE_MODEL;
    assert_eq!(super::cost_of(0, alias), Some(0.0), "no tokens is no cost, not an unpriced seat");
    let million = super::cost_of(1_000_000, alias).expect("priced");
    assert!((million - rate.input).abs() < 1e-12, "a million tokens is one unit of the rate");
    let some = super::cost_of(14_145, alias).expect("priced");
    assert!(some > 0.0 && some < million, "{some} is not between nothing and a million tokens");
    // A pinned version is the id the seat asks with, and bills at its
    // family's row (t-6187); a dated id nobody wrote down stays unpriced.
    assert_eq!(super::cost_of(1_000_000, "jev-1.13.0"), Some(million));
    assert_eq!(super::cost_of(1_000_000, "jev-2026-09-15"), None);
    assert_eq!(
        api::model_price(api::SYSTEMONE_MODEL),
        None,
        "the chat table now names the judgment model — say which table costs come from",
    );
}

#[test]
fn sent_requests_without_usage_do_not_report_a_zero_bill() {
    let home = tempfile::tempdir().expect("a ledger root");
    let seat = &zerocode_core::jev::NOTIFY;
    write(
        home.path(),
        seat.ledger,
        &[asked_by(seat, json!({"at": 10, "outcome": "answered", "requests": 1}))],
    );
    let report = one(seat, &[home.path().to_path_buf()], None, None, 1_000, 0);
    assert_eq!(report.cost_usd, None);
}

/// The trend's buckets: today and the six days before it in the person's
/// zone, oldest first, each counted by the week's counter over its own rows
/// — a row at 23:59:59.999 belongs to its day and the next millisecond to
/// the next (docs/design/jev-dashboard-and-perfection-20260921.md §2 (c)).
#[test]
fn a_seats_days_are_seven_local_days_counted_by_the_weeks_own_counter() {
    let offset = 9 * 3_600;
    let now_ms = 1_789_700_000_000;
    let today = start_of_day_ms(now_ms, offset);
    let rows = [
        json!({"at": today - 1, "outcome": "answered", "elapsedMs": 300, "agreed": true}),
        json!({"at": today, "outcome": "answered", "elapsedMs": 100}),
        json!({"at": today + 5, "outcome": "not_consented"}),
        json!({"at": today - 6 * MS_PER_DAY + 10, "outcome": "answered", "elapsedMs": 50, "agreed": false}),
        json!({"at": today - 7 * MS_PER_DAY, "outcome": "answered", "elapsedMs": 999}),
        json!({"at": today + 3, "label": "k", "agreed": false, "labelSource": "executed"}),
    ];
    let days = days_of(&rows.iter().collect::<Vec<_>>(), now_ms, offset);
    assert_eq!(days.len(), usize::try_from(WINDOW_DAYS).expect("days"));
    assert_eq!(days.last().expect("today").start_ms, today);
    assert_eq!(days[0].start_ms, today - 6 * MS_PER_DAY, "oldest first");
    let last = days.last().expect("today");
    assert_eq!((last.tally.rows, last.tally.answered, last.tally.refused), (2, 1, 1));
    assert_eq!(last.tally.p50_ms, Some(100));
    assert_eq!((last.agreement.compared, last.agreement.agreed), (1, 0), "a label row counts on its own day");
    let yesterday = &days[5];
    assert_eq!(yesterday.tally.rows, 1, "the millisecond before midnight is yesterday's");
    assert_eq!((yesterday.agreement.compared, yesterday.agreement.agreed), (1, 1));
    assert_eq!((days[0].tally.rows, days[0].agreement.compared), (1, 1));
    assert!(days.iter().all(|day| day.tally.p50_ms != Some(999)), "a row past the week is in no day");
}

/// The recent list rides the same rows the numbers were counted from, only
/// when asked, newest first, with the label a later row left.
#[test]
fn the_recent_list_is_read_from_the_same_rows_and_only_when_asked() {
    let home = tempfile::tempdir().expect("tmp");
    let roots = [home.path().to_path_buf()];
    let seat = &zerocode_core::jev::STALL;
    let key = "dp-1@5";
    write(
        home.path(),
        seat.ledger,
        &[
            asked_by(seat, json!({"at": 5, "stall": key, "dispatch": "dp-1", "worker": "w-2", "outcome": "answered", "elapsedMs": 40,
                   "requests": 1, "chosen": "waiting_on_person", "confidence": 0.7})),
            asked_by(seat, json!({"at": 6, "stall": "dp-3@6", "outcome": "not_consented", "requests": 0})),
            json!({"at": 9, "label": key, "dispatch": "dp-1", "worker": "w-2", "followed": "worker_done", "agreed": false}),
        ],
    );
    let quiet = one(seat, &roots, None, None, 1_000, 0);
    assert!(quiet.recent.is_empty(), "the card's ask lists nothing");
    assert_eq!(quiet.week.rows, 2);

    let asked = read_ledgers::<false>(home.path(), &roots, None, None, 1_000, 0, 5).seats;
    let stall = asked.iter().find(|row| row.id == seat.id).expect("stall");
    assert_eq!(stall.week.rows, 2, "the same count");
    assert_eq!(stall.recent.len(), 2);
    assert_eq!(stall.recent[0].at, 6, "newest first");
    assert_eq!(stall.recent[0].outcome, "not_consented");
    let labelled = &stall.recent[1];
    assert_eq!(labelled.answered, json!("waiting_on_person"));
    assert_eq!(labelled.followed.as_deref(), Some("worker_done"));
    assert_eq!(labelled.agreed, Some(false));
    assert_eq!(labelled.asked.get("worker"), Some(&json!("w-2")));
    let one_row = read_ledgers::<false>(home.path(), &roots, None, None, 1_000, 0, 1).seats;
    assert_eq!(one_row.iter().find(|row| row.id == seat.id).expect("stall").recent.len(), 1);
    for other in asked.iter().filter(|row| row.id != seat.id) {
        assert!(other.recent.is_empty(), "{} has no rows to list", other.id);
        assert_eq!(other.days.len(), usize::try_from(WINDOW_DAYS).expect("days"), "{} still carries its days", other.id);
    }
}

/// One reader of a seat's rows: the numbers, the days and the recent list
/// are read from the file `rows_of` names, and a screen seat's session
/// copies are read only when the root has no file.
#[test]
fn rows_of_names_the_root_first_and_the_session_copies_only_without_it() {
    let home = tempfile::tempdir().expect("tmp");
    let roots = [home.path().join("jev")];
    let sessions = home.path().join("sessions");
    let seat = &zerocode_core::jev::BROWSER;
    write(&sessions.join("20260921-000000-1"), seat.ledger, &[json!({"at": 1, "outcome": "answered"})]);
    let (found, rows) = rows_of(seat, &roots, Some(&sessions));
    assert_eq!(found.as_deref(), Some(sessions.join("20260921-000000-1").join(seat.ledger).as_path()));
    assert_eq!(rows.len(), 1);
    write(&roots[0], seat.ledger, &[json!({"at": 2, "outcome": "answered"}), json!({"at": 3, "outcome": "answered"})]);
    let (found, rows) = rows_of(seat, &roots, Some(&sessions));
    assert_eq!(found.as_deref(), Some(roots[0].join(seat.ledger).as_path()));
    assert_eq!(rows.len(), 2, "the root's rows, not the root's and the copies'");
    assert_eq!(rows_of(seat, &roots[..0], None), (None, Vec::new()));
}

/// A seat's week of marks is counted beside its judged window (t-5806): the
/// recall seat's labels — each naming the request it grades by its query
/// and notes and the time it was asked, as the seat's writer names it
/// (t-6877) — are its agreement in both; the window keeps the mark of an
/// old request it still holds, and the week does not.
#[test]
fn a_seats_week_of_marks_is_counted_beside_its_judged_window() {
    use zerocode_core::jev::promote::{Agreement, Line, Verdict};
    let home = tempfile::tempdir().expect("tmp");
    let roots = [home.path().to_path_buf()];
    let seat = &zerocode_core::jev::RECALL;
    let old = -1_000_000_000_000_i64;
    write(
        home.path(),
        seat.ledger,
        &[
            // Older than the week, still in the window: its mark is the
            // window's and not the week's.
            json!({"at": old, "query": 5, "notes": 6, "outcome": "answered", "elapsed_ms": 5, "applied": true}),
            json!({"at": old + 1, "label": "5:6", "requestAt": old, "query": 5, "notes": 6, "applied": true, "agreed": false, "labelSource": "executed"}),
            json!({"at": 1, "query": 1, "notes": 2, "outcome": "answered", "elapsed_ms": 5, "applied": false}),
            json!({"at": 2, "query": 3, "notes": 4, "outcome": "answered", "elapsed_ms": 5, "applied": true}),
            json!({"at": 3, "label": "1:2", "requestAt": 1, "query": 1, "notes": 2, "applied": false, "agreed": true, "rank": 0, "labelSource": "executed"}),
            json!({"at": 4, "label": "3:4", "requestAt": 2, "query": 3, "notes": 4, "applied": true, "agreed": false, "labelSource": "executed"}),
        ],
    );
    let report = one(seat, &roots, None, None, 1_000, 0);
    assert!(matches!(report.verdict(), Some(Verdict::Hold(Line::TooFewRows { rows: 3, .. }))), "{:?}", report.verdict());
    assert_eq!(report.judged.as_ref().map(|judged| judged.agreement), Some(Agreement { compared: 3, agreed: 1, ..Agreement::default() }));
    assert_eq!(report.agreement_week, Agreement { compared: 2, agreed: 1, ..Agreement::default() });
    assert_eq!((report.week.rows, report.asked_toward_judgment), (2, 3), "a label was counted as a request");
}

/// The card counts the series the judge reads (t-6877, astra §4): the
/// guard's older words' window, marks and rise on the ledger and twenty
/// requests of the words its row asks today — the countdown, the verdict,
/// the version and the standing on the card are today's words', from the
/// one reader the judge uses, whatever version the row asks.
#[test]
fn the_dashboard_counts_the_same_series_the_judge_reads() {
    use zerocode_core::jev::promote::{window_wanted_for, Line, Stand, Verdict, ROSE};
    use zerocode_core::jev::summary::TRANSITION;
    let seat = &zerocode_core::jev::TOOL_TEXT_GUARD;
    let (today, before) = (seat.rubric_version, seat.rubric_version - 1);
    let wanted = window_wanted_for(seat).expect("the guard rises");
    let wanted_at = i64::try_from(wanted).expect("fits");
    let request = |at: i64, judged: i64, rubric: u32, outcome: &str| {
        json!({"at": at, "judged": judged, "rubricVersion": rubric, "model": "jev-1.13.0", "outcome": outcome, "elapsedMs": 400, "requests": 1})
    };
    let mut rows: Vec<Value> = (0..wanted_at).map(|n| request(n, 1 + n, before, "answered")).collect();
    rows.extend((0..40).map(|n| json!({"kind": "label", "at": wanted_at + n, "label": (1 + n).to_string(), "agreed": n >= 3, "baselineAgreed": n % 2 == 0})));
    rows.push(json!({"at": 5_000, (TRANSITION.canonical): ROSE, "rubricVersions": [before]}));
    rows.extend((0..20).map(|n| request(10_000 + n, 1_000 + n, today, "answered")));
    let home = tempfile::tempdir().expect("tmp");
    write(home.path(), seat.ledger, &rows);
    let roots = [home.path().to_path_buf()];
    let auto = json!({ "smart": { seat.setting: "auto" } });
    let report = one(seat, &roots, None, Some(&auto), 20_000, 0);
    assert_eq!(report.asked_toward_judgment, 20, "today's twenty, not the whole ledger");
    assert_eq!(report.rows_to_next_judgment(), Some(wanted - 20));
    assert_eq!(
        report.verdict(),
        Some(Verdict::Hold(Line::TooFewRows { rows: 20, wanted })),
        "{:?}",
        report.judged
    );
    assert_eq!(report.judged.as_ref().map(|judged| judged.agreement.compared), Some(0));
    assert_eq!((report.model.as_deref(), report.cut.as_deref()), (Some("jev-1.13.0"), None));
    assert_eq!(report.stand, Stand::Recording, "the older words' rise is not today's");
    assert!(!report.applies);
}

/// A seat's judge reads the series of the words it asks now and stands on
/// nothing older (t-6877): a full window under the rubric before and the rise
/// the judge once wrote for it, then twenty requests under today's — the
/// judge is not due (twenty are not a window), asked anyway the seat holds on
/// the twenty, and its standing says recording. The same window filled says
/// something of its own again.
#[test]
fn the_judge_reads_the_current_rubrics_series_and_stands_on_nothing_older() {
    use zerocode_core::jev::promote::{judge_seat, window_wanted_for, Line, Verdict, ROSE};
    use zerocode_core::jev::summary::TRANSITION;
    let seat = &zerocode_core::jev::ZO_STEP_EFFORT;
    let wanted = i64::try_from(window_wanted_for(seat).expect("the step seat rises")).expect("fits");
    let older = |at: i64| {
        let mut row = answered(at);
        row["rubricVersion"] = json!(seat.rubric_version - 1);
        row
    };
    let mut rows: Vec<Value> = (0..wanted).map(older).collect();
    rows.push(json!({"at": wanted, (TRANSITION.canonical): ROSE}));
    rows.extend((0..20).map(|n| answered(1_000 + n)));
    let work = tempfile::tempdir().expect("tmp");
    let ledger = ledger_with(work.path(), &rows);
    assert_eq!(
        super::super::step_effort::judge_ledger(&ledger, 9),
        None,
        "twenty of today's rubric are not a window, whatever the one before left"
    );
    let verdict = judge_seat(seat, &rows).expect("judged").verdict;
    assert!(matches!(verdict, Verdict::Hold(Line::TooFewRows { rows: 20, .. })), "{verdict:?}");
    assert!(!raised_in(seat, &ledger), "the older rubric's rise is not today's");

    rows.extend((20..wanted).map(|n| answered(1_000 + n)));
    let ledger = ledger_with(work.path(), &rows);
    let verdict = super::super::step_effort::judge_ledger(&ledger, 9).expect("due on its own window");
    assert!(!matches!(verdict, Verdict::Keep | Verdict::Hold(Line::TooFewRows { .. })), "{verdict:?}");
}

/// A recall label naming no time does not overwrite the one naming its
/// asking, at the card and the judge the recall seat is read by (t-6877
/// round 3, astra R1b — their four rows): the same words asked twice under
/// one rubric and answered by one version are two askings; the label naming
/// the second asking's time is its one comparison, and the label written
/// after it naming no time grades neither asking.
#[test]
fn a_recall_label_naming_no_time_does_not_overwrite_the_one_naming_its_asking() {
    use zerocode_core::jev::promote::Agreement;
    let home = tempfile::tempdir().expect("tmp");
    let roots = [home.path().to_path_buf()];
    let seat = &zerocode_core::jev::RECALL;
    let asking = |at: i64| {
        asked_by(seat, json!({"at": at, "outcome": "answered", "requests": 1, "elapsedMs": 1, "query": 7, "notes": 9, "model": "M"}))
    };
    write(
        home.path(),
        seat.ledger,
        &[
            asking(10),
            asking(20),
            json!({"at": 21, "label": "7:9", "requestAt": 20, "agreed": false, "baselineAgreed": true, "labelSource": "executed"}),
            json!({"at": 22, "label": "7:9", "agreed": true, "baselineAgreed": false, "labelSource": "executed"}),
        ],
    );
    let report = one(seat, &roots, None, None, 1_000, 0);
    assert_eq!(
        report.judged.as_ref().map(|judged| judged.agreement),
        Some(Agreement { compared: 1, agreed: 0, baseline_compared: 1, baseline_agreed: 1, not_compared: 0, proxied: 0 }),
        "the label naming 20 stands, and the one naming no time grades neither asking"
    );
}


#[test]
fn the_dashboard_counts_the_current_edited_question_without_borrowing_default_evidence() {
    use zerocode_core::jev::{PLACEMENT, builtin};
    let home = tempfile::tempdir().unwrap();
    let edit = builtin::Decision { question: Some("A saved question".into()), mode: Some("shadow".into()), ..builtin::Decision::default() };
    let settings = json!({"smart":{(builtin::SETTING):{(PLACEMENT.id):edit}}});
    let rubric = builtin::in_root(&settings, PLACEMENT.id).unwrap().rubric(PLACEMENT.rubric_version).unwrap();
    let rows = [
        json!({"at":10,"outcome":"answered","requests":1,"model":"fixture-model","rubricVersion":PLACEMENT.rubric_version}),
        json!({"at":20,"outcome":"answered","requests":1,"model":"fixture-model","rubricVersion":PLACEMENT.rubric_version,(builtin::RUBRIC_KEY):rubric}),
    ];
    write(home.path(), PLACEMENT.ledger, &rows);
    let report = one(&PLACEMENT, &[home.path().to_path_buf()], None, Some(&settings), 30, 0);
    assert_eq!(report.week.rows, 1);
    assert_eq!(report.mode, JevMode::Shadow);
    assert!(report.judged.is_none());
    let restored = one(&PLACEMENT, &[home.path().to_path_buf()], None, None, 30, 0);
    assert_eq!(restored.week.rows, 0);
}

#[test]
fn google_decision_cost_requires_the_official_endpoint_a_catalog_rate_and_complete_usage() {
    let home = tempfile::tempdir().unwrap();
    let seat = &CUSTOM_DECISIONS;
    let roots = [home.path().to_path_buf()];
    let google = "https://generativelanguage.googleapis.com/v1beta";
    let report = |url: &str, model: &str| {
        let settings = json!({"smart": {(judgment_provider::SETTINGS_KEY): {
            "kind": "remote", "protocol": "gemini_decisions", "baseUrl": url, "requiresAuth": true, "model": model
        }}});
        one(seat, &roots, None, Some(&settings), 1_000, 0).cost_usd
    };
    let metered = asked_by(seat, json!({"at": 10, "outcome": "answered", "requests": 1, "inputTokens": 1_000_000}));
    write(home.path(), seat.ledger, std::slice::from_ref(&metered));
    let model = "gemini-decision-2";
    assert_eq!(report(google, model), Some(api::systemone_rate(model).unwrap().input));
    assert_eq!(report("https://proxy.example.com/v1beta", model), None);
    assert_eq!(report(google, "gemini-decision-unknown"), None);
    assert_eq!(report(google, api::SYSTEMONE_MODEL), None);
    write(home.path(), seat.ledger, &[metered, asked_by(seat, json!({"at": 20, "outcome": "timeout", "requests": 1}))]);
    assert_eq!(report(google, model), None);
}

#[test]
fn custom_decisions_merges_rows_across_all_roots() {
    let provider_root = tempfile::tempdir().expect("provider root");
    let workspace_root = tempfile::tempdir().expect("workspace root");
    write(
        provider_root.path(),
        CUSTOM_DECISIONS.ledger,
        &[json!({"at": 100, "outcome": "answered", "requests": 1, "rubricVersion": CUSTOM_DECISIONS.rubric_version})],
    );
    write(
        workspace_root.path(),
        CUSTOM_DECISIONS.ledger,
        &[json!({"at": 200, "outcome": "answered", "requests": 1, "rubricVersion": CUSTOM_DECISIONS.rubric_version})],
    );
    let roots = [provider_root.path().to_path_buf(), workspace_root.path().to_path_buf()];
    let report = one(&CUSTOM_DECISIONS, &roots, None, None, 500, 0);
    assert_eq!(report.week.rows, 2, "must merge custom-decisions rows across all roots");
}
