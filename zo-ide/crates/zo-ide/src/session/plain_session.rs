//! 얇은 세션 — `LiveCli`(5.7k줄) 대신 엔진 경계 위에 새로 쓴 20%.
//!
//! 가진 것: 런타임 빌드(MCP·LSP·플러그인 포함), 스트리밍 턴 구동, 턴별 영속,
//! `--resume`, 모델/권한/effort 세터, 압축, 한 줄 상태. 없는 것: 164개 슬래시
//! 핸들러, goal/loop 컨트롤러, undo 스냅샷, 원격 승인, 자동화 게이트 —
//! zerocode-IDE 가 담당하거나 이 제품에서 뺀 기능들이다.
//!
//! 턴 구동 순서는 zo-cli `LiveCli::run_turn_streaming_to_channel_with_prompter`
//! (serve 가 쓰던 장수 런타임 경로)를 그대로 따른다 — 그 경로가 이미 프로덕션
//! 에서 검증된 배선이기 때문이다.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use core_types::Session;
use runtime::message_stream::{AgentResultStatus, RenderBlock};
use runtime::{ConversationRuntime, HookAbortSignal, HookEvent, PermissionMode};

use super::agent_completion_pump::{
    register_for_surface, AgentCompletionPump,
};
use super::mcp_runtime::discover_pending_mcp_tools_in_background;
use super::model_setup::{ModelSetup, SelectionScope};
use super::stream::{drive_render_stream, TurnAborted};
use super::task_continuity::{SendWords, TaskContinuity, TurnEnd, TurnOrigin};
use super::{BuiltRuntime, SessionHandle, TurnHarness};
use crate::cli_args::{AllowedToolSet, DisallowedToolSet};
use crate::effort::Effort;
use crate::autonomy::crons::CronTurn;
use crate::autonomy::loops::{LoopTurn, LoopTurnKind};
use crate::autonomy::runner::TurnReceipt;
use crate::autonomy::scheduler::now_unix_ms;
use crate::autonomy::Autonomy;
use crate::goal::{GoalCommandResult, GoalPhase, GoalTurn, GoalTurnReport};
use crate::runtime_support::{
    build_runtime_with_thinking,
    install_cli_runtime_overrides, CliRuntimeOverrides,
};
use crate::session_registry::{
    create_managed_session_handle_at, resolve_session_reference,
};

/// 시작 effort — zo-cli 와 동일(`High`).
pub const DEFAULT_EFFORT: Effort = Effort::High;

pub use core_types::tool_names::SPAWN_FAMILY_TOOLS;

#[must_use]
pub fn is_spawn_family_tool(name: &str) -> bool {
    SPAWN_FAMILY_TOOLS.contains(&name)
}

const PERSISTENT_GOAL_REMINDER_PREFIX: &str = "[zo:persistent-goal]";

/// `PlainSession::open` 입력.
pub struct OpenOptions {
    /// Accepted root --model selection; a teammate cannot create this authority.
    pub person_model_pin: Option<String>,
    pub cwd: PathBuf,
    pub model: String,
    pub permission_mode: PermissionMode,
    /// The mode the person named with `--permission-mode` on the command
    /// line, if they named one. A repository's command file reads it as the
    /// person's word for the folder ([`crate::slash::ModeOrigin`]).
    pub named_permission_mode: Option<PermissionMode>,
    pub allowed_tools: Option<AllowedToolSet>,
    /// `true` 면 [`SPAWN_FAMILY_TOOLS`] 를 `--disallowedTools` 로 설치한다.
    pub disable_spawn_family: bool,
    /// 세션 id · `latest` · 트랜스크립트 경로. `None` = 새 세션.
    pub resume: Option<String>,
    pub mcp_config: Option<PathBuf>,
    pub effort: Option<Effort>,
    /// Nobody is at the keyboard: a pipe, a redirect, `--plain`.
    ///
    /// Picks the turn-discipline the system prompt carries. The interactive
    /// contract tells the model to stop and ask when it needs a decision; the
    /// autonomous one tells it the opposite, because there is no one to answer
    /// and a question is just a stalled run. `PromptMode::Autonomous` existed
    /// and NOTHING ever selected it — every zo run, piped or not, was told a
    /// human was watching.
    ///
    /// Decided at session creation and then frozen: the prompt is persisted
    /// beside the transcript and replayed verbatim on resume, because a byte
    /// that moves there invalidates the whole provider cache prefix.
    pub headless: bool,
    /// An exact launch contract accepted `model`/`effort` as spelled: the
    /// explicit model wins over the saved preference even when it spells the
    /// default, and nothing below re-chooses it (`crate::launch_contract`).
    /// Off for every legacy launch, whose preference fallback is unchanged.
    pub exact_selection: bool,
    /// A teammate's carried harness (t-2513 §2.1): the role prompt and rules
    /// its parent resolved, run as written instead of this process's own root
    /// prompt. `None` for every session a person opens.
    pub teammate_harness: Option<TeammateHarness>,
    /// The parent session's registry to open INSTEAD of one rooted here
    /// (t-2513 §2.5): stamps, reaping and lookups then land in the parent's
    /// root, as an inline child's do. `None` for a root session.
    pub parent_registry: Option<ParentRegistry>,
    /// The parent session's MCP tools and the channel that answers them
    /// (t-2513 §2.1): advertised as this session's runtime tools, dispatched
    /// over the parent's channel. `None` for a root session.
    pub remote_mcp: Option<runtime::subagent_panes::McpRoute>,
}

/// The half of a carried harness the session itself applies — the executor
/// takes the tool list through `allowed_tools`, the mode through
/// `permission_mode`; these two have no other door.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeammateHarness {
    /// The role's system prompt, section by section, in place of the root
    /// prompt this process would build.
    pub system_prompt: Vec<String>,
    /// The carried local inspection shell policy.
    pub inspection_shell: bool,
    /// A custom agent's allow/deny/ask rules, added to the permission policy.
    pub permission_rules: Option<runtime::RuntimePermissionRuleConfig>,
}

/// Which registry a teammate opens: its parent's, found through the record
/// the brief named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentRegistry {
    pub session_id: String,
    pub locator: PathBuf,
    pub agent_id: Option<String>,
    pub subagent_type: Option<String>,
}

/// 한 줄 상태(`/status`·IDE status 프레임 재료).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusSnapshot {
    pub model: String,
    pub permission_mode: &'static str,
    pub effort: Option<&'static str>,
    pub session_id: String,
    pub context_tokens: usize,
    pub goal: String,
    pub autonomous: String,
    pub loops: String,
    pub autonomy: crate::autonomy::AutonomyStatus,
}

/// What `/rewind turn` did to the conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewindTurn {
    /// A turn left; this many messages went.
    Removed(usize),
    /// The conversation holds no messages.
    Empty,
    /// The newest record is a System record that is not a reminder.
    Blocked,
    /// The walk had something to remove but the save lost to a newer writer
    /// and was rolled back.
    NotSaved,
}

pub struct PlainSession {
    // Drop before the runtime's shutdown and keep across model rebuilds.
    _held_bash_output: runtime::task_registry::HeldBashOutputGuard,
    pub(crate) invocation: crate::automation::Invocation,
    selection_origins: (&'static str, &'static str),
    pub(crate) selection_scope: SelectionScope,
    model_selection: super::plan_execution::ModelSelection,
    pub cwd: PathBuf,
    pub model: String,
    pub permission_mode: PermissionMode,
    /// [`OpenOptions::named_permission_mode`], kept for the sessions a TUI
    /// opens from this one.
    pub named_permission_mode: Option<PermissionMode>,
    allowed_tools: Option<AllowedToolSet>,
    /// [`OpenOptions::allowed_tools`] as the launch named it, for the sessions
    /// a TUI opens from this one ([`Self::launch_flags`]) — not the list this
    /// one resolved (`allowed_tools`), which a reopen nobody attends takes
    /// from beside its stored prompt.
    launch_allowed_tools: Option<AllowedToolSet>,
    system_prompt: Vec<String>,
    pub(crate) runtime: BuiltRuntime,
    tasks: Arc<runtime::task_registry::TaskRegistry>,
    pub handle: SessionHandle,
    /// WHERE this session's helper manifests live (t-2511): the store root
    /// fixed from the cwd the session was born in, the legacy mirrors adopted
    /// for it, and its roster generation. Shared with the tool context, every
    /// child job, the roster watcher and the events relay — the one handle
    /// they all take, so no reader re-derives a store from the process cwd.
    registry: Arc<tools::AgentRegistry>,
    effort: Option<Effort>,
    mcp_config: Option<PathBuf>,
    /// A teammate's road to its parent's MCP runtime, kept for the rebuilds a
    /// model or account change makes (t-2513 §2.1).
    remote_mcp: Option<runtime::subagent_panes::McpRoute>,
    /// 런치 플래그 그대로 — TUI 가 세션을 갈아 끼울 때(`/resume`) 다시 쓴다.
    disable_spawn_family: bool,
    resumed: bool,
    /// 트랜스크립트 옆 sidecar에 사는 host 진행 원장. 대화 압축과 수명이
    /// 분리돼 있고 `/resume`은 같은 session path로 이것까지 되찾는다.
    autonomy: Autonomy,
    /// 도는 도구를 끊는 신호. 호스트가 쥐고 있고 **매 턴** 런타임에 다시
    /// 심는다 — 런타임을 다시 세우면(모델·권한 전환) 심어둔 것이 함께
    /// 사라져서, 한 번만 심으면 Esc 가 조용히 다시 죽는다.
    tool_cancel: runtime::ToolCancelSignal,
    /// Registered while the session is built (outside Tokio), then moved into
    /// the interactive frontend's one consumer task once the runtime exists.
    /// Headless sessions keep this `None`, and therefore keep Agent blocking.
    agent_completion_receiver:
        Option<tokio::sync::mpsc::UnboundedReceiver<tools::AgentCompletion>>,
    /// Nobody at the keyboard — the launch's `headless` flag. Read on the way
    /// into every turn to decide who stops a turn that does not stop itself
    /// ([`runtime::Attendance`]): a headless run keeps the clock and token
    /// caps, a person's turn has none unless the env names one.
    headless: bool,
    /// What the scheduler did between turns — a wakeup adopted, a cron
    /// budget refused — for the frontend to print the next time it asks.
    /// The dispatch calls return the turn; this carries the words.
    autonomy_notices: Vec<String>,
    /// The turn's route facts for the interactive front (t-5872): what the
    /// routing judgment and the step governor decided, as they decide it.
    route_fact: super::route_fact::RouteFactSender,
    /// Concrete resolved effort sent on the active wire request for footer display.
    active_effort: tokio::sync::watch::Sender<Option<api::EffortLevel>>,
    /// What this process saw of the person's work, told to the turns the
    /// person did not ask for — the window's mail line — and to their
    /// questions between turns (t-72017).
    continuity: TaskContinuity,
    /// Whether the person's interrupt of the running turn sends the words
    /// they typed while it ran. Each turn's scaffold takes it lowered.
    send_words: SendWords,
    pending_scheduled_workflow: Option<serde_json::Value>,
    last_scheduled_workflow_status: Option<String>,
}

/// `PlainSession::open` 에 들어간 런치 플래그의 되읽기 — `/resume` 으로 세션을
/// 교체할 때 argv 를 다시 파싱하지 않고 같은 조건으로 새 세션을 연다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchFlags {
    pub named_permission_mode: Option<PermissionMode>,
    pub allowed_tools: Option<AllowedToolSet>,
    pub disable_spawn_family: bool,
    pub mcp_config: Option<PathBuf>,
}

/// 재개 재생 재료 — 이전 대화를 화면 셀로 되돌리기 위한 최소 어휘.
/// codex 는 `replay_thread_turns` 로 이전 턴을 다시 그린다; 그 입력이 이것이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayItem {
    /// 사람이 보낸 프롬프트 원문.
    User(String),
    /// 어시스턴트 본문(한 메시지의 Text 블록을 이어 붙인 것).
    Assistant(String),
    /// 영속된 모델용 완료 알림을 다시 사람용 결과 카드로 투영한 것.
    AgentResult {
        label: String,
        status: AgentResultStatus,
        /// `12 tool uses · 45.3k tokens · 1m 20s`, recovered from the stored
        /// notification header so a resumed card is not poorer than the live
        /// one. `None` for a header written before the cost was carried.
        summary: Option<String>,
        body: String,
    },
    /// 도구 호출 — 결과가 이어졌으면 `output`/`is_error` 가 채워진다.
    ToolCall {
        name: String,
        input: String,
        output: Option<String>,
        is_error: bool,
        /// Structured verdict when the source carries one, including policy declines.
        outcome: Option<crate::tui::tools::ToolOutcomeKind>,
    },
}

/// How the first line of every stored steer opens — `runtime`'s
/// `STEERING_PREAMBLE` (`conversation/mod.rs`). Matched as this head and the
/// line's closing `]`, not as the whole sentence, so a session stored before
/// the sentence last changed still reads back.
const STEERING_FRAME_HEAD: &str = "[User steering — ";
/// The tag a zo reminder may wear ahead of its wrapper:
/// `[zo:truncation-continuation] <system-reminder>…</system-reminder>`.
const HOST_REMINDER_TAG: &str = "[zo:";
/// How a reminder's wrapper closes; it opens with
/// [`core_types::session::REMINDER_TAG_OPEN`].
const REMINDER_TAG_CLOSE: &str = "</system-reminder>";
/// How the window's resume nudges open — `RESTART_NUDGE` (the window's
/// `window_runtime.rs`), `COORDINATOR_NUDGE` and `CUT_COMMANDS_NUDGE`
/// (`restart_nudge_runtime.rs`). The window types one into a pane it brought
/// back, as one line with what it adds (the checkout, the seat): words for
/// the agent, never the person's.
const WINDOW_RESUME_NUDGES: [&str; 3] = [
    "The window restarted and cut your last turn short.",
    "The window restarted while your run was still working.",
    "Commands still running under you when the window restarted were cut:",
];

/// The person's words in one stored text block, with the host's framing taken
/// off — `None` when the block carries no framing and is shown as stored.
///
/// The runtime stores what the model reads: each steer behind its preamble
/// line (one block folded into a tool result, or several joined by a blank
/// line in a continuation, after a truncation reminder), `[zo:…]` reminders
/// for the turn-end gate and the truncation, and the task-notification
/// preamble; the window adds its resume nudge. The live screen drew only a
/// steer's words (`runtime::STEERING_ECHO_PREFIX`) and none of the rest, so a
/// resumed transcript takes the same words back out. Display only: the
/// session file and the wire keep every byte.
fn person_words(block: &str) -> Option<Vec<&str>> {
    let mut rest = block;
    let mut framed = false;
    while let Some(after) = after_host_reminder(rest)
        .or_else(|| after_window_nudge(rest))
        .or_else(|| after_notification_preamble(rest))
    {
        rest = after.trim_start_matches(['\r', '\n']);
        framed = true;
    }
    if let Some(steers) = steered_words(rest) {
        return Some(steers);
    }
    framed.then(|| if rest.trim().is_empty() { Vec::new() } else { vec![rest] })
}

/// What follows a leading reminder, `[zo:tag]` or not.
fn after_host_reminder(text: &str) -> Option<&str> {
    let wrapped = match text.strip_prefix(HOST_REMINDER_TAG) {
        Some(tagged) => tagged[tagged.find(']')? + 1..].trim_start(),
        None => text,
    };
    let body = wrapped.strip_prefix(core_types::session::REMINDER_TAG_OPEN)?;
    let close = body.find(REMINDER_TAG_CLOSE)?;
    Some(&body[close + REMINDER_TAG_CLOSE.len()..])
}

/// What follows the window's resume nudge: the rest of the text after its line.
fn after_window_nudge(text: &str) -> Option<&str> {
    WINDOW_RESUME_NUDGES
        .iter()
        .any(|nudge| text.starts_with(nudge))
        .then(|| text.split_once('\n').map_or("", |(_, rest)| rest))
}

/// What follows the runtime's task-notification preamble line.
fn after_notification_preamble(text: &str) -> Option<&str> {
    let (line, rest) = text.split_once('\n').unwrap_or((text, ""));
    crate::tui::tools::is_runtime_agent_notification_preamble(line).then_some(rest)
}

/// Each steer's words in a run of steer frames — `<preamble line>\n<words>`,
/// joined by a blank line when one message carries several — or `None` when
/// the text does not open with a frame.
fn steered_words(text: &str) -> Option<Vec<&str>> {
    let next_frame = format!("\n\n{STEERING_FRAME_HEAD}");
    let mut steers = Vec::new();
    let mut rest = text;
    while let Some(frame) = rest.strip_prefix(STEERING_FRAME_HEAD) {
        let Some((preamble, said)) = frame.split_once('\n') else {
            break;
        };
        if !preamble.trim_end().ends_with(']') {
            break;
        }
        let (words, after) = said
            .find(&next_frame)
            .map_or((said, ""), |at| (&said[..at], &said[at + 2..]));
        if !words.trim().is_empty() {
            steers.push(words);
        }
        rest = after;
    }
    (!steers.is_empty()).then_some(steers)
}

/// A place in the saved conversation where a turn ended: how many messages
/// stood then, and a print of the last of them. The print is what lets a
/// later replay trust the count — a rewind or a compaction changes what
/// stands at it, and a cut that no longer matches is passed over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReplayCut {
    messages: usize,
    print: u64,
}

impl ReplayCut {
    /// The cut after the last of `messages`.
    pub(crate) fn at_end(messages: &[core_types::session::ConversationMessage]) -> Option<Self> {
        messages.last().map(|last| Self { messages: messages.len(), print: message_print(last) })
    }

    /// Whether this cut stands earlier in the conversation than `other`.
    pub(crate) fn before(self, other: Self) -> bool {
        self.messages < other.messages
    }

    /// Whether `messages` still end a turn where this cut says.
    fn holds_in(self, messages: &[core_types::session::ConversationMessage]) -> bool {
        self.messages
            .checked_sub(1)
            .and_then(|last| messages.get(last))
            .is_some_and(|last| message_print(last) == self.print)
    }
}

/// A print of one message, for [`ReplayCut`]: its role and its blocks.
fn message_print(message: &core_types::session::ConversationMessage) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    format!("{:?}{:?}", message.role, message.blocks).hash(&mut hasher);
    hasher.finish()
}

/// How many of the newest messages a first paint replays.
const RECENT_MESSAGES: usize = 128;

/// One part of a replay, and the index of the cut it stops at — `None` for
/// what follows the last cut.
pub(crate) type ReplayPage = (Vec<ReplayItem>, Option<usize>);

/// The recent page of `messages` as replay items, cut at each of `cuts` that
/// still holds and lies inside the page: every part comes with the index of
/// the cut it stops at, and what follows the last cut comes with `None`. The
/// flag says older messages were left out. A page that opens mid-turn starts
/// with the prompt that turn answers.
fn replay_pages_from(
    messages: &[core_types::session::ConversationMessage],
    cuts: &[ReplayCut],
) -> (Vec<ReplayPage>, bool) {
    let start = messages.len().saturating_sub(RECENT_MESSAGES);
    let mut items = Vec::new();
    if start > 0 && !messages[start].is_user_prompt() {
        if let Some(at) = messages[..start].iter().rposition(core_types::session::ConversationMessage::is_user_prompt) {
            items.extend(replay_items_from(&messages[at..=at]));
        }
    }
    let mut pages = Vec::new();
    let mut from = start;
    for (index, cut) in cuts.iter().enumerate() {
        if cut.messages <= from || !cut.holds_in(messages) {
            continue;
        }
        items.extend(replay_items_from(&messages[from..cut.messages]));
        pages.push((std::mem::take(&mut items), Some(index)));
        from = cut.messages;
    }
    items.extend(replay_items_from(&messages[from..]));
    if !items.is_empty() {
        pages.push((items, None));
    }
    (pages, start > 0)
}

