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
    write(
        home.path(),
        zerocode_core::jev::ROUTING.ledger,
        &[asked_by(&zerocode_core::jev::ROUTING, json!({"at": 10, "outcome": "answered", "elapsedMs": 40, "requests": 1}))],
    );
    let seats: Vec<SeatReport> = zerocode_core::jev::JEV_USES
        .iter()
        .map(|seat| one(seat, &roots, None, None, 1_000, 0))
        .collect();
    assert_eq!(seats.len(), zerocode_core::jev::JEV_USES.len());
    let routing = seats.iter().find(|seat| seat.id == "routing").expect("routing");
    assert_eq!(routing.week.rows, 1);
    assert!(routing.found.is_some());
    assert_eq!(routing.rise_floor_permille, zerocode_core::jev::ROUTING.answer_floor_permille);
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
    let seat = &zerocode_core::jev::ROUTING;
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
    let seat = &zerocode_core::jev::ROUTING;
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

/// A routing row as the executor writes one, with the probe's answer beside
/// the judgment's.
fn compared(at: i64, jev: [&str; 3], probe: Option<[&str; 3]>) -> Value {
    let axis = |choice: &str| json!({"choice": choice, "probabilities": {}, "confidence": 0.9});
    let mut row = json!({
        "at": at, "task": format!("{at:016x}"),
        "rubricVersion": zerocode_core::jev::questions::ROUTING_RUBRIC_VERSION, "outcome": "answered",
        "elapsedMs": 400, "retries": 0, "cached": false, "requests": 1,
        "jev": {"complexity": axis(jev[0]), "risk": axis(jev[1]), "intent": axis(jev[2])},
    });
    row["probe"] = probe.map_or_else(
        || json!("timeout"),
        |probe| json!({"complexity": probe[0], "risk": probe[1], "intent": probe[2], "confidence": "high"}),
    );
    row
}

#[test]
fn agreement_is_one_comparison_per_axis_where_both_readers_answered() {
    use zerocode_core::jev::promote::Agreement;
    let rows = [
        compared(1, ["large", "low", "analysis"], Some(["large", "low", "analysis"])),
        compared(2, ["large", "high", "other"], Some(["trivial", "low", "other"])),
        compared(3, ["small", "low", "other"], None),
        json!({"at": 4, "outcome": "no_key"}),
    ];
    let held: Vec<&Value> = rows.iter().collect();
    assert_eq!(
        super::super::decision_shadow::agreement_in(&held),
        Agreement { compared: 6, agreed: 4, ..Agreement::default() },
        "two rows both answered (six axes, four the same); a timeout and a refusal compare nothing"
    );
    assert_eq!(super::super::decision_shadow::agreement_in(&[]), Agreement::default());
}

#[test]
fn the_screen_and_the_judge_read_one_window() {
    // The summary once judged the week with no labels while the judge judged
    // the last twenty with them, and the two could say different things of
    // the same file. The seat's report now carries the judge's own reading.
    let home = tempfile::tempdir().expect("tmp");
    let roots = [home.path().to_path_buf()];
    let seat = &zerocode_core::jev::ROUTING;
    let rows: Vec<Value> = (0..30)
        .map(|at| compared(at, ["large", "low", "analysis"], Some(["large", "low", "analysis"])))
        .collect();
    write(home.path(), seat.ledger, &rows);
    let report = one(seat, &roots, None, None, i64::MAX / 2, 0);
    let judged = report.judged.as_ref().expect("the routing seat is judged");
    assert_eq!(Some(judged.clone()), super::super::decision_shadow::judge_rows(&rows));
    assert_eq!(judged.window.rows, 30, "the window is the last rows the floor can be cleared on");
    assert_eq!(judged.agreement.compared, 90);
    assert_eq!(report.asked_toward_judgment, 30);
    assert_eq!(
        report.rows_to_next_judgment(),
        promote::rows_to_next_judgment(&zerocode_core::jev::ROUTING, 30),
        "cadence counts every request, not the week's"
    );
    assert_eq!(report.verdict(), judged.verdict.into());
}

#[test]
fn the_routing_seat_reads_its_standing_from_the_ledger_it_writes() {
    use zerocode_core::jev::promote::{FELL, ROSE};
    use zerocode_core::jev::summary::TRANSITION;
    let work = tempfile::tempdir().expect("tmp");
    let ledger = work.path().join(zerocode_core::jev::ROUTING.ledger);

    let seat = &zerocode_core::jev::ROUTING;
    assert!(
        !super::super::decision_shadow::raised_at(&ledger),
        "a seat with no ledger has never risen"
    );
    fs::write(&ledger, format!("{}\n", rise_of(seat, 1))).expect("write");
    assert!(super::super::decision_shadow::raised_at(&ledger));
    fs::write(
        &ledger,
        format!("{}\n{}\n", rise_of(seat, 1), json!({"at": 2, (TRANSITION.canonical): FELL, "rubricVersions": [seat.rubric_version]})),
    )
    .expect("write");
    assert!(!super::super::decision_shadow::raised_at(&ledger), "a fall takes it back");
    // The routing seat's own door (t-6877): a rise the judge wrote before
    // transitions named a rubric is the first rubric's and not this seat's,
    // and a rise naming other words is not either.
    fs::write(&ledger, format!("{}\n", json!({"at": 1, (TRANSITION.canonical): ROSE}))).expect("write");
    assert!(!super::super::decision_shadow::raised_at(&ledger), "a rise under the first rubric is not the second's");
    fs::write(&ledger, format!("{}\n", json!({"at": 1, (TRANSITION.canonical): ROSE, "rubricVersions": [1]}))).expect("write");
    assert!(!super::super::decision_shadow::raised_at(&ledger), "a rise naming other words");
    fs::write(&ledger, format!("{}\n", json!({"at": 1, (TRANSITION.canonical): ROSE, "rubricVersions": "2"}))).expect("write");
    assert!(!super::super::decision_shadow::raised_at(&ledger), "a rise naming something that is not a version");
    // And words that went back: a request of newer words after the rise
    // puts the seat behind its own series, recording.
    fs::write(
        &ledger,
        format!(
            "{}\n{}\n",
            rise_of(seat, 1),
            json!({"at": 2, "outcome": "answered", "elapsedMs": 5, "rubricVersion": seat.rubric_version + 1})
        ),
    )
    .expect("write");
    assert!(!super::super::decision_shadow::raised_at(&ledger), "a rollback starts recording");
}

/// A ledger of `n` requests under a working directory the state root owns.
fn ledger_with(home: &std::path::Path, rows: &[Value]) -> std::path::PathBuf {
    let ledger = home.join(zerocode_core::jev::ROUTING.ledger);
    fs::create_dir_all(home).expect("dir");
    let mut text = String::new();
    for row in rows {
        let _ = writeln!(text, "{row}");
    }
    fs::write(&ledger, text).expect("write");
    ledger
}

fn answered(at: i64) -> Value {
    asked_by(&zerocode_core::jev::ROUTING, json!({"at": at, "outcome": "answered", "elapsedMs": 400, "requests": 1}))
}

/// And the first judgment waits for the window the seat's own floor can be
/// cleared on, not for the cadence alone: a verdict read off a window
/// arithmetic has already decided cannot be full has one thing it can say.
#[test]
fn the_lines_are_judged_once_a_window_and_not_at_the_end_of_every_turn() {
    let work = tempfile::tempdir().expect("tmp");
    let wanted = i64::try_from(
        promote::window_wanted_for(&zerocode_core::jev::ROUTING).expect("routing rises"),
    )
    .expect("a window fits");
    let short: Vec<Value> = (0..wanted - 1).map(answered).collect();
    let ledger = ledger_with(work.path(), &short);
    assert_eq!(
        super::super::decision_shadow::judge_ledger(&ledger, None, 9),
        None,
        "a window one row short was judged anyway"
    );
    let full: Vec<Value> = (0..wanted).map(answered).collect();
    let ledger = ledger_with(work.path(), &full);
    assert!(
        super::super::decision_shadow::judge_ledger(&ledger, None, 9).is_some(),
        "a full window was not judged"
    );
}

