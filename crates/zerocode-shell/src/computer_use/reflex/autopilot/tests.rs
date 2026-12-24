//! The autopilot against a helper, a teacher and a generator of the test's
//! own, on a clock the test moves: no hand moves, no socket opens, and no
//! ledger but the test's own is written.

use std::collections::VecDeque;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;
use std::time::Instant;

use super::super::plan::tests::{Named, Scripted, answer_for, capture, scope};
use super::super::tests::{answer_naming, answer_naming_ahead, open, reading_handshake};
use super::*;
use crate::systemone::Spent;
use crate::systemone::tests::ANSWERING_VERSION;
use zerocode_core::computer_use::REFLEX_SETTLE_MS;
use zerocode_core::jev::reflex_decide::{Branch, Unheld};

/// The epoch milliseconds the test's steady clock starts at.
const WALL: i64 = 1_790_000_000_000;

mod replanning;

/// One run as the fake helper holds it.
struct Held {
    state: &'static str,
    reason: Option<String>,
    plan_hash: String,
    receipts: Vec<Value>,
    acked: u64,
    policy: Value,
    /// The press the helper ended the run on for the person (t-120197).
    confirm: Option<String>,
}

/// A test can advance the clock or deliver Stop inside a helper request.
type DuringCall = Box<dyn FnMut(&mut Helper, &str, &Value)>;

/// A helper as an autopilot meets it — a display, the app's window on it,
/// one capture of it — and every run it was started on.
struct Helper {
    clock: Arc<AtomicU64>,
    during: Option<DuringCall>,
    recolour: bool,
    blank: bool,
    changed: Option<(&'static str, Value)>,
    calls: Vec<(String, Value)>,
    /// When each call came, beside [`Self::calls`].
    called_at: Vec<Instant>,
    runs: Vec<String>,
    held: BTreeMap<String, Held>,
    kernel: bool,
    combined: bool,
    /// What every reading says: a known target, or why none is known; how
    /// old its capture is; which plan the helper says it runs, when not the
    /// one it was started with; and a count that moves when the test says
    /// the run did something.
    unknown: Option<&'static str>,
    age_ns: u64,
    capture_known: bool,
    plan_hash: Option<&'static str>,
    moment: u64,
    scene: Value,
    /// Every window on the screen at every layer, front to back, when the
    /// test lays one out (t-12979); none answers the list as an old helper.
    desk: Vec<Value>,
    /// A gate the helper opens while it answers a reading that names another
    /// plan (t-22110): the teacher's held answer then lands inside the very
    /// pass that reads the new plan, before that pass judges it.
    answers_on_read: Option<mpsc::Sender<()>>,
}

impl Helper {
    fn new() -> Self {
        Self {
            clock: Arc::new(AtomicU64::new(0)),
            during: None,
            calls: Vec::new(),
            recolour: false,
            blank: false,
            changed: None,
            called_at: Vec::new(),
            runs: Vec::new(),
            held: BTreeMap::new(),
            kernel: true,
            combined: true,
            unknown: None,
            age_ns: 3_000_000,
            capture_known: true,
            plan_hash: None,
            moment: 0,
            scene: json!({ "stream": 1, "geometry": 1, "owner": 3, "plan": 1 }),
            desk: Vec::new(),
            answers_on_read: None,
        }
    }

