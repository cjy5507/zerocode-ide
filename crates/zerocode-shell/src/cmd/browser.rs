//! Browser commands.

use crate::*;

/// The form pair (`fields`, `fill`, and the same inside an `eval`).
pub(crate) mod form;
pub(crate) mod upload;
pub(crate) use form::{automate_fields, automate_fill, eval_script};

/// The callback channel is shared by find/grab/menu and the automation
/// surface below. A page owns every byte it returns, so both the engine wait
/// and the amount accepted back into Rust are bounded here, once.
pub(crate) const BROWSER_CALLBACK_DEADLINE: Duration = Duration::from_secs(5);
const BROWSER_CALLBACK_CAP: usize = 256_000;
const BROWSER_READ_CAP: usize = 20_000;
const BROWSER_READ_FULL_CAP: usize = 80_000;
const BROWSER_DOM_CAP: usize = 20_000;
pub(crate) const BROWSER_TITLE_CAP: usize = 500;
const BROWSER_URL_CAP: usize = 2_000;
const BROWSER_EVAL_CAP: usize = 64_000;
const BROWSER_EXPRESSION_CAP: usize = 64_000;
const BROWSER_SELECTOR_CAP: usize = 4_000;
const BROWSER_TYPE_CAP: usize = 100_000;
/// One `console`/`network` answer: the page-side `take` budget AND the cap
/// re-applied here. The ring itself holds 500 rows of up to 1,000 chars, so
/// a full read is several answers walked with `--since`.
pub(crate) const BROWSER_CONSOLE_CAP: usize = 20_000;
pub(crate) const BROWSER_NETWORK_CAP: usize = 20_000;
/// How long `wait` watches, at most, at least, and how often: the core's
/// browser table (`agent_browser`), which a recipe walk budgets by too.
pub(crate) use zerocode_core::agent_browser::{
    BROWSER_WAIT_DEFAULT_MS, BROWSER_WAIT_MAX_MS, BROWSER_WAIT_MIN_MS,
};
pub(crate) const BROWSER_WAIT_POLL: Duration =
    Duration::from_millis(zerocode_core::agent_browser::BROWSER_WAIT_POLL_MS);
/// The one badge renderer the desktop look and the browser marks share, and
/// the picture it paints on (`computer_use`), reached here so `screenshot
/// --marks` draws with no code of its own.
use crate::computer_use::marks::draw_badges;
use crate::computer_use::screenshot_png::RgbaImage;
use zerocode_core::computer_use_protocol::keys::ChordWrites;
/// `wait`'s refusal when the selector never showed — a walk reads it apart
/// from a dead pane or a wrong label (a Flow's baseline and oracle).
pub(crate) const WAIT_TIMED_OUT: &str = "시간 안에 셀렉터가 보이지 않았습니다";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BrowserReadReport {
    pub(crate) title: String,
    pub(crate) url: String,
    pub(crate) text: String,
    /// A selector read returns a deliberately reduced DOM copy. Live form
    /// values, script bodies and non-whitelisted attributes never cross.
    pub(crate) dom: Option<String>,
    /// The page's text went on past `text` (t-158182).
    pub(crate) truncated: bool,
    /// The document and a digest of all its words, whatever of them was asked
    /// for: a reading with the same one found the page as it was. Nothing where
    /// the page keeps its clock to itself.
    pub(crate) seen: String,
    /// Whose check asks for a person here ([`PERSON_CHECKS`]), when one does.
    pub(crate) asks: Option<&'static str>,
}

/// Where a check that asks "are you a person?" stands in a page, and whose it
/// is. Its words are in a frame of its maker's, or behind a shadow root it
/// keeps shut, so a read shows none of them and says that one stands. One that
/// only watches (`size=invisible`) asks nobody.
pub(crate) const PERSON_CHECKS: &[(&str, &str)] = &[
    (
        "iframe:is([src^='https://www.google.com/recaptcha/'], [src^='https://www.recaptcha.net/recaptcha/']):is([src*='/bframe?'], [src*='/anchor?']):not([src*='size=invisible'])",
        "reCAPTCHA",
    ),
    (
        "iframe[src^='https://newassets.hcaptcha.com/captcha/']",
        "hCaptcha",
    ),
    (
        "iframe[src^='https://geo.captcha-delivery.com/captcha/']",
        "DataDome",
    ),
    (":has(> [name='cf-turnstile-response'])", "Cloudflare"),
];

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BrowserInputReport {
    /// `dom-activation`, `editing-command`, `synthetic-events`, the stdin
    /// road's `value-setter`, a key press's `synthetic-keys` or a point
    /// press's `dom-point` (t-70755).
    pub(crate) method: String,
    /// Whether the path is expected to produce engine-trusted input events.
    pub(crate) trusted_events: bool,
    /// A fixed, credential-free statement of what the path cannot promise.
    pub(crate) limitation: Option<String>,
    /// What a click pressed: the element's rectangle in CSS pixels
    /// `[x, y, width, height]`, measured once by the script that pressed it
    /// (plan D11) — and the page's device pixel ratio, so a walk can ring
    /// it on the pane's frame.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) rect: Option<[f64; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) dpr: Option<f64>,
    /// The page's own clock when the press was made (`performance.now()`),
    /// from which a settle counts the document's stillness (t-6721).
    #[serde(skip)]
    pub(crate) pressed_at: Option<f64>,
    /// How the page settled after a press by number (t-6721), or by selector in
    /// a form its agent had read (t-41592) — said in the press's sentence
    /// ([`input_said`]); any other press by selector does not wait.
    #[serde(skip)]
    pub(crate) settle: Option<SettleReport>,
    /// What the page said after a press in a form its agent had read, set
    /// against that form: said below the press's sentence, in the page's own words.
    #[serde(skip)]
    pub(crate) after: Option<zerocode_core::browser_form::PressAfter>,
}

/// How a press's settle ended (t-6721): the core's verdict
/// ([`zerocode_core::agent_browser::settle_verdict`]) and why, how long it
/// took on the wall, in how many polls, and whether the page said it was
/// hidden — reported, never judged.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SettleReport {
    pub(crate) state: zerocode_core::agent_browser::Settle,
    pub(crate) why: zerocode_core::agent_browser::SettleWhy,
    pub(crate) ms: u64,
    pub(crate) polls: u32,
    pub(crate) hidden: Option<bool>,
}

/// The sentence the door answers a click or a typing with: what it did, then
/// the input path's facts in one parenthesis — `method`, `trusted-events`,
/// and for a press the rect and ratio — and the path's limitation after.
/// `pressed_rect` reads the rect back from this very sentence: the walk's
/// browser step sees the door's words, not the report.
pub(crate) const CLICK_SAID: &str = "클릭 이벤트를 보냈습니다";
pub(crate) const TYPED_SAID: &str = "입력했습니다";
pub(crate) const PRESSED_SAID: &str = "키 이벤트를 보냈습니다";
const INPUT_RECT_KEY: &str = "rect";
const INPUT_DPR_KEY: &str = "dpr";
/// The key the click script answers the page's clock at the press under.
const INPUT_PRESSED_AT_KEY: &str = "pressedAt";
/// Between the facts in the parenthesis (a rect's sides are joined by a
/// bare comma, so the separator is the comma and a space).
const INPUT_FACT_SEPARATOR: &str = ", ";

pub(crate) fn input_said(what: &str, report: &BrowserInputReport) -> String {
    let mut facts = format!(
        "method={}{INPUT_FACT_SEPARATOR}trusted-events={}",
        report.method, report.trusted_events
    );
    if let (Some([x, y, width, height]), Some(dpr)) = (report.rect, report.dpr) {
        facts.push_str(&format!(
            "{INPUT_FACT_SEPARATOR}{INPUT_RECT_KEY}={x},{y},{width},{height}{INPUT_FACT_SEPARATOR}{INPUT_DPR_KEY}={dpr}"
        ));
    }
    // A press by number says how its page settled (t-6721) — `not_ready` in
    // its own word, never as a page that settled.
    if let Some(settle) = &report.settle {
        facts.push_str(INPUT_FACT_SEPARATOR);
        facts.push_str(&settle_facts(settle));
    }
    let limitation = report
        .limitation
        .as_deref()
        .map(|limitation| format!(" — {limitation}"))
        .unwrap_or_default();
    format!("{what} ({facts}){limitation}")
}

/// How a settle ended, as the door's sentences say it — a press's, a look's
/// that finished a press's settle (t-9712), a refusal's: the facts named by
/// the settle table's own keys (`settle=`, `settle-why=`, `settle-ms=`).
pub(crate) fn settle_facts(settle: &SettleReport) -> String {
    use zerocode_core::agent_browser::{
        BROWSER_SETTLE_KEY, BROWSER_SETTLE_MS_KEY, BROWSER_SETTLE_WHY_KEY,
    };
    format!(
        "{BROWSER_SETTLE_KEY}={}{INPUT_FACT_SEPARATOR}{BROWSER_SETTLE_KEY}-{BROWSER_SETTLE_WHY_KEY}={}{INPUT_FACT_SEPARATOR}{BROWSER_SETTLE_KEY}-{BROWSER_SETTLE_MS_KEY}={}",
        settle.state.word(),
        settle.why.word(),
        settle.ms
    )
}

/// The fact a sentence says a settle-later press's settle went unheard by
/// ([`Settle::Unknown`], t-9712): its pane closed, or the look meant to
/// finish it failed first.
fn settle_unheard_fact() -> String {
    format!(
        "{}={}",
        zerocode_core::agent_browser::BROWSER_SETTLE_KEY,
        Settle::Unknown.word()
    )
}

/// The key a settle-later press's JSON answer carries its sentence under
/// (t-9712) — the same sentence a plain press answers, so the rect and the
/// ratio read back from it ([`pressed_rect`]).
pub(crate) const CLICK_SAID_KEY: &str = "said";

/// The answer of `click <label> --mark <n> --settle-later` (t-9712): the
/// page as the press left it, read as `marks --json` reads it, with the
/// press's own sentence beside it — or the sentence alone when that look
/// could not be read (the press was made all the same). A press that settled
/// before it answered — its legend stood (t-9876) — says how under the look's
/// own key, as a look that finished a held settle says it, and in its
/// sentence, as a press without the flag does; one that did not leaves its
/// settle for the pane's next `marks`.
pub(crate) fn settle_later_json(
    report: &BrowserInputReport,
    look: Option<&BrowserLook>,
) -> serde_json::Value {
    let mut answer = look.map_or_else(|| serde_json::json!({}), marks_json);
    answer[CLICK_SAID_KEY] = input_said(CLICK_SAID, report).into();
    if let Some(settle) = &report.settle {
        answer[zerocode_core::agent_browser::BROWSER_SETTLE_KEY] =
            zerocode_core::agent_browser::settle_said(settle.state, settle.why, settle.ms);
    }
    answer
}

/// The rect and ratio a click's sentence carries, if it carries them.
#[must_use]
pub(crate) fn pressed_rect(said: &str) -> Option<([f64; 4], f64)> {
    // A press that left its settle for later answers JSON, its sentence under
    // one key (t-9712): the rect is read from that sentence, never from the
    // page's words beside it.
    if let Ok(serde_json::Value::Object(answer)) =
        serde_json::from_str::<serde_json::Value>(said.trim())
    {
        return answer
            .get(CLICK_SAID_KEY)
            .and_then(serde_json::Value::as_str)
            .and_then(pressed_rect);
    }
    let (_, rest) = said.split_once('(')?;
    let (facts, _) = rest.split_once(')')?;
    let (mut rect, mut dpr) = (None, None);
    for fact in facts.split(INPUT_FACT_SEPARATOR) {
        if let Some(sides) = fact
            .strip_prefix(INPUT_RECT_KEY)
            .and_then(|rest| rest.strip_prefix('='))
        {
            let sides: Vec<f64> = sides
                .split(',')
                .map(str::parse)
                .collect::<Result<_, _>>()
                .ok()?;
            rect = <[f64; 4]>::try_from(sides).ok();
        } else if let Some(ratio) = fact
            .strip_prefix(INPUT_DPR_KEY)
            .and_then(|rest| rest.strip_prefix('='))
        {
            dpr = ratio.parse().ok();
        }
    }
    Some((rect?, dpr?))
}

/// Which road a `type` writes by (review 8, plan D7): its keys — WebKit's
/// editing command, else the synthetic events — refused before a password
/// field; or the value read from stdin, written by the prototype setter
/// alone, no editing command and no read-back, the one road into a
/// password field the person gave the secret for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TypeRoad {
    Keys,
    Setter,
}

impl TypeRoad {
    /// The word the page script reads the road by.
    const fn word(self) -> &'static str {
        match self {
            Self::Keys => "keys",
            Self::Setter => "setter",
        }
    }

    /// The methods a page may answer on this road.
    const fn methods(self) -> &'static [&'static str] {
        match self {
            Self::Keys => &["editing-command", "synthetic-events"],
            Self::Setter => &["value-setter"],
        }
    }
}

/// The failure ladder's words, named so a caller can tell one rung from
/// another without formatting anything the engine said (see `automate_eval`).
pub(crate) const PAGE_SEND_FAILED: &str = "브라우저 판에 자동화 명령을 보낼 수 없습니다";
pub(crate) const PAGE_TIMED_OUT: &str = "브라우저 판이 시간 안에 답하지 않았습니다";
pub(crate) const PAGE_ANSWER_UNREADABLE: &str = "브라우저 판의 답을 읽을 수 없습니다";
/// The pane took the script and dropped its answer — it closed under it.
pub(crate) const PAGE_GONE: &str = "브라우저 판이 답하지 않았습니다";

#[cfg(target_os = "macos")]
fn page_send_error(error: &str) -> String {
    if error == crate::computer_use::ENDED_BEFORE_INPUT_REASON {
        error.to_string()
    } else {
        PAGE_SEND_FAILED.to_string()
    }
}

#[cfg(not(target_os = "macos"))]
fn page_send_error<E>(_error: &E) -> String {
    PAGE_SEND_FAILED.to_string()
}

/// The one JS -> Rust round trip used throughout this module.
///
/// `eval_with_callback` serializes the JS result once; scripts here normally
/// return JSON themselves, so WebKit can wrap that string a second time. The
/// decoder accepts both shapes, exactly as grab did before this helper was
/// factored out. Raw page text is never included in an error.
async fn page_json(
    pane: &BrowserPane,
    script: impl Into<String>,
    deadline: Duration,
) -> Result<serde_json::Value, String> {
    let (said, heard) = tokio::sync::oneshot::channel::<String>();
    let holder = std::sync::Mutex::new(Some(said));
    pane.eval_with_callback(script, move |result| {
        if let Some(said) = holder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = said.send(result);
        }
    })
    // Some platform errors can carry the evaluated script. An eval or type
    // payload can itself contain a credential, so this boundary speaks only
    // a fixed failure and never formats the engine error.
    .map_err(|error| page_send_error(&error))?;
    let raw = tokio::time::timeout(deadline, heard)
        .await
        .map_err(|_| PAGE_TIMED_OUT.to_string())?
        .map_err(|_| PAGE_GONE.to_string())?;
    if raw.len() > BROWSER_CALLBACK_CAP {
        return Err("브라우저 판의 답이 너무 큽니다".to_string());
    }
    decode_page_json(&raw)
}

#[derive(Debug)]
pub(crate) enum BrowserRefusal {
    Unsent(String),
    Sent(String),
}

impl From<BrowserRefusal> for String {
    fn from(refusal: BrowserRefusal) -> Self {
        match refusal {
            BrowserRefusal::Unsent(why) | BrowserRefusal::Sent(why) => why,
        }
    }
}

/// A send's failure said only in words may have come after the page was sent
/// something: it is `Sent`. Only a refusal that names itself `Unsent` keeps
/// the tab in its agent's hands (t-66200).
impl From<String> for BrowserRefusal {
    fn from(why: String) -> Self {
        Self::Sent(why)
    }
}

pub(crate) async fn send_after_checks<C, P, T, E, F, Fut>(
    checked: Result<C, String>,
    pane: impl FnOnce() -> Result<P, String>,
    send: F,
) -> Result<T, BrowserRefusal>
where
    F: FnOnce(C, P) -> Fut,
    Fut: std::future::Future<Output = Result<T, E>>,
    E: Into<BrowserRefusal>,
{
    let checked = checked.map_err(BrowserRefusal::Unsent)?;
    let pane = pane().map_err(BrowserRefusal::Unsent)?;
    send(checked, pane).await.map_err(Into::into)
}

pub(crate) const NAVIGATION_SUPERSEDED: &str =
    "더 새로운 이동 요청이 있어 이 이동 요청은 보내지 않았습니다";

pub(crate) fn note_navigation_request(state: &AppState, label: &str) -> Option<u64> {
    state
        .browser_records()
        .get_mut(label)
        .map(|record| record.nav.admit())
}

pub(crate) fn navigation_sent(state: &AppState, label: &str, number: u64) -> bool {
    state
        .browser_records()
        .get_mut(label)
        .is_some_and(|record| record.nav.sent(number))
}

pub(crate) fn navigation_withdrawn(state: &AppState, label: &str, number: u64) {
    if let Some(record) = state.browser_records().get_mut(label) {
        record.nav.withdrawn(number);
    }
}

pub(crate) fn navigation_answered(state: &AppState, label: &str, number: u64, answer: NavAnswer) {
    if let Some(record) = state.browser_records().get_mut(label) {
        record.nav.answered(number, answer);
    }
}

pub(crate) fn navigation_settled(state: &AppState, label: &str, loading: bool) -> NavProof {
    state
        .browser_records()
        .get_mut(label)
        .map_or(NavProof::Ready, |record| record.nav.settle_if_idle(loading))
}

pub(crate) struct NavigationSend(tokio::sync::oneshot::Receiver<Result<(), BrowserRefusal>>);

impl NavigationSend {
    pub(crate) fn answered_now(mut self) -> Option<Result<(), BrowserRefusal>> {
        self.0.try_recv().ok()
    }

    pub(crate) async fn taken(self) -> Result<(), BrowserRefusal> {
        tokio::time::timeout(BROWSER_CALLBACK_DEADLINE, self.0)
            .await
            .map_err(|_| BrowserRefusal::Sent(PAGE_TIMED_OUT.to_string()))?
            .map_err(|_| BrowserRefusal::Sent(PAGE_GONE.to_string()))?
    }
}

pub(crate) fn navigate_known(
    app: &AppHandle,
    pane: &BrowserPane,
    label: &str,
    url: tauri::Url,
    check: crate::browser_workspace::EvidenceCheck,
) -> Result<NavigationSend, BrowserRefusal> {
    let number = note_navigation_request(&app.state::<AppState>(), label)
        .ok_or_else(|| BrowserRefusal::Unsent("브라우저 판이 이미 닫혔습니다".to_string()))?;
    let (answer, taken) = tokio::sync::oneshot::channel();
    send_known_navigation(app, pane, label, url, number, check, answer)?;
    Ok(NavigationSend(taken))
}

type NavigationAnswer = tokio::sync::oneshot::Sender<Result<(), BrowserRefusal>>;

#[cfg(target_os = "macos")]
fn send_known_navigation(
    _app: &AppHandle,
    pane: &BrowserPane,
    _label: &str,
    url: tauri::Url,
    number: u64,
    check: crate::browser_workspace::EvidenceCheck,
    answer: NavigationAnswer,
) -> Result<(), BrowserRefusal> {
    let _ = answer.send(pane.navigate_known(url, number, check));
    Ok(())
}

#[cfg(target_os = "windows")]
fn send_known_navigation(
    app: &AppHandle,
    pane: &BrowserPane,
    label: &str,
    url: tauri::Url,
    number: u64,
    check: crate::browser_workspace::EvidenceCheck,
    answer: NavigationAnswer,
) -> Result<(), BrowserRefusal> {
    let native_app = app.clone();
    let native_label = label.to_string();
    pane.with_webview(move |platform| {
        let state = native_app.state::<AppState>();
        let core = unsafe { platform.controller().CoreWebView2() }
            .map_err(|_| "workspace_native_unavailable: 브라우저 화면이 없습니다".to_string());
        let sent = core.and_then(|core| {
            check.start(|| {
                if !navigation_sent(&state, &native_label, number) {
                    return Err(NAVIGATION_SUPERSEDED.to_string());
                }
                let answer_app = native_app.clone();
                let answer_label = native_label.clone();
                crate::browser_native_nav::webview2::send(&core, url.as_str(), move |taken| {
                    navigation_answered(
                        &answer_app.state::<AppState>(),
                        &answer_label,
                        number,
                        taken,
                    );
                })
                .map_err(|_| {
                    navigation_answered(
                        &state,
                        &native_label,
                        number,
                        NavAnswer::from_engine(true, false),
                    );
                    "브라우저 판에 이동 요청을 보낼 수 없습니다".to_string()
                })
            })
        });
        if sent.is_err() {
            navigation_withdrawn(&state, &native_label, number);
        }
        let _ = answer.send(sent.map_err(BrowserRefusal::Unsent));
    })
    .map_err(|_| {
        navigation_withdrawn(&app.state::<AppState>(), label, number);
        BrowserRefusal::Unsent("브라우저 판에 이동 요청을 보낼 수 없습니다".to_string())
    })
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn send_known_navigation(
    app: &AppHandle,
    pane: &BrowserPane,
    label: &str,
    url: tauri::Url,
    number: u64,
    check: crate::browser_workspace::EvidenceCheck,
    answer: NavigationAnswer,
) -> Result<(), BrowserRefusal> {
    let state = app.state::<AppState>();
    let sent = check.start(|| {
        if !navigation_sent(&state, label, number) {
            return Err(NAVIGATION_SUPERSEDED.to_string());
        }
        pane.navigate(url)
            .map_err(|_| "브라우저 판에 이동 요청을 보낼 수 없습니다".to_string())
    });
    if sent.is_err() {
        navigation_withdrawn(&state, label, number);
    }
    let _ = answer.send(sent.map_err(BrowserRefusal::Unsent));
    Ok(())
}

async fn probe_known_navigation(
    app: &AppHandle,
    state: &AppState,
    label: &str,
) -> Result<NavProof, String> {
    #[cfg(target_os = "macos")]
    {
        browser_pane_of(app, state, label)?.settle_navigation()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let pane = browser_pane_of(app, state, label)?;
        let (answer, read) = tokio::sync::oneshot::channel();
        let native_app = app.clone();
        let native_label = label.to_string();
        pane.with_webview(move |platform| {
            let loading = native_loading(&platform, &native_label);
            let _ = answer.send(loading.map(|loading| {
                navigation_settled(&native_app.state::<AppState>(), &native_label, loading)
            }));
        })
        .map_err(|_| PAGE_SEND_FAILED.to_string())?;
        tokio::time::timeout(BROWSER_CALLBACK_DEADLINE, read)
            .await
            .map_err(|_| PAGE_TIMED_OUT.to_string())?
            .map_err(|_| PAGE_GONE.to_string())?
    }
}

#[cfg(target_os = "windows")]
fn native_loading(
    _platform: &tauri::webview::PlatformWebview,
    label: &str,
) -> Result<bool, String> {
    crate::browser_native_nav::webview2::loading(label).ok_or_else(|| {
        "workspace_paused: 이 탭에서 시작부터 지켜본 이동이 아직 끝나지 않아 로딩 상태를 모릅니다 — 이동이 한 번 끝난 뒤 다시 제어권을 선택하세요".to_string()
    })
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn native_loading(
    _platform: &tauri::webview::PlatformWebview,
    _label: &str,
) -> Result<bool, String> {
    Err(
        "workspace_platform_unsupported: 이 플랫폼은 작업 브라우저의 로딩 상태를 읽을 수 없습니다"
            .to_string(),
    )
}

pub(crate) async fn settle_known_navigation(
    app: &AppHandle,
    state: &AppState,
    labels: &[String],
) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + BROWSER_CALLBACK_DEADLINE;
    loop {
        let mut waiting = false;
        for label in labels {
            if !state.browser_panes().contains(label) {
                continue;
            }
            if probe_known_navigation(app, state, label).await? == NavProof::Waiting {
                waiting = true;
            }
        }
        if !waiting {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("workspace_paused: 페이지 이동이 끝나지 않았습니다 — 일시정지 상태에서 다시 제어권을 선택하세요".to_string());
        }
        tokio::time::sleep(BROWSER_WAIT_POLL).await;
    }
}

type DeadDisplayTimers = Mutex<HashMap<String, (u64, tauri::async_runtime::JoinHandle<()>)>>;

fn dead_display_timers() -> &'static DeadDisplayTimers {
    static TIMERS: OnceLock<DeadDisplayTimers> = OnceLock::new();
    TIMERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The spinner's clock for one Started: after [`NAV_DEAD_AFTER_SECS`] the
/// load that generation began is marked and told `dead` once, unless it
/// finished, failed or a later Started moved the pane on. Display and
/// diagnosis only: a handoff never reads it.
pub(crate) fn arm_dead_display(app: &AppHandle, label: &str, generation: u64) {
    let clock_app = app.clone();
    let clock_label = label.to_string();
    let timer_label = clock_label.clone();
    let handle = tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(NAV_DEAD_AFTER_SECS)).await;
        if let Ok(mut timers) = dead_display_timers().lock()
            && timers
                .get(&clock_label)
                .is_some_and(|(current, _)| *current == generation)
        {
            timers.remove(&clock_label);
        }
        let state = clock_app.state::<AppState>();
        let marked = state
            .browser_records()
            .get_mut(&clock_label)
            .is_some_and(|record| {
                record
                    .nav
                    .dead_if_still(generation, std::time::Instant::now())
            });
        if !marked {
            return;
        }
        let url = state
            .browser_urls()
            .get(&clock_label)
            .cloned()
            .unwrap_or_default();
        let _ = clock_app.emit_to(
            "main",
            "browser:nav",
            BrowserNav {
                label: clock_label,
                url,
                state: "dead",
            },
        );
    });
    if let Ok(mut timers) = dead_display_timers().lock()
        && let Some((_, prev)) = timers.insert(timer_label, (generation, handle))
    {
        prev.abort();
    }
}

pub(crate) async fn workspace_page_fence(pane: &BrowserPane) -> Result<(), String> {
    if page_json(pane, "1", BROWSER_CALLBACK_DEADLINE).await? == serde_json::json!(1) {
        Ok(())
    } else {
        Err("workspace_paused: 페이지 확인 응답이 올바르지 않습니다".to_string())
    }
}

pub(crate) fn decode_page_json(raw: &str) -> Result<serde_json::Value, String> {
    serde_json::from_str(raw)
        .ok()
        .and_then(|outer: serde_json::Value| match outer {
            serde_json::Value::String(inner) => serde_json::from_str(&inner).ok(),
            held => Some(held),
        })
        .ok_or_else(|| PAGE_ANSWER_UNREADABLE.to_string())
}

pub(crate) fn terminal_safe(value: &str, cap: usize) -> String {
    value
        .chars()
        .filter(|ch| *ch == '\n' || *ch == '\t' || (*ch as u32 >= 32 && *ch as u32 != 127))
        .take(cap)
        .collect()
}

pub(crate) fn scrub_url_credentials(url: &str) -> String {
    let Ok(mut parsed) = url.parse::<tauri::Url>() else {
        return terminal_safe(url, BROWSER_URL_CAP);
    };
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    let mut changed = false;
    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(key, value)| {
            let value = if sensitive_name(&key) {
                changed = true;
                "[redacted]".to_string()
            } else {
                value.into_owned()
            };
            (key.into_owned(), value)
        })
        .collect();
    if changed {
        parsed.query_pairs_mut().clear().extend_pairs(pairs);
    }
    let redacted_fragment = parsed.fragment().and_then(|fragment| {
        let mut changed = false;
        let pairs: Vec<(String, String)> = url::form_urlencoded::parse(fragment.as_bytes())
            .map(|(key, value)| {
                let value = if sensitive_name(&key) {
                    changed = true;
                    "[redacted]".to_string()
                } else {
                    value.into_owned()
                };
                (key.into_owned(), value)
            })
            .collect();
        changed.then(|| {
            url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(pairs)
                .finish()
        })
    });
    if let Some(fragment) = redacted_fragment {
        parsed.set_fragment(Some(&fragment));
    }
    terminal_safe(parsed.as_str(), BROWSER_URL_CAP)
}

fn sensitive_name(name: &str) -> bool {
    let folded: String = name
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    [
        "authorization",
        "credential",
        "password",
        "passwd",
        "cookie",
        "secret",
        "sessionid",
        "token",
        "apikey",
        "privatekey",
    ]
    .iter()
    .any(|word| folded.contains(word))
}

pub(crate) fn sanitize_eval_value(value: serde_json::Value, depth: usize) -> serde_json::Value {
    if depth >= 32 {
        return serde_json::Value::String("[depth limit]".to_string());
    }
    match value {
        serde_json::Value::String(text) => {
            let text = terminal_safe(&text, BROWSER_EVAL_CAP);
            let lower = text.trim_start().to_ascii_lowercase();
            if looks_like_credential(&lower) {
                serde_json::Value::String("[redacted]".to_string())
            } else if text.parse::<tauri::Url>().is_ok() {
                serde_json::Value::String(scrub_url_credentials(&text))
            } else {
                serde_json::Value::String(text)
            }
        }
        serde_json::Value::Array(values) => serde_json::Value::Array(
            values
                .into_iter()
                .map(|value| sanitize_eval_value(value, depth + 1))
                .collect(),
        ),
        serde_json::Value::Object(values) => serde_json::Value::Object(
            values
                .into_iter()
                .map(|(key, value)| {
                    let value = if sensitive_name(&key) {
                        serde_json::Value::String("[redacted]".to_string())
                    } else {
                        sanitize_eval_value(value, depth + 1)
                    };
                    (terminal_safe(&key, 500), value)
                })
                .collect(),
        ),
        held => held,
    }
}

fn looks_like_credential(value: &str) -> bool {
    if [
        "bearer ",
        "basic ",
        "sk-",
        "ghp_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
    ]
    .iter()
    .any(|prefix| value.starts_with(prefix))
    {
        return true;
    }
    let parts: Vec<&str> = value.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|part| {
            part.len() >= 8
                && part
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '='))
        })
}

/// The code a password field's typing is refused by: the core's own word.
const PERSONS_ENTRY: &str =
    zerocode_core::computer_use_protocol::validate::SecretEntryVerdict::PersonsEntry.as_str();

/// The code a press script answers when it reached a control that says it
/// pays, moves money or deletes (`zcHeldPress`), and such a press is held: on
/// a walk, behind an act its agent has not read the page since, or until the
/// person has allowed it. Nothing was sent to the page.
pub(crate) const HELD_PRESS: &str = "held_press";
/// The code it answers when the person allowed another control than the one
/// that stands there now, or other words on it.
const HELD_CHANGED: &str = "held_changed";
/// How much of what such a control said its refusal repeats, and the card.
const HELD_PRESS_SAID_CHARS: usize = 80;
/// The longest a site's name is: the card cuts none, whose end says whose it is.
pub(crate) const SITE_NAME_CHARS: usize = 253;

const fn kind_said(kind: zerocode_core::computer_use::ConfirmKind) -> &'static str {
    use zerocode_core::computer_use::ConfirmKind;
    match kind {
        ConfirmKind::Payment => "결제",
        ConfirmKind::Transfer => "이체",
        ConfirmKind::Delete => "삭제",
    }
}

/// A control as the person's card names it: its page's site first, where no
/// word of the page's own can stand.
pub(crate) fn held_on_card(held: &crate::computer_use::confirm::HeldPress) -> String {
    use zerocode_core::card_words::shown;
    let said = shown(&held.said, HELD_PRESS_SAID_CHARS);
    format!("{} · {said}", shown(&held.site, SITE_NAME_CHARS))
}

/// What an agent hears of a press the person was asked about and did not allow.
pub(crate) fn not_allowed(
    decision: crate::computer_use::confirm::Decision,
    held: &crate::computer_use::confirm::HeldPress,
) -> String {
    let said = zerocode_core::card_words::shown(&held.said, HELD_PRESS_SAID_CHARS);
    let kind = kind_said(held.kind);
    let why = match decision {
        crate::computer_use::confirm::Decision::Refused => "사람이 거부해",
        _ => "제때 답이 없어",
    };
    format!(
        "「{said}」 단추는 {kind} 누름이라 사람에게 물었고, {why} 누르지 않았습니다 — 다시 누르지 말고, 여기까지 한 일과 남은 이 누름을 사람에게 알리세요"
    )
}

/// The code a press by words answers when they name no one element: nothing
/// was sent to the page ([`not_one_named`] says what it showed for them).
pub(crate) const NOT_ONE_NAMED: &str = "not_one_named";
/// How many elements such an answer lists, and how much each says of itself:
/// a name that only holds the words is sent back whole.
const NAMED_LIST_CAP: usize = 12;
const NAMED_LABEL_CHARS: usize = 200;
/// The most controls beside plain words a press on them names: past these the
/// words stand among many things, and none of them is what the words do.
const NAMED_NEAR_CAP: usize = 3;

pub(crate) fn page_failure(reply: &serde_json::Value) -> String {
    match reply
        .get("code")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
    {
        PERSONS_ENTRY => {
            return format!(
                "비밀번호 칸입니다 — 사람이 입력합니다; 사용자가 이 칸의 비밀을 주었을 때만 `type <label> <css> {}`로 씁니다",
                zerocode_core::agent_browser::TYPE_VALUE_STDIN_FLAG
            );
        }
        HELD_PRESS => {
            // What the control said is the page's own words: shown by the
            // card's rule, and beside the kind the gate read it as.
            let word = |key: &str| reply.get(key).and_then(serde_json::Value::as_str);
            let unread = crate::computer_use::confirm::unread().is_some();
            let kind = match word("kind").and_then(zerocode_core::computer_use::ConfirmKind::parse)
            {
                Some(kind) => kind_said(kind),
                None if unread => "전송 · 제출",
                None => "결제 · 이체 · 삭제",
            };
            let said = zerocode_core::card_words::shown(
                word("said").unwrap_or_default(),
                HELD_PRESS_SAID_CHARS,
            );
            if unread {
                return format!(
                    "「{said}」 단추는 {kind} 누름이라 앞 행동 뒤의 화면을 보기 전에는 누르지 않습니다(같은 명령 안에서 읽은 것은 아직 본 것이 아닙니다) — 화면을 보고 맞으면 이 누름만 따로 보내세요"
                );
            }
            return format!(
                "「{said}」 단추는 {kind} 누름이라 누르지 않았습니다 — {}. 사람이 직접 누른 뒤 다음 걸음부터 다시 돌리세요",
                zerocode_core::computer_use::WALK_HELD_PRESS_SAID
            );
        }
        HELD_CHANGED => {
            "사람이 답하는 사이 그 단추나 단추의 글이 바뀌어 누르지 않았습니다 — 화면을 다시 보고 맞으면 다시 누르세요(사람에게 다시 묻습니다)"
        }
        NOT_ONE_NAMED => "그 글 그대로인 것이 하나가 아니라 누르지 않았습니다",
        "invalid_selector" => "셀렉터가 올바르지 않습니다",
        "selector_not_found" => "셀렉터와 맞는 요소가 없습니다",
        "element_not_visible" => "고른 요소가 보이지 않습니다",
        "element_obscured" => "고른 요소가 다른 요소에 가려져 있습니다",
        "element_disabled" => "고른 요소가 비활성화되어 있습니다",
        "element_read_only" => "고른 요소는 읽기 전용입니다",
        "element_not_editable" => "고른 요소에는 글을 입력할 수 없습니다",
        "no_option" => "고른 목록에 그 글과 맞는 선택지가 없습니다",
        "input_cancelled" => "페이지가 입력을 거부했습니다",
        "document_moving" => {
            "페이지가 읽는 동안 계속 바뀌어 한 상태로 읽을 수 없습니다 — 다시 `zerocode-browser marks`"
        }
        "document_replaced" => {
            "그 번호를 읽은 문서가 아닙니다 — 페이지가 바뀌었으니 다시 `zerocode-browser marks`"
        }
        "value_changed" => "그 칸의 값이 marks 때와 다릅니다 — 다시 `zerocode-browser marks`",
        "text_too_long" => "입력 글이 요소의 최대 길이를 넘습니다",
        "point_outside" => {
            "그 점은 판에 보이는 영역 밖입니다 — screenshot 사진 안의 픽셀 좌표(x,y)를 쓰세요"
        }
        "frame_sealed" => "그 틀은 다른 출처이거나 sandbox여서 칸을 가리킬 수 없습니다",
        "form_stale" => "양식이 읽은 뒤 바뀌었습니다 — 다시 fields로 읽으세요",
        "async_value" => "비동기 값은 이 eval 왕복에서 돌려줄 수 없습니다",
        "evaluation_failed" => "페이지 식을 평가하지 못했습니다",
        "serialization_failed" => "페이지 식의 값을 직렬화할 수 없습니다",
        "result_too_large" => "페이지 식의 값이 너무 큽니다",
        "ring_missing" => {
            "이 페이지에 관측 링이 없습니다 — 이 빌드 전에 연 판이거나 새로고침이 필요합니다"
        }
        _ => "페이지 자동화가 실패했습니다",
    }
    .to_string()
}

pub(crate) fn page_value(reply: serde_json::Value) -> Result<serde_json::Value, String> {
    if reply.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
        return Err(page_failure(&reply));
    }
    Ok(reply
        .get("value")
        .cloned()
        .unwrap_or(serde_json::Value::Null))
}

/// The codes an input script answers before it sends the page any event
/// (t-66200): a selector or a frame it cannot use, words that name no one
/// element, a control hidden, covered, disabled or not one to write in, a
/// text too long for it, a look the page has moved on from, a point off the
/// pane's picture (t-70755).
/// Every body that answers one returns it before its first event — a source
/// contract holds `CLICK_BODY`, `TYPE_BODY`, `BROWSER_SCROLL_BODY`,
/// `KEY_PRESS_BODY` and `POINT_PRESS_BODY` to that; any other failure (the
/// script's own throw, an option missing after the focus, an input the page
/// cancelled) may come after an event the page already heard.
pub(crate) const UNSENT_PAGE_CODES: [&str; 16] = [
    HELD_PRESS,
    HELD_CHANGED,
    NOT_ONE_NAMED,
    "invalid_selector",
    "selector_not_found",
    "element_not_visible",
    "element_obscured",
    "element_disabled",
    "element_read_only",
    "element_not_editable",
    "text_too_long",
    "frame_sealed",
    "form_stale",
    "document_replaced",
    "value_changed",
    "point_outside",
];

/// An input script's answer: its value, or its refusal — `Unsent` for a
/// code it answers before its first event ([`UNSENT_PAGE_CODES`]), `Sent`
/// for any other (t-66200).
pub(crate) fn input_value(reply: serde_json::Value) -> Result<serde_json::Value, BrowserRefusal> {
    let unsent = reply
        .get("code")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|code| UNSENT_PAGE_CODES.contains(&code));
    page_value(reply).map_err(|why| {
        if unsent {
            BrowserRefusal::Unsent(why)
        } else {
            BrowserRefusal::Sent(why)
        }
    })
}

