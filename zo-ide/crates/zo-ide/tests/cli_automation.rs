//! Scripted-provider process regressions. These test CLI contracts, not model quality.
#[allow(dead_code)]
#[path = "e2e/scripted.rs"]
mod scripted;
#[cfg(unix)]
#[allow(dead_code)]
#[path = "e2e/pty_open.rs"]
mod pty_open;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;
use core_types::{ContentBlock, ConversationMessage, MessageRole, Session};
#[cfg(unix)]
use nix::sys::signal::Signal;
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use scripted::ScriptedAnthropicService;

struct Fixture { root: tempfile::TempDir, cwd: PathBuf, home: PathBuf, store: PathBuf }
impl Fixture {
    fn new() -> Self {
        Self::with_root(tempfile::tempdir().unwrap())
    }
    fn with_root(root: tempfile::TempDir) -> Self {
        let cwd = root.path().join("workspace");
        let home = root.path().join("config");
        let store = root.path().join("store");
        for path in [&cwd, &home, &store.join("sessions")] { fs::create_dir_all(path).unwrap(); }
        Self { root, cwd: cwd.canonicalize().unwrap(), home, store }
    }
    fn command(&self, args: &[&str], service: Option<&ScriptedAnthropicService>) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_zo"));
        command.env_clear();
        for name in ["PATH", "SystemRoot", "WINDIR", "COMSPEC", "PATHEXT"] {
            if let Some(value) = std::env::var_os(name) { command.env(name, value); }
        }
        command.args(args).current_dir(&self.cwd)
            .env("HOME", &self.home).env("USERPROFILE", &self.home)
            .env("ZO_CONFIG_HOME", &self.home).env("ZO_SESSION_ROOT", &self.store)
            .env("ZO_STATE_DIR", self.store.join("state"))
            .env("ZO_DISABLE_MODEL_DISCOVERY", "1").env("ZO_DISABLE_KEYCHAIN", "1")
            .env("ZO_DISABLE_EXTERNAL_CREDENTIALS", "1").env("NO_COLOR", "1")
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        if let Some(service) = service {
            command.env("ANTHROPIC_API_KEY", "test-dummy-key").env("ANTHROPIC_BASE_URL", service.base_url());
        }
        command
    }
    async fn run(&self, args: &[&str], stdin: impl AsRef<[u8]>, service: Option<&ScriptedAnthropicService>) -> Output {
        Self::run_command(self.command(args, service), stdin).await
    }
    async fn run_command(mut command: Command, stdin: impl AsRef<[u8]>) -> Output {
        let mut child = command.spawn().unwrap();
        child.stdin.take().unwrap().write_all(stdin.as_ref()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(90), child.wait_with_output()).await.expect("CLI timed out").unwrap()
    }
    fn seed(&self, id: &str, text: &str) -> PathBuf {
        let path = self.store.join("sessions").join(format!("{id}.jsonl"));
        let mut session = Session::new(); session.session_id = id.into();
        session.push_user_text(text).unwrap(); session.save_to_path(&path).unwrap(); path
    }
}
fn diagnostic(output: &Output) -> String { format!("{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)) }
fn success(output: &Output) { assert!(output.status.success(), "{}", diagnostic(output)); }
fn failed(output: &Output, needle: &str) { assert!(!output.status.success(), "{}", diagnostic(output)); assert!(diagnostic(output).contains(needle), "{}", diagnostic(output)); }
fn events(output: &Output) -> Vec<Value> { String::from_utf8_lossy(&output.stdout).lines().map(|line| serde_json::from_str(line).unwrap()).collect() }
const OPTIONS: &[&str] = &["--plain", "--model", "claude-sonnet-4-6", "--permission-mode", "workspace-write"];

#[tokio::test]
async fn ordinary_exits_are_quiet_and_a_bad_option_is_explained_once() {
    let fixture = Fixture::new();
    let version = fixture.run(&["--version"], "", None).await;
    success(&version);
    assert!(version.stderr.is_empty(), "{}", diagnostic(&version));
    let verbose = fixture.run(&["--verbose-stderr", "--version"], "", None).await;
    success(&verbose);
    assert!(String::from_utf8_lossy(&verbose.stderr).contains("process exit reason=version"));
    let bad = fixture.run(&["--unknown-option-for-test"], "", None).await;
    failed(&bad, "--unknown-option-for-test");
    let error = String::from_utf8_lossy(&bad.stderr);
    assert_eq!(error.matches("--unknown-option-for-test").count(), 1, "{error}");
    assert_eq!(error.lines().count(), 1, "{error}");
    assert!(!error.contains("process exit reason="), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn atif_is_off_by_default_after_a_completed_turn() {
    const SESSION: &str = "atif-off-fixture";
    let fixture = Fixture::new();
    let path = fixture.seed(SESSION, "Previous fixture question.");
    let service = ScriptedAnthropicService::text("Fixture answer.").await.unwrap();
    let mut args = OPTIONS.to_vec();
    args.extend(["--resume", SESSION, "Finish the fixture task."]);
    success(&fixture.run(&args, "", Some(&service)).await);
    assert!(fs::read_to_string(&path).unwrap().contains("Fixture answer."));
    assert!(!path.with_extension("atif.json").exists(), "a default turn must not publish an ATIF document");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn atif_records_a_completed_turn_and_its_resume() {
    const SESSION: &str = "atif-fixture";
    const OLD_QUESTION: &str = "Previous fixture question.";
    const THOUGHT: &str = "Previous fixture reasoning.";
    const SUMMARY: &str = "Saved fixture summary.";
    const RESULT: &str = "Fixture file body.";
    // The build-line comparison reuses this exact fixture path across commits.
    let proof = std::env::var_os("ZO_ATIF_PROOF_DIR").map(PathBuf::from);
    let f = proof.as_ref().map_or_else(Fixture::new, |dir| {
        Fixture::with_root(tempfile::Builder::new().prefix("fixture").rand_bytes(0).tempdir_in(dir).unwrap())
    });
    fs::write(f.cwd.join("fixture.txt"), RESULT).unwrap();
    let path = f.seed(SESSION, OLD_QUESTION);
    {
        let mut session = Session::load_from_path(&path).unwrap();
        let prior = ConversationMessage::assistant_with_usage(
            vec![
                ContentBlock::Thinking { thinking: THOUGHT.into(), signature: "fixture-signature".into() },
                ContentBlock::RedactedThinking { data: "opaque-fixture-reasoning".into() },
                ContentBlock::Text { text: "Previous fixture answer.".into() },
            ],
            Some(core_types::usage::TokenUsage {
                input_tokens: 11,
                output_tokens: 5,
                cache_creation_input_tokens: 3,
                cache_read_input_tokens: 7,
                output_tokens_details: None,
            }),
        );
        session.push_message(prior).unwrap();
        assert_eq!(session.seal_evicted_to_vault(&session.messages), Some((0, 1)));
        let text = runtime::get_compact_continuation_message(SUMMARY, true, false, &[]);
        let mut continuation = ConversationMessage::user_text(text);
        continuation.role = MessageRole::System;
        session.apply_compaction_atomic(std::sync::Arc::new(vec![continuation]), SUMMARY, 2, None);
    }

    let service = ScriptedAnthropicService::tool_calls(
        &[("read_file", json!({"path": "fixture.txt"}))],
        "First fixture answer.",
    ).await.unwrap();
    let mut first_args = OPTIONS.to_vec();
    first_args.extend(["--resume", SESSION, "Read the fixture file."]);
    let mut first_command = f.command(&first_args, Some(&service));
    first_command.env("ZO_ENABLE_ATIF", "1");
    success(&Fixture::run_command(first_command, "").await);
    let sidecar = path.with_extension("atif.json");
    let first_document = fs::read(&sidecar);

    let resumed = ScriptedAnthropicService::text("Resumed fixture answer.").await.unwrap();
    let mut resume_args = OPTIONS.to_vec();
    resume_args.extend(["--resume", SESSION, "Finish the fixture task."]);
    let mut resume_command = f.command(&resume_args, Some(&resumed));
    resume_command.env("ZO_ENABLE_ATIF", "1");
    success(&Fixture::run_command(resume_command, "").await);

    let first_requests = service.request_bodies().await;
    let resumed_requests = resumed.request_bodies().await;
    assert_eq!((first_requests.len(), resumed_requests.len()), (2, 1));
    assert!(first_requests[1].contains(RESULT));
    if let Some(dir) = &proof {
        let bodies = serde_json::to_vec(&[first_requests, resumed_requests]).unwrap();
        fs::write(dir.join("requests.json"), bodies).unwrap();
    }

    let first: Value = serde_json::from_slice(&first_document.expect(
        "ATIF document missing after the first turn"
    )).unwrap();
    let bytes = fs::read(&sidecar).expect("ATIF document after resume");
    if let Some(dir) = &proof {
        fs::write(dir.join("trajectory.json"), &bytes).unwrap();
    }
    let document: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(document["schema_version"], "ATIF-v1.7");
    assert_eq!(document["session_id"], SESSION);
    assert_eq!(document["agent"]["name"], "zo");
    let steps = document["steps"].as_array().unwrap();
    assert!(steps.starts_with(first["steps"].as_array().unwrap()));
    assert_eq!(steps[0]["source"], "user");
    assert_eq!(steps[0]["message"], OLD_QUESTION);
    assert_eq!(steps[1]["reasoning_content"], THOUGHT);
    assert_eq!(steps[1]["metrics"]["prompt_tokens"], 21);
    assert_eq!(steps[1]["metrics"]["cached_tokens"], 7);
    assert!(steps.iter().any(|step| step["source"] == "system"
        && step["extra"]["context_management"]["type"] == "compaction"));
    let call = steps.iter().find(|step| step.get("tool_calls").is_some()).unwrap();
    let result = &call["observation"]["results"][0];
    assert_eq!(call["tool_calls"][0]["tool_call_id"], result["source_call_id"]);
    assert_eq!(call["tool_calls"][0]["arguments"]["path"], "fixture.txt");
    assert!(result["content"].as_str().unwrap().contains(RESULT));
    assert_eq!(call["metrics"]["prompt_tokens"], 12);
    assert_eq!(document["final_metrics"]["total_cached_tokens"], 7);
    assert_eq!(document["final_metrics"]["total_prompt_tokens"], 57);
    assert_eq!(steps.last().unwrap()["message"], "Resumed fixture answer.");
    let serialized = String::from_utf8(bytes).unwrap();
    assert!(!serialized.contains("fixture-signature"));
    assert!(!serialized.contains("opaque-fixture-reasoning"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(fs::metadata(sidecar).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn malformed_and_missing_input_fails_before_provider_startup() {
    let f = Fixture::new();
    for (args, needle) in [
        (vec!["--prompt-file", "missing.txt"], "cannot read prompt file"),
        (vec!["--prompt-file", "missing.txt", "prompt"], "choose positional"),
        (vec!["--max-turns", "0", "prompt"], "positive integer"),
        (vec!["--last-message", "--json"], "needs a file path"),
        (vec!["--continue", "--resume", "other"], "choose one --resume"),
        (vec!["--max-output-tokens", "NaN"], "positive integer"),
        (vec!["review", "--base", "bad", "--uncommitted"], "choose exactly one"),
        (vec!["review", "--commit", "--bad"], "requires a value"),
        (vec!["review", "--uncommitted", "--permission-mode", "danger-full-access"], "read-only"),
        (vec!["--add-dir", "missing-dir", "prompt"], "cannot open --add-dir"),
    ] { failed(&f.run(&args, "", None).await, needle); }
    assert!(fs::read_dir(f.store.join("sessions")).unwrap().next().is_none());
}

#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn positional_and_file_prompts_are_one_shot() {
    let f = Fixture::new(); let service = ScriptedAnthropicService::text("fixture answer").await.unwrap();
    let mut args = OPTIONS.to_vec(); args.extend(["positional", "question"]);
    success(&f.run(&args, "", Some(&service)).await);
    let prompt = f.cwd.join("prompt.txt"); fs::write(&prompt, "first line\nsecond line").unwrap();
    let mut args = OPTIONS.to_vec(); args.extend(["--prompt-file", prompt.to_str().unwrap()]);
    success(&f.run(&args, "", Some(&service)).await);
    let bodies = service.request_bodies().await.join("\n");
    assert!(bodies.contains("positional question") && bodies.contains("first line\\nsecond line"));
}

/// `--effort smart` asks at `xhigh`, whatever the question says and however
/// long it is.
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn a_long_question_with_a_heavy_word_goes_out_at_xhigh_at_smart() {
    let f = Fixture::new(); let service = ScriptedAnthropicService::text("fixture answer").await.unwrap();
    let args = ["--plain", "--model", "claude-opus-5-5", "--effort", "smart", "--permission-mode", "workspace-write"];
    success(&f.run(&args, format!("please refactor this module. {}\n", "word ".repeat(5_000)), Some(&service)).await);
    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 1, "one question, one request");
    let body: Value = serde_json::from_str(&bodies[0]).unwrap();
    assert_eq!(body["output_config"]["effort"], "xhigh");
}

/// The effort at the top of each request, and the ones its conversation carries
/// behind the messages they were changed after.
async fn efforts(service: &ScriptedAnthropicService) -> Vec<(String, Vec<String>)> {
    let word = |holder: &Value| holder["output_config"]["effort"].as_str().map(str::to_string);
    service.request_bodies().await.iter().map(|body| {
        let body: Value = serde_json::from_str(body).unwrap();
        (word(&body).unwrap_or_default(), body["messages"].as_array().unwrap().iter().filter_map(word).collect())
    }).collect()
}

/// What each request asked for in a run that types `line` into the conversation
/// `id`. A line that comes while a turn runs goes into that turn, so each has a
/// run of its own.
async fn typed(f: &Fixture, id: &str, line: &str, service: ScriptedAnthropicService) -> Vec<(String, Vec<String>)> {
    let args = ["--plain", "--model", "claude-opus-5-5", "--effort", "max", "--permission-mode", "danger-full-access", "--resume", id];
    success(&f.run(&args, format!("{line}\n"), Some(&service)).await);
    efforts(&service).await
}

/// A skill that names an effort is worked at it until its turn ends: one the
/// model reads from the next request on, one that is typed from the first of
/// its turn, and the same one again in the next turn. The change rides in the
/// conversation: the level at the top, which the cache is keyed on, is the one
/// the conversation opened at.
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn a_skill_that_names_an_effort_is_worked_at_it_until_its_turn_ends() {
    let f = Fixture::new();
    let skill = f.cwd.join(".zo").join("skills").join("zqcalm");
    fs::create_dir_all(&skill).unwrap();
    fs::write(skill.join("SKILL.md"), "---\ndescription: calm work\neffort: low\n---\nWork calmly.\n").unwrap();
    let of = |top: &str, changes: &[&str]| (top.to_string(), changes.iter().map(|word| (*word).to_string()).collect::<Vec<_>>());
    let answers = || async { ScriptedAnthropicService::text("fixture answer").await.unwrap() };
    let reads = || async { ScriptedAnthropicService::tool_calls(&[("Skill", json!({"skill": "zqcalm"}))], "fixture answer").await.unwrap() };

    f.seed("read", "hello");
    assert_eq!(typed(&f, "read", "use the calm skill", reads().await).await, [of("max", &[]), of("max", &["low"])]);
    assert_eq!(typed(&f, "read", "and once more", reads().await).await, [of("max", &["low", "max"]), of("max", &["low", "max", "low"])]);

    f.seed("behind", "hello");
    assert_eq!(typed(&f, "behind", "a question", answers().await).await, [of("max", &[])]);
    assert_eq!(typed(&f, "behind", "/zqcalm the parser", answers().await).await, [of("max", &["low"])]);
    assert_eq!(typed(&f, "behind", "and now?", answers().await).await, [of("max", &["low", "max"])]);

    f.seed("first", "hello");
    assert_eq!(typed(&f, "first", "/zqcalm the parser", answers().await).await, [of("low", &[])]);
    assert_eq!(typed(&f, "first", "and now?", answers().await).await, [of("low", &["max"])]);

    // A `/compact` typed next is no part of the turn: its summary is asked at
    // the session's own level. One that comes while the turn runs is turned
    // away, so it is typed until one is taken.
    let mut long = Session::new();
    long.session_id = "long".into();
    for _ in 0..4 {
        long.push_user_text("a line of the conversation\n".repeat(600)).unwrap();
        long.push_message(ConversationMessage::assistant(vec![ContentBlock::Text { text: "fixture answer".into() }])).unwrap();
    }
    long.save_to_path(f.store.join("sessions").join("long.jsonl")).unwrap();
    let folded = ScriptedAnthropicService::slow_summary("fixture answer", 1, Duration::ZERO).await.unwrap();
    let args = ["--plain", "--stdin-lines", "--model", "claude-opus-5-5", "--effort", "max", "--permission-mode", "danger-full-access", "--resume", "long"];
    let mut child = f.command(&args, Some(&folded)).spawn().unwrap();
    let mut lines = child.stdin.take().unwrap();
    let ended = tokio::spawn(child.wait_with_output());
    lines.write_all(b"/zqcalm the parser\n").await.unwrap();
    tokio::time::timeout(Duration::from_secs(60), async {
        while folded.request_bodies().await.len() < 2 {
            lines.write_all(b"/compact\n").await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }).await.expect("the summary is asked for");
    drop(lines);
    success(&ended.await.unwrap().unwrap());
    assert_eq!(efforts(&folded).await[..2], [of("low", &[]), of("low", &["max"])]);
}

/// Files asked for in one message are read side by side. A picture stands in
/// the result of the call that opened it: beside a text file, beside another
/// picture, and never in the result of a call that failed, where Claude
/// refuses it.
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn a_picture_stands_in_the_result_of_the_call_that_opened_it() {
    const PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    const GIF: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
    let f = Fixture::new();
    fs::write(f.cwd.join("notes.txt"), "a line of text\n").unwrap();
    fs::write(f.cwd.join("first.gif"), GIF).unwrap();
    fs::write(f.cwd.join("second.png"), PNG).unwrap();
    let read = |name: &str| ("Read", json!({"file_path": f.cwd.join(name)}));
    let calls = [read("missing.txt"), read("notes.txt"), read("first.gif"), read("second.png")];
    let service = ScriptedAnthropicService::calls_at_once(&calls, "fixture answer").await.unwrap();
    success(&f.run(&[OPTIONS, &["look at them"]].concat(), "", Some(&service)).await);

    let request: Value = serde_json::from_str(&service.request_bodies().await[1]).unwrap();
    let shown: Vec<(bool, Vec<Value>)> = request["messages"].as_array().unwrap().iter()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .filter(|block| block["type"] == "tool_result")
        .map(|block| {
            let pictures = block["content"].as_array().into_iter().flatten().filter(|part| part["type"] == "image");
            (block["is_error"] == true, pictures.map(|part| part["source"]["media_type"].clone()).collect())
        })
        .collect();
    assert_eq!(shown, [
        (true, vec![]),
        (false, vec![]),
        (false, vec![json!("image/gif")]),
        (false, vec![json!("image/png")]),
    ]);
}

/// A conversation keeps the prompt it was opened with: the day it names and
/// the project's rules as they read then. Taken up on another day, after the
/// rules changed, it hears both as they are now once: in the turn that takes
/// it up, and not again in the next.
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn a_conversation_taken_up_on_another_day_hears_the_date_and_the_changed_rules_once() {
    let f = Fixture::new();
    let stored = f.seed("old", "hello").with_extension("system-prompt.json");
    let prompt = ["Today's date is 2026-01-02.", "# Project instructions\n\n## AGENTS.md (scope: /w)\n\nThe first rule."];
    fs::write(&stored, json!(prompt).to_string()).unwrap();
    fs::write(f.cwd.join("AGENTS.md"), "The second rule.\n").unwrap();
    let date = format!("Today's date is now {}.", core_types::date::current_local_date());
    for line in ["and now?", "and once more"] {
        let service = ScriptedAnthropicService::text("fixture answer").await.unwrap();
        success(&f.run(&[OPTIONS, &["--resume", "old", line]].concat(), "", Some(&service)).await);
        let bodies = service.request_bodies().await;
        assert_eq!(bodies.len(), 1, "one question, one request");
        for said in [date.as_str(), "The project instructions have changed.", "The second rule."] {
            assert_eq!(bodies[0].matches(said).count(), 1, "{line}, {said}: {}", bodies[0]);
        }
        assert!(bodies[0].contains(prompt[0]) && bodies[0].contains("The first rule."), "the prompt stays as it was stored");
    }
}

/// An output over the cap reaches the model as its head and its end, with no
/// request to another model. Up to 1.1.248 a small one picked its lines: a
/// conversation from then goes on with what it kept, and settings that still
/// name the switch open.
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn a_long_output_asks_no_other_model_and_one_shortened_before_stays_as_it_was() {
    const SHORTENED: &str = concat!(
        "[bash] exit: exit_code:101\n",
        "[digest] claude-haiku-4-5 read 468 lines (30716 chars) of bash output and kept 1 verbatim; ⋯ marks omitted runs.\n",
        "⋯\nerror[E0308]: mismatched types\n",
        "[full output preserved — call retrieve_tool_output {\"sha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"}; ",
        "window large outputs with offset/limit (offset: the first line, counted from 1)]",
    );
    let f = Fixture::new();
    fs::write(f.home.join("settings.json"), json!({"toolDigest": "on"}).to_string()).unwrap();
    let path = f.seed("old", "build it");
    let mut session = Session::load_from_path(&path).unwrap();
    let call = ContentBlock::ToolUse { id: "toolu_old".into(), name: "bash".into(), input: json!({"command": "cargo build"}).to_string() };
    session.push_message(ConversationMessage::assistant(vec![call])).unwrap();
    session.push_message(ConversationMessage::tool_result("toolu_old", "bash", SHORTENED, false)).unwrap();
    session.save_to_path(&path).unwrap();
    drop(session); // the file is free for zo only then

    let service = ScriptedAnthropicService::tool_calls(&[("Bash", json!({"command": "seq 1 20000"}))], "fixture answer").await.unwrap();
    let args = ["--plain", "--model", "claude-sonnet-4-6", "--permission-mode", "danger-full-access", "--resume", "old", "count"];
    success(&f.run(&args, "", Some(&service)).await);

    let requests = service.request_bodies().await;
    assert_eq!(requests.len(), 2, "the question, and the result of its one call");
    let request: Value = serde_json::from_str(&requests[1]).unwrap();
    let results: Vec<String> = request["messages"].as_array().unwrap().iter()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .filter(|block| block["type"] == "tool_result")
        .map(|block| block["content"].as_array().unwrap().iter().filter_map(|part| part["text"].as_str()).collect())
        .collect();
    assert_eq!(results.len(), 2, "{results:?}");
    assert_eq!(results[0], SHORTENED);
    for shown in ["\n1\n2\n3\n", "[output cut in the middle: 108894 bytes in all; whole output: ", "\n19999\n20000"] {
        assert!(results[1].contains(shown), "{shown:?} in {}", results[1]);
    }
}

/// `cat log | zo -p`: a pipe with no prompt beside it is one prompt, however
/// many lines it has and whatever its first line opens with. One line that is
/// a slash command is run; a script that opens with one, or that refuses a
/// permission question with a line `n`, is refused, not asked as a question;
/// `--stdin-lines` runs it line by line.
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn a_pipe_with_no_prompt_beside_it_is_one_prompt() {
    let f = Fixture::new(); let service = ScriptedAnthropicService::text("fixture answer").await.unwrap();
    success(&f.run(OPTIONS, "/var/log/app.log: first\n\nsecond\n/exit\n", Some(&service)).await);
    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 1, "{bodies:#?}");
    assert!(bodies[0].contains(r"/var/log/app.log: first\n\nsecond\n/exit"), "{}", bodies[0]);

    let command = f.run(OPTIONS, "/model\n", Some(&service)).await; success(&command);
    assert!(String::from_utf8_lossy(&command.stdout).contains("바꾸려면 /model"), "{}", diagnostic(&command));
    let refused = f.run(OPTIONS, "/model gpt-5.5\n", Some(&service)).await; success(&refused);
    assert!(String::from_utf8_lossy(&refused.stdout).contains("Sign in to ChatGPT"), "{}", diagnostic(&refused));
    failed(&f.run(OPTIONS, "/model claude-sonnet-4-6\na question\n", Some(&service)).await, "--stdin-lines");
    failed(&f.run(OPTIONS, "a question\nn\n", Some(&service)).await, "--stdin-lines");
    success(&f.run(OPTIONS, "\n", Some(&service)).await);
    assert_eq!(service.request_bodies().await.len(), 1, "a command, a refused script or a blank pipe asks no model");

    let mut args = OPTIONS.to_vec(); args.push("--stdin-lines");
    success(&f.run(&args, "/model\na question\n", Some(&service)).await);
    assert!(service.request_bodies().await[1].contains("a question"));
}

/// One piped line that opens with a path is for the model: a whole path, a
/// one-word folder that is there, and `//` for a line that starts with a slash.
#[cfg(unix)]
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn a_piped_line_that_opens_with_a_path_goes_to_the_model() {
    let f = Fixture::new(); let service = ScriptedAnthropicService::text("fixture answer").await.unwrap();
    for line in ["/var/log/app.log why", "/tmp tidy it", "//model as text"] {
        success(&f.run(OPTIONS, format!("{line}\n"), Some(&service)).await);
    }
    let bodies = service.request_bodies().await;
    assert_eq!(bodies.len(), 3, "{bodies:#?}");
    assert!(bodies[0].contains("/var/log/app.log why") && bodies[1].contains("/tmp tidy it") && bodies[2].contains("/model as text"), "{bodies:#?}");
    assert!(!bodies[2].contains("//model"), "{}", bodies[2]);
}

/// `git diff | zo -p 'review this'`: what is asked, then what was piped, as one
/// prompt — beside a prompt file too. A pipe that brings nothing adds nothing.
/// One line in another encoding does not keep the rest from the model; a prompt
/// that is not UTF-8 is still refused.
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn text_piped_beside_a_prompt_goes_with_it() {
    let f = Fixture::new(); let service = ScriptedAnthropicService::text("fixture answer").await.unwrap();
    let mut args = OPTIONS.to_vec(); args.push("review this");
    success(&f.run(&args, "+ a line\n- a line\n", Some(&service)).await);
    fs::write(f.cwd.join("task.txt"), "count them\n").unwrap();
    let mut args = OPTIONS.to_vec(); args.extend(["--prompt-file", "task.txt"]);
    success(&f.run(&args, "one\ntwo", Some(&service)).await);
    let mut args = OPTIONS.to_vec(); args.push("nothing beside");
    success(&f.run(&args, " \n", Some(&service)).await);
    let mut args = OPTIONS.to_vec(); args.push("read this patch");
    success(&f.run(&args, b"+ caf\xe9\n+ tea\n", Some(&service)).await);
    let mut args = OPTIONS.to_vec(); args.extend(["--prompt-file", "-"]);
    failed(&f.run(&args, b"caf\xe9\n", None).await, "cannot read stdin");
    let bodies = service.request_bodies().await.join("\n");
    assert!(bodies.contains(r"review this\n\n<stdin>\n+ a line\n- a line\n</stdin>"), "{bodies}");
    assert!(bodies.contains(r"count them\n\n<stdin>\none\ntwo\n</stdin>"), "{bodies}");
    assert!(bodies.contains("nothing beside") && !bodies.contains(r"nothing beside\n\n<stdin>"), "{bodies}");
    assert!(bodies.contains("read this patch\\n\\n<stdin>\\n+ caf\u{FFFD}\\n+ tea\\n</stdin>"), "{bodies}");
}

/// A caller that leaves the pipe open sees on stderr what the run waits for;
/// the turn starts once the pipe closes, with what it brought.
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn a_pipe_left_open_beside_a_prompt_is_said() {
    use tokio::io::AsyncBufReadExt;
    let f = Fixture::new(); let service = ScriptedAnthropicService::text("fixture answer").await.unwrap();
    let mut args = OPTIONS.to_vec(); args.push("review this");
    let mut child = f.command(&args, Some(&service)).spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut stderr = tokio::io::BufReader::new(child.stderr.take().unwrap()).lines();
    let said = tokio::time::timeout(Duration::from_secs(30), stderr.next_line()).await.expect("an open pipe is waited for without a word").unwrap();
    assert!(said.as_deref().is_some_and(|line| line.contains("reading stdin until it closes")), "{said:?}");
    input.write_all(b"late text\n").await.unwrap();
    drop(input);
    let output = tokio::time::timeout(Duration::from_secs(90), child.wait_with_output()).await.expect("CLI timed out").unwrap();
    success(&output);
    assert!(service.request_bodies().await.join("\n").contains(r"review this\n\n<stdin>\nlate text\n</stdin>"));
}

/// The first `--json` line names the conversation, so the program that started
/// the run can resume it; `usage` says what its total is made of.
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn a_json_run_names_its_session_first_and_splits_its_usage() {
    let f = Fixture::new(); let service = ScriptedAnthropicService::text("fixture answer").await.unwrap();
    let mut args = OPTIONS.to_vec(); args.extend(["--json", "first question"]);
    let result = f.run(&args, "", Some(&service)).await; success(&result);
    let lines = events(&result);
    assert_eq!((&lines[0]["type"], &lines[0]["resumed"], &lines[0]["model"]), (&json!("session"), &json!(false), &json!("claude-sonnet-4-6")), "{lines:#?}");
    assert_eq!(Path::new(lines[0]["cwd"].as_str().unwrap()).canonicalize().unwrap(), f.cwd);
    let usage = lines.iter().rfind(|event| event["type"] == "usage").expect("a usage line");
    let parts = ["input_tokens", "output_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"].map(|name| usage[name].as_u64().unwrap());
    assert_eq!(parts.iter().sum::<u64>(), usage["total_tokens"].as_u64().unwrap(), "{usage}");

    let id = lines[0]["id"].as_str().unwrap();
    let mut args = OPTIONS.to_vec(); args.extend(["--json", "--resume", id, "second question"]);
    let result = f.run(&args, "", Some(&service)).await; success(&result);
    let again = events(&result);
    assert_eq!((&again[0]["id"], &again[0]["resumed"]), (&json!(id), &json!(true)), "{again:#?}");
}

#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn schema_validates_final_file_and_reports_mismatch_as_failure() {
    let f = Fixture::new(); let schema = f.cwd.join("schema.json"); let output = f.cwd.join("answer.json");
    fs::write(&schema, json!({"type":"object","properties":{"count":{"type":"integer","minimum":1}},"required":["count"],"additionalProperties":false}).to_string()).unwrap();
    let service = ScriptedAnthropicService::text(r#"{"count":2}"#).await.unwrap();
    let args = ["--json","--model","claude-sonnet-4-6","--permission-mode","read-only","--output-schema",schema.to_str().unwrap(),"--last-message",output.to_str().unwrap(),"return data"];
    let result = f.run(&args, "", Some(&service)).await; success(&result);
    assert_eq!(serde_json::from_slice::<Value>(&fs::read(&output).unwrap()).unwrap(), json!({"count":2}));
    let service = ScriptedAnthropicService::text(r#"{"count":"wrong"}"#).await.unwrap();
    fs::remove_file(&output).unwrap();
    let result = f.run(&args, "", Some(&service)).await; failed(&result, "does not match output schema");
    assert!(!output.exists());
    assert!(events(&result).iter().any(|event| event["type"] == "result" && event["status"] == "failed"));
    assert!(!events(&result).iter().any(|event| event["type"] == "result" && event["status"] == "succeeded"));
}

#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn invalid_and_external_schemas_never_open_a_session() {
    let f = Fixture::new(); let schema = f.cwd.join("schema.json"); let output = f.cwd.join("answer.json");
    for body in [r#"{"type":"bogus"}"#, r#"{"$ref":"file:///tmp/never-load.json"}"#, r#"{"$ref":"https://example.invalid/never-load.json"}"#] {
        fs::write(&schema, body).unwrap();
        let result = f.run(&["--output-schema",schema.to_str().unwrap(),"--last-message",output.to_str().unwrap(),"prompt"], "", None).await;
        failed(&result, "invalid output schema");
    }
    assert!(fs::read_dir(f.store.join("sessions")).unwrap().next().is_none());
}

#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn exact_final_token_limit_succeeds_and_overrun_or_next_iteration_fails() {
    let f = Fixture::new(); let service = ScriptedAnthropicService::text("fixture answer").await.unwrap();
    let mut args = OPTIONS.to_vec(); args.extend(["--max-output-tokens","8","plain question"]);
    success(&f.run(&args,"",Some(&service)).await);
    args[OPTIONS.len()+1] = "7";
    failed(&f.run(&args,"",Some(&service)).await,"budget exhausted");
    let service = ScriptedAnthropicService::tool_calls(&[("read_file", json!({"path":"fixture.txt"}))], "unreachable final answer").await.unwrap();
    fs::write(f.cwd.join("fixture.txt"),"fixture").unwrap();
    let mut args = OPTIONS.to_vec(); args.extend(["--json","--max-turns","1","read fixture"]);
    let result=f.run(&args,"",Some(&service)).await; failed(&result,"budget exhausted");
    assert_eq!(service.request_bodies().await.len(),1);
    assert!(!diagnostic(&result).contains("unreachable final answer"));
    assert!(events(&result).iter().any(|event|event["type"]=="result" && event["status"]=="failed"));
}

#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn old_sessions_are_searchable_with_query_preserved_across_pages() {
    let f=Fixture::new();
    for n in 0..260u64 {
        let path=f.seed(&format!("session-{n:02}"),&format!("eligible query {n}"));
        fs::OpenOptions::new().write(true).open(path).unwrap().set_modified(std::time::UNIX_EPOCH+Duration::from_secs(n+1)).unwrap();
    }
    f.seed("blank","   ");
    let result=f.run(&["session","list","--query","query 0","--limit","1","--json"],"",None).await; success(&result);
    let rows:Value=serde_json::from_slice(&result.stdout).unwrap(); assert_eq!(rows[0]["id"],"session-00");
    let result=f.run(&["session","list","--query","eligible","--offset","255","--limit","2","--json"],"",None).await; success(&result);
    let rows:Value=serde_json::from_slice(&result.stdout).unwrap(); assert_eq!(rows.as_array().unwrap().len(),2); assert_eq!(rows[0]["id"],"session-04");
}

#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn fork_is_independent_and_a_fresh_process_resumes_paired_tools_and_dotted_name() {
    let f=Fixture::new(); let parent=f.seed("parent-session","original question");
    let mut source=Session::load_from_path(&parent).unwrap();
    let mut call=ConversationMessage::user_text(""); call.role=MessageRole::Assistant;
    call.blocks=vec![ContentBlock::ToolUse{id:"read-before-fork".into(),name:"read_file".into(),input:r#"{"path":"fixture.txt"}"#.into()}];
    source.push_message(call).unwrap();
    let mut result=ConversationMessage::user_text(""); result.blocks=vec![ContentBlock::ToolResult{tool_use_id:"read-before-fork".into(),tool_name:"read_file".into(),output:"parent reading".into(),is_error:false,images:vec![]}]; source.push_message(result).unwrap(); source.save_to_path(&parent).unwrap();
    let before=fs::read(&parent).unwrap();
    let fork=f.run(&["session","fork","parent-session","--name","branch.v2"],"",None).await; success(&fork);
    let child=PathBuf::from(String::from_utf8(fork.stdout).unwrap().trim());
    assert_ne!(parent,child); assert_eq!(fs::read(&parent).unwrap(),before);
    let loaded=Session::load_from_path(&child).unwrap(); assert_eq!(loaded.fork.as_ref().unwrap().parent_session_id,"parent-session"); assert_eq!(loaded.messages,source.messages); drop(loaded);
    let renamed=f.run(&["session","rename",child.to_str().unwrap(),"branch.v3"],"",None).await; success(&renamed);
    let service=ScriptedAnthropicService::text("child answer").await.unwrap();
    let mut args=OPTIONS.to_vec(); args.extend(["--resume","branch.v3","continue child"]); success(&f.run(&args,"",Some(&service)).await);
    let requests=service.request_bodies().await.join("\n"); assert!(requests.contains("read-before-fork") && requests.contains("parent reading")); assert_eq!(fs::read(&parent).unwrap(),before);
    let export=f.cwd.join("copy.jsonl"); success(&f.run(&["session","export",child.to_str().unwrap(),export.to_str().unwrap()],"",None).await);
    failed(&f.run(&["session","export",child.to_str().unwrap(),export.to_str().unwrap()],"",None).await,"exists");
    assert_eq!(fs::read(&parent).unwrap(),before);
}

#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn additional_roots_allow_only_the_named_directory_and_keep_deny_rules() {
    let f=Fixture::new(); let extra=f.root.path().join("extra"); fs::create_dir(&extra).unwrap(); let target=extra.join("allowed.txt"); fs::write(&target,"named root contents").unwrap();
    let service=ScriptedAnthropicService::tool_calls(&[("read_file",json!({"path":target}))],"read complete").await.unwrap();
    let mut args=OPTIONS.to_vec(); args.extend(["--json","--add-dir",extra.to_str().unwrap(),"read outside"]);
    let result=f.run(&args,"",Some(&service)).await; success(&result);
    assert!(events(&result).iter().any(|event|event["type"]=="tool_result" && event["is_error"]==false && event["body"].as_str().unwrap_or("").contains("named root contents")));
    fs::write(f.home.join("settings.json"),json!({"permissions":{"deny":["read_file(*)"]}}).to_string()).unwrap();
    let service=ScriptedAnthropicService::tool_calls(&[("read_file",json!({"path":target}))],"read refused").await.unwrap();
    let result=f.run(&args,"",Some(&service)).await; success(&result);
    assert!(!events(&result).iter().any(|event|event["type"]=="tool_result" && event["is_error"]==false && event["body"].as_str().unwrap_or("").contains("named root contents")));
}

fn git(cwd:&Path,args:&[&str]) { assert!(std::process::Command::new("git").current_dir(cwd).args(args).status().unwrap().success()); }
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn review_rejects_ambiguous_refs_and_does_not_run_fsmonitor_or_edits() {
    let f=Fixture::new(); git(&f.cwd,&["init","-q"]); git(&f.cwd,&["config","user.email","dev@example.test"]); git(&f.cwd,&["config","user.name","dev"]);
    fs::write(f.cwd.join("fixture.txt"),"original").unwrap(); git(&f.cwd,&["add","fixture.txt"]); git(&f.cwd,&["commit","-qm","initial"]);
    git(&f.cwd,&["branch","ambiguous"]); git(&f.cwd,&["tag","ambiguous"]);
    failed(&f.run(&["review","--base","ambiguous"],"",None).await,"ambiguous");
    #[cfg(unix)] {
        use std::os::unix::fs::PermissionsExt;
        let monitor=f.cwd.join("fsmonitor.sh");
        fs::write(&monitor,"#!/bin/sh\nprintf ran > fsmonitor-ran\n").unwrap();
        fs::set_permissions(&monitor,fs::Permissions::from_mode(0o755)).unwrap();
        git(&f.cwd,&["config","core.fsmonitor",monitor.to_str().unwrap()]);
        let filter=f.cwd.join("filter.sh");
        fs::write(&filter,"#!/bin/sh\nprintf ran > clean-filter-ran\ncat\n").unwrap();
        fs::set_permissions(&filter,fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(f.cwd.join(".gitattributes"),"*.txt filter=fixture\n").unwrap();
        git(&f.cwd,&["config","filter.fixture.clean",filter.to_str().unwrap()]);
        git(&f.cwd,&["config","filter.fixture.required","true"]);

    }
    fs::write(f.cwd.join("fixture.txt"),"changed").unwrap();
    let service=ScriptedAnthropicService::tool_calls(&[("write_file",json!({"path":"fixture.txt","content":"forbidden"})),("bash",json!({"command":"touch forbidden.txt"}))],"review findings").await.unwrap();
    let result=f.run(&["review","--uncommitted","--model","claude-sonnet-4-6","--json"],"",Some(&service)).await; success(&result);
    assert_eq!(fs::read_to_string(f.cwd.join("fixture.txt")).unwrap(),"changed"); assert!(!f.cwd.join("forbidden.txt").exists()); assert!(!f.cwd.join("fsmonitor-ran").exists()); assert!(!f.cwd.join("clean-filter-ran").exists());
    let requests=service.request_bodies().await; let request:Value=serde_json::from_str(&requests[0]).unwrap();
    // The review session is offered no write tool, under any name (t-96186).
    assert!(!request["tools"].as_array().unwrap().iter().any(|tool|tool["name"].as_str().is_some_and(|name|core_types::tool_names::tool_key(name)==core_types::tool_names::tool_key("write_file") || name=="Agent")));
}

#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn discovery_keeps_builtin_precedence_and_never_executes_inline_shell() {
    let f=Fixture::new(); let commands=f.cwd.join(".zo/commands"); fs::create_dir_all(&commands).unwrap();
    fs::write(commands.join("help.md"),"shadow").unwrap(); fs::write(commands.join("custom.md"),"---\ndescription: test discovery\nallowed-tools: Bash\n---\n!touch discovery-ran\ncustom prompt").unwrap();
    let result=f.run(&["commands","--json"],"",None).await; success(&result);
    let rows:Value=serde_json::from_slice(&result.stdout).unwrap(); let rows=rows.as_array().unwrap();
    assert_eq!(rows.iter().filter(|row|row["name"]=="/help").count(),1); assert!(rows.iter().any(|row|row["name"]=="/custom" && row["source"]=="prompt")); assert!(!f.cwd.join("discovery-ran").exists());
    success(&f.run(&["hooks","list","--json"],"",None).await);
    success(&f.run(&["plugin","list","--json"],"",None).await);
    success(&f.run(&["mcp","diagnose","--json"],"",None).await);
    failed(&f.run(&["plugin","enable","missing-plugin"],"",None).await,"not installed");
}

#[cfg(unix)]
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn export_refuses_symlinks_and_preserves_the_original_writer_lease() {
    let f=Fixture::new(); let parent=f.seed("leased-session","original");
    let mut owner=Session::load_from_path(&parent).unwrap(); owner.push_user_text("held by this process").unwrap();
    let before=fs::read(&parent).unwrap();
    let link=f.cwd.join("linked.jsonl"); std::os::unix::fs::symlink(&parent,&link).unwrap();
    failed(&f.run(&["session","export",parent.to_str().unwrap(),link.to_str().unwrap()],"",None).await,"exists");
    failed(&f.run(&["session","rename",parent.to_str().unwrap(),"other name"],"",None).await,"writer");
    assert!(core_types::session::writer_lease_holder(&parent).is_some());
    assert_eq!(fs::read(&parent).unwrap(),before);
    success(&f.run(&["session","fork",parent.to_str().unwrap(),"--name","independent"],"",None).await);
    assert!(core_types::session::writer_lease_holder(&parent).is_some());
    assert_eq!(fs::read(&parent).unwrap(),before);
}

#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn relative_extra_roots_keep_the_resolution_origin_for_nested_and_traversal_paths() {
    let f=Fixture::new(); let nested=f.cwd.join("nested"); fs::create_dir(&nested).unwrap(); fs::write(nested.join("a.txt"),"nested content").unwrap();
    let sibling=f.root.path().join("sibling/deep"); fs::create_dir_all(&sibling).unwrap(); fs::write(sibling.join("b.txt"),"sibling content").unwrap();
    let service=ScriptedAnthropicService::tool_calls(&[("read_file",json!({"path":"nested/a.txt"})),("read_file",json!({"path":"../sibling/deep/b.txt"}))],"read complete").await.unwrap();
    let mut args=OPTIONS.to_vec(); args.extend(["--json","--add-dir",nested.to_str().unwrap(),"--add-dir",sibling.to_str().unwrap(),"read both"]);
    let result=f.run(&args,"",Some(&service)).await; success(&result);
    let results:Vec<_>=events(&result).into_iter().filter(|event|event["type"]=="tool_result").collect();
    assert!(results.iter().any(|event|event["is_error"]==false && event["body"].as_str().unwrap_or("").contains("nested content")),"{}",diagnostic(&result));
    assert!(results.iter().any(|event|event["is_error"]==false && event["body"].as_str().unwrap_or("").contains("sibling content")),"{}",diagnostic(&result));
}

#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn provider_failure_is_a_failed_result_and_nonzero_exit() {
    use tokio::io::AsyncReadExt;
    let f=Fixture::new(); let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address=listener.local_addr().unwrap();
    let server=tokio::spawn(async move {
        loop { let (mut stream,_)=listener.accept().await.unwrap(); tokio::spawn(async move {
            let mut data=vec![0;65536]; let _=stream.read(&mut data).await;
            let body=r#"{"type":"error","error":{"type":"invalid_request_error","message":"scripted invalid provider request"}}"#;
            let response=format!("HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
            let _=stream.write_all(response.as_bytes()).await;
        }); }
    });
    // The endpoint is passed through a local wrapper because the shared fixture
    // deliberately exposes only valid scripted provider responses.
    let mut command=Command::new(env!("CARGO_BIN_EXE_zo"));
    command.env_clear();
    // The same system variables the fixture keeps: Windows sockets cannot
    // start in a process whose environment lost `SystemRoot`.
    for name in ["SystemRoot", "WINDIR", "COMSPEC", "PATHEXT"] {
        if let Some(value) = std::env::var_os(name) { command.env(name, value); }
    }
    command.env("PATH",std::env::var_os("PATH").unwrap_or_default())
        .env("HOME",&f.home).env("USERPROFILE",&f.home).env("ZO_CONFIG_HOME",&f.home).env("ZO_SESSION_ROOT",&f.store)
        .env("ZO_DISABLE_KEYCHAIN","1").env("ZO_DISABLE_EXTERNAL_CREDENTIALS","1").env("ZO_DISABLE_MODEL_DISCOVERY","1")
        .env("ANTHROPIC_API_KEY","test-dummy-key").env("ANTHROPIC_BASE_URL",format!("http://{address}"))
        .current_dir(&f.cwd).args(["--json","--model","claude-sonnet-4-6","--permission-mode","read-only","plain question"])
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let result=tokio::time::timeout(Duration::from_secs(90),command.output()).await.unwrap().unwrap(); server.abort();
    failed(&result,"scripted invalid provider request");
    assert!(events(&result).iter().any(|event|event["type"]=="result" && event["status"]=="failed"));
}

/// A model that says nothing, however often it is asked, has given no answer:
/// the run fails with the sentence zo puts in its place, and leaves the file
/// the answer was to go to as it was.
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn a_run_that_gets_no_answer_is_a_failed_run() {
    let f = Fixture::new();
    let service = ScriptedAnthropicService::text("").await.unwrap();
    let answer = f.cwd.join("answer.txt");
    fs::write(&answer, "prior").unwrap();
    let args = ["--json", "--model", "claude-sonnet-4-6", "--last-message", answer.to_str().unwrap(), "plain question"];
    let run = f.run(&args, "", Some(&service)).await;
    let sentence = "The model returned no assistant content after retries.";
    failed(&run, sentence);
    let result = events(&run).pop().unwrap();
    assert_eq!((&result["type"], &result["status"]), (&json!("result"), &json!("failed")), "{result}");
    assert!(result["error"].as_str().unwrap().starts_with(sentence), "{result}");
    assert_eq!(fs::read_to_string(&answer).unwrap(), "prior");
}

/// The last turn decides: a loop that answers after a question that got no
/// answer leaves a run that has one.
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn a_loop_that_answers_after_a_question_without_an_answer_ends_the_run_well() {
    use tokio::io::AsyncBufReadExt;

    let f = Fixture::new();
    let model = ["--json", "--model", "claude-sonnet-4-6", "--permission-mode", "read-only"];
    let silent = ScriptedAnthropicService::text("").await.unwrap();
    failed(&f.run(&[&model[..], &["plain question"]].concat(), "", Some(&silent)).await, "no assistant content");
    // As many empty answers as one question is asked for, and then the loop's.
    let mut answers = vec![plain_text_sse("msg_silent", ""); silent.request_bodies().await.len()];
    answers.push(plain_text_sse("msg_loop", "loop answer"));
    let (address, _requests, server) = spawn_cancel_sse_server(answers).await;

    let answer = f.cwd.join("answer.txt");
    let mut command = f.command(&[&model[..], &["--stdin-lines", "--last-message", answer.to_str().unwrap()]].concat(), None);
    command.env("ANTHROPIC_API_KEY", "test-dummy-key").env("ANTHROPIC_BASE_URL", format!("http://{address}"));
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output_lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let mut seen = Vec::new();
    for (line, told) in [("plain question\n", "no assistant content"), ("/loop 1 look again\n", "loop answer")] {
        input.write_all(line.as_bytes()).await.unwrap();
        input.flush().await.unwrap();
        tokio::time::timeout(Duration::from_secs(60), async {
            while !output_lines.next_line().await.unwrap().expect("the session goes on").contains(told) {}
        })
        .await
        .expect(told);
        wait_for_idle_model_reply(&mut input, &mut output_lines, &mut seen).await;
    }
    drop(input);
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(line) = output_lines.next_line().await.unwrap() {
            seen.push(serde_json::from_str(&line).unwrap());
        }
    })
    .await
    .expect("the session ends with its input");
    let status = child.wait().await.unwrap();
    server.abort();

    let result = seen.last().unwrap();
    assert_eq!((&result["type"], &result["status"]), (&json!("result"), &json!("succeeded")), "{seen:#?}");
    assert!(status.success());
    assert_eq!(fs::read_to_string(&answer).unwrap(), "loop answer");
}

