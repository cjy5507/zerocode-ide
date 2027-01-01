//! A side question: asked about the conversation as the model last received
//! it, beside the turn that goes on, and answered to the screen alone.
//!
//! The turn holds the runtime, so what it last sent is kept where the screen
//! reads it. The question repeats that request message for message and adds
//! itself at the end: the provider reads the whole conversation from its
//! prompt cache. Nothing of it reaches the session.
//!
//! The words a person types while a tool runs are asked about the same way
//! ([`SentRequest::typed_beside`]): the turn reads them only when the tool has
//! ended. It is told then what they were answered ([`SentRequest::answered`]).

use std::fmt::Write as _;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::message_stream::{BlockIdGen, RenderBlock};
use crate::session::{ContentBlock, ConversationMessage, MessageRole};

use super::{
    ApiClient, ApiRequest, AssistantEvent, AsyncApiClient, ConversationRuntime, RuntimeError,
    SteeringQueue, ToolExecutor, DEFAULT_STREAMING_CHANNEL_CAPACITY,
};

/// What stands in front of the question. The tools stay in the request, as the
/// cache was written with them, so the model is told to leave them alone.
const ASKED_ASIDE: &str = "This is a side question from the user, beside the work above. Answer it in words, from what this conversation already holds. Do not call a tool and do not go on with the work.";

/// What stands in front of words typed while the last answer's calls run. The
/// model cannot end them, and a promise would read as if it had.
const TYPED_BESIDE: &str = "The user has typed the words at the end, and the calls of your last answer are still running. You will read the words again when those calls have ended, and only then can you act on them. So only talk now: answer a question in a few sentences; where the words ask for work or a change, say in one sentence that you will take it up when the calls have ended. Nothing you say here stops or changes what runs: never say or imply that it does. The user is shown under your answer which keys end it.";

/// What stands in front of such words and their answer where the turn reads them.
const ANSWERED_BESIDE: &str = "You have already answered the words below beside the work, while the calls above ran, and the user has read the answer. Do not answer them again. If that answer was wrong, correct it. If the words still ask for work or a change, do that now.";

/// How many characters of a running call's input a question holds, and how many
/// of the words an answer is told with: enough to know each by.
const INPUT_TOLD: usize = 400;
const WORDS_TOLD: usize = 200;

/// A request and the client it went out on.
#[derive(Clone)]
pub(super) struct Sent {
    client: Arc<dyn AsyncApiClient>,
    request: ApiRequest,
    /// The answer to it while its calls run, and since when they do.
    under_way: Option<(Instant, ConversationMessage)>,
}

/// Words answered while they waited for the turn, and the answer.
pub(super) struct Answered {
    words: Vec<String>,
    answer: String,
}

