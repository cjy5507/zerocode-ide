//! A goal walk over a Chrome window (t-197072). The first question the real
//! walk loop builds over a synthetic Chrome look is taken down the real wire
//! for every judgment provider and for both ways the desktop seat can have
//! been registered, and a browser window's page is offered before the
//! browser's own controls.
//!
//! Nothing here is a person's page: the site is Acme's, the machine is a
//! loopback socket and the keys are fixtures.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use judgment_provider::Provider;
use serde_json::{Map, Value, json};
use zerocode_core::computer_recipe::RecipeTool;
use zerocode_core::computer_use_protocol::marks::ELEMENTS_KEY;
use zerocode_core::jev::door::{self, Refused};
use zerocode_core::jev::{DESKTOP, builtin};
use zerocode_core::screen_action::{ActionAsk, GIVE_UP, MORE_CONTROLS};
use zerocode_hookd::TeamAnswer;

use super::desk::{Aim, GoalWorld};
use super::live::{Doorway, LiveJudge};
use super::tests::{Pen, memory};
use super::{ActionJudge, Branching, Errand, Judged, Mode, Seen, Spent, Walked, Why, run};
use crate::systemone::request_body;
use crate::systemone::tests::{ANSWERING_VERSION, Endpoint};

/// The goal of the walk measured on 2026-12-19, over a site that is Acme's.
const GOAL: &str = "Acme 검색창에 여성 반지갑을 입력하고 Return을 눌러 검색 결과를 연다";

/// The words the page's controls are labelled in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Labels {
    /// Words that share nothing with [`GOAL`], as an icon button's
    /// accessible name often shares nothing with the sentence a person typed.
    English,
    /// Words the goal's own words name: a "검색" button and a "검색어" field.
    Korean,
}

/// One control as the macOS helper's `elements` list carries it: its role,
/// its words and its frame in the window.
struct Face {
    role: &'static str,
    name: String,
    at: (f64, f64, f64, f64),
    /// What a plain text field holds — a field is any face that has this.
    holds: Option<String>,
    /// Whether the element holds the keyboard focus in the look: what the
    /// helper's snapshot names as its `focusedElementId`.
    focus: bool,
}

impl Face {
    fn new(role: &'static str, name: &str, at: (f64, f64, f64, f64)) -> Self {
        Self {
            role,
            name: name.to_string(),
            at,
            holds: None,
            focus: false,
        }
    }

    fn field(name: &str, at: (f64, f64, f64, f64), holds: &str) -> Self {
        Self {
            holds: Some(holds.to_string()),
            ..Self::new("AXTextField", name, at)
        }
    }

    /// The same face, holding the keyboard focus.
    fn focused(mut self) -> Self {
        self.focus = true;
        self
    }
}

/// The browser's own sixteen controls, top to bottom: window buttons, three
/// tabs and the new-tab button, the toolbar with its address field.
fn browser_faces() -> Vec<Face> {
    vec![
        Face::new("AXButton", "닫기", (12.0, 14.0, 14.0, 14.0)),
        Face::new("AXButton", "최소화", (34.0, 14.0, 14.0, 14.0)),
        Face::new("AXButton", "확대/축소", (56.0, 14.0, 14.0, 14.0)),
        Face::new(
            "AXRadioButton",
            "Marketplace home",
            (90.0, 6.0, 200.0, 34.0),
        ),
        Face::new("AXRadioButton", "받은편지함", (296.0, 6.0, 200.0, 34.0)),
        Face::new("AXRadioButton", "문서 편집기", (502.0, 6.0, 200.0, 34.0)),
        Face::new("AXButton", "새 탭", (708.0, 10.0, 28.0, 26.0)),
        Face::new("AXButton", "뒤로", (14.0, 48.0, 32.0, 32.0)),
        Face::new("AXButton", "앞으로", (54.0, 48.0, 32.0, 32.0)),
        Face::new("AXButton", "새로고침", (94.0, 48.0, 32.0, 32.0)),
        Face::field(
            "주소 및 검색창",
            (136.0, 46.0, 780.0, 36.0),
            "https://acme.test/",
        ),
        Face::new("AXButton", "이 탭 북마크하기", (924.0, 50.0, 28.0, 28.0)),
        Face::new("AXButton", "사이드바 열기", (960.0, 50.0, 28.0, 28.0)),
        Face::new("AXButton", "확장 프로그램", (996.0, 50.0, 28.0, 28.0)),
        Face::new("AXButton", "프로필", (1032.0, 50.0, 28.0, 28.0)),
        Face::new(
            "AXButton",
            "Chrome 맞춤설정 및 제어",
            (1068.0, 50.0, 28.0, 28.0),
        ),
    ]
}

/// The page's twenty-one controls, in the order the look numbers them: a
/// header row of seven links, the search field and its button, a row of
/// seven category links and a row of five footer links.
fn page_faces(labels: Labels) -> Vec<Face> {
    let (header, search, searching, categories, footer): (
        [&str; 7],
        &str,
        &str,
        [&str; 7],
        [&str; 5],
    ) = match labels {
        Labels::English => (
            ["Home", "Style", "Shop", "My", "Login", "Wishlist", "Alerts"],
            "Search brands and products",
            "Search",
            [
                "Women", "Men", "Shoes", "Bags", "Wallets", "Watches", "Clothing",
            ],
            ["Brands", "Ranking", "Support", "Notice", "Guide"],
        ),
        Labels::Korean => (
            ["홈", "스타일", "쇼핑", "마이", "로그인", "관심", "알림"],
            "검색어를 입력해주세요",
            "검색",
            ["여성", "남성", "신발", "가방", "지갑", "시계", "의류"],
            ["브랜드", "랭킹", "고객센터", "공지사항", "이용 안내"],
        ),
    };
    let mut faces = Vec::new();
    for (at, name) in header.iter().enumerate() {
        faces.push(Face::new(
            "AXLink",
            name,
            (20.0 + 120.0 * at as f64, 104.0, 100.0, 32.0),
        ));
    }
    faces.push(Face::field(search, (860.0, 102.0, 300.0, 36.0), ""));
    faces.push(Face::new(
        "AXButton",
        searching,
        (1170.0, 102.0, 64.0, 36.0),
    ));
    for (at, name) in categories.iter().enumerate() {
        faces.push(Face::new(
            "AXLink",
            name,
            (20.0 + 130.0 * at as f64, 170.0, 110.0, 32.0),
        ));
    }
    for (at, name) in footer.iter().enumerate() {
        faces.push(Face::new(
            "AXLink",
            name,
            (20.0 + 150.0 * at as f64, 240.0, 130.0, 32.0),
        ));
    }
    faces
}

/// A Chrome window's look, as `observe --marks` answers it.
struct Chrome {
    /// The answer, through the door's envelope as the shim writes it.
    answer: String,
    /// The controls of the browser, by their numbers in the look.
    browser: Vec<usize>,
    /// The controls of the page, by their numbers in the look.
    page: Vec<usize>,
    /// Every control's number by its words.
    named: BTreeMap<String, usize>,
}

impl Chrome {
    fn mark(&self, name: &str) -> usize {
        self.named[name]
    }
}

/// The window Chrome is in: the screen point it sits at and its size.
const WINDOW: (f64, f64, f64, f64) = (40.0, 30.0, 1280.0, 800.0);

/// The look a walk over Chrome gets: the helper's faces, planned and numbered
/// by the window's own marks planner, so the numbers are the ones a real look
/// hands out.
fn chrome(labels: Labels) -> Chrome {
    let elements = |faces: &[Face], from: usize, context: &str| -> Vec<Value> {
        faces
            .iter()
            .enumerate()
            .map(|(at, face)| {
                let mut element = json!({
                    "index": from + at, "role": face.role, "name": face.name,
                    "actions": ["AXPress"], "traits": [],
                    "x": face.at.0, "y": face.at.1, "width": face.at.2, "height": face.at.3,
                    "signature": format!("{}/{}", face.role, face.name),
                    "context": context,
                });
                if let Some(value) = &face.holds {
                    element["plainInput"] = json!(value);
                }
                element
            })
            .collect()
    };
    let (browser, page) = (browser_faces(), page_faces(labels));
    let mut faces = elements(&browser, 1, "Google Chrome");
    // The page itself is one element of the tree: never marked, and what its
    // controls sit inside.
    faces.push(json!({
        "index": browser.len() + 1, "role": "AXWebArea", "name": "Marketplace home",
        "actions": [], "traits": [],
        "x": 0, "y": 96, "width": WINDOW.2, "height": WINDOW.3 - 96.0,
        "signature": "AXWebArea/Marketplace home", "context": "Google Chrome",
    }));
    faces.extend(elements(&page, browser.len() + 2, "Marketplace home"));
    let frame = json!({
        "snapshot": {
            "id": "chrome-fixture",
            "app": {"name": "Google Chrome", "pid": 4242, "bundleId": "test.chrome"},
            "window": {"id": 91, "x": WINDOW.0, "y": WINDOW.1, "width": WINDOW.2, "height": WINDOW.3},
            "treeText": "[1] AXButton 닫기",
            "elementCount": faces.len(),
            ELEMENTS_KEY: faces,
        }
    });
    let marked = crate::computer_use::marks::structured_marks(&frame, "chrome-fixture", 0)
        .expect("the helper's faces plan")
        .expect("a window with controls is marked");
    let items = marked.answer["items"].as_array().expect("numbered items");
    let named: BTreeMap<String, usize> = items
        .iter()
        .map(|item| {
            (
                item["label"].as_str().expect("a label").to_string(),
                usize::try_from(item["mark"].as_u64().expect("a number")).expect("a number"),
            )
        })
        .collect();
    let marks_of = |faces: &[Face]| -> Vec<usize> {
        faces.iter().map(|face| named[face.name.as_str()]).collect()
    };
    let (browser, page) = (marks_of(&browser), marks_of(&page));
    assert_eq!(
        (browser.len(), page.len(), items.len()),
        (16, 21, 37),
        "the fixture is the 37-control window the walk was measured on"
    );
    let answer = json!({
        "ok": true,
        "result": {
            "tree": {
                "window": {"title": "Marketplace home - Google Chrome", "id": 91, "width": WINDOW.2, "height": WINDOW.3},
                "text": "Google Chrome\nMarketplace home",
            },
            "marks": marked.answer,
        },
    })
    .to_string();
    Chrome {
        answer,
        browser,
        page,
        named,
    }
}

/// A judgment provider the settings can name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Judging {
    /// No `judgmentProvider` at all: the default Jev / System One.
    Default,
    /// A System One server of the person's own, on this machine.
    LocalSystemOne,
    /// Gemini Decisions behind an address of the person's own.
    GeminiDecisions,
}

impl Judging {
    const ALL: [Self; 3] = [Self::Default, Self::LocalSystemOne, Self::GeminiDecisions];

    fn settings(self, base: &str) -> Option<Value> {
        match self {
            Self::Default => None,
            Self::LocalSystemOne => Some(json!({
                "kind": "local", "protocol": "system_one", "baseUrl": base,
                "model": "fixture-decision", "requiresAuth": false,
            })),
            Self::GeminiDecisions => Some(json!({
                "kind": "remote", "protocol": "gemini_decisions", "baseUrl": base,
                "model": "gemini-decision-fixture", "requiresAuth": true,
            })),
        }
    }
}

/// How the desktop seat came to be registered, and whether it acts.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Registered {
    /// Switched on by hand in the settings file, in the legacy shape.
    ByHand,
    /// Registered through the settings pane's own save path, with the typed
    /// wording of every question the seat asks. The pane leaves a new
    /// decision recording: it is asked and answered, and presses nothing.
    ThroughTheApp,
    /// Registered as above, then switched on through the same save path.
    ThroughTheAppAndOn,
}

impl Registered {
    const ALL: [Self; 3] = [Self::ByHand, Self::ThroughTheApp, Self::ThroughTheAppAndOn];
    /// The ones whose seat acts.
    const ACTING: [Self; 2] = [Self::ByHand, Self::ThroughTheAppAndOn];
}

/// A zo home with settings for `judging`, the seat registered as `registered`
/// and `consented` the one folder Jev may read words from.
fn settings_in(
    home: &Path,
    base: &str,
    judging: Judging,
    registered: Registered,
    consented: &Path,
) -> PathBuf {
    let mut smart = json!({
        "jev": {"enabled": true, "workspaces": [door::resolved_path(consented)]},
    });
    if let Some(provider) = judging.settings(base) {
        smart["judgmentProvider"] = provider;
    }
    if registered == Registered::ByHand {
        smart[DESKTOP.setting] = json!("on");
        smart[builtin::SETTING] =
            json!({ DESKTOP.id: {"name": "desktop walk", "mode": "on", "deleted": false} });
    }
    let path = home.join("settings.json");
    std::fs::write(&path, json!({ "smart": smart }).to_string()).expect("zo's settings");
    if registered != Registered::ByHand {
        let questions = builtin::default_questions(DESKTOP.id)
            .expect("the desktop seat's questions")
            .into_iter()
            .map(|definition| (definition.id, definition.question))
            .collect();
        let draft = builtin::Decision {
            name: Some("desktop walk".into()),
            questions,
            ..builtin::Decision::default()
        };
        crate::typesafe_settings::update_builtin_decision(
            &path,
            DESKTOP.id,
            "register",
            &builtin::Decision::default(),
            Some(draft),
        )
        .expect("the settings pane registers the desktop seat");
        if registered == Registered::ThroughTheAppAndOn {
            let root: Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("read"))
                .expect("settings json");
            let held = builtin::in_root(&root, DESKTOP.id).expect("the seat is registered");
            let on = builtin::Decision {
                mode: Some("on".into()),
                ..held.clone()
            };
            crate::typesafe_settings::update_builtin_decision(
                &path,
                DESKTOP.id,
                "save",
                &held,
                Some(on),
            )
            .expect("the settings pane switches the registered seat on");
        }
    }
    path
}

