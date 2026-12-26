//! 창의 원장 워커를 기존 에이전트 완료 채널에 잇는다.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
// Rust의 .cmd 실행은 줄바꿈 인자를 거절한다. Windows에서는 기존 문과 같은 프로세스 정책으로 .ps1을 직접 부른다 — 줄도 같은 한 벌(t-119309).
use zerocode_core::agent_shims::orchestration_command;
use zerocode_core::stall_cause::Cause;

use super::{AgentInput, AgentJob, AgentOutput, completion::AgentCompletion};
use crate::ToolError;

mod availability;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct Launch {
    pub agent: Option<String>,
    pub effort: Option<String>,
    pub worktree: Option<bool>,
    #[serde(skip)]
    pub selected: bool,
}

impl Launch {
    /// The model a launch names: for zo the route's, else the call's own, else
    /// the one the person's agent file names. The first two stand only where the
    /// person named a model in this turn, and theirs is the one that runs, as it
    /// is off the ledger.
    pub(crate) fn model(&self, input: &AgentInput) -> Option<String> {
        let zo_agent = self.agent.as_deref().unwrap_or("zo") == "zo";
        input.route_model.clone().filter(|_| zo_agent).or_else(|| input.model.clone())
            .or_else(|| zo_agent.then(|| super::persons_agent_file_model(input.subagent_type.as_deref())).flatten())
    }

    pub(crate) fn effective_effort(&self, input: &AgentInput, model: Option<&str>) -> Option<String> {
        self.effort.clone().or_else(|| {
            let zo_agent = self.agent.as_deref().unwrap_or("zo") == "zo";
            // A person's route may name the model alone; its effort is theirs
            // only with the session's helper model.
            if zo_agent && input.sidekick {
                input.route_effort.map(|effort| {
                    let clamped = model.map_or(effort, |m| api::effective_effort_for_model(effort, m));
                    clamped.label().to_string()
                })
            } else {
                None
            }
        })
    }

    pub(crate) fn inherit(&self, parent: &Self) -> Self {
        Self { agent: self.agent.clone().or_else(|| parent.agent.clone()),
            effort: self.effort.clone().or_else(|| parent.effort.clone()),
            worktree: self.worktree.or(parent.worktree), selected: false }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct Seat {
    pub run: String,
    pub worker: String,
    pub dispatch: String,
    pub task: String,
}

/// What stopped a ledger worker that has not reported, as the window told its run
/// (t-146950): `went_quiet`, `turn_failed` or `resume_ceiling`, and when (epoch ms): when the
/// ledger wrote it, or — for a stop after the last continuation, whose letter came before it —
/// when the worker rested. One a silence, the one the main model is told; a continuation after
/// it does not clear it (review t-147804, 14).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Stop {
    pub kind: String,
    pub at_ms: i64,
}

/// A ledger worker's start while it is in flight — [`spawn`] runs the
/// worker-start in the background: the run and the task the work was written
/// down as, and the worker-start's request name. The manifest holds it until
/// the worker's [`Seat`] takes its place.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Start {
    pub run: String,
    pub task: String,
    pub retry_request: String,
}

/// What a manifest that died while its start was under way says in the stop
/// reason of the orphan reap (t-81313, review r1 P3-1): the worker-start runs
/// on a thread of the parent, which would have bound the worker and read its
/// report, so a parent that dies in those seconds leaves a worker the window
/// may still be running and nobody to hear it. The worker is not re-asked for:
/// the window answers a retry with the first answer only to the same session
/// asking with the same words, and a start holds three fields. The numbers
/// that find it go in the reason.
pub(crate) fn lost_start_reason(start: &Start) -> String {
    format!(
        "orphaned: owning process exited while its ledger worker was still starting — the window may be running that worker for {task} in {run} (worker-start {request}), and its report will not reach this session; look with `zerocode-orc dispatch-show --task {task} --run {run}`",
        task = start.task,
        run = start.run,
        request = start.retry_request,
    )
}

#[derive(Clone)]
struct Client {
    program: PathBuf,
    run: Option<String>,
}

fn error(message: impl Into<String>) -> ToolError {
    ToolError::Execution(message.into())
}

fn validate_words(words: &[impl AsRef<str>]) -> Result<(), ToolError> {
    if words.iter().any(|word| word.as_ref().contains(['\0', '\u{1f}'])) {
        return Err(ToolError::InvalidInput(
            "ledger arguments cannot contain NUL or the unit separator byte".into(),
        ));
    }
    Ok(())
}

/// Prose handed to the ledger as a file the window reads (`--prompt-file`,
/// `--spec-file`, `--body-file`) instead of as a word on the command line: no
/// shell or shim ever holds it, so a backtick in a briefing is text, not a
/// warning stacked in front of the window's answer. The file is private to this
/// user and lives as long as the value, which outlives every ask that names it.
struct TextFile(tempfile::NamedTempFile);

impl TextFile {
    fn new(text: &str) -> Result<Self, ToolError> {
        validate_words(&[text])?;
        let written = std::path::absolute(std::env::temp_dir()).and_then(|folder| {
            let mut file = tempfile::NamedTempFile::new_in(folder)?;
            file.write_all(text.as_bytes())?;
            Ok(file)
        });
        written.map(Self).map_err(|e| error(format!("ledger text file: {e}")))
    }

    /// The file's absolute path: the window opens it from its own folder.
    fn path(&self) -> Result<&str, ToolError> {
        self.0.path().to_str().ok_or_else(|| error("ledger text file path is not UTF-8"))
    }
}

