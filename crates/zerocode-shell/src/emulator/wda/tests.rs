//! The road from inside against a fake runner: an HTTP server that answers what a
//! real one does, and a shell line for `xcodebuild`. Nothing here touches a phone.

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zerocode_core::agent_emulator::real_phone::{
    self as words, MAC_POINTER_KEY, PHONE_LOCKED, PHONE_NOT_ALLOWED, PHONE_NOT_INSTALLED,
    PHONE_PATCH_MISMATCH, PHONE_SECURE_FIELD, PHONE_SOURCE_MISMATCH, PHONE_UNREACHABLE, ROAD_KEY,
    ROAD_WDA, Team, WDA_COMMIT, WDA_TREE,
};
use zerocode_core::computer_use::EmulatorPlatform;
use zerocode_core::computer_use_protocol::error_code;
use zerocode_core::computer_use_protocol::marks::LOOK_ID_KEY;

use super::runner::{Life, Phase, sealed_runner, watched};
use super::supply::{self, Tools};
use super::*;
use crate::credential_store::{MemorySecretStore, SecretStore};
use crate::emulator::marks::{self, Device};

// ---- A fake runner ----------------------------------------------------------

#[derive(Default)]
struct Fake {
    locked: AtomicBool,
    secure_focus: AtomicBool,
    no_focus: AtomicBool,
    /// Every press the runner received, as its W3C body.
    pressed: Mutex<Vec<Value>>,
    typed: Mutex<Vec<String>>,
    /// Trees answered in turn; the last one stays.
    trees: Mutex<VecDeque<Value>>,
    app: Mutex<String>,
    connections: AtomicUsize,
    requests: AtomicUsize,
    /// While a press holds, for a test of one phone's queue.
    press_ms: AtomicUsize,
    in_press: AtomicUsize,
    most_in_press: AtomicUsize,
    sessions: AtomicUsize,
    forget_on_keys: AtomicBool,
    /// The session the runner knows.
    session: Mutex<Option<String>>,
    /// What `/wda/locked` answers instead of true or false, for a runner that
    /// says something else.
    locked_word: Mutex<Option<Value>>,
    /// Where it listens, and whether its bench is gone.
    address: std::sync::OnceLock<std::net::SocketAddr>,
    closed: AtomicBool,
}

impl Fake {
    /// The bench is gone: the listener goes with its next accept, which this
    /// connection makes, so no test leaves a listener and its thread behind.
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(address) = self.address.get() {
            let _ = TcpStream::connect(address);
        }
    }
}

fn fake_runner() -> (Arc<Fake>, String) {
    let fake = Arc::new(Fake {
        app: Mutex::new(words::SPRINGBOARD.to_string()),
        ..Fake::default()
    });
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = listener.local_addr().expect("an address");
    let _ = fake.address.set(address);
    let base = format!("http://{address}");
    let serving = Arc::clone(&fake);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if serving.closed.load(Ordering::SeqCst) {
                return;
            }
            serving.connections.fetch_add(1, Ordering::SeqCst);
            let one = Arc::clone(&serving);
            std::thread::spawn(move || serve(&one, stream));
        }
    });
    (fake, base)
}

fn serve(fake: &Fake, stream: TcpStream) {
    let mut out = stream.try_clone().expect("a clone");
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let mut parts = line.split_whitespace();
        let method = parts.next().unwrap_or_default().to_string();
        let path = parts.next().unwrap_or_default().to_string();
        let mut length = 0;
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).unwrap_or(0) == 0 {
                return;
            }
            if header.trim().is_empty() {
                break;
            }
            let lower = header.to_lowercase();
            if let Some(value) = lower.strip_prefix("content-length:") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0; length];
        if reader.read_exact(&mut body).is_err() {
            return;
        }
        let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        fake.requests.fetch_add(1, Ordering::SeqCst);
        let (status, answer) = fake.answer(&method, &path, &body);
        let text = answer.to_string();
        let reply = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{text}",
            text.len()
        );
        if out.write_all(reply.as_bytes()).is_err() {
            return;
        }
    }
}

impl Fake {
    fn answer(&self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let value = |value: Value| (200, json!({ "value": value }));
        if path == "/wda/locked" {
            if let Some(word) = self.locked_word.lock().unwrap().clone() {
                return value(word);
            }
            return value(json!(self.locked.load(Ordering::SeqCst)));
        }
        if path == "/session" {
            let id = format!("s-{}", self.sessions.fetch_add(1, Ordering::SeqCst));
            *self.session.lock().unwrap() = Some(id.clone());
            return (200, json!({ "sessionId": id, "value": {} }));
        }
        if path == "/wda/homescreen" {
            return value(Value::Null);
        }
        if path == "/screenshot" {
            // Three bytes, base64.
            return value(json!("AAEC"));
        }
        if let Some(rest) = path.strip_prefix("/session/") {
            let (id, rest) = rest.split_once('/').unwrap_or((rest, ""));
            if rest == "wda/keys" && self.forget_on_keys.swap(false, Ordering::SeqCst) {
                *self.session.lock().unwrap() = None;
            }
            if self.session.lock().unwrap().as_deref() != Some(id) {
                return (404, json!({ "value": { "error": "invalid session id" } }));
            }
            let rest = format!("/{rest}");
            if rest.starts_with("/source") {
                assert!(rest.contains("excluded_attributes=visible"), "{rest}");
                let mut trees = self.trees.lock().unwrap();
                let tree = if trees.len() > 1 {
                    trees.pop_front().unwrap()
                } else {
                    trees.front().cloned().unwrap_or(Value::Null)
                };
                return value(tree);
            }
            match rest.as_str() {
                "/appium/settings" => return value(json!({})),
                "/wda/activeAppInfo" => {
                    return value(json!({ "bundleId": self.app.lock().unwrap().clone() }));
                }
                "/window/size" => return value(json!({ "width": 400, "height": 800 })),
                "/element/active" => {
                    if self.no_focus.load(Ordering::SeqCst) {
                        return (404, json!({ "value": { "error": "no such element" } }));
                    }
                    return value(json!({ "ELEMENT": "e1" }));
                }
                "/element/e1/name" => {
                    return value(json!(if self.secure_focus.load(Ordering::SeqCst) {
                        "XCUIElementTypeSecureTextField"
                    } else {
                        "XCUIElementTypeTextField"
                    }));
                }
                "/wda/keys" => {
                    let text: String = body["value"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(Value::as_str)
                        .collect();
                    self.typed.lock().unwrap().push(text);
                    return value(Value::Null);
                }
                "/actions" if method == "POST" => {
                    if self.locked.load(Ordering::SeqCst) {
                        return (500, json!({ "value": { "error": "unknown error" } }));
                    }
                    let now = self.in_press.fetch_add(1, Ordering::SeqCst) + 1;
                    self.most_in_press.fetch_max(now, Ordering::SeqCst);
                    let hold = self.press_ms.load(Ordering::SeqCst) as u64;
                    if hold > 0 {
                        std::thread::sleep(Duration::from_millis(hold));
                    }
                    self.pressed.lock().unwrap().push(body.clone());
                    self.in_press.fetch_sub(1, Ordering::SeqCst);
                    return value(Value::Null);
                }
                _ => {}
            }
        }
        (404, json!({ "value": { "error": "unknown command" } }))
    }

    fn set_tree(&self, tree: Value) {
        let mut trees = self.trees.lock().unwrap();
        trees.clear();
        trees.push_back(tree);
    }

    fn press_count(&self) -> usize {
        self.pressed.lock().unwrap().len()
    }

    fn pressed_at(&self, index: usize) -> (f64, f64) {
        let pressed = self.pressed.lock().unwrap();
        let first = &pressed[index]["actions"][0]["actions"][0];
        (first["x"].as_f64().unwrap(), first["y"].as_f64().unwrap())
    }
}

struct FakeRoad {
    base: Mutex<String>,
    allowed: AtomicBool,
    installed: AtomicBool,
    /// What the phone itself says of its lock, as `devicectl` would.
    lock: Mutex<Option<bool>>,
    /// How many times that was asked.
    lock_reads: AtomicUsize,
    /// How many reads of the person's answer say yes before it is taken back.
    allowed_reads_left: AtomicUsize,
    /// How long a verb waits for the lock word, and whether that word is held back
    /// as a cold `devicectl` holds it, until the test lets it go.
    lock_wait: Mutex<Duration>,
    lock_held: (Mutex<bool>, std::sync::Condvar),
}

impl FakeRoad {
    fn new(base: String) -> Self {
        Self {
            base: Mutex::new(base),
            allowed: AtomicBool::new(true),
            installed: AtomicBool::new(true),
            lock: Mutex::new(None),
            lock_reads: AtomicUsize::new(0),
            allowed_reads_left: AtomicUsize::new(usize::MAX),
            lock_wait: Mutex::new(DEVICECTL_WAIT),
            lock_held: (Mutex::new(false), std::sync::Condvar::new()),
        }
    }
}

impl Road for FakeRoad {
    fn allowed(&self) -> bool {
        let left = self
            .allowed_reads_left
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                Some(left.saturating_sub(1))
            })
            .unwrap_or(0);
        self.allowed.load(Ordering::SeqCst) && left > 0
    }

    fn installed(&self) -> bool {
        self.installed.load(Ordering::SeqCst)
    }

    fn base(&self) -> Result<String, String> {
        Ok(self.base.lock().unwrap().clone())
    }

    fn locked_roads(&self) -> LockedRoads {
        LockedRoads {
            mirroring_installed: true,
            mirroring_running: false,
            shared_desktop: false,
        }
    }

    fn locked_now(&self) -> Option<bool> {
        self.lock_reads.fetch_add(1, Ordering::SeqCst);
        let (held, freed) = &self.lock_held;
        let _ = freed
            .wait_timeout_while(held.lock().unwrap(), Duration::from_secs(5), |held| *held)
            .unwrap();
        *self.lock.lock().unwrap()
    }

    fn lock_wait(&self) -> Duration {
        *self.lock_wait.lock().unwrap()
    }
}

/// A process standing in for a runner that was told to listen on `bound`.
fn as_runner(
    child: std::io::Result<crate::proc::SealedChild>,
    bound: &str,
) -> std::io::Result<runner::Started> {
    Ok(runner::Started {
        child: child?,
        bound: bound.to_string(),
    })
}

/// A shell that prints `line` and stays, as `xcodebuild` does, told `bound`.
fn says(line: &str, bound: &str) -> runner::Spawn {
    let (line, bound) = (line.to_string(), bound.to_string());
    Arc::new(move || {
        as_runner(
            sealed_runner(watched(
                "/bin/sh",
                &["-c".to_string(), format!("echo '{line}'; exec sleep 600")],
            ))
            .spawn(),
            &bound,
        )
    })
}

/// A shell line that prints the runner's ready line and stays, as `xcodebuild` does.
fn stays() -> runner::Spawn {
    says(
        "x ServerURLHere->http://0.0.0.0:8100<-ServerURLHere",
        "0.0.0.0",
    )
}

/// The runner up, with nothing to stop its start.
fn up_now(life: &Arc<Life>) -> Result<(), NotUp> {
    life.ensure_up(Duration::from_secs(10), &|| true)
}

fn never_unattended() -> runner::Unattended {
    Arc::new(|| false)
}

static NEXT_PHONE: AtomicUsize = AtomicUsize::new(0);

struct Bench {
    fake: Arc<Fake>,
    road: Arc<FakeRoad>,
    handle: String,
    life: Arc<Life>,
}

fn phone_on_a_fake() -> Bench {
    let (fake, base) = fake_runner();
    let handle = format!("phone-test{:04}", NEXT_PHONE.fetch_add(1, Ordering::SeqCst));
    let road = Arc::new(FakeRoad::new(base));
    let life = Life::new(
        stays(),
        never_unattended(),
        Duration::from_secs(600),
        Vec::new(),
    );
    register(
        &handle,
        Arc::clone(&road) as Arc<dyn Road>,
        Arc::clone(&life),
    )
    .expect("registered");
    Bench {
        fake,
        road,
        handle,
        life,
    }
}

/// A bench leaves nothing standing: its runner stops, its phone goes from the
/// window's list (and with it the client's open connection, which ends the fake's
/// thread serving it), and the fake stops listening. Before this each of the
/// module's tests left a listener, a thread and a connection for the rest of the
/// test binary's run.
impl Drop for Bench {
    fn drop(&mut self) {
        self.life.stop();
        if let Some(known) = phones().as_mut() {
            known.remove(&self.handle);
        }
        self.fake.close();
    }
}

fn run<T>(future: impl std::future::Future<Output = T>) -> T {
    tauri::async_runtime::block_on(future)
}

fn sized(kind: &str, label: &str, x: f64, y: f64, w: f64, h: f64) -> Value {
    json!({ "type": kind, "label": label, "rect": { "x": x, "y": y, "width": w, "height": h } })
}

fn screen(children: Vec<Value>) -> Value {
    json!({ "type": "Application", "label": "Synthetic",
            "rect": { "x": 0, "y": 0, "width": 400, "height": 800 }, "children": children })
}

fn device_of(bench: &Bench) -> Device {
    Device {
        address: bench.handle.clone(),
        identity: bench.handle.clone(),
    }
}

