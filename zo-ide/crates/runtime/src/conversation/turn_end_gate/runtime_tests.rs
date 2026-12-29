//! The turn-end gate through a whole turn (t-58176): a scripted model that
//! answers the same way every time, and what the person sees — how many
//! times the gate re-prompts and how many replies the turn prints.
//!
//! The live case: a long evaluation ending on 「정해 주시면 그 범위로
//! 작업하겠습니다」 was read as a promise, the reminder asked for "a complete
//! final answer", and the model wrote the whole evaluation again.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use super::super::{
    ApiClient, ApiRequest, AssistantEvent, AsyncApiClient, ConversationRuntime, RuntimeError,
    StaticToolExecutor, ToolError, REPEATED_TOOL_FAILURE_HINT,
};
use super::{turn_end_gate_reminder, TurnEndingIssue};
use crate::message_stream::types::{BlockId, RenderBlock};
use crate::permission::{
    PermissionDecision as AsyncPermissionDecision, PermissionError,
    PermissionPrompter as AsyncPermissionPrompter, PermissionRequest as AsyncPermissionRequest,
};
use crate::permissions::{PermissionMode, PermissionPolicy};
use crate::session::{ContentBlock, MessageRole, Session};

/// The reply in the person's picture: several paragraphs of evaluation, then
/// the choice handed back to them.
const EVALUATION_HANDED_BACK: &str = "설계 문서를 평가했습니다.\n\n\
     ## 강점\n- 단계가 분명하고 단계마다 인수 기준이 있습니다.\n- 위험 항목이 따로 정리되어 있습니다.\n\n\
     ## 약점\n1. 2단계의 롤백 절차가 빠져 있습니다.\n2. 성능 목표에 숫자가 없습니다.\n3. 시험 계획이 단위 시험에 머뭅니다.\n\n\
     어느 항목부터 진행할지 정해 주시면 그 범위로 작업하겠습니다.";

/// An evaluation that ends on a promise but already reports substantive work.
const EVALUATION_THEN_PROMISE: &str = "설계 문서를 평가했습니다.\n\n\
     ## 약점\n1. 2단계의 롤백 절차가 빠져 있습니다.\n2. 성능 목표에 숫자가 없습니다.\n\n\
     다음으로 시험을 실행하겠습니다.";

const QUESTION_ENDING: &str = "The migration is ready.\n\nShould I also update the staging config?";
const IMMEDIATE_PROMISE: &str = "Geist v6 시안을 바로 작성하고 실브라우저 검증 후 발행하겠습니다.";

type ToolBatch = &'static [(&'static str, &'static str)];

/// Issues the scripted tool batches, then answers with `replies` in order.
/// If asked again after the last reply, it repeats that reply.
struct Replies {
    tool_batches: &'static [ToolBatch],
    texts: Vec<&'static str>,
    calls: AtomicUsize,
}

impl Replies {
    fn new(replies: &[&'static str], tool_batches: &'static [ToolBatch]) -> Self {
        Self {
            tool_batches,
            texts: replies.to_vec(),
            calls: AtomicUsize::new(0),
        }
    }

    fn next_events(&self) -> Vec<AssistantEvent> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(batch) = self.tool_batches.get(call) {
            return batch.iter().enumerate().map(|(index, &(name, input))| AssistantEvent::ToolUse {
                id: format!("call-{call}-{index}"),
                name: name.to_owned(),
                input: input.to_owned(),
            }).chain(std::iter::once(AssistantEvent::MessageStop)).collect();
        }
        let reply = call - self.tool_batches.len();
        let text = self.texts[reply.min(self.texts.len() - 1)];
        vec![
            AssistantEvent::TextDelta(text.to_string()),
            AssistantEvent::MessageStop,
        ]
    }
}

impl ApiClient for Replies {
    fn stream(&mut self, _request: ApiRequest) -> Result<Vec<AssistantEvent>, RuntimeError> {
        Ok(self.next_events())
    }
}

impl AsyncApiClient for Replies {
    fn stream_async<'a>(
        &'a self,
        _request: ApiRequest,
        _render_tx: tokio::sync::mpsc::Sender<RenderBlock>,
        _text_block_id: BlockId,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<AssistantEvent>, RuntimeError>> + Send + 'a>> {
        Box::pin(async move { Ok(self.next_events()) })
    }
}

struct Allow;
impl AsyncPermissionPrompter for Allow {
    fn decide<'a>(
        &'a self,
        _request: AsyncPermissionRequest,
    ) -> Pin<Box<dyn Future<Output = Result<AsyncPermissionDecision, PermissionError>> + Send + 'a>>
    {
        Box::pin(async { Ok(AsyncPermissionDecision::Allow) })
    }
}

/// What a turn left in the session: the gate's re-prompts, by issue, and the
/// number of replies the model printed.
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    reprompts: Vec<TurnEndingIssue>,
    replies: usize,
}

