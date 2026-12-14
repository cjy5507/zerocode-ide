//! 뷰포트 조립 — 화면 하단에 살아 있는 몇 줄.
//!
//! 캡처 실측 레이아웃(120x40, codex 0.149.1):
//!
//! ```text
//! 유휴  5줄 :  ""              /  ""  /  "› …"  /  ""  /  "  <model> … · <cwd>"
//! 작업중 7줄 이상: "" / "• Working (0s • esc to interrupt)" / detail 0~3줄
//!                 / "" / "" / "› …" / "" / "  <model> … · <cwd>"
//! ```
//!
//! 다이얼로그가 떠 있으면 뷰포트를 통째로 가져간다 — 캡처의 디렉터리 신뢰
//! 다이얼로그가 그렇고, 그때 커서는 숨는다.

use std::time::{Duration, Instant};

use super::ansi::{Color, Hyperlink, Line, Role, Span, Style};
use super::composer::Composer;
use super::composer::EffortTier;
use super::ground::Ground;
use super::palette;
use super::shimmer::{activity_marker, fmt_elapsed_compact, shimmer_spans};
use super::question::{self, TipsFor};
use super::{activity::Activity, strings};
use super::wrap::wrap_line;

/// 컴포저 플레이스홀더 — 문안은 zo 답게, 자리와 스타일은 codex 그대로.
pub const PLACEHOLDER: &str = "Ask zo to do anything";
/// 자유 서술 질문이 떠 있을 때의 컴포저 플레이스홀더 — codex
/// `bottom_pane/request_user_input/mod.rs::ANSWER_PLACEHOLDER` 는
/// `"Type your answer (optional)"` 이다. 괄호를 뗀 이유는 문장이 거짓이 되기
/// 때문이다: codex 는 자동 해소(auto-resolution)가 빈 답을 대신 낼 수 있어
/// 정말 선택적이지만, zo 의 질문은 빈 줄을 답으로 받지 않는다
/// (`ide::prompt::parse_question_answer` 는 빈 줄에 `None`).
pub const ANSWER_PLACEHOLDER: &str = "Type your answer";
/// Fewer than two cells only draw a bare ellipsis, not a recognizable cwd.
const MIN_FOOTER_CWD_WIDTH: usize = 2;

/// codex's status widget defaults to three detail rows.
pub const STATUS_DETAILS_DEFAULT_MAX_LINES: usize = 3;
/// codex `bottom_pane/popup_consts.rs::MAX_POPUP_ROWS`: "Maximum number of
/// rows any popup should attempt to display. Keep this consistent across all
/// popups for a uniform feel." The slash popup and the `@` popup
/// ([`super::mention`]) each show a window of this many rows that follows the
/// selection; the catalog behind either may be longer.
pub const MAX_POPUP_ROWS: usize = 8;
/// What a detail row under the working row hangs from — the look's own hung
/// row (`  └ `, or the marks look's `  ⎿ `).
fn details_prefix() -> &'static str {
    super::style::glyphs().result_first
}

/// The display columns a detail row under the working row has for its words
/// on a pane `width` wide ([`Status::detail_lines`]).
#[must_use]
pub fn status_detail_columns(width: usize) -> usize {
    width.saturating_sub(details_prefix().chars().count()).max(1)
}

/// How long a word the model's thinking put on the working row stands before
/// the next one takes its place ([`Status::offer_header`]). A model that
/// writes no bold headings gives the row a new sentence every second or less,
/// and the row — its words, and the clock and the interrupt hint after them —
/// moved with every one (the person, 2026-11-18: 「working부분이 정신없게
/// 바뀜」). A heading of the row's forty-eight columns is some eight words,
/// read in about as many seconds as this.
pub const HEADER_DWELL: Duration = Duration::from_secs(3);

/// How long after a request leaves the marks look names the wait
/// ([`Status::name_the_wait_after`]): long enough that a model which answers
/// at once never shows the phrase, short enough that a turn waiting on one
/// says so before it reads as stopped.
pub const WAIT_NAMED_AFTER: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusDetailsCapitalization {
    CapitalizeFirst,
    Preserve,
}

/// 진행 중 표시. `header` 는 shimmer 가 훑는 글자다.
#[derive(Debug, Clone)]
pub struct Status {
    pub header: String,
    pub elapsed: Duration,
    /// The turn-elapsed at which `header` last changed.
    header_since: Duration,
    /// The word offered for the row while the one on it has not stood its
    /// [`HEADER_DWELL`]: it takes the row once it has ([`Status::set_elapsed`]),
    /// and a later offer takes its place.
    header_waiting: Option<String>,
    pub details: Vec<String>,
    /// Whether `details` hold each running helper's own row. The run list
    /// under the footer then leaves the helpers out: one helper is said in
    /// one place (t-164368).
    pub names_helpers: bool,
    pub details_max_lines: usize,
    inline_message: Option<String>,
    /// The runtime's latest housekeeping word (a context trim, the
    /// auto-compaction heads-up), shown dim after the clock until the next
    /// thing happens — content, a tool boundary, the turn's end — and while
    /// no wait has a name of its own. A request leaving is not a happening:
    /// the notice is sent right before the request goes out, and the first
    /// seconds of the wait for the model are exactly when it can be read
    /// (t-3177); a wait with a name — a retry, a model silent past its
    /// threshold, a compaction — is said in its place (t-68694).
    housekeeping: Option<String>,
    interrupt_binding: String,
    /// `false` 면 `(Ns)` 만 — 인터럽트가 불가능한 구간.
    pub interruptible: bool,
    /// How many steps the turn's open fold has taken — the `turns` view says
    /// it beside the clock; `0` says nothing.
    steps: usize,
    /// Where the model request stands, kept as turn-elapsed offsets so the
    /// line can be rendered from `elapsed` alone: the elapsed at which the
    /// current request left (cleared by the first content block), and the
    /// retry being waited out (attempt, elapsed at which it fires).
    request_sent_at: Option<Duration>,
    retry: Option<(u32, Duration)>,
    /// The turn-elapsed at which the model went quiet mid-stream, and whether
    /// that quiet is reasoning or a wait (set by a `QuietReasoning` or
    /// `QuietWaiting` phase, cleared by content or the next request), so the
    /// phrase keeps a clock of its own (t-71285).
    quiet_stretch: Option<(core_types::QuietStretch, Duration)>,
    /// The compaction the turn stopped for, from its start phase to its end
    /// phase (t-68694) — or the `/compact` the row stands for.
    compaction: Option<CompactionStanding>,
    active_tools: Vec<ActiveTool>,
    last_tool: Option<Activity>,
    last_event_at: Duration,
    stream_phase_after: Duration,
    quiet_after: Duration,
}

#[derive(Debug, Clone)]
struct ActiveTool {
    id: String,
    description: Option<String>,
    activity: Activity,
    started_at: Duration,
}

/// A compaction under way: when it began, how much of its summary has come,
/// and the word it took the row's header from.
#[derive(Debug, Clone)]
struct CompactionStanding {
    started_at: Duration,
    streamed_chars: Option<u64>,
    header_before: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusActivity {
    Tool {
        activity: Activity,
        elapsed: Duration,
    },
    Waiting {
        elapsed: Duration,
    },
    Reconnecting {
        attempt: u32,
        seconds_left: u64,
    },
    /// The stream is alive and the model is reasoning without visible output.
    ReasoningSilently {
        elapsed: Duration,
    },
    Quiet {
        elapsed: Duration,
        last: Option<Activity>,
    },
    /// The conversation is being compacted; `progress` is how its summary
    /// stands, once there is something to say.
    Compacting {
        elapsed: Duration,
        progress: Option<String>,
    },
}

impl StatusActivity {
    #[must_use]
    pub fn verb(&self) -> String {
        match self {
            Self::Tool { activity, .. } => activity.wire_verb(),
            Self::Waiting { .. } => strings::ACTIVITY_WAITING.to_string(),
            Self::Reconnecting { .. } => strings::ACTIVITY_RECONNECTING.to_string(),
            Self::ReasoningSilently { .. } => strings::ACTIVITY_REASONING_SILENTLY.to_string(),
            Self::Quiet { .. } => strings::ACTIVITY_QUIET.to_string(),
            Self::Compacting { .. } => strings::ACTIVITY_COMPACTING.to_string(),
        }
    }

    #[must_use]
    pub fn target(&self) -> Option<String> {
        match self {
            Self::Tool { activity, .. } => activity.card_target(),
            Self::Waiting { .. } => Some(strings::ACTIVITY_MODEL_TARGET.to_string()),
            Self::Reconnecting { attempt, seconds_left } => {
                Some(strings::reconnecting_fact(*attempt, *seconds_left))
            }
            Self::ReasoningSilently { .. } => None,
            Self::Quiet { last, .. } => last.as_ref().map(strings::last_activity),
            Self::Compacting { progress, .. } => progress.clone(),
        }
    }

    #[must_use]
    pub fn elapsed(&self) -> Duration {
        match self {
            Self::Tool { elapsed, .. }
            | Self::Waiting { elapsed }
            | Self::ReasoningSilently { elapsed }
            | Self::Quiet { elapsed, .. }
            | Self::Compacting { elapsed, .. } => *elapsed,
            Self::Reconnecting { seconds_left, .. } => Duration::from_secs(*seconds_left),
        }
    }

    #[must_use]
    pub fn line(&self) -> String {
        match self {
            Self::Tool { activity, elapsed } => strings::current_tool(
                &activity.tool,
                activity.target.as_deref(),
                *elapsed,
            ),
            Self::Waiting { elapsed } => strings::waiting_for_model(*elapsed),
            Self::ReasoningSilently { elapsed } => strings::reasoning_silently(*elapsed),
            Self::Reconnecting { attempt, seconds_left } => {
                strings::reconnecting(*attempt, *seconds_left)
            }
            Self::Quiet { elapsed, last } => strings::quiet(*elapsed, last.as_ref()),
            Self::Compacting { progress, .. } => progress.clone().unwrap_or_default(),
        }
    }

    /// What the status row says after its clock: the wait, by name. A running
    /// call names itself on its own row, with its own spinner, so the row
    /// keeps the turn's one clock and does not say it twice (t-48216); a
    /// compaction's word is the row's header, so only its progress follows.
    fn wait_phrase(&self) -> Option<String> {
        match self {
            Self::Tool { .. } => None,
            Self::Compacting { progress, .. } => progress.clone(),
            _ => Some(self.line()),
        }
    }
}

impl Status {
    /// The word the shimmer sweeps while nothing more specific is known.
    pub const DEFAULT_HEADER: &'static str = strings::WORKING;

    #[must_use]
    pub fn working(elapsed: Duration) -> Self {
        let limits = crate::autonomy::limits::AutonomyLimits::load();
        Self {
            header: Self::DEFAULT_HEADER.to_string(),
            elapsed,
            header_since: Duration::ZERO,
            header_waiting: None,
            details: Vec::new(),
            names_helpers: false,
            details_max_lines: STATUS_DETAILS_DEFAULT_MAX_LINES,
            inline_message: None,
            housekeeping: None,
            interrupt_binding: "esc".to_string(),
            interruptible: true,
            steps: 0,
            request_sent_at: None,
            quiet_stretch: None,
            compaction: None,
            retry: None,
            active_tools: Vec::new(),
            last_tool: None,
            last_event_at: elapsed,
            stream_phase_after: Duration::from_secs(limits.stream_phase_after_secs),
            quiet_after: Duration::from_secs(limits.quiet_after_secs),
        }
    }

    /// The row a `/compact` stands on while its summary streams (t-10956): its
    /// own word, the clock, and the key that stops it.
    #[must_use]
    pub fn compacting() -> Self {
        let mut status = Self::working(Duration::ZERO);
        status.note_stream_phase(runtime::message_stream::types::StreamPhase::Compacting);
        status
    }

    /// A host event that should occupy the status row for one paint without
    /// claiming that a model turn is running or advertising an interrupt key.
    #[must_use]
    pub fn notice(header: impl Into<String>) -> Self {
        let mut status = Self::working(Duration::ZERO);
        status.header = header.into();
        status.interruptible = false;
        status
    }

    /// The streaming loop's word on the request: it left (start the wait) or
    /// it is being retried (say so, with the attempt and the pause).
    pub fn note_stream_phase(&mut self, phase: runtime::message_stream::types::StreamPhase) {
        use runtime::message_stream::types::StreamPhase;
        self.note_activity_event();
        match phase {
            StreamPhase::RequestSent { .. } => {
                self.request_sent_at = Some(self.elapsed);
                self.retry = None;
                self.quiet_stretch = None;
            }
            StreamPhase::Retrying { attempt, delay_secs } => {
                self.request_sent_at = None;
                self.retry = Some((attempt, self.elapsed + Duration::from_secs(delay_secs)));
            }
            StreamPhase::QuietReasoning { since_secs } => {
                self.note_quiet_stretch(core_types::QuietStretch::Reasoning, since_secs);
            }
            StreamPhase::QuietWaiting { since_secs } => {
                self.note_quiet_stretch(core_types::QuietStretch::Waiting, since_secs);
            }
            StreamPhase::Compacting => {
                // The compaction is the newer fact than any word before it,
                // and its summary request is announced on its own.
                self.clear_wait();
                self.housekeeping = None;
                if self.compaction.is_none() {
                    let header_before =
                        std::mem::replace(&mut self.header, strings::COMPACTING.to_string());
                    self.compaction = Some(CompactionStanding {
                        started_at: self.elapsed,
                        streamed_chars: None,
                        header_before,
                    });
                }
            }
            StreamPhase::CompactionEnded => {
                // What the summary request was waiting on is over with it;
                // the turn's next request announces its own wait.
                self.clear_wait();
                if let Some(compaction) = self.compaction.take() {
                    self.header = compaction.header_before;
                }
            }
        }
    }

    fn clear_wait(&mut self) {
        self.request_sent_at = None;
        self.retry = None;
        self.quiet_stretch = None;
    }

    /// A stream that says it is quiet is live: a reconnect it went through is
    /// over (t-69472), and its quiet has a clock of its own.
    fn note_quiet_stretch(&mut self, stretch: core_types::QuietStretch, since_secs: u64) {
        self.retry = None;
        self.quiet_stretch = Some((
            stretch,
            self.elapsed.saturating_sub(Duration::from_secs(since_secs)),
        ));
    }

    /// The compaction's summary has streamed `streamed_chars` so far: its
    /// wait for the model is over, and the count is how it stands.
    pub fn note_compaction_progress(&mut self, streamed_chars: u64) {
        let Some(compaction) = self.compaction.as_mut() else {
            return;
        };
        compaction.streamed_chars = Some(streamed_chars);
        self.clear_wait();
        self.note_activity_event();
    }

    /// Content arrived (text, reasoning or a tool call): the wait is over.
    pub fn note_stream_content(&mut self) {
        self.clear_wait();
        self.housekeeping = None;
        self.note_activity_event();
    }

    /// The runtime did some housekeeping: say so in the activity's place,
    /// dim, until the next content or tool boundary.
    pub fn note_housekeeping(&mut self, text: &str) {
        let text = text.trim();
        self.housekeeping = (!text.is_empty()).then(|| text.to_string());
    }

    /// Remember a tool boundary using turn-relative time so the row can be
    /// redrawn from `elapsed` without consulting a wall clock.
    pub fn note_tool_started(&mut self, id: &str, tool: &str, target: Option<&str>) {
        self.note_described_tool(id, tool, target, None);
    }

    pub(super) fn note_described_tool(&mut self, id: &str, tool: &str, target: Option<&str>, description: Option<&str>) {
        let description = description.map(crate::util::ansi::sanitize_inline)
            .filter(|text| !text.trim().is_empty())
            .map(|text| super::thinking::fit(text, super::thinking::LIVE_HEADING_MAX_COLUMNS));
        let activity = Activity::new(tool, target);
        self.last_tool = Some(activity.clone());
        self.housekeeping = None;
        self.note_activity_event();
        self.active_tools.retain(|active| active.id != id);
        self.active_tools.push(ActiveTool {
            id: id.to_string(),
            description,
            activity,
            started_at: self.elapsed,
        });
    }

    pub fn note_tool_finished(&mut self, id: &str) {
        self.active_tools.retain(|active| active.id != id);
        self.housekeeping = None;
        self.note_activity_event();
    }

    pub fn note_activity_event(&mut self) {
        self.last_event_at = self.elapsed;
    }

    /// Name what the turn waits on from `after` of a request's leaving, where
    /// the limits table would wait longer: the row then says `waiting for the
    /// model` beside its clock, not the clock alone. Never later than the
    /// table says.
    pub fn name_the_wait_after(&mut self, after: Duration) {
        self.stream_phase_after = self.stream_phase_after.min(after);
    }

    /// Lower the quiet threshold so a test can reach `quiet` in seconds
    /// without depending on the developer machine's settings overlay.
    #[cfg(test)]
    pub(crate) fn set_quiet_after(&mut self, quiet_after: Duration) {
        self.quiet_after = quiet_after;
    }

    #[must_use]
    pub fn last_tool(&self) -> Option<&Activity> {
        self.last_tool.as_ref()
    }

    fn current_tool_activity(&self) -> Option<StatusActivity> {
        let active = self.active_tools.last()?;
        Some(StatusActivity::Tool {
            activity: active.activity.clone(),
            elapsed: self.elapsed.saturating_sub(active.started_at),
        })
    }

    fn quiet_activity(&self) -> Option<StatusActivity> {
        let elapsed = self.elapsed.saturating_sub(self.last_event_at);
        (elapsed >= self.quiet_after).then(|| StatusActivity::Quiet {
            elapsed,
            last: self.last_tool.clone(),
        })
    }

    /// The phrase for the request's standing, or `None` when there is nothing
    /// worth a word — the first token is expected soon, or content is flowing.
    fn phase_activity(&self) -> Option<StatusActivity> {
        if let Some((attempt, fires_at)) = self.retry {
            let left = fires_at.saturating_sub(self.elapsed).as_secs();
            return Some(StatusActivity::Reconnecting {
                attempt,
                seconds_left: left,
            });
        }
        if let Some((stretch, quiet_since)) = self.quiet_stretch {
            return Some(match stretch {
                core_types::QuietStretch::Reasoning => StatusActivity::ReasoningSilently {
                    elapsed: self.elapsed.saturating_sub(quiet_since),
                },
                // A wait counts from the request when it went out first, so
                // the clock goes on when the stream says it is quiet instead
                // of going back to the quiet's own start (t-71285).
                core_types::QuietStretch::Waiting => StatusActivity::Waiting {
                    elapsed: self.elapsed.saturating_sub(
                        self.request_sent_at.map_or(quiet_since, |sent| sent.min(quiet_since)),
                    ),
                },
            });
        }
        let sent_at = self.request_sent_at?;
        let waited = self.elapsed.saturating_sub(sent_at);
        (waited >= self.stream_phase_after).then_some(StatusActivity::Waiting { elapsed: waited })
    }

    #[must_use]
    pub fn activity(&self) -> Option<StatusActivity> {
        // A compaction is what the turn waits on from its start to its end:
        // the summary's own wait, retry or count is its progress, and its
        // clock is its own, not the quiet stretch it fills.
        if let Some(compaction) = &self.compaction {
            return Some(StatusActivity::Compacting {
                elapsed: self.elapsed.saturating_sub(compaction.started_at),
                progress: self
                    .phase_activity()
                    .map(|phase| phase.line())
                    .or_else(|| compaction.streamed_chars.map(strings::compaction_progress)),
            });
        }
        // A quiet stretch the stream named keeps its name past the quiet bar:
        // the unnamed `quiet` is for a wait nothing named (t-71285).
        if let Some(named) = self.quiet_stretch.and_then(|_| self.phase_activity()) {
            return Some(named);
        }
        self.quiet_activity()
            .or_else(|| self.current_tool_activity())
            .or_else(|| self.phase_activity())
    }

    pub fn set_details(
        &mut self,
        details: impl IntoIterator<Item = String>,
        capitalization: StatusDetailsCapitalization,
    ) {
        self.names_helpers = false;
        self.details = details
            .into_iter()
            .filter_map(|detail| {
                let detail = detail.trim_start();
                if detail.is_empty() {
                    return None;
                }
                Some(match capitalization {
                    StatusDetailsCapitalization::CapitalizeFirst => capitalize_first(detail),
                    StatusDetailsCapitalization::Preserve => detail.to_string(),
                })
            })
            .collect();
    }

    pub fn set_details_max_lines(&mut self, max_lines: usize) {
        self.details_max_lines = max_lines.max(1);
    }

    pub fn set_inline_message(&mut self, message: Option<String>) {
        self.inline_message = message
            .map(|message| message.trim().to_string())
            .filter(|message| !message.is_empty());
    }

    /// How many steps the row says beside its clock; `0` says none.
    pub fn set_steps(&mut self, steps: usize) {
        self.steps = steps;
    }

    pub fn set_interrupt_binding(&mut self, binding: impl Into<String>) {
        let binding = binding.into();
        if !binding.trim().is_empty() {
            self.interrupt_binding = binding;
        }
    }

    /// Put the model's own heading in the shimmer, or fall back to `Working`.
    ///
    /// codex does exactly this (`chatwidget/streaming.rs::
    /// restore_reasoning_status_header`): while the model reasons, the animated
    /// word is the first bold heading of that reasoning, so a long unattended
    /// run says what it is thinking about instead of only that it is alive.
    /// It takes the row now; a word offered and still waiting is dropped.
    pub fn set_header(&mut self, header: Option<&str>) {
        let header = Self::header_word(header);
        self.show_header(header);
    }

    /// Offer a word for the row as the model's thinking moves on. A word that
    /// says more than the row does takes it now: anything over `Working`, a
    /// heading over `Thinking`. Any other — a heading over a heading, a step
    /// back to `Thinking` or `Working` — takes the row once the word on it has
    /// stood its [`HEADER_DWELL`]: now if it has, else at the first
    /// [`Status::set_elapsed`] after, unless a later offer takes its place
    /// first. Offering the word the row already says drops the one waiting,
    /// so a block that ends and the next that begins a moment later leave the
    /// row as it was.
    pub fn offer_header(&mut self, header: Option<&str>) {
        let header = Self::header_word(header);
        if header == self.header {
            self.header_waiting = None;
            return;
        }
        let says_more = header != Self::DEFAULT_HEADER
            && (self.header == Self::DEFAULT_HEADER || self.header == strings::THINKING);
        if self.compaction.is_none() && (says_more || self.header_stood_its_dwell()) {
            self.show_header(header);
        } else {
            self.header_waiting = Some(header);
        }
    }

    /// The word offered and waiting for the row ([`Status::offer_header`]).
    #[must_use]
    pub fn waiting_header(&self) -> Option<&str> {
        self.header_waiting.as_deref()
    }

    /// The turn's clock moved on: a word waiting for the row takes it once the
    /// word on it has stood its [`HEADER_DWELL`] (not while a compaction has
    /// the row).
    pub fn set_elapsed(&mut self, elapsed: Duration) {
        self.elapsed = elapsed;
        if self.compaction.is_none() && self.header_waiting.is_some() && self.header_stood_its_dwell() {
            if let Some(header) = self.header_waiting.take() {
                self.show_header(header);
            }
        }
    }

    fn header_stood_its_dwell(&self) -> bool {
        self.elapsed.saturating_sub(self.header_since) >= HEADER_DWELL
    }

    fn header_word(header: Option<&str>) -> String {
        header
            .map(str::trim)
            .filter(|header| !header.is_empty())
            .map_or_else(|| Self::DEFAULT_HEADER.to_string(), str::to_string)
    }

    fn show_header(&mut self, header: String) {
        if header != self.header {
            self.header = header;
            self.header_since = self.elapsed;
        }
        self.header_waiting = None;
    }

    /// 상태 줄 한 줄 — `<•> <Working> (0s • esc to interrupt)`.
    #[must_use]
    pub fn line(&self, width: usize) -> Line {
        let mut spans = vec![activity_marker(), Span::raw(" ")];
        let mut elapsed = fmt_elapsed_compact(self.elapsed.as_secs());
        if self.steps > 0 {
            elapsed = format!("{elapsed} {} {}", super::style::glyphs().dot, super::turns::steps_word(self.steps));
        }
        let activity = self.activity();
        let label = self.active_tools.last().and_then(|tool| tool.description.as_deref())
            .filter(|_| matches!(activity, Some(StatusActivity::Tool { .. })));
        if let Some(label) = label {
            // Leave room for the timer and interrupt key on narrow panes.
            let suffix = if self.interruptible {
                super::ansi::str_width(" ( ·  to interrupt)") + super::ansi::str_width(&self.interrupt_binding)
            } else { " ()".len() };
            let room = width.saturating_sub(2 + super::ansi::str_width(&elapsed) + suffix);
            spans.push(Span::bold(super::thinking::fit(label.to_owned(), room)));
        } else {
            spans.extend(shimmer_spans(&self.header, self.elapsed));
        }
        spans.push(Span::raw(" "));
        if self.interruptible {
            spans.push(Span::dim(format!("({elapsed} {} ", super::style::glyphs().dot)));
            spans.push(Span::dim(self.interrupt_binding.clone()));
            spans.push(Span::dim(" to interrupt)"));
        } else {
            spans.push(Span::dim(format!("({elapsed})")));
        }
        // The wait with a name — a model silent past its threshold, a retry, a
        // quiet stretch, a compaction — is what the turn waits on, and says
        // so. The housekeeping word stands in the gap before a wait has a
        // name: a trim noted as the request leaves is read while the model
        // has not answered yet (t-3177), but it does not stand in front of a
        // wait that has one (t-68694: a trim's word stood for 51 minutes in
        // front of a compaction).
        if let Some(word) = activity
            .and_then(|activity| activity.wait_phrase())
            .or_else(|| self.housekeeping.clone())
        {
            spans.push(Span::dim(" · "));
            spans.push(Span::dim(word));
        }
        if let Some(message) = &self.inline_message {
            spans.push(Span::dim(" · "));
            spans.push(Span::dim(message.clone()));
        }
        Line::new(spans).truncated(width)
    }

