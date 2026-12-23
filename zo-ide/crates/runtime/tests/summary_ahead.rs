//! A turn goes on while the summary of its next compaction is written.
//!
//! The clock is tokio's, paused: every request takes the time its script says,
//! and a test reads how long the turn took. A turn that waited for its summary
//! took longer than its own requests.

#[path = "support/trace_root.rs"]
mod trace_root;

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use runtime::message_stream::types::BlockId;
use runtime::message_stream::RenderBlock;
use runtime::permission::{
    PermissionDecision, PermissionError, PermissionPrompter, PermissionRequest,
};
use runtime::session::Session;
use runtime::{
    ApiClient, ApiRequest, AssistantEvent, AsyncApiClient, ContentBlock, ConversationMessage,
    ConversationRuntime, PermissionMode, PermissionPolicy, RuntimeError, StaticToolExecutor,
    TokenUsage,
};
use tokio::sync::mpsc;
use tokio::time::Instant;

/// How long each request of a turn takes.
const TURN_REQUEST: Duration = Duration::from_secs(60);

/// The auto line of these conversations. Their window is 200k, whose
/// compactions keep a 24k tail: a summary starts to be written at 76k, and a
/// request past 190k no longer fits.
const AUTO_LINE: u32 = 100_000;

/// A turn request's answer, by the context it reports.
#[derive(Clone, Copy)]
enum Answer {
    /// Calls the helper, so the turn goes on.
    Calls(u32),
    /// Ends the turn.
    Ends(u32),
}
use Answer::{Calls, Ends};

/// What a request was for, and whether a summary ran in front of the turn or beside it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked {
    Turn,
    Summary,
    SummaryBeside,
}

/// A request as the model received it.
#[derive(Clone)]
struct Sent {
    kind: Asked,
    /// Its place among all requests, which a summary's text names.
    number: usize,
    /// When it came, in seconds.
    at: u64,
    messages: Arc<Vec<ConversationMessage>>,
}

struct Model {
    answers: Mutex<VecDeque<Answer>>,
    summary_takes: Duration,
    beside_fails: bool,
    sent: Mutex<Vec<Sent>>,
    began: Instant,
}

impl Model {
    fn new(answers: &[Answer], summary_takes: u64) -> Self {
        Self {
            answers: Mutex::new(answers.iter().copied().collect()),
            summary_takes: Duration::from_secs(summary_takes),
            beside_fails: false,
            sent: Mutex::new(Vec::new()),
            began: Instant::now(),
        }
    }

    fn sent(&self, kind: Asked) -> Vec<Sent> {
        let sent = self.sent.lock().expect("the log");
        sent.iter().filter(|sent| sent.kind == kind).cloned().collect()
    }

    async fn answer(&self, beside: bool, request: ApiRequest) -> Result<Vec<AssistantEvent>, RuntimeError> {
        let kind = match (request.compaction_summary, beside) {
            (false, _) => Asked::Turn,
            (true, false) => Asked::Summary,
            (true, true) => Asked::SummaryBeside,
        };
        let number = {
            let mut sent = self.sent.lock().expect("the log");
            let number = sent.len() + 1;
            let at = self.began.elapsed().as_secs();
            sent.push(Sent { kind, number, at, messages: request.messages });
            number
        };
        if kind != Asked::Turn {
            tokio::time::sleep(self.summary_takes).await;
            if beside && self.beside_fails {
                return Err(RuntimeError::new("the provider is overloaded"));
            }
            return Ok(vec![
                AssistantEvent::TextDelta(format!(
                    "<summary>\n- Current state: the summary asked for as request {number}.\n</summary>"
                )),
                AssistantEvent::MessageStop,
            ]);
        }
        tokio::time::sleep(TURN_REQUEST).await;
        let answer = self.answers.lock().expect("the script").pop_front();
        let (context, said) = match answer.expect("the script answers every turn request") {
            Calls(context) => (
                context,
                AssistantEvent::ToolUse {
                    id: format!("toolu_{number}"),
                    name: "Agent".to_string(),
                    input: format!(r#"{{"prompt":"step {number}"}}"#),
                },
            ),
            Ends(context) => (context, AssistantEvent::TextDelta(format!("answer {number}"))),
        };
        Ok(vec![
            said,
            AssistantEvent::Usage(TokenUsage {
                input_tokens: 1_000,
                output_tokens: 20,
                cache_creation_input_tokens: 0,
                cache_read_input_tokens: context - 1_000,
                output_tokens_details: None,
            }),
            AssistantEvent::MessageStop,
        ])
    }
}

struct Client {
    model: Arc<Model>,
    beside: bool,
}

impl AsyncApiClient for Client {
    fn stream_async<'a>(
        &'a self,
        request: ApiRequest,
        _render_tx: mpsc::Sender<RenderBlock>,
        _text_block_id: BlockId,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<AssistantEvent>, RuntimeError>> + Send + 'a>> {
        Box::pin(self.model.answer(self.beside, request))
    }

