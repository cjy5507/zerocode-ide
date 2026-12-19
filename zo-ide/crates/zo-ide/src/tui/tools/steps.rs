//! Commands a person opens where they stand.
//!
//! A group of finished commands is one row, `▸ Ran 3 commands`. A click opens
//! it into a row for each call, and a click on a call opens that call's own
//! source and output under it. Every part closes by itself. Nothing runs
//! again and nothing is asked of the model: the rows are the calls' own
//! results, drawn by the group that drew the closed row.
//!
//! The group keeps what is opened, so it holds as calls join the group, while
//! the answer starts and after the group has gone into history.
//!
//! The rows of a group never take more room than the screen can give them
//! (`room`): the calls that fit are listed and one row opens the rest.

use std::cell::RefCell;
use std::time::Duration;

use crate::tui::ansi::{str_width, Color, Hyperlink, Line, Role, Span, Style};
use crate::tui::turns::counted;
use crate::tui::wrap::wrap_line;

use super::{brief_command, command_summary, turns_command_target, ToolCall, ToolGroup, ToolKind, LIVE_TAIL_ROWS};

const CLOSED: &str = "▸ ";
const OPENED: &str = "▾ ";
/// Where the group's row starts, and its calls' rows and their text.
const GROUP_INDENT: &str = "  ";
const CALL_INDENT: &str = "    ";
const BODY_INDENT: &str = "      ";
const OUTPUT_BAR: &str = "│ ";
/// The end of a link that asks for all of a call's output, or of a group's.
const MORE: &str = "more";
/// The rows an opened call gives to its output: as many as the tail of a
/// running call holds, so the call's rows do not change in number when it ends.
const OUTPUT_ROWS: usize = LIVE_TAIL_ROWS;
/// The rows an opened call gives to a command its own row could not hold.
const SOURCE_ROWS: usize = 3;
/// A closed group says what runs now only when this much of it fits.
const MIN_RUNNING_COLUMNS: usize = 6;
/// A group that opens in place needs its row, one call and the row for the rest.
pub(in crate::tui) const MIN_ROOM: usize = 3;
const NO_OUTPUT: &str = "(no output)";
const NO_OUTPUT_YET: &str = "(no output yet)";
/// The rest of a line cut at the edge, as a row that opens all of it.
const FULL_OUTPUT: &str = "… full output";
/// What a group keeps of a call once it is in history, where it only has to
/// open and close: the start of its command and the first lines of its output.
/// The whole of both stay in the transcript, under its own limit.
const KEPT_COMMAND_BYTES: usize = 512;
const KEPT_LINE_BYTES: usize = 512;

/// The link colour, and no line under it: how a row that opens looks.
pub(super) fn accent() -> Style {
    Style::new().fg(Color::Role(Role::Link))
}

/// The row of a group stands out.
pub(super) fn head_style() -> Style {
    accent().bold()
}

/// A call's row is quieter than its group's, and stands out when opened.
fn call_style(open: bool) -> Style {
    if open { accent().bold() } else { accent().dim() }
}

fn linked(text: impl Into<String>, style: Style, link: &Hyperlink) -> Span {
    Span::new(text, style).linked(Some(link.clone()))
}

const fn triangle(open: bool) -> &'static str {
    if open { OPENED } else { CLOSED }
}

/// `text` cut to `room` columns, an ellipsis where it was cut.
fn clipped(text: &str, room: usize) -> String {
    if str_width(text) <= room {
        text.to_owned()
    } else if room == 0 {
        String::new()
    } else {
        Line::from_text(text).truncated(room).plain()
    }
}

/// `text` as far as `max` bytes reach, an ellipsis where it was cut.
fn cut_at(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// A row of output under its call, and whether the edge cut it.
fn bar_row(indent: &str, text: &str, width: usize) -> (Line, bool) {
    let row = Line::new(vec![Span::dim(indent), Span::dim(OUTPUT_BAR), Span::dim(text)]);
    let cut = row.width() > width;
    (row.truncated(width), cut)
}

/// A row that says how much is not shown and opens all of it.
fn rest_row(indent: &str, text: &str, link: Option<&Hyperlink>, width: usize) -> Line {
    let tail = match link {
        Some(link) => linked(text, accent().dim(), link),
        None => Span::dim(text),
    };
    Line::new(vec![Span::dim(indent), tail]).truncated(width)
}

/// What the person has opened in a group.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(in crate::tui) struct Opened {
    /// The calls of the group are listed under its row.
    group: bool,
    /// The calls whose source and output are shown, by [`ToolCall::slot`].
    calls: Vec<u32>,
}

impl Opened {
    fn has(&self, slot: u32) -> bool {
        self.calls.contains(&slot)
    }

    fn flip(&mut self, slot: u32) {
        match self.calls.iter().position(|&open| open == slot) {
            Some(at) => {
                self.calls.remove(at);
            }
            None => self.calls.push(slot),
        }
    }

