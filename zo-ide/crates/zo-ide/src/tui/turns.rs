//! Compact rows for a turn. Calls render in order between the messages that led
//! to them. The open call can change in place until its rows enter scrollback.

use std::cell::RefCell;
#[cfg(test)]
use std::cell::Cell;
use std::time::Duration;
use super::ansi::{str_width, Line, Span, Style};
use super::keymap::KEY_VIEW;
use super::{palette, strings};
use super::tools::{CALL_CLOSE, CALL_OPEN};

/// What a step did, as its row describes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StepKind {
    Read,
    Search,
    List,
    /// An edit, a created file or a deleted one — `verb` says which.
    Edit,
    Run,
    /// A web fetch — looking around, as a read is: the fold counts the pages
    /// in the row that counts the files read.
    Fetch,
    /// An `Advisor` consultation: shows the model in body ink, completion
    /// mark, token stats, and duration.
    Advisor,
    /// Any other call: a helper spawned, an MCP tool, a plan update.
    Other,
}

/// One finished call.
#[derive(Debug, Clone)]
pub(super) struct Step {
    pub kind: StepKind,
    /// The row's word for it: `Read`, `Edit`, `Run`, a tool's name.
    pub verb: String,
    /// The label and its destination stay together, even when the label is cut.
    pub target: Span,
    /// Lines added and removed, for an edit that went through.
    pub change: Option<(usize, usize)>,
    /// Only a process that actually exited has a verdict mark.
    pub exit_code: Option<i32>,
    pub ok: bool,
    pub retried: bool,
    pub declined: bool,
    /// Explicit factual outcome class when derived from a tool `Outcome`.
    pub outcome: Option<super::tools::ToolOutcomeKind>,
    /// `exit 101`, `failed`, `declined`, `not run`, `interrupted` — a non-ok step's word.
    pub failure: Option<String>,
    /// What a failed step said first: the cause on its row.
    pub error: Option<String>,
    /// What the step brought back, short — `12 lines`, `1 match`, `3.1 KB` —
    /// for the viewport's row of it. Nothing where zo is not told.
    pub result: Option<String>,
    pub took: Option<Duration>,
}

impl Step {
    #[must_use]
    pub fn outcome_kind(&self) -> super::tools::ToolOutcomeKind {
        use super::tools::ToolOutcomeKind;
        if let Some(kind) = self.outcome {
            return kind;
        }
        if self.ok {
            ToolOutcomeKind::Succeeded
        } else if self.declined {
            ToolOutcomeKind::NotRun
        } else {
            ToolOutcomeKind::Failed
        }
    }

    pub(super) fn failure_style(&self) -> Style {
        if self.declined {
            Style::new().dim()
        } else if matches!(
            self.outcome_kind(),
            super::tools::ToolOutcomeKind::NotRun | super::tools::ToolOutcomeKind::Interrupted
        ) {
            Style::new().fg(palette::NOTICE_WARN).dim()
        } else {
            Style::new().fg(palette::TOOL_FAIL).dim()
        }
    }
}

