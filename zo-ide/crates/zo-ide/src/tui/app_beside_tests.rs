//! Words typed while a tool runs, on the screen: asked about beside it once they
//! have waited, put into the conversation with their answer, and never said to
//! have stopped or changed what runs.

use std::future::Future;
use std::pin::Pin;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use runtime::message_stream::types::BlockId;
use runtime::message_stream::{BlockIdGen, RenderBlock, SystemLevel};
use runtime::permission::{PermissionDecision, PermissionError, PermissionPrompter, PermissionRequest};
use runtime::{
    ApiClient, ApiRequest, AssistantEvent, AsyncApiClient, ConversationRuntime, PermissionMode,
    PermissionPolicy, RuntimeError, Session, StaticToolExecutor, SteeringQueue,
};
use serde_json::json;
use tokio::sync::{mpsc, Notify};

use super::tests::{permission_prompt, tool_call};
use super::{test_ui, TurnControl, Ui};
use crate::tui::ansi::Line;
use crate::tui::beside::{Asking, ASKED_AFTER};
use crate::tui::strings;
use crate::tui::view::Status;

const WORDS: &str = "그거 지우지 마";
const ANSWER: &str = "알겠습니다.";

/// How the model's answer beside the turn ends.
#[derive(Debug, Clone, Copy)]
enum Ends {
    Whole,
    /// At the length limit, in the middle of its words.
    Cut,
    /// With a call and no words.
    Reaching,
    Failing,
}

/// A model whose turn looks once and then answers. Beside the turn it answers
/// once `door` opens.
struct Model {
    ends: Ends,
    /// Until then the model writes the call it has announced.
    written: Notify,
    door: Notify,
    asked: Mutex<Vec<ApiRequest>>,
}

struct Client {
    model: Arc<Model>,
    beside: bool,
}

impl AsyncApiClient for Client {
    fn stream_async<'a>(
        &'a self,
        request: ApiRequest,
        render_tx: mpsc::Sender<RenderBlock>,
        id: BlockId,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<AssistantEvent>, RuntimeError>> + Send + 'a>> {
        let call = || AssistantEvent::ToolUse {
            id: "toolu_look".to_string(),
            name: "Look".to_string(),
            input: "{}".to_string(),
        };
        Box::pin(async move {
            let (words, events) = if self.beside {
                self.model.door.notified().await;
                match self.model.ends {
                    Ends::Whole => (ANSWER, vec![AssistantEvent::StopReason("end_turn".to_string())]),
                    Ends::Cut => (ANSWER, vec![AssistantEvent::StopReason("max_tokens".to_string())]),
                    Ends::Reaching => ("", vec![call()]),
                    Ends::Failing => return Err(RuntimeError::new("the provider is down")),
                }
            } else {
                let first = {
                    let mut asked = self.model.asked.lock().expect("the log");
                    asked.push(request);
                    asked.len() == 1
                };
                if first {
                    let announced = tool_call(&BlockIdGen::default(), "toolu_look", "Look", &json!({}));
                    let _ = render_tx.send(announced).await;
                    self.model.written.notified().await;
                    return Ok(vec![call(), AssistantEvent::MessageStop]);
                }
                ("That is all.", vec![AssistantEvent::TextDelta("That is all.".to_string()), AssistantEvent::MessageStop])
            };
            if !words.is_empty() {
                let said = RenderBlock::TextDelta { id, text: words.to_string(), done: true };
                let _ = render_tx.send(said).await;
            }
            Ok(events)
        })
    }

    fn beside_turn(&self) -> Option<Arc<dyn AsyncApiClient>> {
        Some(Arc::new(Self { model: Arc::clone(&self.model), beside: true }))
    }
}

struct NoSyncRequest;
impl ApiClient for NoSyncRequest {
    fn stream(&mut self, _request: ApiRequest) -> Result<Vec<AssistantEvent>, RuntimeError> {
        Err(RuntimeError::new("the turn streams"))
    }
}

struct NoCard;
impl PermissionPrompter for NoCard {
    fn decide<'a>(
        &'a self,
        _request: PermissionRequest,
    ) -> Pin<Box<dyn Future<Output = Result<PermissionDecision, PermissionError>> + Send + 'a>> {
        Box::pin(async { Ok(PermissionDecision::Deny) })
    }
}

/// Enter hands the words to the running turn.
struct Hands(SteeringQueue);
impl TurnControl for Hands {
    fn on_interrupt_to_send(&self) {}
    fn on_cancel_turn(&self) {}
    fn on_steer(&self, text: String) -> bool {
        self.0.lock().expect("the turn's queue").push(text);
        true
    }
    fn on_steer_notice(&mut self, _text: String) {}
}

