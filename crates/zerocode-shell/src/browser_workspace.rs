use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use zerocode_core::agent_browser::{
    BROWSER_CLI, TAB_MODE_AGENT, TAB_MODE_PAUSED, TAB_MODE_PERSON, WORKSPACE_LOOK_UNANSWERED,
    WORKSPACE_PAUSED, WORKSPACE_PERSON_CONTROLLED,
};

use crate::computer_use::confirm::Decision;

const WORKSPACE_CAP: usize = 128;
const FRAME_INTERVAL: Duration = Duration::from_secs(1);
type Notice = Box<dyn Fn(Snapshot) + Send + Sync>;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mode {
    Agent,
    Pausing,
    Paused,
    Human,
}

/// Who lifts a work browser's pause (t-66200) — the word every
/// `workspace_paused` refusal and the bar carry. `observe`: its owner's own
/// fresh look (`read`, `marks`, `fields`, `screenshot`) lifts it — a pause
/// the owner's change of unknown outcome left, unless the person turned that
/// off on the tab's bar. `person`: only the person does.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Resume {
    Observe,
    Person,
}

impl Resume {
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Observe => zerocode_core::agent_browser::RESUME_OBSERVE,
            Self::Person => zerocode_core::agent_browser::RESUME_PERSON,
        }
    }
}

impl Serialize for Resume {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.word())
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    pub(crate) label: String,
    pub(crate) mode: Mode,
    pub(crate) revision: u64,
    pub(crate) in_flight: usize,
    pub(crate) needs_observation: bool,
    pub(crate) owner_term: Option<String>,
    pub(crate) snapshot_supported: bool,
    /// Whether the window shows this tab live for the person's eyes only
    /// (t-66513): the shield stands over a Chromium pane on macOS
    /// ([`Placement::Watch`]); elsewhere watching is the snapshots'.
    pub(crate) live_supported: bool,
    /// The session's regrant ([`State::regrant`]).
    pub(crate) regrant: bool,
    /// Who lifts the tab's pause while it is out of its agent's hands; none
    /// while an agent holds it.
    pub(crate) resume: Option<Resume>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Dispatch {
    Completed,
    NotSent,
    Uncertain,
}

impl Dispatch {
    fn of(succeeded: bool) -> Self {
        if succeeded {
            Self::Completed
        } else {
            Self::Uncertain
        }
    }
}

/// How a work browser stands for one agent on its `tabs` line (t-67064):
/// who holds it — `agent`, `person` or `paused` — the revision that agent's
/// own last look issued, if it has looked, and the tab's revision now.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Standing {
    pub(crate) mode: &'static str,
    pub(crate) seen: Option<u64>,
    pub(crate) revision: u64,
}

/// What one placement of a pane may show (t-66513), decided against the
/// tab's state at the native operation itself ([`Workspaces::with_placement`]).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Placement {
    /// For the person's hand: shown, and the page takes their input — a work
    /// browser in their hands, or a tab that is no work browser.
    Control,
    /// For the person's eyes only: shown under the shield, which takes every
    /// click, key, scroll and drag before the page could — a tab the person
    /// watches live, whoever holds it.
    Watch,
    /// Neither: the pane stays hidden.
    Hidden,
}

/// The native moves of one placement (t-66513), each engine's own; the
/// window's tests stand a fake here to pin their order ([`stage_pane`]).
#[cfg(any(target_os = "macos", test))]
pub(crate) trait PaneStage {
    /// Move and size the hidden pane.
    fn bounds(&mut self, bounds: [f64; 4]) -> Result<(), String>;
    /// Raise the shield over the pane's frame, or take it down.
    fn shield(&mut self, raised: bool) -> Result<(), String>;
    /// Show the pane.
    fn show(&mut self) -> Result<(), String>;
}

/// One placement's native moves, in the order the shield needs (t-66513): the
/// pane is already hidden when the decision is made; its frame goes first,
/// then the shield goes up over that frame — or down — and only then is the
/// pane shown. No frame of a watched pane is ever on screen without the shield
/// over it, and no pane in the person's hands is under one. Whether the pane
/// was shown: a pane the decision keeps hidden is the caller's to refuse.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn stage_pane(
    stage: &mut impl PaneStage,
    placement: Placement,
    bounds: [f64; 4],
    shown: bool,
) -> Result<bool, String> {
    stage.bounds(bounds)?;
    stage.shield(shown && placement == Placement::Watch)?;
    if !shown || placement == Placement::Hidden {
        return Ok(false);
    }
    stage.show()?;
    Ok(true)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct StepControl {
    label: String,
    owner: String,
    revision: u64,
}

#[derive(Clone, Default)]
pub(crate) struct EvidenceCheck(Option<(Arc<Workspace>, StepControl)>);

impl EvidenceCheck {
    pub(crate) fn holds(&self) -> bool {
        self.0.as_ref().is_none_or(|(workspace, control)| {
            workspace
                .lock()
                .is_ok_and(|state| agent_holds(&state, control))
        })
    }

    pub(crate) fn start<T>(&self, send: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let Some((workspace, control)) = &self.0 else {
            return send();
        };
        let _sending = {
            let mut state = workspace.lock()?;
            if !agent_holds(&state, control) {
                return Err(stale(&control.label));
            }
            state.capturing += 1;
            Sending(workspace)
        };
        send()
    }
}

struct Sending<'a>(&'a Workspace);

impl Drop for Sending<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.lock() {
            state.capturing = state.capturing.saturating_sub(1);
        }
        self.0.drained.notify_waiters();
    }
}

struct State {
    mode: Mode,
    revision: u64,
    in_flight: usize,
    capturing: usize,
    needs_observation: bool,
    owner: Option<String>,
    popup_pending: bool,
    closed: bool,
    person_controlled: bool,
    /// The session's regrant (t-66200): a pause its owner's own change of
    /// unknown outcome leaves is lifted by that owner's next fresh look. On
    /// from the tab's birth; off only once the person turns it off on the
    /// bar, until their 「다시 맡기기」 there; gone with the tab — never kept
    /// past this window's session.
    regrant: bool,
    /// The revision the pause of the owner's own change of unknown outcome
    /// left (t-66200), the one pause a look may lift: any later move of the
    /// revision — the person's pause or stop, a handoff, a close, a popup —
    /// leaves it behind.
    uncertain_at: Option<u64>,
    /// The agent whose look last completed on this tab, and the revision that
    /// look issued (t-67064): what a change that agent sends without
    /// `--workspace-revision` is judged at. Never another agent's — a tab
    /// handed to another owner forgets it.
    seen: Option<(String, u64)>,
    /// The mode a handoff under way hands the tab to (t-67064), while the tab
    /// is `Pausing`: a tab on its way into the person's hands answers its agent
    /// as one in them.
    handing: Option<Mode>,
}

struct Workspace {
    label: String,
    state: Mutex<State>,
    /// Rung whenever a request on the tab ends or the tab's state moves under
    /// one — a handoff, a pause, a close — for the handoff waiting on the tab
    /// to drain and the look waiting on its page ([`Operation::taken`]).
    drained: Notify,
}

impl Workspace {
    fn lock(&self) -> Result<MutexGuard<'_, State>, String> {
        self.state
            .lock()
            .map_err(|_| unavailable("작업 브라우저 상태를 확인할 수 없습니다"))
    }

    fn snapshot(&self, state: &State) -> Snapshot {
        Snapshot {
            label: self.label.clone(),
            mode: state.mode,
            revision: state.revision,
            in_flight: state.in_flight,
            needs_observation: state.needs_observation,
            owner_term: state
                .owner
                .as_deref()
                .and_then(crate::hooks::term_of_pane_key)
                .map(|term| term.to_string()),
            snapshot_supported: cfg!(target_os = "macos"),
            live_supported: cfg!(target_os = "macos"),
            regrant: state.regrant,
            resume: (state.mode != Mode::Agent).then(|| resume_of(state)),
        }
    }
}

#[derive(Default)]
struct FrameState {
    in_flight: bool,
    started: Option<Instant>,
    /// Agent captures waiting for the one in flight (t-66513): no watch frame
    /// starts before them.
    agents_waiting: usize,
    /// A watch frame waiting for its turn: one at a time.
    watch_waiting: bool,
}

/// One tab's capture lease, and the bell its release rings for the captures
/// waiting their turn (t-66513).
#[derive(Default)]
struct FrameSlot {
    state: Mutex<FrameState>,
    released: Notify,
}

impl FrameSlot {
    fn lock(&self) -> Result<MutexGuard<'_, FrameState>, String> {
        self.state.lock().map_err(|_| unavailable(WATCH_UNREADABLE))
    }
}

/// When a capture that may not start now may (t-66513): once the capture in
/// flight is released, or at an instant — the end of a watch frame's second.
enum Turn {
    Released,
    At(Instant),
}

