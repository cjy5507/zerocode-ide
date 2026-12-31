//! The streaming turn's outer loop, and the helpers that read what a turn ran.
//!
//! [`ConversationRuntime::run_turn_streaming_to_end`] is the entry a host
//! drives: it runs the ordinary turn, runs it again for each `TurnEnd` hook
//! that asks for more, and ends with the spec-literal gate over the files the
//! turn wrote. The bash-result readers beside it answer for the claim check,
//! the step governor and the session's check ledger whether a command was a
//! check and whether it exited zero.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

use tokio::sync::mpsc;

use crate::hooks::HookEvent;
use crate::message_stream::types::{BlockIdGen, RenderBlock, SystemLevel};
use crate::permission::{
    HeadlessDecision, HeadlessPermissionPrompter, PermissionPrompter as AsyncPermissionPrompter,
};

use super::{build_turn_end_hook_context, changed_files_snapshot_async};

use super::{
    ApiClient, ConversationRuntime, RuntimeError, StreamingTurnError, ToolExecutor, TurnSummary,
    DEFAULT_STREAMING_CHANNEL_CAPACITY,
};

// Whether a bash command is a check: the marker table and the heredoc rule
// live in the core since t-11349, where a pane's completion claim is read by
// the same rule.
pub(super) use zerocode_core::shell_rule::command_is_check_shaped;

/// Where traces are rooted when the runtime has no stable workspace and
/// `ZO_TRACE_ROOT` is unset: the live process cwd, the product's place.
#[cfg(not(test))]
fn process_trace_root() -> Option<std::path::PathBuf> {
    std::env::current_dir().ok()
}

/// This crate's own tests run with the crate's folder as the working folder,
/// and `.gitignore` hides a `.zo/` there: every turn a test ran without a
/// workspace left `.zo/turns` and `.zo/dream` in `crates/runtime` (83 session
/// logs and their candidates on 2026-10-28). A test that names no workspace
/// gets a folder of the process's own under the temp folder (t-78045); one that
/// reads its traces back names the workspace or `ZO_TRACE_ROOT`. The product's
/// place is unchanged.
#[cfg(test)]
#[allow(clippy::unnecessary_wraps)] // the product's place can fail to resolve; the signature is shared
fn process_trace_root() -> Option<std::path::PathBuf> {
    Some(std::env::temp_dir().join(format!("zo-runtime-test-traces-{}", std::process::id())))
}

pub(super) fn tool_result_path(output: &str) -> Option<String> {
    let value = crate::compact::result_envelope(output)?;
    ["filePath", "path", "file_path"]
        .into_iter()
        .find_map(|key| value.get(key).and_then(serde_json::Value::as_str))
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(ToOwned::to_owned)
}

/// Truncate `s` to at most `max` bytes, never splitting a UTF-8 char.
pub(super) fn truncate_on_boundary(s: &mut String, max: usize) {
    if s.len() <= max {
        return;
    }
    let mut n = max;
    while n > 0 && !s.is_char_boundary(n) {
        n -= 1;
    }
    s.truncate(n);
}

/// `true` when a non-error bash tool result records a foreground command that
/// ran to completion with exit 0. The bash tool encodes a non-zero exit as
/// `returnCodeInterpretation: "exit_code:N"` (absent on success), a timeout as
/// `interrupted: true`, and a backgrounded launch as `backgroundTaskId` — a
/// background start proves nothing about the command's outcome. The `stdout`
/// key doubles as a shape check so arbitrary JSON from another tool can never
/// read as a green check. What a hook or a notice wrote after the envelope says
/// nothing about the command, and a run past the result cap is stored as text
/// whose first line says how it ended.
pub fn bash_result_exited_zero(output: &str) -> bool {
    let Some(value) = crate::bash::stored_run(output) else {
        return false;
    };
    bash_result_completed(&value)
        && value
            .get("returnCodeInterpretation")
            .is_none_or(serde_json::Value::is_null)
}

fn bash_result_completed(value: &serde_json::Value) -> bool {
    value.get("stdout").is_some_and(serde_json::Value::is_string)
        && !crate::bash::has_held_background_output(value)
        && value.get("interrupted").and_then(serde_json::Value::as_bool) != Some(true)
        && value
            .get("backgroundTaskId")
            .is_none_or(serde_json::Value::is_null)
}

/// A shell can return zero for an asynchronous list as soon as it starts.
/// Quoted ampersands, AND lists and redirections do not start a job.
fn shell_has_background_list(command: &str) -> bool {
    let mut bytes = command.bytes().enumerate().peekable();
    let mut quote = None;
    while let Some((index, byte)) = bytes.next() {
        match (quote, byte) {
            (None | Some(b'"'), b'\\') => { bytes.next(); }
            (Some(delimiter), current) if delimiter == current => quote = None,
            (None, b'\'' | b'"') => quote = Some(byte),
            (None, b'&') => match bytes.peek() {
                Some((_, b'&')) => { bytes.next(); }
                Some((_, b'>')) => {}
                _ if index > 0 && matches!(command.as_bytes()[index - 1], b'>' | b'<') => {}
                _ => return true,
            },
            _ => {}
        }
    }
    false
}

pub(super) fn bash_command_is_foreground_check(command: &str) -> bool {
    command_is_check_shaped(command) && !shell_has_background_list(command)
}

/// Cap for one check command the verified-state ledger records
/// (`conversation::verified_state`).
pub(super) const EXEC_CHECK_COMMAND_BYTES: usize = 240;

