use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use core_types::MemoryRetriever;
use serde_json::json;
use telemetry::SessionTracer;

mod api;
mod budget_wrap_up;
mod cache_breaks;
mod timing_ledger;
mod compaction;
mod config;
mod error;
mod fallback;
mod going_round;
mod helpers;
mod overflow_recovery;
mod reminders;
mod repetition;
mod guarded_tool;
mod side_question;
mod step_effort;
mod streaming;
mod streaming_turn;
mod summary_ahead;
mod tool;
mod tool_call_salvage;
mod turn_end;
mod turn_end_gate;
pub use turn_end_gate::{COMPLETION_RECEIPT_LEAD, COMPLETION_RECEIPT_SEPARATOR};
mod turn_loop;
mod turn_support;
mod verified_state;

pub use api::{
    flush_pending_tool_events, prompt_cache_record_to_event, record_non_anthropic_prompt_cache_usage, record_non_anthropic_usage_beside_turn, push_output_block, push_refusal_category, redacted_thinking_data_to_string, refusal_category_of, response_to_events, ApiClient, ApiRequest,
    AssistantEvent, AsyncApiClient, PromptCacheEvent, ProviderStateBlob,
    DEFAULT_STREAMING_CHANNEL_CAPACITY,
};
use compaction::{
    auto_compaction_threshold_from_env_or_policy, precompaction_threshold_from_policy, ContextPolicy,
};
pub use compaction::{
    auto_compaction_tail_budget, auto_compaction_threshold_for_model, auto_compaction_threshold_from_env, MICROCOMPACT_MIN_OUTPUT_BYTES,
    count_progress_tool_results, final_assistant_text, AutoCompactionEvent, BudgetExhausted,
    ManualCompaction, TurnSummary, COMPACTION_SUMMARY_DEADLINE,
};
pub use config::{
    declare_attendance, declare_classifier_fallback, declared_attendance,
    declared_classifier_fallback, env_deadline_extension, env_turn_budgets, Attendance,
    ClassifierFallback, DEFAULT_TURN_DEADLINE_SECS,
    DEFAULT_TURN_INPUT_TOKEN_BUDGET, DEFAULT_TURN_OUTPUT_TOKEN_BUDGET,
};
pub use going_round::WENT_ROUND;
pub use side_question::{NoSideQuestion, SentRequest, SideAnswer, SideQuestion};
pub use turn_loop::bash_result_exited_zero;
// `parse_auto_compaction_threshold` is only touched from `#[cfg(test)]`,
// re-exported here so the test mod's `super::` paths keep working.
#[cfg(test)]
use compaction::parse_auto_compaction_threshold;
pub use error::{RuntimeError, StreamingTurnError, ToolError, ToolTextKind};
pub use step_effort::step_rubric_words;
pub use step_effort::{
    step_questions, step_request,
    step_state, EffortStep, RungMove, StepAsk, StepAskContext, StepBatch, StepDecision,
    StepEffortConfig, StepEffortObserver, StepEffortSeat, StepEvent, StepJudgment, StepJudgmentRow,
    StepLabel, StepMove, StepReason, StepRow, StepSignals, LABEL_ROW_KIND, NO_IN_TURN_ROAD,
    ROUTINE_STEPS_FOR_LIGHTER, STEP_JUDGMENT_EVERY, STEP_ROW_KIND, STEP_RUBRIC_VERSION,
    STRONG_STEPS_FOR_HEAVIER,
};
pub use streaming_turn::{
    network_reaches, network_wait_is_off, NETWORK_WAIT_CEILING, NETWORK_WAIT_INITIAL_BACKOFF,
    NETWORK_WAIT_MAX_BACKOFF,
};
pub use tool::{
    is_fan_out_tool, ConcurrentDispatchFn, ConcurrentResultDispatchFn, StaticToolExecutor,
    ToolExecutionResult, ToolExecutor,
};
use tool::rides_a_wave;

use helpers::{
    ask_user_question_async, build_assistant_message, estimate_system_prompt_tokens,
    format_hook_message, merge_hook_context, merge_hook_feedback,
    normalize_empty_assistant_stream, trace_attrs,
    AssistantTurn,
};
use streaming::{
    build_async_permission_request, tool_input_print_from, tool_preview_from, tool_summary_line, CapturePrompter,
};
use tool::{
    is_concurrency_safe, sleep_tool_cut_short, sleep_tool_execution_input, tool_execution_input,
    unblock_tool_execute, ToldCall,
};
// Refusal/quota-fallback items the turn loop still references.
use fallback::{
    demotion_warn, is_refusal_stop_reason, no_answer_handover_warn, quota_fallback_swap_warn,
    quota_wait_hold_warn,
    refusal_surfaced_message, surfaced_refusal_notice, QuotaEscape, RefusalDecision,
    REFUSAL_CONTEXT_CLEANED_WARN,
};
// Turn-completion items the turn loop still references.
use turn_end::{
    budget_exhausted_notice, build_turn_end_hook_context, changed_files_snapshot_async,
    deadline_notice,
};
// Reminder items the staying prompt-submit/hook code + `compaction` still reference.
pub(crate) use reminders::STATE_DISTILL_REMINDER_PREFIX;
use reminders::{
    build_user_prompt_hook_context_reminder, TODO_PROGRESS_REMINDER_PREFIX,
    USER_PROMPT_HOOK_CONTEXT_REMINDER_PREFIX,
};
// Reminder seams the `#[cfg(test)] mod tests` reaches through `super::`.
#[cfg(test)]
use reminders::{
    todo_progress_reminder_for, SESSION_START_HOOK_CONTEXT_REMINDER_PREFIX,
    USER_PROMPT_HOOK_CONTEXT_MAX_CHARS, USER_PROMPT_HOOK_CONTEXT_TRUNCATED_MARKER,
};
// Spec-literal-gate seams the `#[cfg(test)] mod tests` reaches through `super::`.
#[cfg(test)]
use turn_end::{original_has_candidate_spec_literals, TURN_END_SNAPSHOT_CALLS};
// Repetition items the `#[cfg(test)] mod tests` reaches through `super::`.
#[cfg(test)]
use repetition::{fingerprint_tool_call, record_tool_fingerprint, TOOL_REPETITION_THRESHOLD};

use crate::compact::{estimate_session_tokens, CompactionConfig, CompactionResult};
use crate::config::RuntimeFeatureConfig;
use crate::hooks::{HookAbortSignal, HookEvent, HookRunResult, HookRunner};
use crate::memory::render_recalled_memory_section;
use crate::message_stream::anthropic::tools::format_tool_result_from_raw;
use crate::message_stream::types::{
    BlockIdGen, RenderBlock, SystemLevel, ToolCallId, ToolCallStatus,
};
use crate::permission::{
    PermissionDecision as AsyncPermissionDecision, PermissionPrompter as AsyncPermissionPrompter,
};
use crate::permissions::{
    PermissionContext, PermissionOutcome, PermissionPolicy,
    PermissionPromptDecision, TemporaryAllowGrant,
};
use crate::session::{ContentBlock, ConversationMessage, MessageRole, Session};
use crate::usage::{TokenUsage, UsageTracker};

/// Fraction of the model context window used as the default auto-compaction
/// threshold (85 %). When no explicit env-var override is set, the runtime
/// computes `context_window * 85 / 100` so larger-context models enjoy a
/// proportionally higher compaction boundary.
///
/// Set to 85% to match Claude Code's behaviour: keep the live context filling
/// up and only compact once the window is nearly exhausted, instead of
/// compacting early and often. This trades a little late-window recall (the
/// "context rot" long-context studies — `NoLiMa` (`arXiv:2502.05167`) and Chroma's
/// 2025 "Context Rot") for far fewer summarisation passes and a longer
/// verbatim history, which is what users expect from a Claude-style CLI. The
/// `CLAUDE_CODE_AUTO_COMPACT_INPUT_TOKENS` env var still overrides this with an
/// absolute token budget.
const AUTO_COMPACTION_CONTEXT_WINDOW_PERCENT: u64 = 85;

/// Legacy hard-coded fallback used when no model is known **and** the
/// env-var override is absent.  Matches the previous static default.

#[derive(Debug, Clone)]
struct PendingToolUse {
    id: String,
    name: String,
    input: String,
}

fn collect_pending_tool_uses(message: &ConversationMessage) -> Vec<PendingToolUse> {
    message
        .blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolUse { id, name, input } => Some(PendingToolUse {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            }),
            _ => None,
        })
        .collect()
}

const FALLBACK_AUTO_COMPACTION_INPUT_TOKENS_THRESHOLD: u32 = 100_000;

/// Default `max_output_tokens` assumed for the overflow guard when the
/// true value is not available.  8 192 matches the Anthropic default for
/// most models.
const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 8_192;

const MAX_SLEEP_TOOL_DURATION_MS: u64 = 5_000;
const MAX_PARALLEL_SAFE_TOOL_DISPATCHES: usize = 8;

/// Number of project memory entries recalled into a single model request.
const DEFAULT_MEMORY_RECALL_LIMIT: usize = 5;

// The render-time entry clamp must cover the recall limit, or well-behaved
// retrievers would have legit hits dropped — and the compaction preflight
// reserve ([`crate::memory::recall::recall_section_reserve_tokens`]) is sized for
// the clamp, so the clamp must be the true upper bound on rendered entries.
const _: () = assert!(DEFAULT_MEMORY_RECALL_LIMIT <= crate::memory::recall::MAX_RECALLED_ENTRIES);

/// How many extra times to re-request when the assistant stream finishes
/// cleanly but carries no content (a transient empty completion). Empties are
/// usually one-off, so a couple of retries recover the turn instead of
/// discarding it; after this many we synthesize a visible fallback assistant
/// message rather than leaving the user turn with no recorded assistant output.
/// See [`AssistantTurn::Empty`].
const MAX_EMPTY_STREAM_RETRIES: usize = 2;
const EMPTY_STREAM_RETRY_REMINDER_PREFIX: &str = "[zo:empty-response-retry]";
const EMPTY_STREAM_RETRY_REMINDER: &str = "[zo:empty-response-retry] <system-reminder>The previous assistant response to this same request ended with no text or tool call. Retry now, and do not end this turn empty. Produce at least one visible text response or a tool call.</system-reminder>";
/// Empty-retry reminder for the *truncation* sub-case: the turn ended empty
/// because the provider cut it off at the output-token limit while the model
/// was still reasoning, before it emitted any answer or tool call. Re-requesting
/// verbatim re-spends the same window the same way, so the reminder tells the
/// model to spend far less on reasoning and act directly. Shares the empty-retry
/// prefix so the existing cleanup clears it. See [`is_truncation_stop_reason`].
const EMPTY_STREAM_TRUNCATION_RETRY_REMINDER: &str = "[zo:empty-response-retry] <system-reminder>Your previous response was cut off at the output-token limit while reasoning, before producing any text or tool call — your reasoning needs more room than the budget allows. Retry with MINIMAL reasoning: go straight to the answer or the next tool call now.</system-reminder>";
const EMPTY_STREAM_MALFORMED_TOOL_CALL_RETRY_REMINDER: &str = "[zo:empty-response-retry] <system-reminder>Your previous tool call was rejected by the provider as malformed before execution. Retry now with a simpler, strictly valid tool call (matching the declared JSON schema) or provide a concise text answer.</system-reminder>";
const EMPTY_STREAM_CONTINUATION_REMINDER_PREFIX: &str = "[zo:empty-response-continuation]";
const EMPTY_STREAM_CONTINUATION_REMINDER: &str = "[zo:empty-response-continuation] <system-reminder>The previous turn ended because the upstream model returned no assistant text or tool call after retries. The session state is intact: the latest user request, assistant tool calls, and tool results remain valid context. Provide the missing final answer or the next necessary tool call; do not repeat the fallback notice.</system-reminder>";
const EMPTY_STREAM_EXHAUSTED_FALLBACK_TEXT: &str = "The model returned no assistant content after retries. The session and any tool work from this turn were preserved for the next turn.";
/// Requests the empty-answer ladder still sends after the one about to go
/// out, if every answer comes back as the last one did: what is left of this
/// round of retries, then the ask behind the continuation reminder and its
/// own retries. A malformed answer has one retry in the first round (see
/// `handle_empty_assistant_turn`).
fn empty_stream_asks_left(
    empty_retries: usize,
    recovery_attempted: bool,
    stop_reason: Option<&str>,
) -> usize {
    if recovery_attempted {
        return MAX_EMPTY_STREAM_RETRIES.saturating_sub(empty_retries);
    }
    let retries = if stop_reason.is_some_and(is_malformed_tool_call_stop_reason) {
        1
    } else {
        MAX_EMPTY_STREAM_RETRIES
    };
    retries.saturating_sub(empty_retries) + 1 + MAX_EMPTY_STREAM_RETRIES
}

