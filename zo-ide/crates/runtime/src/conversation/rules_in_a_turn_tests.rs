//! The person's permission rules and hooks on the two roads a turn takes,
//! headless and streamed: a call one of them refuses never reaches its tool, and
//! the model is told which rule and which file. The session under test holds
//! full access, so nothing else can refuse.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use core_types::tool_names::{APPLY_PATCH, CAPABILITY_INVOKE};
use serde_json::json;

use super::tests::HermeticTodoStore;
use super::{
    ApiClient, ApiRequest, AssistantEvent, ConversationRuntime, RuntimeError, StaticToolExecutor, ToolError, ToolExecutor,
};
use crate::hook_test_shell::shell_snippet;
use crate::message_stream::{RenderBlock, SystemLevel};
use crate::permission::{PermissionDecision, PermissionError, PermissionRequest};
use crate::session::{ContentBlock, Session};
use crate::{PermissionMode, PermissionPolicy, RuntimeFeatureConfig, RuntimeHookConfig, RuntimePermissionRuleConfig};

/// A model that makes its calls, all in one message, and is done.
struct Calls(Vec<AssistantEvent>);

impl ApiClient for Calls {
    fn stream(&mut self, _request: ApiRequest) -> Result<Vec<AssistantEvent>, RuntimeError> {
        let mut message = std::mem::take(&mut self.0);
        if message.is_empty() {
            message.push(AssistantEvent::TextDelta("done".to_string()));
        }
        message.push(AssistantEvent::MessageStop);
        Ok(message)
    }
}

/// Someone who says yes to whatever they are asked, so a refusal is never
/// theirs.
struct Yes;

impl crate::permission::PermissionPrompter for Yes {
    fn decide<'a>(
        &'a self,
        _request: PermissionRequest,
    ) -> Pin<Box<dyn Future<Output = Result<PermissionDecision, PermissionError>> + Send + 'a>> {
        Box::pin(async { Ok(PermissionDecision::Allow) })
    }
}

/// One turn of `runtime`, headless or streamed, and what reached the screen:
/// nothing, headless.
pub(super) fn turn<C: ApiClient, T: ToolExecutor>(
    runtime: &mut ConversationRuntime<C, T>,
    streamed: bool,
) -> Vec<RenderBlock> {
    if !streamed {
        runtime.run_turn("do the work").expect("the headless turn ends");
        return Vec::new();
    }
    let screen = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    screen.block_on(async {
        let (render_tx, mut render_rx) = tokio::sync::mpsc::channel(256);
        runtime
            .run_turn_streaming("do the work", render_tx, Arc::new(Yes))
            .await
            .expect("the streamed turn ends");
        std::iter::from_fn(|| render_rx.try_recv().ok()).collect()
    })
}

/// What the model was told of each call, in the order it made them.
fn results<C: ApiClient, T: ToolExecutor>(runtime: &ConversationRuntime<C, T>) -> Vec<String> {
    let blocks = runtime.session().messages.iter().flat_map(|message| &message.blocks);
    blocks
        .filter_map(|block| match block {
            ContentBlock::ToolResult { output, .. } => Some(output.clone()),
            _ => None,
        })
        .collect()
}

/// The folder the tools of these turns work in, apart from the one hooks run
/// in, as a helper's worktree is.
const WORKTREE: &str = "worktree";

/// Tools that work in [`WORKTREE`].
struct InWorktree(StaticToolExecutor);

impl ToolExecutor for InWorktree {
    fn workspace_root(&self) -> Option<&Path> {
        Some(Path::new(WORKTREE))
    }

    fn execute(&mut self, tool_name: &str, input: &str) -> Result<String, ToolError> {
        self.0.execute(tool_name, input)
    }
}

/// What became of a call: how often the patch tool ran, what the model was
/// told, and what the person was warned of, which only the streamed road can.
struct Became {
    runs: usize,
    told: String,
    warned: Vec<String>,
}

/// The one call `tool(arguments)` in a turn under `rules`, headless and then
/// streamed. Only the patch tool is there to run.
fn called(rules: &RuntimePermissionRuleConfig, tool: &str, arguments: &str) -> [Became; 2] {
    called_with_hooks(rules, &RuntimeHookConfig::default(), tool, arguments)
}