pub(crate) fn input_report(
    value: serde_json::Value,
    expected: &[&str],
) -> Result<BrowserInputReport, String> {
    let method = value
        .get("method")
        .and_then(serde_json::Value::as_str)
        .filter(|method| expected.contains(method))
        .ok_or_else(|| "페이지 입력 결과를 읽을 수 없습니다".to_string())?;
    let (trusted_events, limitation) = match method {
        "dom-activation" => (
            false,
            Some(
                "DOM 클릭 이벤트는 isTrusted 검사를 요구하는 페이지에서 거부될 수 있습니다"
                    .to_string(),
            ),
        ),
        "editing-command" => (true, None),
        "synthetic-keys" => (
            false,
            Some(
                "합성 키 이벤트는 isTrusted 검사를 요구하는 페이지에서 거부될 수 있고, 글 넣기·초점 이동 같은 브라우저 기본 동작은 하지 않습니다 — 한 줄 칸의 enter만 사람의 Enter처럼 양식을 제출합니다"
                    .to_string(),
            ),
        ),
        "dom-point" => (
            false,
            Some(
                "한 점의 DOM 포인터 이벤트는 isTrusted 검사를 요구하는 페이지에서 거부될 수 있습니다"
                    .to_string(),
            ),
        ),
        "synthetic-events" => (
            false,
            Some(
                "합성 input fallback은 isTrusted 검사를 요구하는 페이지에서 거부될 수 있습니다"
                    .to_string(),
            ),
        ),
        "value-setter" => (
            false,
            Some(
                "값 setter는 되읽기 없이 쓰며 isTrusted 검사를 요구하는 페이지에서 거부될 수 있습니다"
                    .to_string(),
            ),
        ),
        _ => unreachable!("expected filters every other method"),
    };
    let rect = value
        .get(INPUT_RECT_KEY)
        .cloned()
        .and_then(|rect| serde_json::from_value::<[f64; 4]>(rect).ok());
    let dpr = value.get(INPUT_DPR_KEY).and_then(serde_json::Value::as_f64);
    let pressed_at = value
        .get(INPUT_PRESSED_AT_KEY)
        .and_then(serde_json::Value::as_f64);
    Ok(BrowserInputReport {
        method: method.to_string(),
        trusted_events,
        limitation,
        rect,
        dpr,
        pressed_at,
        settle: None,
        after: None,
    })
}

/// A typing's answer judged: the page said whether the field is a password
/// field; the core's one secret-entry table (`secret_entry`) says whether
/// keys may write there — never on the keys road — and the stdin road is
/// the person's own word that this secret is for this field.
pub(crate) fn typed_report(
    value: serde_json::Value,
    road: TypeRoad,
) -> Result<BrowserInputReport, BrowserRefusal> {
    if road == TypeRoad::Keys {
        held_at_secret_field(&value, ChordWrites::Character)?;
    }
    input_report(value, road.methods()).map_err(BrowserRefusal::Sent)
}

/// A key press's answer judged (t-70755) by the same table as the typing's
/// keys: a key that writes — a character, the paste chord — held at a
/// password field is the person's to type; any other key goes.
pub(crate) fn pressed_report(
    value: serde_json::Value,
    writes: ChordWrites,
) -> Result<BrowserInputReport, BrowserRefusal> {
    held_at_secret_field(&value, writes)?;
    input_report(value, &["synthetic-keys"]).map_err(BrowserRefusal::Sent)
}

/// Keys that write held at a password field, as the page said before its
/// first event: refused by the core's one secret-entry table, the page sent
/// nothing (t-66200). Keys that write nothing — a Tab, an Enter — go.
fn held_at_secret_field(
    value: &serde_json::Value,
    writes: ChordWrites,
) -> Result<(), BrowserRefusal> {
    use zerocode_core::computer_use_protocol::validate::{
        SecretEntryFacts, SecretEntryVerdict, secret_entry,
    };
    let secure_field = value
        .get("secureField")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let verdict = secret_entry(SecretEntryFacts {
        writes_text: writes == ChordWrites::Character,
        pastes: writes == ChordWrites::Clipboard,
        secure_field,
        secure_input_on: false,
        secure_input_by_receiver: false,
        focus_read: true,
    });
    if verdict == SecretEntryVerdict::PersonsEntry {
        return Err(BrowserRefusal::Unsent(page_failure(
            &serde_json::json!({ "code": verdict.as_str() }),
        )));
    }
    Ok(())
}

pub(crate) fn checked_selector(selector: &str) -> Result<(), String> {
    if selector.trim().is_empty() || selector.chars().count() > BROWSER_SELECTOR_CAP {
        Err("셀렉터는 1~4000자여야 합니다".to_string())
    } else {
        Ok(())
    }
}

/// Shared, page-side primitives for the five automation commands.
///
/// This is page JavaScript, not CDP input: CEF carries it in a DevTools
/// `Runtime.evaluate` on macOS and wry's eval carries it elsewhere, and on
/// both a page script cannot forge `Event.isTrusted`. Click uses the
/// element's browser activation and type prefers the editing command, with a
/// standards-event fallback.
pub(crate) const BROWSER_AUTOMATION_HELPERS: &str = r#"
const zcSensitive = (name) => {
  const folded = String(name || "").toLowerCase().replace(/[^a-z0-9]/g, "");
  return ["authorization", "credential", "password", "passwd", "cookie",
    "secret", "sessionid", "token", "apikey", "privatekey"]
    .some((word) => folded.includes(word));
};
// The encoder's cap, in the UTF-16 units of its JSON: its answer crosses back
// to Rust as a JSON string again, at most 3 UTF-8 bytes a unit, inside
// `BROWSER_CALLBACK_CAP`.
const zcEncodeCap = 64000;
const zcEncode = (answer, cap = zcEncodeCap) => {
  try {
    const seen = new WeakSet();
    const encoded = JSON.stringify(answer, function(key, value) {
      if (key && zcSensitive(key)) return "[redacted]";
      // A list as it stands, not as a page's library taught it to write itself.
      if (Array.isArray(this[key])) value = this[key];
      if (typeof value === "bigint") return { type: "bigint", value: String(value) };
      if (typeof value === "function" || typeof value === "symbol") {
        return { type: typeof value };
      }
      if (value && typeof value === "object") {
        if (seen.has(value)) return "[circular]";
        seen.add(value);
      }
      return value;
    });
    if (encoded.length > cap) return JSON.stringify({ ok: false, code: "result_too_large" });
    return encoded;
  } catch (_) {
    return JSON.stringify({ ok: false, code: "serialization_failed" });
  }
};
const zcFail = (code) => zcEncode({ ok: false, code });
// What an element holds on its own ground: its open shadow root, or the
// document of a frame this page may read; null for anything else.
const zcInside = (el) => {
  if (el.shadowRoot || !/^i?frame$/i.test(el.tagName)) return el.shadowRoot;
  try { return el.contentDocument; } catch (_) { return null; }
};
// What holds the ground an element stands on: its shadow root's host, or the
// frame that shows its document; null on the page itself.
const zcHolder = (el) => {
  const root = el.getRootNode();
  return root.host || (root.defaultView && root.defaultView.frameElement) || null;
};
// The element around another as the page draws it — out of a slot, a shadow
// root and a frame too — and whether one stands in another by it.
const zcAround = (el) => el.assignedSlot || el.parentElement || zcHolder(el);
const zcStandsIn = (el, outer) => {
  for (let at = el; at; at = zcAround(at)) if (at === outer) return true;
  return false;
};
// Where an element stands on the page's own screen: inside a frame, moved by
// where the frame stands.
const zcBox = (el) => {
  const { left, top, width, height } = el.getBoundingClientRect();
  let x = left, y = top;
  for (let view = el.ownerDocument.defaultView; view && view.frameElement; view = view.parent) {
    const frame = view.frameElement.getBoundingClientRect();
    x += frame.left + view.frameElement.clientLeft;
    y += frame.top + view.frameElement.clientTop;
  }
  return { left: x, top: y, right: x + width, bottom: y + height, width, height };
};
// What is on top at a point of the page's screen, inside frames and shadow
// roots too.
const zcHit = (x, y) => {
  let hit = document.elementFromPoint(x, y);
  while (hit) {
    const inside = zcInside(hit);
    const at = inside && inside !== hit.shadowRoot ? hit.getBoundingClientRect() : null;
    if (at) { x -= at.left + hit.clientLeft; y -= at.top + hit.clientTop; }
    const inner = inside && inside.elementFromPoint(x, y);
    if (!inner || inner === hit || !zcStandsIn(inner, hit)) break;
    hit = inner;
  }
  return hit;
};
// Every ground a person sees at once: the page, or one element of it, and
// inside it each open shadow root and each frame of its own that is drawn.
const zcRoots = (from = document) => {
  const roots = [from];
  for (const root of roots) {
    for (const el of [...(root.nodeType === 1 ? [root] : []), ...root.querySelectorAll("*")]) {
      const inside = zcInside(el);
      if (inside && (inside === el.shadowRoot || zcVisible(el))) roots.push(inside);
    }
  }
  return roots;
};
// The texts an element shows: its own, then each ground's inside it — a
// frame's, and a shadow root's by its children that are drawn, for innerText
// answers one that is not with every word it holds.
const zcShown = (element) => {
  const words = (node) => String((typeof node.innerText === "string" ? node.innerText : node.textContent) || "");
  const range = document.createRange();
  const drawn = (node) => { range.selectNodeContents(node); return range.getClientRects().length > 0; };
  const inside = zcRoots(element).slice(1).map((root) => root.host ? [...root.childNodes].filter(drawn).map(words).join("\n") : words(root.body || root));
  return [words(element), ...inside].filter((text) => text.trim());
};
// The words an element shows. Its own text counts neither what a shadow root
// draws nor what fills a slot from outside it, so an element built of those is
// read as it is drawn.
const zcSaid = (el) => {
  const built = (one) => one.shadowRoot || one.tagName === "SLOT";
  if (!built(el) && ![...el.querySelectorAll("*")].some(built)) return el.innerText || el.textContent;
  const read = (node) => {
    if (node.nodeType === 3) return node.nodeValue.replace(/\s+/g, " ");
    if (node.nodeType !== 1 || /^(script|style|template)$/i.test(node.tagName)) return "";
    const style = getComputedStyle(node);
    if (style.display === "none" || style.visibility === "hidden") return "";
    const filled = node.tagName === "SLOT" ? node.assignedNodes() : [];
    const words = [...(filled.length ? filled : (node.shadowRoot || node).childNodes)].map(read).join("");
    return /^(inline|contents)/.test(style.display) ? words : `\n${words}\n`;
  };
  return read(el);
};
// A control's words as those of the table are looked for in them (`guarded::folded`):
// a charger ("충전기") is no top-up (`guarded::CHARGERS`).
const zcFolded = (words) => `  ${words.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim()}  `.replace(/충전(?=기|식|지 |소|선 |용|케이블)/g, "");
// The control a press on an element presses: the one it stands in, or is.
const zcControls = "button, a, input, summary, [role=button], [role=link], [role=tab], [role=menuitem], [role=checkbox], [role=radio]";
const zcControl = (element) => {
  let control = element;
  while (control && !control.matches(zcControls)) control = zcAround(control);
  return control;
};
// An agent's own press is asked about only where it does what its words say. On
// the web most of what says "buy" or "charge" does not: of 1,110 such controls
// on 37 pages of shops and services (2026-12-26) 938 were links to another page,
// goods and all, 15 only chose, and 37 were cards of goods.
//
// What only chooses: a tab, a tick, one of a list. A switch, called so by its
// role or, for a tick box, by a class of its own, its label's or its frame's,
// does what it says as it is pressed (MUI calls its plain ticks "SwitchBase").
const zcChoices = "[role=tab], [role=checkbox], [role=radio], [role=option], [role=menuitemcheckbox], [role=menuitemradio], input[type=checkbox]:not([role=switch]), input[type=radio]";
const zcSwitch = (el) => el.type === "checkbox"
  && [el, el.parentElement, ...(el.labels || [])].some((one) => one && /switch(?!base)|toggle/i.test(one.getAttribute("class") || ""));
