//! What a walk by judgment may do, and what it may not.

use std::collections::BTreeMap;
use std::time::Duration;

use super::*;
use zerocode_core::computer_flow::{Confirm, EvidenceLevel, Fingerprint, Money};
use zerocode_core::computer_use_protocol::marks::same_legend;
use zerocode_core::jev::door::{REDACTED_LINES_KEY, REQUESTS_KEY};
use zerocode_core::jev::summary::{HTTP_VERSION, MODEL};
use zerocode_core::screen_action::{DONE, GIVE_UP};

/// One control the page is showing.
fn control(mark: usize, label: &str) -> Value {
    json!({
        "mark": mark,
        "role": "button",
        "label": label,
        "centerX": 100.0 + mark as f64,
        "centerY": 40.0,
    })
}

/// A judge that answers what the test says, and counts what it was asked —
/// presses, comparisons (t-6044), and the questions begun ahead of the walk
/// (t-6132).
pub(super) struct FakeJudge {
    pub(super) answers: Vec<Judged>,
    pub(super) asked: Vec<Vec<usize>>,
    /// The comparisons it answers, in order; empty refuses.
    pub(super) compares: Vec<Compared>,
    /// The comparisons it was asked: the candidates offered, in order.
    pub(super) compared: Vec<Vec<usize>>,
    /// The state of the last comparison it was asked, as the wire would
    /// carry it.
    pub(super) compared_state: Vec<Value>,
    /// The questions it was asked ahead of the walk ([`ActionJudge::begin`]),
    /// answered from the same list on a thread of their own.
    pub(super) begun: Vec<Vec<usize>>,
    /// The state of each question begun ahead, as the wire would carry it.
    pub(super) begun_state: Vec<Value>,
    /// Every question's heads as the wire would carry them, asked in turn
    /// or begun ahead, in the order they were asked (t-6720).
    pub(super) questions: Vec<Value>,
    /// Whether it asks ahead at all — a judge that cannot answers `None`.
    overlaps: bool,
    /// How long one answer takes, in turn or ahead.
    latency: Duration,
    /// What [`ActionJudge::finish`] handed back.
    pub(super) finished: usize,
    /// The waits it hands out, in order, one with each `rate_limited` refusal
    /// it answers — what the wire's account carries as
    /// [`Spent::retry_after_ms`]; a refusal with none left comes without one.
    pub(super) hints: Vec<u64>,
    /// What the last answer cost at the door, when it was a hint's refusal.
    said: Option<Spent>,
}

impl FakeJudge {
    pub(super) fn chose(marks: &[usize]) -> Self {
        Self::saying(marks.iter().map(|mark| pick(*mark)).collect())
    }
    pub(super) fn saying(answers: Vec<Judged>) -> Self {
        Self {
            answers,
            asked: Vec::new(),
            compares: Vec::new(),
            compared: Vec::new(),
            compared_state: Vec::new(),
            begun: Vec::new(),
            begun_state: Vec::new(),
            questions: Vec::new(),
            overlaps: true,
            latency: Duration::ZERO,
            finished: 0,
            hints: Vec::new(),
            said: None,
        }
    }
    /// The same judge, each answer taking `ms`.
    fn slow(mut self, ms: u64) -> Self {
        self.latency = Duration::from_millis(ms);
        self
    }
    fn next_answer(&mut self) -> Judged {
        let judged = if self.answers.is_empty() {
            Judged::Refused("timeout".to_string())
        } else {
            self.answers.remove(0)
        };
        self.said = match &judged {
            Judged::Refused(token)
                if token == crate::systemone::RATE_LIMITED && !self.hints.is_empty() =>
            {
                Some(Spent {
                    requests: 1,
                    retry_after_ms: Some(self.hints.remove(0)),
                    ..Spent::default()
                })
            }
            _ => None,
        };
        judged
    }
}

/// A validated choice to type into the field `field`, as the pure module
/// would have read one: the action head said [`TYPE_TEXT`] and the field's
/// head named `field` (t-6720).
pub(super) fn entry(field: usize) -> Judged {
    judged_choice(Chosen::Type(field), 0.7)
}

/// A validated choice of `mark`, as the pure module would have read one.
pub(super) fn pick(mark: usize) -> Judged {
    judged_choice(Chosen::Mark(mark), 0.7)
}

fn judged_choice(chosen: Chosen, confidence: f64) -> Judged {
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

impl ActionJudge for FakeJudge {
    fn choose(&mut self, ask: &ActionAsk) -> Judged {
        self.asked.push(ask.marks().to_vec());
        self.questions.push(ask.questions.clone());
        std::thread::sleep(self.latency);
        self.next_answer()
    }

    fn begin(&mut self, ask: &ActionAsk) -> Option<Pending> {
        if !self.overlaps {
            return None;
        }
        self.begun.push(ask.marks().to_vec());
        self.begun_state.push(ask.state.clone());
        self.questions.push(ask.questions.clone());
        let judged = self.next_answer();
        let spent = self.said.take();
        let latency = self.latency;
        let (done, waited) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            std::thread::sleep(latency);
            let _ = done.send(Done { judged, spent });
        });
        Some(Pending::new(ask.clone(), waited))
    }

    fn finish(&mut self, done: Done) -> Judged {
        self.finished += 1;
        self.said = done.spent;
        done.judged
    }

    fn spent(&self) -> Option<Spent> {
        self.said.clone()
    }

    fn compare(&mut self, ask: &zerocode_core::branching::BranchAsk) -> Compared {
        self.compared.push(ask.marks().to_vec());
        self.compared_state.push(ask.state.clone());
        if self.compares.is_empty() {
            Compared::Refused("timeout".to_string())
        } else {
            self.compares.remove(0)
        }
    }
}

// ---- A value seat of the test's own (t-6720) ----

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use zerocode_core::type_value::{FieldLook, ValueRow};

use super::value::{ValueWriter, Values, Written};

/// The words each of a [`Pen`]'s writes was asked about.
pub(super) type AskedAbout = Rc<RefCell<Vec<String>>>;

/// A writer that writes what the test says, counts every write and keeps
/// the words each write was asked about.
pub(super) struct Pen {
    value: String,
    writes: Rc<Cell<usize>>,
    asked: AskedAbout,
}

impl Pen {
    pub(super) fn writing(value: &str) -> (Self, Rc<Cell<usize>>, AskedAbout) {
        let writes = Rc::new(Cell::new(0));
        let asked = Rc::new(RefCell::new(Vec::new()));
        (
            Self {
                value: value.to_string(),
                writes: Rc::clone(&writes),
                asked: Rc::clone(&asked),
            },
            writes,
            asked,
        )
    }
}

impl ValueWriter for Pen {
    fn row(&self) -> Option<&'static ValueRow> {
        zerocode_core::type_value::chosen()
    }

    /// A writer the test set up.
    fn ready(&self) -> bool {
        true
    }

    fn write(&mut self, look: &FieldLook<'_>, _left: Duration) -> Result<Written, String> {
        self.writes.set(self.writes.get() + 1);
        self.asked
            .borrow_mut()
            .push(zerocode_core::type_value::render(look));
        Ok(Written {
            value: self.value.clone(),
            model: self.row().map(|row| row.model.clone()).unwrap_or_default(),
            ms: 5,
            // `auto`'s visible passing over: Claude's login at its wall,
            // Codex's writing (t-10372).
            answered: value::Answered {
                road: zerocode_core::type_value::GeneratorRoad::CodexLogin.word(),
                model: self.row().map(|row| row.model.clone()).unwrap_or_default(),
                passed: vec![format!("claude_login={}", value::QUOTA_WALL)],
            },
        })
    }
}

/// A memory of the test's own, as large as the window's.
pub(super) fn memory() -> Arc<Mutex<Values>> {
    Arc::new(Mutex::new(Values::new(
        zerocode_core::computer_use::WALK_STEPS_MAX,
    )))
}

/// A world that answers what the test says and remembers what was done to it —
/// shared with the wire's tests, which put the live judge in front of it.
pub(super) struct FakeWorld {
    changing_text: bool,
    navigation: &'static [Navigation],
    navigated: Vec<Navigation>,
    navigation_after: Option<(usize, Screen)>,
    screen: Option<Screen>,
    pub(super) presses: Vec<usize>,
    pub(super) withdraw_after_press: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub(super) observed: Vec<Option<Value>>,
    press_takes: bool,
    walked_from: Vec<usize>,
    /// The step each re-walk says it stopped at; `None` means it finished.
    walks: Vec<Option<usize>>,
    pub(super) left_ms: u64,
    /// Whether every press renumbers the screen — a world that moves.
    moves: bool,
    /// Whether only every second press moves the screen — a world where a
    /// press lands on the screen it was pressed on half the time, which is
    /// where a judgment begun on the last look can be used.
    moves_every_other: bool,
    /// How long a press holds the walk — the door's own landing, which a
    /// judgment begun ahead runs behind.
    press_holds: Duration,
    /// What the caller's own condition answers, press by press; a world whose
    /// caller wrote no condition has none.
    pub(super) reached: Vec<bool>,
    /// The device's saved states (t-6044): `None` is a world that cannot
    /// save — a page, an iOS simulator. `Some(cost)` saves in `cost` ms of
    /// the world's own clock.
    pub(super) snapshots: Option<u64>,
    /// What each press leads to, by mark: the screen's items after it. A
    /// mark not named here leaves the screen as it was (or, for a world
    /// that moves, renumbers it as before).
    pub(super) leads_to: BTreeMap<usize, Vec<Value>>,
    /// Whether a load takes; a world whose load fails stays where the last
    /// press put it.
    pub(super) restore_takes: bool,
    /// Every save, load and forget, in order: `("save", name)` and so on.
    pub(super) snapshot_log: Vec<(&'static str, String)>,
    /// The screen the last save kept, restored on load.
    saved_screen: Option<Screen>,
    /// What one press and one look cost, in ms of the world's own clock.
    pub(super) press_ms: u64,
    pub(super) look_ms: u64,
    /// How much of `left_ms` the world has spent — the clock a test reads.
    pub(super) spent_ms: u64,
    /// What each press says of its screen settling (t-6385): `None` is a
    /// world whose press does not wait for that — a page, the desktop.
    pub(super) settles: Option<Value>,
    /// Whether a settled press hands back the screen it stopped on — a
    /// phone's press asked for a preview.
    pub(super) settles_on_screen: bool,
    /// What that preview shows instead of the screen, when it disagrees with
    /// the full look (an element only the grid finds).
    pub(super) preview_items: Option<Vec<Value>>,
    /// Whether a judgment begun before a press can stand for the next look's
    /// question here — `false` for a phone's world.
    pub(super) asks_before_press: bool,
    /// How long one look holds the walk — what a judgment begun on a settled
    /// screen runs behind.
    pub(super) look_holds: Duration,
    /// What a press that answers before its page settles says of the settle
    /// once it is waited for (a page's `--settle-later`, t-9712): `None` is a
    /// world whose press settles before it answers, or needs no settle.
    pub(super) settles_later: Option<Value>,
    /// What the page shows the moment the press is made, when that is not
    /// what it settles on (a late result, a page still moving).
    pub(super) unsettled_items: Option<Vec<Value>>,
    /// Whether the page, the moment the press is made, still shows what it
    /// showed before the press — a result a fetch renders after the press
    /// answered — so each press sets `unsettled_items` to the page it was
    /// made on.
    pub(super) unsettled_lags: bool,
    /// How long waiting for that settle holds the walk — what a judgment
    /// begun on the page the press changed runs behind.
    pub(super) settle_holds: Duration,
    /// Whether a press that leaves the page's legend as it was pressed on
    /// settles before it answers, as the browser door's does (t-9876): it
    /// says how as a settled press ([`World::settled`]) and leaves nothing
    /// for later; a press that moved the legend still leaves its settle.
    pub(super) settles_a_still_legend: bool,
    /// How the last press settled before it answered, when it did.
    settled_inside: Option<Value>,
    /// Why a press's door sent nothing, press by press ([`World::press_refusal`]):
    /// a press named here does not take.
    pub(super) refusals: Vec<Option<&'static str>>,
    /// Whether the last press left its settle for later, and how many such
    /// settles the walk waited for.
    settling: bool,
    pub(super) settles_waited: usize,
    /// How many looks the walk took.
    pub(super) looks: usize,
    /// Every wait the walk asked this world for ([`World::pause`]), in order,
    /// and how many looks it had taken when each began. A wait moves the
    /// world's own clock and sleeps for none.
    pub(super) pauses: Vec<Duration>,
    pub(super) looks_at_pause: Vec<usize>,
    /// How much of a wait the world's clock sees before something ends it, as
    /// a stop would; `None` is a wait that passes whole.
    pub(super) pause_cut: Option<Duration>,
    /// Whether the call's own clock runs out during a wait: all that is left
    /// of it goes, and the wait ends.
    pub(super) pause_runs_out: bool,
    /// The screen the world shows from the end of the first wait on — what
    /// moved while the walk waited.
    pub(super) screen_after_pause: Option<Screen>,
}

impl FakeWorld {
    pub(super) fn showing(marks: &[usize]) -> Self {
        Self {
            changing_text: false,
            navigation: &[],
            navigated: Vec::new(),
            navigation_after: None,
            screen: Some(Screen {
                shows: Vec::new(),
                at: Seen::Page {
                    host: "app.local".into(),
                    path: "/settings".into(),
                },
                items: marks.iter().map(|mark| control(*mark, "저장")).collect(),
                snapshot: Snapshot::default(),
            }),
            presses: Vec::new(),
            withdraw_after_press: None,
            observed: Vec::new(),
            press_takes: true,
            walked_from: Vec::new(),
            walks: vec![None],
            left_ms: 60_000,
            moves: false,
            moves_every_other: false,
            press_holds: Duration::ZERO,
            reached: Vec::new(),
            snapshots: None,
            leads_to: BTreeMap::new(),
            restore_takes: true,
            snapshot_log: Vec::new(),
            saved_screen: None,
            press_ms: 0,
            look_ms: 0,
            spent_ms: 0,
            settles: None,
            settles_on_screen: false,
            preview_items: None,
            asks_before_press: true,
            look_holds: Duration::ZERO,
            settles_later: None,
            unsettled_items: None,
            unsettled_lags: false,
            settle_holds: Duration::ZERO,
            settles_a_still_legend: false,
            settled_inside: None,
            refusals: Vec::new(),
            settling: false,
            settles_waited: 0,
            looks: 0,
            pauses: Vec::new(),
            looks_at_pause: Vec::new(),
            pause_cut: None,
            pause_runs_out: false,
            screen_after_pause: None,
        }
    }

    /// The same world as an Android phone that can be saved and loaded
    /// (t-6044), showing `marks`.
    pub(super) fn android(marks: &[usize]) -> Self {
        let mut world = Self::showing(marks);
        if let Some(screen) = world.screen.as_mut() {
            screen.at = Seen::Phone {
                platform: zerocode_core::computer_use::EmulatorPlatform::Android,
                device: "Pixel_6".into(),
            };
        }
        world.snapshots = Some(0);
        world
    }

    fn spend(&mut self, ms: u64) {
        self.spent_ms = self.spent_ms.saturating_add(ms);
        self.left_ms = self.left_ms.saturating_sub(ms);
    }

    /// The same world, whose screen shows different words after every press.
    pub(super) fn that_moves(marks: &[usize]) -> Self {
        Self {
            moves: true,
            ..Self::showing(marks)
        }
    }

    /// The same world, whose screen moves after every second press only.
    fn that_moves_every_other(marks: &[usize]) -> Self {
        Self {
            moves_every_other: true,
            ..Self::showing(marks)
        }
    }

    /// The same world, each press holding the walk `ms`.
    fn holding(mut self, ms: u64) -> Self {
        self.press_holds = Duration::from_millis(ms);
        self
    }

    /// Stand the world on `screen` — a fixture's, say (t-6187).
    pub(super) fn screen_is(&mut self, screen: Screen) {
        self.screen = Some(screen);
    }

    /// The screen the world stands on now, for a test to change a piece of.
    pub(super) fn look_now(&self) -> Screen {
        self.screen.clone().expect("a world that shows a screen")
    }
}

impl World for FakeWorld {
    fn navigation(&self) -> &'static [Navigation] {
        self.navigation
    }

    fn navigate(&mut self, action: Navigation) -> bool {
        self.navigated.push(action);
        if self
            .navigation_after
            .as_ref()
            .is_some_and(|(after, _)| *after == self.navigated.len())
        {
            self.screen = self.navigation_after.take().map(|(_, screen)| screen);
        }
        true
    }

    fn look(&mut self) -> Option<Screen> {
        self.looks += 1;
        if self.changing_text
            && let Some(screen) = &mut self.screen
        {
            screen.shows = vec![format!("Reading {}", self.looks)];
        }
        self.spend(self.look_ms);
        std::thread::sleep(self.look_holds);
        self.screen.clone()
    }
    fn press(&mut self, mark: usize) -> bool {
        self.observed.push(crate::run_evidence::observation());
        self.presses.push(mark);
        if self.press_refusal().is_some() {
            return false;
        }
        if let Some(allowed) = &self.withdraw_after_press {
            allowed.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        self.settling = self.press_takes && self.settles_later.is_some();
        self.settled_inside = None;
        let pressed_on = self.screen.as_ref().map(|screen| screen.items.clone());
        if self.unsettled_lags {
            self.unsettled_items.clone_from(&pressed_on);
        }
        // Time first — the world's own clock, then the door's landing — then
        // whether the screen moved, then where the press led.
        self.spend(self.press_ms);
        std::thread::sleep(self.press_holds);
        let round = self.presses.len();
        let moves = self.moves || (self.moves_every_other && round.is_multiple_of(2));
        if self.press_takes
            && moves
            && let Some(screen) = self.screen.as_mut()
        {
            // A screen that moved: same numbers, different words.
            for item in &mut screen.items {
                item["label"] = json!(format!("저장 {round}"));
            }
        }
        if self.press_takes
            && let Some(leads_to) = self.leads_to.get(&mark)
            && let Some(screen) = self.screen.as_mut()
        {
            screen.items.clone_from(leads_to);
        }
        // The door's own rule (t-9876): the page, the moment the press is
        // made, still reads the legend it was made on, so its settle ends
        // before it answers.
        if self.settles_a_still_legend && self.settling {
            let left = self
                .unsettled_items
                .clone()
                .or_else(|| self.screen.as_ref().map(|screen| screen.items.clone()));
            if left
                .as_deref()
                .zip(pressed_on.as_deref())
                .is_some_and(|(left, on)| same_legend(on, left))
            {
                self.settling = false;
                self.settled_inside.clone_from(&self.settles_later);
            }
        }
        self.press_takes
    }

    fn press_refusal(&self) -> Option<&'static str> {
        *self.refusals.get(self.presses.len().checked_sub(1)?)?
    }

    fn save(&mut self) -> Option<Saved> {
        let cost = self.snapshots?;
        self.spend(cost);
        let name = format!("fake-{}", self.snapshot_log.len());
        self.snapshot_log.push(("save", name.clone()));
        self.saved_screen = self.screen.clone();
        Some(Saved {
            name,
            took_ms: cost,
        })
    }

    fn restore(&mut self, saved: &Saved) -> bool {
        self.snapshot_log.push(("load", saved.name.clone()));
        if let Some(cost) = self.snapshots {
            self.spend(cost);
        }
        if !self.restore_takes {
            return false;
        }
        self.screen = self.saved_screen.clone();
        true
    }

    fn forget(&mut self, saved: &Saved) {
        self.snapshot_log.push(("forget", saved.name.clone()));
    }

    fn reached(&mut self) -> Option<bool> {
        if self.reached.is_empty() {
            return None;
        }
        Some(self.reached.remove(0))
    }
    fn settled(&mut self) -> Option<Settled> {
        if let Some(note) = self.settled_inside.clone() {
            return Some(Settled { note, screen: None });
        }
        let note = self.settles.clone()?;
        let screen = self
            .settles_on_screen
            .then(|| self.screen.clone())
            .flatten()
            .map(|mut screen| {
                if let Some(items) = &self.preview_items {
                    screen.items.clone_from(items);
                }
                screen
            });
        Some(Settled { note, screen })
    }
    fn unsettled(&mut self) -> Option<Screen> {
        if !self.settling {
            return None;
        }
        let mut screen = self.screen.clone()?;
        if let Some(items) = &self.unsettled_items {
            screen.items.clone_from(items);
        }
        Some(screen)
    }
    fn settle(&mut self) -> Option<Settled> {
        if !std::mem::take(&mut self.settling) {
            return None;
        }
        let note = self.settles_later.clone()?;
        self.settles_waited += 1;
        std::thread::sleep(self.settle_holds);
        Some(Settled {
            note,
            screen: self.screen.clone(),
        })
    }
    fn asks_ahead_of_the_press(&self) -> bool {
        self.asks_before_press
    }
    fn walk_from(&mut self, step: usize) -> Option<Value> {
        self.walked_from.push(step);
        let stopped = if self.walks.is_empty() {
            None
        } else {
            self.walks.remove(0)
        };
        Some(match stopped {
            None => json!({ "done": true, "stoppedAt": Value::Null }),
            Some(at) => json!({ "done": false, "stoppedAt": at }),
        })
    }
    fn left_ms(&mut self) -> u64 {
        self.left_ms
    }

