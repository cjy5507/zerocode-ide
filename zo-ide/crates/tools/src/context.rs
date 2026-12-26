//! `ToolContext` — shared registries threaded through tool dispatch.
//!
//! Everything a tool handler needs at runtime (MCP, task/team/cron
//! registries, the optional user-question channel, the active model) is
//! bundled in one struct so each `_tools.rs` submodule can take a
//! single `&ToolContext` parameter instead of an ever-growing list.

use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use zerocode_core::computer_use_protocol::frame::ShotFrame;

use crate::aliases::canonical_tool_name;
use crate::error::ToolError;
use crate::workspace_checkpoint::{
    WorkspaceCheckpoint, WorkspaceCheckpointStore, WorkspaceRestorePlan, WorkspaceRestoreSummary,
};

use runtime::{
    task_registry::TaskRegistry,
    team_cron_registry::CronRegistry,
};

const TOOL_TOGGLE_DENIAL_REASON: &str = "tool disabled by .zo/tool-toggles.json";

/// Channel for delivering user questions from tool execution back to the UI.
///
/// Implementations live in the CLI (terminal I/O) or parent agent context (message pipe).
/// When no channel is available, `AskUserQuestion` falls back to direct stdin/stdout
/// only for interactive terminals; headless runs return an unanswered payload.
pub trait UserQuestionChannel: Send + Sync {
    /// Present a question to the user and return their response(s).
    ///
    /// `header` is an optional short topic chip; `options` is non-empty when
    /// the question offers a fixed set of choices (the user may still answer
    /// free-form, so the results are not guaranteed to be among the labels).
    /// When `multi_select` is `true` the user may pick several options, so the
    /// return carries one entry per selection; a single-select prompt returns
    /// exactly one entry.
    fn ask(
        &self,
        question: &str,
        header: Option<&str>,
        options: &[runtime::message_stream::QuestionOption],
        multi_select: bool,
    ) -> Result<Vec<String>, ToolError>;

    /// [`Self::ask`] for one question of a call that asks several: `step`
    /// says which one it is, every question's chip, and what the earlier ones
    /// were answered. A surface that shows them — the terminal's question
    /// overlay, with a tab per question and the answers gathered before the
    /// last is sent — overrides this; every other surface asks the questions
    /// one at a time, as one-question prompts.
    fn ask_in_step(
        &self,
        question: &str,
        header: Option<&str>,
        options: &[runtime::message_stream::QuestionOption],
        multi_select: bool,
        _step: &runtime::message_stream::QuestionStep,
    ) -> Result<Vec<String>, ToolError> {
        self.ask(question, header, options, multi_select)
    }

    /// Push a verbatim message to the user mid-run (the `send_to_user` tool)
    /// without ending the turn or blocking for a reply.
    ///
    /// Unlike [`Self::ask`] this is fire-and-forget: it returns as soon as the
    /// notice is handed to the UI. The default errors so channels that only
    /// answer questions stay source-compatible; the TUI channel overrides it to
    /// emit a `UserNotice` render block. Callers treat an `Err` (or the absence
    /// of a channel entirely) as "no interactive surface" and echo the content
    /// inline instead.
    fn send_to_user(&self, _message: &str) -> Result<(), ToolError> {
        Err(ToolError::Execution(
            "this channel does not support send_to_user".to_string(),
        ))
    }

    /// Call the person's attention away from the screen (the
    /// `PushNotification` tool), and say which road it took.
    ///
    /// The surface owns the facts the judgement needs — whether a key was
    /// pressed recently, whether a window is subscribed, whether stdout is a
    /// terminal — so it judges (`push_notification::push_road`) and delivers.
    /// The default is honest for a channel with no surface: nothing was sent,
    /// nowhere could carry it. Callers treat `Err` the same way.
    fn push_notification(
        &self,
        _notice: &crate::misc_tools::push_notification::PushNotice,
    ) -> Result<crate::misc_tools::push_notification::PushRoad, ToolError> {
        Ok(crate::misc_tools::push_notification::PushRoad::SkippedNowhere)
    }
}

/// Per-turn agent-delegation policy signals, computed from the USER's turn by
/// the host's classifiers and threaded to tool dispatch so every spawn
/// can honor the model the person named. Set fresh at the start of every
/// model-led turn (interactive and headless); `None` on the shared cell means
/// "unknown" — e.g. background / non-turn dispatch — and pins nothing.
#[derive(Clone, Copy, Debug)]
pub struct TurnAgentPolicy {
    /// The one model the user named in the turn text, canonical
    /// ([`crate::user_named_model`]). A person pin: the spawn runs on it
    /// whatever `model` the assistant's call asked for; only a workflow step
    /// that names its own model keeps it.
    pub user_named_model: Option<&'static str>,
}

/// Who a sub-agent tool call is coming from. Recorded on the sub-agent's
/// [`ToolContext`] at spawn so tools that address the PARENT conversation
/// (today: `SendMessage(to: "main")`) can both authorize the caller and
/// attribute the message without a process-global lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentIdentity {
    /// Durable agent id (`a…-…`), the address a reply is sent back to.
    pub agent_id: String,
    /// Display label shown to the parent model and the user; may be empty.
    pub name: String,
}

impl SubagentIdentity {
    /// Best display handle: the label when it has one, else the raw id — the
    /// same "label wins over name" rule the HUD and the agent tree use.
    #[must_use]
    pub fn display(&self) -> &str {
        if self.name.trim().is_empty() {
            &self.agent_id
        } else {
            self.name.trim()
        }
    }
}

/// Session-default helper model (and optional reasoning effort) explicitly
/// chosen on the foreground [`ToolContext`] for delegated sub-agent calls.
///
/// Applied only when a delegated tool (`Agent`, `SpawnMultiAgent`, or
/// `Workflow`) is actually invoked, and yields to explicit call/member/turn
/// model or agent choices, custom agents that declare their own `model:`, and
/// `fork` inheritance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperModel {
    pub model: String,
    pub effort: Option<String>,
}

/// The conversation a `fork` sub-agent inherits (t-2875): where the owning
/// session's transcript lives on disk, and the system prompt its runtime shows
/// the model. The host that owns a session publishes it after every runtime
/// build ([`ToolContext::install_fork_source`]); the `Agent` tool reads it when
/// a call names `subagent_type: "fork"`. The transcript is current at every
/// tool boundary because the session appends each message before the tools
/// of a batch run — so a fork taken mid-turn sees the turn so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkSource {
    /// The session's persisted transcript.
    pub transcript: PathBuf,
    /// The system prompt as the runtime holds it — model retargets included,
    /// which the stored sidecar beside the transcript does not carry.
    pub system_prompt: Vec<String>,
    /// The tool definitions the session's requests carry — what an
    /// `Advisor` call hands the advisor model with the conversation, so it
    /// can read the calls in it (v2 PR 4). A fork does not read them.
    pub tools: Vec<api::ToolDefinition>,
}

/// The target, coordinates and mark numbering of a staged Computer picture,
/// and the document its window showed — its title, and its identity when the
/// window gives one (an `AXDocument`, a page's URL): the document the model
/// chose words on, which a click re-picked there must still be on (t-66760,
/// t-68358).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ComputerObservation {
    pub app: Option<String>,
    pub window_id: Option<u64>,
    pub frame: ShotFrame,
    pub marked_look: Option<String>,
    pub title: Option<String>,
    pub document: Option<String>,
    /// Where the window stood in the picture, when the look said: the frame
    /// a batch's points read on this picture are pinned to (CU speed 163, A1).
    pub window: Option<LookedWindow>,
}