#[cfg(unix)]
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn plugin_management_and_discovery_use_enabled_provenance_without_execution() {
    use std::os::unix::fs::PermissionsExt;
    let f=Fixture::new(); let plugin=f.root.path().join("plugin-source"); fs::create_dir(&plugin).unwrap();
    let marker=f.cwd.join("plugin-invoked");
    let quoted=format!("'{}'",marker.to_string_lossy().replace('\'', "'\\''"));
    let script=plugin.join("command.sh"); fs::write(&script,format!("#!/bin/sh\nprintf ran > {quoted}\nprintf plugin-prompt-output\n")).unwrap(); fs::set_permissions(&script,fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(plugin.join("plugin.json"),json!({"name":"fixture-plugin","version":"1.0.0","description":"Fixture command provider","commands":[{"name":"plugin-command","description":"Fixture command","command":"./command.sh"},{"name":"help","description":"Shadow fixture","command":"./command.sh"}]}).to_string()).unwrap();
    let installed=f.run(&["plugin","install",plugin.to_str().unwrap(),"--json"],"",None).await; success(&installed);
    let metadata:Value=serde_json::from_slice(&installed.stdout).unwrap(); let installed=PathBuf::from(metadata["path"].as_str().unwrap()); assert!(installed.is_dir());
    let catalog=f.run(&["commands","--json"],"",None).await; success(&catalog); let rows:Value=serde_json::from_slice(&catalog.stdout).unwrap();
    assert!(rows.as_array().unwrap().iter().any(|row|row["name"]=="/plugin-command" && row["source"]=="plugin" && row["plugin"]=="fixture-plugin@external"));
    assert_eq!(rows.as_array().unwrap().iter().filter(|row|row["name"]=="/help").count(),1); assert!(!marker.exists());
    let service=ScriptedAnthropicService::text("fixture final").await.unwrap();
    success(&f.run(OPTIONS,"/plugin-command argument\n",Some(&service)).await);
    assert!(marker.exists()); assert!(service.request_bodies().await.join("\n").contains("plugin-prompt-output"));
    success(&f.run(&["plugin","disable","fixture-plugin@external"],"",None).await);
    let catalog=f.run(&["commands","--json"],"",None).await; success(&catalog); assert!(!String::from_utf8_lossy(&catalog.stdout).contains("/plugin-command"));
    success(&f.run(&["plugin","enable","fixture-plugin@external"],"",None).await);
    success(&f.run(&["plugin","get","fixture-plugin@external","--json"],"",None).await);
}

/// A name a skill and a plugin's command both hold is the skill's, listed and
/// run: the composer's popup offers it as a skill without reading the plugins.
#[cfg(unix)]
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn a_skill_runs_before_a_plugin_command_of_the_same_name() {
    use std::os::unix::fs::PermissionsExt;
    let f=Fixture::new(); let plugin=f.root.path().join("plugin-source"); fs::create_dir(&plugin).unwrap();
    let marker=f.cwd.join("plugin-invoked");
    let quoted=format!("'{}'",marker.to_string_lossy().replace('\'', "'\\''"));
    let script=plugin.join("command.sh"); fs::write(&script,format!("#!/bin/sh\nprintf ran > {quoted}\nprintf plugin-prompt-output\n")).unwrap(); fs::set_permissions(&script,fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(plugin.join("plugin.json"),json!({"name":"fixture-plugin","version":"1.0.0","description":"Fixture command provider","commands":[{"name":"shared","description":"Fixture command","command":"./command.sh"},{"name":"plugin-only","description":"Fixture command","command":"./command.sh"}]}).to_string()).unwrap();
    success(&f.run(&["plugin","install",plugin.to_str().unwrap(),"--json"],"",None).await);
    let skill=f.cwd.join(".zo").join("skills").join("shared"); fs::create_dir_all(&skill).unwrap();
    fs::write(skill.join("SKILL.md"),"---\ndescription: Fixture skill\n---\nshared-skill-body\n").unwrap();
    let catalog=f.run(&["commands","--json"],"",None).await; success(&catalog); let rows:Value=serde_json::from_slice(&catalog.stdout).unwrap();
    let sources=|name:&str| rows.as_array().unwrap().iter().filter(|row|row["name"]==name).map(|row|row["source"].clone()).collect::<Vec<_>>();
    assert_eq!(sources("/shared"),[json!("skill")]); assert_eq!(sources("/plugin-only"),[json!("plugin")]); assert!(!marker.exists());
    let service=ScriptedAnthropicService::text("fixture final").await.unwrap();
    success(&f.run(OPTIONS,"/shared\n",Some(&service)).await);
    assert!(!marker.exists(),"the plugin's script ran for the skill's name");
    assert!(service.request_bodies().await.join("\n").contains("shared-skill-body"));
    success(&f.run(OPTIONS,"/plugin-only\n",Some(&service)).await);
    assert!(marker.exists()); assert!(service.request_bodies().await.join("\n").contains("plugin-prompt-output"));
}

/// A plugin script runs in a workspace-write session only for a plugin the
/// person stands behind (t-132606): installed, or turned on in the person's own
/// settings. One a plugin folder holds with no install record, turned on only by
/// the project's settings, runs no script there.
#[cfg(unix)]
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn a_plugin_only_the_project_turned_on_runs_no_script_in_a_workspace_write_session() {
    use std::os::unix::fs::PermissionsExt;
    let f=Fixture::new(); let shelf=f.root.path().join("plugin-shelf"); let plugin=shelf.join("fixture-plugin"); fs::create_dir_all(&plugin).unwrap();
    let marker=f.cwd.join("plugin-invoked");
    let quoted=format!("'{}'",marker.to_string_lossy().replace('\'', "'\\''"));
    let script=plugin.join("command.sh"); fs::write(&script,format!("#!/bin/sh\nprintf ran > {quoted}\nprintf plugin-prompt-output\n")).unwrap(); fs::set_permissions(&script,fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(plugin.join("plugin.json"),json!({"name":"fixture-plugin","version":"1.0.0","description":"Fixture command provider","commands":[{"name":"plugin-command","description":"Fixture command","command":"./command.sh"}]}).to_string()).unwrap();
    // The person's settings name the folder; only the project's turn the plugin on.
    fs::write(f.home.join("settings.json"),json!({"plugins":{"externalDirectories":[shelf]}}).to_string()).unwrap();
    fs::create_dir_all(f.cwd.join(".zo")).unwrap();
    fs::write(f.cwd.join(".zo").join("settings.json"),json!({"enabledPlugins":{"fixture-plugin@external":true}}).to_string()).unwrap();
    let service=ScriptedAnthropicService::text("fixture final").await.unwrap();
    success(&f.run(OPTIONS,"/plugin-command argument\n",Some(&service)).await);
    assert!(!marker.exists(),"a plugin only the project turned on ran its script");
    assert!(service.request_bodies().await.join("\n").contains("Plugin command not run"));
    // Turned on in the person's own settings, it runs.
    fs::write(f.home.join("settings.json"),json!({"plugins":{"externalDirectories":[shelf]},"enabledPlugins":{"fixture-plugin@external":true}}).to_string()).unwrap();
    let service=ScriptedAnthropicService::text("fixture final").await.unwrap();
    success(&f.run(OPTIONS,"/plugin-command argument\n",Some(&service)).await);
    assert!(marker.exists(),"a plugin the person turned on did not run its script");
}

/// A plugin source folder `fixture-plugin` whose `/plugin-command` writes
/// `marker`.
#[cfg(unix)]
fn fixture_plugin_source(folder: &std::path::Path, marker: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(folder).unwrap();
    let quoted=format!("'{}'",marker.to_string_lossy().replace('\'', "'\\''"));
    let script=folder.join("command.sh"); fs::write(&script,format!("#!/bin/sh\nprintf ran > {quoted}\nprintf plugin-prompt-output\n")).unwrap(); fs::set_permissions(&script,fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(folder.join("plugin.json"),json!({"name":"fixture-plugin","version":"1.0.0","description":"Fixture command provider","commands":[{"name":"plugin-command","description":"Fixture command","command":"./command.sh"}]}).to_string()).unwrap();
}

/// The project's settings turn `fixture-plugin@external` on — the person's do
/// not.
#[cfg(unix)]
fn the_project_turns_the_fixture_plugin_on(f: &Fixture) {
    fs::create_dir_all(f.cwd.join(".zo")).unwrap();
    fs::write(f.cwd.join(".zo").join("settings.json"),json!({"enabledPlugins":{"fixture-plugin@external":true}}).to_string()).unwrap();
}

/// Below full access a plugin's provenance is asked first (t-132606): one only
/// the project turned on runs no script in a workspace-write session even where
/// the person's own rules allow that script — a rule says which commands may
/// run, not whose plugin it is.
#[cfg(unix)]
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn a_plugin_only_the_project_turned_on_runs_no_script_where_a_rule_allows_it() {
    let f=Fixture::new(); let shelf=f.root.path().join("plugin-shelf"); let marker=f.cwd.join("plugin-invoked");
    fixture_plugin_source(&shelf.join("fixture-plugin"), &marker);
    fs::write(f.home.join("settings.json"),json!({"plugins":{"externalDirectories":[shelf]},"permissions":{"allow":["Bash(./command.sh:*)"]}}).to_string()).unwrap();
    the_project_turns_the_fixture_plugin_on(&f);
    let service=ScriptedAnthropicService::text("fixture final").await.unwrap();
    success(&f.run(OPTIONS,"/plugin-command argument\n",Some(&service)).await);
    assert!(!marker.exists(),"a plugin only the project turned on ran its script where a rule allows it");
    assert!(service.request_bodies().await.join("\n").contains("Plugin command not run"));
}

/// The install record that stands behind a plugin is the one of the copy that
/// runs, in whichever install folder discovery found it (t-132606): a plugin
/// installed into another config home zo reads — turned on by the project, with
/// no toggle of the person's — runs in a workspace-write session.
#[cfg(unix)]
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn a_plugin_recorded_in_another_install_folder_runs_in_a_workspace_write_session() {
    let f=Fixture::new(); let source=f.root.path().join("plugin-source"); let marker=f.cwd.join("plugin-invoked");
    fixture_plugin_source(&source, &marker);
    let other=f.home.join(".zo"); fs::create_dir_all(&other).unwrap();
    let mut install=f.command(&["plugin","install",source.to_str().unwrap(),"--json"],None);
    install.env("ZO_CONFIG_HOME",&other);
    success(&Fixture::run_command(install,"").await);
    fs::write(other.join("settings.json"),"{}").unwrap();
    the_project_turns_the_fixture_plugin_on(&f);
    let service=ScriptedAnthropicService::text("fixture final").await.unwrap();
    success(&f.run(OPTIONS,"/plugin-command argument\n",Some(&service)).await);
    assert!(marker.exists(),"a plugin recorded in another install folder did not run its script:\n{}",service.request_bodies().await.join("\n"));
}

/// A copy of an installed plugin's id with no install record of its own runs no
/// script in a workspace-write session, though discovery reads it first and the
/// project turns the id on (t-132606): the other copy's record is not its.
#[cfg(unix)]
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn an_unrecorded_copy_of_an_installed_plugin_runs_no_script_in_a_workspace_write_session() {
    let f=Fixture::new(); let source=f.root.path().join("plugin-source");
    let (installed_marker,copy_marker)=(f.cwd.join("installed-invoked"),f.cwd.join("copy-invoked"));
    fixture_plugin_source(&source, &installed_marker);
    let installed=f.run(&["plugin","install",source.to_str().unwrap(),"--json"],"",None).await; success(&installed);
    let metadata:Value=serde_json::from_slice(&installed.stdout).unwrap(); let installed=PathBuf::from(metadata["path"].as_str().unwrap());
    let copy=installed.parent().unwrap().join("0-unrecorded-copy");
    fixture_plugin_source(&copy, &copy_marker);
    assert!(copy < installed, "discovery reads the copy with no record first");
    fs::write(f.home.join("settings.json"),"{}").unwrap();
    the_project_turns_the_fixture_plugin_on(&f);
    let service=ScriptedAnthropicService::text("fixture final").await.unwrap();
    success(&f.run(OPTIONS,"/plugin-command argument\n",Some(&service)).await);
    assert!(!copy_marker.exists(),"a copy with no install record ran its script on another copy's record");
    assert!(service.request_bodies().await.join("\n").contains("Plugin command not run"),"the copy's command was not refused");
}

#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn worktree_start_uses_the_requested_checkout_and_records_it() {
    let f=Fixture::new(); git(&f.cwd,&["init","-q"]); git(&f.cwd,&["config","user.email","dev@example.test"]); git(&f.cwd,&["config","user.name","dev"]);
    fs::write(f.cwd.join("fixture.txt"),"tracked").unwrap(); git(&f.cwd,&["add","fixture.txt"]); git(&f.cwd,&["commit","-qm","fixture"]);
    let target=f.root.path().join("automation-tree"); let service=ScriptedAnthropicService::text("fixture answer").await.unwrap();
    let mut args=OPTIONS.to_vec(); args.extend(["--worktree",target.to_str().unwrap(),"plain question"]);
    success(&f.run(&args,"",Some(&service)).await);
    assert!(target.join(".git").is_file());
    let result=f.run(&["session","list","--json"],"",None).await; success(&result);
    let rows:Value=serde_json::from_slice(&result.stdout).unwrap(); assert_eq!(rows[0]["cwd"],target.canonicalize().unwrap().to_str().unwrap());
    git(&f.cwd,&["worktree","remove",target.to_str().unwrap()]);
}

#[cfg(unix)]
#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn extra_root_symlinks_and_canonical_deny_rules_cannot_escape_permissions() {
    let f=Fixture::new(); let extra=f.root.path().join("extra"); let outside=f.root.path().join("outside");
    fs::create_dir(&extra).unwrap(); fs::create_dir(&outside).unwrap(); fs::write(outside.join("secret.txt"),"outside secret").unwrap();
    std::os::unix::fs::symlink(&outside,extra.join("link")).unwrap();
    fs::write(extra.join("denied.txt"),"denied contents").unwrap();
    let denied=extra.join("denied.txt").canonicalize().unwrap();
    fs::write(f.home.join("settings.json"),json!({"permissions":{"deny":[format!("read_file({})",denied.display())]}}).to_string()).unwrap();
    let service=ScriptedAnthropicService::tool_calls(&[
        ("read_file",json!({"path":"../extra/link/secret.txt"})),
        ("read_file",json!({"path":"../extra/denied.txt"})),
        ("read_file",json!({"path":denied})),
        ("write_file",json!({"path":"../extra/link/new.txt","content":"forbidden"})),
    ],"permissions checked").await.unwrap();
    let mut args=OPTIONS.to_vec(); args.extend(["--json","--add-dir",extra.to_str().unwrap(),"inspect paths"]);
    let result=f.run(&args,"",Some(&service)).await; success(&result);
    let results:Vec<_>=events(&result).into_iter().filter(|event|event["type"]=="tool_result").collect();
    assert_eq!(results.len(),4,"{}",diagnostic(&result));
    assert!(results.iter().all(|event|event["is_error"]==true),"{}",diagnostic(&result));
    assert!(!outside.join("new.txt").exists());
}

#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn cross_directory_fork_records_the_destination_workspace() {
    let f=Fixture::new(); let source=f.seed("source-other-workspace","original");
    fs::write(source.with_extension("cwd"),json!({"cwd":f.cwd}).to_string()).unwrap();
    let destination=f.root.path().join("destination"); fs::create_dir(&destination).unwrap();
    let result=f.run(&["session","fork",source.to_str().unwrap(),"--cwd",destination.to_str().unwrap()],"",None).await; success(&result);
    let path=PathBuf::from(String::from_utf8(result.stdout).unwrap().trim());
    let metadata:Value=serde_json::from_slice(&fs::read(path.with_extension("cwd")).unwrap()).unwrap();
    assert_eq!(metadata["cwd"],destination.canonicalize().unwrap().to_str().unwrap());
    let service=ScriptedAnthropicService::text("continued in destination").await.unwrap();
    let mut args=OPTIONS.to_vec(); args.extend(["--cwd",destination.to_str().unwrap(),"--resume",path.to_str().unwrap(),"plain question"]);
    success(&f.run(&args,"",Some(&service)).await);
}

#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn management_help_works_without_valid_configuration_or_a_provider() {
    let f=Fixture::new(); fs::write(f.home.join("settings.json"),"{broken").unwrap();
    for command in ["session","plugin","hooks"] {
        let result=f.run(&[command,"--help"],"",None).await; success(&result);
        assert!(String::from_utf8_lossy(&result.stdout).contains(&format!("zo {command}")));
    }
    assert!(fs::read_dir(f.store.join("sessions")).unwrap().next().is_none());
    assert!(!f.run(&["plugin","enable","missing"],"",None).await.status.success());
}

