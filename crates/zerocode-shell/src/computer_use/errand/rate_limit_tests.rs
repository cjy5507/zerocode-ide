//! A walk whose judge says it is rate-limited (t-198466): it waits the judge's
//! own time once, then asks again from a fresh look. The cases run over a
//! judge and a world of the test's own, on the world's own clock — nothing
//! there sleeps — except the two at the end, which cross a real socket and the
//! desk's real wait, the longest of them 5 ms.

use std::collections::BTreeMap;
use std::time::Duration;

use zerocode_core::screen_action::SUBMIT;

use super::submit_tests::{offered, send};
use super::tests::{FakeJudge, FakeWorld, entry, goal, pick, stopped};
use super::*;
use crate::systemone::{
    INVALID_REQUEST, OVERLOADED, RATE_LIMITED, SCHEMA, TIMEOUT, TRANSPORT, UNAUTHORIZED,
};

fn limited() -> Judged {
    Judged::Refused(RATE_LIMITED.to_string())
}

/// A judge that says it is rate-limited, asking `hint_ms` of the walk, and
/// then answers `then`.
fn limited_then(hint_ms: u64, then: Vec<Judged>) -> FakeJudge {
    let mut answers = vec![limited()];
    answers.extend(then);
    let mut judge = FakeJudge::saying(answers);
    judge.hints = vec![hint_ms];
    judge
}