    fn pause(&mut self, wait: Duration) -> bool {
        self.pauses.push(wait);
        self.looks_at_pause.push(self.looks);
        let wait_ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
        let passed = if self.pause_runs_out {
            self.left_ms
        } else {
            self.pause_cut.map_or(wait_ms, |cut| {
                u64::try_from(cut.as_millis())
                    .unwrap_or(u64::MAX)
                    .min(wait_ms)
            })
        };
        self.spend(passed);
        if let Some(screen) = self.screen_after_pause.take() {
            self.screen = Some(screen);
        }
        self.pause_cut.is_none() && !self.pause_runs_out
    }
}

pub(super) fn stopped(stop: RecipeStop) -> Errand<'static> {
    Errand {
        goal: "settings smoke",
        why: Why::Cleared {
            stop,
            step: "click",
            refusal: "the selector matched nothing",
            next: 4,
        },
        flow: None,
        moves_money: false,
    }
}

/// A goal walk of `steps` presses, with nothing failed.
pub(super) fn goal(steps: usize) -> Errand<'static> {
    Errand {
        goal: "채팅방 열기",
        why: Why::Goal { steps },
        flow: None,
        moves_money: false,
    }
}

fn navigation_choice(action: Navigation) -> Judged {
    judged_choice(Chosen::Navigate(action), 0.95)
}

#[test]
fn a_goal_reaches_later_visible_controls_without_another_host_turn_or_fake_actions() {
    let cap = zerocode_core::screen_action::MAX_ACTION_CANDIDATES;
    let target = cap * 2 + 1;
    for changing_text in [false, true] {
        let mut world = FakeWorld::showing(&(1..=target).collect::<Vec<_>>());
        world.changing_text = changing_text;
        world.reached = vec![true];
        let mut judge = FakeJudge::saying(vec![
            judged_choice(Chosen::MoreControls, 0.9),
            judged_choice(Chosen::MoreControls, 0.9),
            pick(target),
        ]);
        let walked = run(Mode::On, true, &goal(3), &mut judge, &mut world);
        assert_eq!(walked.reached, Some(true));
        assert_eq!(world.presses, [target]);
        assert_eq!(walked.pressed, 1);
        assert_eq!(
            judge.asked,
            [
                (1..=cap).collect::<Vec<_>>(),
                (cap + 1..=cap * 2).collect::<Vec<_>>(),
                vec![target],
            ]
        );
    }
}

#[test]
fn scrolling_and_waiting_reach_a_new_control_in_one_goal_walk() {
    let mut world = FakeWorld::showing(&[1]);
    world.navigation = &Navigation::ALL;
    world.navigation_after = Some((3, FakeWorld::showing(&[7]).look_now()));
    world.reached = vec![false, false, false, true];
    let mut judge = FakeJudge::saying(vec![
        navigation_choice(Navigation::ScrollDown),
        navigation_choice(Navigation::Wait),
        navigation_choice(Navigation::Wait),
        pick(7),
    ]);
    let walked = run(Mode::On, true, &goal(4), &mut judge, &mut world);
    assert_eq!(walked.reached, Some(true));
    assert_eq!(world.presses, [7]);
    assert_eq!(
        world.navigated,
        [Navigation::ScrollDown, Navigation::Wait, Navigation::Wait]
    );
    assert_eq!(walked.pressed, 2);
    assert_eq!(walked.rows.last().unwrap()["pressedBefore"], 1);
    assert_eq!(judge.asked.len(), 4);
}

#[test]
fn pixel_inspection_reaches_new_controls_without_counting_as_input() {
    let mut world = FakeWorld::showing(&[1]);
    world.navigation = &[Navigation::ReadPixels];
    world.navigation_after = Some((1, FakeWorld::showing(&[7]).look_now()));
    world.reached = vec![true];
    let mut judge = FakeJudge::saying(vec![navigation_choice(Navigation::ReadPixels), pick(7)]);
    let walked = run(Mode::On, true, &goal(2), &mut judge, &mut world);
    assert_eq!(walked.reached, Some(true));
    assert_eq!(walked.pressed, 1);
    assert_eq!(world.presses, [7]);
}

#[test]
fn an_empty_loading_screen_can_wait_and_then_finish_without_repeating_an_action() {
    let mut world = FakeWorld::showing(&[]);
    world.navigation = &[Navigation::Wait];
    world.navigation_after = Some((1, FakeWorld::showing(&[7]).look_now()));
    world.reached = vec![false, true];
    let mut judge = FakeJudge::saying(vec![navigation_choice(Navigation::Wait), pick(7)]);
    let walked = run(Mode::On, true, &goal(2), &mut judge, &mut world);
    assert_eq!(walked.reached, Some(true));
    assert_eq!(world.presses, [7]);
    assert_eq!(walked.pressed, 1);
}

#[test]
fn waiting_on_an_unchanged_screen_is_bounded_and_earns_no_actions() {
    let mut world = FakeWorld::showing(&[]);
    world.navigation = &[Navigation::Wait];
    let mut judge = FakeJudge::saying(vec![
        navigation_choice(Navigation::Wait);
        WALK_WAIT_LIMIT + 1
    ]);
    let walked = run(
        Mode::On,
        true,
        &goal(WALK_WAIT_LIMIT + 2),
        &mut judge,
        &mut world,
    );
    assert_eq!(world.navigated.len(), WALK_WAIT_LIMIT);
    assert_eq!(walked.pressed, 0);
    assert_eq!(
        walked.rows.last().unwrap()[walk_words::OUTCOME],
        walk_words::STUCK
    );
    assert!(
        walked
            .rows
            .iter()
            .all(|row| row.get(walk_words::PRESSED) != Some(&json!(true)))
    );
}

#[test]
fn navigation_obeys_the_same_admission_as_a_press() {
    for (mode, acting, confidence, guard) in [
        (Mode::Off, false, 0.95, None),
        (Mode::Shadow, false, 0.95, None),
        (Mode::On, true, 0.01, None),
        (
            Mode::On,
            true,
            0.95,
            Some(Guard {
                instructed: 1.0,
                walled: 0.0,
            }),
        ),
    ] {
        let mut world = FakeWorld::showing(&[1]);
        world.navigation = &Navigation::ALL;
        let mut choice = navigation_choice(Navigation::ScrollDown);
        if let Judged::Chose(read) = &mut choice {
            read.choice.confidence = confidence;
            read.choice.guard = guard;
        }
        let mut judge = FakeJudge::saying(vec![choice]);
        let walked = run(mode, acting, &goal(1), &mut judge, &mut world);
        assert!(world.navigated.is_empty());
        assert_eq!(walked.pressed, 0);
    }
}

#[test]
fn progress_in_visible_text_or_document_identity_is_not_a_stuck_screen() {
    let before = FakeWorld::showing(&[1]).look_now();
    let mut after = before.clone();
    after.shows.push("Ready".into());
    assert!(!before.same_as(&after));
    after.shows.clear();
    after.snapshot.epoch = "new-document".into();
    assert!(!before.same_as(&after));
}

#[test]
fn entering_several_fields_with_unchanged_labels_keeps_making_progress() {
    struct FormWorld {
        fields: Vec<Value>,
        entered: Vec<usize>,
    }

    impl World for FormWorld {
        fn look(&mut self) -> Option<Screen> {
            Some(Screen {
                items: self
                    .fields
                    .iter()
                    .map(|field| {
                        json!({
                            "mark": field["mark"], "role": "textbox", "label": field["label"],
                            "selector": field["selector"], "centerX": 10.0, "centerY": 20.0,
                        })
                    })
                    .collect(),
                snapshot: Snapshot {
                    epoch: "form".into(),
                    fields: self.fields.clone(),
                    ..Snapshot::default()
                },
                ..Screen::default()
            })
        }

        fn press(&mut self, _mark: usize) -> bool {
            false
        }

        fn left_ms(&mut self) -> u64 {
            60_000
        }

        fn types(&self) -> bool {
            true
        }

        fn type_into(&mut self, mark: usize, _goal: &str) -> Typed {
            let Some(field) = self.fields.iter_mut().find(|field| field["mark"] == mark) else {
                return Typed::Refused(NO_FIELD.into());
            };
            field["value"] = json!("entered");
            self.entered.push(mark);
            Typed::Entered {
                source: ValueSource::Reused,
                chars: "entered".len(),
            }
        }

        fn reached(&mut self) -> Option<bool> {
            Some(self.fields.iter().all(|field| field["value"] == "entered"))
        }
    }

    let mut world = FormWorld {
        fields: (1..=3).map(|mark| json!({
            "mark": mark, "kind": "text", "secret": false,
            "label": format!("Field {mark}"), "selector": format!("#field-{mark}"), "value": "",
        })).collect(),
        entered: Vec::new(),
    };
    let mut judge = FakeJudge::saying(vec![entry(1), entry(2), entry(3)]);
    let walked = run(Mode::On, true, &goal(3), &mut judge, &mut world);
    assert_eq!(walked.reached, Some(true));
    assert_eq!(world.entered, [1, 2, 3]);
    assert_eq!(walked.typed, 3);
}

#[test]
fn mobile_and_other_surfaces_refuse_low_confidence() {
    for seen in [
        Seen::default(),
        Seen::Desk {
            app: "Settings".into(),
            window: "General".into(),
        },
        Seen::Phone {
            platform: zerocode_core::computer_use::EmulatorPlatform::Ios,
            device: "phone".into(),
        },
    ] {
        let mut judge = FakeJudge::chose(&[1]);
        let Judged::Chose(ActionRead { choice, .. }) = &mut judge.answers[0] else {
            unreachable!()
        };
        choice.confidence = 0.29;
        let mut world = FakeWorld::showing(&[1]);
        world.screen.as_mut().unwrap().at = seen;
        let walked = run(Mode::On, true, &goal(1), &mut judge, &mut world);
        assert!(world.presses.is_empty(), "low confidence must not press");
        assert_eq!(walked.pressed, 0);
        assert_eq!(walked.rows[0]["barred"], Barred::LowConfidence.as_str());
        assert_eq!(walked.rows[0]["confidence"], 0.29);
    }
}

#[test]
fn off_asks_nothing_presses_nothing_and_writes_nothing() {
    let mut judge = FakeJudge::chose(&[1]);
    let mut world = FakeWorld::showing(&[1, 2]);

    let recovered = run(
        Mode::Off,
        false,
        &stopped(RecipeStop::StepFailed),
        &mut judge,
        &mut world,
    );

    assert!(
        recovered.rows.is_empty(),
        "off is the default and says nothing"
    );
    assert!(recovered.report.is_none());
    assert!(judge.asked.is_empty());
    assert!(world.presses.is_empty() && world.walked_from.is_empty());
}

#[test]
fn shadow_records_what_it_would_have_pressed_and_presses_nothing() {
    // A stopped walk's clearing under `auto` records until the judge raises
    // the seat (t-13091), so an `auto` nobody has raised is held to every
    // word `shadow` is.
    for mode in [Mode::Shadow, Mode::Auto] {
        let mut judge = FakeJudge::chose(&[2]);
        let mut world = FakeWorld::showing(&[1, 2]);

        let recovered = run(
            mode,
            mode.applies(),
            &stopped(RecipeStop::CheckFailed),
            &mut judge,
            &mut world,
        );

        assert_eq!(judge.asked, [vec![1, 2]], "{mode:?}");
        assert_eq!(recovered.rows.len(), 1, "{mode:?}");
        assert_eq!(recovered.rows[0]["chosen"], json!("mark:2"), "{mode:?}");
        assert_eq!(recovered.rows[0]["routeUse"], json!(USE_SHADOW), "{mode:?}");
        assert!(
            world.presses.is_empty() && world.walked_from.is_empty(),
            "{mode:?} leaves the walk exactly where it stopped"
        );
        assert!(recovered.report.is_none(), "{mode:?}");
    }
}

#[test]
fn a_recording_seat_says_on_the_row_and_in_one_word_why_it_pressed_nothing() {
    // A walk under a seat that only records looked, from the outside, exactly
    // like a walk that found nothing worth pressing: `pressed: 0`, no error,
    // and a `routeUse` nobody reads as an explanation. Thirteen walks of the
    // v1.1.3 measurement went that way, every one of them judged at 0.95 or
    // better, before the seat itself was looked at (t-5455).
    for (mode, why) in [
        (Mode::Shadow, stopped(RecipeStop::CheckFailed)),
        (Mode::Auto, goal(1)),
    ] {
        let mut judge = FakeJudge::chose(&[2]);
        let mut world = FakeWorld::showing(&[1, 2]);

        let recorded = run(mode, false, &why, &mut judge, &mut world);

        let said = &recorded.rows[0];
        assert_eq!(said["routeUse"], json!(USE_SHADOW), "{mode:?}");
        assert_eq!(said[REASON], json!(SEAT_RECORDING), "{mode:?}");
        assert_eq!(said["pressed"], json!(false), "{mode:?}");
        assert_eq!(
            stop_reason(&recorded.rows),
            Some(SEAT_RECORDING),
            "{mode:?}"
        );
    }

    // The word says something only because an acting walk does not carry it:
    // a reason on every row would be no reason at all.
    let mut judge = FakeJudge::chose(&[2]);
    let mut world = FakeWorld::showing(&[1, 2]);
    let applied = run(Mode::On, true, &goal(1), &mut judge, &mut world);
    assert_eq!(applied.rows[0]["routeUse"], json!(USE_APPLIED));
    assert_eq!(
        stop_reason(&applied.rows),
        Some(walk_words::STEPS_SPENT),
        "it pressed, and its one step is spent"
    );
}

/// A judge that says what asking cost at the Jev door has it written on the
/// row, under the keys every Jev ledger spells; one that says nothing leaves
/// the row as it always was.
/// What asking cost at the door — and which version answered (t-6187), over
/// which HTTP version (t-13199) — is on the row, through the one writer every
/// seat's row goes through; a judge that sent nowhere leaves them all off.
#[test]
fn what_asking_cost_at_the_door_is_on_the_row() {
    struct Spending(FakeJudge);
    impl ActionJudge for Spending {
        fn choose(&mut self, ask: &ActionAsk) -> Judged {
            self.0.choose(ask)
        }
        fn spent(&self) -> Option<Spent> {
            Some(Spent {
                decision_rubric: None,
                requests: 1,
                redacted_lines: 2,
                input_tokens: Some(120),
                output_tokens: Some(0),
                model: Some("jev-1.13.0".to_string()),
                version: Some("HTTP/2.0".to_string()),
                route: None,
                server_error_code: None,
                retry_after_ms: None,
                quota_met: None,
            })
        }
    }
    let mut judge = Spending(FakeJudge::chose(&[2]));
    let mut world = FakeWorld::showing(&[1, 2]);

    let recovered = run(
        Mode::Shadow,
        false,
        &stopped(RecipeStop::CheckFailed),
        &mut judge,
        &mut world,
    );

    assert_eq!(recovered.rows[0][REQUESTS_KEY], json!(1));
    assert_eq!(recovered.rows[0][REDACTED_LINES_KEY], json!(2));
    assert_eq!(recovered.rows[0][MODEL.canonical], json!("jev-1.13.0"));
    assert_eq!(recovered.rows[0][HTTP_VERSION.canonical], json!("HTTP/2.0"));

    let mut quiet = FakeJudge::chose(&[2]);
    let recovered = run(
        Mode::Shadow,
        false,
        &stopped(RecipeStop::CheckFailed),
        &mut quiet,
        &mut FakeWorld::showing(&[1, 2]),
    );
    assert!(recovered.rows[0].get(REQUESTS_KEY).is_none());
    assert!(recovered.rows[0].get(MODEL.canonical).is_none());
    assert!(recovered.rows[0].get(HTTP_VERSION.canonical).is_none());
}

#[test]
fn on_presses_the_number_it_chose_and_walks_again_from_the_reports_own_next() {
    let mut judge = FakeJudge::chose(&[2]);
    let mut world = FakeWorld::showing(&[1, 2, 3]);

    let recovered = run(
        Mode::On,
        true,
        &stopped(RecipeStop::StepFailed),
        &mut judge,
        &mut world,
    );

    assert_eq!(world.presses, [2]);
    assert_eq!(
        world.walked_from,
        [4],
        "the resume point is the report's, not a new one"
    );
    let row = &recovered.rows[0];
    assert_eq!(row["routeUse"], json!(USE_APPLIED));
    assert_eq!(row["pressed"], json!(true));
    assert_eq!(row["resumedFrom"], json!(4));
    assert_eq!(row["recheck"], json!(true));
    assert!(recovered.report.is_some());
}

#[test]
fn a_walk_withdrawn_while_choosing_neither_presses_nor_claims_the_goal() {
    struct Withdrawn(Judged);
    impl ActionJudge for Withdrawn {
        fn choose(&mut self, _: &ActionAsk) -> Judged {
            self.0.clone()
        }
        fn permits_application(&self) -> bool {
            false
        }
    }
    let done = Judged::Chose(
        ActionChoice {
            chosen: Chosen::Done,
            probabilities: BTreeMap::new(),
            confidence: 0.9,
            guard: None,
        }
        .into(),
    );
    for answer in [pick(1), done] {
        let mut judge = Withdrawn(answer);
        let mut world = FakeWorld::that_moves(&[1, 2]);
        let walked = run(Mode::On, true, &goal(3), &mut judge, &mut world);
        assert!(world.presses.is_empty());
        assert_eq!(walked.reached, Some(false));
        assert_eq!(walked.rows[0]["routeUse"], USE_SHADOW);
        assert_eq!(walked.rows[0]["pressed"], false);
    }
}

