//! Bash, `PowerShell`, and REPL execution paths.
//!
//! Split out of the old flat `tests.rs` (4,133 lines) by domain;
//! shared fixtures live in the parent module.

use super::*;

#[test]
fn bash_tool_reports_success_exit_failure_timeout_and_background() {
    let cwd = sandbox_disabled_cwd("bash-structured-cwd");
    let success = run_tool_in_cwd_outside_windows("bash", &json!({ "command": "printf 'hello'" }), &cwd)
        .expect("bash should succeed");
    let success_output: serde_json::Value = serde_json::from_str(&success).expect("json");
    assert_eq!(success_output["stdout"], "hello");
    assert_eq!(success_output["interrupted"], false);

    let failure = run_tool_in_cwd_outside_windows(
        "bash",
        &json!({ "command": "printf 'oops' >&2; exit 7" }),
        &cwd,
    )
    .expect("bash failure should still return structured output");
    let failure_output: serde_json::Value = serde_json::from_str(&failure).expect("json");
    assert_eq!(failure_output["returnCodeInterpretation"], "exit_code:7");
    assert!(failure_output["stderr"]
        .as_str()
        .expect("stderr")
        .contains("oops"));

    // `timeout` is milliseconds; values below MIN_BASH_TIMEOUT_MS (1s) are
    // treated as a ms/s unit slip and fall back to the default, so use a
    // genuine 1s deadline against a command that runs well past it.
    let timeout = run_tool_in_cwd_outside_windows(
        "bash",
        &json!({ "command": "sleep 30", "timeout": 1000 }),
        &cwd,
    )
    .expect("bash timeout should return output");
    let timeout_output: serde_json::Value = serde_json::from_str(&timeout).expect("json");
    assert_eq!(timeout_output["interrupted"], true);
    assert_eq!(timeout_output["returnCodeInterpretation"], "timeout");
    assert!(timeout_output["stderr"]
        .as_str()
        .expect("stderr")
        .contains("Command exceeded timeout"));

    let background = run_tool_in_cwd_outside_windows(
        "bash",
        &json!({ "command": "sleep 1", "run_in_background": true }),
        &cwd,
    )
    .expect("bash background should succeed");
    let background_output: serde_json::Value = serde_json::from_str(&background).expect("json");
    // The dispatch path wires the shared TaskRegistry, so a background run
    // returns a pollable `task_…` id and its output IS retrievable via
    // TaskOutput — `noOutputExpected` is therefore false (registry contract;
    // the bare-PID/discarded-output legacy shape only applies without a
    // registry in scope).
    let task_id = background_output["backgroundTaskId"]
        .as_str()
        .expect("background task id");
    assert!(
        task_id.starts_with("task_"),
        "registry-backed id expected, got {task_id}"
    );
    assert_eq!(background_output["noOutputExpected"], false);
    let _ = fs::remove_dir_all(cwd);
}

/// t-21146: `ToolContext::new()` binds `<process cwd>/.zo/registries` when it is
/// built. A context built inside another test's `set_current_dir` window binds
/// that window's temp root, and the window's cleanup then removes the directory
/// under the registry's writes. The window closes only after the victim has built
/// its context, and the cwd goes back to the previous directory under the lock.
#[test]
fn tool_context_built_inside_another_tests_cwd_window_leaves_the_window_alone() {
    let window = temp_path("t21146-window-cwd");
    fs::create_dir_all(&window).expect("mkdir window");
    let guard = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let previous = std::env::current_dir().expect("cwd");
    std::env::set_current_dir(&window).expect("open window");
    let (built_tx, built_rx) = std::sync::mpsc::channel();
    let victim = thread::spawn(move || {
        let ctx = tool_context_outside_cwd_windows();
        built_tx.send(()).ok();
        let task = ctx.tasks.create("probe", None);
        let outcome = ctx.tasks.update(&task.task_id, "probe").map(|_| ());
        let _ = ctx.tasks.remove(&task.task_id);
        outcome
    });
    // A context built under the lock waits for `guard`, so this wait is bounded.
    let _ = built_rx.recv_timeout(Duration::from_secs(2));
    std::env::set_current_dir(&previous).expect("restore cwd");
    drop(guard);
    let outcome = victim.join().expect("victim thread");
    let window_has_registry = window.join(".zo/registries/tasks.json").exists();
    let _ = fs::remove_dir_all(&window);
    assert_eq!(outcome, Ok(()), "a persisted update should succeed");
    assert!(
        !window_has_registry,
        "a context built inside another test's cwd window must not bind that window"
    );
}