fn secs(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

fn millis(row: &Value, key: &str) -> Option<u64> {
    row.get(key).and_then(Value::as_u64)
}

fn outcomes(walked: &Walked) -> Vec<String> {
    walked
        .rows
        .iter()
        .map(|row| row["outcome"].as_str().unwrap_or_default().to_string())
        .collect()
}

fn attempts(walked: &Walked) -> Vec<u64> {
    walked
        .rows
        .iter()
        .map(|row| row["attempt"].as_u64().expect("a row names its attempt"))
        .collect()
}

/// The judge says it is rate-limited, then answers: the walk asks twice, the
/// second time from a fresh look, and the step it was cut short in is taken —
/// a goal of one step is still served, because the wait is no step.
#[test]
fn a_rate_limited_judgment_is_asked_again_from_a_fresh_look_and_the_step_completes() {
    let mut judge = FakeJudge::saying(vec![limited(), pick(1)]);
    let mut world = FakeWorld::showing(&[1, 2]);

    let walked = run(Mode::On, true, &goal(1), &mut judge, &mut world);

    assert_eq!(judge.asked.len(), 2, "one request for the limit, one after");
    assert_eq!(world.looks, 2, "the second question is asked of a new look");
    assert_eq!(world.presses, [1], "nothing was pressed before the answer");
    assert_eq!(walked.pressed, 1);
    assert_eq!(attempts(&walked), [1, 1], "the same attempt again");
    assert_eq!(walked.rows[0]["outcome"], json!(RATE_LIMITED));
    assert_eq!(walked.rows[1]["pressed"], json!(true));
}

/// The judge asks three seconds. Exactly two requests are made, with one wait
/// of at least that on the world's clock and one fresh look after it; the
/// step completes, the wait is no step, and no input is replayed.
#[test]
fn a_judge_that_asks_three_seconds_is_waited_for_once_and_asked_again() {
    let mut judge = limited_then(3_000, vec![pick(1)]);
    let mut world = FakeWorld::showing(&[1, 2]);

    let walked = run(Mode::On, true, &goal(1), &mut judge, &mut world);

    assert_eq!(judge.asked.len(), 2, "exactly two requests");
    assert_eq!(world.pauses, [secs(3)], "one wait, as long as it asked");
    assert!(world.spent_ms >= 3_000, "the world's clock saw the wait");
    assert_eq!(
        world.looks,
        world.looks_at_pause[0] + 1,
        "one fresh look after the wait"
    );
    assert_eq!(world.presses, [1], "no input was replayed");
    assert_eq!(walked.pressed, 1);
    assert_eq!(attempts(&walked), [1, 1], "the wait is no step");
    assert_eq!(outcomes(&walked), [RATE_LIMITED, "answered"]);

    let limited_row = &walked.rows[0];
    assert_eq!(millis(limited_row, RETRY_AFTER_MS), Some(3_000));
    assert_eq!(
        millis(limited_row, WAIT_MS),
        Some(3_000),
        "the wait it plans"
    );
    assert!(limited_row.get(WAITED_MS).is_none());
    let answered = &walked.rows[1];
    assert_eq!(millis(answered, WAITED_MS), Some(3_000), "the wait it took");
    assert!(answered.get(RETRY_AFTER_MS).is_none());
    assert_eq!(answered["pressedBefore"], json!(0));
    assert_eq!(
        walked.rate_limit,
        Some(RateLimit {
            retry_after_ms: None,
            waited_ms: Some(3_000),
        }),
        "the judge answered: what it asked for was waited out"
    );
}

/// The provider's wait is a minimum: a judge that asks for less than the
/// backoff gets exactly that, and one that asks for the cap gets the cap.
#[test]
fn the_wait_is_what_the_judge_asked_for_never_shortened() {
    for (hint_ms, left_ms) in [
        (500, 60_000),
        (2_000, 60_000),
        (20_000, 60_000),
        (3_000, 4_501),
    ] {
        let mut judge = limited_then(hint_ms, vec![pick(1)]);
        let mut world = FakeWorld::showing(&[1, 2]);
        world.left_ms = left_ms;

        let walked = run(Mode::On, true, &goal(1), &mut judge, &mut world);

        assert_eq!(
            world.pauses,
            [Duration::from_millis(hint_ms)],
            "{hint_ms} ms asked, {left_ms} ms left"
        );
        assert_eq!(world.presses, [1], "{hint_ms} ms asked");
        assert_eq!(walked.pressed, 1);
    }
}

/// A judge that names no time is waited for the short backoff, once.
#[test]
fn a_judge_that_names_no_time_is_waited_for_two_seconds() {
    let mut judge = FakeJudge::saying(vec![limited(), pick(1)]);
    let mut world = FakeWorld::showing(&[1, 2]);

    let walked = run(Mode::On, true, &goal(1), &mut judge, &mut world);

    assert_eq!(world.pauses, [RATE_LIMIT_BACKOFF]);
    assert_eq!(RATE_LIMIT_BACKOFF, secs(2));
    assert_eq!(world.presses, [1]);
    let limited_row = &walked.rows[0];
    assert!(limited_row.get(RETRY_AFTER_MS).is_none(), "it named none");
    assert_eq!(millis(limited_row, WAIT_MS), Some(2_000));
    assert_eq!(millis(&walked.rows[1], WAITED_MS), Some(2_000));
}

/// A second rate limit ends the walk as it ended before the walk ever waited:
/// both rows are kept, the second says what it waited for and what the judge
/// asks now, and nothing was pressed.
#[test]
fn a_judge_still_rate_limited_after_the_wait_ends_the_walk_with_both_rows() {
    let mut judge = FakeJudge::saying(vec![limited(), limited(), pick(1)]);
    judge.hints = vec![3_000, 5_000];
    let mut world = FakeWorld::showing(&[1, 2]);

    let walked = run(Mode::On, true, &goal(3), &mut judge, &mut world);

    assert_eq!(world.pauses, [secs(3)], "it waits once");
    assert_eq!(judge.asked.len(), 2, "and asks once more");
    assert!(world.presses.is_empty());
    assert_eq!(outcomes(&walked), [RATE_LIMITED, RATE_LIMITED]);
    assert_eq!(attempts(&walked), [1, 1]);
    assert_eq!(millis(&walked.rows[0], RETRY_AFTER_MS), Some(3_000));
    assert_eq!(millis(&walked.rows[0], WAIT_MS), Some(3_000));
    let second = &walked.rows[1];
    assert_eq!(millis(second, WAITED_MS), Some(3_000));
    assert_eq!(millis(second, RETRY_AFTER_MS), Some(5_000));
    assert!(second.get(WAIT_MS).is_none(), "no second wait was planned");
    assert_eq!(
        walked.rate_limit,
        Some(RateLimit {
            retry_after_ms: Some(5_000),
            waited_ms: Some(3_000),
        })
    );
}

/// A wait the walk cannot take is not taken: one that is over the cap, and one
/// that would leave the call too little for a question. The walk ends as it
/// always did, but its row and its answer say what the judge asked.
#[test]
fn a_wait_over_the_cap_or_past_the_calls_clock_is_not_taken() {
    let over = u64::try_from(RATE_LIMIT_WAIT_CAP.as_millis()).expect("a short cap") + 1;
    for (hint, left_ms) in [
        (Some(over), 600_000),
        (Some(60_000), 600_000),
        (Some(u64::MAX), 600_000),
        // The step bar after the wait is the judgment's own wall, 1.5 s.
        (Some(3_000), 4_500),
        (Some(1_000), 2_000),
        (None, 3_500),
    ] {
        let mut judge = FakeJudge::saying(vec![limited(), pick(1)]);
        judge.hints = hint.into_iter().collect();
        let mut world = FakeWorld::showing(&[1, 2]);
        world.left_ms = left_ms;

        let walked = run(Mode::On, true, &goal(3), &mut judge, &mut world);

        let said = format!("hint {hint:?}, {left_ms} ms left");
        assert!(world.pauses.is_empty(), "{said}");
        assert_eq!(judge.asked.len(), 1, "{said}: no second request");
        assert_eq!(world.looks, 1, "{said}");
        assert!(world.presses.is_empty(), "{said}");
        assert_eq!(walked.rows.len(), 1, "{said}");
        let row = &walked.rows[0];
        assert_eq!(row["outcome"], json!(RATE_LIMITED), "{said}");
        assert_eq!(millis(row, RETRY_AFTER_MS), hint, "{said}");
        assert!(row.get(WAIT_MS).is_none(), "{said}");
        assert_eq!(
            walked.rate_limit,
            Some(RateLimit {
                retry_after_ms: hint,
                waited_ms: None,
            }),
            "{said}"
        );
    }
}

/// Where the wait is taken the walk's answer says so, and where it is not it
/// carries the wait the judge asked.
#[test]
fn the_answer_says_whether_the_walk_waited_how_long_and_why() {
    let waited = RateLimit {
        retry_after_ms: None,
        waited_ms: Some(3_004),
    };
    assert_eq!(
        waited.said(),
        json!({ "why": RATE_LIMITED, "waited": true, WAITED_MS: 3_004 })
    );
    let asked = RateLimit {
        retry_after_ms: Some(60_000),
        waited_ms: None,
    };
    assert_eq!(
        asked.said(),
        json!({ "why": RATE_LIMITED, "waited": false, RETRY_AFTER_MS: 60_000 })
    );
    let both = RateLimit {
        retry_after_ms: Some(5_000),
        waited_ms: Some(3_000),
    };
    assert_eq!(
        both.said(),
        json!({ "why": RATE_LIMITED, "waited": true, WAITED_MS: 3_000, RETRY_AFTER_MS: 5_000 })
    );
    assert_eq!(
        RateLimit::default().said(),
        json!({ "why": RATE_LIMITED, "waited": false })
    );
}

/// What the walk may wait for, and when, is one small rule.
#[test]
fn the_wait_a_walk_takes_is_the_judges_own_within_the_cap_and_the_calls_clock() {
    let step = u64::try_from(ACTION_DEADLINE.as_millis()).expect("a short deadline");
    assert_eq!(rate_wait(None, 60_000), Some(RATE_LIMIT_BACKOFF));
    assert_eq!(rate_wait(Some(3_000), 60_000), Some(secs(3)));
    assert_eq!(
        rate_wait(Some(500), 60_000),
        Some(Duration::from_millis(500))
    );
    // The cap is the most it will wait, not a wait it is under.
    assert_eq!(rate_wait(Some(20_000), 60_000), Some(RATE_LIMIT_WAIT_CAP));
    assert_eq!(rate_wait(Some(20_001), 60_000), None);
    assert_eq!(rate_wait(Some(u64::MAX), u64::MAX), None);
    // What is left after it must still hold a question: more than the wall.
    assert_eq!(rate_wait(Some(3_000), 3_000 + step), None);
    assert_eq!(rate_wait(Some(3_000), 3_000 + step + 1), Some(secs(3)));
    assert_eq!(rate_wait(None, 2_000 + step), None);
    assert_eq!(rate_wait(None, 2_000 + step + 1), Some(RATE_LIMIT_BACKOFF));
    assert_eq!(rate_wait(Some(3_000), 0), None);
}

/// A stop that comes while the walk waits ends it: nothing asks again, no
/// look is taken, and the row says the wait did not run to its end.
#[test]
fn a_stop_during_the_wait_ends_the_walk_without_asking_again() {
    let mut judge = limited_then(3_000, vec![pick(1)]);
    let mut world = FakeWorld::showing(&[1, 2]);
    world.pause_cut = Some(Duration::from_millis(500));

    let walked = run(Mode::On, true, &goal(3), &mut judge, &mut world);

    assert_eq!(world.pauses, [secs(3)]);
    assert_eq!(judge.asked.len(), 1, "it never asked again");
    assert_eq!(world.looks, 1, "and took no look");
    assert!(world.presses.is_empty());
    assert_eq!(walked.rows.len(), 1);
    let row = &walked.rows[0];
    assert_eq!(row["outcome"], json!(RATE_LIMITED));
    assert_eq!(millis(row, WAIT_MS), Some(3_000));
    assert_eq!(millis(row, WAITED_MS), Some(500), "what it did wait");
    assert_eq!(row[WAIT_STOPPED], json!(WAIT_STOPPED_INTERRUPTED));
    assert_eq!(
        walked.rate_limit,
        Some(RateLimit {
            retry_after_ms: Some(3_000),
            waited_ms: Some(500),
        })
    );
}

/// A wait the call's own clock ends says so in its own word.
#[test]
fn a_call_that_runs_out_of_time_during_the_wait_says_the_deadline_ended_it() {
    let mut judge = limited_then(3_000, vec![pick(1)]);
    let mut world = FakeWorld::showing(&[1, 2]);
    world.pause_runs_out = true;

    let walked = run(Mode::On, true, &goal(3), &mut judge, &mut world);

    assert_eq!(judge.asked.len(), 1);
    assert_eq!(world.looks, 1);
    assert_eq!(walked.rows.len(), 1);
    assert_eq!(walked.rows[0][WAIT_STOPPED], json!(WAIT_STOPPED_DEADLINE));
}

/// A screen the walk saw before the wait is not the one it asks about after
/// it: the question is rebuilt from the look the wait ended in front of.
#[test]
fn a_screen_that_changed_during_the_wait_is_asked_about_as_the_new_screen() {
    let mut judge = limited_then(3_000, vec![pick(7)]);
    let mut world = FakeWorld::showing(&[1, 2]);
    world.screen_after_pause = Some(FakeWorld::showing(&[5, 6, 7]).look_now());

    let walked = run(Mode::On, true, &goal(1), &mut judge, &mut world);

    assert_eq!(
        judge.asked,
        [vec![1, 2], vec![5, 6, 7]],
        "the second question is the new screen's"
    );
    assert_eq!(world.presses, [7]);
    assert_eq!(walked.pressed, 1);
    assert_eq!(attempts(&walked), [1, 1]);
}

/// Another judge's refusal is not a limit: every other word ends the walk at
/// once, with no wait, no second request and no hint.
#[test]
fn every_other_refusal_ends_the_walk_at_once_without_a_wait() {
    for token in [
        TIMEOUT,
        OVERLOADED,
        UNAUTHORIZED,
        TRANSPORT,
        INVALID_REQUEST,
        SCHEMA,
        "http_503",
        "no_key",
    ] {
        let mut judge = FakeJudge::saying(vec![Judged::Refused(token.to_string()), pick(1)]);
        judge.hints = vec![3_000];
        let mut world = FakeWorld::showing(&[1, 2]);

        let walked = run(Mode::On, true, &goal(3), &mut judge, &mut world);

        assert!(world.pauses.is_empty(), "{token}");
        assert_eq!(judge.asked.len(), 1, "{token}");
        assert_eq!(world.looks, 1, "{token}");
        assert!(world.presses.is_empty(), "{token}");
        assert_eq!(outcomes(&walked), [token], "{token}");
        let row = &walked.rows[0];
        for key in [RETRY_AFTER_MS, WAIT_MS, WAITED_MS, WAIT_STOPPED] {
            assert!(row.get(key).is_none(), "{token}: {key} on {row}");
        }
        assert_eq!(walked.rate_limit, None, "{token}");
    }
}

/// A judgment begun ahead of the walk is the walk's own business: when the
/// judge's answer to it is the limit, the walk waits, and the question it asks
/// after the wait is asked in turn — nothing begun ahead is used for it.
#[test]
fn a_judgment_begun_ahead_is_never_used_after_a_rate_limit() {
    let mut judge = FakeJudge::saying(vec![pick(1), limited(), pick(2)]);
    judge.hints = vec![3_000];
    let mut world = FakeWorld::showing(&[1, 2]);

    let walked = run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(2),
        &mut judge,
        &mut world,
        Options {
            overlap: true,
            rescue: false,
            act_line: None,
        },
        None,
    );

    assert_eq!(judge.begun, [vec![2]], "one question was begun ahead");
    assert_eq!(judge.finished, 1, "and it was the limit's answer");
    assert_eq!(
        judge.asked,
        [vec![1, 2], vec![2]],
        "the question after the wait is asked in turn"
    );
    assert_eq!(world.pauses, [secs(3)]);
    assert_eq!(world.presses, [1, 2]);
    assert_eq!(outcomes(&walked), ["answered", RATE_LIMITED, "answered"]);
    assert_eq!(walked.rows[1][OVERLAP], json!(OVERLAP_USED));
    assert_eq!(millis(&walked.rows[1], RETRY_AFTER_MS), Some(3_000));
    assert!(
        walked.rows[2].get(OVERLAP).is_none(),
        "nothing begun ahead answered it: {}",
        walked.rows[2]
    );
    assert_eq!(walked.overlapped, 1);
    assert_eq!(walked.discarded, 0);
}

