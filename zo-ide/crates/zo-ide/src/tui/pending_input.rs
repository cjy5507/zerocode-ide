//! Turn-time input queues and their Codex-style preview.
//!
//! Enter submits a steer to the running turn, while Tab queues a fresh
//! follow-up turn. Neither action is history yet: this module keeps the input
//! in the bottom pane until the runtime acknowledges the steer or the queued
//! turn actually starts.

use std::collections::VecDeque;
use std::time::Instant;

use super::ansi::{Line, Span, Style};
use super::beside::ASKED_AFTER;
use super::composer::{Composer, Submission};
use super::keymap::{KEY_BACKGROUND, KEY_ESC};
use super::strings;
use super::wrap::wrap_line;

const PREVIEW_LINE_LIMIT: usize = 3;

/// The key that pulls the last queued message back into the composer — the
/// preview's hint and the `?` card both name it.
pub use super::keymap::KEY_EDIT_QUEUED as EDIT_BINDING;

/// Words the running turn takes at its next boundary.
#[derive(Debug)]
struct Steer {
    text: String,
    beside: Beside,
}

/// Where such words stand with the answer they get beside a running tool
/// ([`super::beside`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Beside {
    /// Typed then, and not asked about.
    Typed(Instant),
    Asked,
    /// Asked about, and no answer came: they wait as before.
    Unanswered,
    /// In the conversation, with their answer.
    Answered,
}

/// Inputs which have not become committed user turns yet.
#[derive(Debug, Default)]
pub struct PendingInputs {
    pending_steers: VecDeque<Steer>,
    rejected_steers: VecDeque<String>,
    queued_messages: VecDeque<Submission>,
    submit_steers_after_interrupt: bool,
    /// Helpers of this session running in the background — the interrupt
    /// hint says they keep running.
    running_agents: usize,
    /// The command these words wait for can go on in the background.
    moves_to_background: bool,
}

impl PendingInputs {
    /// Recovery cannot discard queued instructions or race background helpers.
    #[must_use]
    pub fn recovery_is_busy(&self) -> bool {
        !self.pending_steers.is_empty() || !self.queued_messages.is_empty() || self.running_agents > 0
    }

    pub fn clear(&mut self) {
        self.pending_steers.clear();
        self.rejected_steers.clear();
        self.queued_messages.clear();
        self.submit_steers_after_interrupt = false;
    }

    pub fn push_steer(&mut self, text: String) {
        self.pending_steers.push_back(Steer { text, beside: Beside::Typed(Instant::now()) });
    }

    /// A runtime steering-echo block is the acknowledgement that this input
    /// crossed a model boundary and may now become history. True when it is
    /// history already, since it was answered beside the turn.
    pub fn acknowledge_steer(&mut self, text: &str) -> bool {
        let index = self.pending_steers.iter().position(|pending| pending.text == text);
        let taken = index.and_then(|index| self.pending_steers.remove(index));
        if self.pending_steers.is_empty() {
            self.submit_steers_after_interrupt = false;
        }
        taken.is_some_and(|steer| steer.beside == Beside::Answered)
    }

    /// The words to ask about at `now`: all not asked about yet, once the last
    /// of them has waited long enough.
    pub(super) fn ask_beside(&mut self, now: Instant) -> Vec<String> {
        let typed = self.pending_steers.iter().filter_map(|steer| match steer.beside {
            Beside::Typed(at) => Some(at),
            _ => None,
        });
        if typed.max().is_none_or(|last| now.saturating_duration_since(last) < ASKED_AFTER) {
            return Vec::new();
        }
        for steer in &mut self.pending_steers {
            if matches!(steer.beside, Beside::Typed(_)) {
                steer.beside = Beside::Asked;
            }
        }
        self.asked_beside()
    }

    /// The words asked about that the turn has not taken.
    pub(super) fn asked_beside(&self) -> Vec<String> {
        self.pending_steers
            .iter()
            .filter(|steer| steer.beside == Beside::Asked)
            .map(|steer| steer.text.clone())
            .collect()
    }

