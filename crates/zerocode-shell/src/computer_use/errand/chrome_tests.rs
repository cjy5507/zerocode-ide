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
use super::{ActionJudge, Branching, Errand, Judged, Mode, Seen, Spent, Why, run};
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
    holds: Option<&'static str>,
}

impl Face {
    fn new(role: &'static str, name: &str, at: (f64, f64, f64, f64)) -> Self {
        Self {
            role,
            name: name.to_string(),
            at,
            holds: None,
        }
    }

    fn field(name: &str, at: (f64, f64, f64, f64), holds: &'static str) -> Self {
        Self {
            holds: Some(holds),
            ..Self::new("AXTextField", name, at)
        }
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
                if let Some(value) = face.holds {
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