/// A real turn that stands in one call, and the screen it is drawn on.
struct Scene {
    model: Arc<Model>,
    ui: Box<Ui>,
    asking: Option<Asking>,
    hands: Hands,
    blocks: mpsc::Receiver<RenderBlock>,
    runs: mpsc::UnboundedReceiver<()>,
    end: Sender<()>,
    /// The turn's error, if it ends in one.
    turn: Option<JoinHandle<Option<String>>>,
}

impl Scene {
    /// The call's card stands on the screen, and the model still writes it.
    async fn while_the_call_is_written(ends: Ends) -> Self {
        let model = Arc::new(Model { ends, written: Notify::new(), door: Notify::new(), asked: Mutex::default() });
        let (render_tx, blocks) = mpsc::channel(256);
        let (begins, runs) = mpsc::unbounded_channel();
        let (end, ended) = channel::<()>();
        let (share, shared) = channel();
        let asked = Arc::clone(&model);
        // On a thread of its own, where the call can stand still.
        let turn = std::thread::spawn(move || {
            let tools = StaticToolExecutor::new().register("Look", move |_| {
                let _ = begins.send(());
                // A test that has failed lets go of the other end.
                let _ = ended.recv_timeout(Duration::from_secs(20));
                Ok("three files".to_string())
            });
            let workspace = tempfile::tempdir().expect("a folder for the turn's trace");
            let mut runtime = ConversationRuntime::new(
                Session::new(),
                NoSyncRequest,
                tools,
                PermissionPolicy::new(PermissionMode::DangerFullAccess),
                Vec::new(),
            );
            runtime.set_workspace_cwd(workspace.path().to_path_buf());
            let client: Arc<dyn AsyncApiClient> = Arc::new(Client { model: asked, beside: false });
            runtime.set_async_api_client(Arc::clone(&client));
            let sent = runtime.share_sent_request(client);
            share.send((sent, runtime.steering_handle())).expect("the screen waits for them");
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime for the turn")
                .block_on(runtime.run_turn_streaming("survey", render_tx, Arc::new(NoCard)))
                .err()
                .map(|error| format!("{error:?}"))
        });
        let (sent, steering) = shared.recv().expect("the turn's thread");
        let mut ui = Box::new(test_ui());
        ui.status = Some(Status::working(Duration::ZERO));
        ui.sent_request = Some(sent);
        let mut scene =
            Self { model, ui, asking: None, hands: Hands(steering), blocks, runs, end, turn: Some(turn) };
        loop {
            let block = scene.blocks.recv().await.expect("the turn goes on");
            let announced = matches!(block, RenderBlock::ToolCall { .. });
            scene.ui.block(block);
            if announced {
                return scene;
            }
        }
    }

    async fn in_a_call(ends: Ends) -> Self {
        let mut scene = Self::while_the_call_is_written(ends).await;
        scene.the_call_begins().await;
        scene
    }

    async fn the_call_begins(&mut self) {
        self.model.written.notify_one();
        self.runs.recv().await.expect("the call begins");
    }

    /// The call ends and the turn goes on to its own end: what it drew.
    async fn the_rest(&mut self) -> Vec<RenderBlock> {
        self.end.send(()).expect("the call runs until now");
        let mut rest = Vec::new();
        while let Some(block) = self.blocks.recv().await {
            rest.push(block);
        }
        let turn = self.turn.take().expect("one turn").join().expect("the turn's thread");
        assert_eq!(turn, None, "the turn ends by itself");
        rest
    }

    fn types(&mut self, words: &str) {
        self.ui.composer.insert_str(words);
        self.ui.submit_composer_during_turn(&self.hands, &mut false);
    }

    /// The turn loop's look at the waiting words.
    fn looks(&mut self, at: Instant) {
        self.ui.answer_waiting_words(&mut self.asking, at);
    }

    /// The answer beside the call ends, and the screen has heard it.
    async fn hears_the_answer(&mut self) {
        self.model.door.notify_one();
        for _ in 0..1_000 {
            tokio::task::yield_now().await;
            self.looks(long_enough());
            if self.asking.is_none() {
                return;
            }
        }
        panic!("the question never ended");
    }

    /// The rows over the composer: what waits, and for what.
    fn waiting(&self) -> Vec<String> {
        self.ui.pending_input.lines(200).iter().map(Line::plain).collect()
    }

    fn conversation(&self) -> Vec<String> {
        self.ui.pending_history.iter().map(Line::plain).collect()
    }