    fn screens() -> Value {
        json!([{
            "index": 0, "id": 42, "scale": 1, "bounds": { "x": 0, "y": 0, "width": 100, "height": 60 }
        }])
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, ComputerUseError> {
        use base64::Engine as _;
        self.calls.push((method.to_string(), params.clone()));
        self.called_at.push(Instant::now());
        if let Some(mut during) = self.during.take() {
            during(self, method, &params);
            self.during = Some(during);
        }
        let run = params["run"].as_str().unwrap_or_default().to_string();
        let mut answer = match method {
            "displays" => json!({ "displays": Self::screens() }),
            "listWindows" => {
                assert_eq!(params["includeProcessStart"], true);
                assert_eq!(params["includeReflexContext"], true);
                let mut result = json!({ "processStart": 100, "windows": [{
                    "id": 7, "x": 10, "y": 10, "width": 80, "height": 40,
                    "app": { "name": "Fixture", "bundleId": "com.example.Fixture", "pid": 9 },
                }] });
                if self.combined {
                    let mut kernel = reading_handshake()["supports"]["desktop"]["reflex"].clone();
                    kernel["kernel"] = json!(self.kernel);
                    result["reflexContext"] = json!({"reflex":kernel,"displays":Self::screens()});
                }
                result
            }
            "screenshotDesktop" => {
                let (mut image, _) = capture();
                if self.blank {
                    image.pixels.fill(0);
                } else if self.recolour {
                    for rgba in image.pixels.chunks_exact_mut(4) {
                        rgba.swap(0, 1);
                    }
                }
                assert_eq!(
                    params,
                    json!({"windowOnly": 7, "windowOwner": 9, "reflexWindow": {
                        "id":7,"pid":9,"started":100,"x":10,"y":10,"width":80,"height":40
                    }})
                );
                let pixels = image
                    .pixels
                    .chunks_exact(100 * 4)
                    .skip(10)
                    .take(40)
                    .flat_map(|row| row[10 * 4..90 * 4].iter().copied())
                    .collect();
                let image = crate::computer_use::screenshot_png::RgbaImage::new(80, 40, pixels)
                    .expect("window");
                let png = image.encode().expect("a png");
                json!({ "windowOnly": 7, "windowProcessStart": 100, "display": { "id": 42 }, "origin": {"x":10, "y":10}, "screenshot": {
                    "data": base64::engine::general_purpose::STANDARD.encode(png),
                    "format": "png", "width": image.width, "height": image.height,
                } })
            }
            "handshake" if self.kernel => reading_handshake(),
            "handshake" => json!({ "supports": { "desktop": { "reflex": { "kernel": false } } } }),
            "reflexStart" => {
                assert_eq!(
                    params["reflexWindow"],
                    json!({
                        "id":7,"pid":9,"started":100,"x":10,"y":10,"width":80,"height":40
                    })
                );
                // Every start of an autopilot, a replacement's too, carries the
                // words a press is held by (t-120197).
                assert_eq!(
                    params["confirmGuard"]["transfer"],
                    json!(zerocode_core::computer_use::ConfirmKind::Transfer.words())
                );
                let id = params["runId"].as_str().expect("a run id").to_string();
                let plan: ReflexPlan =
                    serde_json::from_str(params["plan"].as_str().expect("the plan's wire"))
                        .expect("a plan");
                self.runs.push(id.clone());
                self.held.insert(
                    id.clone(),
                    Held {
                        state: "running",
                        reason: None,
                        plan_hash: plan.plan_hash,
                        receipts: Vec::new(),
                        acked: 0,
                        policy: serde_json::from_str(
                            params["runPolicy"].as_str().expect("the run's policy"),
                        )
                        .expect("a policy"),
                        confirm: None,
                    },
                );
                json!({ "runId": id, "state": "running" })
            }
            "reflexReceipts" => {
                if self.plan_hash.is_some()
                    && let Some(open) = self.answers_on_read.take()
                {
                    let _ = open.send(());
                    std::thread::sleep(Duration::from_millis(50));
                }
                let Some(held) = self.held.get(&run) else {
                    return Ok(json!({ "runId": run, "state": "missing" }));
                };
                let after = params["after"].as_u64().unwrap_or(0).max(held.acked);
                let receipts: Vec<&Value> = held
                    .receipts
                    .iter()
                    .filter(|receipt| receipt["seq"].as_u64() > Some(after))
                    .collect();
                json!({
                    "runId": run, "state": held.state, "reason": held.reason,
                    "planHash": self.plan_hash.map_or(held.plan_hash.clone(), str::to_string),
                    "receiptsIssued": held.receipts.len(), "receipts": receipts,
                    "sightings": [{
                        "detector": "ball", "value": if self.unknown.is_some() { Value::Null } else { json!(1) },
                        "unknown": self.unknown, "track": 5, "ageNs": 2_000_000,
                    }],
                    "outcomes": { "done": self.moment },
                    "scene": self.scene,
                    "lastCapture": self.capture_known.then_some(self.moment), "lastCaptureAgeNs": self.age_ns,
                    "confirm": held.confirm,
                })
            }
            "reflexAck" => {
                if let Some(held) = self.held.get_mut(&run) {
                    held.acked = held.acked.max(params["through"].as_u64().unwrap_or(0));
                }
                json!({})
            }
            "reflexStop" => {
                let Some(held) = self.held.get_mut(&run) else {
                    return Ok(json!({ "runId": run, "state": "missing" }));
                };
                if held.state != "stopped" {
                    held.state = "stopped";
                    held.reason = Some("request".into());
                }
                json!({ "runId": run, "state": "stopped" })
            }
            "listAllWindows" if !self.desk.is_empty() => json!({ "windows": self.desk }),
            "windowAction" => {
                let id = params["windowId"].as_u64().unwrap_or_default();
                let at = self
                    .desk
                    .iter()
                    .position(|window| window["id"] == id)
                    .expect("a window on the desk");
                assert_eq!(params["action"], "focus", "only the front here");
                let window = self.desk.remove(at);
                let under = self
                    .desk
                    .iter()
                    .position(|other| other["layer"].as_i64() <= window["layer"].as_i64())
                    .unwrap_or(self.desk.len());
                self.desk.insert(under, window);
                json!({})
            }
            other => json!({ "unexpected": other }),
        };
        if let Some((path, value)) = &self.changed
            && self
                .calls
                .iter()
                .any(|(name, _)| name == "screenshotDesktop")
            && let Some(field) = answer.pointer_mut(path)
        {
            field.clone_from(value);
        }
        Ok(answer)
    }

    /// The runs a stop was sent for, in order.
    fn stops(&self) -> Vec<String> {
        self.calls
            .iter()
            .filter(|(method, _)| method == "reflexStop")
            .map(|(_, params)| params["run"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    /// The hand pressed `pressed` targets on `run` and went for `missed`
    /// more it lost: a click that landed each, a move that found its target
    /// gone each.
    fn press(&mut self, run: &str, pressed: u64, missed: u64) {
        let held = self.held.get_mut(run).expect("a run");
        for (action, outcome, times) in [("click1", "done", pressed), ("move1", "moved", missed)] {
            for _ in 0..times {
                let seq = held.receipts.len() as u64 + 1;
                held.receipts.push(json!({
                    "seq": seq, "ruleId": "follow", "actionId": action, "outcome": outcome,
                }));
            }
        }
        self.moment += 1;
    }

    /// The helper held or ended the run by itself.
    fn ends(&mut self, run: &str, state: &'static str, reason: &str) {
        let held = self.held.get_mut(run).expect("a run");
        held.state = state;
        held.reason = Some(reason.to_string());
    }

    /// The helper held a press for the person (t-120197): the leaf's receipt
    /// says `confirm`, and the run ended on `confirmation_required`, naming
    /// the press as `<kind>: <label>` as the helper's reading does.
    fn holds_for_the_person(&mut self, run: &str, confirm: &str) {
        let held = self.held.get_mut(run).expect("a run");
        let seq = held.receipts.len() as u64 + 1;
        held.receipts.push(json!({
            "seq": seq, "ruleId": "follow", "actionId": "click1", "outcome": "confirm",
            "reason": confirm, "confirm": confirm,
        }));
        held.state = "stopped";
        held.reason = Some(CONFIRMATION_REQUIRED.to_string());
        held.confirm = Some(confirm.to_string());
        self.moment += 1;
    }
}

/// One scripted answer of the teacher's: what the wire came to, the
/// requests it cost, and — when the test holds it — the gate it waits on.
type Line = (Result<String, String>, u32, Option<mpsc::Receiver<()>>);

/// The teacher, answering in the order questions reach it — `continue` once
/// the script runs out — and counting the questions it heard.
#[derive(Clone, Default)]
struct Teacher {
    script: Arc<Mutex<VecDeque<Line>>>,
    heard: Arc<AtomicUsize>,
}

impl Teacher {
    fn says(&self, word: &str) {
        self.line(Ok(answer_naming(word)), 1, None);
    }

    /// `own` for the reading, and for each branch in `branches` its word
    /// (t-32797).
    fn says_ahead(&self, own: &str, branches: &[(Branch, &str)]) {
        self.line(Ok(answer_naming_ahead(own, branches)), 1, None);
    }

    fn fails(&self, token: &str, attempts: u32) {
        self.line(Err(token.to_string()), attempts, None);
    }

    /// `word`, held until the gate handed back is opened.
    fn holds(&self, word: &str) -> mpsc::Sender<()> {
        self.gated(answer_naming(word))
    }

    /// [`Self::says_ahead`]'s answer, held until the gate handed back is
    /// opened.
    fn holds_ahead(&self, own: &str, branches: &[(Branch, &str)]) -> mpsc::Sender<()> {
        self.gated(answer_naming_ahead(own, branches))
    }

    fn gated(&self, body: String) -> mpsc::Sender<()> {
        let (open, gate) = mpsc::channel();
        self.line(Ok(body), 1, Some(gate));
        open
    }

    fn line(
        &self,
        answer: Result<String, String>,
        attempts: u32,
        gate: Option<mpsc::Receiver<()>>,
    ) {
        self.script
            .lock()
            .expect("the script")
            .push_back((answer, attempts, gate));
    }

    fn asker(&self) -> Asker {
        let teacher = self.clone();
        Arc::new(move |_state: Value| {
            teacher.heard.fetch_add(1, Ordering::SeqCst);
            let line = teacher.script.lock().expect("the script").pop_front();
            let (answer, attempts, gate) =
                line.unwrap_or_else(|| (Ok(answer_naming(CONTINUE)), 1, None));
            if let Some(gate) = gate {
                let _ = gate.recv();
            }
            let answered = answer.is_ok();
            (
                reflex_decide::Wired {
                    answer,
                    attempts,
                    request_bytes: if attempts > 0 { 400 } else { 0 },
                    rtt_ms: 150,
                },
                Spent {
                    decision_rubric: None,
                    requests: attempts,
                    redacted_lines: 0,
                    model: answered.then(|| ANSWERING_VERSION.to_string()),
                    version: None,
                    ..Spent::default()
                },
            )
        })
    }
}

/// A sink that keeps every receipt.
#[derive(Default)]
struct Kept(Vec<u8>);

impl ReceiptSink for Kept {
    fn keep(&mut self, durable: u64, lines: &[u8]) -> std::io::Result<u64> {
        self.0
            .truncate(usize::try_from(durable).unwrap_or(usize::MAX));
        self.0.extend_from_slice(lines);
        Ok(self.0.len() as u64)
    }
}

/// A generator nobody set up.
struct Unset;

impl Generator for Unset {
    fn unready(&self) -> Option<String> {
        Some(crate::computer_use::errand::value::NO_KEY.to_string())
    }

    fn model(&self) -> Option<String> {
        None
    }

    fn ask(
        &mut self,
        _system: &str,
        _user: &str,
        _left: Duration,
    ) -> Result<crate::computer_use::errand::value::Said, String> {
        panic!("a generator nobody set up is never asked")
    }
}

/// The world the test stands in for.
struct Fake {
    helper: Helper,
    teacher: Teacher,
    ask: Asker,
    /// The seat's word and whether it applies.
    standing: (JevMode, bool),
    mode_reads: usize,
    generator: Scripted,
    decisions: Vec<Value>,
    plans: Vec<Value>,
    now: u64,
    stopped: Option<String>,
    enabled: bool,
}

impl Fake {
    /// A world whose seat stands at `standing` and whose generator writes
    /// `plans`, one per request.
    fn new(standing: (JevMode, bool), plans: Vec<Result<String, String>>) -> Self {
        let teacher = Teacher::default();
        Self {
            helper: Helper::new(),
            ask: teacher.asker(),
            teacher,
            standing,
            mode_reads: 0,
            generator: Scripted {
                answers: plans.into(),
                asked: Vec::new(),
            },
            decisions: Vec::new(),
            plans: Vec::new(),
            now: 10_000,
            stopped: None,
            enabled: true,
        }
    }

    fn with<R>(
        &mut self,
        generator: Option<&mut dyn Generator>,
        act: impl FnOnce(&mut World<'_>) -> R,
    ) -> R {
        let Self {
            helper,
            ask,
            standing,
            mode_reads,
            generator: scripted,
            decisions,
            plans,
            now,
            stopped,
            enabled,
            ..
        } = self;
        let (mode, applies) = *standing;
        let clock = Arc::clone(&helper.clock);
        clock.store(*now, Ordering::SeqCst);
        let mut call = |method: &str, params: Value| helper.call(method, params);
        let mut read_mode = || {
            *mode_reads += 1;
            mode
        };
        let mut read_standing = move || (mode, applies);
        let mut read_enabled = || *enabled;
        let read_stopped = || stopped.clone();
        let mut record = |rows: Vec<Value>| decisions.extend(rows);
        let mut write = |rows: Vec<Value>| plans.extend(rows);
        let mut keeper = |_run: &str| {
            (
                None,
                Box::new(Kept::default()) as Box<dyn ReceiptSink + Send>,
            )
        };
        let generator: &mut dyn Generator = match generator {
            Some(generator) => generator,
            None => scripted,
        };
        let mut unasked = crate::computer_use::cover::Unasked;
        let mut pause = |_wait: Duration| {};
        let mut person = |_line: &crate::computer_use::cover::Said| {
            crate::computer_use::confirm::Decision::Refused
        };
        let mut world = World {
            call: &mut call,
            ask: &*ask,
            mode: &mut read_mode,
            standing: &mut read_standing,
            generator,
            enabled: &mut read_enabled,
            decisions: &mut record,
            plans: &mut write,
            keeper: &mut keeper,
            now_ms: *now,
            wall_ms: WALL + i64::try_from(*now).unwrap_or(0),
            stopped: &read_stopped,
            cover: &mut unasked,
            pause: &mut pause,
            person: &mut person,
        };
        let result = act(&mut world);
        *now = clock.load(Ordering::SeqCst);
        result
    }

    fn start(&mut self, asked: Asked) -> Result<(Autopilot, Value), ComputerUseError> {
        self.start_with(asked, None)
    }

    fn start_with(
        &mut self,
        asked: Asked,
        generator: Option<&mut dyn Generator>,
    ) -> Result<(Autopilot, Value), ComputerUseError> {
        let clock = Arc::clone(&self.helper.clock);
        self.with(generator, |world| {
            Autopilot::start_with_clock(asked, open(), None, world, move || {
                clock.load(Ordering::SeqCst)
            })
        })
    }

    fn tick(&mut self, autopilot: &mut Autopilot) -> bool {
        self.with(None, |world| autopilot.tick(world))
    }

    /// One settle between collects, the clock moved on by one settle.
    fn settle(&mut self, autopilot: &mut Autopilot) {
        self.now += REFLEX_SETTLE_MS;
        self.with(None, |world| autopilot.settle(world));
    }

    /// The rows every settled question left, in order.
    fn asked_rows(&self) -> Vec<&Value> {
        self.decisions
            .iter()
            .filter(|row| {
                row["road"] == json!(reflex_decide::ROAD_JEV) || row["road"] == json!(ROAD_DOOR)
            })
            .collect()
    }

    /// Settle between collects, the clock standing, until `wanted` questions
    /// settled: an answer comes back before the next reading, as it does
    /// when the wire answers inside a collect (t-32797).
    fn settle_until_rows(&mut self, autopilot: &mut Autopilot, wanted: usize) {
        for _ in 0..400 {
            if self.asked_rows().len() >= wanted {
                return;
            }
            self.with(None, |world| autopilot.settle(world));
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("question {wanted} did not settle between collects");
    }

    /// The rows of decisions an answer held for their reading decided.
    fn held_rows(&self) -> Vec<Value> {
        self.decisions
            .iter()
            .filter(|row| row["road"] == json!(ROAD_AHEAD))
            .cloned()
            .collect()
    }

    /// Collect, the clock standing, until one more question settled.
    fn until_settled(&mut self, autopilot: &mut Autopilot) {
        self.until_rows(autopilot, self.asked_rows().len() + 1);
    }

    /// A preceding explicit tick may already have settled this question.
    fn until_rows(&mut self, autopilot: &mut Autopilot, wanted: usize) {
        for _ in 0..400 {
            if self.asked_rows().len() >= wanted {
                return;
            }
            self.tick(autopilot);
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("question {wanted} did not settle");
    }

    /// Collect until the autopilot is done, a second a collect.
    fn until_done(&mut self, autopilot: &mut Autopilot) {
        for _ in 0..400 {
            if self.tick(autopilot) {
                return;
            }
            self.now += REFLEX_COLLECT_MS;
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("the autopilot never finished");
    }

    /// The label rows written for the decisions, in order.
    fn labels(&self) -> Vec<&Value> {
        self.decisions
            .iter()
            .filter(|row| row.get(LABEL.canonical).is_some())
            .collect()
    }
}

/// What a test's person asks: press the red dots in the fixture for a
/// minute, the decision forced when `forced` says so.
fn asked(forced: Option<JevMode>) -> Asked {
    Asked {
        goal: "press the red dots, never the blue".into(),
        app: "Fixture".into(),
        display: 0,
        seconds: 60,
        renew: true,
        forced,
    }
}

fn good() -> Result<String, String> {
    Ok(answer_for(&scope()).to_string())
}

#[test]
fn the_combined_read_checks_the_target_twice_and_keeps_old_helpers_usable() {
    for combined in [true, false] {
        let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
        fake.helper.combined = combined;
        let (mut pilot, _) = fake.start(asked(None)).expect("usable helper");
        let methods = fake
            .helper
            .calls
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>();
        if combined {
            assert_eq!(
                methods,
                [
                    "listWindows",
                    "screenshotDesktop",
                    "listWindows",
                    "reflexStart"
                ]
            );
        } else {
            assert_eq!(
                methods,
                [
                    "listWindows",
                    "displays",
                    "screenshotDesktop",
                    "listWindows",
                    "displays",
                    "handshake",
                    "reflexStart"
                ]
            );
        }
        assert_eq!(fake.generator.asked.len(), 1);
        fake.stopped = Some("request".into());
        fake.tick(&mut pilot);
    }
}

#[test]
fn a_changed_or_partial_contract_never_starts_on_a_second_lookup() {
    for (path, replacement) in [
        ("/reflexContext", Value::Null),
        ("/reflexContext/reflex/kernel", json!(false)),
        ("/reflexContext/reflex/planVersion", Value::Null),
        ("/reflexContext/reflex/runPolicy", Value::Null),
    ] {
        let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
        fake.helper.changed = Some((path, replacement));
        let error = fake.start(asked(None)).err().expect("incompatible helper");
        assert_eq!(error.code, error_code::UNSUPPORTED_CAPABILITY, "{path}");
        assert_eq!(fake.generator.asked.len(), 1);
        assert!(
            !fake
                .helper
                .calls
                .iter()
                .any(|(name, _)| name == "handshake")
        );
        assert!(fake.helper.runs.is_empty());
    }
}

#[test]
fn an_invalid_wall_or_an_ended_request_does_not_capture_or_ask() {
    for seconds in [0, u64::MAX] {
        let mut fake = Fake::new((JevMode::Auto, true), vec![]);
        let mut request = asked(None);
        request.seconds = seconds;
        assert!(fake.start(request).is_err());
        assert!(fake.helper.calls.is_empty());
        assert!(fake.generator.asked.is_empty());
    }
    for (ms, alive) in [(0, true), (5_000, false)] {
        let _scope = crate::computer_use::enter_request_scope(Instant::now(), ms, move || alive);
        let mut fake = Fake::new((JevMode::Auto, true), vec![]);
        let error = fake.start(asked(None)).err().expect("request ended");
        assert_eq!(error.code, error_code::ACTION_TIMEOUT);
        assert!(fake.helper.calls.is_empty());
        assert!(fake.generator.asked.is_empty());
    }
}

#[test]
fn disconnect_during_capture_never_sends_a_prompt() {
    let alive = Arc::new(AtomicBool::new(true));
    let status = Arc::clone(&alive);
    let _scope = crate::computer_use::enter_request_scope(Instant::now(), 5_000, move || {
        status.load(Ordering::SeqCst)
    });
    let mut fake = Fake::new((JevMode::Auto, true), vec![]);
    fake.helper.during = Some(Box::new(move |_, method, _| {
        if method == "screenshotDesktop" {
            alive.store(false, Ordering::SeqCst);
        }
    }));
    let error = fake.start(asked(None)).err().expect("caller left");
    assert_eq!(error.code, error_code::ACTION_TIMEOUT);
    assert!(fake.generator.asked.is_empty() && fake.helper.runs.is_empty());
}

#[test]
fn a_plan_never_starts_on_another_window_or_a_moved_capture() {
    for (field, replacement, asked_model) in [
        ("/windowOnly", json!(8), false),
        ("/windowProcessStart", json!(101), false),
        ("/windowProcessStart", Value::Null, false),
        ("/origin/x", json!(24), false),
        ("/display/id", json!(99), false),
        ("/windows/0/id", json!(22), true),
        ("/windows/0/app/pid", json!(11), true),
        ("/processStart", json!(101), true),
        ("/windows/0/x", json!(21), true),
        ("/windows/0/width", json!(79), true),
        ("/reflexContext/displays/0/id", json!(12), true),
    ] {
        let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
        fake.helper.changed = Some((field, replacement));
        let refusal = fake.start(asked(None)).err().expect("a different view");
        assert_eq!(refusal.code, error_code::WINDOW_STALE, "{field}");
        assert_eq!(!fake.generator.asked.is_empty(), asked_model, "{field}");
        assert!(fake.helper.runs.is_empty(), "{field}");
    }
}

#[test]
fn the_selected_window_can_move_down_the_list_without_losing_its_identity() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
    fake.helper.changed = Some((
        "/windows",
        json!([
            {"id":9,"x":0,"y":0,"width":95,"height":55,"app":{"name":"Fixture","pid":9}},
            {"id":7,"x":10,"y":10,"width":80,"height":40,"app":{"name":"Fixture","bundleId":"com.example.Fixture","pid":9}}
        ]),
    ));
    let (mut pilot, _) = fake
        .start(asked(None))
        .expect("the original is still there");
    assert_eq!(pilot.observed.view.id, 7);
    fake.stopped = Some("request".into());
    fake.tick(&mut pilot);
}

#[test]
fn a_blank_transition_waits_for_one_fresh_window_read_and_honours_a_stop() {
    for stop in [false, true] {
        let mut fake = Fake::new((JevMode::Auto, true), vec![good(), good()]);
        fake.teacher.says(REPLAN);
        let (mut pilot, _) = fake.start(asked(None)).expect("a first plan");
        fake.helper.blank = true;
        fake.until_settled(&mut pilot);
        assert_eq!(pilot.rendered()["waitingForScreen"], true);
        assert!(fake.helper.stops().is_empty());
        assert_eq!(fake.generator.asked.len(), 1);
        let calls = fake.helper.calls.len();
        fake.settle(&mut pilot);
        assert_eq!(
            fake.helper.calls.len(),
            calls,
            "no screen reads on an idle poll"
        );
        fake.helper.blank = false;
        fake.helper.recolour = true;
        if stop {
            fake.stopped = Some("request".into());
        }
        fake.tick(&mut pilot);
        assert_eq!(fake.generator.asked.len(), if stop { 1 } else { 2 });
        assert_eq!(fake.helper.runs.len(), if stop { 1 } else { 2 });
        assert_eq!(fake.helper.stops().len(), 1);
        assert_eq!(pilot.rendered()["waitingForScreen"], false);
        if !stop {
            let next: Value =
                serde_json::from_str(&fake.generator.asked[1].1).expect("the request");
            assert_eq!(next["palette"]["classes"][0]["g"], 255);
        }
    }
}

#[test]
fn an_idle_settle_does_not_read_settings_or_capture() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
    let (mut pilot, _) = fake.start(asked(None)).expect("started");
    let before = fake.helper.calls.len();
    let reads = fake.mode_reads;
    fake.settle(&mut pilot);
    assert_eq!(fake.mode_reads, reads);
    assert_eq!(fake.helper.calls.len(), before);
}

/// A pause carried out stops the run, says why, and writes no new plan while
/// the run's detectors still found something: its row says it was carried
/// out, on the grounds it was asked on — the run, its epoch and its plan —
/// and the status counts it on its road. Its label cannot read a stopped
/// hand's screen and says so.
#[test]
fn a_pause_carried_out_stops_the_run_and_says_why() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
    fake.teacher.says(PAUSE);
    let (mut autopilot, answer) = fake.start(asked(None)).expect("started");
    let run = answer["runId"].as_str().expect("a run").to_string();
    assert_eq!(answer["epoch"], json!(1));
    assert_eq!(answer["plan"]["requests"], json!(1));
    let read_ms = answer["plan"]["readMs"]
        .as_u64()
        .expect("local screen preparation");
    let ready_ms = answer["plan"]["readyMs"]
        .as_u64()
        .expect("time to admission");
    assert!(read_ms <= ready_ms);
    fake.until_settled(&mut autopilot);
    let row = fake.asked_rows()[0].clone();
    assert_eq!(row["chosen"], json!(PAUSE));
    assert_eq!(row["applied"], json!(true));
    assert!(row.get("why").is_none());
    assert_eq!(row["mode"], json!("auto"));
    assert_eq!(row["provenance"]["epoch"], json!(1));
    assert_eq!(row["provenance"]["planHash"], answer["planHash"]);
    assert_eq!(row["provenance"]["forced"], json!(false));
    assert_eq!(fake.helper.stops(), std::slice::from_ref(&run));
    assert_eq!(
        autopilot.ended().map(|ended| ended["reason"].clone()),
        Some(json!(PAUSED))
    );
    assert_eq!(fake.helper.runs.len(), 1, "no new plan");
    assert_eq!(fake.generator.asked.len(), 1);
    fake.until_done(&mut autopilot);
    let label = fake.labels()[0].clone();
    assert_eq!(label["label"], json!(format!("{run}:1")));
    assert_eq!(label["requestAt"], row["at"]);
    assert_eq!(label["notCompared"], json!(reflex_decide::HAND_STOPPED));
    let status = report(&run).expect("the autopilot's account");
    assert_eq!(status["applied"][PAUSE], json!(1));
    assert_eq!(
        status["roads"],
        json!({ "memo": 0, "surrogate": 0, "jev": 1, "ahead": 0 })
    );
    assert_eq!(status["ended"]["reason"], json!(PAUSED));
    assert_eq!(status["plans"][0]["source"], json!(plan::SOURCE_MODEL));
    assert_eq!(fake.helper.stops(), [run], "one stop");
}

/// A pause carried out after the run found nothing for the collects the
/// table names hands it to a new plan: the old one stopped, the generator
/// asked again with the plan it replaces and how its actions ended, a new
/// run on the next epoch.
#[test]
fn a_pause_after_collects_that_found_nothing_writes_a_new_plan() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good(), good()]);
    fake.helper.unknown = Some("occluded");
    let open = fake.teacher.holds(PAUSE);
    let (mut autopilot, answer) = fake.start(asked(None)).expect("started");
    fake.helper.recolour = true;
    let first = answer["runId"].as_str().expect("a run").to_string();
    for _ in 0..REFLEX_REPLAN_AFTER_UNKNOWN_PASSES {
        fake.tick(&mut autopilot);
    }
    open.send(()).expect("the gate");
    fake.until_settled(&mut autopilot);
    assert_eq!(fake.helper.stops(), std::slice::from_ref(&first));
    assert_eq!(autopilot.ended(), None, "a new plan, not the end");
    assert_eq!(fake.helper.runs.len(), 2);
    let second = fake.helper.runs[1].clone();
    let (_, asked_again) = &fake.generator.asked[1];
    let asked_again: Value = serde_json::from_str(asked_again).expect("json");
    assert_eq!(asked_again["previous"]["plan"]["scope"], json!(scope()));
    assert!(asked_again["previous"]["outcomes"].is_object());
    assert_eq!(asked_again["palette"]["classes"][0]["g"], json!(255));
    assert_eq!(asked_again["previous"]["unknown"]["occluded"], json!(1));
    let status = report(&second).expect("the account");
    assert_eq!(status["current"]["epoch"], json!(2));
    assert_eq!(status["plans"].as_array().map(Vec::len), Some(2));
    assert_eq!(report(&first), Some(status), "one account for every run");
}

/// A re-plan carried out stops the run and runs the next plan in the same
/// scope, for what is left of the wall; the new run's questions carry the
/// next epoch; and the re-plan is graded across its two runs — the old
/// plan's last seconds against the new plan's first.
#[test]
fn a_replan_carried_out_runs_the_next_plan_and_is_graded_across_both_runs() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good(), good()]);
    fake.teacher.says(REPLAN);
    let (mut autopilot, answer) = fake.start(asked(None)).expect("started");
    let first = answer["runId"].as_str().expect("a run").to_string();
    fake.helper.press(&first, 1, 3);
    fake.now += 20_000;
    fake.until_settled(&mut autopilot);
    assert_eq!(fake.helper.stops(), std::slice::from_ref(&first));
    assert_eq!(fake.helper.runs.len(), 2);
    let second = fake.helper.runs[1].clone();
    let policy = &fake.helper.held[&second].policy;
    let run_ns = policy["run_ns"].as_u64().expect("a wall");
    assert!(
        (39_000_000_000..=40_000_000_000).contains(&run_ns),
        "what is left of the wall: {run_ns}"
    );
    assert_eq!(fake.asked_rows()[0]["applied"], json!(true));
    // The new run asks under its own epoch. (The first run, read quiet once
    // after its presses, asked one more question before it was stopped — the
    // hand going quiet is a reading that changed, t-22110 — which settles
    // late, about a run no longer the hand's, and is not carried out.)
    fake.helper.press(&second, 3, 1);
    fake.now += REFLEX_COLLECT_MS;
    for _ in 0..400 {
        if fake
            .asked_rows()
            .iter()
            .any(|row| row["run"] == json!(second))
        {
            break;
        }
        fake.tick(&mut autopilot);
        std::thread::sleep(Duration::from_millis(5));
    }
    let asked_new = fake
        .asked_rows()
        .into_iter()
        .rev()
        .find(|row| row["run"] == json!(second))
        .cloned()
        .expect("the new run's question");
    assert_eq!(asked_new["provenance"]["epoch"], json!(2));
    for late in fake
        .asked_rows()
        .iter()
        .filter(|row| row["run"] == json!(first) && row["decision"] != json!(1))
    {
        assert_eq!(late["applied"], json!(false), "{late}");
    }
    fake.now += REFLEX_REPLAN_COMPARE_MS;
    fake.tick(&mut autopilot);
    let label = fake
        .labels()
        .into_iter()
        .find(|label| label["label"] == json!(format!("{first}:1")))
        .cloned()
        .expect("the re-plan's label");
    assert_eq!(label["agreed"], json!(true), "{label}");
    assert_eq!(label["baselineAgreed"], json!(false));
    assert_eq!(
        label["share"]["before"],
        json!({ "kind": "screen", "pressed": 1, "missed": 3 })
    );
    assert_eq!(
        label["share"]["after"],
        json!({ "kind": "screen", "pressed": 3, "missed": 1 })
    );
    let status = report(&second).expect("the account");
    assert_eq!(status["applied"][REPLAN], json!(1));
    assert_eq!(status["current"]["run"], json!(second));
}

