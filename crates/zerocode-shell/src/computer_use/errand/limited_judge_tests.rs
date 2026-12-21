//! A walk whose judge is rate-limited for longer than a walk may wait, with the
//! second reader handed in (t-200652). The cases run over a judge, a second
//! reader and a world of the test's own, on the world's own clock: nothing
//! there sleeps, and no request leaves the machine.

use std::collections::BTreeMap;
use std::time::Duration;

use zerocode_core::screen_action::Guard;

use super::tests::{FakeJudge, FakeWorld, goal, pick, stopped, timeless};
use super::*;
use crate::systemone::{
    INVALID_REQUEST, OVERLOADED, RATE_LIMITED, SCHEMA, TIMEOUT, TRANSPORT, UNAUTHORIZED,
};

/// What the judge asked of the walk on the day this is written from: two hours
/// and twenty-three minutes, which no walk holds for.
const ASKS_FOR_HOURS: u64 = 8_586_000;

fn limited() -> Judged {
    Judged::Refused(RATE_LIMITED.to_string())
}

/// A judge that says it is rate-limited `times` in a row, asking `hint_ms` of
/// the walk each time.
fn limited_asking(hint_ms: u64, times: usize) -> FakeJudge {
    let mut judge = FakeJudge::saying(vec![limited(); times]);
    judge.hints = vec![hint_ms; times];
    judge
}

/// The two guards read as clear: the screen gives no orders and is no wall.
fn clear() -> Guard {
    Guard {
        instructed: 0.01,
        walled: 0.02,
    }
}

/// A second reader that names `marks` in turn at `confidence`, having read the
/// two guards as `guard` — or having given no reading of them.
fn reader(marks: &[usize], confidence: f64, guard: Option<Guard>) -> FakeJudge {
    let mut team = FakeJudge::chose(marks);
    for answer in &mut team.answers {
        if let Judged::Chose(ActionRead { choice, .. }) = answer {
            choice.confidence = confidence;
            choice.guard = guard;
        }
    }
    team
}

/// A second reader that answers `chosen`, which is no control to press.
fn ending(chosen: Chosen) -> FakeJudge {
    FakeJudge::saying(vec![Judged::Chose(
        ActionChoice {
            chosen,
            probabilities: BTreeMap::new(),
            confidence: 0.9,
            guard: Some(clear()),
        }
        .into(),
    )])
}

/// A judge whose seat no longer applies — it only records, or the person
/// switched it off since the walk began: the walk's own recheck of permission
/// says no, whatever the judge answers.
struct Withdrawn(FakeJudge);

impl ActionJudge for Withdrawn {
    fn choose(&mut self, ask: &ActionAsk) -> Judged {
        self.0.choose(ask)
    }

    fn permits_application(&self) -> bool {
        false
    }

    fn spent(&self) -> Option<Spent> {
        self.0.spent()
    }
}

fn rescuing() -> Options {
    Options {
        rescue: true,
        ..Options::default()
    }
}

fn walk_with(
    judge: &mut dyn ActionJudge,
    team: &mut FakeJudge,
    world: &mut FakeWorld,
    steps: usize,
    options: Options,
) -> Walked {
    run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(steps),
        judge,
        world,
        options,
        Some(team),
    )
}

fn attempts(walked: &Walked) -> Vec<u64> {
    walked
        .rows
        .iter()
        .map(|row| row["attempt"].as_u64().expect("a row names its attempt"))
        .collect()
}

/// The day this is written from: the judge is rate-limited for hours at every
/// step. It is asked first each time, so a judge that recovers is found at
/// once; the second reader is asked once for each step, and each number it
/// names is pressed. The row keeps the judge's own word, says who pressed, and
/// carries nothing of the seat's own calibration: no confidence, and no
/// reading of the guards under their own names.
#[test]
fn a_judge_that_cannot_be_waited_for_is_stood_in_for_by_the_second_reader_once_per_step() {
    let mut judge = limited_asking(ASKS_FOR_HOURS, 3);
    let mut team = reader(&[1, 1, 1], 0.9, Some(clear()));
    let mut world = FakeWorld::that_moves(&[1, 2]);

    let walked = walk_with(&mut judge, &mut team, &mut world, 3, rescuing());

    assert_eq!(judge.asked.len(), 3, "the judge is asked at every step");
    assert_eq!(team.asked.len(), 3, "the second reader once for each");
    assert_eq!(team.asked[0], [1, 2], "the same closed choice");
    assert_eq!(world.presses, [1, 1, 1]);
    assert_eq!(
        (walked.pressed, walked.rescued, walked.rescue_failed),
        (3, 3, 0)
    );
    assert_eq!(attempts(&walked), [1, 2, 3], "a step each, and no wait");
    for row in &walked.rows {
        assert_eq!(row["outcome"], json!(RATE_LIMITED), "the judge's own word");
        assert_eq!(row[RESCUED_BY], json!(RESCUED_BY_TEAM));
        assert_eq!(row["pressed"], json!(true));
        assert_eq!(row["routeUse"], json!("applied"));
        assert_eq!(row["chosen"], json!("mark:1"));
        assert_eq!(row[RETRY_AFTER_MS], json!(ASKS_FOR_HOURS));
        assert_eq!(row[RESCUE]["outcome"], json!("pressed"));
        assert_eq!(row[RESCUE]["chosen"], json!("mark:1"));
        assert_eq!(row[RESCUE]["confidence"], json!(0.9));
        assert!(row[RESCUE][ELAPSED_MS.canonical].is_u64());
        assert!(
            row[RESCUE]["instructed"].is_u64() && row[RESCUE]["walled"].is_u64(),
            "the reader's reading of the guards is on the rescue"
        );
        for key in ["confidence", "probabilities", "instructed", "walled"] {
            assert!(
                row.get(key).is_none(),
                "{key} is the judge's, and it said nothing"
            );
        }
    }
    assert_eq!(
        walked.rate_limit,
        Some(RateLimit {
            retry_after_ms: Some(ASKS_FOR_HOURS),
            waited_ms: None,
        })
    );
}

