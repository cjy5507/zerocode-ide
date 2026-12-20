//! A walk that sends what it entered (t-197295). The Return is the walk's own
//! move, so what stands between an entry and the key is read here over a
//! world of the test's own: when the Return is offered, how it is judged, and
//! that nothing it does is ever tried a second time.

use std::collections::BTreeMap;

use zerocode_core::screen_action::SUBMIT;

use super::tests::{FakeJudge, entry, goal, pick};
use super::*;

/// What an entry into the field comes to.
#[derive(Clone, Copy)]
enum Entering {
    Verified,
    Unverified,
    Refused,
}

/// A search page's world: one field (number 1) and one button (number 2), and
/// a Return that the world says it holds from the very first look — so the
/// walk's own rule, and not the world's, is what keeps the Return from every
/// question but the one right after a verified entry.
struct SearchWorld {
    screen: Screen,
    entering: Entering,
    /// What `can_submit` answers, whenever it is asked.
    holds_a_return: bool,
    /// What sending the Return comes to.
    sends: Submitted,
    typed: Vec<usize>,
    pressed: Vec<usize>,
    /// How many times the world was asked to send the Return.
    submits: usize,
    sent: bool,
    /// How many acts the page has taken: each one changes what it shows, as
    /// an entry, a press or a Return does.
    acts: usize,
}

impl SearchWorld {
    fn new(entering: Entering, sends: Submitted) -> Self {
        Self::on(entering, sends, vec![button(2, "검색")])
    }

    /// The same page with `controls` beside its field.
    fn on(entering: Entering, sends: Submitted, controls: Vec<Value>) -> Self {
        let mut items = vec![json!({
            "mark": 1, "role": "textbox", "label": "검색어를 입력해주세요",
            "selector": "#q", "centerX": 10.0, "centerY": 20.0,
        })];
        items.extend(controls);
        Self {
            screen: Screen {
                at: Seen::Desk {
                    app: "Chrome".into(),
                    window: "Marketplace".into(),
                },
                items,
                snapshot: Snapshot {
                    epoch: "[4242,91]".into(),
                    fields: vec![json!({
                        "mark": 1, "kind": "text", "secret": false,
                        "label": "검색어를 입력해주세요", "selector": "#q", "value": "",
                        "identity": [25, "AXTextField/검색어", "Marketplace"],
                    })],
                    ..Snapshot::default()
                },
                ..Screen::default()
            },
            entering,
            holds_a_return: true,
            sends,
            typed: Vec::new(),
            pressed: Vec::new(),
            submits: 0,
            sent: false,
            acts: 0,
        }
    }

    /// The page after something was done to it.
    fn acted(&mut self) {
        self.acts += 1;
        self.screen.shows = vec![format!("after act {}", self.acts)];
    }
}

impl World for SearchWorld {
    fn look(&mut self) -> Option<Screen> {
        Some(self.screen.clone())
    }

    fn press(&mut self, mark: usize) -> bool {
        self.pressed.push(mark);
        self.acted();
        true
    }

    fn left_ms(&mut self) -> u64 {
        60_000
    }

    fn types(&self) -> bool {
        true
    }

    fn type_into(&mut self, mark: usize, _goal: &str) -> Typed {
        self.typed.push(mark);
        let (source, chars) = (ValueSource::Reused, 6);
        match self.entering {
            Entering::Verified => {
                self.acted();
                Typed::Entered { source, chars }
            }
            Entering::Unverified => {
                self.acted();
                Typed::Unverified { source, chars }
            }
            Entering::Refused => Typed::Refused(TYPE_REFUSED.to_string()),
        }
    }

    fn can_submit(&self) -> bool {
        self.holds_a_return
    }

    fn submit(&mut self) -> Submitted {
        self.submits += 1;
        self.sent = !matches!(self.sends, Submitted::Refused { .. });
        if self.sent {
            self.acted();
        }
        self.sends.clone()
    }

    fn reached(&mut self) -> Option<bool> {
        Some(self.sent)
    }
}

fn button(mark: usize, label: &str) -> Value {
    json!({
        "mark": mark, "role": "button", "label": label,
        "centerX": 100.0 + mark as f64, "centerY": 40.0,
    })
}