/// A re-plan written for another app is asked again once with the scope's
/// own sentence, and a second one stops the autopilot — a plan is never
/// where the permission to act somewhere else comes from — not as
/// `escalated`, and its row says why.
#[test]
fn a_replan_for_another_scope_is_asked_again_once_then_stops() {
    let other = Scope {
        target: "com.example.Other".into(),
        ..scope()
    };
    let mut fake = Fake::new(
        (JevMode::Auto, true),
        vec![
            good(),
            Ok(answer_for(&other).to_string()),
            Ok(answer_for(&other).to_string()),
        ],
    );
    fake.teacher.says(REPLAN);
    let (mut autopilot, _) = fake.start(asked(None)).expect("started");
    fake.until_settled(&mut autopilot);
    assert_eq!(fake.generator.asked.len(), 3);
    let (_, second_ask) = &fake.generator.asked[2];
    assert!(
        second_ask.contains("com.example.Other"),
        "the scope's sentence"
    );
    assert_eq!(fake.helper.runs.len(), 1, "no plan for another app ran");
    assert_eq!(
        autopilot.ended().map(|ended| ended["reason"].clone()),
        Some(json!(plan::SCOPE_REFUSED))
    );
    // The plan's own row says why; the stopped run's plan label follows it.
    assert_eq!(
        fake.plans
            .iter()
            .rev()
            .find_map(|row| row.get("outcome").cloned()),
        Some(json!(plan::SCOPE_REFUSED))
    );
}

