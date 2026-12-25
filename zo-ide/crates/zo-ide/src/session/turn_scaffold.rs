//! 턴 하나의 **배선** — 두 프런트엔드가 같은 한 벌을 쓴다.
//!
//! [`crate::tui::app`] 과 [`crate::ide::run_loop`] 은 화면이 완전히 다르다(하나는
//! painter 가 그리는 뷰포트, 하나는 append-only 스트림). 그런데 그 화면 뒤의
//! 배선 — 블록 채널, 권한 펌프, user-question 채널 설치, [`HookAbortSignal`] 과
//! 취소 플래그, 스티어 큐, IDE 채널의 `begin_turn`/`end_turn`, 턴이 끝난 뒤의
//! 잔여 블록 드레인 — 은 같다. 그것이 두 벌로 있으면 한쪽만 고쳐지고, 실제로
//! 그렇게 됐다(드레인 루프가 갈렸다). 그래서 배선만 여기 한 자리에 모은다.
//!
//! 쓰는 법은 세 걸음이다.
//!
//! 1. [`TurnScaffold::start`] — 채널·펌프·신호를 세우고 블록 수신기를 받는다.
//! 2. [`TurnScaffold::launch`] 로 꺼낸 [`TurnLaunch`] 를 턴 모양에 맞게 쓴다.
//!    세션을 빌린 채 도는 프런트는 [`TurnLaunch::drive`], 세션을 통째로 다른
//!    task 에 넘기는 프런트는 [`TurnLaunch::spawn`].
//! 3. 턴이 끝나면 [`TurnScaffold::drain`] 으로 남은 블록을 비우고
//!    [`TurnScaffold::finish`] 로 펌프를 끊고 IDE 에 종료를 알린다.
//!
//! 남는 것은 화면 처리뿐이다 — `select!` 팔의 UI 반응, 파킹/다이얼로그, 노트.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use futures_util::FutureExt as _;
use runtime::message_stream::{BlockIdGen, RenderBlock};
use runtime::permission::{ChannelPrompter, PermissionPrompter};
use runtime::{HookAbortSignal, SteeringQueue, ToolCancelSignal, TurnSummary};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::ide::channel::wire::TurnOutcome;
use crate::ide::events::{self, EventsChannel};
use crate::session::permission_bridge::{run_permission_pump, PermissionBridgeError};
use crate::session::plain_session::{CompactReport, PlainSession};
use crate::session::stream::{RenderDrainHandoff, RenderSink, TurnAborted};
use crate::session::task_continuity::SendWords;
use crate::session::user_question_bridge::install_tui_user_question_channel;

/// 블록 채널 용량 — 두 프런트엔드가 같은 값을 쓴다.
const RENDER_CHANNEL_CAPACITY: usize = 64;

/// 권한 프롬프터가 한 번에 물고 있을 수 있는 요청 수. code-rules R8 이 작게
/// 두라고 하는 자리다 — 펌프가 한 장씩 렌더 채널로 옮긴다.
const PERMISSION_QUEUE_CAPACITY: usize = 4;

/// 도는 턴 하나에 붙어 있는 배선 전부.
pub(crate) struct TurnScaffold<'channel> {
    /// 이번 턴의 블록 id 발급기. 프런트가 제 손으로 만드는 블록
    /// (유저 메시지 셀)도 같은 발급기에서 번호를 받아야 한다.
    pub(crate) ids: BlockIdGen,
    /// 훅 중단 신호 — 취소가 훅 실행까지 닿는 길.
    abort: HookAbortSignal,
    /// 사람이 끊었는가. 턴 결과 판정([`Self::finish`])이 이 값을 읽는다.
    cancel: Arc<AtomicBool>,
    /// 열려 있으면 IDE 이벤트 채널. 맨 터미널에서는 `None` 이다.
    pub(crate) ide: Option<&'channel EventsChannel>,
    /// 턴 중 스티어 큐. 런타임이 없으면 `None`.
    steer: Option<SteeringQueue>,
    /// 도는 도구를 끊는 신호. `abort`·`cancel` 은 깃발이라 도구 디스패치의
    /// `select!` 가 읽지 않는다 — 물린 도구를 실제로 놓게 하는 건 이것뿐이다.
    tool_cancel: ToolCancelSignal,
    /// 끊기가 사람이 턴 중에 친 글을 지금 보내는 것인가 — 세션이 턴 끝에서
    /// 읽는다. 턴마다 내린 채 받는다([`Self::interrupt_to_send`]).
    send_words: SendWords,
    /// IDE 채널이 발급한 이번 턴 번호.
    turn_id: Option<u64>,
    /// 권한 요청을 [`RenderBlock::PermissionPrompt`] 로 바꾸는 펌프.
    pump: JoinHandle<Result<(), PermissionBridgeError>>,
    /// 턴 future 에 넘길 재료 — [`Self::launch`] 가 한 번만 꺼낸다.
    launch: Option<TurnLaunch>,
    /// Post-decision blocks handed off if late-abort draining stalls on a full
    /// screen channel; drained once after `block_rx` in [`Self::drain`].
    handoff: RenderDrainHandoff,
    /// A window notice that came while nothing could take it — a compaction
    /// has no turn to steer (t-75726). [`Self::finish`] puts it back, so it
    /// opens the next turn instead of being lost.
    held_notice: Option<String>,
    /// Shares the runtime's receipt for the latest mid-turn window notice.
    notices: Option<runtime::WindowNotices>,
    /// The shells and helpers the turn leaves running, for its end frame
    /// ([`Self::leaves_running`], t-158340).
    shells: usize,
    helpers: usize,
}

