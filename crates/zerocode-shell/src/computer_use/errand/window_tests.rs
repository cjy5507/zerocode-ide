//! A walk that names its app's window (`walk --window-id`), down the window's
//! own goal road: the words the CLI reads, `run_goal`, a judge across a real
//! socket, and one app that holds two windows — the person's own, and the one
//! the walk was given. Every line the walk sends is read here by the window it
//! would reach, resolved as the helper resolves it: the window the line names,
//! the one its mark was read from, or — a line that says neither — the one the
//! app holds focused.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::PoisonError;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Map, Value, json};
use zerocode_core::computer_recipe::RecipeTool;
use zerocode_core::computer_use::{ComputerMethod, parse_command, walk_words};
use zerocode_core::jev::DESKTOP;
use zerocode_core::screen_action::{DONE, GIVE_UP};
use zerocode_hookd::TeamAnswer;

use super::chrome_tests::{Acme, QUERY, RESULTS, SUBMIT, Stage, acme_road};
use super::desk::{Aim, GoalWorld};
use super::live::{Doorway, LiveJudge};
use super::value::LiveWriter;
use super::value::tests::store;
use super::{Seen, World};
use crate::agent_tools_runtime::{RecipeRoads, computer_cli_error, run_goal};
use crate::computer_use::recipe_run::LiveDesk;
use crate::systemone::tests::{ANSWERING_VERSION, Endpoint};

const APP: &str = "Google Chrome";
/// The person's own window of the app.
const THEIRS: u64 = 71;
/// The window the walk is given.
const NAMED: u64 = 72;
/// What the look says the page is called: the person's to know, not a log's.
const TITLE: &str = "Marketplace home";
/// The page's button that opens its search field.
const BUTTON: &str = "검색";

/// What the named window comes to under the walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Comes {
    /// It stays, whatever window has the focus.
    Stands,
    /// It is gone from the `n`th line of this verb on, which finds it so.
    Closes(ComputerMethod, usize),
    /// It closed, or only moved, while the first line of this verb ran: the
    /// helper has one word for both.
    Stale { under: ComputerMethod, closed: bool },
    /// Every look is answered with the person's window, whatever it named.
    AnswersForTheirs,
    /// Every look is answered without saying whose window it is.
    AnswersUnnamed,
    /// Its page changes between a look and the press judged on it, so the
    /// mark is no longer the control it was drawn on.
    ChangesUnderAPress,
    /// The page a press asked for is the `n`th read of the window after it:
    /// until then the window reads as it did.
    AnswersThePressLate(usize),
}

/// One line the walk sent.
struct Sent {
    argv: Vec<String>,
    /// The window it reached: none for a wait, which touches none.
    window: Option<u64>,
    /// Whether the line said which window itself, by number or by a mark's
    /// look, rather than leaving it to the focus.
    said_which: bool,
}

/// One app with two windows, as the walk's road meets it.
struct Windows {
    theirs: Rc<RefCell<Acme>>,
    named: Rc<RefCell<Acme>>,
    /// The window the app holds focused.
    focused: u64,
    /// The person takes the focus to their window after this many looks.
    leaves_after: usize,
    comes: Comes,
    closed: bool,
    /// The window each look was of, by the look's id.
    looks: BTreeMap<String, u64>,
    sent: Vec<Sent>,
}

impl Windows {
    /// The two windows, the focus on the person's once the walk has looked
    /// `leaves_after` times — from the start when that is none.
    fn new(leaves_after: usize, comes: Comes) -> Self {
        let page = |window: u64| {
            let page = Acme::new();
            page.borrow_mut().window = window;
            page
        };
        Self {
            theirs: page(THEIRS),
            named: page(NAMED),
            focused: if leaves_after == 0 { THEIRS } else { NAMED },
            leaves_after,
            comes,
            closed: false,
            looks: BTreeMap::new(),
            sent: Vec::new(),
        }
    }

