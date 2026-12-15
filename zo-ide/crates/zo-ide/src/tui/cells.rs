//! 히스토리 셀 조립 — `RenderBlock` 과 부팅 정보를 codex 문법의 줄로.
//!
//! 접두어는 [`super::style::glyphs`] 의 것이다: 답변의 첫 행은 `⏺ ` / 이어지는
//! 줄 `  `, 유저는 `> ` / `  `. 도구 셀은 [`super::tools`] 가 따로 조립한다
//! (codex `exec_cell/`).
//!
//! 스트리밍은 [`MarkdownStream`] 이 codex 의 두 영역 모델 그대로 돌린다 —
//! 확정 영역은 애니메이션 큐를 타고 스크롤백으로, 미확정 꼬리는 뷰포트의
//! 활성 셀 칸으로.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::ops::Range;

use runtime::message_stream::{SystemLevel, TodoResultItem, TodoResultStatus};

use super::ansi::{Color, Line, Span, Style};
use super::holdback;
use super::markdown;
use super::palette;
use super::paths::center_truncate_path;
use super::wrap::wrap_line;

/// 셀 접두어 — 첫 줄과 이어지는 줄.
#[derive(Debug, Clone)]
pub struct Prefix {
    pub initial: Span,
    pub subsequent: Span,
}

impl Prefix {
    #[must_use]
    pub fn new(initial: Span, subsequent: Span) -> Self {
        Self {
            initial,
            subsequent,
        }
    }

    /// 답변·reasoning 셀의 `• ` / `  ` — the look's answer mark
    /// ([`super::style::Glyphs::answer`]).
    #[must_use]
    pub fn bullet() -> Self {
        Self::new(
            Span::new(super::style::glyphs().answer, palette::cell_marker()),
            Span::raw("  "),
        )
    }

    /// 답변 셀의 첫 행 — 답 하나의 첫 행에 `⏺ ` 를 단다. 칸이 표식을 한 번만
    /// 내므로 조각으로 흘러도 답마다 하나다.
    #[must_use]
    pub fn hang() -> Self {
        Self::new(Span::raw(super::style::glyphs().answer), Span::raw("  "))
    }

    /// 유저 셀의 `› ` / `  ` — the look's mark for the person's words.
    #[must_use]
    pub fn user() -> Self {
        Self::new(Span::new(super::style::glyphs().user, palette::user_marker()), Span::raw("  "))
    }

    /// 도구 출력의 `  └ ` / `    ` (marks: `  ⎿ `).
    #[must_use]
    pub fn tool_output() -> Self {
        let glyphs = super::style::glyphs();
        Self::new(Span::dim(glyphs.result_first), Span::raw(glyphs.result_rest))
    }

    fn width(&self) -> usize {
        self.initial.width().max(self.subsequent.width())
    }
}

/// 줄들을 폭 `width` 에 맞춰 접고 접두어를 입힌다. `first` 가 거짓이면
/// 첫 줄에도 이어지는 접두어를 쓴다 — 스트리밍으로 나눠 넣을 때의 이음매다.
#[must_use]
pub fn prefixed(lines: &[Line], width: usize, prefix: &Prefix, first: bool) -> Vec<Line> {
    prefixed_marking(lines, width, None, prefix, first).0
}

/// Right-hand breathing room for `Marks` prose so wrapped lines never slam
/// into the pane's right border or scrollbar on ~100-column IDE splits.
const PROSE_RIGHT_GUTTER: usize = 3;
/// The narrowest pane that keeps [`PROSE_RIGHT_GUTTER`]: below it every
/// column is the text's.
const PROSE_GUTTER_FROM: usize = 40;

/// [`prefixed`] for prose: its lines wrap at the reading width when the look
/// has one, and remember it, so a screen rebuilt wider wraps them there
/// again. A code row and a table's row keep the pane's width.
#[must_use]
pub fn prefixed_prose(lines: &[Line], width: usize, prefix: &Prefix, first: bool) -> Vec<Line> {
    let look = super::style::current();
    let measure = if width >= PROSE_GUTTER_FROM {
        let safe_width = width.saturating_sub(PROSE_RIGHT_GUTTER);
        Some(look.prose_width.map_or(safe_width, |cap| cap.min(safe_width)))
    } else {
        look.prose_width
    };
    prefixed_marking(lines, width, measure, prefix, first).0
}

/// [`prefixed`] 와 같되 **마커를 가져갔는지**를 함께 준다.
///
/// 스트리밍이 원문을 조각으로 나눠 렌더할 때 필요한 유일한 이음매 상태다:
/// `• ` 는 셀 전체에서 내용이 있는 **첫 줄** 하나만 가져가므로, 앞 조각이
/// 그것을 이미 썼는지 다음 조각에 넘겨 줘야 한다.
fn prefixed_marking(
    lines: &[Line],
    width: usize,
    measure: Option<usize>,
    prefix: &Prefix,
    first: bool,
) -> (Vec<Line>, bool) {
    #[cfg(test)]
    markdown::probe::wrapped(lines.len());
    let pane_content = width.saturating_sub(prefix.width()).max(1);
    // Prose is no wider than the reading width; `None` is the pane's width.
    let measure = measure.filter(|measure| *measure < width);
    let prose_content = prose_columns(width, measure, prefix);
    let look = super::style::current();
    let flush_code = look.flush_code;
    // A code block stands on a band of its own — a tint, never a border's
    // characters, so a mouse copy still carries the code alone.
    let code_band =
        palette::terminal_palette().map(|terminal_palette| Style::new().bg(palette::code_background(terminal_palette)));
    let mut out = Vec::new();
    // 셀 안의 빈 줄(문단 사이)에는 접두어를 붙이지 않는다 — 캡처의 답변 셀도
    // 그 자리가 진짜 빈 줄이다. 마커는 **내용이 있는 첫 줄**이 가져간다.
    let mut marker_pending = first;
    for line in lines {
        let banded;
        let line = match code_band.filter(|_| line.code) {
            Some(band) => {
                banded = line.clone().styled(line.style.patch(band));
                &banded
            }
            None => line,
        };
        let wraps_at_the_pane = line.code || line.wide;
        let content = if wraps_at_the_pane { pane_content } else { prose_content };
        // A long list item or quote wraps under its own text: the renderer
        // names the indent it sits under, and every continuation row starts
        // with it (codex wraps with the indent stack as `subsequent_indent`).
        let hanging = line.continuation.clone().unwrap_or_else(|| Span::raw(""));
        // `codeBlocksFlush`: a code row starts at column 0 — no cell prefix,
        // so a mouse selection of it copies the code and nothing before it.
        if flush_code && line.code {
            let mut origin = Line::new(line.spans.clone()).styled(line.style);
            origin.code = true;
            let origin = std::sync::Arc::new(origin.with_continuation(Some(hanging.clone())));
            for mut row in wrap_line(line, width.max(1), &hanging) {
                row.origin = Some(std::sync::Arc::clone(&origin));
                out.push(row);
            }
            continue;
        }
        // The rows remember the line they came from, with the cell prefix on
        // it, so a screen rebuilt at another width re-wraps the line.
        let mut origin: Option<std::sync::Arc<Line>> = None;
        for wrapped in wrap_line(line, content, &hanging) {
            if wrapped.spans.iter().all(|span| span.text.is_empty()) {
                // A blank row inside a code block stays on the block's band.
                out.push(if line.code { Line::empty().styled(line.style) } else { Line::empty() });
                continue;
            }
            let marker = if marker_pending {
                marker_pending = false;
                prefix.initial.clone()
            } else {
                prefix.subsequent.clone()
            };
            let origin = origin.get_or_insert_with(|| {
                let mut origin = origin_line(line, &marker, &prefix.subsequent, &hanging);
                origin.code = line.code;
                origin.fill = line.fill;
                origin.keeps_lead = line.keeps_lead;
                if !wraps_at_the_pane {
                    origin.measure = measure.and_then(|measure| u16::try_from(measure).ok());
                }
                std::sync::Arc::new(origin)
            });
            let mut row = wrapped.prefixed(marker);
            row.origin = Some(std::sync::Arc::clone(origin));
            out.push(row);
        }
    }
    (out, first && !marker_pending)
}

/// The columns a prose line's text gets in a cell `width` wide under
/// `prefix`: the reading width `measure` when it is narrower than the pane,
/// else the pane — the prefix taken off.
fn prose_columns(width: usize, measure: Option<usize>, prefix: &Prefix) -> usize {
    measure.filter(|measure| *measure < width).unwrap_or(width).saturating_sub(prefix.width()).max(1)
}

/// The logical line a cell's rows were wrapped from, as the ring keeps it:
/// the marker its first row wore in front of the renderer's spans, and a
/// continuation of the cell's subsequent prefix plus the line's own hanging
/// indent — wrapped at any width this gives the rows the cell would print.
fn origin_line(line: &Line, marker: &Span, subsequent: &Span, hanging: &Span) -> Line {
    let mut spans = Vec::with_capacity(line.spans.len() + 1);
    spans.push(marker.clone());
    spans.extend(line.spans.iter().cloned());
    let mut continuation = subsequent.clone();
    continuation.text.push_str(&hanging.text);
    if !hanging.text.trim().is_empty() {
        continuation.style = hanging.style;
    }
    Line::new(spans)
        .styled(line.style)
        .with_continuation(Some(continuation))
}

/// How many logical lines these rows belong to: rows sharing an origin are
/// one line, a row without one is a line of its own. Width-independent, which
/// is what lets a width change carry "how much went out" across the render.
fn logical_lines(rows: &[Line]) -> usize {
    let mut count = 0;
    let mut last: Option<*const Line> = None;
    for row in rows {
        if let Some(origin) = &row.origin {
            let pointer = std::sync::Arc::as_ptr(origin);
            if last != Some(pointer) {
                count += 1;
                last = Some(pointer);
            }
        } else {
            count += 1;
            last = None;
        }
    }
    count
}

/// How many rows the first `lines` logical lines of `rows` take.
fn rows_of_first_lines(rows: &[Line], lines: usize) -> usize {
    let mut seen = 0;
    let mut last: Option<*const Line> = None;
    for (index, row) in rows.iter().enumerate() {
        let starts_line = if let Some(origin) = &row.origin {
            let pointer = std::sync::Arc::as_ptr(origin);
            let starts = last != Some(pointer);
            last = Some(pointer);
            starts
        } else {
            last = None;
            true
        };
        if starts_line {
            if seen == lines {
                return index;
            }
            seen += 1;
        }
    }
    rows.len()
}

/// 원문 조각 하나를 렌더한 결과 — [`MarkdownStream`] 의 증분 렌더가 쓴다.
struct Segment {
    /// 꼬리 빈 줄을 **다듬은** 표시 행들. 조각 하나짜리 문서라면 이것이 곧
    /// `prefixed(markdown::render_wrapped(…))` 다.
    lines: Vec<Line>,
    /// 다듬기가 떼어 낸 꼬리 빈 줄들. 뒤에 조각이 더 붙으면 도로 끼워야 한다.
    pad: Vec<Line>,
    /// 이 조각이 `• ` 마커를 가져갔는지.
    marker: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MarkdownStreamKind {
    Answer,
    ToolSummary,
    Reasoning,
}

/// Split structured reasoning-summary parts into the status header and
/// renderable content. This follows codex 0.151's part grammar exactly.
#[must_use]
pub(crate) fn split_reasoning_summary_parts(reasoning_parts: &[String]) -> (String, String) {
    let mut leading_empty_part_header = None;
    let mut content_parts = Vec::with_capacity(reasoning_parts.len());

    for part in reasoning_parts {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }

        let header_end = part.strip_prefix("**").and_then(|after_open| {
            after_open
                .find("**")
                .and_then(|close| (close > 0).then_some(close + 4))
        });
        let body = header_end.map_or(part, |header_end| &part[header_end..]);
        if body.trim() == "<!-- -->" {
            if content_parts.is_empty() && leading_empty_part_header.is_none() {
                if let Some(header_end) = header_end {
                    leading_empty_part_header = Some(part[..header_end].to_string());
                }
            }
            continue;
        }

        content_parts.push(part);
    }

    let content = content_parts.join("\n\n");
    if content.is_empty() {
        return (leading_empty_part_header.unwrap_or_default(), content);
    }

    if let Some(after_open) = content.strip_prefix("**") {
        if let Some(close) = after_open.find("**") {
            let after_close_idx = 2 + close + 2;
            let after_close = &content[after_close_idx..];
            if after_close.starts_with('\n') || after_close.starts_with('\r') {
                return (
                    content[..after_close_idx].to_string(),
                    after_close.to_string(),
                );
            }
        }
    }

    (leading_empty_part_header.unwrap_or_default(), content)
}

pub(crate) fn user_message_style() -> Style {
    user_message_style_for_palette(palette::terminal_palette())
}

fn user_message_style_for_palette(
    terminal_palette: Option<palette::TerminalPalette>,
) -> Style {
    terminal_palette.map_or_else(Style::new, |terminal_palette| {
        Style::new().bg(palette::band_background(terminal_palette))
    })
}

/// 유저 셀 — 셀 사이 빈 줄 하나와 본문. 터미널 팔레트가 있으면 본문은 codex
/// 의 띠(빈 줄·본문·빈 줄, 색칠)에 선다.
#[must_use]
pub fn user_cell(text: &str, width: usize) -> Vec<Line> {
    user_cell_for_palette(text, width, palette::terminal_palette())
}

fn user_cell_for_palette(
    text: &str,
    width: usize,
    terminal_palette: Option<palette::TerminalPalette>,
) -> Vec<Line> {
    let band = user_message_style_for_palette(terminal_palette);
    // What was said, without the blank lines before and after it: a message
    // handed over with a newline on either side — the window's pointer while
    // a turn works — is its words, not a band a row taller for each.
    let said: Vec<&str> = text.lines().collect();
    let first = said.iter().position(|line| !line.trim().is_empty()).unwrap_or(said.len());
    let last = said.iter().rposition(|line| !line.trim().is_empty()).map_or(first, |at| at + 1);
    // The band is each line's own style before it is wrapped, so the line a
    // row came from carries it. A resize rebuilds the rows above the head
    // from those lines, and a band the rows alone wore was lost there: the
    // band's blank rows kept their tint and the words stood between them on
    // the pane's own ground (zo 1.1.142, 2026-11-11).
    let body: Vec<Line> = said[first..last].iter().map(|line| Line::from_text(*line).styled(band)).collect();
    let body = if body.is_empty() {
        vec![Line::empty()]
    } else {
        body
    };
    // The tinted band is one leading blank + body + one trailing blank
    // (codex history_cell/messages.rs:265-270), so the text sits in the
    // band's vertical center instead of hugging its top edge, and the band's
    // own blank rows are the cell's gap (the app drops the one after it). A
    // terminal that answered no palette query draws no tint, and there the
    // band's blank rows are only more gap: the message stands under one
    // untinted gap alone (t-51389).
    if terminal_palette.is_none() {
        let mut out = vec![Line::empty()];
        out.extend(prefixed_prose(&body, width, &Prefix::user(), true));
        return out;
    }
    let mut out = vec![Line::empty()];
    out.extend(prefixed_prose(&body, width, &Prefix::user(), true));
    out.push(Line::empty());
    // The band's blank rows, and a blank line inside the message.
    for line in &mut out {
        line.style = band;
    }
    out
}

/// 시스템 통지 셀. 경고는 캡처의 `⚠ …` 노랑 줄이고, 그 외는 dim `• `.
#[must_use]
pub fn system_cell(level: SystemLevel, text: &str, width: usize) -> Vec<Line> {
    let trimmed = text.trim_end();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let (marker, style) = match level {
        SystemLevel::Error => (
            Span::new("⚠ ", Style::new().fg(Color::RED).bold()),
            Style::new().fg(Color::RED),
        ),
        SystemLevel::Warn => (
            Span::new("⚠ ", Style::new().fg(palette::NOTICE_WARN)),
            Style::new().fg(palette::NOTICE_WARN),
        ),
        SystemLevel::Success => (Span::dim("• "), Style::new()),
        SystemLevel::Info | SystemLevel::Housekeeping => (Span::dim("• "), Style::new().dim()),
    };
    let body: Vec<Line> = trimmed
        .lines()
        .map(|line| Line::new(vec![Span::new(line.to_string(), style)]))
        .collect();
    let prefix = Prefix::new(marker, Span::raw("  "));
    let mut out = vec![Line::empty()];
    out.extend(prefixed(&body, width, &prefix, true));
    out
}

/// A message a peer agent sent with `SendMessage` — not the person's own words,
/// so not the tinted user band: an envelope header naming the sender, and the
/// body indented under it. codex has no such cell (it has no teammate panes);
/// Claude Code's teammate message row is the shape followed. Before this the
/// framed text stood in a user cell, frame and all ("메시지 표시도 깔끔하게",
/// 2026-09-06).
#[must_use]
pub fn peer_message_cell(from: Option<&str>, body: &str, width: usize) -> Vec<Line> {
    let mut header = vec![
        Span::new("✉ ", Style::new().fg(Color::CYAN).bold()),
        Span::bold(super::strings::PEER_MESSAGE),
    ];
    if let Some(from) = from.map(str::trim).filter(|from| !from.is_empty()) {
        header.push(Span::dim(format!(" · {}", super::strings::peer_message_from(from))));
    }
    let lines: Vec<Line> = body.trim().lines().map(Line::from_text).collect();
    let prefix = Prefix::new(Span::raw("  "), Span::raw("  "));
    let mut out = vec![Line::empty(), Line::new(header).truncated(width)];
    out.extend(prefixed(&lines, width, &prefix, true));
    out
}

#[cfg(test)]
mod peer_message_cell_tests {
    use super::{peer_message_cell, Line};

    fn plain(lines: &[Line]) -> Vec<String> {
        lines.iter().map(Line::plain).collect()
    }

    /// The envelope names the sender when the frame did, and the body sits
    /// indented under it — no `› ` prompt marker, no `[message via …]` frame.
    #[test]
    fn a_peer_message_wears_an_envelope_not_the_persons_prompt() {
        assert_eq!(
            plain(&peer_message_cell(Some("reviewer"), "first line\nsecond line\n", 80)),
            vec!["", "✉ Message · from reviewer", "  first line", "  second line"]
        );
        assert_eq!(
            plain(&peer_message_cell(None, "hello", 80)),
            vec!["", "✉ Message", "  hello"]
        );
    }
}

/// 제출된 플랜의 히스토리 셀 — codex `history_cell/plans.rs::ProposedPlanCell`.
///
/// ```text
/// • Proposed Plan
///
///   <마크다운 본문, 두 칸 들여쓰기>
///
///   ↳ /plan off to approve · <경로>
/// ```
///
/// 마지막 줄만 우리 것이다. codex 의 셀에는 승인 힌트가 없지만 우리 계약은
/// 다르다: [`crate`] 의 `ExitPlanModeV2` 는 **쓰기 권한을 절대 돌려주지
/// 않는다**(모델이 자기 플랜을 자기가 승인하는 길이 되므로), 승인은 사람이
/// `/plan off` 로 하는 별개의 행동이다. 그 사실이 화면에 없으면 승인해야 할
/// 사람이 무엇을 해야 하는지 모른다.
///
/// 본문 줄바꿈 폭이 `width - 4` 인 것과 빈 줄이 앞뒤로 하나씩인 것은 codex
/// 그대로다. startup palette가 배경을 알면 본문 영역에 같은 저대비 패널색을
/// 입히고, 응답이 없으면 `Style::default()`로 남긴다.
#[must_use]
pub fn proposed_plan_cell(plan: &str, plan_path: Option<&str>, width: usize) -> Vec<Line> {
    proposed_plan_cell_for_palette(plan, plan_path, width, palette::terminal_palette())
}

fn proposed_plan_cell_for_palette(
    plan: &str,
    plan_path: Option<&str>,
    width: usize,
    terminal_palette: Option<palette::TerminalPalette>,
) -> Vec<Line> {
    let mut out = vec![
        Line::empty(),
        Line::new(vec![Span::dim("• "), Span::new("Proposed Plan", Style::new().bold())]),
        Line::empty(),
    ];

    let wrap = width.saturating_sub(4).max(1);
    let mut body = super::markdown::render_wrapped(plan.trim(), Some(wrap));
    if body.is_empty() {
        // codex 도 빈 플랜을 빈 화면으로 두지 않는다.
        body.push(Line::new(vec![Span::new(
            "(empty)".to_string(),
            Style::new().dim().italic(),
        )]));
    }
    for line in body {
        let mut spans = vec![Span::raw("  ")];
        spans.extend(line.spans);
        // A rule laid out to fill the plan's width keeps saying so.
        let mut row = Line::new(spans);
        row.fill = line.fill;
        out.push(row);
    }

    out.push(Line::empty());
    let mut hint = vec![
        Span::dim("  ↳ "),
        Span::new("/plan off".to_string(), Style::new().fg(Color::CYAN)),
        Span::dim(" to approve"),
    ];
    if let Some(path) = plan_path {
        hint.push(Span::dim(" · "));
        hint.push(Span::dim(path.to_string()));
    }
    out.push(Line::new(hint));
    let style = user_message_style_for_palette(terminal_palette);
    let hint_index = out.len().saturating_sub(1);
    for line in out.iter_mut().take(hint_index).skip(2) {
        line.style = style;
    }
    out
}