impl Client {
    fn call(&self, words: &[String]) -> Result<Value, ToolError> {
        validate_words(words)?;
        if let Some(run) = &self.run { validate_words(std::slice::from_ref(run))?; }
        let mut command = orchestration_command(&self.program, cfg!(windows));
        command.args(words);
        #[cfg(test)]
        command.env_clear();
        #[cfg(not(test))]
        availability::apply_current(&mut command).map_err(|why| error(format!("ledger launch unavailable: {why}")))?;
        if let Some(run) = &self.run {
            command.args(["--run", run]);
        }
        let output = command.output().map_err(|e| error(format!("ledger: {e}")))?;
        if !output.status.success() {
            return Err(error(format!(
                "ledger {} failed: {}{}", words[0],
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        serde_json::from_slice(&output.stdout).map_err(|e| error(format!("ledger reply: {e}")))
    }

    fn read(&self, words: &[&str]) -> Result<Value, ToolError> {
        self.call(&words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>())
    }

    fn change(&self, words: &[&str], retry: &str) -> Result<Value, ToolError> {
        let mut args: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        args.extend(["--retry-request".into(), retry.into()]);
        self.call(&args)
    }
}

fn has_grant(lookup: impl Fn(&str) -> Option<String>) -> bool {
    let held = |key| lookup(key).is_some_and(|value| !value.is_empty());
    held("ZEROCODE_AGENT_TEAM_ID")
        && (held("ZEROCODE_AGENT_TEAM_PANE") || held("TMUX_PANE"))
        && (held("ZEROCODE_AGENT_TEAM_TOKEN") || held("ZEROCODE_AGENT_TEAM_TOKEN_FILE"))
}

#[cfg(test)]
fn available_from(lookup: impl Fn(&str) -> Option<String>, executable: bool) -> bool {
    executable && has_grant(lookup)
}

pub(crate) fn available() -> bool {
    // 크레이트 시험이 사람의 창에서 물려받은 권한으로 판을 열면 안 된다.
    !cfg!(test) && availability::current().is_ok()
}

pub(crate) fn unavailable_launch() -> ToolError {
    let why = availability::current().err().map_or_else(
        || "ledger context changed; try the request again".to_string(),
        |why| why.to_string(),
    );
    error(format!("the requested agent/effort/worktree requires the ZeroCode ledger: {why}"))
}

fn required(value: &Value, key: &str) -> Result<String, ToolError> {
    value[key].as_str().filter(|s| !s.is_empty()).map(str::to_owned)
        .ok_or_else(|| error(format!("ledger reply omitted {key}")))
}

fn bind(client: &Client, id: &str) -> Result<Client, ToolError> {
    static BIND: Mutex<()> = Mutex::new(());
    let _binding = BIND.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let current = client.read(&["run-current"])?;
    // 원장은 startedBy로 직계 부모에게 완료를 보낸다. 워커도 자기 run을 그대로 쓴다.
    let run = if let Some(run) = current["runId"].as_str() {
        run.to_owned()
    } else {
        let created = client.change(&["run-create", "--name", "zo delegation"], &format!("zo-run-{id}"))?;
        required(&created, "runId")?
    };
    Ok(Client { program: client.program.clone(), run: Some(run) })
}

fn validate_catalog(client: &Client, launch: &Launch, model: Option<&str>) -> Result<(), ToolError> {
    let agent = launch.agent.as_deref().unwrap_or("zo");
    let catalog = client.read(&["agent-list", "--agent", agent])?;
    let entry = catalog["agents"].as_array().and_then(|entries| entries.iter().find(|entry| entry["id"] == agent))
        .ok_or_else(|| error(format!("agent {agent} is absent from the ZeroCode catalog")))?;
    if entry["installed"] == "no" || entry["unsupportedHere"] == true {
        return Err(error(format!("agent {agent} is unavailable: {entry}")));
    }
    if model.is_some() && entry["takesModel"] != true {
        return Err(error(format!("agent {agent} cannot honor --model")));
    }
    if launch.effort.is_some() && entry["takesEffort"] != true {
        return Err(error(format!("agent {agent} cannot honor --effort")));
    }
    Ok(())
}

fn start_args(launch: &Launch, model: Option<&str>, task: &str, prompt: &TextFile, retry: &str) -> Result<Vec<String>, ToolError> {
    let mut args = vec!["worker-start".into(), "--agent".into(), launch.agent.as_deref().unwrap_or("zo").into(),
        "--task".into(), task.into(), "--prompt-file".into(), prompt.path()?.into(), "--retry-request".into(), retry.into()];
    if let Some(model) = model { args.extend(["--model".into(), model.into()]); }
    if let Some(effort) = &launch.effort { args.extend(["--effort".into(), effort.clone()]); }
    // `false` selects the team leader's checkout on purpose. The window
    // refuses a start that says neither while another agent works there.
    args.push(if launch.worktree.unwrap_or(true) { "--worktree" } else { "--shared" }.into());
    validate_words(&args)?;
    Ok(args)
}

/// What the window says when it refuses a worker-start because it is still
/// cutting another pane — "ask again in a moment". Nothing was started, so the
/// launch asks again under a new request name and cannot start two.
const PANE_CUT_REFUSAL: &str = "another pane is still being cut";

/// How often and how far apart the launch asks again after that refusal: a cut
/// takes a second or two, so twenty asks a second and a half apart outlast a
/// queue of them, and a window that never stops cutting fails the start within
/// about half a minute.
const PANE_CUT_ASKS: u32 = 20;
const PANE_CUT_PAUSE: Duration = Duration::from_millis(1500);

/// The roles that only read, by the resolved name: they share the leader's
/// checkout unless the call says otherwise, and are told not to edit or build
/// there. A verifier builds, so it is not one.
fn is_read_only_ledger_role(subagent_type: Option<&str>) -> bool {
    let normalized = subagent_type
        .map(str::trim)
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "code-reviewer"
            | "explore"
            | "plan"
            | "deep-research"
            | "research"
            | "reviewer"
            | "auditor"
            | "claude-code-guide"
    )
}

fn is_inside_git_repo(dir: &std::path::Path) -> bool {
    dir.ancestors().any(|ancestor| ancestor.join(".git").exists())
}

fn is_not_in_git_repo_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("not inside a git repository") || lower.contains("not a git repository")
}

fn default_worktree_if_unset(
    launch: &mut Launch,
    subagent_type: Option<&str>,
    work_dir: Option<&std::path::Path>,
) {
    if launch.worktree.is_some() {
        return;
    }
    let read_only = is_read_only_ledger_role(subagent_type);
    let non_git = work_dir.is_some_and(|dir| !is_inside_git_repo(dir));
    if read_only || non_git {
        launch.worktree = Some(false);
    }
}

/// The worker-start's request name for its `ask`th ask; the first is the one
/// the starting receipt names.
fn start_request(id: &str, ask: u32) -> String {
    if ask == 0 { format!("zo-start-{id}") } else { format!("zo-start-{id}-{ask}") }
}

/// The worker-start, asked again while the window is cutting another pane.
fn start_worker(client: &Client, launch: &Launch, model: Option<&str>, task: &str, prompt: &TextFile, id: &str) -> Result<Value, ToolError> {
    let mut ask = 0;
    loop {
        let retry = start_request(id, ask);
        match client.call(&start_args(launch, model, task, prompt, &retry)?) {
            Err(failure) if ask + 1 < PANE_CUT_ASKS && failure.to_string().contains(PANE_CUT_REFUSAL) => {
                ask += 1;
                std::thread::sleep(PANE_CUT_PAUSE);
            }
            answered => return answered,
        }
    }
}

/// Whether a launch receipt is the worker this launch asked for: the agent and
/// the worktree always; the model and the effort only where the launch pinned
/// them. One left open is the ledger's to fill — Jev picks it (t-14437) — and
/// its choice is not a deviation.
fn receipt_honours(receipt: &Value, agent: &str, model: Option<&str>, effort: Option<&str>, worktree: bool) -> bool {
    receipt["agent"] == agent
        && model.is_none_or(|model| receipt["model"].as_str() == Some(model))
        && effort.is_none_or(|effort| receipt["effort"].as_str() == Some(effort))
        && receipt["worktree"].as_bool() == Some(worktree)
}

pub(crate) fn execute(
    input: AgentInput,
    parent: Option<&str>,
    handed_on: Option<&crate::HandedOn>,
) -> Result<AgentOutput, ToolError> {
    if super::is_fork_type(input.subagent_type.as_deref()) {
        return Err(error("a ledger worker cannot inherit a native conversation fork; supply its task context in prompt"));
    }
    if input.parent_permission_mode.is_some_and(|mode| mode != runtime::PermissionMode::DangerFullAccess) {
        return Err(error("ledger worker launch cannot enforce this session's restricted permission mode"));
    }
    if super::limited_by_its_file(&input) || handed_on.is_some_and(|handed_on| handed_on.agent_rules) {
        return Err(error("ledger worker launch cannot enforce the tools or permissions an agent's file sets; start it without agent, effort and worktree"));
    }
    let door = availability::current().map_err(|why| error(format!("ledger launch unavailable: {why}")))?;
    let client = Client { program: door.program, run: None };
    execute_with_client(input, client, parent, handed_on)
}

fn execute_with_client(
    mut input: AgentInput,
    client: Client,
    parent: Option<&str>,
    handed_on: Option<&crate::HandedOn>,
) -> Result<AgentOutput, ToolError> {
    input.launch.selected = true;
    let model = input.launch.model(&input);
    input.launch.effort = input.launch.effective_effort(&input, model.as_deref());
    let mut launch = input.launch.clone();
    validate_catalog(&client, &launch, model.as_deref())?;
    let worktree_explicit = launch.worktree.is_some();
    let default_dir = std::env::current_dir().ok();
    super::execute_agent_with_spawn_and_parent_model_and_hooks(
        input,
        move |job| {
            // The manifest holds the resolved role: `general-purpose` where the call named none.
            let check_dir = job.cwd.as_deref().or(default_dir.as_deref());
            default_worktree_if_unset(
                &mut launch,
                job.manifest.subagent_type.as_deref(),
                check_dir,
            );
            spawn_with_worktree_policy(&client, &launch, model, job, worktree_explicit)
        },
        parent,
        handed_on,
    )
}

#[cfg(all(test, unix))]
fn spawn(client: &Client, launch: &Launch, model: Option<String>, job: AgentJob) -> Result<(), ToolError> {
    spawn_with_worktree_policy(client, launch, model, job, launch.worktree.is_some())
}

fn spawn_with_worktree_policy(
    client: &Client,
    launch: &Launch,
    model: Option<String>,
    job: AgentJob,
    worktree_explicit: bool,
) -> Result<(), ToolError> {
    if job.permission_rules.is_some() || job.permission_mode.is_some_and(|mode| mode != runtime::PermissionMode::DangerFullAccess) {
        return Err(error("ledger worker launch cannot enforce a custom restricted harness"));
    }
    // 원장이 만든 워크트리가 실행 위치다. 별도 로컬 격리 트리를 조용히 버리지 않는다.
    if job.cwd.is_some() {
        return Err(error("ledger workers use worktree:true; native workflow isolation cannot be combined with a ledger launch"));
    }
    let reviewer = job.manifest.subagent_type.as_deref() == Some("code-reviewer");
    let read_only_role = is_read_only_ledger_role(job.manifest.subagent_type.as_deref());
    let launch = launch.clone();
    let id = job.manifest.agent_id.clone();
    let mut prompt = job.prompt.clone();
    // The work stands first: the judge that picks the worker's model reads the head of this text only, and a role
    // before it hid all of the work (the roles are 548 to 741 characters, the head is 400).
    if !job.system_prompt.is_empty() {
        let _ = write!(prompt, "\n\nYour role:\n{}", job.system_prompt.join("\n"));
    }
    if read_only_role && launch.worktree == Some(false) {
        if reviewer {
            prompt.push_str("\nRead the requested commit or path. Report findings without editing files, building, or changing Git state.");
        } else {
            prompt.push_str("\nInspect the workspace read-only and report findings without editing files, building, or changing Git state.");
        }
    }
    if let Some(schema) = &job.schema {
        let _ = write!(prompt, "\nReturn a JSON value matching this schema in worker_done's structured field: {schema}");
    }
    prompt.push_str("\nReport through zerocode-orc send --type worker_done, with ok and summary in its JSON body. Preserve any requested agent, model and effort exactly. Use a unique --retry-request for each mutation.");
    let prompt = TextFile::new(&prompt)?;
    start_args(&launch, model.as_deref(), "pending", &prompt, &id)?;
    let client = bind(client, &id)?;
    let task = client.change(&["task-create", "--title", &job.manifest.description, "--spec-file", prompt.path()?], &format!("zo-task-{id}"))?;
    let task = required(&task, "taskId")?;
    let ready = client.read(&["dispatch-show", "--task", &task])?;
    lifecycle(&ready)?;
    if !ready["dispatchId"].is_null() {
        return Err(error(format!("ledger task {task} was assigned before this exact launch")));
    }
    // The worker-start waits for the window to open a pane and the agent to
    // come up (8.6-9.8 s on 2026-10-27). It runs in the background, so the
    // parent's turn goes on with this starting receipt; the worker's binding,
    // or why it did not start, reaches the parent through the completion
    // channel every agent settles through.
    let start = Start { run: client.run.clone().ok_or_else(|| error("ledger run missing"))?, task, retry_request: start_request(&id, 0) };
    super::manifest::stamp_agent_lifecycle(&job.manifest, |lifecycle| lifecycle.ledger_start = Some(start.clone()));
    let starting = job.manifest.clone();
    start_in_background(&starting, move || {
        std::thread::Builder::new().name(format!("zo-ledger-{id}"))
            .spawn(move || start_and_watch(&client, &launch, model, prompt, start.task, job, worktree_explicit))
            .map(|_| ())
    })
}

/// Put the start on its thread (`start` spawns it) for `manifest`'s agent.
/// A thread that cannot be spawned fails the launch and takes the starting
/// receipt back, as `start_failed` does for a start that ran and failed.
fn start_in_background(manifest: &AgentOutput, start: impl FnOnce() -> std::io::Result<()>) -> Result<(), ToolError> {
    start().map_err(|e| {
        super::manifest::stamp_agent_lifecycle(manifest, |lifecycle| lifecycle.ledger_start = None);
        error(format!("could not start the ledger worker for {}: {e}", manifest.agent_id))
    })
}

/// The start the parent no longer waits for: the worker-start (asked again
/// while the window cuts another pane), its receipt held to what the launch
/// pinned, the worker's binding written down, then the watch for its report.
/// Every way it ends reaches the parent through the completion channel.
fn start_and_watch(
    client: &Client,
    launch: &Launch,
    model: Option<String>,
    prompt: TextFile,
    task: String,
    mut job: AgentJob,
    worktree_explicit: bool,
) {
    let _registration = super::spawn::pane_worker_registration(&job);
    fire_hook(&job, runtime::HookEvent::SubagentStart, "running", None, None);
    let (launch, started) = match start_worker(client, launch, model.as_deref(), &task, &prompt, &job.manifest.agent_id) {
        Ok(receipt) => (launch.clone(), Ok(receipt)),
        Err(failure)
            if !worktree_explicit
                && launch.worktree != Some(false)
                && is_not_in_git_repo_error(&failure.to_string()) =>
        {
            let mut shared = launch.clone();
            shared.worktree = Some(false);
            let retry_id = format!("{}-shared", job.manifest.agent_id);
            let retried = start_worker(client, &shared, model.as_deref(), &task, &prompt, &retry_id);
            (shared, retried)
        }
        Err(failure) => (launch.clone(), Err(failure)),
    };
    // The window has read the prompt for every ask; the watch below can run for
    // hours and keeps no file.
    drop(prompt);
    let receipt = match started {
        Ok(receipt) => receipt,
        Err(failure) => return start_failed(&job, "failed", &failure.to_string()),
    };
    let seat = match seat_of(client, &receipt, task) {
        Ok(seat) => seat,
        Err(failure) => return start_failed(&job, "failed", &failure.to_string()),
    };
    let expected = launch.agent.as_deref().unwrap_or("zo");
    if !receipt_honours(&receipt, expected, model.as_deref(), launch.effort.as_deref(), launch.worktree.unwrap_or(true)) {
        let _ = stop(client, &seat, "launch receipt did not honor the pinned choice");
        return start_failed(&job, "failed", &format!("ledger launch receipt differs from the requested agent/model/effort: {receipt}"));
    }
    job.manifest.pane = receipt["pane"].as_str().map(str::to_owned);
    job.manifest.model.clone_from(&model);
    // What actually runs: the pinned model, or the one the ledger chose.
    job.manifest.resolved_model = model.or_else(|| receipt["model"].as_str().map(str::to_owned));
    job.manifest.lifecycle.execution = Some("ledger".into());
    job.manifest.lifecycle.ledger = Some(seat.clone());
    match record_binding(&job.manifest) {
        Ok(true) => watch(client, &seat, &job),
        // A stop won while the worker was starting: its status stands, and the
        // worker it could not see is stopped.
        Ok(false) => {
            let stopped = stop(client, &seat, "the agent was stopped while its worker was starting");
            start_failed(&job, "stopped", &format!("the agent was stopped while its ledger worker was starting; worker-stop: {stopped:?}"));
        }
        Err(failure) => {
            let stopped = stop(client, &seat, "could not persist the worker binding");
            start_failed(&job, "failed", &format!("{failure}; worker-stop: {stopped:?}"));
        }
    }
}

/// A start that ended without a bound worker: the starting receipt leaves the
/// manifest, then the failure reaches the parent through the completion
/// channel — no manifest is left saying a start is still under way.
fn start_failed(job: &AgentJob, status: &'static str, failure: &str) {
    super::manifest::stamp_agent_lifecycle(&job.manifest, |lifecycle| lifecycle.ledger_start = None);
    fail(job, status, failure);
}

fn seat_of(client: &Client, receipt: &Value, task: String) -> Result<Seat, ToolError> {
    let worker = required(receipt, "workerId")?;
    Ok(Seat { run: client.run.clone().ok_or_else(|| error("ledger run missing"))?, worker,
        dispatch: required(receipt, "dispatchId")?, task })
}

/// Write the worker's binding onto the stored manifest, in place of the
/// starting receipt — only while it still says `running`, so a stop that won
/// during the start keeps its status. Read fresh under the manifest lock: the
/// parent may have stamped the manifest since the launch.
fn record_binding(bound: &AgentOutput) -> Result<bool, String> {
    super::manifest::run_if_agent_manifest_running(bound, || {
        let mut stored = super::manifest::load_agent_manifest_from_scanned_path(Path::new(&bound.manifest_file))?;
        stored.pane.clone_from(&bound.pane);
        stored.model.clone_from(&bound.model);
        stored.resolved_model.clone_from(&bound.resolved_model);
        stored.lifecycle.execution.clone_from(&bound.lifecycle.execution);
        stored.lifecycle.ledger.clone_from(&bound.lifecycle.ledger);
        stored.lifecycle.ledger_start = None;
        super::manifest::write_agent_manifest(&stored)
    })
    .map(|written| written.is_some())
}

fn lifecycle(observation: &Value) -> Result<&[Value], ToolError> {
    observation["lifecycle"].as_array().map(Vec::as_slice).ok_or_else(|| error(
        "the window does not expose dispatch lifecycle observations; update/restart ZeroCode before using ledger delegation",
    ))
}

fn observe_dispatch(client: &Client, seat: &Seat) -> Result<Value, ToolError> {
    let observation = client.read(&["dispatch-show", "--task", &seat.task])?;
    if observation["dispatchId"] != seat.dispatch {
        return Err(error(format!("ledger task {} changed attempts; the replacement was not adopted", seat.task)));
    }
    lifecycle(&observation)?;
    Ok(observation)
}

/// Ends the worker's attempt, on a decision: the parent cancelled it or ran out of time, the window said it hit its
/// quota wall, its receipt is not what the launch pinned, or its binding could not be kept. Never because a read of
/// the ledger failed: that is the watch's failure, and the worker goes on (t-197407). The attempt is read first, and a
/// read that fails here ends nothing.
fn stop(client: &Client, seat: &Seat, reason: &str) -> Result<(), ToolError> {
    if observe_dispatch(client, seat)?["open"] == false { return Ok(()); }
    client.change(&["worker-stop", "--worker", &seat.worker, "--dispatch", &seat.dispatch, "--reason", reason],
        &format!("zo-stop-{}-{}-{}", seat.worker, seat.dispatch, reason.replace(' ', "-"))).map(|_| ())
}

#[derive(Debug)]
struct Report {
    status: &'static str,
    result: Option<String>,
    structured: Option<Value>,
    failure: Option<String>,
}

fn report_text(message: &Value, body: &Value) -> Option<String> {
    let mut text = body["summary"].as_str().unwrap_or_default().to_owned();
    let mut metadata = body.as_object().cloned().unwrap_or_default();
    for key in ["ok", "summary", "structured"] { metadata.remove(key); }
    if let Some(payload) = message.get("payload").filter(|value| !value.is_null() && value.as_str() != Some("")) {
        metadata.insert("payload".into(), payload.as_str().and_then(|text| serde_json::from_str(text).ok()).unwrap_or_else(|| payload.clone()));
    }
    if !metadata.is_empty() {
        let _ = write!(text, "\nLedger report metadata: {}", Value::Object(metadata));
    }
    (!text.is_empty()).then_some(text)
}

fn message_result(message: &Value, seat: &Seat) -> Option<Report> {
    let body = message["body"].as_str().and_then(|text| serde_json::from_str::<Value>(text).ok()).unwrap_or_else(|| message["body"].clone());
    let dispatch = match message.get("dispatchId") {
        Some(Value::String(id)) => Some(id.as_str()),
        Some(Value::Null) | None => body["dispatchId"].as_str(),
        _ => None,
    };
    if dispatch != Some(seat.dispatch.as_str()) { return None; }
    match message["type"].as_str()? {
        "worker_done" if message["from"] == zerocode_core::orchestration::worker_address(&seat.worker) => {
            let ok = body["ok"].as_bool() == Some(true);
            let summary = body["summary"].as_str().map(str::to_owned);
            Some(Report { status: if ok { "completed" } else { "failed" }, result: report_text(message, &body),
                structured: body.get("structured").cloned(),
                failure: (!ok).then(|| summary.unwrap_or_else(|| "worker reported ok:false or omitted ok".into())) })
        }
        "worker_died" | "quota_walled" if message["source"] == "ledger" && body["workerId"] == seat.worker => {
            let kind = message["type"].as_str()?;
            let failure = if kind == "worker_died" { death(&body, seat) } else { format!("{kind}: {body}") };
            Some(Report { status: "failed", result: None, structured: None, failure: Some(failure) })
        }
        _ => None,
    }
}

/// What the main model reads when its worker died before it reported. The ledger's notice is
/// written for a coordinator, and alone it named no next step: when a person closed a worker's
/// tab, the main model delegated the same work again within half a minute, twice on 2026-12-01
/// (t-146897). So it says first what happened and what to do before asking for that work again,
/// then keeps the notice for its ids.
fn death(notice: &Value, seat: &Seat) -> String {
    let reason = notice["reason"].as_str().unwrap_or("the ledger gave no reason");
    let mut said = format!("worker_died: ledger worker {} (task {}) ended before it reported: {reason}.", seat.worker, seat.task);
    if notice["archived"] == true {
        let _ = write!(said, " Read its last screen before delegating this work again: `zerocode-orc worker-read --worker {} --run {}`.", seat.worker, seat.run);
    }
    if reason == zerocode_core::orchestration::TERMINAL_EXITED {
        said.push_str(" A person closing the worker's tab ends it this same way; if they did, ask them before starting it again.");
    }
    let _ = write!(said, " Ledger notice: {notice}");
    said
}

/// The stall seat's causes for a silence the worker does not leave by itself: the main model is
/// told of these. Its other readings — a long tool, the person at the keys, a transient error
/// the window types a continuation for, or no reading — are not stops (t-146950 review).
const STOPPING_CAUSES: [&str; 5] = [Cause::FinishedWithoutReport.word(), Cause::AuthFailure.word(), Cause::QuotaWall.word(), Cause::ClassifierDecline.word(), Cause::WaitingOnOwnCliQuestion.word()];

/// What a letter from the window says stopped this attempt's worker before it reported, as the
/// manifest's `kind`, the words for the main model, and — for a continuation that went in — the
/// moment the worker must have rested after for the stop to stand. `None` for everything else:
/// the window's `stalled`, idle-mail and quota-lifted notices and a closed silence's summary
/// come to workers that are fine (one waiting on its build job draws them hourly), and so do
/// per-turn rows, continuations before the last and other attempts' letters.
fn stop_news(message: &Value, seat: &Seat) -> Option<(&'static str, String, Option<i64>)> {
    let body = message["body"].as_str().and_then(|text| serde_json::from_str::<Value>(text).ok()).unwrap_or_else(|| message["body"].clone());
    if message["source"] != "ledger" || message["dispatchId"] != seat.dispatch || body["workerId"] != seat.worker { return None; }
    match message["type"].as_str()? {
        "went_quiet" if body["reason"] == zerocode_core::orchestration::STALL_JUDGED_REASON => {
            let cause = body["cause"].as_str().filter(|cause| STOPPING_CAUSES.contains(cause))?;
            Some(("went_quiet", format!("went quiet without reporting, and the window read its silence as {cause}: it does not go on by itself"), None))
        }
        "turn_failed" => {
            let what = body["error"]
                .as_str()
                .and_then(zerocode_core::orchestration::parse_unanswered_turn_failure)
                .map_or_else(
                    || "ended a turn on an error its CLI named, without reporting".to_string(),
                    |attempts| {
                        let unit = if attempts == 1 { "attempt" } else { "attempts" };
                        format!(
                            "ended a turn with no assistant answer after exhausting {attempts} empty-response {unit}, without reporting"
                        )
                    },
                );
            Some(("turn_failed", what, None))
        }
        "resumed" if body["ceilingReached"] == true => Some(if body["status"] == "submitted" {
            ("resume_ceiling", "stopped again after the window typed its last automatic continuation for transient API errors; nothing continues it".into(),
                body["settledMs"].as_i64())
        } else {
            let typed = if body["typed"] == true { ", though its words may sit in the worker's composer" } else { "" };
            ("resume_ceiling", format!("stopped on transient API errors, and the window's last automatic continuation did not go in{typed}; nothing continues it"), None)
        }),
        _ => None,
    }
}

/// What a watch keeps of the stops it heard (t-146950): the letters it is done with, the time of
/// the latest one on the manifest, and the silence it last told the main model of (the window's
/// `idleSinceMs` for the worker, which a new turn moves).
#[derive(Default)]
struct Heard {
    done: HashSet<String>,
    stamped_at: i64,
    told_rest: Option<i64>,
}

/// The stops the window told this attempt's run of (t-146950): each goes on the manifest, and
/// the main model is told once a silence. Six of the seven workers people closed between
/// 2026-12-01 and 12-03 had stopped first, and the main model heard nothing of it.
/// - A stop the worker has already left (it works again) is not told.
/// - The letters are the run chair's mail. The watch reads them in the attempt's record
///   (`dispatch-show`), where the ledger keeps them for whoever summoned the worker, and never the
///   chair's mail: a zo that works in another's run is not its chair (t-147295). A letter the chair
///   acknowledged is still there, and the run's other mail cannot push one out.
/// - A main model blocked on this `Agent` call cannot read a notice, so it is told once the call
///   is in the background.
#[cfg(all(test, unix))]
fn heed_stops(client: &Client, seat: &Seat, manifest: &AgentOutput, heard: &mut Heard) {
    let Ok(attempt) = client.read(&["dispatch-show", "--task", &seat.task]) else { return; };
    heed_stops_from_attempt(&attempt, client, seat, manifest, heard);
}

fn heed_stops_from_attempt(attempt: &Value, client: &Client, seat: &Seat, manifest: &AgentOutput, heard: &mut Heard) {
    // Newest first (the record lists them as written): of one silence's letters, the newest is the one told.
    let news: Vec<_> = attempt["lifecycle"].as_array().into_iter().flatten().rev()
        .filter_map(|message| Some((message["messageId"].as_str()?.to_owned(), message, stop_news(message, seat)?)))
        .filter(|(id, _, _)| !heard.done.contains(id))
        .collect();
    if news.is_empty() { return; }
    let Ok(worker) = client.read(&["worker-show", "--worker", &seat.worker]) else { return; };
    let rest = worker["idleSinceMs"].as_i64();
    for (id, message, (kind, what, after)) in news {
        let Some(rest) = rest.filter(|rest| after.is_none_or(|after| *rest >= after)) else {
            // At work again: a stop it left behind is old news. The last continuation waits for its next rest.
            if after.is_none() { heard.done.insert(id); }
            continue;
        };
        let at_ms = message["createdMs"].as_i64().unwrap_or_default();
        let background = super::completion::is_background_agent(&manifest.agent_id);
        // One stop a silence, on the screen as to the main model: a later letter of a silence it
        // was told of changes neither (review t-147804, 14).
        if at_ms > heard.stamped_at && !(background && heard.told_rest == Some(rest)) {
            heard.stamped_at = at_ms;
            let stop = Stop { kind: kind.to_owned(), at_ms: if after.is_some() { rest } else { at_ms } };
            super::manifest::stamp_agent_lifecycle(manifest, |lifecycle| lifecycle.ledger_stop = Some(stop));
        }
        if !background { continue; }
        heard.done.insert(id);
        if heard.told_rest == Some(rest) { continue; }
        heard.told_rest = Some(rest);
        let said = format!("{what} (ledger worker {w}, task {t}). It has not finished; its report, or its failure, still comes back to you. \
            Read its screen before you decide: `zerocode-orc worker-read --worker {w} --run {r}`. \
            Then ask it where it stands with SendMessage, end it with StopAgent, or ask the person.", w = seat.worker, t = seat.task, r = seat.run);
        super::completion::notify_agent_starvation(super::completion::stalled_notice(&manifest.agent_id, &manifest.name, said));
    }
}

fn prepare_completion(job: &AgentJob, report: Report) -> Result<AgentCompletion, ToolError> {
    super::manifest::persist_agent_terminal_state(&job.manifest, report.status, report.result.as_deref(), report.failure.clone())?;
    let held = super::manifest::load_agent_manifest_from_scanned_path(std::path::Path::new(&job.manifest.manifest_file))?;
    // The ledger counts neither the worker's tools nor its tokens; the time is on the record.
    let run = super::spawn::run_from_manifest(&held, 0);
    Ok(AgentCompletion { agent_id: job.manifest.agent_id.clone(), name: job.manifest.name.clone(),
        status: held.status, result: report.result, structured: report.structured,
        error: report.failure.or(held.error), run })
}

/// The person's hook for a helper that starts or ends, with the words every other road gives it.
fn fire_hook(job: &AgentJob, event: runtime::HookEvent, status: &str, result: Option<&str>, failure: Option<&str>) {
    let _ = runtime::HookRunner::new(job.handed_on.hooks.clone())
        .run_lifecycle_event(event, &super::agent_runtime::subagent_hook_context(job, status, result, failure));
}

/// Every way a started worker's helper ends comes through here once.
fn notify(job: &AgentJob, completion: AgentCompletion) {
    fire_hook(job, runtime::HookEvent::SubagentStop, &completion.status, completion.result.as_deref(), completion.error.as_deref());
    super::completion::notify_agent_completion(completion,
        Some(job.manifest.run_generation), Some(PathBuf::from(&job.manifest.manifest_file)));
}

fn fail(job: &AgentJob, status: &'static str, failure: &str) {
    let report = Report { status, result: None, structured: None, failure: Some(failure.to_owned()) };
    let completion = prepare_completion(job, report).unwrap_or_else(|e| AgentCompletion {
        agent_id: job.manifest.agent_id.clone(), name: job.manifest.name.clone(), status: "failed".into(),
        result: None, structured: None, error: Some(format!("{failure}; could not persist completion: {e}")),
        run: core_types::helper_run::HelperRun::default(),
    });
    notify(job, completion);
}

fn matching_message<'a>(messages: &'a [Value], seat: &Seat) -> Option<&'a Value> {
    ["worker_done", "worker_died", "quota_walled"].into_iter().find_map(|kind| {
        messages.iter().find(|message| message["type"] == kind && message_result(message, seat).is_some())
    })
}