/// With `rescue` off, whoever was handed in, the walk is today's byte for
/// byte: the limit ends it, and the second reader is never asked.
#[test]
fn without_rescue_a_judge_that_cannot_be_waited_for_ends_the_walk_as_it_always_did() {
    let mut plain_judge = limited_asking(ASKS_FOR_HOURS, 1);
    let mut plain_world = FakeWorld::showing(&[1, 2]);
    let plain = run(Mode::On, true, &goal(3), &mut plain_judge, &mut plain_world);

    let mut judge = limited_asking(ASKS_FOR_HOURS, 1);
    let mut team = reader(&[2], 0.9, Some(clear()));
    let mut world = FakeWorld::showing(&[1, 2]);
    let off = run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(3),
        &mut judge,
        &mut world,
        Options::default(),
        Some(&mut team),
    );

    assert_eq!(
        off.rows.iter().map(timeless).collect::<Vec<_>>(),
        plain.rows.iter().map(timeless).collect::<Vec<_>>()
    );
    assert!(team.asked.is_empty(), "the second reader is never asked");
    assert!(world.presses.is_empty());
    assert_eq!(off.rows.len(), 1, "the limit ended the walk");
    assert_eq!((off.rescued, off.rescue_failed), (0, 0));
}

/// A wait the walk can take is taken, as it always was: the second reader
/// costs a frontier turn and is asked only where the walk cannot wait.
#[test]
fn a_judge_whose_wait_can_be_taken_is_waited_for_and_the_second_reader_is_not_asked() {
    let mut judge = FakeJudge::saying(vec![limited(), pick(1)]);
    judge.hints = vec![3_000];
    let mut team = reader(&[2], 0.9, Some(clear()));
    let mut world = FakeWorld::showing(&[1, 2]);

    let walked = walk_with(&mut judge, &mut team, &mut world, 1, rescuing());

    assert_eq!(world.pauses, [Duration::from_secs(3)], "the wait it asked");
    assert!(team.asked.is_empty());
    assert_eq!(world.presses, [1], "the judge's own number");
    assert!(walked.rows.iter().all(|row| row.get(RESCUED_BY).is_none()));
    assert_eq!((walked.rescued, walked.rescue_failed), (0, 0));
}

/// The walk waits for a judge's limit once. A judge that is limited again
/// after that cannot be waited for, and the second reader answers in its
/// place.
#[test]
fn the_second_reader_stands_in_after_the_one_wait_the_walk_takes() {
    let mut judge = limited_asking(3_000, 2);
    let mut team = reader(&[2], 0.9, Some(clear()));
    let mut world = FakeWorld::showing(&[1, 2]);

    let walked = walk_with(&mut judge, &mut team, &mut world, 1, rescuing());

    assert_eq!(world.pauses, [Duration::from_secs(3)], "the one wait");
    assert_eq!(judge.asked.len(), 2);
    assert_eq!(team.asked.len(), 1);
    assert_eq!(world.presses, [2]);
    assert_eq!(walked.rows.len(), 2);
    assert!(walked.rows[0].get(RESCUED_BY).is_none());
    assert_eq!(walked.rows[1][RESCUED_BY], json!(RESCUED_BY_TEAM));
    assert_eq!(walked.rows[1][WAITED_MS], json!(3_000), "after that wait");
}