/// Under `shadow`, and with the decision off, nothing the teacher says
/// reaches the hand: the rows say `applied: false` and why — and whether the
/// answer would have been fit to carry out — and the helper hears no stop
/// and no second start. Off asks nothing.
#[test]
fn shadow_and_off_change_no_input() {
    let mut fake = Fake::new((JevMode::Shadow, false), vec![good()]);
    for word in [PAUSE, REPLAN] {
        fake.teacher.says(word);
    }
    let (mut autopilot, _) = fake.start(asked(None)).expect("started");
    fake.until_settled(&mut autopilot);
    fake.helper.moment += 1;
    fake.until_settled(&mut autopilot);
    for row in fake.asked_rows() {
        assert_eq!(row["applied"], json!(false));
        assert_eq!(row["why"], json!(Why::NotAuto.word()));
        assert_eq!(row["mode"], json!("shadow"));
    }
    assert!(fake.helper.stops().is_empty());
    assert_eq!(fake.helper.runs.len(), 1);
    assert_eq!(autopilot.ended(), None);
    // Off: nothing is asked at all.
    let mut off = Fake::new((JevMode::Shadow, false), vec![good()]);
    let (mut autopilot, _) = off.start(asked(Some(JevMode::Off))).expect("started");
    for _ in 0..5 {
        off.helper.moment += 1;
        off.tick(&mut autopilot);
    }
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(off.teacher.heard.load(Ordering::SeqCst), 0);
    assert!(off.helper.stops().is_empty());
}