/// The screen row for an empty answer asked again. The person waited 95 s on
/// six empty answers with nothing on the screen (t-165465); the row names the
/// wait the way a provider retry's row does. A row, not a reminder: the model
/// is told what it was told before, and nothing more. `attempt` is the request
/// about to go out and `of` the last one the ladder sends if nothing changes.
fn empty_stream_retry_notice(
    attempt: usize,
    of: usize,
    model: Option<&str>,
    stop_reason: Option<&str>,
) -> String {
    let model_name = model.unwrap_or("the model");
    let suffix = stop_reason
        .filter(|r| !r.is_empty())
        .map_or_else(String::new, |reason| format!(" ({reason})"));
    format!(
        "empty answer; retrying (attempt {attempt} of {of}) — {model_name} sent no text and no tool call{suffix}"
    )
}

/// The screen row when the last attempt came back empty too: what the person
/// can do next, which the closing assistant text cannot say without putting
/// the person's next step in the model's own history.
fn empty_stream_exhausted_notice(attempts: usize) -> String {
    format!("no answer after {attempts} attempts. Send the message again, or switch models with /model.")
}

/// How many times a single turn may be auto-continued after the provider cut
/// the response off at the output-token limit (`stop_reason = "max_tokens"` /
/// `"length"`). A truncated turn is *incomplete*, not finished: the model often
/// spent the whole window reasoning and stopped before emitting the tool call
/// it had already decided on, so treating that as the turn's end silently drops
/// the deliverable (observed on greenfield headless builds at high effort). We
/// preserve the partial output, nudge the model to continue concisely, and
/// re-request. Bounded so a model that keeps over-spending the window cannot
/// loop forever — each continuation has the prior partial output in context, so
/// genuine progress converges within one or two passes.
const MAX_TRUNCATION_CONTINUATIONS: usize = 3;
const TRUNCATION_CONTINUATION_REMINDER: &str = "[zo:truncation-continuation] <system-reminder>Your previous response was cut off at the output-token limit before you finished — the task is NOT complete. The partial response is already in context; avoid re-planning or repeating earlier reasoning. Take the next concrete action now (call the tool you were about to call / write the file). Keep reasoning minimal and act.</system-reminder>";

/// Whether a provider stop reason means the turn was truncated at the
/// output-token limit (Anthropic `"max_tokens"`, OpenAI `"length"`) rather than
/// ending naturally (`"end_turn"`, `"tool_use"`, `"stop"`). A truncated turn is
/// incomplete and should be continued, not treated as completion.
fn is_truncation_stop_reason(reason: &str) -> bool {
    matches!(reason, "max_tokens" | "length")
}

fn is_malformed_tool_call_stop_reason(reason: &str) -> bool {
    matches!(
        reason,
        "MALFORMED_FUNCTION_CALL" | "UNEXPECTED_TOOL_CALL" | "MALFORMED_RESPONSE"
    )
}




/// Default cap on consecutive `TurnEnd`-hook continuations (the Stop-loop). A
/// `TurnEnd` hook returning a `followupMessage` re-injects it as the next user
/// message and runs another turn; this bounds "keep going until done" loops so
/// a misbehaving hook can never spin forever. Without a `followupMessage` the
/// loop runs exactly once, so this is inert unless a Stop hook opts in.
const DEFAULT_MAX_STOP_LOOPS: usize = 10;

/// The turn-loop iteration cap. Persistent interactive turns are unbounded by
/// default because a human can interrupt them. Unattended callers install their
/// own finite caps; `ZO_MAX_ITERATIONS` remains an explicit operator override.
fn default_max_iterations() -> usize {
    std::env::var("ZO_MAX_ITERATIONS")
        .ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(usize::MAX)
}

/// System message injected into the session after automatic compaction so
/// the model is aware that earlier context has been summarized. Carries the
/// same LAVA recovery affordance as [`COMPACTION_RESUME_REMINDER`]: the
/// compaction that injects this reminder sealed the evicted originals to the
/// vault, so summarized detail is recoverable via `session_recall` — without
/// naming that here, the model treats it as lost exactly on the long sessions
/// where recovery matters most.
const POST_COMPACTION_SYSTEM_REMINDER: &str = "[system: Prior conversation context was automatically compacted to manage context window. The conversation continues with a summary of earlier messages. The original pre-compaction messages are preserved and recoverable: call session_recall with this session id (or \"latest\") and a query to pull back exact detail the summary omits.]";

/// Re-injected when a runtime is built from a session that was already compacted
/// — i.e. on a cold `--resume`, where the in-memory [`POST_COMPACTION_SYSTEM_REMINDER`]
/// (and its todo/edited-files companions) added live by `finish_auto_compaction`
/// did not survive to disk. Beyond restoring compaction-awareness, it surfaces
/// the LAVA recovery affordance: the pre-compaction originals are preserved in
/// the vault and reachable via `session_recall`, so the model can pull back an
/// exact detail the summary omitted instead of treating it as lost.
const COMPACTION_RESUME_REMINDER: &str = "[system: This session was compacted earlier — older messages were summarized to fit the context window. The original pre-compaction messages are preserved and recoverable: call session_recall with this session id (or \"latest\") and a query to pull back exact detail the summary omits.]";

fn format_auto_compaction_start_notice(message_count: usize) -> String {
    // Claude Code-style notice: a single "Compacting conversation…" line shown
    // while the summary request is in flight. The CLI upgrades this into a live
    // status indicator; the wording is kept stable so both surfaces match.
    format!("Compacting conversation… ({message_count} messages)")
}

fn format_auto_compaction_done_notice(
    removed_message_count: usize,
    tokens_before: usize,
    tokens_after: usize,
) -> String {
    format!(
        "Compacted conversation · {removed_message_count} messages summarized · {} → {} tokens",
        format_kilo_tokens(tokens_before),
        format_kilo_tokens(tokens_after)
    )
}

/// `254_100` → `"254.1k"`, sub-thousand values stay raw. Matches the HUD's
/// ctx-figure style so the done notice reads on the same scale — and the
/// `/compact` report a front-end writes (t-10956), so both say it one way.
#[must_use]
pub fn format_kilo_tokens(tokens: usize) -> String {
    if tokens >= 1_000 {
        let tenths = tokens / 100;
        format!("{}.{}k", tenths / 10, tenths % 10)
    } else {
        tokens.to_string()
    }
}

/// Pre-compaction early-warning line (Claude Code "Context low… auto-compact
/// soon" parity): a single heads-up shown when the session first climbs into the
/// band just below the full auto-compaction ceiling, so the user can `/compact`
/// at a clean moment instead of being surprised by an auto round mid-thought.
///
/// The transcript persists after micro-compaction changes live occupancy, so it
/// names only the stable threshold instead of leaving a stale percentage that
/// looks like a fourth live `ctx` reading.
fn format_precompaction_warning(compact_percent: u64) -> String {
    format!(
        "Context nearing auto-compaction — threshold {compact_percent}% of window (use /compact to choose the moment)"
    )
}

fn format_microcompact_notice(event: crate::MicrocompactEvent) -> String {
    let saved = event.estimated_tokens_saved;
    let amount = if saved >= 1_000 {
        format!("~{}k tokens", saved / 1_000)
    } else {
        format!("~{saved} tokens")
    };
    let images = if event.cleared_images > 0 {
        format!(" + {} old image(s)", event.cleared_images)
    } else {
        String::new()
    };
    let reminders = if event.cleared_superseded_reminders > 0 {
        format!(
            " + {} superseded reminder(s)",
            event.cleared_superseded_reminders
        )
    } else {
        String::new()
    };
    format!(
        "Context trim · cleared {} old tool result(s){images}{reminders} ({amount} freed)",
        event.cleared_results
    )
}

fn empty_stream_exhausted_message() -> ConversationMessage {
    ConversationMessage::assistant(vec![ContentBlock::Text {
        text: EMPTY_STREAM_EXHAUSTED_FALLBACK_TEXT.to_string(),
    }])
}


/// Preamble prepended to every mid-turn steering message folded into the live
/// conversation. Phrased as an authoritative course correction (D): the user
/// typed this *after* the turn started, so it takes priority over and may
/// override the original request. Kept as one constant so the tool-result and
/// the text-only-turn steering paths inject identical wording.
///
/// The answer clause (t-11354): a steer that asks is answered in words before
/// the next tool call. On 2026-09-27 a person's "현재 상황" reached a turn
/// that said "I'll check quickly" and went on calling tools for six minutes.
///
/// The absorption clause is the orchestrator policy: a steer that adds a NEW,
/// separable requirement must not stall the work already in flight — it is
/// delegated to a background agent and the current lane keeps running, which
/// is what makes typing mid-turn cheap for the user instead of a context
/// switch that serializes everything behind it.
///
/// Every clause in as few words as it holds: the preamble rides each steer
/// and stays in the history every later request reads again. Over 14 days to
/// 2026-11-05 this machine's conversations carried 9,476 steers, 7.8M
/// characters with their words; the previous wording alone was 740 characters
/// a steer, this one 409. The phrases the tests pin are the rules themselves;
/// a stored steer keeps the wording it was sent with, so the change breaks no
/// cached prefix.
const STEERING_PREAMBLE: &str = "[User steering — sent mid-turn; it outranks conflicting earlier guidance. If it asks something, even where the work stands, answer it in words at the start of your next reply, before any further tool call. A NEW requirement separable from your current work: launch a background `Agent` for it immediately and keep working on your current task; fold it in only when it modifies the very thing you are editing.]";

/// Transcript echo prefix stamped when a mid-turn steering message is folded
/// into the live turn. The TUI matches on this exact prefix to clear that
/// message's "queued" badge — keep every emitter on this constant.
pub const STEERING_ECHO_PREFIX: &str = "\u{2937} steering: ";

/// The frame a peer's message wears when `SendMessage` steers it into a running
/// session: `[message via SendMessage from <name>] <body>`, or without
/// ` from <name>` when the sender has no handle. The receiving model tells it
/// apart from its own task text, and the receiving TUI draws it as a message
/// from someone else rather than as the person's own words ("메시지 표시도
/// 깔끔하게", 2026-09-06). One writer ([`peer_message_frame`]) and one reader
/// ([`parse_peer_message`]), here, so the two cannot drift apart.
pub const PEER_MESSAGE_FRAME_OPEN: &str = "[message via SendMessage";
const PEER_MESSAGE_FRAME_FROM: &str = " from ";
const PEER_MESSAGE_FRAME_CLOSE: &str = "] ";

/// Frame `body` as a peer's message, naming the sender when it has a handle.
#[must_use]
pub fn peer_message_frame(from: Option<&str>, body: &str) -> String {
    match from.map(str::trim).filter(|from| !from.is_empty()) {
        Some(from) => format!(
            "{PEER_MESSAGE_FRAME_OPEN}{PEER_MESSAGE_FRAME_FROM}{from}{PEER_MESSAGE_FRAME_CLOSE}{body}"
        ),
        None => format!("{PEER_MESSAGE_FRAME_OPEN}{PEER_MESSAGE_FRAME_CLOSE}{body}"),
    }
}