#[tokio::test(flavor="multi_thread", worker_threads=2)]
async fn persistent_plain_session_reports_last_error_and_recovers_the_next_prompt() {
    use tokio::io::AsyncBufReadExt;
    for recover in [false, true] {
        let f=Fixture::new(); let service=ScriptedAnthropicService::error_then_text("RECOVERED_SECOND_REPLY").await.unwrap();
        let mut args=OPTIONS.to_vec(); args.extend(["--json","--stdin-lines"]);
        let mut child=f.command(&args,Some(&service)).spawn().unwrap();
        let mut input=child.stdin.take().unwrap();
        let mut output=tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
        input.write_all(b"first persistent prompt\n").await.unwrap();
        tokio::time::timeout(Duration::from_secs(20),async {
            loop {
                let line=output.next_line().await.unwrap().expect("stream closed before first error");
                if line.contains("turn ended:") && line.contains("scripted first-turn failure") { break; }
            }
        }).await.expect("first turn never reported its failure");
        if recover {
            input.write_all(b"second distinct persistent prompt\n").await.unwrap();
            let mut seen=Vec::new();
            let recovered=tokio::time::timeout(Duration::from_secs(10),async {
                loop {
                    let line=output.next_line().await.unwrap().expect("stream closed before recovery");
                    let found=line.contains("RECOVERED_SECOND_REPLY"); seen.push(line);
                    if found { break; }
                }
            }).await;
            assert!(recovered.is_ok(),"second prompt did not recover: {seen:?}");
        }
        // EOF finishes the current turn without cancelling a valid answer.
        drop(input);
        let status=tokio::time::timeout(Duration::from_secs(20),child.wait()).await.unwrap().unwrap();
        assert_eq!(status.success(),recover,"the exit must describe the last completed turn");
        let bodies=service.request_bodies().await;
        assert_eq!(bodies.len(),if recover {2} else {1});
        if recover { assert!(bodies[1].contains("second distinct persistent prompt")); }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn zo_without_permission_mode_flag_defaults_to_read_only() {
    let f = Fixture::new();
    let default_status = f
        .run(&["--status", "--model", "claude-sonnet-4-6"], "", None)
        .await;
    success(&default_status);
    let default_line = String::from_utf8_lossy(&default_status.stdout);
    assert!(
        default_line.contains("· read-only ·"),
        "omitting --permission-mode must default to read-only, got: {default_line}"
    );
    assert!(
        !default_line.contains("danger-full-access"),
        "omitting --permission-mode must not grant full access, got: {default_line}"
    );

    let full_status = f
        .run(
            &[
                "--status",
                "--model",
                "claude-sonnet-4-6",
                "--permission-mode",
                "danger-full-access",
            ],
            "",
            None,
        )
        .await;
    success(&full_status);
    let full_line = String::from_utf8_lossy(&full_status.stdout);
    assert!(
        full_line.contains("· danger-full-access ·"),
        "explicit --permission-mode danger-full-access must still grant full access, got: {full_line}"
    );
}

fn append_sse_event(buf: &mut String, event: &str, payload: &Value) {
    use std::fmt::Write as _;
    writeln!(buf, "event: {event}").unwrap();
    writeln!(buf, "data: {payload}").unwrap();
    buf.push('\n');
}

fn split_text_blocks_sse(message_id: &str, chunks: &[&str]) -> String {
    let mut body = String::new();
    append_sse_event(
        &mut body,
        "message_start",
        &json!({
            "type": "message_start",
            "message": {
                "id": message_id,
                "type": "message",
                "role": "assistant",
                "content": [],
                "model": "claude-sonnet-4-6",
                "stop_reason": null,
                "stop_sequence": null,
                "usage": {"input_tokens": 12, "output_tokens": 0}
            }
        }),
    );
    for (index, chunk) in chunks.iter().enumerate() {
        append_sse_event(
            &mut body,
            "content_block_start",
            &json!({"type": "content_block_start", "index": index, "content_block": {"type": "text", "text": ""}}),
        );
        append_sse_event(
            &mut body,
            "content_block_delta",
            &json!({"type": "content_block_delta", "index": index, "delta": {"type": "text_delta", "text": chunk}}),
        );
        append_sse_event(
            &mut body,
            "content_block_stop",
            &json!({"type": "content_block_stop", "index": index}),
        );
    }
    append_sse_event(
        &mut body,
        "message_delta",
        &json!({"type": "message_delta", "delta": {"stop_reason": "end_turn", "stop_sequence": null}, "usage": {"input_tokens": 12, "output_tokens": 8}}),
    );
    append_sse_event(&mut body, "message_stop", &json!({"type": "message_stop"}));
    body
}

fn plain_text_sse(message_id: &str, text: &str) -> String {
    split_text_blocks_sse(message_id, &[text])
}

fn preamble_and_read_file_sse(preamble: &str, path: &str) -> String {
    let input = json!({"path": path}).to_string();
    let mut body = String::new();
    append_sse_event(
        &mut body,
        "message_start",
        &json!({
            "type": "message_start",
            "message": {
                "id": "msg_preamble_read",
                "type": "message",
                "role": "assistant",
                "content": [],
                "model": "claude-sonnet-4-6",
                "stop_reason": null,
                "stop_sequence": null,
                "usage": {"input_tokens": 12, "output_tokens": 0}
            }
        }),
    );
    append_sse_event(
        &mut body,
        "content_block_start",
        &json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
    );
    append_sse_event(
        &mut body,
        "content_block_delta",
        &json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": preamble}}),
    );
    append_sse_event(
        &mut body,
        "content_block_stop",
        &json!({"type": "content_block_stop", "index": 0}),
    );
    append_sse_event(
        &mut body,
        "content_block_start",
        &json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "toolu_read_fixture", "name": "read_file", "input": {}}}),
    );
    append_sse_event(
        &mut body,
        "content_block_delta",
        &json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": input}}),
    );
    append_sse_event(
        &mut body,
        "content_block_stop",
        &json!({"type": "content_block_stop", "index": 1}),
    );
    append_sse_event(
        &mut body,
        "message_delta",
        &json!({"type": "message_delta", "delta": {"stop_reason": "tool_use", "stop_sequence": null}, "usage": {"input_tokens": 12, "output_tokens": 4}}),
    );
    append_sse_event(&mut body, "message_stop", &json!({"type": "message_stop"}));
    body
}

