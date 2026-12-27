use super::*;
use serde_json::json;

fn seat() -> Seat {
    Seat { run: "run-1".into(), worker: "w-2".into(), dispatch: "dp-3".into(), task: "t-4".into() }
}

#[test]
fn ledger_road_requires_both_a_team_grant_and_a_door() {
    assert!(!available_from(|_| None, true));
    assert!(!available_from(|_| Some("fixture".into()), false));
    assert!(available_from(|_| Some("fixture".into()), true));
    assert!(has_grant(|key| match key {
        "ZEROCODE_AGENT_TEAM_ID" | "ZEROCODE_AGENT_TEAM_PANE" | "ZEROCODE_AGENT_TEAM_TOKEN_FILE" => Some("fixture".into()),
        _ => None,
    }));
    assert!(!has_grant(|key| (key == "ZEROCODE_PANE_KEY").then(|| "fixture".into())));
}

#[test]
fn argv_preserves_pins_and_hands_the_prompt_over_as_a_file() {
    let launch = Launch { agent: Some("codex".into()), effort: Some("low".into()), worktree: Some(true), selected: true };
    let prompt = "quotes ' \" and $(false) `false`\nnext line";
    let file = TextFile::new(prompt).unwrap();
    let args = start_args(&launch, Some("exact-model"), "t-4", &file, "start-4").unwrap();
    assert_eq!(args[2], "codex");
    assert_eq!(args[5..7], ["--prompt-file", file.path().unwrap()]);
    assert_eq!(std::fs::read_to_string(&args[6]).unwrap(), prompt);
    assert!(args.windows(2).any(|words| words == ["--model", "exact-model"]));
    assert!(args.windows(2).any(|words| words == ["--effort", "low"]));
    assert!(args.contains(&"--worktree".into()));
    for prompt in ["a\u{1f}b", "a\0b"] {
        assert!(TextFile::new(prompt).is_err(), "{prompt:?}");
    }
}

#[test]
fn a_text_file_is_named_by_its_absolute_path() {
    let file = TextFile::new("briefing").unwrap();
    assert!(Path::new(file.path().unwrap()).is_absolute());
}

#[test]
fn a_text_file_is_gone_once_its_value_is() {
    let file = TextFile::new("briefing").unwrap();
    let path = PathBuf::from(file.path().unwrap());
    drop(file);
    assert!(!path.exists(), "{}", path.display());
}

#[cfg(unix)]
#[test]
fn a_text_file_is_readable_by_its_owner_alone() {
    use std::os::unix::fs::PermissionsExt;
    let file = TextFile::new("briefing").unwrap();
    let mode = std::fs::metadata(file.path().unwrap()).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
}

#[test]
fn ledger_mail_keeps_failure_and_structured_output() {
    for ok in [true, false] {
        let message = json!({"type":"worker_done", "from":"worker:w-2", "dispatchId":"dp-3", "body":json!({"ok":ok,"summary":"answer","structured":{"n":2}}).to_string()});
        let result = message_result(&message, &seat()).unwrap();
        assert_eq!(result.status, if ok { "completed" } else { "failed" });
        assert_eq!(result.result.as_deref(), Some("answer"));
        assert_eq!(result.structured, Some(json!({"n":2})));
        assert_eq!(result.failure.is_some(), !ok);
    }
    for kind in ["worker_died", "quota_walled"] {
        let message = json!({"type":kind,"source":"ledger","dispatchId":"dp-3","body":{"workerId":"w-2"}});
        assert_eq!(message_result(&message, &seat()).unwrap().status, "failed");
    }
}

#[test]
fn peer_text_and_other_dispatches_cannot_settle_a_worker() {
    for message in [
        json!({"type":"worker_done","from":"w-other","dispatchId":"dp-3","body":{"ok":true}}),
        json!({"type":"worker_done","from":"worker:w-2","dispatchId":"dp-old","body":{"ok":true}}),
        json!({"type":"worker_done","from":"worker:w-2","dispatchId":"dp-new","body":{"ok":true,"dispatchId":"dp-3"}}),
        json!({"type":"worker_died","source":"agent","dispatchId":"dp-3","body":{"workerId":"w-2"}}),
    ] {
        assert!(message_result(&message, &seat()).is_none());
    }
}

/// The window's file flags, each to the text flag it stands for, so the fake
/// door reads a file the way the window does.
#[cfg(unix)]
fn text_files() -> Value {
    zerocode_core::orchestration::text_file::TEXT_FILE_FLAGS.iter()
        .map(|&(file, text)| (file.to_owned(), Value::from(text)))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

#[cfg(unix)]
#[expect(clippy::too_many_lines, reason = "the fake window is one script, clearer unsplit")]
fn fake_door(root: &std::path::Path, kind: &str, ok: bool) -> Client {
    use std::os::unix::fs::PermissionsExt;
    let program = root.join("zerocode-orc");
    let script = r"#!/usr/bin/python3
import json, os, sys
from pathlib import Path
base = Path(__file__).parent
raw = sys.argv[1:]
assert not any(k.startswith('ZEROCODE_') or k in ('TMUX', 'TMUX_PANE') for k in os.environ)
config = json.loads((base / 'config.json').read_text())
with open(base / 'raw.jsonl', 'a') as f: f.write(json.dumps(raw) + '\n')
# As the window does before any verb reads its words: a file flag becomes the text flag it stands for.
args, at = [], 0
while at < len(raw):
    if raw[at] in config['textFiles']:
        args += [config['textFiles'][raw[at]], Path(raw[at + 1]).read_text(encoding='utf-8')]
        at += 2
    else:
        args.append(raw[at])
        at += 1
with open(base / 'argv.jsonl', 'a') as f: f.write(json.dumps(args) + '\n')
verb = args[0]
kind = config['kind']
down = config.get('unreachable')
# A window too loaded to answer (run-193637): the shim's own words, and the verb does not run. A read of the attempt counts once a worker has started.
if down and verb == down['verb'] and (verb == 'check' or (base/'started').exists()):
    spent = int((base/'unreachable').read_text()) if (base/'unreachable').exists() else 0
    if down['times'] is None or spent < down['times']:
        # In one step: `refused_asks` reads it meanwhile, and a file being written is empty first.
        fresh = base/f'unreachable.{os.getpid()}'
        fresh.write_text(str(spent + 1)); fresh.replace(base/'unreachable')
        print('orchestration: could not reach the window', file=sys.stderr)
        sys.exit(1)
def message(event):
    body = {'ok':config['ok'],'summary':'ledger final answer','workerId':'w-2'}
    # The notice the window's ledger writes when a worker's tab closes under its work (announce_a_death).
    if kind == 'terminal_exited': body = {'workerId':'w-2','agent':'codex','pane':'%2','taskId':'t-4','dispatchId':'dp-3','reason':'the terminal holding this worker exited','taskStatus':'blocked','attemptsLeft':2,'archived':True,'takenOver':False,'checkout':None,'heldByGate':'g-5'}
    return {'messageId':'m-' + base.name + '-' + event, 'from':'worker:w-2' if event == 'worker_done' else 'ledger', 'dispatchId':'dp-3','type':event,'source':'agent' if event == 'worker_done' else 'ledger','body':json.dumps(body)}
event = {'observed_death':'worker_died','terminal_exited':'worker_died','observed_quota':'quota_walled','observed_done':'worker_done','ack_failure':'worker_done','cut_once':'worker_done','slow_start':'worker_done','not_git_once':'worker_done'}.get(kind,kind)
events = [message(event)] if event in ('worker_done','worker_died','quota_walled') else []
if kind == 'quota_then_done': events = [message('quota_walled'),message('worker_done')]
def stop(name, event, at, extra, dispatch='dp-3'):
    body = dict({'workerId':'w-2','dispatchId':dispatch}, **extra)
    return {'messageId':'m-' + base.name + '-' + name, 'from':'ledger', 'dispatchId':dispatch, 'type':event, 'source':'ledger', 'body':json.dumps(body), 'createdMs':at}
def judged(cause): return {'reason':'judged','stalledSinceMs':1000,'cause':cause,'confidence':0.9,'notification':True}
# What the window's ledger delivers to a run about a worker that stops without reporting, in its order (t-146950).
if kind in ('stalled', 'resumed_in'):
    events = [stop('stall','went_quiet',1001,{'reason':'stalled','stalledSinceMs':1000,'notification':True}),
        stop('waiting','went_quiet',1002,{'reason':'waiting_on_mail','idleSinceMs':1000,'notification':True}),
        stop('failed-turn','turn_failed',1003,{'turnEndedMs':1000,'error':'fixture error'}),
        stop('resume-1','resumed',1004,{'attempt':1,'attemptsMax':3,'status':'submitted','typed':True,'settledMs':1004}),
        stop('long-tool','went_quiet',1005,judged('long_running_tool')),
        stop('resume-3','resumed',1006,{'attempt':3,'attemptsMax':3,'status':'not_submitted','typed':True,'settledMs':1006,'ceilingReached':True}),
        stop('finished','went_quiet',1007,judged('finished_without_report')),
        stop('closed','went_quiet',1008,{'episodeClosedBy':'status','quietTurns':2,'notification':True}),
        stop('other-attempt','turn_failed',1009,{'error':'fixture error'},dispatch='dp-9')]
    if kind == 'resumed_in': events = [stop('resume-3','resumed',1500,{'attempt':3,'attemptsMax':3,'status':'submitted','typed':True,'settledMs':1500,'ceilingReached':True})]
    if (base/'more').exists(): events.append(stop('failed-again','turn_failed',3001,{'turnEndedMs':3000,'error':'fixture error'}))
    if (base/'again').exists(): events.append(stop('failed-third','turn_failed',4001,{'turnEndedMs':4000,'error':'fixture error'}))
    if (base/'release').exists(): events.append(message('worker_done'))
if verb == 'run-current': out = {'runId':'run-1','seated':False,'coordinator':{'seat':'team-9/%1','held':True}}  # a worker in another's run (t-147295)
elif verb == 'agent-list': out = {'agents':[{'id':'codex','takesModel':True,'takesEffort':True,'installed':'yes'}]}
elif verb == 'task-create': out = {'taskId':'t-4'}
elif verb == 'dispatch-show':
    if not (base/'started').exists(): out = {'dispatchId':None,'lifecycle':[]}
    else:
        ended = kind in ('observed_death','observed_done') or (base/'stopped').exists()
        out = {'dispatchId':'dp-3','open':not ended,'lifecycle':[e for e in events if e['type'] in ('went_quiet','turn_failed','resumed') or (base/'peeked').exists()]}  # the chair's news of the attempt from the first (t-147295)
elif verb == 'worker-start':
    if kind == 'cut_once' and not (base/'cut').exists():
        (base/'cut').write_text('yes')
        print('orchestration: another pane is still being cut \u2014 ask again in a moment', file=sys.stderr)
        sys.exit(1)
    if kind == 'not_git_once' and '--worktree' in args:
        print('orchestration: the --worktree checkout for t-4 was refused: /tmp/non-git is not inside a git repository', file=sys.stderr)
        sys.exit(1)
    if kind == 'start_fails':
        print('fixture: the window could not open a pane for this agent', file=sys.stderr)
        sys.exit(1)
    if kind == 'slow_start':
        import time
        until = time.time() + 10
        while not (base/'release').exists() and time.time() < until: time.sleep(0.02)
    (base/'started').write_text('yes')
    out = {'workerId':'w-2','dispatchId':'dp-3','agent':'codex','model':'exact-model','effort':'minimal' if 'minimal' in args else 'low','pane':'%2','worktree':'--worktree' in args}
elif verb == 'check':
    if '--ack' in args:
        if kind == 'ack_failure':
            print('fixture acknowledgement unavailable', file=sys.stderr)
            sys.exit(1)
        (base / 'acked').write_text('yes')
        out = {'messages':[]}
    else:
        (base/'peeked').write_text('yes')
        listed = [e for e in events if '--types' not in args or e['type'] in args[args.index('--types') + 1].split(',')]
        out = {'messages':[] if kind.startswith('observed_') or kind == 'timeout' else listed, 'deliveryId':'delivery-' + base.name}
elif verb == 'worker-show':  # the window's rest of the worker's lead: since when, or none while it works
    rest = (base/'rest').read_text().strip() if (base/'rest').exists() else '2000'
    out = {'workerId':'w-2','state':'active','idleSinceMs':None if rest == 'none' else int(rest)}
elif verb == 'worker-stop':
    assert args[args.index('--dispatch')+1] == 'dp-3'
    (base / 'stopped').write_text('yes')
    out = {'state':'stopped'}
else: raise Exception(args)
print(json.dumps(out))
";
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(root.join("config.json"), json!({"kind":kind,"ok":ok,"textFiles":text_files()}).to_string()).unwrap();
    Client { program, run: None }
}

#[cfg(unix)]
#[test]
fn fake_ledger_launch_settles_the_existing_completion_channel_and_acks_afterward() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for (kind, ok, expected) in [("worker_done",true,"completed"),("worker_done",false,"failed"),("worker_died",false,"failed"),("quota_walled",false,"failed"),("timeout",false,"failed"),("cancelled",false,"stopped"),("observed_death",false,"failed"),("observed_quota",false,"failed"),("observed_done",true,"completed"),("quota_then_done",true,"completed"),("ack_failure",true,"completed")] {
        let root = tempfile::tempdir().unwrap();
        let client = fake_door(root.path(), kind, ok);
        let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report the fixture","agent":"codex","model":"exact-model","effort":"low","worktree":true})).unwrap();
        input.launch.selected = true;
        input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-fixture", &root.path().join("store")));
        if kind == "timeout" { input.time_budget = Some(Duration::ZERO); }
        let launch = input.launch.clone();
        validate_catalog(&client, &launch, input.model.as_deref()).unwrap();
        let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input, move |job| { if kind == "cancelled" { job.cancel_signal.abort(); } spawn(&client, &launch, Some("exact-model".into()), job) }, None, None).unwrap();
        let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(10));
        assert_eq!(results.len(), 1, "{kind}");
        assert_eq!(results[0].status, expected, "{kind}: {results:?}");
        if kind.starts_with("observed_") || kind == "ack_failure" {
            assert!(!root.path().join("acked").exists(), "another reader's observation was acknowledged");
            if kind == "observed_quota" { assert!(root.path().join("stopped").exists()); }
        } else {
            let until = Instant::now() + Duration::from_secs(5);
            let receipt = root.path().join(if matches!(kind, "timeout" | "cancelled") { "stopped" } else { "acked" });
            while !receipt.exists() && Instant::now() < until { std::thread::sleep(Duration::from_millis(10)); }
            assert!(receipt.exists(), "{kind} left no receipt");
        }
        if matches!(kind, "quota_then_done" | "ack_failure" | "observed_done") {
            assert!(!root.path().join("stopped").exists(), "a completed worker was stopped");
        }
        let args = std::fs::read_to_string(root.path().join("argv.jsonl")).unwrap();
        assert!(args.contains("--worktree"));
        // The ledger road never reaches for tmux: no word of any call is tmux or a tmux flag. Words, not the
        // file's text — a checkout's folder can spell tmux (t-18917-zo-tmux-tmux went red on that alone).
        let calls: Vec<Vec<String>> = args.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert!(calls.iter().flatten().all(|word| word != "tmux" && !word.starts_with("--tmux")), "{calls:?}");
        assert_eq!(manifest.lifecycle.execution.as_deref(), Some("ledger"));
    }
}

