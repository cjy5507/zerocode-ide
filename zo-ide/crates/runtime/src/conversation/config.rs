//! Runtime configuration, builders, and simple accessors for
//! [`ConversationRuntime`] — installation setters, permission/session accessors,
//! compaction thresholds, and the lifecycle/tool hook runners. Split out of
//! `mod.rs` so the turn loops there read as orchestration. Behaviour-preserving:
//! these were `ConversationRuntime` methods, now `pub(super)` where the loops in
//! `mod.rs` (and siblings/tests) still reach the private ones.

use std::sync::Arc;

use serde_json::{json, Value};
use telemetry::SessionTracer;

use crate::hooks::HookProgressEvent;

use super::{
    auto_compaction_threshold_from_env_or_policy, estimate_session_tokens,
    is_long_running, lifecycle_hook_outcome, precompaction_threshold_from_policy, trace_attrs,
    AgentNotification,
    AgentNotificationInbox, ApiClient, AsyncApiClient, CompactionConfig, CompactionResult, ConcurrentDispatchFn, ContextPolicy, ConversationRuntime,
    HookAbortSignal, HookEvent, HookProgressReporter, HookRunResult, LongRunningPredicate,
    MemoryRetriever, PermissionMode, PermissionPolicy, RuntimeError, Session, SteeringQueue,
    TemporaryAllowGrant, ToolExecutor, UsageTracker,
};
use super::tool::ToldCall;
use crate::tool_cancel::ToolCancelSignal;

