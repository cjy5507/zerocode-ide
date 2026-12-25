//! `/btw` on the screen: the answer comes on a page of its own while the turn
//! goes on under it, a permission card still gets the keys, and the page is
//! all that is left of the question.

use std::cell::Cell;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use runtime::message_stream::types::{BlockId, PermissionChoice, PermissionPrompt};
use runtime::message_stream::{BlockIdGen, PermissionDecision, RenderBlock, ToolCallId};
use runtime::{
    ApiClient, ApiRequest, AssistantEvent, AsyncApiClient, ConversationRuntime, PermissionMode,
    PermissionPolicy, RuntimeError, SentRequest, Session, StaticToolExecutor,
};
use tokio::sync::{mpsc, Notify};

use super::{test_ui, FooterView, TurnControl, Ui};
use crate::tui::ansi::Line;
use crate::tui::strings;
use crate::tui::view::Status;

/// A provider that answers a side question once `door` opens: in words, or
/// with a tool call alone when `reaches`.
#[derive(Clone)]
struct Provider {
    door: Arc<Notify>,
    reaches: bool,
}

impl AsyncApiClient for Provider {
    fn stream_async<'a>(
        &'a self,
        _request: ApiRequest,
        render_tx: mpsc::Sender<RenderBlock>,
        id: BlockId,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<AssistantEvent>, RuntimeError>> + Send + 'a>> {
        Box::pin(async move {
            self.door.notified().await;
            if self.reaches {
                return Ok(vec![AssistantEvent::ToolUse {
                    id: "toolu_side".to_string(),
                    name: "read_file".to_string(),
                    input: "{}".to_string(),
                }]);
            }
            let said = RenderBlock::TextDelta { id, text: "Because **it** waits.".to_string(), done: true };
            let _ = render_tx.send(said).await;
            Ok(Vec::new())
        })
    }

    fn beside_turn(&self) -> Option<Arc<dyn AsyncApiClient>> {
        Some(Arc::new(self.clone()))
    }
}

struct NoTurnRequest;
impl ApiClient for NoTurnRequest {
    fn stream(&mut self, _request: ApiRequest) -> Result<Vec<AssistantEvent>, RuntimeError> {
        Err(RuntimeError::new("no turn runs here"))
    }
}

/// Whether a key reached the turn.
#[derive(Default)]
struct Turn {
    touched: Cell<bool>,
}

impl TurnControl for Turn {
    fn on_interrupt_to_send(&self) {
        self.touched.set(true);
    }
    fn on_cancel_turn(&self) {
        self.touched.set(true);
    }
    fn on_steer(&self, _text: String) -> bool {
        self.touched.set(true);
        true
    }
    fn on_steer_notice(&mut self, _text: String) {
        self.touched.set(true);
    }
}

/// What a turn of a conversation over `provider` last sent.
fn sent_to(provider: Provider) -> SentRequest {
    let mut session = Session::new();
    session.push_user_text("survey").expect("a session in memory takes a message");
    ConversationRuntime::new(
        session,
        NoTurnRequest,
        StaticToolExecutor::new(),
        PermissionPolicy::new(PermissionMode::DangerFullAccess),
        Vec::new(),
    )
    .share_sent_request(Arc::new(provider))
}

/// A screen in the middle of a turn, with `/btw why?` typed on it.
fn asked_during_a_turn(door: &Arc<Notify>, reaches: bool) -> Ui {
    let mut ui = test_ui();
    ui.status = Some(Status::working(Duration::ZERO));
    ui.sent_request = Some(sent_to(Provider { door: Arc::clone(door), reaches }));
    ui.show_slash_input("/btw why?", "btw why?");
    ui.turn_slash("btw why?");
    ui
}

fn press(ui: &mut Ui, turn: &Turn, code: KeyCode) {
    ui.turn_key(&KeyEvent::new(code, KeyModifiers::NONE), turn, &mut false, None);
}