fn acknowledge(client: &Client, acted: &mut HashSet<String>) -> Result<(), ToolError> {
    let batch = client.read(&["check", "--types", "worker_done,worker_died,quota_walled"])?;
    let messages = batch["messages"].as_array().ok_or_else(|| error("ledger check omitted messages"))?;
    // 다른 소환이나 모델이 읽어야 할 편지를 대신 소비하지 않는다.
    if !messages.is_empty() && messages.iter().all(|m| m["messageId"].as_str().is_some_and(|id| acted.contains(id))) {
        let delivery = required(&batch, "deliveryId")?;
        client.change(&["check", "--ack", &delivery, "--peek"], &format!("zo-ack-{delivery}"))?;
        for message in messages { if let Some(id) = message["messageId"].as_str() { acted.remove(id); } }
    }
    Ok(())
}

fn collect_report(
    client: &Client,
    seat: &Seat,
    job: &AgentJob,
    acted_lock: &Mutex<HashSet<String>>,
    next_probe: &mut Instant,
) -> Result<(Option<AgentCompletion>, Option<Value>), ToolError> {
    let batch = client.read(&["check", "--peek", "--types", "worker_done,worker_died,quota_walled"])?;
    let messages = batch["messages"].as_array().ok_or_else(|| error("ledger check omitted messages"))?;
    let mut candidate = matching_message(messages, seat).cloned();
    let mut ended = false;
    let mut latest_attempt = None;
    if (candidate.is_none() && Instant::now() >= *next_probe)
        || candidate.as_ref().is_some_and(|message| message["type"] == "quota_walled") {
        // 원장 코디네이터에게 간 통지도 자기 시도로 읽는다. 같은 dispatch-show 응답을 멈춤 감지에도 재사용한다.
        let observation = observe_dispatch(client, seat)?;
        *next_probe = Instant::now() + Duration::from_secs(1);
        ended = observation["open"] == false;
        candidate = matching_message(lifecycle(&observation)?, seat).cloned().or(candidate);
        latest_attempt = Some(observation);
    }
    let completion = if let Some(mut message) = candidate {
        if message["type"] == "quota_walled" && !ended {
            if let Err(failure) = stop(client, seat, "ledger quota wall") {
                let observation = observe_dispatch(client, seat)?;
                match matching_message(lifecycle(&observation)?, seat) {
                    Some(done) if done["type"] == "worker_done" => message = done.clone(),
                    _ => return Err(failure),
                }
            }
        }
        let Some(report) = message_result(&message, seat) else { return Ok((None, latest_attempt)); };
        let completion = prepare_completion(job, report)?;
        let message_id = required(&message, "messageId")?;
        let mut matched_ids = vec![message_id];
        for held in messages {
            if message_result(held, seat).is_some() {
                matched_ids.push(required(held, "messageId")?);
            }
        }
        let mut acted = acted_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        acted.extend(matched_ids);
        // 보고서를 저장한 뒤 확인 응답이 끊겨도 이미 받은 결과를 실패로 덮지 않는다.
        if let Err(failure) = acknowledge(client, &mut acted) {
            eprintln!("zo ledger report stored; delivery acknowledgement pending: {failure}");
        }
        completion
    } else if ended {
        prepare_completion(job, Report { status: "failed", result: None, structured: None,
            failure: Some("the ledger attempt ended without a recoverable worker_done report".into()) })?
    } else {
        return Ok((None, latest_attempt));
    };
    Ok((Some(completion), latest_attempt))
}