/// A framed peer message, read back: who sent it (when the frame says) and
/// what they said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerMessage<'a> {
    pub from: Option<&'a str>,
    pub body: &'a str,
}

/// Read a [`peer_message_frame`] back; `None` for any other text.
#[must_use]
pub fn parse_peer_message(text: &str) -> Option<PeerMessage<'_>> {
    let rest = text.strip_prefix(PEER_MESSAGE_FRAME_OPEN)?;
    if let Some(body) = rest.strip_prefix(PEER_MESSAGE_FRAME_CLOSE) {
        return Some(PeerMessage { from: None, body });
    }
    let named = rest.strip_prefix(PEER_MESSAGE_FRAME_FROM)?;
    let close = named.find(PEER_MESSAGE_FRAME_CLOSE)?;
    let from = &named[..close];
    let body = &named[close + PEER_MESSAGE_FRAME_CLOSE.len()..];
    Some(PeerMessage {
        from: (!from.is_empty()).then_some(from),
        body,
    })
}

#[cfg(test)]
mod peer_message_frame_tests {
    use super::{parse_peer_message, peer_message_frame, PeerMessage};

    /// The frame round-trips with and without a sender, and ordinary text —
    /// including a body that merely mentions the tool — is not a peer message.
    #[test]
    fn a_peer_message_frame_reads_back_its_sender_and_body() {
        let framed = peer_message_frame(Some("reviewer"), "look at src/lib.rs\nthen report");
        assert_eq!(framed, "[message via SendMessage from reviewer] look at src/lib.rs\nthen report");
        assert_eq!(
            parse_peer_message(&framed),
            Some(PeerMessage {
                from: Some("reviewer"),
                body: "look at src/lib.rs\nthen report",
            })
        );
        let anonymous = peer_message_frame(Some("  "), "hello");
        assert_eq!(anonymous, "[message via SendMessage] hello");
        assert_eq!(
            parse_peer_message(&anonymous),
            Some(PeerMessage {
                from: None,
                body: "hello",
            })
        );
        assert_eq!(parse_peer_message("please use SendMessage to reply"), None);
        assert_eq!(parse_peer_message("[message via SendMessage"), None);
    }
}

/// Render the steering body the model sees, with the authoritative preamble.
fn steering_message(steer: &str) -> String {
    format!("{STEERING_PREAMBLE}\n{steer}")
}

/// Preamble prepended to a background-agent result folded into the live turn
/// at a tool-result boundary (CC's `<task-notification>` contract). Distinct
/// from [`STEERING_PREAMBLE`]: this is a host notification, not a user
/// instruction, so it must not read as a course correction — the model folds
/// the result into its ongoing work instead of pivoting to it.
const AGENT_NOTIFICATION_PREAMBLE: &str = "[Task notification — a background agent you launched finished while this turn was still running. Its result follows. This is a host notification, not a user message: use the result now where it affects your current work, and account for it before ending the turn.]";

/// Render the mid-turn agent-notification body the model sees.
///
/// Only a COMPLETION gets the task-notification preamble. A mid-run
/// agent→main message arrives fully framed from the host (teammate wrapper +
/// anti-spoof paragraph + reply trailer) precisely so the mid-turn fold and
/// the idle follow-up turn deliver byte-identical text; prepending the
/// "an agent you launched finished" preamble to it would be a lie.
fn agent_notification_text(notification: &AgentNotification) -> String {
    match notification.kind {
        AgentNotificationKind::Completion => {
            format!("{AGENT_NOTIFICATION_PREAMBLE}\n\n{}", notification.text)
        }
        AgentNotificationKind::Message { .. } => notification.text.clone(),
    }
}

/// Compact, single-line denial banner for the transcript. The permission
/// layer's full reason (audit trail + remediation commands) still reaches the
/// model verbatim in the `tool_result`; the on-screen banner keeps only the
/// first sentence so an expected-mode denial (e.g. `bash` in read-only) reads
/// as one calm line instead of a multi-line warning wall. `/permissions`
/// remains the discoverable inspection path and is appended as a short hint —
/// but not to a refusal of the architect PLAN/VERIFY phase, which no
/// permission change lifts (t-132606).
fn denial_banner(tool_name: &str, reason: &str) -> String {
    let tool_name = core_types::tool_names::wire_tool_name(tool_name);
    let first = reason
        .split("Permission audit:")
        .next()
        .unwrap_or(reason)
        .trim()
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    let head = if first.is_empty() { reason } else { first };
    if crate::permissions::PhaseRefusal::named_in(reason).is_some() {
        format!("denied '{tool_name}': {head}")
    } else {
        format!("denied '{tool_name}': {head} \u{00b7} /permissions")
    }
}

/// Classify a denied call for the transcript without changing the full,
/// model-visible tool result. A permission-mode mismatch is an expected policy
/// skip: show one quiet hint per turn, then suppress repeats. Hook blocks,
/// explicit user denials, and other exceptional reasons remain warnings. A
/// skip an unattended run's hold made names the hold and the way past it,
/// not `/permissions`, which cannot lift it (t-117004); a skip the architect
/// PLAN/VERIFY phase made names the phase, which runs read-only whatever the
/// session's mode, and no permission change lifts it either (t-132606).
fn permission_denial_notice(
    tool_name: &str,
    reason: &str,
    mode_denial_seen: bool,
) -> Option<(SystemLevel, String)> {
    let tool_name = core_types::tool_names::wire_tool_name(tool_name);
    let mode_notice = (|| {
        let (active, required) = denial_modes(reason)?;
        if crate::permissions::PhaseRefusal::named_in(reason).is_some() {
            return Some(crate::permissions::PhaseRefusal::skipped_line(tool_name, required));
        }
        Some(crate::permissions::ReadOnlyHold::named_in(reason).map_or_else(
            || mode_skip_notice(tool_name, active, required),
            |hold| hold.skipped_line(tool_name, required),
        ))
    })();

    match mode_notice {
        Some(_) if mode_denial_seen => None,
        Some(text) => Some((SystemLevel::Info, text)),
        None => Some((SystemLevel::Warn, denial_banner(tool_name, reason))),
    }
}

fn denial_modes(reason: &str) -> Option<(&str, &str)> {
    let audit = denial_audit_class(reason)?;
    let modes = audit.strip_prefix("Permission audit: active mode is ")?;
    let (active, required) = modes.split_once("; required mode is ")?;
    let active = active.trim();
    let required = required.trim().trim_end_matches('.');
    let prelude = reason.split("Permission audit:").next()?.trim();
    if active.is_empty()
        || required.is_empty()
        || !prelude.contains(&format!("current mode is {active}"))
        || !prelude.contains(&format!("requires {required} permission"))
    {
        return None;
    }
    Some((active, required))
}

fn mode_skip_notice(tool: &str, active: &str, required: &str) -> String {
    format!("{active} mode skipped '{tool}' (needs {required}) · /permissions")
}

/// A session-mode refusal that the interactive permission switch can change.
/// Holds and phase restrictions keep their own explanation.
#[must_use]
pub fn adjustable_mode_skip<'a>(tool: &str, reason: &'a str) -> Option<(&'a str, &'a str, String)> {
    let (active, required) = denial_modes(reason)?;
    if crate::permissions::PhaseRefusal::named_in(reason).is_some() || crate::permissions::ReadOnlyHold::named_in(reason).is_some() {
        return None;
    }
    let notice = mode_skip_notice(core_types::tool_names::wire_tool_name(tool), active, required);
    Some((active, required, notice))
}

/// Model-visible body for a denied tool call (never the on-screen banner).
/// A denial is the user's decision, not a transient failure — without this
/// framing, weaker models re-issue the identical call and burn the turn.
fn denial_result_body(reason: &str) -> String {
    format!(
        "{reason}\nThis call was declined — adjust your approach (a different tool, a narrower \
         input, or ask what is permitted); do not retry the same call verbatim."
    )
}

/// The "Permission audit: …" sentence identifies a denial's (active mode,
/// required mode) class independent of the specific command/input, so
/// repeated denials of the same class can be folded per turn.
fn denial_audit_class(text: &str) -> Option<&str> {
    let start = text.find("Permission audit:")?;
    let rest = &text[start..];
    Some(rest.find(". ").map_or(rest, |end| &rest[..end]))
}


fn lifecycle_hook_outcome(result: &HookRunResult) -> &'static str {
    if result.is_cancelled() {
        "cancelled"
    } else if result.is_failed() {
        "failed"
    } else if result.is_denied() {
        "denied"
    } else {
        "allowed"
    }
}

/// Outcome of the `UserPromptSubmit` lifecycle hook for a turn.
enum PromptSubmitDecision {
    Proceed,
    Denied { reason: Option<String> },
}

fn user_prompt_submit_denial_message(reason: Option<&str>) -> String {
    match reason.map(str::trim).filter(|reason| !reason.is_empty()) {
        Some(reason) => format!("user prompt blocked by UserPromptSubmit hook: {reason}"),
        None => "user prompt blocked by UserPromptSubmit hook".to_string(),
    }
}

/// The longest a turn's first request waits for its turn-start judgment (the
/// skill suggestion). The window's hook holds a turn-start brief to the same
/// 800 ms of its 1.5 s reply. The judgment's own wall is ten seconds, and on
/// 2026-10-27 a remote judge answered in 6.6–6.8 s while the first request
/// sat unsent. A judgment that lands later rides the turn's next request
/// instead ([`PendingTurnNote`]), and a judgment that keeps landing later is
/// not waited for at all ([`ConversationRuntime::slow_turn_notes`]).
const TURN_START_JUDGMENT_WAIT: std::time::Duration = std::time::Duration::from_millis(800);

/// A turn-start judgment not yet installed. Every one is asked before the
/// first request waits, so they run side by side; the first request that
/// finds it landed carries its note, as a reminder behind the newest cache
/// breakpoint like every other turn note. A new turn drops it unread, and
/// the judgment still writes its own row.
#[derive(Debug)]
struct PendingTurnNote {
    prefix: &'static str,
    judged: tokio::task::JoinHandle<TurnNote>,
}

/// What a turn-start judgment answered, and whether it answered inside
/// [`TURN_START_JUDGMENT_WAIT`] of being asked.
#[derive(Debug)]
struct TurnNote {
    text: Option<String>,
    in_time: bool,
}