// What is only written in, or opens its own list: a field.
const zcFields = "textarea, select, [role=textbox], [role=searchbox], [role=combobox], [role=spinbutton], input:not([type=button], [type=submit], [type=reset], [type=image], [type=checkbox], [type=radio])";
const zcWritten = (el) => el.matches(zcFields) || (el.isContentEditable && !el.matches(zcControls));
// What a press on it presses: a label's control, else itself.
const zcBehind = (el) => (el.matches("label") && el.control) || el;
// Where a link leads, when that is all it does: to another page, or to a place
// on this one. One that a script answers, that asks whether you are sure, that
// sends a method, or that calls itself a button is a button; so is one to `#`
// or to nothing, whatever `<base>` makes of that address.
const zcLeads = (el) => {
  if (!el.matches("a[href]:not([role=button], [role=menuitem], [data-method], [data-turbo-method], [data-ajax-method], [data-confirm], [data-turbo-confirm], [hx-delete], [hx-post])")) return null;
  if (/return\s+false|preventDefault|confirm\s*\(/.test(el.getAttribute("onclick") || "")) return null;
  try {
    const href = el.getAttribute("href").trim(), to = new URL(href, el.baseURI);
    if (!/^https?:$/.test(to.protocol)) return null;
    const page = (address) => address.replace(/#.*/, "");
    if (/^[^#]/.test(href) && page(to.href) !== page(el.ownerDocument.URL)) return to;
    return el.getRootNode().getElementById(decodeURIComponent(to.hash.slice(1))) ? to : null;
  } catch (_) { return null; }
};
// The acts of a row of words said as one: "결제하기", "削除する", a bare "delete".
const zcActs = ({ kind, words }) => words.map((word) => word.trim().replace(/하기?$/, "")).flatMap((word) => [`${word}하기`, `${word}する`, ...(kind === "delete" ? [word] : [])]).map(zcFolded);
// Whether a line of what it shows ends in one of them.
const zcEndsInAct = (el, rows) => zcSaid(el).split("\n").some((line) => rows.flatMap(zcActs).some((act) => zcFolded(line).endsWith(act.slice(1))));
// More than a button says, sixty letters with a Korean, Chinese or Japanese one
// counted twice, on what is no button and no plain link: a card of goods. But a
// script's link with a line that ends in the act is a pay bar, or a "delete"
// that names its goods.
const zcCard = (el, rows) => !el.matches("button, input, summary, [role=button], [role=menuitem]") && !zcLeads(el)
  && [...String(zcSaid(el) || "").replace(/\s+/g, " ").trim()].reduce((wide, letter) => wide + (letter > "\u024f" ? 2 : 1), 0) > 60
  && !(el.matches("a") && zcEndsInAct(el, rows));
// What a press on an element presses, as far as the page tells: the control it
// stands in, or the widest box around it drawn as pressable, for a listener no
// attribute tells. Inside a card, the words pressed. A label of a button
// presses that button.
const zcPressed = (element, rows) => {
  let at = element;
  const takes = (el) => el.matches(`${zcControls}, ${zcChoices}, [onclick], [ng-click], [data-ng-click]`) || zcBehind(el) !== el;
  while (at && !takes(at)) at = zcAround(at);
  if (at && zcBehind(at) !== at && /^(button|submit|reset|image)$/.test(zcBehind(at).type)) return zcBehind(at);
  if (at) return zcCard(at, rows) ? element : at;
  at = element;
  for (let up; (up = zcAround(at)) && getComputedStyle(up).cursor === "pointer" && !zcCard(up, rows);) at = up;
  return at;
};
// Whether a press on it does what the row's words say.
const zcDoes = (el, parts, row) => {
  if (zcWritten(zcBehind(el))) return false;
  if (zcBehind(el).matches(zcChoices) && !zcSwitch(zcBehind(el))) return row.kind === "delete";
  const to = zcLeads(el);
  // A long box pressed itself, not by the words inside it, is a pay bar where a line of it ends in the act.
  if (!to) return !zcCard(el, [row]) || zcEndsInAct(el, [row]);
  // A link with an address does where its script may stop it (`return fn()`)
  // and it says the act alone, or the script is named for it (`fnPay()`).
  const calls = el.getAttribute("onclick") || "", called = (calls.match(/[\w$]+(?=\s*\()/g) || []).join(" ");
  const alone = parts.some((part) => zcActs(row).includes(zcFolded(part)));
  if ((alone && /\breturn\b/.test(calls)) || row.words.some((word) => called.toLowerCase().includes(word))) return true;
  // One that deletes at once, as old boards and shops have them, says that word
  // alone, or its script or its address names the act (`chkDel()`, `delete.php`,
  // `?remove_item=3`, `mode=del`, `action=trashcomment`).
  const names = (text) => text.split(/[^A-Za-z-]+|(?<=[a-z])(?=[A-Z])/).some((one) => /^(del|delete|destroy|remove|erase)$/i.test(one));
  return row.kind === "delete" && (alone || names(called) || names(to.pathname) || [...to.searchParams].some(([key, value]) =>
    names(key) || (!/\s/.test(value) && (names(value) || /^(delete|remove|erase|trash)/i.test(value)))));
};
// A press that pays, moves money or deletes is not the script's to make.
// `held` is sent with the presses that are held so (`confirm::hold_press`): the
// confirmation gate's rows of words, each with its kind. What a control says of
// itself — its text, a button's value, its label, its title, the alt of a picture it
// is or holds — is read before anything moves, off the control each of the
// `pressed` stands in; one that says such a word is answered unpressed, with the
// kind and the words it said. A control that says nothing is not held: this is
// a net of words, not a proof.
//
// `asks` comes with an agent's own press, which the person may allow: what was
// held is kept here while they are asked, and once their yes comes back with the
// words they were shown (`allowed`) it is pressed, if it is still that control
// and says the same. This machine's own pages, where an agent tries what it
// builds, are not asked about. A press nobody can be asked about, a walk's or one
// behind an act not yet read, is held for any such word on its control, and for
// whatever a person would have been asked about.
//
// A Flow's money step (`asks.every`) is asked about whatever it says, wherever its
// page is, and even where it presses no control that says a word: a key.
const zcHeldPress = (pressed, held, asks) => {
  if (!held) return null;
  const every = Boolean(asks && asks.every);
  const holds = (acts) => (element) => {
    const control = acts ? zcPressed(element, held) : zcControl(element) || element;
    const named = (node, name) => (node.getAttribute ? node.getAttribute(name) : null);
    const all = (selector) => control.querySelectorAll ? [...control.querySelectorAll(selector)] : [];
    // What names it from outside: its label, and the words it is labelled by.
    const beside = acts ? [...(control.labels || []), ...String(named(control, "aria-labelledby") || "").split(/\s+/).map((id) => id && control.getRootNode().getElementById(id))] : [];
    // `inner` are the controls inside it whose words are left to them.
    const read = (inner) => [
      inner.reduce((words, one) => words.replace(zcSaid(one), " "), zcSaid(control)),
      /^(button|submit|reset|image)$/i.test(control.type || "") ? control.value : null,
      named(control, "aria-label"), named(control, "title"), named(control, "alt"),
      ...all("img[alt], [aria-label]").filter((part) => !inner.some((one) => one.contains(part))).map((part) => named(part, "alt") || named(part, "aria-label")),
      ...beside.filter(Boolean).map(zcSaid),
    ].filter((words) => typeof words === "string" && words.trim());
    // A row with a small "delete" in it is opened by a press on it, not deleted — unless it says nothing else.
    const own = acts ? read(all(zcControls)) : [], parts = own.length ? own : read([]);
    const said = (acts ? [...new Set(parts)] : parts).join(" ").replace(/\s+/g, " ").trim();
    const folded = zcFolded(said);
    const row = every ? held[0] : held.find((one) => one.words.some((word) => folded.includes(word)) && (!acts || zcDoes(control, parts, one)));
    return row && { element: pressed[0], control, said, kind: row.kind };
  };
  const each = pressed.filter(Boolean);
  const found = (!asks && each.map(holds(false)).find(Boolean)) || each.map(holds(true)).find(Boolean)
    || (every && { said: "", kind: held[0].kind });
  const shown = ({ said }) => [...said].slice(0, 80).join("");
  if (asks) {
    const key = Symbol.for("zerocode.asked");
    const asked = document[key];
    document[key] = asks.allowed === null ? found : null;
    if (asks.allowed !== null) {
      // The clock of an offer goes on while the person reads; an amount does not.
      const still = (words) => words.replace(/\d{1,2}(:\d{2}){1,2}/g, "0:00");
      const same = asked && found && asked.element === found.element && asked.control === found.control
        && still(asked.said) === still(found.said) && still(shown(found)) === still(asks.allowed);
      return same ? null : zcFail("held_changed");
    }
    const host = location.hostname.replace(/^\[|\]$/g, "");
    if (!every && (asks.own.includes(host) || host.endsWith(".localhost"))) return null;
  }
  return found ? zcEncode({ ok: false, code: "held_press", kind: found.kind, said: shown(found), site: location.hostname || location.protocol }) : null;
};
// A password field is the platform's own fact — the input's type, or the
// `current-password` a form declares — never a label's word: the one rule
// the typing holds its keys by, a look and a form read call a field secret
// by. Read by the element's tag, not its realm's class, so a field inside a
// frame is judged as one on the page.
const zcSecretAutocomplete = ["current-password", "new-password", "one-time-code", "cc-number", "cc-csc", "cc-exp", "cc-exp-month", "cc-exp-year"];
const zcSecretField = (element) => !!element && (
  String(element.tagName || "").toLowerCase() === "input" && String(element.type).toLowerCase() === "password"
  || String(element.getAttribute && element.getAttribute("autocomplete") || "").toLowerCase().split(/\s+/).some((mark) => zcSecretAutocomplete.includes(mark)));
// The element a selector names is the first one a person could SEE, not the
// first in the document: a page that keeps a hidden twin of its form (a
// responsive layout, a template) puts the twin first, and a door that took it
// clicked nothing, typed into a field nobody reads, and waited for a control
// that was on screen the whole time (a company admin, 2026-09-15: `button.btn-info`
// twice, the first `display: none`). When every match is hidden the first one
// is answered with `hidden`, so a caller can still say "not visible" about it.
//
// What is no selector as it stands is read as a path: a frame or a shadow
// root's host, " >> ", what to find in there.
const zcInto = " >> ";
const zcSelect = (selector, root = document) => {
  let matches;
  try {
    matches = root.querySelectorAll(selector);
  } catch (_) {
    const [outer, ...rest] = String(selector).split(zcInto);
    if (!rest.length) return { code: "invalid_selector" };
    const holder = zcSelect(outer, root);
    if (holder.code) return holder;
    const inside = zcInside(holder.element);
    if (!inside) return { code: "frame_sealed" };
    if (holder.hidden && inside !== holder.element.shadowRoot) return { code: "element_not_visible" };
    return zcSelect(rest.join(zcInto), inside);
  }
  if (!matches.length) return { code: "selector_not_found" };
  for (const element of matches) {
    if (zcVisible(element)) return { element };
  }
  return { element: matches[0], hidden: true };
};
const zcVisible = (element) => {
  if (!element || !element.isConnected || element.hidden) return false;
  const style = getComputedStyle(element);
  if (style.display === "none" || style.visibility === "hidden" || Number(style.opacity) === 0) {
    return false;
  }
  const rect = element.getBoundingClientRect();
  return rect.width > 0 && rect.height > 0;
};
const zcSafeUrl = (raw) => {
  try {
    const url = new URL(String(raw), location.href);
    url.username = "";
    url.password = "";
    for (const key of [...url.searchParams.keys()]) {
      if (zcSensitive(key)) url.searchParams.set(key, "[redacted]");
    }
    if (url.hash) {
      const hash = new URLSearchParams(url.hash.slice(1));
      let changed = false;
      for (const key of [...hash.keys()]) {
        if (zcSensitive(key)) {
          hash.set(key, "[redacted]");
          changed = true;
        }
      }
      if (changed) url.hash = hash.toString();
    }
    return url.href;
  } catch (_) {
    return "";
  }
};
const zcDom = (element) => {
  const clone = element.cloneNode(true);
  if (clone.matches && clone.matches("script, style, noscript, template")) return "";
  const all = [clone, ...clone.querySelectorAll("*")];
  for (const node of all) {
    if (node.matches && node.matches("script, style, noscript, template")) {
      node.remove();
      continue;
    }
    for (const attribute of [...(node.attributes || [])]) {
      const name = attribute.name.toLowerCase();
      const keep = ["id", "class", "name", "role", "type", "title", "placeholder", "alt"]
        .includes(name) || name.startsWith("aria-") || ["href", "src", "action"].includes(name);
      if (!keep || zcSensitive(name) || name === "value") {
        node.removeAttribute(attribute.name);
      } else if (["href", "src", "action"].includes(name)) {
        node.setAttribute(attribute.name, zcSafeUrl(attribute.value));
      }
    }
    if (node.matches && node.matches("input, textarea, select, option")) {
      node.removeAttribute("value");
      if (node.matches("textarea")) node.textContent = "";
      if ("selected" in node) node.selected = false;
      if ("checked" in node) node.checked = false;
    }
  }
  return String(clone.outerHTML || "");
};
"#;

pub(crate) fn automation_script(request: &serde_json::Value, body: &str) -> String {
    let request = serde_json::to_string(request).unwrap_or_else(|_| "null".to_string());
    [
        "(() => {\n",
        BROWSER_AUTOMATION_HELPERS,
        "\nconst request = ",
        &request,
        ";\ntry {\n",
        body,
        "\n} catch (_) { return zcFail(\"evaluation_failed\"); }\n})()",
    ]
    .concat()
}

#[tauri::command(async)]
pub(crate) fn browser_profiles(
    webview: tauri::Webview,
    state: State<'_, AppState>,
) -> Result<Vec<BrowserProfileView>, String> {
    from_the_main_webview(&webview)?;
    Ok(browser_profile_views(state.config_root()))
}

#[tauri::command(async)]
pub(crate) fn create_browser_profile(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    name: String,
) -> Result<BrowserProfile, String> {
    from_the_main_webview(&webview)?;
    let name = name.trim().to_string();
    if name.is_empty() || name.chars().count() > 40 {
        return Err("프로필 이름은 1~40자입니다".to_string());
    }
    let mut held = load_browser_profiles(state.config_root());
    if held.iter().any(|profile| profile.name == name) {
        return Err("같은 이름의 프로필이 이미 있습니다".to_string());
    }
    // The bridge's own randomness door (hooks::random_token) mints 24 bytes;
    // a store identifier is exactly 16, so the file is read the same way.
    let mut bytes = [0u8; 16];
    {
        use rand::TryRng as _;
        rand::rngs::SysRng
            .try_fill_bytes(&mut bytes)
            .map_err(|error| format!("프로필 id를 만들 수 없습니다: {error}"))?;
    }
    let id: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    let made = BrowserProfile {
        id,
        name,
        source: None,
    };
    held.push(made.clone());
    save_browser_profiles(state.config_root(), &held)?;
    Ok(made)
}

#[tauri::command(async)]
pub(crate) fn delete_browser_profile(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    from_the_main_webview(&webview)?;
    let open_tabs = state
        .browser_records()
        .values()
        .filter(|record| record.profile.as_deref() == Some(id.as_str()))
        .count();
    remove_browser_profile(state.config_root(), &id, open_tabs)
}

#[tauri::command(async)]
pub(crate) fn set_browser_default_profile(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    id: Option<String>,
) -> Result<(), String> {
    from_the_main_webview(&webview)?;
    choose_default_browser_profile(state.config_root(), id.as_deref())
}

/// 한 프로필로 가져온 북마크(t-79331 ④) — 그 프로필 판의 북마크 줄과 주소줄
/// 제안이 읽는다. 가져온 적이 없으면 빈 목록이다.
#[tauri::command(async)]
pub(crate) fn browser_bookmarks(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    profile: String,
) -> Result<Vec<browser_profile_data::Bookmark>, String> {
    from_the_main_webview(&webview)?;
    if browser_profile_store(&profile).is_none() {
        return Err("프로필 id가 아닙니다".into());
    }
    Ok(browser_profile_data::load_bookmarks(
        state.config_root(),
        &profile,
    ))
}

/// 이 판의 프로필로 가져온 주소와 입력값. 프로필이 없거나 가져온 적이 없으면
/// 비어 있다.
fn pane_address_book(state: &AppState, label: &str) -> browser_profile_data::AddressBook {
    let profile = state
        .browser_records()
        .get(label)
        .and_then(|record| record.profile.clone());
    profile.map_or_else(browser_profile_data::AddressBook::default, |profile| {
        browser_profile_data::load_address_book(state.config_root(), &profile)
    })
}

async fn detect_page_form(pane: &BrowserPane) -> Result<browser_form_fill::PageForm, String> {
    let answer = page_json(
        pane,
        browser_form_fill::detect_script(),
        BROWSER_CALLBACK_DEADLINE,
    )
    .await?;
    serde_json::from_value(answer).map_err(|_| PAGE_ANSWER_UNREADABLE.to_string())
}

/// 지금 이 판의 폼에 내밀 저장된 주소와 입력값(t-79331 ③) — 고를 때 읽는
/// 한 줄과 채울 수 있는 칸 수만 간다. 가져온 주소가 없는 판은 페이지를
/// 평가하지 않는다: 대부분의 페이지가 이 답에서 끝난다. 탐지는 한 번의
/// 평가이고 칸의 값은 읽지 않는다.
#[tauri::command]
pub(crate) async fn browser_address_candidates(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
) -> Result<browser_form_fill::FillOffer, String> {
    from_the_main_webview(&webview)?;
    let pane = browser_pane_of(&app, &state, &label)?;
    let book = pane_address_book(&state, &label);
    if book.addresses.is_empty() {
        return Ok(browser_form_fill::FillOffer::default());
    }
    let form = detect_page_form(&pane).await?;
    Ok(browser_form_fill::offer(&book, &form))
}

/// 고른 주소를 판의 폼의 주소 칸에 쓴다. 사람이 띠에서 고른 일이라
/// 에이전트의 문이 아니다(`self_surface`). 값은 이 호출 안에서 저장소에서
/// 나와 렌더러로만 가고, 돌려주는 것은 몇 칸에 들어갔는지뿐이다. 고른 주소가
/// 지금 페이지에 내밀어질 것이 아니면 쓰지 않는다. 종류를 모르는 칸은
/// 건드리지 않는다 — 입력값은 [`browser_entry_fill`]로 따로 고른다.
#[tauri::command]
pub(crate) async fn browser_address_fill(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
    id: String,
) -> Result<browser_form_fill::FillReport, String> {
    from_the_main_webview(&webview)?;
    let pane = browser_pane_of(&app, &state, &label)?;
    let book = pane_address_book(&state, &label);
    let form = detect_page_form(&pane).await?;
    if !browser_form_fill::offer(&book, &form)
        .addresses
        .iter()
        .any(|candidate| candidate.id == id)
    {
        return Err("이 페이지에 쓸 수 없는 주소입니다".to_string());
    }
    let address = book
        .addresses
        .iter()
        .find(|address| address.id == id)
        .ok_or_else(|| "저장된 주소를 읽을 수 없습니다".to_string())?;
    let script = browser_form_fill::fill_script(
        &browser_form_fill::fill_values(address, &form.kinds),
        &std::collections::BTreeMap::new(),
    );
    let answer = page_json(&pane, script, BROWSER_CALLBACK_DEADLINE).await?;
    Ok(browser_form_fill::fill_report(&answer))
}

/// 사람이 띠에서 고른 입력값 하나를 그 이름의 빈 칸에만 쓴다(t-79331 ③).
/// 주소처럼 사람 전용이고, 값은 저장소에서 렌더러로만 가며, 돌려주는 것은
/// 칸 수뿐이다. 그 이름이 지금 페이지에 내밀어질 것이 아니면 쓰지 않는다.
#[tauri::command]
pub(crate) async fn browser_entry_fill(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
    name: String,
) -> Result<browser_form_fill::FillReport, String> {
    from_the_main_webview(&webview)?;
    let pane = browser_pane_of(&app, &state, &label)?;
    let book = pane_address_book(&state, &label);
    let form = detect_page_form(&pane).await?;
    if !browser_form_fill::offer(&book, &form)
        .entries
        .iter()
        .any(|entry| entry.name == name)
    {
        return Err("이 페이지에 쓸 수 없는 입력값입니다".to_string());
    }
    let script = browser_form_fill::fill_script(
        &std::collections::BTreeMap::new(),
        &browser_form_fill::entry_values(&book, std::slice::from_ref(&name)),
    );
    let answer = page_json(&pane, script, BROWSER_CALLBACK_DEADLINE).await?;
    Ok(browser_form_fill::fill_report(&answer))
}

/// 이 기계에 설치된 소스 브라우저들 — 가져오기 메뉴의 재료 (지시서 C2,
/// Orca `detectInstalledBrowsers`).
#[tauri::command(async)]
pub(crate) fn cookie_sources(
    webview: tauri::Webview,
) -> Result<Vec<browser_cookie_import::CookieSource>, String> {
    from_the_main_webview(&webview)?;
    let home = dirs::home_dir().ok_or("홈 디렉터리가 없습니다")?;
    Ok(browser_cookie_import::detect_installed_browsers(&home))
}

/// 한 소스 브라우저의 쿠키를 읽어 대상 프로필의 스테이징에 앉힌다 —
/// 주입은 그 프로필의 판이 태어나는 순간(open_browser_pane) 일어난다.
/// blocking 스레드에서: 키체인 프롬프트와 SQLite 사본은 UI의 시간이 아니다.
#[tauri::command]
pub(crate) async fn import_browser_cookies(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    family: String,
    profile: Option<String>,
    target: String,
) -> Result<BrowserCookieImportSummary, String> {
    from_the_main_webview(&webview)?;
    // 대상은 우리가 mint한 프로필이어야 한다 — id의 모양 검증이 그 담장이다.
    if browser_profile_store(&target).is_none() {
        return Err("프로필 id가 아닙니다".into());
    }
    let config_root = state.config_root().to_path_buf();
    let local_data_root = state.local_data_root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        let home = dirs::home_dir().ok_or_else(|| "홈 디렉터리가 없습니다".to_string())?;
        let source_profile = profile.as_deref().unwrap_or("Default");
        let scratch_dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        let scratch = scratch_dir.path();
        let outcome = match family.as_str() {
            "safari" => {
                let path = browser_cookie_import::cookie_database_path("safari", "", &home)
                    .ok_or_else(|| "Safari 쿠키 파일이 없습니다".to_string())?;
                browser_cookie_import::read_safari_cookies(&path)?
            }
            "firefox" => {
                let source =
                    browser_cookie_import::cookie_database_path("firefox", source_profile, &home)
                        .ok_or_else(|| "Firefox 쿠키 파일이 없습니다".to_string())?;
                let copy = browser_cookie_import::snapshot_sqlite(&source, scratch)?;
                let read = browser_cookie_import::read_firefox_cookies(&copy);
                let _ = std::fs::remove_dir_all(scratch);
                read?
            }
            _ => {
                let source =
                    browser_cookie_import::cookie_database_path(&family, source_profile, &home)
                        .ok_or_else(|| "이 프로필의 쿠키 파일이 없습니다".to_string())?;
                // 열쇠 의식이 먼저다. 가져오기는 명시적 사용자 행위라 키체인
                // 프롬프트가 자연스럽다 — Orca는 암호화 행이 있을 때만 묻지만
                // (`needsSourceKey`), 평문-전용 Chromium DB는 실제로 없다시피
                // 해서 여기서는 단순한 쪽을 골랐다.
                let keys = browser_cookie_import::obtain_keys(&family)?;
                let copy = browser_cookie_import::snapshot_sqlite(&source, scratch)?;
                let read = browser_cookie_import::read_chromium_cookies(&copy, &keys);
                let _ = std::fs::remove_dir_all(scratch);
                read?
            }
        };
        let mut domains: Vec<String> = outcome
            .cookies
            .iter()
            .filter_map(|cookie| browser_cookies::normalize_cookie_domain(&cookie.domain))
            .collect();
        domains.sort();
        domains.dedup();
        browser_cookie_import::save_staged_cookies(&config_root, &target, &outcome.cookies)?;
        // 같은 누름에 그 프로필의 북마크도 옮긴다(t-79331) — Chromium 가족만.
        // 쿠키는 이미 앉았으니, 여기서 실패해도 가져오기는 실패가 아니다:
        // 카드는 그 몫을 읽지 못한 까닭의 종류로 사람 말을 적고, 자세한
        // 글자는 창 로그 한 줄에 간다.
        let (profile_data, profile_data_skipped) =
            if browser_cookie_import::is_chromium_family(&family) {
                browser_profile_data::import_profile_data(
                    browser_profile_data::read_chromium_profile_data(
                        &family,
                        source_profile,
                        &home,
                        scratch,
                    ),
                    &config_root,
                    &target,
                    browser_cookie_import::now_unix(),
                    |line| note_window_event(&local_data_root, line),
                )
            } else {
                (None, None)
            };
        remember_cookie_source(&config_root, &target, &family, profile);
        let undecryptable = outcome.app_bound + outcome.decrypt_failed;
        Ok(BrowserCookieImportSummary {
            profile_data,
            profile_data_skipped,
            total_cookies: outcome.total,
            imported_cookies: outcome.cookies.len(),
            skipped_cookies: outcome.total - outcome.cookies.len(),
            google_cookies_skipped: outcome.google_skipped + outcome.non_transplantable_skipped,
            partition_skipped_cookies: outcome.partition_skipped,
            domains,
            warning: (undecryptable > 0).then_some(BrowserCookieImportWarning {
                code: "cookies-undecryptable",
                failed_cookies: undecryptable,
            }),
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 파일(Netscape cookies.txt)에서 쿠키를 읽어 대상 프로필 스테이징에 앉힌다 —
/// 원본 `importCookiesToProfile`의 우리 판. 평문 파일이라 키체인 의식이 없고,
/// 파일 선택은 다른 피커와 같은 한 자리(`pick_paths`, 헬퍼 프로세스)를 지난다.
/// 취소는 실패가 아니라 `None`이다(원본의 `reason === "canceled"`).
#[tauri::command]
pub(crate) async fn import_cookie_file(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    target: String,
) -> Result<Option<BrowserCookieImportSummary>, String> {
    from_the_main_webview(&webview)?;
    // 대상은 우리가 mint한 프로필이어야 한다 — id의 모양 검증이 그 담장이다.
    if browser_profile_store(&target).is_none() {
        return Err("프로필 id가 아닙니다".into());
    }
    let mut picked = pick_paths(
        &app,
        zerocode_core::pick::PickRequest::new(zerocode_core::pick::PickKind::File)
            .filtered("Netscape cookies.txt", &["txt"]),
    )
    .await?;
    let Some(path) = picked.pop() else {
        return Ok(None);
    };
    let config_root = state.config_root().to_path_buf();
    let summary = tauri::async_runtime::spawn_blocking(move || {
        let outcome = browser_cookie_import::read_netscape_cookies(&path)?;
        let mut domains: Vec<String> = outcome
            .cookies
            .iter()
            .filter_map(|cookie| browser_cookies::normalize_cookie_domain(&cookie.domain))
            .collect();
        domains.sort();
        domains.dedup();
        browser_cookie_import::save_staged_cookies(&config_root, &target, &outcome.cookies)?;
        remember_file_cookie_source(&config_root, &target);
        Ok::<_, String>(BrowserCookieImportSummary {
            // cookies.txt는 쿠키뿐이다 — 북마크·주소는 브라우저에서 가져올 때만.
            profile_data: None,
            profile_data_skipped: None,
            total_cookies: outcome.total,
            imported_cookies: outcome.cookies.len(),
            skipped_cookies: outcome.total - outcome.cookies.len(),
            google_cookies_skipped: outcome.google_skipped + outcome.non_transplantable_skipped,
            partition_skipped_cookies: outcome.partition_skipped,
            domains,
            // 평문 파일엔 복호 실패라는 것이 없다 — 경고 칸은 비운다.
            warning: None,
        })
    })
    .await
    .map_err(|error| error.to_string())??;
    Ok(Some(summary))
}

#[tauri::command(async)]
#[allow(clippy::too_many_arguments)]
// Tauri command arguments are the public IPC wire.
/// A browser pane, on whichever engine this build carries: CEF (Chromium) on
/// macOS, wry (WebView2 / webkit2gtk) everywhere else. The shared work is the same for both — who is
/// asking, the profile id's shape, the label, the cookies staged for it — and
/// then each build compiles ONLY its own engine's body: no dead tail, no
/// `allow()`. The wry body, and the reader/table/Safari decision the source
/// contracts read, live in [`open_webkit_browser_pane`] (t-3621).
pub(crate) fn open_browser_pane(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    url: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    user_agent: Option<String>,
    profile: Option<String>,
    label: Option<String>,
    agent_workspace: Option<bool>,
    workspace_restored: Option<bool>,
) -> Result<String, String> {
    from_the_main_webview(&webview)?;
    let _ = workspace_restored;
    // An id that is not one of ours never reaches an engine — the hex shape is
    // minted only by `create_browser_profile`, and the shape check IS the
    // security check for BOTH engines. The wry path checks the id again before
    // it names the profile's data directory; CEF names the jar by the id directly.
    if let Some(id) = profile.as_deref() {
        browser_profile_store(id).ok_or("프로필 id가 아닙니다")?;
    }
    let parsed = browsable(&url)?;
    // A pane is a road a walk starts on, and the walk's judge warms the wire
    // too late to help its first question (t-5535): warm it here, while the
    // pane is still being born, on the helper's own thread.
    crate::systemone::warm_for_walks();
    // The label: minted here for the window's own open, or CLAIMED when the
    // agents' door reserved it first (`zerocode-browser open` answers the
    // label before the pane exists). Only a reserved label is accepted —
    // and only the main webview reaches this command at all.
    let reserved_open = label.is_some();
    let label = {
        let mut born = state.browser_born();
        let mut reserved = state.browser_reserved();
        claim_label(&mut born, &mut reserved, label.as_deref())?
    };
    // A popup's reserved label is a pane CEF built before the window heard of it:
    // it needs its tab, not a second browser. This reads the book, not the pane,
    // since a main thread too slow to answer would look like no pane and build
    // that second browser.
    #[cfg(target_os = "macos")]
    let adopting = reserved_open && take_popup_label(&label);
    #[cfg(not(target_os = "macos"))]
    let adopting = false;
    if reserved_open
        && !adopting
        && state
            .shell_runtime()
            .browser_workspaces
            .snapshot(&label)?
            .is_none()
    {
        return Err("workspace_open_cancelled: 작업 브라우저 열기가 취소됐습니다".to_string());
    }
    if agent_workspace == Some(true)
        && state
            .shell_runtime()
            .browser_workspaces
            .snapshot(&label)?
            .is_none()
    {
        state
            .shell_runtime()
            .browser_workspaces
            .register(&label, None, true)?;
    }
    // Imported cookies waiting for this profile decide WHERE the pane is
    // born. wry sends the first request the moment the view exists, and
    // `set_cookie` is a per-cookie round trip to the network
    // process — so a pane born on its destination fires the first document
    // request with an EMPTY jar, the site answers logged-out and often seats
    // a fresh anonymous session under the very names just imported (live
    // report 2026-08-26 "쿠키를 가져왔는데 로그인이 풀려 있다"). Such a pane is
    // born on about:blank instead, drinks the staging, and only then leaves
    // by `navigate` — the first real request carries the cookies.
    let creation_revision = state
        .shell_runtime()
        .browser_workspaces
        .snapshot(&label)?
        .map(|snapshot| snapshot.revision);
    let managed = creation_revision.is_some();
    // The staging's generation is read BEFORE the staging itself: an import
    // that lands in between then shows up as a changed generation when the
    // injection settles, and the injection leaves the newer staging alone.
    #[cfg(target_os = "macos")]
    let generation = profile
        .as_deref()
        .and_then(|id| browser_cookie_import::staging_generation(state.config_root(), id));
    let staged = profile.as_deref().map_or_else(Vec::new, |id| {
        browser_cookie_import::peek_staged_cookies(state.config_root(), id)
    });
    // The one door forks here into exactly one engine's body — cfg strips the
    // other whole, so neither build carries the other's dead code.
    #[cfg(target_os = "macos")]
    let opened = if adopting {
        adopt_chromium_popup(&app, &state, label.clone(), managed)
    } else {
        open_chromium_browser_pane(
            &app,
            &state,
            parsed,
            x,
            y,
            width,
            height,
            user_agent,
            profile,
            label.clone(),
            staged,
            generation,
            managed,
        )
    };
    #[cfg(not(target_os = "macos"))]
    let opened = open_webkit_browser_pane(
        &app,
        &state,
        parsed,
        x,
        y,
        width,
        height,
        user_agent,
        profile,
        label.clone(),
        staged,
        managed,
    );
    if opened.is_ok() {
        let published = if let Some(revision) = creation_revision {
            state
                .shell_runtime()
                .browser_workspaces
                .publish(&label, revision, || {
                    state.browser_panes().insert(label.clone());
                    Ok(())
                })
        } else {
            state.browser_panes().insert(label.clone());
            Ok(())
        };
        if let Err(error) = published {
            let cleanup = dispose_unpublished_browser(&app, &label);
            state.browser_urls().remove(&label);
            state.browser_records().remove(&label);
            return Err(cleanup.err().unwrap_or(error));
        }
        // A page can close its popup at any moment up to here, and its close found
        // no `browser_panes` entry to take out. Asked after the entry went in, so
        // either this sees the close or the close sees the entry. A main thread too
        // slow to answer counts as closed: the close below still runs when it wakes.
        #[cfg(target_os = "macos")]
        if adopting && !BrowserPane::new(&app, label.clone()).exists() {
            close_unclaimed_popup(&app, &label);
            return Err("브라우저 판이 이미 닫혔습니다".to_string());
        }
        if let Some(snapshot) = state.shell_runtime().browser_workspaces.snapshot(&label)? {
            let _ = app.emit_to("main", "browser:workspace", snapshot);
        }
    } else {
        forget_workspace_observation(&label);
        state.browser_urls().remove(&label);
        state.browser_records().remove(&label);
        let _ = state.shell_runtime().browser_workspaces.remove(&label);
    }
    opened
}

/// The wry pane — every build but macOS. A user agent is
/// builder-time in wry, so the reader/table/Safari decision is made here for
/// the pane being born (never a running one); the profile's cookie jar is
/// joined at birth by the platform's own partition (a per-profile user-data
/// directory on Windows, the shared default on Linux). The store bytes are recomputed here from the id `open_browser_pane`
/// already validated.
#[cfg(not(target_os = "macos"))]
#[allow(clippy::too_many_arguments)]
fn open_webkit_browser_pane(
    app: &AppHandle,
    state: &AppState,
    parsed: tauri::Url,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    user_agent: Option<String>,
    profile: Option<String>,
    label: String,
    staged: Vec<browser_cookie_import::StagedCookie>,
    managed: bool,
) -> Result<String, String> {
    let store = match profile.as_deref() {
        Some(id) => Some(browser_profile_store(id).ok_or("프로필 id가 아닙니다")?),
        None => None,
    };
    let Some(window) = app.get_window("main") else {
        return Err("창이 없습니다".to_string());
    };
    let born_blank = managed || (!staged.is_empty() && parsed.as_str() != BROWSER_BLANK_URL);
    let birth = if born_blank {
        blank_page()
    } else {
        parsed.clone()
    };
    // The blank birth is not the address bar's story: its Started/Finished
    // are swallowed until the destination's own Started arrives.
    let load_birth = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(born_blank));
    let load_app = app.clone();
    let load_label = label.clone();
    let title_app = app.clone();
    let title_label = label.clone();
    let popup_app = app.clone();
    let popup_label = label.clone();
    let download_app = app.clone();
    let download_label = label.clone();
    let builder = BROWSER_GUEST_SCRIPTS.iter().fold(
        tauri::webview::WebviewBuilder::new(&label, tauri::WebviewUrl::External(birth)),
        |builder, script| builder.initialization_script(browser_guest_script(script)),
    );
    let builder = builder
        // The guard travels WITH the pane: links and redirects walk the same
        // allowlist the commands do, so a page cannot navigate itself
        // somewhere the address bar would have refused. It fires for EVERY
        // frame the page touches — sub-frames, ad iframes, tracking beacons —
        // so guarding is the ONE thing it does. It must NOT drive the address
        // bar or the spinner: a background beacon to about:blank once emptied
        // the address and left the reload spinning forever (live report
        // 2026-08-14). Where the tab actually went is the MAIN document's
        // story, told below.
        .on_navigation(browsable_target)
        // The address and the loading spinner follow the MAIN document alone —
        // `on_page_load` is that frame's own Started/Finished, which is what a
        // browser's address bar and stop/reload button are really about.
        .on_page_load(move |pane, payload| {
            if load_birth.load(std::sync::atomic::Ordering::Relaxed) {
                if payload.url().as_str() == BROWSER_BLANK_URL {
                    return;
                }
                load_birth.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            let now = std::time::Instant::now();
            let state = match payload.event() {
                tauri::webview::PageLoadEvent::Started => {
                    // Arm the clock: wry never reports a provisional
                    // navigation that failed, so a Started with no Finished
                    // after NAV_DEAD_AFTER_SECS is called dead by THIS timer
                    // — once, and only if no later Started moved the pane on
                    // (the generation says). The window's spinner, `tabs`
                    // and `diagnose` all read the same record.
                    let generation = load_app
                        .state::<AppState>()
                        .browser_records()
                        .get_mut(&load_label)
                        .map(|record| record.nav.started(now));
                    if let Some(generation) = generation {
                        arm_dead_display(&load_app, &load_label, generation);
                    }
                    "started"
                }
                tauri::webview::PageLoadEvent::Finished => {
                    let blank = payload.url().as_str() == BROWSER_BLANK_URL;
                    if let Some(record) = load_app
                        .state::<AppState>()
                        .browser_records()
                        .get_mut(&load_label)
                    {
                        record.nav.finished(blank);
                    }
                    "finished"
                }
            };
            // A new document is a new listener: the watcher lives in the page,
            // so every navigation has to be handed one again (1-g13).
            if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                let _ = pane.eval(browser_guest_script(BROWSER_MENU_JS));
            }
            // The page's own word on where it stands — never asked of the
            // webview afterwards (wry unwraps a nil URL on the main thread).
            load_app
                .state::<AppState>()
                .browser_urls()
                .insert(load_label.clone(), payload.url().to_string());
            let _ = load_app.emit_to(
                "main",
                "browser:nav",
                BrowserNav {
                    label: load_label.clone(),
                    url: payload.url().to_string(),
                    state,
                },
            );
        })
        .on_document_title_changed(move |_, title| {
            if let Some(record) = title_app
                .state::<AppState>()
                .browser_records()
                .get_mut(&title_label)
            {
                record.title = terminal_safe(&title, BROWSER_TITLE_CAP);
            }
            let _ = title_app.emit_to(
                "main",
                "browser:title",
                BrowserTitle {
                    label: title_label.clone(),
                    title,
                },
            );
        })
        .on_new_window(move |url, _| {
            workspace_popup(&popup_app, &popup_label, url.as_str());
            tauri::webview::NewWindowResponse::Deny
        })
        // A download lands in the downloads folder under a unique name — no
        // save dialog, Orca's own manner. `started` carries the reserved
        // path because macOS never reports one at the finish (tauri
        // DownloadEvent docs); the window remembers what this side chose.
        .on_download(move |pane, event| {
            match event {
                tauri::webview::DownloadEvent::Requested { url, destination } => {
                    let wanted = destination
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .filter(|name| !name.is_empty())
                        .or_else(|| {
                            url.path_segments().and_then(|mut segments| {
                                segments
                                    .next_back()
                                    .filter(|last| !last.is_empty())
                                    .map(str::to_string)
                            })
                        })
                        .unwrap_or_else(|| "download".to_string());
                    let Ok(dir) = pane.app_handle().path().download_dir() else {
                        return false;
                    };
                    let Ok(landing) = reserved_download_path(&dir, &wanted) else {
                        return false;
                    };
                    let file = landing
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let said = landing.to_string_lossy().into_owned();
                    *destination = landing;
                    let _ = download_app.emit_to(
                        "main",
                        "browser:download",
                        BrowserDownload {
                            label: download_label.clone(),
                            state: "started",
                            url: url.to_string(),
                            path: said,
                            file,
                            also: None,
                        },
                    );
                }
                tauri::webview::DownloadEvent::Finished { url, path, success } => {
                    let said = path
                        .map(|landing| landing.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let _ = download_app.emit_to(
                        "main",
                        "browser:download",
                        BrowserDownload {
                            label: download_label.clone(),
                            state: if success { "finished" } else { "failed" },
                            url: url.to_string(),
                            path: said,
                            file: String::new(),
                            also: None,
                        },
                    );
                }
                _ => {}
            }
            true
        });
    // A pane is its reader, named at birth: a user agent is builder-time in
    // wry, and a viewport box alone squeezes the DESKTOP site into a phone's
    // width (live report 2026-08-14 "아이폰 안 되는 거 같은데" — the mobile
    // emulator door sends an iPhone here). A pane with no reader of its own
    // wears the per-site table's row for this URL's exact host when there is
    // one (§2.5), else Safari's name rather than wry's bare WebKit agent,
    // which a site that gates on the name reads as no browser at all
    // (Atlassian Cloud's 「지원되지 않는 브라우저」 on the window's own
    // Confluence tab, 2026-09-07). This is the ONE decision — reader, then
    // table, then Safari — and it is made for the pane being born: the table
    // is read here, so a new row reaches the next pane on that host, and a
    // running pane keeps the agent it was built with.
    let reader = user_agent
        .as_deref()
        .map(str::trim)
        .filter(|reader| !reader.is_empty())
        .map(str::to_string);
    let site = if reader.is_none() {
        let table = load_settings_resilient(state.settings())
            .document
            .browser
            .user_agents;
        crate::browser_user_agent::site_user_agent(&table, parsed.host_str()).map(str::to_string)
    } else {
        None
    };
    let safari = if reader.is_none() && site.is_none() {
        crate::browser_user_agent::desktop_user_agent_for_this_machine()
    } else {
        None
    };
    let builder = match (reader.as_deref(), site.as_deref(), safari.as_deref()) {
        (Some(reader), _, _) => builder.user_agent(reader),
        (None, Some(agent), _) => builder.user_agent(agent),
        (None, None, Some(name)) => builder.user_agent(name),
        (None, None, None) => builder,
    };
    // A profile is its own cookie jar: the pane joins that jar at birth.
    // Windows separates profiles by a per-profile WebView2 user-data directory
    // (`data_directory`). Linux's webkit2gtk partitions by WebContext, which
    // tauri does not expose — so there a profile still shares the default
    // store, recorded on the map as the honest remainder.
    #[cfg(target_os = "windows")]
    let builder = match (store, profile.as_deref()) {
        (Some(_), Some(id)) => {
            builder.data_directory(webview2_profile_dir(state.config_root(), id))
        }
        _ => builder,
    };
    #[cfg(not(target_os = "windows"))]
    let _ = store;
    let workspace = state.shell_runtime().browser_workspaces.snapshot(&label)?;
    #[cfg(not(target_os = "windows"))]
    if workspace.is_some() {
        return Err("workspace_platform_unsupported: 이 플랫폼은 안전한 작업 브라우저 생성을 지원하지 않습니다".to_string());
    }
    if managed && workspace.is_none() {
        return Err("workspace_open_cancelled: 작업 브라우저 열기가 취소됐습니다".to_string());
    }
    let builder = if managed {
        builder.focused(false)
    } else {
        builder
    };
    let pane = window
        .add_child(
            builder,
            tauri::LogicalPosition::new(x, y),
            tauri::LogicalSize::new(
                if managed { 0.0 } else { width.max(1.0) },
                if managed { 0.0 } else { height.max(1.0) },
            ),
        )
        .map_err(|error| error.to_string())?;
    if let Some(workspace) = workspace {
        let main = app.get_webview("main").ok_or("창이 없습니다")?;
        if let Err(error) = place_native_browser(
            app,
            &pane,
            &main,
            &label,
            [x, y, width.max(1.0), height.max(1.0)],
            false,
            None,
            Some(workspace.revision),
        ) {
            let _ = pane.close();
            return Err(error);
        }
    }
    // 가져온 쿠키는 판이 태어나는 이 순간이 유일한 문이다(지시서 C2):
    // Electron처럼 파티션 DB에 직접 쓰는 길이 없고, `set_cookie`는 살아 있는
    // 판을 요구한다. 판은 아직 about:blank에 서 있다 — 쿠키가 다 앉은 뒤에야
    // 목적지로 떠난다.
    if let Some(id) = profile.as_deref() {
        inject_staged_cookies(
            state.local_data_root(),
            &pane,
            state.config_root(),
            id,
            staged,
        );
    }
    if managed {
        let level = load_settings_resilient(state.settings())
            .document
            .browser
            .default_zoom_level;
        if let Err(error) = initialize_workspace_zoom(&pane, zoom_level_to_scale(level)) {
            let _ = pane.close();
            return Err(error.to_string());
        }
    }

    // The birth facts `tabs` and `diagnose` answer from, and the navigation
    // record the dead-load clock writes. The agent the pane actually wears
    // is remembered because a builder-time agent cannot be asked back.
    state.browser_records().insert(
        label.clone(),
        BrowserPaneRecord {
            profile: profile.clone(),
            reader: reader.clone(),
            agent: reader
                .clone()
                .or(site)
                .or(safari)
                .unwrap_or_else(|| "WebKit (wry default)".to_string()),
            title: String::new(),
            nav: NavRecord::born(
                born_blank || parsed.as_str() == BROWSER_BLANK_URL,
                std::time::Instant::now(),
            ),
        },
    );
    // The address the pane was asked for is its address until a page load
    // says otherwise — the record `zerocode-browser list` answers from.
    state
        .browser_urls()
        .insert(label.clone(), parsed.to_string());
    #[cfg(target_os = "windows")]
    watch_native_loads(app, &pane, &label);
    // Registered first: a pane that failed to leave is still a pane the
    // address bar can steer — an orphan child nobody can close is worse.
    if born_blank && let Err(error) = navigate_known(app, &pane, &label, parsed, Default::default())
    {
        let error = String::from(error);
        note_window_event(
            state.local_data_root(),
            &format!("guest preparation: {label} could not leave about:blank: {error}"),
        );
    }
    Ok(label)
}

#[cfg(target_os = "windows")]
fn watch_native_loads(app: &AppHandle, pane: &BrowserPane, label: &str) {
    let native_app = app.clone();
    let native_label = label.to_string();
    let queued = pane.with_webview(move |platform| {
        let state = native_app.state::<AppState>();
        let watched = unsafe { platform.controller().CoreWebView2() }
            .and_then(|core| crate::browser_native_nav::webview2::watch(&core, &native_label));
        match watched {
            Ok(()) => {
                if let Some(record) = state.browser_records().get_mut(&native_label) {
                    record.nav.birth_taken();
                }
            }
            Err(error) => note_window_event(
                state.local_data_root(),
                &format!("browser loads: {native_label} cannot be watched: {error}"),
            ),
        }
    });
    if let Err(error) = queued {
        note_window_event(
            app.state::<AppState>().local_data_root(),
            &format!("browser loads: {label} cannot be watched: {error}"),
        );
    }
}

#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
fn open_chromium_browser_pane(
    app: &AppHandle,
    state: &AppState,
    parsed: tauri::Url,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    user_agent: Option<String>,
    profile: Option<String>,
    label: String,
    staged: Vec<browser_cookie_import::StagedCookie>,
    generation: Option<String>,
    managed: bool,
) -> Result<String, String> {
    let reader = user_agent
        .as_deref()
        .map(str::trim)
        .filter(|reader| !reader.is_empty())
        .map(str::to_string);
    let site = if reader.is_none() {
        let table = load_settings_resilient(state.settings())
            .document
            .browser
            .user_agents;
        crate::browser_user_agent::site_user_agent(&table, parsed.host_str()).map(str::to_string)
    } else {
        None
    };
    let effective_agent = reader.clone().or(site);
    // Chromium profiles must be immediate children of its user-data root.
    let profile_cache =
        chromium_profile_dir(state.config_root(), profile.as_deref().unwrap_or("Default"));
    std::fs::create_dir_all(&profile_cache)
        .map_err(|error| format!("Chromium 프로필을 만들 수 없습니다: {error}"))?;
    let scripts = chromium_guest_scripts();
    let pane = crate::chromium_browser::create_pane(crate::chromium_browser::CreatePane {
        app: app.clone(),
        label: label.clone(),
        profile_cache: Some(profile_cache),
        user_agent: effective_agent.clone(),
        x,
        y,
        width: width.max(1.0),
        height: height.max(1.0),
        initialization_scripts: scripts,
        hidden: managed,
    })
    .map_err(|failure| {
        // The window shows the bare error; the log line also says how far
        // the birth got (t-169015) and what the window and the machine were
        // (t-169218).
        note_window_event(state.local_data_root(), &failure.line(&label));
        failure.error
    })?;

    if managed {
        let level = load_settings_resilient(state.settings())
            .document
            .browser
            .default_zoom_level;
        if let Err(error) = initialize_workspace_zoom(&pane, zoom_level_to_scale(level)) {
            let _ = pane.close();
            return Err(error.to_string());
        }
    }

    state.browser_records().insert(
        label.clone(),
        BrowserPaneRecord {
            profile: profile.clone(),
            reader: reader.clone(),
            agent: effective_agent.unwrap_or_else(|| "Chromium (CEF native default)".to_string()),
            title: String::new(),
            nav: NavRecord::born(
                parsed.as_str() == BROWSER_BLANK_URL,
                std::time::Instant::now(),
            ),
        },
    );
    state
        .browser_urls()
        .insert(label.clone(), parsed.to_string());

    let launch = match note_navigation_request(state, &label) {
        None => Err("브라우저 판이 이미 닫혔습니다".to_string()),
        Some(number) => match profile {
            Some(profile_id) => pane.navigate_after_cookies(
                browser_cookie_import::StagingSlot::new(
                    state.config_root(),
                    &profile_id,
                    generation,
                ),
                staged,
                parsed,
                number,
            ),
            None => pane
                .navigate_known(parsed, number, Default::default())
                .map_err(String::from),
        },
    };
    if let Err(error) = launch {
        state.browser_panes().remove(&label);
        state.browser_records().remove(&label);
        state.browser_urls().remove(&label);
        let _ = pane.close();
        return Err(format!("Chromium 브라우저를 열 수 없습니다: {error}"));
    }
    Ok(label)
}

fn initialize_workspace_zoom(pane: &BrowserPane, scale: f64) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        pane.set_zoom(scale)
    }
    #[cfg(not(target_os = "macos"))]
    {
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (pane, scale);
            Err("workspace_platform_unsupported: 이 플랫폼은 안전한 작업 브라우저 초기화를 지원하지 않습니다".to_string())
        }
        #[cfg(target_os = "windows")]
        {
            let (answer, read) = std::sync::mpsc::sync_channel(1);
            pane.with_webview(move |platform| {
                let result = (|| {
                    let actual = unsafe {
                        let controller = platform.controller();
                        controller
                            .SetZoomFactor(scale)
                            .map_err(|error| error.to_string())?;
                        let mut actual = 0.0;
                        controller
                            .ZoomFactor(&mut actual)
                            .map_err(|error| error.to_string())?;
                        actual
                    };
                    if !actual.is_finite()
                        || (actual - scale).abs() > f64::EPSILON * scale.abs().max(1.0)
                    {
                        return Err(
                            "workspace_zoom_unconfirmed: 브라우저 기본 확대를 확인하지 못했습니다"
                                .to_string(),
                        );
                    }
                    Ok(())
                })();
                let _ = answer.send(result);
            })
            .map_err(|error| error.to_string())?;
            read.recv_timeout(BROWSER_CALLBACK_DEADLINE).map_err(|_| {
                "workspace_native_timeout: 브라우저 초기화 응답 시간이 지났습니다".to_string()
            })?
        }
    }
}

fn dispose_unpublished_browser(app: &AppHandle, label: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let pane = BrowserPane::new(app, label.to_string());
    #[cfg(not(target_os = "macos"))]
    let pane = app
        .get_webview(label)
        .ok_or("workspace_native_unavailable: 브라우저 생성 결과를 닫지 못했습니다")?;
    let main = app.get_webview("main").ok_or("창이 없습니다")?;
    hide_browser_pane(&pane, &main)?;
    pane.close().map_err(|error| error.to_string())
}

pub(crate) fn close_revision(state: &AppState, label: &str) -> Result<u64, String> {
    if let Some(snapshot) = state.shell_runtime().browser_workspaces.snapshot(label)? {
        return Ok(snapshot.revision);
    }
    if !state.browser_panes().contains(label) {
        return Err("workspace_missing: 이 창이 만든 브라우저 판이 아닙니다".to_string());
    }
    Ok(birth_number(label))
}

pub(crate) fn cancel_workspace_open(app: &AppHandle, state: &AppState, label: &str, revision: u64) {
    state.browser_reserved().remove(label);
    match state
        .shell_runtime()
        .browser_workspaces
        .cancel_unpublished(label, revision, || state.browser_panes().contains(label))
    {
        Ok(true) => return,
        Ok(false) => {}
        Err(_) => return,
    }
    let Some(main) = app.get_webview("main") else {
        return;
    };
    let _ = close_native_browser(app, &main, state, label, Some(revision));
    let _ = app.emit_to(
        "main",
        "browser:agent-close",
        BrowserAgentClose {
            label: label.to_string(),
            revision: Some(revision),
        },
    );
}

/// The road for a page's request that has no window of its own to land in: the
/// webview engines' `window.open`, whose window is refused, and CEF's
/// `on_open_urlfrom_tab`. The pane walks to the address. A blank one is the start
/// of a page writing into a window it will never get, and walking there would
/// only wipe the page that asked.
pub(crate) fn workspace_popup(app: &AppHandle, label: &str, url: &str) {
    let Ok(url) = browsable(url) else {
        return;
    };
    if url.as_str() == BROWSER_BLANK_URL {
        return;
    }
    let state = app.state::<AppState>();
    let Ok(snapshot) = state.shell_runtime().browser_workspaces.snapshot(label) else {
        return;
    };
    match snapshot {
        None => {
            if state.browser_panes().contains(label) {
                let _ = app.emit_to(
                    "main",
                    "browser:popup",
                    BrowserPopup {
                        label: label.to_string(),
                        url: url.to_string(),
                        term: None,
                        revision: None,
                    },
                );
            }
        }
        Some(snapshot) if snapshot.mode == crate::browser_workspace::Mode::Human => {
            let _ = app.emit_to(
                "main",
                "browser:popup",
                BrowserPopup {
                    label: label.to_string(),
                    url: url.to_string(),
                    term: None,
                    revision: Some(snapshot.revision),
                },
            );
        }
        Some(snapshot) if snapshot.mode == crate::browser_workspace::Mode::Agent => {
            if !state
                .shell_runtime()
                .browser_workspaces
                .reserve_popup(label, snapshot.revision)
                .unwrap_or(false)
            {
                return;
            }
            let app = app.clone();
            let label = label.to_string();
            tauri::async_runtime::spawn(async move {
                let queued = app.clone();
                let _ = app.run_on_main_thread(move || {
                    let state = queued.state::<AppState>();
                    let Ok(pane) = browser_pane_of(&queued, &state, &label) else {
                        let _ = state
                            .shell_runtime()
                            .browser_workspaces
                            .release_popup(&label);
                        return;
                    };
                    let result = state.shell_runtime().browser_workspaces.with_agent_popup(
                        &label,
                        snapshot.revision,
                        || {
                            navigate_known(&queued, &pane, &label, url, Default::default())
                                .map_err(String::from)?
                                .answered_now()
                                .map_or(Ok(()), |answer| answer.map_err(String::from))
                        },
                    );
                    if matches!(result, Ok(true) | Err(_)) {
                        forget_workspace_observation(&label);
                    }
                    if let Ok(Some(snapshot)) =
                        state.shell_runtime().browser_workspaces.snapshot(&label)
                    {
                        let _ = queued.emit_to("main", "browser:workspace", snapshot);
                    }
                });
            });
        }
        Some(snapshot) => {
            let _ = app.emit_to("main", "browser:workspace", snapshot);
        }
    }
}

/// How long a built popup may wait for the window to give it a tab before it is
/// closed. The window's refusal has no word of its own: a stale revision or a
/// window that is gone simply never claims the label.
#[cfg(target_os = "macos")]
const POPUP_CLAIM_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

/// Whose hands a popup goes to, from the tab that opened it.
#[cfg(target_os = "macos")]
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PopupRoute {
    /// A tab that is nobody's work browser, or one the person holds. What opens
    /// from the person's hand is the person's ordinary tab.
    Person { revision: Option<u64> },
    /// The agent holds the tab, and the reservation stands until the popup is
    /// settled at the revision read here.
    Agent { revision: u64 },
    /// Paused or stale: no window opens.
    Refused,
}

#[cfg(target_os = "macos")]
pub(crate) fn popup_route(
    snapshot: Option<&crate::browser_workspace::Snapshot>,
    known_pane: bool,
) -> PopupRoute {
    use crate::browser_workspace::Mode;
    match snapshot {
        None if known_pane => PopupRoute::Person { revision: None },
        None => PopupRoute::Refused,
        Some(snapshot) if snapshot.mode == Mode::Human => PopupRoute::Person {
            revision: Some(snapshot.revision),
        },
        Some(snapshot) if snapshot.mode == Mode::Agent => PopupRoute::Agent {
            revision: snapshot.revision,
        },
        Some(_) => PopupRoute::Refused,
    }
}

/// A popup the opener's tab has let through. CEF is building it, and everything
/// about it is taken back through [`popup_aborted`] or [`popup_refused`] if it
/// does not become a tab.
#[cfg(target_os = "macos")]
pub(crate) struct AdmittedPopup {
    app: AppHandle,
    label: String,
    opener: String,
    url: tauri::Url,
    route: PopupRoute,
    owner: Option<String>,
    profile: Option<String>,
    reader: Option<String>,
}

#[cfg(target_os = "macos")]
impl AdmittedPopup {
    pub(crate) fn label(&self) -> &str {
        &self.label
    }

    pub(crate) fn app(&self) -> &AppHandle {
        &self.app
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn chromium_guest_scripts() -> Vec<String> {
    // BROWSER_CLOAK_JS is Wry-only; CEF handles context menus natively via BrowserContextMenuHandler.
    vec![browser_guest_script(BROWSER_RING_JS)]
}

/// Whether a page may open a window now. Chromium's own blocker is off, so its
/// rule stands here: a person's press opens one, and in a tab its agent holds so
/// does what the agent did there. A page that nobody pressed opens none.
#[cfg(target_os = "macos")]
fn opens_for_a_press(route: &PopupRoute, by_person: bool, opener: &str) -> bool {
    by_person || (matches!(route, PopupRoute::Agent { .. }) && spend_press(opener))
}

/// The gate `on_before_popup` asks. The address walks the same `browsable` every
/// other address does; about:blank is one of them already, and whatever the popup
/// moves to next meets `on_before_browse` on its own handler.
#[cfg(target_os = "macos")]
pub(crate) fn admit_popup(
    app: &AppHandle,
    opener: &str,
    url: &str,
    by_person: bool,
) -> Option<AdmittedPopup> {
    let url = browsable(if url.is_empty() {
        BROWSER_BLANK_URL
    } else {
        url
    })
    .ok()?;
    let state = app.state::<AppState>();
    let workspaces = &state.shell_runtime().browser_workspaces;
    let snapshot = workspaces.snapshot(opener).ok()?;
    let route = popup_route(snapshot.as_ref(), state.browser_panes().contains(opener));
    if !opens_for_a_press(&route, by_person, opener) {
        return None;
    }
    let owner = match route {
        PopupRoute::Person { .. } => None,
        PopupRoute::Agent { revision } => {
            let owner = workspaces.owner_of(opener).ok().flatten()?;
            if !workspaces.reserve_popup(opener, revision).unwrap_or(false) {
                return None;
            }
            Some(owner)
        }
        PopupRoute::Refused => {
            if let Some(snapshot) = snapshot {
                let _ = app.emit_to("main", "browser:workspace", snapshot);
            }
            return None;
        }
    };
    // Lock order born→reserved, the same as the claim.
    let label = reserve_label(&mut state.browser_born(), &mut state.browser_reserved());
    popup_labels()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(label.clone());
    let (profile, reader, agent) = state
        .browser_records()
        .get(opener)
        .map(|record| {
            (
                record.profile.clone(),
                record.reader.clone(),
                record.agent.clone(),
            )
        })
        .unwrap_or_else(|| (None, None, "Chromium (CEF native default)".to_string()));
    state.browser_records().insert(
        label.clone(),
        BrowserPaneRecord {
            profile: profile.clone(),
            reader: reader.clone(),
            agent,
            title: String::new(),
            nav: NavRecord::born(url.as_str() == BROWSER_BLANK_URL, std::time::Instant::now()),
        },
    );
    state.browser_urls().insert(label.clone(), url.to_string());
    Some(AdmittedPopup {
        app: app.clone(),
        label,
        opener: opener.to_string(),
        url,
        route,
        owner,
        profile,
        reader,
    })
}

/// The reserved labels that name a popup CEF is building or has built, rather
/// than an open the window has yet to make.
#[cfg(target_os = "macos")]
fn popup_labels() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static LABELS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    LABELS.get_or_init(Default::default)
}

#[cfg(target_os = "macos")]
fn take_popup_label(label: &str) -> bool {
    popup_labels()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(label)
}

#[cfg(target_os = "macos")]
fn forget_popup_label(state: &AppState, label: &str) {
    take_popup_label(label);
    state.browser_reserved().remove(label);
    state.browser_urls().remove(label);
    state.browser_records().remove(label);
}

/// CEF gave up on a popup it had been allowed to build.
#[cfg(target_os = "macos")]
pub(crate) fn popup_aborted(app: &AppHandle, opener: &str, label: &str) {
    let state = app.state::<AppState>();
    forget_popup_label(&state, label);
    let _ = state
        .shell_runtime()
        .browser_workspaces
        .release_popup(opener);
}

/// A popup that exists no longer has anywhere to go; the caller closed it.
#[cfg(target_os = "macos")]
pub(crate) fn popup_refused(popup: AdmittedPopup) {
    let state = popup.app.state::<AppState>();
    forget_popup_label(&state, &popup.label);
    let _ = state
        .shell_runtime()
        .browser_workspaces
        .release_popup(&popup.opener);
}

/// The popup is a pane now. The person's goes to the window at once and its first
/// request goes with it. The agent's is settled first, deferred off this CEF
/// callback like every agent popup, at the revision captured when it was admitted,
/// and its first request waits for that verdict.
#[cfg(target_os = "macos")]
pub(crate) fn popup_born(
    popup: AdmittedPopup,
    first_request: std::sync::Arc<crate::chromium_browser::FirstRequest>,
) {
    let app = popup.app.clone();
    let label = popup.label.clone();
    claim_popup_or_close_it(&app, &label);
    match popup.route {
        PopupRoute::Agent { revision } => settle_agent_popup(popup, revision, first_request),
        PopupRoute::Person { revision } => {
            let _ = app.emit_to(
                "main",
                "browser:popup-open",
                popup_born_event(&popup, None, revision),
            );
            first_request.open();
        }
        PopupRoute::Refused => {
            first_request.refuse();
            close_unclaimed_popup(&app, &label);
        }
    }
}

#[cfg(target_os = "macos")]
fn popup_born_event(
    popup: &AdmittedPopup,
    term: Option<u32>,
    revision: Option<u64>,
) -> BrowserPopupBorn {
    BrowserPopupBorn {
        label: popup.label.clone(),
        url: popup.url.to_string(),
        popup: true,
        opener: popup.opener.clone(),
        term,
        revision,
        profile: popup.profile.clone(),
        reader: popup.reader.clone(),
    }
}

/// Whether a settled agent popup becomes a work browser. A page can close its popup
/// before this runs, and a work browser registered for a dead pane has no tab to
/// claim it and no deadline to clear it: it would hold a place under the cap.
#[cfg(target_os = "macos")]
fn agent_popup_stays(settled: &Result<bool, String>, stands: bool) -> bool {
    matches!(settled, Ok(true)) && stands
}

#[cfg(target_os = "macos")]
fn settle_agent_popup(
    popup: AdmittedPopup,
    revision: u64,
    first_request: std::sync::Arc<crate::chromium_browser::FirstRequest>,
) {
    let app = popup.app.clone();
    tauri::async_runtime::spawn(async move {
        let queued = app.clone();
        let _ = app.run_on_main_thread(move || {
            let state = queued.state::<AppState>();
            let workspaces = &state.shell_runtime().browser_workspaces;
            // The opener's page gained a window its agent has not seen, so its
            // look is spent as with any popup; a pause or a newer revision ends it.
            let settled = workspaces.with_agent_popup(&popup.opener, revision, || Ok(()));
            if matches!(settled, Ok(true) | Err(_)) {
                forget_workspace_observation(&popup.opener);
            }
            if let Ok(Some(snapshot)) = workspaces.snapshot(&popup.opener) {
                let _ = queued.emit_to("main", "browser:workspace", snapshot);
            }
            let owner = popup.owner.as_deref();
            let stands = BrowserPane::new(&queued, popup.label.clone()).stands_here();
            let adopted = agent_popup_stays(&settled, stands)
                && workspaces.register_agents(&popup.label, owner).is_ok();
            if !adopted {
                first_request.refuse();
                close_unclaimed_popup(&queued, &popup.label);
                return;
            }
            note_new_tab(&popup.opener, &popup.label);
            keep_awake(&queued, &popup.label);
            let term = owner.and_then(crate::hooks::term_of_pane_key);
            let _ = queued.emit_to(
                "main",
                "browser:agent-open",
                popup_born_event(&popup, term, None),
            );
            first_request.open();
        });
    });
}

/// A built popup is hidden and still running its page. If no tab ever claims it,
/// nobody could see or close it.
#[cfg(target_os = "macos")]
fn claim_popup_or_close_it(app: &AppHandle, label: &str) {
    let app = app.clone();
    let label = label.to_string();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(POPUP_CLAIM_DEADLINE).await;
        let queued = app.clone();
        let _ = app.run_on_main_thread(move || {
            if queued
                .state::<AppState>()
                .browser_reserved()
                .contains(&label)
            {
                close_unclaimed_popup(&queued, &label);
            }
        });
    });
}

#[cfg(target_os = "macos")]
fn close_unclaimed_popup(app: &AppHandle, label: &str) {
    let state = app.state::<AppState>();
    let _ = BrowserPane::new(app, label.to_string()).close();
    forget_popup_label(&state, label);
    state.browser_panes().remove(label);
    forget_workspace_observation(label);
    let _ = state.shell_runtime().browser_workspaces.remove(label);
}

/// A page ran `window.close()`, and CEF has already begun taking its browser down.
/// The same bookkeeping as [`close_native_browser`], minus the close itself.
#[cfg(target_os = "macos")]
pub(crate) fn pane_closed_by_its_page(app: &AppHandle, label: &str) {
    let state = app.state::<AppState>();
    let revision = close_revision(&state, label).ok();
    let workspaces = &state.shell_runtime().browser_workspaces;
    let notify_app = app.clone();
    let closing = workspaces
        .begin_close(label, None)
        .ok()
        .flatten()
        .map(|closing| {
            closing.notifying(move |snapshot| {
                let _ = notify_app.emit_to("main", "browser:workspace", snapshot);
            })
        });
    forget_popup_label(&state, label);
    state.browser_panes().remove(label);
    forget_workspace_observation(label);
    let _ = workspaces.remove(label);
    if let Some(revision) = revision {
        let _ = workspaces.confirm_closed(label, revision);
    }
    if let Some(closing) = closing {
        closing.finish();
    }
    let _ = app.emit_to(
        "main",
        "browser:page-closed",
        BrowserPageClosed {
            label: label.to_string(),
        },
    );
}

#[cfg(target_os = "macos")]
fn adopt_chromium_popup(
    app: &AppHandle,
    state: &AppState,
    label: String,
    managed: bool,
) -> Result<String, String> {
    if managed {
        let level = load_settings_resilient(state.settings())
            .document
            .browser
            .default_zoom_level;
        let pane = BrowserPane::new(app, label.clone());
        if let Err(error) = initialize_workspace_zoom(&pane, zoom_level_to_scale(level)) {
            // Its reservation is spent, so neither the deadline nor a tab would
            // ever come back for the hidden browser.
            close_unclaimed_popup(app, &label);
            return Err(error.to_string());
        }
    }
    Ok(label)
}

#[tauri::command]
pub(crate) async fn browser_navigate(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
    url: String,
    expected_revision: Option<u64>,
) -> Result<(), String> {
    from_the_main_webview(&webview)?;
    let operation =
        super::browser_workspace::begin_person_control(&app, &state, &label, expected_revision)?;
    let result = async {
        let parsed = browsable(&url)?;
        let pane = browser_pane_of(&app, &state, &label)?;
        state
            .browser_urls()
            .insert(label.clone(), parsed.to_string());
        navigate_known(&app, &pane, &label, parsed, Default::default())?
            .taken()
            .await
            .map_err(String::from)
    }
    .await;
    super::browser_workspace::finish_person_control(operation, result)
}

/// Back and forward are the page's own history walked in place — the webview
/// keeps the stack, and `history.go` is how an embedder asks without keeping
/// a second copy that could drift from the real one.
#[tauri::command(async)]
pub(crate) fn browser_history(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
    delta: i32,
    expected_revision: Option<u64>,
) -> Result<(), String> {
    from_the_main_webview(&webview)?;
    let operation =
        super::browser_workspace::begin_person_control(&app, &state, &label, expected_revision)?;
    let result = (|| {
        let pane = browser_pane_of(&app, &state, &label)?;
        #[cfg(target_os = "macos")]
        match delta {
            -1 => return pane.go_back(),
            0 => return pane.reload(),
            1 => return pane.go_forward(),
            _ => {}
        }
        pane.eval(format!("history.go({delta})"))
            .map_err(|error| error.to_string())
    })();
    super::browser_workspace::finish_person_control(operation, result)
}

#[tauri::command(async)]
pub(crate) fn browser_reload(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
    expected_revision: Option<u64>,
) -> Result<(), String> {
    from_the_main_webview(&webview)?;
    let operation =
        super::browser_workspace::begin_person_control(&app, &state, &label, expected_revision)?;
    let result = (|| {
        browser_pane_of(&app, &state, &label)?
            .reload()
            .map_err(|error| error.to_string())
    })();
    super::browser_workspace::finish_person_control(operation, result)
}

/// The reload button while the page still loads — Orca's same button stops
/// instead (`browserTab.loading ? webview.stop()`).
#[tauri::command(async)]
pub(crate) fn browser_stop(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
    expected_revision: Option<u64>,
) -> Result<(), String> {
    from_the_main_webview(&webview)?;
    let operation =
        super::browser_workspace::begin_person_control(&app, &state, &label, expected_revision)?;
    let result = (|| {
        let pane = browser_pane_of(&app, &state, &label)?;
        #[cfg(target_os = "macos")]
        return pane.stop();
        #[cfg(not(target_os = "macos"))]
        pane.eval("window.stop()")
            .map_err(|error| error.to_string())
    })();
    super::browser_workspace::finish_person_control(operation, result)
}

/// What a watch placement dresses the shield in (t-66513): the shield's own
/// dress where it stands — a Chromium pane on macOS — and elsewhere anything
/// at all, since a pane without a shield only hears that the person watches,
/// and refuses it: watching there is the snapshots'.
#[cfg(target_os = "macos")]
type WatchDress = crate::chromium_browser::shield::Dress;
#[cfg(not(target_os = "macos"))]
type WatchDress = serde::de::IgnoredAny;

/// A watch placement on a pane no shield can stand over (t-66513).
pub(crate) const WATCH_UNSUPPORTED: &str =
    "workspace_watch_unsupported: 이 브라우저 판은 실시간 관전을 지원하지 않습니다";

/// Where the pane sits and whether it may be seen — ONE command, because the
/// two answers race as two: a hide that lost the queue to an older show put
/// the page back on top of a dialog (gpt-sol review of 1-fy, finding 8). A
/// native view does not follow CSS, so this command IS its layout engine.
/// `watch` asks to show the pane for the person's eyes only, under the shield
/// it dresses (t-66513).
#[tauri::command(async)]
#[allow(clippy::too_many_arguments)] // Tauri command arguments are the public IPC wire.
pub(crate) fn browser_place(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    shown: bool,
    watch: Option<WatchDress>,
) -> Result<(), String> {
    from_the_main_webview(&webview)?;
    let pane = browser_pane_of(&app, &state, &label)?;
    let revision = match state.shell_runtime().browser_workspaces.snapshot(&label) {
        Ok(snapshot) => snapshot.map(|snapshot| snapshot.revision),
        Err(error) => {
            let _ = hide_browser_pane(&pane, &webview);
            return Err(error);
        }
    };
    if !shown {
        return hide_browser_pane(&pane, &webview);
    }
    #[cfg(target_os = "macos")]
    let watch = match watch.map(WatchDress::checked).transpose() {
        Ok(watch) => watch,
        Err(error) => {
            hide_browser_pane(&pane, &webview)?;
            return Err(error);
        }
    };
    place_native_browser(
        &app,
        &pane,
        &webview,
        &label,
        [x, y, width, height],
        shown,
        watch,
        revision,
    )
}

#[allow(clippy::too_many_arguments)] // The placement's whole question, in one native operation.
fn place_native_browser(
    app: &AppHandle,
    pane: &BrowserPane,
    main_webview: &tauri::Webview,
    label: &str,
    bounds: [f64; 4],
    shown: bool,
    watch: Option<WatchDress>,
    revision: Option<u64>,
) -> Result<(), String> {
    let size_limit = f64::from(zerocode_core::agent_browser::VIEWPORT_MAX);
    if bounds.iter().any(|value| !value.is_finite())
        || bounds[2] < 1.0
        || bounds[3] < 1.0
        || (revision.is_some() && (bounds[2] > size_limit || bounds[3] > size_limit))
    {
        let hidden = hide_browser_pane(pane, main_webview);
        if !shown {
            return hidden;
        }
        hidden?;
        return Err(
            "workspace_bounds_invalid: 브라우저 크기가 허용 범위를 벗어났습니다".to_string(),
        );
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (app, label);
        pane.place(bounds, shown, watch, revision, main_webview.clone())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let watching = watch.is_some();
        #[cfg(not(target_os = "windows"))]
        {
            let state = app.state::<AppState>();
            let _ = (main_webview, revision);
            if watching {
                let _ = pane.hide();
                return Err(WATCH_UNSUPPORTED.to_string());
            }
            if state
                .shell_runtime()
                .browser_workspaces
                .snapshot(label)?
                .is_some()
            {
                let _ = pane.hide();
                return Err("workspace_platform_unsupported: 이 플랫폼은 안전한 작업 브라우저 배치를 지원하지 않습니다".to_string());
            }
            pane.set_position(tauri::LogicalPosition::new(bounds[0], bounds[1]))
                .map_err(|error| error.to_string())?;
            pane.set_size(tauri::LogicalSize::new(bounds[2], bounds[3]))
                .map_err(|error| error.to_string())?;
            if shown { pane.show() } else { pane.hide() }.map_err(|error| error.to_string())
        }
        #[cfg(target_os = "windows")]
        {
            let app = app.clone();
            let label = label.to_string();
            let main_webview = main_webview.clone();
            let (answer, read) = std::sync::mpsc::sync_channel(1);
            let scale = pane
                .window()
                .scale_factor()
                .map_err(|error| error.to_string())?;
            pane.with_webview(move |platform| {
                let result = (|| {
                    let (controller, container, owned) = {
                        let controller = platform.controller();
                        let mut container = windows::Win32::Foundation::HWND::default();
                        unsafe {
                            controller
                                .ParentWindow(&mut container)
                                .map_err(|error| error.to_string())?;
                        }
                        let owned = native_container_holds_focus(container);
                        unsafe {
                            controller
                                .SetIsVisible(false)
                                .map_err(|error| error.to_string())?;
                        }
                        set_native_container_shown(container, false)?;
                        (controller, container, owned)
                    };
                    let mut displayed = false;
                    let result = app
                        .state::<AppState>()
                        .shell_runtime()
                        .browser_workspaces
                        .with_placement(&label, revision, watching, |placement| {
                            // No shield stands over this engine's pane: it is
                            // shown for the person's hand alone.
                            let allowed = placement == crate::browser_workspace::Placement::Control;
                            let visible = shown && allowed;
                            unsafe {
                                displayed = visible;
                                let left = (bounds[0] * scale).round() as i32;
                                let top = (bounds[1] * scale).round() as i32;
                                let width = ((bounds[0] + bounds[2]) * scale).round() as i32 - left;
                                let height = ((bounds[1] + bounds[3]) * scale).round() as i32 - top;
                                windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                                    container,
                                    None,
                                    left,
                                    top,
                                    width,
                                    height,
                                    windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE
                                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
                                )
                                .map_err(|error| error.to_string())?;
                                controller
                                    .SetBounds(windows::Win32::Foundation::RECT {
                                        left: 0,
                                        top: 0,
                                        right: width,
                                        bottom: height,
                                    })
                                    .map_err(|error| error.to_string())?;
                                if visible {
                                    set_native_container_shown(container, true)?;
                                    controller
                                        .SetIsVisible(true)
                                        .map_err(|error| error.to_string())?;
                                }
                            }
                            if shown && placement == crate::browser_workspace::Placement::Watch {
                                return Err(WATCH_UNSUPPORTED.to_string());
                            }
                            if shown && !allowed {
                                return Err(
                                    "workspace_paused: 직접 조작은 제어권 전환 후 가능합니다"
                                        .to_string(),
                                );
                            }
                            Ok(())
                        });
                    if (!displayed || result.is_err()) && owned {
                        let _ = main_webview.set_focus();
                    }
                    result
                })();
                let _ = answer.send(result);
            })
            .map_err(|error| error.to_string())?;
            read.recv_timeout(BROWSER_CALLBACK_DEADLINE).map_err(|_| {
                "workspace_native_timeout: 브라우저 배치 응답 시간이 지났습니다".to_string()
            })?
        }
    }
}

/// Return the keyboard only when the hidden native view was receiving it.
pub(super) fn hide_browser_pane(
    pane: &BrowserPane,
    main_webview: &tauri::Webview,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        pane.hide(main_webview.clone())
    }
    #[cfg(target_os = "windows")]
    {
        let main_webview = main_webview.clone();
        let (answer, read) = std::sync::mpsc::sync_channel(1);
        pane.with_webview(move |platform| {
            let controller = platform.controller();
            let mut container = windows::Win32::Foundation::HWND::default();
            let parent = unsafe { controller.ParentWindow(&mut container) };
            let owned = parent.is_ok() && native_container_holds_focus(container);
            let hidden = unsafe { controller.SetIsVisible(false) }
                .and(parent)
                .map_err(|error| error.to_string())
                .and_then(|()| set_native_container_shown(container, false));
            if owned {
                let _ = main_webview.set_focus();
            }
            let _ = answer.send(hidden);
        })
        .map_err(|error| error.to_string())?;
        read.recv_timeout(BROWSER_CALLBACK_DEADLINE)
            .map_err(|error| format!("browser hide timed out: {error}"))?
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = main_webview;
        pane.hide().map_err(|error| error.to_string())
    }
}

#[cfg(target_os = "windows")]
fn set_native_container_shown(
    container: windows::Win32::Foundation::HWND,
    shown: bool,
) -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::{
        SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
        SetWindowPos,
    };
    let visibility = if shown {
        SWP_SHOWWINDOW
    } else {
        SWP_HIDEWINDOW
    };
    unsafe {
        SetWindowPos(
            container,
            None,
            0,
            0,
            0,
            0,
            visibility | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
        )
    }
    .map_err(|error| error.to_string())
}

#[cfg(target_os = "windows")]
fn native_container_holds_focus(container: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
    use windows::Win32::UI::WindowsAndMessaging::IsChild;
    let focus = unsafe { GetFocus() };
    !focus.is_invalid() && (focus == container || unsafe { IsChild(container, focus) }.as_bool())
}

/// Orca's "Open browser devtools" — the engine's inspector on the guest
/// page, from the toolbar and the context menu alike. The `devtools` cargo
/// feature exists for exactly this button's release build.
///
/// A TOGGLE, not an open: on macOS the inspector docks INTO this window and
/// reflows everything under it, and a button that can only open is a door
/// with no way back — the whole window "깨짐" until the inspector is closed
/// from chrome the person may not even see (live report 2026-08-14 #63).
/// The same button closing it is the exit.
#[tauri::command(async)]
pub(crate) fn browser_devtools(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
    expected_revision: Option<u64>,
) -> Result<(), String> {
    from_the_main_webview(&webview)?;
    let operation =
        super::browser_workspace::begin_person_control(&app, &state, &label, expected_revision)?;
    let result = (|| {
        let pane = browser_pane_of(&app, &state, &label)?;
        #[cfg(target_os = "macos")]
        return pane.toggle_devtools();
        #[cfg(not(target_os = "macos"))]
        {
            if pane.is_devtools_open() {
                pane.close_devtools();
            } else {
                pane.open_devtools();
            }
            Ok(())
        }
    })();
    super::browser_workspace::finish_person_control(operation, result)
}

/// Find on the page (1-g32/1-g33): install the highlighter if needed, run it,
/// and read back `{count,index}` over the same eval-callback channel the grab
/// tools use. A count of 0 means nothing matched.
#[expect(
    clippy::too_many_arguments,
    reason = "Tauri command arguments are the IPC contract"
)]
#[tauri::command]
pub(crate) async fn browser_find(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
    query: String,
    forward: bool,
    match_case: bool,
    expected_revision: Option<u64>,
) -> Result<Option<serde_json::Value>, String> {
    from_the_main_webview(&webview)?;
    let operation =
        super::browser_workspace::begin_person_control(&app, &state, &label, expected_revision)?;
    let result = async {
        automate_find(&app, &state, &label, &query, forward, match_case)
            .await
            .map_err(String::from)
    }
    .await;
    super::browser_workspace::finish_person_control(operation, result)
}