/// 트랜스크립트 메시지 → 재생 항목. System 메시지와 thinking 은 화면에 없던
/// 것이므로 뺀다. `ToolResult` 는 `tool_use_id` 로 앞선 호출에 붙인다.
#[must_use]
pub fn replay_items_from(messages: &[core_types::session::ConversationMessage]) -> Vec<ReplayItem> {
    use core_types::session::{ContentBlock, MessageRole};
    let mut items: Vec<ReplayItem> = Vec::new();
    let mut call_index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for message in messages {
        match message.role {
            MessageRole::System => {}
            MessageRole::User | MessageRole::Tool => {
                let mut text = String::new();
                for block in &message.blocks {
                    match block {
                        ContentBlock::Text { text: t } => {
                            if let Some((label, status, summary, body)) =
                                crate::tui::tools::persisted_agent_result(t)
                            {
                                if !text.trim().is_empty() {
                                    items.push(ReplayItem::User(std::mem::take(&mut text)));
                                }
                                items.push(ReplayItem::AgentResult {
                                    label,
                                    status,
                                    summary,
                                    body,
                                });
                            } else if let Some(steers) = person_words(t) {
                                // Each steer was its own cell on the live screen.
                                for words in steers {
                                    if !text.trim().is_empty() {
                                        items.push(ReplayItem::User(std::mem::take(&mut text)));
                                    }
                                    items.push(ReplayItem::User(words.to_string()));
                                }
                            } else {
                                if !text.is_empty() {
                                    text.push('\n');
                                }
                                text.push_str(t);
                            }
                        }
                        ContentBlock::ToolResult {
                            tool_use_id,
                            output,
                            is_error,
                            ..
                        } => {
                            if let Some(index) = call_index.get(tool_use_id) {
                                if let Some(ReplayItem::ToolCall {
                                    output: slot,
                                    is_error: error_slot,
                                    name, outcome, ..
                                }) = items.get_mut(*index)
                                {
                                    *slot = Some(output.clone());
                                    let verdict = crate::tui::tools::ToolOutcomeKind::from_stored(
                                        name, output, *is_error, message.decline.is_some_and(core_types::session::DeclineKind::is_tool_verdict),
                                    );
                                    *outcome = Some(verdict);
                                    *error_slot = verdict != crate::tui::tools::ToolOutcomeKind::Succeeded;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if !text.trim().is_empty() {
                    items.push(ReplayItem::User(text));
                }
            }
            MessageRole::Assistant => {
                let mut text = String::new();
                for block in &message.blocks {
                    match block {
                        ContentBlock::Text { text: t }
                            if runtime::is_reasoning_passport_text(t) => {}
                        ContentBlock::Text { text: t } => {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(t);
                        }
                        ContentBlock::ToolUse { id, name, input } => {
                            if !text.trim().is_empty() {
                                items.push(ReplayItem::Assistant(std::mem::take(&mut text)));
                            }
                            call_index.insert(id.clone(), items.len());
                            items.push(ReplayItem::ToolCall {
                                name: name.clone(),
                                input: input.clone(),
                                output: None,
                                is_error: false, outcome: None,
                            });
                        }
                        _ => {}
                    }
                }
                if !text.trim().is_empty() {
                    items.push(ReplayItem::Assistant(text));
                }
            }
        }
    }
    items
}

/// User-authored transcript text used to seed the interactive composer when a
/// session is resumed.
#[must_use]
pub fn user_input_history_from(
    messages: &[core_types::session::ConversationMessage],
) -> Vec<String> {
    use core_types::session::{ContentBlock, MessageRole};

    messages
        .iter()
        .filter(|message| message.role == MessageRole::User)
        .filter_map(|message| {
            let text = message
                .blocks
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            let text = text.trim();
            if text.is_empty()
                || text.starts_with(runtime::STEERING_ECHO_PREFIX)
                || crate::tui::tools::persisted_agent_result(text).is_some()
            {
                None
            } else {
                Some(text.to_string())
            }
        })
        .collect()
}

/// The project's home under `~/.zo/projects/<slug>` — the sessions directory's
/// parent, read off the handle so there is one source of that path.
fn project_home_of(session_path: &Path) -> Option<PathBuf> {
    session_path.parent()?.parent().map(Path::to_path_buf)
}

/// Artifacts and the team inbox land beside the session, not in the working
/// tree. The tools crates read these two variables; unset, they fell back to
/// `.zo/` under cwd and dirtied the person's `git status` on every run
/// (6/6 in the 2026-09-02 benchmark). An operator's explicit value wins.
fn keep_stores_out_of_the_tree(session_path: &Path) {
    let Some(home) = project_home_of(session_path) else {
        return;
    };
    for (key, dir) in [
        (tools::ARTIFACT_STORE_ENV, tools::PROJECT_ARTIFACTS_DIR),
        (tools::TEAM_INBOX_STORE_ENV, "team_inbox"),
    ] {
        if std::env::var_os(key).is_some_and(|value| !value.is_empty()) {
            continue;
        }
        std::env::set_var(key, home.join(dir));
    }
}

/// The catalog first: the persisted model is an alias, and an alias resolves
/// against whatever the bridge has published — so discovery's rows must be
/// live before the alias is read.
fn preferences_behind_the_catalog() -> crate::preferences::Preferences {
    // A session start is a connection: the quiet sources are asked again.
    crate::runtime_support::connect_model_catalog();
    match crate::preferences::pin_persisted_model_alias() {
        Ok(Some(migration)) => crate::runtime_support::push_catalog_notice(format!(
            "settings: model {} → {} (pinned to the family alias; it now follows the family)",
            migration.from, migration.to
        )),
        Ok(None) => {}
        Err(error) => eprintln!("[zo] could not pin the persisted model alias: {error}"),
    }
    crate::preferences::load()
}

/// Over-cap tool results are folded by the provider's fast model unless the
/// `toolDigest` setting or `ZO_TOOL_DIGEST` says off (the env wins). The
/// process default is off, so only a session that booted here ever dials the
/// digester — never a unit test or a hermetic harness by accident.
fn configure_tool_digest_from(preferences: &crate::preferences::Preferences) {
    tools::configure_tool_digest(tools::ToolDigestMode::from_setting(
        std::env::var(tools::TOOL_DIGEST_ENV)
            .ok()
            .as_deref()
            .or(preferences.tool_digest.as_deref()),
    ));
}

/// What a conversation's opening model and effort are chosen from.
///
/// `ide::args` supplies `DEFAULT_MODEL` when `--model` was absent. That sentinel
/// lets us honor a saved choice without touching the forbidden argument
/// parser; any non-default CLI model remains authoritative, and an exact
/// launch contract takes its model as spelled.
///
/// Below a launch flag, a reopened conversation's OWN choice comes before the
/// saved default. `settings.json` is the default for NEW sessions and every
/// `/model` rewrites it, so reading it on a reopen handed each conversation
/// whatever another one saved last: three panes on Claude, Gemini Flash and a
/// third model all came back from a window restart on the third. The choice
/// is the conversation's own preferences record (`crate::resume`). A conversation
/// from before records began still names, on its last answer, the model it ran
/// on; that is read only where the saved default would otherwise have pinned
/// a model, so a router-chosen session stays automatic.
struct SelectionSources<'a> {
    exact: bool,
    launch_model: &'a str,
    launch_effort: Option<Effort>,
    /// The reopened conversation's own record; `None` for a new one.
    recorded: Option<&'a crate::resume::SessionSelection>,
    /// The model the reopened conversation's last answer came from.
    last_answer_model: Option<&'a str>,
    preferences: &'a crate::preferences::Preferences,
}

/// The model and effort a conversation opens on, and where each came from.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OpeningSelection {
    model: String,
    effort: Effort,
    model_selection: super::plan_execution::ModelSelection,
    /// `(model, effort)`: `launch`, `session`, `preferences` or `default`.
    origins: (&'static str, &'static str),
}

impl OpeningSelection {
    /// The model is the person's standing choice — this conversation's own
    /// or the saved default — rather than a launch flag's.
    fn person_chose_the_model(&self) -> bool {
        matches!(self.origins.0, "session" | "preferences")
    }
}

fn opening_selection(sources: &SelectionSources<'_>) -> OpeningSelection {
    use super::plan_execution::ModelSelection;
    let launched = sources.exact || sources.launch_model != crate::DEFAULT_MODEL;
    let (model, model_origin) = if launched {
        (sources.launch_model.to_string(), "launch")
    } else if let Some(recorded) = sources.recorded {
        // A record that names no model is a conversation the router chose
        // for, and it stays that way: a default another conversation saved
        // since is not this one's.
        match recorded.model() {
            Some(model) => (model, "session"),
            None => (sources.launch_model.to_string(), "launch"),
        }
    } else if let Some(saved) = sources.preferences.model.as_ref() {
        match sources.last_answer_model {
            Some(answered) => (
                crate::cli_args::resolve_model_alias(&crate::preferences::persistable_model_id(
                    answered,
                )),
                "session",
            ),
            None => (saved.clone(), "preferences"),
        }
    } else {
        (sources.launch_model.to_string(), "launch")
    };
    let model_selection = if model_origin == "launch" && !launched {
        ModelSelection::Automatic
    } else {
        ModelSelection::Pinned
    };
    let (effort, effort_origin) = if let Some(effort) = sources.launch_effort {
        (effort, "launch")
    } else if let Some(effort) = sources
        .recorded
        .and_then(crate::resume::SessionSelection::effort)
    {
        (effort, "session")
    } else if let Some(effort) = sources.preferences.effort {
        (effort, "preferences")
    } else {
        (DEFAULT_EFFORT, "default")
    };
    OpeningSelection {
        model,
        effort,
        model_selection,
        origins: (model_origin, effort_origin),
    }
}

/// The helper and advisor models a conversation opens on. A reopened one has
/// its own, like its model — none where its record names none, so advice
/// turned off for this chat only stays off, and a default saved since is not
/// this conversation's. A new one takes the saved defaults — the advisor as
/// its launch says ([`LaunchAdvice`]). A `child` — a teammate or a helper
/// session — runs on what its parent gave it, so it takes neither.
fn opening_roles(
    child: bool,
    resumed: bool,
    recorded: Option<&crate::resume::SessionSelection>,
    preferences: &crate::preferences::Preferences,
    launch: &LaunchAdvice,
) -> (Option<tools::HelperModel>, Option<tools::HelperModel>) {
    if child {
        (None, None)
    } else if resumed {
        recorded.map_or((None, None), |record| (record.helper.clone(), record.advisor.clone()))
    } else {
        let suppress_saved = launch.unattended || launch.exact_selection;
        let helper = launch
            .helper_settings
            .clone()
            .or_else(|| if suppress_saved { None } else { preferences.helper_model.clone() });
        let advisor = launch
            .settings
            .clone()
            .or_else(|| if suppress_saved { None } else { preferences.advisor_model.clone() });
        (helper, advisor)
    }
}

/// The roles a runtime rebuilt for another model keeps from the one it
/// replaces: the helper, and advice — its model, whether the prompt offered
/// it, and the person's limit per turn (review t-147804, 7).
fn carry_roles(from: &tools::ToolContext, to: &tools::ToolContext) {
    to.set_helper_model(from.helper_model());
    to.set_advisor_model(from.advisor_model());
    to.set_advisor_max_calls_per_turn(from.advisor_max_calls_per_turn());
}

/// What a launch says of advice for a new conversation (review t-147804, 3):
/// the `advisorModel` of the run's own `--settings` file — that key alone, for
/// that run alone — and whether nobody chose the saved default for this run:
/// one nobody attends (`headless`), or a ledger worker
/// ([`crate::line_cli::WORKER_VAR`]). Advice there costs and sends the
/// conversation to another model with nobody watching.
#[derive(Debug, Default)]
struct LaunchAdvice {
    helper_settings: Option<tools::HelperModel>,
    settings: Option<tools::HelperModel>,
    max_calls_per_turn: Option<u32>,
    unattended: bool,
    exact_selection: bool,
}

impl LaunchAdvice {
    fn read(headless: bool, settings_file: Option<&Path>, ledger_worker: bool) -> Self {
        let loaded = settings_file.map(crate::preferences::load_from_path);
        Self {
            helper_settings: loaded.as_ref().and_then(|prefs| prefs.helper_model.clone()),
            settings: loaded.as_ref().and_then(|prefs| prefs.advisor_model.clone()),
            max_calls_per_turn: loaded.and_then(|prefs| prefs.advisor_max_calls_per_turn),
            unattended: headless || ledger_worker,
            exact_selection: false,
        }
    }

    #[must_use]
    fn with_exact_selection(mut self, exact_selection: bool) -> Self {
        self.exact_selection = exact_selection;
        self
    }
}

/// A conversation's preferences record of what it runs on: its model when one
/// is pinned (a router-chosen session records none), and its effort.
fn selection_record(
    model_selection: super::plan_execution::ModelSelection,
    model: &str,
    effort: Option<Effort>,
) -> crate::resume::SessionSelection {
    crate::resume::SessionSelection::of(
        matches!(model_selection, super::plan_execution::ModelSelection::Pinned).then_some(model),
        effort,
    )
    .at_the_provider_serving_it()
}

/// The model the conversation's last answer came from: what a conversation
/// written before these records began still says about itself.
fn last_answer_model(session: &Session) -> Option<&str> {
    session
        .messages
        .iter()
        .rev()
        .filter(|message| message.role == runtime::MessageRole::Assistant)
        .find_map(|message| {
            message
                .model
                .as_deref()
                .map(str::trim)
                .filter(|model| !model.is_empty())
        })
}

pub(crate) struct PreparedResume {
    session: Session,
    handle: SessionHandle,
}

/// What a stopped read answers: the person cancelled the opening.
pub(crate) const RESUME_CANCELLED: &str = "opening cancelled";

/// A saved conversation is read in at most this many steps, so the status
/// line moves a bounded number of times however long the conversation is —
/// never once per record.
const RESUME_READ_STEPS: u64 = 20;
/// No step reads less than this: a small conversation is one step.
const RESUME_MIN_STEP_BYTES: u64 = 256 * 1024;

/// The cancellable preparation phase reads only the selected saved session.
/// Runtime registration and lifecycle hooks stay on the commit path.
///
/// It reports `progress(read, total)` in bytes as the saved conversation is
/// read; `progress` returning `false` stops the read between
/// two steps and the opening answers [`RESUME_CANCELLED`].
pub(crate) fn prepare_resume_with_progress(
    reference: &str,
    mut progress: impl FnMut(u64, u64) -> bool,
) -> Result<PreparedResume, String> {
    let handle = resolve_session_reference(reference).map_err(|error| error.to_string())?;
    let contents = read_in_steps(&handle.path, &mut progress)?;
    let mut session = Session::load_from_text(&contents, &handle.path).map_err(|error| error.to_string())?;
    handle.id.clone_into(&mut session.session_id);
    Ok(PreparedResume { session, handle })
}

/// The file at `path` as text, read in [`RESUME_READ_STEPS`] steps of at
/// least [`RESUME_MIN_STEP_BYTES`], with `progress` asked after each.
fn read_in_steps(path: &std::path::Path, progress: &mut impl FnMut(u64, u64) -> bool) -> Result<String, String> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let total = file.metadata().map_err(|error| error.to_string())?.len();
    let step = total.div_ceil(RESUME_READ_STEPS).max(RESUME_MIN_STEP_BYTES);
    let mut bytes = Vec::with_capacity(usize::try_from(total).unwrap_or(0));
    loop {
        let read = (&mut file).take(step).read_to_end(&mut bytes).map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        let so_far = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        // A file still growing reports against what has been read.
        if !progress(so_far, total.max(so_far)) {
            return Err(RESUME_CANCELLED.to_string());
        }
    }
    String::from_utf8(bytes).map_err(|_| "stream did not contain valid UTF-8".to_string())
}

/// Detail shown by the local setup command.
#[derive(Clone, Copy)]
pub(crate) enum HarnessDisplay {
    Text,
    Panel { all: bool },
}

impl PlainSession {
    /// 세션을 열고(새로 또는 `--resume`) 런타임을 빌드한다.
    pub fn open(options: OpenOptions) -> Result<Self, Box<dyn std::error::Error>> {
        Self::open_prepared(options, None)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "session construction is one ordered lifecycle and only crossed the lint by loading autonomy sidecars"
    )]
    pub(crate) fn open_prepared(options: OpenOptions, prepared: Option<PreparedResume>) -> Result<Self, Box<dyn std::error::Error>> {
        // 시작 비용은 `ZO_PROFILE_BOOT=1` 한 채널로 나간다 — 프로파일러가
        // 둘이면 어느 쪽이 진실인지 다시 재야 한다.
        let opened = std::time::Instant::now();
        let persisted_preferences = preferences_behind_the_catalog();
        configure_tool_digest_from(&persisted_preferences);
        crate::runtime_support::log_boot_stage("open/preferences", opened);
        let cwd = options.cwd;
        let (mut session, handle, resumed) = if let Some(prepared) = prepared {
            (prepared.session, prepared.handle, true)
        } else if let Some(reference) = options.resume.as_deref() {
            let handle = resolve_session_reference(reference)?;
            let mut session = Session::load_from_path(&handle.path)?;
            handle.id.clone_into(&mut session.session_id);
            (session, handle, true)
        } else {
            let session = Session::new();
            let handle = create_managed_session_handle_at(&session.session_id, &cwd)?;
            (session, handle, false)
        };
        // Process diagnostics are transcript records so a dead pane leaves its
        // cause beside the conversation. They are host metadata, not model
        // context: consume them before a resumed session builds its request.
        super::process_lifecycle::strip_process_events(&mut session);
        // Session transcripts do not carry their workspace path. Keep a tiny
        // sidecar for the public resume picker; old sessions simply render an
        // explicit "not recorded" location.
        let _ = crate::resume::write_session_cwd_if_missing(&handle.path, &cwd);
        keep_stores_out_of_the_tree(&handle.path);
        // The session's agent registry: rooted at the cwd it was BORN in — the
        // `.cwd` sidecar for a resumed session, this launch's cwd for a new
        // one — and found again through the locator its own sidecar names,
        // so a `/resume` from another directory keeps its children.
        let origin_cwd = if resumed {
            crate::resume::load_session_cwd(&handle.path).unwrap_or_else(|| cwd.clone())
        } else {
            cwd.clone()
        };
        let locator_hint = crate::resume::load_session_registry_locator(&handle.path);
        // A teammate opens its PARENT's registry (t-2513 §2.5) — the record
        // the brief named, under the parent's session id — so what it stamps
        // and reaps lands where the parent reads. A root session opens its own.
        let registry = match options.parent_registry.as_ref() {
            Some(parent) => tools::AgentRegistry::open_for_session(
                &parent.session_id,
                &origin_cwd,
                Some(&parent.locator),
                false,
            ),
            None => tools::AgentRegistry::open_for_session(
                &handle.id,
                &origin_cwd,
                locator_hint.as_deref(),
                resumed,
            ),
        }
        .map_err(|error| format!("startup stage agent-registry: {error}"))?;
        if let Some(locator) = registry.locator() {
            let _ = crate::resume::write_session_registry_locator(&handle.path, locator);
        }
        // From here the cwd fallback is a bug in this process (debug builds
        // assert it): every agent road below carries this handle.
        tools::mark_session_process();
        crate::runtime_support::spawn_orphaned_agent_reap(&registry);

        if options.disable_spawn_family {
            let disallowed: DisallowedToolSet = SPAWN_FAMILY_TOOLS
                .iter()
                .map(|name| (*name).to_string())
                .collect();
            install_cli_runtime_overrides(CliRuntimeOverrides {
                disallowed_tools: Some(disallowed),
                ..CliRuntimeOverrides::default()
            });
        }

        let recorded_selection = resumed
            .then(|| crate::resume::load_session_selection(&handle.path))
            .flatten();
        let opening = opening_selection(&SelectionSources {
            exact: options.exact_selection,
            launch_model: &options.model,
            launch_effort: options.effort,
            recorded: recorded_selection.as_ref(),
            last_answer_model: if resumed { last_answer_model(&session) } else { None },
            preferences: &persisted_preferences,
        });
        // A conversation that ran at a provider of the person's own reopens
        // there or not at all — before its record is written again.
        if let Some(why) = recorded_selection.as_ref().and_then(|recorded| recorded.reopen_refusal(&opening.model)) {
            return Err(why.into());
        }
        // What this conversation opens on is its own from here: a `/model` in
        // another session rewrites the default for NEW sessions, not this one.
        // Best-effort like the `.cwd` sidecar — a failed write only leaves the
        // next reopen on the saved default, as before records began.
        let scope = if recorded_selection.as_ref().is_some_and(|record| record.session_only) {
            SelectionScope::Session
        } else {
            SelectionScope::NewSessions
        };
        let launch_advice = LaunchAdvice::read(
            options.headless,
            runtime::ConfigLoader::cli_settings_file().as_deref(),
            std::env::var(crate::line_cli::WORKER_VAR).is_ok_and(|worker| !worker.trim().is_empty()),
        )
        .with_exact_selection(options.exact_selection);
        let (helper, advisor) = opening_roles(
            options.parent_registry.is_some() || options.teammate_harness.is_some(),
            resumed,
            recorded_selection.as_ref(),
            &persisted_preferences,
            &launch_advice,
        );
        let mut record = selection_record(opening.model_selection, &opening.model, Some(opening.effort));
        record.helper.clone_from(&helper);
        record.advisor.clone_from(&advisor);
        record.session_only = scope == SelectionScope::Session;
        let _ = crate::resume::write_session_selection(&handle.path, &record);
        let person_chose_the_model = opening.person_chose_the_model();
        let OpeningSelection {
            model,
            effort: opening_effort,
            model_selection,
            origins: selection_origins,
        } = opening;
        // A reopened session sends the prompt it stored when it opened, read
        // once here with the tool list kept beside it.
        let stored_prompt = resumed.then(|| load_stored_prompt(&handle.path)).flatten();
        let root = options.parent_registry.is_none() && options.teammate_harness.is_none();
        // Nobody can answer a run nobody attends whose stdin is no terminal,
        // the same absence the plain front-end decides a parked question by
        // (`ide::run_loop`). `--plain` on a terminal a person types into is
        // answered.
        let nobody_answers = options.headless && !std::io::IsTerminal::is_terminal(&std::io::stdin());
        let ledger = tools::ledger_reachable();
        // The tools the session is given (`opening_tool_list`), read once
        // here like the system prompt.
        let allowed_tools = opening_tool_list(
            options.allowed_tools.as_ref(),
            root,
            stored_prompt.as_ref(),
            options.headless,
            &model,
            || super::runtime_builder::person_attached_tools(&cwd, options.mcp_config.as_deref()),
        );
        // A run nobody can answer is not given the tools only a person answers
        // (`PERSON_ONLY_TOOLS`), before the deny set below is read.
        if root && withholds_person_only_tools(nobody_answers, stored_prompt.as_ref()) {
            crate::runtime_support::withhold_tools(PERSON_ONLY_TOOLS);
        }
        // What the session reaches of what it is given: the text built below
        // names no other tool (`tools::ToolOffer`).
        let denied_tools = crate::runtime_support::disallowed_tool_names();
        let offer = tools::ToolOffer::new(allowed_tools.as_ref(), denied_tools.as_ref())
            .with_ledger(ledger);
        // Only a list the harness profile chose is kept beside a prompt built
        // now, for a reopen nobody attends. A launch list (`--allowed-tools`,
        // `zo review`, a pane's brief) is the launch's to name again: a
        // session it opened keeps none, and a reopen that names none is given
        // every tool, as zo 1.1.159 gave it.
        let kept_tools = if options.allowed_tools.is_some() { None } else { allowed_tools.as_ref() };
        let prompt_started = std::time::Instant::now();
        crate::runtime_support::log_boot_stage("open/session-handle", opened);
        // A teammate runs the prompt its parent resolved, as written — never
        // this process's root prompt (t-2513 contract 1: re-derivation is
        // drift). A resumed teammate replays the stored one, like any session.
        let system_prompt = match options.teammate_harness.as_ref() {
            Some(harness) if !harness.system_prompt.is_empty() => {
                carried_system_prompt(&handle.path, stored_prompt, &harness.system_prompt, kept_tools)
            }
            _ => session_system_prompt(&handle.path, stored_prompt, kept_tools, || {
                crate::conversation_support::build_system_prompt_for_mode(
                    &cwd,
                    if options.headless {
                        runtime::PromptMode::Autonomous
                    } else {
                        runtime::PromptMode::Interactive
                    },
                    &model,
                    offer,
                    helper.as_ref(),
                    advisor.is_some(),
                )
            })?,
        };
        crate::runtime_support::log_boot_stage("open/system-prompt", prompt_started);
        let runtime_started = std::time::Instant::now();
        let effort = Some(opening_effort);
        let tasks = Arc::new(runtime::task_registry::TaskRegistry::for_session(&runtime::zo_project_state_dir(registry.origin_cwd()), &handle.id)?);
        tasks.set_reach(offer.task_reach());

        let persisted_goal = session.session_goal.clone();
        let had_goal_reminder = session_has_goal_reminder(&session);
        let mut runtime = build_runtime(
            &cwd,
            options.mcp_config.as_ref(),
            session.with_persistence_path(handle.path.clone()),
            &handle.id,
            model.clone(),
            system_prompt.clone(),
            allowed_tools.clone(),
            options.permission_mode,
            thinking_config_for(effort),
            effort.and_then(Effort::level),
            effort.and_then(Effort::band_ceiling),
            tasks.as_ref().clone(),
            options.remote_mcp.clone(),
        )?;
        crate::runtime_support::log_boot_stage("open/runtime", runtime_started);
        if let Some(inner) = runtime.try_runtime_mut() {
            inner.set_hook_session_context(handle.id.clone(), Some(handle.path.clone()));
        }
        install_agent_registry(&runtime, &registry);
        if let Some(inner) = runtime.runtime.as_ref() {
            inner.tool_executor().tool_registry().context().set_person_model_pin(options.person_model_pin.as_deref()
                .or_else(|| (person_chose_the_model && options.parent_registry.is_none() && options.teammate_harness.is_none()).then_some(model.as_str())));
        }
        if let Some(inner) = runtime.runtime.as_ref() {
            inner.tool_executor().tool_registry().context().set_inspection_shell(
                options.teammate_harness.as_ref().is_some_and(|harness| harness.inspection_shell));
        }
        // The carried rules join the policy the session was built with — the
        // same `with_permission_rules` an inline child's enforcer gets.
        if let Some(rules) = options
            .teammate_harness
            .as_ref()
            .and_then(|harness| harness.permission_rules.as_ref())
        {
            if let Some(inner) = runtime.try_runtime_mut() {
                inner.add_permission_rules(rules);
            }
        }
        if !root {
            if let Some(inner) = runtime.try_runtime_mut() {
                let agent_id = options
                    .parent_registry
                    .as_ref()
                    .and_then(|parent| parent.agent_id.as_deref())
                    .unwrap_or(&handle.id);
                let agent_type = options
                    .parent_registry
                    .as_ref()
                    .and_then(|parent| parent.subagent_type.as_deref())
                    .unwrap_or("general-purpose");
                inner.configure_subagent_hooks(agent_id, agent_type);
            }
        }
        install_headless_task_delivery(&runtime, &tasks, options.headless, &handle.id);
        runtime.set_autonomous_surface(false);
        apply_active_model(&mut runtime, &model);
        // The keep-selected rule: a refresh that no longer lists this model
        // keeps its row instead of erasing the session's choice (t-3054).
        runtime::model_discovery::note_selected(&model);
        let autonomy = Autonomy::load(&handle.path, persisted_goal.as_deref(), resumed);
        sync_goal_reminder(
            &mut runtime,
            autonomy.goal.reminder_state(),
            had_goal_reminder,
        );
        let agent_completion_receiver = register_for_surface(options.headless);

        let tool_cancel = runtime::ToolCancelSignal::new();
        if let Some(inner) = runtime.try_runtime_mut() {
            let context = inner.tool_executor().tool_registry().context();
            context.set_helper_model(helper);
            context.set_tool_cancel_signal(Some(tool_cancel.clone()));
            context.set_advisor_max_calls_per_turn(
                launch_advice
                    .max_calls_per_turn
                    .or(persisted_preferences.advisor_max_calls_per_turn),
            );
            let on = crate::conversation_support::advisor_told(advisor.is_some(), offer);
            context.set_advisor_model(advisor);
            // A reopened conversation keeps the prompt it was built with; a
            // setting changed since is told once, after the next message.
            sync_advisor_notice(inner, on);
        }
        install_fork_source(&runtime, allowed_tools.as_ref());
        let session = Self {
            selection_scope: scope,
            _held_bash_output: tasks.held_bash_output_guard(),
            invocation: crate::automation::Invocation::default(),
            selection_origins,
            model_selection,
            cwd,
            model,
            permission_mode: options.permission_mode,
            named_permission_mode: options.named_permission_mode,
            allowed_tools,
            launch_allowed_tools: options.allowed_tools,
            system_prompt,
            runtime,
            tasks,
            handle,
            registry,
            effort,
            mcp_config: options.mcp_config,
            remote_mcp: options.remote_mcp,
            disable_spawn_family: options.disable_spawn_family,
            resumed,
            autonomy,
            tool_cancel,
            agent_completion_receiver,
            headless: options.headless,
            autonomy_notices: Vec::new(),
            route_fact: super::route_fact::channel(),
            active_effort: tokio::sync::watch::channel(None).0,
            continuity: TaskContinuity::default(),
            send_words: SendWords::default(),
            pending_scheduled_workflow: None,
            last_scheduled_workflow_status: None,
        };
        // A new session has no file yet, so this publishes its initial
        // snapshot. A resumed session is already persistence-bound and clean;
        // append-aware persistence therefore does no I/O. In particular, the
        // provider-only process-event filter above must not rewrite the source
        // transcript or contaminate its resume-list mtime.
        session
            .runtime
            .session()
            .persist_appended_state_to_path(&session.handle.path)?;
        super::process_lifecycle::track_session(&session.handle.id, &session.handle.path);
        crate::runtime_support::log_boot_stage("open/total", opened);
        Ok(session)
    }

    pub fn configure_invocation(&mut self, invocation: crate::automation::Invocation) {
        self.invocation = invocation;
        self.apply_invocation_context();
    }

    pub(crate) fn take_initial_prompt(&mut self) -> Option<String> { self.invocation.prompt.take() }
    /// Whether this launch brought its first prompt: the turn starts before a key does.
    pub(crate) fn has_initial_prompt(&self) -> bool { self.invocation.prompt.is_some() }

    pub(crate) fn invocation_failure(&self) -> Option<&str> { self.invocation.failure.as_deref() }

    fn apply_invocation_context(&mut self) {
        if let Some(inner) = self.runtime.try_runtime_mut() {
            let context = inner.tool_executor_mut().tool_registry_mut().context();
            runtime::file_ops::set_additional_workspace_roots(self.invocation.additional_roots.clone());
            if self.invocation.review {
                context.set_inspection_shell(true);
                // The inspection parser is the execution gate; deny rules retain
                // precedence over this temporary read-only-shell permission.
                let _ = inner.add_temporary_permission_allow_rules(&["Bash(*)"]);
            }
        }
    }

    #[must_use]
    pub fn selection_origins(&self) -> (&'static str, &'static str) {
        self.selection_origins
    }

    #[must_use]
    pub fn resumed(&self) -> bool {
        self.resumed
    }

    /// The session's agent registry (see the field).
    #[must_use]
    pub(crate) fn registry(&self) -> Arc<tools::AgentRegistry> {
        Arc::clone(&self.registry)
    }

    /// How many of this session's `run_in_background` shells run now — a
    /// handle the idle footer and the turn's end read (t-158340).
    #[must_use]
    pub(crate) fn background_shells(&self) -> runtime::task_registry::LiveBackgroundProcessCount {
        self.tasks.live_background_process_count(Some(&self.handle.id))
    }

    /// This session's task registry — where the Alt+A overview reads a
    /// background shell's command and log (t-167212).
    #[must_use]
    pub(crate) fn tasks(&self) -> Arc<runtime::task_registry::TaskRegistry> {
        Arc::clone(&self.tasks)
    }

    #[must_use]
    pub fn effort(&self) -> Option<Effort> {
        self.effort
    }

    /// The front's end of this session's route facts (t-5872).
    #[must_use]
    pub(crate) fn route_fact_receiver(&self) -> super::route_fact::RouteFactReceiver {
        self.route_fact.subscribe()
    }

    /// Receiver for the concrete wire effort level active on the current request.
    #[must_use]
    pub(crate) fn active_effort_receiver(
        &self,
    ) -> tokio::sync::watch::Receiver<Option<api::EffortLevel>> {
        self.active_effort.subscribe()
    }

    /// 도는 도구를 끊는 신호의 사본. 스캐폴드가 이걸 쥐고 있다가 Esc 에 쏜다.
    ///
    /// 스티어 큐와 달리 런타임이 없어도 `None` 이 아니다 — 신호는 호스트가
    /// 소유하고 런타임은 매 턴 사본을 받아 가는 쪽이라, 런타임이 아직
    /// 없더라도 손잡이는 이미 진짜다.
    #[must_use]
    pub fn tool_cancel_handle(&self) -> runtime::ToolCancelSignal {
        self.tool_cancel.clone()
    }

    /// 턴 중 스티어 큐(사용자가 입력한 줄을 다음 툴 경계에서 모델에 전달).
    #[must_use]
    pub fn steering_handle(&self) -> Option<runtime::SteeringQueue> {
        self.runtime
            .runtime
            .as_ref()
            .map(ConversationRuntime::steering_handle)
    }

    /// Start the one interactive completion consumer after the Tokio runtime
    /// is live. Registration itself happened in [`Self::open`], so completions
    /// that race frontend startup wait in the unbounded channel rather than
    /// falling through a channel-less host.
    pub(crate) fn start_agent_completion_pump(&mut self) -> Option<AgentCompletionPump> {
        let mut pump = self
            .agent_completion_receiver
            .take()
            .map(|receiver| AgentCompletionPump::spawn(receiver, self.handle.id.clone()));
        if let Some(pump) = pump.as_mut() {
            // A background helper that falls silent is told to the main
            // conversation once, the way its result would be (t-11354).
            pump.watch_stalls(Arc::clone(&self.registry));
        }
        pump
    }

    /// Whether a pump brings this session's background results back as
    /// messages: an interactive session whose front end took the completion
    /// receiver into one.
    fn completions_come_back(&self) -> bool {
        !self.headless && self.agent_completion_receiver.is_none()
    }

    /// Hand the turn about to run its stop, so a blocking `Agent` call lets
    /// its helper go on in the background when the turn stops (t-11460) —
    /// only where a pump brings that helper's result back; elsewhere the call
    /// waits as it did. Every turn, because a model or permission switch
    /// rebuilds the runtime with a fresh tool context.
    fn install_turn_stop(&self, stop: &HookAbortSignal) {
        if let Some(inner) = self.runtime.runtime.as_ref() {
            inner
                .tool_executor()
                .tool_registry()
                .context()
                .set_turn_stop(self.completions_come_back().then(|| stop.clone()));
        }
    }

    /// Current runtime's mid-turn completion inbox. Model/permission rebuilds
    /// replace the runtime, so the frontend reads this afresh at every turn.
    pub(crate) fn agent_notification_inbox(&self) -> Option<runtime::AgentNotificationInbox> {
        self.runtime
            .runtime
            .as_ref()
            .map(ConversationRuntime::agent_notification_inbox)
    }

    /// 스트리밍 턴 하나. 블록은 `block_tx` 로 흘러가고, 권한 프롬프트는
    /// `prompter` 가 답한다. Ctrl-C 는 호출자가 `user_cancel_requested` 를
    /// 세우고 `hook_abort_signal.abort()` 를 부르는 것으로 전달한다.
    pub(crate) async fn run_turn(
        &mut self,
        input: &str,
        block_tx: tokio::sync::mpsc::Sender<RenderBlock>,
        prompter: std::sync::Arc<dyn runtime::permission::PermissionPrompter>,
        hook_abort_signal: HookAbortSignal,
        user_cancel_requested: Arc<AtomicBool>,
    ) -> Result<runtime::TurnSummary, String> {
        self.run_turn_with_images(
            input,
            Vec::new(),
            block_tx,
            prompter,
            hook_abort_signal,
            user_cancel_requested,
        )
        .await
    }

    pub(crate) async fn run_turn_outcome(
        &mut self,
        input: &str,
        block_tx: tokio::sync::mpsc::Sender<RenderBlock>,
        prompter: std::sync::Arc<dyn runtime::permission::PermissionPrompter>,
        hook_abort_signal: HookAbortSignal,
        user_cancel_requested: Arc<AtomicBool>,
    ) -> Result<runtime::TurnSummary, TurnAborted> {
        self.run_turn_with_images_outcome(
            input,
            Vec::new(),
            block_tx,
            prompter,
            hook_abort_signal,
            user_cancel_requested,
        )
        .await
    }

    /// 턴 앞의 자격 손질([`crate::runtime_support::refresh_oauth_if_near_expiry`]).
    /// 로그인 없이 뜬 프로세스는 여기서 로그인을 다시 찾고, 찾았는지를 상태 줄
    /// 한 줄로 말한다(t-6248 C3) — 한 번의 무조건 찾기는 사람의 턴이 쓴다.
    async fn refresh_credentials_for_turn(&mut self, block_tx: &tokio::sync::mpsc::Sender<RenderBlock>) -> Result<(), String> {
        let Some(inner) = self.runtime.try_runtime_mut() else {
            return Ok(());
        };
        let connection_note = inner.api_client_mut().refresh_connections(&self.cwd).await?;
        let persons_turn = !inner.is_autonomous_surface() && !crate::autonomy::wakeup::scope_active();
        let account_note = crate::runtime_support::refresh_oauth_if_near_expiry(inner.api_client_mut(), persons_turn).await;
        for said in [connection_note, account_note].into_iter().flatten() {
            let _ = block_tx.send(RenderBlock::System {
                id: runtime::message_stream::BlockIdGen::default().next(),
                level: runtime::message_stream::SystemLevel::Housekeeping,
                text: said,
            }).await;
        }
        Ok(())
    }

    /// 스트리밍 턴 하나를 이미지 첨부와 함께 실행한다. 이미지 쌍은 엔진의
    /// `push_user_with_images` 입력과 같은 `(media_type, base64)` 모양이다.
    pub(crate) async fn run_turn_with_images(
        &mut self, input: &str, images: Vec<(String, String)>,
        block_tx: tokio::sync::mpsc::Sender<RenderBlock>,
        prompter: std::sync::Arc<dyn runtime::permission::PermissionPrompter>,
        hook_abort_signal: HookAbortSignal, user_cancel_requested: Arc<AtomicBool>,
    ) -> Result<runtime::TurnSummary, String> {
        self.run_turn_with_images_outcome(
            input,
            images,
            block_tx,
            prompter,
            hook_abort_signal,
            user_cancel_requested,
        )
        .await
        .map_err(|aborted| aborted.to_string())
    }

    pub(crate) async fn run_turn_with_images_outcome(
        &mut self,
        input: &str,
        images: Vec<(String, String)>,
        block_tx: tokio::sync::mpsc::Sender<RenderBlock>,
        prompter: std::sync::Arc<dyn runtime::permission::PermissionPrompter>,
        hook_abort_signal: HookAbortSignal,
        user_cancel_requested: Arc<AtomicBool>,
    ) -> Result<runtime::TurnSummary, TurnAborted> {
        let outcome = Box::pin(self.run_turn_with_images_inner(
            input,
            images,
            block_tx,
            prompter,
            hook_abort_signal,
            user_cancel_requested,
        ))
        .await;
        let observed = outcome
            .as_ref()
            .map(Clone::clone)
            .map_err(TurnAborted::to_string);
        self.invocation.observe_turn(&observed);
        outcome
    }

    #[expect(clippy::too_many_lines, reason = "shared turn entry keeps scheduled dispatch and model lifecycle in order")]
    async fn run_turn_with_images_inner(
        &mut self,
        input: &str,
        images: Vec<(String, String)>,
        block_tx: tokio::sync::mpsc::Sender<RenderBlock>,
        prompter: std::sync::Arc<dyn runtime::permission::PermissionPrompter>,
        hook_abort_signal: HookAbortSignal,
        user_cancel_requested: Arc<AtomicBool>,
    ) -> Result<runtime::TurnSummary, TurnAborted> {
        self.invocation.check_remaining().map_err(TurnAborted::Failed)?;
        let schema_input = self.invocation.schema.as_ref().map(|schema| schema.instruction(input));
        let input = schema_input.as_deref().unwrap_or(input);
        if let Some(payload) = self.pending_scheduled_workflow.take() {
            return self
                .run_scheduled_workflow(input, payload, block_tx, hook_abort_signal, user_cancel_requested)
                .await
                .map_err(TurnAborted::Failed);
        }
        self.sync_project_rule_advice();
        self.sync_role_notices();
        self.refresh_credentials_for_turn(&block_tx)
            .await
            .inspect_err(|_| self.clear_notice_mark())
            .map_err(TurnAborted::Failed)?;
        let origin = self.begin_task_continuity(input, &block_tx).await;
        self.runtime
            .set_hook_abort_signal(hook_abort_signal.clone());
        self.install_turn_stop(&hook_abort_signal);
        if let Some(mcp_state) = self.runtime.mcp_state.as_ref() {
            discover_pending_mcp_tools_in_background(
                mcp_state,
                self.runtime.api_client().tool_registry(),
            );
        }
        // 저장된 OAuth 토큰이 만료 버퍼 안이면 여기서 갱신한다. `build_live_client`
        // 가 bearer 를 복제해 가므로 그 **전**이어야 이번 턴이 새 토큰을 쓴다 —
        // 이 자리를 잃으면 긴 세션이 턴 도중 401 로 죽는다.
        let plan_began_ms = super::plan_execution::now_ms();
        let turn_setup = TurnHarness::setup_model_led_turn(&mut self.runtime, input, true);
        let named_effort = self.effort.and_then(Effort::level);
        let effort_band_ceiling = self.effort.and_then(Effort::band_ceiling);
        let live_client: Arc<dyn runtime::AsyncApiClient> = TurnHarness::build_live_client(
            &self.runtime,
            self.allowed_tools.clone(),
            thinking_config_for(self.effort),
            named_effort,
            effort_band_ceiling,
            Some(self.active_effort.clone()),
        );
        let restore_reactive_gate =
            TurnHarness::install_reactive_verify_gate_if_coding(input, &mut self.runtime);
        // Where this turn's messages begin, for the labels written at its end
        // (t-5806): everything the turn appends stands after this index.
        let turn_from = self
            .runtime
            .try_runtime()
            .map_or(0, |inner| inner.session().messages.len());
        let turn_message_from = self.runtime.session().first_message_index()
            .saturating_add(u32::try_from(turn_from).unwrap_or(u32::MAX));
        let mut installed = super::smart_runtime::install_smart_turn(
            &mut self.runtime,
            &self.cwd,
            &self.handle.id,
            self.allowed_tools.as_ref(),
            super::smart_runtime::SmartTurnInput {
                input,
                assessment: turn_setup.assessment,
                turn_effort: (named_effort, effort_band_ceiling),
                route_fact: &self.route_fact,
            },
        );
        installed.orchestration =
            host_orchestration_for(installed.orchestration, self.headless, tools::ledger_reachable());
        let (plan_turn, live_client) = self.prepare_measured_plan(
            input, &turn_setup, &installed, plan_began_ms, &block_tx, live_client,
        ).await;
        self.arm_turn_limits();
        self.begin_workspace_checkpoint();
        let mut host_turn = installed.host_turn();
        host_turn.applied = plan_turn.as_ref().and_then(|plan| plan.selected.as_ref());
        // 난이도가 넓다고 하면 호스트가 먼저 갈라 읽는다(`orchestration`): 결과는
        // 이 턴의 문맥에 앉고, 모델은 그 위에서 시작한다. 예산·출석 선언 뒤라
        // 헬퍼도 같은 한도를 받는다.
        let input = self
            .input_after_host_prelude(host_turn, &turn_setup, input, &block_tx, || {
                user_cancel_requested.load(Ordering::SeqCst) || hook_abort_signal.is_aborted()
            })
            .await;
        let model = plan_turn.as_ref().map_or_else(|| self.model.clone(), |plan| plan.model().to_string());
        let result = match self.runtime.runtime.as_mut() {
            Some(rt) => {
                let completed = if hook_abort_signal.is_aborted() {
                    None
                } else {
                    until_aborted(
                        Box::pin(drive_render_stream(
                            rt,
                            live_client,
                            input,
                            images,
                            &model,
                            block_tx,
                            prompter,
                        )),
                        &hook_abort_signal,
                    )
                    .await
                };
                resolve_turn_drive_result(rt, completed, &hook_abort_signal, &user_cancel_requested)
            }
            None => Err(TurnAborted::Failed("runtime not available".to_string())),
        };
        self.finish_workspace_checkpoint(turn_message_from);
        TurnHarness::restore_deep_gate(&mut self.runtime, restore_reactive_gate);
        // The Jev seats' labels for this turn (t-5806): whether the route the
        // routing seat took part in stood, and whether the note the recall
        // seat put first was read. Judged on what is already in memory — the
        // switch the observer saw, and the messages this turn appended — and
        // not on a cancelled turn, which says nothing about either.
        let aborted = matches!(&result, Err(TurnAborted::UserCancelled))
            || (result.is_err() && hook_abort_signal.is_aborted());
        self.label_jev_seats(installed.route_watch.taken(), turn_from, aborted);
        if let Some(plan) = plan_turn {
            let plan_result = result
                .as_ref()
                .map(Clone::clone)
                .map_err(TurnAborted::to_string);
            plan.finish(&self.cwd, &self.handle.id, &plan_result);
        }
        self.clear_notice_mark();
        self.end_task_continuity(origin, matches!(&result, Err(TurnAborted::UserCancelled)));
        let mut summary = result?;
        self.persist().map_err(|error| TurnAborted::Failed(error.to_string()))?;
        if let Some(inner) = self.runtime.try_runtime() {
            let (iterations, tokens) = inner.invocation_usage();
            if let Some(iterations) = iterations { summary.iterations = iterations; }
            if let Some(tokens) = tokens { summary.turn_output_tokens = summary.turn_output_tokens.max(tokens); }
        }
        self.invocation.record(&summary).map_err(TurnAborted::Failed)?;
        if let Some(schema) = &self.invocation.schema {
            let answer = summary.assistant_messages.last().map(|message| message.blocks.iter().filter_map(|block| match block {
                core_types::ContentBlock::Text { text } => Some(text.as_str()), _ => None,
            }).collect::<String>()).unwrap_or_default();
            schema.validate(&answer).map_err(TurnAborted::Failed)?;
        }
        Ok(summary)
    }

    async fn run_scheduled_workflow(
        &mut self, notice: &str, payload: serde_json::Value,
        blocks: tokio::sync::mpsc::Sender<RenderBlock>, stop: HookAbortSignal,
        cancelled: Arc<AtomicBool>,
    ) -> Result<runtime::TurnSummary, String> {
        self.last_scheduled_workflow_status = None;
        self.runtime.set_hook_abort_signal(stop.clone());
        self.install_turn_stop(&stop);
        self.arm_turn_limits();
        let budget = self.autonomy.status().budget;
        let remaining = budget.max_output_tokens.saturating_sub(budget.output_tokens);
        if remaining == 0 { return Err("scheduled graph: session token budget exhausted".to_string()); }
        if let Some(cap) = payload.pointer("/spec/budget/max_output_tokens").and_then(serde_json::Value::as_u64) {
            if cap > remaining {
                return Err("scheduled graph exceeds the remaining session token budget".to_string());
            }
        }
        let remaining_ms = budget.max_wall_clock_secs.saturating_mul(1000).saturating_sub(budget.active_millis);
        let timeout = std::time::Duration::from_millis(remaining_ms);
        let registry = self.runtime.tool_executor()
            .scheduled_workflow_registry(self.runtime.host_permission_enforcer()).map_err(|e| e.to_string())?;
        self.runtime.session_mut().push_user_text(notice).map_err(|e| e.to_string())?;
        self.persist().map_err(|e| e.to_string())?;
        let result = super::scheduled_workflow::run(registry, payload, blocks.clone(), stop, cancelled, timeout).await;
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                let reason = "scheduled graph outcome or cost is unknown; automatic execution stopped";
                self.autonomy.block(reason).map_err(|persist| format!("{error}; {reason}; {persist}"))?;
                return Err(error);
            }
        };
        if result.status == "blocked" {
            // A blocked graph can retain an in-flight agent or an uncertain
            // effect. A fresh cron-slot id must not turn that into a retry.
            let _ = self.autonomy.block("scheduled graph requires reconciliation; automatic execution stopped");
        }
        self.last_scheduled_workflow_status = Some(result.status);
        let saved = (|| -> Result<(), String> {
            for message in &result.summary.assistant_messages {
                self.runtime.session_mut().push_message(message.clone()).map_err(|e| e.to_string())?;
            }
            self.persist().map_err(|e| e.to_string())
        })();
        if let Err(error) = saved {
            // The work already ran: its known spend must still reach the shared
            // budget even when the transcript cannot be saved.
            let reason = "scheduled graph transcript could not be saved; automatic execution stopped";
            let _ = self.autonomy.block(reason);
            let _ = blocks.send(RenderBlock::System {
                id: runtime::message_stream::BlockIdGen::default().next(),
                level: runtime::message_stream::SystemLevel::Warn,
                text: format!("{reason}: {error}"),
            }).await;
        }
        Ok(result.summary)
    }

    /// The turn ended: tell the person's work how — run out, stopped by the
    /// person (`cancelled`), or interrupted to send the words they typed
    /// while it ran (the scaffold's `interrupt_to_send`).
    fn end_task_continuity(&mut self, origin: TurnOrigin, cancelled: bool) {
        self.continuity
            .end_turn(origin, TurnEnd::of(cancelled, self.send_words.take()));
    }

    /// The flag a turn's interrupt raises when it sends the person's waiting
    /// words, lowered for this turn.
    pub(crate) fn send_words_for_turn(&self) -> SendWords {
        self.send_words.for_turn()
    }

    /// Mark the next turn as opened by the window's mail notice (t-75726):
    /// its input is recorded with `origin: notice`, its start frame says so,
    /// and the continuity reminder does not take it for the person's words.
    pub(crate) fn mark_notice_turn(&mut self) {
        if let Some(inner) = self.runtime.try_runtime_mut() {
            inner
                .session_mut()
                .mark_next_user_origin(core_types::session::MessageOrigin::Notice);
        }
    }

    /// Whether the next turn is the window's notice ([`Self::mark_notice_turn`]).
    pub(crate) fn notice_marked(&self) -> bool {
        self.runtime
            .try_runtime()
            .is_some_and(|inner| inner.session().next_user_origin().is_some())
    }

    /// Drop a notice mark no input took, so it cannot pass to the person's
    /// next words.
    fn clear_notice_mark(&mut self) {
        if let Some(inner) = self.runtime.try_runtime_mut() {
            inner.session_mut().clear_next_user_origin();
        }
    }

    /// Who this turn's input is from, and what the model is told on the way
    /// in about the person's unfinished work (t-72017): the window's mail
    /// line goes back to it after the mail, a question between turns is
    /// answered and the work goes on. The screen's one line — why held work
    /// stays held — goes out before the turn's first block. With no runtime
    /// the turn cannot run, and nothing is recorded of it.
    async fn begin_task_continuity(
        &mut self,
        input: &str,
        block_tx: &tokio::sync::mpsc::Sender<RenderBlock>,
    ) -> TurnOrigin {
        let (origin, held) = {
            let Some(inner) = self.runtime.try_runtime_mut() else {
                return TurnOrigin::HostNotice;
            };
            let autonomy = &self.autonomy;
            self.continuity.begin_turn(inner, input, &self.cwd, |label| {
                super::task_continuity::controller_standing(autonomy, label)
            })
        };
        if let Some(text) = held {
            let _ = block_tx
                .send(RenderBlock::System {
                    id: runtime::message_stream::BlockIdGen::default().next(),
                    level: runtime::message_stream::SystemLevel::Info,
                    text,
                })
                .await;
        }
        origin
    }

    async fn prepare_measured_plan(
        &mut self,
        input: &str,
        setup: &super::turn_harness::TurnSetup,
        installed: &super::smart_runtime::SmartTurnInstalled,
        began_ms: u64,
        block_tx: &tokio::sync::mpsc::Sender<RenderBlock>,
        mut live_client: Arc<dyn runtime::AsyncApiClient>,
    ) -> (Option<super::plan_execution::PlanTurn>, Arc<dyn runtime::AsyncApiClient>) {
        let mut plan_turn = installed.plan_shadow.as_ref().and_then(|shadow| {
            super::plan_execution::PlanTurn::begin(&mut self.runtime, &super::plan_execution::PlanStart {
                shadow, setup, input, session: &self.handle.id, began_ms,
                pinned_model: matches!(self.model_selection, super::plan_execution::ModelSelection::Pinned),
                prelude: tools::decide_host_prelude(installed.orchestration, setup.assessment,
                    setup.orchestration, runtime::subagent_panes::nested()),
            })
        });
        if let Some(plan) = plan_turn.as_mut() {
            if let Some(client) = plan.client(&self.runtime, &self.handle.id, self.allowed_tools.clone()) {
                live_client = client;
                installed.route_watch.plan_applied();
                if let Some(inner) = self.runtime.try_runtime_mut() {
                    inner.set_step_effort(None);
                    inner.set_exec_contract(None);
                }
                let _ = block_tx.send(RenderBlock::System {
                    id: runtime::message_stream::BlockIdGen::default().next(),
                    level: runtime::message_stream::SystemLevel::Info,
                    text: format!("plan · measured objective-checked route: {}", plan.model()),
                }).await;
            }
        }
        (plan_turn, live_client)
    }

    /// Who stops this turn if it does not stop itself, and what cuts a tool
    /// that will not end — armed every turn, because the runtime is rebuilt
    /// on a model or permission switch and takes the last turn's copies with
    /// it. Its own method so the turn's body stays readable (clippy's line
    /// budget), not because any of it is reused.
    fn arm_turn_limits(&mut self) {
    self.apply_invocation_context();
    if let Some(inner) = self.runtime.try_runtime_mut() {
        // Who stops this turn if it does not stop itself. A person at the
        // keyboard has Esc — the one breaker Claude Code and Codex run
        // with — so their turn sets no clock and no token cap unless the
        // env names one. A headless run, or an autonomous turn the goal
        // controller or the window drives, has nobody to press it and
        // keeps the safety net.
        let attendance = if self.headless || inner.is_autonomous_surface() {
            runtime::Attendance::Unattended
        } else {
            runtime::Attendance::Attended
        };
        inner.set_attendance(attendance);
        // Pipe output is the caller's answer, even though this host streams.
        inner.set_streaming_promise_check_enabled(!self.headless);
        // And for the parts of the process with no runtime to ask — the
        // caps a spawned helper is given on its own thread.
        runtime::declare_attendance(attendance);
        let (deadline, output_budget, input_budget) = runtime::env_turn_budgets(attendance);
        match deadline {
            Some(budget) => inner.set_deadline(std::time::Instant::now() + budget),
            None => inner.clear_deadline(),
        }
        let output_budget = match (output_budget, self.invocation.max_output_tokens) {
            (Some(default), Some(max)) => Some(default.min(max.saturating_sub(self.invocation.used_output_tokens))),
            (None, Some(max)) => Some(max.saturating_sub(self.invocation.used_output_tokens)),
            (existing, None) => existing,
        };
        inner.set_invocation_limits(
            self.invocation.max_turns.map(|max| max.saturating_sub(self.invocation.used_turns)),
            self.invocation.max_output_tokens.map(|max| max.saturating_sub(self.invocation.used_output_tokens)),
        );
        if let Some(max) = self.invocation.max_turns { inner.set_max_iterations(max.saturating_sub(self.invocation.used_turns)); }
        inner.set_turn_output_token_budget(output_budget);
        inner.set_turn_input_token_budget(input_budget);
        // Arm the progress-gated deadline extension.
        //
        // The policy, its defaults (2 pushes of 30 minutes) and its env
        // overrides all existed, and the turn loop's consumer is careful —
        // it extends only on FRESH progress (reads and probes do not
        // count), caps the count, and says so on screen. Nothing ever
        // armed it, so `deadline_extension` stayed `None` and the blunt
        // 60-minute cut its own comment blames for "interrupting the
        // legitimate long audit or deploy pipeline" was still the whole
        // policy.
        //
        // Here, beside the deadline it extends, and re-read every turn for
        // the same reason `set_deadline` is: an env change takes effect on
        // the next turn rather than at next launch. With nothing named the
        // deadline is a quiet window pushed on for as long as the turn keeps
        // showing progress; a deadline the environment names is a wall
        // (t-12076).
        //
        // Only this host. A spawned sub-agent keeps its deadline as a hard
        // straggler bound — nobody is watching it to notice a grind.
        inner.set_deadline_extension(runtime::env_deadline_extension());
        // 도는 도구를 끊는 신호를 심는다.
        //
        // 런타임은 이걸 `await_cancellable_tool_dispatch` 의 `select!` 두
        // 팔 중 하나로 지켜보고 있었다: 도구 완료 아니면 이 신호. 그런데
        // 아무도 신호를 쥔 적이 없어서, 도구가 떠 있는 동안 Esc 가 세우는
        // 깃발 둘(`hook_abort`·`cancel`)을 그 select 는 읽지 않았다 —
        // 화면엔 "interrupted" 가 찍히고 턴은 계속 돌았다. 물린 MCP·bash
        // 호출이면 영영.
        //
        // 예산 옆에서 매 턴 다시 심는 이유는 `set_deadline` 과 같다: 이
        // 런타임은 모델·권한 전환에 다시 세워지고, 그때 심어둔 사본은
        // 함께 사라진다.
        inner.set_tool_cancel_signal(self.tool_cancel.clone());
    }    }

    /// Write the routing and recall seats' `agreed` marks for the turn that
    /// just ended: the route stood unless `unseated` says which door moved
    /// the wire, and the recall's first note was read or cited — as the
    /// runtime told the recall seat while the turn went (t-6264), not as the
    /// transcript holds it now. The other seats read the messages from
    /// `turn_from` on. A session compaction may have shrunk the transcript
    /// under that index; the turn is then read from its own user message,
    /// the last one the session holds.
    fn label_jev_seats(&self, unseated: Option<runtime::SwitchTrigger>, turn_from: usize, cancelled: bool) {
        let Some(inner) = self.runtime.try_runtime() else {
            return;
        };
        if let Some(advice) = tools::pending_project_rule_advice(&self.cwd, &self.handle.id,
            zerocode_core::jev::project_rules::ADVICE_CHAR_CAP) {
            if project_rule_advice_persisted(inner.session(), &advice.key) {
                tools::project_rule_advice_delivered(&self.cwd, &self.handle.id, &advice);
            }
        }
        let attempt = inner.attempt().to_string();
        if cancelled {
            let _ = tools::note_recall_read(&self.cwd, &attempt, true);
            let _ = tools::note_compaction_reread(&self.cwd, None);
            let _ = tools::note_patch_review_turn(&self.cwd, None);
            // A turn the person stopped stops the commands it ran (t-6348).
            let _ = tools::note_tool_guard_turn(&self.cwd, &inner.session().session_id, None);
            return;
        }
        let messages = Arc::clone(&inner.session().messages);
        let from = if turn_from <= messages.len() {
            turn_from
        } else {
            messages
                .iter()
                .rposition(|message| message.role == core_types::MessageRole::User)
                .unwrap_or(0)
        };
        // Whether a row was written is the ledger's business, not the turn's.
        // The routing seat's label reads what the turn did (t-6346).
        let _ = tools::note_route_followed(&self.cwd, &attempt, unseated, Some(&messages[from..]));
        let _ = tools::note_recall_read(&self.cwd, &attempt, false);
        // And the compaction seat's: whether a block a compaction dropped was
        // read again inside its window (t-6039).
        let _ = tools::note_compaction_reread(&self.cwd, Some(&messages[from..]));
        // And the patch review seat's: whether a patch's lines were edited
        // again, or a check ran green after the turn's last edit (t-6203).
        let _ = tools::note_patch_review_turn(&self.cwd, Some(&messages[from..]));
        // And the tool guards': what became of each guarded command, and
        // whether the next step carried out a guarded text (t-6348).
        let _ = tools::note_tool_guard_turn(&self.cwd, &inner.session().session_id, Some(&messages[from..]));
        tools::note_project_rule_turn(&self.cwd, &self.handle.id, &attempt, &messages[from..]);
    }

    /// The role notices, kept in step with the settings at each turn: a change
    /// since the model last heard is told once, and a notice it has heard
    /// stops riding the requests after (review t-147804, 8).
    fn sync_role_notices(&mut self) {
        let advisor_on = self.advisor_told();
        let helper = self.helper_model();
        if let Some(inner) = self.runtime.try_runtime_mut() {
            sync_advisor_notice(inner, advisor_on);
            let line = runtime::delegation_first_line(helper.as_ref().map(crate::conversation_support::helper_spelling).as_deref());
            sync_helper_notice(inner, &line);
        }
    }

    fn sync_project_rule_advice(&mut self) {
        const PREFIX: &str = "[zo:project-rules:";
        let advice = tools::pending_project_rule_advice(&self.cwd, &self.handle.id,
            zerocode_core::jev::project_rules::ADVICE_CHAR_CAP);
        let Some(inner) = self.runtime.try_runtime_mut() else { return; };
        // A revoked mode/source removes an unsent transient note immediately.
        inner.replace_transient_system_reminder_by_prefix(PREFIX, None);
        if let Some(advice) = advice {
            if project_rule_advice_persisted(inner.session(), &advice.key) {
                tools::project_rule_advice_delivered(&self.cwd, &self.handle.id, &advice);
            } else {
                let prefix = format!("{PREFIX}{}]", advice.key);
                inner.install_reminder_until_persisted(&prefix, Some(&advice.text));
            }
        }
    }

    /// 턴 후 영속 — 메시지는 이미 append 됐고, 헤더/압축 변경만 스냅샷.
    pub fn persist(&self) -> Result<(), Box<dyn std::error::Error>> {
        let session = self.runtime.session();
        session.persist_appended_state_to_path(&self.handle.path)?;
        refresh_atif(session);
        Ok(())
    }

    /// `/rewind turn`: drop the last finished turn (the prompt and every
    /// reply, tool round and tool result after it). `Session::rewind_turns`
    /// saves the transcript itself — the session is always bound to its file
    /// at open — so nothing is written twice here.
    pub fn rewind_last_turn(&mut self) -> Result<RewindTurn, Box<dyn std::error::Error>> {
        let runtime = self
            .runtime
            .try_runtime_mut()
            .ok_or_else(|| std::io::Error::other("runtime not available"))?;
        let snapshot = runtime.session();
        let boundary = snapshot.messages.iter().rposition(core_types::session::ConversationMessage::is_user_prompt)
            .and_then(|at| u32::try_from(at).ok())
            .map(|at| snapshot.first_message_index().saturating_add(at));
        if let Some(from) = boundary {
            let mut preview = snapshot.fork(None);
            if preview.rewind_turns(1) > 0 {
                runtime.tool_executor().tool_registry().context().retire_workspace_checkpoint_messages(from)?;
            }
        }
        let removed = runtime.rewind_turns(1);
        if removed > 0 {
            refresh_atif(runtime.session());
            return Ok(RewindTurn::Removed(removed));
        }
        // Zero removed has three causes, told apart by the tail: no turn at
        // all, a System record that stops the walk (a compaction summary, a
        // model-handoff note, a recorded process event), or a save that lost
        // to a newer writer, which `rewind_turns` rolls back and reports as 0.
        let messages = &runtime.session().messages;
        Ok(match messages.last() {
            None => RewindTurn::Empty,
            Some(last)
                if last.role == runtime::MessageRole::System && !last.is_reminder_annotation() =>
            {
                RewindTurn::Blocked
            }
            Some(_) => RewindTurn::NotSaved,
        })
    }

    /// `/rewind` and `/rewind N [force]`: the guarded-file-write checkpoints
    /// the file tools record — list them or restore the files to before one.
    /// A restore that changed files leaves a reminder in the conversation, so
    /// the model's next request says the earlier edits are gone.
    pub fn workspace_rewind_report(
        &mut self,
        action: &commands::WorkspaceRewindAction,
    ) -> Result<String, String> {
        let Some(runtime) = self.runtime.try_runtime_mut() else {
            return Err("runtime is not available".to_string());
        };
        let context = runtime.tool_executor().tool_registry().context();
        let (report, restored) = match action {
            commands::WorkspaceRewindAction::List => (
                tools::render_workspace_checkpoint_list(&context.workspace_checkpoints()),
                None,
            ),
            commands::WorkspaceRewindAction::Restore { turn_index, force } => {
                let summary = context
                    .restore_workspace_to_before(*turn_index, *force)
                    .map_err(|error| error.to_string())?;
                let changed = summary.restored.len() + summary.deleted.len();
                (
                    tools::render_workspace_restore_summary(&summary),
                    (changed > 0).then_some((*turn_index, changed)),
                )
            }
        };
        if let Some((turn_index, changed)) = restored {
            runtime.reset_surface_repetition_state();
            let text = crate::tui::strings::workspace_restored_reminder(turn_index, changed);
            let message = runtime::ConversationMessage {
                role: runtime::MessageRole::System,
                blocks: vec![runtime::ContentBlock::Text { text }],
                usage: None,
                thought_signature: None,
                reasoning_replay: None,
                model: None,
                updated_at_ms: None,
                decline: None,
                origin: None,
            };
            if let Err(error) = runtime.session_mut().push_message(message) {
                eprintln!("zo: could not record the workspace rewind ({error})");
            }
        }
        Ok(report)
    }

    /// Open this turn's file-edit checkpoint. Nothing in the file tools opens
    /// one — they only record into an open checkpoint — so without this
    /// `/rewind` would list nothing, ever (t-19459).
    fn begin_workspace_checkpoint(&mut self) {
        if self.invocation.review { return; }
        if let Some(runtime) = self.runtime.try_runtime_mut() {
            let turn = runtime
                .session()
                .messages
                .iter()
                .filter(|message| message.is_user_prompt())
                .count()
                .saturating_add(1);
            runtime
                .tool_executor()
                .tool_registry()
                .context()
                .begin_workspace_checkpoint(turn);
        }
    }

    /// Seal the checkpoint [`Self::begin_workspace_checkpoint`] opened: a turn
    /// that wrote nothing leaves none.
    fn finish_workspace_checkpoint(&mut self, turn_message_from: u32) {
        if let Some(runtime) = self.runtime.try_runtime_mut() {
            let session = runtime.session();
            // If this turn's original prompt was already evicted, leave the
            // checkpoint unbound rather than attach it to a later steer.
            let anchor = (session.first_message_index() <= turn_message_from).then(|| {
                session.messages.iter().enumerate().find_map(|(at, message)| {
                    let index = session.first_message_index().saturating_add(u32::try_from(at).ok()?);
                    (index >= turn_message_from && message.is_user_prompt()).then_some(index)
                })
            }).flatten();
            if let Some(index) = anchor {
                let end = session.first_message_index().saturating_add(u32::try_from(session.messages.len()).unwrap_or(u32::MAX));
                runtime.tool_executor().tool_registry().context().bind_workspace_checkpoint_message(index, end);
            }
            if let Err(error) = runtime
                .tool_executor()
                .tool_registry()
                .context()
                .finish_workspace_checkpoint()
            {
                eprintln!("zo: could not seal the turn's file checkpoint ({error})");
            }
        }
    }

    /// Give a freshly opened chat the optional display name accepted by
    /// Codex's `/new <name>` and `/clear <name>` forms.
    pub fn set_name(&mut self, name: &str) -> Result<(), Box<dyn std::error::Error>> {
        crate::session_cli::validate_name(name)?;
        let name = name.trim();
        let runtime = self
            .runtime
            .try_runtime_mut()
            .ok_or_else(|| std::io::Error::other("runtime not available"))?;
        let previous = runtime.session().name.clone();
        runtime.session_mut().name = Some(name.to_string());
        if let Err(error) = self.persist() {
            if let Some(runtime) = self.runtime.try_runtime_mut() { runtime.session_mut().name = previous; }
            return Err(error);
        }
        Ok(())
    }

    /// Fork the in-memory conversation into independent managed persistence.
    pub fn fork(&self, name: Option<&str>) -> Result<PathBuf, String> {
        crate::session_cli::fork_session(self.runtime.session(), &self.handle.path, name, &self.cwd)
    }

    pub fn export(&self, destination: &Path) -> Result<(), String> {
        crate::session_cli::export(self.runtime.session(), destination)
    }

    pub fn fire_session_start(&self) {
        // 사용량 프로브를 한 번 깨운다. 배경으로 돌고 결과는 엔진 슬롯에 앉으므로
        // 부팅은 이것을 기다리지 않는다 — 첫 `/status` 가 빈 카드 대신 측정값을
        // 만나는 것이 목적이다.
        //
        // `open` 이 아니라 여기인 이유: `main` 은 tokio 런타임을 **세션을 연
        // 뒤에** 세운다(런타임 빌드가 ambient 런타임 안에서 패닉하기 때문). 프로브
        // 예약은 현재 런타임 핸들이 없으면 조용히 자기 요청을 버리므로, `open`
        // 에서 부른 것은 한 번도 나가지 않았을 것이다. 두 프런트엔드가 다 런타임
        // 안에서 부르는 지점이 이 훅이다.
        crate::usage::refresh_soon();
        let payload = serde_json::json!({
            "source": if self.resumed { "resume" } else { "startup" },
            "cwd": self.cwd.to_string_lossy(),
            "session_id": self.handle.id,
        });
        self.runtime
            .fire_session_start_hook(&payload);
    }

    pub fn fire_session_end(&mut self, reason: &str) {
        // The process-global completion producer may be re-registered by a
        // `/resume` in this same process. Retire only this conversation's
        // delivery claims before that next consumer can interpret a late
        // worker stop as its own follow-up turn; workers/store entries remain.
        let _ = tools::clear_background_completion_marks_for_session(&self.registry, &self.handle.id);
        let granted_rules = self
            .runtime
            .runtime
            .as_mut()
            .map(ConversationRuntime::take_granted_permission_rules)
            .unwrap_or_default();
        let _ = runtime::persist_allow_always_rules(&runtime::default_config_home(), &self.cwd, &granted_rules);

        if let Some(runtime) = self.runtime.try_runtime_mut() {
            if let Err(error) = super::process_lifecycle::record_session_end(
                runtime.session_mut(),
                &self.handle.id,
                reason,
            ) {
                eprintln!("zo: could not record session exit reason={reason}: {error}");
            }
        }

        let payload = serde_json::json!({
            "session_id": self.handle.id,
            "reason": reason,
        });
        self.runtime
            .fire_lifecycle_hook(HookEvent::SessionEnd, &payload);
    }

    /// Persist a recoverable host failure without turning it into model
    /// context on a later resume.
    pub(crate) fn record_process_event(&mut self, kind: &str, reason: &str) {
        let Some(runtime) = self.runtime.try_runtime_mut() else {
            eprintln!("zo: process event kind={kind} could not be recorded (runtime unavailable)");
            return;
        };
        if let Err(error) = super::process_lifecycle::record_event(
            runtime.session_mut(),
            &self.handle.id,
            kind,
            reason,
        ) {
            eprintln!("zo: could not record process event kind={kind}: {error}");
        }
    }

    /// `/model` — 같은 세션을 들고 런타임을 재빌드한다(제공자 클라이언트가
    /// 모델에 묶여 있어 라이브 교체가 불가능하다).
    pub fn set_model(&mut self, model: &str) -> Result<(), Box<dyn std::error::Error>> {
        self.apply_selection_update(model, self.effort, self.helper_model(), None, self.selection_scope, true, false, false)
    }

    /// The session's helper model for delegated work (`helperModel`), if one is set.
    pub(crate) fn helper_model(&self) -> Option<tools::HelperModel> {
        self.runtime.tool_executor().tool_registry().context().helper_model()
    }

    /// The advisor model an `Advisor` call asks (`advisorModel`), if one is set.
    pub(crate) fn advisor_model(&self) -> Option<tools::HelperModel> {
        self.runtime.tool_executor().tool_registry().context().advisor_model()
    }

    /// The advisor set, where this session's tool list reaches it
    /// (`conversation_support::advisor_told`).
    fn advisor_told(&self) -> bool {
        let denied = self.runtime.tool_executor().tool_registry().disabled_tool_names();
        let offer = tools::ToolOffer::new(self.allowed_tools.as_ref(), Some(&denied));
        crate::conversation_support::advisor_told(self.advisor_model().is_some(), offer)
    }

    pub(crate) fn helpers_available(&self) -> bool {
        if self.disable_spawn_family { return false; }
        let denied = self.runtime.tool_executor().tool_registry().disabled_tool_names();
        tools::ToolOffer::new(self.allowed_tools.as_ref(), Some(&denied)).reaches_delegation()
    }

    pub(crate) fn apply_model_setup(&mut self, choice: &ModelSetup) -> Result<(), Box<dyn std::error::Error>> {
        self.apply_selection_update(
            &choice.model,
            Some(choice.effort),
            choice.helper.clone(),
            choice.advisor.as_ref(),
            choice.scope,
            choice.chose_lead,
            choice.chose_helper,
            choice.chose_advisor,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_selection_update(
        &mut self,
        model: &str,
        effort: Option<Effort>,
        helper: Option<tools::HelperModel>,
        advisor: Option<&tools::HelperModel>,
        scope: SelectionScope,
        chose_lead: bool,
        chose_helper: bool,
        chose_advisor: bool,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let model = crate::cli_args::resolve_model_alias(model);
        // Effort is applied when the next turn builds its live client. A
        // helper/advisor-only change also needs no new provider or transcript clone.
        if chose_lead {
            if self.model != model || self.runtime.api_client().model() != model {
                self.rebuild_for_model(model, effort)?;
            }
            self.model_selection = super::plan_execution::ModelSelection::Pinned;
            self.effort = effort;
            if let Some(inner) = self.runtime.try_runtime() {
                inner.tool_executor().tool_registry().context().set_person_model_pin(Some(self.model.as_str()));
            }
        }
        self.selection_scope = scope;
        if chose_helper {
            self.runtime.tool_executor().tool_registry().context().set_helper_model(helper);
        }
        if chose_advisor {
            if let Some(inner) = self.runtime.try_runtime_mut() {
                inner.tool_executor().tool_registry().context().set_advisor_model(advisor.cloned());
            }
            let told = self.advisor_told();
            if let Some(inner) = self.runtime.try_runtime_mut() {
                sync_advisor_notice(inner, told);
            }
        }
        self.publish_selection();
        let lead = if chose_lead {
            crate::preferences::LeadPreference::ModelAndEffort(
                self.model.as_str(),
                self.effort.unwrap_or(DEFAULT_EFFORT),
            )
        } else {
            crate::preferences::LeadPreference::Preserve
        };
        self.persist_selection(lead, chose_helper, chose_advisor).map_err(|error| std::io::Error::other(
            format!("selection active; could not save model preferences: {error}"),
        ))?;
        self.persist()
    }

    fn rebuild_for_model(&mut self, model: String, effort: Option<Effort>) -> Result<(), Box<dyn std::error::Error>> {
        // The person's switch, scored the way any other switch is: what the
        // scorer would have done from here and what the new model rewrites.
        // Log-only, and before the runtime it reads is rebuilt.
        super::smart_runtime::record_person_model_switch(
            &self.runtime,
            &self.cwd,
            &self.handle.id,
            &model,
            (
                effort.and_then(Effort::level),
                effort.and_then(Effort::band_ceiling),
            ),
        );
        let mut system_prompt = self.system_prompt.clone();
        runtime::retarget_prompt_model(&mut system_prompt, &model);
        let session = self.runtime.session().clone();
        let handoff = runtime::model_handoff_notice(&self.model, &model);
        let had_goal_reminder = session_has_goal_reminder(&session);
        let mut new_runtime = build_runtime(
            &self.cwd,
            self.mcp_config.as_ref(),
            session,
            &self.handle.id,
            model.clone(),
            system_prompt.clone(),
            self.allowed_tools.clone(),
            self.permission_mode,
            thinking_config_for(effort),
            effort.and_then(Effort::level),
            effort.and_then(Effort::band_ceiling),
            self.tasks.as_ref().clone(),
            self.remote_mcp.clone(),
        )?;
        install_agent_registry(&new_runtime, &self.registry);
        if let Some(inner) = new_runtime.try_runtime_mut() {
            inner.set_hook_session_context(self.handle.id.clone(), Some(self.handle.path.clone()));
        }
        new_runtime.set_autonomous_surface(false);
        apply_active_model(&mut new_runtime, &model);
        sync_goal_reminder(
            &mut new_runtime,
            self.autonomy.goal.reminder_state(),
            had_goal_reminder,
        );
        self.replace_runtime(new_runtime)?;
        install_fork_source(&self.runtime, self.allowed_tools.as_ref());
        runtime::model_discovery::note_selected(&model);
        self.model = model;
        self.system_prompt = system_prompt;
        // Only put a handoff in the saved history after the provider changed.
        if let Some(note) = handoff {
            if let Err(error) = self.runtime.session_mut().push_message(runtime::ConversationMessage {
                role: runtime::MessageRole::System,
                blocks: vec![runtime::ContentBlock::Text { text: note }],
                usage: None, thought_signature: None, reasoning_replay: None, model: None,
                updated_at_ms: None, decline: None, origin: None,
            }) {
                eprintln!("zo: could not record the model handoff ({error})");
            }
        }
        Ok(())
    }

    /// The shared cell the tool registry reads for the session's permission
    /// mode.
    ///
    /// The screen keeps a clone so a mode change reaches a **running** turn.
    /// The turn owns the session (and with it the approval policy, which needs
    /// `&mut`), but this cell lives behind an `Arc` that every registry clone
    /// shares — so widening the mode mid-turn immediately lifts the file-tool
    /// workspace boundary even though the approval policy itself only swaps
    /// when the turn ends. Two seams, and only one of them is live; the screen
    /// says so rather than implying the whole switch landed.
    #[must_use]
    pub fn permission_cell(&self) -> std::sync::Arc<std::sync::Mutex<Option<PermissionMode>>> {
        std::sync::Arc::clone(
            &self
                .runtime
                .api_client()
                .tool_registry()
                .context()
                .session_permission_mode,
        )
    }

    /// `/permissions` — 라이브 전환(재빌드 없음).
    pub fn set_permission_mode(&mut self, mode: PermissionMode) {
        if let Some(inner) = self.runtime.try_runtime_mut() {
            inner.set_active_permission_mode(mode);
        }
        self.permission_mode = mode;
    }

    /// `/goal` command surface. Goal text is mirrored into the runtime session
    /// header after every mutation; the controller sidecar owns only progress.
    pub fn goal_command(&mut self, raw: &str) -> Result<GoalCommandResult, String> {
        let first = raw.split_whitespace().next().unwrap_or_default();
        let fingerprint = matches!(first, "verify" | "check")
            .then(|| crate::goal::workspace_fingerprint(&self.cwd).ok())
            .flatten();
        let mut result = self.autonomy.goal.apply(raw, fingerprint.as_deref())?;
        if result.armed {
            self.autonomy
                .renew_session_budget()
                .map_err(|error| error.to_string())?;
        }
        if result.started {
            let writes = crate::autonomy::run_writes_note(
                self.autonomy.goal.allows_writes(),
                self.permission_mode,
            );
            result.notice = format!("{} · {writes}", result.notice);
        }
        if let Some(inner) = self.runtime.try_runtime_mut() {
            inner.set_session_goal(self.autonomy.goal.objective().map(str::to_string));
        }
        self.sync_goal_reminder();
        self.persist().map_err(|error| error.to_string())?;
        Ok(result)
    }

    #[must_use]
    pub fn goal_status_report(&self) -> String {
        self.autonomy.goal.status_report()
    }

    #[must_use]
    pub fn goal_running(&self) -> bool {
        self.autonomy.goal.is_running()
    }

    pub fn dispatch_goal_turn(&mut self) -> Result<Option<GoalTurn>, String> {
        if let Some(reason) = self.autonomy.exhaustion() {
            self.autonomy.goal.pause_for_session_limit(&reason)?;
            self.autonomy.loops.pause_for_session_limit(&reason)?;
            self.sync_goal_reminder();
            return Ok(None);
        }
        let result = self.autonomy.goal.dispatch_next();
        if result.is_ok() {
            self.sync_goal_reminder();
        }
        if matches!(result, Ok(Some(_))) {
            self.continuity
                .unattended_dispatched(super::task_continuity::GOAL_LABEL.to_string());
        }
        result
    }

    #[must_use]
    pub fn expected_goal_gate<'a>(&'a self, turn: &'a GoalTurn) -> Option<&'a str> {
        self.autonomy.goal.expected_gate(turn)
    }

    pub fn record_goal_turn(
        &mut self,
        turn: &GoalTurn,
        report: GoalTurnReport,
    ) -> Result<String, String> {
        let usage = (report.output_tokens, report.active_millis);
        let mut result = self.autonomy.goal.record_turn(turn, report)?;
        self.autonomy
            .record_usage(usage.0, usage.1)
            .map_err(|error| error.to_string())?;
        if let Some(reason) = self.autonomy.exhaustion() {
            // A run still going stops here on the session's budget: its line
            // says so, not the status from a moment before (t-122771).
            let was_running = self.autonomy.goal.is_running();
            self.autonomy.goal.pause_for_session_limit(&reason)?;
            self.autonomy.loops.pause_for_session_limit(&reason)?;
            if let Some(line) = was_running.then(|| self.autonomy.goal.stop_line()).flatten() {
                result = line;
            }
        }
        self.sync_goal_reminder();
        Ok(result)
    }

    /// Why a paused goal stopped, for a dispatch that paused it without a
    /// turn ([`crate::goal::GoalController::stop_line`]).
    #[must_use]
    pub fn goal_stop_line(&self) -> Option<String> {
        self.autonomy.goal.stop_line()
    }

    pub fn loop_command(&mut self, raw: &str) -> Result<String, String> {
        let input = if raw.trim().is_empty() {
            "/loop".to_string()
        } else {
            format!("/loop {}", raw.trim())
        };
        let parsed = commands::SlashCommand::parse(&input).map_err(|error| error.to_string())?;
        let Some(commands::SlashCommand::Loop { command }) = parsed else {
            return Err("loop command did not parse as /loop".to_string());
        };
        let starts = matches!(
            command,
            commands::LoopCommand::StartFixedCount { .. }
                | commands::LoopCommand::StartDynamic { .. }
                | commands::LoopCommand::StartInterval { .. }
                | commands::LoopCommand::StartWatch { .. }
                | commands::LoopCommand::StartUntil { .. }
        );
        let notice = self.autonomy.loops.apply(command, now_unix_ms(), &self.cwd)?;
        Ok(
            if starts
                && self.autonomy.loops.newest_allows_writes() == Some(false)
                && crate::autonomy::run_is_held_below(self.permission_mode)
            {
                format!("{notice} · {}", crate::autonomy::READ_ONLY_RUN_NOTE)
            } else {
                notice
            },
        )
    }

    pub fn start_headless_loop(
        &mut self,
        trigger: crate::autonomy::scheduler::Trigger,
        prompt: String,
        max_runs: Option<u32>,
        allow_writes: bool,
    ) -> Result<String, String> {
        self.autonomy
            .loops
            .start_headless(trigger, prompt, max_runs, allow_writes, now_unix_ms())
    }

    #[must_use]
    pub fn headless_loop_state(
        &self,
        id: &str,
    ) -> Option<crate::autonomy::loops::HeadlessLoopState> {
        self.autonomy.loops.headless_state(id)
    }

    #[must_use]
    pub fn loop_iteration_status(
        &self,
        id: &str,
    ) -> Option<crate::autonomy::loops::LoopIterationStatus> {
        self.autonomy.loops.iteration_status(id)
    }

    #[must_use]
    pub fn loop_quiet_streak(&self, id: &str) -> Option<u32> {
        self.autonomy.loops.quiet_streak(id)
    }

    pub fn dispatch_loop_turn(&mut self) -> Result<Option<LoopTurn>, String> {
        self.adopt_wakeups()?;
        if let Some(reason) = self.autonomy.exhaustion() {
            self.autonomy.goal.pause_for_session_limit(&reason)?;
            self.autonomy.loops.pause_for_session_limit(&reason)?;
            return Ok(None);
        }
        let turn = self.autonomy.loops.dispatch_due(now_unix_ms(), &self.cwd)?;
        if let Some(turn) = &turn {
            self.continuity.unattended_dispatched(turn.id.clone());
        }
        Ok(turn)
    }

    /// The `ScheduleWakeup` records this session's tools wrote since the last
    /// sweep, consumed. One reader: the store's files are gone once returned.
    fn take_wakeup_records(&self) -> Vec<tools::wakeup_store::WakeupRecord> {
        tools::wakeup_store::take_for_session(&self.cwd, &self.handle.id)
    }

    /// Fold every pending wakeup record into the loop registry (arm, re-arm
    /// or stop the session's wakeup loop) and queue the notices.
    fn adopt_wakeups(&mut self) -> Result<(), String> {
        let records = self.take_wakeup_records();
        if records.is_empty() {
            return Ok(());
        }
        let notices = self.autonomy.loops.adopt_wakeups(&records, now_unix_ms())?;
        self.autonomy_notices.extend(notices);
        Ok(())
    }

    /// Words the scheduler queued since the last call — printed by the driver
    /// right after the dispatch or receipt that produced them.
    #[must_use]
    pub fn take_autonomy_notices(&mut self) -> Vec<String> {
        std::mem::take(&mut self.autonomy_notices)
    }

    #[must_use]
    pub fn expected_loop_gate<'a>(&'a self, turn: &'a LoopTurn) -> Option<&'a str> {
        self.autonomy.loops.expected_gate(turn)
    }

    pub fn record_loop_turn(
        &mut self,
        turn: &LoopTurn,
        mut receipt: TurnReceipt,
    ) -> Result<String, String> {
        // A wakeup loop's own iteration schedules itself through the records
        // it wrote; any other turn's records are adopted after it is recorded.
        let records = self.take_wakeup_records();
        let folded = self
            .autonomy
            .loops
            .fold_wakeups_into_receipt(turn, &mut receipt, &records);
        let usage = (receipt.output_tokens, receipt.active_millis);
        let result = self
            .autonomy
            .loops
            .record_turn(turn, receipt, now_unix_ms())?;
        if !folded && !records.is_empty() {
            let notices = self.autonomy.loops.adopt_wakeups(&records, now_unix_ms())?;
            self.autonomy_notices.extend(notices);
        }
        self.autonomy
            .record_usage(usage.0, usage.1)
            .map_err(|error| error.to_string())?;
        if let Some(reason) = self.autonomy.exhaustion() {
            self.autonomy.goal.pause_for_session_limit(&reason)?;
            self.autonomy.loops.pause_for_session_limit(&reason)?;
        }
        Ok(result)
    }

    /// The earliest moment any armed autonomous work is due: the goal, a
    /// loop, or a cron — the one clock both frontends sleep on.
    #[must_use]
    pub fn next_autonomy_wakeup(&self) -> Option<u64> {
        // An exhausted session budget refuses every cron turn, so a due cron
        // must not keep waking the loop to be refused again; the refusal is
        // said once, at the next dispatch a human turn triggers.
        let crons = self
            .autonomy
            .exhaustion()
            .is_none()
            .then(|| {
                self.cron_registry()
                    .and_then(|registry| crate::autonomy::crons::next_wakeup(&registry, now_unix_ms()))
            })
            .flatten();
        [
            self.autonomy.goal.next_wakeup(),
            self.autonomy.loops.next_wakeup(),
            crons,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// The cron registry the session's tools write — fetched from the live
    /// runtime each time, so a rebuild (`/model`, an account switch) cannot
    /// leave the scheduler reading a registry the tools no longer touch.
    fn cron_registry(&self) -> Option<runtime::team_cron_registry::CronRegistry> {
        self.runtime
            .runtime
            .as_ref()
            .map(|runtime| runtime.tool_executor().tool_registry().context().crons.clone())
    }

    /// The due cron whose run this session just recorded, as the turn to run.
    /// `Err` names a due cron the exhausted session budget refuses to run.
    pub fn dispatch_cron_turn(&mut self) -> Result<Option<CronTurn>, String> {
        let Some(registry) = self.cron_registry() else {
            return Ok(None);
        };
        let now = now_unix_ms();
        if let Some(reason) = self.autonomy.exhaustion() {
            self.autonomy.goal.pause_for_session_limit(&reason)?;
            self.autonomy.loops.pause_for_session_limit(&reason)?;
            return match crate::autonomy::crons::first_due(&registry, now) {
                Some(id) => Err(format!(
                    "{} {id} is due but {reason}; CronRunDue still enqueues it by hand",
                    crate::autonomy::crons::TURN_LABEL
                )),
                None => Ok(None),
            };
        }
        // Keep the registered spec byte-for-byte stable for graph recovery.
        // Refuse before claiming a slot when its declared bound cannot fit.
        let budget = self.autonomy.status().budget;
        let remaining = budget.max_output_tokens.saturating_sub(budget.output_tokens);
        if registry.due_at(now / 1000).iter().any(|due| due.entry.workflow.as_ref()
            .and_then(|input| input.pointer("/spec/budget/max_output_tokens"))
            .and_then(serde_json::Value::as_u64).is_some_and(|cap| cap > remaining)) {
            let reason = "scheduled graph exceeds the remaining session token budget";
            self.autonomy.block(reason).map_err(|error| error.to_string())?;
            return Err(reason.to_string());
        }
        let turn = crate::autonomy::crons::dispatch_due(&registry, now);
        if let Some(turn) = &turn {
            self.pending_scheduled_workflow.clone_from(&turn.workflow);
            self.continuity
                .unattended_dispatched(super::task_continuity::cron_label(&turn.id));
        }
        Ok(turn)
    }

    /// Charge a cron turn to the session budget and word its receipt.
    pub fn record_cron_turn(
        &mut self,
        turn: &CronTurn,
        receipt: &TurnReceipt,
    ) -> Result<String, String> {
        self.autonomy
            .record_usage(receipt.output_tokens, receipt.active_millis)
            .map_err(|error| error.to_string())?;
        if let Some(reason) = self.autonomy.exhaustion() {
            self.autonomy.goal.pause_for_session_limit(&reason)?;
            self.autonomy.loops.pause_for_session_limit(&reason)?;
        }
        let graph_status = if turn.workflow.is_some() {
            let status = self.last_scheduled_workflow_status.take();
            let blocked = status.as_deref().is_none_or(|status| status == "blocked");
            if let Some(registry) = self.cron_registry() {
                if !registry.settle_workflow_run(&turn.id, turn.due_at_secs, blocked)? {
                    return Err("scheduled graph lease changed before settlement".to_string());
                }
            }
            format!("graph {} · ", status.unwrap_or_else(|| "failed".to_string()))
        } else { String::new() };
        let detail = if turn.workflow.is_some() {
            format!("{graph_status}output {} · active {}ms", receipt.output_tokens, receipt.active_millis)
        } else { receipt.summary() };
        Ok(format!("{} {} · {detail}", crate::autonomy::crons::TURN_LABEL, turn.id))
    }

    #[must_use]
    pub fn loop_turn_is_iteration(turn: &LoopTurn) -> bool {
        turn.kind == LoopTurnKind::Iteration
    }

    /// Unattended turns use the same live permission policy as human turns.
    /// A turn `writes` holds read-only is held there for its reason — which a
    /// refused call then names instead of `/permissions` — unless the session
    /// has Full Access, which every unattended turn keeps (t-117004); the rest
    /// inherit the session mode/rules. No prompter shortcut is installed — a
    /// real approval request is denied by the frontend and pauses the
    /// controller.
    pub fn begin_autonomous_turn(
        &mut self,
        writes: crate::autonomy::TurnWrites,
    ) -> PermissionMode {
        let mut saved = self.permission_mode;
        let hold = writes.hold_in(self.permission_mode);
        if let Some(inner) = self.runtime.try_runtime_mut() {
            inner.set_autonomous_surface(true);
            if let Some(hold) = hold {
                saved = inner.begin_read_only_hold(hold);
            }
        }
        saved
    }

    pub fn finish_autonomous_turn(&mut self, saved_permission: PermissionMode) {
        if let Some(inner) = self.runtime.try_runtime_mut() {
            inner.end_read_only_hold(saved_permission);
            inner.set_autonomous_surface(false);
        }
    }

    fn sync_goal_reminder(&mut self) {
        let had_reminder = session_has_goal_reminder(self.runtime.session());
        sync_goal_reminder(
            &mut self.runtime,
            self.autonomy.goal.reminder_state(),
            had_reminder,
        );
    }

    /// `/effort` — 다음 턴의 라이브 클라이언트부터 적용된다.
    /// effort 를 세우고 다음 세션 기본값으로 저장한다.
    ///
    /// 인메모리 선택은 저장 실패와 무관하게 선다 — 사람이 방금 고른 값을
    /// 디스크 사정으로 되돌리지 않는다. 대신 실패 사유를 **돌려준다**:
    /// 예전에는 `let _ =` 로 삼켜서, 다음 세션이 조용히 옛 값으로 돌아가도
    /// 사람이 원인을 알 길이 없었다.
    pub fn set_effort(&mut self, effort: Effort) -> Result<(), Box<dyn std::error::Error>> {
        self.effort = Some(effort);
        self.publish_selection();
        let lead = if self.model_selection == super::plan_execution::ModelSelection::Pinned {
            crate::preferences::LeadPreference::ModelAndEffort(self.model.as_str(), effort)
        } else {
            crate::preferences::LeadPreference::EffortOnly(effort)
        };
        self.persist_selection(lead, false, false)
    }

    // Both frontends mutate selection through this seam. Publishing here also
    // covers idle picker changes, where no turn/status update will follow.
    fn publish_selection(&self) {
        if let Some(channel) = crate::ide::events::channel() {
            channel.publish_status(&self.status(), &self.cwd);
        }
    }

    /// Persist the current model and effort: as this conversation's own
    /// preferences record, which a reopen of it reads, and as the defaults
    /// the next NEW session opens with.
    pub fn persist_preferences(&self) -> Result<(), Box<dyn std::error::Error>> {
        self.persist_selection(
            crate::preferences::LeadPreference::ModelAndEffort(
                self.model.as_str(),
                self.effort.unwrap_or(DEFAULT_EFFORT),
            ),
            false,
            false,
        )
    }

    fn persist_selection(
        &self,
        lead: crate::preferences::LeadPreference<'_>,
        save_helper: bool,
        save_advisor: bool,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let effort = self.effort.unwrap_or(DEFAULT_EFFORT);
        // The conversation's record first, so a defaults file that cannot be
        // written does not also cost this conversation its own choice.
        let mut record = selection_record(self.model_selection, &self.model, Some(effort));
        record.helper = self.helper_model();
        record.advisor = self.advisor_model();
        record.session_only = self.selection_scope == SelectionScope::Session;
        crate::resume::write_session_selection(&self.handle.path, &record)?;
        let save_lead = !matches!(lead, crate::preferences::LeadPreference::Preserve);
        if !record.session_only && (save_lead || save_helper || save_advisor) {
            let helper = if save_helper { crate::preferences::HelperPreference::Set(record.helper.as_ref()) }
                else { crate::preferences::HelperPreference::Preserve };
            let advisor = if save_advisor { crate::preferences::HelperPreference::Set(record.advisor.as_ref()) }
                else { crate::preferences::HelperPreference::Preserve };
            crate::preferences::save_model_setup(lead, helper, advisor)?;
        }
        Ok(())
    }

    /// `/compact [focus]` — the one compaction both front-ends run (t-10956).
    ///
    /// The summary round-trip goes through the live async client a turn uses,
    /// so it never holds the loop that paints and reads keys: its progress
    /// rides `block_tx`, and `abort` (Esc, the IDE's Stop, an interrupt) stops
    /// it. Nothing is swapped until the summary is in, so a stop leaves the
    /// conversation — and the transcript on disk — exactly as it was. When
    /// the summary round-trip fails, the deterministic local summary stands
    /// in and the report says why.
    pub(crate) async fn compact(
        &mut self,
        focus: Option<&str>,
        block_tx: tokio::sync::mpsc::Sender<RenderBlock>,
        abort: HookAbortSignal,
    ) -> Result<CompactReport, String> {
        // The client a turn would build now, on a fresh login if the stored
        // one is about to lapse — the summary is a request like any other.
        self.refresh_credentials_for_turn(&block_tx).await?;
        let live_client = TurnHarness::build_live_client(
            &self.runtime,
            self.allowed_tools.clone(),
            thinking_config_for(self.effort),
            self.effort.and_then(Effort::level),
            self.effort.and_then(Effort::band_ceiling),
            None,
        );
        let report = {
            let Some(rt) = self.runtime.runtime.as_mut() else {
                return Err("runtime not available".to_string());
            };
            rt.set_async_api_client(live_client);
            let ids = runtime::message_stream::BlockIdGen::default();
            let tokens_before = rt.estimated_tokens();
            let compaction = rt.compact_streaming(
                runtime::CompactionConfig::default(),
                &block_tx,
                &ids,
                focus,
            );
            let Some(done) = until_aborted(compaction, &abort).await else {
                return Ok(CompactReport::Cancelled);
            };
            let removed = done.result.removed_message_count;
            let cleared = done.result.cleared_tool_results;
            let kept = done.result.compacted_session.messages.len();
            rt.apply_manual_compaction(done.result);
            let report = CompactReport::from_counts(removed, cleared, kept, tokens_before,
                rt.estimated_tokens(), done.local_summary_reason);
            if matches!(report, CompactReport::NothingToCompact { .. }) { return Ok(report); }
            report
        };
        self.persist().map_err(|error| error.to_string())?;
        Ok(report)
    }

    /// What this session's launch put on it, for a window that reopens it
    /// (t-112277): the launch's list and spawn bar ([`Self::launch_flags`]),
    /// with the shell's inspection hold read off the tool context. `None` for
    /// a launch that put none on.
    #[must_use]
    pub fn launch_limits(&self) -> Option<crate::ide::reporter::LaunchLimits> {
        let inspection_shell = self
            .runtime
            .runtime
            .as_ref()
            .is_some_and(|inner| inner.tool_executor().tool_registry().context().inspection_shell());
        crate::ide::reporter::LaunchLimits::of(self.launch_allowed_tools.as_ref(), self.disable_spawn_family, inspection_shell)
    }

    #[must_use]
    /// 이 세션을 연 런치 플래그(`/resume` 세션 교체가 같은 조건으로 다시 연다).
    pub fn launch_flags(&self) -> LaunchFlags {
        LaunchFlags {
            named_permission_mode: self.named_permission_mode,
            allowed_tools: self.launch_allowed_tools.clone(),
            disable_spawn_family: self.disable_spawn_family,
            mcp_config: self.mcp_config.clone(),
        }
    }

    /// 재개된 세션의 이전 대화를 화면 셀 재료로 — 새 세션이면 빈 목록.
    #[must_use]
    pub fn replay_items(&self) -> Vec<ReplayItem> {
        replay_items_from(&self.runtime.session().messages)
    }

    /// First paint is a bounded recent page. The transcript viewer reads the
    /// full saved history on demand, so opening a chat never repaints its
    /// lifetime. The page comes cut where `cuts` say a turn ended
    /// ([`replay_pages_from`]), so what the screen said there can be said
    /// again between the parts.
    pub(crate) fn recent_replay_pages(&self, cuts: &[ReplayCut]) -> (Vec<ReplayPage>, bool) {
        replay_pages_from(&self.runtime.session().messages, cuts)
    }

    /// Where the conversation ends now, as a place a later replay can find
    /// again ([`ReplayCut`]). `None` while nothing is saved.
    pub(crate) fn replay_cut(&self) -> Option<ReplayCut> {
        ReplayCut::at_end(&self.runtime.session().messages)
    }

    /// Composer history contributed by the resumed transcript. The global
    /// history file is loaded by the composer itself; this slice puts the
    /// current session's real user turns at the newest end of that history.
    #[must_use]
    pub fn composer_history_seed(&self) -> Vec<String> {
        if self.resumed {
            user_input_history_from(&self.runtime.session().messages)
        } else {
            Vec::new()
        }
    }

    /// 한 줄 상태 스냅샷. **부수효과 하나**: 사용량 프로브를 예약한다.
    ///
    /// 이 함수는 `/status` 를 그리려는 모든 경로가 반드시 지나는 자리다(카드·
    /// 배너·IDE status 프레임). 프로브 예약을 여기 두면 "사람이 지금 사용량을
    /// 보려 한다"는 신호가 한 곳에서 나가고, 엔진의 케이던스(1분)가 그것을
    /// 실제 요청 한 번으로 줄인다 — 그리는 쪽마다 예약을 흩뿌리면 언젠가 한
    /// 경로가 빠진다.
    pub fn status(&self) -> StatusSnapshot {
        crate::usage::refresh_soon();
        let (goal, autonomous) = self.autonomy.goal.status_fields();
        let loops = self.autonomy.loops.footer_text().unwrap_or_else(|| "none".to_string());
        StatusSnapshot {
            model: self.model.clone(),
            permission_mode: permission_label(self.permission_mode),
            effort: self.effort.map(Effort::canonical),
            session_id: self.handle.id.clone(),
            // The number the FOOTER shows, not a second opinion. The estimate
            // alone runs ~30% low against the provider's own count, so a card
            // built on it disagreed with the footer on the same screen.
            context_tokens: usize::try_from(self.runtime.effective_context_tokens())
                .unwrap_or(usize::MAX),
            goal,
            autonomous,
            loops,
            autonomy: self.autonomy.status(),
        }
    }

    /// Host default for an `Agent` call that omits `background`.
    ///
    /// See [`tools::ToolContext::background_agent_default`]: only a surface
    /// whose REPL consumes agent completions may say `true`, because a
    /// detached child's report is delivered by that REPL and nowhere else.
    pub fn set_background_agent_default(&self, background: bool) {
        if let Some(runtime) = self.runtime.runtime.as_ref() {
            runtime
                .tool_executor()
                .tool_registry()
                .context()
                .set_background_agent_default(background);
        }
    }

    /// Where a pane child's `mcp.call` is answered: this session's MCP
    /// runtime, through the very dispatch an inline child's passthrough uses
    /// (t-2513 §2.1). `None` when the session has no MCP servers.
    #[must_use]
    pub fn mcp_channel_bridge(&self) -> Option<crate::ide::channel::state::McpBridge> {
        let dispatch = self
            .runtime
            .runtime
            .as_ref()?
            .tool_executor()
            .tool_registry()
            .subagent_mcp_dispatch()?;
        Some(Arc::new(move |name: &str, input: &serde_json::Value| dispatch(name, input)))
    }

    /// Fan one `auth.reload` out to this session's live pane children
    /// (t-2513 §2.6), each over its own channel. Failures are the child's
    /// to report on its next turn; the parent's answer to the window does not
    /// wait on them.
    #[must_use]
    pub fn child_auth_reload_fanout(&self) -> crate::ide::channel::state::ChildFanout {
        let registry = self.registry();
        Arc::new(move |params: &serde_json::Value| {
            for child in tools::live_pane_children(&registry) {
                if let Err(error) = child.call(
                    runtime::subagent_panes::channel_method::AUTH_RELOAD,
                    params.clone(),
                ) {
                    eprintln!(
                        "[zo] auth.reload did not reach teammate {}: {error}",
                        child.agent_id
                    );
                }
            }
        })
    }

    /// The cold fixed harness this session would put in front of the model.
    ///
    /// Read from the live session rather than rebuilt, so the number is the
    /// one that actually ships: the preloaded-tool profile, MCP activation and
    /// a resumed session's compaction reminders all move it, and a
    /// reconstruction from defaults would report a harness nobody is billed
    /// for.
    #[must_use]
    pub fn prompt_input(&self) -> crate::prompt_input::PromptInput {
        let (tools, reminders) = self.runtime.runtime.as_ref().map_or_else(
            || (Vec::new(), Vec::new()),
            |runtime| {
                (
                    crate::filter_tool_specs(
                        runtime.tool_executor().tool_registry(),
                        self.allowed_tools.as_ref(),
                    ),
                    runtime.transient_reminders().to_vec(),
                )
            },
        );
        crate::prompt_input::PromptInput::measure(
            &self.model,
            &self.cwd.display().to_string(),
            &self.system_prompt,
            &tools,
            &reminders,
        )
    }

    /// A local diagnostic. The input estimate uses the current session's actual
    /// tools and system text; reading it never asks a provider for a count.
    pub(crate) fn harness_summary(&self, display: HarnessDisplay) -> String {
        let input = self.prompt_input();
        let profile = input.harness;
        let helper = if self.helpers_available() {
            self.helper_model().map_or_else(|| "automatic when delegated".into(), |choice| {
                format!("{} {} (when delegated)", choice.model, choice.effort.as_deref().unwrap_or("auto"))
            })
        } else { "disabled by session tool limits".into() };
        let advisor = self.advisor_model().map_or_else(|| "off".into(), |choice| {
            format!("{} {} (when asked)", choice.model, choice.effort.as_deref().unwrap_or("auto"))
        });
        let scope = if self.selection_scope == SelectionScope::Session { "this chat only" } else { "this chat and new chats" };
        let saved = crate::preferences::load();
        let next_lead = saved.model.as_deref().unwrap_or("automatic");
        let next_effort = saved.effort.unwrap_or(DEFAULT_EFFORT).canonical();
        let next_helper = saved.helper_model.as_ref().map_or_else(|| "automatic".to_owned(), |choice| {
            format!("{} {}", choice.model, choice.effort.as_deref().unwrap_or("auto"))
        });
        let next_advisor = saved.advisor_model.as_ref().map_or_else(|| "off".to_owned(), |choice| {
            format!("{} {}", choice.model, choice.effort.as_deref().unwrap_or("auto"))
        });
        let save = match display {
            HarnessDisplay::Text => format!("Picker save {scope}\nNew chats   Lead {next_lead} {next_effort} · Sidekick {next_helper} · Advisor {next_advisor}"),
            HarnessDisplay::Panel { .. } => format!("Saves to    {scope} · New chats: {next_lead} {next_effort} / {next_helper} / {next_advisor}"),
        };
        let catalog = match display {
            HarnessDisplay::Panel { all: false } => "/harness all — catalog details".to_string(),
            _ => format!("Catalog     prompt {} ({}) · tools {} ({})\n            edit {} ({}) · finish {} ({})",
                profile.prompt_set.key(), profile.prompt_set_source.key(), profile.tool_set.key(), profile.tool_set_source.key(),
                profile.edit_tool.key(), profile.edit_tool_source.key(), profile.finish_rule.key(), profile.finish_rule_source.key()),
        };
        format!(
            "Lead        {} {}\nSidekick    {helper}\nAdvisor     {advisor}\n{save}\nPermission  {}\nCurrent     {} wire tools · ~{} fixed input tokens (chars/4)\n{catalog}",
            self.model, self.effort.unwrap_or(DEFAULT_EFFORT).canonical(), permission_label(self.permission_mode),
            input.wire_tools, input.fixed_harness_tokens(),
        )
    }

    /// The exact input-token cost of this session's cold harness, from the
    /// provider.
    ///
    /// Shaped as `architecture-r15.md` §2.4 specifies the release gate: the
    /// system blocks, the wire tools, and a first user message of `x`. Same
    /// protocol for every product being compared, so the numbers are
    /// comparable rather than merely present.
    ///
    /// `None` when there is nothing to ask (a non-Anthropic session — only the
    /// Anthropic surface exposes a counting endpoint) or when the ask failed.
    /// A diagnostic never fails a run because the network did.
    pub async fn provider_input_tokens(&self) -> Option<crate::prompt_input::ProviderCount> {
        if api::detect_provider_kind(&self.model) != api::ProviderKind::Anthropic {
            return None;
        }
        let runtime = self.runtime.runtime.as_ref()?;
        let tools = crate::filter_tool_specs(
            runtime.tool_executor().tool_registry(),
            self.allowed_tools.as_ref(),
        );
        let request = |tools: Option<Vec<api::ToolDefinition>>| api::MessageRequest {
            model: self.model.clone(),
            max_tokens: 1,
            messages: vec![api::InputMessage::user_text("x")],
            system: Some(
                self.system_prompt
                    .iter()
                    .map(|section| api::system_from_string(section.clone()))
                    .collect::<Vec<_>>()
                    .concat(),
            ),
            tools,
            tool_choice: None,
            stream: false,
            thinking: None,
            output_config: None,
            effort: None,
            effort_band_ceiling: None,
        };
        let client = api::AnthropicClient::from_env().ok()?;
        let total = match client.count_input_tokens(&request(Some(tools))).await {
            Ok(tokens) => tokens,
            Err(error) => {
                eprintln!(
                    "zo: could not reach the token counter ({error}); showing the estimate only"
                );
                return None;
            }
        };
        // Second count with the tools removed. The difference is the exact cost
        // of the wire tool block — the bucket the estimate is least equipped to
        // guess, because a JSON schema tokenizes far denser than prose and
        // `chars / 4` treats them alike. Without this split the calibration is a
        // single blended number that hides which budget is actually wrong.
        let without_tools = client.count_input_tokens(&request(None)).await.ok();
        Some(crate::prompt_input::ProviderCount {
            total,
            without_tools,
        })
    }

    /// zo-cli `LiveCli::replace_runtime` 의 핵심: 이전 세션의 writer 리스 반납,
    /// Transfer checkpoints and shut down the retired provider and its subsystems.
    fn replace_runtime(
        &mut self,
        mut new_runtime: BuiltRuntime,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if let Some(runtime) = self.runtime.runtime.as_ref() {
            runtime.session().release_writer_lease();
        }
        let previous_context = self.runtime.runtime.as_mut().map(|runtime| {
            runtime
                .tool_executor_mut()
                .tool_registry_mut()
                .context()
                .clone()
        });
        if let (Some(previous_context), Some(runtime)) =
            (previous_context.as_ref(), new_runtime.try_runtime_mut())
        {
            let context = runtime.tool_executor_mut().tool_registry_mut().context();
            context.copy_workspace_checkpoint_state_from(previous_context);
            context.set_inspection_shell(previous_context.inspection_shell());
            context.set_tool_cancel_signal(previous_context.tool_cancel_signal());
            context.set_background_agent_default(previous_context.background_agent_default());
            carry_roles(previous_context, context);
            context.set_person_model_pin(previous_context.person_model_pin().as_deref());
        }
        // A gateway that refused zo's recalled memory refuses it under the next
        // model too, so this session keeps asking it without.
        let refusing_recall = self
            .runtime
            .runtime
            .as_ref()
            .map(runtime::ConversationRuntime::gateways_refusing_recall)
            .unwrap_or_default();
        if let Some(runtime) = new_runtime.try_runtime_mut() {
            runtime.withhold_recall_from(refusing_recall);
        }
        install_headless_task_delivery(&new_runtime, &self.tasks, self.headless, &self.handle.id);
        self.runtime.shutdown_lsp()?;
        self.runtime.shutdown_mcp()?;
        self.runtime.shutdown_plugins()?;
        if let (Some(old), Some(new)) = (self.runtime.try_runtime(), new_runtime.try_runtime_mut()) {
            new.set_window_notices(old.window_notices());
        }
        if let Some(old_queue) = self.steering_handle() {
            let migrated: Vec<String> = old_queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .drain(..)
                .collect();
            if !migrated.is_empty() {
                new_runtime
                    .steering_handle()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .extend(migrated);
            }
        }
        let previous = std::mem::replace(&mut self.runtime, new_runtime);
        // Provider clients may own blocking transports. Retire the complete
        // runtime outside Tokio, including its transcript and tool registry.
        if tokio::runtime::Handle::try_current().is_ok() {
            std::thread::scope(|scope| scope.spawn(move || drop(previous)).join())
                .map_err(|_| std::io::Error::other("previous model runtime failed to shut down"))?;
        } else {
            drop(previous);
        }
        Ok(())
    }
}

/// Resolve the outcome of [`until_aborted`] without letting a late cancel flag
/// overwrite a completed turn or a real provider/host/channel failure.
fn resolve_turn_drive_result<C, E>(
    rt: &mut ConversationRuntime<C, E>,
    completed: Option<Result<runtime::TurnSummary, TurnAborted>>,
    hook_abort_signal: &HookAbortSignal,
    user_cancel_requested: &AtomicBool,
) -> Result<runtime::TurnSummary, TurnAborted>
where
    C: runtime::ApiClient,
    E: runtime::ToolExecutor,
{
    match completed {
        Some(Ok(summary)) => Ok(summary),
        Some(Err(TurnAborted::UserCancelled)) => {
            if !rt.hook_abort_signal().is_handled() {
                let _ = rt.cancel_streaming_turn_by_user("turn cancelled by user");
            }
            Err(TurnAborted::UserCancelled)
        }
        Some(Err(TurnAborted::Failed(error))) => Err(TurnAborted::Failed(error)),
        None => match hook_abort_signal.origin() {
            Some(runtime::HookAbortOrigin::User) => {
                let _ = rt.cancel_streaming_turn_by_user("turn cancelled by user");
                Err(TurnAborted::UserCancelled)
            }
            Some(runtime::HookAbortOrigin::Host) => {
                let _ = rt.cancel_streaming_turn_by_host("turn aborted by host");
                Err(TurnAborted::Failed("turn aborted by host".to_string()))
            }
            None if user_cancel_requested.load(Ordering::SeqCst) => {
                let _ = rt.cancel_streaming_turn_by_user("turn cancelled by user");
                Err(TurnAborted::UserCancelled)
            }
            None => {
                let _ = rt.cancel_streaming_turn_by_host("turn aborted by host");
                Err(TurnAborted::Failed("turn aborted by host".to_string()))
            }
        },
    }
}

/// How often a stop is looked for while a turn or a `/compact` is in flight.
/// The stop is a flag with no waker ([`HookAbortSignal`]), so it is polled.
const ABORT_POLL: std::time::Duration = std::time::Duration::from_millis(25);

/// Run `work` until it finishes or `abort` is raised — `None` when the stop
/// came first, `work` dropped where it stood. A turn and a `/compact` stop
/// the same way through here (t-10956).
async fn until_aborted<F: std::future::Future>(work: F, abort: &HookAbortSignal) -> Option<F::Output> {
    tokio::pin!(work);
    tokio::select! {
        biased;
        done = &mut work => Some(done),
        () = async {
            while !abort.is_aborted() {
                tokio::time::sleep(ABORT_POLL).await;
            }
        } => None,
    }
}

/// What a `/compact` came to — the one sentence both front-ends show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompactReport {
    /// Original messages stay in order; sealed tool bodies were cleared.
    Retained { cleared: usize, kept: usize, tokens_before: usize, tokens_after: usize },
    /// The conversation was folded: `removed` messages into a summary,
    /// `kept` left, and the estimate before and after. `local_summary` says
    /// why the model's summary did not come, when the local one stands in.
    Compacted {
        removed: usize,
        kept: usize,
        tokens_before: usize,
        tokens_after: usize,
        local_summary: Option<String>,
    },
    /// Too short to fold; `kept` messages stand.
    NothingToCompact { kept: usize },
    /// Stopped before the summary was in; nothing changed.
    Cancelled,
}

impl CompactReport {
    fn from_counts(removed: usize, cleared: usize, kept: usize, tokens_before: usize,
        tokens_after: usize, local_summary: Option<String>) -> Self {
        if cleared > 0 {
            Self::Retained { cleared, kept, tokens_before, tokens_after }
        } else if removed > 0 {
            Self::Compacted { removed, kept, tokens_before, tokens_after, local_summary }
        } else { Self::NothingToCompact { kept } }
    }

    /// The line the person reads.
    #[must_use]
    pub(crate) fn note(&self) -> String {
        match self {
            Self::Retained { cleared, kept, tokens_before, tokens_after } => format!(
                "compact: {cleared} tool results cleared · {kept} messages retained · {} → {} tokens",
                runtime::format_kilo_tokens(*tokens_before), runtime::format_kilo_tokens(*tokens_after)),
            Self::Compacted {
                removed,
                kept,
                tokens_before,
                tokens_after,
                local_summary,
            } => {
                let folded = format!(
                    "compact: {removed} removed · {kept} kept · {} → {} tokens",
                    runtime::format_kilo_tokens(*tokens_before),
                    runtime::format_kilo_tokens(*tokens_after),
                );
                match local_summary {
                    Some(reason) => format!(
                        "{folded} — the model's summary did not come ({reason}); the local \
                         summary stands in"
                    ),
                    None => folded,
                }
            }
            Self::NothingToCompact { kept } => {
                format!("compact: nothing to compact ({kept} messages)")
            }
            Self::Cancelled => "compact cancelled — the conversation is unchanged".to_string(),
        }
    }

    /// How loud the line is: a summary that did not come is worth a look.
    #[must_use]
    pub(crate) fn level(&self) -> runtime::message_stream::SystemLevel {
        match self {
            Self::Compacted {
                local_summary: Some(_),
                ..
            } => runtime::message_stream::SystemLevel::Warn,
            _ => runtime::message_stream::SystemLevel::Info,
        }
    }
}

fn refresh_atif(session: &Session) {
    // This derived document is for measurement. A problem publishing it must
    // never change the turn result or decide if the primary transcript saved.
    if session.persist_atif(env!("CARGO_PKG_VERSION")).is_err() {
        eprintln!("zo: could not update the ATIF session record");
    }
}

fn thinking_config_for(effort: Option<Effort>) -> Option<api::ThinkingConfig> {
    effort
        .map(Effort::budget)
        .filter(|budget| *budget > 0)
        .map(api::ThinkingConfig::enabled)
}

fn apply_active_model(runtime: &mut BuiltRuntime, model: &str) {
    if let Some(inner) = runtime.try_runtime_mut() {
        inner
            .tool_executor_mut()
            .tool_registry_mut()
            .context()
            .set_active_model(model);
    }
}

fn session_has_goal_reminder(session: &Session) -> bool {
    session.messages.iter().any(|message| {
        message.blocks.iter().any(|block| {
            matches!(block, core_types::session::ContentBlock::Text { text }
                if text.contains(PERSISTENT_GOAL_REMINDER_PREFIX))
        })
    })
}

fn project_rule_advice_persisted(session: &Session, key: &str) -> bool {
    let prefix = format!("[zo:project-rules:{key}]");
    session.messages.iter().filter(|message| message.role == core_types::MessageRole::System)
        .flat_map(|message| &message.blocks).any(|block| {
            let core_types::ContentBlock::Text { text } = block else { return false; };
            text.strip_prefix(core_types::session::REMINDER_TAG_OPEN).unwrap_or(text)
                .trim_start_matches('\n').starts_with(&prefix)
        })
}

/// Keep the standing objective on the runtime's reminder seam rather than in
/// the base system prompt (which is cache-stable). Reminder persistence makes
/// it cross turns; the session header lets a fresh runtime re-install it after
/// `/resume` or compaction. A clear marker overrides any older persisted goal
/// reminder without injecting noise into sessions that never had a goal.
fn sync_goal_reminder(
    runtime: &mut BuiltRuntime,
    goal: Option<(&str, GoalPhase)>,
    had_reminder: bool,
) {
    let reminder = goal_reminder(goal, had_reminder);
    if let Some(inner) = runtime.try_runtime_mut() {
        inner.replace_transient_system_reminder_by_prefix(
            PERSISTENT_GOAL_REMINDER_PREFIX,
            reminder.as_deref(),
        );
    }
}

fn goal_reminder(goal: Option<(&str, GoalPhase)>, had_reminder: bool) -> Option<String> {
    goal.map_or_else(
        || {
            had_reminder.then(|| {
                format!(
                    "{PERSISTENT_GOAL_REMINDER_PREFIX} <system-reminder>No persistent session \
                     goal is active. Ignore any earlier reminder with this prefix.</system-reminder>"
                )
            })
        },
        |(goal, phase)| {
            let quoted = serde_json::to_string(goal)
                .unwrap_or_else(|_| "\"goal\"".to_string())
                .replace('&', "\\u0026")
                .replace('<', "\\u003c")
                .replace('>', "\\u003e");
            let state = match phase {
                GoalPhase::Completed => {
                    "It is recorded as completed; do not continue work solely because an older reminder called it active."
                }
                GoalPhase::Running => {
                    "It is active and its bounded autonomous controller is running."
                }
                GoalPhase::Saved | GoalPhase::Paused => {
                    "It remains the standing objective, while autonomous continuation is off."
                }
            };
            Some(format!(
                "{PERSISTENT_GOAL_REMINDER_PREFIX} <system-reminder>The user explicitly set \
                 this persistent session goal: {quoted}. {state} Keep the recorded state in \
                 view across turns and compaction. A current user instruction may refine the \
                 next action, but only an explicit /goal complete or a green controller gate \
                 completes it, and only /goal clear forgets it.</system-reminder>"
            ))
        },
    )
}

/// CLI 라벨(zo-cli `permission_mode.rs` 와 동일한 3분류).
#[must_use]
pub fn permission_label(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::ReadOnly => "read-only",
        PermissionMode::WorkspaceWrite | PermissionMode::Prompt => "workspace-write",
        PermissionMode::Allow | PermissionMode::DangerFullAccess => "danger-full-access",
    }
}

/// The tool list a session opens with: the list the launch named, else, for a
/// `root` session a run nobody attends (`headless`) reopens on the prompt it
/// stored (`stored`), the list kept beside that prompt (the one its harness
/// profile chose when it opened, or every tool), and otherwise the one the
/// opening model's harness profile holds it to (`tools::harness_tool_set`) —
/// the list `--allowed-tools` would name. A person who reopens a session gets
/// what this opening decides, as a new session would; the prompt it stored
/// may then teach fewer tools than it is given. A pane child keeps what its
/// parent resolved.
/// A `headless_core` profile holds only a run nobody attends (`headless`, the
/// judgment that picks the prompt's `Operating autonomously`) to that list,
/// and only while `attached` says the person attached nothing of their own
/// ([`super::runtime_builder::person_attached_tools`]) — asked only then.
fn opening_tool_list(
    launch: Option<&AllowedToolSet>,
    root: bool,
    stored: Option<&StoredPrompt>,
    headless: bool,
    model: &str,
    attached: impl FnOnce() -> bool,
) -> Option<AllowedToolSet> {
    launch.cloned().or_else(|| {
        root.then(|| match stored {
            // A run nobody attends keeps the list kept beside the stored
            // prompt, whatever this opening would choose for a new run now.
            Some(stored) if headless => stored.tools.clone(),
            _ => tools::harness_tool_set(model, || headless && !attached()),
        })
        .flatten()
    })
}

/// Who orchestrates a turn's sub-agents in this session. A run nobody attends
/// that reaches no ZeroCode ledger is model-led: the host's split there asked
/// a planner request of its own before the first model request (measured at
/// 59 s and 4,962 output tokens on a slow model, given up on at 15 s and its
/// answer unused), for a split nobody watches. A session a person attends, or
/// one the ledger reaches, keeps the policy its settings name.
fn host_orchestration_for(
    policy: tools::HostOrchestration,
    headless: bool,
    ledger: bool,
) -> tools::HostOrchestration {
    if headless && !ledger && policy == tools::HostOrchestration::Auto {
        tools::HostOrchestration::ModelLed
    } else {
        policy
    }
}

/// The tools only a person at the keyboard can answer. In a run nobody
/// attends, `AskUserQuestion` comes back dismissed, so its schema and the
/// `# Clarifying questions` section it brings (about 620 tokens) were paid on
/// every request for a call that can only be refused.
const PERSON_ONLY_TOOLS: &[&str] = &["AskUserQuestion"];

/// Whether a root session is withheld [`PERSON_ONLY_TOOLS`]: nobody can answer
/// it, and the prompt it sends was not built to teach them — a new run, or a
/// reopen of a run that was itself withheld them. A reopen whose stored
/// prompt teaches them (one a person opened, or one zo 1.1.168 opened) keeps
/// them, so its prompt and tools stay the bytes they were; a session a person
/// can answer is never withheld them.
fn withholds_person_only_tools(nobody_answers: bool, stored: Option<&StoredPrompt>) -> bool {
    nobody_answers
        && stored.is_none_or(|stored| !runtime::teaches_clarifying_questions(&stored.sections))
}

/// `<id>.system-prompt.json` — 세션이 만들어질 때의 프롬프트를 보존해 재개 시
/// 그대로 재사용한다(바이트가 달라지면 제공자 캐시 프리픽스가 전부 무효).
fn session_system_prompt_path(session_path: &Path) -> PathBuf {
    session_path.with_extension("system-prompt.json")
}

/// `<id>.tools` — the tool list a session's harness profile chose for its
/// stored prompt; a launch list is not kept (`store_system_prompt`). Its
/// extension is neither `jsonl` nor `json`, so no session listing takes it for
/// a transcript, and the retention sweep takes it with its session
/// (`runtime::session_control::SESSION_SIDECAR_EXTENSIONS`).
fn session_tool_list_path(session_path: &Path) -> PathBuf {
    session_path.with_extension(runtime::session_control::SESSION_TOOLS_EXTENSION)
}

/// What `<id>.tools` holds.
#[derive(serde::Deserialize, serde::Serialize)]
struct SessionToolList {
    tools: AllowedToolSet,
}

/// The prompt a session stored when it opened, and the tool list kept beside
/// it.
struct StoredPrompt {
    /// Sent again as they were: the provider's cache prefix depends on the
    /// bytes not moving.
    sections: Vec<String>,
    /// `None` is every tool: what a session stores when its profile chose no
    /// list or its launch named one. A session stored before this list was
    /// kept beside its prompt (zo 1.1.159 and earlier) reads the same way, as
    /// it always did, and so does an unreadable list.
    tools: Option<AllowedToolSet>,
}

/// A reopened session's stored prompt and its tool list; `None` when no
/// usable prompt was stored, and the session builds one afresh.
fn load_stored_prompt(session_path: &Path) -> Option<StoredPrompt> {
    let sections = std::fs::read(session_system_prompt_path(session_path))
        .ok()
        .and_then(|raw| serde_json::from_slice::<Vec<String>>(&raw).ok())
        .filter(|sections| !sections.is_empty())?;
    let tools = std::fs::read(session_tool_list_path(session_path))
        .ok()
        .and_then(|raw| serde_json::from_slice::<SessionToolList>(&raw).ok())
        .map(|list| list.tools);
    Some(StoredPrompt { sections, tools })
}

/// Store a prompt built or carried now with the tool list a reopen keeps
/// (`tool_list`): the one the session's harness profile chose and the prompt
/// was built for, so a reopen nobody attends sends the same text with the
/// same tools. A launch list is the launch's to name again and is not kept:
/// a reopen that names none is given every tool. Every tool is stored as no
/// list, which also takes away a list an earlier prompt of this session left
/// — only a file that reads as one: beside a transcript reopened by its path
/// the name may be the person's, and a file that does not read as a list
/// reads as every tool anyway. A list is written the same way, over no file
/// or over a list of this store's alone (t-112277): the person's file of that
/// name is left as it was, and so is the prompt, as when a list cannot be
/// written. The list is written first and the prompt only once it stands, so
/// a prompt never sits beside a list it was not built for; without a prompt a
/// reopen builds afresh. Best effort, like the prompt always was.
fn store_system_prompt(session_path: &Path, sections: &[String], tool_list: Option<&AllowedToolSet>) {
    let list = session_tool_list_path(session_path);
    let held = std::fs::read(&list);
    let ours = |raw: &[u8]| serde_json::from_slice::<SessionToolList>(raw).is_ok();
    let listed = match (tool_list, held) {
        (Some(_), Ok(raw)) if !ours(&raw) => Err(std::io::Error::other("a file of the list's name is no list of this store's")),
        (Some(_), Err(error)) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        (Some(tools), _) => serde_json::to_vec(&SessionToolList { tools: tools.clone() })
            .map_err(std::io::Error::other)
            .and_then(|payload| {
                core_types::paths::write_private_file(&list, &payload, &core_types::paths::ParentDirPolicy::LeaveParent)
            }),
        (None, Ok(raw)) if ours(&raw) => std::fs::remove_file(&list),
        (None, _) => Ok(()),
    };
    if listed.is_err() {
        return;
    }
    if let Ok(payload) = serde_json::to_vec(sections) {
        let _ = core_types::paths::write_private_file(
            &session_system_prompt_path(session_path),
            &payload,
            &core_types::paths::ParentDirPolicy::LeaveParent,
        );
    }
}

/// A teammate's prompt: the carried sections, stored beside the transcript
/// exactly like a built one so a resume of this session replays it verbatim
/// (the provider cache prefix depends on the bytes not moving).
fn carried_system_prompt(
    session_path: &Path,
    stored: Option<StoredPrompt>,
    carried: &[String],
    tool_list: Option<&AllowedToolSet>,
) -> Vec<String> {
    if let Some(stored) = stored {
        return stored.sections;
    }
    store_system_prompt(session_path, carried, tool_list);
    carried.to_vec()
}

/// A session's prompt: the one it stored when it reopens on it (`stored`),
/// else the one `build` builds now, stored with `tool_list`, the list a
/// reopen keeps.
fn session_system_prompt(
    session_path: &Path,
    stored: Option<StoredPrompt>,
    tool_list: Option<&AllowedToolSet>,
    build: impl FnOnce() -> Result<Vec<String>, Box<dyn std::error::Error>>,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    if let Some(stored) = stored {
        return Ok(stored.sections);
    }
    let prompt = build()?;
    store_system_prompt(session_path, &prompt, tool_list);
    Ok(prompt)
}

/// Headless runs share the runtime's boundary inbox; interactive runs keep
/// their existing pump, which also owns idle follow-up delivery.
fn install_headless_task_delivery(runtime: &BuiltRuntime, tasks: &runtime::task_registry::TaskRegistry, headless: bool, session_id: &str) {
    if headless {
            if let Some(inner) = runtime.runtime.as_ref() {
                let inbox = inner.agent_notification_inbox();
                let owner = session_id.to_string();
                let reach = tasks.reach();
                let callback: runtime::task_registry::TaskCompletionCallback = Box::new(move |task_id, status, output, session_id| {
                    if session_id.as_deref() != Some(owner.as_str()) { return; }
                    if let Some(notification) = super::agent_completion_pump::background_task_notification(task_id, status, output, reach) {
                        inbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(notification);
                    }
                });
                tasks.set_completion_callback(Some(Arc::new(callback)));
            }
        }
 }

/// Put the session's registry on the context shared by every tool clone.
fn install_agent_registry(runtime: &BuiltRuntime, registry: &Arc<tools::AgentRegistry>) {
    if let Some(runtime) = runtime.runtime.as_ref() {
        runtime
            .tool_executor()
            .tool_registry()
            .context()
            .install_registry(Arc::clone(registry));
    }
}

/// The line a session is told when its advisor setting is not the one its
/// prompt was built with (v2 PR 4): the prompt stays — a changed tool list
/// would re-bill the whole conversation — and `Advisor` runs by name. Told
/// once, after the next message; a setting back where the prompt has it
/// takes the other line back off.
const ADVISOR_OFF_NOW: &str = "Advisor is off now.";

fn sync_advisor_notice<C: runtime::ApiClient, T: runtime::ToolExecutor>(runtime: &mut ConversationRuntime<C, T>, on: bool) {
    let wanted = advisor_notice(
        on,
        runtime.last_persisted_notice(&[tools::ADVISOR_HOOK, ADVISOR_OFF_NOW]),
        tools::prompt_names_advisor(runtime.system_prompt()),
    );
    for notice in [tools::ADVISOR_HOOK, ADVISOR_OFF_NOW] {
        runtime.set_turn_notice(notice, wanted.filter(|wanted| *wanted == notice));
    }
}

/// What opens the notice of a helper set, changed or taken out under a
/// running conversation: its prompt keeps the rubric line it was built with,
/// since a changed prompt would re-bill the whole conversation (review
/// t-147804, 10).
const HELPER_NOTICE: &str = "The person changed the helper model; the delegation rubric's first line is now: ";

/// Tell the model the rubric's first line for the helper set now (`line`),
/// where it last heard another ([`helper_notice`]).
fn sync_helper_notice<C: runtime::ApiClient, T: runtime::ToolExecutor>(runtime: &mut ConversationRuntime<C, T>, line: &str) {
    let wanted = format!("{HELPER_NOTICE}{line}");
    let last = runtime.last_persisted_notice(&[wanted.as_str(), HELPER_NOTICE]).map(str::to_string);
    let notice = helper_notice(line, last.as_deref(), runtime.system_prompt());
    runtime.set_turn_notice(HELPER_NOTICE, notice.as_deref());
}

/// The helper notice to send now, if any: the rubric's first line for the
/// helper set now (`line`), where the model last heard another — from the
/// newest helper notice it was sent (`last`), else from its prompt. A prompt
/// with no rubric teaches no delegation, so it is told nothing.
fn helper_notice(line: &str, last: Option<&str>, prompt: &[String]) -> Option<String> {
    if !prompt.iter().any(|section| section.contains(runtime::DELEGATION_HEADING)) {
        return None;
    }
    let notice = format!("{HELPER_NOTICE}{line}");
    let told = last.map_or_else(|| prompt.iter().any(|section| section.contains(line)), |last| last == notice);
    (!told).then_some(notice)
}

/// The advisor notice to send now, if any: the one for `on`, where the model
/// last heard otherwise — from the newest notice it was sent (`last`), else
/// from the prompt it was built with (`prompt_on`). Checking the prompt alone
/// sent nothing for a change back: on, off and on again left it on `off`
/// (review t-147804, 8).
fn advisor_notice(on: bool, last: Option<&str>, prompt_on: bool) -> Option<&'static str> {
    let told_on = last.map_or(prompt_on, |notice| notice == tools::ADVISOR_HOOK);
    (on != told_on).then_some(if on { tools::ADVISOR_HOOK } else { ADVISOR_OFF_NOW })
}