/// The open page's rows as words, and whether it still changes by itself.
fn page(ui: &mut Ui) -> (String, bool) {
    let Some(FooterView::Page(page)) = ui.footer_view_mut() else {
        panic!("the page is up");
    };
    let rows: Vec<String> = page.lines(80, 12).iter().map(Line::plain).collect();
    (words(&rows.join(" ")), page.moves())
}

fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The page once its answer is whole and drawn.
async fn answered(ui: &mut Ui) -> String {
    for _ in 0..1_000 {
        tokio::task::yield_now().await;
        if let (said, false) = page(ui) {
            return said;
        }
    }
    panic!("the answer never ended: {}", page(ui).0);
}

#[tokio::test]
async fn a_side_answer_comes_on_a_page_while_the_turn_and_its_card_go_on() {
    let door = Arc::new(Notify::new());
    let turn = Turn::default();
    let mut ui = asked_during_a_turn(&door, false);
    assert_eq!(page(&mut ui), (format!("/btw · why? {} esc close", strings::BTW_ANSWERING), true));

    // A card comes while the answer is open: it gets the key, and the page is
    // there again behind it.
    let (responder, mut decision) = tokio::sync::oneshot::channel();
    ui.block(RenderBlock::PermissionPrompt(PermissionPrompt {
        id: BlockIdGen::default().next(),
        tool_call_id: ToolCallId("call-btw".to_string()),
        file_target: None,
        tool_name: "bash".to_string(),
        reasoning: "writes outside the workspace".to_string(),
        audit_hint: None,
        risk_level: None,
        choices: vec![
            PermissionChoice {
                key: 'y',
                label: "Allow once".to_string(),
                decision: PermissionDecision::AllowOnce,
            },
            PermissionChoice {
                key: 'n',
                label: "Deny".to_string(),
                decision: PermissionDecision::Deny,
            },
        ],
        person_only: false,
        question: None,
        responder,
    }));
    assert!(ui.active_warnings(ui.parked.is_some()).is_none(), "the card is drawn, not the page");
    press(&mut ui, &turn, KeyCode::Char('1'));
    assert_eq!(decision.try_recv(), Ok(PermissionDecision::AllowOnce));

    door.notify_one();
    let said = answered(&mut ui).await;
    assert!(said.contains("Because it waits."), "{said}");

    // Esc is the page's: the turn goes on, and the transcript holds nothing.
    press(&mut ui, &turn, KeyCode::Esc);
    assert!(!ui.footer_page_open());
    assert!(!turn.touched.get(), "the key reached the turn");
    let history = ui.pending_history.iter().map(Line::plain).collect::<String>();
    assert!(!history.contains("why?") && !history.contains("waits"), "{history}");
}

#[tokio::test]
async fn closing_the_page_ends_the_request() {
    let door = Arc::new(Notify::new());
    let mut ui = asked_during_a_turn(&door, false);
    tokio::task::yield_now().await;
    let asking = Arc::strong_count(&door);
    press(&mut ui, &Turn::default(), KeyCode::Esc);
    for _ in 0..1_000 {
        tokio::task::yield_now().await;
        if Arc::strong_count(&door) < asking {
            return;
        }
    }
    panic!("the request still runs behind a closed page");
}

#[tokio::test]
async fn a_side_answer_that_only_calls_a_tool_says_so() {
    let door = Arc::new(Notify::new());
    let mut ui = asked_during_a_turn(&door, true);
    door.notify_one();
    let said = answered(&mut ui).await;
    assert!(said.contains(strings::BTW_WANTED_TOOL), "{said}");
}

/// Without a question, and on a model whose own program holds the
/// conversation, `/btw` opens nothing and says why.
#[test]
fn a_side_question_that_cannot_be_asked_is_answered_in_a_line() {
    for (line, said) in [("btw", strings::BTW_USAGE), ("btw why?", strings::BTW_HELD_ELSEWHERE)] {
        let mut ui = test_ui();
        ui.turn_slash(line);
        assert!(ui.overlay.is_none(), "{line}");
        let rows: Vec<String> = ui.pending_history.iter().map(Line::plain).collect();
        assert!(words(&rows.join(" ")).contains(said), "{rows:?}");
    }
}