    /// The question about them is over.
    pub(super) fn end_beside(&mut self, answered: bool) {
        for steer in &mut self.pending_steers {
            if steer.beside == Beside::Asked {
                steer.beside = if answered { Beside::Answered } else { Beside::Unanswered };
            }
        }
    }

    #[must_use]
    pub fn has_pending_steers(&self) -> bool {
        !self.pending_steers.is_empty()
    }

    #[must_use]
    pub fn has_interrupted_steers(&self) -> bool {
        self.submit_steers_after_interrupt && !self.pending_steers.is_empty()
    }

    pub fn interrupt_and_submit_steers(&mut self) {
        self.submit_steers_after_interrupt = true;
    }

    /// Take the still-unacknowledged steers after an interrupt. An empty
    /// result means the runtime consumed them before cancellation won the
    /// race, so no fresh turn should be manufactured.
    pub fn take_interrupted_steers(&mut self) -> Option<Vec<String>> {
        if !std::mem::take(&mut self.submit_steers_after_interrupt) {
            return None;
        }
        let steers = self.pending_steers.drain(..).map(|steer| steer.text).collect::<Vec<_>>();
        (!steers.is_empty()).then_some(steers)
    }

    /// A turn can fail before core commits a submitted steer. Codex retries
    /// those before ordinary Tab-queued follow-ups on the next idle boundary.
    pub fn reject_unacknowledged_steers(&mut self) -> Vec<String> {
        let rejected = self.pending_steers.drain(..).map(|steer| steer.text).collect::<Vec<_>>();
        self.rejected_steers.extend(rejected.iter().cloned());
        rejected
    }

    pub fn push_queued(&mut self, submission: Submission) {
        self.queued_messages.push_back(submission);
    }

    /// How many helpers of this session are running now — the interrupt
    /// hint says what the interrupt does to them.
    pub fn set_running_agents(&mut self, running: usize) {
        self.running_agents = running;
    }

    /// Whether Ctrl+B sends the waiting words without ending the command.
    pub fn set_moves_to_background(&mut self, moves: bool) {
        self.moves_to_background = moves;
    }

    /// Restore the newest Tab-queued draft, replacing the current composer in
    /// the same way Codex's `edit_queued_message` binding does.
    pub fn edit_latest_queued(&mut self, composer: &mut Composer) -> bool {
        let Some(submission) = self.queued_messages.pop_back() else {
            return false;
        };
        composer.restore_submission(submission);
        true
    }

    /// Rejected steers are merged into one fresh turn, then ordinary queued
    /// messages drain FIFO one turn at a time.
    pub fn pop_next_turn(&mut self) -> Option<Submission> {
        if !self.rejected_steers.is_empty() {
            let text = self.rejected_steers.drain(..).collect::<Vec<_>>().join("\n\n");
            return Some(Submission {
                text,
                image_paths: Vec::new(),
            });
        }
        self.queued_messages.pop_front()
    }

    #[must_use]
    pub fn lines(&self, width: usize) -> Vec<Line> {
        if width < 4 || self.is_empty() {
            return Vec::new();
        }

        let mut lines = Vec::new();
        let mut waiting = self.pending_steers.iter().filter(|steer| steer.beside != Beside::Answered).peekable();
        if waiting.peek().is_some() {
            let asked = self.pending_steers.iter().any(|steer| steer.beside == Beside::Asked);
            push_header(
                &mut lines,
                width,
                if asked { strings::BESIDE_ANSWERING } else { "Messages to be submitted after next tool call" },
                Some(Interrupt {
                    binding: KEY_ESC,
                    agents_keep_running: self.running_agents > 0,
                    background: self.moves_to_background.then_some(KEY_BACKGROUND),
                }),
            );
            for steer in waiting {
                push_preview(&mut lines, &steer.text, width, false);
            }
        }

        if !self.rejected_steers.is_empty() {
            separate(&mut lines);
            push_header(
                &mut lines,
                width,
                "Messages to be submitted at end of turn",
                None,
            );
            for steer in &self.rejected_steers {
                push_preview(&mut lines, steer, width, false);
            }
        }

        if !self.queued_messages.is_empty() {
            separate(&mut lines);
            push_header(&mut lines, width, "Queued follow-up inputs", None);
            for message in &self.queued_messages {
                push_preview(&mut lines, &message.text, width, true);
            }
            lines.push(Line::new(vec![
                Span::dim("    "),
                Span::dim(EDIT_BINDING),
                Span::dim(" edit last queued message"),
            ]));
        }
        lines
    }