/// Take the tab's capture lease if it is free now: no capture in flight, and
/// for a watch frame no agent capture waiting and its second over.
fn take_frame(slot: &Arc<FrameSlot>, spectator: bool) -> Result<Result<Frame, Turn>, String> {
    let mut state = slot.lock()?;
    if state.in_flight || (spectator && state.agents_waiting != 0) {
        return Ok(Err(Turn::Released));
    }
    let now = Instant::now();
    if spectator
        && let Some(started) = state.started
        && now.duration_since(started) < FRAME_INTERVAL
    {
        return Ok(Err(Turn::At(started + FRAME_INTERVAL)));
    }
    state.in_flight = true;
    if spectator {
        state.started = Some(now);
    }
    drop(state);
    Ok(Ok(Frame(slot.clone())))
}

/// A capture waiting for its turn, counted while it waits (t-66513): a watch
/// frame alone of its kind, an agent capture beside any other.
struct Waiting {
    slot: Arc<FrameSlot>,
    spectator: bool,
}

impl Waiting {
    fn enter(slot: Arc<FrameSlot>, spectator: bool) -> Result<Self, String> {
        let mut state = slot.lock()?;
        if spectator {
            if state.watch_waiting {
                return Err(snapshot_busy());
            }
            state.watch_waiting = true;
        } else {
            state.agents_waiting += 1;
        }
        drop(state);
        Ok(Self { slot, spectator })
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if let Ok(mut state) = self.slot.lock() {
            if self.spectator {
                state.watch_waiting = false;
            } else {
                state.agents_waiting = state.agents_waiting.saturating_sub(1);
            }
        }
        // A watch frame held off by this agent capture may go now.
        self.slot.released.notify_waiters();
    }
}

/// An agent capture's turn at a tab's lease ([`Workspaces::agent_turn`]):
/// while it is held, no watch frame starts.
pub(crate) struct FrameTurn {
    _waiting: Waiting,
}

#[derive(Default)]
struct ActorState {
    in_flight: usize,
    uncertain: BTreeSet<String>,
}

#[derive(Default)]
struct ActorActivity {
    state: Mutex<ActorState>,
    drained: Notify,
}

#[derive(Default)]
pub(crate) struct Workspaces {
    held: Mutex<BTreeMap<String, Arc<Workspace>>>,
    actors: Mutex<BTreeMap<String, Arc<ActorActivity>>>,
    frames: Mutex<BTreeMap<String, Arc<FrameSlot>>>,
    closed: Mutex<BTreeMap<String, u64>>,
}

/* ---- refusals (t-67064) -------------------------------------------------
 * Every word this module refuses in is written between here and the end
 * mark below, and each one ends with what to do next: the command an agent
 * types, or the person it waits for. `every_refusal_says_what_to_do_next`
 * reads this file and holds both. */

/// The look an agent sends to see a tab again — what most refusals end on.
fn look_at(label: &str) -> String {
    format!("{BROWSER_CLI} marks {label}")
}

/// What the window cannot read of its own work browsers — a lock a panic
/// left behind, a revision past `u64`: nothing an agent can fix.
fn unavailable(what: &str) -> String {
    format!("workspace_unavailable: {what} — 멈추고 사람에게 알리세요")
}

const WATCH_UNREADABLE: &str = "관전 상태를 확인할 수 없습니다";
const AGENTS_UNREADABLE: &str = "에이전트 요청 상태를 확인할 수 없습니다";
const CLOSES_UNREADABLE: &str = "닫기 확인 상태를 읽을 수 없습니다";

/// A capture that met the tab's one capture lease past its wait (t-66513).
fn snapshot_busy() -> String {
    "workspace_snapshot_busy: 관전 화면은 초당 한 번만 요청할 수 있습니다 — 1초 뒤 다시 요청하세요"
        .to_string()
}

/// The tab's state moved under a request that does not name it here — a
/// handoff, a close, an open the window did not finish.
fn changed() -> String {
    format!(
        "workspace_stale: 작업 브라우저 상태가 바뀌었습니다 — {BROWSER_CLI} tabs로 탭을 확인하고, 다시 본 뒤 번호 없이 다시 보내세요"
    )
}

/// [`changed`], for the tab named: the revision the agent named is not the
/// tab's now, or the tab moved while the request was on its way.
fn stale(label: &str) -> String {
    format!(
        "workspace_stale: 작업 브라우저 {label}의 상태가 바뀌었습니다 — {}로 다시 본 뒤 번호 없이 다시 보내세요",
        look_at(label)
    )
}

/// A change before its agent's first look at the tab, or one the tab wants
/// a fresh look for first (t-67064).
fn look_first(label: &str) -> String {
    format!(
        "workspace_observation_required: 먼저 read, marks 또는 fields를 실행하세요 — {}로 화면을 본 뒤 다시 보내세요",
        look_at(label)
    )
}

/// A change sent without `--workspace-revision` after the tab moved past
/// its agent's last look (t-67064).
fn moved_since_look(label: &str) -> String {
    format!(
        "workspace_changed: 화면이 바뀌었습니다 — {}(또는 read·fields)로 다시 보고 다시 보내세요",
        look_at(label)
    )
}

/// A look that came back without its page's answer — the page timed out,
/// went away, or answered nothing readable — on a tab still in its agent's
/// hands (t-67064): whether the page is busy loading, and the look to send
/// again. A tab whose page keeps not answering is closed by its agent where
/// it `closes` without a look ([`closes_unread`]) and nothing is lost by it;
/// of any other the person hears.
fn look_unanswered(label: &str, loading: bool, closes: bool) -> String {
    let why = if loading {
        "페이지가 아직 로딩 중입니다"
    } else {
        "페이지가 답하지 않았습니다"
    };
    let then = if closes {
        format!(
            "{BROWSER_CLI} close {label}로 닫고 새로 여세요 — 닫으면 잃을 것이 있거나 방금 보낸 것이 어떻게 됐는지 모르면 닫지 말고 사람에게 알리세요"
        )
    } else {
        format!("{BROWSER_CLI} tabs로 상태를 보고 사람에게 알리세요")
    };
    format!(
        "{WORKSPACE_LOOK_UNANSWERED}: {why} — 1초 뒤 {}로 다시 보세요. 다시 답이 없으면 {then}",
        look_at(label)
    )
}

/// The tab's button that hands it back to its agent, as an agent hears of it
/// (t-200592): by what it does first, then its label in the window's source
/// language. The window speaks five languages, so the other four are the
/// zerocode-computer guide's table; a source contract holds every name quoted here
/// and there to the ones the window defines.
const HAND_BACK_BUTTON: &str = "탭을 에이전트에게 돌려주는 단추(한국어 화면은 「다시 맡기기」, 다른 화면 언어의 이름은 zerocode-computer 스킬의 표)";

/// A tab the person holds by hand, or is taking into it (t-67064): its
/// agent neither looks at it nor changes any page nor opens a tab until the
/// person hands it back, and hears so at once — the tab, the person's
/// hand-back button, and the look to send then.
fn person_controlled(label: &str) -> String {
    format!(
        "{WORKSPACE_PERSON_CONTROLLED}: 작업 브라우저 {label}: 사람이 조작 중입니다 — 사람이 {HAND_BACK_BUTTON}를 누를 때까지 이 탭은 볼 수 없습니다. 이 판의 다른 변경과 새 탭 열기도 받지 않습니다. 어디까지 했는지 알리고, 그 단추를 눌러 달라고 사람에게 말한 뒤 기다리세요. 맡겨지면 {}로 다시 보고 이어 가세요",
        look_at(label)
    )
}

/// A paused tab's refusal (t-66200): the word, who lifts the pause — the
/// token `[resume=observe]` or `[resume=person]` a program reads off the
/// line — the tab, and what its agent does next.
fn paused(label: &str, resume: Resume) -> String {
    let (why, next) = match resume {
        Resume::Observe => (
            "결과를 모르는 변경 뒤 일시정지됐습니다",
            format!(
                "{}(또는 read·fields·screenshot)로 새로 본 뒤 이어 가세요. 페이지가 계속 답하지 않으면 사람에게 알리세요",
                look_at(label)
            ),
        ),
        Resume::Person => (
            "일시정지됐습니다",
            format!(
                "사람이 {HAND_BACK_BUTTON}를 눌러 풀면 {}로 다시 보고 이어 가세요. 그전까지 어디까지 했는지 알리고, 그 단추를 눌러 달라고 사람에게 말한 뒤 사람이 풀 때까지 멈추세요",
                look_at(label)
            ),
        ),
    };
    format!(
        "{WORKSPACE_PAUSED}[resume={}]: 작업 브라우저 {label}: {why} — 자동으로 재시도하지 마세요. {next}",
        resume.word()
    )
}

/// What an agent is told at the work browsers' door while the person's stop
/// stands (t-62872): the person stopped it, and only they start it again.
pub(crate) const PERSONS_STOPPED: &str = "workspace_person_stopped: 사람이 정지했습니다 — 사람이 띠에서 다시 시작할 때까지 작업 브라우저를 열거나 쓰지 마세요. 어디까지 했는지 알리고 기다리세요. 다시 시작되면 zerocode-browser tabs로 모드를 확인하세요";

fn busy(label: &str) -> String {
    format!(
        "workspace_busy: 작업 브라우저 {label}의 이전 요청이 끝나지 않았습니다 — 앞 명령의 답을 받은 뒤 다시 보내세요"
    )
}