/// Where a look saw its window: its frame in screen points — x, y, width,
/// height — and its layer, 0 for a document window and above it for one
/// that floats.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LookedWindow {
    pub frame: [f64; 4],
    pub layer: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ComputerTarget {
    pub app: String,
    pub window_id: Option<u64>,
}

impl ComputerObservation {
    /// Whether this look was of `target`: of its window when it names one,
    /// else of its app with no window named.
    fn is_of(&self, target: &ComputerTarget) -> bool {
        match target.window_id {
            Some(window_id) => self.window_id == Some(window_id),
            None => self.app.as_deref() == Some(target.app.as_str()) && self.window_id.is_none(),
        }
    }
}

/// One model's desktop frame and observation, shared by context clones. Its
/// viewer keeps provider diffs separate from every other model's looks.
struct ComputerSight {
    frame: Mutex<Option<ShotFrame>>,
    /// A diff can omit a picture only when the last staged picture was of
    /// this target, frame and numbering, not merely a cached provider look.
    observation: Mutex<Option<ComputerObservation>>,
    /// The file the window exported for the last staged picture, when that
    /// picture was of an app's window: what a press at a point on it was
    /// aimed at. Set and cleared with `observation`, under its lock.
    picture: Mutex<Option<Arc<[u8]>>>,
    /// The last marked look's id: a click by a mark's number names it.
    marked_look: Mutex<Option<String>>,
    /// Whether this session was told once where web pages go, the first
    /// time it named the person's own browser as an app (t-106321).
    work_browser_said: Arc<std::sync::atomic::AtomicBool>,
    viewer: String,
}

impl ComputerSight {
    /// A viewer name no other context in this process holds.
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self {
            frame: Mutex::new(None),
            observation: Mutex::new(None),
            picture: Mutex::new(None),
            marked_look: Mutex::new(None),
            work_browser_said: Arc::default(),
            viewer: format!("zo-{}-{n}", std::process::id()),
        }
    }
}

/// What a conversation hands on to every helper it starts or continues. One
/// value, so a road that starts helpers cannot hand on a part of it. A helper
/// takes it as it stands at its start; none of it is written to disk.
#[derive(Debug, Clone, Default)]
pub struct HandedOn {
    /// The person's hooks, with the settings' `env` they run under.
    pub hooks: runtime::RuntimeHookConfig,
    /// The rules a helper is held to beside those of its own file: the
    /// person's, and those in the file of each agent between them and it. Each
    /// set comes with the folder its paths are read from. Never the built
    /// policy: a helper has a mode and tools of its own.
    pub permission_rules: Vec<(PathBuf, runtime::RuntimePermissionRuleConfig)>,
    /// Whether an agent's file is among them. A worker of the window's ledger
    /// reads the person's settings itself, and no agent's file.
    pub agent_rules: bool,
    /// The tools turned off in `.zo/tool-toggles.json`, under their canonical
    /// names ([`ToolContext::with_handed_on`] writes them so): `web_search`
    /// turns off the same handler as `WebSearch`.
    pub disabled_tools: BTreeSet<String>,
    /// The effort the skill read last names, for the rest of this turn. A
    /// helper zo starts meanwhile, in this process or in a pane, starts at it
    /// and keeps it, and hands on what its own skills name. A worker of the
    /// window's ledger starts at the ledger's level.
    pub skill_effort: Option<api::EffortLevel>,
    /// The stop of the turn a helper ends with. `None` for one that goes on when
    /// the turn stops: its result comes back as a message of its own, or whoever
    /// takes its work ends it. [`ToolContext::handed_on`] reads it anew for every
    /// helper.
    pub ends_with: Option<runtime::HookAbortSignal>,
}

impl HandedOn {
    /// Whether the turn a helper would end with has stopped.
    pub(crate) fn turn_stopped(&self) -> bool {
        self.ends_with.as_ref().is_some_and(runtime::HookAbortSignal::is_aborted)
    }

    /// The same for a helper that whoever takes its work ends, and no turn's stop:
    /// a member of a workflow, or a member of a fan-out that has a worktree of its
    /// own. Work that a stop had cut in half would be taken for finished there.
    pub(crate) fn without_a_stop(self) -> Self {
        Self { ends_with: None, ..self }
    }

    /// The cancel of a helper that starts or goes on with this: it is stopped
    /// alone, or in the same call as the turn it ends with.
    pub(crate) fn helper_cancel(&self) -> runtime::HookAbortSignal {
        self.ends_with.as_ref().map_or_else(runtime::HookAbortSignal::new, runtime::HookAbortSignal::child)
    }

    /// What a helper runs under: all of it, without the hooks that are the
    /// main conversation's alone ([`runtime::RuntimeHookConfig::for_subagent`])
    /// and without the effort of the turn's skill, which the start itself reads.
    /// One that `answers_a_schema` keeps the tool it answers with.
    #[must_use]
    pub fn for_helper(&self, answers_a_schema: bool) -> Self {
        let mut handed_on = Self { hooks: self.hooks.for_subagent(), skill_effort: None, ..self.clone() };
        if answers_a_schema {
            handed_on.disabled_tools.remove("StructuredOutput");
        }
        handed_on
    }

    /// The rules, as a policy that says nothing else. The conversation judges a call
    /// before its tool runs. This is for what the tool then does by itself: the files
    /// of a search, the steps and the checks of a workflow, the calls of a Python
    /// cell. Nobody can be asked there, so a question refuses.
    pub(crate) fn rules(&self) -> runtime::PermissionPolicy {
        runtime::PermissionPolicy::new(runtime::PermissionMode::DangerFullAccess).with_rules_above(&self.permission_rules)
    }

    /// Whether `tool`, under any of its spellings, is turned off.
    #[must_use]
    pub fn turns_off(&self, tool: &str) -> bool {
        self.disabled_tools.contains(canonical_tool_name(tool.trim()).as_str())
    }
}