    /// Wrap all details before applying the row cap. If rows are hidden, the
    /// last visible content span ends in an ellipsis.
    #[must_use]
    pub fn detail_lines(&self, width: usize) -> Vec<Line> {
        if self.details.is_empty() || width == 0 {
            return Vec::new();
        }
        let max_lines = self.details_max_lines.max(1);
        let prefix = details_prefix();
        let continuation = Span::dim(" ".repeat(prefix.chars().count()));
        let mut rows = Vec::new();
        for detail in &self.details {
            let line = Line::new(vec![Span::dim(prefix), Span::dim(detail.clone())]);
            rows.extend(wrap_line(&line, width, &continuation));
        }
        if rows.len() > max_lines {
            rows.truncate(max_lines);
            let content_width = width
                .saturating_sub(prefix.chars().count())
                .max(1);
            let max_base_len = content_width.saturating_sub(1);
            if let Some(span) = rows.last_mut().and_then(|line| line.spans.last_mut()) {
                let trimmed: String = span.text.chars().take(max_base_len).collect();
                *span = Span::dim(format!("{trimmed}…"));
            }
        }
        rows
    }
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    first.to_uppercase().chain(chars).collect()
}

/// 번호 선택 다이얼로그 — 권한·질문·신뢰 게이트가 모두 이 문법을 쓴다.
#[derive(Debug, Clone)]
pub struct Dialog {
    /// 첫 줄의 볼드 라벨과 그 뒤 값(캡처: `You are in <path>`).
    pub title: String,
    pub subject: String,
    pub body: String,
    pub options: Vec<String>,
    /// The row drawn as chosen, which a bare Enter answers with. `None` while
    /// no row is chosen: Enter answers nothing then, and the dialog says how
    /// to choose (`CHOOSE_FOOTER`).
    pub selected: Option<usize>,
    pub footer: String,
}

/// What the dialog says under its rows while none is chosen, in the footer's
/// place: Enter is not an answer yet.
const CHOOSE_FOOTER: &str = "Press a number, or ↑↓ then enter";

/// What a bare Enter answers on a tool prompt: this one call. The
/// session-wide allow is a choice the person makes, never the row the dialog
/// opens on (t-48216).
const ENTER_ANSWERS: runtime::message_stream::PermissionDecision =
    runtime::message_stream::PermissionDecision::AllowOnce;

/// What a bare Enter answers on a prompt only a person may answer
/// ([`runtime::message_stream::PermissionPrompt::person_only`]) — a kill a
/// person should allow, a schedule a person should approve: nothing.
///
/// The person chose this (2026-11-11) over a deny and over the allow-once
/// every other tool prompt opens on: a stray Enter — a line something else
/// typed into the pane — neither allows nor denies, and the question stays.
/// Allowing is one key as it was, the row's number. The window's card follows
/// the same answer.
const ENTER_ANSWERS_PERSON_ONLY: Option<runtime::message_stream::PermissionDecision> = None;

/// The row a tool prompt's dialog opens on, which is the row a bare Enter
/// answers with: the first choice that decides what Enter is to answer for
/// this kind of prompt (the first row when no choice does), or no row when
/// Enter is to answer nothing.
fn row_enter_answers(prompt: &runtime::message_stream::PermissionPrompt) -> Option<usize> {
    let answer = if prompt.person_only { ENTER_ANSWERS_PERSON_ONLY } else { Some(ENTER_ANSWERS) }?;
    Some(prompt.choices.iter().position(|choice| choice.decision == answer).unwrap_or(0))
}

impl Dialog {
    /// The dialog a permission prompt parks as. A tool call awaiting approval
    /// reads `Allow <tool>` over its risk-and-unblock line, as ever. A
    /// question zo puts to the person itself — the refusal ladder's "switch
    /// models?" — is not a tool: it reads its title over its words and its
    /// choices, with no `Allow`, no tool and no risk line (t-17474).
    #[must_use]
    pub fn for_permission(prompt: &runtime::message_stream::PermissionPrompt) -> Self {
        let options = prompt.choices.iter().map(|choice| choice.label.clone()).collect();
        let footer = "Press enter to continue".to_string();
        match &prompt.question {
            Some(question) => Self {
                title: String::new(),
                subject: crate::util::ansi::sanitize_inline(&question.title),
                body: prompt.reasoning.clone(),
                options,
                selected: Some(0),
                footer,
            },
            None => Self {
                title: "Allow".to_string(),
                subject: crate::util::ansi::sanitize_inline(core_types::tool_names::wire_tool_name(
                    &prompt.tool_name,
                )),
                body: permission_body(prompt),
                options,
                selected: row_enter_answers(prompt),
                footer,
            },
        }
    }

    /// The command or file path the permission card asks about.
    #[must_use]
    pub fn with_target(mut self, target: &str) -> Self {
        let target: Vec<String> = target.lines().map(crate::util::ansi::sanitize_inline).collect();
        self.body = format!("{}\n\n{}", target.join("\n"), self.body);
        self
    }

    #[must_use]
    pub fn lines(&self, width: usize) -> Vec<Line> {
        self.lines_with_focus(width, palette::COMMAND_TOKEN)
    }

    fn lines_with_focus(&self, width: usize, focus: Color) -> Vec<Line> {
        let mut out = Vec::new();
        let mut head = vec![Span::dim("> ")];
        if !self.title.is_empty() {
            head.push(Span::bold(format!("{} ", self.title)));
        }
        head.push(Span::raw(self.subject.clone()));
        out.push(Line::new(head).truncated(width));
        if !self.body.is_empty() {
            out.push(Line::empty());
            for paragraph in self.body.lines() {
                out.extend(wrap_line(
                    &Line::new(vec![Span::raw(paragraph.to_string())]).prefixed(Span::raw("  ")),
                    width,
                    &Span::raw("  "),
                ));
            }
        }
        out.push(Line::empty());
        for (index, option) in self.options.iter().enumerate() {
            let selected = Some(index) == self.selected;
            let label = format!("{}. {option}", index + 1);
            let line = if selected {
                let style = Style::new().bold().fg(focus);
                Line::new(vec![
                    Span::new("› ", style),
                    Span::new(label, style),
                ])
            } else {
                Line::new(vec![Span::raw("  "), Span::raw(label)])
            };
            out.push(line.truncated(width));
        }
        if !self.footer.is_empty() {
            let footer = if self.selected.is_some() { self.footer.as_str() } else { CHOOSE_FOOTER };
            out.push(Line::empty());
            out.push(Line::new(vec![Span::dim(footer.to_string())]).truncated(width));
        }
        out
    }

    /// Move the choice one row down, or up: what ↓ and ↑ do. From no row
    /// chosen, down takes the first row and up the last.
    pub fn step(&mut self, down: bool) {
        let last = self.options.len().saturating_sub(1);
        self.selected = Some(match (self.selected, down) {
            (None, true) => 0,
            (None, false) => last,
            (Some(row), true) => (row + 1).min(last),
            (Some(row), false) => row.saturating_sub(1),
        });
    }
}

/// 컴포저 자동완성 팝업 한 줄 — 이름과 한 줄 설명.
#[derive(Debug, Clone)]
pub struct PopupRow {
    pub name: String,
    pub description: String,
    /// The right-hand tag a row beyond zo's keep-list wears (`Skill`,
    /// `Prompt`, `Plugin` — [`super::slash::tag`]); `None` for zo's own
    /// commands, which keep codex's two columns byte for byte.
    pub tag: Option<&'static str>,
}

/// `/` 로 시작한 입력에 뜨는 자동완성 팝업. 캡처(model-picker.bin, 8.24s)는
/// 이것을 **푸터 자리**에 놓는다 — 뷰포트 높이는 그대로고 모델·cwd 줄이
/// 물러난다.
#[derive(Debug, Clone)]
pub struct Popup {
    pub rows: Vec<PopupRow>,
    pub selected: usize,
}

impl Popup {
    /// 선택된 항목의 이름.
    #[must_use]
    pub fn selection(&self) -> Option<&str> {
        self.rows
            .get(self.selected)
            .map(|row| row.name.as_str())
    }

    pub fn up(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    pub fn down(&mut self) {
        self.selected = (self.selected + 1).min(self.rows.len().saturating_sub(1));
    }

    #[must_use]
    pub fn lines(&self, width: usize) -> Vec<Line> {
        self.lines_with_focus(width, palette::COMMAND_TOKEN)
    }

    /// The first row of the [`MAX_POPUP_ROWS`] window: the selection is kept
    /// inside it, scrolling the window down only once the selection has
    /// passed its last row — codex `render_rows`'s `scroll_top`.
    fn window_start(&self) -> usize {
        self.selected.saturating_sub(MAX_POPUP_ROWS.saturating_sub(1))
    }

    fn lines_with_focus(&self, width: usize, focus: Color) -> Vec<Line> {
        // The name column is as wide as the widest name in the window, as the
        // `@` popup's (codex `render.rs::render_rows`): a long skill name
        // scrolled out of sight does not push zo's own rows apart.
        let column = self
            .rows
            .iter()
            .skip(self.window_start())
            .take(MAX_POPUP_ROWS)
            .map(|row| row.name.chars().count())
            .max()
            .unwrap_or(0);
        self.rows
            .iter()
            .enumerate()
            .skip(self.window_start())
            .take(MAX_POPUP_ROWS)
            .map(|(index, row)| {
                let selected = index == self.selected;
                let line = two_column("  ", &row.name, column, &row.description, selected, false, focus);
                match row.tag {
                    None => line.truncated(width),
                    Some(tag) => tagged(line, tag, width, selected, focus),
                }
            })
            .collect()
    }
}

/// 번호 피커 한 줄 — 라벨(`1. <id> (current)`)과 오른쪽 한 줄 설명.
#[derive(Debug, Clone, Default)]
pub struct PickerRow {
    pub label: String,
    pub description: String,
    /// The row is offered but faded — a model its source stopped listing
    /// (the description says since when). Still selectable: the wire decides.
    pub dim: bool,
    /// Named-theme colours to show beside the description.
    pub swatch: Vec<(u8, u8, u8)>,
    pub badge: Option<&'static str>,
    /// A green ` ✔` right after the label: the answer a question was given
    /// before (t-174220 명세 H5).
    pub check: bool,
}

/// What follows the label of a row carrying [`PickerRow::check`].
const CHECK_MARK: &str = " ✔";

impl PickerRow {
    fn append_details(&self, line: &mut Line, show_swatches: bool) {
        if show_swatches && !self.swatch.is_empty() {
            line.spans.push(Span::raw(" "));
            line.spans.extend(self.swatch.iter().map(|&(r, g, b)| {
                Span::new("▪", Style::new().fg(Color::Rgb(r, g, b)))
            }));
        }
        if let Some(tone) = self.badge {
            line.spans.push(Span::dim(format!(" ({tone})")));
        }
    }
}

/// 뷰포트를 통째로 가져가는 번호 피커 — 캡처(model-picker.bin, 11.03s)의
/// `Select Model and Effort` 화면 그대로다:
///
/// ```text
/// ""
/// ""
/// "  Select Model and Effort"                       bold
/// "  Access legacy models by running …"             dim
/// ""
/// "  1. gpt-5.6-sol (default)   Latest frontier …"  설명 dim
/// "› 3. gpt-5.6-luna (current)  Fast and afford…"   고른 줄 전체 bold+시안
/// ""
/// "  Press enter to confirm or esc to go back"      dim
/// ```
/// Structured parts of a [`Picker::note`] line whose `effort` segment is
/// rendered in rainbow colors when color output is enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerNoteEffort {
    pub prefix: String,
    pub effort: String,
    pub suffix: String,
}

#[derive(Debug, Clone)]
pub struct Picker {
    pub title: String,
    /// 제목 줄의 스타일. codex 의 두 피커가 서로 다르기 때문에 필드다 —
    /// `Select Model and Effort` 는 bold 뿐이고(`ESC[1m`, model-picker 캡처
    /// 11.03s), `Resume a previous session` 은 bold + 시안이다
    /// (`ESC[1mESC[38;5;6;49m`, resume-picker 캡처 29.19s의 1행).
    pub title_style: Style,
    pub note: String,
    pub note_effort: Option<PickerNoteEffort>,
    pub rows: Vec<PickerRow>,
    pub selected: usize,
    pub footer: String,
    /// Sample rows drawn under the choices, above the footer — what the
    /// choice under the cursor looks like (`/theme`). Empty for a picker with
    /// nothing to show. The choices come first: see [`Self::lines`].
    pub preview: Vec<Line>,
    /// Draw a subtle band behind the selected choice when its ground is measured.
    pub highlight_selected_row: bool,
}

#[derive(Clone, Copy, Default)]
struct PickerRowColors {
    swatches: bool,
    selected_band: Option<Style>,
}

/// 피커가 옵션 줄 말고 쓰는 행 수 — 빈 줄 둘·제목·안내·빈 줄·빈 줄·푸터.
///
/// The option window itself is as tall as the screen allows. It was a
/// three-row window once, because every row a popup scrolled away for its
/// room stayed blank after it closed; the painter now draws a popup OVER the
/// rows above the head and prints them back when it closes
/// (`Painter::set_popup_height`), so a tall picker costs nothing afterwards.
const PICKER_CHROME: usize = 7;

/// The fewest choices a picker keeps on screen before its preview is given
/// a row: the choices are what the picker is for.
const PREVIEW_MIN_CHOICES: usize = 5;

impl Picker {
    pub fn up(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    pub fn down(&mut self) {
        self.selected = (self.selected + 1).min(self.rows.len().saturating_sub(1));
    }

    /// 숫자 키 — 1 기준. 범위 밖이면 아무것도 안 고른다.
    pub fn select_number(&mut self, digit: usize) -> bool {
        if digit >= 1 && digit <= self.rows.len() {
            self.selected = digit - 1;
            return true;
        }
        false
    }

    /// `max_rows` 는 뷰포트가 쓸 수 있는 최대 높이다. 옵션이 그보다 많으면
    /// 고른 줄이 보이는 창만 그린다 — 잘라 버리면 아래쪽 모델은 영영 못 고른다.
    ///
    /// A [`Self::preview`] stands under the choices with a blank row above
    /// it, and the choices scroll in the rows that are left. The choices
    /// come first: the preview keeps its rows only while five choices (or
    /// all of them, when there are fewer) still show, gives up its last rows
    /// before that, and is not drawn on a pane too short for both.
    #[must_use]
    pub fn lines(&self, width: usize, max_rows: usize) -> Vec<Line> {
        self.lines_with_focus(width, max_rows, palette::COMMAND_TOKEN, None)
    }

    fn lines_with_focus(&self, width: usize, max_rows: usize, focus: Color, model_band: Option<Style>) -> Vec<Line> {
        let mut out = vec![Line::empty(), Line::empty()];
        out.push(
            Line::new(vec![
                Span::raw("  "),
                Span::new(self.title.clone(), self.title_style),
            ])
            .truncated(width),
        );
        if let Some(note_effort) = self
            .note_effort
            .as_ref()
            .filter(|_| !crate::render::colour_off())
        {
            let mut spans = vec![Span::raw("  "), Span::dim(note_effort.prefix.clone())];
            spans.extend(rainbow_effort_spans(
                &note_effort.effort,
                current_ground_is_light(),
            ));
            spans.push(Span::dim(note_effort.suffix.clone()));
            out.push(Line::new(spans).truncated(width));
        } else if !self.note.is_empty() {
            out.push(
                Line::new(vec![Span::raw("  "), Span::dim(self.note.clone())]).truncated(width),
            );
        }
        out.push(Line::empty());
        let room = max_rows.saturating_sub(PICKER_CHROME);
        let preview = self.preview_rows(room);
        // The preview's rows and the blank row above them.
        let taken = if preview == 0 { 0 } else { preview + 1 };
        let budget = room.saturating_sub(taken).max(1);
        let measured = palette::terminal_palette();
        let swatches = !crate::render::colour_off()
            && measured.map_or_else(palette::color_level_from_env, palette::TerminalPalette::color_level)
                != palette::ColorLevel::Ansi16;
        let row_colors = PickerRowColors {
            swatches,
            selected_band: measured
                .filter(|_| swatches && self.highlight_selected_row)
                .map(|pal| Style::new().bg(palette::row_background(pal, true))),
        };
        out.extend(selection_rows(&self.rows, self.selected, width, budget, focus, model_band, row_colors));
        if preview > 0 {
            out.push(Line::empty());
            out.extend(self.preview.iter().take(preview).map(|row| {
                let mut row = row.clone();
                row.spans.insert(0, Span::raw("  "));
                row.truncated(width)
            }));
        }
        out.push(Line::empty());
        out.push(Line::new(vec![Span::raw("  "), Span::dim(self.footer.clone())]).truncated(width));
        out
    }

    /// How many of the preview's rows a window with `room` rows under the
    /// title shows — see [`Self::lines`].
    fn preview_rows(&self, room: usize) -> usize {
        let choices = self.rows.len().min(PREVIEW_MIN_CHOICES);
        (1..=self.preview.len())
            .rev()
            .find(|rows| room > choices + rows)
            .unwrap_or(0)
    }
}

/// The `/theme` picker's sample, rebuilt when the active theme changes so the
/// syntax colours follow the preview. Sample links show colour but lead nowhere.
#[must_use]
pub fn theme_preview() -> Vec<Line> {
    let prose = |source: &str| {
        super::markdown::render(source)
            .into_iter()
            .filter(|row| !row.plain().trim().is_empty())
            .collect::<Vec<_>>()
    };
    let mut rows = prose("## Heading");
    if let Some(heading) = rows.first_mut() {
        heading.spans.push(Span::raw("  "));
        heading.spans.push(Span::new("/theme", Style::new().fg(palette::COMMAND_TOKEN).bold()));
    }
    rows.extend(prose("Text with `inline code` and a [link](https://example.com)."));
    let code_bg = palette::terminal_palette().map(palette::code_background);
    rows.extend(super::highlight::highlight_code_to_lines(
        "fn main() { let msg = \"ok\"; let answer = 42; }", "rust",
    ).into_iter().map(|mut row| {
        if let Some(bg) = code_bg {
            row.style = row.style.bg(bg);
        }
        row
    }));
    rows.push(Line::new(vec![
        Span::new("✻ ", Style::new().fg(palette::WORKING_MARK)),
        Span::new("cargo test", Style::new().bold()),
        Span::raw("  "),
        Span::new("src/main.rs", Style::new().fg(palette::FILE_NAME)),
        Span::raw("  "),
        Span::new("+1", Style::new().fg(Color::GREEN)),
        Span::raw(" "),
        Span::new("-1", Style::new().fg(Color::RED)),
        Span::raw("  "),
        Span::new("⚠ 1 warning", Style::new().fg(palette::WARNING_NOTICE)),
    ]));
    let mut roles = Vec::new();
    for (role, label) in [
        (Role::Heading, "heading"), (Role::Code, "code"), (Role::Link, "link"),
        (Role::Model, "model"), (Role::Cwd, "cwd"), (Role::Warning, "warn"),
    ] {
        if !roles.is_empty() {
            roles.push(Span::raw("  "));
        }
        roles.push(Span::new("●", Style::new().fg(Color::Role(role))));
        roles.push(Span::raw(format!(" {label}")));
    }
    rows.push(Line::new(roles));
    for span in rows.iter_mut().flat_map(|row| &mut row.spans) {
        span.link = None;
    }
    rows
}

/// 번호 선택 행들 — codex `bottom_pane/selection_popup_common.rs::render_rows`
/// 자리다. 그 함수 하나를 codex 의 목록 선택 뷰
/// (`list_selection_view` → 우리 [`Picker`])와 질문 오버레이
/// (`request_user_input` → 우리 [`Question`])가 **함께** 쓴다. 우리도 그렇게
/// 한 벌만 그린다.
///
/// `budget` 은 이 목록이 쓸 수 있는 행 수다. 옵션이 그보다 많으면 고른 줄이
/// 보이는 창만 그린다.
fn selection_rows(
    rows: &[PickerRow],
    selected: usize,
    width: usize,
    budget: usize,
    focus: Color,
    model_band: Option<Style>,
    colors: PickerRowColors,
) -> Vec<Line> {
    let column = if model_band.is_some() {
        rows.iter()
            .map(|row| unicode_width::UnicodeWidthStr::width(row.label.as_str()))
            .max()
            .unwrap_or(0)
            .min((width * 45 / 100).max(18))
    } else {
        rows.iter()
            .map(|row| {
                let check = if row.check { CHECK_MARK } else { "" };
                unicode_width::UnicodeWidthStr::width(row.label.as_str()) + unicode_width::UnicodeWidthStr::width(check)
            })
            .max()
            .unwrap_or(0)
    };
    // 번호가 먹는 칸(`1. ` / `10. `)까지 세야 설명 열이 캡처처럼 선다.
    let number = number_column(rows.len());
    let continuation_indent = Span::raw(" ".repeat(if model_band.is_some() { 2 } else { column + 4 }));
    let render = |index: usize| {
        let row = &rows[index];
        if let Some(band) = model_band {
            let active = index == selected;
            let marker = if active { "❯ " } else { "  " };
            let ink = if row.dim && !active { Style::new().dim() } else { Style::new() };
            if row.description.is_empty() {
                let line = Line::new(vec![Span::new(format!("{marker}{}", row.label), ink)]);
                let mut lines = wrap_line(&line, width, &continuation_indent);
                if active {
                    for line in &mut lines { line.fill_style(band, width); }
                }
                return lines;
            }
            let label_width = unicode_width::UnicodeWidthStr::width(row.label.as_str());
            let mut spans = vec![Span::new(format!("{marker}{}", row.label), ink)];
            let max_label = width.saturating_sub(10);
            if label_width < max_label {
                let pad = column.saturating_sub(label_width) + 2;
                let desc_ink = if active { Style::new() } else { Style::new().dim() };
                spans.push(Span::new(" ".repeat(pad), ink));
                spans.push(Span::new(row.description.clone(), desc_ink));
            }
            let mut line = Line::new(spans).truncated(width);
            if active {
                line.fill_style(band, width);
            }
            return vec![line];
        }
        let label = format!("{}. {}", index + 1, row.label);
        let active = index == selected;
        let marker = if active { "› " } else { "  " };
        let check = if row.check { CHECK_MARK } else { "" };
        let mut line = two_column(
            marker,
            &label,
            (column + number).saturating_sub(unicode_width::UnicodeWidthStr::width(check)),
            &row.description,
            active,
            row.dim,
            focus,
        );
        if row.check {
            // Right after the label, in its own colour on every row.
            line.spans.insert(2, Span::new(CHECK_MARK, Style::new().fg(palette::TOOL_OK)));
        }
        row.append_details(&mut line, colors.swatches);
        let mut lines = wrap_line(&line, width, &continuation_indent);
        if let Some(band) = colors.selected_band.filter(|_| active) {
            for line in &mut lines {
                line.fill_style(band, width);
            }
        }
        lines
    };
    let mut visible = budget.max(1).min(rows.len());
    let mut start = selected
        .saturating_sub(visible.saturating_sub(1))
        .min(rows.len().saturating_sub(visible));
    // The budget is LINES on screen, and a row whose description wraps is
    // more than one. A window that overflows gives up rows from whichever
    // end does not hold the selection, until it fits — the selected row
    // alone may still exceed the budget, and then it is shown whole.
    let mut lines: Vec<Vec<Line>> = (start..start + visible).map(render).collect();
    while visible > 1 && lines.iter().map(Vec::len).sum::<usize>() > budget.max(1) {
        if start + visible - 1 > selected {
            lines.pop();
        } else {
            lines.remove(0);
            start += 1;
        }
        visible -= 1;
    }
    lines.into_iter().flatten().collect()
}

/// 질문 오버레이 푸터의 힌트 하나 — codex
/// `bottom_pane/request_user_input/mod.rs::FooterTip`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tip {
    /// Fixed words, so a row of tips is a constant and no frame builds one.
    pub text: &'static str,
    /// 강조된 힌트. codex 는 이것만 `cyan().bold().not_dim()` 으로 내고
    /// 나머지 줄은 통째로 dim 이다(`request_user_input/render.rs` 의 푸터 루프).
    pub highlight: bool,
}

impl Tip {
    #[must_use]
    pub const fn new(text: &'static str) -> Self {
        Self {
            text,
            highlight: false,
        }
    }