/// Completed `update_plan` / `TodoWrite` checklist — codex
/// `history_cell/plans.rs::PlanUpdateCell::display_lines`.
#[must_use]
pub fn plan_update_cell(items: &[TodoResultItem], width: usize) -> Vec<Line> {
    let mut out = vec![Line::new(vec![Span::dim("• "), Span::bold("Updated Plan")])];
    let content_width = width.saturating_sub(4).max(1);
    let mut body = Vec::new();

    if items.is_empty() {
        body.push(Line::new(vec![Span::new(
            "(no steps provided)",
            Style::new().dim().italic(),
        )]));
    } else {
        for item in items {
            let (box_str, step_style) = match item.status {
                TodoResultStatus::Completed => ("✔ ", Style::new().strike().dim()),
                TodoResultStatus::InProgress => {
                    ("□ ", Style::new().fg(Color::CYAN).bold())
                }
                TodoResultStatus::Pending => ("□ ", Style::new().dim()),
            };
            let step = Line::new(vec![
                Span::raw(box_str),
                Span::new(
                    crate::util::ansi::sanitize_inline(&item.content),
                    step_style,
                ),
            ]);
            body.extend(wrap_line(&step, content_width, &Span::raw("  ")));
        }
    }

    out.extend(prefixed(&body, width, &Prefix::tool_output(), true));
    out
}

/// 답한(또는 끊긴) 질문의 히스토리 셀 — codex
/// `history_cell/request_user_input.rs::RequestUserInputResultCell` 의 머리에,
/// 질문마다 한 줄(t-95970 C6): 질문의 머리표(없으면 질문 첫 줄)와 답.
/// 질문 오버레이는 뷰포트에 사는 화면이라 답과 함께 사라지고, 이 셀이 그
/// 자리를 스크롤백에 남긴다:
///
/// ```text
/// • Questions 2/2 answered
///   · Cache → Redis
///   · Checks → Unit, e2e
/// ```
///
/// 답 없는 질문 뒤에는 `(unanswered)`(dim)가 선다. 끊겼으면(`interrupted`)
/// 머리에 `(interrupted)`(시안)가 붙고, 답 없는 질문이 있으면 마지막에
/// `  ↳ interrupted with N unanswered` 가 선다 — 건너뛴 질문을 두고 보낸
/// 것은 끊긴 것이 아니고, 다 답하고도 거절한 것은 끊긴 것이다(t-174220).
/// `rows` 는 `(label, answers)` — 답이 없으면 `None`.
#[must_use]
pub fn question_cell(rows: &[(String, Option<Vec<String>>)], interrupted: bool, width: usize) -> Vec<Line> {
    let total = rows.len();
    let answered = rows.iter().filter(|(_, answers)| answers.is_some()).count();
    let mut header = vec![
        Span::dim("• "),
        Span::bold("Questions"),
        Span::dim(format!(" {answered}/{total} answered")),
    ];
    if interrupted {
        header.push(Span::new(
            " (interrupted)",
            Style::new().fg(palette::COMMAND_TOKEN),
        ));
    }
    let mut out = vec![Line::empty(), Line::new(header).truncated(width)];

    for (label, answers) in rows {
        let tail = match answers {
            Some(answers) => vec![
                Span::dim(" → "),
                Span::new(
                    crate::util::ansi::sanitize_inline(&answers.join(", ")),
                    Style::new().fg(palette::COMMAND_TOKEN),
                ),
            ],
            None => vec![Span::dim(" (unanswered)")],
        };
        out.extend(text_rows(label, Style::new(), (Span::raw("  · "), Span::raw("    ")), tail, width));
    }
    if interrupted && answered < total {
        let line = Line::new(vec![
            Span::new("  ↳ ", Style::new().fg(palette::COMMAND_TOKEN).dim()),
            Span::new(
                format!("interrupted with {} unanswered", total - answered),
                Style::new().fg(palette::COMMAND_TOKEN).dim(),
            ),
        ]);
        out.extend(wrap_line(&line, width, &Span::dim("    ")));
    }
    out
}

/// Text a person or a model wrote, as rows: each of its own lines wrapped on
/// its own, the first row behind `lead.0` and every other row — a wrapped
/// tail or the next line — behind `lead.1`; `tail` follows the last line. A
/// span never carries a line break: raw mode moves the cursor down without
/// going back to the first column, so a `\n` inside one row starts the next
/// line where this one ended (t-95970 C5).
fn text_rows(text: &str, style: Style, lead: (Span, Span), tail: Vec<Span>, width: usize) -> Vec<Line> {
    let (first, rest) = lead;
    let lines: Vec<&str> = text.trim_end().split('\n').map(|line| line.trim_end_matches('\r')).collect();
    let mut out = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let mut spans = vec![if index == 0 { first.clone() } else { rest.clone() }];
        let line = crate::util::ansi::sanitize_inline(line);
        if !line.is_empty() {
            spans.push(Span::new(line, style));
        }
        if index > 0 && spans.len() == 1 {
            out.push(Line::empty());
        } else {
            out.extend(wrap_line(&Line::new(spans), width, &rest));
        }
    }
    // The tail (an answer behind its arrow, or "(unanswered)") is never split
    // from its arrow: it ends the last row when it fits there, or else opens
    // a row of its own at the same indent.
    let tail_width: usize = tail.iter().map(Span::width).sum();
    if out.last().is_some_and(|row| row.width() + tail_width <= width) {
        if let Some(row) = out.last_mut() {
            row.spans.extend(tail);
        }
    } else {
        let mut spans = vec![rest.clone()];
        for (index, mut span) in tail.into_iter().enumerate() {
            if index == 0 {
                span.text = span.text.trim_start().to_string();
            }
            spans.push(span);
        }
        out.extend(wrap_line(&Line::new(spans), width, &rest));
    }
    out
}

/// 장식 없는 본문 셀 — 슬래시 카드나 `send_to_user` 메모처럼 codex 에 대응
/// 문법이 없는 것들. 접두어만 주고 원문을 그대로 흘린다.
#[must_use]
pub fn verbatim_cell(text: &str, width: usize) -> Vec<Line> {
    let trimmed = text.trim_end();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let body: Vec<Line> = trimmed.lines().map(Line::from_text).collect();
    let mut out = vec![Line::empty()];
    out.extend(prefixed(&body, width, &Prefix::bullet(), true));
    out
}

/// 장식 없는 셀 — codex `chatwidget::add_plain_history_lines` 가 미는
/// `PlainHistoryCell` 이다. [`verbatim_cell`] 과 달리 **접두어가 없어** 줄이
/// 0열에서 시작한다. 앞 빈 줄 하나는 다른 셀과 같다.
///
/// 실측(`docs/captures/codex-tui-v0.149.1-resume-summary.bin`, 84~86행):
///
/// ```text
/// ESC[39;49m ESC[K                                         ← 앞 빈 줄
/// ESC[39;49m ESC[K Token usage: total=7,627 …
/// ESC[39;49m ESC[K To continue this session, run ESC[38;5;6;49m…
/// ```
#[must_use]
pub fn plain_cell(body: &[Line], width: usize) -> Vec<Line> {
    if body.is_empty() {
        return Vec::new();
    }
    let mut out = vec![Line::empty()];
    for line in body {
        out.extend(wrap_line(line, width.max(1), &Span::raw("")));
    }
    out
}

/// One live-slot row for a streak of loop iterations that reported no work.
/// The caller keeps it out of scrollback while the streak remains current and
/// replaces this row in place as the count changes.
#[must_use]
pub fn quiet_loop_cell(loop_id: &str, count: u32, last: &str, width: usize) -> Vec<Line> {
    vec![Line::new(vec![
        Span::dim("• "),
        Span::new(loop_id.to_string(), Style::new().bold()),
        Span::dim(format!(" · quiet ×{count} (last {last})")),
    ])
    .truncated(width)]
}

/// The session's head, one row (`boot_line`).
#[must_use]
pub fn boot_card(product: &str, version: &str, model: &str, effort: &str, cwd: &str, width: usize) -> Vec<Line> {
    vec![boot_line(product, version, model, effort, cwd, width)]
}

/// The head: `✻ zo 1.1.133 · <model> <effort> · ~/<folder>` — the session's
/// three facts on one row, the folder cut in the middle when the row is
/// short.
fn boot_line(product: &str, version: &str, model: &str, effort: &str, cwd: &str, width: usize) -> Line {
    let separator = "  ·  ";
    let mut spans = vec![
        Span::new("✻ ", Style::new().fg(palette::COMPOSER_CARET).bold()),
        Span::new(product.to_string(), Style::new().bold()),
        Span::dim(format!(" {version}")),
        Span::dim(separator),
        Span::raw(model.to_string()),
    ];
    if !effort.is_empty() {
        spans.push(Span::raw(format!(" {effort}")));
    }
    spans.push(Span::dim(separator));
    let used: usize = spans.iter().map(Span::width).sum();
    let folder = home_relative(cwd);
    spans.push(Span::raw(center_truncate_path(&folder, width.saturating_sub(used))));
    Line::new(spans).truncated(width)
}

/// `cwd` from the person's home as `~/…`; any other path as it is.
fn home_relative(cwd: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    match cwd.strip_prefix(home.as_str()) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => format!("~{rest}"),
        _ => cwd.to_string(),
    }
}

/// 카드 상자 한 벌 — codex `with_border` 그대로다. 부팅 카드와 `/status`
/// 카드가 같은 상자를 쓴다 — 캡처의 둘도 같은 문법이다.
///
/// `ceiling` 은 **천장일 뿐 하한이 아니다**: 줄은 먼저 `ceiling` 으로 잘리고,
/// 상자는 그 뒤 **가장 긴 줄**에 맞춰 줄어든다. 바깥변은 안쪽 폭 + 2 칸이고
/// (양쪽 패딩 한 칸씩), 여백까지 dim 이다.
#[must_use]
pub fn card(rows: Vec<Line>, ceiling: usize) -> Vec<Line> {
    let rows: Vec<Line> = rows.into_iter().map(|row| row.truncated(ceiling)).collect();
    let inner = rows.iter().map(Line::width).max().unwrap_or(0);

    let border = |left: &str, right: &str| {
        Line::new(vec![Span::dim(format!(
            "{left}{}{right}",
            "─".repeat(inner + 2)
        ))])
    };
    let mut out = vec![border("╭", "╮")];
    for row in rows {
        let pad = inner.saturating_sub(row.width());
        let mut spans = vec![Span::dim("│ ")];
        spans.extend(row.spans);
        // 여백도 dim 이고, 폭이 0이면 스팬을 만들지 않는다 — codex
        // `with_border_internal` 의 `if used_width < content_width` 그대로다.
        // 빈 스팬을 밀면 `write_spans` 가 쓸데없는 SGR 을 흘린다.
        if pad > 0 {
            spans.push(Span::dim(" ".repeat(pad)));
        }
        spans.push(Span::dim(" │"));
        out.push(Line::new(spans));
    }
    out.push(border("╰", "╯"));
    out
}

/// 스트리밍 마크다운 셀 — codex 의 **두 영역 모델**을 그대로 돌린다.
///
/// codex `tui/src/streaming/controller.rs` 머리말: 스트림을 "a *stable region*
/// (committed to scrollback via the animation queue in `StreamState`)" 과
/// "a *tail region* (mutable, displayed in the active-cell slot as a transient
/// stream-tail cell)" 으로 나눈다. 우리도 그 둘을 갖는다 —
/// [`Self::tick`] 이 확정 영역을 히스토리로 흘려보내고, [`Self::tail`] 이
/// 미확정 영역을 뷰포트의 활성 셀 칸에 그린다. 히스토리는 여전히 append-only 다
/// (뷰포트는 매 프레임 다시 그리는 자리이므로 꼬리를 고쳐도 계약을 깨지 않는다).
///
/// 확정 경계는 **원문 개행**이다 — codex
/// `markdown_stream.rs::commit_complete_source`: "Calling it after a delta
/// without a newline returns `None`, which prevents the live stream from
/// rendering incomplete markdown blocks that may change meaning when the rest
/// of the line arrives."
///
/// 개행이 오면 확정 원문을 증분 렌더하고, 새로 안정된 **표시 행**을
/// 큐에 넣어 다음 프레임의 [`Self::tick`] 에서 스크롤백으로 비운다.
///
/// # 꼬리에는 확정된 것만 들어간다
///
/// codex 의 꼬리 셀에는 **개행 안 온 원문이 들어가지 않는다**. 두 군데가 그
/// 말을 한다:
///
/// - `chatwidget/streaming.rs:485` — "Unterminated source is buffered by the
///   controller and cannot change the visible tail."
/// - `streaming/controller.rs::has_tail` 은 `enqueued_stable_len <
///   render.lines.len()` 이고, 그 `render` 는 `push_delta` 가 **개행이 온
///   델타에서만** `committed_source` 로 키운다. 미확정 원문은 어느 렌더에도
///   들어가지 않는다.
///
/// 그러니 개행 없는 긴 문단은 codex 에서 침묵한다 — 그 침묵이 원본의 모양이다.
/// 4라운드는 그 자리를 갈라 미확정 줄까지 꼬리에 그렸는데, 5라운드의 기준은
/// 바이트라 되돌렸다. 꼬리가 담는 것은 codex 와 같이 **확정됐지만 아직 큐에서
/// 안 빠진 행**뿐이다.
///
/// # 표 홀드백
///
/// 꼬리가 실제로 사는 자리는 **표**다. codex `streaming/controller.rs` 머리말:
/// "Table rendering is inherently non-incremental: adding a new row can change
/// every column's width and reshape all prior rows. The holdback mechanism
/// (`table_holdback_state`) detects pipe-table patterns (header + delimiter
/// pair) in the accumulated source and keeps content from the table header
/// onward as mutable tail until the stream finalizes."
///
/// [`super::holdback::Scanner`] 가 확정 원문을 훑어 `Confirmed`/`PendingHeader`
/// 를 내고, `Self::active_tail_budget_lines` 가 그 바이트 오프셋을 렌더 행 수로
/// 옮긴다(codex `tail_budget_from_source_start` — "the only place where those
/// coordinate systems are bridged"). 표가 없으면 예산은 0 이고 지난 라운드와
/// 같이 꼬리는 늘 빈다.
///
/// # 렌더는 증분이다
///
/// 개행이 올 때마다 **누적 원문 전체**를 다시 파싱하면 n 줄짜리 답변이 누적분을
/// n 번 훑어 일감이 n² 로 자란다. 그래서 렌더는 두 조각으로 나눠 산다:
///
/// - `rendered[..stable_lines]` — 원문 `committed[..stable_cut]` 의 표시 행.
///   한 번 만든 뒤로는 **손대지 않는다**. 폭이 바뀔 때만 다시 만든다.
/// - 그 뒤 — 가변 꼬리. 개행마다 이 조각만 다시 렌더한다.
///
/// 경계 `stable_cut` 을 고르는 것은 [`markdown::Restarts`] 다(왜 그 자리만
/// 안전한지는 그 문서에 있다). 표는 행이 늘 때마다 **지난 행까지 다시 잡히므로**
/// 홀드백이 잡은 시작 오프셋이 경계의 천장이다 — 표 구역은 늘 통째로 다시
/// 렌더된다. 그래서 지금 바이트가 그대로 지켜진다.
#[derive(Debug)]
pub struct MarkdownStream {
    /// 개행까지 확정된 원문 — codex `MarkdownStreamCollector::committed_source`.
    committed: String,
    /// 마지막 개행 뒤의 원문. 아직 확정되지 않았다.
    pending: String,
    /// Only a line too long for a single preview needs a rolling window.
    overflow: Option<Box<ProsePreview>>,
    /// 확정 원문을 지금 폭으로 렌더한 표시 행 — codex `StreamingRender::lines`.
    rendered: Vec<Line>,
    /// Rows already in the scrollback, let go from the front of `rendered`:
    /// `emitted`, `enqueued` and `stable_lines` count from the answer's first
    /// row, `rendered` holds what has not gone out (t-48216).
    dropped: usize,
    /// How many source lines those rows drew, for a resize to find its place.
    dropped_logical: usize,
    /// 큐에 넣은 행 수 — codex `enqueued_stable_len`.
    enqueued: usize,
    /// 스크롤백으로 나간 행 수 — codex `emitted_stable_len`.
    emitted: usize,
    /// 확정됐지만 아직 스크롤백으로 나가지 않은 행들.
    queue: VecDeque<Line>,
    width: usize,
    style: Option<Style>,
    started: bool,
    /// 표 홀드백 스캐너 — codex `StreamCore::holdback_scanner`.
    holdback: holdback::Scanner,
    /// 표 앞 확정 구간의 행 수 캐시 — codex `StablePrefixLenCache`. 표가
    /// 한 행씩 들어오는 동안 같은 앞부분을 되풀이해 렌더하지 않기 위한 것이다.
    stable_prefix: Option<(usize, usize, usize)>,
    /// 다시 시작해도 되는 원문 경계를 찾는 스캐너.
    restarts: markdown::Restarts,
    /// 가변 꼬리가 시작하는 원문 오프셋. 그 앞은 `rendered` 에 그대로 산다.
    stable_cut: usize,
    /// `rendered` 앞쪽에서 확정 접두어가 차지한 행 수 — 정의상
    /// `render(&committed[..stable_cut]).len()` 과 같은 값이다. 접두어와 꼬리
    /// 사이의 이음매 빈 줄은 여기 안 든다(꼬리를 그릴 때마다 새로 밀린다).
    stable_lines: usize,
    /// 확정 접두어에서 **다듬겨 나간 꼬리 빈 줄**. `rendered` 밖에 둔다
    /// ([`Self::render_mutable_tail`] 이 왜인지 적는다).
    stable_pad: Vec<Line>,
    /// 확정 접두어가 이미 `• ` 마커를 가져갔는지.
    stable_marker: bool,
    /// Retained Syntect state for an append-only top-level code fence.
    open_code_fence: Option<markdown::OpenCodeFence>,
    /// Blank lines at the open fence's mutable tail. Canonical rendering
    /// withholds them until later non-blank content proves they are internal.
    open_fence_pad: Vec<Line>,
    kind: MarkdownStreamKind,
    reasoning_transcript: Option<String>,
    /// [`Self::finish`] rendered a reasoning body that opened with no
    /// heading — Anthropic thinking — so the caller commits it as a thinking
    /// cell ([`super::thinking::cell`]) rather than codex's summary cell.
    headerless_thinking: bool,
    /// The unfinished line's rows as [`Self::refresh_unfinished`] last
    /// rendered them, and what they were rendered from: a frame that brings
    /// no new text draws them again unread.
    unfinished: Option<UnfinishedRows>,
}

/// A newline or width change discards this preview. Between the two,
/// only the length of the growing line can change.
#[derive(Debug)]
struct UnfinishedRows {
    pending: usize,
    rows: Vec<Line>,
}

/// The most source — the block being written and its unfinished line — that
/// is rendered again as the line grows (matching Codex's 8 KiB `ProsePreview`
/// bound). Beyond it, preview only the newest prose, never a partial URL.
const UNFINISHED_MAX_SOURCE: usize = 8 * 1024;
const PENDING_SHRINK_THRESHOLD: usize = 4096;

impl MarkdownStream {
    /// 답변 셀.
    #[must_use]
    pub fn answer(width: usize) -> Self {
        Self {
            committed: String::new(),
            pending: String::new(),
            overflow: None,
            rendered: Vec::new(),
            dropped: 0,
            dropped_logical: 0,
            enqueued: 0,
            emitted: 0,
            queue: VecDeque::new(),
            width: width.max(1),
            style: None,
            started: false,
            holdback: holdback::Scanner::new(),
            stable_prefix: None,
            restarts: markdown::Restarts::new(),
            stable_cut: 0,
            stable_lines: 0,
            stable_pad: Vec::new(),
            stable_marker: false,
            open_code_fence: None,
            open_fence_pad: Vec::new(),
            kind: MarkdownStreamKind::Answer,
            reasoning_transcript: None,
            headerless_thinking: false,
            unfinished: None,
        }
    }