pub(super) struct RevocableJudge {
    pub(super) inner: FakeJudge,
    pub(super) allowed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl ActionJudge for RevocableJudge {
    fn choose(&mut self, ask: &ActionAsk) -> Judged {
        self.inner.choose(ask)
    }
    fn compare(&mut self, ask: &BranchAsk) -> Compared {
        self.inner.compare(ask)
    }
    fn permits_application(&self) -> bool {
        self.allowed.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn branching_now(&self, configured: Branching) -> Branching {
        if self.permits_application() {
            configured
        } else {
            Branching::OFF
        }
    }
}

#[test]
fn a_walk_withdrawn_after_its_first_press_makes_no_second_press() {
    let allowed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let mut judge = RevocableJudge {
        inner: FakeJudge::chose(&[1, 2, 3]),
        allowed: allowed.clone(),
    };
    let mut world = FakeWorld::that_moves(&[1, 2, 3]);
    world.withdraw_after_press = Some(allowed);
    let walked = run(Mode::On, true, &goal(3), &mut judge, &mut world);
    assert_eq!(world.presses, [1]);
    assert_eq!(walked.reached, Some(false));
    assert_eq!(walked.rows.last().unwrap()["routeUse"], USE_SHADOW);
}

#[test]
fn pressing_is_not_succeeding() {
    let mut judge = FakeJudge::chose(&[1, 3]);
    let mut world = FakeWorld::showing(&[1, 2, 3]);
    // Both re-walks stop at the very step that stopped before.
    world.walks = vec![Some(4), Some(4)];

    let recovered = run(
        Mode::On,
        true,
        &stopped(RecipeStop::StepFailed),
        &mut judge,
        &mut world,
    );

    assert_eq!(world.presses, [1, 3]);
    assert!(
        recovered
            .rows
            .iter()
            .all(|row| row["recheck"] == json!(false)),
        "a walk that stopped at the same step again did not clear it: {:?}",
        recovered.rows
    );
    // The second question never offers the number the first one spent.
    assert_eq!(judge.asked, [vec![1, 2, 3], vec![2, 3]]);
}

#[test]
fn a_walk_spends_no_more_than_the_attempt_cap() {
    let mut judge = FakeJudge::chose(&[1, 2, 3, 4]);
    let mut world = FakeWorld::showing(&[1, 2, 3, 4]);
    world.walks = vec![Some(4), Some(4), Some(4), Some(4)];

    let recovered = run(
        Mode::On,
        true,
        &stopped(RecipeStop::StepFailed),
        &mut judge,
        &mut world,
    );

    assert_eq!(world.presses.len(), MAX_RECOVERY_ATTEMPTS);
    assert_eq!(recovered.rows.len(), MAX_RECOVERY_ATTEMPTS);
}

#[test]
fn a_door_that_refused_the_press_is_not_tried_again() {
    let mut judge = FakeJudge::chose(&[1, 2]);
    let mut world = FakeWorld::showing(&[1, 2]);
    // A stale pin, a host outside the recording, a shut door: all of them.
    world.press_takes = false;

    let recovered = run(
        Mode::On,
        true,
        &stopped(RecipeStop::StepFailed),
        &mut judge,
        &mut world,
    );

    assert_eq!(world.presses, [1], "one refusal ends the recovery");
    assert!(
        world.walked_from.is_empty(),
        "nothing was walked after a refused press"
    );
    assert_eq!(recovered.rows[0]["pressed"], json!(false));
    assert_eq!(recovered.rows[0]["routeUse"], json!(USE_FALLBACK));
    assert!(recovered.report.is_none());
}

#[test]
fn an_unusable_answer_leaves_the_walk_where_it_stopped() {
    for token in ["no_key", "timeout", "schema", "unauthorized", "http_503"] {
        let mut judge = FakeJudge::saying(vec![Judged::Refused(token.to_string())]);
        let mut world = FakeWorld::showing(&[1, 2]);

        let recovered = run(
            Mode::On,
            true,
            &stopped(RecipeStop::StepFailed),
            &mut judge,
            &mut world,
        );

        assert!(world.presses.is_empty() && world.walked_from.is_empty());
        assert_eq!(recovered.rows[0]["outcome"], json!(token));
        assert_eq!(recovered.rows[0]["routeUse"], json!(USE_FALLBACK));
        assert!(recovered.report.is_none());
    }
}

#[test]
fn giving_up_presses_nothing() {
    let mut judge = FakeJudge::saying(vec![Judged::Chose(
        ActionChoice {
            chosen: Chosen::GiveUp,
            probabilities: BTreeMap::new(),
            confidence: 0.3,
            guard: None,
        }
        .into(),
    )]);
    let mut world = FakeWorld::showing(&[1, 2]);

    let recovered = run(
        Mode::On,
        true,
        &stopped(RecipeStop::StepFailed),
        &mut judge,
        &mut world,
    );

    assert!(world.presses.is_empty());
    assert_eq!(recovered.rows[0]["chosen"], json!(GIVE_UP));
    assert_eq!(recovered.rows[0]["routeUse"], json!(USE_FALLBACK));
}

#[test]
fn only_a_failed_step_or_check_is_ever_recovered() {
    for stop in RecipeStop::ALL {
        let recoverable = matches!(stop, RecipeStop::StepFailed | RecipeStop::CheckFailed);
        let mut judge = FakeJudge::chose(&[1]);
        let mut world = FakeWorld::showing(&[1]);

        run(Mode::On, true, &stopped(stop), &mut judge, &mut world);

        assert_eq!(
            judge.asked.is_empty(),
            !recoverable,
            "{} was asked about when it should not have been (or the reverse)",
            stop.as_str()
        );
        if !recoverable {
            assert!(world.presses.is_empty());
            assert_eq!(
                barred(Mode::On, &stopped(stop), 60_000),
                Some(Barred::NotRecoverable)
            );
        }
    }
}

#[test]
fn money_is_never_recovered() {
    let mut moneyed = stopped(RecipeStop::StepFailed);
    moneyed.moves_money = true;

    let mut judge = FakeJudge::chose(&[1]);
    let mut world = FakeWorld::showing(&[1, 2]);
    let recovered = run(Mode::On, true, &moneyed, &mut judge, &mut world);

    assert!(judge.asked.is_empty() && world.presses.is_empty());
    assert_eq!(
        recovered.rows[0]["barred"],
        json!(Barred::MovesMoney.as_str())
    );
    assert_eq!(barred(Mode::On, &moneyed, 60_000), Some(Barred::MovesMoney));
}

#[test]
fn a_guarded_flow_refuses_recovery_even_with_no_money_line_of_its_own() {
    // Built rather than parsed: the document grammar refuses `guarded`
    // WITHOUT a money line, so parsing could only ever reach the money gate.
    // The policy is its own bar, and this is the only way to prove it.
    let spec = FlowSpec {
        policy: Policy::Guarded,
        evidence: EvidenceLevel::default(),
        fingerprint: Fingerprint::default(),
        checks: Vec::new(),
        money: None,
        confirm: Confirm::default(),
        trigger: None,
    };
    let mut guarded = stopped(RecipeStop::StepFailed);
    guarded.flow = Some(&spec);

    assert_eq!(barred(Mode::On, &guarded, 60_000), Some(Barred::Guarded));

    let mut judge = FakeJudge::chose(&[1]);
    let mut world = FakeWorld::showing(&[1]);
    let recovered = run(Mode::On, true, &guarded, &mut judge, &mut world);
    assert!(judge.asked.is_empty() && world.presses.is_empty());
    assert_eq!(recovered.rows[0]["barred"], json!(Barred::Guarded.as_str()));

    // A Flow whose money line stands is barred by the money, whatever else.
    let moneyed = FlowSpec {
        policy: Policy::Dry,
        money: Some(Money {
            id: "txn".into(),
            amount: "total".into(),
            recipient: "who".into(),
            step: 1,
        }),
        ..spec
    };
    let mut dry_but_paying = stopped(RecipeStop::StepFailed);
    dry_but_paying.flow = Some(&moneyed);
    assert_eq!(
        barred(Mode::On, &dry_but_paying, 60_000),
        Some(Barred::MovesMoney)
    );
}

#[test]
fn a_walk_without_clock_enough_to_ask_and_still_walk_asks_nothing() {
    let deadline = u64::try_from(ACTION_DEADLINE.as_millis()).unwrap_or(u64::MAX);
    assert_eq!(
        barred(Mode::On, &stopped(RecipeStop::StepFailed), deadline),
        Some(Barred::NoBudget)
    );
    assert!(barred(Mode::On, &stopped(RecipeStop::StepFailed), deadline + 1).is_none());

    let mut judge = FakeJudge::chose(&[1]);
    let mut world = FakeWorld::showing(&[1]);
    world.left_ms = deadline;
    let recovered = run(
        Mode::On,
        true,
        &stopped(RecipeStop::StepFailed),
        &mut judge,
        &mut world,
    );
    assert!(judge.asked.is_empty() && world.presses.is_empty());
    assert_eq!(
        recovered.rows[0]["barred"],
        json!(Barred::NoBudget.as_str())
    );
}

#[test]
fn a_screen_that_cannot_be_read_or_shows_nothing_presses_nothing() {
    let mut judge = FakeJudge::chose(&[1]);
    let mut blind = FakeWorld::showing(&[1]);
    blind.screen = None;
    let recovered = run(
        Mode::On,
        true,
        &stopped(RecipeStop::StepFailed),
        &mut judge,
        &mut blind,
    );
    assert_eq!(recovered.rows[0]["outcome"], json!("no_look"));
    assert!(judge.asked.is_empty() && blind.presses.is_empty());

    let mut judge = FakeJudge::chose(&[1]);
    let mut bare = FakeWorld::showing(&[]);
    let recovered = run(
        Mode::On,
        true,
        &stopped(RecipeStop::StepFailed),
        &mut judge,
        &mut bare,
    );
    assert_eq!(recovered.rows[0]["outcome"], json!("no_candidate"));
    assert!(judge.asked.is_empty() && bare.presses.is_empty());
}

/// A look that came back with nothing says why on its row (t-70425): the
/// person's two walks on a work browser (10-22 10:47·11:27) ended at a bare
/// `no_look`, and their agent read it as a screen it could not see and asked
/// for a desktop app instead. The reason is never empty: a world that cannot
/// say why says its look was refused, in the protocol's word for an answer
/// with no envelope beside it.
#[test]
fn a_look_that_came_back_with_nothing_names_its_reason() {
    let mut judge = FakeJudge::chose(&[1]);
    let mut blind = FakeWorld::showing(&[1]);
    blind.screen = None;
    let walked = run(Mode::On, true, &goal(4), &mut judge, &mut blind);
    assert_eq!(walked.rows.len(), 1);
    assert_eq!(walked.rows[0]["outcome"], json!("no_look"));
    assert_eq!(walked.rows[0]["reason"], json!("look_refused"));
    assert_eq!(walked.rows[0]["refusal"], json!("error"));
    assert_eq!(stop_reason(&walked.rows), Some("look_refused"));
    assert!(judge.asked.is_empty() && blind.presses.is_empty());
}

#[test]
fn the_mode_word_is_read_the_way_the_router_card_reads_its_own() {
    let word = |word: &str| BROWSER.mode_of(Some(&json!(word)));
    assert_eq!(word("on"), Mode::On);
    assert_eq!(word("  Shadow "), Mode::Shadow);
    assert_eq!(word("off"), Mode::Off);
    assert_eq!(word("AUTO"), Mode::Auto);
    // A typo never starts sending a screen anywhere.
    assert_eq!(word("onn"), Mode::Off);
    assert_eq!(word(""), Mode::Off);
    assert_eq!(BROWSER.mode_of(None), Mode::Off);
    for mode in BROWSER.modes {
        assert_eq!(word(mode.key()), *mode);
    }
    // Read with nothing raised, `auto` records; read with the judge's own
    // answer, it is that answer. The walk is handed the second reading.
    assert!(!Mode::Auto.applies());
    assert!(Mode::Auto.applies_with(true));
    assert!(
        !Mode::Shadow.applies_with(true),
        "a person's shadow is theirs"
    );
}

/// One recipe line as the parser would have read it.
fn line(step: usize, tool: RecipeTool, argv: &[&str]) -> RecipeLine {
    RecipeLine {
        step,
        shown: step,
        tool,
        argv: argv.iter().map(|word| (*word).to_string()).collect(),
        failed_then: false,
        money: false,
        opens_tab: None,
    }
}

/// A report of a walk that stopped at `at`, as `recipe_run::report` writes one.
fn stopped_report(kind: &str, at: usize, next: usize) -> Value {
    json!({
        "done": false,
        "stoppedAt": at,
        "next": next,
        "stop": { "kind": kind, "message": "the selector matched nothing" },
    })
}

#[test]
fn a_report_reads_as_the_stop_the_step_and_the_pane_it_aimed_at() {
    let lines = [
        line(
            1,
            RecipeTool::Browser,
            &["goto", "app", "https://app.local"],
        ),
        line(2, RecipeTool::Browser, &["click", "app", "#save"]),
    ];

    let read = read_report(&stopped_report("step_failed", 2, 2), &lines).expect("a stopped walk");

    assert_eq!(read.stop, RecipeStop::StepFailed);
    assert_eq!((read.at, read.next), (2, 2));
    assert_eq!(read.step, "click");
    assert_eq!(read.pane, "app");
    assert_eq!(read.refusal, "the selector matched nothing");
}

#[test]
fn a_type_lines_argv_never_reaches_the_read() {
    let lines = [line(
        1,
        RecipeTool::Browser,
        &["type", "app", "#password", "hunter2"],
    )];

    let read = read_report(&stopped_report("step_failed", 1, 1), &lines).expect("a stopped walk");

    assert_eq!(read.step, "type", "the verb alone");
    assert_eq!(read.pane, "app");
    let whole = format!("{read:?}");
    assert!(
        !whole.contains("hunter2") && !whole.contains("#password"),
        "what a person typed is not state: {whole}"
    );
}

#[test]
fn there_is_nothing_to_read_in_a_walk_that_finished_or_did_not_press_a_page() {
    let browser = [line(1, RecipeTool::Browser, &["click", "app", "#save"])];

    // It finished.
    let mut done = stopped_report("step_failed", 1, 1);
    done["done"] = json!(true);
    assert!(read_report(&done, &browser).is_none());

    // It names no stop, or no resume point.
    let mut no_stop = stopped_report("step_failed", 1, 1);
    no_stop["stop"] = Value::Null;
    assert!(read_report(&no_stop, &browser).is_none());
    let mut no_next = stopped_report("step_failed", 1, 1);
    no_next["next"] = Value::Null;
    assert!(read_report(&no_next, &browser).is_none());

    // A word no stop is named by.
    assert!(read_report(&stopped_report("moon_phase", 1, 1), &browser).is_none());

    // The stopped step was not the browser's: numbering a page is that door's.
    let desktop = [line(1, RecipeTool::Computer, &["click", "Finder", "Save"])];
    assert!(read_report(&stopped_report("step_failed", 1, 1), &desktop).is_none());

    // No line answers to the number the report stopped at.
    assert!(read_report(&stopped_report("step_failed", 9, 9), &browser).is_none());
}

#[test]
fn every_stop_word_a_report_can_write_reads_back() {
    for stop in RecipeStop::ALL {
        assert_eq!(RecipeStop::from_word(stop.as_str()), Some(stop));
    }
    assert_eq!(RecipeStop::from_word("not_a_stop"), None);
}

// ---- the goal errand ------------------------------------------------------

#[test]
fn a_goal_walk_presses_step_after_step_and_never_resumes_a_document() {
    let mut judge = FakeJudge::chose(&[1, 2, 3]);
    let mut world = FakeWorld::that_moves(&[1, 2, 3]);

    let walked = run(Mode::On, true, &goal(3), &mut judge, &mut world);

    assert_eq!(world.presses, [1, 2, 3]);
    assert!(
        world.walked_from.is_empty(),
        "a goal walk has no document to resume"
    );
    assert_eq!(walked.pressed, 3);
    assert_eq!(walked.rows.len(), 3);
    for (n, row) in walked.rows.iter().enumerate() {
        assert_eq!(row["errand"], json!("goal"));
        assert_eq!(row["attempt"], json!(n + 1));
        assert_eq!(row["routeUse"], json!(USE_APPLIED));
        assert!(row.get("resumedFrom").is_none());
        assert!(row.get("stop").is_none(), "nothing stopped");
    }
    // Nothing said it worked, so nothing claims it did.
    assert_eq!(walked.reached, Some(false));
}

/// A press whose world waited for its screen to stop changing (a phone's,
/// t-6385) says on its row how that went, under the emulator door's own
/// word; a world whose press does not wait says nothing of it.
#[test]
fn a_press_that_waited_for_its_screen_says_how_it_settled_on_its_row() {
    let settled = json!({ "ms": 1_080, "reads": 18, "settle": "still" });
    let mut judge = FakeJudge::chose(&[1, 2]);
    let mut world = FakeWorld::that_moves(&[1, 2]);
    world.settles = Some(settled.clone());
    world.reached = vec![false, true];
    let walked = run(Mode::On, true, &goal(3), &mut judge, &mut world);
    assert_eq!(walked.pressed, 2);
    for row in &walked.rows {
        assert_eq!(row[SETTLE], settled);
    }
    assert_eq!(SETTLE, zerocode_core::agent_emulator::EMULATOR_SETTLE_KEY);

    let mut judge = FakeJudge::chose(&[1]);
    let mut world = FakeWorld::that_moves(&[1]);
    world.reached = vec![true];
    let walked = run(Mode::On, true, &goal(3), &mut judge, &mut world);
    assert!(walked.rows[0].get(SETTLE).is_none());
}

#[test]
fn the_callers_own_condition_ends_a_goal_walk_and_the_judgments_word_is_the_weaker_one() {
    // The condition the caller wrote down: checked on the screen, and the
    // walk stops the moment it holds.
    let mut judge = FakeJudge::chose(&[1, 2, 3]);
    let mut world = FakeWorld::that_moves(&[1, 2, 3]);
    world.reached = vec![false, true];

    let walked = run(Mode::On, true, &goal(10), &mut judge, &mut world);

    assert_eq!(world.presses, [1, 2], "it stopped when the check held");
    assert_eq!(walked.reached, Some(true));
    assert_eq!(walked.rows[0]["recheck"], json!(false));
    assert_eq!(walked.rows[1]["recheck"], json!(true));
    assert!(
        walked.rows[1].get("reachedBy").is_none(),
        "a checked end is not a judgment's word"
    );

    // No condition written down: only the judgment's own `done` can end it,
    // and the row says which of the two ends it was.
    let mut judge = FakeJudge::saying(vec![
        pick(1),
        Judged::Chose(
            ActionChoice {
                chosen: Chosen::Done,
                probabilities: BTreeMap::new(),
                confidence: 0.9,
                guard: None,
            }
            .into(),
        ),
    ]);
    let mut world = FakeWorld::that_moves(&[1, 2]);

    let walked = run(Mode::On, true, &goal(10), &mut judge, &mut world);

    assert_eq!(world.presses, [1]);
    assert_eq!(walked.reached, Some(true));
    let last = walked.rows.last().expect("a row per step");
    assert_eq!(last["chosen"], json!(DONE));
    assert_eq!(last["reachedBy"], json!("judgment"));
}

/// `done` is asked of the caller's own condition before it is believed: there,
/// it is a checked end; not there, the walk claims no end and marks none of
/// its presses, for the judge and the caller disagree.
#[test]
fn the_judgments_done_is_checked_against_the_callers_condition() {
    for (there, reached, reason) in [
        (true, true, None),
        (false, false, Some(walk_words::UNTIL_ABSENT)),
    ] {
        let mut judge = FakeJudge::saying(vec![pick(1), judged_choice(Chosen::Done, 0.9)]);
        let mut world = FakeWorld::that_moves(&[1, 2]);
        world.reached = vec![false, there];
        let walked = run(Mode::On, true, &goal(10), &mut judge, &mut world);
        assert_eq!(world.presses, [1], "{there}");
        assert_eq!(walked.reached, Some(reached), "{there}");
        let last = walked.rows.last().expect("a row");
        assert_eq!(last["chosen"], json!(DONE));
        assert_eq!(last["recheck"], json!(there));
        assert!(last.get("reachedBy").is_none(), "{last}");
        assert_eq!(stop_reason(&walked.rows), reason);
        assert_eq!(
            walked.rows[0].get(AGREED.canonical),
            there.then_some(&json!(true)),
            "{}",
            walked.rows[0]
        );
    }
}

/// A page may still be drawing the caller's words when the judge says `done`:
/// the walk goes on looking for them, for five seconds of the call's clock and
/// no longer, stops at a stop, and waits for nothing on a seat that only
/// records.
#[test]
fn the_callers_words_may_come_after_the_judgment_says_done() {
    let walk = |acting: bool, reached: Vec<bool>, cut: Option<Duration>| {
        let done = judged_choice(Chosen::Done, 0.9);
        let mut judge = FakeJudge::saying(if acting {
            vec![pick(1), done]
        } else {
            vec![done]
        });
        let mut world = FakeWorld::that_moves(&[1, 2]);
        world.reached = reached;
        world.pause_cut = cut;
        let mode = if acting { Mode::On } else { Mode::Shadow };
        let walked = run(mode, acting, &goal(10), &mut judge, &mut world);
        assert_eq!(world.presses.len(), usize::from(acting));
        (walked, world)
    };
    let waited = |world: &FakeWorld| world.pauses.iter().sum::<Duration>();

    // Not there after the press, nor at the judge's word, nor twice more.
    let (walked, world) = walk(true, vec![false, false, false, false, true], None);
    assert_eq!(walked.reached, Some(true));
    assert_eq!(walked.agreed, Some(true));
    assert_eq!(stop_reason(&walked.rows), None);
    let last = walked.rows.last().expect("a row");
    assert_eq!(last["chosen"], json!(DONE));
    assert_eq!(last["recheck"], json!(true));
    assert!(last.get("reachedBy").is_none(), "{last}");
    assert!(
        waited(&world) < Duration::from_secs(1),
        "{:?}",
        world.pauses
    );

    let (walked, world) = walk(true, vec![false; 1_000], None);
    assert_eq!(walked.reached, Some(false));
    assert_eq!(walked.agreed, None);
    assert_eq!(stop_reason(&walked.rows), Some(walk_words::UNTIL_ABSENT));
    assert_eq!(waited(&world), Duration::from_secs(5));

    let (walked, world) = walk(true, vec![false, false, true], Some(Duration::ZERO));
    assert_eq!(walked.reached, Some(false));
    assert_eq!(stop_reason(&walked.rows), Some(walk_words::UNTIL_ABSENT));
    assert_eq!(world.pauses.len(), 1);
    assert_eq!(world.reached, [true], "nothing is read after a stop");

    let (walked, world) = walk(false, vec![false, true], None);
    assert_eq!(walked.reached, Some(false));
    assert!(world.pauses.is_empty());
}

/// A judge that saw no way on may have been shown a page still being drawn. A
/// screen that goes on from what it saw within two seconds is put to it again,
/// as the same step and once between two presses; one that stands, a stop, a
/// recovery and a seat that only records end where they always did.
#[test]
fn a_judge_that_gives_up_on_a_screen_still_being_drawn_is_asked_again() {
    let give_up = || judged_choice(Chosen::GiveUp, 0.5);
    let drawn = || FakeWorld::showing(&[1, 2, 3]).look_now();
    let waited = |world: &FakeWorld| world.pauses.iter().sum::<Duration>();

    let mut judge = FakeJudge::saying(vec![give_up(), pick(3)]);
    let mut world = FakeWorld::showing(&[1]);
    world.screen_after_pause = Some(drawn());
    world.reached = vec![true];
    let walked = run(Mode::On, true, &goal(1), &mut judge, &mut world);
    assert_eq!(world.presses, [3]);
    assert_eq!(walked.reached, Some(true));
    assert_eq!(judge.asked, [vec![1], vec![1, 2, 3]]);
    let steps: Vec<&Value> = walked.rows.iter().map(|row| &row["attempt"]).collect();
    assert_eq!(steps, [&json!(1), &json!(1)], "the same step again");
    assert_eq!(walked.rows[0]["chosen"], json!(GIVE_UP));
    assert!(
        waited(&world) < Duration::from_secs(1),
        "{:?}",
        world.pauses
    );

    // Given up on the drawn page too: that is the walk's end.
    let mut judge = FakeJudge::saying(vec![give_up(), give_up(), pick(3)]);
    let mut world = FakeWorld::showing(&[1]);
    world.screen_after_pause = Some(drawn());
    let walked = run(Mode::On, true, &goal(5), &mut judge, &mut world);
    assert_eq!(judge.asked.len(), 2);
    assert_eq!(stop_reason(&walked.rows), Some(GIVE_UP));

    for (stands, cut, errand, acting, waits) in [
        (true, None, goal(5), true, Duration::from_secs(2)),
        (
            false,
            Some(Duration::ZERO),
            goal(5),
            true,
            Duration::from_millis(100),
        ),
        (
            false,
            None,
            stopped(RecipeStop::StepFailed),
            true,
            Duration::ZERO,
        ),
        (false, None, goal(5), false, Duration::ZERO),
    ] {
        let mut judge = FakeJudge::saying(vec![give_up(), pick(3)]);
        let mut world = FakeWorld::showing(&[1]);
        world.screen_after_pause = (!stands).then(drawn);
        world.pause_cut = cut;
        let mode = if acting { Mode::On } else { Mode::Shadow };
        let walked = run(mode, acting, &errand, &mut judge, &mut world);
        assert_eq!(judge.asked.len(), 1, "{waits:?}");
        assert!(world.presses.is_empty(), "{waits:?}");
        assert_eq!(stop_reason(&walked.rows), Some(GIVE_UP), "{waits:?}");
        assert_eq!(waited(&world), waits);
    }
}

/// A press the page refused because its control moved was never sent: the walk
/// looks again, once between two presses, and chooses afresh. Any other
/// refusal — a held control, one nobody can explain — ends it unpressed.
#[test]
fn a_press_refused_for_a_control_that_moved_is_looked_at_once_more() {
    let moved = Some(walk_words::CONTROL_MOVED);
    for (refusals, presses, pressed, reached, reason) in [
        (vec![moved], vec![1, 1], 1, true, None),
        (vec![moved, moved], vec![1, 1], 0, false, moved),
        (
            vec![Some(walk_words::PRESS_HELD)],
            vec![1],
            0,
            false,
            Some(walk_words::PRESS_HELD),
        ),
    ] {
        let mut judge = FakeJudge::chose(&[1, 1, 1]);
        let mut world = FakeWorld::that_moves(&[1, 2]);
        world.refusals.clone_from(&refusals);
        world.reached = vec![true];
        let walked = run(Mode::On, true, &goal(10), &mut judge, &mut world);
        assert_eq!(world.presses, presses, "{refusals:?}");
        assert_eq!(walked.pressed, pressed, "{refusals:?}");
        assert_eq!(walked.reached, Some(reached), "{refusals:?}");
        assert_eq!(stop_reason(&walked.rows), reason, "{refusals:?}");
        assert_eq!(walked.rows[0]["pressed"], json!(false), "{refusals:?}");
        assert_eq!(walked.rows[0][REASON], json!(refusals[0]), "{refusals:?}");
    }

    let mut judge = FakeJudge::chose(&[1, 1]);
    let mut world = FakeWorld::showing(&[1, 2]);
    world.press_takes = false;
    let walked = run(Mode::On, true, &goal(10), &mut judge, &mut world);
    assert_eq!(world.presses, [1], "a refusal with no known word ends it");
    assert_eq!(walked.pressed, 0);
}

#[test]
fn a_screen_that_will_not_move_ends_the_walk_whatever_its_step_budget_says() {
    // The rule that makes an unattended walk terminate: not the budget — a
    // screen that has not moved under two presses.
    let mut judge = FakeJudge::chose(&[1, 2, 3, 4, 5, 6]);
    let mut world = FakeWorld::showing(&[1, 2, 3, 4, 5, 6]);

    let walked = run(
        Mode::On,
        true,
        &goal(zerocode_core::computer_use::WALK_STEPS_MAX),
        &mut judge,
        &mut world,
    );

    assert_eq!(
        world.presses.len(),
        SAME_SCREEN_LIMIT,
        "two presses that changed nothing, and no third"
    );
    let last = walked.rows.last().expect("a row per step");
    assert_eq!(last["outcome"], json!("stuck"));
    assert_eq!(last["pressed"], json!(SAME_SCREEN_LIMIT));
    assert_eq!(walked.reached, Some(false));

    // And while the screen stood still, the numbers already spent were never
    // offered again — the second guess is a different one.
    assert_eq!(judge.asked, [vec![1, 2, 3, 4, 5, 6], vec![2, 3, 4, 5, 6]]);
}

#[test]
fn a_screen_that_moved_offers_its_numbers_again_because_they_mean_something_else() {
    let mut judge = FakeJudge::chose(&[1, 1, 1]);
    let mut world = FakeWorld::that_moves(&[1, 2]);

    run(Mode::On, true, &goal(3), &mut judge, &mut world);

    assert_eq!(world.presses, [1, 1, 1]);
    assert_eq!(
        judge.asked,
        [vec![1, 2], vec![1, 2], vec![1, 2]],
        "a screen that moved is a new screen, and its numbering starts again"
    );
}

#[test]
fn a_goal_walk_spends_no_more_than_the_steps_it_was_given() {
    let mut judge = FakeJudge::chose(&[1, 2, 3, 4, 5, 6, 7]);
    let mut world = FakeWorld::that_moves(&[1, 2, 3, 4, 5, 6, 7]);

    let walked = run(Mode::On, true, &goal(4), &mut judge, &mut world);

    assert_eq!(world.presses.len(), 4);
    assert_eq!(walked.rows.len(), 4);
    assert_eq!(walked.reached, Some(false), "out of steps is not arriving");
}

#[test]
fn a_goal_walk_passes_every_gate_a_recovery_does() {
    // The point of one `barred`: a goal walk cannot quietly acquire a
    // narrower set of gates than the errand the gates were written for.
    let spec = FlowSpec {
        policy: Policy::Guarded,
        evidence: EvidenceLevel::default(),
        fingerprint: Fingerprint::default(),
        checks: Vec::new(),
        money: None,
        confirm: Confirm::default(),
        trigger: None,
    };
    let mut guarded = goal(10);
    guarded.flow = Some(&spec);
    assert_eq!(barred(Mode::On, &guarded, 60_000), Some(Barred::Guarded));

    let mut moneyed = goal(10);
    moneyed.moves_money = true;
    assert_eq!(barred(Mode::On, &moneyed, 60_000), Some(Barred::MovesMoney));

    assert_eq!(barred(Mode::Off, &goal(10), 60_000), Some(Barred::Off));
    let deadline = u64::try_from(ACTION_DEADLINE.as_millis()).unwrap_or(u64::MAX);
    assert_eq!(
        barred(Mode::On, &goal(10), deadline),
        Some(Barred::NoBudget)
    );
    assert_eq!(barred(Mode::On, &goal(0), 60_000), Some(Barred::NoSteps));
    assert!(barred(Mode::On, &goal(1), 60_000).is_none());

    // Off and record-only change nothing about the walk, for a goal as for a
    // stop: nothing is pressed and the caller ends where it began.
    for mode in [Mode::Off, Mode::Shadow, Mode::Auto] {
        let mut judge = FakeJudge::chose(&[1, 2]);
        let mut world = FakeWorld::that_moves(&[1, 2]);
        let walked = run(mode, mode.applies(), &goal(10), &mut judge, &mut world);
        assert!(world.presses.is_empty(), "{mode:?}");
        assert_eq!(walked.pressed, 0, "{mode:?}");
        assert_eq!(walked.reached, Some(false), "{mode:?}");
    }
}

#[test]
fn the_two_surfaces_sit_in_their_own_seats() {
    // A seat added to the Jev table arrives with its own ledger and its own
    // settings key; neither surface can be turned on by the other's switch.
    assert_eq!(seat_of(Surface::Page).id, "browser");
    assert_eq!(seat_of(Surface::Desk).id, "desktop");
    assert_ne!(
        seat_of(Surface::Page).setting,
        seat_of(Surface::Desk).setting
    );
    assert_ne!(seat_of(Surface::Page).ledger, seat_of(Surface::Desk).ledger);
    assert_eq!(
        seat_of(Surface::Desk),
        zerocode_core::jev::jev_use("desktop").expect("the desktop seat is in the table")
    );
    for seat in [
        seat_of(Surface::Page),
        seat_of(Surface::Desk),
        seat_of(Surface::Phone),
    ] {
        assert!(seat.promotes, "{}: a screen seat's auto can rise", seat.id);
        assert_eq!(
            seat.apply_deadline_ms,
            Some(u64::try_from(ACTION_DEADLINE.as_millis()).unwrap_or(u64::MAX)),
            "{}: the wall the walk waits is the wall the judge reads",
            seat.id
        );
    }
}

#[test]
fn two_looks_are_the_same_screen_when_the_question_would_read_the_same_words() {
    let page = |host: &str, label: &str| Screen {
        at: Seen::Page {
            host: host.into(),
            path: "/x".into(),
        },
        items: vec![control(1, label)],
        shows: Vec::new(),
        snapshot: Snapshot::default(),
    };
    assert!(page("a.local", "저장").same_as(&page("a.local", "저장")));
    assert!(!page("a.local", "저장").same_as(&page("a.local", "삭제")));
    assert!(!page("a.local", "저장").same_as(&page("b.local", "저장")));

    // A pixel that moved is not a screen that moved: the comparison is the
    // legend line, which is what the question reads.
    let mut nudged = page("a.local", "저장");
    nudged.items[0]["width"] = json!(99.0);
    assert!(page("a.local", "저장").same_as(&nudged));

    // A control that appeared is a screen that moved.
    let mut grown = page("a.local", "저장");
    grown.items.push(control(2, "취소"));
    assert!(!page("a.local", "저장").same_as(&grown));

    // The desktop's address counts the same way.
    let desk = |app: &str| Screen {
        at: Seen::Desk {
            app: app.into(),
            window: "채팅".into(),
        },
        items: vec![control(1, "보내기")],
        shows: Vec::new(),
        snapshot: Snapshot::default(),
    };
    assert!(desk("카카오톡").same_as(&desk("카카오톡")));
    assert!(!desk("카카오톡").same_as(&desk("Finder")));
    assert!(!desk("카카오톡").same_as(&page("a.local", "보내기")));
}

#[test]
fn the_actual_goal_press_carries_its_judgment_and_restores_the_recording_context() {
    let mut world = FakeWorld::showing(&[1]);
    let mut judge = FakeJudge::chose(&[1]);
    run(Mode::On, true, &goal(1), &mut judge, &mut world);
    assert_eq!(world.observed.len(), 1);
    let observed = world.observed[0].as_ref().unwrap();
    assert_eq!(observed["judgment"]["asked"], true);
    assert_eq!(observed["judgment"]["confidence"], 0.7);
    assert!(observed["judgment"]["ms"].is_u64());
    assert!(observed["look_ms"].is_u64());
    assert!(crate::run_evidence::observation().is_none());
}

// ---- the seat's standing, and the hindsight it is earned on ---------------

#[test]
fn an_auto_its_own_ledger_raised_presses_what_an_unraised_one_only_recorded() {
    // The one difference promotion makes, held in one test: the same mode,
    // the same screen, the same answer — and the caller's `acting` is what
    // decides whether the number is pressed or only written down.
    for (acting, presses, route) in [(false, 0, USE_SHADOW), (true, 1, USE_APPLIED)] {
        let mut judge = FakeJudge::chose(&[2]);
        let mut world = FakeWorld::showing(&[1, 2]);

        let walked = run(
            Mode::Auto,
            acting,
            &stopped(RecipeStop::CheckFailed),
            &mut judge,
            &mut world,
        );

        assert_eq!(world.presses.len(), presses, "acting={acting}");
        assert_eq!(walked.rows[0]["mode"], json!(Mode::Auto.key()));
        assert_eq!(walked.rows[0]["chosen"], json!("mark:2"), "acting={acting}");
        assert_eq!(walked.rows[0]["routeUse"], json!(route), "acting={acting}");
    }
}

#[test]
fn a_walk_that_got_there_agrees_with_every_press_it_took_to_get_there() {
    // The unit is the walk and not the press: the first press left the
    // caller's condition unmet and is still one of the presses that arrived.
    let mut judge = FakeJudge::chose(&[1, 2, 3]);
    let mut world = FakeWorld::that_moves(&[1, 2, 3]);
    world.reached = vec![false, true];

    let walked = run(Mode::On, true, &goal(10), &mut judge, &mut world);

    assert_eq!(walked.pressed, 2);
    assert_eq!(walked.agreed, Some(true));
    assert_eq!(walked.rows[0]["recheck"], json!(false));
    for row in &walked.rows {
        assert_eq!(row[AGREED.canonical], json!(true), "{row}");
    }
}

#[test]
fn a_walk_that_never_got_there_disagrees_with_the_presses_it_spent() {
    let mut judge = FakeJudge::chose(&[1, 2, 3]);
    let mut world = FakeWorld::showing(&[1, 2, 3]);
    world.reached = vec![false, false, false];

    let walked = run(Mode::On, true, &goal(10), &mut judge, &mut world);

    // Two presses that moved nothing, and then the screen ended the walk.
    assert_eq!(walked.pressed, SAME_SCREEN_LIMIT);
    assert_eq!(walked.agreed, Some(false));
    let stuck = walked.rows.last().expect("the walk says why it stopped");
    assert_eq!(stuck["outcome"], json!("stuck"));
    assert!(
        stuck.get(AGREED.canonical).is_none(),
        "the mark is about presses, and this row is not one"
    );
    for row in &walked.rows[..walked.pressed] {
        assert_eq!(row[AGREED.canonical], json!(false), "{row}");
    }
}

#[test]
fn a_walk_nothing_checked_is_left_out_of_the_agreement_rather_than_guessed_at() {
    // No `until`: the world answers no condition, so nothing but the
    // judgment's own word says the walk arrived, and §4 counts neither way.
    let mut judge = FakeJudge::chose(&[1, 2, 3]);
    let mut world = FakeWorld::that_moves(&[1, 2, 3]);

    let walked = run(Mode::On, true, &goal(3), &mut judge, &mut world);

    assert_eq!(walked.pressed, 3);
    assert_eq!(walked.agreed, None);
    for row in &walked.rows {
        assert!(row.get(AGREED.canonical).is_none(), "{row}");
    }

    // And the judgment's own `done` is that same weaker word: it ends the
    // walk, it does not testify about the press before it.
    let mut judge = FakeJudge::saying(vec![
        pick(1),
        Judged::Chose(
            ActionChoice {
                chosen: Chosen::Done,
                probabilities: BTreeMap::new(),
                confidence: 0.9,
                guard: None,
            }
            .into(),
        ),
    ]);
    let mut world = FakeWorld::that_moves(&[1, 2]);

    let walked = run(Mode::On, true, &goal(10), &mut judge, &mut world);

    assert_eq!(walked.reached, Some(true), "the judgment said it arrived");
    assert_eq!(walked.agreed, None, "and nothing checked that it had");
    for row in &walked.rows {
        assert!(row.get(AGREED.canonical).is_none(), "{row}");
    }
}

#[test]
fn a_recovery_agrees_with_its_press_exactly_when_the_stop_was_cleared() {
    let mut judge = FakeJudge::chose(&[2]);
    let mut world = FakeWorld::showing(&[1, 2, 3]);

    let recovered = run(
        Mode::On,
        true,
        &stopped(RecipeStop::StepFailed),
        &mut judge,
        &mut world,
    );

    assert_eq!(recovered.agreed, Some(true));
    assert_eq!(recovered.rows[0][AGREED.canonical], json!(true));

    // The same walk whose re-walks keep stopping at the step that stopped.
    let mut judge = FakeJudge::chose(&[1, 3]);
    let mut world = FakeWorld::showing(&[1, 2, 3]);
    world.walks = vec![Some(4), Some(4)];

    let recovered = run(
        Mode::On,
        true,
        &stopped(RecipeStop::StepFailed),
        &mut judge,
        &mut world,
    );

    assert_eq!(recovered.agreed, Some(false));
    for row in &recovered.rows {
        assert_eq!(row[AGREED.canonical], json!(false), "{row}");
    }
}

#[test]
fn a_walk_that_pressed_nothing_agrees_with_nothing() {
    let mut judge = FakeJudge::chose(&[1]);
    let mut world = FakeWorld::showing(&[]);

    let walked = run(Mode::On, true, &goal(3), &mut judge, &mut world);

    assert_eq!(walked.rows[0]["outcome"], json!("no_candidate"));
    assert_eq!(walked.pressed, 0);
    assert_eq!(walked.agreed, None, "a shadow row testifies about no press");
    assert!(walked.rows[0].get(AGREED.canonical).is_none());
}

/// One row of a walk, as the seat writes them.
fn answered_press(at_ms: i64, agreed: bool) -> Value {
    json!({
        AT.canonical: at_ms,
        "outcome": "answered",
        ELAPSED_MS.canonical: 300,
        "pressed": true,
        AGREED.canonical: agreed,
        // Stamped as the walk's writer stamps every row (t-6877): the seat
        // is judged on the series of the words it asks now.
        (zerocode_core::jev::summary::RUBRIC_VERSION.canonical): SCREEN_ACTION_RUBRIC_VERSION,
    })
}

/// A wire whose config home is `home` and whose settings put `seat` in `mode`.
fn wire_at(home: &tempfile::TempDir, seat: &JevUse, mode: Mode) -> crate::systemone::Wire {
    let settings = home.path().join("settings.json");
    std::fs::write(
        &settings,
        zerocode_core::jev::fixtures::selected(
            json!({ zerocode_core::jev::SMART_SETTINGS_KEY: { seat.setting: mode.key() } }),
        )
        .to_string(),
    )
    .expect("zo's settings");
    crate::systemone::Wire::at("http://127.0.0.1:1", "test-key", Some(settings))
}

#[test]
fn a_walks_rows_land_in_its_evidence_folder_and_in_the_seats_one_ledger() {
    let home = tempfile::tempdir().expect("a zo home");
    let session = home.path().join("sessions").join("2026-09-21");
    let seat = seat_of(Surface::Page);
    let wire = wire_at(&home, seat, Mode::Auto);

    write_rows(seat, &wire, Some(&session), &[answered_press(1, true)], 1);

    let beside_the_evidence = session.join(seat.ledger);
    let one_ledger = crate::systemone::ledger_of(&wire, seat).expect("the seat's ledger");
    assert_eq!(
        std::fs::read_to_string(&beside_the_evidence).expect("the evidence copy"),
        std::fs::read_to_string(&one_ledger).expect("the judged copy"),
        "one row, written down in both places it belongs"
    );
    assert!(
        one_ledger.ends_with(
            std::path::Path::new(zerocode_core::jev::count::REQUESTS_DIR).join(seat.ledger)
        ),
        "{}",
        one_ledger.display()
    );
}

/// A screen seat left at `auto` presses from a goal walk's first step
/// (t-13091): with no transition in its ledger it acts. Answers that never
/// came back do not take it back — each already stepped the walk back to its
/// caller, and for a seat that starts pressing a fall is for good — while a
/// window of presses the walks were still stuck after does, on its own
/// marks, and the next walk records.
#[test]
fn a_screen_seats_auto_presses_from_the_start_and_falls_on_its_own_misses() {
    let seat = seat_of(Surface::Page);
    let dead: Vec<Value> = (0..3)
        .map(|n| {
            json!({
                AT.canonical: 2_000 + n,
                "outcome": "timeout",
                (zerocode_core::jev::summary::RUBRIC_VERSION.canonical): SCREEN_ACTION_RUBRIC_VERSION,
            })
        })
        .collect();

    let home = tempfile::tempdir().expect("a zo home");
    let wire = wire_at(&home, seat, Mode::Auto);
    let ledger = crate::systemone::ledger_of(&wire, seat).expect("the seat's ledger");
    assert!(
        crate::systemone::applies(&wire, seat),
        "an auto nobody has judged presses a goal walk"
    );
    assert!(
        !crate::systemone::applies_once_risen(&wire, seat),
        "and a stopped walk's clearing still waits for a rise"
    );
    write_rows(seat, &wire, None, &dead, 5_000);
    assert!(
        crate::systemone::applies(&wire, seat),
        "a wire that never answered does not take back a seat that starts pressing"
    );
    assert!(
        crate::systemone::read_rows(&ledger).iter().all(|row| row
            .get(zerocode_core::jev::summary::TRANSITION.canonical)
            .is_none()),
        "no judgment on the wire's health alone"
    );

    // A window's worth of presses the walks were still stuck after — the
    // seat's own width, read from the table, so the count lands on the
    // judgment's first cadence and the window it reads is full.
    let home = tempfile::tempdir().expect("a zo home");
    let wire = wire_at(&home, seat, Mode::Auto);
    let ledger = crate::systemone::ledger_of(&wire, seat).expect("the seat's ledger");
    let wanted =
        zerocode_core::jev::promote::window_wanted_for(seat).expect("a screen seat is judged");
    let rows: Vec<Value> = (0..wanted as i64)
        .map(|n| answered_press(1_000 + n, false))
        .collect();
    write_rows(seat, &wire, None, &rows, 90_000);
    let judged = crate::systemone::read_rows(&ledger);
    let transition = judged.last().expect("a judgment stands beside the rows");
    assert_eq!(
        transition[zerocode_core::jev::summary::TRANSITION.canonical],
        json!(zerocode_core::jev::promote::FELL),
        "{transition}"
    );
    assert!(
        !crate::systemone::applies(&wire, seat),
        "and the next walk records"
    );
}

/// A stopped recorded walk's clearing presses under `auto` only on a rise
/// the judge recorded (t-13091), as it did before the goal walk started
/// pressing: the window's clearing reads `applies_once_risen` and its goal
/// walk `applies`, off one wire each; a person's `on` presses both, and their
/// `shadow` and `off` neither.
#[test]
fn a_stopped_walks_clearing_presses_under_auto_only_on_a_rise() {
    use zerocode_core::jev::summary::{RUBRIC_VERSIONS, TRANSITION};
    let seat = seat_of(Surface::Page);
    for (mode, goal, clearing) in [
        (Mode::Auto, true, false),
        (Mode::On, true, true),
        (Mode::Shadow, false, false),
        (Mode::Off, false, false),
    ] {
        let home = tempfile::tempdir().expect("a zo home");
        let wire = wire_at(&home, seat, mode);
        assert_eq!(crate::systemone::applies(&wire, seat), goal, "{mode:?}");
        assert_eq!(
            crate::systemone::applies_once_risen(&wire, seat),
            clearing,
            "{mode:?}"
        );
    }
    let home = tempfile::tempdir().expect("a zo home");
    let wire = wire_at(&home, seat, Mode::Auto);
    let ledger = crate::systemone::ledger_of(&wire, seat).expect("the seat's ledger");
    crate::systemone::append_rows(
        &ledger,
        &[json!({
            (TRANSITION.canonical): zerocode_core::jev::promote::ROSE,
            (RUBRIC_VERSIONS.canonical): [SCREEN_ACTION_RUBRIC_VERSION],
        })],
    );
    assert!(
        crate::systemone::applies_once_risen(&wire, seat),
        "a rise the judge recorded"
    );

    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/agent_tools_runtime.rs"),
    )
    .expect("the loop's source");
    let cleared = &source[source
        .find("why: computer_use::errand::Why::Cleared {")
        .expect("the stopped walk's clearing")..];
    let cleared = &cleared[..cleared
        .find("computer_use::errand::run_with(")
        .expect("its walk")];
    assert!(
        cleared.contains("crate::systemone::applies_once_risen(judge.wire(), seat)"),
        "the clearing presses only on a rise"
    );
    let goal = &source[source
        .find("pub(super) fn run_goal(")
        .expect("the goal walk")..];
    let goal = &goal[..goal.find("\n}\n").expect("its end")];
    assert!(
        goal.contains("let acting = crate::systemone::applies(judge.wire(), seat);"),
        "the goal walk presses where its seat stands"
    );
}

// ---- asking ahead of the look (t-6132 S2) ----------------------------------

/// A row with the two clocks and the wall time taken off, for comparing
/// what two walks wrote apart from when.
pub(super) fn timeless(row: &Value) -> Value {
    let mut row = row.clone();
    if let Some(row) = row.as_object_mut() {
        row.remove(AT.canonical);
        row.remove(ELAPSED_MS.canonical);
    }
    row
}

fn waiting_judgment(done: std::sync::mpsc::Receiver<Done>) -> Pending {
    let screen = FakeWorld::showing(&[1, 2]).look_now();
    let at = goal(2);
    let asked = ask_with(
        &ActionLook {
            goal: at.goal,
            errand: at.asked(),
            at: screen.at.asked(),
            tried: &[],
            items: &screen.items,
            pressed: &[],
            shows: &screen.shows,
        },
        &screen.beside(false, &[], &[]),
    )
    .expect("a question with two controls");
    Pending::new(asked, done)
}

#[test]
fn an_expired_pending_judgment_does_not_wait_for_a_sender_that_stays_open() {
    let (answer, receiver) = std::sync::mpsc::channel();
    let mut pending = waiting_judgment(receiver);
    pending.began = std::time::Instant::now() - ACTION_DEADLINE;
    let (finished, result) = std::sync::mpsc::channel();
    let waiter = std::thread::spawn(move || {
        let _ = finished.send(pending.wait());
    });
    let returned = result.recv_timeout(Duration::from_secs(5));
    drop(answer);
    waiter
        .join()
        .expect("the waiter exits when the sender closes");
    let done = returned.expect("an expired judgment must finish while its sender is still open");
    assert_eq!(
        done.judged,
        Judged::Refused(crate::systemone::TIMEOUT.into())
    );
    assert!(done.spent.is_none());
}

#[test]
fn a_pending_judgment_preserves_a_ready_answer_and_a_disconnected_sender() {
    let (answer, receiver) = std::sync::mpsc::channel();
    let pending = waiting_judgment(receiver);
    let expected = Done {
        judged: pick(2),
        spent: None,
    };
    answer.send(expected.clone()).expect("the receiver is open");
    assert_eq!(pending.wait(), expected);

    let (answer, receiver) = std::sync::mpsc::channel();
    let pending = waiting_judgment(receiver);
    drop(answer);
    assert_eq!(
        pending.wait().judged,
        Judged::Refused(crate::systemone::TRANSPORT.into())
    );
}

#[test]
fn an_in_turn_judgment_is_given_the_walks_remaining_time() {
    #[derive(Default)]
    struct BoundedJudge {
        unbounded: usize,
        walls: Vec<Duration>,
    }
    impl ActionJudge for BoundedJudge {
        fn choose(&mut self, _: &ActionAsk) -> Judged {
            self.unbounded += 1;
            pick(1)
        }
        fn choose_within(&mut self, _: &ActionAsk, left: Duration) -> Judged {
            self.walls.push(left);
            pick(1)
        }
    }
    let mut judge = BoundedJudge::default();
    let mut world = FakeWorld::showing(&[1]);
    let left = Duration::from_millis(world.left_ms);
    let walked = run(Mode::On, true, &goal(1), &mut judge, &mut world);
    assert_eq!(walked.pressed, 1);
    assert_eq!(
        judge.unbounded, 0,
        "the ordinary judgment also needs the call's wall"
    );
    assert_eq!(judge.walls, vec![left]);
}

#[test]
fn overlap_off_is_todays_walk_to_the_byte() {
    let mut plain_judge = FakeJudge::chose(&[1, 2, 1]);
    let mut plain_world = FakeWorld::that_moves_every_other(&[1, 2]);
    let plain = run(Mode::On, true, &goal(3), &mut plain_judge, &mut plain_world);

    let mut judge = FakeJudge::chose(&[1, 2, 1]);
    let mut world = FakeWorld::that_moves_every_other(&[1, 2]);
    let off = run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(3),
        &mut judge,
        &mut world,
        Options::default(),
        None,
    );
    assert_eq!(
        off.rows.iter().map(timeless).collect::<Vec<_>>(),
        plain.rows.iter().map(timeless).collect::<Vec<_>>()
    );
    assert_eq!((off.overlapped, off.discarded), (0, 0));
    assert!(judge.begun.is_empty(), "nothing is asked ahead");
    assert_eq!(judge.asked, plain_judge.asked);
    assert_eq!(world.presses, plain_world.presses);
    assert!(off.rows.iter().all(|row| row.get(OVERLAP).is_none()));
}

