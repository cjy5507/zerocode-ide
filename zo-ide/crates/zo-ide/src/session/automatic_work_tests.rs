//! Host-level proof that registered graphs execute without asking a parent
//! model to decide whether to invoke a tool.
#![cfg(unix)]

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use mock_anthropic_service::MockAnthropicService;
use runtime::message_stream::{RenderBlock, SystemLevel};
use runtime::{HookAbortSignal, PermissionMode};
use serde_json::{json, Value};

use crate::automation::Invocation;
use crate::autonomy::driver::{self, Drive, LoopTurnEnd, TurnOutcome};
use crate::autonomy::loops::LoopTurn;
use crate::autonomy::runner::{BlockedReason, TurnReceipt};
use crate::autonomy::TurnWrites;
use crate::ide::render::{RenderOptions, Renderer};
use crate::ide::run_loop::write_last_message;
use super::plain_session::{OpenOptions, PlainSession, TeammateHarness};
use super::stream::{RenderSink, TurnAborted, TurnVerdict};
use super::turn_scaffold::TurnScaffold;

const CHECK: &str = "printf 'checked\\n' >> automatic-witness.txt";

struct World {
    _root: tempfile::TempDir,
    cwd: PathBuf,
    store: PathBuf,
    previous_cwd: PathBuf,
    previous_env: Vec<(OsString, Option<OsString>)>,
}

impl World {
    fn new(base_url: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let directory = |name: &str| {
            let path = root.path().join(name);
            fs::create_dir(&path).unwrap();
            fs::canonicalize(path).unwrap()
        };
        let cwd = directory("workspace");
        let home = directory("home");
        let state = directory("state");
        let store = directory("workflows");
        let sessions = directory("sessions");
        let values: Vec<(&str, OsString)> = vec![
            ("HOME", home.clone().into_os_string()),
            ("USERPROFILE", home.clone().into_os_string()),
            ("ZO_CONFIG_HOME", home.clone().into_os_string()),
            ("CLAUDE_CONFIG_DIR", home.join("claude").into_os_string()),
            ("CODEX_HOME", home.join("codex").into_os_string()),
            ("ZO_CODEX_HOME", home.join("codex").into_os_string()),
            ("ZO_STATE_DIR", state.clone().into_os_string()),
            ("ZO_AGENT_STORE", state.join("agents").into_os_string()),
            ("ZO_TODO_STORE", state.join("todos.json").into_os_string()),
            ("ZO_SESSION_ROOT", sessions.into_os_string()),
            ("ZO_WORKFLOW_STORE", store.clone().into_os_string()),
            (tools::ARTIFACT_STORE_ENV, state.join("artifacts").into_os_string()),
            ("ANTHROPIC_BASE_URL", base_url.into()),
            ("ANTHROPIC_API_KEY", "test-dummy-key".into()),
            ("ZO_DISABLE_KEYCHAIN", "1".into()),
            ("ZO_DISABLE_EXTERNAL_CREDENTIALS", "1".into()),
            ("ZO_DISABLE_MODEL_DISCOVERY", "1".into()),
            ("ZO_BASH_TIMEOUT_MS", "5000".into()),
        ];
        let mut keys: BTreeSet<OsString> = std::env::vars_os().map(|(key, _)| key)
            .filter(|key| {
                let key = key.to_string_lossy();
                key.starts_with("ZEROCODE_") || key.starts_with("ZO_EVENTS_")
                    || key.starts_with("ZO_SERVE_") || key.starts_with("ZO_MODEL_")
            }).collect();
        keys.extend(values.iter().map(|(key, _)| OsString::from(key)));
        keys.extend([
            "ZO_HOME", "ANTHROPIC_AUTH_TOKEN", "OPENAI_API_KEY", "XAI_API_KEY", "GOOGLE_API_KEY",
            "GEMINI_API_KEY", "ZO_CUSTOM_PROVIDERS", "ZO_AUTO_VERIFY",
            "ZO_SUBAGENT_MODE", "TMUX", "TMUX_PANE",
        ].into_iter().map(OsString::from));
        let previous_env = keys.iter().map(|key| (key.clone(), std::env::var_os(key))).collect();
        let world = Self { _root: root, cwd, store, previous_cwd:std::env::current_dir().unwrap(), previous_env };
        for key in keys { std::env::remove_var(key); }
        for (key, value) in values { std::env::set_var(key, value); }
        std::env::set_current_dir(&world.cwd).unwrap();
        api::managed_account::clear();
        api::invalidate_claude_code_keychain_cache();
        crate::runtime_support::forget_cached_claude_auth();
        world
    }

    fn open(&self, mode: PermissionMode) -> PlainSession {
        self.open_with_rules(mode, None)
    }

    /// [`Self::open`] with the rules a helper's own file carries into its pane.
    fn open_with_rules(
        &self, mode: PermissionMode, permission_rules: Option<runtime::RuntimePermissionRuleConfig>,
    ) -> PlainSession {
        PlainSession::open(OpenOptions {
            person_model_pin: Some("claude-sonnet-4-6".to_string()),
            cwd:self.cwd.clone(), model:"claude-sonnet-4-6".to_string(),
            permission_mode:mode, named_permission_mode:Some(mode), allowed_tools:None,
            disable_spawn_family:false, resume:None, mcp_config:None,
            effort:Some(crate::effort::Effort::Off), headless:true, exact_selection:true,
            teammate_harness:Some(TeammateHarness {
                system_prompt:vec!["A hermetic automatic-work test.".to_string()],
                inspection_shell:false, permission_rules,
            }),
            parent_registry:None, remote_mcp:None,
        }).expect("open a real session without contacting a provider")
    }

    fn witness(&self) -> String {
        fs::read_to_string(self.cwd.join("automatic-witness.txt")).unwrap_or_default()
    }
}

impl Drop for World {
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

#[derive(Default)]
struct NoPrompt(AtomicUsize);

impl runtime::permission::PermissionPrompter for NoPrompt {
    fn decide<'a>(&'a self, _: runtime::permission::PermissionRequest) -> std::pin::Pin<Box<
        dyn std::future::Future<Output = Result<runtime::permission::PermissionDecision, runtime::permission::PermissionError>> + Send + 'a
    >> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(runtime::permission::PermissionDecision::Deny) })
    }
}

fn executor() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap()
}