/// What the judge does with the action it is asked.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Acts {
    /// Gives up, which ends the walk at its first question.
    GivesUp,
    /// Enters text when the question offers it.
    Types,
    /// Asks for the next group of controls for as long as the question
    /// offers it.
    LooksFurther,
}

/// What an endpoint of any protocol says to the questions it was sent: the
/// walk's action is `give_up` — or `type_text` or `more_controls`, when the
/// judge is to enter text or look further and the question offers it — every
/// other head its first option, both guards a clean screen.
fn answering(request: &str, acts: Acts) -> String {
    let sent: Value = request
        .split("\r\n\r\n")
        .nth(1)
        .and_then(|body| serde_json::from_str(body).ok())
        .unwrap_or(Value::Null);
    let mut answers = Map::new();
    for (name, question) in sent["questions"].as_object().into_iter().flatten() {
        let answer = if question["type"] == "choice" {
            let options: Vec<&String> = question["criteria"]
                .as_object()
                .expect("a choice names its options")
                .keys()
                .collect();
            let chosen = if name != "action" {
                options[0]
            } else if acts == Acts::Types && question["criteria"].get("type_text").is_some() {
                "type_text"
            } else if acts == Acts::LooksFurther
                && question["criteria"].get(MORE_CONTROLS).is_some()
            {
                MORE_CONTROLS
            } else {
                GIVE_UP
            };
            // A head of one option takes everything; otherwise nine in ten
            // and the rest shared.
            let lead = if options.len() == 1 { 1.0 } else { 0.9 };
            let rest = (1.0 - lead) / (options.len() - 1).max(1) as f64;
            let probabilities: Map<String, Value> = options
                .iter()
                .map(|option| {
                    (
                        (*option).clone(),
                        json!(if *option == chosen { lead } else { rest }),
                    )
                })
                .collect();
            json!({"type": "choice", "choice": chosen, "probabilities": probabilities, "confidence": 0.9})
        } else {
            json!({"type": "noul", "noul": 0.02})
        };
        answers.insert(name.clone(), answer);
    }
    json!({
        "model": ANSWERING_VERSION,
        "answers": answers,
        "usage": {"input_tokens": 100, "output_tokens": 0},
    })
    .to_string()
}

/// A judge that keeps what the walk asked it, and asks the wire.
struct Recording {
    inner: LiveJudge,
    asked: Vec<ActionAsk>,
}

impl ActionJudge for Recording {
    fn choose(&mut self, ask: &ActionAsk) -> Judged {
        self.asked.push(ask.clone());
        self.inner.choose(ask)
    }

    fn choose_within(&mut self, ask: &ActionAsk, left: Duration) -> Judged {
        self.asked.push(ask.clone());
        self.inner.choose_within(ask, left)
    }

    fn permits_application(&self) -> bool {
        self.inner.permits_application()
    }

    fn branching_now(&self, configured: Branching) -> Branching {
        self.inner.branching_now(configured)
    }

    fn spent(&self) -> Option<Spent> {
        self.inner.spent()
    }
}

/// What the first step of a goal walk over Chrome came to.
struct Stepped {
    /// The walk's first row: what the report's `steps[0]` says.
    row: Value,
    /// The questions the walk put to the judge.
    asked: Vec<ActionAsk>,
    /// How many requests reached the endpoint.
    sent: usize,
    /// Every request the endpoint heard, head and body.
    heard: Vec<String>,
    /// How many entries the walk made, and every command it sent its road.
    typed: usize,
    road: Vec<Vec<String>>,
    /// The provider the settings named, read as the wire reads it.
    provider: Provider,
}

/// The first step of a goal walk over `look`, as `zerocode-computer walk
/// --goal … --app "Google Chrome" --background` takes it: the real world over
/// the helper's answer, the real loop, and the real judge down the real wire
/// to a loopback endpoint. `consent` says whether the folder the walk is
/// asked from is one Jev may read.
fn first_step(
    look: &Chrome,
    judging: Judging,
    registered: Registered,
    consent: Consent,
) -> Stepped {
    first_step_with(GOAL, Acts::GivesUp, look, judging, registered, consent)
}

/// [`first_step`] for a goal, with a judge that does `acts` with the action
/// it is asked.
fn first_step_with(
    goal: &str,
    acts: Acts,
    look: &Chrome,
    judging: Judging,
    registered: Registered,
    consent: Consent,
) -> Stepped {
    let home = tempfile::tempdir().expect("a zo home");
    let work = home.path().join("work");
    let elsewhere = home.path().join("elsewhere");
    for folder in [&work, &elsewhere] {
        std::fs::create_dir_all(folder).expect("a folder");
    }
    let endpoint = Endpoint::answering_each(
        "HTTP/1.1 200 OK",
        move |request: &str| answering(request, acts),
        0,
    );
    let settings = settings_in(home.path(), &endpoint.base(), judging, registered, &work);
    let provider = Provider::read(&settings).expect("the settings name a provider");
    let walked_from = match consent {
        Consent::Granted => work,
        Consent::NotAWorkspace => elsewhere,
    };
    let mut judge = Recording {
        inner: LiveJudge::at(
            &endpoint.base(),
            "fixture-key",
            Doorway {
                settings: Some(settings),
                workspace: Some(walked_from),
                seat: &DESKTOP,
            },
        ),
        asked: Vec::new(),
    };
    let sent = std::cell::RefCell::new(Vec::new());
    let mut road = |_: RecipeTool, argv: &[String], _: &[String]| {
        sent.borrow_mut().push(argv.to_vec());
        TeamAnswer {
            exit_code: 0,
            stdout: if argv[0] == "observe" {
                look.answer.clone()
            } else {
                "{}".to_string()
            },
            stderr: String::new(),
        }
    };
    let (pen, _, _) = Pen::writing("여성 반지갑");
    let mut world = GoalWorld::new(
        &mut road,
        Aim::App {
            name: "Google Chrome".into(),
        },
        Seen::default(),
        Some("함께 찾는 키워드".into()),
        60_000,
        0,
    )
    .background(true)
    .writing(Box::new(pen))
    .remembering(memory());
    let errand = Errand {
        goal,
        why: Why::Goal { steps: 12 },
        flow: None,
        moves_money: false,
    };
    let walked = run(Mode::On, true, &errand, &mut judge, &mut world);
    drop(world);
    Stepped {
        row: walked.rows.first().cloned().expect("a first step"),
        asked: judge.asked,
        sent: endpoint.count(),
        heard: endpoint.asked(),
        typed: walked.typed,
        road: sent.into_inner(),
        provider,
    }
}

/// Whether the folder the walk is asked from is one Jev may read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Consent {
    Granted,
    NotAWorkspace,
}

/// What `provider` makes of each question of `ask` put alone: the questions
/// it refuses with the word it refuses them by, and how many options each has.
fn refused_alone(provider: &Provider, ask: &ActionAsk) -> Vec<String> {
    let whole = request_body(&ask.state, &ask.questions);
    let mut refused = Vec::new();
    for (name, question) in ask.questions.as_object().into_iter().flatten() {
        let mut alone = whole.clone();
        alone["questions"] = json!({ name: question });
        alone["model"] = json!(provider.identity());
        if let Err(why) = provider.prepare(alone.to_string().into_bytes()) {
            let options = question["criteria"].as_object().map_or(0, Map::len);
            refused.push(format!(
                "`{name}` ({} with {options} option{}) is refused as `{why}`",
                question["type"].as_str().unwrap_or("?"),
                if options == 1 { "" } else { "s" },
            ));
        }
    }
    refused
}

/// Why a first step that was not answered stopped, for a failure's message.
fn stopped_at(step: &Stepped) -> String {
    let outcome = step.row["outcome"].as_str().unwrap_or("?");
    let questions = step
        .asked
        .first()
        .map(|ask| refused_alone(&step.provider, ask))
        .unwrap_or_default();
    format!(
        "outcome `{outcome}`, {} requests sent; the judgment provider refuses: [{}]; row {}",
        step.sent,
        questions.join("; "),
        step.row,
    )
}

/// The report the walk measured on 2026-12-19 over a Chrome window, taken at
/// its first step: with the settings that were in effect, a Gemini Decisions
/// provider and a desktop seat switched on by hand, it stopped at once with
/// `provider_request`, no judgment request sent. The same first question must
/// reach the wire whichever provider is selected and however the seat was
/// registered — and where it stops when it does not is printed.
#[test]
fn the_first_question_over_chrome_reaches_the_wire_for_every_provider_and_registration() {
    let look = chrome(Labels::English);
    let mut stopped = Vec::new();
    for judging in Judging::ALL {
        for registered in Registered::ALL {
            let step = first_step(&look, judging, registered, Consent::Granted);
            assert_eq!(step.row["candidatesSeen"], 37, "{judging:?} {registered:?}");
            assert_eq!(step.row["candidates"], 12, "{judging:?} {registered:?}");
            assert_eq!(
                step.asked[0].typing(),
                [look.mark("Search brands and products")],
                "{judging:?} {registered:?}: the one field the first group offers is the page's"
            );
            if step.row["outcome"] != "answered" || step.sent != 1 {
                stopped.push(format!(
                    "{judging:?} + {registered:?}: {}",
                    stopped_at(&step)
                ));
            }
        }
    }
    assert!(
        stopped.is_empty(),
        "the walk stopped before a judgment request was sent:\n{}",
        stopped.join("\n")
    );
}

/// What went down the wire holds no closed choice of fewer options than any
/// provider takes, and the one field of the first group is typed into without
/// a head of its own asking which: the request every provider was sent.
#[test]
fn the_request_the_walk_sends_over_chrome_has_no_choice_of_one_option() {
    let look = chrome(Labels::English);
    for judging in Judging::ALL {
        let step = first_step(&look, judging, Registered::ThroughTheApp, Consent::Granted);
        assert_eq!(step.heard.len(), 1, "{judging:?}");
        let body = step.heard[0].split("\r\n\r\n").nth(1).expect("a body");
        let sent: Value = serde_json::from_str(body).expect("json");
        let questions = sent["questions"].as_object().expect("questions");
        assert!(questions.contains_key("action"), "{judging:?}");
        assert!(
            !questions.contains_key("type_target"),
            "{judging:?}: one field is no choice"
        );
        for (name, question) in questions {
            if question["type"] == "choice" {
                let options = question["criteria"].as_object().expect("options").len();
                assert!(
                    options >= judgment_provider::MIN_CHOICE_OPTIONS,
                    "{judging:?}: `{name}` has {options} option"
                );
            }
        }
        let typed = step.asked[0].typing();
        assert_eq!(typed.len(), 1);
        let options = step.asked[0].options();
        assert!(options.iter().any(|option| option == "type_text"));
    }
}

/// What the measured walk was for: a judge that enters text answers
/// `type_text`, and the walk writes into the page's search field — the one
/// field of its first group — down the wire it was refused on, whichever
/// provider is selected.
#[test]
fn a_one_field_entry_types_into_the_pages_search_field_through_every_provider() {
    let look = chrome(Labels::English);
    let field = look.mark("Search brands and products").to_string();
    for judging in Judging::ALL {
        for registered in Registered::ACTING {
            let step = first_step_with(
                GOAL,
                Acts::Types,
                &look,
                judging,
                registered,
                Consent::Granted,
            );
            assert_eq!(
                step.typed,
                1,
                "{judging:?} {registered:?}: {}",
                stopped_at(&step)
            );
            let entry = step
                .road
                .iter()
                .find(|argv| argv[0] == "set-value")
                .unwrap_or_else(|| {
                    panic!(
                        "{judging:?} {registered:?}: no entry reached the road: {:?}",
                        step.road
                    )
                });
            assert!(
                entry.windows(2).any(|pair| pair == ["--mark", &field]),
                "{judging:?} {registered:?}: the entry went to the page's search field {field}: {entry:?}"
            );
            assert!(entry.contains(&"여성 반지갑".to_string()), "{entry:?}");
        }
    }
}