fn actor_required() -> String {
    format!(
        "workspace_actor_required: 현재 창이 보유한 에이전트 판이 필요합니다 — 이 창이 띄운 에이전트 판에서 {BROWSER_CLI} 명령을 다시 보내세요"
    )
}

fn verb_unknown() -> String {
    format!(
        "workspace_verb_unknown: 지원하지 않는 브라우저 명령입니다 — {BROWSER_CLI} --help로 명령을 보세요"
    )
}

fn owner_mismatch() -> String {
    format!(
        "workspace_owner_mismatch: 다른 에이전트의 작업 브라우저입니다 — {BROWSER_CLI} open <url>로 자신의 작업 탭을 여세요"
    )
}

fn eval_refused(label: &str) -> String {
    format!(
        "workspace_eval_refused: 전용 작업 브라우저는 임의 eval을 받지 않습니다 — {BROWSER_CLI} read·fields·fill {label}을 사용하세요"
    )
}

fn history_unsupported() -> String {
    format!(
        "workspace_history_unsupported: 사람이 조작한 작업 탭의 콘솔·요청 기록은 에이전트에게 주지 않습니다 — {BROWSER_CLI} open <url>로 새 작업 탭을 여세요"
    )
}

/// One of the window's bounds reached: work browsers, an agent's requests,
/// watch captures — `what` names its count.
fn limit(what: &str) -> String {
    format!(
        "workspace_limit: {what}가 한도에 도달했습니다 — {BROWSER_CLI} close <label>로 다 쓴 작업 탭을 닫거나, 앞 요청의 답을 받은 뒤 다시 보내세요"
    )
}

fn exists() -> String {
    format!(
        "workspace_exists: 이미 등록된 작업 브라우저입니다 — {BROWSER_CLI} tabs로 라벨을 확인하세요"
    )
}

/// The bar's own refusals, the person's to read (t-66200).
fn mode_invalid() -> String {
    "workspace_mode_invalid: 전환 중 상태를 직접 지정할 수 없습니다 — 띠에서 일시정지·내가 조작·다시 맡기기 중 하나를 고르세요"
        .to_string()
}

fn missing() -> String {
    "workspace_missing: 이 탭은 전용 작업 브라우저가 아닙니다 — 작업 탭의 띠에서 다시 고르세요"
        .to_string()
}

fn owner_required() -> String {
    "workspace_owner_required: 맡길 에이전트 판이 없습니다 — 띠에서 맡길 에이전트 판을 선택하세요"
        .to_string()
}

/* ---- end of refusals ---- */

/// A refusal's resume word and the words after its token, when the refusal
/// is a paused work browser's ([`paused`]).
pub(crate) fn paused_resume(error: &str) -> Option<(Resume, &str)> {
    let (word, message) = error
        .strip_prefix(WORKSPACE_PAUSED)?
        .strip_prefix("[resume=")?
        .split_once("]: ")?;
    [Resume::Observe, Resume::Person]
        .into_iter()
        .find(|resume| resume.word() == word)
        .map(|resume| (resume, message))
}

/// The words after the code, when a refusal is a tab the person holds
/// ([`person_controlled`]) — only the person lifts it, as `resume=person`.
pub(crate) fn person_controlled_words(error: &str) -> Option<&str> {
    error
        .strip_prefix(WORKSPACE_PERSON_CONTROLLED)?
        .strip_prefix(": ")
}

/// Whether the person holds the tab by hand, or a handoff under way is
/// putting it into their hands (t-67064).
fn persons_hand(state: &State) -> bool {
    state.mode == Mode::Human || (state.mode == Mode::Pausing && state.handing == Some(Mode::Human))
}

/// Why a tab is out of its agent's hands, as its agent hears it (t-67064):
/// the person holds it — or is taking it — by name; any other mode is a
/// pause, with who lifts it.
fn out_of_hands(label: &str, state: &State) -> String {
    if persons_hand(state) {
        person_controlled(label)
    } else {
        paused(label, resume_of(state))
    }
}

/// Who holds the tab, in the word `tabs` says it by (t-67064).
fn mode_word(state: &State) -> &'static str {
    if state.mode == Mode::Agent {
        TAB_MODE_AGENT
    } else if persons_hand(state) {
        TAB_MODE_PERSON
    } else {
        TAB_MODE_PAUSED
    }
}

/// Whether `actor`'s own last look at the tab still stands (t-67064): a
/// change sent without `--workspace-revision` is judged at the revision that
/// look issued. Another agent's look is never one — a tab handed over
/// forgets its last owner's — so no look is a look to send first, and an
/// older one a look to send again.
fn own_look(state: &State, actor: &str, label: &str) -> Result<(), String> {
    match &state.seen {
        Some((seer, revision)) if seer == actor => {
            if *revision == state.revision {
                Ok(())
            } else {
                Err(moved_since_look(label))
            }
        }
        _ => Err(look_first(label)),
    }
}

/// Whether an agent may close this tab without another look: it stands as it
/// was opened, or as this agent saw it last - nobody has had it or changed it
/// since. A page that hangs answers no look, and would keep its tab and a
/// whole core busy.
fn closes_unread(state: &State, actor: &str, label: &str) -> bool {
    match state.seen {
        None => state.revision == OPENED_REVISION,
        Some(_) => own_look(state, actor, label).is_ok(),
    }
}

/// The letter the agent holding a work browser is sent when the person
/// hands it back (t-67064), and the receipt that keeps one hand-back one
/// letter: the tab, its mode, its new revision and the look to send — none
/// of what the person did on the page.
pub(crate) fn handed_back(label: &str, revision: u64) -> (String, String) {
    (
        format!(
            "작업 브라우저 {label}: 사람이 다시 맡겼습니다 — mode {TAB_MODE_AGENT}, workspaceRevision {revision}. 이어서 하세요: {}로 다시 보고 이어 가세요",
            look_at(label)
        ),
        format!("browser-handback:{label}:{revision}"),
    )
}

/// The line the window's log gets when a change of an agent's own sends the
/// work browser it names out of the agent's hands with nobody having touched
/// it (t-200592): the tab, the verb, why, and the exit code the agent got —
/// nothing the page said. `answer` is how the change settled and with what
/// exit code, or `None` when its caller hung up before any answer. A look, a
/// check, a change that went through and a change refused before anything was
/// sent pause nothing, so they leave no line.
pub(crate) fn pause_line(
    label: &str,
    verb: &str,
    answer: Option<(Dispatch, i32)>,
) -> Option<String> {
    if !zerocode_core::agent_browser::unknown_outcome_pauses(verb) {
        return None;
    }
    let (cause, exit) = match answer {
        None => ("hung-up", "none".to_string()),
        Some((Dispatch::Uncertain, code)) => ("outcome-unknown", code.to_string()),
        Some((Dispatch::Completed | Dispatch::NotSent, _)) => return None,
    };
    Some(format!(
        "work browser {label} paused: {verb} {cause} exit={exit}"
    ))
}

/// The door's guard over one agent change: armed when the change starts,
/// told its answer once there is one, and — dropped with the change cut off,
/// or answered with an outcome it could not know — it leaves
/// [`pause_line`]'s line through `sink`.
pub(crate) struct PauseNote {
    label: String,
    verb: String,
    answer: Option<(Dispatch, i32)>,
    sink: Box<dyn Fn(&str) + Send + Sync>,
}

impl PauseNote {
    pub(crate) fn new(
        label: &str,
        verb: &str,
        sink: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        Self {
            label: label.to_string(),
            verb: verb.to_string(),
            answer: None,
            sink: Box::new(sink),
        }
    }

    pub(crate) fn answered(&mut self, dispatch: Dispatch, exit_code: i32) {
        self.answer = Some((dispatch, exit_code));
    }
}

impl Drop for PauseNote {
    fn drop(&mut self) {
        if let Some(line) = pause_line(&self.label, &self.verb, self.answer) {
            (self.sink)(&line);
        }
    }
}

/// The tabs a person's turn hands back to the agent that asked for it
/// (t-200592): the card's 「다 했어요」 for the work browsers the person took by
/// hand while the card stood. `before` is how the agent's tabs stood when the
/// card was raised, `now` how the window holds every tab when the person
/// pressed, `owner_term` the asking agent's pane while it is still there to
/// take them. A tab goes back only if that agent still owns it, it stood in
/// the agent's hands or paused when the card was raised (not the person's, nor
/// on its way to them) and is the person's now, and only on the person's word
/// that the turn is done — a cancel or a silence hands back nothing. Each comes
/// with the revision it stands at, the one its hand-back must name.
pub(crate) fn handed_back_by_turn(
    before: &[Snapshot],
    now: &[Snapshot],
    owner_term: Option<&str>,
    decision: Decision,
) -> Vec<(String, u64)> {
    let (Decision::Allowed, Some(owner)) = (decision, owner_term) else {
        return Vec::new();
    };
    now.iter()
        .filter(|tab| tab.mode == Mode::Human && tab.owner_term.as_deref() == Some(owner))
        .filter(|tab| {
            before.iter().any(|then| {
                then.label == tab.label
                    && matches!(then.mode, Mode::Agent | Mode::Paused)
                    && then.owner_term.as_deref() == Some(owner)
            })
        })
        .map(|tab| (tab.label.clone(), tab.revision))
        .collect()
}