    /// codex `FooterTip::highlighted` — 지금 눌러야 할 키.
    #[must_use]
    pub const fn highlighted(text: &'static str) -> Self {
        Self {
            text,
            highlight: true,
        }
    }
}

/// 힌트 사이의 구분자 — codex `request_user_input::TIP_SEPARATOR`.
pub const TIP_SEPARATOR: &str = " | ";

fn tip_lines_with_focus(tips: &[Tip], width: usize, focus: Color) -> Vec<Line> {
    let max = width.saturating_sub(2).max(1);
    let separator = TIP_SEPARATOR.chars().count();
    let mut out = Vec::new();
    let mut current: Vec<&Tip> = Vec::new();
    let mut used = 0usize;
    for tip in tips {
        let tip_width = tip.text.chars().count().min(max);
        let extra = if current.is_empty() {
            tip_width
        } else {
            separator + tip_width
        };
        if !current.is_empty() && used + extra > max {
            out.push(tip_row(&current, width, focus));
            current.clear();
            used = 0;
        }
        used = if current.is_empty() {
            tip_width
        } else {
            used + separator + tip_width
        };
        current.push(tip);
    }
    out.push(tip_row(&current, width, focus));
    out
}

fn tip_row(tips: &[&Tip], width: usize, focus: Color) -> Line {
    let mut spans = vec![Span::raw("  ")];
    for (index, tip) in tips.iter().enumerate() {
        if index > 0 {
            spans.push(Span::dim(TIP_SEPARATOR));
        }
        if tip.highlight {
            spans.push(Span::new(
                tip.text,
                Style::new().bold().fg(focus),
            ));
        } else {
            spans.push(Span::dim(tip.text));
        }
    }
    Line::new(spans).truncated(width)
}

/// `AskUserQuestion` 오버레이 — codex `bottom_pane/request_user_input`.
///
/// 정본 스냅샷(`request_user_input/snapshots/…__options.snap`, 120칸):
///
/// ```text
/// ""
/// "  Question 1/1 (1 unanswered)"                   dim
/// "  Choose an option."                             시안
/// ""
/// "  › 1. Option 1  First choice."                  고른 줄 전체 bold+시안
/// "    2. Option 2  Second choice."
/// ""
/// "  tab to add notes | enter to submit answer | esc to interrupt"
/// ```
///
/// 두 자리만 zo 것이다. (1) 앞 빈 줄이 **둘**이다 — codex 의 이 오버레이는
/// 메뉴 표면(`render_menu_surface`)의 위 패딩 한 줄 위에 앉지만 zo 에는 그
/// 표면이 없고, 우리가 이미 이식한 세 피커([`Picker`], codex
/// `list_selection_view`)의 캡처 실측이 빈 줄 둘이다. 같은 자리에 뜨는 화면이
/// 여백만 다르면 그게 결함이다. (2) 같은 이유로 행의 `›` 는 0열에서 시작한다
/// — codex 도 두 위젯의 행 문법은 같고, 표면 인셋 두 칸만큼 밀려 있을 뿐이다.
#[derive(Debug, Clone)]
pub struct Question {
    /// dim 진행 줄 — `Question 1/1 (1 unanswered)`.
    pub progress: String,
    /// 질문 본문. 아직 답이 없는 동안이라 codex 는 이 줄을 시안으로 낸다
    /// (`render_ui_at`: `if answered { plain } else { cyan }`).
    pub question: String,
    /// 보기. 비면 자유 서술이고 컴포저가 답을 받는다.
    pub rows: Vec<PickerRow>,
    pub selected: usize,
    /// 다중 선택에서 켜진 보기. 단일 선택이면 **비어 있다**.
    pub checked: Vec<bool>,
    /// 고정 보기 바로 뒤에 붙는 자유 입력 행. 옵션 질문에만 있다.
    pub other_index: Option<usize>,
    /// 자유 입력 행을 확정해 인라인 컴포저가 입력을 받고 있는가. 커서가 그
    /// 행에 서면 입력이 열린다 — Claude Code 처럼(t-174220 명세 K4 · K15).
    pub other_input: bool,
    /// What the own-answer row holds while the composer does not take it: the
    /// text typed there, sent or left, shown on the row (명세 H5 · T5).
    pub draft: String,
    /// A multi-select question's own answer as sent: the text Enter took
    /// from its own-answer row, answered with the boxes checked. Text left on
    /// the row without Enter is only [`Self::draft`], no answer (명세 T10).
    /// `None` on a single-select question, whose answer is `call.answer`.
    pub own_answer: Option<String>,
    /// The unnumbered row under a multi-select question's list that moves on
    /// with the boxes checked: `Next` in a call of several, `Submit` alone
    /// (명세 H6 · K8). `None` for single-select.
    pub next_row: Option<&'static str>,
    /// The row of tips under the options, the cursor on one of them.
    pub tips: &'static [Tip],
    /// The call this question belongs to: its other questions, the previews,
    /// and the gathering screen. Empty for a lone question with no previews.
    pub call: QuestionCall,
}

/// What a question shows of the `AskUserQuestion` call around it (t-95970
/// C6): a tab per question, the focused option's preview, and the `Submit`
/// tab that gathers every answer before they are sent (t-174220).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuestionCall {
    /// One tab per question when the call asks several; empty for one.
    pub tabs: Vec<QuestionTab>,
    /// This question's tab.
    pub index: usize,
    /// Each option's preview, by option index; empty when no option has one
    /// or several may be picked.
    pub previews: Vec<Option<String>>,
    /// Every question's `(chip or question, answer)` as it stood when this
    /// one was asked; `None` for one not answered. Empty for a lone question.
    pub answered: Vec<(String, Option<Vec<String>>)>,
    /// Every question's own-answer row as it stood when this one was asked.
    pub drafts: Vec<String>,
    /// This question's chip, or its first line when it has none.
    pub label: String,
    /// This question's answer as it stands: what it was given before, or
    /// what the person gave it here. Not the cursor (명세 T9).
    pub answer: Option<Vec<String>>,
    /// The asker takes moves between the questions ([`runtime::message_stream::UserQuestionPrompt::moves`]).
    pub moves: bool,
    /// The `Submit` tab is up, with the row it has focused (명세 H7).
    pub review: Option<ReviewRow>,
}

/// The two rows of the `Submit` tab, in the order they stand (명세 H7 · K18).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewRow {
    /// `Submit answers`: Enter sends them.
    Submit,
    /// `Cancel`: Enter declines the call.
    Cancel,
}

/// The `Submit` tab's rows, made once: they are the same on every frame.
static REVIEW_CHOICES: std::sync::LazyLock<[PickerRow; 2]> = std::sync::LazyLock::new(|| {
    ["Submit answers", "Cancel"].map(|label| PickerRow { label: label.to_string(), ..PickerRow::default() })
});

impl QuestionCall {
    /// Every question's `(label, answer)` with this one's as it stands,
    /// borrowed — what a frame draws.
    pub fn each_row(&self) -> impl Iterator<Item = (&str, Option<&[String]>)> {
        self.answered.iter().enumerate().map(|(index, (label, answer))| {
            let answer = if index == self.index { &self.answer } else { answer };
            (label.as_str(), answer.as_deref())
        })
    }

    /// [`Self::each_row`] owned — what the scrollback keeps.
    #[must_use]
    pub fn rows(&self) -> Vec<(String, Option<Vec<String>>)> {
        self.each_row().map(|(label, answer)| (label.to_string(), answer.map(<[String]>::to_vec))).collect()
    }
}

/// One question's tab: its label, and whether it had an answer when the
/// question on screen was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionTab {
    pub label: String,
    pub answered: bool,
}

/// At most this many rows of an option's preview are drawn.
const PREVIEW_ROWS: usize = 12;

/// The question overlay's left margin: its rows start two columns in.
const QUESTION_MARGIN: &str = "  ";

/// What stands between two tabs, as Claude Code spaces them (명세 H1).
const TAB_GAP: &str = "   ";

/// Columns between the longest label's colon and the answers on the `Submit`
/// tab, as Claude Code lines them up (`Targets:  macOS`, 명세 H7).
const REVIEW_ANSWER_GAP: usize = 2;

/// The columns a numbered row's number takes before its label: its digits
/// and `. ` (`1. ` · `10. `) — counted for `rows` rows.
fn number_column(rows: usize) -> usize {
    std::iter::successors(Some(rows), |left| (*left >= 10).then_some(left / 10)).count() + ". ".len()
}

impl Question {
    /// 보기가 없는 질문 — 답은 컴포저가 받는다. The gathering screen is never
    /// one: Enter there sends what is already answered.
    #[must_use]
    pub fn is_freeform(&self) -> bool {
        self.rows.is_empty() && !self.is_review()
    }

    /// The gathering screen of a call's last question is up.
    #[must_use]
    pub fn is_review(&self) -> bool {
        self.call.review.is_some()
    }

    /// 여러 개를 고를 수 있는 질문.
    #[must_use]
    pub fn is_multi(&self) -> bool {
        !self.checked.is_empty()
    }

    /// 마지막 자유 입력 행에 커서가 있는가.
    #[must_use]
    pub fn is_other_selected(&self) -> bool {
        self.other_index == Some(self.selected)
    }

    /// 옵션 목록 아래의 자유 입력 컴포저가 활성 상태인가.
    #[must_use]
    pub fn is_other_input(&self) -> bool {
        self.other_input
    }

    /// 자유 입력 행으로 이동해 인라인 컴포저를 연다.
    pub fn begin_other_input(&mut self) -> bool {
        let Some(index) = self.other_index else {
            return false;
        };
        self.selected = index;
        self.other_input = true;
        true
    }

    /// 인라인 입력을 닫고 옵션 목록으로 돌아간다.
    pub fn cancel_other_input(&mut self) {
        self.other_input = false;
    }

    /// The cursor is on the `Next`/`Submit` row of a multi-select question.
    #[must_use]
    pub fn is_next_selected(&self) -> bool {
        self.next_row.is_some() && self.selected == self.rows.len()
    }

    fn last_row(&self) -> usize {
        (self.rows.len() + usize::from(self.next_row.is_some())).saturating_sub(1)
    }

    /// One row up; from the first, the last — as Claude Code goes (명세 K4).
    /// The own-answer row takes input while the cursor stands on it.
    pub fn up(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        self.selected = if self.selected == 0 { self.last_row() } else { self.selected - 1 };
        self.other_input = self.is_other_selected();
    }

    /// One row down; the last stays (명세 K3).
    pub fn down(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        self.selected = (self.selected + 1).min(self.last_row());
        self.other_input = self.is_other_selected();
    }

    /// 지금 줄을 켜고 끈다(다중 선택 전용).
    pub fn toggle(&mut self) {
        self.toggle_at(self.selected);
    }

    /// 그 줄을 켜고 끈다 — 커서는 그대로다(다중 선택의 숫자 키, 명세 K6).
    pub fn toggle_at(&mut self, index: usize) {
        if let Some(slot) = self.checked.get_mut(index) {
            *slot = !*slot;
            // The boxes are the answer (명세 K9): the answer kept follows
            // them, so an Esc next leaves them in the scrollback as they stand.
            self.call.answer = self.standing_answer();
        }
    }

    /// This question's answer as it stands: a multi-select one is the boxes
    /// checked and the own answer sent, so it changes as they do (명세 K9 ·
    /// T10); a single-select one is what was chosen, never the cursor (명세
    /// T9).
    #[must_use]
    pub fn standing_answer(&self) -> Option<Vec<String>> {
        if !self.is_multi() {
            return self.call.answer.clone();
        }
        let picked: Vec<String> = self
            .rows
            .iter()
            .zip(self.checked.iter())
            .filter(|(_, checked)| **checked)
            .map(|(row, _)| row.label.clone())
            .chain(self.own_answer.clone())
            .collect();
        (!picked.is_empty()).then_some(picked)
    }

    /// [`Self::standing_answer`] is some — the check on this question's tab
    /// (명세 H2), told without building the answer.
    #[must_use]
    pub fn has_answer(&self) -> bool {
        if self.is_multi() {
            self.checked.contains(&true) || self.own_answer.is_some()
        } else {
            self.call.answer.is_some()
        }
    }

    /// The `Submit` tab is up.
    pub fn open_review(&mut self) {
        self.other_input = false;
        self.call.review = Some(ReviewRow::Submit);
    }

    /// Back from the `Submit` tab, the question stands as when it is asked
    /// again: the cursor on what was chosen, or on the first option for an
    /// own answer (명세 T3 · T5) — never on the own-answer row with its
    /// input closed, where Enter would answer with the row's name.
    pub fn close_review(&mut self) {
        self.call.review = None;
        if self.is_other_selected() {
            self.selected = 0;
        }
    }

    /// 화면에 설 행 — 다중 선택이면 라벨 앞에 `[x]`/`[ ]` 가 붙는다. codex
    /// 도 그 표시를 **행을 만드는 쪽**에서 붙인다
    /// (`multi_select_picker.rs::build_rows`: `format!("{prefix} [{marker}] …")`).
    /// 번호는 `request_user_input` 의 행 문법에서 온다 — 둘의 최소 합집합이다.
    fn display_rows(&self) -> Vec<PickerRow> {
        // The chosen option carries a check, as Claude Code marks it when the
        // person comes back to the question (명세 H5); the own-answer row
        // shows what was typed there.
        let chosen = self.call.answer.as_ref().and_then(|answer| answer.first()).filter(|_| !self.is_multi());
        self.rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                if self.other_index == Some(index) && !self.other_input && !self.draft.trim().is_empty() {
                    let label = crate::util::ansi::sanitize_inline(self.draft.trim());
                    let check = chosen.is_some_and(|chosen| chosen.trim() == self.draft.trim());
                    return PickerRow { label, check, ..PickerRow::default() };
                }
                let label = match self.checked.get(index) {
                    Some(checked) => format!("[{}] {}", if *checked { "x" } else { " " }, row.label),
                    None => row.label.clone(),
                };
                let check = self.other_index != Some(index) && chosen == Some(&row.label);
                PickerRow { label, description: row.description.clone(), dim: row.dim, check, ..PickerRow::default() }
            })
            .collect()
    }

    /// 오버레이의 머리 — 빈 줄 둘, dim 진행 줄, 시안 질문(접힘).
    #[must_use]
    pub fn head(&self, width: usize) -> Vec<Line> {
        self.head_with_focus(width, palette::COMMAND_TOKEN)
    }

    fn head_with_focus(&self, width: usize, focus: Color) -> Vec<Line> {
        let mut out = vec![Line::empty(), Line::empty()];
        // A call of several has its tab row where a lone question has its
        // progress row: Claude Code shows no count over its tabs (명세 H3).
        if self.call.tabs.is_empty() {
            out.push(Line::new(vec![Span::raw("  "), Span::dim(self.progress.clone())]).truncated(width));
        } else {
            out.push(self.tab_row(width, focus));
        }
        if self.is_review() {
            return out;
        }
        // Claude Code leaves a row between its tabs and the question (명세 H3).
        if !self.call.tabs.is_empty() {
            out.push(Line::empty());
        }
        // Each of the question's own lines wraps on its own: a line break
        // inside one row would start the next line where this one ended.
        for text in self.question.split('\n') {
            let question = Line::new(vec![
                Span::raw("  "),
                Span::new(text.to_string(), Style::new().fg(focus)),
            ]);
            out.extend(wrap_line(&question, width, &Span::raw("  ")));
        }
        out
    }

    /// `Cache ✔   Checks   Targets   Submit` — Claude Code's tab row
    /// (명세 H1 · H2): a check on every question with an answer, the
    /// `Submit` tab last, the one on screen bold in the focus colour. Where
    /// the screen is too narrow for every tab, the first ones give way: the
    /// tab on screen is never the one cut off.
    fn tab_row(&self, width: usize, focus: Color) -> Line {
        let tabs = self.call.tabs.iter().enumerate().map(|(index, tab)| {
            let answered = if index == self.call.index { self.has_answer() } else { tab.answered };
            let label = if answered { format!("{} ✔", tab.label) } else { tab.label.clone() };
            (label, index == self.call.index && !self.is_review())
        });
        let submit = std::iter::once(("Submit".to_string(), self.is_review()));
        let tabs: Vec<(String, bool)> = tabs.chain(submit).collect();
        let on_screen = tabs.iter().position(|(_, current)| *current).unwrap_or(0);
        let row_width = |first: usize| {
            let labels: usize =
                tabs[first..=on_screen].iter().map(|(label, _)| unicode_width::UnicodeWidthStr::width(label.as_str())).sum();
            QUESTION_MARGIN.len() + labels + TAB_GAP.len() * (on_screen - first)
        };
        // A row cut short ends in a `…`: with tabs after the one on screen,
        // that cell is not the tab's to have.
        let more = usize::from(on_screen + 1 < tabs.len());
        let first = (0..on_screen).find(|first| row_width(*first) + more <= width).unwrap_or(on_screen);
        // Where even the tab on screen alone leaves no cell for the `…`, the
        // tabs after it are left off.
        let last = if row_width(first) + more <= width { tabs.len() } else { on_screen + 1 };
        let mut spans = vec![Span::raw(QUESTION_MARGIN)];
        for (index, (label, current)) in tabs.into_iter().take(last).skip(first).enumerate() {
            if index > 0 {
                spans.push(Span::raw(TAB_GAP));
            }
            spans.push(if current { Span::new(label, Style::new().bold().fg(focus)) } else { Span::dim(label) });
        }
        Line::new(spans).truncated(width)
    }

    /// The focused option's preview in a frame under the list — single-select
    /// only, and not while the free-form row takes input.
    fn preview_lines(&self, width: usize) -> Vec<Line> {
        if self.is_multi() || self.other_input || self.is_review() {
            return Vec::new();
        }
        let Some(Some(preview)) = self.call.previews.get(self.selected) else {
            return Vec::new();
        };
        let rows: Vec<&str> = preview.trim_end().lines().collect();
        let mut out = vec![Line::new(vec![Span::raw("  "), Span::dim("╭ preview")])];
        for row in rows.iter().take(PREVIEW_ROWS) {
            out.push(
                Line::new(vec![
                    Span::raw("  "),
                    Span::dim("│ "),
                    Span::raw(crate::util::ansi::sanitize_inline(row)),
                ])
                .truncated(width),
            );
        }
        if rows.len() > PREVIEW_ROWS {
            out.push(Line::new(vec![
                Span::raw("  "),
                Span::dim(format!("│ … {} more lines", rows.len() - PREVIEW_ROWS)),
            ]));
        }
        out.push(Line::new(vec![Span::raw("  "), Span::dim("╰")]));
        out.push(Line::empty());
        out
    }

    /// The `Submit` tab's rows, as Claude Code lays them (명세 H7):
    /// `Cache:   Redis` per question — `Not answered` for one without —
    /// then `Submit answers` and `Cancel` to choose between. They keep to
    /// `width` and to the `room` rows left them: the choices first, then
    /// a blank row over them and one under, the answers in the rows over.
    fn review_rows(&self, width: usize, room: usize, focus: Color) -> Vec<Line> {
        // The labels were made safe to print when the question was built
        // ([`super::question::label`]).
        let longest = self.call.each_row().map(|(label, _)| unicode_width::UnicodeWidthStr::width(label)).max().unwrap_or(0);
        // The answers line up after the longest label while that column
        // fits the screen; on a narrower one each follows its own label.
        let aligned = QUESTION_MARGIN.len() + longest + ":".len() + REVIEW_ANSWER_GAP < width;
        let longest = if aligned { longest } else { 0 };
        // A wrapped answer goes on under the first: margin, label, colon, gap.
        let under = Span::raw(" ".repeat(QUESTION_MARGIN.len() + longest + ":".len() + REVIEW_ANSWER_GAP));
        let mut out = vec![Line::empty()];
        for (label, answer) in self.call.each_row() {
            let pad = longest.saturating_sub(unicode_width::UnicodeWidthStr::width(label)) + REVIEW_ANSWER_GAP;
            let mut spans = vec![Span::raw(QUESTION_MARGIN), Span::bold(format!("{label}:{:pad$}", ""))];
            spans.push(match answer {
                Some(answer) => Span::new(crate::util::ansi::sanitize_inline(&answer.join(", ")), Style::new().fg(focus)),
                None => Span::dim("Not answered"),
            });
            out.extend(wrap_line(&Line::new(spans), width, &under));
        }
        let focused = self.call.review.map_or(0, |row| row as usize);
        let picks = selection_rows(&*REVIEW_CHOICES, focused, width, room, focus, None, PickerRowColors::default());
        let blanks = room.saturating_sub(picks.len()).min(2);
        let mut choices = Vec::new();
        if blanks > 0 {
            choices.push(Line::empty());
        }
        choices.extend(picks);
        if blanks > 1 {
            choices.push(Line::empty());
        }
        out.truncate(room.saturating_sub(choices.len()));
        out.extend(choices);
        out
    }

    /// 보기가 있는 질문의 화면 전체.
    #[must_use]
    pub fn lines(&self, width: usize, max_rows: usize) -> Vec<Line> {
        self.lines_with_focus(width, max_rows, palette::COMMAND_TOKEN)
    }

    fn lines_with_focus(&self, width: usize, max_rows: usize, focus: Color) -> Vec<Line> {
        let footer = self.footer_lines_with_focus(width, focus);
        if self.is_review() {
            let mut out = self.head_with_focus(width, focus);
            let room = max_rows.saturating_sub(out.len() + footer.len());
            out.extend(self.review_rows(width, room, focus));
            out.extend(footer);
            return out;
        }
        let preview = self.preview_lines(width);
        let mut out = self.option_body_with_focus(width, max_rows, footer.len() + preview.len(), focus);
        out.extend(preview);
        out.extend(footer);
        out
    }

    fn footer_lines_with_focus(&self, width: usize, focus: Color) -> Vec<Line> {
        // Claude Code's words for the row under the cursor (명세 H9).
        let tips = if self.is_review() {
            question::tips(TipsFor::Select { switch: self.call.moves })
        } else if self.other_input {
            question::tips(TipsFor::OwnAnswer)
        } else if self.is_next_selected() {
            question::tips(TipsFor::Next)
        } else {
            self.tips
        };
        tip_lines_with_focus(tips, width, focus)
    }

    fn option_body_with_focus(
        &self,
        width: usize,
        max_rows: usize,
        reserved_tail: usize,
        focus: Color,
    ) -> Vec<Line> {
        let mut out = self.head_with_focus(width, focus);
        // 머리(빈 줄 둘·진행·접힌 질문)와 목록 앞뒤 빈 줄 둘, 그리고 접힌 푸터.
        // 나머지가 목록의 몫이다 — 넘치면 고른 줄이 보이는 창만 그린다.
        let next = usize::from(self.next_row.is_some());
        let chrome = out.len() + 2 + reserved_tail + next;
        let budget = max_rows.saturating_sub(chrome).max(1);
        out.push(Line::empty());
        out.extend(selection_rows(
            &self.display_rows(),
            self.selected,
            width,
            budget,
            focus,
            None,
            PickerRowColors::default(),
        ));
        if let Some(label) = self.next_row {
            // Unnumbered, under the labels, as Claude Code's `Next` row stands.
            let number = number_column(self.rows.len());
            let (marker, style) = if self.is_next_selected() {
                ("› ", Style::new().bold().fg(focus))
            } else {
                ("  ", Style::new().bold())
            };
            out.push(Line::new(vec![Span::new(format!("{marker}{:number$}{label}", ""), style)]).truncated(width));
        }
        out.push(Line::empty());
        out
    }
}

/// 팝업·피커가 함께 쓰는 두 칸 줄 — `<marker><name>` 을 `column` 칸으로 채우고
/// 두 칸 띄운 뒤 설명. 고른 줄은 줄 전체가 bold + 시안이다(캡처 그대로).
fn two_column(
    marker: &str,
    name: &str,
    column: usize,
    description: &str,
    selected: bool,
    dim: bool,
    focus: Color,
) -> Line {
    let pad = " ".repeat(column.saturating_sub(unicode_width::UnicodeWidthStr::width(name)) + 2);
    if selected {
        // A faded row under the cursor keeps the focus colour but not the
        // weight: it is the row being chosen, and still not a listed one.
        let style = if dim {
            Style::new().dim().fg(focus)
        } else {
            Style::new().bold().fg(focus)
        };
        return Line::new(vec![
            Span::new(marker.to_string(), style),
            Span::new(name.to_string(), style),
            Span::new(pad, style),
            Span::new(description.to_string(), style),
        ]);
    }
    if dim {
        return Line::new(vec![
            Span::dim(marker.to_string()),
            Span::dim(name.to_string()),
            Span::dim(pad),
            Span::dim(description.to_string()),
        ]);
    }
    Line::new(vec![
        Span::raw(marker.to_string()),
        Span::raw(name.to_string()),
        Span::raw(pad),
        Span::dim(description.to_string()),
    ])
}

/// A popup row with its tag at the right edge — the `@` popup's tag column
/// (codex `mentions_v2/render.rs::build_line`): the row is cut to leave the
/// tag and its gap their room, and the tag is dim, or the focus style with
/// the rest of a selected row.
fn tagged(line: Line, tag: &str, width: usize, selected: bool, focus: Color) -> Line {
    let tag_width = super::mention::TAG_WIDTH.max(tag.chars().count());
    let Some(room) = width.checked_sub(tag_width + super::mention::COLUMN_GAP).filter(|room| *room > 0) else {
        // Too narrow for the tag beside anything: the row alone, as before.
        return line.truncated(width);
    };
    let content = line.truncated(room);
    let padding = width.saturating_sub(content.width() + tag_width);
    let mut spans = content.spans;
    spans.push(Span::raw(" ".repeat(padding)));
    spans.push(Span::new(format!("{tag:<tag_width$}"), Style::new().dim()));
    if selected {
        let style = Style::new().bold().fg(focus);
        for span in &mut spans {
            span.style = style;
        }
    }
    Line::new(spans)
}

/// 푸터 첫 줄 — `  <model> <effort> · <cwd>` 왼쪽과 표시자·컨텍스트 오른쪽.
/// 키 안내는 둘째 줄([`super::footer_hints::hint_row`])의 몫이다 — codex
/// 0.157.1 이 상태 줄과 힌트 행을 나눈 그대로.
///
/// cwd 는 **남는 자리만큼만** 쓴다. 오른쪽을 통째 뒤에 붙이고 줄 전체를 자르면
/// 긴 경로가 표시자를 잡아먹는다.
/// Between the footer's permission mark and the model.
const FOOTER_MARK_GAP: &str = "   ";

const SMART_EFFORT_ARROW: &str = " → ";

/// Formats the footer's live smart-effort label (`smart → <active>`).
#[must_use]
pub(crate) fn format_smart_active_effort(base: &str, active: &str) -> String {
    format!("{base}{SMART_EFFORT_ARROW}{active}")
}

/// Renders an effort label (`low`, `medium`, `high`, `xhigh`, `max`, `ultra`,
/// `smart`, or `auto`) as smooth Devin-style rainbow `Span`s while keeping
/// exact plain text and display width.
#[must_use]
pub(crate) fn rainbow_effort_spans(label: &str, light_theme: bool) -> Vec<Span> {
    if label.is_empty() {
        return Vec::new();
    }
    let mut spans: Vec<Span> = Vec::new();
    let ground = super::ground::current();
    let visible_total = label
        .chars()
        .filter(|ch| !ch.is_whitespace() && super::ansi::char_width(*ch) > 0)
        .count();
    let mut visible_index = 0usize;
    for ch in label.chars() {
        if super::ansi::char_width(ch) == 0 {
            if let Some(last) = spans.last_mut() {
                last.text.push(ch);
                continue;
            }
        }
        if ch.is_whitespace() || visible_total == 0 {
            spans.push(Span::raw(ch.to_string()));
            continue;
        }
        let fg = super::palette::effort_rainbow_color(
            ground,
            light_theme,
            visible_index,
            visible_total,
        );
        spans.push(Span::new(ch.to_string(), Style::new().fg(fg)));
        visible_index += 1;
    }
    spans
}

fn current_ground_is_light() -> bool {
    let ground = super::ground::current();
    match ground {
        Ground::Measured(_) | Ground::Lightness { .. } => ground.is_light(),
        Ground::Unknown => super::theme::with_active(super::theme::Theme::is_light).unwrap_or(false),
    }
}