/// The one find executor — the window's toolbar and the door's `find` are
/// its two callers (the two-callers rule of the automation surface).
pub(crate) async fn automate_find(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    query: &str,
    forward: bool,
    match_case: bool,
) -> Result<Option<serde_json::Value>, BrowserRefusal> {
    send_after_checks(
        Ok(()),
        || browser_pane_of(app, state, label),
        |(), pane| async move {
            let needle = serde_json::to_string(query).unwrap_or_else(|_| "\"\"".to_string());
            let fwd = if forward { "true" } else { "false" };
            let cased = if match_case { "true" } else { "false" };
            let script = format!(
                "(function(){{{install}; if(!{needle})return JSON.stringify({{count:0,index:0}});          return JSON.stringify(window.__zerocodeFind.run({needle},{fwd},{cased}));}})()",
                install = BROWSER_FIND_INSTALL,
            );
            let parsed = page_json(&pane, script, BROWSER_CALLBACK_DEADLINE).await?;
            Ok::<_, String>(find_tally(&parsed))
        },
    )
    .await
}

/// The find answer as the host builds it: two whole numbers and nothing
/// else. The installer keeps a `window.__zerocodeFind` it finds already
/// there, so a page can pre-seed one whose `run` answers any object it likes
/// — an order in an extra field would reach the agent as the host's own
/// answer (review t-3717 A-1). Only `count` and `index` cross, rebuilt here;
/// anything else, or a non-number, is no answer at all.
pub(crate) fn find_tally(answer: &serde_json::Value) -> Option<serde_json::Value> {
    let count = answer.get("count")?.as_u64()?;
    let index = answer.get("index")?.as_u64()?;
    Some(serde_json::json!({ "count": count, "index": index }))
}

/// `find --count`: how often the words stand in what the page shows — the
/// text `read` answers, so a phrase a link or a line of the source splits is
/// one phrase, and words the page folds away are not there. It only reads: a
/// walk asks between its presses, where a highlight would replace the text
/// nodes a page writes into later, and a scroll would move the screen the
/// next look numbers.
const BROWSER_COUNT_BODY: &str = r#"
const fold = (words) => String(words || "").replace(/\s+/g, " ").toLowerCase();
const asked = fold(request.text).trim();
let count = 0;
if (asked) for (const text of zcShown(document.body || document.documentElement)) count += fold(text).split(asked).length - 1;
return zcEncode({ ok: true, value: { count, index: 0 } });
"#;

pub(crate) async fn automate_count(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    text: &str,
) -> Result<Option<serde_json::Value>, BrowserRefusal> {
    send_after_checks(
        Ok(()),
        || browser_pane_of(app, state, label),
        |(), pane| async move {
            let request = serde_json::json!({ "text": text });
            let script = automation_script(&request, BROWSER_COUNT_BODY);
            let reply = page_json(&pane, script, BROWSER_CALLBACK_DEADLINE).await?;
            Ok::<_, String>(find_tally(&page_value(reply)?))
        },
    )
    .await
}

#[tauri::command(async)]
pub(crate) fn browser_find_clear(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
    expected_revision: Option<u64>,
) -> Result<(), String> {
    from_the_main_webview(&webview)?;
    let operation =
        super::browser_workspace::begin_person_control(&app, &state, &label, expected_revision)?;
    let result = (|| {
        let pane = browser_pane_of(&app, &state, &label)?;
        pane.eval("(function(){if(window.__zerocodeFind)window.__zerocodeFind.clear();var s=window.getSelection&&window.getSelection();if(s)s.removeAllRanges();})()")
                .map_err(|error| error.to_string())
    })();
    super::browser_workspace::finish_person_control(operation, result)
}

/// The page's zoom, as a factor. The ladder of steps lives in the window —
/// Chrome's own — and this end only refuses what no ladder says: a factor
/// outside [0.25, 5] is not a page anyone meant to read.
#[tauri::command(async)]
pub(crate) fn browser_zoom(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
    scale: f64,
    expected_revision: Option<u64>,
) -> Result<(), String> {
    from_the_main_webview(&webview)?;
    let operation =
        super::browser_workspace::begin_person_control(&app, &state, &label, expected_revision)?;
    let result = (|| {
        if !(0.25..=5.0).contains(&scale) {
            return Err("확대 범위를 벗어났습니다".to_string());
        }
        browser_pane_of(&app, &state, &label)?
            .set_zoom(scale)
            .map_err(|error| error.to_string())
    })();
    super::browser_workspace::finish_person_control(operation, result)
}

/// Scroll the page — to a selector's middle, to the top or the bottom, or
/// by a delta — and answer where it stands afterwards. A page with nowhere to
/// go keeps its content in a box or a frame, and that is scrolled instead.
pub(crate) async fn automate_scroll(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    target: &zerocode_core::agent_browser::ScrollTarget,
) -> Result<(i64, i64), BrowserRefusal> {
    send_after_checks(
        scroll_request(target),
        || browser_pane_of(app, state, label),
        |request, pane| async move {
            let script = automation_script(&request, BROWSER_SCROLL_BODY);
            let reply = page_json(&pane, script, BROWSER_CALLBACK_DEADLINE).await?;
            let value = input_value(reply)?;
            let axis = |name: &str| {
                value
                    .get(name)
                    .and_then(serde_json::Value::as_i64)
                    .ok_or_else(|| "스크롤 좌표를 읽을 수 없습니다".to_string())
            };
            Ok::<_, BrowserRefusal>((axis("x")?, axis("y")?))
        },
    )
    .await
}

pub(crate) fn scroll_request(
    target: &zerocode_core::agent_browser::ScrollTarget,
) -> Result<serde_json::Value, String> {
    use zerocode_core::agent_browser::ScrollTarget;
    Ok(match target {
        ScrollTarget::Top => serde_json::json!({ "kind": "top" }),
        ScrollTarget::Bottom => serde_json::json!({ "kind": "bottom" }),
        ScrollTarget::PageUp | ScrollTarget::PageDown => serde_json::json!({
            "kind": "page",
            "direction": if matches!(target, ScrollTarget::PageUp) { "up" } else { "down" },
            "pagePercent": zerocode_core::agent_browser::BROWSER_SCROLL_PAGE_PERCENT,
        }),
        ScrollTarget::By(dx, dy) => serde_json::json!({ "kind": "by", "dx": dx, "dy": dy }),
        ScrollTarget::Selector(selector) => {
            checked_selector(selector)?;
            serde_json::json!({ "kind": "selector", "selector": selector })
        }
    })
}

const BROWSER_SCROLL_BODY: &str = r#"
if (request.kind === "selector") {
  const selected = zcSelect(request.selector);
  if (selected.code) return zcFail(selected.code);
  selected.element.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
  return zcEncode({ ok: true, value: { x: Math.round(window.scrollX), y: Math.round(window.scrollY) } });
}
// The page moves, or — when it has nowhere to go that way — what a wheel over
// the middle of the screen would move: a box of it, or a frame's own page.
const sideways = request.kind === "by" && !Number(request.dy);
const goes = (el) => (sideways ? el.scrollWidth - el.clientWidth : el.scrollHeight - el.clientHeight) > 1;
const page = document.scrollingElement || document.documentElement;
let box = null;
for (let el = goes(page) ? null : zcHit(window.innerWidth / 2, window.innerHeight / 2); el && !box; el = zcAround(el)) {
  const wheeled = el === el.ownerDocument.scrollingElement || /^(auto|scroll|overlay)$/.test(getComputedStyle(el)[sideways ? "overflowX" : "overflowY"]);
  if (wheeled && goes(el)) box = el;
}
const at = box || window;
if (request.kind === "top") {
  at.scrollTo({ top: 0, left: 0, behavior: "instant" });
} else if (request.kind === "bottom") {
  const body = document.body ? document.body.scrollHeight : 0;
  at.scrollTo({ top: box ? box.scrollHeight : Math.max(document.documentElement.scrollHeight, body), left: 0, behavior: "instant" });
} else if (request.kind === "page") {
  const direction = request.direction === "up" ? -1 : 1;
  at.scrollBy({ top: direction * Math.max(1, Math.floor((box ? box.clientHeight : window.innerHeight) * request.pagePercent / 100)), behavior: "instant" });
} else {
  at.scrollBy({ left: Number(request.dx) || 0, top: Number(request.dy) || 0, behavior: "instant" });
}
return zcEncode({ ok: true, value: { x: Math.round(box ? box.scrollLeft : window.scrollX), y: Math.round(box ? box.scrollTop : window.scrollY) } });
"#;

/// The door's budget for a fact the WINDOW makes true — a pane appearing
/// after `browser:agent-open`, leaving after `browser:agent-close`. Seven
/// seconds: the same room `wait` keeps under the bridge's ten.
pub(crate) const BROWSER_DOOR_BUDGET: Duration = Duration::from_millis(BROWSER_WAIT_MAX_MS);

/// Wait for `seen` inside `budget`, polling every `poll`. `false` is not a
/// failure: the window is still at it, and the answer says 「아직」 (design
/// rule 4 — every verb answers inside the budget).
pub(crate) async fn wait_until(
    budget: Duration,
    poll: Duration,
    mut seen: impl FnMut() -> bool,
) -> bool {
    let deadline = tokio::time::Instant::now() + budget;
    loop {
        if seen() {
            return true;
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return false;
        }
        tokio::time::sleep(poll.min(remaining)).await;
    }
}

/// `open`'s answer: the label, opened — or the label, still opening.
pub(crate) fn open_answer(label: &str, opened: bool) -> String {
    if opened {
        format!(
            "{}{label}\n",
            zerocode_core::agent_browser::BROWSER_OPENED_PREFIX
        )
    } else {
        format!("아직 여는 중 {label} — `zerocode-browser tabs`가 말해 줍니다\n")
    }
}

/// `close`'s answer: gone — or still closing.
pub(crate) fn close_answer(label: &str, closed: bool) -> String {
    // A settle-later press no look finished goes with its pane, and says so
    // (t-9712): no settle is dropped without a word.
    let unheard = take_held_settle(label)
        .map(|_| format!(" ({})", settle_unheard_fact()))
        .unwrap_or_default();
    if closed {
        format!("닫힘 {label}{unheard}\n")
    } else {
        format!("아직 닫는 중 {label}{unheard} — `zerocode-browser tabs`가 말해 줍니다\n")
    }
}

/// The page-side half of `diagnose`: the ring's document status and counts
/// (only the top rows cross), the visible words of the table, a visible
/// password field, and whether the page's CSP refuses `eval` — probed with
/// `Function`, which the same directive governs.
const BROWSER_DIAGNOSE_FACTS: &str = r#"
const ring = window.__GUEST_STATE__?.ring;
const take = (kind, options) => (ring && typeof ring.take === "function" ? ring.take(kind, 0, options) : null);
const rows = (held) => (held && Array.isArray(held.entries) ? held.entries : []);
const failed = rows(take("network", { failed: true, budget: 4000000 }));
const errorRows = rows(take("console", { level: "error", budget: 4000000 }))
  .concat(rows(take("errors", { budget: 4000000 })));
const lower = (value) => String(value || "").toLowerCase();
const text = lower(document.body && document.body.innerText).slice(0, 20000);
const title = lower(document.title);
const unsupported = request.unsupported.find((word) => text.includes(lower(word)) || title.includes(lower(word))) || null;
const login = request.login.find((word) => title.includes(lower(word))) || null;
let password = false;
try {
  const field = document.querySelector('input[type="password"]');
  password = !!field && zcVisible(field);
} catch (_) {}
let evalBlocked = false;
try { new Function("return 1")(); } catch (_) { evalBlocked = true; }
return zcEncode({ ok: true, value: {
  ring: !!ring,
  document: ring ? ring.document : null,
  failedCount: failed.length,
  failedTop: failed.slice(-request.top),
  errorCount: errorRows.length,
  errorTop: errorRows.slice(-request.top).map((row) => String(row.text || "")),
  unsupported, login, password, evalBlocked,
} });
"#;

pub(crate) fn diagnose_facts_script() -> String {
    automation_script(
        &serde_json::json!({
            "unsupported": UNSUPPORTED_BROWSER_WORDS,
            "login": LOGIN_WORDS,
            "top": DIAGNOSE_TOP,
        }),
        &browser_guest_script(BROWSER_DIAGNOSE_FACTS),
    )
}

/// Why a page is not working, as facts: the record by the clock, the ring's
/// counts, the page's words. The verdict is `browser_diagnose::diagnosis`.
pub(crate) async fn automate_diagnose(
    app: &AppHandle,
    state: &AppState,
    label: &str,
) -> Result<PageFacts, String> {
    let pane = browser_pane_of(app, state, label)?;
    let now = std::time::Instant::now();
    let record = state.browser_records().get(label).cloned();
    let url = state
        .browser_urls()
        .get(label)
        .map(|url| scrub_url_credentials(url))
        .unwrap_or_default();
    let reply = page_json(&pane, diagnose_facts_script(), BROWSER_CALLBACK_DEADLINE).await?;
    let value = sanitize_eval_value(page_value(reply)?, 0);
    let text = |held: &serde_json::Value, name: &str| {
        held.get(name)
            .and_then(serde_json::Value::as_str)
            .map(|word| terminal_safe(word, BROWSER_TITLE_CAP))
    };
    let count = |name: &str| {
        value
            .get(name)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as usize
    };
    let status_of = |held: &serde_json::Value| {
        held.get("status")
            .and_then(serde_json::Value::as_u64)
            .filter(|status| *status > 0)
            .and_then(|status| u16::try_from(status).ok())
    };
    let document = value
        .get("document")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let failed_top = value
        .get("failedTop")
        .and_then(serde_json::Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|row| FailedRequest {
                    method: text(row, "method").unwrap_or_default(),
                    status: status_of(row),
                    url: text(row, "url").unwrap_or_default(),
                    error: text(row, "error"),
                })
                .collect()
        })
        .unwrap_or_default();
    let console_top = value
        .get("errorTop")
        .and_then(serde_json::Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row.as_str())
                .map(|row| terminal_safe(row, BROWSER_TITLE_CAP))
                .collect()
        })
        .unwrap_or_default();
    let flag = |name: &str| {
        value
            .get(name)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    };
    Ok(PageFacts {
        label: label.to_string(),
        url,
        nav: record
            .as_ref()
            .map_or(NavState::Loading, |record| record.nav.observed(now))
            .word()
            .to_string(),
        loading_secs: record
            .as_ref()
            .and_then(|record| record.nav.standing_for(now))
            .map(|stood| stood.as_secs()),
        engine_failure: record
            .as_ref()
            .and_then(|record| record.nav.engine_failure())
            .map(str::to_string),
        document_status: status_of(&document),
        document_type: text(&document, "type"),
        user_agent: record
            .as_ref()
            .map(|record| record.agent.clone())
            .unwrap_or_default(),
        profile: record.as_ref().and_then(|record| record.profile.clone()),
        failed_requests: count("failedCount"),
        failed_top,
        console_errors: count("errorCount"),
        console_top,
        eval_blocked_by_csp: flag("evalBlocked"),
        unsupported_browser_word: text(&value, "unsupported"),
        login_word: text(&value, "login"),
        password_field: flag("password"),
        ring_present: flag("ring"),
    })
}

/// Evaluate one synchronous expression in the pane's page and return its
/// JSON value: the logged-in pane's own JS world, reached through CEF's
/// DevTools on macOS and wry's eval elsewhere.
#[tauri::command]
pub(crate) async fn browser_eval(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
    expression: String,
    expected_revision: Option<u64>,
) -> Result<serde_json::Value, String> {
    from_the_main_webview(&webview)?;
    let operation =
        super::browser_workspace::begin_person_control(&app, &state, &label, expected_revision)?;
    let result = async {
        automate_eval(&app, &state, &label, &expression)
            .await
            .map_err(String::from)
    }
    .await;
    super::browser_workspace::finish_person_control(operation, result)
}

pub(crate) async fn automate_eval(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    expression: &str,
) -> Result<serde_json::Value, BrowserRefusal> {
    send_after_checks(
        checked_expression(expression),
        || browser_pane_of(app, state, label),
        |(), pane| async move {
            let script = eval_script(expression, &inlined_eval_body(expression));
            let reply = page_json(&pane, script, BROWSER_CALLBACK_DEADLINE)
                .await
                .map_err(inlined_eval_failure)?;
            Ok::<_, String>(sanitize_eval_value(page_value(reply)?, 0))
        },
    )
    .await
}

/// The expression INLINED into the privileged script (§2.4).
///
/// The engine's own evaluation runs past the page's Content-Security-Policy,
/// but an indirect page-side eval of the expression string inside it is the PAGE's
/// eval and dies on a CSP without `unsafe-eval` — X, GitLab and most modern
/// sites, where every `eval` answered `evaluation_failed`. Written into the
/// expression is the privileged script's own text. A newline on each side
/// so a trailing `//` comment cannot eat the closing paren; the async
/// refusal, the `undefined` marker and `zcEncode`'s caps are unchanged.
pub(crate) fn inlined_eval_body(expression: &str) -> String {
    format!(
        "const value = (\n{expression}\n);\n\
         if (value && typeof value.then === \"function\") return zcFail(\"async_value\");\n\
         const held = value === undefined ? {{ type: \"undefined\" }} : value;\n\
         return zcEncode({{ ok: true, value: held }});"
    )
}

/// Inlined, a syntax error is the whole script's: the engine answers with
/// nothing (wry hands the callback an empty string) or with nothing in time,
/// so those rungs of the ladder now say what happened. The engine's own
/// words are still never formatted — the payload may hold a credential.
pub(crate) const EVAL_NOT_ACCEPTED: &str = "식이 문법에 맞지 않거나 판이 받지 않았습니다";

pub(crate) fn inlined_eval_failure(why: String) -> String {
    if why == PAGE_SEND_FAILED || why == PAGE_TIMED_OUT || why == PAGE_ANSWER_UNREADABLE {
        EVAL_NOT_ACCEPTED.to_string()
    } else {
        why
    }
}

pub(crate) fn checked_expression(expression: &str) -> Result<(), String> {
    if expression.chars().count() > BROWSER_EXPRESSION_CAP {
        return Err("페이지 식은 64000자를 넘을 수 없습니다".to_string());
    }
    // Keep the obvious credential stores out of an accidental eval. This is
    // defense in depth, not a JavaScript sandbox: the caller already holds the
    // dedicated browser capability, while return values are independently
    // redacted by key on both sides of the callback. The words are matched at
    // IDENTIFIER boundaries — `localStorageQuota` is not `localStorage`, and
    // `document["cookie"]` is still `document` then `cookie` (§2.4).
    let folded = expression.to_ascii_lowercase();
    let words: Vec<&str> = folded
        .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '$'))
        .filter(|word| !word.is_empty())
        .collect();
    let alone = ["cookiestore", "localstorage", "sessionstorage"];
    let after = [("document", "cookie"), ("navigator", "credentials")];
    if words.iter().any(|word| alone.contains(word))
        || words
            .windows(2)
            .any(|pair| after.contains(&(pair[0], pair[1])))
    {
        return Err("페이지 자격증명 저장소는 eval 결과로 읽을 수 없습니다".to_string());
    }
    Ok(())
}

/// One read of the page's observation ring (`ui/browser-ring.js`): the rows
/// after `since`, the cursor to continue from, and the document's own status
/// — the pane's word on what it did, never a devtools window.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RingTake {
    /// The newest seq in the ring, whatever was filtered.
    pub(crate) seq: u64,
    /// The seq of the last row answered — the next `--since`.
    pub(crate) last: u64,
    /// Whether the budget cut the answer short of the ring.
    pub(crate) more: bool,
    /// `{status, type, url}` of the main document's navigation.
    pub(crate) document: serde_json::Value,
    pub(crate) entries: Vec<serde_json::Value>,
}

/// The page-side half of a ring read: refuses when the ring is absent
/// (a pane born before this build, or a document the script never met).
const BROWSER_RING_TAKE: &str = r#"
const ring = window.__GUEST_STATE__?.ring;
if (!ring || typeof ring.take !== "function") return zcFail("ring_missing");
return zcEncode({ ok: true, value: ring.take(request.kind, request.since, request.options) });
"#;

async fn ring_take(
    pane: &BrowserPane,
    kind: &str,
    since: u64,
    options: serde_json::Value,
    cap: usize,
) -> Result<RingTake, String> {
    let script = automation_script(
        &serde_json::json!({ "kind": kind, "since": since, "options": options }),
        &browser_guest_script(BROWSER_RING_TAKE),
    );
    let reply = page_json(pane, script, BROWSER_CALLBACK_DEADLINE).await?;
    // Scrubbed on the page, scrubbed again here (§2.1): the ring's own
    // redaction is the page's word, and this side takes nobody's word.
    parse_ring_take(sanitize_eval_value(page_value(reply)?, 0), cap)
}

/// The ring's answer, parsed without being believed: the cap is re-applied
/// to the rows' JSON length, and a cut answer says `more` with the cursor
/// moved back to the last row kept.
pub(crate) fn parse_ring_take(value: serde_json::Value, cap: usize) -> Result<RingTake, String> {
    let number = |name: &str| value.get(name).and_then(serde_json::Value::as_u64);
    let seq = number("seq").ok_or_else(|| "관측 링의 답을 읽을 수 없습니다".to_string())?;
    let mut last = number("last").unwrap_or(seq);
    let mut more = value
        .get("more")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let document = value
        .get("document")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let mut entries = Vec::new();
    let mut spent = 0usize;
    for entry in value
        .get("entries")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        let cost = entry.to_string().len();
        if spent + cost > cap && !entries.is_empty() {
            more = true;
            last = entries
                .last()
                .and_then(|kept: &serde_json::Value| kept.get("seq"))
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(last);
            break;
        }
        spent += cost;
        entries.push(entry.clone());
    }
    Ok(RingTake {
        seq,
        last,
        more,
        document,
        entries,
    })
}

/// The page's console rows after `since`, at the asked level.
pub(crate) async fn automate_console(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    since: u64,
    level: &str,
) -> Result<RingTake, String> {
    if !matches!(level, "error" | "warn" | "all") {
        return Err("콘솔 레벨은 error|warn|all 중 하나입니다".to_string());
    }
    let pane = browser_pane_of(app, state, label)?;
    let options = serde_json::json!({ "level": level, "budget": BROWSER_CONSOLE_CAP });
    ring_take(&pane, "console", since, options, BROWSER_CONSOLE_CAP).await
}

/// The page's request rows after `since` — fetch, XHR and every resource
/// the timeline saw. Never a header, never a body.
pub(crate) async fn automate_network(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    since: u64,
    failed_only: bool,
) -> Result<RingTake, String> {
    let pane = browser_pane_of(app, state, label)?;
    let options = serde_json::json!({ "failed": failed_only, "budget": BROWSER_NETWORK_CAP });
    ring_take(&pane, "network", since, options, BROWSER_NETWORK_CAP).await
}