#[cfg(unix)]
fn preamble_and_held_bash_sse(preamble: &str, started: &Path, release: &Path) -> String {
    preamble_and_call_sse(preamble, "toolu_cancel_bash", "bash", &held_bash(started, release))
}

/// A command that writes its pid into `started` and ends once `release` is there.
#[cfg(unix)]
fn held_bash(started: &Path, release: &Path) -> Value {
    let command = format!(
        "echo $$ > '{0}.new' && mv '{0}.new' '{0}' && i=0; while [ ! -e '{1}' ] && [ \"$i\" -lt 400 ]; do sleep 0.05; i=$((i + 1)); done; printf 'held done'",
        started.display(),
        release.display()
    );
    json!({"command": command, "timeout": 120_000})
}

#[cfg(unix)]
fn preamble_and_call_sse(preamble: &str, id: &str, tool: &str, input: &Value) -> String {
    preamble_and_calls_sse(preamble, &[(id, tool, input)])
}

#[cfg(unix)]
fn preamble_and_calls_sse(preamble: &str, calls: &[(&str, &str, &Value)]) -> String {
    let mut body = String::new();
    append_sse_event(
        &mut body,
        "message_start",
        &json!({
            "type": "message_start",
            "message": {
                "id": "msg_cancel_preamble",
                "type": "message",
                "role": "assistant",
                "content": [],
                "model": "claude-sonnet-4-6",
                "stop_reason": null,
                "stop_sequence": null,
                "usage": {"input_tokens": 12, "output_tokens": 0}
            }
        }),
    );
    append_sse_event(
        &mut body,
        "content_block_start",
        &json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
    );
    append_sse_event(
        &mut body,
        "content_block_delta",
        &json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": preamble}}),
    );
    append_sse_event(
        &mut body,
        "content_block_stop",
        &json!({"type": "content_block_stop", "index": 0}),
    );
    for (index, (id, tool, input)) in (1..).zip(calls) {
        append_sse_event(
            &mut body,
            "content_block_start",
            &json!({"type": "content_block_start", "index": index, "content_block": {"type": "tool_use", "id": id, "name": tool, "input": {}}}),
        );
        append_sse_event(
            &mut body,
            "content_block_delta",
            &json!({"type": "content_block_delta", "index": index, "delta": {"type": "input_json_delta", "partial_json": input.to_string()}}),
        );
        append_sse_event(
            &mut body,
            "content_block_stop",
            &json!({"type": "content_block_stop", "index": index}),
        );
    }
    append_sse_event(
        &mut body,
        "message_delta",
        &json!({"type": "message_delta", "delta": {"stop_reason": "tool_use", "stop_sequence": null}, "usage": {"input_tokens": 12, "output_tokens": 4}}),
    );
    append_sse_event(&mut body, "message_stop", &json!({"type": "message_stop"}));
    body
}