#[must_use]
#[allow(clippy::too_many_arguments)] // This public byte-test seam mirrors the footer's visible facts.
pub fn footer(
    model: &str,
    effort: &str,
    model_note: Option<&str>,
    cwd: &str,
    width: usize,
    context_left: Option<u8>,
    context_used_tokens: Option<u64>,
    plan_mode: bool,
    goal_status: Option<crate::goal::GoalFooterStatus>,
    loop_status: Option<&str>,
    permission: Option<&str>,
    effort_mark: Option<Span>,
) -> Line {
    let model_style = footer_theme_style(
        &["entity.name.type", "support.type", "variable"],
        palette::FOOTER_MODEL,
    );
    let mut spans = vec![Span::raw("  ")];
    spans.extend(permission_badge(permission));
    // The composer's tier glyph stands beside the effort it means, so `◆`
    // reads as `◆ smart` wherever it appears.
    match effort_mark.filter(|_| !effort.is_empty()) {
        Some(mark) => {
            spans.push(Span::new(format!("{model} "), model_style));
            spans.push(mark);
            spans.push(Span::new(format!(" {effort}"), model_style));
        }
        None if effort.is_empty() => spans.push(Span::new(model.to_string(), model_style)),
        None => spans.push(Span::new(format!("{model} {effort}"), model_style)),
    }
    // A swap on the wire names itself right after the model it put there —
    // one warn-tinted word, so a reply another model wrote is never read as
    // the session model's.
    if let Some(note) = model_note {
        spans.push(Span::dim(" · "));
        spans.push(Span::new(note.to_string(), Style::new().fg(palette::NOTICE_WARN)));
    }
    spans.push(Span::dim(" · "));
    let context = crate::status_format::context_footer_text(context_left, context_used_tokens);
    // Match Codex's right-indicator rule: plan wins over goal, then the IDE
    // context value joins it. At narrow widths the context goes before the
    // path does.
    let indicator = if plan_mode {
        Some(crate::status_format::PLAN_MODE_FOOTER_TEXT)
    } else {
        goal_status
            .map(crate::status_format::goal_footer_text)
            .or(loop_status)
    };
    let make_tail = |include_context: bool| {
        let mut tail = Vec::new();
        if let Some(indicator) = indicator {
            tail.push(Span::new(indicator, Style::new().fg(Color::MAGENTA)));
            if include_context {
                if let Some(context) = context.as_deref() {
                    tail.push(Span::dim(" · "));
                    tail.push(Span::dim(context.to_string()));
                }
            }
        } else if include_context {
            if let Some(context) = context.as_deref() {
                tail.push(Span::dim(context.to_string()));
            }
        }
        tail
    };
    let context_present = context.is_some();
    let mut tail = make_tail(context_present);
    let left_width: usize = spans.iter().map(Span::width).sum();
    let tail_width: usize = tail.iter().map(Span::width).sum();
    // One-way priority, independent of the exact width: context, then cwd.
    if indicator.is_some()
        && context_present
        && width < left_width + tail_width + MIN_FOOTER_CWD_WIDTH
    {
        tail = make_tail(false);
    }
    let tail_width: usize = tail.iter().map(Span::width).sum();
    // A visible cwd needs one reserved separator before a right indicator.
    // Without it a path that exactly consumes its budget produces
    // `/workPlan mode`, and truncation can no longer recover that boundary.
    let available = width.saturating_sub(left_width + tail_width);
    let path_separator = usize::from(!tail.is_empty() && available > 0);
    let budget = available.saturating_sub(path_separator);
    let path = Line::new(vec![Span::new(
        cwd.to_string(),
        footer_theme_style(
            &["string", "markup.underline.link"],
            palette::FOOTER_CWD,
        ),
    )])
    .truncated(budget);
    let path_width = path.width();
    spans.extend(path.spans);
    if path_width > 0 && path_separator > 0 {
        spans.push(Span::raw(" "));
    }
    if context_present {
        let gap = width.saturating_sub(left_width + path_width + path_separator + tail_width);
        if gap > 0 {
            spans.push(Span::raw(" ".repeat(gap)));
        }
    }
    spans.extend(tail);
    Line::new(spans).truncated(width)
}

fn footer_theme_style(scopes: &[&str], fallback: Color) -> Style {
    let ground = super::ground::current();
    let color_level = ground.palette().map_or_else(
        palette::color_level_from_env,
        palette::TerminalPalette::color_level,
    );
    footer_theme_style_on(scopes, fallback, ground, color_level)
}

#[cfg(test)]
pub(crate) fn footer_theme_style_for_palette(
    scopes: &[&str],
    fallback: Color,
    terminal_palette: Option<palette::TerminalPalette>,
) -> Style {
    let color_level = terminal_palette.map_or(
        palette::ColorLevel::TrueColor,
        palette::TerminalPalette::color_level,
    );
    footer_theme_style_on(scopes, fallback, Ground::from(terminal_palette), color_level)
}

/// The footer's style for the model (or the folder) on `ground` at
/// `color_level`: its role — `fallback` — under a named theme in the marks
/// look, under the `terminal` theme in the ZeroCode window (where the role
/// is the window's own ink, `footer_theme_style_in`), and on a ground known
/// only by its lightness, where the `terminal` theme then draws the role's
/// light-ground pair on a light ground (a syntax theme's colour is fitted
/// only against a measured body ink); else the syntax theme's colour for
/// `scopes`, softened as codex softens it.
pub(crate) fn footer_theme_style_on(
    scopes: &[&str],
    fallback: Color,
    ground: Ground,
    color_level: palette::ColorLevel,
) -> Style {
    footer_theme_style_in(scopes, fallback, ground, color_level, palette::window_lifts_slot_colours())
}

/// [`footer_theme_style_on`] in the ZeroCode window (`window`) or another
/// terminal. In the window the `terminal` theme's footer is its roles, which
/// the window's own ink draws ([`super::ansi::Role::terminal_ink_in`]), not
/// the syntax theme's colours: a change of the window's theme reaches the
/// model and the folder, and the footer's only colours are its mode marks.
pub(crate) fn footer_theme_style_in(
    scopes: &[&str],
    fallback: Color,
    ground: Ground,
    color_level: palette::ColorLevel,
    window: bool,
) -> Style {
    let named_theme = !super::theme::is_terminal() && color_level != palette::ColorLevel::Ansi16;
    let window_roles = window && super::theme::is_terminal();
    if named_theme || window_roles || matches!(ground, Ground::Lightness { .. }) {
        return Style::new().fg(fallback);
    }
    let terminal_palette = ground.palette();
    super::highlight::foreground_style_for_scopes_with_level(scopes, terminal_palette, color_level)
        .map_or_else(
            || Style::new().fg(fallback),
            |style| {
                let mut style = palette::soften_status_line_style(style);
                if let Some(fg) = style.fg {
                    style.fg = Some(palette::ensure_marks_fg_contrast(
                        terminal_palette,
                        fg,
                        palette::TerminalPalette::background,
                    ));
                }
                style
            },
        )
}

/// Join the ordinary cwd with `ZeroCode`'s measured worktree identity.
///
/// The footer renders this as its existing location span, so both halves reuse
/// the same theme-derived, status-line-softened colour instead of creating a
/// fourth colour axis. Worktree identity comes first so a long cwd yields
/// before the new context does. `None` is byte-identical to the Codex footer.
#[must_use]
pub fn footer_location(cwd: &str, worktree_context: Option<&str>) -> String {
    let worktree_context = worktree_context.map(str::trim).filter(|value| !value.is_empty());
    match (cwd.is_empty(), worktree_context) {
        (_, None) => cwd.to_string(),
        (true, Some(context)) => context.to_string(),
        (false, Some(context)) => format!("{context} · {cwd}"),
    }
}

/// Kind of live background entry rendered below the footer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveTaskKind {
    Agent,
    Shell,
}

/// One live background agent or shell rendered in the footer's task list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveTaskRow {
    pub kind: LiveTaskKind,
    pub label: String,
    pub detail: String,
    pub elapsed: Duration,
    pub tool_calls: Option<u64>,
    pub quiet: bool,
    /// The link to this row by its helper's or shell's id, where a click on
    /// it can open it ([`Hyperlink::run_row`], t-167212); `None` elsewhere.
    pub link: Option<Hyperlink>,
}

/// 뷰포트 한 프레임의 재료.
pub struct Frame<'a> {
    pub composer: &'a Composer,
    pub effort_tier: Option<EffortTier>,
    /// The footer's permission mark — the mode's name while the session may
    /// run anything, else `None`.
    pub permission: Option<&'a str>,
    /// The person's `statusLine` line, which stands where the model row
    /// would ([`super::status_line`]).
    pub status_line: Option<&'a str>,
    pub now: Instant,
    pub status: Option<&'a Status>,
    /// Pending steers and Tab-queued follow-ups. Codex places this between
    /// the status row and the composer; it is live bottom-pane state, never a
    /// history cell.
    pub pending_input: Option<&'a [Line]>,
    /// **활성 셀 칸** — 아직 커밋되지 않은 셀 하나가 사는 자리다. 지금 도는
    /// 도구 셀([`super::tools::ToolGroup`]) 이거나 스트림의 미확정 꼬리
    /// ([`super::cells::MarkdownStream::tail`]) 이고, 둘 다 매 프레임 다시
    /// 그린다 — 뷰포트이므로 append-only 히스토리 계약을 건드리지 않는다.
    ///
    /// 자리는 codex `chatwidget/rendering.rs::as_renderable` 그대로다: 활성
    /// 셀이 먼저, 그 아래 `top: 1` 을 띄운 bottom pane(상태·컴포저·푸터).
    pub active: Option<&'a [Line]>,
    /// 활성 셀이 **스트림 꼬리**인가. 참이면 Working 줄을 감춘다 — codex
    /// `chatwidget/streaming.rs::sync_active_stream_tail` 이 꼬리를 세울 때마다
    /// `bottom_pane.hide_status_indicator()` 를 부른다("Hide the status
    /// indicator while leaving task-running state untouched" — esc 는 그대로
    /// 턴을 끊는다).
    pub tail_owns_slot: bool,
    /// The active cell is an answer being written: when it is taller than
    /// the rows it may take, its newest rows are the ones kept
    /// (`clip_newest`) — the words arriving now, not the ones read already.
    pub active_keeps_newest: bool,
    pub dialog: Option<&'a Dialog>,
    /// 떠 있는 `AskUserQuestion` 오버레이. 보기가 있으면 뷰포트를 통째로 쓰고,
    /// 자유 서술 또는 활성 Other 행이면 컴포저가 답을 받는다.
    pub question: Option<&'a Question>,
    /// 뷰포트를 통째로 가져가는 번호 피커(`/model`).
    pub picker: Option<&'a Picker>,
    /// 뷰포트를 통째로 가져가는 `/resume` 화면. 번호 피커와 달리 자기 크롬
    /// (검색 줄·툴바·진행 구분선·두 줄 힌트)을 들고 있어서 [`Picker`] 가
    /// 아니다 — codex 도 `resume_picker.rs` 를 `list_selection_view` 와 따로
    /// 둔다.
    pub sessions: Option<&'a crate::tui::sessions::SessionPicker>,
    /// The empty conversation's page ([`super::start`]): while it stands the
    /// composer is drawn in its middle, not on the floor.
    pub start: Option<&'a super::start::StartPage>,
    /// What was said before the page's first frame — a startup warning —
    /// drawn under the page's keys until the page ends.
    pub start_notes: &'a [Line],
    /// 뷰포트를 통째로 가져가는 페이저(Ctrl+T 트랜스크립트). 피커와 달리
    /// 고르는 목록이 아니라 이미 접힌 줄들이라 `Line` 을 그대로 받는다 —
    /// 여기서 다시 자르면 도구 본문을 펴 보러 연 화면이 또 접힌다.
    pub pager: Option<&'a [Line]>,
    /// 컴포저 아래(푸터 자리)의 슬래시 자동완성 팝업.
    pub popup: Option<&'a Popup>,
    /// 컴포저 아래(푸터 자리)의 `@` 팝업 — 파일·스킬·볼트 페이지. 슬래시
    /// 팝업과 같은 자리를 쓰고, `@` 토큰이 있으면 이것이 이긴다(codex
    /// `sync_command_popup` 도 `@` 토큰 앞에서 명령 팝업을 접는다).
    pub mention: Option<&'a super::mention::MentionPopup>,
    /// The `?` card ([`super::shortcuts::card`]), grown above the composer
    /// while it is open; cut to the rows the frame has.
    pub shortcuts: Option<&'a [Line]>,
    /// The F2 viewer's page (the rows [`super::warnings::Viewer`] laid out). It takes
    /// the viewport as the pager does — the draft waits under it.
    pub warnings: Option<&'a [Line]>,
    /// What the footer's second row says ([`super::footer_hints::hint_row`]).
    pub hints: super::footer_hints::FooterHints,
    pub model: &'a str,
    pub effort: &'a str,
    /// The footer's word for a model swap on the wire, while one stands.
    pub model_note: Option<&'a str>,
    pub cwd: &'a str,
    pub context_left: Option<u8>,
    pub context_used_tokens: Option<u64>,
    pub live_tasks: &'a [LiveTaskRow],
    pub plan_mode: bool,
    pub goal_status: Option<crate::goal::GoalFooterStatus>,
    pub loop_status: Option<&'a str>,
    pub width: usize,
    /// 뷰포트가 쓸 수 있는 최대 높이 — 피커가 목록 창을 여기에 맞춘다. 팝업·질문처럼 화면
    /// 위를 덮는 것이 떠 있는 동안은 화면을 밀지 않고 쓸 수 있는 예산이라 화면보다 작다.
    pub max_rows: usize,
    /// painter 가 그리는 가장 큰 높이(`Painter::max_height`) — 이보다 아래 행은 그려지지
    /// 않는다. 작성창은 `max_rows` 가 아니라 이 높이에 맞춰 자른다: 예산은 팝업이 열릴 때마다
    /// 줄지만 그때 화면은 그대로이고, 예산에 맞추면 팝업이 열린 순간 여러 줄짜리 초안이
    /// 쪼그라든다.
    pub max_height: usize,
}

/// 프레임을 줄들과 커서 좌표로 편다. 커서가 `None` 이면 숨긴다.
#[must_use]
pub fn build(frame: &Frame<'_>) -> (Vec<Line>, Option<(u16, u16)>) {
    let built = build_parts(frame);
    (built.rows, built.cursor)
}

/// A built frame: its rows, the cursor in them, and where the work ends.
#[derive(Debug)]
pub struct Built {
    pub rows: Vec<Line>,
    /// `None` hides the cursor.
    pub cursor: Option<(u16, u16)>,
    /// How many of `rows`, from the first, say the work in progress — the
    /// active cell and the working row. The rest is the composer's: pending
    /// input, the field, the footer. Zero for a surface that takes the whole
    /// viewport, and for an idle bottom pane.
    pub work_rows: usize,
}

/// [`build`], with the count of rows that are the work in progress — what
/// the caller may stand under the transcript while the rest keeps the floor
/// ([`super::painter::Painter::set_lifted_height`]).
#[must_use]
pub fn build_parts(frame: &Frame<'_>) -> Built {
    build_with_model_band(frame, None, 0, None)
}

fn build_question(
    frame: &Frame<'_>,
    question: &Question,
    focus: Color,
) -> (Vec<Line>, Option<(u16, u16)>) {
    if !question.is_freeform() && !question.is_other_input() {
        return (question.lines_with_focus(frame.width, frame.max_rows, focus), None);
    }
    // 자유 서술과 Other — codex 도 이 갈래에서는 오버레이 안의 컴포저가
    // 답을 받는다(`…__freeform.snap`: 질문 아래 `› Type your answer`). Other는
    // 목록까지 남기고 같은 컴포저를 그 아래에 둔다.
    let footer = question.footer_lines_with_focus(frame.width, focus);
    let mut head = question.head_with_focus(frame.width, focus);
    // 컴포저의 몫은 화면이 줄 수 있는 높이에서 나머지를 뺀 것이다: 머리와 푸터, 그 앞뒤의 빈
    // 줄 둘, 그리고 Other 는 목록의 앞뒤 빈 줄과 목록 한 줄까지, 여러 개 고르기면 그 아래
    // `Next` 줄까지. 긴 답은 그 안에서 스크롤된다.
    let others = head.len()
        + footer.len()
        + usize::from(question.next_row.is_some())
        + if question.is_other_input() { 4 } else { 2 };
    let (lines, (col, row)) = frame.composer.render_with_effort(
        frame.width,
        ANSWER_PLACEHOLDER,
        frame.effort_tier,
        frame.max_height.saturating_sub(others),
    );
    let mut rows = if question.is_other_input() {
        question.option_body_with_focus(
            frame.width,
            frame.max_rows,
            lines.len() + 1 + footer.len(),
            focus,
        )
    } else {
        head.push(Line::empty());
        head
    };
    let composer_row = u16::try_from(rows.len()).unwrap_or(0);
    rows.extend(lines);
    rows.push(Line::empty());
    rows.extend(footer);
    (rows, Some((col, composer_row + row)))
}

pub(super) fn build_with_model_band(
    frame: &Frame<'_>, model_band: Option<Style>, skipped: usize, command_room: Option<usize>,
) -> Built {
    let focus = palette::COMMAND_TOKEN;
    // A surface that takes the viewport is one block: none of its rows is
    // the work in progress.
    let whole = |(rows, cursor): (Vec<Line>, Option<(u16, u16)>)| Built { rows, cursor, work_rows: 0 };
    if let Some(dialog) = frame.dialog {
        return whole((dialog.lines_with_focus(frame.width, focus), None));
    }
    if let Some(picker) = frame.picker {
        return whole((picker.lines_with_focus(frame.width, frame.max_rows, focus, model_band), None));
    }
    if let Some(sessions) = frame.sessions {
        return whole((sessions.lines(frame.width, frame.max_rows), None));
    }
    if let Some(pager) = frame.pager {
        return whole((pager.to_vec(), None));
    }
    if let Some(question) = frame.question {
        return whole(keep_caret_in_view(build_question(frame, question, focus), frame.max_height));
    }
    if let Some(page) = frame.warnings {
        return whole((page.to_vec(), None));
    }
    if let Some(built) = frame.start.and_then(|page| build_start_page(frame, page, focus)) {
        return whole(keep_caret_in_view(built, frame.max_height));
    }
    let (rows, cursor, work_rows) = build_bottom_pane(frame, focus, skipped, command_room);
    let built = rows.len();
    let (rows, cursor) = keep_caret_in_view((rows, cursor), frame.max_height);
    // Rows cut to keep the caret in view come off the top, so the work loses
    // them first.
    let work_rows = work_rows.saturating_sub(built - rows.len());
    Built { rows, cursor, work_rows }
}

/// The start page's rows, or `None` when the pane cannot hold it — the bottom
/// pane is drawn then. The composer is the bottom pane's own, at the page's
/// column; a suggestion list takes the rows under it as it takes the footer's.
fn build_start_page(frame: &Frame<'_>, page: &super::start::StartPage, focus: Color) -> Option<super::start::Drawn> {
    let (_, column) = page.column(frame.width);
    let under = |rows: Vec<Line>| {
        let mut all = vec![Line::empty()];
        all.extend(rows);
        all
    };
    let popup = if let Some(mention) = frame.mention {
        Some(under(mention.lines(column, focus)))
    } else {
        frame.popup.map(|popup| under(popup.lines_with_focus(column, focus)))
    };
    // The page's own rows around the field: the heading, the blank under it,
    // the where row and a blank row above and below.
    let around = super::start::MIN_ROWS.saturating_sub(3);
    let (composer, caret) = frame.composer.render_with_effort(
        column,
        PLACEHOLDER,
        frame.effort_tier,
        frame.max_rows.saturating_sub(around),
    );
    let where_row = match frame.status_line {
        Some(custom) => custom_footer(custom, frame.permission, column),
        None => footer(
            frame.model,
            frame.effort,
            frame.model_note,
            frame.cwd,
            column,
            None,
            None,
            frame.plan_mode,
            frame.goal_status,
            frame.loop_status,
            frame.permission,
            frame.effort_tier.map(EffortTier::caret_span),
        ),
    };
    super::start::lines(
        page,
        super::start::Parts {
            width: frame.width,
            rows: frame.max_rows,
            composer,
            caret,
            popup,
            where_row,
            notes: frame.start_notes,
            version: env!("CARGO_PKG_VERSION"),
        },
    )
}

/// 커서가 있는 행이 `max_height` 안에 들도록 그 위의 행을 덜어 낸다. painter 는 그 높이 밑의 행을
/// 그리지 않고, 캐럿이 그려지지 않은 행에 서면 사람은 자기가 치는 글을 볼 수 없다. 아래 창의
/// 붙박이 줄들(빈 줄·상태·푸터)만으로도 화면보다 높은 아주 낮은 화면이나, 대기 입력이 화면만큼
/// 쌓인 경우에만 걸린다 — 작성창은 그 줄들과 다투면 늘 이긴다. 작성창 자신은 이미 남는 높이에
/// 맞춰 스크롤되어 있으니 덜어 내는 것은 언제나 그 위의 여백·상태·대기 입력이다.
fn keep_caret_in_view(
    (mut rows, cursor): (Vec<Line>, Option<(u16, u16)>),
    max_height: usize,
) -> (Vec<Line>, Option<(u16, u16)>) {
    let Some((col, row)) = cursor else {
        return (rows, None);
    };
    let cut = (usize::from(row) + 1).saturating_sub(max_height).min(rows.len());
    if cut == 0 {
        return (rows, cursor);
    }
    rows.drain(..cut);
    let row = row.saturating_sub(u16::try_from(cut).unwrap_or(u16::MAX));
    (rows, Some((col, row)))
}

/// The bottom pane — status, the `?` card, pending input, the composer and
/// the two footer rows — with the active cell above it. The count is the
/// rows, from the first, that are the work in progress: the active cell and
/// the status rows ([`Built::work_rows`]).
fn build_bottom_pane(
    frame: &Frame<'_>, focus: Color, skipped: usize, command_room: Option<usize>,
) -> (Vec<Line>, Option<(u16, u16)>, usize) {
    // The bottom pane first — its height decides how many rows the active
    // cell above it may take (`clip_active`).
    let mut rows: Vec<Line> = Vec::new();
    let status = frame.status.filter(|_| !frame.tail_owns_slot);
    if let Some(status) = status {
        rows.push(Line::empty());
        rows.push(status.line(frame.width));
        rows.extend(status.detail_lines(frame.width));
    }
    let status_rows = rows.len();
    let mut below: Vec<Line> = vec![Line::empty()];
    if let Some(pending_input) = frame.pending_input.filter(|lines| !lines.is_empty()) {
        below.extend(
            pending_input
                .iter()
                .map(|line| line.clone().truncated(frame.width)),
        );
    }
    below.push(Line::empty());
    let composer_offset = below.len();
    // 컴포저 아래의 줄들을 먼저 짓는다 — 컴포저는 화면이 줄 수 있는 높이에서 자기 위아래의
    // 줄들을 뺀 만큼만 쓰고, 초안이 그보다 길면 상자 안에서 스크롤한다. painter 가 화면 밑을
    // 자르게 두면 긴 초안의 끝, 곧 캐럿이 그려지지 않는다(t-17194).
    //
    // One running helper is said in one place (t-164368). While its own row
    // stands under `Working`, which says more than a row of the run list (its
    // model, how long it has said nothing, a worker in a tab of its own), the
    // list names only the shells.
    let shells: Vec<LiveTaskRow>;
    let tasks = if status.is_some_and(|status| status.names_helpers) {
        shells = frame.live_tasks.iter().filter(|task| task.kind == LiveTaskKind::Shell).cloned().collect();
        &shells[..]
    } else {
        frame.live_tasks
    };
    let core_above = rows.len() + composer_offset;
    let under = rows_under_the_composer(frame, focus, core_above, tasks);
    let room = frame
        .max_height
        .saturating_sub(core_above + under.len());
    let (lines, (col, row)) = frame.composer.render_with_effort(
        frame.width,
        PLACEHOLDER,
        frame.effort_tier,
        room,
    );
    below.extend(lines);
    below.extend(under);
    // Codex `composer_layout.rs`: the card grows above the composer and
    // yields its own rows when the pane is short — the composer, the footer
    // and the cursor never move for it.
    if let Some(card) = frame.shortcuts {
        let room = frame.max_rows.saturating_sub(rows.len() + below.len() + 1);
        if room > 0 {
            rows.push(Line::empty());
            rows.extend(super::shortcuts::fit(card, room));
        }
    }
    let composer_row = u16::try_from(rows.len() + composer_offset).unwrap_or(0);
    rows.extend(below);
    // 활성 셀이 먼저 — codex 는 그 위에 빈 줄 하나(`top: 1`)를 띄운다.
    let Some(active) = frame.active.filter(|active| !active.is_empty()) else {
        return (rows, Some((col, composer_row + row)), status_rows);
    };
    // 아래 창이 이미 화면을 채웠다 — 긴 초안이 남는 높이를 다 쓴 때다. 활성 셀 위의 빈 줄
    // 하나도 놓을 자리가 없고, 놓으면 푸터의 마지막 줄이 화면 밑으로 밀려난다.
    if rows.len() >= frame.max_height {
        return (rows, Some((col, composer_row + row)), status_rows);
    }
    let budget = frame.max_rows.saturating_sub(rows.len() + 1);
    let mut head: Vec<Line> = Vec::with_capacity(active.len().min(budget) + 1);
    head.push(Line::empty());
    let clipped = if let Some(room) = command_room {
        // Always keep the command. Only its live tail borrows spare rows.
        let visible = room.saturating_sub(rows.len() + 1).max(1).min(budget);
        active.iter().take(visible).cloned().collect()
    } else if frame.active_keeps_newest {
        clip_newest(active, budget, skipped)
    } else {
        clip_active(active, budget)
    };
    head.extend(clipped.into_iter().map(|line| line.truncated(frame.width)));
    let composer_row = composer_row + u16::try_from(head.len()).unwrap_or(u16::MAX);
    let work_rows = head.len() + status_rows;
    head.extend(rows);
    (head, Some((col, composer_row + row)), work_rows)
}

/// Fit `text` into an exact `target_cols` display-column slot (handles wide CJK
/// glyphs accurately instead of padding by scalar count).
fn fit_display_column(clean: &str, target_cols: usize) -> String {
    let mut out = String::with_capacity(target_cols + 4);
    let mut cols = 0usize;
    for ch in clean.chars() {
        let w = super::ansi::char_width(ch);
        if cols + w > target_cols {
            break;
        }
        out.push(ch);
        cols += w;
    }
    while cols < target_cols {
        out.push(' ');
        cols += 1;
    }
    out
}

fn footer_live_task_row(
    task: &LiveTaskRow,
    clean_label: &str,
    label_cols: usize,
    width: usize,
) -> Line {
    let (glyph, glyph_style) = match task.kind {
        LiveTaskKind::Agent => ("○ ", Style::new().fg(Color::CYAN)),
        LiveTaskKind::Shell => ("$ ", Style::new().fg(palette::NOTICE_WARN)),
    };
    let elapsed = core_types::helper_run::elapsed_compact(task.elapsed.as_secs());
    let right_text = match (task.kind, task.tool_calls, task.quiet) {
        (LiveTaskKind::Agent, _, true) => format!("{elapsed} · quiet"),
        (LiveTaskKind::Agent, Some(calls), false) if calls > 0 => {
            let noun = if calls == 1 { "tool" } else { "tools" };
            format!("{elapsed} · {calls} {noun}")
        }
        (LiveTaskKind::Agent, _, false) => elapsed,
        (LiveTaskKind::Shell, _, _) => format!("{elapsed} · running"),
    };
    let right_style = if task.quiet {
        Style::new().fg(palette::NOTICE_WARN)
    } else {
        Style::new().dim()
    };
    let label_col = fit_display_column(clean_label, label_cols);
    let prefix_w = 2 + super::ansi::str_width(glyph) + label_cols + 1;
    let right_w = super::ansi::str_width(&right_text);
    let detail_budget = width.saturating_sub(prefix_w + right_w + 2);
    let detail_clean = crate::util::ansi::sanitize_inline(&task.detail);
    let detail = Line::from_text(&detail_clean).truncated(detail_budget);
    let detail_w = detail.width();

    let mut spans = vec![
        Span::raw("  "),
        Span::new(glyph, glyph_style),
        Span::new(format!("{label_col} "), Style::new().dim()),
    ];
    spans.extend(detail.spans);
    let used_w = prefix_w + detail_w;
    if width > used_w + right_w {
        spans.push(Span::raw(" ".repeat(width - used_w - right_w)));
        spans.push(Span::new(right_text, right_style));
    }
    // The whole row but its indent is the link, so a click anywhere on it
    // opens it (t-167212).
    if let Some(link) = &task.link {
        for span in spans.iter_mut().skip(1) {
            span.link = Some(link.clone());
        }
    }
    Line::new(spans).truncated(width)
}