/// `hh:mm:ss` of an epoch-millisecond stamp on the local clock — the offset
/// is the platform's (`local_offset_secs`), handed in so the table below can
/// be pinned without a timezone.
pub(crate) fn clock_of(at_epoch_ms: i64, local_offset_secs: i64) -> String {
    let secs = (at_epoch_ms.div_euclid(1000) + local_offset_secs).rem_euclid(86_400);
    format!(
        "{:02}:{:02}:{:02}",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

/// The cursor line every ring answer ends with: where the ring stands and,
/// when the budget cut, how to continue.
fn ring_trailer(take: &RingTake) -> String {
    if take.more {
        format!(
            "# seq {} · last {} · 더 있음 → --since {}\n",
            take.seq, take.last, take.last
        )
    } else {
        format!("# seq {} · last {}\n", take.seq, take.last)
    }
}

fn entry_str<'a>(entry: &'a serde_json::Value, name: &str) -> &'a str {
    entry
        .get(name)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
}

fn entry_num(entry: &serde_json::Value, name: &str) -> Option<i64> {
    entry.get(name).and_then(serde_json::Value::as_i64)
}

/// `seq\tlevel\thh:mm:ss\ttext` per row, one line each — a row's own
/// newlines are folded so a line stays a row.
pub(crate) fn console_lines(take: &RingTake, local_offset_secs: i64) -> String {
    let mut out = String::new();
    for entry in &take.entries {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\n",
            entry_num(entry, "seq").unwrap_or(0),
            entry_str(entry, "level"),
            clock_of(entry_num(entry, "at").unwrap_or(0), local_offset_secs),
            entry_str(entry, "text").replace(['\n', '\r'], " ")
        ));
    }
    if take.entries.is_empty() {
        out.push_str("(콘솔 기록 없음)\n");
    }
    out.push_str(&ring_trailer(take));
    out
}

/// `seq\tmethod\tstatus\tms\turl` per row. A network error's status is the
/// error's name (`ERR:TypeError`); a resource whose status the timeline could
/// not see is `?`, never a failure.
pub(crate) fn network_lines(take: &RingTake) -> String {
    let mut out = String::new();
    for entry in &take.entries {
        let status = match entry_num(entry, "status") {
            Some(0) | None if !entry_str(entry, "error").is_empty() => {
                format!("ERR:{}", entry_str(entry, "error"))
            }
            Some(0) | None => "?".to_string(),
            Some(status) => status.to_string(),
        };
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\n",
            entry_num(entry, "seq").unwrap_or(0),
            entry_str(entry, "method"),
            status,
            entry_num(entry, "ms").unwrap_or(0),
            entry_str(entry, "url")
        ));
    }
    if take.entries.is_empty() {
        out.push_str("(요청 기록 없음)\n");
    }
    out.push_str(&ring_trailer(take));
    out
}

/// Read visible text from the document or a selector, and after it the text
/// its frames and open shadow roots show. A selector read also
/// returns a reduced DOM copy; it never returns live form values or arbitrary
/// attributes from the logged-in page.
///
/// Behind an act of its agent it asks past the page from before that act
/// ([`read_past`]).
pub(crate) async fn automate_read(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    selector: Option<&str>,
    full: bool,
) -> Result<BrowserReadReport, BrowserRefusal> {
    let pane = browser_pane_of(app, state, label)?;
    let cap = if full {
        BROWSER_READ_FULL_CAP
    } else {
        BROWSER_READ_CAP
    };
    read_past(
        given_before_act(label),
        || read_pane_with_cap(&pane, selector, cap),
        |act| await_act(app, state, label, act),
    )
    .await
}

async fn read_pane_with_cap(
    pane: &BrowserPane,
    selector: Option<&str>,
    cap: usize,
) -> Result<BrowserReadReport, BrowserRefusal> {
    if let Some(selector) = selector {
        checked_selector(selector).map_err(BrowserRefusal::Unsent)?;
    }
    let script = automation_script(
        &serde_json::json!({ "selector": selector, "checks": PERSON_CHECKS }),
        &format!(
            r#"
{BROWSER_OBSERVE_HELPERS}
const page = document.body || document.documentElement;
const selected = request.selector === null ? {{ element: page }} : zcSelect(request.selector);
if (selected.code) return zcFail(selected.code);
const element = selected.element;
const whole = zcShown(element).join("\n\n");
// Which page this is, for the read behind the agent's next act: its document
// and all its words.
let seen = "";
try {{ seen = zcEpoch() + " " + zcDigest(element === page ? whole : zcShown(page).join("\n\n")); }} catch (_) {{}}
// A check asks while it is drawn and the field it answers into, which stands
// in its own box, is empty.
const asking = (el) => {{
  const answers = [el, el.parentElement, el.parentElement?.parentElement].map((box) => box?.querySelector("[name$='-response']"));
  return zcVisible(el) && !answers.find(Boolean)?.value;
}};
let asks = null;
try {{ asks = (request.checks.find(([css]) => [...document.querySelectorAll(css)].some(asking)) || [])[1] || null; }} catch (_) {{}}
const value = {{
  title: String(document.title || "").slice(0, {BROWSER_TITLE_CAP}),
  url: zcSafeUrl(location.href).slice(0, {BROWSER_URL_CAP}),
  text: "",
  dom: request.selector === null ? null : zcDom(element).slice(0, {BROWSER_DOM_CAP}),
  seen,
  asks,
  truncated: false
}};
// The text is cut to what the encoder sends beside the rest (t-158182): a
// page longer than that answers its front, said cut, never nothing.
const room = zcEncodeCap - zcEncode({{ ok: true, value }}).length;
let text = whole.slice(0, {cap});
for (let size = JSON.stringify(text).length - 2; size > room && text; size = JSON.stringify(text).length - 2) {{
  text = text.slice(0, Math.max(0, Math.floor(text.length * room / size)));
}}
if (/[\uD800-\uDBFF]$/.test(text)) text = text.slice(0, -1);
value.text = text;
value.truncated = text.length < whole.length;
return zcEncode({{ ok: true, value }});
"#
        ),
    );
    let reply = page_json(pane, script, BROWSER_CALLBACK_DEADLINE).await?;
    if cap == BROWSER_READ_CAP {
        parse_read_reply(reply)
    } else {
        parse_read_reply_with_cap(reply, cap)
    }
}

/// A read's answer. A selector its page has nothing for is refused as an act's
/// is ([`input_value`]): the page answered, so what its agent saw last stands.
pub(crate) fn parse_read_reply(
    reply: serde_json::Value,
) -> Result<BrowserReadReport, BrowserRefusal> {
    parse_read_reply_with_cap(reply, BROWSER_READ_CAP)
}

pub(crate) fn parse_read_reply_with_cap(
    reply: serde_json::Value,
    cap: usize,
) -> Result<BrowserReadReport, BrowserRefusal> {
    Ok(parse_read_value(input_value(reply)?, cap)?)
}

fn parse_read_value(
    value: serde_json::Value,
    read_cap: usize,
) -> Result<BrowserReadReport, String> {
    let field = |name: &str, cap: usize| {
        value
            .get(name)
            .and_then(serde_json::Value::as_str)
            .map(|value| terminal_safe(value, cap))
            .unwrap_or_default()
    };
    let dom = value
        .get("dom")
        .and_then(serde_json::Value::as_str)
        .map(|value| terminal_safe(value, BROWSER_DOM_CAP));
    Ok(BrowserReadReport {
        title: field("title", BROWSER_TITLE_CAP),
        url: scrub_url_credentials(&field("url", BROWSER_URL_CAP)),
        // A no-break space is a space to whoever searches these words.
        text: field("text", read_cap).replace('\u{a0}', " "),
        dom,
        truncated: value
            .get("truncated")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        seen: field("seen", BROWSER_TITLE_CAP),
        // A name of the table's own, never a word the page put there.
        asks: PERSON_CHECKS
            .iter()
            .map(|(_, maker)| *maker)
            .find(|maker| value.get("asks").and_then(serde_json::Value::as_str) == Some(*maker)),
    })
}

/// Activate the first visible element matching a CSS selector.
pub(crate) async fn automate_click(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    selector: &str,
) -> Result<BrowserInputReport, BrowserRefusal> {
    send_after_checks(
        checked_selector(selector),
        || browser_pane_of(app, state, label),
        |(), pane| async move {
            // A pane whose agent has read a form is pressed in it: the page is waited for and read, and said
            // against that form. A pane that has read none is pressed as it was, with no read of its own.
            match form::known_form(label) {
                Some(known) => form::press_in_form(&pane, label, selector, known).await,
                None => press(&pane, selector, None).await,
            }
        },
    )
    .await
}

/// The one press: the click's page script by a selector, answered as the
/// door's report. A press by number hands it what its look read (`expect`:
/// the document, the value's digest, the settle's watch), for the page to
/// prove at the moment of the press. A refusal the page made before the
/// press's first event is `Unsent` (t-66200). A press the page measured moves
/// the shield's mark there, for the person watching the pane (t-66513).
async fn press(
    pane: &BrowserPane,
    selector: &str,
    expect: Option<serde_json::Value>,
) -> Result<BrowserInputReport, BrowserRefusal> {
    checked_selector(selector).map_err(BrowserRefusal::Unsent)?;
    let mut request = serde_json::json!({ "selector": selector });
    let helpers = match expect {
        Some(expect) => {
            request["expect"] = expect;
            BROWSER_OBSERVE_HELPERS
        }
        None => "",
    };
    let reply = send_press(pane, request, &format!("{helpers}\n{CLICK_BODY}")).await?;
    press_report(pane, input_value(reply)?)
}

/// A press's page script sent, and what the page answered it: every press goes
/// through here — by a selector, by words, by a key, at a point — with the
/// words that hold it back, and what the page left to the person is kept.
async fn send_press(
    pane: &BrowserPane,
    mut request: serde_json::Value,
    body: &str,
) -> Result<serde_json::Value, String> {
    crate::computer_use::confirm::hold_press(&mut request);
    let script = automation_script(&request, body);
    let reply = page_json(pane, script, BROWSER_CALLBACK_DEADLINE).await?;
    if reply["code"] == HELD_PRESS {
        crate::computer_use::confirm::left_to_person(&reply);
    }
    Ok(reply)
}

/// A press the page made, as the door's report.
fn press_report(
    pane: &BrowserPane,
    value: serde_json::Value,
) -> Result<BrowserInputReport, BrowserRefusal> {
    let report = input_report(value, &["dom-activation"]).map_err(BrowserRefusal::Sent)?;
    mark_pressed(pane, &report);
    Ok(report)
}

/// A press the page measured moves the shield's mark there, for the person
/// watching the pane (t-66513).
fn mark_pressed(pane: &BrowserPane, report: &BrowserInputReport) {
    #[cfg(target_os = "macos")]
    if let (Some(rect), Some(dpr)) = (report.rect, report.dpr) {
        pane.mark_press(rect, dpr);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (pane, report);
}

/// The click's page script: the first element the selector names that a
/// person could see (`zcSelect`) — or the one the page's own words name
/// (`zcNamed`) — scrolled into view, visible, enabled and on top at its
/// centre, or, where something covers that, at another place of it; pressed
/// through the pointer and mouse events and its own activation, and the
/// rectangle it measured to press, answered with the page's device ratio.
pub(crate) const CLICK_BODY: &str = r#"
const selected = request.named ? zcNamed(request.named) : zcSelect(request.selector);
// Words that name no one element press nothing, and say what they saw.
if (selected.none) return zcEncode({ ok: false, code: "not_one_named", ...selected.none });
if (selected.code) return zcFail(selected.code);
const element = selected.element;
// A press by number carries what its look read (t-6721): the page proves the
// document and the field's value at the moment it presses, before anything
// moves — the gap between the pin's re-measure and this press is closed here.
const expect = request.expect || null;
if (expect && zcEpoch() !== expect.epoch) return zcFail("document_replaced");
if (expect && expect.value !== null && zcValueDigest(element) !== expect.value) {
  return zcFail("value_changed");
}
// A payment, a transfer or a deletion may not be the script's to press
// (`zcHeldPress`) — judged before the control is so much as scrolled to, and by
// the words that named it too.
const heldPress = zcHeldPress([element, ...(selected.meant || [])], request.held, request.asks);
if (heldPress && !request.asks) return heldPress;
// A person is asked only about a press that can be made: once what follows has passed it, and with the page put
// back as it stood, for a number is pressed where its look saw it.
const stood = [];
for (let up = heldPress && element; up; up = zcAround(up)) stood.push([up, up.scrollLeft, up.scrollTop]);
element.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
if (!zcVisible(element)) return zcFail("element_not_visible");
// A press on a label, or on a piece of a button, is its control's to take, unless it listens for itself.
const taker = element.closest("a, button, input, select, textarea, label, [onclick], [ng-click], [data-ng-click]");
if (element.matches(":disabled") || (taker && (taker.control || taker).matches(":disabled"))) return zcFail("element_disabled");
const rect = zcBox(element);
const own = element.getBoundingClientRect();
// Bare words that fill a slot are hit as their host, which holds the element; and what lies over words may be their
// own link, box or label, which takes the same press.
const free = (hit) => [element, ...(selected.own || [])].some((one) => zcStandsIn(hit, one)) || (hit.shadowRoot && zcStandsIn(element, hit));
// The press goes to the middle; where something covers that, to the middle of
// one of the element's own lines, or to one of nine places of its box.
let spot = [rect.left + rect.width / 2, rect.top + rect.height / 2];
const middle = zcHit(...spot);
if (middle && !free(middle)) {
  const lines = [...element.getClientRects()].filter((line) => line.width > 1 && line.height > 1)
    .map((line) => [line.left + line.width / 2 + rect.left - own.left, line.top + line.height / 2 + rect.top - own.top]);
  const parts = [1 / 2, 1 / 6, 5 / 6];
  const places = parts.flatMap((down) => parts.map((along) => [rect.left + rect.width * along, rect.top + rect.height * down]));
  spot = [...lines, ...places].find((place) => { const hit = zcHit(...place); return hit && free(hit); });
  if (!spot) return zcFail("element_obscured");
}
for (const [up, left, top] of stood) up.scrollTo({ left, top, behavior: "instant" });
if (heldPress) return heldPress;
// The settle's watch stands before the first event, so the press's own
// changes are the first it sees.
const { watch } = expect || request.named || {};
if (watch) zcSettleWatch(watch);
// The events are the element's own window's, at a point of its own viewport: a frame's are not the page's.
const view = element.ownerDocument.defaultView;
const common = { bubbles: true, cancelable: true, composed: true, view,
  clientX: spot[0] - rect.left + own.left, clientY: spot[1] - rect.top + own.top, button: 0, buttons: 0 };
if (typeof view.PointerEvent === "function") {
  element.dispatchEvent(new view.PointerEvent("pointerover", { ...common, pointerId: 1, pointerType: "mouse" }));
  element.dispatchEvent(new view.PointerEvent("pointerenter", { ...common, pointerId: 1, pointerType: "mouse", bubbles: false }));
  element.dispatchEvent(new view.PointerEvent("pointerdown", { ...common, buttons: 1, pointerId: 1, pointerType: "mouse" }));
}
element.dispatchEvent(new view.MouseEvent("mouseover", common));
element.dispatchEvent(new view.MouseEvent("mouseenter", { ...common, bubbles: false }));
element.dispatchEvent(new view.MouseEvent("mousedown", { ...common, buttons: 1 }));
if (typeof element.focus === "function") element.focus({ preventScroll: true });
if (typeof view.PointerEvent === "function") {
  element.dispatchEvent(new view.PointerEvent("pointerup", { ...common, buttons: 0, pointerId: 1, pointerType: "mouse" }));
}
element.dispatchEvent(new view.MouseEvent("mouseup", { ...common, buttons: 0 }));
if (typeof element.click === "function") {
  element.click();
} else {
  element.dispatchEvent(new view.MouseEvent("click", { ...common, detail: 1 }));
}
return zcEncode({ ok: true, value: { method: "dom-activation",
  rect: [rect.left, rect.top, rect.width, rect.height], dpr: window.devicePixelRatio,
  pressedAt: performance.now(), ...selected.told } });
"#;

/// One key to the page (t-70755): the chord in the desktop's own names, as
/// the page hears it on this machine, to the element that has the focus — or
/// to the one a selector names, focused first. A key that writes is held at a
/// password field, refused by the typing's table ([`pressed_report`]).
pub(crate) async fn automate_press(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    press: &zerocode_core::agent_browser::PressCommand,
) -> Result<BrowserInputReport, BrowserRefusal> {
    use zerocode_core::computer_use_protocol::keys::Platform;
    let platform = Platform::of_this_machine();
    let keys = zerocode_core::agent_browser::page_press(&press.chord, platform)
        .ok_or_else(|| format!("`{}` is not a key a page hears", press.chord.key));
    let checked = keys.and_then(|keys| {
        if let Some(selector) = &press.selector {
            checked_selector(selector)?;
        }
        Ok(keys)
    });
    send_after_checks(
        checked,
        || browser_pane_of(app, state, label),
        |keys, pane| async move {
            let request = serde_json::json!({
                "selector": press.selector,
                "writes": keys.writes.as_str(),
                "press": keys,
                "keysOnly": !crate::computer_use::confirm::enter_sends(),
                "search": search_words(),
            });
            let body = format!("{BROWSER_MARK_HELPERS}\n{KEY_PRESS_BODY}");
            let reply = send_press(&pane, request, &body).await?;
            pressed_report(input_value(reply)?, keys.writes)
        },
    )
    .await
}

/// A press at a point of the pane's picture (t-70755): what is on top there,
/// for a control no look numbers — a canvas grid's cell.
pub(crate) async fn automate_click_at(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    point: zerocode_core::agent_browser::PicturePoint,
) -> Result<BrowserInputReport, BrowserRefusal> {
    send_after_checks(
        Ok(()),
        || browser_pane_of(app, state, label),
        |(), pane| async move {
            let request = serde_json::json!({
                "x": point.x,
                "y": point.y,
            });
            let reply = send_press(&pane, request, POINT_PRESS_BODY).await?;
            let report =
                input_report(input_value(reply)?, &["dom-point"]).map_err(BrowserRefusal::Sent)?;
            mark_pressed(&pane, &report);
            Ok::<_, BrowserRefusal>(report)
        },
    )
    .await
}

/// The key press's page script. The element a key goes to is the one the
/// browser routes it to — the focused element, into frames of the page's own
/// origin and open shadow roots; one inside a frame of another origin is out
/// of a page script's reach (`frame_sealed`). A selector names the element to
/// focus first; one that does not take the focus hears the keys itself. A key
/// that writes is held at a password field before any event, as the typing's
/// keys are. The events are a keyboard's, each to the element that has the
/// focus as it goes: the modifiers down, the key's keydown, a keypress for a
/// key that writes (and for Enter) unless the keydown was cancelled, its
/// keyup, the modifiers up — with the legacy codes pages still read.
pub(crate) const KEY_PRESS_BODY: &str = r#"
const zcFocused = () => {
  let at = document.activeElement || document.body;
  for (;;) {
    if (at && /^(iframe|frame)$/i.test(at.tagName)) {
      let inner = null;
      try { inner = at.contentDocument; } catch (_) {}
      if (!inner) return { element: at, sealed: true };
      at = inner.activeElement || inner.body;
    } else if (at && at.shadowRoot && at.shadowRoot.activeElement) {
      at = at.shadowRoot.activeElement;
    } else {
      return { element: at || document.documentElement, sealed: false };
    }
  }
};
let target;
if (request.selector !== null) {
  const selected = zcSelect(request.selector);
  if (selected.code) return zcFail(selected.code);
  target = selected.element;
  if (!zcVisible(target)) return zcFail("element_not_visible");
  if (target.matches && target.matches(":disabled")) return zcFail("element_disabled");
} else {
  const focused = zcFocused();
  if (focused.sealed) return zcFail("frame_sealed");
  target = focused.element;
}
const secureField = zcSecretField(target);
if (request.writes !== "nothing" && secureField) {
  return zcEncode({ ok: true, value: { method: "held", secureField } });
}
// A key a script sends does nothing by itself, so what a person's Enter does in
// a one-line field when the page leaves the key alone is done below: the form's
// first submit button is pressed, or, with none and no other such field, the
// form is sent. That button is read before the first key: one that says it pays
// is held as a press on it is (`zcHeldPress`) — and so is the control that has
// the focus, which its page may press at an Enter or a Space. A search field's own
// button may say it submits ("Submit search"): asking a site to look sends
// nothing of the person's away. A recording's Enter is its keys alone
// (`enter_sends`).
const press = request.press;
const oneLine = (el) => String(el.tagName).toLowerCase() === "input"
  && /^(text|search|tel|url|email|password|date|month|week|time|datetime-local|number)$/.test(el.type);
const writesIn = oneLine(target) || /^(textarea|select)$/i.test(target.tagName) || target.isContentEditable;
const presses = /^(Enter| )$/.test(press.key.key) && !writesIn && (zcControl(target) || (target.tabIndex >= 0 && !zcCard(target, []) && target));
const form = !request.keysOnly && press.key.key === "Enter" && !press.held.length && oneLine(target)
  ? target.form : null;
const button = form && [...form.getRootNode().querySelectorAll("button, input")]
  .find((el) => el.form === form && /^(submit|image)$/.test(el.type));
const looks = button && zcSearches(target, request.search)
  && request.search.words.some((word) => `${zcNameOf(button)} ${zcSaid(button)}`.toLowerCase().includes(word));
// A button that is disabled sends nothing, so nobody is asked about it.
const sends = button && !(request.asks && button.matches(":disabled")) ? button : presses;
const heldPress = zcHeldPress([sends], request.held && request.held.filter((row) => !looks || row.kind !== "commit"), request.asks);
if (heldPress) return heldPress;
if (request.selector !== null) {
  target.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
  if (typeof target.focus === "function") target.focus({ preventScroll: true });
}
const pinned = request.selector !== null && zcFocused().element !== target;
const flags = { ctrlKey: false, shiftKey: false, altKey: false, metaKey: false };
const send = (type, one, charCode) => {
  const at = pinned ? target : zcFocused().element;
  const view = (at.ownerDocument && at.ownerDocument.defaultView) || window;
  const legacy = type === "keypress" ? charCode : one.keyCode;
  const event = new view.KeyboardEvent(type, { ...flags, key: one.key, code: one.code,
    location: /Left$/.test(one.code) ? 1 : 0, repeat: false, bubbles: true, cancelable: true,
    composed: true, view, keyCode: legacy, which: legacy, charCode });
  for (const [name, value] of [["keyCode", legacy], ["which", legacy], ["charCode", charCode]]) {
    if (event[name] !== value) Object.defineProperty(event, name, { get: () => value });
  }
  return at.dispatchEvent(event);
};
for (const held of press.held) {
  flags[held.flag] = true;
  send("keydown", held, 0);
}
const heard = send("keydown", press.key, 0) && (!press.text || send("keypress", press.key, press.text));
if (heard && button) button.click();
else if (heard && form && [...form.elements].filter(oneLine).length === 1) form.requestSubmit();
send("keyup", press.key, 0);
for (const held of [...press.held].reverse()) {
  flags[held.flag] = false;
  send("keyup", held, 0);
}
return zcEncode({ ok: true, value: { method: "synthetic-keys", secureField } });
"#;

/// The point press's page script. The picture is the visual viewport at the
/// page's device ratio — the page's zoom is inside that ratio — so a pixel of
/// it is a CSS pixel of the layout viewport once divided by the ratio and the
/// pinch scale and moved by the visual viewport's offset; the scroll is the
/// page's own. The press lands on what is on top at that point, into open
/// shadow roots and frames of the page's own origin, as a pointer's does:
/// over, move, down, the focus the down gives what it landed in (unless the
/// page took the down), up, click — and answers the point, in CSS pixels of
/// the page's viewport, as the rect it pressed.
pub(crate) const POINT_PRESS_BODY: &str = r#"
const ratio = window.devicePixelRatio || 1;
const visual = window.visualViewport;
const scale = visual && visual.scale > 0 ? visual.scale : 1;
const clientX = (visual ? visual.offsetLeft : 0) + request.x / ratio / scale;
const clientY = (visual ? visual.offsetTop : 0) + request.y / ratio / scale;
if (!(clientX >= 0 && clientY >= 0 && clientX < window.innerWidth && clientY < window.innerHeight)) {
  return zcFail("point_outside");
}
let doc = document;
let x = clientX;
let y = clientY;
let hit = doc.elementFromPoint(x, y);
for (;;) {
  const inner = hit && hit.shadowRoot ? hit.shadowRoot.elementFromPoint(x, y) : null;
  if (inner && inner !== hit) {
    hit = inner;
  } else if (hit && /^(iframe|frame)$/i.test(hit.tagName)) {
    let framed = null;
    try { framed = hit.contentDocument; } catch (_) {}
    if (!framed) return zcFail("frame_sealed");
    const box = hit.getBoundingClientRect();
    x -= box.left + hit.clientLeft;
    y -= box.top + hit.clientTop;
    doc = framed;
    hit = doc.elementFromPoint(x, y);
  } else {
    break;
  }
}
if (!hit) return zcFail("point_outside");
// As a press by selector: a control that says it pays, moves money or deletes
// may not be the script's to press (`zcHeldPress`).
const heldPress = zcHeldPress([hit], request.held, request.asks);
if (heldPress) return heldPress;
const view = doc.defaultView || window;
const common = { bubbles: true, cancelable: true, composed: true, view, clientX: x, clientY: y,
  button: 0, buttons: 0 };
const pointer = { pointerId: 1, pointerType: "mouse", isPrimary: true };
const Pointer = typeof view.PointerEvent === "function" ? view.PointerEvent : null;
if (Pointer) {
  hit.dispatchEvent(new Pointer("pointerover", { ...common, ...pointer }));
  hit.dispatchEvent(new Pointer("pointerenter", { ...common, ...pointer, bubbles: false }));
}
hit.dispatchEvent(new view.MouseEvent("mouseover", common));
hit.dispatchEvent(new view.MouseEvent("mouseenter", { ...common, bubbles: false }));
if (Pointer) hit.dispatchEvent(new Pointer("pointermove", { ...common, ...pointer }));
hit.dispatchEvent(new view.MouseEvent("mousemove", common));
if (Pointer) hit.dispatchEvent(new Pointer("pointerdown", { ...common, ...pointer, buttons: 1 }));
const down = hit.dispatchEvent(new view.MouseEvent("mousedown", { ...common, buttons: 1, detail: 1 }));
if (down) {
  let node = hit;
  while (node && !(node.nodeType === 1
    && (node.tabIndex >= 0 || node.hasAttribute("tabindex") || node.isContentEditable))) {
    node = node.parentElement || (node.getRootNode && node.getRootNode().host) || null;
  }
  if (node && typeof node.focus === "function") {
    node.focus({ preventScroll: true });
  } else if (doc.activeElement && doc.activeElement !== doc.body && typeof doc.activeElement.blur === "function") {
    doc.activeElement.blur();
  }
}
if (Pointer) hit.dispatchEvent(new Pointer("pointerup", { ...common, ...pointer }));
hit.dispatchEvent(new view.MouseEvent("mouseup", { ...common, detail: 1 }));
hit.dispatchEvent(new view.MouseEvent("click", { ...common, detail: 1 }));
return zcEncode({ ok: true, value: { method: "dom-point",
  rect: [clientX, clientY, 0, 0], dpr: ratio,
  pressedAt: performance.now() } });
"#;

// ---- Marks (set-of-marks) for the browser door (t-4246, plan D) ----
//
// The same marks the desktop look draws, on the browser door: `marks` numbers
// the controls a person could hit, `click --mark N` presses one by its number
// with the marks' own pin refusing a control that moved or changed, and
// `screenshot --marks` lays the numbers onto the picture. The page gathers the
// faces (only the live layout knows what is on top); the core numbers them
// (`number_marks`) and judges the pin (`mark_still_holds` → `Pin::holds`), so
// the browser mirrors the desktop's helper-gathers / core-decides split rather
// than trusting or copying a page's own judgment.

use zerocode_core::agent_browser::{
    AT_MS_KEY, ArriveFacts, BROWSER_ARRIVE_MS, BROWSER_ARRIVE_STIR_MS, BROWSER_BARE_MS,
    BROWSER_BESIDE_CHARS, BROWSER_LISTENING, BROWSER_MARKABLE, BROWSER_PARSE_WAIT_MS,
    BROWSER_PLAIN_SCAN_CAP, BROWSER_PLAIN_WORD_CAP, BROWSER_SETTLE_BUSY, BROWSER_SETTLE_MS,
    BROWSER_SETTLE_QUIET_MS, BrowserFace, BrowserLookPin, BrowserMark, BrowserRemeasure,
    BrowserRemeasureContext, Settle, SettleFacts, SettleWhy, look_still_holds, number_marks,
    numbered_faces, settle_verdict, settle_wait_ms, still_coming,
};
use zerocode_core::computer_use_protocol::{cache, marks::NEAR_KEY};

/// Page-side helpers the marks and re-measure scripts share, so the accessible
/// name, role, tag and selector of a control are computed one way — a pin the
/// look drew and the pin the press proves cannot disagree because two scripts
/// spelled a label differently. The script never writes to the page (no
/// attribute, no style): it only reads, and `screenshot --marks` draws the
/// numbers outside the page.
pub(crate) const BROWSER_MARK_HELPERS: &str = r##"
const zcMarkTag = (el) => String(el.tagName || "").toLowerCase();
const zcMarkBox = (el) => zcMarkTag(el) === "input" && /^(checkbox|radio)$/i.test(el.type);
const zcMarkRole = (el) => {
  const explicit = el.getAttribute && el.getAttribute("role");
  if (explicit && explicit.trim()) return explicit.trim();
  const tag = zcMarkTag(el);
  const type = String((el.getAttribute && el.getAttribute("type")) || "").toLowerCase();
  if (tag === "a") return "link";
  if (tag === "label" && el.control) return zcMarkRole(el.control);
  if (tag === "button") return "button";
  if (tag === "select") return "combobox";
  if (tag === "textarea") return "textbox";
  if (tag === "input") {
    if (["button", "submit", "reset", "image"].includes(type)) return "button";
    if (type === "checkbox") return "checkbox";
    if (type === "radio") return "radio";
    return "textbox";
  }
  if (el.isContentEditable) return "textbox";
  return "";
};
const zcMarkName = (el) => {
  const secret = zcSecretField(el);
  const aria = el.getAttribute && el.getAttribute("aria-label");
  if (aria && aria.trim()) return aria.trim();
  const text = secret ? "" : String(zcSaid(el) || "").trim();
  if (text) return text;
  // A box's value is the form's code for it, not what a person reads beside it.
  if (zcMarkBox(el)) {
    const beside = zcNameOf(el).replace(/\s+/g, " ").trim();
    if (beside) return beside;
  }
  if (!secret && "value" in el && el.value) return String(el.value);
  const title = el.getAttribute && el.getAttribute("title");
  if (title && title.trim()) return title.trim();
  // A control that shows only a picture says what the picture says: the words `zcHeldPress` reads too.
  const pictured = [el, ...el.querySelectorAll("img[alt], [aria-label]")]
    .map((part) => part.getAttribute("alt") || part.getAttribute("aria-label") || "").join(" ").replace(/\s+/g, " ").trim();
  if (pictured) return pictured;
  const placeholder = el.getAttribute && el.getAttribute("placeholder");
  if (placeholder && placeholder.trim()) return placeholder.trim();
  return "";
};
const zcMarkSelector = (el) => {
  const parts = [];
  let node = el;
  while (node && node.nodeType === 1 && parts.length < 20) {
    // A form with a field named id answers that field for `node.id`.
    const id = node.getAttribute("id");
    if (id) { parts.unshift("#" + CSS.escape(id)); break; }
    let segment = zcMarkTag(node);
    const parent = node.parentNode;
    if (parent) {
      const siblings = [...parent.children].filter((child) => child.tagName === node.tagName);
      if (siblings.length > 1) segment += ":nth-of-type(" + (siblings.indexOf(node) + 1) + ")";
    }
    parts.unshift(segment);
    if (parent && parent.host) parts.unshift(":host");
    if (node === document.body) break;
    node = node.parentElement;
  }
  return parts.join(" > ");
};
// The path `zcSelect` finds a control by: through what holds it to its selector.
const zcMarkPath = (el) => {
  const holder = zcHolder(el);
  return (holder ? zcMarkPath(holder) + zcInto : "") + zcMarkSelector(el);
};
// The words of the element `up` steps around a control, without the control's own.
const zcBeside = (el, up, cap) => {
  let card = el;
  for (let n = 0; n < up && zcAround(card); n += 1) card = zcAround(card);
  const flat = (texts) => texts.join(" ").replace(/\s+/g, " ").trim();
  return zcWords(flat(zcShown(card)).replace(flat([zcSaid(el) || ""]), " "), cap);
};
const zcMarkFace = (el) => {
  const r = zcBox(el);
  return { tag: zcMarkTag(el), role: zcMarkRole(el), label: zcMarkName(el),
    selector: zcMarkPath(el), x: r.left, y: r.top, width: r.width, height: r.height };
};
// The page's order: on one ground the document's own, and what a host or a
// frame holds stands right after it.
const zcInOrder = (one, other) => {
  const path = (el) => { const at = [el]; for (let up = zcHolder(el); up; up = zcHolder(up)) at.unshift(up); return at; };
  const [a, b] = one.getRootNode() === other.getRootNode() ? [[one], [other]] : [path(one), path(other)];
  let at = 0;
  while (a[at] && a[at] === b[at]) at += 1;
  if (!a[at] || !b[at]) return a.length - b.length;
  return a[at].compareDocumentPosition(b[at]) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1;
};
// Whether a person could hit the element at its centre.
const zcHittable = (el) => {
  const r = zcBox(el);
  const cx = r.left + r.width / 2, cy = r.top + r.height / 2;
  if (!(r.width > 0 && r.height > 0 && cx >= 0 && cy >= 0 && cx < window.innerWidth && cy < window.innerHeight)) return false;
  // What is around a frame is on top where the frame's own edge cuts the element off.
  const top = zcHit(cx, cy);
  return !!top && (zcStandsIn(top, el) || (top.ownerDocument === el.ownerDocument && zcStandsIn(el, top)));
};
// ---- What a look reads beside its numbers (t-6721) ----
// A text cut at `cap` on a whole character — never half a surrogate pair,
// which no JSON reader takes back.
const zcCut = (text, cap) => {
  if (text.length <= cap) return text;
  const cut = text.slice(0, cap);
  const last = cut.charCodeAt(cut.length - 1);
  return last >= 0xd800 && last <= 0xdbff ? cut.slice(0, -1) : cut;
};
// Words as a look carries them: whitespace folded, cut at the question's cap.
const zcWords = (text, cap) => zcCut(String(text || "").replace(/\s+/g, " ").trim(), cap);
// What a label element says of its control: its own words, never those of
// another control inside it (a select's options, a textarea's text).
const zcLabelWords = (label) => {
  const skip = "select, textarea, button, script, style, template";
  const walker = (label.ownerDocument || document).createTreeWalker(label, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, {
    acceptNode: (node) => node.nodeType === 1 && node.matches(skip)
      ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT });
  const words = [];
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    if (node.nodeType === 3) words.push(node.nodeValue);
  }
  return words.join(" ");
};
// An element's name in the order a reader takes it: the elements it is
// labelled by, its own label, the labels that name it, a table's caption,
// its title — each looked up on the element's own ground (a frame's document,
// a shadow root).
const zcNameOf = (el) => {
  const by = el.getAttribute("aria-labelledby");
  if (by) {
    const ground = el.isConnected ? el.getRootNode() : document;
    const words = by.split(/\s+/).map((id) => ground.getElementById(id)).filter(Boolean)
      .map((node) => node.textContent).join(" ");
    if (words.trim()) return words;
  }
  const aria = el.getAttribute("aria-label");
  if (aria && aria.trim()) return aria;
  for (const label of el.labels || []) {
    const words = zcLabelWords(label);
    if (words.trim()) return words;
  }
  if (el.caption && el.caption.textContent.trim()) return el.caption.textContent;
  return el.getAttribute("title") || "";
};
// The words beside a field: the heading of the region around it, else the
// page's own heading.
const zcNear = (el, field) => {
  const around = el.closest(field.regions.join(","));
  const heading = (around && around.querySelector(field.headings.join(",")))
    || (el.ownerDocument || document).querySelector("h1");
  return heading ? heading.textContent : "";
};
// A field a person searches with: its page declares it, or a one-line field's
// own name or words say it — a longer one's may be about a search it replies to.
const zcSearches = (el, says) => {
  if (el.type === "search" || zcMarkRole(el) === "searchbox" || el.enterKeyHint === "search"
    || el.closest('search,[role="search"]')) return true;
  const own = [el.name, el.id, el.getAttribute("placeholder"), zcNameOf(el)].join(" ").toLowerCase().replaceAll("research", "");
  return zcMarkTag(el) === "input" && (says.names.includes(el.name) || says.words.some((word) => own.includes(word)));
};
// A numbered control read as a field — its kind, whether it holds a secret,
// its words and what it holds (never a secret's) under the question's keys —
// with the digest the look's pin keeps; `null` for a control that is no field.
const zcFieldFacts = (el, request) => {
  const [input, area, select] = ["input", "textarea", "select"].map((tag) => zcMarkTag(el) === tag);
  const editable = !input && !area && !select && el.isContentEditable;
  if ((!input && !area && !select && !editable) || zcMarkRole(el) === "button") return null;
  const keys = request.keys;
  const secret = zcSecretField(el);
  const held = editable ? String(el.textContent || "") : String(el.value);
  return {
    facts: {
      [keys.kind]: input ? String(el.type || "text").toLowerCase()
        : area ? "textarea" : select ? "select" : "contenteditable",
      // Under the door's own word: the encoder hides any key that names a
      // secret, and the door puts it back under the question's key.
      masked: secret,
      [keys.label]: zcWords(zcNameOf(el), request.wordCap),
      [keys.placeholder]: zcWords(el.getAttribute("placeholder"), request.wordCap),
      [keys.near]: zcWords(zcNear(el, request.field), request.wordCap),
      [keys.value]: secret ? "" : zcCut(held, request.valueCap),
      [keys.search]: !secret && zcSearches(el, request.field.search),
    },
    digest: zcValueDigest(el),
  };
};
// The containers, pictures and rows on screen a goal may be about — none
// inside the page's chrome — each by its own words and the selector a caller
// finds it by, at most the question's cap of each, in document order.
const zcObserved = (request, roots) => {
  const keys = request.keys, table = request.observed, cap = request.wordCap;
  const vw = window.innerWidth, vh = window.innerHeight;
  const chrome = table.chrome.join(",");
  const rowsOf = table.rows.join(",");
  const gather = (selectors, read) => {
    const found = [];
    for (const el of roots.flatMap((root) => [...root.querySelectorAll(selectors.join(","))])) {
      if (found.length >= table.cap) break;
      const r = zcBox(el);
      if (!(r.width > 0 && r.height > 0)) continue;
      if (r.bottom <= 0 || r.right <= 0 || r.top >= vh || r.left >= vw) continue;
      if (el.closest(chrome) || !zcVisible(el)) continue;
      const one = read(el, r);
      if (one) found.push(one);
    }
    return found;
  };
  const implicit = { ul: "list", ol: "list", table: "table" };
  return {
    [keys.containers]: gather(table.containers, (el) => {
      const count = el.querySelectorAll(rowsOf).length;
      return count ? { [keys.label]: zcWords(zcNameOf(el), cap),
        [keys.role]: el.getAttribute("role") || implicit[zcMarkTag(el)] || zcMarkTag(el),
        [keys.count]: count, [keys.selector]: zcMarkPath(el) } : null;
    }),
    [keys.images]: gather(table.images, (el, r) => Math.min(r.width, r.height) < table.imageMinPx ? null
      : { [keys.alt]: zcWords(el.getAttribute("alt") || zcNameOf(el), cap),
        [keys.width]: Math.round(r.width), [keys.height]: Math.round(r.height),
        [keys.selector]: zcMarkPath(el) }),
    [keys.rows]: gather(table.rows, (el) => {
      const text = zcWords(el.innerText, cap);
      return text ? { [keys.text]: text, [keys.selector]: zcMarkPath(el) } : null;
    }),
  };
};
"##;