    fn beside_turn(&self) -> Option<Arc<dyn AsyncApiClient>> {
        Some(Arc::new(Self { model: Arc::clone(&self.model), beside: true }))
    }
}

/// These turns stream: a request on the synchronous road is a defect.
struct NoSyncRequest;
impl ApiClient for NoSyncRequest {
    fn stream(&mut self, _request: ApiRequest) -> Result<Vec<AssistantEvent>, RuntimeError> {
        Err(RuntimeError::new("a streaming turn asked on the synchronous road"))
    }
}

struct AllowPrompter;
impl PermissionPrompter for AllowPrompter {
    fn decide<'a>(
        &'a self,
        _request: PermissionRequest,
    ) -> Pin<Box<dyn Future<Output = Result<PermissionDecision, PermissionError>> + Send + 'a>> {
        Box::pin(async { Ok(PermissionDecision::Allow) })
    }
}

type Runtime = ConversationRuntime<NoSyncRequest, StaticToolExecutor>;

fn runtime_over(model: &Arc<Model>, session: Session) -> Runtime {
    let mut runtime = ConversationRuntime::new(
        session,
        NoSyncRequest,
        StaticToolExecutor::new().register("Agent", |input| Ok(format!("report on {input}"))),
        PermissionPolicy::new(PermissionMode::DangerFullAccess),
        vec!["system".to_string()],
    )
    .with_auto_compaction_input_tokens_threshold(AUTO_LINE);
    runtime.set_async_api_client(Arc::new(Client { model: Arc::clone(model), beside: false }));
    runtime
}

/// Run one turn. Whether it compacted, and how many seconds it took.
async fn run_turn(runtime: &mut Runtime, prompt: &str) -> (bool, u64) {
    let (tx, mut rx) = mpsc::channel::<RenderBlock>(256);
    let drained = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let began = Instant::now();
    let summary = runtime
        .run_turn_streaming(prompt, tx, Arc::new(AllowPrompter) as Arc<dyn PermissionPrompter>)
        .await
        .expect("the turn ends without an error");
    let took = began.elapsed().as_secs();
    drained.await.expect("the channel drains");
    (summary.auto_compaction.is_some(), took)
}

/// Whether the conversation `request` carries opens with what `summary` answered.
fn opens_with(request: &Sent, summary: &Sent) -> bool {
    let named = format!("asked for as request {}.", summary.number);
    request.messages[0]
        .blocks
        .iter()
        .any(|block| matches!(block, ContentBlock::Text { text } if text.contains(&named)))
}