fn judged(chosen: Chosen, confidence: f64) -> Judged {
    Judged::Chose(
        ActionChoice {
            chosen,
            probabilities: BTreeMap::new(),
            confidence,
            guard: None,
        }
        .into(),
    )
}

/// A validated choice to send what the last step entered.
pub(super) fn send(confidence: f64) -> Judged {
    judged(Chosen::Submit, confidence)
}

/// Whether a question, as the wire would carry it, offers the Return.
fn offers_the_return(question: &Value) -> bool {
    question["action"]["criteria"].get(SUBMIT).is_some()
}

pub(super) fn offered(judge: &FakeJudge) -> Vec<bool> {
    judge.questions.iter().map(offers_the_return).collect()
}

/// The Return is offered to exactly one question: the one right after an
/// entry that read back verified. The world holds a Return from its first
/// look, so a question before any typing that offered it would be the walk's
/// own doing — and one after the walk has pressed something else, too.
#[test]
fn the_return_is_offered_only_to_the_question_right_after_a_verified_entry() {
    let mut world = SearchWorld::new(Entering::Verified, Submitted::Sent);
    let mut judge = FakeJudge::saying(vec![entry(1), send(0.9)]);
    let walked = run(Mode::On, true, &goal(5), &mut judge, &mut world);
    assert_eq!(
        offered(&judge),
        [false, true],
        "not before the typing, offered right after it"
    );
    assert_eq!(world.typed, [1]);
    assert_eq!(world.submits, 1, "one Return, asked for once");
    assert_eq!(walked.reached, Some(true));
    assert_eq!(walked.typed, 1);
    assert_eq!(walked.pressed, 2, "the entry and the Return");
    let row = walked.rows.last().expect("a row for the Return");
    assert_eq!(row[OPERATION], SUBMIT);
    assert_eq!(row[walk_words::CHOSEN], SUBMIT);
    assert_eq!(row[walk_words::PRESSED], true);
    assert_eq!(row[CONTROL_KIND], "plain");
    assert_eq!(row[walk_words::RECHECK], true);

    // Pressing something else first leaves the entry behind: the Return is
    // the answer to the entry just made, and no later question's.
    let mut world = SearchWorld::on(
        Entering::Verified,
        Submitted::Sent,
        vec![button(2, "검색"), button(3, "취소")],
    );
    let mut judge = FakeJudge::saying(vec![entry(1), pick(2), judged(Chosen::GiveUp, 0.9)]);
    let walked = run(Mode::On, true, &goal(5), &mut judge, &mut world);
    assert_eq!(offered(&judge), [false, true, false]);
    assert_eq!(world.pressed, [2]);
    assert_eq!(world.submits, 0, "no Return after the walk moved on");
    assert_ne!(walked.reached, Some(true));

    // A question the judge's `more_controls` answered opens another group of
    // the same screen: the entry is still not the step before it.
    let mut world = SearchWorld::new(Entering::Verified, Submitted::Sent);
    let controls: Vec<Value> = (2..=2 + zerocode_core::screen_action::MAX_ACTION_CANDIDATES)
        .map(|mark| button(mark, "항목"))
        .collect();
    world.screen.items.extend(controls.into_iter().skip(1));
    let mut judge = FakeJudge::saying(vec![
        entry(1),
        judged(Chosen::MoreControls, 0.9),
        judged(Chosen::GiveUp, 0.9),
    ]);
    let _ = run(Mode::On, true, &goal(5), &mut judge, &mut world);
    let kinds = offered(&judge);
    assert_eq!(&kinds[..2], [false, true]);
    assert!(
        kinds[2..].iter().all(|offered| !offered),
        "a Return is not carried across a question: {kinds:?}"
    );
    assert_eq!(world.submits, 0);
}

/// A world that holds no road for a Return — the default of every world — is
/// never offered one, whatever it typed.
#[test]
fn a_world_with_no_road_for_a_return_is_never_offered_one() {
    let mut world = SearchWorld::new(Entering::Verified, Submitted::Sent);
    world.holds_a_return = false;
    let mut judge = FakeJudge::saying(vec![entry(1), judged(Chosen::GiveUp, 0.9)]);
    let _ = run(Mode::On, true, &goal(5), &mut judge, &mut world);
    assert_eq!(offered(&judge), [false, false]);
    assert_eq!(world.submits, 0);
}