/// Live roster of running subagents and background shells under `● main`,
/// placed right below the footer so background work is visibly active.
///
/// Height and column widths are derived dynamically from the remaining viewport
/// height (`row_budget`) and the actual task labels/terminal width so the
/// composer and active stream keep full quality at every pane size.
fn footer_live_roster(frame: &Frame<'_>, tasks: &[LiveTaskRow], row_budget: usize) -> Vec<Line> {
    // Need at least 3 rows for: blank separator + `● main` header + 1 task row.
    if tasks.is_empty() || row_budget < 3 {
        return Vec::new();
    }
    let width = frame.width;
    let task_slots = row_budget.saturating_sub(2);
    let needs_overflow = tasks.len() > task_slots;
    let shown = if needs_overflow {
        task_slots.saturating_sub(1)
    } else {
        tasks.len()
    };
    if shown == 0 {
        return Vec::new();
    }

    // Derive the label column dynamically from visible labels, capped to a
    // quarter of the pane width so detail + elapsed stay readable.
    let label_cap = (width / 4).max(1);
    let clean_labels: Vec<String> = tasks[..shown]
        .iter()
        .map(|task| match task.kind {
            LiveTaskKind::Agent => crate::util::ansi::sanitize_inline(&task.label),
            LiveTaskKind::Shell => "shell".to_string(),
        })
        .collect();
    let label_cols = clean_labels
        .iter()
        .map(|label| super::ansi::str_width(label))
        .max()
        .unwrap_or(0)
        .min(label_cap);

    // Yield automatically when the terminal is too narrow to show a task row
    // cleanly alongside its indent, glyph, label, and elapsed text.
    let min_row_width = 2 + 2 + label_cols + 1 + 8;
    if width < min_row_width {
        return Vec::new();
    }

    let mut rows = Vec::with_capacity(shown + 3);
    rows.push(Line::empty());

    // Header row: `  ● main` with live turn state on the right when it fits.
    let main_right = frame.status.map_or_else(
        || "idle · waiting on background".to_string(),
        |s| format!("working {}", core_types::helper_run::elapsed_compact(s.elapsed.as_secs())),
    );
    let main_left = vec![
        Span::raw("  "),
        Span::new("● ", Style::new().fg(Color::GREEN)),
        Span::bold("main"),
    ];
    let left_w: usize = main_left.iter().map(Span::width).sum();
    let right_w = super::ansi::str_width(&main_right);
    let mut head_spans = main_left;
    if width > left_w + right_w + 2 {
        head_spans.push(Span::raw(" ".repeat(width - left_w - right_w)));
        head_spans.push(Span::dim(main_right));
    }
    rows.push(Line::new(head_spans).truncated(width));

    for (task, clean_label) in tasks[..shown].iter().zip(clean_labels.iter()) {
        rows.push(footer_live_task_row(task, clean_label, label_cols, width));
    }

    if needs_overflow {
        let extra = tasks.len() - shown;
        rows.push(
            Line::new(vec![
                Span::raw("  "),
                Span::dim(format!("… +{extra} more · {} agents", super::keymap::KEY_AGENTS)),
            ])
            .truncated(width),
        );
    }

    rows
}

/// A session that may run anything says so first, in the warn tint
/// (t-48216): nothing on screen showed Full Access before.
fn permission_badge(permission: Option<&str>) -> Vec<Span> {
    permission.map_or_else(Vec::new, |permission| {
        vec![
            Span::new(
                format!("{} {permission}", super::style::glyphs().permission_mark),
                Style::new().fg(palette::NOTICE_WARN),
            ),
            Span::raw(FOOTER_MARK_GAP),
        ]
    })
}

/// The footer's first row when the person's `statusLine` printed one: the
/// permission mark, which a session that may run anything always shows, then
/// their line.
fn custom_footer(custom: &str, permission: Option<&str>, width: usize) -> Line {
    let mut spans = vec![Span::raw("  ")];
    spans.extend(permission_badge(permission));
    spans.push(Span::raw(custom.to_string()));
    Line::new(spans).truncated(width)
}

/// 컴포저 아래의 줄들 — 빈 줄 하나, 그리고 팝업이나(없으면) 푸터. 실행 목록은 `tasks`를 적는다.
fn rows_under_the_composer(frame: &Frame<'_>, focus: Color, core_above: usize, tasks: &[LiveTaskRow]) -> Vec<Line> {
    let mut under: Vec<Line> = vec![Line::empty()];
    // 팝업은 푸터 자리에 앉는다 — 캡처의 `/model` 프레임이 그 자리에서
    // 모델·cwd 줄을 밀어냈다. 둘째 줄도 함께 밀려난다.
    if let Some(mention) = frame.mention {
        under.extend(mention.lines(frame.width, focus));
    } else if let Some(popup) = frame.popup {
        under.extend(popup.lines_with_focus(frame.width, focus));
    } else {
        under.clear();
        // Reserve minimum composer box (top border + 1 line + bottom border = 3)
        // plus rows already above the composer and base footer rows, then allow
        // the live roster at most a quarter of the remaining viewport height.
        let roster_budget = |base_under: usize| -> usize {
            let remaining = frame
                .max_height
                .saturating_sub(core_above + 3 + base_under);
            remaining / 4
        };
        // Keep two rows beneath the composer in both idle and active turns so
        // starting or finishing a turn never shifts the input box vertically:
        // row one is the model/cwd footer and row two holds the mode's hints
        // (and any warnings/background badges).
        under.push(footer_row(frame));
        under.push(super::footer_hints::hint_row(frame.hints, frame.width));
        if matches!(
            frame.hints.mode,
            super::footer_hints::HintMode::Empty
                | super::footer_hints::HintMode::Draft
                | super::footer_hints::HintMode::Running { .. }
                | super::footer_hints::HintMode::Queue(_)
        ) {
            let budget = roster_budget(under.len());
            under.extend(footer_live_roster(frame, tasks, budget));
        }
    }
    under
}

/// The footer's first row: the person's `statusLine` when it printed one,
/// else the model row.
fn footer_row(frame: &Frame<'_>) -> Line {
    match frame.status_line {
        Some(custom) => custom_footer(custom, frame.permission, frame.width),
        None => footer(
            frame.model,
            frame.effort,
            frame.model_note,
            frame.cwd,
            frame.width,
            frame.context_left,
            frame.context_used_tokens,
            frame.plan_mode,
            frame.goal_status,
            frame.loop_status,
            frame.permission,
            frame.effort_tier.map(EffortTier::caret_span),
        ),
    }
}

/// The active cell's lines that fit above the bottom pane.
///
/// The head is the active cell, then the bottom pane, and the painter caps it
/// at the screen; a cell taller than the rows the bottom pane leaves used to
/// push the composer off the bottom of the pane — `Edited 5 files (+27 -10)`
/// with its five diffs filled a 24-row pane to the last row and the input
/// line was gone (2026-09-07 23:35, t-3063). No cell moves the head: the cell
/// keeps its first rows and says how many it does not show; the whole cell is
/// in history once it commits, and Ctrl+T shows it whole meanwhile.
fn clip_active(active: &[Line], budget: usize) -> Vec<Line> {
    if active.len() <= budget {
        return active.to_vec();
    }
    let shown = budget.saturating_sub(1);
    let mut lines: Vec<Line> = active[..shown].to_vec();
    if budget > 0 {
        lines.push(Line::new(vec![Span::dim(strings::more_lines(
            active.len() - shown,
        ))]));
    }
    lines
}

/// [`clip_active`] for a cell whose newest rows matter most — an answer being
/// written: the count of the rows not shown stands first, then the last rows.
fn clip_newest(active: &[Line], budget: usize, skipped: usize) -> Vec<Line> {
    if skipped == 0 && active.len() <= budget {
        return active.to_vec();
    }
    let shown = budget.saturating_sub(1).min(active.len());
    let mut lines: Vec<Line> = Vec::with_capacity(shown + 1);
    if budget > 0 {
        lines.push(Line::new(vec![Span::dim(strings::more_lines(skipped + active.len() - shown))]));
    }
    lines.extend(active[active.len() - shown..].iter().cloned());
    lines
}

/// The keep-list of slash commands — the `?` card's last section
/// ([`super::shortcuts::card`]), where codex prints `/keymap customize`.
#[must_use]
pub fn shortcut_card() -> Vec<String> {
    let catalog_row = |command: crate::slash::Slash| format!("{:<22}{}", command.name(), command.description());
    vec![
        "/model [alias]        switch model — no alias opens the model + effort picker".to_string(),
        "/permissions <mode>   read-only · workspace-write · danger-full-access".to_string(),
        "/plan off|on          approve the plan · back to plan mode".to_string(),
        format!("/fast                 {}", super::fast::COMMAND_DESCRIPTION),
        format!("/thinking             {}", super::strings::THINKING_COMMAND_DESCRIPTION),
        "/theme [name]         choose zo's color theme — no name opens the picker".to_string(),
        "/new [name]           start a new chat — optional name".to_string(),
        "/resume [id]          resume a saved chat — no id opens the picker".to_string(),
        "/find [text]          search saved conversation and tool output".to_string(),
        "/diff                 review this turn’s recorded file changes".to_string(),
        "/fork [name]          fork this chat into independent saved history".to_string(),
        "/rename <name>        rename this saved chat".to_string(),
        "/export <new-file>    export this chat as JSONL".to_string(),
        "/copy                 copy the last answer as markdown".to_string(),
        "/compact [focus]      compact the conversation".to_string(),
        "/rewind [list|N|turn] preview recovery · list checkpoints · legacy file restore".to_string(),
        "/goal [command]       persistent goal · bounded autonomous gates · read-only without --allow-writes unless Full Access".to_string(),
        "/loop [command]       bounded count · interval · file-watch loops · read-only without --allow-writes unless Full Access".to_string(),
        "/status               model · permissions · effort · session · context".to_string(),
        "/context              what fills the context window · when it compacts".to_string(),
        catalog_row(crate::slash::Slash::Harness),
        catalog_row(crate::slash::Slash::Result),
        "/warnings             this conversation's warnings, one page each (F2 too)".to_string(),
        "/help                 this list          /exit  quit (Ctrl-D too)".to_string(),
        "/clear [name]         clear terminal + start a new chat".to_string(),
        "//text                send a literal leading slash".to_string(),
        "@name                 mention a file, skill or vault page — ↑↓ pick · tab/enter insert · esc close".to_string(),
    ]
}

/// 집 폴더(`HOME`) 아래의 cwd 는 `~/…` 로 줄이고, 그 밖의 경로는 그대로 둔다 —
/// 푸터와 상태 줄이 쓴다. 집 폴더 이름으로 시작할 뿐인 옆 폴더(`<home>2/…`)는
/// 집 아래가 아니다: 줄인 자리 바로 뒤가 경로 구분자이거나 끝이어야 한다.
#[must_use]
pub fn short_cwd(cwd: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    match cwd.strip_prefix(home.as_str()) {
        Some(rest) if !home.is_empty() && rest.chars().next().is_none_or(std::path::is_separator) => {
            format!("~{rest}")
        }
        _ => cwd.to_string(),
    }
}