/// Who lifts a tab's pause (t-66200): its owner's look only for the pause
/// its own change of unknown outcome left, still standing at that revision,
/// with the session's regrant on and no popup waiting; the person for every
/// other — their pause or stop, their hand, a handoff, a navigation or a
/// popup the window did not finish.
fn resume_of(state: &State) -> Resume {
    if state.mode == Mode::Paused
        && !state.closed
        && state.regrant
        && !state.popup_pending
        && state.uncertain_at == Some(state.revision)
    {
        Resume::Observe
    } else {
        Resume::Person
    }
}

/// The control revision a tab opens at: nothing has moved it yet.
const OPENED_REVISION: u64 = 1;

fn next_revision(state: &mut State) -> Result<(), String> {
    state.revision = state
        .revision
        .checked_add(1)
        .ok_or_else(|| unavailable("제어 상태 번호가 소진됐습니다"))?;
    Ok(())
}

/// Whether `actor` may change a page: not while a tab it owns is out of its
/// hands. The refusal names that tab and who lifts it (t-66200) — a tab only
/// the person can lift before one the actor's own look can — and a tab the
/// person holds by name (t-67064).
fn owner_ready(held: &BTreeMap<String, Arc<Workspace>>, actor: &str) -> Result<(), String> {
    let mut looks = None;
    for (label, workspace) in held {
        let state = workspace.lock()?;
        if state.owner.as_deref() != Some(actor) || state.mode == Mode::Agent {
            continue;
        }
        match resume_of(&state) {
            Resume::Person => return Err(out_of_hands(label, &state)),
            Resume::Observe if looks.is_none() => looks = Some(paused(label, Resume::Observe)),
            Resume::Observe => {}
        }
    }
    looks.map_or(Ok(()), Err)
}

fn agent_holds(state: &State, control: &StepControl) -> bool {
    !state.closed
        && state.mode == Mode::Agent
        && state.revision == control.revision
        && state.owner.as_deref() == Some(control.owner.as_str())
}