    /// Compact summaries spend the remaining rows on words, not Markdown
    /// block padding. The source, code lines and full view are unchanged.
    pub(super) fn tool_summary(width: usize) -> Self {
        Self { kind: MarkdownStreamKind::ToolSummary, ..Self::answer(width) }
    }

    fn block_gap(&self) -> Option<Line> {
        (self.kind != MarkdownStreamKind::ToolSummary).then(Line::empty)
    }

    /// reasoning 셀 — 본문 전체에 dim+italic 을 덧입힌다.
    #[must_use]
    pub fn reasoning(width: usize) -> Self {
        Self {
            style: Some(Style::new().dim().italic()),
            kind: MarkdownStreamKind::Reasoning,
            ..Self::answer(width)
        }
    }

    /// 아직 아무것도 스크롤백으로 내보내지 않았는지.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        !self.started
    }

    /// Pending rendered lines, read only by the opt-in frame probe.
    pub(super) fn queued_lines(&self) -> usize {
        self.queue.len()
    }

    /// 큐에 대기 중인 행이 있는지 — 커밋 틱을 돌릴 이유가 있는지의 판단.
    #[must_use]
    pub fn is_draining(&self) -> bool {
        !self.queue.is_empty()
    }

    /// 델타를 먹인다. 개행이 왔으면 확정 원문을 다시 렌더하고 큐를 채운다.
    pub fn push(&mut self, text: &str) {
        if self.kind == MarkdownStreamKind::Reasoning {
            self.pending.push_str(text);
            return;
        }
        self.pending.push_str(text);
        if !text.contains('\n') {
            return;
        }
        let Some(cut) = self.pending.rfind('\n') else {
            return;
        };
        let cut_end = cut + 1;
        let start = self.committed.len();
        self.committed.push_str(&self.pending[..cut_end]);
        self.pending.drain(..cut_end);
        self.unfinished = None;
        self.overflow = None;
        if self.pending.is_empty() && self.pending.capacity() > PENDING_SHRINK_THRESHOLD {
            self.pending.shrink_to(0);
        }
        // 스캐너는 **커밋되는 그 조각**만 순서대로 받는다 — codex
        // `push_delta` 가 `commit_complete_source()` 의 범위를 그대로 넘기는
        // 자리다. 끝나지 않은 행은 여기 오지 않는다.
        self.holdback.push_source_chunk(&self.committed[start..]);
        self.restarts.push_source_chunk(&self.committed[start..]);
        self.sync_render(Some(start));
        self.sync_stable_queue();
    }

    /// 폭이 바뀌었다 — codex `streaming/controller.rs::set_width` 의 자리.
    /// 새 폭으로 한 번 다시 렌더하고 큐를 `emitted` 에서 재구성한다.
    ///
    /// 이미 스크롤백으로 나간 행은 그대로다. 그 행들이 **무엇을 말했는가**가
    /// 기준이고, 그것은 행이 아니라 **줄**로 센다: 어느 한 행이라도 나간 줄은
    /// 통째로 나간 것이다 — painter 의 링이 그 줄을 들고 있어 새 폭으로 화면
    /// 위에 다시 세운다([`Line::origin`]). 그래서 새 폭에서 아직 남은 것은
    /// 정확히 **안 나간 줄들의 행**이다. codex 는 행 수를 그대로 옮기고 "keep
    /// at least one line un-emitted" 로 한 행을 강제로 되돌렸는데, 그 한 행이
    /// 링의 재구성과 겹쳐 문단이 화면에 두 번 섰다(2026-09-03, 리사이즈 e2e).
    pub fn set_width(&mut self, width: usize) {
        let width = width.max(1);
        if width == self.width {
            return;
        }
        self.width = width;
        self.overflow = None;
        self.unfinished = None;
        if self.committed.is_empty() {
            return;
        }
        let lines_out = self.dropped_logical + logical_lines(&self.rendered[..self.at(self.emitted)]);
        self.stable_prefix = None;
        self.open_code_fence = None;
        self.open_fence_pad.clear();
        // 경계는 폭과 무관한 **원문 좌표**라 그대로 쓴다 — 새 폭으로 확정
        // 접두어를 한 번, 꼬리를 한 번 세우면 끝이다.
        self.rebuild_render();
        self.emitted = rows_of_first_lines(&self.rendered, lines_out);
        self.queue.clear();
        self.enqueued = self.emitted;
        self.sync_stable_queue();
    }

    /// 미확정 꼬리로 붙잡아 둘 행 수 — codex `active_tail_budget_lines`.
    ///
    /// 표가 잡히면(`Confirmed` 나 `PendingHeader`) 그 시작 오프셋부터 전부
    /// 꼬리다: 행이 늘면 열 폭이 다시 잡히기 때문이다. `PendingHeader` 는
    /// 헤더 후보 줄부터만 붙잡아 그 앞 산문은 계속 흐르게 한다. 표가 없으면
    /// 0 이고 모든 것이 곧바로 확정된다.
    fn active_tail_budget_lines(&mut self) -> usize {
        match self.holdback.state() {
            holdback::State::Confirmed { table_start: start }
            | holdback::State::PendingHeader {
                header_start: start,
            } => self.tail_budget_from_source_start(start),
            holdback::State::None => 0,
        }
    }

    /// 원문 오프셋을 꼬리 행 수로 옮긴다 — 스캐너는 바이트로, 큐는 렌더 행으로
    /// 셈하므로 codex 는 이 함수를 "the only place where those coordinate
    /// systems are bridged" 라고 적는다.
    fn tail_budget_from_source_start(&mut self, source_start: usize) -> usize {
        if source_start == 0 {
            return self.total_rows();
        }
        let source_start = source_start.min(self.committed.len());
        let prefix_len = self.stable_prefix_len(source_start);
        self.total_rows().saturating_sub(prefix_len)
    }

    /// 표 앞 구간을 지금 폭으로 렌더한 행 수. 캐시가 있는 이유는 원본과 같다 —
    /// 표가 빽빽하게 흘러올 때 확정 줄마다 이 경로를 밟는다.
    fn stable_prefix_len(&mut self, source_start: usize) -> usize {
        if let Some((cached_start, cached_width, len)) = self.stable_prefix {
            if cached_start == source_start && cached_width == self.width {
                return len;
            }
        }
        let cut = source_start.min(self.committed.len());
        let len = self.prefix_len(cut);
        self.stable_prefix = Some((source_start, self.width, len));
        len
    }

    /// `committed[..cut]` 을 지금 폭으로 렌더했을 때의 **행 수**.
    ///
    /// 확정 경계가 `cut` 보다 앞이면 그 앞부분의 행 수는 이미 안다
    /// (`stable_lines + stable_pad`) — 경계 뒤만 렌더하고 이음매 빈 줄 하나를
    /// 더하면 된다. 표가 아직 확정 전(`PendingHeader`)이라 이 경로가 줄마다
    /// 도는 원문이 있어서(파이프 하나 낀 산문) 그 자리가 아프다.
    fn prefix_len(&self, cut: usize) -> usize {
        if cut == self.stable_cut && self.stable_cut > 0 {
            // `stable_lines` 는 정의상 `render(&committed[..stable_cut]).len()`
            // 이다 — 다듬긴 빈 줄은 `stable_pad` 로 빠져 있다.
            return self.stable_lines;
        }
        if self.stable_cut == 0 || cut < self.stable_cut {
            return self.render(&self.committed[..cut]).len();
        }
        let middle = self.segment(&self.committed[self.stable_cut..cut], !self.stable_marker);
        if middle.lines.is_empty() {
            // 뒤 조각이 비면 문서 끝의 다듬기가 이음매를 넘어간다 — 그때는 세지
            // 말고 그냥 렌더한다.
            return self.render(&self.committed[..cut]).len();
        }
        self.stable_lines + self.stable_pad.len() + usize::from(self.block_gap().is_some()) + middle.lines.len()
    }

    /// 확정되어 큐에 대기 중인 행을 모두 꺼내 스크롤백으로 넘긴다.
    pub fn tick(&mut self) -> Vec<Line> {
        self.drain(self.queue.len())
    }

    /// 남은 원문까지 확정하고 큐를 비운다 — codex `finalize_remaining` 은
    /// "re-renders from the full raw source" 하고 아직 안 나간 부분을 준다.
    pub fn finish(&mut self) -> Vec<Line> {
        self.unfinished = None;
        self.overflow = None;
        if self.kind == MarkdownStreamKind::Reasoning {
            let mut source = std::mem::take(&mut self.committed);
            source.push_str(&std::mem::take(&mut self.pending));
            let (header, content) = split_reasoning_summary_parts(&[source]);
            let title_only = content
                .strip_prefix("**")
                .and_then(|content| content.strip_suffix("**"))
                .is_some_and(|content| !content.is_empty() && !content.contains("**"));
            // No heading and not a bare title: raw thinking (Anthropic), which
            // used to be transcript-only. It is rendered like any body now and
            // the caller gives it a title and a preview (t-5872).
            self.headerless_thinking = header.is_empty() && !title_only;
            let transcript_content = content.trim().to_string();
            self.reasoning_transcript = (!transcript_content.is_empty()).then_some(transcript_content);
            self.kind = MarkdownStreamKind::Answer;
            self.pending = content;
        }
        let mut source = std::mem::take(&mut self.committed);
        source.push_str(&std::mem::take(&mut self.pending));
        if source.is_empty() {
            return Vec::new();
        }
        if !source.ends_with('\n') {
            source.push('\n');
        }
        self.committed = source;
        // 경계 스캐너에 아직 안 준 꼬리를 마저 준다 — 오프셋이 `committed` 와
        // 어긋나면 다음 경계가 엉뚱한 자리를 가리킨다.
        let seen = self.restarts.offset();
        if seen < self.committed.len() {
            self.restarts.push_source_chunk(&self.committed[seen..]);
        }
        self.sync_render(None);
        self.queue.clear();
        let out = self.rendered[self.at(self.emitted)..].to_vec();
        self.emitted = self.total_rows();
        self.enqueued = self.total_rows();
        self.open_code_fence = None;
        self.open_fence_pad.clear();
        // 표가 열려 있던 채로 끝나도 여기서 전부 커밋된다 — codex
        // `finalize_remaining` 은 "re-renders from the full raw source" 하고
        // 아직 안 나간 부분을 준다. 홀드백 판정은 비우되 스캐너 오프셋은
        // `committed` 끝에 맞춘다 — 같은 스트림에 이어 push 해도 다음 표
        // 경계가 원문 좌표를 그대로 가리킨다.
        self.holdback.settle(self.committed.len());
        self.stable_prefix = None;
        self.opened(out)
    }

    /// All that was pushed, as it came: a thinking block the view turns
    /// under goes on with it where the new view keeps one (t-166830).
    #[must_use]
    pub fn source(&self) -> String {
        format!("{}{}", self.committed, self.pending)
    }

    /// Take the cleaned reasoning body destined for Ctrl+T transcript history.
    pub fn take_reasoning_transcript(&mut self) -> Option<String> {
        self.reasoning_transcript.take()
    }

    /// Whether the last [`Self::finish`] rendered headerless thinking.
    #[must_use]
    pub const fn finished_headerless_thinking(&self) -> bool {
        self.headerless_thinking
    }

    /// 뷰포트의 활성 셀 칸에 그릴 꼬리 — **확정 렌더**에서 큐에 들어간 만큼을
    /// 뺀 나머지다. codex `StreamCore::has_tail` 이 `enqueued_stable_len <
    /// render.lines.len()` 인 것과 같은 경계다(`emitted` 에서 시작하면 큐에
    /// 있는 행이 꼬리에도 나와 두 번 보인다).
    ///
    /// An unfinished line lives only here, never in the scrollback queue.
    #[must_use]
    pub fn tail(&self) -> Vec<Line> {
        self.live_tail().0.into_owned()
    }

    /// Borrow the rows until the view knows how many actually fit. Only
    /// a frame spanning both buffers needs to join them.
    pub(super) fn live_tail(&self) -> (Cow<'_, [Line]>, usize) {
        if self.kind == MarkdownStreamKind::Reasoning {
            return (Cow::Borrowed(&[]), 0);
        }
        let from = self.at(self.emitted);
        let to = if self.is_pending_pipe_header() {
            self.at(self.enqueued).max(from)
        } else {
            self.rendered.len()
        };
        let rows = match (&self.rendered[from..to], self.unfinished_rows()) {
            ([], tail) | (tail, []) => Cow::Borrowed(tail),
            (head, tail) => Cow::Owned([head, tail].concat()),
        };
        (rows, self.overflow.as_ref().map_or(0, |preview| preview.skipped))
    }

    fn is_pending_pipe_header(&self) -> bool {
        let holdback::State::PendingHeader { header_start } = self.holdback.state() else {
            return false;
        };
        self.committed
            .get(header_start..)
            .is_some_and(|rest| rest.trim_start().starts_with('|'))
    }

    /// The rows of the line still being written, as [`Self::refresh_unfinished`]
    /// last rendered them — none once the text they were rendered beside has
    /// been committed, since they stand among the committed rows then.
    fn unfinished_rows(&self) -> &[Line] {
        self.unfinished.as_ref().map_or(&[], |drawn| &drawn.rows)
    }

    /// How far into its source the answer stands on screen, to its last
    /// visible character: said, or drawn in the live rows as
    /// [`Self::refresh_unfinished`] last rendered them. A piece that draws
    /// nothing — an empty one, blank space, a line held until its shape is
    /// known — leaves it where it was.
    #[must_use]
    pub fn drawn(&self) -> usize {
        let unfinished_shows = self.unfinished.as_ref().is_some_and(|drawn| {
            drawn.pending == self.pending.len() && !drawn.rows.is_empty()
        });
        if unfinished_shows {
            self.written()
        } else {
            self.committed.trim_end().len()
        }
    }

    /// [`Self::drawn`] once the block ends: [`Self::finish`] says the line
    /// still being written, held or not.
    #[must_use]
    pub fn written(&self) -> usize {
        if self.pending.trim().is_empty() {
            self.committed.trim_end().len()
        } else {
            self.committed.len() + self.pending.trim_end().len()
        }
    }

    /// Whether the line being written is a number with no words after it yet
    /// — `3`, `34`, `34.` — at most three columns in, right under a list item:
    /// the next item's marker on its way. Drawn as it came it stood as the
    /// item above's lazy continuation, columns in from where the item lands a
    /// frame later (t-135806). Anywhere else — a year, an answer that is a
    /// number, an indented line of code, a quote's line — it is drawn as it
    /// comes.
    fn waits_for_its_marker(&self) -> bool {
        let line = self.pending.trim_end();
        let number = line.trim_start_matches(' ');
        let indent = line.len() - number.len();
        let number = number.strip_suffix(['.', ')']).unwrap_or(number);
        indent <= 3
            && (1..=9).contains(&number.len())
            && number.bytes().all(|byte| byte.is_ascii_digit())
            && self
                .committed
                .strip_suffix('\n')
                .and_then(|committed| committed.rsplit('\n').next())
                .is_some_and(is_list_item)
    }

    /// Render the line still being written as it will stand when its newline
    /// lands: the block it belongs to rendered with it, less the rows that
    /// stand already. So a list item, a heading or a quote reads as one from
    /// its first word, and the newline moves nothing. Called once a frame,
    /// before the frame is painted; a frame with no new text renders nothing.
    ///
    /// No rows for a line whose shape is not settled until it ends — a table
    /// row (a row re-lays every row above it), a line that opens a code
    /// fence, a line inside one (its colour is its block's).
    pub fn refresh_unfinished(&mut self) {
        // Without a viewport, allow at most one row per preview byte.
        self.refresh_unfinished_in(UNFINISHED_MAX_SOURCE);
    }

    pub(super) fn refresh_unfinished_in(&mut self, height: usize) {
        if self.kind == MarkdownStreamKind::Reasoning {
            return;
        }
        if self.overflow.as_ref().is_some_and(|preview| preview.skipped > 0) && self.unfinished_rows().len() < height {
            // A taller viewport can show rows the old one let go.
            self.unfinished = None;
            self.overflow = None;
        } else if self.unfinished.as_ref().is_some_and(|drawn| drawn.pending == self.pending.len()) {
            return;
        }
        let rows = self.render_unfinished(height);
        self.unfinished = Some(UnfinishedRows { pending: self.pending.len(), rows });
    }

    fn render_unfinished(&mut self, height: usize) -> Vec<Line> {
        if self.pending.trim().is_empty() {
            return Vec::new();
        }
        let opens = self.pending.trim_start();
        if self.holdback.state() != holdback::State::None
            || self.open_code_fence.is_some()
            || self.holdback.in_fence()
            || opens.starts_with("```")
            || opens.starts_with("~~~")
            || opens.starts_with('|')
            || is_bare_markup(&self.pending)
            || self.waits_for_its_marker()
        {
            return Vec::new();
        }
        if self.pending.len() > UNFINISHED_MAX_SOURCE {
            return self.render_overflow(height);
        }
        let pending = trim_unfinished_markdown_link(&self.pending);
        if pending.trim().is_empty() {
            return Vec::new();
        }
        let pending = close_unfinished_inline_spans(pending);
        let block = &self.committed[self.stable_cut..];
        if block.len() + pending.len() >= UNFINISHED_MAX_SOURCE {
            // The committed rows are already on screen. Replaying them here
            // would spend the preview budget before reaching the new words.
            return self.segment(&pending, self.total_rows() == 0).lines;
        }
        let mut source = String::with_capacity(block.len() + pending.len() + 1);
        source.push_str(block);
        source.push_str(&pending);
        source.push('\n');
        let written = self.segment(&source, !self.stable_marker);
        let mut rows = Vec::new();
        // The rows from the stable prefix on, built as `render_mutable_tail`
        // builds them, so the count that stands lines up with these.
        if !written.lines.is_empty() {
            if self.stable_cut > 0 {
                rows.extend(self.stable_pad.iter().cloned());
                rows.extend(self.block_gap());
            }
            rows.extend(written.lines);
        }
        let standing = self.total_rows().saturating_sub(self.stable_lines);
        if rows.len() > standing {
            rows.split_off(standing)
        } else {
            Vec::new()
        }
    }

    /// A first delta or a resize may cover several windows. Feed those
    /// bytes in bounded pieces, leaving room for the row that crosses a
    /// window. Ordinary frames advance only by the newly arrived bytes.
    fn render_overflow(&mut self, height: usize) -> Vec<Line> {
        let mut preview = self.overflow.take().unwrap_or_default();
        let mut previous = self.unfinished.take();
        let mut end = previous.as_ref().map_or(0, |last| last.pending);
        loop {
            let step = if end == 0 { UNFINISHED_MAX_SOURCE } else { UNFINISHED_MAX_SOURCE / 2 };
            end = self.pending.floor_char_boundary((end + step).min(self.pending.len()));
            let mut rows = preview.advance(&self.pending[..end], previous, height);
            let pending = preview.visible(&preview.text);
            if !pending.trim().is_empty() {
                let first = rows.is_empty() && self.total_rows() == 0;
                let mut prefix = self.prefix();
                if let Some(indent) = rows.last().and_then(continuation) {
                    prefix.subsequent.clone_from(indent);
                }
                let closed = close_unfinished_inline_spans(pending);
                rows.extend(self.segment_with_prefix(&closed, first, &prefix).lines);
            }
            if end == self.pending.len() {
                self.overflow = Some(preview);
                return rows;
            }
            previous = Some(UnfinishedRows { pending: end, rows });
        }
    }

    /// 확정 영역의 경계를 밀고 새 행을 큐에 넣는다 — codex
    /// `sync_stable_queue` + `compute_target_stable_len`. 목표는 렌더 전체에서
    /// **꼬리 예산**을 뺀 것이고, 이미 나간 만큼보다는 내려가지 않는다.
    ///
    /// 구조가 다시 쓰이면(표 하나가 확정되며 경계가 뒤로 밀리면) 목표가
    /// `enqueued` 보다 작아진다 — 그때는 큐를 버리고 지금 스냅숏에서 다시
    /// 세운다. 이미 스크롤백으로 나간 행은 건드릴 수 없으므로 `emitted` 가
    /// 바닥이다.
    fn sync_stable_queue(&mut self) {
        let budget = self.active_tail_budget_lines();
        let target = self.total_rows().saturating_sub(budget).max(self.emitted);
        if target < self.enqueued {
            self.queue.clear();
            if self.emitted < target {
                let (from, to) = (self.at(self.emitted), self.at(target));
                for line in &self.rendered[from..to] {
                    self.queue.push_back(line.clone());
                }
            }
            self.enqueued = target;
            return;
        }
        if target == self.enqueued {
            return;
        }
        let (from, to) = (self.at(self.enqueued), self.at(target));
        for line in &self.rendered[from..to] {
            self.queue.push_back(line.clone());
        }
        self.enqueued = target;
    }

    /// Rows drawn so far, counting those already let go.
    fn total_rows(&self) -> usize {
        self.dropped + self.rendered.len()
    }

    /// Where answer row `row` stands in `rendered`.
    fn at(&self, row: usize) -> usize {
        row.saturating_sub(self.dropped).min(self.rendered.len())
    }

    /// Rows already in the scrollback and settled are never read again — a
    /// resize renders the source anew — so they are let go, at a source
    /// line's edge so a resize can still count the lines that went out.
    fn forget_emitted(&mut self) {
        let mut gone = self.at(self.emitted.min(self.stable_lines));
        let same_line = |above: &Line, below: &Line| match (&above.origin, &below.origin) {
            (Some(above), Some(below)) => std::sync::Arc::ptr_eq(above, below),
            _ => false,
        };
        while gone > 0 && gone < self.rendered.len() && same_line(&self.rendered[gone - 1], &self.rendered[gone]) {
            gone -= 1;
        }
        if gone == 0 {
            return;
        }
        self.dropped_logical += logical_lines(&self.rendered[..gone]);
        self.rendered.drain(..gone);
        self.dropped += gone;
    }

    fn drain(&mut self, rows: usize) -> Vec<Line> {
        let take = rows.min(self.queue.len());
        if take == 0 {
            return Vec::new();
        }
        let out: Vec<Line> = self.queue.drain(..take).collect();
        self.emitted += out.len();
        self.forget_emitted();
        self.opened(out)
    }

    /// 셀의 첫 방출에는 앞 빈 줄을 하나 붙인다 — 캡처의 답변 셀도 그렇다.
    fn opened(&mut self, out: Vec<Line>) -> Vec<Line> {
        if out.is_empty() {
            return out;
        }
        if self.started {
            return out;
        }
        self.started = true;
        let mut with_gap = vec![Line::empty()];
        with_gap.extend(out);
        with_gap
    }

    /// Reasoning keeps its bullet — its dim style marks it even once `finish`
    /// hands its body on as an answer; an answer hangs two columns in without
    /// one.
    fn prefix(&self) -> Prefix {
        if self.style.is_some() { Prefix::bullet() } else { Prefix::hang() }
    }

    /// 원문을 지금 폭의 표시 행으로. 마커(`• `)는 내용이 있는 첫 행이 가져가고
    /// 나머지는 두 칸 들여쓴다 — 원문 전체를 매번 같은 규칙으로 렌더하므로
    /// 행 번호가 곧 안정된 좌표가 된다.
    fn render(&self, source: &str) -> Vec<Line> {
        self.segment(source, true).lines
    }

    /// 원문 **조각** 하나를 표시 행으로. `first` 는 `• ` 마커가 아직 안 나갔다는
    /// 뜻이다.
    fn segment(&self, source: &str, first: bool) -> Segment {
        self.segment_with_prefix(source, first, &self.prefix())
    }

    fn segment_with_prefix(&self, source: &str, first: bool, prefix: &Prefix) -> Segment {
        let measure = super::style::current().prose_width;
        let prose = prose_columns(self.width, measure, prefix);
        let content = self.width.saturating_sub(prefix.width()).max(1);
        let mut md = markdown::render_segment(source, Some(content), Some(prose));
        if self.kind == MarkdownStreamKind::ToolSummary {
            md.retain(|line| line.code || line.wide || !line.spans.is_empty());
        }
        if let Some(style) = self.style {
            md = md.into_iter().map(|line| line.patched(style)).collect();
        }
        // 꼬리 빈 줄 다듬기는 **마크다운 줄** 층에서 자른다 — `render_wrapped`
        // 가 자르는 그 층이다. 접두어를 입히고 접은 뒤에 자르면 긴 줄이 접힌
        // 마지막 조각 하나가 어긋날 수 있다.
        let keep = md
            .iter()
            .rposition(|line| line.spans.iter().any(|span| !span.text.trim().is_empty()))
            .map_or(0, |at| at + 1);
        let trailing = md.split_off(keep);
        let (lines, marker) = prefixed_marking(&md, self.width, measure, prefix, first);
        let (pad, _) = prefixed_marking(&trailing, self.width, measure, prefix, first && !marker);
        Segment { lines, pad, marker }
    }

    /// 확정 접두어는 그대로 두고 **가변 꼬리만** 다시 렌더한다 — 개행이 올
    /// 때마다 여기를 지난다.
    fn sync_render(&mut self, chunk_start: Option<usize>) {
        if let Some(start) = chunk_start {
            if self.append_open_code_fence(start) {
                return;
            }
        }
        if self.restarts.is_poisoned() && self.stable_cut > 0 {
            // 링크 참조 정의가 뒤늦게 왔다 — 그것은 문서 전역이라 이미 그린
            // 앞줄의 뜻까지 바꾼다. 접두어 보존을 버리고 처음부터 다시 세운다.
            self.forget_stable();
        }
        self.advance_stable();
        self.render_mutable_tail();
        self.open_code_fence = markdown::OpenCodeFence::detect_final(
            &self.committed[self.stable_cut..],
            self.committed.len(),
        );
        self.open_fence_pad = self.open_code_fence.as_ref().map_or_else(Vec::new, |fence| {
            // Blank rows of the open block: code rows too, so they stay on
            // its band.
            let mut blank = Line::empty();
            blank.code = true;
            vec![blank; fence.trailing_blank_lines(&self.committed)]
        });
    }

    fn append_open_code_fence(&mut self, start: usize) -> bool {
        let Some(fence) = self.open_code_fence.take() else {
            return false;
        };
        let committed_chunk = &self.committed[start..];
        if fence.starts_after(self.stable_cut)
            && !fence.has_visible_content(&self.committed)
            && committed_chunk
                .lines()
                .any(|line| !line.trim().is_empty())
        {
            self.open_fence_pad.clear();
            return false;
        }
        let Some((fence, mut lines)) = fence.append(&self.committed, committed_chunk) else {
            self.open_fence_pad.clear();
            return false;
        };
        if let Some(style) = self.style {
            lines = lines
                .into_iter()
                .map(|line| line.patched(style))
                .collect();
        }
        let mut visible = std::mem::take(&mut self.open_fence_pad);
        visible.append(&mut lines);
        let keep = visible
            .iter()
            .rposition(|line| line.spans.iter().any(|span| !span.text.trim().is_empty()))
            .map_or(0, |at| at + 1);
        self.open_fence_pad = visible.split_off(keep);
        if !visible.is_empty() {
            if self.total_rows() == self.stable_lines && self.stable_cut > 0 {
                self.rendered.extend(self.stable_pad.iter().cloned());
                self.rendered.extend(self.block_gap());
            }
            let first = !self.stable_marker && self.total_rows() == 0;
            self.rendered
                .extend(prefixed_prose(&visible, self.width, &self.prefix(), first));
        }
        self.open_code_fence = Some(fence);
        true
    }

    fn forget_stable(&mut self) {
        self.open_code_fence = None;
        self.open_fence_pad.clear();
        self.stable_cut = 0;
        self.stable_lines = 0;
        self.stable_pad.clear();
        self.stable_marker = false;
        self.rendered.clear();
        self.dropped = 0;
        self.dropped_logical = 0;
    }

    /// 경계를 지금 놓을 수 있는 데까지 민다. 새로 확정된 구간은 딱 한 번
    /// 렌더돼 `rendered` 앞쪽에 눌러앉는다.
    fn advance_stable(&mut self) {
        // 표가 잡히면 그 시작이 천장이다 — codex 가 표 구역을 통째로 미확정
        // 꼬리로 붙잡는 것과 같은 이유로, 증분도 그 앞에서 멈춰야 한다.
        let ceiling = match self.holdback.state() {
            holdback::State::None => self.committed.len(),
            holdback::State::PendingHeader { header_start: at }
            | holdback::State::Confirmed { table_start: at } => at,
        };
        let Some(cut) = self.restarts.take_upto(ceiling) else {
            return;
        };
        if cut <= self.stable_cut {
            return;
        }
        let mut fresh = self.segment(&self.committed[self.stable_cut..cut], !self.stable_marker);
        if fresh.lines.is_empty() {
            // 새 구간이 한 행도 안 냈다면 이음매 빈 줄이 하나여야 하는지 둘이어야
            // 하는지 알 수 없다. 그런 원문은 증분에서 뺀다(전체 렌더가 정답이다).
            return;
        }
        self.rendered.truncate(self.at(self.stable_lines));
        if self.stable_cut > 0 {
            let mut pad = std::mem::take(&mut self.stable_pad);
            self.rendered.append(&mut pad);
            self.rendered.extend(self.block_gap());
        }
        self.rendered.append(&mut fresh.lines);
        self.stable_lines = self.total_rows();
        self.stable_pad = fresh.pad;
        self.stable_marker |= fresh.marker;
        self.stable_cut = cut;
    }

    /// `rendered` 의 꼬리를 지금 원문으로 다시 그린다.
    ///
    /// 꼬리가 한 행도 안 낼 때가 있다 — 담장이 열린 채로 끝난 자리가 그렇다.
    /// 그때 원본의 꼬리 다듬기는 이음매를 넘어 확정 구간의 꼬리 빈 줄까지
    /// 먹는다. 그래서 그 빈 줄들은 `rendered` 밖([`Self::stable_pad`])에 두고
    /// **꼬리가 살아 있을 때만** 도로 끼운다.
    fn render_mutable_tail(&mut self) {
        let tail = self.segment(&self.committed[self.stable_cut..], !self.stable_marker);
        self.rendered.truncate(self.at(self.stable_lines));
        if tail.lines.is_empty() {
            return;
        }
        if self.stable_cut > 0 {
            self.rendered.extend(self.stable_pad.iter().cloned());
            self.rendered.extend(self.block_gap());
        }
        self.rendered.extend(tail.lines);
    }

    /// 증분 렌더가 전체 렌더와 어긋난 **첫 행**. 같으면 `None`.
    ///
    /// 증분화의 계약은 하나다 — 화면 바이트가 그대로일 것. 그것을 지키는 것은
    /// [`markdown::Restarts`] 가 고르는 경계이고, 이 함수가 그 경계를 매 커밋
    /// 검산한다(테스트 전용).
    #[cfg(test)]
    fn disagreement_with_a_full_render(&self) -> Option<(usize, String, String)> {
        let full = self.render(&self.committed);
        let rows = |lines: &[Line]| -> Vec<String> {
            lines
                .iter()
                .map(|line| {
                    let mut out = String::new();
                    super::ansi::write_spans(line, &mut out);
                    out
                })
                .collect()
        };
        let (want, got) = (rows(&full[self.dropped.min(full.len())..]), rows(&self.rendered));
        (0..want.len().max(got.len())).find_map(|at| {
            let (left, right) = (want.get(at), got.get(at));
            (left != right).then(|| {
                (
                    at,
                    left.cloned().unwrap_or_else(|| "<없음>".to_string()),
                    right.cloned().unwrap_or_else(|| "<없음>".to_string()),
                )
            })
        })
    }

    /// 지금 폭으로 `rendered` 를 처음부터 세운다 — 폭이 바뀔 때만.
    fn rebuild_render(&mut self) {
        self.rendered.clear();
        self.dropped = 0;
        self.dropped_logical = 0;
        self.stable_lines = 0;
        self.stable_pad.clear();
        self.stable_marker = false;
        if self.stable_cut > 0 {
            let stable = self.segment(&self.committed[..self.stable_cut], true);
            if stable.lines.is_empty() {
                self.stable_cut = 0;
            } else {
                self.rendered = stable.lines;
                self.stable_lines = self.rendered.len();
                self.stable_pad = stable.pad;
                self.stable_marker = stable.marker;
            }
        }
        self.render_mutable_tail();
    }
}