/// Coordinates the model loop, tool execution, hooks, and session updates.
#[allow(clippy::struct_excessive_bools)] // each bool is an independent feature gate threaded from settings, not a state machine
pub struct ConversationRuntime<C, T> {
    session: Session,
    api_client: C,
    tool_executor: T,
    permission_policy: PermissionPolicy,
    system_prompt: Arc<[String]>,
    /// Per-turn harness reminders (todo progress, hook context, …), toggled by
    /// [`Self::set_transient_system_reminder`] /
    /// [`Self::replace_transient_system_reminder_by_prefix`]. Sent as
    /// `ApiRequest::wire_reminders` and appended to the newest user-role wire
    /// message at lowering time — never to `system_prompt`, whose blocks sit
    /// in front of every message cache breakpoint: mutating system there
    /// re-billed the entire history (`system_changed`) each time a reminder
    /// refreshed.
    transient_reminders: Vec<String>,
    /// The reminders set for one turn ([`Self::set_turn_notice`]), each with
    /// the message that told it. One the transcript still holds is not written
    /// again until it is set anew, however long the turn runs.
    turn_notices: Vec<reminders::TurnNotice>,
    /// Slugs of memory entries whose full body is already persisted in this
    /// session's transcript. A plain re-appearing entry is omitted at the
    /// absorb seam unless it carries a contradiction or supersession warning,
    /// since its body is still in context. Derived from the transcript by
    /// [`recalled_slugs_from_session`] — at construction, on a session swap,
    /// after truncation or rollback, and after compaction — so an entry
    /// reseeds in full exactly when its body stops being there.
    recalled_memory_slugs: HashSet<String>,
    /// The connected gateways (`providers[]` rows) whose content filter
    /// refused a request because of the memory recalled into it. For the rest
    /// of this session they are asked without recall, so the refusal costs one
    /// request, not one per turn. First-party models never land here.
    recall_withheld_gateways: HashSet<String>,
    /// The check-shaped bash commands the open turn saw exit 0 after its last
    /// edit (see `conversation::verified_state`).
    verified_state: crate::verified_state::VerifiedStateLedger,
    /// The attempt this runtime is currently spending requests on — the key
    /// four ledgers join on (`crate::model_router::attempt`). Minted at every
    /// turn start by [`Self::begin_attempt`] and read by the recorders:
    /// `record_request_timing` stamps it on the timing row, and the deposit
    /// this runtime makes under [`Self::attempt_cache_scope`] puts it on the
    /// prompt-cache request rows. Empty until the first turn begins.
    attempt: String,
    /// The attempt a PARENT handed this runtime, if it is a spawned agent's:
    /// `<agentId>#<runGeneration>`, fixed for the whole run. A child that
    /// minted a turn key of its own would give its request rows a key the
    /// spawn record never carries, and the child's cost could not be added to
    /// the attempt that paid for it. `None` in the main session, which mints
    /// one turn key per user turn instead.
    inherited_attempt: Option<String>,
    /// The prompt-cache session id this runtime's requests are recorded under,
    /// when it is not [`Session::session_id`]. A spawned agent's cache is
    /// scoped to its AGENT id (`provider_client::prompt_cache_session_id`),
    /// while its `Session` carries an unrelated generated id — deposit under
    /// the wrong one and the request rows get no attempt at all.
    attempt_cache_scope: Option<String>,
    /// Query-aware persistent-memory retriever. Recalled entries are appended
    /// to the outgoing request's wire reminders only, so the base prompt and
    /// cacheable static prefix do not accumulate stale per-turn memory.
    ///
    /// `Arc` (not `Box`) so the streaming turn can `Arc::clone` it into a
    /// `spawn_blocking` recall, off the drive-loop thread (FREEZE-1). `recall`
    /// takes `&self`, so the shared handle is a drop-in for the prior owned box.
    memory_retriever: Option<Arc<dyn MemoryRetriever + Send + Sync>>,
    user_preference_source: Option<Arc<crate::memory::user_preferences::UserPreferenceSource>>,
    /// Seated beside the retriever and shown every recall after it settles;
    /// its answer is the order the turn reads. See [`crate::RecallSeat`].
    recall_seat: Option<Arc<dyn crate::RecallSeat>>,
    /// The reading this turn's seat last settled, so a turn asks it once per
    /// reading and not once per request ([`turn_support::SettledOnce`]).
    turn_settled: Arc<Mutex<Option<turn_support::SettledReading>>>,
    skill_suggestion_seat: Option<Arc<dyn crate::skill_rank::SkillSuggestionSeat>>,
    skill_suggestion_turn_start: Option<usize>,
    /// This turn's turn-start judgments not yet installed.
    pending_turn_notes: Vec<PendingTurnNote>,
    /// The turn-start judgments, by note prefix, whose last answer came
    /// after [`TURN_START_JUDGMENT_WAIT`]. The first request does not wait
    /// for these; one answer inside the wait puts the wait back. A judge
    /// that is always late would otherwise cost every turn the whole wait
    /// and still miss its first request.
    slow_turn_notes: HashSet<&'static str>,
    /// When this turn began and how long its turn-start judgments held it,
    /// for its requests' timing rows (t-78938).
    turn_clock: crate::request_timings::TurnClock,
    /// Seated beside the tools and handed each shell command before it runs
    /// and each text a tool hands back before the model reads it. See
    /// [`crate::ToolGuardSeat`].
    tool_guard_seat: Option<Arc<dyn crate::ToolGuardSeat>>,
    max_iterations: usize,
    /// Optional wall-clock deadline for the turn. Two callers set it: spawned
    /// sub-agents bound a straggler that overran its caller's wait window, and
    /// the interactive host sets `now + turn wall-clock budget` each turn as a
    /// runaway circuit breaker (see `turn_output_token_budget`). Checked at
    /// iteration boundaries of the turn loop; `None` is unbounded.
    deadline: Option<std::time::Instant>,
    /// Progress-gated deadline-extension policy. When the deadline passes but
    /// the turn produced fresh progress tool results since the last window, the
    /// streaming loop pushes the deadline out by `step` instead of stopping
    /// mid-work — at most `max` times per turn when somebody named a count, and
    /// with no cap otherwise: a deadline nobody named is a quiet window, and a
    /// turn that keeps making progress is not ended for its age (t-12076).
    /// `None` (the default, and always for sub-agents) keeps the deadline a
    /// wall. Set per turn by the interactive host from `ZO_DEADLINE_EXTENSIONS`
    /// / `ZO_DEADLINE_EXTENSION_SECS`, and off when the deadline is one the
    /// environment named (`ZO_TURN_DEADLINE_SECS`).
    deadline_extension: Option<config::DeadlineExtension>,
    /// Optional per-turn cumulative-output-token budget — the cost circuit
    /// breaker companion to [`Self::deadline`]. When a turn's output tokens
    /// (measured from turn start) cross this at an iteration boundary, the turn
    /// stops gracefully with [`BudgetExhausted::OutputTokens`] (work preserved,
    /// resumable), so an agentic loop that keeps generating without converging
    /// cannot silently burn tokens for hours. `None` is unbounded. Set by the
    /// interactive host each turn from `ZO_TURN_OUTPUT_TOKEN_BUDGET`.
    turn_output_token_budget: Option<u32>,
    /// Foreground invocation limits survive nested turn boundaries.
    invocation_iterations_remaining: Option<usize>,
    invocation_initial_iterations: Option<usize>,
    invocation_output_budget: Option<(u32, u32)>,
    /// Optional per-turn cumulative full-price-input-token budget — the third
    /// cost circuit breaker, covering the axis the other two miss: a
    /// cache-dead loop that re-sends the whole transcript uncached on every
    /// call burns millions of *input* tokens while generating little output
    /// and finishing well inside the wall clock. `input_tokens` excludes
    /// cache reads/writes on both provider normalizations, so a healthy
    /// cached turn stays far below any sane budget. `None` is unbounded. Set
    /// by the hosts each turn from `ZO_TURN_INPUT_TOKEN_BUDGET`.
    turn_input_token_budget: Option<u32>,
    max_tool_calls: usize,
    /// Upper bound on `TurnEnd`-hook continuations (Stop-loop). A `TurnEnd`
    /// hook can re-inject a `followupMessage` to keep the agent working; this
    /// caps how many times in a row that may happen before the turn returns.
    max_stop_loops: usize,
    usage_tracker: UsageTracker,
    hook_runner: HookRunner,
    /// Bounded `<system-reminder>` produced by `SessionStart` hooks'
    /// `additionalContext`, moved into `transient_reminders` on turn entry.
    pending_session_start_hook_context: std::sync::Mutex<Option<String>>,
    auto_compaction_input_tokens_threshold: u32,
    precompaction_input_tokens_threshold: u64,
    context_policy: ContextPolicy,
    /// Settings `autoCompactThresholdPercent` override (already clamped by the
    /// config parser). Kept alongside `context_policy` — which it was folded
    /// into at construction — because a live `/model` switch rebuilds the
    /// policy from the model family (`set_context_model`) and must re-apply
    /// the user's ceiling instead of silently reverting to the family default.
    full_compaction_override_percent: Option<u8>,
    /// Total input context window for the active model (tokens).
    context_window: u64,
    hook_abort_signal: HookAbortSignal,
    /// "Cancel the tool, keep the turn" signal. Distinct from
    /// `hook_abort_signal`, which ends the whole turn — see
    /// [`crate::tool_cancel`].
    tool_cancel_signal: crate::tool_cancel::ToolCancelSignal,
    session_tracer: Option<SessionTracer>,
    async_api_client: Option<Arc<dyn AsyncApiClient>>,
    /// The last request sent, where a screen that may ask a side question
    /// keeps it ([`Self::share_sent_request`]). Dangling when none does.
    last_sent: std::sync::Weak<Mutex<side_question::Sent>>,
    /// Optional dispatch function for parallel tool execution.
    /// When set, concurrency-safe tools (Read, Glob, Grep, etc.) are
    /// executed in parallel via `spawn_blocking` instead of sequentially.
    concurrent_dispatch: Option<ConcurrentDispatchFn>,
    concurrent_result_dispatch: Option<ConcurrentResultDispatchFn>,
    /// User-facing auto-compaction gate. Emergency/request-building compaction
    /// remains available to avoid provider context-window failures.
    auto_compaction_enabled: bool,
    /// Settings `specLiteralAutopatchEnabled`: whether a finished turn runs the
    /// spec-literal gate ([`turn_end::spec_literal_autopatch`]). Defaults off.
    spec_literal_autopatch_enabled: bool,
    /// Where the current turn stands in the answer to a refused request
    /// (`overflow_recovery`): the picture cap a refusal for bytes asked for,
    /// and whether the turn has compacted for it. Reset when a turn starts and
    /// read by `assemble_request`.
    overflow_recovery: overflow_recovery::OverflowRecovery,
    /// The next compaction's summary, written while the turn goes on.
    summary_ahead: Option<summary_ahead::SummaryAhead>,
    /// One-shot latch for the pre-compaction early-warning line. `true` once the
    /// heads-up ("Context nearing auto-compaction — threshold M%…") has surfaced for the
    /// current context segment, so it fires exactly once as the session climbs
    /// toward the full-compaction ceiling instead of every turn. Re-armed
    /// (`false`) in `finish_compaction_swap` when a real compaction shrinks the
    /// transcript back below the ceiling, so the next approach warns again.
    precompaction_warned: bool,
    /// The last warning of a failed hook, by the tool it ran after and whether
    /// that tool failed (see `failed_hook_warning`), and by its own words that
    /// of an input a patch did not take (see `unapplied_input_warning`).
    failed_hooks_told: HashMap<(String, bool), String>,
    /// Mid-turn steering messages typed by the user while a streaming turn is
    /// in flight. Drained at each tool-result boundary and folded into the
    /// last (tool-result) message as extra text blocks, so the user/assistant
    /// alternation the API requires is never broken. The TUI command pump
    /// pushes into this via [`ConversationRuntime::steering_handle`].
    steering: SteeringQueue,
    window_notices: WindowNotices,
    /// Told the exact steers a boundary just drained — the moment a message a
    /// parent posted was READ by this turn (t-2513 contract 2: the receipt
    /// moves from `queued` to `consumed` here and nowhere else). `None` for
    /// every host that does not report receipts.
    steering_observer: Option<SteeringObserver>,
    /// Background-agent completions staged for mid-turn delivery while a turn
    /// is in flight. Drained at the same tool-result boundary as `steering`
    /// and folded as extra text blocks (CC's task-notification contract), so a
    /// main model that keeps working after spawning learns of finished agents
    /// without ending its turn. The host pushes via
    /// [`ConversationRuntime::agent_notification_inbox`] and re-queues
    /// whatever the turn never folded as follow-up turns.
    agent_notifications: AgentNotificationInbox,
    /// [`Self::run_turn`] uses this to allow question and promise checks on
    /// autonomous turns. The host also uses it to set attendance.
    autonomous_surface: bool,
    /// Plain output hosts opt out of promise retries even though they stream.
    streaming_promise_check_enabled: bool,
    /// How often the current turn made each call, by its fingerprint
    /// ([`Self::note_finished_call`]). The microcompact thrash-escape asks
    /// whether one repeats, the step governor how often. Cleared at each turn
    /// start.
    tool_fingerprint_counts: HashMap<u64, usize>,
    /// Lines `read_file` results showed during the current turn, keyed by
    /// path. Distinct, non-overlapping windows are progress; fully covered
    /// rereads are token leaks and get a range-aware advisory.
    read_file_ranges_by_path: HashMap<String, Vec<std::ops::Range<usize>>>,
    /// Paths whose covered-range reread advisory was already emitted this turn.
    /// Used only to avoid a wall of duplicate advisory text.
    read_file_redundant_advised_paths: HashSet<String>,
    /// `path → fingerprints of the non-mutating calls that touched it`.
    ///
    /// Exists so a successful edit can forgive the re-reads of *that file* without
    /// forgiving every other file's. Measured: across this repository's twelve
    /// longest sessions, 641 `read_file` calls repeated an identical input — about
    /// 6% of all tool calls — because every successful edit wiped the whole
    /// repetition tally, and a long editing session is nothing but successful
    /// edits. See [`Self::note_finished_call`].
    read_fingerprints_by_path: HashMap<String, HashSet<u64>>,
    /// Fingerprints of this turn's non-mutating calls that name no path —
    /// commands and searches. A successful mutation forgives them all: the
    /// same test command run again after an edit is a re-check, not a loop.
    pathless_fingerprints: HashSet<u64>,
    /// How many tool batches in a row held exactly one read-only call. The
    /// prompt asks for independent reads in one message; the day before r40
    /// had 83% of tool batches carrying a single call (694 of 837, counted by
    /// `tools/tool-habits-r40.py`). At [`repetition::SERIAL_READS_NUDGE_AT`]
    /// the harness says so once, on the result the model is about to read.
    /// Reset with the other per-turn tallies.
    serial_read_batches: u8,
    /// Whether this turn already had its one nudge.
    serial_reads_nudged: bool,
    /// Who can stop this turn ([`Attendance`]). An unattended turn that goes
    /// round is ended ([`going_round`]); an attended one is not — the person at
    /// the keyboard is the breaker there, the way it is in Claude Code and Codex.
    attendance: Attendance,
    /// Consecutive rounds on which the tier-1 microcompact fired without the
    /// session dropping back under its trim floor — the microcompact-thrashing
    /// signal (read files → clear their bodies → the model re-reads them). Reset
    /// when the pressure clears (context falls under the trim floor) or when a
    /// full compaction actually summarizes the transcript. At
    /// [`MICROCOMPACT_THRASH_PROMOTION`] the compaction gate promotes to full
    /// compaction so tool-result trimming can no longer starve the
    /// LLM-summarize path that ends the loop.
    consecutive_microcompacts: usize,
    /// Stretches of the transcript, each `[frontier, length then)` of one
    /// microcompact on a model that binds thinking to its prefix, whose
    /// thinking the provider has dropped: the firing changed the prefix every
    /// block there was produced under, and `drop_block`
    /// (`api::providers::anthropic::bind_thinking_for_wire`) has the provider
    /// drop such a block, unbilled, on every request after. The trim's next
    /// quote counts that thinking neither as saved nor as re-written. Sorted
    /// and disjoint; kept in memory only, so empty again after a full
    /// compaction, `replace_session` or a restart (t-78937).
    dropped_thinking_spans: Vec<std::ops::Range<usize>>,
    /// The provider's count of the latest answered request over the local
    /// `chars / 4` estimate of the same prefix, measured where nothing had
    /// rewritten that prefix yet — the microcompact gate's first step. It
    /// turns a budget written in tokens (the trim's floor, the kept tail)
    /// into the estimate's unit. `None` before a fresh measurement and again
    /// after a model switch or a full compaction; kept in memory only
    /// (t-78937).
    context_estimate_ratio: Option<f64>,
    /// The preflight figure right after the last full compaction, on the
    /// estimate the next preflight starts from. Warn and Auto skip another
    /// proactive compaction if the floor already met their threshold. Every
    /// full compaction rewrites it; a replaced session drops it.
    post_compaction_context_tokens: Option<u64>,
    /// The permission denials this turn was told of, by (tool, audit class) —
    /// the audit class is the "Permission audit: active mode is X; required mode
    /// is Y" sentence, which is identical across *different* inputs denied by
    /// the same mode. The first denial of a class keeps its full reason;
    /// later ones fold to one line (mode denials are deterministic, so a wall
    /// of repeats only bloats the transcript). Cleared at each turn start.
    mode_denials_told: HashSet<(String, String)>,
    /// Set when a turn ended on a harness budget closer, so the NEXT
    /// turn carries the continuation reminder naming that closer as a harness
    /// cutoff rather than the model's own decision to quit. Deliberately NOT
    /// cleared by the per-turn reset (it is written at the end of one turn and
    /// read at the start of the next); consumed by
    /// [`Self::install_turn_budget_continuation_reminder`]. A turn that went
    /// round does not set it: the next one is not to go on where it stopped.
    budget_closer_pending: bool,
    /// The files this turn's own file tools wrote, as each tool left it — the
    /// only files the spec-literal gate may rewrite (t-132606). Started over
    /// with each turn; kept only while the gate is on.
    turn_writes: turn_end::TurnWrites,
    /// When set, the tool the agent must call before the turn can end (workflow
    /// 8c). After the natural loop, if the agent has not called it, `run_turn`
    /// forces one final turn with `tool_choice = Tool { name }` so a schema
    /// phase always yields a captured `StructuredOutput` tool input. `None`
    /// (the default for the main loop and every free-text agent) is a no-op.
    structured_output_tool: Option<String>,
    /// Whether this turn is a helper's ([`Self::run_turn`]): nobody sends its words
    /// again or types `/compact`, and nobody is there to ask.
    helper_turn: bool,
    /// Whether this leg goes on with a helper's turn, for a stop hook asked for it.
    /// In a session each leg counts as a turn of its own.
    follow_up_leg: bool,
    /// Stable logical workspace directory for this session, used to root the
    /// durable external traces (`.zo/turns/`). `None` falls
    /// back to the live process cwd. This must be set when the process cwd can
    /// diverge from the workspace — `EnterWorktree` calls `set_current_dir` — so
    /// the trace *producers* write to the same `.zo/` their *readers* later
    /// read. See [`Self::set_workspace_cwd`].
    workspace_cwd: Option<std::path::PathBuf>,
    /// Last process working directory this runtime observed, for
    /// [`Self::fire_cwd_changed_if_moved`]. `None` until the first look.
    last_observed_cwd: Option<std::path::PathBuf>,
    /// Transcript length already scanned for `FileChanged`. Everything past it
    /// is a batch's new results; see [`Self::fire_file_changed_for_new_edits`].
    file_change_watermark: usize,
    /// Todo statuses as of this turn's entry, keyed by item text, for
    /// [`Self::fire_todo_lifecycle_hooks`]. Seeded at turn start so a plan
    /// written by the FIRST tool batch still reads as created.
    todo_baseline: std::collections::BTreeMap<String, crate::todo_progress::TodoStatus>,
    /// The session's base model id (set by [`Self::set_context_model`] and at
    /// construction from the feature config). Kept so the loop can identify the
    /// active model family — the only reason the runtime needs the raw string,
    /// which `context_policy`/`context_window` do not retain. `None` when the
    /// host never told the runtime its model (bare test harnesses); the
    /// refusal-fallback path then stays inert. See [`Self::decide_refusal_fallback`].
    context_model: Option<String>,
    /// Per-turn model override plumbed onto every [`ApiRequest`] as
    /// `model_override`. `Some` means an Anthropic safety-classifier refusal
    /// (`stop_reason: "refusal"`) on a Fable/Mythos turn has been retried once on
    /// [`REFUSAL_FALLBACK_MODEL`] this turn — so it doubles as the "already
    /// fell back this turn" flag that caps the fallback at one. Reset at every
    /// turn start (`begin_streaming_turn`), so a fallback is
    /// scoped to the turn it fired on and never permanently swaps the model.
    refusal_fallback_model: Option<String>,
    /// Whether the current PUBLIC turn already spent its one same-model retry
    /// after a non-Fable classifier decline. See
    /// [`RefusalDecision::RetrySameModel`].
    refusal_same_model_retry_used: bool,
    /// Whether the current PUBLIC turn has armed [`Self::refusal_fallback_model`]
    /// at least once. Set only when [`Self::decide_refusal_fallback`] returns
    /// `Retry`; folded and cleared at the next public turn begin so
    /// auto-continuations never double-count the same user turn.
    refusal_turn_hit: bool,
    /// Number of consecutive completed PUBLIC turns that hit the refusal
    /// fallback. A clean completed turn resets this to zero when the next public
    /// turn begins. The running value lets the current turn enter refusal-dry as
    /// soon as it becomes the second consecutive refusal turn.
    refusal_consecutive_turns: u8,
    /// Session-scoped instant until which Fable/Mythos is presumed sticky on
    /// the accumulated context. While active, each leg that would otherwise run
    /// a Fable/Mythos model on the native client pre-arms the Opus family head;
    /// once elapsed,
    /// the next begin clears it and probes Fable normally. Process memory only,
    /// deliberately not persisted across restarts.
    refusal_dry_until: Option<std::time::Instant>,
    /// One-shot latch consumed by the turn loop to emit the refusal-dry warning
    /// before the first pre-armed request. Unlike quota pre-arm notices, later
    /// turns in the same refusal cooldown remain silent.
    refusal_prearm_notice_pending: bool,
    /// Whether this refusal-dry window has already latched its one pre-arm
    /// warning. Separate from `pending` so consuming the warning cannot cause a
    /// later dry turn begin to latch it again.
    refusal_prearm_notice_latched: bool,
    /// Whether THIS public turn has already spent its one context-cleaning
    /// retry: when a refusal has no fallback left to try, the turn drops the
    /// earlier declined exchange still in history and asks the same model once
    /// more (a sticky classifier reads the whole context). Capped at one per
    /// turn and reset at every public turn begin, like the same-model retry.
    /// See [`RefusalDecision::RetryCleaned`].
    refusal_context_clean_used: bool,
    /// The refusal ladder's switching mode — `smart.classifierFallback`, under
    /// the launch's `--classifier-fallback` (t-6747). See [`ClassifierFallback`].
    classifier_fallback: ClassifierFallback,
    /// Whether the person answered a refusal's switch question "this turn and
    /// from now on" in this model world: later refusals switch without asking
    /// again, and the session cooldown may pre-arm. Cleared with the model.
    refusal_switch_consented_for_session: bool,
    /// Whether the person answered it for THIS public turn — a later rung of
    /// the same turn (the cross-provider handoff) switches without asking twice.
    refusal_switch_consented_for_turn: bool,
    /// Whether the person answered "stay" this turn: no rung switches again
    /// until the next public turn, as under `off`.
    refusal_switch_refused_for_turn: bool,
    /// The route a switching rung would have taken this turn had somebody
    /// been at the keyboard to ask (t-7153, `ask` unattended): named when
    /// the decline is surfaced, so the turn says why it stayed.
    refusal_switch_unasked_to: Option<String>,
    /// Whether this public turn already asked about the declined request's
    /// images — asked once, whatever the answer.
    refusal_images_asked_for_turn: bool,
    /// Whether this public turn already spent its one compacted retry (the
    /// ladder's last rung, t-10956). Reset at every public turn begin, like
    /// the same-model retry.
    refusal_compaction_used: bool,
    /// The compacted retry this turn made, for its turn record: what the
    /// compaction cost and whether the retry cleared the decline. Cleared at
    /// every public turn begin.
    refusal_compaction: Option<crate::turn_trace::RefusalCompaction>,
    /// The decline the ladder last surfaced with nowhere to go, kept across
    /// turns so the same decline coming back for the same conversation is not
    /// walked from the first rung again (t-15890). Process memory only, like
    /// the cooldown; cleared with the model world and by a public turn that
    /// did not surface it. See [`fallback::SurfacedDecline`].
    surfaced_decline: Option<fallback::SurfacedDecline>,
    /// Where the latest request went, as its client said when it went out (t-57512).
    sent_to: Option<fallback::RequestDestination>,
    /// The category of the refusal that armed [`Self::refusal_dry_until`]:
    /// the pre-arm routes that category, and only a routed one arms it.
    refusal_dry_category: Option<String>,
    /// The rung the step governor moved this turn's requests to
    /// (`step_effort.rs`, `apply_step_move`), plumbed onto [`ApiRequest`] as
    /// `model_override` (below the refusal fallback in precedence — a refusal
    /// on the moved model must still swap to the safe fallback). Same-provider
    /// only: this rides the bound client's wire model id, it never swaps
    /// clients. Cleared where the next turn begins, see
    /// [`Self::begin_turn_escalation`].
    escalation_model_override: Option<String>,
    /// Cross-provider client the turn loop swaps to when the main model's
    /// subscription/quota window is exhausted — a `RateLimit` failure that
    /// survived the retry budget and would otherwise kill the turn. Carries the
    /// client plus its model id (for the notice). Installed by the host on every
    /// turn entry: the top-ranked
    /// *different-provider* alternative for the main model, or `None` when Smart
    /// routing is off, the quota-fallback feature is disabled, the pool is
    /// single-provider, or the other provider's client cannot be built. `None`
    /// keeps the pre-feature behavior — a quota-exhausted turn fails as before.
    /// See [`Self::set_quota_fallback_client`].
    quota_fallback_client: Option<(Arc<dyn AsyncApiClient>, String)>,
    /// Cross-provider client the refusal path hands the turn to when the active
    /// model's safety classifier declines and the catalog's refusal fallback for
    /// it is on another provider (Opus → an OpenAI/Google peer). Installed by the
    /// host every turn entry, resolved from the refused model's
    /// [`api::refusal_fallback_candidates`] list (first connected cross-provider
    /// candidate), or `None` when Smart routing is off or no other provider is
    /// connected. Separate from [`Self::quota_fallback_client`] because the two
    /// are chosen differently — the router picks the quota peer, the catalog
    /// list picks the refusal candidate — but both ride the SAME swap machinery
    /// via [`Self::active_cross_fallback`]. See [`Self::set_refusal_fallback_client`].
    refusal_fallback_client: Option<(Arc<dyn AsyncApiClient>, String)>,
    /// Which installed cross-provider client THIS turn is running on, or `None`
    /// on the native client. Set when a mid-turn quota exhaustion or a doubly-
    /// refused cross-provider handoff swaps to a fallback, or at turn start when
    /// a session cooldown (quota or refusal) pre-arms one. Doubles as the
    /// one-shot cap: a fallback that itself fails ends the turn (no second
    /// fallback), and it routes both the request dispatch and
    /// [`Self::effective_request_model`] through the active client so the
    /// refusal path judges the *active* model. Reset at turn start unless a
    /// cooldown re-arms it. See [`Self::begin_turn_quota_fallback`],
    /// [`Self::begin_turn_refusal_fallback`] and [`Self::decide_quota_escape`].
    active_cross_fallback: Option<fallback::CrossFallback>,
    /// Session-scoped instant until which the main model is presumed
    /// quota-exhausted. Set when a fallback fires (the provider's `retry_after`
    /// hint if any, else [`QUOTA_FALLBACK_DEFAULT_COOLDOWN`]). While in the
    /// future the next turns pre-arm straight onto the fallback client without
    /// re-spending the main model's retry budget just to rediscover the wall is
    /// still up; once elapsed the session returns to the main model and this
    /// clears. Process memory only — deliberately NOT persisted across restarts
    /// (a fresh binary should re-probe the main model).
    quota_dry_until: Option<std::time::Instant>,
    /// One-shot latch set when a turn pre-arms onto the fallback from the
    /// session cooldown, consumed by the turn loop to emit the short pre-arm
    /// notice exactly once at the top of the turn (the mid-turn swap has its own
    /// louder warn line, so this only covers the "already cooling down" entry).
    quota_prearm_notice_pending: bool,
    /// How close to a quota window's reset the turn loop will HOLD on the main
    /// model instead of swapping to the cross-provider fallback. When a hard
    /// `RateLimit` fires and the exhausted window lifts within this band, the
    /// turn sleeps out the wait and re-requests on the SAME model — no provider
    /// swap, no cooldown recorded — so a session on its configured model isn't
    /// bumped to another provider for a wall that was about to clear anyway.
    /// `ZERO` disables the band (pure fallback, the pre-feature behavior). Set
    /// by the host from `smart.quotaWaitBandMinutes`. See
    /// [`Self::decide_quota_escape`].
    quota_wait_band: std::time::Duration,
    /// One-shot cap: set when a turn has already waited out a quota window once,
    /// so a window that 429s AGAIN right after its nominal reset (a lying header
    /// or a still-rolling window) falls through to the fallback instead of
    /// looping the wait forever. Reset at turn start.
    quota_waited_this_turn: bool,
    /// Lighter same-provider model this turn was demoted onto after the provider
    /// shed the heavier one (HTTP 529 / `overloaded_error`) or its server dropped
    /// the request and a 5xx outlived its retry ladder. Highest-precedence
    /// wire-model override for the rest of the turn — see
    /// [`Self::assemble_request`]'s `model_override`.
    ///
    /// Capacity shedding is tier-shaped, not account-shaped: measured on the
    /// reported failure, every Opus request was refused while a Haiku sub-agent on
    /// the SAME account succeeded in the same second. So the request that gets
    /// through is a lighter one, which is exactly what the error's own hint
    /// advises and what no layer used to do — the turn just died instead.
    overload_demotion_model: Option<String>,
    /// One-shot cap for [`Self::overload_demotion_model`]: one demotion per turn,
    /// so a lighter tier that is ALSO shed escalates to the cross-provider
    /// fallback rather than walking the ladder to nothing inside one turn.
    /// Reset at turn start.
    overload_demoted_this_turn: bool,
    /// The step effort governor the host installed for this turn, with its
    /// counters: the effort each request carries is decided here per step
    /// (`conversation/step_effort.rs`). `None` — every host that never asked,
    /// sub-agents included — leaves the client's own effort on every request.
    step_effort: Option<step_effort::StepEffortState>,
    empty_retry_effort_cap: Option<::api::EffortLevel>,
    /// Empty answers in a row to the request the turn is on: what the screen
    /// row counts its attempts from. An answer with content, and a new turn,
    /// start it over.
    empty_answers: usize,
}