/// A ledger worker is a CLI of its own that builds its own session prompt for its own checkout. The task it is
/// handed carries this agent's role and the delegated work — not a second copy of the launching session's prompt,
/// which the worker would send again in every request (about 17 KB a turn on 2026-10-14) and which names the
/// launching session's directory instead of the worker's.
#[cfg(unix)]
#[test]
fn a_ledger_task_carries_the_agent_role_not_a_second_session_prompt() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "worker_done", true);
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report the fixture","subagent_type":"general-purpose","agent":"codex","model":"exact-model","effort":"low","worktree":true})).unwrap();
    input.launch.selected = true;
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-role", &root.path().join("store")));
    let launch = input.launch.clone();
    let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input, move |job| spawn(&client, &launch, Some("exact-model".into()), job), None, None).unwrap();
    let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(10));
    assert_eq!(results.len(), 1);
    let until = Instant::now() + Duration::from_secs(5);
    while !root.path().join("acked").exists() && Instant::now() < until { std::thread::sleep(Duration::from_millis(10)); }

    let calls: Vec<Vec<String>> = std::fs::read_to_string(root.path().join("argv.jsonl")).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let spec = calls.iter().find(|call| call[0] == "task-create").and_then(|call| call.windows(2).find(|words| words[0] == "--spec")).map(|words| words[1].clone()).expect("task-create carries the task text");
    assert!(calls.iter().any(|call| call[0] == "worker-start" && call.contains(&spec)), "worker-start hands over the same task text");
    let role = super::super::subagent_profile::builtin_harness_instruction("general-purpose");
    assert!(spec.starts_with(&format!("report the fixture\n\nYour role:\n{role}")), "{spec}");
    let session_prompt = runtime::load_system_prompt(std::env::current_dir().unwrap(), core_types::date::current_local_date(), std::env::consts::OS, "unknown", Some("exact-model"), runtime::PromptToolReach::default()).unwrap();
    for section in &session_prompt {
        let section = section.trim();
        assert!(section.is_empty() || !spec.contains(section), "the launching session's prompt reached the worker's task: {section}");
    }
}

/// A launch hands its briefing to the window as one file — `task-create` and
/// `worker-start` name the same one — and leaves no file behind once the start
/// is answered. Inline, a backtick in it drew the shim's warning in front of
/// whatever the window said.
#[cfg(unix)]
#[test]
fn a_launch_hands_its_briefing_over_as_one_file_and_removes_it() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "worker_done", true);
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report `the` fixture","agent":"codex","model":"exact-model","effort":"low","worktree":true})).unwrap();
    input.launch.selected = true;
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-text-file", &root.path().join("store")));
    let launch = input.launch.clone();
    let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input, move |job| spawn(&client, &launch, Some("exact-model".into()), job), None, None).unwrap();
    let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(10));
    assert_eq!(results.len(), 1, "{results:?}");
    let until = Instant::now() + Duration::from_secs(5);
    while !root.path().join("acked").exists() && Instant::now() < until { std::thread::sleep(Duration::from_millis(10)); }
    let raw: Vec<Vec<String>> = std::fs::read_to_string(root.path().join("raw.jsonl")).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let named = |verb: &str, flag: &str| raw.iter().find(|call| call[0] == verb)
        .and_then(|call| call.windows(2).find(|words| words[0] == flag)).map(|words| words[1].clone());
    let briefing = named("task-create", "--spec-file").expect("task-create names its briefing by file");
    assert_eq!(named("worker-start", "--prompt-file").as_deref(), Some(briefing.as_str()), "worker-start names another file");
    assert!(raw.iter().flatten().all(|word| word != "--spec" && word != "--prompt"), "a briefing went inline: {raw:?}");
    assert!(!Path::new(&briefing).exists(), "the briefing outlived its start: {briefing}");
}

/// A reader selects the team leader's checkout by saying so: the window refuses a start
/// that names no placement while another agent works there (t-133029).
#[test]
fn worktree_defaults_to_isolation_and_an_explicit_reader_says_shared() {
    let prompt = TextFile::new("read").unwrap();
    let isolated = start_args(&Launch::default(), None, "t-4", &prompt, "start-4").unwrap();
    assert!(isolated.contains(&"--worktree".into()) && !isolated.contains(&"--shared".into()), "{isolated:?}");
    let reader = Launch { worktree: Some(false), ..Launch::default() };
    let shared = start_args(&reader, None, "t-4", &prompt, "start-4").unwrap();
    assert!(!shared.contains(&"--worktree".into()), "{shared:?}");
    assert!(shared.contains(&"--shared".into()), "a reader named no placement: {shared:?}");
}

#[cfg(unix)]
#[test]
fn reviewer_placement_on_the_first_worker_start_depends_on_an_explicit_role() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for (role, prompt, worktree, expected) in [
        (Some("code-reviewer"), "Read commit HEAD and report findings.", None, "--shared"),
        (Some("code-reviewer"), "Read commit HEAD and report findings.", Some(true), "--worktree"),
        (Some("general-purpose"), "검토 결과를 반영해 고쳐 줘", None, "--worktree"),
        (None, "검토 결과를 반영해 고쳐 줘", None, "--worktree"),
        (Some(" "), "리뷰 결과를 반영해 고쳐 줘", None, "--worktree"),
        (None, "커밋을 검토하고 결과를 보고해 줘", Some(false), "--shared"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let client = fake_door(root.path(), "worker_done", true);
        let mut fields = json!({
            "description":"fixture", "prompt":prompt, "agent":"codex", "worktree":worktree,
        });
        if let Some(role) = role {
            fields["subagent_type"] = json!(role);
        }
        let mut input: AgentInput = serde_json::from_value(fields).unwrap();
        input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-review", &root.path().join("store")));
        let manifest = execute_with_client(input, client, None, None).unwrap();
        let expected_role = role.filter(|role| !role.trim().is_empty()).unwrap_or("general-purpose");
        assert_eq!(manifest.subagent_type.as_deref(), Some(expected_role));
        let results = super::super::wait_for_agent_completions(
            std::slice::from_ref(&manifest.agent_id), Duration::from_secs(10),
        );
        assert_eq!(results[0].status, "completed", "{results:?}");
        let raw = std::fs::read_to_string(root.path().join("raw.jsonl")).unwrap();
        let start = raw.lines().map(|line| serde_json::from_str::<Vec<String>>(line).unwrap())
            .find(|call| call[0] == "worker-start").expect("the first worker-start");
        let placements: Vec<&str> = start.iter().map(String::as_str)
            .filter(|arg| matches!(*arg, "--worktree" | "--shared")).collect();
        assert_eq!(placements, [expected], "worker placement for {role:?}: {prompt}");
    }
}