fn trim_unfinished_markdown_link(pending: &str) -> &str {
    if !pending.contains("](") {
        return pending;
    }
    let mut preview = ProsePreview::default();
    preview.scan(pending, false);
    preview.visible(pending)
}

fn continuation(row: &Line) -> Option<&Span> {
    row.origin.as_ref()?.continuation.as_ref()
}

/// Scan a growing line once. Only oversized lines need a bounded copy.
/// An open destination stays out of that copy until the closing `)`.
#[derive(Debug, Default)]
struct ProsePreview {
    text: String,
    /// Rows of the previous frame that precede `text` at this width.
    kept: usize,
    /// Already outside the viewport, but still counted in "more lines".
    skipped: usize,
    scanned: usize,
    /// Position of `text` in the preview, not the source: an image inside
    /// a link may have its target shortened to `()` before the outer `]`.
    offset: usize,
    labels: VecDeque<usize>,
    closed_label: Option<usize>,
    destination: Option<LinkDestination>,
    /// Completed links still in the window, in order of closing.
    links: VecDeque<Range<usize>>,
    escaped: bool,
    code_ticks: usize,
    tick_run: usize,
}

#[derive(Debug)]
struct LinkDestination {
    label: usize,
    open: usize,
    depth: usize,
    delimiter: Option<u8>,
}

impl ProsePreview {
    fn visible<'a>(&self, text: &'a str) -> &'a str {
        self.destination.as_ref().map_or(text, |link| {
            text.get(..link.label.saturating_sub(self.offset)).unwrap_or_default()
        })
    }

    /// Only the last row can still grow. Match it from the end: markup
    /// anywhere above it need not look like the source, and a column count
    /// isn't a byte offset.
    fn last_row_start(&self, row: &Line) -> Option<(usize, String)> {
        let plain = row.plain();
        let words = plain.strip_prefix(&continuation(row)?.text)?.trim_end();
        if words.is_empty() {
            return None;
        }
        let source = self.visible(&self.text).trim_end();
        if row.spans.last()?.style == Style::new() {
            if let Some(before) = source.strip_suffix(words) {
                return Some((before.len(), String::new()));
            }
        }
        markdown::prose_restart(&close_unfinished_inline_spans(source), words)
            .filter(|(cut, reopen)| source.is_char_boundary(*cut) && *cut >= reopen.len())
    }

    fn advance(&mut self, line: &str, previous: Option<UnfinishedRows>, height: usize) -> Vec<Line> {
        let mut rows = Vec::new();
        if let Some(last) = previous {
            rows = last.rows;
            if self.scanned == 0 {
                self.scan(&line[..last.pending], true);
            }
            // Closing a link also appends the part of its target that
            // earlier frames scanned but deliberately kept out of `text`.
            let from = self.destination.as_ref().map_or(self.scanned, |link| link.open);
            if self.text.len() + (line.len() - from) > UNFINISHED_MAX_SOURCE {
                if let Some((cut, reopen)) = rows.last().and_then(|row| self.last_row_start(row)) {
                    self.text.replace_range(..cut, &reopen);
                    self.shift(cut - reopen.len());
                    self.kept = rows.len() - 1;
                }
            }
        }
        self.scan(line, true);
        rows.truncate(self.kept);
        let drop = rows.len().saturating_sub(height);
        rows.drain(..drop);
        self.skipped += drop;
        self.kept = rows.len();
        rows
    }

    fn shift(&mut self, removed: usize) {
        self.offset += removed;
        while self.links.front().is_some_and(|link| link.end <= self.offset) {
            self.links.pop_front();
        }
    }

    fn append(&mut self, chunk: &str) {
        let len = self.text.len() + chunk.len();
        if len <= UNFINISHED_MAX_SOURCE {
            self.text.push_str(chunk);
            return;
        }
        // A large first delta or markup with no literal row to match:
        // leave space for the next deltas rather than reflowing every frame.
        // Skip the link the cut would split, not every newer link after it.
        let middle = self.offset + len - UNFINISHED_MAX_SOURCE / 2;
        let split = self.links.iter().rev().find(|link| link.start < middle && middle < link.end);
        let cut = split.map_or(middle, |link| link.end) - self.offset;
        self.skipped += self.kept;
        self.kept = 0;
        if cut < self.text.len() {
            self.text.drain(..self.text.ceil_char_boundary(cut));
            self.text.push_str(chunk);
        } else {
            let start = chunk.ceil_char_boundary(cut - self.text.len());
            self.text.clear();
            self.text.push_str(&chunk[start..]);
        }
        self.shift(len - self.text.len());
    }

    fn append_target(&mut self, label: usize, target: &str) {
        let end = self.offset + self.text.len() + target.len();
        let fits = self.text.len() + target.len() <= UNFINISHED_MAX_SOURCE;
        let has_label = label >= self.offset && self.text.as_bytes().get(label - self.offset) == Some(&b'[');
        // A short completed link can survive a fallback cut. Don't evict
        // an enclosing label for the sake of an image's hidden address.
        let survives_cut = self.labels.is_empty() && end - label <= UNFINISHED_MAX_SOURCE / 2;
        if has_label && (fits || survives_cut) {
            self.append(target);
            self.links.push_back(label..end);
        } else {
            self.append("()");
        }
    }

    fn scan(&mut self, line: &str, rolling: bool) {
        let mut from = self.scanned;
        for (at, byte) in line.bytes().enumerate().skip(self.scanned) {
            let closed = self.closed_label.take();
            if std::mem::take(&mut self.escaped) && byte.is_ascii_punctuation() {
                continue;
            }
            if self.destination.is_none() && byte == b'`' {
                self.tick_run += 1;
                continue;
            }
            let run = std::mem::take(&mut self.tick_run);
            if self.code_ticks == 0 {
                self.code_ticks = run;
            } else if self.code_ticks == run {
                self.code_ticks = 0;
            }
            if self.code_ticks != 0 {
                continue;
            }
            if byte == b'\\' {
                self.escaped = true;
                continue;
            }
            if let Some(link) = &mut self.destination {
                let preceding = line.as_bytes()[at - 1];
                match (link.delimiter, byte) {
                    (Some(end), byte) if end == byte => link.delimiter = None,
                    (None, b'<') if link.depth == 1 && (preceding == b'(' || preceding.is_ascii_whitespace()) => {
                        link.delimiter = Some(b'>');
                    }
                    (None, b'\'' | b'"') if link.depth == 1 && preceding.is_ascii_whitespace() => {
                        link.delimiter = Some(byte);
                    }
                    (None, b'(') => link.depth += 1,
                    (None, b')') => {
                        link.depth -= 1;
                        if link.depth == 0 {
                            let label = link.label;
                            let target = &line[link.open..=at];
                            self.destination = None;
                            if rolling {
                                self.append_target(label, target);
                                from = at + 1;
                            }
                        }
                    }
                    _ => {}
                }
                continue;
            }
            match byte {
                b'[' => {
                    // A stray `[` before a real link must not hide the
                    // matching opener. Bound the stack even on malformed input.
                    if self.labels.len() == UNFINISHED_MAX_SOURCE {
                        self.labels.pop_front();
                    }
                    self.labels.push_back(self.offset + self.text.len() + (at - from));
                }
                b']' => self.closed_label = self.labels.pop_back(),
                b'(' => {
                    if let Some(label) = closed {
                        if rolling {
                            self.append(&line[from..at]);
                        }
                        self.destination = Some(LinkDestination { label, open: at, depth: 1, delimiter: None });
                    }
                }
                _ => {}
            }
        }
        if rolling && self.destination.is_none() {
            self.append(&line[from..]);
        }
        self.scanned = line.len();
    }
}

fn update_inline_delimiter_stack(
    stack: &mut Vec<&'static str>,
    delim: &'static str,
    prev_char: Option<char>,
    next_char: Option<char>,
) {
    let can_close = prev_char.is_some_and(|ch| !ch.is_whitespace());
    if can_close {
        if let Some(pos) = stack.iter().rposition(|&open| open == delim) {
            stack.truncate(pos);
            return;
        }
    }
    let followed_by_non_ws = next_char.is_some_and(|ch| !ch.is_whitespace());
    let valid_single_star = delim != "*" || !prev_char.is_some_and(char::is_alphanumeric);
    if followed_by_non_ws && valid_single_star {
        stack.push(delim);
    }
}

