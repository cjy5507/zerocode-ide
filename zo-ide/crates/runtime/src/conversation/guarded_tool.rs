//! The tool guards' seam (t-6348): a shell command handed to the command guard
//! right before it runs, and each text a tool hands back handed to the text
//! guard before the model reads it.
//!
//! The turn loop passes here from where a tool is dispatched and from the one
//! place every result is finalized, and hands in the tool's own output, taken
//! before any hook merged text into it. What comes back joins the model-facing
//! copy only: a guard that does not act leaves the result a runtime with no
//! seat hands back, to the byte.
//!
//! The text guard reads while the request that carries the text is already on
//! its way: the turn loop holds what the model answers until the guard has
//! spoken ([`AskedText`]), and an answer to a text it says something of is
//! dropped and asked for again behind the fence.

use std::sync::Arc;

use futures_util::stream::FuturesUnordered;
use futures_util::{FutureExt as _, StreamExt as _};
use tokio::task::JoinHandle;

use super::tool::ToldCall;
use super::{ApiClient, ConversationRuntime, ToolExecutor};
use crate::session::{ContentBlock, ConversationMessage};
use crate::tool_cancel::CANCELLED_TOOL_RESULT;
use crate::tool_guard::{
    command_with_cwd, guarded_output, task_line, text_ask, CommandAsk, CommandRan, TextAsk, TextGuard, SHELL_TOOL,
};

/// `output` with a seat's line after it, as a notice joins a result: a blank
/// line, then the line.
fn with_note(mut output: String, note: Option<String>) -> String {
    if let Some(note) = note {
        output.push_str("\n\n");
        output.push_str(&note);
    }
    output
}

/// A text that went into the conversation while the guard still read it.
pub(super) struct AskedText {
    tool_use_id: String,
    /// The tool's own output: what a fence goes around.
    pristine: String,
    /// The result as it stood when the guard was asked. What the guard says
    /// goes right behind it, in front of all that joined the result since.
    told: String,
    reading: JoinHandle<TextGuard>,
    said: Option<TextGuard>,
}

impl AskedText {
    /// What the guard says of it, waited for. Dropping the wait loses nothing.
    async fn heard(&mut self) -> &TextGuard {
        if self.said.is_none() {
            self.said = Some((&mut self.reading).await.unwrap_or_default());
        }
        self.said.get_or_insert_default()
    }

    /// Put what the guard said into the result. One rewritten since (an old
    /// result is cleared) no longer begins as it did: all of it is fenced.
    fn join(&self, guard: &TextGuard, messages: &mut [ConversationMessage]) {
        let result = messages.iter_mut().rev().flat_map(|message| &mut message.blocks).find_map(|block| match block {
            ContentBlock::ToolResult { tool_use_id, output, .. } if *tool_use_id == self.tool_use_id => Some(output),
            _ => None,
        });
        if let Some(output) = result {
            *output = match output.strip_prefix(&self.told) {
                Some(since) => guarded_output(self.told.clone(), &self.pristine, guard) + since,
                None => guarded_output(output.clone(), output, guard),
            };
        }
    }
}

/// Whether the guard says something of one of `asked`: at once when it does,
/// and no sooner than it has spoken of every one when it does not.
pub(super) async fn raised_on_one_of(asked: &mut [AskedText]) -> bool {
    let mut readings: FuturesUnordered<_> = asked.iter_mut().map(AskedText::heard).collect();
    while let Some(guard) = readings.next().await {
        if *guard != TextGuard::default() {
            return true;
        }
    }
    false
}

impl<C, T> ConversationRuntime<C, T> {
    /// Hand a shell command to the command guard, right before it runs. Never
    /// waits; a runtime with no seat, another tool, and a command today's rule
    /// proves read-only pay nothing here. A command the model sent through
    /// the wrapper is heard as one sent by name ([`ToldCall`]).
    pub(super) fn guard_command(&self, tool_use_id: &str, tool_name: &str, input: &str)
    where
        T: super::ToolExecutor,
    {
        let Some(seat) = self.tool_guard_seat.as_ref() else {
            return;
        };
        let told = ToldCall::of(tool_name, input);
        let Some((command, cwd)) = command_with_cwd(&told.name, &told.input, self.tool_executor.execution_cwd()) else {
            return;
        };
        seat.command(CommandAsk {
            attempt: self.attempt.clone(),
            owner: self.session.session_id.clone(),
            tool_use_id: tool_use_id.to_string(),
            command,
            cwd,
            task: task_line(&self.session.messages),
        });
    }