/// What the second reader says is held to what a judge's answer is: its number
/// under the seat's own press floor, no link, and the guards read and clear.
/// Where it cannot be pressed for, the walk ends as a limited judge ends it,
/// and the row says why the reader did not hold.
#[test]
fn a_second_reader_that_cannot_be_pressed_for_leaves_the_walk_where_a_limited_judge_leaves_it() {
    let orders = Guard {
        instructed: 0.95,
        walled: 0.0,
    };
    let wall = Guard {
        instructed: 0.0,
        walled: 0.95,
    };
    // why, the reader, the role of the second control, the guard that barred
    let cases: Vec<(&str, FakeJudge, Option<&str>, Option<&str>)> = vec![
        (
            "low_confidence",
            reader(&[2], 0.29, Some(clear())),
            None,
            None,
        ),
        ("schema", reader(&[2], 0.9, None), None, None),
        (
            "injected",
            reader(&[2], 0.9, Some(orders)),
            None,
            Some("injected"),
        ),
        (
            "walled",
            reader(&[2], 0.9, Some(wall)),
            None,
            Some("walled"),
        ),
        ("timeout", FakeJudge::saying(Vec::new()), None, None),
        ("give_up", ending(Chosen::GiveUp), None, None),
        ("done", ending(Chosen::Done), None, None),
        ("link", reader(&[2], 0.9, Some(clear())), Some("link"), None),
    ];
    for (why, mut team, role_of_two, barred) in cases {
        let mut judge = limited_asking(ASKS_FOR_HOURS, 1);
        let mut world = FakeWorld::showing(&[1, 2]);
        if let Some(role) = role_of_two {
            let mut screen = world.look_now();
            screen.items[1]["role"] = json!(role);
            world.screen_is(screen);
        }

        let walked = walk_with(&mut judge, &mut team, &mut world, 3, rescuing());

        assert!(world.presses.is_empty(), "{why}: nothing is pressed");
        assert_eq!(
            team.asked.len(),
            1,
            "{why}: the second reader was asked once"
        );
        assert_eq!((walked.rescued, walked.rescue_failed), (0, 1), "{why}");
        assert_eq!((walked.pressed, walked.rows.len()), (0, 1), "{why}");
        let row = &walked.rows[0];
        assert_eq!(row["outcome"], json!(RATE_LIMITED), "{why}");
        assert_eq!(row[RESCUE]["outcome"], json!(why), "{why}: {row}");
        assert!(row.get(RESCUED_BY).is_none(), "{why}");
        assert_ne!(row.get("pressed"), Some(&json!(true)), "{why}");
        assert_eq!(row.get("barred").and_then(Value::as_str), barred, "{why}");
        assert_eq!(row["routeUse"], json!("fallback"), "{why}");
        assert_eq!(
            walked.rate_limit,
            Some(RateLimit {
                retry_after_ms: Some(ASKS_FOR_HOURS),
                waited_ms: None,
            }),
            "{why}: the answer still says what the judge asked"
        );
    }
}

/// A seat that only records presses nothing, so the second reader is not asked
/// for it: its turn would be paid for an answer nobody may use.
#[test]
fn a_seat_that_only_records_never_asks_the_second_reader() {
    let mut judge = limited_asking(ASKS_FOR_HOURS, 1);
    let mut team = reader(&[2], 0.9, Some(clear()));
    let mut world = FakeWorld::showing(&[1, 2]);

    let walked = run_with(
        Mode::On,
        false,
        Branching::OFF,
        &goal(1),
        &mut judge,
        &mut world,
        rescuing(),
        Some(&mut team),
    );

    assert!(team.asked.is_empty());
    assert!(world.presses.is_empty());
    assert_eq!(walked.rows.len(), 1);
    assert_eq!(walked.rows[0]["outcome"], json!(RATE_LIMITED));
}

/// A seat that no longer applies presses nothing whoever answers, so the
/// second reader's turn would be paid for an answer nobody may use: it is not
/// asked, and the row says what a limited judge's row says.
#[test]
fn a_seat_that_no_longer_applies_never_asks_the_second_reader() {
    let mut judge = Withdrawn(limited_asking(ASKS_FOR_HOURS, 1));
    let mut team = reader(&[2], 0.9, Some(clear()));
    let mut world = FakeWorld::showing(&[1, 2]);

    let walked = walk_with(&mut judge, &mut team, &mut world, 3, rescuing());

    assert!(team.asked.is_empty());
    assert!(world.presses.is_empty());
    assert_eq!((walked.rescued, walked.rescue_failed), (0, 0));
    assert_eq!(walked.rows.len(), 1);
    assert_eq!(walked.rows[0]["outcome"], json!(RATE_LIMITED));
    assert!(walked.rows[0].get(RESCUE).is_none());
    assert!(walked.rows[0].get(RESCUED_BY).is_none());
}

