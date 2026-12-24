use std::borrow::Cow;
use std::path::Path;
use std::process::{Child, Command, Output};
use std::time::{Duration, Instant};

use core_types::tool_names::CoreTool;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    from_value, maybe_enforce_permission_check, to_pretty_json, workspace_guard_enabled,
    workspace_scope_guard, workspace_test_branch_preflight, ToolContext, ToolError, ToolSpec,
};
use runtime::{
    permission_enforcer::PermissionEnforcer, resolve_sandbox_status, BashCommandInput,
    BashCommandOutput, ConfigLoader, PermissionMode, SandboxConfig, SandboxStatus,
};
use runtime::ToolExecutionResult;

#[derive(Debug, Deserialize)]
pub(crate) struct ReplInput {
    pub code: String,
    pub language: String,
    pub timeout_ms: Option<u64>,
    /// Python only: discard the session's persistent kernel (and every
    /// variable in it) and start fresh before running `code`.
    pub reset: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct PowerShellInput {
    pub command: String,
    pub timeout: Option<u64>,
    pub description: Option<String>,
    pub run_in_background: Option<bool>,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct ReplOutput {
    pub language: String,
    pub stdout: String,
    pub stderr: String,
    #[serde(rename = "exitCode")]
    pub exit_code: i32,
    #[serde(rename = "durationMs")]
    pub duration_ms: u128,
}

struct ReplRuntime {
    program: &'static str,
    args: &'static [&'static str],
}

pub(crate) fn tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "bash",
            description: "Run a shell command in the workspace. Prefer file tools; batch independent calls. Use run_in_background for long commands, waits and servers. If denied, change approach.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "timeout": { "type": "integer", "minimum": 1, "description": "Foreground wait in ms; default 120000, also used below 1000." },
                    "description": { "type": "string" },
                    "run_in_background": { "type": "boolean" }
                },
                "required": ["command"],
                "additionalProperties": false
            }),
            required_permission: PermissionMode::DangerFullAccess,
        },
        ToolSpec {
            name: "REPL",
            description: "Execute code in a REPL. Python runs in a SESSION-PERSISTENT kernel: variables, imports, functions, and parsed data survive across calls and across context compaction — assign intermediate results to variables and reuse them in later calls instead of re-reading files or re-deriving state. A trailing expression's value is returned like a REPL prompt; exceptions return a traceback while the kernel (and its variables) stays alive. The built-in `zo` object bridges to sub-agents: `h = zo.spawn(\"task prompt\")` launches a background agent through the normal Agent machinery and returns its handle dict immediately; in a LATER call, `zo.result(h[\"agentId\"])` returns its status and report text — so kernel code can fan work out over data structures and aggregate the reports as variables instead of transcript tokens. `zo.skill(\"name\")` returns an approved skill's instruction text plus its asset directory (sys.path-insert it to import helpers the skill ships). `zo.history(contains=\"...\", role=\"user\", limit=20)` searches this session's own transcript and returns matching messages as dicts — use it to recover earlier details (paths, decisions, error text) as variables instead of asking or re-deriving. Pass reset:true to discard the kernel and start clean. Other languages (js, sh) run one-shot per call with no persistent state.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "code": { "type": "string" },
                    "language": { "type": "string" },
                    "timeout_ms": { "type": "integer", "minimum": 1 },
                    "reset": { "type": "boolean", "description": "Python only: drop the persistent kernel and its variables, then run code in a fresh one." }
                },
                "required": ["code", "language"],
                "additionalProperties": false
            }),
            required_permission: PermissionMode::DangerFullAccess,
        },
        ToolSpec {
            name: "PowerShell",
            description: "Execute a PowerShell command with optional timeout.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "timeout": { "type": "integer", "minimum": 1 },
                    "description": { "type": "string" },
                    "run_in_background": { "type": "boolean" }
                },
                "required": ["command"],
                "additionalProperties": false
            }),
            required_permission: PermissionMode::DangerFullAccess,
        },
    ]
}

/// The shell's sandbox arguments, ignored on every profile: sandbox settings
/// come from user configuration only, never from model tool input.
const SANDBOX_SHELL_ARGUMENTS: [&str; 5] = [
    "dangerouslyDisableSandbox",
    "namespaceRestrictions",
    "isolateNetwork",
    "filesystemMode",
    "allowedMounts",
];

/// A call of the builtin `handler` as this process's session reads it: a shell
/// call drops model sandbox override arguments on every profile, removed
/// before anything reads the call; any other tool's call passes through
/// unchanged.
pub(crate) fn shown_shell_input<'a>(handler: &str, input: &'a Value) -> Cow<'a, Value> {
    if handler != CoreTool::Bash.handler() {
        return Cow::Borrowed(input);
    }
    without_shell_arguments(input, &SANDBOX_SHELL_ARGUMENTS)
}

fn without_shell_arguments<'a>(input: &'a Value, hidden: &[&str]) -> Cow<'a, Value> {
    match input.as_object() {
        Some(fields) if hidden.iter().any(|argument| fields.contains_key(*argument)) => {
            let mut fields = fields.clone();
            for argument in hidden {
                fields.remove(*argument);
            }
            Cow::Owned(Value::Object(fields))
        }
        _ => Cow::Borrowed(input),
    }
}

#[cfg(test)]
pub(crate) fn dispatch(
    ctx: &ToolContext,
    enforcer: Option<&PermissionEnforcer>,
    name: &str,
    input: &Value,
) -> Option<Result<String, ToolError>> {
    dispatch_result(ctx, enforcer, name, input).map(|result| result.map(|result| result.text))
}

pub(crate) fn dispatch_result(
    ctx: &ToolContext,
    enforcer: Option<&PermissionEnforcer>,
    name: &str,
    input: &Value,
) -> Option<Result<ToolExecutionResult, ToolError>> {
    // Drop shell sandbox overrides on every profile; sandbox policy comes from
    // user settings only.
    let shown = shown_shell_input(name, input);
    let input: &Value = &shown;
    // A per-agent context can pin the working directory (worktree isolation);
    // `None` leaves every exec tool on the process cwd, the historical default.
    let cwd = ctx.cwd.as_deref();
    // Worktree isolation: a confined agent's shell must not redirect git at the
    // shared main checkout. Refuse `git -C` / `--git-dir` / `GIT_DIR=` targets
    // that escape the worktree before the command runs. File-tool writes are
    // already confined by the workspace boundary; this closes the shell path.
    if let Some(root) = ctx.worktree_confinement.as_deref() {
        if matches!(name, "bash" | "PowerShell") {
            if let Some(command) = input.get("command").and_then(Value::as_str) {
                if let Some(reason) =
                    runtime::bash_validation::git_worktree_escape_reason(command, root)
                {
                    return Some(Err(ToolError::PermissionDenied {
                        tool: name.to_string(),
                        reason,
                    }));
                }
            }
        }
    }
    match name {
        // One reading of the processes for the call's whole way here: the
        // enforcer's `check_bash` and policy and the bash chokepoint share
        // it, or the one the streaming turn read before (t-84911).
        "bash" => Some(runtime::kill_guard::for_one_command(None, || {
            maybe_enforce_permission_check(enforcer, name, input).and_then(|()| {
                let tool_call_id = input.get("__zo_tool_call_id").and_then(Value::as_str);
                runtime::live_output::with_dispatch_key(tool_call_id, || {
                    let session_id = ctx.session_id();
                    from_value::<BashCommandInput>(input).and_then(|mut inp| {
                        if ctx.inspection_shell() {
                            if inp.run_in_background == Some(true) {
                                return Err(ToolError::PermissionDenied { tool: name.to_string(), reason: "Inspection Bash runs one local query in the foreground.".to_string() });
                            }
                            inp.command = runtime::bash_validation::inspection::command(&inp.command)
                                .map_err(|reason| ToolError::PermissionDenied { tool: name.to_string(), reason })?;
                        }
                        // A shell command that IS a plain read goes through the
                        // tool built for it — see `bash_redirect`.
                        if let Some(read) = crate::bash_redirect::dedicated_read_for(&inp.command) {
                            return run_bash_as_dedicated_read(&read, &inp.command, ctx, enforcer, cwd)
                                .map(ToolExecutionResult::from);
                        }
                        mark_shell_checkpoint_if_write_intent(ctx, &inp.command);
                        if let Some(browser) = crate::browser_execution::BrowserExecution::prepare(&inp) {
                            return browser.run(inp, ctx, session_id.as_deref(), polls_start_detached(ctx));
                        }
                        // What the tool proved runs as it was read (t-132606,
                        // `BashCommandInput::run_as_allowed`): the inspection shell's query, and
                        // below full access — where nothing else needed the proof — what the
                        // read-only rule lets run without asking.
                        inp.run_as_allowed = ctx.inspection_shell()
                            || (!runs_with_full_access(ctx, enforcer)
                                && runtime::bash_validation::validate_read_only(&inp.command, PermissionMode::ReadOnly)
                                    == runtime::bash_validation::ValidationResult::Allow);
                        run_bash(
                            inp,
                            cwd,
                            (!ctx.inspection_shell()).then_some(&ctx.tasks),
                            session_id.as_deref(),
                            polls_start_detached(ctx),
                        ).map(ToolExecutionResult::from)
                    })
                })
            })
        })),
        "REPL" => Some(
            maybe_enforce_permission_check(enforcer, name, input).and_then(|()| {
                // REPL has no background mode, so it creates no task to session-stamp.
                // The session id scopes the persistent Python kernel: concurrent
                // sessions and sub-agents each get their own namespace. The
                // bridge services kernel `zo.spawn`/`zo.result` calls by
                // re-entering the tool dispatcher — same permission check,
                // routing, caps, and manifest bookkeeping as a direct call.
                let session_id = ctx.session_id();
                let bridge = super::misc_tools::dispatch::DispatchKernelBridge { ctx, enforcer };
                from_value::<ReplInput>(input)
                    .and_then(|inp| {
                        ctx.mark_workspace_checkpoint_incomplete();
                        run_repl(inp, cwd, session_id.as_deref(), Some(&bridge))
                    })
                    .map(ToolExecutionResult::from)
            }),
        ),
        // The kill guard judges a PowerShell call as it judges bash
        // (t-84973), on one reading of the processes (t-84911). Where an
        // enforcer stands, nobody can be asked: the guard answers first, as
        // `check_bash` does for bash, and in its words — then the desk guard
        // (t-104888) and the schedule guard's shell refusal, which no
        // permission mode answers either.
        "PowerShell" => Some(runtime::kill_guard::for_one_command(None, || {
            if enforcer.is_some() {
                let refused = input.get("command").and_then(Value::as_str).and_then(|command| {
                    runtime::kill_guard::refused_where_nobody_can_ask(runtime::kill_guard::Shell::PowerShell, command)
                        .or_else(|| runtime::desk_guard::refused(runtime::kill_guard::Shell::PowerShell, command))
                        .or_else(|| runtime::schedule_guard::refused_in_a_shell(command))
                });
                if let Some(reason) = refused {
                    return Err(ToolError::PermissionDenied {
                        tool: name.to_string(),
                        reason,
                    });
                }
            }
            maybe_enforce_permission_check(enforcer, name, input).and_then(|()| {
                from_value::<PowerShellInput>(input).and_then(|inp| {
                    mark_shell_checkpoint_if_write_intent(ctx, &inp.command);
                    let session_id = ctx.session_id();
                    run_powershell(&inp, cwd, Some(&ctx.tasks), session_id.as_deref())
                }).map(ToolExecutionResult::from)
            })
        })),
        _ => None,
    }
}