    /// The one row of the conversation that says `words`.
    fn row(&self, words: &str) -> usize {
        let rows = self.conversation();
        let says: Vec<usize> = (0..rows.len()).filter(|&row| rows[row].contains(words)).collect();
        assert_eq!(says.len(), 1, "{words}: {rows:#?}");
        says[0]
    }
}

/// When words typed just now have waited as long as it takes.
fn long_enough() -> Instant {
    Instant::now() + ASKED_AFTER
}

/// Words that stop or correct something are the dangerous ones: a person who
/// reads only "I understand" takes the deletion for stopped. zo itself says
/// that the tool still runs, whatever the model said.
#[tokio::test]
async fn words_that_wait_are_answered_over_a_line_that_says_the_tool_still_runs() {
    for words in [WORDS, "멈춰", "그 파일 말고 저 파일"] {
        let mut scene = Scene::in_a_call(Ends::Whole).await;
        let before = Instant::now();
        scene.types(words);
        scene.looks(before + ASKED_AFTER);
        assert!(scene.asking.is_none(), "{words}: they have waited less than the tool has run");
        scene.looks(long_enough());
        assert!(scene.waiting()[0].starts_with(&format!("• {} (press esc", strings::BESIDE_ANSWERING)), "{words}");

        scene.hears_the_answer().await;
        let runs = "The tool is still running · esc interrupts and sends your words";
        assert!(scene.row(words) < scene.row(ANSWER) && scene.row(ANSWER) < scene.row(runs), "{words}");
        assert!(scene.waiting().is_empty(), "{words}");

        // The turn reads them too, with their answer, and draws them no second time.
        for block in scene.the_rest().await {
            scene.ui.block(block);
        }
        assert!(scene.row(words) < scene.row(runs) && scene.row(runs) < scene.row("That is all."), "{words}");
        let asked = scene.model.asked.lock().expect("the log");
        let next = format!("{:?}", asked[1].messages);
        assert!(asked.len() == 2 && next.contains(words) && next.contains(ANSWER), "{next}");
    }
}

/// Under a shell command's answer that line names the keys as the hint over the
/// waiting words does: Ctrl+B too, except in a goal's or a loop's check, which
/// counts as failed once it moves to the background.
#[cfg(unix)]
#[tokio::test]
async fn the_line_names_ctrl_b_for_a_command_and_not_for_a_check() {
    for check in [false, true] {
        let mut scene = Scene::in_a_call(Ends::Whole).await;
        scene.ui.check_turn = check;
        let folder = tempfile::tempdir().expect("a folder for the command");
        let command = runtime::BashCommandInput {
            // Ends by itself behind a test that has failed.
            command: "n=0; while [ ! -e go ] && [ $n -lt 400 ]; do sleep 0.05; n=$((n+1)); done".to_string(),
            timeout: Some(600_000),
            description: None,
            run_in_background: None,
            cwd: Some(folder.path().to_path_buf()),
            run_as_allowed: false,
        };
        let tasks = Arc::clone(&scene.ui.tasks);
        let run = std::thread::spawn(move || {
            runtime::execute_bash_with_tasks(command, Some(&tasks), Some("test-session"))
        });
        let deadline = Instant::now() + Duration::from_secs(20);
        while !scene.ui.tasks.has_foreground_run() {
            assert!(Instant::now() < deadline, "the command never began");
            std::thread::sleep(Duration::from_millis(10));
        }

        scene.types(WORDS);
        scene.looks(long_enough());
        scene.hears_the_answer().await;
        let line = scene.row("The command is still running · esc ends it and sends your words");
        let rows = scene.conversation();
        assert_eq!(rows[line..].concat().contains("ctrl+b"), !check, "{rows:#?}");

        std::fs::write(folder.path().join("go"), "").expect("let the command end");
        run.join().expect("no panic").expect("the command runs");
    }
}

/// Half an answer is none. Only where the model wanted a tool itself is the
/// person told what the words wait for.
#[tokio::test]
async fn words_without_a_whole_answer_wait_on_and_are_asked_about_once() {
    for (ends, told) in [(Ends::Reaching, 1), (Ends::Cut, 0), (Ends::Failing, 0)] {
        let mut scene = Scene::in_a_call(ends).await;
        scene.types(WORDS);
        let waits = scene.waiting();
        scene.looks(long_enough());
        assert_ne!(scene.waiting(), waits, "{ends:?}");
        scene.hears_the_answer().await;
        assert_eq!(scene.waiting(), waits, "{ends:?}");

        let rows = scene.conversation();
        let says = |words: &str| rows.iter().filter(|row| row.contains(words)).count();
        let waits_for = "Taken up when the tool ends · esc interrupts and sends your words";
        assert_eq!((says(waits_for), says(WORDS), says(ANSWER)), (told, 0, 0), "{ends:?}: {rows:#?}");

        scene.looks(Instant::now() + ASKED_AFTER * 12);
        assert!(scene.asking.is_none(), "{ends:?}: asked about twice");
    }
}

