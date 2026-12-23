//! The compaction summary, written while the turn goes on.
//!
//! A compaction that was due used to stop its turn for the whole summary: 181
//! waits, 9.2 hours, in the nine days to 2026-12-23. The messages a summary
//! reads no longer change, so it is asked for beside the turn's own requests,
//! one kept tail below the auto line, and the compaction puts it in place.
//! What the conversation gained meanwhile stays word for word: it is the tail
//! a compaction keeps.

use std::sync::Arc;

use tokio::task::JoinHandle;

use crate::message_stream::BlockIdGen;
use crate::session::{ConversationMessage, MessageRole, Session};
use crate::{
    apply_compaction, estimate_session_tokens, prepare_compaction, CompactionConfig,
    CompactionPlan, CompactionResult, RuntimeError,
};

use super::compaction::{auto_compaction_tail_budget, request_compaction_summary_async};
use super::{ApiClient, AsyncApiClient, ConversationRuntime, ToolExecutor};

/// A summary on its way, or done and not used yet.
pub(super) struct SummaryAhead {
    session_id: String,
    /// Moves on with every compaction, so it tells apart two stretches of one
    /// session.
    first_message_index: u32,
    /// The summary reads the messages before this one, the newest answer when
    /// it was asked for: what the turn's last request had sent.
    cut: usize,
    cut_message: ConversationMessage,
    writing: JoinHandle<Result<String, RuntimeError>>,
}

impl SummaryAhead {
    /// The summary `writing` answers with, of `session`'s messages before `cut`.
    pub(super) fn of(
        session: &Session,
        cut: usize,
        writing: JoinHandle<Result<String, RuntimeError>>,
    ) -> Self {
        Self {
            session_id: session.session_id.clone(),
            first_message_index: session.first_message_index(),
            cut,
            cut_message: session.messages[cut].clone(),
            writing,
        }
    }

    /// Whether `session` still opens with the messages this summary read.
    fn reads(&self, session: &Session) -> bool {
        self.session_id == session.session_id
            && self.first_message_index == session.first_message_index()
            && session.messages.get(self.cut) == Some(&self.cut_message)
    }
}

impl Drop for SummaryAhead {
    fn drop(&mut self) {
        self.writing.abort();
    }
}

impl<C: ApiClient, T: ToolExecutor> ConversationRuntime<C, T> {
    /// Whether the summary of the next compaction should be on its way: the
    /// context is within a kept tail of the auto line, so what the turn adds
    /// on the way there is what the compaction would have kept anyway, or it
    /// is past the line a turn's start compacts at. Not where the last
    /// compaction already left it: every turn would ask for the next one at
    /// once.
    pub(super) fn nears_auto_compaction(&self) -> bool {
        let tail = auto_compaction_tail_budget(self.auto_compaction_window());
        let line = u64::from(self.auto_compaction_input_tokens_threshold)
            .saturating_sub(tail)
            .min(self.precompaction_input_tokens_threshold);
        self.auto_compaction_enabled
            && line > 0
            && self.effective_context_tokens() >= line
            && self.post_compaction_context_tokens.is_none_or(|floor| floor < line)
    }

    /// Ask for the next compaction's summary beside the turn, unless one was
    /// asked for already. Returns whether it is still being written.
    pub(super) fn summarize_beside_turn(&mut self, id_gen: &BlockIdGen) -> bool {
        if !self.has_summary_ahead() {
            self.start_summary_ahead(id_gen);
        }
        self.summary_is_being_written()
    }

    /// Whether a compaction due in front of a turn's first request can come
    /// behind it. A pause may have let the prompt cache go, and a summary
    /// asked for here would write the whole prefix, then the turn's request
    /// once more. So the turn's request goes first, and the next gate asks for
    /// the summary.
    pub(super) fn first_request_goes_before_compaction(&mut self) -> bool {
        if self.has_summary_ahead() {
            self.summary_is_being_written()
        } else {
            self.summary_beside_turn().is_some()
        }
    }

    /// Whether a summary is on its way, or done, for the conversation as it
    /// stands. One whose messages a rewind, a compaction or another session
    /// took away is stopped here.
    pub(super) fn has_summary_ahead(&mut self) -> bool {
        if self
            .summary_ahead
            .as_ref()
            .is_some_and(|ahead| !ahead.reads(&self.session))
        {
            self.summary_ahead = None;
            self.record_compaction_round("ahead_dropped", 0, 0, 0);
        }
        self.summary_ahead.is_some()
    }

    /// The compaction done with the summary written beside the turn, after a
    /// wait for what is left of it. `None` when there is none or it failed:
    /// the caller asks for one itself.
    pub(super) async fn compact_with_summary_ahead(&mut self) -> Option<CompactionResult> {
        if !self.has_summary_ahead() {
            return None;
        }
        // A wait that is dropped (Esc) leaves the summary on its way.
        let written = (&mut self.summary_ahead.as_mut()?.writing).await;
        let cut = self.summary_ahead.take()?.cut;
        let Ok(Ok(summary)) = written else {
            self.record_compaction_round("ahead_failed", 0, 0, 0);
            return None;
        };
        let plan = self.compaction_keeping_from(cut)?;
        let summary = Self::faithful_summary_or_local(summary, &plan);
        Some(apply_compaction(plan, &summary))
    }

    fn summary_is_being_written(&self) -> bool {
        self.summary_ahead
            .as_ref()
            .is_some_and(|ahead| !ahead.writing.is_finished())
    }

    fn start_summary_ahead(&mut self, id_gen: &BlockIdGen) {
        let Some((client, cut, plan)) = self.summary_beside_turn() else {
            return;
        };
        let request = self.compaction_summary_request(&plan, None);
        let id_gen = id_gen.clone();
        let writing = tokio::spawn(async move {
            request_compaction_summary_async(&client, request, &id_gen, None).await
        });
        self.summary_ahead = Some(SummaryAhead::of(&self.session, cut, writing));
        let context = estimate_session_tokens(&self.session);
        self.record_compaction_round("ahead_started", context, context, 0);
    }

    /// What a summary asked for now would need: a client for it, and the plan
    /// of a compaction that keeps everything from the newest answer on. The
    /// messages before that answer are what the turn's last request sent, so
    /// the provider holds them in its cache.
    fn summary_beside_turn(&self) -> Option<(Arc<dyn AsyncApiClient>, usize, CompactionPlan)> {
        if self.compaction_provider_rate_limited() {
            return None;
        }
        let client = self.async_api_client.as_ref()?.beside_turn()?;
        let newest_answer = self
            .session
            .messages
            .iter()
            .rposition(|message| message.role == MessageRole::Assistant)?;
        let plan = self.compaction_keeping_from(newest_answer)?;
        Some((client, newest_answer, plan))
    }

    fn compaction_keeping_from(&self, cut: usize) -> Option<CompactionPlan> {
        let config = CompactionConfig {
            max_estimated_tokens: 0,
            preserve_recent_messages: self.session.messages.len().saturating_sub(cut),
            ..CompactionConfig::default()
        };
        prepare_compaction(&self.session, config)
    }
}