/// [`footer_theme_style_on`] with a palette handed in alone — measured, or
/// nothing known.
#[cfg(test)]
pub(crate) fn footer_theme_style_with_level(
    scopes: &[&str],
    fallback: Color,
    terminal_palette: Option<palette::TerminalPalette>,
    color_level: palette::ColorLevel,
) -> Style {
    footer_theme_style_on(scopes, fallback, Ground::from(terminal_palette), color_level)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        build, footer, footer_location, palette, selection_rows, shortcut_card, Dialog, Frame,
        Picker, PickerRow, Status, StatusDetailsCapitalization,
    };
    use crate::tui::ansi::{Color, Line, Style};
    use crate::tui::composer::Composer;
    use crate::tui::composer::EffortTier;

    /// A word the model's thinking puts on the working row stands its dwell
    /// before the next takes the row: a word offered sooner waits, the last
    /// one offered wins, and it takes the row at the first clock tick after
    /// the dwell. A word that says more than the row — anything over
    /// `Working`, a heading over `Thinking` — takes it at once; a step back to
    /// `Working` waits, and a block's `Thinking` offered while that waits
    /// leaves the row as it was. `set_header` is at once and drops what
    /// waits; a compaction keeps the row.
    #[test]
    fn a_heading_stands_its_dwell_before_the_next_takes_the_row() {
        use super::HEADER_DWELL;
        use crate::tui::strings::THINKING;
        let at = |status: &mut Status, millis: u64| status.set_elapsed(Duration::from_millis(millis));

        let mut status = Status::working(Duration::ZERO);
        status.offer_header(Some(THINKING));
        assert_eq!(status.header, THINKING, "over Working, at once");
        at(&mut status, 400);
        status.offer_header(Some("Reading the parser"));
        assert_eq!(status.header, "Reading the parser", "a heading over Thinking, at once");

        at(&mut status, 1_000);
        status.offer_header(Some("Checking the lexer"));
        status.offer_header(Some("Comparing the spans"));
        assert_eq!(status.header, "Reading the parser", "a heading over a heading waits its dwell");
        assert_eq!(status.waiting_header(), Some("Comparing the spans"), "the last offer waits");
        let shown_at = Duration::from_millis(400);
        status.set_elapsed(shown_at + HEADER_DWELL.saturating_sub(Duration::from_millis(1)));
        assert_eq!(status.header, "Reading the parser");
        status.set_elapsed(shown_at + HEADER_DWELL);
        assert_eq!(status.header, "Comparing the spans", "the clock past the dwell puts it on the row");
        assert_eq!(status.waiting_header(), None);

        // A block ends (Working is offered) and the next begins a moment
        // later (Thinking): the row keeps its heading, then the next one.
        at(&mut status, 3_500);
        status.offer_header(None);
        assert_eq!(status.header, "Comparing the spans");
        status.offer_header(Some(THINKING));
        assert_eq!(status.waiting_header(), Some(THINKING));
        status.offer_header(Some("Writing the fix"));
        status.set_elapsed(shown_at + HEADER_DWELL + HEADER_DWELL);
        assert_eq!(status.header, "Writing the fix");

        // A block with no heading: Thinking, its end, the next block — no flash.
        let mut quiet = Status::working(Duration::ZERO);
        quiet.offer_header(Some(THINKING));
        at(&mut quiet, 500);
        quiet.offer_header(None);
        assert_eq!(quiet.header, THINKING, "a step back to Working waits");
        quiet.offer_header(Some(THINKING));
        assert_eq!(quiet.waiting_header(), None, "the next block's Thinking leaves the row as it was");
        at(&mut quiet, 10_000);
        assert_eq!(quiet.header, THINKING);
        // Nothing follows: Working takes the row once the dwell is over.
        quiet.offer_header(None);
        assert_eq!(quiet.header, crate::tui::view::Status::DEFAULT_HEADER);

        // set_header is at once and drops what waits.
        let mut direct = Status::working(Duration::ZERO);
        direct.offer_header(Some("Reading the parser"));
        direct.offer_header(Some("Checking the lexer"));
        direct.set_header(Some("Compacting"));
        assert_eq!((direct.header.as_str(), direct.waiting_header()), ("Compacting", None));

        // A compaction keeps the row; what waits takes it after.
        let mut compacting = Status::working(Duration::from_secs(10));
        compacting.offer_header(Some("Reading the parser"));
        compacting.note_stream_phase(runtime::message_stream::types::StreamPhase::Compacting);
        let compacting_word = compacting.header.clone();
        compacting.offer_header(Some("Checking the lexer"));
        at(&mut compacting, 60_000);
        assert_eq!(compacting.header, compacting_word, "the compaction's word stays");
        compacting.note_stream_phase(runtime::message_stream::types::StreamPhase::CompactionEnded);
        at(&mut compacting, 61_000);
        assert_eq!(compacting.header, "Checking the lexer");
    }

    pub(super) fn frame<'a>(composer: &'a Composer, status: Option<&'a Status>) -> Frame<'a> {
        Frame {
            composer,
            effort_tier: None,
            permission: None,
            status_line: None,
            now: Instant::now(),
            status,
            pending_input: None,
            active: None,
            tail_owns_slot: false,
            active_keeps_newest: false,
            dialog: None,
            question: None,
            picker: None,
            sessions: None,
            start: None,
            start_notes: &[],
            pager: None,
            popup: None,
            mention: None,
            shortcuts: None,
            warnings: None,
            hints: crate::tui::footer_hints::FooterHints::default(),
            model: "claude-opus-5",
            effort: "high",
            model_note: None,
            cwd: "/tmp/x",
            context_left: None,
            context_used_tokens: None,
            live_tasks: &[],
            plan_mode: false,
            goal_status: None,
            loop_status: None,
            width: 60,
            max_rows: 39,
            max_height: 39,
        }
    }

    /// The footer's cwd is `~/…` only under the home folder itself: a
    /// sibling whose name starts with the home folder's name stays whole —
    /// it used to come out as `~2/…`.
    #[test]
    fn the_short_cwd_shortens_only_paths_under_the_home_folder() {
        let _lock = crate::test_env_lock();
        let home = std::env::var("HOME").expect("the test harness sets a home");
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(super::short_cwd(&home), "~");
        assert_eq!(super::short_cwd(&format!("{home}{sep}project")), format!("~{sep}project"));
        let sibling = format!("{home}2{sep}project");
        assert_eq!(super::short_cwd(&sibling), sibling);
    }

    /// zo paints its footer through the frame, not through `footer()` alone
    /// (t-48216 captures): a Full Access session at smart shows both marks on
    /// the painted row.
    #[test]
    fn the_painted_footer_wears_the_permission_and_effort_marks() {
        let composer = Composer::new();
        let frame = Frame {
            permission: Some("Full Access"),
            effort_tier: Some(EffortTier::Smart),
            model: "claude-opus-5-5",
            effort: "smart",
            cwd: "/tmp",
            width: 80,
            ..frame(&composer, None)
        };
        let (rows, _) = build(&frame);
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        let footer_row = plain
            .iter()
            .find(|row| row.contains("claude-opus-5-5"))
            .expect("the footer row");
        assert_eq!(
            footer_row.trim_end(),
            format!("  {} Full Access   claude-opus-5-5 ◆ smart · /tmp", crate::tui::style::glyphs().permission_mark),
            "{plain:#?}"
        );
    }

    #[test]
    fn the_idle_viewport_contains_the_bordered_composer() {
        let composer = Composer::new();
        let (rows, cursor) = build(&frame(&composer, None));
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        assert_eq!(plain.len(), 7);
        assert_eq!(plain[0], "");
        assert_eq!(plain[1], "");
        assert_eq!(plain[2], format!("╭{}╮", "─".repeat(58)));
        assert_eq!(plain[3], format!("│› Ask zo to do anything{}│", " ".repeat(35)));
        assert_eq!(plain[4], format!("╰{}╯", "─".repeat(58)));
        assert_eq!(plain[5], "  claude-opus-5 high · /tmp/x");
        assert_eq!(plain[6], "  ← for agents · ? for shortcuts");
        assert_eq!(cursor, Some((3, 3)));
    }

    /// Two-row footer beneath the composer stays fixed in height across idle,
    /// warnings, running turn, and mid-turn drafting so the input box never
    /// jumps vertically when a turn starts or finishes.
    #[test]
    fn the_marks_look_keeps_one_row_under_the_field() {
        use crate::tui::footer_hints::{EnterKey, HintMode};

        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        if !crate::tui::style::in_fresh_run(&format!("{module}::the_marks_look_keeps_one_row_under_the_field")) {
            return;
        }
        crate::tui::style::init(&crate::preferences::Preferences::default());
        let composer = Composer::new();
        let plain = |frame: &Frame<'_>| -> Vec<String> {
            build(frame).0.iter().map(Line::plain).collect()
        };
        let idle = plain(&frame(&composer, None));
        let last = idle.len() - 1;
        assert_eq!(idle[last - 1], "  claude-opus-5 high · /tmp/x");
        assert_eq!(idle[last], "  ← for agents · ? for shortcuts");
        assert!(idle[last - 2].starts_with('╰'), "the two footer rows stand right under the field: {idle:#?}");

        let mut counted = frame(&composer, None);
        counted.hints.warnings = 2;
        let rows = plain(&counted);
        assert!(rows[rows.len() - 1].ends_with("⚠ 2 warnings · f2 to view"), "{rows:#?}");
        assert_eq!(rows[rows.len() - 2], idle[last - 1], "the model row is untouched");
        assert_eq!(rows.len(), idle.len(), "warnings badge does not move the composer");

        // Agents running behind an idle prompt keep their chip on that row too.
        let mut running = frame(&composer, None);
        running.hints.running_agents = 2;
        let rows = plain(&running);
        assert!(rows[rows.len() - 1].ends_with("◇ 2 running · alt+a agents"), "{rows:#?}");
        assert_eq!(rows[rows.len() - 2], idle[last - 1], "the model row is untouched");
        assert_eq!(rows.len(), idle.len(), "agent badge does not move the composer");

        let mut status = Status::working(Duration::from_secs(3));
        let mut running_empty = frame(&composer, Some(&status));
        running_empty.hints.mode = HintMode::Running { live_details: false };
        let rows = plain(&running_empty);
        assert!(rows[rows.len() - 1].contains("esc stop"), "{rows:#?}");
        assert_eq!(rows[rows.len() - 2], idle[last - 1], "the model row stays visible while running: {rows:#?}");
        assert!(rows[rows.len() - 3].starts_with('╰'), "{rows:#?}");

        let mut drafting = Composer::new();
        drafting.insert_str("draft");
        let mut queued = frame(&drafting, Some(&status));
        queued.hints.mode = HintMode::Queue(EnterKey::AddToTurn);
        let rows = plain(&queued);
        assert!(rows[rows.len() - 1].contains("to add to this turn"), "{rows:#?}");
        assert_eq!(rows[rows.len() - 2], idle[last - 1], "the model row stays visible while drafting mid-turn: {rows:#?}");
        assert!(rows[rows.len() - 3].starts_with('╰'), "{rows:#?}");

        // The working row and what hangs under it wear the look's marks.
        assert_eq!(status.line(60).plain(), "✻ Working (3s · esc to interrupt)");
        status.set_details(["cargo test parser".to_string()], StatusDetailsCapitalization::Preserve);
        assert_eq!(status.detail_lines(60)[0].plain(), "  ⎿ cargo test parser");
        // The steps an open fold has taken stand beside the clock.
        status.set_steps(7);
        assert_eq!(status.line(60).plain(), "✻ Working (3s · 7 steps · esc to interrupt)");
        status.set_steps(1);
        status.interruptible = false;
        assert_eq!(status.line(60).plain(), "✻ Working (3s · 1 step)");
    }

    /// Codex `shortcut_help_above_*.snap`: the card grows above the composer;
    /// the composer, row one and the cursor stay where they were.
    #[test]
    fn live_footer_roster_adapts_dynamically_without_overflow_or_control_leaks() {
        let plain = |f: &Frame<'_>| {
            build(f).0.into_iter().map(|line| line.plain()).collect::<Vec<_>>()
        };
        let composer = Composer::new();
        let live = [
            super::LiveTaskRow {
                kind: super::LiveTaskKind::Agent,
                label: "Explore".to_string(),
                detail: "Dockerfile 도구 설치 라인 검색 중".to_string(),
                elapsed: Duration::from_secs(309),
                tool_calls: Some(14),
                quiet: false,
                link: None,
            },
            super::LiveTaskRow {
                kind: super::LiveTaskKind::Shell,
                label: "shell".to_string(),
                detail: "cargo test -p zo-ide".to_string(),
                elapsed: Duration::from_secs(72),
                tool_calls: None,
                quiet: false,
                link: None,
            },
        ];

        // Normal pane: roster shows `● main`, agent, and shell rows.
        let mut roster_frame = frame(&composer, None);
        roster_frame.width = 90;
        roster_frame.hints.running_agents = 1;
        roster_frame.hints.running_shells = 1;
        roster_frame.live_tasks = &live;
        let rows = plain(&roster_frame);
        assert!(rows.iter().any(|row| row.contains("● main") && row.contains("idle · waiting on background")), "{rows:#?}");
        assert!(rows.iter().any(|row| row.contains("○ Explore") && row.contains("5m 09s · 14 tools")), "{rows:#?}");
        assert!(rows.iter().any(|row| row.contains("$ shell") && row.contains("cargo test -p zo-ide") && row.contains("1m 12s · running")), "{rows:#?}");

        // Short pane yields roster so composer & active stream keep space.
        let mut short_pane = frame(&composer, None);
        short_pane.max_height = 10;
        short_pane.live_tasks = &live;
        let short_rows = plain(&short_pane);
        assert!(!short_rows.iter().any(|row| row.contains("● main")), "short pane yields roster: {short_rows:#?}");

        // Narrow pane yields automatically once columns cannot hold a clean row.
        let mut narrow_pane = frame(&composer, None);
        narrow_pane.width = 16;
        narrow_pane.live_tasks = &live;
        let narrow_rows = plain(&narrow_pane);
        assert!(!narrow_rows.iter().any(|row| row.contains("● main")), "narrow pane yields roster: {narrow_rows:#?}");

        // Multiline/control bytes and wide CJK labels stay single-line and bounded.
        let messy = [super::LiveTaskRow {
            kind: super::LiveTaskKind::Agent,
            label: "탐색에이전트\n길어짐".to_string(),
            detail: "line1\r\n\tline2\x1b[31mboom".to_string(),
            elapsed: Duration::from_secs(5),
            tool_calls: Some(1),
            quiet: false,
            link: None,
        }];
        let mut messy_pane = frame(&composer, None);
        messy_pane.width = 60;
        messy_pane.live_tasks = &messy;
        let (built, _) = build(&messy_pane);
        for row in &built {
            let text = row.plain();
            assert!(!text.contains(['\n', '\r', '\t', '\x1b']), "control byte leaked into row: {text:?}");
            assert!(!text.contains("[31m"), "CSI residue leaked into row: {text:?}");
            assert!(row.width() <= messy_pane.width, "row overflowed width {}: {}", messy_pane.width, row.width());
        }
        assert!(
            built.iter().any(|row| row.plain().contains("line2boom")),
            "CSI sequence should be stripped leaving clean text: {:#?}",
            built.iter().map(Line::plain).collect::<Vec<_>>()
        );
        assert_eq!(crate::util::ansi::sanitize_inline("\x1b[31mboom"), "boom");
    }

    #[test]
    fn idle_and_running_footer_screen_capture_keeps_composer_row_fixed() {
        use super::{LiveTaskKind, LiveTaskRow};
        use crate::tui::footer_hints::HintMode;

        let render_plain = |f: &Frame<'_>| build(f).0.iter().map(Line::plain).collect::<Vec<_>>();
        let empty = Composer::new();
        let mut draft = Composer::new();
        draft.insert_str("review items 5 and 10");

        let mut s1 = frame(&empty, None);
        s1.width = 80;
        let r1 = render_plain(&s1);

        let mut s2 = frame(&draft, None);
        s2.width = 80;
        s2.hints.mode = HintMode::Draft;
        let r2 = render_plain(&s2);

        let status = Status::working(Duration::from_secs(7));
        let mut s3 = frame(&empty, Some(&status));
        s3.width = 80;
        s3.hints.mode = HintMode::Running { live_details: false };
        let r3 = render_plain(&s3);

        let live = vec![
            LiveTaskRow {
                kind: LiveTaskKind::Agent,
                label: "Explore".into(),
                detail: "scanning retry key targets".into(),
                elapsed: Duration::from_secs(309),
                tool_calls: Some(14),
                quiet: false,
                link: None,
            },
            LiveTaskRow {
                kind: LiveTaskKind::Agent,
                label: "Reviewer".into(),
                detail: "checking footer layout".into(),
                elapsed: Duration::from_secs(92),
                tool_calls: Some(4),
                quiet: true,
                link: None,
            },
            LiveTaskRow {
                kind: LiveTaskKind::Shell,
                label: "shell".into(),
                detail: "cargo test -p zo-ide --lib tui::".into(),
                elapsed: Duration::from_secs(72),
                tool_calls: None,
                quiet: false,
                link: None,
            },
        ];
        let mut s4 = frame(&empty, Some(&status));
        s4.width = 80;
        s4.max_height = 36;
        s4.hints.mode = HintMode::Running { live_details: false };
        s4.hints.running_agents = 2;
        s4.hints.running_shells = 1;
        s4.live_tasks = &live;
        let r4 = render_plain(&s4);

        let mut s5 = s4;
        s5.max_height = 14;
        let r5 = render_plain(&s5);

        for (name, rows) in [("idle", &r1), ("draft", &r2), ("turn", &r3), ("short", &r5)] {
            let border = rows.iter().rposition(|r| r.starts_with('╰')).expect(name);
            assert_eq!(rows[border..].len(), 3, "{name}: border + 2 footer rows: {rows:#?}");
            assert_eq!(rows[border + 1], "  claude-opus-5 high · /tmp/x", "{name}");
        }
        assert!(r4.iter().any(|r| r.contains("● main")) && r4.iter().any(|r| r.contains("○ Explore")));
        assert!(!r5.iter().any(|r| r.contains("● main")), "short pane hides roster: {r5:#?}");

        if let Ok(path) = std::env::var("ZO_DUMP_SCENES") {
            let out = [
                ("SCENE 1: IDLE", &r1[2..]),
                ("SCENE 2: DRAFT", &r2[2..]),
                ("SCENE 3: TURN", &r3[1..]),
                ("SCENE 4: TURN + ROSTER", &r4[1..]),
                ("SCENE 5: SHORT PANE (ROSTER HIDDEN)", &r5[1..]),
            ]
            .into_iter()
            .map(|(title, slice)| format!("=== {title} ===\n{}", slice.join("\n")))
            .collect::<Vec<_>>()
            .join("\n\n");
            let _ = std::fs::write(path, out);
        }
    }

    /// t-167212: a run list row carries the link to itself, by its helper's
    /// or shell's id, over the whole row but its indent. An id of any other
    /// shape has none, no address the model writes becomes one, and the row
    /// says the same words without it.
    #[test]
    fn a_run_list_row_links_to_itself_by_its_id() {
        use super::{footer_live_task_row, LiveTaskKind, LiveTaskRow};
        use crate::tui::ansi::{write_spans, Hyperlink};

        let link = |id: &str| Hyperlink::run_row(id).map(|link| link.as_str().to_string());
        assert_eq!(link("task_6757a1b2_2").as_deref(), Some("zo-task://task_6757a1b2_2"));
        assert_eq!(link("agent-1796736272339").as_deref(), Some("zo-task://agent-1796736272339"));
        assert!(link("").is_none() && link("2/1").is_none() && link("a b").is_none() && link("a\u{1b}b").is_none());
        assert!(Hyperlink::checked("zo-task://task_6757a1b2_2").is_none(), "a markdown link never makes one");

        let task = LiveTaskRow {
            kind: LiveTaskKind::Shell,
            label: "shell".into(),
            detail: "background bash".into(),
            elapsed: Duration::from_secs(3),
            tool_calls: None,
            quiet: false,
            link: Hyperlink::run_row("task_6757a1b2_2"),
        };
        let row = footer_live_task_row(&task, "shell", 5, 60);
        assert!(row.spans[0].link.is_none(), "the indent is not the link");
        assert!(
            row.spans[1..]
                .iter()
                .all(|span| span.link.as_ref().map(Hyperlink::as_str) == Some("zo-task://task_6757a1b2_2")),
            "{row:?}"
        );
        let mut bytes = String::new();
        write_spans(&row, &mut bytes);
        assert_eq!(
            bytes.matches("\u{1b}]8;;zo-task://task_6757a1b2_2\u{1b}\\").count(),
            1,
            "one link over the row: {bytes:?}"
        );
        let plain = LiveTaskRow { link: None, ..task };
        assert_eq!(footer_live_task_row(&plain, "shell", 5, 60).plain(), row.plain(), "the same words without it");
    }

    /// One running helper is said in one place (t-164368). While its own row
    /// stands under `Working` the run list under the footer names only the
    /// shells, in a tall pane as in a short one; with no such row on the
    /// screen (the turn is over, or the answer being written hides `Working`)
    /// the list names the helpers.
    #[test]
    fn a_helper_with_its_row_under_working_is_not_named_again_in_the_run_list() {
        use super::{LiveTaskKind, LiveTaskRow};
        use crate::tui::footer_hints::HintMode;

        let task = |kind, label: &str, detail: &str| LiveTaskRow {
            kind,
            label: label.into(),
            detail: detail.into(),
            elapsed: Duration::from_secs(9),
            tool_calls: (kind == LiveTaskKind::Agent).then_some(3),
            quiet: false,
            link: None,
        };
        let live = [
            task(LiveTaskKind::Agent, "scout", "Read · src/lib.rs"),
            task(LiveTaskKind::Agent, "review", "Bash · cargo test"),
            task(LiveTaskKind::Shell, "shell", "npm run dev"),
        ];
        let mut status = Status::working(Duration::from_secs(12));
        // As the app sets it: a row for every detail (`refresh_status_details`).
        status.set_details_max_lines(4);
        status.set_details(
            [
                "agents 2 · running 2 · done 1",
                "scout · 3 tool uses · 9s · Read · lib.rs",
                "review · 3 tool uses · 9s · Bash · cargo",
                "✓ survey",
            ]
            .map(String::from),
            StatusDetailsCapitalization::Preserve,
        );
        status.names_helpers = true;
        let composer = Composer::new();
        let painted = |status: Option<&Status>, tail_owns_slot: bool, height: usize| {
            let mut f = frame(&composer, status);
            f.width = 80;
            f.max_rows = height;
            f.max_height = height;
            if status.is_some() {
                f.hints.mode = HintMode::Running { live_details: false };
            }
            f.tail_owns_slot = tail_owns_slot;
            f.live_tasks = &live;
            build(&f).0.iter().map(Line::plain).collect::<Vec<_>>()
        };
        let said = |rows: &[String], word: &str| rows.iter().filter(|row| row.contains(word)).count();
        let has = |rows: &[String], words: &str| rows.iter().any(|row| row.contains(words));

        for height in [40, 28] {
            let rows = painted(Some(&status), false, height);
            assert!(has(&rows, "⎿ scout · 3 tool uses") && has(&rows, "⎿ review · 3 tool uses"), "{rows:#?}");
            assert!(has(&rows, "⎿ agents 2 · running 2") && has(&rows, "⎿ ✓ survey"), "{rows:#?}");
            assert!(has(&rows, "$ shell") && !has(&rows, "○ "), "the list names the shell only: {rows:#?}");
            for helper in ["scout", "review"] {
                assert_eq!(said(&rows, helper), 1, "{helper} is said once at {height} rows: {rows:#?}");
            }
        }

        let after_the_turn = painted(None, false, 40);
        let while_words_come = painted(Some(&status), true, 40);
        for (rows, when) in [(&after_the_turn, "after the turn"), (&while_words_come, "while the answer is written")] {
            assert!(has(rows, "○ scout") && has(rows, "○ review") && has(rows, "$ shell"), "{when}: {rows:#?}");
            for helper in ["scout", "review"] {
                assert_eq!(said(rows, helper), 1, "{helper} is said once {when}: {rows:#?}");
            }
        }
    }

    #[test]
    fn the_card_grows_above_the_composer_and_row_two_says_how_to_close_it() {
        use crate::tui::footer_hints::HintMode;
        use crate::tui::shortcuts;

        let composer = Composer::new();
        let (idle, idle_cursor) = build(&frame(&composer, None));
        let card = shortcuts::card(60, false);
        let mut open = frame(&composer, None);
        open.shortcuts = Some(&card);
        open.hints.mode = HintMode::Overlay;
        let (rows, cursor) = build(&open);
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        let idle: Vec<String> = idle.iter().map(Line::plain).collect();
        assert_eq!(plain[1], "  Keyboard shortcuts");
        assert_eq!(plain[plain.len() - 1], "  ? / esc close");
        let tail = idle.len() - 1;
        assert_eq!(
            plain[plain.len() - 1 - tail..plain.len() - 1],
            idle[..tail],
            "the composer and row one are the idle ones"
        );
        let grown = u16::try_from(plain.len() - idle.len()).unwrap();
        assert_eq!(cursor, idle_cursor.map(|(col, row)| (col, row + grown)));

        open.max_rows = 16;
        let cut: Vec<String> = build(&open).0.iter().map(Line::plain).collect();
        assert_eq!(cut.len(), 16, "the card yields rows, the composer does not");
        assert!(cut.iter().any(|row| row.ends_with(shortcuts::RESIZE_NOTICE)), "{cut:#?}");
        assert_eq!(cut[cut.len() - 1], "  ? / esc close");
    }

    /// Codex `warnings_view`: the viewer stands in the bottom pane's place,
    /// the draft hidden under it and no cursor.
    #[test]
    fn the_warnings_page_takes_the_viewport_and_hides_the_cursor() {
        let mut composer = Composer::new();
        composer.insert_str("draft");
        let page = vec![Line::from_text("  Warnings · 1 of 1 · Warning")];
        let mut viewing = frame(&composer, None);
        viewing.warnings = Some(&page);
        let (rows, cursor) = build(&viewing);
        assert_eq!(rows, page);
        assert_eq!(cursor, None);
    }

    #[test]
    fn a_working_viewport_puts_its_status_on_the_second_row() {
        let crate::tui::style::Glyphs { working, dot, .. } = crate::tui::style::glyphs();
        let composer = Composer::new();
        let status = Status::working(Duration::from_secs(3));
        let (rows, cursor) = build(&frame(&composer, Some(&status)));
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        assert_eq!(plain.len(), 9);
        assert_eq!(plain[1], format!("{working} Working (3s {dot} esc to interrupt)"));
        assert_eq!(plain[5], format!("│› Ask zo to do anything{}│", " ".repeat(35)));
        assert_eq!(cursor, Some((3, 5)));
    }

    #[test]
    fn pending_input_sits_between_the_status_and_composer_gaps() {
        let crate::tui::style::Glyphs { working, dot, .. } = crate::tui::style::glyphs();
        let composer = Composer::new();
        let status = Status::working(Duration::from_secs(3));
        let pending = vec![
            Line::from_text("• Queued follow-up inputs"),
            Line::from_text("  ↳ draft"),
            Line::from_text("    ⌥ + ↑ edit last queued message"),
        ];
        let mut frame = frame(&composer, Some(&status));
        frame.pending_input = Some(&pending);
        let (rows, _) = build(&frame);
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        assert_eq!(plain[1], format!("{working} Working (3s {dot} esc to interrupt)"));
        assert_eq!(plain[2], "");
        assert_eq!(plain[3], "• Queued follow-up inputs");
        assert_eq!(plain[5], "    ⌥ + ↑ edit last queued message");
        assert_eq!(plain[6], "");
        assert!(plain[7].starts_with('╭'), "composer border was {plain:?}");
    }

    #[test]
    fn status_details_expand_to_one_row_per_agent() {
        let composer = Composer::new();
        let mut status = Status::working(Duration::from_secs(3));
        status.set_details([
            "scout · reading src/lib.rs · 12s".to_string(),
            "reviewer · thinking · 9s".to_string(),
        ], StatusDetailsCapitalization::Preserve);
        let (rows, _) = build(&frame(&composer, Some(&status)));
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        assert_eq!(plain[2], format!("{}scout · reading src/lib.rs · 12s", crate::tui::style::glyphs().result_first));
        assert_eq!(plain[3], format!("{}reviewer · thinking · 9s", crate::tui::style::glyphs().result_first));
    }

    #[test]
    fn status_details_reserve_the_last_row_for_the_hidden_count() {
        let composer = Composer::new();
        let mut status = Status::working(Duration::from_secs(3));
        status.set_details(
            (1..=5).map(|number| format!("agent-{number}")),
            StatusDetailsCapitalization::Preserve,
        );
        let (rows, _) = build(&frame(&composer, Some(&status)));
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        assert_eq!(plain[2], format!("{}agent-1", crate::tui::style::glyphs().result_first));
        assert_eq!(plain[3], format!("{}agent-2", crate::tui::style::glyphs().result_first));
        assert_eq!(plain[4], format!("{}agent-3…", crate::tui::style::glyphs().result_first));
        assert!(!plain.iter().any(|row| row.contains("+3 more")));
    }

    /// A context trim is noted right before the request leaves, so the
    /// request's own phase must not wipe it: the first seconds of the wait
    /// for the model are the moment it can be read. Content, or a tool
    /// boundary, retires it.
    #[test]
    fn a_housekeeping_note_takes_the_activity_place_and_outlives_the_request_phase() {
        use runtime::message_stream::types::StreamPhase;
        let crate::tui::style::Glyphs { working, dot, .. } = crate::tui::style::glyphs();

        let mut status = Status::working(Duration::from_secs(3));
        status.note_housekeeping("Context trim · cleared 3 old tool result(s) (~12k tokens freed)");
        status.note_stream_phase(StreamPhase::RequestSent { attempt: 1 });
        status.elapsed = Duration::from_secs(9);
        assert_eq!(
            status.line(140).plain(),
            format!("{working} Working (9s {dot} esc to interrupt) · Context trim · cleared 3 old tool result(s) (~12k tokens freed)"),
            "a request just out is no wait with a name yet: the note stands"
        );

        status.note_stream_content();
        assert_eq!(status.line(140).plain(), format!("{working} Working (9s {dot} esc to interrupt)"));

        status.note_housekeeping("Context nearing auto-compaction — threshold 80% of window");
        status.note_tool_started("t1", "bash", Some("cargo test"));
        status.elapsed = Duration::from_secs(10);
        let line = status.line(140).plain();
        assert_eq!(
            line, format!("{working} Working (10s {dot} esc to interrupt)"),
            "a tool boundary retires the note; the tool names itself on its own row"
        );
    }

    #[test]
    fn status_appends_inline_context_after_the_interrupt_group() {
        let crate::tui::style::Glyphs { working, dot, .. } = crate::tui::style::glyphs();
        let mut status = Status::working(Duration::from_secs(3));
        status.set_inline_message(Some("2 background terminals".to_string()));

        assert_eq!(
            status.line(120).plain(),
            format!("{working} Working (3s {dot} esc to interrupt) · 2 background terminals")
        );
    }

    #[test]
    fn status_interrupt_binding_is_its_own_configurable_span() {
        let crate::tui::style::Glyphs { working, dot, .. } = crate::tui::style::glyphs();
        let mut status = Status::working(Duration::ZERO);
        status.set_interrupt_binding("f12");

        let line = status.line(80);

        assert_eq!(line.plain(), format!("{working} Working (0s {dot} f12 to interrupt)"));
        assert!(line.spans.iter().any(|span| span.text == "f12"));
    }

    #[test]
    fn one_long_status_detail_wraps_before_the_line_cap() {
        let mut status = Status::working(Duration::ZERO);
        status.set_details(
            ["alpha bravo charlie delta".to_string()],
            StatusDetailsCapitalization::Preserve,
        );

        let plain: Vec<String> = status.detail_lines(14).iter().map(Line::plain).collect();

        assert_eq!(plain, [format!("{}alpha", crate::tui::style::glyphs().result_first).as_str(), "    bravo", "    charlie…"]);
    }

    #[test]
    fn status_detail_capitalization_is_a_surface_policy() {
        let mut status = Status::working(Duration::ZERO);
        status.set_details(
            ["reading src/lib.rs".to_string()],
            StatusDetailsCapitalization::CapitalizeFirst,
        );

        assert_eq!(status.details, ["Reading src/lib.rs"]);
    }

    #[test]
    fn a_dialog_owns_the_viewport_and_hides_the_cursor() {
        let composer = Composer::new();
        let dialog = Dialog {
            title: "You are in".to_string(),
            subject: "/tmp/x".to_string(),
            body: "Do you trust the contents of this directory?".to_string(),
            options: vec!["Yes, continue".to_string(), "No, quit".to_string()],
            selected: Some(0),
            footer: "Press enter to continue".to_string(),
        };
        let mut frame = frame(&composer, None);
        frame.dialog = Some(&dialog);
        let (rows, cursor) = build(&frame);
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        assert_eq!(cursor, None);
        assert_eq!(plain[0], "> You are in /tmp/x");
        assert!(plain.contains(&"› 1. Yes, continue".to_string()));
        assert!(plain.contains(&"  2. No, quit".to_string()));
        let selected = rows
            .iter()
            .find(|line| line.plain() == "› 1. Yes, continue")
            .expect("selected dialog row");
        assert!(selected.spans.iter().all(|span| span.style.bold));
        assert!(selected
            .spans
            .iter()
            .all(|span| span.style.fg == Some(crate::tui::palette::COMMAND_TOKEN)));
        assert_eq!(plain.last().expect("footer"), "Press enter to continue");
    }

    /// What a permission prompt block is, for the pane's dialog: a tool call
    /// (its name, its risk line) or a question zo puts to the person itself,
    /// as the ladder's request crosses the permission bridge (t-17474).
    fn prompt_block(
        request: &runtime::permission::PermissionRequest,
    ) -> runtime::message_stream::PermissionPrompt {
        let (responder, _answer) = tokio::sync::oneshot::channel();
        // The bridge builds the block the pane parks; so does this.
        crate::session::permission_bridge::build_render_prompt(
            request,
            responder,
            runtime::message_stream::BlockId(1),
        )
    }

    fn choice(key: char, label: &str, decision: runtime::permission::PermissionDecision)
        -> runtime::permission::PermissionChoice
    {
        runtime::permission::PermissionChoice {
            key,
            label: label.to_string(),
            decision,
        }
    }

    /// The person's 2026-09-30 screen: the ladder's question read "Allow
    /// safety-classifier decline", with "risk: low; explicitly unblock with
    /// [y] …" under it. A question reads its title, its words and its
    /// choices — and a tool call is drawn exactly as before.
    #[test]
    fn a_question_dialog_has_no_allow_and_no_risk_line() {
        use runtime::permission::{PermissionDecision, PermissionRequest, PromptQuestion, RiskLevel};

        let asked = PermissionRequest {
            tool: String::new(),
            input_summary: "claude-sonnet-5-5 → claude-opus-5-5".to_string(),
            input_hash: String::new(),
            reasoning: "The safety classifier declined the answer twice. Continue this turn on \
                        the category's route?"
                .to_string(),
            choices: vec![
                choice('y', "Switch, and from now on", PermissionDecision::Allow),
                choice('o', "Switch for this turn", PermissionDecision::AllowOnce),
                choice('n', "Stay on claude-sonnet-5-5", PermissionDecision::Deny),
            ],
            risk_level: RiskLevel::Low,
            person_only: false,
            question: Some(PromptQuestion {
                topic: core_types::retry_signal::REFUSAL_SWITCH_TOPIC.to_string(),
                title: core_types::retry_signal::REFUSAL_SWITCH_TITLE.to_string(),
            }),
        };
        let plain: Vec<String> = Dialog::for_permission(&prompt_block(&asked))
            .lines(100)
            .iter()
            .map(Line::plain)
            .collect();
        let screen = plain.join("\n");
        assert!(!screen.contains("Allow"), "a question is not an Allow: {screen}");
        assert!(!screen.contains("risk:"), "and states no risk: {screen}");
        assert!(!screen.contains("explicitly unblock"), "{screen}");
        assert_eq!(plain[0], "> Switch models?", "{screen}");
        assert!(screen.contains("Continue this turn on the category's route?"), "{screen}");
        assert!(plain.contains(&"› 1. Switch, and from now on".to_string()), "{screen}");
        assert!(plain.contains(&"  3. Stay on claude-sonnet-5-5".to_string()), "{screen}");
        assert_eq!(plain.last().expect("footer"), "Press enter to continue");

        let tool = PermissionRequest {
            tool: "Bash".to_string(),
            input_summary: "cargo test".to_string(),
            input_hash: String::new(),
            reasoning: "runs a command".to_string(),
            choices: vec![
                choice('y', "Allow", PermissionDecision::Allow),
                choice('n', "Deny", PermissionDecision::Deny),
            ],
            risk_level: RiskLevel::High,
            person_only: false,
            question: None,
        };
        let plain: Vec<String> = Dialog::for_permission(&prompt_block(&tool))
            .lines(100)
            .iter()
            .map(Line::plain)
            .collect();
        assert_eq!(plain[0], "> Allow Bash", "a tool permission is unchanged: {plain:?}");
        // Its reason, then its risk in words (t-48216).
        assert_eq!(plain[2..4], ["  runs a command", "  High risk"], "{plain:?}");
    }

    /// codex caps every popup at `MAX_POPUP_ROWS` and scrolls the window
    /// with the selection (`popup_consts.rs`, `render_rows`): a thirteen-row
    /// catalog shows eight rows, and the last row is reached by scrolling.
    #[test]
    fn the_popup_shows_a_codex_sized_window_that_follows_the_selection() {
        let rows: Vec<super::PopupRow> = (0..13)
            .map(|index| super::PopupRow {
                name: format!("/cmd{index:02}"),
                description: format!("command {index}"),
                tag: None,
            })
            .collect();
        let mut popup = super::Popup { rows, selected: 0 };
        let plain = |popup: &super::Popup| -> Vec<String> {
            popup.lines(80).iter().map(Line::plain).collect()
        };
        let first = plain(&popup);
        assert_eq!(first.len(), super::MAX_POPUP_ROWS);
        assert!(first[0].contains("/cmd00") && first[7].contains("/cmd07"), "{first:?}");

        for _ in 0..12 {
            popup.down();
        }
        let last = plain(&popup);
        assert_eq!(last.len(), super::MAX_POPUP_ROWS);
        assert!(last[0].contains("/cmd05") && last[7].contains("/cmd12"), "{last:?}");
        assert_eq!(popup.selection(), Some("/cmd12"));
        let selected = popup
            .lines(80)
            .into_iter()
            .nth(7)
            .expect("the selected row is the window's last");
        assert!(selected.spans.iter().all(|span| span.style.bold), "{selected:?}");
    }

    #[test]
    fn the_footer_colours_model_and_cwd_apart() {
        let line = footer("m", "high", None, "/tmp", 40, None, None, false, None, None, None, None);
        assert_eq!(line.plain(), "  m high · /tmp");
        assert_eq!(line.spans[1].style.fg, Some(crate::tui::ansi::Role::Model.terminal_color()));
        let cwd = line
            .spans
            .iter()
            .find(|span| span.text == "/tmp")
            .expect("cwd span");
        assert_eq!(cwd.style.fg, Some(crate::tui::ansi::Role::Cwd.terminal_color()));
    }

    /// The wire note sits between the model and the path, in the warn tint,
    /// and is absent when nothing is swapped (the test above).
    #[test]
    fn a_wire_note_sits_between_the_model_and_the_path_in_warn() {
        let line = footer(
            "claude-opus-5",
            "smart",
            Some("safety fallback"),
            "/tmp",
            60,
            None,
            None,
            false,
            None,
            None,
            None,
            None,
        );
        assert_eq!(line.plain(), "  claude-opus-5 smart · safety fallback · /tmp");
        let note = line
            .spans
            .iter()
            .find(|span| span.text == "safety fallback")
            .expect("note span");
        assert_eq!(note.style.fg, Some(crate::tui::palette::NOTICE_WARN));
    }

    #[test]
    fn worktree_context_joins_the_footer_location_without_a_new_colour_axis() {
        let location = footer_location("/repo", Some("wt/task ← main"));
        let line = footer(
            "m", "high", None, &location, 80, None, None, false, None, None,
            None,
            None,
        );

        assert_eq!(line.plain(), "  m high · wt/task ← main · /repo");
        let location_span = line
            .spans
            .iter()
            .find(|span| span.text == location)
            .expect("footer location span");
        assert_eq!(location_span.style.fg, Some(crate::tui::ansi::Role::Cwd.terminal_color()));

        let long = footer_location(
            "/private/tmp/a/very/long/repository/path",
            Some("wt/task ← main"),
        );
        let narrow = footer("m", "", None, &long, 32, None, None, false, None, None, None, None);
        assert!(narrow.plain().contains("wt/task ← main"));
    }

    #[test]
    fn selected_theme_row_keeps_its_swatch_inks_and_fills_its_background() {
        let measured = palette::TerminalPalette::new((230, 230, 230), (20, 20, 20), palette::ColorLevel::TrueColor);
        let bg = palette::row_background(measured, true);
        let colors = super::PickerRowColors { swatches: true, selected_band: Some(Style::new().bg(bg)) };
        let rows = [
            PickerRow {
                label: "Dracula (current)".into(),
                description: "dracula".into(),
                swatch: vec![(255, 121, 198), (80, 250, 123)],
                badge: Some("dark"),
                ..PickerRow::default()
            },
            PickerRow { label: "Terminal".into(), ..PickerRow::default() },
        ];
        let drawn = selection_rows(&rows, 0, 80, 10, palette::COMMAND_TOKEN, None, colors);
        assert_eq!(drawn[0].width(), 80);
        assert_eq!(drawn[0].style.bg, Some(bg));
        assert_eq!(drawn[1].style.bg, None);
        assert!(drawn[0].plain().starts_with("› 1. Dracula (current)"));
        assert!(drawn[0].plain().trim_end().ends_with("dracula ▪▪ (dark)"));
        assert!(drawn[0].spans.iter().all(|span| span.style.bg == Some(bg)));
        let swatches = drawn[0].spans.iter().filter(|span| span.text == "▪").map(|span| span.style.fg);
        assert!(swatches.eq([Some(Color::Rgb(255, 121, 198)), Some(Color::Rgb(80, 250, 123))]));

        let plain = selection_rows(&rows, 0, 80, 10, palette::COMMAND_TOKEN, None, super::PickerRowColors::default());
        assert!(plain[0].plain().starts_with("› 1. Dracula (current)"));
        assert!(plain[0].plain().ends_with("dracula (dark)"));
        assert_eq!(plain[0].style.bg, None);
    }

    /// The window counts wrapped rows against its budget.
    #[test]
    fn a_wrapping_row_costs_the_window_the_lines_it_takes() {
        let picker = Picker {
            title: "Choose".to_string(),
            title_style: Style::new().bold(),
            note: String::new(),
            note_effort: None,
            rows: (1..=4)
                .map(|index| PickerRow {
                    label: format!("choice {index}"),
                    description: "a description long enough to wrap onto a second line at this width for sure".to_string(),
                    ..PickerRow::default()
                })
                .collect(),
            selected: 0,
            footer: "enter or esc".to_string(),
            preview: Vec::new(),
            highlight_selected_row: false,
        };
        // Chrome is six rows here (no note); a budget of four lines holds two
        // wrapped rows, and the selection is the first of them.
        let plain: Vec<String> = picker.lines(60, 11).iter().map(Line::plain).collect();
        assert_eq!(plain.len(), 10, "no more lines than the budget: {plain:?}");
        assert!(plain[4].starts_with("› 1. choice 1"), "{plain:?}");
        assert!(plain[6].starts_with("  2. choice 2"), "{plain:?}");
    }

    /// The option window is as tall as the screen allows: on a tall screen
    /// every choice shows; on a short one the window scrolls to keep the
    /// selection in view.
    /// A row its source stopped listing is offered faded: every span dim
    /// when it is not the selection, the focus colour without the weight
    /// when it is (t-3054). Its neighbours render as before.
    #[test]
    fn an_unlisted_picker_row_is_dim_and_stays_selectable() {
        let rows = vec![
            PickerRow {
                label: "gpt-6-astra (current)".to_string(),
                description: "공급자 목록에서 빠짐 · 09-07 23:25".to_string(),
                dim: true,
                ..PickerRow::default()
            },
            PickerRow {
                label: "gpt-5.6-sol".to_string(),
                description: "Frontier model".to_string(),
                ..PickerRow::default()
            },
        ];
        let selected_first = selection_rows(&rows, 0, 80, 10, palette::COMMAND_TOKEN, None, super::PickerRowColors::default());
        let astra = &selected_first[0];
        assert!(astra.plain().starts_with("› 1. gpt-6-astra (current)"));
        assert!(astra.spans.iter().all(|span| span.style.dim && !span.style.bold), "{astra:?}");
        assert!(astra.spans.iter().all(|span| span.style.fg == Some(palette::COMMAND_TOKEN)), "the focus colour stays");
        let sol = &selected_first[1];
        assert!(!sol.spans[1].style.dim, "a listed row's label is not dim");

        let selected_second = selection_rows(&rows, 1, 80, 10, palette::COMMAND_TOKEN, None, super::PickerRowColors::default());
        let astra = &selected_second[0];
        assert!(astra.spans.iter().all(|span| span.style.dim && !span.style.bold && span.style.fg.is_none()), "{astra:?}");
        let sol = &selected_second[1];
        assert!(sol.spans.iter().all(|span| span.style.bold), "the listed selection keeps its weight");
    }

    #[test]
    fn the_model_focus_covers_each_wrapped_line_and_moves_off_the_previous_option() {
        let rows = [
            PickerRow { label: "a-very-long-model-name-over-two-lines".into(), dim: true, ..Default::default() },
            PickerRow { label: "짧은 모델".into(), ..Default::default() },
        ];
        let band = Style::new().bold().reversed().fg(super::Color::YELLOW);
        for width in [16, 80, 139] {
            let before = selection_rows(&rows, 0, width, 40, palette::COMMAND_TOKEN, Some(band), super::PickerRowColors::default());
            let after = selection_rows(&rows, 1, width, 40, palette::COMMAND_TOKEN, Some(band), super::PickerRowColors::default());
            let focused: Vec<_> = before.iter().filter(|line| line.style.reverse).collect();
            assert!(
                !focused.is_empty()
                    && focused[0].plain().starts_with("❯ ")
                    && focused.iter().any(|line| line.plain().contains("a-very")),
                "width={width}: {focused:?}"
            );
            assert!(focused.iter().all(|line| line.width() == width && line.spans.iter().all(|span| span.style.reverse && !span.style.dim)));
            assert!(after.iter().filter(|line| !line.plain().starts_with("❯ ")).all(|line| !line.style.reverse));
            let current = after.iter().find(|line| line.style.reverse).unwrap();
            assert!(current.plain().starts_with("❯ 짧은 모델"));
            assert_eq!(current.width(), width);
        }

        let meta_rows = [
            PickerRow {
                label: "claude-opus-5 (current)".into(),
                description: "anthropic · 1M · frontier · 84% left".into(),
                ..PickerRow::default()
            },
        ];
        let rendered = selection_rows(&meta_rows, 0, 90, 10, palette::COMMAND_TOKEN, Some(band), super::PickerRowColors::default());
        let plain = rendered[0].plain();
        assert!(plain.starts_with("❯ claude-opus-5 (current)"), "{plain}");
        assert!(plain.contains("anthropic · 1M · frontier · 84% left"), "{plain}");
        assert!(!plain.contains("1. "), "{plain}");
    }

    #[test]
    fn a_large_picker_fills_the_screen_it_has_and_scrolls_on_a_short_one() {
        let picker = Picker {
            title: "Choose".to_string(),
            title_style: Style::new().bold(),
            note: "Many choices".to_string(),
            note_effort: None,
            rows: (1..=6)
                .map(|index| PickerRow {
                    label: format!("choice {index}"),
                    description: String::new(),
                    ..PickerRow::default()
                })
                .collect(),
            selected: 4,
            footer: "enter or esc".to_string(),
            preview: Vec::new(),
            highlight_selected_row: false,
        };
        let tall: Vec<String> = picker.lines(80, 39).iter().map(Line::plain).collect();
        assert_eq!(
            &tall[5..11],
            [
                "  1. choice 1  ",
                "  2. choice 2  ",
                "  3. choice 3  ",
                "  4. choice 4  ",
                "› 5. choice 5  ",
                "  6. choice 6  ",
            ]
        );
        assert_eq!(tall.len(), 13, "seven chrome rows and all six choices");

        let short: Vec<String> = picker.lines(80, 10).iter().map(Line::plain).collect();
        assert_eq!(
            &short[5..8],
            ["  3. choice 3  ", "  4. choice 4  ", "› 5. choice 5  "]
        );
        assert_eq!(short.len(), 10, "the window gave up rows, not the chrome");
    }

    /// The `/theme` sample shows the roles and syntax the active theme draws.
    #[test]
    fn the_theme_preview_shows_prose_syntax_work_and_semantic_roles() {
        use crate::tui::ansi::{Color, Role};
        let rows = super::theme_preview();
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        assert_eq!(rows.len(), 5, "{plain:#?}");
        assert!(plain[0].contains("Heading  /theme"), "{plain:#?}");
        assert!(plain[1].contains("inline code") && plain[1].contains("link"), "{plain:#?}");
        assert_eq!(plain[2], "fn main() { let msg = \"ok\"; let answer = 42; }");
        assert_eq!(plain[3], "✻ cargo test  src/main.rs  +1 -1  ⚠ 1 warning");
        assert_eq!(plain[4], "● heading  ● code  ● link  ● model  ● cwd  ● warn");
        let colour_of = |row: usize, text: &str| {
            rows[row].spans.iter().find(|span| span.text.contains(text)).and_then(|span| span.style.fg)
        };
        assert_eq!(colour_of(0, "/theme"), Some(palette::COMMAND_TOKEN));
        assert_eq!(colour_of(1, "inline code"), Some(Color::Role(Role::Code)));
        assert_eq!(colour_of(1, "link"), Some(Color::Role(Role::Link)));
        assert_eq!(colour_of(3, "✻"), Some(palette::WORKING_MARK));
        assert_eq!(colour_of(3, "src/main.rs"), Some(palette::FILE_NAME));
        assert_eq!(colour_of(3, "warning"), Some(palette::WARNING_NOTICE));
        assert_eq!(colour_of(3, "+1"), Some(Color::GREEN));
        assert_eq!(colour_of(3, "-1"), Some(Color::RED));
        assert_eq!(
            rows[4].spans.iter().filter(|span| span.text == "●").map(|span| span.style.fg).collect::<Vec<_>>(),
            [Role::Heading, Role::Code, Role::Link, Role::Model, Role::Cwd, Role::Warning]
                .map(|role| Some(Color::Role(role)))
        );
        assert!(rows[2].spans.len() > 1, "the code line is one colour: {:?}", rows[2].spans);
        assert!(
            rows.iter().flat_map(|row| &row.spans).all(|span| span.link.is_none()),
            "the sample's link has an address"
        );
    }

    /// A picker's preview stands under its choices, above the footer. The
    /// choices come first: the preview takes its rows only while the window
    /// keeps five of them, gives up its last rows before that, and goes
    /// altogether on a pane too short for both.
    #[test]
    fn a_picker_preview_stands_under_the_choices_and_yields_to_them() {
        let picker = Picker {
            title: "Choose".to_string(),
            title_style: Style::new().bold(),
            note: "Many choices".to_string(),
            note_effort: None,
            rows: (1..=31)
                .map(|index| PickerRow {
                    label: format!("choice {index}"),
                    description: String::new(),
                    ..PickerRow::default()
                })
                .collect(),
            selected: 0,
            footer: "enter or esc".to_string(),
            highlight_selected_row: false,
            preview: ["sample one", "sample two", "sample three", "sample four"]
                .into_iter()
                .map(Line::from_text)
                .collect(),
        };
        let drawn = |height: usize| -> Vec<String> {
            picker.lines(80, height).iter().map(Line::plain).collect()
        };
        let choices = |rows: &[String]| rows.iter().filter(|row| row.contains(". choice ")).count();
        let samples = |rows: &[String]| -> Vec<String> {
            rows.iter().filter(|row| row.contains("sample")).map(|row| row.trim().to_string()).collect()
        };

        // A tall pane: every choice, a blank row, the four samples, a blank
        // row, the footer.
        let tall = drawn(60);
        assert_eq!(choices(&tall), 31, "{tall:#?}");
        assert_eq!(
            &tall[tall.len() - 7..],
            ["", "  sample one", "  sample two", "  sample three", "  sample four", "", "  enter or esc"],
            "{tall:#?}"
        );

        // An ordinary pane (a 24-row terminal offers 23): the samples keep
        // their four rows and the choices scroll in what is left.
        let ordinary = drawn(23);
        assert_eq!(ordinary.len(), 23, "{ordinary:#?}");
        assert_eq!(samples(&ordinary).len(), 4, "{ordinary:#?}");
        assert_eq!(choices(&ordinary), 11, "{ordinary:#?}");

        // Room for five choices and one sample row, not for two.
        let tight = drawn(14);
        assert_eq!(choices(&tight), 5, "{tight:#?}");
        assert_eq!(samples(&tight), ["sample one"], "{tight:#?}");

        // Too short for five choices and a sample: the choices alone.
        let short = drawn(13);
        assert_eq!(choices(&short), 6, "{short:#?}");
        assert!(samples(&short).is_empty(), "{short:#?}");
        let floor = drawn(10);
        assert_eq!(choices(&floor), 3, "{floor:#?}");
        assert!(samples(&floor).is_empty(), "{floor:#?}");
    }

    /// The hint has its own row now, so a long path cannot take its seat.
    #[test]
    fn a_long_path_fits_the_model_footer_below_the_field() {
        let long = "/private/tmp/one/two/three/four/five/six/seven/eight/nine";
        let composer = Composer::new();
        let mut frame = frame(&composer, None);
        frame.cwd = long;
        let (rows, _) = build(&frame);
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        assert!(rows[rows.len() - 2].width() <= 60, "{plain:#?}");
        assert!(plain[plain.len() - 2].ends_with('…'), "{plain:#?}");
        assert!(plain[plain.len() - 3].starts_with('╰'), "{plain:#?}");
    }

    #[test]
    fn a_path_that_fills_its_budget_still_separates_plan_mode() {
        let line = footer("m", "high", None, "/work", 25, None, None, true, None, None, None, None);
        assert!(line.plain().contains("… Plan mode"), "footer was {line:?}");
        assert!(!line.plain().contains("…Plan mode"), "footer was {line:?}");
    }

    #[test]
    fn narrow_footer_yields_context_then_path() {
        let path = "/private/tmp/project/with/a/long/path";
        for width in 32..=48 {
            let line = footer(
                "m",
                "high", None,
                path,
                width,
                Some(80),
                None,
                true,
                None,
                None,
                None,
                None,
            )
            .plain();
            // Plan mode outranks the context value, which outranks cwd.
            assert!(line.contains("Plan mode"), "width {width}: {line:?}");
            assert!(!line.contains("? for shortcuts"), "row one has no hint: {line:?}");
        }
    }

    #[test]
    fn a_full_optional_tail_yields_context_before_discarding_cwd() {
        // 41 is the head, Plan mode and context with two cells for cwd; one
        // column less and the context goes so cwd keeps a readable piece.
        let line = footer(
            "m",
            "high", None,
            "/private/tmp/project/with/a/long/path",
            40,
            Some(80),
            None,
            true,
            None,
            None,
            None,
            None,
        )
        .plain();
        assert!(!line.contains("80% context left"), "footer was {line:?}");
        assert!(line.contains("Plan mode"), "footer was {line:?}");
        assert!(line.contains('/'), "footer was {line:?}");
    }

    #[test]
    fn a_draft_keeps_the_model_footer() {
        let mut composer = Composer::new();
        composer.insert_str("x");
        let mut frame = frame(&composer, None);
        frame.hints.mode = crate::tui::footer_hints::HintMode::Draft;
        let (rows, _) = build(&frame);
        let model_row = rows[rows.len() - 2].plain();
        let hint_row = rows.last().expect("hint row").plain();
        assert_eq!(model_row, "  claude-opus-5 high · /tmp/x");
        assert!(!hint_row.contains("? for shortcuts"), "hint row was {hint_row:?}");
        assert!(hint_row.is_empty(), "draft reserves blank second row: {hint_row:?}");
    }

    #[test]
    fn the_shortcut_card_covers_the_keep_list() {
        let card = shortcut_card().join("\n");
        // 목록은 카탈로그에서 읽는다 — 카드와 keep-list 가 갈라지면 여기서 잡힌다.
        for command in crate::slash::Slash::CATALOG {
            assert!(
                card.contains(command.name()),
                "missing {} in {card}",
                command.name()
            );
        }
        assert!(card.contains("//"), "the escape hatch is missing: {card}");
        assert!(!card.contains("/effort"), "the card still offers /effort: {card}");
    }

    /// 활성 셀은 Working 줄 **위**에 빈 줄 하나를 두고 앉는다 — codex
    /// `as_renderable` 의 `top: 1`.
    #[test]
    fn a_running_tool_cell_sits_above_the_working_row() {
        let crate::tui::style::Glyphs { working, dot, .. } = crate::tui::style::glyphs();
        let composer = Composer::new();
        let status = Status::working(Duration::from_secs(1));
        let active = vec![
            Line::from_text("• Exploring"),
            Line::from_text(format!("{}Read README.md", crate::tui::style::glyphs().result_first)),
        ];
        let mut frame = frame(&composer, Some(&status));
        frame.active = Some(&active);
        let (rows, _) = build(&frame);
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        assert_eq!(plain[0], "");
        assert_eq!(plain[1], "• Exploring");
        assert_eq!(plain[2], format!("{}Read README.md", crate::tui::style::glyphs().result_first));
        assert_eq!(plain[3], "");
        assert_eq!(plain[4], format!("{working} Working (1s {dot} esc to interrupt)"));
    }

    /// The rows that say the work in progress are counted from the first:
    /// the active cell under its gap row, then the working row under its own.
    /// The caller may stand them under the transcript while the rest keeps
    /// the floor. An idle pane has none, a stream's tail owns them without a
    /// working row, a surface that takes the viewport is one block, and rows
    /// cut to keep the caret in view come off the work.
    #[test]
    fn the_rows_of_work_in_progress_are_counted_from_the_first() {
        use super::build_parts;
        let composer = Composer::new();
        let status = Status::working(Duration::from_secs(1));
        let active = vec![
            Line::from_text("• Exploring"),
            Line::from_text(format!("{}Read README.md", crate::tui::style::glyphs().result_first)),
        ];
        let plain = |rows: &[Line]| rows.iter().map(Line::plain).collect::<Vec<_>>();

        assert_eq!(build_parts(&frame(&composer, None)).work_rows, 0, "an idle pane is the composer's alone");

        let working = build_parts(&frame(&composer, Some(&status)));
        assert_eq!(working.work_rows, 2, "a gap row and the working row: {:?}", plain(&working.rows));
        assert!(working.rows[1].plain().contains("Working"), "{:?}", plain(&working.rows));

        let mut running = frame(&composer, Some(&status));
        running.active = Some(&active);
        let built = build_parts(&running);
        assert_eq!(built.work_rows, 5, "gap, the cell's two rows, gap, the working row: {:?}", plain(&built.rows));
        assert!(built.rows[4].plain().contains("Working"), "{:?}", plain(&built.rows));
        let (rows, cursor) = build(&running);
        assert_eq!((plain(&rows), cursor), (plain(&built.rows), built.cursor), "the same rows either way");

        let mut tail = frame(&composer, Some(&status));
        tail.active = Some(&active[..1]);
        tail.tail_owns_slot = true;
        assert_eq!(build_parts(&tail).work_rows, 2, "a gap row and the tail");

        let page = vec![Line::from_text("a page")];
        let mut paged = frame(&composer, Some(&status));
        paged.pager = Some(&page);
        assert_eq!(build_parts(&paged).work_rows, 0, "a surface that takes the viewport is one block");

        for max_height in 3..12 {
            let mut short = frame(&composer, Some(&status));
            short.max_height = max_height;
            let built = build_parts(&short);
            let working_at = built.rows.iter().position(|row| row.plain().contains("Working"));
            assert_eq!(
                built.work_rows,
                working_at.map_or(0, |at| at + 1),
                "on {max_height} rows the work ends with the working row: {:?}",
                plain(&built.rows)
            );
        }
    }

    /// 스트림 꼬리가 칸을 쥐면 Working 줄은 물러난다(codex 는 꼬리를 세울 때
    /// `hide_status_indicator()` 를 부른다). 턴은 계속 돈다 — esc 도 그대로다.
    #[test]
    fn a_stream_tail_hides_the_working_row() {
        let composer = Composer::new();
        let status = Status::working(Duration::from_secs(1));
        let active = vec![Line::from_text("• the sea holds a patience")];
        let mut frame = frame(&composer, Some(&status));
        frame.active = Some(&active);
        frame.tail_owns_slot = true;
        let (rows, _) = build(&frame);
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        assert!(!plain.iter().any(|row| row.contains("Working")), "rows were {plain:?}");
        assert_eq!(plain[1], "• the sea holds a patience");
    }

    /// A wait the stream names as quiet keeps the clock its request started
    /// (t-71285): the line goes on counting, and does not go back to the quiet
    /// stretch's own start.
    #[test]
    fn a_quiet_wait_counts_on_from_its_request() {
        use runtime::message_stream::types::StreamPhase;
        let mut status = Status::working(Duration::from_secs(10));
        status.note_stream_phase(StreamPhase::RequestSent { attempt: 1 });
        status.elapsed = Duration::from_secs(30);
        let before = status.line(120).plain();
        assert!(before.contains("waiting for the model 20s"), "{before}");
        // The stream has been quiet 15 s of the request's 20 s.
        status.note_stream_phase(StreamPhase::QuietWaiting { since_secs: 15 });
        let after = status.line(120).plain();
        assert!(
            after.contains("waiting for the model 20s"),
            "the clock went back: {before:?} then {after:?}"
        );
    }

    /// The two sides of a named wait's clock (t-71285), pinned on their own
    /// since the commit that set them could not show them red first: after
    /// the notice the clock goes on from the request, and a stretch that
    /// comes after content — the request's wait already over — counts from
    /// its own start.
    #[test]
    fn a_quiet_wait_counts_on_after_its_notice_and_after_content_from_its_own_start() {
        use runtime::message_stream::types::StreamPhase;
        let mut status = Status::working(Duration::from_secs(10));
        status.note_stream_phase(StreamPhase::RequestSent { attempt: 1 });
        status.elapsed = Duration::from_secs(30);
        status.note_stream_phase(StreamPhase::QuietWaiting { since_secs: 15 });
        status.elapsed = Duration::from_secs(45);
        let line = status.line(120).plain();
        assert!(line.contains("waiting for the model 35s"), "the clock stopped: {line}");

        status.note_stream_content();
        status.elapsed = Duration::from_secs(80);
        status.note_stream_phase(StreamPhase::QuietWaiting { since_secs: 16 });
        let line = status.line(120).plain();
        assert!(line.contains("waiting for the model 16s"), "{line}");
    }

    /// A retried request starts its own wait (t-71285, review P3-2): the
    /// quiet stretch the last attempt named does not stand on the next one, so
    /// a stream that reasoned before the retry is not said to reason after it,
    /// and a wait counts from the new request.
    #[test]
    fn a_retried_request_does_not_keep_the_last_attempts_quiet_stretch() {
        use crate::autonomy::limits::DEFAULT_STREAM_PHASE_AFTER_SECS;
        use runtime::message_stream::types::StreamPhase;
        for (quiet, said) in [
            (StreamPhase::QuietReasoning { since_secs: 16 }, "model reasoning silently"),
            (StreamPhase::QuietWaiting { since_secs: 16 }, "waiting for the model"),
        ] {
            let mut status = Status::working(Duration::from_secs(10));
            status.note_stream_phase(StreamPhase::RequestSent { attempt: 1 });
            status.elapsed = Duration::from_secs(30);
            status.note_stream_phase(quiet);
            let line = status.line(120).plain();
            assert!(line.contains(said), "{line}");

            status.note_stream_phase(StreamPhase::Retrying { attempt: 2, delay_secs: 1 });
            status.elapsed = Duration::from_secs(31);
            status.note_stream_phase(StreamPhase::RequestSent { attempt: 2 });
            status.elapsed = Duration::from_secs(33);
            let line = status.line(120).plain();
            assert!(
                !line.contains("reasoning silently") && !line.contains("waiting"),
                "a request out 2 s is not yet a wait, and the last attempt's stretch is over: {line}"
            );
            status.elapsed = Duration::from_secs(31 + DEFAULT_STREAM_PHASE_AFTER_SECS);
            let line = status.line(120).plain();
            assert!(
                line.contains(&format!("waiting for the model {DEFAULT_STREAM_PHASE_AFTER_SECS}s")),
                "the wait counts from the new request: {line}"
            );
        }
    }

    /// A model reasoning without visible output is a phrase on the status
    /// line — never a row in the transcript (2026-09-07: one turn left five
    /// `model reasoning silently` rows behind) — and content ends it.
    #[test]
    fn quiet_reasoning_is_a_status_phrase_that_content_ends() {
        use runtime::message_stream::types::StreamPhase;
        // 70 s into the turn the backend says the stream has been quiet 61 s.
        let mut status = Status::working(Duration::from_secs(70));
        status.note_stream_phase(StreamPhase::QuietReasoning { since_secs: 61 });
        let line = status.line(120).plain();
        assert!(line.contains("model reasoning silently") && line.contains("1m 01s"), "{line}");
        status.elapsed += Duration::from_secs(30);
        let line = status.line(120).plain();
        assert!(line.contains("1m 31s"), "the phrase keeps the clock: {line}");
        status.note_stream_content();
        let line = status.line(120).plain();
        assert!(!line.contains("reasoning silently"), "{line}");
    }

    /// The status line names a request that has been out for a while, names
    /// a retry with its attempt and pause, and says nothing once content flows.
    #[test]
    fn the_status_line_says_where_the_request_stands() {
        use crate::autonomy::limits::DEFAULT_STREAM_PHASE_AFTER_SECS;
        use runtime::message_stream::types::StreamPhase;
        let mut status = Status::working(Duration::from_secs(10));
        status.note_stream_phase(StreamPhase::RequestSent { attempt: 1 });
        let line = status.line(120).plain();
        assert!(!line.contains("waiting"), "a request just out is not yet a wait: {line}");
        status.elapsed = Duration::from_secs(10 + DEFAULT_STREAM_PHASE_AFTER_SECS);
        let line = status.line(120).plain();
        assert!(line.contains("waiting for the model 15s"), "{line}");
        status.elapsed = Duration::from_secs(10 + 125);
        let line = status.line(120).plain();
        assert!(line.contains("quiet 2m 05s"), "{line}");

        status.note_stream_phase(StreamPhase::Retrying { attempt: 2, delay_secs: 3 });
        let line = status.line(120).plain();
        assert!(line.contains("reconnecting · attempt 2 in 3s"), "{line}");
        status.elapsed += Duration::from_secs(5);
        let line = status.line(120).plain();
        assert!(line.contains("reconnecting · attempt 2") && !line.contains(" in "), "{line}");

        status.note_stream_phase(StreamPhase::RequestSent { attempt: 2 });
        status.elapsed += Duration::from_secs(DEFAULT_STREAM_PHASE_AFTER_SECS);
        let line = status.line(120).plain();
        assert!(line.contains("waiting for the model 15s"), "{line}");
        status.note_stream_content();
        status.elapsed += Duration::from_secs(60);
        let line = status.line(120).plain();
        assert!(!line.contains("waiting") && !line.contains("reconnecting"), "{line}");
    }

    /// A wait named early says so from the request's second second, where
    /// the limits table waits fifteen: a turn waiting on the model says what
    /// it waits on before it reads as stopped. The bar is only ever lowered.
    #[test]
    fn a_wait_named_early_is_said_from_its_second_second() {
        use runtime::message_stream::types::StreamPhase;

        let mut status = Status::working(Duration::ZERO);
        status.name_the_wait_after(super::WAIT_NAMED_AFTER);
        status.note_stream_phase(StreamPhase::RequestSent { attempt: 1 });
        status.elapsed = Duration::from_secs(1);
        let line = status.line(120).plain();
        assert!(!line.contains("waiting"), "a request out one second is not yet a wait: {line}");
        status.elapsed = super::WAIT_NAMED_AFTER;
        let line = status.line(120).plain();
        assert!(line.contains("waiting for the model 2s"), "{line}");

        status.name_the_wait_after(Duration::from_secs(600));
        let line = status.line(120).plain();
        assert!(line.contains("waiting for the model 2s"), "the bar is never raised: {line}");
        assert_eq!(super::status_detail_columns(80) + super::details_prefix().chars().count(), 80);
    }

    /// A live cell taller than the rows above the bottom pane keeps its first
    /// rows and says how many it hides; the composer and the footer stay,
    /// and the head never exceeds `max_rows` (t-3063, the 24-row pane whose
    /// `Edited 5 files` diffs pushed the input line off the bottom).
    #[test]
    fn a_tall_active_cell_is_clipped_so_the_composer_stays_in_the_head() {
        let crate::tui::style::Glyphs { working, dot, .. } = crate::tui::style::glyphs();
        let composer = Composer::new();
        let status = Status::working(Duration::from_secs(3));
        let cell: Vec<Line> = (1..=110)
            .map(|index| Line::from_text(format!("diff line {index}")))
            .collect();
        let mut frame = frame(&composer, Some(&status));
        frame.active = Some(&cell);
        frame.max_rows = 23;
        let (rows, cursor) = build(&frame);
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        assert_eq!(plain.len(), 23, "{plain:#?}");
        // The bottom pane holds 9 rows (including the two fixed footer rows),
        // leaving 23 - 9 - 1 = 13 rows for the clipped cell (12 + count).
        assert_eq!(plain[1], "diff line 1");
        assert_eq!(plain[12], "diff line 12");
        assert_eq!(plain[13], "… 98 more lines");
        assert_eq!(plain[14], "");
        assert_eq!(plain[15], format!("{working} Working (3s {dot} esc to interrupt)"));
        assert_eq!(plain[19], format!("│› Ask zo to do anything{}│", " ".repeat(35)));
        assert_eq!(plain[21], "  claude-opus-5 high · /tmp/x");
        assert_eq!(plain[22], "  ← for agents · ? for shortcuts");
        assert_eq!(cursor, Some((3, 19)));

        // A cell that fits is drawn whole, as before.
        let short: Vec<Line> = cell[..5].to_vec();
        frame.active = Some(&short);
        let (rows, cursor) = build(&frame);
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        assert_eq!(plain.len(), 15, "{plain:#?}");
        assert_eq!(plain[5], "diff line 5");
        assert_eq!(plain[7], format!("{working} Working (3s {dot} esc to interrupt)"));
        assert_eq!(cursor, Some((3, 11)));
    }
}