/// Spec-literal self-verify gate for the terminal arm of a session's turn,
/// parity with a helper's: an edit this turn's tools made that
/// reproduced a task-specified backticked literal with the wrong case is
/// patched deterministically (a model repair only fixes the casing ~50% of the
/// time, measured). Offloaded through `spawn_blocking` because the gate reads
/// and writes files, and this dispatcher also drives TUI turns on the render
/// reactor. The visible note names every file it rewrote, so the mutation is
/// never silent.
async fn run_spec_literal_gate(
    original: &str,
    written: Vec<super::turn_end::WrittenFile>,
    root: std::path::PathBuf,
    live: Option<std::sync::Arc<std::sync::Mutex<Option<crate::PermissionMode>>>>,
    render_tx: &mpsc::Sender<RenderBlock>,
) {
    let spec_original = original.to_string();
    let patched = tokio::task::spawn_blocking(move || {
        let writable = || super::turn_end::still_writes(live.as_deref());
        super::turn_end::spec_literal_autopatch(&spec_original, &written, &root, &writable)
    })
    .await
    .unwrap_or_default();
    if !patched.is_empty() {
        // A closed channel means the turn is unwinding, so the error is ignored.
        let _ = render_tx
            .send(RenderBlock::System {
                id: BlockIdGen::default().next(),
                level: SystemLevel::Info,
                text: super::turn_end::spec_literal_patched_note(&patched),
            })
            .await;
    }
}

/// Drive `turn` to its end on this thread, and bring no runtime for it.
///
/// A wake raises a flag before it unparks the thread, as in `futures-executor`:
/// a tool or a hook that parks this thread too may take the unpark for its own.
/// No budget of steps holds the turn: called inside a runtime, it would never be
/// given a new one.
fn on_this_thread<T>(turn: impl Future<Output = T>) -> T {
    struct ThisThread {
        thread: std::thread::Thread,
        woken: AtomicBool,
    }
    impl Wake for ThisThread {
        fn wake(self: Arc<Self>) {
            self.woken.store(true, Ordering::Release);
            self.thread.unpark();
        }
    }
    let this = Arc::new(ThisThread { thread: std::thread::current(), woken: AtomicBool::new(false) });
    let waker = Waker::from(Arc::clone(&this));
    let mut turn = std::pin::pin!(tokio::task::coop::unconstrained(turn));
    loop {
        if let Poll::Ready(ended) = turn.as_mut().poll(&mut Context::from_waker(&waker)) {
            return ended;
        }
        while !this.woken.swap(false, Ordering::Acquire) {
            std::thread::park();
        }
    }
}