impl Workspaces {
    fn lock(&self) -> Result<MutexGuard<'_, BTreeMap<String, Arc<Workspace>>>, String> {
        self.held
            .lock()
            .map_err(|_| unavailable("작업 브라우저 목록을 확인할 수 없습니다"))
    }

    pub(crate) fn register(
        &self,
        label: &str,
        owner: Option<&str>,
        restored: bool,
    ) -> Result<Snapshot, String> {
        let mut held = self.lock()?;
        if held.contains_key(label) {
            return Err(exists());
        }
        if held.len() >= WORKSPACE_CAP {
            return Err(limit("작업 브라우저 수"));
        }
        if let Some(owner) = owner {
            owner_ready(&held, owner)?;
        }
        let workspace = Arc::new(Workspace {
            label: label.to_string(),
            state: Mutex::new(State {
                mode: if restored || owner.is_none() {
                    Mode::Paused
                } else {
                    Mode::Agent
                },
                revision: OPENED_REVISION,
                in_flight: 0,
                capturing: 0,
                needs_observation: true,
                owner: owner.map(str::to_string),
                popup_pending: false,
                closed: false,
                person_controlled: false,
                regrant: true,
                uncertain_at: None,
                seen: None,
                handing: None,
            }),
            drained: Notify::new(),
        });
        let snapshot = workspace.snapshot(&*workspace.lock()?);
        self.closed
            .lock()
            .map_err(|_| unavailable(CLOSES_UNREADABLE))?
            .remove(label);
        held.insert(label.to_string(), workspace);
        Ok(snapshot)
    }

    fn get(&self, label: &str) -> Result<Option<Arc<Workspace>>, String> {
        Ok(self.lock()?.get(label).cloned())
    }

    pub(crate) fn snapshot(&self, label: &str) -> Result<Option<Snapshot>, String> {
        self.get(label)?
            .map(|workspace| Ok(workspace.snapshot(&*workspace.lock()?)))
            .transpose()
    }

    /// Whether a box this tab's page raises — `alert`, `confirm`, `prompt`,
    /// the question before leaving — is the person's to answer: the tab is no
    /// work browser, or they hold it or are taking it, which a page that asks
    /// until it hears Yes lets them do only so. Asked on the window's own
    /// thread, which may hold one of these locks already, so it waits for
    /// neither: with the list out of reach the box is drawn, and a tab out of
    /// reach is a work browser all the same.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn persons_box(&self, label: &str) -> bool {
        let Ok(held) = self.held.try_lock() else {
            return true;
        };
        held.get(label).is_none_or(|workspace| {
            workspace
                .state
                .try_lock()
                .is_ok_and(|state| persons_hand(&state))
        })
    }

    pub(crate) fn snapshots(&self) -> Result<Vec<Snapshot>, String> {
        self.lock()?
            .values()
            .map(|workspace| Ok(workspace.snapshot(&*workspace.lock()?)))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn allows_person(&self, label: &str) -> Result<bool, String> {
        Ok(self
            .snapshot(label)?
            .is_none_or(|snapshot| snapshot.mode == Mode::Human && snapshot.in_flight == 0))
    }

    #[cfg(test)]
    pub(crate) fn allows_agent_metadata(
        &self,
        label: &str,
        actor: Option<&str>,
    ) -> Result<bool, String> {
        let Some(workspace) = self.get(label)? else {
            return Ok(actor.is_some());
        };
        let state = workspace.lock()?;
        Ok(!state.closed
            && state.mode == Mode::Agent
            && state.owner.as_deref() == actor
            && actor.is_some())
    }

    pub(crate) fn check_actor(&self, actor: Option<&str>, verb: &str) -> Result<(), String> {
        let actor = actor.ok_or_else(actor_required)?;
        let row = zerocode_core::agent_browser::browser_verb(verb).ok_or_else(verb_unknown)?;
        let held = self.lock()?;
        if row.changes_page {
            owner_ready(&held, actor)?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn begin_actor(
        &self,
        actor: Option<&str>,
        verb: &str,
    ) -> Result<Option<ActorOperation>, String> {
        self.begin_actor_target(actor, verb, None)
    }

    pub(crate) fn begin_actor_target(
        &self,
        actor: Option<&str>,
        verb: &str,
        label: Option<&str>,
    ) -> Result<Option<ActorOperation>, String> {
        let actor = actor.ok_or_else(actor_required)?;
        let row = zerocode_core::agent_browser::browser_verb(verb).ok_or_else(verb_unknown)?;
        if !row.changes_page {
            return Ok(None);
        }
        let held = self.lock()?;
        owner_ready(&held, actor)?;
        let mut actors = self
            .actors
            .lock()
            .map_err(|_| unavailable(AGENTS_UNREADABLE))?;
        let mut owners = Vec::with_capacity(held.len());
        let mut workspaces = Vec::new();
        for workspace in held.values() {
            let state = workspace.lock()?;
            if let Some(owner) = &state.owner {
                owners.push(owner.clone());
                if owner == actor {
                    workspaces.push(workspace.clone());
                }
            }
        }
        actors.retain(|actor, activity| {
            owners.contains(actor)
                || activity.state.lock().map_or(true, |state| {
                    state.in_flight != 0 || !state.uncertain.is_empty()
                })
        });
        if actors.len() >= WORKSPACE_CAP && !actors.contains_key(actor) {
            return Err(limit("에이전트 요청 수"));
        }
        let activity = actors.entry(actor.to_string()).or_default().clone();
        let mut state = activity
            .state
            .lock()
            .map_err(|_| unavailable(AGENTS_UNREADABLE))?;
        if state.in_flight >= WORKSPACE_CAP
            || (state.uncertain.len() >= WORKSPACE_CAP
                && label.is_some_and(|label| !state.uncertain.contains(label)))
        {
            return Err(limit("에이전트 요청 수"));
        }
        state.in_flight += 1;
        drop(state);
        Ok(Some(ActorOperation {
            activity,
            label: label.map(str::to_string),
            workspaces,
            pauses: zerocode_core::agent_browser::unknown_outcome_pauses(verb),
            completed: false,
            notice: None,
        }))
    }

    #[cfg(test)]
    pub(crate) fn begin(
        &self,
        label: &str,
        actor: Option<&str>,
        verb: &str,
    ) -> Result<Option<Operation>, String> {
        let revision = self.snapshot(label)?.map(|snapshot| snapshot.revision);
        self.begin_at(label, actor, verb, revision)
    }

    pub(crate) fn begin_at(
        &self,
        label: &str,
        actor: Option<&str>,
        verb: &str,
        expected_revision: Option<u64>,
    ) -> Result<Option<Operation>, String> {
        let actor = actor.ok_or_else(actor_required)?;
        let row = zerocode_core::agent_browser::browser_verb(verb).ok_or_else(verb_unknown)?;
        let held = self.lock()?;
        if row.changes_page {
            owner_ready(&held, actor)?;
        }
        let Some(workspace) = held.get(label).cloned() else {
            if expected_revision.is_some() {
                return Err(stale(label));
            }
            return Ok(None);
        };
        let mut state = workspace.lock()?;
        if state.closed || expected_revision.is_some_and(|revision| revision != state.revision) {
            return Err(stale(label));
        }
        if state.owner.as_deref() != Some(actor) {
            return Err(owner_mismatch());
        }
        let observes = zerocode_core::agent_browser::observes(verb);
        // The owner's look at a tab its own change of unknown outcome paused,
        // under the session's regrant, is the one verb such a tab admits: it
        // lifts the pause when it completes (t-66200).
        let resumes = state.mode != Mode::Agent && observes && resume_of(&state) == Resume::Observe;
        if state.mode != Mode::Agent && !resumes {
            return Err(out_of_hands(label, &state));
        }
        let activity = if resumes {
            self.actors
                .lock()
                .map_err(|_| unavailable(AGENTS_UNREADABLE))?
                .get(actor)
                .cloned()
        } else {
            None
        };
        if verb == "eval" {
            return Err(eval_refused(label));
        }
        if state.person_controlled && zerocode_core::agent_browser::reads_history(verb) {
            return Err(history_unsupported());
        }
        let needs_look =
            row.changes_page && !(verb == "close" && closes_unread(&state, actor, label));
        // A change that names no revision is judged at the one its own
        // agent's last look issued (t-67064) — never another agent's.
        if needs_look && expected_revision.is_none() {
            own_look(&state, actor, label)?;
        }
        if state.in_flight != 0 {
            return Err(busy(label));
        }
        if needs_look && state.needs_observation {
            return Err(look_first(label));
        }
        state.in_flight = 1;
        let revision = state.revision;
        drop(state);
        drop(held);
        Ok(Some(Operation {
            workspace,
            revision,
            owner: Some(actor.to_string()),
            changes_page: row.changes_page,
            pauses: zerocode_core::agent_browser::unknown_outcome_pauses(verb),
            observes,
            navigates: zerocode_core::agent_browser::navigates(verb),
            resumes,
            activity,
            completed: false,
            notice: None,
        }))
    }

    /// An agent's `open`, at the door (t-62872): refused while the person's
    /// stop stands, and registered under that stop's own lock, so no work
    /// browser comes into an agent's hands after the person's stop.
    pub(crate) fn register_agents(
        &self,
        label: &str,
        owner: Option<&str>,
    ) -> Result<Snapshot, String> {
        crate::computer_use::guard::unless_persons_stop(|| self.register(label, owner, false))
            .unwrap_or_else(|| Err(PERSONS_STOPPED.to_string()))
    }

    /// An agent's verb on a browser, at the door (t-62872): on a work browser
    /// it is refused while the person's stop stands — the window's own stop,
    /// the helper never asked — and admitted under that stop's own lock, so no
    /// read or input an agent sends after the person's stop gets in while the
    /// window is still on its way to pause the browser. A browser that is no
    /// work browser is not the stop's.
    pub(crate) fn begin_agents(
        &self,
        label: &str,
        actor: Option<&str>,
        verb: &str,
        expected_revision: Option<u64>,
    ) -> Result<Option<Operation>, String> {
        if self.get(label)?.is_none() {
            return self.begin_at(label, actor, verb, expected_revision);
        }
        crate::computer_use::guard::unless_persons_stop(|| {
            self.begin_at(label, actor, verb, expected_revision)
        })
        .unwrap_or_else(|| Err(PERSONS_STOPPED.to_string()))
    }

    /// How the work browser `label` stands for `actor` on its `tabs` line
    /// (t-67064): who holds it, the revision `actor`'s own last look issued,
    /// and the tab's own — read by the door that reads the person's stop
    /// (t-62872). `None` for a tab that is no work browser; refused — so
    /// `tabs` leaves the tab off — while the person's stop stands, and for a
    /// tab another agent holds.
    pub(crate) fn standing_agents(
        &self,
        label: &str,
        actor: Option<&str>,
    ) -> Result<Option<Standing>, String> {
        let actor = actor.ok_or_else(actor_required)?;
        let Some(workspace) = self.get(label)? else {
            return Ok(None);
        };
        crate::computer_use::guard::unless_persons_stop(|| {
            let state = workspace.lock()?;
            if state.closed {
                return Err(stale(label));
            }
            if state.owner.as_deref() != Some(actor) {
                return Err(owner_mismatch());
            }
            Ok(Some(Standing {
                mode: mode_word(&state),
                seen: state
                    .seen
                    .as_ref()
                    .filter(|(seer, _)| seer == actor)
                    .map(|(_, revision)| *revision),
                revision: state.revision,
            }))
        })
        .unwrap_or_else(|| Err(PERSONS_STOPPED.to_string()))
    }

    /// The control revision the door may look at itself for a press by name
    /// (`click --text`) on the work browser `label`: the tab is in `actor`'s
    /// hands, and stands as that agent last saw it or as it opened. A tab
    /// anything else moved — the person's hand, a popup, a press nobody heard
    /// the end of — is refused in the words any change meets there: the door's
    /// own look would lift the pause that press left (t-66200), and the name be
    /// pressed again before its agent read what the first press did. `None` for
    /// a tab that is no work browser.
    pub(crate) fn admits_a_name(
        &self,
        label: &str,
        actor: Option<&str>,
    ) -> Result<Option<u64>, String> {
        let (Some(workspace), Some(actor)) = (self.get(label)?, actor) else {
            return Ok(None);
        };
        crate::computer_use::guard::unless_persons_stop(|| {
            let state = workspace.lock()?;
            if state.owner.as_deref() != Some(actor) {
                return Err(owner_mismatch());
            }
            if state.mode != Mode::Agent {
                return Err(out_of_hands(label, &state));
            }
            if state.seen.is_some() || state.revision != OPENED_REVISION {
                own_look(&state, actor, label)?;
            }
            Ok(Some(state.revision))
        })
        .unwrap_or_else(|| Err(PERSONS_STOPPED.to_string()))
    }

    /// What the agent does after its look at a work browser came back
    /// without the page's answer (t-67064): who holds the tab now, when the
    /// tab left its hands; otherwise whether the page is busy loading and
    /// the look to send again. None for a tab that is no work browser or not
    /// this agent's.
    pub(crate) fn after_failed_look(
        &self,
        label: &str,
        actor: Option<&str>,
        loading: bool,
    ) -> Option<String> {
        let workspace = self.get(label).ok()??;
        let state = workspace.lock().ok()?;
        let actor = actor?;
        if state.closed || state.owner.as_deref() != Some(actor) {
            return None;
        }
        Some(if state.mode == Mode::Agent {
            look_unanswered(label, loading, closes_unread(&state, actor, label))
        } else {
            out_of_hands(label, &state)
        })
    }

    pub(crate) fn begin_person(
        &self,
        label: &str,
        expected_revision: Option<u64>,
    ) -> Result<Option<Operation>, String> {
        let Some(workspace) = self.get(label)? else {
            return if expected_revision.is_some() {
                Err(changed())
            } else {
                Ok(None)
            };
        };
        let mut state = workspace.lock()?;
        if state.closed || expected_revision != Some(state.revision) {
            return Err(changed());
        }
        if state.mode != Mode::Human {
            return Err(paused(label, Resume::Person));
        }
        if state.in_flight != 0 {
            return Err(busy(label));
        }
        state.in_flight = 1;
        let revision = state.revision;
        drop(state);
        Ok(Some(Operation {
            workspace,
            revision,
            owner: None,
            changes_page: true,
            pauses: true,
            observes: false,
            navigates: false,
            resumes: false,
            activity: None,
            completed: false,
            notice: None,
        }))
    }

    /// Decide a pane's placement against its tab's state and make the native
    /// moves inside that decision, under the tab's lock (t-66513). A tab still
    /// at the revision the window placed it by is shown for the person's eyes
    /// only when they watch it — whoever holds it, the shield takes their
    /// input — and for their hand only while it is in their hands; anything
    /// else stays hidden. A tab that is no work browser is the person's own.
    pub(crate) fn with_placement<T>(
        &self,
        label: &str,
        expected_revision: Option<u64>,
        watching: bool,
        operation: impl FnOnce(Placement) -> Result<T, String>,
    ) -> Result<T, String> {
        let shown = |current: bool, persons: bool| match (current, watching, persons) {
            (false, _, _) => Placement::Hidden,
            (true, true, _) => Placement::Watch,
            (true, false, true) => Placement::Control,
            (true, false, false) => Placement::Hidden,
        };
        let Some(workspace) = self.get(label)? else {
            return operation(shown(expected_revision.is_none(), true));
        };
        let state = workspace.lock()?;
        operation(shown(
            !state.closed && expected_revision == Some(state.revision),
            state.mode == Mode::Human,
        ))
    }

    #[cfg(test)]
    pub(crate) fn transition(
        &self,
        label: &str,
        target: Mode,
        expected_revision: u64,
    ) -> Result<Transition, String> {
        self.transition_owned(label, target, expected_revision, None)
    }

    pub(crate) fn transition_owned(
        &self,
        label: &str,
        target: Mode,
        expected_revision: u64,
        owner: Option<&str>,
    ) -> Result<Transition, String> {
        if target == Mode::Pausing {
            return Err(mode_invalid());
        }
        let held = self.lock()?;
        let workspace = held.get(label).cloned().ok_or_else(missing)?;
        let mut state = workspace.lock()?;
        if state.closed || state.revision != expected_revision {
            return Err(changed());
        }
        if target == Mode::Agent && owner.or(state.owner.as_deref()).is_none() {
            return Err(owner_required());
        }
        let activity = match state.owner.as_deref() {
            Some(owner) => self
                .actors
                .lock()
                .map_err(|_| unavailable(AGENTS_UNREADABLE))?
                .get(owner)
                .cloned(),
            None => None,
        };
        next_revision(&mut state)?;
        state.mode = Mode::Pausing;
        state.handing = Some(target);
        state.needs_observation = true;
        let revision = state.revision;
        drop(state);
        drop(held);
        // A look still waiting on the tab's page hears at once that the tab
        // left its agent's hands (t-67064).
        workspace.drained.notify_waiters();
        Ok(Transition {
            workspace,
            activity,
            owner: owner.map(str::to_string),
            revision,
            target,
            fenced: target == Mode::Paused,
            regrant: false,
            completed: false,
            notice: None,
        })
    }

    /// The person turns the session's regrant off on a tab's bar (t-66200):
    /// a pause its owner's change of unknown outcome leaves waits for the
    /// person again, the one standing now included.
    pub(crate) fn end_regrant(&self, label: &str) -> Result<Snapshot, String> {
        let workspace = self.get(label)?.ok_or_else(missing)?;
        let mut state = workspace.lock()?;
        state.regrant = false;
        Ok(workspace.snapshot(&state))
    }

    pub(crate) fn reserve_popup(
        &self,
        label: &str,
        expected_revision: u64,
    ) -> Result<bool, String> {
        let Some(workspace) = self.get(label)? else {
            return Ok(false);
        };
        let mut state = workspace.lock()?;
        if state.closed
            || state.mode != Mode::Agent
            || state.revision != expected_revision
            || state.popup_pending
        {
            return Ok(false);
        }
        state.popup_pending = true;
        Ok(true)
    }

    /// Who holds this tab, so a popup it opens goes to the same hands.
    #[cfg(target_os = "macos")]
    pub(crate) fn owner_of(&self, label: &str) -> Result<Option<String>, String> {
        let Some(workspace) = self.get(label)? else {
            return Ok(None);
        };
        Ok(workspace.lock()?.owner.clone())
    }

    /// Whether a tab that this one's page asked for is still on its way.
    pub(crate) fn popup_pending(&self, label: &str) -> Result<bool, String> {
        let Some(workspace) = self.get(label)? else {
            return Ok(false);
        };
        Ok(workspace.lock()?.popup_pending)
    }

    pub(crate) fn release_popup(&self, label: &str) -> Result<(), String> {
        if let Some(workspace) = self.get(label)? {
            workspace.lock()?.popup_pending = false;
        }
        Ok(())
    }

    pub(crate) fn with_agent_popup(
        &self,
        label: &str,
        expected_revision: u64,
        navigate: impl FnOnce() -> Result<(), String>,
    ) -> Result<bool, String> {
        let held = self.lock()?;
        let Some(workspace) = held.get(label) else {
            return Ok(false);
        };
        workspace.lock()?.popup_pending = false;
        let owner = workspace.lock()?.owner.clone();
        let Some(owner) = owner else {
            return Ok(false);
        };
        if owner_ready(&held, &owner).is_err() {
            return Ok(false);
        }
        let mut state = workspace.lock()?;
        if state.closed || state.mode != Mode::Agent || state.revision != expected_revision {
            return Ok(false);
        }
        state.needs_observation = true;
        next_revision(&mut state)?;
        let navigated = navigate();
        if navigated.is_err() {
            state.mode = Mode::Paused;
        }
        drop(state);
        // A look still waiting on the tab's old page hears at once that the
        // tab moved under it (t-67064).
        workspace.drained.notify_waiters();
        navigated.map(|()| true)
    }

    #[cfg(test)]
    pub(crate) fn begin_snapshot(&self, label: &str) -> Result<Frame, String> {
        self.begin_snapshot_for(label, true)
    }

    fn frame_slot(&self, label: &str) -> Result<Arc<FrameSlot>, String> {
        let mut frames = self
            .frames
            .lock()
            .map_err(|_| unavailable(WATCH_UNREADABLE))?;
        if frames.len() >= WORKSPACE_CAP && !frames.contains_key(label) {
            return Err(limit("관전 화면 수"));
        }
        Ok(frames.entry(label.to_string()).or_default().clone())
    }

    /// The tab's capture lease now, or busy.
    pub(crate) fn begin_snapshot_for(&self, label: &str, spectator: bool) -> Result<Frame, String> {
        take_frame(&self.frame_slot(label)?, spectator)?.map_err(|_| snapshot_busy())
    }

    /// The tab's capture lease, waited for instead of refused (t-66513). A
    /// watch frame that meets another capture in flight — an agent's
    /// screenshot, a step's evidence — or its own second not yet over waits
    /// for its turn, at most [`FRAME_INTERVAL`], and starts after every agent
    /// capture waiting beside it; one watch frame waits at a time. An agent
    /// capture waits the same at most for the capture in flight.
    pub(crate) async fn lease_frame(&self, label: &str, spectator: bool) -> Result<Frame, String> {
        let slot = self.frame_slot(label)?;
        let _waiting = Waiting::enter(slot.clone(), spectator)?;
        let deadline = Instant::now() + FRAME_INTERVAL;
        loop {
            let released = slot.released.notified();
            tokio::pin!(released);
            released.as_mut().enable();
            let wake = match take_frame(&slot, spectator)? {
                Ok(frame) => return Ok(frame),
                Err(Turn::Released) => deadline,
                Err(Turn::At(at)) => at.min(deadline),
            };
            if Instant::now() >= deadline {
                return Err(snapshot_busy());
            }
            tokio::select! {
                () = released => {}
                () = tokio::time::sleep_until(wake.into()) => {}
            }
        }
    }

    /// An agent capture's turn at the tab's lease (t-66513): it waits — at
    /// most [`FRAME_INTERVAL`] — for the capture in flight to end, and holds
    /// every watch frame off while it is held, so the lease a step's evidence
    /// takes next under its own admission is the agent's. A turn that waited
    /// out its bound is given all the same: the admission then meets the busy
    /// lease, as it did before any waiting.
    pub(crate) async fn agent_turn(&self, label: &str) -> Result<FrameTurn, String> {
        let slot = self.frame_slot(label)?;
        let waiting = Waiting::enter(slot.clone(), false)?;
        let deadline = tokio::time::Instant::now() + FRAME_INTERVAL;
        loop {
            let released = slot.released.notified();
            tokio::pin!(released);
            released.as_mut().enable();
            let in_flight = slot.lock()?.in_flight;
            if !in_flight || tokio::time::timeout_at(deadline, released).await.is_err() {
                return Ok(FrameTurn { _waiting: waiting });
            }
        }
    }

    pub(crate) fn navigation_check(
        &self,
        label: &str,
        actor: Option<&str>,
    ) -> Result<EvidenceCheck, String> {
        let Some(workspace) = self.get(label)? else {
            return Ok(EvidenceCheck(None));
        };
        let control = {
            let state = workspace.lock()?;
            let control = StepControl {
                label: label.to_string(),
                owner: actor.ok_or_else(actor_required)?.to_string(),
                revision: state.revision,
            };
            if !agent_holds(&state, &control) {
                return Err(stale(label));
            }
            control
        };
        Ok(EvidenceCheck(Some((workspace, control))))
    }

    pub(crate) fn admit_evidence(
        &self,
        label: &str,
        control: Option<&StepControl>,
    ) -> Result<Option<(Frame, EvidenceCheck)>, String> {
        match (self.get(label)?, control) {
            (None, None) => Ok(Some((
                self.begin_snapshot_for(label, false)?,
                EvidenceCheck(None),
            ))),
            (Some(workspace), Some(control)) if control.label == label => {
                let state = workspace.lock()?;
                if !agent_holds(&state, control) {
                    return Ok(None);
                }
                let frame = self.begin_snapshot_for(label, false)?;
                drop(state);
                Ok(Some((
                    frame,
                    EvidenceCheck(Some((workspace, control.clone()))),
                )))
            }
            _ => Ok(None),
        }
    }

    pub(crate) fn publish(
        &self,
        label: &str,
        expected_revision: u64,
        publish: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let held = self.lock()?;
        let workspace = held.get(label).ok_or_else(changed)?;
        let state = workspace.lock()?;
        if state.closed || state.revision != expected_revision {
            return Err(changed());
        }
        publish()
    }

    pub(crate) fn cancel_unpublished(
        &self,
        label: &str,
        expected_revision: u64,
        published: impl FnOnce() -> bool,
    ) -> Result<bool, String> {
        let mut held = self.lock()?;
        if published() {
            return Ok(false);
        }
        let Some(workspace) = held.get(label).cloned() else {
            return Ok(true);
        };
        let mut state = workspace.lock()?;
        if state.revision != expected_revision {
            return Err(changed());
        }
        state.closed = true;
        state.mode = Mode::Paused;
        state.needs_observation = true;
        drop(state);
        held.remove(label);
        workspace.drained.notify_waiters();
        Ok(true)
    }

    pub(crate) fn begin_close(
        &self,
        label: &str,
        expected_revision: Option<u64>,
    ) -> Result<Option<Closing>, String> {
        let Some(workspace) = self.get(label)? else {
            return Ok(None);
        };
        let mut state = workspace.lock()?;
        if state.closed || expected_revision.is_some_and(|expected| expected != state.revision) {
            return Err(changed());
        }
        let revision = state.revision;
        next_revision(&mut state)?;
        state.closed = true;
        state.mode = Mode::Paused;
        state.needs_observation = true;
        drop(state);
        workspace.drained.notify_waiters();
        Ok(Some(Closing {
            workspace,
            revision,
            completed: false,
            notice: None,
        }))
    }

    pub(crate) fn closed_at(&self, label: &str, revision: u64) -> Result<bool, String> {
        Ok(self
            .closed
            .lock()
            .map_err(|_| unavailable(CLOSES_UNREADABLE))?
            .get(label)
            == Some(&revision))
    }

    pub(crate) fn confirm_closed(&self, label: &str, revision: u64) -> Result<(), String> {
        let mut closed = self
            .closed
            .lock()
            .map_err(|_| unavailable(CLOSES_UNREADABLE))?;
        if closed.len() >= WORKSPACE_CAP && !closed.contains_key(label) {
            closed.pop_first();
        }
        closed.insert(label.to_string(), revision);
        Ok(())
    }

    pub(crate) fn remove(&self, label: &str) -> Result<(), String> {
        let workspace = self.lock()?.remove(label);
        if let Some(workspace) = workspace {
            workspace.lock()?.closed = true;
            workspace.drained.notify_waiters();
        }
        self.frames
            .lock()
            .map_err(|_| unavailable(WATCH_UNREADABLE))?
            .remove(label);
        for activity in self
            .actors
            .lock()
            .map_err(|_| unavailable(AGENTS_UNREADABLE))?
            .values()
        {
            activity
                .state
                .lock()
                .map_err(|_| unavailable(AGENTS_UNREADABLE))?
                .uncertain
                .remove(label);
        }
        Ok(())
    }
}

pub(crate) struct Closing {
    workspace: Arc<Workspace>,
    revision: u64,
    completed: bool,
    notice: Option<Notice>,
}

impl Closing {
    pub(crate) fn notifying(mut self, notice: impl Fn(Snapshot) + Send + Sync + 'static) -> Self {
        self.notice = Some(Box::new(notice));
        self
    }

    pub(crate) fn finish(mut self) {
        self.completed = true;
    }
}

impl Drop for Closing {
    fn drop(&mut self) {
        if self.completed {
            return;
        }
        let snapshot = if let Ok(mut state) = self.workspace.lock() {
            if state.revision <= self.revision {
                return;
            }
            state.closed = false;
            state.mode = Mode::Paused;
            state.needs_observation = true;
            state.revision = state.revision.saturating_add(1);
            Some(self.workspace.snapshot(&state))
        } else {
            None
        };
        self.workspace.drained.notify_waiters();
        if let (Some(notice), Some(snapshot)) = (&self.notice, snapshot) {
            notice(snapshot);
        }
    }
}

pub(crate) struct ActorOperation {
    activity: Arc<ActorActivity>,
    label: Option<String>,
    workspaces: Vec<Arc<Workspace>>,
    /// Whether an unknown outcome pauses the actor's tabs
    /// (`unknown_outcome_pauses`).
    pauses: bool,
    completed: bool,
    notice: Option<Notice>,
}

impl ActorOperation {
    pub(crate) fn notifying(mut self, notice: impl Fn(Snapshot) + Send + Sync + 'static) -> Self {
        self.notice = Some(Box::new(notice));
        self
    }

    pub(crate) fn settle(mut self, dispatch: Dispatch) {
        self.completed = dispatch != Dispatch::Uncertain;
    }

    /// Whether this request ends with its tabs out of the actor's hands.
    fn leaves_paused(&self) -> bool {
        !self.completed && self.pauses
    }
}

impl Drop for ActorOperation {
    fn drop(&mut self) {
        if let Ok(mut state) = self.activity.state.lock() {
            state.in_flight = state.in_flight.saturating_sub(1);
            if self.leaves_paused()
                && let Some(label) = &self.label
            {
                state.uncertain.insert(label.clone());
            }
        }
        if self.leaves_paused() {
            // A change of unknown outcome on one of the actor's own work
            // browsers pauses that tab alone, and a look may lift it where the
            // tab stood in the actor's hands or under the pause its own request
            // left (t-66200); the actor's other tabs wait for that look at the
            // door ([`owner_ready`]). One on any other tab pauses every tab the
            // actor owns, for the person to lift.
            let own = self.label.as_ref().is_some_and(|label| {
                self.workspaces
                    .iter()
                    .any(|workspace| workspace.label == *label)
            });
            for workspace in self
                .workspaces
                .iter()
                .filter(|workspace| !own || self.label.as_ref() == Some(&workspace.label))
            {
                if let Ok(mut state) = workspace.lock()
                    && !state.closed
                {
                    let agents = own
                        && (state.mode == Mode::Agent
                            || state.uncertain_at == Some(state.revision));
                    state.mode = Mode::Paused;
                    state.needs_observation = true;
                    state.revision = state.revision.saturating_add(1);
                    state.uncertain_at = agents.then_some(state.revision);
                    let snapshot = workspace.snapshot(&state);
                    drop(state);
                    workspace.drained.notify_waiters();
                    if let Some(notice) = &self.notice {
                        notice(snapshot);
                    }
                }
            }
        }
        self.activity.drained.notify_waiters();
    }
}

pub(crate) struct Frame(Arc<FrameSlot>);
impl Drop for Frame {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.lock() {
            state.in_flight = false;
        }
        self.0.released.notify_waiters();
    }
}

pub(crate) struct Operation {
    workspace: Arc<Workspace>,
    revision: u64,
    owner: Option<String>,
    changes_page: bool,
    /// Whether an unknown outcome pauses the tab (`unknown_outcome_pauses`).
    pauses: bool,
    observes: bool,
    /// A navigation the window must see settle before the tab changes hands
    /// (`navigates`): a pause it leaves is the person's to lift (t-66200).
    navigates: bool,
    /// The owner's look at a tab its own uncertain change paused, under the
    /// session's regrant: completing, it lifts the pause (t-66200).
    resumes: bool,
    /// The owner's requests, whose record of uncertain targets a lifting look
    /// clears of its own tab.
    activity: Option<Arc<ActorActivity>>,
    completed: bool,
    notice: Option<Notice>,
}

impl Operation {
    pub(crate) fn notifying(mut self, notice: impl Fn(Snapshot) + Send + Sync + 'static) -> Self {
        self.notice = Some(Box::new(notice));
        self
    }

    pub(crate) fn step_control(&self) -> Option<StepControl> {
        Some(StepControl {
            label: self.workspace.label.clone(),
            owner: self.owner.clone()?,
            revision: self.revision,
        })
    }

    /// Issue the read's captured revision only while the same actor still
    /// owns the same Agent control interval. A transition during the await
    /// makes the whole observation unusable, including an otherwise good PNG.
    /// A look that lifts a pause (t-66200) issues the revision it lifts the
    /// tab to — after the change it settles — and does so under the person's
    /// stop's own lock, so no tab comes back into an agent's hands after the
    /// person stopped.
    pub(crate) fn finish_observation(self) -> Result<u64, String> {
        if self.resumes {
            return crate::computer_use::guard::unless_persons_stop(|| self.observed())
                .unwrap_or_else(|| Err(PERSONS_STOPPED.to_string()));
        }
        self.observed()
    }

    fn observed(mut self) -> Result<u64, String> {
        let mut state = self.workspace.lock()?;
        let lifts = self.lifts(&state);
        if let Some(refusal) = self.refused(&state, lifts) {
            return Err(refusal);
        }
        if lifts {
            if let Some(activity) = &self.activity {
                activity
                    .state
                    .lock()
                    .map_err(|_| unavailable(AGENTS_UNREADABLE))?
                    .uncertain
                    .remove(&self.workspace.label);
            }
            next_revision(&mut state)?;
            state.mode = Mode::Agent;
            state.uncertain_at = None;
        }
        state.needs_observation = false;
        // The look its agent's next change without a revision is judged at
        // (t-67064).
        let revision = state.revision;
        state.seen = self.owner.clone().map(|owner| (owner, revision));
        self.completed = true;
        Ok(revision)
    }

    /// Whether this look lifts the pause it was let in under (t-66200).
    fn lifts(&self, state: &State) -> bool {
        self.resumes && state.mode == Mode::Paused && resume_of(state) == Resume::Observe
    }

    /// The refusal this look's completion meets as the tab stands now, or
    /// none: the one reading the look completes by and is answered early by
    /// ([`Self::taken`]). A tab the person's hand took under it is said by
    /// name (t-67064); any other move is stale.
    fn refused(&self, state: &State, lifts: bool) -> Option<String> {
        let label = &self.workspace.label;
        if !self.observes || state.closed || state.owner != self.owner || self.owner.is_none() {
            return Some(stale(label));
        }
        if state.revision != self.revision {
            return Some(if persons_hand(state) {
                person_controlled(label)
            } else {
                stale(label)
            });
        }
        (state.mode != Mode::Agent && !lifts).then(|| out_of_hands(label, state))
    }

    /// Resolves once this look's tab leaves its agent's hands while its page
    /// is still asked (t-67064) — the person takes it, a pause or the person's
    /// stop holds it, a change of unknown outcome pauses it, it closes — with
    /// the refusal its completion would meet then. Never while the tab stands
    /// as the look was let in.
    async fn taken(&self) -> String {
        loop {
            let notified = self.workspace.drained.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let state = match self.workspace.lock() {
                    Ok(state) => state,
                    Err(error) => return error,
                };
                if let Some(refusal) = self.refused(&state, self.lifts(&state)) {
                    return refusal;
                }
            }
            notified.await;
        }
    }

    pub(crate) fn finish(self, succeeded: bool) {
        self.settle(Dispatch::of(succeeded));
    }

    /// Settle the request as its dispatch went. Answers the revision the
    /// agent's next change may name (t-67064): a change that completed and
    /// left its tab in the same agent's hands, at the revision it was let in
    /// at, wanting no fresh look — what the door stamps on the change's
    /// answer. A look's revision is its completion's ([`Self::finish_observation`]).
    pub(crate) fn settle(mut self, dispatch: Dispatch) -> Option<u64> {
        let mut next = None;
        if dispatch != Dispatch::NotSent
            && let Ok(mut state) = self.workspace.lock()
            && !state.closed
            && state.revision == self.revision
            && state.mode == Mode::Agent
            && state.owner == self.owner
        {
            if self.observes {
                state.needs_observation = dispatch == Dispatch::Uncertain;
            } else if self.changes_page
                && dispatch == Dispatch::Completed
                && !state.needs_observation
            {
                next = Some(state.revision);
            }
        }
        self.completed = dispatch != Dispatch::Uncertain || !self.pauses;
        next
    }
}

