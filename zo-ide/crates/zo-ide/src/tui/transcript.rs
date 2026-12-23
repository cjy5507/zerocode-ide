//! Ctrl+T — the session transcript, unfolded.
//!
//! Native scrollback already carries what the screen showed. This carries what
//! it did **not**: a compact tool row leaves its result here, and
//! compaction evicts whole turns out of the window
//! entirely. Neither is reachable by scrolling the terminal. `session_recall`
//! is the model's door back to those originals; this is the person's.
//!
//! Codex binds its transcript overlay to Ctrl+T and keeps it available during a
//! task (`is_open_key`); a long autonomous run is exactly when someone wants
//! to read what a tool actually printed twenty minutes ago without stopping the
//! turn.
//!
//! The source is [`ReplayItem`] — the same vocabulary `/resume` replays a
//! previous conversation from, so the overlay and the replay can never disagree
//! about what the session contained.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use runtime::message_stream::AgentResultStatus;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::ansi::{Hyperlink, Line, Span, Style};
use super::cells::{prefixed, Prefix};
use super::markdown;
use super::palette;
use super::strings::TOOL_CALL_INTERRUPTED;
use super::tools::ToolOutcomeKind;
use super::wrap::wrap_line;
use crate::session::plain_session::ReplayItem;

/// Rows the overlay spends on chrome — two blanks, title, note, blank, blank,
/// footer. Mirrors `Picker`'s budget so both overlays sit the same on screen.
const CHROME: usize = 7;

/// What a key did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The overlay consumed it.
    Handled,
    /// Close and give the key back to nobody.
    Close,
}

/// One item in the live Ctrl+T transcript store.
#[derive(Debug, Clone)]
pub(crate) enum Entry {
    Replay(ReplayItem),
    Reasoning(String),
    Diff(runtime::message_stream::DiffView),
}

impl Entry {
    pub(super) fn retained_bytes(&self) -> usize {
        match self {
            Self::Replay(item) => item_bytes(item),
            Self::Reasoning(text) => text.len(),
            Self::Diff(view) => view.hunks.iter().flat_map(|hunk| &hunk.lines).map(|line| line.text.len()).sum(),
        }
    }
}

/// 한 항목이 쥔 본문 바이트 — 트랜스크립트 예산이 세는 값.
pub(super) fn item_bytes(item: &ReplayItem) -> usize {
    match item {
        ReplayItem::User(text) | ReplayItem::Assistant(text) => text.len(),
        ReplayItem::AgentResult { label, summary, body, .. } => label.len() + body.len() + summary.as_ref().map_or(0, String::len),
        ReplayItem::ToolCall {
            name,
            input,
            output,
            ..
        } => name.len() + input.len() + output.as_ref().map_or(0, String::len),
    }
}

/// The transcript overlay: a pager over pre-rendered lines.
#[derive(Debug)]
pub(crate) struct Transcript {
    title: &'static str,
    /// A second click on the same group closes this page.
    details: Option<Hyperlink>,
    /// Source items retained so a terminal resize can rebuild every wrap.
    items: Arc<Vec<Entry>>,
    recent: Arc<Vec<Entry>>,
    /// Every line of the session, already wrapped to the width it was built at.
    lines: Vec<Line>,
    /// Width used to build `lines`.
    width: usize,
    /// Index of the first visible line.
    offset: usize,
    /// Rows the last render could show — pages move by this, and it is only
    /// known at render time, so it is remembered rather than guessed.
    page: usize,
    /// What is looked for. An entry is matched on its unwrapped source, so a
    /// narrow terminal cannot hide a match.
    query: String,
    finding: bool,
    /// The rendered lines that show the query, in order; a matching entry none
    /// of whose lines does — the wrap split the words — gives its first line.
    /// A saved page counts only its first entry, the record asked for.
    matches: Vec<usize>,
    selected_match: Option<usize>,
    entry_lines: Vec<usize>,
    turn_lines: Vec<usize>,
    source: Option<PathBuf>,
    source_index: Option<Arc<super::transcript_source::Index>>,
    source_job: Option<super::transcript_source::Job>,
    source_due: Option<Instant>,
    source_at: Option<usize>,
    source_next: usize,
    source_match: Option<usize>,
    /// The page on its way was asked for by `N`: it lands on its last match.
    source_from_end: bool,
    source_note: Option<String>,
    pending_turn: Option<bool>,
}

impl Transcript {
    /// Build from the session's replay items at `width` columns.
    #[cfg(test)]
    pub(crate) fn new(items: &[ReplayItem], width: usize) -> Self {
        let items = items.iter().cloned().map(Entry::Replay).collect::<Vec<_>>();
        Self::from_entries(&items, width)
    }

    /// Build from the TUI's live transcript store, including reasoning-only
    /// entries that are not replayable assistant turns.
    #[cfg(test)]
    pub(crate) fn from_entries(items: &[Entry], width: usize) -> Self {
        Self::from_shared_entries(Arc::new(items.to_vec()), width)
    }

    /// Keep the live store's snapshot. The first later write detaches the
    /// writer, so incoming work cannot move the reader's search or scroll.
    pub(crate) fn from_shared_entries(items: Arc<Vec<Entry>>, width: usize) -> Self {
        let width = width.max(8);
        let (lines, entry_lines, turn_lines) = render_items(&items, width);
        let mut transcript = Self {
            title: "Transcript",
            details: None,
            recent: Arc::clone(&items),
            items,
            lines,
            width,
            offset: 0,
            page: 1,
            query: String::new(),
            finding: false,
            matches: Vec::new(),
            selected_match: None,
            entry_lines,
            turn_lines,
            source: None,
            source_index: None,
            source_job: None,
            source_due: None,
            source_at: None,
            source_next: 0,
            source_match: None,
            source_from_end: false,
            source_note: None,
            pending_turn: None,
        };
        // Open at the end. The interesting part of a long run is what just
        // happened, and codex's transcript opens on the tail for the same
        // reason.
        transcript.offset = usize::MAX;
        transcript
    }

