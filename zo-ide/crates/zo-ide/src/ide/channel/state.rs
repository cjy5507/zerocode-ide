//! 채널이 붙들고 있는 것 — 프레임 팬아웃·프롬프트 등록부·들어온 명령.
//!
//! 소켓 쪽([`super::server`])과 프런트엔드 쪽([`crate::ide::events`])이 이
//! 하나를 `Arc` 로 나눠 쥔다. 세션(`PlainSession`)은 여기 들어오지 않는다:
//! 턴이 도는 동안 세션은 턴 future 가 소유하고 있어, 소켓 핸들러가 그것을
//! 잠그려 들면 답이 턴을 기다리게 된다. 대신 프런트엔드가 상태 카드와
//! 히스토리를 **밀어 넣고**, 소켓은 마지막으로 밀린 값만 읽는다.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use runtime::message_stream::{PermissionDecision, RenderBlock, ToolCallStatus};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, oneshot, watch, Notify};

/// 구독자가 뒤처졌을 때 버퍼가 붙드는 줄 수. 한 턴의 델타는 이보다 훨씬
/// 많지만, 뒤처진 구독자에게 중요한 것은 최신 상태이지 놓친 델타가 아니다 —
/// `Lagged` 는 건너뛰고 계속 읽는다([`super::server`]).
const FRAME_BUFFER: usize = 1024;

/// 프런트엔드가 소켓에 답을 넘길 때 쓰는 어휘.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// 권한 모달의 결정.
    Permission(PermissionDecision),
    /// 질문 모달이 고른 라벨(또는 자유 텍스트) 목록.
    Question(Vec<String>),
}

/// 답이 프롬프트에 닿지 못한 이유. 코드가 아니라 **사정**을 돌려주는 것은
/// 상태가 JSON-RPC 를 알 이유가 없기 때문이다 — 코드로 낮추는 일은
/// [`super::server`] 한 곳에서만 한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerRefusal {
    /// 그런 프롬프트가 없다 — 처음부터 없었거나, 이미 답을 받고 은퇴했다.
    NotWaiting,
    /// 프롬프트는 있는데 답의 종류가 다르다.
    WrongKind,
}

/// Why `session.steer` was refused by [`ChannelState::steer`] or
/// [`ChannelState::queue_notice_for_turn`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteerRefusal {
    /// No turn is running on a root session, where idle steers are refused.
    NoRunningTurn,
    /// A `turn_id` was named while no turn is running.
    TurnNamedWhileIdle,
    /// The named `turn_id` does not match the currently running turn.
    WrongTurn {
        /// Turn id named by the caller.
        asked: u64,
        /// Turn id currently running.
        running: u64,
    },
}

/// 등록된 프롬프트의 종류 — `permission.respond` 가 질문 프롬프트를,
/// `question.respond` 가 권한 프롬프트를 해소하지 못하게 막는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptKind {
    /// 권한 승인 요청.
    Permission,
    /// 툴이 사람에게 던진 질문.
    Question,
}

impl PromptKind {
    /// 이 종류의 프롬프트가 받을 수 있는 답인가.
    #[must_use]
    pub const fn accepts(self, answer: &Answer) -> bool {
        matches!(
            (self, answer),
            (PromptKind::Permission, Answer::Permission(_))
                | (PromptKind::Question, Answer::Question(_))
        )
    }
}

/// IDE 가 채널로 보내온, 프런트엔드가 처리해야 할 것.
///
/// 프롬프트 답은 여기 없다 — 그것은 프롬프트 등록부로 곧장 가고, 파킹된
/// 프롬프트를 쥔 쪽이 [`ChannelState::wait_answer`] 로 받는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// A human control handled by the session's owning frontend between turns.
    ConversationAction {
        ticket: u64,
        expected_session: String,
        action: zerocode_core::conversation_control::Action,
    },
    /// IDE 의 Stop 버튼. `turn_id` 가 실려 있으면 그 턴에 대한 것이다.
    CancelTurn {
        /// 클라이언트가 지목한 턴(없으면 지금 도는 턴).
        turn_id: Option<u64>,
    },
    /// 도는 턴에 끼워 넣을 사람의 말.
    Steer {
        /// 넣을 텍스트.
        text: String,
    },
    /// The window's mail notice (`session.steer` with `kind: "notice"`,
    /// t-75726): folded into a running turn as a steer is, and otherwise the
    /// opening words of the next turn, which is the window's and not the
    /// person's. The composer draft is not touched either way.
    Notice {
        /// The pointer text, as the window wrote it.
        text: String,
    },
    /// A successful `auth.reload` whose display label should be shown once by
    /// whichever frontend currently owns the pane.
    AccountSwitch {
        label: String,
    },
    /// The window's click on a row of the run list (t-167212,
    /// `zerocode_core::run_link`): open that helper's or shell's page as the
    /// list's Enter does, if the list still holds the id and nothing else is
    /// in front. Otherwise nothing moves.
    OpenRun {
        /// The row's helper id or shell task id.
        id: String,
    },
    /// The parent asked this teammate to leave (`teammate.close`, t-2513
    /// §2.2). An idle teammate writes its closing document and exits; one
    /// mid-turn cancels the turn first. A root session never receives it —
    /// the server refuses the method unless the pane declared itself a
    /// teammate.
    Close {
        /// The parent's word for why, carried into `result-final.json`.
        reason: String,
    },
}

impl Command {
    /// Whether this command stops a running turn (`CancelTurn`, or a `Close`
    /// that is not a parent release such as `delivered` or `lane_done`).
    #[must_use]
    pub fn is_turn_stop(&self) -> bool {
        match self {
            Self::CancelTurn { .. } => true,
            Self::Close { reason } => !crate::teammate::close_reason_from(reason).is_release(),
            Self::ConversationAction { .. }
            | Self::Steer { .. }
            | Self::Notice { .. }
            | Self::AccountSwitch { .. }
            | Self::OpenRun { .. } => false,
        }
    }
}

/// The parent side of `auth.reload`: told the params the window sent, it
/// carries them to every live pane child (t-2513 §2.6). Installed by the host
/// that knows the children — the frontend with the session's registry — and
/// run off the socket loop, so a slow child never delays the window's answer.
pub type ChildFanout = Arc<dyn Fn(&serde_json::Value) + Send + Sync>;

/// The parent side of `mcp.call`: one named MCP tool call routed to this
/// session's MCP runtime (the same dispatch the inline passthrough uses), or
/// an error rendered as text. Installed by the session host; absent when the
/// session has no MCP servers, in which case the method fails by name.
pub type McpBridge = Arc<dyn Fn(&str, &serde_json::Value) -> Result<String, String> + Send + Sync>;

/// The helpers a `helper.stop` may name: the registry that lists them and the
/// session id their manifests are stamped with (t-16031). The front-end that
/// owns the roster installs it when it starts relaying the roster and retires
/// it when that relay ends, so an id is always resolved against the roster the
/// window is looking at — across `/new` and `/resume` too.
#[derive(Clone)]
pub struct HelperOwner {
    /// The session's agent registry.
    pub registry: Arc<tools::AgentRegistry>,
    /// The session id its helpers' manifests carry.
    pub session_id: String,
}

/// `session.info` / `session_status` 프레임이 읽는 한 장.
///
/// 프런트엔드가 밀어 넣는다 — 세션을 잠그지 않고도 소켓이 답할 수 있도록.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusCard {
    /// 활성 모델 id.
    pub model: String,
    /// 정규화된 권한 라벨(`read-only`/`workspace-write`/`danger-full-access`).
    pub permission_mode: String,
    /// effort 라벨. 없으면 `None`.
    pub effort: Option<String>,
    /// 세션의 작업 디렉터리.
    pub cwd: String,
    /// 추정 컨텍스트 토큰.
    pub ctx_tokens: u64,
    /// 모델의 컨텍스트 창 크기.
    pub context_window: u64,
    /// 이 트리에는 git 조회가 없다 — 언제나 `None` 이고, 하네스/서브스크라이버
    /// 쪽 스키마를 맞추려고 자리만 지킨다.
    pub git_branch: Option<String>,
    /// 이 세션의 모델이 말을 거는 계정 — 창의 상태바가 그대로 보여 줄 수 있게
    /// (`docs/design/zo-ide-account-oauth.md` §2.3).
    ///
    /// 계정 저장소가 없는 프로바이더(xAI·Ollama)와 아무 자격도 못 찾은 판은
    /// `None` 이고, 프레임에서 그 열쇠는 통째로 빠진다 — 모르는 것을 빈
    /// 이름으로 그리면 창은 "로그아웃" 으로 읽는다.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub account: Option<AccountCard>,
    /// Persistent goal/loop controller state for board and sidebar consumers.
    #[serde(default)]
    pub autonomy: crate::autonomy::AutonomyStatus,
    /// What the live Working row says now. Omitted while the first token is
    /// still inside the normal grace period and whenever the pane is idle.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub activity: Option<ActivityCard>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityCard {
    pub verb: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub target: Option<String>,
    pub phase: String,
    pub elapsed_secs: u64,
}