/// What a step's row was drawn for: the width, its hung mark, the theme
/// revision and the ground.
type RowDrawnFor = (usize, &'static str, u64, super::ground::Ground);

/// A step's row as last drawn, and what for.
pub(super) type KeptRow = RefCell<Option<(RowDrawnFor, Line)>>;

/// A completed compact call keeps its header height. Its outcome has
/// priority over its cause and target when the terminal is narrow.
pub(super) fn completed_row(step: &Step, lead: &str, width: usize) -> Line {
    const TARGET_SHARE: usize = 3;
    let mut tail = step_tail(step);
    if step.retried { tail.push(Span::dim(format!(" · {}", strings::TOOL_RETRIED_RESULT))); }
    if let Some(why) = step.error.as_deref() {
        let room = width.saturating_sub(super::ansi::str_width(lead) + super::ansi::str_width(&step.verb)
            + super::ansi::str_width(RESULT_GAP) + tail.iter().map(Span::width).sum::<usize>());
        let available = room.saturating_sub(CALL_CLOSE.len());
        // Adding the exit mark takes cells from the command, keeping its
        // diagnostic as legible as it was before the mark.
        let mark_width = if step.kind == StepKind::Run && step.exit_code.is_some() {
            super::ansi::str_width(strings::TOOL_FAILED) + 1
        } else { 0 };
        let target = step.target.width()
            .min((available + mark_width) / TARGET_SHARE).saturating_sub(mark_width);
        let style = tail.last().map_or(Style::new().dim(), |outcome| outcome.style);
        let cause = Line::new(vec![Span::new(format!("{RESULT_GAP}{why}"), style)]).truncated(available - target);
        tail.extend(cause.spans);
    }
    let checked = step.ok && match step.kind {
        StepKind::Read => true,
        StepKind::Edit => step.change.is_some(),
        StepKind::Run => step.exit_code == Some(0),
        _ => false,
    };
    let prefix = completed_lead(lead, checked);
    call_row(prefix, Span::bold(&step.verb), &step.target, step.kind, Style::new().dim(), tail, width)
}

/// The spinner, when present, follows the indent and is the only span that
/// changes between updates of a call. Content mutations invalidate the row.
pub(super) fn cached_row(kept: &KeptRow, key: RowDrawnFor, spinner: Option<&Span>, draw: impl FnOnce() -> Line) -> Line {
    let mut kept = kept.borrow_mut();
    if let Some((_, row)) = kept.as_ref().filter(|(drawn_for, _)| *drawn_for == key) {
        let mut row = row.clone();
        if let Some((span, spinner)) = row.spans.get_mut(1).zip(spinner) {
            *span = spinner.clone();
        }
        return row;
    }
    #[cfg(test)]
    STEP_ROWS_DRAWN.with(|drawn| drawn.set(drawn.get() + 1));
    let row = draw();
    *kept = Some((key, row.clone()));
    row
}

#[cfg(test)]
thread_local! {
    /// How many kept step rows this test's thread has drawn anew.
    static STEP_ROWS_DRAWN: Cell<usize> = const { Cell::new(0) };
}

/// A running call's row in the `turns` viewport: the spinner where a
/// finished step's hung mark stands, and the call as [`completed_row`] will say
/// it, at the same column and cut the same way — the row does not move or
/// change its words when the call ends. `note` is what the call says beside
/// its target while it runs (`+2 lines` of a command's script).
pub(super) fn running_step_row(spinner: Span, verb: &str, target: &Span, kind: StepKind, note: Option<&str>, width: usize) -> Line {
    let tail = note.map(|note| vec![Span::dim(format!("{RESULT_GAP}{note}"))]).unwrap_or_default();
    call_row(marked_lead(spinner), live_verb(verb), target, kind, Style::new(), tail, width)
}

const SPINNER_GAP: &str = " ";

pub(super) fn live_verb(verb: &str) -> Span {
    Span::new(verb, Style::new().fg(palette::TOOL_LABEL).bold())
}

pub(super) fn marked_lead(mark: Span) -> Vec<Span> {
    vec![Span::raw(" ".repeat(running_indent())), mark, Span::raw(SPINNER_GAP)]
}

pub(super) fn completed_lead(lead: &str, checked: bool) -> Vec<Span> {
    if checked {
        marked_lead(Span::new(strings::TOOL_DONE, Style::new().fg(palette::TOOL_OK)))
    } else {
        vec![Span::dim(lead)]
    }
}

fn running_indent() -> usize {
    let mark = super::style::glyphs().result_first;
    mark.len() - mark.trim_start().len()
}

pub(super) fn running_step_note_room(spinner: &Span, verb: &str, target: &str, width: usize) -> usize {
    use super::ansi::str_width;
    let call = if target.is_empty() { 0 } else { CALL_OPEN.len() + str_width(target) + CALL_CLOSE.len() };
    width.saturating_sub(running_indent() + spinner.width() + SPINNER_GAP.len() + str_width(verb) + call + RESULT_GAP.len())
}

/// What stands between a call and what it came to, on every row that says
/// both — a step that names a target and one that does not alike.
pub(super) const RESULT_GAP: &str = "  ";

/// A call's row: `lead`, the call — `Verb(target)`, or the verb alone — and
/// `tail`. The tail is kept before the target is: a target that does not fit
/// gives up its own end (an address its middle) so the result stays on the
/// row. The verb is bold and the target in its kind's colour
/// ([`target_spans`]); the parentheses take `style`.
fn call_row(lead: Vec<Span>, verb: Span, target: &Span, kind: StepKind, style: Style, tail: Vec<Span>, width: usize) -> Line {
    let mut spans = lead;
    spans.push(verb);
    if target.text.is_empty() {
        spans.extend(tail);
        return Line::new(spans).truncated(width);
    }
    let fixed = spans.iter().chain(tail.iter()).map(Span::width).sum::<usize>()
        + CALL_OPEN.len() + CALL_CLOSE.len();
    let budget = width.saturating_sub(fixed).max(1);
    spans.push(Span::new(CALL_OPEN, style));
    spans.extend(fitted_target(kind, target, budget, style));
    spans.push(Span::new(CALL_CLOSE, style));
    spans.extend(tail);
    Line::new(spans).truncated(width)
}

/// A call's target cut to `budget` columns, in its kind's colour
/// ([`target_spans`]): an address gives up its middle, anything else its end,
/// under the quiet `…` a cut row ends on.
fn fitted_target(kind: StepKind, target: &Span, budget: usize, style: Style) -> Vec<Span> {
    if kind == StepKind::Fetch && target.width() > budget {
        return vec![Span::new(super::paths::center_truncate_path(&target.text, budget), style)];
    }
    Line::new(target_spans(kind, target, style)).truncated(budget).spans
}

/// What a call is done to, in its kind's colour: a file's name in
/// [`palette::FILE_NAME`], a command as code ([`command_spans`]), anything
/// else in `style` (안 2 「길잡이」).
fn target_spans(kind: StepKind, target: &Span, style: Style) -> Vec<Span> {
    match kind {
        StepKind::Read | StepKind::Edit => vec![Span { style: Style::new().fg(palette::FILE_NAME), ..target.clone() }],
        StepKind::Run => command_spans(&target.text).unwrap_or_else(|| vec![Span { style, ..target.clone() }]),
        StepKind::Advisor => vec![target.clone()],
        _ => vec![Span { style, ..target.clone() }],
    }
}

/// A command's one row in the code's colours, or `None` where it is not
/// coloured ([`super::highlight::highlight_command_to_lines`], which keeps
/// what it parsed while the command shows).
fn command_spans(command: &str) -> Option<Vec<Span>> {
    super::highlight::highlight_command_to_lines(command)
        .and_then(|lines| lines.into_iter().next())
        .map(|line| line.spans)
}

/// The working indicator and the end of a turn use the same count.
#[must_use]
pub fn steps_word(count: usize) -> String {
    counted(count, "step", "steps")
}

/// Only the display facts go into the history ring, not the retry keys,
/// tool inputs or outputs that produced them.
#[derive(Debug, PartialEq, Eq)]
pub struct EndLine {
    pub(super) mark: &'static str,
    pub(super) style: Style,
    pub(super) lead: &'static str,
    pub(super) stopped: bool,
    pub(super) elapsed: String,
    pub(super) clock: String,
    pub(super) running: Option<String>,
    pub(super) steps: Option<String>,
    pub(super) changes: Option<(usize, usize)>,
    pub(super) agents: Option<String>,
    pub(super) checks: Option<String>,
    pub(super) outcomes: Vec<Span>,
    pub(super) roles: Vec<String>,
    pub(super) actions: Box<[&'static str]>,
    pub(super) compact: bool,
}

const BETWEEN: &str = " · ";
const ACTION_GAP: usize = 2;

impl EndLine {
    pub(super) fn render(&self, width: usize) -> Line {
        let width = super::style::current().reading_width(width);
        let mark = Span::new(format!("{} ", self.mark), self.style);
        if width <= mark.width() {
            return Line::from_text(self.mark).styled(self.style).truncated(width);
        }
        // Reserve whole facts in priority order, then print them in reading
        // order. Charge every fact a separator and credit the first one.
        let sep = str_width(BETWEEN);
        let mut room = width - mark.width() + sep;
        let mut take = |needed| {
            let Some(rest) = room.checked_sub(needed) else { return false };
            room = rest;
            true
        };
        let stopped = self.stopped && take(str_width(strings::TURN_STOPPED) + sep);
        let outcomes = self.outcomes.iter().take_while(|span| take(sep + span.width())).count();
        let changes = self.changes.map(|(add, del)| super::tools::change_count_spans(add, del))
            .filter(|counts| take(sep + counts.iter().map(Span::width).sum::<usize>()));
        // The first fact's separator credit cannot pay for a shortcut.
        let key = ACTION_GAP + str_width(KEY_VIEW);
        let expand = self.compact && self.steps.is_some() && width >= mark.width() + key && take(key);
        let running = self.running.as_deref().filter(|s| take(sep + str_width(s)));
        let elapsed = take(sep + str_width(&self.elapsed));
        let steps = self.steps.as_deref().filter(|s| take(sep + str_width(s)));
        let reserved = if stopped { str_width(strings::TURN_STOPPED) + sep } else { 0 };
        let lead = elapsed && take((str_width(self.lead) + 1).saturating_sub(reserved));
        let agents = self.agents.as_deref().filter(|s| take(sep + str_width(s)));
        let clock = elapsed && take(sep + str_width(&self.clock));
        let checks = self.checks.as_deref().filter(|s| take(sep + str_width(s)));
        let roles = self.roles.iter().take_while(|role| take(sep + str_width(role)));

        let mut spans = vec![mark];
        let mut label = String::new();
        if lead {
            label.push_str(self.lead);
            label.push(' ');
        } else if stopped {
            label.push_str(strings::TURN_STOPPED);
            if elapsed { label.push_str(BETWEEN); }
        }
        if elapsed { label.push_str(&self.elapsed); }
        for text in [clock.then_some(self.clock.as_str()), running, steps].into_iter().flatten() {
            if !label.is_empty() { label.push_str(BETWEEN); }
            label.push_str(text);
        }
        if let Some(counts) = changes {
            if !label.is_empty() {
                label.push_str(BETWEEN);
                spans.push(Span::dim(std::mem::take(&mut label)));
            }
            spans.extend(counts);
        }
        for text in [agents, checks].into_iter().flatten() {
            if !label.is_empty() || spans.len() > 1 { label.push_str(BETWEEN); }
            label.push_str(text);
        }
        if !label.is_empty() { spans.push(Span::dim(label)); }
        for span in &self.outcomes[..outcomes] {
            let gap = if spans.len() == 1 { "" } else { BETWEEN };
            spans.push(Span::new(format!("{gap}{}", span.text), span.style));
        }
        for role in roles {
            let gap = if spans.len() == 1 { "" } else { BETWEEN };
            spans.push(Span::dim(format!("{gap}{role}")));
        }
        self.with_actions(spans, width, expand)
    }

    fn with_actions(&self, mut spans: Vec<Span>, width: usize, expand: bool) -> Line {
        let left: usize = spans.iter().map(Span::width).sum();
        let room = width.saturating_sub(left + ACTION_GAP);
        let mut right = Vec::new();
        let mut used = 0;
        if expand {
            used = str_width(KEY_VIEW);
            right.push(Span::bold(KEY_VIEW));
            let actions: usize = self.actions.iter().map(|s| str_width(BETWEEN) + str_width(s)).sum();
            if used + str_width(strings::TO_EXPAND) + actions <= room {
                used += str_width(strings::TO_EXPAND);
                right.push(Span::dim(strings::TO_EXPAND));
            }
        }
        for action in &self.actions {
            let gap = if right.is_empty() { "" } else { BETWEEN };
            let needed = str_width(gap) + str_width(action);
            if used + needed > room {
                if !self.compact { right.clear(); }
                break;
            }
            if !gap.is_empty() { right.push(Span::dim(gap)); }
            right.push(Span::bold(*action));
            used += needed;
        }
        if !right.is_empty() {
            spans.push(Span::raw(" ".repeat(width - left - used)));
            spans.extend(right);
        }
        Line::new(spans)
    }
}

fn step_tail(step: &Step) -> Vec<Span> {
    if !step.ok {
        let base = step.failure.clone().unwrap_or_else(|| strings::TOOL_FAILED_RESULT.to_string());
        let mut tail = vec![Span::raw(RESULT_GAP)];
        if step.kind == StepKind::Run && step.exit_code.is_some() {
            tail.push(Span::new(format!("{} ", strings::TOOL_FAILED), Style::new().fg(palette::TOOL_FAIL)));
        }
        tail.push(Span::new(base, step.failure_style()));
        return tail;
    }
    if let Some((added, removed)) = step.change {
        let [added, gap, removed] = super::tools::change_count_spans(added, removed);
        return vec![Span::raw(RESULT_GAP), added, gap, removed];
    }
    let mut tail = Vec::new();
    if step.kind == StepKind::Advisor {
        tail.push(Span::raw(RESULT_GAP));
        tail.push(Span::new(strings::TOOL_DONE, Style::new().fg(palette::TOOL_OK)));
    }
    if let Some(result) = &step.result {
        tail.push(Span::dim(format!("{RESULT_GAP}{result}")));
    }
    if let Some(took) = step.took.filter(|took| {
        (step.kind == StepKind::Run && took.as_secs() > 0)
            || (step.kind == StepKind::Advisor && took.as_millis() >= 100)
    }) {
        tail.push(Span::dim(format!("{RESULT_GAP}{:.1}s", took.as_secs_f32())));
    }
    tail
}

/// `1 file`, `3 files`.
pub(super) fn counted(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

#[cfg(test)]
mod tests {
    use super::{cached_row, KeptRow, Line, STEP_ROWS_DRAWN};
    use crate::tui::ground::Ground;

    #[test]
    fn active_row_cache_changes_with_width_indent_theme_and_ground() {
        let cache = KeptRow::default();
        let first = (80, "  ", 1, Ground::Unknown);
        let keys = [first, first, (100, first.1, first.2, first.3), (100, "    ", first.2, first.3),
                    (100, "    ", 2, first.3), (100, "    ", 2, Ground::Lightness { light: true })];
        let before = STEP_ROWS_DRAWN.with(std::cell::Cell::get);
        for key in keys {
            let row = cached_row(&cache, key, None, || Line::from_text("result"));
            assert_eq!(row.plain(), "result");
        }
        assert_eq!(STEP_ROWS_DRAWN.with(std::cell::Cell::get) - before, keys.len() - 1);
        *cache.borrow_mut() = None;
        assert_eq!(cached_row(&cache, first, None, || Line::from_text("new result")).plain(), "new result");
    }

    #[test]
    fn repainting_a_call_reuses_its_row_until_the_result_changes() {
        use crate::tui::tools::{Outcome, ToolCall, ToolGroup, ToolKind};
        use std::time::Duration;
        let outcome = |ok| Outcome { ok, declined: false, not_run: false, output: if ok { "ok" } else { "boom" }.into(),
            stderr: String::new(), change: None, exit_code: Some(i32::from(!ok)) };
        let mut group = ToolGroup::new(ToolCall::new("r".into(), ToolKind::Command {
            command: "cargo test".into(), background: false,
        }));
        let drawn = || STEP_ROWS_DRAWN.with(std::cell::Cell::get);
        let _ = group.turns_live_rows(80, Duration::ZERO, false);
        let running = drawn();
        for t in [32, 64, 96] { let _ = group.turns_live_rows(80, Duration::from_millis(t), false); }
        assert_eq!(drawn(), running);
        assert!(group.complete("r", outcome(true)));
        let finished = group.turns_live_rows(80, Duration::ZERO, false);
        assert_eq!(drawn(), running + 1);
        assert_eq!(finished, group.turns_live_rows(80, Duration::ZERO, false));
        assert_eq!(drawn(), running + 1);
        assert!(group.complete("r", outcome(false)));
        let changed = group.turns_live_rows(80, Duration::ZERO, false);
        assert!(changed[0].plain().contains("boom"));
        assert_eq!(drawn(), running + 2);
    }

}