/// The wait is no stand on a screen that does not move: a walk on a still
/// screen ends where it always did, at the third look, whether or not it
/// waited on the way.
#[test]
fn a_wait_counts_no_stand_on_a_screen_that_does_not_move() {
    let mut judge = FakeJudge::saying(vec![pick(1), limited(), pick(2), pick(2)]);
    judge.hints = vec![3_000];
    let mut world = FakeWorld::showing(&[1, 2]);

    let walked = run(Mode::On, true, &goal(5), &mut judge, &mut world);

    assert_eq!(world.presses, [1, 2]);
    assert_eq!(
        outcomes(&walked),
        ["answered", RATE_LIMITED, "answered", "stuck"]
    );
    assert_eq!(attempts(&walked), [1, 2, 2, 3]);
    assert_eq!(
        judge.asked,
        [vec![1, 2], vec![2], vec![2]],
        "what was spent on this screen is still spent after the wait"
    );
    assert_eq!(walked.rows[2]["pressedBefore"], json!(1));
    assert_eq!(walked.pressed, 2);
}

/// A world that waits for nothing — every world that does not say so — ends
/// the walk where it stands, as it did before a walk waited at all, and the
/// row says the wait never ran. A stopped walk's clearing is such a walk.
#[test]
fn a_world_that_waits_for_nothing_ends_the_walk_where_it_stands() {
    struct Still {
        screen: Screen,
        looks: usize,
        presses: Vec<usize>,
    }
    impl World for Still {
        fn look(&mut self) -> Option<Screen> {
            self.looks += 1;
            Some(self.screen.clone())
        }
        fn press(&mut self, mark: usize) -> bool {
            self.presses.push(mark);
            true
        }
        fn left_ms(&mut self) -> u64 {
            60_000
        }
    }
    let still = || Still {
        screen: FakeWorld::showing(&[1, 2]).look_now(),
        looks: 0,
        presses: Vec::new(),
    };

    for errand in [goal(3), stopped(RecipeStop::StepFailed)] {
        let mut judge = limited_then(3_000, vec![pick(1)]);
        let mut world = still();

        let walked = run(Mode::On, true, &errand, &mut judge, &mut world);

        assert_eq!(judge.asked.len(), 1, "{}", errand.key());
        assert_eq!(world.looks, 1);
        assert!(world.presses.is_empty());
        assert_eq!(walked.rows.len(), 1);
        let row = &walked.rows[0];
        assert_eq!(row["outcome"], json!(RATE_LIMITED));
        assert_eq!(millis(row, WAITED_MS), Some(0), "it waited for nothing");
        assert_eq!(row[WAIT_STOPPED], json!(WAIT_STOPPED_INTERRUPTED));
        assert!(walked.report.is_none());
        assert_eq!(
            walked.rate_limit,
            Some(RateLimit {
                retry_after_ms: Some(3_000),
                waited_ms: None,
            }),
            "the answer does not say the walk waited"
        );
    }
}