    fn is_empty(&self) -> bool {
        self.pending_steers.is_empty()
            && self.rejected_steers.is_empty()
            && self.queued_messages.is_empty()
    }
}

fn separate(lines: &mut Vec<Line>) {
    if !lines.is_empty() {
        lines.push(Line::empty());
    }
}

/// The interrupt a pending-steer header offers: its key, and whether helpers
/// run that it leaves running (t-11354 — Esc ends this turn, not them).
#[derive(Clone, Copy)]
struct Interrupt<'a> {
    binding: &'a str,
    agents_keep_running: bool,
    /// The key that sends the words and lets the command go on, where one
    /// runs that can.
    background: Option<&'a str>,
}

fn push_header(
    lines: &mut Vec<Line>,
    width: usize,
    title: &str,
    interrupt: Option<Interrupt<'_>>,
) {
    let mut spans = vec![Span::dim("• "), Span::raw(title)];
    if let Some(interrupt) = &interrupt {
        spans.push(Span::dim(" (press "));
        spans.push(Span::dim(interrupt.binding.to_string()));
        spans.push(Span::dim(if interrupt.agents_keep_running {
            " to interrupt and send immediately — agents keep running"
        } else {
            " to interrupt and send immediately"
        }));
        if let Some(key) = interrupt.background {
            spans.push(Span::dim(", "));
            spans.push(Span::dim(key.to_string()));
            spans.push(Span::dim(" to send while the command goes on"));
        }
        spans.push(Span::dim(")"));
    }
    let mut wrapped = wrap_line(
        &Line::new(spans),
        width,
        &Span::dim("  "),
    );
    for key in interrupt.iter().flat_map(|interrupt| [interrupt.binding].into_iter().chain(interrupt.background)) {
        isolate_hint_span(&mut wrapped, key);
    }
    lines.extend(wrapped);
}

fn isolate_hint_span(lines: &mut [Line], hint: &str) {
    for line in lines {
        let Some((index, start)) = line
            .spans
            .iter()
            .enumerate()
            .find_map(|(index, span)| span.text.find(hint).map(|start| (index, start)))
        else {
            continue;
        };
        let span = line.spans.remove(index);
        let end = start + hint.len();
        let mut replacement = Vec::with_capacity(3);
        if start > 0 {
            replacement.push(Span::new(span.text[..start].to_string(), span.style));
        }
        replacement.push(Span::new(hint.to_string(), span.style));
        if end < span.text.len() {
            replacement.push(Span::new(span.text[end..].to_string(), span.style));
        }
        line.spans.splice(index..index, replacement);
        return;
    }
}