/// A look's page work, unless its tab leaves its agent's hands first
/// (t-67064): then the look answers at once with who holds the tab now — a
/// page that never answers no longer holds the agent until it times out —
/// and its page script is let go; the handoff's page fence still waits for
/// it. Anything but a look on a work browser is waited for whole: a change
/// in flight is the handoff's to wait for.
pub(crate) async fn unless_taken<T>(
    operation: Option<&Operation>,
    work: impl std::future::Future<Output = T>,
) -> Result<T, String> {
    let Some(look) = operation.filter(|operation| operation.observes) else {
        return Ok(work.await);
    };
    tokio::select! {
        biased;
        done = work => Ok(done),
        refusal = look.taken() => Err(refusal),
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        let snapshot = if let Ok(mut state) = self.workspace.lock() {
            state.in_flight = state.in_flight.saturating_sub(1);
            if !state.closed
                && !self.completed
                && self.observes
                && state.revision == self.revision
                && state.mode == Mode::Agent
            {
                state.needs_observation = true;
            }
            if !state.closed && !self.completed && self.pauses {
                // The owner's own change of unknown outcome (t-66200): a look
                // may lift the pause it leaves — unless the person's handoff
                // was already on its way, the change was a navigation, or the
                // change was the person's own.
                let agents = self.owner.is_some() && state.mode == Mode::Agent && !self.navigates;
                state.mode = Mode::Paused;
                state.needs_observation = true;
                state.revision = state.revision.saturating_add(1);
                state.uncertain_at = agents.then_some(state.revision);
            }
            Some(self.workspace.snapshot(&state))
        } else {
            None
        };
        self.workspace.drained.notify_waiters();
        if let (Some(notice), Some(snapshot)) = (&self.notice, snapshot) {
            notice(snapshot);
        }
    }
}