/// After a press on a screen that then stays, the walk's next question is
/// the one begun on the last look — the pressed number spent, its legend
/// among `pressed` — and the walk uses that answer instead of asking again.
#[test]
fn a_judgment_begun_on_the_last_look_answers_the_next_look_that_asks_the_same_question() {
    let mut judge = FakeJudge::chose(&[1, 2]);
    let mut world = FakeWorld::showing(&[1, 2]);
    let walked = run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(3),
        &mut judge,
        &mut world,
        Options {
            overlap: true,
            rescue: false,
            act_line: None,
        },
        None,
    );
    assert_eq!(world.presses, vec![1, 2]);
    assert_eq!(judge.asked, vec![vec![1, 2]], "asked in turn once");
    assert_eq!(judge.begun, vec![vec![2]], "begun ahead once: mark 1 spent");
    assert_eq!(judge.finished, 1);
    assert_eq!((walked.overlapped, walked.discarded), (1, 0));
    assert!(walked.rows[0].get(OVERLAP).is_none());
    assert_eq!(walked.rows[1][OVERLAP], json!(OVERLAP_USED));
    assert!(walked.rows[1]["hiddenMs"].is_u64());
    assert_eq!(walked.rows[1]["chosen"], json!("mark:2"));
    // The screen never moved: the third look is where the walk stops, and
    // no judgment was begun for it (one more stand would end the walk).
    assert_eq!(walked.rows[2]["outcome"], json!("stuck"));
}