#[cfg(unix)]
#[test]
fn an_absent_catalog_agent_is_a_blocker_before_any_worker_is_started() {
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "worker_done", true);
    let launch = Launch { agent: Some("unavailable-agent".into()), ..Launch::default() };
    let failure = validate_catalog(&client, &launch, None).unwrap_err().to_string();
    assert!(failure.contains("absent from the ZeroCode catalog"), "{failure}");
    let calls = std::fs::read_to_string(root.path().join("argv.jsonl")).unwrap();
    assert!(!calls.contains("worker-start"));
}

#[cfg(unix)]
#[test]
fn a_different_model_in_the_launch_receipt_stops_that_worker_without_fallback() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "worker_done", true);
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report fixture","agent":"codex","model":"requested-model","effort":"low"})).unwrap();
    input.launch.selected = true;
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-fixture", &root.path().join("store")));
    let launch = input.launch.clone();
    let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input,
        move |job| spawn(&client, &launch, Some("requested-model".into()), job), None, None)
        .unwrap_or_else(|failure| panic!("the launch hands back its starting receipt: {failure}"));
    let failure = settled_failure(&manifest);
    assert!(failure.contains("differs from the requested"), "{failure}");
    assert!(root.path().join("stopped").exists());
    let calls = std::fs::read_to_string(root.path().join("argv.jsonl")).unwrap();
    assert_eq!(calls.lines().filter(|line| line.contains("worker-start")).count(), 1);
}

#[test]
fn the_final_report_keeps_its_commit_and_external_report_pointer() {
    let message = json!({"type":"worker_done", "from":"worker:w-2", "dispatchId":"dp-3",
        "body": {"ok":true,"summary":"implemented","head":"abc123","structured":{"n":2}},
        "payload": "{\"reportPath\":\"/tmp/fixture-report.md\",\"lifetime\":\"ephemeral\"}"});
    let report = message_result(&message, &seat()).unwrap();
    let text = report.result.unwrap();
    assert!(text.contains("implemented"));
    assert!(text.contains("abc123"));
    assert!(text.contains("/tmp/fixture-report.md"));
    assert_eq!(report.structured, Some(json!({"n":2})));
}

#[test]
fn every_native_fork_spelling_is_refused_before_the_ledger_door() {
    for kind in ["fork", "Fork", " FORK "] {
        let input: AgentInput = serde_json::from_value(json!({"description":"fork fixture", "prompt":"continue", "subagent_type":kind})).unwrap();
        let failure = execute(input, None, None).unwrap_err().to_string();
        assert!(failure.contains("cannot inherit a native conversation fork"), "{failure}");
    }
}

#[test]
fn windows_calls_the_powershell_script_without_cmd_rejecting_multiline_prompts() {
    let prompt = "first line\nquotes \" and %PATH% $(literal)";
    let mut command = orchestration_command(Path::new("zerocode-orc.ps1"), true);
    command.args(["worker-start", "--prompt", prompt]);
    assert_eq!(command.get_program(), "powershell.exe");
    let args: Vec<_> = command.get_args().collect();
    assert_eq!(args, ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", "zerocode-orc.ps1", "worker-start", "--prompt", prompt]);
}

#[test]
fn the_door_accepts_the_tmux_pane_spelling_of_a_complete_team_grant() {
    assert!(available_from(|key| match key {
        "ZEROCODE_AGENT_TEAM_ID" | "ZEROCODE_AGENT_TEAM_TOKEN_FILE" | "TMUX_PANE" => Some("fixture".into()),
        _ => None,
    }, true));
}

#[test]
fn a_separator_in_the_captured_run_is_refused_before_starting_a_process() {
    let client = Client { program: PathBuf::from("missing-ledger-fixture"), run: Some("run-1\u{1f}other".into()) };
    let failure = client.read(&["run-show"]).unwrap_err().to_string();
    assert!(failure.contains("separator byte"), "{failure}");
}

/// The ledger fills what a launch left open — Jev picks the effort, or the model,
/// when the caller named none (t-14437) — and that choice is not a deviation: a
/// receipt is held only to what this launch pinned. Before, every launch that
/// named no effort was stopped as "differs from the requested" the moment its
/// worker came up (a person's zo session, 2026-10-01).
#[cfg(unix)]
#[test]
fn what_the_ledger_chose_for_an_unpinned_choice_is_honoured() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for (pinned, model) in [(json!({"agent":"codex","model":"exact-model"}), Some("exact-model")), (json!({"agent":"codex"}), None)] {
        let root = tempfile::tempdir().unwrap();
        let client = fake_door(root.path(), "worker_done", true);
        let mut fields = json!({"description":"survey fixture","prompt":"report fixture"});
        for (key, value) in pinned.as_object().unwrap() { fields[key] = value.clone(); }
        let mut input: AgentInput = serde_json::from_value(fields).unwrap();
        input.launch.selected = true;
        input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-fixture", &root.path().join("store")));
        let launch = input.launch.clone();
        let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input,
            move |job| spawn(&client, &launch, model.map(str::to_owned), job), None, None)
            .unwrap_or_else(|failure| panic!("{pinned}: {failure}"));
        let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(10));
        assert_eq!(results[0].status, "completed", "{pinned}: {results:?}");
        assert!(!root.path().join("stopped").exists(), "{pinned}: the worker the ledger chose for was stopped");
    }
}

/// What a launch did pin stays pinned: an effort the receipt changed stops that
/// worker, as a changed model always did.
#[cfg(unix)]
#[test]
fn a_pinned_effort_the_receipt_changed_stops_that_worker() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "worker_done", true);
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report fixture","agent":"codex","model":"exact-model","effort":"high"})).unwrap();
    input.launch.selected = true;
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-fixture", &root.path().join("store")));
    let launch = input.launch.clone();
    let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input,
        move |job| spawn(&client, &launch, Some("exact-model".into()), job), None, None)
        .unwrap_or_else(|failure| panic!("the launch hands back its starting receipt: {failure}"));
    let failure = settled_failure(&manifest);
    assert!(failure.contains("differs from the requested"), "{failure}");
    assert!(root.path().join("stopped").exists());
}

/// The window refuses a worker-start while it is still cutting another pane and
/// says to ask again in a moment; nothing was started, so the launch asks again
/// under a new request name and the worker comes up. Before, the refusal ended
/// the spawn ("another pane is still being cut", a person's zo session).
#[cfg(unix)]
#[test]
fn a_start_refused_while_another_pane_is_cut_is_asked_again() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "cut_once", true);
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report fixture","agent":"codex","model":"exact-model","effort":"low"})).unwrap();
    input.launch.selected = true;
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-fixture", &root.path().join("store")));
    let launch = input.launch.clone();
    let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input,
        move |job| spawn(&client, &launch, Some("exact-model".into()), job), None, None)
        .unwrap_or_else(|failure| panic!("{failure}"));
    let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(20));
    assert_eq!(results[0].status, "completed", "{results:?}");
    let starts: Vec<Vec<String>> = std::fs::read_to_string(root.path().join("argv.jsonl")).unwrap().lines()
        .map(|line| serde_json::from_str::<Vec<String>>(line).unwrap())
        .filter(|args| args[0] == "worker-start").collect();
    assert_eq!(starts.len(), 2, "{starts:?}");
    let retry = |args: &Vec<String>| args[args.iter().position(|word| word == "--retry-request").unwrap() + 1].clone();
    assert_ne!(retry(&starts[0]), retry(&starts[1]), "the second ask reused the refused request's name");
}

/// What a launch left in the store the screen reads: the manifest's JSON.
fn stored_manifest(manifest: &AgentOutput) -> Value {
    serde_json::from_str(&std::fs::read_to_string(&manifest.manifest_file).unwrap()).unwrap()
}

/// t-69472: the parent's spawn cell finds a running helper through the
/// manifest it reads in the session's store: `running`, under the session,
/// with the `tool_use` id of the call that spawned it. A general-purpose
/// `Agent` call that runs in this process leaves one.
#[test]
fn an_agent_call_in_this_process_leaves_a_running_manifest_with_its_call() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report the fixture","subagent_type":"general-purpose"})).unwrap();
    input.tool_call_id = Some("toolu_c69472_inline".into());
    input.parent_session_id = Some("session-c69472".into());
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("session-c69472", &root.path().join("store")));
    let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input, |_job| Ok(()), None, None)
        .unwrap_or_else(|failure| panic!("{failure}"));
    let stored = stored_manifest(&manifest);
    assert_eq!(stored["status"], "running", "{stored}");
    assert_eq!(stored["toolCallId"], "toolu_c69472_inline", "{stored}");
    assert_eq!(stored["parentSessionId"], "session-c69472", "{stored}");
    assert_ne!(stored["execution"], "ledger", "{stored}");
}

/// t-69472: the same call inside ZeroCode opens a ledger worker, and leaves
/// the same manifest while the worker runs — `running`, under the session,
/// with the call's `tool_use` id — and `execution: ledger`, which tells the
/// screen the helper runs in a tab of its own.
#[cfg(unix)]
#[test]
fn an_agent_call_that_opens_a_ledger_worker_leaves_a_running_manifest_with_its_call() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    // A worker that keeps running until it is stopped: it never reports.
    let client = fake_door(root.path(), "running", true);
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report the fixture","subagent_type":"general-purpose","agent":"codex","model":"exact-model","effort":"low","worktree":true})).unwrap();
    input.launch.selected = true;
    input.tool_call_id = Some("toolu_c69472_ledger".into());
    input.parent_session_id = Some("session-c69472".into());
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("session-c69472", &root.path().join("store")));
    let launch = input.launch.clone();
    let cancel = std::sync::Arc::new(Mutex::new(None));
    let kept = std::sync::Arc::clone(&cancel);
    let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input, move |job| {
        *kept.lock().unwrap() = Some(job.cancel_signal.clone());
        spawn(&client, &launch, Some("exact-model".into()), job)
    }, None, None)
    .unwrap_or_else(|failure| panic!("{failure}"));
    let stored = stored_manifest(&manifest);
    assert_eq!(stored["status"], "running", "{stored}");
    assert_eq!(stored["toolCallId"], "toolu_c69472_ledger", "{stored}");
    assert_eq!(stored["parentSessionId"], "session-c69472", "{stored}");
    assert_eq!(stored["execution"], "ledger", "{stored}");

    // The worker is stopped, and its watch ends, before the store goes.
    cancel.lock().unwrap().take().expect("the launch's cancel signal").abort();
    let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(10));
    assert_eq!(results.len(), 1, "{results:?}");
}