    /// The window a line reaches, and whether the line itself says so.
    fn reached_by(&self, method: ComputerMethod, params: &Value) -> (Option<u64>, bool) {
        if method == ComputerMethod::Wait {
            return (None, false);
        }
        // It takes an app and no window: the helper raises the one the app
        // lists first.
        if method == ComputerMethod::Activate {
            return (Some(THEIRS), false);
        }
        let by_look = || self.looks.get(params.get("look")?.as_str()?).copied();
        let said = params
            .get("windowId")
            .and_then(Value::as_u64)
            .or_else(by_look);
        (said.or(Some(self.focused)), said.is_some())
    }

    fn answer(&mut self, argv: &[String]) -> TeamAnswer {
        // Every line the walk sends must be one the door reads.
        let command = parse_command(argv)
            .unwrap_or_else(|why| panic!("the door cannot read the walk's line {argv:?}: {why}"));
        let method = command.method;
        let before = self.lines(&argv[0]).count();
        self.closed |= self.comes == Comes::Closes(method, before + 1);
        let (window, said_which) = self.reached_by(method, &command.params);
        self.sent.push(Sent {
            argv: argv.to_vec(),
            window,
            said_which,
        });
        if self.closed && window == Some(NAMED) {
            // A `wait-for` looks for a window that is not there until its time
            // is up; every other verb says so at once — by its code only to a
            // caller that asked for JSON, as the door prints it.
            let code = if method == ComputerMethod::WaitFor {
                "timeout"
            } else {
                "window_not_found"
            };
            return computer_cli_error(
                command.json,
                code,
                "app 'Google Chrome' has no on-screen window",
            );
        }
        if let Comes::Stale { under, closed } = self.comes
            && under == method
            && before == 0
        {
            self.closed = closed;
            return computer_cli_error(
                command.json,
                "window_stale",
                "the background target window is no longer available",
            );
        }
        if self.comes == Comes::ChangesUnderAPress && method == ComputerMethod::Click {
            return computer_cli_error(
                command.json,
                "element_not_found",
                "the element is no longer the control its mark was drawn on",
            );
        }
        if let Comes::AnswersThePressLate(nth) = self.comes
            && self
                .sent
                .iter()
                .rposition(|sent| sent.argv[0] == "click")
                .is_some_and(|press| {
                    let since = self.sent[press..].iter();
                    since.filter(|sent| sent.argv[0] == "observe").count() >= nth
                })
        {
            self.named.borrow_mut().stage = Stage::Results;
        }
        if method == ComputerMethod::Activate {
            self.focused = THEIRS;
        }
        let moves_only = matches!(
            method,
            ComputerMethod::Wait
                | ComputerMethod::Activate
                | ComputerMethod::Scroll
                | ComputerMethod::Hotkey
        ) || command.params["key"] == "tab";
        if moves_only {
            return ok(&json!({ "action": {
                "delivery": "delivered_unverified",
                "background": { "requested": true, "foregroundUnchanged": true },
            } }));
        }
        let shown = match self.comes {
            Comes::AnswersForTheirs if method == ComputerMethod::Observe => THEIRS,
            _ => window.expect("a line at a window"),
        };
        let page = if shown == NAMED {
            &self.named
        } else {
            &self.theirs
        };
        let answer = acme_road(page)(RecipeTool::Computer, argv, argv);
        if method == ComputerMethod::Observe {
            self.looked(&answer, shown)
        } else {
            answer
        }
    }

    /// A look's answer as the walk gets it: its id kept with the window it was
    /// of, and no text in its tree, so the walk reads that beside it.
    fn looked(&mut self, answer: &TeamAnswer, window: u64) -> TeamAnswer {
        let mut said: Value = serde_json::from_str(&answer.stdout).expect("a look's answer");
        let result = &mut said["result"];
        let look = result["marks"]["lookId"].as_str().expect("a look's id");
        self.looks.insert(look.to_string(), window);
        let tree = result["tree"].as_object_mut().expect("a tree");
        tree.remove("text");
        if self.comes == Comes::AnswersUnnamed {
            tree.remove("window");
            let marks = result["marks"].as_object_mut().expect("marks");
            marks.remove("windowId");
        }
        if self.lines("observe").count() == self.leaves_after {
            self.focused = THEIRS;
        }
        TeamAnswer {
            exit_code: 0,
            stdout: said.to_string(),
            stderr: String::new(),
        }
    }