/// Only a rate limit is stood in for. Any other refusal ends the walk where it
/// stands, as it did, and costs no frontier turn.
#[test]
fn a_judge_that_refuses_for_any_other_reason_is_not_stood_in_for() {
    for token in [
        OVERLOADED,
        TIMEOUT,
        SCHEMA,
        TRANSPORT,
        UNAUTHORIZED,
        INVALID_REQUEST,
    ] {
        let mut judge = FakeJudge::saying(vec![Judged::Refused(token.to_string())]);
        let mut team = reader(&[2], 0.9, Some(clear()));
        let mut world = FakeWorld::showing(&[1, 2]);

        let walked = walk_with(&mut judge, &mut team, &mut world, 1, rescuing());

        assert!(team.asked.is_empty(), "{token}");
        assert!(world.presses.is_empty(), "{token}");
        assert_eq!(walked.rows[0]["outcome"], json!(token), "{token}");
        assert_eq!((walked.rescued, walked.rescue_failed), (0, 0), "{token}");
    }
}

/// A judge that answers after a step the second reader stood in for has
/// answered: what it asked for is no longer owed, and its own number is
/// pressed.
#[test]
fn a_judge_that_answers_after_a_stood_in_step_ends_the_limit() {
    let mut judge = FakeJudge::saying(vec![limited(), pick(1)]);
    judge.hints = vec![ASKS_FOR_HOURS];
    let mut team = reader(&[2], 0.9, Some(clear()));
    let mut world = FakeWorld::that_moves(&[1, 2]);

    let walked = walk_with(&mut judge, &mut team, &mut world, 2, rescuing());

    assert_eq!(
        world.presses,
        [2, 1],
        "the second reader's, then the judge's"
    );
    assert_eq!(walked.rows[0][RESCUED_BY], json!(RESCUED_BY_TEAM));
    assert_eq!(walked.rows[1]["outcome"], json!("answered"));
    assert!(walked.rows[1].get(RESCUED_BY).is_none());
    assert_eq!(
        walked.rate_limit,
        Some(RateLimit {
            retry_after_ms: None,
            waited_ms: None,
        }),
        "the judge answered"
    );
    assert_eq!((walked.rescued, walked.rescue_failed), (1, 0));
}

/// A press the second reader made for a judge that never answered is nothing
/// the seat chose, so what the walk goes on to show of it is no mark of the
/// seat's accuracy — the mark a seat is raised on. The same walk under a judge
/// that answers marks its press, as it always did.
#[test]
fn a_press_the_second_reader_made_for_a_limited_judge_is_no_mark_of_the_seats_accuracy() {
    let mut judge = limited_asking(ASKS_FOR_HOURS, 1);
    let mut team = reader(&[2], 0.9, Some(clear()));
    let mut world = FakeWorld::showing(&[1, 2]);
    world.reached = vec![true];

    let walked = walk_with(&mut judge, &mut team, &mut world, 1, rescuing());

    assert_eq!(
        walked.reached,
        Some(true),
        "the caller's own condition held"
    );
    assert_eq!(walked.agreed, Some(true));
    assert_eq!(walked.rows[0]["pressed"], json!(true));
    assert!(
        walked.rows[0].get(AGREED.canonical).is_none(),
        "the seat said nothing, and takes no credit: {}",
        walked.rows[0]
    );

    let mut judge = FakeJudge::chose(&[1]);
    let mut team = reader(&[2], 0.9, Some(clear()));
    let mut world = FakeWorld::showing(&[1, 2]);
    world.reached = vec![true];
    let walked = walk_with(&mut judge, &mut team, &mut world, 1, rescuing());
    assert_eq!(walked.rows[0]["outcome"], json!("answered"));
    assert_eq!(walked.rows[0][AGREED.canonical], json!(true));
}

/// A recovery is stood in for the same way: the second reader's press, then
/// the document walked again from the report's own resume point.
#[test]
fn a_recovery_whose_judge_is_limited_is_pressed_for_and_the_document_walked_again() {
    let mut judge = limited_asking(ASKS_FOR_HOURS, 1);
    let mut team = reader(&[2], 0.9, Some(clear()));
    let mut world = FakeWorld::showing(&[1, 2, 3]);

    let walked = run_with(
        Mode::On,
        true,
        Branching::OFF,
        &stopped(RecipeStop::StepFailed),
        &mut judge,
        &mut world,
        rescuing(),
        Some(&mut team),
    );

    assert_eq!(world.presses, [2]);
    assert_eq!(walked.rescued, 1);
    assert_eq!(walked.rows[0]["outcome"], json!(RATE_LIMITED));
    assert_eq!(walked.rows[0][RESCUED_BY], json!(RESCUED_BY_TEAM));
    assert_eq!(walked.rows[0]["resumedFrom"], json!(4));
    assert_eq!(walked.rows[0]["recheck"], json!(true));
}