/// Publish the conversation a `fork` sub-agent inherits (t-2875): this
/// session's transcript — appended before every tool of a batch runs, so it
/// is current at the boundary a fork is taken on — and the system prompt as
/// the runtime holds it (CLI overrides and a `/model` retarget included,
/// which the stored sidecar does not carry). After every build and rebuild,
/// like the registry, since a rebuilt runtime is a fresh context.
fn install_fork_source(runtime: &BuiltRuntime, allowed_tools: Option<&AllowedToolSet>) {
    let Some(inner) = runtime.runtime.as_ref() else {
        return;
    };
    let Some(transcript) = inner.session().persistence_path() else {
        return;
    };
    inner
        .tool_executor()
        .tool_registry()
        .context()
        .install_fork_source(tools::ForkSource {
            transcript: transcript.to_path_buf(),
            system_prompt: inner.system_prompt().to_vec(),
            tools: crate::filter_tool_specs(inner.tool_executor().tool_registry(), allowed_tools),
        });
}

/// 핵심: 레거시 stdout 직배출을 끄고 모든 출력을 `RenderBlock` 으로 통일한다.
#[allow(clippy::too_many_arguments)]
fn build_runtime(
    cwd: &Path,
    mcp_config: Option<&PathBuf>,
    session: Session,
    session_id: &str,
    model: String,
    system_prompt: Vec<String>,
    allowed_tools: Option<AllowedToolSet>,
    permission_mode: PermissionMode,
    thinking: Option<api::ThinkingConfig>,
    named_effort: Option<api::EffortLevel>,
    effort_band_ceiling: Option<api::EffortLevel>,
    tasks: runtime::task_registry::TaskRegistry,
    remote_mcp: Option<runtime::subagent_panes::McpRoute>,
) -> Result<BuiltRuntime, Box<dyn std::error::Error>> {
    const ENABLE_TOOLS: bool = true;
    // 한 길만 있다. `--mcp-config` 도 정본 빌더가 받는다 — 예전에는 이 자리에서
    // 빌더 앞부분을 복사해 분기했고, 그 복사본이 커스텀 프로바이더 env·모델
    // 와이어 env·세션 보존 청소·고아 수거와 단계 태그 에러를 빠뜨렸다.
    build_runtime_with_thinking(
        cwd,
        mcp_config.map(PathBuf::as_path),
        session,
        session_id,
        model,
        system_prompt,
        ENABLE_TOOLS,
        allowed_tools,
        permission_mode,
        thinking,
        named_effort,
        effort_band_ceiling,
        Some(tasks),
        remote_mcp,
    )
}