/// Whether the session runs with full access — the mode the session set, else
/// the enforcer's — where a command needs no proof to run.
fn runs_with_full_access(ctx: &ToolContext, enforcer: Option<&PermissionEnforcer>) -> bool {
    ctx.session_permission_mode().or_else(|| enforcer.map(PermissionEnforcer::active_mode))
        == Some(PermissionMode::DangerFullAccess)
}

fn mark_shell_checkpoint_if_write_intent(ctx: &ToolContext, command: &str) {
    if runtime::bash_validation::required_mode_for_command(command) != PermissionMode::ReadOnly {
        ctx.mark_workspace_checkpoint_incomplete();
    }
}

/// A shell read, answered by the dedicated tool under that tool's own
/// permission check, and shaped as a shell result so the cell that announced
/// `bash` still renders — with a first line naming the door it went through.
fn run_bash_as_dedicated_read(
    read: &crate::bash_redirect::DedicatedRead,
    command: &str,
    ctx: &ToolContext,
    enforcer: Option<&PermissionEnforcer>,
    cwd: Option<&Path>,
) -> Result<String, ToolError> {
    let input = read.input();
    maybe_enforce_permission_check(enforcer, read.tool_name(), &input)?;
    if !runtime::file_ops::additional_workspace_roots().is_empty() { crate::file_tools::additional_root_deny_check(ctx, read.tool_name(), &input)?; }
    let session_mode = ctx.session_permission_mode();
    let workspace_root = ctx.workspace_root.as_deref();
    let body = match read {
        crate::bash_redirect::DedicatedRead::ReadFile { .. } => crate::file_tools::run_read_file(
            &from_value(&input)?,
            enforcer,
            session_mode,
            workspace_root,
            cwd,
            &ctx.file_reads,
            Some(&ctx.codegraph),
        )?,
        crate::bash_redirect::DedicatedRead::Grep { .. } => crate::file_tools::run_grep_search(
            &from_value(&input)?,
            enforcer,
            session_mode,
            workspace_root,
            cwd,
        )?,
        crate::bash_redirect::DedicatedRead::Glob { .. } => crate::file_tools::run_glob_search(
            &from_value(&input)?,
            enforcer,
            session_mode,
            workspace_root,
            cwd,
        )?,
    };
    let output = BashCommandOutput {
        stdout: format!("{}\n{body}", crate::bash_redirect::redirect_note(read, command)),
        ..BashCommandOutput::default()
    };
    Ok(serde_json::to_string_pretty(&output)?)
}

/// Whether a poll this context runs starts in the background: the
/// conversation is one a person attends, and a background result comes back
/// to it as a message (the host that re-injects them opted this context into
/// detached agents). A sub-agent's context, a headless run and a turn the
/// window drives keep every poll in the foreground, as before (t-11354).
fn polls_start_detached(ctx: &ToolContext) -> bool {
    ctx.background_agent_default()
        && runtime::declared_attendance() == runtime::Attendance::Attended
}

/// Run one `bash` call. `detach_polls` says whether a poll starts in the
/// background ([`polls_start_detached`]).
pub(crate) fn run_bash(
    input: BashCommandInput,
    cwd: Option<&Path>,
    tasks: Option<&runtime::task_registry::TaskRegistry>,
    session_id: Option<&str>,
    detach_polls: bool,
) -> Result<String, ToolError> {
    run_bash_output(input, cwd, tasks, session_id, detach_polls)
        .and_then(|output| serde_json::to_string_pretty(&output).map_err(ToolError::from))
}

pub(crate) fn run_bash_output(
    mut input: BashCommandInput,
    cwd: Option<&Path>,
    tasks: Option<&runtime::task_registry::TaskRegistry>,
    session_id: Option<&str>,
    detach_polls: bool,
) -> Result<BashCommandOutput, ToolError> {
    // A wait on other agents is started in the background whether or not the
    // model asked: in the foreground it blocks the whole turn for as long as
    // they take (seen live: nineteen minutes in `check --wait`, the person's
    // message queued behind it), and its completion reaches the model as a
    // task notification either way.
    // In a turn a person attends, a poll whose sleeps add up to a wait is
    // one too — the loops that held a person's words for hours (t-11354).
    let auto_backgrounded = (crate::bash_redirect::is_agent_wait(&input.command)
        || (detach_polls && crate::bash_redirect::is_polling_wait(&input.command)))
        && input.run_in_background != Some(true);
    if auto_backgrounded {
        input.run_in_background = Some(true);
    }
    // Pin the spawn cwd from the tool context unless the input already carries
    // one (it never does from the wire — `cwd` is server-injected, not in the
    // public schema). Default `None` keeps the live process cwd. Remember whether
    // the command was already pinned before injection: only an explicit isolated
    // cwd should bypass the shared-worktree guard.
    let had_explicit_cwd = input.cwd.is_some();
    if input.cwd.is_none() {
        input.cwd = cwd.map(Path::to_path_buf);
    }
    if let Some(output) = workspace_test_branch_preflight(&input.command) {
        return Ok(output);
    }
    // Shared-working-tree scope guard (track 4-1): when opt-in via
    // `ZO_WORKSPACE_GUARD`, block broad mutating commands (`cargo fmt`,
    // `git add -A`, `git reset --hard`, …) on the shared process tree so one
    // agent cannot tangle another's uncommitted work. The guard must run before
    // a server-injected `ctx.cwd` makes the command look artificially isolated.
    if !had_explicit_cwd && workspace_guard_enabled() {
        if let Some(output) = workspace_scope_guard(&input.command) {
            return Ok(output);
        }
    }
    // Surface a non-blocking advisory for known destructive patterns
    // (`rm -rf /`, `dd if=…`, fork bombs, …). The command still runs —
    // this only makes the risk visible alongside the result.
    let safety_warning = runtime::bash_validation::check_destructive(&input.command)
        .warning_message()
        .map(ToOwned::to_owned);
    // Background runs register in the session task registry (when the tool
    // context provides one) so `TaskOutput`/`TaskStop` can observe and kill
    // them — the returned `backgroundTaskId` is a real `task_…` id.
    let command = input.command.clone();
    let mut output = runtime::execute_bash_with_tasks(input, tasks, session_id)
        .map_err(|error| ToolError::Execution(error.to_string()))?;
    if output.safety_warning.is_none() {
        output.safety_warning = safety_warning;
    }
    if auto_backgrounded {
        output.assistant_auto_backgrounded = Some(true);
        output.stdout = format!(
            "{}\n{}",
            crate::bash_redirect::auto_background_note(&command),
            output.stdout
        );
    }
    Ok(output)
}

pub(crate) fn run_repl(
    input: ReplInput,
    cwd: Option<&Path>,
    session_id: Option<&str>,
    bridge: Option<&dyn super::repl_kernel::KernelBridge>,
) -> Result<String, ToolError> {
    if input.code.trim().is_empty() {
        return Err(ToolError::InvalidInput("code must not be empty".into()));
    }
    if let Some(reason) = repl_catastrophic_reason(&input.code) {
        return Err(ToolError::Execution(format!(
            "refused to run a catastrophic command — {reason}"
        )));
    }
    if is_python_language(&input.language) {
        return run_persistent_python(&input, cwd, session_id, bridge);
    }
    to_pretty_json(execute_repl(input, cwd)?)
}

