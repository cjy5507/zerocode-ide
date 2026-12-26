use super::*;
use std::os::unix::fs::PermissionsExt;
use serde_json::{Value, json};

fn write_ledger_door(directory: &std::path::Path, expected: &Value) {
    fs::create_dir_all(directory).unwrap();
    let door = directory.join("zerocode-orc");
    fs::write(&door, r"#!/usr/bin/python3
import json, os, signal, sys, time
from pathlib import Path
base = Path(__file__).parent
args = sys.argv[1:]
assert 'TMUX' not in os.environ and 'TMUX_PANE' not in os.environ
expected = json.loads((base/'expected.json').read_text())
assert os.environ['ZEROCODE_AGENT_TEAM_ID'] == 'fixture-team'
assert os.environ['ZEROCODE_AGENT_TEAM_PANE'] == '%1'
if expected['tokenFile'] is None:
    assert os.environ['ZEROCODE_AGENT_TEAM_TOKEN'] == 'fixture-grant'
    assert 'ZEROCODE_AGENT_TEAM_TOKEN_FILE' not in os.environ
else:
    assert 'ZEROCODE_AGENT_TEAM_TOKEN' not in os.environ
    assert os.environ['ZEROCODE_AGENT_TEAM_TOKEN_FILE'] == expected['tokenFile']
with open(base / 'calls.jsonl', 'a') as f: f.write(json.dumps(args)+'\n')
verb = args[0]
interrupted = base/'interrupted'
if verb == 'agent-list': out={'agents':[{'id':expected['agent'],'takesModel':True,'takesEffort':True,'installed':'yes'}]}
elif verb == 'run-current': out={'runId':None}
elif verb == 'run-create': out={'runId':'run-fixture'}
elif verb == 'task-create': out={'taskId':'t-fixture'}
elif verb == 'dispatch-show': out={'dispatchId':'dp-fixture' if interrupted.exists() else None,'open':True,'lifecycle':[]}
elif verb == 'worker-stop': out={}
elif verb == 'worker-start':
    assert args[args.index('--agent')+1] == expected['agent']
    assert args[args.index('--model')+1] == expected['model']
    if expected['effort'] is None: assert '--effort' not in args
    else: assert args[args.index('--effort')+1] == expected['effort']
    assert ('--worktree' in args) == expected['worktree']
    out={'workerId':'w-fixture','dispatchId':'dp-fixture','pane':'%2','worktree':expected['worktree'],'agent':expected['agent'],'model':expected['model'],'effort':expected['effort'] or 'low'}
elif verb == 'check':
    if expected.get('interrupt') and not interrupted.exists():
        interrupted.write_text('yes')
        os.kill(os.getppid(), signal.SIGINT)
    if '--ack' in args:
        (base/'acked').write_text('yes')
        out={'messages':[]}
    elif (base/'acked').exists(): out={'messages':[]}
    # The worker goes on after an interrupt, but not for ever: a run that waits
    # for its report has to fail its test and not hang it.
    elif interrupted.exists() and time.time() < interrupted.stat().st_mtime + 15: out={'messages':[]}
    else:
        out={'deliveryId':'delivery-fixture','messages':[{'messageId':'m-fixture','from':'worker:w-fixture','source':'agent','trust':'data','dispatchId':'dp-fixture','type':'worker_done','body':json.dumps({'ok':True,'summary':'fixture ledger final report'})}]}
else: raise Exception(args)
if verb in ('run-create','task-create','worker-start','worker-stop') or '--ack' in args: assert '--retry-request' in args
print(json.dumps(out))
").unwrap();
    fs::set_permissions(&door, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(directory.join("expected.json"), expected.to_string()).unwrap();
}

fn ledger_calls(directory: &std::path::Path) -> Vec<Value> {
    let calls = fs::read_to_string(directory.join("calls.jsonl")).unwrap_or_default();
    calls.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

fn assert_one_launch(directory: &std::path::Path, output: &std::process::Output, context: &str) {
    let calls = ledger_calls(directory);
    assert_eq!(calls.iter().filter(|args| args[0] == "worker-start").count(), 1,
        "{context}: {calls:?}; {}", String::from_utf8_lossy(&output.stdout));
    assert!(directory.join("acked").exists(), "completion was not acknowledged");
}

/// Each tool that delegates, with one worker of the ledger to wait for.
fn delegations() -> [(&'static str, Value); 3] {
    let member = json!({"description":"survey fixture", "prompt":"report fixture", "agent":"codex", "model":"exact-model", "effort":"low", "worktree":true, "background":false});
    [
        ("Agent", member.clone()),
        ("SpawnMultiAgent", json!({"agents":[member]})),
        ("Workflow", json!({"name":"ledger fixture","phases":[{"id":"survey","prompt":"report fixture","agent":"codex","model":"exact-model","effort":"low","worktree":true}]})),
    ]
}

/// A run that delegates through the door in `layout`, which interrupts it once
/// the worker is at work if `interrupt` says so.
async fn delegate_through_the_door(layout: &Layout, tool: &str, input: Value, interrupt: bool) -> std::process::Output {
    write_ledger_door(layout.root.path(), &json!({"agent":"codex", "model":"exact-model", "effort":"low", "worktree":true, "tokenFile":null, "interrupt":interrupt}));
    let fake_path = format!("{}:/usr/bin:/bin", layout.root.path().display());
    let service = ScriptedAnthropicService::ledger_spawn(tool, input).await.unwrap();
    run_pipe_with_env(&layout.cwd, &layout.home, &layout.sessions, &layout.state, service.base_url(),
        &["--permission-mode", "danger-full-access"], b"Delegate the fixture survey\n",
        &[("PATH", &fake_path), ("ZEROCODE_AGENT_TEAM_ID", "fixture-team"), ("ZEROCODE_AGENT_TEAM_PANE", "%1"), ("ZEROCODE_AGENT_TEAM_TOKEN", "fixture-grant")]).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_delegation_tools_summon_through_a_hermetic_ledger_door() {
    for (tool, input) in delegations() {
        let layout = Layout::new();
        let output = delegate_through_the_door(&layout, tool, input, false).await;
        assert!(output.status.success(), "{tool}: {}", String::from_utf8_lossy(&output.stderr));
        assert_one_launch(layout.root.path(), &output, "environment-grant ledger should launch once");
    }
}

/// A run that is interrupted tells the worker it waits for to stop before it
/// leaves. The worker is in a pane of its own and would work on for nobody. A
/// workflow is left out: its engine waits for no member it has ended, so the run may
/// be gone before their workers are told.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_an_interrupted_run_stops_its_worker_of_the_ledger() {
    let [one, fan_out, _] = delegations();
    for (tool, input) in [one, fan_out] {
        let layout = Layout::new();
        let output = delegate_through_the_door(&layout, tool, input, true).await;
        let calls = ledger_calls(layout.root.path());
        assert!(!output.status.success(), "{tool}: {}", String::from_utf8_lossy(&output.stdout));
        assert_eq!(calls.iter().filter(|args| args[0] == "worker-stop").count(), 1, "{tool}: {calls:?}");
        assert!(!layout.root.path().join("acked").exists(), "{tool}: the run waited for the worker's report");
    }
}

fn write_hand_started_ledger(layout: &Layout) -> (PathBuf, PathBuf) {
    let application = layout.root.path().join("fixture's application data");
    let hooks = application.join("agent-hooks");
    fs::create_dir_all(hooks.join("panes")).unwrap();
    let endpoint = hooks.join("endpoint.env");
    fs::write(&endpoint, "ZEROCODE_HOOK_PORT=0\n").unwrap();
    let token_file = application.join("private-team-token");
    fs::write(&token_file, "fixture-grant").unwrap();
    let quoted_path = token_file.to_string_lossy().replace('\'', "'\\''");
    fs::write(hooks.join("panes/term-7.env"), format!(
        "ZEROCODE_AGENT_TEAM_ID='fixture-team'\nZEROCODE_AGENT_TEAM_PANE='%1'\nZEROCODE_AGENT_TEAM_TOKEN_FILE='{quoted_path}'\n"
    )).unwrap();
    let door = application.join("orchestration-bin");
    write_ledger_door(&door, &json!({"agent":"zo", "model":"exact-model", "effort":"high", "worktree":false, "tokenFile":token_file}));
    (endpoint, door)
}

/// A hand-started zo has only the pane and endpoint pointers. Its own grant
/// arrives later by file, and the installed door is outside the shell's PATH.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_hand_started_agent_uses_its_own_file_grant_and_installed_door() {
    let layout = Layout::new();
    let (endpoint, door) = write_hand_started_ledger(&layout);
    let input = json!({"description":"survey fixture", "prompt":"report fixture", "model":"exact-model", "effort":"high", "worktree":false, "background":false});
    let service = ScriptedAnthropicService::ledger_spawn("Agent", input).await.unwrap();
    let endpoint = endpoint.to_string_lossy();
    let output = run_pipe_with_env(&layout.cwd, &layout.home, &layout.sessions, &layout.state, service.base_url(),
        &["--permission-mode", "danger-full-access"], b"Delegate the fixture survey\n",
        &[("PATH", "/usr/bin:/bin"), ("ZEROCODE_HOOK_ENDPOINT", endpoint.as_ref()), ("ZEROCODE_PANE_KEY", "term-7")]).unwrap();
    assert_one_launch(&door, &output, "pane-file-grant ledger should launch once");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

/// The same hand-started agent's shell finds that door by name. Nothing put
/// its folder on the shell's PATH, so `zerocode-orc agent-list` — what zo's
/// prompt tells the model to run first — named no command.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_hand_started_agents_shell_finds_the_installed_door_by_name() {
    let layout = Layout::new();
    let (endpoint, door) = write_hand_started_ledger(&layout);
    let service = ScriptedAnthropicService::bash("command -v zerocode-orc", "found the ledger command").await.unwrap();
    let endpoint = endpoint.to_string_lossy();
    let output = run_pipe_with_env(&layout.cwd, &layout.home, &layout.sessions, &layout.state, service.base_url(),
        &["--permission-mode", "danger-full-access"], b"Find the ledger command\n",
        &[("PATH", "/usr/bin:/bin"), ("ZEROCODE_HOOK_ENDPOINT", endpoint.as_ref()), ("ZEROCODE_PANE_KEY", "term-7")]).unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let program = door.join("zerocode-orc");
    let program = program.to_string_lossy();
    assert!(service.request_bodies().await.iter().any(|body| body.contains(program.as_ref())),
        "the shell did not find {program}: {}", String::from_utf8_lossy(&output.stdout));
}

fn requested_native_task(requests: &[String], task: &str) -> bool {
    requests.iter().any(|request| {
        let body: Value = serde_json::from_str(request).unwrap();
        crate::e2e::scripted::user_text_contains(&body, task)
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_full_access_plain_delegation_uses_the_pane_ledger() {
    let layout = Layout::new();
    // A plain delegation gets its own worktree inside a git checkout; outside
    // one the launch is --shared, since no worktree can be cut there.
    fs::create_dir_all(layout.cwd.join(".git")).unwrap();
    let (endpoint, door) = write_hand_started_ledger(&layout);
    let expected_path = door.join("expected.json");
    let mut expected: Value = serde_json::from_slice(&fs::read(&expected_path).unwrap()).unwrap();
    expected["effort"] = Value::Null;
    expected["worktree"] = json!(true);
    fs::write(expected_path, expected.to_string()).unwrap();
    let input = json!({"description":"survey fixture", "prompt":"report fixture",
        "model":"exact-model", "background":false});
    let service = ScriptedAnthropicService::ledger_spawn("Agent", input).await.unwrap();
    let endpoint = endpoint.to_string_lossy();
    let output = run_pipe_with_env(&layout.cwd, &layout.home, &layout.sessions, &layout.state, service.base_url(),
        &["--permission-mode", "danger-full-access"], b"Delegate the fixture survey\n",
        &[("PATH", "/usr/bin:/bin"), ("ZEROCODE_HOOK_ENDPOINT", endpoint.as_ref()), ("ZEROCODE_PANE_KEY", "term-7")]).unwrap();
    assert_one_launch(&door, &output, "full-access plain delegation should use the ledger");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_restricted_plain_delegation_stays_native_with_a_pane_grant() {
    const TASK: &str = "NATIVE_RESTRICTED_CHILD: report the fixture without editing it";
    // Pin restricted modes explicitly: launch defaults depend on workspace
    // trust/config, and this temporary workspace otherwise gets Full Access.
    for mode in ["workspace-write", "read-only"] {
        let layout = Layout::new();
        let (endpoint, door) = write_hand_started_ledger(&layout);
        let input = json!({"description":"survey fixture", "prompt":TASK,
            "subagent_type":"Explore", "background":false});
        let service = ScriptedAnthropicService::ledger_spawn("Agent", input).await.unwrap();
        let args = ["--model", "claude-sonnet-4-6", "--permission-mode", mode];
        let endpoint = endpoint.to_string_lossy();
        let output = run_pipe_with_env(&layout.cwd, &layout.home, &layout.sessions, &layout.state, service.base_url(),
            &args, b"Delegate the fixture survey\n",
            &[("PATH", "/usr/bin:/bin"), ("ZEROCODE_HOOK_ENDPOINT", endpoint.as_ref()), ("ZEROCODE_PANE_KEY", "term-7")]).unwrap();
        assert!(String::from_utf8_lossy(&output.stdout).contains(mode), "fixture did not select {mode}");
        assert!(requested_native_task(&service.request_bodies().await, TASK),
            "restricted plain delegation should reach its native child; {}\n{}",
            String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert!(!door.join("calls.jsonl").exists(), "a restricted native task called the ledger");
    }
}

/// An agent whose own file limits its tools is held to them inside the window
/// too, where a session with full access delegates to the ledger: the helper
/// runs natively with the file's tools. Asked for as a ledger worker it is
/// refused, for a worker there would have every tool.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_an_agent_files_tool_list_holds_where_a_full_access_session_reaches_the_ledger() {
    const TASK: &str = "LIMITED_BY_ITS_FILE_CHILD: report the fixture without editing it";
    for explicit in [false, true] {
        let layout = Layout::new();
        let agents = layout.cwd.join(".zo/agents");
        fs::create_dir_all(&agents).unwrap();
        fs::write(agents.join("reader.md"), "---\ndescription: Reads\ntools: Read\n---\nYou read.\n").unwrap();
        let (endpoint, door) = write_hand_started_ledger(&layout);
        let mut input = json!({"description":"survey fixture", "prompt":TASK,
            "subagent_type":"reader", "background":false});
        if explicit { input["worktree"] = json!(false); }
        let service = ScriptedAnthropicService::ledger_spawn("Agent", input).await.unwrap();
        let endpoint = endpoint.to_string_lossy();
        let output = run_pipe_with_env(&layout.cwd, &layout.home, &layout.sessions, &layout.state, service.base_url(),
            &["--model", "claude-sonnet-4-6", "--permission-mode", "danger-full-access"], b"Delegate the fixture survey\n",
            &[("PATH", "/usr/bin:/bin"), ("ZEROCODE_HOOK_ENDPOINT", endpoint.as_ref()), ("ZEROCODE_PANE_KEY", "term-7")]).unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let requests = service.request_bodies().await;
        assert!(!door.join("calls.jsonl").exists(), "a limited agent was handed to the ledger");
        assert_eq!(requested_native_task(&requests, TASK), !explicit, "{stdout}");
        if explicit {
            assert!(stdout.contains("cannot enforce the tools or permissions an agent's file sets"), "{stdout}");
            continue;
        }
        let child: Value = requests.iter()
            .map(|request| serde_json::from_str(request).unwrap())
            .find(|body| crate::e2e::scripted::user_text_contains(body, TASK))
            .unwrap();
        let offered: Vec<&str> = child["tools"].as_array().unwrap().iter().filter_map(|tool| tool["name"].as_str()).collect();
        assert_eq!(offered, ["Read"], "the file names one tool");
    }
}

/// A helper a skill brings works inside zo where the window's ledger would take
/// any other agent. A person who asked for panes gets one for it too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_skills_helper_works_inside_zo() {
    const TASK: &str = "SKILLS_HELPER: report the fixture without editing it";
    for (asked, file, road) in [
        ("auto", "skills/errands/reader.agent.md", "inside zo"),
        ("panes", "skills/errands/reader.agent.md", "a pane"),
        ("auto", "agents/reader.md", "the ledger"),
    ] {
        let layout = Layout::new();
        for (file, text) in [("skills/errands/SKILL.md", "---\ndescription: Errands\n---\nRun them.\n"), (file, "You read.\n")] {
            let file = layout.cwd.join(".zo").join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        // The window's two doors: each writes down what it is asked, and does nothing.
        let doors = layout.root.path();
        for door in ["tmux", "zerocode-orc"] {
            let (door, asked) = (doors.join(door), doors.join(format!("{door}.asked")));
            fs::write(&door, format!("#!/bin/sh\necho \"$@\" >> '{}'\nexit 1\n", asked.display())).unwrap();
            fs::set_permissions(&door, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = format!("{}:/usr/bin:/bin", doors.display());
        let service = ScriptedAnthropicService::ledger_spawn("Agent",
            json!({"description":"survey fixture", "prompt":TASK, "subagent_type":"reader", "background":false})).await.unwrap();

        let mut run = pty_with_env(&layout, service.base_url(), &interactive_args(),
            &[("PATH", &path), ("TMUX", "/tmp/fixture,0,1"), ("TMUX_PANE", "%1"), ("ZEROCODE_AGENT_TEAM_ID", "fixture-team"),
              ("ZEROCODE_AGENT_TEAM_PANE", "%1"), ("ZEROCODE_AGENT_TEAM_TOKEN", "fixture-grant"), ("ZO_SUBAGENT_MODE", asked)]);
        run.wait_for(READY, TEST_TIMEOUT);
        run.send(b"Delegate the fixture survey\r").unwrap();
        run.wait_for("ledger delegation complete", TEST_TIMEOUT);
        let _ = run.finish();

        let was_asked = |door: &str, verb: &str| {
            fs::read_to_string(doors.join(format!("{door}.asked"))).unwrap_or_default().contains(verb)
        };
        let went: Vec<&str> = [
            ("inside zo", requested_native_task(&service.request_bodies().await, TASK)),
            ("a pane", was_asked("tmux", "split-window")),
            ("the ledger", was_asked("zerocode-orc", "agent-list")),
        ].into_iter().filter(|(_, went)| *went).map(|(road, _)| road).collect();
        assert_eq!(went, [road], "{asked} {file}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_restricted_explicit_ledger_choices_are_refused_without_native_substitution() {
    const TASK: &str = "RESTRICTED_PINNED_CHILD: report the fixture";
    for (key, value) in [("agent", json!("zo")), ("effort", json!("high")), ("worktree", json!(false))] {
        let layout = Layout::new();
        let (endpoint, door) = write_hand_started_ledger(&layout);
        let mut input = json!({"description":"survey fixture", "prompt":TASK,
            "subagent_type":"Explore", "background":false});
        input[key] = value;
        let service = ScriptedAnthropicService::ledger_spawn("Agent", input).await.unwrap();
        let endpoint = endpoint.to_string_lossy();
        let output = run_pipe_with_env(&layout.cwd, &layout.home, &layout.sessions, &layout.state, service.base_url(),
            &["--model", "claude-sonnet-4-6", "--permission-mode", "workspace-write"], b"Delegate the fixture survey\n",
            &[("PATH", "/usr/bin:/bin"), ("ZEROCODE_HOOK_ENDPOINT", endpoint.as_ref()), ("ZEROCODE_PANE_KEY", "term-7")]).unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("ledger worker launch cannot enforce this session's restricted permission mode"), "{key}: {stdout}");
        assert!(!requested_native_task(&service.request_bodies().await, TASK), "{key} was silently substituted");
        assert!(!door.join("calls.jsonl").exists(), "a restricted pinned task called the ledger");
    }
}