/// `session_status.account` 의 몸통.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountCard {
    /// `anthropic` | `openai` | `google`.
    pub provider: String,
    /// 창이 `auth.reload` 에 실어 보낸 표시 이름. 창이 말해 주지 않았으면
    /// `None` — 이메일이나 계정 id 를 zo 가 지어내지 않는다.
    pub label: Option<String>,
    /// `ide-managed` | `own-login` | `keychain` | `env`.
    pub origin: String,
}

/// `session.subscribe` 가 돌려주는 히스토리 한 줄. `zo serve` 의
/// `HistoryEntry` 와 같은 모양이라 하네스 `first_question_in` 이 세션 이름을
/// 여기서 읽어 낸다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// `system` | `user` | `assistant` | `tool`.
    pub role: String,
    /// 납작하게 편 본문.
    pub text: String,
}

/// 등록된 프롬프트 하나 — 답이 오면 `watch` 로 기다리는 모두에게 알린다.
///
/// oneshot 이 아닌 이유는 둘이다. 답 하나를 **둘**이 볼 수 있어야 하고(파킹된
/// 프롬프트를 푸는 쪽과 자기 모달을 내리는 쪽), 아무도 아직 기다리지 않는
/// 사이에 도착한 답도 **남아 있어야** 한다 — oneshot 은 받는 쪽이 없으면
/// 답을 잃는다.
struct PromptSlot {
    kind: PromptKind,
    answer: watch::Sender<Option<Answer>>,
}

/// A queued command paired with the running turn it belongs to, if any.
///
/// Running-turn `CancelTurn` and `Steer` commands carry `Some(turn_id)` so
/// [`ChannelState::end_turn`], [`ChannelState::begin_turn`], and dequeue paths
/// drop them once that turn is no longer active. Idle teammate steers, window
/// `Notice` commands, `Close` commands, other turn-independent commands, and
/// idle direct `push_command` injections carry `None` so turn boundaries leave
/// them intact.
struct QueuedCommand {
    command: Command,
    bound_turn: Option<u64>,
    delivery: Delivery,
}

enum Delivery {
    Ordinary,
    TeammateHandoff,
    Named(oneshot::Sender<()>),
}

pub(crate) enum SelectedCommand {
    Ordinary(Command),
    Named(NamedSteer),
}

/// Dropping a selection before the turn accepts it refuses the RPC.
pub(crate) struct NamedSteer {
    text: String,
    turn_id: u64,
    receipt: oneshot::Sender<()>,
}

impl NamedSteer {
    pub(crate) fn deliver(self, state: &ChannelState, accept: impl FnOnce(String) -> bool) {
        let turn = state.turn.lock().unwrap_or_else(PoisonError::into_inner);
        if *turn == Some(self.turn_id) && !self.receipt.is_closed() && accept(self.text) {
            let _ = self.receipt.send(());
        }
    }
}

impl SelectedCommand {
    // For direct channel consumers the dequeue itself is the handoff.
    fn receive(self) -> Option<Command> {
        match self {
            Self::Ordinary(command) => Some(command),
            Self::Named(steer) => {
                steer.receipt.send(()).ok()?;
                Some(Command::Steer { text: steer.text })
            }
        }
    }
}

impl QueuedCommand {
    fn new(command: Command, bound_turn: Option<u64>) -> Self {
        Self {
            command,
            bound_turn,
            delivery: Delivery::Ordinary,
        }
    }

    fn is_stale(&self, current_turn: Option<u64>) -> bool {
        self.bound_turn
            .is_some_and(|bound| current_turn != Some(bound))
    }

    fn into_live(self, current_turn: Option<u64>) -> Option<SelectedCommand> {
        if self.is_stale(current_turn) {
            return None;
        }
        if let Delivery::Named(receipt) = self.delivery {
            let Command::Steer { text } = self.command else { return None };
            if receipt.is_closed() {
                return None;
            }
            return Some(SelectedCommand::Named(NamedSteer {
                text,
                turn_id: self.bound_turn?,
                receipt,
            }));
        }
        Some(SelectedCommand::Ordinary(self.command))
    }
}

/// Command FIFO paired with the exact count of queued turn-stop commands.
///
/// Maintaining `stop_count` across every mutation lets `pop_live_stop` return
/// `None` in O(1) without scanning normal commands when no stop is queued.
struct CommandQueue {
    items: VecDeque<QueuedCommand>,
    stop_count: usize,
}

impl CommandQueue {
    fn new() -> Self {
        Self {
            items: VecDeque::new(),
            stop_count: 0,
        }
    }

    fn push_back(&mut self, queued: QueuedCommand) {
        if queued.command.is_turn_stop() {
            self.stop_count += 1;
        }
        self.items.push_back(queued);
    }

    fn pop_front(&mut self) -> Option<QueuedCommand> {
        let queued = self.items.pop_front()?;
        if queued.command.is_turn_stop() {
            debug_assert!(self.stop_count > 0);
            self.stop_count -= 1;
        }
        Some(queued)
    }

    fn remove(&mut self, index: usize) -> Option<QueuedCommand> {
        let queued = self.items.remove(index)?;
        if queued.command.is_turn_stop() {
            debug_assert!(self.stop_count > 0);
            self.stop_count -= 1;
        }
        Some(queued)
    }

    fn retain<F: FnMut(&mut QueuedCommand) -> bool>(&mut self, mut keep: F) {
        let stop_count = &mut self.stop_count;
        self.items.retain_mut(|queued| {
            let kept = keep(queued);
            if !kept && queued.command.is_turn_stop() {
                debug_assert!(*stop_count > 0);
                *stop_count -= 1;
            }
            kept
        });
        debug_assert_eq!(
            self.stop_count,
            self.items
                .iter()
                .filter(|queued| queued.command.is_turn_stop())
                .count()
        );
    }

    fn replace_notice(&mut self, text: String) -> usize {
        let before = self.items.len();
        self.retain(|queued| !matches!(queued.command, Command::Notice { .. }));
        let replaced = before - self.items.len();
        self.push_back(QueuedCommand::new(Command::Notice { text }, None));
        replaced
    }

    fn restore_notice(&mut self, text: String) -> bool {
        if self
            .items
            .iter()
            .any(|queued| matches!(queued.command, Command::Notice { .. }))
        {
            return false;
        }
        self.push_back(QueuedCommand::new(Command::Notice { text }, None));
        true
    }

    fn take_live(&mut self, current_turn: Option<u64>) -> Vec<Command> {
        self.stop_count = 0;
        std::mem::take(&mut self.items)
            .into_iter()
            .filter_map(|queued| queued.into_live(current_turn)?.receive())
            .collect()
    }

    fn pop_live(&mut self, current_turn: Option<u64>, accept_named: bool) -> Option<SelectedCommand> {
        while let Some(queued) = self.pop_front() {
            // Dropping the receipt refuses this request without acknowledging
            // it or disturbing the order of notices and ordinary commands.
            if !accept_named && matches!(queued.delivery, Delivery::Named(_)) {
                continue;
            }
            if let Some(command) = queued.into_live(current_turn) {
                return Some(command);
            }
        }
        None
    }

    fn pop_live_stop(&mut self, current_turn: Option<u64>) -> Option<Command> {
        if self.stop_count == 0 {
            return None;
        }
        let mut index = 0;
        while index < self.items.len() {
            if self.items[index].is_stale(current_turn) {
                let _ = self.remove(index);
                if self.stop_count == 0 {
                    return None;
                }
                continue;
            }
            if self.items[index].command.is_turn_stop() {
                return self.remove(index).map(|queued| queued.command);
            }
            index += 1;
        }
        debug_assert_eq!(self.stop_count, 0);
        None
    }
}

/// The kinds whose LATEST frame the channel keeps for a late subscriber, in
/// the order `session.subscribe` appends them after the replay history —
/// the order the window hydrates them in (`note_zo_session_history`).
pub const SNAPSHOT_KINDS: [&str; 4] = [
    super::wire::FRAME_SESSION_STATUS,
    super::wire::FRAME_TURN,
    super::wire::FRAME_SUBAGENTS,
    super::wire::FRAME_SESSION_CAPABILITIES,
];