/// `marks`, and the number of the mark with this name.
fn look(bench: &Bench, name: &str) -> (String, usize) {
    let answer = run(marks::observe(
        EmulatorPlatform::Ios,
        device_of(bench),
        None,
    ))
    .expect("marks");
    let id = answer[LOOK_ID_KEY].as_str().expect("a look").to_string();
    let legend = answer["legend"].as_str().unwrap_or_default().to_string();
    let line = legend
        .lines()
        .find(|line| line.contains(name))
        .unwrap_or_else(|| panic!("no mark for {name} in:\n{legend}"));
    let digits: String = line
        .chars()
        .skip_while(|ch| !ch.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    (id, digits.parse().expect("a number"))
}

fn press(bench: &Bench, look_id: &str, mark: usize) -> Result<Value, ProviderError> {
    press_with(bench, look_id, mark, None, false)
}

fn press_with(
    bench: &Bench,
    look_id: &str,
    mark: usize,
    count: Option<&str>,
    preview: bool,
) -> Result<Value, ProviderError> {
    run(marks::click(
        EmulatorPlatform::Ios,
        device_of(bench),
        mark,
        look_id,
        count,
        preview,
    ))
}

/// The number of the legend line with this name in a look's answer.
fn mark_in(answer: &Value, name: &str) -> Option<usize> {
    let legend = answer["legend"].as_str()?;
    let line = legend.lines().find(|line| line.contains(name))?;
    line.chars()
        .skip_while(|ch| !ch.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

// ---- 인수 기준 하나씩 --------------------------------------------------------

/// 번호로 누르기: the simulator's verbs, on a phone's tree, with the point in the
/// phone's own units and the answer saying which road pressed.
#[test]
fn a_press_by_number_lands_on_the_sized_control_and_names_its_road() {
    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![
        sized("Icon", "Weather", 0.0, 0.0, 0.0, 0.0),
        sized("Icon", "Weather", 100.0, 200.0, 60.0, 60.0),
    ]));
    let (id, mark) = look(&bench, "Weather");
    let answer = press(&bench, &id, mark).expect("pressed");
    assert_eq!(answer[ROAD_KEY], ROAD_WDA);
    assert_eq!(answer[MAC_POINTER_KEY], false);
    assert_eq!(bench.fake.press_count(), 1);
    let (x, y) = bench.fake.pressed_at(0);
    assert!(
        (x - 130.0).abs() < 0.01 && (y - 230.0).abs() < 0.01,
        "숨은 요소를 눌렀다: {x} {y}"
    );
}

/// 잠금 거절: nothing goes out, the code is fixed and the road open now is said.
#[test]
fn a_locked_phone_refuses_every_verb_and_presses_nothing() {
    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![sized(
        "Button", "Go", 10.0, 10.0, 100.0, 100.0,
    )]));
    let (id, mark) = look(&bench, "Go");
    bench.fake.locked.store(true, Ordering::SeqCst);
    let refused = press(&bench, &id, mark).unwrap_err();
    assert_eq!(refused.code, PHONE_LOCKED);
    assert!(
        refused.message.contains("com.apple.ScreenContinuity")
            || refused.message.contains("not running")
    );
    assert!(
        refused.message.contains("background only"),
        "{}",
        refused.message
    );
    for result in [
        run(tap(&bench.handle, 0.5, 0.5)),
        run(swipe(&bench.handle, (0.1, 0.1), (0.2, 0.2), None)),
        run(text(&bench.handle, "x")),
        run(button(&bench.handle, "home")),
        run(tree(&bench.handle)),
        run(marks::observe(
            EmulatorPlatform::Ios,
            device_of(&bench),
            None,
        )),
    ] {
        assert_eq!(result.unwrap_err().code, PHONE_LOCKED);
    }
    let shot = run(screenshot(&bench.handle)).unwrap_err();
    assert!(shot.starts_with(PHONE_LOCKED), "{shot}");
    assert_eq!(bench.fake.press_count(), 0);
    assert!(bench.fake.typed.lock().unwrap().is_empty());
}

/// t-93254 (a): a press by number waits for the screen it led to, as a simulator's
/// does, and answers how it settled, the words counted there, and the next screen's
/// numbers as a look to press by — one call a step, no `marks` between.
#[test]
fn a_press_waits_for_its_screen_and_its_preview_is_the_next_look() {
    let bench = phone_on_a_fake();
    let list = screen(vec![sized("Button", "Inbox", 10.0, 100.0, 300.0, 60.0)]);
    let opened = screen(vec![
        sized("Button", "Back", 10.0, 40.0, 80.0, 40.0),
        sized("Button", "Reply", 10.0, 600.0, 120.0, 50.0),
    ]);
    {
        // The look, the press's own read, then the screen it opened, which stays.
        let mut trees = bench.fake.trees.lock().unwrap();
        trees.clear();
        trees.extend([list.clone(), list, opened]);
    }
    let (id, mark) = look(&bench, "Inbox");
    let requests = bench.fake.requests.load(Ordering::SeqCst);
    let answer = press_with(&bench, &id, mark, Some("Reply"), true).expect("pressed");
    assert_eq!(answer[ROAD_KEY], ROAD_WDA, "{answer}");
    assert_eq!(answer[MAC_POINTER_KEY], false, "{answer}");
    assert_eq!(answer["settle"]["settle"], "still", "{answer}");
    assert_eq!(answer["landed"], words::LANDED_SCREEN_CHANGED, "{answer}");
    assert_eq!(answer["count"], 1, "{answer}");
    let preview = &answer["preview"];
    let next = preview[LOOK_ID_KEY]
        .as_str()
        .expect("the preview is a look");
    let reply = mark_in(preview, "Reply").expect("the next screen's numbers");
    assert!(
        mark_in(preview, "Inbox").is_none(),
        "the screen it left: {preview}"
    );
    // Two reads after the press settle a screen that changed at once.
    let spent = bench.fake.requests.load(Ordering::SeqCst) - requests;
    assert!(spent <= 10, "{spent} requests for one step");
    let pressed = press(&bench, next, reply).expect("the preview's number presses");
    assert_eq!(bench.fake.press_count(), 2, "{pressed}");
    let (x, y) = bench.fake.pressed_at(1);
    assert!(
        (x - 70.0).abs() < 0.01 && (y - 625.0).abs() < 0.01,
        "{x} {y}"
    );
}

/// t-93254 (a): a press that moved nothing says so, and a tap by position waits the
/// same way.
#[test]
fn a_press_that_moved_nothing_says_the_screen_did_not_change() {
    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![sized(
        "Button", "Go", 10.0, 10.0, 100.0, 100.0,
    )]));
    let (id, mark) = look(&bench, "Go");
    let answer = press(&bench, &id, mark).expect("pressed");
    assert_eq!(answer["settle"]["settle"], "unmoved", "{answer}");
    assert_eq!(answer["landed"], words::LANDED_SCREEN_UNCHANGED, "{answer}");
    let tapped = run(tap(&bench.handle, 0.9, 0.9)).expect("tap");
    assert_eq!(tapped["settle"]["settle"], "unmoved", "{tapped}");
    assert_eq!(tapped["landed"], words::LANDED_SCREEN_UNCHANGED, "{tapped}");
    assert_eq!(tapped[ROAD_KEY], ROAD_WDA, "{tapped}");
    assert_eq!(tapped[MAC_POINTER_KEY], false, "{tapped}");
}

/// t-93254 (b): with no runner up, a locked phone is refused on the phone's own word
/// by every read too — `marks`, `find`, `tree` and `screenshot` — never answered as
/// an empty screen, and no runner is started for it.
#[test]
fn a_locked_phone_is_refused_by_every_read_before_a_runner_starts() {
    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![]));
    *bench.road.lock.lock().unwrap() = Some(true);
    let marks_said = run(marks::observe(
        EmulatorPlatform::Ios,
        device_of(&bench),
        None,
    ))
    .unwrap_err();
    assert_eq!(marks_said.code, PHONE_LOCKED, "{marks_said:?}");
    let find_said = run(crate::emulator::checks::observe(
        EmulatorPlatform::Ios,
        device_of(&bench),
        zerocode_core::computer_use::EmulatorMethod::Find,
        "anything",
    ))
    .unwrap_err();
    assert_eq!(find_said.code, PHONE_LOCKED, "{find_said:?}");
    assert_eq!(run(tree(&bench.handle)).unwrap_err().code, PHONE_LOCKED);
    let shot = run(screenshot(&bench.handle)).unwrap_err();
    assert!(shot.starts_with(PHONE_LOCKED), "{shot}");
    assert_eq!(
        bench.life.starts(),
        0,
        "a runner was started on a locked phone"
    );
    assert_eq!(bench.fake.requests.load(Ordering::SeqCst), 0);
}

/// 검수 t-93358 P2: once a runner stands, its own lock answer (about 2 ms) is the
/// only one asked: no read or press waits for `devicectl` (333–1,477 ms), a
/// screenshot least of all, and an empty screen is a screen.
#[test]
fn a_standing_runner_answers_the_lock_and_devicectl_is_not_asked() {
    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![]));
    run(tree(&bench.handle)).expect("started");
    let before = bench.road.lock_reads.load(Ordering::SeqCst);
    assert_eq!(before, 1, "the lock is read once, before the start");
    assert_eq!(
        run(screenshot(&bench.handle)).expect("a screenshot"),
        vec![0, 1, 2]
    );
    run(marks::observe(
        EmulatorPlatform::Ios,
        device_of(&bench),
        None,
    ))
    .expect("an empty screen is a screen");
    run(tree(&bench.handle)).expect("a tree");
    run(tap(&bench.handle, 0.5, 0.5)).expect("a tap");
    assert_eq!(
        bench.road.lock_reads.load(Ordering::SeqCst),
        before,
        "devicectl was asked while the runner stood"
    );
    bench.fake.locked.store(true, Ordering::SeqCst);
    let shot = run(screenshot(&bench.handle)).unwrap_err();
    assert!(shot.starts_with(PHONE_LOCKED), "{shot}");
}

/// t-93254 (c): with no runner up, a locked phone is refused on the phone's own word
/// before any start: nothing is spawned, the runner is not asked, and the lock is
/// read once. `phone-check`'s runner item takes the same road.
#[test]
fn a_locked_phone_is_refused_before_a_runner_is_started() {
    let bench = phone_on_a_fake();
    *bench.road.lock.lock().unwrap() = Some(true);
    assert_eq!(bench.life.phase(), Phase::Down);
    let refused = run(tap(&bench.handle, 0.5, 0.5)).unwrap_err();
    assert_eq!(refused.code, PHONE_LOCKED, "{refused:?}");
    assert_eq!(
        bench.life.starts(),
        0,
        "a runner was started on a locked phone"
    );
    assert_eq!(bench.road.lock_reads.load(Ordering::SeqCst), 1);
    assert_eq!(bench.fake.requests.load(Ordering::SeqCst), 0);
    // An open phone: the lock is read once before the start, and not again while
    // the runner stands.
    *bench.road.lock.lock().unwrap() = Some(false);
    bench.fake.set_tree(screen(vec![sized(
        "Button", "Go", 10.0, 10.0, 100.0, 100.0,
    )]));
    run(tree(&bench.handle)).expect("started");
    run(tree(&bench.handle)).expect("read again");
    assert_eq!(bench.life.starts(), 1);
    assert_eq!(bench.road.lock_reads.load(Ordering::SeqCst), 2);
}

/// 잠금, 그 사이에: the phone locks between the check and the press, the runner
/// answers 500, and the refusal is still the lock's.
#[test]
fn a_phone_that_locks_under_the_press_is_refused_as_locked() {
    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![sized(
        "Button", "Go", 10.0, 10.0, 100.0, 100.0,
    )]));
    let mut wda = run(async { driven(&bench.handle).await.expect("ready").1 });
    bench.fake.locked.store(true, Ordering::SeqCst);
    let error = run(wda.actions(&words::tap_actions(1.0, 1.0))).unwrap_err();
    let phone = phone(&bench.handle).expect("known");
    let said = run(after_failed_act(&phone, &mut wda, error));
    assert_eq!(said.code, PHONE_LOCKED);
}

/// 겹친 요소: no number, so nothing to press on a guess.
#[test]
fn two_controls_over_one_point_get_no_number() {
    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![
        sized("Button", "Under", 100.0, 100.0, 100.0, 100.0),
        sized("Button", "Over", 110.0, 110.0, 100.0, 100.0),
        sized("Button", "Clear", 100.0, 500.0, 100.0, 100.0),
    ]));
    let answer = run(marks::observe(
        EmulatorPlatform::Ios,
        device_of(&bench),
        None,
    ))
    .expect("marks");
    let legend = answer["legend"].as_str().unwrap();
    assert!(legend.contains("Clear"), "{legend}");
    assert!(
        !legend.contains("Under") && !legend.contains("Over"),
        "{legend}"
    );
}

/// 화면 전환 중 / 번호가 낡음: a mark that moved, a screen that changed and an app
/// that came to the front are refused, and nothing is pressed.
#[test]
fn a_stale_number_is_refused_and_presses_nothing() {
    let bench = phone_on_a_fake();
    let first = screen(vec![sized("Button", "Send", 10.0, 500.0, 100.0, 50.0)]);

    bench.fake.set_tree(first.clone());
    let (id, mark) = look(&bench, "Send");
    bench.fake.set_tree(screen(vec![sized(
        "Button", "Send", 10.0, 100.0, 100.0, 50.0,
    )]));
    assert_eq!(
        press(&bench, &id, mark).unwrap_err().code,
        error_code::PIN_BROKEN,
        "the control moved"
    );

    bench.fake.set_tree(first.clone());
    let (id, mark) = look(&bench, "Send");
    bench.fake.set_tree(screen(vec![sized(
        "Button", "Delete", 10.0, 500.0, 100.0, 50.0,
    )]));
    assert_eq!(
        press(&bench, &id, mark).unwrap_err().code,
        error_code::PIN_BROKEN,
        "other words stand there now"
    );

    bench.fake.set_tree(first);
    let (id, mark) = look(&bench, "Send");
    *bench.fake.app.lock().unwrap() = "com.example.other".to_string();
    assert_eq!(
        press(&bench, &id, mark).unwrap_err().code,
        error_code::PIN_BROKEN,
        "another app came to the front with the same words in the same place"
    );
    assert_eq!(bench.fake.press_count(), 0, "틀린 곳을 눌렀다");
}

/// 결제·이체: the person's policy stops a number and a position alike, at once, with
/// nobody asked and the fixed code. The screen states a payment, so even its
/// empty place is the person's (t-93450 r5); a screen that states none takes it.
#[test]
fn a_payment_and_a_transfer_stop_at_once_by_number_and_by_position() {
    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![
        sized("Button", "결제하기", 10.0, 100.0, 100.0, 50.0),
        sized("Button", "송금 확인", 10.0, 300.0, 100.0, 50.0),
    ]));
    let (id, mark) = look(&bench, "결제하기");
    let began = Instant::now();
    assert_eq!(
        press(&bench, &id, mark).unwrap_err().code,
        error_code::CONFIRMATION_REQUIRED
    );
    assert_eq!(
        run(tap(&bench.handle, 60.0 / 400.0, 325.0 / 800.0))
            .unwrap_err()
            .code,
        error_code::CONFIRMATION_REQUIRED
    );
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "it waited for someone"
    );
    assert_eq!(
        run(tap(&bench.handle, 0.9, 0.9)).unwrap_err().code,
        error_code::CONFIRMATION_REQUIRED,
        "an empty place on a money screen"
    );
    assert_eq!(bench.fake.press_count(), 0);
    bench.fake.set_tree(screen(vec![sized(
        "Button", "설정", 10.0, 100.0, 100.0, 50.0,
    )]));
    run(tap(&bench.handle, 0.9, 0.9)).expect("an empty place takes a tap");
    assert_eq!(bench.fake.press_count(), 1);
}