impl<C, T> ConversationRuntime<C, T>
where
    C: ApiClient,
    T: ToolExecutor,
{
    /// Cloneable handle to the mid-turn steering queue. The TUI command pump
    /// pushes user-typed steering messages here while a streaming turn is in
    /// flight; the turn drains them at each tool-result boundary. Pushing when
    /// no turn is active is harmless — the next turn drains them on its first
    /// tool-result step.
    #[must_use]
    pub fn steering_handle(&self) -> SteeringQueue {
        Arc::clone(&self.steering)
    }

    /// Delivery handle for host notices sent while a turn runs.
    #[must_use]
    pub fn window_notices(&self) -> super::WindowNotices {
        self.window_notices.clone()
    }

    /// Keep the frontend's notice handle when rebuilding a live runtime.
    pub fn set_window_notices(&mut self, notices: super::WindowNotices) {
        self.window_notices = notices;
    }

    /// Replace the runtime's steering queue with a caller-provided one, so a
    /// host can hold the delivery handle BEFORE the runtime exists (and
    /// therefore before [`Self::steering_handle`] could be called). The
    /// sub-agent spawn path registers the queue in a parent-side registry at
    /// spawn time and builds the runtime on a detached thread later; without
    /// this seam a `SendMessage` racing that thread start would have nowhere
    /// to deliver.
    #[must_use]
    pub fn with_steering_queue(mut self, queue: SteeringQueue) -> Self {
        self.steering = queue;
        self
    }

    /// Be told each time a boundary drains steering — the fact a `SendMessage`
    /// receipt turns on. The observer runs on the turn's thread with the
    /// drained texts; it must be cheap and must not touch the queue.
    #[must_use]
    pub fn with_steering_observer(mut self, observer: super::SteeringObserver) -> Self {
        self.steering_observer = Some(observer);
        self
    }

    /// Install (or clear with `None`) the observer told each model switch —
    /// the quota and refusal fallbacks, the overload demotion, a deep-gate
    /// leg's client swap (see [`super::ModelSwitch`]). The host sets-or-clears
    /// it on every turn entry, like the deep clients, so an observer built
    /// for one turn's shadow inputs cannot outlive them. The observer runs on
    /// the turn's thread at the moment of the switch; it must be cheap and
    /// must never fail the turn.
    pub fn set_switch_observer(&mut self, observer: Option<super::SwitchObserver>) {
        self.switch_observer = observer;
    }

    /// Take all pending steering messages, leaving the queue empty (FIFO). A
    /// poisoned lock degrades to "no steering this step" rather than panicking
    /// the turn.
    pub(super) fn drain_steering(&self) -> Vec<String> {
        let drained = self
            .steering
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default();
        if !drained.is_empty() {
            if let Some(observer) = self.steering_observer.as_ref() {
                observer(&drained);
            }
        }
        drained
    }

    /// Fold already-drained steering into the settled tail of the session,
    /// using the same wire shape both existing boundary folds use.
    ///
    /// Two shapes, picked by the role of the last *settled* message:
    ///
    /// * `User` / `Tool` — append the steering as extra `Text` blocks on that
    ///   message. Tool-result messages lower to wire role `user`, so a
    ///   separate user message would be two consecutive user turns; appending
    ///   keeps one valid turn (the judgement recorded at the sync tool-result
    ///   boundary in `mod.rs`, mirrored by the streaming boundary).
    /// * anything else — push a fresh user message. `Assistant` is the
    ///   text-only-boundary case. `System` is the persisted reminder message
    ///   [`Self::absorb_wire_reminders_into_session`] leaves as the tail of an
    ///   in-flight request: appending into it would both bury a user
    ///   instruction inside a host-authored reminder message and break that
    ///   function's dedupe (it matches on exact block equality), so the steer
    ///   gets its own message — the shape the reminder absorb itself already
    ///   puts on the wire after a tool-result message.
    ///
    /// Callers own the transcript echo; this only touches the session.
    pub(super) fn fold_steering_into_settled_tail(
        &mut self,
        steers: &[String],
    ) -> Result<(), RuntimeError> {
        if steers.is_empty() {
            return Ok(());
        }
        // Scan backward past any trailing `System` wire-reminder messages so
        // steering still lands on the latest settled `User`/`Tool` message
        // (preserving reminder dedupe and keeping `newest_tool_run_start` valid).
        let append_idx = self
            .session
            .messages
            .iter()
            .rposition(|message| message.role != crate::session::MessageRole::System)
            .filter(|&idx| {
                matches!(
                    self.session.messages[idx].role,
                    crate::session::MessageRole::User | crate::session::MessageRole::Tool
                )
            });
        if let Some(idx) = append_idx {
            let messages = Arc::make_mut(&mut self.session.messages);
            if let Some(target) = messages.get_mut(idx) {
                for steer in steers {
                    target.blocks.push(crate::ContentBlock::Text {
                        text: super::steering_message(steer),
                    });
                }
            }
            self.publish_folded_tail();
            return Ok(());
        }
        let mut text = String::new();
        for steer in steers {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&super::steering_message(steer));
        }
        self.session
            .push_user_text(text)
            .map_err(|error| RuntimeError::new(error.to_string()))
    }

    /// Put a fold into the settled tail on disk before the model reads it.
    ///
    /// Every mid-turn fold — steering, a background agent's result, a stall
    /// notice, the batching nudge — edits the tool-result message whose line
    /// `push_message` already appended, so the append stream never carries it.
    /// Only a full snapshot does, and waiting for the turn-end one left the
    /// person's words in memory alone for the rest of the turn: a process that
    /// died before the turn ended resumed without them (t-11457). Each fold is
    /// published here, as that same guarded snapshot.
    ///
    /// A failed write does not stop the turn — the model already has the words
    /// in memory — and it leaves the transcript marked dirty, so the host's
    /// turn-end persist tries again and reports it.
    ///
    /// An isolated VERIFY leg's transcript is not the session's: written
    /// whole, it was the file, with the main conversation gone from it, and
    /// after a cleaned retry a tool's result without its call at its head. A
    /// fold there is only marked; the next persist writes the transcript the
    /// leg is put back into (t-167947).
    pub(super) fn publish_folded_tail(&self) {
        if self.turn_notices_withheld {
            self.session.mark_transcript_dirty();
            return;
        }
        let _ = self.session.publish_transcript_rewrite();
    }

    /// Cloneable handle to the mid-turn agent-notification inbox. The host's
    /// agent-completion consumer stages finished background agents here while a
    /// turn is in flight; the turn drains them at each tool-result boundary
    /// (same seam as steering) so the main model keeps working through agent
    /// completions instead of ending its turn to receive them. Whatever the
    /// turn never reached a boundary to fold stays in the inbox — an
    /// interactive host drains the leftovers after the turn and re-queues them
    /// as follow-up turns, keeping delivery exactly-once. A headless run
    /// (`--plain`) has no such consumer: what is left when it exits is not
    /// told.
    #[must_use]
    pub fn agent_notification_inbox(&self) -> AgentNotificationInbox {
        Arc::clone(&self.agent_notifications)
    }

    /// Take all pending mid-turn agent notifications, leaving the inbox empty
    /// (FIFO). A poisoned lock degrades to "no notifications this step" rather
    /// than panicking the turn.
    ///
    /// An isolated VERIFY leg takes them like any turn and folds them into its
    /// tool result, and it keeps what it folded ([`Self::leg_notifications`]):
    /// a leg that joins carries them into the transcript, and one that joins
    /// nothing — its cleaned retry discarded it, or its transcript was put
    /// back to empty whole — puts them back at the head of the inbox, for the
    /// main turn's next boundary or the host as above (t-167947).
    pub(super) fn drain_agent_notifications(&self) -> Vec<AgentNotification> {
        self.agent_notifications
            .lock()
            .map(|mut inbox| std::mem::take(&mut *inbox))
            .unwrap_or_default()
    }

    /// Borrow the underlying [`ApiClient`]. Used by the L7c TUI bridge
    /// to clone the live HTTP client when constructing an
    /// [`AsyncApiClient`] adapter for streaming turns.
    #[must_use]
    pub fn api_client(&self) -> &C {
        &self.api_client
    }

    pub fn api_client_mut(&mut self) -> &mut C {
        &mut self.api_client
    }

    /// Install an [`AsyncApiClient`] that drives `run_turn_streaming`'s
    /// upstream request instead of the synchronous
    /// [`ApiClient::stream`]. The synchronous `run_turn` path is
    /// unaffected.
    pub fn set_async_api_client(&mut self, client: Arc<dyn AsyncApiClient>) {
        self.async_api_client = Some(client);
    }

    /// Install (or clear with `None`) one cross-model verifier client used by
    /// the deep gate's VERIFY sub-turns. This compatibility setter installs a
    /// single-entry ranked list; new hosts should use
    /// [`Self::set_deep_verify_candidates`].
    pub fn set_deep_verify_client(&mut self, client: Option<(Arc<dyn AsyncApiClient>, String)>) {
        self.deep_verify_candidates = client.into_iter().collect();
    }

    /// The first cross-model VERIFY client model currently installed by the
    /// host, or `None` when VERIFY remains native.
    #[must_use]
    pub fn deep_verify_model(&self) -> Option<&str> {
        self.deep_verify_candidates
            .first()
            .map(|(_, model)| model.as_str())
    }

    /// Install (or clear with an empty list) the ordered cross-model VERIFY
    /// candidate clients used by the deep gate, top-ranked first. The deep
    /// gate walks this list so a hard-rate-limited candidate can fail over to
    /// the next different-provider candidate. The host rebuilds the list from
    /// Smart Router ranking on every turn entry, so no fallback model is
    /// hardcoded and stale rankings cannot survive a model switch. An empty
    /// list runs VERIFY on the native main client, the pre-feature behavior.
    pub fn set_deep_verify_candidates(
        &mut self,
        candidates: Vec<(Arc<dyn AsyncApiClient>, String)>,
    ) {
        self.deep_verify_candidates = candidates;
    }

    /// Enforce the Architect invariant that PLAN and VERIFY never fall back to
    /// a non-deep native session model. Set-or-cleared on every turn entry.
    pub fn set_deep_tier_only(&mut self, required: bool) {
        self.deep_tier_only = required;
    }

    /// Whether PLAN/VERIFY are currently restricted to the deep-tier pool.
    #[must_use]
    pub fn deep_tier_only(&self) -> bool {
        self.deep_tier_only
    }

    /// Install the ordered Architect PLAN/VERIFY membership pool resolved by
    /// the host from merged smart settings. Set on every turn entry alongside
    /// [`Self::set_deep_tier_only`].
    pub fn set_deep_tier_models(&mut self, models: Vec<String>) {
        self.deep_tier_models = models;
    }

    /// The ordered PLAN/VERIFY membership pool installed by the host.
    #[must_use]
    pub fn deep_tier_models(&self) -> &[String] {
        &self.deep_tier_models
    }

    /// Install (or clear with `None`) the per-turn Architect execution
    /// contract for a `smart.policy=architect` implementation-shaped turn
    /// whose session main model is reserved for plan/verify duty. Its optional
    /// implementer client records whether the implementer swap armed for this
    /// turn; plan-first promotion and edit-gate metadata remain installed when
    /// EXEC stays native. The host
    /// sets-or-clears this on every turn entry (like
    /// [`Self::set_deep_verify_candidates`]) so a contract can never outlive
    /// its turn. `None` keeps every leg on the native client.
    pub fn set_exec_contract(&mut self, contract: Option<super::deep_gate::ExecContract>) {
        self.exec_contract = contract;
    }

    /// The installed per-turn Architect execution contract, if any.
    #[must_use]
    pub fn exec_contract(&self) -> Option<&super::deep_gate::ExecContract> {
        self.exec_contract.as_ref()
    }

    /// Arm (or clear) the per-turn Architect edit gate. The host arms it only
    /// when [`Self::set_exec_contract`] installs a live implementer swap; the
    /// deep gate clears it mid-turn when failure escalation hands
    /// implementation back to the native model.
    pub fn set_reserved_edit_gate(&mut self, armed: bool) {
        self.reserved_edit_gate = armed;
    }


    /// Set (or clear with `None`) the reasoning-effort floor applied to outgoing
    /// requests via `ApiRequest::effort_override`. A floor, not an override:
    /// the client uses `max(this, its configured budget)`, so it can only raise
    /// effort. The deep-gate uses this to power up a stalled hard task and
    /// clears it when the deep turn ends. See `Self::effort_override`.
    pub fn set_effort_override(&mut self, budget_tokens: Option<u32>) {
        self.effort_override = budget_tokens;
    }


    pub fn set_memory_retriever(
        &mut self,
        retriever: Option<Arc<dyn MemoryRetriever + Send + Sync>>,
    ) {
        self.memory_retriever = retriever;
    }

    pub fn set_user_preference_source(&mut self, source: Option<Arc<crate::memory::user_preferences::UserPreferenceSource>>) {
        let prefix = crate::memory::user_preferences::PREFERENCE_REMINDER_PREFIX;
        let prior = self.session.messages.iter().any(|message| {
            message.role == crate::session::MessageRole::System && message.blocks.iter().any(|block| {
                matches!(block, crate::ContentBlock::Text { text, .. } if text.contains(prefix))
            })
        });
        self.replace_transient_system_reminder_by_prefix(prefix, None);
        if let Some(source) = &source {
            if prior { source.note_prior_context(); }
        } else if prior {
            self.replace_transient_system_reminder_by_prefix(prefix, Some(&format!(
                "{prefix} Saved preferences are disabled for this session. Do not apply an earlier saved-preference snapshot; follow the current user request."
            )));
        }
        self.user_preference_source = source;
    }

    /// Seat something beside recall that sees every recall's query and hits
    /// after recall settles and answers with the order the turn reads.
    pub fn set_recall_seat(&mut self, seat: Option<Arc<dyn crate::RecallSeat>>) {
        self.recall_seat = seat;
    }

    /// Seat something beside full compaction that is asked which tool
    /// results the summary still needs — and, in the modes that act,
    /// answered by taking the rest out of the summary's input.
    pub fn set_compaction_seat(&mut self, seat: Option<Arc<dyn crate::CompactionSeat>>) {
        self.compaction_seat = seat;
    }

    /// Seat something beside the edit tools that is asked about every patch
    /// they write, after the write and before the model reads the result —
    /// and, in the modes that act, answered by one line added to that result.
    pub fn set_patch_review_seat(&mut self, seat: Option<Arc<dyn crate::PatchReviewSeat>>) {
        self.patch_review_seat = seat;
    }

    /// Seat the two tool guards (t-6348): handed every shell command before it
    /// runs and every text a file read, a web tool, the window's browser or an
    /// MCP tool hands back before the model reads it. They record in shadow;
    /// in the modes that act, one line — and a fence around a text read as an
    /// order to the agent — joins the result the model reads.
    pub fn set_tool_guard_seat(&mut self, seat: Option<Arc<dyn crate::ToolGuardSeat>>) {
        self.tool_guard_seat = seat;
    }

    /// Seat a file-pick judgment beside each public user turn. It records in
    /// shadow and gives the agent a hint only when the mode acts.
    pub fn set_file_pick_seat(&mut self, seat: Option<Arc<dyn crate::FilePickSeat>>) {
        self.file_pick_seat = seat;
    }

    pub fn set_skill_suggestion_seat(
        &mut self,
        seat: Option<Arc<dyn crate::skill_rank::SkillSuggestionSeat>>,
    ) {
        self.skill_suggestion_seat = seat;
    }

    pub fn set_auto_compaction_enabled(&mut self, enabled: bool) {
        self.auto_compaction_enabled = enabled;
        if !enabled {
            self.state_distill_deferred_precompaction = false;
        }
    }

    /// Builder-style variant of [`Self::set_async_api_client`].
    #[must_use]
    pub fn with_async_api_client(mut self, client: Arc<dyn AsyncApiClient>) -> Self {
        self.async_api_client = Some(client);
        self
    }

    #[must_use]
    pub fn with_max_iterations(mut self, max_iterations: usize) -> Self {
        self.max_iterations = max_iterations;
        self
    }

    /// Cap the agentic loop in place, for callers that hold an already-built
    /// runtime (e.g. the headless `-p` path wiring `--max-turns`) rather than
    /// the consuming builder. `usize::MAX` (the default) leaves it unbounded.
    pub fn set_max_iterations(&mut self, max_iterations: usize) {
        self.max_iterations = max_iterations;
    }

    /// Set a wall-clock deadline for the turn. Once passed, the agentic loop stops
    /// at the next iteration boundary with a "time budget" error instead of
    /// running on. Used to bound spawned sub-agents (the foreground turn leaves it
    /// unset, i.e. unbounded). Cooperative: a single in-flight provider stream
    /// still completes before the check, so the bound is to the nearest iteration.
    pub fn set_deadline(&mut self, deadline: std::time::Instant) {
        self.deadline = Some(deadline);
    }

    /// Clear any wall-clock deadline, restoring unbounded (foreground) behavior.
    /// The interactive host calls this when the turn wall-clock breaker is
    /// disabled (budget `0`) so a stale deadline from a prior turn can't fire.
    pub fn clear_deadline(&mut self) {
        self.deadline = None;
    }

    /// Set (or clear) the progress-gated deadline-extension policy: when the
    /// deadline passes but the turn shows fresh objective progress (new
    /// successful edit/write/plan tool results since the last window), the
    /// deadline is pushed out by the policy's step instead of stopping
    /// mid-work — at most the policy's count when somebody named one, with no
    /// cap when nobody did (then the deadline is a quiet window, and time
    /// inside a running tool call does not count against it). Only the
    /// interactive host sets this — spawned sub-agents keep their deadline as
    /// a wall. Re-set at every turn entry (like [`Self::set_deadline`]) so an
    /// env change takes effect next turn.
    pub fn set_deadline_extension(&mut self, policy: Option<DeadlineExtension>) {
        self.deadline_extension = policy;
    }

    /// Install the host's remaining foreground invocation account. Nested
    /// deep subturns consume this same account; helpers/compaction are separate.
    pub fn set_invocation_limits(&mut self, iterations: Option<usize>, output_tokens: Option<u32>) {
        self.invocation_iterations_remaining = iterations;
        self.invocation_initial_iterations = iterations;
        self.invocation_output_budget = output_tokens.map(|max| (self.usage_tracker.cumulative_usage().output_tokens, max));
    }

    /// Usage consumed by every nested foreground subturn since the host armed
    /// its invocation account, independent of which summary a deep leg returns.
    #[must_use]
    pub fn invocation_usage(&self) -> (Option<usize>, Option<u32>) {
        (self.invocation_initial_iterations.zip(self.invocation_iterations_remaining).map(|(initial, left)| initial.saturating_sub(left)),
         self.invocation_output_budget.map(|(baseline, _)| self.usage_tracker.cumulative_usage().output_tokens.saturating_sub(baseline)))
    }

    pub(super) fn consume_invocation_iteration(&mut self) {
        if let Some(remaining) = &mut self.invocation_iterations_remaining {
            *remaining = remaining.saturating_sub(1);
        }
    }

    /// Set the per-turn cumulative-output-token budget (the cost circuit
    /// breaker). `None` clears it (unbounded). See
    /// `ConversationRuntime::turn_output_token_budget`.
    pub fn set_turn_output_token_budget(&mut self, budget: Option<u32>) {
        self.turn_output_token_budget = budget;
    }

    /// Set the per-turn cumulative full-price-input-token budget (the
    /// cache-miss cost circuit breaker). `None` clears it (unbounded). See
    /// `ConversationRuntime::turn_input_token_budget`.
    pub fn set_turn_input_token_budget(&mut self, budget: Option<u32>) {
        self.turn_input_token_budget = budget;
    }

    pub(super) fn check_sync_turn_cancelled(&mut self, iteration: usize) -> Result<(), RuntimeError> {
        if self.hook_abort_signal.is_aborted() {
            self.record_turn_cancelled(iteration, "turn cancelled by abort signal");
            return Err(RuntimeError::new("agent cancelled"));
        }
        Ok(())
    }

    /// Tag this runtime's hooks with session metadata (`session_id` and
    /// `transcript_path`) so every hook invocation receives standard session
    /// fields.
    pub fn set_hook_session_context(
        &mut self,
        session_id: impl Into<String>,
        transcript_path: Option<std::path::PathBuf>,
    ) {
        self.hook_runner
            .set_session_context(session_id, transcript_path);
    }

    /// Tag this runtime's hooks as belonging to a spawned sub-agent: every
    /// hook payload gains `agent_id`/`agent_type` (CC parity), so user hooks
    /// can distinguish sub-agent tool calls from main-agent ones.
    pub fn set_hook_agent_context(
        &mut self,
        agent_id: impl Into<String>,
        agent_type: impl Into<String>,
    ) {
        self.hook_runner.set_agent_context(agent_id, agent_type);
    }

    /// Apply sub-agent hook isolation (strips main-agent-only events such as
    /// Stop/TurnEnd, `UserPromptSubmit`, SessionStart/End, Task*), set
    /// `agent_id`/`agent_type`, and disable Stop-loop continuation.
    pub fn configure_subagent_hooks(
        &mut self,
        agent_id: impl Into<String>,
        agent_type: impl Into<String>,
    ) {
        self.hook_runner.set_for_subagent();
        self.hook_runner.set_agent_context(agent_id, agent_type);
        self.max_stop_loops = 0;
    }

    /// Cap consecutive `TurnEnd`-hook continuations (the Stop-loop). `0`
    /// disables continuation entirely (the turn always returns after one run).
    pub fn set_max_stop_loops(&mut self, max_stop_loops: usize) {
        self.max_stop_loops = max_stop_loops;
    }

    /// Mark a main session's autonomous turn for the host and the sync loop.
    pub fn set_autonomous_surface(&mut self, autonomous: bool) {
        self.autonomous_surface = autonomous;
    }

    /// Whether this runtime is currently an autonomous surface — see
    /// [`Self::set_autonomous_surface`]. The host reads it on the way into a
    /// turn to decide who is there to stop the turn ([`Attendance`]).
    #[must_use]
    pub fn is_autonomous_surface(&self) -> bool {
        self.autonomous_surface
    }

    /// Let a streaming host disable promise retries without disabling other
    /// turn-end checks. Promise checks are enabled by default.
    pub fn set_streaming_promise_check_enabled(&mut self, enabled: bool) {
        self.streaming_promise_check_enabled = enabled;
    }

    /// Who can stop the turns this runtime runs — see [`Attendance`]. The
    /// host sets it beside the turn budgets, every turn, for the same reason
    /// it re-arms those: a runtime rebuilt for a model or permission switch
    /// starts over as unattended, which is the safe default.
    pub fn set_attendance(&mut self, attendance: Attendance) {
        self.attendance = attendance;
    }

    /// The refusal ladder's switching mode for the turns this runtime runs
    /// ([`ClassifierFallback`]) — the setting, under the launch's declared
    /// mode when there is one. The host sets it every turn, beside the
    /// refusal fallback client.
    pub fn set_classifier_fallback(&mut self, setting: ClassifierFallback) {
        self.classifier_fallback = declared_classifier_fallback().unwrap_or(setting);
    }

    /// Set or clear the session goal (`/goal`). Mirrored into the persisted
    /// session header immediately — goal flips are rare and a crash before the
    /// next message append would otherwise lose the goal a resume should
    /// restore. Also surfaces in the `TurnEnd` hook context (`sessionGoal`)
    /// so Stop-hook gates can judge completion against it.
    pub fn set_session_goal(&mut self, goal: Option<String>) {
        if self.session.session_goal == goal {
            return;
        }
        self.session.session_goal = goal;
        if let Some(path) = self
            .session
            .persistence_path()
            .map(std::path::Path::to_path_buf)
        {
            if let Err(err) = self.session.save_to_path(&path) {
                eprintln!(
                    "[zo] warning: failed to persist session goal to {}: {err}",
                    path.display()
                );
            }
        }
    }

    #[must_use]
    pub fn with_max_tool_calls(mut self, max_tool_calls: usize) -> Self {
        self.max_tool_calls = max_tool_calls;
        self
    }

    /// Cap model-requested tool calls in place. This complements
    /// [`Self::set_max_iterations`]: one iteration can contain many parallel
    /// `tool_use` blocks, so turn budgets need both guards.
    pub fn set_max_tool_calls(&mut self, max_tool_calls: usize) {
        self.max_tool_calls = max_tool_calls;
    }

    pub(super) fn check_tool_call_budget(
        &self,
        used_tool_calls: usize,
        pending_tool_use_count: usize,
    ) -> Result<(), RuntimeError> {
        if pending_tool_use_count > self.max_tool_calls.saturating_sub(used_tool_calls) {
            return Err(RuntimeError::new(format!(
                "conversation loop exceeded the maximum number of tool calls ({})",
                self.max_tool_calls
            )));
        }
        Ok(())
    }
    /// Force the agent to call `tool_name` before the turn ends (workflow 8c).
    /// A schema phase wires `StructuredOutput` here so its result is always a
    /// captured tool input rather than parsed-from-prose text. The forced turn
    /// only fires when the agent did not already call the tool, so a compliant
    /// agent pays no extra request.
    #[must_use]
    pub fn with_structured_output_tool(mut self, tool_name: impl Into<String>) -> Self {
        let tool_name = tool_name.into();
        self.structured_output_tool = (!tool_name.trim().is_empty()).then_some(tool_name);
        self
    }

    #[must_use]
    pub fn with_auto_compaction_input_tokens_threshold(mut self, threshold: u32) -> Self {
        self.auto_compaction_input_tokens_threshold = threshold;
        self
    }

    #[must_use]
    pub fn with_hook_abort_signal(mut self, hook_abort_signal: HookAbortSignal) -> Self {
        self.hook_abort_signal = hook_abort_signal;
        self
    }

    pub fn set_hook_abort_signal(&mut self, hook_abort_signal: HookAbortSignal) {
        self.hook_abort_signal = hook_abort_signal;
    }

    /// Clone this runtime's abort signal (an `Arc`-backed flag). The TUI moves
    /// the whole runtime into a spawned turn task so a heavy synchronous segment
    /// inside the turn cannot starve the render loop; it keeps a clone of this
    /// signal to wind the task down on Ctrl+C (the task polls the flag and drops
    /// the in-flight turn, then hands the runtime back).
    #[must_use]
    pub fn hook_abort_signal(&self) -> HookAbortSignal {
        self.hook_abort_signal.clone()
    }

    pub fn set_tool_cancel_signal(&mut self, tool_cancel_signal: ToolCancelSignal) {
        self.tool_cancel_signal = tool_cancel_signal;
    }

    /// Clone this runtime's per-tool cancel signal. The host keeps a clone so a
    /// single Esc can drop the tool that is executing right now **without**
    /// ending the turn — the turn resumes from the synthetic tool result and
    /// the model picks another approach. Ending the turn is
    /// [`Self::hook_abort_signal`]'s job and stays on Ctrl+C / Esc-Esc.
    #[must_use]
    pub fn tool_cancel_signal(&self) -> ToolCancelSignal {
        self.tool_cancel_signal.clone()
    }


    #[must_use]
    pub fn with_hook_progress_reporter(
        mut self,
        hook_progress_reporter: Box<dyn HookProgressReporter + Send>,
    ) -> Self {
        self.hook_progress_reporter = Some(hook_progress_reporter);
        self
    }

    #[must_use]
    pub fn with_session_tracer(mut self, session_tracer: SessionTracer) -> Self {
        self.session_tracer = Some(session_tracer);
        self
    }

    /// Install a concurrent dispatch function for parallel tool execution.
    /// Concurrency-safe tools (Read, Glob, Grep, etc.) will be executed in
    /// parallel via `spawn_blocking` when multiple such tools appear in a
    /// single assistant turn.
    pub fn set_concurrent_dispatch(&mut self, dispatch: ConcurrentDispatchFn) {
        self.concurrent_dispatch = Some(dispatch);
        self.concurrent_result_dispatch = None;
    }

    pub fn set_concurrent_result_dispatch(&mut self, dispatch: super::ConcurrentResultDispatchFn) {
        self.concurrent_result_dispatch = Some(dispatch);
    }

    /// Register tool names the host considers long-running. Live streaming now
    /// routes every ordinary tool through the blocking-worker dispatch seam, so
    /// this remains as compatibility metadata for hosts/tests that classify
    /// plugin-backed tools separately. Replaces any prior set.
    pub fn set_long_running_tools(&mut self, names: impl IntoIterator<Item = String>) {
        self.long_running_tool_names = names.into_iter().collect();
    }

    /// Install a predicate marking further tools as long-running. Kept for host
    /// compatibility with dynamic MCP/plugin registrations; the live streaming
    /// path no longer depends on this predicate as its only spawn-blocking guard.
    pub fn set_long_running_predicate(&mut self, predicate: LongRunningPredicate) {
        self.long_running_predicate = Some(predicate);
    }

    /// Whether `tool_name` is classified as long-running by legacy metadata.
    // Test seam: live streaming routes every permitted tool through
    // `spawn_blocking` once `ConcurrentDispatchFn` is installed (see
    // `tool::is_long_running` docs), so production no longer consults this
    // projection — the conversation tests assert the retained host-predicate
    // policy through it.
    #[allow(dead_code)]
    pub(super) fn tool_is_long_running(&self, tool_name: &str) -> bool {
        is_long_running(tool_name)
            || self.long_running_tool_names.contains(tool_name)
            || self
                .long_running_predicate
                .as_ref()
                .is_some_and(|predicate| predicate(tool_name))
    }

    /// The pre-tool hooks of a call, told of the call a wrapper carries when
    /// the model called through it ([`ToldCall`]) — and so are the hooks after
    /// the call, below.
    pub(super) fn run_pre_tool_use_hook(&mut self, tool_name: &str, input: &str) -> HookRunResult {
        let told = ToldCall::of(tool_name, input);
        let result = self.hook_runner.run_pre_tool_use_with_context(
            &told.name,
            &told.input,
            Some(&self.hook_abort_signal),
            self.hook_progress_reporter
                .as_mut()
                .map(|r| r.as_mut() as &mut dyn HookProgressReporter),
        );
        told.answered(result)
    }

    pub(super) fn run_post_tool_use_hook(
        &mut self,
        tool_name: &str,
        input: &str,
        output: &str,
        is_error: bool,
    ) -> HookRunResult {
        let told = ToldCall::of(tool_name, input);
        self.hook_runner.run_post_tool_use_with_context(
            &told.name,
            &told.input,
            output,
            is_error,
            Some(&self.hook_abort_signal),
            self.hook_progress_reporter
                .as_mut()
                .map(|r| r.as_mut() as &mut dyn HookProgressReporter),
        )
    }

    pub(super) fn run_post_tool_use_failure_hook(
        &mut self,
        tool_name: &str,
        input: &str,
        output: &str,
    ) -> HookRunResult {
        let told = ToldCall::of(tool_name, input);
        self.hook_runner.run_post_tool_use_failure_with_context(
            &told.name,
            &told.input,
            output,
            Some(&self.hook_abort_signal),
            self.hook_progress_reporter
                .as_mut()
                .map(|r| r.as_mut() as &mut dyn HookProgressReporter),
        )
    }

    /// Async twin of [`Self::run_pre_tool_use_hook`]. Blocking hook work runs
    /// off-task and progress is forwarded live without holding the reporter
    /// borrow across an `.await`; result semantics match the sync path.
    pub(super) async fn run_pre_tool_use_hook_async(
        &mut self,
        tool_name: &str,
        input: &str,
    ) -> HookRunResult {
        let runner = self.hook_runner.clone();
        let abort_signal = self.hook_abort_signal.clone();
        let told = ToldCall::of(tool_name, input);
        let (tool_name, input) = (told.name.to_string(), told.input.to_string());
        let result = self
            .run_hook_off_task(move |mut reporter| {
                runner.run_pre_tool_use_with_context(
                    &tool_name,
                    &input,
                    Some(&abort_signal),
                    Some(&mut reporter),
                )
            })
            .await;
        told.answered(result)
    }

    /// Async twin of [`Self::run_post_tool_use_hook`]; see
    /// [`Self::run_pre_tool_use_hook_async`] for the offload contract.
    pub(super) async fn run_post_tool_use_hook_async(
        &mut self,
        tool_name: &str,
        input: &str,
        output: &str,
        is_error: bool,
    ) -> HookRunResult {
        let runner = self.hook_runner.clone();
        let abort_signal = self.hook_abort_signal.clone();
        let told = ToldCall::of(tool_name, input);
        let (tool_name, input) = (told.name.into_owned(), told.input.into_owned());
        let output = output.to_string();
        self.run_hook_off_task(move |mut reporter| {
            runner.run_post_tool_use_with_context(
                &tool_name,
                &input,
                &output,
                is_error,
                Some(&abort_signal),
                Some(&mut reporter),
            )
        })
        .await
    }

    /// Async twin of [`Self::run_post_tool_use_failure_hook`]; see
    /// [`Self::run_pre_tool_use_hook_async`] for the offload contract.
    pub(super) async fn run_post_tool_use_failure_hook_async(
        &mut self,
        tool_name: &str,
        input: &str,
        output: &str,
    ) -> HookRunResult {
        let runner = self.hook_runner.clone();
        let abort_signal = self.hook_abort_signal.clone();
        let told = ToldCall::of(tool_name, input);
        let (tool_name, input) = (told.name.into_owned(), told.input.into_owned());
        let output = output.to_string();
        self.run_hook_off_task(move |mut reporter| {
            runner.run_post_tool_use_failure_with_context(
                &tool_name,
                &input,
                &output,
                Some(&abort_signal),
                Some(&mut reporter),
            )
        })
        .await
    }

    /// Run one blocking hook closure on a `spawn_blocking` worker, forwarding its
    /// progress events to the live reporter *as they arrive*. Factored out so the
    /// three async hook twins share exactly one offload policy (the
    /// `spawn_blocking` join, the live event forwarding, and the panic mapping)
    /// rather than repeating it.
    ///
    /// `run` receives a [`ChannelHookProgressReporter`] and returns the
    /// `HookRunResult`; every event it emits is sent over an unbounded channel
    /// that this loop drains *while* the worker still runs — so a `Started`
    /// reaches the reporter the moment the hook begins, not only after it exits.
    /// The live reporter borrow is taken per event and never held across an
    /// `.await`, the constraint the sync path could not satisfy. Channel FIFO
    /// preserves event order; a trailing drain flushes any queued events before
    /// returning.
    ///
    /// A worker panic (`JoinError`) maps to [`HookRunResult::failed`], not a
    /// silent allow: the pre-hook path then denies the tool and the post-hook
    /// path marks the result an error, so a crashed hook never bypasses policy.
    async fn run_hook_off_task(
        &mut self,
        run: impl FnOnce(crate::hooks::ChannelHookProgressReporter) -> HookRunResult + Send + 'static,
    ) -> HookRunResult {
        let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut join = tokio::task::spawn_blocking(move || {
            run(crate::hooks::ChannelHookProgressReporter::new(event_tx))
        });

        // Forward events live while the worker runs. `recv()` resolves `None`
        // once the worker drops its sender (i.e. finished), ending the loop.
        loop {
            tokio::select! {
                biased;
                event = event_rx.recv() => match event {
                    Some(event) => self.forward_hook_progress_event(&event),
                    None => break,
                },
                join_result = &mut join => {
                    // Worker finished (or panicked) before the sender closed the
                    // channel; fall through to the trailing drain, then return.
                    return self.finish_off_task(join_result, event_rx);
                }
            }
        }

        self.finish_off_task(join.await, event_rx)
    }

    /// Drain any events still queued after the worker finished (so none are
    /// dropped), then translate the join outcome into a `HookRunResult`: the
    /// worker's own result on success, or a hard failure on panic.
    fn finish_off_task(
        &mut self,
        join_result: Result<HookRunResult, tokio::task::JoinError>,
        mut event_rx: tokio::sync::mpsc::UnboundedReceiver<HookProgressEvent>,
    ) -> HookRunResult {
        while let Ok(event) = event_rx.try_recv() {
            self.forward_hook_progress_event(&event);
        }
        match join_result {
            Ok(result) => result,
            Err(join_error) => {
                HookRunResult::failed(format!("hook worker panicked: {join_error}"))
            }
        }
    }

    /// Forward one hook progress event to the live reporter, taking the borrow
    /// per event so it is never held across an `.await`.
    fn forward_hook_progress_event(&mut self, event: &HookProgressEvent) {
        if let Some(reporter) = self.hook_progress_reporter.as_mut() {
            reporter.on_event(event);
        }
    }

    /// Test seam: drive [`Self::run_hook_off_task`] with a worker that panics,
    /// so a test can assert a `JoinError` maps to a failed (not silently
    /// allowed) `HookRunResult` at the shared off-task boundary.
    #[cfg(test)]
    pub(super) async fn run_hook_off_task_panicking_for_test(&mut self) -> HookRunResult {
        self.run_hook_off_task(|_reporter| panic!("simulated hook worker panic"))
            .await
    }

    /// Compact the session, API-first with a deterministic local fallback.
    ///
    /// `focus` carries an optional `/compact <focus>` directive: when present it
    /// is threaded into the summary system prompt so the API summarizer steers
    /// the retained detail toward what the user asked to keep (and, if the API
    /// round-trip fails, into the local `FocusSummarizer` fallback). Bare
    /// `/compact` passes `None`, leaving the summary path byte-identical.
    #[must_use]
    pub fn compact(&mut self, config: CompactionConfig, focus: Option<&str>) -> CompactionResult {
        self.compact_with_api_fallback(config, focus)
    }

    #[must_use]
    pub fn estimated_tokens(&self) -> usize {
        estimate_session_tokens(&self.session)
    }

    /// Account for an assistant turn completed by a native agent. Its own
    /// tool loop is opaque and must never be replayed as local tool calls.
    pub fn record_native_reply(
        &mut self, message: crate::ConversationMessage,
    ) -> Result<(), core_types::session::SessionError> {
        let usage = message.usage;
        self.session.push_message(message)?;
        if let Some(usage) = usage {
            self.usage_tracker.record(usage);
        }
        Ok(())
    }

    #[must_use]
    pub fn usage(&self) -> &UsageTracker {
        &self.usage_tracker
    }

    #[must_use]
    pub fn context_window(&self) -> u64 {
        self.context_window
    }

    #[must_use]
    pub fn auto_compaction_input_tokens_threshold(&self) -> u32 {
        self.auto_compaction_input_tokens_threshold
    }

    #[must_use]
    pub fn microcompact_input_tokens_threshold(&self) -> u64 {
        self.context_policy
            .microcompact_threshold(self.auto_compaction_window())
    }

    /// The window the compaction tiers use, after the large-window cap or
    /// small-window output reserve. Provider-limit guards use the real window.
    pub(super) fn auto_compaction_window(&self) -> u64 {
        super::compaction::auto_compaction_window_for_model(
            self.context_window,
            self.context_model.as_deref(),
        )
    }

    #[must_use]
    pub fn state_distill_input_tokens_threshold(&self) -> u64 {
        self.context_policy
            .state_distill_threshold(self.auto_compaction_window())
    }

    #[must_use]
    pub fn precompaction_input_tokens_threshold(&self) -> u64 {
        self.precompaction_input_tokens_threshold
    }

    /// Re-derive the context window (and its auto-compaction threshold) after a
    /// live model switch. Both are otherwise fixed at construction, so without
    /// this a `/model` change keeps compacting at the *previous* model's limit:
    /// too early when switching to a larger-window model (e.g. GPT 258k → Opus
    /// 1M would still compact at 219k, ~22% of the real window), or too late
    /// when switching the other way (risking a backend over-full rejection).
    /// Honours an explicit `CLAUDE_CODE_AUTO_COMPACT_INPUT_TOKENS` override
    /// exactly as the constructor does.
    pub fn set_context_window(&mut self, context_window: u64) {
        self.context_window = context_window;
        let compaction_window = self.auto_compaction_window();
        self.auto_compaction_input_tokens_threshold =
            auto_compaction_threshold_from_env_or_policy(compaction_window, self.context_policy);
        self.precompaction_input_tokens_threshold =
            precompaction_threshold_from_policy(compaction_window, self.context_policy);
    }

    /// Re-derive both the context window and model-family cheap-trim policy
    /// after a live model switch. This is deliberately separate from
    /// [`Self::set_context_window`]: a bare number cannot safely identify the
    /// model family, so callers that know the model name must use this seam.
    pub fn set_context_model(&mut self, model: &str) {
        // Hosts may re-apply the selected model at every turn entry. Only a
        // value change is a new model world; an unchanged value must preserve
        // the session-scoped refusal cooldown and its one-shot notice state.
        if self.context_model.as_deref() == Some(model) {
            return;
        }
        self.context_model = Some(model.to_string());
        self.refusal_fallback_model = None;
        self.refusal_turn_hit = false;
        self.refusal_consecutive_turns = 0;
        self.refusal_dry_until = None;
        self.refusal_prearm_notice_pending = false;
        self.refusal_prearm_notice_latched = false;
        self.refusal_context_clean_used = false;
        // A new model world answers its own refusals: what the person agreed
        // to, and which category cooled the old one, were about that model.
        self.refusal_dry_category = None;
        self.surfaced_decline = None;
        self.refusal_switch_consented_for_session = false;
        self.context_policy = ContextPolicy::for_model(Some(model))
            .with_full_compaction_override(self.full_compaction_override_percent);
        // Another model counts the same text differently: what the estimate
        // was measured against no longer holds.
        self.context_estimate_ratio = None;
        self.set_context_window(::api::context_window_for_model(model));
        self.retarget_system_prompt_model(model);
    }

    /// Point the built system prompt's `Model family:` line at `model`.
    ///
    /// Driven from [`Self::set_context_model`] — the single live-switch seam —
    /// so a swap can never leave the prompt telling the model it is the one it
    /// just replaced. Only the environment-context bullet is rewritten, and
    /// that section sits *after* [`crate::SYSTEM_PROMPT_DYNAMIC_BOUNDARY`], so
    /// the static scaffolding and its 1h cache breakpoint are untouched.
    fn retarget_system_prompt_model(&mut self, model: &str) {
        let mut sections = self.system_prompt.to_vec();
        crate::prompt::retarget_prompt_model(&mut sections, model);
        self.system_prompt = Arc::from(sections);
    }

    /// Swap the permission policy in place (live `/permission` or Shift+Tab
    /// cycle). The policy is the only runtime component that depends on the
    /// permission mode, so hosts can switch modes without rebuilding the
    /// runtime — a full rebuild re-spawns LSP/MCP subsystems synchronously and
    /// freezes the TUI event loop for seconds.
    /// Add a rule set to the policy in place — a teammate pane applying the
    /// permission rules its parent's harness carried (t-2513 §2.1), on top
    /// of the mode and tool requirements the session was built with.
    pub fn add_permission_rules(&mut self, rules: &crate::RuntimePermissionRuleConfig) {
        let policy = self.permission_policy.clone().with_permission_rules(rules);
        self.permission_policy = policy;
    }

    pub fn set_permission_policy(&mut self, permission_policy: PermissionPolicy) {
        self.hook_runner
            .set_permission_mode(permission_policy.active_mode().as_str());
        self.permission_policy = permission_policy;
    }

    /// The live active permission mode. A cheap read of the policy's active mode,
    /// used by the session host to install/restore a turn-scoped downgrade (the
    /// unattended `/loop`/`/goal` read-only gate) without rebuilding the runtime.
    #[must_use]
    pub fn active_permission_mode(&self) -> PermissionMode {
        self.permission_policy.active_mode()
    }

    /// Snapshot the live policy for host-scheduled tools. Ask rules remain
    /// denials without a prompter; scheduled execution cannot widen authority.
    #[must_use]
    pub fn host_permission_enforcer(&self) -> crate::permission_enforcer::PermissionEnforcer {
        let mode = match self.permission_policy.active_mode() {
            PermissionMode::Prompt | PermissionMode::Allow => PermissionMode::WorkspaceWrite,
            mode => mode,
        };
        crate::permission_enforcer::PermissionEnforcer::new(self.permission_policy.clone()).with_active_mode(mode)
    }

    /// Swap the active permission mode in place, returning the previous one, so a
    /// host can install a one-turn override and restore it after. Mirrors the
    /// internal `DeepSubturnPermissionGuard` PLAN/VERIFY downgrade.
    /// `authorize_with_context` reads the active mode live on every tool call,
    /// so the override takes effect immediately.
    pub fn set_active_permission_mode(&mut self, mode: PermissionMode) -> PermissionMode {
        self.permission_policy.set_active_mode(mode)
    }

    /// Hold an unattended `/goal` or `/loop` turn read-only for `hold`'s
    /// reason, returning the mode [`Self::end_read_only_hold`] gives back. A
    /// call the hold refuses names the hold and the way past it, not the
    /// session's mode (t-117004).
    pub fn begin_read_only_hold(&mut self, hold: crate::permissions::ReadOnlyHold) -> PermissionMode {
        let saved = self.permission_policy.begin_read_only_hold(hold);
        self.hook_runner
            .set_permission_mode(self.permission_policy.active_mode().as_str());
        saved
    }

    /// Give back the mode [`Self::begin_read_only_hold`] held below.
    pub fn end_read_only_hold(&mut self, saved: PermissionMode) {
        self.permission_policy.end_read_only_hold(saved);
        self.hook_runner
            .set_permission_mode(self.permission_policy.active_mode().as_str());
    }

    /// Add ephemeral allow rules for the duration of a scoped phase, returning an
    /// opaque grant to pass back to [`Self::remove_temporary_permission_allow_rules`].
    /// The unattended automation gate uses this so a forced-read-only loop/goal
    /// turn can still record its proposal into the team inbox (the "propose only"
    /// half of the policy).
    #[must_use]
    pub fn add_temporary_permission_allow_rules(&mut self, specs: &[&str]) -> TemporaryAllowGrant {
        self.permission_policy.add_temporary_allow_rules(specs)
    }

    /// Remove the temporary allow rules recorded in `grant`, restoring the rule
    /// set exactly so a phase grant never leaks past the turn.
    pub fn remove_temporary_permission_allow_rules(&mut self, grant: TemporaryAllowGrant) {
        self.permission_policy.remove_temporary_allow_rules(grant);
    }

    /// Refresh tool→required-mode requirements on the live permission policy
    /// after MCP tools are discovered mid-session, without rebuilding the policy
    /// (which would drop session grants). A read-only MCP tool then keeps its
    /// `ReadOnly` requirement and stays usable inside `ReadOnly` PLAN/VERIFY
    /// sub-turns, while a write-capable MCP tool still requires the higher mode.
    pub fn refresh_tool_requirements(
        &mut self,
        requirements: impl IntoIterator<Item = (String, PermissionMode)>,
    ) {
        self.permission_policy.set_tool_requirements(requirements);
    }

    /// Drain the "always allow" rules the user granted live this session (via
    /// an `AllowAlways` permission decision) so the host can persist them to a
    /// settings file. Empty when none were granted.
    pub fn take_granted_permission_rules(&mut self) -> Vec<String> {
        self.permission_policy.take_newly_granted()
    }

    #[must_use]
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// The system prompt this runtime shows the model, section by section —
    /// after any CLI override and any model retarget, so a reader gets the
    /// prompt as it is, not as it was built. A `fork` sub-agent inherits it
    /// verbatim (t-2875).
    #[must_use]
    pub fn system_prompt(&self) -> &[String] {
        &self.system_prompt
    }

    /// The transient system reminders standing at rest, in wire order.
    ///
    /// Exposed for the fixed-harness accounting (`zo --prompt-input`): the
    /// reminder tail is the one part of the per-request prefix that has no
    /// ceiling of its own today, so it is also the one that can grow without
    /// anybody noticing.
    #[must_use]
    pub fn transient_reminders(&self) -> &[String] {
        &self.transient_reminders
    }

    pub fn fire_lifecycle_hook(&self, event: HookEvent, context: &Value) {
        let _ = self.run_lifecycle_hook(event, context);
    }

    /// Fire `SessionStart` hooks and stage any returned `additionalContext` to
    /// be installed on the session's next turn entry as a bounded low-trust
    /// `<system-reminder>`.
    pub fn fire_session_start_hook(&self, context: &Value) {
        let result = self.run_lifecycle_hook(HookEvent::SessionStart, context);
        if result.is_denied() || result.is_failed() || result.is_cancelled() {
            return;
        }
        if let Some(reminder) = super::reminders::build_session_start_hook_context_reminder(
            result.additional_context_messages(),
        ) {
            if let Ok(mut pending) = self.pending_session_start_hook_context.lock() {
                *pending = Some(reminder);
            }
        }
    }

    pub(super) fn apply_pending_session_start_hook_context(&mut self) {
        let pending = self
            .pending_session_start_hook_context
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        if let Some(reminder) = pending {
            self.replace_transient_system_reminder_by_prefix(
                super::reminders::SESSION_START_HOOK_CONTEXT_REMINDER_PREFIX,
                Some(&reminder),
            );
        }
    }

    /// Fire `CwdChanged` / `FileChanged` / `TaskCreated` / `TaskCompleted`
    /// from the one seam both turn loops share.
    ///
    /// These events exist so something OUTSIDE the process can follow a long
    /// autonomous run by being told, instead of by polling a transcript. That
    /// only works if they fire from a place that sees every batch — which is
    /// why they live here together and not scattered across tools.
    pub(super) fn fire_post_batch_lifecycle_hooks(&mut self) {
        for (event, context) in self.collect_post_batch_lifecycle_hooks() {
            self.fire_lifecycle_hook(event, &context);
        }
    }

    pub(super) async fn fire_post_batch_lifecycle_hooks_async(&mut self) {
        for (event, context) in self.collect_post_batch_lifecycle_hooks() {
            let _ = self.run_lifecycle_hook_async(event, &context).await;
        }
    }

    fn collect_post_batch_lifecycle_hooks(&mut self) -> Vec<(HookEvent, Value)> {
        let mut events = Vec::new();
        if let Ok(current) = std::env::current_dir() {
            if let Some(context) = self.take_cwd_changed_context(&current) {
                events.push((HookEvent::CwdChanged, context));
            }
        }
        events.extend(self.take_file_changed_contexts());
        events.extend(self.take_todo_lifecycle_contexts());
        events
    }

    /// Fire `FileChanged` once per file this batch's results say was written.
    ///
    /// Reads the batch's own new transcript tail through
    /// [`crate::edited_file_paths`] — the same tolerant extractor the durable
    /// turn trace and the post-compaction reminder already trust — rather than
    /// asking each tool to announce itself. A hand-kept list of "tools that
    /// write files" is a list that goes stale in silence, which is the exact
    /// way `CwdChanged` came to have no emitter at all.
    ///
    /// A file edited twice in one turn fires twice: it changed twice.
    #[cfg(test)]
    pub(super) fn fire_file_changed_for_new_edits(&mut self) {
        for (event, context) in self.take_file_changed_contexts() {
            self.fire_lifecycle_hook(event, &context);
        }
    }

    fn take_file_changed_contexts(&mut self) -> Vec<(HookEvent, Value)> {
        let watermark = self.file_change_watermark.min(self.session.messages.len());
        let paths = crate::edited_file_paths(&self.session.messages[watermark..]);
        self.file_change_watermark = self.session.messages.len();
        paths
            .into_iter()
            .map(|path| {
                (
                    HookEvent::FileChanged,
                    serde_json::json!({
                        "path": path,
                        "session_id": self.session.session_id,
                    }),
                )
            })
            .collect()
    }

    /// Seed the todo baseline at turn entry, so a plan the FIRST tool batch
    /// writes still reads as created rather than as "how things always were".
    pub(super) fn seed_todo_baseline(&mut self) {
        self.todo_baseline = self.current_todo_statuses();
    }

    /// Fire `TaskCreated` for items that appeared since the last look and
    /// `TaskCompleted` for items that reached `completed`.
    ///
    /// Keyed by item text because that is the only identity a todo has on the
    /// wire; a reworded item therefore reads as one completed-elsewhere item
    /// disappearing and a new one appearing, which is the honest reading of the
    /// only evidence there is.
    #[cfg(test)]
    pub(super) fn fire_todo_lifecycle_hooks(&mut self) {
        for (event, context) in self.take_todo_lifecycle_contexts() {
            self.fire_lifecycle_hook(event, &context);
        }
    }

    fn take_todo_lifecycle_contexts(&mut self) -> Vec<(HookEvent, Value)> {
        use crate::todo_progress::TodoStatus;
        let current = self.current_todo_statuses();
        if current == self.todo_baseline {
            return Vec::new();
        }
        let mut events = Vec::new();
        for (content, status) in &current {
            let previous = self.todo_baseline.get(content);
            if previous.is_none() {
                events.push((
                    HookEvent::TaskCreated,
                    serde_json::json!({ "task": content, "status": status.token() }),
                ));
            }
            if *status == TodoStatus::Completed
                && previous.is_none_or(|before| *before != TodoStatus::Completed)
            {
                events.push((
                    HookEvent::TaskCompleted,
                    serde_json::json!({ "task": content }),
                ));
            }
        }
        self.todo_baseline = current;
        events
    }

    fn current_todo_statuses(
        &self,
    ) -> std::collections::BTreeMap<String, crate::todo_progress::TodoStatus> {
        self.trace_cwd().map_or_else(Default::default, |cwd| {
            crate::todo_progress::current_todos(&cwd, &self.session.session_id)
                .into_iter()
                .map(|todo| (todo.content, todo.status))
                .collect()
        })
    }

    /// [`Self::fire_cwd_changed_if_moved`] with the directory supplied instead
    /// of read from the process, so a test can drive both edges without
    /// `set_current_dir` — which is process-global and would race every other
    /// test in the binary.
    #[cfg(test)]
    pub(super) fn observe_cwd(&mut self, current: &std::path::Path) {
        if let Some(context) = self.take_cwd_changed_context(current) {
            self.fire_lifecycle_hook(HookEvent::CwdChanged, &context);
        }
    }

    fn take_cwd_changed_context(&mut self, current: &std::path::Path) -> Option<Value> {
        let previous = self.last_observed_cwd.replace(current.to_path_buf())?;
        if previous == current {
            return None;
        }
        Some(serde_json::json!({
            "from": previous.display().to_string(),
            "to": current.display().to_string(),
        }))
    }

    pub(super) fn turn_end_followup(outcome: &HookRunResult) -> Option<String> {
        if let Some(followup) = outcome.followup() {
            return Some(followup.to_string());
        }
        if outcome.is_denied() {
            return outcome
                .denial_reason()
                .or_else(|| outcome.messages().first().map(String::as_str))
                .map(ToOwned::to_owned);
        }
        None
    }

    pub(super) async fn run_lifecycle_hook_async(
        &mut self,
        event: HookEvent,
        context: &Value,
    ) -> HookRunResult {
        let command_count = self.hook_runner.lifecycle_command_count(event);
        if command_count == 0 {
            return HookRunResult::empty();
        }
        self.record_lifecycle_hook_audit("lifecycle_hook_started", event, command_count, None);
        let runner = self.hook_runner.clone();
        let context = context.clone();
        let abort = self.hook_abort_signal.clone();
        let result = tokio::task::spawn_blocking(move || {
            runner.run_lifecycle_event_with_context(event, &context, Some(&abort), None)
        })
        .await
        .unwrap_or_else(|error| {
            HookRunResult::failed(format!("{} hook task failed: {error}", event.as_str()))
        });
        self.record_lifecycle_hook_audit(
            "lifecycle_hook_finished",
            event,
            command_count,
            Some(&result),
        );
        result
    }

    pub(super) fn run_lifecycle_hook(&self, event: HookEvent, context: &Value) -> HookRunResult {
        let command_count = self.hook_runner.lifecycle_command_count(event);
        if command_count > 0 {
            self.record_lifecycle_hook_audit("lifecycle_hook_started", event, command_count, None);
        }

        let result = self.hook_runner.run_lifecycle_event_with_context(
            event,
            context,
            Some(&self.hook_abort_signal),
            None,
        );
        if command_count > 0 {
            self.record_lifecycle_hook_audit(
                "lifecycle_hook_finished",
                event,
                command_count,
                Some(&result),
            );
        }
        result
    }

    fn record_lifecycle_hook_audit(
        &self,
        action: &str,
        event: HookEvent,
        command_count: usize,
        result: Option<&HookRunResult>,
    ) {
        let Some(session_tracer) = &self.session_tracer else {
            return;
        };

        let mut attributes = trace_attrs(json!({
            "event": event.as_str(),
            "command_count": command_count,
        }));
        if let Some(result) = result {
            attributes.insert(
                "outcome".to_string(),
                Value::String(lifecycle_hook_outcome(result).to_string()),
            );
            attributes.insert("denied".to_string(), Value::Bool(result.is_denied()));
            attributes.insert("failed".to_string(), Value::Bool(result.is_failed()));
            attributes.insert("cancelled".to_string(), Value::Bool(result.is_cancelled()));
            if let Some(message) = result.messages().first() {
                attributes.insert("message".to_string(), Value::String(message.clone()));
            }
        }

        session_tracer.record_security_audit(action, attributes);
    }

    /// Invalidate host bindings after replacing or rewinding the session or
    /// restoring workspace files. Metadata edits and process notices keep them.
    pub fn reset_surface_repetition_state(&mut self) {
        self.surface_tool_fingerprints.clear();
        self.resolved_tool_use_fingerprints.get_mut().clear();
        self.surface_repetition_state = super::SurfaceRepetitionState::default();
    }

    /// Mutable access to session metadata. Use the explicit rewind/replace
    /// methods when changing the conversation history.
    pub fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    /// Swap the entire session. Use this for `/resume` to avoid rebuilding
    /// the full runtime. (`build_request` reads `session.messages` directly
    /// via `Arc::clone`, so there is no separate request-message cache.)
    ///
    /// The outgoing session hands its writer lease back first. Dropping it here
    /// is not enough: a `Session` clone shares the lease, so one surviving copy
    /// (a background task, a snapshot) kept the abandoned path locked for the
    /// rest of the process — `/resume` back onto it then failed every write
    /// with `writer lease held`, and after `/new` no other zo window could open
    /// the previous session either.
    pub fn replace_session(&mut self, session: Session) {
        self.reset_surface_repetition_state();
        self.session.release_writer_lease();
        // Recall dedup is a property of the TRANSCRIPT, not the process: the
        // incoming one has its own persisted bodies (usually none, on `/new`),
        // and carrying the outgoing session's set would collapse an entry to a
        // pointer aimed at a body that is not in this context.
        self.recalled_memory_slugs = super::recalled_slugs_from_session(&session);
        // The stretches name messages of the outgoing transcript, and so do
        // the floor and pending reminders/notices its last compaction left.
        self.dropped_thinking_spans.clear();
        self.post_compaction_context_tokens = None;
        self.drop_compaction_status_reminder();
        self.replace_transient_system_reminder_by_prefix(
            crate::turn_trace::EDITED_FILES_REMINDER_PREFIX,
            None,
        );
        self.replace_transient_system_reminder_by_prefix(
            crate::turn_trace::HISTORY_ATTRIBUTION_REMINDER_PREFIX,
            None,
        );
        self.replace_transient_system_reminder_by_prefix(
            super::reminders::POST_COMPACT_HOOK_CONTEXT_REMINDER_PREFIX,
            None,
        );
        self.replace_transient_system_reminder_by_prefix(
            super::STATE_DISTILL_REMINDER_PREFIX,
            None,
        );
        self.replace_transient_system_reminder_by_prefix(
            super::reminders::TODO_PROGRESS_REMINDER_PREFIX,
            None,
        );
        self.state_distill_deferred_precompaction = false;
        self.hook_runner.bind_session(&session);
        self.session = session;
    }

    pub(super) fn resync_recalled_memory_slugs(&mut self) {
        self.recalled_memory_slugs = super::recalled_slugs_from_session(&self.session);
    }

    /// Remove the last `steps` assistant turns from the conversation.
    /// Returns the number of messages removed.
    pub fn rewind_turns(&mut self, steps: usize) -> usize {
        self.reset_surface_repetition_state();
        let removed = self.session.rewind_turns(steps);
        if removed > 0 {
            self.resync_recalled_memory_slugs();
        }
        removed
    }

    #[must_use]
    pub fn tool_executor(&self) -> &T {
        &self.tool_executor
    }

    #[must_use]
    pub fn tool_executor_mut(&mut self) -> &mut T {
        &mut self.tool_executor
    }

    #[must_use]
    pub fn fork_session(&self, branch_name: Option<String>) -> Session {
        self.session.fork(branch_name)
    }

}