#[cfg(test)]
mod tests {
    use super::{
        goal_reminder, permission_label, thinking_config_for, OpenOptions, PlainSession,
        TeammateHarness, DEFAULT_EFFORT,
    };
    use crate::effort::Effort;
    use crate::goal::GoalPhase;
    use runtime::message_stream::RenderBlock;
    use runtime::{HookAbortSignal, PermissionMode};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[test]
    fn manual_retention_reports_the_cleared_results_without_claiming_a_summary() {
        let report = super::CompactReport::from_counts(0, 2, 12, 12_000, 3_000, None);
        assert_eq!(report.note(), "compact: 2 tool results cleared · 12 messages retained · 12.0k → 3.0k tokens");
        assert_eq!(report.level(), runtime::message_stream::SystemLevel::Info);
        assert!(matches!(super::CompactReport::from_counts(0, 0, 12, 12_000, 12_000, None),
            super::CompactReport::NothingToCompact { kept: 12 }));
        let summary = super::CompactReport::from_counts(10, 0, 2, 12_000, 3_000, Some("quota".into()));
        assert!(matches!(&summary, super::CompactReport::Compacted { removed: 10, kept: 2, .. }));
        assert_eq!(summary.level(), runtime::message_stream::SystemLevel::Warn);
    }

    #[test]
    fn permission_labels_fold_to_three_cli_words() {
        assert_eq!(permission_label(PermissionMode::ReadOnly), "read-only");
        assert_eq!(permission_label(PermissionMode::Prompt), "workspace-write");
        assert_eq!(permission_label(PermissionMode::Allow), "danger-full-access");
    }