/// 비밀번호 칸: the tree's type refuses, with the fixed code; a field with no focus
/// is not typed into either; a plain one takes Korean whole.
#[test]
fn a_password_field_refuses_typing_and_korean_goes_in_whole() {
    let bench = phone_on_a_fake();
    bench.fake.secure_focus.store(true, Ordering::SeqCst);
    assert_eq!(
        run(text(&bench.handle, "secret")).unwrap_err().code,
        PHONE_SECURE_FIELD
    );
    assert!(bench.fake.typed.lock().unwrap().is_empty());

    bench.fake.secure_focus.store(false, Ordering::SeqCst);
    bench.fake.no_focus.store(true, Ordering::SeqCst);
    assert_eq!(
        run(text(&bench.handle, "x")).unwrap_err().code,
        error_code::INVALID_ARGUMENT
    );

    bench.fake.no_focus.store(false, Ordering::SeqCst);
    let answer = run(text(&bench.handle, "안녕하세요 abc")).expect("typed");
    assert_eq!(answer[MAC_POINTER_KEY], false);
    assert_eq!(*bench.fake.typed.lock().unwrap(), ["안녕하세요 abc"]);
}

/// 동의 없음·빌드 없음: refused before anything starts.
#[test]
fn no_consent_and_no_build_start_nothing() {
    let bench = phone_on_a_fake();
    bench.road.allowed.store(false, Ordering::SeqCst);
    let refused = run(tap(&bench.handle, 0.5, 0.5)).unwrap_err();
    assert_eq!(refused.code, PHONE_NOT_ALLOWED);
    assert!(refused.message.contains("phone-install"));

    bench.road.allowed.store(true, Ordering::SeqCst);
    bench.road.installed.store(false, Ordering::SeqCst);
    assert_eq!(
        run(tap(&bench.handle, 0.5, 0.5)).unwrap_err().code,
        PHONE_NOT_INSTALLED
    );
    assert_eq!(bench.life.starts(), 0);
    assert_eq!(bench.fake.requests.load(Ordering::SeqCst), 0);
}

/// 에이전트가 스스로 켜지 못함: what the settings file holds is a seal. A word typed
/// into it, a seal for another team and a seal from another key turn nothing on.
#[test]
fn a_value_typed_into_the_settings_file_does_not_turn_the_road_on() {
    let seal = Seal::with_store(Arc::new(MemorySecretStore::default()) as Arc<dyn SecretStore>);
    assert!(!seal.holds(Said::Allowed, "TEAM", "phone-a", "true"));
    assert!(!seal.holds(Said::Allowed, "", "", ""));

    let mut document = crate::settings_runtime::SettingsDocument::default();
    seal.allow(&mut document, "TEAM", "phone-a")
        .expect("allowed");
    let answer = document.emulator_real_phone_consent["phone-a"].clone();
    assert!(seal.holds(Said::Allowed, "TEAM", "phone-a", &answer));
    assert!(!seal.holds(Said::Allowed, "OTHER", "phone-a", &answer));
    assert!(!seal.holds(Said::Allowed, "TEAM", "phone-b", &answer));
    assert!(!seal.holds(Said::Unattended, "TEAM", "phone-a", &answer));

    let another = Seal::with_store(Arc::new(MemorySecretStore::default()) as Arc<dyn SecretStore>);
    assert!(!another.allows(&document, "phone-a"));
    let mut forged_doc = crate::settings_runtime::SettingsDocument::default();
    another
        .allow(&mut forged_doc, "TEAM", "phone-a")
        .expect("allowed");
    let forged = forged_doc.emulator_real_phone_consent["phone-a"].clone();
    assert!(!seal.holds(Said::Allowed, "TEAM", "phone-a", &forged));
}

/// 에이전트가 스스로 켜지 못함: the window's press road refuses the switch to an
/// agent, and no flag of any verb can say yes for the person.
#[test]
fn an_agent_cannot_reach_the_switch_or_answer_the_card() {
    use crate::computer_use::self_surface::{PERSON_ONLY_COMMANDS, person_only_refusal};
    for command in ["set_emulator_real_phone", "computer_confirm_answer"] {
        assert!(PERSON_ONLY_COMMANDS.contains(&command), "{command}");
        assert!(
            person_only_refusal(command, Some("agent")).is_some(),
            "{command}"
        );
        assert!(person_only_refusal(command, None).is_some(), "{command}");
    }
    for words_of in [
        ["phone-install", "--device", "phone-x", "--allow"],
        ["phone-install", "--device", "phone-x", "--yes"],
        ["phone-check", "--device", "phone-x", "--team"],
    ] {
        let argv: Vec<String> = words_of.iter().map(ToString::to_string).collect();
        assert!(zerocode_core::computer_use::parse_emulator_command(&argv).is_err());
    }
    // A recipe's walk cannot start setup: its table does not know these words.
    for verb in ["phone-install", "phone-remove", "phone-check"] {
        assert!(zerocode_core::agent_emulator::emulator_verb(verb).is_none());
    }
}

/// `walk`: a walk's steps are the door's words, and a phone's id takes the verbs with
/// their usual counts; there the door routes by the id alone.
#[test]
fn a_walks_steps_fit_a_phones_id() {
    let id = words::phone_handle("synthetic");
    assert!(words::is_real_phone(&id));
    for (verb, rest) in [
        ("marks", vec![]),
        ("tap", vec!["--x", "0.5", "--y", "0.5"]),
        ("text", vec!["--text", "hi"]),
    ] {
        let mut argv = vec![verb, "--platform", "ios", "--device", id.as_str()];
        argv.extend(rest);
        let argv: Vec<String> = argv.iter().map(ToString::to_string).collect();
        assert_eq!(
            zerocode_core::agent_emulator::arity_ok(&argv),
            Ok(()),
            "{verb}"
        );
        assert_eq!(
            zerocode_core::computer_use::parse_emulator_command(&argv)
                .expect("parsed")
                .device
                .as_deref(),
            Some(id.as_str())
        );
    }
}

/// 세션·연결 재사용: many verbs, one session, and the connection kept between calls.
///
/// Not 「exactly one connection」 (2026-11-10: 「2 connections」 under a load of 16–22,
/// 5/5 alone). The client is reqwest over hyper-util 0.1.20, whose
/// `Client::one_connection_for` races the pool's checkout against a fresh connect, and
/// an HTTP/1 connection whose answer had a body goes back to the pool on a task of its
/// own (`on_idle`) once that task runs. A call that starts before it ran finds no idle
/// connection and dials a second — nothing the client chose, and nothing to wait for:
/// the pool shows no moment of return. What the client does promise is reuse, so that
/// is what is counted: a client made per call, or a runner that closes its connections,
/// would take one connection for every request.
#[test]
fn many_verbs_use_one_connection_and_one_session() {
    const VERBS: usize = 10;
    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![sized(
        "Button", "Go", 10.0, 10.0, 100.0, 100.0,
    )]));
    for _ in 0..VERBS {
        run(tree(&bench.handle)).expect("a tree");
    }
    assert_eq!(bench.fake.sessions.load(Ordering::SeqCst), 1);
    let connections = bench.fake.connections.load(Ordering::SeqCst);
    let requests = bench.fake.requests.load(Ordering::SeqCst);
    assert!(requests > VERBS, "{requests} requests for {VERBS} verbs");
    assert!(
        connections * 2 <= requests,
        "{connections} connections for {requests} requests: calls are not riding a kept connection"
    );
}

/// A session the runner forgot is opened again, and the verb goes through.
#[test]
fn a_session_the_runner_forgot_is_opened_again() {
    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![sized(
        "Button", "Go", 10.0, 10.0, 100.0, 100.0,
    )]));
    run(tree(&bench.handle)).expect("a tree");
    *bench.fake.session.lock().unwrap() = None;
    run(tree(&bench.handle)).expect("a tree again");
    assert_eq!(bench.fake.sessions.load(Ordering::SeqCst), 2);
}

/// 러너 없음 → 다시 띄움; 러너 죽음 복구: the next verb brings it back with no build.
#[test]
fn a_runner_that_is_down_or_died_comes_back_on_the_next_verb() {
    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![sized(
        "Button", "Go", 10.0, 10.0, 100.0, 100.0,
    )]));
    assert_eq!(bench.life.phase(), Phase::Down);
    run(tree(&bench.handle)).expect("started on demand");
    assert_eq!(bench.life.phase(), Phase::Up);
    assert_eq!(bench.life.starts(), 1);
    bench.life.stop_and_wait();
    assert_eq!(bench.life.phase(), Phase::Down);
    run(tree(&bench.handle)).expect("started again");
    assert_eq!(bench.life.starts(), 2);
}

/// 터널: a phone's address moved; the next verb reads it again and goes on.
#[test]
fn a_tunnel_that_moved_is_read_again_on_the_next_verb() {
    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![sized(
        "Button", "Go", 10.0, 10.0, 100.0, 100.0,
    )]));
    let right = bench.road.base.lock().unwrap().clone();
    *bench.road.base.lock().unwrap() = "http://127.0.0.1:9".to_string();
    let wrong = run(tree(&bench.handle));
    *bench.road.base.lock().unwrap() = right;
    let wrong = wrong.unwrap_err();
    assert_eq!(wrong.code, PHONE_UNREACHABLE);
    // It says why, down to the system's word (2026-11-04: a flake that did not).
    assert!(
        wrong.message.to_lowercase().contains("refused"),
        "{}",
        wrong.message
    );
    run(tree(&bench.handle)).expect("back on the new address");
}

/// 무인 꺼짐: nobody using it, it ends after the idle time.
#[test]
fn nobody_using_it_stops_the_runner_when_unattended_is_off() {
    let life = Life::new(
        stays(),
        never_unattended(),
        Duration::from_millis(300),
        Vec::new(),
    );
    up_now(&life).expect("up");
    assert_eq!(life.phase(), Phase::Up);
    let began = Instant::now();
    wait_for(&life, Phase::Down, Duration::from_secs(10));
    assert!(began.elapsed() >= Duration::from_millis(250));
}

/// 무인 켜짐: it does not end for being unused, it comes back when it dies, the
/// waits grow, and past the ceiling it stops trying and says so.
#[test]
fn unattended_keeps_it_up_brings_it_back_and_stops_at_a_ceiling() {
    let alive = Arc::new(AtomicBool::new(true));
    let alive_in = Arc::clone(&alive);
    let spawn: runner::Spawn = Arc::new(move || {
        // It announces itself and then dies at once while `alive` is off.
        let line = if alive_in.load(Ordering::SeqCst) {
            "echo 'ServerURLHere->http://0.0.0.0:8100<-ServerURLHere'; exec sleep 600"
        } else {
            "echo 'ServerURLHere->http://0.0.0.0:8100<-ServerURLHere'; exit 3"
        };
        as_runner(
            sealed_runner(watched("/bin/sh", &["-c".to_string(), line.to_string()])).spawn(),
            "0.0.0.0",
        )
    });
    let life = Life::new(
        spawn,
        Arc::new(|| true),
        Duration::from_millis(100),
        vec![Duration::from_millis(50), Duration::from_millis(100)],
    );
    up_now(&life).expect("up");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(life.phase(), Phase::Up, "무인인데 끝냈다");

    alive.store(false, Ordering::SeqCst);
    life.stop_and_wait();
    let before = life.starts();
    assert_eq!(life.phase(), Phase::Down, "a person's stop stays stopped");
    let _ = up_now(&life);
    wait_for(&life, Phase::GaveUp, Duration::from_secs(20));
    assert_eq!(life.starts(), before + 3, "one on demand and two restarts");

    alive.store(true, Ordering::SeqCst);
    up_now(&life).expect("a call does not wait: the person may have fixed it");
    assert_eq!(life.phase(), Phase::Up);
    life.stop();
}