/// Opening a real session marks this process as a session host permanently.
/// Run the assertion body in its own test process so that marker, provider
/// caches, and startup workers cannot affect unrelated library tests.
///
/// The child starts in the package folder, where cargo starts the binary,
/// not in this process's current folder: a test running beside this one may
/// have moved that into a temporary folder it is about to delete, and the
/// child's [`World`] reads its current folder first thing.
fn isolated_process(name: &str) -> bool {
    const CHILD: &str = "ZO_AUTOMATIC_WORK_TEST";
    if std::env::var(CHILD).ok().as_deref() == Some(name) { return false; }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("session::automatic_work_tests::{name}"), "--nocapture", "--test-threads=1"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env(CHILD, name).output().expect("start isolated host integration test");
    assert!(output.status.success(), "isolated host test failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    true
}

fn graph() -> Value {
    json!({"spec":{
        "name":"automatic-check", "mode":"graph",
        "graph":{"entry":"check", "max_steps":3, "nodes":[
            {"kind":"check", "id":"check", "command":CHECK, "on_pass":"done", "on_fail":"failed"},
            {"kind":"end", "id":"done", "status":"completed"},
            {"kind":"end", "id":"failed", "status":"failed"}
        ]}
    }, "input":null})
}

fn registry(session: &PlainSession) -> runtime::team_cron_registry::CronRegistry {
    session.runtime.tool_executor().tool_registry().context().crons.clone()
}

fn register_due(session: &PlainSession) -> runtime::team_cron_registry::CronEntry {
    let minute = crate::autonomy::scheduler::now_unix_ms() / 60_000 * 60;
    registry(session).create_workflow_at("* * * * *", &graph(), None, minute).unwrap()
}

async fn execute_scheduled(session: &mut PlainSession, prompt: &str) -> Result<runtime::TurnSummary, String> {
    let (sender, mut receiver) = tokio::sync::mpsc::channel(32);
    let drain = tokio::spawn(async move { while receiver.recv().await.is_some() {} });
    let prompter = Arc::new(NoPrompt::default());
    let result = tokio::time::timeout(Duration::from_secs(10), session.run_turn(
        prompt, sender, prompter.clone(), HookAbortSignal::new(), Arc::new(AtomicBool::new(false)),
    )).await.expect("scheduled work must finish without a model turn");
    drain.await.unwrap();
    assert_eq!(prompter.0.load(Ordering::SeqCst), 0, "the unattended host must not ask");
    result
}

fn receipt(summary: &runtime::TurnSummary, blocked: Option<BlockedReason>) -> TurnReceipt {
    TurnReceipt {
        workspace_before: "test-snapshot".to_string(),
        workspace_after: "test-snapshot".to_string(),
        gate: None,
        output_tokens: u64::from(summary.turn_output_tokens),
        active_millis: 1,
        blocked,
        todo_completed_delta: 0,
        loop_schedule: None,
    }
}

#[test]
fn real_session_dispatches_registered_graph_without_a_parent_provider_request() {
    if isolated_process("real_session_dispatches_registered_graph_without_a_parent_provider_request") { return; }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());
    let mut session = world.open(PermissionMode::WorkspaceWrite);
    let entry = register_due(&session);
    let turn = session.dispatch_cron_turn().unwrap().expect("due graph becomes pending host work");
    let run_id = turn.workflow.as_ref().unwrap()["runId"].as_str().unwrap().to_string();
    let summary = executor.block_on(execute_scheduled(&mut session, &turn.prompt)).unwrap();
    assert_eq!(summary.iterations, 0, "no parent model iteration");
    assert_eq!(summary.turn_output_tokens, 0, "check-only graph spends no model tokens");
    assert!(summary.verification_issues.is_empty());
    assert_eq!(world.witness(), "checked\n");
    let checkpoint: Value = serde_json::from_str(&fs::read_to_string(world.store.join(format!("{run_id}.graph.json"))).unwrap()).unwrap();
    assert_eq!(checkpoint["session_id"], session.handle.id);
    assert_eq!(checkpoint["terminal"], "completed");
    assert_eq!(registry(&session).get(&entry.cron_id).unwrap().run_count, 1);
    assert_eq!(registry(&session).get(&entry.cron_id).unwrap().workflow_active_at, Some(turn.due_at_secs));
    assert!(registry(&session).due_at(turn.due_at_secs + 60).is_empty(),
        "a finished worker still owns the slot until its host records the receipt");
    let notice = session.record_cron_turn(&turn, &receipt(&summary, None)).unwrap();
    assert!(notice.contains("graph completed"), "{notice}");
    assert_eq!(registry(&session).get(&entry.cron_id).unwrap().workflow_active_at, None);
    // Ask at the same recorded instant so a wall-clock minute change cannot
    // turn the idempotency assertion into the next legitimate run.
    assert!(crate::autonomy::crons::dispatch_due(&registry(&session), turn.due_at_secs * 1000).is_none());
    let next = crate::autonomy::crons::dispatch_due(&registry(&session), (turn.due_at_secs + 60) * 1000).unwrap();
    assert_ne!(next.workflow.as_ref().unwrap()["runId"], run_id);
    assert_eq!(world.witness(), "checked\n", "dispatch alone does not run a graph");
    assert!(executor.block_on(provider.captured_requests()).is_empty());
}

#[test]
fn scheduled_graph_keeps_prompt_mode_ask_rules_without_calling_a_model() {
    if isolated_process("scheduled_graph_keeps_prompt_mode_ask_rules_without_calling_a_model") { return; }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());
    let mut session = world.open(PermissionMode::Prompt);
    session.runtime.add_permission_rules(&runtime::RuntimePermissionRuleConfig::new(
        Vec::new(), Vec::new(), vec!["Workflow".to_string()],
    ), &[]);
    let entry = register_due(&session);
    let turn = session.dispatch_cron_turn().unwrap().unwrap();
    let summary = executor.block_on(execute_scheduled(&mut session, &turn.prompt)).unwrap();
    assert!(!summary.verification_issues.is_empty(), "permission refusal is a known blocked receipt");
    let notice = session.record_cron_turn(&turn, &receipt(&summary, Some(BlockedReason::Permission))).unwrap();
    assert!(notice.contains("graph blocked"), "{notice}");
    let held = registry(&session).get(&entry.cron_id).unwrap();
    assert!(!held.enabled, "blocked graph schedule is quarantined");
    assert_eq!(held.workflow_active_at, Some(turn.due_at_secs));
    assert!(held.workflow_blocked_reason.is_some());
    assert!(world.witness().is_empty());
    assert!(executor.block_on(provider.captured_requests()).is_empty());
}

/// The mode the tools read — for the file boundary and for a helper's own
/// mode — follows a change between turns and the hold of an unattended turn.
/// They read a cell of their own, which kept the mode the session was opened
/// with: a session opened with full access and then put in plan mode started
/// its helpers with full access.
#[test]
fn a_permission_change_between_turns_reaches_the_tools() {
    if isolated_process("a_permission_change_between_turns_reaches_the_tools") { return; }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());
    let mut session = world.open(PermissionMode::DangerFullAccess);
    let tools_read = |session: &PlainSession| *session.permission_cell().lock().unwrap();
    assert_eq!(tools_read(&session), Some(PermissionMode::DangerFullAccess));

    session.set_permission_mode(PermissionMode::ReadOnly);
    assert_eq!(tools_read(&session), Some(PermissionMode::ReadOnly), "narrowed between turns");
    session.set_permission_mode(PermissionMode::WorkspaceWrite);
    assert_eq!(tools_read(&session), Some(PermissionMode::WorkspaceWrite), "widened between turns");

    let saved = session.begin_autonomous_turn(crate::autonomy::TurnWrites::ReadOnly(
        runtime::ReadOnlyHold::RunWithoutAllowWrites,
    ));
    assert_eq!(tools_read(&session), Some(PermissionMode::ReadOnly), "an unattended turn without --allow-writes");
    session.finish_autonomous_turn(saved);
    assert_eq!(tools_read(&session), Some(PermissionMode::WorkspaceWrite), "after it");
}

/// A helper in a pane reads the person's settings itself and is given the
/// rules of its own file. It keeps both, and under the next model as well.
#[test]
fn a_pane_helper_keeps_the_settings_rules_beside_its_own() {
    if isolated_process("a_pane_helper_keeps_the_settings_rules_beside_its_own") { return; }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());
    fs::write(crate::preferences::preferences_path(), json!({"permissions": {"deny": ["WebFetch"]}}).to_string()).unwrap();
    let mut session = world.open_with_rules(
        PermissionMode::DangerFullAccess,
        Some(runtime::RuntimePermissionRuleConfig::new(Vec::new(), vec!["WebSearch".to_string()], Vec::new())),
    );
    for model in ["claude-sonnet-4-6", "claude-opus-4-8"] {
        if session.model != model {
            session.set_model(model).expect("the next model");
        }
        let enforcer = session.runtime.host_permission_enforcer();
        for (tool, runs) in [("WebFetch", false), ("WebSearch", false), ("glob_search", true)] {
            assert_eq!(enforcer.is_allowed(tool, "{}"), runs, "{model}: {tool}");
        }
    }
}