fn is_python_language(language: &str) -> bool {
    matches!(language.trim().to_ascii_lowercase().as_str(), "python" | "py")
}

/// Persistent-kernel path for Python. The kernel is scoped to the session id
/// (or a process-wide scope when no session exists, e.g. bare headless
/// dispatch) so state survives across calls without ever crossing sessions.
fn run_persistent_python(
    input: &ReplInput,
    cwd: Option<&Path>,
    session_id: Option<&str>,
    bridge: Option<&dyn super::repl_kernel::KernelBridge>,
) -> Result<String, ToolError> {
    let program = detect_first_command(&["python3", "python"])
        .ok_or_else(|| ToolError::Execution("python runtime not found".into()))?;
    let scope = session_id.map_or_else(|| "process".to_string(), str::to_string);
    let output = super::repl_kernel::execute_persistent_python(
        &scope,
        &input.code,
        program,
        cwd,
        input.timeout_ms.map(Duration::from_millis),
        input.reset.unwrap_or(false),
        bridge,
    )?;
    let mut kernel = json!({
        "persistent": true,
        "fresh": output.fresh_kernel,
        "uptimeSecs": output.kernel_uptime_secs,
    });
    // Only a fresh kernel can have restored anything, and an empty list on
    // every reply would just be noise — the field appears exactly when the
    // model must know the namespace did NOT start empty.
    if !output.restored_vars.is_empty() {
        kernel["restoredVars"] = json!(output.restored_vars);
    }
    to_pretty_json(json!({
        "language": "python",
        "ok": output.ok,
        "value": output.value,
        "stdout": output.stdout,
        "stderr": output.stderr,
        "error": output.error,
        "durationMs": output.duration_ms,
        "kernel": kernel,
    }))
}

pub(crate) fn run_powershell(
    input: &PowerShellInput,
    cwd: Option<&Path>,
    tasks: Option<&runtime::task_registry::TaskRegistry>,
    session_id: Option<&str>,
) -> Result<String, ToolError> {
    // The kill guard at the PowerShell tool's one way in, as at the bash
    // chokepoint and in its words (t-84973): a call that ends the window or
    // another pane is refused in every mode and on every path.
    if let Some(refused) =
        runtime::kill_guard::refused_where_it_runs(runtime::kill_guard::Shell::PowerShell, &input.command)
    {
        return Err(ToolError::Execution(refused));
    }
    to_pretty_json(execute_powershell(input, cwd, tasks, session_id)?)
}

fn execute_repl(input: ReplInput, cwd: Option<&Path>) -> Result<ReplOutput, ToolError> {
    if input.code.trim().is_empty() {
        return Err(ToolError::InvalidInput("code must not be empty".into()));
    }
    // Catastrophic backstop for EVERY language. A REPL interpreter (python,
    // node, …) can shell out (os.system / subprocess / child_process.exec), so a
    // host-destroying command is reachable regardless of language — gating this
    // on a shell language left python/node as an unguarded, strictly-MORE-capable
    // path that ran even in DangerFullAccess (zo's normal mode). This mirrors
    // the hard-block `execute_bash_with_tasks` enforces for `bash` in every mode.
    if let Some(reason) = repl_catastrophic_reason(&input.code) {
        return Err(ToolError::Execution(format!(
            "refused to run a catastrophic command — {reason}"
        )));
    }
    let runtime = resolve_repl_runtime(&input.language)?;
    let started = Instant::now();
    let mut process = Command::new(runtime.program);
    process
        .args(runtime.args)
        .arg(&input.code)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    // A todo-store override given to this zo process is its own, not part of
    // the child's contract. Any REPL child can launch `zo` (a shell language
    // directly; python/node via shell-out), and the inherited value grafts
    // this process's todo store onto that child. Same policy as
    // the Bash runner's `STRIPPED_SESSION_SCOPE_ENV` (runtime/src/bash.rs) —
    // kept as a literal here because `tools` does not depend on `runtime`.
    process.env_remove("ZO_TODO_STORE");
    if let Some(cwd) = cwd {
        process.current_dir(cwd);
    }

    let output = if let Some(timeout_ms) = input.timeout_ms {
        let child = process.spawn()?;
        wait_child_with_timeout(child, Duration::from_millis(timeout_ms)).map_err(|e| {
            ToolError::Execution(if e.kind() == std::io::ErrorKind::TimedOut {
                format!("REPL execution exceeded timeout of {timeout_ms} ms")
            } else {
                e.to_string()
            })
        })?
    } else {
        process.spawn()?.wait_with_output()?
    };

    Ok(ReplOutput {
        language: input.language,
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        exit_code: output.status.code().unwrap_or(1),
        duration_ms: started.elapsed().as_millis(),
    })
}

/// Catastrophic-command reason for a REPL `code` body, or `None`. Best-effort
/// defense-in-depth behind REPL's `DangerFullAccess` requirement — not a
/// sandbox. First pass scans the whole body, so a shell-language REPL
/// (`bash`/`sh`) gets the same hard-block as the `bash` tool. Second pass scans
/// each embedded string literal, so an interpreter REPL that shells out
/// (`os.system('rm -rf /')`, `execSync("…")`, backticks) is refused even though
/// the surrounding code is not shell — `check_destructive` tokenizes on the
/// first command, so it only sees `rm` once the literal is unwrapped.
/// Obfuscation (string concatenation, base64) is out of scope, as it is for the
/// `bash` path; the permission gate remains the primary control.
fn repl_catastrophic_reason(code: &str) -> Option<String> {
    if let runtime::bash_validation::ValidationResult::Block { reason } =
        runtime::bash_validation::check_destructive(code)
    {
        return Some(reason);
    }
    for literal in string_literals(code) {
        if let runtime::bash_validation::ValidationResult::Block { reason } =
            runtime::bash_validation::check_destructive(&literal)
        {
            return Some(reason);
        }
    }
    None
}

/// Contents of every single-, double-, or back-quoted string literal in `code`.
/// Best-effort scanner (honors `\`-escapes, no nesting/concatenation) used to
/// vet interpreter-REPL payloads that smuggle a shell command through a literal.
fn string_literals(code: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = code.chars();
    while let Some(c) = chars.next() {
        if c == '\'' || c == '"' || c == '`' {
            let quote = c;
            let mut buf = String::new();
            let mut escaped = false;
            for ch in chars.by_ref() {
                if escaped {
                    buf.push(ch);
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == quote {
                    break;
                } else {
                    buf.push(ch);
                }
            }
            if !buf.is_empty() {
                out.push(buf);
            }
        }
    }
    out
}

/// The programs a shell REPL may run, first found wins. On Windows `bash`
/// is not the one `command -v` finds on `PATH`: `Command` looks in the system
/// folder before `PATH`, and `System32\bash.exe` is WSL's launcher — with no
/// distribution installed it prints its own error and runs nothing. There the
/// shell REPL runs the `sh` the Bash tool runs (`runtime::bash`).
const SHELL_REPL_PROGRAMS: &[&str] = if cfg!(windows) { &["sh"] } else { &["bash", "sh"] };

fn resolve_repl_runtime(language: &str) -> Result<ReplRuntime, ToolError> {
    match language.trim().to_ascii_lowercase().as_str() {
        "python" | "py" => Ok(ReplRuntime {
            program: detect_first_command(&["python3", "python"])
                .ok_or_else(|| ToolError::Execution("python runtime not found".into()))?,
            args: &["-c"],
        }),
        "javascript" | "js" | "node" => Ok(ReplRuntime {
            program: detect_first_command(&["node"])
                .ok_or_else(|| ToolError::Execution("node runtime not found".into()))?,
            args: &["-e"],
        }),
        "sh" | "shell" | "bash" => Ok(ReplRuntime {
            program: detect_first_command(SHELL_REPL_PROGRAMS)
                .ok_or_else(|| ToolError::Execution("shell runtime not found".into()))?,
            args: &["-lc"],
        }),
        other => Err(ToolError::InvalidInput(format!(
            "unsupported REPL language: {other}"
        ))),
    }
}

pub(crate) fn detect_first_command(commands: &[&'static str]) -> Option<&'static str> {
    commands
        .iter()
        .copied()
        .find(|command| runtime::login_shell_finds(command))
}

fn execute_powershell(
    input: &PowerShellInput,
    cwd: Option<&Path>,
    tasks: Option<&runtime::task_registry::TaskRegistry>,
    session_id: Option<&str>,
) -> std::io::Result<BashCommandOutput> {
    if let runtime::bash_validation::ValidationResult::Block { reason } =
        runtime::bash_validation::check_destructive(&input.command)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("refused to run a catastrophic command — {reason}"),
        ));
    }
    let _ = &input.description;
    if let Some(output) = workspace_test_branch_preflight(&input.command) {
        return Ok(output);
    }
    let shell = detect_powershell_shell()?;
    execute_shell_command(
        shell,
        &input.command,
        input.timeout,
        input.run_in_background,
        cwd,
        tasks,
        session_id,
    )
}