/// Closes unclosed inline code and emphasis/strong/strikethrough spans on the
/// still-unfinished line so `pulldown-cmark` styles streaming spans immediately
/// without raw delimiter flicker.
fn close_unfinished_inline_spans(pending: &str) -> Cow<'_, str> {
    let mut stack: Vec<&'static str> = Vec::new();
    let mut open_code: Option<usize> = None;
    let mut code_has_non_backtick = false;
    let mut prev_char: Option<char> = None;

    let bytes = pending.as_bytes();
    let mut i = 0;
    while i < pending.len() {
        if let Some(open_len) = open_code {
            if bytes[i] == b'`' {
                let run_len = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                if run_len == open_len {
                    open_code = None;
                    code_has_non_backtick = false;
                }
                i += run_len;
                prev_char = Some('`');
            } else {
                code_has_non_backtick = true;
                let ch = pending[i..].chars().next().expect("i < pending.len()");
                i += ch.len_utf8();
                prev_char = Some(ch);
            }
            continue;
        }

        if bytes[i] == b'\\' {
            i += 1;
            prev_char = pending[i..].chars().next().map_or(Some('\\'), |ch| {
                i += ch.len_utf8();
                Some(ch)
            });
            continue;
        }

        if bytes[i] == b'`' {
            let run_len = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            open_code = Some(run_len);
            code_has_non_backtick = false;
            i += run_len;
            prev_char = Some('`');
            continue;
        }

        let delim = if pending[i..].starts_with("**") {
            Some("**")
        } else if pending[i..].starts_with("~~") {
            Some("~~")
        } else if bytes[i] == b'*' {
            Some("*")
        } else {
            None
        };

        if let Some(delim) = delim {
            let next_char = pending[i + delim.len()..].chars().next();
            update_inline_delimiter_stack(&mut stack, delim, prev_char, next_char);
            i += delim.len();
            prev_char = delim.chars().next_back();
            continue;
        }

        let ch = pending[i..].chars().next().expect("i < pending.len()");
        i += ch.len_utf8();
        prev_char = Some(ch);
    }

    let close_code = open_code
        .filter(|&n| (1..=2).contains(&n) && code_has_non_backtick && !pending.ends_with('`'));
    if close_code.is_none() && stack.is_empty() {
        return Cow::Borrowed(pending);
    }

    let mut out = String::with_capacity(pending.len() + close_code.unwrap_or(0) + stack.len() * 2);
    out.push_str(pending);
    if let Some(n) = close_code {
        for _ in 0..n {
            out.push('`');
        }
    }
    if !stack.is_empty() {
        let trimmed_len = out.trim_end_matches([' ', '\t']).len();
        out.truncate(trimmed_len);
        for delim in stack.into_iter().rev() {
            out.push_str(delim);
        }
    }
    // The window bounds source bytes, not these temporary closing marks.
    // Losing them at exactly that boundary changes which words fit a row.
    Cow::Owned(out)
}

/// Whether `text` (after trimming outer whitespace) consists solely of raw
/// markdown opener/rule marks (`` ` ``, `~`, or `-*_=` with whitespace) so an
/// unfinished line should wait for real content before drawing. A quote's
/// `>` marks are no content either: `> ---` waits as `---` does.
fn is_bare_markup(text: &str) -> bool {
    let trimmed = text.trim().trim_start_matches(|ch: char| ch == '>' || ch.is_whitespace());
    if trimmed.is_empty() {
        return false;
    }
    trimmed.chars().all(|ch| ch == '`')
        || trimmed.chars().all(|ch| ch == '~')
        || trimmed
            .chars()
            .all(|ch| matches!(ch, '-' | '*' | '_' | '=') || ch.is_whitespace())
}

/// Whether a source line opens a list item: a bullet (`-`, `*`, `+`) or an
/// ordered number (`1.`, `2)`), then a space.
fn is_list_item(line: &str) -> bool {
    let line = line.trim_start();
    let after = line.strip_prefix(['-', '*', '+']).or_else(|| {
        let digits = line.len() - line.trim_start_matches(|ch: char| ch.is_ascii_digit()).len();
        (1..=9).contains(&digits).then(|| &line[digits..]).and_then(|rest| rest.strip_prefix(['.', ')']))
    });
    after.is_some_and(|rest| rest.starts_with([' ', '\t']))
}

#[cfg(test)]
mod tests {
    use crate::tui::style::glyphs;

    fn first_answer(text: &str) -> String {
        format!("{}{text}", glyphs().answer)
    }

    use super::super::markdown;
    use super::super::wrap::wrap_line;
    use super::prefixed;
    use std::fmt::Write as _;

    use runtime::message_stream::{TodoResultItem, TodoResultStatus};

    use super::{
        boot_card, plan_update_cell, proposed_plan_cell_for_palette,
        split_reasoning_summary_parts, user_cell, user_cell_for_palette,
        MarkdownStream, Prefix,
    };
    use crate::tui::ansi::{Hyperlink, Line};

    /// The 2026-09-03 screenshot, pinned at the stream: a bullet whose inline
    /// code token is wider than a narrow split pane stood as one row, twenty
    /// blank rows, then the token. The bullet's rows must be contiguous.
    /// The marks look: the person's words stand on their band with no
    /// untinted row before it, prose wraps at the reading width set in
    /// `maxProseWidth` and says so to a later rewrap, and a code row keeps the
    /// pane's width on a band of its own.
    #[test]
    fn the_marks_look_bands_the_persons_words_and_measures_prose() {
        use crate::tui::palette::{ColorLevel, TerminalPalette};
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        if !crate::tui::style::in_fresh_run(&format!(
            "{module}::the_marks_look_bands_the_persons_words_and_measures_prose"
        )) {
            return;
        }
        crate::tui::style::init(&crate::preferences::Preferences {
            max_prose_width: Some(100),
            ..crate::preferences::Preferences::default()
        });
        let dark = TerminalPalette::new((255, 255, 255), (10, 10, 10), ColorLevel::TrueColor);

        let cell = super::user_cell_for_palette("fix the parser", 201, Some(dark));
        assert_eq!(cell.len(), 3, "the band's blank rows are the cell's gap: {cell:#?}");
        assert!(cell.iter().all(|row| row.style.bg.is_some()));
        assert_eq!(cell[1].plain(), "> fix the parser");

        let prose = super::Line::from_text("word ".repeat(60).trim_end().to_string());
        let mut code = super::Line::from_text("x".repeat(150));
        code.code = true;
        let rows = super::prefixed_prose(&[prose, code], 201, &super::Prefix::bullet(), true);
        let (code_row, prose_rows) = rows.split_last().expect("rows");
        assert!(prose_rows.len() >= 3 && prose_rows.iter().all(|row| row.width() <= 100), "{prose_rows:#?}");
        assert_eq!(
            prose_rows[0].origin.as_ref().and_then(|origin| origin.measure),
            Some(100),
            "a rebuilt screen wraps the line at the reading width again"
        );
        assert_eq!(code_row.width(), 152, "a code row is not folded at the reading width");
        assert_eq!(code_row.origin.as_ref().and_then(|origin| origin.measure), None);

        assert_eq!(
            crate::tui::palette::code_background(dark),
            super::Color::Rgb(22, 22, 22),
            "a step lighter than the pane, less than the person's band"
        );
    }

    #[test]
    fn a_bullet_with_an_overwide_token_wraps_without_blank_rows() {
        let md = "- 하지만 바로 다음 줄의 `agent_launch_env_with_lock(crates/zerocode-hookd/src/codex_install.rs:1020)`이 ZeroCode 공용 미러 디렉터리(`codex-mirror`)를 `CODEX_HOME`으로 반환하여 앞서 설정한 계정별 경로를 덮어씁니다.\n\n다음 문단.\n";
        let mut stream = MarkdownStream::answer(60);
        stream.push(md);
        let mut rows: Vec<Line> = Vec::new();
        for _ in 0..200 {
            rows.extend(stream.tick());
        }
        rows.extend(stream.finish());
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        let first = plain.iter().position(|row| row.contains("하지만 바로 다음 줄의")).expect("the bullet");
        let last = plain.iter().position(|row| row.contains("덮어씁니다")).expect("its last row");
        assert!(
            plain[first..=last].iter().all(|row| !row.trim().is_empty()),
            "the bullet's rows are contiguous:\n{}",
            plain.join("\n")
        );
        assert!(last - first <= 5, "a few rows, not one per character: {}", plain.join("\n"));
    }

    /// 커밋 큐에 쌓인 행들을 모두 꺼낸다.
    fn drain(stream: &mut MarkdownStream, _ticks: usize) -> Vec<String> {
        stream.tick().iter().map(Line::plain).collect()
    }

    #[test]
    fn the_user_cell_matches_the_captured_shape() {
        // A test runs with no terminal palette: the gap row and the message.
        let lines = user_cell("안녕!", 40);
        let plain: Vec<String> = lines.iter().map(Line::plain).collect();
        assert_eq!(plain, vec![String::new(), format!("{}안녕!", glyphs().user)]);
        let marker = &lines[1].spans[0];
        assert_eq!(marker.text, glyphs().user);
        assert!(marker.style.bold && marker.style.dim);
    }

    /// A terminal that answers no palette query draws no tinted band — the
    /// window's grid answers none (t-51389) — so the band's blank rows were
    /// only more gap: two blank rows over the message and, with the next
    /// cell's, two under it. Without a palette the cell is its one gap row
    /// and the message; with one, the band keeps codex's shape.
    #[test]
    fn a_user_message_without_a_palette_is_its_gap_and_its_words() {
        use crate::tui::palette::{ColorLevel, TerminalPalette};

        let plain = |lines: &[Line]| lines.iter().map(Line::plain).collect::<Vec<_>>();
        assert_eq!(
            plain(&user_cell_for_palette("안녕!", 40, None)),
            vec![String::new(), format!("{}안녕!", glyphs().user)]
        );
        let terminal = TerminalPalette::new((255, 255, 255), (0, 0, 0), ColorLevel::TrueColor);
        assert_eq!(
            plain(&user_cell_for_palette("안녕!", 40, Some(terminal))),
            vec![String::new(), format!("{}안녕!", glyphs().user), String::new()]
        );
    }

    #[test]
    fn a_long_user_line_wraps_under_the_two_space_indent() {
        let lines = user_cell("alpha beta gamma delta", 14);
        let plain: Vec<String> = lines.iter().map(Line::plain).collect();
        assert_eq!(plain[1], format!("{}alpha beta", glyphs().user));
        assert_eq!(plain[2], "  gamma delta");
    }

    /// The band is on the line a row came from, not only on the row. A resize
    /// rebuilds the rows above the head from those lines, and a band the rows
    /// alone wore was lost there: the blank rows kept their tint and the
    /// words stood between them on the pane's own ground.
    #[test]
    fn a_user_rows_line_carries_the_band_so_a_resize_keeps_it() {
        use crate::tui::palette::{ColorLevel, TerminalPalette};

        let terminal = TerminalPalette::new((255, 255, 255), (0, 0, 0), ColorLevel::TrueColor);
        let cell = user_cell_for_palette("alpha beta gamma delta epsilon", 14, Some(terminal));
        let worded: Vec<&Line> = cell.iter().filter(|row| !row.plain().trim().is_empty()).collect();
        assert!(worded.len() > 1, "the message wraps at this width");
        for row in worded {
            let band = row.style.bg;
            assert!(band.is_some(), "the row stands on the band: {:?}", row.plain());
            let origin = row.origin.as_deref().expect("a wrapped row names its line");
            assert_eq!(origin.style.bg, band, "and so does the line it is rebuilt from");
        }
    }

    /// A message handed over with a newline before it and one after — the
    /// window's pointer while a turn works — is its words: its band is the
    /// band of the same words alone, not a row taller for each newline.
    #[test]
    fn blank_lines_around_a_message_are_not_rows_of_its_band() {
        use crate::tui::palette::{ColorLevel, TerminalPalette};

        let terminal = TerminalPalette::new((255, 255, 255), (0, 0, 0), ColorLevel::TrueColor);
        let rows_of = |text: &str| -> Vec<String> {
            user_cell_for_palette(text, 60, Some(terminal)).iter().map(Line::plain).collect()
        };
        assert_eq!(rows_of("\nYou have 1 message.\n"), rows_of("You have 1 message."));
        assert_eq!(rows_of("\r\n \nYou have 1 message.\n\n"), rows_of("You have 1 message."));
        assert_eq!(rows_of("\n \n"), rows_of(""), "nothing said is one empty band");
        // A blank line inside the message is the person's, and stays.
        assert_eq!(rows_of("first\n\nsecond").len(), rows_of("first").len() + 2);
    }

    #[test]
    fn user_and_proposed_plan_cells_use_the_dark_background_tint() {
        use crate::tui::ansi::Color;
        use crate::tui::palette::{ColorLevel, TerminalPalette};

        let terminal = TerminalPalette::new(
            (255, 255, 255),
            (0, 0, 0),
            ColorLevel::TrueColor,
        );
        let expected = Some(Color::Rgb(15, 15, 15));
        let user = user_cell_for_palette("hello", 40, Some(terminal));
        assert_eq!(user.len(), 3, "one blank row on either side of the message");
        assert!(user.iter().all(|line| line.style.bg == expected), "the whole band is tinted");

        let plan = proposed_plan_cell_for_palette("one step", None, 40, Some(terminal));
        assert_eq!(plan[1].style.bg, None, "plan header stays outside the panel");
        assert!(plan[2..plan.len() - 1]
            .iter()
            .all(|line| line.style.bg == expected));
        assert_eq!(plan.last().expect("approval hint").style.bg, None);
    }

    #[test]
    fn an_empty_plan_names_the_missing_steps() {
        let plain: Vec<String> = plan_update_cell(&[], 40).iter().map(Line::plain).collect();

        assert_eq!(
            plain,
            vec![
                "• Updated Plan".to_string(),
                format!("{}(no steps provided)", glyphs().result_first)
            ]
        );
    }

    #[test]
    fn plan_steps_use_the_codex_status_styles() {
        let items = vec![
            TodoResultItem {
                content: "done".to_string(),
                active_form: "doing".to_string(),
                status: TodoResultStatus::Completed,
            },
            TodoResultItem {
                content: "current".to_string(),
                active_form: "doing current".to_string(),
                status: TodoResultStatus::InProgress,
            },
            TodoResultItem {
                content: "later".to_string(),
                active_form: "doing later".to_string(),
                status: TodoResultStatus::Pending,
            },
        ];
        let lines = plan_update_cell(&items, 40);
        let completed = lines[1].spans.last().expect("completed step").style;
        let current = lines[2].spans.last().expect("current step").style;
        let pending = lines[3].spans.last().expect("pending step").style;

        assert!(completed.strike && completed.dim);
        assert!(current.bold && current.fg == Some(crate::tui::ansi::Color::CYAN));
        assert!(pending.dim);
    }

    /// 확정은 개행에서만. 그 전에는 큐도 꼬리도 비어 있다 — codex
    /// `push_delta` 가 개행이 온 델타에서만 렌더를 키우기 때문이다.
    #[test]
    fn markdown_streams_commit_only_at_source_newlines() {
        let mut stream = MarkdownStream::answer(40);
        stream.push("### 자기");
        assert!(drain(&mut stream, 4).is_empty(), "nothing is committed yet");
        assert!(stream.tail().is_empty(), "unterminated source is invisible");

        stream.push("소개\n");
        let rows = drain(&mut stream, 4);
        assert_eq!(rows, vec![String::new(), first_answer("자기소개")]);
        assert!(stream.tail().is_empty());

        stream.push("\n- 저는 개발자입니다\n");
        let rows = drain(&mut stream, 4);
        assert_eq!(rows, vec![String::new(), "  • 저는 개발자입니다".to_string()]);
    }

    /// 개행이 오면 한 번의 tick 이 확정된 모든 행을 즉시 스크롤백으로 넘긴다.
    #[test]
    fn tick_drains_all_committed_rows_at_once() {
        let mut stream = MarkdownStream::answer(12);
        stream.push("alpha beta gamma delta\n");
        let all: Vec<String> = stream.tick().iter().map(Line::plain).collect();
        assert_eq!(
            all,
            vec![
                String::new(),
                first_answer("alpha beta"),
                "  gamma".to_string(),
                "  delta".to_string(),
            ]
        );
        assert!(stream.tick().is_empty());
        assert!(stream.tail().is_empty());
    }

    /// 표가 열리면 꼬리가 산다 — 이 어휘에서 `active_tail_budget_lines` 가
    /// 처음으로 0 이 아닌 값을 낸다. 헤더 + 구분 줄이 짝을 이룬 뒤로는 표
    /// 구역이 통째로 미확정이고, 그 앞 산문은 그대로 확정된다(codex 의
    /// `PendingHeader` → `Confirmed` 경계가 "content from the table header
    /// onward" 만 붙잡기 때문이다).
    #[test]
    fn a_table_holds_its_region_in_the_tail_and_lets_earlier_prose_commit() {
        let mut stream = MarkdownStream::answer(40);
        stream.push("여기 표가 있습니다\n\n");
        let prose = drain(&mut stream, 8);
        assert_eq!(
            prose,
            vec![String::new(), first_answer("여기 표가 있습니다")],
            "prose before the table still commits"
        );

        stream.push("| A | B |\n| --- | --- |\n");
        assert!(
            drain(&mut stream, 8).is_empty(),
            "the confirmed table region is held back"
        );
        let tail: Vec<String> = stream.tail().iter().map(Line::plain).collect();
        assert_eq!(
            tail,
            vec![
                String::new(),
                "   A      B".to_string(),
                "  ━━━━━  ━━━━━".to_string(),
            ]
        );

        // 행이 늘면 앞선 행까지 다시 잡힌다 — 그것이 붙잡아 두는 이유다.
        stream.push("| alpha | beta |\n");
        assert!(drain(&mut stream, 8).is_empty());
        let tail: Vec<String> = stream.tail().iter().map(Line::plain).collect();
        assert_eq!(
            tail,
            vec![
                String::new(),
                "   A        B".to_string(),
                "  ━━━━━━━  ━━━━━━".to_string(),
                "   alpha    beta".to_string(),
            ]
        );

        // 끝나면 붙잡아 둔 것이 한 번에 내려간다.
        let flushed: Vec<String> = stream.finish().iter().map(Line::plain).collect();
        assert_eq!(
            flushed,
            vec![
                String::new(),
                "   A        B".to_string(),
                "  ━━━━━━━  ━━━━━━".to_string(),
                "   alpha    beta".to_string(),
            ]
        );
        assert!(stream.tail().is_empty());
    }

    /// 닫힌 표는 붙잡지 않는다: 빈 줄이 표를 닫으면(GFM) 표와 그 뒤 산문이
    /// 오는 대로 커밋된다. 붙잡힌 채면 표 뒤의 답 전체가 끝까지 꼬리에 쌓여
    /// 「… N more lines」 로 접히고, 줄마다 표부터 끝까지 다시 렌더된다.
    #[test]
    fn a_closed_table_commits_and_the_prose_after_it_flows() {
        let mut stream = MarkdownStream::answer(40);
        stream.push("| A | B |\n| --- | --- |\n| alpha | beta |\n");
        assert!(drain(&mut stream, 8).is_empty(), "an open table is held");
        stream.push("\nafter the table\n");
        let committed = drain(&mut stream, 16);
        assert!(
            committed.iter().any(|row| row.contains("alpha")),
            "the closed table stayed in the tail: {committed:?}"
        );
        assert!(
            committed.iter().any(|row| row.contains("after the table")),
            "the prose after the table stayed in the tail: {committed:?}"
        );
        assert!(stream.tail().is_empty());
    }

    /// `finish` 뒤에 같은 스트림으로 계속 흘려도 경계는 **누적 원문의 절대
    /// 좌표**여야 한다. 스캐너 오프셋을 0 으로 되감던 시절에는 두 번째 표의
    /// `table_start` 가 새 조각 안의 좌표라 누적 원문에서는 첫 셀 한가운데를
    /// 가리켰고, 그 뒤 전부가 홀드백으로 묶여 표 앞 산문이 스크롤백에
    /// 커밋되지 않았다.
    #[test]
    fn a_table_after_finish_keeps_absolute_boundaries() {
        let mut stream = MarkdownStream::answer(40);
        stream.push("첫 셀은 제법 긴 한 문단이다 여기까지가 첫 셀\n");
        let _ = stream.finish();

        stream.push("표 앞 산문 한 줄\n\n");
        stream.push("| a | b |\n");
        stream.push("|---|---|\n");
        let committed: Vec<String> = stream.tick().iter().map(Line::plain).collect();

        assert!(
            committed.iter().any(|row| row.contains("표 앞 산문")),
            "표 앞 산문은 커밋된다: {committed:?}"
        );
        assert!(
            !committed.iter().any(|row| row.contains('│') || row.contains('┌')),
            "끝나지 않은 표는 커밋되지 않는다: {committed:?}"
        );
    }