/// 채널의 공유 상태.
pub struct ChannelState {
    session_id: String,
    active_session_id: Mutex<String>,
    frames: broadcast::Sender<Arc<String>>,
    status: Mutex<StatusCard>,
    capabilities: Mutex<super::capabilities::Snapshot>,
    history: Mutex<Vec<HistoryEntry>>,
    /// The last frame of each snapshot kind (`session_status`, `turn`,
    /// `subagents`), as the bytes it went out as. A subscriber that attaches
    /// after the fact gets them appended to its history so its status bar,
    /// turn indicator and helper roster come back without waiting for the
    /// next change (design t-2511 §3). Replaced, never appended: a snapshot
    /// is the whole state of its kind.
    snapshots: Mutex<HashMap<&'static str, String>>,
    prompts: Mutex<HashMap<u64, PromptSlot>>,
    /// The tool calls running now, by the id their blocks carry: counted from
    /// the block that says a call started to the one that says it ended, and
    /// cleared with the turn. `session.list` reports the count so a parent can
    /// tell a pane running a build from one that stopped (t-12076).
    running_calls: Mutex<HashSet<String>>,
    next_prompt_id: AtomicU64,
    commands: Mutex<CommandQueue>,
    commands_arrived: Notify,
    conversation_controls: std::sync::atomic::AtomicBool,
    conversation_busy: std::sync::atomic::AtomicBool,
    next_conversation_action: AtomicU64,
    conversation_replies: Mutex<BTreeMap<u64, Option<serde_json::Value>>>,
    turn: Mutex<Option<u64>>,
    next_turn_id: AtomicU64,
    seq: AtomicU64,
    /// How many `session.capabilities` requests were answered. A refused
    /// exact launch holds its channel until this is nonzero or a deadline
    /// passes, so the host reads the verdict rather than a closed socket.
    capabilities_reads: AtomicU64,
    /// This pane is a teammate (t-2513): `session.steer` with no turn running
    /// opens its NEXT turn instead of being refused, and `teammate.close` is
    /// a method it answers. Off for a root session, whose idle composer is
    /// the person's.
    idle_steer: std::sync::atomic::AtomicBool,
    /// Where `auth.reload` fans out to, when this pane has children.
    child_fanout: Mutex<Option<ChildFanout>>,
    /// Where `mcp.call` is answered, when this session has MCP servers.
    mcp_bridge: Mutex<Option<McpBridge>>,
    /// Whose helpers `helper.stop` may stop, once the roster relay is up.
    helper_owner: Mutex<Option<HelperOwner>>,
    /// How many of the shells the last turn left running the window was last
    /// told still run (t-158340).
    shells_told: Mutex<usize>,
}

impl ChannelState {
    /// 빈 상태 하나. `session_id` 는 `session.list`/`info` 가 답하는 이름이다.
    #[must_use]
    pub fn new(session_id: String) -> Self {
        let (frames, _first) = broadcast::channel(FRAME_BUFFER);
        Self {
            capabilities: Mutex::new(super::capabilities::Snapshot::pending(&session_id)),
            active_session_id: Mutex::new(session_id.clone()),
            session_id,
            frames,
            status: Mutex::new(StatusCard::default()),
            history: Mutex::new(Vec::new()),
            snapshots: Mutex::new(HashMap::new()),
            prompts: Mutex::new(HashMap::new()),
            running_calls: Mutex::new(HashSet::new()),
            next_prompt_id: AtomicU64::new(1),
            commands: Mutex::new(CommandQueue::new()),
            commands_arrived: Notify::new(),
            conversation_controls: std::sync::atomic::AtomicBool::new(false),
            conversation_busy: std::sync::atomic::AtomicBool::new(false),
            next_conversation_action: AtomicU64::new(1),
            conversation_replies: Mutex::new(BTreeMap::new()),
            turn: Mutex::new(None),
            next_turn_id: AtomicU64::new(1),
            seq: AtomicU64::new(0),
            capabilities_reads: AtomicU64::new(0),
            idle_steer: std::sync::atomic::AtomicBool::new(false),
            child_fanout: Mutex::new(None),
            mcp_bridge: Mutex::new(None),
            helper_owner: Mutex::new(None),
            shells_told: Mutex::new(0),
        }
    }

    /// A turn ended leaving `running` shells of its own running, and its end
    /// frame says so (t-158340).
    pub fn told_shells(&self, running: usize) {
        *self.shells_told.lock().unwrap_or_else(PoisonError::into_inner) = running;
    }

    /// Whether fewer of the shells the last turn left running still run than
    /// the window was last told — and if so, `running` is what it is told
    /// now. Only a turn's end raises the count; between turns it only falls.
    #[must_use]
    pub fn fewer_shells(&self, running: usize) -> bool {
        let mut told = self.shells_told.lock().unwrap_or_else(PoisonError::into_inner);
        let fewer = running < *told;
        if fewer {
            *told = running;
        }
        fewer
    }

    /// Declare this pane a teammate: an idle steer opens the next turn, and
    /// `teammate.close` is answered.
    pub fn set_idle_steer(&self, accepted: bool) {
        self.idle_steer.store(accepted, Ordering::Relaxed);
    }

    /// Whether a steer with no running turn opens the next one.
    #[must_use]
    pub fn accepts_idle_steer(&self) -> bool {
        self.idle_steer.load(Ordering::Relaxed)
    }

    /// Install where `auth.reload` fans out to.
    pub fn set_child_fanout(&self, fanout: Option<ChildFanout>) {
        *self.child_fanout.lock().unwrap_or_else(PoisonError::into_inner) = fanout;
    }