/// `run_turn` 에 넘길 재료 한 벌. 한 턴에 한 번만 존재한다 — 소유로 넘겨야
/// 턴 future 가 스캐폴드를 빌리지 않고, 프런트가 도는 동안 스캐폴드를 그대로
/// 쓸 수 있다.
pub(crate) struct TurnLaunch {
    blocks: mpsc::Sender<RenderBlock>,
    prompter: Arc<dyn PermissionPrompter>,
    abort: HookAbortSignal,
    cancel: Arc<AtomicBool>,
    handoff: RenderDrainHandoff,
    #[cfg(all(test, unix))]
    decided: Option<tokio::sync::oneshot::Sender<()>>,
}

impl TurnScaffold<'_> {
    /// 배선을 세운다. 돌려주는 수신기가 이번 턴의 렌더 블록 전부를 나른다.
    ///
    /// IDE 채널이 열려 있으면 여기서 `turn{phase:"start"}` 가 나간다 — 창은
    /// 첫 블록보다 **먼저** 턴이 열린 것을 본다.
    pub(crate) fn start(session: &mut PlainSession) -> (Self, mpsc::Receiver<RenderBlock>) {
        let ide = events::channel();
        let opened_by = session.notice_marked().then_some(core_types::session::MessageOrigin::Notice);
        let turn_id = ide.map(|ide| match opened_by {
            Some(origin) => ide.begin_turn_by(origin.as_str()),
            None => ide.begin_turn(),
        });
        let (block_tx, block_rx) = mpsc::channel::<RenderBlock>(RENDER_CHANNEL_CAPACITY);
        let ids = BlockIdGen::default();

        let (prompter, request_rx) = ChannelPrompter::new(PERMISSION_QUEUE_CAPACITY);
        let pump = tokio::spawn(run_permission_pump(
            request_rx,
            block_tx.clone(),
            ids.clone(),
        ));
        if let Some(inner) = session.runtime.try_runtime_mut() {
            install_tui_user_question_channel(
                inner.tool_executor_mut().tool_registry_mut(),
                block_tx.clone(),
                ids.clone(),
            );
        }

        let abort = HookAbortSignal::new();
        let cancel = Arc::new(AtomicBool::new(false));
        let handoff = RenderDrainHandoff::new();
        let scaffold = Self {
            ids,
            abort: abort.clone(),
            cancel: Arc::clone(&cancel),
            ide,
            steer: session.steering_handle(),
            tool_cancel: session.tool_cancel_handle(),
            send_words: session.send_words_for_turn(),
            turn_id,
            pump,
            launch: Some(TurnLaunch {
                blocks: block_tx,
                prompter: Arc::new(prompter),
                abort,
                cancel,
                handoff: handoff.clone(),
                #[cfg(all(test, unix))]
                decided: None,
            }),
            handoff,
            held_notice: None,
            notices: session.runtime.try_runtime().map(runtime::ConversationRuntime::window_notices),
            shells: 0,
            helpers: 0,
        };
        (scaffold, block_rx)
    }

    /// 턴 future 에 넘길 재료를 꺼낸다 — 한 턴에 한 번.
    ///
    /// # Panics
    ///
    /// 같은 스캐폴드에서 두 번 부르면 패닉한다. 턴은 하나뿐이다.
    pub(crate) fn launch(&mut self) -> TurnLaunch {
        self.launch
            .take()
            .expect("a scaffold launches exactly one turn")
    }

    /// 사람이(또는 IDE 의 Stop 이) 턴을 끊었다 — 취소 플래그와 훅 중단을 함께
    /// 세운다. 둘 중 하나만 세우면 훅이 계속 돌거나(abort 누락) 끝난 턴이
    /// 실패로 보고된다(cancel 누락).
    pub(crate) fn cancel_turn(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.abort.abort();
        // 도는 `Workflow` 는 끊을 수 없는 blocking 스레드에 있고 위의 깃발을
        // 읽지 않는다 — 제 깃발을 따로 세워야 다음 단계를 시작하지 않는다.
        tools::request_foreground_workflow_cancel();
        // 깃발 **다음에** 이것. 도구가 떠 있는 동안 턴은 런타임의
        // `await_cancellable_tool_dispatch` 안에 주차돼 있고, 그 `select!` 의
        // 두 팔은 "도구 완료" 와 "이 신호" 뿐이다 — 위의 깃발 둘은 거기서
        // 아무도 읽지 않는다. 신호가 마지막인 건 순서 때문이다: 깨어난 턴이
        // 다음 스트림 레이스에서 곧바로 중단 깃발을 보고 취소로 앉도록.
        //
        // 신호는 물린 포그라운드 bash 에 SIGINT 까지 보낸다(런타임 쪽
        // `interrupt_foreground_bash`) — 끊긴 도구가 뒤에 남지 않는다.
        self.tool_cancel.cancel_running_tools();
    }

    /// 사람이 턴 중에 친 글을 지금 보내려고 끊는다(입력창의 Esc, 보낼 글이
    /// 있을 때) — [`Self::cancel_turn`] 과 같이 끊되, 세션이 이 끊기를 멈춤이
    /// 아니라 「글을 보냄」으로 읽도록 깃발을 **먼저** 세운다(t-72017).
    pub(crate) fn interrupt_to_send(&self) {
        self.send_words.raise();
        self.cancel_turn();
    }

    /// 사람이 이 턴을 끊었는가. 화면은 이 답으로 취소와 실패를 가른다 —
    /// 취소가 남기는 "receiver dropped" 는 사고가 아니라 사람의 뜻이다.
    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// Keep a window notice for the turn after this one
    /// ([`Self::held_notice`]); a later one replaces it.
    pub(crate) fn hold_notice(&mut self, text: String) {
        self.held_notice = Some(text);
    }

    /// Offer a window notice to the current request, or hold it for the next turn.
    pub(crate) fn steer_notice(&mut self, text: String) {
        if let Some(notices) = &self.notices {
            notices.offer(text);
        } else {
            self.hold_notice(text);
        }
    }

    /// 사람이 턴 중에 넣은 줄을 스티어 큐에 넣는다. 줄이 큐에 들어갔으면 참 —
    /// 런타임이 없어 큐 자체가 없으면 거짓이고, 그때 화면은 `↳ steer queued`
    /// 를 쓰지 않는다(들어가지도 않은 줄을 들어갔다고 적지 않는다).
    pub(crate) fn steer(&self, text: String) -> bool {
        let Some(queue) = self.steer.as_ref() else {
            return false;
        };
        queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(text);
        true
    }

    /// 블록 한 장을 IDE 채널에 싣는다 — 프롬프트면 그 `prompt_id`.
    pub(crate) fn publish(&self, block: &RenderBlock) -> Option<u64> {
        self.ide.and_then(|channel| channel.publish(block))
    }

    /// 턴 future 가 sender 를 놓은 뒤 채널에 남은 블록을 비운다.
    ///
    /// 남은 블록도 **살아 있는 블록과 같은 배선**을 지난다 — 훅 보고(호출자의
    /// `handle` 안)와 IDE 채널을 거친다. 두 프런트엔드가 여기서 갈려 있었고,
    /// 한쪽은 화면에만 밀어넣고 훅과 채널을 건너뛰었다. 건너뛰면 마지막
    /// `ToolResult` 와 답변 꼬리가 사라진다: Stop 훅이 받는 마지막 어시스턴트
    /// 텍스트가 잘리고, 창의 대화에는 답의 끝이 오지 않는다.
    /// 스트림의 마지막 몇 장이 이 자리에 남는 것은 드문 일이 아니라 **흔한**
    /// 일이다 — 턴 future 는 sender 를 놓자마자 끝나고, 채널에는 아직 우리가
    /// 안 읽은 것이 남는다.
    ///
    /// 프롬프트만 예외다. 답할 responder 는 턴과 함께 이미 죽었으므로 창에
    /// 싣지 않는다 — 실었다면 바로 뒤 [`Self::finish`] 의 `end_turn` 이 같은
    /// 프레임을 도로 거둔다. 화면에서 내리는 일(파킹 해제·dismiss)은 호출자의
    /// `handle` 이 한다.
    pub(crate) fn drain<F>(&self, blocks: &mut mpsc::Receiver<RenderBlock>, mut handle: F)
    where
        F: FnMut(RenderBlock),
    {
        let mut emit = |block: RenderBlock| {
            if !is_prompt(&block) {
                let _ = self.publish(&block);
            }
            handle(block);
        };
        while let Ok(block) = blocks.try_recv() {
            emit(block);
        }
        for block in self.handoff.take() {
            emit(block);
        }
    }

    /// 턴이 끝났다 — 펌프를 끊고 IDE 에 결과를 알린다.
    pub(crate) fn finish<O: TurnFinishOutcome>(mut self, outcome: &O) {
        self.pump.abort();
        let unread = self.notices.as_ref().and_then(runtime::WindowNotices::take_unread);
        self.held_notice = self.held_notice.or(unread);
        if let (Some(text), Some(channel)) = (self.held_notice.take(), self.ide) {
            channel.restore_notice(text);
        }
        let (Some(channel), Some(turn_id)) = (self.ide, self.turn_id) else {
            return;
        };
        let (result, error) = outcome.turn_outcome();
        let unanswered = outcome.unanswered_attempts();
        channel.finish_turn(
            turn_id,
            result,
            error,
            (self.shells, self.helpers),
            self.cancelled(),
            unanswered,
        );
    }

    /// The turn leaves `shells` and `helpers` of its own running. Told before
    /// [`Self::finish`], which puts them on the end frame so the window does
    /// not draw the pane at rest (t-158340).
    pub(crate) fn leaves_running(&mut self, shells: usize, helpers: usize) {
        self.shells = shells;
        self.helpers = helpers;
    }
}