    /// What the text guard is handed for one tool's own `output`, with the
    /// output kept aside for the fence — `None` with no seat, for an error,
    /// and for a tool it does not read. Read before any hook merges text in.
    pub(super) fn text_guard_ask(
        &self,
        tool_use_id: &str,
        tool_name: &str,
        output: &str,
        is_error: bool,
    ) -> Option<(TextAsk, String)> {
        self.tool_guard_seat.as_ref()?;
        if is_error {
            return None;
        }
        text_ask(&self.attempt, tool_use_id, tool_name, output).map(|mut ask| {
            ask.owner.clone_from(&self.session.session_id);
            (ask, output.to_string())
        })
    }

    /// The model-facing `output` for the conversation: the text guard is handed
    /// the text, the command guard the facts of a shell call, whose line joins
    /// here. What the text guard says joins later ([`Self::join_answered_texts`]):
    /// the next request's answer is held for it. On the synchronous road, where
    /// no answer can be held, it is waited for here. A guard that does not act
    /// changes nothing.
    ///
    /// `&mut self` rather than `&self`, although nothing here is written: the
    /// future holds the borrow across the seat's await, and a shared borrow of
    /// a runtime is `Send` only when the runtime is `Sync`, which its hook
    /// reporter is not.
    pub(super) async fn guarded_result(
        &mut self,
        tool_use_id: &str,
        tool_name: &str,
        text: Option<(TextAsk, String)>,
        mut output: String,
        is_error: bool,
    ) -> String {
        let Some(seat) = self.tool_guard_seat.as_ref().map(Arc::clone) else {
            return output;
        };
        if let Some((ask, pristine)) = text {
            let reading = {
                let seat = Arc::clone(&seat);
                async move { seat.text(ask).await }
            };
            if self.async_api_client.is_some() {
                self.asked_texts.push(AskedText {
                    tool_use_id: tool_use_id.to_string(),
                    pristine,
                    told: output.clone(),
                    reading: tokio::spawn(reading),
                    said: None,
                });
            } else {
                output = guarded_output(output, &pristine, &reading.await);
            }
        }
        if tool_name == SHELL_TOOL {
            let ran = CommandRan {
                owner: self.session.session_id.clone(),
                tool_use_id: tool_use_id.to_string(),
                failed: is_error,
                cancelled: output.starts_with(CANCELLED_TOOL_RESULT),
            };
            output = with_note(output, seat.command_ran(ran).await);
        }
        output
    }
}

impl<C: ApiClient, T: ToolExecutor> ConversationRuntime<C, T> {
    /// Put what the text guard has said by now into the conversation, its file
    /// and the turn's own `copies`. Never waits: a text it still reads stays
    /// asked.
    pub(super) fn join_answered_texts(&mut self, copies: &mut [ConversationMessage]) {
        let mut joined = false;
        self.asked_texts.retain_mut(|text| {
            let Some(guard) = text.heard().now_or_never().cloned() else {
                return true;
            };
            if guard != TextGuard::default() {
                text.join(&guard, Arc::make_mut(&mut self.session.messages).as_mut_slice());
                text.join(&guard, copies);
                joined = true;
            }
            false
        });
        if joined {
            self.publish_folded_tail();
        }
    }

    /// The same once the guard has spoken of every text: for a turn that ends
    /// without another request to hold.
    pub(super) async fn join_asked_texts(&mut self, copies: &mut [ConversationMessage]) {
        for text in &mut self.asked_texts {
            text.heard().await;
        }
        self.join_answered_texts(copies);
    }

    /// Hold this runtime's next answer for the texts the guard still reads for
    /// `previous`, whose conversation goes on here.
    pub fn take_asked_texts(&mut self, previous: &mut Self) {
        self.asked_texts.append(&mut previous.asked_texts);
    }
}