    /// The installed fan-out, if any.
    #[must_use]
    pub fn child_fanout(&self) -> Option<ChildFanout> {
        self.child_fanout
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Install where `mcp.call` is answered.
    pub fn set_mcp_bridge(&self, bridge: Option<McpBridge>) {
        *self.mcp_bridge.lock().unwrap_or_else(PoisonError::into_inner) = bridge;
    }

    /// The installed bridge, if any.
    #[must_use]
    pub fn mcp_bridge(&self) -> Option<McpBridge> {
        self.mcp_bridge
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Install whose helpers `helper.stop` may stop.
    pub fn set_helper_owner(&self, owner: Option<HelperOwner>) {
        *self.helper_owner.lock().unwrap_or_else(PoisonError::into_inner) = owner;
    }

    /// The installed owner, if any.
    #[must_use]
    pub fn helper_owner(&self) -> Option<HelperOwner> {
        self.helper_owner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Retire the owner installed for `registry` — that one only. A session
    /// switch starts the next roster relay before the last one is dropped, and
    /// the next one's owner must survive it.
    pub fn retire_helper_owner_of(&self, registry: &Arc<tools::AgentRegistry>) {
        let mut slot = self.helper_owner.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.as_ref().is_some_and(|owner| Arc::ptr_eq(&owner.registry, registry)) {
            *slot = None;
        }
    }

    /// One `session.capabilities` answer went out.
    pub fn note_capabilities_read(&self) {
        self.capabilities_reads.fetch_add(1, Ordering::Relaxed);
    }

    /// How many `session.capabilities` answers went out so far.
    #[must_use]
    pub fn capabilities_reads(&self) -> u64 {
        self.capabilities_reads.load(Ordering::Relaxed)
    }

    /// 이 채널이 말하는 세션의 id.
    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Update the active session id after `/new`, `/clear`, or `/resume`.
    pub fn set_active_session_id(&self, session_id: impl Into<String>) {
        *self.active_session_id.lock().unwrap_or_else(PoisonError::into_inner) = session_id.into();
    }

    /// Current active session id (initially the launch id, updated on switch).
    #[must_use]
    pub fn active_session_id(&self) -> String {
        self.active_session_id
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Whether `named` identifies this channel's current or launch session.
    #[must_use]
    pub fn matches_session(&self, named: &str) -> bool {
        named == self.session_id
            || *self.active_session_id.lock().unwrap_or_else(PoisonError::into_inner) == named
    }

    /// 지금까지 흘려보낸 프레임 수 — `session.subscribe` 의 `next_seq`.
    #[must_use]
    pub fn next_seq(&self) -> u64 {
        self.seq.load(Ordering::Relaxed)
    }

    /// 새 구독자. 응답을 쓰기 **전에** 잡아야 그 사이 프레임이 새지 않는다.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<String>> {
        self.frames.subscribe()
    }

    /// How many subscribers are reading frames right now. The receiver
    /// `broadcast::channel` hands back at birth is dropped there, so a channel
    /// nobody subscribed to counts zero.
    #[must_use]
    pub fn subscriber_count(&self) -> usize {
        self.frames.receiver_count()
    }

    /// 직렬화가 끝난 한 줄을 모든 구독자에게. 구독자가 없으면 조용히
    /// 버려진다 — 맨 터미널에서 채널이 열려 있기만 한 상태가 정상이다.
    ///
    /// 줄 하나를 [`Arc`] 로 나눠 준다: 구독자가 둘이어도 문자열은 하나다.
    pub fn publish_line(&self, line: String) {
        self.seq.fetch_add(1, Ordering::Relaxed);
        let _ = self.frames.send(Arc::new(line));
    }

    /// 직렬화할 수 있는 것 하나를 프레임으로. 직렬화가 실패하면 조용히
    /// 버린다 — 프레임 한 장 때문에 턴이 멈출 이유는 없다.
    pub fn publish<T: serde::Serialize>(&self, frame: &T) {
        if let Ok(line) = serde_json::to_string(frame) {
            self.publish_line(line);
        }
    }

    /// A frame that is the WHOLE state of its kind: published like any other
    /// line and kept as the kind's latest snapshot, so `session.subscribe`
    /// can hand it to a late subscriber. `kind` must be the frame's `type`.
    pub fn publish_snapshot<T: serde::Serialize>(&self, kind: &'static str, frame: &T) {
        if let Ok(line) = serde_json::to_string(frame) {
            self.snapshots
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(kind, line.clone());
            self.publish_line(line);
        }
    }

    /// The `subagents` snapshot: like [`Self::publish_snapshot`], plus the
    /// channel's own frame sequence number stamped onto the frame as `seq`
    /// — the transport's counter, kept apart from the registry `generation`
    /// (roster changes) and an agent's `run_generation` (resumes), which the
    /// frame carries from the registry. The number is taken and the line
    /// sent under one increment, so `seq` is exactly this frame's position.
    pub fn publish_subagents_snapshot<T: serde::Serialize>(&self, frame: &T) {
        let Ok(mut value) = serde_json::to_value(frame) else {
            return;
        };
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        if let Some(object) = value.as_object_mut() {
            object.insert("seq".to_string(), serde_json::Value::from(seq));
        }
        let Ok(line) = serde_json::to_string(&value) else {
            return;
        };
        self.snapshots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(super::wire::FRAME_SUBAGENTS, line.clone());
        let _ = self.frames.send(Arc::new(line));
    }

    /// The latest snapshot of `kind`, as its wire bytes.
    #[must_use]
    pub fn snapshot(&self, kind: &str) -> Option<String> {
        self.snapshots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(kind)
            .cloned()
    }

    /// What `session.subscribe` hands a new subscriber: the replay history
    /// (`{role,text}` entries) followed by the latest snapshot of each kind in
    /// [`SNAPSHOT_KINDS`] order, as frame-shaped objects carrying `type`.
    ///
    /// Read AFTER the subscription is taken (`server::dispatch`), so a change
    /// that lands between the two is in the snapshot or in the stream or in
    /// both — never in neither. A duplicate is harmless: every snapshot kind
    /// is idempotent, and the `subagents` generation lets the reader drop the
    /// older of two.
    #[must_use]
    pub fn hydration_history(&self) -> Vec<serde_json::Value> {
        let mut history: Vec<serde_json::Value> = self
            .history()
            .into_iter()
            .filter_map(|entry| serde_json::to_value(entry).ok())
            .collect();
        let snapshots = self
            .snapshots
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for kind in SNAPSHOT_KINDS {
            if let Some(frame) = snapshots
                .get(kind)
                .and_then(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            {
                history.push(frame);
            }
        }
        history
    }

    /// Clone only: the request handler never performs discovery or selection.
    #[must_use]
    pub fn capabilities(&self) -> super::capabilities::Snapshot {
        self.capabilities.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Serialize updates under the receipt lock so a slower producer cannot
    /// publish an older revision after a newer one. Return false on a no-op.
    pub fn update_capabilities(&self, update: impl FnOnce(&mut super::capabilities::Snapshot)) -> bool {
        let mut held = self.capabilities.lock().unwrap_or_else(PoisonError::into_inner);
        let mut next = held.clone();
        update(&mut next);
        next.revision = held.revision;
        if next == *held { return false; }
        if serde_json::to_value(&next).ok() == serde_json::to_value(&*held).ok() {
            *held = next;
            return false;
        }
        next.revision += 1;
        if let Some(current) = next.current.as_mut() {
            current["revision"] = serde_json::json!(next.revision);
        }
        let Ok(mut frame) = serde_json::to_value(&next) else { return false; };
        frame["type"] = serde_json::json!(super::wire::FRAME_SESSION_CAPABILITIES);
        // Reserve room for the channel sequence number before advancing it.
        if frame.to_string().len() + 40 > super::capabilities::MAX_BYTES { return false; }
        frame["seq"] = serde_json::json!(self.seq.fetch_add(1, Ordering::Relaxed) + 1);
        let line = frame.to_string();
        self.snapshots.lock().unwrap_or_else(PoisonError::into_inner)
            .insert(super::wire::FRAME_SESSION_CAPABILITIES, line.clone());
        *held = next;
        let _ = self.frames.send(Arc::new(line));
        true
    }

    /// 상태 카드를 갈아 끼운다.
    pub fn set_status(&self, status: StatusCard) {
        *self.status.lock().unwrap_or_else(PoisonError::into_inner) = status;
    }

    /// 마지막으로 밀린 상태 카드.
    #[must_use]
    pub fn status(&self) -> StatusCard {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The context window the last status card names, in tokens — `None` while
    /// no status has reached this channel. Spares a usage frame a clone of the
    /// whole card.
    #[must_use]
    pub fn context_window(&self) -> Option<u64> {
        let window = self
            .status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .context_window;
        (window > 0).then_some(window)
    }

    /// 하이드레이션 히스토리를 갈아 끼운다.
    pub fn set_history(&self, history: Vec<HistoryEntry>) {
        *self.history.lock().unwrap_or_else(PoisonError::into_inner) = history;
    }

    /// 마지막으로 밀린 히스토리.
    #[must_use]
    pub fn history(&self) -> Vec<HistoryEntry> {
        self.history
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 프롬프트 하나를 등록하고 채널 전역 `prompt_id` 를 준다.
    ///
    /// 블록 id 를 그대로 쓰지 않는 이유: [`runtime::message_stream::BlockIdGen`]
    /// 은 턴마다 0 에서 다시 세므로 턴이 바뀌면 같은 번호가 또 나온다. `zo
    /// serve` 가 `SocketPrompterConfig::next_id` 로 서버 전역 단조 id 를 따로
    /// 두는 것과 같은 이유다.
    #[must_use]
    pub fn register_prompt(&self, kind: PromptKind) -> u64 {
        let prompt_id = self.next_prompt_id.fetch_add(1, Ordering::Relaxed);
        let (answer, _first) = watch::channel(None);
        self.prompts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(prompt_id, PromptSlot { kind, answer });
        prompt_id
    }

    /// 소켓에서 온 답을 등록부에 넣는다.
    ///
    /// # Errors
    ///
    /// [`AnswerRefusal`] — 그런 프롬프트가 없거나(이미 답을 받았거나),
    /// 답의 종류가 프롬프트의 종류와 다르다.
    pub fn answer_prompt(&self, prompt_id: u64, answer: Answer) -> Result<(), AnswerRefusal> {
        let prompts = self.prompts.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = prompts.get(&prompt_id).ok_or(AnswerRefusal::NotWaiting)?;
        if !slot.kind.accepts(&answer) {
            return Err(AnswerRefusal::WrongKind);
        }
        // 먼저 온 답이 이긴다: 이미 값이 들어 있으면 덮지 않는다.
        if slot.answer.borrow().is_some() {
            return Err(AnswerRefusal::NotWaiting);
        }
        // `send` 가 아니라 `send_replace`: `send` 는 살아 있는 receiver 가
        // 하나도 없으면 값을 **버리고** Err 로 끝난다. 답이 프런트엔드가
        // 기다리기 시작하기 전에 도착하는 것은 흔한 순서이고(창이 패인보다
        // 빠를 수 있다), 그때 답이 사라지면 두 번째 답이 이기게 된다.
        slot.answer.send_replace(Some(answer));
        Ok(())
    }

    /// 이 프롬프트에 IDE 가 답할 때까지 기다린다. 프롬프트가 은퇴하면
    /// (패인이 먼저 답했다) `None`.
    pub async fn wait_answer(&self, prompt_id: u64) -> Option<Answer> {
        let mut receiver = {
            let prompts = self.prompts.lock().unwrap_or_else(PoisonError::into_inner);
            prompts.get(&prompt_id)?.answer.subscribe()
        };
        // 등록부에서 슬롯이 빠지면 sender 가 drop 되고 `wait_for` 가 Err 로
        // 끝난다 — 그것이 "패인이 이겼다" 의 신호다.
        let answer = receiver.wait_for(Option::is_some).await.ok()?;
        answer.clone()
    }

    /// 프롬프트를 등록부에서 뺀다 — 이후의 `permission.respond` 는 거절된다.
    /// 이미 없던 id 였으면 `false`.
    pub fn retire_prompt(&self, prompt_id: u64) -> bool {
        self.take_prompt(prompt_id).is_ok()
    }

    /// Remove the slot under the same lock as `answer_prompt`. Once removed,
    /// no IDE denial can be accepted between checking it and answering locally.
    pub(crate) fn take_prompt(&self, prompt_id: u64) -> Result<Option<PermissionDecision>, AnswerRefusal> {
        let slot = self.prompts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&prompt_id)
            .ok_or(AnswerRefusal::NotWaiting)?;
        let denial = match *slot.answer.borrow() {
            Some(Answer::Permission(decision @ (PermissionDecision::Deny | PermissionDecision::DenyAlways))) => Some(decision),
            _ => None,
        };
        Ok(denial)
    }

    /// 아직 답을 못 받은 프롬프트를 **전부** 등록부에서 빼고 그 번호들을
    /// 돌려준다. 턴이 끝나는 자리에서 부른다 — 프롬프트는 제 턴보다 오래
    /// 살 수 없다. 기다리던 쪽은 sender 가 drop 되며 함께 풀린다.
    #[must_use]
    pub fn drain_prompts(&self) -> Vec<u64> {
        self.prompts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .map(|(prompt_id, _slot)| prompt_id)
            .collect()
    }

    /// A render block went out: when it says a tool call started or ended,
    /// the count of running calls follows it. A call is running from its
    /// `Running` block — its arguments complete and the runtime executing it —
    /// until its result block or an ending status; one still `Pending` has
    /// only its arguments streaming, which is the model's time, not a tool's.
    pub fn note_tool_block(&self, block: &RenderBlock) {
        let (id, starts) = match block {
            RenderBlock::ToolCall { tool_call_id, status, .. } => match status {
                ToolCallStatus::Pending => return,
                ToolCallStatus::Running => (&tool_call_id.0, true),
                ToolCallStatus::Ok | ToolCallStatus::Errored | ToolCallStatus::Cancelled => {
                    (&tool_call_id.0, false)
                }
            },
            RenderBlock::ToolResult { tool_call_id, .. } => (&tool_call_id.0, false),
            _ => return,
        };
        let mut held = self.running_calls.lock().unwrap_or_else(PoisonError::into_inner);
        if starts {
            held.insert(id.clone());
        } else {
            held.remove(id);
        }
    }

    /// How many tool calls are running now — what `session.list` reports.
    #[must_use]
    pub fn running_tools(&self) -> usize {
        self.running_calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// 지금 등록돼 있는 프롬프트 수(테스트·진단용).
    #[must_use]
    pub fn live_prompts(&self) -> usize {
        self.prompts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// 소켓에서 온 명령을 큐에 넣고 기다리는 쪽을 깨운다.
    pub fn push_command(&self, command: Command) {
        match command {
            Command::CancelTurn { turn_id: None } | Command::Steer { .. } => {
                let turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
                let bound_turn = *turn;
                self.commands
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push_back(QueuedCommand::new(command, bound_turn));
            }
            Command::CancelTurn {
                turn_id: Some(turn_id),
            } => {
                self.commands
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push_back(QueuedCommand::new(
                        Command::CancelTurn {
                            turn_id: Some(turn_id),
                        },
                        Some(turn_id),
                    ));
            }
            other => {
                self.commands
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push_back(QueuedCommand::new(other, None));
            }
        }
        self.commands_arrived.notify_waiters();
    }

    /// Atomically checks the active turn and queues a turn-scoped `CancelTurn`.
    ///
    /// Holding `turn` across the check and queue push prevents an intervening
    /// [`Self::end_turn`] from missing a late cancel and leaking it into the
    /// next turn. Returns `(cancelled, running_turn)`.
    #[must_use]
    pub fn cancel_turn(&self, asked: Option<u64>) -> (bool, Option<u64>) {
        let (cancelled, running) = {
            let turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
            let running = *turn;
            let cancelled = match (asked, running) {
                (_, None) => false,
                (None, Some(_)) => true,
                (Some(asked), Some(running)) => asked == running,
            };
            if let (true, Some(running_id)) = (cancelled, running) {
                self.commands
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push_back(QueuedCommand::new(
                        Command::CancelTurn { turn_id: asked },
                        Some(running_id),
                    ));
            }
            (cancelled, running)
        };
        if cancelled {
            self.commands_arrived.notify_waiters();
        }
        (cancelled, running)
    }

    /// Atomically checks the active turn and queues a [`Command::Steer`].
    ///
    /// Only unnamed teammate instructions can outlive a successful turn.
    /// While idle a teammate accepts them for its next turn; a root refuses.
    pub fn steer(&self, asked: Option<u64>, text: String) -> Result<Option<u64>, SteerRefusal> {
        self.queue_steer(asked, text, None)
    }

    pub(super) fn queue_steer(
        &self,
        asked: Option<u64>,
        text: String,
        receipt: Option<oneshot::Sender<()>>,
    ) -> Result<Option<u64>, SteerRefusal> {
        let accepted = {
            let turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
            let running = *turn;
            match (asked, running) {
                (_, None) if !self.accepts_idle_steer() => return Err(SteerRefusal::NoRunningTurn),
                (Some(_), None) => return Err(SteerRefusal::TurnNamedWhileIdle),
                (None, None) => {
                    self.commands
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push_back(QueuedCommand::new(Command::Steer { text }, None));
                    None
                }
                (Some(asked_id), Some(running_id)) if asked_id != running_id => {
                    return Err(SteerRefusal::WrongTurn {
                        asked: asked_id,
                        running: running_id,
                    });
                }
                (_, Some(running_id)) => {
                    let mut queued = QueuedCommand::new(Command::Steer { text }, Some(running_id));
                    queued.delivery = match receipt {
                        Some(sender) => Delivery::Named(sender),
                        None if asked.is_none() && self.accepts_idle_steer() => Delivery::TeammateHandoff,
                        None => Delivery::Ordinary,
                    };
                    self.commands
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push_back(queued);
                    Some(running_id)
                }
            }
        };
        self.commands_arrived.notify_waiters();
        Ok(accepted)
    }

    /// Atomically checks an optional `turn_id` against the active turn and
    /// queues a window notice (`bound_turn: None`, so it survives turn end to
    /// open the next turn if not consumed during the running turn).
    pub fn queue_notice_for_turn(
        &self,
        asked: Option<u64>,
        text: String,
    ) -> Result<(Option<u64>, usize), SteerRefusal> {
        let (running, replaced) = {
            let turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
            let running = *turn;
            match (asked, running) {
                (Some(_), None) => return Err(SteerRefusal::TurnNamedWhileIdle),
                (Some(asked_id), Some(running_id)) if asked_id != running_id => {
                    return Err(SteerRefusal::WrongTurn {
                        asked: asked_id,
                        running: running_id,
                    });
                }
                _ => {}
            }
            let replaced = self
                .commands
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .replace_notice(text);
            (running, replaced)
        };
        self.commands_arrived.notify_waiters();
        Ok((running, replaced))
    }

    /// Only a frontend that handles the controls may advertise them.
    pub fn enable_conversation_controls(&self) {
        self.conversation_controls.store(true, Ordering::SeqCst);
    }

    /// A session transition has no model turn but still owns the conversation.
    pub fn set_conversation_busy(&self, busy: bool) {
        self.conversation_busy.store(busy, Ordering::SeqCst);
    }

    /// Queue once and return a ticket. Results are read without resubmission.
    pub fn queue_conversation_action(
        &self,
        action: zerocode_core::conversation_control::Action,
        expected_session: String,
    ) -> Result<u64, &'static str> {
        if !self.conversation_controls.load(Ordering::SeqCst) {
            return Err("conversation-controls-unavailable");
        }
        if self.conversation_busy.load(Ordering::SeqCst) || self.turn().is_some() || self.live_prompts() > 0 || self.running_tools() > 0 {
            return Err("conversation-busy");
        }
        let mut replies = self.conversation_replies.lock().unwrap_or_else(PoisonError::into_inner);
        if replies.values().filter(|result| result.is_none()).count() >= 8 {
            return Err("conversation-controls-busy");
        }
        while replies.len() >= 32 {
            let Some(key) = replies.iter().find_map(|(&key, value)| value.is_some().then_some(key)) else { break; };
            replies.remove(&key);
        }
        let ticket = self.next_conversation_action.fetch_add(1, Ordering::SeqCst);
        replies.insert(ticket, None);
        drop(replies);
        self.push_command(Command::ConversationAction { ticket, expected_session, action });
        Ok(ticket)
    }

    /// Complete only a known pending ticket; a duplicate delivery cannot replace its result.
    pub fn finish_conversation_action(&self, ticket: u64, result: Result<serde_json::Value, String>) {
        let mut replies = self.conversation_replies.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(slot @ None) = replies.get_mut(&ticket) {
            *slot = Some(match result {
                Ok(value) => serde_json::json!({"ok":true,"value":value}),
                Err(error) => serde_json::json!({"ok":false,"error":error}),
            });
        }
    }

    /// A missing ticket is distinct from a still-pending result.
    pub fn conversation_action_result(&self, ticket: u64) -> Option<Option<serde_json::Value>> {
        self.conversation_replies.lock().unwrap_or_else(PoisonError::into_inner).get(&ticket).cloned()
    }

    /// Queue a window notice in place of any not yet taken, and say how many
    /// it replaced (t-75726): notices that arrive before a turn takes one are
    /// one turn, carrying the latest words.
    pub fn queue_notice(&self, text: String) -> usize {
        let replaced = self
            .commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace_notice(text);
        self.commands_arrived.notify_waiters();
        replaced
    }

    /// Put back a notice a frontend took and could not use (t-75726), unless
    /// a later one is already waiting: the later words win, as in
    /// [`Self::queue_notice`].
    pub fn restore_notice(&self, text: String) {
        let inserted = self
            .commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .restore_notice(text);
        if inserted {
            self.commands_arrived.notify_waiters();
        }
    }

    /// 큐를 비우고 가져간다.
    #[must_use]
    pub fn take_commands(&self) -> Vec<Command> {
        let turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        let current_turn = *turn;
        self.commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_live(current_turn)
    }

    fn pop_command(&self, accept_named: bool) -> Option<SelectedCommand> {
        let turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        let current_turn = *turn;
        self.commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_live(current_turn, accept_named)
    }

    fn pop_stop_command(&self) -> Option<Command> {
        let turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        let current_turn = *turn;
        self.commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_live_stop(current_turn)
    }

    /// 명령 하나가 올 때까지 기다린다.
    pub async fn wait_command(&self) -> Command {
        self.wait_command_for_turn(true).await
    }

    pub(crate) async fn wait_command_for_turn(&self, accept_named: bool) -> Command {
        loop {
            if let Some(command) = self.wait_selection(accept_named).await.receive() {
                return command;
            }
        }
    }

    pub(crate) async fn wait_selection(&self, accept_named: bool) -> SelectedCommand {
        loop {
            // 기다림을 **먼저** 등록한다 — 확인과 대기 사이에 들어온 명령이
            // 알림을 놓치는 창을 없앤다.
            let mut arrived = std::pin::pin!(self.commands_arrived.notified());
            arrived.as_mut().enable();
            if let Some(command) = self.pop_command(accept_named) {
                return command;
            }
            arrived.await;
        }
    }

    /// 큐에서 첫 턴 중지 명령(`CancelTurn` 또는 release 가 아닌 `Close`)만
    /// 선별해 기다린다. 앞에 놓인 일반 명령은 상대 순서를 유지한 채 큐에
    /// 남긴다.
    pub async fn wait_stop_command(&self) -> Command {
        loop {
            let mut arrived = std::pin::pin!(self.commands_arrived.notified());
            arrived.as_mut().enable();
            if let Some(command) = self.pop_stop_command() {
                return command;
            }
            arrived.await;
        }
    }

    /// 새 턴 번호를 발급하고 도는 턴으로 기록한다.
    #[must_use]
    pub fn begin_turn(&self) -> u64 {
        let turn_id = self.next_turn_id.fetch_add(1, Ordering::Relaxed);
        let mut turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        *turn = Some(turn_id);
        self.commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|queued| !queued.is_stale(Some(turn_id)));
        turn_id
    }

    /// 도는 턴을 지운다. 결과가 끝내 안 온 도구 호출도 함께 지운다 — 남겨 두면
    /// 다음 턴까지 「일하는 중」으로 서서 멈춘 판이 영영 안 끊긴다(t-12076).
    /// 이 턴에 묶인 `CancelTurn` 과 `Steer` 도 같은 잠금 안에서 거둔다.
    pub fn end_turn(&self) {
        self.finish_turn(false);
    }

    pub(crate) fn finish_turn(&self, completed: bool) {
        {
            let mut turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
            let mut commands = self.commands.lock().unwrap_or_else(PoisonError::into_inner);
            let handoff = completed && self.accepts_idle_steer()
                && (commands.stop_count == 0 || !commands.items.iter().any(|queued| {
                    queued.command.is_turn_stop() && !queued.is_stale(*turn)
                }));
            let ended = turn.take();
            commands.retain(|queued| {
                if handoff && queued.bound_turn == ended && matches!(queued.delivery, Delivery::TeammateHandoff) {
                    queued.bound_turn = None;
                }
                !queued.is_stale(None)
            });
        }
        self.running_calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// 지금 도는 턴 번호.
    #[must_use]
    pub fn turn(&self) -> Option<u64> {
        *self.turn.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn d13_channel_selected_steer_stays_bound_to_its_turn_and_caller() {
        use super::{ChannelState, SelectedCommand};
        use tokio::sync::oneshot::{self, error::TryRecvError};

        let state = ChannelState::new("test".into());
        let first = state.begin_turn();
        let (tx, mut rx) = oneshot::channel();
        state.queue_steer(Some(first), "old".into(), Some(tx)).unwrap();
        let SelectedCommand::Named(old) = state.wait_selection(true).await else {
            panic!("expected a named steer");
        };
        assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
        state.end_turn();
        let second = state.begin_turn();
        assert_ne!(first, second);
        old.deliver(&state, |_| panic!("steer escaped its turn"));
        assert_eq!(rx.try_recv(), Err(TryRecvError::Closed));

        let (tx, rx) = oneshot::channel();
        state.queue_steer(Some(second), "abandoned".into(), Some(tx)).unwrap();
        let SelectedCommand::Named(abandoned) = state.wait_selection(true).await else {
            panic!("expected a named steer");
        };
        drop(rx);
        abandoned.deliver(&state, |_| panic!("caller already left"));
        assert!(state.take_commands().is_empty());
    }

    #[test]
    fn d6_channel_disconnected_named_steer_skips_only_its_own_command() {
        use super::{ChannelState, Command};
        for batch in [false, true] {
            let state = ChannelState::new("test".into());
            let turn = state.begin_turn();
            let (tx, rx) = tokio::sync::oneshot::channel();
            state.queue_steer(Some(turn), "abandoned".into(), Some(tx)).unwrap();
            drop(rx);
            let (live_tx, mut live_rx) = tokio::sync::oneshot::channel();
            state.queue_steer(Some(turn), "live".into(), Some(live_tx)).unwrap();
            let expected = Command::Steer { text: "live".into() };
            if batch {
                assert_eq!(state.take_commands(), [expected]);
            } else {
                assert_eq!(state.pop_command(true).and_then(super::SelectedCommand::receive), Some(expected));
            }
            assert_eq!(live_rx.try_recv(), Ok(()));
            assert!(state.take_commands().is_empty());
        }
    }

    #[test]
    fn conversation_controls_are_bounded_and_a_receipt_is_not_a_second_execution() {
        use zerocode_core::conversation_control::Action;
        let state = super::ChannelState::new("control-test".into());
        let action = Action::Preview { message_index: 0 };
        assert!(state.queue_conversation_action(action.clone(), "control-test".into()).is_err());
        state.enable_conversation_controls();
        let _ = state.begin_turn();
        assert!(state.queue_conversation_action(action.clone(), "control-test".into()).is_err());
        state.end_turn();
        let ticket = state.queue_conversation_action(action.clone(), "control-test".into()).unwrap();
        assert_eq!(state.take_commands().len(), 1);
        assert_eq!(state.conversation_action_result(ticket), Some(None));
        state.finish_conversation_action(ticket, Ok(serde_json::json!({"done":true})));
        state.finish_conversation_action(ticket, Err("duplicate".into()));
        assert_eq!(state.conversation_action_result(ticket).unwrap().unwrap()["ok"], true);
        assert!(state.take_commands().is_empty());
        for _ in 0..8 { state.queue_conversation_action(action.clone(), "control-test".into()).unwrap(); }
        assert!(state.queue_conversation_action(action, "control-test".into()).is_err());
    }
    use super::*;
    use std::future::Future;
    use std::sync::atomic::AtomicUsize;
    use std::task::{Context, Poll, Wake, Waker};
    use runtime::message_stream::{BlockId, ToolCallId, ToolPreview, ToolResultBody};

    struct WakeCounter(AtomicUsize);

    impl WakeCounter {
        fn new() -> Arc<Self> {
            Arc::new(Self(AtomicUsize::new(0)))
        }

        fn count(&self) -> usize {
            self.0.load(Ordering::SeqCst)
        }
    }

    impl Wake for WakeCounter {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }

        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn call(id: &str, status: ToolCallStatus) -> RenderBlock {
        RenderBlock::ToolCall {
            id: BlockId(1),
            tool_call_id: ToolCallId(id.to_string()),
            name: "bash".to_string(),
            summary: "cargo build".to_string(),
            preview: ToolPreview::Bash { command: "cargo build".to_string(), description: None },
            input_print: None,
            status,
        }
    }

    fn result(id: &str) -> RenderBlock {
        RenderBlock::ToolResult {
            id: BlockId(2),
            tool_call_id: ToolCallId(id.to_string()),
            is_error: false,
            body: ToolResultBody::Text { content: "Finished".to_string(), truncated: false },
        }
    }

    /// A tool call is counted from its start block to its result or an ending
    /// status, once however often it is announced, and the turn's end clears
    /// what never returned (t-12076).
    #[test]
    fn running_tool_calls_are_counted_from_the_start_block_to_the_end() {
        let state = ChannelState::new("endpoint".into());
        state.note_tool_block(&call("a", ToolCallStatus::Pending));
        assert_eq!(state.running_tools(), 0, "arguments still streaming is not a running call");
        state.note_tool_block(&call("a", ToolCallStatus::Running));
        state.note_tool_block(&call("b", ToolCallStatus::Running));
        state.note_tool_block(&call("b", ToolCallStatus::Running));
        assert_eq!(state.running_tools(), 2);
        state.note_tool_block(&result("a"));
        assert_eq!(state.running_tools(), 1);
        state.note_tool_block(&call("b", ToolCallStatus::Errored));
        assert_eq!(state.running_tools(), 0);
        state.note_tool_block(&call("c", ToolCallStatus::Running));
        state.end_turn();
        assert_eq!(state.running_tools(), 0, "a turn that ends takes its unreturned calls with it");
    }

    #[test]
    fn capability_revisions_dedupe_and_hydrate_after_the_legacy_trio() {
        let state = ChannelState::new("endpoint".into());
        state.set_history(vec![HistoryEntry { role:"user".into(), text:"hello".into() }]);
        for kind in super::SNAPSHOT_KINDS.iter().take(3) {
            state.publish_snapshot(kind, &serde_json::json!({"type":kind}));
        }
        let mut stream = state.subscribe();
        assert!(state.update_capabilities(|s| s.identity["session_id"] = serde_json::json!("active")));
        let first = state.capabilities();
        let frame: serde_json::Value = serde_json::from_str(&stream.try_recv().unwrap()).unwrap();
        assert_eq!(frame["revision"], 1);
        assert_eq!(frame["seq"], 4);
        assert!(!state.update_capabilities(|s| s.identity["session_id"] = serde_json::json!("active")));
        assert!(stream.try_recv().is_err());
        assert_eq!(state.next_seq(),4);
        let history = state.hydration_history();
        assert_eq!(history[0]["text"], "hello");
        assert_eq!(history[4],frame);
        assert_eq!(history[1]["type"],"session_status");
        assert_eq!(history[2]["type"],"turn");
        assert_eq!(history[3]["type"],"subagents");
        assert!(state.update_capabilities(|s| s.identity["session_id"] = serde_json::json!("resumed")));
        assert_eq!(state.capabilities().revision,2);
        assert_eq!(state.capabilities().process,first.process);
        assert_eq!(state.capabilities().identity["channel_session_id"],"endpoint");
        let replacement = ChannelState::new("endpoint".into()).capabilities();
        assert_ne!(replacement.process["instance_id"],first.process["instance_id"]);
        assert_eq!(replacement.revision,0);
    }

    #[test]
    fn oversized_capabilities_never_replace_the_last_good_snapshot() {
        let state = ChannelState::new("s".into());
        let before = state.capabilities();
        assert!(!state.update_capabilities(|s| s.launch = serde_json::json!({"large":"x".repeat(32*1024)})));
        assert_eq!(state.capabilities(), before);
        assert_eq!(state.next_seq(),0);
    }

    #[test]
    fn prompt_ids_do_not_repeat_across_turns() {
        let state = ChannelState::new("s".to_string());
        let first = state.register_prompt(PromptKind::Permission);
        let second = state.register_prompt(PromptKind::Permission);
        assert_ne!(first, second, "블록 id 와 달리 채널 id 는 전역 단조여야 한다");
    }

    #[test]
    fn an_answer_of_the_wrong_kind_is_invalid_params() {
        let state = ChannelState::new("s".to_string());
        let prompt = state.register_prompt(PromptKind::Permission);
        assert_eq!(
            state.answer_prompt(prompt, Answer::Question(vec!["a".to_string()])),
            Err(AnswerRefusal::WrongKind)
        );
        assert!(state
            .answer_prompt(prompt, Answer::Permission(PermissionDecision::AllowOnce))
            .is_ok());
    }

    #[test]
    fn a_retired_prompt_refuses_a_late_answer() {
        let state = ChannelState::new("s".to_string());
        let prompt = state.register_prompt(PromptKind::Permission);
        assert!(state.retire_prompt(prompt));
        assert_eq!(
            state.answer_prompt(prompt, Answer::Permission(PermissionDecision::Deny)),
            Err(AnswerRefusal::NotWaiting)
        );
        assert!(!state.retire_prompt(prompt));
    }

    #[test]
    fn only_the_first_answer_lands() {
        let state = ChannelState::new("s".to_string());
        let prompt = state.register_prompt(PromptKind::Permission);
        assert!(state
            .answer_prompt(prompt, Answer::Permission(PermissionDecision::AllowOnce))
            .is_ok());
        assert_eq!(
            state.answer_prompt(prompt, Answer::Permission(PermissionDecision::Deny)),
            Err(AnswerRefusal::NotWaiting)
        );
    }

    #[tokio::test]
    async fn waiting_on_a_retired_prompt_ends_instead_of_hanging() {
        let state = Arc::new(ChannelState::new("s".to_string()));
        let prompt = state.register_prompt(PromptKind::Permission);
        let waiter = tokio::spawn({
            let state = Arc::clone(&state);
            async move { state.wait_answer(prompt).await }
        });
        // 패인이 먼저 답했다 — 등록부에서 빼면 기다리던 쪽이 풀린다.
        assert!(state.retire_prompt(prompt));
        assert_eq!(waiter.await.expect("join"), None);
    }

    /// The replay history keeps its `{role,text}` shape and the three snapshot
    /// kinds follow it as frame-shaped objects, latest of each, in the order
    /// the window hydrates them.
    #[test]
    fn subscribe_history_is_replay_then_the_latest_snapshot_of_each_kind() {
        let state = ChannelState::new("s".to_string());
        state.set_history(vec![HistoryEntry {
            role: "user".to_string(),
            text: "first question".to_string(),
        }]);
        state.publish_snapshot(
            super::super::wire::FRAME_TURN,
            &serde_json::json!({"type": "turn", "turn_id": 1, "phase": "start"}),
        );
        state.publish_subagents_snapshot(&serde_json::json!({
            "type": "subagents", "registry": "s", "generation": 3, "running": [{"id": "a1"}]
        }));
        state.publish_subagents_snapshot(&serde_json::json!({
            "type": "subagents", "registry": "s", "generation": 4, "running": []
        }));
        state.publish_snapshot(
            super::super::wire::FRAME_SESSION_STATUS,
            &serde_json::json!({"type": "session_status", "session": "s", "model": "m"}),
        );

        let history = state.hydration_history();
        assert_eq!(history[0]["role"], "user");
        assert_eq!(history[0]["text"], "first question");
        let kinds: Vec<&str> = history[1..]
            .iter()
            .map(|frame| frame["type"].as_str().expect("type"))
            .collect();
        assert_eq!(kinds, ["session_status", "turn", "subagents"]);
        let roster = &history[3];
        assert_eq!(roster["generation"], 4, "the LATEST subagents frame, not the first");
        assert_eq!(roster["running"], serde_json::json!([]));
        // turn (1), subagents (2), subagents (3), session_status (4).
        assert_eq!(roster["seq"], 3, "seq is the channel's frame position");
        assert_eq!(state.next_seq(), 4);
        assert_eq!(state.history().len(), 1, "session.list still counts messages only");
    }

    /// Nothing published, nothing appended: an idle channel's history is the
    /// replay alone.
    #[test]
    fn an_idle_channel_appends_no_snapshot() {
        let state = ChannelState::new("s".to_string());
        assert!(state.hydration_history().is_empty());
        assert!(state.snapshot(super::super::wire::FRAME_SUBAGENTS).is_none());
    }

    #[tokio::test]
    async fn a_command_pushed_before_the_wait_is_not_missed() {
        let state = Arc::new(ChannelState::new("s".to_string()));
        state.push_command(Command::CancelTurn { turn_id: None });
        assert_eq!(
            state.wait_command().await,
            Command::CancelTurn { turn_id: None }
        );
    }

    #[tokio::test]
    async fn wait_stop_command_selects_first_real_stop_preserves_order_and_wakes_on_push() {
        let state = Arc::new(ChannelState::new("s".to_string()));
        state.push_command(Command::Steer { text: "a".to_string() });
        state.push_command(Command::Close { reason: "delivered".to_string() });
        state.push_command(Command::Close { reason: "lane_done".to_string() });
        state.push_command(Command::CancelTurn { turn_id: None });
        state.push_command(Command::Steer { text: "b".to_string() });
        state.push_command(Command::Close { reason: "closed_by_parent".to_string() });

        let unpolled = tokio::select! {
            biased;
            () = std::future::ready(()) => true,
            _ = state.wait_stop_command() => false,
        };
        assert!(unpolled, "unpolled branch must not consume a queued stop");
        assert_eq!(state.wait_stop_command().await, Command::CancelTurn { turn_id: None });
        assert_eq!(
            state.wait_stop_command().await,
            Command::Close { reason: "closed_by_parent".to_string() }
        );
        assert_eq!(
            state.take_commands(),
            vec![
                Command::Steer { text: "a".to_string() },
                Command::Close { reason: "delivered".to_string() },
                Command::Close { reason: "lane_done".to_string() },
                Command::Steer { text: "b".to_string() },
            ]
        );

        state.push_command(Command::Steer { text: "only".to_string() });
        let wakes = WakeCounter::new();
        let task_waker = Waker::from(Arc::clone(&wakes));
        let mut cx = Context::from_waker(&task_waker);
        {
            let mut wait = std::pin::pin!(state.wait_stop_command());
            assert_eq!(wait.as_mut().poll(&mut cx), Poll::Pending);
            assert_eq!(wakes.count(), 0);
            state.push_command(Command::Steer { text: "still-not-stop".to_string() });
            assert_eq!(wait.as_mut().poll(&mut cx), Poll::Pending);
            let before_stop = wakes.count();
            state.push_command(Command::Close { reason: "parent_lost".to_string() });
            assert!(
                wakes.count() > before_stop,
                "pushing a real stop must wake the registered wait_stop_command waiter"
            );
            assert_eq!(
                wait.as_mut().poll(&mut cx),
                Poll::Ready(Command::Close { reason: "parent_lost".to_string() })
            );
        }
        assert_eq!(
            state.take_commands(),
            vec![
                Command::Steer { text: "only".to_string() },
                Command::Steer { text: "still-not-stop".to_string() },
            ]
        );
    }

    #[test]
    fn d6_channel_queue_stop_tracking_across_push_pop_replace_and_take() {
        let state = ChannelState::new("s".to_string());
        for i in 0..32 {
            state.push_command(Command::OpenRun {
                id: format!("run-{i}"),
            });
        }
        state.push_command(Command::Close {
            reason: "delivered".to_string(),
        });
        assert_eq!(state.queue_notice("notice-1".to_string()), 0);
        assert_eq!(state.queue_notice("notice-2".to_string()), 1);
        state.restore_notice("older-notice".to_string());

        let wakes = WakeCounter::new();
        let task_waker = Waker::from(Arc::clone(&wakes));
        let mut cx = Context::from_waker(&task_waker);
        {
            let mut wait_stop = std::pin::pin!(state.wait_stop_command());
            assert_eq!(wait_stop.as_mut().poll(&mut cx), Poll::Pending);
            assert_eq!(wakes.count(), 0);
            for i in 0..32 {
                let mut wait_cmd = std::pin::pin!(state.wait_command());
                assert_eq!(
                    wait_cmd.as_mut().poll(&mut cx),
                    Poll::Ready(Command::OpenRun {
                        id: format!("run-{i}"),
                    })
                );
            }
            assert_eq!(wait_stop.as_mut().poll(&mut cx), Poll::Pending);
            let before_stop = wakes.count();
            state.push_command(Command::Close {
                reason: "closed_by_parent".to_string(),
            });
            assert!(wakes.count() > before_stop);
            assert_eq!(
                wait_stop.as_mut().poll(&mut cx),
                Poll::Ready(Command::Close {
                    reason: "closed_by_parent".to_string(),
                })
            );
        }
        assert_eq!(
            state.take_commands(),
            vec![
                Command::Close {
                    reason: "delivered".to_string(),
                },
                Command::Notice {
                    text: "notice-2".to_string(),
                },
            ]
        );

        state.push_command(Command::Close {
            reason: "parent_lost".to_string(),
        });
        assert_eq!(
            state.take_commands(),
            vec![Command::Close {
                reason: "parent_lost".to_string(),
            }]
        );
        let mut wait_stop = std::pin::pin!(state.wait_stop_command());
        assert_eq!(wait_stop.as_mut().poll(&mut cx), Poll::Pending);
    }

    #[test]
    fn d6_channel_queue_retain_on_turn_boundaries_drops_running_steer_and_stops() {
        let state = ChannelState::new("s".to_string());
        let wakes = WakeCounter::new();
        let task_waker = Waker::from(Arc::clone(&wakes));
        let mut cx = Context::from_waker(&task_waker);

        let first_turn = state.begin_turn();
        state.push_command(Command::Steer {
            text: "turn-steer".to_string(),
        });
        state.push_command(Command::CancelTurn { turn_id: None });
        state.restore_notice("surviving-notice".to_string());
        state.push_command(Command::Close {
            reason: "lane_done".to_string(),
        });
        state.end_turn();

        {
            let mut wait_stop = std::pin::pin!(state.wait_stop_command());
            assert_eq!(wait_stop.as_mut().poll(&mut cx), Poll::Pending);
        }
        assert_eq!(
            state.take_commands(),
            vec![
                Command::Notice {
                    text: "surviving-notice".to_string(),
                },
                Command::Close {
                    reason: "lane_done".to_string(),
                },
            ]
        );

        state.push_command(Command::CancelTurn {
            turn_id: Some(first_turn),
        });
        let _next_turn = state.begin_turn();
        let mut wait_stop = std::pin::pin!(state.wait_stop_command());
        assert_eq!(wait_stop.as_mut().poll(&mut cx), Poll::Pending);
        let before = wakes.count();
        state.push_command(Command::CancelTurn { turn_id: None });
        assert!(wakes.count() > before);
        assert_eq!(
            wait_stop.as_mut().poll(&mut cx),
            Poll::Ready(Command::CancelTurn { turn_id: None })
        );
    }

    /// A notice put back after a compaction opens the next turn, unless a
    /// later one came meanwhile: the later words win (t-75726).
    #[test]
    fn a_restored_notice_gives_way_to_a_later_one() {
        let state = ChannelState::new("s".to_string());
        state.restore_notice("held".to_string());
        assert_eq!(state.take_commands(), vec![Command::Notice { text: "held".to_string() }]);

        assert_eq!(state.queue_notice("later".to_string()), 0);
        state.restore_notice("held".to_string());
        assert_eq!(state.take_commands(), vec![Command::Notice { text: "later".to_string() }]);
    }

    #[test]
    fn set_active_session_id_matches_both_launch_and_current_session() {
        let state = ChannelState::new("launch-id".to_string());
        assert!(state.matches_session("launch-id"));
        assert_eq!(state.active_session_id(), "launch-id");

        state.set_active_session_id("resumed-id");
        assert_eq!(state.active_session_id(), "resumed-id");
        assert!(state.matches_session("resumed-id"));
        assert!(state.matches_session("launch-id"));
        assert!(!state.matches_session("other-id"));
    }
}