fn push_preview(lines: &mut Vec<Line>, text: &str, width: usize, italic: bool) {
    let body_style = if italic {
        Style::new().dim().italic()
    } else {
        Style::new().dim()
    };
    let mut wrapped = Vec::new();
    for (index, source_line) in text.lines().take(PREVIEW_LINE_LIMIT + 1).enumerate() {
        let prefix = if index == 0 {
            Span::dim("  ↳ ")
        } else {
            Span::raw("    ")
        };
        wrapped.extend(wrap_line(
            &Line::new(vec![prefix, Span::new(source_line.to_string(), body_style)]),
            width,
            &Span::raw("    "),
        ));
    }
    let overflow = wrapped.len() > PREVIEW_LINE_LIMIT;
    lines.extend(wrapped.into_iter().take(PREVIEW_LINE_LIMIT));
    if overflow {
        lines.push(Line::new(vec![Span::new("    …", body_style)]));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::{strings, Beside, Line, PendingInputs, ASKED_AFTER, EDIT_BINDING, KEY_BACKGROUND, KEY_ESC};
    use crate::tui::composer::{Composer, Submission};

    fn plain(input: &PendingInputs, width: usize) -> Vec<String> {
        input.lines(width).iter().map(Line::plain).collect()
    }

    #[test]
    fn multiline_steer_is_limited_to_three_preview_lines() {
        let mut input = PendingInputs::default();
        input.push_steer("first\nsecond\nthird\nfourth".to_string());
        assert_eq!(
            plain(&input, 120),
            [
                "• Messages to be submitted after next tool call (press esc to interrupt and send immediately)",
                "  ↳ first",
                "    second",
                "    third",
                "    …",
            ]
        );
    }

    /// With helpers running, the header says what the interrupt does to them
    /// (t-11354): nothing — they keep running, and their results still come
    /// back. With none, the header is the captured one, byte for byte.
    #[test]
    fn the_interrupt_hint_says_running_agents_keep_going() {
        let mut input = PendingInputs::default();
        input.push_steer("현재 상황".to_string());
        input.set_running_agents(1);
        assert_eq!(
            plain(&input, 160),
            [
                "• Messages to be submitted after next tool call (press esc to interrupt and send immediately — agents keep running)",
                "  ↳ 현재 상황",
            ]
        );
        input.set_running_agents(0);
        assert_eq!(
            plain(&input, 160)[0],
            "• Messages to be submitted after next tool call (press esc to interrupt and send immediately)"
        );
    }

    /// A command that can go on in the background: the key that ends nothing
    /// stands behind the released words, each key is a span of its own, and the
    /// row is the released one again as soon as no such command runs.
    #[test]
    fn waiting_words_name_the_key_that_ends_no_command() {
        let mut input = PendingInputs::default();
        input.push_steer("이것도 봐 줘".to_string());
        let released = plain(&input, 200);
        input.set_moves_to_background(true);
        assert_eq!(
            plain(&input, 200),
            [
                "• Messages to be submitted after next tool call (press esc to interrupt and send immediately, ctrl+b to send while the command goes on)",
                "  ↳ 이것도 봐 줘",
            ]
        );
        for width in [200, 80, 40] {
            let lines = input.lines(width);
            for key in [KEY_BACKGROUND, KEY_ESC] {
                assert!(lines.iter().flat_map(|line| &line.spans).any(|span| span.text == key), "{key} at {width}");
            }
        }
        input.set_moves_to_background(false);
        assert_eq!(plain(&input, 200), released);
    }

    /// Words typed one after another are one question, asked once the last of
    /// them has waited, and the row over them says so for as long.
    #[test]
    fn waiting_words_are_asked_about_together_and_once() {
        let typed = Instant::now();
        let mut input = PendingInputs::default();
        for (words, at) in [("어디까지 됐어?", typed), ("얼마나 남았어?", typed + ASKED_AFTER)] {
            input.push_steer(words.to_string());
            input.pending_steers.back_mut().expect("the words").beside = Beside::Typed(at);
        }
        let waits = plain(&input, 200);
        assert!(input.ask_beside(typed + ASKED_AFTER).is_empty(), "the last has not waited");
        assert_eq!(plain(&input, 200), waits);

        let both = ["어디까지 됐어?", "얼마나 남았어?"];
        assert_eq!(input.ask_beside(typed + ASKED_AFTER * 2), both);
        assert_eq!(input.asked_beside(), both);
        let asked = plain(&input, 200);
        assert_eq!(asked[0], waits[0].replace("Messages to be submitted after next tool call", strings::BESIDE_ANSWERING));
        assert_eq!(asked[1..], waits[1..]);

        // No answer: they wait as before, and nobody asks again.
        input.end_beside(false);
        assert_eq!(plain(&input, 200), waits);
        assert!(input.ask_beside(typed + ASKED_AFTER * 100).is_empty());
        assert!(!input.acknowledge_steer(both[0]), "the turn's echo is what shows them");
    }

    /// Answered words stand in the conversation, so the preview drops them and
    /// the turn's echo draws nothing. They still wait for the turn: an
    /// interrupt sends them with the words typed since.
    #[test]
    fn answered_words_leave_the_preview_and_wait_on_for_the_turn() {
        let answered_then_typed = || {
            let mut input = PendingInputs::default();
            input.push_steer("어디까지 됐어?".to_string());
            assert_eq!(input.ask_beside(Instant::now() + ASKED_AFTER), ["어디까지 됐어?"]);
            input.push_steer("멈춰".to_string());
            input.end_beside(true);
            input
        };
        let mut input = answered_then_typed();
        assert_eq!(
            plain(&input, 120),
            [
                "• Messages to be submitted after next tool call (press esc to interrupt and send immediately)",
                "  ↳ 멈춰",
            ]
        );
        assert!(input.acknowledge_steer("어디까지 됐어?"));
        assert!(!input.acknowledge_steer("멈춰"));

        let mut input = answered_then_typed();
        input.interrupt_and_submit_steers();
        assert_eq!(input.take_interrupted_steers(), Some(vec!["어디까지 됐어?".to_string(), "멈춰".to_string()]));
    }

    #[test]
    fn queued_message_is_italic_and_advertises_edit_binding() {
        let mut input = PendingInputs::default();
        input.push_queued(Submission {
            text: "draft".to_string(),
            image_paths: Vec::new(),
        });
        let lines = input.lines(80);
        assert_eq!(
            lines.iter().map(Line::plain).collect::<Vec<_>>(),
            [
                "• Queued follow-up inputs",
                "  ↳ draft",
                "    ⌥ + ↑ edit last queued message",
            ]
        );
        assert!(lines[1].spans.last().is_some_and(|span| span.style.italic));
    }

    #[test]
    fn pending_input_hints_render_their_keys_as_spans() {
        let mut input = PendingInputs::default();
        input.push_steer("now".to_string());
        input.push_queued(Submission {
            text: "later".to_string(),
            image_paths: Vec::new(),
        });

        let lines = input.lines(100);

        assert!(lines.iter().flat_map(|line| &line.spans).any(|span| span.text == KEY_ESC));
        assert!(
            lines
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| span.text == EDIT_BINDING)
        );
    }

    #[test]
    fn alt_up_restores_the_latest_draft() {
        let mut input = PendingInputs::default();
        input.push_queued(Submission {
            text: "first".to_string(),
            image_paths: Vec::new(),
        });
        input.push_queued(Submission {
            text: "second".to_string(),
            image_paths: Vec::new(),
        });
        let mut composer = Composer::new();
        assert!(input.edit_latest_queued(&mut composer));
        assert_eq!(composer.text(), "second");
        assert_eq!(plain(&input, 80)[1], "  ↳ first");
    }

    #[test]
    fn interrupted_and_cancelled_steers_track_pending_queue_cleanly() {
        let mut input = PendingInputs::default();
        input.push_steer("steer one".to_string());
        assert!(!input.has_interrupted_steers());

        // Plain cancel moves unacknowledged steers to rejected_steers without arming Esc resubmit.
        let rejected = input.reject_unacknowledged_steers();
        assert_eq!(rejected, vec!["steer one".to_string()]);
        assert!(!input.has_pending_steers());
        assert!(!input.has_interrupted_steers());

        // Esc with pending steer arms interrupt_and_submit_steers().
        input.push_steer("steer two".to_string());
        input.interrupt_and_submit_steers();
        assert!(input.has_interrupted_steers());
        assert_eq!(input.take_interrupted_steers(), Some(vec!["steer two".to_string()]));
        assert!(!input.has_interrupted_steers());
    }
}
