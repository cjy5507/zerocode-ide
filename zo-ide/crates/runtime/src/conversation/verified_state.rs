//! Verified-state observation: the conversation-layer half of
//! [`crate::verified_state`].
//!
//! Two seams, both on paths the sync and streaming loops already share:
//!
//! * **record** — [`ConversationRuntime::record_verified_state_from_tool`] runs
//!   at `record_tool_finished`, folding each settled tool result into the
//!   session ledger as it happens (which write-throughs to its sidecar, so the
//!   next stage's process sees them). `record_turn_completed` only closes the
//!   turn counter ([`ConversationRuntime::note_verified_state_turn_boundary`]);
//!   it records no facts, so nothing can be counted twice.
//! * **cite** — [`ConversationRuntime::verify_leg_session_checks`] hands the
//!   deep gate's VERIFY leg the session checks that are still fresh, joining
//!   them to this attempt's own `exec_green_checks`.
//!
//! ## Why the classifier is shared, not re-derived
//!
//! `exec_green_checks` already owns "what counts as a check that ran green",
//! including the bash success landmine (`returnCodeInterpretation` absent =
//! success, `interrupted: false`, no `backgroundTaskId`). A second definition
//! here would drift, and the drift would be invisible — both surfaces report
//! the same class of fact. So the vocabulary stays in `deep_gate` and this
//! module only differs where the SEMANTICS differ: `exec_green_checks` DROPS
//! every check that predates the turn's last edit (stale evidence for a
//! verifier judging one diff), whereas the session ledger KEEPS it and reports
//! the edit delta instead — a check invalidated by a later edit is exactly the
//! fact worth telling the planner.
//!
//! ## Joining the session ledger into the VERIFY leg
//!
//! The deep-gate VERIFY prompt reports `exec_green_checks` — THIS attempt's
//! post-edit greens. The session ledger's still-fresh greens now join them, and
//! the seam move above is what makes that honest rather than merely useful.
//! While recording happened at turn end, a mid-turn reader saw a ledger that
//! did not yet know about the edits the turn had just made, so a session check
//! rendered into a VERIFY prompt could assert "nothing edited since" about a
//! tree the EXEC leg had just changed — a harness-owned IO fact that was false.
//! Recording at the tool-result seam does not make that unlikely, it makes it
//! unrepresentable: EXEC's edits are in the ledger before the leg is built, so
//! every check they invalidate is already excluded by
//! [`crate::verified_state::VerifiedStateLedger::fresh_green_checks`].
//!
//! Only fresh checks join: a verifier is handed facts to CITE, and a fact it
//! must qualify for itself is one it can only be misled by.
//!
//! The join is therefore narrow ON PURPOSE, and its firing rate is the thing
//! worth watching rather than assuming: since this attempt's edits invalidate
//! everything older, the leg gains a session line only where the ledger knows
//! something this turn's summary does not — a retry attempt that edited nothing
//! since the previous attempt's green run, a leg whose turn ran checks without
//! edits, and fresh checks that fell off `exec_green_checks`' newest-3 cap.
//! Hence [`telemetry::HarnessFeature::VerifiedStateVerifyLeg`], which counts
//! those.

use super::deep_gate::{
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
    tool_verified_state_facts(result_message, tool_input).0
}

fn tool_verified_state_facts(
    result_message: &ConversationMessage,
    tool_input: &str,
) -> (Vec<VerifiedStateEvent>, Option<String>) {
    let mut events = Vec::new();
    let mut green_bash = None;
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
        let Some(command) = bash_command(tool_input) else {
            continue;
        };
        if bash_command_is_foreground_check(&command) {
            let mut check = command.clone();
            truncate_on_boundary(&mut check, EXEC_CHECK_COMMAND_BYTES);
            events.push(VerifiedStateEvent::GreenCheck(check));
        }
        green_bash = Some(command);
    }
    (events, green_bash)
}

/// Whether one turn's messages, in order, earn the harness's receipt (r43):
/// the turn edited, and a check ran green after its last edit.
///
/// The live ledger folds the same facts as each result settles
/// ([`VerifiedStateLedger::receipt_checks_this_turn`]); this reads them off a
/// transcript with the same classifier ([`tool_verified_state_events`]), so a
/// seat that waits on the receipt — the patch review's hindsight (t-6203) —
/// labels a turn the same way live and on a replay. Each result is read with
/// the input its call carried, which is what a transcript keeps.
///
/// [`VerifiedStateLedger::receipt_checks_this_turn`]: crate::verified_state::VerifiedStateLedger::receipt_checks_this_turn
pub(crate) fn receipt_in(turn: &[ConversationMessage]) -> bool {
    let mut inputs: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    let (mut edited, mut green_since_edit) = (false, false);
    for message in turn {
        for block in &message.blocks {
            if let ContentBlock::ToolUse { id, input, .. } = block {
                inputs.insert(id.as_str(), input.as_str());
            }
        }
        let Some(called) = message.blocks.iter().find_map(|block| match block {
            ContentBlock::ToolResult { tool_use_id, .. } => Some(tool_use_id.as_str()),
            _ => None,
        }) else {
            continue;
        };
        let input = inputs.get(called).copied().unwrap_or_default();
        for event in tool_verified_state_events(message, input) {
            match event {
                VerifiedStateEvent::Edit(_) => {
                    edited = true;
                    green_since_edit = false;
                }
                VerifiedStateEvent::GreenCheck(_) => green_since_edit = true,
            }
        }
    }
    edited && green_since_edit
}