/// A judge that refuses for another reason after the wait ends the walk with
/// that reason; what the first limit asked for has been waited out, and the
/// answer no longer asks it of whoever goes on.
#[test]
fn a_refusal_after_the_wait_that_is_no_rate_limit_ends_the_walk_with_its_own_word() {
    let mut judge = limited_then(3_000, vec![Judged::Refused(TIMEOUT.to_string())]);
    let mut world = FakeWorld::showing(&[1, 2]);

    let walked = run(Mode::On, true, &goal(3), &mut judge, &mut world);

    assert_eq!(world.pauses, [secs(3)]);
    assert_eq!(judge.asked.len(), 2);
    assert!(world.presses.is_empty());
    assert_eq!(outcomes(&walked), [RATE_LIMITED, TIMEOUT]);
    let second = &walked.rows[1];
    assert_eq!(millis(second, WAITED_MS), Some(3_000));
    assert!(second.get(RETRY_AFTER_MS).is_none());
    assert_eq!(
        walked.rate_limit,
        Some(RateLimit {
            retry_after_ms: None,
            waited_ms: Some(3_000),
        })
    );
}

// ---- The Return a walk was about to send ------------------------------------

/// The field's text, as the look reads it once an entry went in.
const TYPED: &str = "acme widget";
const WINDOW: &str = "Acme catalog";
const DOCUMENT: &str = "[4242,91]";