    /// A clicked group starts at its first command, even when a later
    /// result fills the entire page. Search stays within that group.
    pub(super) fn tool_details(items: Vec<Entry>, width: usize, id: &str) -> Self {
        let mut view = Self::from_shared_entries(Arc::new(items), width).with_title("▾ Tool details");
        view.details = Hyperlink::run_row(id);
        view.offset = 0;
        view
    }

    pub(super) fn shows_details(&self, id: &str) -> bool {
        self.details.as_ref().and_then(|link| link.as_str().strip_prefix(zerocode_core::run_link::SCHEME)) == Some(id)
    }

    pub(crate) fn with_title(mut self, title: &'static str) -> Self { self.title = title; self }

    /// Open on the latest turn that used a tool. Put a failed tool in view
    /// before a later unrelated success while retaining the complete evidence.
    pub(crate) fn focus_result(&mut self) {
        self.title = "Execution result";
        let Some(last) = self.items.iter().rposition(|entry| matches!(entry, Entry::Replay(ReplayItem::ToolCall { .. }))) else { return };
        let start = self.items[..last].iter().rposition(|entry| matches!(entry, Entry::Replay(ReplayItem::User(_)))).unwrap_or(0);
        let evidence = self.items[start..=last].iter().rposition(|entry| {
            matches!(entry, Entry::Replay(ReplayItem::ToolCall { is_error: true, .. }))
        }).map_or(last, |at| start + at);
        if let Some(&line) = self.entry_lines.get(evidence) { self.offset = line; }
    }

    pub(crate) fn find(&mut self, query: &str) {
        self.query = query.to_string();
        self.finding = query.is_empty();
        self.find_matches();
    }

    pub(crate) fn paste(&mut self, text: &str) {
        if self.finding { self.query.push_str(text); self.find_matches(); }
    }

    pub(crate) fn with_source(mut self, path: Option<PathBuf>) -> Self {
        if let Some(path) = &path {
            self.source_job = Some(super::transcript_source::Job::scan(path.clone(), String::new()));
        }
        self.source = path;
        self
    }

    pub(crate) fn needs_poll(&self) -> bool {
        self.source_job.is_some() || self.source_due.is_some()
    }

    fn load_source_page(&mut self, start: usize) {
        if let Some(index) = &self.source_index {
            self.source_job = Some(super::transcript_source::Job::page(Arc::clone(index), start, self.query.clone()));
            self.source_note = None;
            self.source_from_end = false;
        }
    }

    fn poll_source(&mut self) {
        use super::transcript_source::{Job, Reply};
        if self.source_due.is_some_and(|due| Instant::now() >= due) {
            self.source_due = None;
            if let Some(path) = &self.source {
                self.source_job = Some(Job::scan(path.clone(), self.query.clone()));
            }
        }
        let Some(result) = self.source_job.as_ref().and_then(Job::poll) else { return; };
        self.source_job = None;
        match result {
            Err(error) => self.source_note = Some(error),
            Ok(Reply::Index(index)) => {
                let last = index.matches.len().checked_sub(1);
                self.source_index = Some(Arc::clone(&index));
                if let Some(previous) = self.pending_turn.take() {
                    self.next_turn(previous);
                } else if let Some(at) = last {
                    self.source_match = Some(at);
                    self.load_source_page(index.matches[at]);
                }
            }
            Ok(Reply::Page { entries, start, next }) => {
                self.items = Arc::new(entries);
                self.source_at = Some(start);
                self.source_next = next;
                (self.lines, self.entry_lines, self.turn_lines) = render_items(&self.items, self.width);
                self.offset = 0;
                self.find_local_matches();
                if std::mem::take(&mut self.source_from_end) {
                    self.selected_match = self.matches.len().checked_sub(1);
                    self.reveal_match();
                }
            }
        }
    }

    fn scroll_to(&mut self, target: usize, visible: usize) {
        self.offset = target.min(self.lines.len().saturating_sub(visible));
    }

    pub(crate) fn key(&mut self, key: KeyEvent) -> Outcome {
        let page = self.page.max(1);
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        if is_open_key(&key) {
            return Outcome::Close;
        }
        if control && matches!(key.code, KeyCode::Char('f' | 'F')) {
            self.finding = true;
            return Outcome::Handled;
        }
        if self.finding {
            match key.code {
                KeyCode::Esc | KeyCode::Enter => self.finding = false,
                KeyCode::Backspace => {
                    self.query.pop();
                    self.find_matches();
                }
                KeyCode::Char(ch) if !control && !key.modifiers.contains(KeyModifiers::ALT) => {
                    self.query.push(ch);
                    self.find_matches();
                }
                _ => {}
            }
            return Outcome::Handled;
        }
        match key.code {
            // Three ways out, all of them codex's: the binding that opened
            // it, the universal Esc, and the pager `q`.
            KeyCode::Esc | KeyCode::Char('q') => return Outcome::Close,
            KeyCode::Char('t' | 'T') if control => return Outcome::Close,
            KeyCode::Up | KeyCode::Char('k') => {
                self.offset = self.offset.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let next = self.offset.saturating_add(1);
                self.scroll_to(next, page);
            }
            KeyCode::PageUp | KeyCode::Char('b') => {
                if self.offset == 0 && self.source_at.is_some_and(|at| at > 0) {
                    self.load_source_page(self.source_at.unwrap_or(0).saturating_sub(32));
                } else { self.offset = self.offset.saturating_sub(page); }
            }
            KeyCode::PageDown | KeyCode::Char(' ' | 'f') => {
                if self.source_at.is_some() && self.offset >= self.lines.len().saturating_sub(page)
                    && self.source_index.as_ref().is_some_and(|index| self.source_next < index.len()) {
                    self.load_source_page(self.source_next);
                } else {
                    let next = self.offset.saturating_add(page);
                    self.scroll_to(next, page);
                }
            }
            KeyCode::Home | KeyCode::Char('g') => self.offset = 0,
            KeyCode::End | KeyCode::Char('G') => self.scroll_to(usize::MAX, page),
            KeyCode::Char('/') => self.finding = true,
            KeyCode::Char('n') => self.next_match(false),
            KeyCode::Char('N') => self.next_match(true),
            KeyCode::Char('[' | '{') => self.next_turn(true),
            KeyCode::Char(']' | '}') => self.next_turn(false),
            _ => {}
        }
        Outcome::Handled
    }

    fn find_matches(&mut self) {
        self.source_job = None;
        self.source_index = None;
        self.source_at = None;
        self.source_match = None;
        self.source_note = None;
        if !Arc::ptr_eq(&self.items, &self.recent) {
            self.items = Arc::clone(&self.recent);
            (self.lines, self.entry_lines, self.turn_lines) = render_items(&self.items, self.width);
        }
        if self.source.is_some() {
            self.source_due = Some(Instant::now() + Duration::from_millis(150));
        }
        self.find_local_matches();
    }

    fn find_local_matches(&mut self) {
        self.matches = self.matching_lines();
        self.selected_match = (!self.matches.is_empty()).then_some(0);
        self.reveal_match();
    }

    fn matching_lines(&self) -> Vec<usize> {
        let needle = self.query.to_lowercase();
        let mut matches = Vec::new();
        if needle.is_empty() {
            return matches;
        }
        // The records after a saved page's first one are context, and each has a turn of its own.
        let searched = if self.source_at.is_some() { 1 } else { self.items.len() };
        for (index, item) in self.items.iter().take(searched).enumerate() {
            if !entry_matches(item, &needle) {
                continue;
            }
            let found = matches.len();
            matches.extend(self.entry_rows(index).filter(|&at| self.lines[at].plain().to_lowercase().contains(&needle)));
            if matches.len() == found {
                matches.push(self.entry_lines[index]);
            }
        }
        matches
    }

    /// The lines the entry at `index` was rendered to.
    fn entry_rows(&self, index: usize) -> std::ops::Range<usize> {
        self.entry_lines[index]..self.entry_lines.get(index + 1).copied().unwrap_or(self.lines.len())
    }

    fn selected_line(&self) -> Option<usize> {
        self.selected_match.and_then(|at| self.matches.get(at)).copied()
    }

    fn reveal_match(&mut self) {
        let Some(line) = self.selected_line() else { return; };
        self.scroll_to(line, self.page);
    }

    /// `n`, or `N` when `previous`: the next matching line. Past a saved
    /// record's last one `n` goes on to the next matching record, and before
    /// its first one `N` goes back to the previous record's last.
    fn next_match(&mut self, previous: bool) {
        // A page on its way is where the last press goes: a second press must not step past it.
        if self.source_index.is_some() && self.source_job.is_some() {
            return;
        }
        let last = self.matches.len().checked_sub(1);
        let at = self.selected_match.unwrap_or(0);
        if last.is_none_or(|last| if previous { at == 0 } else { at >= last }) {
            if let Some(index) = self.source_index.as_ref().filter(|index| !index.matches.is_empty()) {
                let from = self.source_match.unwrap_or(0);
                let next = if previous { (from + index.matches.len() - 1) % index.matches.len() } else { (from + 1) % index.matches.len() };
                let record = index.matches[next];
                self.source_match = Some(next);
                // The record already on screen is stepped round, not read again.
                if self.source_at != Some(record) {
                    self.load_source_page(record);
                    self.source_from_end = previous;
                    return;
                }
            }
        }
        let Some(last) = last else { return; };
        self.selected_match = Some(match (previous, at) {
            (true, 0) => last,
            (true, _) => at - 1,
            (false, _) if at >= last => 0,
            (false, _) => at + 1,
        });
        self.reveal_match();
    }

    fn next_turn(&mut self, previous: bool) {
        if let Some(index) = &self.source_index {
            let from = self.source_at.unwrap_or(index.len());
            let found = if previous { index.turns.iter().rev().find(|&&at| at < from) } else { index.turns.iter().find(|&&at| at > from) };
            if let Some(&at) = found { self.load_source_page(at); }
            return;
        }
        if self.source_job.is_some() { self.pending_turn = Some(previous); }
        let at = self.offset.min(self.lines.len().saturating_sub(self.page));
        let target = if previous {
            self.turn_lines.iter().rev().find(|&&line| line < at)
        } else {
            self.turn_lines.iter().find(|&&line| line > at)
        };
        if let Some(&line) = target { self.scroll_to(line, self.page); }
    }

    /// Render into at most `max_rows` rows.
    ///
    /// Takes `&mut self` because the window size is what a page key moves by
    /// and only the renderer knows it — remembering it here is what keeps
    /// `PageDown` honest after a resize.
    pub(crate) fn lines(&mut self, width: usize, max_rows: usize) -> Vec<Line> {
        self.poll_source();
        self.rewrap(width);
        let visible = max_rows.saturating_sub(CHROME).max(1);
        self.page = visible;
        // Clamp now: the offset may have been parked past the end by `new`
        // (open at the tail) or by a resize that grew the window.
        self.offset = self.offset.min(self.lines.len().saturating_sub(visible));

        let mut out = vec![Line::empty(), Line::empty()];
        out.push(
            Line::new(vec![
                Span::raw("  "),
                Span::new(
                    self.title,
                    Style::new().bold().fg(palette::COMMAND_TOKEN),
                ).linked(self.details.clone()),
            ])
            .truncated(width),
        );
        let last = (self.offset + visible).min(self.lines.len());
        out.push(
            Line::new(vec![
                Span::raw("  "),
                Span::dim(if let Some(note) = &self.source_note {
                    note.clone()
                } else if self.needs_poll() {
                    format!("/{} · reading saved history…", self.query)
                } else if let Some(index) = &self.source_index {
                    if self.finding || !self.query.is_empty() {
                        let line = self.selected_match.filter(|_| self.source_at.is_some() && self.matches.len() > 1)
                            .map_or_else(String::new, |at| format!(" · line {}/{}", at + 1, self.matches.len()));
                        format!("/{}{} · {}/{} saved matches{line}{}", self.query, if self.finding { "▏" } else { "" },
                            self.source_match.map_or(0, |at| at + 1), index.matches.len(), if index.limited { " · some records skipped" } else { "" })
                    } else {
                        format!("Saved history · {} turns · [/] navigate{}", index.turns.len(), if index.limited { " · some records skipped" } else { "" })
                    }
                } else if self.finding || !self.query.is_empty() {
                    format!("/{}{} · {}/{} matches", self.query, if self.finding { "▏" } else { "" },
                        self.selected_match.map_or(0, |at| at + 1), self.matches.len())
                } else { format!(
                    "{}-{} of {} lines · tool output is unfolded here",
                    self.offset + 1,
                    last,
                    self.lines.len()
                ) }),
            ])
            .truncated(width),
        );
        out.push(Line::empty());
        // Near the end the view cannot scroll further, so the row itself says which one matched.
        let marked = self.selected_line();
        for (at, line) in self.lines.iter().enumerate().skip(self.offset).take(visible) {
            let line = line.clone();
            let line = if marked == Some(at) { line.patched(Style::new().reversed()) } else { line };
            out.push(line.truncated(width));
        }
        // Pad so the footer sits at the bottom even on a short transcript —
        // a footer that floats up mid-screen reads as a torn frame.
        for _ in out.len()..(max_rows.saturating_sub(2)) {
            out.push(Line::empty());
        }
        out.push(Line::empty());
        out.push(
            Line::new(vec![
                Span::raw("  "),
                Span::dim(if self.finding {
                    "type to find · enter/esc finish · ctrl+t close"
                } else if self.details.is_some() {
                    "esc close · ↑↓ scroll · / find · n/N matches"
                } else {
                    "/ find · n/N matches · [/] turns · ↑↓ scroll · ctrl+t/esc close"
                }),
            ])
            .truncated(width),
        );
        out
    }

    fn rewrap(&mut self, width: usize) {
        let width = width.max(8);
        if width == self.width {
            return;
        }
        let was_at_tail = self.offset == usize::MAX
            || self.offset >= self.lines.len().saturating_sub(self.page.max(1));
        // The selected match is held as its entry and its place there: the new wrap
        // changes how many lines every entry gives.
        let held = self.selected_match.zip(self.selected_line()).map(|(at, line)| {
            let entry = self.entry_lines.partition_point(|&start| start <= line).saturating_sub(1);
            (entry, at - self.matches.partition_point(|&other| other < self.entry_lines[entry]))
        });
        (self.lines, self.entry_lines, self.turn_lines) = render_items(&self.items, width);
        self.width = width;
        self.matches = self.matching_lines();
        self.selected_match = held.and_then(|(entry, ordinal)| {
            let rows = self.entry_rows(entry);
            let first = self.matches.partition_point(|&at| at < rows.start);
            let count = self.matches[first..].partition_point(|&at| at < rows.end);
            count.checked_sub(1).map(|last| first + ordinal.min(last))
        });
        if self.selected_match.is_some() {
            self.reveal_match();
        } else if was_at_tail {
            self.offset = usize::MAX;
        }
    }
}

/// Codex's fixed transcript binding (`ctrl+t`), available during a task.
pub(crate) fn is_open_key(key: &KeyEvent) -> bool {
    use super::keymap::{match_shortcut, Action};
    match_shortcut(key, false, false) == Some(Action::OpenTranscript)
}

/// One replay item to wrapped lines, marked the way the live cell marks it so
/// the overlay reads as the same session and not as a second UI.
fn render_item(item: &Entry, width: usize, out: &mut Vec<Line>) {
    match item {
        Entry::Diff(view) => {
            out.push(Line::new(vec![Span::bold(view.new_path.as_deref().or(view.old_path.as_deref()).unwrap_or("Recorded change"))]).truncated(width));
            out.extend(super::diff::hunk_lines(view, width));
        }
        Entry::Replay(ReplayItem::User(text)) => {
            let start = out.len();
            push_body(
                out,
                Span::new(super::style::glyphs().user, palette::user_marker()),
                text,
                width,
                Style::new(),
            );
            let style = super::cells::user_message_style();
            for line in &mut out[start..] {
                line.style = style;
            }
        }
        Entry::Replay(ReplayItem::Assistant(text)) => {
            push_body(
                out,
                Span::new(super::style::glyphs().answer, palette::cell_marker()),
                text,
                width,
                Style::new(),
            );
        }
        Entry::Replay(ReplayItem::AgentResult {
            label,
            status,
            summary,
            body,
        }) => {
            let head = super::tools::agent_result_header(
                label,
                matches!(status, AgentResultStatus::Completed),
                summary.as_deref(),
            );
            out.extend(wrap_line(&head, width, &Span::raw("  ")));
            let body = super::tools::strip_agent_result_harness(body);
            if !body.trim().is_empty() {
                // Ctrl+T is the unfolded transcript, so keep the complete
                // report here; only the compact history card spends a tail
                // budget. The host-only wrappers stay hidden in both views.
                push_body(out, Span::dim(super::style::glyphs().result_first), body, width, Style::new());
            }
        }
        Entry::Reasoning(text) => {
            let style = Style::new().dim().italic();
            let lines = markdown::render(text)
                .into_iter()
                .map(|line| line.patched(style))
                .collect::<Vec<_>>();
            out.extend(prefixed(&lines, width, &Prefix::bullet(), true));
        }
        Entry::Replay(ReplayItem::ToolCall {
            name,
            input,
            output,
            is_error, outcome,
        }) => {
            let glyphs = super::style::glyphs();
            // The command can be longer than its compact preview, including
            // a multi-line script. The transcript is where it must fit.
            let mut args = input.lines().map(crate::util::ansi::sanitize_inline);
            let head = Line::new(vec![
                Span::new(glyphs.answer, palette::cell_marker()),
                Span::bold(crate::util::ansi::sanitize_inline(name)),
                Span::dim(format!(" {}", args.next().unwrap_or_default())),
            ]);
            let indent = Span::raw("  ");
            out.extend(wrap_line(&head, width, &indent));
            for line in args {
                let row = Line::new(vec![indent.clone(), Span::dim(line)]);
                out.extend(wrap_line(&row, width, &indent));
            }
            // The reason this overlay exists: the committed cell folds this
            // body away, so print it whole.
            let (kind, body) = match output {
                Some(body) => (outcome.unwrap_or_else(|| ToolOutcomeKind::from_stored(name, body, *is_error, false)), body.as_str()),
                None => (ToolOutcomeKind::Interrupted, TOOL_CALL_INTERRUPTED),
            };
            let warn = Style::new().fg(palette::NOTICE_WARN);
            let (label, style) = match kind {
                ToolOutcomeKind::NotRun => ("not run ", warn),
                // The fallback message already names the outcome.
                ToolOutcomeKind::Interrupted if body == TOOL_CALL_INTERRUPTED => ("", warn),
                ToolOutcomeKind::Interrupted => ("interrupted ", warn),
                ToolOutcomeKind::Failed => ("error ", Style::new().fg(palette::TOOL_FAIL)),
                ToolOutcomeKind::Succeeded => ("", Style::new().dim()),
            };
            let marker = Span::new(format!("{}{label}", glyphs.result_first), style);
            let visible = runtime::live_output::sanitize_live_output(body);
            push_body(out, marker, &visible, width, Style::new().dim());
        }
    }
    out.push(Line::empty());
}

fn entry_matches(item: &Entry, needle: &str) -> bool {
    let has = |text: &str| text.to_lowercase().contains(needle);
    match item {
        Entry::Diff(view) => view.old_path.as_deref().is_some_and(has) || view.new_path.as_deref().is_some_and(has)
            || view.hunks.iter().flat_map(|hunk| &hunk.lines).any(|line| has(&line.text)),
        Entry::Reasoning(text) | Entry::Replay(ReplayItem::User(text) | ReplayItem::Assistant(text)) => has(text),
        Entry::Replay(ReplayItem::ToolCall { name, input, output, .. }) => has(name) || has(input) || output.as_deref().is_some_and(has),
        Entry::Replay(ReplayItem::AgentResult { label, summary, body, .. }) => has(label) || summary.as_deref().is_some_and(has) || has(body),
    }
}

fn render_items(items: &[Entry], width: usize) -> (Vec<Line>, Vec<usize>, Vec<usize>) {
    let mut lines = Vec::new();
    let mut entries = Vec::with_capacity(items.len());
    let mut turns = Vec::new();
    for item in items {
        entries.push(lines.len());
        if matches!(item, Entry::Replay(ReplayItem::User(_))) { turns.push(lines.len()); }
        render_item(item, width, &mut lines);
    }
    if lines.is_empty() {
        lines.push(Line::new(vec![Span::dim("This session has no turns yet.")]));
    }
    (lines, entries, turns)
}

/// A block of text under one marker: the marker leads the first line, the rest
/// hang under it.
fn push_body(out: &mut Vec<Line>, marker: Span, text: &str, width: usize, style: Style) {
    let indent = Span::raw(" ".repeat(marker.text.chars().count()));
    let mut first = true;
    for source in text.lines() {
        let line = if first {
            first = false;
            Line::new(vec![marker.clone(), Span::new(source.to_string(), style)])
        } else {
            Line::new(vec![
                indent.clone(),
                Span::new(source.to_string(), style),
            ])
        };
        out.extend(wrap_line(&line, width, &indent));
    }
    if first {
        // Empty body — still show the marker, or a tool that printed nothing
        // silently disappears from the transcript.
        out.push(Line::new(vec![marker]));
    }
}

#[cfg(test)]
mod tests {
    use super::{is_open_key, Entry, Outcome, Transcript};
    use crate::session::plain_session::ReplayItem;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(ch: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
    }