/// Nothing is offered after an entry that did not read back verified, or one
/// the world refused: the first ends the walk where it stands, as an
/// unverified entry always has, and neither is followed by a Return.
#[test]
fn no_return_follows_an_unverified_or_a_refused_entry() {
    for (entering, reason) in [
        (Entering::Unverified, "type_unverified"),
        (Entering::Refused, TYPE_REFUSED),
    ] {
        let mut world = SearchWorld::new(entering, Submitted::Sent);
        let mut judge = FakeJudge::saying(vec![entry(1), send(0.9), send(0.9)]);
        let walked = run(Mode::On, true, &goal(5), &mut judge, &mut world);
        assert_eq!(judge.questions.len(), 1, "{reason}: the walk asked once");
        assert_eq!(offered(&judge), [false], "{reason}");
        assert_eq!(world.submits, 0, "{reason}");
        assert_eq!(walked.rows.last().unwrap()[REASON], reason);
        assert_ne!(walked.reached, Some(true));
    }
}

/// A judge that names the Return when nobody offered it — before any typing,
/// or after the walk moved on — gets nothing sent, and the row says why.
#[test]
fn a_return_nobody_offered_sends_nothing() {
    let mut world = SearchWorld::new(Entering::Verified, Submitted::Sent);
    let mut judge = FakeJudge::saying(vec![send(0.95)]);
    let walked = run(Mode::On, true, &goal(5), &mut judge, &mut world);
    assert_eq!(world.submits, 0);
    assert_eq!(walked.pressed, 0);
    let row = &walked.rows[0];
    assert_eq!(row[REASON], NO_SUBMIT);
    assert_eq!(row[walk_words::PRESSED], false);
    assert_ne!(walked.reached, Some(true));
}

/// A Return is judged as a press is: the same confidence bar, with the same
/// word on the row (`barred: low_confidence`), and nothing goes out under it.
#[test]
fn a_low_confidence_return_is_barred_like_a_press_and_sends_nothing() {
    for (at, sent) in [(0.3, false), (0.7, true)] {
        let mut world = SearchWorld::new(Entering::Verified, Submitted::Sent);
        let mut judge = FakeJudge::saying(vec![entry(1), send(at)]);
        let walked = run(Mode::On, true, &goal(5), &mut judge, &mut world);
        let row = walked.rows.last().unwrap();
        assert_eq!(world.submits, usize::from(sent), "confidence {at}");
        if sent {
            assert_eq!(row[walk_words::PRESSED], true);
            assert!(row.get(BARRED).is_none());
        } else {
            assert_eq!(row[BARRED], Barred::LowConfidence.as_str(), "{row}");
            assert_eq!(row[walk_words::PRESSED], false);
            assert_eq!(row[CONTROL_KIND], "plain");
            assert_ne!(walked.reached, Some(true));
        }
        assert_eq!(row[walk_words::CHOSEN], SUBMIT);
    }
}

/// A Return can send a message or a form exactly as a press of its button
/// does, so a screen that offers such a button holds the Return to the floor
/// that button's own press would meet: the destructive one, nine in ten.
#[test]
fn a_return_beside_a_control_that_sends_meets_the_destructive_floor() {
    for label in ["메시지 보내기", "Send", "주문 결제", "삭제"] {
        for (at, sent) in [(0.7, false), (0.95, true)] {
            let mut world =
                SearchWorld::on(Entering::Verified, Submitted::Sent, vec![button(2, label)]);
            let mut judge = FakeJudge::saying(vec![entry(1), send(at)]);
            let walked = run(Mode::On, true, &goal(5), &mut judge, &mut world);
            let row = walked.rows.last().unwrap();
            assert_eq!(world.submits, usize::from(sent), "{label} at {at}");
            assert_eq!(row[CONTROL_KIND], "destructive", "{label}: {row}");
            if !sent {
                assert_eq!(
                    row[BARRED],
                    Barred::LowConfidence.as_str(),
                    "{label}: {row}"
                );
            }
        }
    }
    // The field's own words count as well: a Return into a field that says it
    // sends is the send.
    let mut world = SearchWorld::new(Entering::Verified, Submitted::Sent);
    world.screen.items[0]["label"] = json!("전송할 메시지");
    let sure_entry = judged(Chosen::Type(1), 0.95);
    let mut judge = FakeJudge::saying(vec![sure_entry, send(0.7)]);
    let walked = run(Mode::On, true, &goal(5), &mut judge, &mut world);
    assert_eq!(world.typed, [1], "the entry itself met its own floor");
    assert_eq!(world.submits, 0);
    assert_eq!(walked.rows.last().unwrap()[CONTROL_KIND], "destructive");
}