/// An answer about a reading older than the table allows, or about another
/// plan than the one the helper runs, is never carried out — and says which;
/// nor is an answer about a run that has ended by the time it lands.
#[test]
fn a_stale_or_mismatched_or_late_answer_is_never_carried_out() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
    fake.helper.age_ns = 2_500_000_000;
    fake.teacher.says(PAUSE);
    let (mut autopilot, _) = fake.start(asked(None)).expect("started");
    fake.until_rows(&mut autopilot, 1);
    assert_eq!(fake.asked_rows()[0]["why"], json!(Why::Stale.word()));
    fake.helper.age_ns = 3_000_000;
    fake.helper.plan_hash = Some("another");
    fake.helper.moment += 1;
    fake.teacher.says(PAUSE);
    fake.tick(&mut autopilot);
    fake.until_rows(&mut autopilot, 2);
    assert_eq!(fake.asked_rows()[1]["why"], json!(Why::PlanMismatch.word()));
    assert!(fake.helper.stops().is_empty(), "neither stopped the run");
    // A question in flight when a person stops the autopilot lands on a run
    // that is no longer the hand's.
    fake.helper.plan_hash = None;
    fake.helper.moment += 1;
    let open = fake.teacher.holds(REPLAN);
    fake.tick(&mut autopilot);
    fake.tick(&mut autopilot);
    let run = fake.helper.runs[0].clone();
    assert_eq!(stop_owner(&run), Some(Some(run.clone())));
    fake.tick(&mut autopilot);
    open.send(()).expect("the gate");
    fake.until_rows(&mut autopilot, 3);
    assert_eq!(fake.asked_rows().len(), 3);
    let late = fake.asked_rows().last().copied().cloned().expect("a row");
    assert_eq!(late["why"], json!(Why::EpochMismatch.word()));
    assert_eq!(late["applied"], json!(false));
    assert_eq!(
        fake.helper.runs.len(),
        1,
        "nothing re-planned after the stop"
    );
    assert_eq!(
        autopilot.ended().map(|ended| ended["reason"].clone()),
        Some(json!(STOPPED))
    );
    let status = report(&run).expect("the account");
    assert_eq!(status["invalid"]["stale"], json!(1));
    assert_eq!(status["invalid"]["plan_mismatch"], json!(1));
    assert_eq!(status["invalid"]["epoch_mismatch"], json!(1));
}

/// Three questions running that come back unanswered or unfit to carry out,
/// while the decision is carried out, end the run `escalated`. A door that
/// refused and a wire that failed are the person's settings and the network,
/// counted apart and never escalated; and nothing escalates under `shadow`.
#[test]
fn three_unusable_answers_escalate_and_a_door_or_a_wire_never_does() {
    let mut fake = Fake::new((JevMode::Shadow, false), vec![good()]);
    let (mut autopilot, answer) = fake.start(asked(Some(JevMode::Auto))).expect("started");
    let run = answer["runId"].as_str().expect("a run").to_string();
    for _ in 0..4 {
        fake.teacher.fails("not_consented", 0);
        fake.helper.moment += 1;
        fake.until_settled(&mut autopilot);
    }
    for _ in 0..4 {
        fake.teacher.fails("http_503", 1);
        fake.helper.moment += 1;
        fake.until_settled(&mut autopilot);
    }
    assert_eq!(autopilot.ended(), None);
    let status = report(&run).expect("the account");
    assert_eq!(status["door"], json!({ "not_consented": 4 }));
    assert_eq!(status["wire"], json!({ "http_503": 4 }));
    for _ in 0..REFLEX_ESCALATE_AFTER {
        fake.teacher.fails(systemone::TIMEOUT, 1);
        fake.helper.moment += 1;
        fake.until_settled(&mut autopilot);
    }
    assert_eq!(
        autopilot.ended().map(|ended| ended["reason"].clone()),
        Some(json!(ESCALATED))
    );
    assert_eq!(fake.helper.stops(), std::slice::from_ref(&run));
    assert_eq!(report(&run).expect("the account")["unanswered"], json!(3));
    // The same three under a forced `shadow`: recorded, never escalated.
    let mut shadow = Fake::new((JevMode::Auto, true), vec![good()]);
    let (mut autopilot, _) = shadow.start(asked(Some(JevMode::Shadow))).expect("started");
    for _ in 0..=REFLEX_ESCALATE_AFTER {
        shadow.teacher.fails(systemone::TIMEOUT, 1);
        shadow.helper.moment += 1;
        shadow.until_settled(&mut autopilot);
    }
    assert_eq!(autopilot.ended(), None);
    assert!(shadow.helper.stops().is_empty());
}

/// A person's input — the helper holds the run — the operator's stop and a
/// `reflex-stop` each end the autopilot with their own reason, and nothing
/// re-plans after any of them, whatever the teacher said.
#[test]
fn a_persons_hand_or_a_stop_ends_it_and_nothing_replans() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good(), good()]);
    let (mut autopilot, answer) = fake.start(asked(None)).expect("started");
    let run = answer["runId"].as_str().expect("a run").to_string();
    fake.helper.ends(&run, "paused", "external_input");
    fake.teacher.says(REPLAN);
    fake.tick(&mut autopilot);
    assert_eq!(
        autopilot.ended().map(|ended| ended["reason"].clone()),
        Some(json!("external_input"))
    );
    assert_eq!(fake.helper.stops(), [run], "a held run is stopped");
    assert_eq!(fake.helper.runs.len(), 1);
    let mut stopped = Fake::new((JevMode::Auto, true), vec![good(), good()]);
    let (mut autopilot, _) = stopped.start(asked(None)).expect("started");
    stopped.stopped = Some("hotkey".into());
    stopped.tick(&mut autopilot);
    assert_eq!(
        autopilot.ended().map(|ended| ended["reason"].clone()),
        Some(json!("hotkey"))
    );
    assert_eq!(stopped.helper.runs.len(), 1);
}

/// A press the helper held for the person (t-120197) ends the autopilot on
/// the helper's own word, and nothing re-plans after it whatever the teacher
/// said — the same plan would reach the same press. The account names the
/// press as the helper said it and tells the person's part in one sentence.
#[test]
fn a_press_held_for_the_person_ends_it_and_nothing_replans() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good(), good()]);
    let (mut autopilot, answer) = fake.start(asked(None)).expect("started");
    let run = answer["runId"].as_str().expect("a run").to_string();
    let plans_asked = fake.generator.asked.len();
    fake.helper
        .holds_for_the_person(&run, "payment: Place order");
    fake.teacher.says(REPLAN);
    for _ in 0..3 {
        fake.now += REFLEX_COLLECT_MS;
        fake.tick(&mut autopilot);
    }
    let ended = autopilot.ended().cloned().expect("the autopilot ended");
    assert_eq!(ended["reason"], json!(CONFIRMATION_REQUIRED));
    assert_eq!(ended["confirm"], json!("payment: Place order"));
    let said = ended["said"].as_str().expect("what a person is told");
    for owed in [
        "'Place order', a payment control",
        "confirmed by a person only",
        "tell the person",
        "do not start the same reflex again",
    ] {
        assert!(said.contains(owed), "`{owed}` is not in: {said}");
    }
    assert_eq!(fake.helper.runs.len(), 1, "no run started after it");
    assert_eq!(
        fake.generator.asked.len(),
        plans_asked,
        "no plan asked after it"
    );
    assert_eq!(
        report(&run).expect("the account")["ended"],
        ended,
        "the status carries the same end"
    );
}

/// No generator set up, no autopilot: the refusal names the word and the
/// road a person's own plan takes, and nothing — the helper, the screen, a
/// generator — was asked. A door that is closed refuses before anything is
/// asked either.
#[test]
fn no_generator_or_a_closed_door_starts_nothing() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
    let mut unset = Unset;
    let refused = fake
        .with(Some(&mut unset), |world| {
            Autopilot::start(asked(None), open(), None, world)
        })
        .err()
        .expect("refused");
    assert_eq!(refused.code, error_code::UNSUPPORTED_CAPABILITY);
    assert!(
        refused.message.starts_with(plan::NO_GENERATOR),
        "{}",
        refused.message
    );
    assert!(refused.message.contains("reflex-start"));
    assert!(fake.helper.calls.is_empty());
    let closed = DoorFacts {
        enabled: false,
        ..open()
    };
    let refused = fake
        .with(None, |world| {
            Autopilot::start(asked(None), closed, None, world)
        })
        .err()
        .expect("refused");
    assert_eq!(refused.code, error_code::UNSUPPORTED_CAPABILITY);
    assert!(fake.helper.calls.is_empty() && fake.generator.asked.is_empty());
}

/// A reflex autopilot starts on a plan the person's real login wrote, on this
/// machine, with no API key (t-10372 §6 (a)): the plan's row says which road
/// wrote it and what it cost, and the helper was handed a run. Printed.
#[test]
#[ignore = "spends the person's own login on one plan; evidence for the report"]
fn an_autopilot_on_this_machine_starts_on_the_plan_its_login_wrote() {
    use crate::computer_use::errand::value::LiveWriter;
    use crate::computer_use::errand::value::tests::probe_setup;
    use zerocode_core::type_value::GeneratorRoad;

    let road = std::env::var("ZEROCODE_PROBE_ROAD")
        .ok()
        .and_then(|word| serde_json::from_value(json!(word)).ok())
        .unwrap_or(GeneratorRoad::Auto);
    let mut writer = LiveWriter::window(probe_setup(road));
    let mut fake = Fake::new((JevMode::Off, false), Vec::new());
    let started = fake.with(Some(&mut writer), |world| {
        Autopilot::start(asked(None), open(), None, world)
    });
    println!(
        "{}",
        json!({
            "started": started.as_ref().map(|(_, answer)| answer.clone()).map_err(|error| json!({ "code": error.code, "message": error.message })),
            "plans": fake.plans,
            "runs": fake.helper.runs.len(),
        })
    );
    assert!(started.is_ok(), "the autopilot did not start");
    assert_eq!(fake.helper.runs.len(), 1, "the helper was handed no run");
}