/// The catalog page as the desktop reads it: a field (number 1) holding
/// `field`, a button (number 2), in `window` and the document `document`.
fn catalog(window: &str, document: &str, field: &str) -> Screen {
    Screen {
        at: Seen::Desk {
            app: "Acme Browser".into(),
            window: window.into(),
        },
        items: vec![
            json!({
                "mark": 1, "role": "textbox", "label": "Search the catalog",
                "selector": "#q", "centerX": 10.0, "centerY": 20.0,
            }),
            json!({
                "mark": 2, "role": "button", "label": "Search",
                "centerX": 102.0, "centerY": 40.0,
            }),
        ],
        snapshot: Snapshot {
            epoch: document.into(),
            fields: vec![json!({
                "mark": 1, "kind": "text", "secret": false,
                "label": "Search the catalog", "selector": "#q", "value": field,
                "identity": [25, "AXTextField/Search", WINDOW],
            })],
            ..Snapshot::default()
        },
        ..Screen::default()
    }
}

/// A desktop world that earns a Return the way the real one does: the entry
/// reads back, and the Return stands while the look still shows the window and
/// the document the entry was made in — which says nothing of what the field
/// holds. A wait may change the page.
struct Catalog {
    screen: Screen,
    /// Whether the field's text shows in the look once typed.
    reads_back: bool,
    earned: Option<(Seen, String)>,
    typed: Vec<usize>,
    submits: usize,
    waits: Vec<Duration>,
    after_wait: Option<Screen>,
    left: u64,
}