fn seen(session: &Session) -> Seen {
    let issues = [
        TurnEndingIssue::Question,
        TurnEndingIssue::TextualToolCall,
        TurnEndingIssue::UnfulfilledPromise,
    ];
    let reprompts = session
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::User)
        .flat_map(|message| message.blocks.iter())
        .filter_map(|block| match block {
            ContentBlock::Text { text } if text.starts_with("[zo:turn-end-gate]") => issues
                .into_iter()
                .find(|issue| text == turn_end_gate_reminder(*issue)),
            _ => None,
        })
        .collect();
    let replies = session
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::Assistant)
        .count();
    Seen { reprompts, replies }
}

fn fixture_tools() -> StaticToolExecutor {
    StaticToolExecutor::new()
        .register("read_file", |input| {
            if input.contains("ok.txt") {
                Ok("fixture contents".into())
            } else {
                Err(ToolError::new("fixture read failed"))
            }
        })
        .register("glob", |_| Err(ToolError::new("fixture glob failed")))
}

fn autonomous_session(replies: &[&'static str], batches: &'static [ToolBatch]) -> Session {
    let mut runtime = ConversationRuntime::new(
        Session::new(),
        Replies::new(replies, batches),
        fixture_tools(),
        PermissionPolicy::new(PermissionMode::DangerFullAccess),
        vec!["system".to_string()],
    );
    runtime.set_autonomous_surface(true);
    runtime.run_turn("평가해 줘").expect("turn runs");
    runtime.session().clone()
}

fn streaming_session(replies: &[&'static str], batches: &'static [ToolBatch]) -> Session {
    streaming_session_with_promise_check(replies, batches, true)
}

fn streaming_session_with_promise_check(
    replies: &[&'static str],
    batches: &'static [ToolBatch],
    allow_promise_check: bool,
) -> Session {
    let mut runtime = ConversationRuntime::new(
        Session::new(),
        Replies::new(replies, batches),
        fixture_tools(),
        PermissionPolicy::new(PermissionMode::DangerFullAccess),
        vec!["system".to_string()],
    )
    .with_async_api_client(Arc::new(Replies::new(replies, batches)));
    runtime.set_streaming_promise_check_enabled(allow_promise_check);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async {
        let (render_tx, mut render_rx) = tokio::sync::mpsc::channel(256);
        let drain = tokio::spawn(async move { while render_rx.recv().await.is_some() {} });
        let prompter: Arc<dyn AsyncPermissionPrompter> = Arc::new(Allow);
        runtime
            .run_turn_streaming_to_end("평가해 줘", Vec::new(), render_tx, prompter)
            .await
            .expect("streaming turn finishes");
        drain.abort();
    });
    runtime.session().clone()
}

/// `run_turn` on an autonomous surface takes the whole gate.
fn autonomous_turn(replies: &[&'static str]) -> Seen {
    seen(&autonomous_session(replies, &[]))
}

/// A helper's turn, whose caller reads its last words whatever they are.
fn helper_turn(replies: &[&'static str]) -> Seen {
    let mut runtime = ConversationRuntime::new(
        Session::new(),
        Replies::new(replies, &[]),
        fixture_tools(),
        PermissionPolicy::new(PermissionMode::DangerFullAccess),
        vec!["system".to_string()],
    );
    runtime.run_turn("평가해 줘").expect("turn runs");
    seen(runtime.session())
}

/// The streaming loop of an attended session — the surface in the picture.
fn streaming_turn(replies: &[&'static str]) -> Seen {
    seen(&streaming_session(replies, &[]))
}

/// The picture's turn: an ending that hands the choice back draws no
/// re-prompt, so the evaluation is printed once.
#[test]
fn the_evaluation_handed_back_is_printed_once() {
    let expected = Seen {
        reprompts: Vec::new(),
        replies: 1,
    };
    assert_eq!(streaming_turn(&[EVALUATION_HANDED_BACK]), expected);
    assert_eq!(autonomous_turn(&[EVALUATION_HANDED_BACK]), expected);
}

/// A report with a promise of future work is returned once on either surface.
#[test]
fn a_promise_ending_does_not_repeat_the_answer() {
    let expected = Seen { reprompts: Vec::new(), replies: 1 };
    assert_eq!(streaming_turn(&[EVALUATION_THEN_PROMISE]), expected);
    assert_eq!(autonomous_turn(&[EVALUATION_THEN_PROMISE]), expected);
}

/// An unattended main session can return a question without another request.
#[test]
fn a_default_autonomous_turn_can_end_on_a_question() {
    assert_eq!(autonomous_turn(&[QUESTION_ENDING]), Seen { reprompts: Vec::new(), replies: 1 });
}

/// Where a person has questions checked, an answer that ends on one is asked to go on.
/// A helper's question is its caller's to answer.
#[test]
fn a_helpers_turn_can_end_on_a_question() {
    const LEVEL: &str = "ZO_TURN_END_GATE";
    // Every turn reads the level of its process where it ends, the turns of the tests
    // beside this one too: the turns below run in a process of their own.
    if std::env::var(LEVEL).as_deref() != Ok("2") {
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        let output = {
            let _guard = crate::test_env_lock();
            std::process::Command::new(std::env::current_exe().expect("this test binary"))
                .arg(format!("{module}::a_helpers_turn_can_end_on_a_question"))
                .args(["--exact", "--nocapture", "--test-threads=1"])
                .env(LEVEL, "2")
                .output()
                .expect("run the test alone")
        };
        let (stdout, stderr) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success() && stdout.contains(" 1 passed;"), "run alone:\n{stdout}\n{stderr}");
        return;
    }
    let ending = [QUESTION_ENDING];
    assert_eq!(helper_turn(&ending), Seen { reprompts: Vec::new(), replies: 1 });
    for asked in [autonomous_turn(&ending), streaming_turn(&ending)] {
        assert_eq!(asked, Seen { reprompts: vec![TurnEndingIssue::Question; 2], replies: 3 });
    }
}

/// Textual tool calls still share the correction limit on both paths.
#[test]
fn a_repeated_textual_tool_call_stops_at_the_gate_limit() {
    let expected = Seen {
        reprompts: vec![TurnEndingIssue::TextualToolCall, TurnEndingIssue::TextualToolCall],
        replies: 3,
    };
    let ending = ["call:default_api:read_file{path:fixture.txt}"];
    assert_eq!(streaming_turn(&ending), expected);
    assert_eq!(autonomous_turn(&ending), expected);
}

#[test]
fn an_unfulfilled_promise_is_retried_once_in_both_loops() {
    let expected = Seen { reprompts: vec![TurnEndingIssue::UnfulfilledPromise], replies: 2 };
    assert_eq!(streaming_turn(&[IMMEDIATE_PROMISE]), expected);
    assert_eq!(autonomous_turn(&[IMMEDIATE_PROMISE]), expected);
}

/// A helper that only promised is not asked to act: its promise is its report.
#[test]
fn a_helpers_promise_is_its_report() {
    assert_eq!(helper_turn(&[IMMEDIATE_PROMISE]), Seen { reprompts: Vec::new(), replies: 1 });
}

#[test]
fn streaming_without_the_promise_check_returns_the_first_reply() {
    let session = streaming_session_with_promise_check(&[IMMEDIATE_PROMISE], &[], false);
    assert_eq!(seen(&session), Seen { reprompts: Vec::new(), replies: 1 });
}

#[test]
fn the_same_promise_does_not_reprompt_after_a_tool_call() {
    const BATCHES: &[ToolBatch] = &[&[("read_file", r#"{"path":"ok.txt"}"#)]];
    let expected = Seen { reprompts: Vec::new(), replies: 2 };
    assert_eq!(seen(&streaming_session(&[IMMEDIATE_PROMISE], BATCHES)), expected);
    assert_eq!(seen(&autonomous_session(&[IMMEDIATE_PROMISE], BATCHES)), expected);
}

#[test]
fn failed_batches_get_one_hint_after_three_without_stopping_the_turn() {
    const BATCHES: &[ToolBatch] = &[
        &[("read_file", r#"{"path":"missing-a.txt"}"#)],
        &[("glob", r#"{"pattern":"*.txt"}"#)], // A different tool resets the streak.
        &[("read_file", r#"{"path":"missing-b.txt"}"#)],
        &[("read_file", r#"{"path":"ok.txt"}"#)], // A success resets the streak.
        &[("read_file", r#"{"path":"missing-c.txt"}"#), ("read_file", r#"{"path":"missing-d.txt"}"#)],
        &[("read_file", r#"{"path":"missing-e.txt"}"#)],
        &[("read_file", r#"{"path":"missing-f.txt"}"#)], // Third failed batch.
        &[("read_file", r#"{"path":"missing-g.txt"}"#)],
    ];
    let replies = ["The fixture was not available."];
    for session in [streaming_session(&replies, BATCHES), autonomous_session(&replies, BATCHES)] {
        let hints: Vec<_> = session.messages.iter().flat_map(|message| &message.blocks)
            .filter_map(|block| match block {
                ContentBlock::ToolResult { tool_use_id, output, is_error, .. }
                    if output.contains(REPEATED_TOOL_FAILURE_HINT) => Some((tool_use_id.as_str(), output.as_str(), *is_error)),
                _ => None,
            }).collect();
        assert_eq!(hints, [(
            "call-6-0",
            concat!("fixture read failed\n", "<system-reminder>This tool has failed 3 consecutive times. Check its exact schema/arguments or switch approach before retrying.</system-reminder>"),
            true,
        )]);
        assert_eq!(seen(&session).replies, BATCHES.len() + 1);
    }
}