/// The one completion a launch settles with, which must be a failure: its error.
#[cfg(unix)]
fn settled_failure(manifest: &AgentOutput) -> String {
    let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(10));
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0].status, "failed", "{results:?}");
    results[0].error.clone().unwrap_or_default()
}

/// How much longer the call's own part takes on a loaded machine than on a
/// quiet one: its three fixture processes (run-current, task-create,
/// dispatch-show) took 3.6 s in all on gate l87f, where the same test run on
/// its own took 0.8 s, at load 15 too. The test adds it before the
/// worker-start is even asked (t-84792).
#[cfg(unix)]
const LOADED_CALL: Duration = Duration::from_millis(1_200);

/// Adversarial review A (Z7): the window opening a worker's pane held the
/// parent's turn for the whole worker-start (8.6–9.8 s on 2026-10-27). The
/// start runs in the background now, so the `Agent` call hands back its
/// starting receipt at once. The fixture answers worker-start after ten
/// seconds unless the test lets it go, which it does once the call returned.
///
/// The order is the evidence, not the time (t-84792): the fixture writes
/// `started` just before it answers worker-start, so a call that returns
/// while `started` is missing returned before the answer, however long its
/// own part took. A worker that is not bound yet is no such evidence: the
/// binding is written after the answer and the receipt checks.
#[cfg(unix)]
#[test]
fn an_agent_call_returns_before_a_slow_worker_start_answers() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "slow_start", true);
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report the fixture","agent":"codex","model":"exact-model","effort":"low","worktree":true})).unwrap();
    input.launch.selected = true;
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-slow-start", &root.path().join("store")));
    let launch = input.launch.clone();
    let began = Instant::now();
    let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input,
        move |job| {
            std::thread::sleep(LOADED_CALL);
            spawn(&client, &launch, Some("exact-model".into()), job)
        }, None, None)
        .unwrap_or_else(|failure| panic!("{failure}"));
    let took = began.elapsed();
    let answered = root.path().join("started").exists();
    std::fs::write(root.path().join("release"), "go").unwrap();
    assert!(!answered, "the Agent call returned after the worker-start answered, in {took:?}");
    // The number a hand-in quotes: `cargo test ... -- --nocapture` prints it.
    println!("the Agent call returned in {} ms", took.as_millis());
    assert_eq!(manifest.status, "running");
    let start = Start { run: "run-1".into(), task: "t-4".into(), retry_request: format!("zo-start-{}", manifest.agent_id) };
    assert_eq!(manifest.lifecycle.ledger_start.as_ref(), Some(&start), "the starting receipt");
    assert!(manifest.lifecycle.ledger.is_none(), "no worker is bound yet");
    let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(20));
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0].status, "completed", "{results:?}");
    let stored = stored_manifest(&manifest);
    assert!(stored.get("ledgerStart").is_none(), "the bound worker left its starting receipt behind: {stored}");
    assert_eq!(stored["ledger"]["worker"], "w-2", "{stored}");
    // The tool result names the start, and nothing else of the launch.
    let receipt: Value = serde_json::from_str(&crate::misc_tools::running_background_agent_result(&manifest, None).unwrap()).unwrap();
    super::super::clear_background_agent(&manifest.agent_id);
    assert_eq!(receipt["ledgerStart"], json!({"run":"run-1","task":"t-4","retryRequest":start.retry_request}), "{receipt}");
}

/// A person's `SubagentStart` and `SubagentStop` hooks run for a ledger worker
/// as for any helper, once each, and its result says how long it worked.
#[cfg(unix)]
#[test]
fn a_ledger_helper_runs_the_persons_hooks_and_says_its_time() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "worker_done", true);
    let seen = root.path().join("hooks.txt");
    let hook = |word: &str| vec![format!("echo {word} >> '{}'", seen.display())];
    let handed_on = crate::HandedOn {
        hooks: runtime::RuntimeHookConfig::default().with_subagent_lifecycle(hook("start"), hook("stop")),
        ..Default::default()
    };
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report the fixture","agent":"codex","model":"exact-model","effort":"low","worktree":true})).unwrap();
    input.launch.selected = true;
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-hooks", &root.path().join("store")));
    let launch = input.launch.clone();
    let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input,
        move |job| spawn(&client, &launch, Some("exact-model".into()), job), None, Some(&handed_on))
        .unwrap_or_else(|failure| panic!("{failure}"));
    let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(20));
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0].status, "completed", "{results:?}");
    assert_eq!(std::fs::read_to_string(&seen).unwrap_or_default(), "start\nstop\n");
    assert!(results[0].run.elapsed.is_some(), "{results:?}");
}

/// A worker-start the window refuses reaches the parent through the
/// completion channel every agent settles through: the `Agent` call has
/// already returned its receipt by then.
#[cfg(unix)]
#[test]
fn a_refused_worker_start_comes_back_through_the_completion_channel() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "start_fails", true);
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report the fixture","agent":"codex","model":"exact-model","effort":"low","worktree":true})).unwrap();
    input.launch.selected = true;
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-start-fails", &root.path().join("store")));
    let launch = input.launch.clone();
    let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input,
        move |job| spawn(&client, &launch, Some("exact-model".into()), job), None, None)
        .unwrap_or_else(|failure| panic!("a refused start still hands back the starting receipt: {failure}"));
    let failure = settled_failure(&manifest);
    assert!(failure.contains("could not open a pane for this agent"), "{failure}");
    assert!(!root.path().join("started").exists());
    assert!(!root.path().join("stopped").exists(), "no worker started, so none is stopped");
    let stored = stored_manifest(&manifest);
    assert_eq!(stored["status"], "failed", "{stored}");
    assert!(stored.get("ledgerStart").is_none(), "a failed start left its starting receipt behind: {stored}");
}

/// t-146897: seven of the fourteen workers zo's `Agent` calls opened in tabs after 1.1.184 ended
/// as `worker_died` "the terminal holding this worker exited" — each because the window closed the
/// worker's tab while it ran (its close record names the same second; its log names a person's click
/// on the close button for the one it still holds). The manifest takes the shape those seven left:
/// lane.started → lane.blocked → lane.failed. The failure is what the main model reads,
/// and the ledger's notice alone named no next step: after two of the seven the main model delegated
/// the same work again within half a minute, and the person closed that tab too.
#[cfg(unix)]
#[test]
fn a_worker_whose_tab_closed_tells_the_main_model_what_to_do_before_delegating_again() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "terminal_exited", false);
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report the fixture","agent":"codex","model":"exact-model","effort":"low","worktree":true})).unwrap();
    input.launch.selected = true;
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-terminal-exited", &root.path().join("store")));
    let launch = input.launch.clone();
    let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input,
        move |job| spawn(&client, &launch, Some("exact-model".into()), job), None, None)
        .unwrap_or_else(|failure| panic!("{failure}"));
    let failure = settled_failure(&manifest);
    let stored = stored_manifest(&manifest);
    let events: Vec<&str> = stored["laneEvents"].as_array().unwrap().iter().map(|event| event["event"].as_str().unwrap()).collect();
    assert_eq!(events, ["lane.started", "lane.blocked", "lane.failed"], "{stored}");
    assert!(failure.contains("`zerocode-orc worker-read --worker w-2 --run run-1`"), "{failure}");
    assert!(failure.contains("A person closing the worker's tab ends it this same way; if they did, ask them"), "{failure}");
    assert!(failure.contains(r#""heldByGate":"g-5""#), "the ledger's notice keeps its ids: {failure}");
}

/// A worker the restart could not bring back left no tab anybody closed: its failure says no such thing.
#[test]
fn a_worker_the_restart_lost_names_no_closed_tab() {
    let notice = json!({"workerId":"w-2","reason":zerocode_core::orchestration::NOT_RESUMED,"archived":false});
    let message = json!({"type":"worker_died","source":"ledger","dispatchId":"dp-3","body":notice});
    let failure = message_result(&message, &seat()).unwrap().failure.unwrap();
    assert!(failure.contains(zerocode_core::orchestration::NOT_RESUMED), "{failure}");
    assert!(!failure.contains("worker-read") && !failure.contains("closing the worker's tab"), "{failure}");
}

/// t-146950 (and its review): which of the window's letters say this attempt's worker stopped
/// before it reported, a line each. The stall seat's readings are told only for a silence the
/// worker does not leave by itself; the notices that also come to healthy workers (a pane gone
/// still, a worker waiting on mail, a quota lifted) and a closed silence's summary are not.
#[test]
fn only_a_stop_the_worker_does_not_leave_by_itself_says_it_stopped() {
    let letter = |kind: &str, mut body: Value| { body["workerId"] = json!("w-2"); json!({"type":kind,"source":"ledger","dispatchId":"dp-3","body":body.to_string()}) };
    let judged = |cause: &str| letter("went_quiet", json!({"reason":"judged","cause":cause,"stalledSinceMs":1000,"notification":true}));
    for (cause, told) in [("finished_without_report", true), ("auth_failure", true), ("quota_wall", true), ("classifier_decline", true),
        ("waiting_on_own_cli_question", true), ("long_running_tool", false), ("human_took_over", false), ("transient_api_error", false), ("unknown", false)] {
        let said = stop_news(&judged(cause), &seat());
        assert_eq!(said.is_some(), told, "{cause}: {said:?}");
        if let Some((kind, words, after)) = said { assert_eq!((kind, after), ("went_quiet", None)); assert!(words.contains(cause), "{words}"); }
    }
    for (body, why) in [
        (json!({"reason":"stalled","stalledSinceMs":1000,"notification":true}), "a pane gone still, as a worker waiting on its build job is"),
        (json!({"reason":"waiting_on_mail","notification":true}), "a worker waiting on mail"),
        (json!({"reason":"unread_mail","notification":true}), "a worker with unread mail"),
        (json!({"reason":"quota_lifted","notification":true}), "a quota lifted"),
        (json!({"episodeClosedBy":"status","notification":true}), "a closed silence's summary"),
        (json!({"turnEndedMs":1000,"notification":false}), "a per-turn row"),
        (json!({"reason":"never_spoke"}), "a worker that never spoke"),
    ] {
        assert_eq!(stop_news(&letter("went_quiet", body), &seat()), None, "{why}");
    }
    assert_eq!(stop_news(&letter("turn_failed", json!({"error":"overloaded"})), &seat()).map(|(kind, _, after)| (kind, after)), Some(("turn_failed", None)));
    assert_eq!(stop_news(&letter("resumed", json!({"attempt":1,"status":"submitted"})), &seat()), None, "a continuation before the last");
    let went_in = stop_news(&letter("resumed", json!({"attempt":3,"status":"submitted","typed":true,"settledMs":1500,"ceilingReached":true})), &seat()).unwrap();
    assert_eq!((went_in.0, went_in.2), ("resume_ceiling", Some(1500)), "a last continuation that went in stands only after a rest past it");
    assert!(went_in.1.contains("stopped again after the window typed its last automatic continuation"), "{}", went_in.1);
    for (typed, clause) in [(true, true), (false, false)] {
        let lost = stop_news(&letter("resumed", json!({"attempt":3,"status":"not_submitted","typed":typed,"ceilingReached":true})), &seat()).unwrap();
        assert_eq!((lost.0, lost.2), ("resume_ceiling", None));
        assert!(lost.1.contains("last automatic continuation did not go in"), "{}", lost.1);
        assert_eq!(lost.1.contains("may sit in the worker's composer"), clause, "{}", lost.1);
    }
    let mut another = letter("turn_failed", json!({}));
    another["dispatchId"] = json!("dp-9");
    assert_eq!(stop_news(&another, &seat()), None, "another attempt");
    let mut own_word = letter("turn_failed", json!({}));
    own_word["source"] = json!("agent");
    assert_eq!(stop_news(&own_word, &seat()), None, "a letter not the ledger's");
    assert_eq!(stop_news(&json!({"type":"turn_failed","source":"ledger","dispatchId":"dp-3","body":json!({"workerId":"w-9"}).to_string()}), &seat()), None, "another worker");
}

#[test]
fn stop_news_identifies_unanswered_exhaustion_without_exposing_raw_errors() {
    let letter = |error: &str| {
        json!({
            "type": "turn_failed",
            "source": "ledger",
            "dispatchId": "dp-3",
            "body": json!({"workerId": "w-2", "error": error}).to_string(),
        })
    };

    let fixed = zerocode_core::orchestration::format_unanswered_turn_failure(6);
    let (kind, words, after) = stop_news(&letter(&fixed), &seat()).expect("unanswered stop");
    assert_eq!((kind, after), ("turn_failed", None));
    assert!(words.contains("6 empty-response attempts"), "{words}");

    for raw in [
        "secret raw provider error",
        "empty response retries exhausted after 6 attempts: secret raw error",
        "empty response retries exhausted after 0 attempts",
    ] {
        let (kind, words, after) = stop_news(&letter(raw), &seat()).expect("generic turn_failed");
        assert_eq!((kind, after), ("turn_failed", None));
        assert_eq!(
            words,
            "ended a turn on an error its CLI named, without reporting"
        );
        assert!(!words.contains("secret"), "{words}");
    }
}

/// A running manifest of a launch this process holds, for a stop to be written on.
#[cfg(unix)]
fn running_manifest(root: &std::path::Path) -> AgentOutput {
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report the fixture","subagent_type":"general-purpose"})).unwrap();
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-stalled", &root.join("store")));
    super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input, |_job| Ok(()), None, None)
        .unwrap_or_else(|failure| panic!("{failure}"))
}