pub(crate) trait TurnFinishOutcome {
    fn turn_outcome(&self) -> (TurnOutcome, Option<&str>);
    fn unanswered_attempts(&self) -> Option<usize> {
        None
    }
}

impl TurnFinishOutcome for Result<TurnSummary, TurnAborted> {
    fn turn_outcome(&self) -> (TurnOutcome, Option<&str>) {
        match self {
            Ok(_) => (TurnOutcome::Completed, None),
            Err(TurnAborted::UserCancelled) => (TurnOutcome::Cancelled, None),
            Err(TurnAborted::Failed(error)) => (TurnOutcome::Failed, Some(error.as_str())),
        }
    }

    fn unanswered_attempts(&self) -> Option<usize> {
        match self {
            Ok(summary) => summary.unanswered_attempts.filter(|attempts| *attempts > 0),
            Err(_) => None,
        }
    }
}

impl TurnFinishOutcome for Result<CompactReport, String> {
    fn turn_outcome(&self) -> (TurnOutcome, Option<&str>) {
        match self {
            Ok(CompactReport::Cancelled) => (TurnOutcome::Cancelled, None),
            Ok(_) => (TurnOutcome::Completed, None),
            Err(error) => (TurnOutcome::Failed, Some(error.as_str())),
        }
    }
}