    pub(super) fn forget(&mut self, slot: u32) {
        self.calls.retain(|&open| open != slot);
    }
}

/// An opened call's rows as last laid out, and what for: the width, the
/// indent, whether its command is among them, the room, the theme and the
/// ground. A finished call's output does not change, so the frames after the
/// first do not read it again.
pub(super) type KeptBody = RefCell<Option<(BodyDrawnFor, Vec<Line>)>>;
type BodyDrawnFor = (usize, usize, bool, usize, u64, crate::tui::ground::Ground);

/// What a click on one of a group's links asks for.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::tui) enum Step {
    /// A part of the group opened or closed: its rows are drawn again.
    Toggled,
    /// The details page of these transcript positions: all of a call's output.
    Details(Vec<usize>),
    /// No link of this group.
    Unknown,
}

impl ToolCall {
    /// What a call keeps in history: see [`KEPT_COMMAND_BYTES`].
    fn slim(&mut self) {
        if let ToolKind::Command { command, .. } = &mut self.kind {
            *command = cut_at(command, KEPT_COMMAND_BYTES);
        }
        if let Some(done) = self.done.as_mut() {
            let text = runtime::live_output::sanitize_live_output(&done.output);
            let lines: Vec<&str> = text.trim_end_matches('\n').lines().collect();
            self.output_lines = Some(lines.len());
            done.output = lines.iter().take(OUTPUT_ROWS).map(|line| cut_at(line, KEPT_LINE_BYTES)).collect::<Vec<_>>().join("\n");
            done.stderr = String::new();
            done.change = None;
        }
        *self.kept.get_mut() = super::KeptCall::default();
        *self.preview.get_mut() = None;
        *self.body.get_mut() = None;
    }

    /// The bytes this call holds of its command and output.
    fn held_bytes(&self) -> usize {
        let command = match &self.kind {
            ToolKind::Command { command, .. } => command.len(),
            _ => 0,
        };
        command + self.done.as_ref().map_or(0, |done| done.output.len())
    }
}

impl ToolGroup {
    /// The id the group's links carry, the same from the group's first call to
    /// the end of its history. A call's link adds `.<slot>` to it, the link
    /// to all of a call's output `.<slot>.more`, and the link to the calls
    /// that did not fit `.more`.
    pub(super) fn group_id(&self) -> &str {
        &self.link_pair().0
    }

    /// The link on the group's own row.
    pub(in crate::tui) fn group_link(&self) -> Hyperlink {
        self.link_pair().1.clone()
    }

    fn call_id(&self, slot: u32) -> String {
        format!("{}.{slot}", self.group_id())
    }

    fn id_link(id: &str) -> Hyperlink {
        Hyperlink::run_row(id).expect("an id of letters, digits and dots")
    }

    /// The group as history keeps it: the same rows, a bounded part of every
    /// call's command and output ([`KEPT_COMMAND_BYTES`]), nothing of the
    /// caches a live group draws from.
    pub(in crate::tui) fn slimmed(mut self) -> Self {
        self.calls.iter_mut().for_each(ToolCall::slim);
        self.diff_cache.get_mut().clear();
        self.invalidate_rows();
        self
    }

    /// The bytes the group holds of its commands and their output.
    pub(in crate::tui) fn held_bytes(&self) -> usize {
        self.calls.iter().map(ToolCall::held_bytes).sum()
    }

    /// What is opened, to put back what a click that could not draw it changed.
    pub(in crate::tui) fn opened(&self) -> Opened {
        self.opened.clone()
    }

    pub(in crate::tui) fn set_opened(&mut self, opened: Opened) {
        self.opened = opened;
    }

    /// Whether the rows of this group open in place: commands, each one
    /// finished clean or still running. A group with anything else keeps its
    /// own rows — a failure is shown, never folded.
    pub(in crate::tui) fn discloses(&self) -> bool {
        !self.calls.is_empty()
            && self.calls.iter().all(|call| {
                matches!(call.kind, ToolKind::Command { background: false, .. })
                    && (call.done.is_none() || call.clean_activity())
            })
    }

    /// [`Self::discloses`] for a group that is over: nothing still runs.
    pub(in crate::tui) fn discloses_when_done(&self) -> bool {
        self.discloses() && self.calls.iter().all(|call| call.done.is_some())
    }

    /// The group's rows with the links that open them, in at most `room`
    /// rows, or `None` where the group's own rows stand: a single command that
    /// still runs shows its usual progress.
    pub(in crate::tui) fn disclosure_rows(&self, width: usize, room: usize, elapsed: Duration) -> Option<Vec<Line>> {
        if !self.discloses() {
            return None;
        }
        if let [call] = self.calls.as_slice() {
            return call.done.is_some().then(|| self.single_rows(call, width, room));
        }
        Some(self.group_rows(width, room, elapsed))
    }