/// A helper the person continues from the overview is handed what the session
/// hands on now: the registry follows the settings `/model` reads again.
#[test]
fn the_registry_hands_on_what_the_session_does_after_a_model_change_too() {
    if isolated_process("the_registry_hands_on_what_the_session_does_after_a_model_change_too") { return; }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());
    let turn_off = |tool: &str| {
        fs::create_dir_all(world.cwd.join(".zo")).unwrap();
        fs::write(world.cwd.join(".zo/tool-toggles.json"), json!({"disabled_tools": [tool]}).to_string()).unwrap();
    };
    turn_off("WebSearch");
    let mut session = world.open(PermissionMode::WorkspaceWrite);
    assert_eq!(session.registry().handed_on().disabled_tools, BTreeSet::from(["WebSearch".to_string()]));

    turn_off("WebFetch");
    session.set_model("claude-opus-4-8").expect("another model");
    assert_eq!(session.registry().handed_on().disabled_tools, BTreeSet::from(["WebFetch".to_string()]));
}

#[test]
fn unknown_scheduled_outcome_blocks_future_automation_after_reload() {
    if isolated_process("unknown_scheduled_outcome_blocks_future_automation_after_reload") { return; }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());
    let mut session = world.open(PermissionMode::WorkspaceWrite);
    let entry = register_due(&session);
    let turn = session.dispatch_cron_turn().unwrap().unwrap();
    let (sender, receiver) = tokio::sync::mpsc::channel::<RenderBlock>(1);
    drop(receiver);
    let result = executor.block_on(session.run_turn(
        &turn.prompt, sender, Arc::new(NoPrompt::default()), HookAbortSignal::new(), Arc::new(AtomicBool::new(false)),
    ));
    assert!(result.is_err());
    assert!(world.witness().is_empty());
    let cron_registry = registry(&session);
    let reopened = runtime::team_cron_registry::CronRegistry::with_persistence_path(
        cron_registry.persistence_path().map(std::path::Path::to_path_buf),
    );
    assert_eq!(reopened.get(&entry.cron_id).unwrap().workflow_active_at, Some(turn.due_at_secs),
        "without a completion receipt the shared slot remains active");
    assert!(reopened.due_at(turn.due_at_secs + 60).is_empty());
    let restored = crate::autonomy::Autonomy::load(&session.handle.path, None, true);
    assert!(restored.status().budget.blocked.as_deref().is_some_and(|reason| reason.contains("unknown")));
    register_due(&session);
    assert!(session.dispatch_cron_turn().unwrap_err().contains("unknown"));
    assert!(executor.block_on(provider.captured_requests()).is_empty());
}

/// `zo --resume <id> --loop-every 5m` on a conversation whose budget is spent
/// starts a loop as `/loop 5m` does: its first run goes out.
#[test]
fn a_loop_from_the_command_line_renews_the_unattended_budget() {
    if isolated_process("a_loop_from_the_command_line_renews_the_unattended_budget") { return; }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());
    let mut session = world.open(PermissionMode::ReadOnly);
    session.autonomy.record_usage(u64::MAX, 1).unwrap();
    assert!(session.autonomy.exhaustion().is_some());

    let every = crate::autonomy::scheduler::Trigger::Every { seconds: 300 };
    session.start_headless_loop(every, "look again".to_string(), Some(2), false).unwrap();
    assert!(session.dispatch_loop_turn().unwrap().is_some(), "the loop ended before its first run");
}

/// The screen folds a quiet iteration away with its notice, so the one a loop
/// ends or pauses with is not a quiet one.
#[test]
fn the_last_iteration_of_a_loop_is_not_a_quiet_one() {
    if isolated_process("the_last_iteration_of_a_loop_is_not_a_quiet_one") { return; }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());
    let mut session = world.open(PermissionMode::ReadOnly);
    for (max_runs, quiet) in [(2, true), (1, false)] {
        let now = crate::autonomy::scheduler::Trigger::Immediate;
        session.start_headless_loop(now, "look again".to_string(), Some(max_runs), false).unwrap();
        let turn = session.dispatch_loop_turn().unwrap().expect("a first run");
        let receipt = TurnReceipt {
            workspace_before: String::new(),
            workspace_after: String::new(),
            gate: None,
            output_tokens: 1,
            active_millis: 1,
            blocked: None,
            todo_completed_delta: 0,
            loop_schedule: Some(crate::autonomy::loops::LoopScheduleRequest {
                delay_secs: 600,
                noop: true,
                stop: false,
                reason: None,
            }),
        };
        let (notice, was_quiet) = session.record_loop_turn(&turn, receipt).unwrap();
        assert_eq!(was_quiet, quiet, "{notice}");
    }
}

/// The person's next message renews the budget unattended turns run on; a line
/// the window opened a turn with does not.
#[test]
fn the_persons_next_message_renews_the_unattended_budget() {
    if isolated_process("the_persons_next_message_renews_the_unattended_budget") { return; }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());
    let mut session = world.open(PermissionMode::ReadOnly);
    session.autonomy.record_usage(u64::MAX, 1).unwrap();
    assert!(session.autonomy.exhaustion().is_some());

    session.mark_notice_turn();
    executor.block_on(run_streaming_text_turn(&mut session)).unwrap();
    assert!(session.autonomy.exhaustion().is_some(), "the window's line renewed the budget");

    executor.block_on(run_streaming_text_turn(&mut session)).unwrap();
    assert_eq!(session.autonomy.exhaustion(), None);
}

/// A frontend whose turns reach no model: each ends as `ended` says, and
/// `asked` lists the turns the driver opened, each before the word on how the
/// person left it; a line that says something was not saved is `unsaved`.
struct TurnsWithoutAModel<'a> {
    session: &'a mut PlainSession,
    /// Whether the turn stopped at an approval, and whether it was cancelled.
    ended: (bool, bool),
    /// The `/goal` the person types while the first turn runs.
    goal: Option<&'static str>,
    /// A state file that cannot be saved from the first turn on, a folder
    /// stands in its place: until that turn is over, or (`true`) for good.
    blocked: Option<(PathBuf, bool)>,
    asked: Vec<String>,
}

impl driver::AutonomyFrontend for TurnsWithoutAModel<'_> {
    fn session(&mut self) -> Option<&mut PlainSession> {
        Some(&mut *self.session)
    }

    fn may_start(&self) -> bool {
        true
    }

    fn note(&mut self, level: SystemLevel, text: &str) {
        self.asked.extend(text.strip_prefix("autonomous → ").map(str::to_string));
        if level == SystemLevel::Error {
            assert!(text.contains("could not be saved"), "{text}");
            self.asked.push("unsaved".to_string());
        }
    }

    async fn run_turn(&mut self, _: &str, _: TurnWrites, check: bool) -> Option<TurnOutcome> {
        let said = self.asked.iter().rfind(|said| *said != "unsaved").expect("a turn is announced before it runs");
        assert_eq!(check, said.ends_with("gate") || said == "condition", "{said}");
        if let Some(goal) = self.goal.take() {
            assert!(self.session.goal_command(goal).unwrap().started);
        }
        if let Some((file, _)) = &self.blocked {
            fs::remove_file(file).unwrap();
            fs::create_dir(file).unwrap();
        }
        let (permission_blocked, cancelled) = self.ended;
        Some(TurnOutcome { permission_blocked, cancelled, ..TurnOutcome::default() })
    }

    async fn turn_recorded(&mut self, interrupted: bool) {
        self.asked.push(if interrupted { "stopped" } else { "go on" }.to_string());
        if let Some((file, false)) = self.blocked.take() {
            fs::remove_dir(file).unwrap();
        }
    }

    fn status_changed(&mut self) {}

    fn loop_turn_started(&mut self, _: &LoopTurn, _: bool) {}

    fn loop_turn_ended(&mut self, _: &LoopTurn, _: bool, _: LoopTurnEnd<'_>) {}
}

