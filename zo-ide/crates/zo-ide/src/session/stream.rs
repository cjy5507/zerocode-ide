//! 턴 하나를 `RenderBlock` 채널로 흘리는 드라이버.
//!
//! 포팅: zo-cli `session/ndjson_summary.rs` 의 `drive_render_stream` 만. `-p` 텍스트/NDJSON 원샷 드라이버들은 가져오지
//! 않았다 — 이 프런트엔드의 소비자는 항상 `ide::render` 다.
//!
//! 프롬프터 주입 지점이 여기다 — TUI 든 IDE 파이프든 자기 어댑터를
//! `Arc<dyn PermissionPrompter>` 로 넘긴다.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use runtime::message_stream::RenderBlock;

/// Typed non-completion outcome for a streaming turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TurnAborted {
    UserCancelled,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TurnVerdict {
    pub(crate) cancelled: bool,
    pub(crate) failed: bool,
    pub(crate) error_note: Option<String>,
}

impl TurnVerdict {
    pub(crate) const fn completed(&self) -> bool {
        !self.cancelled && !self.failed
    }

    pub(crate) fn of<T>(outcome: &Result<T, TurnAborted>) -> Self {
        match outcome {
            Ok(_) => Self {
                cancelled: false,
                failed: false,
                error_note: None,
            },
            Err(TurnAborted::UserCancelled) => Self {
                cancelled: true,
                failed: false,
                error_note: None,
            },
            Err(TurnAborted::Failed(error)) => Self {
                cancelled: false,
                failed: true,
                error_note: Some(format!("turn ended: {error}")),
            },
        }
    }
}

impl TurnAborted {
    pub(crate) fn into_parts(
        outcome: Result<runtime::TurnSummary, Self>,
    ) -> (Option<runtime::TurnSummary>, Option<String>) {
        match outcome {
            Ok(summary) => (Some(summary), None),
            Err(Self::UserCancelled) => (None, None),
            Err(Self::Failed(error)) => (None, Some(error)),
        }
    }
}

impl std::fmt::Display for TurnAborted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UserCancelled => f.write_str("turn cancelled by user"),
            Self::Failed(error) => f.write_str(error),
        }
    }
}

/// How often a stop is looked for while a turn or a `/compact` is in flight.
/// The stop is a flag with no waker ([`runtime::HookAbortSignal`]), so it is polled.
const ABORT_POLL: std::time::Duration = std::time::Duration::from_millis(25);

/// How long post-decision draining waits without receiver progress after a late
/// abort before releasing a stalled full screen channel.
const LATE_ABORT_DRAIN_INACTIVITY: std::time::Duration = std::time::Duration::from_millis(250);

/// Internal bounded stream buffer capacity between the runtime turn and the
/// frontend render channel.
const RENDER_STREAM_CAPACITY: usize = 64;

/// Maximum blocks a single turn can hand off on a late-abort stall: the single
/// unsent pending block plus what remained buffered in `render_rx`.
const MAX_HANDOFF_BLOCKS: usize = RENDER_STREAM_CAPACITY + 1;

/// Turn-scoped bounded handoff for blocks still queued when post-decision
/// draining hits the late-abort inactivity bound on a stalled screen channel.
///
/// Accepts at most one handoff of `MAX_HANDOFF_BLOCKS` blocks in FIFO order and
/// yields them at most once to
/// [`crate::session::turn_scaffold::TurnScaffold::drain`].
#[derive(Clone, Default)]
pub(in crate::session) struct RenderDrainHandoff {
    inner: Arc<Mutex<RenderDrainHandoffState>>,
}

#[derive(Default)]
struct RenderDrainHandoffState {
    handed_off: bool,
    blocks: VecDeque<RenderBlock>,
}

impl RenderDrainHandoff {
    pub(in crate::session) fn new() -> Self {
        Self::default()
    }

    pub(in crate::session) fn handoff(
        &self,
        first: RenderBlock,
        render_rx: &mut tokio::sync::mpsc::Receiver<RenderBlock>,
    ) {
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.handed_off {
            return;
        }
        state.handed_off = true;
        state.blocks.push_back(first);
        while state.blocks.len() < MAX_HANDOFF_BLOCKS {
            let Ok(block) = render_rx.try_recv() else {
                break;
            };
            state.blocks.push_back(block);
        }
    }

    pub(in crate::session) fn take(&self) -> VecDeque<RenderBlock> {
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.handed_off = true;
        std::mem::take(&mut state.blocks)
    }
}

/// Destination for a streaming turn's render blocks: the live bounded channel
/// plus an optional turn-scoped handoff used only when a late-abort drain hits
/// its inactivity bound while the receiver is still alive.
pub(in crate::session) struct RenderSink {
    pub(in crate::session) tx: tokio::sync::mpsc::Sender<RenderBlock>,
    pub(in crate::session) handoff: Option<RenderDrainHandoff>,
    #[cfg(test)]
    pub(in crate::session) decided: Option<tokio::sync::oneshot::Sender<()>>,
}

impl RenderSink {
    #[cfg(test)]
    pub(in crate::session) fn channel(tx: tokio::sync::mpsc::Sender<RenderBlock>) -> Self {
        Self {
            tx,
            handoff: None,
            decided: None,
        }
    }

    pub(in crate::session) fn with_handoff(
        tx: tokio::sync::mpsc::Sender<RenderBlock>,
        handoff: RenderDrainHandoff,
    ) -> Self {
        Self {
            tx,
            handoff: Some(handoff),
            #[cfg(test)]
            decided: None,
        }
    }

    #[cfg(test)]
    pub(in crate::session) fn with_decided_signal(
        mut self,
        decided: tokio::sync::oneshot::Sender<()>,
    ) -> Self {
        self.decided = Some(decided);
        self
    }
}

pub(in crate::session) async fn wait_for_abort(abort: &runtime::HookAbortSignal) {
    while !abort.is_aborted() {
        tokio::time::sleep(ABORT_POLL).await;
    }
}

async fn wait_with_late_abort_inactivity<T, F>(
    fut: F,
    abort: &runtime::HookAbortSignal,
    cancel_seen: &mut bool,
    inactivity: std::time::Duration,
) -> Option<T>
where
    F: std::future::Future<Output = T>,
{
    tokio::pin!(fut);
    if !*cancel_seen {
        if abort.is_aborted() {
            *cancel_seen = true;
        } else {
            tokio::select! {
                biased;
                output = &mut fut => return Some(output),
                () = wait_for_abort(abort) => {
                    *cancel_seen = true;
                }
            }
        }
    }
    tokio::time::timeout(inactivity, fut).await.ok()
}