/// Shared registries constructed at startup and threaded through tool dispatch.
#[derive(Clone)]
pub struct ToolContext {
    /// The conversation a `fork` inherits, published by the session host
    /// (shared cell: every registry clone sees the latest build's value).
    fork_source: Arc<Mutex<Option<ForkSource>>>,
    pub crons: CronRegistry,
    pub tasks: TaskRegistry,
    inspection_shell: Arc<Mutex<bool>>,
    person_model_pin: Arc<Mutex<Option<String>>>,
    /// What the `Computer` tool keeps for its model: one cell, so the
    /// context — held inline by the TUI's largest futures — grows by a
    /// pointer, not by each thing kept.
    computer: Arc<ComputerSight>,
    /// What this conversation hands on to a helper it starts: one cell, for
    /// the reason [`Self::computer`] is one.
    handed_on: Arc<Mutex<HandedOn>>,
    /// Interactive user-question / mid-run push channel (`AskUserQuestion`,
    /// `send_to_user`).
    ///
    /// `Arc<Mutex<…>>` (like [`Self::active_model`]) so the TUI's per-turn
    /// install propagates to **every** registry clone — notably the
    /// concurrent-dispatch closure cloned at session boot that actually serves
    /// live tool calls (`runtime_support.rs`). As a plain `Option` the install
    /// only reached the executor's clone, so `send_to_user` never saw a channel
    /// and degraded to its inline echo even in a live TUI.
    user_question_channel: Arc<Mutex<Option<Arc<dyn UserQuestionChannel>>>>,
    /// Active parent model selected by the foreground runtime.
    ///
    /// Background `Agent` / `SpawnMultiAgent` calls inherit this when
    /// no per-agent model or `ZO_AGENT_MODEL` override is supplied.
    ///
    /// `Arc<Mutex<…>>` (like [`Self::handed_on`]) so a `/model` switch
    /// propagates to **every** registry clone — the api client, the executor,
    /// and the concurrent-dispatch closure that actually serves live tool calls
    /// (`runtime_support.rs`). A plain `Option<String>` would freeze each clone
    /// at the build-time model, so post-switch sub-agents would keep spawning on
    /// the startup model instead of the one the user just selected.
    pub active_model: Arc<Mutex<Option<String>>>,
    /// Explicitly chosen session-default helper model (and optional effort)
    /// for delegated `Agent`, `SpawnMultiAgent`, and `Workflow` calls.
    ///
    /// `Arc<Mutex<…>>` (like [`Self::active_model`]) so live TUI selector
    /// changes propagate to every registry clone — including the
    /// concurrent-dispatch closure — without requiring a runtime rebuild.
    /// `None` (the default) leaves every delegated path unchanged.
    helper_model: Arc<Mutex<Option<HelperModel>>>,
    /// The advisor model the person chose (`advisorModel`: a model id or
    /// `auto`, and an optional effort) — what an `Advisor` call reads when it
    /// runs, so a change under a session reaches its next call. `None` (the
    /// default): advice is off.
    advisor_model: Arc<Mutex<Option<HelperModel>>>,
    /// The person's `advisorMaxCallsPerTurn`: past it an `Advisor` call is
    /// told so and the turn goes on. `None` (the default): no limit.
    advisor_max_calls_per_turn: Arc<Mutex<Option<u32>>>,
    /// The `Advisor` calls run on the conversation as one batch read it: its
    /// length in messages, and how many have run on it
    /// ([`Self::next_advisor_call_on`]).
    advisor_batch: Arc<Mutex<(usize, usize)>>,
    /// Active turn's tool cancel signal so blocking tool calls like `Advisor`
    /// abort immediately when the user cancels the turn.
    tool_cancel: Arc<Mutex<Option<runtime::ToolCancelSignal>>>,
    /// Where this context's own client for a model was built to send, when
    /// the one who built it said so: a helper's executor does, of the model
    /// the helper runs on ([`Self::hold_active_model_home`]). The foreground
    /// session leaves it empty — what its clients were built by is the
    /// process's record ([`runtime::model_home::held`]).
    pub active_model_home: Arc<Mutex<Option<(String, runtime::model_home::ModelHome)>>>,
    /// `true` when [`Self::active_model`] was chosen explicitly *for this
    /// agent* — i.e. a sub-agent spawned with a concrete `model` field rather
    /// than a Smart route (see `agent_tools::runtime::subagent_model_pinned`).
    /// Spawn-time smart routing consults this and inherits that model verbatim
    /// so an explicitly-modeled agent's own nested spawns stay in its context.
    ///
    /// The FOREGROUND session deliberately never sets this: a `/model` pick,
    /// `--model`, or a `/fast` flip pins the main turn only, and delegation
    /// keeps Smart-routing onto the connected inventory. Conflating the two
    /// meant one `/model opus` silently ran every Explore/verify/reviewer
    /// spawn on Opus for the rest of the session, with `/smart off` as the
    /// only (undiscoverable) escape. Opting delegation out is now explicit:
    /// `/smart off`, or `/smart pin <role|subagent> <model>`.
    pub active_model_pinned: Arc<Mutex<bool>>,
    /// Foreground session id that owns spawned sub-agent manifests.
    ///
    /// `.zo/agents` is workspace-global, so display surfaces must distinguish
    /// agents spawned by this chat from agents spawned by another model/session
    /// in the same directory. Shared across registry clones like the model
    /// fields so live runtime rebuilds and concurrent dispatch stay in sync.
    pub session_id: Arc<Mutex<Option<String>>>,
    /// The session-owned agent registry (t-2511): WHERE this session's helper
    /// manifests live, fixed once from the cwd the session was born in and
    /// never re-derived from the process cwd. Every spawn, stamp, stop, resume
    /// and roster scan takes this handle; `None` means no session installed
    /// one — unit tests, hermetic harnesses — and the documented cwd fallback
    /// ([`crate::AgentRegistry::unowned_from_cwd`]) applies.
    ///
    /// `Arc<Mutex<…>>` like [`Self::session_id`]: the host installs it once
    /// after the runtime is built and every registry clone — including the
    /// concurrent-dispatch closure that serves live spawns — sees the same
    /// handle. A sub-agent's fresh context inherits its parent's through
    /// [`Self::with_registry`].
    agent_registry: Arc<Mutex<Option<Arc<crate::AgentRegistry>>>>,
    /// Active foreground permission mode, used **only** to relax the file-tool
    /// workspace boundary (read/write/edit) for full-access sessions.
    ///
    /// The foreground `tool_registry` carries no `PermissionEnforcer` — tool
    /// *gating* is done at the runtime layer (`ConversationRuntime`'s
    /// `permission_policy` + interactive prompter), not in the registry. So
    /// `enforce_read_boundary`/`enforce_workspace_boundary` cannot learn the
    /// session mode from a registry enforcer (it is `None`): without this cell a
    /// danger-full-access user is wrongly denied an outside `read_file` with
    /// "escapes workspace boundary", even though `bash cat` / `read_image` reach
    /// the same path. The boundary relaxation now also consults this mode.
    ///
    /// `Arc<Mutex<…>>` (like [`Self::active_model`]) so a live Shift+Tab /
    /// `/permission` switch propagates to **every** registry clone — including
    /// the concurrent-dispatch closure that serves live `read_file` calls — with
    /// no runtime rebuild. `None` leaves the boundary keyed off the enforcer
    /// alone (tests, harness runs, sub-agents that carry an explicit enforcer).
    pub session_permission_mode: Arc<Mutex<Option<runtime::PermissionMode>>>,
    /// Canonical workspace root used to validate file-tool paths.
    ///
    /// `None` disables boundary enforcement (e.g. unit tests, harness
    /// runs). Wired by the CLI runtime builder to the user's cwd so
    /// `write_file` / `edit_file` cannot escape via `../` or symlinks
    /// when `PermissionMode::WorkspaceWrite` is active.
    pub workspace_root: Option<PathBuf>,
    /// Working directory for tool execution. `None` (the default) uses the
    /// live process cwd, preserving historical behavior for every tool.
    ///
    /// When set, `bash` runs in this directory and relative file-tool paths
    /// resolve against it instead of the process cwd. Per-agent execution
    /// wires it so `isolation:"worktree"` runs each sub-agent inside its own
    /// worktree without mutating the shared, process-global cwd.
    pub cwd: Option<PathBuf>,
    /// When this context runs a worktree-isolated sub-agent, the absolute
    /// worktree root its shell commands are confined to. `Some` marks the agent
    /// as isolated (mirrors the `cwd.is_some()` signal used elsewhere) and drives
    /// the git-redirection guard that refuses `git -C` / `--git-dir` / `GIT_DIR=`
    /// targets escaping the worktree into the shared checkout. `None` (the
    /// default) leaves shells unconfined.
    pub worktree_confinement: Option<PathBuf>,
    /// Logical owner id for the cross-process file write-lease (track 4-2).
    ///
    /// `None` (the solo default) disables write-lease coordination entirely, so
    /// single-agent / single-process workflows are unaffected. When set — a
    /// foreground session id, or a sub-agent id for a spawned agent — a
    /// `write_file` / `edit_file` first acquires a lease on the target path so a
    /// *second* concurrent agent (even in a separate `zo` process sharing the
    /// tree) cannot clobber an in-flight edit. Plain `String`, not a shared cell:
    /// it is fixed at context-build time per agent and never mutated live.
    pub lease_owner: Option<String>,
    /// Identity of the spawned sub-agent this context serves, or `None` in a
    /// main session. Plain `Option`, not a shared cell: it is fixed at
    /// context-build time per agent and never mutated live (same lifecycle as
    /// [`Self::lease_owner`]). See [`Self::with_subagent_identity`].
    subagent_identity: Option<SubagentIdentity>,
    /// The conversation whose plan `TodoWrite` keeps, when it is not the
    /// session in [`Self::session_id`]: an in-process helper runs its own
    /// conversation under its parent's session id, and its plan is its own
    /// (see [`Self::plan_session_id`]). Plain `Option`, fixed at
    /// context-build time per agent like [`Self::lease_owner`].
    plan_owner: Option<String>,
    /// The design skills this turn has read ([`Self::artifact_design_read`]);
    /// [`Self::begin_skill_turn`] starts the list again.
    artifact_skill_reads: Arc<Mutex<BTreeSet<String>>>,
    /// Per-turn agent-delegation policy ([`TurnAgentPolicy`]), set fresh at the
    /// start of every model-led turn and read by the `Agent` dispatch.
    /// `Arc<Mutex<…>>` so the value reaches every registry clone, including
    /// the concurrent-dispatch closure. `None` = unknown. Overwritten each
    /// turn (never accumulates).
    turn_agent_policy: Arc<Mutex<Option<TurnAgentPolicy>>>,
    /// The pictures the running call stages for the model, each `(media_type,
    /// base64)`. The dispatch gives every call a store of its own and hands
    /// what it holds back with the call's result.
    pub(crate) image_sink: Arc<Mutex<Vec<(String, String)>>>,
    /// Parent-session MCP passthrough for spawned sub-agents (see
    /// `crate::registry::McpPassthrough`). Shared `Arc<Mutex<…>>` like the
    /// model fields so the session host's one-time install (after MCP
    /// discovery wiring) reaches every registry/context clone, including the
    /// concurrent-dispatch closure that serves live spawns. `None` until the
    /// host installs it (headless runs without MCP stay `None`).
    pub mcp_passthrough: Arc<Mutex<Option<crate::registry::McpPassthrough>>>,
    /// Host default for an `Agent` call that omits `background`.
    ///
    /// `true` only in the interactive main session, whose REPL consumes the
    /// agent-completion channel and re-injects a detached agent's result as a
    /// fresh turn. Sub-agent executors (fresh [`ToolContext::new`]) and
    /// headless runs have no such consumer — a detached agent's result would
    /// be silently lost there — so they block, also on an explicit `true`.
    /// `Arc<Mutex<…>>` like the other cells so every registry clone (including
    /// the concurrent-dispatch closure) sees the value the CLI set at boot.
    pub background_agent_default: Arc<Mutex<bool>>,
    /// The running turn's stop: Esc, Ctrl-C. A helper ends with it
    /// ([`HandedOn::ends_with`]) unless its result comes back as a message of its
    /// own. It goes on in the background then, and the blocking `Agent` or
    /// `SpawnMultiAgent` call lets go of it ([`Self::lets_go_at`]) instead of
    /// holding a wait whose result the runtime drops (t-11460). The Computer tool
    /// asks it before each act or batch it hands the window.
    ///
    /// `Arc<Mutex<…>>` so every registry clone (the concurrent-dispatch
    /// closure included) sees the turn's. A sub-agent's context holds the
    /// sub-agent's own cancel.
    turn_stop: Arc<Mutex<Option<runtime::HookAbortSignal>>>,
    /// 대화(세션) 스코프 read-before-edit 레지스트리 (CC 패리티).
    ///
    /// `read_file`/`write_file`/`edit_file` 성공 시 `path → (mtime, hash)`
    /// 스냅샷을 기록하고, `edit_file`·기존 파일을 덮어쓰는 `write_file`은
    /// 실행 전에 "이 대화에서 읽었고, 마지막 읽기 이후 디스크가 변하지
    /// 않았음"을 강제한다 — 사용자/외부 편집의 조용한 clobber 차단.
    ///
    /// **스코프 주의**: 반드시 이 컨텍스트(=대화)에 소속된다. 프로세스
    /// 전역으로 승격하면 서브에이전트와 공유되어 다른 대화의 읽기 기록이
    /// 가드를 오염시킨다(과거 전역 reasoning-replay 캐시 사고와 같은
    /// 클래스). 서브에이전트는 fresh [`ToolContext::new`]를 받으므로
    /// 자동으로 자기만의 레지스트리를 가진다. `Arc<Mutex<…>>`는 같은
    /// 대화의 registry/context 클론(동시 디스패치 클로저 포함)끼리만
    /// 상태를 공유하기 위함이다.
    pub file_reads: Arc<Mutex<runtime::FileReadRegistry>>,
    workspace_checkpoints: Arc<Mutex<WorkspaceCheckpointStore>>,
}