#[test]
fn bash_background_launch_uses_session_and_stop_waits_for_reap() {
    // Held for the whole test: the spawned bash resolves through `PATH`, which the
    // tests that hold `env_lock` change (t-21146).
    let _env = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let cwd = sandbox_disabled_cwd("bash-background-session-cwd");
    let ctx = ToolContext::new().with_cwd(cwd.clone());
    ctx.set_session_id("visible-session");
    let live = ctx
        .tasks
        .live_background_process_count(Some("visible-session"));

    let output = execute_tool(
        &ctx,
        "bash",
        &json!({ "command": "sleep 30", "run_in_background": true }),
    )
    .expect("background bash should launch");
    let output: serde_json::Value = serde_json::from_str(&output).expect("json");
    let task_id = output["backgroundTaskId"]
        .as_str()
        .expect("background task id");
    assert_eq!(live.load(), 1, "launch is stamped to ToolContext session");

    execute_tool(&ctx, "TaskStop", &json!({ "task_id": task_id }))
        .expect("TaskStop should stop the process task");
    assert_eq!(
        live.load(),
        1,
        "TaskStop does not decrement before the watcher reaps the child"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while live.load() != 0 && std::time::Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    let task = ctx.tasks.get(task_id);
    assert_eq!(
        live.load(),
        0,
        "the watcher confirms process exit once; task={task:?}"
    );

    let _ = fs::remove_dir_all(cwd);
}

/// A poll in a turn a person attends is started in the background (t-11354):
/// the call returns at once so the person's words are not queued behind it,
/// and the command itself is not touched — it waits as written, writes what
/// it writes after the wait, and its exit code reaches the conversation once,
/// as the task's completion.
#[test]
fn an_attended_poll_starts_in_the_background_and_ends_as_written_once() {
    // Held for the whole test, as the background bash test above (t-21146).
    let _env = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let cwd = sandbox_disabled_cwd("bash-attended-poll-cwd");
    let world = cwd.join("released");
    let written = cwd.join("written");
    let command = format!(
        "until [ -e '{}' ]; do sleep 1; done; printf 'after the wait' > '{}'; exit 3",
        world.display(),
        written.display()
    );
    // The registry file lives in the test's own folder, which goes with it (t-78045).
    let tasks = runtime::task_registry::TaskRegistry::with_persistence_path(Some(cwd.join("tasks.json")));
    let completions: Arc<Mutex<Vec<(runtime::task_registry::TaskStatus, String)>>> =
        Arc::default();
    let seen = Arc::clone(&completions);
    let callback: runtime::task_registry::TaskCompletionCallback =
        Box::new(move |_task_id, status, output, _session| {
            seen.lock().expect("completions").push((status, output));
        });
    tasks.set_completion_callback(Some(Arc::new(callback)));
    // The world the poll waits on arrives two seconds in; a poll run in the
    // foreground holds the call that long.
    let arrives = thread::spawn(move || {
        thread::sleep(Duration::from_secs(2));
        fs::write(world, b"go").expect("release the poll");
    });

    let input: runtime::BashCommandInput =
        serde_json::from_value(json!({ "command": command })).expect("bash input");
    let started = std::time::Instant::now();
    let output = crate::bash_tools::run_bash(
        input,
        Some(&cwd),
        Some(&tasks),
        Some("attended-poll-session"),
        true,
    )
    .expect("the poll starts");
    let returned_after = started.elapsed();
    let output: serde_json::Value = serde_json::from_str(&output).expect("json");
    assert!(
        returned_after < Duration::from_secs(1),
        "the call waited {returned_after:?} for the poll: {output}"
    );
    assert_eq!(output["assistantAutoBackgrounded"], true, "{output}");
    let task_id = output["backgroundTaskId"]
        .as_str()
        .expect("a background task id")
        .to_string();

    arrives.join().expect("the world arrives");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while completions.lock().expect("completions").is_empty()
        && std::time::Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(20));
    }
    // A moment more, so a second report — which must not come — would.
    thread::sleep(Duration::from_millis(300));
    let completions = completions.lock().expect("completions");
    assert_eq!(completions.len(), 1, "one completion: {completions:?}");
    let (_, log) = &completions[0];
    assert!(
        runtime::background_log::completion_summary(&task_id, log).contains("exited (code 3)"),
        "the exit code is reported: {log}"
    );
    assert_eq!(
        fs::read_to_string(&written).expect("the command wrote after its wait"),
        "after the wait"
    );
    drop(completions);
    let _ = fs::remove_dir_all(cwd);
}