/// Every plan passes the helper's handshake before a start: a helper that
/// does not read the contract is never sent one, and the plan's row says
/// what became of it.
#[test]
fn every_plan_passes_the_door_and_the_handshake() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
    fake.helper.kernel = false;
    let refused = fake.start(asked(None)).err().expect("refused");
    assert_eq!(refused.code, error_code::UNSUPPORTED_CAPABILITY);
    assert!(fake.helper.runs.is_empty());
    assert!(fake.generator.asked.is_empty());
    assert!(
        fake.helper
            .calls
            .iter()
            .all(|(name, _)| name == "listWindows")
    );
    assert_eq!(fake.plans[0]["requests"], 0);
    assert_eq!(fake.plans[0]["bytesOut"], 0);
    assert!(fake.plans[0]["palette"].is_null());
    assert_eq!(
        fake.plans.last().map(|row| row["outcome"].clone()),
        Some(json!(error_code::UNSUPPORTED_CAPABILITY))
    );
    // A plan that never passed the contract starts nothing, after the retries.
    let mut refusing = Fake::new(
        (JevMode::Auto, true),
        vec![Ok("no".into()), Ok("no".into()), Ok("no".into())],
    );
    let refused = refusing.start(asked(None)).err().expect("refused");
    assert_eq!(refused.code, plan::PLAN_REFUSED);
    assert!(refusing.helper.runs.is_empty());
    assert_eq!(refusing.plans[0]["requests"], json!(3));
}

/// Every answer is graded on what the hand did in the window after it, the
/// label naming its request by run, decision and time; a written plan is
/// graded on its run's first seconds in the plan ledger; a forced decision's
/// rows say so and take the same road; and the status's roads add up to the
/// decisions carried out.
#[test]
fn labels_grade_every_answer_and_the_roads_add_up_to_what_was_carried_out() {
    let mut fake = Fake::new((JevMode::Shadow, false), vec![good()]);
    fake.teacher.says(CONTINUE);
    let (mut autopilot, answer) = fake.start(asked(Some(JevMode::Auto))).expect("started");
    let run = answer["runId"].as_str().expect("a run").to_string();
    fake.until_settled(&mut autopilot);
    let row = fake.asked_rows()[0].clone();
    assert_eq!(row["provenance"]["forced"], json!(true));
    assert_eq!(row["road"], json!(ROAD_JEV));
    assert_eq!(row["applied"], json!(true));
    fake.now += REFLEX_COLLECT_MS;
    fake.helper.press(&run, 2, 0);
    fake.tick(&mut autopilot);
    fake.now += REFLEX_LABEL_WINDOW_MS;
    fake.tick(&mut autopilot);
    let label = fake
        .labels()
        .into_iter()
        .find(|label| label["label"] == json!(format!("{run}:1")))
        .cloned()
        .expect("the label");
    assert_eq!(label["requestAt"], row["at"]);
    assert_eq!(label["kind"], json!(LABEL_KIND));
    assert_eq!(label["agreed"], json!(true));
    assert_eq!(label["baselineAgreed"], json!(true));
    assert_eq!(
        label["share"],
        json!({ "kind": "screen", "pressed": 2, "missed": 0 })
    );
    fake.now += REFLEX_PLAN_LABEL_MS;
    fake.tick(&mut autopilot);
    let written = fake
        .plans
        .iter()
        .find(|row| row.get(LABEL.canonical) == Some(&json!(run)))
        .cloned()
        .expect("the plan's label");
    assert_eq!(written["kind"], json!(LABEL_KIND));
    assert_eq!(written["cut"], json!(false));
    assert_eq!(written["share"]["pressed"], json!(2));
    let status = report(&run).expect("the account");
    let sum = |key: &str| {
        status[key].as_object().map_or(0, |counts| {
            counts.values().filter_map(Value::as_u64).sum::<u64>()
        })
    };
    assert!(sum("applied") >= 1);
    assert_eq!(sum("roads"), sum("applied"));
    assert_eq!(status["l1"]["forced"], json!("auto"));
}

/// A status of any of the autopilot's runs carries its account, and a
/// `reflex-stop` of one ends the autopilot at its next collect.
#[test]
fn a_status_carries_the_account_and_a_stop_ends_the_autopilot() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
    let (mut autopilot, answer) = fake.start(asked(None)).expect("started");
    let run = answer["runId"].as_str().expect("a run").to_string();
    let helper = &mut fake.helper;
    let status = super::super::status(&json!({ "run": run }), &open(), &mut |method, params| {
        helper.call(method, params)
    })
    .expect("a status");
    assert_eq!(status[AUTOPILOT]["current"]["run"], json!(run));
    assert_eq!(status[AUTOPILOT]["ended"], Value::Null);
    let stopped = super::super::stop(&json!({ "run": run }), &mut |method, params| {
        helper.call(method, params)
    })
    .expect("stopped");
    assert_eq!(stopped["state"], json!("stopped"));
    fake.tick(&mut autopilot);
    assert_eq!(
        autopilot.ended().map(|ended| ended["reason"].clone()),
        Some(json!(STOPPED))
    );
    assert_eq!(fake.helper.runs.len(), 1);
}

/// The words a screen's share is counted in are the helper's own receipt
/// outcomes (`ReflexReceipt.Outcome`): a word the helper stopped writing
/// would leave every share empty with nobody told.
#[test]
fn the_share_is_counted_in_the_helpers_own_outcome_words() {
    let scheduler = include_str!(
        "../../../../native/computer-use-macos/Sources/ZeroCodeComputerUseMacOSCore/ReflexScheduler.swift"
    );
    let outcomes = &scheduler[scheduler
        .find("public enum Outcome: String")
        .expect("the receipt's outcome")..];
    let outcomes = &outcomes[..outcomes.find("\n    }").expect("its end")];
    for word in std::iter::once(REFLEX_PRESSED_OUTCOME).chain(REFLEX_MISSED_OUTCOMES) {
        assert!(
            outcomes.contains(&format!("case {word}\n")),
            "`{word}` is not a receipt outcome"
        );
    }
}

/// The autopilot's account names every plan by the generator that wrote it:
/// a stand-in's plans are never said to be a model's.
#[test]
fn the_account_names_the_generator_each_plan_came_from() {
    let mut fake = Fake::new((JevMode::Auto, true), Vec::new());
    let mut stub = Named {
        scripted: Scripted {
            answers: vec![good()].into(),
            asked: Vec::new(),
        },
        source: "stub",
    };
    let (_autopilot, answer) = fake
        .with(Some(&mut stub), |world| {
            Autopilot::start(asked(Some(JevMode::Auto)), open(), None, world)
        })
        .expect("started");
    let run = answer["runId"].as_str().expect("a run");
    let status = report(run).expect("the autopilot's account");
    assert_eq!(status["plans"][0]["source"], json!("stub"));
    assert_eq!(fake.plans[0]["source"], json!("stub"));
}

/// A pause about a hand with nothing to stop — its reading found nothing to
/// press, and the hand pressed nothing over the collect before — is not
/// carried out: right after a start, before any target shows, the hand
/// already waits, and the run goes on. Its row says `idle`, the account
/// counts it, and nothing counts it toward an escalation. A pause about a
/// hand that was pressing still stops the run.
#[test]
fn a_pause_about_a_hand_with_nothing_to_stop_leaves_the_run_standing() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
    fake.helper.unknown = Some("occluded");
    let open = fake.teacher.holds(PAUSE);
    let (mut autopilot, answer) = fake.start(asked(None)).expect("started");
    let run = answer["runId"].as_str().expect("a run").to_string();
    fake.tick(&mut autopilot);
    open.send(()).expect("the gate");
    std::thread::sleep(Duration::from_millis(50));
    fake.until_settled(&mut autopilot);
    let row = fake.asked_rows()[0].clone();
    assert_eq!(row["chosen"], json!(PAUSE));
    assert_eq!(row["applied"], json!(false));
    assert_eq!(row["why"], json!(Why::Idle.word()));
    assert!(fake.helper.stops().is_empty(), "the hand was never stopped");
    assert_eq!(autopilot.ended(), None, "the run goes on");
    let status = report(&run).expect("the account");
    assert_eq!(status["invalid"][Why::Idle.word()], json!(1));
    assert_eq!(status["applied"][PAUSE], json!(0));

    let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
    fake.helper.unknown = Some("occluded");
    let open = fake.teacher.holds(PAUSE);
    let (mut autopilot, answer) = fake.start(asked(None)).expect("started");
    let run = answer["runId"].as_str().expect("a run").to_string();
    fake.tick(&mut autopilot);
    // The question went on an empty reading; the hand then pressed a
    // target it saw.
    fake.helper.press(&run, 1, 0);
    fake.helper.unknown = None;
    fake.tick(&mut autopilot);
    open.send(()).expect("the gate");
    std::thread::sleep(Duration::from_millis(50));
    fake.until_settled(&mut autopilot);
    let row = fake.asked_rows()[0].clone();
    assert_eq!(row["applied"], json!(true), "a pressing hand is stopped");
    assert_eq!(fake.helper.stops(), [run]);
    assert_eq!(
        autopilot.ended().map(|ended| ended["reason"].clone()),
        Some(json!(PAUSED))
    );
}

#[test]
fn cover_follows_detector_pixels_at_the_displays_scale_and_window_origin() {
    let (_, stage) = capture();
    let mut plan = serde_json::from_value::<ReflexPlan>(answer_for(&scope())).expect("a plan");
    let detector = &mut plan.detectors[0];
    let spec = detector.color.as_mut().expect("colour");
    spec.reference_width = 200;
    spec.reference_height = 120;
    detector.roi.x = 40;
    detector.roi.y = 24;
    detector.roi.width = 20;
    detector.roi.height = 8;
    let mut second = detector.clone();
    assert_eq!(
        acting_place(&plan, &stage),
        Some(ScreenRect::new(10., 2., 10., 4.))
    );
    second.roi.x = 100;
    plan.detectors.push(second);
    assert_eq!(
        acting_place(&plan, &stage),
        Some(ScreenRect::new(10., 2., 40., 4.))
    );
    plan.detectors[0].roi.x = 0;
    assert_eq!(acting_place(&plan, &stage), None, "outside the window");
    plan.detectors[0].roi.x = 40;
    plan.detectors[0]
        .color
        .as_mut()
        .expect("colour")
        .reference_width = 180;
    assert_eq!(acting_place(&plan, &stage), None, "incompatible aspect");
}