/// What the person typed during an autonomous turn goes before the next one:
/// the driver asks for it after every turn it put on record, and says whether
/// the person stopped that turn. One that stopped by itself at an approval is
/// cancelled too, and is not that.
#[test]
fn the_persons_words_go_before_the_next_autonomous_turn() {
    if isolated_process("the_persons_words_go_before_the_next_autonomous_turn") { return; }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());
    let mut session = world.open(PermissionMode::ReadOnly);
    for (ended, then) in [((false, false), "go on"), ((true, true), "go on"), ((false, true), "stopped")] {
        for work in ["goal", "loop", "cron"] {
            match work {
                "goal" => assert!(session.goal_command("ship it").unwrap().started),
                "loop" => drop(session.loop_command("2 look again").unwrap()),
                _ => {
                    let minute = crate::autonomy::scheduler::now_unix_ms() / 60_000 * 60;
                    registry(&session).create_at("* * * * *", "look", None, minute).unwrap();
                }
            }
            let mut front =
                TurnsWithoutAModel { session: &mut session, ended, goal: None, blocked: None, asked: Vec::new() };
            assert_eq!(executor.block_on(driver::drive(&mut front)), Drive::Idle);
            let asked = front.asked;
            assert!(
                !asked.is_empty() && asked.chunks(2).all(|pair| pair.get(1).is_some_and(|word| word == then)),
                "{work} {ended:?}: {asked:?}"
            );
        }
    }
}

/// A turn whose end could not be saved is over as well: what the person typed
/// during it goes before the next one. That one starts once its start can be
/// saved; while it cannot, the work stands paused, said once, and a resume
/// goes on where it stopped.
#[test]
fn work_whose_state_cannot_be_saved_goes_on_or_stands_paused_and_says_so() {
    if isolated_process("work_whose_state_cannot_be_saved_goes_on_or_stands_paused_and_says_so") { return; }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());
    let mut session = world.open(PermissionMode::ReadOnly);
    let drive = |session: &mut PlainSession, blocked: Option<(PathBuf, bool)>| {
        let mut front = TurnsWithoutAModel { session, ended: (false, false), goal: None, blocked, asked: Vec::new() };
        assert_eq!(executor.block_on(driver::drive(&mut front)), Drive::Idle);
        front.asked.iter().filter_map(|said| said.rsplit(" · ").next()).map(str::to_string).collect::<Vec<_>>()
    };
    let start = |session: &mut PlainSession, goal: bool, words: &str| {
        if goal { drop(session.goal_command(words).unwrap()) } else { drop(session.loop_command(words).unwrap()) }
    };
    for (goal, file, words, first, rest) in [
        (true, "goal.json", "ship it", "plan", vec!["action", "go on", "action", "go on"]),
        (false, "loops.json", "2 look again", "loop", vec!["loop", "go on"]),
    ] {
        let file = session.handle.path.with_extension(file);
        start(&mut session, goal, words);
        let once = drive(&mut session, Some((file.clone(), false)));
        assert_eq!(once[..3], [first, "unsaved", "go on"], "{file:?}");
        assert_eq!(once[3..], rest, "{file:?}: it goes on");

        start(&mut session, goal, words);
        assert_eq!(drive(&mut session, Some((file.clone(), true))), [first, "unsaved", "go on", "unsaved"], "{file:?}");
        assert_eq!(drive(&mut session, None), Vec::<String>::new(), "{file:?}: paused, it is not asked again");
        if !goal {
            use crate::autonomy::loops::HeadlessLoopState::Limit;
            assert_eq!(session.headless_loop_state("loop-2"), Some(Limit), "a `--loop-…` run ends");
        }
        fs::remove_dir(&file).unwrap();
        start(&mut session, goal, "resume");
        assert_eq!(drive(&mut session, None), rest, "{file:?}: a resume goes on");
    }
}

/// The driver looks at the goal first after every turn: one the person starts
/// while a loop's turn runs goes before the loop's next, and to its end.
#[test]
fn a_goal_started_during_a_loops_turn_goes_before_the_loops_next() {
    if isolated_process("a_goal_started_during_a_loops_turn_goes_before_the_loops_next") { return; }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());
    let mut session = world.open(PermissionMode::ReadOnly);
    session.loop_command("2 look again").unwrap();
    let mut front =
        TurnsWithoutAModel { session: &mut session, ended: (false, false), goal: Some("ship it"), blocked: None, asked: Vec::new() };
    assert_eq!(executor.block_on(driver::drive(&mut front)), Drive::Idle);
    let turns: Vec<&str> = front.asked.iter().step_by(2).filter_map(|turn| turn.rsplit(" · ").next()).collect();
    assert_eq!(turns, ["loop", "plan", "action", "action", "loop"], "{:?}", front.asked);
}

/// One turn of `messages` messages, recorded the way a turn is: the tools work
/// inside an open checkpoint, which is then bound to the turn's messages.
fn record_turn(session: &mut PlainSession, messages: u32, work: impl FnOnce(&tools::GlobalToolRegistry)) {
    use core_types::ContentBlock;
    use core_types::session::ConversationMessage;
    let rt = session.runtime.try_runtime_mut().unwrap();
    let from = u32::try_from(rt.session().messages.len()).unwrap();
    rt.session_mut().push_message(ConversationMessage::user_text("change the file")).unwrap();
    let registry = rt.tool_executor().tool_registry();
    registry.context().begin_workspace_checkpoint(1);
    work(registry);
    registry.context().bind_workspace_checkpoint_message(from, from + messages);
    registry.context().finish_workspace_checkpoint().unwrap();
    rt.session_mut().push_message(ConversationMessage::assistant(vec![ContentBlock::Text { text: "changed".into() }])).unwrap();
}

/// A session whose first turn, of `messages` messages, changed one file.
fn session_with_recorded_edit(world: &World, messages: u32) -> (PlainSession, PathBuf) {
    let mut session = world.open(PermissionMode::DangerFullAccess);
    let file = world.cwd.join("recovery.txt");
    fs::write(&file, "before").unwrap();
    record_turn(&mut session, messages, |registry| {
        registry.execute("edit_file", &json!({"path":file, "old_string":"before", "new_string":"after"})).unwrap();
    });
    session.persist().unwrap();
    (session, file)
}