    #[test]
    fn finishing_flushes_the_unterminated_tail() {
        let mut stream = MarkdownStream::answer(40);
        stream.push("one two three");
        let rows: Vec<String> = stream.finish().iter().map(Line::plain).collect();
        assert_eq!(rows, vec![String::new(), first_answer("one two three")]);
        assert!(stream.finish().is_empty());
    }

    /// One frame of a stream that draws its unfinished line: the line is
    /// rendered, the queue is handed over, and what stands on screen is what
    /// went into the scrollback (`said`) and then the tail.
    fn frame(stream: &mut MarkdownStream, said: &mut Vec<String>) -> Vec<String> {
        stream.refresh_unfinished();
        said.extend(stream.tick().iter().map(Line::plain));
        let mut rows = said.clone();
        rows.extend(stream.tail().iter().map(Line::plain));
        rows
    }

    fn plain_tail(stream: &MarkdownStream) -> Vec<String> {
        stream.tail().iter().map(Line::plain).collect()
    }

    /// An unfinished `> ---` waits for its newline, as a bare `---` does: the
    /// line may yet become words, and as a rule it now runs across the prose
    /// column instead of twelve columns (12-03 review).
    #[test]
    fn an_unfinished_quoted_rule_waits_for_its_newline() {
        for unfinished in ["> ---", "> > ---", ">---"] {
            let mut stream = MarkdownStream::answer(80);
            stream.push("Before the quote.\n\n");
            stream.push(unfinished);
            stream.refresh_unfinished();
            let tail = plain_tail(&stream);
            assert!(tail.iter().all(|row| !row.contains('─')), "{unfinished:?}: {tail:#?}");
        }
    }

    /// A stream asked to shows its line from the first word, wrapped as the
    /// finished line will be. The newline takes nothing off the screen — the
    /// rows stay in the tail until the frame that hands them over — and that
    /// frame hands all of them over at once: rows already read are not typed
    /// out a row a tick.
    #[test]
    fn a_line_still_being_written_shows_as_far_as_it_has_come() {
        let mut stream = MarkdownStream::answer(12);
        let mut said = Vec::new();
        stream.push("alpha beta ");
        assert_eq!(frame(&mut stream, &mut said), [first_answer("alpha beta").as_str()]);
        stream.push("gamma");
        assert_eq!(frame(&mut stream, &mut said), [first_answer("alpha beta").as_str(), "  gamma"]);
        assert!(said.is_empty(), "nothing is in the scrollback before the newline");
        // A frame with nothing new draws the same rows.
        assert_eq!(frame(&mut stream, &mut said), [first_answer("alpha beta").as_str(), "  gamma"]);

        stream.push("\n");
        assert_eq!(plain_tail(&stream), [first_answer("alpha beta").as_str(), "  gamma"], "the newline alone moves nothing");
        assert_eq!(frame(&mut stream, &mut said), ["", first_answer("alpha beta").as_str(), "  gamma"]);
        assert_eq!(said, ["", first_answer("alpha beta").as_str(), "  gamma"], "one frame hands the whole line over");
        assert!(stream.tail().is_empty());

        // The next line stands under it from its first word.
        stream.push("delta");
        assert_eq!(frame(&mut stream, &mut said), ["", first_answer("alpha beta").as_str(), "  gamma", "  delta"]);
    }

    /// An unfinished line stands as it will when its newline lands, whatever
    /// it is: the answer's first line, a paragraph after a blank line, a list
    /// item, a heading, a quote, the next line of a paragraph, a line that
    /// wraps over ten rows. A row that differed would be a jump on screen.
    #[test]
    fn an_unfinished_line_stands_as_it_will_when_its_newline_lands() {
        let long = "word ".repeat(70);
        let cases: [(&str, &str); 9] = [
            ("", "a first line that wraps over the width of the pane"),
            ("first paragraph\n\n", "second paragraph, after a blank line"),
            ("- one item\n", "- a second item that is being written now"),
            ("- one item\n- a second\n\n", "prose after the list is over"),
            ("# Heading\n\n", "## a second heading on its way"),
            ("> quoted\n", "> more of the quote arriving"),
            ("a line\n", "and the line under it in the same paragraph"),
            ("1. first\n", "2. the second step being written"),
            ("intro\n\n", long.trim_end()),
        ];
        for (before, line) in cases {
            let mut stream = MarkdownStream::answer(30);
            if !before.is_empty() {
                stream.push(before);
            }
            let (head, rest) = line.split_at(line.len() / 2);
            stream.push(head);
            stream.refresh_unfinished();
            let half = plain_tail(&stream);
            stream.push(rest);
            stream.refresh_unfinished();
            let standing = plain_tail(&stream);
            assert!(standing.len() >= half.len(), "{before:?} + {line:?}: rows went away as the line grew");
            let last_word = line.split_whitespace().next_back().unwrap_or_default();
            assert!(
                standing.last().is_some_and(|row| row.contains(last_word)),
                "{before:?} + {line:?}: the line's last word is not on its last row: {standing:#?}"
            );
            stream.push("\n");
            assert_eq!(plain_tail(&stream), standing, "{before:?} + {line:?}: the newline moved a row");
        }
        let rows = |line: &str| {
            let mut stream = MarkdownStream::answer(30);
            stream.push("intro\n\n");
            stream.push(line);
            stream.refresh_unfinished();
            stream.tail().len()
        };
        assert!(rows(long.trim_end()) > 10, "the long case wraps over ten rows");
    }

    /// A list item's number can arrive before its marker is whole — `3`,
    /// then `4`, then `.` — and every screen drawn for the line on its way is
    /// the screen its newline leaves, cut short: the rows said above it stand
    /// as they were, where they were; no row stands that does not land; each
    /// row is the row it lands as, its text only growing in place. Drawn as
    /// soon as it came, the bare number stood as the item above's lazy
    /// continuation, columns in, and jumped left a frame later (t-135806: 14
    /// of the 60 items of a streamed list, at 8 characters a piece). Each
    /// frame is held against the rows said, not against the last frame
    /// before them: a row too many in the middle passed that (the second
    /// review).
    #[test]
    fn a_list_items_number_is_drawn_where_the_item_lands() {
        for (before, pieces) in [
            ("33. thirty-three\n", ["3", "4", ".", " thirty-four"]),
            ("1. first\n", ["2", ")", " ", "second"]),
            ("", ["1", "0", ".", " ten"]),
        ] {
            let mut stream = MarkdownStream::answer(40);
            let mut said = Vec::new();
            stream.push(before);
            let above = frame(&mut stream, &mut said);
            let mut screens = Vec::new();
            for piece in pieces {
                stream.push(piece);
                screens.push(frame(&mut stream, &mut said));
            }
            stream.push("\n");
            let mut landed = frame(&mut stream, &mut said);
            // A stream's first rows are said under a gap row of their own,
            // where the viewport's gap stood while they were written.
            if above.is_empty() && landed.first().is_some_and(String::is_empty) {
                landed.remove(0);
            }
            assert!(landed.len() > above.len(), "{before:?} + {pieces:?}: the item is said: {landed:#?}");
            for screen in &screens {
                assert_eq!(
                    screen[..above.len()],
                    above[..],
                    "{before:?} + {pieces:?}: the rows above moved: {screens:#?}"
                );
                assert!(
                    screen.len() <= landed.len(),
                    "{before:?} + {pieces:?}: a row stood that does not land: {screens:#?} → {landed:#?}"
                );
                for (row, lands) in screen.iter().zip(&landed).skip(above.len()) {
                    assert!(
                        lands.starts_with(row.trim_end()) && row.trim().is_empty() == lands.trim().is_empty(),
                        "{before:?} + {pieces:?}: {row:?} stood where {lands:?} lands: {screens:#?}"
                    );
                }
            }
        }
    }

    /// A number is drawn as it comes anywhere but right under a list item.
    /// Held everywhere, a year or an answer that is a number stood blank until
    /// its line ended, or until the turn did (t-135806, the second review): `2`,
    /// `20`, `202`, `2026` each stand as they arrive, after a paragraph, in a
    /// quote, as an indented line of code. A block that ends on a number keeps
    /// it, in a list and out.
    #[test]
    fn a_number_outside_a_list_is_drawn_as_it_comes() {
        let mut stream = MarkdownStream::answer(40);
        let mut said = Vec::new();
        let mut so_far = String::new();
        for piece in ["2", "0", "2", "6"] {
            stream.push(piece);
            so_far.push_str(piece);
            let rows = frame(&mut stream, &mut said);
            assert!(rows.iter().any(|row| row == &first_answer(&so_far)), "{so_far:?} stands as it came: {rows:#?}");
        }
        for (before, line) in [("intro\n\n", "42"), ("> quoted\n", "42"), ("intro\n\n", "    42")] {
            let mut stream = MarkdownStream::answer(40);
            stream.push(before);
            stream.push(line);
            stream.refresh_unfinished();
            let rows = plain_tail(&stream);
            assert!(rows.iter().any(|row| row.contains("42")), "{before:?} + {line:?} stands as it came: {rows:#?}");
        }
        for before in ["", "1. one\n"] {
            let mut stream = MarkdownStream::answer(40);
            stream.push(before);
            stream.push("42");
            let said: Vec<String> = stream.finish().iter().map(Line::plain).collect();
            assert!(said.iter().any(|row| row.contains("42")), "{before:?} + \"42\" ended and left it out: {said:#?}");
        }
    }

    /// A line whose shape is not settled until it ends is not drawn early: a
    /// table's row, a line that opens a code fence, a line inside one. What
    /// stood before it stays.
    #[test]
    fn a_line_whose_shape_waits_for_its_end_is_not_drawn_early() {
        for (before, line) in [
            ("intro\n\n", "| name | value"),
            ("| a | b |\n| --- | --- |\n", "| 1 | 2"),
            ("intro\n\n", "```rust"),
            ("intro\n\n```rust\nlet a = 1;\n", "let b = 2;"),
            ("intro\n\n", "```"),
            ("intro\n\n```\nplain code\n", "more plain code"),
            ("intro\n\n", "~~~"),
            ("intro\n\n~~~\ntilde code\n", "more tilde code"),
        ] {
            let mut stream = MarkdownStream::answer(40);
            stream.push(before);
            stream.refresh_unfinished();
            let standing = plain_tail(&stream);
            stream.push(line);
            stream.refresh_unfinished();
            assert_eq!(plain_tail(&stream), standing, "{before:?} + {line:?}");
        }
    }

    #[test]
    fn an_unfinished_line_styles_open_inline_spans_without_delimiter_flicker() {
        let mut bold_stream = MarkdownStream::answer(60);
        bold_stream.push("Here is **bol");
        bold_stream.refresh_unfinished();
        assert!(
            !plain_tail(&bold_stream).join("\n").contains("**"),
            "open bold should not leak raw **: {:?}",
            plain_tail(&bold_stream)
        );
        assert!(
            bold_stream
                .tail()
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| span.text.contains("bol") && span.style.bold),
            "open bold should style 'bol': {:?}",
            bold_stream.tail()
        );