#[cfg(test)]
impl TurnFinishOutcome for Result<(), String> {
    fn turn_outcome(&self) -> (TurnOutcome, Option<&str>) {
        match self {
            Ok(()) => (TurnOutcome::Completed, None),
            Err(error) => (TurnOutcome::Failed, Some(error.as_str())),
        }
    }
}

/// The shells a turn leaves the window to wait on (t-158340): those still
/// running when it completed, none when it failed or was cut short — such a
/// turn ended for the person, and its `Stop` must not hold the pane at work.
pub(crate) fn shells_to_wait_on(cancelled: bool, failed: bool, running: usize) -> usize {
    if cancelled || failed { 0 } else { running }
}

impl TurnLaunch {
    /// 세션을 **빌린 채** 도는 턴 — 호출자가 이 future 를 제 `select!` 에
    /// pin 한다(파이프 REPL).
    pub(crate) async fn drive(
        self,
        session: &mut PlainSession,
        input: &str,
    ) -> Result<TurnSummary, TurnAborted> {
        let sink = RenderSink::with_handoff(self.blocks, self.handoff);
        #[cfg(all(test, unix))]
        let sink = if let Some(decided) = self.decided {
            sink.with_decided_signal(decided)
        } else {
            sink
        };
        let outcome = Box::pin(catch_lifeline_panic(
            session.run_turn_with_images_outcome_to(
                input,
                Vec::new(),
                sink,
                self.prompter,
                self.abort,
                self.cancel,
            ),
        ))
        .await;
        match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                session.record_process_event("lifeline_panic", &error);
                Err(TurnAborted::Failed(error))
            }
        }
    }

    /// 세션을 **통째로 가져가** 다른 task 에서 도는 턴 — 턴 준비의 동기 구간이
    /// 프레임 틱과 키 입력을 붙잡지 않아야 하는 프런트(TUI)가 쓴다. 세션은
    /// join 값으로 돌아온다.
    pub(crate) fn spawn(
        self,
        mut session: PlainSession,
        input: String,
        images: Vec<(String, String)>,
    ) -> JoinHandle<(PlainSession, Result<TurnSummary, TurnAborted>)> {
        tokio::spawn(async move {
            let sink = RenderSink::with_handoff(self.blocks, self.handoff);
            #[cfg(all(test, unix))]
            let sink = if let Some(decided) = self.decided {
                sink.with_decided_signal(decided)
            } else {
                sink
            };
            let guarded = Box::pin(catch_lifeline_panic(
                session.run_turn_with_images_outcome_to(
                    &input,
                    images,
                    sink,
                    self.prompter,
                    self.abort,
                    self.cancel,
                ),
            ))
            .await;
            let outcome = match guarded {
                Ok(outcome) => outcome,
                Err(error) => {
                    session.record_process_event("lifeline_panic", &error);
                    Err(TurnAborted::Failed(error))
                }
            };
            (session, outcome)
        })
    }

    /// `/compact` on a session the caller keeps borrowed — the plain loop's
    /// shape, beside its input (t-10956). The same compaction as
    /// [`Self::spawn_compact`]: [`PlainSession::compact`], stopped by this
    /// launch's abort.
    pub(crate) async fn compact(
        self,
        session: &mut PlainSession,
        focus: Option<String>,
    ) -> Result<CompactReport, String> {
        let guarded = Box::pin(catch_lifeline_panic(session.compact(
            focus.as_deref(),
            self.blocks,
            self.abort,
        )))
        .await;
        match guarded {
            Ok(outcome) => outcome,
            Err(error) => {
                session.record_process_event("lifeline_panic", &error);
                Err(error)
            }
        }
    }

    /// `/compact` on a task of its own, the session carried there and back —
    /// the TUI's shape, like [`Self::spawn`] for a turn: the screen paints
    /// and reads keys while the summary streams.
    pub(crate) fn spawn_compact(
        self,
        mut session: PlainSession,
        focus: Option<String>,
    ) -> JoinHandle<(PlainSession, Result<CompactReport, String>)> {
        tokio::spawn(async move {
            let outcome = self.compact(&mut session, focus).await;
            (session, outcome)
        })
    }
}