enum EmptyAssistantAction {
    Retry,
    ContinueOnce,
    /// The ladder is spent and the turn goes on at the other provider's
    /// model (`decide_no_answer_handover`): `from` gave no answer in
    /// `attempts` requests, and the next turn starts on `home`.
    HandOver {
        from: String,
        to: String,
        home: String,
        attempts: usize,
    },
    Exhausted {
        attempts: usize,
    },
}

fn pre_hook_denial_outcome(
    pre_hook_result: &HookRunResult,
    tool_name: &str,
) -> Option<PermissionOutcome> {
    let tool_name = core_types::tool_names::wire_tool_name(tool_name);
    if pre_hook_result.is_cancelled() {
        Some(PermissionOutcome::Deny {
            reason: format_hook_message(
                pre_hook_result,
                &format!("PreToolUse hook cancelled tool `{tool_name}`"),
            ),
        })
    } else if pre_hook_result.is_failed() {
        Some(PermissionOutcome::Deny {
            reason: format_hook_message(
                pre_hook_result,
                &format!("PreToolUse hook failed for tool `{tool_name}`"),
            ),
        })
    } else if pre_hook_result.is_denied() {
        Some(PermissionOutcome::Deny {
            reason: format_hook_message(
                pre_hook_result,
                &format!("PreToolUse hook denied tool `{tool_name}`"),
            ),
        })
    } else {
        None
    }
}

