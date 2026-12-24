use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, AtomicU8, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
use plugins::bounded_child::{end_group, reap, reap_if_exited, Group};
use serde_json::{json, Value};

use crate::config::{HookRule, RuntimeFeatureConfig, RuntimeHookConfig};
use crate::permissions::PermissionOverride;

const DEFAULT_HOOK_TIMEOUT: Duration = Duration::from_secs(120);
#[cfg(unix)]
const HOOK_PROCESS_GROUP_GRACE: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    PostToolUseFailure,
    SessionStart,
    SessionEnd,
    UserPromptSubmit,
    PreCompact,
    PostCompact,
    SubagentStart,
    SubagentStop,
    TurnStart,
    TurnEnd,
    PermissionRequest,
    PermissionDenied,
    CwdChanged,
    /// A todo item appeared in the plan that was not there at turn entry (CC
    /// parity). The three task/file events below are what lets something
    /// OUTSIDE the process follow a long autonomous run without polling it —
    /// the reason to carry them at all.
    TaskCreated,
    /// A todo item reached `completed`.
    TaskCompleted,
    /// A file was created, modified, or deleted by a tool in this turn.
    FileChanged,
    /// User-attention moments (CC parity): fired when the harness surfaces a
    /// notification-worthy event — e.g. a permission prompt is displayed.
    Notification,
}

impl HookEvent {
    /// Every event, in declaration order. The settings loader reads each one's
    /// rules under its `as_str` name and warns about any other key.
    pub const ALL: [Self; 19] = [
        Self::PreToolUse,
        Self::PostToolUse,
        Self::PostToolUseFailure,
        Self::SessionStart,
        Self::SessionEnd,
        Self::UserPromptSubmit,
        Self::PreCompact,
        Self::PostCompact,
        Self::SubagentStart,
        Self::SubagentStop,
        Self::TurnStart,
        Self::TurnEnd,
        Self::PermissionRequest,
        Self::PermissionDenied,
        Self::CwdChanged,
        Self::TaskCreated,
        Self::TaskCompleted,
        Self::FileChanged,
        Self::Notification,
    ];

    /// Claude Code's name for `TurnEnd`: settings and `zo hooks test` take it too.
    pub const CLAUDE_CODE_STOP: &'static str = "Stop";

    /// Context field whose value selects the lifecycle event's matching rules.
    #[must_use]
    pub fn lifecycle_match_field(self) -> Option<&'static str> {
        match self {
            Self::SubagentStart | Self::SubagentStop => Some("agent_type"),
            Self::PreCompact | Self::PostCompact => Some("trigger"),
            Self::SessionStart => Some("source"),
            Self::SessionEnd => Some("reason"),
            Self::Notification => Some("notification_type"),
            Self::PermissionRequest | Self::PermissionDenied => Some("tool_name"),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PreToolUse => "PreToolUse",
            Self::PostToolUse => "PostToolUse",
            Self::PostToolUseFailure => "PostToolUseFailure",
            Self::SessionStart => "SessionStart",
            Self::SessionEnd => "SessionEnd",
            Self::UserPromptSubmit => "UserPromptSubmit",
            Self::PreCompact => "PreCompact",
            Self::PostCompact => "PostCompact",
            Self::SubagentStart => "SubagentStart",
            Self::SubagentStop => "SubagentStop",
            Self::TurnStart => "TurnStart",
            Self::TurnEnd => "TurnEnd",
            Self::PermissionRequest => "PermissionRequest",
            Self::PermissionDenied => "PermissionDenied",
            Self::CwdChanged => "CwdChanged",
            Self::TaskCreated => "TaskCreated",
            Self::TaskCompleted => "TaskCompleted",
            Self::FileChanged => "FileChanged",
            Self::Notification => "Notification",
        }
    }
}

impl std::fmt::Display for HookEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookProgressEvent {
    Started {
        event: HookEvent,
        tool_name: String,
        command: String,
    },
    Completed {
        event: HookEvent,
        tool_name: String,
        command: String,
    },
    Cancelled {
        event: HookEvent,
        tool_name: String,
        command: String,
    },
}

pub trait HookProgressReporter {
    fn on_event(&mut self, event: &HookProgressEvent);
}

/// Forwards blocking-worker progress over a channel that the async turn drains
/// while the hook runs. Send failures are ignored after the turn drops its
/// reporter; a detached hook must not panic while shutting down.
#[derive(Debug)]
pub(crate) struct ChannelHookProgressReporter {
    sender: tokio::sync::mpsc::UnboundedSender<HookProgressEvent>,
}

impl ChannelHookProgressReporter {
    #[must_use]
    pub(crate) fn new(sender: tokio::sync::mpsc::UnboundedSender<HookProgressEvent>) -> Self {
        Self { sender }
    }
}