/// A browser window numbers its own controls — window buttons, tabs,
/// toolbar, address field — ahead of its page's, so the first group of twelve
/// the measured walk was shown held none of the page's: the page's search
/// button stood 26th, in the third group. The page comes first now, whatever
/// the browser's own controls say of the goal's words (the address field is
/// named "주소 및 검색창" and the goal says 검색창), and every control keeps
/// the number the look gave it. A goal that is about the browser is offered
/// the page first as well, and the walk reaches the browser's own controls
/// by asking for more: the address field is in the group after the first.
#[test]
fn the_first_group_over_chrome_is_the_pages_even_when_the_goal_is_about_the_browser() {
    let look = chrome(Labels::Korean);
    let step = first_step(
        &look,
        Judging::Default,
        Registered::ThroughTheApp,
        Consent::Granted,
    );
    let first = step.asked[0].marks();
    assert_eq!(first.len(), 12);
    assert!(
        first.contains(&look.mark("검색")),
        "the page's search button is in the first group: {first:?}"
    );
    assert!(
        first.iter().all(|mark| look.page.contains(mark)),
        "none of the browser's 16 controls is: {first:?}"
    );
    assert_eq!(step.asked[0].typing(), [look.mark("검색어를 입력해주세요")]);
    assert_eq!(step.row["candidatesSeen"], 37);
    // The numbers are the planner's own, and a group reads in their order.
    assert!(first.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(look.browser.iter().all(|mark| !first.contains(mark)));
    let mut every: Vec<usize> = look.browser.iter().chain(&look.page).copied().collect();
    every.sort_unstable();
    assert_eq!(every, (1..=37).collect::<Vec<_>>());

    // The walk that is about the address bar is shown the page first too,
    // and asks for more until every control has been offered once: the
    // address field is in the second group.
    let address = first_step_with(
        "주소창에 https://acme.test 를 입력하고 Return을 누른다",
        Acts::LooksFurther,
        &look,
        Judging::Default,
        Registered::ByHand,
        Consent::Granted,
    );
    let groups: Vec<&[usize]> = address.asked.iter().map(ActionAsk::marks).collect();
    assert!(
        groups.len() >= 2,
        "the walk asked for the next group: {}",
        stopped_at(&address)
    );
    assert!(
        groups[0].iter().all(|mark| look.page.contains(mark)),
        "a goal about the address bar is offered the page first: {:?}",
        groups[0]
    );
    assert!(
        groups[1].contains(&look.mark("주소 및 검색창")),
        "the address field is in the next group: {groups:?}"
    );
    let mut once = groups.concat();
    once.sort_unstable();
    assert_eq!(once, (1..=37).collect::<Vec<_>>(), "{groups:?}");
}

/// A folder that is not a Jev workspace stops the walk at the door, in the
/// door's own word and before any provider is looked at: it never reaches
/// the provider's refusal.
#[test]
fn a_folder_that_is_not_a_workspace_stops_at_the_door_not_at_the_provider() {
    let look = chrome(Labels::English);
    for judging in Judging::ALL {
        let step = first_step(&look, judging, Registered::ByHand, Consent::NotAWorkspace);
        assert_eq!(
            step.row["outcome"],
            json!(Refused::NotConsented.token()),
            "{judging:?}: {}",
            stopped_at(&step)
        );
        assert_eq!(step.sent, 0);
    }
}

// ---- A goal walk that searches (t-197295) ----
//
// The measured walk was one step short on every run: it pressed the page's
// 검색 button, entered the text into the 검색창 field that press showed, and
// then had no way to send what it had entered — the judge's best answer was a
// control at 0.28–0.38, or `done` at 0.25, and the results page never opened.
// Everything below is that page and that helper, in memory: the page shows
// its results only once Return reaches the field the walk typed into.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use zerocode_core::computer_use::{ComputerMethod, parse_command};
use zerocode_core::computer_use_protocol::marks::{
    PIN_CONTEXT_KEY, PIN_FRAME_KEY, PIN_NAME_KEY, PIN_SIGNATURE_KEY,
};
use zerocode_core::screen_action::DONE;

use crate::computer_use::guarded_submit;

/// The word the Return is offered and answered by.
pub(super) const SUBMIT: &str = "submit_typed";
/// What the walk types into the page's field.
pub(super) const QUERY: &str = "여성 반지갑";
/// What the results page says of itself: the caller's own condition.
pub(super) const RESULTS: &str = "여성 반지갑 검색 결과";
/// The window the page is in, as the helper numbers it.
pub(super) const WINDOW_ID: u64 = 91;
/// The page's field, by its words.
const FIELD: &str = "검색어를 입력해주세요";
/// The control that opens the field.
const BUTTON: &str = "검색";
/// The recent search the opened overlay lists: a link whose words are the
/// query's own.
const RECENT: &str = QUERY;

/// Where the page is in the walk.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Stage {
    /// The page and its 검색 button; no field.
    Start,
    /// The button was pressed: the page shows one empty field.
    Opened,
    /// The field holds what the walk typed.
    Typed,
    /// Return reached the field: the results, a page of its own.
    Results,
}

/// One face of a row of links.
fn links(names: &[&str], y: f64, width: f64) -> Vec<Face> {
    names
        .iter()
        .enumerate()
        .map(|(at, name)| {
            Face::new(
                "AXLink",
                name,
                (20.0 + (width + 20.0) * at as f64, y, width, 32.0),
            )
        })
        .collect()
}

/// A digest of what a field holds: sixty-four hex digits, as the helper's.
fn digest_of(value: &str) -> String {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    format!("{:064x}", hasher.finish())
}

/// The look a walk over Chrome gets of `page`: [`chrome`]'s window and
/// planner — so the numbers are the ones a real look hands out — with the
/// window numbered `window` and the look named `look`.
fn numbered(page: &[Face], text: &str, window: u64, look: usize) -> Chrome {
    let browser = browser_faces();
    let elements = |faces: &[Face], from: usize, context: &str| -> Vec<Value> {
        faces
            .iter()
            .enumerate()
            .map(|(at, face)| {
                let mut element = json!({
                    "index": from + at, "role": face.role, "name": face.name,
                    "actions": ["AXPress"], "traits": [],
                    "x": face.at.0, "y": face.at.1, "width": face.at.2, "height": face.at.3,
                    "signature": format!("{}/{}", face.role, face.name),
                    "context": context,
                });
                if let Some(value) = &face.holds {
                    element["plainInput"] = json!(value);
                }
                element
            })
            .collect()
    };
    let mut faces = elements(&browser, 1, "Google Chrome");
    faces.push(json!({
        "index": browser.len() + 1, "role": "AXWebArea", "name": "Marketplace home",
        "actions": [], "traits": [],
        "x": 0, "y": 96, "width": WINDOW.2, "height": WINDOW.3 - 96.0,
        "signature": "AXWebArea/Marketplace home", "context": "Google Chrome",
    }));
    faces.extend(elements(page, browser.len() + 2, "Marketplace home"));
    // The helper's own number for the element that holds the keyboard focus
    // in this look, `null` when none does.
    let focused = browser
        .iter()
        .position(|face| face.focus)
        .map(|at| 1 + at)
        .or_else(|| {
            page.iter()
                .position(|face| face.focus)
                .map(|at| browser.len() + 2 + at)
        });
    let frame = json!({
        "snapshot": {
            "id": format!("acme-{look}"),
            "app": {"name": "Google Chrome", "pid": 4242, "bundleId": "test.chrome"},
            "window": {"id": window, "x": WINDOW.0, "y": WINDOW.1, "width": WINDOW.2, "height": WINDOW.3},
            "treeText": "[1] AXButton 닫기",
            "elementCount": faces.len(),
            "focusedElementId": focused,
            ELEMENTS_KEY: faces,
        }
    });
    let marked = crate::computer_use::marks::structured_marks(&frame, "acme-fixture", 0)
        .expect("the helper's faces plan")
        .expect("a window with controls is marked");
    let named: BTreeMap<String, usize> = marked.answer["items"]
        .as_array()
        .expect("numbered items")
        .iter()
        .map(|item| {
            (
                item["label"].as_str().expect("a label").to_string(),
                usize::try_from(item["mark"].as_u64().expect("a number")).expect("a number"),
            )
        })
        .collect();
    let marks_of = |faces: &[Face]| -> Vec<usize> {
        faces.iter().map(|face| named[face.name.as_str()]).collect()
    };
    let answer = json!({
        "ok": true,
        "result": {
            "tree": {
                "window": {"title": "Marketplace home - Google Chrome", "id": window, "width": WINDOW.2, "height": WINDOW.3},
                "text": text,
            },
            "marks": marked.answer,
        },
    })
    .to_string();
    Chrome {
        answer,
        browser: marks_of(&browser),
        page: marks_of(page),
        named,
    }
}

/// The page, and the helper behind it, as the walk's road meets them — and
/// everything that reached them. The helper answers as the door's own answers
/// read: a write gives the proof of its field only when the walk asked for
/// it, and a Return that carries that proof is delivered only to the field it
/// names, while that field has the focus and holds what the proof says.
pub(super) struct Acme {
    pub(super) stage: Stage,
    /// The window the helper numbers the page's by.
    pub(super) window: u64,
    /// Whether the typed field holds the keyboard focus.
    pub(super) focused: bool,
    /// What the field holds, once typed.
    pub(super) held: String,
    pub(super) looks: usize,
    /// A banner the page shows above the field, once it has reflowed.
    pub(super) reflowed: bool,
    // What the page and the helper do, each set by the test that wants it.
    /// A write reads back as what was written.
    pub(super) reads_back: bool,
    /// The helper hands the proof of the field it wrote when asked.
    pub(super) gives_proof: bool,
    /// The page takes the focus off the field the moment something is typed.
    pub(super) steals_focus: bool,
    /// The window changes the moment something is typed.
    pub(super) moves_window: bool,
    /// The page shows a banner above the field the moment something is typed.
    pub(super) reflows: bool,
    /// The page completes the query once the walk has looked at it.
    pub(super) completes: bool,
    /// A Return is delivered and its answer never comes back.
    pub(super) loses_answers: bool,
    /// The field holds the keyboard focus the moment the overlay opens, and
    /// the look names it as the focused element — the way a search overlay
    /// that opens on its field does.
    pub(super) autofocus: bool,
    /// The opened overlay lists a recent search whose words are the query's.
    pub(super) recent: bool,
    /// Every command the walk sent its road, in order.
    pub(super) calls: Vec<Vec<String>>,
    /// How many writes asked the helper for the proof of their field.
    pub(super) proofs_asked: usize,
    /// The helper's own number for the field in the proof it last gave.
    pub(super) proved: Option<u64>,
    /// What each Return that was delivered carried, down to the helper.
    pub(super) guarded: Vec<Value>,
    /// How many Returns went to whatever had the focus, carrying no guard.
    pub(super) raw: usize,
    /// The code each refused Return was refused by.
    pub(super) refused: Vec<String>,
}