/// A permission card's words: why the call needs approval, then how risky it
/// is — the choices are listed once, as choices.
fn permission_body(prompt: &runtime::message_stream::PermissionPrompt) -> String {
    use runtime::permission::RiskLevel;
    let risk = prompt.risk_level.map(|level| {
        strings::risk(match level {
            RiskLevel::Low => "Low",
            RiskLevel::Medium => "Medium",
            RiskLevel::High => "High",
        })
    });
    [Some(prompt.reasoning.trim().to_string()), risk]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The approval card and the status row while a call runs (t-48216).
#[cfg(test)]
mod card_tests {
    use std::time::Duration;

    use runtime::permission::{PermissionChoice, PermissionDecision, PermissionRequest, RiskLevel};

    use super::{Dialog, Status};
    use crate::tui::ansi::Line;

    const REASON: &str = "tool 'bash' requires approval to run while mode is workspace-write";

    fn bash_request() -> PermissionRequest {
        let choice = |key, label: &str, decision| PermissionChoice {
            key,
            label: label.to_string(),
            decision,
        };
        PermissionRequest {
            tool: "bash".to_string(),
            input_summary: "python3 -m py_compile src/app.py".to_string(),
            input_hash: String::new(),
            reasoning: REASON.to_string(),
            choices: vec![
                choice('y', "Allow", PermissionDecision::Allow),
                choice('o', "Allow once", PermissionDecision::AllowOnce),
                choice('n', "Deny", PermissionDecision::Deny),
            ],
            risk_level: RiskLevel::High,
            person_only: false,
            question: None,
        }
    }

    fn card() -> Dialog {
        let (responder, _answer) = tokio::sync::oneshot::channel();
        let prompt = crate::session::permission_bridge::build_render_prompt(
            &bash_request(),
            responder,
            runtime::message_stream::BlockId(1),
        );
        Dialog::for_permission(&prompt)
    }

    #[test]
    fn the_card_starts_on_allow_once_never_on_the_session_wide_allow() {
        let dialog = card();
        assert_eq!(dialog.selected.map(|row| dialog.options[row].as_str()), Some("Allow once"));
    }

    /// The dialog of a prompt only a person may answer, as the bridge hands
    /// the pane its block: allow once, or deny.
    fn person_only_card() -> Dialog {
        let choice = |key, label: &str, decision| PermissionChoice {
            key,
            label: label.to_string(),
            decision,
        };
        let request = PermissionRequest {
            choices: vec![
                choice('o', "Allow once", PermissionDecision::AllowOnce),
                choice('n', "Deny", PermissionDecision::Deny),
            ],
            person_only: true,
            ..bash_request()
        };
        let (responder, _answer) = tokio::sync::oneshot::channel();
        let prompt = crate::session::permission_bridge::build_render_prompt(
            &request,
            responder,
            runtime::message_stream::BlockId(1),
        );
        assert!(prompt.person_only, "the bridge carries it to the block the pane parks");
        Dialog::for_permission(&prompt)
    }

    /// A prompt only a person may answer opens with no row chosen: none is
    /// drawn as chosen, and the line under the rows says how to choose in the
    /// place of "enter to continue" — Enter answers nothing there.
    #[test]
    fn a_person_only_card_opens_with_no_row_chosen_and_says_how_to_choose() {
        let dialog = person_only_card();
        assert_eq!(dialog.selected, None);
        let plain: Vec<String> = dialog.lines(100).iter().map(Line::plain).collect();
        assert!(plain.contains(&"  1. Allow once".to_string()), "{plain:#?}");
        assert!(plain.contains(&"  2. Deny".to_string()), "{plain:#?}");
        assert!(!plain.iter().any(|row| row.starts_with('›')), "no row is chosen: {plain:#?}");
        assert_eq!(plain.last().map(String::as_str), Some(super::CHOOSE_FOOTER));
    }

    /// ↓ from no row takes the first and ↑ the last; from a row they move one
    /// and stop at the ends. Once a row is chosen the card says Enter goes on.
    #[test]
    fn the_arrows_choose_a_row_from_none_and_stop_at_the_ends() {
        let mut down = person_only_card();
        down.step(true);
        assert_eq!(down.selected, Some(0));
        down.step(true);
        down.step(true);
        assert_eq!(down.selected, Some(1), "the last row holds");
        let plain: Vec<String> = down.lines(100).iter().map(Line::plain).collect();
        assert!(plain.contains(&"› 2. Deny".to_string()), "{plain:#?}");
        assert_eq!(plain.last().map(String::as_str), Some("Press enter to continue"));

        let mut up = person_only_card();
        up.step(false);
        assert_eq!(up.selected, Some(1), "up from none is the last row");
        up.step(false);
        up.step(false);
        assert_eq!(up.selected, Some(0), "the first row holds");
    }

    #[test]
    fn the_card_states_the_reason_and_the_risk_in_plain_words() {
        let text = card()
            .lines(100)
            .iter()
            .map(Line::plain)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains(REASON), "the reason is on the card:\n{text}");
        assert!(text.contains("High risk"), "the risk is on the card:\n{text}");
        assert!(
            !text.contains("explicitly unblock"),
            "the choices are listed once, as choices:\n{text}"
        );
    }

    /// The card states the risk the prompt carries, however the runtime words
    /// its audit sentence: a card that read the level out of that sentence lost
    /// its risk line whenever the sentence changed.
    #[test]
    fn the_card_states_the_prompts_risk_however_the_audit_sentence_reads() {
        let (responder, _answer) = tokio::sync::oneshot::channel();
        let mut prompt = crate::session::permission_bridge::build_render_prompt(
            &bash_request(),
            responder,
            runtime::message_stream::BlockId(1),
        );
        prompt.audit_hint = Some("explicitly unblock with [y] Allow or [o] Allow once".to_string());
        let text = Dialog::for_permission(&prompt)
            .lines(100)
            .iter()
            .map(Line::plain)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("High risk"), "the risk is on the card:\n{text}");
    }

    /// The running call has its own row with its own spinner; the status row
    /// keeps the turn's clock and does not name the command a second time.
    #[test]
    fn the_status_row_keeps_one_clock_and_leaves_the_command_to_its_row() {
        let crate::tui::style::Glyphs { working, dot, .. } = crate::tui::style::glyphs();
        let mut status = Status::working(Duration::from_secs(7));
        status.note_tool_started("toolu_run", "Run", Some("for t in create list; do echo $t; done"));
        assert_eq!(status.line(120).plain(), format!("{working} Working (7s {dot} esc to interrupt)"));
    }
}