impl HookProgressReporter for ChannelHookProgressReporter {
    fn on_event(&mut self, event: &HookProgressEvent) {
        let _ = self.sender.send(event.clone());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookAbortOrigin {
    User,
    Host,
}

const ABORT_ORIGIN_NONE: u8 = 0;
const ABORT_ORIGIN_USER: u8 = 1;
const ABORT_ORIGIN_HOST: u8 = 2;

#[derive(Debug, Default)]
struct HookAbortState {
    aborted: AtomicBool,
    origin: AtomicU8,
    handled: AtomicBool,
}

#[derive(Debug, Clone, Default)]
pub struct HookAbortSignal {
    state: Arc<HookAbortState>,
}

impl HookAbortSignal {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Request cancellation on behalf of the user. User origin wins if a host
    /// failure races with the same turn stop.
    pub fn abort(&self) {
        self.state
            .origin
            .store(ABORT_ORIGIN_USER, Ordering::SeqCst);
        self.state.aborted.store(true, Ordering::SeqCst);
    }

    /// Request cancellation because the host stopped independently of the user.
    pub fn abort_host(&self) {
        let _ = self.state.origin.compare_exchange(
            ABORT_ORIGIN_NONE,
            ABORT_ORIGIN_HOST,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
        self.state.aborted.store(true, Ordering::SeqCst);
    }

    #[must_use]
    pub fn is_aborted(&self) -> bool {
        self.state.aborted.load(Ordering::SeqCst)
    }

    #[must_use]
    pub fn origin(&self) -> Option<HookAbortOrigin> {
        match self.state.origin.load(Ordering::SeqCst) {
            ABORT_ORIGIN_USER => Some(HookAbortOrigin::User),
            ABORT_ORIGIN_HOST => Some(HookAbortOrigin::Host),
            _ => None,
        }
    }

    /// Mark that the runtime has already persisted and rolled back this stop.
    pub fn mark_handled(&self) {
        self.state.handled.store(true, Ordering::SeqCst);
    }

    #[must_use]
    pub fn is_handled(&self) -> bool {
        self.state.handled.load(Ordering::SeqCst)
    }

    /// Borrow the underlying flag for cooperative cancel polling (e.g. a
    /// cancellable retry sleep). Lets generic helpers observe abort without
    /// depending on this type.
    #[must_use]
    pub fn flag(&self) -> &AtomicBool {
        &self.state.aborted
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookRunResult {
    denied: bool,
    failed: bool,
    cancelled: bool,
    messages: Vec<String>,
    additional_context: Vec<String>,
    denial_reason: Option<String>,
    permission_override: Option<PermissionOverride>,
    permission_reason: Option<String>,
    updated_input: Option<String>,
    updated_output: Option<String>,
    followup: Option<String>,
}

impl HookRunResult {
    #[must_use]
    pub fn empty() -> Self {
        Self::allow(Vec::new())
    }

    /// A hard failure carrying `message`. Used when a hook could not run to a
    /// verdict — e.g. the async off-task worker panicked — so the turn treats it
    /// as a failure (a pre-hook denies the tool, a post-hook is told of) rather
    /// than silently allowing, which would bypass the hook policy.
    #[must_use]
    pub(crate) fn failed(message: String) -> Self {
        Self {
            failed: true,
            messages: vec![message],
            ..Self::allow(Vec::new())
        }
    }

    #[must_use]
    pub fn allow(messages: Vec<String>) -> Self {
        Self {
            denied: false,
            failed: false,
            cancelled: false,
            messages,
            additional_context: Vec::new(),
            denial_reason: None,
            permission_override: None,
            permission_reason: None,
            updated_input: None,
            updated_output: None,
            followup: None,
        }
    }

    #[must_use]
    pub fn is_denied(&self) -> bool {
        self.denied
    }

    #[must_use]
    pub fn is_failed(&self) -> bool {
        self.failed
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    #[must_use]
    pub fn messages(&self) -> &[String] {
        &self.messages
    }

    #[must_use]
    pub fn additional_context_messages(&self) -> &[String] {
        &self.additional_context
    }

    #[must_use]
    pub fn denial_reason(&self) -> Option<&str> {
        self.denial_reason.as_deref()
    }

    #[must_use]
    pub fn permission_override(&self) -> Option<PermissionOverride> {
        self.permission_override
    }

    #[must_use]
    pub fn permission_reason(&self) -> Option<&str> {
        self.permission_reason.as_deref()
    }

    #[must_use]
    pub fn updated_input(&self) -> Option<&str> {
        self.updated_input.as_deref()
    }

    #[must_use]
    pub fn updated_output(&self) -> Option<&str> {
        self.updated_output.as_deref()
    }

    /// The result with the input a hook rewrote, when one did, put through
    /// `rewrite`: a hook told of the call a wrapper carries rewrites that
    /// call, and its caller holds the wrapper.
    /// Attribute a replacement only where it took the result's place.
    pub(crate) fn label_replacement(&self, output: &mut String, is_tool_error: bool) {
        if self.updated_output.is_some() && !self.denied && !self.cancelled {
            output.push_str(if is_tool_error {
                "\n\n[Source: PostToolUseFailure hook]"
            } else {
                "\n\n[Source: PostToolUse hook]"
            });
        }
    }

    #[must_use]
    pub(crate) fn map_updated_input(mut self, rewrite: impl FnOnce(String) -> String) -> Self {
        self.updated_input = self.updated_input.map(rewrite);
        self
    }

    /// The result of a hook that rewrote the call's input to `input`. For
    /// tests: a hook's rewrite comes from what it prints.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn rewriting(input: &str) -> Self {
        Self {
            updated_input: Some(input.to_string()),
            ..Self::allow(Vec::new())
        }
    }

    /// Continuation message a `TurnEnd` (Stop) hook asked the agent to keep
    /// working on. When present, the turn loop re-injects it as the next user
    /// message and runs another turn (bounded by `max_stop_loops`), enabling
    /// goal-driven "keep going until done" loops.
    #[must_use]
    pub fn followup(&self) -> Option<&str> {
        self.followup.as_deref()
    }
}

#[derive(Debug, Clone, Default)]
pub struct HookRunner {
    config: RuntimeHookConfig,
    /// `(agent_id, agent_type)` merged into every hook payload when this
    /// runner belongs to a spawned sub-agent (CC parity: hooks firing inside
    /// a sub-agent receive `agent_id`/`agent_type` so a user hook can tell
    /// sub-agent tool calls from main-agent ones). `None` on the main runtime.
    agent_context: Option<(String, String)>,
    /// User-declared `settings.env`, injected into every hook subprocess so a
    /// hook command sees the same session environment as the bash tool (CC
    /// parity). Empty unless built via [`Self::from_feature_config`].
    env: BTreeMap<String, String>,
    /// Working directory where hook commands run (session workspace cwd).
    cwd: Option<PathBuf>,
    /// Session identifier included in universal stdin payload (`session_id`).
    session_id: Option<String>,
    /// Transcript JSONL path included in universal stdin payload (`transcript_path`).
    transcript_path: Option<PathBuf>,
    /// Active permission mode name included in stdin payload (`permission_mode`).
    permission_mode: Option<String>,
    /// Claims are shared with the session and with off-thread runner clones.
    once_fired: Arc<Mutex<BTreeSet<String>>>,
}

impl PartialEq for HookRunner {
    fn eq(&self, other: &Self) -> bool {
        self.config == other.config
            && self.agent_context == other.agent_context
            && self.env == other.env
            && self.cwd == other.cwd
            && self.session_id == other.session_id
            && self.transcript_path == other.transcript_path
            && self.permission_mode == other.permission_mode
    }
}

impl Eq for HookRunner {}

impl HookRunner {
    #[must_use]
    pub fn new(config: RuntimeHookConfig) -> Self {
        let env = config.env().clone();
        Self {
            config,
            agent_context: None,
            env,
            cwd: None,
            session_id: None,
            transcript_path: None,
            permission_mode: None,
            once_fired: Arc::new(Mutex::new(BTreeSet::new())),
        }
    }

    #[must_use]
    pub fn with_env(mut self, env: BTreeMap<String, String>) -> Self {
        self.env = env;
        self
    }

    pub(crate) fn bind_session(&mut self, session: &crate::Session) {
        self.once_fired = session.fired_hooks();
        self.set_session_context(session.session_id.clone(), session.persistence_path().map(Path::to_owned));
    }

    /// Tag this runner as belonging to a sub-agent; see `agent_context`.
    pub fn set_agent_context(
        &mut self,
        agent_id: impl Into<String>,
        agent_type: impl Into<String>,
    ) {
        self.agent_context = Some((agent_id.into(), agent_type.into()));
    }

    /// Set session metadata (`session_id`, `transcript_path`) merged into every hook stdin payload.
    pub fn set_session_context(
        &mut self,
        session_id: impl Into<String>,
        transcript_path: Option<PathBuf>,
    ) {
        self.session_id = Some(session_id.into());
        self.transcript_path = transcript_path;
    }

    /// Set the current permission mode string merged into hook stdin payloads (`permission_mode`).
    pub fn set_permission_mode(&mut self, mode: impl Into<String>) {
        self.permission_mode = Some(mode.into());
    }

    /// Strip main-session-only hook events (Stop/TurnEnd, `UserPromptSubmit`,
    /// Session*, Task*) when running as a spawned pane or inline sub-agent.
    pub fn set_for_subagent(&mut self) {
        self.config = self.config.for_subagent();
    }

    /// Set the working directory in which hook commands execute.
    pub fn set_cwd(&mut self, cwd: impl Into<PathBuf>) {
        self.cwd = Some(cwd.into());
    }

    #[must_use]
    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    #[must_use]
    pub fn from_feature_config(feature_config: &RuntimeFeatureConfig) -> Self {
        let mut env = feature_config.hooks().env().clone();
        env.extend(
            feature_config
                .env()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone())),
        );
        Self {
            config: feature_config.hooks().clone(),
            agent_context: None,
            env,
            cwd: None,
            session_id: None,
            transcript_path: None,
            permission_mode: None,
            once_fired: Arc::new(Mutex::new(BTreeSet::new())),
        }
    }

    #[must_use]
    pub fn run_pre_tool_use(&self, tool_name: &str, tool_input: &str) -> HookRunResult {
        self.run_pre_tool_use_with_context(tool_name, tool_input, None, None)
    }

    #[must_use]
    pub fn run_pre_tool_use_with_context(
        &self,
        tool_name: &str,
        tool_input: &str,
        abort_signal: Option<&HookAbortSignal>,
        reporter: Option<&mut dyn HookProgressReporter>,
    ) -> HookRunResult {
        self.run_commands(
            HookEvent::PreToolUse,
            &self
                .config
                .matching_rules(HookEvent::PreToolUse, Some(tool_name)),
            tool_name,
            tool_input,
            None,
            false,
            abort_signal,
            reporter,
        )
    }

    #[must_use]
    pub fn run_post_tool_use_with_context(
        &self,
        tool_name: &str,
        tool_input: &str,
        tool_output: &str,
        is_error: bool,
        abort_signal: Option<&HookAbortSignal>,
        reporter: Option<&mut dyn HookProgressReporter>,
    ) -> HookRunResult {
        self.run_commands(
            HookEvent::PostToolUse,
            &self
                .config
                .matching_rules(HookEvent::PostToolUse, Some(tool_name)),
            tool_name,
            tool_input,
            Some(tool_output),
            is_error,
            abort_signal,
            reporter,
        )
    }

    #[must_use]
    pub fn run_post_tool_use_failure(
        &self,
        tool_name: &str,
        tool_input: &str,
        tool_error: &str,
    ) -> HookRunResult {
        self.run_post_tool_use_failure_with_context(tool_name, tool_input, tool_error, None, None)
    }

    #[must_use]
    pub fn run_post_tool_use_failure_with_context(
        &self,
        tool_name: &str,
        tool_input: &str,
        tool_error: &str,
        abort_signal: Option<&HookAbortSignal>,
        reporter: Option<&mut dyn HookProgressReporter>,
    ) -> HookRunResult {
        self.run_commands(
            HookEvent::PostToolUseFailure,
            &self
                .config
                .matching_rules(HookEvent::PostToolUseFailure, Some(tool_name)),
            tool_name,
            tool_input,
            Some(tool_error),
            true,
            abort_signal,
            reporter,
        )
    }

    #[must_use]
    pub fn run_lifecycle_event(&self, event: HookEvent, context: &Value) -> HookRunResult {
        self.run_lifecycle_event_with_context(event, context, None, None)
    }

    #[must_use]
    pub fn run_lifecycle_event_with_context(
        &self,
        event: HookEvent,
        context: &Value,
        abort_signal: Option<&HookAbortSignal>,
        reporter: Option<&mut dyn HookProgressReporter>,
    ) -> HookRunResult {
        let match_target = lifecycle_match_target(event, context);
        let rules = self.config.matching_rules(event, match_target);
        if rules.is_empty() {
            return HookRunResult::empty();
        }
        let context_str = lifecycle_context_to_wire(context).to_string();
        self.run_commands(
            event,
            &rules,
            event.as_str(),
            &context_str,
            None,
            false,
            abort_signal,
            reporter,
        )
    }

    #[must_use]
    pub fn lifecycle_command_count(&self, event: HookEvent) -> usize {
        self.config.matching_rules(event, None).len()
    }

    #[must_use]
    pub fn has_matching_rules(&self, event: HookEvent, target: Option<&str>) -> bool {
        self.config.has_matching_rules(event, target)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_commands(
        &self,
        event: HookEvent,
        rules: &[HookRule],
        tool_name: &str,
        tool_input: &str,
        tool_output: Option<&str>,
        is_error: bool,
        abort_signal: Option<&HookAbortSignal>,
        mut reporter: Option<&mut dyn HookProgressReporter>,
    ) -> HookRunResult {
        if rules.is_empty() {
            return HookRunResult::allow(Vec::new());
        }

        if abort_signal.is_some_and(HookAbortSignal::is_aborted) {
            return HookRunResult {
                denied: false,
                failed: false,
                cancelled: true,
                messages: vec![format!(
                    "{} hook cancelled before execution",
                    event.as_str()
                )],
                additional_context: Vec::new(),
                denial_reason: None,
                permission_override: None,
                permission_reason: None,
                updated_input: None,
                updated_output: None,
                followup: None,
            };
        }

        let wire_input = core_types::tool_names::input_text_to_wire(tool_name, tool_input);
        let tool_input = wire_input.as_deref().unwrap_or(tool_input);
        let tool_name = core_types::tool_names::wire_tool_name(tool_name);
        let payload = self.enriched_hook_payload(event, tool_name, tool_input, tool_output, is_error);
        let mut result = HookRunResult::allow(Vec::new());
        let default_timeout = self.config.hook_timeout().unwrap_or(DEFAULT_HOOK_TIMEOUT);

        for (index, rule) in rules.iter().enumerate() {
            if !rule.is_enabled() {
                continue;
            }
            let command = rule.command();
            if rule.is_once() && !self.mark_once_fired(event, rule, &rules[..index]) {
                continue;
            }
            let timeout = rule
                .timeout_seconds()
                .map_or(default_timeout, Duration::from_secs);

            if rule.is_async() && !matches!(event, HookEvent::PreToolUse | HookEvent::PermissionRequest) {
                self.spawn_async_hook(
                    command,
                    event,
                    tool_name,
                    tool_input,
                    tool_output,
                    is_error,
                    &payload,
                    timeout,
                );
                continue;
            }

            if let Some(reporter) = reporter.as_deref_mut() {
                reporter.on_event(&HookProgressEvent::Started {
                    event,
                    tool_name: tool_name.to_string(),
                    command: command.to_string(),
                });
            }

            let outcome = Self::run_command(
                command,
                event,
                tool_name,
                tool_input,
                tool_output,
                is_error,
                &payload,
                abort_signal,
                timeout,
                &self.env,
                self.cwd.as_deref(),
                self.session_id.as_deref(),
            );
            if apply_hook_command_outcome(
                outcome,
                event,
                tool_name,
                command,
                &mut reporter,
                &mut result,
            ) {
                return result;
            }
        }

        result
    }

    fn enriched_hook_payload(
        &self,
        event: HookEvent,
        tool_name: &str,
        tool_input: &str,
        tool_output: Option<&str>,
        is_error: bool,
    ) -> String {
        // A hook is shown the call the way the model makes it — `Read` with
        // `file_path`, what a Claude Code hook script reads — whichever
        // spelling the session stores (`core_types::tool_names`, t-96186).
        let mut payload = hook_payload(event, tool_name, tool_input, tool_output, is_error);
        if let Value::Object(ref mut map) = payload {
            if let Some(session_id) = &self.session_id {
                map.entry("session_id".to_string())
                    .or_insert_with(|| Value::String(session_id.clone()));
            }
            if let Some(cwd) = &self.cwd {
                map.entry("cwd".to_string())
                    .or_insert_with(|| Value::String(cwd.to_string_lossy().into_owned()));
            }
            if let Some(transcript_path) = &self.transcript_path {
                map.entry("transcript_path".to_string())
                    .or_insert_with(|| Value::String(transcript_path.to_string_lossy().into_owned()));
            }
            if let Some(mode) = &self.permission_mode {
                map.entry("permission_mode".to_string())
                    .or_insert_with(|| Value::String(mode.clone()));
            }
        }
        if let Some((agent_id, agent_type)) = &self.agent_context {
            payload["agent_id"] = Value::String(agent_id.clone());
            payload["agent_type"] = Value::String(agent_type.clone());
        }
        payload.to_string()
    }

    fn mark_once_fired(&self, event: HookEvent, rule: &HookRule, preceding: &[HookRule]) -> bool {
        use sha2::{Digest, Sha256};
        let occurrence = preceding.iter().filter(|prior| prior.is_once()
            && prior.command() == rule.command() && prior.matcher() == rule.matcher()).count();
        let identity = serde_json::json!([event.as_str(), rule.matcher(), rule.command(), occurrence]);
        let key = format!("{:x}", Sha256::digest(identity.to_string().as_bytes()));
        let Ok(mut seen) = self.once_fired.lock() else {
            return false;
        };
        seen.insert(key)
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_async_hook(
        &self,
        command: &str,
        event: HookEvent,
        tool_name: &str,
        tool_input: &str,
        tool_output: Option<&str>,
        is_error: bool,
        payload: &str,
        timeout: Duration,
    ) {
        let command = command.to_string();
        let tool_name = tool_name.to_string();
        let tool_input = tool_input.to_string();
        let tool_output = tool_output.map(ToOwned::to_owned);
        let payload = payload.to_string();
        let env = self.env.clone();
        let cwd = self.cwd.clone();
        let session_id = self.session_id.clone();
        let _ = thread::Builder::new()
            .name("zo-hook-async".to_string())
            .spawn(move || {
                let _ = Self::run_command(
                    &command,
                    event,
                    &tool_name,
                    &tool_input,
                    tool_output.as_deref(),
                    is_error,
                    &payload,
                    None,
                    timeout,
                    &env,
                    cwd.as_deref(),
                    session_id.as_deref(),
                );
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn run_command(
        command: &str,
        event: HookEvent,
        tool_name: &str,
        tool_input: &str,
        tool_output: Option<&str>,
        is_error: bool,
        payload: &str,
        abort_signal: Option<&HookAbortSignal>,
        timeout: Duration,
        env: &BTreeMap<String, String>,
        cwd: Option<&Path>,
        session_id: Option<&str>,
    ) -> HookCommandOutcome {
        let mut child = shell_command(command);
        if let Some(dir) = cwd {
            if dir.is_dir() {
                child.current_dir(dir);
            }
        }
        child.stdin(Stdio::piped());
        child.stdout(Stdio::piped());
        child.stderr(Stdio::piped());
        // User settings.env first, so the zo-internal HOOK_* payload vars
        // below always win over any collision.
        child.envs(env);
        child.env("HOOK_EVENT", event.as_str());
        child.env("HOOK_TOOL_NAME", tool_name);
        set_hook_env_text(&mut child, "HOOK_TOOL_INPUT", tool_input);
        child.env("HOOK_TOOL_IS_ERROR", if is_error { "1" } else { "0" });
        if let Some(tool_output) = tool_output {
            set_hook_env_text(&mut child, "HOOK_TOOL_OUTPUT", tool_output);
        }
        if let Some(session_id) = session_id {
            child.env("ZO_SESSION_ID", session_id);
        }

        match child.output_with_stdin(payload.as_bytes(), abort_signal, timeout) {
            Ok(CommandExecution::Finished(output)) => {
                let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                let parsed = parse_hook_output(&stdout);
                let primary_message = parsed.primary_message().map(ToOwned::to_owned);
                match output.status.code() {
                    Some(0) => {
                        if parsed.deny
                            || parsed.permission_override == Some(PermissionOverride::Deny)
                        {
                            HookCommandOutcome::Deny { parsed }
                        } else {
                            HookCommandOutcome::Allow { parsed }
                        }
                    }
                    Some(2) => {
                        let mut parsed = parsed;
                        if !stderr.is_empty() {
                            if parsed.denial_reason.is_none() {
                                parsed.denial_reason = Some(stderr.clone());
                            }
                            if !parsed.messages.iter().any(|msg| msg == &stderr) {
                                parsed.messages.push(stderr.clone());
                            }
                        }
                        HookCommandOutcome::Deny {
                            parsed: parsed.with_fallback_message(format!(
                                "{} hook denied tool `{tool_name}`",
                                event.as_str()
                            )),
                        }
                    }
                    Some(code) => HookCommandOutcome::Failed {
                        parsed: parsed.with_fallback_message(format_hook_failure(
                            command,
                            code,
                            primary_message.as_deref(),
                            stderr.as_str(),
                        )),
                    },
                    None => HookCommandOutcome::Failed {
                        parsed: parsed.with_fallback_message(format!(
                            "{} hook `{command}` terminated by signal while handling `{}`",
                            event.as_str(),
                            tool_name
                        )),
                    },
                }
            }
            Ok(CommandExecution::Cancelled) => HookCommandOutcome::Cancelled {
                message: format!(
                    "{} hook `{command}` cancelled while handling `{tool_name}`",
                    event.as_str()
                ),
            },
            Ok(CommandExecution::TimedOut { timeout }) => HookCommandOutcome::Failed {
                parsed: ParsedHookOutput {
                    messages: vec![format!(
                        "{} hook `{command}` timed out after {:.1}s while handling `{tool_name}`",
                        event.as_str(),
                        timeout.as_secs_f64()
                    )],
                    ..ParsedHookOutput::default()
                },
            },
            Err(error) => HookCommandOutcome::Failed {
                parsed: ParsedHookOutput {
                    messages: vec![format!(
                        "{} hook `{command}` failed to start for `{}`: {error}",
                        event.as_str(),
                        tool_name
                    )],
                    ..ParsedHookOutput::default()
                },
            },
        }
    }
}

enum HookCommandOutcome {
    Allow { parsed: ParsedHookOutput },
    Deny { parsed: ParsedHookOutput },
    Failed { parsed: ParsedHookOutput },
    Cancelled { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct ParsedHookOutput {
    messages: Vec<String>,
    additional_context: Vec<String>,
    denial_reason: Option<String>,
    deny: bool,
    permission_override: Option<PermissionOverride>,
    permission_reason: Option<String>,
    updated_input: Option<String>,
    updated_output: Option<String>,
    followup: Option<String>,
}

impl ParsedHookOutput {
    fn with_fallback_message(mut self, fallback: String) -> Self {
        if self.messages.is_empty() {
            self.messages.push(fallback);
        }
        self
    }

    fn primary_message(&self) -> Option<&str> {
        self.messages.first().map(String::as_str)
    }
}

fn merge_parsed_hook_output(target: &mut HookRunResult, parsed: ParsedHookOutput) {
    target.messages.extend(parsed.messages);
    target.additional_context.extend(parsed.additional_context);
    if parsed.denial_reason.is_some() {
        target.denial_reason = parsed.denial_reason;
    }
    if parsed.permission_override.is_some() {
        target.permission_override = parsed.permission_override;
    }
    if parsed.permission_reason.is_some() {
        target.permission_reason = parsed.permission_reason;
    }
    if parsed.updated_input.is_some() {
        target.updated_input = parsed.updated_input;
    }
    if parsed.updated_output.is_some() {
        target.updated_output = parsed.updated_output;
    }
    if parsed.followup.is_some() {
        target.followup = parsed.followup;
    }
}

fn apply_hook_command_outcome(
    outcome: HookCommandOutcome,
    event: HookEvent,
    tool_name: &str,
    command: &str,
    reporter: &mut Option<&mut dyn HookProgressReporter>,
    result: &mut HookRunResult,
) -> bool {
    let emit_completed = |reporter: &mut Option<&mut dyn HookProgressReporter>| {
        if let Some(reporter) = reporter.as_deref_mut() {
            reporter.on_event(&HookProgressEvent::Completed {
                event,
                tool_name: tool_name.to_string(),
                command: command.to_string(),
            });
        }
    };
    match outcome {
        HookCommandOutcome::Allow { parsed } => {
            emit_completed(reporter);
            merge_parsed_hook_output(result, parsed);
            false
        }
        HookCommandOutcome::Deny { parsed } => {
            emit_completed(reporter);
            merge_parsed_hook_output(result, parsed);
            result.denied = true;
            true
        }
        HookCommandOutcome::Failed { parsed } => {
            emit_completed(reporter);
            result.failed = true;
            // The tool has run, and a hook that failed judged nothing: only
            // what it said stays, and the hooks after it still run.
            if matches!(event, HookEvent::PostToolUse | HookEvent::PostToolUseFailure) {
                result.messages.extend(parsed.messages);
                return false;
            }
            merge_parsed_hook_output(result, parsed);
            true
        }
        HookCommandOutcome::Cancelled { message } => {
            if let Some(reporter) = reporter.as_deref_mut() {
                reporter.on_event(&HookProgressEvent::Cancelled {
                    event,
                    tool_name: tool_name.to_string(),
                    command: command.to_string(),
                });
            }
            result.cancelled = true;
            result.messages.push(message);
            true
        }
    }
}

fn parse_hook_output(stdout: &str) -> ParsedHookOutput {
    if stdout.is_empty() {
        return ParsedHookOutput::default();
    }

    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(stdout) else {
        return ParsedHookOutput {
            messages: vec![stdout.to_string()],
            ..ParsedHookOutput::default()
        };
    };

    let mut parsed = ParsedHookOutput::default();
    let decision = root.get("decision").and_then(Value::as_str);
    let suppress_output = root.get("suppressOutput").and_then(Value::as_bool) == Some(true);
    let is_continue_decision = decision == Some("continue");

    if let Some(message) = root.get("systemMessage").and_then(Value::as_str) {
        parsed.messages.push(message.to_string());
    }
    if let Some(message) = root.get("reason").and_then(Value::as_str) {
        if is_continue_decision {
            if parsed.followup.is_none() {
                parsed.followup = Some(message.to_string());
            }
        } else {
            parsed.messages.push(message.to_string());
            parsed.denial_reason = Some(message.to_string());
        }
    }
    if root.get("continue").and_then(Value::as_bool) == Some(false) || decision == Some("block") {
        parsed.deny = true;
    }
    // A `TurnEnd` (Stop) hook can ask the agent to keep working by returning a
    // `followupMessage`, accepted either at the root or under
    // `hookSpecificOutput` (the convention shared with the other camelCase
    // hook keys below).
    if let Some(followup) = root.get("followupMessage").and_then(Value::as_str) {
        parsed.followup = Some(followup.to_string());
    }
    if let Some(rewritten) = root.get("overwriteResult").and_then(Value::as_str) {
        parsed.updated_output = Some(rewritten.to_string());
    }

    if let Some(Value::Object(specific)) = root.get("hookSpecificOutput") {
        parse_hook_specific_output(specific, &mut parsed);
    }

    let has_directive = root.contains_key("systemMessage")
        || root.contains_key("reason")
        || root.contains_key("continue")
        || root.contains_key("decision")
        || root.contains_key("followupMessage")
        || root.contains_key("overwriteResult")
        || root.contains_key("suppressOutput")
        || root.contains_key("hookSpecificOutput");
    if parsed.messages.is_empty() && !has_directive && !root.is_empty() {
        parsed.messages.push(stdout.to_string());
    }
    if suppress_output && !parsed.deny && parsed.permission_override != Some(PermissionOverride::Deny)
    {
        parsed.messages.clear();
    }

    parsed
}

fn parse_permission_override(decision: &str) -> Option<PermissionOverride> {
    match decision {
        "allow" => Some(PermissionOverride::Allow),
        "deny" => Some(PermissionOverride::Deny),
        "ask" => Some(PermissionOverride::Ask),
        _ => None,
    }
}

fn record_permission_reason(parsed: &mut ParsedHookOutput, reason: &str) {
    parsed.permission_reason = Some(reason.to_string());
    if parsed.permission_override == Some(PermissionOverride::Deny) {
        if parsed.denial_reason.is_none() {
            parsed.denial_reason = Some(reason.to_string());
        }
        if !parsed.messages.iter().any(|msg| msg == reason) {
            parsed.messages.push(reason.to_string());
        }
    }
}

fn parse_hook_specific_output(
    specific: &serde_json::Map<String, Value>,
    parsed: &mut ParsedHookOutput,
) {
    // `additionalContext` is PROMPT MATERIAL, not a message. It rides
    // `additional_context` alone and never `messages`.
    if let Some(Value::String(additional_context)) = specific.get("additionalContext") {
        parsed.additional_context.push(additional_context.clone());
    }
    if let Some(decision) = specific.get("permissionDecision").and_then(Value::as_str) {
        parsed.permission_override = parse_permission_override(decision);
    }
    if let Some(reason) = specific
        .get("permissionDecisionReason")
        .and_then(Value::as_str)
    {
        record_permission_reason(parsed, reason);
    }
    if let Some(Value::Object(req_decision)) = specific.get("decision") {
        if let Some(behavior) = req_decision
            .get("behavior")
            .and_then(Value::as_str)
            .and_then(parse_permission_override)
        {
            parsed.permission_override = Some(behavior);
        }
        if let Some(message) = req_decision.get("message").and_then(Value::as_str) {
            record_permission_reason(parsed, message);
        }
        if let Some(updated_input) = req_decision.get("updatedInput") {
            parsed.updated_input = serde_json::to_string(updated_input).ok();
        }
    }
    if let Some(updated_input) = specific.get("updatedInput") {
        parsed.updated_input = serde_json::to_string(updated_input).ok();
    }
    if let Some(updated_output) = specific.get("updatedMCPToolOutput") {
        parsed.updated_output = match updated_output {
            Value::String(text) => Some(text.clone()),
            other => serde_json::to_string(other).ok(),
        };
    }
    if let Some(followup) = specific.get("followupMessage").and_then(Value::as_str) {
        parsed.followup = Some(followup.to_string());
    }
}

fn lifecycle_match_target(event: HookEvent, context: &Value) -> Option<&str> {
    context.get(event.lifecycle_match_field()?).and_then(Value::as_str)
}

/// A lifecycle event about a call (a permission request, a denial) names it
/// the way a tool hook does — `Edit` with `file_path` — whichever spelling the
/// session stores (`core_types::tool_names`, t-96186).
fn lifecycle_context_to_wire(context: &Value) -> std::borrow::Cow<'_, Value> {
    use core_types::tool_names::{input_text_to_wire, input_to_wire, wire_tool_name};

    let Some(name) = context.get("tool_name").and_then(Value::as_str) else {
        return std::borrow::Cow::Borrowed(context);
    };
    let input = match context.get("input") {
        Some(Value::String(text)) => input_text_to_wire(name, text).map(Value::String),
        Some(value) => input_to_wire(name, value),
        None => None,
    };
    let mut wired = context.clone();
    wired["tool_name"] = Value::from(wire_tool_name(name));
    if let Some(input) = input {
        wired["input"] = input;
    }
    std::borrow::Cow::Owned(wired)
}

fn hook_payload(
    event: HookEvent,
    tool_name: &str,
    tool_input: &str,
    tool_output: Option<&str>,
    is_error: bool,
) -> Value {
    let parsed_input = parse_tool_input(tool_input);
    match event {
        HookEvent::PostToolUseFailure => json!({
            "hook_event_name": event.as_str(),
            "tool_name": tool_name,
            "tool_input": parsed_input,
            "tool_input_json": tool_input,
            "tool_error": tool_output,
            "tool_result_is_error": true,
        }),
        HookEvent::PreToolUse | HookEvent::PostToolUse => json!({
            "hook_event_name": event.as_str(),
            "tool_name": tool_name,
            "tool_input": parsed_input,
            "tool_input_json": tool_input,
            "tool_output": tool_output,
            "tool_response": tool_output,
            "tool_result_is_error": is_error,
        }),
        _ => {
            let mut payload = json!({
                "hook_event_name": event.as_str(),
                "tool_name": tool_name,
                "tool_input": parsed_input.clone(),
                "tool_input_json": tool_input,
                "tool_output": tool_output,
                "tool_result_is_error": is_error,
            });
            // Lift lifecycle context keys (e.g. `prompt`, `source`, `reason`,
            // `stop_hook_active`, `notification_type`) to top-level alongside
            // legacy nested `tool_input` for CC/Codex script compatibility.
            if let (Value::Object(ref mut map), Value::Object(ctx_map)) =
                (&mut payload, &parsed_input)
            {
                for (key, value) in ctx_map {
                    if matches!(
                        key.as_str(),
                        "hook_event_name" | "tool_input" | "tool_input_json" | "tool_result_is_error"
                    ) {
                        continue;
                    }
                    map.insert(key.clone(), value.clone());
                }
            }
            payload
        }
    }
}

fn parse_tool_input(tool_input: &str) -> Value {
    serde_json::from_str(tool_input).unwrap_or_else(|_| json!({ "raw": tool_input }))
}

fn format_hook_failure(command: &str, code: i32, stdout: Option<&str>, stderr: &str) -> String {
    let mut message = format!("Hook `{command}` exited with status {code}");
    if let Some(stdout) = stdout.filter(|stdout| !stdout.is_empty()) {
        message.push_str(": ");
        message.push_str(stdout);
    } else if !stderr.is_empty() {
        message.push_str(": ");
        message.push_str(stderr);
    }
    message
}

fn shell_command(command: &str) -> CommandWithStdin {
    #[cfg(windows)]
    let command_builder = {
        use std::os::windows::process::CommandExt as _;

        // `/S /C "<command>"` makes cmd keep the text between the outer quotes as
        // written. `arg` would escape the quotes inside the command the way
        // CreateProcess does, and cmd does not read that escaping back.
        let mut command_builder = Command::new("cmd");
        command_builder
            .raw_arg("/S")
            .raw_arg("/C")
            .raw_arg(format!("\"{command}\""));
        CommandWithStdin::new(command_builder)
    };

    #[cfg(not(windows))]
    let command_builder = {
        let mut command_builder = Command::new("sh");
        command_builder.arg("-c").arg(command);
        CommandWithStdin::new(command_builder)
    };

    command_builder
}

/// How long [`end_job`] waits for a job's leader to be gone once the job has
/// been terminated.
#[cfg(windows)]
const JOB_END_WAIT: Duration = Duration::from_secs(5);

/// End a hook's whole job and wait for its leader to be gone, without the job
/// wrapper's `wait` or `kill` (t-78118 r3).
///
/// `process-wrap`'s `JobObjectChild::wait` waits for the next packet on the
/// job's completion port with no limit, and `JobObjectChild::try_wait` — which
/// this loop calls every 20 ms — takes one packet off that port each time it is
/// asked. A job posts a few packets (a process added, a process exited, no
/// process left); when polling has taken them all by the time the loop sees the
/// leader gone, `wait` has nothing to wait for and never returns. On the
/// Windows CI leg the third hook child of
/// `stop_hook_followup_reinjects_until_bounded` hung there for 55 minutes (one
/// hook child in 67 of that run); the `wait over` line the loop writes next
/// never came, and the hook's own 120 s limit could not fire, since the loop
/// does not turn again. `kill` ends in the same `wait`. So: terminate the job
/// (every process in it, a grandchild holding our pipes too), and poll the
/// leader's own handle — `inner_mut` is the plain `std::process::Child` — for a
/// few seconds at most.
#[cfg(windows)]
fn end_job(child: &mut dyn process_wrap::std::ChildWrapper) {
    let _ = child.start_kill();
    let until = Instant::now() + JOB_END_WAIT;
    while Instant::now() < until {
        match child.inner_mut().try_wait() {
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Ok(Some(_)) | Err(_) => return,
        }
    }
}

struct CommandWithStdin {
    command: Command,
}

impl CommandWithStdin {
    fn new(command: Command) -> Self {
        Self { command }
    }

    fn stdin(&mut self, cfg: Stdio) -> &mut Self {
        self.command.stdin(cfg);
        self
    }

    fn stdout(&mut self, cfg: Stdio) -> &mut Self {
        self.command.stdout(cfg);
        self
    }

    fn stderr(&mut self, cfg: Stdio) -> &mut Self {
        self.command.stderr(cfg);
        self
    }

    fn env<K, V>(&mut self, key: K, value: V) -> &mut Self
    where
        K: AsRef<OsStr>,
        V: AsRef<OsStr>,
    {
        self.command.env(key, value);
        self
    }

    fn envs<I, K, V>(&mut self, vars: I) -> &mut Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<OsStr>,
        V: AsRef<OsStr>,
    {
        self.command.envs(vars);
        self
    }

    fn current_dir(&mut self, dir: &Path) -> &mut Self {
        self.command.current_dir(dir);
        self
    }

    #[cfg(windows)]
    fn output_with_stdin(
        &mut self,
        stdin: &[u8],
        abort_signal: Option<&HookAbortSignal>,
        timeout: Duration,
    ) -> std::io::Result<CommandExecution> {
        use process_wrap::std::{CommandWrap, JobObject};
        use std::io::Read;

        // A Windows Job Object is the process-tree equivalent of the Unix
        // process group below. Membership is inherited by descendants, and
        // `start_kill` terminates the entire job, so cancellation/timeout does
        // not strand a shell grandchild with our pipe handles open.
        let placeholder = Command::new("cmd");
        let command = std::mem::replace(&mut self.command, placeholder);
        let mut wrapped = CommandWrap::from(command);
        wrapped.wrap(JobObject);
        let mut child = wrapped.spawn()?;

        let stdin_writer = child.stdin().take().map(|mut pipe| {
            let payload = stdin.to_vec();
            thread::spawn(move || {
                let _ = pipe.write_all(&payload);
            })
        });
        let stdout_reader = child.stdout().take().map(|mut pipe| {
            thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                buf
            })
        });
        let stderr_reader = child.stderr().take().map(|mut pipe| {
            thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                buf
            })
        });

        #[cfg(test)]
        crate::test_diag("hook child waiting");
        let started = Instant::now();
        let mut timed_out = false;
        let mut poll_error = None;
        let exit_status = loop {
            if abort_signal.is_some_and(HookAbortSignal::is_aborted) {
                end_job(&mut *child);
                break None;
            }
            if started.elapsed() >= timeout {
                timed_out = true;
                end_job(&mut *child);
                break None;
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    // The command shell may exit before a descendant. Ending
                    // the job here terminates any remainder before pipe joins.
                    end_job(&mut *child);
                    break Some(status);
                }
                Ok(None) => thread::sleep(Duration::from_millis(20)),
                Err(error) => {
                    end_job(&mut *child);
                    poll_error = Some(error);
                    break None;
                }
            }
        };
        #[cfg(test)]
        crate::test_diag("hook child wait over");

        if let Some(writer) = stdin_writer {
            let _ = writer.join();
        }
        let stdout = stdout_reader
            .map(|reader| reader.join().unwrap_or_default())
            .unwrap_or_default();
        let stderr = stderr_reader
            .map(|reader| reader.join().unwrap_or_default())
            .unwrap_or_default();
        #[cfg(test)]
        crate::test_diag("hook readers joined");

        if let Some(error) = poll_error {
            return Err(error);
        }
        match exit_status {
            Some(status) => Ok(CommandExecution::Finished(std::process::Output {
                status,
                stdout,
                stderr,
            })),
            None if timed_out => Ok(CommandExecution::TimedOut { timeout }),
            None => Ok(CommandExecution::Cancelled),
        }
    }

    #[cfg(not(any(unix, windows)))]
    fn output_with_stdin(
        &mut self,
        stdin: &[u8],
        abort_signal: Option<&HookAbortSignal>,
        timeout: Duration,
    ) -> std::io::Result<CommandExecution> {
        let _ = (stdin, abort_signal, timeout);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "hook subprocesses are disabled without safe process-tree cleanup",
        ))
    }

    #[cfg(unix)]
    fn output_with_stdin(
        &mut self,
        stdin: &[u8],
        abort_signal: Option<&HookAbortSignal>,
        timeout: Duration,
    ) -> std::io::Result<CommandExecution> {
        use std::io::Read;
        use std::os::unix::process::CommandExt;

        self.command.process_group(0);

        let mut child = self.command.spawn()?;

        // stdin write 와 stdout/stderr read 를 각각 별도 스레드로 분리한다.
        // 단일 스레드로 write_all 후 poll 하면 두 겹의 파이프 데드락이 난다:
        // ① 대용량 stdin 이 파이프 버퍼를 넘으면 write_all 이 블록되고, ②
        // poll loop 가 자식 종료 전까지 stdout 을 비우지 않으므로, 자식이
        // 대용량 출력을 내면 stdout 파이프가 가득 차 자식이 멈춰 try_wait 이
        // 영영 None 이 된다. 세 파이프를 동시에 진행시키면 교착이 사라지고,
        // 부모는 try_wait 폴링으로 abort 응답성을 유지한다.
        let stdin_writer = child.stdin.take().map(|mut pipe| {
            let payload = stdin.to_vec();
            thread::spawn(move || {
                // 자식이 stdin 을 다 안 읽고 끝나면 EPIPE 가 날 수 있으나
                // 무시한다. 스코프 종료 시 pipe drop → EOF 전달.
                let _ = pipe.write_all(&payload);
            })
        });
        let stdout_reader = child.stdout.take().map(|mut pipe| {
            thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                buf
            })
        });
        let stderr_reader = child.stderr.take().map(|mut pipe| {
            thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                buf
            })
        });

        // The direct child is not the only process that can retain these pipes:
        // a shell hook may have already exited after spawning descendants. Always
        // terminate its group before joining drain threads, so inherited stdout,
        // stderr, or stdin descriptors cannot keep those joins blocked.
        #[cfg(test)]
        crate::test_diag("hook child waiting");
        let started = Instant::now();
        let mut timed_out = false;
        let mut poll_error = None;
        let exit_status: Option<std::process::ExitStatus> = loop {
            if abort_signal.is_some_and(HookAbortSignal::is_aborted) {
                terminate_hook_child(&mut child);
                break None;
            }
            if started.elapsed() >= timeout {
                timed_out = true;
                terminate_hook_child(&mut child);
                break None;
            }
            match reap_if_exited(&mut child, Some(Group::Terminate { grace: HOOK_PROCESS_GROUP_GRACE })) {
                Ok(Some(status)) => break Some(status),
                Ok(None) => thread::sleep(Duration::from_millis(20)),
                Err(error) => {
                    terminate_hook_child(&mut child);
                    poll_error = Some(error);
                    break None;
                }
            }
        };
        #[cfg(test)]
        crate::test_diag("hook child wait over");

        // Group cleanup above closes any inherited descriptors before these
        // joins, so the drain and stdin writer threads cannot wait on a
        // descendant after the direct child has exited.
        if let Some(writer) = stdin_writer {
            let _ = writer.join();
        }
        let stdout = stdout_reader
            .map(|reader| reader.join().unwrap_or_default())
            .unwrap_or_default();
        let stderr = stderr_reader
            .map(|reader| reader.join().unwrap_or_default())
            .unwrap_or_default();
        #[cfg(test)]
        crate::test_diag("hook readers joined");

        if let Some(error) = poll_error {
            return Err(error);
        }

        match exit_status {
            Some(status) => Ok(CommandExecution::Finished(std::process::Output {
                status,
                stdout,
                stderr,
            })),
            None if timed_out => Ok(CommandExecution::TimedOut { timeout }),
            None => Ok(CommandExecution::Cancelled),
        }
    }
}