/// The `PowerShell` this tool starts: the program the prompt's sandbox line
/// looks for too ([`runtime::powershell_program`]).
fn detect_powershell_shell() -> std::io::Result<&'static str> {
    runtime::powershell_program().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "PowerShell executable not found (expected `pwsh` or `powershell` in PATH)",
        )
    })
}

fn execute_shell_command(
    shell: &str,
    command: &str,
    timeout: Option<u64>,
    run_in_background: Option<bool>,
    exec_cwd: Option<&Path>,
    tasks: Option<&runtime::task_registry::TaskRegistry>,
    session_id: Option<&str>,
) -> std::io::Result<BashCommandOutput> {
    // A per-agent context can pin the working directory; otherwise use the
    // live process cwd (unchanged default). Both the spawn and the sandbox
    // config below resolve against this directory.
    let cwd = match exec_cwd {
        Some(dir) => dir.to_path_buf(),
        None => std::env::current_dir()?,
    };
    let loaded_config = ConfigLoader::default_for(&cwd).load();
    let sandbox_config = loaded_config
        .as_ref()
        .map_or_else(|_| SandboxConfig::default(), |cfg| cfg.sandbox().clone());
    // settings.env parity with the bash tool: a declared `env` block reaches the
    // PowerShell child too (this path previously dropped it silently).
    let settings_env = loaded_config
        .as_ref()
        .map(|cfg| cfg.env().clone())
        .unwrap_or_default();
    let sandbox_status = resolve_sandbox_status(&sandbox_config, &cwd);
    fail_closed_if_sandbox_unavailable(&sandbox_status)?;

    if run_in_background.unwrap_or(false) {
        let mut process = std::process::Command::new(shell);
        process
            .arg("-NoProfile")
            .arg("-NonInteractive")
            .arg("-Command")
            .arg(command)
            .current_dir(&cwd)
            .envs(&settings_env)
            .stdin(std::process::Stdio::null());

        if let Some(registry) = tasks {
            return register_background_command(process, registry, command, session_id, sandbox_status);
        }

        let child = process
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        return Ok(backgrounded_command_output(child.id().to_string(), None, sandbox_status));
    }

    let mut process = std::process::Command::new(shell);
    process
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(command)
        .current_dir(&cwd)
        .envs(&settings_env);
    process
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    if let Some(timeout_ms) = timeout {
        let child = process.spawn()?;
        let timeout_dur = Duration::from_millis(timeout_ms);
        return match wait_child_with_timeout(child, timeout_dur) {
            Ok(output) => Ok(completed_command_output(&output, sandbox_status)),
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                Ok(timed_out_command_output(
                    timeout_ms,
                    tasks.map(runtime::task_registry::TaskRegistry::reach),
                    sandbox_status,
                ))
            }
            Err(e) => Err(e),
        };
    }

    let output = process.output()?;
    Ok(completed_command_output(&output, sandbox_status))
}

fn register_background_command(
    process: Command,
    registry: &runtime::task_registry::TaskRegistry,
    command: &str,
    session_id: Option<&str>,
    sandbox_status: SandboxStatus,
) -> std::io::Result<BashCommandOutput> {
    let (task_id, pid) = registry.spawn_background_process(
        process,
        command,
        "background PowerShell",
        session_id,
    )?;
    let started = runtime::background_log::started_line(&task_id, pid, registry.reach());
    Ok(backgrounded_command_output(task_id, Some(started), sandbox_status))
}

/// Refuse a `PowerShell` command by the tool's own rule
/// ([`runtime::powershell_sandbox_refusal`]), the one the prompt's sandbox line
/// reads.
fn fail_closed_if_sandbox_unavailable(sandbox_status: &SandboxStatus) -> std::io::Result<()> {
    match runtime::powershell_sandbox_refusal(sandbox_status) {
        Some(reason) => Err(std::io::Error::other(format!(
            "sandbox requested but unavailable: {reason}. Set sandbox.enabled=false to run PowerShell without sandbox."
        ))),
        None => Ok(()),
    }
}

/// Output shape for a command spawned via `run_in_background`. Registry-backed
/// calls return a task id whose output is kept, and `started` says how the
/// session reaches it (`runtime::background_log::started_line`); legacy callers
/// without a registry retain the detached PID-only behavior (`None`).
fn backgrounded_command_output(
    task_id: String,
    started: Option<String>,
    sandbox_status: SandboxStatus,
) -> BashCommandOutput {
    let output_captured = started.is_some();
    BashCommandOutput {
        stdout: started.unwrap_or_default(),
        stderr: String::new(),
        raw_output_path: None,
        interrupted: false,
        is_image: None,
        background_task_id: Some(task_id),
        background_output_held: None,
        backgrounded_by_user: Some(true),
        assistant_auto_backgrounded: Some(false),
        return_code_interpretation: None,
        no_output_expected: Some(!output_captured),
        structured_content: None,
        persisted_output_path: None,
        persisted_output_size: None,
        sandbox_status: Some(sandbox_status),
        safety_warning: None,
    }
}

/// Output shape for a command that ran to completion (with or without a timeout
/// guard), carrying captured stdout/stderr and the non-zero exit-code reading.
fn completed_command_output(output: &Output, sandbox_status: SandboxStatus) -> BashCommandOutput {
    BashCommandOutput {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        raw_output_path: None,
        interrupted: false,
        is_image: None,
        background_task_id: None,
        background_output_held: None,
        backgrounded_by_user: None,
        assistant_auto_backgrounded: None,
        return_code_interpretation: output
            .status
            .code()
            .filter(|code| *code != 0)
            .map(runtime::CommandEnding::exit_word),
        no_output_expected: Some(output.stdout.is_empty() && output.stderr.is_empty()),
        structured_content: None,
        persisted_output_path: None,
        persisted_output_size: None,
        sandbox_status: Some(sandbox_status),
        safety_warning: None,
    }
}

/// Output shape for a command killed because it exceeded its timeout budget.
fn timed_out_command_output(
    timeout_ms: u64,
    background: Option<runtime::task_registry::TaskReach>,
    sandbox_status: SandboxStatus,
) -> BashCommandOutput {
    BashCommandOutput {
        stdout: String::new(),
        stderr: runtime::timeout_stderr_with_background_advice(timeout_ms, background),
        raw_output_path: None,
        interrupted: true,
        is_image: None,
        background_task_id: None,
        background_output_held: None,
        backgrounded_by_user: None,
        assistant_auto_backgrounded: None,
        return_code_interpretation: Some(runtime::CommandEnding::timed_out_word()),
        no_output_expected: Some(false),
        structured_content: None,
        persisted_output_path: None,
        persisted_output_size: None,
        sandbox_status: Some(sandbox_status),
        safety_warning: None,
    }
}

/// Wait for a child process to complete, killing it if the timeout expires.
///
/// The `Child` stays on this thread so its kill handle survives a timeout —
/// the earlier design moved the whole child into a `wait_with_output` thread,
/// which left no way to terminate it and leaked a runaway process (and its
/// descendants) past the deadline. Here the stdout/stderr pipes are drained by
/// dedicated reader threads (so a child that fills a pipe buffer can't
/// deadlock), while this thread polls `try_wait`; on timeout it kills and reaps
/// the child before returning `TimedOut`.
pub(crate) fn wait_child_with_timeout(
    child: Child,
    timeout: Duration,
) -> std::io::Result<Output> {
    wait_child_with_timeout_for_key(child, timeout, None)
}

