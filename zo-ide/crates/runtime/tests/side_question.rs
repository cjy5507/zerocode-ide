//! A side question reads what the conversation last sent and leaves nothing
//! behind in it. Words typed beside a running call are asked about the same way,
//! and the turn is told what they were answered.

#[path = "support/trace_root.rs"]
mod trace_root;

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use runtime::message_stream::types::BlockId;
use runtime::message_stream::RenderBlock;
use runtime::permission::{
    PermissionDecision, PermissionError, PermissionPrompter, PermissionRequest,
};
use runtime::session::Session;
use runtime::{
    convert_messages, ApiClient, ApiRequest, AssistantEvent, AsyncApiClient, ContentBlock,
    ConversationMessage, ConversationRuntime, HookAbortSignal, NoSideQuestion, PermissionMode,
    PermissionPolicy, ReadFileOutput, RuntimeError, SentRequest, SideAnswer, SideQuestion,
    SteeringQueue, StaticToolExecutor, StreamingTurnError, TextFilePayload,
};
use tokio::sync::mpsc;

/// A model whose turns look once and then answer. Beside a turn it says
/// `words` and calls the tool too when `reaches`.
struct Model {
    words: &'static str,
    reaches: bool,
    /// What the turn's call is given, and why an answer beside it ends.
    input: String,
    stop: &'static str,
    asked: Mutex<Vec<ApiRequest>>,
    asked_beside: Mutex<Vec<ApiRequest>>,
}

impl Model {
    fn that_says(words: &'static str, reaches: bool) -> Arc<Self> {
        Arc::new(Self::new(words, reaches))
    }

    fn new(words: &'static str, reaches: bool) -> Self {
        Self {
            words,
            reaches,
            input: "{}".to_string(),
            stop: "end_turn",
            asked: Mutex::default(),
            asked_beside: Mutex::default(),
        }
    }
}

/// `spare`: whether the provider takes a request beside the turn's own.
struct Client {
    model: Arc<Model>,
    beside: bool,
    spare: bool,
}