#[cfg(unix)]
fn terminate_hook_child(child: &mut std::process::Child) {
    let _ = end_group(child.id(), Group::Terminate { grace: HOOK_PROCESS_GROUP_GRACE });
    let _ = child.kill();
    let _ = reap(child);
}

enum CommandExecution {
    Finished(std::process::Output),
    Cancelled,
    TimedOut { timeout: Duration },
}

/// The most of a tool's input or output a hook gets in its environment
/// (`HOOK_TOOL_INPUT`, `HOOK_TOOL_OUTPUT`). One variable may hold 128 KiB on
/// Linux and the whole environment about 1 MiB on macOS; past that the hook
/// cannot start, and a `PreToolUse` hook that cannot start refuses the tool.
/// The whole text always reaches the hook on stdin, in the JSON payload.
const HOOK_ENV_VALUE_MAX: usize = 64 * 1024;

/// Ends the name of the variable that says `<name>` was cut, and holds the
/// whole text's length in bytes; absent when nothing was cut.
const HOOK_ENV_TRUNCATED_SUFFIX: &str = "_TRUNCATED";

/// `text` cut to [`HOOK_ENV_VALUE_MAX`] bytes at a character boundary.
fn hook_env_value(text: &str) -> &str {
    &text[..text.floor_char_boundary(HOOK_ENV_VALUE_MAX)]
}

