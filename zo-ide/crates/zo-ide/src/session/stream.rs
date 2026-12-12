//! 턴 하나를 `RenderBlock` 채널로 흘리는 드라이버.
//!
//! 포팅: zo-cli `session/ndjson_summary.rs` 의 `drive_render_stream` 만. `-p` 텍스트/NDJSON 원샷 드라이버들은 가져오지
//! 않았다 — 이 프런트엔드의 소비자는 항상 `ide::render` 다.
//!
//! 프롬프터 주입 지점이 여기다 — TUI 든 IDE 파이프든 자기 어댑터를
//! `Arc<dyn PermissionPrompter>` 로 넘긴다.

use std::sync::Arc;

use runtime::message_stream::RenderBlock;

/// Typed non-completion outcome for a streaming turn.
///
/// Mirrors `openai/codex`'s typed abort boundary: explicit user cancellation
/// (`StreamingTurnError::Cancelled` paired with `HookAbortOrigin::User`) stays
/// distinct from real provider, host, or render-channel failures without
/// matching error strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TurnAborted {
    /// Explicitly cancelled by the user.
    UserCancelled,
    /// Failed due to a provider, runtime, permission, host, or channel error.
    Failed(String),
}

impl std::fmt::Display for TurnAborted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UserCancelled => f.write_str("turn cancelled by user"),
            Self::Failed(error) => f.write_str(error),
        }
    }
}

/// 턴을 스트리밍 런타임으로 돌리며 모든 블록을 `block_tx` 로 전달한다.
///
/// 포워딩 루프는 턴이 내부 sender 를 놓으면 끝난다. 호출자의 receiver 가
/// 먼저 끊기면 진행 중 턴을 취소해, 사라진 소비자를 위해 비싼 모델 요청이
/// 끝까지 돌지 않게 한다.
pub(crate) async fn drive_render_stream(
    rt: &mut runtime::ConversationRuntime<crate::AnthropicRuntimeClient, crate::CliToolExecutor>,
    live_client: Arc<dyn runtime::AsyncApiClient>,
    input: String,
    images: Vec<(String, String)>,
    // 배너가 이미 말한 모델 — 이제 이 함수는 쓰지 않는다. 호출부(plain_session)
    // 를 건드리지 않으려고 자리만 남겨 뒀다.
    model: &str,
    block_tx: tokio::sync::mpsc::Sender<RenderBlock>,
    prompter: Arc<dyn runtime::permission::PermissionPrompter>,
) -> Result<runtime::TurnSummary, TurnAborted> {
    rt.tool_executor_mut()
        .tool_registry_mut()
        .context()
        .set_active_model(model);
    drive_render_stream_with(rt, live_client, input, images, model, block_tx, prompter).await
}