/// The conversation nears the line, and its summary starts beside the turn's
/// next request. At the line the summary is ready, and the turn took its own
/// five requests and not a second more.
#[tokio::test(start_paused = true)]
async fn a_turn_takes_only_its_own_requests_when_its_summary_is_written_beside_it() {
    trace_root::isolate();
    let script = [Calls(50_000), Calls(80_000), Calls(90_000), Calls(105_000), Ends(20_000)];
    let model = Arc::new(Model::new(&script, 100));
    let mut runtime = runtime_over(&model, Session::new());

    let (compacted, took) = run_turn(&mut runtime, "survey").await;

    assert!(compacted, "the turn passed the line and compacted");
    assert_eq!(took, 5 * 60, "the turn waited for something besides its own requests");
    let turns = model.sent(Asked::Turn);
    let summaries = model.sent(Asked::SummaryBeside);
    assert_eq!(summaries.len(), 1, "one summary for one compaction");
    assert!(model.sent(Asked::Summary).is_empty(), "nothing is asked again at the line");
    assert_eq!(summaries[0].at, 120, "it starts where the context reached 76k");

    // The summary reads what the request before it sent, message for message:
    // the prefix the provider holds in its cache.
    let read = &summaries[0].messages;
    let sent = &turns[1].messages;
    assert_eq!(read[..read.len() - 1], sent[..]);

    // After the compaction the conversation opens with that summary and keeps
    // every message the summary did not read, word for word.
    assert!(opens_with(&turns[4], &summaries[0]), "{:?}", turns[4].messages[0]);
    let kept = &turns[3].messages[sent.len()..];
    assert_eq!(turns[4].messages[1..=kept.len()], *kept);
}

/// The line is passed while the summary is still being written: the turn goes
/// on, and the compaction comes at the first stop after the summary is done.
#[tokio::test(start_paused = true)]
async fn a_turn_past_the_line_goes_on_until_its_summary_is_done() {
    trace_root::isolate();
    let script = [Calls(50_000), Calls(80_000), Calls(105_000), Calls(110_000), Ends(112_000)];
    let model = Arc::new(Model::new(&script, 150));
    let mut runtime = runtime_over(&model, Session::new());

    let (compacted, took) = run_turn(&mut runtime, "survey").await;

    assert!(compacted, "the summary was done before the turn ended");
    assert_eq!(took, 5 * 60, "the turn stopped for a summary that was being written");
    assert_eq!(model.sent(Asked::SummaryBeside).len(), 1);
    assert!(model.sent(Asked::Summary).is_empty());
}

/// Nothing more fits in the window: the turn waits for what is left of the
/// summary, and no second one is asked for.
#[tokio::test(start_paused = true)]
async fn a_turn_whose_next_request_does_not_fit_waits_for_the_rest_of_its_summary() {
    trace_root::isolate();
    let script = [Calls(50_000), Calls(80_000), Calls(195_000), Ends(20_000)];
    let model = Arc::new(Model::new(&script, 150));
    let mut runtime = runtime_over(&model, Session::new());

    let (compacted, took) = run_turn(&mut runtime, "survey").await;

    assert!(compacted);
    // Sent at 120 s and done at 270 s; the context was full at 180 s.
    assert_eq!(took, 4 * 60 + 90, "the wait is what was left of the summary");
    assert_eq!(model.sent(Asked::SummaryBeside).len(), 1);
    assert!(model.sent(Asked::Summary).is_empty(), "the running summary is waited for, not doubled");
}

/// A summary that failed beside the turn costs the turn nothing it did not
/// cost before: the compaction asks for one itself.
#[tokio::test(start_paused = true)]
async fn a_summary_that_failed_beside_the_turn_is_asked_for_again_at_the_line() {
    trace_root::isolate();
    let script = [Calls(50_000), Calls(80_000), Calls(90_000), Calls(105_000), Ends(20_000)];
    let model = Arc::new(Model { beside_fails: true, ..Model::new(&script, 100) });
    let mut runtime = runtime_over(&model, Session::new());

    let (compacted, took) = run_turn(&mut runtime, "survey").await;

    assert!(compacted);
    assert_eq!(took, 5 * 60 + 100, "the turn waits for the second summary");
    assert_eq!(model.sent(Asked::SummaryBeside).len(), 1, "one try beside the turn");
    let summaries = model.sent(Asked::Summary);
    assert_eq!(summaries.len(), 1);
    assert!(opens_with(&model.sent(Asked::Turn)[4], &summaries[0]));
}