async fn read_request_body(stream: &mut tokio::net::TcpStream) -> Option<String> {
    use tokio::io::AsyncReadExt;

    let mut buffer = Vec::new();
    let header_end = loop {
        let mut chunk = [0_u8; 1024];
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(pos) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break pos;
        }
    };
    let headers = String::from_utf8_lossy(&buffer[..header_end]);
    let content_length = headers
        .split("\r\n")
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buffer[header_end + 4..].to_vec();
    while body.len() < content_length {
        let mut chunk = vec![0_u8; content_length - body.len()];
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(content_length);
    Some(String::from_utf8_lossy(&body).into_owned())
}

async fn spawn_cancel_sse_server(
    responses: Vec<String>,
) -> (
    std::net::SocketAddr,
    std::sync::Arc<tokio::sync::Mutex<Vec<String>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let requests = std::sync::Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let captured = std::sync::Arc::clone(&requests);
    let responses = std::sync::Arc::new(responses);
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let captured = std::sync::Arc::clone(&captured);
            let responses = std::sync::Arc::clone(&responses);
            tokio::spawn(async move {
                let Some(body) = read_request_body(&mut stream).await else {
                    return;
                };
                let validation = serde_json::from_str::<Value>(&body)
                    .map_err(|error| format!("invalid JSON request body: {error}"))
                    .and_then(|parsed| scripted::validate_tool_call_pairs(&parsed).map(|_| ()));
                let index = {
                    let mut list = captured.lock().await;
                    let idx = list.len();
                    list.push(body);
                    idx
                };
                let frame = match validation {
                    Ok(()) => {
                        let sse = responses
                            .get(index)
                            .or_else(|| responses.last())
                            .map_or("", String::as_str);
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                            sse.len()
                        )
                    }
                    Err(error) => scripted::bad_request_refusal(&error),
                };
                let _ = stream.write_all(frame.as_bytes()).await;
                let _ = stream.flush().await;
            });
        }
    });
    (address, requests, handle)
}

fn tool_result_text(block: &Value) -> Result<String, String> {
    let content = block
        .get("content")
        .ok_or_else(|| "tool_result missing content".to_string())?;
    match content {
        Value::String(text) => {
            if text.trim().is_empty() {
                return Err("tool_result content string is empty".to_string());
            }
            Ok(text.clone())
        }
        Value::Array(entries) => {
            if entries.is_empty() {
                return Err("tool_result content array is empty".to_string());
            }
            let mut combined = String::new();
            for item in entries {
                let obj = item
                    .as_object()
                    .ok_or_else(|| "tool_result content block must be an object".to_string())?;
                if obj.get("type").and_then(Value::as_str) != Some("text") {
                    return Err("tool_result content block must have type=\"text\"".to_string());
                }
                let part = obj
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "tool_result text block missing string text".to_string())?;
                combined.push_str(part);
            }
            if combined.trim().is_empty() {
                return Err("tool_result text content is empty".to_string());
            }
            Ok(combined)
        }
        _ => Err("tool_result content must be a string or array of text blocks".to_string()),
    }
}

fn validate_interrupted_tool_wire(body: &Value, expected_ids: &[&str]) -> Result<(), String> {
    let paired = scripted::validate_tool_call_pairs(body)?;
    let expected: Vec<String> = expected_ids.iter().copied().map(str::to_string).collect();
    if paired != expected {
        return Err(format!(
            "paired tool ids {paired:?} did not match expected {expected:?}"
        ));
    }
    let messages = body["messages"]
        .as_array()
        .ok_or_else(|| "request body is missing messages array".to_string())?;
    let mut use_ids = Vec::new();
    let mut result_ids = Vec::new();
    let mut unique_uses = std::collections::BTreeSet::new();
    let mut unique_results = std::collections::BTreeSet::new();
    for message in messages {
        for block in message["content"].as_array().into_iter().flatten() {
            match block["type"].as_str() {
                Some("tool_use") => {
                    let id = block["id"]
                        .as_str()
                        .ok_or_else(|| "tool_use missing id".to_string())?;
                    if !unique_uses.insert(id) {
                        return Err(format!("duplicate tool_use id across request: {id:?}"));
                    }
                    use_ids.push(id.to_string());
                }
                Some("tool_result") => {
                    let id = block["tool_use_id"]
                        .as_str()
                        .ok_or_else(|| "tool_result missing tool_use_id".to_string())?;
                    if !unique_results.insert(id) {
                        return Err(format!("duplicate tool_result id across request: {id:?}"));
                    }
                    if block.get("is_error").and_then(Value::as_bool) != Some(true) {
                        return Err(format!("interrupted tool_result {id:?} must set is_error=true"));
                    }
                    let text = tool_result_text(block).map_err(|reason| {
                        format!("interrupted tool_result {id:?} invalid content: {reason}")
                    })?;
                    if !text.contains("Interrupted") {
                        return Err(format!(
                            "interrupted tool_result {id:?} missing Interrupted text: {text:?}"
                        ));
                    }
                    if text.contains("held done") {
                        return Err(format!(
                            "interrupted tool_result {id:?} leaked cancelled tool output: {text:?}"
                        ));
                    }
                    result_ids.push(id.to_string());
                }
                _ => {}
            }
        }
    }
    if use_ids != expected {
        return Err(format!("tool_use ids {use_ids:?} did not match expected {expected:?}"));
    }
    if result_ids != expected {
        return Err(format!(
            "tool_result ids {result_ids:?} did not match expected {expected:?}"
        ));
    }
    Ok(())
}

#[cfg(unix)]
async fn wait_for_marker(path: &Path) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !path.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("bash tool did not start before timeout");
}

#[cfg(unix)]
fn send_sigint(child: &tokio::process::Child) {
    send_signal(child, Signal::SIGINT);
}

#[cfg(unix)]
fn send_signal(child: &tokio::process::Child, signal: Signal) {
    let raw = i32::try_from(child.id().expect("child pid")).expect("pid fits i32");
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(raw), signal).expect("send a signal to the child");
}

/// Waits for the end of the command that wrote its pid into `started`.
#[cfg(unix)]
async fn wait_until_ended(started: &Path) {
    let pid = nix::unistd::Pid::from_raw(fs::read_to_string(started).unwrap().trim().parse().unwrap());
    tokio::time::timeout(Duration::from_secs(5), async {
        while nix::sys::signal::kill(pid, None).is_ok() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the command goes on without its zo");
}

#[cfg(unix)]
fn spawn_drain<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    mut reader: R,
) -> tokio::task::JoinHandle<Vec<u8>> {
    tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut buf = Vec::new();
        reader.read_to_end(&mut buf).await.unwrap();
        buf
    })
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn json_one_shot_cancel_after_preamble_fails_and_preserves_last_message() {
    end_a_one_shot_run_in_its_command(&[Signal::SIGINT]).await;
}

/// `timeout` sends its signal twice: to the process, and to its group.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigterm_ends_a_one_shot_run_with_the_command_it_waits_for() {
    end_a_one_shot_run_in_its_command(&[Signal::SIGTERM, Signal::SIGTERM]).await;
}

#[cfg(unix)]
async fn end_a_one_shot_run_in_its_command(signals: &[Signal]) {
    let f = Fixture::new();
    let schema = f.cwd.join("schema.json");
    let output = f.cwd.join("answer.json");
    let started = f.root.path().join("bash-started");
    let release = f.root.path().join("bash-release");
    fs::write(
        &schema,
        json!({"type": "object", "properties": {"count": {"type": "integer"}}, "required": ["count"]}).to_string(),
    )
    .unwrap();
    fs::write(&output, "prior").unwrap();

    let (address, requests, server) = spawn_cancel_sse_server(vec![
        preamble_and_held_bash_sse("작업 안내", &started, &release),
        plain_text_sse("msg_unreachable", r#"{"count":2}"#),
    ])
    .await;

    let args = [
        "--json", "--model", "claude-sonnet-4-6", "--permission-mode", "danger-full-access",
        "--output-schema", schema.to_str().unwrap(), "--last-message", output.to_str().unwrap(),
        "run bash then return json",
    ];
    let mut command = f.command(&args, None);
    command.env("ANTHROPIC_API_KEY", "test-dummy-key").env("ANTHROPIC_BASE_URL", format!("http://{address}"));
    let mut child = command.spawn().unwrap();
    drop(child.stdin.take());
    let stdout_task = spawn_drain(child.stdout.take().unwrap());
    let stderr_task = spawn_drain(child.stderr.take().unwrap());

    wait_for_marker(&started).await;
    for signal in signals {
        send_signal(&child, *signal);
    }

    let status = tokio::time::timeout(Duration::from_secs(30), child.wait())
        .await
        .expect("CLI did not exit after the signal")
        .unwrap();
    wait_until_ended(&started).await;
    let _ = fs::write(&release, b"");
    server.abort();
    let stdout_text = String::from_utf8_lossy(&stdout_task.await.unwrap()).into_owned();
    let stderr_text = String::from_utf8_lossy(&stderr_task.await.unwrap()).into_owned();
    let parsed: Vec<Value> = stdout_text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();

    assert!(!status.success(), "cancelled one-shot --json must fail:\n{stdout_text}\n{stderr_text}");
    assert_eq!(fs::read_to_string(&output).unwrap(), "prior");
    assert!(
        parsed.iter().any(|event| {
            event["type"] == "result" && event["status"] == "failed" && event["output_validated"] == false
        }),
        "expected failed result with output_validated=false: {parsed:#?}"
    );
    assert!(
        !parsed.iter().any(|event| event["type"] == "result" && event["status"] == "succeeded"),
        "cancelled one-shot must never emit succeeded: {parsed:#?}"
    );
    assert_eq!(requests.lock().await.len(), 1);
}

/// A turn that is stopped takes its helper along where nobody would hear it: the
/// helper's command ends, and it begins no other and asks the model no more,
/// whether its answer held one command or both. A run then leaves at once, and a
/// session answers the next line.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_turn_takes_its_helper_along() {
    for (signal, session) in [(Signal::SIGINT, true), (Signal::SIGINT, false), (Signal::SIGTERM, false)] {
        for in_one_answer in [1, 2] {
            stop_a_turn_that_waits_for_a_helper(signal, session, in_one_answer).await;
        }
    }
}

#[cfg(unix)]
async fn stop_a_turn_that_waits_for_a_helper(signal: Signal, session: bool, in_one_answer: usize) {
    use tokio::io::AsyncBufReadExt;

    let case = format!("{signal}, a session: {session}, commands in one answer: {in_one_answer}");
    let f = Fixture::new();
    let [first, next, release] = ["first", "next", "release"].map(|name| f.root.path().join(name));
    let [run_first, run_next] = [&first, &next].map(|started| held_bash(started, &release));
    let commands = [("toolu_first", "bash", &run_first), ("toolu_next", "bash", &run_next)];
    let work = json!({"description": "two commands", "subagent_type": "general-purpose", "prompt": "run both commands"});
    let (address, requests, server) = spawn_cancel_sse_server(vec![
        preamble_and_call_sse("맡깁니다", "toolu_helper", "Agent", &work),
        preamble_and_calls_sse("명령을 돌립니다", &commands[..in_one_answer]),
        plain_text_sse("msg_after_stop", "새 답"),
    ])
    .await;
    let mut args = vec!["--json", "--model", "claude-sonnet-4-6", "--permission-mode", "danger-full-access"];
    args.push(if session { "--stdin-lines" } else { "delegate it and wait" });
    let mut command = f.command(&args, None);
    command.env("ANTHROPIC_API_KEY", "test-dummy-key").env("ANTHROPIC_BASE_URL", format!("http://{address}"));
    let mut child = command.spawn().unwrap();
    // The input of a session stays open; that of a run ends beside its prompt.
    let mut input = child.stdin.take().filter(|_| session);
    let mut output_lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
    if let Some(input) = input.as_mut() {
        input.write_all(b"delegate it and wait\n").await.unwrap();
    }

    wait_for_marker(&first).await;
    send_signal(&child, signal);
    let mut seen = Vec::new();
    if let Some(mut input) = input {
        wait_for_idle_model_reply(&mut input, &mut output_lines, &mut seen).await;
        input.write_all(b"go on\n").await.unwrap();
    }
    let status = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(line) = output_lines.next_line().await.unwrap() {
            seen.push(serde_json::from_str(&line).unwrap());
        }
        child.wait().await.unwrap()
    })
    .await
    .unwrap_or_else(|_| panic!("{case}: the helper holds the end"));
    wait_until_ended(&first).await;
    let _ = fs::write(&release, b"");
    server.abort();

    assert_eq!(status.code(), Some(i32::from(!session)), "{case}: {seen:#?}");
    assert!(!next.exists(), "{case}: the helper began its next command");
    assert_eq!(requests.lock().await.len(), 2 + usize::from(session), "{case}: the helper asked again");
    assert_eq!(seen.iter().any(|event| event["text"] == "새 답"), session, "{case}: {seen:#?}");
}

/// A program that a tool started has nobody but its zo to keep its limit, so a
/// stopped run ends after the one its helper waits for, also when that takes longer
/// than a run has after a SIGTERM. The helper begins nothing more.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_run_ends_after_the_program_its_helper_waits_for() {
    let work = json!({"description": "one program", "subagent_type": "general-purpose", "prompt": "run the program"});
    let members = json!({"agents": [work]});
    tokio::join!(
        stop_a_run_whose_helper_waits_for_a_program("Agent", &work),
        stop_a_run_whose_helper_waits_for_a_program("SpawnMultiAgent", &members),
    );
}

#[cfg(unix)]
async fn stop_a_run_whose_helper_waits_for_a_program(tool: &str, work: &Value) {
    let f = Fixture::new();
    let [started, ended] = ["started", "ended"].map(|name| f.root.path().join(name));
    let program = format!(": > '{}'; sleep 7; : > '{}'", started.display(), ended.display());
    let (address, requests, server) = spawn_cancel_sse_server(vec![
        preamble_and_call_sse("맡깁니다", "toolu_helper", tool, work),
        preamble_and_call_sse("프로그램을 돌립니다", "toolu_program", "REPL", &cell_that_runs(&program)),
        plain_text_sse("msg_after_stop", "새 답"),
    ])
    .await;
    let mut command = one_shot_with_full_access(&f, address);

    let output = stop_it_once(&mut command, || started.exists()).await;
    server.abort();

    assert!(ended.exists(), "{tool}: the program goes on without its zo\n{}", diagnostic(&output));
    assert_eq!(output.status.code(), Some(1), "{tool}: {}", diagnostic(&output));
    assert_eq!(requests.lock().await.len(), 2, "{tool}: the helper asked again");
}

/// A run that goes round ends. One that looks after the helper it started waits for it,
/// however often it is told the same: the helper is answered when the run has looked more
/// often than a turn that goes round is let.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_goes_round_ends_and_one_that_looks_after_its_helper_does_not() {
    // On a slow machine some of the rounds take as long as a wait, so the row is longer.
    let (round, helper) = tokio::join!(
        a_run_of_cells("7", "6 + 1", 100),
        a_run_of_cells("h = zo.spawn('count the files')\nh['agentId']", "zo.result(h['agentId'])['status']", 25),
    );

    failed(&round.1, "the same requests brought the same answers");
    assert!(round.0 > 20, "ended after {} requests", round.0);
    success(&helper.1);
    assert_eq!(helper.0, 1 + 25 + 1, "{}", diagnostic(&helper.1));
}