/// The waves a batch runs in: maximal runs of consecutive tools that are
/// allowed and ride a wave (reads, spawns), two or more long, in model order.
/// An ordered tool — Bash, Edit — or a denied one ends a run and runs alone at
/// its own place in the order, so `Edit -> Read` observes the edit and
/// `Bash -> Agent` starts after the shell. A wave runs when the serial pass
/// reaches its first tool, never earlier; the caller caps each wave at
/// [`MAX_PARALLEL_SAFE_TOOL_DISPATCHES`].
fn parallel_waves<'a>(
    tools: impl IntoIterator<Item = (usize, &'a str, &'a PermissionOutcome)>,
) -> Vec<Vec<usize>> {
    let mut waves = Vec::new();
    let mut run: Vec<usize> = Vec::new();
    for (idx, tool_name, outcome) in tools {
        if matches!(outcome, PermissionOutcome::Allow) && rides_a_wave(tool_name) {
            run.push(idx);
        } else if run.len() >= 2 {
            waves.push(std::mem::take(&mut run));
        } else {
            run.clear();
        }
    }
    if run.len() >= 2 {
        waves.push(run);
    }
    waves
}

fn take_truncation_continuation(
    stop_reason: Option<&str>,
    truncation_continuations: &mut usize,
) -> bool {
    if stop_reason.is_some_and(is_truncation_stop_reason)
        && *truncation_continuations < MAX_TRUNCATION_CONTINUATIONS
    {
        *truncation_continuations += 1;
        true
    } else {
        false
    }
}

/// What a result says that a hook turned into an error after it had taken a
/// picture: its own words may still speak of one.
const PICTURE_NOT_SHOWN: &str = "[Its picture is not shown: an error holds words only.]";

fn tool_result_message(
    tool_use_id: &str,
    tool_name: &str,
    output: String,
    is_error: bool,
    images: Vec<(String, String)>,
    kind: ToolTextKind,
) -> ConversationMessage {
    let message = if images.is_empty() {
        ConversationMessage::tool_result(tool_use_id, tool_name, output, is_error)
    } else if is_error {
        // An error is told in words alone: Claude refuses a request whose error
        // result holds a picture, and the conversation would hold it for good.
        ConversationMessage::tool_result(tool_use_id, tool_name, format!("{output}\n{PICTURE_NOT_SHOWN}"), is_error)
    } else {
        ConversationMessage::tool_result_with_images(tool_use_id, tool_name, output, is_error, images)
    };
    match kind {
        ToolTextKind::Declined => message.with_decline(core_types::session::DeclineKind::ToolPolicy),
        ToolTextKind::NotRun => message.with_decline(core_types::session::DeclineKind::NotRun),
        ToolTextKind::Answer | ToolTextKind::Failure => message,
    }
}

const REPEATED_TOOL_FAILURE_HINT: &str = "<system-reminder>This tool has failed 3 consecutive times. Check its exact schema/arguments or switch approach before retrying.</system-reminder>";

/// Count batches, not parallel calls: any success or different tool breaks
/// the streak. The hint goes on the third batch's last model-facing result.
#[derive(Default)]
struct ToolFailureStreak {
    tool_name: String,
    batches: usize,
}

impl ToolFailureStreak {
    fn note_batch(&mut self, earlier_results: &[ConversationMessage], last: &mut ConversationMessage) {
        let [ContentBlock::ToolResult { tool_name, output, is_error: true, .. }] = last.blocks.as_mut_slice() else {
            self.batches = 0;
            return;
        };
        if !earlier_results.iter().all(|result| {
            matches!(result.blocks.as_slice(),
                [ContentBlock::ToolResult { tool_name: name, is_error: true, .. }]
                    if name.as_str() == tool_name.as_str())
        }) {
            self.batches = 0;
            return;
        }
        if self.tool_name != *tool_name {
            self.tool_name.clone_from(tool_name);
            self.batches = 0;
        }
        self.batches = self.batches.saturating_add(1);
        if self.batches == 3 {
            output.push('\n');
            output.push_str(REPEATED_TOOL_FAILURE_HINT);
        }
    }
}