impl Acme {
    pub(super) fn new() -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            stage: Stage::Start,
            window: WINDOW_ID,
            focused: false,
            held: String::new(),
            looks: 0,
            reflowed: false,
            reads_back: true,
            gives_proof: true,
            steals_focus: false,
            moves_window: false,
            reflows: false,
            completes: false,
            loses_answers: false,
            autofocus: false,
            recent: false,
            calls: Vec::new(),
            proofs_asked: 0,
            proved: None,
            guarded: Vec::new(),
            raw: 0,
            refused: Vec::new(),
        }))
    }

    /// The page's controls, in the order the look numbers them.
    fn faces(&self) -> Vec<Face> {
        let mut faces = Vec::new();
        if self.stage != Stage::Results {
            let mut header = vec!["홈", "스타일", "쇼핑", "마이", "로그인", "관심", "알림"];
            if self.reflowed {
                header.push("이벤트 배너");
            }
            faces.extend(links(&header, 104.0, 100.0));
        }
        let at = (860.0, 102.0, 300.0, 36.0);
        let field = |holds: &str, focus: bool| {
            let field = Face::field(FIELD, at, holds);
            if focus { field.focused() } else { field }
        };
        match self.stage {
            Stage::Start => {}
            Stage::Opened => {
                faces.push(field("", self.autofocus));
                if self.recent {
                    faces.push(Face::new("AXLink", RECENT, (860.0, 144.0, 300.0, 28.0)));
                }
            }
            Stage::Typed => faces.push(field(&self.held, self.autofocus && self.focused)),
            Stage::Results => faces.push(field(&self.held, false)),
        }
        faces.push(Face::new("AXButton", BUTTON, (1170.0, 102.0, 64.0, 36.0)));
        if self.stage == Stage::Results {
            faces.extend(links(
                &[
                    "여성 반지갑 상품 1",
                    "여성 반지갑 상품 2",
                    "여성 반지갑 상품 3",
                ],
                170.0,
                280.0,
            ));
        } else {
            faces.extend(links(
                &["여성", "남성", "신발", "가방", "지갑", "시계", "의류"],
                170.0,
                110.0,
            ));
        }
        faces.extend(links(
            &["브랜드", "랭킹", "고객센터", "공지사항", "이용 안내"],
            240.0,
            130.0,
        ));
        faces
    }

    /// The page as the helper numbers it now.
    fn chrome(&self) -> Chrome {
        let text = if self.stage == Stage::Results {
            format!("Google Chrome\n{RESULTS} 3건")
        } else {
            "Google Chrome\nMarketplace home".to_string()
        };
        numbered(&self.faces(), &text, self.window, self.looks)
    }

    /// One more look at the page.
    fn look(&mut self) -> Chrome {
        self.looks += 1;
        self.chrome()
    }

    /// The number the page's control named `name` has in the look it shows
    /// now — none while the page shows no such control.
    pub(super) fn mark_of(&self, name: &str) -> Option<usize> {
        self.chrome().named.get(name).copied()
    }

    /// The same, for a control the page must be showing.
    pub(super) fn mark(&self, name: &str) -> usize {
        self.mark_of(name)
            .unwrap_or_else(|| panic!("the page shows no `{name}`"))
    }

    /// The helper's own number for the field in the tree it shows now: the
    /// browser's sixteen controls, the page itself, then the page's controls.
    fn field_index(&self) -> u64 {
        let at = self
            .faces()
            .iter()
            .position(|face| face.name == FIELD)
            .expect("the page shows its field");
        (browser_faces().len() + 2 + at) as u64
    }

    /// How many Returns of either kind reached the page.
    pub(super) fn returns(&self) -> usize {
        self.guarded.len() + self.raw
    }

    /// How many `press-key` commands the walk sent the helper.
    pub(super) fn keys_sent(&self) -> usize {
        self.calls
            .iter()
            .filter(|argv| argv[0] == "press-key")
            .count()
    }

    fn said(value: &Value) -> TeamAnswer {
        TeamAnswer {
            exit_code: 0,
            stdout: json!({ "ok": true, "result": value }).to_string(),
            stderr: String::new(),
        }
    }

    /// A refusal as the door prints it, with what it says of delivery.
    fn refusal(code: &str, delivery: &str) -> TeamAnswer {
        TeamAnswer {
            exit_code: 1,
            stdout: String::new(),
            stderr: json!({
                "ok": false,
                "error": {
                    "code": code, "message": format!("{code}: no key was sent"),
                    "delivery": delivery, "retry": "safe", "next": "stop",
                },
            })
            .to_string(),
        }
    }

    /// What an act answers: the window it acted in, how it read back and
    /// that the person's foreground held.
    fn acted(&self, delivery: &str, state: &str) -> Value {
        json!({
            "action": {
                "path": "accessibility", "targetWindowId": self.window,
                "delivery": delivery, "verification": { "state": state },
                "background": { "requested": true, "foregroundUnchanged": true },
            }
        })
    }

    /// The proof of the field the helper wrote: the pin of its element and
    /// the digest of what it holds.
    fn proof(&self) -> Value {
        let face = Face::field(FIELD, (860.0, 102.0, 300.0, 36.0), "");
        json!({
            "expectedValueSha256": digest_of(&self.held),
            "windowId": self.window, "elementIndex": self.field_index(),
            (PIN_SIGNATURE_KEY): format!("{}/{}", face.role, face.name),
            (PIN_NAME_KEY): face.name,
            (PIN_CONTEXT_KEY): "Marketplace home",
            (PIN_FRAME_KEY): {"x": face.at.0, "y": face.at.1, "width": face.at.2, "height": face.at.3},
        })
    }

    fn answer(&mut self, argv: &[String]) -> TeamAnswer {
        self.calls.push(argv.to_vec());
        // Every line the walk sends must be one the door reads.
        let command = parse_command(argv)
            .unwrap_or_else(|why| panic!("the door cannot read the walk's line {argv:?}: {why}"));
        let flag = |name: &str| {
            argv.windows(2)
                .find(|pair| pair[0] == name)
                .map(|pair| pair[1].clone())
        };
        match command.method {
            ComputerMethod::Observe => {
                if self.completes && self.stage == Stage::Typed && self.held == QUERY {
                    self.held = format!("{QUERY} 추천");
                }
                let mut answer = self.look().answer;
                // The helper counts the words the look was asked to in the
                // page it reads.
                if let Some(words) = flag("--text") {
                    let mut said: Value = serde_json::from_str(&answer).expect("a look");
                    let shown = self.stage == Stage::Results && words == RESULTS;
                    said["result"]["count"] = json!(u64::from(shown));
                    answer = said.to_string();
                }
                TeamAnswer {
                    exit_code: 0,
                    stdout: answer,
                    stderr: String::new(),
                }
            }
            ComputerMethod::Read => Self::said(&json!({ "text": "" })),
            ComputerMethod::Click => {
                let pressed = flag("--mark").and_then(|mark| mark.parse::<usize>().ok());
                if self.stage == Stage::Start && pressed == Some(self.mark(BUTTON)) {
                    self.stage = Stage::Opened;
                }
                Self::said(&self.acted("delivered_unverified", "unverified"))
            }
            ComputerMethod::SetValue => {
                let into = flag("--mark").and_then(|mark| mark.parse::<usize>().ok());
                if self.stage != Stage::Opened || into != Some(self.mark(FIELD)) {
                    return Self::refusal("element_not_found", "not_delivered");
                }
                self.stage = Stage::Typed;
                self.held = flag("--value").expect("the walk typed a value");
                self.focused = !self.steals_focus;
                self.reflowed = self.reflows;
                let (delivery, state) = if self.reads_back {
                    ("delivered_verified", "verified")
                } else {
                    ("delivered_unverified", "unverified")
                };
                let mut result = self.acted(delivery, state);
                // The door's own road: the walk's request for a proof is
                // added to the line on its way to the helper, and the proof
                // in the helper's answer is stripped on its way back.
                let mut params = json!({});
                guarded_submit::apply_outbound("setValue", &mut params);
                if params["requestGuardedKeyProof"] == true {
                    self.proofs_asked += 1;
                    if self.gives_proof {
                        result["guardedKeyProof"] = self.proof();
                        self.proved = Some(self.field_index());
                    }
                }
                guarded_submit::capture_from_answer(&mut result);
                self.window += u64::from(self.moves_window);
                Self::said(&result)
            }
            ComputerMethod::PressKey => {
                assert_eq!(command.params["key"], "Return", "{argv:?}");
                assert_eq!(command.params["app"], "Google Chrome", "{argv:?}");
                let mut params = command.params.clone();
                guarded_submit::apply_outbound("pressKey", &mut params);
                let Some(digest) = params.get("expectedValueSha256").cloned() else {
                    // A Return nothing pinned goes to whatever has the focus.
                    self.raw += 1;
                    if self.focused {
                        self.stage = Stage::Results;
                    }
                    return Self::said(&self.acted("delivered_unverified", "unverified"));
                };
                let code = if params["elementIndex"] != self.field_index()
                    || params["windowId"] != self.window
                {
                    Some("element_not_found")
                } else if !self.focused {
                    Some("focus_changed")
                } else if digest != digest_of(&self.held) {
                    Some("value_mismatch")
                } else {
                    None
                };
                if let Some(code) = code {
                    self.refused.push(code.to_string());
                    return Self::refusal(code, "not_delivered");
                }
                self.guarded.push(params);
                self.stage = Stage::Results;
                if self.loses_answers {
                    return TeamAnswer {
                        exit_code: 1,
                        stdout: String::new(),
                        stderr: String::new(),
                    };
                }
                Self::said(&self.acted("delivered_unverified", "unverified"))
            }
            ComputerMethod::WaitFor => {
                if self.stage == Stage::Results && flag("--text").as_deref() == Some(RESULTS) {
                    Self::said(&json!({ "found": true }))
                } else {
                    Self::refusal("timeout", "not_delivered")
                }
            }
            other => panic!("the page has no answer for {other:?}: {argv:?}"),
        }
    }
}

/// The road a goal walk drives the page by.
pub(super) fn acme_road(
    page: &Rc<RefCell<Acme>>,
) -> impl FnMut(RecipeTool, &[String], &[String]) -> TeamAnswer {
    let page = Rc::clone(page);
    move |_, argv, _| page.borrow_mut().answer(argv)
}

/// Every head of an answer answered: the action as `chosen` at `confidence`,
/// each head named in `picks` as told, every other head its first option, and
/// both guards a clean screen.
pub(super) fn answers_of(
    ask: &ActionAsk,
    chosen: &str,
    confidence: f64,
    picks: &[(&str, &str)],
) -> Value {
    let mut answers = Map::new();
    for (name, question) in ask.questions.as_object().into_iter().flatten() {
        let answer = if question["type"] == "choice" {
            let options: Vec<&String> = question["criteria"]
                .as_object()
                .expect("a choice names its options")
                .keys()
                .collect();
            let pick = if name == "action" {
                chosen
            } else {
                picks
                    .iter()
                    .find(|(head, option)| head == name && options.iter().any(|one| one == option))
                    .map_or(options[0].as_str(), |(_, option)| *option)
            };
            let lead = if options.len() == 1 { 1.0 } else { 0.9 };
            let rest = (1.0 - lead) / (options.len() - 1).max(1) as f64;
            let probabilities: Map<String, Value> = options
                .iter()
                .map(|option| {
                    (
                        (*option).clone(),
                        json!(if option.as_str() == pick { lead } else { rest }),
                    )
                })
                .collect();
            json!({"type": "choice", "choice": pick, "probabilities": probabilities,
                   "confidence": if name == "action" { confidence } else { 0.9 }})
        } else {
            json!({"type": "noul", "noul": 0.02})
        };
        answers.insert(name.clone(), answer);
    }
    Value::Object(answers)
}

/// A judge that follows the goal the way the measured one did: press the
/// 검색 button, enter the text into the field that press showed, send what was
/// entered when the question offers a way to — and, when it offers none, give
/// up, as the measured judge's `done` at 0.25 amounted to. Once it has sent
/// what it entered it says the goal is done.
pub(super) struct Searching {
    pub(super) page: Rc<RefCell<Acme>>,
    /// How sure each kind of answer is.
    pub(super) press: f64,
    pub(super) entry: f64,
    pub(super) send: f64,
    /// The options each question offered, in the order it was asked.
    pub(super) offered: Vec<Vec<String>>,
}

impl Searching {
    pub(super) fn new(page: &Rc<RefCell<Acme>>) -> Self {
        Self {
            page: Rc::clone(page),
            press: 0.9,
            entry: 0.9,
            send: 0.9,
            offered: Vec::new(),
        }
    }

    /// The same judge, sure of its Return to `confidence`.
    pub(super) fn sending_at(mut self, confidence: f64) -> Self {
        self.send = confidence;
        self
    }
}