fn wait_for(life: &Life, phase: Phase, cap: Duration) {
    let began = Instant::now();
    while life.phase() != phase {
        assert!(
            began.elapsed() < cap,
            "still {:?} after {cap:?}, waiting for {phase:?}",
            life.phase()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A locked phone cannot start a runner, and that start's end is told as the lock.
#[test]
fn a_runner_that_fails_on_a_locked_phone_is_told_as_the_lock() {
    let spawn: runner::Spawn = Arc::new(|| {
        as_runner(
            sealed_runner(watched(
                "/bin/sh",
                &[
                    "-c".to_string(),
                    "echo 'Failed to initialize for UI testing: LocalAuthentication -4'; exit 65"
                        .to_string(),
                ],
            ))
            .spawn(),
            "fd00::1",
        )
    });
    let life = Life::new(
        spawn,
        never_unattended(),
        Duration::from_secs(60),
        Vec::new(),
    );
    assert_eq!(up_now(&life), Err(NotUp::Failed(RunnerFailure::Locked)));
}

/// The lock is told even when its line reaches the window after the runner has
/// ended: what still writes to the runner's output (a child of `xcodebuild`) is
/// read before why it ended is judged. Before this a loaded machine read an
/// ended runner's empty tail and told `Other` (r4 gate, 2026-11-04).
#[test]
fn a_lock_said_as_the_runner_ends_is_still_the_lock() {
    let spawn: runner::Spawn = Arc::new(|| {
        as_runner(
            sealed_runner(watched(
                "/bin/sh",
                &[
                    "-c".to_string(),
                    "(sleep 0.3; echo 'Failed to initialize for UI testing: LocalAuthentication -4') & exit 65"
                        .to_string(),
                ],
            ))
            .spawn(),
            "fd00::1",
        )
    });
    let life = Life::new(
        spawn,
        never_unattended(),
        Duration::from_secs(60),
        Vec::new(),
    );
    assert_eq!(up_now(&life), Err(NotUp::Failed(RunnerFailure::Locked)));
}

/// 창이 꺼지면: the pipe ends with the window, and the shell ends what runs under it.
/// (A child holding this test's pipe stands in for the window.)
#[test]
fn the_runner_ends_when_its_pipe_ends_however_the_window_ended() {
    let marker = tempfile::tempdir().expect("a folder");
    let pid_file = marker.path().join("pid");
    let script = format!("echo $$ > '{}'; exec sleep 600", pid_file.display());
    let mut child = sealed_runner(watched("/bin/sh", &["-c".to_string(), script]))
        .spawn()
        .expect("spawned");
    let began = Instant::now();
    while !pid_file.exists()
        || std::fs::read_to_string(&pid_file)
            .unwrap_or_default()
            .is_empty()
    {
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "it never started"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let pid = std::fs::read_to_string(&pid_file).unwrap();
    let pid = pid.trim();
    let alive = |pid: &str| {
        crate::proc::quiet_command("/bin/kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    };
    assert!(alive(pid));
    drop(child.stdin.take());
    let began = Instant::now();
    while alive(pid) {
        assert!(
            began.elapsed() < Duration::from_secs(8),
            "the runner outlived its window"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.wait();
}

/// 기기당 직렬: two verbs at one phone queue; two phones do not wait for each other.
#[test]
fn one_phone_serves_one_verb_at_a_time_and_two_phones_do_not_wait() {
    let one = phone_on_a_fake();
    let other = phone_on_a_fake();
    for bench in [&one, &other] {
        bench.fake.press_ms.store(300, Ordering::SeqCst);
        bench.fake.set_tree(screen(vec![]));
    }
    let same = run(async {
        let began = Instant::now();
        let (first, second) = tokio::join!(tap(&one.handle, 0.5, 0.5), tap(&one.handle, 0.6, 0.6),);
        first.expect("first");
        second.expect("second");
        began.elapsed()
    });
    assert_eq!(
        one.fake.most_in_press.load(Ordering::SeqCst),
        1,
        "both at once"
    );
    assert!(same >= Duration::from_millis(600), "{same:?}");

    let two = run(async {
        let began = Instant::now();
        let (first, second) =
            tokio::join!(tap(&one.handle, 0.5, 0.5), tap(&other.handle, 0.5, 0.5),);
        first.expect("first");
        second.expect("second");
        began.elapsed()
    });
    // Each tap now waits for its screen too, so one phone's two taps take two
    // taps' time and two phones' one each.
    assert!(
        two * 3 < same * 2,
        "two phones waited: {two:?} against {same:?}"
    );
}

// ---- 공급 ----------------------------------------------------------------------

/// Tools that answer as git and Xcode would, and write down every command.
#[derive(Default)]
struct Script {
    calls: Vec<String>,
    tag: Option<String>,
    head: Option<String>,
    tree: Option<String>,
    patch_fails: bool,
    /// `xcodebuild` writes the plan its build makes.
    build_writes: Option<PathBuf>,
}

impl Tools for Script {
    fn run(&mut self, program: &str, args: &[String], _cwd: &Path) -> Result<String, String> {
        let line = format!("{program} {}", args.join(" "));
        self.calls.push(line.clone());
        if line.contains("ls-remote") {
            return Ok(format!(
                "{}\trefs/tags/{}\n",
                self.tag.as_deref().unwrap_or(WDA_COMMIT),
                words::WDA_TAG
            ));
        }
        if line.contains("FETCH_HEAD^{tree}") {
            return Ok(format!("{}\n", self.tree.as_deref().unwrap_or(WDA_TREE)));
        }
        if line.contains("rev-parse FETCH_HEAD") {
            return Ok(format!("{}\n", self.head.as_deref().unwrap_or(WDA_COMMIT)));
        }
        if line.contains(" apply ") && self.patch_fails {
            return Err("patch does not apply".to_string());
        }
        if program == "xcodebuild"
            && let Some(plan) = &self.build_writes
        {
            std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
            std::fs::write(plan, "plan").unwrap();
        }
        Ok(String::new())
    }
}

fn team() -> Team {
    Team {
        id: "TEAMSYNTH1".to_string(),
        name: "Synthetic".to_string(),
        kind: "Individual".to_string(),
        free: false,
    }
}

fn plan_in(dir: &Path) -> PathBuf {
    dir.join("build/Build/Products/Runner.xctestrun")
}

/// 해시 불일치: nothing after the check runs, so no patch and no build.
#[test]
fn a_fetch_with_other_hashes_patches_nothing_and_builds_nothing() {
    for script in [
        Script {
            tag: Some("1111111111111111111111111111111111111111".to_string()),
            ..Script::default()
        },
        Script {
            head: Some("2222222222222222222222222222222222222222".to_string()),
            ..Script::default()
        },
        Script {
            tree: Some("3333333333333333333333333333333333333333".to_string()),
            ..Script::default()
        },
    ] {
        let mut script = script;
        let dir = tempfile::tempdir().unwrap();
        let why = supply::prepare(&mut script, dir.path(), &team(), "U", "26.5").unwrap_err();
        assert!(why.starts_with(PHONE_SOURCE_MISMATCH), "{why}");
        let all = script.calls.join("\n");
        assert!(!all.contains(" apply "), "{all}");
        assert!(!all.contains("checkout"), "{all}");
        assert!(!all.contains("xcodebuild"), "{all}");
    }
}

/// 패치 불일치: no build, and the sentence is for the person.
#[test]
fn a_patch_that_does_not_fit_builds_nothing() {
    let mut script = Script {
        patch_fails: true,
        ..Script::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let why = supply::prepare(&mut script, dir.path(), &team(), "U", "26.5").unwrap_err();
    assert!(why.starts_with(PHONE_PATCH_MISMATCH), "{why}");
    assert!(why.contains("Tell the person"));
    assert!(!script.calls.join("\n").contains("xcodebuild"));
}

/// The order, the flags, and no rebuild unless the tag, team or phone's OS changed.
#[test]
fn it_checks_then_patches_then_builds_and_builds_once_per_what_it_was_for() {
    let dir = tempfile::tempdir().unwrap();
    let mut script = Script {
        build_writes: Some(plan_in(dir.path())),
        ..Script::default()
    };
    let plan = supply::prepare(&mut script, dir.path(), &team(), "U", "26.5").expect("built");
    assert_eq!(plan, plan_in(dir.path()));
    let position = |needle: &str| {
        script
            .calls
            .iter()
            .position(|call| call.contains(needle))
            .unwrap_or_else(|| panic!("{needle}"))
    };
    assert!(position("rev-parse FETCH_HEAD^{tree}") < position("apply --check"));
    assert!(position("apply --check") < position("xcodebuild"));
    let build = script.calls.last().unwrap();
    assert!(build.contains("DEVELOPMENT_TEAM=TEAMSYNTH1"), "{build}");
    assert!(build.contains("-allowProvisioningUpdates"), "{build}");
    assert!(script.calls[1].contains("core.hooksPath=/dev/null"));

    let built = script.calls.len();
    supply::prepare(&mut script, dir.path(), &team(), "U", "26.5").expect("kept");
    assert_eq!(script.calls.len(), built, "it built again for nothing");

    supply::prepare(&mut script, dir.path(), &team(), "U", "26.6").expect("rebuilt");
    assert!(script.calls.len() > built, "a new OS builds");

    let again = script.calls.len();
    let other = Team {
        id: "TEAMOTHER2".to_string(),
        ..team()
    };
    supply::prepare(&mut script, dir.path(), &other, "U", "26.6").expect("rebuilt");
    assert!(script.calls.len() > again, "a new team builds");
}

/// A start needs nobody: no signing flag, nothing that can stop to ask a person.
#[test]
fn a_start_after_the_first_build_signs_nothing_and_asks_nothing() {
    let args = supply::run_args(Path::new("/x/Runner.xctestrun"), "U");
    assert_eq!(args[0], "test-without-building");
    let line = args.join(" ");
    for word in [
        "allowProvisioningUpdates",
        "DEVELOPMENT_TEAM",
        "CODE_SIGN",
        "build-for-testing",
    ] {
        assert!(!line.contains(word), "{line}");
    }
}

/// 패치가 그 태그의 소스에 깨끗이 붙는지: with the pinned source's own function, by
/// git itself. Run when `git` and the network are there: `--ignored`.
#[test]
#[ignore = "fetches the pinned source from the network"]
fn the_patch_applies_cleanly_to_the_pinned_source() {
    struct Real;
    impl Tools for Real {
        fn run(&mut self, program: &str, args: &[String], cwd: &Path) -> Result<String, String> {
            let out = crate::proc::quiet_command(program)
                .args(args)
                .current_dir(cwd)
                .output()
                .map_err(|error| error.to_string())?;
            if out.status.success() {
                Ok(String::from_utf8_lossy(&out.stdout).into_owned())
            } else if program == "xcodebuild" {
                Err("xcodebuild reached".to_string())
            } else {
                Err(String::from_utf8_lossy(&out.stderr).into_owned())
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    // Stop at the build: that everything before it passed is the test.
    struct UpToBuild(Real);
    impl Tools for UpToBuild {
        fn run(&mut self, program: &str, args: &[String], cwd: &Path) -> Result<String, String> {
            if program == "xcodebuild" {
                return Err("reached the build".to_string());
            }
            self.0.run(program, args, cwd)
        }
    }
    let result = supply::prepare(&mut UpToBuild(Real), dir.path(), &team(), "U", "26.5");
    assert_eq!(result.unwrap_err(), "reached the build");
}

/// A fake's answers carry no hardware id, and `list`'s row carries a hash.
#[test]
fn nothing_an_agent_reads_carries_the_hardware_id() {
    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![sized(
        "Button", "Go", 10.0, 10.0, 100.0, 100.0,
    )]));
    let answer = run(tree(&bench.handle)).expect("a tree");
    assert_eq!(answer["app"]["package"], words::SPRINGBOARD);
    let row = zerocode_core::agent_emulator::physical::parse_devicectl(
        &json!({ "result": { "devices": [{
            "hardwareProperties": { "platform": "iOS", "udid": "00008150-SYNTHETIC" },
            "deviceProperties": { "name": "Synthetic Phone" },
            "connectionProperties": { "tunnelState": "connected" },
        }]}})
        .to_string(),
    )
    .expect("a row");
    let said = serde_json::to_string(&row).unwrap();
    assert!(!said.contains("00008150"), "{said}");
    assert!(said.contains(words::REAL_PHONE_PREFIX), "{said}");
}

// ---- 검수 t-91811: what the first round left open ------------------------------

/// 검수 t-91811 P2-8: a lock answer that is neither true nor false is refused, not
/// read as unlocked, and nothing is pressed or typed.
#[test]
fn a_lock_answer_that_is_not_true_or_false_presses_nothing() {
    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![sized(
        "Button", "Go", 10.0, 10.0, 100.0, 100.0,
    )]));
    for word in [json!("yes"), Value::Null, json!({ "locked": false })] {
        *bench.fake.locked_word.lock().unwrap() = Some(word.clone());
        for result in [
            run(tap(&bench.handle, 0.5, 0.5)),
            run(text(&bench.handle, "x")),
            run(tree(&bench.handle)),
        ] {
            assert!(result.is_err(), "{word} was read as unlocked");
        }
    }
    assert_eq!(bench.fake.press_count(), 0);
    assert!(bench.fake.typed.lock().unwrap().is_empty());
}

/// 검수 t-91811 P2-3: the simulator's rule for text: a line break (it would submit
/// a form past every guard), another control character, or more than 4096 bytes is
/// refused before anything reaches the phone.
#[test]
fn a_line_break_a_control_or_a_long_text_is_not_typed() {
    let bench = phone_on_a_fake();
    for refused in [
        "1000000\n".to_string(),
        "a\rb".to_string(),
        "tab\there".to_string(),
        "x".repeat(4097),
    ] {
        let said = run(text(&bench.handle, &refused)).unwrap_err();
        assert_eq!(said.code, error_code::INVALID_ARGUMENT, "{refused:?}");
    }
    assert!(bench.fake.typed.lock().unwrap().is_empty());
    assert_eq!(bench.fake.requests.load(Ordering::SeqCst), 0);
    run(text(&bench.handle, &"가".repeat(1365))).expect("4095 bytes go in");
}

/// 검수 t-91811 P2-2: a press on a phone is sent, not seen. No act answers a proof
/// it does not have: a click names no `confirmedBy`; a press that waited for its
/// screen says its landing by that screen (t-93254), and every other act says it is
/// unconfirmed.
#[test]
fn every_act_on_a_phone_says_it_was_sent_not_seen() {
    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![sized(
        "Button", "Go", 10.0, 10.0, 100.0, 100.0,
    )]));
    let (id, mark) = look(&bench, "Go");
    let clicked = press(&bench, &id, mark).expect("pressed");
    assert!(clicked.get("confirmedBy").is_none(), "{clicked}");
    assert_eq!(
        clicked["landed"],
        words::LANDED_SCREEN_UNCHANGED,
        "{clicked}"
    );
    let tapped = run(tap(&bench.handle, 0.9, 0.9)).expect("tap");
    assert_eq!(tapped["landed"], words::LANDED_SCREEN_UNCHANGED, "{tapped}");
    assert!(tapped.get("confirmedBy").is_none(), "{tapped}");
    for answer in [
        run(swipe(&bench.handle, (0.1, 0.1), (0.2, 0.2), None)).expect("swipe"),
        run(text(&bench.handle, "hi")).expect("text"),
        run(button(&bench.handle, "home")).expect("button"),
    ] {
        assert_eq!(answer["landed"], "unconfirmed", "{answer}");
        assert!(answer.get("confirmedBy").is_none(), "{answer}");
        assert_eq!(answer[ROAD_KEY], ROAD_WDA, "{answer}");
        assert_eq!(answer[MAC_POINTER_KEY], false, "{answer}");
    }
}

/// 검수 t-91811 P1-1: a runner is started only bound to the tunnel's address, which
/// `xcodebuild` hands it as `USE_IP`, so its HTTP and its screen stream listen
/// there alone and not on the phone's Wi-Fi. With no address, nothing starts.
#[test]
fn a_runner_listens_on_the_tunnel_alone_and_none_starts_without_one() {
    let plan = Path::new("/x/Runner.xctestrun");
    let command = runner_command(plan, "UDID-SYNTH", Some("fd00::1")).expect("a command");
    let bound: Vec<(String, String)> = command
        .get_envs()
        .filter_map(|(key, value)| {
            Some((
                key.to_string_lossy().into_owned(),
                value?.to_string_lossy().into_owned(),
            ))
        })
        .collect();
    assert!(
        bound.contains(&(words::RUNNER_BIND_ENV.to_string(), "fd00::1".to_string())),
        "{bound:?}"
    );
    assert_eq!(words::RUNNER_BIND_ENV, "TEST_RUNNER_USE_IP");
    let line: Vec<String> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert!(
        line.iter().any(|arg| arg == "test-without-building"),
        "{line:?}"
    );

    for none in [None, Some("")] {
        let refused = runner_command(plan, "UDID-SYNTH", none).unwrap_err();
        assert_eq!(refused.kind(), runner::NO_TUNNEL);
    }

    // A verb on a phone with no tunnel: no runner, no HTTP, and the answer says why.
    let (fake, base) = fake_runner();
    let handle = format!("phone-test{:04}", NEXT_PHONE.fetch_add(1, Ordering::SeqCst));
    let no_tunnel: runner::Spawn = Arc::new(|| {
        as_runner(
            sealed_runner(runner_command(
                Path::new("/x/Runner.xctestrun"),
                "UDID-SYNTH",
                None,
            )?)
            .spawn(),
            "",
        )
    });
    let life = Life::new(
        no_tunnel,
        never_unattended(),
        Duration::from_secs(600),
        Vec::new(),
    );
    let road = Arc::new(FakeRoad::new(base));
    register(&handle, road as Arc<dyn Road>, Arc::clone(&life)).expect("registered");
    let refused = run(tap(&handle, 0.5, 0.5)).unwrap_err();
    assert_eq!(refused.code, PHONE_UNREACHABLE);
    assert!(refused.message.contains("no tunnel"), "{}", refused.message);
    assert_eq!(life.starts(), 0);
    assert_eq!(fake.requests.load(Ordering::SeqCst), 0);
}

/// 검수 t-91811 P3-4: a real phone's runner is reached where it said it listens on
/// its own ready line, never at a fixed port where another one could answer; before
/// it has said so, there is no address.
#[test]
fn a_real_phone_is_reached_where_its_own_runner_said() {
    let life = Life::new(
        says(
            "t ServerURLHere->http://fd00::1:8123<-ServerURLHere",
            "fd00::1",
        ),
        never_unattended(),
        Duration::from_secs(600),
        Vec::new(),
    );
    let road = RealRoad {
        handle: "phone-synthetic".to_string(),
        udid: "UDID-SYNTH".to_string(),
        life: Arc::clone(&life),
    };
    assert_eq!(
        road.base().unwrap_err().split(':').next(),
        Some(PHONE_UNREACHABLE)
    );
    up_now(&life).expect("up");
    assert_eq!(road.base().as_deref(), Ok("http://[fd00::1]:8123"));
    life.stop_and_wait();
    assert!(road.base().is_err(), "a runner that ended has no address");
}

/// 검수 t-91811 P1-2: the person's answer is about one phone. Another phone of the
/// same team has none, and `phone-install` for it puts the card again; a seal moved
/// to another phone's line in the file turns nothing on; an answer about another
/// team takes the earlier ones back.
#[test]
fn an_answer_for_one_phone_is_not_an_answer_for_another() {
    let seal = Seal::with_store(Arc::new(MemorySecretStore::default()) as Arc<dyn SecretStore>);
    let mut document = crate::settings_runtime::SettingsDocument::default();
    assert!(seal.card_needed(&document, "TEAM", "phone-a"));
    seal.allow(&mut document, "TEAM", "phone-a")
        .expect("allowed");

    assert!(seal.allows(&document, "phone-a"));
    assert!(!seal.allows(&document, "phone-b"));
    assert!(!seal.card_needed(&document, "TEAM", "phone-a"));
    assert!(seal.card_needed(&document, "TEAM", "phone-b"));
    assert!(seal.card_needed(&document, "OTHER", "phone-a"));
    assert_eq!(seal.allowed_phones(&document), 1);

    let moved = document.emulator_real_phone_consent["phone-a"].clone();
    let mut forged = document.clone();
    forged
        .emulator_real_phone_consent
        .insert("phone-b".to_string(), moved);
    assert!(
        !seal.allows(&forged, "phone-b"),
        "a seal moved to another phone"
    );

    seal.allow(&mut document, "TEAM", "phone-b")
        .expect("allowed");
    assert_eq!(seal.allowed_phones(&document), 2);
    document.emulator_real_phone_unattended = seal
        .sealed(Said::Unattended, "TEAM", ALL_PHONES)
        .expect("sealed");
    assert!(seal.unattended(&document));

    seal.allow(&mut document, "OTHER", "phone-b")
        .expect("allowed");
    assert!(
        !seal.allows(&document, "phone-a"),
        "another team's answer stands"
    );
    assert!(seal.allows(&document, "phone-b"));
    assert!(!seal.unattended(&document), "unattended outlived its team");

    withdraw(&mut document);
    assert_eq!(seal.allowed_phones(&document), 0);
}

/// 검수 t-91811 P2-1: the team a build was signed with is read off the build, so a
/// road the person already turned off still takes its app off the phone.
#[test]
fn the_team_to_remove_by_is_read_off_the_build_itself() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(supply::built_team(dir.path()), None);
    let mut script = Script {
        build_writes: Some(plan_in(dir.path())),
        ..Script::default()
    };
    supply::prepare(&mut script, dir.path(), &team(), "U", "26.5").expect("built");
    assert_eq!(
        supply::built_team(dir.path()).as_deref(),
        Some("TEAMSYNTH1")
    );
}

/// 검수 t-91811 P2-4: a second `phone-install` while one builds answers that it is
/// installing, and starts no second build, reads no phone and shows no card.
#[test]
fn a_second_install_during_a_build_starts_nothing() {
    let handle = format!("phone-test{:04}", NEXT_PHONE.fetch_add(1, Ordering::SeqCst));
    assert!(claim_build(&handle));
    assert!(!claim_build(&handle), "two builds in one folder");
    let answer = run(install(&handle, None)).expect("still installing");
    assert_eq!(answer["installing"], true);
    set_setup(&handle, Some(Setup::Failed("synthetic".to_string())));
    assert!(claim_build(&handle), "a failed build may be tried again");
    set_setup(&handle, None);
}

/// 검수 t-91811 P2-6: a payment and a transfer stop on a phone whatever the
/// desktop setting says; a delete follows it.
#[test]
fn a_payment_stops_on_a_phone_whatever_the_desktop_setting() {
    use crate::computer_use::confirm::Policy;
    let nothing_asked = Policy {
        payment: false,
        transfer: false,
        delete: false,
    };
    let phone = nothing_asked.money_always_asks();
    assert!(phone.payment && phone.transfer && !phone.delete);

    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![
        sized("Button", "결제하기", 10.0, 100.0, 100.0, 50.0),
        sized("Button", "송금 확인", 10.0, 300.0, 100.0, 50.0),
    ]));
    let snapshot = run(marks_snapshot(&bench.handle)).expect("a look");
    for (x, y) in [(60.0, 125.0), (60.0, 325.0)] {
        assert!(
            marks::refuse_guarded_at(&snapshot.faces, snapshot.screen, x, y, nothing_asked).is_ok(),
            "the desktop setting asks nothing"
        );
        assert_eq!(
            marks::refuse_guarded_at(&snapshot.faces, snapshot.screen, x, y, phone)
                .unwrap_err()
                .code,
            error_code::CONFIRMATION_REQUIRED
        );
    }
}

// ---- v1.1.121 (t-93450) ---------------------------------------------------------

/// 재검수 t-92123: a runner whose ready line names another address than the one it
/// was handed — another runner, another phone, a tunnel that moved — is not used.
/// It is ended and started once more on a fresh read; one that says the same
/// again is refused with that reason. However the address is written, the same
/// one counts.
#[test]
fn a_runner_on_another_address_is_not_used_and_one_more_start_reads_it_again() {
    let elsewhere = Life::new(
        says(
            "t ServerURLHere->http://fd00::2:8100<-ServerURLHere",
            "fd00::1",
        ),
        never_unattended(),
        Duration::from_secs(600),
        Vec::new(),
    );
    assert_eq!(
        up_now(&elsewhere),
        Err(NotUp::Failed(RunnerFailure::Elsewhere))
    );
    assert_eq!(elsewhere.starts(), 2, "the first start and one more");
    assert_eq!(elsewhere.announced(), None, "nothing is sent there");
    elsewhere.stop();

    let starts = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&starts);
    let moved: runner::Spawn = Arc::new(move || {
        let printed = if counted.fetch_add(1, Ordering::SeqCst) == 0 {
            "fd00::2"
        } else {
            "FD00:0::1"
        };
        as_runner(
            sealed_runner(watched(
                "/bin/sh",
                &[
                    "-c".to_string(),
                    format!(
                        "echo 't ServerURLHere->http://{printed}:8100<-ServerURLHere'; exec sleep 600"
                    ),
                ],
            ))
            .spawn(),
            "fd00::1%utun4",
        )
    });
    let life = Life::new(
        moved,
        never_unattended(),
        Duration::from_secs(600),
        Vec::new(),
    );
    up_now(&life).expect("the second start names its own address");
    assert_eq!(life.starts(), 2);
    assert_eq!(life.announced().as_deref(), Some("http://[FD00:0::1]:8100"));
    life.stop();
}

/// 검수 t-91811 P3-2: the person turns the road off after a verb read their answer
/// and before its runner started. Nothing starts, and the verb says the road is off.
#[test]
fn an_answer_taken_back_while_a_verb_waits_starts_no_runner() {
    let bench = phone_on_a_fake();
    bench.road.allowed_reads_left.store(1, Ordering::SeqCst);
    let refused = run(tree(&bench.handle)).unwrap_err();
    assert_eq!(refused.code, PHONE_NOT_ALLOWED, "{}", refused.message);
    assert_eq!(
        bench.life.starts(),
        0,
        "a runner started after the answer was gone"
    );
    assert_eq!(bench.fake.requests.load(Ordering::SeqCst), 0);
}

/// 검수 t-91811 P3-3: a build's steps run in the background band, the low-spec rule.
#[test]
fn a_build_runs_at_a_low_priority() {
    let line = |command: std::process::Command| -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    };
    let built = line(build_command(
        "xcodebuild",
        &["build-for-testing".to_string()],
    ));
    let at = built
        .iter()
        .position(|arg| arg == "/usr/sbin/taskpolicy")
        .unwrap_or_else(|| panic!("not at a low priority: {built:?}"));
    assert_eq!(
        built[at + 1..at + 5],
        ["-b", "/usr/bin/xcrun", "xcodebuild", "build-for-testing"],
        "{built:?}"
    );
    let fetched = line(build_command("git", &["fetch".to_string()]));
    let at = fetched
        .iter()
        .position(|arg| arg == "/usr/sbin/taskpolicy")
        .unwrap_or_else(|| panic!("not at a low priority: {fetched:?}"));
    assert_eq!(
        fetched[at + 1..at + 4],
        ["-b", "git", "fetch"],
        "{fetched:?}"
    );
}

/// The builds' pipes are one list for the process, and [`stop_builds`] drops
/// them all: a test that holds a build holds this, so another's stop does not
/// end its build (2026-11-04: it did, and a cap's test passed on the old code).
fn builds_alone() -> std::sync::MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    ALONE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 검수 t-91811 P3-3: a build of up to 20 minutes ends with the window: the stop
/// every window's end makes closes its pipe, and its shell ends what runs under
/// it. (A shell that stays stands in for `xcodebuild`.)
#[test]
fn a_build_ends_with_the_window() {
    let _alone = builds_alone();
    let marker = tempfile::tempdir().expect("a folder");
    let pid_file = marker.path().join("pid");
    let script = format!("echo $$ > '{}'; exec sleep 600", pid_file.display());
    let build = watched("/bin/sh", &["-c".to_string(), script]);
    let running = std::thread::spawn(move || run_build(build, Duration::from_secs(60)));
    let began = Instant::now();
    let pid = loop {
        let pid = std::fs::read_to_string(&pid_file).unwrap_or_default();
        if !pid.trim().is_empty() {
            break pid.trim().to_string();
        }
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "it never started"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let alive = |pid: &str| {
        crate::proc::quiet_command("/bin/kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    };
    std::thread::sleep(Duration::from_millis(200));
    assert!(alive(&pid), "the build ended before anything stopped it");
    stop_builds();
    let began = Instant::now();
    while alive(&pid) {
        assert!(
            began.elapsed() < Duration::from_secs(8),
            "the build outlived its window"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let ended = running.join().expect("the build's thread");
    assert!(
        !ended.is_ok_and(|out| out.status.success()),
        "a stopped build is not a build that stands"
    );
}

/// 검수 t-93698 P2-1: a build that hangs ends at its cap. The shell under it is
/// not what holds the output; the pipe is, and the cap drops it before anything
/// waits for that output. (A shell that stays stands in for `xcodebuild`.)
#[test]
fn a_build_past_its_cap_ends() {
    let _alone = builds_alone();
    let marker = tempfile::tempdir().expect("a folder");
    let pid_file = marker.path().join("pid");
    let script = format!("echo $$ > '{}'; exec sleep 600", pid_file.display());
    let build = watched("/bin/sh", &["-c".to_string(), script]);
    let began = Instant::now();
    let (sent, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sent.send(run_build(build, Duration::from_millis(200)));
    });
    let ended = ended
        .recv_timeout(Duration::from_secs(10))
        .expect("the build outlived its cap");
    let error = ended.expect_err("a build past its cap is not a build that stands");
    assert!(error.contains("제한 시간"), "{error}");
    assert!(
        began.elapsed() < Duration::from_secs(8),
        "{:?}",
        began.elapsed()
    );
    let pid = std::fs::read_to_string(&pid_file).unwrap_or_default();
    let alive = crate::proc::quiet_command("/bin/kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    assert!(
        !pid.trim().is_empty() && !alive,
        "the build still runs: {pid}"
    );
}

/// 검수 t-93698 P3: a phone not found in time says so — not that a lock went
/// unread — and the search's answer is not waited for.
#[test]
fn a_phone_not_found_in_time_says_unreachable() {
    let began = Instant::now();
    let refused = run(within(Duration::from_millis(20), not_found_yet, || {
        std::thread::sleep(Duration::from_millis(400));
    }))
    .unwrap_err();
    assert_eq!(
        refused.code,
        words::PHONE_UNREACHABLE,
        "{}",
        refused.message
    );
    assert!(refused.message.contains("find"), "{}", refused.message);
    assert!(
        began.elapsed() < Duration::from_millis(300),
        "{:?}",
        began.elapsed()
    );
}

/// t-93450 r5, the person's call on 2026-11-04: while a screen states money, a
/// press — by number or by position — a still, short, sideways or slanted drag
/// and `enter` are the person's, refused at once. A vertical scroll, a back,
/// typing into the field and home stay open, and a screen with no money stated
/// presses and drags as before. Which screens state money and which acts are
/// open is pinned in `real_phone::money`'s own test; here, that the verbs take it.
#[test]
fn a_yes_and_a_swipe_on_a_money_screen_are_the_persons() {
    let bench = phone_on_a_fake();
    let sheet = || {
        screen(vec![
            sized(
                "StaticText",
                "송금할 금액 100,000원",
                10.0,
                100.0,
                380.0,
                40.0,
            ),
            sized("Button", "확인", 10.0, 600.0, 180.0, 50.0),
            sized("Button", "취소", 210.0, 600.0, 180.0, 50.0),
            sized("Slider", "밀어서 송금", 10.0, 700.0, 380.0, 50.0),
        ])
    };
    bench.fake.set_tree(sheet());
    let (id, yes) = look(&bench, "확인");
    let began = Instant::now();
    let refused = press(&bench, &id, yes).unwrap_err();
    assert_eq!(
        refused.code,
        error_code::CONFIRMATION_REQUIRED,
        "{}",
        refused.message
    );
    assert!(refused.message.contains("송금"), "{}", refused.message);
    assert_eq!(
        run(tap(&bench.handle, 100.0 / 400.0, 625.0 / 800.0))
            .unwrap_err()
            .code,
        error_code::CONFIRMATION_REQUIRED
    );
    for (from, to, what) in [
        ((0.1, 0.9), (0.9, 0.9), "sideways"),
        ((0.25, 0.78), (0.25, 0.78), "still, on the yes"),
        ((0.25, 0.78), (0.25, 0.83), "short, from the yes"),
        ((0.1, 0.2), (0.7, 0.55), "slanted"),
    ] {
        assert_eq!(
            run(swipe(&bench.handle, from, to, None)).unwrap_err().code,
            error_code::CONFIRMATION_REQUIRED,
            "{what}"
        );
    }
    assert_eq!(
        run(button(&bench.handle, "enter")).unwrap_err().code,
        error_code::CONFIRMATION_REQUIRED
    );
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "it waited for someone"
    );
    assert_eq!(bench.fake.press_count(), 0);
    assert!(bench.fake.typed.lock().unwrap().is_empty());

    let (id, no) = look(&bench, "취소");
    press(&bench, &id, no).expect("backing out stays open");
    run(button(&bench.handle, "home")).expect("home stays open");
    assert_eq!(bench.fake.press_count(), 1);
    run(swipe(&bench.handle, (0.5, 0.8), (0.5, 0.2), None)).expect("a scroll");
    assert_eq!(bench.fake.press_count(), 2);
    run(text(&bench.handle, "100000")).expect("typing an amount");
    assert_eq!(*bench.fake.typed.lock().unwrap(), ["100000"]);

    bench.fake.set_tree(screen(vec![
        sized(
            "StaticText",
            "Display & Brightness",
            10.0,
            100.0,
            380.0,
            40.0,
        ),
        sized("Button", "확인", 10.0, 600.0, 180.0, 50.0),
    ]));
    let (id, yes) = look(&bench, "확인");
    press(&bench, &id, yes).expect("a yes with no money on the screen");
    run(swipe(&bench.handle, (0.5, 0.8), (0.5, 0.2), None)).expect("a scroll");
    run(swipe(&bench.handle, (0.9, 0.5), (0.1, 0.5), None)).expect("a sideways drag");
    run(swipe(&bench.handle, (0.25, 0.78), (0.25, 0.78), None)).expect("a still one");
    assert_eq!(bench.fake.press_count(), 6);

    bench.fake.set_tree(screen(vec![
        sized("StaticText", "추천 상품", 10.0, 100.0, 380.0, 40.0),
        json!({ "type": "XCUIElementTypeCell", "label": "운동화 89,000원",
                "rect": { "x": 0, "y": 500, "width": 400, "height": 160 },
                "children": [sized("XCUIElementTypeButton", "구매하기", 10.0, 600.0, 180.0, 50.0)] }),
    ]));
    run(swipe(&bench.handle, (0.5, 0.8), (0.5, 0.2), None)).expect("a shop's list scrolls");
    run(swipe(&bench.handle, (0.5, 0.2), (0.5, 0.8), None)).expect("and back");
    assert_eq!(bench.fake.press_count(), 8);
}

/// A phone whose every read takes `each`, on the test's clock, answering these
/// screens in turn.
struct SlowScreen {
    screens: VecDeque<Snapshot>,
    each: Duration,
}

impl ScreenRead for SlowScreen {
    async fn read(&mut self) -> Option<Snapshot> {
        tokio::time::sleep(self.each).await;
        self.screens.pop_front()
    }
}

fn snapshot_of(name: &str) -> Snapshot {
    let tree = words::tree_from_source(
        &screen(vec![sized("Button", name, 10.0, 10.0, 100.0, 100.0)]),
        None,
    );
    Snapshot::ios(&tree).expect("a snapshot")
}

/// 검수 t-93358 P3: the settle ceiling is the whole wait's. A phone whose reads
/// take 1.5 s each and whose screen keeps changing answers at the ceiling, not a
/// read past it (it was 3 s and more). The clock is the test's: nothing waits.
#[tokio::test(start_paused = true)]
async fn a_press_on_a_slow_phone_answers_at_the_ceiling_not_a_read_later() {
    use zerocode_core::agent_emulator::EMULATOR_SETTLE_CEILING_MS;
    let mut slow = SlowScreen {
        screens: (1..10).map(|n| snapshot_of(&format!("n{n}"))).collect(),
        each: Duration::from_millis(1_500),
    };
    let before = snapshot_of("n0");
    let tapped = tokio::time::Instant::now();
    let settled = settle_on(&mut slow, &before, tapped, |_| true).await;
    let ceiling = Duration::from_millis(EMULATOR_SETTLE_CEILING_MS);
    assert_eq!(settled.settle, Settle::Ceiling);
    assert!(
        tapped.elapsed() <= ceiling,
        "answered {:?} after the tap, past the {ceiling:?} ceiling",
        tapped.elapsed()
    );
    assert!(settled.ms <= EMULATOR_SETTLE_CEILING_MS, "{}", settled.ms);
    assert!(settled.last.is_some(), "the read that came back is kept");
}

/// t-93450 항목 7: a locked phone's screenshot is refused with the code a press
/// gets, `phone_locked`, and not as a backend error with the same sentence.
#[test]
fn a_locked_phones_screenshot_says_phone_locked_as_its_code() {
    let bench = phone_on_a_fake();
    *bench.road.lock.lock().unwrap() = Some(true);
    let refused = run(shot(&bench.handle)).unwrap_err();
    assert_eq!(refused.code, PHONE_LOCKED, "{}", refused.message);
    assert_eq!(bench.life.starts(), 0);
    *bench.road.lock.lock().unwrap() = Some(false);
    let bytes = run(shot(&bench.handle)).expect("an unlocked phone's screen");
    assert_eq!(bytes, [0, 1, 2]);
}

/// t-93450 항목 8: a cold `devicectl` that does not say whether the phone is locked
/// within the wait gets the closed answer: nothing pressed, no runner, a code that
/// says the lock was not judged. Once it answers, the next verb goes on. (The wait
/// is the test's, 50 ms; the road's is [`DEVICECTL_WAIT`].)
#[test]
fn a_lock_word_that_does_not_come_in_time_presses_nothing() {
    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![sized(
        "Button", "Go", 10.0, 10.0, 100.0, 100.0,
    )]));
    *bench.road.lock_wait.lock().unwrap() = Duration::from_millis(50);
    *bench.road.lock_held.0.lock().unwrap() = true;
    let began = Instant::now();
    let refused = run(tap(&bench.handle, 0.5, 0.5)).unwrap_err();
    assert_eq!(
        refused.code,
        words::PHONE_LOCK_UNREAD,
        "{}",
        refused.message
    );
    assert!(
        began.elapsed() < Duration::from_secs(2),
        "{:?}",
        began.elapsed()
    );
    assert_eq!(
        bench.life.starts(),
        0,
        "a runner on a phone whose lock was not heard"
    );
    assert_eq!(bench.fake.requests.load(Ordering::SeqCst), 0);

    *bench.road.lock_held.0.lock().unwrap() = false;
    bench.road.lock_held.1.notify_all();
    run(tap(&bench.handle, 0.5, 0.5)).expect("the next verb, the lock heard");
    assert_eq!(bench.fake.press_count(), 1);
    assert!(
        DEVICECTL_WAIT <= Duration::from_secs(5),
        "{DEVICECTL_WAIT:?}"
    );
}

/// The count below runs alone, by this name.
#[cfg(target_os = "macos")]
const KEEPS_NO_PIPE_ALONE: &str =
    "emulator::wda::tests::a_runner_started_beside_an_open_pipe_keeps_none_of_it_alone";

/// A runner lives as long as its phone session, so a pipe end it took from
/// another start of the window would keep that pipe's reader waiting as long
/// (t-136780). On macOS std makes a pipe with `pipe()` and marks it
/// close-on-exec a moment later, and starts a child by `posix_spawnp` with no
/// `POSIX_SPAWN_CLOEXEC_DEFAULT`: a runner started in that moment keeps the
/// pipe's write end. The test holds that moment open and counts in a process
/// of its own ([`KEEPS_NO_PIPE_ALONE`]), where no other test starts a child
/// that could take the pipe too.
#[cfg(target_os = "macos")]
#[test]
fn a_runner_started_beside_an_open_pipe_keeps_none_of_it() {
    let alone = crate::proc::quiet_command(std::env::current_exe().expect("this test binary"))
        .args([
            "--exact",
            KEEPS_NO_PIPE_ALONE,
            "--ignored",
            "--test-threads=1",
        ])
        .output()
        .expect("the runner's pipe test ran in a process of its own");
    let said = String::from_utf8_lossy(&alone.stdout);
    assert!(
        alone.status.success() && said.contains("test result: ok. 1 passed"),
        "the runner's pipe test failed in its own process: {said}{}",
        String::from_utf8_lossy(&alone.stderr)
    );
}

/// The count itself, started by
/// [`a_runner_started_beside_an_open_pipe_keeps_none_of_it`]; never part of a
/// normal run.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "runs alone in its own process, started by the test that reads its answer"]
fn a_runner_started_beside_an_open_pipe_keeps_none_of_it_alone() {
    use std::os::fd::AsRawFd as _;

    let set = |fd: i32, command: i32, value: i32| {
        // SAFETY: `fcntl` sets a flag of a descriptor this test holds open.
        let answer = unsafe { libc::fcntl(fd, command, value) };
        assert_ne!(answer, -1, "fcntl: {}", std::io::Error::last_os_error());
    };
    // Another start's pipe, in the moment std leaves it to inheritance.
    let (mut reader, writer) = std::io::pipe().expect("a pipe");
    set(writer.as_raw_fd(), libc::F_SETFD, 0);
    let mut runner = sealed_runner(watched("/bin/sleep", &["600".to_string()]))
        .spawn()
        .expect("the runner started");
    set(writer.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
    // The pipe's own child writes and ends; the test's write end closes with
    // the command that took it.
    let wrote = crate::proc::quiet_command("/bin/echo")
        .arg("done")
        .stdout(writer)
        .status()
        .expect("echo ran");
    assert!(wrote.success());

    // Every write end this test made is closed: one still open is the
    // runner's.
    set(reader.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK);
    let mut said = Vec::new();
    let mut chunk = [0u8; 64];
    let kept = loop {
        match reader.read(&mut chunk) {
            Ok(0) => break false,
            Ok(read) => said.extend_from_slice(&chunk[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break true,
            Err(error) => panic!("the pipe's read end: {error}"),
        }
    };
    drop(runner.stdin.take());
    let _ = runner.wait();
    // A kept end lets the reader see its end only once the runner and all it
    // started have ended: the shell's KILL timer is the last of them.
    let waited = kept.then(|| {
        set(reader.as_raw_fd(), libc::F_SETFL, 0);
        let began = Instant::now();
        let _ = reader.read_to_end(&mut said);
        began.elapsed()
    });
    assert!(
        !kept,
        "the runner kept the write end of a pipe it was never given: the pipe's reader saw no end while the runner lived, and waited {waited:?} more after the runner was stopped"
    );
    assert_eq!(said, b"done\n");
}

#[test]
fn a_code_whose_request_ended_while_the_session_reopened_is_not_sent_again() {
    use zerocode_core::computer_use_protocol::{NOT_DELIVERED, error_code};

    let bench = phone_on_a_fake();
    bench.fake.set_tree(screen(vec![sized(
        "Button", "Go", 10.0, 10.0, 100.0, 100.0,
    )]));
    run(tree(&bench.handle)).expect("a tree");
    let opened = bench.fake.sessions.load(Ordering::SeqCst);
    bench.fake.forget_on_keys.store(true, Ordering::SeqCst);
    let fake = Arc::clone(&bench.fake);
    let _guard =
        crate::computer_use::enter_request_scope(std::time::Instant::now(), 30_000, move || {
            fake.sessions.load(Ordering::SeqCst) == opened
        });
    let scope = crate::computer_use::capture_request_scope();
    let error = run(crate::computer_use::with_code_entry_scope(
        scope,
        text(&bench.handle, "123456"),
    ))
    .expect_err("an ended request sends no code");
    assert_eq!(error.code, error_code::ACTION_TIMEOUT);
    assert_eq!(error.delivery.as_deref(), Some(NOT_DELIVERED));
    assert!(bench.fake.typed.lock().unwrap().is_empty());
    assert_eq!(bench.fake.sessions.load(Ordering::SeqCst), opened + 1);
}

/// How many inputs `act` marked for the phones (`phone_link`), and its answer.
fn inputs_marked_by<T>(act: impl FnOnce() -> T) -> (T, u32) {
    let before = crate::emulator::real_phone_inputs();
    let done = act();
    (done, crate::emulator::real_phone_inputs() - before)
}

/// What a real iPhone's runner is sent as input — a press, a drag, a scroll,
/// keys, home — keeps the phones from answering for a while (`phone_link`),
/// marked once at the runner's own input: a lone verb and a batch's step (a
/// press by number, a list's scroll) alike. A read marks nothing, and nor does
/// a verb a guard refused before the runner was sent anything: a password
/// field, a payment screen, a lock, no consent.
#[test]
fn only_what_the_runner_is_sent_as_input_marks_the_phones() {
    let bench = phone_on_a_fake();
    let go = || screen(vec![sized("Button", "Go", 10.0, 10.0, 100.0, 100.0)]);
    bench.fake.set_tree(go());
    let handle = bench.handle.clone();
    let ((look_id, mark), looked) = inputs_marked_by(|| look(&bench, "Go"));
    assert_eq!(looked, 0, "a look");
    for (what, (done, inputs)) in [
        (
            "a press by number",
            inputs_marked_by(|| press(&bench, &look_id, mark).map(drop)),
        ),
        (
            "a tap",
            inputs_marked_by(|| run(tap(&handle, 0.5, 0.5)).map(drop)),
        ),
        (
            "a swipe",
            inputs_marked_by(|| run(swipe(&handle, (0.5, 0.8), (0.5, 0.2), None)).map(drop)),
        ),
        (
            "a list's scroll",
            inputs_marked_by(|| {
                run(crate::emulator::lists::scroll(
                    EmulatorPlatform::Ios,
                    &device_of(&bench),
                    zerocode_core::computer_use::EmulatorDirection::Down,
                    None,
                    None,
                ))
                .map(drop)
            }),
        ),
        (
            "typing",
            inputs_marked_by(|| run(text(&handle, "x")).map(drop)),
        ),
        (
            "home",
            inputs_marked_by(|| run(button(&handle, "home")).map(drop)),
        ),
        (
            "enter",
            inputs_marked_by(|| run(button(&handle, "enter")).map(drop)),
        ),
    ] {
        done.expect(what);
        assert_eq!(inputs, 1, "{what}");
    }
    for (what, (done, inputs)) in [
        ("a tree", inputs_marked_by(|| run(tree(&handle)).map(drop))),
        (
            "a picture",
            inputs_marked_by(|| run(shot(&handle)).map(drop)),
        ),
        (
            "the front app",
            inputs_marked_by(|| run(foreground(&handle, "com.example.notes")).map(drop)),
        ),
    ] {
        done.expect(what);
        assert_eq!(inputs, 0, "{what}");
    }

    bench.fake.secure_focus.store(true, Ordering::SeqCst);
    let (typed, inputs) = inputs_marked_by(|| run(text(&handle, "secret")));
    assert_eq!(typed.unwrap_err().code, PHONE_SECURE_FIELD);
    assert_eq!(inputs, 0, "a password field");
    bench.fake.secure_focus.store(false, Ordering::SeqCst);

    bench.fake.set_tree(screen(vec![
        sized("Button", "결제하기", 10.0, 100.0, 100.0, 50.0),
        sized("Button", "송금 확인", 10.0, 300.0, 100.0, 50.0),
    ]));
    for (what, (done, inputs)) in [
        (
            "a tap on a payment screen",
            inputs_marked_by(|| run(tap(&handle, 0.9, 0.9)).map(drop)),
        ),
        (
            "enter on a payment screen",
            inputs_marked_by(|| run(button(&handle, "enter")).map(drop)),
        ),
    ] {
        assert_eq!(
            done.unwrap_err().code,
            error_code::CONFIRMATION_REQUIRED,
            "{what}"
        );
        assert_eq!(inputs, 0, "{what}");
    }

    bench.fake.set_tree(go());
    bench.fake.locked.store(true, Ordering::SeqCst);
    for (what, (done, inputs)) in [
        (
            "a tap",
            inputs_marked_by(|| run(tap(&handle, 0.5, 0.5)).map(drop)),
        ),
        (
            "typing",
            inputs_marked_by(|| run(text(&handle, "x")).map(drop)),
        ),
        (
            "home",
            inputs_marked_by(|| run(button(&handle, "home")).map(drop)),
        ),
    ] {
        assert_eq!(done.unwrap_err().code, PHONE_LOCKED, "{what}");
        assert_eq!(inputs, 0, "{what} on a locked phone");
    }
    bench.fake.locked.store(false, Ordering::SeqCst);
    bench.road.allowed.store(false, Ordering::SeqCst);
    let (tapped, inputs) = inputs_marked_by(|| run(tap(&handle, 0.5, 0.5)));
    assert_eq!(tapped.unwrap_err().code, PHONE_NOT_ALLOWED);
    assert_eq!(inputs, 0, "no consent");
}

#[derive(Debug, Default)]
struct CountingSecretStore {
    inner: MemorySecretStore,
    standings: AtomicUsize,
    reads: AtomicUsize,
    writes: AtomicUsize,
    deletes: AtomicUsize,
}

impl CountingSecretStore {
    fn reset_counts(&self) {
        self.standings.store(0, Ordering::SeqCst);
        self.reads.store(0, Ordering::SeqCst);
        self.writes.store(0, Ordering::SeqCst);
        self.deletes.store(0, Ordering::SeqCst);
    }
}

impl SecretStore for CountingSecretStore {
    fn protection(&self) -> zerocode_shell_state::credential_store::SecretProtection {
        self.inner.protection()
    }

    fn standing(&self, account: &str) -> crate::credential_store::SecretStanding {
        self.standings.fetch_add(1, Ordering::SeqCst);
        self.inner.standing(account)
    }

    fn read(&self, account: &str) -> zerocode_shell_state::credential_store::SecretResult<Vec<u8>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.read(account)
    }

    fn write(
        &self,
        account: &str,
        secret: &[u8],
    ) -> zerocode_shell_state::credential_store::SecretResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.write(account, secret)
    }

    fn delete(&self, account: &str) -> zerocode_shell_state::credential_store::SecretResult<()> {
        self.deletes.fetch_add(1, Ordering::SeqCst);
        self.inner.delete(account)
    }
}

/// Denied, unavailable, empty, corrupt UTF-8 or non-canonical seal reads must
/// never retry per phone, re-read for unattended, mint, overwrite, delete or
/// discard saved grants; once explicit reauthorization restores read access, the
/// explicit restore entrypoint recovers iOS, Android and unattended grants.
#[test]
fn failed_or_invalid_seal_reads_never_mint_or_discard_grants() {
    use crate::credential_store::{SecretOperation, SecretStoreErrorKind};
    use zerocode_core::agent_emulator::real_android::android_phone_handle;

    let store = Arc::new(CountingSecretStore::default());
    let seal = Seal::with_store(Arc::clone(&store) as Arc<dyn SecretStore>);
    let android_handle = android_phone_handle("SYNTH01");
    let mut document = crate::settings_runtime::SettingsDocument::default();
    seal.allow(&mut document, "TEAM", "phone-a")
        .expect("initial allow a");
    seal.allow(&mut document, "TEAM", "phone-b")
        .expect("initial allow b");
    seal.allow_android(&mut document, &android_handle)
        .expect("initial allow android");
    document.emulator_real_phone_unattended = seal
        .sealed(Said::Unattended, "TEAM", ALL_PHONES)
        .expect("initial unattended");
    let saved_consent = document.emulator_real_phone_consent.clone();
    let saved_unattended = document.emulator_real_phone_unattended.clone();
    let original_key = store.inner.secret(SEAL_ACCOUNT).expect("stored key");
    let uppercase_uuid = String::from_utf8_lossy(&original_key).to_ascii_uppercase();

    for (label, setup_failure) in [
        (
            "access denied",
            Box::new(|s: &CountingSecretStore| {
                s.inner
                    .fail(SecretOperation::Read, SecretStoreErrorKind::AccessDenied);
            }) as Box<dyn Fn(&CountingSecretStore)>,
        ),
        (
            "unavailable",
            Box::new(|s: &CountingSecretStore| {
                s.inner
                    .fail(SecretOperation::Read, SecretStoreErrorKind::Unavailable);
            }),
        ),
        (
            "invalid utf-8",
            Box::new(|s: &CountingSecretStore| {
                s.inner.allow(SecretOperation::Read);
                s.inner.replace_reads_with(Some(vec![0xff, 0xfe]));
            }),
        ),
        (
            "empty secret",
            Box::new(|s: &CountingSecretStore| {
                s.inner.allow(SecretOperation::Read);
                s.inner.replace_reads_with(Some(Vec::new()));
            }),
        ),
        (
            "non-canonical uppercase uuid",
            Box::new(move |s: &CountingSecretStore| {
                s.inner.allow(SecretOperation::Read);
                s.inner
                    .replace_reads_with(Some(uppercase_uuid.as_bytes().to_vec()));
            }),
        ),
        (
            "non-uuid random key",
            Box::new(|s: &CountingSecretStore| {
                s.inner.allow(SecretOperation::Read);
                s.inner
                    .replace_reads_with(Some(b"random-non-uuid-key".to_vec()));
            }),
        ),
    ] {
        let cold = Seal::with_store(Arc::clone(&store) as Arc<dyn SecretStore>);
        store.reset_counts();
        setup_failure(&store);

        assert!(!cold.allows(&document, "phone-a"), "{label}: fail closed");
        assert!(
            !cold.allows(&document, &android_handle),
            "{label}: android fail closed"
        );
        assert!(
            !cold.unattended(&document),
            "{label}: unattended fail closed"
        );
        assert_eq!(
            store.reads.load(Ordering::SeqCst),
            0,
            "{label}: cached only"
        );

        assert_eq!(
            cold.said(&document),
            json!({ "allowedPhones": 0, "unattended": false }),
            "{label}: passive said must stay cached-only before explicit entry"
        );
        assert_eq!(
            store.reads.load(Ordering::SeqCst),
            0,
            "{label}: passive said must not read keychain"
        );

        assert_eq!(
            cold.said_restoring(&document),
            json!({ "allowedPhones": 0, "unattended": false }),
            "{label}: explicit restore fails closed"
        );
        assert_eq!(
            store.reads.load(Ordering::SeqCst),
            1,
            "{label}: explicit restore must read at most once across multiple grants"
        );
        for _ in 0..3 {
            assert_eq!(
                cold.said(&document),
                json!({ "allowedPhones": 0, "unattended": false }),
                "{label}: passive sync after denial stays cached-only"
            );
        }
        assert!(
            !cold.allows(&document, "phone-b"),
            "{label}: cached-only after denial"
        );
        assert!(
            !cold.unattended(&document),
            "{label}: unattended cached-only after denial"
        );
        assert_eq!(
            store.reads.load(Ordering::SeqCst),
            1,
            "{label}: no retries per phone or re-reading on passive syncs after denial"
        );

        assert!(
            cold.allow(&mut document, "TEAM", "phone-c").is_err(),
            "{label}: allow must fail closed"
        );
        assert!(
            cold.allow_android(&mut document, &android_phone_handle("SYNTH02"))
                .is_err(),
            "{label}: allow_android must fail closed"
        );
        assert!(
            cold.sealed(Said::Unattended, "TEAM", ALL_PHONES).is_none(),
            "{label}: sealed must fail closed"
        );
        assert_eq!(
            store.writes.load(Ordering::SeqCst),
            0,
            "{label}: must never write/mint/overwrite"
        );
        assert_eq!(
            store.deletes.load(Ordering::SeqCst),
            0,
            "{label}: must never delete"
        );
        assert_eq!(
            store.standings.load(Ordering::SeqCst),
            0,
            "{label}: must never probe standing"
        );
        assert_eq!(
            store.inner.secret(SEAL_ACCOUNT).as_ref(),
            Some(&original_key),
            "{label}: original keychain key preserved"
        );
        assert_eq!(
            document.emulator_real_phone_consent, saved_consent,
            "{label}: saved consent preserved"
        );
        assert_eq!(
            document.emulator_real_phone_unattended, saved_unattended,
            "{label}: saved unattended preserved"
        );
    }

    // Denied explicit attempt followed by passive updates stays at one read,
    // and authorized re-entry restores saved state on the same Seal.
    store
        .inner
        .fail(SecretOperation::Read, SecretStoreErrorKind::AccessDenied);
    let denied_then_authorized = Seal::with_store(Arc::clone(&store) as Arc<dyn SecretStore>);
    store.reset_counts();
    assert_eq!(
        denied_then_authorized.said_restoring(&document),
        json!({ "allowedPhones": 0, "unattended": false })
    );
    for _ in 0..3 {
        assert_eq!(
            denied_then_authorized.said(&document),
            json!({ "allowedPhones": 0, "unattended": false })
        );
    }
    assert_eq!(store.reads.load(Ordering::SeqCst), 1);
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);
    assert_eq!(store.deletes.load(Ordering::SeqCst), 0);

    // Explicit reauthorization restores read access on the same Seal without replacing the key.
    store.inner.allow(SecretOperation::Read);
    store.inner.replace_reads_with(None);
    assert_eq!(
        denied_then_authorized.said(&document),
        json!({ "allowedPhones": 0, "unattended": false })
    );
    assert_eq!(store.reads.load(Ordering::SeqCst), 1);
    assert_eq!(
        denied_then_authorized.said_restoring(&document),
        json!({ "allowedPhones": 3, "unattended": true })
    );
    assert_eq!(store.reads.load(Ordering::SeqCst), 2);
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);
    assert_eq!(store.deletes.load(Ordering::SeqCst), 0);
    assert_eq!(
        denied_then_authorized.said(&document),
        json!({ "allowedPhones": 3, "unattended": true })
    );
    assert_eq!(store.reads.load(Ordering::SeqCst), 2);

    let cold_until_restore = Seal::with_store(Arc::clone(&store) as Arc<dyn SecretStore>);
    store.reset_counts();
    assert!(!cold_until_restore.allows(&document, "phone-a"));
    assert_eq!(
        cold_until_restore.said(&document),
        json!({ "allowedPhones": 0, "unattended": false })
    );
    assert_eq!(store.reads.load(Ordering::SeqCst), 0);

    assert_eq!(
        cold_until_restore.said_restoring(&document),
        json!({ "allowedPhones": 3, "unattended": true })
    );
    assert_eq!(store.reads.load(Ordering::SeqCst), 1);
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);
    assert!(cold_until_restore.allows(&document, "phone-a"));
    assert!(cold_until_restore.allows(&document, "phone-b"));
    assert!(cold_until_restore.allows(&document, &android_handle));
    assert!(cold_until_restore.unattended(&document));
    assert_eq!(store.reads.load(Ordering::SeqCst), 1);

    // Confirmed grant on a fresh Seal loads the existing key and preserves old grants.
    let reauthorized = Seal::with_store(Arc::clone(&store) as Arc<dyn SecretStore>);
    store.reset_counts();
    reauthorized
        .allow(&mut document, "TEAM", "phone-c")
        .expect("reauthorized allow");
    assert_eq!(store.reads.load(Ordering::SeqCst), 1);
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);
    assert!(reauthorized.allows(&document, "phone-a"));
    assert!(reauthorized.allows(&document, "phone-c"));
    assert!(reauthorized.allows(&document, &android_handle));
    assert!(reauthorized.unattended(&document));
}