    /// `▸ Ran <command>`: one command, whose output opens right under it.
    fn single_rows(&self, call: &ToolCall, width: usize, room: usize) -> Vec<Line> {
        let ToolKind::Command { command, .. } = &call.kind else { return Vec::new() };
        let link = self.group_link();
        let open = self.opened.has(call.slot);
        let style = head_style();
        let head = Line::new(vec![
            Span::dim(GROUP_INDENT),
            linked(triangle(open), style, &link),
            linked(command_summary(command), style, &link),
        ]);
        let cut = head.width() > width;
        let mut head = head.truncated(width);
        head.fill = true;
        head.keeps_lead = true;
        let mut rows = vec![head];
        if open {
            let source = cut || brief_command(command) != command.trim();
            rows.extend(self.open_rows(call, CALL_INDENT, width, source, room.saturating_sub(1)));
        }
        rows
    }

    /// `▸ Ran 3 commands`, and under it once opened a row for each call that
    /// fits, then one that opens the rest.
    fn group_rows(&self, width: usize, room: usize, elapsed: Duration) -> Vec<Line> {
        let link = self.group_link();
        let open = self.opened.group;
        let finished = self.calls.iter().filter(|call| call.done.is_some()).count();
        let count = if finished == 0 {
            format!("Running {}", counted(self.calls.len(), "command", "commands"))
        } else {
            format!("Ran {}", counted(finished, "command", "commands"))
        };
        let style = head_style();
        let mut spans = vec![Span::dim(GROUP_INDENT), linked(triangle(open), style, &link), linked(count, style, &link)];
        if let Some(call) = self.calls.iter().find(|call| call.done.is_none()).filter(|_| !open) {
            spans.extend(self.running_tail(call, width, &spans, elapsed));
        }
        let mut head = Line::new(spans).truncated(width);
        head.fill = true;
        head.keeps_lead = true;
        let mut rows = vec![head];
        if open {
            let total = self.calls.len();
            let mut shown = 0;
            for call in &self.calls {
                // The row for the calls left over is kept while any is.
                let keep = usize::from(shown + 1 < total);
                if rows.len() + 1 + keep > room {
                    break;
                }
                rows.push(self.call_row(call, width, elapsed));
                shown += 1;
                if self.opened.has(call.slot) {
                    let source = Self::call_target(call).is_some_and(|(target, lines)| {
                        lines > 1 || str_width(&target) > Self::target_room(width, call.done.is_none())
                    });
                    let left = room.saturating_sub(rows.len() + keep);
                    rows.extend(self.open_rows(call, BODY_INDENT, width, source, left));
                }
            }
            if shown < total {
                let rest = total - shown;
                let text = format!("… +{rest} more {}", if rest == 1 { "command" } else { "commands" });
                rows.push(rest_row(CALL_INDENT, &text, Some(&Self::id_link(&format!("{}.{MORE}", self.group_id()))), width));
            }
        }
        rows
    }

    /// ` · ⠋ running <command>`: what a closed group says of the call that
    /// runs now, while the count above it stays as it is.
    fn running_tail(&self, call: &ToolCall, width: usize, so_far: &[Span], elapsed: Duration) -> Vec<Span> {
        const LEAD: &str = " · ";
        const SAID: &str = " running ";
        let spinner = self.row_glyph(call, elapsed);
        let used: usize = so_far.iter().map(Span::width).sum();
        let room = width.saturating_sub(used + str_width(LEAD) + spinner.width() + str_width(SAID));
        let Some((target, _)) = Self::call_target(call).filter(|_| room >= MIN_RUNNING_COLUMNS) else {
            return if used + 1 + spinner.width() <= width { vec![Span::dim(" "), spinner] } else { Vec::new() };
        };
        vec![Span::dim(LEAD), spinner, Span::dim(SAID), Span::dim(clipped(&target, room))]
    }

    /// A call's command as its row shows it — the first line, cleaned — and
    /// how many lines the command has.
    fn call_target(call: &ToolCall) -> Option<(String, usize)> {
        let ToolKind::Command { command, .. } = &call.kind else { return None };
        let (target, _) = turns_command_target(command);
        Some((crate::util::ansi::sanitize_inline(&target), command.lines().count()))
    }

    /// The columns a call's command has on its row, once the row's own words
    /// and the spinner of a running call are taken off.
    fn target_room(width: usize, running: bool) -> usize {
        let verb = if running { "Running ".len() + 2 } else { "Ran ".len() };
        width.saturating_sub(str_width(CALL_INDENT) + str_width(CLOSED) + verb)
    }