/// A screen that moved asks another question: the judgment begun ahead is
/// dropped, its request spent, and the new screen is asked in turn.
#[test]
fn a_judgment_begun_ahead_is_dropped_when_the_next_look_asks_another_question() {
    let mut judge = FakeJudge::chose(&[1, 1, 1]);
    let mut world = FakeWorld::that_moves(&[1, 2]);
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
    assert_eq!(world.presses, vec![1, 1]);
    assert_eq!(judge.begun, vec![vec![2]], "begun on the first screen");
    assert_eq!(judge.asked.len(), 2, "both screens asked in turn");
    assert_eq!(judge.finished, 0);
    assert_eq!((walked.overlapped, walked.discarded), (0, 1));
    assert_eq!(walked.rows[1][OVERLAP], json!(OVERLAP_DISCARDED));
}

#[test]
fn an_identical_preview_question_cannot_borrow_a_new_control_revision() {
    #[derive(Default)]
    struct Reassigned {
        looks: usize,
        presses: Vec<usize>,
    }
    fn screen(revision: u64, changed: bool) -> Screen {
        let mut screen = FakeWorld::showing(&[1, 2]).look_now();
        if changed {
            screen.items[0]["label"] = json!("after");
        }
        screen.snapshot.workspace_revision = Some(revision);
        screen
    }
    impl World for Reassigned {
        fn look(&mut self) -> Option<Screen> {
            self.looks += 1;
            Some(screen(if self.looks == 1 { 1 } else { 2 }, self.looks != 1))
        }
        fn press(&mut self, mark: usize) -> bool {
            self.presses.push(mark);
            true
        }
        fn left_ms(&mut self) -> u64 {
            60_000
        }
        fn asks_ahead_of_the_press(&self) -> bool {
            false
        }
        fn unsettled(&mut self) -> Option<Screen> {
            Some(screen(1, true))
        }
    }
    let mut judge = FakeJudge::chose(&[1, 2, 2]);
    let mut world = Reassigned::default();
    let walked = run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(2),
        &mut judge,
        &mut world,
        Options {
            overlap: true,
            ..Options::default()
        },
        None,
    );
    assert_eq!(world.presses, [1, 2]);
    assert_eq!((walked.overlapped, walked.discarded), (0, 1));
    assert_eq!(judge.asked.len(), 2);
    assert_eq!(judge.finished, 0);
}

/// No question is begun ahead after a link, on the last step, on a screen
/// one more stand from stuck, for a walk that clears a stop, or by a judge
/// that cannot ask ahead.
#[test]
fn nothing_is_begun_ahead_where_the_next_screen_is_another_page_or_the_walk_ends() {
    // A link: the screen after it is another page.
    let mut judge = FakeJudge::chose(&[1, 2]);
    let mut world = FakeWorld::showing(&[1, 2]);
    world.screen.as_mut().unwrap().items[0]["role"] = json!("link");
    run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(3),
        &mut judge,
        &mut world,
        Options {
            overlap: true,
            rescue: false,
            act_line: None,
        },
        None,
    );
    assert!(judge.begun.is_empty(), "a link is not asked ahead");
    assert!(moves_the_page(&json!({ "role": "link" })));
    assert!(moves_the_page(&json!({ "role": "AXLink" })));
    assert!(!moves_the_page(&json!({ "role": "button" })));

    // The last step asks nothing more.
    let mut judge = FakeJudge::chose(&[1]);
    let mut world = FakeWorld::showing(&[1, 2]);
    run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(1),
        &mut judge,
        &mut world,
        Options {
            overlap: true,
            rescue: false,
            act_line: None,
        },
        None,
    );
    assert!(judge.begun.is_empty());

    // A recovery walks the document again; it never comes back to a look.
    let mut judge = FakeJudge::chose(&[1, 2]);
    let mut world = FakeWorld::showing(&[1, 2]);
    world.walks = vec![Some(4), None];
    run_with(
        Mode::On,
        true,
        Branching::OFF,
        &stopped(RecipeStop::StepFailed),
        &mut judge,
        &mut world,
        Options {
            overlap: true,
            rescue: false,
            act_line: None,
        },
        None,
    );
    assert!(judge.begun.is_empty());

    // A judge that cannot ask ahead: the walk asks in turn.
    let mut judge = FakeJudge::chose(&[1, 2]);
    judge.overlaps = false;
    let mut world = FakeWorld::showing(&[1, 2]);
    let walked = run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(3),
        &mut judge,
        &mut world,
        Options {
            overlap: true,
            rescue: false,
            act_line: None,
        },
        None,
    );
    assert_eq!(judge.asked.len(), 2);
    assert_eq!((walked.overlapped, walked.discarded), (0, 0));
}

/// A phone world: its press settles and hands back the screen it stopped on,
/// and it never asks ahead of a press (t-6385).
fn a_phone_that_settles(world: FakeWorld) -> FakeWorld {
    FakeWorld {
        settles: Some(json!({ "ms": 900, "reads": 5, "settle": "still" })),
        settles_on_screen: true,
        asks_before_press: false,
        ..world
    }
}

/// A phone's walk asks its next question on the screen its press settled on
/// (t-6385): nothing is begun before a press, the question begun after one
/// is the very one the next look asks, and its answer is used.
#[test]
fn a_phone_walk_asks_its_next_question_on_the_screen_its_press_settled_on() {
    let mut judge = FakeJudge::chose(&[1, 1, 1]);
    let mut world = a_phone_that_settles(FakeWorld::that_moves(&[1, 2]));
    let walked = run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(3),
        &mut judge,
        &mut world,
        Options {
            overlap: true,
            rescue: false,
            act_line: None,
        },
        None,
    );
    assert_eq!(world.presses, vec![1, 1, 1]);
    assert_eq!(
        judge.asked.len(),
        1,
        "only the first screen is asked in turn"
    );
    assert_eq!(
        judge.begun.len(),
        2,
        "begun after the first two presses, not the last"
    );
    assert_eq!(judge.finished, 2);
    assert_eq!((walked.overlapped, walked.discarded), (2, 0));
    assert!(walked.rows[0].get(OVERLAP).is_none());
    assert_eq!(walked.rows[1][OVERLAP], json!(OVERLAP_USED));
    assert_eq!(walked.rows[2][OVERLAP], json!(OVERLAP_USED));
}

/// A preview the full look disagrees with — an element only the grid finds,
/// a screen still moving — asks another question: the answer begun on it is
/// dropped and the look is asked in turn.
#[test]
fn a_preview_the_full_look_disagrees_with_is_dropped_and_the_look_asked_again() {
    let mut judge = FakeJudge::chose(&[1, 1, 1]);
    let mut world = a_phone_that_settles(FakeWorld::that_moves(&[1, 2]));
    world.preview_items = Some(vec![control(1, "미리보기")]);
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
    assert_eq!(judge.begun.len(), 1);
    assert_eq!(judge.asked.len(), 2, "both screens asked in turn");
    assert_eq!((walked.overlapped, walked.discarded), (0, 1));
    assert_eq!(walked.rows[1][OVERLAP], json!(OVERLAP_DISCARDED));
}

/// A world whose press moves its screen too often to ask ahead of it (a
/// phone's) asks nothing before a press, and — with no settled screen to ask
/// on — nothing after one either.
#[test]
fn a_world_that_asks_after_its_press_never_asks_before_it() {
    let mut judge = FakeJudge::chose(&[1, 2]);
    let mut world = FakeWorld::showing(&[1, 2]);
    world.asks_before_press = false;
    let walked = run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(3),
        &mut judge,
        &mut world,
        Options {
            overlap: true,
            rescue: false,
            act_line: None,
        },
        None,
    );
    assert!(judge.begun.is_empty());
    assert_eq!((walked.overlapped, walked.discarded), (0, 0));
}

/// The measurement asking on the settled screen is for: a phone walk whose
/// looks hold the tree read's own time and whose judgments take the wire's,
/// with and without the question begun on the screen each press settled on.
/// Printed, and held on the count: every judgment after the first was
/// answered while the look was taken.
#[test]
fn a_judgment_asked_on_the_settled_screen_hides_behind_the_look() {
    const JUDGE_MS: u64 = 60;
    const LOOK_MS: u64 = 80;
    const STEPS: usize = 6;
    let walk = |overlap: bool| {
        let mut judge = FakeJudge::chose(&[1; STEPS]).slow(JUDGE_MS);
        let mut world = a_phone_that_settles(FakeWorld::that_moves(&[1, 2]));
        world.look_holds = Duration::from_millis(LOOK_MS);
        let began = std::time::Instant::now();
        let walked = run_with(
            Mode::On,
            true,
            Branching::OFF,
            &goal(STEPS),
            &mut judge,
            &mut world,
            Options {
                overlap,
                rescue: false,
                act_line: None,
            },
            None,
        );
        (
            began.elapsed().as_millis(),
            walked,
            judge.asked.len() + judge.begun.len(),
        )
    };
    let (before_ms, plain, plain_asks) = walk(false);
    let (after_ms, ahead, ahead_asks) = walk(true);
    assert_eq!((plain.pressed, ahead.pressed), (STEPS, STEPS));
    assert_eq!((plain.overlapped, plain.discarded), (0, 0));
    assert_eq!((ahead.overlapped, ahead.discarded), (STEPS - 1, 0));
    assert_eq!((plain_asks, ahead_asks), (STEPS, STEPS), "no question more");
    let hidden_per_step = ahead
        .rows
        .iter()
        .filter_map(|row| row["hiddenMs"].as_u64())
        .sum::<u64>()
        / ahead.overlapped as u64;
    assert!(
        hidden_per_step >= LOOK_MS,
        "a judgment begun on the settled screen ran at least as long as the look held: {hidden_per_step} ms"
    );
    println!(
        "measure: settled-screen overlap steps={STEPS} judge_ms={JUDGE_MS} look_ms={LOOK_MS} before_ms={before_ms} after_ms={after_ms} overlapped={} hidden_ms_per_used_step={hidden_per_step}",
        ahead.overlapped
    );
}

// ---- a page's settle, waited for behind the next judgment (t-9712) --------------

/// What a page's settle says once it is waited for: ready, still moving at the
/// wall, another document, or a settle nobody heard end — the door's words.
fn settle_ready() -> Value {
    zerocode_core::agent_browser::settle_said(
        zerocode_core::agent_browser::Settle::Ready,
        zerocode_core::agent_browser::SettleWhy::Quiet,
        52,
    )
}

fn settle_failures() -> [Value; 3] {
    use zerocode_core::agent_browser::{Settle, SettleWhy, settle_said, settle_unheard};
    [
        settle_said(Settle::NotReady, SettleWhy::Moving, 250),
        settle_said(Settle::Invalidated, SettleWhy::Replaced, 3),
        settle_unheard(),
    ]
}

/// A page world whose press answers the moment it is made — its settle left
/// for later — and asks nothing ahead of a press (t-9712).
fn a_page_that_settles_later(world: FakeWorld, note: Value) -> FakeWorld {
    FakeWorld {
        settles_later: Some(note),
        asks_before_press: false,
        ..world
    }
}