    #[test]
    fn effort_off_disables_thinking() {
        assert!(thinking_config_for(Some(Effort::Off)).is_none());
        assert!(thinking_config_for(Some(DEFAULT_EFFORT)).is_some());
        assert!(thinking_config_for(None).is_none());
    }

    #[test]
    fn persistent_goal_reminder_survives_turns_and_clear_overrides_old_context() {
        let active = goal_reminder(Some(("ship </system-reminder>", GoalPhase::Running)), false)
            .expect("active reminder");
        assert!(active.contains("[zo:persistent-goal]"));
        assert!(active.contains("bounded autonomous controller is running"));
        // User text is JSON-quoted, not interpolated as reminder markup.
        assert!(active.contains(r"ship \u003c/system-reminder\u003e"));
        assert!(!active.contains("ship </system-reminder>"));

        let completed = goal_reminder(Some(("ship", GoalPhase::Completed)), true)
            .expect("completed reminder");
        assert!(completed.contains("recorded as completed"));

        assert!(goal_reminder(None, false).is_none());
        let cleared = goal_reminder(None, true).expect("clear override");
        assert!(cleared.contains("No persistent session goal is active"));
    }

    /// A reopened conversation asks the advisor its own record names — none
    /// where it names none — whatever the saved default says by then; a new
    /// one takes the saved default; a teammate or a helper session takes none
    /// (review t-147804, 1).
    #[test]
    fn a_reopened_conversation_keeps_its_own_advisor_and_a_new_one_takes_the_default() {
        let saved = tools::HelperModel { model: "sample/saved".into(), effort: None };
        let own = tools::HelperModel { model: "sample/own".into(), effort: Some("max".into()) };
        let preferences = crate::preferences::Preferences { advisor_model: Some(saved.clone()), ..Default::default() };
        let off = crate::resume::SessionSelection::of(Some("sample/main"), None);
        let mut on = off.clone();
        on.advisor = Some(own.clone());
        let advisor = |child: bool, recorded: Option<&crate::resume::SessionSelection>| {
            super::opening_roles(child, recorded.is_some(), recorded, &preferences, &super::LaunchAdvice::default()).1
        };
        assert_eq!(advisor(false, Some(&off)), None, "turned off for this chat only, it stays off");
        assert_eq!(advisor(false, Some(&on)), Some(own), "its own advisor, not the saved one");
        assert_eq!(advisor(false, None), Some(saved), "a new conversation takes the saved default");
        assert_eq!(advisor(true, None), None, "a teammate or a helper session takes none");
    }