/// Only a genuine `Missing` secret on an explicitly confirmed first grant without
/// existing signed consent may mint a new Keychain key. Lost keys with saved
/// signed grants, non-canonical existing keys, and errors must never mint.
#[test]
fn only_first_confirmed_grant_without_signed_consent_mints_key() {
    use zerocode_core::agent_emulator::real_android::android_phone_handle;

    let store = Arc::new(CountingSecretStore::default());
    let writer = Seal::with_store(Arc::clone(&store) as Arc<dyn SecretStore>);
    let mut document = crate::settings_runtime::SettingsDocument::default();
    writer
        .allow(&mut document, "TEAM", "phone-a")
        .expect("first grant mints key");
    let first_key = store.inner.secret(SEAL_ACCOUNT).expect("minted key");
    let first_key_str = std::str::from_utf8(&first_key).expect("utf-8");
    assert!(is_valid_key(first_key_str));
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);

    // Delete the Keychain secret while a signed grant remains in settings.
    store.inner.delete(SEAL_ACCOUNT).expect("deleted");
    let cold = Seal::with_store(Arc::clone(&store) as Arc<dyn SecretStore>);
    store.reset_counts();
    assert_eq!(
        cold.said(&document),
        json!({ "allowedPhones": 0, "unattended": false })
    );
    assert_eq!(store.reads.load(Ordering::SeqCst), 0);
    assert_eq!(
        cold.said_restoring(&document),
        json!({ "allowedPhones": 0, "unattended": false })
    );
    assert_eq!(store.reads.load(Ordering::SeqCst), 1);
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);
    assert_eq!(
        cold.said(&document),
        json!({ "allowedPhones": 0, "unattended": false })
    );
    assert_eq!(store.reads.load(Ordering::SeqCst), 1);

    let saved = document.clone();
    assert!(cold.allow(&mut document, "TEAM", "phone-b").is_err());
    assert!(
        cold.allow_android(&mut document, &android_phone_handle("SYNTH01"))
            .is_err()
    );
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);
    assert_eq!(store.deletes.load(Ordering::SeqCst), 0);
    assert!(store.inner.secret(SEAL_ACCOUNT).is_none());
    assert_eq!(
        document.emulator_real_phone_consent,
        saved.emulator_real_phone_consent
    );

    // A non-canonical existing key in the store must never be overwritten even on an empty document.
    store
        .inner
        .write(SEAL_ACCOUNT, b"not-a-canonical-uuid")
        .expect("seeded non-canonical");
    let mut empty = crate::settings_runtime::SettingsDocument::default();
    let cold_bad = Seal::with_store(Arc::clone(&store) as Arc<dyn SecretStore>);
    store.reset_counts();
    assert!(cold_bad.allow(&mut empty, "TEAM", "phone-a").is_err());
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);
    assert_eq!(store.deletes.load(Ordering::SeqCst), 0);
    assert_eq!(
        store.inner.secret(SEAL_ACCOUNT).as_deref(),
        Some(b"not-a-canonical-uuid".as_slice())
    );
    assert!(empty.emulator_real_phone_consent.is_empty());

    // After revocation and genuine Missing, a confirmed first grant can create a fresh key,
    // even if a file-only non-tag string ("true") had been injected into settings.
    store.inner.delete(SEAL_ACCOUNT).expect("deleted");
    withdraw(&mut document);
    document
        .emulator_real_phone_consent
        .insert("phone-fake".to_string(), "true".to_string());
    let fresh = Seal::with_store(Arc::clone(&store) as Arc<dyn SecretStore>);
    store.reset_counts();
    fresh
        .allow(&mut document, "TEAM", "phone-a")
        .expect("fresh first grant");
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
    assert!(fresh.allows(&document, "phone-a"));
    assert!(!fresh.allows(&document, "phone-fake"));
}