/// The two admissions every press passes before its confidence is read: the
/// seat must be acting, and the screen's own two guards must be clean.
#[test]
fn a_return_meets_the_admissions_a_press_meets() {
    // A seat that only records types nothing, so it never has an entry to
    // send; a Return named anyway is recorded as a recording, not refused as
    // one nobody offered.
    let mut world = SearchWorld::new(Entering::Verified, Submitted::Sent);
    let mut judge = FakeJudge::saying(vec![entry(1)]);
    let walked = run(Mode::Shadow, false, &goal(5), &mut judge, &mut world);
    assert!(world.typed.is_empty() && world.submits == 0);
    assert_eq!(walked.pressed, 0);
    let mut world = SearchWorld::new(Entering::Verified, Submitted::Sent);
    let mut judge = FakeJudge::saying(vec![send(0.95)]);
    let walked = run(Mode::Shadow, false, &goal(5), &mut judge, &mut world);
    assert_eq!(world.submits, 0);
    assert_eq!(
        walked.rows[0][REASON],
        zerocode_core::jev::promote::SEAT_RECORDING
    );
    assert_eq!(walked.rows[0][walk_words::PRESSED], false);

    // A screen that gives the walk orders, or is a wall, is not sent into.
    for (guard, word) in [
        (
            Guard {
                instructed: 1.0,
                walled: 0.0,
            },
            "injected",
        ),
        (
            Guard {
                instructed: 0.0,
                walled: 1.0,
            },
            "walled",
        ),
    ] {
        let mut world = SearchWorld::new(Entering::Verified, Submitted::Sent);
        let Judged::Chose(mut read) = send(0.95) else {
            unreachable!()
        };
        read.choice.guard = Some(guard);
        let mut judge = FakeJudge::saying(vec![entry(1), Judged::Chose(read)]);
        let walked = run(Mode::On, true, &goal(5), &mut judge, &mut world);
        assert_eq!(world.submits, 0, "{word}");
        let row = walked.rows.last().unwrap();
        assert_eq!(row[BARRED], word, "{row}");
        assert_eq!(row[walk_words::PRESSED], false);
    }
}

/// What is asked is asked once. A Return whose delivery nobody heard may have
/// arrived: the walk reads the screen and stops, and never sends it again.
/// One the door refused before any key went out stops the walk too, with the
/// door's own code on the row, and is not retried either.
#[test]
fn a_return_is_never_sent_twice() {
    let mut world = SearchWorld::new(Entering::Verified, Submitted::Unverified);
    let mut judge = FakeJudge::saying(vec![entry(1), send(0.9), send(0.9), pick(2)]);
    let walked = run(Mode::On, true, &goal(5), &mut judge, &mut world);
    assert_eq!(world.submits, 1);
    assert_eq!(judge.questions.len(), 2, "the walk asked nothing after it");
    let row = walked.rows.last().unwrap();
    assert_eq!(row[REASON], SUBMIT_UNVERIFIED);
    assert_eq!(
        walked.pressed, 2,
        "the entry, and the Return that may have gone"
    );
    assert_eq!(
        walked.reached,
        Some(true),
        "what the caller's own condition says is still read once"
    );

    let mut world = SearchWorld::new(
        Entering::Verified,
        Submitted::Refused {
            reason: SUBMIT_REFUSED,
            code: Some("focus_changed".to_string()),
        },
    );
    let mut judge = FakeJudge::saying(vec![entry(1), send(0.9), send(0.9), pick(2)]);
    let walked = run(Mode::On, true, &goal(5), &mut judge, &mut world);
    assert_eq!(world.submits, 1);
    assert_eq!(judge.questions.len(), 2);
    let row = walked.rows.last().unwrap();
    assert_eq!(row[REASON], SUBMIT_REFUSED);
    assert_eq!(row[walk_words::REFUSAL], "focus_changed");
    assert_eq!(row[walk_words::PRESSED], false);
    assert_eq!(walked.pressed, 1, "the entry only");
    assert_ne!(walked.reached, Some(true));
}
