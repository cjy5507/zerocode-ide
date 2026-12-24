//! The person's permission rules on the two roads a turn takes, headless and
//! streamed: a call a rule refuses never reaches its tool, and the model is
//! told which rule and which file. The session under test holds full access, so
//! nothing but the rule can refuse.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use core_types::tool_names::{APPLY_PATCH, CAPABILITY_INVOKE};
use serde_json::json;

use super::tests::HermeticTodoStore;
use super::{ApiClient, ApiRequest, AssistantEvent, ConversationRuntime, RuntimeError, StaticToolExecutor};
use crate::permission::{PermissionDecision, PermissionError, PermissionRequest};
use crate::session::{ContentBlock, Session};
use crate::{PermissionMode, PermissionPolicy, RuntimePermissionRuleConfig};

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

/// What became of a call: how often the patch tool ran, and what the model was
/// told.
struct Became {
    runs: usize,
    told: String,
}

/// The one call `tool(arguments)` in a turn under `rules`, headless and then
/// streamed. Only the patch tool is there to run.
fn called(rules: &RuntimePermissionRuleConfig, tool: &str, arguments: &str) -> [Became; 2] {
    let _todo = HermeticTodoStore::pin();
    [false, true].map(|streamed| {
        let runs = Arc::new(AtomicUsize::new(0));
        let ran = Arc::clone(&runs);
        let call = AssistantEvent::ToolUse {
            id: "call-1".to_string(),
            name: tool.to_string(),
            input: arguments.to_string(),
        };
        let mut runtime = ConversationRuntime::new(
            Session::new(),
            OneCall(Some(call)),
            StaticToolExecutor::new().register(APPLY_PATCH, move |_| {
                ran.fetch_add(1, Ordering::SeqCst);
                Ok("patched".to_string())
            }),
            PermissionPolicy::new(PermissionMode::DangerFullAccess).with_permission_rules(rules),
            vec!["system".to_string()],
        );
        if streamed {
            let screen = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");
            screen
                .block_on(async {
                    let (render_tx, _render_rx) = tokio::sync::mpsc::channel(256);
                    runtime.run_turn_streaming("change the files", render_tx, Arc::new(Yes)).await
                })
                .expect("the streamed turn ends");
        } else {
            runtime.run_turn("change the files", None).expect("the headless turn ends");
        }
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
        Became { runs: runs.load(Ordering::SeqCst), told }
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