/// Empty consent, file-only fake grants, or empty unattended strings must
/// short-circuit without touching the Keychain.
#[test]
fn empty_unattended_or_empty_consent_avoids_keychain_reads() {
    let store = Arc::new(CountingSecretStore::default());
    let writer = Seal::with_store(Arc::clone(&store) as Arc<dyn SecretStore>);
    let mut document = crate::settings_runtime::SettingsDocument::default();
    writer
        .allow(&mut document, "TEAM", "phone-a")
        .expect("seeded consent");

    let cold = Seal::with_store(Arc::clone(&store) as Arc<dyn SecretStore>);
    store.reset_counts();
    assert!(!cold.unattended(&document));
    assert_eq!(
        store.reads.load(Ordering::SeqCst),
        0,
        "empty unattended string must not trigger a seal read"
    );
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);

    let empty = crate::settings_runtime::SettingsDocument::default();
    assert_eq!(cold.allowed_phones(&empty), 0);
    assert!(!cold.unattended(&empty));
    assert_eq!(
        cold.said(&empty),
        json!({ "allowedPhones": 0, "unattended": false })
    );
    assert_eq!(
        cold.said_restoring(&empty),
        json!({ "allowedPhones": 0, "unattended": false })
    );
    assert_eq!(store.reads.load(Ordering::SeqCst), 0);
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);

    let mut fake_only = crate::settings_runtime::SettingsDocument::default();
    fake_only
        .emulator_real_phone_consent
        .insert("phone-a".to_string(), "true".to_string());
    fake_only.emulator_real_phone_unattended = "true".to_string();
    assert_eq!(
        cold.said(&fake_only),
        json!({ "allowedPhones": 0, "unattended": false })
    );
    assert_eq!(
        cold.said_restoring(&fake_only),
        json!({ "allowedPhones": 0, "unattended": false })
    );
    assert_eq!(store.reads.load(Ordering::SeqCst), 0);
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);

    let orphan_unattended = crate::settings_runtime::SettingsDocument {
        emulator_real_phone_unattended: "a".repeat(64),
        ..Default::default()
    };
    assert_eq!(
        cold.said(&orphan_unattended),
        json!({ "allowedPhones": 0, "unattended": false })
    );
    assert_eq!(
        cold.said_restoring(&orphan_unattended),
        json!({ "allowedPhones": 0, "unattended": false })
    );
    assert_eq!(store.reads.load(Ordering::SeqCst), 0);
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);
}