/// The transient channel a fresh runtime starts with.
///
/// If this runtime is built from an already-compacted session (a cold
/// `--resume`), re-inject the compaction reminder: the live one added by
/// `finish_auto_compaction` lived only in memory and is gone after a restart,
/// so without this the resumed model has no idea its context was compacted —
/// nor that the pre-compaction detail is recoverable from the vault via
/// `session_recall` (LAVA cross-session no-loss). Seeded into the transient
/// channel (not `system_prompt`) so a later `finish_compaction_swap` round
/// replaces it instead of duplicating it, and the system blocks stay frozen for
/// the prefix cache.
fn resume_compaction_reminders(session: &Session) -> Vec<String> {
    if session.compaction.is_some() {
        vec![COMPACTION_RESUME_REMINDER.to_string()]
    } else {
        Vec::new()
    }
}

/// Rebuild the recall dedup state from a transcript: the slugs whose FULL
/// body is persisted in it.
///
/// The state has to be derived rather than carried, because a runtime outlives
/// the session it was built with. A cold `/resume` builds a new runtime over a
/// transcript that already holds its bodies (starting empty would re-inject
/// them), while `/new`, fast resume and session switching swap a transcript
/// holding none into a live runtime (keeping the old set would leave a pointer
/// aimed at a body no longer in context). Reading the transcript answers both,
/// and answers compaction too: whatever the preserved tail kept is still there.
fn recalled_slugs_from_session(session: &Session) -> HashSet<String> {
    let mut seen = HashSet::new();
    for message in session.messages.iter() {
        if message.role != MessageRole::System {
            continue;
        }
        for block in &message.blocks {
            if let ContentBlock::Text { text } = block {
                crate::memory::recall::collect_recalled_full_entry_slugs(text, &mut seen);
            }
        }
    }
    seen
}

fn is_edit_or_write_tool(tool_name: &str) -> bool {
    // Single source of truth shared with the microcompact trim
    // (`compact::is_edit_result_tool`): both layers must agree on exactly which
    // tools record a file mutation, or one could trim a result the other counts
    // as an edit. See `EDIT_RESULT_TOOL_NAMES`.
    crate::compact::is_edit_result_tool(tool_name)
}

/// Shared queue of mid-turn steering messages. A cloneable handle so the TUI
/// command pump can push while the streaming turn holds `&mut self`.
pub type SteeringQueue = Arc<Mutex<Vec<String>>>;

/// The latest unacknowledged window notice. A new allocation identifies each
/// delivery, including two successive notices with identical text.
#[derive(Clone, Default)]
pub struct WindowNotices(Arc<Mutex<Option<Arc<str>>>>);

impl WindowNotices {
    /// Replace an older pending notice, leaving user steering untouched.
    pub fn offer(&self, text: String) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(text.into());
    }

    fn snapshot(&self) -> Option<Arc<str>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn has_unread(&self) -> bool {
        self.snapshot().is_some()
    }

    fn acknowledge(&self, sent: &Arc<str>) {
        let mut pending = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending
            .as_ref()
            .is_some_and(|notice| Arc::ptr_eq(notice, sent))
        {
            *pending = None;
        }
    }

    /// Recover a notice whose request never completed.
    pub fn take_unread(&self) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .map(|text| text.to_string())
    }
}

/// Told the steers a boundary drained, in the order they were read. Installed
/// by a host that reports receipts ([`ConversationRuntime::with_steering_observer`]).
pub type SteeringObserver = Arc<dyn Fn(&[String]) + Send + Sync>;

/// What a staged [`AgentNotification`] actually reports. The two kinds share
/// one inbox so the ORDER a sub-agent's mid-run messages and its final
/// completion reach the main model is the order they happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentNotificationKind {
    /// A background agent reached a terminal state (CC's task-notification).
    Completion,
    /// A still-RUNNING sub-agent pushed a message upstream to the parent
    /// conversation. Carries the sender's agent id so the host can cap how
    /// many of its messages may sit pending in one turn (a runaway agent must
    /// not be able to flood the main context).
    Message { agent_id: String },
}

/// A sub-agent event staged for **mid-turn delivery** to the main model (CC's
/// task-notification contract). `text` is the full model-facing message built
/// by the host at event time; `label`/`status` survive so a notification the
/// turn never reached a boundary to fold can be re-queued as a
/// follow-up-turn agent-result card instead.
#[derive(Debug, Clone)]
pub struct AgentNotification {
    /// Sub-agent display label (e.g. `runtime-scout`).
    pub label: String,
    /// Terminal status driving the card tint on both delivery paths.
    pub status: crate::message_stream::AgentResultStatus,
    /// Full model-facing message: for a completion the
    /// `[background agent … finished …]` header followed by the (elided)
    /// result body; for a message the teammate framing built by the host.
    pub text: String,
    /// Completion vs mid-run message — drives the preamble in
    /// `agent_notification_text` and the host's per-agent pending cap.
    pub kind: AgentNotificationKind,
    /// What the finished helper's run cost, already spelled by
    /// `core_types::helper_run` — the card's `Done (…)` line. `None` for a
    /// mid-run message and for a completion nothing was measured for.
    pub summary: Option<String>,
}

/// Shared inbox of background-agent completions awaiting mid-turn delivery.
/// The host's completion consumer pushes while the turn holds `&mut self`
/// (same shape as [`SteeringQueue`]); the turn drains at each tool-result
/// boundary. Whatever is still here when the turn ends is the host's to
/// re-queue as follow-up turns — exactly-once by construction: one inbox, and
/// the two drain points never run concurrently.
pub type AgentNotificationInbox = Arc<Mutex<Vec<AgentNotification>>>;