    /// `▸ Ran <command>`, or `▸ Running <command> ⠋`.
    fn call_row(&self, call: &ToolCall, width: usize, elapsed: Duration) -> Line {
        let Some((target, _)) = Self::call_target(call) else { return Line::empty() };
        let link = Self::id_link(&self.call_id(call.slot));
        let running = call.done.is_none();
        let open = self.opened.has(call.slot);
        let style = call_style(open);
        let mut spans = vec![
            Span::dim(CALL_INDENT),
            linked(triangle(open), style, &link),
            linked(if running { "Running " } else { "Ran " }, style, &link),
            linked(clipped(&target, Self::target_room(width, running)), style, &link),
        ];
        if running {
            spans.push(Span::dim(" "));
            spans.push(self.row_glyph(call, elapsed));
        }
        let mut row = Line::new(spans).truncated(width);
        row.keeps_lead = true;
        row
    }

    /// What an opened call shows under its row, in at most `room` rows: the
    /// command's own lines when the row could not hold them, then the output
    /// — the tail of what a running call has printed, the first rows of a
    /// finished call's. What is left out, or cut at the edge, is told by the
    /// last row, which asks for all of it.
    fn open_rows(&self, call: &ToolCall, indent: &str, width: usize, source: bool, room: usize) -> Vec<Line> {
        let ToolKind::Command { command, .. } = &call.kind else { return Vec::new() };
        if room == 0 {
            return Vec::new();
        }
        let Some(done) = call.done.as_ref() else {
            let mut rows = Vec::new();
            if source {
                rows.extend(source_rows(command, indent, width).0);
            }
            call.update_preview();
            match call.preview.borrow().as_deref() {
                Some(preview) => preview.draw(&mut rows, indent, width, true),
                None => rows.push(bar_row(indent, NO_OUTPUT_YET, width).0),
            }
            // What a running call printed last matters most.
            let extra = rows.len().saturating_sub(room);
            rows.drain(..extra);
            return rows;
        };
        let key = (width, indent.len(), source, room, crate::tui::theme::revision(), crate::tui::ground::current());
        if let Some((drawn_for, rows)) = call.body.borrow().as_ref() {
            if *drawn_for == key {
                return rows.clone();
            }
        }
        let mut rows = Vec::new();
        let mut hidden = 0;
        let mut wide = false;
        if source {
            let (lines, cut) = source_rows(command, indent, width);
            rows.extend(lines);
            hidden += cut;
        }
        let (lines, cut, edge) = finished_rows(&done.output, call.output_lines, indent, width);
        rows.extend(lines);
        hidden += cut;
        wide |= edge;
        let mut more = hidden > 0 || wide;
        if rows.len() + usize::from(more) > room {
            let keep = room - 1;
            hidden += rows.len().saturating_sub(keep);
            rows.truncate(keep);
            more = true;
        }
        if more {
            let text = if hidden > 0 { format!("… +{hidden} lines") } else { FULL_OUTPUT.to_owned() };
            let link = call.transcript_at.map(|_| Self::id_link(&format!("{}.{MORE}", self.call_id(call.slot))));
            rows.push(rest_row(indent, &text, link.as_ref(), width));
        }
        *call.body.borrow_mut() = Some((key, rows.clone()));
        rows
    }

    /// The transcript positions a click on `id` shows in the details page when
    /// the rows cannot open where they stand: the group's, or one call's.
    pub(in crate::tui) fn details_for(&self, id: &str) -> Vec<usize> {
        let base = self.group_id();
        let Some(rest) = id.strip_prefix(base) else { return Vec::new() };
        let rest = rest.strip_prefix('.').unwrap_or(rest);
        if rest.is_empty() || rest == MORE {
            return self.calls.iter().filter_map(|call| call.transcript_at).collect();
        }
        let number = rest.split_once('.').map_or(rest, |(number, _)| number);
        self.calls
            .iter()
            .find(|call| call.slot.to_string() == number)
            .and_then(|call| call.transcript_at)
            .into_iter()
            .collect()
    }

    /// What a click on `id` does to this group.
    pub(in crate::tui) fn click(&mut self, id: &str) -> Step {
        let base = self.group_id().to_owned();
        if id == base {
            if !self.discloses() {
                return Step::Details(self.details_for(id));
            }
            match self.calls.as_slice() {
                [call] => {
                    let slot = call.slot;
                    self.opened.flip(slot);
                    self.opened.group = self.opened.has(slot);
                }
                _ => self.opened.group = !self.opened.group,
            }
            return Step::Toggled;
        }
        let Some(rest) = id.strip_prefix(base.as_str()).and_then(|rest| rest.strip_prefix('.')) else {
            return Step::Unknown;
        };
        if rest == MORE {
            return Step::Details(self.details_for(id));
        }
        let (number, more) = match rest.split_once('.') {
            Some((number, MORE)) => (number, true),
            Some(_) => return Step::Unknown,
            None => (rest, false),
        };
        let Some(call) = number
            .parse::<u32>()
            .ok()
            .filter(|slot| slot.to_string() == number)
            .and_then(|slot| self.calls.iter().find(|call| call.slot == slot))
        else {
            return Step::Unknown;
        };
        let (slot, at) = (call.slot, call.transcript_at);
        if more {
            return at.map_or(Step::Unknown, |at| Step::Details(vec![at]));
        }
        if !self.discloses() {
            return Step::Unknown;
        }
        self.opened.flip(slot);
        Step::Toggled
    }
}

