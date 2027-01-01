//! `/btw`: a side question and its answer, on a footer page
//! ([`super::warnings::Viewer`]). The page is all there is of the two: closing
//! it ends a request that still runs, and the conversation never holds them.

use std::sync::{Arc, Mutex, PoisonError};

use runtime::{SideAnswer, SideQuestion};
use tokio::task::JoinHandle;

use super::ansi::Line;
use super::footer_hints::SEPARATOR;
use super::{markdown, strings};

/// A side question on screen and its answer as far as it came.
#[derive(Debug)]
pub(super) struct Aside {
    title: String,
    said: Arc<Mutex<String>>,
    asking: JoinHandle<()>,
}

impl Aside {
    pub(super) fn ask(question: &str, asked: SideQuestion) -> Self {
        let question = question.split_whitespace().collect::<Vec<_>>().join(" ");
        let said = Arc::new(Mutex::new(String::new()));
        let page = Arc::clone(&said);
        let asking = tokio::spawn(async move {
            let say = |words: &str| {
                page.lock().unwrap_or_else(PoisonError::into_inner).push_str(words);
            };
            match asked.answer(say).await {
                Ok(SideAnswer::Words | SideAnswer::Cut) => {}
                Ok(SideAnswer::NoWords) => say(strings::BTW_NO_WORDS),
                Ok(SideAnswer::WantedTool) => say(&format!("\n\n{}", strings::BTW_WANTED_TOOL)),
                Err(error) => say(&format!("\n\n{error}")),
            }
        });
        Self { title: format!("/btw{SEPARATOR}{question}"), said, asking }
    }

    pub(super) fn title(&self) -> &str {
        &self.title
    }

    /// How much of the answer has come, in bytes.
    pub(super) fn len(&self) -> usize {
        self.said.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    pub(super) fn is_answering(&self) -> bool {
        !self.asking.is_finished()
    }

    pub(super) fn lines(&self, width: usize) -> Vec<Line> {
        let said = self.said.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if said.is_empty() {
            return vec![Line::from_text(strings::BTW_ANSWERING)];
        }
        markdown::render_wrapped(&said, Some(width))
    }
}

impl Drop for Aside {
    fn drop(&mut self) {
        self.asking.abort();
    }
}