impl ActionJudge for Searching {
    fn choose(&mut self, ask: &ActionAsk) -> Judged {
        let options = ask.options();
        self.offered.push(options.clone());
        let has = |word: &str| options.iter().any(|option| option == word);
        let said = |word: &str| {
            ask.state["pressed"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .any(|line| line.starts_with(word))
        };
        let (stage, button, field) = {
            let page = self.page.borrow();
            (
                page.stage,
                format!("mark:{}", page.mark(BUTTON)),
                page.mark_of(FIELD).map(|mark| format!("mark:{mark}")),
            )
        };
        let (chosen, confidence) = if said(SUBMIT) {
            (DONE.to_string(), 0.9)
        } else if has(SUBMIT) {
            (SUBMIT.to_string(), self.send)
        } else if said("type_text") {
            (GIVE_UP.to_string(), 0.9)
        } else if stage == Stage::Start {
            (button, self.press)
        } else {
            ("type_text".to_string(), self.entry)
        };
        let picks: Vec<(&str, &str)> = field
            .as_deref()
            .map(|field| ("type_target", field))
            .into_iter()
            .collect();
        Judged::Chose(
            ask.read_all(&answers_of(ask, &chosen, confidence, &picks))
                .expect("the judge answers what the question offered"),
        )
    }
}

/// The goal walk of 2026-12-19, over `page`: the real world and the real
/// loop, `judge` for the judgment, 12 steps, `--background`.
pub(super) fn search_walk(page: &Rc<RefCell<Acme>>, judge: &mut dyn ActionJudge) -> Walked {
    search_walk_given(page, judge, None).0
}

/// [`search_walk`] over a walk its caller gave the text to type
/// (`walk --value`), and how many times the writer — which would have written
/// [`QUERY`] — was asked.
pub(super) fn search_walk_given(
    page: &Rc<RefCell<Acme>>,
    judge: &mut dyn ActionJudge,
    given: Option<&str>,
) -> (Walked, usize) {
    search_walk_in(page, judge, given, true)
}

/// [`search_walk_given`], over a window whose value writer a person has set
/// up (`writer`) or has not: a world with none is handed none, as a walk
/// whose person never set a key up is.
pub(super) fn search_walk_in(
    page: &Rc<RefCell<Acme>>,
    judge: &mut dyn ActionJudge,
    given: Option<&str>,
    writer: bool,
) -> (Walked, usize) {
    let mut road = acme_road(page);
    let (pen, writes, _) = Pen::writing(QUERY);
    let world = GoalWorld::new(
        &mut road,
        Aim::App {
            name: "Google Chrome".into(),
        },
        Seen::default(),
        Some(RESULTS.into()),
        60_000,
        0,
    )
    .background(true)
    .given(given.map(str::to_string))
    .remembering(memory());
    let mut world = if writer {
        world.writing(Box::new(pen))
    } else {
        world
    };
    let errand = Errand {
        goal: GOAL,
        why: Why::Goal { steps: 12 },
        flow: None,
        moves_money: false,
    };
    let walked = run(Mode::On, true, &errand, judge, &mut world);
    (walked, writes.get())
}

/// What a walk did, row by row, for a failure's message.
pub(super) fn story(walked: &Walked, page: &Acme) -> String {
    let rows: Vec<String> = walked
        .rows
        .iter()
        .map(|row| {
            format!(
                "{}{}{}{}",
                row["chosen"]
                    .as_str()
                    .or_else(|| row["outcome"].as_str())
                    .unwrap_or("?"),
                row["reason"]
                    .as_str()
                    .map_or(String::new(), |why| format!(" ({why})")),
                row["barred"]
                    .as_str()
                    .map_or(String::new(), |why| format!(" [barred {why}]")),
                row["pressed"]
                    .as_bool()
                    .map_or(String::new(), |sent| format!(" pressed={sent}")),
            )
        })
        .collect();
    let verbs: Vec<&str> = page.calls.iter().map(|argv| argv[0].as_str()).collect();
    format!(
        "rows: {}; road: {}; Returns: {} guarded, {} raw, refused {:?}; reached {:?}",
        rows.join(" → "),
        verbs.join(" "),
        page.guarded.len(),
        page.raw,
        page.refused,
        walked.reached,
    )
}

/// The measured walk, one step further: after the 검색 button and the entry,
/// the walk sends what it typed — one Return, to the field it typed into, by
/// the key road that pins the receiver — and the results page opens. On
/// 39603f197 the question after the entry offered no way to send, the judge
/// gave up, and the walk ended on the page it started on.
#[test]
fn a_walk_that_searches_sends_what_it_typed_with_one_guarded_return() {
    let page = Acme::new();
    let mut judge = Searching::new(&page);
    let walked = search_walk(&page, &mut judge);
    let told = story(&walked, &page.borrow());
    let page = page.borrow();
    assert_eq!(
        page.stage,
        Stage::Results,
        "the results page opened: {told}"
    );
    assert_eq!(walked.reached, Some(true), "{told}");
    assert_eq!(walked.typed, 1, "{told}");
    assert_eq!(
        walked.pressed, 3,
        "the button, the entry and the Return: {told}"
    );
    assert_eq!(page.keys_sent(), 1, "exactly one Return was sent: {told}");
    assert_eq!(page.raw, 0, "no Return went unpinned: {told}");
    assert_eq!(page.guarded.len(), 1, "{told}");
    let sent = &page.guarded[0];
    assert_eq!(
        Some(&sent["elementIndex"]),
        page.proved.map(Value::from).as_ref(),
        "to the field the helper proved, the one typed into: {sent}"
    );
    assert_eq!(sent["windowId"], WINDOW_ID, "{sent}");
    assert_eq!(sent["key"], "Return", "{sent}");
    assert_eq!(sent["expectedValueSha256"], digest_of(QUERY), "{sent}");
    assert_eq!(
        page.proofs_asked, 1,
        "one entry asked for the proof of its field"
    );

    // The Return was offered once: to the question right after the entry.
    let offered: Vec<bool> = judge
        .offered
        .iter()
        .map(|options| options.iter().any(|option| option == SUBMIT))
        .collect();
    assert_eq!(offered, [false, false, true], "{told}");

    // And the row says what it was: an operation of its own, plain, applied.
    let last = walked
        .rows
        .iter()
        .find(|row| row["chosen"] == SUBMIT)
        .unwrap_or_else(|| panic!("a row for the Return: {told}"));
    assert_eq!(last["operation"], SUBMIT, "{last}");
    assert_eq!(last["pressed"], true, "{last}");
    assert_eq!(last["controlKind"], "plain", "{last}");
    assert_eq!(last["routeUse"], "applied", "{last}");
    assert_eq!(last["recheck"], true, "{last}");
}

/// The text a caller gave the walk (`walk --value`, t-197490) is sent as the
/// written one is: the helper proves the field that holds *it*, and the one
/// guarded Return carries the digest of that very text — never the writer's,
/// which was not asked.
#[test]
fn a_walk_given_its_text_types_it_and_sends_it_with_one_guarded_return() {
    const GIVEN: &str = "남성 지갑";
    let page = Acme::new();
    let mut judge = Searching::new(&page);
    let (walked, writes) = search_walk_given(&page, &mut judge, Some(GIVEN));
    let told = story(&walked, &page.borrow());
    let page = page.borrow();
    assert_eq!(writes, 0, "the writer was asked for a given text: {told}");
    assert_eq!(page.held, GIVEN, "the field holds what was given: {told}");
    assert_eq!(page.stage, Stage::Results, "{told}");
    assert_eq!(walked.typed, 1, "{told}");
    assert_eq!(
        walked.pressed, 3,
        "the button, the entry and the Return: {told}"
    );
    assert_eq!(page.keys_sent(), 1, "{told}");
    assert_eq!(page.raw, 0, "no Return went unpinned: {told}");
    assert_eq!(
        page.proofs_asked, 1,
        "the entry asked for its proof: {told}"
    );
    let sent = &page.guarded[0];
    assert_eq!(sent["key"], "Return", "{sent}");
    assert_eq!(
        sent["expectedValueSha256"],
        digest_of(GIVEN),
        "the Return is held to the field's given text: {sent}"
    );
    assert_ne!(sent["expectedValueSha256"], digest_of(QUERY), "{sent}");

    // The entry's row says where the text came from and how long it was.
    let typed = walked
        .rows
        .iter()
        .find_map(|row| row.get(TYPED))
        .unwrap_or_else(|| panic!("a row for the entry: {told}"));
    assert_eq!(typed, &json!({ "source": "given", "chars": 5 }), "{told}");
    let rows = serde_json::to_string(&walked.rows).expect("rows");
    assert!(!rows.contains(GIVEN), "a row holds the text: {rows}");
    let judged = judge.offered.iter().flatten().cloned().collect::<String>();
    assert!(!judged.contains(GIVEN), "{judged}");
}

// ---- What follows needs the Return itself (t-197295) ----

use super::{
    NO_SUBMIT, SUBMIT_MOVED, SUBMIT_REFUSED, SUBMIT_UNVERIFIED, Submitted, TYPED, Typed, World,
};

/// A world over the page, driven step by step as the walk's loop drives it.
macro_rules! world_over {
    ($page:expr, $world:ident, $body:block) => {{
        let mut road = acme_road($page);
        let (pen, _, _) = Pen::writing(QUERY);
        let mut $world = GoalWorld::new(
            &mut road,
            Aim::App {
                name: "Google Chrome".into(),
            },
            Seen::default(),
            Some(RESULTS.into()),
            60_000,
            0,
        )
        .background(true)
        .writing(Box::new(pen))
        .remembering(memory());
        $body
    }};
}

/// Press the 검색 button, look at the field it shows and type into it: what
/// the walk has done by the time it is asked about the Return. The entry's
/// own answer, and the look the next question is asked on.
fn entered(page: &Rc<RefCell<Acme>>, world: &mut impl World) -> Typed {
    world.look().expect("the page");
    let button = page.borrow().mark(BUTTON);
    assert!(world.press(button), "the button was pressed");
    world.look().expect("the page with its field");
    let field = page.borrow().mark(FIELD);
    let typed = world.type_into(field, GOAL);
    world.look().expect("the page after the entry");
    typed
}

/// A Return is sent to the field the walk typed into — and only to it. The
/// helper pins the receiver, the window and what the field holds, and a Return
/// it refuses before any key goes out is a refusal, not a key sent somewhere
/// else: the page gets no Return at all, the walk says why, and it is not
/// asked again.
#[test]
fn a_return_the_helper_refuses_before_any_key_sends_nothing_and_is_not_retried() {
    for (refused, set) in [
        (
            "focus_changed",
            (|page: &mut Acme| page.steals_focus = true) as fn(&mut Acme),
        ),
        ("value_mismatch", |page: &mut Acme| page.completes = true),
    ] {
        let page = Acme::new();
        set(&mut page.borrow_mut());
        let mut judge = Searching::new(&page);
        let walked = search_walk(&page, &mut judge);
        let told = story(&walked, &page.borrow());
        let page = page.borrow();
        assert_eq!(
            page.stage,
            Stage::Typed,
            "{refused}: no results page: {told}"
        );
        assert_eq!(
            page.returns(),
            0,
            "{refused}: no key reached any field: {told}"
        );
        assert_eq!(
            page.keys_sent(),
            1,
            "{refused}: asked once, never again: {told}"
        );
        assert_eq!(page.refused, [refused], "{told}");
        assert_ne!(walked.reached, Some(true), "{told}");
        let row = walked.rows.last().expect("a row for the refusal");
        assert_eq!(row["chosen"], SUBMIT, "{told}");
        assert_eq!(row["reason"], SUBMIT_REFUSED, "{told}");
        assert_eq!(row["refusal"], refused, "{told}");
        assert_eq!(row["pressed"], false, "{told}");
        assert_eq!(
            judge.offered.len(),
            3,
            "the walk asked nothing after it: {told}"
        );
    }
}

/// A walk whose window or page is not the one the entry was made in is not
/// offered the Return at all: nothing is asked of the helper, and no key goes
/// to the field that stands where the typed one was.
#[test]
fn a_return_is_not_offered_once_the_window_or_the_page_is_not_the_one_typed_into() {
    for (changed, set) in [
        (
            "window",
            (|page: &mut Acme| page.moves_window = true) as fn(&mut Acme),
        ),
        ("page", |page: &mut Acme| page.reflows = true),
    ] {
        let page = Acme::new();
        set(&mut page.borrow_mut());
        let mut judge = Searching::new(&page);
        let walked = search_walk(&page, &mut judge);
        let told = story(&walked, &page.borrow());
        let page = page.borrow();
        assert_eq!(walked.typed, 1, "{changed}: {told}");
        assert_eq!(page.keys_sent(), 0, "{changed}: {told}");
        assert!(
            judge
                .offered
                .iter()
                .all(|options| !options.iter().any(|option| option == SUBMIT)),
            "{changed}: {told}"
        );
        assert_ne!(walked.reached, Some(true), "{changed}: {told}");
    }
}

/// An entry that read back unverified ends the walk where it stands, as it
/// always has; one the helper gave no proof of its field for (a helper that
/// does not guard a key) is verified but holds no Return. Neither is ever
/// followed by a key.
#[test]
fn an_unverified_entry_or_an_unproven_one_is_never_followed_by_a_return() {
    let unverified = Acme::new();
    unverified.borrow_mut().reads_back = false;
    let mut judge = Searching::new(&unverified);
    let walked = search_walk(&unverified, &mut judge);
    let told = story(&walked, &unverified.borrow());
    assert_eq!(unverified.borrow().keys_sent(), 0, "{told}");
    assert_eq!(
        judge.offered.len(),
        2,
        "the walk ended at the entry: {told}"
    );
    assert_eq!(
        walked.rows.last().unwrap()["reason"],
        "type_unverified",
        "{told}"
    );
    assert_ne!(walked.reached, Some(true), "{told}");

    let unproven = Acme::new();
    unproven.borrow_mut().gives_proof = false;
    let mut judge = Searching::new(&unproven);
    let walked = search_walk(&unproven, &mut judge);
    let told = story(&walked, &unproven.borrow());
    let page = unproven.borrow();
    assert_eq!(page.proofs_asked, 1, "{told}");
    assert_eq!(walked.typed, 1, "{told}");
    assert_eq!(page.keys_sent(), 0, "{told}");
    assert!(
        judge
            .offered
            .iter()
            .all(|options| !options.iter().any(|option| option == SUBMIT)),
        "{told}"
    );
    assert_ne!(walked.reached, Some(true), "{told}");
}

/// A Return is judged as a press is: at a confidence under the bar the key is
/// never sent, and the row says `barred: low_confidence`.
#[test]
fn a_low_confidence_return_over_chrome_sends_no_key() {
    let page = Acme::new();
    let mut judge = Searching::new(&page).sending_at(0.3);
    let walked = search_walk(&page, &mut judge);
    let told = story(&walked, &page.borrow());
    let page = page.borrow();
    assert_eq!(page.keys_sent(), 0, "{told}");
    assert_eq!(page.returns(), 0, "{told}");
    assert_eq!(page.stage, Stage::Typed, "{told}");
    let row = walked.rows.last().expect("a row for the Return");
    assert_eq!(row["chosen"], SUBMIT, "{told}");
    assert_eq!(row["barred"], "low_confidence", "{told}");
    assert_eq!(row["pressed"], false, "{told}");
    assert_ne!(walked.reached, Some(true), "{told}");
}

/// A Return whose answer never came back may have arrived: the walk counts it
/// as sent, reads nothing more — a background act that does not say the
/// foreground held ends every read — and never sends it again.
#[test]
fn a_return_whose_answer_was_lost_is_counted_and_never_sent_again() {
    let page = Acme::new();
    page.borrow_mut().loses_answers = true;
    let mut judge = Searching::new(&page);
    let walked = search_walk(&page, &mut judge);
    let told = story(&walked, &page.borrow());
    let page = page.borrow();
    assert_eq!(page.keys_sent(), 1, "{told}");
    assert_eq!(page.guarded.len(), 1, "{told}");
    assert_eq!(walked.pressed, 3, "{told}");
    // The answer never said the foreground held, so the walk reads nothing
    // more: the goal is neither claimed nor retried, and the walk ends here.
    assert_ne!(walked.reached, Some(true), "{told}");
    let row = walked.rows.last().expect("a row for the Return");
    assert_eq!(row["chosen"], SUBMIT, "{told}");
    assert_eq!(row["reason"], SUBMIT_UNVERIFIED, "{told}");
    assert_eq!(row["pressed"], true, "{told}");
    assert_eq!(judge.offered.len(), 3, "{told}");
}

/// The world holds one Return for one verified entry — the one the helper
/// proved the field of — and spends it by being asked for it or by any act
/// after the entry.
#[test]
fn a_world_holds_one_return_for_one_verified_entry() {
    let page = Acme::new();
    world_over!(&page, world, {
        assert!(!world.can_submit(), "nothing was typed");
        assert_eq!(world.submit(), Submitted::refused(NO_SUBMIT));
        assert!(matches!(entered(&page, &mut world), Typed::Entered { .. }));
        assert!(world.can_submit(), "a verified entry, proved by the helper");
        assert_eq!(world.submit(), Submitted::Sent);
        assert!(!world.can_submit(), "spent by being asked for");
        assert_eq!(world.submit(), Submitted::refused(NO_SUBMIT));
    });
    assert_eq!(page.borrow().keys_sent(), 1);
    assert_eq!(page.borrow().guarded.len(), 1);

    // Anything the world does after the entry leaves the entry behind.
    let page = Acme::new();
    world_over!(&page, world, {
        assert!(matches!(entered(&page, &mut world), Typed::Entered { .. }));
        assert!(world.can_submit());
        let footer = page.borrow().mark("공지사항");
        assert!(world.press(footer));
        assert!(!world.can_submit(), "a press after the entry spends it");
        world.look().expect("the page");
        assert!(!world.can_submit(), "and looking does not give it back");
        assert_eq!(world.submit(), Submitted::refused(NO_SUBMIT));
    });
    assert_eq!(page.borrow().keys_sent(), 0);
}

/// The Return needs what a verified entry on a desktop app leaves behind. An
/// entry that read back unverified, a helper that gave no proof, a window that
/// changed and a page that reflowed each leave the world with no Return, and
/// a world that is asked anyway sends no key.
#[test]
fn a_world_without_what_a_verified_entry_leaves_holds_no_return() {
    type Change = fn(&mut Acme);
    let cases: [(&str, Change); 4] = [
        ("unverified", |page| page.reads_back = false),
        ("no proof", |page| page.gives_proof = false),
        ("window", |page| page.moves_window = true),
        ("page", |page| page.reflows = true),
    ];
    for (why, change) in cases {
        let page = Acme::new();
        change(&mut page.borrow_mut());
        world_over!(&page, world, {
            let typed = entered(&page, &mut world);
            assert_eq!(
                matches!(typed, Typed::Unverified { .. }),
                why == "unverified",
                "{why}"
            );
            assert!(!world.can_submit(), "{why}");
            // A Return that was earned and no longer stands says it moved;
            // one never earned says there was nothing to send.
            let word = if matches!(why, "window" | "page") {
                SUBMIT_MOVED
            } else {
                NO_SUBMIT
            };
            assert_eq!(world.submit(), Submitted::refused(word), "{why}");
        });
        assert_eq!(page.borrow().keys_sent(), 0, "{why}");
    }
}

/// Typing is refused on a phone, so a phone has no verified entry and no
/// Return; and a browser pane's key road reads no digest of what the field
/// holds, so an entry in a pane earns none either — but for a search field's,
/// which the look says in so many words (the test after this one).
#[test]
fn a_phone_and_a_browser_pane_hold_no_return() {
    use zerocode_core::computer_use::EmulatorPlatform;
    use zerocode_core::screen_action::snapshot;

    let phone_calls = RefCell::new(Vec::<Vec<String>>::new());
    let mut phone_road = |_: RecipeTool, argv: &[String], _: &[String]| {
        phone_calls.borrow_mut().push(argv.to_vec());
        TeamAnswer {
            exit_code: 0,
            stdout: "{}".into(),
            stderr: String::new(),
        }
    };
    let mut phone = GoalWorld::new(
        &mut phone_road,
        Aim::Phone {
            platform: EmulatorPlatform::Ios,
            device: "iPhone".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    );
    assert!(!phone.types(), "a phone is never typed into");
    assert!(matches!(phone.type_into(1, GOAL), Typed::Refused(_)));
    assert!(!phone.can_submit());
    assert_eq!(phone.submit(), Submitted::refused(NO_SUBMIT));
    drop(phone);
    assert!(
        phone_calls
            .borrow()
            .iter()
            .all(|argv| argv[0] != "press-key"),
        "{:?}",
        phone_calls.borrow()
    );

    let marks = json!({
        "items": [{ "mark": 1, "role": "textbox", "tag": "input", "label": "City",
                    "selector": "#q", "centerX": 120.0, "centerY": 40.0 }],
        "count": 1,
        (snapshot::EPOCH_KEY): "doc-1",
        (snapshot::FIELDS_KEY): [{ "mark": 1, "kind": "text", "secret": false,
            "label": "Destination", "placeholder": "City", "near": "Travel search",
            "value": "" }],
    })
    .to_string();
    let pane_calls = RefCell::new(Vec::<Vec<String>>::new());
    let mut pane_road = |_: RecipeTool, argv: &[String], _: &[String]| {
        pane_calls.borrow_mut().push(argv.to_vec());
        TeamAnswer {
            exit_code: 0,
            stdout: if argv[0] == "marks" {
                marks.clone()
            } else {
                "{}".into()
            },
            stderr: String::new(),
        }
    };
    let (pen, _, _) = Pen::writing(QUERY);
    let mut pane = GoalWorld::new(
        &mut pane_road,
        Aim::Pane {
            label: "browser-9".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .writing(Box::new(pen))
    .remembering(memory());
    pane.look().expect("the page");
    assert!(matches!(pane.type_into(1, GOAL), Typed::Entered { .. }));
    assert!(
        !pane.can_submit(),
        "a verified entry in a pane earns no Return"
    );
    assert_eq!(pane.submit(), Submitted::refused(NO_SUBMIT));
    drop(pane);
    let verbs: Vec<String> = pane_calls
        .borrow()
        .iter()
        .map(|argv| argv[0].clone())
        .collect();
    assert!(
        verbs
            .iter()
            .all(|verb| matches!(verb.as_str(), "marks" | "click" | "type")),
        "no key went to the page: {verbs:?}"
    );
}

/// A search typed on a page is sent with one Return, to the field it went into
/// by the look's own selector — and only where the look says the page searches
/// there: what any other field would send is not a walk's to send. A page that
/// was replaced after the entry is not the one typed into, a form whose button
/// the door holds is said as held, and a key whose answer was lost is counted.
#[test]
fn a_search_typed_on_a_page_is_sent_with_one_return_from_its_own_field() {
    use zerocode_core::computer_use::{WALK_HELD_PRESS_SAID, walk_words};
    use zerocode_core::screen_action::snapshot;

    let run = |search: Option<bool>, after: &str, key: (i32, &str)| {
        let looks = Cell::new(0);
        let keys = RefCell::new(Vec::<Vec<String>>::new());
        let mut road = |_: RecipeTool, argv: &[String], _: &[String]| {
            let mut answer = TeamAnswer {
                exit_code: 0,
                stdout: "{}".into(),
                stderr: String::new(),
            };
            if argv[0] == "marks" {
                looks.set(looks.get() + 1);
                let epoch = if looks.get() == 1 { "doc-1" } else { after };
                let mut field = json!({ "mark": 1, "kind": "text", "secret": false, "value": "",
                    "label": "검색어", "placeholder": "", "near": "" });
                if let Some(search) = search {
                    field[snapshot::FIELD_SEARCH_KEY] = json!(search);
                }
                answer.stdout = json!({
                    "items": [{ "mark": 1, "role": "textbox", "tag": "input", "label": "검색어",
                                "selector": "#q", "centerX": 120.0, "centerY": 40.0 }],
                    "count": 1,
                    (snapshot::EPOCH_KEY): epoch,
                    (snapshot::FIELDS_KEY): [field],
                })
                .to_string();
            } else if argv[0] == "press" {
                keys.borrow_mut().push(argv.to_vec());
                (answer.exit_code, answer.stderr) = (key.0, key.1.into());
            }
            answer
        };
        let (pen, _, _) = Pen::writing(QUERY);
        let mut pane = GoalWorld::new(
            &mut road,
            Aim::Pane {
                label: "browser-9".into(),
            },
            Seen::default(),
            None,
            60_000,
            0,
        )
        .writing(Box::new(pen))
        .remembering(memory());
        pane.look().expect("the page");
        assert!(matches!(pane.type_into(1, GOAL), Typed::Entered { .. }));
        pane.look().expect("the page after the entry");
        let offered = pane.can_submit();
        let sent = pane.submit();
        assert_eq!(pane.submit(), Submitted::refused(NO_SUBMIT), "one Return");
        drop(pane);
        (offered, sent, keys.take())
    };
    let one_key = vec![
        ["press", "browser-9", "enter", "#q"]
            .map(String::from)
            .to_vec(),
    ];

    assert_eq!(
        run(Some(true), "doc-1", (0, "")),
        (true, Submitted::Sent, one_key.clone())
    );
    for not_said in [Some(false), None] {
        assert_eq!(
            run(not_said, "doc-1", (0, "")),
            (false, Submitted::refused(NO_SUBMIT), vec![]),
            "{not_said:?}"
        );
    }
    assert_eq!(
        run(Some(true), "doc-2", (0, "")),
        (false, Submitted::refused(SUBMIT_MOVED), vec![]),
        "another page's field of the same selector"
    );
    assert_eq!(
        run(Some(true), "doc-1", (1, WALK_HELD_PRESS_SAID)),
        (
            true,
            Submitted::refused(walk_words::PRESS_HELD),
            one_key.clone()
        )
    );
    assert_eq!(
        run(Some(true), "doc-1", (1, "")),
        (true, Submitted::Unverified, one_key)
    );
}

// ---- A search overlay whose field already holds the focus (t-198057) ----
//
// The walk measured on 2026-12-20 pressed the search button and was shown an
// overlay: one empty plain text field that already held the keyboard focus,
// and a recent search whose words were the goal's own. The judge split its
// answer between pressing the field — which does nothing, the focus is
// already there — and entering the text, and the press floor sat between the
// two: the walk pressed the field or was barred, and typed nothing. The
// question offers that field through the entry alone, and everything else it
// offered is offered as before.

use std::cell::Cell;

use zerocode_core::jev::choice::ChoiceRefusal;
use zerocode_core::screen_action::{ActionRefusal, Chosen};

use super::{Done, Options, Pending, run_with};

/// What a caller gave the walk to type (`walk --value`).
const GIVEN: &str = "acme wallet";
/// Where the overlay's field is, in the window.
const FIELD_AT: (f64, f64, f64, f64) = (860.0, 102.0, 300.0, 36.0);

impl Acme {
    /// The page whose search overlay opens on its field, with a recent
    /// search listed under it.
    fn overlay() -> Rc<RefCell<Self>> {
        let page = Self::new();
        {
            let mut open = page.borrow_mut();
            open.autofocus = true;
            open.recent = true;
        }
        page
    }
}

/// A judge that answers the way the measured one split once the overlay was
/// open: it is surer of pressing the field — which already holds the
/// keyboard focus — than of entering text into it, and presses the field
/// whenever the question offers that press. Otherwise it enters text, when
/// the question offers that.
struct Splitting {
    page: Rc<RefCell<Acme>>,
    /// How sure it is of pressing the field, of entering text and of the
    /// Return.
    press_field: f64,
    entry: f64,
    send: f64,
    /// Every question it was asked, in order, and the numbers the page's
    /// field and its recent search had in the look each was asked on.
    asked: Vec<ActionAsk>,
    fields: Vec<Option<usize>>,
    recents: Vec<Option<usize>>,
}

impl Splitting {
    fn new(page: &Rc<RefCell<Acme>>) -> Self {
        Self {
            page: Rc::clone(page),
            press_field: 0.55,
            entry: 0.6,
            send: 0.9,
            asked: Vec::new(),
            fields: Vec::new(),
            recents: Vec::new(),
        }
    }

    /// The same judge, sure of pressing the field to `confidence`.
    fn pressing_at(mut self, confidence: f64) -> Self {
        self.press_field = confidence;
        self
    }

    /// The same judge, sure of entering text to `confidence`.
    fn entering_at(mut self, confidence: f64) -> Self {
        self.entry = confidence;
        self
    }
}

impl ActionJudge for Splitting {
    fn choose(&mut self, ask: &ActionAsk) -> Judged {
        let options = ask.options();
        let has = |word: &str| options.iter().any(|option| option == word);
        let said = |word: &str| {
            ask.state["pressed"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .any(|line| line.starts_with(word))
        };
        let (stage, button, field, recent) = {
            let page = self.page.borrow();
            (
                page.stage,
                format!("mark:{}", page.mark(BUTTON)),
                page.mark_of(FIELD),
                page.mark_of(RECENT),
            )
        };
        self.asked.push(ask.clone());
        self.fields.push(field);
        self.recents.push(recent);
        let field = field.map(|mark| format!("mark:{mark}"));
        let press = field.clone().filter(|press| has(press));
        let (chosen, confidence) = if said(SUBMIT) {
            (DONE.to_string(), 0.9)
        } else if has(SUBMIT) {
            (SUBMIT.to_string(), self.send)
        } else if stage == Stage::Start {
            (button, 0.9)
        } else if let Some(press) = press {
            (press, self.press_field)
        } else if has("type_text") {
            ("type_text".to_string(), self.entry)
        } else {
            (GIVE_UP.to_string(), 0.9)
        };
        let picks: Vec<(&str, &str)> = field
            .as_deref()
            .map(|field| ("type_target", field))
            .into_iter()
            .collect();
        Judged::Chose(
            ask.read_all(&answers_of(ask, &chosen, confidence, &picks))
                .expect("the judge answers what the question offered"),
        )
    }
}

/// What the question the walk asked on the open overlay must be: the field's
/// press is nowhere in it — not among the options, not among the press
/// options a second reader reads, not in the action head — while the field
/// is still a candidate, still described, and still the one the entry is
/// into. The field's number in that look.
fn assert_the_press_is_withheld(judge: &Splitting, told: &str) -> usize {
    let overlay = judge
        .asked
        .get(1)
        .unwrap_or_else(|| panic!("the walk asked no question on the overlay: {told}"));
    let field = judge.fields[1].unwrap_or_else(|| panic!("the overlay showed no field: {told}"));
    let press = format!("mark:{field}");
    let offered = overlay.options();
    assert!(
        !offered.contains(&press),
        "the no-op press of the focused empty field is offered: {offered:?}: {told}"
    );
    assert!(
        !overlay.press_options().contains(&press),
        "and a second reader is offered it: {told}"
    );
    assert!(
        overlay.questions["action"]["criteria"]
            .get(&press)
            .is_none(),
        "and the action head describes it: {told}"
    );
    assert!(
        offered.iter().any(|option| option == "type_text"),
        "the field is entered into: {offered:?}: {told}"
    );
    assert_eq!(overlay.typing(), [field], "{told}");
    assert!(
        overlay.marks().contains(&field),
        "the field is still one of the candidates: {told}"
    );
    // Its description stays in the question: among the candidates, and in the
    // entry's own words, which name it the way its candidate line does.
    let candidates = overlay.state["candidates"]
        .as_array()
        .unwrap_or_else(|| panic!("a question with candidates: {told}"));
    let line = candidates
        .iter()
        .filter_map(Value::as_str)
        .find(|line| line.contains(FIELD))
        .unwrap_or_else(|| panic!("the field's line is gone from the candidates: {told}"));
    let entry = overlay.questions["action"]["criteria"]["type_text"]
        .as_str()
        .unwrap_or_else(|| panic!("the entry says what it means: {told}"));
    assert!(
        entry.contains(line),
        "the entry does not name the field the way its candidate line does: {entry}: {told}"
    );
    // The recent search, and every other control, is offered as ever.
    let recent =
        judge.recents[1].unwrap_or_else(|| panic!("the overlay listed no recent search: {told}"));
    assert!(
        offered.contains(&format!("mark:{recent}")),
        "the recent search is offered: {offered:?}: {told}"
    );
    // An answer that names the withheld press is an unknown option.
    assert_eq!(
        overlay.read_all(&answers_of(overlay, &press, 0.9, &[])),
        Err(ActionRefusal::Choice(ChoiceRefusal::UnknownOption)),
        "{told}"
    );
    assert_eq!(
        overlay.choice_of(&press, 0.9),
        Err(ActionRefusal::Choice(ChoiceRefusal::UnknownOption)),
        "{told}"
    );
    field
}

/// The measured walk, one judgment later. The overlay's field is empty and
/// already holds the focus, and the question offers it through the entry
/// alone: the walk enters the text it was given, once, at or above the
/// floor, and the question after the entry — and no question before it —
/// offers the Return that sends it. Whether the judge was surer of pressing
/// the field than the floor (it pressed a field that was already focused) or
/// a hair under it (it was barred) is no longer a question it is asked.
#[test]
fn a_focused_empty_search_field_is_entered_into_and_its_press_is_never_offered() {
    for press_field in [0.55, 0.45] {
        for entry in [0.5, 0.6] {
            let page = Acme::overlay();
            let mut judge = Splitting::new(&page)
                .pressing_at(press_field)
                .entering_at(entry);
            let (walked, writes) = search_walk_given(&page, &mut judge, Some(GIVEN));
            let told = format!(
                "press {press_field}, entry {entry}: {}",
                story(&walked, &page.borrow())
            );
            assert_the_press_is_withheld(&judge, &told);

            let page = page.borrow();
            assert_eq!(walked.typed, 1, "the value went in once: {told}");
            assert_eq!(
                page.calls
                    .iter()
                    .filter(|argv| argv[0] == "set-value")
                    .count(),
                1,
                "{told}"
            );
            assert_eq!(page.held, GIVEN, "the given text, nothing else: {told}");
            assert_eq!(writes, 0, "the writer was asked for a given text: {told}");
            // The Return is offered once: to the question right after the
            // verified entry, and to none before it.
            let offered: Vec<bool> = judge
                .asked
                .iter()
                .map(|ask| ask.options().iter().any(|option| option == SUBMIT))
                .collect();
            assert_eq!(offered, [false, false, true], "{told}");
            assert_eq!(page.stage, Stage::Results, "{told}");
            assert_eq!(walked.reached, Some(true), "{told}");
            assert_eq!(page.keys_sent(), 1, "{told}");
        }
    }
}

/// An entry under the press floor is barred as every press is, and nothing is
/// entered; the field's press was never what stood in its way.
#[test]
fn an_entry_into_the_focused_field_under_the_floor_is_barred_and_enters_nothing() {
    for entry in [0.3, 0.45] {
        let page = Acme::overlay();
        let mut judge = Splitting::new(&page).entering_at(entry);
        let (walked, _) = search_walk_given(&page, &mut judge, Some(GIVEN));
        let told = format!("entry {entry}: {}", story(&walked, &page.borrow()));
        assert_the_press_is_withheld(&judge, &told);
        let page = page.borrow();
        assert_eq!(walked.typed, 0, "{told}");
        assert!(
            page.calls.iter().all(|argv| argv[0] != "set-value"),
            "nothing reached the field: {told}"
        );
        assert_eq!(page.held, "", "{told}");
        assert_eq!(page.stage, Stage::Opened, "{told}");
        let row = walked.rows.last().expect("a row for the entry");
        assert_eq!(row["barred"], "low_confidence", "{told}");
        assert_eq!(row["operation"], "type_text", "{told}");
        assert_eq!(row["pressed"], false, "{told}");
        assert_eq!(judge.asked.len(), 2, "the walk ended at the entry: {told}");
        assert!(
            judge
                .asked
                .iter()
                .all(|ask| !ask.options().iter().any(|option| option == SUBMIT)),
            "no Return is offered before a verified entry: {told}"
        );
    }
}

/// The same overlay without a text from the caller: the writer writes it, once,
/// and the press of the focused field is withheld here as well.
#[test]
fn the_writer_road_withholds_the_press_of_the_focused_empty_field_too() {
    let page = Acme::overlay();
    let mut judge = Splitting::new(&page);
    let (walked, writes) = search_walk_given(&page, &mut judge, None);
    let told = story(&walked, &page.borrow());
    assert_the_press_is_withheld(&judge, &told);
    let page = page.borrow();
    assert_eq!(writes, 1, "the writer wrote the one value: {told}");
    assert_eq!(page.held, QUERY, "{told}");
    assert_eq!(walked.typed, 1, "{told}");
    assert_eq!(page.stage, Stage::Results, "{told}");
}

/// A caller's text needs no writer: `walk --value` types it when no value
/// writer is set up, and the walk sends it as it sends a written one. With
/// the text spent and no writer, the walk offers no entry at all.
#[test]
fn a_given_text_is_typed_without_a_writer_and_sent_with_one_guarded_return() {
    let page = Acme::overlay();
    let mut judge = Splitting::new(&page);
    let (walked, writes) = search_walk_in(&page, &mut judge, Some(GIVEN), false);
    let told = story(&walked, &page.borrow());
    assert_the_press_is_withheld(&judge, &told);
    let page = page.borrow();
    assert_eq!(writes, 0, "{told}");
    assert_eq!(page.held, GIVEN, "{told}");
    assert_eq!(walked.typed, 1, "{told}");
    assert_eq!(page.guarded.len(), 1, "{told}");
    assert_eq!(
        page.guarded[0]["expectedValueSha256"],
        digest_of(GIVEN),
        "the Return is held to the given text: {told}"
    );
    let typed = walked
        .rows
        .iter()
        .find_map(|row| row.get(TYPED))
        .unwrap_or_else(|| panic!("a row for the entry: {told}"));
    assert_eq!(typed, &json!({ "source": "given", "chars": 11 }), "{told}");
    let rows = serde_json::to_string(&walked.rows).expect("rows");
    assert!(!rows.contains(GIVEN), "a row holds the text: {rows}");

    // No text and no writer: nothing to enter, so the overlay is asked as it
    // was — the press of the field is offered, the entry is not.
    let bare = Acme::overlay();
    let mut judge = Splitting::new(&bare);
    let (walked, _) = search_walk_in(&bare, &mut judge, None, false);
    let told = story(&walked, &bare.borrow());
    let overlay = &judge.asked[1];
    let field = judge.fields[1].expect("the overlay's field");
    assert!(
        overlay.options().contains(&format!("mark:{field}")),
        "{told}"
    );
    assert!(overlay.typing().is_empty(), "{told}");
    assert!(
        !overlay.options().iter().any(|option| option == "type_text"),
        "{told}"
    );
    assert_eq!(walked.typed, 0, "{told}");
}

/// A judge that only keeps what it was asked and gives up.
struct Asking {
    asked: Vec<ActionAsk>,
}

impl ActionJudge for Asking {
    fn choose(&mut self, ask: &ActionAsk) -> Judged {
        self.asked.push(ask.clone());
        Judged::Chose(
            ask.read_all(&answers_of(ask, GIVE_UP, 0.9, &[]))
                .expect("the judge answers what the question offered"),
        )
    }
}

/// The overlay as one look: two links, the faces the case is about, the
/// recent search and the 검색 button.
fn overlay_look(faces: Vec<Face>) -> Chrome {
    let mut page = links(&["홈", "스타일"], 104.0, 100.0);
    page.extend(faces);
    page.push(Face::new("AXLink", RECENT, (860.0, 144.0, 300.0, 28.0)));
    page.push(Face::new("AXButton", BUTTON, (1170.0, 102.0, 64.0, 36.0)));
    numbered(&page, "Google Chrome\nMarketplace home", WINDOW_ID, 0)
}

/// The question a goal walk over the one look `look` asks first, given the
/// text its caller gave it, and a writer a person set up or none.
fn first_question(look: &Chrome, given: Option<&str>, writer: bool) -> ActionAsk {
    let mut road = |_: RecipeTool, argv: &[String], _: &[String]| TeamAnswer {
        exit_code: 0,
        stdout: if argv[0] == "observe" {
            look.answer.clone()
        } else {
            "{}".to_string()
        },
        stderr: String::new(),
    };
    let (pen, _, _) = Pen::writing(QUERY);
    let world = GoalWorld::new(
        &mut road,
        Aim::App {
            name: "Google Chrome".into(),
        },
        Seen::default(),
        Some(RESULTS.into()),
        60_000,
        0,
    )
    .background(true)
    .given(given.map(str::to_string))
    .remembering(memory());
    let mut world = if writer {
        world.writing(Box::new(pen))
    } else {
        world
    };
    let errand = Errand {
        goal: GOAL,
        why: Why::Goal { steps: 1 },
        flow: None,
        moves_money: false,
    };
    let mut judge = Asking { asked: Vec::new() };
    run(Mode::On, true, &errand, &mut judge, &mut world);
    judge
        .asked
        .into_iter()
        .next()
        .expect("the walk asked a question")
}

/// The press stays where today's walk offers it: on every field that is not
/// an editable, focused, empty one the walk may type into — an unfocused one,
/// one that holds text, a focused picker or a secret field the helper reads
/// no plain input of — and wherever the walk may not type at all: its text
/// spent and no writer, or a phone.
#[test]
fn the_press_stays_wherever_the_field_is_not_a_focused_empty_one_the_walk_may_type_into() {
    struct Case {
        why: &'static str,
        faces: Vec<Face>,
        /// The control whose press the case is about, by its words.
        control: &'static str,
        given: bool,
        writer: bool,
        /// Whether the question offers an entry at all.
        types: bool,
        /// Whether the control's press is offered.
        offered: bool,
    }
    let field = |holds: &str| Face::field(FIELD, FIELD_AT, holds);
    let cases = [
        Case {
            why: "the measured overlay, for the control",
            faces: vec![field("").focused()],
            control: FIELD,
            given: true,
            writer: false,
            types: true,
            offered: false,
        },
        Case {
            why: "an unfocused empty field",
            faces: vec![field("")],
            control: FIELD,
            given: true,
            writer: true,
            types: true,
            offered: true,
        },
        Case {
            why: "a focused field that holds text",
            faces: vec![field("acme").focused()],
            control: FIELD,
            given: true,
            writer: true,
            types: true,
            offered: true,
        },
        Case {
            why: "a focused read-only picker beside an unfocused field",
            faces: vec![
                Face::new("AXPopUpButton", "Sort", (700.0, 102.0, 120.0, 36.0)).focused(),
                field(""),
            ],
            control: "Sort",
            given: true,
            writer: true,
            types: true,
            offered: true,
        },
        Case {
            why: "a focused secret field beside an unfocused field",
            faces: vec![
                Face::new("AXTextField", "Password", (700.0, 102.0, 120.0, 36.0)).focused(),
                field(""),
            ],
            control: "Password",
            given: true,
            writer: true,
            types: true,
            offered: true,
        },
        Case {
            why: "a focused empty field whose caller's text is spent, and no writer",
            faces: vec![field("").focused()],
            control: FIELD,
            given: false,
            writer: false,
            types: false,
            offered: true,
        },
        Case {
            why: "a focused empty field with a writer and no caller's text",
            faces: vec![field("").focused()],
            control: FIELD,
            given: false,
            writer: true,
            types: true,
            offered: false,
        },
    ];
    for case in cases {
        let look = overlay_look(case.faces);
        let asked = first_question(&look, case.given.then_some(GIVEN), case.writer);
        let press = format!("mark:{}", look.mark(case.control));
        let options = asked.options();
        assert_eq!(
            options.contains(&press),
            case.offered,
            "{}: {options:?}",
            case.why
        );
        assert_eq!(
            asked.press_options().contains(&press),
            case.offered,
            "{}",
            case.why
        );
        assert_eq!(
            options.iter().any(|option| option == "type_text"),
            case.types,
            "{}: {options:?}",
            case.why
        );
        // Whatever is withheld, the screen's controls are all still
        // candidates, and its numbers are the ones the look handed out.
        assert!(
            asked.marks().contains(&look.mark(case.control)),
            "{}",
            case.why
        );
    }

    // A phone is never typed into, a caller's text or not.
    let mut phone_road = |_: RecipeTool, _: &[String], _: &[String]| TeamAnswer {
        exit_code: 0,
        stdout: "{}".to_string(),
        stderr: String::new(),
    };
    let phone = GoalWorld::new(
        &mut phone_road,
        Aim::Phone {
            platform: zerocode_core::computer_use::EmulatorPlatform::Ios,
            device: "iPhone".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .given(Some(GIVEN.to_string()));
    assert!(!phone.types(), "a phone offers no entry");
}

/// Several fields on the screen — the page's two, and the browser's own
/// address field — one of them focused and empty: only that one's press is
/// withheld. The field head still asks which of them the entry is into, with
/// every one on offer, and the other fields are pressed as before.
#[test]
fn with_two_fields_only_the_focused_empty_ones_press_is_withheld() {
    const OTHER: &str = "Coupon code";
    let coupon = || Face::field(OTHER, (860.0, 190.0, 300.0, 36.0), "");
    let look = overlay_look(vec![Face::field(FIELD, FIELD_AT, "").focused(), coupon()]);
    let (focused, other, address) = (
        look.mark(FIELD),
        look.mark(OTHER),
        look.mark("주소 및 검색창"),
    );
    let asked = first_question(&look, Some(GIVEN), true);
    let options = asked.options();
    assert!(!options.contains(&format!("mark:{focused}")), "{options:?}");
    assert!(options.contains(&format!("mark:{other}")), "{options:?}");
    assert!(options.contains(&format!("mark:{address}")), "{options:?}");
    assert!(options.iter().any(|option| option == "type_text"));
    let mut fields = [focused, other, address];
    fields.sort_unstable();
    let mut typing = asked.typing().to_vec();
    typing.sort_unstable();
    assert_eq!(typing, fields);
    let mut targets: Vec<&String> = asked.questions["type_target"]["criteria"]
        .as_object()
        .expect("fields are asked in a head of their own")
        .keys()
        .collect();
    targets.sort();
    let mut every: Vec<String> = fields.iter().map(|mark| format!("mark:{mark}")).collect();
    every.sort();
    assert_eq!(targets, every.iter().collect::<Vec<_>>());
    // Each is named by its own candidate line, withheld or not.
    for mark in fields {
        let line = asked.questions["type_target"]["criteria"][format!("mark:{mark}")]
            .as_str()
            .expect("a line for the field");
        assert!(
            asked.state["candidates"]
                .as_array()
                .expect("candidates")
                .iter()
                .any(|candidate| candidate == line),
            "{line}"
        );
    }
    // With a head naming the fields, the entry's own words name none.
    let unfocused = overlay_look(vec![Face::field(FIELD, FIELD_AT, ""), coupon()]);
    let plain = first_question(&unfocused, Some(GIVEN), true);
    assert_eq!(
        asked.questions["action"]["criteria"]["type_text"],
        plain.questions["action"]["criteria"]["type_text"]
    );
    // The entry is into the withheld field when the field head says so.
    let target = format!("mark:{focused}");
    let read = asked
        .read_all(&answers_of(
            &asked,
            "type_text",
            0.9,
            &[("type_target", target.as_str())],
        ))
        .expect("a whole answer");
    assert_eq!(read.choice.chosen, Chosen::Type(focused));
}

/// A page of the overlay's controls beside the field: a button that does
/// nothing to the field, and the recent search.
fn two_looks(first_has_focus: bool) -> [Chrome; 2] {
    let page = |focus: bool| {
        let field = Face::field(FIELD, FIELD_AT, "");
        overlay_look(vec![
            if focus { field.focused() } else { field },
            Face::new("AXButton", "필터", (700.0, 102.0, 120.0, 36.0)),
        ])
    };
    [page(first_has_focus), page(!first_has_focus)]
}

/// A page that shows its `looks` one after another: each press moves it to
/// the next, and an entry reads back verified.
struct Pages {
    looks: Vec<Chrome>,
    at: Cell<usize>,
    /// Whether an entry moves the page on, as a press does.
    entry_moves: bool,
}

impl Pages {
    fn answer(&self, argv: &[String]) -> TeamAnswer {
        match argv[0].as_str() {
            "observe" => TeamAnswer {
                exit_code: 0,
                stdout: self.looks[self.at.get()].answer.clone(),
                stderr: String::new(),
            },
            verb @ ("click" | "set-value") => {
                if verb == "click" || self.entry_moves {
                    self.at.set((self.at.get() + 1).min(self.looks.len() - 1));
                }
                Acme::said(&json!({
                    "action": {
                        "path": "accessibility", "targetWindowId": WINDOW_ID,
                        "delivery": "delivered_verified", "verification": { "state": "verified" },
                        "background": { "requested": true, "foregroundUnchanged": true },
                    }
                }))
            }
            other => panic!("the page has no answer for {other:?}: {argv:?}"),
        }
    }
}

/// A judge that asks ahead: it presses the control it was told to at its
/// first question, enters text when a question offers it, and gives up when
/// none does. What it was asked in turn and what it began ahead are kept.
struct Ahead {
    first: usize,
    asked: Vec<ActionAsk>,
    begun: Vec<ActionAsk>,
}

impl Ahead {
    fn answer(&self, ask: &ActionAsk, first: bool) -> Judged {
        let chosen = if first {
            format!("mark:{}", self.first)
        } else if ask.options().iter().any(|option| option == "type_text") {
            "type_text".to_string()
        } else {
            GIVE_UP.to_string()
        };
        Judged::Chose(
            ask.read_all(&answers_of(ask, &chosen, 0.9, &[]))
                .expect("the judge answers what the question offered"),
        )
    }
}

impl ActionJudge for Ahead {
    fn choose(&mut self, ask: &ActionAsk) -> Judged {
        let first = self.asked.is_empty();
        self.asked.push(ask.clone());
        self.answer(ask, first)
    }

    fn begin(&mut self, ask: &ActionAsk) -> Option<Pending> {
        self.begun.push(ask.clone());
        let judged = self.answer(ask, false);
        let (done, waited) = std::sync::mpsc::channel();
        done.send(Done {
            judged,
            spent: None,
        })
        .ok()?;
        Some(Pending::new(ask.clone(), waited))
    }
}

/// Focus is read from the look a question is built on and carried to no other.
/// A press that moves the focus between the look a question was asked ahead on
/// and the look the walk takes next leaves the two questions unequal, so the
/// answer in flight is dropped and the walk asks the fresh look in turn — and
/// the question begun ahead withheld, or offered, the press by the focus of
/// the look it was begun on, never the one that came after.
#[test]
fn focus_comes_only_from_the_look_the_question_is_built_on_even_when_asking_ahead() {
    for (gains_focus, ahead_offers, fresh_offers) in [(true, true, false), (false, false, true)] {
        let looks = two_looks(!gains_focus);
        let (field, filter) = (looks[0].mark(FIELD), looks[0].mark("필터"));
        assert_eq!(field, looks[1].mark(FIELD), "the look numbers the same");
        let pages = Pages {
            looks: Vec::from(looks),
            at: Cell::new(0),
            entry_moves: false,
        };
        let mut road = |_: RecipeTool, argv: &[String], _: &[String]| pages.answer(argv);
        let mut world = GoalWorld::new(
            &mut road,
            Aim::App {
                name: "Google Chrome".into(),
            },
            Seen::default(),
            None,
            60_000,
            0,
        )
        .background(true)
        .given(Some(GIVEN.to_string()))
        .remembering(memory());
        let errand = Errand {
            goal: GOAL,
            why: Why::Goal { steps: 12 },
            flow: None,
            moves_money: false,
        };
        let mut judge = Ahead {
            first: filter,
            asked: Vec::new(),
            begun: Vec::new(),
        };
        let walked = run_with(
            Mode::On,
            true,
            Branching::OFF,
            &errand,
            &mut judge,
            &mut world,
            Options {
                overlap: true,
                ..Options::default()
            },
            None,
        );
        drop(world);
        let told = format!(
            "gains focus {gains_focus}: {}",
            serde_json::to_string(&walked.rows).expect("rows")
        );
        let press = format!("mark:{field}");
        let ahead = judge
            .begun
            .first()
            .unwrap_or_else(|| panic!("a question was begun ahead: {told}"));
        assert_eq!(
            ahead.options().contains(&press),
            ahead_offers,
            "the question begun ahead is about the look it was begun on: {told}"
        );
        let fresh = judge
            .asked
            .get(1)
            .unwrap_or_else(|| panic!("the walk asked the fresh look in turn: {told}"));
        assert_eq!(
            fresh.options().contains(&press),
            fresh_offers,
            "the fresh look's question is about the fresh look: {told}"
        );
        assert_eq!(
            (walked.overlapped, walked.discarded),
            (0, 1),
            "the answer begun ahead was not used: {told}"
        );
        assert_eq!(
            walked.typed, 1,
            "the fresh question's answer entered: {told}"
        );
        assert_eq!(
            judge.asked[0].options().contains(&press),
            gains_focus,
            "the first question is about the first look: {told}"
        );
    }
}

/// A judge that enters text, into the field it was told to, whenever a
/// question offers an entry, and gives up when none does. Every question it
/// was asked is kept.
struct Entering {
    field: usize,
    asked: Vec<ActionAsk>,
}

impl ActionJudge for Entering {
    fn choose(&mut self, ask: &ActionAsk) -> Judged {
        self.asked.push(ask.clone());
        let chosen = if ask.options().iter().any(|option| option == "type_text") {
            "type_text"
        } else {
            GIVE_UP
        };
        let target = format!("mark:{}", self.field);
        Judged::Chose(
            ask.read_all(&answers_of(
                ask,
                chosen,
                0.9,
                &[("type_target", target.as_str())],
            ))
            .expect("the judge answers what the question offered"),
        )
    }
}

/// What a caller gave the walk to type is spent by the one entry that goes in,
/// and with no writer behind the walk nothing is left to enter after it: a
/// focused empty field the next screen shows is pressed as ever, because the
/// walk has no text to put in it — withholding its press would leave no way
/// into it at all.
#[test]
fn once_the_given_text_is_spent_a_later_focused_empty_field_is_pressed_as_ever() {
    const COUPON: &str = "Coupon code";
    let overlay = overlay_look(vec![
        Face::field(FIELD, FIELD_AT, "").focused(),
        Face::new("AXButton", "필터", (700.0, 102.0, 120.0, 36.0)),
    ]);
    let next = overlay_look(vec![
        Face::field(COUPON, (860.0, 190.0, 300.0, 36.0), "").focused(),
        Face::new("AXButton", "필터", (700.0, 102.0, 120.0, 36.0)),
    ]);
    let (field, coupon) = (overlay.mark(FIELD), next.mark(COUPON));
    let pages = Pages {
        looks: vec![overlay, next],
        at: Cell::new(0),
        entry_moves: true,
    };
    let mut road = |_: RecipeTool, argv: &[String], _: &[String]| pages.answer(argv);
    let mut world = GoalWorld::new(
        &mut road,
        Aim::App {
            name: "Google Chrome".into(),
        },
        Seen::default(),
        None,
        60_000,
        0,
    )
    .background(true)
    .given(Some(GIVEN.to_string()))
    .remembering(memory());
    let errand = Errand {
        goal: GOAL,
        why: Why::Goal { steps: 12 },
        flow: None,
        moves_money: false,
    };
    let mut judge = Entering {
        field,
        asked: Vec::new(),
    };
    let walked = run(Mode::On, true, &errand, &mut judge, &mut world);
    drop(world);
    let told = serde_json::to_string(&walked.rows).expect("rows");
    assert_eq!(walked.typed, 1, "the given text went in once: {told}");
    let [first, second, ..] = judge.asked.as_slice() else {
        panic!("the walk asked fewer than two questions: {told}");
    };
    // While the text is the walk's, the focused empty field is entered into.
    assert!(
        !first.options().contains(&format!("mark:{field}")),
        "{told}"
    );
    assert!(first.options().iter().any(|option| option == "type_text"));
    // Once it is spent, nothing is left to enter: the next field is pressed.
    assert!(
        second.options().contains(&format!("mark:{coupon}")),
        "{:?}: {told}",
        second.options()
    );
    assert!(
        !second.options().iter().any(|option| option == "type_text"),
        "{told}"
    );
    assert!(second.typing().is_empty(), "{told}");
}