async fn drive_render_stream_with<C, E>(
    rt: &mut runtime::ConversationRuntime<C, E>,
    live_client: Arc<dyn runtime::AsyncApiClient>,
    input: String,
    images: Vec<(String, String)>,
    model: &str,
    block_tx: tokio::sync::mpsc::Sender<RenderBlock>,
    prompter: Arc<dyn runtime::permission::PermissionPrompter>,
) -> Result<runtime::TurnSummary, TurnAborted>
where
    C: runtime::ApiClient,
    E: runtime::ToolExecutor,
{
    rt.set_async_api_client(live_client);
    rt.set_context_model(model);
    let (render_tx, mut render_rx) = tokio::sync::mpsc::channel::<RenderBlock>(64);

    // 턴 시작을 알리는 `· session start · model …` System 블록이 여기 있었다.
    // codex 패인에는 그런 줄이 없다 — 배너가 이미 모델을 말했고, 턴마다
    // 되풀이할 이유도 없다. 렌더러에서 문자열로 숨기는 대신 근원에서 뺀다.
    let turn_result = {
        let turn = rt.run_turn_streaming_maybe_deep(input, images, render_tx, prompter);
        let forward = async {
            while let Some(block) = render_rx.recv().await {
                block_tx.send(block).await.map_err(|_| ())?;
            }
            Ok::<(), ()>(())
        };
        tokio::pin!(turn);
        tokio::pin!(forward);
        tokio::select! {
            biased;
            turn_result = &mut turn => {
                let _ = (&mut forward).await;
                Ok(turn_result)
            }
            forward_result = &mut forward => match forward_result {
                Ok(()) => Ok((&mut turn).await),
                Err(()) => Err(()),
            },
        }
    };

    match turn_result {
        Ok(Ok(summary)) => Ok(summary),
        Ok(Err(runtime::StreamingTurnError::Cancelled)) => {
            match rt.hook_abort_signal().origin() {
                Some(runtime::HookAbortOrigin::User) => Err(TurnAborted::UserCancelled),
                Some(runtime::HookAbortOrigin::Host) => {
                    Err(TurnAborted::Failed("turn aborted by host".to_string()))
                }
                None => Err(TurnAborted::Failed(
                    runtime::StreamingTurnError::Cancelled.to_string(),
                )),
            }
        }
        Ok(Err(error)) => Err(TurnAborted::Failed(error.to_string())),
        Err(()) => {
            if !rt.hook_abort_signal().is_handled() {
                let _ = rt.cancel_streaming_turn_by_host("render stream receiver dropped");
            }
            Err(TurnAborted::Failed(
                "render stream receiver dropped".to_string(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Arc;

    use runtime::message_stream::{BlockId, RenderBlock};
    use runtime::permission::{PermissionDecision, PermissionError, PermissionPrompter, PermissionRequest};
    use runtime::{
        ApiClient, ApiRequest, AssistantEvent, AsyncApiClient, ConversationRuntime,
        HookAbortSignal, PermissionMode, PermissionPolicy, RuntimeError, StaticToolExecutor,
    };
    use tokio::sync::{mpsc, Notify};

    use super::{drive_render_stream_with, TurnAborted};

    struct UnusedSyncClient;

    impl ApiClient for UnusedSyncClient {
        fn stream(&mut self, _request: ApiRequest) -> Result<Vec<AssistantEvent>, RuntimeError> {
            Ok(vec![
                AssistantEvent::TextDelta("unused".to_string()),
                AssistantEvent::MessageStop,
            ])
        }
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

    enum ScriptedBehavior {
        WaitForAbort(Arc<Notify>),
        AbortAndFail {
            signal: HookAbortSignal,
            error: &'static str,
        },
        EmitAndComplete(Vec<&'static str>),
        HangUntilDropped,
    }

    struct ScriptedAsyncClient {
        behavior: ScriptedBehavior,
    }

    impl AsyncApiClient for ScriptedAsyncClient {
        fn stream_async<'a>(
            &'a self,
            _request: ApiRequest,
            render_tx: mpsc::Sender<RenderBlock>,
            text_block_id: BlockId,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<AssistantEvent>, RuntimeError>> + Send + 'a>>
        {
            Box::pin(async move {
                match &self.behavior {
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
                            let done = index + 1 == chunks.len();
                            let _ = render_tx
                                .send(RenderBlock::TextDelta {
                                    id: text_block_id,
                                    text: (*chunk).to_string(),
                                    done,
                                })
                                .await;
                            events.push(AssistantEvent::TextDelta((*chunk).to_string()));
                        }
                        events.push(AssistantEvent::MessageStop);
                        Ok(events)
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
                }
            })
        }
    }

    fn test_runtime(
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

    #[tokio::test]
    async fn user_cancel_returns_typed_user_cancelled_and_records_trace_once() {
        let dir = tempfile::tempdir().expect("temp dir");
        let signal = HookAbortSignal::new();
        let (mut rt, session_id) = test_runtime(dir.path(), &signal);
        let entered = Arc::new(Notify::new());
        let client: Arc<dyn AsyncApiClient> = Arc::new(ScriptedAsyncClient {
            behavior: ScriptedBehavior::WaitForAbort(Arc::clone(&entered)),
        });
        let (block_tx, mut block_rx) = mpsc::channel(64);
        let aborter = signal.clone();
        let trigger = tokio::spawn(async move {
            entered.notified().await;
            aborter.abort();
        });

        let outcome = drive_render_stream_with(
            &mut rt,
            client,
            "stop this".to_string(),
            Vec::new(),
            "claude-sonnet-4-6",
            block_tx,
            Arc::new(DenyPrompter),
        )
        .await;
        trigger.await.expect("trigger");
        while block_rx.try_recv().is_ok() {}

        assert_eq!(outcome.expect_err("user cancel"), TurnAborted::UserCancelled);
        let traces = runtime::turn_trace::read_session(dir.path(), &session_id);
        assert_eq!(traces.len(), 1, "cancelled trace is recorded once");
        assert_eq!(traces[0].outcome, runtime::TurnOutcome::Cancelled);
    }

    #[tokio::test]
    async fn host_abort_inside_stream_stays_failure_not_user_cancelled() {
        let dir = tempfile::tempdir().expect("temp dir");
        let signal = HookAbortSignal::new();
        let (mut rt, session_id) = test_runtime(dir.path(), &signal);
        let entered = Arc::new(Notify::new());
        let client: Arc<dyn AsyncApiClient> = Arc::new(ScriptedAsyncClient {
            behavior: ScriptedBehavior::WaitForAbort(Arc::clone(&entered)),
        });
        let (block_tx, mut block_rx) = mpsc::channel(64);
        let aborter = signal.clone();
        let trigger = tokio::spawn(async move {
            entered.notified().await;
            aborter.abort_host();
        });

        let outcome = drive_render_stream_with(
            &mut rt,
            client,
            "host stop".to_string(),
            Vec::new(),
            "claude-sonnet-4-6",
            block_tx,
            Arc::new(DenyPrompter),
        )
        .await;
        trigger.await.expect("trigger");
        while block_rx.try_recv().is_ok() {}

        assert_eq!(
            outcome.expect_err("host abort"),
            TurnAborted::Failed("turn aborted by host".to_string())
        );
        let traces = runtime::turn_trace::read_session(dir.path(), &session_id);
        assert_eq!(traces.len(), 1);
        assert_eq!(traces[0].outcome, runtime::TurnOutcome::Failed);
    }

    #[tokio::test]
    async fn concurrent_provider_error_with_user_abort_never_turns_into_cancelled() {
        let dir = tempfile::tempdir().expect("temp dir");
        let signal = HookAbortSignal::new();
        let (mut rt, _) = test_runtime(dir.path(), &signal);
        let client: Arc<dyn AsyncApiClient> = Arc::new(ScriptedAsyncClient {
            behavior: ScriptedBehavior::AbortAndFail {
                signal: signal.clone(),
                error: "provider 500 boom",
            },
        });
        let (block_tx, _block_rx) = mpsc::channel(64);

        let outcome = drive_render_stream_with(
            &mut rt,
            client,
            "fail loudly".to_string(),
            Vec::new(),
            "claude-sonnet-4-6",
            block_tx,
            Arc::new(DenyPrompter),
        )
        .await;

        assert_eq!(
            outcome.expect_err("real runtime error"),
            TurnAborted::Failed("runtime: provider 500 boom".to_string())
        );
    }

    #[tokio::test]
    async fn dropped_render_receiver_reports_channel_failure_and_records_host_failure() {
        let dir = tempfile::tempdir().expect("temp dir");
        let signal = HookAbortSignal::new();
        let (mut rt, session_id) = test_runtime(dir.path(), &signal);
        let client: Arc<dyn AsyncApiClient> = Arc::new(ScriptedAsyncClient {
            behavior: ScriptedBehavior::HangUntilDropped,
        });
        let (block_tx, block_rx) = mpsc::channel(64);
        drop(block_rx);

        let outcome = drive_render_stream_with(
            &mut rt,
            client,
            "drop rx".to_string(),
            Vec::new(),
            "claude-sonnet-4-6",
            block_tx,
            Arc::new(DenyPrompter),
        )
        .await;

        assert_eq!(
            outcome.expect_err("channel drop"),
            TurnAborted::Failed("render stream receiver dropped".to_string())
        );
        let traces = runtime::turn_trace::read_session(dir.path(), &session_id);
        assert_eq!(traces.len(), 1);
        assert_eq!(traces[0].outcome, runtime::TurnOutcome::Failed);
    }

    #[tokio::test]
    async fn completion_drains_remaining_render_blocks_before_returning() {
        let dir = tempfile::tempdir().expect("temp dir");
        let signal = HookAbortSignal::new();
        let (mut rt, _) = test_runtime(dir.path(), &signal);
        let client: Arc<dyn AsyncApiClient> = Arc::new(ScriptedAsyncClient {
            behavior: ScriptedBehavior::EmitAndComplete(vec!["alpha ", "beta"]),
        });
        let (block_tx, mut block_rx) = mpsc::channel(64);

        let summary = drive_render_stream_with(
            &mut rt,
            client,
            "finish".to_string(),
            Vec::new(),
            "claude-sonnet-4-6",
            block_tx,
            Arc::new(DenyPrompter),
        )
        .await
        .expect("turn completes");

        assert_eq!(summary.iterations, 1);
        let mut texts = Vec::new();
        while let Ok(block) = block_rx.try_recv() {
            if let RenderBlock::TextDelta { text, .. } = block {
                texts.push(text);
            }
        }
        assert_eq!(texts, vec!["alpha ".to_string(), "beta".to_string()]);
    }
}