/// The stalled notices the channel holds for `agent_id`, in the order they were told: status
/// `stalled` under the `#stalled` suffix, the wire the main's pump reads.
#[cfg(unix)]
fn stalled_told(rx: &mut tokio::sync::mpsc::UnboundedReceiver<AgentCompletion>, agent_id: &str) -> Vec<String> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .filter(|told| told.status == "stalled" && told.agent_id == format!("{agent_id}#stalled"))
        .map(|told| told.error.unwrap_or_default())
        .collect()
}

/// A watch's memory of stops, as `watch` begins it.
#[cfg(unix)]
fn fresh_heard() -> Heard {
    Heard::default()
}

/// t-146950 review 3: one silence is told once, whichever letters speak of it (a failed turn,
/// a lost last continuation, the stall seat's reading), and the newest of them is the one told;
/// a stop the worker has already left is not told, and a new stop in a new silence is. The
/// manifest keeps the latest stop, and no letter is acknowledged.
#[cfg(unix)]
#[test]
fn a_silence_is_told_once_and_a_new_one_after_the_worker_worked_again() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "stalled", true);
    // The seat's worker was started: its attempt has a record.
    std::fs::write(root.path().join("started"), "yes").unwrap();
    let manifest = running_manifest(root.path());
    let mut rx = super::super::register_agent_completion_channel();
    super::super::mark_background_agent(manifest.agent_id.clone());
    let mut heard = fresh_heard();
    let mut look = |rest: &str, more: Option<&str>| {
        std::fs::write(root.path().join("rest"), rest).unwrap();
        if let Some(more) = more { std::fs::write(root.path().join(more), "yes").unwrap(); }
        for _ in 0..2 { heed_stops(&client, &seat(), &manifest, &mut heard); }
        stalled_told(&mut rx, &manifest.agent_id)
    };
    let first = look("2000", None);
    let stored = stored_manifest(&manifest);
    // It works again, and the letter of a failed turn it has already left behind comes: nothing to tell, then or later.
    let while_working = look("none", Some("more"));
    let left_behind = look("3000", None);
    // A new failed turn in a new silence is told.
    let new_rest = look("4000", Some("again"));
    super::super::clear_agent_completion_channel_for_tests();
    super::super::clear_background_agent(&manifest.agent_id);
    assert_eq!(first.len(), 1, "{first:#?}");
    assert!(first[0].starts_with("went quiet without reporting, and the window read its silence as finished_without_report"), "{first:#?}");
    assert!(first[0].contains("Read its screen before you decide: `zerocode-orc worker-read --worker w-2 --run run-1`"), "{}", first[0]);
    assert!(first[0].contains("SendMessage") && first[0].contains("StopAgent") && first[0].contains("ask the person"), "{}", first[0]);
    assert_eq!(stored["status"], "running", "{stored}");
    assert_eq!(stored["ledgerStop"], json!({"kind":"went_quiet","atMs":1007}), "{stored}");
    assert!(while_working.is_empty(), "{while_working:#?}");
    assert!(left_behind.is_empty(), "{left_behind:#?}");
    assert_eq!(new_rest.len(), 1, "{new_rest:#?}");
    assert!(new_rest[0].starts_with("ended a turn on an error its CLI named"), "{new_rest:#?}");
    let calls = std::fs::read_to_string(root.path().join("argv.jsonl")).unwrap();
    assert!(calls.lines().all(|call| !call.contains("--ack")), "a stop letter was acknowledged: {calls}");
}

/// Review t-147804 14: one silence has one stop, on the screen as to the main model — the one it
/// was told; a later letter of the same silence changes neither — and a stop after the last
/// continuation is dated by the rest it came at, not by the continuation's letter before it.
#[cfg(unix)]
#[test]
fn the_screen_keeps_the_stop_the_main_model_was_told_dated_by_its_rest() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "stalled", true);
    // The seat's worker was started: its attempt has a record (the stops are read from it, t-147295).
    std::fs::write(root.path().join("started"), "yes").unwrap();
    let manifest = running_manifest(root.path());
    let mut rx = super::super::register_agent_completion_channel();
    super::super::mark_background_agent(manifest.agent_id.clone());
    let mut heard = fresh_heard();
    heed_stops(&client, &seat(), &manifest, &mut heard);
    let told = stalled_told(&mut rx, &manifest.agent_id);
    // A later letter of the same silence (the worker still rests since 2000).
    std::fs::write(root.path().join("more"), "yes").unwrap();
    heed_stops(&client, &seat(), &manifest, &mut heard);
    let told_again = stalled_told(&mut rx, &manifest.agent_id);
    let stored = stored_manifest(&manifest);
    // A last continuation that went in (its letter at 1500), and the rest after it (1600).
    let resumed_root = tempfile::tempdir().unwrap();
    std::fs::write(resumed_root.path().join("rest"), "1600").unwrap();
    let resumed_client = fake_door(resumed_root.path(), "resumed_in", true);
    std::fs::write(resumed_root.path().join("started"), "yes").unwrap();
    let resumed = running_manifest(resumed_root.path());
    heed_stops(&resumed_client, &seat(), &resumed, &mut fresh_heard());
    let resumed_stored = stored_manifest(&resumed);
    super::super::clear_agent_completion_channel_for_tests();
    super::super::clear_background_agent(&manifest.agent_id);
    assert_eq!(told.len(), 1, "{told:#?}");
    assert!(told[0].starts_with("went quiet without reporting"), "{told:#?}");
    assert!(told_again.is_empty(), "{told_again:#?}");
    assert_eq!(stored["ledgerStop"], json!({"kind":"went_quiet","atMs":1007}), "the stop it was told: {stored}");
    assert_eq!(resumed_stored["ledgerStop"], json!({"kind":"resume_ceiling","atMs":1600}), "{resumed_stored}");
}

/// t-146950: a main model blocked on the `Agent` call cannot read a notice, so none is told
/// while it waits; the manifest has the stop for the screen at once, and the stop is told
/// once the call is in the background.
#[cfg(unix)]
#[test]
fn a_stop_waits_for_the_main_model_to_stop_waiting_on_the_call() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "stalled", true);
    std::fs::write(root.path().join("started"), "yes").unwrap();
    let manifest = running_manifest(root.path());
    let mut rx = super::super::register_agent_completion_channel();
    let mut heard = fresh_heard();
    heed_stops(&client, &seat(), &manifest, &mut heard);
    let while_blocked = stalled_told(&mut rx, &manifest.agent_id);
    let stored = stored_manifest(&manifest);
    super::super::mark_background_agent(manifest.agent_id.clone());
    heed_stops(&client, &seat(), &manifest, &mut heard);
    let in_background = stalled_told(&mut rx, &manifest.agent_id);
    super::super::clear_agent_completion_channel_for_tests();
    super::super::clear_background_agent(&manifest.agent_id);
    assert!(while_blocked.is_empty(), "{while_blocked:#?}");
    assert_eq!(stored["ledgerStop"]["kind"], "went_quiet", "{stored}");
    assert_eq!(in_background.len(), 1, "{in_background:#?}");
}