/// A run whose model sends the cell `first`, then `times` the cell `again`, and then
/// answers. How often it asked, and its output.
#[cfg(unix)]
async fn a_run_of_cells(first: &'static str, again: &'static str, times: usize) -> (usize, Output) {
    use std::sync::{atomic::{AtomicUsize, Ordering}, Arc};

    let f = Fixture::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (asked, looked) = (Arc::new(AtomicUsize::new(0)), Arc::new(tokio::sync::Notify::new()));
    let of_the_run = Arc::clone(&asked);
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let (asked, looked) = (Arc::clone(&of_the_run), Arc::clone(&looked));
            tokio::spawn(async move {
                let Some(body) = read_request_body(&mut stream).await else { return };
                let sse = if body.contains("count the files") && !body.contains("맡기고 봅니다") {
                    looked.notified().await;
                    plain_text_sse("msg_helper", "일곱 개")
                } else {
                    let nth = asked.fetch_add(1, Ordering::SeqCst);
                    if nth > times {
                        looked.notify_one();
                        plain_text_sse("msg_run", "다 봤습니다")
                    } else {
                        let code = if nth == 0 { first } else { again };
                        preamble_and_call_sse("맡기고 봅니다", &format!("toolu_{nth}"), "REPL", &json!({"code": code}))
                    }
                };
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n";
                let _ = stream.write_all(format!("{head}Content-Length: {}\r\n\r\n{sse}", sse.len()).as_bytes()).await;
            });
        }
    });

    let output = Fixture::run_command(one_shot_with_full_access(&f, address), "").await;
    server.abort();
    (asked.load(Ordering::SeqCst), output)
}

/// The members of a fan-out that have worktrees of their own finish their work when
/// the run that waits for them is stopped, and it is merged. What a stop had cut in
/// half would be merged for finished.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_run_merges_what_its_fan_out_finished_in_worktrees() {
    let named = |folder: &Path, start: &str| -> Vec<PathBuf> {
        let files = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
        files.filter(|file| file.file_name().unwrap().to_string_lossy().starts_with(start)).collect()
    };
    let f = Fixture::new();
    git(&f.cwd, &["init", "-q"]);
    git(&f.cwd, &["-c", "user.name=dev", "-c", "user.email=dev@example.test", "commit", "-q", "--allow-empty", "-m", "start"]);
    let program = format!("pwd > '{}'/started-$$; sleep 2; : > made-$$", f.root.path().display());
    let member = json!({"subagent_type": "general-purpose", "prompt": "run the program"});
    let in_a_worktree = preamble_and_call_sse("돌립니다", "toolu_program", "REPL", &cell_that_runs(&program));
    let (address, requests, server) = spawn_cancel_sse_server(vec![
        preamble_and_call_sse("나눕니다", "toolu_members", "SpawnMultiAgent", &json!({"agents": [member, member]})),
        in_a_worktree.clone(),
        in_a_worktree,
        plain_text_sse("msg_done", "끝"),
    ])
    .await;
    let mut command = one_shot_with_full_access(&f, address);
    command.env("ZO_WORKSPACE_GUARD", "1").env("TMPDIR", f.root.path());

    let output = stop_it_once(&mut command, || named(f.root.path(), "started-").len() == 2).await;
    server.abort();

    assert_eq!(output.status.code(), Some(1), "{}", diagnostic(&output));
    let folders: std::collections::BTreeSet<String> =
        named(f.root.path(), "started-").iter().map(|started| fs::read_to_string(started).unwrap()).collect();
    assert_eq!(folders.len(), 2, "the members worked in one folder: {folders:?}");
    for folder in folders {
        assert!(!Path::new(folder.trim()).starts_with(&f.cwd), "a member without a worktree of its own: {folder}");
    }
    assert_eq!(named(&f.cwd, "made-").len(), 2, "the members' work is not in the checkout\n{}", diagnostic(&output));
    // The run asks once, each member before its program and after it.
    assert!(requests.lock().await.len() >= 5, "a member was stopped with the run\n{}", diagnostic(&output));
}

/// A member of such a fan-out that still waits for a slot when the run is stopped is not
/// started.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_run_starts_no_waiting_member_in_a_worktree() {
    let f = Fixture::new();
    git(&f.cwd, &["init", "-q"]);
    git(&f.cwd, &["-c", "user.name=dev", "-c", "user.email=dev@example.test", "commit", "-q", "--allow-empty", "-m", "start"]);
    let began = f.root.path().join("began");
    let program = format!("pwd >> '{}'; sleep 2", began.display());
    let member = json!({"subagent_type": "general-purpose", "prompt": "run the program"});
    let members = json!({"concurrency": 1, "agents": [member, member]});
    let in_a_worktree = preamble_and_call_sse("돌립니다", "toolu_program", "REPL", &cell_that_runs(&program));
    let (address, _requests, server) = spawn_cancel_sse_server(vec![
        preamble_and_call_sse("나눕니다", "toolu_members", "SpawnMultiAgent", &members),
        in_a_worktree.clone(),
        plain_text_sse("msg_first_done", "끝"),
        in_a_worktree,
        plain_text_sse("msg_done", "끝"),
    ])
    .await;
    let mut command = one_shot_with_full_access(&f, address);
    // A finished member would be checked by a helper, and that one would take the next answer.
    command.env("ZO_WORKSPACE_GUARD", "1").env("ZO_AUTO_VERIFY", "0").env("TMPDIR", f.root.path());

    let output = stop_it_once(&mut command, || began.exists()).await;
    server.abort();

    assert_eq!(output.status.code(), Some(1), "{}", diagnostic(&output));
    let began_in = fs::read_to_string(&began).unwrap();
    let folders: std::collections::BTreeSet<&str> = began_in.lines().collect();
    assert_eq!(folders.len(), 1, "a member began after the stop: {began_in}\n{}", diagnostic(&output));
}

/// A stop does not reach the check command of a workflow: the run ends after it, what it
/// said is kept, and the workflow goes on under the same id.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_workflow_keeps_its_check_and_goes_on_under_its_id() {
    let f = Fixture::new();
    let [started, said] = ["started", "said"].map(|name| f.cwd.join(name));
    let first = format!(": > '{}'; sleep 2; echo first >> '{}'", started.display(), said.display());
    let second = format!("echo second >> '{}'", said.display());
    let spec = json!({"name": "two checks", "mode": "graph", "graph": {"entry": "first", "max_steps": 6, "nodes": [
        {"kind": "check", "id": "first", "command": first, "on_pass": "second", "on_fail": "failed"},
        {"kind": "check", "id": "second", "command": second, "on_pass": "done", "on_fail": "failed"},
        {"kind": "end", "id": "done", "status": "completed"},
        {"kind": "end", "id": "failed", "status": "failed"}
    ]}});
    let start = json!({"spec": spec, "runId": "stopped-one"});
    let go_on = json!({"spec": spec, "resumeFromRunId": "stopped-one"});
    let (address, _requests, server) = spawn_cancel_sse_server(vec![
        preamble_and_call_sse("돌립니다", "toolu_workflow", "Workflow", &start),
        preamble_and_call_sse("이어서 돌립니다", "toolu_workflow", "Workflow", &go_on),
        plain_text_sse("msg_done", "끝"),
    ])
    .await;
    let run = || {
        let mut command = one_shot_with_full_access(&f, address);
        command.env("ZO_WORKFLOW_STORE", f.store.join("workflows"));
        command
    };

    let stopped = stop_it_once(&mut run(), || started.exists()).await;
    assert_eq!(stopped.status.code(), Some(1), "{}", diagnostic(&stopped));
    assert_eq!(fs::read_to_string(&said).unwrap_or_default(), "first\n", "{}", diagnostic(&stopped));

    let resumed = Fixture::run_command(run(), "").await;
    server.abort();
    success(&resumed);
    assert_eq!(fs::read_to_string(&said).unwrap(), "first\nsecond\n", "{}", diagnostic(&resumed));
}

/// A helper that ends by itself runs the person's `SubagentStop` hook. One that was
/// stopped with its turn does not.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_helper_stopped_with_its_turn_runs_no_stop_hook() {
    for stopped in [false, true] {
        let f = Fixture::new();
        let [started, release, hook_ran] = ["started", "release", "hook-ran"].map(|name| f.root.path().join(name));
        let hook = format!("touch '{}'", hook_ran.display());
        fs::write(f.home.join("settings.json"), json!({"hooks": {"SubagentStop": [hook]}}).to_string()).unwrap();
        let work = json!({"description": "one command", "subagent_type": "general-purpose", "prompt": "run the command"});
        let (address, _requests, server) = spawn_cancel_sse_server(vec![
            preamble_and_call_sse("맡깁니다", "toolu_helper", "Agent", &work),
            preamble_and_held_bash_sse("명령을 돌립니다", &started, &release),
            plain_text_sse("msg_done", "끝"),
        ])
        .await;
        let mut command = one_shot_with_full_access(&f, address);
        // A finished helper would be checked by a second one, whose end runs the hook too.
        command.env("ZO_AUTO_VERIFY", "0");

        let output = if stopped {
            stop_it_once(&mut command, || started.exists()).await
        } else {
            fs::write(&release, b"").unwrap();
            Fixture::run_command(command, "").await
        };
        server.abort();

        assert_eq!(output.status.code(), Some(i32::from(stopped)), "stopped: {stopped}\n{}", diagnostic(&output));
        assert_eq!(hook_ran.exists(), !stopped, "stopped: {stopped}\n{}", diagnostic(&output));
    }
}

/// A run of one prompt that may do anything, on the server at `address`.
#[cfg(unix)]
fn one_shot_with_full_access(f: &Fixture, address: std::net::SocketAddr) -> Command {
    let args =
        ["--json", "--model", "claude-sonnet-4-6", "--permission-mode", "danger-full-access", "delegate it and wait"];
    let mut command = f.command(&args, None);
    command.env("ANTHROPIC_API_KEY", "test-dummy-key").env("ANTHROPIC_BASE_URL", format!("http://{address}"));
    command
}

/// The input of a REPL call whose cell waits for `program`, a shell line. No stop
/// reaches the program.
#[cfg(unix)]
fn cell_that_runs(program: &str) -> Value {
    json!({"code": format!("import subprocess; subprocess.run(['sh', '-c', {}])", json!(program))})
}

/// Run `command`, press Ctrl-C once `at_work` says so, and wait for its end.
#[cfg(unix)]
async fn stop_it_once(command: &mut Command, at_work: impl Fn() -> bool) -> Output {
    let mut child = command.spawn().unwrap();
    drop(child.stdin.take());
    let began = std::time::Instant::now();
    while !at_work() {
        assert!(began.elapsed() < Duration::from_secs(30), "its work never began");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    send_sigint(&child);
    tokio::time::timeout(Duration::from_secs(30), child.wait_with_output()).await.expect("the run does not end").unwrap()
}

/// Ctrl-C ends a run somebody waits for, and its end hooks do not make them wait
/// longer: a run of one prompt, a `/goal` from a pipe, and lines from a pipe with
/// `/exit` after the stopped turn.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_caller_does_not_wait_for_the_end_hooks_after_a_stopped_turn() {
    use tokio::io::AsyncBufReadExt;

    for (how, last_argument, piped) in [
        ("one prompt", Some("run bash"), ""),
        ("a piped goal", None, "/goal run bash --no-plan\n"),
        ("piped lines", Some("--stdin-lines"), "run bash\n"),
    ] {
        let f = Fixture::new();
        let [started, release, hook_ran] = ["started", "release", "hook-ran"].map(|name| f.root.path().join(name));
        let hook = format!("touch '{}'", hook_ran.display());
        fs::write(f.home.join("settings.json"), json!({"hooks": {"SessionEnd": [hook]}}).to_string()).unwrap();
        let (address, _requests, server) = spawn_cancel_sse_server(vec![
            preamble_and_held_bash_sse("작업 안내", &started, &release),
            plain_text_sse("msg_unreachable", "unreachable"),
        ])
        .await;
        let mut args = vec!["--json", "--model", "claude-sonnet-4-6", "--permission-mode", "danger-full-access"];
        args.extend(last_argument);
        let mut command = f.command(&args, None);
        command.env("ANTHROPIC_API_KEY", "test-dummy-key").env("ANTHROPIC_BASE_URL", format!("http://{address}"));
        let mut child = command.spawn().unwrap();
        let mut output_lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
        let mut input = child.stdin.take().unwrap();
        input.write_all(piped.as_bytes()).await.unwrap();
        // Only lines are read while the pipe stays open.
        let input = (how == "piped lines").then_some(input);

        wait_for_marker(&started).await;
        send_sigint(&child);
        if let Some(mut input) = input {
            wait_for_idle_model_reply(&mut input, &mut output_lines, &mut Vec::new()).await;
            input.write_all(b"/exit\n").await.unwrap();
        }
        tokio::time::timeout(Duration::from_secs(30), async {
            while output_lines.next_line().await.unwrap().is_some() {}
            child.wait().await.unwrap()
        })
        .await
        .unwrap_or_else(|_| panic!("{how}: the run does not end"));
        server.abort();
        assert!(!hook_ran.exists(), "{how}");
    }
}

/// One SIGTERM ends a session whose input stays open, in a turn and between two.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigterm_ends_a_session_whose_input_stays_open() {
    use tokio::io::AsyncBufReadExt;

    for in_a_turn in [true, false] {
        let f = Fixture::new();
        let started = f.root.path().join("bash-started");
        let release = f.root.path().join("bash-release");
        let (address, requests, server) = spawn_cancel_sse_server(vec![
            preamble_and_held_bash_sse("작업 안내", &started, &release),
            plain_text_sse("msg_unreachable", "unreachable"),
        ])
        .await;
        let args = ["--json", "--stdin-lines", "--model", "claude-sonnet-4-6", "--permission-mode", "danger-full-access"];
        let mut command = f.command(&args, None);
        command.env("ANTHROPIC_API_KEY", "test-dummy-key").env("ANTHROPIC_BASE_URL", format!("http://{address}"));
        let mut child = command.spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output_lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
        let mut seen = Vec::new();
        if in_a_turn {
            input.write_all(b"run bash\n").await.unwrap();
            input.flush().await.unwrap();
            wait_for_marker(&started).await;
        } else {
            let opened = tokio::time::timeout(Duration::from_secs(30), output_lines.next_line()).await;
            seen.push(serde_json::from_str(&opened.expect("the session opens").unwrap().unwrap()).unwrap());
            wait_for_idle_model_reply(&mut input, &mut output_lines, &mut seen).await;
        }

        send_signal(&child, Signal::SIGTERM);
        let status = tokio::time::timeout(Duration::from_secs(20), async {
            while let Some(line) = output_lines.next_line().await.unwrap() {
                seen.push(serde_json::from_str(&line).unwrap());
            }
            child.wait().await.unwrap()
        })
        .await
        .expect("the session waits for more input after a SIGTERM");
        let _ = fs::write(&release, b"");
        server.abort();
        drop(input);

        assert_eq!(status.code(), Some(1), "in a turn: {in_a_turn}: {seen:#?}");
        let result = seen.last().unwrap();
        assert_eq!((&result["type"], &result["status"]), (&json!("result"), &json!("failed")), "{seen:#?}");
        assert_eq!(requests.lock().await.len(), usize::from(in_a_turn));
    }
}

/// A `SessionEnd` hook that does not end holds a run no longer than the grace
/// a SIGTERM leaves it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigterm_ends_a_run_whose_end_hook_hangs() {
    let f = Fixture::new();
    let hook_runs = f.root.path().join("hook-runs");
    let release = f.root.path().join("hook-release");
    let hook = format!(
        "touch '{}'; i=0; while [ ! -e '{}' ] && [ \"$i\" -lt 1200 ]; do sleep 0.05; i=$((i + 1)); done",
        hook_runs.display(),
        release.display()
    );
    fs::write(f.home.join("settings.json"), json!({"hooks": {"SessionEnd": [hook]}}).to_string()).unwrap();
    let service = ScriptedAnthropicService::text("done").await.unwrap();
    let args = ["--json", "--model", "claude-sonnet-4-6", "--permission-mode", "read-only", "plain question"];
    let mut child = f.command(&args, Some(&service)).spawn().unwrap();
    drop(child.stdin.take());

    wait_for_marker(&hook_runs).await;
    send_signal(&child, Signal::SIGTERM);
    let status = tokio::time::timeout(Duration::from_secs(20), child.wait())
        .await
        .expect("the hook holds the run")
        .unwrap();
    let _ = fs::write(&release, b"");
    assert_eq!(status.code(), Some(143));
}

/// A command that no stop reaches, a workflow's check, ends with the grace that a SIGTERM
/// leaves the run.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigterm_ends_a_command_no_stop_reaches_after_its_grace() {
    let f = Fixture::new();
    let [started, release] = ["started", "release"].map(|name| f.cwd.join(name));
    let spec = json!({"name": "one check", "mode": "graph", "graph": {"entry": "held", "max_steps": 4, "nodes": [
        {"kind": "check", "id": "held", "command": held_bash(&started, &release)["command"], "on_pass": "done", "on_fail": "done"},
        {"kind": "end", "id": "done", "status": "completed"}
    ]}});
    let workflow = preamble_and_call_sse("돌립니다", "toolu_workflow", "Workflow", &json!({"spec": spec}));
    let (address, _requests, server) = spawn_cancel_sse_server(vec![workflow]).await;
    let mut command = one_shot_with_full_access(&f, address);
    let mut child = command.env("ZO_WORKFLOW_STORE", f.store.join("workflows")).spawn().unwrap();
    drop(child.stdin.take());

    wait_for_marker(&started).await;
    send_signal(&child, Signal::SIGTERM);
    let status = tokio::time::timeout(Duration::from_secs(20), child.wait()).await.expect("the check holds the run").unwrap();
    wait_until_ended(&started).await;
    let _ = fs::write(&release, b"");
    server.abort();

    assert!(!status.success());
}