/// How long the watch waits between two reads of the ledger that answered.
const WATCH_PAUSE: Duration = Duration::from_millis(500);

/// The longest the watch waits between two tries while the ledger does not answer. The wait doubles from
/// [`WATCH_PAUSE`] with each failed read in a row (1 s, 2 s, 4 s), so a window that cannot answer is asked less often.
const WATCH_BACKOFF_CAP: Duration = Duration::from_secs(4);

/// How long the ledger may stay unreadable before the watch gives up on the worker's report — and leaves the worker
/// running. Basis: in run-193637 (2026-12-19, load average up to 138 on 12 cores) three working workers were stopped
/// for one failed read of the ledger each, and the window answered again within minutes (t-197407); ten minutes
/// outlasts that. A window that never answers again still ends the watch, with the worker's ids in the failure.
const LEDGER_UNREADABLE_BOUND: Duration = Duration::from_secs(600);

/// The wait after the `failed`th failed read in a row.
fn backoff(failed: u32) -> Duration {
    WATCH_PAUSE.saturating_mul(1 << failed.min(8)).min(WATCH_BACKOFF_CAP)
}

/// What the main model reads when the ledger stayed unreadable for the whole bound: the worker was not stopped, and
/// where its report is.
fn left_running(seat: &Seat, last: &ToolError, unreadable_for: Duration) -> String {
    format!(
        "ledger worker {w} (task {t}, dispatch {d}, run {r}) was left running: the ledger could not be read for {secs} seconds, so the Agent tool stopped waiting for its report. It did not stop the worker, and the worker may have reported since. Read its report with `zerocode-orc check` or `zerocode-orc dispatch-show --task {t}`. The last read failed with: {last}",
        w = seat.worker, t = seat.task, d = seat.dispatch, r = seat.run, secs = unreadable_for.as_secs(), last = last.to_string().trim(),
    )
}