impl fmt::Debug for ToolContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolContext")
            .field("crons", &self.crons)
            .field("tasks", &self.tasks)
            .field(
                "user_question_channel",
                &self.user_question_channel().map(|_| ".."),
            )
            .field("active_model", &self.active_model())
            .field("helper_model", &self.helper_model())
            .field("session_id", &self.session_id())
            .field(
                "agent_registry",
                &self.registry_handle().map(|registry| registry.root().to_path_buf()),
            )
            .field("session_permission_mode", &self.session_permission_mode())
            .field("workspace_root", &self.workspace_root)
            .field("cwd", &self.cwd)
            .field("worktree_confinement", &self.worktree_confinement)
            .field("lease_owner", &self.lease_owner)
            .field("subagent_identity", &self.subagent_identity)
            .field("plan_owner", &self.plan_owner)
            .field("disabled_tools", &self.disabled_tools())
            .field(
                "background_agent_default",
                &self.background_agent_default(),
            )
            .field("image_sink", &"..")
            .field("file_reads", &"..")
            .field("workspace_checkpoints", &"..")
            .finish_non_exhaustive()
    }
}

/// The task registry a new context starts with: the process's default place,
/// `<cwd>/.zo/registries/tasks.json`.
#[cfg(not(test))]
fn default_task_registry() -> TaskRegistry {
    TaskRegistry::new()
}

/// This crate's own tests run with the crate's folder as the working folder,
/// and `.gitignore` hides a `.zo/` there: the tasks the shell tests launched
/// stayed in `crates/tools/.zo/registries/tasks.json` (t-78045). A test's
/// context gets the registry file in a folder of the process's own under the
/// temp folder, the file `test_ctx()` uses, so the contexts of a test run still
/// share one registry file. The product's place is unchanged.
#[cfg(test)]
fn default_task_registry() -> TaskRegistry {
    TaskRegistry::with_persistence_path(Some(
        std::env::temp_dir()
            .join(format!("zo-tools-test-registries-{}", std::process::id()))
            .join("tasks.json"),
    ))
}

impl ToolContext {
    /// The person's launch model, never a model-authored tool argument.
    pub fn set_person_model_pin(&self, model: Option<&str>) {
        *self.person_model_pin.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = model.map(str::to_string);
    }