#[test]
fn conversation_recovery_uses_live_revision_and_guarded_files() {
    use core_types::Session;
    use core_types::session::ConversationMessage;
    use zerocode_core::conversation_control::{Action, RestoreScope};
    let _lock = crate::test_env_lock();
    let world = World::new("http://127.0.0.1:1");
    let (mut session, file) = session_with_recorded_edit(&world, 2);
    let id = session.handle.id.clone();
    let preview = session.conversation_action(&id, &Action::Preview { message_index: 0 }).unwrap().response;
    assert_eq!(preview["files_available"], true);
    let revision = preview["revision"].as_str().unwrap().to_string();
    let fork = session.conversation_action(&id, &Action::Fork { message_index: 0, revision: revision.clone() }).unwrap();
    let child = Session::load_from_path(fork.fork.unwrap()).unwrap();
    assert_eq!(child.fork.unwrap().parent_session_id, id);
    assert_eq!(session.handle.id, id);
    assert_eq!(fs::read_to_string(&file).unwrap(), "after");
    let restore = Action::Restore { message_index: 0, revision: revision.clone(), scope: RestoreScope::Both };
    fs::write(&file, "person's edit").unwrap();
    assert!(session.conversation_action(&id, &restore).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "person's edit");
    assert_eq!(session.runtime.session().messages.len(), 2);
    fs::write(&file, "after").unwrap();
    session.permission_mode = PermissionMode::ReadOnly;
    assert!(session.conversation_action(&id, &restore).is_err());
    session.permission_mode = PermissionMode::DangerFullAccess;
    assert!(session.conversation_action("another-session", &restore).is_err());
    let restored = session.conversation_action(&id, &restore).unwrap();
    assert_eq!(restored.response["kind"], "restored");
    assert!(restored.replay);
    assert_eq!(fs::read_to_string(&file).unwrap(), "before");
    let persisted = Session::load_from_path(&session.handle.path).unwrap();
    assert!(!persisted.messages.iter().any(ConversationMessage::is_user_prompt));
    assert!(session.conversation_action(&id, &restore).is_err(), "the accepted revision cannot execute twice");
}

#[test]
fn conversation_recovery_keeps_the_unselected_scope_and_retires_old_anchors() {
    use core_types::session::ConversationMessage;
    use zerocode_core::conversation_control::{Action, RestoreScope};
    let _lock = crate::test_env_lock();
    for scope in [RestoreScope::Conversation, RestoreScope::Files] {
        let world = World::new("http://127.0.0.1:1");
        let (mut session, file) = session_with_recorded_edit(&world, 2);
        let id = session.handle.id.clone();
        let preview = session.conversation_action(&id, &Action::Preview { message_index: 0 }).unwrap().response;
        let action = Action::Restore { message_index: 0, revision: preview["revision"].as_str().unwrap().into(), scope };
        let result = session.conversation_action(&id, &action).unwrap();
        assert_eq!(result.response["kind"], "restored");
        assert_eq!(fs::read_to_string(file).unwrap(), if scope == RestoreScope::Files { "before" } else { "after" });
        let saved = core_types::Session::load_from_path(&session.handle.path).unwrap();
        assert_eq!(saved.messages.iter().any(ConversationMessage::is_user_prompt), scope == RestoreScope::Files);
        assert!(session.conversation_action(&id, &action).is_err(), "the old preview cannot be replayed");
        if scope == RestoreScope::Conversation {
            let rt = session.runtime.try_runtime_mut().unwrap();
            rt.session_mut().push_message(ConversationMessage::user_text("a new prompt at the reused index")).unwrap();
            assert!(rt.tool_executor().tool_registry().context().workspace_checkpoints().iter().all(|checkpoint| checkpoint.message_index.is_none()));
            let preview = session.conversation_action(&id, &Action::Preview { message_index: 0 }).unwrap().response;
            assert_eq!(preview["files_available"], false, "discarded history must not be mistaken for this new prompt's edits");
        }
    }
}

#[test]
fn conversation_recovery_offers_no_files_where_no_edit_was_recorded() {
    use zerocode_core::conversation_control::{Action, RestoreScope};
    let _lock = crate::test_env_lock();
    let world = World::new("http://127.0.0.1:1");
    let (mut session, file) = session_with_recorded_edit(&world, 2);
    let id = session.handle.id.clone();
    record_turn(&mut session, 2, |_| {});
    let preview = session.conversation_action(&id, &Action::Preview { message_index: 2 }).unwrap().response;
    assert_eq!(preview["conversation_available"], true);
    assert_eq!(preview["files_available"], false);
    assert_eq!(preview["file_problem"], "conversation-checkpoint-unmapped-no-edits");
    let revision = preview["revision"].as_str().unwrap().to_string();
    for scope in [RestoreScope::Files, RestoreScope::Both] {
        let restore = Action::Restore { message_index: 2, revision: revision.clone(), scope };
        assert!(session.conversation_action(&id, &restore).is_err(), "no file was put back, so nothing is \"restored\"");
    }
    assert_eq!(session.runtime.session().messages.len(), 4, "a refused restore keeps the conversation");
    assert_eq!(fs::read_to_string(file).unwrap(), "after");
}

#[test]
fn conversation_recovery_says_that_the_changes_of_a_shell_only_turn_stay() {
    use zerocode_core::conversation_control::Action;
    let _lock = crate::test_env_lock();
    let world = World::new("http://127.0.0.1:1");
    let (mut session, file) = session_with_recorded_edit(&world, 2);
    let id = session.handle.id.clone();
    let says_so = |session: &mut PlainSession, message_index| {
        session.conversation_action(&id, &Action::Preview { message_index }).unwrap().response["files"]["incomplete_range"] == true
    };
    assert!(!says_so(&mut session, 0));
    record_turn(&mut session, 2, |registry| registry.context().mark_workspace_checkpoint_incomplete());
    assert!(says_so(&mut session, 0), "the range runs past the shell's turn");
    record_turn(&mut session, 2, |registry| {
        registry.execute("edit_file", &json!({"path":file, "old_string":"after", "new_string":"later"})).unwrap();
    });
    assert!(says_so(&mut session, 2), "the range starts at the shell's turn, which has no checkpoint");
    assert!(!says_so(&mut session, 4), "the range starts after the shell's turn");
}

#[test]
fn conversation_resume_first_paint_is_a_recent_page() {
    use core_types::session::ConversationMessage;
    use super::plain_session::ReplayItem;
    let _lock = crate::test_env_lock();
    let world = World::new("http://127.0.0.1:1");
    let mut session = world.open(PermissionMode::DangerFullAccess);
    for index in 0..300 {
        session.runtime.try_runtime_mut().unwrap().session_mut()
            .push_message(ConversationMessage::user_text(format!("request {index}"))).unwrap();
    }
    // Nothing to cut at: the page comes as one part.
    let (pages, earlier) = session.recent_replay_pages(&[]);
    assert!(earlier);
    assert_eq!(pages.len(), 1);
    let page = &pages[0].0;
    assert_eq!(page.len(), 128);
    assert_eq!(page.first(), Some(&ReplayItem::User("request 172".into())));
    assert_eq!(page.last(), Some(&ReplayItem::User("request 299".into())));
    assert_eq!(session.runtime.session().messages.len(), 300, "paging never drops saved history");
}