#[test]
fn a_verdict_that_changed_nothing_writes_nothing_down() {
    let work = tempfile::tempdir().expect("tmp");
    let wanted = i64::try_from(
        promote::window_wanted_for(&zerocode_core::jev::ROUTING).expect("routing rises"),
    )
    .expect("a window fits");
    let full: Vec<Value> = (0..wanted).map(answered).collect();
    let ledger = ledger_with(work.path(), &full);
    let before = fs::read_to_string(&ledger).expect("read");
    // Clean rows, but nobody has labelled anything: §4 holds, and a hold is
    // not news.
    assert!(matches!(
        super::super::decision_shadow::judge_ledger(&ledger, None, 9),
        Some(zerocode_core::jev::promote::Verdict::Hold(_))
    ));
    assert_eq!(fs::read_to_string(&ledger).expect("read"), before, "a hold was written down");
}

#[test]
fn three_fallbacks_in_a_row_take_an_acting_seat_back_without_waiting_for_a_window() {
    use zerocode_core::jev::promote::{FELL, FALLBACKS_THAT_END_IT, Verdict};
    let work = tempfile::tempdir().expect("tmp");
    let seat = &zerocode_core::jev::ROUTING;
    let mut rows: Vec<Value> = vec![rise_of(seat, 1)];
    rows.extend((0..i64::from(FALLBACKS_THAT_END_IT)).map(|at| {
        asked_by(seat, json!({"at": 10 + at, "outcome": "timeout", "elapsedMs": 1_500, "requests": 1}))
    }));
    let ledger = ledger_with(work.path(), &rows);
    // Three requests, not twenty: the rule that ends it does not wait.
    let verdict = super::super::decision_shadow::judge_ledger(&ledger, None, 99);
    assert!(
        matches!(verdict, Some(Verdict::Fall(_))),
        "an acting seat kept acting through three fallbacks: {verdict:?}"
    );
    let written = fs::read_to_string(&ledger).expect("read");
    assert!(written.contains(FELL), "the fall was not written down");
    assert!(
        !super::super::decision_shadow::raised_at(&ledger),
        "the seat is still standing after its fall"
    );
}

#[test]
fn a_recording_seat_is_not_ended_by_fallbacks_it_never_acted_on() {
    use zerocode_core::jev::promote::FALLBACKS_THAT_END_IT;
    let work = tempfile::tempdir().expect("tmp");
    let rows: Vec<Value> = (0..i64::from(FALLBACKS_THAT_END_IT) + 2)
        .map(|at| asked_by(&zerocode_core::jev::ROUTING, json!({"at": at, "outcome": "timeout", "elapsedMs": 1_500})))
        .collect();
    let ledger = ledger_with(work.path(), &rows);
    assert_eq!(
        super::super::decision_shadow::judge_ledger(&ledger, None, 9),
        None,
        "a seat that never rose was taken back from somewhere it had not been"
    );
}

#[test]
fn nothing_the_detached_shadow_runs_resolves_a_path_of_its_own() {
    // The batch runs after `fire` returns. Whoever set the environment that
    // answers "where does this project's state live" — a test fixture, most
    // often — may have put it back by then, and a path resolved at write time
    // lands in a person's real ledger. Thirty rows of a unit test's `no_key`
    // did (2026-09-19). Everything the batch uses is resolved in `fire`.
    let shipped = include_str!("../decision_shadow.rs");
    let from = shipped.find("async fn run_shadow_batch").expect("the batch");
    // The control sample's batch detaches the same way, and takes the
    // ledger the active road resolved before it wrote its rows.
    for head in ["async fn run_shadow_batch", "async fn run_control_batch"] {
        let at = shipped.find(head).unwrap_or_else(|| panic!("{head} is gone"));
        let batch = &shipped[at..];
        let batch = batch.split("\n/// ").next().unwrap_or(batch);
        for reader in ["current_dir(", "decision_shadow_path(", "ConfigLoader::default_for("] {
            assert!(
                !batch.contains(reader),
                "the detached batch `{head}` resolves `{reader}` itself instead of taking what the road resolved"
            );
        }
    }
    let fires = shipped.find("pub(super) fn fire(").expect("fire");
    let fire = &shipped[fires..from];
    assert!(fire.contains("ledger: decision_shadow_path("), "fire no longer freezes the ledger");
    let actives = shipped.find("pub(super) fn active_assessments(").expect("the active road");
    let active = &shipped[actives..];
    let active = &active[..active.find("\n}\n").map_or(active.len(), |end| end)];
    assert!(
        active.contains("let ledger = decision_shadow_path(") && active.contains("ControlBatch {\n        ledger,"),
        "the active road no longer hands the ledger it resolved to its control batch"
    );
}