/// What a press by words finds its element with (`click --text`), over the
/// marks' own helpers: the one element of the whole page that shows exactly
/// these words — a control before plain text, wherever scrolling would bring
/// it into sight, in a frame or a component too — or, where they name none
/// or several, what the page shows for them, each with the words beside it.
pub(crate) const BROWSER_NAMED_HELPERS: &str = r##"
// Words as two of them are compared: one normal form, no case, nothing a person does not see, any run of spaces one space.
const zcKey = (text) => String(text || "").normalize("NFKC").replace(/\p{Cf}/gu, "").toLowerCase().replace(/\s+/g, " ").trim();
// Whether scrolling alone would show an element: it is drawn, it is more than the speck a page
// keeps for a screen reader, and no box around it that does not scroll cuts it away.
const zcInReach = (el) => {
  if (!zcVisible(el) || (el.checkVisibility && !el.checkVisibility({ opacityProperty: true, visibilityProperty: true }))) return false;
  const { left, top, right, bottom, width, height } = zcBox(el), seen = { left, top, right, bottom };
  if (width <= 1 || height <= 1) return false;
  let held = getComputedStyle(el).position;
  for (let at = zcAround(el), page = el.ownerDocument; at; at = zcAround(at)) {
    // Out of a frame: its page scrolls inside it, and what is fixed there stands where it stands.
    const frame = at.ownerDocument !== page, style = getComputedStyle(at);
    page = at.ownerDocument;
    if (!frame) {
      if (/^(html|body)$/i.test(at.tagName)) continue;
      // An absolute box is cut only by what it is placed in, and a fixed one by a transformed box alone.
      if (style.transform === "none" && (held === "fixed" || (held === "absolute" && style.position === "static"))) continue;
    }
    const box = zcBox(at);
    for (const [flow, low, high] of [[style.overflowX, "left", "right"], [style.overflowY, "top", "bottom"]]) {
      if ((flow === "visible" && !frame) || !(box[high] - box[low] < 1 || seen[high] <= box[low] || seen[low] >= box[high])) continue;
      if (frame ? held === "fixed" : /hidden|clip/.test(flow)) return false;
      [seen[low], seen[high]] = [box[low], box[high]];
    }
    held = style.position;
  }
  if (held !== "fixed") return seen.right + window.scrollX > 0 && seen.bottom + window.scrollY > 0;
  const { clientWidth, clientHeight } = document.scrollingElement || document.documentElement;
  return seen.right > 0 && seen.bottom > 0 && seen.left < clientWidth && seen.top < clientHeight;
};
const zcNamed = (request) => {
  const want = zcKey(request.words), near = zcKey(request.near), declared = request.selectors.join(",");
  // What a press on the words inside it reaches: a control of its own kind.
  const kinds = request.selectors.filter((one) => !request.listens.includes(one)).join(",");
  const around = (el, selector) => { while (el && !el.matches(selector)) el = zcAround(el); return el; };
  // What takes a press though no look numbers it: a fold, a switch, a choice of an open list.
  const takes = "summary, [role=option], [role=switch], [role=treeitem], [role=menuitemradio], [role=menuitemcheckbox]";
  // A box that listens may be the whole page: only one that says little says what a press inside it does.
  const little = (el) => zcKey(zcSaid(el)).length <= request.plainWordCap;
  const literal = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  // What stands in a field a person fills in is its value, not words the page shows.
  const typed = (el) => el.matches("textarea, select") || (el.matches("input") && !/^(button|submit|reset|image|checkbox|radio|file)$/.test(el.type));
  const called = (el) => { const name = zcKey(zcMarkName(el)); return typed(el) && !el.readOnly && !zcKey(el.getAttribute("aria-label")) && name === zcKey(el.value) ? "" : name; };
  const holders = (inside) => {
    const all = new Set();
    for (const el of inside) for (let at = zcAround(el); at; at = zcAround(at)) all.add(at);
    return all;
  };
  // Each thing so named, with the elements a press could go to for it, the likeliest first, and what a guard reads beside them.
  const found = new Map();
  const put = (el, words = el) => {
    let control = around(el, kinds);
    const label = control ? null : el.closest("label"), boxed = label && label.control;
    // Words that take in all that the one control among them shows name that control.
    const within = control || boxed || zcKey(zcSaid(el)) !== want ? [] : [...el.querySelectorAll(declared)];
    const shown = within.length === 1 && zcKey(zcSaid(within[0]));
    if (shown && want.includes(shown)) return put(within[0], el);
    // What listens itself, or for nothing but these words, is a control of its own.
    const box = around(el, declared);
    if (!boxed && box && (box === el || zcKey(zcMarkName(box)) === want)) control = box;
    // A name that only holds the words is another one, unless they are a whole line of what it shows.
    const named = control && (words !== el || zcKey(zcMarkName(control)) === want);
    if (control && !named && !String(zcSaid(control)).split(/[\n\t]/).some((line) => zcKey(line) === want)) return;
    const key = control || boxed || el;
    if (!found.has(key)) found.set(key, { key, control: false, whole: false, places: new Set(), meant: new Set() });
    const one = found.get(key), says = String(zcSaid(control || (boxed && label) || el) || "");
    // Its whole name, or all it shows but a count, is more its own than one line among others.
    if (named || [says, says.replace(/[\d.,+()]+/g, " ")].some((text) => zcKey(text) === want)) one.whole = true;
    if (control || boxed || around(el, takes) || getComputedStyle(el).cursor === "pointer") one.control = true;
    // A control is pressed itself where the words are its name; else the words are, and the press rises to it.
    // Words kept for a screen reader are too small to press, and a box drawn by its label is not drawn itself.
    for (const each of [named ? control : el, control, label, words]) if (each) one.places.add(each);
    for (const each of [words, box]) if (each && little(each)) one.meant.add(each);
  };
  const up = (node) => node.parentElement || node.getRootNode().host;
  for (const root of zcRoots()) {
    const ground = root.body || root, walker = (ground.ownerDocument || document).createTreeWalker(ground, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const own = zcKey(node.nodeValue), first = up(node);
      if (!own || !want.includes(own) || !first || /^(script|style|noscript|template|option)$/i.test(first.tagName)) continue;
      // The innermost element that says just these words, or whose own text they are.
      for (let el = first; el; el = up(el)) {
        const said = own === want ? want : zcKey(zcSaid(el));
        if (said === want) { put(el); break; }
        if (said.length > want.length) break;
      }
    }
    for (const el of root.querySelectorAll(declared)) if (called(el) === want) put(el);
  }
  // Those in reach, controls before plain words, in the page's own order: a number names the same one
  // after a press has moved the page. Of one inside another, the inner: its press rises to the other.
  let list = [], hidden = 0;
  for (const one of found.values()) {
    const reached = [...one.places].filter(zcInReach), top = reached.find(zcHittable);
    if (reached.length) list.push({ ...one, top: !!top, press: top || reached[0] });
    else hidden += 1;
  }
  const outer = holders(list.map((one) => one.key));
  list = list.filter((one) => !outer.has(one.key)).sort((a, b) => b.control - a.control || zcInOrder(a.key, b.key));
  let those = list;
  if (near) {
    // The words beside one stand in the smallest element around it that shows them: of two, the one whose own
    // lies inside the other's is meant. Words in another item of its list stand beside that one.
    const known = new Map(), items = "li, tr, article, [role=listitem], [role=row]";
    // A number there is a whole one: "order 1" does not stand beside "order 10", nor "500" beside "1,500". Words as
    // long as a refusal tells may have been cut inside one.
    const ends = /\d$/.test(near) && near.length < request.besideCap;
    const whole = new RegExp((/^\d/.test(near) ? "(?:^|[^\\d,])" : "") + literal(near) + (ends ? "(?!,?\\d)" : ""));
    const shows = (el) => { if (!known.has(el)) known.set(el, whole.test(zcKey(zcShown(el).join(" ")))); return known.get(el); };
    for (const one of list) {
      let at = one.press, from = null, item = null;
      while (at && !shows(at)) { if (at.matches(items)) item = at; [from, at] = [at, zcAround(at)]; }
      const elsewhere = at && from && from.matches(items) && [...at.children].some((other) => other !== from && other.matches(items) && shows(other));
      // The only one of its kind is told from no other: words that stand in no item are not beside one whose item
      // says more than it does.
      const outside = at && item && !around(at, items) && ![want, zcKey(zcSaid(one.key))].includes(zcKey(zcSaid(item)))
        && !list.some((other) => other !== one && other.control === one.control);
      one.beside = elsewhere || outside ? null : at;
    }
    const wider = holders(list.map((one) => one.beside).filter(Boolean));
    those = list.filter((one) => one.beside && !wider.has(one.beside));
    // A heading closer to them than the control of its own words is not pressed in its place: both are told.
    if (those.length && !those[0].control && list.some((one) => one.control && one.beside)) those = [];
  }
  // Of several, the one a person means by the words: a control before plain words, what an open dialog holds before
  // what it shuts away, what a page tells a reader before what it hides from one (an open dialog it forgot to tell is
  // not hidden), a button called just so before the field it stands by, and what is called just so before what has the
  // words on a line, unless both are rows of one list: there, to say nothing else is not to be meant.
  const prefer = (meant) => { const some = those.filter(meant); if (some.length) those = some; };
  prefer((one) => one.control);
  const modals = those.filter((one) => one.top).map((one) => around(one.press, "dialog:modal, [aria-modal=true]"));
  if (modals[0] && modals.every((one) => one === modals[0])) prefer((one) => zcStandsIn(one.press, modals[0]));
  prefer((one) => !around(one.key, "[aria-hidden=true]:not(dialog, [role=dialog], [role=alertdialog]), [inert]"));
  if (those.some((one) => one.whole && !typed(one.key))) prefer((one) => !typed(one.key));
  // What holds one of two, under the smallest element around both.
  const under = (one, other) => { let at = one.press; for (let up = zcAround(at); up && !zcStandsIn(other.press, up); up = zcAround(up)) at = up; return at.tagName; };
  const sole = those.find((one) => one.whole);
  if (sole && !those.some((one) => !one.whole && under(one, sole) === under(sole, one))) prefer((one) => one.whole);
  // Where no control is so named, those whose names hold the words: one of them may be meant, and not the plain
  // words, which only a button or a link that says them as words can be. What these stand in is not told: a press on
  // them reaches it.
  const spelled = new RegExp((/^[a-z0-9]/.test(want) ? "(?<![a-z0-9])" : "") + literal(want) + (/[a-z0-9]$/.test(want) ? "(?![a-z0-9])" : ""));
  const spells = (el) => list.length ? !typed(el) && spelled.test(called(el)) : called(el).includes(want);
  const holds = list.some((one) => one.control) ? [] : zcRoots().flatMap((root) => [...root.querySelectorAll(declared)])
    .filter((el) => !outer.has(el) && spells(el) && (el.matches(kinds) || little(el)) && zcInReach(el));
  // Links that lead off this page to one address, with nothing on them that tells them apart, are one. What the
  // page's own header, footer or nav bar - the only one of its kind that stands in no piece of the page, nor in
  // another of these - keeps on its one such link is for its counters.
  const pieces = "main, [role=main], article, section, li, tr";
  const leads = ({ key }) => {
    const link = key.closest("a[href]"), [to, here] = link ? [link.href, link.baseURI].map((at) => String(at).split("#")[0]) : [];
    if (!link || !/^https?:/.test(to) || to === here || link.matches(request.listens.join(","))) return null;
    const bar = link.closest("header, footer") || link.closest("nav");
    const bars = bar ? [...bar.ownerDocument.querySelectorAll(bar.tagName)].filter((one) => !one.closest(pieces) && !one.parentElement.closest("header, footer")) : [];
    const counted = bars.length === 1 && bars[0] === bar && those.filter((one) => zcStandsIn(one.key, bar)).length === 1;
    return [link.href, ...(counted ? [] : [...link.attributes].filter((one) => one.name.startsWith("data-")).map((one) => one.value))].join(" ");
  };
  const to = those.length > 1 && leads(those[0]), same = to && those.every((one) => leads(one) === to);
  const { nth } = request;
  // A name too long to tell whole says that it is cut.
  const name = (el) => {
    const whole = zcWords(zcMarkName(el), Infinity);
    return whole.length > request.labelCap ? zcCut(whole, request.labelCap) + "…" : whole;
  };
  // Plain words may do nothing, and a control beside them what they say (a fold's title): the few of the smallest box
  // around them that holds any.
  const nearest = (el) => {
    for (let at = el; at && !/^(html|body)$/i.test(at.tagName); at = zcAround(at)) {
      const some = [...at.querySelectorAll(kinds)].filter((each) => !typed(each) && zcMarkName(each) && zcInReach(each));
      if (some.length) return some.length > request.nearCap ? [] : some.map(name);
    }
    return [];
  };
  const one = nth ? list[nth - 1] : those.length === 1 || same ? those.find((each) => each.top) || those[0] : null;
  if (one && (nth || one.control || !holds.length)) {
    return { element: one.press, own: [one.key, ...(one.key.labels || [])], meant: [...one.meant],
      told: { epoch: zcEpoch(), control: one.control, others: list.length - (nth ? 1 : those.length),
        ...(one.control ? {} : { beside: nearest(one.press) }) } };
  }
  // Each is told with the words of its card: the last element around it that holds no other of its kind.
  const card = ({ press, control }) => {
    const others = list.filter((each) => each.control === control && each.press !== press).map((each) => each.press);
    let held = press;
    for (let at = zcAround(held); at && !/^(html|body)$/i.test(at.tagName) && !others.some((other) => zcStandsIn(other, at)); at = zcAround(at)) held = at;
    return zcShown(held).join(" ");
  };
  const told = (press, control, beside) => ({ role: zcWords(zcMarkRole(press) || (control ? "" : "text"), request.labelCap),
    label: name(press), beside: zcKey(beside) === want ? "" : zcWords(beside, request.besideCap) });
  return { none: { found: list.length, hidden, list: list.slice(0, request.listCap).map((each) => told(each.press, each.control, card(each))),
    holds: holds.slice(0, request.listCap).map((el) => told(el, true, "")) } };
};
"##;

/// The `marks` walk: every markable control in the viewport — those that
/// declare a kind, and those that only look pressable — in document
/// order, inside the frames of the page's own origin and its open shadow
/// roots too, with whether a person could hit it — what is on top at its
/// centre is it, a child of it, or an ancestor around it, never a different
/// control (the obscured-element rule of
/// [[a-mark-presses-only-what-a-person-could-hit]]) — and, in the same pass
/// (t-6721), each hittable field's words and value and the containers,
/// images and rows on screen, with the document they were all read in.
///
/// One synchronous pass is one state of the page unless page code the pass
/// itself runs (a getter, an overridden method) changes it underneath: a
/// `MutationObserver`'s pending records and a second read of each field's
/// value catch that, a second pass reads the state it left, and a page that
/// moves on every read is refused whole (`document_moving`) rather than
/// answered in two states.
pub(crate) const BROWSER_MARKS_BODY: &str = r#"
const declared = request.selectors.join(",");
// The controls on screen that declare no kind, by what a person sees of them:
// the label over a box no press would reach (`CLICK_BODY`'s own test), in that
// box's place, and the outermost element that shows a pointer its surroundings
// do not, has words, and neither stands inside a declared control nor holds one.
const plainControls = (roots, controls) => {
  const vw = window.innerWidth, vh = window.innerHeight;
  const pointer = (el) => getComputedStyle(el).cursor === "pointer";
  const reached = (el) => {
    const r = zcBox(el);
    return zcHittable(el) && zcStandsIn(zcHit(r.left + r.width / 2, r.top + r.height / 2), el);
  };
  const holders = new Set();
  for (const one of controls) for (let at = zcAround(one); at && !holders.has(at); at = zcAround(at)) holders.add(at);
  const within = (el) => {
    for (let at = zcAround(el); at; at = zcAround(at)) if (at.matches(declared)) return true;
    return false;
  };
  const plain = [], replaced = new Set();
  let scanned = 0;
  for (const el of roots.flatMap((root) => root === document && !root.body ? [] : [...(root.body || root).querySelectorAll("*")])) {
    if ((scanned += 1) > request.scanCap) break;
    const r = zcBox(el);
    if (!(r.width > 0 && r.height > 0)) continue;
    if (r.bottom <= 0 || r.right <= 0 || r.top >= vh || r.left >= vw) continue;
    if (el.matches(declared)) continue;
    const named = zcMarkTag(el) === "label" ? el.control : null;
    const wanted = named ? zcMarkBox(named) && !named.matches(":disabled") && !reached(named)
      : pointer(el) && !pointer(zcAround(el)) && !within(el) && !holders.has(el);
    if (!wanted || !zcHittable(el)) continue;
    const words = zcMarkName(el);
    if (!words || words.length > request.plainWordCap) continue;
    plain.push(el);
    if (named) replaced.add(named);
  }
  return { plain, replaced };
};
// The card of each control that shares its name on the page: how many steps
// around it the last element stands that holds no other of them, and whether
// another of them has such a card beside it, as in a list.
const cardsOf = (controls) => {
  const named = new Map(), cards = new Map();
  for (const el of controls) {
    const name = zcMarkTag(el) + " " + ((el.getAttribute("aria-label") || el.textContent).trim() || zcMarkName(el));
    if (named.has(name)) named.get(name).push(el);
    else named.set(name, [el]);
  }
  for (const twins of named.values()) {
    if (twins.length < 2) continue;
    const held = new Map();
    for (const el of twins) for (let at = zcAround(el); at; at = zcAround(at)) held.set(at, (held.get(at) || 0) + 1);
    const found = twins.map((el) => {
      let up = 0, list = zcAround(el);
      for (; held.get(list) === 1; list = zcAround(list)) up += 1;
      return { el, up, list };
    });
    for (const one of found) {
      const beside = found.some((other) => other !== one && other.list === one.list && other.up === one.up);
      cards.set(one.el, { up: one.up, beside });
    }
  }
  return cards;
};
const readPass = (roots) => {
  const controls = roots.flatMap((root) => [...root.querySelectorAll(declared)]);
  const { plain, replaced } = plainControls(roots, controls);
  const seen = [...controls, ...plain].filter((el) => !replaced.has(el)).sort(zcInOrder);
  const cards = cardsOf(seen);
  const vw = window.innerWidth, vh = window.innerHeight;
  const faces = [];
  const fields = [];
  for (const el of seen) {
    if (el.matches && el.matches('[contenteditable="false"]')) continue;
    const r = zcBox(el);
    if (!(r.width > 0 && r.height > 0)) continue;
    if (r.bottom <= 0 || r.right <= 0 || r.top >= vh || r.left >= vw) continue;
    const face = zcMarkFace(el);
    const hit = zcHittable(el);
    face.hit = hit;
    const card = hit && cards.get(el), near = card ? zcBeside(el, card.up, request.besideCap) : "";
    if (near) Object.assign(face, { near, nearUp: card.beside ? card.up : 0 });
    const field = hit ? zcFieldFacts(el, request) : null;
    if (field) face.field = field.facts;
    // Inside a frame every control is pinned to the frame's page.
    if (field || (hit && el.ownerDocument !== document)) {
      face.valueDigest = zcValueDigest(el);
      fields.push([el, face.valueDigest]);
    }
    faces.push(face);
  }
  return { faces, fields, observed: zcObserved(request, roots),
    viewport: { width: vw, height: vh, dpr: window.devicePixelRatio || 1 } };
};
const changes = new MutationObserver(() => {});
let answer = null;
for (let pass = 0; pass < 2 && answer === null; pass += 1) {
  const roots = zcRoots();
  for (const root of roots) changes.observe(root, { subtree: true, childList: true, characterData: true, attributes: true });
  changes.takeRecords();
  const epoch = zcEpoch();
  const read = readPass(roots);
  const moved = changes.takeRecords().length > 0 || zcEpoch() !== epoch
    || read.fields.some(([el, digest]) => zcValueDigest(el) !== digest);
  if (!moved) {
    // A page a script draws is parsed before it shows anything to press.
    const undrawn = !read.faces.some((face) => face.hit)
      && Date.now() - performance.timing.domInteractive < request.parseWait;
    answer = { faces: read.faces, viewport: read.viewport, loading: document.readyState === "loading",
      arriving: undrawn || zcArriving(roots, document[Symbol.for(request.watch)], request.parseWait),
      snapshot: { [request.keys.epoch]: epoch, ...read.observed } };
  }
}
changes.disconnect();
if (answer === null) return zcFail("document_moving");
return zcEncode({ ok: true, value: answer }, request.answerCap);
"#;

/// The click-by-mark re-measure: the control at the mark's selector as it
/// stands now, for the core pin to judge before the press — its face, the
/// document it stands in and the digest of what it holds (t-6721). A
/// selector that resolves to nothing answers `found: false`.
pub(crate) const BROWSER_REMEASURE_BODY: &str = r#"
const el = zcSelect(request.selector).element;
if (!el) return zcEncode({ ok: true, value: { found: false } });
const face = zcMarkFace(el);
face.found = true;
if (request.up) face.near = zcBeside(el, request.up, request.besideCap);
face.documentEpoch = zcEpoch();
face.valueDigest = zcValueDigest(el);
return zcEncode({ ok: true, value: face });
"#;

/// One pane's last `marks` answer, kept under its label so `click --mark N`
/// and `screenshot --marks` read the very numbers the agent saw, the
/// viewport those rects were measured in so the picture can place them, and
/// what the look pinned each number to beyond its face — the document it was
/// read in and, for a field, the digest of what it held (t-6721).
struct BrowserMarkTable {
    marks: Vec<BrowserMark>,
    viewport_width: f64,
    epoch: String,
    values: std::collections::BTreeMap<usize, String>,
    /// Whether the document was still being parsed when the look answered: its
    /// wait is spent ([`read_parsed`]).
    parsing: bool,
    made: std::time::Instant,
}

impl BrowserMarkTable {
    /// What the look knew about mark `n` beyond its face.
    fn pin_of(&self, n: usize) -> BrowserLookPin {
        BrowserLookPin {
            document_epoch: self.epoch.clone(),
            value_digest: self.values.get(&n).cloned(),
        }
    }
}

fn browser_marks_store()
-> &'static std::sync::Mutex<std::collections::HashMap<String, BrowserMarkTable>> {
    static MARKS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, BrowserMarkTable>>,
    > = std::sync::OnceLock::new();
    MARKS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

pub(crate) fn forget_workspace_observation(label: &str) {
    browser_marks_store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(label);
    take_held_settle(label);
    form::forget_form(label);
}

fn remember_marks(label: &str, look: &BrowserLook, parsing: bool) {
    browser_marks_store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(
            label.to_string(),
            BrowserMarkTable {
                marks: look.marks.clone(),
                viewport_width: look.viewport_width,
                epoch: look.epoch.clone(),
                values: look.values.clone(),
                parsing,
                made: std::time::Instant::now(),
            },
        );
}

/// The pane's last marks table — refused when there is none, or when it is
/// older than the cache's max age (the agent looks again with `marks`).
fn recall_table<T>(label: &str, read: impl FnOnce(&BrowserMarkTable) -> T) -> Result<T, String> {
    let held = browser_marks_store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let table = held.get(label).ok_or_else(|| {
        format!("이 판의 marks 답이 없습니다 — 먼저 `zerocode-browser marks {label}`")
    })?;
    if cache::is_expired(table.made, std::time::Instant::now()) {
        return Err(format!(
            "marks 답이 {}초보다 오래됐습니다 — 다시 `zerocode-browser marks {label}`",
            cache::MAX_AGE.as_secs()
        ));
    }
    Ok(read(table))
}

/// The pane's last marks and the viewport they were measured in.
fn recall_marks(label: &str) -> Result<(Vec<BrowserMark>, f64), String> {
    recall_table(label, |table| (table.marks.clone(), table.viewport_width))
}

/// One marks answer, read: the numbers the core gave the hittable faces, the
/// viewport they were measured in, and what the page read beside them in the
/// same pass — its document, the numbered fields, and the containers, images
/// and rows ([`zerocode_core::screen_action::snapshot`]) — with the window's
/// clock at the answer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BrowserLook {
    pub(crate) marks: Vec<BrowserMark>,
    pub(crate) viewport_width: f64,
    pub(crate) epoch: String,
    pub(crate) at_ms: i64,
    pub(crate) fields: Vec<serde_json::Value>,
    /// The containers, images and rows, under the keys the question reads
    /// them by ([`zerocode_core::screen_action::Observe::key`]).
    pub(crate) observed: Vec<(&'static str, serde_json::Value)>,
    /// Each field's value digest, by the number it presses by — the pin's,
    /// never printed.
    pub(crate) values: std::collections::BTreeMap<usize, String>,
    /// How the pane's settle-later press settled before this look read the
    /// page (t-9712) — `None` when no press was waiting for one.
    pub(crate) settle: Option<SettleReport>,
}

/// The key a face carries its field's words under, and its value's digest —
/// the page script's own words to the door, never the answer's.
const FACE_FIELD_KEY: &str = "field";
const FACE_VALUE_DIGEST_KEY: &str = "valueDigest";
/// Whether a field holds a secret, as the page says it: not under the
/// question's own key ([`zerocode_core::screen_action::snapshot::FIELD_SECRET_KEY`]),
/// which the page's encoder hides with every key that names a secret.
const FACE_FIELD_MASKED_KEY: &str = "masked";
/// The key the page answers what it read beside its numbers under.
const LOOK_SNAPSHOT_KEY: &str = "snapshot";
/// Whether the look read a document still being parsed, and whether it or a
/// frame on it is still to show anything to press ([`read_parsed`]).
const LOOK_LOADING_KEY: &str = "loading";
const LOOK_ARRIVING_KEY: &str = "arriving";

/// Read the page's marks answer into a look: the faces numbered by the core
/// (`number_marks`), each hittable field's words carried over to the number
/// it went to ([`numbered_faces`]) — its value only when the page said in so
/// many words that it holds no secret — and the document and candidates
/// the same pass read.
pub(crate) fn look_of(value: &serde_json::Value, at_ms: i64) -> Result<BrowserLook, String> {
    use zerocode_core::screen_action::{Observe, snapshot};
    let said_faces = value
        .get("faces")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let faces: Vec<BrowserFace> = serde_json::from_value(said_faces.clone())
        .map_err(|_| "브라우저 판의 마크를 읽을 수 없습니다".to_string())?;
    let marks = number_marks(&faces);
    let mut fields = Vec::new();
    let mut values = std::collections::BTreeMap::new();
    for (place, mark, _) in numbered_faces(&faces) {
        let Some(said) = said_faces.get(place) else {
            continue;
        };
        if let Some(serde_json::Value::Object(words)) = said.get(FACE_FIELD_KEY) {
            let mut field = serde_json::Map::new();
            field.insert(snapshot::FIELD_MARK_KEY.to_string(), mark.into());
            field.extend(words.clone());
            let plain = field.remove(FACE_FIELD_MASKED_KEY) == Some(serde_json::Value::Bool(false));
            field.insert(snapshot::FIELD_SECRET_KEY.to_string(), (!plain).into());
            if !plain {
                field.insert(snapshot::FIELD_VALUE_KEY.to_string(), "".into());
            }
            fields.push(serde_json::Value::Object(field));
        }
        if let Some(digest) = said
            .get(FACE_VALUE_DIGEST_KEY)
            .and_then(serde_json::Value::as_str)
        {
            values.insert(mark, digest.to_string());
        }
    }
    let read = value.get(LOOK_SNAPSHOT_KEY);
    let epoch = read
        .and_then(|read| read.get(snapshot::EPOCH_KEY))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    let observed = Observe::ALL
        .iter()
        .map(|head| {
            let list = read
                .and_then(|read| read.get(head.key()))
                .filter(|list| list.is_array())
                .cloned()
                .unwrap_or_else(|| serde_json::Value::Array(Vec::new()));
            (head.key(), list)
        })
        .collect();
    let viewport_width = value
        .pointer("/viewport/width")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0);
    Ok(BrowserLook {
        marks,
        viewport_width,
        epoch,
        at_ms,
        fields,
        observed,
        values,
        settle: None,
    })
}

/// What `automate_marks` hands the page: the controls it numbers, and every
/// table, key and cap the snapshot reads by — each from its one place: the
/// door's tables (`agent_browser`), the question's keys and caps
/// (`screen_action`, `jev::SCREEN_CANDIDATE_CAP`) and the value seat's cap on
/// a value (`type_value`).
pub(crate) fn marks_request() -> serde_json::Value {
    use zerocode_core::agent_browser::{
        BROWSER_FIELD_HEADINGS, BROWSER_FIELD_REGIONS, BROWSER_OBSERVED_CHROME,
        BROWSER_OBSERVED_CONTAINERS, BROWSER_OBSERVED_IMAGE_MIN_PX, BROWSER_OBSERVED_IMAGES,
        BROWSER_OBSERVED_ROWS,
    };
    use zerocode_core::screen_action::{OBSERVED_CHAR_CAP, Observe, snapshot};
    serde_json::json!({
        "selectors": BROWSER_MARKABLE,
        "scanCap": BROWSER_PLAIN_SCAN_CAP,
        "plainWordCap": BROWSER_PLAIN_WORD_CAP,
        "besideCap": BROWSER_BESIDE_CHARS,
        "answerCap": BROWSER_CALLBACK_CAP,
        "watch": settle_watch(),
        "parseWait": BROWSER_PARSE_WAIT_MS,
        "keys": {
            "epoch": snapshot::EPOCH_KEY,
            "kind": snapshot::FIELD_KIND_KEY,
            "secret": snapshot::FIELD_SECRET_KEY,
            "label": snapshot::LABEL_KEY,
            "placeholder": snapshot::FIELD_PLACEHOLDER_KEY,
            "near": snapshot::FIELD_NEAR_KEY,
            "value": snapshot::FIELD_VALUE_KEY,
            "search": snapshot::FIELD_SEARCH_KEY,
            "role": snapshot::ROLE_KEY,
            "count": snapshot::COUNT_KEY,
            "alt": snapshot::ALT_KEY,
            "width": snapshot::WIDTH_KEY,
            "height": snapshot::HEIGHT_KEY,
            "text": snapshot::TEXT_KEY,
            "selector": snapshot::SELECTOR_KEY,
            "containers": Observe::Container.key(),
            "images": Observe::Image.key(),
            "rows": Observe::Row.key(),
        },
        "observed": {
            "containers": BROWSER_OBSERVED_CONTAINERS,
            "rows": BROWSER_OBSERVED_ROWS,
            "images": BROWSER_OBSERVED_IMAGES,
            "chrome": BROWSER_OBSERVED_CHROME,
            "cap": zerocode_core::jev::SCREEN_CANDIDATE_CAP,
            "imageMinPx": BROWSER_OBSERVED_IMAGE_MIN_PX,
        },
        "field": {
            "regions": BROWSER_FIELD_REGIONS,
            "headings": BROWSER_FIELD_HEADINGS,
            "search": search_words(),
        },
        "wordCap": OBSERVED_CHAR_CAP,
        "valueCap": zerocode_core::type_value::asked().value_char_cap,
    })
}

/// Walk the page for the controls a person could hit, number the hittable
/// ones in document order (the core's pure step), and remember them under the
/// pane's label — finishing first a settle the pane's last press left for
/// later ([`look_after_held_settle`], t-9712).
pub(crate) async fn automate_marks(
    app: &AppHandle,
    state: &AppState,
    label: &str,
) -> Result<BrowserLook, String> {
    look_after_held_settle(
        label,
        browser_pane_of(app, state, label),
        |pane, held| async move { settle_after_press(&pane, &held.epoch, held.since).await },
        |pane| async move { read_look(&pane, label).await },
    )
    .await
}

/// Chromium(CEF) CDP `Accessibility.getFullAXTree`로 페이지 접근성 트리를
/// 읽어 간결한 들여쓰기 텍스트로 반환한다 (`zerocode-browser marks <label> --ax`).
#[cfg(target_os = "macos")]
pub(crate) async fn automate_marks_ax(
    app: &AppHandle,
    state: &AppState,
    label: &str,
) -> Result<zerocode_core::agent_browser::AxTreeSummary, String> {
    let held = take_held_settle(label);
    let pane = browser_pane_of(app, state, label).map_err(|why| match held {
        Some(_) => format!("{why} ({})", settle_unheard_fact()),
        None => why,
    })?;
    let settle = match held {
        Some(held) => Some(settle_after_press(&pane, &held.epoch, held.since).await),
        None => None,
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    pane.devtools_json(
        "Accessibility.getFullAXTree",
        serde_json::json!({}),
        move |raw| {
            let _ = tx.send(raw);
        },
    )
    .map_err(|why| match &settle {
        Some(settle) => format!("{why} ({})", settle_facts(settle)),
        None => why,
    })?;
    let raw = tokio::time::timeout(BROWSER_CALLBACK_DEADLINE, rx)
        .await
        .map_err(|_| PAGE_TIMED_OUT.to_string())?
        .map_err(|_| PAGE_GONE.to_string())
        .map_err(|why| match &settle {
            Some(settle) => format!("{why} ({})", settle_facts(settle)),
            None => why,
        })?;
    let parsed: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|error| format!("Accessibility.getFullAXTree 응답을 읽지 못했습니다: {error}"))?;
    if let Some(error) = parsed.get("error") {
        let message = error
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Accessibility.getFullAXTree 호출에 실패했습니다");
        return Err(message.to_string());
    }
    let nodes = parsed
        .get("nodes")
        .or_else(|| parsed.pointer("/result/nodes"))
        .and_then(serde_json::Value::as_array)
        .or_else(|| parsed.as_array())
        .ok_or_else(|| "Accessibility.getFullAXTree 결과에 nodes가 없습니다".to_string())?;
    let plain = plain_ax_fields(&pane, nodes).await;
    Ok(zerocode_core::agent_browser::format_ax_tree(
        nodes,
        &plain,
        zerocode_core::agent_browser::BROWSER_AX_TREE_CAP,
    ))
}

/// The fields of an AX tree that the page door's secret rule clears
/// (`zcSecretField`, t-158182): each one's element read by CDP
/// `DOM.describeNode`, which tracks nothing, and judged by
/// [`zerocode_core::agent_browser::described_plain`]. All are asked at once
/// and heard within the door's one wait; a field not described in time, or
/// past the first 256, stays uncleared — its value unsaid.
#[cfg(target_os = "macos")]
async fn plain_ax_fields(
    pane: &BrowserPane,
    nodes: &[serde_json::Value],
) -> std::collections::HashSet<i64> {
    const FIELDS_ASKED: usize = 256;
    let asked: Vec<_> = zerocode_core::agent_browser::ax_fields(nodes)
        .into_iter()
        .take(FIELDS_ASKED)
        .filter_map(|id| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            pane.devtools_json(
                "DOM.describeNode",
                serde_json::json!({ "backendNodeId": id }),
                move |raw| {
                    let _ = tx.send(raw);
                },
            )
            .ok()
            .map(|()| (id, rx))
        })
        .collect();
    let until = tokio::time::Instant::now() + BROWSER_CALLBACK_DEADLINE;
    let mut plain = std::collections::HashSet::new();
    for (id, heard) in asked {
        if let Ok(Ok(raw)) = tokio::time::timeout_at(until, heard).await
            && serde_json::from_str::<serde_json::Value>(&raw)
                .is_ok_and(|said| zerocode_core::agent_browser::described_plain(&said))
        {
            plain.insert(id);
        }
    }
    plain
}

#[cfg(not(target_os = "macos"))]
pub(crate) async fn automate_marks_ax(
    _app: &AppHandle,
    _state: &AppState,
    label: &str,
) -> Result<zerocode_core::agent_browser::AxTreeSummary, String> {
    Err(format!(
        "Accessibility tree snapshot (`marks --ax`) requires the Chromium (CEF) browser engine; use `zerocode-browser marks {label}` or `zerocode-browser fields {label}` on this build"
    ))
}

/// A look that first finishes the settle the pane's last press left for
/// later (`--settle-later`, t-9712): the held settle is taken — once — and
/// ended by `settle` on the pane, by the one settle road, before `read` reads
/// the page, and the look says how it ended; with none held it reads at once.
/// A pane gone before the settle could be finished answers so, the settle
/// said `unknown`; a read that fails after it says how the settle ended in
/// its refusal — no settle is dropped without a word. `automate_marks`' own
/// road, apart from the window.
pub(crate) async fn look_after_held_settle<P, S, SF, R, RF>(
    label: &str,
    pane: Result<P, String>,
    settle: S,
    read: R,
) -> Result<BrowserLook, String>
where
    P: Clone,
    S: FnOnce(P, HeldSettle) -> SF,
    SF: std::future::Future<Output = SettleReport>,
    R: FnOnce(P) -> RF,
    RF: std::future::Future<Output = Result<BrowserLook, String>>,
{
    let held = take_held_settle(label);
    let pane = pane.map_err(|why| match held {
        Some(_) => format!("{why} ({})", settle_unheard_fact()),
        None => why,
    })?;
    let settle = match held {
        Some(held) => Some(settle(pane.clone(), held).await),
        None => None,
    };
    let mut look = read(pane).await.map_err(|why| match &settle {
        Some(settle) => format!("{why} ({})", settle_facts(settle)),
        None => why,
    })?;
    look.settle = settle;
    Ok(look)
}

/// Whether a look's page says its document is still being parsed.
fn still_parsing(page: &serde_json::Value) -> bool {
    page.get(LOOK_LOADING_KEY) == Some(&serde_json::Value::Bool(true))
}