pub(crate) struct Transition {
    workspace: Arc<Workspace>,
    activity: Option<Arc<ActorActivity>>,
    owner: Option<String>,
    revision: u64,
    target: Mode,
    fenced: bool,
    /// The person's 「다시 맡기기」 on the bar (t-66200): handing the tab
    /// back turns the session's regrant on.
    regrant: bool,
    completed: bool,
    notice: Option<Notice>,
}

impl Transition {
    pub(crate) fn notifying(mut self, notice: impl Fn(Snapshot) + Send + Sync + 'static) -> Self {
        self.notice = Some(Box::new(notice));
        self
    }

    /// Whether this handoff is the person's 「다시 맡기기」 on the tab's bar —
    /// the one press that turns the session's regrant on (t-66200). Another
    /// road back to the agent (the band's resume) leaves it as it stood.
    pub(crate) fn regranting(mut self, regrant: bool) -> Self {
        self.regrant = regrant;
        self
    }

    pub(crate) fn snapshot(&self) -> Result<Snapshot, String> {
        Ok(self.workspace.snapshot(&*self.workspace.lock()?))
    }

    pub(crate) async fn wait(&self) -> Result<(), String> {
        loop {
            let notified = self.workspace.drained.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let activity_notified = self
                .activity
                .as_ref()
                .map(|activity| activity.drained.notified());
            tokio::pin!(activity_notified);
            if let Some(notified) = activity_notified.as_mut().as_pin_mut() {
                notified.enable();
            }
            let actor_drained = self.actor_drained()?;
            {
                let state = self.workspace.lock()?;
                if state.closed || state.revision != self.revision || state.mode != Mode::Pausing {
                    return Err(changed());
                }
                if state.in_flight == 0 && state.capturing == 0 && actor_drained {
                    return Ok(());
                }
            }
            tokio::select! {
                _ = notified => {},
                _ = async {
                    if let Some(notified) = activity_notified.as_mut().as_pin_mut() { notified.await; }
                    else { std::future::pending::<()>().await; }
                } => {}
            }
        }
    }