impl<C, T> ConversationRuntime<C, T>
where
    C: ApiClient,
    T: ToolExecutor,
{
    /// Set the stable logical workspace directory used to root durable external
    /// traces (`.zo/turns/`). A host whose process cwd can diverge from the
    /// workspace — the interactive TUI, where `EnterWorktree` chdirs — must call
    /// this so trace producers and their readers agree on one `.zo/`.
    pub fn set_workspace_cwd(&mut self, cwd: std::path::PathBuf) {
        self.hook_runner.set_cwd(&cwd);
        if self.last_observed_cwd.is_none() {
            self.last_observed_cwd = Some(cwd.clone());
        }
        self.workspace_cwd = Some(cwd);
    }

    /// Resolve the directory to root durable traces at: the configured stable
    /// workspace if set, else the live process cwd. Centralizes the producer
    /// rule so every trace site agrees.
    pub(crate) fn trace_cwd(&self) -> Option<std::path::PathBuf> {
        if let Some(root) = std::env::var_os("ZO_TRACE_ROOT") {
            return Some(std::path::PathBuf::from(root));
        }
        match &self.workspace_cwd {
            Some(cwd) => Some(cwd.clone()),
            None => process_trace_root(),
        }
    }

    /// Run a helper's turn to its end, on this thread.
    ///
    /// It is the turn a session runs ([`Self::run_turn_streaming_to_end`]) with
    /// nobody beside it: its requests go to the [`ApiClient`] (those of the loop to
    /// the other provider's client, once the turn moved there), a call the policy
    /// would ask a person about is refused, in the rule's own words, and what the
    /// turn says of itself goes to stderr.
    /// It brings no runtime: on a thread that has none, as a helper's, its tools and
    /// its client find none, and a wait that needs one, such as a timer, panics. With
    /// a part that waits so, call it inside `sync_bridge::run_blocking` (see there for
    /// where that may be called): straight in a task it may wait for what only the
    /// thread it holds would run.
    /// A helper of zo gets few of the parts a runtime can have. The others, such as a
    /// dispatcher, the tools' cancel, another provider's client, a judge or recalled
    /// memory, work here as in a session's turn; only the session's async client and
    /// the pushes of its deadline are set aside.
    /// A panic leaves `self` a helper's: it is not to be used again.
    /// The summary is the last leg's; its token usage counts every leg a `TurnEnd`
    /// hook asked for.
    pub fn run_turn(&mut self, user_input: impl Into<String>) -> Result<TurnSummary, RuntimeError> {
        let nobody = Arc::new(HeadlessPermissionPrompter::new(HeadlessDecision::DenyAll));
        let (render_tx, mut unseen) = mpsc::channel(DEFAULT_STREAMING_CHANNEL_CAPACITY);
        // The other client and the pushes of a deadline are a session's: neither this
        // turn nor its folds ask the one, and a helper's time limit is a wall.
        let session_client = self.async_api_client.take();
        let session_pushes = self.deadline_extension.take();
        self.helper_turn = true;
        // On the heap: a helper's thread has the standard stack.
        let mut turn = Box::pin(self.run_turn_streaming_to_end(user_input, Vec::new(), render_tx, nobody));
        let ended = on_this_thread(async {
            loop {
                tokio::select! {
                    // What a screen would show. A full channel holds the turn.
                    Some(_) = unseen.recv() => {}
                    ended = &mut turn => break ended,
                }
            }
        });
        drop(turn);
        self.helper_turn = false;
        self.follow_up_leg = false;
        self.deadline_extension = session_pushes;
        self.async_api_client = session_client;
        ended.map_err(|error| match error {
            StreamingTurnError::Runtime(error) => error,
            StreamingTurnError::Cancelled => RuntimeError::new("agent cancelled"),
            StreamingTurnError::Permission(error) => RuntimeError::new(error.to_string()),
        })
    }

    /// Say something of the turn itself: that a limit ended it, that another model
    /// was asked. It stands on the screen, or on stderr in a helper's turn, which
    /// has none. What only a screen shows, such as a refused call, goes into the
    /// channel by itself.
    ///
    /// `&mut`, though nothing changes: a turn is spawned and has to be `Send`.
    pub(super) async fn say(
        &mut self,
        render_tx: &mpsc::Sender<RenderBlock>,
        id_gen: &BlockIdGen,
        level: SystemLevel,
        text: String,
    ) {
        if self.helper_turn {
            // One notice carries the mark itself.
            let mark = if text.starts_with("[zo]") { "" } else { "[zo] " };
            eprintln!("{mark}{text}");
        } else {
            let _ = render_tx.send(RenderBlock::System { id: id_gen.next(), level, text }).await;
        }
    }

    /// The entry point for hosts.
    ///
    /// Honors the `TurnEnd` (Stop) hook: a hook returning a `followupMessage`
    /// (or the Claude Code `decision: "block"` shape) re-enters the turn with
    /// that message as the next user input, bounded by `max_stop_loops`.
    ///
    /// # Errors
    /// Propagates any [`StreamingTurnError`] from the underlying turn.
    pub async fn run_turn_streaming_to_end(
        &mut self,
        user_input: impl Into<String>,
        images: Vec<(String, String)>,
        render_tx: mpsc::Sender<RenderBlock>,
        prompter: Arc<dyn AsyncPermissionPrompter>,
    ) -> Result<TurnSummary, StreamingTurnError> {
        let mut input: String = user_input.into();
        // Keep the original request verbatim for the spec-literal self-verify
        // gate in the terminal arm — the Stop-loop rewrites `input` with each
        // followup.
        let original = input.clone();
        // Follow-up rounds are text-only; the original images belong to the
        // first round.
        let mut images = images;
        let mut loop_count = 0usize;
        // Baseline for the WHOLE turn's output delta across Stop-loop legs — each
        // leg's summary carries only its own delta, but a multi-leg (TurnEnd
        // followup) turn must charge the goal budget the sum. Cumulative is
        // monotonic within this runtime instance, so re-derive it at return.
        let turn_base_output = self.usage_tracker.cumulative_usage().output_tokens;
        // The files this turn's own tools write, over every Stop-loop leg —
        // the only files the spec-literal gate may rewrite.
        self.turn_writes = super::turn_end::TurnWrites::default();
        let result = loop {
            let round_images = std::mem::take(&mut images);
            // A leg that repeats the words a decline just stood on (t-57512)
            // runs no hook: the turn below sends nothing for it, by the same
            // rule, and the turn ends with it.
            let repeat = round_images.is_empty() && self.repeats_a_standing_decline(&input);
            let mut summary = match self
                .run_turn_streaming_with_images(
                    input.clone(),
                    round_images,
                    render_tx.clone(),
                    Arc::clone(&prompter),
                )
                .await
            {
                Ok(summary) => summary,
                Err(error) => break Err(error),
            };
            // TurnEnd (Stop) hook. Hook commands run synchronously with the
            // shared 5s timeout, so the render loop only ever pauses when the
            // user opted into a gate. The `git diff` snapshot exists only to
            // feed such a hook: with no TurnEnd rules configured it is skipped
            // rather than spawning git on every turn.
            let followup = if repeat {
                None
            } else {
                let has_turn_end_hook =
                    self.hook_runner.lifecycle_command_count(HookEvent::TurnEnd) > 0;
                let files_changed = if has_turn_end_hook {
                    if self.helper_turn {
                        super::turn_end::changed_files_snapshot()
                    } else {
                        changed_files_snapshot_async().await
                    }
                } else {
                    Vec::new()
                };
                let context = build_turn_end_hook_context(
                    &summary,
                    loop_count,
                    &files_changed,
                    self.session.session_goal.as_deref(),
                );
                let outcome = self.run_lifecycle_hook_async(HookEvent::TurnEnd, &context).await;
                Self::turn_end_followup(&outcome)
            };
            match followup {
                Some(followup) if loop_count < self.max_stop_loops => {
                    loop_count += 1;
                    input = followup;
                    self.follow_up_leg = self.helper_turn;
                }
                _ => {
                    if self.spec_literal_gate_runs() {
                        let root = self.file_tool_root();
                        let live = self.tool_executor.live_permission_mode();
                        if self.helper_turn {
                            // On its own thread, as its hooks run.
                            let writable = || super::turn_end::still_writes(live.as_deref());
                            let written = self.turn_writes.take();
                            let patched =
                                super::turn_end::spec_literal_autopatch(&original, &written, &root, &writable);
                            if !patched.is_empty() {
                                eprintln!("[zo] {}", super::turn_end::spec_literal_patched_note(&patched));
                            }
                        } else {
                            run_spec_literal_gate(&original, self.turn_writes.take(), root, live, &render_tx)
                                .await;
                        }
                    }
                    summary.turn_output_tokens = self
                        .usage_tracker
                        .cumulative_usage()
                        .output_tokens
                        .saturating_sub(turn_base_output);
                    break Ok(summary);
                }
            }
        };
        self.finish_skill_suggestion_turn();
        result
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::session::ContentBlock;
    use crate::{PermissionMode, PermissionPolicy};

    /// Runs `drive` on a thread of its own and says whether it came to its end: one
    /// that waits, or goes round, for good would hold the test.
    fn ends(drive: impl FnOnce() + Send + 'static) -> bool {
        let (tells, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drive();
            let _ = tells.send(());
        });
        told.recv_timeout(std::time::Duration::from_secs(10)).is_ok()
    }

    /// A helper's turn goes on at every wake: at one that came before its thread
    /// waited, at one from another thread, and at one whose unpark something else
    /// on its thread took, as a tool that waits there may.
    #[test]
    fn no_wake_is_lost_on_a_helpers_thread() {
        let turn = async {
            tokio::task::yield_now().await;
            let (answer, asked) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(20));
                answer.send(())
            });
            asked.await.expect("an answer from another thread");
            let mut woken = false;
            std::future::poll_fn(|context| {
                if std::mem::replace(&mut woken, true) {
                    return Poll::Ready(());
                }
                let waker = context.waker().clone();
                std::thread::spawn(move || waker.wake()).join().expect("the wake");
                std::thread::park();
                Poll::Pending
            })
            .await;
        };
        assert!(ends(move || on_this_thread(turn)), "a wake was lost");
    }

    /// Called through `run_blocking`, a helper's turn still takes all the steps it
    /// needs. A runtime gives a task a budget of them, and a new one when it polls the
    /// task again: not before this turn is over.
    #[test]
    fn a_helpers_turn_inside_a_runtime_comes_to_its_end() {
        let turn = async {
            let (says, mut heard) = mpsc::channel(1);
            for n in 0..1_000 {
                says.send(n).await.expect("room for it");
                assert_eq!(heard.recv().await, Some(n));
            }
        };
        let inside = move || ::api::sync_bridge::run_blocking(async { on_this_thread(turn) });
        assert!(ends(inside), "the turn went round for good");
    }

    /// The tools a read-only phase's delegation block names.
    const DELEGATION_TOOLS: &[&str] = &["Agent", "SpawnMultiAgent", "Workflow", "SendMessage"];

    /// Each way a run ends, in each shape its result is stored in: a check that
    /// printed more than a result holds is as green as one that printed little.
    #[test]
    fn a_run_is_green_by_its_exit_in_each_shape_its_result_is_stored_in() {
        use crate::bash::KEPT_HELD_NOTE;
        use crate::{truncate_tool_output, BashCommandOutput, TruncationConfig};

        let printed = (0..9_000).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
        let run = || BashCommandOutput { stdout: printed.clone(), ..BashCommandOutput::default() };
        let ended = |word: &str| BashCommandOutput { return_code_interpretation: Some(word.to_string()), ..run() };
        for (how, green, run) in [
            ("exit 0", true, run()),
            ("exit 1", false, ended("exit_code:1")),
            ("a signal", false, ended("signal")),
            ("stopped", false, BashCommandOutput { interrupted: true, ..ended("cancelled") }),
            ("in the background", false, BashCommandOutput { background_task_id: Some("t1".to_string()), ..run() }),
            (
                "its output is held",
                false,
                BashCommandOutput { background_output_held: Some(true), stderr: KEPT_HELD_NOTE.to_string(), ..run() },
            ),
        ] {
            let envelope = serde_json::to_string_pretty(&run).unwrap();
            let cut = truncate_tool_output(&envelope, "bash", &TruncationConfig::default());
            assert!(cut.content.contains("stdout middle elided"), "{how}: {}", cut.content);
            for (shape, stored) in [("whole", envelope), ("cut", cut.content)] {
                for said_after in ["", "\n\n[a hook's words]"] {
                    let stored = format!("{stored}{said_after}");
                    assert_eq!(bash_result_exited_zero(&stored), green, "{how}, {shape}{said_after}");
                }
            }
        }
        for text in ["", "8999 passed", "[Old tool result content cleared]", r#"{"content":"x"}"#] {
            assert!(!bash_result_exited_zero(text), "{text}");
        }
    }

    #[test]
    fn an_assert_heredoc_is_check_shaped() {
        // The dominant deep-lane self-check shape, verbatim from a bench
        // transcript: no tool name on the command line, just `python3 -`.
        let command = "python3 - <<'EOF'\nimport cardparse\nassert cardparse.parse('# a\\n')[0]['name'] == 'a'\nEOF";
        assert!(command_is_check_shaped(command));
        // Path-qualified interpreter and a pipeline prefix still count.
        assert!(command_is_check_shaped(
            "cd /tmp && /usr/bin/python3 - <<'PY'\nraise SystemExit(0)\nPY"
        ));
    }

    #[test]
    fn a_transform_heredoc_is_not_check_shaped() {
        // No assertion — a green transform proves nothing worth carrying, and
        // recording it would let a tree-mutating script read as a check.
        assert!(!command_is_check_shaped(
            "python3 - <<'EOF'\nopen('out.txt','w').write('data')\nEOF"
        ));
        // Assert-y body under a non-Python interpreter stays out.
        assert!(!command_is_check_shaped(
            "node - <<'EOF'\nconsole.assert(1 == 1)\nEOF"
        ));
        // A bare heredoc with no interpreter at all stays out.
        assert!(!command_is_check_shaped("cat <<'EOF'\nassert docs\nEOF"));
    }

    /// The PLAN/VERIFY delegation ban is an execution gate, not a wire edit.
    ///
    /// The four tools it names only require `ReadOnly`, so the phase's read-only
    /// clamp does NOT reach them — a bounded leg could call `Agent` and really
    /// spawn a sub-agent, which is what the old advertise-time exclusion existed
    /// to prevent. This pins the replacement: denied while the phase owns the
    /// policy, allowed again the moment it does not, and never at the cost of a
    /// tool definition moving on the wire.
    #[test]
    fn a_phase_blocks_delegation_tools_without_touching_the_wire() {
        use crate::permissions::PermissionOutcome;

        let mut policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("Agent", PermissionMode::ReadOnly)
            .with_tool_requirement("SpawnMultiAgent", PermissionMode::ReadOnly)
            .with_tool_requirement("Workflow", PermissionMode::ReadOnly)
            .with_tool_requirement("read_file", PermissionMode::ReadOnly);

        // Premise: the read-only clamp alone lets all three through, so the
        // block is doing work no mode could do.
        for tool in ["Agent", "SpawnMultiAgent", "Workflow"] {
            assert_eq!(
                policy.authorize(tool, "{}", None),
                PermissionOutcome::Allow,
                "premise: {tool} needs only read-only"
            );
        }

        let saved = policy.begin_phase_tool_block(DELEGATION_TOOLS);
        for tool in DELEGATION_TOOLS {
            let outcome = policy.authorize(tool, "{}", None);
            let PermissionOutcome::Deny { reason } = outcome else {
                panic!("{tool} must be denied during a bounded leg, got {outcome:?}");
            };
            assert!(
                reason.contains("architect phase") && reason.contains("must not delegate"),
                "the denial must name the phase, not the permission mode: {reason}"
            );
        }
        // Case cannot slip the block, and the enforcement layer's unconditional
        // path sees it too (otherwise Prompt mode would defer to the prompter).
        assert!(matches!(
            policy.authorize("agent", "{}", None),
            PermissionOutcome::Deny { .. }
        ));
        assert!(policy.deny_reason("Workflow", "{}").is_some());
        // Unrelated tools are untouched — this is a named list, not a clamp.
        assert_eq!(policy.authorize("read_file", "{}", None), PermissionOutcome::Allow);

        policy.end_phase_tool_block(saved);
        for tool in DELEGATION_TOOLS.iter().take(3) {
            assert_eq!(
                policy.authorize(tool, "{}", None),
                PermissionOutcome::Allow,
                "{tool} must be available again once the phase ends"
            );
        }
        assert!(policy.deny_reason("Workflow", "{}").is_none());
    }

    /// Nested phases must restore, not clear: a phase opened inside another
    /// blocked phase used to be able to hand delegation back to the outer one.
    #[test]
    fn a_nested_phase_block_restores_the_outer_block() {
        use crate::permissions::PermissionOutcome;

        let mut policy = PermissionPolicy::new(PermissionMode::ReadOnly)
            .with_tool_requirement("Agent", PermissionMode::ReadOnly);

        let outer = policy.begin_phase_tool_block(DELEGATION_TOOLS);
        let inner = policy.begin_phase_tool_block(DELEGATION_TOOLS);
        policy.end_phase_tool_block(inner);
        assert!(
            matches!(
                policy.authorize("Agent", "{}", None),
                PermissionOutcome::Deny { .. }
            ),
            "the outer phase still forbids delegation"
        );
        policy.end_phase_tool_block(outer);
        assert_eq!(policy.authorize("Agent", "{}", None), PermissionOutcome::Allow);
    }

    /// A PLAN/VERIFY phase runs no verb of the shell-free `Cargo` tool and no
    /// shell `cargo` (t-132606), where a write-capable session's phase used to
    /// allow `Cargo(check|test|clippy|fmt)` and the shell form: cargo runs
    /// build scripts, proc-macros and tests, and takes `--config` and the
    /// repository's `.cargo/config.toml`, so no check of its verb or its
    /// arguments keeps it read-only. Writes stay denied, and once the phase
    /// ends the workspace-write session runs `Cargo` again.
    #[test]
    fn a_read_only_phase_runs_no_cargo_tool_verb_and_no_shell_cargo() {
        use crate::permissions::PermissionOutcome;

        let mut policy = PermissionPolicy::new(PermissionMode::WorkspaceWrite)
            .with_tool_requirement("Cargo", PermissionMode::WorkspaceWrite)
            .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
            .with_tool_requirement("write_file", PermissionMode::WorkspaceWrite);
        let mut ran = Vec::new();
        let saved = policy.begin_phase_clamp(PermissionMode::ReadOnly);
        for verb in ["check", "test", "clippy", "fmt", "build", "run"] {
            let input = format!(r#"{{"action":"{verb}"}}"#);
            if policy.authorize("Cargo", &input, None) == PermissionOutcome::Allow {
                ran.push(format!("Cargo({verb})"));
            }
        }
        if policy.authorize("bash", r#"{"command":"cargo test --all"}"#, None) == PermissionOutcome::Allow {
            ran.push("cargo test --all".to_string());
        }
        assert!(matches!(
            policy.authorize("write_file", r#"{"path":"a.rs","content":"x"}"#, None),
            PermissionOutcome::Deny { .. }
        ));
        policy.end_phase_clamp(saved);
        assert!(ran.is_empty(), "a read-only phase ran {ran:?}");
        assert_eq!(
            policy.authorize("Cargo", r#"{"action":"test"}"#, None),
            PermissionOutcome::Allow,
            "after the phase a workspace-write session runs Cargo"
        );
    }

    #[test]
    fn truncate_on_boundary_respects_utf8() {
        let mut s = "héllo wörld".to_string();
        truncate_on_boundary(&mut s, 2); // byte 2 splits 'é' (2 bytes from 'h')
        assert!(s.is_char_boundary(s.len()));
        assert!(s.len() <= 2);
    }

    /// A PLAN/VERIFY phase runs what the read-only proof proves and nothing
    /// else, whatever the session's mode (t-132606). Git, a command chained,
    /// piped or redirected behind a read, `find -delete`, and every `cargo`
    /// command are refused there unasked, as a read-only session refuses
    /// them, where the phase's glob rules (`bash(git diff*)`, `bash(ls *)`,
    /// `bash(cargo test*)`, …) and then its one simple `cargo` command used
    /// to run them: cargo runs build scripts, proc-macros and tests, and
    /// takes `--config`. Each refusal names the phase and never sends the
    /// model off to change permissions — a workspace-write session's phase
    /// named `/permissions danger-full-access`. Nothing is edited there, and
    /// once the phase ends the session's own mode decides again: a
    /// workspace-write session asks about git.
    #[allow(clippy::too_many_lines)] // one table of the phase's commands, under three session modes
    #[test]
    fn a_read_only_phase_runs_only_what_the_read_only_proof_proves() {
        use crate::permissions::{
            PermissionOutcome, PermissionPromptDecision, PermissionPrompter, PermissionRequest,
        };

        // Says no to every question, and keeps the command it was asked about.
        #[derive(Default)]
        struct Asked(Vec<String>);
        impl PermissionPrompter for Asked {
            fn decide(&mut self, request: &PermissionRequest) -> PermissionPromptDecision {
                let input: serde_json::Value =
                    serde_json::from_str(&request.input).unwrap_or_default();
                self.0.push(
                    input["command"]
                        .as_str()
                        .unwrap_or(request.input.as_str())
                        .to_string(),
                );
                PermissionPromptDecision::Deny {
                    reason: "no".to_string(),
                }
            }
        }
        fn bash(command: &str) -> String {
            json!({ "command": command }).to_string()
        }
        // Outside a read-only phase the session's own mode decides git, in
        // its own words.
        fn own_mode_decides(base: PermissionMode, policy: &PermissionPolicy) {
            let mut asked = Asked::default();
            let outcome = policy.authorize("bash", &bash("git status"), Some(&mut asked));
            match base {
                PermissionMode::ReadOnly => assert!(
                    matches!(&outcome, PermissionOutcome::Deny { reason }
                        if reason.contains("/permissions danger-full-access")
                            && !reason.contains("architect PLAN/VERIFY phase")),
                    "a read-only session refuses git in its own words: {outcome:?}"
                ),
                PermissionMode::WorkspaceWrite => assert_eq!(
                    asked.0,
                    ["git status"],
                    "a workspace-write session asks about git"
                ),
                _ => assert_eq!(outcome, PermissionOutcome::Allow, "full access runs git"),
            }
        }
        let refused = [
            "git diff",
            "git status",
            "git log -1",
            "git show HEAD",
            "git branch",
            "ls && git status",
            "ls -la; rm -rf x",
            "ls; rm -rf x",
            "cat src/lib.rs; git status",
            "find . -delete",
            "find . -name a.rs -exec git status \\;",
            "echo x > src/lib.rs",
            "cargo test && git status",
            "cargo test 2>&1 | tail",
            "cargo test > out.txt",
            "cargo test $(git status)",
            "cargo test *",
            "cargo test-x",
            "cargo run",
            "RUSTC_WRAPPER=./x cargo test",
            "cargo test",
            "cargo test -p runtime --lib -- --exact a::b",
            "cargo check --all-targets",
            "cargo clippy --all-targets -- -D warnings",
            "cargo fmt --all -- --check",
            "cargo build -p runtime",
            "cargo metadata --format-version 1 --no-deps",
            "cargo test --config build.rustc-wrapper=./x",
            "cargo check --config 'build.rustc=\"/usr/bin/git\"'",
            "cargo fmt",
            "cargo clippy --fix --allow-dirty --allow-staged",
        ];
        let allowed = [
            "ls -la",
            "cat src/lib.rs",
            "rg -n 'fn main' src",
            "grep -n foo src/lib.rs",
            "head -n 5 src/lib.rs",
            "ls && cat src/lib.rs",
        ];

        for base in [
            PermissionMode::WorkspaceWrite,
            PermissionMode::DangerFullAccess,
            PermissionMode::ReadOnly,
        ] {
            let mut policy = PermissionPolicy::new(base)
                .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
                .with_tool_requirement("write_file", PermissionMode::WorkspaceWrite)
                .with_tool_requirement("edit_file", PermissionMode::WorkspaceWrite);
            let saved = policy.begin_phase_clamp(PermissionMode::ReadOnly);
            let mut asked = Asked::default();
            let mut ran = Vec::new();
            let mut misworded = Vec::new();
            for command in refused {
                match policy.authorize("bash", &bash(command), Some(&mut asked)) {
                    PermissionOutcome::Allow => ran.push(command),
                    PermissionOutcome::Deny { reason } => {
                        if !reason.contains("architect PLAN/VERIFY phase")
                            || !reason.contains("do not ask the user to change permissions")
                            || reason.contains("/permissions")
                            || reason.contains("--permission-mode")
                        {
                            misworded.push((command, reason));
                        }
                    }
                }
            }
            assert!(ran.is_empty(), "a {base:?} session's read-only phase ran these unasked: {ran:?}");
            assert!(asked.0.is_empty(), "a {base:?} session's read-only phase asked about {:?}", asked.0);
            assert!(
                misworded.is_empty(),
                "a {base:?} session's read-only phase refused without naming the phase, or sent the model to change permissions: {misworded:#?}"
            );
            let stopped: Vec<&str> = allowed
                .into_iter()
                .filter(|command| {
                    policy.authorize("bash", &bash(command), Some(&mut asked)) != PermissionOutcome::Allow
                })
                .collect();
            assert!(
                stopped.is_empty() && asked.0.is_empty(),
                "a {base:?} session's read-only phase stopped {stopped:?} and asked about {:?}",
                asked.0
            );
            for tool in ["write_file", "edit_file"] {
                assert!(
                    matches!(
                        policy.authorize(tool, r#"{"path":"a.rs","content":"x"}"#, None),
                        PermissionOutcome::Deny { .. }
                    ),
                    "{tool} must stay denied during the read-only phase"
                );
            }
            // After the phase the session's own mode decides, in its own words.
            policy.end_phase_clamp(saved);
            own_mode_decides(base, &policy);
        }
    }

    /// A refusal of the PLAN/VERIFY phase still names the phase when the model
    /// repeats its class in the same turn (t-132606). The turn loop folds a
    /// repeated refusal to one line, and that line ended "…or ask the user to
    /// change it" whatever had refused the call: from the second read the
    /// phase refuses (`git diff`, then `cargo test`), the second write and
    /// the second delegation (`Agent`), in every session mode — and, since
    /// fc85d6c06, in a turn an unattended `/goal` or `/loop` holds read-only,
    /// whose repeat used to keep the hold's words. The person's lines from the
    /// phase name it and never `/permissions`, which lifts nothing there.
    #[allow(clippy::too_many_lines)] // one turn per session setup, read for the model and the person
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_repeated_phase_refusal_keeps_naming_the_phase_in_every_session_and_held_turn() {
        use std::future::Future;
        use std::pin::Pin;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use crate::conversation::{
            ApiRequest, AssistantEvent, AsyncApiClient, RuntimeError, StaticToolExecutor,
        };
        use crate::permission::{
            PermissionDecision as AsyncPermissionDecision, PermissionError,
            PermissionRequest as AsyncPermissionRequest,
        };
        use crate::permissions::ReadOnlyHold;
        use crate::session::Session;

        // Each class twice, with a different input each time: the second of
        // each is the repeat the loop folds. The last field is the words the
        // first refusal names the phase with — a blocked delegation's own.
        const CALLS: [(&str, &str, &str, &str); 6] = [
            ("git-diff", "bash", r#"{"command":"git diff"}"#, "architect PLAN/VERIFY phase"),
            ("write-a", "write_file", r#"{"path":"a.rs","content":"a"}"#, "architect PLAN/VERIFY phase"),
            (
                "agent-a",
                "Agent",
                r#"{"description":"look","prompt":"look around"}"#,
                "this is a phase restriction, NOT the session permission mode",
            ),
            ("cargo-test", "bash", r#"{"command":"cargo test"}"#, ""),
            ("write-b", "write_file", r#"{"path":"b.rs","content":"b"}"#, ""),
            ("agent-b", "Agent", r#"{"description":"look","prompt":"look elsewhere"}"#, ""),
        ];
        const REPEATS: [&str; 3] = ["cargo-test", "write-b", "agent-b"];

        struct NoopApiClient;
        impl ApiClient for NoopApiClient {
            fn stream(&mut self, _request: ApiRequest) -> Result<Vec<AssistantEvent>, RuntimeError> {
                unreachable!("the turn streams on the async client")
            }
        }
        // The turn's model: every call at once, then a plain answer.
        struct CallsTwice {
            requests: AtomicUsize,
        }
        impl AsyncApiClient for CallsTwice {
            fn stream_async<'a>(
                &'a self,
                _request: ApiRequest,
                _render_tx: mpsc::Sender<RenderBlock>,
                _text_block_id: crate::message_stream::types::BlockId,
            ) -> Pin<Box<dyn Future<Output = Result<Vec<AssistantEvent>, RuntimeError>> + Send + 'a>>
            {
                let request = self.requests.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    Ok(if request == 0 {
                        CALLS
                            .iter()
                            .map(|(id, name, input, _)| AssistantEvent::ToolUse {
                                id: (*id).to_string(),
                                name: (*name).to_string(),
                                input: (*input).to_string(),
                            })
                            .chain([AssistantEvent::MessageStop])
                            .collect::<Vec<_>>()
                    } else {
                        vec![
                            AssistantEvent::TextDelta("read what I could".to_string()),
                            AssistantEvent::MessageStop,
                        ]
                    })
                })
            }
        }
        struct DenyAsyncPrompter;
        impl AsyncPermissionPrompter for DenyAsyncPrompter {
            fn decide<'a>(
                &'a self,
                _request: AsyncPermissionRequest,
            ) -> Pin<
                Box<dyn Future<Output = Result<AsyncPermissionDecision, PermissionError>> + Send + 'a>,
            > {
                Box::pin(async { Ok(AsyncPermissionDecision::Deny) })
            }
        }

        let setups = [
            (PermissionMode::ReadOnly, None),
            (PermissionMode::WorkspaceWrite, None),
            (PermissionMode::DangerFullAccess, None),
            (PermissionMode::Prompt, None),
            (PermissionMode::Allow, None),
            (PermissionMode::WorkspaceWrite, Some(ReadOnlyHold::RunWithoutAllowWrites)),
            (PermissionMode::WorkspaceWrite, Some(ReadOnlyHold::GoalPlanTurn)),
        ];
        let mut unfolded = Vec::new();
        let mut misworded = Vec::new();
        let mut person_lines = Vec::new();
        let mut misled_person = Vec::new();
        for (base, hold) in setups {
            let place = format!("{base:?} session, hold {hold:?}");
            let mut runtime = ConversationRuntime::new(
                Session::new(),
                NoopApiClient,
                StaticToolExecutor::new(),
                PermissionPolicy::new(base)
                    .with_tool_requirement("bash", PermissionMode::DangerFullAccess)
                    .with_tool_requirement("write_file", PermissionMode::WorkspaceWrite)
                    .with_tool_requirement("Agent", PermissionMode::ReadOnly),
                vec!["system".to_string()],
            )
            .with_async_api_client(Arc::new(CallsTwice {
                requests: AtomicUsize::new(0),
            }));
            let held = hold.map(|hold| runtime.begin_read_only_hold(hold));
            let clamped = runtime.permission_policy.begin_phase_clamp(PermissionMode::ReadOnly);
            let blocked = runtime.permission_policy.begin_phase_tool_block(DELEGATION_TOOLS);
            let (render_tx, mut render_rx) = mpsc::channel(1024);
            runtime
                .run_turn_streaming_with_images(
                    "inspect the change",
                    Vec::new(),
                    render_tx,
                    Arc::new(DenyAsyncPrompter),
                )
                .await
                .unwrap_or_else(|error| panic!("{place}: the turn ends: {error:?}"));
            runtime.permission_policy.end_phase_tool_block(blocked);
            runtime.permission_policy.end_phase_clamp(clamped);
            if let Some(saved) = held {
                runtime.end_read_only_hold(saved);
            }
            assert_eq!(runtime.permission_policy.active_mode(), base, "{place}: mode restored");

            // What the model read for each refused call.
            for (id, _, _, first_names) in CALLS {
                let output = runtime
                    .session
                    .messages
                    .iter()
                    .flat_map(|message| message.blocks.iter())
                    .find_map(|block| match block {
                        ContentBlock::ToolResult {
                            tool_use_id,
                            output,
                            is_error: true,
                            ..
                        } if tool_use_id == id => Some(output.clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("{place}: `{id}` was refused"));
                let repeat = REPEATS.contains(&id);
                if repeat != output.contains("same permission class") {
                    unfolded.push(format!("{place}: {id}: {output}"));
                }
                // A repeat names the phase and what not to do, as the
                // first refusal of a read or a write does.
                let names_the_phase = if repeat {
                    output.contains("architect PLAN/VERIFY phase")
                        && output.contains("do not ask the user to change permissions")
                } else {
                    output.contains(first_names)
                };
                if !names_the_phase
                    || output.contains("ask the user to change it")
                    || output.contains("ask the user to escalate")
                    || output.contains("/permissions")
                    || output.contains("--permission-mode")
                {
                    misworded.push(format!("{place}: {id}: {output}"));
                }
            }

            // What the person saw from the turn.
            while let Ok(block) = render_rx.try_recv() {
                if let RenderBlock::System { level, text, .. } = block {
                    if text.contains("/permissions")
                        || (text.contains("skipped") && !text.contains("PLAN/VERIFY phase"))
                    {
                        misled_person.push(format!("{place}: {level:?} {text}"));
                    }
                    person_lines.push((level, text));
                }
            }
        }
        // One assertion, so a failure prints every list at once.
        assert!(
            unfolded.is_empty() && misworded.is_empty() && misled_person.is_empty(),
            "the loop did not fold exactly the repeats: {unfolded:#?}\n\
             these phase refusals lost the phase, or sent the model to change permissions: {misworded:#?}\n\
             these lines from a phase sent the person to /permissions or did not name the phase: {misled_person:#?}"
        );
        // Each turn showed its first skip and each blocked delegation.
        let skip = format!(
            "read-only PLAN/VERIFY phase skipped '{}' (needs danger-full-access) \u{00b7} the phase only reads",
            core_types::tool_names::wire_tool_name("bash")
        );
        let skips = person_lines
            .iter()
            .filter(|(level, text)| *level == SystemLevel::Info && *text == skip)
            .count();
        assert_eq!(skips, setups.len(), "one quiet skip line per turn: {person_lines:#?}");
        let delegations = person_lines
            .iter()
            .filter(|(level, text)| {
                *level == SystemLevel::Warn
                    && text.starts_with("denied 'Agent': tool 'Agent' is unavailable during this architect phase")
            })
            .count();
        assert_eq!(delegations, 2 * setups.len(), "each blocked delegation is shown: {person_lines:#?}");
    }

    /// `changed_files_snapshot` spawns a blocking `git diff`, and the Stop loop
    /// asks for it on the host `select!` task that also draws the screen: run
    /// there it froze the spinner and the stream mid-turn on a large or
    /// index-locked working tree. The async wrapper runs it off-thread via
    /// `spawn_blocking`. Loop liveness cannot be asserted in this shared unit
    /// binary (other tests mutate the global cwd, racing the subprocess), so
    /// here we confirm the helper still returns and never panics when driven on
    /// the runtime: a cancelled blocking task degrades to an empty snapshot
    /// rather than propagating into the turn loop.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn changed_files_snapshot_async_runs_on_blocking_pool() {
        // Whatever the ambient repo state, the call must resolve to a Vec (never
        // hang, never panic) when awaited from the async context.
        let _snapshot: Vec<String> = changed_files_snapshot_async().await;
    }
}