/// t-146950, t-147295: the watch tells the main model of a stopped worker once while it runs, and
/// the worker's report still settles the call afterwards; no stop letter is acknowledged on the
/// way. This zo works in another's run, so the ledger's letters about the worker it summoned are
/// that run's chair's mail: the watch reads them in the attempt's record and never reads the
/// chair's mail.
#[cfg(unix)]
#[test]
fn a_worker_that_stopped_and_then_reported_is_told_once_and_still_completes() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "stalled", true);
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report the fixture","agent":"codex","model":"exact-model","effort":"low","worktree":true})).unwrap();
    input.launch.selected = true;
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-stalled-watch", &root.path().join("store")));
    let launch = input.launch.clone();
    let mut rx = super::super::register_agent_completion_channel();
    let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input,
        move |job| { super::super::mark_background_agent(job.manifest.agent_id.clone()); spawn(&client, &launch, Some("exact-model".into()), job) }, None, None)
        .unwrap_or_else(|failure| panic!("{failure}"));
    let until = Instant::now() + Duration::from_secs(10);
    let mut said = Vec::new();
    while said.is_empty() && Instant::now() < until {
        said.extend(stalled_told(&mut rx, &manifest.agent_id));
        std::thread::sleep(Duration::from_millis(20));
    }
    // More looks of the watch, which must tell nothing again.
    std::thread::sleep(Duration::from_millis(2_500));
    said.extend(stalled_told(&mut rx, &manifest.agent_id));
    std::fs::write(root.path().join("release"), "yes").unwrap();
    let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(10));
    super::super::clear_agent_completion_channel_for_tests();
    super::super::clear_background_agent(&manifest.agent_id);
    assert_eq!(said.len(), 1, "{said:#?}");
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0].status, "completed", "{results:?}");
    let calls: Vec<Vec<String>> = std::fs::read_to_string(root.path().join("argv.jsonl")).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert!(calls.iter().all(|call| call[0] != "inbox"), "the watch read the chair's mail: {calls:?}");
    assert!(calls.iter().filter(|call| call.contains(&"--ack".to_owned())).all(|call| !call.join(" ").contains("went_quiet")), "{calls:?}");
}

/// t-146950 review 5: a last continuation that went in tells nothing while the worker runs on
/// it, nor in the rest it was typed into; once the worker rests after it, the watch tells the
/// main model that it stopped again, and not that nothing was ever continued.
#[cfg(unix)]
#[test]
fn a_watch_tells_a_last_continuation_that_went_in_only_once_the_worker_rests_after_it() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("rest"), "none").unwrap();
    let client = fake_door(root.path(), "resumed_in", true);
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report the fixture","agent":"codex","model":"exact-model","effort":"low","worktree":true})).unwrap();
    input.launch.selected = true;
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-resumed-watch", &root.path().join("store")));
    let launch = input.launch.clone();
    let mut rx = super::super::register_agent_completion_channel();
    let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input,
        move |job| { super::super::mark_background_agent(job.manifest.agent_id.clone()); spawn(&client, &launch, Some("exact-model".into()), job) }, None, None)
        .unwrap_or_else(|failure| panic!("{failure}"));
    let mut said = Vec::new();
    for rest in ["none", "1400"] {
        std::fs::write(root.path().join("rest"), rest).unwrap();
        std::thread::sleep(Duration::from_millis(2_500));
        said.push(stalled_told(&mut rx, &manifest.agent_id));
    }
    std::fs::write(root.path().join("rest"), "1600").unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    let mut rested = Vec::new();
    while rested.is_empty() && Instant::now() < until {
        rested.extend(stalled_told(&mut rx, &manifest.agent_id));
        std::thread::sleep(Duration::from_millis(20));
    }
    std::fs::write(root.path().join("release"), "yes").unwrap();
    let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(10));
    super::super::clear_agent_completion_channel_for_tests();
    super::super::clear_background_agent(&manifest.agent_id);
    assert!(said.iter().all(Vec::is_empty), "told before the worker rested after the continuation: {said:#?}");
    assert_eq!(rested.len(), 1, "{rested:#?}");
    assert!(rested[0].starts_with("stopped again after the window typed its last automatic continuation"), "{rested:#?}");
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0].status, "completed", "{results:?}");
}

/// A launch that has no ledger start in flight writes no key for one: the
/// manifest and the background tool result are what they were before the
/// start went to the background.
#[test]
fn without_a_ledger_start_neither_the_manifest_nor_the_tool_result_names_one() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report the fixture","subagent_type":"general-purpose"})).unwrap();
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("session-no-start", &root.path().join("store")));
    let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input, |_job| Ok(()), None, None)
        .unwrap_or_else(|failure| panic!("{failure}"));
    let stored = stored_manifest(&manifest);
    assert!(stored.get("ledgerStart").is_none(), "{stored}");
    let receipt: Value = serde_json::from_str(&crate::misc_tools::running_background_agent_result(&manifest, None).unwrap()).unwrap();
    super::super::clear_background_agent(&manifest.agent_id);
    let keys: std::collections::BTreeSet<&str> = receipt.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["agentId", "background", "name", "note", "outputFile", "status", "subagentType"].into_iter().collect(), "{receipt}");
}

/// A stop that wins while the worker is starting keeps its status. The start
/// no longer runs under the launch's manifest lock, so it finishes, finds the
/// agent stopped, stops the worker it brought up, and settles through the
/// completion channel with no starting receipt and no binding left behind.
#[cfg(unix)]
#[test]
fn a_stop_while_the_worker_starts_keeps_its_status_and_stops_that_worker() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "slow_start", true);
    let session = "session-stop-while-starting";
    let registry = super::super::AgentRegistry::at_root_for_tests(session, &root.path().join("store"));
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report the fixture","agent":"codex","model":"exact-model","effort":"low","worktree":true})).unwrap();
    input.launch.selected = true;
    input.parent_session_id = Some(session.into());
    input.registry = Some(std::sync::Arc::clone(&registry));
    let launch = input.launch.clone();
    let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input,
        move |job| spawn(&client, &launch, Some("exact-model".into()), job), None, None)
        .unwrap_or_else(|failure| panic!("{failure}"));
    let outcome = super::super::stop_agent_for_session(&registry, &manifest.agent_id, session, "the parent stopped it while it started");
    assert!(matches!(outcome, super::super::AgentStopOutcome::Stopped { .. }), "{outcome:?}");
    std::fs::write(root.path().join("release"), "go").unwrap();
    let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(20));
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0].status, "stopped", "{results:?}");
    // The stop's own fallback may publish first; the start settles a moment later.
    let until = Instant::now() + Duration::from_secs(10);
    let mut stored = stored_manifest(&manifest);
    while (stored.get("ledgerStart").is_some() || !root.path().join("stopped").exists()) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
        stored = stored_manifest(&manifest);
    }
    assert!(root.path().join("stopped").exists(), "the worker the start brought up was left running");
    assert_eq!(stored["status"], "stopped", "{stored}");
    assert!(stored.get("ledgerStart").is_none(), "{stored}");
    assert!(stored.get("ledger").is_none(), "a stopped agent was bound to the worker it never used: {stored}");
}

/// Adversarial review A, P3-2: when the thread the start runs on cannot be
/// spawned, the launch fails at once — and the starting receipt goes with
/// it, so the failed manifest does not still say a start is under way.
#[test]
fn a_start_whose_thread_cannot_spawn_takes_its_starting_receipt_back() {
    let isolated = crate::misc_tools::agent_tools::tests::IsolatedStore::new("ledger-no-thread");
    let mut manifest = isolated.running_manifest("agent-no-thread");
    manifest.lifecycle.ledger_start = Some(Start { run: "run-1".into(), task: "t-4".into(), retry_request: "zo-start-agent-no-thread".into() });
    super::super::manifest::write_agent_manifest(&manifest).unwrap();
    let failure = start_in_background(&manifest, || Err(std::io::Error::other("no thread to spare")))
        .expect_err("a start with no thread fails the launch");
    assert!(failure.to_string().contains("no thread to spare"), "{failure}");
    let stored = isolated.read_manifest("agent-no-thread");
    assert!(stored.lifecycle.ledger_start.is_none(), "the failed start left its starting receipt behind");
}

/// Adversarial review r1, P3-1: a parent that dies while its ledger worker is
/// still starting leaves a running manifest with the starting receipt, and
/// nobody to bind the worker or read its report. The boot-time reap settles it
/// as an orphan like any other whose process is gone — and says what is lost,
/// with the numbers that find it, so a person is not left to guess that the
/// window may still be running a worker for it (t-81313). An orphan that was
/// not starting a worker keeps the old words.
#[test]
fn an_orphan_that_was_starting_a_ledger_worker_says_the_worker_is_lost() {
    let isolated = crate::misc_tools::agent_tools::tests::IsolatedStore::new("ledger-orphan-start");
    let mut starting = isolated.running_manifest("agent-orphan-start");
    let mut plain = isolated.running_manifest("agent-orphan-plain");
    for manifest in [&mut starting, &mut plain] {
        // Beyond macOS/Linux pid_max — can never be a live zo process.
        manifest.owner_pid = Some(u32::MAX - 7);
    }
    starting.lifecycle.ledger_start = Some(Start { run: "run-1".into(), task: "t-4".into(), retry_request: "zo-start-agent-orphan-start".into() });
    super::super::manifest::write_agent_manifest(&starting).unwrap();
    super::super::manifest::write_agent_manifest(&plain).unwrap();

    assert_eq!(super::super::reap_orphaned_agents_in_store(&isolated.store), 2);

    let said = std::fs::read_to_string(&starting.output_file).unwrap();
    assert!(said.contains("ledger worker"), "{said}");
    assert!(said.contains("t-4") && said.contains("run-1"), "{said}");
    assert!(said.contains("dispatch-show --task t-4"), "{said}");
    assert_eq!(isolated.read_manifest("agent-orphan-start").status, "stopped");
    let plain_said = std::fs::read_to_string(&plain.output_file).unwrap();
    assert!(plain_said.contains("orphaned: owning process exited"), "{plain_said}");
    assert!(!plain_said.contains("ledger worker"), "{plain_said}");
}