#[test]
fn conversation_recovery_does_not_split_a_steered_file_checkpoint() {
    use core_types::session::ConversationMessage;
    use zerocode_core::conversation_control::{Action, RestoreScope};
    let _lock = crate::test_env_lock();
    let world = World::new("http://127.0.0.1:1");
    let (mut session, file) = session_with_recorded_edit(&world, 3);
    let id = session.handle.id.clone();
    session.runtime.try_runtime_mut().unwrap().session_mut()
        .push_message(ConversationMessage::user_text("a steer inside the same model turn")).unwrap();
    let preview = session.conversation_action(&id, &Action::Preview { message_index: 2 }).unwrap().response;
    assert_eq!(preview["conversation_available"], true);
    assert_eq!(preview["files_available"], false);
    let revision = preview["revision"].as_str().unwrap().to_string();
    assert!(session.conversation_action(&id, &Action::Restore { message_index: 2, revision: revision.clone(), scope: RestoreScope::Files }).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "after");
    let outcome = session.conversation_action(&id, &Action::Restore { message_index: 2, revision, scope: RestoreScope::Conversation }).unwrap();
    assert_eq!(outcome.response["kind"], "restored");
    assert_eq!(session.runtime.session().messages.len(), 2);
    assert_eq!(fs::read_to_string(file).unwrap(), "after");
    let retired = session.runtime.tool_executor().tool_registry().context().workspace_checkpoints();
    assert_eq!((retired[0].message_index, retired[0].message_end_index), (None, None));
}

#[test]
fn conversation_legacy_rewind_retires_the_same_message_anchors() {
    use core_types::session::ConversationMessage;
    use super::plain_session::RewindTurn;
    use zerocode_core::conversation_control::Action;
    let _lock = crate::test_env_lock();
    let world = World::new("http://127.0.0.1:1");
    let (mut session, file) = session_with_recorded_edit(&world, 2);
    assert!(matches!(session.rewind_last_turn().unwrap(), RewindTurn::Removed(2)));
    session.runtime.try_runtime_mut().unwrap().session_mut()
        .push_message(ConversationMessage::user_text("new request at the old index")).unwrap();
    let id = session.handle.id.clone();
    let preview = session.conversation_action(&id, &Action::Preview { message_index: 0 }).unwrap().response;
    assert_eq!(preview["files_available"], false);
    assert_eq!(fs::read_to_string(file).unwrap(), "after", "the legacy conversation rewind keeps files");
}

#[test]
fn preflight_blocked_turn_clears_notice_mark_before_next_user_input() {
    if isolated_process("preflight_blocked_turn_clears_notice_mark_before_next_user_input") { return; }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());
    let mut session = world.open(PermissionMode::ReadOnly);
    session.invocation.blocked = Some("prior invocation block".to_string());
    session.mark_notice_turn();
    assert!(session.notice_marked());
    let err = executor.block_on(execute_scheduled(&mut session, "window notice")).unwrap_err();
    assert_eq!(err, "prior invocation block");
    assert!(!session.notice_marked(), "preflight check_remaining block must clear notice mark");
    assert_eq!(session.invocation.blocked.as_deref(), Some("prior invocation block"));
    assert_eq!(session.invocation.failure.as_deref(), Some("prior invocation block"));
    assert!(executor.block_on(provider.captured_requests()).is_empty());
}

struct CancelOnPrompt {
    abort: HookAbortSignal,
    user_cancel: Arc<AtomicBool>,
}

impl runtime::permission::PermissionPrompter for CancelOnPrompt {
    fn decide<'a>(
        &'a self,
        _: runtime::permission::PermissionRequest,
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
        self.user_cancel.store(true, Ordering::SeqCst);
        self.abort.abort();
        Box::pin(std::future::pending())
    }
}

async fn run_outcome_drained(
    session: &mut PlainSession,
    prompt: &str,
    prompter: Arc<dyn runtime::permission::PermissionPrompter>,
    abort: HookAbortSignal,
    user_cancel: Arc<AtomicBool>,
) -> Result<runtime::TurnSummary, TurnAborted> {
    let (sender, mut receiver) = tokio::sync::mpsc::channel(32);
    let drain = tokio::spawn(async move { while receiver.recv().await.is_some() {} });
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        session.run_turn_outcome(prompt, sender, prompter, abort, user_cancel),
    )
    .await
    .expect("turn outcome must settle within timeout");
    drain.await.unwrap();
    result
}

async fn run_cancelled_prompt_turn(
    session: &mut PlainSession,
) -> Result<runtime::TurnSummary, TurnAborted> {
    let abort = HookAbortSignal::new();
    let user_cancel = Arc::new(AtomicBool::new(false));
    let cancel_prompter = Arc::new(CancelOnPrompt {
        abort: abort.clone(),
        user_cancel: Arc::clone(&user_cancel),
    });
    run_outcome_drained(
        session,
        "PARITY_SCENARIO:bash_permission_prompt_approved",
        cancel_prompter,
        abort,
        user_cancel,
    )
    .await
}

async fn run_streaming_text_turn(
    session: &mut PlainSession,
) -> Result<runtime::TurnSummary, TurnAborted> {
    run_outcome_drained(
        session,
        "PARITY_SCENARIO:streaming_text",
        Arc::new(NoPrompt::default()),
        HookAbortSignal::new(),
        Arc::new(AtomicBool::new(false)),
    )
    .await
}

#[test]
fn cancelled_turn_preserves_max_turns_budget_and_contrasts_pre_request_cancel_and_success() {
    if isolated_process(
        "cancelled_turn_preserves_max_turns_budget_and_contrasts_pre_request_cancel_and_success",
    ) {
        return;
    }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());

    // 1) Pre-request cancel deducts zero turns; a subsequent completed turn counts exactly once.
    let mut pre_cancel = world.open(PermissionMode::Prompt);
    pre_cancel.configure_invocation(Invocation {
        max_turns: Some(1),
        ..Default::default()
    });
    let pre_abort = HookAbortSignal::new();
    pre_abort.abort();
    let pre_outcome = executor.block_on(run_outcome_drained(
        &mut pre_cancel,
        "PARITY_SCENARIO:streaming_text",
        Arc::new(NoPrompt::default()),
        pre_abort,
        Arc::new(AtomicBool::new(true)),
    ));
    assert_eq!(pre_outcome, Err(TurnAborted::UserCancelled));
    assert_eq!(
        (pre_cancel.invocation.used_turns, pre_cancel.invocation.used_output_tokens),
        (0, 0)
    );
    assert_eq!((pre_cancel.invocation.failure.as_deref(), pre_cancel.invocation.blocked.as_deref()), (None, None));
    assert!(executor.block_on(provider.captured_requests()).is_empty());

    let ok_summary = executor
        .block_on(run_streaming_text_turn(&mut pre_cancel))
        .expect("follow-up turn after pre-request cancel succeeds");
    assert_eq!((ok_summary.iterations, ok_summary.turn_output_tokens), (1, 8));
    assert_eq!(
        (pre_cancel.invocation.used_turns, pre_cancel.invocation.used_output_tokens),
        (1, 8)
    );
    assert_eq!((pre_cancel.invocation.failure.as_deref(), pre_cancel.invocation.blocked.as_deref()), (None, None));
    assert_eq!(executor.block_on(provider.captured_requests()).len(), 1);

    // 2) Mid-turn user cancel with --max-turns 1 keeps the spent turn and blocks the next prompt.
    let mut limited = world.open(PermissionMode::Prompt);
    limited.configure_invocation(Invocation {
        max_turns: Some(1),
        ..Default::default()
    });
    let requests_before = executor.block_on(provider.captured_requests()).len();
    assert_eq!(
        executor.block_on(run_cancelled_prompt_turn(&mut limited)),
        Err(TurnAborted::UserCancelled)
    );
    assert_eq!(limited.invocation.used_turns, 1);
    assert_eq!((limited.invocation.failure.as_deref(), limited.invocation.blocked.as_deref()), (None, None));
    assert_eq!(executor.block_on(provider.captured_requests()).len(), requests_before + 1);

    assert_eq!(
        executor.block_on(run_streaming_text_turn(&mut limited)),
        Err(TurnAborted::Failed("invocation turn budget exhausted".to_string()))
    );
    assert_eq!(limited.invocation.used_turns, 1);
    assert_eq!(executor.block_on(provider.captured_requests()).len(), requests_before + 1);

    // 3) Unconstrained user cancel does not mark the conversation failed or blocked.
    let mut unconstrained = world.open(PermissionMode::Prompt);
    assert_eq!(
        executor.block_on(run_cancelled_prompt_turn(&mut unconstrained)),
        Err(TurnAborted::UserCancelled)
    );
    assert_eq!((unconstrained.invocation.failure.as_deref(), unconstrained.invocation.blocked.as_deref()), (None, None));

    let followup = executor
        .block_on(run_streaming_text_turn(&mut unconstrained))
        .expect("unconstrained conversation continues after user cancel");
    assert_eq!((followup.iterations, followup.turn_output_tokens), (1, 8));
    assert_eq!((unconstrained.invocation.failure.as_deref(), unconstrained.invocation.blocked.as_deref()), (None, None));
}