impl<C, T> ConversationRuntime<C, T>
where
    C: ApiClient,
    T: ToolExecutor,
{
    #[must_use]
    pub fn new(
        session: Session,
        api_client: C,
        tool_executor: T,
        permission_policy: PermissionPolicy,
        system_prompt: Vec<String>,
    ) -> Self {
        Self::new_with_features(
            session,
            api_client,
            tool_executor,
            permission_policy,
            system_prompt,
            &RuntimeFeatureConfig::default(),
        )
    }

    #[must_use]
    pub fn new_with_features(
        session: Session,
        api_client: C,
        tool_executor: T,
        permission_policy: PermissionPolicy,
        system_prompt: Vec<String>,
        feature_config: &RuntimeFeatureConfig,
    ) -> Self {
        let context_window = feature_config
            .model()
            .map_or(200_000, ::api::context_window_for_model);
        Self::new_with_context_window(
            session,
            api_client,
            tool_executor,
            permission_policy,
            system_prompt,
            feature_config,
            context_window,
        )
    }

    /// Like [`Self::new_with_features`] but accepts an explicit
    /// `context_window` so callers that know the real selected model
    /// can pass the correct value instead of relying on
    /// `feature_config.model()` which may be `None`.
    #[must_use]
    // The length is a flat field list, not branching logic: every line is one
    // slot of a struct whose fields are independent feature gates.
    #[allow(clippy::too_many_lines)]
    pub fn new_with_context_window(
        session: Session,
        api_client: C,
        tool_executor: T,
        permission_policy: PermissionPolicy,
        system_prompt: Vec<String>,
        feature_config: &RuntimeFeatureConfig,
        context_window: u64,
    ) -> Self {
        let initial_message_count = session.messages.len();
        let usage_tracker = UsageTracker::from_session(&session);
        let full_compaction_override_percent = feature_config.auto_compact_threshold_percent();
        let context_policy = ContextPolicy::for_model(feature_config.model())
            .with_full_compaction_override(full_compaction_override_percent);
        let compaction_window =
            compaction::auto_compaction_window_for_model(context_window, feature_config.model());
        let transient_reminders = resume_compaction_reminders(&session);
        let recalled_memory_slugs = recalled_slugs_from_session(&session);
        let mut hook_runner = HookRunner::from_feature_config(feature_config);
        hook_runner.bind_session(&session);
        hook_runner.set_permission_mode(permission_policy.active_mode().as_str());
        hook_runner.set_file_root(tool_executor.workspace_root());
        Self {
            session,
            api_client,
            tool_executor,
            permission_policy,
            system_prompt: Arc::from(system_prompt),
            transient_reminders,
            turn_notices: Vec::new(),
            recalled_memory_slugs,
            recall_withheld_gateways: HashSet::new(),
            verified_state: crate::verified_state::VerifiedStateLedger::new(),
            attempt: String::new(),
            inherited_attempt: None,
            attempt_cache_scope: None,
            memory_retriever: None,
            user_preference_source: None,
            recall_seat: None,
            turn_settled: Arc::default(),
            skill_suggestion_seat: None,
            skill_suggestion_turn_start: None,
            pending_turn_notes: Vec::new(),
            slow_turn_notes: HashSet::new(),
            turn_clock: crate::request_timings::TurnClock::default(),
            tool_guard_seat: None,
            max_iterations: default_max_iterations(),
            deadline: None,
            deadline_extension: None,
            turn_output_token_budget: None,
            invocation_iterations_remaining: None,
            invocation_initial_iterations: None,
            invocation_output_budget: None,
            turn_input_token_budget: None,
            max_tool_calls: usize::MAX,
            max_stop_loops: DEFAULT_MAX_STOP_LOOPS,
            usage_tracker,
            hook_runner,
            pending_session_start_hook_context: std::sync::Mutex::new(None),
            auto_compaction_input_tokens_threshold: auto_compaction_threshold_from_env_or_policy(
                compaction_window,
                context_policy,
            ),
            precompaction_input_tokens_threshold: precompaction_threshold_from_policy(
                compaction_window,
                context_policy,
            ),
            context_policy,
            full_compaction_override_percent,
            context_window,
            hook_abort_signal: HookAbortSignal::default(),
            tool_cancel_signal: crate::tool_cancel::ToolCancelSignal::default(),
            session_tracer: None,
            async_api_client: None,
            last_sent: std::sync::Weak::new(),
            concurrent_dispatch: None,
            concurrent_result_dispatch: None,
            auto_compaction_enabled: feature_config.auto_compact_enabled(),
            spec_literal_autopatch_enabled: feature_config.spec_literal_autopatch_enabled(),
            overflow_recovery: overflow_recovery::OverflowRecovery::default(),
            summary_ahead: None,
            precompaction_warned: false,
            failed_hooks_told: HashMap::new(),
            steering: Arc::new(Mutex::new(Vec::new())),
            window_notices: WindowNotices::default(),
            steering_observer: None,
            agent_notifications: Arc::new(Mutex::new(Vec::new())),
            autonomous_surface: false,
            streaming_promise_check_enabled: true,
            tool_fingerprint_counts: HashMap::new(),
            read_file_ranges_by_path: HashMap::new(),
            read_file_redundant_advised_paths: HashSet::new(),
            read_fingerprints_by_path: HashMap::new(),
            pathless_fingerprints: HashSet::new(),
            serial_read_batches: 0,
            serial_reads_nudged: false,
            attendance: Attendance::Unattended,
            consecutive_microcompacts: 0,
            dropped_thinking_spans: Vec::new(),
            context_estimate_ratio: None,
            post_compaction_context_tokens: None,
            mode_denials_told: HashSet::new(),
            budget_closer_pending: false,
            turn_writes: turn_end::TurnWrites::default(),
            structured_output_tool: None,
            helper_turn: false,
            follow_up_leg: false,
            workspace_cwd: None,
            last_observed_cwd: None,
            file_change_watermark: initial_message_count,
            todo_baseline: std::collections::BTreeMap::new(),
            context_model: feature_config.model().map(str::to_string),
            refusal_fallback_model: None,
            refusal_same_model_retry_used: false,
            refusal_turn_hit: false,
            refusal_consecutive_turns: 0,
            refusal_dry_until: None,
            refusal_prearm_notice_pending: false,
            refusal_prearm_notice_latched: false,
            refusal_context_clean_used: false,
            classifier_fallback: declared_classifier_fallback().unwrap_or_default(),
            refusal_switch_consented_for_session: false,
            refusal_switch_consented_for_turn: false,
            refusal_switch_refused_for_turn: false,
            refusal_switch_unasked_to: None,
            refusal_images_asked_for_turn: false,
            refusal_compaction_used: false,
            refusal_compaction: None,
            surfaced_decline: None,
            sent_to: None,
            refusal_dry_category: None,
            escalation_model_override: None,
            quota_fallback_client: None,
            refusal_fallback_client: None,
            active_cross_fallback: None,
            quota_dry_until: None,
            quota_prearm_notice_pending: false,
            quota_wait_band: std::time::Duration::ZERO,
            quota_waited_this_turn: false,
            overload_demotion_model: None,
            overload_demoted_this_turn: false,
            step_effort: None,
            empty_retry_effort_cap: None,
            empty_answers: 0,
        }
    }



    /// Apply the `UserPromptSubmit` output policy at the turn boundary. The hook
    /// may block the turn or contribute low-trust context, but it must not rewrite
    /// the user's actual message (`updatedInput` remains parsed-but-ignored).
    fn apply_user_prompt_submit_hook(&mut self, user_input: &str) -> PromptSubmitDecision {
        if self
            .hook_runner
            .lifecycle_command_count(HookEvent::UserPromptSubmit)
            == 0
        {
            return PromptSubmitDecision::Proceed;
        }

        let result = self.run_lifecycle_hook(
            HookEvent::UserPromptSubmit,
            &json!({ "prompt": user_input, "user_input": user_input }),
        );
        if result.is_denied() {
            return PromptSubmitDecision::Denied {
                reason: result
                    .denial_reason()
                    .map(str::to_owned)
                    .or_else(|| result.messages().first().cloned()),
            };
        }
        if result.is_failed() || result.is_cancelled() {
            return PromptSubmitDecision::Proceed;
        }

        if let Some(reminder) =
            build_user_prompt_hook_context_reminder(result.additional_context_messages())
        {
            self.set_turn_notice(USER_PROMPT_HOOK_CONTEXT_REMINDER_PREFIX, Some(&reminder));
        }
        PromptSubmitDecision::Proceed
    }

    /// Ask about skills at the public turn boundary, including turns whose
    /// prompt index fits. Recording mode keeps the existing hint unchanged.
    ///
    /// The turn waits [`TURN_START_JUDGMENT_WAIT`] at most; a judgment still
    /// out then is left running and rides a later request of this turn.
    fn inject_skill_suggestion(&mut self, user_input: &str) {
        self.finish_skill_suggestion_turn();
        let prefix = crate::skills::SKILL_RECOMMENDATION_REMINDER_PREFIX;
        self.replace_transient_system_reminder_by_prefix(prefix, None);
        let Some(seat) = self.skill_suggestion_seat.as_ref().map(Arc::clone) else {
            return;
        };
        self.skill_suggestion_turn_start = Some(self.session.messages.len());
        let request = user_input.to_string();
        self.ask_turn_start_note(prefix, async move { seat.suggest(request).await });
        self.wait_for_turn_start_notes();
    }

    /// Start a turn-start judgment without waiting for it. It is timed from
    /// here, so its [`TurnNote::in_time`] matches the wait it is held to.
    fn ask_turn_start_note<F>(&mut self, prefix: &'static str, judgment: F)
    where
        F: std::future::Future<Output = Option<String>> + Send + 'static,
    {
        let asked = std::time::Instant::now();
        let judged = ::api::sync_bridge::spawn_detached(async move {
            let text = judgment.await;
            TurnNote { text, in_time: asked.elapsed() <= TURN_START_JUDGMENT_WAIT }
        });
        self.pending_turn_notes.push(PendingTurnNote { prefix, judged });
    }

    /// Hold the turn's first request until every judgment asked so far has
    /// landed or [`TURN_START_JUDGMENT_WAIT`] has passed, and install the
    /// notes that landed. The judgments were all asked before this, so two
    /// of them hold the request one wait, not one each. One in
    /// [`Self::slow_turn_notes`] is not waited for, only taken if it has
    /// already landed; one that misses the wait joins that set.
    fn wait_for_turn_start_notes(&mut self) {
        // Nothing asked, nothing to wait for — and no runtime to block on: a
        // turn with no seats must stay callable from inside a runtime.
        if self.pending_turn_notes.is_empty() {
            return;
        }
        let waited_from = std::time::Instant::now();
        let until = waited_from + TURN_START_JUDGMENT_WAIT;
        let slow = &self.slow_turn_notes;
        let pending = &mut self.pending_turn_notes;
        // The timers are made inside the async block: `timeout_at` binds its
        // timer when it is built, and a caller with no runtime has none to bind.
        let landed: Vec<Option<Option<TurnNote>>> = ::api::sync_bridge::run_blocking(async {
            let mut landed = Vec::with_capacity(pending.len());
            for note in pending.iter_mut() {
                let deadline = if slow.contains(note.prefix) { std::time::Instant::now() } else { until };
                // `Timeout` polls the judgment before its timer, so one that
                // has already landed is taken even past the deadline.
                let waited = tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), &mut note.judged).await;
                landed.push(waited.ok().map(Result::ok));
            }
            landed
        });
        // The wait the turn's first request carries on its timing row.
        self.turn_clock.judge_wait = Some(waited_from..std::time::Instant::now());
        let mut landed = landed.into_iter();
        for note in std::mem::take(&mut self.pending_turn_notes) {
            if let Some(joined) = landed.next().flatten() {
                self.install_turn_note(note.prefix, joined);
            } else {
                self.slow_turn_notes.insert(note.prefix);
                self.pending_turn_notes.push(note);
            }
        }
    }

    /// Put each turn-start note that has landed since the last request into
    /// this request's reminders. A judgment still out stays pending.
    pub(super) fn collect_turn_start_notes(&mut self) {
        if self.pending_turn_notes.is_empty() {
            return;
        }
        let (landed, pending): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending_turn_notes)
            .into_iter()
            .partition(|note| note.judged.is_finished());
        self.pending_turn_notes = pending;
        for mut note in landed {
            let joined = futures_util::FutureExt::now_or_never(&mut note.judged).and_then(Result::ok);
            self.install_turn_note(note.prefix, joined);
        }
    }

    /// Drop the last turn's judgments unread. One that has landed still says
    /// whether its judge keeps inside the wait.
    pub(super) fn drop_pending_turn_notes(&mut self) {
        for mut note in std::mem::take(&mut self.pending_turn_notes) {
            if !note.judged.is_finished() {
                continue;
            }
            if let Some(Ok(landed)) = futures_util::FutureExt::now_or_never(&mut note.judged) {
                self.note_turn_note_pace(note.prefix, landed.in_time);
            }
        }
    }

    /// Install a landed judgment's note; `None` is a judgment that failed
    /// before it could answer.
    fn install_turn_note(&mut self, prefix: &'static str, joined: Option<TurnNote>) {
        let text = joined.and_then(|note| {
            self.note_turn_note_pace(prefix, note.in_time);
            note.text
        });
        self.set_turn_notice(prefix, text.as_deref());
    }

    fn note_turn_note_pace(&mut self, prefix: &'static str, in_time: bool) {
        if in_time {
            self.slow_turn_notes.remove(prefix);
        } else {
            self.slow_turn_notes.insert(prefix);
        }
    }

    pub(super) fn finish_skill_suggestion_turn(&mut self) {
        let Some(start) = self.skill_suggestion_turn_start.take() else {
            return;
        };
        if let Some(seat) = &self.skill_suggestion_seat {
            seat.finish(self.session.messages.get(start..).unwrap_or_default());
        }
    }

    /// Run the streaming user-entry lifecycle policy without recording telemetry
    /// or pushing a user message.
    pub(crate) fn run_user_prompt_submit_for_streaming_user_entry(
        &mut self,
        user_input: &str,
    ) -> Result<(), StreamingTurnError> {
        // The person's words reached the runtime: what every wait in front
        // of this turn's requests is counted from.
        self.turn_clock = crate::request_timings::TurnClock::began(std::time::Instant::now());
        let _ = self.run_lifecycle_hook(
            HookEvent::TurnStart,
            &json!({"session_id": self.session.session_id}),
        );
        self.clear_turn_start_transient_reminders();
        self.apply_pending_session_start_hook_context();
        self.seed_todo_baseline();
        match self.apply_user_prompt_submit_hook(user_input) {
            PromptSubmitDecision::Proceed => {
                self.install_turn_budget_continuation_reminder();
                if !self.follow_up_leg {
                    self.inject_skill_suggestion(user_input);
                }
                Ok(())
            }
            PromptSubmitDecision::Denied { reason } => Err(StreamingTurnError::runtime(
                user_prompt_submit_denial_message(reason.as_deref()),
            )),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_turn_summary(
        &self,
        assistant_messages: Vec<ConversationMessage>,
        tool_results: Vec<ConversationMessage>,
        prompt_cache_events: Vec<PromptCacheEvent>,
        iterations: usize,
        auto_compaction: Option<AutoCompactionEvent>,
        microcompact: Option<crate::MicrocompactEvent>,
        turn_start_output_tokens: u32,
        budget_exhausted: Option<BudgetExhausted>,
        unanswered_attempts: Option<usize>,
    ) -> TurnSummary {
        TurnSummary {
            assistant_messages,
            tool_results,
            prompt_cache_events,
            iterations,
            usage: self.usage_tracker.cumulative_usage(),
            turn_output_tokens: self
                .usage_tracker
                .cumulative_usage()
                .output_tokens
                .saturating_sub(turn_start_output_tokens),
            auto_compaction,
            microcompact,
            verification_issues: Vec::new(),
            budget_exhausted,
            unanswered_attempts,
        }
    }

    /// 8c hard guarantee: a schema phase forces a captured `StructuredOutput`
    /// call. If the agent stopped without calling the configured tool, run one
    /// final turn with `tool_choice = Tool { name }`; the model must then emit
    /// that tool call, and we record its message so `final_structured_output`
    /// reads the captured input. Best-effort — a forced-turn error leaves the
    /// turn's result intact (the engine falls back to text extraction). A
    /// compliant agent already called the tool, so this fires no extra request.
    ///
    /// Appends any forced message to `assistant_messages` so the caller's
    /// `TurnSummary` includes it.
    fn force_structured_output_call(&mut self, assistant_messages: &mut Vec<ConversationMessage>) {
        let Some(tool_name) = self.structured_output_tool.clone() else {
            return;
        };
        let already_called = assistant_messages.iter().any(|message| {
            message.blocks.iter().any(|block| {
                matches!(block, ContentBlock::ToolUse { name, .. } if name == &tool_name)
            })
        });
        if already_called {
            return;
        }
        // Claude Fable 5.1, Mythos 5.1 and Opus 5.5 return 400 on a forced `tool_choice`
        // (`tool` and `any`). There the requirement rides the transcript — a
        // harness system message, append-only so the thinking blocks behind
        // it stay bound to their prefix — and the call is left to `auto`; the
        // provider's wire chokepoint downgrades any forced choice that still
        // reaches such a model, so the request cannot 400 either way.
        let tool_choice = if self
            .effective_request_model()
            .is_some_and(::api::rejects_forced_tool_choice)
        {
            self.absorb_wire_reminders_into_session(&[format!(
                "The `{tool_name}` tool call is required for this turn: open your response \
                 with that call, carrying the final result."
            )]);
            ::api::ToolChoice::Auto
        } else {
            ::api::ToolChoice::Tool { name: tool_name }
        };
        let Ok(request) = self.build_request(Some(tool_choice)) else {
            return;
        };
        if let Ok(events) = self.api_client.stream(request) {
            if let AssistantTurn::Content { message, usage, .. } =
                build_assistant_message(normalize_empty_assistant_stream(events))
            {
                if let Some(usage) = usage {
                    self.usage_tracker.record(usage);
                }
                if self.session.push_message(message).is_ok() {
                    if let Some(msg) = self.session.messages.last().cloned() {
                        assistant_messages.push(msg);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod queue_tests;
#[cfg(test)]
mod refusal_repeat_tests;
#[cfg(test)]
mod rules_in_a_turn_tests;
#[cfg(test)]
mod skill_effort_tests;

#[cfg(test)]
mod turn_time_tests;
#[cfg(test)]
mod wire_names_tests;