/// The footer says what the session may do and which effort runs (t-48216):
/// an amber `▲ Full Access` first, and the composer's own `◆` beside `smart`.
#[cfg(test)]
mod footer_mark_tests {
    use super::{footer, rainbow_effort_spans, Picker, PickerNoteEffort, PickerRow};
    use crate::tui::composer::EffortTier;
    use crate::tui::palette;

    #[test]
    fn full_access_and_the_smart_mark_lead_the_footer() {
        let line = footer(
            "claude-opus-5-5",
            "smart",
            None,
            "/tmp",
            80,
            None,
            None,
            false,
            None,
            None,
            Some("Full Access"),
            Some(EffortTier::Smart.caret_span()),
        );
        assert_eq!(line.plain(), format!("  {} Full Access   claude-opus-5-5 ◆ smart · /tmp", crate::tui::style::glyphs().permission_mark));
        let mark = line
            .spans
            .iter()
            .find(|span| span.text.contains("Full Access"))
            .expect("the permission mark");
        assert_eq!(mark.style.fg, Some(palette::NOTICE_WARN));
        let diamond = line.spans.iter().find(|span| span.text == "◆").expect("the smart mark");
        assert_eq!(diamond.style, EffortTier::Smart.caret_span().style);
    }

    #[test]
    fn an_ordinary_session_keeps_its_footer() {
        let line = footer(
            "claude-opus-5-5",
            "high",
            None,
            "/tmp",
            80,
            None,
            None,
            false,
            None,
            None,
            None,
            None,
        );
        assert_eq!(line.plain(), "  claude-opus-5-5 high · /tmp");
    }

    #[test]
    fn rainbow_effort_spans_preserve_exact_text_and_display_width() {
        use crate::tui::ansi::{str_width, Line};
        for light in [false, true] {
            for label in [
                "low",
                "medium",
                "high",
                "xhigh",
                "max",
                "ultra",
                "smart",
                "auto",
                "",
            ] {
                let spans = rainbow_effort_spans(label, light);
                let line = Line::new(spans);
                assert_eq!(line.plain(), label, "plain text mismatch for {label:?}");
                assert_eq!(
                    line.width(),
                    str_width(label),
                    "display width mismatch for {label:?}"
                );
            }
        }
    }

    #[test]
    fn rainbow_effort_spans_use_multiple_distinct_rgb_colors_for_effort_labels() {
        use std::collections::BTreeSet;
        use crate::tui::ansi::Color;

        for light in [false, true] {
            for label in ["low", "medium", "high", "xhigh", "max", "ultra", "smart", "auto"] {
                let spans = rainbow_effort_spans(label, light);
                let colors: BTreeSet<(u8, u8, u8)> = spans
                    .iter()
                    .filter_map(|span| match span.style.fg {
                        Some(Color::Rgb(r, g, b)) => Some((r, g, b)),
                        _ => None,
                    })
                    .collect();
                assert!(
                    colors.len() >= 3,
                    "expected multi-stop rainbow for {label:?} (light={light}), got {colors:?}"
                );
            }
        }
    }

    #[test]
    fn rainbow_effort_light_and_dark_palettes_differ_and_keep_contrast() {
        use crate::tui::ansi::Color;
        use crate::tui::ground::{DARK_STAND_IN, LIGHT_STAND_IN};
        use crate::tui::palette::contrast_ratio;

        let dark = rainbow_effort_spans("medium", false);
        let light = rainbow_effort_spans("medium", true);
        let rgb = |spans: &[crate::tui::ansi::Span]| -> Vec<(u8, u8, u8)> {
            spans
                .iter()
                .filter_map(|span| match span.style.fg {
                    Some(Color::Rgb(r, g, b)) => Some((r, g, b)),
                    _ => None,
                })
                .collect()
        };
        let dark_colors = rgb(&dark);
        let light_colors = rgb(&light);
        assert_eq!(dark_colors.len(), 6);
        assert_eq!(light_colors.len(), 6);
        assert_ne!(dark_colors, light_colors);

        for color in dark_colors {
            assert!(
                contrast_ratio(color, DARK_STAND_IN) >= 4.5,
                "dark stop {color:?} fell below 4.5:1 on DARK_STAND_IN"
            );
        }
        for color in light_colors {
            assert!(
                contrast_ratio(color, LIGHT_STAND_IN) >= 4.5,
                "light stop {color:?} fell below 4.5:1 on LIGHT_STAND_IN"
            );
        }
    }

    #[test]
    fn footer_keeps_plain_model_style_without_rainbow_rgb() {
        let line = footer(
            "example-model",
            "smart → xhigh",
            None,
            "/tmp",
            80,
            None,
            None,
            false,
            None,
            None,
            None,
            Some(EffortTier::Smart.caret_span()),
        );
        assert_eq!(line.plain(), "  example-model ◆ smart → xhigh · /tmp");
        let model_span = line
            .spans
            .iter()
            .find(|span| span.text == "example-model ")
            .expect("model span");
        let effort_span = line
            .spans
            .iter()
            .find(|span| span.text == " smart → xhigh")
            .expect("effort span");
        assert_eq!(effort_span.style, model_span.style);

        let plain_line = footer(
            "example-model",
            "high",
            None,
            "/tmp",
            80,
            None,
            None,
            false,
            None,
            None,
            None,
            None,
        );
        assert_eq!(plain_line.plain(), "  example-model high · /tmp");
        assert!(
            plain_line
                .spans
                .iter()
                .any(|span| span.text == "example-model high" && span.style == model_span.style),
            "expected combined model + effort span in model_style: {:?}",
            plain_line.spans
        );
    }

    #[test]
    fn picker_renders_note_effort_with_rainbow_rgb_and_preserves_plain_text() {
        use std::collections::BTreeSet;
        use crate::tui::ansi::{Color, Style};

        let prefix = "/ type to search   ·   ‹ ".to_string();
        let effort = "smart".to_string();
        let suffix = " ›".to_string();
        let picker = Picker {
            title: "Lead".to_string(),
            title_style: Style::new().bold(),
            note: format!("{prefix}{effort}{suffix}"),
            note_effort: Some(PickerNoteEffort {
                prefix: prefix.clone(),
                effort,
                suffix: suffix.clone(),
            }),
            rows: vec![PickerRow {
                label: "example-model".to_string(),
                ..PickerRow::default()
            }],
            selected: 0,
            footer: "Enter apply".to_string(),
            preview: Vec::new(),
            highlight_selected_row: false,
        };
        let lines = picker.lines(80, 20);
        let note_line = &lines[3];
        assert_eq!(note_line.plain(), "  / type to search   ·   ‹ smart ›");
        if !crate::render::colour_off() {
            assert_eq!(note_line.spans[1].text, prefix);
            assert!(note_line.spans[1].style.dim);
            let last = note_line.spans.last().expect("suffix span");
            assert_eq!(last.text, suffix);
            assert!(last.style.dim);
            let colors: BTreeSet<(u8, u8, u8)> = note_line.spans[2..note_line.spans.len() - 1]
                .iter()
                .filter_map(|span| match span.style.fg {
                    Some(Color::Rgb(r, g, b)) => Some((r, g, b)),
                    _ => None,
                })
                .collect();
            assert!(
                colors.len() >= 3,
                "expected rainbow colors on picker effort, got {colors:?}"
            );
        }
    }
}

#[cfg(test)]
mod clip_tests {
    /// A cell taller than its rows keeps its newest when asked to: the count
    /// of the rows above stands first, then the last rows — the call that
    /// runs now, under a turn's stacked work, is never the row cut off.
    #[test]
    fn a_cell_that_keeps_its_newest_rows_counts_the_ones_above() {
        use crate::tui::ansi::Line;
        use crate::tui::strings::more_lines;

        let rows: Vec<Line> = (0..10).map(|n| Line::from_text(format!("row {n}"))).collect();
        let plain = |lines: Vec<Line>| lines.iter().map(Line::plain).collect::<Vec<_>>();
        assert_eq!(plain(super::clip_newest(&rows, 10, 0)).len(), 10, "a cell that fits is whole");
        assert_eq!(plain(super::clip_newest(&rows, 4, 0)), [more_lines(7).as_str(), "row 7", "row 8", "row 9"]);
        assert_eq!(super::clip_newest(&rows[5..], 4, 5), super::clip_newest(&rows, 4, 0));
        assert_eq!(plain(super::clip_active(&rows, 4)), ["row 0", "row 1", "row 2", more_lines(7).as_str()]);
    }
}

/// The question overlay's layout where Claude Code's stands apart from what
/// zo drew in 1.1.209 (I-209-zoq-1).
#[cfg(test)]
mod question_tests {
    use super::{build, palette, Question};
    use crate::tui::ansi::{Color, Line};
    use crate::tui::composer::Composer;
    use runtime::message_stream::{BlockId, QuestionOption, QuestionStep, UserQuestionPrompt};

    /// Question `index` of a call asking `questions` — `(chip, words,
    /// answer)` each — as the overlay parks it.
    fn asked(index: usize, questions: &[(&str, &str, Option<&str>)], options: &[&str], multi: bool) -> Question {
        let (responder, _) = tokio::sync::oneshot::channel();
        let (moves, _) = tokio::sync::oneshot::channel();
        let answered: Vec<(String, Option<Vec<String>>)> = questions
            .iter()
            .map(|(_, words, answer)| ((*words).to_string(), answer.map(|answer| vec![answer.to_string()])))
            .collect();
        crate::tui::question::view(&UserQuestionPrompt {
            id: BlockId(1),
            question: questions[index].1.to_string(),
            header: Some(questions[index].0.to_string()),
            options: options.iter().map(|option| QuestionOption::plain(*option)).collect(),
            multi_select: multi,
            step: Some(QuestionStep {
                index,
                headers: questions.iter().map(|(chip, _, _)| (*chip).to_string()).collect(),
                answered,
                drafts: vec![String::new(); questions.len()],
                again: false,
            }),
            moves: Some(moves),
            responder,
        })
    }

    const TWO: [(&str, &str, Option<&str>); 2] =
        [("Cache", "Which store?", None), ("Checks", "Which checks?", None)];
    const FOUR: [(&str, &str, Option<&str>); 4] = [
        ("Cache", "Which store?", Some("Redis")),
        ("Checks", "Which checks?", Some("Unit")),
        ("Targets", "Which platforms?", Some("macOS")),
        ("Owners", "Who signs?", Some("Release team")),
    ];

    fn plain(rows: &[Line]) -> Vec<String> {
        rows.iter().map(Line::plain).collect()
    }

    /// 명세 H3: Claude Code leaves a blank row between its tabs and the
    /// question.
    #[test]
    fn a_blank_row_stands_between_the_tabs_and_the_question() {
        let rows = plain(&asked(0, &TWO, &["Redis", "Memory"], false).lines(80, 40));
        assert_eq!(rows[2].trim_end(), "  Cache   Checks   Submit", "{rows:#?}");
        assert_eq!(rows[3], "", "{rows:#?}");
        assert_eq!(rows[4].trim_end(), "  Which store?", "{rows:#?}");
    }

    /// 명세 H5: the check after an answer chosen before is green — on an
    /// option, and on the own-answer row that holds the words sent.
    #[test]
    fn the_check_on_an_answer_chosen_before_is_green() {
        let check = |question: &Question, row: &str| -> Option<Option<Color>> {
            question
                .lines(80, 40)
                .into_iter()
                .find(|line| line.plain().contains(row))
                .and_then(|line| line.spans.iter().find(|span| span.text.contains('✔')).map(|span| span.style.fg))
        };
        let option = asked(0, &[("Cache", "Which store?", Some("Memory")), TWO[1]], &["Redis", "Memory"], false);
        assert_eq!(check(&option, "2. Memory ✔"), Some(Some(palette::TOOL_OK)), "under the cursor");
        let own = asked(0, &[("Cache", "Which store?", Some("Valkey")), TWO[1]], &["Redis", "Memory"], false);
        assert_eq!(check(&own, "3. Valkey ✔"), Some(Some(palette::TOOL_OK)), "the own-answer row");
    }

    /// A tab row wider than the screen keeps the tab on screen: the first
    /// tabs give way, not the one the person is on.
    #[test]
    fn a_narrow_tab_row_keeps_the_tab_on_screen() {
        let width = 30;
        let mut question = asked(3, &FOUR, &["Release team", "Nobody"], false);
        let tabs = plain(&question.lines(width, 40))[2].clone();
        assert!(tabs.contains("Owners ✔"), "{tabs:?}");
        question.open_review();
        let tabs = plain(&question.lines(width, 40))[2].clone();
        assert!(tabs.contains("Submit"), "{tabs:?}");
        assert!(unicode_width::UnicodeWidthStr::width(tabs.as_str()) <= width, "{tabs:?}");
    }

    /// The `Submit` tab keeps to the screen's width — a label wider than
    /// the room for its answers wraps them at the margin — and to the rows
    /// it has: the answers give way before `Submit answers` and `Cancel`.
    #[test]
    fn the_submit_tab_keeps_to_the_width_and_the_rows_it_has() {
        let width = 30;
        let mut long = asked(1, &[("", "Which store keeps the session cache?", Some("Redis")), TWO[1]], &["Unit"], false);
        long.open_review();
        for row in plain(&long.lines(width, 40)) {
            assert!(unicode_width::UnicodeWidthStr::width(row.as_str()) <= width, "{row:?} is wider than {width}");
        }

        let mut four = asked(3, &FOUR, &["Release team"], false);
        four.open_review();
        let rows = plain(&four.lines(80, 10));
        assert!(rows.len() <= 10, "{} rows: {rows:#?}", rows.len());
        assert!(rows.iter().any(|row| row.trim_end() == "› 1. Submit answers"), "{rows:#?}");
        assert!(rows.iter().any(|row| row.trim_end() == "  2. Cancel"), "{rows:#?}");
        assert!(rows.iter().any(|row| row.contains("esc to cancel")), "{rows:#?}");
    }

    /// A tab row cut short ends in `…`, and that cell is not the tab on
    /// screen's: the four widths where the row of tabs up to it fits exactly.
    #[test]
    fn a_tab_row_cut_short_leaves_the_tab_on_screen_whole() {
        let three = [("Cache", "Which store?", None), ("Checks", "Which checks?", None), ("Targets", "Which platforms?", None)];
        let korean = [("캐시", "어느 저장소?", None), ("검사", "어떤 검사?", None)];
        for (question, tab, width) in [
            (asked(3, &FOUR, &["Release team"], false), "Owners ✔", 22),
            (asked(1, &three, &["Unit"], false), "Checks", 16),
            (asked(1, &korean, &["단위"], false), "검사", 13),
            (asked(0, &TWO, &["Redis"], false), "Cache", 7),
        ] {
            let tabs = plain(&question.lines(width, 40))[2].clone();
            assert!(tabs.contains(tab), "{tab:?} at {width}: {tabs:?}");
            assert!(unicode_width::UnicodeWidthStr::width(tabs.as_str()) <= width, "{tabs:?} is wider than {width}");
        }
    }

    /// A `Submit` tab with fewer than four rows to spare gives its blank
    /// rows up before `Submit answers` and `Cancel`, and the help rows stay
    /// on screen.
    #[test]
    fn a_short_submit_tab_gives_up_its_blank_rows_first() {
        let mut four = asked(3, &FOUR, &["Release team"], false);
        four.open_review();
        for (width, height, cancel) in [(30, 10, true), (80, 7, true), (80, 5, false)] {
            let rows = plain(&four.lines(width, height));
            assert!(rows.len() <= height, "{width}x{height}: {} rows: {rows:#?}", rows.len());
            assert!(rows.last().is_some_and(|row| row.contains("esc to cancel")), "{width}x{height}: {rows:#?}");
            assert!(rows.iter().any(|row| row.trim_end() == "› 1. Submit answers"), "{width}x{height}: {rows:#?}");
            if cancel {
                assert!(rows.iter().any(|row| row.trim_end() == "  2. Cancel"), "{width}x{height}: {rows:#?}");
            }
        }
    }

    /// A multi-select question's own answer, its input open: the composer
    /// takes what the screen leaves, the `Next` row counted.
    #[test]
    fn an_open_own_answer_leaves_the_next_row_its_room() {
        let mut question = asked(1, &TWO, &["Unit", "e2e"], true);
        assert!(question.begin_other_input());
        let mut composer = Composer::new();
        composer.insert_str(&"word ".repeat(200));
        let mut frame = super::tests::frame(&composer, None);
        frame.question = Some(&question);
        frame.max_rows = 16;
        frame.max_height = 16;
        let rows = plain(&build(&frame).0);
        assert!(rows.len() <= 16, "{} rows: {rows:#?}", rows.len());
        assert!(rows.iter().any(|row| row.trim() == "Next"), "{rows:#?}");
    }
}