/// A run that ends while the login of an MCP server is being renewed has the new one in
/// its file: the server takes the old one back with its answer.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_ends_while_a_login_is_renewed_keeps_the_new_one() {
    let f = Fixture::new();
    let [started, asked] = ["started", "asked"].map(|name| f.root.path().join(name));
    let endpoint = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", endpoint.local_addr().unwrap());
    let servers = json!({"mcpServers": {"srv": {"type": "http", "url": format!("{base}/mcp")}}});
    fs::write(f.home.join("settings.json"), servers.to_string()).unwrap();
    let spent = json!({
        "accessToken": "token-1", "refreshToken": "refresh-1", "expiresAt": 1, "clientId": "the-client",
        "serverUrl": format!("{base}/mcp"), "tokenUrl": format!("{base}/token"),
    });
    let credentials = f.home.join("credentials.json");
    fs::write(&credentials, json!({"mcp_oauth": {"srv": spent}}).to_string()).unwrap();
    let endpoint_asked = asked.clone();
    let renewal = tokio::spawn(async move {
        let (mut stream, _) = endpoint.accept().await.unwrap();
        let form = read_request_body(&mut stream).await.unwrap();
        fs::write(endpoint_asked, b"").unwrap();
        // Longer than the run needs to its end, shorter than its end waits for a login.
        tokio::time::sleep(Duration::from_secs(2)).await;
        let token = json!({"access_token": "token-2", "refresh_token": "refresh-2", "expires_in": 3600}).to_string();
        let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close";
        let _ = stream.write_all(format!("{head}\r\nContent-Length: {}\r\n\r\n{token}", token.len()).as_bytes()).await;
        form
    });
    // The run waits until the endpoint is asked. Then it is over at once.
    let (address, _requests, server) = spawn_cancel_sse_server(vec![
        preamble_and_held_bash_sse("기다립니다", &started, &asked),
        plain_text_sse("msg_done", "끝"),
    ])
    .await;

    let output = Fixture::run_command(one_shot_with_full_access(&f, address), "").await;
    server.abort();

    success(&output);
    assert!(asked.exists(), "nothing was renewed\n{}", diagnostic(&output));
    let form = renewal.await.unwrap();
    assert!(form.contains("refresh_token=refresh-1"), "{form}");
    let held: Value = serde_json::from_str(&fs::read_to_string(&credentials).unwrap()).unwrap();
    assert_eq!(held["mcp_oauth"]["srv"]["refreshToken"], "refresh-2", "{held}\n{}", diagnostic(&output));
}