        bold_stream.push("d ");
        bold_stream.refresh_unfinished();
        assert!(
            !plain_tail(&bold_stream).join("\n").contains("**"),
            "trailing space mid-bold should not leak raw **: {:?}",
            plain_tail(&bold_stream)
        );
        assert!(
            bold_stream
                .tail()
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| span.text.contains("bold") && span.style.bold),
            "trailing space mid-bold should keep 'bold' bold: {:?}",
            bold_stream.tail()
        );

        let mut code_stream = MarkdownStream::answer(60);
        code_stream.push("Here is `cod");
        code_stream.refresh_unfinished();
        assert!(
            !plain_tail(&code_stream).join("\n").contains('`'),
            "open inline code should not leak raw backtick: {:?}",
            plain_tail(&code_stream)
        );
        assert!(
            code_stream
                .tail()
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| {
                    span.text.contains("cod")
                        && span.style.fg == Some(crate::tui::ansi::Color::Role(crate::tui::ansi::Role::Code))
                }),
            "open inline code should style 'cod': {:?}",
            code_stream.tail()
        );

        let mut strike_stream = MarkdownStream::answer(60);
        strike_stream.push("~~old");
        strike_stream.refresh_unfinished();
        assert!(
            !plain_tail(&strike_stream).join("\n").contains("~~"),
            "open strikethrough should not leak raw ~~: {:?}",
            plain_tail(&strike_stream)
        );
        assert!(
            strike_stream
                .tail()
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| span.text.contains("old") && span.style.strike),
            "open strikethrough should style 'old': {:?}",
            strike_stream.tail()
        );

        let mut list_stream = MarkdownStream::answer(60);
        list_stream.push("- item");
        list_stream.refresh_unfinished();
        let list_plain = plain_tail(&list_stream).join("\n");
        assert!(
            list_plain.contains("item") && !list_plain.contains('*'),
            "list marker should not invent *: {list_plain:?}"
        );

        let mut mul_stream = MarkdownStream::answer(60);
        mul_stream.push("a * b");
        mul_stream.refresh_unfinished();
        let mul_plain = plain_tail(&mul_stream).join("\n");
        assert!(
            mul_plain.ends_with("a * b") && mul_plain.matches('*').count() == 1,
            "infix 'a * b' should not invent closing *: {mul_plain:?}"
        );
    }

    #[test]
    fn an_unfinished_link_is_held_until_its_destination_closes() {
        let mut stream = MarkdownStream::answer(60);
        stream.push("See [docs](https://exam");
        stream.refresh_unfinished();
        let preview = plain_tail(&stream).join("\n");
        assert!(preview.trim_end().ends_with(" See"), "{preview:?}");

        stream.push("ple.com)");
        stream.refresh_unfinished();
        let preview = plain_tail(&stream).join("\n");
        assert!(preview.trim_end().ends_with(" See docs"), "{preview:?}");
        assert!(stream.tail().iter().flat_map(|line| &line.spans).any(|span| span.text == "docs" && span.style.underline));
    }

    #[test]
    fn link_holdback_respects_code_spans_and_balanced_parentheses() {
        for intact in [
            "`[a](b`", "``[a](`b``", r"\[label](sample", "[docs](https://example.com/a(b))",
            "[a](<https://example.com/a(b>)", r#"[a](https://example.com/ "title (")"#,
        ] {
            assert_eq!(super::trim_unfinished_markdown_link(intact), intact);
        }
        assert_eq!(super::trim_unfinished_markdown_link("문서 [see `x`](https://example.com/a(b)"), "문서 ");
        assert_eq!(super::trim_unfinished_markdown_link("See [one [two] three](path"), "See ");
        assert_eq!(super::trim_unfinished_markdown_link("[note [guide](path"), "[note ");
        let mut stream = MarkdownStream::answer(60);
        stream.push("`[a](b`");
        stream.refresh_unfinished();
        let preview = plain_tail(&stream).join("\n");
        assert!(preview.trim_end().ends_with(" [a](b"), "{preview:?}");
    }

    #[test]
    fn overlong_prose_keeps_the_latest_words_visible_and_commits_the_original_once() {
        let mut stream = MarkdownStream::answer(80);
        let mut source = "내용을 이어 씁니다. ".repeat(300);
        source.truncate(source.floor_char_boundary(super::UNFINISHED_MAX_SOURCE - 1));
        stream.push(&source);
        stream.refresh_unfinished();
        assert!(!stream.tail().is_empty());
        for (width, chunk) in [(80, " 다음"), (40, " 글입니다."), (120, " 마지막")] {
            stream.set_width(width);
            stream.push(chunk);
            source.push_str(chunk);
            stream.refresh_unfinished();
            assert!(plain_tail(&stream).join("").ends_with(chunk.trim_start()), "lost the new words at {width}");
            assert_eq!(stream.drawn(), source.len());
            assert!(stream.tick().is_empty(), "a preview is not scrollback");
        }
        let mut full = MarkdownStream::answer(120);
        full.push(&source);
        assert_eq!(stream.finish(), full.finish());
    }

    #[test]
    fn crossing_the_preview_limit_keeps_the_rows_being_read_in_place() {
        for opening in ["", "**Summary** ", "A `word` about ", "- First ", "> First "] {
            let mut words = opening.to_string();
            for n in 0..1364 {
                write!(words, "w{n:04} ").expect("write to a string");
            }
            words.truncate(super::UNFINISHED_MAX_SOURCE - 8);
            for (width, height) in [(40, 24), (80, 24), (120, 40), (200, 60)] {
                let mut stream = MarkdownStream::answer(width);
                stream.push(&words);
                stream.refresh_unfinished_in(height);
                let before = plain_tail(&stream);
                crate::tui::markdown::probe::reset();
                stream.push("다음글 ");
                stream.refresh_unfinished_in(height);
                let after = plain_tail(&stream);
                assert!(crate::tui::markdown::probe::read().1 <= super::UNFINISHED_MAX_SOURCE);
                // At 200x60 even the first row is still on screen.
                let reading = &before[before.len().saturating_sub(height)..before.len() - 1];
                assert!(after.windows(reading.len()).any(|rows| rows == reading), "reflow: {opening:?} at {width}");
                assert!(after.last().is_some_and(|line| line.trim_end().ends_with("다음글")));
                stream.push(&"and more words ".repeat(20));
                stream.refresh_unfinished_in(height);
                let preview = plain_tail(&stream);
                let (_, skipped) = stream.live_tail();
                let final_rows: Vec<_> = stream.finish().iter().map(Line::plain).collect();
                assert_eq!(skipped + preview.len(), final_rows.len() - 1, "hidden rows at {width}");
                assert!(final_rows.ends_with(&preview), "changed on commit: {opening:?} at {width}");
            }
        }
    }

    #[test]
    fn a_large_first_delta_and_a_wider_pane_show_the_same_rows_as_commit() {
        let mut words = "- First ".to_string();
        for n in 0..1380 {
            write!(words, "w{n:04} ").expect("write to a string");
        }
        let mut stream = MarkdownStream::answer(80);
        stream.push(&words);
        for (width, height) in [(80, 24), (80, 144), (200, 60), (40, 24)] {
            stream.set_width(width);
            stream.refresh_unfinished_in(height);
            let (rows, skipped) = stream.live_tail();
            let mut full = MarkdownStream::answer(width);
            full.push(&words);
            let expected: Vec<_> = full.finish().into_iter().skip(1).map(|row| row.plain()).collect();
            assert_eq!(rows.len() + skipped, expected.len(), "lost rows at {width}");
            assert!(rows.len() >= height.min(expected.len()), "unused space at {width}x{height}");
            assert_eq!(plain_tail(&stream), expected[skipped..]);
            assert!(stream.tick().is_empty());
        }
    }

    #[test]
    fn a_formatted_last_row_survives_the_preview_limit() {
        for closing in ["**highlight**", "`token`", "다시 **읽는** 글입니다."] {
            let mut words = "words ".repeat(1400);
            words.truncate(super::UNFINISHED_MAX_SOURCE - closing.len() - 8);
            words.push_str(closing);
            let mut stream = MarkdownStream::answer(200);
            stream.push(&words);
            stream.refresh_unfinished_in(60);
            stream.push(" 다음글");
            stream.refresh_unfinished_in(60);
            let preview = plain_tail(&stream);
            let final_rows: Vec<_> = stream.finish().iter().map(Line::plain).collect();
            assert_eq!(preview, final_rows[1..], "{closing}");
        }
    }

    #[test]
    fn a_preview_can_roll_inside_styled_text_without_rewrapping_or_losing_links() {
        for (start, phrase) in [
            ("", "a [link](https://example.com/x \"go\") here "),
            ("", "a `hi there` **em** "),
            ("## ", "words "),
        ] {
            let text = format!("{start}{}", phrase.repeat((super::UNFINISHED_MAX_SOURCE - start.len()) / phrase.len()));
            for width in [80, 120, 200] {
                let mut stream = MarkdownStream::answer(width);
                stream.push(&text);
                stream.refresh_unfinished_in(40);
                stream.push(phrase);
                stream.refresh_unfinished_in(40);
                let (rows, skipped) = stream.live_tail();
                let preview = rows.into_owned();
                let settled = stream.finish();
                assert_eq!(skipped + preview.len(), settled.len() - 1, "{phrase} at {width}");
                for (shown, done) in preview.iter().zip(&settled[1 + skipped..]) {
                    assert_eq!(shown.spans, done.spans, "{start}{phrase} at {width}");
                }
            }
        }
    }

    #[test]
    fn a_full_window_can_still_close_inline_marks_for_display() {
        for mark in ["**", "`", "~~"] {
            let text = format!("{mark}{}next{mark}", "words ".repeat(2800));
            let mut stream = MarkdownStream::answer(80);
            stream.push(&text);
            stream.refresh_unfinished_in(24);
            let (rows, skipped) = stream.live_tail();
            let preview = rows.into_owned();
            let settled = stream.finish();
            assert_eq!(skipped + preview.len(), settled.len() - 1, "{mark}");
            for (shown, done) in preview.iter().zip(&settled[1 + skipped..]) {
                assert_eq!(shown.spans, done.spans, "{mark}");
            }
        }
    }

    #[test]
    fn closing_a_link_counts_the_bytes_held_back_in_the_previous_frame() {
        let mut stream = MarkdownStream::answer(80);
        stream.push(&"words ".repeat(1359));
        stream.push("[guide](https://example.com/");
        stream.refresh_unfinished_in(24);
        stream.push("path(a)) done");
        stream.refresh_unfinished_in(24);
        let (rows, skipped) = stream.live_tail();
        let preview = rows.into_owned();
        let settled = stream.finish();
        assert_eq!(skipped + preview.len(), settled.len() - 1);
        assert_eq!(preview.last().expect("preview").spans, settled.last().expect("answer").spans);
    }

    #[test]
    fn a_link_that_closes_in_the_rolling_preview_keeps_its_target() {
        let mut stream = MarkdownStream::answer(80);
        stream.push(&"words ".repeat(1364));
        stream.push("[note ");
        stream.refresh_unfinished_in(24);
        for chunk in ["[guide](https://example.com/", "path(a)", " \"title )\""] {
            stream.push(chunk);
            stream.refresh_unfinished_in(24);
            let rows = plain_tail(&stream).join("");
            assert!(!rows.contains("guide") && !rows.contains("example.com"));
        }
        stream.push(") done");
        stream.refresh_unfinished_in(24);
        let rows = stream.tail();
        let target = rows.iter().flat_map(|line| &line.spans)
            .find(|span| span.text == "guide")
            .and_then(|span| span.link.as_ref());
        assert_eq!(target.map(Hyperlink::as_str), Some("https://example.com/path(a)"));
    }

    #[test]
    fn shortening_an_image_target_keeps_the_outer_link_at_its_opening_bracket() {
        // A long URL fills the source window without wrapping the displayed row.
        for remaining in [128, 156] {
            let mut stream = MarkdownStream::answer(80);
            let path = "a".repeat(super::UNFINISHED_MAX_SOURCE - remaining);
            stream.push(&format!("[top](https://example.com/{path}){}", "가".repeat(16)));
            stream.refresh_unfinished_in(24);
            let before = plain_tail(&stream);
            stream.push("[![빌드](https://example.com/badge/build-passing.svg)](https://example.com/ci");
            stream.refresh_unfinished_in(24);
            assert_eq!(plain_tail(&stream), before);
            stream.push(") done");
            stream.refresh_unfinished_in(24);
            assert!(plain_tail(&stream).join("").ends_with("빌드 done"));
            assert!(stream.tail().iter().flat_map(|line| &line.spans).any(|span| {
                span.text == "빌드" && span.link.as_ref().map(Hyperlink::as_str) == Some("https://example.com/ci")
            }));
        }
    }

    #[test]
    fn preview_overflow_does_not_expose_a_partial_link_destination() {
        let mut stream = MarkdownStream::answer(80);
        stream.push("Read this [guide](https://example.com/");
        stream.refresh_unfinished();
        stream.push(&"hidden/".repeat(2000));
        stream.refresh_unfinished();
        let preview = plain_tail(&stream).join("");
        assert!(preview.contains("Read this") && !preview.contains("hidden"), "{preview:?}");
        for chunk in ["(section", r")\", ")hidden", " \"title ", ")\""] {
            stream.push(chunk);
            stream.refresh_unfinished();
            assert_eq!(plain_tail(&stream).join(""), preview);
        }
        stream.push(") done");
        stream.refresh_unfinished();
        assert!(plain_tail(&stream).join("").ends_with("guide done"));
    }

    #[test]
    fn a_committed_long_line_releases_the_empty_pending_buffer() {
        let mut stream = MarkdownStream::answer(60);
        stream.push(&"x".repeat(super::PENDING_SHRINK_THRESHOLD + 1));
        assert!(stream.pending.capacity() > super::PENDING_SHRINK_THRESHOLD);
        stream.push("\n");
        assert!(stream.pending.is_empty());
        assert!(stream.pending.capacity() <= super::PENDING_SHRINK_THRESHOLD);
    }

    /// Thinking is never drawn in the live tail: its whole body is pending
    /// until it ends.
    #[test]
    fn reasoning_never_draws_an_unfinished_tail() {
        let mut thinking = MarkdownStream::reasoning(40);
        thinking.push("a thought\nand more of it");
        thinking.refresh_unfinished();
        assert!(thinking.tail().is_empty());
    }

    /// What a growing line costs: each frame renders the block being written
    /// and the line, never the answer before it — and a frame with no new
    /// text renders nothing.
    #[test]
    fn a_growing_line_renders_its_own_block_and_nothing_before_it() {
        let mut stream = MarkdownStream::answer(60);
        let paragraph = "A paragraph of the answer that has already been written out in full.\n\n";
        for _ in 0..200 {
            stream.push(paragraph);
        }
        let _ = stream.tick();
        let answer = paragraph.len() * 200;

        crate::tui::markdown::probe::reset();
        let mut line = 0usize;
        for _ in 0..50 {
            stream.push("six more ");
            line += "six more ".len();
            stream.refresh_unfinished();
            assert!(!stream.tail().is_empty());
        }
        let (calls, bytes, _) = crate::tui::markdown::probe::read();
        assert_eq!(calls, 50, "one render a frame");
        // Each render reads the block being written — the paragraphs since the
        // last boundary, a few at most — and the line: a few hundred bytes a
        // frame where the answer is fourteen thousand.
        assert!(
            bytes <= 50 * (3 * paragraph.len() + line + 1),
            "{bytes} bytes parsed for a {line}-byte line over a {answer}-byte answer"
        );

        crate::tui::markdown::probe::reset();
        for _ in 0..50 {
            stream.refresh_unfinished();
            let _ = stream.tail();
        }
        assert_eq!(crate::tui::markdown::probe::read().0, 0, "a frame with no new text renders nothing");
    }

    #[test]
    fn char_by_char_stream_shows_no_raw_marks_or_unconfirmed_pipe_header() {
        let input = "앞 글입니다.\n\n```rust\nlet x = 1;\n```\n\n| 입력 | 전 | 후 |\n|---|---|---|\n| 빈 줄 | 1개 | 3개 |\n\n---\n\n끝 글입니다.\n";
        let mut stream = MarkdownStream::answer(60);
        let mut said = Vec::new();
        for ch in input.chars() {
            let mut buf = [0u8; 4];
            stream.push(ch.encode_utf8(&mut buf));
            stream.refresh_unfinished();
            said.extend(stream.tick().iter().map(Line::plain));
            for row in stream.tail() {
                let plain = row.plain();
                let trimmed = plain.trim();
                if trimmed.is_empty() {
                    continue;
                }
                assert!(
                    !trimmed.chars().all(|c| c == '`'),
                    "backticks-only row leaked while streaming: {trimmed:?}"
                );
                assert!(
                    !trimmed.chars().all(|c| c == '~'),
                    "tildes-only row leaked while streaming: {trimmed:?}"
                );
                assert!(
                    !trimmed
                        .chars()
                        .all(|c| matches!(c, '-' | '*' | '_' | '=') || c.is_whitespace()),
                    "rule-marks-only row leaked while streaming: {trimmed:?}"
                );
                assert!(
                    !(trimmed.starts_with('|') && trimmed.ends_with('|')),
                    "unconfirmed pipe header row leaked while streaming: {trimmed:?}"
                );
            }
        }
        said.extend(stream.finish().iter().map(Line::plain));

        let mut full = MarkdownStream::answer(60);
        full.push(input);
        let expected: Vec<String> = full.finish().iter().map(Line::plain).collect();
        assert_eq!(said, expected);
    }

    #[test]
    fn a_non_table_pipe_line_appears_once_the_next_line_settles_it() {
        let mut stream = MarkdownStream::answer(60);
        stream.push("| 그냥 글 |\n");
        stream.refresh_unfinished();
        assert!(
            stream.tail().iter().all(|row| !row.plain().contains("그냥 글")),
            "pending pipe header is held back before its next line: {:?}",
            plain_tail(&stream)
        );

        stream.push("다음 줄입니다.\n");
        stream.refresh_unfinished();
        let mut visible: Vec<String> = stream.tick().iter().map(Line::plain).collect();
        visible.extend(plain_tail(&stream));
        assert!(
            visible.iter().any(|row| row.contains("그냥 글")),
            "non-table pipe line should appear once the next line settles it: {visible:?}"
        );
        assert!(
            visible.iter().any(|row| row.contains("다음 줄입니다.")),
            "following line should also be visible: {visible:?}"
        );
    }

    #[test]
    fn prose_with_an_inline_pipe_stays_visible_while_streaming() {
        let mut stream = MarkdownStream::answer(60);
        stream.push("값은 a | b 입니다");
        stream.refresh_unfinished();
        assert!(
            plain_tail(&stream).iter().any(|row| row.contains("값은 a | b 입니다")),
            "inline pipe prose should be visible while writing: {:?}",
            plain_tail(&stream)
        );

        stream.push("\n");
        stream.refresh_unfinished();
        let mut visible: Vec<String> = stream.tick().iter().map(Line::plain).collect();
        visible.extend(plain_tail(&stream));
        assert!(
            visible.iter().any(|row| row.contains("값은 a | b 입니다")),
            "inline pipe prose should remain visible after newline: {visible:?}"
        );
    }

    #[test]
    fn a_reasoning_stream_dims_and_italicises_its_body() {
        let mut stream = MarkdownStream::reasoning(40);
        stream.push("thinking about it\n");
        let lines = stream.finish();
        let body = lines.last().expect("body");
        assert!(body.spans[1].style.dim && body.spans[1].style.italic);
        assert_eq!(stream.take_reasoning_transcript().as_deref(), Some("thinking about it"));
    }

    #[test]
    fn a_reasoning_heading_is_not_repeated_in_main_history() {
        let mut stream = MarkdownStream::reasoning(40);
        stream.push("**Checking the tests**\n\nThey pass.\n");

        let lines: Vec<String> = stream.finish().iter().map(Line::plain).collect();

        assert_eq!(lines, vec![String::new(), first_answer("They pass.")]);
    }

    /// Anthropic thinking has no heading. It renders like a body — the
    /// caller titles and previews it — and says so, while codex's headed
    /// summary and a bare bold title do not (t-5872).
    #[test]
    fn headerless_reasoning_renders_and_announces_itself() {
        let mut stream = MarkdownStream::reasoning(40);
        stream.push("Detailed reasoning goes here.\n");

        let lines: Vec<String> = stream.finish().iter().map(Line::plain).collect();
        assert_eq!(lines, vec![String::new(), first_answer("Detailed reasoning goes here.")]);
        assert!(stream.finished_headerless_thinking());
        assert_eq!(
            stream.take_reasoning_transcript().as_deref(),
            Some("Detailed reasoning goes here.")
        );

        let mut headed = MarkdownStream::reasoning(40);
        headed.push("**Checking the tests**\n\nThey pass.\n");
        headed.finish();
        assert!(!headed.finished_headerless_thinking());

        let mut title = MarkdownStream::reasoning(40);
        title.push("**Confirming backend JSONL source**\n");
        title.finish();
        assert!(!title.finished_headerless_thinking());
    }

    #[test]
    fn a_bold_only_reasoning_title_stays_in_main_history() {
        let mut stream = MarkdownStream::reasoning(40);
        stream.push("**Confirming backend JSONL source**\n");

        let lines: Vec<String> = stream.finish().iter().map(Line::plain).collect();

        assert_eq!(
            lines,
            vec![
                String::new(),
                first_answer("Confirming backend JSONL source")
            ]
        );
    }

    #[test]
    fn reasoning_parts_drop_standalone_empty_html_comments() {
        let parts = vec![
            "**Status**\n\n<!-- -->".to_string(),
            "**Checking tests**\n\nTests passed".to_string(),
            "<!-- -->".to_string(),
        ];

        assert_eq!(
            split_reasoning_summary_parts(&parts),
            ("**Checking tests**".to_string(), "\n\nTests passed".to_string())
        );
    }

    #[test]
    fn reasoning_parts_preserve_literal_html_comment_text() {
        let parts = vec!["**Plan**\n\nUse `<!-- -->` in JSX.".to_string()];

        assert_eq!(
            split_reasoning_summary_parts(&parts),
            ("**Plan**".to_string(), "\n\nUse `<!-- -->` in JSX.".to_string())
        );
    }

    /// 넓어진 폭에서 남은 내용이 이미 나간 행 안으로 접혀 들어가도 잃지
    /// 않는다 — 다만 스트림이 다시 내는 것이 아니라, painter 의 링이 그 줄을
    /// 새 폭으로 다시 세운다([`Line::origin`]): 어느 행이든 나간 줄은 통째로
    /// 나간 줄이다. codex 가 "keep at least one line un-emitted" 로 한 행을
    /// 되돌려 새 폭으로 다시 낸 것은 그 재구성과 겹쳐 문단이 두 번 섰다
    /// (2026-09-03, 리사이즈 e2e). 그 뒤의 줄은 그대로 온다.
    #[test]
    fn a_resize_leaves_a_line_that_had_begun_to_go_out_to_the_ring() {
        let mut stream = MarkdownStream::answer(12);
        stream.push("alpha beta gamma delta\n\n");
        let first: Vec<String> = stream.tick().iter().map(Line::plain).collect();
        assert_eq!(first[0], "");
        assert_eq!(first[1], first_answer("alpha beta"));
        stream.set_width(40);
        stream.push("next one\n");
        let rest = drain(&mut stream, 8);
        assert_eq!(rest, vec![String::new(), "  next one".to_string()]);
    }

    /// 큐도 비었고 꼬리도 없었으면 이미 나간 것을 다시 내지 않는다 — codex
    /// "avoid replaying already-emitted content after resize".
    #[test]
    fn a_resize_after_a_full_drain_replays_nothing() {
        let mut stream = MarkdownStream::answer(40);
        stream.push("alpha beta\n");
        assert_eq!(
            drain(&mut stream, 8),
            vec![String::new(), first_answer("alpha beta")]
        );
        stream.set_width(60);
        assert!(drain(&mut stream, 8).is_empty());
    }

    #[test]
    fn boot_card_effort_is_plain_not_magenta() {
        let lines = boot_card("zo", "0.1.0", "gpt-5", "high", "/tmp", 60);
        let effort = lines
            .iter()
            .flat_map(|line| &line.spans)
            .find(|span| span.text.trim() == "high")
            .expect("effort span");

        assert_eq!(effort.style.fg, None);
    }

    #[test]
    fn error_notice_bolds_only_its_warning_marker() {
        let lines = super::system_cell(runtime::message_stream::SystemLevel::Error, "boom", 40);
        let marker = &lines[1].spans[0];
        let body = &lines[1].spans[1];

        assert!(marker.style.bold);
        assert!(!body.style.bold);
    }

    #[test]
    fn success_notice_uses_a_dim_marker_and_plain_body() {
        let lines = super::system_cell(runtime::message_stream::SystemLevel::Success, "done", 40);
        let marker = &lines[1].spans[0];
        let body = &lines[1].spans[1];

        assert!(marker.style.dim && marker.style.fg.is_none());
        assert_eq!(body.style, crate::tui::ansi::Style::new());
    }

    // ------------------------------------------------------------------
    // 증분 렌더 — 근거와 등가성
    // ------------------------------------------------------------------

    /// 측정용 원문. 흔한 답변의 모양(헤딩·문단·리스트·담장)을 `blocks` 번
    /// 되풀이한다 — 줄 수가 늘 때 일감이 어떻게 자라는지를 재는 자다.
    fn corpus(blocks: usize) -> String {
        let mut out = String::new();
        for index in 0..blocks {
            writeln!(out, "## 구역 {index}\n").expect("문자열 쓰기는 실패하지 않는다");
            out.push_str(
                "바다는 뭍의 무엇도 따라오지 못할 참을성을 가졌고, 같은 물을 같은 \
                 돌 위로 수천 년 동안 서두르지도 불평하지도 않고 접어 넘긴다.\n\n",
            );
            out.push_str("- 첫째 항목입니다\n- 둘째 항목입니다\n- 셋째 항목입니다\n\n");
            out.push_str("```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\n");
        }
        out
    }

    /// 증분 경계가 걸려 넘어질 만한 자리를 모은 것. 마크다운에서 **뒤 줄이 앞
    /// 줄의 뜻을 바꾸는** 문법이 하나씩 들어 있다.
    fn equivalence_corpus() -> Vec<&'static str> {
        vec![
            // 산문·헤딩 — 가장 흔한 모양.
            "### 자기소개\n\n저는 개발자입니다.\n\n둘째 문단입니다.\n",
            // 빈 줄로 갈린 같은 리스트 — 갈라 렌더하면 번호가 1 로 되감긴다.
            "1. 하나\n\n1. 둘\n\n1. 셋\n",
            "1. 하나\n\n2. 둘\n\n3. 셋\n",
            // 촘촘한 리스트와 중첩.
            "- 하나\n- 둘\n  - 안쪽\n- 셋\n\n뒤 문단\n",
            "- 하나\n\n- 둘\n\n뒤 문단\n",
            // 빈 줄 뒤에 들여쓴 이음 — 리스트가 계속된다.
            "- 하나\n\n  같은 항목의 둘째 문단\n\n- 둘\n",
            // 담장 — 빈 줄과 파이프를 삼킨다.
            "앞 문단\n\n```rust\nfn main() {\n\n    let a = 1 | 2;\n}\n```\n\n뒤 문단\n",
            "```\n| A | B |\n| --- | --- |\n```\n\n뒤 문단\n",
            "```md\n| A | B |\n| --- | --- |\n| 1 | 2 |\n```\n\n뒤 문단\n",
            // 들여쓰기 담장은 빈 줄을 건너 이어진다.
            "앞 문단\n\n    코드 한 줄\n\n    이어지는 코드\n\n뒤 문단\n",
            // 표 — 열 폭이 행마다 다시 잡힌다. 앞뒤 산문이 함께 있다.
            "앞 문단\n\n| Name | Count |\n| --- | --- |\n| alpha | 1 |\n| beta | 22 |\n\n뒤 문단\n",
            "| A | B |\n| --- | --- |\n| 1 | 2 |\n",
            // 인용 안의 표.
            "> | A | B |\n> | --- | --- |\n> | 1 | 2 |\n\n뒤 문단\n",
            // 인용과 가로줄.
            "인용 앞\n\n> 인용문\n> 이어지는 줄\n\n---\n\n***\n\n뒤 문단\n",
            // 게으른 이음 — 빈 줄이 없으면 한 문단이다.
            "첫 줄\n| A | B |\n둘째 줄\n\n뒤 문단\n",
            // setext 밑줄.
            "제목\n===\n\n본문\n\n다른 제목\n---\n\n본문\n",
            // 링크 참조 정의는 문서 전역이라 **뒤에 나와도 앞을 바꾼다**.
            "여기 [문서] 를 보라\n\n다른 문단\n\n[문서]: https://example.com\n",
            // 빈 줄을 삼키는 원시 HTML 블록.
            "앞 문단\n\n<pre>\n한 줄\n\n두 줄\n</pre>\n\n뒤 문단\n",
            "앞 문단\n\n<!-- 주석\n\n이어지는 주석 -->\n\n뒤 문단\n",
            // 담장 안의 빈 줄로 끝나는 원문(꼬리 다듬기 자리).
            "앞 문단\n\n```text\n코드\n\n```\n\n뒤 문단\n",
            // 담장 줄 끝의 공백은 살아남는다 — 좁은 폭에서 접히면 마지막 조각이
            // 통째로 공백이 될 수 있는 자리다(다듬기를 어느 층에서 하느냐의 시험).
            "앞 문단\n\n```text\n코드                                        \n```\n\n뒤\n",
            // 파이프 하나가 낀 산문 — 홀드백이 줄마다 `PendingHeader` 를 낸다.
            "여기 a | b 가 있다\n\n또 c | d 가 있다\n\n마지막 문단\n",
            // 빈 줄만 잔뜩.
            "문단\n\n\n\n다른 문단\n\n\n",
            // 체크박스·강조·취소선.
            "- [x] 했음\n- [ ] 아직\n\n**굵게** *기울임* ~~취소~~ `코드`\n",
        ]
    }

    /// 한 줄씩 흘려 넣고 계수기를 읽는다.
    fn stream_and_measure(source: &str, width: usize) -> (usize, usize, usize) {
        crate::tui::markdown::probe::reset();
        let mut stream = MarkdownStream::answer(width);
        for line in source.split_inclusive('\n') {
            stream.push(line);
            stream.tick();
        }
        stream.finish();
        crate::tui::markdown::probe::read()
    }

    /// 증분 렌더의 **근거**. 벤치가 없으므로 파서에 들어간 원문 바이트를 직접
    /// 센다: 누적 원문을 개행마다 통째로 다시 파싱하면 그 합은 원문 길이의
    /// 제곱에 비례해 자라고(줄이 두 배면 일감은 네 배), 꼬리만 다시 파싱하면
    /// **선형**으로 자란다.
    ///
    /// 이 테스트가 재는 것은 비율이다 — 원문을 두 배로 늘렸을 때 일감이 세 배를
    /// 넘지 않는 것. 증분화 전에는 3.7 배였다(보고의 측정표).
    #[test]
    fn the_reparsed_bytes_grow_with_the_source_not_its_square() {
        let small = corpus(6);
        let large = corpus(12);
        let (_, small_bytes, small_wrapped) = stream_and_measure(&small, 80);
        let (_, large_bytes, large_wrapped) = stream_and_measure(&large, 80);
        assert!(
            large_bytes * 10 < small_bytes * 30,
            "원문이 두 배인데 파싱 바이트가 세 배를 넘었다: {small_bytes} → {large_bytes}"
        );
        assert!(
            large_wrapped * 10 < small_wrapped * 30,
            "다시 접은 줄도 함께 선형이어야 한다: {small_wrapped} → {large_wrapped}"
        );
        // 꼬리만 다시 읽으므로 총 파싱량은 원문 길이의 몇 배 안쪽이다.
        assert!(
            large_bytes < large.len() * 6,
            "원문 {} 바이트에 파싱 {large_bytes} 바이트는 꼬리만 읽은 것이 아니다",
            large.len()
        );
    }

    /// An open language-tagged fence retains Syntect's parse state. Appending
    /// one complete line must parse that line, not every line before it again.
    #[test]
    fn an_open_fence_highlights_only_the_appended_lines() {
        let mut stream = MarkdownStream::answer(120);
        stream.push("```rust\n");
        crate::tui::highlight::probe::reset();

        let mut code = String::new();
        for index in 0..64 {
            let line = format!("let value_{index} = {index};\n");
            code.push_str(&line);
            stream.push(&line);
        }

        let (calls, bytes) = crate::tui::highlight::probe::read();
        assert!(
            calls < 64 * 3,
            "64 appended lines caused {calls} Syntect parses"
        );
        assert!(
            bytes < code.len() * 3,
            "{} bytes of code caused {bytes} highlighted bytes",
            code.len()
        );
        assert_eq!(stream.disagreement_with_a_full_render(), None);
    }

    #[test]
    fn a_fence_that_interrupts_a_paragraph_still_highlights_incrementally() {
        let mut stream = MarkdownStream::answer(120);
        stream.push("Before\n```rust\n");
        crate::tui::highlight::probe::reset();

        let mut code = String::new();
        for index in 0..32 {
            let line = format!("let value_{index} = {index};\n");
            code.push_str(&line);
            stream.push(&line);
        }

        let (calls, bytes) = crate::tui::highlight::probe::read();
        assert!(calls < 32 * 3, "32 appended lines caused {calls} Syntect parses");
        assert!(
            bytes < code.len() * 3,
            "{} bytes of code caused {bytes} highlighted bytes",
            code.len()
        );
        assert_eq!(stream.disagreement_with_a_full_render(), None);
    }

    /// 파이프 하나가 낀 산문도 선형이어야 한다.
    ///
    /// `is_table_header_line` 은 바깥 파이프 없는 `a | b` 도 헤더 후보로 받으므로
    /// (codex 그대로) 그런 줄마다 홀드백이 `PendingHeader` 를 낸다. 그러면
    /// `stable_prefix_len` 이 표 앞 구간의 행 수를 다시 세는데, 그 자리가 확정
    /// 경계와 겹치면 셈은 공짜다 — `stable_lines` 가 곧 그 값이다.
    #[test]
    fn prose_with_a_stray_pipe_stays_linear_too() {
        let mut source = String::new();
        for index in 0..40 {
            writeln!(source, "문단 {index} 에는 a | b 처럼 파이프가 하나 있다\n")
                .expect("문자열 쓰기는 실패하지 않는다");
        }
        let (_, bytes, _) = stream_and_measure(&source, 120);
        assert!(
            bytes < source.len() * 6,
            "원문 {} 바이트에 파싱 {bytes} 바이트 — 접두어 셈이 매번 처음부터 돈다",
            source.len()
        );
    }

    /// 증분 렌더의 **계약**: 어느 커밋에서 멈춰 봐도 누적 원문을 통째로 렌더한
    /// 것과 바이트까지 같다. 경계를 잘못 고르면(리스트가 이어지는 자리, 담장
    /// 안, 표 한가운데, 링크 참조 정의 뒤) 여기서 갈린다.
    #[test]
    fn the_incremental_render_matches_a_full_render_at_every_commit() {
        for source in equivalence_corpus() {
            for (width, mut stream) in [16, 40, 120].into_iter().flat_map(|width| [
                (width, MarkdownStream::answer(width)),
                (width, MarkdownStream::tool_summary(width)),
            ]) {
                for line in source.split_inclusive('\n') {
                    stream.push(line);
                    assert_eq!(
                        stream.disagreement_with_a_full_render(),
                        None,
                        "폭 {width}, 원문 {source:?} 의 {line:?} 뒤에서 갈렸다"
                    );
                }
                // 개행 없는 꼬리와 마무리도 같은 계약이다.
                stream.push("끝나지 않은 꼬리");
                stream.finish();
                assert_eq!(
                    stream.disagreement_with_a_full_render(),
                    None,
                    "폭 {width}, 원문 {source:?} 의 마무리에서 갈렸다"
                );
            }
        }
    }

    /// 폭이 바뀌어도 같다 — 경계는 원문 좌표라 살아남고, 확정 접두어만 새 폭으로
    /// 한 번 다시 세운다(codex `set_width` 의 자리).
    #[test]
    fn a_resize_mid_stream_still_matches_a_full_render() {
        for (source, mut stream) in equivalence_corpus().into_iter().flat_map(|source| [
            (source, MarkdownStream::answer(40)), (source, MarkdownStream::tool_summary(40)),
        ]) {
            let lines: Vec<&str> = source.split_inclusive('\n').collect();
            for (index, line) in lines.iter().enumerate() {
                stream.push(line);
                if index == lines.len() / 2 {
                    stream.set_width(72);
                }
                assert_eq!(
                    stream.disagreement_with_a_full_render(),
                    None,
                    "원문 {source:?} 의 {line:?} 뒤에서 갈렸다"
                );
            }
            stream.set_width(28);
            assert_eq!(stream.disagreement_with_a_full_render(), None, "{source:?}");
        }
    }

    /// 델타가 줄 단위로 안 올 때도 같다 — 실제 스트림은 토큰 단위라 한 번의
    /// `push` 에 개행이 여럿 들어오기도 하고 하나도 안 들어오기도 한다.
    #[test]
    fn ragged_deltas_render_the_same_as_line_deltas() {
        for source in equivalence_corpus() {
            for chunk in [1usize, 3, 7, 64] {
                let mut stream = MarkdownStream::answer(40);
                let bytes: Vec<char> = source.chars().collect();
                for piece in bytes.chunks(chunk) {
                    stream.push(&piece.iter().collect::<String>());
                    assert_eq!(
                        stream.disagreement_with_a_full_render(),
                        None,
                        "원문 {source:?} 을 {chunk} 글자씩 흘렸을 때 갈렸다"
                    );
                }
                stream.finish();
                assert_eq!(stream.disagreement_with_a_full_render(), None, "{source:?}");
            }
        }
    }

    /// 접두어 행 수를 세는 지름길도 전체 렌더와 같아야 한다 — 이 값이 곧 표
    /// 홀드백의 꼬리 예산이라, 하나만 어긋나도 큐와 꼬리의 경계가 밀린다
    /// (codex `tail_budget_from_source_start`).
    #[test]
    fn counting_a_prefix_matches_rendering_it() {
        for source in equivalence_corpus() {
            for width in [16, 40, 120] {
                let mut stream = MarkdownStream::answer(width);
                for line in source.split_inclusive('\n') {
                    stream.push(line);
                    for cut in 0..=stream.committed.len() {
                        if !stream.committed.is_char_boundary(cut) {
                            continue;
                        }
                        assert_eq!(
                            stream.prefix_len(cut),
                            stream.render(&stream.committed[..cut]).len(),
                            "폭 {width}, 원문 {source:?} 의 {cut} 바이트 앞에서 갈렸다"
                        );
                    }
                }
            }
        }
    }

    /// 표는 홀드백 시작부터 통째로 다시 렌더된다 — 경계가 그 앞에서 멈추기
    /// 때문이다. 행이 늘 때마다 지난 행의 열 폭이 다시 잡히는 것이 그 증거다.
    #[test]
    fn a_table_keeps_the_boundary_in_front_of_itself() {
        let mut stream = MarkdownStream::answer(40);
        stream.push("앞 문단\n\n");
        stream.push("| A | B |\n| --- | --- |\n");
        let narrow: Vec<String> = stream.tail().iter().map(Line::plain).collect();
        stream.push("| 아주긴셀값 | 2 |\n");
        let wide: Vec<String> = stream.tail().iter().map(Line::plain).collect();
        assert_ne!(narrow[2], wide[2], "행이 늘면 지난 구분선이 다시 잡힌다");
        assert_eq!(stream.disagreement_with_a_full_render(), None);
    }

    #[test]
    fn prefix_widths_reserve_the_marker_column() {
        assert_eq!(Prefix::bullet().width(), 2);
        assert_eq!(Prefix::tool_output().width(), 4);
    }

    /// A long list item wraps under its own text, not under its marker —
    /// the renderer names the indent it sits under and every continuation
    /// row starts with it, as codex wraps with the indent stack as
    /// `subsequent_indent` ("codex cli 스타일로 정갈하게", 2026-09-03).
    #[test]
    fn a_wrapped_list_item_continues_under_its_text() {
        let lines = markdown::render_wrapped("- alpha beta gamma delta epsilon", None);
        assert_eq!(
            lines[0].continuation.as_ref().map(|span| span.text.as_str()),
            Some("  "),
            "the renderer names the item's hanging indent"
        );
        let rows = prefixed(&lines, 14, &Prefix::bullet(), true);
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        assert_eq!(plain, [first_answer("• alpha beta").as_str(), "    gamma", "    delta", "    epsilon"]);
    }

    /// A quote keeps its bar on every row it wraps into.
    #[test]
    fn a_wrapped_quote_keeps_its_bar() {
        let lines = markdown::render_wrapped("> quoted words that wrap", None);
        let rows = prefixed(&lines, 14, &Prefix::bullet(), true);
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        assert_eq!(plain, [first_answer("│ quoted").as_str(), "  │ words that", "  │ wrap"]);
        assert!(
            markdown::render_wrapped("plain words", None)[0].continuation.is_none(),
            "a paragraph has no hanging indent"
        );
    }

    /// The rows of a wrapped line remember the line — with the cell prefix
    /// on it — so a screen rebuilt at another width can wrap it again and
    /// get exactly the rows the cell would print there.
    #[test]
    fn wrapped_rows_remember_the_line_they_came_from() {
        let lines = markdown::render_wrapped("- alpha beta gamma delta epsilon", None);
        let rows = prefixed(&lines, 14, &Prefix::bullet(), true);
        let origin = rows[0].origin.as_deref().expect("a wrapped row names its line");
        assert!(rows.iter().all(|row| row.origin.as_deref() == Some(origin)));
        let hanging = origin.continuation.as_ref().expect("the line carries its hanging indent");
        assert_eq!(hanging.text, "    ", "the cell's indent, then the item's");
        let again: Vec<String> = wrap_line(origin, 14, hanging).iter().map(Line::plain).collect();
        let printed: Vec<String> = rows.iter().map(Line::plain).collect();
        assert_eq!(again, printed, "the same width gives back the same rows");
        assert_eq!(wrap_line(origin, 40, hanging).len(), 1, "a wider screen gives one row");
        assert!(
            prefixed(&[Line::from_text("short")], 40, &Prefix::bullet(), true)[0]
                .origin
                .is_some(),
            "even a line that fits names itself, so a narrower rebuild can wrap it"
        );
    }

    /// A width change carries "how much went out" in LINES: a paragraph any
    /// row of which reached scrollback is out whole — the painter's ring
    /// rebuilds it at the new width — so the stream re-emits nothing of it,
    /// and everything after it still comes.
    #[test]
    fn a_width_change_re_emits_only_the_lines_that_never_went_out() {
        let mut stream = MarkdownStream::answer(20);
        stream.push("alpha beta gamma delta epsilon zeta eta theta\n\n");
        let first: Vec<String> = stream.tick().iter().map(Line::plain).collect();
        assert!(first.concat().contains("alpha"), "{first:?}");
        stream.set_width(80);
        stream.push("second paragraph here\n\n");
        let rest: Vec<String> = drain(&mut stream, 8);
        assert!(
            rest.iter().all(|row| !row.contains("alpha")),
            "the paragraph that had begun to go out is not printed again: {rest:?}"
        );
        assert!(
            rest.iter().any(|row| row.contains("second paragraph here")),
            "the paragraph after it still comes: {rest:?}"
        );
    }
}