#[test]
fn effective_effort_forwards_clamped_pinned_route_effort_for_zo_only() {
    let mut input: AgentInput = serde_json::from_value(json!({
        "description": "audit",
        "prompt": "inspect module"
    }))
    .expect("agent input");
    input.route_model = Some("gemini-3-flash".to_string());
    input.route_effort = Some(api::EffortLevel::Xhigh);
    input.route_source = Some("pin".to_string());
    input.sidekick = true;

    // Default `zo` launch forwards the clamped pinned helper effort.
    let launch = Launch::default();
    assert_eq!(
        launch.effective_effort(&input, Some("gemini-3-flash")).as_deref(),
        Some("high"),
        "gemini clamps xhigh down to high before ledger worker-start"
    );

    // Explicit `launch.effort` wins over `route_effort`.
    let explicit_effort = Launch {
        effort: Some("low".to_string()),
        ..Launch::default()
    };
    assert_eq!(
        explicit_effort.effective_effort(&input, Some("gemini-3-flash")).as_deref(),
        Some("low")
    );

    // Explicit non-zo agent never inherits zo's pinned helper effort.
    let external_agent = Launch {
        agent: Some("codex".to_string()),
        ..Launch::default()
    };
    assert_eq!(external_agent.effective_effort(&input, None), None);

    // The router's effort on the model the person chose is not theirs: no
    // forced --effort, as on its own route.
    input.sidekick = false;
    assert_eq!(launch.effective_effort(&input, Some("gemini-3-flash")), None);
}

/// A worker's level is the one its start names, or the ledger's own choice: the
/// skill its parent works by neither goes out with the start nor stands on
/// record as if it had. The word is the other program's (`minimal` is no level
/// of zo's own), so it stands there as it was sent.
#[cfg(unix)]
#[test]
fn a_worker_is_on_record_at_the_effort_its_start_named() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let parent = crate::HandedOn { skill_effort: Some(api::EffortLevel::Medium), ..crate::HandedOn::default() };
    for named in [None, Some("low"), Some("minimal")] {
        let root = tempfile::tempdir().unwrap();
        let client = fake_door(root.path(), "worker_done", true);
        let mut input: AgentInput = serde_json::from_value(json!({
            "description":"survey fixture", "prompt":"report fixture", "agent":"codex", "effort":named, "worktree":false,
        }))
        .unwrap();
        input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-effort", &root.path().join("store")));
        let manifest = execute_with_client(input, client, None, Some(&parent)).unwrap();
        assert_eq!(manifest.activity.effective_effort.as_deref(), named);
        let results = super::super::wait_for_agent_completions(
            std::slice::from_ref(&manifest.agent_id), Duration::from_secs(10),
        );
        assert_eq!(results[0].status, "completed", "{results:?}");
        let raw = std::fs::read_to_string(root.path().join("raw.jsonl")).unwrap();
        let start = raw.lines().map(|line| serde_json::from_str::<Vec<String>>(line).unwrap())
            .find(|call| call[0] == "worker-start").expect("the worker-start");
        let sent = start.iter().position(|arg| arg == "--effort").map(|at| start[at + 1].as_str());
        assert_eq!(sent, named, "{start:?}");
    }
}

/// The person's word in this turn is the model that runs, over the one the
/// call asked for; another CLI's launch keeps the call's own.
#[test]
fn a_launch_runs_the_model_the_person_named_over_the_calls() {
    let mut input: AgentInput = serde_json::from_value(json!({
        "description": "audit",
        "prompt": "inspect module",
        "model": "asked-model"
    }))
    .expect("agent input");
    let codex = Launch {
        agent: Some("codex".to_string()),
        ..Launch::default()
    };
    assert_eq!(Launch::default().model(&input).as_deref(), Some("asked-model"));
    input.route_model = Some("named-model".to_string());
    assert_eq!(Launch::default().model(&input).as_deref(), Some("named-model"));
    assert_eq!(codex.model(&input).as_deref(), Some("asked-model"));
}

/// The model a person's own agent file names is the model its ledger worker is
/// started on. A worker of another CLI does not take it: the file names it for zo.
#[test]
fn a_ledger_launch_takes_the_model_of_the_persons_agent_file() {
    let definitions = tempfile::tempdir().unwrap();
    std::fs::write(
        definitions.path().join("triage.md"),
        "---\nname: triage\ndescription: Sorts tickets\nmodel: claude-sonnet-4-6\n---\nSort them.",
    )
    .unwrap();
    let _defs = crate::tests::EnvGuard::set("ZO_AGENT_DEFS_DIR", definitions.path().to_string_lossy().as_ref());
    let mut input: AgentInput = serde_json::from_value(json!({
        "description": "sort", "prompt": "sort the tickets", "subagent_type": "triage"
    }))
    .expect("agent input");
    assert_eq!(Launch::default().model(&input).as_deref(), Some("claude-sonnet-4-6"));
    let codex = Launch { agent: Some("codex".to_string()), ..Launch::default() };
    assert_eq!(codex.model(&input), None);
    input.model = Some("asked-model".to_string());
    assert_eq!(Launch::default().model(&input).as_deref(), Some("asked-model"));
}

#[test]
fn read_only_roles_and_non_git_dirs_default_to_shared_worktree() {
    for role in ["code-reviewer", "Explore", "Plan", "deep-research", "research"] {
        assert!(is_read_only_ledger_role(Some(role)), "{role} should be read-only");
    }
    // A verifier builds, and the status line's helper edits a file.
    for role in ["general-purpose", "worker", "Verification", "statusline-setup", ""] {
        assert!(!is_read_only_ledger_role(Some(role)), "{role} should not be read-only");
    }
    assert!(!is_read_only_ledger_role(None));

    let non_git = tempfile::tempdir().unwrap();
    let nested = non_git.path().join("sub/dir");
    std::fs::create_dir_all(&nested).unwrap();
    assert!(!is_inside_git_repo(&nested));

    let mut launch = Launch::default();
    default_worktree_if_unset(&mut launch, Some("general-purpose"), Some(&nested));
    assert_eq!(launch.worktree, Some(false), "non-git dir defaults to --shared");

    let mut explicit_isolated = Launch { worktree: Some(true), ..Launch::default() };
    default_worktree_if_unset(&mut explicit_isolated, Some("Explore"), Some(&nested));
    assert_eq!(explicit_isolated.worktree, Some(true), "explicit worktree:true is preserved");

    std::fs::create_dir_all(non_git.path().join(".git")).unwrap();
    assert!(is_inside_git_repo(&nested));

    let mut git_general = Launch::default();
    default_worktree_if_unset(&mut git_general, Some("general-purpose"), Some(&nested));
    assert_eq!(git_general.worktree, None, "mutable role in git repo keeps worktree unset");

    let mut git_explore = Launch::default();
    default_worktree_if_unset(&mut git_explore, Some("Explore"), Some(&nested));
    assert_eq!(git_explore.worktree, Some(false), "Explore role defaults to --shared");
}

#[cfg(unix)]
#[test]
fn explore_and_implicit_non_git_error_recover_with_shared_checkout() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // Explicit Explore role uses --shared immediately even inside a git repo.
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "worker_done", true);
    let mut input: AgentInput = serde_json::from_value(json!({
        "description": "audit non-git dir",
        "prompt": "inspect all files",
        "subagent_type": "Explore",
        "agent": "codex"
    }))
    .unwrap();
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-explore", &root.path().join("store")));
    let manifest = execute_with_client(input, client, None, None).unwrap();
    let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(10));
    assert_eq!(results[0].status, "completed", "{results:?}");
    let raw = std::fs::read_to_string(root.path().join("raw.jsonl")).unwrap();
    let start = raw.lines().map(|line| serde_json::from_str::<Vec<String>>(line).unwrap())
        .find(|call| call[0] == "worker-start").expect("worker-start");
    assert!(start.contains(&"--shared".to_string()), "{start:?}");

    // Implicit worktree:None recovers once with --shared if worker-start refuses non-git checkout.
    let root_retry = tempfile::tempdir().unwrap();
    let client_retry = fake_door(root_retry.path(), "not_git_once", true);
    let mut implicit: AgentInput = serde_json::from_value(json!({
        "description": "patch module",
        "prompt": "fix the bug",
        "subagent_type": "general-purpose",
        "agent": "codex"
    }))
    .unwrap();
    implicit.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-retry", &root_retry.path().join("store")));
    let manifest_retry = execute_with_client(implicit, client_retry, None, None).unwrap();
    let results_retry = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest_retry.agent_id), Duration::from_secs(10));
    assert_eq!(results_retry[0].status, "completed", "{results_retry:?}");
    let raw_retry = std::fs::read_to_string(root_retry.path().join("raw.jsonl")).unwrap();
    let starts: Vec<Vec<String>> = raw_retry.lines()
        .map(|line| serde_json::from_str::<Vec<String>>(line).unwrap())
        .filter(|call| call[0] == "worker-start")
        .collect();
    assert_eq!(starts.len(), 2, "expected --worktree refusal followed by --shared retry: {starts:?}");
    assert!(starts[0].contains(&"--worktree".to_string()));
    assert!(starts[1].contains(&"--shared".to_string()));

    // Explicit worktree:Some(true) is NOT downgraded to --shared.
    let root_explicit = tempfile::tempdir().unwrap();
    let client_explicit = fake_door(root_explicit.path(), "not_git_once", true);
    let mut explicit: AgentInput = serde_json::from_value(json!({
        "description": "patch module",
        "prompt": "fix the bug",
        "subagent_type": "general-purpose",
        "agent": "codex",
        "worktree": true
    }))
    .unwrap();
    explicit.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-explicit", &root_explicit.path().join("store")));
    let manifest_explicit = execute_with_client(explicit, client_explicit, None, None).unwrap();
    let results_explicit = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest_explicit.agent_id), Duration::from_secs(10));
    assert_eq!(results_explicit[0].status, "failed", "{results_explicit:?}");
}

/// Rewrites the fake window's config in one rename, so a call that reads it as it changes sees the old or the new.
#[cfg(unix)]
fn edit_door_config(root: &std::path::Path, edit: impl FnOnce(&mut Value)) {
    let mut config: Value = serde_json::from_str(&std::fs::read_to_string(root.join("config.json")).unwrap()).unwrap();
    edit(&mut config);
    let next = root.join("config.json.next");
    std::fs::write(&next, config.to_string()).unwrap();
    std::fs::rename(&next, root.join("config.json")).unwrap();
}

/// Makes the fake window too loaded to answer `verb` (run-193637: load average up to 138 on 12 cores): its next
/// `times` asks of it — every ask for `None` — fail in the shim's own words and run nothing.
#[cfg(unix)]
fn ledger_goes_dark(root: &std::path::Path, verb: &str, times: Option<u32>) {
    edit_door_config(root, |config| config["unreachable"] = json!({"verb":verb,"times":times}));
}

/// The fake window answers again.
#[cfg(unix)]
fn ledger_answers_again(root: &std::path::Path) {
    edit_door_config(root, |config| { config.as_object_mut().unwrap().remove("unreachable"); });
}