    #[test]
    fn search_reaches_tool_output_and_survives_a_narrow_rewrap() {
        let mut transcript = Transcript::new(&[
            ReplayItem::User("검사해 줘".into()),
            tool("first_byte_after_restore ... ok"),
            tool("other FIRST_BYTE result"),
        ], 60);
        transcript.lines(60, 12);
        transcript.key(ctrl('f'));
        for ch in "first_byte".chars() { transcript.key(key(KeyCode::Char(ch))); }
        assert_eq!(transcript.matches.len(), 2);
        assert_eq!(transcript.selected_match, Some(0));
        assert_eq!(transcript.key(key(KeyCode::Esc)), Outcome::Handled);
        transcript.key(key(KeyCode::Char('n')));
        assert_eq!(transcript.selected_match, Some(1));
        let shown = plain_text(&transcript.lines(12, 18)).join("\n");
        assert!(shown.contains("bash"), "matched tool stays reachable: {shown}");
        assert_eq!(transcript.matches.len(), 2, "wrapping cannot change source matches");
        transcript.key(key(KeyCode::Char('N')));
        assert_eq!(transcript.selected_match, Some(0));
    }

    #[test]
    fn search_edits_korean_and_turn_navigation_never_changes_the_conversation() {
        let items = vec![ReplayItem::User("첫 부탁".into()), tool(&"결과\n".repeat(25)),
            ReplayItem::User("다음 부탁".into()), tool(&"검사\n".repeat(25))];
        let mut transcript = Transcript::new(&items, 50);
        transcript.lines(50, 12);
        transcript.key(key(KeyCode::Home));
        transcript.key(key(KeyCode::Char(']')));
        assert_eq!(transcript.offset, transcript.turn_lines[1]);
        transcript.key(key(KeyCode::Char('[')));
        assert_eq!(transcript.offset, 0);
        transcript.key(key(KeyCode::Char('/')));
        for ch in "없는말".chars() { transcript.key(key(KeyCode::Char(ch))); }
        assert!(transcript.matches.is_empty());
        for _ in 0..3 { transcript.key(key(KeyCode::Backspace)); }
        for ch in "첫 부탁".chars() { transcript.key(key(KeyCode::Char(ch))); }
        assert_eq!(transcript.matches, vec![0]);
        transcript.key(key(KeyCode::Enter));
        assert!(!transcript.finding);
        assert_eq!(transcript.items.len(), items.len());
    }