/// Who stops a turn that does not stop itself.
///
/// Claude Code and Codex run an interactive turn with exactly one circuit
/// breaker: the person at the keyboard, who can see the work and the spend
/// and press Esc. They set no clock and no token cap on such a turn, and a
/// long, legitimate one — an orchestration that waits on its workers, a
/// deploy that builds for an hour — runs to its end. zo's defaults used to
/// cut that turn at sixty minutes (`[budget] Time budget exhausted`) with the
/// work half done, which is a harness deciding the person was wrong to wait.
///
/// So the defaults depend on who is there. An attended turn sets nothing
/// unless the environment names a bound; an unattended one — a headless
/// `-p` run, a window-driven autonomous turn, a spawned sub-agent — has
/// nobody to press Esc and keeps the safety net. An explicit
/// `ZO_TURN_*` value applies to both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attendance {
    /// A person is at the keyboard and can interrupt: no default bound.
    Attended,
    /// Nobody can interrupt: the default clock and token caps apply.
    Unattended,
}

/// The attendance of the person this process serves, declared by the host
/// beside its turn budgets and read by the parts of the process that have no
/// runtime to ask — a spawned helper's caps (`tools`), which are chosen on a
/// worker thread from a fresh runtime. One process serves one host, so one
/// answer is right for all of it; a runtime rebuilt for a model switch does
/// not lose it. Never declared — tests, unattended hosts — reads as
/// [`Attendance::Unattended`], the safe default.
static DECLARED_ATTENDANCE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Say who is at the keyboard for this process. The plain host calls this on
/// the way into every turn, so an autonomous turn inside an attended session
/// reads as unattended for as long as it runs.
pub fn declare_attendance(attendance: Attendance) {
    DECLARED_ATTENDANCE.store(
        match attendance {
            Attendance::Unattended => 0,
            Attendance::Attended => 1,
        },
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// The attendance the host declared, or unattended when none did.
#[must_use]
pub fn declared_attendance() -> Attendance {
    match DECLARED_ATTENDANCE.load(std::sync::atomic::Ordering::Relaxed) {
        1 => Attendance::Attended,
        _ => Attendance::Unattended,
    }
}

/// What the refusal ladder does at its model-switching rungs when a
/// provider's safety classifier declines a turn (t-6747) —
/// `smart.classifierFallback`, and the `--classifier-fallback` flag over it.
///
/// The same choice Claude Code puts behind `switchModelsOnFlag` ("When
/// safeguards flag a message, automatically switch to a different model to
/// keep chatting. When off, your session will pause instead."), in three
/// words: a model a person chose is a binding, so the default asks the person
/// before this turn leaves it — and a question nobody answers, or nobody can
/// be asked, is NOT a yes (t-7153): the turn stays on the chosen model and
/// says why. A session that should switch with nobody watching is run with
/// `auto` — what the window gives a summoned zo worker whose model it did
/// not pin (`off` when it did). The pause that stood w-5770 still for 136
/// minutes (2026-09-21) was Claude Code's dialog, which the window reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClassifierFallback {
    /// Never switch models for a refusal: one same-model retry, then the
    /// refusal is surfaced.
    Off,
    /// Ask the person at the keyboard before a switch; unattended, stay.
    #[default]
    Ask,
    /// Switch to the category's route at once, and say so. The one mode
    /// under which a turn whose model sent only malformed answers goes on at
    /// the quota fallback's model (`decide_no_answer_handover`).
    Auto,
}

impl ClassifierFallback {
    /// Every mode, in the order a setting or flag spells them.
    pub const ALL: [Self; 3] = [Self::Off, Self::Ask, Self::Auto];

    /// The word the setting and the flag carry.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Ask => "ask",
            Self::Auto => "auto",
        }
    }

    /// The mode a word names, when it names one.
    #[must_use]
    pub fn from_word(word: &str) -> Option<Self> {
        let word = word.trim();
        Self::ALL
            .into_iter()
            .find(|mode| mode.word().eq_ignore_ascii_case(word))
    }
}