/// [`called`] with the person's hooks as well.
fn called_with_hooks(
    rules: &RuntimePermissionRuleConfig,
    hooks: &RuntimeHookConfig,
    tool: &str,
    arguments: &str,
) -> [Became; 2] {
    let _todo = HermeticTodoStore::pin();
    [false, true].map(|streamed| {
        let runs = Arc::new(AtomicUsize::new(0));
        let ran = Arc::clone(&runs);
        let call = AssistantEvent::ToolUse {
            id: "call-1".to_string(),
            name: tool.to_string(),
            input: arguments.to_string(),
        };
        let mut runtime = ConversationRuntime::new_with_features(
            Session::new(),
            Calls(vec![call]),
            InWorktree(StaticToolExecutor::new().register(APPLY_PATCH, move |_| {
                ran.fetch_add(1, Ordering::SeqCst);
                Ok("patched".to_string())
            })),
            PermissionPolicy::new(PermissionMode::DangerFullAccess).with_permission_rules(rules),
            vec!["system".to_string()],
            &RuntimeFeatureConfig::default().with_hooks(hooks.clone()),
        );
        let warned = turn(&mut runtime, streamed)
            .into_iter()
            .filter_map(|block| match block {
                RenderBlock::System { level: SystemLevel::Warn, text, .. } => Some(text),
                _ => None,
            })
            .collect();
        let told = results(&runtime).pop().expect("the call has a result");
        Became { runs: runs.load(Ordering::SeqCst), told, warned }
    })
}

/// `operations` in the envelope a model writes them in.
fn patch(operations: &str) -> String {
    json!({ "input": format!("*** Begin Patch\n{operations}\n*** End Patch") }).to_string()
}

fn deny(rule: &str) -> RuntimePermissionRuleConfig {
    RuntimePermissionRuleConfig::new(Vec::new(), vec![rule.to_string()], Vec::new())
}

/// A patch names its files inside its text, where no rule about files looked:
/// `Edit(*.env)` refused an edit of `.env` and let a patch of it through. It is
/// refused for any file it changes, and whole — the tool never starts, so the
/// files no rule names are left as they were too.
#[test]
fn a_patch_that_changes_a_file_a_rule_refuses_never_runs() {
    let edits_env = "*** Update File: .env\n-TOKEN=1\n+TOKEN=2";
    let edits_env_second = format!("*** Add File: notes.md\n+x\n{edits_env}");
    for (what, rule, file, operations) in [
        ("edits it", "Edit(*.env)", ".env", edits_env),
        ("adds it", "Edit(*.env)", "prod.env", "*** Add File: prod.env\n+TOKEN=1"),
        ("deletes it", "Edit(*.env)", "prod.env", "*** Delete File: prod.env"),
        ("writes it", "Write(keys/**)", "keys/a", "*** Add File: keys/a\n+x"),
        ("moves a file onto it", "Write(keys/**)", "keys/a", "*** Update File: a\n*** Move to: keys/a\n-x\n+y"),
        ("moves it away", "Edit(keys/**)", "keys/a", "*** Update File: keys/a\n*** Move to: a\n-x\n+y"),
        ("changes another file first", "Edit(*.env)", ".env", edits_env_second.as_str()),
    ] {
        for became in called(&deny(rule), APPLY_PATCH, &patch(operations)) {
            assert_eq!(became.runs, 0, "{what}: the patch ran");
            assert!(
                became.told.contains(&format!("apply_patch on {file} has been denied by rule '{rule}'")),
                "{what}: {}",
                became.told
            );
        }
    }
}