impl Catalog {
    fn new() -> Self {
        Self {
            screen: catalog(WINDOW, DOCUMENT, ""),
            reads_back: true,
            earned: None,
            typed: Vec::new(),
            submits: 0,
            waits: Vec::new(),
            after_wait: None,
            left: 60_000,
        }
    }
}

impl World for Catalog {
    fn look(&mut self) -> Option<Screen> {
        Some(self.screen.clone())
    }

    fn press(&mut self, _mark: usize) -> bool {
        true
    }

    fn left_ms(&mut self) -> u64 {
        self.left
    }

    fn pause(&mut self, wait: Duration) -> bool {
        self.waits.push(wait);
        self.left -= u64::try_from(wait.as_millis()).expect("a short wait");
        if let Some(screen) = self.after_wait.take() {
            self.screen = screen;
        }
        true
    }

    fn types(&self) -> bool {
        true
    }

    fn type_into(&mut self, mark: usize, _goal: &str) -> Typed {
        self.typed.push(mark);
        if self.reads_back {
            self.screen.snapshot.fields[0]["value"] = json!(TYPED);
        }
        self.screen.shows = vec!["typed".to_string()];
        self.earned = Some((self.screen.at.clone(), self.screen.snapshot.epoch.clone()));
        Typed::Entered {
            source: ValueSource::Reused,
            chars: TYPED.chars().count(),
        }
    }

    fn can_submit(&self) -> bool {
        self.earned.as_ref().is_some_and(|(at, document)| {
            *at == self.screen.at && *document == self.screen.snapshot.epoch
        })
    }

    /// Asked for once, as the desk world's is, and refused where its proof no
    /// longer stands: whatever the judge names, the world is the last guard.
    fn submit(&mut self) -> Submitted {
        if !self.can_submit() {
            return Submitted::refused(SUBMIT_MOVED);
        }
        self.submits += 1;
        Submitted::Sent
    }

    fn reached(&mut self) -> Option<bool> {
        Some(self.submits > 0)
    }
}

/// A page that stood still through the wait is the page the Return was earned
/// on: the Return is offered again, and sent once — the entry is not typed a
/// second time.
#[test]
fn a_return_the_walk_was_about_to_send_is_offered_again_when_the_page_stood_through_the_wait() {
    let mut page = Catalog::new();
    let mut judge = FakeJudge::saying(vec![entry(1), limited(), send(0.9)]);
    judge.hints = vec![3_000];

    let walked = run(Mode::On, true, &goal(5), &mut judge, &mut page);

    assert_eq!(
        offered(&judge),
        [false, true, true],
        "offered after the entry, and again after the wait"
    );
    assert_eq!(page.waits, [secs(3)]);
    assert_eq!(page.typed, [1], "typed once");
    assert_eq!(page.submits, 1, "sent once");
    assert_eq!(walked.reached, Some(true));
    assert_eq!(outcomes(&walked), ["answered", RATE_LIMITED, "answered"]);
    assert_eq!(attempts(&walked), [1, 2, 2]);
    assert_eq!(walked.rows[2][OPERATION], SUBMIT);
    assert_eq!(walked.rows[2][walk_words::PRESSED], true);
    assert_eq!(walked.pressed, 2, "the entry and the Return");
}