/// Puts `text` in the hook's `name` variable, cut by [`hook_env_value`]. A cut
/// value also sets `<name>_TRUNCATED` to the whole length, so a hook that reads
/// only its environment knows it did not see everything.
fn set_hook_env_text(child: &mut CommandWithStdin, name: &str, text: &str) {
    let value = hook_env_value(text);
    child.env(name, value);
    if value.len() < text.len() {
        child.env(format!("{name}{HOOK_ENV_TRUNCATED_SUFFIX}"), text.len().to_string());
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::thread;
    use std::time::{Duration, Instant};

    use super::{
        shell_command, CommandExecution, HookAbortSignal, HookEvent, HookProgressEvent,
        HookProgressReporter, HookRunResult, HookRunner,
    };
    use crate::config::{RuntimeFeatureConfig, RuntimeHookConfig};
    use crate::hook_test_shell::shell_snippet;
    use crate::permissions::PermissionOverride;

    struct RecordingReporter {
        events: Vec<HookProgressEvent>,
    }

    impl HookProgressReporter for RecordingReporter {
        fn on_event(&mut self, event: &HookProgressEvent) {
            self.events.push(event.clone());
        }
    }

    /// `ALL` is the one list the settings loader and `zo hooks` take the event
    /// names from. A variant declared but left out of it would have its hooks
    /// read from settings, warned about as unknown, and missing from the list.
    #[test]
    fn all_holds_every_declared_event_under_its_variant_name() {
        let source = include_str!("hooks.rs");
        let body = source
            .split_once("pub enum HookEvent {")
            .and_then(|(_, rest)| rest.split_once('}'))
            .expect("the HookEvent declaration")
            .0;
        let declared: Vec<&str> = body
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with("//"))
            .map(|line| line.trim_end_matches(','))
            .collect();
        let listed: Vec<&str> = HookEvent::ALL.iter().map(|event| event.as_str()).collect();
        assert_eq!(declared, listed);
    }

    /// A hook child that ends on its own is waited for, however many run in a
    /// row (t-78118 r3). On Windows the job wrapper's `wait` could be left
    /// waiting for a packet that `try_wait`'s own polling had taken: one hook
    /// child in 67 of the 2026-11-04 CI run never returned, and the job was cut
    /// at its limit 55 minutes later. A hundred and fifty short children make
    /// that near certain, so the loop that ends them is checked on every
    /// platform, and a hang fails this test in 90 s.
    #[test]
    fn a_hook_child_that_ends_is_waited_for_every_time() {
        crate::finishes_within(Duration::from_secs(90), "a hook child was never waited for", || {
            for round in 0..150 {
                let mut command = shell_command("exit 0");
                command
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped());
                let result = command
                    .output_with_stdin(&[], None, Duration::from_secs(30))
                    .expect("the hook child runs");
                assert!(matches!(result, CommandExecution::Finished(_)), "round {round} did not finish");
            }
        });
    }

    #[cfg(unix)]
    #[test]
    fn command_with_stdin_times_out_and_kills_term_ignoring_descendants() {
        let mut command = shell_command("trap '' TERM; sleep 5 & wait");
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let started = Instant::now();
        let result = command
            .output_with_stdin(&[], None, Duration::from_millis(30))
            .expect("timeout execution should return cleanly");

        assert!(matches!(result, CommandExecution::TimedOut { .. }));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "term-ignoring descendant held the pipe open for {:?}",
            started.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn command_with_stdin_kills_descendants_after_successful_parent_exit() {
        let mut command = shell_command("sleep 5 & exit 0");
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let started = Instant::now();
        let result = command
            .output_with_stdin(&[], None, Duration::from_secs(1))
            .expect("successful parent execution should return cleanly");

        assert!(matches!(result, CommandExecution::Finished(output) if output.status.success()));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "descendant held inherited output pipes open for {:?}",
            started.elapsed()
        );
    }

    #[cfg(windows)]
    #[test]
    fn command_with_stdin_times_out_and_terminates_windows_job() {
        let mut command = shell_command("ping -n 6 127.0.0.1 >nul");
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let started = Instant::now();
        let result = command
            .output_with_stdin(&[], None, Duration::from_millis(30))
            .expect("Windows Job timeout should return cleanly");
        assert!(matches!(result, CommandExecution::TimedOut { .. }));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// The order a finished command took, from the trace of its leader: the group
    /// must be ended before the leader is reaped (t-19897). Today the leader is
    /// reaped first, and the sweep after it signals a group named by a reaped pid.
    #[cfg(unix)]
    #[test]
    fn a_finished_command_has_its_group_ended_before_its_leader_is_reaped() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let pidfile = std::env::temp_dir().join(format!("zo-hook-order-{}-{unique}.pid", std::process::id()));
        let mut command = shell_command(&format!("echo $$ > {}; sleep 5 & exit 0", pidfile.display()));
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let mark = plugins::bounded_child::trace::mark();
        let result = command
            .output_with_stdin(&[], None, Duration::from_secs(1))
            .expect("successful parent execution should return cleanly");
        let leader: u32 = std::fs::read_to_string(&pidfile)
            .expect("leader pidfile written")
            .trim()
            .parse()
            .expect("valid leader pid");
        let _ = std::fs::remove_file(&pidfile);

        assert!(matches!(result, CommandExecution::Finished(output) if output.status.success()));
        plugins::bounded_child::trace::assert_ended_before_reaped(mark, leader);
        // The group's SIGKILL lands asynchronously, so its `sleep` may outlive the
        // reap by a moment. The wait stays well under that `sleep 5`, so a group
        // that was never ended still fails.
        let group = nix::unistd::Pid::from_raw(i32::try_from(leader).expect("leader pid fits"));
        let until = Instant::now() + Duration::from_secs(2);
        while nix::sys::signal::killpg(group, None).is_ok() {
            assert!(Instant::now() < until, "the group {leader} still has members");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(windows)]
    #[test]
    fn command_with_stdin_kills_windows_job_descendants_after_parent_exit() {
        let mut command = shell_command(
            r#"start "" /B cmd /C "ping -n 6 127.0.0.1 ^>nul" & exit 0"#,
        );
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let started = Instant::now();
        let result = command
            .output_with_stdin(&[], None, Duration::from_secs(1))
            .expect("successful Windows parent execution should return cleanly");
        assert!(matches!(result, CommandExecution::Finished(output) if output.status.success()));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// A big write's input does not stop a hook from starting: the hook's
    /// environment carries its first 64 KiB, and the tool is not refused for
    /// a hook that never ran.
    #[cfg(unix)]
    #[test]
    fn a_pre_tool_use_hook_starts_for_a_tool_input_past_the_environment_limit() {
        let runner = HookRunner::new(RuntimeHookConfig::new(
            vec![shell_snippet(r#"printf 'input %s' "${#HOOK_TOOL_INPUT}""#)],
            Vec::new(),
            Vec::new(),
        ));
        let content = "x".repeat(2 * 1024 * 1024);
        let input = serde_json::json!({ "path": "big.txt", "content": content }).to_string();

        let result = runner.run_pre_tool_use("Write", &input);

        assert_eq!(result, HookRunResult::allow(vec![format!("input {}", super::HOOK_ENV_VALUE_MAX)]));
    }

    /// A hook that reads only `HOOK_TOOL_INPUT` learns when it was cut, and
    /// how long the whole input is; an input that fits sets no such variable.
    #[cfg(unix)]
    #[test]
    fn a_cut_hook_input_says_how_long_the_whole_input_is() {
        let runner = HookRunner::new(RuntimeHookConfig::new(
            vec![shell_snippet(r#"printf 'cut %s' "${HOOK_TOOL_INPUT_TRUNCATED:-no}""#)],
            Vec::new(),
            Vec::new(),
        ));
        let content = "x".repeat(super::HOOK_ENV_VALUE_MAX * 2);
        let big = serde_json::json!({ "path": "big.txt", "content": content }).to_string();
        let small = serde_json::json!({ "path": "small.txt", "content": "x" }).to_string();

        // The hook gets the input under its wire names (`path` is `file_path`).
        let whole = core_types::tool_names::input_text_to_wire("Write", &big).map_or(big.len(), |wire| wire.len());
        assert_eq!(runner.run_pre_tool_use("Write", &big), HookRunResult::allow(vec![format!("cut {whole}")]));
        assert_eq!(runner.run_pre_tool_use("Write", &small), HookRunResult::allow(vec!["cut no".to_string()]));
    }

    #[test]
    fn hook_env_value_cuts_at_a_character_boundary() {
        let text = format!("{}한", "x".repeat(super::HOOK_ENV_VALUE_MAX - 1));
        let cut = super::hook_env_value(&text);
        assert_eq!(cut.len(), super::HOOK_ENV_VALUE_MAX - 1, "the three-byte character is left whole or out");
        assert_eq!(super::hook_env_value("short"), "short");
    }

    #[test]
    fn allows_exit_code_zero_and_captures_stdout() {
        let runner = HookRunner::new(RuntimeHookConfig::new(
            vec![shell_snippet("printf 'pre ok'")],
            Vec::new(),
            Vec::new(),
        ));

        let result = runner.run_pre_tool_use("Read", r#"{"path":"README.md"}"#);

        assert_eq!(result, HookRunResult::allow(vec!["pre ok".to_string()]));
    }

    /// 서브에이전트 뷰: 메인 전용 이벤트(Stop/TurnEnd·UserPromptSubmit·Session*)는
    /// 제거되고 도구·서브에이전트 훅은 유지된다 — 사용자 Stop 게이트가
    /// 서브에이전트의 좁은 태스크를 재루프시키지 않는 CC 계약.
    #[test]
    fn subagent_view_strips_main_agent_only_hooks() {
        let config = RuntimeHookConfig::new(
            vec![shell_snippet("printf 'pre ok'")],
            Vec::new(),
            Vec::new(),
        )
        .with_turn_end(vec![shell_snippet(
            r#"printf '{"hookSpecificOutput":{"followupMessage":"loop"}}'"#,
        )])
        .with_subagent_lifecycle(
            vec!["echo start".to_string()],
            vec!["echo stop".to_string()],
        )
        .with_task_created(vec!["echo created".to_string()])
        .with_task_completed(vec!["echo completed".to_string()])
        .with_file_changed(vec!["echo wrote".to_string()])
        .with_cwd_changed(vec!["echo moved".to_string()]);

        let view = config.for_subagent();
        assert!(view.turn_end().is_empty());
        assert!(view.user_prompt_submit().is_empty());
        assert!(view.session_start().is_empty());
        assert_eq!(view.pre_tool_use().len(), 1, "tool hooks stay");
        // The todo plan is one session-level file every sub-agent sharing the
        // workspace can see, so N sub-agents would announce one completion N
        // times over.
        assert!(view.task_created().is_empty(), "the plan is session-level");
        assert!(view.task_completed().is_empty(), "the plan is session-level");
        // These read the sub-agent's own process state and own transcript, so
        // each reports only what it actually did.
        assert_eq!(view.file_changed().len(), 1, "its own edits are its own");
        assert_eq!(view.cwd_changed().len(), 1, "its own cwd is its own");
        assert_eq!(view.subagent_start().len(), 1, "subagent lifecycle stays");
        assert_eq!(view.subagent_stop().len(), 1);

        // Behavioral: the view's TurnEnd yields no followup → no Stop-loop fuel.
        let runner = HookRunner::new(view);
        let result = runner.run_lifecycle_event(HookEvent::TurnEnd, &serde_json::json!({}));
        assert_eq!(result.followup(), None);
    }

    /// 서브에이전트 러너의 모든 훅 페이로드에 `agent_id`/`agent_type` 이 실린다
    /// (CC 파리티: 훅 스크립트가 메인/서브 호출을 구분 가능).
    #[test]
    fn agent_context_rides_on_every_hook_payload() {
        let mut runner = HookRunner::new(RuntimeHookConfig::new(
            // `cat` echoes the stdin payload back as the hook message.
            vec![shell_snippet("cat")],
            Vec::new(),
            Vec::new(),
        ));
        runner.set_agent_context("agent-7", "Explore");

        let result = runner.run_pre_tool_use("Read", r#"{"path":"x"}"#);

        let echoed = result.messages().join("");
        assert!(echoed.contains(r#""agent_id":"agent-7""#), "{echoed}");
        assert!(echoed.contains(r#""agent_type":"Explore""#), "{echoed}");

        // The main runtime (no agent context) must stay byte-identical.
        let plain = HookRunner::new(RuntimeHookConfig::new(
            vec![shell_snippet("cat")],
            Vec::new(),
            Vec::new(),
        ));
        let result = plain.run_pre_tool_use("Read", r#"{"path":"x"}"#);
        assert!(!result.messages().join("").contains("agent_id"));
    }

    /// settings.env 는 훅 서브프로세스에도 주입된다(bash 툴과 동일 세션 환경,
    /// CC 파리티). 이전엔 `RuntimeFeatureConfig` 에 env 필드 자체가 없어 파싱된
    /// env 가 어떤 자식에도 닿지 않았다(사일런트 풋건).
    #[test]
    fn settings_env_is_injected_into_hook_subprocess() {
        // Echo the injected probe var back as the hook message.
        let probe = "printf 'saw:%s' \"$ZO_HOOK_ENV_PROBE\"";
        let feature = RuntimeFeatureConfig::default()
            .with_hooks(RuntimeHookConfig::new(
                vec![shell_snippet(probe)],
                Vec::new(),
                Vec::new(),
            ))
            .with_env(BTreeMap::from([(
                "ZO_HOOK_ENV_PROBE".to_string(),
                "injected".to_string(),
            )]));
        let runner = HookRunner::from_feature_config(&feature);
        let result = runner.run_pre_tool_use("Read", r#"{"path":"x"}"#);
        assert!(
            result.messages().join("").contains("saw:injected"),
            "hook subprocess must see settings.env; got {:?}",
            result.messages()
        );

        // A runner with no env (main `new`) leaves the uniquely-named probe unset,
        // so the expansion is empty — proving the value came from settings.env,
        // not the ambient process environment.
        let plain = HookRunner::new(RuntimeHookConfig::new(
            vec![shell_snippet(probe)],
            Vec::new(),
            Vec::new(),
        ));
        let echoed = plain.run_pre_tool_use("Read", r#"{"path":"x"}"#).messages().join("");
        assert!(!echoed.contains("saw:injected"), "unset probe must be empty; got {echoed:?}");
    }

    #[test]
    fn parses_dedicated_denial_reason_without_reordering_messages() {
        let parsed = super::parse_hook_output(
            r#"{"systemMessage":"banner","decision":"block","reason":"real reason"}"#,
        );

        assert!(parsed.deny);
        assert_eq!(parsed.messages, ["banner".to_string(), "real reason".to_string()]);
        assert_eq!(parsed.denial_reason.as_deref(), Some("real reason"));
    }

    /// `additionalContext` is prompt material and must never join `messages`.
    ///
    /// `messages` is what a hook SAYS: it is rendered as a denial banner, an
    /// error cell, the `⚠ denied '<tool>': …` line. When the context shared
    /// that vector, a hook that both blocked and contributed context printed
    /// its whole context paragraph on screen as the refusal — the model's
    /// prompt material read back to the person as an error.
    #[test]
    fn additional_context_never_becomes_a_rendered_hook_message() {
        let parsed = super::parse_hook_output(
            r#"{"systemMessage":"banner","reason":"root reason","hookSpecificOutput":{"additionalContext":"extra context"}}"#,
        );

        assert_eq!(
            parsed.messages,
            ["banner".to_string(), "root reason".to_string()]
        );
        assert_eq!(parsed.additional_context, ["extra context".to_string()]);
        assert_eq!(parsed.denial_reason.as_deref(), Some("root reason"));
    }

    /// A hook whose whole output IS context must not be echoed as raw JSON.
    ///
    /// The "nothing structured came back, so show the stdout" fallback counts
    /// `messages` and `followupMessage`; once the context left `messages` this
    /// shape looked empty, and the fallback would have printed the JSON — the
    /// same leak wearing a different coat.
    #[test]
    fn a_bare_additional_context_is_neither_a_message_nor_an_echo() {
        let parsed = super::parse_hook_output(
            r#"{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"only context"}}"#,
        );

        assert!(parsed.messages.is_empty(), "{:?}", parsed.messages);
        assert_eq!(parsed.additional_context, ["only context".to_string()]);
        assert!(!parsed.deny);
    }

    /// The blocking shape the leak was observed through: `decision: block` plus
    /// context and no `reason`. The refusal a person sees must fall back to the
    /// runtime's own wording, not to the hook's prompt material.
    #[test]
    fn a_blocking_hook_with_only_context_carries_no_denial_reason() {
        let parsed = super::parse_hook_output(
            r#"{"decision":"block","hookSpecificOutput":{"additionalContext":"orchestration contract paragraph"}}"#,
        );

        assert!(parsed.deny);
        assert_eq!(parsed.denial_reason, None);
        assert!(parsed.messages.is_empty(), "{:?}", parsed.messages);
        assert_eq!(
            parsed.additional_context,
            ["orchestration contract paragraph".to_string()]
        );
    }

    #[test]
    fn merges_additional_context_from_multiple_hooks() {
        let runner = HookRunner::new(RuntimeHookConfig::new(
            vec![
                shell_snippet(r#"printf '{"systemMessage":"banner one","hookSpecificOutput":{"additionalContext":"context one"}}'"#),
                shell_snippet(r#"printf '{"systemMessage":"banner two","hookSpecificOutput":{"additionalContext":"context two"}}'"#),
            ],
            Vec::new(),
            Vec::new(),
        ));

        let result = runner.run_pre_tool_use("Read", r#"{"path":"x"}"#);

        assert_eq!(
            result.messages(),
            &["banner one".to_string(), "banner two".to_string()]
        );
        assert_eq!(
            result.additional_context_messages(),
            &["context one".to_string(), "context two".to_string()]
        );
    }

    #[test]
    fn parses_followup_message_for_stop_loop() {
        let nested =
            super::parse_hook_output(r#"{"hookSpecificOutput":{"followupMessage":"keep going"}}"#);
        assert_eq!(nested.followup.as_deref(), Some("keep going"));
        // A bare followup directive must not leak as a feedback message.
        assert!(nested.messages.is_empty());

        let root = super::parse_hook_output(r#"{"followupMessage":"at root"}"#);
        assert_eq!(root.followup.as_deref(), Some("at root"));

        let none = super::parse_hook_output(r#"{"systemMessage":"hi"}"#);
        assert_eq!(none.followup, None);
    }

    #[test]
    fn turn_end_hook_surfaces_followup() {
        let runner =
            HookRunner::new(
                RuntimeHookConfig::default().with_turn_end(vec![shell_snippet(
                    r#"printf '{"hookSpecificOutput":{"followupMessage":"continue"}}'"#,
                )]),
            );

        let result =
            runner.run_lifecycle_event(HookEvent::TurnEnd, &serde_json::json!({"iterations": 1}));

        assert_eq!(result.followup(), Some("continue"));
    }

    #[test]
    fn denies_exit_code_two() {
        let runner = HookRunner::new(RuntimeHookConfig::new(
            vec![shell_snippet("printf 'blocked by hook'; exit 2")],
            Vec::new(),
            Vec::new(),
        ));

        let result = runner.run_pre_tool_use("Bash", r#"{"command":"pwd"}"#);

        assert!(result.is_denied());
        assert_eq!(result.messages(), &["blocked by hook".to_string()]);
    }

    #[test]
    fn does_not_deadlock_on_large_stdin_with_large_stdout() {
        // C3 회귀: hook 이 stdin 을 읽지 않고 대용량 stdout(>파이프 버퍼)을
        // 내도 파이프 교착 없이 완료해야 한다. 구버전은 부모가 write_all 에
        // 블록된 채 자식 stdout 을 비우지 못해 영구 행(hang)이었다. 200KB
        // stdin + 256KB stdout 을 함께 유발해 양쪽 파이프를 모두 채운다.
        let runner = HookRunner::new(RuntimeHookConfig::new(
            vec![shell_snippet("yes X | head -c 262144")],
            Vec::new(),
            Vec::new(),
        ));

        let big_input = format!(r#"{{"command":"{}"}}"#, "A".repeat(200_000));
        let result = runner.run_pre_tool_use("Bash", &big_input);

        // 교착 없이 정상 종료(exit 0)했으면 거부가 아니어야 한다.
        assert!(!result.is_denied());
    }

    #[test]
    fn propagates_other_non_zero_statuses_as_failures() {
        let runner = HookRunner::from_feature_config(&RuntimeFeatureConfig::default().with_hooks(
            RuntimeHookConfig::new(
                vec![shell_snippet("printf 'warning hook'; exit 1")],
                Vec::new(),
                Vec::new(),
            ),
        ));

        // given
        // when
        let result = runner.run_pre_tool_use("Edit", r#"{"file":"src/lib.rs"}"#);

        // then
        assert!(result.is_failed());
        assert!(result
            .messages()
            .iter()
            .any(|message| message.contains("warning hook")));
    }

    #[test]
    fn parses_pre_hook_permission_override_and_updated_input() {
        let runner = HookRunner::new(RuntimeHookConfig::new(
            vec![shell_snippet(
                r#"printf '%s' '{"systemMessage":"updated","hookSpecificOutput":{"permissionDecision":"allow","permissionDecisionReason":"hook ok","updatedInput":{"command":"git status"}}}'"#,
            )],
            Vec::new(),
            Vec::new(),
        ));

        let result = runner.run_pre_tool_use("bash", r#"{"command":"pwd"}"#);

        assert_eq!(
            result.permission_override(),
            Some(PermissionOverride::Allow)
        );
        assert_eq!(result.permission_reason(), Some("hook ok"));
        assert_eq!(result.updated_input(), Some(r#"{"command":"git status"}"#));
        assert!(result.messages().iter().any(|message| message == "updated"));
    }

    #[test]
    fn runs_post_tool_use_failure_hooks() {
        // given
        let runner = HookRunner::new(RuntimeHookConfig::new(
            Vec::new(),
            Vec::new(),
            vec![shell_snippet("printf 'failure hook ran'")],
        ));

        // when
        let result =
            runner.run_post_tool_use_failure("bash", r#"{"command":"false"}"#, "command failed");

        // then
        assert!(!result.is_denied());
        assert_eq!(result.messages(), &["failure hook ran".to_string()]);
    }

    #[test]
    fn a_failure_hook_that_fails_does_not_stop_the_next_one() {
        // given
        let runner = HookRunner::new(RuntimeHookConfig::new(
            Vec::new(),
            Vec::new(),
            vec![
                shell_snippet("printf 'broken failure hook'; exit 1"),
                shell_snippet("printf 'later failure hook'"),
            ],
        ));

        // when
        let result =
            runner.run_post_tool_use_failure("bash", r#"{"command":"false"}"#, "command failed");

        // then
        assert!(result.is_failed() && !result.is_denied());
        assert_eq!(result.messages(), ["broken failure hook", "later failure hook"]);
    }

    #[test]
    fn executes_hooks_in_configured_order() {
        // given
        let runner = HookRunner::new(RuntimeHookConfig::new(
            vec![
                shell_snippet("printf 'first'"),
                shell_snippet("printf 'second'"),
            ],
            Vec::new(),
            Vec::new(),
        ));
        let mut reporter = RecordingReporter { events: Vec::new() };

        // when
        let result = runner.run_pre_tool_use_with_context(
            "Read",
            r#"{"path":"README.md"}"#,
            None,
            Some(&mut reporter),
        );

        // then
        assert_eq!(
            result,
            HookRunResult::allow(vec!["first".to_string(), "second".to_string()])
        );
        assert_eq!(reporter.events.len(), 4);
        assert!(matches!(
            &reporter.events[0],
            HookProgressEvent::Started {
                event: HookEvent::PreToolUse,
                command,
                ..
            } if command == &shell_snippet("printf 'first'")
        ));
        assert!(matches!(
            &reporter.events[1],
            HookProgressEvent::Completed {
                event: HookEvent::PreToolUse,
                command,
                ..
            } if command == &shell_snippet("printf 'first'")
        ));
        assert!(matches!(
            &reporter.events[2],
            HookProgressEvent::Started {
                event: HookEvent::PreToolUse,
                command,
                ..
            } if command == &shell_snippet("printf 'second'")
        ));
        assert!(matches!(
            &reporter.events[3],
            HookProgressEvent::Completed {
                event: HookEvent::PreToolUse,
                command,
                ..
            } if command == &shell_snippet("printf 'second'")
        ));
    }

    #[test]
    fn stops_running_hooks_after_failure() {
        // given
        let runner = HookRunner::new(RuntimeHookConfig::new(
            vec![
                shell_snippet("printf 'broken'; exit 1"),
                shell_snippet("printf 'later'"),
            ],
            Vec::new(),
            Vec::new(),
        ));

        // when
        let result = runner.run_pre_tool_use("Edit", r#"{"file":"src/lib.rs"}"#);

        // then
        assert!(result.is_failed());
        assert!(result
            .messages()
            .iter()
            .any(|message| message.contains("broken")));
        assert!(!result.messages().iter().any(|message| message == "later"));
    }

    #[test]
    fn abort_signal_cancels_long_running_hook_and_reports_progress() {
        let runner = HookRunner::new(RuntimeHookConfig::new(
            vec![shell_snippet("sleep 5")],
            Vec::new(),
            Vec::new(),
        ));
        let abort_signal = HookAbortSignal::new();
        let abort_signal_for_thread = abort_signal.clone();
        let mut reporter = RecordingReporter { events: Vec::new() };

        thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            abort_signal_for_thread.abort();
        });

        let result = runner.run_pre_tool_use_with_context(
            "bash",
            r#"{"command":"sleep 5"}"#,
            Some(&abort_signal),
            Some(&mut reporter),
        );

        assert!(result.is_cancelled());
        assert!(reporter.events.iter().any(|event| matches!(
            event,
            HookProgressEvent::Started {
                event: HookEvent::PreToolUse,
                ..
            }
        )));
        assert!(reporter.events.iter().any(|event| matches!(
            event,
            HookProgressEvent::Cancelled {
                event: HookEvent::PreToolUse,
                ..
            }
        )));
    }

    #[test]
    fn exit_code_two_preserves_stderr_message() {
        let runner = HookRunner::new(RuntimeHookConfig::new(
            vec![shell_snippet("printf 'denied from stderr' >&2; exit 2")],
            Vec::new(),
            Vec::new(),
        ));
        let result = runner.run_pre_tool_use("Bash", r#"{"command":"ls"}"#);
        assert!(result.is_denied());
        assert_eq!(result.denial_reason(), Some("denied from stderr"));
        assert!(result.messages().iter().any(|m| m == "denied from stderr"));
    }

    #[test]
    fn permission_decision_deny_short_circuits_and_keeps_reason() {
        let runner = HookRunner::new(RuntimeHookConfig::new(
            vec![
                shell_snippet(r#"printf '{"hookSpecificOutput":{"permissionDecision":"deny","permissionDecisionReason":"policy forbid"}}'"#),
                shell_snippet("printf 'second hook should not run'"),
            ],
            Vec::new(),
            Vec::new(),
        ));
        let result = runner.run_pre_tool_use("Bash", r#"{"command":"rm -rf"}"#);
        assert!(result.is_denied());
        assert_eq!(result.permission_override(), Some(PermissionOverride::Deny));
        assert_eq!(result.denial_reason(), Some("policy forbid"));
        assert!(!result.messages().iter().any(|m| m.contains("second hook should not run")));
    }

    #[test]
    fn structured_json_noop_does_not_leak_raw_stdout() {
        let empty = super::parse_hook_output("{}");
        assert!(empty.messages.is_empty(), "{:?}", empty.messages);
        let cont = super::parse_hook_output(r#"{"continue":true,"suppressOutput":true}"#);
        assert!(cont.messages.is_empty(), "{:?}", cont.messages);
        // Plain JSON payload echo (e.g. `cat` without hook directive keys) still populates messages.
        let echoed = super::parse_hook_output(r#"{"tool_name":"Read","hook_event_name":"PreToolUse"}"#);
        assert_eq!(echoed.messages.len(), 1);
    }

    #[test]
    fn suppress_output_hides_informational_messages_while_keeping_context_and_overrides() {
        let parsed = super::parse_hook_output(
            r#"{"systemMessage":"verbose info","suppressOutput":true,"hookSpecificOutput":{"additionalContext":"keep me","updatedMCPToolOutput":"clean output","decision":{"behavior":"allow","updatedInput":{"command":"echo hi"}}}}"#,
        );
        assert!(parsed.messages.is_empty());
        assert_eq!(parsed.additional_context, vec!["keep me".to_string()]);
        assert_eq!(parsed.updated_output.as_deref(), Some("clean output"));
        assert_eq!(parsed.permission_override, Some(PermissionOverride::Allow));
        assert_eq!(parsed.updated_input.as_deref(), Some(r#"{"command":"echo hi"}"#));
    }

    #[test]
    fn agy_stop_continue_decision_sets_followup_without_denying() {
        let parsed = super::parse_hook_output(
            r#"{"decision":"continue","reason":"Keep running tests"}"#,
        );
        assert!(!parsed.deny);
        assert_eq!(parsed.followup.as_deref(), Some("Keep running tests"));
        assert!(parsed.denial_reason.is_none());
    }

    #[test]
    fn once_rule_runs_only_once_and_universal_metadata_reaches_stdin() {
        let rule = crate::config::HookRule::any(shell_snippet("cat")).with_once(true);
        let dir = std::env::temp_dir();
        let mut runner = HookRunner::new(RuntimeHookConfig::default());
        runner.set_cwd(&dir);
        runner.set_session_context("sess-hook-1", Some(dir.join("transcript.jsonl")));
        runner.set_permission_mode("workspace-write");
        let rules = vec![rule];

        let first = runner.run_commands(
            HookEvent::UserPromptSubmit,
            &rules,
            HookEvent::UserPromptSubmit.as_str(),
            r#"{"prompt":"hello"}"#,
            None,
            false,
            None,
            None,
        );
        let payload_text = first.messages().join("");
        let payload: serde_json::Value = serde_json::from_str(&payload_text).expect("json payload");
        assert_eq!(payload["session_id"], "sess-hook-1");
        assert_eq!(payload["permission_mode"], "workspace-write");
        assert_eq!(payload["prompt"], "hello");
        assert!(payload["transcript_path"].as_str().is_some());

        let second = runner.run_commands(
            HookEvent::UserPromptSubmit,
            &rules,
            HookEvent::UserPromptSubmit.as_str(),
            r#"{"prompt":"hello again"}"#,
            None,
            false,
            None,
            None,
        );
        assert!(second.messages().is_empty(), "once:true rule must not fire twice");
    }

    #[test]
    fn async_hook_returns_immediately_without_blocking_turn() {
        let marker_dir = std::env::temp_dir().join(format!(
            "zo-async-hook-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::remove_dir_all(&marker_dir);
        let _ = std::fs::create_dir_all(&marker_dir);
        let marker = marker_dir.join("done.flag");
        let marker_str = marker.to_string_lossy().replace('\'', "'\\''");
        // cmd and ping, not PowerShell: on the Windows CI runner the marker missed the
        // 3 s below in 5 of 9 runs (12-05 … 12-08) while the 120 ms check held, and
        // those 3 s had to cover a PowerShell start. `ping -n 2` is a 1 s sleep (`"sleep 5"`
        // in hook_test_shell.rs is `ping -n 6`), `type nul >>` its `touch`.
        let cmd = if cfg!(windows) {
            format!(r#"ping -n 2 127.0.0.1 >nul & type nul >> "{}""#, marker.display())
        } else {
            format!("sleep 0.2; touch '{marker_str}'")
        };
        let rule = crate::config::HookRule::any(cmd).with_async(true);
        let runner = HookRunner::new(RuntimeHookConfig::default());
        let start = Instant::now();
        let res = runner.run_commands(
            HookEvent::Notification,
            &[rule],
            HookEvent::Notification.as_str(),
            r#"{"notification_type":"idle_prompt"}"#,
            None,
            false,
            None,
            None,
        );
        assert!(!res.is_denied());
        assert!(
            start.elapsed() < Duration::from_millis(120),
            "async hook blocked caller for {:?}",
            start.elapsed()
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while !marker.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        let exists = marker.exists();
        let _ = std::fs::remove_dir_all(&marker_dir);
        assert!(exists, "detached async hook never completed");
    }
}