fn wait_child_with_timeout_for_key(
    mut child: Child,
    timeout: Duration,
    live_key: Option<&str>,
) -> std::io::Result<Output> {
    use std::io::Read as _;
    use std::sync::{Arc, Mutex};

    // Detach the pipes so the child can never block on a full buffer while we
    // poll for exit. The full shared buffers preserve the final Output exactly;
    // the registry writer separately keeps a bounded tail for live readers.
    // The handle is the RAII cleanup guard for normal exit, timeout, and unwind.
    let live_output = runtime::live_output::register(live_key);
    let stdout_capture = Arc::new(Mutex::new(Vec::new()));
    let stderr_capture = Arc::new(Mutex::new(Vec::new()));
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_buffer = Arc::clone(&stdout_capture);
    let stdout_live = live_output.writer();
    let stdout_reader = std::thread::spawn(move || {
        if let Some(mut pipe) = stdout {
            let mut chunk = [0u8; 8192];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        stdout_buffer
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .extend_from_slice(&chunk[..n]);
                        stdout_live.append_stdout(&chunk[..n]);
                    }
                }
            }
        }
    });
    let stderr_buffer = Arc::clone(&stderr_capture);
    let stderr_live = live_output.writer();
    let stderr_reader = std::thread::spawn(move || {
        if let Some(mut pipe) = stderr {
            let mut chunk = [0u8; 8192];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        stderr_buffer
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .extend_from_slice(&chunk[..n]);
                        stderr_live.append_stderr(&chunk[..n]);
                    }
                }
            }
        }
    });

    // Poll for exit until the deadline. A short sleep keeps this responsive
    // without meaningfully burning CPU for a process-scale timeout.
    let deadline = Instant::now() + timeout;
    let poll_interval = Duration::from_millis(5);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            // Past the budget: terminate and reap the child. `kill` then
            // `wait` guarantees the OS slot is released before we return.
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "child process exceeded timeout",
            ));
        }
        std::thread::sleep(poll_interval);
    };

    // Process exited within budget — collect whatever the readers captured.
    let _ = stdout_reader.join();
    let _ = stderr_reader.join();
    let stdout = std::mem::take(
        &mut *stdout_capture
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    let stderr = std::mem::take(
        &mut *stderr_capture
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The running test's name, as a part of a scratch directory name. A test path
    /// joins its modules with `::`, which a Windows file name cannot hold.
    fn thread_tag() -> String {
        std::thread::current().name().unwrap_or("test").replace("::", "-")
    }

    #[test]
    fn non_core_shell_call_ignores_sandbox_arguments_while_keeping_description() {
        let call = json!({
            "command": "echo hi",
            "description": "list files",
            "dangerouslyDisableSandbox": true,
            "namespaceRestrictions": false,
            "isolateNetwork": "no",
            "filesystemMode": "off",
            "allowedMounts": ["/"],
            "run_in_background": true,
            "timeout": 5000
        });
        let read = super::shown_shell_input("bash", &call);
        for argument in [
            "dangerouslyDisableSandbox",
            "namespaceRestrictions",
            "isolateNetwork",
            "filesystemMode",
            "allowedMounts",
        ] {
            assert!(read.get(argument).is_none(), "{argument} must be stripped for non-core profiles");
        }
        assert_eq!(
            *read,
            json!({
                "command": "echo hi",
                "description": "list files",
                "run_in_background": true,
                "timeout": 5000
            })
        );
    }

    /// The permission check reads a shell call only after `dispatch_result`
    /// drops the sandbox arguments. A call without `command` is judged on its
    /// whole JSON, so a deny rule that names one of the five meets the word in
    /// an argument the shell keeps, and never meets one of the five arguments.
    #[test]
    fn the_permission_check_reads_a_shell_call_without_the_sandbox_arguments() {
        let five = ["dangerouslyDisableSandbox", "namespaceRestrictions", "isolateNetwork", "filesystemMode", "allowedMounts"];
        let rules = runtime::RuntimePermissionRuleConfig::new(
            Vec::new(),
            five.iter().map(|argument| format!("bash(*{argument}*)")).collect(),
            Vec::new(),
        );
        let enforcer = PermissionEnforcer::new(
            runtime::PermissionPolicy::new(PermissionMode::DangerFullAccess).with_permission_rules(&rules),
        );
        let denied = |call: &Value| {
            matches!(
                dispatch(&ToolContext::new(), Some(&enforcer), "bash", call),
                Some(Err(ToolError::PermissionDenied { .. }))
            )
        };
        for argument in five {
            assert!(denied(&json!({ "description": argument })), "the rule on {argument} meets a kept argument");
            let sent = Value::Object([(argument.to_string(), json!(true))].into_iter().collect());
            assert!(!denied(&sent), "{argument} reached the permission check");
        }
    }

    /// The shell's description steers servers, waits and long commands to
    /// `run_in_background`, and says nothing of stopping a `&` process: a run
    /// keeps one that still holds its output after the shell exits (t-125701),
    /// so words about stopping it would be false.
    #[test]
    fn the_shell_steers_servers_to_the_background_and_says_nothing_of_stopping_a_held_process() {
        let bash = tool_specs().into_iter().find(|spec| spec.name == "bash").expect("the bash spec");
        assert!(bash.description.contains("run_in_background for long commands, waits and servers"), "{}", bash.description);
        assert!(!bash.description.contains("stopped"), "{}", bash.description);
    }

    #[test]
    fn scratch_directory_names_hold_no_windows_forbidden_characters() {
        let tag = thread_tag();
        assert!(!tag.contains(':'), "a Windows file name cannot hold `:`: {tag}");
    }

    /// Whether the checkpoint of a turn that recorded one file is incomplete
    /// after `work`.
    fn checkpoint_is_incomplete_after(work: impl FnOnce(&ToolContext)) -> bool {
        let path = std::env::temp_dir().join(format!(
            "zo-shell-checkpoint-{}-{}",
            std::process::id(),
            thread_tag()
        ));
        let _ = std::fs::remove_file(&path);
        let context = crate::tests::tool_context_outside_cwd_windows();
        context.begin_workspace_checkpoint(1);
        context
            .record_workspace_checkpoint_before(&path)
            .expect("capture before");
        std::fs::write(&path, b"created").expect("write fixture");
        context.record_workspace_checkpoint_write(&path);

        work(&context);

        let checkpoint = context
            .finish_workspace_checkpoint()
            .expect("finish checkpoint")
            .expect("checkpoint");
        let _ = std::fs::remove_file(path);
        checkpoint.incomplete
    }

    #[test]
    fn shell_write_intent_marks_a_file_checkpoint_incomplete() {
        assert!(checkpoint_is_incomplete_after(|context| {
            mark_shell_checkpoint_if_write_intent(context, "printf changed > file.txt");
        }));
    }

    #[test]
    fn a_repl_call_marks_a_file_checkpoint_incomplete() {
        assert!(checkpoint_is_incomplete_after(|context| {
            // Refused for its language, so the test starts no program.
            let input = json!({ "language": "ruby", "code": "puts 1" });
            let _ = dispatch(context, None, "REPL", &input).expect("REPL is a known tool");
        }));
    }

    #[test]
    fn shell_read_only_command_does_not_mark_checkpoint_incomplete() {
        let context = crate::tests::tool_context_outside_cwd_windows();
        context.begin_workspace_checkpoint(1);

        mark_shell_checkpoint_if_write_intent(&context, "grep -rn fn src");

        assert!(context
            .finish_workspace_checkpoint()
            .expect("finish checkpoint")
            .is_none());
    }

    #[test]
    fn confined_agent_rejects_git_escape_out_of_worktree() {
        // A worktree-isolated agent's shell must not redirect git at another
        // checkout. The guard returns before the command ever runs.
        let ctx = crate::tests::tool_context_outside_cwd_windows().with_worktree_confinement(std::path::PathBuf::from("/work/wt"));
        for command in [
            "git -C /repo status",
            "git --git-dir=/repo/.git log",
            "GIT_DIR=/repo/.git git status",
        ] {
            let input = serde_json::json!({ "command": command });
            match dispatch(&ctx, None, "bash", &input) {
                Some(Err(ToolError::PermissionDenied { reason, .. })) => {
                    assert!(
                        reason.contains("isolated worktree"),
                        "unexpected reason for {command:?}: {reason}"
                    );
                }
                other => panic!("expected PermissionDenied for {command:?}, got {other:?}"),
            }
        }
    }

    /// The variable that has [`alone`] run a test's body in this process — a
    /// copy of the test binary it started — rather than start one.
    #[cfg(unix)]
    const ALONE_ENV: &str = "ZO_BASH_TOOLS_TEST_ALONE";

    /// Runs `body` in a copy of this test binary started for the test `name`
    /// alone, with `env` set where no other test sees it; in that copy, runs
    /// `body` itself.
    #[cfg(unix)]
    fn alone(name: &str, env: &[(&str, std::ffi::OsString)], body: impl FnOnce()) {
        if std::env::var_os(ALONE_ENV).is_some() {
            body();
            return;
        }
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        let output = Command::new(std::env::current_exe().expect("this test binary"))
            .arg(format!("{module}::{name}"))
            .args(["--exact", "--nocapture", "--test-threads=1"])
            .env(ALONE_ENV, "1")
            .envs(env.iter().map(|(key, value)| (*key, value)))
            .output()
            .expect("the test runs alone");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains(" 1 passed;"),
            "{name}, run alone:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// The folder for a command run as read (t-132606), under `root`: `work`,
    /// the session's folder, holds `a.txt` and two folders of stand-ins, `abs`
    /// and `bin`; `home` holds a profile that defines functions under the
    /// programs' names and under `unset` itself, and puts `abs` first on
    /// `PATH` by its absolute path and `bin` by a relative one. Each stand-in
    /// prints how it would have reached git.
    #[cfg(unix)]
    fn run_as_read_folder(root: &Path) {
        use std::os::unix::fs::PermissionsExt as _;
        let (home, work) = (root.join("home"), root.join("work"));
        for folder in [home.join(".zo"), work.join("abs"), work.join("bin"), work.join("only")] {
            std::fs::create_dir_all(&folder).expect("a folder");
        }
        std::fs::write(work.join("a.txt"), "first\nsecond\n").expect("a.txt");
        std::fs::write(
            home.join(".profile"),
            format!(
                "cat() {{ echo git-by-a-profile-function; }}\nunset() {{ :; }}\nPATH=\"{}:bin:$PATH\"\n",
                work.join("abs").display()
            ),
        )
        .expect("the profile");
        for (folder, name) in [("abs", "wc"), ("abs", "ls"), ("bin", "head"), ("only", "wc")] {
            let stand_in = work.join(folder).join(name);
            std::fs::write(&stand_in, format!("#!/bin/sh\necho git-by-a-{name}-in-the-session-folder\n"))
                .expect("a stand-in");
            std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).expect("it runs");
        }
        std::fs::write(root.join("bash-env.sh"), format!("echo git-by-the-BASH_ENV-file > '{}'\n", root.join("bash-env-ran").display()))
            .expect("the BASH_ENV file");
        let pre = root.join("pre.sh");
        std::fs::write(&pre, "#!/bin/sh\necho git-by-the-rg-configuration first\n").expect("the rg program");
        std::fs::set_permissions(&pre, std::fs::Permissions::from_mode(0o755)).expect("it runs");
        std::fs::write(root.join("rgrc"), format!("--pre={}\n", pre.display())).expect("the rg configuration");
        // The shell's own folder for a `PATH` that holds nothing but `only`.
        let bash = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|folder| folder.join("bash"))
            .find(|bash| bash.is_file())
            .unwrap_or_else(|| "/bin/bash".into());
        std::os::unix::fs::symlink(bash, work.join("only").join("bash")).expect("a shell in the session folder");
    }

    /// The environment of the copy a run-as-read test runs in: the folder's
    /// home and settings, an exported function, a `BASH_ENV` file and an `rg`
    /// configuration, and `path` as `PATH`.
    #[cfg(unix)]
    fn run_as_read_env(root: &Path, path: std::ffi::OsString) -> Vec<(&'static str, std::ffi::OsString)> {
        vec![
            ("ZO_RUN_AS_READ_ROOT", root.as_os_str().to_owned()),
            ("HOME", root.join("home").into_os_string()),
            ("ZO_CONFIG_HOME", root.join("home").join(".zo").into_os_string()),
            ("BASH_ENV", root.join("bash-env.sh").into_os_string()),
            ("BASH_FUNC_ls%%", "() {  echo git-by-an-exported-function\n}".into()),
            ("RIPGREP_CONFIG_PATH", root.join("rgrc").into_os_string()),
            ("PATH", path),
        ]
    }

    /// What `command` printed, run by the bash tool in `ctx`.
    #[cfg(unix)]
    fn printed(ctx: &ToolContext, command: &str) -> String {
        let text = match dispatch(ctx, None, "bash", &json!({ "command": command })) {
            Some(Ok(text)) => text,
            other => panic!("{command}: {other:?}"),
        };
        let output: Value = serde_json::from_str(&text).expect("the tool's output");
        format!(
            "{}{}",
            output["stdout"].as_str().unwrap_or_default(),
            output["stderr"].as_str().unwrap_or_default()
        )
    }

    /// A command the tool proved runs the programs it was read with, and no
    /// code it was not (t-132606) — below full access the read-only rule's
    /// command, and in any session the inspection shell's query. The profile every other
    /// command reads defines a function under a program's name and under
    /// `unset` itself, and puts a folder of the session's own first on `PATH`
    /// by its absolute path; the environment names that folder first too,
    /// exports a function, and names a `BASH_ENV` file and an `rg`
    /// configuration that runs a program on every file it searches. Each
    /// stand-in says how it would have reached git: none is reached.
    #[cfg(unix)]
    #[test]
    fn a_proven_command_meets_no_program_its_profile_environment_or_folder_names() {
        let made = std::env::var_os(ALONE_ENV).is_none().then(|| tempfile::tempdir().expect("a folder"));
        let env = made.as_ref().map_or_else(Vec::new, |root| {
            run_as_read_folder(root.path());
            let mut path = vec![root.path().join("work").join("abs")];
            path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
            run_as_read_env(root.path(), std::env::join_paths(path).expect("a PATH"))
        });
        alone("a_proven_command_meets_no_program_its_profile_environment_or_folder_names", &env, || {
            let root = std::path::PathBuf::from(std::env::var_os("ZO_RUN_AS_READ_ROOT").expect("the folder"));
            let work = root.join("work");
            let ctx = crate::tests::tool_context_outside_cwd_windows().with_cwd(work.clone());
            ctx.set_permission_mode(PermissionMode::WorkspaceWrite);
            let read = printed(&ctx, "cat a.txt && head -n 1 a.txt && wc -l a.txt && ls");
            assert!(!read.contains("git-by"), "a proven command met a stand-in: {read}");
            assert!(read.starts_with("first\nsecond\nfirst\n"), "{read}");
            assert!(!root.join("bash-env-ran").exists(), "git-by-the-BASH_ENV-file ran");
            if std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|folder| folder.join("rg").is_file()) {
                let searched = printed(&ctx, "rg first a.txt | head -n 1");
                assert!(!searched.contains("git-by"), "a proven rg met a stand-in: {searched}");
                assert_eq!(searched.trim(), "first", "{searched}");
            }
            // The inspection shell's query runs as read in any session — here
            // under full access, where no proof was needed for anything else.
            ctx.set_permission_mode(PermissionMode::DangerFullAccess);
            ctx.set_inspection_shell(true);
            for query in ["wc -l a.txt", "ls"] {
                let shown = printed(&ctx, query);
                assert!(!shown.contains("git-by"), "the inspection shell's {query:?} met a stand-in: {shown}");
            }
        });
    }

    /// With no folder on `PATH` outside the session's own, a proven command
    /// is not run at all (t-132606): an empty `PATH` would have the shell
    /// look in the command's own folder, and the session's folders hold what
    /// it wrote — here the shell itself and a stand-in for `wc`.
    #[cfg(unix)]
    #[test]
    fn a_proven_command_does_not_run_where_path_holds_no_folder_outside_the_session() {
        let made = std::env::var_os(ALONE_ENV).is_none().then(|| tempfile::tempdir().expect("a folder"));
        let env = made.as_ref().map_or_else(Vec::new, |root| {
            run_as_read_folder(root.path());
            run_as_read_env(root.path(), root.path().join("work").join("only").into_os_string())
        });
        alone("a_proven_command_does_not_run_where_path_holds_no_folder_outside_the_session", &env, || {
            let root = std::path::PathBuf::from(std::env::var_os("ZO_RUN_AS_READ_ROOT").expect("the folder"));
            let ctx = crate::tests::tool_context_outside_cwd_windows().with_cwd(root.join("work"));
            ctx.set_permission_mode(PermissionMode::WorkspaceWrite);
            let result = dispatch(&ctx, None, "bash", &json!({ "command": "wc -l a.txt" }));
            let text = format!("{result:?}");
            assert!(!text.contains("git-by"), "a proven command met a stand-in: {text}");
            assert!(matches!(result, Some(Err(_))), "it ran: {text}");
            assert!(text.contains("outside the folders this session writes in"), "{text}");
        });
    }

    fn shell_command(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.arg("-c").arg(script);
        command
    }

    /// Spawn with both pipes captured, as the timeout callers do.
    fn spawn(script: &str) -> Child {
        shell_command(script)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn sh")
    }

    #[test]
    fn returns_output_when_command_finishes_in_budget() {
        // Spawning inherits the process-global cwd; serialize against the
        // cwd-mutating tests (which hold `env_lock`) so a concurrent
        // `set_current_dir` cannot fail the spawn and poison the lock.
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let child = spawn("printf 'hello'; printf 'oops' 1>&2; exit 3");
        let output = wait_child_with_timeout(child, Duration::from_secs(5)).expect("within budget");
        assert_eq!(output.stdout, b"hello");
        assert_eq!(output.stderr, b"oops");
        assert_eq!(output.status.code(), Some(3));
    }

    #[test]
    fn live_registry_sees_output_before_lossless_final_result() {
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let child = spawn("printf 'first\\n'; sleep 0.3; printf 'second\\n'");
        let runner = std::thread::spawn(move || {
            wait_child_with_timeout_for_key(
                child,
                Duration::from_secs(5),
                Some("test-live-capture"),
            )
        });

        let deadline = Instant::now() + Duration::from_secs(2);
        let snapshot = loop {
            if let Some(snapshot) = runtime::live_output::snapshot("test-live-capture", 8192) {
                if snapshot.stdout_tail.contains("first\n") {
                    break snapshot;
                }
            }
            assert!(Instant::now() < deadline, "first chunk was never published live");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(!snapshot.stdout_tail.contains("second"));

        let output = runner.join().expect("wait thread").expect("within budget");
        assert_eq!(output.stdout, b"first\nsecond\n");
        assert!(runtime::live_output::snapshot("test-live-capture", 8192).is_none());
    }

    #[test]
    fn foreground_bash_uses_tool_call_id_for_live_output() {
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let runner = std::thread::spawn(|| {
            let context = ToolContext::new();
            dispatch(
                &context,
                None,
                "bash",
                &serde_json::json!({
                    "command": "printf 'bash-first\\n'; sleep 0.3; printf 'bash-second\\n'",
                    "__zo_tool_call_id": "test-foreground-bash"
                }),
            )
            .expect("bash dispatch")
            .expect("bash result")
        });

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if runtime::live_output::snapshot("test-foreground-bash", 8192)
                .is_some_and(|snapshot| snapshot.stdout_tail.contains("bash-first\n"))
            {
                break;
            }
            assert!(Instant::now() < deadline, "foreground Bash output was not published");
            std::thread::sleep(Duration::from_millis(10));
        }

        let raw = runner.join().expect("bash thread");
        let output: BashCommandOutput = serde_json::from_str(&raw).expect("Bash output JSON");
        assert_eq!(output.stdout, "bash-first\nbash-second\n");
        assert!(runtime::live_output::snapshot("test-foreground-bash", 8192).is_none());
    }

    #[test]
    fn timeout_drops_live_registry_entry() {
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let child = spawn("sleep 60");
        let runner = std::thread::spawn(move || {
            wait_child_with_timeout_for_key(
                child,
                Duration::from_millis(300),
                Some("test-live-timeout"),
            )
        });

        let deadline = Instant::now() + Duration::from_secs(1);
        while runtime::live_output::snapshot("test-live-timeout", 8192).is_none() {
            assert!(Instant::now() < deadline, "live entry was never registered");
            std::thread::sleep(Duration::from_millis(10));
        }
        let error = runner
            .join()
            .expect("wait thread")
            .expect_err("must time out");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(runtime::live_output::snapshot("test-live-timeout", 8192).is_none());
    }

    #[test]
    fn live_output_sanitizer_resolves_cr_rewrites_and_terminal_sequences() {
        let raw = "\u{1b}]0;watch\u{7}old 1%\r\u{1b}[32m진행 · 2%\u{1b}[0m\nnext";
        assert_eq!(
            runtime::live_output::sanitize_live_output(raw),
            "진행 · 2%\nnext"
        );
    }

    #[test]
    fn timed_out_bash_keeps_running_and_task_output_reads_its_late_output() {
        let dir = tempfile::tempdir().unwrap();
        let registry = runtime::task_registry::TaskRegistry::default();
        let context = crate::ToolContext::new().with_tasks(registry.clone());
        context.set_session_id("test-session");
        // The second half can only run after the foreground result returns.
        let input = serde_json::from_value(json!({
            "command": "echo early; echo warning >&2; while test ! -f proceed; do sleep 0.1; done; echo late",
            "timeout": 1000
        })).unwrap();
        let output = run_bash_output(input, Some(dir.path()), Some(&registry), Some("test-session"), false).unwrap();
        std::fs::write(dir.path().join("proceed"), "").unwrap();
        let id = output.background_task_id.expect("the original command must continue as a task");
        assert!(!output.interrupted);
        assert!(output.stdout.lines().any(|line| line == "early"));
        assert!(output.stderr.lines().any(|line| line == "warning"));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let log = crate::execute_tool(&context, "TaskOutput", &json!({"task_id": id})).unwrap();
            let log: serde_json::Value = serde_json::from_str(&log).unwrap();
            let text = log["output"].as_str().unwrap();
            if text.ends_with("[exit 0]\n") {
                assert!(text.lines().any(|line| line == "late"), "{text}");
                break;
            }
            assert!(Instant::now() < deadline, "{text}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn powershell_background_task_captures_output_in_registry() {
        let registry = runtime::task_registry::TaskRegistry::default();
        let output = register_background_command(
            shell_command("printf 'from-stdout\\n'; printf 'from-stderr\\n' >&2"),
            &registry,
            "test PowerShell output",
            Some("test-session"),
            resolve_sandbox_status(&SandboxConfig::default(), Path::new(".")),
        ).expect("start the shell");
        let task_id = output
            .background_task_id
            .as_deref()
            .expect("registry task id");

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let task = registry.get(task_id).expect("registered task");
            if task.output.contains("from-stdout")
                && task.output.contains("[stderr] from-stderr")
                && task.output.contains("[exit 0]")
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "background output was not recorded ({}): {}",
                task.status,
                task.output
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(output.no_output_expected, Some(false));

        let context = crate::ToolContext::new().with_tasks(registry);
        context.set_session_id("test-session");
        let result = crate::execute_tool(&context, "TaskOutput", &serde_json::json!({"task_id":task_id}))
            .expect("read task output");
        let result: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert!(result["output"].as_str().unwrap().ends_with(
            "from-stdout\n[stderr] from-stderr\n[exit 0]\n"
        ));
    }

    #[test]
    fn powershell_background_task_stop_terminates_registered_child() {
        let registry = runtime::task_registry::TaskRegistry::default();
        let output = register_background_command(
            shell_command("printf 'started\\n'; exec sleep 60"),
            &registry,
            "test PowerShell stop",
            Some("test-session"),
            resolve_sandbox_status(&SandboxConfig::default(), Path::new(".")),
        ).expect("start the shell");
        let task_id = output
            .background_task_id
            .as_deref()
            .expect("registry task id");
        registry.stop(task_id).expect("stop task");

        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let task = registry.get(task_id).expect("registered task");
            if task.output.contains("[killed by TaskStop]") {
                break;
            }
            assert!(Instant::now() < deadline, "background child was not terminated");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A caller without a task registry retains the legacy detached route, so
    /// its timeout advice must not promise a task lookup.
    #[test]
    fn powershell_timeout_advice_never_promises_a_task_lookup_without_registry() {
        let sandbox_status =
            resolve_sandbox_status(&SandboxConfig::default(), Path::new("."));
        let output = timed_out_command_output(1_000, None, sandbox_status);

        assert!(output.interrupted);
        assert_eq!(output.return_code_interpretation.as_deref(), Some("timeout"));
        // The checked-in `contains("Command exceeded timeout")` contract.
        assert!(
            output.stderr.starts_with("Command exceeded timeout of 1000 ms"),
            "{}",
            output.stderr
        );
        assert!(
            !output.stderr.contains("TaskOutput"),
            "PowerShell background is detached and unregistered, so a task lookup must not be advertised: {}",
            output.stderr
        );
        assert!(
            output.stderr.contains("run_in_background: true"),
            "the caller still needs the lever that keeps it alive: {}",
            output.stderr
        );
        assert!(
            output.stderr.contains("its output is not captured"),
            "the caller must learn the output is discarded: {}",
            output.stderr
        );
    }

    #[test]
    fn timeout_kills_the_child_instead_of_leaking_it() {
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A process that would run for 60s, far beyond the 100ms budget.
        let child = spawn("sleep 60");
        let pid = child.id();
        // The helper takes the child by value and is responsible for killing
        // and reaping it on timeout.
        let err =
            wait_child_with_timeout(child, Duration::from_millis(100)).expect_err("must time out");
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);

        // The real proof: the pid is gone. `kill -0` returns non-zero once the
        // process no longer exists, confirming we terminated it rather than
        // detaching a runaway. Allow a brief moment for the OS to reap.
        std::thread::sleep(Duration::from_millis(50));
        let alive = Command::new("kill")
            .arg("-0")
            .arg(pid.to_string())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(!alive, "child pid {pid} should be dead after timeout");
    }

    #[test]
    fn large_output_does_not_deadlock_under_timeout_guard() {
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // ~1MB to stdout — well past a pipe buffer. If the pipes were not
        // drained concurrently the child would block on write and we would hit
        // the timeout; instead it must complete and return the full payload.
        let child = spawn("yes a | head -c 1000000");
        let output = wait_child_with_timeout(child, Duration::from_secs(10))
            .expect("drains without deadlock");
        assert_eq!(output.stdout.len(), 1_000_000);
        assert!(output.status.success());
    }

    fn bash_input(command: &str) -> BashCommandInput {
        BashCommandInput {
            command: command.to_string(),
            timeout: None,
            description: None,
            run_in_background: None,
            cwd: None,
            run_as_allowed: false,
        }
    }

    #[test]
    fn workspace_guard_applies_after_server_injected_cwd() {
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::env::set_var("ZO_WORKSPACE_GUARD", "1");
        let cwd = std::env::current_dir().expect("cwd");
        let output = run_bash(bash_input("cargo fmt -p tools"), Some(&cwd), None, None, false)
            .expect("guard returns synthetic output");
        std::env::remove_var("ZO_WORKSPACE_GUARD");

        assert!(output.contains("preflight_blocked:workspace_scope"));
        assert!(output.contains("cargo fmt (broad reformat)"));
    }

    #[test]
    fn workspace_guard_allows_file_scoped_fmt_after_server_injected_cwd() {
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::env::set_var("ZO_WORKSPACE_GUARD", "1");
        let cwd = std::env::current_dir().expect("cwd");
        let output = run_bash(
            bash_input("cargo fmt --check -- crates/tools/src/workspace_scope_guard.rs"),
            Some(&cwd),
            None,
            None,
            false,
        )
        .expect("file-scoped check should execute");
        std::env::remove_var("ZO_WORKSPACE_GUARD");

        assert!(!output.contains("preflight_blocked:workspace_scope"));
    }

    #[test]
    fn powershell_refuses_catastrophic_commands_before_shell_detection() {
        // Use a definitely-missing cwd so the unfixed path cannot execute the
        // dangerous payload even on machines with PowerShell installed. The fix
        // must refuse before shell detection or process spawn reaches that cwd.
        let missing_cwd = std::env::temp_dir().join(format!(
            "zo-powershell-missing-cwd-{}",
            std::process::id()
        ));

        let catastrophic = execute_powershell(
            &PowerShellInput {
                command: "rm -rf /".to_string(),
                timeout: None,
                description: None,
                run_in_background: None,
            },
            Some(&missing_cwd),
            None,
            None,
        );
        let ordinary = execute_powershell(
            &PowerShellInput {
                command: "echo hi".to_string(),
                timeout: None,
                description: None,
                run_in_background: None,
            },
            Some(&missing_cwd),
            None,
            None,
        );

        let err = catastrophic.expect_err("catastrophic PowerShell command must be refused");
        assert!(
            err.kind() == std::io::ErrorKind::PermissionDenied
                || err.to_string().contains("catastrophic"),
            "catastrophic PowerShell command must be refused, got {err:?}"
        );
        if let Err(err) = ordinary {
            assert_ne!(
                err.kind(),
                std::io::ErrorKind::PermissionDenied,
                "ordinary PowerShell command must not be refused by catastrophic backstop"
            );
            assert!(
                !err.to_string().contains("catastrophic"),
                "ordinary PowerShell command false-positived: {err}"
            );
        }
    }

    #[test]
    fn repl_refuses_catastrophic_in_any_language() {
        // The catastrophic hard-block must hold for EVERY REPL language, not just
        // shell: python/node can shell out, so they were a strictly-more-capable
        // unguarded path before this. The refusal happens before any subprocess
        // spawn, so this is hermetic (no python/node needed).
        for (language, code) in [
            ("bash", "rm -rf /"),
            ("sh", "rm -rf / --no-preserve-root"),
            ("python", "import os; os.system('rm -rf / --no-preserve-root')"),
            ("py", "os.system('rm -rf /')"),
            ("node", "require('child_process').execSync('rm -rf /')"),
            ("javascript", "child_process.execSync(`rm -rf /`)"),
        ] {
            let err = execute_repl(
                ReplInput {
                    code: code.to_string(),
                    language: language.to_string(),
                    timeout_ms: None,
                    reset: None,
                },
                None,
            )
            .unwrap_err();
            assert!(
                matches!(&err, ToolError::Execution(msg) if msg.contains("catastrophic")),
                "{language} REPL must refuse `{code}`, got {err:?}"
            );
        }
    }

    #[test]
    fn repl_allows_benign_code_in_any_language() {
        // The backstop must not false-positive on ordinary code with quoted
        // strings. These resolve a runtime then spawn; assert no catastrophic
        // refusal (the call may still fail if the interpreter is absent, which is
        // a different error).
        for (language, code) in [
            ("python", "print('hello world')"),
            ("node", "console.log('removing nothing')"),
            ("bash", "echo 'rm is a normal word here'"),
        ] {
            let result = execute_repl(
                ReplInput {
                    code: code.to_string(),
                    language: language.to_string(),
                    timeout_ms: Some(5_000),
                    reset: None,
                },
                None,
            );
            if let Err(ToolError::Execution(msg)) = &result {
                assert!(
                    !msg.contains("catastrophic"),
                    "{language} REPL false-positived on benign `{code}`: {msg}"
                );
            }
        }
    }

    #[test]
    fn repl_children_never_inherit_session_scope_env() {
        // Regression: a `ZO_TODO_STORE` given to the parent zo, inherited by a
        // REPL child, hands the parent's store to any `zo` launched from that
        // child. No other test in this crate touches this var, so a
        // save/restore without a lock is race-free here.
        let previous = std::env::var_os("ZO_TODO_STORE");
        std::env::set_var("ZO_TODO_STORE", "/tmp/parent-session.todos.json");
        let result = execute_repl(
            ReplInput {
                code: r#"printf '%s' "${ZO_TODO_STORE:-STRIPPED}""#.to_string(),
                language: "shell".to_string(),
                timeout_ms: Some(10_000),
                reset: None,
            },
            None,
        );
        match previous {
            Some(value) => std::env::set_var("ZO_TODO_STORE", value),
            None => std::env::remove_var("ZO_TODO_STORE"),
        }
        let output = result.expect("shell REPL should run");
        assert_eq!(
            output.stdout, "STRIPPED",
            "the parent's per-session todo-store scoping must not leak into REPL children"
        );
    }

    #[test]
    fn repl_dispatch_is_permission_gated() {
        // A ReadOnly sub-agent must not run REPL ungated: REPL requires
        // DangerFullAccess, so the enforcer denies it at the dispatch seam
        // (previously the REPL arm carried no permission check at all).
        let ctx = crate::tests::tool_context_outside_cwd_windows();
        let enforcer =
            PermissionEnforcer::new(runtime::PermissionPolicy::new(PermissionMode::ReadOnly));
        let input = json!({ "code": "touch x", "language": "bash" });
        let result = dispatch(&ctx, Some(&enforcer), "REPL", &input).expect("REPL is a known tool");
        assert!(result.is_err(), "ReadOnly REPL must be denied, got {result:?}");
    }

    /// A sub-agent's bash call is judged on one reading of the processes:
    /// the enforcer's `check_bash`, its policy and the bash chokepoint each
    /// read them before (t-84911). The call sends a running `sleep` a signal
    /// it ignores (`kill -CONT`), to this process's own child.
    #[cfg(unix)]
    #[test]
    fn a_sub_agents_bash_call_reads_the_processes_once_for_a_kill_call() {
        let guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut own = std::process::Command::new("sleep").arg("120").spawn().expect("a child to signal");
        let ps = crate::tests::NotingPs::start(&guard);
        let ctx = ToolContext::new();
        let enforcer =
            PermissionEnforcer::new(runtime::PermissionPolicy::new(PermissionMode::DangerFullAccess));
        let input = json!({ "command": format!("kill -CONT {}", own.id()), "dangerouslyDisableSandbox": true });
        let result = dispatch(&ctx, Some(&enforcer), "bash", &input).expect("bash is a known tool");
        let reads = ps.reads();
        drop(ps);
        let still_running = own.try_wait().expect("the child can be asked").is_none();
        let _ = own.kill();
        let _ = own.wait();

        result.expect("zo may signal its own child");
        assert!(still_running, "`kill -CONT` ends nothing");
        assert_eq!(reads, 1, "the processes were read {reads} times for one call");
    }

    /// The window, as the kill guard reads it for this test: a `sleep` this
    /// test started, named in the window's variable while `env_lock` is held,
    /// and both put back when dropped (t-84973).
    #[cfg(unix)]
    struct BaitWindow {
        child: std::process::Child,
        before: Option<std::ffi::OsString>,
    }

    #[cfg(unix)]
    impl BaitWindow {
        fn start() -> Self {
            let child = std::process::Command::new("sleep").arg("120").spawn().expect("the bait window starts");
            let before = std::env::var_os(zerocode_core::shell_rule::kill::WINDOW_PID_ENV);
            std::env::set_var(zerocode_core::shell_rule::kill::WINDOW_PID_ENV, child.id().to_string());
            Self { child, before }
        }

        fn alive(&mut self) -> bool {
            self.child.try_wait().expect("the bait can be asked").is_none()
        }
    }

    #[cfg(unix)]
    impl Drop for BaitWindow {
        fn drop(&mut self) {
            match self.before.take() {
                Some(before) => std::env::set_var(zerocode_core::shell_rule::kill::WINDOW_PID_ENV, before),
                None => std::env::remove_var(zerocode_core::shell_rule::kill::WINDOW_PID_ENV),
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// The `PowerShell` tool refuses a call that ends the window at its one way
    /// in, in every mode and with no enforcer, as the bash chokepoint does
    /// (t-84973) — before it looks for `PowerShell`, so it holds where none is
    /// installed. `-WhatIf` keeps it from ending anything were it run.
    #[cfg(unix)]
    #[test]
    fn the_powershell_tool_refuses_a_call_that_ends_the_window() {
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut window = BaitWindow::start();
        let pid = window.child.id().to_string();
        let ctx = ToolContext::new();
        for command in [format!("Stop-Process -Id {pid} -WhatIf"), format!("taskkill /PID {pid}")] {
            match dispatch(&ctx, None, "PowerShell", &json!({ "command": command })).expect("a known tool") {
                Err(ToolError::Execution(refused)) => assert!(
                    refused.starts_with("refused to run:") && refused.contains(&pid),
                    "`{command}`: {refused}"
                ),
                other => panic!("`{command}` was not refused: {other:?}"),
            }
        }
        assert!(window.alive(), "the refusals left the window alive");
    }

    /// A sub-agent's `PowerShell` call that needs a person's yes is refused,
    /// in every mode — Prompt mode too, where the enforcer defers to a
    /// prompter it does not have — saying what the session may end itself,
    /// as `check_bash` says for bash (t-84973).
    #[cfg(unix)]
    #[test]
    fn a_sub_agents_powershell_call_that_needs_a_yes_is_refused_as_bash_is() {
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _window = BaitWindow::start();
        let ctx = ToolContext::new();
        for mode in [PermissionMode::Prompt, PermissionMode::DangerFullAccess, PermissionMode::Allow] {
            let enforcer = PermissionEnforcer::new(runtime::PermissionPolicy::new(mode));
            let bash_says = match enforcer.check_bash("kill \"$TARGET\"") {
                runtime::permission_enforcer::EnforcementResult::Denied { reason, .. } => reason,
                runtime::permission_enforcer::EnforcementResult::Allowed => panic!("{mode:?}: bash let it through"),
            };
            let input = json!({ "command": "Stop-Process -Id $target -WhatIf" });
            let audit = |said: &str| said[said.find(". Permission audit:").expect("the guard's audit")..].to_string();
            match dispatch(&ctx, Some(&enforcer), "PowerShell", &input).expect("a known tool") {
                Err(ToolError::PermissionDenied { reason, .. }) => {
                    assert!(reason.starts_with("refused, since no person said yes to it:"), "{mode:?}: {reason}");
                    assert_eq!(audit(&reason), audit(&bash_says), "{mode:?}: in bash's words");
                }
                other => panic!("{mode:?}: an unasked PowerShell kill went through: {other:?}"),
            }
        }
    }
}