/// The turn has read the words before their answer was whole. It answers them
/// itself, and the late answer is nobody's.
#[tokio::test]
async fn an_answer_behind_the_turns_own_reading_is_not_shown() {
    let mut scene = Scene::in_a_call(Ends::Whole).await;
    scene.types(WORDS);
    scene.looks(long_enough());
    let rest = scene.the_rest().await;
    scene.hears_the_answer().await;
    for block in rest {
        scene.ui.block(block);
    }
    assert!(scene.row(WORDS) < scene.row("That is all."));
    let rows = scene.conversation();
    assert!(!rows.iter().any(|row| row.contains(ANSWER) || row.contains("still running")), "{rows:#?}");
    let asked = scene.model.asked.lock().expect("the log");
    assert!(!format!("{:?}", asked[1].messages).contains(ANSWER));
}

/// Esc sends the words as it always did, and the question about them ends.
#[tokio::test]
async fn esc_ends_the_question_with_the_turn() {
    let mut scene = Scene::in_a_call(Ends::Whole).await;
    scene.types(WORDS);
    scene.looks(long_enough());
    let asking = Arc::strong_count(&scene.model);
    let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    scene.ui.turn_key(&esc, &scene.hands, &mut false, None);
    scene.looks(long_enough());
    assert!(scene.asking.is_none());
    assert_eq!(scene.ui.pending_input.take_interrupted_steers(), Some(vec![WORDS.to_string()]));
    let rows = scene.conversation();
    assert!(!rows.iter().any(|row| row.contains(WORDS) || row.contains("still running")), "{rows:#?}");
    for _ in 0..1_000 {
        tokio::task::yield_now().await;
        if Arc::strong_count(&scene.model) < asking {
            return;
        }
    }
    panic!("the request still runs behind a stopped turn");
}

/// A card has the keys that zo's line names: nothing is asked until the card
/// is answered.
#[tokio::test]
async fn an_open_card_holds_the_question_back() {
    let mut scene = Scene::in_a_call(Ends::Whole).await;
    scene.types(WORDS);
    let (card, mut decision) = permission_prompt(&BlockIdGen::default(), "toolu_look", "Look");
    scene.ui.block(card);
    scene.looks(long_enough());
    assert!(scene.asking.is_none());
    let yes = KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE);
    scene.ui.turn_key(&yes, &scene.hands, &mut false, None);
    assert!(decision.try_recv().is_ok(), "the card had the key");
    scene.looks(long_enough());
    assert!(scene.asking.is_some());
}

/// The card of a call stands on the screen while the model still writes its
/// input. Nothing runs yet, and the question is asked only once it has.
#[tokio::test]
async fn a_call_that_is_still_written_is_not_asked_beside() {
    let mut scene = Scene::while_the_call_is_written(Ends::Whole).await;
    scene.types(WORDS);
    let typed = Instant::now();
    scene.looks(typed + ASKED_AFTER * 12);
    assert!(scene.asking.is_none(), "no call runs");
    scene.the_call_begins().await;
    scene.looks(typed + ASKED_AFTER);
    assert!(scene.asking.is_none(), "the call has run less than the words have waited");
    scene.looks(long_enough());
    assert!(scene.asking.is_some());
}

/// A self-paced iteration holds its rows back until it ends, and drops them if
/// it found nothing new. A person who was answered in it has read them.
#[tokio::test]
async fn an_answer_in_a_quiet_iteration_stays_in_the_conversation() {
    let mut scene = Scene::in_a_call(Ends::Whole).await;
    scene.ui.begin_quiet_candidate();
    scene.ui.note(SystemLevel::Info, "the deploy is unchanged");
    scene.types(WORDS);
    scene.looks(long_enough());
    assert!(scene.conversation().is_empty());
    scene.hears_the_answer().await;
    scene.ui.finish_quiet_candidate("loop-1", true, 1, 0);
    assert!(scene.row("the deploy is unchanged") < scene.row(WORDS));
    assert!(scene.row(WORDS) < scene.row(ANSWER) && scene.row(ANSWER) < scene.row("still running"));
}