    /// Advice turned on, off and on again is told from what the model last
    /// heard — the newest notice it was sent, else its prompt — so the last
    /// change always reaches it, and an unchanged one sends nothing (review
    /// t-147804, 8).
    #[test]
    fn advice_turned_back_is_told_from_what_the_model_last_heard() {
        use super::{advisor_notice, ADVISOR_OFF_NOW as OFF};
        use tools::ADVISOR_HOOK as ON;
        assert_eq!(advisor_notice(true, None, true), None, "built with advice: nothing to tell");
        assert_eq!(advisor_notice(false, None, false), None, "never on: nothing, not a byte");
        assert_eq!(advisor_notice(true, None, false), Some(ON), "turned on in a chat built without it");
        assert_eq!(advisor_notice(false, Some(ON), false), Some(OFF), "off again, after the model heard on");
        assert_eq!(advisor_notice(true, Some(OFF), true), Some(ON), "on again, after the model heard off");
        assert_eq!(advisor_notice(false, Some(OFF), true), None, "off, as it last heard");
    }

    /// A helper set, changed or taken out mid-conversation is told once, as
    /// the rubric's first line for it: the prompt keeps the line it was built
    /// with (review t-147804, 10).
    #[test]
    fn a_helper_changed_mid_conversation_is_told_its_rubric_line_once() {
        use super::helper_notice;
        let solo = runtime::delegation_first_line(None);
        let with = runtime::delegation_first_line(Some("sample/helper low"));
        let built_on = |line: &str| vec![format!("{}\n- {line}", runtime::DELEGATION_HEADING)];
        assert_eq!(helper_notice(&solo, None, &built_on(&solo)), None, "as built: nothing, not a byte");
        let told = helper_notice(&with, None, &built_on(&solo)).expect("a helper set mid-conversation is told");
        assert!(told.ends_with(&with), "{told}");
        assert_eq!(helper_notice(&with, Some(&told), &built_on(&solo)), None, "once");
        assert!(
            helper_notice(&solo, Some(&told), &built_on(&solo)).is_some_and(|notice| notice.ends_with(&solo)),
            "taken out again: back to working alone"
        );
        assert!(
            helper_notice(&solo, None, &built_on(&with)).is_some_and(|notice| notice.ends_with(&solo)),
            "taken out of a chat built with one"
        );
        assert_eq!(helper_notice(&with, None, &["no rubric here".to_string()]), None, "no rubric: no delegation to tell of");
    }

    type Conversation = runtime::ConversationRuntime<super::super::task_continuity::tests::Provider, runtime::StaticToolExecutor>;

    /// Two short turns and a third of eight tool rounds, each begun with `sync`
    /// for one of `settings`, as `sync_role_notices` begins a turn: the
    /// requests the third turn sent, and how long the conversation was before
    /// it.
    fn third_turn<S>(
        prompt: String,
        settings: [S; 3],
        sync: impl Fn(&mut Conversation, S),
    ) -> (Vec<std::sync::Arc<Vec<runtime::ConversationMessage>>>, usize) {
        use super::super::task_continuity::tests::{Provider, PROBE};
        let provider = Provider::default();
        let mut conversation = Conversation::new(
            core_types::Session::new(),
            provider.clone(),
            runtime::StaticToolExecutor::new().register(PROBE, |_| Ok("probed".to_string())),
            runtime::PermissionPolicy::new(PermissionMode::ReadOnly).with_tool_requirement(PROBE, PermissionMode::ReadOnly),
            vec![prompt],
        );
        // The turns' traces go to a folder of the test's own: without a
        // workspace the product roots them at the working folder, which under
        // `cargo test` is this crate's (`tests/stray_dot_zo.rs`).
        let traces = tempfile::tempdir().expect("a test folder");
        conversation.set_workspace_cwd(traces.path().to_path_buf());
        let (mut sent, mut began) = (Vec::new(), 0);
        for (turn, setting) in settings.into_iter().enumerate() {
            sync(&mut conversation, setting);
            let third = turn == 2;
            if third {
                *provider.rounds.lock().expect("the provider's rounds") = 8;
                began = conversation.session().messages.len();
            }
            let asked = provider.sent.lock().expect("the provider's record").len();
            conversation.run_turn("go", None).expect("the turn runs");
            if third {
                sent = provider.sent.lock().expect("the provider's record")[asked..].to_vec();
            }
        }
        (sent, began)
    }

    /// Each of a turn's nine requests: `word` is the newest of `words` the
    /// model was told, the turn wrote one copy of it, and the request before
    /// is its prefix, byte for byte.
    fn heard_once_and_last(requests: &[std::sync::Arc<Vec<runtime::ConversationMessage>>], began: usize, word: &str, words: &[&str]) {
        assert_eq!(requests.len(), 9, "the turn's nine requests");
        let told = |block: &runtime::ContentBlock, said: &str| {
            matches!(block, runtime::ContentBlock::Text { text } if *text == runtime::wrap_reminder(said))
        };
        let blocks = |messages: &[runtime::ConversationMessage]| -> Vec<runtime::ContentBlock> {
            messages
                .iter()
                .filter(|message| message.role == runtime::MessageRole::System)
                .flat_map(|message| message.blocks.iter().cloned())
                .collect()
        };
        for (n, request) in requests.iter().enumerate() {
            let newest = blocks(request.as_slice()).iter().rev().find_map(|block| words.iter().copied().find(|&said| told(block, said)));
            assert_eq!(newest, Some(word), "request {n}: the newest word");
            let copies = blocks(&request[began..]).iter().filter(|block| told(block, word)).count();
            assert_eq!(copies, 1, "request {n}: one copy in the turn");
            if let Some(before) = n.checked_sub(1).map(|before| &requests[before]) {
                assert!(request.starts_with(before.as_slice()), "request {n} keeps the one before as its prefix");
            }
        }
    }

    /// Advice turned on, off and on again over three short turns: from the
    /// third turn's first request the newest word the model has is `on`, and
    /// eight tool rounds leave that one copy in the turn. The turn notice
    /// found the first `on` in the window, wrote nothing, and left the model
    /// on `off` (t-166598).
    #[test]
    fn advice_turned_on_off_and_on_again_is_on_from_the_turns_first_request() {
        use super::ADVISOR_OFF_NOW as OFF;
        use tools::ADVISOR_HOOK as ON;
        let _env = crate::test_env_lock();
        let _stores = super::super::task_continuity::tests::Stores::new();
        let (requests, began) =
            third_turn("system".to_string(), [true, false, true], super::sync_advisor_notice);
        heard_once_and_last(&requests, began, ON, &[ON, OFF]);
    }

    /// ...and so is a helper set, taken out and set again (t-166598).
    #[test]
    fn a_helper_set_taken_out_and_set_again_is_told_from_the_turns_first_request() {
        let _env = crate::test_env_lock();
        let _stores = super::super::task_continuity::tests::Stores::new();
        let solo = runtime::delegation_first_line(None);
        let with = runtime::delegation_first_line(Some("sample/helper low"));
        let prompt = format!("{}\n- {solo}", runtime::DELEGATION_HEADING);
        let (requests, began) =
            third_turn(prompt, [&with, &solo, &with], |conversation, line| super::sync_helper_notice(conversation, line));
        let (told_with, told_solo) = (format!("{}{with}", super::HELPER_NOTICE), format!("{}{solo}", super::HELPER_NOTICE));
        heard_once_and_last(&requests, began, &told_with, &[told_with.as_str(), told_solo.as_str()]);
    }

    /// A runtime rebuilt for another model keeps advice as it was, the
    /// person's limit per turn with it (review t-147804, 7).
    #[test]
    fn a_rebuilt_runtime_keeps_the_advice_limit() {
        let from = tools::ToolContext::new();
        from.set_helper_model(Some(tools::HelperModel { model: "sample/helper".into(), effort: None }));
        from.set_advisor_model(Some(tools::HelperModel { model: "sample/advisor".into(), effort: None }));
        from.set_advisor_max_calls_per_turn(Some(1));
        let to = tools::ToolContext::new();
        super::carry_roles(&from, &to);
        assert_eq!(to.advisor_max_calls_per_turn(), Some(1), "the limit");
        assert_eq!((to.helper_model(), to.advisor_model()), (from.helper_model(), from.advisor_model()));
        assert!(to.advisor_offered());
    }

    /// A new conversation nobody attends — a headless run, or a ledger
    /// worker — takes no saved advisor default: nobody chose it for that run.
    /// Its own `--settings` file's `advisorModel` turns advice on for that
    /// run alone (review t-147804, 3).
    #[test]
    fn a_run_nobody_attends_asks_only_the_advisor_its_own_settings_name() {
        let saved = tools::HelperModel { model: "sample/saved".into(), effort: None };
        let saved_helper = tools::HelperModel { model: "sample/saved-helper".into(), effort: Some("low".into()) };
        let preferences = crate::preferences::Preferences {
            helper_model: Some(saved_helper.clone()),
            advisor_model: Some(saved.clone()),
            ..Default::default()
        };
        let dir = tempfile::tempdir().expect("temp dir");
        let settings = dir.path().join("run-settings.json");
        std::fs::write(
            &settings,
            r#"{"helperModel":{"model":"sample/settings-helper","effort":"high"},"advisorModel":{"model":"auto","effort":"max"},"model":"sample/other"}"#,
        )
        .expect("write settings");
        let roles = |launch: super::LaunchAdvice| super::opening_roles(false, false, None, &preferences, &launch);

        assert_eq!(roles(super::LaunchAdvice::read(true, None, false)), (None, None), "headless with the saved defaults only");
        assert_eq!(roles(super::LaunchAdvice::read(false, None, true)), (None, None), "a ledger worker with the saved defaults only");
        assert_eq!(
            roles(super::LaunchAdvice::read(false, None, false).with_exact_selection(true)),
            (None, None),
            "exact_selection suppresses both saved roles"
        );
        assert_eq!(
            roles(super::LaunchAdvice::read(true, Some(&settings), false)),
            (
                Some(tools::HelperModel { model: "sample/settings-helper".into(), effort: Some("high".into()) }),
                Some(tools::HelperModel { model: "auto".into(), effort: Some("max".into()) }),
            ),
            "headless with its own --settings helperModel and advisorModel"
        );
        assert_eq!(roles(super::LaunchAdvice::read(false, None, false)), (Some(saved_helper), Some(saved)), "a conversation the person opens");
    }
}

#[cfg(test)]
mod replay_tests {
    use super::{replay_items_from, replay_pages_from, user_input_history_from, ReplayCut, ReplayItem};
    use core_types::session::{ContentBlock, ConversationMessage};
    use runtime::message_stream::AgentResultStatus;