/// Passive device listing (iOS `wda::overlay_with` and Android
/// `android::phone::overlay_with`), agent consent checks and background checks
/// never trigger interactive Keychain reads or writes on a cold Seal, fail
/// closed while preserving saved grants, recover valid grants (ignoring
/// forged entries) via explicit `said`, and allow revocation even without
/// Keychain access.
#[test]
fn passive_listing_never_reads_keychain_cold_and_uses_cache_after_explicit_read() {
    use crate::credential_store::{SecretOperation, SecretStoreErrorKind};
    use zerocode_core::agent_emulator::physical::{
        ANDROID_PHONE_REASON, ANDROID_REASON, IPHONE_REASON, LinkState, PhysicalDevice,
        REAL_PHONE_REASON,
    };
    use zerocode_core::computer_use::EmulatorPlatform;

    let store = Arc::new(CountingSecretStore::default());
    let writer = Seal::with_store(Arc::clone(&store) as Arc<dyn SecretStore>);
    let mut document = crate::settings_runtime::SettingsDocument::default();
    writer
        .allow(&mut document, "TEAM", "phone-ios-1")
        .expect("allow ios");
    writer
        .allow_android(&mut document, "phone-android-1")
        .expect("allow android");
    document.emulator_real_phone_unattended = writer
        .sealed(Said::Unattended, "TEAM", ALL_PHONES)
        .expect("seal unattended");
    document
        .emulator_real_phone_consent
        .insert("phone-forged-hex".to_string(), "f".repeat(64));
    document
        .emulator_real_phone_consent
        .insert("phone-forged-word".to_string(), "true".to_string());
    let saved_consent = document.emulator_real_phone_consent.clone();

    let cold = Seal::with_store(Arc::clone(&store) as Arc<dyn SecretStore>);
    store.reset_counts();

    let mut ios_rows = vec![
        PhysicalDevice {
            platform: EmulatorPlatform::Ios,
            device: Some("phone-ios-1".to_string()),
            setup: None,
            name: "Synthetic iPhone".to_string(),
            model: None,
            state: LinkState::Connected,
            drivable: false,
            reason: IPHONE_REASON,
        },
        PhysicalDevice {
            platform: EmulatorPlatform::Ios,
            device: Some("phone-forged-hex".to_string()),
            setup: None,
            name: "Forged iPhone".to_string(),
            model: None,
            state: LinkState::Connected,
            drivable: false,
            reason: IPHONE_REASON,
        },
    ];
    let mut android_rows = vec![PhysicalDevice {
        platform: EmulatorPlatform::Android,
        device: Some("phone-android-1".to_string()),
        setup: None,
        name: "Synthetic Pixel".to_string(),
        model: None,
        state: LinkState::Connected,
        drivable: false,
        reason: ANDROID_REASON,
    }];

    overlay_with(&mut ios_rows, Some(&document), &cold, |_| true);
    crate::emulator::android::phone::overlay_with(&mut android_rows, Some(&document), &cold);
    assert!(!cold.allows(&document, "phone-ios-1"));
    assert!(!cold.allows(&document, "phone-android-1"));
    assert!(!cold.unattended(&document));
    assert!(cold.card_needed(&document, "TEAM", "phone-ios-1"));
    assert!(!ios_rows[0].drivable);
    assert!(!ios_rows[1].drivable);
    assert!(!android_rows[0].drivable);
    assert_eq!(
        cold.said(&document),
        json!({ "allowedPhones": 0, "unattended": false })
    );
    assert_eq!(store.reads.load(Ordering::SeqCst), 0);
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);
    assert_eq!(store.standings.load(Ordering::SeqCst), 0);
    assert_eq!(store.deletes.load(Ordering::SeqCst), 0);
    assert_eq!(document.emulator_real_phone_consent, saved_consent);

    // Explicit visible settings entrypoint warms the in-memory seal cache once
    // and recovers valid iOS, Android and unattended grants while ignoring forged ones.
    assert_eq!(
        cold.said_restoring(&document),
        json!({ "allowedPhones": 2, "unattended": true })
    );
    assert_eq!(store.reads.load(Ordering::SeqCst), 1);
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);
    store.reset_counts();

    overlay_with(&mut ios_rows, Some(&document), &cold, |_| true);
    crate::emulator::android::phone::overlay_with(&mut android_rows, Some(&document), &cold);
    assert!(cold.allows(&document, "phone-ios-1"));
    assert!(cold.allows(&document, "phone-android-1"));
    assert!(!cold.allows(&document, "phone-forged-hex"));
    assert!(!cold.allows(&document, "phone-forged-word"));
    assert!(cold.unattended(&document));
    assert!(!cold.card_needed(&document, "TEAM", "phone-ios-1"));
    assert!(ios_rows[0].drivable);
    assert_eq!(ios_rows[0].reason, REAL_PHONE_REASON);
    assert!(!ios_rows[1].drivable);
    assert!(android_rows[0].drivable);
    assert_eq!(android_rows[0].reason, ANDROID_PHONE_REASON);
    assert_eq!(store.reads.load(Ordering::SeqCst), 0);
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);

    // Revocation succeeds even when Keychain access is denied, without writes/deletes.
    store
        .inner
        .fail(SecretOperation::Read, SecretStoreErrorKind::AccessDenied);
    store
        .inner
        .fail(SecretOperation::Write, SecretStoreErrorKind::AccessDenied);
    store
        .inner
        .fail(SecretOperation::Delete, SecretStoreErrorKind::AccessDenied);
    withdraw(&mut document);
    ios_rows[0].drivable = false;
    android_rows[0].drivable = false;
    overlay_with(&mut ios_rows, Some(&document), &cold, |_| true);
    crate::emulator::android::phone::overlay_with(&mut android_rows, Some(&document), &cold);
    assert!(!ios_rows[0].drivable);
    assert!(!android_rows[0].drivable);
    assert!(!cold.allows(&document, "phone-ios-1"));
    assert!(!cold.unattended(&document));
    assert_eq!(
        cold.said(&document),
        json!({ "allowedPhones": 0, "unattended": false })
    );
    assert_eq!(
        cold.said_restoring(&document),
        json!({ "allowedPhones": 0, "unattended": false })
    );
    assert_eq!(store.reads.load(Ordering::SeqCst), 0);
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);
    assert_eq!(store.deletes.load(Ordering::SeqCst), 0);
}