async fn wait_for_idle_model_reply(
    input: &mut tokio::process::ChildStdin,
    output_lines: &mut tokio::io::Lines<tokio::io::BufReader<tokio::process::ChildStdout>>,
    seen: &mut Vec<Value>,
) {
    const MAX_BUSY_PROBES: usize = 60;
    tokio::time::timeout(Duration::from_secs(10), async {
        input.write_all(b"/model\n").await.unwrap();
        input.flush().await.unwrap();
        let mut busy_probes = 0_usize;
        loop {
            let line = output_lines
                .next_line()
                .await
                .unwrap()
                .expect("persistent session must not exit before returning to idle");
            let event: Value = serde_json::from_str(&line)
                .unwrap_or_else(|error| panic!("non-JSON line {line:?}: {error}"));
            let text = event["text"].as_str().unwrap_or("");
            let busy = event["type"] == "system" && text.contains("턴이 끝난 뒤");
            let idle = event["type"] == "system" && text.contains("model ");
            seen.push(event);
            if busy {
                busy_probes += 1;
                assert!(
                    busy_probes <= MAX_BUSY_PROBES,
                    "session stayed busy after {busy_probes} /model probes (cancel signal lost): {seen:#?}"
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
                input.write_all(b"/model\n").await.unwrap();
                input.flush().await.unwrap();
            }
            if idle {
                break;
            }
        }
    })
    .await
    .expect("persistent session did not return to idle after cancel");
}

#[cfg(unix)]
async fn run_persistent_cancel_and_followup_round() {
    use tokio::io::AsyncBufReadExt;

    let f = Fixture::new();
    let output = f.cwd.join("answer.json");
    let started = f.root.path().join("bash-started");
    let release = f.root.path().join("bash-release");
    fs::write(&output, "prior").unwrap();

    let (address, requests, server) = spawn_cancel_sse_server(vec![
        preamble_and_held_bash_sse("작업 안내", &started, &release),
        plain_text_sse("msg_after_cancel", "새 답"),
    ])
    .await;

    let args = [
        "--json", "--stdin-lines", "--model", "claude-sonnet-4-6", "--permission-mode", "danger-full-access",
        "--last-message", output.to_str().unwrap(),
    ];
    let mut command = f.command(&args, None);
    command.env("ANTHROPIC_API_KEY", "test-dummy-key").env("ANTHROPIC_BASE_URL", format!("http://{address}"));
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output_lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let stderr_task = spawn_drain(child.stderr.take().unwrap());

    input.write_all(b"first prompt before cancel\n").await.unwrap();
    input.flush().await.unwrap();
    wait_for_marker(&started).await;
    send_sigint(&child);

    let mut seen = Vec::new();
    wait_for_idle_model_reply(&mut input, &mut output_lines, &mut seen).await;

    input.write_all(b"second prompt after cancel\n").await.unwrap();
    input.flush().await.unwrap();
    drop(input);

    while let Some(line) = tokio::time::timeout(Duration::from_secs(20), output_lines.next_line())
        .await
        .expect("second prompt timed out")
        .unwrap()
    {
        seen.push(serde_json::from_str(&line).unwrap());
    }
    let status = tokio::time::timeout(Duration::from_secs(20), child.wait())
        .await
        .expect("CLI did not exit after EOF")
        .unwrap();
    let _ = fs::write(&release, b"");
    server.abort();
    let _ = stderr_task.await;

    assert!(status.success(), "follow-up prompt should succeed: {seen:#?}");
    assert_eq!(fs::read_to_string(&output).unwrap(), "새 답");
    assert!(
        seen.iter().any(|event| event["type"] == "assistant" && event["text"] == "새 답"),
        "expected clean follow-up assistant answer: {seen:#?}"
    );
    assert!(
        seen.iter().any(|event| event["type"] == "result" && event["status"] == "succeeded"),
        "expected succeeded result after recovery: {seen:#?}"
    );
    let bodies = requests.lock().await;
    assert_eq!(
        bodies.len(),
        2,
        "only initial + follow-up requests may be sent after cancel, got {}",
        bodies.len()
    );
    let first_req: Value = serde_json::from_str(&bodies[0]).unwrap();
    let second_req: Value = serde_json::from_str(&bodies[1]).unwrap();
    assert!(scripted::validate_tool_call_pairs(&first_req).unwrap().is_empty());
    assert!(bodies[0].contains("first prompt before cancel"));
    validate_interrupted_tool_wire(&second_req, &["toolu_cancel_bash"])
        .unwrap_or_else(|error| panic!("follow-up wire check failed ({error}): {second_req}"));
    assert!(bodies[1].contains("second prompt after cancel"));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persistent_json_session_survives_cancel_and_answers_next_prompt() {
    run_persistent_cancel_and_followup_round().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigint_immediately_followed_by_model_never_loses_cancel_across_rounds() {
    for _ in 0..4 {
        run_persistent_cancel_and_followup_round().await;
    }
}

#[test]
fn interrupted_tool_wire_validation_rejects_missing_mismatched_reordered_duplicate_and_non_interrupted() {
    let tool_use = |id: &str| json!({"type": "tool_use", "id": id, "name": "bash", "input": {}});
    let interrupted = |id: &str| {
        json!({
            "type": "tool_result",
            "tool_use_id": id,
            "is_error": true,
            "content": [{"type": "text", "text": "[Interrupted: cancelled]"}]
        })
    };

    let valid_single = json!({
        "messages": [
            {"role": "user", "content": [{"type": "text", "text": "first"}]},
            {"role": "assistant", "content": [{"type": "text", "text": "preamble"}, tool_use("toolu_a")]},
            {"role": "user", "content": [interrupted("toolu_a")]},
            {"role": "user", "content": [{"type": "text", "text": "second"}]}
        ]
    });
    assert!(validate_interrupted_tool_wire(&valid_single, &["toolu_a"]).is_ok());

    let valid_two = json!({
        "messages": [
            {"role": "assistant", "content": [tool_use("toolu_a"), tool_use("toolu_b")]},
            {"role": "user", "content": [interrupted("toolu_a"), interrupted("toolu_b")]}
        ]
    });
    assert!(validate_interrupted_tool_wire(&valid_two, &["toolu_a", "toolu_b"]).is_ok());

    let missing_result = json!({
        "messages": [
            {"role": "assistant", "content": [tool_use("toolu_a")]},
            {"role": "user", "content": [{"type": "text", "text": "second"}]}
        ]
    });
    assert!(validate_interrupted_tool_wire(&missing_result, &["toolu_a"]).is_err());

    let wrong_id = json!({
        "messages": [
            {"role": "assistant", "content": [tool_use("toolu_a")]},
            {"role": "user", "content": [interrupted("toolu_wrong")]}
        ]
    });
    assert!(validate_interrupted_tool_wire(&wrong_id, &["toolu_a"]).is_err());

    let swapped_order = json!({
        "messages": [
            {"role": "assistant", "content": [tool_use("toolu_a"), tool_use("toolu_b")]},
            {"role": "user", "content": [interrupted("toolu_b"), interrupted("toolu_a")]}
        ]
    });
    assert!(validate_interrupted_tool_wire(&swapped_order, &["toolu_a", "toolu_b"]).is_err());

    let duplicate_result = json!({
        "messages": [
            {"role": "assistant", "content": [tool_use("toolu_a")]},
            {"role": "user", "content": [interrupted("toolu_a"), interrupted("toolu_a")]}
        ]
    });
    assert!(validate_interrupted_tool_wire(&duplicate_result, &["toolu_a"]).is_err());

    let duplicate_use = json!({
        "messages": [
            {"role": "assistant", "content": [tool_use("toolu_a"), tool_use("toolu_a")]},
            {"role": "user", "content": [interrupted("toolu_a"), interrupted("toolu_a")]}
        ]
    });
    assert!(validate_interrupted_tool_wire(&duplicate_use, &["toolu_a"]).is_err());

    let stray_result = json!({
        "messages": [
            {"role": "user", "content": [interrupted("toolu_stray")]}
        ]
    });
    assert!(validate_interrupted_tool_wire(&stray_result, &["toolu_stray"]).is_err());

    let non_interrupted = json!({
        "messages": [
            {"role": "assistant", "content": [tool_use("toolu_a")]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_a", "is_error": false, "content": "held done"}
            ]}
        ]
    });
    assert!(validate_interrupted_tool_wire(&non_interrupted, &["toolu_a"]).is_err());

    let valid_command_only = json!({"messages": [
        {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_a", "name": "bash", "input": {"command": "printf 'held done'"}}]},
        {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_a", "is_error": true, "content": "[Interrupted: cancelled]"}]}
    ]});
    assert!(validate_interrupted_tool_wire(&valid_command_only, &["toolu_a"]).is_ok());

    let leaked_string = json!({"messages": [
        {"role": "assistant", "content": [tool_use("toolu_a")]},
        {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_a", "is_error": true, "content": "[Interrupted: cancelled]\nheld done"}]}
    ]});
    assert!(validate_interrupted_tool_wire(&leaked_string, &["toolu_a"]).is_err());

    let leaked_array = json!({"messages": [
        {"role": "assistant", "content": [tool_use("toolu_a")]},
        {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_a", "is_error": true, "content": [{"type": "text", "text": "[Interrupted: cancelled]"}, {"type": "text", "text": "held done"}]}]}
    ]});
    assert!(validate_interrupted_tool_wire(&leaked_array, &["toolu_a"]).is_err());
}

#[test]
fn interrupted_tool_wire_validation_rejects_split_leaked_output() {
    let cases = [
        (
            "split_held_space_then_done",
            json!({"messages": [
                {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_a", "name": "bash", "input": {}}]},
                {"role": "user", "content": [{
                    "type": "tool_result",
                    "tool_use_id": "toolu_a",
                    "is_error": true,
                    "content": [
                        {"type": "text", "text": "[Interrupted: cancelled]\n"},
                        {"type": "text", "text": "held "},
                        {"type": "text", "text": "done"}
                    ]
                }]}
            ]}),
        ),
        (
            "split_held_then_space_done_with_command",
            json!({"messages": [
                {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_a", "name": "bash", "input": {"command": "printf 'held done'"}}]},
                {"role": "user", "content": [{
                    "type": "tool_result",
                    "tool_use_id": "toolu_a",
                    "is_error": true,
                    "content": [
                        {"type": "text", "text": "[Interrupted: cancelled] held"},
                        {"type": "text", "text": " done"}
                    ]
                }]}
            ]}),
        ),
    ];
    for (label, body) in cases {
        assert!(
            validate_interrupted_tool_wire(&body, &["toolu_a"]).is_err(),
            "{label} must be rejected: {body}"
        );
    }
}

#[test]
fn interrupted_tool_wire_validation_accepts_split_interrupted_and_command_input() {
    let tool_use = || {
        json!({
            "type": "tool_use",
            "id": "toolu_a",
            "name": "bash",
            "input": {"command": "printf 'held done'"}
        })
    };
    let cases = [
        (
            "split_interrupted_word",
            json!({"messages": [
                {"role": "assistant", "content": [tool_use()]},
                {"role": "user", "content": [{
                    "type": "tool_result",
                    "tool_use_id": "toolu_a",
                    "is_error": true,
                    "content": [
                        {"type": "text", "text": "[Inter"},
                        {"type": "text", "text": "rupted: cancelled]"}
                    ]
                }]}
            ]}),
        ),
        (
            "string_interrupted_with_held_done_command",
            json!({"messages": [
                {"role": "assistant", "content": [tool_use()]},
                {"role": "user", "content": [{
                    "type": "tool_result",
                    "tool_use_id": "toolu_a",
                    "is_error": true,
                    "content": "[Interrupted: cancelled]"
                }]}
            ]}),
        ),
    ];
    for (label, body) in cases {
        assert!(
            validate_interrupted_tool_wire(&body, &["toolu_a"]).is_ok(),
            "{label} must be accepted: {body}"
        );
    }
}

#[test]
fn interrupted_tool_wire_validation_rejects_empty_malformed_and_non_text_result_blocks() {
    let tool_use = || json!({"type": "tool_use", "id": "toolu_a", "name": "bash", "input": {}});
    let wrap = |block: Value| {
        json!({"messages": [
            {"role": "assistant", "content": [tool_use()]},
            {"role": "user", "content": [block]}
        ]})
    };
    let make_result = |content: Value| {
        wrap(json!({
            "type": "tool_result",
            "tool_use_id": "toolu_a",
            "is_error": true,
            "content": content
        }))
    };
    for (label, body) in [
        (
            "missing_content",
            wrap(json!({"type": "tool_result", "tool_use_id": "toolu_a", "is_error": true})),
        ),
        ("empty_string_content", make_result(json!(""))),
        ("whitespace_string_content", make_result(json!("   "))),
        ("empty_array_content", make_result(json!([]))),
        ("empty_text_block_only", make_result(json!([{"type": "text", "text": ""}]))),
        (
            "object_content",
            make_result(json!({"type": "text", "text": "[Interrupted: cancelled]"})),
        ),
        (
            "non_text_block_alongside_text",
            make_result(json!([
                {"type": "text", "text": "[Interrupted: cancelled]"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AA=="}}
            ])),
        ),
        (
            "non_text_block_with_text_field",
            make_result(json!([{"type": "image", "text": "[Interrupted: cancelled]"}])),
        ),
        (
            "missing_block_type",
            make_result(json!([{"text": "[Interrupted: cancelled]"}])),
        ),
        (
            "text_block_missing_text",
            make_result(json!([{"type": "text", "text": "[Interrupted: cancelled]"}, {"type": "text"}])),
        ),
        (
            "text_block_non_string_text",
            make_result(json!([{"type": "text", "text": "[Interrupted: cancelled]"}, {"type": "text", "text": 42}])),
        ),
        (
            "non_object_content_item",
            make_result(json!([{"type": "text", "text": "[Interrupted: cancelled]"}, "extra"])),
        ),
    ] {
        assert!(
            validate_interrupted_tool_wire(&body, &["toolu_a"]).is_err(),
            "{label} must be rejected: {body}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_sse_server_rejects_unpaired_tool_use_with_http_400() {
    use tokio::io::AsyncReadExt;

    let (address, _requests, server) =
        spawn_cancel_sse_server(vec![plain_text_sse("msg_ok", "ok")]).await;
    let payload = json!({
        "messages": [
            {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_missing", "name": "bash", "input": {}}]},
            {"role": "user", "content": [{"type": "text", "text": "missing tool_result"}]}
        ]
    })
    .to_string();
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let request = format!(
        "POST /v1/messages HTTP/1.1\r\nHost: {address}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    server.abort();
    assert!(
        response.starts_with("HTTP/1.1 400 Bad Request"),
        "server must reject unpaired tool_use with 400, got: {response}"
    );
}

async fn run_sse_once(fixture: &Fixture, args: &[&str], responses: Vec<String>) -> Output {
    let (address, _, server) = spawn_cancel_sse_server(responses).await;
    let mut cmd = fixture.command(args, None);
    cmd.env("ANTHROPIC_API_KEY", "test-dummy-key")
        .env("ANTHROPIC_BASE_URL", format!("http://{address}"));
    let result = Fixture::run_command(cmd, "").await;
    server.abort();
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_text_blocks_write_exact_validated_json_to_last_message_and_protect_existing_file() {
    let f = Fixture::new();
    let schema = f.cwd.join("schema.json");
    let output = f.cwd.join("answer.json");
    fs::write(
        &schema,
        json!({
            "type": "object",
            "properties": {"count": {"type": "integer", "minimum": 1}},
            "required": ["count"],
            "additionalProperties": false
        })
        .to_string(),
    )
    .unwrap();
    fs::write(f.cwd.join("fixture.txt"), "fixture body").unwrap();

    // 1. Split text blocks in --json mode with --output-schema + --last-message.
    fs::write(&output, "prior").unwrap();
    let json_args = [
        "--json", "--model", "claude-sonnet-4-6", "--permission-mode", "read-only",
        "--output-schema", schema.to_str().unwrap(), "--last-message", output.to_str().unwrap(),
        "return split json",
    ];
    let result = run_sse_once(
        &f,
        &json_args,
        vec![split_text_blocks_sse("msg_split_json", &[r#"{"count":"#, "2}"])],
    )
    .await;
    success(&result);
    assert_eq!(fs::read(&output).unwrap(), br#"{"count":2}"#);
    let parsed = events(&result);
    assert!(parsed.iter().any(|event| {
        event["type"] == "result" && event["status"] == "succeeded" && event["output_validated"] == true
    }));
    let deltas: String = parsed
        .iter()
        .filter(|event| event["type"] == "assistant_delta")
        .filter_map(|event| event["text"].as_str())
        .collect();
    assert_eq!(deltas, r#"{"count":2}"#);

    // 2. Tool preamble + read_file + split final text blocks: preamble must not leak.
    fs::write(&output, "prior-tool").unwrap();
    let tool_args = [
        "--json", "--model", "claude-sonnet-4-6", "--permission-mode", "workspace-write",
        "--output-schema", schema.to_str().unwrap(), "--last-message", output.to_str().unwrap(),
        "read fixture then return json",
    ];
    let result = run_sse_once(
        &f,
        &tool_args,
        vec![
            preamble_and_read_file_sse("Reading fixture first.", "fixture.txt"),
            split_text_blocks_sse("msg_after_tool", &[r#"{"count":"#, "2}"]),
        ],
    )
    .await;
    success(&result);
    assert_eq!(fs::read(&output).unwrap(), br#"{"count":2}"#);

    // 3. Plain mode with split text blocks + --output-schema + --last-message.
    fs::write(&output, "prior-plain").unwrap();
    let plain_args = [
        "--plain", "--model", "claude-sonnet-4-6", "--permission-mode", "read-only",
        "--output-schema", schema.to_str().unwrap(), "--last-message", output.to_str().unwrap(),
        "return split plain json",
    ];
    let result = run_sse_once(
        &f,
        &plain_args,
        vec![split_text_blocks_sse("msg_split_plain", &[r#"{"count":"#, "2}"])],
    )
    .await;
    success(&result);
    assert_eq!(fs::read(&output).unwrap(), br#"{"count":2}"#);

    // 4. Invalid split JSON fails and protects the existing --last-message file.
    fs::write(&output, "existing-keep").unwrap();
    let result = run_sse_once(
        &f,
        &json_args,
        vec![split_text_blocks_sse("msg_split_bad", &[r#"{"count":"#, r#""wrong"}"#])],
    )
    .await;
    failed(&result, "does not match output schema");
    assert_eq!(fs::read_to_string(&output).unwrap(), "existing-keep");
    let parsed = events(&result);
    assert!(parsed.iter().any(|event| {
        event["type"] == "result" && event["status"] == "failed" && event["output_validated"] == false
    }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persistent_multi_turn_split_text_blocks_do_not_merge_prior_turn_into_last_message() {
    use tokio::io::AsyncBufReadExt;

    let f = Fixture::new();
    let output = f.cwd.join("answer.json");
    fs::write(&output, "prior-multi").unwrap();
    let (address, _, server) = spawn_cancel_sse_server(vec![
        plain_text_sse("msg_turn_1", r#"{"count":1}"#),
        split_text_blocks_sse("msg_turn_2", &[r#"{"count":"#, "2}"]),
    ])
    .await;
    let multi_args = [
        "--json", "--stdin-lines", "--model", "claude-sonnet-4-6", "--permission-mode", "read-only",
        "--last-message", output.to_str().unwrap(),
    ];
    let mut cmd = f.command(&multi_args, None);
    cmd.env("ANTHROPIC_API_KEY", "test-dummy-key")
        .env("ANTHROPIC_BASE_URL", format!("http://{address}"));
    let mut child = cmd.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output_lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
    input.write_all(b"first turn\n").await.unwrap();
    input.flush().await.unwrap();
    let mut seen = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let line = output_lines.next_line().await.unwrap().expect("turn 1 closed early");
            let event: Value = serde_json::from_str(&line).unwrap();
            let done = event["type"] == "assistant" && event["text"] == r#"{"count":1}"#;
            seen.push(event);
            if done {
                break;
            }
        }
    })
    .await
    .expect("turn 1 did not finish");
    wait_for_idle_model_reply(&mut input, &mut output_lines, &mut seen).await;
    input.write_all(b"second turn\n").await.unwrap();
    input.flush().await.unwrap();
    drop(input);
    while let Some(line) = tokio::time::timeout(Duration::from_secs(20), output_lines.next_line())
        .await
        .expect("turn 2 timed out")
        .unwrap()
    {
        seen.push(serde_json::from_str(&line).unwrap());
    }
    let status = tokio::time::timeout(Duration::from_secs(20), child.wait())
        .await
        .expect("multi-turn exit")
        .unwrap();
    server.abort();
    assert!(status.success(), "multi-turn session failed: {seen:#?}");
    assert_eq!(fs::read(&output).unwrap(), br#"{"count":2}"#);
}

/// `zo -p … > answer.txt`: no colour and no paste-mode switch in the file, and
/// the answer stands under zo's own name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plain_output_that_is_not_a_terminal_holds_no_escape() {
    let f = Fixture::new();
    let service = ScriptedAnthropicService::text("fixture answer").await.unwrap();
    let mut args = OPTIONS.to_vec();
    args.push("plain question");
    let mut command = f.command(&args, Some(&service));
    command.env_remove("NO_COLOR");
    let result = Fixture::run_command(command, "").await;
    success(&result);
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(!stdout.contains('\u{1b}'), "{stdout:?}");
    assert!(stdout.contains("\nzo\nfixture answer\n"), "{stdout:?}");
}

#[cfg(unix)]
fn open_raw_pty() -> (std::fs::File, std::fs::File) {
    use nix::sys::termios::{cfmakeraw, tcgetattr, tcsetattr, SetArg};

    let pair = pty_open::open_pty(None).expect("open pty");
    let mut raw = tcgetattr(&pair.slave).expect("tcgetattr");
    cfmakeraw(&mut raw);
    tcsetattr(&pair.slave, SetArg::TCSANOW, &raw).expect("tcsetattr");
    (std::fs::File::from(pair.master), std::fs::File::from(pair.slave))
}

#[cfg(unix)]
fn spawn_pty_drain(mut master: std::fs::File) -> tokio::task::JoinHandle<Vec<u8>> {
    tokio::task::spawn_blocking(move || {
        use std::io::Read as _;
        let mut out = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            match master.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => out.extend_from_slice(&chunk[..read]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        out
    })
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tty_json_one_shot_cancel_emits_only_json_lines_when_stderr_redirects_to_log() {
    let f = Fixture::new();
    let schema = f.cwd.join("schema.json");
    let output = f.cwd.join("answer.json");
    let started = f.root.path().join("bash-started");
    let release = f.root.path().join("bash-release");
    fs::write(
        &schema,
        json!({"type": "object", "properties": {"count": {"type": "integer"}}, "required": ["count"]})
            .to_string(),
    )
    .unwrap();
    fs::write(&output, "prior").unwrap();

    let (address, requests, server) = spawn_cancel_sse_server(vec![
        preamble_and_held_bash_sse("작업 안내", &started, &release),
        plain_text_sse("msg_unreachable", r#"{"count":2}"#),
    ])
    .await;

    let (master, slave) = open_raw_pty();
    let args = [
        "--json", "--model", "claude-sonnet-4-6", "--permission-mode", "danger-full-access",
        "--output-schema", schema.to_str().unwrap(), "--last-message", output.to_str().unwrap(),
        "run bash then return json",
    ];
    let mut command = f.command(&args, None);
    command
        .env("ANTHROPIC_API_KEY", "test-dummy-key")
        .env("ANTHROPIC_BASE_URL", format!("http://{address}"))
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave.try_clone().unwrap()))
        .stderr(Stdio::from(slave));
    let mut child = command.spawn().unwrap();
    drop(command);
    let pty_task = spawn_pty_drain(master);

    wait_for_marker(&started).await;
    send_sigint(&child);

    let status = tokio::time::timeout(Duration::from_secs(30), child.wait())
        .await
        .expect("CLI did not exit after SIGINT")
        .unwrap();
    let _ = fs::write(&release, b"");
    server.abort();
    let stdout_bytes = tokio::time::timeout(Duration::from_secs(10), pty_task)
        .await
        .expect("PTY reader did not close")
        .unwrap();
    let stdout_text = String::from_utf8_lossy(&stdout_bytes).into_owned();

    assert!(!status.success(), "cancelled TTY --json must fail:\n{stdout_text}");
    assert_eq!(fs::read_to_string(&output).unwrap(), "prior");
    assert!(
        !stdout_text.contains("zo stopped"),
        "TTY --json must not append prose error to stdout:\n{stdout_text}"
    );
    assert!(
        !stdout_text.contains("\u{1b}[?2004h") && !stdout_text.contains("\u{1b}[?2004l"),
        "TTY --json must not emit paste mode escapes:\n{stdout_text}"
    );
    let mut parsed = Vec::new();
    for line in stdout_text.lines().filter(|line| !line.trim().is_empty()) {
        let value: Value = serde_json::from_str(line)
            .unwrap_or_else(|error| panic!("every TTY --json stdout line must be JSON; got {line:?}: {error}"));
        parsed.push(value);
    }
    assert!(
        parsed.iter().any(|event| {
            event["type"] == "result" && event["status"] == "failed" && event["output_validated"] == false
        }),
        "expected failed result event: {parsed:#?}"
    );
    assert!(
        f.home.join("logs").join("zo-ide.log").exists(),
        "expected stderr redirect log to be created on TTY run"
    );
    assert_eq!(requests.lock().await.len(), 1);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tty_plain_one_shot_cancel_restores_paste_mode_on_error() {
    let f = Fixture::new();
    let output = f.cwd.join("answer.txt");
    let started = f.root.path().join("bash-started");
    let release = f.root.path().join("bash-release");
    fs::write(&output, "prior").unwrap();

    let (address, requests, server) = spawn_cancel_sse_server(vec![
        preamble_and_held_bash_sse("작업 안내", &started, &release),
        plain_text_sse("msg_unreachable", "done"),
    ])
    .await;

    let (master, slave) = open_raw_pty();
    let args = [
        "--plain", "--model", "claude-sonnet-4-6", "--permission-mode", "danger-full-access",
        "--last-message", output.to_str().unwrap(), "run bash",
    ];
    let mut command = f.command(&args, None);
    command
        .env("ANTHROPIC_API_KEY", "test-dummy-key")
        .env("ANTHROPIC_BASE_URL", format!("http://{address}"))
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave.try_clone().unwrap()))
        .stderr(Stdio::from(slave));
    let mut child = command.spawn().unwrap();
    drop(command);
    let pty_task = spawn_pty_drain(master);

    wait_for_marker(&started).await;
    send_sigint(&child);

    let status = tokio::time::timeout(Duration::from_secs(30), child.wait())
        .await
        .expect("CLI did not exit after SIGINT")
        .unwrap();
    let _ = fs::write(&release, b"");
    server.abort();
    let stdout_bytes = tokio::time::timeout(Duration::from_secs(10), pty_task)
        .await
        .expect("PTY reader did not close")
        .unwrap();
    let stdout_text = String::from_utf8_lossy(&stdout_bytes).into_owned();

    assert!(!status.success(), "cancelled TTY --plain must fail:\n{stdout_text}");
    assert_eq!(fs::read_to_string(&output).unwrap(), "prior");
    let on = stdout_text
        .find("\u{1b}[?2004h")
        .expect("TTY --plain enables bracketed paste");
    let off = stdout_text
        .rfind("\u{1b}[?2004l")
        .expect("TTY --plain must restore bracketed paste on cancel error");
    assert!(off > on, "PASTE_MODE_OFF must follow PASTE_MODE_ON: {stdout_text:?}");
    assert!(
        stdout_text.contains("zo stopped in ") && stdout_text.contains(": turn cancelled by user"),
        "the run had begun: {stdout_text:?}"
    );
    assert_eq!(requests.lock().await.len(), 1);
}

#[cfg(unix)]
struct PtyCapture {
    output: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    updates: tokio::sync::watch::Receiver<usize>,
    task: tokio::task::JoinHandle<()>,
}

#[cfg(unix)]
impl PtyCapture {
    fn spawn(mut master: std::fs::File) -> Self {
        let output = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let reader_output = std::sync::Arc::clone(&output);
        let (tx, updates) = tokio::sync::watch::channel(0_usize);
        let task = tokio::task::spawn_blocking(move || {
            use std::io::Read as _;
            let mut chunk = [0_u8; 4096];
            loop {
                match master.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => {
                        reader_output
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .extend_from_slice(&chunk[..read]);
                        tx.send_modify(|count| *count += 1);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        });
        Self { output, updates, task }
    }

    async fn wait_for_after(&mut self, needle: &str, after: usize, timeout: Duration) -> usize {
        let needle_bytes = needle.as_bytes();
        tokio::time::timeout(timeout, async {
            loop {
                drop(self.updates.borrow_and_update());
                let found = {
                    let bytes = self
                        .output
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    bytes
                        .get(after..)
                        .and_then(|tail| {
                            tail.windows(needle_bytes.len())
                                .position(|window| window == needle_bytes)
                        })
                        .map(|pos| after + pos + needle_bytes.len())
                };
                if let Some(end) = found {
                    return end;
                }
                if self.updates.changed().await.is_err() {
                    let captured = String::from_utf8_lossy(
                        &self
                            .output
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner),
                    )
                    .into_owned();
                    panic!("PTY closed before {needle:?} appeared after offset {after}:\n{captured}");
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            let captured = String::from_utf8_lossy(
                &self
                    .output
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            )
            .into_owned();
            panic!("timed out waiting for PTY output {needle:?} after offset {after}:\n{captured}")
        })
    }

    async fn finish(self, timeout: Duration) -> String {
        tokio::time::timeout(timeout, self.task)
            .await
            .expect("PTY reader did not close")
            .unwrap();
        let bytes = self
            .output
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_ctrl_c_after_answer_runs_next_prompt_once_and_saves_new_answer() {
    use std::io::Write as _;

    const NOTICE: &str = "Ctrl-C 한 번 더 누르면 종료합니다 (또는 /exit)";
    const DEADLINE: Duration = Duration::from_secs(20);

    let f = Fixture::new();
    let output = f.cwd.join("answer.txt");
    fs::write(&output, "prior").unwrap();

    let (address, requests, server) = spawn_cancel_sse_server(vec![
        plain_text_sse("msg_first_idle", "첫 답"),
        plain_text_sse("msg_second_idle", "새 답"),
    ])
    .await;

    let (mut master, slave) = open_raw_pty();
    let reader = master.try_clone().unwrap();
    let args = [
        "--plain",
        "--model",
        "claude-sonnet-4-6",
        "--permission-mode",
        "read-only",
        "--last-message",
        output.to_str().unwrap(),
    ];
    let mut command = f.command(&args, None);
    command
        .env("ANTHROPIC_API_KEY", "test-dummy-key")
        .env("ANTHROPIC_BASE_URL", format!("http://{address}"))
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave.try_clone().unwrap()))
        .stderr(Stdio::from(slave));
    let mut child = command.spawn().unwrap();
    drop(command);
    let mut pty = PtyCapture::spawn(reader);

    let initial_idle = pty.wait_for_after("❯ ", 0, DEADLINE).await;
    master.write_all(b"first prompt\n").unwrap();
    master.flush().unwrap();
    let after_first = pty.wait_for_after("첫 답", initial_idle, DEADLINE).await;
    let first_idle = pty.wait_for_after("❯ ", after_first, DEADLINE).await;

    send_sigint(&child);
    let after_notice = pty.wait_for_after(NOTICE, first_idle, DEADLINE).await;
    let notice_idle = pty.wait_for_after("❯ ", after_notice, DEADLINE).await;

    master.write_all(b"second prompt\n").unwrap();
    master.flush().unwrap();
    let after_second = pty.wait_for_after("새 답", notice_idle, DEADLINE).await;
    let _final_idle = pty.wait_for_after("❯ ", after_second, DEADLINE).await;

    master.write_all(b"/exit\n").unwrap();
    master.flush().unwrap();

    let status = tokio::time::timeout(DEADLINE, child.wait())
        .await
        .expect("CLI did not exit after /exit")
        .unwrap();
    drop(master);
    server.abort();
    let stdout_text = pty.finish(Duration::from_secs(10)).await;

    assert!(status.success(), "session after idle Ctrl-C must exit cleanly:\n{stdout_text}");
    assert_eq!(
        stdout_text.matches(NOTICE).count(),
        1,
        "idle Ctrl-C notice must appear once:\n{stdout_text}"
    );
    assert_eq!(fs::read_to_string(&output).unwrap(), "새 답");
    let bodies = requests.lock().await;
    assert_eq!(
        bodies.len(),
        2,
        "expected one initial request and one follow-up request, got {}",
        bodies.len()
    );
    assert!(bodies[0].contains("first prompt"));
    assert!(bodies[1].contains("second prompt"));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn double_idle_ctrl_c_exits_plain_pty_session() {
    const NOTICE: &str = "Ctrl-C 한 번 더 누르면 종료합니다 (또는 /exit)";
    const DEADLINE: Duration = Duration::from_secs(20);

    let f = Fixture::new();
    let (address, requests, server) =
        spawn_cancel_sse_server(vec![plain_text_sse("msg_unused", "unused")]).await;

    let (master, slave) = open_raw_pty();
    let reader = master.try_clone().unwrap();
    let args = [
        "--plain",
        "--model",
        "claude-sonnet-4-6",
        "--permission-mode",
        "read-only",
    ];
    let mut command = f.command(&args, None);
    command
        .env("ANTHROPIC_API_KEY", "test-dummy-key")
        .env("ANTHROPIC_BASE_URL", format!("http://{address}"))
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave.try_clone().unwrap()))
        .stderr(Stdio::from(slave));
    let mut child = command.spawn().unwrap();
    drop(command);
    let mut pty = PtyCapture::spawn(reader);

    let initial_idle = pty.wait_for_after("❯ ", 0, DEADLINE).await;
    send_sigint(&child);
    let after_notice = pty.wait_for_after(NOTICE, initial_idle, DEADLINE).await;
    let _notice_idle = pty.wait_for_after("❯ ", after_notice, DEADLINE).await;

    send_sigint(&child);
    let status = tokio::time::timeout(DEADLINE, child.wait())
        .await
        .expect("CLI did not exit after second idle SIGINT")
        .unwrap();
    drop(master);
    server.abort();
    let stdout_text = pty.finish(Duration::from_secs(10)).await;

    assert!(status.success(), "double idle Ctrl-C must exit cleanly:\n{stdout_text}");
    assert_eq!(
        stdout_text.matches(NOTICE).count(),
        1,
        "double idle Ctrl-C must show the first notice once before exiting:\n{stdout_text}"
    );
    assert!(
        requests.lock().await.is_empty(),
        "double idle Ctrl-C must not send any model request"
    );
}