impl AsyncApiClient for Client {
    fn stream_async<'a>(
        &'a self,
        request: ApiRequest,
        render_tx: mpsc::Sender<RenderBlock>,
        id: BlockId,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<AssistantEvent>, RuntimeError>> + Send + 'a>> {
        let log = if self.beside { &self.model.asked_beside } else { &self.model.asked };
        let nth = {
            let mut log = log.lock().expect("the log");
            log.push(request);
            log.len()
        };
        let (words, reaches) =
            if self.beside { (self.model.words, self.model.reaches) } else { ("looked", nth == 1) };
        Box::pin(async move {
            let mut events = Vec::new();
            if !words.is_empty() {
                let said = RenderBlock::TextDelta { id, text: words.to_string(), done: false };
                render_tx.send(said).await.expect("somebody hears the words");
                events.push(AssistantEvent::TextDelta(words.to_string()));
            }
            if reaches {
                events.push(AssistantEvent::ToolUse {
                    id: format!("toolu_{nth}"),
                    name: "Look".to_string(),
                    input: self.model.input.clone(),
                });
            }
            if self.beside {
                events.push(AssistantEvent::StopReason(self.model.stop.to_string()));
            }
            events.push(AssistantEvent::MessageStop);
            Ok(events)
        })
    }

    fn beside_turn(&self) -> Option<Arc<dyn AsyncApiClient>> {
        self.spare.then(|| {
            Arc::new(Self { model: Arc::clone(&self.model), beside: true, spare: true })
                as Arc<dyn AsyncApiClient>
        })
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

/// A conversation over `model`, its client, and the tool runs it counts.
fn conversation(model: &Arc<Model>, spare: bool) -> (Runtime, Arc<dyn AsyncApiClient>, Arc<Mutex<u32>>) {
    trace_root::isolate();
    let looks = Arc::new(Mutex::new(0));
    let counted = Arc::clone(&looks);
    let mut runtime = ConversationRuntime::new(
        Session::new(),
        NoSyncRequest,
        StaticToolExecutor::new().register("Look", move |_| {
            *counted.lock().expect("the count") += 1;
            Ok("seen".to_string())
        }),
        PermissionPolicy::new(PermissionMode::DangerFullAccess),
        vec!["system".to_string()],
    );
    let client: Arc<dyn AsyncApiClient> =
        Arc::new(Client { model: Arc::clone(model), beside: false, spare });
    runtime.set_async_api_client(Arc::clone(&client));
    (runtime, client, looks)
}

async fn run_turn(runtime: &mut Runtime, prompt: &str) {
    let (tx, mut rx) = mpsc::channel::<RenderBlock>(256);
    let drained = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    runtime
        .run_turn_streaming(prompt, tx, Arc::new(AllowPrompter) as Arc<dyn PermissionPrompter>)
        .await
        .expect("the turn ends without an error");
    drained.await.expect("the channel drains");
}

async fn hear(asked: SideQuestion) -> (SideAnswer, String) {
    let mut heard = String::new();
    let ended = asked.answer(|words| heard.push_str(words)).await.expect("an answer");
    (ended, heard)
}

fn says(message: &ConversationMessage, words: &str) -> bool {
    message
        .blocks
        .iter()
        .any(|block| matches!(block, ContentBlock::Text { text } if text.contains(words)))
}

/// `read` is `sent` with the question behind it and no other difference.
fn repeats_and_asks(read: &ApiRequest, sent: &ApiRequest, question: &str) {
    let (asked, before) = read.messages.split_last().expect("the question");
    assert!(says(asked, question), "{asked:?}");
    let without = ApiRequest { messages: Arc::new(before.to_vec()), ..read.clone() };
    assert_eq!(&without, sent);
}

#[tokio::test]
async fn a_side_question_repeats_the_last_sent_request_and_the_session_never_holds_it() {
    let model = Model::that_says("It is the parser.", false);
    let (mut runtime, client, _) = conversation(&model, true);
    let sent = runtime.share_sent_request(client);
    run_turn(&mut runtime, "survey").await;
    let held = runtime.session().messages.to_vec();

    let asked = sent.side_question("which part is slow?", true).expect("a side question");
    assert_eq!(hear(asked).await, (SideAnswer::Words, "It is the parser.".to_string()));

    let last = model.asked.lock().expect("the log").last().expect("a request").clone();
    repeats_and_asks(&model.asked_beside.lock().expect("the log")[0], &last, "which part is slow?");
    assert_eq!(runtime.session().messages.to_vec(), held);

    run_turn(&mut runtime, "go on").await;
    let asked = model.asked.lock().expect("the log");
    let next = asked.last().expect("a request");
    assert!(next.messages.iter().any(|message| says(message, "go on")));
    assert!(!next.messages.iter().any(|message| says(message, "which part is slow?")));
}

/// Between turns the question reads the last answer too.
#[tokio::test]
async fn a_side_question_between_turns_reads_the_conversation_as_it_stands() {
    let model = Model::that_says("Yes.", false);
    let (mut runtime, client, _) = conversation(&model, true);
    run_turn(&mut runtime, "survey").await;

    let sent = runtime.share_sent_request(client);
    hear(sent.side_question("is that all?", false).expect("a side question")).await;

    let beside = model.asked_beside.lock().expect("the log");
    let (asked, before) = beside[0].messages.split_last().expect("the question");
    assert!(says(asked, "is that all?"));
    assert_eq!(before, runtime.session().messages.as_slice());
}

/// A long read goes out as the turn sent it: the question is about what was
/// just read, and the cached prefix ends behind it.
#[tokio::test]
async fn a_side_question_sends_the_newest_long_read_as_the_turn_did() {
    let model = Model::that_says("Yes.", false);
    let (mut runtime, client, _) = conversation(&model, true);
    let half = "one line of the notes\n".repeat(600);
    let read = serde_json::to_string(&ReadFileOutput {
        kind: "text".to_string(),
        file: TextFilePayload {
            file_path: "/ws/notes.txt".to_string(),
            content: format!("{half}the middle\n{half}"),
            num_lines: 1_201,
            start_line: 1,
            total_lines: 1_201,
            notice: None,
            content_truncated: false,
            original_content_chars: None,
            neighbours: Vec::new(),
        },
    })
    .expect("a read's envelope");
    for message in [
        ConversationMessage::user_text("read the notes"),
        ConversationMessage::assistant(vec![ContentBlock::ToolUse {
            id: "toolu_read".to_string(),
            name: "read_file".to_string(),
            input: "{}".to_string(),
        }]),
        ConversationMessage::tool_result("toolu_read", "read_file", read, false),
    ] {
        runtime.session_mut().push_message(message).expect("a session in memory takes a message");
    }
    let sent = convert_messages(&runtime.session().messages);
    assert!(format!("{sent:?}").contains("the middle"), "the turn sent the read whole");

    let asked = runtime.share_sent_request(client).side_question("what is in it?", true);
    hear(asked.expect("a side question")).await;

    let beside = model.asked_beside.lock().expect("the log");
    let asked = convert_messages(&beside[0].messages);
    assert!(asked.starts_with(&sent), "the side question's read differs from the turn's");
    assert_eq!(asked.len(), sent.len() + 1);
    assert_eq!(asked[sent.len()].role, "user");
}

#[tokio::test]
async fn a_tool_call_in_a_side_answer_is_not_run_and_is_told_from_an_empty_answer() {
    for (words, reaches, expected) in [
        ("Let me look.", true, SideAnswer::WantedTool),
        ("", true, SideAnswer::WantedTool),
        ("", false, SideAnswer::NoWords),
    ] {
        let model = Model::that_says(words, reaches);
        let (mut runtime, client, looks) = conversation(&model, true);
        run_turn(&mut runtime, "survey").await;
        let sent = runtime.share_sent_request(client);
        let asked = sent.side_question("which file?", false).expect("a side question");
        assert_eq!(hear(asked).await, (expected, words.to_string()));
        assert_eq!(*looks.lock().expect("the count"), 1, "only the turn's own call ran");
        assert_eq!(model.asked_beside.lock().expect("the log").len(), 1, "asked once");
    }
}

/// A provider without a second connection is asked between turns only, on
/// the connection the turns use.
#[tokio::test]
async fn a_model_with_one_connection_takes_a_side_question_only_between_turns() {
    let model = Model::that_says("", false);
    let (mut runtime, client, _) = conversation(&model, false);
    let sent = runtime.share_sent_request(Arc::clone(&client));
    assert_eq!(sent.side_question("why?", false).err(), Some(NoSideQuestion::NoConversation));

    run_turn(&mut runtime, "survey").await;
    let sent = runtime.share_sent_request(client);
    assert_eq!(sent.side_question("why?", true).err(), Some(NoSideQuestion::OneRequestAtATime));
    let asked = sent.side_question("why?", false).expect("a side question");
    assert_eq!(hear(asked).await, (SideAnswer::Words, "looked".to_string()));
}

/// An answer that ends at the length limit, or because the provider declines to
/// go on, is not a whole one.
#[tokio::test]
async fn an_answer_that_is_cut_off_is_told_from_a_whole_one() {
    for (stop, ended) in [
        ("end_turn", SideAnswer::Words),
        ("max_tokens", SideAnswer::Cut),
        ("refusal", SideAnswer::Cut),
    ] {
        let model = Arc::new(Model { stop, ..Model::new("It is the", false) });
        let (mut runtime, client, _) = conversation(&model, true);
        run_turn(&mut runtime, "survey").await;
        let asked = runtime.share_sent_request(client).side_question("which part?", false);
        assert_eq!(hear(asked.expect("a side question")).await, (ended, "It is the".to_string()), "{stop}");
    }
}

/// What a person types while the turn's one call runs.
const TYPED: &str = "그거 지우지 마";

/// What they were answered beside it.
const ANSWER: &str = "I will leave it alone once this ends.";

/// A conversation over `model` and what its screen holds of it. `meanwhile` is
/// what happens while the turn's one call runs. The turn reads the words that
/// wait only once it no longer does.
fn conversation_in_which(
    model: &Arc<Model>,
    spare: bool,
    meanwhile: impl Fn(&SentRequest, &SteeringQueue) + 'static,
) -> (Runtime, SentRequest) {
    trace_root::isolate();
    let screen: Arc<Mutex<Option<(SentRequest, SteeringQueue)>>> = Arc::default();
    let (held, reads) = (Arc::clone(&screen), Arc::clone(&screen));
    let mut runtime = ConversationRuntime::new(
        Session::new(),
        NoSyncRequest,
        StaticToolExecutor::new().register("Look", move |_| {
            let held = held.lock().expect("the screen");
            let (sent, waiting) = held.as_ref().expect("a screen that shares the turn");
            meanwhile(sent, waiting);
            Ok("the ground".to_string())
        }),
        PermissionPolicy::new(PermissionMode::DangerFullAccess),
        vec!["system".to_string()],
    )
    .with_steering_observer(Arc::new(move |_: &[String]| {
        let held = reads.lock().expect("the screen");
        let (sent, _) = held.as_ref().expect("a screen that shares the turn");
        assert_eq!(sent.calls_run_for(Instant::now()), None, "the words are read while the call runs");
    }));
    let client: Arc<dyn AsyncApiClient> =
        Arc::new(Client { model: Arc::clone(model), beside: false, spare });
    runtime.set_async_api_client(Arc::clone(&client));
    let sent = runtime.share_sent_request(client);
    *screen.lock().expect("the screen") = Some((sent.clone(), runtime.steering_handle()));
    (runtime, sent)
}

fn typed(words: &str) -> Vec<String> {
    vec![words.to_string()]
}

fn wait_for_the_turn(waiting: &SteeringQueue, words: &str) {
    waiting.lock().expect("the queue").push(words.to_string());
}

/// How many of `request`'s messages say `words`.
fn times_said(request: &ApiRequest, words: &str) -> usize {
    request.messages.iter().filter(|message| says(message, words)).count()
}

/// The question names the running call and holds nothing of what it puts out. The
/// request that carries the words to the turn says behind them what they were
/// answered, once, and differs in nothing else from one that never was asked about.
#[tokio::test]
async fn words_typed_beside_a_call_are_asked_about_with_it_and_their_answer_goes_with_them() {
    let input = format!(r#"{{"path":"/ws/{}"}}"#, "x".repeat(500));
    let model = Arc::new(Model { input, ..Model::new(ANSWER, false) });
    let asked: Arc<Mutex<(Duration, Vec<SideQuestion>)>> = Arc::default();
    let asks = Arc::clone(&asked);
    let (mut runtime, sent) = conversation_in_which(&model, true, move |sent, waiting| {
        let later = Instant::now() + Duration::from_secs(7);
        let mut asks = asks.lock().expect("the questions");
        asks.0 = sent.calls_run_for(later).expect("the call runs");
        assert!(asks.0 >= Duration::from_secs(7));
        for words in [TYPED, "언제 끝나?"] {
            wait_for_the_turn(waiting, words);
            asks.1.push(sent.typed_beside(&typed(words), later).expect("a question beside the call"));
            if words == TYPED {
                assert!(sent.answered(&typed(words), ANSWER));
            }
        }
    });
    run_turn(&mut runtime, "survey").await;
    assert_eq!(sent.calls_run_for(Instant::now()), None, "no call runs any more");
    assert!(sent.typed_beside(&typed(TYPED), Instant::now()).is_none());

    let turn = model.asked.lock().expect("the log").clone();
    let [first, next] = &turn[..] else { panic!("{} requests", turn.len()) };
    assert!(next.messages.starts_with(&first.messages), "the turn's own prefix changed");
    let place = |words: &str| next.messages.iter().position(|message| says(message, words));
    let (words_at, answer_at) = (place(TYPED).expect("the words"), place(ANSWER).expect("their answer"));
    assert!(words_at < answer_at, "{:?}", next.messages);
    assert!(!says(&next.messages[answer_at], "언제 끝나?"), "those were not answered");

    let (ran, questions) = std::mem::take(&mut *asked.lock().expect("the questions"));
    for question in questions {
        assert_eq!(hear(question).await, (SideAnswer::Words, ANSWER.to_string()));
    }
    let beside = model.asked_beside.lock().expect("the log").clone();
    repeats_and_asks(&beside[0], first, &format!("The words:\n{TYPED}"));
    repeats_and_asks(&beside[1], first, "The words:\n언제 끝나?");
    let question = beside[0].messages.last().expect("the question");
    assert!(says(question, &format!("have run for {} seconds", ran.as_secs())), "{question:?}");
    assert!(says(question, r#"- Look {"path":"/ws/xxx"#) && !says(question, &"x".repeat(450)), "{question:?}");
    assert!(!says(question, ANSWER));
    assert!(says(beside[1].messages.last().expect("the question"), ANSWER), "what was answered beside this call");

    run_turn(&mut runtime, "go on").await;
    let last = model.asked.lock().expect("the log").last().expect("a request").clone();
    assert_eq!((times_said(&last, "언제 끝나?"), times_said(&last, ANSWER)), (1, 1), "{:?}", last.messages);
}

/// A model with one connection has none to spare for a question beside its turn.
#[tokio::test]
async fn words_beside_a_call_wait_where_the_model_answers_one_request_at_a_time() {
    let model = Model::that_says("", false);
    let (mut runtime, _sent) = conversation_in_which(&model, false, |sent, _| {
        let now = Instant::now();
        assert!(sent.calls_run_for(now).is_some());
        assert!(sent.typed_beside(&typed(TYPED), now).is_none());
    });
    run_turn(&mut runtime, "survey").await;
}

/// The turn answers words it has read. An answer that comes later is nobody's.
#[tokio::test]
async fn an_answer_behind_the_turns_own_reading_is_told_to_nobody() {
    let model = Model::that_says(ANSWER, false);
    let (mut runtime, sent) =
        conversation_in_which(&model, true, |_, waiting| wait_for_the_turn(waiting, TYPED));
    run_turn(&mut runtime, "survey").await;
    assert!(!sent.answered(&typed(TYPED), ANSWER), "the turn has the words");
    run_turn(&mut runtime, "go on").await;
    for request in model.asked.lock().expect("the log").iter() {
        assert_eq!(times_said(request, ANSWER), 0, "{:?}", request.messages);
    }
}

/// Esc takes the words out of the queue and sends them as the next prompt: their
/// answer goes along. With any other prompt it is told to nobody.
#[tokio::test]
async fn an_answer_goes_with_its_words_when_a_stop_sends_them_again() {
    for (prompt, told) in [(TYPED, 1), ("go on", 0)] {
        let model = Model::that_says(ANSWER, false);
        let stop = HookAbortSignal::new();
        let esc = stop.clone();
        let (mut runtime, _sent) = conversation_in_which(&model, true, move |sent, waiting| {
            wait_for_the_turn(waiting, TYPED);
            assert!(sent.answered(&typed(TYPED), ANSWER));
            waiting.lock().expect("the queue").clear();
            esc.abort();
        });
        runtime.set_hook_abort_signal(stop);
        let (tx, _rx) = mpsc::channel::<RenderBlock>(256);
        let ended = runtime.run_turn_streaming("survey", tx, Arc::new(AllowPrompter)).await;
        assert!(matches!(ended, Err(StreamingTurnError::Cancelled)), "{ended:?}");

        runtime.set_hook_abort_signal(HookAbortSignal::new());
        run_turn(&mut runtime, prompt).await;
        let last = model.asked.lock().expect("the log").last().expect("a request").clone();
        assert_eq!(times_said(&last, ANSWER), told, "{prompt}: {:?}", last.messages);
    }
}