/// Read a page's look with `read` until its document is parsed and it and its
/// frames show their pages, or until [`BROWSER_PARSE_WAIT_MS`] is spent: then
/// the last page read answers as it stands. A document still being parsed may
/// not have drawn its controls yet, one its script draws has none right after
/// it, and a frame on its way still shows its old ones. `waited` is the
/// document an earlier look already waited out: one that shows controls is not
/// waited for twice, so a page that streams on and on costs a walk its wait
/// once. A frame goes from page to page inside one document, and the page
/// itself says when each has had its wait. Each read is handed the time it may
/// take, and only a first read that fails is refused.
pub(crate) async fn read_parsed<R, RF>(
    waited: Option<&str>,
    mut read: R,
) -> Result<serde_json::Value, String>
where
    R: FnMut(Duration) -> RF,
    RF: std::future::Future<Output = Result<serde_json::Value, String>>,
{
    use zerocode_core::screen_action::snapshot::EPOCH_KEY;
    let began = tokio::time::Instant::now();
    let left = || Duration::from_millis(BROWSER_PARSE_WAIT_MS).saturating_sub(began.elapsed());
    let mut page = read(BROWSER_CALLBACK_DEADLINE).await?;
    loop {
        let spent = waited.is_some()
            && page[LOOK_SNAPSHOT_KEY][EPOCH_KEY].as_str() == waited
            && page["faces"]
                .as_array()
                .is_some_and(|faces| !faces.is_empty());
        let arriving = page.get(LOOK_ARRIVING_KEY) == Some(&serde_json::Value::Bool(true));
        if !(arriving || (still_parsing(&page) && !spent)) || left().is_zero() {
            return Ok(page);
        }
        tokio::time::sleep(Duration::from_millis(BROWSER_SETTLE_QUIET_MS).min(left())).await;
        if !left().is_zero()
            && let Ok(later) = read(left()).await
        {
            page = later;
        }
    }
}

/// One look at `pane`, numbered by the core and remembered under `label` —
/// what `marks` reads, and what a settle-later press answers with.
async fn read_look(pane: &BrowserPane, label: &str) -> Result<BrowserLook, String> {
    let script = automation_script(
        &marks_request(),
        &format!("{BROWSER_OBSERVE_HELPERS}\n{BROWSER_MARK_HELPERS}\n{BROWSER_MARKS_BODY}"),
    );
    let waited = recall_table(label, |table| table.parsing.then(|| table.epoch.clone()))
        .ok()
        .flatten();
    let page = read_parsed(waited.as_deref(), |left| {
        let script = script.clone();
        async move { page_value(page_json(pane, script, left).await?) }
    })
    .await?;
    let look = look_of(&page, epoch_ms_now())?;
    remember_marks(label, &look, still_parsing(&page));
    Ok(look)
}

/// A marks answer's items, in CSS pixels plus the centre a legend reads.
pub(crate) fn marks_items(marks: &[BrowserMark]) -> Vec<serde_json::Value> {
    marks
        .iter()
        .map(|mark| {
            let mut item = serde_json::json!({
                "mark": mark.mark,
                "role": mark.role,
                "tag": mark.tag,
                "label": mark.label,
                "selector": mark.selector,
                "x": mark.x,
                "y": mark.y,
                "width": mark.width,
                "height": mark.height,
                "centerX": mark.x + mark.width / 2.0,
                "centerY": mark.y + mark.height / 2.0,
            });
            if !mark.near.is_empty() {
                item[NEAR_KEY] = serde_json::json!(mark.near);
            }
            item
        })
        .collect()
}

/// The marks a person reads: one legend line per number (the desktop look's
/// own `legend_line`), the empty word when nothing qualified.
pub(crate) fn marks_lines(look: &BrowserLook) -> String {
    use zerocode_core::computer_use_protocol::marks::legend_line;
    let mut lines = String::new();
    // A look that finished a press's settle says how, first (t-9712).
    if let Some(settle) = &look.settle {
        lines.push_str(&format!("({})\n", settle_facts(settle)));
    }
    for item in marks_items(&look.marks) {
        if let Some(line) = legend_line(&item) {
            lines.push_str(&line);
            lines.push('\n');
        }
    }
    if lines.is_empty() {
        lines.push_str("(뷰포트에서 누를 수 있는 컨트롤이 없습니다)\n");
    }
    lines
}

/// The marks answer as a machine reads it (`--json`): the items under the
/// marks' own `items` key, their count, and the fence's own word for words
/// that came from outside.
///
/// The flag and not the markers, because this answer has a program for a
/// reader: the walk looks at a pane by running exactly this and parsing what
/// comes back (`errand::desk::look`). Wrapped in marker lines it parsed as
/// nothing at all, so every browser walk ended at its first look and the seat
/// that judges one has no rows to show for it (2026-09-19). `diagnose --json`
/// already answers this way for the same reason.
///
/// Beside the items, what the same pass of the page read (t-6721): the
/// document, the numbered fields and the containers, images and rows, under
/// the keys the walk's question reads them by, and the window's clock.
pub(crate) fn marks_json(look: &BrowserLook) -> serde_json::Value {
    use zerocode_core::computer_use_protocol::marks::ITEMS_KEY;
    use zerocode_core::screen_action::snapshot;
    let mut answer =
        serde_json::json!({ ITEMS_KEY: marks_items(&look.marks), "count": look.marks.len() });
    answer[snapshot::EPOCH_KEY] = look.epoch.clone().into();
    answer[AT_MS_KEY] = look.at_ms.into();
    answer[snapshot::FIELDS_KEY] = look.fields.clone().into();
    for (key, list) in &look.observed {
        answer[*key] = list.clone();
    }
    // How the pane's settle-later press settled before this look (t-9712).
    if let Some(settle) = &look.settle {
        answer[zerocode_core::agent_browser::BROWSER_SETTLE_KEY] =
            zerocode_core::agent_browser::settle_said(settle.state, settle.why, settle.ms);
    }
    answer[zerocode_core::untrusted::JSON_FLAG] = serde_json::Value::Bool(true);
    answer
}

/// Settle a page after a press made at `since` on its own clock, in the
/// document `epoch` (t-6721): poll the page's facts with `poll` — handed the
/// wall time the poll may take — until the core's verdict says, or the wall
/// ([`BROWSER_SETTLE_MS`]) runs out.
///
/// Each poll is handed only the wall that is left, so a page that never
/// answers holds the settle no longer than the settle's own wall; a pane
/// that is gone is `invalidated` at once; nothing here reads a frame or a
/// picture, so a hidden tab settles as a shown one does.
pub(crate) async fn settle_with<P, F>(epoch: &str, since: f64, mut poll: P) -> SettleReport
where
    P: FnMut(Duration) -> F,
    F: std::future::Future<Output = Result<serde_json::Value, String>>,
{
    let wall = Duration::from_millis(BROWSER_SETTLE_MS);
    let began = tokio::time::Instant::now();
    let mut polls = 0;
    let mut hidden = None;
    let mut why = SettleWhy::Unanswered;
    let ended = |state, why, polls, hidden| SettleReport {
        state,
        why,
        ms: u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
        polls,
        hidden,
    };
    loop {
        let left = wall.saturating_sub(began.elapsed());
        if left.is_zero() {
            return ended(Settle::NotReady, why, polls, hidden);
        }
        polls += 1;
        let facts = match poll(left).await {
            Ok(reply) => page_value(reply)
                .ok()
                .and_then(|value| serde_json::from_value::<SettleFacts>(value).ok()),
            Err(error) if error == PAGE_SEND_FAILED || error == PAGE_GONE => {
                return ended(Settle::Invalidated, SettleWhy::Gone, polls, hidden);
            }
            // The poll spent the wall that was left.
            Err(error) if error == PAGE_TIMED_OUT => {
                why = SettleWhy::Unanswered;
                continue;
            }
            Err(_) => None,
        };
        let Some(facts) = facts else {
            why = SettleWhy::Unanswered;
            tokio::time::sleep(
                Duration::from_millis(BROWSER_SETTLE_QUIET_MS)
                    .min(wall.saturating_sub(began.elapsed())),
            )
            .await;
            continue;
        };
        hidden = Some(facts.hidden);
        if let Some((state, verdict)) = settle_verdict(&facts, epoch, since) {
            return ended(state, verdict, polls, hidden);
        }
        why = if facts.busy {
            SettleWhy::Busy
        } else {
            SettleWhy::Moving
        };
        tokio::time::sleep(
            Duration::from_millis(settle_wait_ms(&facts, since))
                .min(wall.saturating_sub(began.elapsed())),
        )
        .await;
    }
}

/// The name the settle's watch is kept under on a document: the guest's own
/// slot name, so no brand-specific word reaches the page.
fn settle_watch() -> &'static str {
    BROWSER_GUEST_KEY.trim()
}

/// Settle `pane` after a press made at `since` on its clock in document
/// `epoch` — the page's own facts, polled by the one settle road.
async fn settle_after_press(pane: &BrowserPane, epoch: &str, since: Option<f64>) -> SettleReport {
    let script = automation_script(
        &serde_json::json!({
            "watch": settle_watch(),
            "busy": BROWSER_SETTLE_BUSY.join(","),
            "parseWait": BROWSER_PARSE_WAIT_MS,
        }),
        &format!("{BROWSER_OBSERVE_HELPERS}\n{BROWSER_SETTLE_BODY}"),
    );
    // Without the press's clock, stillness counts from the document's last
    // change alone.
    let since = since.unwrap_or(f64::NEG_INFINITY);
    settle_with(epoch, since, |left| page_json(pane, script.clone(), left)).await
}

/// `click <label> --mark N`: press the control numbered N on the pane's last
/// marks, but only after re-measuring it and proving the pin still holds — a
/// control that moved or changed, or a selector the page can no longer find,
/// is refused (`mark_still_holds` → the marks' own `pin_broken`), and so is
/// one read in another document or a field whose value changed since the
/// look (`look_still_holds`, t-6721). The press itself walks `press`'s road by
/// the mark's selector, so its own visibility and on-top guards apply at the
/// moment of the press, and the page proves the document and the value again
/// right there; then the page settles, for a quarter second at most, on its
/// document's own stillness, and the press's answer says how.
pub(crate) async fn automate_click_mark(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    mark_n: usize,
) -> Result<BrowserInputReport, BrowserRefusal> {
    let PressedMark {
        pane,
        pin,
        mut report,
        ..
    } = press_mark(app, state, label, mark_n).await?;
    report.settle = Some(settle_after_press(&pane, &pin.document_epoch, report.pressed_at).await);
    Ok(report)
}

/// `click <label> --mark N --settle-later` (t-9712): the same press, answered
/// the moment it is made when it changed the page's legend — its settle held
/// for the pane's next `marks`, which finishes it before it reads — with the
/// page as the press changed it, read and numbered as a look (`None` when
/// that look could not be read: the press was made all the same). A press
/// whose page still reads the legend it was made on settles before it
/// answers, as a press without the flag does, and answers the page read after
/// its settle, saying how it settled (t-9876): nothing it left could begin a
/// judgment, and a change still to come — a result a fetch renders — lands
/// inside the settle, not after an answer that showed the page as it was.
pub(crate) async fn automate_click_mark_later(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    mark_n: usize,
) -> Result<(BrowserInputReport, Option<BrowserLook>), BrowserRefusal> {
    let PressedMark {
        pane,
        pin,
        marks,
        mut report,
    } = press_mark(app, state, label, mark_n).await?;
    let held = HeldSettle {
        epoch: pin.document_epoch,
        since: report.pressed_at,
    };
    let (settle, look) = look_after_press(
        label,
        pane,
        &marks,
        held,
        |pane, held| async move { settle_after_press(&pane, &held.epoch, held.since).await },
        |pane| async move { read_look(&pane, label).await },
    )
    .await;
    report.settle = settle;
    Ok((report, look))
}

/// `click <label> --text <words> [--near <words> | --nth <n>]`: the press of
/// the one element that shows exactly these words, found on the whole page
/// and pressed by one page script — nothing moves between the two — then
/// settled as a press by number is. Words that name none, or several, press
/// nothing ([`not_one_named`]).
pub(crate) async fn automate_click_named(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    words: &str,
    near: Option<&str>,
    nth: Option<usize>,
) -> Result<BrowserInputReport, BrowserRefusal> {
    send_after_checks(
        Ok(()),
        || browser_pane_of(app, state, label),
        |(), pane| async move {
            let request = serde_json::json!({ "named": {
                "words": words,
                "near": near,
                "nth": nth,
                "selectors": BROWSER_MARKABLE,
                "listens": BROWSER_LISTENING,
                "besideCap": BROWSER_BESIDE_CHARS,
                "plainWordCap": BROWSER_PLAIN_WORD_CAP,
                "labelCap": NAMED_LABEL_CHARS,
                "listCap": NAMED_LIST_CAP,
                "nearCap": NAMED_NEAR_CAP,
                "watch": settle_watch(),
            }});
            let body = format!(
                "{BROWSER_OBSERVE_HELPERS}\n{BROWSER_MARK_HELPERS}\n{BROWSER_NAMED_HELPERS}\n{CLICK_BODY}"
            );
            let reply = send_press(&pane, request, &body).await?;
            if reply["code"] == NOT_ONE_NAMED {
                return Err(BrowserRefusal::Unsent(not_one_named(
                    label, words, near, nth, &reply,
                )));
            }
            let value = input_value(reply)?;
            let epoch = value["epoch"].as_str().unwrap_or_default().to_string();
            let beside = named_beside(label, words, &value, near.is_some() || nth.is_some());
            let mut report = press_report(&pane, value)?;
            report.settle = Some(settle_after_press(&pane, &epoch, report.pressed_at).await);
            if let Some(limitation) = &mut report.limitation {
                limitation.push_str(&beside);
            }
            Ok(report)
        },
    )
    .await
}

/// What a press by words says beside its report: that the words were no
/// control, and that the same words stand elsewhere too — unless the caller
/// chose among them. The controls that stand beside such words are named in
/// the page's fence, with the press that takes one: a fold opens by its
/// button, not by its title.
pub(crate) fn named_beside(
    label: &str,
    words: &str,
    value: &serde_json::Value,
    chosen: bool,
) -> String {
    use zerocode_core::agent_browser::{BROWSER_CLI, CLICK_NEAR_FLAG, CLICK_TEXT_FLAG};
    let plain = match value["control"].as_bool() {
        Some(false) => " — 버튼이나 링크가 아닌 글을 눌렀습니다",
        _ => "",
    };
    let others = match value["others"].as_u64() {
        Some(others) if others > 0 && !chosen => {
            format!(" — 같은 글이 {others}곳 더 있습니다")
        }
        _ => String::new(),
    };
    let names: Vec<&str> = value["beside"].as_array().map_or_else(Vec::new, |names| {
        names.iter().filter_map(serde_json::Value::as_str).collect()
    });
    let nearest = if names.is_empty() {
        String::new()
    } else {
        format!(
            ". 바뀐 것이 없으면 곁의 버튼·링크를 누르세요: {BROWSER_CLI} click {label} {CLICK_TEXT_FLAG} <아래 이름> {CLICK_NEAR_FLAG} \"{words}\"\n{}",
            zerocode_core::untrusted::fence(label, &names.join("\n"), usize::MAX).trim_end()
        )
    };
    format!("{plain}{others}{nearest}")
}

/// Why words pressed nothing, and what the page showed for them — its own
/// words, inside the page's fence.
pub(crate) fn not_one_named(
    label: &str,
    words: &str,
    near: Option<&str>,
    nth: Option<usize>,
    reply: &serde_json::Value,
) -> String {
    use zerocode_core::agent_browser::{BROWSER_CLI, CLICK_NEAR_FLAG, CLICK_NTH_FLAG};
    #[derive(Default, Deserialize)]
    struct Shown {
        role: String,
        label: String,
        beside: String,
    }
    #[derive(Default, Deserialize)]
    struct NotOne {
        found: usize,
        hidden: usize,
        list: Vec<Shown>,
        holds: Vec<Shown>,
    }
    let none = NotOne::deserialize(reply).unwrap_or_default();
    let line = |one: &Shown| match one.beside.as_str() {
        "" => format!("{} {}", one.role, one.label),
        beside => format!("{} {} ({beside})", one.role, one.label),
    };
    let fenced =
        |lines: Vec<String>| zerocode_core::untrusted::fence(label, &lines.join("\n"), usize::MAX);
    if none.found > 0 {
        let found = none.found;
        let why = match (near, nth) {
            (_, Some(nth)) => format!("그대로인 것이 {found}곳뿐이라 {nth}번째는"),
            _ if !none.holds.is_empty() => "그대로인 것은 버튼도 링크도 아닌 글뿐이라".into(),
            (Some(near), None) => {
                format!("그대로인 {found}곳 가운데 곁에 「{near}」 글이 있는 것이 하나가 아니라")
            }
            (None, None) => format!("그대로인 것이 {found}곳이라"),
        };
        let listed = none.list.iter().enumerate();
        let mut lines: Vec<String> = listed
            .map(|(at, one)| format!("{} {}", at + 1, line(one)))
            .collect();
        if found > lines.len() {
            lines.push(format!("(+{})", found - lines.len()));
        }
        if !none.holds.is_empty() {
            lines.extend(none.holds.iter().map(|one| format!("- {}", line(one))));
            return format!(
                "「{words}」 {why} 누르지 않았습니다 — 이 말이 든 버튼이나 링크(- 줄)는 그 글 전체나 그 안의 한 줄 전체로, 글(번호 줄)은 {CLICK_NTH_FLAG} <번호>로 누르세요\n{}",
                fenced(lines)
            );
        }
        return format!(
            "「{words}」 {why} 누르지 않았습니다 — 곁의 글로 고르려면 {CLICK_NEAR_FLAG} <글>, 차례로 고르려면 {CLICK_NTH_FLAG} 1~{found}\n{}",
            fenced(lines)
        );
    }
    let nowhere = format!("「{words}」 그대로인 것이 페이지에 없어 누르지 않았습니다");
    if !none.holds.is_empty() {
        return format!(
            "{nowhere} — 이 말이 든 것은 아래와 같습니다. 글 전체나 그 안의 한 줄 전체를 쓰세요(…로 끝난 글은 잘린 것)\n{}",
            fenced(none.holds.iter().map(line).collect())
        );
    }
    let hidden = match none.hidden {
        0 => String::new(),
        hidden => format!(" (지금 안 보이는 것 {hidden}곳 — 닫힌 메뉴 안이면 먼저 여세요)"),
    };
    format!("{nowhere}{hidden} — {BROWSER_CLI} read {label}로 글을 다시 보세요")
}

/// What a settle-later press answers with, apart from the window (t-9876):
/// `read` reads the page the moment the press was made, and its legend
/// decides. Still the legend the press was made on (`pressed_on`, the marks
/// it was pinned by — taken before any look replaced the pane's table), the
/// press changed nothing a next judgment could begin on, so it settles here
/// by the one settle road (`settle`, from the press and within its own wall),
/// holds nothing, and answers the page `read` reads after, with how it
/// settled. A legend that moved holds the settle for the pane's next look
/// (t-9712) and answers the page the press changed. A first read that failed
/// shows no legend that stood still: the settle is held, as before.
pub(crate) async fn look_after_press<P, S, SF, R, RF>(
    label: &str,
    pane: P,
    pressed_on: &[BrowserMark],
    held: HeldSettle,
    settle: S,
    read: R,
) -> (Option<SettleReport>, Option<BrowserLook>)
where
    P: Clone,
    S: FnOnce(P, HeldSettle) -> SF,
    SF: std::future::Future<Output = SettleReport>,
    R: Fn(P) -> RF,
    RF: std::future::Future<Output = Result<BrowserLook, String>>,
{
    use zerocode_core::computer_use_protocol::marks::same_legend;
    let left = read(pane.clone()).await.ok();
    let stood = left
        .as_ref()
        .is_some_and(|left| same_legend(&marks_items(pressed_on), &marks_items(&left.marks)));
    if !stood {
        hold_settle(label, held);
        return (None, left);
    }
    let settled = settle(pane.clone(), held).await;
    (Some(settled), read(pane).await.ok())
}

/// A press by number, made: the pane it was made on, what the look pinned
/// the number to, the marks the look numbered — the legend the press was
/// made on (t-9876) — and the press's own report.
struct PressedMark {
    pane: BrowserPane,
    pin: BrowserLookPin,
    marks: Vec<BrowserMark>,
    report: BrowserInputReport,
}

/// The press by number both roads share: the pin proved on the pane's last
/// marks, then the one press with what the look read. Refused while the
/// pane's last settle-later press still waits for a look (t-9712): its
/// numbers are the first look's, and its settle would go unheard.
async fn press_mark(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    mark_n: usize,
) -> Result<PressedMark, BrowserRefusal> {
    send_after_checks(
        pressable_mark(label, mark_n),
        || browser_pane_of(app, state, label),
        |(marks, pin, mark), pane| async move {
            let script = automation_script(
                &serde_json::json!({
                    "selector": mark.selector,
                    "up": mark.near_up,
                    "besideCap": BROWSER_BESIDE_CHARS,
                }),
                &format!(
                    "{BROWSER_OBSERVE_HELPERS}\n{BROWSER_MARK_HELPERS}\n{BROWSER_REMEASURE_BODY}"
                ),
            );
            let reply = page_json(&pane, script, BROWSER_CALLBACK_DEADLINE).await?;
            let value = page_value(reply)?;
            let now: BrowserRemeasure = serde_json::from_value(value.clone())
                .map_err(|_| "재측정 결과를 읽을 수 없습니다".to_string())?;
            let context: BrowserRemeasureContext = serde_json::from_value(value)
                .map_err(|_| "재측정 결과를 읽을 수 없습니다".to_string())?;
            // The pin refused on a read-only re-measure: nothing was pressed
            // (t-66200).
            look_still_holds(&mark, &pin, &now, &context)
                .map_err(|error| BrowserRefusal::Unsent(error.message))?;
            let expect = serde_json::json!({
                "epoch": pin.document_epoch,
                "value": pin.value_digest,
                "watch": settle_watch(),
            });
            let report = press(&pane, &mark.selector, Some(expect)).await?;
            Ok::<_, BrowserRefusal>(PressedMark {
                pane,
                pin,
                marks,
                report,
            })
        },
    )
    .await
}

pub(crate) fn pressable_mark(
    label: &str,
    mark_n: usize,
) -> Result<(Vec<BrowserMark>, BrowserLookPin, BrowserMark), String> {
    if settle_held(label) {
        return Err(held_refusal(label));
    }
    let (marks, pin) = recall_table(label, |table| (table.marks.clone(), table.pin_of(mark_n)))?;
    let mark = mark_n
        .checked_sub(1)
        .and_then(|at| marks.get(at))
        .cloned()
        .ok_or_else(|| format!("mark {mark_n}은 이 판에 없습니다 (1–{})", marks.len()))?;
    Ok((marks, pin, mark))
}

/// A press by number whose settle was left for later (t-9712): the document
/// it was made in and the page's clock at the press — what the pane's next
/// `marks` settles against before it reads.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HeldSettle {
    pub(crate) epoch: String,
    pub(crate) since: Option<f64>,
}

fn held_settles() -> &'static std::sync::Mutex<std::collections::HashMap<String, HeldSettle>> {
    static HELD: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, HeldSettle>>,
    > = std::sync::OnceLock::new();
    HELD.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Leave `held` for the pane's next `marks` to finish.
pub(crate) fn hold_settle(label: &str, held: HeldSettle) {
    held_settles()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(label.to_string(), held);
}

/// Take the settle the pane's last press left for later, if one waits.
pub(crate) fn take_held_settle(label: &str) -> Option<HeldSettle> {
    held_settles()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(label)
}

/// Whether the pane's last press left its settle for a look still to come.
pub(crate) fn settle_held(label: &str) -> bool {
    held_settles()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains_key(label)
}

/// Why a press by number is refused while a settle waits (t-9712).
pub(crate) fn held_refusal(label: &str) -> String {
    format!(
        "이 판의 마지막 누름이 아직 정착을 기다립니다 — 먼저 `{} marks {label}`",
        zerocode_core::agent_browser::BROWSER_CLI
    )
}

/// The settle's page script (t-6721): what the page says of itself on one
/// poll — keeping the watch the press set, or setting one.
pub(crate) const BROWSER_SETTLE_BODY: &str = r#"
return zcEncode({ ok: true, value: zcSettleFacts(zcSettleWatch(request.watch), request.busy, request.parseWait) });
"#;

/// The wait's page script: what the page says on one poll of what an act set
/// off ([`ArriveFacts`]) — by its ring what its scripts asked for, by the
/// settle's own watch how long its document has stood still and whether a
/// frame of it is on its way. A page without a ring says it asked for nothing,
/// and the blank page a tab began with (`leaves`: it was opened for another)
/// that it is still loading. A page is `bare` that `read` would answer with not
/// a word, and that shows nothing without words either: also one whose headers
/// came and whose first byte did not, for it has no root to look in yet.
const BROWSER_ARRIVE_BODY: &str = r#"
const { born, asked } = window.__GUEST_STATE__?.ring?.going?.(request.since) || { born: 0, asked: [] };
const watch = zcSettleWatch(request.watch), blank = location.href === "about:blank";
const drawn = "img, svg, canvas, video, iframe, frame, object, embed, input, button, select, textarea";
const page = document.body || document.documentElement;
return zcEncode({ ok: true, value: { now: Date.now(), born, asked,
  loading: document.readyState === "loading" || (request.leaves && blank),
  bare: !blank && ![...document.querySelectorAll(drawn)].some(zcVisible) && !(page && zcShown(page).length),
  arriving: zcArriving(watch.roots, watch, request.parseWait), still: Math.round(performance.now() - watch.last) } });
"#;

/// What a page calls a field that searches it (`zcSearches`).
fn search_words() -> serde_json::Value {
    use zerocode_core::agent_browser::{BROWSER_SEARCH_NAMES, BROWSER_SEARCH_WORDS};
    serde_json::json!({ "names": BROWSER_SEARCH_NAMES, "words": BROWSER_SEARCH_WORDS })
}

/// An act as the wait counts it, by the wall clock: when it was sent, and when
/// the last of it was done — the same, but for a `fill`, which writes in
/// passes until it answers.
type Act = (u64, u64);

/// What the acts on a tab since its agent last read it may have done to the
/// page that was read, the least first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Unread {
    /// They wrote in its fields.
    Written,
    /// The last of them may be leaving it for another, or for another state of
    /// the same.
    Leaving,
    /// One before the last may have left it.
    Left,
}

impl Unread {
    /// What stands unread once `verb` was done behind what stood `before` it.
    pub(crate) fn after(verb: &str, before: Option<Self>) -> Self {
        match (verb, before) {
            ("type" | "fill", None | Some(Self::Written)) => Self::Written,
            ("type" | "fill", _) => Self::Left,
            _ => Self::Leaving,
        }
    }
}

/// What was done on a tab, as far as its agent has not read it.
#[derive(Clone, Default)]
struct Acts {
    /// The last act, until a look has waited out what it set off.
    last: Option<Act>,
    /// What stands unread, until an answer shows the page.
    unread: Option<Unread>,
    /// What the rest of a line (`a; b; c`) was written without having read, and
    /// when that line had its last answer: none yet to the command that runs.
    line: Option<(Unread, Option<tokio::time::Instant>)>,
    /// When its agent last acted here, until a window has spent that act.
    press: Option<tokio::time::Instant>,
    /// The last act, waited for or not, and when it was noted.
    acted: Option<(Act, tokio::time::Instant)>,
    /// What its agent last read here ([`BrowserReadReport::seen`]).
    given: Option<String>,
}

impl Acts {
    /// What the line that a command coming now stands in has not read.
    fn in_line(&self) -> Option<Unread> {
        let (unread, answered) = self.line?;
        answered
            .is_none_or(|answered| answered.elapsed() < BROWSER_SAME_LINE)
            .then_some(unread)
    }
}

/// Each tab's.
fn acts_on_tabs() -> std::sync::MutexGuard<'static, std::collections::HashMap<String, Acts>> {
    static ACTS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Acts>>> =
        std::sync::OnceLock::new();
    ACTS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Leave an act for the tab's next look to wait for.
pub(crate) fn note_act(label: &str, act: Act, unread: Unread) {
    let mut tabs = acts_on_tabs();
    let acts = tabs.entry(label.to_string()).or_default();
    (acts.last, acts.unread) = (Some(act), Some(unread));
    acts.acted = Some((act, tokio::time::Instant::now()));
}

fn noted(label: &str) -> Option<Acts> {
    acts_on_tabs().get(label).cloned()
}

/// How long an act lets its page open a window: what Chromium gives a person's
/// press (`kActivationLifespan`), which is spent by the first window too.
pub(crate) const BROWSER_PRESS_OPENS: Duration = Duration::from_secs(5);

/// An agent is about to act on the tab's page.
pub(crate) fn note_press(label: &str) {
    acts_on_tabs().entry(label.to_string()).or_default().press = Some(tokio::time::Instant::now());
}

/// Take the window that the tab's last act is good for, if it still is for one.
pub(crate) fn spend_press(label: &str) -> bool {
    let press = acts_on_tabs()
        .get_mut(label)
        .and_then(|acts| acts.press.take());
    press.is_some_and(|at| at.elapsed() < BROWSER_PRESS_OPENS)
}

/// How long an agent's tab stays awake after the last command on it: a page
/// goes on with what a press began while its agent thinks.
#[cfg(any(target_os = "macos", test))]
pub(crate) const BROWSER_AWAKE: Duration = Duration::from_secs(60);

/// The agents' tabs that are kept awake, each with when that ends.
#[cfg(any(target_os = "macos", test))]
fn awake_tabs()
-> std::sync::MutexGuard<'static, std::collections::HashMap<String, tokio::time::Instant>> {
    static AWAKE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, tokio::time::Instant>>,
    > = std::sync::OnceLock::new();
    AWAKE
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The tab is to be awake from now for [`BROWSER_AWAKE`]. Whether nobody keeps
/// it so yet, and the caller is to ([`awake_while`]).
#[cfg(any(target_os = "macos", test))]
pub(crate) fn note_awake(label: &str) -> bool {
    let until = tokio::time::Instant::now() + BROWSER_AWAKE;
    awake_tabs().insert(label.to_string(), until).is_none()
}

/// An agent works on its tab: the page is to run as one a person looks at.
///
/// An agent's tab stands behind the person's. Chromium gives a page nobody sees
/// the machine's lowest priority, its timers once a second and no frames: what
/// a page does 50 ms after a press came a second late, and on a busy machine
/// two pages left a press unanswered for five seconds (measured 2026-12-24).
#[cfg(target_os = "macos")]
pub(crate) fn keep_awake(app: &AppHandle, label: &str) {
    if !note_awake(label) {
        return;
    }
    let pane = BrowserPane::new(app, label.to_string());
    let label = label.to_string();
    tauri::async_runtime::spawn(async move {
        awake_while(&label, |awake| pane.stay_awake(awake)).await;
    });
}

/// Keep the tab awake until its time is over, by `wake`. A command that comes
/// while the page is being let go wakes it again; a tab that is gone ends it.
#[cfg(any(target_os = "macos", test))]
pub(crate) async fn awake_while(label: &str, wake: impl Fn(bool) -> Result<(), String>) {
    let ends = || awake_tabs().get(label).copied();
    while wake(true).is_ok() {
        while let Some(until) = ends().filter(|until| *until > tokio::time::Instant::now()) {
            tokio::time::sleep_until(until).await;
        }
        let _ = wake(false);
        let mut tabs = awake_tabs();
        if tabs
            .get(label)
            .is_none_or(|until| *until <= tokio::time::Instant::now())
        {
            tabs.remove(label);
            return;
        }
    }
    awake_tabs().remove(label);
}

/// The act that no look has waited out yet.
pub(crate) fn last_act(label: &str) -> Option<Act> {
    noted(label)?.last
}

/// What stands unread on the tab; `None` once its agent was shown the page.
pub(crate) fn unread_since(label: &str) -> Option<Unread> {
    noted(label)?.unread
}

/// A command that comes this soon after an answer was written before that
/// answer was read, as the next of its line is: of 25,675 turns the quickest
/// began 0.80 s after the answer it goes on from (seven models, 14 days of
/// records, 2026-12-23).
pub(crate) const BROWSER_SAME_LINE: Duration = Duration::from_millis(700);

/// What the command coming now was written without having read: what stands
/// unread, or what was shown or refused in the line it stands in.
pub(crate) fn unseen_since(label: &str) -> Option<Unread> {
    let acts = noted(label)?;
    acts.unread.max(acts.in_line())
}

/// A command inside a line, which stands while it runs and goes on from its
/// answer, however long that took (a `wait`, a look at a slow page).
pub(crate) struct OfLine(String);

pub(crate) fn of_line(label: &str) -> Option<OfLine> {
    let mut tabs = acts_on_tabs();
    let acts = tabs.get_mut(label)?;
    acts.line = Some((acts.in_line()?, None));
    Some(OfLine(label.to_string()))
}

impl Drop for OfLine {
    fn drop(&mut self) {
        if let Some(acts) = acts_on_tabs().get_mut(&self.0)
            && let Some((_, answered)) = &mut acts.line
        {
            *answered = Some(tokio::time::Instant::now());
        }
    }
}

/// The most an act waits for the page the act before it may be bringing: with
/// the longest act behind it, inside what the bridge waits for an answer.
pub(crate) const BROWSER_TURN_WAIT: Duration = Duration::from_secs(2);

/// `act` was waited out. One sent meanwhile is the next look's.
pub(crate) fn waited_for(label: &str, act: Act) {
    if let Some(acts) = acts_on_tabs().get_mut(label)
        && acts.last == Some(act)
    {
        acts.last = None;
    }
}

/// An answer shows the tab's agent its page: the one its last act brought, or
/// one from before it where that act was sent while the look stood. The rest of
/// its line has not read it, whatever stood unread before: the least, if nothing
/// did.
pub(crate) fn shown(label: &str) {
    let mut tabs = acts_on_tabs();
    let acts = tabs.entry(label.to_string()).or_default();
    if acts.last.is_none() {
        let unseen = acts.unread.take().max(acts.in_line());
        let unseen = unseen.unwrap_or(Unread::Written);
        acts.line = Some((unseen, Some(tokio::time::Instant::now())));
    }
}

/// How long a read asks again for a page that still says what its agent last
/// read there, and how often. Never once the act behind it is
/// [`BROWSER_ARRIVE_MS`] old: what that brings has come.
pub(crate) const BROWSER_SAME_WORDS: Duration = Duration::from_millis(600);
const BROWSER_SAME_WORDS_POLL: Duration = Duration::from_millis(100);

/// The tab's agent is given this page of it. A walk's reads are not its.
pub(crate) fn note_given(label: &str, seen: &str) {
    if crate::computer_use::confirm::agents_own() {
        let given = (!seen.is_empty()).then(|| seen.to_string());
        acts_on_tabs().entry(label.to_string()).or_default().given = given;
    }
}

/// The page a tab's agent read before it acted there.
#[derive(Debug, PartialEq)]
pub(crate) struct Former {
    pub(crate) seen: String,
    /// When the act was sent, by the wall clock.
    pub(crate) sent: u64,
    /// Until when a read that finds this page still asks for another.
    pub(crate) until: tokio::time::Instant,
}

/// That page, where the agent was shown none since its act.
pub(crate) fn given_before_act(label: &str) -> Option<Former> {
    let own = crate::computer_use::confirm::agents_own();
    let acts = noted(label).filter(|acts| own && acts.unread >= Some(Unread::Leaving))?;
    let (seen, (act, at)) = (acts.given?, acts.acted?);
    let until = (at + Duration::from_millis(BROWSER_ARRIVE_MS))
        .min(tokio::time::Instant::now() + BROWSER_SAME_WORDS);
    let sent = act.0;
    Some(Former { seen, sent, until })
}

/// A reading of a page, by `read`. One that finds the `former` page is made
/// again until another stands there or the time is over. What the other one
/// comes with is waited for by `arrive`, as behind an act that lasted until it
/// was found, and then it is read. A page that stood is answered as it was
/// first found: an address it took on since is the next page's.
pub(crate) async fn read_past<P, F, Q, G>(
    former: Option<Former>,
    mut read: P,
    arrive: Q,
) -> Result<BrowserReadReport, BrowserRefusal>
where
    P: FnMut() -> F,
    F: std::future::Future<Output = Result<BrowserReadReport, BrowserRefusal>>,
    Q: FnOnce(Act) -> G,
    G: std::future::Future<Output = ()>,
{
    let report = read().await?;
    let Some(former) = former.filter(|former| former.seen == report.seen) else {
        return Ok(report);
    };
    while tokio::time::Instant::now() < former.until {
        tokio::time::sleep(BROWSER_SAME_WORDS_POLL).await;
        let again = tokio::time::timeout(BROWSER_SAME_WORDS, read()).await;
        // Another page, or one that does not answer: it is on its way out.
        if !matches!(&again, Ok(Ok(again)) if again.seen == former.seen) {
            arrive((former.sent, epoch_ms_now().unsigned_abs())).await;
            return read().await;
        }
    }
    Ok(report)
}

/// The rest of a line (`a; b; c`) was written for another page than the one
/// that stands: an act on the tab was refused, or done in part, or was of a
/// kind that no look waits for.
pub(crate) fn line_unread(label: &str) {
    let mut tabs = acts_on_tabs();
    let acts = tabs.entry(label.to_string()).or_default();
    acts.line = Some((Unread::Left, Some(tokio::time::Instant::now())));
}

/// The tabs that each tab's page has opened, until an answer there names them.
fn new_tabs() -> std::sync::MutexGuard<'static, std::collections::HashMap<String, Vec<String>>> {
    static TABS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Vec<String>>>,
    > = std::sync::OnceLock::new();
    TABS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The page of `opener` has opened `tab`. Nobody has read its page, which may
/// still be coming: it stands as one its agent has just acted on.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn note_new_tab(opener: &str, tab: &str) {
    let now = epoch_ms_now().unsigned_abs();
    note_act(tab, (now, now), Unread::Leaving);
    let mut tabs = new_tabs();
    tabs.entry(opener.to_string())
        .or_default()
        .push(tab.to_string());
}

/// The tabs its page has opened, for an answer to name once: those that have
/// closed since are nobody's to read.
pub(crate) fn take_new_tabs(opener: &str, stands: impl Fn(&str) -> bool) -> Vec<String> {
    let mut tabs = new_tabs().remove(opener).unwrap_or_default();
    tabs.retain(|tab| stands(tab));
    tabs
}

/// A box a page raises over the window: three of its scripts' own, and the
/// question whether it may be left.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PageBox {
    Alert,
    Confirm,
    Prompt,
    Leaving,
}

/// The most boxes an answer tells in the page's words, and the most of each.
#[cfg(any(target_os = "macos", test))]
const BOXES_TOLD: usize = 3;
#[cfg(any(target_os = "macos", test))]
const BOX_WORDS_CAP: usize = 300;

/// The boxes a tab's page has raised since an answer there last told them.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Default)]
pub(crate) struct PageBoxes {
    /// The first few, in the page's words.
    told: Vec<String>,
    /// How many came after those.
    more: usize,
    /// One of them asked something, and heard Cancel.
    asked: bool,
    /// The page asked before it was left, and was not.
    stayed: bool,
}