/// The mode this process was launched with (`--classifier-fallback`), which
/// wins over the setting for every runtime the process builds — a window
/// summons a zo worker with `auto` because nobody answers its questions.
/// `0` is none declared.
static DECLARED_CLASSIFIER_FALLBACK: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(0);

/// Declare the process's classifier-fallback mode (the launch flag).
pub fn declare_classifier_fallback(mode: ClassifierFallback) {
    let slot = ClassifierFallback::ALL
        .iter()
        .position(|held| *held == mode)
        .map_or(0, |at| u8::try_from(at + 1).unwrap_or(0));
    DECLARED_CLASSIFIER_FALLBACK.store(slot, std::sync::atomic::Ordering::Relaxed);
}

/// The mode the launch declared, if it declared one.
#[must_use]
pub fn declared_classifier_fallback() -> Option<ClassifierFallback> {
    let slot = DECLARED_CLASSIFIER_FALLBACK.load(std::sync::atomic::Ordering::Relaxed);
    usize::from(slot)
        .checked_sub(1)
        .and_then(|at| ClassifierFallback::ALL.get(at).copied())
}

/// Default quiet window of an UNATTENDED turn: 60 minutes. Generous enough
/// that an ordinary instruction (even a deep multi-agent orchestration)
/// finishes well under it, tight enough that a non-converging agentic loop
/// surfaces a checkpoint in an hour rather than running for a day. It is where
/// the turn is first asked whether it is still making progress, not a wall
/// (t-12076): a turn that keeps writing files is pushed on
/// ([`env_deadline_extension`]), and only a deadline the environment names
/// (`ZO_TURN_DEADLINE_SECS`) is a wall clock. An attended turn has none — see
/// [`Attendance`].
pub const DEFAULT_TURN_DEADLINE_SECS: u64 = 60 * 60;
/// Default cumulative-output-token budget of an UNATTENDED turn: 1.5M. An
/// ordinary turn emits well under 100k; a runaway that keeps
/// re-planning/re-generating blows past this. Sub-agent tokens are billed on
/// their own runtimes (which apply this same budget to themselves), so a
/// heavy but healthy orchestration (the parent mostly delegates) stays far
/// below it. An attended turn has none — see [`Attendance`].
pub const DEFAULT_TURN_OUTPUT_TOKEN_BUDGET: u32 = 1_500_000;
/// Default cumulative full-price-input-token budget of an UNATTENDED turn:
/// 8M. A healthy cached turn re-bills well under 1M even across compaction
/// rebuilds; a cache-dead loop re-sending a ~200k transcript uncached crosses
/// 8M within a few dozen iterations — the live-observed leak signature this
/// breaker exists to stop (millions of input tokens, little output, well
/// inside the wall clock). An attended turn has none — a provider without a
/// cache bills a long, honest turn the same way, and the person watching the
/// status bar is the breaker there; see [`Attendance`].
pub const DEFAULT_TURN_INPUT_TOKEN_BUDGET: u32 = 8_000_000;