async fn drain_after_decision(
    mut pending: Option<RenderBlock>,
    render_rx: &mut tokio::sync::mpsc::Receiver<RenderBlock>,
    block_tx: &tokio::sync::mpsc::Sender<RenderBlock>,
    abort: &runtime::HookAbortSignal,
    inactivity: std::time::Duration,
    handoff: Option<&RenderDrainHandoff>,
) {
    let mut cancel_seen = abort.is_aborted();
    loop {
        let block = if let Some(block) = pending.take() {
            block
        } else {
            let Some(Some(block)) = wait_with_late_abort_inactivity(
                render_rx.recv(),
                abort,
                &mut cancel_seen,
                inactivity,
            )
            .await
            else {
                break;
            };
            block
        };
        match wait_with_late_abort_inactivity(
            block_tx.reserve(),
            abort,
            &mut cancel_seen,
            inactivity,
        )
        .await
        {
            Some(Ok(permit)) => permit.send(block),
            Some(Err(_)) => break,
            None => {
                if let Some(sink) = handoff {
                    sink.handoff(block, render_rx);
                }
                break;
            }
        }
    }
}

enum StreamRace {
    Decided(
        Result<runtime::TurnSummary, runtime::StreamingTurnError>,
        Option<runtime::HookAbortOrigin>,
    ),
    DecidedNoDrain(
        Result<runtime::TurnSummary, runtime::StreamingTurnError>,
        Option<runtime::HookAbortOrigin>,
    ),
    ReceiverDropped,
    Aborted,
}

/// 턴을 스트리밍 런타임으로 돌리며 모든 블록을 `sink` 로 전달한다.
///
/// 취소 감시는 런타임 턴이 결정되는 순간까지만 경합한다. 일단 턴이 성공 또는
/// 실패로 결정되면, 화면 채널 전송 대기 중 늦은 취소나 receiver drop 이 그
/// 결과를 바꾸지 않는다. 결정 후 늦은 취소가 와도 수신자가 읽는 동안은 남은
/// 블록을 끝까지 전달하고, receiver drop 은 즉시, 취소 뒤 전혀 읽지 않는
/// 채널만 일정 무진행 시간 뒤 해제한다. 이 무진행 한도에 걸릴 때 턴 전용
/// `handoff` 가 있으면 남은 블록을 버리지 않고 순서대로 인계한다. 아직
/// 미완료인 상태에서 호출자의 receiver 가 끊기면 진행 중 턴을 호스트 중단으로
/// 취소한다.
pub(in crate::session) async fn drive_render_stream(
    rt: &mut runtime::ConversationRuntime<crate::AnthropicRuntimeClient, crate::CliToolExecutor>,
    live_client: Arc<dyn runtime::AsyncApiClient>,
    input: String,
    images: Vec<(String, String)>,
    // 세션이 고른 이름. 새 대화에서는 별칭(`anthropic-latest`)이다.
    model: &str,
    sink: RenderSink,
    prompter: Arc<dyn runtime::permission::PermissionPrompter>,
) -> Option<Result<runtime::TurnSummary, TurnAborted>> {
    // 도구와 문맥 기준은 이름에서 모델의 계열과 값을 읽으므로 별칭을 풀어 준다.
    let model = &api::resolve_model_alias(model);
    rt.tool_executor_mut()
        .tool_registry_mut()
        .context()
        .set_active_model(model);
    drive_render_stream_with(rt, live_client, input, images, model, sink, prompter).await
}

async fn drive_render_stream_with<C, E>(
    rt: &mut runtime::ConversationRuntime<C, E>,
    live_client: Arc<dyn runtime::AsyncApiClient>,
    input: String,
    images: Vec<(String, String)>,
    model: &str,
    sink: RenderSink,
    prompter: Arc<dyn runtime::permission::PermissionPrompter>,
) -> Option<Result<runtime::TurnSummary, TurnAborted>>
where
    C: runtime::ApiClient,
    E: runtime::ToolExecutor,
{
    let RenderSink {
        tx: block_tx,
        handoff,
        #[cfg(test)]
        decided,
    } = sink;
    let abort = rt.hook_abort_signal();
    if abort.is_aborted() {
        return None;
    }
    rt.set_async_api_client(live_client);
    rt.set_context_model(model);
    let (render_tx, mut render_rx) =
        tokio::sync::mpsc::channel::<RenderBlock>(RENDER_STREAM_CAPACITY);
    let mut pending: Option<RenderBlock> = None;

    // 턴 시작을 알리는 `· session start · model …` System 블록이 여기 있었다.
    // codex 패인에는 그런 줄이 없다 — 배너가 이미 모델을 말했고, 턴마다
    // 되풀이할 이유도 없다. 렌더러에서 문자열로 숨기는 대신 근원에서 뺀다.
    let raced = {
        let turn = rt.run_turn_streaming_to_end(input, images, render_tx, prompter);
        let forward = async {
            while let Some(block) = render_rx.recv().await {
                pending = Some(block);
                let permit = block_tx.reserve().await.map_err(|_| ())?;
                if let Some(queued) = pending.take() {
                    permit.send(queued);
                }
            }
            Ok::<(), ()>(())
        };
        let abort_wait = wait_for_abort(&abort);
        let receiver_closed = block_tx.closed();
        tokio::pin!(turn);
        tokio::pin!(forward);
        tokio::pin!(abort_wait);
        tokio::pin!(receiver_closed);
        tokio::select! {
            biased;
            turn_result = &mut turn => StreamRace::Decided(turn_result, abort.origin()),
            forward_result = &mut forward => match forward_result {
                Ok(()) => tokio::select! {
                    biased;
                    turn_result = &mut turn => {
                        StreamRace::DecidedNoDrain(turn_result, abort.origin())
                    }
                    () = &mut abort_wait => StreamRace::Aborted,
                    () = &mut receiver_closed => StreamRace::ReceiverDropped,
                },
                Err(()) => StreamRace::ReceiverDropped,
            },
            () = &mut abort_wait => StreamRace::Aborted,
            () = &mut receiver_closed => StreamRace::ReceiverDropped,
        }
    };

    #[cfg(test)]
    if let (StreamRace::Decided(..) | StreamRace::DecidedNoDrain(..), Some(decided)) =
        (&raced, decided)
    {
        let _ = decided.send(());
    }

    match raced {
        StreamRace::Decided(result, origin) => {
            drain_after_decision(
                pending,
                &mut render_rx,
                &block_tx,
                &abort,
                LATE_ABORT_DRAIN_INACTIVITY,
                handoff.as_ref(),
            )
            .await;
            Some(classify_stream_outcome(Ok(result), origin))
        }
        StreamRace::DecidedNoDrain(result, origin) => {
            Some(classify_stream_outcome(Ok(result), origin))
        }
        StreamRace::ReceiverDropped => {
            if !rt.hook_abort_signal().is_handled() {
                let _ = rt.cancel_streaming_turn_by_host("render stream receiver dropped");
            }
            Some(classify_stream_outcome(
                Err(()),
                rt.hook_abort_signal().origin(),
            ))
        }
        StreamRace::Aborted => None,
    }
}