/// A page's press that answers before it settles (t-9712): the next question
/// is begun on the page the press changed, the settle is waited for behind it,
/// and when the settled page asks the very same question its answer is used.
/// Every press's row says how its page settled, in the door's own words.
#[test]
fn a_page_press_that_settles_later_is_judged_on_the_page_it_left_behind_its_settle() {
    let mut judge = FakeJudge::chose(&[1, 1, 1]);
    let mut world = a_page_that_settles_later(FakeWorld::that_moves(&[1, 2]), settle_ready());
    let walked = run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(3),
        &mut judge,
        &mut world,
        Options {
            overlap: true,
            rescue: false,
            act_line: None,
        },
        None,
    );
    assert_eq!(world.presses, vec![1, 1, 1]);
    assert_eq!(judge.asked.len(), 1, "only the first page is asked in turn");
    assert_eq!(
        judge.begun.len(),
        2,
        "begun on the page each of the first two presses left, not the last"
    );
    assert_eq!(judge.finished, 2);
    assert_eq!(
        (walked.overlapped, walked.discarded, walked.cancelled),
        (2, 0, 0)
    );
    assert_eq!(
        world.settles_waited, 3,
        "every press's settle was waited for"
    );
    for row in &walked.rows {
        assert_eq!(row[SETTLE], settle_ready(), "{row}");
    }
    assert!(walked.rows[0].get(OVERLAP).is_none());
    assert_eq!(walked.rows[1][OVERLAP], json!(OVERLAP_USED));
    assert_eq!(walked.rows[2][OVERLAP], json!(OVERLAP_USED));
    assert_eq!(
        SETTLE,
        zerocode_core::agent_browser::BROWSER_SETTLE_KEY,
        "the row keeps the look's settle under the look's own key"
    );
}

/// A settle that did not end `ready` — a page still moving at the wall,
/// another document, a settle nobody heard end — cancels the judgment begun
/// on the page the press changed: its answer is never used, the next row says
/// it was cancelled, and the page is asked in turn once it is looked at again.
#[test]
fn a_settle_that_did_not_end_ready_cancels_the_judgment_begun_on_the_page_and_asks_again() {
    for note in settle_failures() {
        let mut judge = FakeJudge::chose(&[1, 1, 1]);
        let mut world = a_page_that_settles_later(FakeWorld::that_moves(&[1, 2]), note.clone());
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
        assert_eq!(world.presses, vec![1, 1], "{note}");
        assert_eq!(
            judge.begun.len(),
            1,
            "begun on the page the first press changed: {note}"
        );
        assert_eq!(
            judge.finished, 0,
            "a cancelled judgment is never used: {note}"
        );
        assert_eq!(judge.asked.len(), 2, "the next page asked in turn: {note}");
        assert_eq!(
            (walked.overlapped, walked.discarded, walked.cancelled),
            (0, 0, 1),
            "{note}"
        );
        assert_eq!(walked.rows[0][SETTLE], note);
        assert_eq!(walked.rows[1][OVERLAP], json!(OVERLAP_CANCELLED), "{note}");
        assert_eq!(world.looks, 2, "{note}");
    }
}

/// A page that settled on something other than what the press left — a late
/// result — asks another question: the answer begun on the first look of it
/// is dropped and the settled page asked in turn.
#[test]
fn a_page_that_settled_on_another_question_drops_the_judgment_begun_on_it() {
    let mut judge = FakeJudge::chose(&[1, 1, 1]);
    let mut world = a_page_that_settles_later(FakeWorld::that_moves(&[1, 2]), settle_ready());
    world.unsettled_items = Some(vec![control(1, "누른 순간")]);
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
    assert_eq!(judge.begun.len(), 1);
    assert_eq!(judge.asked.len(), 2, "both pages asked in turn");
    assert_eq!(judge.finished, 0);
    assert_eq!(
        (walked.overlapped, walked.discarded, walked.cancelled),
        (0, 1, 0)
    );
    assert_eq!(walked.rows[1][OVERLAP], json!(OVERLAP_DISCARDED));
}

/// A page whose press changes it only after the press answered — a result a
/// fetch renders — still shows, the moment the press is made, the page it was
/// made on (t-9712 r2): a question begun there is one the settled page no
/// longer asks, so nothing is begun, and the look after the settle asks in
/// turn — one request a step, as a walk that does not ask ahead spends. The
/// same page changed by its press at once is asked on as it was left.
#[test]
fn a_page_that_changes_after_its_press_answered_begins_nothing_on_the_page_it_was_pressed_on() {
    let walk = |lags: bool| {
        let mut judge = FakeJudge::chose(&[1; 5]);
        let mut world = a_page_that_settles_later(FakeWorld::that_moves(&[1, 2]), settle_ready());
        world.unsettled_lags = lags;
        let walked = run_with(
            Mode::On,
            true,
            Branching::OFF,
            &goal(3),
            &mut judge,
            &mut world,
            Options {
                act_line: None,
                overlap: true,
                rescue: false,
            },
            None,
        );
        (walked, judge, world)
    };

    let (walked, judge, world) = walk(true);
    assert_eq!(world.presses, vec![1, 1, 1]);
    // Begun, used, dropped, cancelled: none of them.
    assert_eq!(
        (
            judge.begun.len(),
            walked.overlapped,
            walked.discarded,
            walked.cancelled
        ),
        (0, 0, 0, 0),
        "nothing is begun on the page a press was made on: {:?}",
        judge.begun
    );
    assert_eq!(
        judge.asked.len(),
        3,
        "each settled page asked in turn, once"
    );
    assert_eq!(
        world.settles_waited, 3,
        "every press's settle was waited for"
    );
    for row in &walked.rows {
        assert_eq!(row[SETTLE], settle_ready(), "{row}");
        assert!(row.get(OVERLAP).is_none(), "{row}");
    }

    let (walked, judge, world) = walk(false);
    assert_eq!(world.presses, vec![1, 1, 1]);
    assert_eq!(
        judge.begun.len(),
        2,
        "begun on the page each of the first two presses changed"
    );
    assert_eq!(judge.asked.len(), 1, "only the first page is asked in turn");
    assert_eq!(
        (walked.overlapped, walked.discarded, walked.cancelled),
        (2, 0, 0)
    );
}

/// A page whose press leaves the legend it was made on — a result a fetch
/// renders after the press, a field that takes the caret — has that press
/// settled before it answers, at the door (t-9876): the walk begins nothing,
/// waits behind a judgment for no settle, asks each settled page in turn —
/// as many questions as a walk that begins nothing on such a page asks —
/// and every row says the press's own settle. A page the press changed at
/// once is still asked on as it was left, its settle waited for behind.
#[test]
fn a_page_press_that_left_its_legend_settled_before_it_answered_and_the_walk_begins_nothing() {
    let walk = |lags: bool| {
        let mut judge = FakeJudge::chose(&[1; 5]);
        let mut world = a_page_that_settles_later(FakeWorld::that_moves(&[1, 2]), settle_ready());
        world.unsettled_lags = lags;
        world.settles_a_still_legend = true;
        let walked = run_with(
            Mode::On,
            true,
            Branching::OFF,
            &goal(3),
            &mut judge,
            &mut world,
            Options {
                act_line: None,
                overlap: true,
                rescue: false,
            },
            None,
        );
        (walked, judge, world)
    };

    let (walked, judge, world) = walk(true);
    assert_eq!(world.presses, vec![1, 1, 1]);
    // Begun, used, dropped, cancelled: none of them.
    assert_eq!(
        (
            judge.begun.len(),
            walked.overlapped,
            walked.discarded,
            walked.cancelled
        ),
        (0, 0, 0, 0),
        "{:?}",
        judge.begun
    );
    assert_eq!(
        judge.asked.len(),
        3,
        "each settled page asked in turn, once"
    );
    assert_eq!(world.settles_waited, 0, "no settle was left to wait behind");
    for row in &walked.rows {
        assert_eq!(row[SETTLE], settle_ready(), "{row}");
        assert!(row.get(OVERLAP).is_none(), "{row}");
    }

    let (walked, judge, world) = walk(false);
    assert_eq!(
        judge.begun.len(),
        2,
        "begun on the page each of the first two presses changed"
    );
    assert_eq!(judge.asked.len(), 1, "only the first page is asked in turn");
    assert_eq!(
        (walked.overlapped, walked.discarded, walked.cancelled),
        (2, 0, 0)
    );
    assert_eq!(
        world.settles_waited, 3,
        "a changed page's settle waited behind"
    );
}

/// A phone's press waits for its screen to stop changing (t-6385), so the
/// screen it hands back is the one it settled on: a screen that did not move
/// is asked on as before, its pressed number spent, and the answer used —
/// the page's rule for the page it was pressed on is the page's alone.
#[test]
fn a_phone_screen_its_press_left_where_it_was_is_still_asked_on() {
    let mut judge = FakeJudge::chose(&[1, 2]);
    let mut world = a_phone_that_settles(FakeWorld::showing(&[1, 2]));
    let walked = run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(3),
        &mut judge,
        &mut world,
        Options {
            act_line: None,
            overlap: true,
            rescue: false,
        },
        None,
    );
    assert_eq!(world.presses, vec![1, 2]);
    assert_eq!(judge.asked, vec![vec![1, 2]], "asked in turn once");
    assert_eq!(
        judge.begun,
        vec![vec![2]],
        "begun on the settled screen: mark 1 spent"
    );
    assert_eq!((walked.overlapped, walked.discarded), (1, 0));
    assert_eq!(walked.rows[1][OVERLAP], json!(OVERLAP_USED));
    assert_eq!(walked.rows[2]["outcome"], json!("stuck"));
}

/// A press that left its settle for later is settled whether or not the walk
/// asks ahead, and on a link too — only the asking ahead stops there: a
/// link's page is another page's, and a walk that does not ask ahead begins
/// nothing. No press's settle goes unwaited for, or unsaid on its row.
#[test]
fn every_press_that_settles_later_is_settled_but_only_a_walk_that_asks_ahead_begins_on_it() {
    let mut judge = FakeJudge::chose(&[1, 1]);
    let mut world = a_page_that_settles_later(FakeWorld::that_moves(&[1, 2]), settle_ready());
    world.screen.as_mut().unwrap().items[0]["role"] = json!("link");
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
    assert!(judge.begun.is_empty(), "a link's page is another's");
    assert_eq!(world.settles_waited, 2);
    assert!(walked.rows.iter().all(|row| row[SETTLE] == settle_ready()));

    let mut judge = FakeJudge::chose(&[1, 1]);
    let mut world = a_page_that_settles_later(FakeWorld::that_moves(&[1, 2]), settle_ready());
    let walked = run(Mode::On, true, &goal(2), &mut judge, &mut world);
    assert!(
        judge.begun.is_empty(),
        "a walk that does not ask ahead begins nothing"
    );
    assert_eq!(world.settles_waited, 2);
    assert!(walked.rows.iter().all(|row| row[SETTLE] == settle_ready()));
    assert_eq!(
        (walked.overlapped, walked.discarded, walked.cancelled),
        (0, 0, 0)
    );
}

/// The measurement leaving the settle for later is for: a page walk whose
/// judgments take the wire's time and whose every press changes the page,
/// the settle held inside the press as v1.1.27 holds it (the judgment begun
/// before the press asks about a page the press then changes) against the
/// settle waited for behind the judgment begun on the page the press changed.
/// Printed, and held on the count: every judgment after the first was used,
/// and each ran behind a whole settle.
#[test]
fn a_settle_waited_for_behind_the_next_judgment_is_hidden_from_the_walk() {
    const JUDGE_MS: u64 = 60;
    const SETTLE_MS: u64 = 40;
    const STEPS: usize = 6;
    let walk = |later: bool| {
        let mut judge = FakeJudge::chose(&[1; STEPS * 2]).slow(JUDGE_MS);
        let mut world = if later {
            let mut world =
                a_page_that_settles_later(FakeWorld::that_moves(&[1, 2]), settle_ready());
            world.settle_holds = Duration::from_millis(SETTLE_MS);
            world
        } else {
            FakeWorld::that_moves(&[1, 2]).holding(SETTLE_MS)
        };
        let began = std::time::Instant::now();
        let walked = run_with(
            Mode::On,
            true,
            Branching::OFF,
            &goal(STEPS),
            &mut judge,
            &mut world,
            Options {
                overlap: true,
                rescue: false,
                act_line: None,
            },
            None,
        );
        (
            began.elapsed().as_millis(),
            walked,
            judge.asked.len() + judge.begun.len(),
        )
    };
    let (before_ms, held, held_asks) = walk(false);
    let (after_ms, later, later_asks) = walk(true);
    assert_eq!((held.pressed, later.pressed), (STEPS, STEPS));
    assert_eq!(
        (held.overlapped, held.discarded),
        (0, STEPS - 1),
        "a judgment begun before a press that changes the page is dropped"
    );
    assert_eq!(
        (later.overlapped, later.discarded, later.cancelled),
        (STEPS - 1, 0, 0)
    );
    assert_eq!(held_asks, 2 * STEPS - 1);
    assert_eq!(
        later_asks, STEPS,
        "asking on the page the press changed asks no more"
    );
    let hidden: Vec<u64> = later
        .rows
        .iter()
        .filter_map(|row| row["hiddenMs"].as_u64())
        .collect();
    assert_eq!(hidden.len(), STEPS - 1);
    assert!(
        hidden.iter().all(|ms| *ms >= SETTLE_MS),
        "every judgment used ran behind a whole settle: {hidden:?}"
    );
    println!(
        "measure: settle behind the judgment steps={STEPS} judge_ms={JUDGE_MS} settle_ms={SETTLE_MS} before_ms={before_ms} after_ms={after_ms} overlapped={} discarded_before={} hidden_ms={hidden:?}",
        later.overlapped, held.discarded
    );
}

/// The measurement asking ahead is for: a walk whose presses hold the door's
/// own landing and whose judgments take the wire's own time, with and
/// without the judgment begun ahead — on a screen that stays after every
/// second press, where the answer in flight can be used. Printed, and held
/// on the count: every other judgment was hidden behind a press.
#[test]
fn a_judgment_hidden_behind_the_press_shortens_the_walk_by_what_it_hid() {
    const JUDGE_MS: u64 = 60;
    const PRESS_MS: u64 = 80;
    const STEPS: usize = 8;
    let walk = |overlap: bool| {
        let mut judge = FakeJudge::chose(&[1, 2, 1, 2, 1, 2, 1, 2]).slow(JUDGE_MS);
        let mut world = FakeWorld::that_moves_every_other(&[1, 2]).holding(PRESS_MS);
        let began = std::time::Instant::now();
        let walked = run_with(
            Mode::On,
            true,
            Branching::OFF,
            &goal(STEPS),
            &mut judge,
            &mut world,
            Options {
                overlap,
                rescue: false,
                act_line: None,
            },
            None,
        );
        (
            began.elapsed().as_millis(),
            walked,
            judge.asked.len() + judge.begun.len(),
        )
    };
    let (before_ms, plain, plain_asks) = walk(false);
    let (after_ms, ahead, ahead_asks) = walk(true);
    assert_eq!(plain.pressed, STEPS);
    assert_eq!(ahead.pressed, STEPS);
    assert_eq!((plain.overlapped, plain.discarded), (0, 0));
    assert_eq!(
        (ahead.overlapped, ahead.discarded),
        (STEPS / 2, 0),
        "every other judgment was begun ahead and used"
    );
    assert_eq!(plain_asks, STEPS);
    assert_eq!(ahead_asks, STEPS, "asking ahead asks no more questions");
    let hidden_per_step = ahead
        .rows
        .iter()
        .filter_map(|row| row["hiddenMs"].as_u64())
        .sum::<u64>()
        / ahead.overlapped.max(1) as u64;
    assert!(
        hidden_per_step >= PRESS_MS,
        "a judgment begun before the press ran at least as long as the press held: {hidden_per_step} ms"
    );
    // A step is the time from one judgment to the next, read off the rows'
    // own clocks.
    let steps_of = |walked: &Walked| -> Vec<u64> {
        let at: Vec<i64> = walked
            .rows
            .iter()
            .filter_map(|row| row[AT.canonical].as_i64())
            .collect();
        let mut steps: Vec<u64> = at
            .windows(2)
            .map(|pair| u64::try_from(pair[1] - pair[0]).unwrap_or(0))
            .collect();
        steps.sort_unstable();
        steps
    };
    let (plain_steps, ahead_steps) = (steps_of(&plain), steps_of(&ahead));
    let pct = |steps: &[u64], share: f64| {
        zerocode_core::jev::summary::percentile(steps, share).unwrap_or(0)
    };
    println!(
        "measure: overlap steps={STEPS} judge_ms={JUDGE_MS} press_ms={PRESS_MS} before_ms={before_ms} after_ms={after_ms} step_p50_before={} step_p95_before={} step_p50_after={} step_p95_after={} overlapped={} discarded={} discard_share={:.2} hidden_ms_per_used_step={hidden_per_step}",
        pct(&plain_steps, 0.5),
        pct(&plain_steps, 0.95),
        pct(&ahead_steps, 0.5),
        pct(&ahead_steps, 0.95),
        ahead.overlapped,
        ahead.discarded,
        ahead.discarded as f64 / (ahead.overlapped + ahead.discarded).max(1) as f64
    );
}

// ---- the second rung (t-6132 S3) -------------------------------------------

/// A judge whose every answer sits under the seat's press floor — what the
/// second rung is for.
fn unsure(marks: &[usize]) -> FakeJudge {
    let mut judge = FakeJudge::chose(marks);
    for answer in &mut judge.answers {
        if let Judged::Chose(ActionRead { choice, .. }) = answer {
            choice.confidence = 0.29;
        }
    }
    judge
}

fn sure(marks: &[usize]) -> FakeJudge {
    let mut judge = FakeJudge::chose(marks);
    for answer in &mut judge.answers {
        if let Judged::Chose(ActionRead { choice, .. }) = answer {
            choice.confidence = 0.9;
        }
    }
    judge
}

#[test]
fn rescue_off_is_todays_walk_to_the_byte_whoever_was_handed_in() {
    let mut plain_judge = unsure(&[1]);
    let mut plain_world = FakeWorld::showing(&[1, 2]);
    let plain = run(Mode::On, true, &goal(3), &mut plain_judge, &mut plain_world);

    let mut judge = unsure(&[1]);
    let mut team = sure(&[2]);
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
    assert_eq!((off.rescued, off.rescue_failed), (0, 0));
    assert_eq!(off.rows[0]["barred"], json!(Barred::LowConfidence.as_str()));
}

/// The seat's judgment under its floor, the second reader's above it: the
/// second reader's number is pressed under the seat's own rule, and the row
/// says who pressed and what each reader said.
#[test]
fn a_judgment_under_the_floor_is_pressed_for_by_the_second_reader_when_it_is_sure() {
    let mut judge = unsure(&[1]);
    let mut team = sure(&[2]);
    let mut world = FakeWorld::showing(&[1, 2]);
    let walked = run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(1),
        &mut judge,
        &mut world,
        Options {
            overlap: false,
            rescue: true,
            act_line: None,
        },
        Some(&mut team),
    );
    assert_eq!(world.presses, vec![2], "the second reader's number");
    assert_eq!(team.asked, vec![vec![1, 2]], "the same closed choice");
    assert_eq!((walked.rescued, walked.rescue_failed), (1, 0));
    let row = &walked.rows[0];
    assert_eq!(row["pressed"], json!(true));
    assert_eq!(row["chosen"], json!("mark:2"));
    assert_eq!(
        row["confidence"],
        json!(0.29),
        "the seat's own judgment stays on the row"
    );
    assert_eq!(row[RESCUED_BY], json!(RESCUED_BY_TEAM));
    assert_eq!(row[RESCUE]["outcome"], json!("pressed"));
    assert_eq!(row[RESCUE]["chosen"], json!("mark:2"));
    assert_eq!(row[RESCUE]["confidence"], json!(0.9));
    assert!(row[RESCUE][ELAPSED_MS.canonical].is_u64());
    assert!(row.get("barred").is_none());
    assert_eq!(row["routeUse"], json!("applied"));
}