async fn catch_lifeline_panic<F, T>(future: F) -> Result<T, String>
where
    F: std::future::Future<Output = T>,
{
    std::panic::AssertUnwindSafe(future)
        .catch_unwind()
        .await
        .map_err(|payload| {
            let detail = super::process_lifecycle::panic_payload(payload.as_ref());
            format!("session lifeline panicked: {detail}")
        })
}

/// 사람의 답을 기다리는 블록인가.
const fn is_prompt(block: &RenderBlock) -> bool {
    matches!(
        block,
        RenderBlock::PermissionPrompt(_) | RenderBlock::UserQuestionPrompt(_)
    )
}

#[cfg(all(test, unix))]
impl TurnScaffold<'_> {
    pub(crate) fn abort_signal_for_test(&self) -> HookAbortSignal {
        self.abort.clone()
    }
}

#[cfg(all(test, unix))]
impl TurnLaunch {
    pub(crate) fn set_blocks_for_test(&mut self, blocks: mpsc::Sender<RenderBlock>) {
        self.blocks = blocks;
    }

    pub(crate) fn set_decided_signal_for_test(
        &mut self,
        decided: tokio::sync::oneshot::Sender<()>,
    ) {
        self.decided = Some(decided);
    }
}

#[cfg(test)]
mod tests {
    use super::TurnScaffold;
    use runtime::message_stream::BlockIdGen;
    use runtime::permission::ChannelPrompter;
    use runtime::{HookAbortSignal, SteeringQueue, ToolCancelSignal};
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use tokio::sync::mpsc;

    fn test_scaffold<'channel>(steer: Option<SteeringQueue>) -> TurnScaffold<'channel> {
        let (_prompter, rx) = ChannelPrompter::new(1);
        let (block_tx, _block_rx) = mpsc::channel(1);
        let pump = tokio::spawn(crate::session::permission_bridge::run_permission_pump(
            rx,
            block_tx,
            BlockIdGen::default(),
        ));
        TurnScaffold {
            ids: BlockIdGen::default(),
            abort: HookAbortSignal::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            ide: None,
            notices: steer.as_ref().map(|_| runtime::WindowNotices::default()),
            steer,
            tool_cancel: ToolCancelSignal::default(),
            send_words: crate::session::task_continuity::SendWords::default(),
            turn_id: None,
            pump,
            launch: None,
            handoff: super::RenderDrainHandoff::new(),
            held_notice: None,
            shells: 0,
            helpers: 0,
        }
    }

    #[tokio::test]
    async fn notices_coalesce_and_a_scaffold_without_a_runtime_holds_the_latest() {
        let mut scaffold = test_scaffold(Some(SteeringQueue::default()));
        scaffold.steer_notice("one".into());
        scaffold.steer_notice("two".into());
        assert_eq!(
            scaffold.notices.as_ref().unwrap().take_unread().as_deref(),
            Some("two")
        );
        scaffold.finish(&Ok(()));
        let mut scaffold = test_scaffold(None);
        scaffold.steer_notice("held".into());
        assert_eq!(scaffold.held_notice.as_deref(), Some("held"));
        scaffold.finish(&Ok(()));
    }

    fn fixture_events_config() -> crate::ide::events::EventsConfig {
        crate::ide::events::EventsConfig {
            bind: "127.0.0.1:0".into(),
            token: None,
            session_id: "fixture".into(),
            addr_file: None,
            discovery_file: None,
        }
    }

    #[tokio::test]
    async fn hook_review_cancel_restores_unread_notice_to_channel() {
        use crate::ide::events::{Command, EventsChannel};
        let channel = EventsChannel::bind(&fixture_events_config())
            .await
            .expect("fixture channel");
        let queue = SteeringQueue::default();
        let mut scaffold = test_scaffold(Some(queue));
        scaffold.ide = Some(&channel);
        scaffold.steer_notice("mail".into());
        scaffold.cancel_turn();
        scaffold.finish(&Ok(()));
        assert_eq!(
            channel.take_incoming(),
            vec![Command::Notice {
                text: "mail".into()
            }]
        );
    }

    /// A window notice the turn never got to read — the turn ended before its
    /// next request — is not lost when the turn completes (t-158340): it goes
    /// back to the channel and opens the next turn, as a cancelled turn's
    /// does.
    #[tokio::test]
    async fn a_completed_turn_restores_the_notice_it_never_read() {
        use crate::ide::events::{Command, EventsChannel};
        let channel = EventsChannel::bind(&fixture_events_config())
            .await
            .expect("fixture channel");
        let mut scaffold = test_scaffold(Some(SteeringQueue::default()));
        scaffold.ide = Some(&channel);
        scaffold.steer_notice("mail".into());
        scaffold.finish(&Ok(()));
        assert_eq!(
            channel.take_incoming(),
            vec![Command::Notice {
                text: "mail".into()
            }]
        );
    }