    #[test]
    fn a_replay_is_cut_where_a_turn_ended_and_a_cut_the_conversation_lost_cuts_nothing() {
        let text = |words: &str| ConversationMessage::assistant(vec![ContentBlock::Text { text: words.into() }]);
        let mut messages = vec![ConversationMessage::user_text("first"), text("one")];
        let first = ReplayCut::at_end(&messages).expect("a turn ended");
        messages.extend([ConversationMessage::user_text("second"), text("two")]);
        let second = ReplayCut::at_end(&messages).expect("a turn ended");

        // Each part stops at its cut; nothing follows the last one.
        let (pages, earlier) = replay_pages_from(&messages, &[first, second]);
        assert!(!earlier);
        assert_eq!(
            pages,
            vec![
                (vec![ReplayItem::User("first".into()), ReplayItem::Assistant("one".into())], Some(0)),
                (vec![ReplayItem::User("second".into()), ReplayItem::Assistant("two".into())], Some(1)),
            ]
        );
        // No cut: one part, as the whole replay was.
        let (whole, _) = replay_pages_from(&messages, &[]);
        assert_eq!(whole.len(), 1);
        assert_eq!(whole[0].0, replay_items_from(&messages));
        assert_eq!(whole[0].1, None);

        // The last turn was rewound and another took its place: the cut that
        // stood there is passed over, and the one before it still cuts.
        messages.truncate(2);
        messages.extend([ConversationMessage::user_text("again"), text("three")]);
        let (pages, _) = replay_pages_from(&messages, &[first, second]);
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].1, Some(0));
        assert_eq!(pages[1], (vec![ReplayItem::User("again".into()), ReplayItem::Assistant("three".into())], None));

        // A compaction put a summary where the first turn was: nothing cuts.
        messages[1] = text("a summary of what came before");
        let (pages, _) = replay_pages_from(&messages, &[first, second]);
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].1, None);
        // An empty conversation has no place to cut at.
        assert_eq!(ReplayCut::at_end(&[]), None);
    }

    #[test]
    fn replay_pairs_tool_results_with_their_calls_and_skips_thinking() {
        let mut result = ConversationMessage::user_text("");
        result.blocks = vec![ContentBlock::ToolResult {
            tool_use_id: "call-1".into(),
            tool_name: "bash".into(),
            output: "hello".into(),
            is_error: false,
            images: Vec::new(),
        }];
        let messages = vec![
            ConversationMessage::user_text("ls 해줘"),
            ConversationMessage::assistant(vec![
                ContentBlock::Thinking { thinking: "…".into(), signature: String::new() },
                ContentBlock::Text { text: "확인하겠습니다.".into() },
                ContentBlock::ToolUse { id: "call-1".into(), name: "bash".into(), input: "ls".into() },
            ]),
            result,
            ConversationMessage::assistant(vec![ContentBlock::Text { text: "hello 하나뿐입니다.".into() }]),
        ];
        assert_eq!(
            replay_items_from(&messages),
            vec![
                ReplayItem::User("ls 해줘".into()),
                ReplayItem::Assistant("확인하겠습니다.".into()),
                ReplayItem::ToolCall { name: "bash".into(), input: "ls".into(), output: Some("hello".into()), is_error: false, outcome: Some(crate::tui::tools::ToolOutcomeKind::Succeeded) },
                ReplayItem::Assistant("hello 하나뿐입니다.".into()),
            ]
        );
    }

    #[test]
    fn replay_hides_wire_reasoning_passports_from_assistant_cells() {
        let messages = vec![ConversationMessage::assistant(vec![
            ContentBlock::Text {
                text: "[earlier reasoning]\nprivate carried thought".into(),
            },
            ContentBlock::Text {
                text: "visible answer".into(),
            },
        ])];

        assert_eq!(
            replay_items_from(&messages),
            vec![ReplayItem::Assistant("visible answer".into())]
        );
    }

    #[test]
    fn replay_restores_agent_result_without_model_only_preambles() {
        let persisted = "[Task notification — a background agent you launched finished while this turn was still running. Its result follows. This is a host notification, not a user message: use the result now where it affects your current work, and account for it before ending the turn.]\n\n\
                         [task notification — background agent `runtime-scout` (id: agent-7) finished. To follow up without losing its context, use SendMessage with that id/name as `to` to continue this agent]\n\n\
                         found the bug\nverification passed";
        let message = ConversationMessage::user_text(persisted);

        assert_eq!(
            replay_items_from(std::slice::from_ref(&message)),
            vec![ReplayItem::AgentResult {
                label: "runtime-scout".into(),
                status: AgentResultStatus::Completed,
                summary: None,
                body: "found the bug\nverification passed".into(),
            }]
        );
        let ContentBlock::Text { text } = &message.blocks[0] else {
            panic!("fixture must remain text");
        };
        assert!(text.contains("use SendMessage"), "wire text was rewritten");
    }

    #[test]
    fn resume_composer_seed_keeps_only_real_user_inputs() {
        let notification = "[task notification — background agent `runtime-scout` (id: agent-7) \
                            finished. To follow up without losing its context, use SendMessage with \
                            that id/name as `to` to continue this agent]\n\nfound the bug";
        let mut tool_message = ConversationMessage::user_text("tool payload");
        tool_message.role = core_types::session::MessageRole::Tool;
        let messages = vec![
            ConversationMessage::user_text("first question"),
            ConversationMessage::assistant(vec![ContentBlock::Text {
                text: "answer".into(),
            }]),
            ConversationMessage::user_text(notification),
            ConversationMessage::user_text(format!(
                "{}change course",
                runtime::STEERING_ECHO_PREFIX
            )),
            tool_message,
            ConversationMessage::user_text("literal mention of ⤷ steering: stays"),
            ConversationMessage::user_text("second\nquestion"),
        ];

        assert_eq!(
            user_input_history_from(&messages),
            vec![
                "first question".to_string(),
                "literal mention of ⤷ steering: stays".to_string(),
                "second\nquestion".to_string(),
            ]
        );
    }
}

/// What the host must ARM on the way into a turn.
///
/// Every entry here started the same way: a capability built on both ends,
/// documented, consumed by careful runtime code — and switched on by nobody.
/// The tests are source reads because a terminal and a provider are not
/// available in a unit test; the behaviour each one guards is pinned in the
/// runtime's own integration tests.
#[cfg(test)]
mod turn_arming_tests {
    /// The interactive host must ARM the progress-gated deadline extension.
    ///
    /// Everything else existed: the policy, its defaults (2 pushes of 30
    /// minutes), its env overrides, and a careful consumer in the turn loop
    /// that extends only on fresh progress, caps the count, and announces it.
    /// Nothing set it, so `deadline_extension` stayed `None` and the blunt
    /// 60-minute cut — the one that consumer's own comment blames for
    /// "interrupting the legitimate long audit or deploy pipeline" — was the
    /// entire policy.
    ///
    /// A terminal is not available here, so this reads the source the way the
    /// USAGE drift guard does, and pins the two things that make it work: it
    /// is armed BESIDE the deadline it extends (so both are re-read every
    /// turn), and it comes from the env reader rather than a literal.
    #[test]
    fn the_turn_arms_the_deadline_extension_beside_the_deadline() {
        let source = include_str!("plain_session.rs");
        let budgets = source
            .find("runtime::env_turn_budgets(attendance)")
            .expect("the per-turn budget block exists");
        let arm = source
            .find("set_deadline_extension(runtime::env_deadline_extension())")
            .expect("the extension is armed from the env policy, not a literal");
        assert!(
            arm > budgets,
            "the extension must be armed inside the per-turn budget block, so an \
             env change takes effect next turn like the deadline itself"
        );
        // Same block: no other turn-entry site may sit between them.
        let between = &source[budgets..arm];
        assert!(
            !between.contains("fn "),
            "the arming drifted out of the budget block: {:?}",
            &between[..between.len().min(200)]
        );
    }

    /// `/model` rebuilds the runtime around the same session, and what the old
    /// runtime learned about a gateway goes with it: the new runtime is handed
    /// the gateways that refused zo's recalled memory before the old one is
    /// dropped. The behaviour is pinned in the runtime's own
    /// `a_runtime_taking_over_the_session_keeps_recall_withheld_from_a_refusing_gateway`;
    /// what can only be checked here is that the one place that swaps
    /// runtimes hands the set over (09-12: after `/model` the memory rode
    /// again and the refusal cost one more request).
    #[test]
    fn a_rebuilt_runtime_inherits_the_gateways_that_refused_recall() {
        let whole = include_str!("plain_session.rs");
        let source = &whole[..whole.find("#[cfg(test)]").expect("tests live at the end")];
        let swap = source.find("fn replace_runtime(").expect("the one runtime swap");
        let body = &source[swap..];
        let body = &body[..body.find("\n    }\n").expect("its body ends")];
        let read = body
            .find("gateways_refusing_recall")
            .expect("the swap reads what the old runtime withheld");
        let handed = body
            .find(".withhold_recall_from(")
            .expect("the swap hands it to the new runtime");
        let dropped = body
            .find("std::mem::replace(&mut self.runtime, new_runtime)")
            .expect("the swap drops the old runtime");
        assert!(read < handed && handed < dropped, "read, hand over, then drop");
    }

    /// Esc while a tool runs. The runtime's dispatch `select!` has exactly two
    /// arms — the tool finishing, and a [`runtime::ToolCancelSignal`] — so the
    /// two flags `cancel_turn` raises are read by nobody while a tool is in
    /// flight. The behaviour is pinned end to end in the runtime's own
    /// `a_signal_installed_by_the_host_cancels_a_running_tool`; what can only
    /// be checked here is that the host installs *its own* handle, and installs
    /// it every turn.
    ///
    /// Every turn matters as much as at all: this runtime is rebuilt on a model
    /// or permission switch, and a signal installed once at construction goes
    /// with it — Esc would come back to life dead, silently, exactly the way it
    /// was before.
    #[test]
    fn the_turn_arms_the_hosts_own_tool_cancel_signal() {
        // Production half only: this file's own tests quote the strings below,
        // and `include_str!` reads the whole file.
        let whole = include_str!("plain_session.rs");
        let source = &whole[..whole.find("#[cfg(test)]").expect("tests live at the end")];
        let budgets = source
            .find("runtime::env_turn_budgets(attendance)")
            .expect("the per-turn budget block exists");
        let arm = source
            .find("set_tool_cancel_signal(self.tool_cancel.clone())")
            .expect("the signal installed is the host's own field, not a fresh one");
        assert!(
            arm > budgets,
            "the signal must be armed inside the per-turn budget block, so a runtime \
             rebuilt for a model or permission switch is re-armed on the next turn"
        );
        let between = &source[budgets..arm];
        assert!(
            !between.contains("fn "),
            "the arming drifted out of the budget block: {:?}",
            &between[..between.len().min(200)]
        );
        // A fresh signal here would be armed and instantly orphaned: the
        // runtime would watch an epoch no key press can reach.
        assert!(
            !source.contains("set_tool_cancel_signal(runtime::ToolCancelSignal::new())"),
            "the runtime must watch the epoch the host holds, not a new one"
        );
    }

    /// The other half of the same wire: the key press has to fire it, and fire
    /// it **last**. The freed turn walks straight into the next stream race,
    /// which reads the abort flag — so the flag must already be up when the
    /// tool lets go, or the turn resumes and keeps working.
    #[test]
    fn cancelling_a_turn_fires_the_signal_after_both_flags() {
        let source = include_str!("turn_scaffold.rs");
        let body = source
            .split("pub(crate) fn cancel_turn(&self)")
            .nth(1)
            .expect("cancel_turn exists");
        let body = &body[..body.find("\n    }").expect("its body ends")];
        let flag = body
            .find("self.abort.abort()")
            .expect("cancel_turn raises the hook abort flag");
        let fire = body
            .find("self.tool_cancel.cancel_running_tools()")
            .expect("cancel_turn releases a tool that is running right now");
        assert!(
            fire > flag,
            "the signal must fire after the flags are up, or the freed turn \
             starts another request before anything reads them"
        );
    }

    /// A person's turn runs until it ends, the way it does in Claude Code and
    /// Codex: the host asks for its budgets with the attendance of THIS turn,
    /// and attendance is read from both signals that mean "nobody can press
    /// Esc" — the launch's `headless` flag and the runtime's autonomous
    /// surface (a goal-controller or window-driven turn). Drop either and a
    /// class of turn silently gets the wrong default: a headless run with no
    /// net, or a person's long orchestration cut at sixty minutes again.
    #[test]
    fn the_turn_asks_for_budgets_with_its_own_attendance() {
        let whole = include_str!("plain_session.rs");
        let source = &whole[..whole.find("#[cfg(test)]").expect("tests live at the end")];
        let budgets = source
            .find("runtime::env_turn_budgets(attendance)")
            .expect("the budgets are asked for with the turn's attendance");
        let decided = source[..budgets]
            .rfind("let attendance = if self.headless || inner.is_autonomous_surface()")
            .expect("attendance is decided from the headless flag and the autonomous surface");
        assert!(
            !source[decided..budgets].contains("fn "),
            "attendance must be decided in the budget block itself, so it is \
             re-read every turn like the budgets"
        );
        assert!(
            source.contains("headless: options.headless,"),
            "the host keeps the launch's headless flag for its turns"
        );
        // The runtime's own guards (the repetition guard) read the same
        // answer: a person's turn is skipped-and-told, never ended, by them.
        assert!(
            source[decided..budgets].contains("inner.set_attendance(attendance);")
                && source[decided..budgets].contains("runtime::declare_attendance(attendance);"),
            "the runtime — and the process, for the helpers it spawns — is told who can \
             stop the turn, in the same block"
        );
        assert!(
            !source.contains("env_turn_budgets(runtime::Attendance::Attended)")
                && !source.contains("env_turn_budgets(runtime::Attendance::Unattended)"),
            "no turn site may hard-code its attendance"
        );
    }

    /// The policy the host arms is the documented one: with nothing named, a
    /// quiet window pushed on half an hour at a time for as long as the turn
    /// keeps making progress — no count (t-12076). The runtime's own test walks
    /// the rest of the table: a named deadline is a wall, a named count caps.
    #[test]
    fn the_env_policy_is_half_hour_pushes_with_no_count_unless_somebody_names_one() {
        // Defaults, with nothing in the environment.
        let extension = runtime::env_deadline_extension().expect("on by default");
        assert_eq!(extension.max, None, "no cap on pushes nobody capped");
        assert_eq!(extension.step.as_secs(), 30 * 60, "half an hour each");
    }
}

#[cfg(test)]
mod prompt_mode_tests {
    /// A run with nobody at the keyboard must be TOLD so.
    ///
    /// `PromptMode::Autonomous` existed — "the user is not watching in real
    /// time and cannot answer questions mid-task" — and nothing ever selected
    /// it. Every zo run, piped or redirected or `--plain`, carried the
    /// interactive contract instead, which tells the model to stop and ask
    /// when it needs a decision. In a pipe that is not caution, it is a
    /// stalled run: the question reaches nobody.
    ///
    /// This is not a token win — the autonomous section is about 70 tokens
    /// LARGER. It is a correctness one.
    #[test]
    fn a_headless_surface_gets_the_autonomous_contract() {
        // The prompt reads the config home the env names (t-78118).
        let _lock = crate::test_env_lock();
        let dir = tempfile::tempdir().expect("temp dir");
        let build = |mode| {
            crate::conversation_support::build_system_prompt_for_mode(
                dir.path(),
                mode,
                "claude-opus-5",
                tools::ToolOffer::default(),
                None,
                false,
            )
            .expect("prompt builds")
            .join("\n")
        };

        let headless = build(runtime::PromptMode::Autonomous);
        assert!(headless.contains("# Operating autonomously"), "headless");
        assert!(
            headless.contains("cannot answer questions mid-task"),
            "the reason must travel with the rule"
        );
        assert!(
            !headless.contains("# Finishing the turn"),
            "a pipe must not be told a human is waiting"
        );

        let interactive = build(runtime::PromptMode::Interactive);
        assert!(interactive.contains("# Finishing the turn"), "interactive");
        assert!(!interactive.contains("# Operating autonomously"));
    }

    /// And the surface must actually pick it.
    ///
    /// The parser only sees `--plain`; a pipe or a redirect is just as
    /// headless, so the tty check has to happen — and it has to happen BEFORE
    /// the session opens, because the prompt is frozen at creation and
    /// replayed verbatim on resume. Read from the source the way the USAGE
    /// drift guard is, because a terminal is not available in a unit test.
    #[test]
    fn main_decides_the_surface_before_opening_the_session() {
        let source = include_str!("../main.rs");
        let decide = source
            .find("launch.open.headless")
            .expect("main sets the surface");
        let open = source
            .find("PlainSession::open")
            .expect("main opens the session");
        assert!(
            decide < open,
            "the surface must be decided before the session freezes its prompt"
        );
        let head = &source[..decide];
        for signal in ["render.plain", "stdin().is_terminal()", "stdout().is_terminal()"] {
            assert!(
                head.contains(signal),
                "the surface check lost {signal} — a redirect would read as interactive"
            );
        }
    }
}

#[cfg(test)]
mod background_default_tests {
    /// The interactive TUI must actually OPT IN to the detached default.
    ///
    /// This is the half that was missing. The context cell existed and the
    /// dispatcher already read it (`inp.background = Some(ctx
    /// .background_agent_default())`), so the mechanism tested fine — but no
    /// host ever called the setter, the cell stayed `false`, and every `Agent`
    /// call that omitted `background` blocked the turn against a schema that
    /// promised the opposite. A blocked turn has no boundary to deliver a
    /// steer into, which is how "말을 걸어도 대답이 없다" happened.
    ///
    /// The call sits in `tui::run`, which needs a real terminal, so this reads
    /// the source the way the USAGE drift guard does — the same technique that
    /// caught `--continue` missing from the help text.
    #[test]
    fn the_interactive_tui_opts_into_the_detached_agent_default() {
        let source = include_str!("../tui/app.rs");
        let run = source
            .split_once("pub async fn run(")
            .expect("tui::run exists")
            .1;
        let body = run.split_once("enable_raw_mode()").expect("raw mode entry").0;
        assert!(
            body.contains("set_background_agent_default(true)"),
            "tui::run no longer opts into the detached default — an omitted \
             `background` will block the turn again, and a blocked turn cannot \
             answer a steer"
        );
    }

    #[test]
    fn the_project_home_is_the_sessions_directorys_parent() {
        let path = std::path::Path::new("/h/.zo/projects/repo-abc/sessions/session-1.jsonl");
        assert_eq!(
            super::project_home_of(path).as_deref(),
            Some(std::path::Path::new("/h/.zo/projects/repo-abc"))
        );
        assert_eq!(super::project_home_of(std::path::Path::new("session.jsonl")), None);
    }
}

/// A reopened conversation runs on its own model and effort, not on the
/// default the last `/model` anywhere saved for new sessions.
#[cfg(test)]
mod opening_selection_tests {
    use super::super::plan_execution::ModelSelection;
    use super::{
        last_answer_model, opening_selection, selection_record, OpeningSelection,
        SelectionSources, DEFAULT_EFFORT,
    };
    use crate::effort::Effort;
    use crate::preferences::Preferences;
    use crate::resume::SessionSelection;

    // Ids no catalog alias names, so the stored and resolved spellings are
    // the ids themselves on any machine.
    const PANE_ONE: &str = "acme-pane-one-1";
    const PANE_TWO_FLASH: &str = "acme-pane-two-flash-1";
    const PANE_THREE: &str = "acme-pane-three-1";

    fn saved_default(model: &str, effort: Effort) -> Preferences {
        Preferences {
            model: Some(model.to_string()),
            effort: Some(effort),
            ..Preferences::default()
        }
    }

    fn reopen(
        recorded: Option<&SessionSelection>,
        last_answer: Option<&str>,
        preferences: &Preferences,
    ) -> OpeningSelection {
        opening_selection(&SelectionSources {
            exact: false,
            launch_model: crate::DEFAULT_MODEL,
            launch_effort: None,
            recorded,
            last_answer_model: last_answer,
            preferences,
        })
    }

    #[test]
    fn three_panes_come_back_from_a_restart_each_on_its_own_model() {
        // Pane three's `/model` was the last save: the default for NEW sessions.
        let defaults = saved_default(PANE_THREE, Effort::Max);
        let one = SessionSelection::of(Some(PANE_ONE), Some(Effort::Xhigh));
        let two = SessionSelection::of(Some(PANE_TWO_FLASH), Some(Effort::High));

        let reopened_one = reopen(Some(&one), None, &defaults);
        assert_eq!(reopened_one.model, PANE_ONE);
        assert_eq!(reopened_one.effort, Effort::Xhigh);
        assert_eq!(reopened_one.origins, ("session", "session"));
        assert_eq!(reopened_one.model_selection, ModelSelection::Pinned);

        let reopened_two = reopen(Some(&two), None, &defaults);
        assert_eq!(reopened_two.model, PANE_TWO_FLASH);
        assert_eq!(reopened_two.effort, Effort::High);
        assert!(reopened_two.person_chose_the_model());
    }

    #[test]
    fn a_conversation_from_before_records_reopens_on_its_last_answers_model() {
        let defaults = saved_default(PANE_THREE, Effort::Max);
        let reopened = reopen(None, Some(PANE_TWO_FLASH), &defaults);
        assert_eq!(reopened.model, PANE_TWO_FLASH);
        assert_eq!(reopened.origins, ("session", "preferences"));
        assert_eq!(reopened.effort, Effort::Max, "no record names its effort");
    }

    #[test]
    fn a_new_conversation_opens_on_the_saved_default() {
        let defaults = saved_default(PANE_THREE, Effort::Max);
        let opened = reopen(None, None, &defaults);
        assert_eq!(opened.model, PANE_THREE);
        assert_eq!(opened.effort, Effort::Max);
        assert_eq!(opened.origins, ("preferences", "preferences"));
        assert_eq!(opened.model_selection, ModelSelection::Pinned);
    }

    #[test]
    fn a_launch_flag_still_outranks_the_conversations_record() {
        let defaults = saved_default(PANE_THREE, Effort::Max);
        let one = SessionSelection::of(Some(PANE_ONE), Some(Effort::Xhigh));
        let launched = opening_selection(&SelectionSources {
            exact: false,
            launch_model: PANE_TWO_FLASH,
            launch_effort: Some(Effort::Low),
            recorded: Some(&one),
            last_answer_model: Some(PANE_ONE),
            preferences: &defaults,
        });
        assert_eq!(launched.model, PANE_TWO_FLASH);
        assert_eq!(launched.effort, Effort::Low);
        assert_eq!(launched.origins, ("launch", "launch"));
        assert!(!launched.person_chose_the_model());

        // An exact launch contract takes its model as spelled, even the
        // default's own spelling.
        let exact = opening_selection(&SelectionSources {
            exact: true,
            launch_model: crate::DEFAULT_MODEL,
            launch_effort: None,
            recorded: Some(&one),
            last_answer_model: None,
            preferences: &defaults,
        });
        assert_eq!(exact.model, crate::DEFAULT_MODEL);
        assert_eq!(exact.model_selection, ModelSelection::Pinned);
        assert_eq!(exact.origins.1, "session", "its effort is still its own");
    }

    #[test]
    fn a_router_chosen_conversation_stays_automatic() {
        let nothing_saved = Preferences::default();
        let fresh = reopen(None, Some(PANE_ONE), &nothing_saved);
        assert_eq!(fresh.model, crate::DEFAULT_MODEL);
        assert_eq!(fresh.model_selection, ModelSelection::Automatic);
        assert_eq!(fresh.origins, ("launch", "default"));
        assert_eq!(fresh.effort, DEFAULT_EFFORT);

        // Its record names no model, and its last answer does not pin one.
        let record = selection_record(fresh.model_selection, &fresh.model, Some(fresh.effort));
        assert_eq!(record.model(), None);
        let reopened = reopen(Some(&record), Some(PANE_ONE), &nothing_saved);
        assert_eq!(reopened.model_selection, ModelSelection::Automatic);
        assert_eq!(reopened.origins.1, "session");

        // Another pane's `/model` saved a default since; this conversation
        // still comes back on the router's choice, not on that pane's model.
        let saved_since = saved_default(PANE_THREE, Effort::Max);
        let restarted = reopen(Some(&record), Some(PANE_ONE), &saved_since);
        assert_eq!(restarted.model, crate::DEFAULT_MODEL);
        assert_eq!(restarted.model_selection, ModelSelection::Automatic);
        assert_eq!(restarted.origins, ("launch", "session"));
        assert!(!restarted.person_chose_the_model());
        assert_eq!(restarted.effort, DEFAULT_EFFORT, "its own effort, not the saved Max");
    }

    #[test]
    fn the_last_answer_is_the_newest_assistant_message_that_names_a_model() {
        let mut session = runtime::Session::new();
        let mut answered = |model: Option<&str>| {
            let mut message = runtime::ConversationMessage::assistant(Vec::new());
            message.model = model.map(str::to_string);
            session.push_message(message).expect("push");
        };
        answered(Some(PANE_ONE));
        answered(Some(PANE_TWO_FLASH));
        answered(None);
        session
            .push_message(runtime::ConversationMessage::user_text("next"))
            .expect("push");
        assert_eq!(last_answer_model(&session), Some(PANE_TWO_FLASH));
        assert_eq!(last_answer_model(&runtime::Session::new()), None);
    }

    /// The record of a conversation pinned to a model a provider of the
    /// person's own serves names that provider, and holds a later reopen of
    /// it there (152).
    #[test]
    fn a_pinned_conversations_record_names_the_persons_provider_it_runs_at() {
        let _env_lock = crate::test_env_lock();
        let config_home = crate::support::temp_dir("selection-record-provider");
        let _config_home = crate::support::EnvVarGuard::set(
            "ZO_CONFIG_HOME",
            Some(config_home.to_str().expect("utf8 config home")),
        );
        let _zo_home = crate::support::EnvVarGuard::set("ZO_HOME", None);
        let _custom = crate::support::EnvVarGuard::set(api::CUSTOM_PROVIDERS_ENV, None);
        api::refresh_custom_providers_from_json(
            r#"[{"name":"zqown","base_url":"https://zqown.invalid/v1","requires_auth":false,"models":["gpt-zq-oss"]}]"#,
        )
        .expect("custom providers");
        let record = selection_record(ModelSelection::Pinned, "gpt-zq-oss", Some(Effort::High));
        assert_eq!(record.reopen_refusal("gpt-zq-oss"), None);
        api::refresh_custom_providers_from_json("[]").expect("the row goes");
        assert!(record.reopen_refusal("gpt-zq-oss").is_some(), "the record holds the reopen to zqown");
        // A router-chosen conversation records no model, and holds nothing.
        let automatic = selection_record(ModelSelection::Automatic, "gpt-zq-oss", None);
        assert_eq!(automatic.reopen_refusal("gpt-zq-oss"), None);
    }
}

/// Resuming a long conversation reads it in steps and says how far it is
/// (t-95970 C2): a few reports per file however large, the last at the
/// file's size, and a cancel between steps stops the read there.
#[cfg(test)]
mod resume_progress_tests {
    use super::prepare_resume_with_progress;

    /// A saved conversation of about 4 MiB: 2,000 prompts of 2 KiB each.
    fn large_fixture(dir: &std::path::Path) -> (std::path::PathBuf, usize) {
        let mut session = runtime::Session::new();
        let prompts = 2_000;
        for index in 0..prompts {
            session
                .push_user_text(format!("fixture prompt {index} {}", "x".repeat(2_048)))
                .expect("push a fixture prompt");
        }
        let path = dir.join("large-fixture.jsonl");
        session.save_to_path(&path).expect("save the fixture");
        (path, prompts)
    }

    #[test]
    fn a_large_conversation_reports_bounded_steps_up_to_its_size() {
        let dir = tempfile::tempdir().expect("a fixture folder");
        let (path, prompts) = large_fixture(dir.path());
        let size = std::fs::metadata(&path).expect("the fixture's size").len();
        assert!(size > 4 * 1024 * 1024, "the fixture is large: {size} bytes");
        let mut steps = Vec::new();
        let prepared = prepare_resume_with_progress(&path.to_string_lossy(), |read, total| {
            steps.push((read, total));
            true
        })
        .expect("the fixture opens");
        assert_eq!(prepared.session.messages.len(), prompts, "every prompt was read");
        assert!(steps.len() >= 4, "a 4 MiB read reports more than once: {steps:?}");
        assert!(steps.len() <= 21, "no report per record — at most one per twentieth: {steps:?}");
        assert!(steps.windows(2).all(|pair| pair[0].0 < pair[1].0), "each step reads further: {steps:?}");
        assert!(steps.iter().all(|&(read, total)| total == size && read <= total), "{steps:?}");
        assert_eq!(steps.last().map(|step| step.0), Some(size), "the last step is the whole file");
    }

    #[test]
    fn a_cancel_between_steps_stops_the_read_there() {
        let dir = tempfile::tempdir().expect("a fixture folder");
        let (path, _) = large_fixture(dir.path());
        let size = std::fs::metadata(&path).expect("the fixture's size").len();
        let mut steps = Vec::new();
        let result = prepare_resume_with_progress(&path.to_string_lossy(), |read, total| {
            steps.push((read, total));
            steps.len() < 2
        });
        let error = result.err().expect("a cancelled read opens nothing");
        assert_eq!(error, super::RESUME_CANCELLED);
        assert_eq!(steps.len(), 2, "no step after the cancel: {steps:?}");
        assert!(steps[1].0 < size, "the read stopped before the end: {steps:?} of {size}");
    }