/// A turn that ends past the line ends at once. The summary is written while
/// the person reads, and the next turn compacts without a wait. (A compaction
/// keeps the last four messages at least, so the first turn here has more.)
#[tokio::test(start_paused = true)]
async fn a_turn_that_ends_past_the_line_leaves_its_summary_to_the_pause() {
    trace_root::isolate();
    let script = [Calls(50_000), Calls(60_000), Ends(105_000), Ends(20_000)];
    let model = Arc::new(Model::new(&script, 100));
    let mut runtime = runtime_over(&model, Session::new());

    let (compacted, took) = run_turn(&mut runtime, "survey").await;
    assert!(!compacted);
    assert_eq!(took, 3 * 60, "the answer was on screen and the turn still ran");
    tokio::time::sleep(Duration::from_secs(200)).await;

    let (compacted, took) = run_turn(&mut runtime, "and now").await;
    assert!(compacted, "the summary was ready when the person came back");
    assert_eq!(took, 60, "the second turn waited for a summary that was done");
    let summaries = model.sent(Asked::SummaryBeside);
    assert_eq!(summaries.len(), 1);
    assert!(model.sent(Asked::Summary).is_empty());
    assert!(opens_with(&model.sent(Asked::Turn)[3], &summaries[0]));
}

/// A conversation picked up again past the line may find its cache gone. A
/// summary sent first would write the whole prefix, and the turn's request a
/// second time: the turn's request goes first and the summary reads it.
#[tokio::test(start_paused = true)]
async fn a_conversation_picked_up_past_the_line_sends_its_own_request_first() {
    trace_root::isolate();
    let script = [Ends(105_000), Calls(106_000), Calls(107_000), Ends(20_000)];
    let model = Arc::new(Model::new(&script, 50));
    let mut earlier = runtime_over(&model, Session::new());
    run_turn(&mut earlier, "survey").await;
    let session = earlier.session().clone();
    drop(earlier);
    let so_far = model.sent(Asked::SummaryBeside).len();

    let mut runtime = runtime_over(&model, session);
    let (compacted, took) = run_turn(&mut runtime, "go on").await;

    assert!(compacted);
    assert_eq!(took, 3 * 60, "the turn waited before or between its own requests");
    let first_request = model.sent(Asked::Turn)[1].at;
    let summary = model.sent(Asked::SummaryBeside)[so_far].at;
    assert_eq!(summary, first_request + 60, "the summary follows the turn's first request");
    assert!(model.sent(Asked::Summary).is_empty());
}

/// A rewind takes away messages the summary read. That summary is dropped, and
/// the compaction uses one of the conversation as it is now.
#[tokio::test(start_paused = true)]
async fn a_rewind_drops_the_summary_of_what_it_took_away() {
    trace_root::isolate();
    let script = [
        Calls(50_000), Calls(80_000), Ends(85_000),
        Calls(50_000), Calls(80_000), Calls(105_000), Ends(20_000),
    ];
    let model = Arc::new(Model::new(&script, 30));
    let mut runtime = runtime_over(&model, Session::new());
    run_turn(&mut runtime, "survey").await;
    assert_eq!(model.sent(Asked::SummaryBeside).len(), 1);

    assert!(runtime.rewind_turns(1) > 0, "the turn is taken back");
    let (compacted, took) = run_turn(&mut runtime, "another way").await;

    assert!(compacted);
    assert_eq!(took, 4 * 60);
    let summaries = model.sent(Asked::SummaryBeside);
    assert_eq!(summaries.len(), 2, "the conversation as it is now gets its own summary");
    assert!(opens_with(&model.sent(Asked::Turn)[6], &summaries[1]));
}