#[test]
fn match_app_in_devicectl_json_ranks_exact_before_substring_and_handles_korean() {
    let raw = r#"{
        "result": {
            "apps": [
                {"name": "", "bundleIdentifier": "com.example.empty"},
                {"name": "InternalOnly", "bundleIdentifier": ""},
                {"name": "배달의민족 사장님", "bundleIdentifier": "com.example.baedal.owner"},
                {"name": "배달의민족", "bundleIdentifier": "com.jawebs.baedal"},
                {"name": "Safari", "bundleIdentifier": "com.apple.mobilesafari"},
                {"name": "Mini Safari Guide", "bundleIdentifier": "com.example.safari.guide"}
            ]
        }
    }"#;

    let baedal = match_app_in_devicectl_json(raw, Some("배달의민족"));
    assert_eq!(
        baedal,
        vec![
            ("배달의민족".to_string(), "com.jawebs.baedal".to_string()),
            (
                "배달의민족 사장님".to_string(),
                "com.example.baedal.owner".to_string()
            ),
        ]
    );

    let safari = match_app_in_devicectl_json(raw, Some("safari"));
    assert_eq!(
        safari,
        vec![
            ("Safari".to_string(), "com.apple.mobilesafari".to_string()),
            (
                "Mini Safari Guide".to_string(),
                "com.example.safari.guide".to_string()
            ),
        ]
    );

    let by_bundle = match_app_in_devicectl_json(raw, Some("COM.JAWEBS.BAEDAL"));
    assert_eq!(
        by_bundle,
        vec![("배달의민족".to_string(), "com.jawebs.baedal".to_string())]
    );

    let all = match_app_in_devicectl_json(raw, None);
    assert_eq!(all.len(), 4);
}

#[test]
fn app_list_cache_serves_within_ttl_and_expires_after_ten_minutes() {
    let mut cache = AppListCache::new(APP_CACHE_TTL);
    let t0 = Instant::now();
    let sample = vec![("배달의민족".to_string(), "com.jawebs.baedal".to_string())];

    assert!(cache.get("phone-0123456789ab", t0).is_none());
    cache.insert("phone-0123456789ab", sample.clone(), t0);
    assert_eq!(
        cache.get("phone-0123456789ab", t0 + Duration::from_secs(599)),
        Some(sample.as_slice())
    );
    assert!(
        cache
            .get("phone-0123456789ab", t0 + Duration::from_secs(600))
            .is_none()
    );
}