/// The answer hangs two columns in without a bullet (t-48216): tool rows open
/// on their status glyph in the first column, and an answer that also opened
/// on `• ` read as one more row of the same list.
#[cfg(test)]
mod answer_cell_tests {
    use super::MarkdownStream;
    use crate::tui::ansi::Line;

    fn drain(stream: &mut MarkdownStream, _ticks: usize) -> Vec<String> {
        stream.tick().iter().map(Line::plain).collect()
    }

    #[test]
    fn only_the_first_answer_row_has_a_mark() {
        let mut stream = MarkdownStream::answer(40);
        stream.push("## 변경 요약\n\n- 하나\n");
        let rows = drain(&mut stream, 8);
        assert_eq!(
            rows,
            vec![
                String::new(),
                format!("{}변경 요약", super::super::style::glyphs().answer),
                String::new(),
                "  • 하나".to_string(),
            ]
        );
    }

    /// A row that went out to the scrollback is the terminal's to keep. The
    /// stream holds only what has not gone out yet, so a long answer costs the
    /// same few rows of memory at its end as at its start.
    #[test]
    fn rows_already_in_the_scrollback_are_not_kept() {
        let mut stream = MarkdownStream::answer(60);
        for paragraph in 0..400 {
            stream.push(&format!("Paragraph {paragraph} of a long answer.\n\n"));
            drain(&mut stream, 4);
        }
        drain(&mut stream, 64);
        assert!(!stream.is_draining(), "everything committed has gone out");
        assert!(
            stream.rendered.len() < 16,
            "{} rendered rows are still held for an answer whose rows all went out",
            stream.rendered.len()
        );
    }

    /// The rows of a finished answer of `source` in a pane `width` wide.
    fn answer_rows(source: &str, width: usize) -> Vec<Line> {
        let mut stream = MarkdownStream::answer(width);
        stream.push(source);
        let mut rows = stream.tick();
        rows.extend(stream.finish());
        rows
    }

    fn rule_row(rows: &[Line]) -> &Line {
        rows.iter().find(|row| row.plain().contains('─')).expect("the rule's row")
    }

    /// A markdown rule (`---`) runs across the column the answer's prose
    /// wraps to — here the pane, with no reading width — on one row (안 2,
    /// 12-03); it was twelve columns wherever the prose ended.
    #[test]
    fn a_rule_runs_across_the_answers_prose_column() {
        let rows = answer_rows("Before.\n\n---\n\nAfter.\n", 120);
        let rule = rule_row(&rows);
        assert_eq!(rule.plain(), format!("  {}", "─".repeat(118)), "{rows:#?}");
        assert_eq!(rows.iter().filter(|row| row.plain().contains('─')).count(), 1, "one row: {rows:#?}");
    }

    /// Under a reading width set in `maxProseWidth` the rule ends where the
    /// prose does, not at the pane's edge.
    #[test]
    fn a_rule_ends_at_the_reading_width_set_in_max_prose_width() {
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        if !crate::tui::style::in_fresh_run(&format!("{module}::a_rule_ends_at_the_reading_width_set_in_max_prose_width")) {
            return;
        }
        crate::tui::style::init(&crate::preferences::Preferences {
            max_prose_width: Some(60),
            ..crate::preferences::Preferences::default()
        });
        let rows = answer_rows("Before.\n\n---\n\nAfter.\n", 200);
        assert_eq!(rule_row(&rows).plain(), format!("  {}", "─".repeat(58)), "{rows:#?}");
    }
}

/// A question with line breaks in it (t-95970 C5): every line is a row of
/// its own, wrapped on its own, and every row after the first stands at the
/// same indent. One span holding the whole text sent its `\n` to the
/// terminal, where raw mode moves down without going back, so each line began
/// in the column the one above ended in — a staircase. The rows are one per
/// question since C6; a long label still splits by its own lines.
#[cfg(test)]
mod question_cell_line_tests {
    use super::{question_cell, Line};

    const QUESTION: &str = "I read the module and found two ways.\nThe first keeps the cache.\n\nWhich one should I take, given that the second one rewrites the reader?";

    fn plain(lines: &[Line]) -> Vec<String> {
        lines.iter().map(Line::plain).collect()
    }

    #[test]
    fn no_row_carries_a_line_break_and_every_later_row_keeps_the_indent() {
        for width in [80, 24] {
            let rows = plain(&question_cell(&[(QUESTION.to_string(), Some(vec!["keep the cache\nand log it".to_string()]))], false, width));
            assert!(rows.iter().all(|row| !row.contains('\n') && !row.contains('\r')), "width {width}: {rows:#?}");
            let asked = rows.iter().position(|row| row.starts_with("  · ")).expect("the question row");
            assert!(rows.len() > asked + 2, "width {width}: the question has more than one row: {rows:#?}");
            for row in &rows[asked + 1..] {
                assert!(row.is_empty() || (row.starts_with("    ") && !row.starts_with("     ")), "width {width}: {row:?} in {rows:#?}");
            }
            if width == 80 {
                assert!(rows.iter().any(|row| row == "    The first keeps the cache."), "a line is a row of its own: {rows:#?}");
                assert!(rows.iter().any(|row| row.ends_with("→ keep the cache and log it")), "{rows:#?}");
            }
        }
    }

    #[test]
    fn rows_are_one_per_question_and_an_interruption_counts_the_rest() {
        let rows = plain(&question_cell(
            &[
                ("Cache".to_string(), Some(vec!["Redis".to_string()])),
                ("Checks".to_string(), None),
                ("Scope".to_string(), None),
            ],
            true,
            80,
        ));
        assert_eq!(
            rows,
            vec![
                String::new(),
                "• Questions 1/3 answered (interrupted)".to_string(),
                "  · Cache → Redis".to_string(),
                "  · Checks (unanswered)".to_string(),
                "  · Scope (unanswered)".to_string(),
                "  ↳ interrupted with 2 unanswered".to_string(),
            ]
        );
    }

    /// Sent with a question passed over: that one is unanswered, and the
    /// call is not interrupted (t-174220 명세 T6).
    #[test]
    fn a_call_sent_with_a_question_passed_over_is_not_interrupted() {
        let rows = plain(&question_cell(
            &[("Cache".to_string(), None), ("Checks".to_string(), Some(vec!["Unit".to_string()]))],
            false,
            80,
        ));
        assert_eq!(
            rows,
            vec![
                String::new(),
                "• Questions 1/2 answered".to_string(),
                "  · Cache (unanswered)".to_string(),
                "  · Checks → Unit".to_string(),
            ]
        );
    }

    /// Every question answered, then `Cancel` or Esc on the `Submit` tab:
    /// declined all the same (명세 H11, K20, K23).
    #[test]
    fn a_call_declined_with_every_answer_given_is_interrupted() {
        let rows = plain(&question_cell(
            &[("Cache".to_string(), Some(vec!["Redis".to_string()])), ("Checks".to_string(), Some(vec!["Unit".to_string()]))],
            true,
            80,
        ));
        assert_eq!(
            rows,
            vec![
                String::new(),
                "• Questions 2/2 answered (interrupted)".to_string(),
                "  · Cache → Redis".to_string(),
                "  · Checks → Unit".to_string(),
            ]
        );
    }
}