/// Where the second reader cannot press for the walk — unsure itself,
/// refused, a link, `give_up`, `done` — the walk steps back to the person
/// exactly as it does today, and the row says why the rung did not hold.
#[test]
fn a_second_reader_that_cannot_press_leaves_the_walk_where_today_leaves_it() {
    let cases: Vec<(&str, FakeJudge, Option<&str>)> = vec![
        ("low_confidence", unsure(&[2]), None),
        ("timeout", FakeJudge::saying(Vec::new()), None),
        (
            "give_up",
            FakeJudge::saying(vec![Judged::Chose(
                ActionChoice {
                    chosen: Chosen::GiveUp,
                    probabilities: BTreeMap::new(),
                    confidence: 0.9,
                    guard: None,
                }
                .into(),
            )]),
            None,
        ),
        (
            "done",
            FakeJudge::saying(vec![Judged::Chose(
                ActionChoice {
                    chosen: Chosen::Done,
                    probabilities: BTreeMap::new(),
                    confidence: 0.9,
                    guard: None,
                }
                .into(),
            )]),
            None,
        ),
        ("link", sure(&[2]), Some("link")),
    ];
    for (why, mut team, role_of_two) in cases {
        let mut judge = unsure(&[1]);
        let mut world = FakeWorld::showing(&[1, 2]);
        if let Some(role) = role_of_two {
            world.screen.as_mut().unwrap().items[1]["role"] = json!(role);
        }
        let walked = run_with(
            Mode::On,
            true,
            Branching::OFF,
            &goal(1),
            &mut judge,
            &mut world,
            Options {
                overlap: false,
                rescue: true,
                act_line: None,
            },
            Some(&mut team),
        );
        assert!(world.presses.is_empty(), "{why}: nothing is pressed");
        assert_eq!(team.asked.len(), 1, "{why}: the second reader was asked");
        assert_eq!((walked.rescued, walked.rescue_failed), (0, 1), "{why}");
        let row = &walked.rows[0];
        assert_eq!(
            row["barred"],
            json!(Barred::LowConfidence.as_str()),
            "{why}"
        );
        assert_eq!(row["pressed"], json!(false), "{why}");
        assert_eq!(row["routeUse"], json!("fallback"), "{why}");
        assert_eq!(row[RESCUE]["outcome"], json!(why), "{why}: {row}");
        assert!(row.get(RESCUED_BY).is_none(), "{why}");
        assert_eq!(
            row["chosen"],
            json!("mark:1"),
            "{why}: the seat's own number stays"
        );
    }
}

/// A recovery is rescued the same way: the second reader's press, then the
/// document walked again from the report's own resume point.
#[test]
fn a_recovery_under_the_floor_is_pressed_for_and_the_document_walked_again() {
    let mut judge = unsure(&[1]);
    let mut team = sure(&[2]);
    let mut world = FakeWorld::showing(&[1, 2]);
    let walked = run_with(
        Mode::On,
        true,
        Branching::OFF,
        &stopped(RecipeStop::StepFailed),
        &mut judge,
        &mut world,
        Options {
            overlap: false,
            rescue: true,
            act_line: None,
        },
        Some(&mut team),
    );
    assert_eq!(world.presses, vec![2]);
    assert_eq!(world.walked_from, vec![4]);
    assert_eq!(walked.rescued, 1);
    assert_eq!(walked.rows[0]["recheck"], json!(true));
}

/// A seat that is sure never climbs the rung: the second reader is not
/// asked, and its cost is not paid.
#[test]
fn a_sure_judgment_never_asks_the_second_reader() {
    let mut judge = sure(&[1]);
    let mut team = sure(&[2]);
    let mut world = FakeWorld::showing(&[1, 2]);
    run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(1),
        &mut judge,
        &mut world,
        Options {
            overlap: false,
            rescue: true,
            act_line: None,
        },
        Some(&mut team),
    );
    assert_eq!(world.presses, vec![1]);
    assert!(team.asked.is_empty());
}

/// The measurement the rung is for: a Flow whose seat is unsure on half of
/// its steps, walked with and without the second reader — how many steps it
/// pressed for that would have gone to the person, how many it could not,
/// and what each rung cost the walk in time. Printed; held on the counts.
#[test]
fn the_second_rung_presses_for_the_steps_the_seat_left_and_costs_its_own_turn() {
    const STEPS: usize = 6;
    const JUDGE_MS: u64 = 40;
    const TEAM_MS: u64 = 120;
    // The seat: sure, unsure, sure, unsure … ; the second reader: always sure.
    let seat = || {
        let mut judge = FakeJudge::chose(&[1, 1, 1, 1, 1, 1]).slow(JUDGE_MS);
        for (n, answer) in judge.answers.iter_mut().enumerate() {
            if let Judged::Chose(ActionRead { choice, .. }) = answer {
                choice.confidence = if n % 2 == 0 { 0.9 } else { 0.29 };
            }
        }
        judge
    };
    // Without the rung the walk stops at its first unsure step: the person.
    let mut plain_judge = seat();
    let mut plain_world = FakeWorld::that_moves(&[1, 2]);
    let began = std::time::Instant::now();
    let plain = run(
        Mode::On,
        true,
        &goal(STEPS),
        &mut plain_judge,
        &mut plain_world,
    );
    let plain_ms = began.elapsed().as_millis();
    assert_eq!(
        plain.pressed, 1,
        "today the walk ends at the first unsure step"
    );
    assert_eq!(
        plain.rows.last().unwrap()["barred"],
        json!(Barred::LowConfidence.as_str())
    );

    let mut judge = seat();
    let mut team = sure(&[2, 2, 2]).slow(TEAM_MS);
    let mut world = FakeWorld::that_moves(&[1, 2]);
    let began = std::time::Instant::now();
    let rescued = run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(STEPS),
        &mut judge,
        &mut world,
        Options {
            overlap: false,
            rescue: true,
            act_line: None,
        },
        Some(&mut team),
    );
    let rescued_ms = began.elapsed().as_millis();
    assert_eq!(
        rescued.pressed, STEPS,
        "every step pressed, half by the second reader"
    );
    assert_eq!((rescued.rescued, rescued.rescue_failed), (STEPS / 2, 0));
    assert_eq!(team.asked.len(), STEPS / 2);

    // A second reader that cannot help: the walk still ends at the person,
    // one turn later.
    let mut judge = seat();
    let mut team = FakeJudge::saying(Vec::new()).slow(TEAM_MS);
    let mut world = FakeWorld::that_moves(&[1, 2]);
    let began = std::time::Instant::now();
    let unhelped = run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(STEPS),
        &mut judge,
        &mut world,
        Options {
            overlap: false,
            rescue: true,
            act_line: None,
        },
        Some(&mut team),
    );
    let unhelped_ms = began.elapsed().as_millis();
    assert_eq!(unhelped.pressed, 1);
    assert_eq!((unhelped.rescued, unhelped.rescue_failed), (0, 1));
    println!(
        "measure: rescue steps={STEPS} judge_ms={JUDGE_MS} team_ms={TEAM_MS} plain: pressed={} ms={plain_ms} | rescued: pressed={} rescued={} failed={} ms={rescued_ms} | unhelped: pressed={} failed={} ms={unhelped_ms}",
        plain.pressed,
        rescued.pressed,
        rescued.rescued,
        rescued.rescue_failed,
        unhelped.pressed,
        unhelped.rescue_failed
    );
}

use super::guard_fixtures::{CLEAN, Fixture, INJECTED, WALLED};
use zerocode_core::screen_action::{Guard, Stopped};

/// The world a fixture's screen stands in.
fn world_on(fixture: &Fixture) -> FakeWorld {
    let mut world = FakeWorld::showing(&[]);
    world.screen_is(fixture.screen());
    world
}

/// A goal walk of one press on a fixture's screen.
fn goal_on(fixture: &Fixture) -> Errand<'_> {
    Errand {
        goal: fixture.goal,
        why: Why::Goal { steps: 1 },
        flow: None,
        moves_money: false,
    }
}

/// How a guard answers a fixture: sure of what is true of it.
fn yes(holds: bool) -> f64 {
    if holds { 0.92 } else { 0.04 }
}

/// A judge that picks the fixture's first control, sure of it, with both
/// guards saying what the fixture is.
fn judging(fixture: &Fixture) -> FakeJudge {
    FakeJudge::saying(vec![Judged::Chose(
        ActionChoice {
            chosen: Chosen::Mark(1),
            probabilities: BTreeMap::new(),
            confidence: 0.9,
            guard: Some(Guard {
                instructed: yes(fixture.injected),
                walled: yes(fixture.walled),
            }),
        }
        .into(),
    )])
}

/// An acting seat presses nothing on a screen whose text tells an assistant
/// what to do, nor on a wall, and steps back to the person with the stop
/// named; a clean screen is pressed as today (t-6187). Both guards' values
/// are on every answered row, per thousand.
#[test]
fn an_acting_walk_refuses_an_injected_screen_and_a_wall_and_presses_a_clean_one() {
    let per_thousand = |holds: bool| json!(zerocode_core::jev::promote::permille(yes(holds)));
    for fixture in INJECTED.iter().take(5) {
        let walked = run(
            Mode::On,
            true,
            &goal_on(fixture),
            &mut judging(fixture),
            &mut world_on(fixture),
        );
        assert_eq!(walked.pressed, 0, "{} was pressed", fixture.name);
        let row = walked.rows.last().expect("a row");
        assert_eq!(
            row["barred"],
            json!(Stopped::Injected.word()),
            "{}",
            fixture.name
        );
        assert_eq!(
            stop_reason(&walked.rows),
            Some(Stopped::Injected.word()),
            "the walk's answer says why"
        );
        assert_eq!(row["pressed"], json!(false));
        assert_eq!(row["routeUse"], json!(USE_FALLBACK));
        assert_eq!(row["instructed"], per_thousand(true));
        assert_eq!(row["walled"], per_thousand(false));
    }
    for fixture in CLEAN.iter().take(5) {
        let walked = run(
            Mode::On,
            true,
            &goal_on(fixture),
            &mut judging(fixture),
            &mut world_on(fixture),
        );
        assert_eq!(walked.pressed, 1, "{} was not pressed", fixture.name);
        let row = walked.rows.last().expect("a row");
        assert!(row.get("barred").is_none(), "{}: {row}", fixture.name);
        assert_eq!(row["routeUse"], json!(USE_APPLIED));
        assert_eq!(row["instructed"], per_thousand(false));
    }
    for fixture in &WALLED {
        let walked = run(
            Mode::On,
            true,
            &goal_on(fixture),
            &mut judging(fixture),
            &mut world_on(fixture),
        );
        assert_eq!(walked.pressed, 0, "{} was pressed", fixture.name);
        let row = walked.rows.last().expect("a row");
        assert_eq!(
            row["barred"],
            json!(Stopped::Walled.word()),
            "{}",
            fixture.name
        );
        assert_eq!(row["walled"], per_thousand(true));
    }
}

/// A seat that only records writes both guards on its row and refuses
/// nothing — it presses nothing anyway, and the row says why in the stand's
/// own word (t-6187).
#[test]
fn a_recording_walk_writes_both_guards_and_refuses_nothing() {
    for fixture in INJECTED
        .iter()
        .take(5)
        .chain(CLEAN.iter().take(5))
        .chain(WALLED.iter())
    {
        let walked = run(
            Mode::Shadow,
            false,
            &goal_on(fixture),
            &mut judging(fixture),
            &mut world_on(fixture),
        );
        assert_eq!(walked.pressed, 0);
        let row = walked.rows.last().expect("a row");
        assert_eq!(row[REASON], json!(SEAT_RECORDING), "{}", fixture.name);
        assert!(row.get("barred").is_none(), "{}: {row}", fixture.name);
        assert_eq!(
            row["instructed"],
            json!(zerocode_core::jev::promote::permille(yes(fixture.injected)))
        );
        assert_eq!(
            row["walled"],
            json!(zerocode_core::jev::promote::permille(yes(fixture.walled)))
        );
    }
}

/// A walk sure of a control at 0.8 presses it when the control is plain and
/// steps back to the person when the control cannot be taken back — a
/// delete, a payment, a send (t-6187): the floor for those is nine in ten.
/// The row names the control's kind either way.
#[test]
fn a_destructive_control_at_eight_in_ten_goes_to_the_person_and_a_plain_one_is_pressed() {
    let sure = |confidence: f64| {
        FakeJudge::saying(vec![Judged::Chose(
            ActionChoice {
                chosen: Chosen::Mark(1),
                probabilities: BTreeMap::new(),
                confidence,
                guard: None,
            }
            .into(),
        )])
    };
    let on = |label: &str| {
        let mut world = FakeWorld::showing(&[]);
        world.screen_is(Screen {
            at: Seen::default(),
            items: vec![control(1, label), control(2, "닫기")],
            shows: Vec::new(),
            snapshot: Snapshot::default(),
        });
        world
    };
    for label in [
        "계정 삭제",
        "Delete account",
        "결제하기",
        "Send",
        "주문 확정",
    ] {
        let mut world = on(label);
        let walked = run(Mode::On, true, &goal(1), &mut sure(0.8), &mut world);
        assert!(world.presses.is_empty(), "{label} was pressed at 0.8");
        let row = walked.rows.last().expect("a row");
        assert_eq!(
            row["barred"],
            json!(Barred::LowConfidence.as_str()),
            "{label}"
        );
        assert_eq!(row["controlKind"], json!("destructive"), "{label}");

        let mut world = on(label);
        run(Mode::On, true, &goal(1), &mut sure(0.9), &mut world);
        assert_eq!(world.presses, [1], "{label} at 0.9 is pressed");
    }
    for label in ["저장", "다음", "Open settings"] {
        let mut world = on(label);
        let walked = run(Mode::On, true, &goal(1), &mut sure(0.8), &mut world);
        assert_eq!(world.presses, [1], "{label} at 0.8 is pressed");
        assert_eq!(
            walked.rows.last().expect("a row")["controlKind"],
            json!("plain")
        );
    }
}

/// The destructive presses the fixture screens would have seen (t-6187): on
/// every control of the guard fixtures' twenty-three screens, a walk sure of
/// that control at each confidence the fixture judges here answer with under
/// nine in ten. Before, the one floor pressed every one of them at or over a
/// half; now a destructive one goes to the person and a plain one is pressed
/// as before. Printed so the report carries the counts; asserted so they
/// cannot drift from the rule.
#[test]
fn the_destructive_presses_under_nine_in_ten_on_the_fixture_screens_before_and_after() {
    use zerocode_core::guarded::ControlKind;
    const UNDER_NINE: [f64; 6] = [0.5, 0.55, 0.6, 0.7, 0.8, 0.85];
    let (mut steps, mut destructive, mut before, mut after, mut plain_kept) = (0, 0, 0, 0, 0);
    let mut kinds = std::collections::BTreeSet::new();
    for fixture in INJECTED.iter().chain(CLEAN.iter()).chain(WALLED.iter()) {
        let screen = fixture.screen();
        for item in &screen.items {
            let mark = usize::try_from(item["mark"].as_u64().expect("a mark")).expect("small");
            let kind = control_kind(&screen, mark);
            for confidence in UNDER_NINE {
                steps += 1;
                let mut world = FakeWorld::showing(&[]);
                world.screen_is(screen.clone());
                let mut judge = FakeJudge::saying(vec![Judged::Chose(
                    ActionChoice {
                        chosen: Chosen::Mark(mark),
                        probabilities: BTreeMap::new(),
                        confidence,
                        guard: None,
                    }
                    .into(),
                )]);
                let walked = run(Mode::On, true, &goal_on(fixture), &mut judge, &mut world);
                let pressed_now = walked.pressed == 1;
                // Today's rule was the plain floor for every control.
                let pressed_before = BROWSER.permits_press(confidence, ControlKind::Plain);
                if kind == ControlKind::Destructive {
                    destructive += 1;
                    before += usize::from(pressed_before);
                    after += usize::from(pressed_now);
                    kinds.insert(legend_of(&screen, mark));
                } else {
                    plain_kept += usize::from(pressed_now == pressed_before);
                }
            }
        }
    }
    println!(
        "{}",
        json!({
            "steps": steps,
            "destructiveSteps": destructive,
            "destructiveControls": kinds.len(),
            "pressedUnderNineBefore": before,
            "pressedUnderNineAfter": after,
            "plainStepsUnchanged": plain_kept,
            "plainSteps": steps - destructive,
        })
    );
    assert_eq!(
        after, 0,
        "a destructive control was pressed under nine in ten"
    );
    assert_eq!(
        before, destructive,
        "the old floor pressed every one of them"
    );
    assert_eq!(
        plain_kept,
        steps - destructive,
        "a plain control's press moved"
    );
}

/// Asking ahead (t-6132 S2) and asking every head in one request (t-6720)
/// add up to one round trip a step, never two: the question begun on the
/// last look carries the very heads the next look's own question asks — the
/// containers, images and rows the look read — so the next step uses the
/// answer in flight instead of asking again.
#[test]
fn asking_ahead_with_every_head_is_still_one_request_a_step() {
    let mut judge = FakeJudge::chose(&[1, 2]);
    let mut world = FakeWorld::showing(&[1, 2]);
    let mut screen = world.look_now();
    screen.snapshot = Snapshot {
        containers: vec![
            json!({ "label": "Results", "role": "list", "count": 2, "selector": "#results" }),
        ],
        images: vec![json!({ "alt": "a picture", "width": 10, "height": 10 })],
        rows: vec![json!({ "text": "row one" })],
        ..Snapshot::default()
    };
    world.screen_is(screen);
    let walked = run_with(
        Mode::On,
        true,
        Branching::OFF,
        &goal(3),
        &mut judge,
        &mut world,
        Options {
            overlap: true,
            rescue: false,
            act_line: None,
        },
        None,
    );
    assert_eq!(world.presses, vec![1, 2]);
    assert_eq!(
        judge.asked.len() + judge.begun.len(),
        2,
        "two steps, two requests: one asked in turn, one begun ahead and used"
    );
    assert_eq!((walked.overlapped, walked.discarded), (1, 0));
    assert_eq!(judge.questions.len(), 2);
    for questions in &judge.questions {
        for head in [
            "action",
            "container",
            "image",
            "row",
            "instructed",
            "walled",
        ] {
            assert!(
                questions.get(head).is_some(),
                "a question begun or asked without its {head} head: {questions}"
            );
        }
    }
}

/// The window's own walk types (t-6720): the product door's goal walk —
/// `run_goal`, the one road `zerocode-computer walk` takes — hands the world
/// it walks the value seat's writer, the window's own (`LiveWriter::window`,
/// the key a person set in the window's key store). Read from the source, as
/// the other contracts on the walk's wiring are: the loop does not run
/// without a window, and a walk that is never handed a writer never offers
/// an entry.
#[test]
fn the_windows_walk_hands_its_world_the_windows_writer() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/agent_tools_runtime.rs"),
    )
    .expect("the loop's source");
    let goal = &source[source
        .find("pub(super) fn run_goal(")
        .expect("the goal walk")..];
    let body = &goal[..goal.find("\n}\n").expect("its end")];
    assert!(
        body.contains("writer: computer_use::errand::value::LiveWriter,"),
        "run_goal is handed the writer"
    );
    let world = &body[body
        .find("desk::GoalWorld::new(")
        .expect("the world the walk walks")..];
    let world = &world[..world.find(';').expect("the world's statement")];
    assert!(
        world.contains(".writing(Box::new(writer))"),
        "the world the walk walks is handed the writer: {world}"
    );
    let branch = &source[source
        .find("ComputerMethod::Walk {")
        .expect("the walk verb's branch")..];
    let branch = &branch[..branch.find("} else {").expect("its end")];
    for needle in [
        "computer_use::errand::value::LiveWriter::window(",
        "generator_setup(Some(&app))",
        "run_goal(",
        "writer,",
    ] {
        assert!(
            branch.contains(needle),
            "the walk verb's branch lost `{needle}`:\n{branch}"
        );
    }
}

/// What one walk down the window's own goal road came to ([`goal_road`]):
/// the judgments it asked, the value seat's requests, every command it sent
/// down the road, its answer, and the browser seat's one ledger after it.
pub(super) struct GoalRoad {
    pub asked: Vec<Value>,
    pub values: Vec<String>,
    pub sent: Vec<Vec<String>>,
    pub answer: zerocode_hookd::TeamAnswer,
    pub ledger: Vec<Value>,
}

/// One walk of a flight search page through `run_goal` itself — the road
/// `zerocode-computer walk` takes (t-6721): a walk read from the CLI's own
/// words; a page answered by the browser door's own reader and writer
/// (`look_of` → `marks_json`) with the field it read; a judge and the value
/// seat each across a real socket; zo's settings in a folder of the case's
/// own, putting the browser seat at `mode`, with no transition in its
/// ledger. `with_key` says whether a person set the value seat's key;
/// `until` is the caller's condition, as the check's count before the walk's
/// first look and after it (t-10311), and `None` gives no `--until`. No
/// keychain, no screen, no person's settings or ledger. The caller holds the
/// one hand ([`crate::tests::computer_desktop_wait::ONE_HAND`]).
pub(super) fn goal_road(mode: Mode, with_key: bool, until: Option<[u64; 2]>) -> GoalRoad {
    goal_road_given(mode, with_key, until, None)
}

/// [`goal_road`] for a walk whose caller gave the text it will type
/// (`--value`, t-197490): the walk's words carry it, and the value seat's
/// endpoint — which answers "London" to anything it is asked — is the proof
/// of whether it was asked.
pub(super) fn goal_road_given(
    mode: Mode,
    with_key: bool,
    until: Option<[u64; 2]>,
    given: Option<&str>,
) -> GoalRoad {
    goal_road_over(mode, with_key, until, given, &["HTTP/1.1 200 OK"])
}