    #[must_use]
    pub fn person_model_pin(&self) -> Option<String> {
        self.person_model_pin.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Install the host-owned shell constraint (shared by every dispatch clone).
    pub fn set_inspection_shell(&self, enabled: bool) {
        *self.inspection_shell.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = enabled;
    }

    #[must_use]
    pub fn inspection_shell(&self) -> bool {
        *self.inspection_shell.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The frame of the last desktop picture the model was shown.
    #[must_use]
    pub fn computer_frame(&self) -> Option<ShotFrame> {
        *self.computer.frame.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Remember the frame of a desktop picture the model was just shown.
    pub fn set_computer_frame(&self, frame: ShotFrame) {
        *self.computer.frame.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(frame);
        self.set_computer_observation(None);
    }

    pub(crate) fn has_computer_observation(&self, observation: &ComputerObservation) -> bool {
        self.computer.observation.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref() == Some(observation)
    }

    /// The app of the last picture staged for this model, as the window
    /// resolved it — where the look after an act looks when the act named
    /// none (t-37883).
    pub(crate) fn computer_observed_target(&self) -> Option<ComputerTarget> {
        self.computer
            .observation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|seen| seen.app.as_ref().map(|app| ComputerTarget { app: app.clone(), window_id: seen.window_id }))
    }

    /// The last picture staged for this model, when it was of window
    /// `window_id`: the title and document identity the window showed in it
    /// (t-66760, t-68358).
    pub(crate) fn computer_window_look(&self, window_id: u64) -> Option<ComputerObservation> {
        self.computer
            .observation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .filter(|seen| seen.window_id == Some(window_id))
            .cloned()
    }

    pub(crate) fn computer_target_frame(&self, target: &ComputerTarget) -> Option<ShotFrame> {
        self.computer_target_look(target).map(|seen| seen.frame)
    }

    /// The last picture staged for this model, when it was of `target`.
    pub(crate) fn computer_target_look(&self, target: &ComputerTarget) -> Option<ComputerObservation> {
        self.computer.observation.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .filter(|seen| seen.is_of(target))
            .cloned()
    }

    /// The last picture staged for this model and the file it was staged
    /// from, when it was of `target` and its file was kept.
    pub(crate) fn computer_target_picture(&self, target: &ComputerTarget) -> Option<(ComputerObservation, Arc<[u8]>)> {
        let observation = self.computer.observation.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let seen = observation.as_ref().filter(|seen| seen.is_of(target))?.clone();
        let picture = self.computer.picture.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()?;
        Some((seen, picture))
    }

    pub(crate) fn set_computer_observation(&self, observation: Option<ComputerObservation>) {
        self.set_computer_look(observation, None);
    }

    /// Remember the look just staged for this model and, when it was a
    /// picture of an app's window, the file the window exported for it —
    /// both under the observation's lock, so no reader pairs one look with
    /// another's picture.
    pub(crate) fn set_computer_look(&self, observation: Option<ComputerObservation>, picture: Option<Arc<[u8]>>) {
        let mut seen = self.computer.observation.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *self.computer.picture.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = observation.as_ref().and(picture);
        *seen = observation;
    }

    /// True once per session: the first call that names the person's own
    /// browser is answered with where web pages go instead of being run.
    #[must_use]
    pub(crate) fn computer_says_work_browser_once(&self) -> bool {
        !self.computer.work_browser_said.swap(true, std::sync::atomic::Ordering::Relaxed)
    }

    /// This model's name in the window's last-look table.
    #[must_use]
    pub fn computer_viewer(&self) -> &str {
        &self.computer.viewer
    }

    /// The id of the last marked look the model was shown.
    #[must_use]
    pub fn computer_marked_look(&self) -> Option<String> {
        self.computer.marked_look.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Remember the marked look the model was just shown — or that the
    /// picture it was just shown carried no numbers.
    pub fn set_computer_marked_look(&self, look: Option<&str>) {
        *self.computer.marked_look.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = look.map(str::to_string);
    }

    /// The last picture staged for this model.
    pub(crate) fn computer_observation(&self) -> Option<ComputerObservation> {
        self.computer.observation.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// This context with a copy of the model's looks, for one call. What it
    /// sees goes there, and is the model's once [`Self::take_computer_looks`]
    /// has it. It keeps the stop of its turn when the next one brings its own.
    pub(crate) fn with_own_computer_looks(&self) -> Self {
        let mut own = self.clone();
        own.turn_stop = Arc::new(Mutex::new(self.turn_stop()));
        own.computer = Arc::new(ComputerSight {
            frame: Mutex::new(self.computer_frame()),
            observation: Mutex::new(self.computer_observation()),
            picture: Mutex::new(self.computer_picture()),
            marked_look: Mutex::new(self.computer_marked_look()),
            work_browser_said: Arc::clone(&self.computer.work_browser_said),
            viewer: self.computer.viewer.clone(),
        });
        own
    }

    fn computer_picture(&self) -> Option<Arc<[u8]>> {
        self.computer.picture.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// The pictures of `call` go out with its result: its looks are the model's.
    pub(crate) fn take_computer_looks(&self, call: &Self) {
        *self.computer.frame.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = call.computer_frame();
        self.set_computer_marked_look(call.computer_marked_look().as_deref());
        self.set_computer_look(call.computer_observation(), call.computer_picture());
    }

    /// Create a new context with default (empty) registries.
    #[must_use]
    pub fn new() -> Self {
        Self {
            fork_source: Arc::new(Mutex::new(None)),
            crons: CronRegistry::new(),
            tasks: default_task_registry(),
            inspection_shell: Arc::default(),
            person_model_pin: Arc::default(),
            computer: Arc::new(ComputerSight::new()),
            handed_on: Arc::default(),
            user_question_channel: Arc::new(Mutex::new(None)),
            active_model: Arc::new(Mutex::new(None)),
            helper_model: Arc::new(Mutex::new(None)),
            advisor_model: Arc::new(Mutex::new(None)),
            advisor_max_calls_per_turn: Arc::new(Mutex::new(None)),
            advisor_batch: Arc::default(),
            tool_cancel: Arc::new(Mutex::new(None)),
            active_model_home: Arc::new(Mutex::new(None)),
            active_model_pinned: Arc::new(Mutex::new(false)),
            session_id: Arc::new(Mutex::new(None)),
            agent_registry: Arc::new(Mutex::new(None)),
            session_permission_mode: Arc::new(Mutex::new(None)),
            workspace_root: None,
            cwd: None,
            worktree_confinement: None,
            lease_owner: None,
            subagent_identity: None,
            plan_owner: None,
            artifact_skill_reads: Arc::default(),
            turn_agent_policy: Arc::new(Mutex::new(None)),
            image_sink: Arc::new(Mutex::new(Vec::new())),
            mcp_passthrough: Arc::new(Mutex::new(None)),
            background_agent_default: Arc::new(Mutex::new(false)),
            turn_stop: Arc::new(Mutex::new(None)),
            file_reads: Arc::new(Mutex::new(runtime::FileReadRegistry::new())),
            workspace_checkpoints: Arc::new(Mutex::new(WorkspaceCheckpointStore::default())),
        }
    }

    /// Start capturing successful guarded file writes for one foreground turn.
    pub fn begin_workspace_checkpoint(&self, suggested_turn_index: usize) -> usize {
        self.workspace_checkpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .begin_turn(suggested_turn_index)
    }

    /// Finalize the active turn, capturing every touched file's final bytes.
    pub fn finish_workspace_checkpoint(&self) -> std::io::Result<Option<WorkspaceCheckpoint>> {
        self.workspace_checkpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .finish_turn()
    }

    /// Bind the active checkpoint to its actual prompt, across compaction and rewind.
    pub fn bind_workspace_checkpoint_message(&self, message_index: u32, message_end_index: u32) {
        self.workspace_checkpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .bind_message(message_index, message_end_index);
    }

    /// Retire prompt anchors before their message indices can be reused.
    pub fn retire_workspace_checkpoint_messages(&self, from: u32) {
        self.workspace_checkpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retire_messages(from);
    }

    /// Mark the active checkpoint incomplete because a shell command or REPL
    /// code may write.
    pub fn mark_workspace_checkpoint_incomplete(&self) {
        self.workspace_checkpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .mark_incomplete();
    }

    #[must_use]
    pub fn workspace_checkpoints(&self) -> Vec<WorkspaceCheckpoint> {
        self.workspace_checkpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .checkpoints()
    }

    pub fn restore_workspace_to_before(
        &self,
        target_turn_index: usize,
        force: bool,
    ) -> Result<WorkspaceRestoreSummary, crate::ToolError> {
        crate::file_tools::restore_workspace_checkpoint(self, None, target_turn_index, force)
    }

    /// Inspect every guarded file before presenting a recovery choice.
    pub fn preview_workspace_restore(&self, target: usize) -> Result<crate::WorkspaceRestorePreview, crate::ToolError> {
        crate::file_tools::preview_workspace_restore(self, target)
    }

    /// Refuse the entire operation when preflight finds a conflicting or skipped file.
    pub fn restore_workspace_strict(&self, target: usize) -> Result<WorkspaceRestoreSummary, crate::ToolError> {
        crate::file_tools::restore_workspace_checkpoint_mode(self, None, target, false, true)
    }

    /// Take over what the conversation `source` served knows of its files: the
    /// copies a rewind puts back, and which files it has read and as what.
    /// Another model carries the conversation on, and still holds those reads.
    pub fn copy_workspace_checkpoint_state_from(&self, source: &Self) {
        let reads = source
            .file_reads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        *self
            .file_reads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = reads;
        let state = source
            .workspace_checkpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        *self
            .workspace_checkpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = state;
    }

    pub(crate) fn workspace_restore_plan(
        &self,
        target_turn_index: usize,
    ) -> Result<WorkspaceRestorePlan, String> {
        self.workspace_checkpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .compose_restore_plan(target_turn_index)
    }

    pub(crate) fn record_workspace_checkpoint_before(&self, path: &std::path::Path) -> std::io::Result<()> {
        self.workspace_checkpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record_before(path)
    }

    pub(crate) fn record_workspace_checkpoint_write(&self, path: &std::path::Path) {
        self.workspace_checkpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record_write_success(path);
    }

    /// Reuse a task registry owned by a longer-lived session harness.
    #[must_use]
    pub fn with_tasks(mut self, tasks: TaskRegistry) -> Self {
        self.tasks = tasks;
        self
    }

    /// Install the sub-agent MCP passthrough (see
    /// [`crate::registry::McpPassthrough`]). Writes through the shared cell so
    /// every existing context/registry clone observes it.
    pub(crate) fn install_mcp_passthrough(&self, passthrough: crate::registry::McpPassthrough) {
        *self
            .mcp_passthrough
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(passthrough);
    }

    /// Snapshot of the installed sub-agent MCP passthrough, if any.
    #[must_use]
    pub(crate) fn mcp_passthrough(&self) -> Option<crate::registry::McpPassthrough> {
        self.mcp_passthrough
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Publish the conversation a `fork` inherits (see [`ForkSource`]). The
    /// session host calls this after every runtime build and rebuild; it
    /// writes through the shared cell, so every registry clone reads the
    /// latest value.
    pub fn install_fork_source(&self, source: ForkSource) {
        *self
            .fork_source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(source);
    }

    /// The conversation a `fork` would inherit, if a session host published
    /// one. `None` where nobody owns a transcript to fork — a fan-out member,
    /// a bare test harness — and the `Agent` tool refuses `fork` there.
    #[must_use]
    pub fn fork_source(&self) -> Option<ForkSource> {
        self.fork_source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Bind the workspace root used for file-tool boundary enforcement.
    ///
    /// Wired by the CLI when constructing the runtime so `write_file` /
    /// `edit_file` paths can be checked against the user's cwd.
    #[must_use]
    pub fn with_workspace_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.workspace_root = Some(root.into());
        self
    }

    pub(crate) fn resolved_workspace_path(&self, path: &str) -> PathBuf {
        let path = std::path::Path::new(path);
        let candidate = if path.is_absolute() { path.to_path_buf() }
            else { self.workspace_root.as_ref().or(self.cwd.as_ref()).map_or_else(|| path.to_path_buf(), |root| root.join(path)) };
        crate::file_tools::resolve_for_boundary_check(&candidate)
    }

    /// Attach a user-question channel for `AskUserQuestion` tool support.
    #[must_use]
    pub fn with_user_question_channel(self, channel: Arc<dyn UserQuestionChannel>) -> Self {
        self.set_user_question_channel(Some(channel));
        self
    }

    /// Install (or clear) the interactive user channel. Writes through the
    /// shared cell so every existing context/registry clone observes it —
    /// notably the concurrent-dispatch closure cloned at session boot.
    pub fn set_user_question_channel(&self, channel: Option<Arc<dyn UserQuestionChannel>>) {
        *self
            .user_question_channel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = channel;
    }

    /// Snapshot of the installed interactive user channel, if any.
    #[must_use]
    pub fn user_question_channel(&self) -> Option<Arc<dyn UserQuestionChannel>> {
        self.user_question_channel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Fill what this conversation hands on ([`HandedOn`]). The main session's
    /// context is filled where its settings are read.
    #[must_use]
    pub fn with_handed_on(self, handed_on: HandedOn) -> Self {
        let disabled_tools = canonical_disabled_tools(handed_on.disabled_tools);
        *self
            .handed_on
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = HandedOn { disabled_tools, ..handed_on };
        self
    }

    /// What a helper started now is handed. It ends with the running turn where
    /// no host brings its result back ([`Self::background_agent_default`]).
    #[must_use]
    pub fn handed_on(&self) -> HandedOn {
        let ends_with = if self.background_agent_default() { None } else { self.turn_stop() };
        let handed_on = self
            .handed_on
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        HandedOn { ends_with, ..handed_on }
    }

    /// The stop at which a call that waits for helpers lets go of them: the
    /// running turn's, where they go on in the background. Elsewhere it is their
    /// stop too, and the call waits until they have ended.
    #[must_use]
    pub(crate) fn lets_go_at(&self) -> Option<runtime::HookAbortSignal> {
        self.turn_stop().filter(|_| self.background_agent_default())
    }

    /// Replace the active foreground model at runtime (e.g. after `/model`),
    /// preserving the shared cell identity so every registry clone — including
    /// the concurrent-dispatch closure that serves live `SpawnMultiAgent` /
    /// `Agent` calls — observes the new model without a runtime rebuild. Blank
    /// input clears it (mirrors [`Self::set_disabled_tools`]).
    pub fn set_active_model(&self, model: &str) {
        *self
            .active_model
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            (!model.trim().is_empty()).then(|| model.trim().to_string());
    }

    /// Say where this context's own client for `model` was built to send (see
    /// the field doc on [`Self::active_model_home`]). Blank input clears it.
    pub fn hold_active_model_home(&self, model: &str, home: runtime::model_home::ModelHome) {
        *self
            .active_model_home
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            (!model.trim().is_empty()).then(|| (model.trim().to_string(), home));
    }

    /// Where the requests of the session this context belongs to go, for the
    /// model it is running on now: what this context was told of its own
    /// client when that is of this model (a helper), else what the process's
    /// session holds or the catalog says (`crate::model_home::of_the_session`).
    /// `None` without an active model.
    #[must_use]
    pub fn active_model_home(&self) -> Option<runtime::model_home::ModelHome> {
        let model = self.active_model()?;
        let own = self
            .active_model_home
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        Some(match own {
            Some((of, home)) if of == model => home,
            _ => crate::model_home::of_the_session(&model),
        })
    }

    /// Record whether this agent's active model was chosen explicitly for it
    /// (see the field doc on [`Self::active_model_pinned`]). Kept separate
    /// from [`Self::set_active_model`] so router-driven model swaps never
    /// accidentally mark themselves as explicit intent. The foreground session
    /// never calls this — only the sub-agent executor does, for its own
    /// nested-spawn cascade.
    pub fn set_active_model_pinned(&self, pinned: bool) {
        *self
            .active_model_pinned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = pinned;
    }

    /// `true` when this agent's model was chosen explicitly for it (never set
    /// by a foreground `/model` pin — see the field doc).
    #[must_use]
    pub fn active_model_pinned(&self) -> bool {
        *self
            .active_model_pinned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Snapshot the active foreground model.
    #[must_use]
    pub fn active_model(&self) -> Option<String> {
        self.active_model
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Set (or clear) the explicitly chosen session-default helper model for
    /// delegated sub-agent calls. Propagates across all clones of this context;
    /// a blank `model` clears the selection and a blank `effort` normalizes to
    /// `None`.
    pub fn set_helper_model(&self, choice: Option<HelperModel>) {
        let normalized = choice.and_then(|mut choice| {
            let trimmed = choice.model.trim();
            if trimmed.is_empty() {
                return None;
            }
            if trimmed.len() != choice.model.len() {
                choice.model = trimmed.to_string();
            }
            choice.effort = choice.effort.and_then(|effort| {
                let trimmed = effort.trim();
                if trimmed.is_empty() {
                    None
                } else if trimmed.len() == effort.len() {
                    Some(effort)
                } else {
                    Some(trimmed.to_string())
                }
            });
            Some(choice)
        });
        *self
            .helper_model
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = normalized;
    }

    /// Snapshot the explicitly chosen session-default helper model, if any.
    #[must_use]
    pub fn helper_model(&self) -> Option<HelperModel> {
        self.helper_model
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Set (or clear) the advisor model an `Advisor` call runs on. A blank
    /// model clears it.
    pub fn set_advisor_model(&self, choice: Option<HelperModel>) {
        let choice = choice.filter(|choice| !choice.model.trim().is_empty());
        *self
            .advisor_model
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = choice;
    }

    /// The advisor model an `Advisor` call runs on now, if any.
    #[must_use]
    pub fn advisor_model(&self) -> Option<HelperModel> {
        self.advisor_model
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Set (or clear) the limit of `Advisor` calls in one turn.
    pub fn set_advisor_max_calls_per_turn(&self, limit: Option<u32>) {
        *self
            .advisor_max_calls_per_turn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = limit;
    }

    /// The limit of `Advisor` calls in one turn, if the person set one.
    #[must_use]
    pub fn advisor_max_calls_per_turn(&self) -> Option<u32> {
        *self
            .advisor_max_calls_per_turn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Count one more `Advisor` call on the conversation as it stood at
    /// `snapshot` messages, and say which this one is, from 1. The calls of
    /// one batch all read the conversation as the batch began, so they are
    /// told apart by the order they run in (review t-147804, 7).
    pub fn next_advisor_call_on(&self, snapshot: usize) -> usize {
        let mut batch = self.advisor_batch.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if batch.0 != snapshot {
            *batch = (snapshot, 0);
        }
        batch.1 += 1;
        batch.1
    }

    /// Install the active turn's [`runtime::ToolCancelSignal`].
    pub fn set_tool_cancel_signal(&self, signal: Option<runtime::ToolCancelSignal>) {
        *self
            .tool_cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = signal;
    }

    /// The active turn's [`runtime::ToolCancelSignal`], if installed.
    #[must_use]
    pub fn tool_cancel_signal(&self) -> Option<runtime::ToolCancelSignal> {
        self.tool_cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Whether the session offers `Advisor` — derived directly from whether a
    /// non-blank advisor model is currently set.
    #[must_use]
    pub fn advisor_offered(&self) -> bool {
        self.advisor_model().is_some()
    }

    /// Replace the foreground session id used to stamp spawned agent manifests.
    /// Blank input clears it; older/headless contexts can leave it unset and
    /// the display layer falls back to the existing time-scope behavior.
    pub fn set_session_id(&self, session_id: &str) {
        let session_id = session_id.trim();
        *self
            .session_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            (!session_id.is_empty()).then(|| session_id.to_string());
    }

    /// Snapshot the foreground session id that owns spawned agent manifests.
    #[must_use]
    pub fn session_id(&self) -> Option<String> {
        self.session_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The session whose plan `TodoWrite` reads and writes: the helper's own
    /// conversation when this context runs one ([`Self::with_plan_owner`]),
    /// else the session it serves. `None` when it serves no session.
    #[must_use]
    pub fn plan_session_id(&self) -> Option<String> {
        self.plan_owner.clone().or_else(|| self.session_id())
    }

    /// Keep this context's plan with conversation `session_id`. A helper runs
    /// its own conversation under its parent's session id, the id its
    /// manifests are stamped with, and its plan must never land in its
    /// parent's (t-68408). A blank id leaves the plan with the served session.
    #[must_use]
    pub fn with_plan_owner(mut self, session_id: &str) -> Self {
        let session_id = session_id.trim();
        self.plan_owner = (!session_id.is_empty()).then(|| session_id.to_string());
        self
    }

    /// Install the session-owned agent registry (see `Self::agent_registry`).
    /// Shared-cell semantics: every clone of this context sees it.
    pub fn install_registry(&self, registry: Arc<crate::AgentRegistry>) {
        *self
            .agent_registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(registry);
    }

    /// Builder form of [`Self::install_registry`], for a fresh sub-agent
    /// context inheriting its parent's registry. `None` leaves the cell empty.
    #[must_use]
    pub fn with_registry(self, registry: Option<Arc<crate::AgentRegistry>>) -> Self {
        if let Some(registry) = registry {
            self.install_registry(registry);
        }
        self
    }

    /// The installed registry, if a session installed one.
    #[must_use]
    pub fn registry_handle(&self) -> Option<Arc<crate::AgentRegistry>> {
        self.agent_registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The registry every agent road in this context reads and writes —
    /// the installed one, else the documented cwd fallback.
    #[must_use]
    pub fn registry(&self) -> Arc<crate::AgentRegistry> {
        self.registry_handle()
            .unwrap_or_else(crate::AgentRegistry::unowned_from_cwd)
    }

    /// Declare whether an `Agent` call that omits `background` detaches by
    /// default. Set `true` only by a host that consumes the agent-completion
    /// channel and re-injects results (the interactive REPL); see
    /// [`Self::background_agent_default`].
    pub fn set_background_agent_default(&self, background: bool) {
        *self
            .background_agent_default
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = background;
    }

    /// Host default applied when an `Agent` call omits `background`.
    #[must_use]
    pub fn background_agent_default(&self) -> bool {
        *self
            .background_agent_default
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Install the stop of the turn about to run. See the field.
    pub fn set_turn_stop(&self, stop: Option<runtime::HookAbortSignal>) {
        *self
            .turn_stop
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = stop;
    }

    /// The running turn's stop, when the host installed one.
    #[must_use]
    pub(crate) fn turn_stop(&self) -> Option<runtime::HookAbortSignal> {
        self.turn_stop
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Record the active foreground permission mode (shared cell, like
    /// [`Self::set_active_model`]) so the file-tool boundary relaxation can see
    /// the session mode even though the foreground registry carries no
    /// `PermissionEnforcer`. Propagates to every registry clone, so a live
    /// Shift+Tab / `/permission` switch takes effect without a runtime rebuild.
    pub fn set_permission_mode(&self, mode: runtime::PermissionMode) {
        *self
            .session_permission_mode
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(mode);
    }

    /// Snapshot the active foreground permission mode, if one was recorded.
    #[must_use]
    pub fn session_permission_mode(&self) -> Option<runtime::PermissionMode> {
        *self
            .session_permission_mode
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The model a freshly spawned `Agent` / `SpawnMultiAgent` should inherit as
    /// its `parent_model`. This is intentionally only the active foreground
    /// model: role-specific or cross-provider selection belongs to `/smart`
    /// routing, while `ZO_AGENT_MODEL` and explicit per-agent metadata are
    /// layered on top by `resolve_agent_model`.
    #[must_use]
    pub fn spawn_parent_model(&self) -> Option<String> {
        self.active_model()
    }

    /// Pin the working directory for tool execution (worktree isolation).
    ///
    /// Sets both the execution `cwd` (so `bash` and relative file paths
    /// resolve there) and the `workspace_root` boundary, confining writes to
    /// the directory. Leaving it unset preserves the process-cwd default.
    #[must_use]
    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        let cwd = cwd.into();
        self.workspace_root = Some(cwd.clone());
        self.cwd = Some(cwd);
        self
    }

    /// Pin the working directory *and* confine shell git operations to it, for a
    /// worktree-isolated sub-agent. Like [`Self::with_cwd`], but additionally
    /// records the worktree root so the bash guard refuses `git -C` /
    /// `--git-dir` / `GIT_DIR=` targets that escape into the shared checkout.
    #[must_use]
    pub fn with_worktree_confinement(mut self, cwd: impl Into<PathBuf>) -> Self {
        let cwd = cwd.into();
        self.worktree_confinement = Some(cwd.clone());
        self.with_cwd(cwd)
    }

    /// Set the write-lease owner id for this context (track 4-2). A blank id
    /// clears it (lease coordination off — the solo default). Foreground wires
    /// its session id; a spawned sub-agent wires its agent id, so two concurrent
    /// writers are distinguishable and the same actor never conflicts with
    /// itself across calls.
    #[must_use]
    pub fn with_lease_owner(mut self, owner: impl Into<String>) -> Self {
        let owner = owner.into();
        self.lease_owner = (!owner.trim().is_empty()).then(|| owner.trim().to_string());
        self
    }

    /// Mark this context as belonging to a spawned SUB-AGENT and record who it
    /// is. Only `agent_tools::runtime::build_subagent_tool_executor` sets it —
    /// a foreground/headless main session leaves it `None` — so `Some` is the
    /// authoritative "the caller of this tool is a sub-agent" answer, and the
    /// pair is the identity a mid-run agent→main message is attributed to.
    ///
    /// Deliberately NOT inferred from [`Self::lease_owner`]: that field is
    /// documented to hold a *foreground session id* just as legitimately as an
    /// agent id, so keying caller identity off it would misclassify the main
    /// session the moment lease coordination is wired there.
    #[must_use]
    pub fn with_subagent_identity(mut self, agent_id: impl Into<String>, name: impl Into<String>) -> Self {
        let agent_id = agent_id.into();
        let name = name.into();
        if !agent_id.trim().is_empty() {
            self.subagent_identity = Some(SubagentIdentity {
                agent_id: agent_id.trim().to_string(),
                name: name.trim().to_string(),
            });
        }
        self
    }

    /// The spawned sub-agent this context runs tools for, or `None` in a main
    /// (foreground/headless) session. See [`Self::with_subagent_identity`].
    #[must_use]
    pub fn subagent_identity(&self) -> Option<&SubagentIdentity> {
        self.subagent_identity.as_ref()
    }

    /// Replace the disabled-tool set while preserving the shared sink identity
    /// for existing context clones.
    pub fn set_disabled_tools(&self, tools: BTreeSet<String>) {
        self.handed_on
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .disabled_tools = canonical_disabled_tools(tools);
    }

    /// Snapshot the currently disabled canonical tool names.
    #[must_use]
    pub fn disabled_tools(&self) -> BTreeSet<String> {
        self.handed_on
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .disabled_tools
            .clone()
    }

    /// Hold `level` as the effort of the turn's skill ([`HandedOn::skill_effort`]),
    /// or end it with `None`.
    pub fn set_skill_effort(&self, level: Option<api::EffortLevel>) {
        self.handed_on
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .skill_effort = level;
    }

    /// The effort a skill of this turn names, when one does.
    #[must_use]
    pub fn skill_effort(&self) -> Option<api::EffortLevel> {
        self.handed_on
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .skill_effort
    }

    /// What a fold tells the model of this context again: the commands it left
    /// running in the background. `None` where none runs.
    #[must_use]
    pub fn background_commands(&self) -> Option<String> {
        self.tasks.still_running(self.session_id().as_deref())
    }

    /// A new user turn needs fresh design reading, including in headless sessions.
    pub fn begin_skill_turn(&self) {
        self.artifact_skill_reads.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
    }

    pub(crate) fn note_artifact_skill_read(&self, path: &std::path::Path) {
        if let Some(name) = path.parent().and_then(std::path::Path::file_name).and_then(std::ffi::OsStr::to_str) {
            if crate::artifact_tools::DESIGN_SKILLS.contains(&name) {
                self.artifact_skill_reads.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(name.to_string());
            }
        }
    }

    pub(crate) fn artifact_design_read(&self) -> bool {
        !self.artifact_skill_reads.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_empty()
    }

    /// Install this turn's [`TurnAgentPolicy`] (or clear it with `None`). Set by
    /// the host at every model-led turn start; the `Agent` dispatch reads
    /// it via [`Self::turn_agent_policy`]. Overwritten per turn.
    pub fn set_turn_agent_policy(&self, policy: Option<TurnAgentPolicy>) {
        *self
            .turn_agent_policy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = policy;
    }

    /// This turn's agent-delegation policy, or `None` when unknown. See
    /// [`TurnAgentPolicy`].
    #[must_use]
    pub fn turn_agent_policy(&self) -> Option<TurnAgentPolicy> {
        *self
            .turn_agent_policy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// True when `name` maps to a disabled canonical tool.
    #[must_use]
    pub fn is_tool_disabled(&self, name: &str) -> bool {
        self.handed_on
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .turns_off(name)
    }
}

pub(crate) fn disabled_tool_error(tool: &str) -> ToolError {
    ToolError::PermissionDenied {
        tool: tool.to_string(),
        reason: TOOL_TOGGLE_DENIAL_REASON.to_string(),
    }
}

fn canonical_disabled_tools(tools: BTreeSet<String>) -> BTreeSet<String> {
    tools
        .into_iter()
        .filter_map(|tool| {
            let trimmed = tool.trim();
            (!trimmed.is_empty()).then(|| canonical_tool_name(trimmed))
        })
        .collect()
}

impl Default for ToolContext {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod helper_model_tests {
    #[test]
    fn helper_model_roundtrips_and_propagates_across_context_clones() {
        let ctx = crate::tests::tool_context_outside_cwd_windows();
        let clone = ctx.clone();
        assert_eq!(ctx.helper_model(), None);

        let choice = super::HelperModel {
            model: "  gpt-5.5  ".to_string(),
            effort: Some("  low  ".to_string()),
        };
        let encoded = serde_json::to_string(&choice).expect("HelperModel serializes");
        let decoded: super::HelperModel =
            serde_json::from_str(&encoded).expect("HelperModel deserializes");
        assert_eq!(decoded, choice);

        ctx.set_helper_model(Some(choice));
        let expected = super::HelperModel {
            model: "gpt-5.5".to_string(),
            effort: Some("low".to_string()),
        };
        assert_eq!(ctx.helper_model(), Some(expected.clone()));
        assert_eq!(clone.helper_model(), Some(expected));

        // Blank effort normalizes to None; blank model clears the selection.
        ctx.set_helper_model(Some(super::HelperModel {
            model: "claude-sonnet-4-6".to_string(),
            effort: Some("   ".to_string()),
        }));
        assert_eq!(
            clone.helper_model(),
            Some(super::HelperModel {
                model: "claude-sonnet-4-6".to_string(),
                effort: None,
            })
        );
        ctx.set_helper_model(Some(super::HelperModel {
            model: "   ".to_string(),
            effort: Some("high".to_string()),
        }));
        assert_eq!(clone.helper_model(), None);
    }
}