/// Waits up to ten seconds for `condition`: the fake window is another process, so a test reads how far it got from
/// the files it leaves.
#[cfg(unix)]
fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !condition() && Instant::now() < until { std::thread::sleep(Duration::from_millis(10)); }
    assert!(condition(), "timed out waiting for {what}");
}

/// A running manifest and the job its launch handed over, for a watch to be run on by hand.
#[cfg(unix)]
fn held_job(root: &std::path::Path) -> (AgentOutput, AgentJob) {
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report the fixture","subagent_type":"general-purpose"})).unwrap();
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-held-job", &root.join("store")));
    let held = std::sync::Arc::new(Mutex::new(None));
    let kept = std::sync::Arc::clone(&held);
    let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input, move |job| { *kept.lock().unwrap() = Some(job); Ok(()) }, None, None)
        .unwrap_or_else(|failure| panic!("{failure}"));
    let job = held.lock().unwrap().take().expect("the launch handed its job over");
    (manifest, job)
}

/// How many asks the fake window has refused so far.
#[cfg(unix)]
fn refused_asks(root: &std::path::Path) -> u32 {
    std::fs::read_to_string(root.join("unreachable")).map_or(0, |count| count.trim().parse().unwrap())
}

/// Every ask the fake window saw, in order, as the words the ledger client sent.
#[cfg(unix)]
fn asks_seen(root: &std::path::Path) -> Vec<Vec<String>> {
    std::fs::read_to_string(root.join("raw.jsonl")).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

/// run-193637 (2026-12-19, load average up to 138 on 12 cores): one failed read of the ledger ended three working
/// workers, because the watch stopped the worker it could not read about. A read that failed is the watch's failure:
/// it asks again, and the worker's report settles the call when it comes — with no `worker-stop` asked on the way.
#[cfg(unix)]
fn a_report_that_follows_refused_reads_settles_the_call(kind: &str, read: &str, times: u32) {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), kind, true);
    ledger_goes_dark(root.path(), read, Some(times));
    let mut input: AgentInput = serde_json::from_value(json!({"description":"survey fixture","prompt":"report the fixture","agent":"codex","model":"exact-model","effort":"low","worktree":true})).unwrap();
    input.launch.selected = true;
    input.registry = Some(super::super::AgentRegistry::at_root_for_tests("ledger-dark-window", &root.path().join("store")));
    let launch = input.launch.clone();
    let manifest = super::super::execute_agent_with_spawn_and_parent_model_and_hooks(input,
        move |job| spawn(&client, &launch, Some("exact-model".into()), job), None, None)
        .unwrap_or_else(|failure| panic!("{failure}"));
    let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(30));
    assert_eq!(results.len(), 1, "{read}: {results:?}");
    assert_eq!(results[0].status, "completed", "{read}: {results:?}");
    assert!(results[0].result.as_deref().is_some_and(|report| report.contains("ledger final answer")), "{read}: {results:?}");
    assert_eq!(refused_asks(root.path()), times, "{read}: the fake did not refuse the reads this test is about");
    let asks = asks_seen(root.path());
    assert!(asks.iter().all(|ask| ask[0] != "worker-stop"), "{read}: a failed read stopped the worker: {asks:?}");
    assert!(!root.path().join("stopped").exists(), "{read}: the worker was stopped");
}

/// The shape of t-197341 and t-197275: `check` fails, the worker is stopped, and its report goes unread.
#[cfg(unix)]
#[test]
fn a_check_that_fails_three_times_does_not_stop_the_worker_that_then_reports() {
    a_report_that_follows_refused_reads_settles_the_call("worker_done", "check", 3);
}

/// The shape of t-197313: the read of the attempt fails, and the attempt is closed behind it with no result.
#[cfg(unix)]
#[test]
fn a_dispatch_show_that_fails_once_does_not_lose_the_report_of_the_worker_that_finished() {
    a_report_that_follows_refused_reads_settles_the_call("observed_done", "dispatch-show", 1);
}

/// A ledger that stays unreadable for the whole bound ends the watch — with the worker left running, and words that
/// name it and say where its report is. The bound is short here; the watch keeps asking, after a longer wait, until
/// it is spent: two refused asks, a second apart.
#[cfg(unix)]
#[test]
fn a_ledger_that_stays_unreadable_past_the_bound_fails_the_call_and_leaves_the_worker_running() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "running", true);
    std::fs::write(root.path().join("started"), "yes").unwrap();
    ledger_goes_dark(root.path(), "check", None);
    let (manifest, job) = held_job(root.path());
    let began = Instant::now();
    watch_within(&client, &seat(), &job, Duration::from_millis(900));
    let took = began.elapsed();
    let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(10));
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0].status, "failed", "{results:?}");
    let failure = results[0].error.clone().unwrap_or_default();
    for told in ["was left running", "ledger worker w-2", "task t-4", "dispatch dp-3", "run run-1",
        "`zerocode-orc check`", "`zerocode-orc dispatch-show --task t-4`", "could not reach the window"] {
        assert!(failure.contains(told), "{told:?} is missing from: {failure}");
    }
    assert_eq!(refused_asks(root.path()), 2, "the watch did not ask again before it gave up");
    assert!(took >= backoff(1), "the watch gave up before its first wait was over: {took:?}");
    let asks = asks_seen(root.path());
    assert!(asks.iter().all(|ask| ask[0] != "worker-stop"), "giving up stopped the worker: {asks:?}");
    assert!(!root.path().join("stopped").exists(), "giving up stopped the worker");
}

/// The bound counts reads that failed in a row. A ledger that answered in between starts the count again, so a
/// window that fails now and then through a long run (run-193637) never adds up to it.
#[cfg(unix)]
#[test]
fn reads_that_failed_before_an_answer_do_not_count_toward_the_bound_after_it() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let client = fake_door(root.path(), "running", true);
    std::fs::write(root.path().join("started"), "yes").unwrap();
    let bound = Duration::from_secs(2);
    ledger_goes_dark(root.path(), "check", None);
    let (manifest, job) = held_job(root.path());
    let cancel = job.cancel_signal.clone();
    let watching = std::thread::spawn({ let client = client.clone(); move || watch_within(&client, &seat(), &job, bound) });
    wait_until("the first failed read", || refused_asks(root.path()) == 1);
    ledger_answers_again(root.path());
    wait_until("a read the window answered", || asks_seen(root.path()).iter().filter(|ask| ask[0] == "check").count() >= 2);
    // It answers for longer than the bound, then fails again: past the bound counted from the first failure, not from the answer.
    std::thread::sleep(bound + Duration::from_millis(500));
    ledger_goes_dark(root.path(), "check", None);
    wait_until("the second failed read", || refused_asks(root.path()) == 2);
    ledger_answers_again(root.path());
    std::thread::sleep(Duration::from_millis(300));
    let still_watching = !watching.is_finished();
    cancel.abort();
    watching.join().unwrap();
    let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(10));
    assert!(still_watching, "the watch gave up on a ledger that had answered since its first failed read: {results:?}");
    assert_eq!(results[0].status, "stopped", "{results:?}");
}

/// The parent's cancel signal and its time budget end the watch while the ledger is unreadable as they do while it
/// answers: the worker is stopped, and the call settles with the parent's reason, not with the failed read.
#[cfg(unix)]
#[test]
fn the_cancel_signal_and_the_time_budget_still_stop_the_worker_while_the_ledger_is_unreadable() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for (ended_by, status, reason) in [("cancel", "stopped", "parent cancelled the ledger worker"), ("budget", "failed", "ledger worker timed out")] {
        let root = tempfile::tempdir().unwrap();
        let client = fake_door(root.path(), "running", true);
        std::fs::write(root.path().join("started"), "yes").unwrap();
        ledger_goes_dark(root.path(), "check", None);
        let (manifest, mut job) = held_job(root.path());
        if ended_by == "budget" { job.time_budget = Some(Duration::from_millis(500)); }
        let cancel = job.cancel_signal.clone();
        let watching = std::thread::spawn({ let client = client.clone(); move || watch(&client, &seat(), &job) });
        if ended_by == "cancel" {
            wait_until("a failed read", || refused_asks(root.path()) >= 1);
            cancel.abort();
        }
        watching.join().unwrap();
        let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(10));
        assert_eq!(results.len(), 1, "{ended_by}: {results:?}");
        assert_eq!(results[0].status, status, "{ended_by}: {results:?}");
        let failure = results[0].error.clone().unwrap_or_default();
        assert!(failure.contains(reason), "{ended_by}: {failure}");
        assert!(!failure.contains("left running"), "{ended_by}: {failure}");
        assert!(root.path().join("stopped").exists(), "{ended_by}: the worker was left running");
        assert!(refused_asks(root.path()) >= 1, "{ended_by}: the ledger was never dark for the watch");
    }
}

/// A worker that has reported when its parent stops is done: its report is taken, and it is not told to stop. The
/// report lies with the run's mail, or in the record of the attempt alone (`observed_done`).
#[cfg(unix)]
#[test]
fn a_report_that_is_there_when_the_parent_stops_is_taken() {
    let _lock = crate::tests::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for kind in ["worker_done", "observed_done"] {
        let root = tempfile::tempdir().unwrap();
        let client = fake_door(root.path(), kind, true);
        std::fs::write(root.path().join("started"), "yes").unwrap();
        let (manifest, job) = held_job(root.path());
        job.cancel_signal.abort();

        watch(&client, &seat(), &job);

        let results = super::super::wait_for_agent_completions(std::slice::from_ref(&manifest.agent_id), Duration::from_secs(10));
        assert_eq!(results.len(), 1, "{kind}: {results:?}");
        assert_eq!(results[0].status, "completed", "{kind}: {results:?}");
        assert!(results[0].result.as_deref().is_some_and(|report| report.contains("ledger final answer")), "{kind}: {results:?}");
        assert!(!root.path().join("stopped").exists(), "{kind}: a worker that was done was told to stop");
    }
}

/// The wait after failed reads starts above the watch's usual pause, doubles, and stops at its cap.
#[test]
fn the_wait_after_failed_reads_doubles_from_the_pause_up_to_its_cap() {
    let waits: Vec<Duration> = [1, 2, 3, 4, 5, 100, u32::MAX].into_iter().map(backoff).collect();
    assert_eq!(waits, [1_000, 2_000, 4_000, 4_000, 4_000, 4_000, 4_000].map(Duration::from_millis));
    assert!(waits.iter().all(|wait| *wait > WATCH_PAUSE && *wait <= WATCH_BACKOFF_CAP), "{waits:?}");
}