/// A command's own lines — `$ ` before the first — wrapped at the edge and
/// held to [`SOURCE_ROWS`] rows; the rows left out are counted.
fn source_rows(command: &str, indent: &str, width: usize) -> (Vec<Line>, usize) {
    let hang = Span::dim(format!("{indent}  "));
    let wrapped: Vec<Line> = command
        .lines()
        .enumerate()
        .flat_map(|(at, text)| {
            let lead = if at == 0 { format!("{indent}$ ") } else { format!("{indent}  ") };
            let text = crate::util::ansi::sanitize_inline(text);
            wrap_line(&Line::new(vec![Span::dim(lead), Span::dim(text)]), width.max(1), &hang)
        })
        .map(|row| row.truncated(width))
        .collect();
    let cut = wrapped.len().saturating_sub(SOURCE_ROWS);
    (wrapped.into_iter().take(SOURCE_ROWS).collect(), cut)
}

/// A finished call's output: its first rows, as many as a running call's tail
/// holds, the count of the lines left out — `lines` is how many the output
/// had, when history kept only the start of it — and whether the edge cut a
/// row.
fn finished_rows(output: &str, lines: Option<usize>, indent: &str, width: usize) -> (Vec<Line>, usize, bool) {
    let text = runtime::live_output::sanitize_live_output(output);
    let shown: Vec<&str> = text.trim_end_matches('\n').lines().collect();
    let total = lines.unwrap_or(shown.len());
    if total == 0 {
        return (vec![bar_row(indent, NO_OUTPUT, width).0], 0, false);
    }
    let keep = (if total <= OUTPUT_ROWS { total } else { OUTPUT_ROWS - 1 }).min(shown.len());
    let mut cut = false;
    let rows = shown[..keep]
        .iter()
        .map(|line| {
            let (row, wide) = bar_row(indent, line, width);
            cut |= wide;
            row
        })
        .collect();
    (rows, total - keep, cut)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::tools::Outcome;

    fn command(id: &str, text: &str) -> ToolCall {
        ToolCall::new(id.to_string(), ToolKind::Command { command: text.to_string(), background: false })
    }

    fn done(output: &str) -> Outcome {
        Outcome {
            ok: true,
            declined: false,
            not_run: false,
            output: output.to_string(),
            stderr: String::new(),
            change: None,
            exit_code: Some(0),
        }
    }

    /// A group of `count` commands, each finished clean with `output`, the
    /// transcript's position of its call one more than its slot's.
    fn finished(count: usize, output: &str) -> ToolGroup {
        let mut group: Option<ToolGroup> = None;
        for n in 0..count {
            let mut call = command(&format!("c{n}"), &format!("echo check-{n}"));
            call.transcript_at = Some(n + 1);
            match group.as_mut() {
                Some(group) => group.push(call),
                None => group = Some(ToolGroup::new(call)),
            }
        }
        let mut group = group.expect("at least one command");
        for n in 0..count {
            assert!(group.complete(&format!("c{n}"), done(output)));
        }
        group
    }

    fn rows(group: &ToolGroup, width: usize, room: usize) -> Vec<String> {
        group
            .disclosure_rows(width, room, Duration::ZERO)
            .expect("the group opens in place")
            .iter()
            .map(Line::plain)
            .collect()
    }

    fn links(rows: &[Line]) -> Vec<String> {
        let mut seen: Vec<String> = Vec::new();
        for link in rows.iter().flat_map(|row| row.spans.iter()).filter_map(|span| span.link.as_ref()) {
            if !seen.iter().any(|known| known == link.as_str()) {
                seen.push(link.as_str().to_owned());
            }
        }
        seen
    }

    #[test]
    fn a_group_keeps_its_id_while_calls_join_it() {
        let mut group = ToolGroup::new(command("a", "echo one"));
        let id = group.group_id().to_owned();
        group.push(command("b", "echo two"));
        group.push(command("c", "echo three"));
        assert_eq!(group.group_id(), id, "three calls, one id");
        assert!(id.starts_with("steps-") && zerocode_core::run_link::is_run_id(&id), "{id}");
    }

    #[test]
    fn a_click_opens_the_calls_and_each_call_opens_and_closes_by_itself() {
        let mut group = finished(3, "one\ntwo");
        let id = group.group_id().to_owned();
        assert_eq!(rows(&group, 60, 40), ["  ▸ Ran 3 commands"]);

        assert_eq!(group.click(&id), Step::Toggled);
        assert_eq!(
            rows(&group, 60, 40),
            ["  ▾ Ran 3 commands", "    ▸ Ran echo check-0", "    ▸ Ran echo check-1", "    ▸ Ran echo check-2"]
        );

        assert_eq!(group.click(&format!("{id}.1")), Step::Toggled);
        assert_eq!(
            rows(&group, 60, 40),
            [
                "  ▾ Ran 3 commands",
                "    ▸ Ran echo check-0",
                "    ▾ Ran echo check-1",
                "      │ one",
                "      │ two",
                "    ▸ Ran echo check-2",
            ],
            "only the call that was clicked shows its output"
        );

        assert_eq!(group.click(&format!("{id}.2")), Step::Toggled);
        assert_eq!(rows(&group, 60, 40).len(), 8, "a second call opens beside the first");
        assert_eq!(group.click(&format!("{id}.1")), Step::Toggled);
        assert_eq!(rows(&group, 60, 40).len(), 6, "and the first closes by itself");

        assert_eq!(group.click(&id), Step::Toggled);
        assert_eq!(rows(&group, 60, 40), ["  ▸ Ran 3 commands"], "the group closes whole");
    }

    #[test]
    fn what_is_opened_stays_when_a_call_joins_the_group() {
        let mut first = command("a", "echo one");
        first.transcript_at = Some(1);
        let mut group = ToolGroup::new(first);
        let id = group.group_id().to_owned();
        assert!(group.complete("a", done("first result")));
        assert_eq!(group.click(&id), Step::Toggled, "a single command opens its own output");
        assert_eq!(rows(&group, 60, 40), ["  ▾ Ran echo one", "    │ first result"]);

        for (id, text, at) in [("b", "echo two", 2), ("c", "echo three", 3)] {
            let mut call = command(id, text);
            call.transcript_at = Some(at);
            group.push(call);
        }
        assert!(group.complete("b", done("second")));
        let opened = rows(&group, 60, 40);
        assert_eq!(
            opened,
            ["  ▾ Ran 2 commands", "    ▾ Ran echo one", "      │ first result", "    ▸ Ran echo two", "    ▸ Running echo three ⠋"]
                .map(String::from),
            "the first result is still open after the group grew"
        );
        assert!(group.complete("c", done("third")));
        assert_eq!(rows(&group, 60, 40).len(), 5, "and when the last one ends");
    }

    #[test]
    fn no_row_of_a_group_is_underlined_and_the_group_stands_out_from_its_calls() {
        let mut group = finished(3, "one");
        let id = group.group_id().to_owned();
        group.click(&id);
        group.click(&format!("{id}.0"));
        let rows = group.disclosure_rows(60, 40, Duration::ZERO).expect("opens");
        assert!(rows.iter().flat_map(|row| row.spans.iter()).all(|span| !span.style.underline), "{rows:?}");
        let style_of = |text: &str| {
            rows.iter()
                .flat_map(|row| row.spans.iter())
                .find(|span| span.text.contains(text))
                .unwrap_or_else(|| panic!("no span with {text:?}"))
                .style
        };
        assert_eq!(style_of("Ran 3 commands"), head_style(), "the group's own row is the brightest");
        assert!(style_of("echo check-1").dim, "a closed call is quieter");
        assert!(!style_of("echo check-0").dim && style_of("echo check-0").bold, "an opened call is not");
        assert_eq!(style_of("echo check-0").fg, accent().fg, "and every part that opens is the link colour");
    }

    #[test]
    fn every_link_of_a_group_is_a_run_link_of_the_group_or_one_of_its_calls() {
        let mut group = finished(2, "a\nb\nc\nd\ne\nf");
        let id = group.group_id().to_owned();
        group.click(&id);
        group.click(&format!("{id}.0"));
        let rows = group.disclosure_rows(60, 40, Duration::ZERO).expect("opens");
        let found = links(&rows);
        let expected = [id.clone(), format!("{id}.0"), format!("{id}.0.more"), format!("{id}.1")]
            .map(|id| format!("{}{id}", zerocode_core::run_link::SCHEME));
        assert_eq!(found, expected);
        // Clicks on what the group did not draw name nothing.
        for unknown in ["steps-ffffffffffffffff", &format!("{id}.7"), &format!("{id}.01"), &format!("{id}.1.x"), &format!("{id}.more.more"), &format!("{id}x")] {
            assert_eq!(group.click(unknown), Step::Unknown, "{unknown}");
        }
        assert_eq!(group.click(&format!("{id}.0.more")), Step::Details(vec![1]), "all of a call's output");
        assert_eq!(group.click(&format!("{id}.more")), Step::Details(vec![1, 2]), "and of the group's");
    }

    #[test]
    fn calls_that_do_not_fit_are_told_by_one_row_that_opens_the_rest() {
        let mut group = finished(20, "ok");
        let id = group.group_id().to_owned();
        group.click(&id);
        let shown = rows(&group, 60, 8);
        assert_eq!(shown.len(), 8, "{shown:?}");
        assert_eq!(shown[0], "  ▾ Ran 20 commands");
        assert_eq!(shown[1], "    ▸ Ran echo check-0");
        assert_eq!(shown[6], "    ▸ Ran echo check-5");
        assert_eq!(shown[7], "    … +14 more commands");
        let all = group.disclosure_rows(60, 8, Duration::ZERO).expect("opens");
        assert!(links(&all).contains(&format!("{}{id}.more", zerocode_core::run_link::SCHEME)));
        assert_eq!(group.click(&format!("{id}.more")), Step::Details((1..=20).collect()));
        // With room for all of them there is no such row.
        assert_eq!(rows(&group, 60, 30).len(), 21);
        // An opened call takes the room it needs and no more than there is.
        group.click(&format!("{id}.0"));
        let tight = rows(&group, 60, 8);
        assert_eq!(tight.len(), 8, "{tight:?}");
        assert!(tight[7].starts_with("    … +"), "{tight:?}");
    }

    #[test]
    fn a_row_is_never_wider_than_the_pane_and_a_pane_of_no_width_does_not_panic() {
        for text in ["echo hello", "cargo test --workspace --all-features -- --nocapture --test-threads=1", "echo 한글 명령어 입니다 한글 명령어 입니다"] {
            let mut first = command("a", text);
            first.transcript_at = Some(1);
            let mut group = ToolGroup::new(first);
            let mut second = command("b", &format!("{text} two"));
            second.transcript_at = Some(2);
            group.push(second);
            for (id, output) in [("a", "result of a very long line that goes on and on and on past any pane"), ("b", "")] {
                assert!(group.complete(id, done(output)));
            }
            let base = group.group_id().to_owned();
            group.click(&base);
            group.click(&format!("{base}.0"));
            group.click(&format!("{base}.1"));
            for width in 0..=44 {
                for row in group.disclosure_rows(width, 30, Duration::ZERO).expect("opens") {
                    assert!(width == 0 || row.width() <= width, "width {width}: {:?} is {} wide", row.plain(), row.width());
                }
            }
            // One command, too.
            let mut only = command("s", text);
            only.transcript_at = Some(3);
            let mut single = ToolGroup::new(only);
            assert!(single.complete("s", done("output that is wider than the pane for sure, yes it is")));
            let id = single.group_id().to_owned();
            single.click(&id);
            for width in 0..=44 {
                for row in single.disclosure_rows(width, 30, Duration::ZERO).expect("opens") {
                    assert!(width == 0 || row.width() <= width, "width {width}: {:?} is {} wide", row.plain(), row.width());
                }
            }
        }
    }

    #[test]
    fn a_command_or_a_result_the_row_cuts_stays_whole_in_the_page_behind_a_link() {
        let long = "cargo test --workspace --all-features -- --nocapture --test-threads=1 --exact the_one_that_fails";
        let mut call = command("a", long);
        call.transcript_at = Some(4);
        let mut group = ToolGroup::new(call);
        assert!(group.complete("a", done("a single line of output that is wider than the pane")));
        let id = group.group_id().to_owned();
        group.click(&id);
        let shown = rows(&group, 40, 30);
        assert_eq!(shown[0], "  ▾ Ran 1 command");
        assert!(shown[1].starts_with("    $ cargo test"), "the command's own lines are under its row: {shown:?}");
        assert!(shown.iter().any(|row| row.starts_with("    │ a single line") && row.ends_with('…')), "{shown:?}");
        assert_eq!(shown.last().map(String::as_str), Some("    … +1 lines"), "{shown:?}");
        assert_eq!(group.click(&format!("{id}.0.more")), Step::Details(vec![4]), "the whole command and output");

        // A short command whose one line of output is wider than the pane.
        let mut call = command("b", "echo hi");
        call.transcript_at = Some(5);
        let mut group = ToolGroup::new(call);
        assert!(group.complete("b", done(&"x".repeat(80))));
        let id = group.group_id().to_owned();
        group.click(&id);
        assert_eq!(
            rows(&group, 30, 30),
            ["  ▾ Ran echo hi".to_owned(), format!("    │ {}…", "x".repeat(23)), "    … full output".to_owned()]
        );
        assert_eq!(group.click(&format!("{id}.0.more")), Step::Details(vec![5]));
    }

    #[test]
    fn a_failure_keeps_its_own_rows() {
        let mut first = command("a", "echo fine");
        first.transcript_at = Some(3);
        let mut group = ToolGroup::new(first);
        group.push(command("b", "false"));
        assert!(group.complete("a", done("")));
        assert!(group.complete("b", Outcome { ok: false, exit_code: Some(1), ..done("") }));
        assert!(!group.discloses());
        assert!(group.disclosure_rows(60, 40, Duration::ZERO).is_none());
        let id = group.group_id().to_owned();
        assert_eq!(group.click(&id), Step::Details(vec![3]), "a click on a group that does not open asks for its page");
    }

    #[test]
    fn what_history_keeps_of_a_group_is_small_and_draws_the_same_rows() {
        use std::fmt::Write as _;
        let big = (0..40_000).fold(String::new(), |mut text, n| {
            let _ = writeln!(text, "line number {n}");
            text
        });
        let mut group = finished(3, &big);
        let id = group.group_id().to_owned();
        group.click(&id);
        group.click(&format!("{id}.1"));
        let before = rows(&group, 60, 40);
        assert!(group.held_bytes() > 1_000_000);
        let kept = group.slimmed();
        assert!(kept.held_bytes() < 8 * 1024, "{} bytes", kept.held_bytes());
        assert_eq!(rows(&kept, 60, 40), before, "the same rows, from what was kept");
        assert!(before.iter().any(|row| row.contains("+39997 lines")), "{before:?}");
    }

    #[test]
    fn a_running_call_shows_what_it_has_printed_under_its_own_row() {
        let handle = runtime::live_output::register(Some("steps_live_a"));
        handle.writer().append_stdout(b"building\nlinking\n");
        let mut first = command("a", "echo one");
        first.transcript_at = Some(1);
        let mut group = ToolGroup::new(first);
        group.push(command("steps_live_a", "make"));
        assert!(group.complete("a", done("")));
        let id = group.group_id().to_owned();
        assert_eq!(group.click(&id), Step::Toggled);
        assert_eq!(group.click(&format!("{id}.1")), Step::Toggled);
        let live = rows(&group, 60, 40);
        assert_eq!(live[0], "  ▾ Ran 1 command");
        assert!(live.iter().any(|row| row.starts_with("    ▾ Running make")), "{live:?}");
        assert!(live.iter().any(|row| row.ends_with("│ linking")), "{live:?}");
        handle.writer().append_stdout(b"done\n");
        assert!(rows(&group, 60, 40).iter().any(|row| row.ends_with("│ done")), "the next frame shows more of it");
        for width in 1..=30 {
            for row in group.disclosure_rows(width, 40, Duration::ZERO).expect("opens") {
                assert!(row.width() <= width, "width {width}: {:?}", row.plain());
            }
        }
        drop(handle);
    }

    #[test]
    fn what_a_command_says_or_prints_reaches_the_screen_as_text_and_never_as_a_control_or_a_link() {
        let hostile = "\u{1b}[31mred\u{1b}[0m \u{1b}]8;;https://evil.example/x\u{7}click\u{1b}]8;;\u{7}\u{7}\u{8}\r\u{1b}[2J";
        let handle = runtime::live_output::register(Some("steps_live_hostile"));
        handle.writer().append_stdout(format!("{hostile} building\nlinking {hostile}\n").as_bytes());
        let own = format!("{}steps-", zerocode_core::run_link::SCHEME);
        let check = |group: &ToolGroup, when: &str| {
            for width in [8, 20, 60] {
                for row in group.disclosure_rows(width, 40, Duration::ZERO).expect("opens") {
                    for span in &row.spans {
                        let at = format!("{when}, width {width}: {:?}", span.text);
                        assert!(!span.text.chars().any(char::is_control), "a control character in {at}");
                        assert!(!span.text.contains("evil.example"), "a foreign address in {at}");
                        if let Some(link) = &span.link {
                            assert!(link.as_str().starts_with(&own), "a link that is not the group's in {at}: {}", link.as_str());
                        }
                    }
                }
            }
        };

        let mut first = command("a", &format!("echo {hostile}\nrm {hostile}"));
        first.transcript_at = Some(1);
        let mut group = ToolGroup::new(first);
        group.push(command("steps_live_hostile", &format!("make {hostile}")));
        assert!(group.complete("a", done(&format!("{hostile} first\nsecond {hostile}\n"))));
        let id = group.group_id().to_owned();
        check(&group, "closed, one still running");
        for step in [id.clone(), format!("{id}.0"), format!("{id}.1")] {
            assert_eq!(group.click(&step), Step::Toggled);
        }
        check(&group, "open, one still running");

        let mut only = command("s", &format!("echo {hostile}\nrm {hostile}"));
        only.transcript_at = Some(2);
        let mut single = ToolGroup::new(only);
        assert!(single.complete("s", done(&format!("{hostile} out\n"))));
        let id = single.group_id().to_owned();
        assert_eq!(single.click(&id), Step::Toggled);
        check(&single, "a single command");
        drop(handle);
    }
}