#[test]
fn cancelled_turn_preserves_known_output_tokens_for_followup_and_budget_gate() {
    if isolated_process(
        "cancelled_turn_preserves_known_output_tokens_for_followup_and_budget_gate",
    ) {
        return;
    }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());

    // 1) Known output tokens (4 from tool_use SSE) exhaust max_output_tokens=4 and block next turn.
    let mut exact = world.open(PermissionMode::Prompt);
    exact.configure_invocation(Invocation {
        max_output_tokens: Some(4),
        ..Default::default()
    });
    assert_eq!(
        executor.block_on(run_cancelled_prompt_turn(&mut exact)),
        Err(TurnAborted::UserCancelled)
    );
    assert_eq!(exact.invocation.used_output_tokens, 4);
    assert_eq!((exact.invocation.failure.as_deref(), exact.invocation.blocked.as_deref()), (None, None));
    assert_eq!(executor.block_on(provider.captured_requests()).len(), 1);

    assert_eq!(
        executor.block_on(run_streaming_text_turn(&mut exact)),
        Err(TurnAborted::Failed(
            "invocation output-token budget exhausted".to_string()
        ))
    );
    assert_eq!(exact.invocation.used_output_tokens, 4);
    assert_eq!(executor.block_on(provider.captured_requests()).len(), 1);

    // 2) Partial spend carries into the next question without double-counting the prior turn.
    let mut carry = world.open(PermissionMode::Prompt);
    carry.configure_invocation(Invocation {
        max_turns: Some(2),
        max_output_tokens: Some(12),
        ..Default::default()
    });
    let before = executor.block_on(provider.captured_requests()).len();
    assert_eq!(
        executor.block_on(run_cancelled_prompt_turn(&mut carry)),
        Err(TurnAborted::UserCancelled)
    );
    assert_eq!((carry.invocation.used_turns, carry.invocation.used_output_tokens), (1, 4));
    assert_eq!((carry.invocation.failure.as_deref(), carry.invocation.blocked.as_deref()), (None, None));

    let followup = executor
        .block_on(run_streaming_text_turn(&mut carry))
        .expect("remaining output-token budget allows next question");
    assert_eq!((followup.iterations, followup.turn_output_tokens), (1, 8));
    assert_eq!((carry.invocation.used_turns, carry.invocation.used_output_tokens), (2, 12));
    assert_eq!((carry.invocation.failure.as_deref(), carry.invocation.blocked.as_deref()), (None, None));
    assert_eq!(executor.block_on(provider.captured_requests()).len(), before + 2);

    assert_eq!(
        executor.block_on(run_streaming_text_turn(&mut carry)),
        Err(TurnAborted::Failed("invocation turn budget exhausted".to_string()))
    );
    assert_eq!((carry.invocation.used_turns, carry.invocation.used_output_tokens), (2, 12));
    assert_eq!(executor.block_on(provider.captured_requests()).len(), before + 2);
}

#[test]
fn persist_failure_after_completed_turn_preserves_recorded_usage() {
    if isolated_process("persist_failure_after_completed_turn_preserves_recorded_usage") {
        return;
    }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());
    let mut session = world.open(PermissionMode::Prompt);
    session.configure_invocation(Invocation {
        max_turns: Some(1),
        max_output_tokens: Some(100),
        ..Default::default()
    });
    let blocker = world.cwd.join("persist-blocker");
    fs::write(&blocker, b"x").unwrap();
    session.handle.path = blocker.join("child.jsonl");

    let outcome = executor.block_on(run_streaming_text_turn(&mut session));
    assert!(
        matches!(outcome, Err(TurnAborted::Failed(_))),
        "persist failure must report turn failure, got {outcome:?}"
    );
    assert_eq!(
        (session.invocation.used_turns, session.invocation.used_output_tokens),
        (1, 8)
    );
    assert!(session.invocation.failure.is_some());
    assert!(session.invocation.blocked.is_some());
    assert_eq!(executor.block_on(provider.captured_requests()).len(), 1);
}

#[derive(Clone, Copy)]
enum LateQueueEvent {
    UserCancel,
    HostAbort,
    ReceiverDrop,
}

#[test]
fn late_cancel_and_drop_during_full_render_queue_preserve_completed_turn() {
    if isolated_process("late_cancel_and_drop_during_full_render_queue_preserve_completed_turn") {
        return;
    }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());

    for event in [
        LateQueueEvent::UserCancel,
        LateQueueEvent::HostAbort,
        LateQueueEvent::ReceiverDrop,
    ] {
        let mut session = world.open(PermissionMode::Prompt);
        session
            .runtime
            .try_runtime_mut()
            .unwrap()
            .set_workspace_cwd(world.cwd.clone());
        let session_id = session.runtime.session().session_id.clone();
        let (sender, receiver) = tokio::sync::mpsc::channel::<RenderBlock>(1);
        let (decided_tx, decided_rx) = tokio::sync::oneshot::channel();
        let abort = HookAbortSignal::new();
        let user_cancel = Arc::new(AtomicBool::new(false));
        let (keep_rx_alive, drop_rx) = match event {
            LateQueueEvent::ReceiverDrop => (None, Some(receiver)),
            LateQueueEvent::UserCancel | LateQueueEvent::HostAbort => (Some(receiver), None),
        };
        let trigger_abort = abort.clone();
        let trigger_cancel = Arc::clone(&user_cancel);
        let trigger = executor.spawn(async move {
            decided_rx
                .await
                .expect("turn must decide before late queue event");
            match event {
                LateQueueEvent::UserCancel => {
                    trigger_cancel.store(true, Ordering::SeqCst);
                    trigger_abort.abort();
                }
                LateQueueEvent::HostAbort => trigger_abort.abort_host(),
                LateQueueEvent::ReceiverDrop => drop(drop_rx),
            }
        });

        let summary = executor
            .block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(5),
                    session.run_turn_with_images_outcome_to(
                        "PARITY_SCENARIO:streaming_text",
                        Vec::new(),
                        RenderSink::channel(sender).with_decided_signal(decided_tx),
                        Arc::new(NoPrompt::default()),
                        abort,
                        user_cancel,
                    ),
                )
                .await
                .expect("late cancel or drop must not hang full render queue")
            })
            .expect("completed turn must survive late cancel or receiver drop");
        drop(keep_rx_alive);
        executor.block_on(trigger).unwrap();

        assert_eq!((summary.iterations, summary.turn_output_tokens), (1, 8));
        assert_eq!(
            (session.invocation.used_turns, session.invocation.used_output_tokens),
            (1, 8)
        );
        assert_eq!((session.invocation.failure.as_deref(), session.invocation.blocked.as_deref()), (None, None));
        let traces = runtime::turn_trace::read_session(&world.cwd, &session_id);
        assert_eq!(traces.len(), 1);
        assert_eq!(traces[0].outcome, runtime::TurnOutcome::Completed);
    }
}