/// The per-turn `(deadline, output_token_budget, input_token_budget)` circuit
/// breakers, each `None` when disabled. The deadline is a wall clock when the
/// environment named it and the quiet window's first look when it did not
/// (see [`DEFAULT_TURN_DEADLINE_SECS`]). `ZO_TURN_DEADLINE_SECS`,
/// `ZO_TURN_OUTPUT_TOKEN_BUDGET`, and `ZO_TURN_INPUT_TOKEN_BUDGET`
/// override the defaults; `0` disables that bound (unbounded). A non-numeric
/// value falls back to the default rather than silently disabling the safety
/// net. The defaults are the unattended ones; an [`Attendance::Attended`]
/// turn defaults to no bound at all, and reads the same variables. Shared by
/// every turn host — interactive TUI, headless `-p`, serve, and spawned
/// sub-agents — so no unattended path runs without the cost breakers unless
/// explicitly disabled.
#[must_use]
pub fn env_turn_budgets(
    attendance: Attendance,
) -> (Option<std::time::Duration>, Option<u32>, Option<u32>) {
    let (deadline_secs, output_tokens, input_tokens) = match attendance {
        Attendance::Attended => (0, 0, 0),
        Attendance::Unattended => (
            DEFAULT_TURN_DEADLINE_SECS,
            u64::from(DEFAULT_TURN_OUTPUT_TOKEN_BUDGET),
            u64::from(DEFAULT_TURN_INPUT_TOKEN_BUDGET),
        ),
    };
    let secs = env_budget_u64("ZO_TURN_DEADLINE_SECS", deadline_secs);
    let deadline = (secs > 0).then(|| std::time::Duration::from_secs(secs));
    let output = env_budget_u64("ZO_TURN_OUTPUT_TOKEN_BUDGET", output_tokens);
    let output_budget = (output > 0).then(|| u32::try_from(output).unwrap_or(u32::MAX));
    let input = env_budget_u64("ZO_TURN_INPUT_TOKEN_BUDGET", input_tokens);
    let input_budget = (input > 0).then(|| u32::try_from(input).unwrap_or(u32::MAX));
    (deadline, output_budget, input_budget)
}