    fn actor_drained(&self) -> Result<bool, String> {
        self.activity.as_ref().map_or(Ok(true), |activity| {
            activity
                .state
                .lock()
                .map(|state| state.in_flight == 0)
                .map_err(|_| unavailable(AGENTS_UNREADABLE))
        })
    }

    pub(crate) fn fence_labels(&self) -> Result<Vec<String>, String> {
        if !self.actor_drained()? {
            return Err(changed());
        }
        let mut labels = BTreeSet::from([self.workspace.label.clone()]);
        if let Some(activity) = &self.activity {
            labels.extend(
                activity
                    .state
                    .lock()
                    .map_err(|_| unavailable(AGENTS_UNREADABLE))?
                    .uncertain
                    .iter()
                    .cloned(),
            );
        }
        Ok(labels.into_iter().collect())
    }

    pub(crate) fn confirm_fence(&mut self) -> Result<(), String> {
        if !self.actor_drained()? {
            return Err(changed());
        }
        let state = self.workspace.lock()?;
        if state.closed
            || state.revision != self.revision
            || state.mode != Mode::Pausing
            || state.in_flight != 0
        {
            return Err(changed());
        }
        if let Some(activity) = &self.activity {
            activity
                .state
                .lock()
                .map_err(|_| unavailable(AGENTS_UNREADABLE))?
                .uncertain
                .clear();
        }
        self.fenced = true;
        Ok(())
    }

    pub(crate) fn finish(mut self) -> Result<Snapshot, String> {
        if !self.actor_drained()? {
            return Err(changed());
        }
        let snapshot = {
            let mut state = self.workspace.lock()?;
            if state.closed
                || state.revision != self.revision
                || state.mode != Mode::Pausing
                || state.in_flight != 0
                || state.capturing != 0
                || !self.fenced
            {
                return Err(changed());
            }
            next_revision(&mut state)?;
            state.mode = self.target;
            state.handing = None;
            state.person_controlled |= self.target == Mode::Human;
            // The person's 「다시 맡기기」 turns the session's regrant back on
            // where they had turned it off (t-66200).
            state.regrant |= self.target == Mode::Agent && self.regrant;
            if let Some(owner) = self.owner.take() {
                // A tab handed to another agent keeps no look of its last
                // owner's for the new one to go on by (t-67064).
                if state.owner.as_deref() != Some(owner.as_str()) {
                    state.seen = None;
                }
                state.owner = Some(owner);
            }
            self.workspace.snapshot(&state)
        };
        self.completed = true;
        if let Some(notice) = &self.notice {
            notice(snapshot.clone());
        }
        Ok(snapshot)
    }
}

impl Drop for Transition {
    fn drop(&mut self) {
        if self.completed {
            return;
        }
        let snapshot = if let Ok(mut state) = self.workspace.lock() {
            if state.closed || state.revision != self.revision || state.mode != Mode::Pausing {
                return;
            }
            state.mode = Mode::Paused;
            state.handing = None;
            state.needs_observation = true;
            state.revision = state.revision.saturating_add(1);
            Some(self.workspace.snapshot(&state))
        } else {
            None
        };
        self.workspace.drained.notify_waiters();
        if let (Some(notice), Some(snapshot)) = (&self.notice, snapshot) {
            notice(snapshot);
        }
    }
}

#[cfg(test)]
#[path = "browser_workspace_tests.rs"]
mod workspace_tests;