#[test]
fn bash_tool_surfaces_destructive_safety_warning() {
    // A command matching a known destructive pattern still runs but
    // carries a non-blocking advisory on the structured result.
    let cwd = sandbox_disabled_cwd("bash-warning-cwd");
    let dangerous = run_tool_in_cwd_outside_windows("bash", &json!({ "command": "printf 'rm -rf /'" }), &cwd)
        .expect("bash should run");
    let output: serde_json::Value = serde_json::from_str(&dangerous).expect("json");
    assert!(
        output["safetyWarning"]
            .as_str()
            .is_some_and(|warning| warning.to_lowercase().contains("destructive")),
        "expected a destructive safety warning, got: {output}"
    );

    // A benign command omits the advisory entirely (skip_serializing_if).
    let benign = run_tool_in_cwd_outside_windows("bash", &json!({ "command": "printf 'hello'" }), &cwd)
        .expect("bash should run");
    let benign_output: serde_json::Value = serde_json::from_str(&benign).expect("json");
    assert!(benign_output.get("safetyWarning").is_none());
    let _ = fs::remove_dir_all(cwd);
}

#[test]
fn audit_tool_summarizes_the_invocation_ledger() {
    // WI-E2: the Audit tool turns the otherwise write-only shadow ledger into a
    // readable rollup. Share one context so every dispatch lands in its ledger.
    let ctx = crate::tests::tool_context_outside_cwd_windows();
    // A succeeding read-only tool, then a dispatch that fails (unknown tool).
    let _ = execute_tool(&ctx, "ToolSearch", &json!({ "query": "read" }));
    let unknown = execute_tool(&ctx, "DefinitelyNotATool", &json!({}));
    assert!(unknown.is_err(), "unknown tool should fail");

    // run_audit reads the ledger before the current Audit call is recorded, so
    // it sees the two prior invocations.
    let out = execute_tool(&ctx, "Audit", &json!({})).expect("audit runs");
    let summary: serde_json::Value = serde_json::from_str(&out).expect("audit json");

    assert!(
        summary["total"].as_u64().expect("total") >= 2,
        "audit should count prior invocations, got {summary}"
    );
    assert!(
        summary["failed"].as_u64().expect("failed") >= 1,
        "the unknown-tool dispatch should show as failed, got {summary}"
    );
    assert!(
        summary["succeeded"].as_u64().expect("succeeded") >= 1,
        "the ToolSearch dispatch should show as succeeded, got {summary}"
    );
}