#[test]
fn a_windows_cost_is_read_from_the_judgment_rate_and_not_the_chat_table() {
    // The two tables are kept apart on purpose: a judgment bills input only
    // and is never a chat candidate the plan scorer ranks. Asked of the chat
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
        super::super::plan_shadow::model_price_for(api::SYSTEMONE_MODEL),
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

#[test]
fn a_draft_is_the_shape_the_label_reader_takes_and_only_when_it_was_asked_for() {
    // Nobody could label a seat's work: the ledger keeps fingerprints and the
    // transcripts kept none of the ten judged tasks (2026-09-19). The draft is
    // written where the words still are.
    let shipped = include_str!("../decision_shadow.rs");
    let from = shipped.find("fn draft_labels(").expect("the drafter");
    let body = &shipped[from..shipped[from..].find("\n/// ").map_or(shipped.len(), |at| from + at)];
    assert!(
        body.contains("promote::label_drafts_wanted"),
        "the drafter writes a person's prompts without being asked to"
    );
    assert!(body.contains("already.contains(&task)"), "a filled-in draft can be buried by a blank one");
    assert!(
        body.contains("runtime::judged_axes()"),
        "the axes are spelled here instead of read from the rubric"
    );
    // Both roads that judge must draft. A seat in `on` never reaches `fire`,
    // and drafting only there left the one mode that makes the rule matter
    // with no labels to write.
    let judging: Vec<&str> = ["pub(super) fn fire(", "pub(super) fn active_assessments("]
        .iter()
        .map(|head| {
            let at = shipped.find(head).unwrap_or_else(|| panic!("{head} is gone"));
            let rest = &shipped[at..];
            &rest[..rest.find("\n}\n").map_or(rest.len(), |end| end)]
        })
        .collect();
    for road in judging {
        assert!(
            road.contains("draft_labels("),
            "a road that judges does not draft the words it judged"
        );
    }
    // The fingerprint's key is spelled once for the file (`TASK`): the draft
    // writes it and the judge joins control rows by it.
    for word in ["\"description\"", "\"prompt\"", "TASK: task"] {
        assert!(body.contains(word), "the draft is missing {word}, which the label reader joins on");
    }
    assert!(shipped.contains("const TASK: &str = \"task\";"), "the task key is no longer spelled once");
}

#[test]
fn the_control_sample_is_one_task_in_five_and_the_same_ones_every_time() {
    use zerocode_core::jev::summary::{JUDGED_EVERY_ROWS, rows_that_can_clear};
    use super::super::decision_shadow::{PROBE_CONTROL_EVERY, control_sampled};
    /// The probe answered this many of this machine's rows (2026-09-20).
    const PROBE_ANSWERED_ROWS: usize = 17;
    const PROBE_ROWS: usize = 28;
    // Decided on the fingerprint, so a task is in the sample or out of it for
    // good: a retry, a memo hit and a test all get the same answer.
    for task in [0_u64, 1, 4, 5, 6, 0x62e7_5100_5eed_a222, u64::MAX] {
        assert_eq!(control_sampled(task), control_sampled(task));
        assert_eq!(control_sampled(task), task % PROBE_CONTROL_EVERY == 0, "{task}");
    }
    let rounds = 40_u64;
    let picked = (0..PROBE_CONTROL_EVERY * rounds).filter(|task| control_sampled(*task)).count();
    assert_eq!(picked, usize::try_from(rounds).expect("fits"), "one in {PROBE_CONTROL_EVERY}");

    // The rate is sized to the judge's line. The window is the rows the
    // routing floor can be cleared on; the probe answered 17 of this
    // machine's 28 rows (2026-09-20). One in five leaves the twenty compared
    // axes with a row to spare; one in ten never reaches them.
    let window = rows_that_can_clear(zerocode_core::jev::ROUTING.answer_floor_permille.expect("routing rises"));
    let axes = runtime::judged_axes().count();
    let compared_axes = |every: u64| {
        let control_rows = window / usize::try_from(every).expect("fits");
        control_rows * PROBE_ANSWERED_ROWS / PROBE_ROWS * axes
    };
    assert!(
        compared_axes(PROBE_CONTROL_EVERY) >= JUDGED_EVERY_ROWS,
        "one in {PROBE_CONTROL_EVERY} compares {} axes a window, under the {JUDGED_EVERY_ROWS} the judge wants",
        compared_axes(PROBE_CONTROL_EVERY)
    );
    assert!(
        compared_axes(PROBE_CONTROL_EVERY * 2) < JUDGED_EVERY_ROWS,
        "a sample half as dense would still fill the line — the rate is coarser than it needs to be"
    );
}

/// An active row as the executor writes one: the judgment acted on and the
/// probe not run.
fn active(at: i64, task: &str, jev: [&str; 3]) -> Value {
    let mut row = compared(at, jev, None);
    row["task"] = json!(task);
    row["routeUse"] = json!("applied");
    row["probe"] = json!("not_run");
    row
}

/// The control row drawn beside it: the probe's answer, the judgment copied.
fn control(at: i64, task: &str, jev: [&str; 3], probe: [&str; 3]) -> Value {
    use zerocode_core::jev::summary::CONTROL;
    let mut row = compared(at, jev, Some(probe));
    row["task"] = json!(task);
    row["routeUse"] = json!(CONTROL);
    row["outcome"] = json!(CONTROL);
    row["requests"] = json!(0);
    row["elapsedMs"] = json!(0);
    row
}

#[test]
fn a_control_row_is_compared_beside_its_windows_row_and_counted_nowhere_else() {
    use zerocode_core::jev::promote::{Agreement, Line, Verdict};
    let home = tempfile::tempdir().expect("tmp");
    let roots = [home.path().to_path_buf()];
    let seat = &zerocode_core::jev::ROUTING;
    let jev = ["large", "low", "analysis"];
    // Twenty-five active rows compare nothing on their own. Two of their
    // tasks have a control row — one agreeing on every axis, one on two —
    // and a third control row belongs to a task no row of the window holds.
    let mut rows: Vec<Value> = (0..25).map(|at| active(at, &format!("task-{at}"), jev)).collect();
    rows.push(control(100, "task-3", jev, ["large", "low", "analysis"]));
    rows.push(control(101, "task-4", jev, ["large", "high", "analysis"]));
    rows.push(control(102, "task-gone", jev, ["large", "low", "analysis"]));
    write(home.path(), seat.ledger, &rows);

    let judged = super::super::decision_shadow::judge_rows(&rows).expect("routing is judged");
    assert_eq!(judged.window.rows, 25, "a control row was counted in the window");
    assert_eq!(judged.window.answered, 25);
    assert_eq!(judged.window.p95_ms, Some(400), "a control row's zero elapsed joined the latency");
    assert_eq!(judged.agreement, Agreement { compared: 6, agreed: 5, ..Agreement::default() }, "two control rows, three axes each");
    assert_eq!(judged.control_rows, 2, "the control row of a task outside the window was joined");
    assert!(
        matches!(judged.verdict, Verdict::Hold(Line::TooFewRows { rows: 25, .. })),
        "{:?}",
        judged.verdict
    );

    // A clock just past the rows, so the day and the week both hold them.
    let report = one(seat, &roots, None, None, 1_000, 0);
    assert_eq!(report.judged, Some(judged));
    assert_eq!(report.asked_toward_judgment, 25, "the cadence counted a control row");
    assert_eq!(
        report.rows_to_next_judgment(),
        promote::rows_to_next_judgment(seat, 25),
        "the cadence counted a control row"
    );
    assert_eq!((report.today.rows, report.week.rows), (25, 25), "the day or the week counted a control row");

    // Without the control rows the same window compares nothing at all.
    let bare: Vec<Value> = rows.iter().take(25).cloned().collect();
    let bare = super::super::decision_shadow::judge_rows(&bare).expect("judged");
    assert_eq!((bare.agreement, bare.control_rows), (Agreement::default(), 0));
}

#[test]
fn an_orchestration_seat_has_no_control_rows_to_borrow() {
    // The window's seats read agreement off their own `agreed` marks; the
    // column is theirs too, so one shape reaches the screen, and it is zero.
    let seat = &zerocode_core::jev::SUMMON;
    let rows: Vec<Value> = (0..3)
        .map(|at| asked_by(seat, json!({"at": at, "outcome": "answered", "elapsedMs": 5, "agreed": true})))
        .collect();
    let judged = zerocode_core::jev::promote::judge_seat(seat, &rows).expect("judged");
    assert_eq!((judged.agreement.compared, judged.control_rows), (3, 0));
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

/// A routing row of a turn that declared its attempt, as the active road
/// writes one.
fn attempted(at: i64, attempt: &str) -> Value {
    let mut row = active(at, &format!("task-{at}"), ["large", "low", "analysis"]);
    row["attempt"] = json!(attempt);
    row
}

/// The turn label the host writes when the turn ends (t-5806, t-6346): what
/// the turn DID — its calls, the files it wrote, the agents it started —
/// read as a level, against the level the turn's own judgment answered and
/// the level the keyword tables read. Written once, only for a turn the seat
/// was asked about; what became of the route stays beside it as `followed`.
#[test]
fn a_turn_label_grades_the_turns_own_judgment_on_what_the_turn_did() {
    use runtime::{ContentBlock, ConversationMessage};
    use super::super::decision_shadow::{decision_shadow_path, note_route_followed, RouteLabelRow, ROUTE_STOOD};
    let state = tempfile::tempdir().expect("a state home");
    let work = tempfile::tempdir().expect("a workspace");
    let _env = crate::tests::EnvGuard::set(core_types::paths::ZO_STATE_DIR_ENV, &state.path().to_string_lossy());
    let ledger = decision_shadow_path(work.path());
    let dir = ledger.parent().expect("a ledger dir").to_path_buf();
    let name = ledger.file_name().and_then(|name| name.to_str()).expect("a ledger name");
    let judged = |at: i64, attempt: &str, words: &str, complexity: &str, rule: &str| {
        let mut row = attempted(at, attempt);
        row["task"] = json!(format!("{:016x}", super::super::probe_exec::task_fingerprint("", words)));
        row["jev"]["complexity"]["choice"] = json!(complexity);
        row["rule"] = json!({"complexity": rule, "risk": "low", "intent": "other"});
        row
    };
    write(
        &dir,
        name,
        &[
            judged(1, "s@1", "fix the typo", "large", "trivial"),
            judged(2, "s@2", "trace the slow start", "medium", "trivial"),
            judged(3, "s@3", "words nobody typed", "small", "small"),
            judged(4, "s@4", "port the settings page", "medium", "large"),
        ],
    );
    let edited = |path: &str| {
        let mut result = ConversationMessage::user_text("");
        result.role = runtime::MessageRole::Tool;
        result.blocks = vec![ContentBlock::ToolResult {
            tool_use_id: "toolu-edit".to_string(),
            tool_name: "edit_file".to_string(),
            output: format!("{{\n  \"type\": \"update\",\n  \"filePath\": \"{path}\"\n}}"),
            is_error: false,
            images: Vec::new(),
        }];
        result
    };
    let call = |name: &str| ContentBlock::ToolUse { id: format!("toolu-{name}"), name: name.to_string(), input: "{}".to_string() };
    // One call, one file: a small change in one place.
    let typo = vec![
        ConversationMessage::user_text("fix the typo"),
        ConversationMessage::assistant(vec![call("edit_file")]),
        edited("/work/app/README.md"),
    ];
    // Four calls, no edit: an investigation that ran and read several things.
    let trace = vec![
        ConversationMessage::user_text("trace the slow start"),
        ConversationMessage::assistant(vec![call("bash"), call("read_file"), call("read_file"), call("bash")]),
    ];
    // An agent started: work across parts.
    let fanned = vec![
        ConversationMessage::user_text("port the settings page"),
        ConversationMessage::assistant(vec![call("Agent")]),
    ];

    // A turn nobody routed leaves no label; an empty attempt asks nothing.
    assert!(!note_route_followed(work.path(), "s@9", None, Some(&typo)), "a turn the seat never judged was labeled");
    assert!(!note_route_followed(work.path(), "  ", None, Some(&typo)));

    // Judged large, and it was one small edit: the strong tier for the fast
    // tier's work, the label says no — while the tables' trivial routed to
    // the tier it needed. Written once.
    assert!(note_route_followed(work.path(), "s@1", None, Some(&typo)));
    assert!(!note_route_followed(work.path(), "s@1", None, Some(&typo)), "a second label for one turn");
    // Judged medium, and it was an investigation: the label agrees, the
    // tables' trivial does not; the quota wall that moved the route is kept.
    assert!(note_route_followed(work.path(), "s@2", Some(runtime::SwitchTrigger::Quota), Some(&trace)));
    // A turn whose words the judgment never read compares nothing, and says why.
    assert!(note_route_followed(work.path(), "s@3", None, Some(&typo)));
    // Judged medium, and it started an agent: one band off, but the ordinary
    // tier for work across parts — the label says no; the tables' large agrees.
    assert!(note_route_followed(work.path(), "s@4", None, Some(&fanned)));

    let labels: Vec<RouteLabelRow> = super::super::shadow_ledger::read_shadow_rows(&ledger);
    assert_eq!(labels.len(), 4, "{labels:?}");
    assert_eq!((labels[0].label.as_str(), labels[0].attempt.as_str()), ("s@1", "s@1"));
    assert_eq!(labels[0].followed, ROUTE_STOOD);
    assert_eq!(labels[0].observed.as_deref(), Some("small"));
    assert_eq!((labels[0].agreed, labels[0].baseline_agreed), (Some(false), Some(true)));
    assert_eq!(labels[0].work.map(|work| (work.tool_calls, work.files_edited, work.spawns)), Some((1, 1, 0)));
    assert_eq!(labels[1].followed, "quota");
    assert_eq!(labels[1].observed.as_deref(), Some("medium"));
    assert_eq!((labels[1].agreed, labels[1].baseline_agreed), (Some(true), Some(false)));
    assert_eq!((labels[2].agreed, labels[2].not_compared.as_deref()), (None, Some("unanswered")));
    assert_eq!(labels[3].observed.as_deref(), Some("large"));
    assert_eq!((labels[3].agreed, labels[3].baseline_agreed), (Some(false), Some(true)));
    // A label is not a request: the counter leaves it out of every window.
    let rows = read_rows(&ledger);
    assert_eq!(rows.iter().filter(|row| asked_something(row).is_some()).count(), 4);
    for key in zerocode_core::jev::summary::LEDGER_KEYS {
        let row = rows.last().expect("the label");
        if let Some(read) = key.read(row) {
            assert_eq!(Some(read), row.get(key.canonical), "`{}` read from a spelling the label does not write", key.canonical);
        }
    }
}

/// The routing seat's paired records (t-26584 decision 2, t-47784): a turn's
/// label carries both sides of its pair — what the judgment spent and what
/// the probe it replaces spent on the same request, as the request's row
/// keeps them — so a window of labelled turns is a window of priced pairs,
/// and the rise bar reads its whole sample.
#[test]
fn turn_labels_carry_both_sides_spend_so_the_bar_prices_every_pair() {
    use runtime::{ContentBlock, ConversationMessage};
    use super::super::decision_shadow::{decision_shadow_path, note_route_followed};
    use zerocode_core::jev::provenance::{pair_tally, PROMOTION_BAR};
    let state = tempfile::tempdir().expect("a state home");
    let work = tempfile::tempdir().expect("a workspace");
    let _env = crate::tests::EnvGuard::set(core_types::paths::ZO_STATE_DIR_ENV, &state.path().to_string_lossy());
    let ledger = decision_shadow_path(work.path());
    let dir = ledger.parent().expect("a ledger dir").to_path_buf();
    let name = ledger.file_name().and_then(|name| name.to_str()).expect("a ledger name");
    // What each side spent on one request: the judgment's call, and the probe's.
    let (judgment_tokens, probe_tokens, probe_ms) = (431, 120, 900);
    let turns = PROMOTION_BAR.min_pairs;
    let words = |n: usize| format!("rename the variable in step {n}");
    let rows: Vec<Value> = (0..turns)
        .map(|n| {
            let at = i64::try_from(n).expect("a small turn");
            let mut row = compared(at, ["small", "low", "other"], Some(["small", "low", "other"]));
            row["attempt"] = json!(format!("s@{n}"));
            row["task"] = json!(format!("{:016x}", super::super::probe_exec::task_fingerprint("", &words(n))));
            row["rule"] = json!({"complexity": "trivial", "risk": "low", "intent": "other"});
            row["inputTokens"] = json!(judgment_tokens);
            row["currentInputTokens"] = json!(probe_tokens);
            row["currentElapsedMs"] = json!(probe_ms);
            row
        })
        .collect();
    write(&dir, name, &rows);
    for n in 0..turns {
        let turn = vec![
            ConversationMessage::user_text(words(n)),
            ConversationMessage::assistant(vec![ContentBlock::ToolUse {
                id: "toolu-bash".to_string(),
                name: "bash".to_string(),
                input: "{}".to_string(),
            }]),
        ];
        assert!(note_route_followed(work.path(), &format!("s@{n}"), None, Some(&turn)), "turn {n} was labelled");
    }
    let tally = pair_tally(read_rows(&ledger).iter());
    assert_eq!((tally.pairs, tally.priced), (turns, turns), "{tally:?}");
}

/// Decision 3 of t-26584 (t-47784): a person's verdicts reach both judges
/// from one place, the ledger's person rows, and both read them the same way:
/// a window's worth that say the probe named what the person named and the
/// judgment did not holds the routing seat on the labels line, in the
/// routing judge and in the core's.
#[test]
fn both_judges_read_the_ledgers_person_rows_on_the_labels_line() {
    use zerocode_core::jev::promote::{judge_seat, window_wanted_for, Line, Verdict};
    use zerocode_core::jev::summary::JUDGED_EVERY_ROWS;
    let seat = &zerocode_core::jev::ROUTING;
    let wanted = i64::try_from(window_wanted_for(seat).expect("routing rises")).expect("a window fits");
    let mut rows: Vec<Value> =
        (0..wanted).map(|at| compared(at, ["small", "low", "other"], Some(["small", "low", "other"]))).collect();
    rows.extend((0..JUDGED_EVERY_ROWS).map(|n| {
        json!({
            "at": wanted + 1, "label": format!("{n:016x}"), "labelPart": "complexity",
            "labelSource": "person", "labelAuthor": "test", "agreed": false, "baselineAgreed": true,
        })
    }));
    let held = Verdict::Hold(Line::Labels { judgment_right: 0, probe_right: JUDGED_EVERY_ROWS });
    let routing = super::super::decision_shadow::judge_rows(&rows).expect("routing is judged").verdict;
    assert_eq!(routing, held, "the routing judge");
    let core = judge_seat(seat, &rows).expect("the core judges the same rows").verdict;
    assert_eq!(core, held, "the core's judge");
}

/// Decision 3 of t-26584 (t-47784): the file a person names
/// (`smart.jev.labels`) reaches the judges as the ledger's person rows. When
/// a judgment is due, the routing judge writes one row per judged axis of a
/// labelled task that an answered request of the ledger matches — the
/// verdicts and the request's key, never a word of the file — and counts the
/// entries nothing matched in one summary row.
#[test]
fn a_named_labels_file_reaches_the_ledger_as_person_rows_without_its_words() {
    use zerocode_core::jev::promote::window_wanted_for;
    let work = tempfile::tempdir().expect("tmp");
    let seat = &zerocode_core::jev::ROUTING;
    let wanted = i64::try_from(window_wanted_for(seat).expect("routing rises")).expect("a window fits");
    let (description, prompt) = ("the settings page", "port the settings page to the new form");
    let unread = "words no judgment ever read";
    let key = format!("{:016x}", super::super::probe_exec::task_fingerprint(description, prompt));
    let mut rows: Vec<Value> =
        (0..wanted).map(|at| compared(at, ["large", "low", "analysis"], Some(["medium", "low", "analysis"]))).collect();
    rows[0]["task"] = json!(key);
    let ledger = ledger_with(work.path(), &rows);
    let labels = work.path().join("labels.jsonl");
    let lines = [
        json!({"description": description, "prompt": prompt, "complexity": "large", "risk": "high", "intent": "analysis"}),
        json!({"prompt": unread, "complexity": "small"}),
    ];
    write_labels(&labels, &lines);
    let settings = json!({"smart": {"jev": {"labels": labels.to_string_lossy()}}});
    assert!(super::super::decision_shadow::judge_ledger(&ledger, Some(&settings), 9).is_some(), "a full window is due");

    let written = read_rows(&ledger);
    let mut person: Vec<(String, String, bool, bool)> = written
        .iter()
        .filter(|row| row["labelSource"] == json!("person"))
        .map(|row| {
            (
                row["label"].as_str().unwrap_or_default().to_string(),
                row["labelPart"].as_str().unwrap_or_default().to_string(),
                row["agreed"].as_bool().unwrap_or_default(),
                row["baselineAgreed"].as_bool().unwrap_or_default(),
            )
        })
        .collect();
    person.sort();
    // The judgment said large, low, analysis; the probe medium, low, analysis;
    // the person large, high, analysis.
    assert_eq!(
        person,
        [
            (key.clone(), "complexity".to_string(), true, false),
            (key.clone(), "intent".to_string(), true, true),
            (key.clone(), "risk".to_string(), false, false),
        ]
    );
    let text = fs::read_to_string(&ledger).expect("the ledger");
    assert!(!text.contains(prompt) && !text.contains(description) && !text.contains(unread), "{text}");
    let summary = written.iter().rev().find(|row| row["kind"] == json!("person_labels")).expect("a summary row");
    assert_eq!((&summary["matched"], &summary["unmatched"]), (&json!(1), &json!(1)), "{summary}");
}

/// A full window of routing rows answered by `model` — the judgment large,
/// low, analysis; the probe medium, low, analysis — whose first requests are
/// the tasks of `prompts`, and settings naming a labels file beside it.
/// Answers the ledger, the labels file, the settings and each task's key.
fn labelled_window(home: &std::path::Path, prompts: &[&str], model: &str) -> (PathBuf, PathBuf, Value, Vec<String>) {
    let wanted = zerocode_core::jev::promote::window_wanted_for(&zerocode_core::jev::ROUTING).expect("routing rises");
    let keys: Vec<String> = prompts
        .iter()
        .map(|prompt| format!("{:016x}", super::super::probe_exec::task_fingerprint("", prompt)))
        .collect();
    let mut rows: Vec<Value> = (0..i64::try_from(wanted).expect("a window fits"))
        .map(|at| compared(at, ["large", "low", "analysis"], Some(["medium", "low", "analysis"])))
        .collect();
    for row in &mut rows {
        row["model"] = json!(model);
    }
    for (row, key) in rows.iter_mut().zip(&keys) {
        row["task"] = json!(key);
    }
    let ledger = ledger_with(home, &rows);
    let labels = home.join("labels.jsonl");
    let settings = json!({"smart": {"jev": {"labels": labels.to_string_lossy()}}});
    (ledger, labels, settings, keys)
}

fn write_labels(path: &std::path::Path, lines: &[Value]) {
    let mut text = String::new();
    for line in lines {
        let _ = writeln!(text, "{line}");
    }
    fs::write(path, text).expect("the labels file");
}

/// What the import wrote: the person rows and the rows that count the file.
fn imported(rows: &[Value]) -> Vec<Value> {
    rows.iter()
        .filter(|row| row["labelSource"] == json!("person") || row["kind"] == json!("person_labels"))
        .cloned()
        .collect()
}

/// Importing the same labels file twice counts it once (t-26584 decision 3,
/// m-60846): judged again over an unchanged file, the routing judge writes no
/// person row and no count, and the labels line reads what it read after the
/// first import — the version that answered each request included.
#[test]
fn the_same_labels_file_imported_twice_counts_once() {
    let work = tempfile::tempdir().expect("tmp");
    let prompts = ["port the settings page to the new form", "split the router by provider"];
    let (ledger, labels, settings, _) = labelled_window(work.path(), &prompts, "m-1");
    write_labels(
        &labels,
        &[
            json!({"prompt": prompts[0], "complexity": "large", "risk": "high", "intent": "analysis"}),
            json!({"prompt": prompts[1], "complexity": "medium"}),
        ],
    );
    let judge = |now| super::super::decision_shadow::judge_ledger(&ledger, Some(&settings), now);
    assert!(judge(9).is_some(), "a full window is due");
    let once = read_rows(&ledger);
    assert!(judge(10).is_some(), "still due: no request was added");
    let twice = read_rows(&ledger);
    assert_eq!(imported(&once).len(), 5, "four labelled parts and one count");
    assert_eq!(imported(&twice), imported(&once));
    assert!(imported(&once).iter().filter(|row| row["labelSource"] == json!("person")).all(|row| row["model"] == json!("m-1")));
    let rubric = zerocode_core::jev::ROUTING.rubric_version;
    let labels_line = zerocode_core::jev::promote::person_labels(&twice, Some("m-1"), rubric);
    assert_eq!(
        labels_line,
        Some(zerocode_core::jev::promote::Labels { compared: 2, judgment_right: 2, probe_right: 2 }),
        "{twice:?}"
    );
    assert_eq!(labels_line, zerocode_core::jev::promote::person_labels(&once, Some("m-1"), rubric));
    assert_eq!(zerocode_core::jev::promote::person_labels(&twice, Some("m-2"), rubric), None, "another version's labels are not these");
}

/// A label taken out of the labels file stops counting (t-26584 decision 3,
/// m-60846): the next import takes back what the file no longer holds — a
/// person row of the same request, part and version with no verdict, and no
/// word or path of the file — and leaves what it still holds alone. Imported
/// again, the same file takes nothing back twice.
#[test]
fn a_label_taken_out_of_the_file_is_withdrawn_from_the_ledger() {
    let work = tempfile::tempdir().expect("tmp");
    let prompts = ["port the settings page to the new form", "split the router by provider"];
    let (ledger, labels, settings, keys) = labelled_window(work.path(), &prompts, "m-1");
    write_labels(
        &labels,
        &[
            json!({"prompt": prompts[0], "complexity": "large", "risk": "high", "intent": "analysis"}),
            json!({"prompt": prompts[1], "complexity": "medium", "risk": "low", "intent": "analysis"}),
        ],
    );
    let judge = |now| super::super::decision_shadow::judge_ledger(&ledger, Some(&settings), now);
    assert!(judge(9).is_some(), "a full window is due");
    // The person keeps the first task's complexity and takes out the rest.
    write_labels(&labels, &[json!({"prompt": prompts[0], "complexity": "large"})]);
    assert!(judge(10).is_some(), "still due: no request was added");

    let rows = read_rows(&ledger);
    let mut withdrawn: Vec<(String, String)> = rows
        .iter()
        .filter(|row| row["labelSource"] == json!("person") && row.get("agreed").is_none() && row.get("baselineAgreed").is_none())
        .map(|row| {
            assert_eq!((&row["model"], &row["labelAuthor"]), (&json!("m-1"), &json!("labels_file")), "{row}");
            (row["label"].as_str().unwrap_or_default().to_string(), row["labelPart"].as_str().unwrap_or_default().to_string())
        })
        .collect();
    withdrawn.sort();
    let mut expected = vec![(keys[0].clone(), "intent".to_string()), (keys[0].clone(), "risk".to_string())];
    expected.extend(["complexity", "intent", "risk"].map(|axis| (keys[1].clone(), axis.to_string())));
    expected.sort();
    assert_eq!(withdrawn, expected);
    assert_eq!(
        zerocode_core::jev::promote::person_labels(&rows, Some("m-1"), zerocode_core::jev::ROUTING.rubric_version),
        Some(zerocode_core::jev::promote::Labels { compared: 1, judgment_right: 1, probe_right: 0 }),
        "only the first task's complexity stands"
    );
    let summary = rows.iter().rev().find(|row| row["kind"] == json!("person_labels")).expect("a summary row");
    assert_eq!((&summary["matched"], &summary["written"], &summary["withdrawn"]), (&json!(1), &json!(0), &json!(5)), "{summary}");
    let text = fs::read_to_string(&ledger).expect("the ledger");
    let path = labels.to_str().expect("a path in UTF-8");
    assert!(prompts.iter().all(|prompt| !text.contains(prompt)) && !text.contains(path), "{text}");

    assert!(judge(11).is_some(), "still due");
    assert_eq!(imported(&read_rows(&ledger)), imported(&rows), "nothing is taken back twice");
}

/// A task the labels file names twice counts its later line, once (t-26584
/// decision 3, m-61235): two lines of one prompt with different verdicts are
/// one label, the later line's, so a second import over the same file writes
/// nothing and the labels line reads the later line's verdict.
#[test]
fn a_task_the_file_labels_twice_counts_its_later_line_once() {
    let work = tempfile::tempdir().expect("tmp");
    let prompts = ["port the settings page to the new form"];
    let (ledger, labels, settings, _) = labelled_window(work.path(), &prompts, "m-1");
    // The judgment said large and the probe medium: the first line sides
    // with the judgment, the later one with the probe.
    write_labels(
        &labels,
        &[
            json!({"prompt": prompts[0], "complexity": "large"}),
            json!({"prompt": prompts[0], "complexity": "medium"}),
        ],
    );
    let judge = |now| super::super::decision_shadow::judge_ledger(&ledger, Some(&settings), now);
    assert!(judge(9).is_some(), "a full window is due");
    let once = read_rows(&ledger);
    assert!(judge(10).is_some(), "still due: no request was added");
    let twice = read_rows(&ledger);
    assert_eq!(imported(&twice), imported(&once), "the second import writes nothing");
    assert_eq!(
        zerocode_core::jev::promote::person_labels(&twice, Some("m-1"), zerocode_core::jev::ROUTING.rubric_version),
        Some(zerocode_core::jev::promote::Labels { compared: 1, judgment_right: 0, probe_right: 1 }),
        "the later line's verdict: the probe named what the person named"
    );
}

/// An imported person row names the rubric its request was asked under
/// (t-26584 decision 3, m-61235), as the request's own row does, and so does
/// the row that takes it back: the labels line reads a person's label only
/// while the seat asks the words it graded. What the ledger holds of the
/// same label under another rubric does not stand in for it: the label is
/// written again under the rubric asked now, its verdicts the same or not.
#[test]
fn an_imported_person_row_names_the_rubric_its_request_was_asked_under() {
    let work = tempfile::tempdir().expect("tmp");
    let prompts = ["port the settings page to the new form"];
    let (ledger, labels, settings, keys) = labelled_window(work.path(), &prompts, "m-1");
    let rubric = zerocode_core::jev::questions::ROUTING_RUBRIC_VERSION;
    // What an import wrote of the task's complexity while the seat asked the
    // rubric before: the verdicts the file's line gives again now.
    let mut rows = read_rows(&ledger);
    rows.push(json!({
        "at": 0, "label": keys[0], "labelPart": "complexity", "model": "m-1", "rubricVersion": rubric - 1,
        "labelSource": "person", "labelAuthor": "labels_file", "agreed": true, "baselineAgreed": false,
    }));
    ledger_with(work.path(), &rows);
    write_labels(&labels, &[json!({"prompt": prompts[0], "complexity": "large", "risk": "high"})]);
    let judge = |now| super::super::decision_shadow::judge_ledger(&ledger, Some(&settings), now);
    assert!(judge(9).is_some(), "a full window is due");
    write_labels(&labels, &[json!({"prompt": prompts[0], "complexity": "large"})]);
    assert!(judge(10).is_some(), "still due: no request was added");
    let this_rubric: Vec<Value> = read_rows(&ledger)
        .into_iter()
        .filter(|row| row["labelSource"] == json!("person") && row["rubricVersion"] == json!(rubric))
        .collect();
    assert_eq!(this_rubric.len(), 3, "both labelled parts, then the one taken back: {this_rubric:?}");
}

/// A person's rows stay apart from the model's judgment (t-26584 decision 3,
/// m-60846). The routing seat names a request by its attempt, which a
/// person row's task key never spells, so beside a window's worth of person
/// rows — on the version answering now and on another — both judges read the
/// same window and the same agreement as without them, and the rows reach
/// them on the labels line alone, those of the version answering now only.
#[test]
fn a_persons_rows_stay_apart_from_the_models_judgment() {
    use zerocode_core::jev::promote::{judge_seat, window_wanted_for, Line, Verdict};
    use zerocode_core::jev::summary::JUDGED_EVERY_ROWS;
    let seat = &zerocode_core::jev::ROUTING;
    let wanted = i64::try_from(window_wanted_for(seat).expect("routing rises")).expect("a window fits");
    let requests: Vec<Value> = (0..wanted)
        .map(|at| {
            let mut row = compared(at, ["small", "low", "other"], Some(["small", "low", "other"]));
            row["attempt"] = json!(format!("session-1@{}", at + 1));
            row["model"] = json!("m-1");
            row
        })
        .collect();
    let mut rows = requests.clone();
    for model in ["m-1", "m-0"] {
        rows.extend((0..JUDGED_EVERY_ROWS).map(|n| {
            json!({
                "at": wanted, "label": format!("{n:016x}"), "labelPart": "complexity", "model": model,
                "labelSource": "person", "labelAuthor": "test", "agreed": false, "baselineAgreed": true,
            })
        }));
    }
    let routing_judge = |rows: &[Value]| super::super::decision_shadow::judge_rows(rows).expect("the routing judge judges");
    let core_judge = |rows: &[Value]| judge_seat(seat, rows).expect("the core judges");
    let held = Verdict::Hold(Line::Labels { judgment_right: 0, probe_right: JUDGED_EVERY_ROWS });
    for (alone, beside) in [(routing_judge(&requests), routing_judge(&rows)), (core_judge(&requests), core_judge(&rows))] {
        assert_eq!((&beside.window, beside.agreement), (&alone.window, alone.agreement));
        assert_eq!(beside.verdict, held);
    }
}

/// A row where the probe answered beside the judgment marks both readers on
/// the probe's answer, axis by axis: the judgment's `agreed` and, from the
/// keyword tables' reading on the same row, the baseline's — so the seat is
/// held against today's rule on exactly its own marks (t-6342, t-6346).
#[test]
fn a_comparison_row_marks_the_keyword_tables_on_the_probes_answer() {
    let mut row = compared(1, ["large", "high", "design"], Some(["large", "low", "implementation"]));
    row["rule"] = json!({"complexity": "large", "risk": "low", "intent": "other"});
    let unruled = compared(2, ["small", "low", "other"], Some(["small", "low", "other"]));
    let agreement = super::super::decision_shadow::agreement_in(&[&row, &unruled]);
    assert_eq!((agreement.compared, agreement.agreed), (6, 4), "three axes a row");
    assert_eq!(
        (agreement.baseline_compared, agreement.baseline_agreed),
        (3, 2),
        "the tables marked on the row that carries their reading: complexity and risk right, intent wrong"
    );
}

/// Which doors unseat a route: a wall, a refusal, a shed tier, an answer
/// that never came, the person — not a leg borrowing a client, not the step
/// governor's rung.
#[test]
fn a_route_is_unseated_by_the_forced_doors_and_the_person_and_nothing_else() {
    use runtime::SwitchTrigger;
    let unseating: Vec<SwitchTrigger> = SwitchTrigger::ALL
        .into_iter()
        .filter(|trigger| super::super::decision_shadow::route_unseated_by(*trigger))
        .collect();
    assert_eq!(
        unseating,
        [
            SwitchTrigger::Person,
            SwitchTrigger::Quota,
            SwitchTrigger::Refusal,
            SwitchTrigger::Starvation,
            SwitchTrigger::NoAnswer
        ]
    );
}

/// The judge reads a turn label beside the probe's axes: one comparison per
/// label of an attempt the window holds, and none for a turn whose rows have
/// left the window. The screen reads the same number.
#[test]
fn a_turn_label_is_one_comparison_in_the_window_of_the_turn_it_grades() {
    use zerocode_core::jev::promote::Agreement;
    let home = tempfile::tempdir().expect("tmp");
    let roots = [home.path().to_path_buf()];
    let seat = &zerocode_core::jev::ROUTING;
    let mut rows: Vec<Value> = (0..25).map(|at| attempted(at, &format!("s@{}", at / 5))).collect();
    // The labels name their executed source here: this test is about which
    // turn a label grades, and the source rule is tested in provenance (ADR-171).
    let label = |at: i64, attempt: &str, agreed: bool| {
        json!({"at": at, "label": attempt, "attempt": attempt, "followed": if agreed { "stood" } else { "quota" }, "agreed": agreed, "labelSource": "executed"})
    };
    rows.push(label(100, "s@0", true));
    rows.push(label(101, "s@4", false));
    rows.push(label(102, "s@77", true));
    write(home.path(), seat.ledger, &rows);

    let judged = super::super::decision_shadow::judge_rows(&rows).expect("routing is judged");
    assert_eq!(judged.window.rows, 25, "a label was counted as a request");
    assert_eq!(judged.agreement, Agreement { compared: 2, agreed: 1, ..Agreement::default() }, "two labels of held turns, one of a turn gone");
    assert_eq!(judged.control_rows, 0, "a label was counted as a control row");
    let report = one(seat, &roots, None, None, 1_000, 0);
    assert_eq!(report.judged, Some(judged));
    assert_eq!(report.asked_toward_judgment, 25);
    // The week counts every mark of a turn the ledger holds, in the window
    // or not — and a label naming a turn no row holds grades nothing
    // (t-6877): two labels, one agreed.
    assert_eq!(report.agreement_week, Agreement { compared: 2, agreed: 1, ..Agreement::default() });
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

/// What the labels and the judge cost on real ledgers (t-5806) — run
/// deliberately, with `--ignored --nocapture` and `ZO_JEV_LEDGER_SOURCE`
/// naming a project's `state/smart-router` folder: it copies that folder's
/// routing (measured: 22 KB, 36 rows) and recall (1.4 MB, 1,005 rows)
/// ledgers into a scratch state directory and times the tail read a route
/// label pays, the whole-file read the judge pays, and the label append, each
/// a hundred times. Numbers, not a claim: the report reads them. The folder
/// comes from the environment because a checked-in path would name a person's
/// machine.
#[test]
#[ignore = "replays this machine's real ledgers; run deliberately"]
fn measure_what_a_label_and_a_judge_cost_on_this_machines_ledgers() {
    use std::time::Instant;
    use super::super::decision_shadow::{decision_shadow_path, note_route_followed};
    let Some(source) = std::env::var_os("ZO_JEV_LEDGER_SOURCE").map(std::path::PathBuf::from) else {
        eprintln!("ZO_JEV_LEDGER_SOURCE names no smart-router folder; nothing measured");
        return;
    };
    let source = source.as_path();
    if !source.join(zerocode_core::jev::ROUTING.ledger).is_file() {
        eprintln!("no real ledgers under {}; nothing measured", source.display());
        return;
    }
    let state = tempfile::tempdir().expect("a state home");
    let work = tempfile::tempdir().expect("a workspace");
    let _env = crate::tests::EnvGuard::set(core_types::paths::ZO_STATE_DIR_ENV, &state.path().to_string_lossy());
    let routing = decision_shadow_path(work.path());
    let recall = super::super::rerank_shadow::rerank_shadow_path(work.path());
    fs::create_dir_all(routing.parent().expect("a dir")).expect("dir");
    fs::copy(source.join(zerocode_core::jev::ROUTING.ledger), &routing).expect("copy routing");
    fs::copy(source.join(zerocode_core::jev::RECALL.ledger), &recall).expect("copy recall");
    let rows = read_rows(&routing);
    let attempt = rows
        .iter()
        .rev()
        .find_map(|row| row.get("attempt").and_then(Value::as_str))
        .expect("a routing row with an attempt")
        .to_string();
    let runs = 100;
    let timed = |name: &str, mut body: Box<dyn FnMut()>| {
        let started = Instant::now();
        for _ in 0..runs {
            body();
        }
        let each = started.elapsed() / runs;
        eprintln!("{name}: {} µs each over {runs} runs", each.as_micros());
    };
    let bytes = |path: &std::path::Path| fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    eprintln!("routing ledger {} B / {} rows; recall ledger {} B / {} rows", bytes(&routing), rows.len(), bytes(&recall), read_rows(&recall).len());
    // The route label: a tail read of the ledger and, the first time, one
    // append; every later call finds the label standing and appends nothing.
    let cwd = work.path().to_path_buf();
    let key = attempt.clone();
    timed(
        "note_route_followed (tail read, label standing after the first)",
        Box::new(move || {
            let _ = note_route_followed(&cwd, &key, None, None);
        }),
    );
    let held = rows.clone();
    timed("decision_shadow::judge_rows (routing, in memory)", Box::new(move || {
        let _ = super::super::decision_shadow::judge_rows(&held);
    }));
    let ledger = routing.clone();
    timed("read_rows (routing, whole file)", Box::new(move || {
        let _ = read_rows(&ledger);
    }));
    let ledger = recall.clone();
    timed("read_rows (recall, whole file)", Box::new(move || {
        let _ = read_rows(&ledger);
    }));
    let ledger = recall.clone();
    timed("rerank_shadow::judge_ledger (recall, whole file read + judge when due)", Box::new(move || {
        let _ = super::super::rerank_shadow::judge_ledger(&ledger, 1_800_000_000_000);
    }));
    let ledger = recall.clone();
    timed("append_shadow_row (one recall label)", Box::new(move || {
        let _ = super::super::shadow_ledger::append_shadow_row(
            &ledger,
            &json!({"at": 1, "label": "1:2", "query": 1, "notes": 2, "applied": true, "agreed": true, "rank": 0}),
            super::super::shadow_ledger::SHADOW_LEDGER_MAX_BYTES,
        );
    }));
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

/// The routing seat's judge reads the series of the words it asks now and
/// stands on nothing older (t-6877, at the routing doors the audit named):
/// a full first-rubric window with its probe beside every judgment and the
/// rise the judge once wrote for it, then twenty requests under the second
/// rubric — `judge_ledger` is not due (twenty are not a window), asked
/// anyway the seat holds on the twenty, and `raised_at` says recording. The
/// same second-rubric window filled says something of its own again.
#[test]
fn the_routing_judge_reads_the_current_rubrics_series_and_stands_on_nothing_older() {
    use zerocode_core::jev::promote::{window_wanted_for, Line, Verdict, ROSE};
    use zerocode_core::jev::summary::TRANSITION;
    let seat = &zerocode_core::jev::ROUTING;
    let wanted = i64::try_from(window_wanted_for(seat).expect("routing rises")).expect("fits");
    let under = |at: i64, rubric: u32| {
        let mut row = compared(at, ["large", "low", "analysis"], Some(["large", "low", "analysis"]));
        row["rubricVersion"] = json!(rubric);
        row
    };
    let mut rows: Vec<Value> = (0..wanted).map(|at| under(at, seat.rubric_version - 1)).collect();
    rows.push(json!({"at": wanted, (TRANSITION.canonical): ROSE}));
    rows.extend((0..20).map(|n| under(1_000 + n, seat.rubric_version)));
    let work = tempfile::tempdir().expect("tmp");
    let ledger = ledger_with(work.path(), &rows);
    assert_eq!(
        super::super::decision_shadow::judge_ledger(&ledger, None, 9),
        None,
        "twenty of the second rubric are not a window, whatever the first left"
    );
    let judged = super::super::decision_shadow::judge_rows(&rows).expect("judged");
    assert!(
        matches!(judged.verdict, Verdict::Hold(Line::TooFewRows { rows: 20, .. })),
        "{:?}",
        judged.verdict
    );
    assert_eq!(judged.agreement.compared, 60, "the twenty's own axes, not the first rubric's");
    assert!(!super::super::decision_shadow::raised_at(&ledger), "the first rubric's rise is not the second's");

    // Filled, the second rubric's window is judged on its own rows: due,
    // and no longer holding for want of rows.
    rows.extend((20..wanted).map(|n| under(1_000 + n, seat.rubric_version)));
    let ledger = ledger_with(work.path(), &rows);
    let verdict = super::super::decision_shadow::judge_ledger(&ledger, None, 9).expect("due on its own window");
    assert!(!matches!(verdict, Verdict::Keep | Verdict::Hold(Line::TooFewRows { .. })), "{verdict:?}");
}

/// The routing door reads a fence as the rows do (t-6877 round 2, astra
/// R2): after the seat's own rise, a request line of newer words puts the
/// seat behind its series however the key and its colon are spaced, and a
/// line that is not such a request — a request spelling a fraction, a label
/// spelling a newer version, a line torn before its value ends — does not,
/// at `raised_at`, the one standing reader `acts_here` and
/// `active_assessments` take. And (round 3, astra R2) a value spelling
/// `transition`, a transition's key inside an object of the row, or a key
/// spelled with an escape is read as the parser reads it: the request still
/// fences, an escaped fall still falls, and a row both asked and a
/// transition fences first.
#[test]
fn the_routing_door_reads_a_fence_as_the_rows_do() {
    let work = tempfile::tempdir().expect("tmp");
    let ledger = work.path().join(zerocode_core::jev::ROUTING.ledger);
    let seat = &zerocode_core::jev::ROUTING;
    let newer = seat.rubric_version + 1;
    let current = seat.rubric_version;
    let lines: [(String, bool); 12] = [
        (format!(r#"{{"at":2,"outcome":"answered","elapsedMs":5,"rubricVersion":{newer}}}"#), false),
        (format!(r#"{{"at":2,"outcome":"answered","elapsedMs":5,"rubricVersion" :{newer}}}"#), false),
        (format!(r#"{{"at":2,"outcome":"answered","elapsedMs":5,"rubricVersion":{newer}.5}}"#), true),
        (format!(r#"{{"at":2,"label":"orphan","attempt":"a@1","rubricVersion":{newer},"agreed":true}}"#), true),
        (format!(r#"{{"at":2,"outcome":"answered","elapsedMs":5,"rubricVersion":{newer}"#), true),
        (format!(r#"{{"at":2,"outcome":"answered","elapsedMs":5,"rubricVersion":{current}}}"#), true),
        // t-6877 round 3 (astra R2): what a value spells, a key an object
        // inside the row carries, and a key spelled with an escape.
        (format!(r#"{{"at":2,"outcome":"answered","elapsedMs":5,"rubricVersion":{newer},"note":"transition"}}"#), false),
        (format!(r#"{{"at":2,"outcome":"answered","elapsedMs":5,"rubricVersion":{newer},"meta":{{"transition":"rise"}}}}"#), false),
        (format!(r#"{{"at":2,"outcome":"answered","elapsedMs":5,"rubric\u0056ersion":{newer}}}"#), false),
        (format!(r#"{{"at":2,"outcome":"answered","elapsedMs":5,"rubric\u0056ersion":{current}}}"#), true),
        (format!(r#"{{"at":2,"\u0074ransition":"fall","rubricVersions":[{current}]}}"#), false),
        (
            format!(r#"{{"at":2,"transition":"rise","rubricVersions":[{current}],"outcome":"control","rubricVersion":{newer}}}"#),
            false,
        ),
    ];
    // Every line the door or the rows read apart from where the seat
    // stands, named at once — not the first alone.
    let mut apart = Vec::new();
    for (line, raised) in lines {
        fs::write(&ledger, format!("{}\n{line}\n", rise_of(seat, 1))).expect("write");
        let door = super::super::decision_shadow::raised_at(&ledger);
        let rows = promote::standing(seat, &read_rows(&ledger)) == promote::Stand::Applying;
        if (door, rows) != (raised, raised) {
            apart.push(format!("{line} — raised_at {door}, rows {rows}, not {raised}"));
        }
    }
    assert!(apart.is_empty(), "the routing door and the rows read these lines apart:\n{}", apart.join("\n"));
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