/// A page that is not the one the entry was made in earns no Return through
/// the old proof, whatever changed while the walk waited — the document, the
/// window in front, or the text in the field. The question is rebuilt from the
/// new screen and does not offer the Return; and a judge that names one
/// anyway sends nothing, stopped by the walk where the entry no longer holds
/// and by the world where its own proof no longer stands.
#[test]
fn a_page_that_changed_during_the_wait_is_never_sent_a_return_through_the_old_proof() {
    let other_document = {
        let mut screen = catalog(WINDOW, "[4242,92]", TYPED);
        screen.items.push(json!({
            "mark": 3, "role": "button", "label": "Cancel",
            "centerX": 104.0, "centerY": 40.0,
        }));
        screen
    };
    let other_window = catalog("Acme checkout", DOCUMENT, TYPED);
    let other_text = catalog(WINDOW, DOCUMENT, "something else");
    for (changed, after, marks, stopped_by) in [
        ("the document", other_document, vec![1, 2, 3], NO_SUBMIT),
        (
            "the window in front",
            other_window,
            vec![1, 2],
            SUBMIT_MOVED,
        ),
        ("the text in the field", other_text, vec![1, 2], NO_SUBMIT),
    ] {
        let mut page = Catalog::new();
        page.after_wait = Some(after);
        let mut judge = FakeJudge::saying(vec![entry(1), limited(), send(0.9)]);
        judge.hints = vec![3_000];

        let walked = run(Mode::On, true, &goal(5), &mut judge, &mut page);

        assert_eq!(
            offered(&judge),
            [false, true, false],
            "{changed}: the Return is not offered after the wait"
        );
        assert_eq!(
            judge.asked.last(),
            Some(&marks),
            "{changed}: the question is the new screen's"
        );
        assert_eq!(page.submits, 0, "{changed}: nothing was sent");
        assert_eq!(page.typed, [1], "{changed}: nothing was typed again");
        let last = walked.rows.last().expect("the walk's last row");
        assert_eq!(last[REASON], stopped_by, "{changed}: {last}");
        assert_eq!(last[walk_words::PRESSED], false, "{changed}");
        assert_ne!(walked.reached, Some(true), "{changed}");
    }
}

/// A judge asked again of a page that was still being drawn is offered the
/// Return its walk was about to send, while the field holds what was typed.
#[test]
fn a_return_is_offered_again_once_the_page_the_judge_gave_up_on_is_drawn() {
    for (field, offers) in [
        (TYPED, [false, true, true]),
        ("something else", [false, true, false]),
    ] {
        let mut page = Catalog::new();
        let mut drawn = catalog(WINDOW, DOCUMENT, field);
        drawn.shows = vec!["Suggestions".to_string()];
        page.after_wait = Some(drawn);
        let give_up = ActionChoice {
            chosen: Chosen::GiveUp,
            probabilities: BTreeMap::new(),
            confidence: 0.5,
            guard: None,
        };
        let mut judge = FakeJudge::saying(vec![entry(1), Judged::Chose(give_up.into()), send(0.9)]);

        let _ = run(Mode::On, true, &goal(5), &mut judge, &mut page);

        assert_eq!(offered(&judge), offers, "{field}");
        assert_eq!(page.submits, usize::from(offers[2]), "{field}");
        assert_eq!(page.typed, [1], "{field}: typed once");
    }
}

/// A field whose text the look never showed cannot be told to hold it still:
/// a wait leaves the Return unoffered rather than trust a proof nobody read.
#[test]
fn a_return_for_a_field_whose_text_was_never_read_is_not_offered_after_a_wait() {
    let mut page = Catalog::new();
    page.reads_back = false;
    let mut judge = FakeJudge::saying(vec![entry(1), limited(), send(0.9)]);
    judge.hints = vec![3_000];

    let _ = run(Mode::On, true, &goal(5), &mut judge, &mut page);

    assert_eq!(
        offered(&judge),
        [false, true, false],
        "offered before the wait as ever, not after it"
    );
    assert_eq!(page.submits, 0);
}

/// Waiting touches nothing a walk remembers about what it has done: the
/// Return of an entry that was never waited on is offered where it always
/// was, and a limit that is not waited for leaves no Return behind.
#[test]
fn a_walk_that_does_not_wait_offers_the_return_exactly_as_before() {
    let mut page = Catalog::new();
    let mut judge = FakeJudge::saying(vec![entry(1), send(0.9)]);

    let walked = run(Mode::On, true, &goal(5), &mut judge, &mut page);

    assert_eq!(offered(&judge), [false, true]);
    assert_eq!(page.submits, 1);
    assert!(page.waits.is_empty());
    assert_eq!(walked.rate_limit, None);
}

// ---- The whole road: a page, the window's judge, a real socket ----------------

/// The first request answers `429` with a wait of 5 ms; every one after it
/// answers.
const LIMITED_ONCE: &[&str] = &[
    "HTTP/1.1 429 Too Many Requests\r\nretry-after-ms: 5",
    "HTTP/1.1 200 OK",
];

/// The walk's answer to its caller, as `zerocode-computer walk --json` says it.
fn said_by(road: &super::tests::GoalRoad) -> Value {
    assert_eq!(road.answer.exit_code, 0, "{}", road.answer.stdout);
    serde_json::from_str::<Value>(&road.answer.stdout).expect("a JSON answer")["result"].clone()
}