/// Watches the worker until it reports, dies, or the parent ends it. The worker is stopped on a decision — the parent's
/// cancel signal or time budget, or a quota wall the window reports (in [`collect_report`]) — and never because a read
/// of the ledger failed: that is the watch's failure, not the worker's (run-193637, t-197407). The watch asks again
/// after a longer wait each time, and when the ledger stays unreadable for [`LEDGER_UNREADABLE_BOUND`] it gives up on
/// the report and leaves the worker running.
fn watch(client: &Client, seat: &Seat, job: &AgentJob) {
    watch_within(client, seat, job, LEDGER_UNREADABLE_BOUND);
}

/// [`watch`] with the bound on an unreadable ledger given, which the tests shorten.
fn watch_within(client: &Client, seat: &Seat, job: &AgentJob, unreadable_bound: Duration) {
    static ACTED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let acted_lock = ACTED.get_or_init(|| Mutex::new(HashSet::new()));
    let began = Instant::now();
    let mut next_probe = began;
    let mut heard = Heard::default();
    // The reads that failed in a row: when the first did, and how many there were.
    let mut unreadable: Option<(Instant, u32)> = None;
    loop {
        let ended = if job.cancel_signal.is_aborted() { Some(("stopped", "parent cancelled the ledger worker")) }
            else if job.time_budget.is_some_and(|budget| began.elapsed() >= budget) { Some(("failed", "ledger worker timed out")) } else { None };
        if let Some((status, reason)) = ended {
            // What the worker reported before this look is taken: then it is done, and nobody stopped it.
            next_probe = began;
            if let Ok((Some(completion), _)) = collect_report(client, seat, job, acted_lock, &mut next_probe) {
                notify(job, completion);
                return;
            }
            let failure = stop(client, seat, reason).err().map_or_else(|| reason.to_owned(), |e| format!("{reason}; worker-stop failed: {e}"));
            fail(job, status, &failure);
            return;
        }
        match collect_report(client, seat, job, acted_lock, &mut next_probe) {
            Ok((Some(completion), _)) => { notify(job, completion); return; },
            Err(failure) => {
                let (since, failed) = unreadable.get_or_insert_with(|| (Instant::now(), 0));
                *failed += 1;
                let unreadable_for = since.elapsed();
                if unreadable_for >= unreadable_bound {
                    fail(job, "failed", &left_running(seat, &failure, unreadable_for));
                    return;
                }
                std::thread::sleep(backoff(*failed));
            }
            Ok((None, attempt)) => {
                unreadable = None;
                if let Some(attempt) = attempt.as_ref() {
                    heed_stops_from_attempt(attempt, client, seat, &job.manifest, &mut heard);
                }
                std::thread::sleep(WATCH_PAUSE);
            }
        }
    }
}

pub(crate) fn steer(seat: &Seat, text: &str) -> Result<(), ToolError> {
    let door = availability::current().map_err(|why| error(format!("ledger launch unavailable: {why}")))?;
    let client = Client { program: door.program, run: Some(seat.run.clone()) };
    let body = TextFile::new(text)?;
    client.change(&["send", "--to", &zerocode_core::orchestration::worker_address(&seat.worker), "--type", "status", "--body-file", body.path()?], &format!("zo-steer-{}", super::make_agent_id())).map(|_| ())
}

#[cfg(test)]
mod tests;