#[cfg(any(target_os = "macos", test))]
fn page_boxes() -> std::sync::MutexGuard<'static, std::collections::HashMap<String, PageBoxes>> {
    static BOXES: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, PageBoxes>>,
    > = std::sync::OnceLock::new();
    BOXES
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The page of `label` raised a box that was put away undrawn. Whether it is
/// the first since an answer told them: a page may raise them without end.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn note_box(label: &str, kind: PageBox, url: &str, words: &str) -> bool {
    let mut tabs = page_boxes();
    let boxes = tabs.entry(label.to_string()).or_default();
    let first = boxes.told.is_empty() && !boxes.stayed;
    let named = match kind {
        PageBox::Leaving => {
            boxes.stayed = true;
            return first;
        }
        PageBox::Alert => "알림",
        PageBox::Confirm => "물음",
        PageBox::Prompt => "글을 묻는 창",
    };
    boxes.asked |= kind != PageBox::Alert;
    if boxes.told.len() == BOXES_TOLD {
        boxes.more += 1;
        return first;
    }
    // A frame of another site may raise one: its site is told, not the tab's.
    let site = tauri::Url::parse(url).ok();
    let site = site.as_ref().and_then(tauri::Url::host_str).unwrap_or("-");
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    let words = terminal_safe(&words, BOX_WORDS_CAP);
    boxes.told.push(format!("{named} ({site}): {words}"));
    first
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn take_boxes(label: &str) -> Option<PageBoxes> {
    page_boxes().remove(label)
}

/// Whether a box nobody has been told of was a question: its page heard No.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn boxes_heard_no(label: &str) -> bool {
    page_boxes()
        .get(label)
        .is_some_and(|boxes| boxes.asked || boxes.stayed)
}

#[cfg(any(target_os = "macos", test))]
impl PageBoxes {
    /// What an answer of the tab says of them: what became of each kind in our
    /// words, then the page's own behind the fence.
    pub(crate) fn said(&self, label: &str) -> String {
        let mut said = String::from("페이지가 띄운 창을 화면에 뜨지 않게 닫았습니다.");
        if self.asked {
            said.push_str(
                " 물음에는 「취소」로 답했고, 다시 눌러도 같습니다 — 「확인」이 필요하면 사람이 이 탭에서 「내가 조작」을 누른 뒤 그 단추를 다시 눌러 직접 답해야 합니다.",
            );
        }
        if self.stayed {
            said.push_str(
                " 페이지가 떠나도 되는지 물어서 떠나지 않았습니다 — 떠나면 여기 쓴 글이 사라질 수 있습니다. 다른 주소는 새 탭에서 열고, 이 페이지에서 넘어가야 하면 사람이 「내가 조작」을 누른 뒤 직접 해야 합니다.",
            );
        }
        if self.more > 0 {
            said.push_str(&format!(" 이 밖에 {}개가 더 있었습니다.", self.more));
        }
        said.push('\n');
        if !self.told.is_empty() {
            said.push_str(&zerocode_core::untrusted::fence(
                label,
                &self.told.join("\n"),
                usize::MAX,
            ));
        }
        said
    }
}

/// The most a press waits for the tab its page is opening.
pub(crate) const BROWSER_NEW_TAB_WAIT: Duration = Duration::from_secs(1);

pub(crate) async fn stand_while(coming: impl Fn() -> bool) {
    let until = tokio::time::Instant::now() + BROWSER_NEW_TAB_WAIT;
    while coming() && tokio::time::Instant::now() < until {
        tokio::time::sleep_until((tokio::time::Instant::now() + BROWSER_WAIT_POLL).min(until))
            .await;
    }
}

/// Stand until a tab that the page of `label` is opening has its place, so that
/// the press's answer names one that can be read. Its coming moves this tab: a
/// look sent before that is refused.
pub(crate) async fn await_new_tab(state: &AppState, label: &str) {
    stand_while(|| {
        let asked = state
            .shell_runtime()
            .browser_workspaces
            .popup_pending(label)
            .is_ok_and(|pending| pending);
        let opened = new_tabs().get(label).cloned().unwrap_or_default();
        asked
            || opened.iter().any(|tab| {
                let stands = state.browser_records().contains_key(tab);
                stands && !state.browser_panes().contains(tab)
            })
    })
    .await;
}

/// Stand until what the tab's last act set off has come, so that a look sent
/// right behind the act reads what the act brought.
pub(crate) async fn await_last_act(app: &AppHandle, state: &AppState, label: &str) {
    if let Some(act) = last_act(label) {
        await_act(app, state, label, act).await;
    }
}

/// The same for one act on the tab.
async fn await_act(app: &AppHandle, state: &AppState, label: &str, act: Act) {
    let Ok(pane) = browser_pane_of(app, state, label) else {
        return;
    };
    let leaves = state
        .browser_urls()
        .get(label)
        .is_some_and(|url| url != BROWSER_BLANK_URL);
    let script = automation_script(
        &serde_json::json!({
            "since": act.0,
            "watch": settle_watch(),
            "parseWait": BROWSER_PARSE_WAIT_MS,
            "leaves": leaves,
        }),
        &browser_guest_script(&format!("{BROWSER_OBSERVE_HELPERS}\n{BROWSER_ARRIVE_BODY}")),
    );
    arrive_with(act, |left| page_json(&pane, script.clone(), left)).await;
    waited_for(label, act);
}

/// That wait, by what `poll` reads of the page: until nothing the act set off
/// is still coming ([`still_coming`]) and the page stands still — or, where it
/// only keeps moving, a little longer ([`BROWSER_ARRIVE_STIR_MS`]) — and never
/// past [`BROWSER_ARRIVE_MS`], or [`BROWSER_BARE_MS`] once it showed nothing at
/// all. A page that went while it was asked answers `null`: the one that comes
/// is asked next. One that does not answer, or whose tab is gone, is the look's
/// own to say.
pub(crate) async fn arrive_with<P, F>((sent, done): Act, mut poll: P)
where
    P: FnMut(Duration) -> F,
    F: std::future::Future<Output = Result<serde_json::Value, String>>,
{
    let mut wall = Duration::from_millis(BROWSER_ARRIVE_MS);
    let began = tokio::time::Instant::now();
    let mut came: Option<tokio::time::Instant> = None;
    loop {
        let left = wall.saturating_sub(began.elapsed());
        if left.is_zero() {
            return;
        }
        let answer = poll(left).await;
        if matches!(answer, Ok(serde_json::Value::Null)) {
            came = None;
            tokio::time::sleep(Duration::from_millis(BROWSER_SETTLE_QUIET_MS).min(left)).await;
            continue;
        }
        let Some(facts) = answer
            .and_then(page_value)
            .ok()
            .and_then(|value| serde_json::from_value::<ArriveFacts>(value).ok())
        else {
            return;
        };
        if facts.bare {
            wall = Duration::from_millis(BROWSER_BARE_MS);
        }
        let mut wait = BROWSER_SETTLE_QUIET_MS;
        if still_coming(&facts, sent, done) {
            came = None;
        } else {
            let stirred = came.get_or_insert_with(tokio::time::Instant::now).elapsed();
            wait = wait.saturating_sub(facts.still);
            if wait == 0 || stirred >= Duration::from_millis(BROWSER_ARRIVE_STIR_MS) {
                return;
            }
        }
        let left = wall.saturating_sub(began.elapsed());
        tokio::time::sleep(Duration::from_millis(wait).min(left)).await;
    }
}

/// The page-side helpers a look, a re-measure, a settle and a press by number
/// share (t-6721): the document's epoch, a field's value digest, and the
/// settle's watch and facts. They read the page; the watch is an observer and
/// a listener kept on the document itself and its frames, never an attribute,
/// a style or an event.
pub(crate) const BROWSER_OBSERVE_HELPERS: &str = r##"
// The document a script runs in, by the moment it began: another document is
// another epoch, a document that only changed is the same one.
const zcEpoch = (view = window) => String(view.performance.timeOrigin || view.performance.timing.navigationStart);
// A text's digest: its length and its FNV-1a hash — what a pin and a form's
// fingerprint compare instead of the text itself.
const zcDigest = (held) => {
  let hash = 0x811c9dc5;
  for (let at = 0; at < held.length; at += 1) {
    hash ^= held.charCodeAt(at);
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return held.length + ":" + hash.toString(16);
};
// What a field holds, as a pin compares it: a digest of its value — a box's
// checked state, a select's choice — never a secret's fingerprint, and none at
// all for a control that holds no value. Read by the element's tag, not its
// realm's class, so a field inside a frame holds what one on the page does.
const zcHeldDigest = (el) => {
  if (!el || el.nodeType !== 1) return null;
  if (zcSecretField(el)) return "secret";
  const tag = String(el.tagName).toLowerCase();
  let held;
  if (tag === "input") {
    const type = String(el.type).toLowerCase();
    held = type === "checkbox" || type === "radio" ? (el.checked ? "1:" : "0:") + el.value : String(el.value);
  } else if (tag === "select") {
    held = el.selectedIndex + ":" + String(el.value);
  } else if (tag === "textarea") {
    held = String(el.value);
  } else if (el.isContentEditable) {
    held = String(el.textContent || "");
  } else {
    return null;
  }
  return zcDigest(held);
};
// The same, and for a control inside a frame the page the frame shows: the
// next page's control is another one, though the page around it is the same.
const zcValueDigest = (el) => {
  const held = zcHeldDigest(el);
  const view = el && el.ownerDocument && el.ownerDocument.defaultView;
  return !view || view === window ? held : zcEpoch(view) + " " + held;
};
// The watch a settle reads: when this document last changed, on its own
// clock, kept on the document itself — another document starts with none, a
// gone one takes its watch along. It covers every ground a look reads, and
// hears when a frame's page says it is leaving. A MutationObserver runs as a
// microtask after the change, which a hidden tab still runs when it paints
// nothing.
const zcSettleWatch = (name) => {
  const key = Symbol.for(name);
  const cover = (watch, observer) => {
    watch.roots = zcRoots();
    for (const root of watch.roots) {
      observer.observe(root, { subtree: true, childList: true, characterData: true, attributes: true });
      if (root !== document && root.defaultView) root.defaultView.addEventListener("beforeunload", watch.leave);
    }
  };
  const held = document[key];
  if (held && held.observer) {
    if (held.observer.takeRecords().length) held.last = performance.now();
    cover(held, held.observer);
    return held;
  }
  const left = new WeakMap();
  const watch = { last: performance.now(), observer: null, roots: [], left,
    leave: (event) => { left.set(event.currentTarget.document, performance.now()); } };
  let observer = null;
  try {
    observer = new MutationObserver(() => { watch.last = performance.now(); });
    cover(watch, observer);
    Object.defineProperty(document, key, { value: watch });
    watch.observer = observer;
  } catch (_) {
    if (observer) observer.disconnect();
  }
  return watch;
};
// Whether a frame on screen is still to show its page: the page is being
// parsed, has not come at all — a frame begins with a blank one — or has said
// since a press that it is leaving. None of it counts for longer than `wait`:
// a link to a file says it leaves too, and its page stays.
const zcArriving = (roots, watch, wait) => roots.some((root) => {
  const view = root.defaultView;
  if (!view || view === window) return false;
  const frame = view.frameElement, r = zcBox(frame);
  if (r.left >= window.innerWidth || r.top >= window.innerHeight || r.left + r.width <= 0 || r.top + r.height <= 0) return false;
  if (watch && watch.left.has(root) && performance.now() - watch.left.get(root) < wait) return true;
  const blank = view.location.href === "about:blank" && String(frame.src).startsWith(location.origin + "/");
  return (blank || root.readyState === "loading") && view.performance.now() < wait;
});
// What one settle poll says of the page: its document, its clock, when it
// last changed, whether it says it is busy — it or a frame of it still
// loading, or an element on screen marked busy — and whether it is hidden,
// which is reported and never judged.
const zcSettleFacts = (watch, busy, wait) => {
  const loading = document.readyState === "loading" || zcArriving(watch.roots, watch, wait);
  let marked = false;
  if (!loading && busy) {
    for (const el of document.querySelectorAll(busy)) {
      if (zcVisible(el)) { marked = true; break; }
    }
  }
  return { documentEpoch: zcEpoch(), now: performance.now(), last: watch.last,
    busy: loading || marked, hidden: document.hidden === true, watched: !!watch.observer };
};
"##;

/// Lay a pane's last marks onto its screenshot: each mark's control outlined
/// and numbered by the one badge renderer the desktop look uses
/// (`draw_badges`). The rects are CSS pixels; the picture is the viewport at
/// the backing scale, so `picture-width / viewport-width` maps one to the
/// other.
pub(crate) fn paint_browser_marks(image: &mut RgbaImage, marks: &[BrowserMark], scale: f64) {
    use zerocode_core::computer_use::{
        MARK_ANCHORS_INSIDE_FIRST, MARK_ANCHORS_OUTSIDE_FIRST, MARK_INSIDE_MAX_SHARE,
    };
    use zerocode_core::computer_use_protocol::marks::badge_size;
    use zerocode_core::computer_use_protocol::render::Rect;
    let placed: Vec<(Rect, Rect, usize)> = marks
        .iter()
        .map(|mark| {
            let element_px = Rect::new(
                mark.x * scale,
                mark.y * scale,
                mark.width * scale,
                mark.height * scale,
            );
            let (width, height) = badge_size(mark.mark);
            let size = (f64::from(width), f64::from(height));
            let fits_inside = size.0 <= element_px.width
                && size.1 <= element_px.height
                && size.0 * size.1 <= MARK_INSIDE_MAX_SHARE * element_px.area();
            let anchors = if fits_inside {
                MARK_ANCHORS_INSIDE_FIRST
            } else {
                MARK_ANCHORS_OUTSIDE_FIRST
            };
            let badge_px = anchors[0].place(&element_px, size);
            (element_px, badge_px, mark.mark)
        })
        .collect();
    draw_badges(image, &placed);
}

/// The pane's last screenshot with its last marks drawn on — refused when the
/// pane has no marks (the agent runs `marks` first) or the picture cannot be
/// read.
pub(crate) fn overlay_last_marks(label: &str, png: &[u8]) -> Result<Vec<u8>, String> {
    let (marks, viewport_width) = recall_marks(label)?;
    let mut image = crate::computer_use::compare::decode_png(png)
        .ok_or_else(|| "스크린샷 PNG를 읽을 수 없습니다".to_string())?;
    let scale = if viewport_width > 0.0 {
        f64::from(image.width) / viewport_width
    } else {
        1.0
    };
    paint_browser_marks(&mut image, &marks, scale);
    image
        .encode()
        .ok_or_else(|| "마크를 얹은 PNG를 인코딩할 수 없습니다".to_string())
}

async fn send_type_script<F, Fut>(
    script: String,
    send: F,
) -> Result<serde_json::Value, BrowserRefusal>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<serde_json::Value, String>>,
{
    if crate::computer_use::code_entry_ended() {
        return Err(BrowserRefusal::Unsent(
            crate::computer_use::ENDED_BEFORE_INPUT_REASON.to_string(),
        ));
    }
    send(script).await.map_err(|error| {
        if error == crate::computer_use::ENDED_BEFORE_INPUT_REASON {
            BrowserRefusal::Unsent(error)
        } else {
            BrowserRefusal::Sent(error)
        }
    })
}

/// Replace the editable element's contents without ever echoing the supplied
/// text back over IPC. WebKit's editing command is preferred because it keeps
/// the native undo/input path; the fallback uses the native value setter and
/// beforeinput/input events used by controlled web forms.
pub(crate) async fn automate_type(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    selector: &str,
    text: &str,
    road: TypeRoad,
) -> Result<BrowserInputReport, BrowserRefusal> {
    send_after_checks(
        type_checked(selector, text),
        || browser_pane_of(app, state, label),
        |(), pane| async move {
            let mut request = serde_json::json!({
                "selector": selector,
                "text": text,
                "road": road.word(),
            });
            // The form helpers stand under the body: whether a field is secret is what the read says of it (a part of one secret value, a one-time code), not its own facts alone. A field inside a
            // frame is typed into the form its agent read: when the pane's agent has read one, the page proves it is still that form before anything is written. A walk
            // types into a field it has just pressed by its number, whatever form was read here before it.
            request["expect"] = match (
                selector.contains(zerocode_core::browser_form::BROWSER_FORM_FRAME_SEPARATOR)
                    && crate::computer_use::confirm::held_on_this_walk().is_none(),
                form::known_form(label),
            ) {
                (true, Some(known)) => serde_json::Value::String(known),
                _ => serde_json::Value::Null,
            };
            let mut held = form::form_request();
            if let (Some(held), Some(asked)) = (held.as_object_mut(), request.as_object()) {
                held.extend(asked.clone());
            }
            let script = form::form_script(&held, TYPE_BODY);
            let reply = send_type_script(script, |script| {
                page_json(&pane, script, BROWSER_CALLBACK_DEADLINE)
            })
            .await?;
            let value = input_value(reply)?;
            if value
                .get("secureField")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
            {
                form::remember_masked(label, selector);
            }
            typed_report(value, road)
        },
    )
    .await
}

pub(crate) fn type_checked(selector: &str, text: &str) -> Result<(), String> {
    checked_selector(selector)?;
    if text.chars().count() > BROWSER_TYPE_CAP {
        return Err("한 번에 입력할 글은 100000자를 넘을 수 없습니다".to_string());
    }
    Ok(())
}

/// The typing's page script, one body for both roads. A password field is
/// the platform's own fact — the input's type, or the `current-password`
/// a form declares — never a label's word; on the keys road the script
/// holds its keys before one and says so (`held`), for the core's table to
/// refuse by name. The setter road comes first and alone: the prototype
/// setter and an input event, no editing command, no read-back of the
/// value. The keys road is WebKit's editing command, else the synthetic
/// events controlled forms listen to.
pub(crate) const TYPE_BODY: &str = r#"
// A field inside a frame of the page's own origin is named by its path (`zcSelect`) and typed with the frame's own constructors. Held to `expect` — the fingerprint of the form its agent read — when given.
const selected = zcSelect(request.selector);
if (selected.code) return zcFail(selected.code);
const element = selected.element;
if (!zcVisible(element)) return zcFail("element_not_visible");
const doc = element.ownerDocument;
const win = doc.defaultView;
if (doc !== document && request.expect && zcFormFields(request).print !== request.expect) return zcFail("form_stale");
if (element.matches && element.matches(":disabled")) return zcFail("element_disabled");
if (element.readOnly) return zcFail("element_read_only");
const input = element instanceof win.HTMLInputElement;
const area = element instanceof win.HTMLTextAreaElement;
const editable = element.isContentEditable;
// A select takes the stdin road only: the text names one of its options, by the option's value or its words (a secret select — a card's expiry month — is written so).
const select = element instanceof win.HTMLSelectElement;
if (!input && !area && !editable && !select) return zcFail("element_not_editable");
if (input && String(element.type).toLowerCase() === "file") return zcFail("element_not_editable");
if ((input || area) && element.maxLength >= 0 && request.text.length > element.maxLength) {
  return zcFail("text_too_long");
}
const secureField = zcSecretField(element) || ((input || select) && typeof zcSecretSet === "function" && zcSecretSet(request).has(element));
if (request.road === "keys" && secureField) {
  return zcEncode({ ok: true, value: { method: "held", secureField } });
}
if (select && request.road !== "setter") return zcFail("element_not_editable");
element.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
element.focus({ preventScroll: true });
if (request.road === "setter") {
  if (select) {
    const fold = (text) => String(text).replace(/\s+/g, " ").trim().toLowerCase();
    const asked = fold(request.text);
    const option = [...element.options].find((one) => !one.disabled && (fold(one.value) === asked || fold(one.label || one.text) === asked));
    if (!option) return zcFail("no_option");
    option.selected = true;
    element.dispatchEvent(new win.Event("input", { bubbles: true }));
    element.dispatchEvent(new win.Event("change", { bubbles: true }));
    return zcEncode({ ok: true, value: { method: "value-setter", secureField } });
  }
  if (input || area) {
    const prototype = input ? win.HTMLInputElement.prototype : win.HTMLTextAreaElement.prototype;
    Object.getOwnPropertyDescriptor(prototype, "value").set.call(element, request.text);
  } else {
    element.textContent = request.text;
  }
  element.dispatchEvent(typeof win.InputEvent === "function"
    ? new win.InputEvent("input", { bubbles: true, composed: true, inputType: "insertReplacementText" })
    : new win.Event("input", { bubbles: true }));
  return zcEncode({ ok: true, value: { method: "value-setter", secureField } });
}
// A person's first key reaches the page before their words do, and a field may act on it: a search box that drops
// the advertisement it shows at the first key dropped the words typed without one, at the Enter behind them
// (2026-12-25). Told as an input method's key is, it is no letter and no shortcut of the page.
if (input || area) {
  const key = new win.KeyboardEvent("keydown", { key: "Process", bubbles: true, cancelable: true, composed: true, view: win,
    keyCode: 229, which: 229 });
  for (const name of ["keyCode", "which"]) {
    if (key[name] !== 229) Object.defineProperty(key, name, { get: () => 229 });
  }
  element.dispatchEvent(key);
  try { element.select(); } catch (_) {}
} else {
  const range = doc.createRange();
  range.selectNodeContents(element);
  const selection = win.getSelection();
  selection.removeAllRanges();
  selection.addRange(range);
}
let edited = false;
let method = "editing-command";
try {
  // The editing command of the document the field stands in: the page's own, or the frame's for a field inside a frame.
  edited = doc.execCommand("insertText", false, request.text);
} catch (_) {}
const current = input || area ? element.value : element.textContent;
if (!edited || current !== request.text) {
  method = "synthetic-events";
  const before = typeof win.InputEvent === "function"
    ? new win.InputEvent("beforeinput", { bubbles: true, cancelable: true, composed: true,
        data: request.text, inputType: "insertReplacementText" })
    : new win.Event("beforeinput", { bubbles: true, cancelable: true });
  if (!element.dispatchEvent(before)) return zcFail("input_cancelled");
  if (input || area) {
    const prototype = input ? win.HTMLInputElement.prototype : win.HTMLTextAreaElement.prototype;
    const setter = Object.getOwnPropertyDescriptor(prototype, "value").set;
    setter.call(element, request.text);
  } else {
    element.textContent = request.text;
  }
  const inputEvent = typeof win.InputEvent === "function"
    ? new win.InputEvent("input", { bubbles: true, composed: true,
        data: request.text, inputType: "insertReplacementText" })
    : new win.Event("input", { bubbles: true });
  element.dispatchEvent(inputEvent);
}
return zcEncode({ ok: true, value: { method, secureField } });
"#;

/// Wait until a CSS selector names a visible element. The repeated callback
/// is deliberate: wry's eval does not await a Promise, so Rust owns the clock
/// and the timeout on every engine instead of leaving an unbounded timer
/// behind in the logged-in page.
pub(crate) async fn automate_wait(
    app: &AppHandle,
    state: &AppState,
    label: &str,
    selector: &str,
    timeout_ms: Option<u64>,
) -> Result<(), String> {
    checked_selector(selector)?;
    let timeout_ms = timeout_ms.unwrap_or(BROWSER_WAIT_DEFAULT_MS);
    if !(BROWSER_WAIT_MIN_MS..=BROWSER_WAIT_MAX_MS).contains(&timeout_ms) {
        return Err(format!(
            "대기 시간은 {BROWSER_WAIT_MIN_MS}~{BROWSER_WAIT_MAX_MS}ms여야 합니다"
        ));
    }
    let pane = browser_pane_of(app, state, label)?;
    let script = automation_script(
        &serde_json::json!({ "selector": selector }),
        // The same picker every other verb reads: the first match a person
        // could see. A page whose only visible match stands behind a hidden
        // twin used to time this wait out with the control on screen.
        r#"
const selected = zcSelect(request.selector);
if (selected.code === "invalid_selector") return zcFail("invalid_selector");
return zcEncode({ ok: true, value: !selected.code && !selected.hidden && zcVisible(selected.element) });
"#,
    );
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(WAIT_TIMED_OUT.to_string());
        }
        let callback_deadline = remaining.min(BROWSER_CALLBACK_DEADLINE);
        let reply = page_json(&pane, script.clone(), callback_deadline).await?;
        if page_value(reply)?.as_bool() == Some(true) {
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(WAIT_TIMED_OUT.to_string());
        }
        tokio::time::sleep(BROWSER_WAIT_POLL.min(remaining)).await;
    }
}

/// Arm element-grab in a browser pane (1-g5). The overlay is the page's; the
/// window learns of a pick by polling `browser_grab_take`.
#[tauri::command(async)]
pub(crate) fn browser_grab_arm(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
    mode: Option<String>,
    expected_revision: Option<u64>,
) -> Result<(), String> {
    from_the_main_webview(&webview)?;
    let operation =
        super::browser_workspace::begin_person_control(&app, &state, &label, expected_revision)?;
    let result = (|| {
        // Two intents, one door — Orca's copy and annotate (1-g8). The page gets
        // the installer that matches, and everything downstream (take, disarm)
        // reads the same globals either way.
        let installer = if mode.as_deref() == Some("annotate") {
            BROWSER_ANNOTATE_INSTALLER
        } else {
            BROWSER_GRAB_INSTALLER
        };
        let pane = browser_pane_of(&app, &state, &label)?;
        // The harvest first: both installers spread `__zerocodeHarvest(el)` into
        // their payloads, and an installer that runs without it throws at pick.
        pane.eval(GRAB_HARVEST_JS)
            .map_err(|error| error.to_string())?;
        // And the hover tag, for the same reason (1-g18 shares it like 1-g12
        // shares the harvest).
        pane.eval(GRAB_DIM_JS).map_err(|error| error.to_string())?;
        pane.eval(installer).map_err(|error| error.to_string())
    })();
    super::browser_workspace::finish_person_control(operation, result)
}

#[tauri::command]
pub(crate) async fn browser_grab_take(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
) -> Result<GrabPoll, String> {
    from_the_main_webview(&webview)?;
    let pane = browser_pane_of(&app, &state, &label)?;
    let parsed = page_json(
        &pane,
        "(() => { const g = window.__zerocodeGrab; window.__zerocodeGrab = null; \
         return JSON.stringify({picked: g || null, cancelled: !!window.__zerocodeGrabCancelled}); })()",
        BROWSER_CALLBACK_DEADLINE,
    )
    .await?;
    Ok(GrabPoll {
        picked: parsed
            .get("picked")
            .filter(|value| !value.is_null())
            .cloned(),
        cancelled: parsed
            .get("cancelled")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
    })
}

/// What the page saw at the last right-click, or `None`. Taken rather than
/// read: the window asks only while a browser pane is in front, and a menu
/// answered twice would open again over its own dismissal (1-g13).
#[tauri::command]
pub(crate) async fn browser_menu_take(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
) -> Result<Option<serde_json::Value>, String> {
    from_the_main_webview(&webview)?;
    let pane = browser_pane_of(&app, &state, &label)?;
    #[cfg(target_os = "macos")]
    {
        let _ = pane;
        Ok(Some(serde_json::json!({ "nativePush": true })))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let parsed = page_json(
            &pane,
            &browser_guest_script(
                "(() => { const state = window.__GUEST_STATE__; const m = state?.menu; \
                 if (state) state.menu = null; return JSON.stringify(m || null); })()",
            ),
            BROWSER_CALLBACK_DEADLINE,
        )
        .await?;
        Ok(if parsed.is_null() { None } else { Some(parsed) })
    }
}

#[tauri::command(async)]
pub(crate) fn browser_grab_disarm(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
    expected_revision: Option<u64>,
) -> Result<(), String> {
    from_the_main_webview(&webview)?;
    let operation =
        super::browser_workspace::begin_person_control(&app, &state, &label, expected_revision)?;
    let result = (|| {
        browser_pane_of(&app, &state, &label)?
            .eval(BROWSER_GRAB_REMOVER)
            .map_err(|error| error.to_string())
    })();
    super::browser_workspace::finish_person_control(operation, result)
}

/// Give the keyboard back to the window on demand.
///
/// macOS does not always move first responder off a native child webview
/// when the person clicks the window's own surface — so typing kept running
/// into the visible page while a terminal LOOKED focused (live report
/// 2026-08-14: "인풋도 안 쳐지고"). The window calls this on any pointer
/// that lands in its DOM while a browser pane exists: a click in the DOM is
/// a claim on the keyboard, because clicks on the native pane never reach
/// the DOM at all.
#[tauri::command(async)]
pub(crate) fn focus_main(webview: tauri::Webview) -> Result<(), String> {
    from_the_main_webview(&webview)?;
    webview.set_focus().map_err(|error| error.to_string())
}

#[tauri::command(async)]
pub(crate) fn close_browser_pane(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    label: String,
    expected_revision: Option<u64>,
) -> Result<(), String> {
    from_the_main_webview(&webview)?;
    close_native_browser(&app, &webview, &state, &label, expected_revision)
}

fn close_native_browser(
    app: &AppHandle,
    webview: &tauri::Webview,
    state: &AppState,
    label: &str,
    expected_revision: Option<u64>,
) -> Result<(), String> {
    if let Some(revision) = expected_revision
        && state
            .shell_runtime()
            .browser_workspaces
            .closed_at(label, revision)?
    {
        return Ok(());
    }
    if !state.browser_panes().contains(label) {
        return Err("workspace_missing: 이 창이 만든 브라우저 판이 아닙니다".to_string());
    }
    let revision = close_revision(state, label)?;
    if expected_revision.is_some_and(|expected| expected != revision) {
        return Err("workspace_stale: 닫기 요청 뒤 브라우저 상태가 바뀌었습니다".to_string());
    }
    let notify_app = app.clone();
    let closing = state
        .shell_runtime()
        .browser_workspaces
        .begin_close(label, expected_revision)?
        .map(|closing| {
            closing.notifying(move |snapshot| {
                let _ = notify_app.emit_to("main", "browser:workspace", snapshot);
            })
        });
    let pane = browser_pane_of(app, state, label)?;
    hide_browser_pane(&pane, webview)?;
    pane.close().map_err(|error| error.to_string())?;
    state.browser_panes().remove(label);
    state.browser_urls().remove(label);
    state.browser_records().remove(label);
    #[cfg(target_os = "windows")]
    crate::browser_native_nav::webview2::forget(label);
    forget_workspace_observation(label);
    state.shell_runtime().browser_workspaces.remove(label)?;
    state
        .shell_runtime()
        .browser_workspaces
        .confirm_closed(label, revision)?;
    if let Some(closing) = closing {
        closing.finish();
    }
    Ok(())
}

/// A webview exception's landing strip.
///
/// The release webview has no console anybody can read, so a thrown listener
/// dies silently and its symptom arrives as a report with nothing to hold it
/// to. Every uncaught error lands here instead — one line, stamped, capped:
/// an error loop must trim the file, never fill a disk.
#[tauri::command(async)]
pub(crate) fn note_webview_error(state: State<'_, AppState>, text: String) {
    let file = state.local_data_root().join(artifact_file::WEBVIEW_ERRORS);
    if std::fs::metadata(&file).is_ok_and(|held| held.len() > 512 * 1024) {
        let _ = std::fs::remove_file(&file);
    }
    let line: String = text.chars().take(2000).collect();
    if let Ok(mut held) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
    {
        use std::io::Write;
        let _ = writeln!(held, "{} {line}", epoch_ms_now());
    }
}

#[cfg(all(test, target_os = "macos"))]
mod popup_tests {
    use super::{
        BROWSER_PRESS_OPENS, PopupRoute, agent_popup_stays, note_press, opens_for_a_press,
        popup_labels, popup_route, spend_press, take_popup_label,
    };
    use crate::browser_workspace::{Mode, Snapshot};

    fn tab(mode: Mode, revision: u64) -> Snapshot {
        Snapshot {
            label: "browser-1".to_string(),
            mode,
            revision,
            in_flight: 0,
            needs_observation: false,
            owner_term: None,
            snapshot_supported: true,
            live_supported: true,
            regrant: false,
            resume: None,
        }
    }

    #[test]
    fn a_popup_goes_to_the_hands_that_hold_its_opener() {
        assert_eq!(
            popup_route(None, true),
            PopupRoute::Person { revision: None },
            "a tab outside the work browsers"
        );
        assert_eq!(
            popup_route(Some(&tab(Mode::Human, 7)), true),
            PopupRoute::Person { revision: Some(7) }
        );
        assert_eq!(
            popup_route(Some(&tab(Mode::Agent, 8)), true),
            PopupRoute::Agent { revision: 8 }
        );
    }

    #[test]
    fn a_paused_tab_and_a_pane_this_window_never_made_open_nothing() {
        assert_eq!(
            popup_route(Some(&tab(Mode::Paused, 9)), true),
            PopupRoute::Refused
        );
        assert_eq!(popup_route(None, false), PopupRoute::Refused);
    }

    /// Chromium's own blocker is off, as it lets no press sent by script open a
    /// window: its rule stands here, for a person's press and for an agent's.
    #[tokio::test(start_paused = true)]
    async fn a_page_opens_one_window_for_one_press_and_none_by_itself() {
        let (tab, held) = ("browser-one-press", PopupRoute::Agent { revision: 1 });
        let persons = PopupRoute::Person { revision: None };
        for route in [&held, &persons] {
            assert!(!opens_for_a_press(route, false, tab), "nobody pressed");
            assert!(opens_for_a_press(route, true, tab), "the person did");
        }

        note_press(tab);
        assert!(
            !opens_for_a_press(&persons, false, tab),
            "a tab of the person's opens one for the person's press only"
        );
        assert!(opens_for_a_press(&held, false, tab));
        assert!(!opens_for_a_press(&held, false, tab), "one for one press");

        note_press(tab);
        tokio::time::advance(BROWSER_PRESS_OPENS).await;
        assert!(!opens_for_a_press(&held, false, tab), "long after it");

        note_press(tab);
        assert!(spend_press(tab), "taken back: it was not sent");
        assert!(!opens_for_a_press(&held, false, tab));
    }

    #[test]
    fn a_popup_its_page_closed_first_never_becomes_a_work_browser() {
        assert!(agent_popup_stays(&Ok(true), true));
        assert!(!agent_popup_stays(&Ok(true), false), "the page closed it");
        assert!(
            !agent_popup_stays(&Ok(false), true),
            "a pause or a newer revision"
        );
        assert!(!agent_popup_stays(&Err("paused".to_string()), true));
    }

    #[test]
    fn only_a_popups_label_is_adopted_and_only_once() {
        popup_labels()
            .lock()
            .unwrap()
            .insert("browser-popup-test".to_string());
        assert!(!take_popup_label("browser-agent-open-test"));
        assert!(take_popup_label("browser-popup-test"));
        assert!(
            !take_popup_label("browser-popup-test"),
            "a second claim must not adopt"
        );
    }

    #[test]
    fn browser_code_entry_skips_page_script_when_request_ended_and_sends_when_alive() {
        use super::{BrowserRefusal, send_type_script};

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");

        let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let alive_check = std::sync::Arc::clone(&alive);
        let _guard =
            crate::computer_use::enter_request_scope(std::time::Instant::now(), 5_000, move || {
                alive_check.load(std::sync::atomic::Ordering::SeqCst)
            });
        let scope = crate::computer_use::capture_request_scope();

        // 1) Disconnected caller under code-entry scope -> 0 script sends, Unsent refusal.
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_inner = std::sync::Arc::clone(&calls);
        let refusal = rt
            .block_on(crate::computer_use::with_code_entry_scope(
                scope.clone(),
                send_type_script("script".to_string(), move |_script| async move {
                    calls_inner.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(serde_json::json!({ "ok": true }))
                }),
            ))
            .expect_err("ended code-entry request must not send script to browser page");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(
            matches!(refusal, BrowserRefusal::Unsent(ref msg) if msg == crate::computer_use::ENDED_BEFORE_INPUT_REASON),
            "expected BrowserRefusal::Unsent with ended-before-input reason, got {refusal:?}"
        );

        // 2) Live caller under code-entry scope -> sends script once as before.
        alive.store(true, std::sync::atomic::Ordering::SeqCst);
        let calls_live = std::sync::Arc::clone(&calls);
        let ok = rt
            .block_on(crate::computer_use::with_code_entry_scope(
                scope,
                send_type_script("script".to_string(), move |_script| async move {
                    calls_live.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(serde_json::json!({ "ok": true }))
                }),
            ))
            .expect("live code-entry request must still send page script");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(ok["ok"], true);

        // 3) Callers without a code-entry scope remain unchanged even if thread-local scope is disconnected.
        alive.store(false, std::sync::atomic::Ordering::SeqCst);
        let calls_plain = std::sync::Arc::clone(&calls);
        rt.block_on(send_type_script(
            "script".to_string(),
            move |_script| async move {
                calls_plain.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(serde_json::json!({ "ok": true }))
            },
        ))
        .expect("non-code-entry browser calls must not be gated by code-entry scope");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn a_page_send_skipped_for_an_ended_code_entry_is_unsent_and_another_failure_is_sent() {
        use super::{BrowserRefusal, send_type_script};

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");
        let skipped = rt
            .block_on(send_type_script("script".to_string(), |_script| async {
                Err(crate::computer_use::ENDED_BEFORE_INPUT_REASON.to_string())
            }))
            .expect_err("a skipped send is a refusal");
        assert!(
            matches!(skipped, BrowserRefusal::Unsent(ref msg) if msg == crate::computer_use::ENDED_BEFORE_INPUT_REASON),
            "expected Unsent, got {skipped:?}"
        );
        let failed = rt
            .block_on(send_type_script("script".to_string(), |_script| async {
                Err("the page did not answer".to_string())
            }))
            .expect_err("a failed send is a refusal");
        assert!(
            matches!(failed, BrowserRefusal::Sent(ref msg) if msg == "the page did not answer"),
            "expected Sent, got {failed:?}"
        );

        let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let alive_check = std::sync::Arc::clone(&alive);
        let _guard =
            crate::computer_use::enter_request_scope(std::time::Instant::now(), 5_000, move || {
                alive_check.load(std::sync::atomic::Ordering::SeqCst)
            });
        let scope = crate::computer_use::capture_request_scope();
        let ended = crate::computer_use::ENDED_BEFORE_INPUT_REASON.to_string();
        let unscoped = crate::computer_use::CodeEntrySend::with(None);
        assert_eq!(unscoped.start(), Ok(()));
        assert!(!unscoped.cancel());
        let started = crate::computer_use::CodeEntrySend::with(scope.clone());
        assert_eq!(started.start(), Ok(()));
        assert!(!started.cancel(), "a send that began stays uncertain");
        let waited_out = crate::computer_use::CodeEntrySend::with(scope.clone());
        assert!(waited_out.cancel(), "a send still waiting is withdrawn");
        assert_eq!(waited_out.clone().start(), Err(ended.clone()));
        alive.store(false, std::sync::atomic::Ordering::SeqCst);
        let after_end = crate::computer_use::CodeEntrySend::with(scope);
        assert_eq!(after_end.start(), Err(ended));
        assert!(after_end.cancel());
    }
}