    fn plain_text(lines: &[super::Line]) -> Vec<String> {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.text.as_str())
                    .collect::<String>()
            })
            .collect()
    }

    /// The rows drawn reversed: the match the reader is on.
    fn marked(lines: &[super::Line]) -> Vec<String> {
        lines.iter().filter(|line| line.spans.iter().any(|span| span.style.reverse)).map(super::Line::plain).collect()
    }

    #[test]
    fn n_reaches_every_matching_line_of_one_long_result() {
        let body = (0..40)
            .map(|i| if [5, 18, 31].contains(&i) { format!("error: step {i}") } else { format!("ok {i}") })
            .collect::<Vec<_>>()
            .join("\n");
        let mut view = Transcript::new(&[tool(&body)], 60);
        view.find("error");
        for (press, step, count) in [(None, 5, 1), (Some('n'), 18, 2), (Some('n'), 31, 3), (Some('n'), 5, 1), (Some('N'), 31, 3), (Some('N'), 18, 2)] {
            if let Some(ch) = press { view.key(key(KeyCode::Char(ch))); }
            let shown = view.lines(60, 20);
            let rows = marked(&shown);
            assert!(rows.len() == 1 && rows[0].ends_with(&format!("error: step {step}")), "{rows:?}");
            let status = shown[3].plain();
            assert!(status.contains(&format!("/error · {count}/3 matches")), "{status}");
        }
    }

    #[test]
    fn a_match_the_view_cannot_scroll_up_to_is_the_one_marked_row() {
        let body = (0..40).map(|i| format!("ok {i}")).chain(["the last needle".to_string()]).collect::<Vec<_>>().join("\n");
        let mut view = Transcript::new(&[tool(&body)], 60);
        view.find("needle");
        let shown = view.lines(60, 20);
        assert!(view.offset < view.matches[0], "the view stopped at its end, above the match");
        let rows = marked(&shown);
        assert!(rows.len() == 1 && rows[0].ends_with("the last needle"), "{rows:?}");
    }

    #[test]
    fn a_resize_keeps_the_selected_line_of_its_entry() {
        let mut view = Transcript::new(&[
            tool("needle alpha beta gamma delta epsilon zeta needle"),
            tool("first needle\nsecond needle"),
        ], 80);
        view.find("needle");
        view.key(key(KeyCode::Char('n')));
        view.key(key(KeyCode::Char('n')));
        let rows = marked(&view.lines(80, 20));
        assert!(rows.len() == 1 && rows[0].ends_with("second needle"), "{rows:?}");
        assert_eq!(view.matches.len(), 3);
        let rows = marked(&view.lines(20, 20));
        assert_eq!(view.matches.len(), 4, "the earlier entry gives two lines at this width");
        assert!(rows.len() == 1 && rows[0].ends_with("second needle"), "{rows:?}");
    }

    /// Draw until the saved history's reader has answered, as the screen does.
    fn settle(view: &mut Transcript) -> Vec<super::Line> {
        let started = std::time::Instant::now();
        loop {
            let shown = view.lines(60, 20);
            if !view.needs_poll() {
                return shown;
            }
            assert!(started.elapsed() < std::time::Duration::from_secs(10), "the history reader did not answer");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn saved_history_steps_by_line_and_back_into_the_record_before() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("session.jsonl");
        let record = |index: u64, role: &str, text: &str| serde_json::json!({"type":"message","turn_index":index,
            "message":{"role":role,"blocks":[{"type":"text","text":text}]}}).to_string() + "\n";
        std::fs::write(&path, [
            record(0, "user", "needle one\nplain\nneedle two"),
            record(1, "assistant", "nothing here"),
            record(2, "assistant", "needle three\nplain\nneedle four\nneedle five"),
        ].concat()).unwrap();
        let mut view = Transcript::new(&[], 60).with_source(Some(path));
        view.find("needle");
        // In the second `NN` the first press leaves the record and the other comes while
        // the earlier one is still being read, so it does nothing.
        for (presses, row, status) in [
            ("", "needle three", "2/2 saved matches · line 1/3"),
            ("n", "needle four", "2/2 saved matches · line 2/3"),
            ("n", "needle five", "2/2 saved matches · line 3/3"),
            ("NN", "needle three", "2/2 saved matches · line 1/3"),
            ("NN", "needle two", "1/2 saved matches · line 2/2"),
            ("n", "needle three", "2/2 saved matches · line 1/3"),
        ] {
            for ch in presses.chars() { view.key(key(KeyCode::Char(ch))); }
            let shown = settle(&mut view);
            let rows = marked(&shown);
            assert!(rows.len() == 1 && rows[0].ends_with(row), "{presses}: {rows:?}");
            assert!(shown[3].plain().contains(status), "{presses}: {}", shown[3].plain());
        }
    }

    #[test]
    fn result_opens_on_the_failure_before_an_unrelated_later_success() {
        let failed = ReplayItem::ToolCall {
            name: "Read".into(), input: "missing.txt".into(), output: Some("missing".into()), is_error: true, outcome: None,
        };
        let items = [Entry::Replay(ReplayItem::User("check both".into())), Entry::Replay(failed), Entry::Replay(tool("ok"))];
        let mut view = Transcript::from_entries(&items, 80);
        view.focus_result();
        assert_eq!(view.offset, view.entry_lines[1]);
        assert_eq!(view.title, "Execution result");
    }

    /// The pager reads the live store's snapshot without copying it; the
    /// store's next write takes its own copy, and the pager keeps what it
    /// opened on.
    #[test]
    fn a_reader_shares_the_live_snapshot_until_the_next_write() {
        use std::sync::Arc;
        let mut live = Arc::new(vec![Entry::Replay(ReplayItem::User("check".into())), Entry::Replay(tool("ok"))]);
        let view = Transcript::from_shared_entries(Arc::clone(&live), 80);
        assert!(Arc::ptr_eq(&live, &view.items));
        Arc::make_mut(&mut live).push(Entry::Replay(ReplayItem::Assistant("another answer".into())));
        assert_eq!(view.items.len(), 2);
        assert_eq!(live.len(), 3);
    }

    fn tool(output: &str) -> ReplayItem {
        ReplayItem::ToolCall {
            name: "bash".to_string(),
            input: "{\"command\":\"ls\"}".to_string(),
            output: Some(output.to_string()),
            is_error: false, outcome: None,
        }
    }

    /// The whole point: a tool body the committed cell folds away is printed in
    /// full here. A transcript that also truncated would leave the person with
    /// no way to read it at all.
    #[test]
    fn command_details_show_the_last_argument_and_never_execute_result_escapes() {
        let mut call = tool("\x1b]0;private-title\x07ready\r\n\x1b[31mfailed\x1b[0m");
        if let ReplayItem::ToolCall { input, .. } = &mut call {
            *input = format!("echo {}\nprintf final-argument", "long ".repeat(24));
        }
        let mut view = Transcript::tool_details(vec![super::Entry::Replay(call)], 42, "steps-test");
        let text = plain_text(&view.lines(42, 24)).join("\n");
        for expected in ["final-argument", "ready", "failed", "esc close"] {
            assert!(text.contains(expected), "{text}");
        }
        assert!(!text.contains("private-title") && !text.contains('\x1b'), "{text:?}");
    }

    #[test]
    fn a_folded_tool_body_is_printed_whole() {
        let body = (0..40)
            .map(|i| format!("output line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut transcript = Transcript::new(&[tool(&body)], 60);
        transcript.key(key(KeyCode::Home));
        let mut seen = Vec::new();
        // Walk the whole pager, a page at a time, collecting what it shows.
        loop {
            seen.extend(plain_text(&transcript.lines(60, 20)));
            let before = transcript.offset;
            transcript.key(key(KeyCode::PageDown));
            if transcript.offset == before {
                break;
            }
        }
        let joined = seen.join("\n");
        for i in 0..40 {
            assert!(
                joined.contains(&format!("output line {i}")),
                "line {i} must be reachable in the transcript"
            );
        }
    }

    /// Opening lands on the tail — a long run's interesting end, not its start.
    #[test]
    fn it_opens_on_the_last_page() {
        let body = (0..100)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut transcript = Transcript::new(&[tool(&body)], 60);
        let shown = plain_text(&transcript.lines(60, 20));
        assert!(
            shown.iter().any(|line| line.contains("line 99")),
            "the tail is on screen at open: {shown:?}"
        );
        transcript.key(key(KeyCode::Home));
        let top = plain_text(&transcript.lines(60, 20));
        assert!(
            top.iter().any(|line| line.contains("line 0")),
            "Home reaches the head: {top:?}"
        );
    }

    /// Scrolling can never leave the content — a pager that scrolls past its
    /// end shows a blank screen and reads as a crash.
    #[test]
    fn scrolling_stays_inside_the_transcript() {
        let mut transcript = Transcript::new(&[tool("one\ntwo\nthree")], 60);
        for _ in 0..50 {
            transcript.key(key(KeyCode::PageDown));
            transcript.key(key(KeyCode::Down));
        }
        let shown = plain_text(&transcript.lines(60, 20));
        assert!(
            shown.iter().any(|line| line.contains("three")),
            "the tail stays on screen however far down we push: {shown:?}"
        );
        for _ in 0..50 {
            transcript.key(key(KeyCode::PageUp));
            transcript.key(key(KeyCode::Up));
        }
        let shown = plain_text(&transcript.lines(60, 20));
        assert!(
            shown.iter().any(|line| line.contains("one")),
            "and the head stays reachable: {shown:?}"
        );
    }

    /// An empty session opens without panicking and says so.
    #[test]
    fn an_empty_session_still_opens() {
        let mut transcript = Transcript::new(&[], 60);
        let shown = plain_text(&transcript.lines(60, 20)).join("\n");
        assert!(shown.contains("no turns yet"), "{shown}");
    }

    /// Every turn kind reaches the page, marked the way its live cell marks it.
    #[test]
    fn each_turn_kind_carries_its_own_marker() {
        let items = vec![
            ReplayItem::User("do the thing".to_string()),
            ReplayItem::Assistant("here is the answer".to_string()),
            tool("tool said this"),
        ];
        let mut transcript = Transcript::new(&items, 60);
        transcript.key(key(KeyCode::Home));
        let shown = plain_text(&transcript.lines(60, 30));
        let joined = shown.join("\n");
        let glyphs = crate::tui::style::glyphs();
        assert!(joined.contains(&format!("{}do the thing", glyphs.user)), "{joined}");
        assert!(joined.contains(&format!("{}here is the answer", glyphs.answer)), "{joined}");
        assert!(joined.contains(&format!("{}bash", glyphs.answer)), "{joined}");
        assert!(joined.contains(&format!("{}tool said this", glyphs.result_first)), "{joined}");
    }

    #[test]
    fn transcript_only_reasoning_is_markdown_rendered_and_dimmed() {
        let entries = vec![Entry::Reasoning("**Important conclusion**".to_string())];
        let mut transcript = Transcript::from_entries(&entries, 60);
        transcript.key(key(KeyCode::Home));

        let shown = plain_text(&transcript.lines(60, 20)).join("\n");

        assert!(shown.contains(&format!("{}Important conclusion", crate::tui::style::glyphs().answer)), "{shown}");
        assert!(!shown.contains("**"), "{shown}");
        let body = transcript
            .lines
            .iter()
            .flat_map(|line| &line.spans)
            .filter(|span| !span.text.trim().is_empty() && span.text != crate::tui::style::glyphs().answer)
            .collect::<Vec<_>>();
        assert!(!body.is_empty(), "reasoning body spans: {:?}", transcript.lines);
        assert!(body.iter().all(|span| span.style.dim && span.style.italic));
    }

    /// A tool that printed nothing must still appear — an invisible call is
    /// worse than an empty one.
    #[test]
    fn a_silent_tool_still_appears() {
        let items = vec![ReplayItem::ToolCall {
            name: "write_file".to_string(),
            input: "{\"path\":\"a.rs\"}".to_string(),
            output: Some(String::new()),
            is_error: false, outcome: None,
        }];
        let mut transcript = Transcript::new(&items, 60);
        let joined = plain_text(&transcript.lines(60, 20)).join("\n");
        assert!(joined.contains(&format!("{}write_file", crate::tui::style::glyphs().answer)), "{joined}");
    }

    #[test]
    fn narrowing_rewraps_instead_of_truncating_session_text() {
        let text = "alpha bravo charlie delta echo foxtrot";
        let mut transcript = Transcript::new(&[ReplayItem::Assistant(text.to_string())], 60);
        transcript.key(key(KeyCode::Home));

        let shown = plain_text(&transcript.lines(18, 30)).join("\n");

        for word in text.split_whitespace() {
            assert!(shown.contains(word), "{word:?} was lost after narrowing: {shown:?}");
        }
    }

    #[test]
    fn widening_rewraps_a_narrow_transcript_back_onto_fewer_rows() {
        let text = "alpha bravo charlie delta echo foxtrot";
        let mut transcript = Transcript::new(&[ReplayItem::Assistant(text.to_string())], 18);
        transcript.key(key(KeyCode::Home));

        let shown = plain_text(&transcript.lines(60, 30));

        assert!(shown.iter().any(|line| line == &format!("{}{text}", crate::tui::style::glyphs().answer)), "{shown:?}");
    }

    /// Ctrl+T opens and closes; Alt+T is somebody else's chord.
    #[test]
    fn the_open_key_is_codexs_ctrl_t() {
        assert!(is_open_key(&ctrl('t')));
        assert!(is_open_key(&ctrl('T')));
        assert!(!is_open_key(&key(KeyCode::Char('t'))));
        assert!(!is_open_key(&KeyEvent::new(
            KeyCode::Char('t'),
            KeyModifiers::CONTROL | KeyModifiers::ALT
        )));

        let mut transcript = Transcript::new(&[tool("body")], 60);
        assert_eq!(transcript.key(ctrl('t')), Outcome::Close);
        assert_eq!(transcript.key(key(KeyCode::Esc)), Outcome::Close);
        assert_eq!(transcript.key(key(KeyCode::Down)), Outcome::Handled);
    }

    #[test]
    fn tool_transcript_distinguishes_error_not_run_and_interrupted_while_keeping_raw_body() {
        let items = vec![
            ReplayItem::ToolCall {
                name: "bash".into(),
                input: "{\"command\":\"cargo test\"}".into(),
                output: Some("test failed\n".into()),
                is_error: true, outcome: None,
            },
            ReplayItem::ToolCall {
                name: "write_file".into(),
                input: "{\"path\":\"a.rs\"}".into(),
                output: Some("Permission audit: active mode is read-only; required mode is workspace-write.".into()),
                is_error: true, outcome: Some(super::super::tools::ToolOutcomeKind::NotRun),
            },
            ReplayItem::ToolCall {
                name: "edit_file".into(),
                input: "{\"path\":\"b.rs\"}".into(),
                output: None,
                is_error: true, outcome: None,
            },
            ReplayItem::ToolCall {
                name: "bash".into(),
                input: "cargo check".into(),
                output: Some(super::super::strings::TOOL_CALL_INTERRUPTED.into()),
                is_error: true, outcome: Some(super::super::tools::ToolOutcomeKind::Interrupted),
            },
        ];
        let mut transcript = Transcript::new(&items, 100);
        transcript.key(key(KeyCode::Home));
        let shown = plain_text(&transcript.lines(100, 30)).join("\n");
        let result_prefix = crate::tui::style::glyphs().result_first;
        assert!(shown.contains(&format!("{result_prefix}error test failed")), "{shown}");
        assert!(shown.contains(&format!("{result_prefix}not run Permission audit:")), "{shown}");
        assert_eq!(shown.matches(&format!("{result_prefix}interrupted before its result")).count(), 2, "{shown}");
        assert!(!shown.contains("interrupted interrupted"), "{shown}");
    }
}