/// The fixture's window, as the desk lists it, and another app's window at
/// `layer` over its middle.
fn covered_desk(layer: i64) -> Vec<Value> {
    let window = |id: u64, pid: i64, layer: i64, x: i64, y: i64, width: i64, height: i64| {
        json!({ "id": id, "app": { "name": format!("app-{pid}"), "pid": pid },
                "x": x, "y": y, "width": width, "height": height,
                "own": false, "layer": layer, "alpha": 1.0, "overlay": false })
    };
    vec![
        window(30, 40, layer, 30, 20, 40, 20),
        window(7, 9, 0, 10, 10, 80, 40),
    ]
}

/// Another app's window comes over the fixture while a run stands: the hand
/// is stopped before it presses again, the fixture's window is brought to
/// the front, and a plan is written for where it stands — the covering
/// window never moved.
#[test]
fn a_run_whose_window_is_covered_stops_is_uncovered_and_plans_again() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good(), good()]);
    let (mut autopilot, answer) = fake.start(asked(None)).expect("started");
    let first = answer["runId"].as_str().expect("a run").to_string();
    fake.helper.desk = covered_desk(0);
    fake.tick(&mut autopilot);
    assert_eq!(fake.helper.stops(), std::slice::from_ref(&first));
    let moved: Vec<Value> = fake
        .helper
        .calls
        .iter()
        .filter(|(method, _)| method == "windowAction")
        .map(|(_, params)| params.clone())
        .collect();
    assert_eq!(moved, [json!({ "action": "focus", "windowId": 7 })]);
    assert_eq!(fake.helper.desk[0]["id"], json!(7));
    assert_eq!(autopilot.ended(), None, "a new plan, not the end");
    assert_eq!(fake.helper.runs.len(), 2);
    assert_eq!(fake.generator.asked.len(), 2);
}

/// Another app's window above ordinary ones — it may be the system's — with
/// no seat to say otherwise: nothing moves, the hand stays stopped, and the
/// autopilot ends for the person, saying whose window it was.
#[test]
fn a_run_covered_by_what_it_may_not_touch_ends_for_the_person() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good(), good()]);
    let (mut autopilot, answer) = fake.start(asked(None)).expect("started");
    let first = answer["runId"].as_str().expect("a run").to_string();
    fake.helper.desk = covered_desk(3);
    fake.tick(&mut autopilot);
    assert_eq!(fake.helper.stops(), std::slice::from_ref(&first));
    assert!(
        fake.helper
            .calls
            .iter()
            .all(|(method, _)| method != "windowAction")
    );
    let ended = autopilot.ended().expect("ended").clone();
    assert_eq!(ended["reason"], json!(COVERED));
    assert!(
        ended["said"]
            .as_str()
            .is_some_and(|said| said.contains("app-40")),
        "{ended}"
    );
    assert_eq!(fake.helper.runs.len(), 1, "no new plan");
}

/// A sliver over the window's edge — the Dock bar's frame three points over
/// the fixture's bottom, as the q8 bench measured it — is not a cover to
/// stop a run for: the hand's own perception already refuses a cell a
/// window hides, and stopping here would end every run that stood by the
/// Dock for the person.
#[test]
fn a_sliver_over_the_windows_edge_leaves_the_run_standing() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good(), good()]);
    let (mut autopilot, _) = fake.start(asked(None)).expect("started");
    fake.helper.desk = vec![
        json!({ "id": 31, "app": { "name": "app-50", "pid": 50 },
                "x": 0, "y": 47, "width": 100, "height": 13,
                "own": false, "layer": 20, "alpha": 1.0, "overlay": false }),
        json!({ "id": 7, "app": { "name": "app-9", "pid": 9 },
                "x": 10, "y": 10, "width": 80, "height": 40,
                "own": false, "layer": 0, "alpha": 1.0, "overlay": false }),
    ];
    fake.tick(&mut autopilot);
    assert_eq!(fake.helper.stops(), Vec::<String>::new());
    assert_eq!(autopilot.ended(), None);
    assert!(
        fake.helper
            .calls
            .iter()
            .all(|(method, _)| method != "windowAction")
    );
}

/// One autopilot whose teacher's pause is held until the test lets it go
/// (t-22110): the collect that asked has passed, the answer comes back
/// between collects, and settles alone — nothing read from the helper — are
/// given `settles` chances to carry it out before the next collect does —
/// few enough (ten) that the collect's reading is still young when the next
/// collect reads the answer instead, on the test's clock.
/// What stopped the hand, how long the answer waited for the window after it
/// came back (the row's own number) and how many settles it took.
fn a_pause_answered_between_collects(settles: usize) -> (String, Option<u64>, usize) {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
    let open = fake.teacher.holds(PAUSE);
    let (mut pilot, answer) = fake.start(asked(None)).expect("started");
    let run = answer["runId"].as_str().expect("a run").to_string();
    // The collect that asks: the reading is new, so the question goes out
    // and waits on the test's gate.
    fake.now += REFLEX_COLLECT_MS;
    fake.tick(&mut pilot);
    assert!(fake.asked_rows().is_empty(), "the question is in flight");
    open.send(()).expect("the teacher answers");
    let reads = |fake: &Fake| {
        fake.helper
            .calls
            .iter()
            .filter(|(method, _)| method == "reflexReceipts")
            .count()
    };
    let read_before = reads(&fake);
    let mut taken = 0;
    for _ in 0..settles {
        fake.settle(&mut pilot);
        taken += 1;
        if !fake.helper.stops().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        reads(&fake),
        read_before,
        "a settle reads nothing from the helper"
    );
    let stopped_by = if fake.helper.stops().is_empty() {
        // The next collect reads the answer, as every collect did before.
        fake.now += REFLEX_COLLECT_MS;
        fake.until_settled(&mut pilot);
        "collect"
    } else {
        "settle"
    };
    assert_eq!(fake.helper.stops(), std::slice::from_ref(&run));
    let rows = fake.asked_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["chosen"], json!(PAUSE));
    assert_eq!(rows[0]["applied"], json!(true));
    assert_eq!(
        pilot.ended().map(|ended| ended["reason"].clone()),
        Some(json!(PAUSED))
    );
    // How long the answer waited for the window after it came back: the
    // row's own number, absent on a row written before it was kept.
    let waited = rows[0]["waitedMs"].as_u64();
    (stopped_by.to_string(), waited, taken)
}

/// An answer that comes back between two collects is carried out before the
/// next collect, by a settle that reads nothing from the helper, and its row
/// says the answer waited a settle at most (t-22110). Before, the stop
/// waited for the next collect, up to a whole one, and the hand went on
/// pressing on a premise the teacher had already refused.
#[test]
fn an_answer_that_came_back_between_collects_is_carried_out_before_the_next_collect() {
    let (stopped_by, waited, _) = a_pause_answered_between_collects(10);
    assert_eq!(
        stopped_by, "settle",
        "the pause is carried out between collects"
    );
    let waited = waited.expect("the row says how long the answer waited for the window");
    // A few settles at most on the test's clock, never a collect's worth.
    assert!(
        waited < REFLEX_COLLECT_MS / 2,
        "waited {waited} ms; far less than a collect"
    );
}

/// Measure from releasing a held answer to applying its pause. The same
/// decision and fake helper take both paths. Only the wait changes.
#[test]
#[ignore = "offline latency measurement, no desktop input or live generator"]
fn measure_response_wake_without_a_desktop() {
    let mut polled = Vec::new();
    let mut signalled = Vec::new();
    for _ in 0..REFLEX_COLLECT_MS / REFLEX_SETTLE_MS {
        for notify in [false, true] {
            let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
            let gate = fake.teacher.holds(PAUSE);
            let (mut pilot, _) = fake.start(asked(None)).expect("a run");
            fake.tick(&mut pilot);
            let start = Instant::now();
            let until = start + Duration::from_millis(REFLEX_COLLECT_MS);
            gate.send(()).expect("the decision is released");
            while fake.helper.stops().is_empty() {
                if notify {
                    assert!(wait_for_reply(until), "the decision was never applied");
                } else {
                    std::thread::sleep(Duration::from_millis(REFLEX_SETTLE_MS));
                    assert!(Instant::now() < until, "the decision was never applied");
                }
                fake.with(None, |world| pilot.settle(world));
            }
            let elapsed = start.elapsed().as_micros();
            if notify {
                signalled.push(elapsed);
            } else {
                polled.push(elapsed);
            }
            assert_eq!(pilot.ended().expect("stopped")["reason"], PAUSED);
        }
    }
    println!(
        "{}",
        json!({ "periodicUs": polled, "notifiedUs": signalled })
    );
}

/// Printed, never asserted: what stopped the hand and how long the answer
/// waited for the window, on the test's own clock (one collect a tick, one
/// settle a settle). Fake only — no input, no frames, no live model.
#[test]
#[ignore = "a measurement printed by the line, fake only"]
fn measure_how_long_an_answer_waits_for_the_window() {
    let (stopped_by, waited, settles) = a_pause_answered_between_collects(10);
    println!(
        "{}",
        json!({
            "basis": "fake helper, fake teacher, the test's clock: no input, no frame, no live model",
            "stoppedBy": stopped_by,
            "waitedMs": waited,
            "settlesUntilStop": settles,
            "collectMs": REFLEX_COLLECT_MS,
            "settleMs": REFLEX_SETTLE_MS,
        })
    );
}

