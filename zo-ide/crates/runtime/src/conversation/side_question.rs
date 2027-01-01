//! A side question: asked about the conversation as the model last received
//! it, beside the turn that goes on, and answered to the screen alone.
//!
//! The turn holds the runtime, so what it last sent is kept where the screen
//! reads it. The question repeats that request message for message and adds
//! itself at the end: the provider reads the whole conversation from its
//! prompt cache. Nothing of it reaches the session.

use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::mpsc;

use crate::message_stream::{BlockIdGen, RenderBlock};
use crate::session::{ConversationMessage, MessageRole};

use super::{
    ApiClient, ApiRequest, AssistantEvent, AsyncApiClient, ConversationRuntime, RuntimeError,
    ToolExecutor, DEFAULT_STREAMING_CHANNEL_CAPACITY,
};

/// What stands in front of the question. The tools stay in the request, as the
/// cache was written with them, so the model is told to leave them alone.
const ASKED_ASIDE: &str = "This is a side question from the user, beside the work above. Answer it in words, from what this conversation already holds. Do not call a tool and do not go on with the work.";

/// A request and the client it went out on.
#[derive(Clone)]
pub(super) struct Sent {
    client: Arc<dyn AsyncApiClient>,
    request: ApiRequest,
}

/// The last request a conversation sent, kept up to date while a turn runs
/// ([`ConversationRuntime::share_sent_request`]).
#[derive(Clone)]
pub struct SentRequest(Arc<Mutex<Sent>>);

/// Why a side question cannot be asked now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoSideQuestion {
    /// Nothing has been said yet.
    NoConversation,
    /// The model answers one request at a time, and the turn has it.
    OneRequestAtATime,
}

/// How a side question's answer ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideAnswer {
    Words,
    /// The model called a tool, with or without words before it. Nothing ran.
    WantedTool,
    NoWords,
}

impl SentRequest {
    /// `question` put behind the last sent request.
    ///
    /// # Errors
    /// When there is no conversation to ask about, or a turn is running on a
    /// model that takes no second request.
    pub fn side_question(
        &self,
        question: &str,
        turn_running: bool,
    ) -> Result<SideQuestion, NoSideQuestion> {
        let Sent { client, mut request } =
            self.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if request.messages.iter().all(|message| message.role == MessageRole::System) {
            return Err(NoSideQuestion::NoConversation);
        }
        let client = match client.beside_turn() {
            Some(beside) => beside,
            None if turn_running => return Err(NoSideQuestion::OneRequestAtATime),
            None => client,
        };
        // `System` goes out in the wire's user role too, but the lowering looks
        // past it for the newest tool results: a long read stays whole, as the
        // turn sent it. Behind a `User` message it is cut down to history's view.
        Arc::make_mut(&mut request.messages).push(ConversationMessage {
            role: MessageRole::System,
            ..ConversationMessage::user_text(format!("{ASKED_ASIDE}\n\n{question}"))
        });
        Ok(SideQuestion { client, request })
    }
}

/// A side question ready to go out.
pub struct SideQuestion {
    client: Arc<dyn AsyncApiClient>,
    request: ApiRequest,
}

impl SideQuestion {
    /// Ask it, handing the answer's words to `said` as they come. Dropping the
    /// future ends the request.
    ///
    /// # Errors
    /// The provider's, when the request failed.
    pub async fn answer(self, mut said: impl FnMut(&str) + Send) -> Result<SideAnswer, RuntimeError> {
        let (render_tx, mut blocks) = mpsc::channel(DEFAULT_STREAMING_CHANNEL_CAPACITY);
        let mut spoke = false;
        let (events, ()) = tokio::join!(
            self.client.stream_async(self.request, render_tx, BlockIdGen::default().next()),
            async {
                while let Some(block) = blocks.recv().await {
                    if let RenderBlock::TextDelta { text, .. } = block {
                        spoke |= !text.trim().is_empty();
                        said(&text);
                    }
                }
            }
        );
        let wanted_tool = events?
            .iter()
            .any(|event| matches!(event, AssistantEvent::ToolUse { .. }));
        Ok(match (wanted_tool, spoke) {
            (true, _) => SideAnswer::WantedTool,
            (false, true) => SideAnswer::Words,
            (false, false) => SideAnswer::NoWords,
        })
    }
}

impl<C: ApiClient, T: ToolExecutor> ConversationRuntime<C, T> {
    /// The conversation as it stands, for a side question that would go out on
    /// `client`; every request a turn sends from now on takes its place. For
    /// as long as the caller keeps it: a runtime nobody asks keeps nothing.
    pub fn share_sent_request(&mut self, client: Arc<dyn AsyncApiClient>) -> SentRequest {
        self.join_answered_texts(&mut []);
        let request = self.assemble_request(Arc::from(Vec::new()), None);
        let sent = Arc::new(Mutex::new(Sent { client, request }));
        self.last_sent = Arc::downgrade(&sent);
        SentRequest(sent)
    }

    /// `request` is about to go out.
    pub(super) fn note_sent_request(&self, request: &ApiRequest) {
        if let (Some(last), Some(client)) = (self.last_sent.upgrade(), self.active_async_client()) {
            *last.lock().unwrap_or_else(PoisonError::into_inner) =
                Sent { client: Arc::clone(client), request: request.clone() };
        }
    }
}