/// The `command` of a bash tool input, or `None` when the input does not parse.
fn bash_command(input: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(input)
        .ok()?
        .get("command")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

/// Session checks reported to ONE VERIFY leg (newest kept). Mirrors
/// `EXEC_CHECK_MAX_COMMANDS`, the cap this attempt's own observations use: the
/// leg's objective section stays a handful of quotable lines whichever source
/// they came from.
const SESSION_CHECK_MAX_COMMANDS: usize = 3;

impl<C, T> ConversationRuntime<C, T>
where
    C: ApiClient,
    T: ToolExecutor,
{
    /// Fold one settled tool result into the session ledger, as it settles.
    ///
    /// Called from `record_tool_finished`, which BOTH turn loops reach for every
    /// tool result on every path — including a deep-lane sub-turn's, so an EXEC
    /// leg's edits are on record before the VERIFY leg that follows it is even
    /// built. That immediacy is the whole point: see the module docs.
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
        let (events, green_bash) = tool_verified_state_facts(result_message, tool_input);
        for event in events {
            self.verified_state.record_event(&event);
            if let VerifiedStateEvent::GreenCheck(command) = &event {
                self.dream_verified_gates(command);
            }
        }
        if let Some(command) = green_bash {
            // Where bash ran it: the agent's own folder, else this process's.
            let cwd = self.workspace_cwd.clone().or_else(|| std::env::current_dir().ok());
            self.verified_state.note_named_run(&command, cwd.as_deref());
        }
    }

    /// Hand the dreamer the project gates a green check ran after this turn's
    /// edits: a change verified in ordinary work, the observation its promotion
    /// needs from two sessions before it keeps a lesson. Without it only a deep
    /// gate's accept or a Workflow's dream step ever counts, and an ordinary
    /// session promotes nothing.
    ///
    /// Named gates only ([`zerocode_core::shell_rule::project_checks_in`]): a
    /// run such as `python3 -m json.tool` checks this work and is no project's
    /// gate, and a lesson outlives the session that saw it.
    fn dream_verified_gates(&mut self, command: &str) {
        if !self.dream_automation_enabled
            || self.verified_state.receipt_checks_this_turn().is_empty()
        {
            return;
        }
        let Some(cwd) = self.trace_cwd() else {
            return;
        };
        for gate in zerocode_core::shell_rule::project_checks_in(command) {
            if !self.dreamed_gates.contains(&gate)
                && crate::record_verified_check(&cwd, &self.session.session_id, Some(gate))
            {
                self.dreamed_gates.push(gate);
            }
        }
    }

    /// Close the turn in the ledger. Advances its turn counter and nothing else
    /// — every fact this turn produced was recorded when it happened.
    pub(super) fn note_verified_state_turn_boundary(&mut self) {
        self.verified_state.note_turn_boundary();
    }

    /// The session-ledger green checks a VERIFY leg may cite, given what this
    /// attempt already observed for itself.
    ///
    /// Fresh only, and never a command `exec_checks` already reports: the two
    /// surfaces truncate identically (`EXEC_CHECK_COMMAND_BYTES`), so a repeat
    /// is exact string equality, and printing the same command under two
    /// headings would read as two independent runs.
    ///
    /// Returns empty — leaving the prompt byte-identical — whenever there is
    /// nothing safe to add, and attests WHICH kind of nothing it was, because
    /// "no fresh check exists" and "every fresh check is already in this
    /// attempt's own list" are the same silence with very different meanings.
    pub(super) fn verify_leg_session_checks(&self, exec_checks: &[String]) -> Vec<String> {
        let fresh = self
            .verified_state
            .fresh_green_checks(SESSION_CHECK_MAX_COMMANDS + exec_checks.len());
        if fresh.is_empty() {
            telemetry::attest_declined(
                telemetry::HarnessFeature::VerifiedStateVerifyLeg,
                "no_fresh_session_checks",
            );
            return Vec::new();
        }
        let mut joined: Vec<String> = fresh
            .into_iter()
            .filter(|command| !exec_checks.iter().any(|exec| exec == command))
            .map(str::to_string)
            .collect();
        if joined.len() > SESSION_CHECK_MAX_COMMANDS {
            joined.drain(..joined.len() - SESSION_CHECK_MAX_COMMANDS);
        }
        if joined.is_empty() {
            telemetry::attest_declined(
                telemetry::HarnessFeature::VerifiedStateVerifyLeg,
                "already_reported_by_this_attempt",
            );
            return Vec::new();
        }
        // Checked after the content gate: an ablation decline must count the
        // legs that would really have carried a session line, not every leg
        // that ran.
        if telemetry::attest_ablated(telemetry::HarnessFeature::VerifiedStateVerifyLeg) {
            return Vec::new();
        }
        telemetry::attest_fired(telemetry::HarnessFeature::VerifiedStateVerifyLeg);
        joined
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
    fn friction_named_evidence_requires_the_edited_file_and_its_own_success() {
        let directory = tempfile::tempdir().expect("workspace");
        let cwd = directory.path();
        std::fs::create_dir(cwd.join("sub")).unwrap();
        let edited = cwd.join("x.py");
        std::fs::write(&edited, "print(1)").unwrap();
        std::fs::write(cwd.join("sub/x.py"), "print(2)").unwrap();

        let mut false_evidence = Vec::new();
        for command in [
            "python3 x.py > x.py",
            "/usr/bin/sed -i s/a/b/ x.py",
            "cat x.py | tee x.py",
            "python3 x.py | true",
            "python3 x.py; true",
            "cd sub && cat x.py",
            "printf x.py",
            "python3 - <<'PY'\nopen('x.py', 'w').write('')\nPY",
            "python3 - <<'PY'\nif False:\n    print(open('x.py').read())\nPY",
        ] {
            let mut runtime = static_runtime();
            runtime.workspace_cwd = Some(cwd.to_path_buf());
            let path = edited.to_str().unwrap();
            settle_edit(&mut runtime, "edit", path, false);
            settle_green_bash(&mut runtime, "read", command);
            if runtime.verified_state.unverified_edits_this_turn() != vec![path] {
                false_evidence.push(command);
            }
        }
        assert!(false_evidence.is_empty(), "false evidence: {false_evidence:?}");

        let mut runtime = static_runtime();
        runtime.workspace_cwd = Some(cwd.to_path_buf());
        settle_edit(&mut runtime, "edit", edited.to_str().unwrap(), false);
        settle_bash(&mut runtime, "failed", "python3 ./x.py",
            r#"{"stdout":"","returnCodeInterpretation":"exit_code:1"}"#);
        assert_eq!(runtime.verified_state.unverified_edits_this_turn(), vec![edited.to_str().unwrap()]);
        settle_green_bash(&mut runtime, "read", "python3 - <<'PY'\nimport re\npattern = open('sub/../x.py').read().strip()\nprint(pattern)\nPY");
        assert!(runtime.verified_state.unverified_edits_this_turn().is_empty());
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
        assert_eq!(runtime.verified_state.unverified_edits_this_turn(), vec!["/repo/check.py"]);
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

    /// The classifier keeps the same bash-success landmine as
    /// `exec_green_checks` (non-zero / interrupted / backgrounded are not
    /// green, non-check shapes are not evidence) but — unlike it — does NOT
    /// drop a check that a later edit invalidated: it records both, in arrival
    /// order, and lets the ledger report the delta.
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
            runtime.verified_state.fresh_green_checks(8),
            vec!["cargo test -p runtime"],
            "the edit invalidated the earlier check, the post-edit check is still \
             fresh, and a failed edit invalidated nothing"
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

    /// **The reason the join was deferred, now a test.**
    ///
    /// A previous turn ran a check green. THIS turn's EXEC edits a file and the
    /// VERIFY leg opens immediately — mid-turn, before any turn boundary. The
    /// leg must be handed NOTHING, because "nothing edited since" stopped being
    /// true the moment that edit settled.
    ///
    /// Under the turn-end fold this test could not pass: the ledger would not
    /// learn about the edit until `record_turn_completed`, which is after the
    /// leg is built, so the stale check would have been quoted to the verifier
    /// as a harness-owned IO fact. Recording at the seam is what makes it fail
    /// to be quotable rather than merely unlikely to be.
    #[test]
    fn an_edit_this_turn_withholds_the_stale_check_from_a_mid_turn_verify_leg() {
        let mut runtime = static_runtime();
        settle_green_bash(&mut runtime, "c1", "cargo test -p runtime");
        runtime.note_verified_state_turn_boundary();
        assert_eq!(
            runtime.verify_leg_session_checks(&[]),
            vec!["cargo test -p runtime".to_string()],
            "before this turn edits anything the check is quotable"
        );

        // EXEC edits. No turn boundary — the turn is still in flight, which is
        // exactly when a deep-lane VERIFY leg opens.
        settle_edit(&mut runtime, "e1", "/repo/crates/runtime/src/a.rs", false);
        assert!(
            runtime.verify_leg_session_checks(&[]).is_empty(),
            "a check the turn's own edits invalidated must never reach the leg"
        );
    }

    /// The join never repeats a command this attempt already reports for itself:
    /// the same run printed under two headings would read as two runs.
    #[test]
    fn the_leg_join_drops_commands_this_attempt_already_reported() {
        let mut runtime = static_runtime();
        settle_green_bash(&mut runtime, "c1", "cargo test -p runtime");
        settle_green_bash(&mut runtime, "c2", "cargo clippy -p runtime");
        runtime.note_verified_state_turn_boundary();

        assert_eq!(
            runtime.verify_leg_session_checks(&["cargo test -p runtime".to_string()]),
            vec!["cargo clippy -p runtime".to_string()],
            "only the commands the attempt did NOT report join"
        );
        assert!(
            runtime
                .verify_leg_session_checks(&[
                    "cargo test -p runtime".to_string(),
                    "cargo clippy -p runtime".to_string(),
                ])
                .is_empty(),
            "a fully-covered ledger adds nothing, leaving the prompt byte-identical"
        );
    }

    /// The leg cap is small and newest-wins, whatever the ledger holds.
    #[test]
    fn the_leg_join_is_capped_and_keeps_the_newest() {
        let mut runtime = static_runtime();
        for index in 0..8 {
            settle_green_bash(&mut runtime, &format!("c{index}"), &format!("cargo test case{index}"));
        }
        runtime.note_verified_state_turn_boundary();
        assert_eq!(
            runtime.verify_leg_session_checks(&[]),
            vec![
                "cargo test case5".to_string(),
                "cargo test case6".to_string(),
                "cargo test case7".to_string(),
            ]
        );
    }

    /// A change verified in ordinary work is what the dreamer learns from: a
    /// project gate green after the turn's edit is observed once per session,
    /// and two sessions promote it. A gate with nothing edited before it, a run
    /// that names no gate, and a session whose dreaming is off hand over
    /// nothing.
    #[test]
    fn a_gate_green_after_an_edit_is_what_the_dreamer_learns_from() {
        struct ConfigHome(Option<std::ffi::OsString>);
        impl Drop for ConfigHome {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(home) => std::env::set_var("ZO_CONFIG_HOME", home),
                    None => std::env::remove_var("ZO_CONFIG_HOME"),
                }
            }
        }
        let _env = crate::test_env_lock();
        let home = tempfile::tempdir().expect("config home");
        let project = tempfile::tempdir().expect("project");
        let _home = ConfigHome(std::env::var_os("ZO_CONFIG_HOME"));
        std::env::set_var("ZO_CONFIG_HOME", home.path());
        let session = |id: &str, dreaming: bool| {
            let mut runtime = static_runtime();
            runtime.session.session_id = id.to_string();
            runtime.set_workspace_cwd(project.path().to_path_buf());
            runtime.dream_automation_enabled = dreaming;
            runtime
        };
        let observed = |id: &str| {
            std::fs::read_to_string(project.path().join(".zo/dream").join(format!("{id}.jsonl")))
                .map_or(0, |log| log.lines().count())
        };

        let mut idle = session("idle", true);
        settle_green_bash(&mut idle, "gate", "cargo test -p x");
        let mut run = session("run", true);
        settle_edit(&mut run, "edit", "/repo/src/lib.rs", false);
        settle_green_bash(&mut run, "run", "python3 -m json.tool < a.json");
        let mut off = session("off", false);
        settle_edit(&mut off, "edit", "/repo/src/lib.rs", false);
        settle_green_bash(&mut off, "gate", "cargo test -p x");
        for quiet in ["idle", "run", "off"] {
            assert_eq!(observed(quiet), 0, "{quiet} handed the dreamer a lesson");
        }

        for id in ["first", "second"] {
            let mut verified = session(id, true);
            settle_edit(&mut verified, "edit", "/repo/src/lib.rs", false);
            settle_green_bash(&mut verified, "gate", "cargo test -p x --lib");
            settle_green_bash(&mut verified, "again", "cargo test -p x --lib");
            assert_eq!(observed(id), 1, "{id} observed its one gate other than once");
        }
        let report = crate::memory::dream_at_cwd(project.path(), None).expect("dream");
        assert_eq!(report.applied.len(), 1, "two sessions' gate was not promoted");
        assert!(report.applied[0].slug.starts_with("workflow-"));
    }
}