    fn lines<'a>(&'a self, verb: &'a str) -> impl Iterator<Item = &'a Sent> {
        self.sent.iter().filter(move |sent| sent.argv[0] == verb)
    }

    /// The lines as they were sent, a look's id — new on every look — as
    /// `<look>`.
    fn script(&self) -> Vec<String> {
        self.sent
            .iter()
            .map(|sent| {
                sent.argv
                    .iter()
                    .map(|word| {
                        if self.looks.contains_key(word) {
                            "<look>"
                        } else {
                            word
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }

    /// Every line that reads or acts said the named window itself, and the
    /// person's was not touched.
    fn kept_to_the_named_window(&self, case: &str) {
        for sent in self.sent.iter().filter(|sent| sent.window.is_some()) {
            assert!(
                sent.said_which && sent.window == Some(NAMED),
                "{case}: a line reached window {:?}, by {}: {:?}",
                sent.window,
                if sent.said_which {
                    "its own words"
                } else {
                    "the app's focus"
                },
                sent.argv
            );
        }
        assert!(
            self.theirs.borrow().calls.is_empty(),
            "{case}: the person's window was reached: {:?}",
            self.theirs.borrow().calls
        );
    }
}

fn ok(result: &Value) -> TeamAnswer {
    TeamAnswer {
        exit_code: 0,
        stdout: json!({ "ok": true, "result": result }).to_string(),
        stderr: String::new(),
    }
}

/// A judge's endpoint that answers `script` in turn, passing over a word its
/// question does not offer, and gives up when the script is spent.
fn following(script: Vec<String>) -> Endpoint {
    let at = AtomicUsize::new(0);
    let judging = move |request: &str| {
        let sent: Value = request
            .split("\r\n\r\n")
            .nth(1)
            .and_then(|body| serde_json::from_str(body).ok())
            .unwrap_or(Value::Null);
        let mut answers = Map::new();
        for (name, question) in sent["questions"].as_object().into_iter().flatten() {
            let answer = if question["type"] == json!("noul") {
                json!({ "type": "noul", "noul": 0.02 })
            } else {
                let offered: Vec<&String> = question["criteria"]
                    .as_object()
                    .map(|criteria| criteria.keys().collect())
                    .unwrap_or_default();
                let choice = if name == "action" {
                    loop {
                        match script.get(at.fetch_add(1, Ordering::SeqCst)) {
                            Some(word) if offered.contains(&word) => break word.as_str(),
                            Some(_) => {}
                            None => break GIVE_UP,
                        }
                    }
                } else {
                    offered.first().map_or("", |option| option.as_str())
                };
                #[allow(clippy::cast_precision_loss)]
                let rest = 0.1 / offered.len().saturating_sub(1).max(1) as f64;
                let lead = if offered.len() == 1 { 1.0 } else { 0.9 };
                let probabilities: Map<String, Value> = offered
                    .iter()
                    .map(|option| {
                        let share = if option.as_str() == choice {
                            lead
                        } else {
                            rest
                        };
                        ((*option).clone(), json!(share))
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
    Endpoint::answering_in_turn(&["HTTP/1.1 200 OK"], judging, 0)
}

/// What the page's walk does, in order: a scroll, the search the goal asks
/// for, and in the middle of it a Tab where the walk is offered one.
fn searching(desk: &Windows) -> Vec<String> {
    let button = format!("mark:{}", desk.named.borrow().mark(BUTTON));
    ["scroll_down", &button, "focus_next", "type_text", SUBMIT]
        .into_iter()
        .map(str::to_string)
        .collect()
}

/// One walk over `desk` as `zerocode-computer walk` takes it, with `words`
/// after its app, its goal and its condition: its answer's result, and every
/// option its judge was offered.
fn walk(desk: &mut Windows, words: &[&str], script: Vec<String>) -> (Value, BTreeSet<String>) {
    let _hand = crate::tests::computer_desktop_wait::ONE_HAND
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let home = tempfile::tempdir().expect("a zo home");
    let work = home.path().join("work");
    std::fs::create_dir_all(&work).expect("a workspace");
    let settings = home.path().join("settings.json");
    std::fs::write(
        &settings,
        zerocode_core::jev::fixtures::selected(json!({ "smart": {
            (DESKTOP.setting): "on",
            "jev": { "workspaces": [work.display().to_string()] },
        } }))
        .to_string(),
    )
    .expect("zo's settings");
    let argv: Vec<String> = [
        "walk",
        "--app",
        APP,
        "--goal",
        "여성 반지갑을 검색한다",
        "--until",
        RESULTS,
        "--value",
        QUERY,
        "--steps",
        "8",
        "--json",
    ]
    .iter()
    .chain(words)
    .map(|word| (*word).to_string())
    .collect();
    let command = parse_command(&argv).unwrap_or_else(|why| panic!("{argv:?}: {why}"));
    let jev = following(script);
    let answer = run_goal(
        &command,
        60_000,
        None,
        Some(&work),
        RecipeRoads::new(
            |_: RecipeTool, argv: &[String], _: &[String]| desk.answer(argv),
            |_: &[String], _: &[String], _: &TeamAnswer| {},
            |_| {},
            |_| {},
        ),
        || -> LiveDesk { unreachable!("a walk at an app reads no pane's page") },
        None,
        LiveWriter::at("http://127.0.0.1:1/v1/messages", store(false)),
        Some(LiveJudge::at(
            &jev.base(),
            "test-key",
            Doorway {
                settings: Some(settings),
                workspace: Some(work.clone()),
                seat: &DESKTOP,
            },
        )),
    );
    let said: Value = serde_json::from_str(&answer.stdout).unwrap_or_else(|why| {
        panic!(
            "the walk's answer ({why}): {} {}",
            answer.stdout, answer.stderr
        )
    });
    let offered = jev
        .asked()
        .iter()
        .filter_map(|request| serde_json::from_str::<Value>(request.split("\r\n\r\n").nth(1)?).ok())
        .filter_map(|body| {
            let criteria = body["questions"]["action"]["criteria"].as_object()?;
            Some(criteria.keys().cloned().collect::<Vec<_>>())
        })
        .flatten()
        .collect();
    (said["result"].clone(), offered)
}

fn last_row(said: &Value) -> &Value {
    said[walk_words::ROWS]
        .as_array()
        .and_then(|rows| rows.last())
        .unwrap_or_else(|| panic!("the walk wrote a row: {said}"))
}

/// The measured walk (2026-12-22): the app holds the person's window focused,
/// and a walk that was given another read theirs. Given a window, every line
/// it reads or acts by says that window itself — the look, the text beside it,
/// the `--until` check, a scroll, a Tab, a press, an entry and its Return —
/// whether the focus was the person's from the start or became theirs under
/// the walk. The answer says which window it walked, by its number and not
/// its title.
#[test]
fn a_walk_given_a_window_reads_and_acts_on_that_window_alone() {
    for leaves_after in [0, 2] {
        let case = format!("the focus theirs after {leaves_after} looks");
        let mut desk = Windows::new(leaves_after, Comes::Stands);
        let script = searching(&desk);
        let (said, offered) = walk(&mut desk, &["--window-id", "72", "--background"], script);
        desk.kept_to_the_named_window(&case);
        assert_eq!(said[walk_words::REACHED], true, "{case}: {said}");
        assert_eq!(desk.focused, THEIRS, "{case}: the focus is the person's");
        let mut sent: BTreeSet<&str> = desk.sent.iter().map(|sent| sent.argv[0].as_str()).collect();
        for verb in [
            "observe",
            "read",
            "wait-for",
            "scroll",
            "click",
            "set-value",
            "press-key",
        ] {
            assert!(sent.remove(verb), "{case}: the walk sent no `{verb}`");
        }
        assert!(sent.is_empty(), "{case}: verbs nobody looked at: {sent:?}");
        // A Tab is offered on a Mac; elsewhere a background walk has none.
        let tabs = desk
            .lines("press-key")
            .filter(|sent| sent.argv.iter().any(|word| word == "tab"));
        assert_eq!(
            tabs.count(),
            usize::from(offered.contains("focus_next")),
            "{case}"
        );
        assert_eq!(said[walk_words::WINDOW_ID], NAMED, "{case}: {said}");
        assert!(!said.to_string().contains(TITLE), "{case}: {said}");
    }
}

/// These are the lines of a walk that names only its app, word for word, and
/// its answer names no window. The check for its words and the look the next
/// step takes are one read of the window, read once more after the scroll that
/// left it as it was; `wait-for` says only that the words stand.
#[test]
fn a_walk_that_names_only_its_app_reads_its_window_once_between_acts() {
    let mut desk = Windows::new(usize::MAX, Comes::Stands);
    let button = desk.named.borrow().mark(BUTTON);
    let script = searching(&desk)
        .into_iter()
        .filter(|word| word != "focus_next")
        .collect();
    let (said, _) = walk(&mut desk, &["--background"], script);
    assert_eq!(said[walk_words::REACHED], true, "{said}");
    assert!(said.get("windowId").is_none(), "{said}");
    let look = [
        format!("observe --app {APP} --marks --no-screenshot --json --background --text {RESULTS}"),
        format!("read --app {APP} --json --background"),
    ];
    let field = desk
        .lines("set-value")
        .next()
        .and_then(|sent| sent.argv.get(2).cloned())
        .expect("an entry by its mark");
    let scroll = format!(
        "scroll --app {APP} --window-id {NAMED} --x 640 --y 400 --direction down --no-screenshot --json --background"
    );
    let mut lines = look.to_vec();
    lines.push(scroll);
    lines.extend(look.clone());
    lines.extend(look.clone());
    for act in [
        format!("click --mark {button} --look <look> --json --background"),
        format!("set-value --mark {field} --look <look> --value {QUERY} --json --background"),
        format!(
            "press-key --app {APP} --window-id {NAMED} --key Return --no-screenshot --json --background"
        ),
    ] {
        lines.push(act);
        lines.extend(look.clone());
    }
    lines.push(format!(
        "wait-for --app {APP} --text {RESULTS} --timeout-ms {} --background",
        zerocode_core::computer_use::FLOW_BASELINE_PROBE_MS
    ));
    assert_eq!(desk.script(), lines);
}

/// A window nothing happened in is the screen it was, though each look writes
/// its own id into the command it offers for a field, and every Chrome window
/// has one, its address bar: a press that left it so is not offered again, and
/// the second such press ends the walk.
#[test]
fn a_window_that_stands_still_is_offered_no_press_twice_and_ends_the_walk() {
    let mut desk = Windows::new(usize::MAX, Comes::Stands);
    let mark = |link: &str| desk.named.borrow().mark(link).to_string();
    let (home, style) = (mark("홈"), mark("스타일"));
    let script = [&home, &home, &style, &style, &home, &style]
        .map(|mark| format!("mark:{mark}"))
        .to_vec();
    let (said, _) = walk(&mut desk, &["--background"], script);
    let pressed: Vec<&String> = desk.lines("click").map(|sent| &sent.argv[2]).collect();
    assert_eq!(pressed, [&home, &style], "{said}");
    assert_eq!(
        last_row(&said)[walk_words::OUTCOME],
        walk_words::STUCK,
        "{said}"
    );
}

/// The page a link leads to comes when its site sends it — one site in ten
/// took over half a second (2026-12-23) — and until then the window reads as
/// it did, with no word of a page on its way. The walk reads on until it comes
/// and asks its judge about that page, never again about the one it left.
#[test]
fn a_links_page_that_is_late_is_waited_for_before_the_judge_is_asked() {
    let mut desk = Windows::new(usize::MAX, Comes::AnswersThePressLate(6));
    let mark = |link: &str| format!("mark:{}", desk.named.borrow().mark(link));
    let script = vec![mark("지갑"), mark("스타일")];
    let (said, _) = walk(&mut desk, &["--background"], script);
    assert_eq!(said[walk_words::REACHED], true, "{said}");
    assert_eq!(desk.lines("click").count(), 1, "{said}");
}

/// The same for a walk that names no words to stop at, whose next look is all
/// that reads the window.
#[test]
fn a_look_after_a_links_press_is_of_the_page_it_leads_to() {
    let mut desk = Windows::new(usize::MAX, Comes::AnswersThePressLate(6));
    let link = desk.named.borrow().mark("지갑");
    let mut road = |_: RecipeTool, argv: &[String], _: &[String]| desk.answer(argv);
    let aim = Aim::App { name: APP.into() };
    let mut world =
        GoalWorld::new(&mut road, aim, Seen::default(), None, 60_000, 0).background(true);
    let was = world.look().expect("the page");
    assert!(world.press(link));
    let now = world.look().expect("the page it leads to");
    assert!(!was.same_as(&now), "{:?}", now.shows);
}

/// The judge may say `done` while the page is still drawing the words the walk
/// was told to stop at: the walk reads on until they come.
#[test]
fn words_that_come_after_the_judge_says_done_end_the_walk_reached() {
    let mut desk = Windows::new(usize::MAX, Comes::AnswersThePressLate(6));
    let button = format!("mark:{}", desk.named.borrow().mark(BUTTON));
    let (said, _) = walk(&mut desk, &["--background"], vec![button, DONE.to_string()]);
    assert_eq!(said[walk_words::REACHED], true, "{said}");
    assert_eq!(last_row(&said)[walk_words::CHOSEN], DONE, "{said}");
    assert_eq!(desk.lines("click").count(), 1, "{said}");
}

/// The named window goes at every point it can: before the walk's first look,
/// before a later one, and between a look and what was judged on it — a
/// scroll, a press, an entry, a Return. The act that found it gone is the
/// walk's last, and a check that did is followed by the look that says so; the
/// walk says it by a reason of its own, and the person's window is never the
/// next one.
#[test]
fn a_walk_whose_window_closes_ends_there_and_goes_to_no_other() {
    for (method, nth) in [
        (ComputerMethod::Observe, 1),
        (ComputerMethod::Observe, 2),
        (ComputerMethod::Scroll, 1),
        (ComputerMethod::Click, 1),
        (ComputerMethod::SetValue, 1),
        (ComputerMethod::PressKey, 1),
    ] {
        let verb = method.verb_name();
        let case = format!("gone at `{verb}` number {nth}");
        let mut desk = Windows::new(0, Comes::Closes(method, nth));
        let mut script = searching(&desk);
        script.retain(|word| word != "focus_next");
        let (said, _) = walk(&mut desk, &["--window-id", "72", "--background"], script);
        desk.kept_to_the_named_window(&case);
        let looked = usize::from(method == ComputerMethod::Observe);
        assert_eq!(
            desk.lines(verb).count(),
            nth + looked,
            "{case}: {:?}",
            desk.script()
        );
        let last = desk.sent.last().expect("a line");
        assert_eq!(last.argv[0], verb, "{case}: {:?}", desk.script());
        let row = last_row(&said);
        assert_eq!(
            row[walk_words::REASON],
            walk_words::WINDOW_LOST,
            "{case}: {said}"
        );
        if method == ComputerMethod::Observe {
            assert_eq!(row[walk_words::OUTCOME], walk_words::NO_LOOK, "{case}");
        } else {
            assert_eq!(row[walk_words::PRESSED], false, "{case}: {said}");
        }
        assert_eq!(said[walk_words::REACHED], false, "{case}: {said}");
        assert_eq!(said[walk_words::WINDOW_ID], NAMED, "{case}: {said}");
    }
}

/// The helper's word for a window that closed under a request is also its word
/// for one that moved (`window_stale`), so the walk looks at that window once
/// more before it says which: gone, by the reason of its own, and that look is
/// the walk's last line. Moved, a press or an entry that sent nothing is chosen
/// afresh on a new look, once, and a check's look is taken again by the next
/// step. Any other line ends the walk with the refusal it always gave.
#[test]
fn a_window_that_closes_under_a_line_is_told_from_one_that_moved() {
    for under in [
        ComputerMethod::Observe,
        ComputerMethod::Scroll,
        ComputerMethod::Click,
        ComputerMethod::SetValue,
        ComputerMethod::PressKey,
    ] {
        for closed in [true, false] {
            let verb = under.verb_name();
            let case = format!("`{verb}`, closed {closed}");
            let mut desk = Windows::new(0, Comes::Stale { under, closed });
            let mut script = searching(&desk);
            script.retain(|word| word != "focus_next");
            // Scroll, the button, the entry, the Return: the refused one is
            // answered again on the new look.
            let again = match under {
                ComputerMethod::Click => Some(1),
                ComputerMethod::SetValue => Some(2),
                _ => None,
            };
            if let Some(at) = again {
                script.insert(at, script[at].clone());
            }
            let (said, _) = walk(&mut desk, &["--window-id", "72", "--background"], script);
            desk.kept_to_the_named_window(&case);
            if again.is_some() && !closed {
                assert_eq!(said[walk_words::REACHED], true, "{case}: {said}");
                assert_eq!(desk.lines(verb).count(), 2, "{case}: {:?}", desk.script());
                continue;
            }
            if under == ComputerMethod::Observe && !closed {
                assert_eq!(said[walk_words::REACHED], true, "{case}: {said}");
                continue;
            }
            let refused = desk
                .sent
                .iter()
                .position(|sent| sent.argv[0] == verb)
                .unwrap_or_else(|| panic!("{case}: {:?}", desk.script()));
            let after: Vec<&str> = desk.sent[refused + 1..]
                .iter()
                .map(|sent| sent.argv[0].as_str())
                .collect();
            // A look the check could not take leaves it to `wait-for`.
            let want: &[&str] = match under {
                ComputerMethod::Observe => &["wait-for", "observe"],
                _ => &["observe"],
            };
            assert_eq!(after, want, "{case}: {:?}", desk.script());
            let row = last_row(&said);
            assert_eq!(
                row[walk_words::REASON] == walk_words::WINDOW_LOST,
                closed,
                "{case}: {said}"
            );
        }
    }
}

/// A walk that names only its app reads the same refusal by its code: a press
/// its window moved under is chosen afresh on a new look, too.
#[test]
fn a_walk_that_names_only_its_app_chooses_an_unsent_press_afresh() {
    let under = ComputerMethod::Click;
    let closed = false;
    let mut desk = Windows::new(usize::MAX, Comes::Stale { under, closed });
    let mut script = searching(&desk);
    script.retain(|word| word != "focus_next");
    script.insert(1, script[1].clone());
    let (said, _) = walk(&mut desk, &["--background"], script);
    assert_eq!(said[walk_words::REACHED], true, "{said}");
    assert_eq!(desk.lines("click").count(), 2, "{:?}", desk.script());
}

/// A look that answers for another window than the one asked for, or that
/// numbers controls without saying whose they are, is no look of the walk's
/// window: its numbers may be another window's controls, so the walk ends on
/// it with nothing pressed.
#[test]
fn a_look_of_another_window_ends_the_walk_before_anything_is_pressed() {
    for comes in [Comes::AnswersForTheirs, Comes::AnswersUnnamed] {
        let mut desk = Windows::new(0, comes);
        let script = searching(&desk);
        let (said, offered) = walk(&mut desk, &["--window-id", "72", "--background"], script);
        let verbs: Vec<&str> = desk.sent.iter().map(|sent| sent.argv[0].as_str()).collect();
        assert_eq!(
            verbs,
            ["observe", "wait-for", "observe"],
            "{comes:?}: {said}"
        );
        assert!(
            offered.is_empty(),
            "{comes:?}: nothing is judged on that look"
        );
        assert_eq!(said[walk_words::PRESSED], 0, "{comes:?}: {said}");
        assert_eq!(
            last_row(&said)[walk_words::REASON],
            walk_words::WINDOW_LOST,
            "{comes:?}: {said}"
        );
    }
}

/// The page changes inside the named window, and the guards a walk always had
/// hold: a Return is not offered once the field the entry was made in is not
/// the one now showing, and a press the door refuses because its mark is no
/// longer that control is chosen afresh once, and refused again ends the walk.
/// The window is still there, so neither is said to be a window that is gone.
#[test]
fn a_page_that_changes_in_the_named_window_refuses_what_was_judged_on_the_old_one() {
    let given = ["--window-id", "72", "--background"];
    let mut desk = Windows::new(0, Comes::Stands);
    desk.named.borrow_mut().reflows = true;
    let mut script = searching(&desk);
    script.retain(|word| word != "focus_next");
    let (said, offered) = walk(&mut desk, &given, script);
    desk.kept_to_the_named_window("reflowed after the entry");
    assert_eq!(desk.lines("set-value").count(), 1, "{:?}", desk.script());
    assert!(!offered.contains(SUBMIT), "{offered:?}");
    assert_eq!(desk.lines("press-key").count(), 0, "{:?}", desk.script());
    assert_eq!(said[walk_words::REACHED], false, "{said}");
    assert_ne!(last_row(&said)[walk_words::REASON], walk_words::WINDOW_LOST);

    let mut desk = Windows::new(0, Comes::ChangesUnderAPress);
    let button = searching(&desk).remove(1);
    let (said, _) = walk(&mut desk, &given, vec![button; 3]);
    desk.kept_to_the_named_window("changed under a press");
    assert_eq!(desk.lines("click").count(), 2, "{:?}", desk.script());
    assert_eq!(desk.sent.last().expect("a line").argv[0], "click");
    let row = last_row(&said);
    assert_eq!(row[walk_words::PRESSED], false, "{said}");
    assert_eq!(row[walk_words::REASON], walk_words::CONTROL_MOVED, "{said}");
}

/// `--drive` brings the app forward with `activate`, which takes no window
/// and raises the one the app lists first — here the person's. A walk that was
/// given a window sends none: a driven press names its window by its mark, and
/// the helper brings that one forward. A walk that names only its app still
/// activates it, once.
#[test]
fn a_driven_walk_given_a_window_never_activates_the_app() {
    let mut desk = Windows::new(0, Comes::Stands);
    let script = searching(&desk);
    let (said, _) = walk(&mut desk, &["--window-id", "72", "--drive"], script);
    desk.kept_to_the_named_window("driven");
    assert_eq!(said[walk_words::REACHED], true, "{said}");
    for verb in ["click", "set-value", "press-key"] {
        assert!(
            desk.lines(verb)
                .all(|sent| sent.argv.iter().any(|word| word == "--drive")),
            "{:?}",
            desk.script()
        );
    }

    let mut desk = Windows::new(usize::MAX, Comes::Stands);
    let script = searching(&desk);
    walk(&mut desk, &["--drive"], script);
    assert_eq!(desk.lines("activate").count(), 1, "{:?}", desk.script());
}