    /// The background work a turn leaves is held for its end frame
    /// (t-158340), and a scaffold told nothing leaves nothing.
    /// A turn that failed or was cut short leaves no shell for the window to
    /// wait on (t-158340): its end and its `Stop` say none, so the pane is not
    /// drawn back at work after the end was told.
    #[test]
    fn only_a_completed_turn_leaves_shells_to_wait_on() {
        assert_eq!(super::shells_to_wait_on(false, false, 2), 2);
        assert_eq!(super::shells_to_wait_on(true, false, 2), 0);
        assert_eq!(super::shells_to_wait_on(false, true, 2), 0);
    }

    #[tokio::test]
    async fn a_scaffold_carries_the_background_work_its_turn_leaves() {
        let mut scaffold = test_scaffold(None);
        assert_eq!((scaffold.shells, scaffold.helpers), (0, 0));
        scaffold.leaves_running(2, 1);
        assert_eq!((scaffold.shells, scaffold.helpers), (2, 1));
        scaffold.finish(&Ok(()));
    }

    #[tokio::test]
    async fn hook_review_same_text_from_user_survives_notice_replacement() {
        let queue = SteeringQueue::default();
        let mut scaffold = test_scaffold(Some(Arc::clone(&queue)));
        scaffold.steer_notice("mail".into());
        queue.lock().unwrap().clear();
        scaffold.steer("mail".into());
        scaffold.steer_notice("later".into());
        scaffold.finish(&Ok(()));
        assert_eq!(queue.lock().unwrap().as_slice(), ["mail".to_string()]);
    }

    use super::catch_lifeline_panic;

    #[tokio::test]
    async fn lifeline_success_returns_its_value() {
        let result = catch_lifeline_panic(async { 17_u8 }).await;

        assert_eq!(result, Ok(17));
    }

    #[tokio::test]
    async fn lifeline_panic_becomes_an_explicit_turn_error() {
        let result: Result<(), String> = catch_lifeline_panic(async {
            panic!("stream consumer stopped");
        })
        .await;

        assert_eq!(
            result.expect_err("panic must cross the lifeline boundary as an error"),
            "session lifeline panicked: stream consumer stopped"
        );
    }

    #[test]
    fn turn_finish_outcome_ignores_late_cancel_flags() {
        use super::{CompactReport, TurnAborted, TurnFinishOutcome, TurnOutcome, TurnSummary};

        let ok_turn = Ok::<_, TurnAborted>(crate::session::stream::tests::test_summary(5));
        assert_eq!(ok_turn.turn_outcome(), (TurnOutcome::Completed, None));
        assert_eq!(
            Err::<TurnSummary, _>(TurnAborted::UserCancelled).turn_outcome(),
            (TurnOutcome::Cancelled, None)
        );
        assert_eq!(
            Err::<TurnSummary, _>(TurnAborted::Failed("provider 500".into())).turn_outcome(),
            (TurnOutcome::Failed, Some("provider 500"))
        );

        assert_eq!(
            Ok::<_, String>(CompactReport::Cancelled).turn_outcome(),
            (TurnOutcome::Cancelled, None)
        );
        assert_eq!(
            Ok::<_, String>(CompactReport::NothingToCompact { kept: 2 }).turn_outcome(),
            (TurnOutcome::Completed, None)
        );
        assert_eq!(
            Err::<CompactReport, _>("compact boom".into()).turn_outcome(),
            (TurnOutcome::Failed, Some("compact boom"))
        );
    }