fn classify_stream_outcome(
    turn_result: Result<Result<runtime::TurnSummary, runtime::StreamingTurnError>, ()>,
    origin: Option<runtime::HookAbortOrigin>,
) -> Result<runtime::TurnSummary, TurnAborted> {
    match turn_result {
        Ok(Ok(summary)) => Ok(summary),
        Ok(Err(runtime::StreamingTurnError::Cancelled)) => match origin {
            Some(runtime::HookAbortOrigin::User) => Err(TurnAborted::UserCancelled),
            Some(runtime::HookAbortOrigin::Host) => {
                Err(TurnAborted::Failed("turn aborted by host".to_string()))
            }
            None => Err(TurnAborted::Failed(
                runtime::StreamingTurnError::Cancelled.to_string(),
            )),
        },
        Ok(Err(error)) => Err(TurnAborted::Failed(error.to_string())),
        Err(()) => Err(TurnAborted::Failed(
            "render stream receiver dropped".to_string(),
        )),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use runtime::message_stream::{BlockId, RenderBlock};
    use runtime::permission::{PermissionDecision, PermissionError, PermissionPrompter, PermissionRequest};
    use runtime::{
        ApiClient, ApiRequest, AssistantEvent, AsyncApiClient, ConversationRuntime,
        HookAbortOrigin, HookAbortSignal, MessageRole, PermissionMode, PermissionPolicy, RuntimeError,
        StaticToolExecutor, StreamingTurnError,
    };
    use tokio::sync::{mpsc, oneshot, Notify};

    use super::{
        classify_stream_outcome, drain_after_decision, drive_render_stream_with,
        RenderDrainHandoff, RenderSink, TurnAborted, TurnVerdict, ABORT_POLL,
        LATE_ABORT_DRAIN_INACTIVITY, MAX_HANDOFF_BLOCKS, RENDER_STREAM_CAPACITY,
    };

    pub(in crate::session) struct UnusedSyncClient;

    impl ApiClient for UnusedSyncClient {
        fn stream(&mut self, _request: ApiRequest) -> Result<Vec<AssistantEvent>, RuntimeError> {
            Ok(vec![
                AssistantEvent::TextDelta("unused".to_string()),
                AssistantEvent::MessageStop,
            ])
        }
    }

    pub(crate) fn test_summary(turn_output_tokens: u32) -> runtime::TurnSummary {
        runtime::TurnSummary {
            assistant_messages: Vec::new(),
            tool_results: Vec::new(),
            prompt_cache_events: Vec::new(),
            iterations: 1,
            usage: runtime::TokenUsage::default(),
            turn_output_tokens,
            auto_compaction: None,
            microcompact: None,
            verification_issues: Vec::new(),
            budget_exhausted: None,
            unanswered_attempts: None,
        }
    }

    pub(in crate::session) fn test_runtime(
        cwd: &std::path::Path,
        signal: &HookAbortSignal,
    ) -> (
        ConversationRuntime<UnusedSyncClient, StaticToolExecutor>,
        String,
    ) {
        let session = core_types::Session::new();
        let session_id = session.session_id.clone();
        let mut rt = ConversationRuntime::new(
            session,
            UnusedSyncClient,
            StaticToolExecutor::new(),
            PermissionPolicy::new(PermissionMode::DangerFullAccess),
            vec!["system".to_string()],
        );
        rt.set_workspace_cwd(cwd.to_path_buf());
        rt.set_hook_abort_signal(signal.clone());
        (rt, session_id)
    }

    struct DenyPrompter;

    impl PermissionPrompter for DenyPrompter {
        fn decide<'a>(
            &'a self,
            _request: PermissionRequest,
        ) -> Pin<Box<dyn Future<Output = Result<PermissionDecision, PermissionError>> + Send + 'a>>
        {
            Box::pin(async { Ok(PermissionDecision::Deny) })
        }
    }

    struct DropFlag(Arc<AtomicBool>);

    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    enum ScriptedBehavior {
        WaitForAbort(Arc<Notify>),
        AbortAndFail {
            signal: HookAbortSignal,
            error: &'static str,
        },
        EmitAndComplete(&'static [&'static str]),
        EmitWithSeparateDone(&'static [&'static str]),
        EmitAndFail {
            chunks: &'static [&'static str],
            error: &'static str,
        },
        HangUntilDropped,
        EmitOneThenHang {
            dropped: Arc<AtomicBool>,
        },
        ReadThenAnswer,
    }

    struct ScriptedAsyncClient {
        behavior: ScriptedBehavior,
    }

    impl AsyncApiClient for ScriptedAsyncClient {
        fn stream_async<'a>(
            &'a self,
            request: ApiRequest,
            render_tx: mpsc::Sender<RenderBlock>,
            text_block_id: BlockId,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<AssistantEvent>, RuntimeError>> + Send + 'a>>
        {
            Box::pin(async move {
                match &self.behavior {
                    ScriptedBehavior::ReadThenAnswer => {
                        if request.messages.iter().all(|message| message.role != MessageRole::Tool) {
                            return Ok(vec![
                                AssistantEvent::ToolUse {
                                    id: "read-1".to_string(),
                                    name: "read_file".to_string(),
                                    input: r#"{"path":"notes.md"}"#.to_string(),
                                },
                                AssistantEvent::MessageStop,
                            ]);
                        }
                        let block = RenderBlock::TextDelta { id: text_block_id, text: "answer".to_string(), done: true };
                        let _ = render_tx.send(block).await;
                        Ok(vec![AssistantEvent::TextDelta("answer".to_string()), AssistantEvent::MessageStop])
                    }
                    ScriptedBehavior::WaitForAbort(entered) => {
                        entered.notify_one();
                        futures_util::future::pending::<()>().await;
                        unreachable!("pending stream never resolves")
                    }
                    ScriptedBehavior::AbortAndFail { signal, error } => {
                        signal.abort();
                        Err(RuntimeError::new(*error))
                    }
                    ScriptedBehavior::EmitAndComplete(chunks) => {
                        let mut events = Vec::with_capacity(chunks.len() + 1);
                        for (index, chunk) in chunks.iter().enumerate() {
                            let _ = render_tx
                                .send(RenderBlock::TextDelta {
                                    id: text_block_id,
                                    text: (*chunk).to_string(),
                                    done: index + 1 == chunks.len(),
                                })
                                .await;
                            events.push(AssistantEvent::TextDelta((*chunk).to_string()));
                        }
                        events.push(AssistantEvent::MessageStop);
                        Ok(events)
                    }
                    ScriptedBehavior::EmitWithSeparateDone(chunks) => {
                        let mut events = Vec::with_capacity(chunks.len() + 1);
                        for chunk in *chunks {
                            let _ = render_tx
                                .send(RenderBlock::TextDelta {
                                    id: text_block_id,
                                    text: (*chunk).to_string(),
                                    done: false,
                                })
                                .await;
                            events.push(AssistantEvent::TextDelta((*chunk).to_string()));
                        }
                        let _ = render_tx
                            .send(RenderBlock::TextDelta {
                                id: text_block_id,
                                text: String::new(),
                                done: true,
                            })
                            .await;
                        events.push(AssistantEvent::MessageStop);
                        Ok(events)
                    }
                    ScriptedBehavior::EmitAndFail { chunks, error } => {
                        for chunk in *chunks {
                            let _ = render_tx
                                .send(RenderBlock::TextDelta {
                                    id: text_block_id,
                                    text: (*chunk).to_string(),
                                    done: false,
                                })
                                .await;
                        }
                        Err(RuntimeError::new(*error))
                    }
                    ScriptedBehavior::HangUntilDropped => {
                        let _ = render_tx
                            .send(RenderBlock::TextDelta {
                                id: text_block_id,
                                text: "partial".to_string(),
                                done: false,
                            })
                            .await;
                        futures_util::future::pending::<()>().await;
                        unreachable!("pending stream never resolves")
                    }
                    ScriptedBehavior::EmitOneThenHang { dropped } => {
                        let _guard = DropFlag(Arc::clone(dropped));
                        let _ = render_tx
                            .send(RenderBlock::TextDelta {
                                id: text_block_id,
                                text: "first".to_string(),
                                done: false,
                            })
                            .await;
                        futures_util::future::pending::<()>().await;
                        unreachable!("pending stream never resolves")
                    }
                }
            })
        }
    }

    async fn drive_scripted_to(
        rt: &mut ConversationRuntime<UnusedSyncClient, StaticToolExecutor>,
        signal: &HookAbortSignal,
        behavior: ScriptedBehavior,
        sink: RenderSink,
    ) -> Result<runtime::TurnSummary, TurnAborted> {
        let client: Arc<dyn AsyncApiClient> = Arc::new(ScriptedAsyncClient { behavior });
        let completed = Box::pin(drive_render_stream_with(
            rt,
            client,
            "run".to_string(),
            Vec::new(),
            "claude-sonnet-4-6",
            sink,
            Arc::new(DenyPrompter),
        ))
        .await;
        let user_cancel_requested = std::sync::atomic::AtomicBool::new(false);
        crate::session::plain_session::resolve_turn_drive_result(
            rt,
            completed,
            signal,
            &user_cancel_requested,
        )
    }

    async fn drive_scripted(
        rt: &mut ConversationRuntime<UnusedSyncClient, StaticToolExecutor>,
        signal: &HookAbortSignal,
        behavior: ScriptedBehavior,
        block_tx: mpsc::Sender<RenderBlock>,
    ) -> Result<runtime::TurnSummary, TurnAborted> {
        drive_scripted_to(rt, signal, behavior, RenderSink::channel(block_tx)).await
    }

    async fn run_scripted(
        signal: &HookAbortSignal,
        behavior: ScriptedBehavior,
        drop_rx: bool,
    ) -> (
        tempfile::TempDir,
        String,
        Result<runtime::TurnSummary, TurnAborted>,
        Vec<String>,
    ) {
        let dir = tempfile::tempdir().expect("temp dir");
        let (mut rt, session_id) = test_runtime(dir.path(), signal);
        let (block_tx, block_rx) = mpsc::channel(64);
        let mut block_rx = (!drop_rx).then_some(block_rx);
        let outcome = drive_scripted(&mut rt, signal, behavior, block_tx).await;
        let mut texts = Vec::new();
        if let Some(rx) = block_rx.as_mut() {
            while let Ok(block) = rx.try_recv() {
                if let RenderBlock::TextDelta { text, .. } = block {
                    texts.push(text);
                }
            }
        }
        (dir, session_id, outcome, texts)
    }

    #[test]
    fn classify_stream_outcome_and_into_parts_preserve_completed_and_real_failures() {
        let ok = classify_stream_outcome(Ok(Ok(test_summary(9))), Some(HookAbortOrigin::User));
        let ok_verdict = TurnVerdict::of(&ok);
        assert_eq!((ok_verdict.completed(), ok_verdict.cancelled, ok_verdict.failed), (true, false, false));
        assert!(ok_verdict.error_note.is_none());
        assert_eq!(ok.as_ref().expect("completed").turn_output_tokens, 9);
        assert_eq!(TurnAborted::into_parts(ok).0.expect("summary").turn_output_tokens, 9);

        let user_cancel =
            classify_stream_outcome(Ok(Err(StreamingTurnError::Cancelled)), Some(HookAbortOrigin::User));
        assert_eq!(user_cancel, Err(TurnAborted::UserCancelled));
        let cancel_verdict = TurnVerdict::of(&user_cancel);
        assert_eq!((cancel_verdict.completed(), cancel_verdict.cancelled, cancel_verdict.failed), (false, true, false));
        assert!(cancel_verdict.error_note.is_none());
        assert_eq!(TurnAborted::into_parts(user_cancel), (None, None));

        assert_eq!(
            classify_stream_outcome(Ok(Err(StreamingTurnError::Cancelled)), Some(HookAbortOrigin::Host)),
            Err(TurnAborted::Failed("turn aborted by host".to_string()))
        );
        assert_eq!(
            classify_stream_outcome(Ok(Err(StreamingTurnError::Cancelled)), None),
            Err(TurnAborted::Failed(StreamingTurnError::Cancelled.to_string()))
        );
        let failed = classify_stream_outcome(
            Ok(Err(StreamingTurnError::Runtime(RuntimeError::new("provider 500")))),
            Some(HookAbortOrigin::User),
        );
        assert_eq!(failed, Err(TurnAborted::Failed("runtime: provider 500".to_string())));
        let fail_verdict = TurnVerdict::of(&failed);
        assert_eq!((fail_verdict.completed(), fail_verdict.cancelled, fail_verdict.failed), (false, false, true));
        assert_eq!(fail_verdict.error_note.as_deref(), Some("turn ended: runtime: provider 500"));
        assert_eq!(
            TurnAborted::into_parts(failed),
            (None, Some("runtime: provider 500".to_string()))
        );
    }

    #[tokio::test]
    async fn user_cancel_and_host_abort_record_distinct_outcomes_and_traces() {
        async fn run_abort_case(
            host: bool,
        ) -> (Result<runtime::TurnSummary, TurnAborted>, runtime::TurnOutcome) {
            let signal = HookAbortSignal::new();
            let entered = Arc::new(Notify::new());
            let trigger = tokio::spawn({
                let entered = Arc::clone(&entered);
                let aborter = signal.clone();
                async move {
                    entered.notified().await;
                    if host {
                        aborter.abort_host();
                    } else {
                        aborter.abort();
                    }
                }
            });
            let (dir, session_id, outcome, _) = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                run_scripted(&signal, ScriptedBehavior::WaitForAbort(entered), false),
            )
            .await
            .expect("scripted cancel wait must not hang");
            trigger.await.expect("trigger");
            let traces = runtime::turn_trace::read_session(dir.path(), &session_id);
            assert_eq!(traces.len(), 1);
            (outcome, traces[0].outcome)
        }

        let (user_outcome, user_trace) = run_abort_case(false).await;
        assert_eq!(user_outcome.expect_err("user cancel"), TurnAborted::UserCancelled);
        assert_eq!(user_trace, runtime::TurnOutcome::Cancelled);

        let (host_outcome, host_trace) = run_abort_case(true).await;
        assert_eq!(
            host_outcome.expect_err("host abort"),
            TurnAborted::Failed("turn aborted by host".to_string())
        );
        assert_eq!(host_trace, runtime::TurnOutcome::Failed);
    }

    #[tokio::test]
    async fn concurrent_error_and_dropped_receiver_stay_failed_while_completion_drains_blocks() {
        let err_signal = HookAbortSignal::new();
        let (_, _, err_outcome, _) = run_scripted(
            &err_signal,
            ScriptedBehavior::AbortAndFail {
                signal: err_signal.clone(),
                error: "provider 500 boom",
            },
            false,
        )
        .await;
        assert_eq!(
            err_outcome.expect_err("real runtime error"),
            TurnAborted::Failed("runtime: provider 500 boom".to_string())
        );

        let drop_signal = HookAbortSignal::new();
        let (dir, session_id, drop_outcome, _) =
            run_scripted(&drop_signal, ScriptedBehavior::HangUntilDropped, true).await;
        assert_eq!(
            drop_outcome.expect_err("channel drop"),
            TurnAborted::Failed("render stream receiver dropped".to_string())
        );
        let traces = runtime::turn_trace::read_session(dir.path(), &session_id);
        assert_eq!(traces.len(), 1);
        assert_eq!(traces[0].outcome, runtime::TurnOutcome::Failed);

        let ok_signal = HookAbortSignal::new();
        let (_, _, ok_outcome, texts) = run_scripted(
            &ok_signal,
            ScriptedBehavior::EmitAndComplete(&["alpha ", "beta"]),
            false,
        )
        .await;
        assert_eq!(ok_outcome.expect("turn completes").iterations, 1);
        assert_eq!(texts, vec!["alpha ".to_string(), "beta".to_string()]);
    }

    #[tokio::test]
    async fn receiver_drop_after_first_block_cancels_quiet_pending_provider_immediately() {
        let dir = tempfile::tempdir().expect("temp dir");
        let signal = HookAbortSignal::new();
        let (mut rt, session_id) = test_runtime(dir.path(), &signal);
        let (block_tx, mut block_rx) = mpsc::channel(4);
        let dropped = Arc::new(AtomicBool::new(false));

        let consumer = tokio::spawn(async move {
            let first = loop {
                let block = block_rx
                    .recv()
                    .await
                    .expect("receiver closed before observing first text block");
                if let RenderBlock::TextDelta { text, done, .. } = block {
                    assert!(!done, "first block must be incomplete");
                    break text;
                }
            };
            drop(block_rx);
            first
        });

        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            drive_scripted(
                &mut rt,
                &signal,
                ScriptedBehavior::EmitOneThenHang {
                    dropped: Arc::clone(&dropped),
                },
                block_tx,
            ),
        )
        .await
        .expect("dropping receiver after first block must not hang on quiet provider");

        assert_eq!(consumer.await.expect("consumer"), "first");
        assert!(
            dropped.load(Ordering::SeqCst),
            "pending provider future must be dropped once receiver closes"
        );
        assert_eq!(
            outcome.expect_err("receiver drop fails turn"),
            TurnAborted::Failed("render stream receiver dropped".to_string())
        );
        let traces = runtime::turn_trace::read_session(dir.path(), &session_id);
        assert_eq!(traces.len(), 1);
        assert_eq!(traces[0].outcome, runtime::TurnOutcome::Failed);
    }

    /// A text guard that runs to its deadline.
    struct SlowGuard;

    impl runtime::ToolGuardSeat for SlowGuard {
        fn command(&self, _ask: runtime::CommandAsk) {}

        fn command_ran(&self, _ran: runtime::CommandRan) -> futures_util::future::BoxFuture<'_, Option<String>> {
            Box::pin(async { None })
        }

        fn text(&self, _ask: runtime::TextAsk) -> futures_util::future::BoxFuture<'_, runtime::TextGuard> {
            Box::pin(async {
                tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
                runtime::TextGuard::default()
            })
        }
    }

    /// Esc while an answer is held for the text guard ends the turn at once, so
    /// the next words are taken as ever, and nothing of the answer is shown.
    #[tokio::test(start_paused = true)]
    async fn a_stop_does_not_wait_for_the_text_guard() {
        let dir = tempfile::tempdir().expect("temp dir");
        let signal = HookAbortSignal::new();
        let (mut rt, _) = test_runtime(dir.path(), &signal);
        *rt.tool_executor_mut() = StaticToolExecutor::new().register("read_file", |_| Ok("notes".to_string()));
        rt.set_tool_guard_seat(Some(Arc::new(SlowGuard)));
        let (block_tx, mut block_rx) = mpsc::channel(64);
        let pressed = std::time::Duration::from_millis(300);
        let began = tokio::time::Instant::now();
        let esc = signal.clone();
        tokio::spawn(async move {
            tokio::time::sleep(pressed).await;
            esc.abort();
        });

        let outcome = drive_scripted(&mut rt, &signal, ScriptedBehavior::ReadThenAnswer, block_tx).await;

        assert_eq!(outcome, Err(TurnAborted::UserCancelled));
        assert!(began.elapsed() <= pressed + ABORT_POLL, "the stop took {:?}", began.elapsed());
        while let Ok(block) = block_rx.try_recv() {
            assert!(!matches!(block, RenderBlock::TextDelta { .. }), "a held answer was shown: {block:?}");
        }
    }

    #[derive(Clone, Copy)]
    enum QueueAction {
        DrainInOrder,
        LateUserCancel,
        LateHostAbort,
        LateReceiverDrop,
        LateUserCancelThenDrain,
        LateHostAbortThenDrain,
    }

    async fn run_full_queue_case(
        fail_error: Option<&'static str>,
        action: QueueAction,
    ) -> (
        Result<runtime::TurnSummary, TurnAborted>,
        Vec<(String, bool)>,
        Vec<runtime::TurnOutcome>,
    ) {
        let dir = tempfile::tempdir().expect("temp dir");
        let signal = HookAbortSignal::new();
        let (mut rt, session_id) = test_runtime(dir.path(), &signal);
        let (block_tx, block_rx) = mpsc::channel(1);
        let (decided_tx, decided_rx) = oneshot::channel();
        let behavior = match fail_error {
            Some(error) => ScriptedBehavior::EmitAndFail {
                chunks: &["first ", "second ", "third"],
                error,
            },
            None => ScriptedBehavior::EmitAndComplete(&["first ", "second ", "third"]),
        };
        let trigger_signal = signal.clone();
        let (keep_rx_alive, moved_rx) = match action {
            QueueAction::DrainInOrder
            | QueueAction::LateReceiverDrop
            | QueueAction::LateUserCancelThenDrain
            | QueueAction::LateHostAbortThenDrain => (None, Some(block_rx)),
            QueueAction::LateUserCancel | QueueAction::LateHostAbort => (Some(block_rx), None),
        };
        let trigger = tokio::spawn(async move {
            decided_rx
                .await
                .expect("turn must decide before full-queue action");
            let mut blocks = Vec::new();
            match action {
                QueueAction::DrainInOrder => {
                    let mut rx = moved_rx.expect("receiver for normal drain");
                    while let Some(block) = rx.recv().await {
                        if let RenderBlock::TextDelta { text, done, .. } = block {
                            blocks.push((text, done));
                        }
                    }
                }
                QueueAction::LateUserCancel => trigger_signal.abort(),
                QueueAction::LateHostAbort => trigger_signal.abort_host(),
                QueueAction::LateReceiverDrop => drop(moved_rx),
                QueueAction::LateUserCancelThenDrain | QueueAction::LateHostAbortThenDrain => {
                    if matches!(action, QueueAction::LateUserCancelThenDrain) {
                        trigger_signal.abort();
                    } else {
                        trigger_signal.abort_host();
                    }
                    tokio::time::sleep(ABORT_POLL * 2).await;
                    let mut rx = moved_rx.expect("receiver for resumed drain");
                    while let Some(block) = rx.recv().await {
                        if let RenderBlock::TextDelta { text, done, .. } = block {
                            blocks.push((text, done));
                        }
                    }
                }
            }
            blocks
        });

        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            drive_scripted_to(
                &mut rt,
                &signal,
                behavior,
                RenderSink::channel(block_tx).with_decided_signal(decided_tx),
            ),
        )
        .await
        .expect("decided full-queue stream must not hang");
        drop(keep_rx_alive);
        let blocks = trigger.await.expect("trigger task");
        let traces = runtime::turn_trace::read_session(dir.path(), &session_id)
            .into_iter()
            .map(|record| record.outcome)
            .collect();
        (outcome, blocks, traces)
    }

    #[tokio::test]
    async fn full_queue_preserves_decided_completion_and_failure_across_late_cancels_and_normal_drain()
    {
        let (drained_ok, drained_blocks, drained_traces) =
            run_full_queue_case(None, QueueAction::DrainInOrder).await;
        assert_eq!(drained_ok.expect("normal drain completes").iterations, 1);
        assert_eq!(
            drained_blocks,
            vec![
                ("first ".to_string(), false),
                ("second ".to_string(), false),
                ("third".to_string(), true),
            ]
        );
        assert_eq!(drained_traces, vec![runtime::TurnOutcome::Completed]);

        for action in [
            QueueAction::LateUserCancel,
            QueueAction::LateHostAbort,
            QueueAction::LateReceiverDrop,
        ] {
            let (ok_outcome, _, ok_traces) = run_full_queue_case(None, action).await;
            assert_eq!(ok_outcome.expect("decided completion survives").iterations, 1);
            assert_eq!(ok_traces, vec![runtime::TurnOutcome::Completed]);

            let (err_outcome, _, err_traces) =
                run_full_queue_case(Some("provider 400 invalid request"), action).await;
            assert_eq!(
                err_outcome.expect_err("decided failure survives"),
                TurnAborted::Failed("runtime: provider 400 invalid request".to_string())
            );
            assert_eq!(err_traces, vec![runtime::TurnOutcome::Failed]);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn full_queue_resumed_receiver_gets_complete_answer_and_done_after_late_cancel() {
        let expected_completed = vec![
            ("first ".to_string(), false),
            ("second ".to_string(), false),
            ("third".to_string(), true),
        ];
        let expected_failed = vec![
            ("first ".to_string(), false),
            ("second ".to_string(), false),
            ("third".to_string(), false),
        ];
        for action in [
            QueueAction::LateUserCancelThenDrain,
            QueueAction::LateHostAbortThenDrain,
        ] {
            let (ok_outcome, ok_blocks, ok_traces) = run_full_queue_case(None, action).await;
            let verdict = TurnVerdict::of(&ok_outcome);
            assert_eq!(
                (verdict.completed(), verdict.cancelled, verdict.failed),
                (true, false, false)
            );
            assert!(verdict.error_note.is_none());
            assert_eq!(ok_outcome.expect("decided completion survives late cancel").iterations, 1);
            assert_eq!(ok_blocks, expected_completed);
            assert_eq!(ok_traces, vec![runtime::TurnOutcome::Completed]);

            let (err_outcome, err_blocks, err_traces) =
                run_full_queue_case(Some("provider 400 invalid request"), action).await;
            assert_eq!(
                err_outcome.expect_err("decided failure survives late cancel"),
                TurnAborted::Failed("runtime: provider 400 invalid request".to_string())
            );
            assert_eq!(err_blocks, expected_failed);
            assert_eq!(err_traces, vec![runtime::TurnOutcome::Failed]);
        }
    }

    fn text_block(text: &str, done: bool) -> RenderBlock {
        RenderBlock::TextDelta {
            id: BlockId(1),
            text: text.to_string(),
            done,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn drain_after_decision_keeps_unbounded_normal_drain_and_progress_after_late_abort() {
        let normal_abort = HookAbortSignal::new();
        let (render_tx, mut render_rx) = mpsc::channel(4);
        let (block_tx, mut block_rx) = mpsc::channel(1);
        block_tx.send(text_block("first ", false)).await.expect("fill queue");
        render_tx.send(text_block("third", true)).await.expect("buffer third");
        drop(render_tx);
        let reader = tokio::spawn(async move {
            tokio::time::sleep(LATE_ABORT_DRAIN_INACTIVITY * 4).await;
            let mut received = Vec::new();
            while let Some(block) = block_rx.recv().await {
                if let RenderBlock::TextDelta { text, done, .. } = block {
                    received.push((text, done));
                }
            }
            received
        });
        drain_after_decision(
            Some(text_block("second ", false)),
            &mut render_rx,
            &block_tx,
            &normal_abort,
            LATE_ABORT_DRAIN_INACTIVITY,
            None,
        )
        .await;
        drop(block_tx);
        assert_eq!(
            reader.await.expect("normal slow reader"),
            vec![
                ("first ".to_string(), false),
                ("second ".to_string(), false),
                ("third".to_string(), true),
            ]
        );

        let late_abort = HookAbortSignal::new();
        late_abort.abort();
        let (render_tx, mut render_rx) = mpsc::channel(4);
        let (block_tx, mut block_rx) = mpsc::channel(1);
        block_tx.send(text_block("first ", false)).await.expect("fill queue");
        render_tx.send(text_block("third ", false)).await.expect("buffer third");
        render_tx.send(text_block("fourth", true)).await.expect("buffer fourth");
        drop(render_tx);
        let step = LATE_ABORT_DRAIN_INACTIVITY / 2;
        let paced_reader = tokio::spawn(async move {
            let mut received = Vec::new();
            loop {
                tokio::time::sleep(step).await;
                let Some(block) = block_rx.recv().await else {
                    break;
                };
                if let RenderBlock::TextDelta { text, done, .. } = block {
                    received.push((text, done));
                }
            }
            received
        });
        drain_after_decision(
            Some(text_block("second ", false)),
            &mut render_rx,
            &block_tx,
            &late_abort,
            LATE_ABORT_DRAIN_INACTIVITY,
            None,
        )
        .await;
        drop(block_tx);
        assert_eq!(
            paced_reader.await.expect("progressing reader after late abort"),
            vec![
                ("first ".to_string(), false),
                ("second ".to_string(), false),
                ("third ".to_string(), false),
                ("fourth".to_string(), true),
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn drain_after_decision_releases_dropped_immediately_and_stalled_after_inactivity() {
        let drop_abort = HookAbortSignal::new();
        drop_abort.abort();
        let (render_tx, mut render_rx) = mpsc::channel(4);
        let (block_tx, block_rx) = mpsc::channel(1);
        block_tx.send(text_block("first ", false)).await.expect("fill queue");
        render_tx.send(text_block("third", true)).await.expect("buffer third");
        drop(render_tx);
        let dropper = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            drop(block_rx);
        });
        let drop_started = tokio::time::Instant::now();
        drain_after_decision(
            Some(text_block("second ", false)),
            &mut render_rx,
            &block_tx,
            &drop_abort,
            LATE_ABORT_DRAIN_INACTIVITY,
            None,
        )
        .await;
        let drop_elapsed = drop_started.elapsed();
        dropper.await.expect("dropper");
        assert!(
            drop_elapsed < LATE_ABORT_DRAIN_INACTIVITY / 2,
            "receiver drop should release immediately, waited {drop_elapsed:?}"
        );

        let stall_abort = HookAbortSignal::new();
        stall_abort.abort_host();
        let (render_tx, mut render_rx) = mpsc::channel(4);
        let (block_tx, keep_rx_alive) = mpsc::channel(1);
        block_tx.send(text_block("first ", false)).await.expect("fill queue");
        render_tx.send(text_block("third", true)).await.expect("buffer third");
        drop(render_tx);
        let stall_started = tokio::time::Instant::now();
        drain_after_decision(
            Some(text_block("second ", false)),
            &mut render_rx,
            &block_tx,
            &stall_abort,
            LATE_ABORT_DRAIN_INACTIVITY,
            None,
        )
        .await;
        let stall_elapsed = stall_started.elapsed();
        drop(keep_rx_alive);
        assert!(
            stall_elapsed >= LATE_ABORT_DRAIN_INACTIVITY
                && stall_elapsed < LATE_ABORT_DRAIN_INACTIVITY * 2,
            "stalled receiver should release at inactivity bound, waited {stall_elapsed:?}"
        );
    }

    fn collect_text_deltas(
        block_rx: &mut mpsc::Receiver<RenderBlock>,
        handoff: &RenderDrainHandoff,
    ) -> Vec<(String, bool)> {
        let mut received = Vec::new();
        while let Ok(block) = block_rx.try_recv() {
            if let RenderBlock::TextDelta { text, done, .. } = block {
                received.push((text, done));
            }
        }
        for block in handoff.take() {
            if let RenderBlock::TextDelta { text, done, .. } = block {
                received.push((text, done));
            }
        }
        received
    }

    async fn assert_handoff_bounded_capacity() {
        let cap_handoff = RenderDrainHandoff::new();
        let (cap_tx, mut cap_rx) = mpsc::channel(RENDER_STREAM_CAPACITY + 2);
        for index in 1..=RENDER_STREAM_CAPACITY + 1 {
            cap_tx
                .send(text_block(&format!("b{index}"), index == RENDER_STREAM_CAPACITY))
                .await
                .expect("queue cap block");
        }
        drop(cap_tx);
        cap_handoff.handoff(text_block("b0", false), &mut cap_rx);
        let taken = cap_handoff.take();
        assert_eq!(taken.len(), MAX_HANDOFF_BLOCKS);
        assert!(matches!(
            taken.front(),
            Some(RenderBlock::TextDelta { text, done: false, .. }) if text == "b0"
        ));
        let expected_last = format!("b{RENDER_STREAM_CAPACITY}");
        assert!(matches!(
            taken.back(),
            Some(RenderBlock::TextDelta { text, done: true, .. }) if text == expected_last.as_str()
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn drain_after_decision_hands_off_stalled_tail_and_separate_done_once_bounded() {
        for host in [false, true] {
            let abort = HookAbortSignal::new();
            if host {
                abort.abort_host();
            } else {
                abort.abort();
            }
            let handoff = RenderDrainHandoff::new();
            let (render_tx, mut render_rx) = mpsc::channel(4);
            let (block_tx, mut block_rx) = mpsc::channel(1);
            block_tx.send(text_block("first ", false)).await.expect("fill queue");
            render_tx.send(text_block("", true)).await.expect("buffer empty done");
            drop(render_tx);

            let started = tokio::time::Instant::now();
            drain_after_decision(
                Some(text_block("remaining", false)),
                &mut render_rx,
                &block_tx,
                &abort,
                LATE_ABORT_DRAIN_INACTIVITY,
                Some(&handoff),
            )
            .await;
            let elapsed = started.elapsed();
            drop(block_tx);
            assert!(
                elapsed >= LATE_ABORT_DRAIN_INACTIVITY
                    && elapsed < LATE_ABORT_DRAIN_INACTIVITY * 2,
                "stalled handoff should release at inactivity bound, waited {elapsed:?}"
            );
            assert_eq!(
                collect_text_deltas(&mut block_rx, &handoff),
                vec![
                    ("first ".to_string(), false),
                    ("remaining".to_string(), false),
                    (String::new(), true),
                ]
            );
            assert!(handoff.take().is_empty(), "handoff must yield at most once");
            let (_tx, mut extra_rx) = mpsc::channel(1);
            handoff.handoff(text_block("duplicate", true), &mut extra_rx);
            assert!(handoff.take().is_empty(), "second handoff must be ignored");
        }

        let drop_abort = HookAbortSignal::new();
        drop_abort.abort();
        let drop_handoff = RenderDrainHandoff::new();
        let (render_tx, mut render_rx) = mpsc::channel(4);
        let (block_tx, block_rx) = mpsc::channel(1);
        block_tx.send(text_block("first ", false)).await.expect("fill queue");
        render_tx.send(text_block("", true)).await.expect("buffer done");
        drop(render_tx);
        let dropper = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            drop(block_rx);
        });
        let drop_started = tokio::time::Instant::now();
        drain_after_decision(
            Some(text_block("remaining", false)),
            &mut render_rx,
            &block_tx,
            &drop_abort,
            LATE_ABORT_DRAIN_INACTIVITY,
            Some(&drop_handoff),
        )
        .await;
        let drop_elapsed = drop_started.elapsed();
        dropper.await.expect("dropper");
        assert!(drop_elapsed < LATE_ABORT_DRAIN_INACTIVITY / 2);
        assert!(drop_handoff.take().is_empty(), "dropped receiver must not hand off");

        assert_handoff_bounded_capacity().await;
    }

    async fn run_stalled_handoff_case(
        fail_error: Option<&'static str>,
        host_abort: bool,
    ) -> (
        Result<runtime::TurnSummary, TurnAborted>,
        Vec<(String, bool)>,
        Vec<runtime::TurnOutcome>,
    ) {
        let dir = tempfile::tempdir().expect("temp dir");
        let signal = HookAbortSignal::new();
        let (mut rt, session_id) = test_runtime(dir.path(), &signal);
        let (block_tx, mut block_rx) = mpsc::channel(1);
        let (decided_tx, decided_rx) = oneshot::channel();
        let handoff = RenderDrainHandoff::new();
        let behavior = match fail_error {
            Some(error) => ScriptedBehavior::EmitAndFail {
                chunks: &["first ", "remaining"],
                error,
            },
            None => ScriptedBehavior::EmitWithSeparateDone(&["first ", "remaining"]),
        };
        let trigger_signal = signal.clone();
        let trigger = tokio::spawn(async move {
            decided_rx
                .await
                .expect("turn must decide before late abort stall");
            if host_abort {
                trigger_signal.abort_host();
            } else {
                trigger_signal.abort();
            }
        });

        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            drive_scripted_to(
                &mut rt,
                &signal,
                behavior,
                RenderSink::with_handoff(block_tx, handoff.clone()).with_decided_signal(decided_tx),
            ),
        )
        .await
        .expect("stalled handoff stream must not hang");
        trigger.await.expect("trigger task");
        let blocks = collect_text_deltas(&mut block_rx, &handoff);
        assert!(handoff.take().is_empty(), "handoff must not redeliver");
        let traces = runtime::turn_trace::read_session(dir.path(), &session_id)
            .into_iter()
            .map(|record| record.outcome)
            .collect();
        (outcome, blocks, traces)
    }

    #[tokio::test(start_paused = true)]
    async fn full_queue_stalled_past_inactivity_preserves_separate_done_and_decided_failure_via_handoff(
    ) {
        for host_abort in [false, true] {
            let (ok_outcome, ok_blocks, ok_traces) =
                run_stalled_handoff_case(None, host_abort).await;
            let verdict = TurnVerdict::of(&ok_outcome);
            assert!(verdict.completed());
            assert!(!verdict.cancelled);
            assert!(!verdict.failed);
            assert!(verdict.error_note.is_none());
            assert_eq!(ok_outcome.expect("decided completion survives stall").iterations, 1);
            assert_eq!(
                ok_blocks,
                vec![
                    ("first ".to_string(), false),
                    ("remaining".to_string(), false),
                    (String::new(), true),
                ]
            );
            assert_eq!(ok_traces, vec![runtime::TurnOutcome::Completed]);

            let (err_outcome, err_blocks, err_traces) =
                run_stalled_handoff_case(Some("provider 400 invalid request"), host_abort).await;
            assert_eq!(
                err_outcome.expect_err("decided failure survives stall"),
                TurnAborted::Failed("runtime: provider 400 invalid request".to_string())
            );
            assert_eq!(
                err_blocks,
                vec![
                    ("first ".to_string(), false),
                    ("remaining".to_string(), false),
                ]
            );
            assert_eq!(err_traces, vec![runtime::TurnOutcome::Failed]);
        }
    }
}