#[derive(Clone, Copy)]
enum ScaffoldLaunchMode {
    Drive,
    Spawn,
}

#[derive(Clone, Copy)]
enum LateAbortKind {
    UserCancel,
    HostAbort,
}

struct DrainedScaffold {
    deltas: Vec<(String, bool)>,
    observed: String,
    final_answer: String,
    rendered_bytes: Vec<u8>,
}

fn drain_scaffold_through_renderer(
    scaffold: &TurnScaffold<'_>,
    block_rx: &mut tokio::sync::mpsc::Receiver<RenderBlock>,
    last_path: &std::path::Path,
) -> DrainedScaffold {
    let mut rendered_bytes = Vec::new();
    let mut deltas = Vec::new();
    let mut observed = String::new();
    fs::write(last_path, "prior answer").expect("seed prior last-message");
    let final_answer = {
        let mut renderer = Renderer::new(
            &mut rendered_bytes,
            RenderOptions { json: true, ..RenderOptions::default() },
        );
        let _ = renderer.push(RenderBlock::TextDelta {
            id: scaffold.ids.next(),
            text: "prior answer".to_string(),
            done: true,
        });
        renderer.finish_turn();
        assert_eq!(renderer.last_assistant_message(), "prior answer");

        scaffold.drain(block_rx, |block| {
            if let RenderBlock::TextDelta { text, done, .. } = &block {
                deltas.push((text.clone(), *done));
                observed.push_str(text);
            }
            if let Some(prompt) = renderer.push(block) {
                prompt.dismiss();
            }
        });
        scaffold.drain(block_rx, |block| {
            if let RenderBlock::TextDelta { text, done, .. } = &block {
                deltas.push((text.clone(), *done));
            }
        });
        renderer.finish_turn();
        let answer = renderer.last_assistant_message().to_string();
        write_last_message(Some(last_path), &answer);
        answer
    };
    DrainedScaffold {
        deltas,
        observed,
        final_answer,
        rendered_bytes,
    }
}

const STALLED_EXPECTED_ANSWER: &str = "Mock streaming says hello from the parity harness.";

fn assert_stalled_scaffold_result(
    session: &PlainSession,
    cwd: &std::path::Path,
    session_id: &str,
    summary: &runtime::TurnSummary,
    last_path: &std::path::Path,
    drained: &DrainedScaffold,
) {
    assert_eq!((summary.iterations, summary.turn_output_tokens), (1, 8));
    assert_eq!(
        (session.invocation.used_turns, session.invocation.used_output_tokens),
        (1, 8)
    );
    assert_eq!(
        (session.invocation.failure.as_deref(), session.invocation.blocked.as_deref()),
        (None, None)
    );
    let traces = runtime::turn_trace::read_session(cwd, session_id);
    assert_eq!(traces.len(), 1);
    assert_eq!(traces[0].outcome, runtime::TurnOutcome::Completed);
    assert_eq!(
        drained.deltas,
        vec![
            ("Mock streaming ".to_string(), false),
            ("says hello from the parity harness.".to_string(), false),
            (String::new(), true),
        ]
    );
    assert_eq!(drained.observed, STALLED_EXPECTED_ANSWER);
    assert_eq!(drained.final_answer, STALLED_EXPECTED_ANSWER);
    assert_eq!(
        fs::read_to_string(last_path).expect("read last-message"),
        STALLED_EXPECTED_ANSWER
    );

    let assistant_events: Vec<String> = String::from_utf8_lossy(&drained.rendered_bytes)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["type"] == "assistant")
        .filter_map(|event| event["text"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        assistant_events,
        vec![
            "prior answer".to_string(),
            STALLED_EXPECTED_ANSWER.to_string()
        ]
    );
}

async fn run_stalled_scaffold_case(
    world: &World,
    mode: ScaffoldLaunchMode,
    abort_kind: LateAbortKind,
) {
    let mut session = world.open(PermissionMode::Prompt);
    session
        .runtime
        .try_runtime_mut()
        .unwrap()
        .set_workspace_cwd(world.cwd.clone());
    let session_id = session.runtime.session().session_id.clone();

    let (mut scaffold, _default_rx) = TurnScaffold::start(&mut session);
    let mut launch = scaffold.launch();
    let (block_tx, mut block_rx) = tokio::sync::mpsc::channel::<RenderBlock>(1);
    let (decided_tx, decided_rx) = tokio::sync::oneshot::channel();
    launch.set_blocks_for_test(block_tx);
    launch.set_decided_signal_for_test(decided_tx);
    let abort_signal = scaffold.abort_signal_for_test();

    let trigger = async {
        decided_rx
            .await
            .expect("turn must decide before late abort");
        match abort_kind {
            LateAbortKind::UserCancel => scaffold.cancel_turn(),
            LateAbortKind::HostAbort => abort_signal.abort_host(),
        }
    };

    let (session, outcome) = match mode {
        ScaffoldLaunchMode::Drive => {
            let drive = tokio::time::timeout(
                Duration::from_secs(5),
                launch.drive(&mut session, "PARITY_SCENARIO:streaming_text"),
            );
            let (outcome, ()) = tokio::join!(drive, trigger);
            (
                session,
                outcome.expect("stalled receiver after late abort must not hang TurnLaunch::drive"),
            )
        }
        ScaffoldLaunchMode::Spawn => {
            let handle = launch.spawn(
                session,
                "PARITY_SCENARIO:streaming_text".to_string(),
                Vec::new(),
            );
            let spawned = tokio::time::timeout(Duration::from_secs(5), handle);
            let (joined, ()) = tokio::join!(spawned, trigger);
            joined
                .expect("stalled receiver after late abort must not hang TurnLaunch::spawn")
                .expect("spawned turn task must not panic")
        }
    };

    let last_path = world.cwd.join(format!("last-message-{session_id}.txt"));
    let drained = drain_scaffold_through_renderer(&scaffold, &mut block_rx, &last_path);

    let verdict = TurnVerdict::of(&outcome);
    assert!(verdict.completed());
    assert!(!verdict.cancelled);
    assert!(!verdict.failed);
    assert!(verdict.error_note.is_none());
    scaffold.finish(&outcome);

    let summary = outcome.expect("decided completion survives late abort and >250ms stall");
    assert_stalled_scaffold_result(
        &session,
        &world.cwd,
        &session_id,
        &summary,
        &last_path,
        &drained,
    );
}

#[test]
fn stalled_render_channel_after_late_abort_preserves_final_answer_and_done_via_turn_scaffold() {
    if isolated_process(
        "stalled_render_channel_after_late_abort_preserves_final_answer_and_done_via_turn_scaffold",
    ) {
        return;
    }
    let _lock = crate::test_env_lock();
    let executor = executor();
    let provider = executor.block_on(MockAnthropicService::spawn()).unwrap();
    let world = World::new(&provider.base_url());

    for (mode, abort_kind) in [
        (ScaffoldLaunchMode::Drive, LateAbortKind::UserCancel),
        (ScaffoldLaunchMode::Spawn, LateAbortKind::HostAbort),
    ] {
        executor.block_on(run_stalled_scaffold_case(&world, mode, abort_kind));
    }
}