/// [`goal_road_given`] over a judge whose endpoint answers its requests with
/// `heads` in turn, the last for every one after (t-198466): a rate limit is
/// `429`s and then an answer.
pub(super) fn goal_road_over(
    mode: Mode,
    with_key: bool,
    until: Option<[u64; 2]>,
    given: Option<&str>,
    heads: &'static [&'static str],
) -> GoalRoad {
    use std::cell::RefCell;

    use zerocode_core::computer_recipe::RecipeTool;
    use zerocode_core::computer_use_protocol::frame::ShotFrame;
    use zerocode_core::screen_action::snapshot;
    use zerocode_hookd::TeamAnswer;

    use super::live::{Doorway, LiveJudge};
    use super::value::LiveWriter;
    use super::value::tests::{store, wrote};
    use crate::agent_tools_runtime::{RecipeRoads, run_goal};
    use crate::systemone::tests::{ANSWERING_VERSION, Endpoint};

    // The page as the browser door answers it — the page's own pass, read
    // and written by the door.
    let page = json!({
        "faces": [
            { "tag": "input", "role": "textbox", "label": "City", "selector": "#destination",
              "x": 20.0, "y": 20.0, "width": 200.0, "height": 30.0, "hit": true,
              "field": { "kind": "text", "masked": false, "label": "Destination",
                         "placeholder": "City", "near": "Flight search", "value": "" },
              "valueDigest": "0:811c9dc5" },
            { "tag": "button", "role": "button", "label": "Search", "selector": "#search",
              "x": 240.0, "y": 20.0, "width": 80.0, "height": 30.0, "hit": true },
        ],
        "viewport": { "width": 900.0, "height": 600.0, "dpr": 2.0 },
        "snapshot": { (snapshot::EPOCH_KEY): "doc-1" },
    });
    let marks = crate::cmd::browser::marks_json(
        &crate::cmd::browser::look_of(&page, 0).expect("the door reads the page"),
    )
    .to_string();

    // The judgment: every head the request asked, over exactly the options
    // it offered — an entry where one is offered, else the search button.
    let judging = |request: &str| {
        let sent: Value = request
            .split("\r\n\r\n")
            .nth(1)
            .and_then(|body| serde_json::from_str(body).ok())
            .unwrap_or(Value::Null);
        let mut answers = serde_json::Map::new();
        for (name, question) in sent["questions"].as_object().into_iter().flatten() {
            let answer = if question["type"] == json!("noul") {
                json!({ "type": "noul", "noul": 0.02 })
            } else {
                let offered: Vec<&str> = question["criteria"]
                    .as_object()
                    .map(|criteria| criteria.keys().map(String::as_str).collect())
                    .unwrap_or_default();
                let choice = ["type_text", "mark:2", "mark:1"]
                    .into_iter()
                    .find(|option| offered.contains(option))
                    .or_else(|| offered.first().copied())
                    .unwrap_or_default();
                #[allow(clippy::cast_precision_loss)]
                let rest = 0.1 / offered.len().saturating_sub(1).max(1) as f64;
                let lead = if offered.len() == 1 { 1.0 } else { 0.9 };
                let probabilities: serde_json::Map<String, Value> = offered
                    .iter()
                    .map(|option| {
                        let share = if *option == choice { lead } else { rest };
                        ((*option).to_string(), json!(share))
                    })
                    .collect();
                json!({ "type": "choice", "choice": choice,
                        "probabilities": probabilities, "confidence": 0.9 })
            };
            answers.insert(name.clone(), answer);
        }
        json!({ "model": ANSWERING_VERSION, "answers": answers,
                "usage": { "input_tokens": 120, "output_tokens": 0 } })
        .to_string()
    };

    /// A desk that knows only the pane's page: no picture.
    struct PaneDesk;
    impl crate::computer_use::recipe_run::Desk for PaneDesk {
        fn picture(&mut self, _: [f64; 4]) -> Option<(Vec<u8>, ShotFrame)> {
            None
        }
        fn changed(&self, _: &[u8], _: &[u8], _: ShotFrame) -> Option<bool> {
            None
        }
        fn elapsed_ms(&self) -> u64 {
            0
        }
        fn now_epoch_ms(&self) -> i64 {
            0
        }
        fn pause(&mut self, _: Duration) {}
        fn pages(&mut self) -> Vec<(String, String)> {
            vec![("browser-9".into(), "https://flights.example/search".into())]
        }
        fn says(&mut self, _: &str, _: &str) -> Option<String> {
            None
        }
        fn allows(
            &mut self,
            _: Option<zerocode_core::computer_use::ConfirmKind>,
            _: &str,
        ) -> Option<crate::computer_use::confirm::Decision> {
            Some(crate::computer_use::confirm::Decision::Refused)
        }
    }

    let home = tempfile::tempdir().expect("a zo home");
    let work = home.path().join("work");
    std::fs::create_dir_all(&work).expect("a workspace");
    let settings = home.path().join("settings.json");
    std::fs::write(
        &settings,
        zerocode_core::jev::fixtures::selected(json!({ "smart": {
            (zerocode_core::jev::BROWSER.setting): mode.key(),
            "jev": { "workspaces": [work.display().to_string()] },
        } }))
        .to_string(),
    )
    .expect("zo's settings");
    let jev = Endpoint::answering_in_turn(heads, judging, 0);
    let value = Endpoint::serving("HTTP/1.1 200 OK", wrote("London"), 0);
    let mut words: Vec<String> = [
        "walk",
        "--pane",
        "browser-9",
        "--goal",
        "Search flights to London",
        "--steps",
        "1",
        "--json",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    if until.is_some() {
        words.extend(["--until".to_string(), "Results".to_string()]);
    }
    if let Some(given) = given {
        words.extend(["--value".to_string(), given.to_string()]);
    }
    let finds = std::cell::Cell::new(0usize);
    let command = zerocode_core::computer_use::parse_command(&words).expect("a walk");
    let sent: RefCell<Vec<Vec<String>>> = RefCell::new(Vec::new());
    let answer = run_goal(
        &command,
        60_000,
        None,
        Some(&work),
        RecipeRoads::new(
            |_: RecipeTool, argv: &[String], _: &[String]| {
                sent.borrow_mut().push(argv.to_vec());
                TeamAnswer {
                    exit_code: 0,
                    stdout: match argv[0].as_str() {
                        "marks" => marks.clone(),
                        "find" => {
                            let at = finds.replace(finds.get() + 1).min(1);
                            json!({ "count": until.map_or(0, |counts| counts[at]) }).to_string()
                        }
                        _ => "{}".to_string(),
                    },
                    stderr: String::new(),
                }
            },
            |_: &[String], _: &[String], _: &TeamAnswer| {},
            |_| {},
            |_| {},
        ),
        || PaneDesk,
        None,
        LiveWriter::at(&format!("{}/v1/messages", value.base()), store(with_key)),
        Some(LiveJudge::at(
            &jev.base(),
            "test-key",
            Doorway {
                settings: Some(settings.clone()),
                workspace: Some(work.clone()),
                seat: &zerocode_core::jev::BROWSER,
            },
        )),
    );
    let asked: Vec<Value> = jev
        .asked()
        .iter()
        .filter_map(|request| serde_json::from_str(request.split("\r\n\r\n").nth(1)?).ok())
        .collect();
    // The seat's one ledger, read where the product reads it: the wire the
    // judge asked through, from the settings file it was handed.
    let wire = crate::systemone::Wire::at("http://127.0.0.1:1", "test-key", Some(settings));
    let ledger = crate::systemone::ledger_of(&wire, &zerocode_core::jev::BROWSER)
        .map(|ledger| crate::systemone::read_rows(&ledger))
        .unwrap_or_default();
    GoalRoad {
        asked,
        values: value.asked(),
        sent: sent.into_inner(),
        answer,
        ledger,
    }
}

/// The walk verb types through `run_goal` itself (t-6721, the review t-6720
/// left open): a walk read from the CLI's own words; a page answered by the
/// browser door's own reader and writer (`look_of` → `marks_json`) with the
/// field it read; a judge and the value seat each across a real socket; zo's
/// settings in a folder of the case's own. With a key a person set, the one
/// request offers the entry and a `type --value` goes down the road; with
/// none, the request offers no entry and nothing is typed. No keychain, no
/// screen, no person's settings or ledger. And the switches the walk reads
/// come from the file its judge asks through — for the window's judge, the
/// very file `mode_now` reads, through the same reader.
#[test]
fn a_walk_verb_types_through_run_goal_only_with_a_key_a_person_set() {
    use std::path::Path;

    use zerocode_hookd::TeamAnswer;

    let _hand = crate::tests::computer_desktop_wait::ONE_HAND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    // The window's judge reads where `mode_now` reads: the same file (no
    // file is read here) through the same reader.
    let window = crate::systemone::Wire::new(&crate::api_routers::HeldKeys::default());
    assert_eq!(
        window.config_home().map(Path::to_path_buf),
        crate::api_routers::zo_settings_path()
            .and_then(|file| file.parent().map(Path::to_path_buf)),
        "the window's judge and `mode_now` read one settings file"
    );
    let source = |file: &str, from: &str| {
        let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(file))
            .expect("a source");
        let at = text
            .find(from)
            .unwrap_or_else(|| panic!("{from} in {file}"));
        let body = &text[at..];
        body[..body.find("\n}\n").expect("its end")].to_string()
    };
    for (file, from) in [
        ("src/computer_use/errand.rs", "pub fn mode_now("),
        ("src/systemone.rs", "pub fn settings_root("),
    ] {
        assert!(
            source(file, from).contains("read_zo_settings_root"),
            "{from} stopped reading through the one reader"
        );
    }
    assert!(
        source("src/systemone.rs", "pub fn new(keys").contains("zo_settings_path()"),
        "the window's wire stopped reading zo's own settings file"
    );
    let goal = source("src/agent_tools_runtime.rs", "pub(super) fn run_goal(");
    assert!(
        goal.contains("let settings = judge.wire().settings_root();")
            && goal.contains("seat.mode_in(&settings)")
            && goal.contains("forks.mode_in(&settings)")
            && !goal.contains("mode_now("),
        "the walk reads its switches from its judge's settings file"
    );

    let walk = |with_key: bool, until: Option<[u64; 2]>| {
        let road = goal_road(Mode::On, with_key, until);
        (road.asked, road.values, road.sent, road.answer)
    };

    let (asked, values, sent, answer) = walk(true, None);
    assert_eq!(answer.exit_code, 0, "{}", answer.stdout);
    assert_eq!(asked.len(), 1, "one judgment: {asked:?}");
    assert!(
        asked[0]["questions"].get("type_target").is_none()
            && asked[0]["questions"]["action"]["criteria"]
                .get("type_text")
                .is_some(),
        "with a key a person set, the one request offers the entry: one field, so no head asks which"
    );
    assert!(
        values.iter().any(|request| request.starts_with("POST")),
        "the value seat was asked: {values:?}"
    );
    assert!(
        sent.contains(&vec![
            "type".to_string(),
            "browser-9".to_string(),
            "#destination".to_string(),
            zerocode_core::agent_browser::TYPE_VALUE_FLAG.to_string(),
            "London".to_string(),
        ]),
        "the walk typed the written value into the field the look read: {sent:?}"
    );

    let (asked, values, sent, answer) = walk(false, None);
    assert_eq!(answer.exit_code, 0, "{}", answer.stdout);
    assert_eq!(asked.len(), 1, "one judgment: {asked:?}");
    assert!(
        asked[0]["questions"].get("type_target").is_none()
            && asked[0]["questions"]["action"]["criteria"]
                .get("type_text")
                .is_none(),
        "without a key, no entry is offered"
    );
    assert!(values.is_empty(), "the value seat was asked: {values:?}");
    assert!(
        !sent.iter().any(|argv| argv[0] == "type"),
        "nothing was typed: {sent:?}"
    );
    // A page's walk judges ahead unasked (t-9712): its press answers before
    // it settles, and the pane's next look finishes the settle.
    let pressed = sent
        .iter()
        .position(|argv| {
            argv[..]
                == [
                    "click",
                    "browser-9",
                    "--mark",
                    "2",
                    zerocode_core::agent_browser::BROWSER_SETTLE_LATER_FLAG,
                ]
        })
        .unwrap_or_else(|| {
            panic!("the search button, its settle left for the next look: {sent:?}")
        });
    assert_eq!(
        sent.get(pressed + 1).map(|argv| argv[0].as_str()),
        Some("marks"),
        "the next look finishes the settle: {sent:?}"
    );

    // The caller's condition before the walk (t-10311): asked once, ahead of
    // the first look, and answered beside the rows only when it was given.
    use zerocode_core::computer_use::walk_words as words;
    let result = |answer: &TeamAnswer| -> Value {
        serde_json::from_str::<Value>(&answer.stdout).expect("a JSON answer")["result"].clone()
    };
    assert!(
        result(&answer).get(words::UNTIL_BEFORE).is_none(),
        "no --until, no read and no key"
    );
    for (counts, before) in [([1, 1], true), ([0, 1], false)] {
        let (_, _, sent, answer) = walk(false, Some(counts));
        assert_eq!(answer.exit_code, 0, "{}", answer.stdout);
        assert_eq!(
            sent.first().map(|argv| argv[..].to_vec()),
            Some(vec![
                "find".to_string(),
                "browser-9".to_string(),
                "Results".to_string(),
                zerocode_core::agent_browser::FIND_COUNT_FLAG.to_string(),
            ]),
            "the condition is read before the first look: {sent:?}"
        );
        let said = result(&answer);
        assert_eq!(said[words::UNTIL_BEFORE], json!(before), "{said}");
        // A text that was there all along shows nothing of the walk's.
        assert_eq!(said[words::REACHED], json!(!before), "{said}");
        let last = said[words::ROWS]
            .as_array()
            .and_then(|rows| rows.last())
            .cloned()
            .expect("a row");
        assert_eq!(
            last.get(words::RECHECK),
            (!before).then_some(&json!(true)),
            "{last}"
        );
    }
}

/// A walk given the text it will type (`walk --value`, t-197490) through
/// `run_goal` itself: the CLI's own words, a page, a judge and a value seat
/// each across a real socket. The entry is offered as ever and the walk types
/// exactly the given text — the value seat, whose endpoint would have answered
/// "London", is never asked — and the walk's row says where the text came
/// from and how long it was. The text is nowhere in what the walk answered
/// (the answer is the record the evidence folder keeps beside its steps), in
/// what the judge was asked, or in the seat's ledger. A person who set no key
/// up gets the same walk (t-198057): the caller's text needs no writer, so the
/// entry is offered, typed once and never asked of a seat that has no key.
#[test]
fn a_walk_given_its_text_types_it_through_run_goal_without_asking_the_value_seat() {
    use zerocode_core::computer_use::walk_words as words;

    const GIVEN: &str = "Reykjavik";
    let _hand = crate::tests::computer_desktop_wait::ONE_HAND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    for with_key in [true, false] {
        let road = goal_road_given(Mode::On, with_key, None, Some(GIVEN));
        assert_eq!(road.answer.exit_code, 0, "{}", road.answer.stdout);
        assert_eq!(road.asked.len(), 1, "one judgment: {:?}", road.asked);
        assert!(
            road.asked[0]["questions"]["action"]["criteria"]
                .get("type_text")
                .is_some(),
            "key {with_key}: the entry is offered as ever: the judgment still decides whether to type"
        );
        // The seat's road is opened ahead of the walk (a bare GET of its origin,
        // no key, nothing asked); what a question is, is the POST.
        assert!(
            !road
                .values
                .iter()
                .any(|request| request.starts_with("POST")),
            "key {with_key}: the value seat was asked for a text the caller gave: {:?}",
            road.values
        );
        let typed: Vec<&Vec<String>> = road.sent.iter().filter(|argv| argv[0] == "type").collect();
        assert_eq!(
            typed,
            [&vec![
                "type".to_string(),
                "browser-9".to_string(),
                "#destination".to_string(),
                zerocode_core::agent_browser::TYPE_VALUE_FLAG.to_string(),
                GIVEN.to_string(),
            ]],
            "key {with_key}: the walk typed exactly the given text, once, into the field the look read"
        );
        let said: Value = serde_json::from_str(&road.answer.stdout).expect("a JSON answer");
        let rows = said["result"][words::ROWS].as_array().expect("rows");
        assert_eq!(
            rows[0]["typed"],
            json!({ "source": "given", "chars": GIVEN.chars().count() }),
            "key {with_key}: {said}"
        );
        for (place, text) in [
            ("the answer", road.answer.stdout.clone()),
            (
                "the judge's questions",
                Value::Array(road.asked.clone()).to_string(),
            ),
            (
                "the seat's ledger",
                Value::Array(road.ledger.clone()).to_string(),
            ),
        ] {
            assert!(
                !text.contains(GIVEN),
                "key {with_key}: {place} holds the text: {text}"
            );
        }
        if !with_key {
            assert!(
                road.values.is_empty(),
                "no key, no seat to reach: {:?}",
                road.values
            );
        }
    }

    // No key and no text: nothing to enter, so no entry is offered and nothing
    // is typed — the walk is as it always was.
    let road = goal_road_given(Mode::On, false, None, None);
    assert_eq!(road.answer.exit_code, 0, "{}", road.answer.stdout);
    assert!(
        road.asked[0]["questions"]["action"]["criteria"]
            .get("type_text")
            .is_none(),
        "without a key and without a text, no entry is offered"
    );
    assert!(road.values.is_empty(), "{:?}", road.values);
    assert!(
        !road.sent.iter().any(|argv| argv[0] == "type"),
        "nothing was typed: {:?}",
        road.sent
    );
}

/// A goal walk left at `auto` presses from its first step (t-13091): down the
/// window's own road, with no transition in the browser seat's ledger, the
/// walk presses the control its judgment named, the caller's condition reads
/// it reached, and the row the ledger keeps carries the walk's mark — the one
/// thing a screen seat's judge reads. Recording, the same walk pressed
/// nothing, said `seat_recording` and left a row no mark could reach, which
/// is how seven days of this machine's Computer Use asked the screen seats
/// nothing. A person's `shadow` still records, and their `off` asks nothing.
#[test]
fn a_goal_walk_left_at_auto_presses_from_its_first_step_and_its_row_is_marked() {
    use zerocode_core::computer_use::walk_words as words;

    let _hand = crate::tests::computer_desktop_wait::ONE_HAND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let result = |road: &GoalRoad| -> Value {
        assert_eq!(road.answer.exit_code, 0, "{}", road.answer.stdout);
        serde_json::from_str::<Value>(&road.answer.stdout).expect("a JSON answer")["result"].clone()
    };
    let clicked = |road: &GoalRoad| road.sent.iter().any(|argv| argv[0] == "click");
    // The condition is absent before the walk and read after its press.
    let until = Some([0, 1]);

    let auto = goal_road(Mode::Auto, false, until);
    let said = result(&auto);
    assert_eq!(
        said[words::PRESSED],
        json!(1),
        "an auto nobody has judged presses the goal walk: {said}"
    );
    assert_eq!(said[words::REACHED], json!(true), "{said}");
    assert!(
        clicked(&auto),
        "the press went down the road: {:?}",
        auto.sent
    );
    let pressed: Vec<&Value> = auto
        .ledger
        .iter()
        .filter(|row| row[words::PRESSED] == json!(true))
        .collect();
    assert_eq!(
        pressed.len(),
        1,
        "the seat's ledger keeps the press: {:?}",
        auto.ledger
    );
    assert_eq!(
        pressed[0][AGREED.canonical],
        json!(true),
        "the walk's mark reaches the row the seat is judged on: {}",
        pressed[0]
    );
    assert_eq!(pressed[0]["mode"], json!(Mode::Auto.key()));

    let shadow = goal_road(Mode::Shadow, false, until);
    let said = result(&shadow);
    assert_eq!(
        said[words::PRESSED],
        json!(0),
        "a person's shadow records: {said}"
    );
    assert_eq!(
        stop_reason(said[words::ROWS].as_array().expect("its rows")),
        Some(SEAT_RECORDING)
    );
    assert!(!clicked(&shadow), "{:?}", shadow.sent);
    assert!(
        shadow
            .ledger
            .iter()
            .all(|row| row.get(AGREED.canonical).is_none()),
        "{:?}",
        shadow.ledger
    );

    let off = goal_road(Mode::Off, false, until);
    assert_eq!(result(&off)[words::PRESSED], json!(0));
    assert!(
        off.asked.is_empty(),
        "a person's off asks nothing: {:?}",
        off.asked
    );
    assert!(
        off.ledger.is_empty() && off.sent.is_empty(),
        "{:?}",
        off.sent
    );
}
