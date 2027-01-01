//! Words typed while a tool runs, asked about beside it: the turn itself reads
//! them only when the tool has ended ([`runtime::SentRequest::typed_beside`]).

use std::time::Duration;

use runtime::message_stream::types::BlockId;
use runtime::{SideAnswer, SideQuestion};
use tokio::sync::oneshot;

/// How long the words wait, and the tool runs, before the question goes out.
/// The turn answers for nothing where the tool ends sooner.
pub(super) const ASKED_AFTER: Duration = Duration::from_secs(5);

/// The answer's block on the screen. No turn counts this far.
pub(super) const ANSWER: BlockId = BlockId(u64::MAX);

/// The whole answer, once it is there. A request that failed gives none.
pub(super) type Asking = oneshot::Receiver<(SideAnswer, String)>;

/// Ask `question`. Dropping the answer to come ends the request.
pub(super) fn ask(question: SideQuestion) -> Asking {
    let (mut tell, asking) = oneshot::channel();
    tokio::spawn(async move {
        let mut said = String::new();
        let ended = tokio::select! {
            ended = question.answer(|words| said.push_str(words)) => ended,
            () = tell.closed() => return,
        };
        if let Ok(ended) = ended {
            let _ = tell.send((ended, said));
        }
    });
    asking
}