/// An answer that lands inside the very pass that reads a new plan is judged
/// against that plan, not against the one the pass before it read (t-22110):
/// the helper lets the teacher's held answer through while it answers the
/// reading that names another plan, and the row says `plan_mismatch` with
/// the hand untouched. Seen first as a race in
/// `a_stale_or_mismatched_or_late_answer_is_never_carried_out` under load (31
/// of 50 runs on this branch, 0 of 50 on its base): the collect's settle
/// read the question in flight a few microseconds later than before, and
/// the seat still judged it on the run as the pass before had read it.
#[test]
fn an_answer_landing_in_the_pass_that_reads_a_new_plan_is_refused_as_mismatched() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
    let open = fake.teacher.holds(PAUSE);
    let (mut autopilot, answer) = fake.start(asked(None)).expect("started");
    let run = answer["runId"].as_str().expect("a run").to_string();
    // The collect that asks: the answer waits on the test's gate.
    fake.tick(&mut autopilot);
    assert!(fake.asked_rows().is_empty(), "the question is in flight");
    // The next reading names another plan, and the helper opens the gate
    // while it is being read: the answer lands before the pass judges it.
    fake.helper.plan_hash = Some("another");
    fake.helper.answers_on_read = Some(open);
    fake.until_rows(&mut autopilot, 1);
    assert!(
        fake.helper.answers_on_read.is_none(),
        "the gate was opened during the reading"
    );
    let row = fake.asked_rows()[0].clone();
    assert_eq!(row["why"], json!(Why::PlanMismatch.word()));
    assert_eq!(row["applied"], json!(false));
    assert!(
        fake.helper.stops().is_empty(),
        "nothing is carried out on a plan the helper no longer runs"
    );
    let status = report(&run).expect("the account");
    assert_eq!(status["invalid"]["plan_mismatch"], json!(1));
    assert_eq!(status["applied"][PAUSE], json!(0));
}

// ---- asked ahead (t-32797) ---------------------------------------------------

/// An autopilot whose first reading — the hand pressed three — was asked
/// with its branches and answered `own`, the hand losing what it went for
/// answered `missed`, between collects: what the test reads next is the
/// reading after it. Its run.
fn asked_ahead(fake: &mut Fake, own: &str, missed: &str) -> (Autopilot, String) {
    fake.teacher
        .says_ahead(own, &[(Branch::Taken, CONTINUE), (Branch::Missed, missed)]);
    let (mut autopilot, answer) = fake.start(asked(None)).expect("started");
    let run = answer["runId"].as_str().expect("a run").to_string();
    fake.helper.press(&run, 3, 0);
    fake.now += REFLEX_COLLECT_MS;
    fake.tick(&mut autopilot);
    fake.settle_until_rows(&mut autopilot, 1);
    let first = &fake.asked_rows()[0];
    assert_eq!(first["branches"], json!(["taken", "missed"]));
    assert!(first["decisionWaitMs"].as_u64().is_some());
    (autopilot, run)
}

/// What the run's watch says it asked ahead.
fn ahead_of(run: &str) -> Value {
    super::super::watch_report(run).expect("the watch's account")["ahead"].clone()
}

/// The pause the teacher gave a reading before, for a hand that would lose
/// what it went for, is carried out in the very collect that reads such a
/// hand — before that reading's own question has gone and come back — and
/// says it waited for nothing. The reading's own question still goes; its
/// row says whether it agreed with the answer that decided it.
#[test]
fn a_pause_held_for_the_next_reading_is_carried_out_in_the_collect_that_reads_it() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
    let (mut autopilot, run) = asked_ahead(&mut fake, CONTINUE, PAUSE);
    let first = fake.asked_rows()[0].clone();
    let own = fake.teacher.holds(CONTINUE);
    // The next reading: the hand lost what it went for and pressed nothing.
    fake.helper.press(&run, 0, 1);
    fake.now += REFLEX_COLLECT_MS;
    fake.tick(&mut autopilot);
    let held = fake.held_rows();
    assert_eq!(held.len(), 1, "decided by the answer held for it");
    assert_eq!(held[0]["chosen"], json!(PAUSE));
    assert_eq!(held[0]["branch"], json!("missed"));
    assert_eq!(held[0]["askedWith"], first["decision"]);
    assert_eq!(held[0]["applied"], json!(true));
    assert_eq!(held[0]["decisionWaitMs"], json!(0));
    assert_eq!(held[0]["requests"], json!(0));
    assert_eq!(
        fake.helper.stops(),
        std::slice::from_ref(&run),
        "the hand stopped in the collect that read it"
    );
    assert_eq!(
        fake.asked_rows().len(),
        1,
        "before the reading's own question came back"
    );
    assert_eq!(
        autopilot.ended().map(|ended| ended["reason"].clone()),
        Some(json!(PAUSED))
    );
    own.send(()).expect("its answer comes");
    fake.until_rows(&mut autopilot, 2);
    assert_eq!(fake.teacher.heard.load(Ordering::SeqCst), 2, "it was asked");
    let asked_own = fake.asked_rows()[1].clone();
    assert_eq!(asked_own["held"]["decision"], held[0]["decision"]);
    assert_eq!(asked_own["held"]["agreed"], json!(false));
    assert_eq!(
        asked_own["applied"],
        json!(false),
        "the run it was about stopped"
    );
    let status = report(&run).expect("the account");
    assert_eq!(status["roads"][ROAD_AHEAD], json!(1));
    assert_eq!(status["applied"][PAUSE], json!(1));
    let ahead = ahead_of(&run);
    assert_eq!(ahead["held"], json!(3), "its own and two branches");
    assert_eq!(ahead["used"], json!(1));
    assert_eq!(ahead["disagreed"], json!(1));
    assert_eq!(
        ahead["unheld"][Unheld::Nothing.word()],
        json!(1),
        "the first reading"
    );
}

/// The reading's own answer is held for a next reading with the same facts:
/// a hand that keeps pressing what it finds is decided at once, its own
/// question asked as ever.
#[test]
fn a_reading_with_the_facts_of_the_one_before_is_decided_by_its_answer_at_once() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
    let (mut autopilot, run) = asked_ahead(&mut fake, CONTINUE, PAUSE);
    fake.helper.press(&run, 2, 0);
    fake.now += REFLEX_COLLECT_MS;
    fake.tick(&mut autopilot);
    let held = fake.held_rows();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0]["branch"], json!("steady"));
    assert_eq!(held[0]["chosen"], json!(CONTINUE));
    assert_eq!(held[0]["applied"], json!(true));
    assert!(fake.helper.stops().is_empty());
    assert!(autopilot.ended().is_none());
    assert_eq!(
        report(&run).expect("the account")["roads"][ROAD_AHEAD],
        json!(1)
    );
}

/// An answer held for one premise is never carried out on a reading of
/// another (t-32797's proof, through the window): other facts, another
/// scene, a reading it was asked beside grown too old — the hand goes on,
/// the reading's own question is asked, and the status says why nothing
/// held decided it.
#[test]
fn a_held_answer_is_never_carried_out_on_another_premise() {
    for kind in [Unheld::Facts, Unheld::Scene, Unheld::Stale] {
        let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
        let (mut autopilot, run) = asked_ahead(&mut fake, CONTINUE, PAUSE);
        match kind {
            // The hand lost one beside two it pressed: not the missed branch.
            Unheld::Facts => fake.helper.press(&run, 2, 1),
            Unheld::Scene => {
                fake.helper.press(&run, 0, 1);
                fake.helper.scene["owner"] = json!(4);
            }
            _ => {
                fake.helper.press(&run, 0, 1);
                fake.now += REFLEX_APPLY_MAX_AGE_MS;
            }
        }
        fake.now += REFLEX_COLLECT_MS;
        fake.tick(&mut autopilot);
        let word = kind.word();
        assert!(
            fake.held_rows().is_empty(),
            "{word}: nothing held decided it"
        );
        assert!(fake.helper.stops().is_empty(), "{word}: the hand goes on");
        assert!(autopilot.ended().is_none(), "{word}");
        let ahead = ahead_of(&run);
        assert_eq!(ahead["unheld"][word], json!(1), "{word}");
        assert_eq!(ahead["used"], json!(0), "{word}");
        assert_eq!(ahead["dropped"], json!(3), "{word}: all three let go");
    }
}

/// The answers to a question that comes back after a newer reading was read
/// are held for nobody (t-32797): its branches were about the reading after
/// it, and that reading has come. A third reading with the first one's facts,
/// read while the second's question is in flight and well inside the first
/// reading's age, finds nothing held.
#[test]
fn answers_that_come_back_after_a_newer_reading_are_held_for_nobody() {
    let mut fake = Fake::new((JevMode::Auto, true), vec![good()]);
    let first = fake.teacher.holds_ahead(
        CONTINUE,
        &[(Branch::Taken, CONTINUE), (Branch::Missed, PAUSE)],
    );
    let second = fake.teacher.holds(CONTINUE);
    let (mut autopilot, answer) = fake.start(asked(None)).expect("started");
    let run = answer["runId"].as_str().expect("a run").to_string();
    // The first reading's question waits on its gate…
    fake.helper.press(&run, 3, 0);
    fake.now += REFLEX_COLLECT_MS;
    fake.tick(&mut autopilot);
    // …while a newer reading — nothing pressed since — is read and waits.
    fake.now += REFLEX_COLLECT_MS;
    fake.tick(&mut autopilot);
    first.send(()).expect("the late answer");
    fake.settle_until_rows(&mut autopilot, 1);
    // The first reading's facts again, half a collect on: young enough for
    // its answers, had they been held.
    fake.helper.press(&run, 3, 0);
    fake.now += REFLEX_COLLECT_MS / 2;
    fake.tick(&mut autopilot);
    assert!(fake.held_rows().is_empty());
    let ahead = ahead_of(&run);
    assert_eq!(ahead["held"], json!(0), "nothing was held for anyone");
    assert_eq!(ahead["used"], json!(0));
    // The second reading's answer comes back after the third was read: held
    // for nobody either. The third's, back before any newer reading, is.
    second.send(()).expect("the second answer");
    fake.settle_until_rows(&mut autopilot, 3);
    assert_eq!(
        ahead_of(&run)["held"],
        json!(1),
        "only the answer that came back before a newer reading"
    );
}