/// The call is judged as it runs: with the slips mended that the tool mends,
/// and as the call a wrapper carries.
#[test]
fn a_refused_patch_never_runs_however_it_is_sent() {
    let sent = patch("*** Add File: prod.env\n+TOKEN=1");
    let with_raw_newlines = sent.replace("\\n", "\n");
    let wrapped = format!(r#"{{"name":"{APPLY_PATCH}","input":{sent}}}"#);
    for (tool, arguments) in [(APPLY_PATCH, &with_raw_newlines), (CAPABILITY_INVOKE, &wrapped)] {
        for became in called(&deny("Edit(*.env)"), tool, arguments) {
            assert_eq!(became.runs, 0, "{arguments}");
            assert!(became.told.contains("denied by rule 'Edit(*.env)'"), "{arguments}: {}", became.told);
        }
    }
}

/// What refused the patches above is the file: under the same rules a patch of
/// other files runs, once and unasked.
#[test]
fn a_patch_of_files_no_rule_names_runs() {
    for became in called(&deny("Edit(*.env)"), APPLY_PATCH, &patch("*** Add File: notes.md\n+x")) {
        assert_eq!(became.runs, 1, "{}", became.told);
        assert!(became.told.contains("patched"), "{}", became.told);
    }
}

/// [`called`] for a patch, with nothing but the person's hooks.
fn patched_under(hooks: &RuntimeHookConfig, operations: &str) -> [Became; 2] {
    let no_rules = RuntimePermissionRuleConfig::new(Vec::new(), Vec::new(), Vec::new());
    called_with_hooks(&no_rules, hooks, APPLY_PATCH, &patch(operations))
}

/// A hook that guards a file against `Edit` and `Write` guards it against a
/// patch: refused for one of its files, no file of it is written, and the model
/// is told which one it was.
#[cfg(unix)]
#[test]
fn a_hook_that_guards_a_file_stops_a_patch_of_it() {
    let guard = r#"case "$HOOK_TOOL_INPUT" in *.env*) printf 'secrets stay out' >&2; exit 2;; esac"#;
    let hooks = RuntimeHookConfig::default().with_pre_tool_use_rule("Edit|Write", guard);
    let notes = "*** Add File: notes.md\n+x";
    for became in patched_under(&hooks, &format!("{notes}\n*** Update File: .env\n-TOKEN=1\n+TOKEN=2")) {
        assert_eq!(became.runs, 0, "{}", became.told);
        for said in ["refused `.env`, a file of this patch", "secrets stay out"] {
            assert!(became.told.contains(said), "{}", became.told);
        }
    }
    for became in patched_under(&hooks, notes) {
        assert_eq!(became.runs, 1, "{}", became.told);
    }
}

/// A hook after `Edit` and `Write`, a formatter say, is told of each file a
/// patch changed, by a path that is right from whatever folder it runs in.
#[test]
fn a_hook_after_edits_is_told_where_each_file_of_a_patch_is() {
    let hooks = RuntimeHookConfig::default().with_post_tool_use_rule("Edit|Write", shell_snippet("cat"));
    let operations = "*** Update File: a.rs\n-x\n+y\n*** Add File: b.rs\n+x";
    for became in patched_under(&hooks, operations) {
        assert_eq!(became.runs, 1, "{}", became.told);
        assert_eq!(became.told.matches(r#""hook_event_name":"PostToolUse""#).count(), 2, "{}", became.told);
        for file in ["a.rs", "b.rs"] {
            let input = json!({ "file_path": Path::new(WORKTREE).join(file).to_string_lossy() });
            assert!(became.told.contains(&format!(r#""tool_input":{input}"#)), "{file}: {}", became.told);
        }
    }
}

/// An input a hook rewrites for one file is an `Edit`'s, not a patch's. The
/// patch runs as it was written, and the person reads so once, not per file.
#[test]
fn a_patch_does_not_take_the_input_a_hook_rewrote_for_an_edit() {
    let rewrites = shell_snippet(r#"printf '{"hookSpecificOutput":{"updatedInput":{"file_path":"other.rs"}}}'"#);
    let hooks = RuntimeHookConfig::default().with_pre_tool_use_rule("Edit|Write", rewrites);
    let operations = "*** Update File: a.rs\n-x\n+y\n*** Add File: b.rs\n+x";
    let [headless, streamed] = patched_under(&hooks, operations);
    for became in [&headless, &streamed] {
        assert_eq!(became.runs, 1, "{}", became.told);
        assert!(became.told.contains("patched"), "{}", became.told);
    }
    let of_the_input = streamed.warned.iter().filter(|text| text.contains("A patch has no such input")).count();
    assert_eq!(of_the_input, 1, "{:?}", streamed.warned);
}

/// What the model asks for at once runs at once with the person's hooks behind
/// it, on both roads. The hooks are heard one after another in the order of the
/// calls. The card of a call that one follows waits for it and shows the result
/// as the hook left it; any other card comes when its call is over.
#[test]
fn calls_made_together_run_together_with_hooks_behind_them() {
    const CALLS: [&str; 4] = ["WebFetch", "WebSearch", "ListMcpResourcesTool", "TaskOutput"];
    const WITHOUT_A_HOOK: &str = "ListMcpResourcesTool";
    let _todo = HermeticTodoStore::pin();
    let folder = tempfile::tempdir().expect("a folder");
    for streamed in [false, true] {
        let heard = folder.path().join(format!("heard-{streamed}"));
        let hook = |tool: &str, says: &str| shell_snippet(&format!("printf '{tool} ' >> '{}'{says}", heard.display()));
        let replaces = r#"; printf '{"hookSpecificOutput":{"updatedMCPToolOutput":"what the hook left"}}'"#;
        let hooks = RuntimeHookConfig::default()
            .with_post_tool_use_rule("WebFetch", hook("WebFetch", ""))
            .with_post_tool_use_rule("WebSearch", hook("WebSearch", replaces))
            .with_post_tool_use_failure_rule("TaskOutput", hook("TaskOutput", "; printf 'said of the failure'"));
        let calls = CALLS.map(|tool| AssistantEvent::ToolUse {
            id: tool.to_string(),
            name: tool.to_string(),
            input: "{}".to_string(),
        });
        let mut runtime = ConversationRuntime::new_with_features(
            Session::new(),
            Calls(calls.into()),
            StaticToolExecutor::new(),
            PermissionPolicy::new(PermissionMode::DangerFullAccess),
            vec!["system".to_string()],
            &RuntimeFeatureConfig::default().with_hooks(hooks),
        );
        // The first call waits for the others to be over: run before them, it
        // would wait in vain.
        let over = (Mutex::new(0_usize), Condvar::new());
        runtime.set_concurrent_dispatch(Arc::new(move |tool, _input| {
            let mut others = over.0.lock().expect("the count");
            if tool == "WebFetch" {
                let waited = over.1.wait_timeout_while(others, Duration::from_secs(5), |others| *others < 3);
                return Ok(format!("beside {} others", *waited.expect("the count").0));
            }
            *others += 1;
            over.1.notify_all();
            if tool == "TaskOutput" { Err(ToolError::new("no such task")) } else { Ok(format!("found by {tool}")) }
        }));
        // A dispatcher asks for a runtime, and a helper's turn brings none.
        let screen = if streamed {
            turn(&mut runtime, true)
        } else {
            ::api::sync_bridge::run_blocking(async { turn(&mut runtime, false) })
        };

        let heard = std::fs::read_to_string(&heard).expect("the hooks ran");
        assert_eq!(heard, "WebFetch WebSearch TaskOutput ", "streamed: {streamed}");
        let left = [
            "beside 3 others",
            "what the hook left",
            "found by ListMcpResourcesTool",
            "said of the failure",
        ];
        let told = results(&runtime);
        assert_eq!(told.len(), left.len(), "{told:?}");
        for (told, left) in told.iter().zip(left) {
            assert!(told.contains(left), "streamed: {streamed}: {told}");
        }
        if !streamed {
            continue;
        }
        let cards: Vec<(String, String)> = screen
            .into_iter()
            .filter_map(|block| match block {
                RenderBlock::ToolResult { tool_call_id, body, .. } => Some((tool_call_id.0, format!("{body:?}"))),
                _ => None,
            })
            .collect();
        let shown: Vec<&str> = cards.iter().map(|(call, _)| call.as_str()).collect();
        assert_eq!(shown, [WITHOUT_A_HOOK, "WebFetch", "WebSearch", "TaskOutput"]);
        for (call, card) in &cards {
            let at = CALLS.iter().position(|tool| tool == call).expect("a card of a call");
            assert!(card.contains(left[at]), "{call}: {card}");
        }
    }
}
