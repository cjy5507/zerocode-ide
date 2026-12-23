//! Verified-state observation: the conversation-layer half of
//! [`crate::verified_state`].
//!
//! [`ConversationRuntime::record_verified_state_from_tool`] runs at
//! `record_tool_finished`, which the sync and streaming loops already share,
//! folding each settled tool result into the session ledger as it happens
//! (which write-throughs to its sidecar, so the next stage's process sees
//! them). `record_turn_completed` only closes the turn counter
//! ([`ConversationRuntime::note_verified_state_turn_boundary`]); it records no
//! facts, so nothing can be counted twice.
//!
//! ## Why the classifier is shared, not re-derived
//!
//! `turn_loop` already owns "what counts as a check that ran green",
//! including the bash success landmine (`returnCodeInterpretation` absent =
//! success, `interrupted: false`, no `backgroundTaskId`). A second definition
//! here would drift, and the drift would be invisible — the claim check and
//! the step governor read the same class of fact. So the vocabulary stays in
//! `turn_loop`. The session ledger keeps the order of checks and edits, and
//! gives out no check that an edit followed.

use super::turn_loop::{
    bash_command_is_foreground_check, bash_result_exited_zero, tool_result_path, truncate_on_boundary,
    EXEC_CHECK_COMMAND_BYTES,
};
use super::{
    ApiClient, ContentBlock, ConversationMessage, ConversationRuntime, ToolExecutor,
};
use crate::verified_state::VerifiedStateEvent;

/// One settled tool result's ledger-worthy facts.
///
/// Usually zero or one: a result message carries a single `ToolResult` block
/// (plus any images), but the blocks are walked rather than indexed so a
/// multi-block result cannot silently drop a fact.
///
/// `tool_input` is the EFFECTIVE input — what the executor actually ran after
/// `PreToolUse` hooks had their say — which is a strictly better source than
/// the `tool_use` block the turn-end fold used to join by id: a hook that
/// rewrites a command changes what ran, and the ledger must record the command
/// whose exit 0 was observed, not the one that was proposed.
pub(super) fn tool_verified_state_events(
    result_message: &ConversationMessage,
    tool_input: &str,
) -> Vec<VerifiedStateEvent> {
    let mut events = Vec::new();
    for block in &result_message.blocks {
        let ContentBlock::ToolResult {
            tool_name,
            output,
            is_error,
            ..
        } = block
        else {
            continue;
        };
        if *is_error {
            continue;
        }
        if super::is_edit_or_write_tool(tool_name) {
            if let Some(path) = tool_result_path(output) {
                events.push(VerifiedStateEvent::Edit(path));
            }
            continue;
        }
        if tool_name != "bash" || !bash_result_exited_zero(output) {
            continue;
        }
        let Some(mut command) = bash_command(tool_input) else {
            continue;
        };
        if bash_command_is_foreground_check(&command) {
            truncate_on_boundary(&mut command, EXEC_CHECK_COMMAND_BYTES);
            events.push(VerifiedStateEvent::GreenCheck(command));
        }
    }
    events
}