/// The last request a conversation sent, kept up to date while a turn runs
/// ([`ConversationRuntime::share_sent_request`]), and the words that wait for
/// that turn.
#[derive(Clone)]
pub struct SentRequest {
    last: Arc<Mutex<Sent>>,
    waiting: SteeringQueue,
    answered: Arc<Mutex<Vec<Answered>>>,
}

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
    /// The words end before the answer does: at the length limit, or declined.
    Cut,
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
        let Sent { client, mut request, .. } = lock(&self.last).clone();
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

    /// How long the calls of the last answer have run at `now`, while they do.
    #[must_use]
    pub fn calls_run_for(&self, now: Instant) -> Option<Duration> {
        lock(&self.last).under_way.as_ref().map(|(since, _)| now.saturating_duration_since(*since))
    }

    /// The `words` a person typed while the calls of the last answer run, asked
    /// about beside them. What the calls put out is not told: the turn has not
    /// read it yet, nor has its guard. `None` when no call runs at `now`, or
    /// none can be asked beside ([`NoSideQuestion::OneRequestAtATime`]).
    #[must_use]
    pub fn typed_beside(&self, words: &[String], now: Instant) -> Option<SideQuestion> {
        let (since, answer) = lock(&self.last).under_way.clone()?;
        let mut asked = format!(
            "{TYPED_BESIDE}\n\nYour last answer, whose calls have run for {} seconds and whose results you have not seen:",
            now.saturating_duration_since(since).as_secs()
        );
        for block in &answer.blocks {
            let _ = match block {
                ContentBlock::Text { text } => write!(asked, "\n{}", text.trim()),
                ContentBlock::ToolUse { name, input, .. } => write!(asked, "\n- {name} {}", head(input, INPUT_TOLD)),
                _ => Ok(()),
            };
        }
        for Answered { words, answer } in lock(&self.answered).iter() {
            let _ = write!(asked, "\n\nAnswered already beside these calls:\n{}\nYour answer:\n{answer}", words.join("\n"));
        }
        let _ = write!(asked, "\n\nThe words:\n{}", words.join("\n"));
        self.side_question(&asked, true).ok()
    }

    /// Keep the `answer` given to `words` for the request that carries them.
    /// False when the turn has read them meanwhile: it answers them itself, and
    /// this answer is nobody's.
    #[must_use]
    pub fn answered(&self, words: &[String], answer: &str) -> bool {
        // Under the lock the turn takes the words with.
        let waiting = lock(&self.waiting);
        let wait = words.iter().all(|words| waiting.contains(words));
        if wait {
            lock(&self.answered).push(Answered { words: words.to_vec(), answer: answer.to_string() });
        }
        wait
    }
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The first `most` characters of `text`, and a mark where more follows.
fn head(text: &str, most: usize) -> String {
    let mut chars = text.chars();
    let mut head: String = chars.by_ref().take(most).collect();
    if chars.next().is_some() {
        head.push('…');
    }
    head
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
        let events = events?;
        let wanted_tool = events
            .iter()
            .any(|event| matches!(event, AssistantEvent::ToolUse { .. }));
        let cut = events.iter().any(|event| {
            matches!(event, AssistantEvent::StopReason(reason)
                if super::is_truncation_stop_reason(reason) || super::fallback::is_refusal_stop_reason(reason))
        });
        Ok(match (wanted_tool, spoke) {
            (true, _) => SideAnswer::WantedTool,
            (false, true) if cut => SideAnswer::Cut,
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
        let last = Arc::new(Mutex::new(Sent { client, request, under_way: None }));
        self.last_sent = Arc::downgrade(&last);
        SentRequest { last, waiting: Arc::clone(&self.steering), answered: Arc::clone(&self.answered_beside) }
    }

    /// `request` is about to go out.
    pub(super) fn note_sent_request(&self, request: &ApiRequest) {
        if let (Some(last), Some(client)) = (self.last_sent.upgrade(), self.active_async_client()) {
            *lock(&last) = Sent { client: Arc::clone(client), request: request.clone(), under_way: None };
        }
    }

    /// The calls of `answer` are about to run; those of none do any more.
    pub(super) fn note_calls_under_way(&self, answer: Option<&ConversationMessage>) {
        if let Some(last) = self.last_sent.upgrade() {
            lock(&last).under_way = answer.map(|answer| (Instant::now(), answer.clone()));
        }
    }

    /// What was answered beside the turn, for the request that carries the words
    /// it was given to: they stand behind the last answer, folded in where a tool
    /// ended or sent again after a stop. An answer whose words do not is dropped,
    /// so none is told of a conversation that never held them.
    pub(super) fn answered_beside(&self) -> Option<String> {
        let answered = std::mem::take(&mut *lock(&self.answered_beside));
        let said_now = |words: &String| {
            let messages = self.session.messages.iter().rev();
            messages.take_while(|message| message.role != MessageRole::Assistant).any(|message| {
                message.blocks.iter().any(|block| matches!(block, ContentBlock::Text { text } if text.contains(words)))
            })
        };
        let mut told = String::new();
        for Answered { words, answer } in &answered {
            if words.iter().all(said_now) {
                let words: Vec<String> = words.iter().map(|words| head(words, WORDS_TOLD)).collect();
                let _ = write!(told, "\n\nThe words:\n{}\nYour answer:\n{answer}", words.join("\n"));
            }
        }
        (!told.is_empty()).then(|| format!("{ANSWERED_BESIDE}{told}"))
    }
}