    async fn open_subscribed_channel() -> (
        crate::ide::events::EventsChannel,
        tokio::io::Lines<tokio::io::BufReader<tokio::net::tcp::OwnedReadHalf>>,
        tokio::net::tcp::OwnedWriteHalf,
    ) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let config = fixture_events_config();
        let mut channel = crate::ide::events::EventsChannel::bind(&config)
            .await
            .expect("bind channel");
        channel.serve(&config).expect("serve channel");
        let stream = tokio::net::TcpStream::connect(channel.local_addr())
            .await
            .expect("connect");
        let (read, mut write) = stream.into_split();
        write
            .write_all(
                br#"{"jsonrpc":"2.0","id":1,"method":"session.subscribe","params":{"id":"fixture"}}
"#,
            )
            .await
            .expect("subscribe");
        let mut lines = BufReader::new(read).lines();
        let _ = lines.next_line().await.expect("response").expect("line");
        (channel, lines, write)
    }

    async fn next_turn_end_frame(
        lines: &mut tokio::io::Lines<tokio::io::BufReader<tokio::net::tcp::OwnedReadHalf>>,
        texts: &mut Vec<String>,
    ) -> serde_json::Value {
        loop {
            let line = tokio::time::timeout(std::time::Duration::from_secs(2), lines.next_line())
                .await
                .expect("frame timeout")
                .expect("read frame")
                .expect("frame line");
            let frame: serde_json::Value = serde_json::from_str(&line).expect("frame json");
            if frame["type"] == "text_delta" {
                if let Some(text) = frame["text"].as_str() {
                    texts.push(text.to_string());
                }
            } else if frame["type"] == "turn" && frame["phase"] == "end" {
                return frame;
            }
        }
    }

    #[tokio::test]
    async fn d6_completion_a_consumed_stop_prevents_replaying_a_teammate_steer() {
        use crate::ide::channel::wire::method;
        use crate::ide::events::Command;
        use serde_json::json;

        let (channel, mut lines, _write) = open_subscribed_channel().await;
        channel.set_idle_steer(true);
        let mut client = zerocode_harness::Client::connect(&channel.local_addr().to_string(), None)
            .await
            .expect("connect to the teammate");
        let mut scaffold = test_scaffold(Some(SteeringQueue::default()));
        scaffold.ide = Some(&channel);
        scaffold.turn_id = Some(channel.begin_turn());
        client.call(method::STEER, json!({"text": "edit"})).await.unwrap();
        client.call(method::CANCEL_TURN, json!({})).await.unwrap();
        assert!(matches!(channel.next_stop_command().await, Command::CancelTurn { .. }));
        scaffold.cancel_turn();
        scaffold.finish(&Ok(()));

        let end = next_turn_end_frame(&mut lines, &mut Vec::new()).await;
        assert_eq!(end["outcome"], "completed");
        assert!(channel.take_incoming().is_empty());
    }

    #[tokio::test]
    async fn ide_finish_and_drain_emit_expected_outcomes_and_remaining_blocks() {
        use super::TurnSummary;
        use runtime::message_stream::RenderBlock;
        let (channel, mut lines, _write) = open_subscribed_channel().await;

        let (tx, mut rx) = mpsc::channel(8);
        let mut scaffold = test_scaffold(Some(SteeringQueue::default()));
        scaffold.ide = Some(&channel);
        scaffold.turn_id = Some(channel.begin_turn());
        let id = scaffold.ids.next();
        for (text, done) in [("tail-1", false), ("tail-2", true)] {
            tx.send(RenderBlock::TextDelta { id, text: text.into(), done })
                .await
                .expect("send tail");
        }
        drop(tx);
        let mut handled = Vec::new();
        scaffold.drain(&mut rx, |block| {
            if let RenderBlock::TextDelta { text, .. } = block {
                handled.push(text);
            }
        });
        assert_eq!(handled, vec!["tail-1".to_string(), "tail-2".to_string()]);
        scaffold.cancel_turn();
        scaffold.finish(&Ok(crate::session::stream::tests::test_summary(5)));

        let mut saw_texts = Vec::new();
        let end = next_turn_end_frame(&mut lines, &mut saw_texts).await;
        assert_eq!(saw_texts, vec!["tail-1".to_string(), "tail-2".to_string()]);
        assert_eq!(end["outcome"], "completed");
        assert!(end["error"].is_null());

        let mut cancelled = test_scaffold(Some(SteeringQueue::default()));
        cancelled.ide = Some(&channel);
        cancelled.turn_id = Some(channel.begin_turn());
        cancelled.cancel_turn();
        cancelled.finish(&Err::<TurnSummary, _>(super::TurnAborted::UserCancelled));
        let end = next_turn_end_frame(&mut lines, &mut saw_texts).await;
        assert_eq!(end["outcome"], "cancelled");
        assert!(end["error"].is_null());
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), lines.next_line())
                .await
                .is_err(),
            "turn end must be emitted only once"
        );

        let mut failed = test_scaffold(Some(SteeringQueue::default()));
        failed.ide = Some(&channel);
        failed.turn_id = Some(channel.begin_turn());
        failed.cancel_turn();
        failed.finish(&Err::<TurnSummary, _>(super::TurnAborted::Failed(
            "runtime: provider 500".into(),
        )));
        let end = next_turn_end_frame(&mut lines, &mut saw_texts).await;
        assert_eq!(end["outcome"], "failed");
        assert_eq!(end["error"], "runtime: provider 500");
    }

    async fn next_turn_end_with_deltas(
        lines: &mut tokio::io::Lines<tokio::io::BufReader<tokio::net::tcp::OwnedReadHalf>>,
        deltas: &mut Vec<(String, bool)>,
    ) -> serde_json::Value {
        loop {
            let line = tokio::time::timeout(std::time::Duration::from_secs(2), lines.next_line())
                .await
                .expect("frame timeout")
                .expect("read frame")
                .expect("frame line");
            let frame: serde_json::Value = serde_json::from_str(&line).expect("frame json");
            if frame["type"] == "text_delta" {
                let text = frame["text"].as_str().unwrap_or_default().to_string();
                let done = frame["done"].as_bool().unwrap_or(false);
                deltas.push((text, done));
            } else if frame["type"] == "turn" && frame["phase"] == "end" {
                return frame;
            }
        }
    }

    #[tokio::test]
    async fn ide_drain_delivers_handed_off_tail_and_empty_done_in_order_once_and_updates_last_answer(
    ) {
        use crate::ide::render::{RenderOptions, Renderer};
        use runtime::message_stream::RenderBlock;

        let (channel, mut lines, _write) = open_subscribed_channel().await;
        let (tx, mut rx) = mpsc::channel(1);
        let (render_tx, mut render_rx) = mpsc::channel(4);
        let mut scaffold = test_scaffold(Some(SteeringQueue::default()));
        scaffold.ide = Some(&channel);
        scaffold.turn_id = Some(channel.begin_turn());
        let id = scaffold.ids.next();
        tx.send(RenderBlock::TextDelta {
            id,
            text: "first ".into(),
            done: false,
        })
        .await
        .expect("fill 1-slot channel");
        render_tx
            .send(RenderBlock::TextDelta {
                id,
                text: String::new(),
                done: true,
            })
            .await
            .expect("queue separate empty done");
        drop(render_tx);
        scaffold.handoff.handoff(
            RenderBlock::TextDelta {
                id,
                text: "remaining".into(),
                done: false,
            },
            &mut render_rx,
        );
        drop(tx);

        let mut output_buf = Vec::new();
        let mut handled = Vec::new();
        let answer = {
            let mut renderer = Renderer::new(&mut output_buf, RenderOptions::default());
            let _ = renderer.push(RenderBlock::TextDelta {
                id: scaffold.ids.next(),
                text: "prior answer".into(),
                done: true,
            });
            renderer.finish_turn();
            scaffold.drain(&mut rx, |block| {
                if let RenderBlock::TextDelta { text, done, .. } = &block {
                    handled.push((text.clone(), *done));
                }
                let _ = renderer.push(block);
            });
            scaffold.drain(&mut rx, |block| {
                if let RenderBlock::TextDelta { text, done, .. } = &block {
                    handled.push((text.clone(), *done));
                }
            });
            renderer.finish_turn();
            renderer.last_assistant_message().to_string()
        };
        let expected = vec![
            ("first ".to_string(), false),
            ("remaining".to_string(), false),
            (String::new(), true),
        ];
        assert_eq!(handled, expected);
        assert_eq!(answer, "first remaining");

        scaffold.cancel_turn();
        scaffold.finish(&Ok(crate::session::stream::tests::test_summary(8)));
        let mut published = Vec::new();
        let end = next_turn_end_with_deltas(&mut lines, &mut published).await;
        assert_eq!(published, expected);
        assert_eq!(end["outcome"], "completed");
        assert!(end["error"].is_null());
    }

    #[tokio::test]
    async fn ide_finish_emits_unanswered_only_for_completed_exhausted_turns() {
        use super::TurnSummary;
        let (channel, mut lines, _write) = open_subscribed_channel().await;

        let mut normal = test_scaffold(Some(SteeringQueue::default()));
        normal.ide = Some(&channel);
        normal.turn_id = Some(channel.begin_turn());
        normal.finish(&Ok(crate::session::stream::tests::test_summary(3)));
        let end = next_turn_end_frame(&mut lines, &mut Vec::new()).await;
        assert_eq!(end["outcome"], "completed");
        assert!(end["error"].is_null());
        assert!(end.get("unanswered").is_none(), "{end}");

        let mut exhausted_summary = crate::session::stream::tests::test_summary(0);
        exhausted_summary.unanswered_attempts = Some(6);
        let mut exhausted = test_scaffold(Some(SteeringQueue::default()));
        exhausted.ide = Some(&channel);
        exhausted.turn_id = Some(channel.begin_turn());
        exhausted.leaves_running(1, 0);
        exhausted.finish(&Ok(exhausted_summary));
        let end = next_turn_end_frame(&mut lines, &mut Vec::new()).await;
        assert_eq!(end["outcome"], "completed");
        assert!(end["error"].is_null());
        assert_eq!(end["background"], 1);
        assert_eq!(end["unanswered"], 6);

        let mut cancelled = test_scaffold(Some(SteeringQueue::default()));
        cancelled.ide = Some(&channel);
        cancelled.turn_id = Some(channel.begin_turn());
        cancelled.cancel_turn();
        cancelled.finish(&Err::<TurnSummary, _>(super::TurnAborted::UserCancelled));
        let end = next_turn_end_frame(&mut lines, &mut Vec::new()).await;
        assert_eq!(end["outcome"], "cancelled");
        assert!(end["error"].is_null());
        assert!(end.get("unanswered").is_none(), "{end}");

        let mut failed = test_scaffold(Some(SteeringQueue::default()));
        failed.ide = Some(&channel);
        failed.turn_id = Some(channel.begin_turn());
        failed.finish(&Err::<TurnSummary, _>(super::TurnAborted::Failed(
            "runtime: provider 500".into(),
        )));
        let end = next_turn_end_frame(&mut lines, &mut Vec::new()).await;
        assert_eq!(end["outcome"], "failed");
        assert_eq!(end["error"], "runtime: provider 500");
        assert!(end.get("unanswered").is_none(), "{end}");
    }
}