    #[test]
    fn a_small_conversation_reports_once() {
        let dir = tempfile::tempdir().expect("a fixture folder");
        let mut session = runtime::Session::new();
        session.push_user_text("one short prompt").expect("push");
        let path = dir.path().join("small.jsonl");
        session.save_to_path(&path).expect("save");
        let size = std::fs::metadata(&path).expect("size").len();
        let mut steps = Vec::new();
        prepare_resume_with_progress(&path.to_string_lossy(), |read, total| {
            steps.push((read, total));
            true
        })
        .expect("opens");
        assert_eq!(steps, vec![(size, size)]);
    }
}

#[cfg(test)]
mod opening_tool_list_tests {
    use super::{
        host_orchestration_for, load_stored_prompt, opening_tool_list, session_system_prompt_path, session_tool_list_path,
        store_system_prompt, withholds_person_only_tools, AllowedToolSet, StoredPrompt,
    };

    /// A run nobody attends is withheld the tools only a person answers — a
    /// new run, and a reopen of a run that was withheld them. A reopen whose
    /// stored text teaches them (one a person opened, or one zo 1.1.168
    /// opened) keeps them, so its text and tools stay the bytes they were, and
    /// a session a person attends is never withheld them (t-120813).
    #[test]
    fn a_run_nobody_attends_is_withheld_the_person_only_tools_and_a_reopen_follows_its_text() {
        let stored = |sections: &[&str]| StoredPrompt { sections: sections.iter().map(|section| (*section).to_string()).collect(), tools: None };
        let teaches = stored(&["# Zo", "# Clarifying questions\n - Use `AskUserQuestion` when …"]);
        let withheld = stored(&["# Zo", "# Task work\n - …"]);

        assert!(withholds_person_only_tools(true, None), "a new run nobody attends");
        assert!(withholds_person_only_tools(true, Some(&withheld)), "a reopen of a run that was withheld them");
        assert!(!withholds_person_only_tools(true, Some(&teaches)), "a reopen whose stored text teaches them keeps them");
        assert!(!withholds_person_only_tools(false, None), "a new session a person attends");
        assert!(!withholds_person_only_tools(false, Some(&withheld)), "a person reopening a run that was withheld them");
        assert!(!withholds_person_only_tools(false, Some(&teaches)), "a person reopening their own session");
    }

    /// Only a run nobody attends that reaches no ZeroCode ledger loses the
    /// host's split; a policy that never splits stays as its settings name it
    /// (t-120813).
    #[test]
    fn only_a_run_nobody_attends_without_the_ledger_loses_the_hosts_split() {
        use tools::HostOrchestration::{Auto, ModelLed, Off};
        assert_eq!(host_orchestration_for(Auto, true, false), ModelLed, "nobody attends and no ledger");
        assert_eq!(host_orchestration_for(Auto, false, false), Auto, "a person attends");
        assert_eq!(host_orchestration_for(Auto, true, true), Auto, "the ledger is reached");
        assert_eq!(host_orchestration_for(Auto, false, true), Auto, "a person attends a ledger pane");
        for policy in [ModelLed, Off] {
            for (headless, ledger) in [(true, false), (false, false), (true, true)] {
                assert_eq!(host_orchestration_for(policy, headless, ledger), policy, "{policy:?} never splits");
            }
        }
    }

    /// `headless_core` holds only a root run nobody attends, with nothing of
    /// the person's attached, to the core list. A session a person attends, a
    /// run the person attached tools to, a launch list and a pane child keep
    /// what they had, and only a headless root run without a list looks for
    /// the person's tools.
    #[test]
    fn headless_core_holds_only_a_bare_root_run_nobody_attends() {
        let _lock = crate::test_env_lock();
        let _overlay = crate::support::EnvVarGuard::set(
            api::MODEL_CONTEXT_WINDOWS_ENV,
            Some(r#"{"models":[{"ids":["acme-coder-1"],"harness":{"edit_tool":"apply_patch","tool_set":"headless_core"}}]}"#),
        );
        let core: AllowedToolSet = ["bash", "read_file", "write_file", "apply_patch"].map(String::from).into();
        let launch: AllowedToolSet = ["bash".to_string()].into();
        let looked = std::cell::Cell::new(0_u32);
        let open = |launch: Option<&AllowedToolSet>, root: bool, headless: bool, attached: bool| {
            opening_tool_list(launch, root, None, headless, "acme-coder-1", || {
                looked.set(looked.get() + 1);
                attached
            })
        };

        assert_eq!(open(None, true, true, false), Some(core), "a bare root run nobody attends");
        assert_eq!(open(None, true, true, true), None, "the person's MCP server, plugin tool or skill keeps every tool");
        assert_eq!(open(None, true, false, false), None, "a session a person attends keeps every tool");
        assert_eq!(open(Some(&launch), true, true, false), Some(launch.clone()), "a launch list wins");
        assert_eq!(open(None, false, true, false), None, "a pane child keeps what its parent resolved");
        assert_eq!(looked.get(), 2, "only a headless root run without a list looks for the person's tools");
    }

    /// A reopen sends the prompt it stored. When a run nobody attends reopens
    /// a root session without a launch list, the session is given the list
    /// kept beside that prompt, whatever its profile would give a new run now:
    /// a run 1.1.158 opened on every tool keeps every tool where a new run
    /// would get the core four, and a run opened on the core four keeps them.
    /// A person who reopens a session gets what the run decides now, as a new
    /// session would and as 1.1.159 gave it — every tool under `headless_core`,
    /// even beside a prompt built for four. A launch list still wins, a pane
    /// child keeps what its parent resolved, and nobody looks for the person's
    /// tools.
    #[test]
    fn a_reopen_nobody_attends_keeps_its_list_and_a_person_gets_what_the_run_decides() {
        let _lock = crate::test_env_lock();
        let _overlay = crate::support::EnvVarGuard::set(
            api::MODEL_CONTEXT_WINDOWS_ENV,
            Some(r#"{"models":[{"ids":["acme-coder-1"],"harness":{"edit_tool":"apply_patch","tool_set":"headless_core"}}]}"#),
        );
        let core: AllowedToolSet = ["bash", "read_file", "write_file", "apply_patch"].map(String::from).into();
        let launch: AllowedToolSet = ["bash".to_string()].into();
        let stored = |tools: Option<&AllowedToolSet>| StoredPrompt { sections: vec!["# Zo".to_string()], tools: tools.cloned() };
        let reopen = |launch: Option<&AllowedToolSet>, root: bool, stored: &StoredPrompt, headless: bool| {
            opening_tool_list(launch, root, Some(stored), headless, "acme-coder-1", || panic!("a reopen does not look for the person's tools"))
        };

        let a_new_session_a_person_opens = opening_tool_list(None, true, None, false, "acme-coder-1", || panic!("a person's run is not held"));
        assert_eq!(a_new_session_a_person_opens, None, "a new session a person opens under headless_core gets every tool");

        assert_eq!(reopen(None, true, &stored(None), true), None, "a run opened on every tool keeps every tool");
        assert_eq!(
            reopen(None, true, &stored(Some(&core)), false),
            a_new_session_a_person_opens,
            "a person reopening a core run gets what the run decides now: every tool"
        );
        assert_eq!(reopen(None, true, &stored(None), false), a_new_session_a_person_opens, "a person reopening a run opened on every tool gets the same");
        assert_eq!(reopen(None, true, &stored(Some(&core)), true), Some(core.clone()), "a core run reopened nobody attending keeps them");
        assert_eq!(reopen(Some(&launch), true, &stored(Some(&core)), false), Some(launch.clone()), "a launch list wins");
        assert_eq!(reopen(None, false, &stored(Some(&core)), true), None, "a pane child keeps what its parent resolved");
    }

    /// The tool list is stored beside the prompt and read back with it. Every
    /// tool is no list, and takes away one an earlier prompt of the session
    /// left, but no file that is not such a list; a prompt stored before lists
    /// were kept, or beside a file that does not read as a list, reads as every
    /// tool; a list without a usable prompt is no stored prompt at all.
    #[test]
    fn a_stored_prompt_keeps_the_tool_list_it_was_built_for() {
        let folder = tempfile::tempdir().expect("a session folder");
        let session = folder.path().join("session-1.jsonl");
        let sections = vec!["# Zo".to_string(), "fixed".to_string()];
        let core: AllowedToolSet = ["bash", "read_file", "write_file", "apply_patch"].map(String::from).into();
        let read = || load_stored_prompt(&session).map(|stored| (stored.sections, stored.tools));

        store_system_prompt(&session, &sections, Some(&core));
        assert_eq!(read(), Some((sections.clone(), Some(core.clone()))));

        store_system_prompt(&session, &sections, None);
        assert!(!session_tool_list_path(&session).exists(), "every tool is no list");
        assert_eq!(read(), Some((sections.clone(), None)));

        std::fs::write(session_tool_list_path(&session), b"not a list").expect("an unreadable list");
        assert_eq!(read(), Some((sections.clone(), None)), "a list that cannot be read is every tool");
        store_system_prompt(&session, &sections, None);
        assert_eq!(
            std::fs::read(session_tool_list_path(&session)).ok().as_deref(),
            Some(&b"not a list"[..]),
            "a file that is no list of this store's is left as it was"
        );

        std::fs::remove_file(session_tool_list_path(&session)).expect("the file that is no list goes");
        store_system_prompt(&session, &sections, Some(&core));
        std::fs::remove_file(session_system_prompt_path(&session)).expect("the prompt goes");
        assert!(read().is_none(), "a list without a prompt is no stored prompt");
    }

    /// A run the headless core switch opened (zo 1.1.178 to 1.1.188) stored
    /// its profile beside its list (`"profile":"core"`). That list still reads
    /// as this store's, with its six tools, and a reopen nobody attends is
    /// given them with the prompt stored beside it.
    #[test]
    fn a_list_a_core_run_stored_with_its_profile_still_opens() {
        let folder = tempfile::tempdir().expect("a session folder");
        let session = folder.path().join("session-1.jsonl");
        std::fs::write(session_system_prompt_path(&session), br##"["# Zo","fixed"]"##).expect("the stored prompt");
        std::fs::write(
            session_tool_list_path(&session),
            br#"{"tools":["TaskOutput","TaskStop","apply_patch","bash","read_file","write_file"],"profile":"core"}"#,
        )
        .expect("the stored list");
        let six: AllowedToolSet =
            ["TaskOutput", "TaskStop", "apply_patch", "bash", "read_file", "write_file"].map(String::from).into();

        let stored = load_stored_prompt(&session).expect("the stored prompt opens");
        assert_eq!(stored.sections, ["# Zo", "fixed"]);
        assert_eq!(stored.tools.as_ref(), Some(&six), "the list reads with its six tools");
        assert_eq!(
            opening_tool_list(None, true, Some(&stored), true, "acme-coder-1", || false),
            Some(six),
            "a reopen nobody attends is given them"
        );

        store_system_prompt(&session, &stored.sections, None);
        assert!(!session_tool_list_path(&session).exists(), "it reads as a list of this store's");
    }

    /// The person's file of the list's name is not written over (t-112277):
    /// beside a transcript reopened by its path, `<stem>.tools` may be theirs.
    /// It keeps its bytes and its mode, and no prompt is stored beside it — a
    /// list that cannot stand keeps the prompt back, as a failed write does. A
    /// list of this store's is written over as before.
    #[test]
    fn a_tool_list_is_not_written_over_the_persons_file_of_its_name() {
        let folder = tempfile::tempdir().expect("a session folder");
        let session = folder.path().join("notes.jsonl");
        let list = session_tool_list_path(&session);
        let sections = vec!["# Zo".to_string(), "fixed".to_string()];
        let core: AllowedToolSet = ["bash", "read_file", "write_file", "apply_patch"].map(String::from).into();
        std::fs::write(&list, b"the person's notes\n").expect("the person's file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&list, std::fs::Permissions::from_mode(0o644)).expect("the person's mode");
        }

        store_system_prompt(&session, &sections, Some(&core));
        assert_eq!(std::fs::read(&list).expect("the person's file stays"), b"the person's notes\n", "the person's file keeps its bytes");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&list).expect("its mode").permissions().mode() & 0o777;
            assert_eq!(mode, 0o644, "the person's file keeps its mode");
        }
        assert!(!session_system_prompt_path(&session).exists(), "no prompt is stored beside a list that could not stand");
        assert!(load_stored_prompt(&session).is_none(), "the session builds its prompt afresh");

        std::fs::remove_file(&list).expect("the person's file goes");
        store_system_prompt(&session, &sections, Some(&core));
        let read: AllowedToolSet = ["read_file"].map(String::from).into();
        store_system_prompt(&session, &sections, Some(&read));
        assert_eq!(
            load_stored_prompt(&session).map(|stored| (stored.sections, stored.tools)),
            Some((sections, Some(read))),
            "a list of this store's is written over"
        );
    }

    fn summary_fixture() -> runtime::TurnSummary {
        runtime::TurnSummary {
            assistant_messages: Vec::new(),
            tool_results: Vec::new(),
            prompt_cache_events: Vec::new(),
            iterations: 1,
            usage: runtime::TokenUsage::default(),
            turn_output_tokens: 7,
            auto_compaction: None,
            microcompact: None,
            deep_verification: None,
            verification_issues: Vec::new(),
            deep_verifier_parse: None,
            deep_verifier_model: None,
            budget_exhausted: None,
        }
    }

    #[tokio::test]
    async fn until_aborted_prefers_completion_over_abort_poll() {
        let abort = HookAbortSignal::new();
        abort.abort();
        let out = super::until_aborted(std::future::ready(42_u8), &abort).await;
        assert_eq!(out, Some(42));
    }

    #[test]
    fn resolve_turn_drive_result_preserves_completed_and_real_failure_on_late_user_cancel() {
        use super::TurnAborted;

        struct UnusedClient;
        impl runtime::ApiClient for UnusedClient {
            fn stream(
                &mut self,
                _request: runtime::ApiRequest,
            ) -> Result<Vec<runtime::AssistantEvent>, runtime::RuntimeError> {
                Ok(Vec::new())
            }
        }

        let dir = tempfile::tempdir().expect("temp dir");
        let make_rt = |signal: &HookAbortSignal| {
            let session = core_types::Session::new();
            let id = session.session_id.clone();
            let mut rt = runtime::ConversationRuntime::new(
                session,
                UnusedClient,
                runtime::StaticToolExecutor::new(),
                runtime::PermissionPolicy::new(PermissionMode::DangerFullAccess),
                vec!["system".to_string()],
            );
            rt.set_workspace_cwd(dir.path().to_path_buf());
            rt.set_hook_abort_signal(signal.clone());
            (rt, id)
        };

        let late_signal = HookAbortSignal::new();
        late_signal.abort();
        let late_flag = Arc::new(AtomicBool::new(true));
        let (mut rt_ok, _) = make_rt(&late_signal);
        let ok = super::resolve_turn_drive_result(
            &mut rt_ok,
            Some(Ok(summary_fixture())),
            &late_signal,
            &late_flag,
        )
        .expect("completed turn survives late cancel flag");
        assert_eq!(ok.turn_output_tokens, 7);

        let (mut rt_err, _) = make_rt(&late_signal);
        let real_err = super::resolve_turn_drive_result(
            &mut rt_err,
            Some(Err(TurnAborted::Failed("provider 500".to_string()))),
            &late_signal,
            &late_flag,
        )
        .expect_err("real provider failure survives concurrent cancel flag");
        assert_eq!(real_err, TurnAborted::Failed("provider 500".to_string()));

        let host_signal = HookAbortSignal::new();
        host_signal.abort_host();
        let host_flag = Arc::new(AtomicBool::new(false));
        let (mut rt_host, host_id) = make_rt(&host_signal);
        let host_err =
            super::resolve_turn_drive_result(&mut rt_host, None, &host_signal, &host_flag)
                .expect_err("host abort stays failure");
        assert_eq!(host_err, TurnAborted::Failed("turn aborted by host".to_string()));
        assert_eq!(
            runtime::turn_trace::read_session(dir.path(), &host_id)
                .last()
                .map(|record| record.outcome),
            Some(runtime::TurnOutcome::Failed)
        );

        let user_signal = HookAbortSignal::new();
        user_signal.abort();
        let user_flag = Arc::new(AtomicBool::new(true));
        let (mut rt_user, user_id) = make_rt(&user_signal);
        let user_err =
            super::resolve_turn_drive_result(&mut rt_user, None, &user_signal, &user_flag)
                .expect_err("user abort returns UserCancelled");
        assert_eq!(user_err, TurnAborted::UserCancelled);
        assert_eq!(
            runtime::turn_trace::read_session(dir.path(), &user_id)
                .last()
                .map(|record| record.outcome),
            Some(runtime::TurnOutcome::Cancelled)
        );
    }

    struct SseTestWorld {
        _root: tempfile::TempDir,
        cwd: PathBuf,
        previous_cwd: PathBuf,
        previous_env: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }

    impl SseTestWorld {
        fn new(base_url: &str) -> Self {
            let root = tempfile::tempdir().expect("temp dir");
            let make_dir = |name: &str| {
                let path = root.path().join(name);
                std::fs::create_dir(&path).expect("create dir");
                std::fs::canonicalize(path).expect("canonicalize")
            };
            let cwd = make_dir("workspace");
            let home = make_dir("home");
            let state = make_dir("state");
            let sessions = make_dir("sessions");
            std::fs::write(
                home.join("settings.json"),
                r#"{"smart":{"autoClassifier":"off","orchestration":"model"}}"#,
            )
            .expect("settings");
            let set_vars: [(&'static str, std::ffi::OsString); 11] = [
                ("HOME", home.clone().into_os_string()),
                ("USERPROFILE", home.clone().into_os_string()),
                ("ZO_CONFIG_HOME", home.into_os_string()),
                ("ZO_STATE_DIR", state.into_os_string()),
                ("ZO_SESSION_ROOT", sessions.into_os_string()),
                ("ANTHROPIC_BASE_URL", base_url.into()),
                ("ANTHROPIC_API_KEY", "test-dummy-key".into()),
                ("ZO_DISABLE_KEYCHAIN", "1".into()),
                ("ZO_DISABLE_EXTERNAL_CREDENTIALS", "1".into()),
                ("ZO_DISABLE_MODEL_DISCOVERY", "1".into()),
                ("ZO_TOOL_DIGEST", "off".into()),
            ];
            let unset_vars = [
                "ZO_HOME",
                "ANTHROPIC_AUTH_TOKEN",
                "ZO_EVENTS_BIND",
                "ZO_EVENTS_TOKEN",
                "ZO_EVENTS_ADDR_FILE",
            ];
            let mut previous_env = Vec::new();
            for (key, _) in &set_vars {
                previous_env.push((*key, std::env::var_os(key)));
            }
            for key in unset_vars {
                previous_env.push((key, std::env::var_os(key)));
                std::env::remove_var(key);
            }
            for (key, value) in &set_vars {
                std::env::set_var(key, value);
            }
            let previous_cwd = std::env::current_dir().expect("cwd");
            std::env::set_current_dir(&cwd).expect("set cwd");
            api::managed_account::clear();
            api::invalidate_claude_code_keychain_cache();
            crate::runtime_support::forget_cached_claude_auth();
            Self {
                _root: root,
                cwd,
                previous_cwd,
                previous_env,
            }
        }

        fn open(&self) -> PlainSession {
            PlainSession::open(OpenOptions {
                person_model_pin: Some("claude-sonnet-4-6".to_string()),
                cwd: self.cwd.clone(),
                model: "claude-sonnet-4-6".to_string(),
                permission_mode: PermissionMode::WorkspaceWrite,
                named_permission_mode: Some(PermissionMode::WorkspaceWrite),
                allowed_tools: None,
                disable_spawn_family: true,
                resume: None,
                mcp_config: None,
                effort: Some(Effort::Off),
                headless: true,
                exact_selection: true,
                teammate_harness: Some(TeammateHarness {
                    system_prompt: vec!["Hermetic turn race test.".to_string()],
                    inspection_shell: false,
                    permission_rules: None,
                }),
                parent_registry: None,
                remote_mcp: None,
            })
            .expect("open PlainSession")
        }
    }

    impl Drop for SseTestWorld {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.previous_cwd);
            for (key, value) in &self.previous_env {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
            crate::runtime_support::forget_cached_claude_auth();
            api::managed_account::clear();
        }
    }

    #[derive(Clone, Copy)]
    enum MockHttpMode {
        SseComplete,
        SseHangAfterStart,
        Http400Error,
    }

    async fn spawn_sse_server(
        mode: MockHttpMode,
        entered: Arc<tokio::sync::Notify>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let handle = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut head = Vec::new();
                let mut byte = [0_u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if socket.read_exact(&mut byte).await.is_err() {
                        break;
                    }
                    head.push(byte[0]);
                }
                let head_text = String::from_utf8_lossy(&head).to_ascii_lowercase();
                if let Some(length) = head_text
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:")?.trim().parse::<usize>().ok())
                {
                    let mut body = vec![0_u8; length];
                    let _ = socket.read_exact(&mut body).await;
                }
                match mode {
                    MockHttpMode::SseComplete => {
                        let stream = concat!(
                            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4-6\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":14,\"output_tokens\":0}}}\n\n",
                            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"alpha \"}}\n\n",
                            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"beta\"}}\n\n",
                            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"input_tokens\":14,\"output_tokens\":7}}\n\n",
                            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
                        );
                        let reply = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{stream}",
                            stream.len()
                        );
                        let _ = socket.write_all(reply.as_bytes()).await;
                        let _ = socket.shutdown().await;
                        entered.notify_one();
                    }
                    MockHttpMode::SseHangAfterStart => {
                        let first = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_hang\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4-6\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":5,\"output_tokens\":0}}}\n\n";
                        let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
                        let _ = socket.write_all(head.as_bytes()).await;
                        let _ = socket.write_all(first.as_bytes()).await;
                        let _ = socket.flush().await;
                        entered.notify_one();
                        futures_util::future::pending::<()>().await;
                    }
                    MockHttpMode::Http400Error => {
                        entered.notify_one();
                        let body = r#"{"type":"error","error":{"type":"invalid_request_error","message":"provider boom"}}"#;
                        let reply = format!(
                            "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = socket.write_all(reply.as_bytes()).await;
                        let _ = socket.shutdown().await;
                    }
                }
            }
        });
        (base_url, handle)
    }

    struct TestDenyPrompter;
    impl runtime::permission::PermissionPrompter for TestDenyPrompter {
        fn decide<'a>(
            &'a self,
            _request: runtime::permission::PermissionRequest,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<
                            runtime::permission::PermissionDecision,
                            runtime::permission::PermissionError,
                        >,
                    > + Send
                    + 'a,
            >,
        > {
            Box::pin(async { Ok(runtime::permission::PermissionDecision::Deny) })
        }
    }

    #[test]
    fn plain_session_real_turn_completion_persists_usage_and_drains_blocks() {
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        let test = format!("{module}::plain_session_real_turn_completion_persists_usage_and_drains_blocks");
        if !crate::tui::style::in_fresh_run(&test) {
            return;
        }
        let executor = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio");
        let entered = Arc::new(tokio::sync::Notify::new());
        let (base_url, server) = executor.block_on(spawn_sse_server(MockHttpMode::SseComplete, Arc::clone(&entered)));
        let world = SseTestWorld::new(&base_url);
        let mut session = world.open();
        let (block_tx, mut block_rx) = tokio::sync::mpsc::channel(64);
        let signal = HookAbortSignal::new();
        let user_cancel = Arc::new(AtomicBool::new(false));
        let summary = executor
            .block_on(session.run_turn_outcome(
                "say alpha beta",
                block_tx,
                Arc::new(TestDenyPrompter),
                signal,
                user_cancel,
            ))
            .expect("turn completes");
        assert_eq!(summary.iterations, 1);
        assert!(summary.turn_output_tokens >= 7);
        assert!(session.invocation_failure().is_none());

        let mut drained = String::new();
        while let Ok(block) = block_rx.try_recv() {
            if let RenderBlock::TextDelta { text, .. } = block {
                drained.push_str(&text);
            }
        }
        assert_eq!(drained, "alpha beta");

        let persisted = std::fs::read_to_string(&session.handle.path).expect("persisted transcript");
        assert!(persisted.contains("alpha beta"), "completed reply is persisted: {persisted}");
        server.abort();
    }

    #[test]
    fn plain_session_real_user_cancel_mid_stream_records_cancelled_once() {
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        let test = format!("{module}::plain_session_real_user_cancel_mid_stream_records_cancelled_once");
        if !crate::tui::style::in_fresh_run(&test) {
            return;
        }
        let executor = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio");
        let entered = Arc::new(tokio::sync::Notify::new());
        let (base_url, server) = executor.block_on(spawn_sse_server(MockHttpMode::SseHangAfterStart, Arc::clone(&entered)));
        let world = SseTestWorld::new(&base_url);
        let mut session = world.open();
        let session_id = session.handle.id.clone();
        let (block_tx, mut block_rx) = tokio::sync::mpsc::channel(64);
        let signal = HookAbortSignal::new();
        let user_cancel = Arc::new(AtomicBool::new(false));
        let signal_trigger = signal.clone();
        let flag_trigger = Arc::clone(&user_cancel);
        let trigger = executor.spawn(async move {
            entered.notified().await;
            flag_trigger.store(true, Ordering::SeqCst);
            signal_trigger.abort();
        });
        let outcome = executor.block_on(session.run_turn_outcome(
            "cancel me",
            block_tx,
            Arc::new(TestDenyPrompter),
            signal,
            user_cancel,
        ));
        executor.block_on(trigger).expect("trigger");
        while block_rx.try_recv().is_ok() {}
        assert_eq!(outcome.expect_err("user cancel"), super::TurnAborted::UserCancelled);
        let traces = runtime::turn_trace::read_session(&world.cwd, &session_id);
        assert_eq!(traces.len(), 1);
        assert_eq!(traces[0].outcome, runtime::TurnOutcome::Cancelled);
        server.abort();
    }

    #[test]
    fn plain_session_real_host_abort_mid_stream_records_failure() {
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        let test = format!("{module}::plain_session_real_host_abort_mid_stream_records_failure");
        if !crate::tui::style::in_fresh_run(&test) {
            return;
        }
        let executor = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio");
        let entered = Arc::new(tokio::sync::Notify::new());
        let (base_url, server) = executor.block_on(spawn_sse_server(MockHttpMode::SseHangAfterStart, Arc::clone(&entered)));
        let world = SseTestWorld::new(&base_url);
        let mut session = world.open();
        let session_id = session.handle.id.clone();
        let (block_tx, mut block_rx) = tokio::sync::mpsc::channel(64);
        let signal = HookAbortSignal::new();
        let user_cancel = Arc::new(AtomicBool::new(false));
        let signal_trigger = signal.clone();
        let trigger = executor.spawn(async move {
            entered.notified().await;
            signal_trigger.abort_host();
        });
        let outcome = executor.block_on(session.run_turn_outcome(
            "host stop",
            block_tx,
            Arc::new(TestDenyPrompter),
            signal,
            user_cancel,
        ));
        executor.block_on(trigger).expect("trigger");
        while block_rx.try_recv().is_ok() {}
        assert_eq!(
            outcome.expect_err("host abort"),
            super::TurnAborted::Failed("turn aborted by host".to_string())
        );
        let traces = runtime::turn_trace::read_session(&world.cwd, &session_id);
        assert_eq!(traces.len(), 1);
        assert_eq!(traces[0].outcome, runtime::TurnOutcome::Failed);
        server.abort();
    }

    #[test]
    fn plain_session_real_provider_error_with_concurrent_user_cancel_keeps_error() {
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        let test = format!("{module}::plain_session_real_provider_error_with_concurrent_user_cancel_keeps_error");
        if !crate::tui::style::in_fresh_run(&test) {
            return;
        }
        let executor = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio");
        let entered = Arc::new(tokio::sync::Notify::new());
        let (base_url, server) = executor.block_on(spawn_sse_server(MockHttpMode::Http400Error, Arc::clone(&entered)));
        let world = SseTestWorld::new(&base_url);
        let mut session = world.open();
        let (block_tx, mut block_rx) = tokio::sync::mpsc::channel(64);
        let signal = HookAbortSignal::new();
        let user_cancel = Arc::new(AtomicBool::new(false));
        let flag_trigger = Arc::clone(&user_cancel);
        let trigger = executor.spawn(async move {
            entered.notified().await;
            flag_trigger.store(true, Ordering::SeqCst);
        });
        let outcome = executor.block_on(session.run_turn_outcome(
            "fail",
            block_tx,
            Arc::new(TestDenyPrompter),
            signal,
            user_cancel,
        ));
        executor.block_on(trigger).expect("trigger");
        while block_rx.try_recv().is_ok() {}
        match outcome.expect_err("real provider error") {
            super::TurnAborted::Failed(message) => {
                assert!(message.contains("provider boom"), "real error lost: {message}");
            }
            super::TurnAborted::UserCancelled => panic!("user cancel hid real provider error"),
        }
        server.abort();
    }
}