/// The `command` of a bash tool input, or `None` when the input does not parse.
fn bash_command(input: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(input)
        .ok()?
        .get("command")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

impl<C, T> ConversationRuntime<C, T>
where
    C: ApiClient,
    T: ToolExecutor,
{
    /// Fold one settled tool result into the session ledger, as it settles.
    ///
    /// Called from `record_tool_finished`, which BOTH turn loops reach for every
    /// tool result on every path, so an edit is on record before anything later
    /// in the turn asks about it.
    ///
    /// This is the ONLY place facts enter the ledger. The turn-end fold that
    /// used to do it is gone rather than kept as a backstop — a second writer
    /// replaying the same turn would record every check twice, and while the
    /// ledger's newest-wins dedupe would hide the duplicate rows, it would not
    /// hide the sequence numbers they burned: a re-recorded check would jump
    /// ahead of the edits that had invalidated it and read as fresh again.
    pub(super) fn record_verified_state_from_tool(
        &mut self,
        result_message: &ConversationMessage,
        tool_input: &str,
    ) {
        for event in tool_verified_state_events(result_message, tool_input) {
            self.verified_state.record_event(&event);
        }
    }

    /// Close the turn in the ledger. Advances its turn counter and nothing else
    /// — every fact this turn produced was recorded when it happened.
    pub(super) fn note_verified_state_turn_boundary(&mut self) {
        self.verified_state.note_turn_boundary();
    }
}

#[cfg(test)]
mod tests {
    use crate::conversation::{
        ApiClient, ApiRequest, AssistantEvent, ConversationRuntime, RuntimeError,
        StaticToolExecutor,
    };
    use crate::permissions::{PermissionMode, PermissionPolicy};
    use crate::session::{ConversationMessage, Session};

    /// A client that never talks to a provider: every test here drives the
    /// record/observe seams directly, so the turn loop is deliberately absent.
    struct SilentApiClient;

    impl ApiClient for SilentApiClient {
        fn stream(&mut self, _request: ApiRequest) -> Result<Vec<AssistantEvent>, RuntimeError> {
            Ok(vec![AssistantEvent::MessageStop])
        }
    }

    type TestRuntime = ConversationRuntime<SilentApiClient, StaticToolExecutor>;

    fn static_runtime() -> TestRuntime {
        ConversationRuntime::new(
            Session::new(),
            SilentApiClient,
            StaticToolExecutor::new(),
            PermissionPolicy::new(PermissionMode::DangerFullAccess),
            vec!["system".to_string()],
        )
    }

    /// Settle one bash result through the seam BOTH turn loops use, exactly as
    /// they do: the effective input carries the command, the result carries the
    /// exit shape.
    fn settle_bash(runtime: &mut TestRuntime, id: &str, command: &str, output: &str) {
        runtime.record_tool_finished(
            1,
            &ConversationMessage::tool_result(id, "bash", output, false),
            &serde_json::json!({ "command": command }).to_string(),
        );
    }

    /// A green foreground exit: `stdout` present, no `returnCodeInterpretation`,
    /// not interrupted, not backgrounded.
    fn settle_green_bash(runtime: &mut TestRuntime, id: &str, command: &str) {
        settle_bash(runtime, id, command, r#"{"stdout":"ok"}"#);
    }

    #[test]
    fn friction_a_running_background_check_does_not_verify_an_edit() {
        let mut runtime = static_runtime();
        settle_edit(&mut runtime, "edit", "/repo/check.py", false);
        settle_bash(
            &mut runtime,
            "check",
            "python3 /repo/check.py",
            r#"{"stdout":"","backgroundOutputHeld":true}"#,
        );
        settle_bash(
            &mut runtime,
            "test",
            "cargo test &",
            r#"{"stdout":"","backgroundOutputHeld":true}"#,
        );
        settle_green_bash(&mut runtime, "redirected", "cargo test >/dev/null 2>&1 &");
        assert!(runtime.verified_state.receipt_checks_this_turn().is_empty());
        assert!(runtime.verified_state.green_check_commands().is_empty());

        settle_green_bash(&mut runtime, "completed", "cargo test 2>&1");
        assert_eq!(runtime.verified_state.receipt_checks_this_turn(), vec!["cargo test 2>&1"]);
    }

    fn settle_edit(runtime: &mut TestRuntime, id: &str, path: &str, is_error: bool) {
        runtime.record_tool_finished(
            1,
            &ConversationMessage::tool_result(
                id,
                "edit_file",
                serde_json::json!({ "filePath": path }).to_string(),
                is_error,
            ),
            &serde_json::json!({ "path": path }).to_string(),
        );
    }

    /// The classifier takes only a foreground exit 0 as green (non-zero /
    /// interrupted / backgrounded are not, non-check shapes are not evidence),
    /// and does NOT drop a check that a later edit invalidated: it records
    /// both, in arrival order, and lets the ledger report the delta.
    #[test]
    fn settled_results_record_green_checks_and_edits_in_arrival_order() {
        let mut runtime = static_runtime();
        settle_green_bash(&mut runtime, "pre", "cargo build --tests");
        settle_edit(&mut runtime, "edit-1", "/repo/src/main.rs", false);
        settle_green_bash(&mut runtime, "post", "cargo test -p runtime");
        settle_bash(
            &mut runtime,
            "red",
            "cargo test broken",
            r#"{"stdout":"","returnCodeInterpretation":"exit_code:101"}"#,
        );
        settle_bash(
            &mut runtime,
            "bg",
            "cargo test --workspace",
            r#"{"stdout":"started","backgroundTaskId":"t1"}"#,
        );
        settle_bash(&mut runtime, "noise", "ls -la", r#"{"stdout":"x"}"#);
        // A failed edit changed nothing and must not invalidate anything.
        settle_edit(&mut runtime, "edit-2", "/repo/src/other.rs", true);

        assert_eq!(
            runtime.verified_state.green_check_commands(),
            vec!["cargo build --tests", "cargo test -p runtime"],
            "only foreground exit-0 check shapes are evidence"
        );
        assert_eq!(
            runtime.verified_state.receipt_checks_this_turn(),
            vec!["cargo test -p runtime"],
            "the edit invalidated the earlier check, the post-edit check still \
             stands, and a failed edit invalidated nothing"
        );
    }

    /// (d) Sidecar round trip THROUGH the runtime seam: a stage records, a
    /// freshly built runtime rebinds the same sidecar, and the ledger survives
    /// the process boundary. This is the multi-stage bench case.
    #[test]
    fn the_ledger_survives_a_runtime_rebuild_via_the_sidecar() {
        let dir = std::env::temp_dir().join(format!(
            "zo-verified-state-runtime-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let sidecar = dir.join("session.verified-state.json");

        let mut stage_one = static_runtime();
        stage_one.reset_verified_state_session(Some(sidecar.clone()));
        settle_green_bash(&mut stage_one, "c1", "cargo test -p runtime");
        // Deliberately NO turn boundary: recording write-throughs as it happens,
        // so a stage killed mid-turn still hands its greens to the next process.
        assert!(sidecar.exists(), "the seam must write through immediately");

        // A brand-new runtime — the stage-2 process — sees it only because the
        // ledger was rebound to the sidecar.
        let mut stage_two = static_runtime();
        assert!(
            stage_two.verified_state.green_check_commands().is_empty(),
            "an unbound runtime starts empty"
        );
        stage_two.reset_verified_state_session(Some(sidecar));
        assert_eq!(
            stage_two.verified_state.green_check_commands(),
            vec!["cargo test -p runtime"],
            "the sidecar must carry the ledger across the stage boundary"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