#[test]
fn bash_workspace_tests_are_blocked_when_branch_is_behind_main() {
    let _guard = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = temp_path("workspace-test-preflight");
    let original_dir = std::env::current_dir().expect("cwd");
    init_git_repo(&root);
    run_git(&root, &["checkout", "-b", "feature/stale-tests"]);
    run_git(&root, &["checkout", "main"]);
    commit_file(
        &root,
        "hotfix.txt",
        "fix from main\n",
        "fix: unblock workspace tests",
    );
    run_git(&root, &["checkout", "feature/stale-tests"]);
    std::env::set_current_dir(&root).expect("set cwd");

    let output = run_tool(
        "bash",
        &json!({ "command": "cargo test --workspace --all-targets" }),
    )
    .expect("preflight should return structured output");
    let output_json: serde_json::Value = serde_json::from_str(&output).expect("json");
    assert_eq!(
        output_json["returnCodeInterpretation"],
        "preflight_blocked:branch_divergence"
    );
    assert!(output_json["stderr"]
        .as_str()
        .expect("stderr")
        .contains("branch divergence detected before workspace tests"));
    assert_eq!(
        output_json["structuredContent"][0]["event"],
        "branch.stale_against_main"
    );
    assert_eq!(
        output_json["structuredContent"][0]["failureClass"],
        "branch_divergence"
    );
    assert_eq!(
        output_json["structuredContent"][0]["data"]["missingCommits"][0],
        "fix: unblock workspace tests"
    );

    std::env::set_current_dir(&original_dir).expect("restore cwd");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn bash_targeted_tests_skip_branch_preflight() {
    let _guard = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = temp_path("targeted-test-no-preflight");
    let original_dir = std::env::current_dir().expect("cwd");
    init_git_repo(&root);
    run_git(&root, &["checkout", "-b", "feature/targeted-tests"]);
    run_git(&root, &["checkout", "main"]);
    commit_file(
        &root,
        "hotfix.txt",
        "fix from main\n",
        "fix: only broad tests should block",
    );
    run_git(&root, &["checkout", "feature/targeted-tests"]);

    fs::create_dir_all(root.join(".zo")).expect("create sandbox config dir");
    fs::write(
        root.join(".zo").join("settings.json"),
        r#"{"sandbox":{"enabled":false}}"#,
    )
    .expect("write sandbox settings");
    let output = run_tool_in_cwd(
        "bash",
        &json!({ "command": "printf 'targeted ok'; cargo test -p runtime stale_branch" }),
        &root,
    )
    .expect("targeted commands should still execute");
    let output_json: serde_json::Value = serde_json::from_str(&output).expect("json");
    assert_ne!(
        output_json["returnCodeInterpretation"],
        "preflight_blocked:branch_divergence"
    );

    std::env::set_current_dir(&original_dir).expect("restore cwd");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn repl_executes_python_code_in_a_persistent_kernel() {
    // Held for the whole test: the kernel's python resolves through `PATH`,
    // which the tests that hold `env_lock` change (t-21146, t-74362).
    let _env = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let result = run_tool(
        "REPL",
        &json!({"language": "python", "code": "print(1 + 1)", "timeout_ms": 20000}),
    )
    .expect("REPL should succeed");
    let output: serde_json::Value = serde_json::from_str(&result).expect("json");
    assert_eq!(output["language"], "python");
    assert_eq!(output["ok"], true);
    assert_eq!(output["kernel"]["persistent"], true);
    assert!(output["stdout"].as_str().expect("stdout").contains('2'));

    // The whole point of the kernel: dispatch-level calls share one namespace,
    // so a variable from an earlier call answers a later expression.
    run_tool("REPL", &json!({"language": "python", "code": "seen = 123"}))
        .expect("assignment should succeed");
    let result = run_tool("REPL", &json!({"language": "python", "code": "seen + 1"}))
        .expect("follow-up should succeed");
    let output: serde_json::Value = serde_json::from_str(&result).expect("json");
    assert_eq!(output["value"], "124");
}

#[test]
fn given_empty_code_when_repl_then_rejects_with_error() {
    let result = run_tool("REPL", &json!({"language": "python", "code": "   "}));

    let error = result.expect_err("empty REPL code should fail");
    assert!(error.to_string().contains("code must not be empty"));
}

#[test]
fn given_unsupported_language_when_repl_then_rejects_with_error() {
    let result = run_tool("REPL", &json!({"language": "ruby", "code": "puts 1"}));

    let error = result.expect_err("unsupported REPL language should fail");
    assert!(error
        .to_string()
        .contains("unsupported REPL language: ruby"));
}

#[test]
fn given_timeout_ms_when_repl_blocks_then_returns_timeout_error() {
    // Held for the whole test: the kernel's python resolves through `PATH`,
    // which the tests that hold `env_lock` change (t-21146, t-74362).
    let _env = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let result = run_tool(
        "REPL",
        &json!({
            "language": "python",
            "code": "import time\ntime.sleep(1)",
            "timeout_ms": 10
        }),
    );

    let error = result.expect_err("timed out REPL execution should fail");
    let message = error.to_string();
    assert!(
        message.contains("exceeded timeout of 10 ms"),
        "timeout wording expected: {message}"
    );
    // The persistent kernel is discarded on timeout and the model is told its
    // state is gone — the honest half of the persistence contract.
    assert!(
        message.contains("variables are lost"),
        "state-loss notice expected: {message}"
    );
}

/// `PATH` with the stub folder first. Unix keeps only the system folders
/// behind it. Windows keeps the whole inherited `PATH`, `;`-separated: the
/// tool asks Git's `sh` whether a shell exists (`runtime::login_shell_finds`), and `sh`
/// must still be found — while a process is started there only from an
/// `.exe`, so a script stub is seen by `sh` and never run.
fn stub_first_path(dir: &Path, original: &str) -> String {
    if cfg!(windows) {
        format!("{};{original}", dir.display())
    } else {
        format!("{}:/bin:/usr/bin", dir.display())
    }
}

#[test]
fn powershell_runs_via_stub_shell() {
    let _guard = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = temp_path("pwsh-bin");
    let cwd = temp_path("pwsh-cwd");
    std::fs::create_dir_all(&dir).expect("create dir");
    std::fs::create_dir_all(cwd.join(".zo")).expect("create cwd config dir");
    std::fs::write(
        cwd.join(".zo").join("settings.json"),
        r#"{"sandbox":{"enabled":false}}"#,
    )
    .expect("write sandbox settings");
    let stub = r#"#!/bin/sh
while [ "$1" != "-Command" ] && [ $# -gt 0 ]; do shift; done
shift
printf 'pwsh:%s' "$1"
"#;
    for name in ["pwsh", "powershell"] {
        let script = dir.join(name);
        std::fs::write(&script, stub).expect("write script");
        #[cfg(unix)]
        std::process::Command::new("/bin/chmod")
            .arg("+x")
            .arg(&script)
            .status()
            .expect("chmod");
    }
    let original_path = std::env::var("PATH").unwrap_or_default();
    let original_dir = std::env::current_dir().expect("cwd");
    std::env::set_var("PATH", stub_first_path(&dir, &original_path));
    std::env::set_current_dir(&cwd).expect("set cwd");

    let result = run_tool_isolated("PowerShell", &json!({"command": "Write-Output hello"}))
        .expect("PowerShell should succeed");

    let background = run_tool_isolated(
        "PowerShell",
        &json!({"command": "Write-Output hello", "run_in_background": true}),
    )
    .expect("PowerShell background should succeed");

    std::env::set_current_dir(original_dir).expect("restore cwd");
    std::env::set_var("PATH", original_path);
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(cwd);

    let output: serde_json::Value = serde_json::from_str(&result).expect("json");
    // Windows starts a process only from an `.exe`, so the `sh` stub cannot
    // stand in there: the platform's own PowerShell runs the command, and
    // what it prints is the command's own output.
    if cfg!(windows) {
        assert_eq!(output["stdout"].as_str().map(str::trim_end), Some("hello"));
    } else {
        assert_eq!(output["stdout"], "pwsh:Write-Output hello");
    }
    assert!(output["stderr"].as_str().expect("stderr").is_empty());

    let background_output: serde_json::Value = serde_json::from_str(&background).expect("json");
    assert!(background_output["backgroundTaskId"].as_str().is_some());
    assert_eq!(background_output["backgroundedByUser"], true);
    assert_eq!(background_output["assistantAutoBackgrounded"], false);
}

#[test]
fn powershell_fails_closed_when_sandbox_fallback_is_reported() {
    let _guard = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = temp_path("pwsh-fallback-bin");
    let cwd = temp_path("pwsh-fallback-cwd");
    let marker = cwd.join("marker");
    std::fs::create_dir_all(&dir).expect("create dir");
    std::fs::create_dir_all(cwd.join(".zo")).expect("create cwd config dir");
    std::fs::write(
        cwd.join(".zo").join("settings.json"),
        r#"{"sandbox":{"enabled":true,"namespaceRestrictions":false,"networkIsolation":false,"filesystemMode":"allow-list","allowedMounts":[]}}"#,
    )
    .expect("write sandbox settings");
    // Project-scope `sandbox` is now supply-chain gated (a repo could otherwise
    // DISABLE the sandbox), so the operator opts it in from the trusted User
    // config home. `default_for` reads ZO_CONFIG_HOME as the User scope.
    let config_home = temp_path("pwsh-fallback-home");
    std::fs::create_dir_all(&config_home).expect("create config home");
    std::fs::write(
        config_home.join("settings.json"),
        r#"{"enableAllProjectSandbox":true}"#,
    )
    .expect("write sandbox opt-in");
    let original_config_home = std::env::var("ZO_CONFIG_HOME").ok();
    std::env::set_var("ZO_CONFIG_HOME", &config_home);
    let stub = r#"#!/bin/sh
while [ "$1" != "-Command" ] && [ $# -gt 0 ]; do shift; done
shift
printf 'ran' > marker
printf 'pwsh:%s' "$1"
"#;
    for name in ["pwsh", "powershell"] {
        let script = dir.join(name);
        std::fs::write(&script, stub).expect("write script");
        #[cfg(unix)]
        std::process::Command::new("/bin/chmod")
            .arg("+x")
            .arg(&script)
            .status()
            .expect("chmod");
    }
    let original_path = std::env::var("PATH").unwrap_or_default();
    let original_dir = std::env::current_dir().expect("cwd");
    std::env::set_var("PATH", stub_first_path(&dir, &original_path));
    std::env::set_current_dir(&cwd).expect("set cwd");

    let err = run_tool_isolated("PowerShell", &json!({"command": "Write-Output hello"}))
        .expect_err("PowerShell should fail before spawning when sandbox is unavailable");
    let marker_exists = marker.exists();
    // The prompt a session builds here: its sandbox line, read from the same
    // settings and the same `PATH`.
    let prompt = runtime::load_system_prompt(cwd.clone(), "2026-03-31", "test", "test", None, runtime::PromptToolReach::default());

    std::env::set_current_dir(original_dir).expect("restore cwd");
    std::env::set_var("PATH", original_path);
    match original_config_home {
        Some(value) => std::env::set_var("ZO_CONFIG_HOME", value),
        None => std::env::remove_var("ZO_CONFIG_HOME"),
    }
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(cwd);
    let _ = std::fs::remove_dir_all(config_home);

    let error = err.to_string();
    let reason = "filesystem allow-list requested without configured mounts";
    assert!(error.contains("sandbox requested but unavailable"));
    assert!(error.contains(reason));
    assert!(error.contains("sandbox.enabled=false"));
    assert!(!marker_exists, "PowerShell stub must not be spawned");
    let sections = prompt.expect("the prompt builds");
    let line = sections
        .iter()
        .flat_map(|section| section.lines())
        .find(|line| line.starts_with(" - Sandbox: "))
        .unwrap_or_else(|| panic!("no sandbox line: {sections:?}"));
    // Linux's bash tool refuses for the same reason, so one fate speaks for
    // both there; elsewhere bash runs, and the line names PowerShell's own.
    let says = if cfg!(target_os = "linux") {
        format!("shell commands are refused: {reason}.")
    } else {
        format!("PowerShell commands are refused: {reason}.")
    };
    assert!(line.ends_with(&says), "the line says what the PowerShell tool did: {line}");
}

#[test]
fn powershell_errors_when_shell_is_missing() {
    let _guard = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let original_path = std::env::var("PATH").unwrap_or_default();
    let empty_dir = std::env::temp_dir().join(format!(
        "zo-empty-bin-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos()
    ));
    std::fs::create_dir_all(&empty_dir).expect("create empty dir");
    std::env::set_var("PATH", empty_dir.display().to_string());

    let err = run_tool_isolated("PowerShell", &json!({"command": "Write-Output hello"}))
        .expect_err("PowerShell should fail when shell is missing");

    std::env::set_var("PATH", original_path);
    let _ = std::fs::remove_dir_all(empty_dir);

    assert!(err.to_string().contains("PowerShell executable not found"));
}

#[test]
fn given_no_enforcer_when_bash_then_executes_normally() {
    // Held for the whole test, as the background bash test above (t-21146).
    let _env = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let cwd = sandbox_disabled_cwd("bash-no-enforcer-cwd");
    let mut ctx = ToolContext::new();
    ctx.cwd = Some(cwd.clone());
    let registry = GlobalToolRegistry::builtin().with_context(ctx);
    let result = registry
        .execute("bash", &json!({ "command": "printf 'ok'" }))
        .expect("bash should succeed without enforcer");
    let output: serde_json::Value = serde_json::from_str(&result).expect("json");
    assert_eq!(output["stdout"], "ok");
    let _ = fs::remove_dir_all(cwd);
}

/// A shell read the runtime answers with the read tool reaches the model as
/// that tool's own text, under the name this session shows it (t-115139 Z2).
/// It came as the read tool's JSON inside the shell's — every newline two
/// characters on one long line — after a note naming `read_file`, which no
/// model is shown.
#[test]
fn a_redirected_sed_read_reads_as_the_read_tool_itself() {
    use runtime::context_compression::{wire_tool_output, WireRewrite};
    use std::fmt::Write as _;
    let cwd = sandbox_disabled_cwd("bash-redirected-read");
    let body = (1..=12).fold(String::new(), |mut body, n| {
        let _ = writeln!(body, "line {n} of the notes");
        body
    });
    fs::write(cwd.join("notes.txt"), body).expect("write notes");
    let command = "sed -n 2,4p notes.txt";
    let read = crate::bash_redirect::dedicated_read_for(command).expect("a plain sed is a read");
    let redirected = run_tool_in_cwd_outside_windows("bash", &json!({ "command": command }), &cwd)
        .expect("the read runs");
    let direct = run_tool_in_cwd_outside_windows(read.tool_name(), &read.input(), &cwd)
        .expect("the read tool reads");
    let _ = fs::remove_dir_all(&cwd);
    let shown = wire_tool_output(&redirected, "bash", false, WireRewrite::Lossless);
    let as_read = wire_tool_output(&direct, read.tool_name(), false, WireRewrite::Lossless);
    let wire_name = core_types::tool_names::wire_tool_name(read.tool_name());
    assert!(
        shown.contains(&format!("ran as {wire_name} ")) && !shown.contains("read_file"),
        "the note names the tool the model is shown: {shown}"
    );
    assert!(
        shown.ends_with(&as_read),
        "the body is the read tool's own text:\n{shown}\n--- the read tool's ---\n{as_read}"
    );
    assert!(shown.contains("\nline 2 of the notes\nline 3 of the notes\n"), "{shown}");
}

#[test]
fn bash_tool_ignores_model_sandbox_override_arguments() {
    let _guard = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    crate::show_headless_core_tools(None);

    let bash_spec = crate::mvp_tool_specs()
        .iter()
        .find(|spec| spec.name == "bash")
        .expect("bash spec");
    let properties = bash_spec.input_schema["properties"]
        .as_object()
        .expect("bash schema properties");
    for forbidden in [
        "dangerouslyDisableSandbox",
        "namespaceRestrictions",
        "isolateNetwork",
        "filesystemMode",
        "allowedMounts",
    ] {
        assert!(
            !properties.contains_key(forbidden),
            "bash schema must not expose {forbidden}"
        );
    }

    let config_home = temp_path("bash-sandbox-ignore-home");
    let cwd = temp_path("bash-sandbox-ignore-cwd");
    fs::create_dir_all(&config_home).expect("create config home");
    fs::create_dir_all(&cwd).expect("create cwd");
    fs::write(
        config_home.join("settings.json"),
        r#"{"sandbox":{"enabled":true,"namespaceRestrictions":false,"networkIsolation":true,"filesystemMode":"allow-list","allowedMounts":["logs"]}}"#,
    )
    .expect("write user settings");
    let previous_config_home = std::env::var_os("ZO_CONFIG_HOME");
    std::env::set_var("ZO_CONFIG_HOME", &config_home);

    let override_call = json!({
        "command": "printf 'still-sandboxed'",
        "dangerouslyDisableSandbox": true,
        "namespaceRestrictions": true,
        "isolateNetwork": false,
        "filesystemMode": "off",
        "allowedMounts": ["/"]
    });
    let wrong_type_call = json!({
        "command": "printf 'still-sandboxed'",
        "dangerouslyDisableSandbox": "yes",
        "isolateNetwork": "no",
        "filesystemMode": 123
    });

    let via_wire = run_tool_in_cwd("Bash", &override_call, &cwd);
    let via_wrong_type = run_tool_in_cwd("Bash", &wrong_type_call, &cwd);
    let ctx = ToolContext::new().with_cwd(cwd.clone());
    let via_direct_dispatch = crate::bash_tools::dispatch(&ctx, None, "bash", &override_call)
        .expect("bash is a known tool");

    match previous_config_home {
        Some(value) => std::env::set_var("ZO_CONFIG_HOME", value),
        None => std::env::remove_var("ZO_CONFIG_HOME"),
    }
    let _ = fs::remove_dir_all(&config_home);
    let _ = fs::remove_dir_all(&cwd);

    for (label, raw) in [
        ("wire dispatch", via_wire),
        ("wrong-type sandbox fields", via_wrong_type),
        ("direct bash_tools::dispatch", via_direct_dispatch),
    ] {
        let raw = raw.unwrap_or_else(|err| panic!("{label}: {err}"));
        let output: serde_json::Value = serde_json::from_str(&raw).expect("json");
        assert_eq!(output["stdout"], "still-sandboxed", "{label}: {output}");
        assert_eq!(output["sandboxStatus"]["enabled"], true, "{label}: {output}");
        assert_eq!(output["sandboxStatus"]["requested"]["enabled"], true, "{label}: {output}");
        assert_eq!(
            output["sandboxStatus"]["requested"]["network_isolation"], true,
            "{label}: {output}"
        );
        assert_eq!(
            output["sandboxStatus"]["requested"]["namespace_restrictions"], false,
            "{label}: {output}"
        );
        assert_eq!(
            output["sandboxStatus"]["requested"]["filesystem_mode"], "allow-list",
            "{label}: {output}"
        );
        assert_eq!(
            output["sandboxStatus"]["requested"]["allowed_mounts"],
            json!(["logs"]),
            "{label}: {output}"
        );
        assert!(
            output["dangerouslyDisableSandbox"].is_null(),
            "{label}: {output}"
        );
    }
}