fn verbs(road: &super::tests::GoalRoad) -> Vec<&str> {
    road.sent.iter().map(|argv| argv[0].as_str()).collect()
}

/// Down the real road — `run_goal`, a page, the window's judge over a socket
/// that says `429` once and then answers — a walk takes its one step: two
/// requests to the judge, a look before the first and a look before the
/// second, one click and no more, and an answer that says it waited, how long
/// and why. The wait is the judge's own 5 ms, slept on the desk's own clock.
#[test]
fn a_walk_whose_judge_says_429_once_waits_and_takes_its_step_down_the_real_road() {
    let _hand = crate::tests::computer_desktop_wait::ONE_HAND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let road = super::tests::goal_road_over(Mode::On, false, None, None, LIMITED_ONCE);

    let said = said_by(&road);
    assert_eq!(
        road.asked.len(),
        2,
        "two requests to the judge: {:?}",
        road.asked
    );
    let sent = verbs(&road);
    let click = sent
        .iter()
        .position(|verb| *verb == "click")
        .expect("a press");
    assert_eq!(
        sent[..click]
            .iter()
            .filter(|verb| **verb == "marks")
            .count(),
        2,
        "a look before each question: {sent:?}"
    );
    assert_eq!(
        sent.iter().filter(|verb| **verb == "click").count(),
        1,
        "the press is made once: {sent:?}"
    );
    assert_eq!(said[walk_words::PRESSED], json!(1), "{said}");

    let rows = said[walk_words::ROWS].as_array().expect("the walk's rows");
    assert_eq!(rows.len(), 2, "{said}");
    assert_eq!(rows[0]["outcome"], json!(RATE_LIMITED));
    assert_eq!(rows[0][walk_words::ATTEMPT], json!(1));
    assert_eq!(millis(&rows[0], RETRY_AFTER_MS), Some(5));
    assert_eq!(millis(&rows[0], WAIT_MS), Some(5));
    assert_eq!(rows[1]["outcome"], json!("answered"));
    assert_eq!(
        rows[1][walk_words::ATTEMPT],
        json!(1),
        "the wait is no step"
    );
    assert_eq!(rows[1][walk_words::PRESSED], json!(true));
    let waited = millis(&rows[1], WAITED_MS).expect("the wait the walk took");
    assert!(waited >= 5, "{waited} ms is less than the 5 ms asked");

    let limit = &said[RATE_LIMIT];
    assert_eq!(limit["why"], json!(RATE_LIMITED), "{said}");
    assert_eq!(limit["waited"], json!(true), "{said}");
    assert_eq!(millis(limit, WAITED_MS), Some(waited), "{said}");
    assert!(limit.get(RETRY_AFTER_MS).is_none(), "{said}");
    assert!(
        !road.answer.stdout.contains("test-key"),
        "no key in the answer"
    );
}

/// A judge that never stops saying `429`, with a wait the walk will not take:
/// one request, no wait, no press, and an answer — in words and in JSON —
/// that says the judge was rate-limited and what it asks.
#[test]
fn a_walk_whose_judge_asks_a_minute_is_not_waited_for_and_says_what_it_asked() {
    let _hand = crate::tests::computer_desktop_wait::ONE_HAND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let road = super::tests::goal_road_over(
        Mode::On,
        false,
        None,
        None,
        &["HTTP/1.1 429 Too Many Requests\r\nRetry-After: 60"],
    );

    let said = said_by(&road);
    assert_eq!(road.asked.len(), 1, "no second request: {:?}", road.asked);
    assert!(
        !verbs(&road).contains(&"click"),
        "nothing was pressed: {:?}",
        verbs(&road)
    );
    assert_eq!(said[walk_words::PRESSED], json!(0), "{said}");
    let rows = said[walk_words::ROWS].as_array().expect("the walk's rows");
    assert_eq!(rows.len(), 1, "{said}");
    assert_eq!(rows[0]["outcome"], json!(RATE_LIMITED));
    assert_eq!(millis(&rows[0], RETRY_AFTER_MS), Some(60_000));
    assert!(
        rows[0].get(WAIT_MS).is_none(),
        "no wait was planned: {said}"
    );
    assert_eq!(
        said[RATE_LIMIT],
        json!({ "why": RATE_LIMITED, "waited": false, RETRY_AFTER_MS: 60_000 })
    );
    assert_eq!(
        crate::agent_tools_runtime::goal_text(&said),
        "Search flights to London: not reached after 0 press(es) \
         — the judge was rate-limited; it asks 60000 ms before another try"
    );
}
