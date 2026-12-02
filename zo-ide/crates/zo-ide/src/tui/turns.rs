//! Compact rows for a turn. Calls render in order between the messages that led
//! to them. The open call can change in place until its rows enter scrollback.

use std::cell::RefCell;
#[cfg(test)]
use std::cell::Cell;
use std::time::Duration;
use super::ansi::{Color, Line, Span, Style};
use super::{palette, strings};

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
    /// Any other call: a helper spawned, an MCP tool, a plan update.
    Other,
}

/// One finished call.
#[derive(Debug, Clone)]
pub(super) struct Step {
    pub kind: StepKind,
    /// The row's word for it: `Read`, `Edit`, `Run`, a tool's name.
    pub verb: String,
    /// What it was done to: a path, a pattern, a command's first line.
    pub target: String,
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
        } else if super::style::current().style == super::style::TuiStyle::Marks
            && matches!(
                self.outcome_kind(),
                super::tools::ToolOutcomeKind::NotRun | super::tools::ToolOutcomeKind::Interrupted
            )
        {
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
        let available = room.saturating_sub(super::tools::call_closing().len());
        // Adding the exit mark takes cells from the command, keeping its
        // diagnostic as legible as it was before the mark.
        let mark_width = if step.kind == StepKind::Run && step.exit_code.is_some() {
            super::ansi::str_width(strings::TOOL_FAILED) + 1
        } else { 0 };
        let target = super::ansi::str_width(&step.target)
            .min((available + mark_width) / TARGET_SHARE).saturating_sub(mark_width);
        let style = tail.last().map_or(Style::new().dim(), |outcome| outcome.style);
        let cause = Line::new(vec![Span::new(format!("{RESULT_GAP}{why}"), style)]).truncated(available - target);
        tail.extend(cause.spans);
    }
    call_row(vec![Span::dim(lead)], &step.verb, &step.target, step.kind, Style::new().dim(), tail, width)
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
pub(super) fn running_step_row(spinner: Span, verb: &str, target: &str, kind: StepKind, note: Option<&str>, width: usize) -> Line {
    let mark = super::style::glyphs().result_first;
    let indent = mark.len() - mark.trim_start().len();
    let lead = vec![Span::raw(" ".repeat(indent)), spinner, Span::raw(" ")];
    let tail = note.map(|note| vec![Span::dim(format!("{RESULT_GAP}{note}"))]).unwrap_or_default();
    call_row(lead, verb, target, kind, Style::new(), tail, width)
}

/// What stands between a call and what it came to, on every row that says
/// both — a step that names a target and one that does not alike.
const RESULT_GAP: &str = "  ";

/// A call's row: `lead`, the call — `Verb(target)`, or the verb alone — and
/// `tail`. The tail is kept before the target is: a target that does not fit
/// gives up its own end (an address its middle) so the result stays on the
/// row. The verb is bold and the target in its kind's colour
/// ([`target_spans`]); the parentheses take `style`.
fn call_row(lead: Vec<Span>, verb: &str, target: &str, kind: StepKind, style: Style, tail: Vec<Span>, width: usize) -> Line {
    let mut spans = lead;
    if target.is_empty() {
        spans.push(Span::bold(verb.to_string()));
        spans.extend(tail);
        return Line::new(spans).truncated(width);
    }
    let opening = super::tools::call_opening(verb);
    let closing = super::tools::call_closing();
    let fixed = spans.iter().chain(tail.iter()).map(Span::width).sum::<usize>()
        + super::ansi::str_width(&opening)
        + super::ansi::str_width(closing);
    let budget = width.saturating_sub(fixed).max(1);
    spans.extend(verb_spans(verb, &opening, style));
    spans.extend(fitted_target(kind, target, budget, style));
    spans.push(Span::new(closing, style));
    spans.extend(tail);
    Line::new(spans).truncated(width)
}

/// A call's opening ([`super::tools::call_opening`]) as spans: the verb bold,
/// what follows it in `style`.
fn verb_spans(verb: &str, opening: &str, style: Style) -> [Span; 2] {
    let rest = opening.strip_prefix(verb).unwrap_or(opening);
    [Span::bold(verb.to_string()), Span::new(rest.to_string(), style)]
}

/// A call's target cut to `budget` columns, in its kind's colour
/// ([`target_spans`]): an address gives up its middle, anything else its end,
/// under the quiet `…` a cut row ends on.
fn fitted_target(kind: StepKind, target: &str, budget: usize, style: Style) -> Vec<Span> {
    if kind == StepKind::Fetch && super::ansi::str_width(target) > budget {
        return vec![Span::new(super::paths::center_truncate_path(target, budget), style)];
    }
    Line::new(target_spans(kind, target, style)).truncated(budget).spans
}

/// What a call is done to, in its kind's colour: a file's name in
/// [`palette::FILE_NAME`], a command as code ([`command_spans`]), anything
/// else in `style` (안 2 「길잡이」).
fn target_spans(kind: StepKind, target: &str, style: Style) -> Vec<Span> {
    match kind {
        StepKind::Read | StepKind::Edit => vec![Span::new(target, Style::new().fg(palette::FILE_NAME))],
        StepKind::Run => command_spans(target).unwrap_or_else(|| vec![Span::new(target, style)]),
        _ => vec![Span::new(target, style)],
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
        let count = |color: Color| {
            if super::style::current().style == super::style::TuiStyle::Marks {
                Style::new().fg(color)
            } else {
                Style::new().fg(color).dim()
            }
        };
        return vec![
            Span::raw(RESULT_GAP),
            Span::new(format!("+{added}"), count(palette::CHANGE_ADDED)),
            Span::raw(" "),
            Span::new(format!("-{removed}"), count(palette::CHANGE_REMOVED)),
        ];
    }
    let mut tail = Vec::new();
    if step.kind == StepKind::Run && step.exit_code == Some(0) {
        tail.push(Span::raw(RESULT_GAP));
        tail.push(Span::new(strings::TOOL_DONE, Style::new().fg(palette::TOOL_OK)));
    }
    if let Some(result) = &step.result {
        tail.push(Span::dim(format!("{RESULT_GAP}{result}")));
    }
    if let Some(took) = step.took.filter(|took| step.kind == StepKind::Run && took.as_secs() > 0) {
        tail.push(Span::dim(format!("{RESULT_GAP}{:.1}s", took.as_secs_f32())));
    }
    tail
}

/// `1 file`, `3 files`.
fn counted(count: usize, one: &str, many: &str) -> String {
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
