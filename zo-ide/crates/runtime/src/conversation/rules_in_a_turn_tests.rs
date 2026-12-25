//! The person's permission rules and hooks on the two roads a turn takes,
//! headless and streamed: a call one of them refuses never reaches its tool, and
//! the model is told which rule and which file. The session under test holds
//! full access, so nothing else can refuse.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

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

/// A model that makes one call and is done.
struct OneCall(Option<AssistantEvent>);

impl ApiClient for OneCall {
    fn stream(&mut self, _request: ApiRequest) -> Result<Vec<AssistantEvent>, RuntimeError> {
        let next = self.0.take().unwrap_or_else(|| AssistantEvent::TextDelta("done".to_string()));
        Ok(vec![next, AssistantEvent::MessageStop])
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
        runtime.run_turn("do the work", None).expect("the headless turn ends");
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
            OneCall(Some(call)),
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
        let told = runtime
            .session()
            .messages
            .iter()
            .flat_map(|message| &message.blocks)
            .find_map(|block| match block {
                ContentBlock::ToolResult { output, .. } => Some(output.clone()),
                _ => None,
            })
            .expect("the call has a result");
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