/// Default length of one progress-gated deadline extension: 30 minutes.
pub const DEFAULT_DEADLINE_EXTENSION_SECS: u64 = 30 * 60;

/// How a turn's deadline is pushed on for progress (t-12076).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeadlineExtension {
    /// How many pushes at most. `None` — nobody named a count — is no cap:
    /// the deadline is a quiet window, and a turn that keeps making progress
    /// is not ended for its age. Two 30-minute pushes on the 60-minute base
    /// used to cap a healthy turn at two hours, and a zo worker still
    /// implementing was stopped there.
    pub max: Option<u8>,
    /// How far each push moves the deadline.
    pub step: std::time::Duration,
}

/// The progress-gated deadline-extension policy for the interactive host, or
/// `None` when a wall is what is wanted (t-12076). Only a limit somebody named
/// is wall-clock:
///
/// - Nothing named: the deadline is a quiet window, pushed on for progress
///   without a count.
/// - `ZO_TURN_DEADLINE_SECS` named a deadline: it is the wall its person asked
///   for, and nothing pushes it unless `ZO_DEADLINE_EXTENSIONS` also names a
///   count.
/// - `ZO_DEADLINE_EXTENSIONS` named a count: that many pushes at most (`0`
///   none); `ZO_DEADLINE_EXTENSION_SECS` the step length.
///
/// Non-numeric values fall back to nothing named rather than silently
/// disabling. Sub-agents never read this — their deadline is a named budget
/// and stays a wall (see [`ConversationRuntime::set_deadline_extension`]).
#[must_use]
pub fn env_deadline_extension() -> Option<DeadlineExtension> {
    let step_secs = env_budget_u64(
        "ZO_DEADLINE_EXTENSION_SECS",
        DEFAULT_DEADLINE_EXTENSION_SECS,
    );
    if step_secs == 0 {
        return None;
    }
    let named_count = env_named_u64("ZO_DEADLINE_EXTENSIONS");
    let named_deadline = env_named_u64("ZO_TURN_DEADLINE_SECS").is_some_and(|secs| secs > 0);
    let max = match (named_deadline, named_count) {
        (_, Some(0)) | (true, None) => return None,
        (_, Some(count)) => Some(u8::try_from(count).unwrap_or(u8::MAX)),
        (false, None) => None,
    };
    Some(DeadlineExtension {
        max,
        step: std::time::Duration::from_secs(step_secs),
    })
}

/// A non-negative integer the environment names in `var`, or `None` when it
/// names nothing (unset or unparseable).
fn env_named_u64(var: &str) -> Option<u64> {
    std::env::var(var)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
}

/// Read a non-negative integer budget from `var`, using `default` when the
/// variable is unset or unparseable. `0` is a valid value (disables the bound).
fn env_budget_u64(var: &str, default: u64) -> u64 {
    std::env::var(var)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(default)
}
