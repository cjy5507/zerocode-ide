//! 도구 턴의 셀 — codex `tui/src/exec_cell/`(model.rs·render.rs) 와
//! `history_cell/{patches,mcp}.rs` 의 문법을 그대로 옮긴 것.
//!
//! # 어휘 (t-48216)
//!
//! 호출마다 같은 한 줄을 입는다: `<상태> <동사> <대상>   <결과>`. 상태는 도는
//! 동안 점자 스피너, 끝나면 `✓`, 실패하면 빨간 `✗`, 거절되면 흐린 `✗` 다.
//! 대상은 동사 뒤 한 칸에서 시작하고(동사를 열로 채우지 않는다, t-51389),
//! 결과는 마지막 열에서 끝난다. 끝난 호출의 대상은 줄에서 잘리지 않는다 — 줄에
//! 못 들어간 나머지는 줄 아래 네 칸 들여 걸린다. 출력의 글과 diff 가 시작하는
//! 그 열이라, 어느 동사 아래든 걸린 줄이 한 열에 선다. 명령의 나머지는 출력과
//! 같은 다섯 행 예산을 지킨다. 전체 내용은 Ctrl+T에서 확인할 수 있다.
//!
//! | zo 도구 | 줄 |
//! |---|---|
//! | Bash | `✓ Run <cmd>      3 lines` |
//! | Read·Grep·Glob | `✓ Read <path>` · `✓ Search <q> in <path>` · `✓ List <glob>` |
//! | Edit·Write | `✓ Edit <path>      +A -B` 과 그 아래 diff |
//! | 웹 검색 | `✓ Search <q> on the web` |
//! | 스폰 | `✓ Spawn <label> [role] (request)` 과 그 아래 진행·결과 한 줄 |
//! | 받아 오기 | `✓ Fetch <address>` (scheme 없이) |
//! | 그 외(MCP 등) | `✓ <server> · <tool> <args>` 과 그 아래 결과 |
//!
//! # 트랜스크립트 힌트를 뺀 이유
//!
//! codex 는 접힌 셀 뒤에 `· ctrl + t to view transcript` 를 붙인다
//! (`ui_consts.rs::TRANSCRIPT_HINT`). 그 문구는 **오버레이가 있을 때**의
//! 안내이고 이번 라운드에는 오버레이를 만들지 않으므로 생략한다. 대신 단일
//! 명령의 출력 미리보기 규칙(아래 `OUTPUT_MAX_ROWS`)을 원본대로 지켜
//! 무엇이 실행됐는지는 셀에서 읽을 수 있게 한다.
//!
//! # 히스토리 재그리기 없이 라이브 셀을 두는 방법
//!
//! codex 는 도는 셀을 `transcript.active_cell` — **뷰포트**의 한 칸 — 에 두고
//! 매 프레임 다시 그린다(`chatwidget/rendering.rs::as_renderable`: active cell
//! 먼저, 그 아래 `top: 1` 을 띄운 bottom pane). 끝나면
//! `flush_active_cell()` 이 그것을 히스토리 셀로 넘긴다. 우리도 같다 —
//! [`ToolGroup::lines`] 하나가 두 자리를 다 그린다.

use std::cell::{OnceCell, RefCell};
use std::time::{Duration, Instant};

use core_types::helper_run::FACT_SEPARATOR;
use runtime::message_stream::questions::DISMISSED_WITHOUT_ANSWER;
use runtime::message_stream::{
    AgentResultStatus, BashResult, DiffLineKind, DiffView, TodoResultItem, ToolPreview,
    ToolResultBody,
};

use super::ansi::{Color, Hyperlink, Line, Span, Style};
use super::cells::{prefixed, Prefix};
use super::palette;
use super::wrap::wrap_line;

mod steps;

pub(super) use steps::{Opened, Step, MIN_ROOM};

/// 한 셀에 묶는 도구 호출 수 상한 — codex `exec_cell/model.rs::MAX_GROUPED_COMMANDS`.
pub(super) const MAX_GROUPED_CALLS: usize = 32;
/// Local disclosure links share the window's read-only run-row channel.
pub(super) const STEP_LINK_PREFIX: &str = "steps-";
pub(super) const ASK_USER_QUESTION_TOOL: &str = "AskUserQuestion";
/// 도구 출력 미리보기가 차지할 수 있는 화면 행 수.
///
/// codex 는 두 단으로 자른다: `output_lines` 가 논리 줄을
/// `TOOL_CALL_MAX_LINES`(5) 로, 그 뒤 `truncate_lines_middle` 이 화면 행을
/// `EXEC_DISPLAY_LAYOUT.output_max_lines`(5) 로. 두 상한이 같은 5 이고 사람이
/// 보는 것은 행이므로 여기서는 한 단으로 접는다 — 머리 절반·중간 생략·꼬리
/// 절반이라는 원본의 모양과 "생략 수는 논리 줄로 센다"는 원본의 계약은 그대로다.
pub(super) const OUTPUT_MAX_ROWS: usize = 5;
const COMPACT_TARGET_COLUMNS: usize = 40;
const ADVISOR_COMPACT_PREVIEW_LINES: usize = 2;
const MARKDOWN_RULE_MIN_MARKS: usize = 3;
/// An upstream formatter only reports that it omitted *some* source output.
/// Count that unknown tail conservatively as one line, in the same elision
/// grammar the visible-row cap uses, instead of adding a second
/// `… (truncated)` dialect to the cell.
const SOURCE_TRUNCATION_NOTE: &str = "… +1 lines";
/// Re-injected agent reports need enough context to be useful in history.
const AGENT_RESULT_MAX_ROWS: usize = 20;
/// codex `multi_agents.rs::COLLAB_AGENT_RESPONSE_PREVIEW_GRAPHEMES` — how much
/// of a finished agent's message stands beside `Completed`. zo counts scalar
/// values rather than graphemes (no segmentation crate); the value is codex's.
const COLLAB_AGENT_RESPONSE_PREVIEW_GRAPHEMES: usize = 240;
/// codex `multi_agents.rs::COLLAB_PROMPT_PREVIEW_GRAPHEMES` — how much of the
/// delegated prompt a spawn cell keeps under `└`.
const COLLAB_PROMPT_PREVIEW_GRAPHEMES: usize = 160;

/// The session's helper model a spawn runs on, with the effort its requests
/// carry when one was chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sidekick {
    pub model: String,
    pub effort: Option<String>,
}

/// 도구 하나가 무엇을 하는지 — codex 의 `ParsedCommand`/셀 종류에 대응한다.
#[derive(Debug, Clone)]
pub enum ToolKind {
    /// Bash: a `Run` row. `background` is a command that ran as a task
    /// (`run_in_background`) and came back down the completion road: its
    /// row carries one dim word beside the command and nothing else
    /// differs from the foreground row (t-3177).
    Command { command: String, background: bool },
    /// Read·Grep·Glob 류. 한 호출이 여러 항목을 낼 수 있다(codex `parsed`).
    Explore(Vec<Explored>),
    /// Edit·Write: an `Edit`, `Create` or `Delete` row and its diff.
    /// `writes` is the print of the text an edit writes
    /// (`ToolPreview::Edit::writes`): what tells a retry of one change from
    /// another change to the same file.
    Edit { path: String, writes: Option<String> },
    /// `TodoWrite` result. `Updated Plan` with an uncapped checklist.
    Plan(Vec<TodoResultItem>),
    /// Web search/fetch activity: a `Search` row whose target is the query
    /// on the web.
    WebSearch { detail: String },
    /// Web fetch: a `Fetch` row whose target is the address. The runtime
    /// gives both web tools one preview, so the tool's own name — which the
    /// call announced — says which this is.
    WebFetch { url: String },
    /// Agent-family spawn: a `Spawn` row. A running one shows the helper's
    /// live row under it.
    Spawn {
        label: String,
        role: Option<String>,
        request: Option<String>,
        prompt: String,
        /// The helpers' live rows, already rendered. Workflow and
        /// `SpawnMultiAgent` helpers share this outer call id, so one call may
        /// own several rows. The poller rewrites them once a second at most;
        /// the cell repaints every frame, so the strings are not built here.
        progress: Vec<String>,
        /// The report files the call's helpers write, each as its live row
        /// first named it, kept after the helper leaves the live rows: the
        /// finished cell names the file when there is one (t-69472).
        reports: Vec<String>,
        /// The helper model the call's helper runs on, when it is the one the
        /// person chose for the session's delegated work (`helperModel`). Kept
        /// from its live row, so the row says who implements while the helper
        /// works and after it is done (v2 PR 3).
        sidekick: Option<Sidekick>,
    },
    /// A re-injected sub-agent report. `Completed` / `Failed`, with a larger
    /// body budget, and what the run cost when the helper reported it.
    AgentResult {
        label: String,
        summary: Option<String>,
    },
    /// 그 밖의 도구 — `Call` 줄에 이름과 인자를 쓴다.
    Call { name: String, detail: String },
    /// An `Advisor` call (v2 PR 5): the role by its word, the advisor model
    /// the session asks in the text's own color, and — while it runs — what
    /// it is doing.
    Advisor { model: Option<String> },
}

impl ToolKind {
    /// 같은 셀로 묶일 수 있는 종류인가. codex 에서 묶이는 것은 `ExecCell`
    /// (명령·탐색)뿐이고 MCP 셀과 패치 셀은 각각 제 히스토리 셀이 된다.
    const fn groupable(&self) -> bool {
        matches!(self, Self::Command { .. } | Self::Explore(_))
    }

    const fn is_explore(&self) -> bool {
        matches!(self, Self::Explore(_))
    }

    const fn is_edit(&self) -> bool {
        matches!(self, Self::Edit { .. })
    }

    const fn is_spawn(&self) -> bool {
        matches!(self, Self::Spawn { .. })
    }

    /// Only ordinary foreground work can share one disclosure. A write,
    /// approval, background job or unknown tool always keeps its own row.
    fn compact_kind(&self) -> Option<super::turns::StepKind> {
        use super::turns::StepKind;
        match self {
            Self::Command { background: false, .. } => Some(StepKind::Run),
            Self::Explore(items) if items.len() == 1 => Some(explored_kind(&items[0])),
            Self::Call { name, .. } if name == "session_recall" => Some(StepKind::Other),
            _ => None,
        }
    }

    /// The unit counted by a consecutive run in the compact view. A
    /// mixed list or a directory listing keeps its individual targets.
    fn counted_exploration(&self) -> Option<(super::turns::StepKind, usize)> {
        let Self::Explore(items) = self else { return None };
        let kind = explored_kind(items.first()?);
        (matches!(kind, super::turns::StepKind::Read | super::turns::StepKind::Search)
            && items.iter().all(|item| explored_kind(item) == kind))
            .then_some((kind, items.len()))
    }

    /// 도구 호출 preview 를 셀 종류로 옮긴다. 도구의 이름은 읽지 않는다 —
    /// `CapabilityInvoke` 로 감싼 호출의 블록은 감싼 쪽 이름만 들고 오므로,
    /// 무엇을 불렀는지는 런타임이 안쪽 이름으로 지은 preview 가 말한다.
    #[must_use]
    pub fn from_preview(preview: &ToolPreview, summary: &str) -> Self {
        match preview {
            ToolPreview::Bash { command, .. } => Self::Command {
                command: sanitize_lines(command, summary),
                background: false,
            },
            ToolPreview::Read { path, range } => {
                // 범위는 남긴다 — 한 파일의 두 창이 같은 행으로 접히지 않게
                // 하려고 zo 가 preview 에 실어 보내는 값이다. codex 도
                // `Read` 항목을 `.unique()` 로 접으므로 구분이 필요하다.
                let name = match range {
                    Some((start, end)) => format!("{path}:{start}-{end}"),
                    None => path.clone(),
                };
                Self::Explore(vec![Explored::Read {
                    name: sanitize(&name, summary),
                }])
            }
            ToolPreview::Glob { pattern } => Self::Explore(vec![Explored::List {
                path: sanitize(pattern, summary),
            }]),
            ToolPreview::Grep { pattern, path } => Self::Explore(vec![Explored::Search {
                query: sanitize(pattern, summary),
                path: path.as_deref().map(|path| sanitize(path, "")),
            }]),
            ToolPreview::Write { path, .. } => Self::Edit { path: sanitize(path, summary), writes: None },
            ToolPreview::Edit { path, writes, .. } => Self::Edit { path: sanitize(path, summary), writes: writes.clone() },
            ToolPreview::Search { query, fetch: true } => Self::WebFetch { url: sanitize(query, summary) },
            ToolPreview::Search { query, fetch: false } => Self::WebSearch {
                detail: sanitize(query, summary),
            },
            ToolPreview::Generic {
                name,
                input_summary,
            } if is_spawn_tool(name) => spawn_kind(input_summary),
            ToolPreview::Generic { name, .. } if name == core_types::tool_names::ADVISOR => Self::Advisor { model: None },
            ToolPreview::Generic {
                name,
                input_summary,
            } => Self::Call {
                name: name.clone(),
                detail: sanitize(input_summary, ""),
            },
        }
    }

    /// A shell read the runtime ran as its dedicated tool
    /// ([`runtime::split_dedicated_read`]), as a person reads it: the explore
    /// row that read draws, and the dedicated tool's own result — not the note
    /// the model reads before it, nor the tool's JSON. A search a saved
    /// session holds this way keeps the row of its command.
    #[must_use]
    pub fn redirected_read(body: &ToolResultBody) -> Option<(Option<Self>, ToolResultBody)> {
        let ToolResultBody::Bash(result) = body else {
            return None;
        };
        let (command, tool, output) = runtime::split_dedicated_read(&result.stdout)?;
        let value: serde_json::Value = serde_json::from_str(output).ok()?;
        let shown = runtime::message_stream::anthropic::tools::format_tool_result(tool.handler(), &value, false);
        let kind = tools::dedicated_read_for(command)
            .map(|read| Self::Explore(vec![Explored::Read { name: read.path }]));
        Some((kind, shown))
    }

    /// A result body that changes the history-cell grammar after completion.
    #[must_use]
    pub fn from_result(body: &ToolResultBody) -> Option<Self> {
        match body {
            ToolResultBody::Todos(items) => Some(Self::Plan(items.clone())),
            _ => None,
        }
    }

    /// Name whose result formatter matches this preview kind.
    ///
    /// Ordinary calls keep their announced name. `CapabilityInvoke` is only a
    /// wire-level address, so its unwrapped preview supplies the effective
    /// name used when the matching result arrives.
    pub(super) fn result_formatter_name<'a>(&'a self, announced_name: &'a str) -> &'a str {
        if announced_name != "CapabilityInvoke" {
            return announced_name;
        }
        match self {
            Self::Command { .. } => "Bash",
            Self::Explore(items) => match items.first() {
                Some(Explored::Read { .. }) => "Read",
                Some(Explored::List { .. }) => "Glob",
                Some(Explored::Search { .. }) => "Grep",
                None => announced_name,
            },
            Self::Edit { .. } => "Edit",
            Self::WebSearch { .. } => "WebSearch",
            Self::WebFetch { .. } => "WebFetch",
            Self::Spawn { .. } => "Agent",
            Self::Call { name, .. } => name,
            Self::Advisor { .. } => core_types::tool_names::ADVISOR,
            Self::Plan(_) | Self::AgentResult { .. } => announced_name,
        }
    }
}

fn sanitize(text: &str, fallback: &str) -> String {
    let cleaned = crate::util::ansi::sanitize_inline(text.trim());
    if cleaned.is_empty() {
        crate::util::ansi::sanitize_inline(fallback.trim())
    } else {
        cleaned
    }
}

/// A command as its cell keeps it: every line cleaned as [`sanitize`] cleans a
/// word, and the line breaks kept. A row shows a command's first line and
/// hangs the rest under it; flattened on the way in, a heredoc's whole script
/// stood in that one row, out to the pane's edge (the person's report,
/// 2026-11-12, after the row stopped being cut at the reading width).
fn sanitize_lines(text: &str, fallback: &str) -> String {
    let cleaned = text
        .trim()
        .lines()
        .map(crate::util::ansi::sanitize_inline)
        .collect::<Vec<_>>()
        .join("\n");
    if cleaned.trim().is_empty() {
        crate::util::ansi::sanitize_inline(fallback.trim())
    } else {
        cleaned
    }
}

fn is_spawn_tool(name: &str) -> bool {
    crate::session::plain_session::is_spawn_family_tool(name)
}

fn spawn_kind(summary: &str) -> ToolKind {
    let (title, prompt) = summary.split_once(" · ").unwrap_or((summary, ""));
    let (title, request) = title
        .strip_suffix(')')
        .and_then(|title| title.rsplit_once(" ("))
        .map_or((title, None), |(title, request)| (title, Some(request)));
    let (label, role) = title
        .strip_suffix(']')
        .and_then(|title| title.rsplit_once(" ["))
        .map_or((title, None), |(label, role)| (label, Some(role)));

    ToolKind::Spawn {
        label: sanitize(label, "agent"),
        role: role.map(|role| sanitize(role, "")).filter(|role| !role.is_empty()),
        request: request
            .map(|request| sanitize(request, ""))
            .filter(|request| !request.is_empty()),
        prompt: sanitize(prompt, ""),
        progress: Vec::new(),
        reports: Vec::new(),
        sidekick: None,
    }
}

/// 한 스폰 호출을 그리는 데 필요한 것들 — [`ToolKind::Spawn`] 의 빌린 모습.
struct SpawnCell<'a> {
    label: &'a str,
    role: Option<&'a str>,
    request: Option<&'a str>,
    prompt: &'a str,
    progress: &'a [String],
    /// The one report file the call's helper wrote, when it is one helper's.
    report: Option<&'a str>,
    sidekick: Option<&'a Sidekick>,
}

/// `Exploring`/`Explored` 목록의 한 항목 — codex `ParsedCommand` 의 세 갈래.
#[derive(Debug, Clone)]
pub enum Explored {
    Read { name: String },
    List { path: String },
    Search { query: String, path: Option<String> },
}

/// 파일 변경 요약 — codex `diff_render.rs` 의 한 행.
#[derive(Debug, Clone)]
pub struct Change {
    /// `Added`·`Deleted`·`Edited`.
    pub verb: &'static str,
    pub path: String,
    pub added: usize,
    pub removed: usize,
    /// The change itself, kept so the cell can draw it. Rendering is
    /// width-dependent, so the hunks travel rather than finished lines.
    pub view: DiffView,
}

impl Change {
    /// 결과 diff 에서 동사와 증감을 읽는다. codex 는 `FileChange::Add` →
    /// `Added`, `Delete` → `Deleted`, 그 외 → `Edited` 로 가른다.
    #[must_use]
    pub fn from_diff(diff: &DiffView, fallback_path: &str) -> Self {
        Self::from_view(diff.clone(), fallback_path)
    }

    fn from_view(diff: DiffView, fallback_path: &str) -> Self {
        let verb = match (diff.old_path.as_ref(), diff.new_path.as_ref()) {
            (None, Some(_)) => "Added",
            (Some(_), None) => "Deleted",
            _ => "Edited",
        };
        let path = diff.new_path.as_deref().or(diff.old_path.as_deref()).unwrap_or(fallback_path);
        let mut added = 0;
        let mut removed = 0;
        for hunk in &diff.hunks {
            for line in &hunk.lines {
                match line.kind {
                    DiffLineKind::Added => added += 1,
                    DiffLineKind::Removed => removed += 1,
                    DiffLineKind::Context => {}
                }
            }
        }
        Self {
            verb,
            path: crate::util::ansi::sanitize_inline(path),
            added,
            removed,
            view: diff,
        }
    }

    fn display_path(&self) -> String {
        match (&self.view.old_path, &self.view.new_path) {
            (Some(old), Some(new)) if old != new => format!("{} → {}", shown_path(old), shown_path(new)),
            _ => shown_path(&self.path),
        }
    }
}

/// Strip redundant `invalid input: <tool>: ` framing from a failed step's first
/// error line while leaving real command stderr (`ERROR: ...`, `HTTP 404 ...`)
/// intact.
fn clean_step_error(first_line: &str, kind: &ToolKind) -> String {
    if let ToolKind::Edit { path, .. } = kind {
        return failure_reason(first_line, path);
    }
    let mut rest = first_line.trim();
    if let Some(after) = rest.strip_prefix("invalid input: ") {
        rest = after;
        if let Some((tool, tail)) = rest.split_once(": ") {
            if !tool.is_empty() && !tool.contains(' ') && !tool.contains('/') {
                rest = tail;
            }
        }
    }
    rest.to_string()
}

fn looks_like_error_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    line.starts_with("ERROR:")
        || line.starts_with("FATAL:")
        || lower.starts_with("error:")
        || lower.starts_with("fatal:")
        || lower.contains(": error:")
        || lower.contains("error[e")
        || lower.starts_with("traceback (most recent call last)")
        || (lower.starts_with("thread '") && lower.contains("panicked at"))
}

fn pick_error_line(text: &str) -> Option<&str> {
    let mut non_empty = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = non_empty.next()?;
    if looks_like_error_line(first) {
        return Some(first);
    }
    non_empty.find(|line| looks_like_error_line(line)).or(Some(first))
}

fn first_failure_reason(done: &Outcome, kind: &ToolKind) -> Option<String> {
    // An interrupted call has a status but no error output of its own.
    if done.ok || done.declined || done.kind() == ToolOutcomeKind::Interrupted {
        return None;
    }
    let line = pick_error_line(&done.stderr).or_else(|| pick_error_line(&done.output))?;
    Some(crate::util::ansi::sanitize_inline(&clean_step_error(line, kind)))
}

/// Whether the first line of a multi-line shell command ends mid-quote or with
/// a line-continuation token (so showing line 1 alone looks syntactically cut).
fn has_unclosed_shell_line(line: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut last_escaped = false;
    for ch in line.trim_end().chars() {
        if escaped {
            escaped = false;
            last_escaped = true;
            continue;
        }
        last_escaped = false;
        if !in_single && ch == '\\' {
            escaped = true;
            continue;
        }
        if !in_double && ch == '\'' {
            in_single = !in_single;
        } else if !in_single && ch == '"' {
            in_double = !in_double;
        }
    }
    let trimmed = line.trim_end();
    in_single
        || in_double
        || escaped
        || trimmed.ends_with('|')
        || trimmed.ends_with("&&")
        || (!last_escaped && (trimmed.ends_with('(') || trimmed.ends_with('{')))
}

/// First-line target and optional `+N lines` note for a command in `turns` view.
fn turns_command_target(command: &str) -> (String, Option<String>) {
    let first = command.lines().next().unwrap_or_default().trim_end();
    let extra = command.lines().skip(1).filter(|line| !line.trim().is_empty()).count();
    if extra == 0 {
        return (first.to_string(), None);
    }
    let target = if has_unclosed_shell_line(first) {
        format!("{first}{}", super::strings::COMMAND_CONTINUES)
    } else {
        first.to_string()
    };
    (target, Some(super::strings::command_more_lines(extra)))
}

/// What a group's row says of one command: `Ran <command>` when the command
/// is short and plain, else `Ran 1 command`.
fn command_summary(command: &str) -> String {
    let brief = brief_command(command);
    if brief.is_empty() { "Ran 1 command".to_owned() } else { format!("Ran {brief}") }
}

/// Never fill a wide terminal with shell setup, pipelines or a script.
/// The transcript keeps the original, including the directory change.
fn brief_command(command: &str) -> &str {
    let text = super::activity::command_word_source(command);
    if text.chars().all(|ch| ch.is_alphanumeric() || matches!(ch, ' ' | '.' | '_' | '-'))
        && super::ansi::str_width(text) <= COMPACT_TARGET_COLUMNS {
        text
    } else {
        ""
    }
}

fn brief_path(path: &str) -> String {
    if path.starts_with(['/', '\\', '~']) || path.as_bytes().get(1) == Some(&b':')
        || super::ansi::str_width(path) > COMPACT_TARGET_COLUMNS {
        super::paths::center_truncate_path(&super::activity::path_tail(path), COMPACT_TARGET_COLUMNS)
    } else {
        path.to_string()
    }
}

/// The reason a write or edit was refused, without the words the row already
/// carries: the runtime's `invalid input: write_file: /abs/path …` prefix
/// repeats the tool and the path, and pushed the sentence that matters
/// (`exists but has not been read …`) off the right edge (2026-09-07).
fn failure_reason(first_line: &str, path: &str) -> String {
    let mut rest = first_line.trim();
    if let Some(after) = rest.strip_prefix("invalid input: ") {
        rest = after;
    }
    if let Some((tool, tail)) = rest.split_once(": ") {
        if !tool.is_empty() && !tool.contains(' ') && !tool.contains('/') {
            rest = tail;
        }
    }
    if let Some((head, tail)) = rest.split_once(' ') {
        if head == path || head.ends_with(&format!("/{path}")) {
            rest = tail;
        }
    }
    rest.to_string()
}

/// How many lines of a NEWLY written file the transcript shows before saying
/// how many more there are — a create is the whole file, and the whole file is
/// not a diff anyone reads in a transcript.
const NEW_FILE_HEAD_LINES: usize = 12;

/// The drawn body of a change: an edit's hunks as they are, a created file's
/// first lines and a count of the rest.
fn change_body(change: &Change, drawn: Vec<Line>) -> Vec<Line> {
    if change.verb != "Added" || drawn.len() <= NEW_FILE_HEAD_LINES {
        return drawn;
    }
    let shown = NEW_FILE_HEAD_LINES;
    let more = change.added.saturating_sub(shown);
    let mut head: Vec<Line> = drawn.into_iter().take(shown).collect();
    head.push(Line::new(vec![Span::dim(super::strings::more_lines(more))]));
    head
}

pub(super) fn change_count_spans(added: usize, removed: usize) -> [Span; 3] {
    [
        Span::new(format!("+{added}"), Style::new().fg(palette::CHANGE_ADDED)),
        Span::raw(" "),
        Span::new(format!("-{removed}"), Style::new().fg(palette::CHANGE_REMOVED)),
    ]
}

/// Factual outcome class of a single tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolOutcomeKind {
    /// The call ran and succeeded.
    Succeeded,
    /// The call was not executed (policy declined, permission denied,
    /// repetition guard skipped, malformed arguments, or prompt expired).
    NotRun,
    /// The turn ended before this call returned a result.
    Interrupted,
    /// The call ran and failed (non-zero exit code or execution error).
    Failed,
}

/// Compact deterministic identity of a tool call for retry matching.
///
/// Two calls produce the same key only when they invoke the same tool action
/// on the same normalized target, so a retry success clears an earlier failure
/// of that target while an unrelated tool's success leaves it unresolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryKey(u128);

impl RetryKey {
    const FNV_OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const FNV_PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

    fn hash_parts(tag: u8, parts: &[&str]) -> Self {
        let mut h = Self::FNV_OFFSET;
        h ^= u128::from(tag);
        h = h.wrapping_mul(Self::FNV_PRIME);
        for part in parts {
            h ^= 0xff;
            h = h.wrapping_mul(Self::FNV_PRIME);
            for &byte in part.as_bytes() {
                h ^= u128::from(byte);
                h = h.wrapping_mul(Self::FNV_PRIME);
            }
        }
        Self(h)
    }

    fn normalize_path(path: &str) -> String {
        let shown = shown_path(path);
        shown.trim().strip_prefix("./").unwrap_or(shown.trim()).to_string()
    }

    fn normalize_read_path(name: &str) -> String {
        let trimmed = name.trim();
        let without_range = match trimmed.rsplit_once(':') {
            Some((file, range))
                if !file.is_empty()
                    && !range.is_empty()
                    && range.chars().all(|ch| ch.is_ascii_digit() || ch == '-') =>
            {
                file
            }
            _ => trimmed,
        };
        Self::normalize_path(without_range)
    }

    fn normalize_command(command: &str) -> String {
        command
            .lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Extract normalized core command signatures (program, target positionals
    /// such as script names/paths, and target flags such as `-p`/`--test`) from
    /// a possibly multi-line or wrapper-prefixed shell command.
    ///
    /// This lets iterative build/test retries that tweak flags, `cd`, `export`,
    /// `bash -c`, or `wrapper ... -- <cmd>` resolve their own earlier failure
    /// without letting an unrelated target or command clear it.
    fn command_signatures(command: &str) -> Vec<String> {
        let mut out = Vec::new();
        Self::collect_command_signatures(command, 0, &mut out);
        out
    }

    fn collect_command_signatures(command: &str, depth: usize, out: &mut Vec<String>) {
        if depth > 2 || out.len() >= 8 {
            return;
        }
        for raw_line in command.lines() {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            for segment in split_shell_segments(trimmed) {
                let seg = segment.trim();
                if seg.is_empty() || seg.starts_with('#') {
                    continue;
                }
                let effective = unwrap_wrapper_prefix(seg);
                if let Some(inner) = unwrap_shell_dash_c(effective) {
                    Self::collect_command_signatures(inner, depth + 1, out);
                    continue;
                }
                let Some(sig) = normalize_command_signature(effective) else {
                    continue;
                };
                if !out.contains(&sig) {
                    out.push(sig);
                    if out.len() >= 8 {
                        return;
                    }
                }
            }
        }
    }

    #[must_use]
    pub(super) fn from_explored(item: &Explored) -> Self {
        match item {
            Explored::Read { name } => {
                let path = Self::normalize_read_path(name);
                Self::hash_parts(1, &[&path])
            }
            Explored::List { path } => {
                let norm = Self::normalize_path(path);
                Self::hash_parts(2, &[&norm])
            }
            Explored::Search { query, path } => {
                let norm_path = path.as_deref().map(Self::normalize_path).unwrap_or_default();
                Self::hash_parts(3, &[query.trim(), &norm_path])
            }
        }
    }

    /// All retry keys this tool call represents (typically 1; a multi-step
    /// verification shell script carries each core command it executed).
    #[must_use]
    pub(super) fn keys_for_tool_kind(kind: &ToolKind) -> Vec<Self> {
        match kind {
            ToolKind::Command { command, .. } => {
                let sigs = Self::command_signatures(command);
                if !sigs.is_empty() {
                    return sigs.iter().map(|sig| Self::hash_parts(4, &[sig])).collect();
                }
                let norm = Self::normalize_command(command);
                if norm.is_empty() {
                    Vec::new()
                } else {
                    vec![Self::hash_parts(4, &[&norm])]
                }
            }
            _ => Self::from_tool_kind(kind).into_iter().collect(),
        }
    }

    /// Edit target path hash and bounded written text, used by `TurnTally` to
    /// match context-adjusted retries on the same file while keeping unrelated
    /// edits on that file distinct.
    #[must_use]
    pub(super) fn edit_identity(kind: &ToolKind) -> Option<(Self, Option<&str>)> {
        let ToolKind::Edit { path, writes } = kind else {
            return None;
        };
        let norm = Self::normalize_path(path);
        (!norm.is_empty()).then(|| (Self::hash_parts(5, &[&norm]), writes.as_deref()))
    }

    #[must_use]
    pub(super) fn from_tool_kind(kind: &ToolKind) -> Option<Self> {
        match kind {
            ToolKind::Command { command, .. } => {
                let sigs = Self::command_signatures(command);
                if let Some(first) = sigs.first() {
                    return Some(Self::hash_parts(4, &[first]));
                }
                let norm = Self::normalize_command(command);
                (!norm.is_empty()).then(|| Self::hash_parts(4, &[&norm]))
            }
            ToolKind::Explore(items) => match items.as_slice() {
                [] => None,
                [one] => Some(Self::from_explored(one)),
                many => {
                    let mut h = Self::FNV_OFFSET ^ 0x0a;
                    h = h.wrapping_mul(Self::FNV_PRIME);
                    for item in many {
                        h ^= Self::from_explored(item).0;
                        h = h.wrapping_mul(Self::FNV_PRIME);
                    }
                    Some(Self(h))
                }
            },
            ToolKind::Edit { path, .. } => {
                let norm = Self::normalize_path(path);
                (!norm.is_empty()).then(|| Self::hash_parts(5, &[&norm]))
            }
            ToolKind::Plan(_) => Some(Self::hash_parts(6, &[])),
            ToolKind::WebSearch { detail } => Some(Self::hash_parts(7, &[detail.trim()])),
            ToolKind::WebFetch { url } => {
                let shown = super::strings::address_shown(url).trim();
                Some(Self::hash_parts(8, &[shown]))
            }
            ToolKind::Spawn { label, .. } => Some(Self::hash_parts(9, &[label.trim()])),
            ToolKind::AgentResult { label, .. } => Some(Self::hash_parts(11, &[label.trim()])),
            ToolKind::Call { name, detail } => {
                let shown = super::strings::mcp_name_shown(name);
                if shown.eq_ignore_ascii_case("tool") && detail.trim().is_empty() {
                    return None;
                }
                Some(Self::hash_parts(12, &[shown.trim(), detail.trim()]))
            }
            // No input: two pieces of advice are never the same call.
            ToolKind::Advisor { .. } => None,
        }
    }
}

fn is_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn canonical_target_flag(flag: &str) -> Option<&'static str> {
    match flag {
        "-p" | "--package" => Some("-p"),
        "--bin" => Some("--bin"),
        "--test" => Some("--test"),
        "--example" => Some("--example"),
        "--bench" => Some("--bench"),
        "--manifest-path" => Some("--manifest-path"),
        "--filter" => Some("--filter"),
        "-w" => Some("-w"),
        "-m" | "--module" => Some("-m"),
        "-f" | "--file" => Some("-f"),
        "-C" | "--cwd" => Some("-C"),
        "--prefix" => Some("--prefix"),
        "--project" => Some("--project"),
        "--script" => Some("--script"),
        _ => None,
    }
}

fn is_skipped_value_flag(flag: &str) -> bool {
    matches!(
        flag,
        "-j" | "--jobs"
            | "--color"
            | "--format"
            | "--message-format"
            | "--target-dir"
            | "-D"
            | "-W"
            | "-A"
            | "-F"
            | "--features"
            | "--profile"
            | "--out-dir"
            | "--owner"
            | "--notify"
            | "--what"
            | "--cap"
            | "--retry-request"
    )
}

fn unwrap_wrapper_prefix(seg: &str) -> &str {
    const WRAPPERS: &[&str] = &[
        "zo", "sudo", "env", "timeout", "nice", "nohup", "time", "script", "caffeinate", "exec",
        "command", "docker", "podman", "kubectl", "ssh", "nix", "flox", "direnv", "mise", "asdf",
        "volta", "uv", "poetry", "pipenv", "bundle", "npx", "pnpx", "bunx",
    ];
    let Some((prefix, rest)) = seg.split_once(" -- ") else {
        return seg;
    };
    let rest = rest.trim();
    if rest.is_empty() || rest.starts_with('-') {
        return seg;
    }
    if unwrap_shell_dash_c(rest).is_some() {
        return rest;
    }
    let head = prefix
        .split_whitespace()
        .find(|tok| !is_env_assignment(tok))
        .map(|tok| tok.trim_matches(|ch| matches!(ch, '\'' | '"' | '(' | ')')))
        .map(|tok| tok.rsplit('/').next().unwrap_or(tok));
    if head.is_some_and(|name| WRAPPERS.contains(&name)) {
        rest
    } else {
        seg
    }
}

fn normalize_sig_arg(arg: &str) -> String {
    let clean = arg.trim_matches(|ch| matches!(ch, '\'' | '"' | '(' | ')'));
    if clean.contains('/') || clean.starts_with('.') {
        RetryKey::normalize_path(clean)
    } else {
        clean.to_string()
    }
}

fn normalize_command_signature(segment: &str) -> Option<String> {
    const SHELL_BOILERPLATE: &[&str] = &[
        "cd", "export", "set", "unset", "trap", "echo", "printf", "true", "false",
        "mkdir", "rm", "sleep", "if", "then", "else", "elif", "fi", "for", "do",
        "done", "while", "case", "esac", "in",
    ];
    let tokens: Vec<String> = shlex::Shlex::new(segment).collect();
    let mut iter = tokens
        .iter()
        .skip_while(|tok| is_env_assignment(tok) || tok.as_str() == "env");
    let prog = iter.next()?;
    let prog_clean = prog.trim_matches(|ch| matches!(ch, '\'' | '"' | '(' | ')'));
    let prog_name = prog_clean.rsplit('/').next().unwrap_or(prog_clean);
    if prog_name.is_empty() || SHELL_BOILERPLATE.contains(&prog_name) {
        return None;
    }

    let mut positionals: Vec<String> = Vec::new();
    let mut target_flags: Vec<String> = Vec::new();
    while let Some(tok) = iter.next() {
        if tok == "--" {
            continue;
        }
        if let Some((flag, val)) = tok.split_once('=') {
            if let Some(canon) = canonical_target_flag(flag).or_else(|| (flag == "--workspace").then_some("-w")) {
                let norm = normalize_sig_arg(val);
                if !norm.is_empty() {
                    target_flags.push(format!("{canon}={norm}"));
                }
            }
            continue;
        }
        if let Some(canon) = canonical_target_flag(tok) {
            if let Some(next) = iter.next() {
                let norm = normalize_sig_arg(next);
                if !norm.is_empty() {
                    target_flags.push(format!("{canon}={norm}"));
                }
            }
            continue;
        }
        if is_skipped_value_flag(tok) {
            let _ = iter.next();
            continue;
        }
        if tok.starts_with('-') || is_env_assignment(tok) {
            continue;
        }
        let norm = normalize_sig_arg(tok);
        if !norm.is_empty() {
            positionals.push(norm);
        }
    }

    target_flags.sort();
    target_flags.dedup();
    let mut parts = Vec::with_capacity(1 + positionals.len() + target_flags.len());
    parts.push(prog_name.to_string());
    parts.extend(positionals);
    parts.extend(target_flags);
    Some(parts.join(" "))
}

/// Split a shell line on unquoted `&&`, `||`, and `;` separators.
fn split_shell_segments(line: &str) -> Vec<&str> {
    let bytes = line.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut quote: Option<u8> = None;
    let mut idx = 0usize;
    while idx < bytes.len() {
        let b = bytes[idx];
        match quote {
            Some(q) if b == q => {
                quote = None;
                idx += 1;
            }
            Some(_) => {
                if b == b'\\' && idx + 1 < bytes.len() {
                    idx += 2;
                } else {
                    idx += 1;
                }
            }
            None if b == b'\'' || b == b'"' => {
                quote = Some(b);
                idx += 1;
            }
            None if b == b';' => {
                parts.push(&line[start..idx]);
                idx += 1;
                start = idx;
            }
            None if idx + 1 < bytes.len() && ((b == b'&' && bytes[idx + 1] == b'&') || (b == b'|' && bytes[idx + 1] == b'|')) => {
                parts.push(&line[start..idx]);
                idx += 2;
                start = idx;
            }
            None => idx += 1,
        }
    }
    if start <= line.len() {
        parts.push(&line[start..]);
    }
    parts
}

/// Extract the script payload from `bash -c '...'` / `sh -c "..."`.
fn unwrap_shell_dash_c(segment: &str) -> Option<&str> {
    let trimmed = segment.trim();
    let rest = trimmed
        .strip_prefix("bash ")
        .or_else(|| trimmed.strip_prefix("sh "))
        .or_else(|| trimmed.strip_prefix("zsh "))?
        .trim_start();
    let after_c = rest.strip_prefix("-c")?.trim_start();
    let quote = after_c.bytes().next().filter(|b| *b == b'\'' || *b == b'"')?;
    let body = &after_c[1..];
    let end = body.rfind(quote as char)?;
    Some(&body[..end])
}

/// 끝난 도구 호출의 결과.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub ok: bool,
    /// The dispatch policy declined the call: `ok` is false, but nothing
    /// failed — the cell heads it as a verdict (`ToolResultBody::Declined`).
    pub declined: bool,
    /// The runtime refused the call before it ran (`ToolResultBody::NotRun`):
    /// a permission rule or mode, a hook, a refused or expired approval, a
    /// repetition stop, or input that was not a JSON object.
    pub not_run: bool,
    /// 미리보기로 보일 출력 원문.
    pub output: String,
    /// `BashResult::stderr` when separate from `stdout`, so failed steps pick
    /// the real error message rather than an earlier `stdout` header row.
    pub stderr: String,
    /// Edit·Write 결과의 파일 변경 요약(있으면 헤더가 이것을 쓴다).
    pub change: Option<Change>,
    /// A finished command's exit code — a failed row's result.
    pub exit_code: Option<i32>,
}

impl ToolOutcomeKind {
    /// A refusal or an actual process exit takes precedence over the exact
    /// interruption receipts: a process can print those words too.
    pub(crate) fn from_evidence(is_error: bool, not_run: bool, output: &str, exit: Option<i32>) -> Self {
        if not_run { return Self::NotRun; }
        if !is_error && exit.unwrap_or(0) == 0 { return Self::Succeeded; }
        if exit.is_some() { return Self::Failed; }
        match output {
            super::strings::TOOL_CALL_INTERRUPTED | runtime::CANCELLED_TOOL_RESULT => Self::Interrupted,
            _ => Self::Failed,
        }
    }

    pub(crate) fn from_body(is_error: bool, body: &ToolResultBody, output: &str) -> Self {
        let exit = match body { ToolResultBody::Bash(shell) => Some(shell.exit_code), _ => None };
        let not_run = matches!(body, ToolResultBody::Declined { .. } | ToolResultBody::NotRun { .. });
        Self::from_evidence(is_error, not_run, output, exit)
    }

    /// A saved result's class. `not_run` is the record's own mark
    /// ([`core_types::session::DeclineKind::is_tool_verdict`]).
    pub(crate) fn from_stored(name: &str, raw: &str, is_error: bool, not_run: bool) -> Self {
        if !not_run && is_error && name == ASK_USER_QUESTION_TOOL && raw == DISMISSED_WITHOUT_ANSWER {
            return Self::Interrupted;
        }
        if !not_run && name.eq_ignore_ascii_case("bash") && raw.trim_start().starts_with('{') {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) {
                if let Some(code) = runtime::message_stream::anthropic::tools::stored_bash_exit_code(&value) {
                    return Self::from_evidence(is_error, false, raw, Some(code));
                }
            }
        }
        Self::from_evidence(is_error, not_run, raw, None)
    }
}

/// Whether a shell step that ended `exit_code` was a search that found
/// nothing (t-168942): `grep`, `egrep`, `fgrep`, `rg` and `git grep` end 1,
/// with nothing on stderr, when no line matched, and a shell ends with its
/// last program's code. That program is the first word of the command's last
/// piece as the permission rules cut it
/// ([`runtime::bash_validation::split_command_segments`]: `;`, `&&`, `||`,
/// `|`, `&` and newlines outside quotes). A command whose end does not read
/// as one of the five — `2>&1` after it, a heredoc, a wrapper such as
/// `timeout`, a `!` — stays a failed step. So does one whose 1 may be another
/// program's, since a step zo is unsure of stays failed (t-169195): one with
/// `pipefail`, a line that goes on after `\`, or a `#` that may start a
/// comment; a last piece cut out of `$(…)` or backticks; and a search behind
/// `&&` and a command other than `cd` — that command may have ended 1 in
/// silence, and the search never ran (a `cd` that fails says so on stderr).
/// Two more of the same kind (t-169435). Under `set -e` the shell ends at the
/// first command that fails: a `set -` whose letters have an `e` (`set -e`,
/// `set -eu`), or the word `errexit`. And the rules cut the `&` of `2>&1` and
/// `&>file` as they cut the one that sends a command to the background, so
/// the way back from the search goes on through an `&` to what stands before
/// it — a search behind `a && b &` stays a failed step with it.
#[must_use]
pub(super) fn search_found_nothing(command: &str, exit_code: i32, stderr: &str) -> bool {
    let comment = command.match_indices('#').any(|(at, _)| at == 0 || command.as_bytes()[at - 1].is_ascii_whitespace());
    let errexit = command.contains("errexit")
        || command.match_indices("set -").any(|(at, set)| command[at + set.len()..].bytes().take_while(u8::is_ascii_alphabetic).any(|flag| flag == b'e'));
    if exit_code != 1 || !stderr.is_empty() || command.contains("pipefail") || command.contains("\\\n") || comment || errexit {
        return false;
    }
    let pieces = runtime::bash_validation::split_command_segments(command);
    let Some((&last, before)) = pieces.split_last() else {
        return false;
    };
    if last.contains('`') || last.matches(')').count() > last.matches('(').count() {
        return false;
    }
    let mut words = last.split_whitespace();
    match words.next() {
        Some("grep" | "egrep" | "fgrep" | "rg") => {}
        Some("git") if words.next() == Some("grep") => {}
        _ => return false,
    }
    // Back from the search, by what stands between the pieces of the
    // command: a pipe goes on, and so do an `&` and `&&` behind a `cd`; `;`,
    // a newline and `||` end the list the search ended.
    let at = |piece: &str| piece.as_ptr().addr() - command.as_ptr().addr();
    let mut next = last;
    for &piece in before.iter().rev() {
        match command[at(piece) + piece.len()..at(next)].trim() {
            "|" | "&" => {}
            "&&" if piece.split_whitespace().next() == Some("cd") => {}
            ";" | "" | "||" => break,
            _ => return false,
        }
        next = piece;
    }
    true
}

/// [`search_found_nothing`] for a shell result as the screen reads it, and
/// the command its call ran: the one judgment the step's row, the turn's
/// count and Ctrl+T share (t-169195).
#[must_use]
pub(super) fn shell_found_nothing(command: &str, body: &ToolResultBody) -> bool {
    matches!(body, ToolResultBody::Bash(result)
        if search_found_nothing(command, result.exit_code, result.stderr.trim_end_matches('\n')))
}

impl Outcome {
    fn interrupted() -> Self {
        Self {
            ok: false, declined: false, not_run: false,
            output: super::strings::TOOL_CALL_INTERRUPTED.to_string(),
            stderr: String::new(), change: None, exit_code: None,
        }
    }

    /// The transcript already owns the plain patch. The successful edit
    /// cell only needs the structured one, including its unabridged context.
    pub(super) fn edited(view: DiffView, path: &str) -> Self {
        Self {
            ok: true, declined: false, not_run: false,
            output: String::new(), stderr: String::new(), exit_code: None,
            change: Some(Change::from_view(view, path)),
        }
    }

    /// Factual outcome class shared by the live cell, pager and turn tally.
    /// A step that is not a failure though its code is not 0 — a search that
    /// found nothing — keeps the code for its row only (t-169195).
    #[must_use]
    pub fn kind(&self) -> ToolOutcomeKind {
        ToolOutcomeKind::from_evidence(!self.ok, self.declined || self.not_run, &self.output, self.exit_code.filter(|_| !self.ok))
    }

    /// `RenderBlock::ToolResult` 를 결과로 옮긴다.
    #[must_use]
    pub fn from_result(is_error: bool, body: &ToolResultBody, path: &str) -> Self {
        let ok = !is_error
            && match body {
                ToolResultBody::Bash(result) => result.exit_code == 0,
                ToolResultBody::Declined { .. } | ToolResultBody::NotRun { .. } => false,
                _ => true,
            };
        let change = match body {
            ToolResultBody::Diff(diff) => Some(Change::from_diff(diff, path)),
            _ => None,
        };
        let stderr = match body {
            ToolResultBody::Bash(result) => result.stderr.trim_end_matches('\n').to_string(),
            _ => String::new(),
        };
        Self {
            ok,
            declined: matches!(body, ToolResultBody::Declined { .. }),
            not_run: matches!(body, ToolResultBody::NotRun { .. }),
            output: body_text(body),
            stderr,
            change,
            exit_code: match body {
                ToolResultBody::Bash(result) if !result.backgrounded => Some(result.exit_code),
                _ => None,
            },
        }
    }
}

/// 도구 호출 하나 — codex `ExecCall`.
#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id: String,
    pub kind: ToolKind,
    counted_at_start: Option<(super::turns::StepKind, usize)>,
    /// Slot in the live transcript. Parallel calls can finish out of order.
    pub(super) transcript_at: Option<usize>,
    /// The call's number among the calls its group has held, given when it
    /// joins and never reused: what a link to the call names, so the link
    /// outlives the calls that leave before it ([`ToolGroup::discard`]).
    slot: u32,
    pub started: Instant,
    pub done: Option<Outcome>,
    /// How long the call ran, from its announce to its result.
    pub took: Option<Duration>,
    retried: bool,
    /// What the `turns` viewport last drew of it ([`KeptCall`]): the open
    /// cell's entries are made again every frame, and a call's rows change
    /// only when it ends, or — while it runs — only in their spinner.
    kept: RefCell<KeptCall>,
    /// Keep the preview until a clean exit, or alongside a diagnostic.
    preview: RefCell<Option<Box<CommandPreview>>>,
    /// How many lines the output had, once history has kept only the first
    /// rows of it ([`ToolGroup::slimmed`]).
    output_lines: Option<usize>,
    /// What the call shows opened, as last laid out ([`steps::KeptBody`]).
    body: steps::KeptBody,
}

/// A call's steps once it ended, each with its row as last drawn, and the
/// rows of its items while it runs.
#[derive(Debug, Clone, Default)]
struct KeptCall {
    steps: Option<Vec<(super::turns::Step, super::turns::KeptRow)>>,
    running: Vec<super::turns::KeptRow>,
}

/// Only newline-terminated records can enter history. A progress line belongs
/// to the live viewport until its own stream finishes it.
#[derive(Debug, Clone, Default)]
struct CommandPreview {
    rows: Vec<String>,
    skipped: bool,
    pinned: [usize; 2],
    latest: [String; 2],
    partial: [String; 2],
}

impl CommandPreview {
    fn observe(&mut self, stream: usize, raw: &str) {
        let clipped = raw.len() > LIVE_TAIL_BYTES;
        let text = runtime::live_output::sanitize_live_output(raw);
        let (complete, current) = text.rsplit_once('\n').unwrap_or(("", &text));
        current.trim_end().clone_into(&mut self.partial[stream]);
        // A sliding window has neither an absolute line count nor a known
        // start for its first record. Never pin that fragment or count off
        // the prefix again from this new origin.
        let mut fixed = self.pinned.iter().sum::<usize>();
        if clipped {
            self.skipped = true;
            let Some((_, rest)) = complete.split_once('\n') else { return };
            let mut tail = rest.lines().rev().filter(|line| !line.trim().is_empty());
            let Some(last) = tail.next() else { return };
            if last == self.latest[stream] { return; }
            last.clone_into(&mut self.latest[stream]);
            self.rows.truncate(fixed);
            self.rows.push(last.to_owned());
            self.rows.extend(tail.take(LIVE_TAIL_ROWS - fixed - 1).map(str::to_owned));
            self.rows[fixed..].reverse();
            return;
        }
        let mut lines = complete.lines().filter(|line| !line.trim().is_empty()).skip(self.pinned[stream]);
        while fixed + 1 < LIVE_TAIL_ROWS {
            let Some(line) = lines.next() else { return };
            self.rows.insert(fixed, line.to_owned());
            self.rows.truncate(LIVE_TAIL_ROWS);
            self.pinned[stream] += 1;
            fixed += 1;
        }
        let Some(next) = lines.next() else { return };
        let newer = lines.last();
        self.skipped |= newer.is_some();
        let last = newer.unwrap_or(next);
        if last != self.latest[stream] {
            last.clone_into(&mut self.latest[stream]);
            if let Some(row) = self.rows.get_mut(fixed) {
                self.skipped = true;
                last.clone_into(row);
            } else {
                self.rows.push(last.to_owned());
            }
        }
    }

    fn draw(&self, rows: &mut Vec<Line>, lead: &str, width: usize, live: bool) {
        let partial = self.partial.iter().filter(|s| live && !s.is_empty());
        let room = LIVE_TAIL_ROWS - partial.clone().count();
        let skipped = self.skipped || self.rows.len() > room;
        // A pending stderr line must not hide the latest stdout (or vice versa).
        let head = room.min(self.rows.len()).saturating_sub(1);
        let mut visible = self.rows.iter().take(head).chain(self.rows.last()).chain(partial).peekable();
        while let Some(text) = visible.next() {
            let last = visible.peek().is_none();
            let bar = if last && skipped { "⋮ " } else { LIVE_TAIL_BAR };
            let text = if last && live {
                let prefix = super::ansi::str_width(lead) + super::ansi::str_width(bar);
                super::paths::front_truncate(text, width.saturating_sub(prefix))
            } else { text.clone() };
            rows.push(Line::new(vec![Span::dim(lead), Span::dim(bar), Span::dim(text)]).truncated(width));
        }
    }
}

impl ToolCall {
    #[must_use]
    pub fn new(id: String, kind: ToolKind) -> Self {
        Self {
            id,
            counted_at_start: kind.counted_exploration(),
            transcript_at: None,
            slot: 0,
            kind,
            started: Instant::now(),
            done: None,
            took: None,
            retried: false,
            kept: RefCell::default(),
            preview: RefCell::default(),
            output_lines: None,
            body: RefCell::default(),
        }
    }

    /// Preserve completed rows while the last line is still being written.
    fn update_preview(&self) {
        let Some(tail) = runtime::live_output::snapshot(&self.id, LIVE_TAIL_BYTES + 1) else { return };
        if tail.stdout_tail.is_empty() && tail.stderr_tail.is_empty() { return; }
        let mut kept = self.preview.borrow_mut();
        let preview = kept.get_or_insert_with(Box::default);
        preview.observe(0, &tail.stdout_tail);
        preview.observe(1, &tail.stderr_tail);
    }

    pub(super) fn complete(&mut self, outcome: Outcome, kind: Option<ToolKind>, retried: bool) {
        self.retried = retried;
        if let Some(kind) = kind { self.kind = kind; }
        // The transcript owns the result. An absent exit code (including a
        // background launch) is not evidence that a command succeeded.
        if outcome.ok && outcome.exit_code == Some(0) {
            *self.preview.get_mut() = None;
        }
        // Who advised and who implemented, as the result names them: the
        // advisor `auto` became, a helper done before its first live row
        // (review t-147804, 11).
        let text = &outcome.output;
        match &mut self.kind {
            ToolKind::Advisor { model } => {
                if let Some(named) = runtime::message_stream::anthropic::tools::advisor_named_in(text) {
                    *model = Some(named.to_string());
                }
            }
            ToolKind::Spawn { sidekick, .. } => {
                if let Some((model, effort)) = runtime::message_stream::anthropic::tools::sidekick_named_in(text) {
                    *sidekick = Some(Sidekick { model: model.to_string(), effort: effort.map(str::to_string) });
                }
            }
            _ => {}
        }
        self.took = Some(self.started.elapsed());
        self.done = Some(outcome);
        *self.kept.get_mut() = KeptCall::default();
    }

    fn succeeded(&self) -> bool {
        self.done.as_ref().is_some_and(|done| done.ok)
    }

    fn clean_activity(&self) -> bool {
        // Without a record the row is the only evidence of this call.
        self.transcript_at.is_some() && !self.retried && self.kind.compact_kind().is_some()
            && self.done.as_ref().is_some_and(|done| done.ok
                && (!matches!(self.kind, ToolKind::Command { .. }) || done.exit_code == Some(0)))
    }

    fn failed(&self) -> bool {
        self.done.as_ref().is_some_and(|done| !done.ok)
    }
}

/// Describe the work without parsing or highlighting any command arguments.
fn activity_counts(calls: &[ToolCall]) -> String {
    use super::turns::{counted, StepKind};
    let units = [
        (StepKind::Run, "command", "commands"),
        (StepKind::Read, "read", "reads"),
        (StepKind::Search, "search", "searches"),
        (StepKind::List, "listing", "listings"),
        (StepKind::Other, "history lookup", "history lookups"),
    ];
    units.into_iter().filter_map(|(kind, one, many)| {
        let n = calls.iter().filter(|call| call.kind.compact_kind() == Some(kind)).count();
        (n > 0).then(|| counted(n, one, many))
    }).collect::<Vec<_>>().join(", ")
}

/// Facts shared by a row of consecutive reads or searches. Cached between
/// tool events so repainting the spinner does not visit the finished calls.
#[derive(Debug)]
struct ExplorationCount {
    kind: super::turns::StepKind,
    total: usize,
    succeeded: usize,
    retried: usize,
    first_failure: Option<usize>,
    running: Option<usize>,
}

/// 한 자리(뷰포트의 활성 셀 / 히스토리의 한 셀)를 차지하는 도구 호출 묶음 —
/// codex `ExecCell`.
#[derive(Debug, Default)]
pub struct ToolGroup {
    calls: Vec<ToolCall>,
    /// Diff syntax parsing is expensive and this cell is drawn every frame.
    /// A completed edit's diff is immutable, so only a width change invalidates
    /// its rendered lines; mutations clear this cache below. Keyed by call id:
    /// a group holds several edits.
    diff_cache: RefCell<Vec<(String, usize, Vec<Line>)>>,
    counted_row: super::turns::KeptRow,
    count: OnceCell<Option<ExplorationCount>>,
    /// One opaque, non-executable link for this occurrence of the group. It
    /// is made once and kept as the group grows: a row that opens must stay
    /// the same row as calls join it.
    disclosure: OnceCell<(String, Hyperlink)>,
    /// What the person opened of the group, and the number the next call
    /// to join takes ([`ToolCall::slot`]).
    opened: Opened,
    next_slot: u32,
}

impl ToolGroup {
    #[must_use]
    pub fn new(call: ToolCall) -> Self {
        let mut group = Self::default();
        group.adopt(call);
        group
    }

    fn adopt(&mut self, mut call: ToolCall) {
        call.slot = self.next_slot;
        self.next_slot += 1;
        self.calls.push(call);
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }

    /// How many calls the cell holds, finished or not.
    #[must_use]
    pub fn call_count(&self) -> usize {
        self.calls.len()
    }

    /// The group's link and the id it carries, made on the first ask.
    fn link_pair(&self) -> &(String, Hyperlink) {
        self.disclosure.get_or_init(|| {
            let id = format!("{STEP_LINK_PREFIX}{:016x}", rand::random::<u64>());
            let link = Hyperlink::run_row(&id).expect("a hexadecimal row id");
            (id, link)
        })
    }

    /// Link just the completed row. Existing file destinations take priority.
    pub(super) fn link_summary(&self, rows: &mut [Line]) {
        let [row] = rows else { return };
        let counted = self.calls.len() > 1 && self.is_exploring();
        if !self.calls.iter().all(|call| call.clean_activity() || (counted && call.transcript_at.is_some())) {
            return;
        }
        let (_, link) = self.link_pair();
        let mut first = None;
        let mut last = 0;
        for (index, span) in row.spans.iter_mut().enumerate() {
            if span.link.is_none() && !span.text.trim().is_empty() {
                span.link = Some(link.clone());
                first.get_or_insert(index);
                last = index;
            }
        }
        // Keep the row's padding and its style, but not in the OSC 8 target.
        // Split the end first: both edges can belong to the same span.
        let Some(first) = first else { return };
        let span = &mut row.spans[last];
        let end = span.text.trim_end().len();
        if end < span.text.len() {
            let tail = Span::new(span.text.split_off(end), span.style);
            row.spans.insert(last + 1, tail);
        }
        let span = &mut row.spans[first];
        let start = span.text.len() - span.text.trim_start().len();
        if start > 0 {
            let indent = Span::new(span.text.drain(..start).collect::<String>(), span.style);
            row.spans.insert(first, indent);
        }
        // A row that opens says so with its colour, as a link does — never
        // with a line under it.
        for span in row.spans.iter_mut().filter(|span| span.link.as_ref() == Some(link)) {
            span.style = steps::head_style();
        }
    }

    pub(super) fn disclosure(&self) -> Option<(&str, Vec<usize>)> {
        let (id, _) = self.disclosure.get()?;
        let positions = self.calls.iter().filter_map(|call| call.transcript_at).collect();
        Some((id, positions))
    }

    /// Stable call ids represented by this cell.
    pub(super) fn call_ids(&self) -> impl Iterator<Item = &str> {
        self.calls.iter().map(|call| call.id.as_str())
    }

    /// Whether this cell still owns `id`, completed or running.
    #[must_use]
    pub(super) fn contains_call(&self, id: &str) -> bool {
        self.calls.iter().any(|call| call.id == id)
    }

    pub(super) fn has_result(&self, id: &str) -> bool {
        self.calls.iter().any(|call| call.id == id && call.done.is_some())
    }

    /// 아직 도는 호출이 있는가 — codex `ExecCell::is_active`.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.calls.iter().any(|call| call.done.is_none())
    }

    /// 전부 탐색 호출인가 — codex `ExecCell::is_exploring_cell`.
    #[must_use]
    pub fn is_exploring(&self) -> bool {
        !self.calls.is_empty() && self.calls.iter().all(|call| call.kind.is_explore())
    }

    /// 전부 edit/write 호출인가 — multi-file patch history cell 후보.
    #[must_use]
    pub fn is_editing(&self) -> bool {
        !self.calls.is_empty() && self.calls.iter().all(|call| call.kind.is_edit())
    }

    /// 전부 스폰 호출인가 — 한 메시지가 띄운 헬퍼들이 한 칸을 나눠 쓴다.
    #[must_use]
    pub fn is_spawning(&self) -> bool {
        !self.calls.is_empty() && self.calls.iter().all(|call| call.kind.is_spawn())
    }

    /// Finished call summaries in announcement order.
    #[must_use]
    #[cfg(test)]
    pub(super) fn steps(&self) -> Vec<super::turns::Step> {
        self.calls.iter().flat_map(Self::call_steps).collect()
    }

    /// Whether this group should share the `turns` view's indented step
    /// layout while live instead of switching to full-width `tool_row` grammar.
    #[must_use]
    pub(super) fn uses_turns_live_rows(&self) -> bool {
        // Specialized cards never mix with ordinary calls.
        self.calls.first().is_some_and(|call| !matches!(call.kind,
            ToolKind::Spawn { .. } | ToolKind::Plan(_) | ToolKind::AgentResult { .. }))
    }

    pub(super) fn running_command(&self) -> bool {
        matches!(self.calls.last(), Some(ToolCall { kind: ToolKind::Command { .. }, done: None, .. }))
    }

    /// Parallel reads/searches can count in place. Mixed work joins only
    /// after the earlier calls have finished successfully.
    pub(super) fn accepts_turn_call(&self, kind: &ToolKind) -> bool {
        if self.calls.first().is_some_and(|call| call.kind.is_spawn()) {
            return self.accepts(kind);
        }
        if self.calls.len() >= MAX_GROUPED_CALLS { return false; }
        if kind.compact_kind().is_some() && self.can_extend_count() {
            return true;
        }
        self.exploration_count().is_some_and(|count| count.first_failure.is_none() && count.retried == 0
            && kind.counted_exploration().is_some_and(|(next, _)| next == count.kind))
    }

    pub(super) fn can_extend_count(&self) -> bool {
        !self.calls.is_empty() && self.calls.len() < MAX_GROUPED_CALLS && self.calls.iter().all(ToolCall::clean_activity)
    }

    /// One row between messages. A single call is just as inspectable as
    /// a group, even if its command or file name cannot fit on the row.
    fn activity_row(&self, width: usize) -> Line {
        let mut spans = vec![Span::dim("  ▸ ")];
        if let [call] = self.calls.as_slice() {
            match &call.kind {
                ToolKind::Command { command, .. } => spans.push(Span::dim(command_summary(command))),
                ToolKind::Explore(items) => match &items[0] {
                    Explored::Read { name } => {
                        spans.push(Span::dim("Read "));
                        spans.push(file_name(path_span(brief_path(name), name)));
                    }
                    Explored::List { path } => spans.push(Span::dim(format!("Listed {}", brief_path(path)))),
                    Explored::Search { query, .. } => {
                        let query = Line::from_text(super::strings::quoted(query)).truncated(COMPACT_TARGET_COLUMNS).plain();
                        let verb = if call.done.as_ref().is_some_and(|done| done.output.trim().is_empty()) {
                            "No matches for"
                        } else {
                            "Searched for"
                        };
                        spans.push(Span::dim(format!("{verb} {query}")));
                    }
                },
                _ => spans.push(Span::dim("Checked session history")),
            }
        } else {
            let n = self.calls.len();
            if self.calls.iter().all(|c| matches!(c.kind, ToolKind::Command { .. })) {
                spans.push(Span::dim(format!("Ran {n} commands")));
            } else {
                let label = format!("{n} tool calls");
                let full = format!("{label} · {}", activity_counts(&self.calls));
                spans.push(Span::dim(if super::ansi::str_width(&full) + 4 <= width { full } else { label }));
            }
        }
        let mut row = Line::new(spans).truncated(width);
        row.fill = true;
        row.keeps_lead = true;
        row
    }

    /// A failed or interrupted last call should not unfold a whole run of
    /// successes. It gets a separate row with its target and diagnostic.
    pub(super) fn take_separate_result(&mut self) -> Option<Self> {
        let (last, prior) = self.calls.split_last()?;
        if prior.is_empty() || last.clean_activity() || !prior.iter().all(ToolCall::clean_activity) {
            return None;
        }
        let separate = self.calls.pop().map(Self::new);
        self.invalidate_rows();
        separate
    }

    pub(super) fn turns_live_rows(&self, width: usize, elapsed: Duration, hangs: bool) -> Vec<Line> {
        if let Some(row) = self.counted_row(width, elapsed, hangs) {
            return vec![row];
        }
        if !self.calls.is_empty() && self.calls.iter().all(ToolCall::clean_activity) {
            let key = (width, "", super::theme::revision(), super::ground::current());
            return vec![super::turns::cached_row(&self.counted_row, key, None, || self.activity_row(width))];
        }
        // Reuse the group's row while the next call runs. Failures and
        // retries get a separate row when the group retires.
        let calls = match self.calls.split_last() {
            Some((last, prior)) if last.done.is_none() && prior.iter().all(ToolCall::clean_activity) => {
                std::slice::from_ref(last)
            }
            _ => &self.calls,
        };
        let mut rows = Vec::new();
        let glyphs = super::style::glyphs();
        for call in calls {
            if call.done.is_some() {
                let mut kept = call.kept.borrow_mut();
                let steps = kept.steps.get_or_insert_with(|| {
                    Self::call_steps(call).into_iter().map(|step| (step, super::turns::KeptRow::default())).collect()
                });
                for (step, cache) in steps {
                    let lead = if hangs || !rows.is_empty() { glyphs.result_rest } else { glyphs.result_first };
                    let key = (width, lead, super::theme::revision(), super::ground::current());
                    rows.push(super::turns::cached_row(cache, key, None, || super::turns::completed_row(step, lead, width)));
                }
            } else {
                self.push_running_rows(call, width, elapsed, &mut rows);
            }
            if call.done.is_none() && matches!(call.kind, ToolKind::Command { .. }) {
                call.update_preview();
            }
            if let Some(preview) = call.preview.borrow().as_deref() {
                preview.draw(&mut rows, glyphs.result_rest, width, call.done.is_none());
            }
        }
        rows
    }

    /// The group's rows as the window draws them: the rows that open in
    /// place where a group of commands has them, else its own rows with a
    /// link on the summary once every call is done.
    pub(super) fn turns_linked_rows(&self, width: usize, room: usize, elapsed: Duration, hangs: bool) -> Vec<Line> {
        if let Some(rows) = self.disclosure_rows(width, room, elapsed) {
            return rows;
        }
        let mut rows = self.turns_live_rows(width, elapsed, hangs);
        if !self.is_active() {
            self.link_summary(&mut rows);
        }
        rows
    }

    /// [`Self::turns_linked_rows`] for a group that goes into history.
    pub(super) fn committed_linked_rows(&self, width: usize, room: usize, hangs: bool) -> Vec<Line> {
        if let Some(rows) = self.discloses_when_done().then(|| self.disclosure_rows(width, room, Duration::ZERO)).flatten() {
            return rows;
        }
        let mut rows = self.turns_committed_rows(width, hangs);
        self.link_summary(&mut rows);
        rows
    }

    /// Compact edits have one cell each and retire as soon as the result
    /// arrives. Render the preview here once as it enters terminal history.
    pub(super) fn turns_committed_rows(&self, width: usize, hangs: bool) -> Vec<Line> {
        let mut rows = self.turns_live_rows(width, Duration::ZERO, hangs);
        let [call] = self.calls.as_slice() else { return rows };
        if let Some(done) = call.done.as_ref().filter(|done| done.ok) {
            if let Some(change) = done.change.as_ref() {
                let inner = width.saturating_sub(DIFF_INDENT).max(1);
                for line in super::diff::compact_preview(&change.view, inner) {
                    rows.push(line.prefixed(Span::raw(super::style::glyphs().result_rest)).truncated(width));
                }
            } else if matches!(call.kind, ToolKind::Advisor { .. }) {
                for line in Self::advisor_compact_preview(&done.output) {
                    rows.push(
                        Line::new(vec![
                            Span::dim(super::style::glyphs().result_rest),
                            Span::dim(line),
                        ])
                        .truncated(width),
                    );
                }
            }
        }
        rows
    }

    fn push_running_rows(&self, call: &ToolCall, width: usize, elapsed: Duration, rows: &mut Vec<Line>) {
        use super::turns::{cached_row, running_step_row, StepKind};
        let spinner = self.row_glyph(call, elapsed);
        let key = (width, "", super::theme::revision(), super::ground::current());
        let count = match &call.kind { ToolKind::Explore(items) => items.len(), _ => 1 };
        let mut kept = call.kept.borrow_mut();
        kept.running.resize_with(count, super::turns::KeptRow::default);
        for (at, cache) in kept.running.iter().enumerate() {
            rows.push(cached_row(cache, key, Some(&spinner), || {
                let (verb, target, kind) = match &call.kind {
                    ToolKind::Command { command, .. } => {
                        let first = command.lines().next().unwrap_or_default();
                        if first.contains(['/', '=']) || first.contains(":\\") || first.starts_with("\\\\")
                            || super::ansi::str_width(first) > COMPACT_TARGET_COLUMNS {
                            ("Running command", Span::raw(""), StepKind::Run)
                        } else {
                            let (target, note) = turns_command_target(command);
                            if note.is_some() {
                                return running_step_row(spinner.clone(), super::strings::TOOL_RUN, &Span::raw(target), StepKind::Run, note.as_deref(), width);
                            }
                            (super::strings::TOOL_RUN, Span::raw(target), StepKind::Run)
                        }
                    }
                    ToolKind::Explore(items) => {
                        let (verb, target) = compact_target(&items[at]);
                        (verb, target, explored_kind(&items[at]))
                    }
                    ToolKind::Edit { path, .. } => (super::strings::TOOL_EDIT, path_span(brief_path(path), path), StepKind::Edit),
                    ToolKind::WebSearch { detail } => (super::strings::TOOL_SEARCH, Span::raw(plain_text(&web_search_target(detail))), StepKind::Search),
                    ToolKind::WebFetch { url } => (super::strings::TOOL_FETCH, Span::raw(super::strings::address_shown(url)), StepKind::Fetch),
                    ToolKind::Call { name, .. } if name == "session_recall" => ("Checking session history", Span::raw(""), StepKind::Other),
                    ToolKind::Call { name, detail } => return running_step_row(spinner.clone(), &super::strings::mcp_name_shown(name), &Span::raw(detail), StepKind::Other, None, width),
                    ToolKind::Advisor { model } => {
                        let verb = core_types::tool_names::ADVISOR;
                        let model = model.as_deref().unwrap_or_default();
                        let room = super::turns::running_step_note_room(&spinner, verb, model, width);
                        let note = (room > 0).then(|| Line::from_text(super::strings::ADVISOR_READING).truncated(room).plain());
                        return running_step_row(spinner.clone(), verb, &Span::raw(model), StepKind::Advisor, note.as_deref(), width);
                    }
                    ToolKind::Spawn { .. } | ToolKind::Plan(_) | ToolKind::AgentResult { .. } => unreachable!("specialized cell"),
                };
                let prior = &self.calls[..self.calls.len() - 1];
                let note = (!prior.is_empty() && prior.iter().all(ToolCall::clean_activity))
                    .then(|| activity_counts(prior));
                running_step_row(spinner.clone(), verb, &target, kind, note.as_deref(), width)
            }));
        }
    }

    fn exploration_count(&self) -> Option<&ExplorationCount> {
        self.count.get_or_init(|| {
            let (kind, _) = self.calls.first()?.counted_at_start?;
            let mut count = ExplorationCount { kind, total: 0, succeeded: 0, retried: 0, first_failure: None, running: None };
            for (at, call) in self.calls.iter().enumerate() {
                let (next, items) = call.counted_at_start?;
                if next != kind { return None; }
                count.total += items;
                count.retried += usize::from(call.retried);
                match &call.done {
                    Some(outcome) if outcome.ok => count.succeeded += items,
                    Some(_) => { count.first_failure.get_or_insert(at); }
                    None => { count.running.get_or_insert(at); }
                }
            }
            Some(count)
        }).as_ref()
    }

    fn counted_row(&self, width: usize, elapsed: Duration, hangs: bool) -> Option<Line> {
        const CAUSE_SEPARATOR: &str = ": ";
        let count = self.exploration_count().filter(|count| count.total > 1)?;
        let glyphs = super::style::glyphs();
        let lead = if hangs { glyphs.result_rest } else { glyphs.result_first };
        let spinner = count.running.map(|at| self.row_glyph(&self.calls[at], elapsed));
        let key = (width, lead, super::theme::revision(), super::ground::current());
        Some(super::turns::cached_row(&self.counted_row, key, spinner.as_ref(), || {
            let (verb, unit) = match count.kind {
                super::turns::StepKind::Read => (super::strings::TOOL_READ, super::strings::COUNTED_FILES),
                _ => (super::strings::TOOL_SEARCH, super::strings::COUNTED_PATTERNS),
            };
            let mut spans = match spinner.as_ref() {
                Some(spinner) => super::turns::marked_lead(spinner.clone()),
                None if count.first_failure.is_none() && count.retried == 0 => vec![Span::dim("  ▸ ")],
                None => super::turns::completed_lead(lead, count.first_failure.is_none()),
            };
            spans.push(if spinner.is_some() { super::turns::live_verb(verb) } else { Span::dim(verb) });
            if let Some(failed) = count.first_failure.map(|at| &self.calls[at]) {
                if let Some(step) = Self::call_steps(failed).first() {
                    let outcome = step.failure.as_deref().unwrap_or(super::strings::TOOL_FAILED_RESULT);
                    let progress = Span::dim(format!(" {} of {} · ", count.succeeded, count.total));
                    let mut room = width.saturating_sub(spans.iter().map(Span::width).sum());
                    let status = super::ansi::str_width(outcome);
                    let progress = if room >= progress.width() + status { progress } else { Span::raw(" ") };
                    room = room.saturating_sub(progress.width());
                    spans.push(progress);
                    // Never spend part of the verdict on a filename or an ellipsis.
                    let available = room.saturating_sub(CAUSE_SEPARATOR.len());
                    let target_room = step.target.width().min(available / 2).min(available.saturating_sub(status));
                    if target_room > 0 {
                        let target = Line::new(vec![file_name(step.target.clone())]).truncated(target_room);
                        room -= target.width() + CAUSE_SEPARATOR.len();
                        spans.extend(target.spans);
                        spans.push(Span::dim(CAUSE_SEPARATOR));
                    }
                    spans.push(Span::new(outcome, step.failure_style()));
                    if let Some(why) = step.error.as_deref().filter(|why| *why != outcome && room > status + super::turns::RESULT_GAP.len()) {
                        spans.push(Span::new(format!("{}{why}", super::turns::RESULT_GAP), step.failure_style()));
                    }
                }
            } else {
                spans.push(Span::dim(format!(" {} {unit}", count.total)));
            }
            if count.retried > 0 {
                spans.push(Span::dim(format!(" · {} {}", count.retried, super::strings::TOOL_RETRIED_RESULT)));
            }
            if count.kind == super::turns::StepKind::Read && count.first_failure.is_none() {
                let mut room = width.saturating_sub(spans.iter().map(Span::width).sum());
                let mut gap = super::turns::RESULT_GAP;
                'files: for call in self.calls.iter().take(3) {
                    let ToolKind::Explore(items) = &call.kind else { break };
                    for item in items {
                        let Explored::Read { name } = item else { break 'files };
                        let shown = brief_path(name);
                        let needed = super::ansi::str_width(gap) + super::ansi::str_width(&shown);
                        if needed > room { break 'files; }
                        spans.push(Span::dim(gap));
                        spans.push(file_name(path_span(shown, name)));
                        room -= needed;
                        gap = " · ";
                    }
                }
            }
            let mut row = Line::new(spans).truncated(width);
            row.fill = true;
            row.keeps_lead = true;
            row
        }))
    }

    fn call_steps(call: &ToolCall) -> Vec<super::turns::Step> {
        use super::strings::{TOOL_CREATE, TOOL_DELETE, TOOL_EDIT, TOOL_FETCH, TOOL_RUN, TOOL_SEARCH, TOOL_SPAWN};
        use super::turns::{Step, StepKind};
        let Some(done) = call.done.as_ref() else {
            return Vec::new();
        };
        let outcome_kind = done.kind();
        let failure = (!done.ok)
            .then(|| failure_result(done).iter().map(|span| span.text.as_str()).collect::<String>());
        let error = first_failure_reason(done, &call.kind);
        let step = |kind: StepKind, verb: &str, target: Span| Step {
            kind,
            verb: verb.to_string(),
            target,
            change: None,
            exit_code: done.exit_code,
            ok: done.ok,
            declined: done.declined,
            outcome: Some(outcome_kind),
            retried: call.retried,
            failure: failure.clone(),
            error: error.clone(),
            result: None,
            took: call.took,
        };
        let with_result = |mut s: Step, result: Vec<Span>| {
            s.result = (done.ok && !result.is_empty()).then(|| plain_text(&result));
            s
        };
        match &call.kind {
            ToolKind::Command { command, .. } => {
                let (target, _) = turns_command_target(command);
                vec![with_result(step(StepKind::Run, TOOL_RUN, Span::raw(target)), command_result(done))]
            }
            ToolKind::Explore(items) => items
                .iter()
                .map(|item| {
                    let (verb, target) = compact_target(item);
                    let row = step(explored_kind(item), verb, target);
                    with_result(row, explored_result(item, done))
                })
                .collect(),
            ToolKind::Edit { path, .. } => {
                let change = done.change.as_ref().filter(|_| done.ok);
                let verb = change.map_or(TOOL_EDIT, |c| match c.verb {
                    "Added" => TOOL_CREATE,
                    "Deleted" => TOOL_DELETE,
                    _ => TOOL_EDIT,
                });
                let mut target = change.map_or_else(|| brief_path(path), |c| brief_path(&c.display_path()));
                if let Some(line) = change.and_then(|change| super::diff::first_change(&change.view)) {
                    target.push(':');
                    target.push_str(&line.to_string());
                }
                let file = change.map_or(path.as_str(), |change| change.path.as_str());
                let mut edit = step(StepKind::Edit, verb, path_span(target, file));
                edit.change = change.map(|c| (c.added, c.removed));
                vec![edit]
            }
            ToolKind::Plan(_) => vec![step(StepKind::Other, super::strings::STEP_PLAN, Span::raw(""))],
            ToolKind::WebSearch { detail } => {
                let target = plain_text(&web_search_target(detail));
                vec![with_result(step(StepKind::Search, TOOL_SEARCH, Span::raw(target)), web_result(done))]
            }
            ToolKind::WebFetch { url } => {
                let target = Span::raw(super::strings::address_shown(url));
                vec![with_result(step(StepKind::Fetch, TOOL_FETCH, target), web_result(done))]
            }
            ToolKind::Spawn { label, sidekick, .. } => {
                let target = match sidekick {
                    Some(sidekick) => format!(
                        "{label}{}{}",
                        core_types::helper_run::FACT_SEPARATOR,
                        super::strings::sidekick(&sidekick.model, sidekick.effort.as_deref()),
                    ),
                    None => label.clone(),
                };
                vec![step(StepKind::Other, TOOL_SPAWN, Span::raw(target))]
            }
            ToolKind::AgentResult { label, .. } => {
                vec![step(StepKind::Other, super::strings::STEP_AGENT, Span::raw(label))]
            }
            ToolKind::Call { name, detail } => {
                vec![step(StepKind::Other, &super::strings::mcp_name_shown(name), Span::raw(detail))]
            }
            ToolKind::Advisor { model } => {
                let mut advisor = step(
                    StepKind::Advisor,
                    core_types::tool_names::ADVISOR,
                    Span::raw(model.as_deref().unwrap_or_default()),
                );
                if done.ok {
                    advisor.result = Self::advisor_step_summary(done);
                }
                vec![advisor]
            }
        }
    }

    /// 가장 오래 도는 호출의 시작 시각 — 활동 표시가 이걸 훑는다.
    fn active_started(&self) -> Option<Instant> {
        self.calls
            .iter()
            .find(|call| call.done.is_none())
            .map(|call| call.started)
    }

    /// 이 종류가 이 셀에 붙을 수 있는가 — codex `ExecCell::add_call` 의 판정.
    /// 탐색은 탐색 뒤에 이어지고(`continues_exploration`), 그 밖의 명령은
    /// `continues_compact_group` 을 통과해야 이어진다. 실패한 호출이 있거나
    /// 상한을 넘겼으면 도는 중이 아닐 때 닫는다.
    ///
    /// # 원본과 다른 한 곳 — 아직 안 끝난 앞 호출
    ///
    /// codex 의 `continues_compact_group` 은 앞의 호출이 **전부 성공으로
    /// 끝났을 것**을 요구한다(`duration.is_some() && exit_code == 0`). codex 는
    /// exec 이 한 번에 하나만 돌기 때문에 그래도 된다 — `exec_begin` 다음은
    /// 언제나 그 호출의 `exec_end` 다.
    ///
    /// zo 의 런타임은 다르다. 한 assistant 메시지가 낸 도구 호출을 **먼저 전부
    /// announce** 하고 그 뒤에 결과를 하나씩 준다. 원본 규칙을 그대로 쓰면 두
    /// 번째 announce 가 아직 도는 첫 셀을 실패로 닫아 버린다 — PTY 실측에서
    /// `• Ran ls -la` + `└ (no output)` 가 먼저 떨어지고 뒤늦게 온 결과가
    /// `• Called bash(ls -la)` 라는 고아 셀로 또 나왔다. 그래서 여기서는
    /// "끝났고 성공" 대신 **"실패하지 않았다"** 로 읽는다.
    #[must_use]
    pub fn accepts(&self, kind: &ToolKind) -> bool {
        if self.calls.is_empty() {
            return false;
        }
        if kind.is_edit() || self.is_editing() {
            return kind.is_edit()
                && self.is_editing()
                && self.calls.len() < MAX_GROUPED_CALLS
                && !self.calls.iter().any(ToolCall::failed);
        }
        // A parallel delegation announces its helpers back to back. They share
        // one cell so all of their live rows stay on screen at once — the
        // viewport has a single active slot, and a second cell would evict the
        // first (and close its still-running helper as failed).
        if kind.is_spawn() || self.is_spawning() {
            return kind.is_spawn() && self.is_spawning() && self.calls.len() < MAX_GROUPED_CALLS;
        }
        if !kind.groupable() {
            return false;
        }
        if !self.calls.iter().all(|call| call.kind.groupable()) {
            return false;
        }
        let active = self.is_active();
        if self.calls.len() >= MAX_GROUPED_CALLS && !active {
            return false;
        }
        if self.calls.iter().any(ToolCall::failed) && !active {
            return false;
        }
        let continues_exploration = kind.is_explore()
            && (self.is_exploring()
                || self
                    .calls
                    .last()
                    .is_some_and(|call| call.done.is_none() && call.kind.is_explore()));
        let continues_compact_group = !self.calls.iter().any(ToolCall::failed);
        continues_exploration || continues_compact_group
    }

    /// Keep the report file each running helper writes, keyed by the
    /// `tool_use` id of its spawn call (t-69472). A file stays once named: the
    /// helper leaves the live rows when it finishes, and its finished cell
    /// names what it wrote.
    pub(super) fn set_spawn_reports(&mut self, reports: &[(String, String)]) {
        for call in &mut self.calls {
            if call.done.is_some() {
                continue;
            }
            let ToolKind::Spawn { reports: kept, .. } = &mut call.kind else {
                continue;
            };
            for (_, report) in reports.iter().filter(|(id, _)| *id == call.id) {
                if !kept.contains(report) {
                    kept.push(report.clone());
                }
            }
        }
    }

    /// Keep the helper model each running call's helper runs on, when it is
    /// the session's (`rows`: the `tool_use` id, then the model and effort).
    pub(super) fn set_spawn_sidekicks(&mut self, rows: &[(String, Sidekick)]) {
        for call in &mut self.calls {
            if call.done.is_some() {
                continue;
            }
            let ToolKind::Spawn { sidekick, .. } = &mut call.kind else {
                continue;
            };
            if let Some((_, found)) = rows.iter().find(|(id, _)| *id == call.id) {
                if sidekick.as_ref() != Some(found) {
                    *sidekick = Some(found.clone());
                }
            }
        }
    }

    /// The session's helper model the call `id` ran on, when it did.
    pub(super) fn spawn_sidekick(&self, id: &str) -> Option<&Sidekick> {
        self.calls.iter().find(|call| call.id == id).and_then(|call| match &call.kind {
            ToolKind::Spawn { sidekick, .. } => sidekick.as_ref(),
            _ => None,
        })
    }

    /// Install the newest live rows, keyed by the `tool_use` id each helper
    /// stamped on its own manifest. A call whose helper is not in `rows` loses
    /// its row rather than keeping a stale one.
    ///
    /// Returns whether anything changed, so a caller can skip a repaint.
    pub(super) fn set_spawn_progress(&mut self, rows: &[(String, String)]) -> bool {
        let mut changed = false;
        for call in &mut self.calls {
            if call.done.is_some() {
                continue;
            }
            let ToolKind::Spawn { progress, .. } = &mut call.kind else {
                continue;
            };
            let next: Vec<String> = rows
                .iter()
                .filter(|(id, _)| *id == call.id)
                .map(|(_, row)| row.clone())
                .collect();
            // Compare before allocating: an unchanged helper is the ordinary
            // case, once a second, for as long as it runs.
            if *progress != next {
                *progress = next;
                changed = true;
            }
        }
        changed
    }

    fn invalidate_rows(&mut self) {
        self.diff_cache.get_mut().clear();
        *self.counted_row.get_mut() = None;
        let _ = self.count.take();
    }

    pub fn push(&mut self, call: ToolCall) {
        self.adopt(call);
        self.invalidate_rows();
    }

    /// 결과를 붙인다. 그 id 의 호출이 없으면 거짓 — codex 도
    /// `complete_call` 의 거짓을 "라우팅 불일치" 신호로 쓴다.
    pub fn complete(&mut self, id: &str, outcome: Outcome) -> bool {
        self.complete_as(id, outcome, None, false).is_some()
    }

    /// Remove a completed transient call after its transcript entry is stored.
    pub fn discard(&mut self, id: &str) -> bool {
        let Some(index) = self.calls.iter().position(|call| call.id == id) else {
            return false;
        };
        let gone = self.calls.remove(index);
        self.opened.forget(gone.slot);
        self.invalidate_rows();
        true
    }

    /// Complete the newest announcement and preserve its effective kind and retry outcome.
    pub(super) fn complete_as(&mut self, id: &str, outcome: Outcome, kind: Option<ToolKind>, retried: bool) -> Option<&mut ToolCall> {
        let at = self.calls.iter().rposition(|call| call.id == id)?;
        self.invalidate_rows();
        let call = &mut self.calls[at];
        call.complete(outcome, kind, retried);
        Some(call)
    }

    /// 아직 안 끝난 호출을 실패로 닫는다(턴 취소·패닉) — codex `mark_failed`.
    /// Returns each closed call's `(id, kind)` so callers can tally them honestly.
    ///
    /// The closed call carries its reason as its output, so its ✘ row says
    /// why ([`super::strings::TOOL_CALL_INTERRUPTED`]) instead of standing as
    /// a bare failure the tool never reported. This is the ONLY road to a
    /// failed call without an error result, and a running cell is never
    /// retired by another announce (the app's live-slot rule), so a
    /// result with `is_error: false` is never drawn as a failure (t-3063).
    pub(super) fn mark_failed_calls(&mut self) -> Vec<(String, ToolKind)> {
        let mut interrupted = Vec::new();
        for call in &mut self.calls {
            if call.done.is_none() {
                interrupted.push((call.id.clone(), call.kind.clone()));
                call.done = Some(Outcome::interrupted());
            }
        }
        if !interrupted.is_empty() {
            self.invalidate_rows();
        }
        interrupted
    }

    /// 이 셀을 지금 히스토리로 넘겨야 하는가 — codex `ExecCell::should_flush`.
    /// 전부 성공으로 끝난 묶음은 **넘기지 않는다**. 다음 명령이 와서
    /// `Ran N commands` 로 접힐 수 있게 열어 두는 것이 그 규칙의 목적이다.
    #[must_use]
    pub fn should_flush(&self) -> bool {
        if self.calls.is_empty() {
            return false;
        }
        let active = self.is_active();
        if self.calls.iter().any(ToolCall::failed) {
            return !active;
        }
        if self.calls.len() >= MAX_GROUPED_CALLS {
            return !active;
        }
        if self.calls.iter().all(ToolCall::succeeded) {
            return false;
        }
        !self.is_exploring() && !active
    }

    /// 이 셀의 줄들. 뷰포트의 활성 칸과 히스토리 셀이 같은 함수를 쓴다 —
    /// 도는 중이면 활동 표시와 `-ing` 낱말이, 끝났으면 결과 불릿과 `-ed`
    /// 낱말이 나온다(codex `HistoryCell for ExecCell::display_lines`).
    #[must_use]
    pub fn lines(&self, width: usize, elapsed: Duration) -> Vec<Line> {
        self.calls
            .iter()
            .flat_map(|call| self.call_lines(call, width, elapsed))
            .collect()
    }

    fn call_lines(
        &self,
        call: &ToolCall,
        width: usize,
        elapsed: Duration,
    ) -> Vec<Line> {
        match &call.kind {
            ToolKind::Command {
                command,
                background,
            } => self.command_row(call, command, *background, width, elapsed),
            ToolKind::Explore(items) => items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    let (verb, target) = explored_target(item);
                    // An explore call with several items reports once, on its first row.
                    let result = call
                        .done
                        .as_ref()
                        .filter(|_| index == 0)
                        .map(|done| explored_result(item, done))
                        .unwrap_or_default();
                    tool_row(self.row_glyph(call, elapsed), verb, target, result, width)
                })
                .collect(),
            ToolKind::Edit { path, .. } => self.edit_row(call, path, width, elapsed),
            ToolKind::Plan(items) => super::cells::plan_update_cell(items, width),
            ToolKind::WebSearch { detail } => {
                self.web_search_lines(call, detail, width, elapsed)
            }
            ToolKind::WebFetch { url } => self.web_fetch_lines(call, url, width, elapsed),
            ToolKind::Spawn {
                label,
                role,
                request,
                prompt,
                progress,
                reports,
                sidekick,
            } => self.spawn_lines(
                call,
                &SpawnCell {
                    label,
                    role: role.as_deref(),
                    request: request.as_deref(),
                    prompt,
                    progress,
                    report: match reports.as_slice() {
                        [report] => Some(report.as_str()),
                        _ => None,
                    },
                    sidekick: sidekick.as_ref(),
                },
                width,
                elapsed,
            ),
            ToolKind::AgentResult { label, summary } => {
                Self::agent_result_lines(call, label, summary.as_deref(), width)
            }
            ToolKind::Call { name, detail } => {
                self.mcp_lines(call, name, detail, width, elapsed)
            }
            ToolKind::Advisor { model } => self.advisor_lines(call, model.as_deref(), width, elapsed),
        }
    }

    fn cached_diff_lines(&self, id: &str, view: &DiffView, width: usize) -> Vec<Line> {
        {
            let cache = self.diff_cache.borrow();
            let hit = cache
                .iter()
                .find(|(cached, cached_width, _)| cached == id && *cached_width == width);
            if let Some((_, _, lines)) = hit {
                return lines.clone();
            }
        }
        let lines = super::diff::hunk_lines(view, width);
        let mut cache = self.diff_cache.borrow_mut();
        cache.retain(|(cached, _, _)| cached != id);
        cache.push((id.to_string(), width, lines.clone()));
        lines
    }

    /// `✓ Run <cmd>      3 lines` and the output under it; while the
    /// command runs, the tail of what it has printed so far. What a finished
    /// command's row cannot show hangs under it within the output's budget
    /// ([`command_text_rows`]).
    fn command_row(
        &self,
        call: &ToolCall,
        command: &str,
        background: bool,
        width: usize,
        elapsed: Duration,
    ) -> Vec<Line> {
        let mut result = call.done.as_ref().map(command_result).unwrap_or_default();
        // How long a command took, once that is a second or more:
        // `3.0s · 10 lines`.
        if let Some(took) = call.took.filter(|took| took.as_secs() > 0) {
            let seconds = format!("{:.1}s", took.as_secs_f32());
            result.insert(0, Span::dim(if result.is_empty() { seconds } else { format!("{seconds} · ") }));
        }
        let marker =
            background.then(|| Span::dim(format!(" {}", super::strings::COMMAND_BACKGROUND)));
        let (mut target, rest) = if call.done.is_some() {
            let lines = super::highlight::highlight_command_to_lines(command)
                .unwrap_or_else(|| command.lines().map(Line::from_text).collect());
            let budget = target_budget(super::strings::TOOL_RUN, &result, width)
                .saturating_sub(marker.as_ref().map_or(0, Span::width));
            split_target(lines, budget)
        } else {
            let first = command.lines().next().unwrap_or_default();
            let target = super::highlight::highlight_command_to_lines(first)
                .and_then(|lines| lines.into_iter().next())
                .map_or_else(|| vec![Span::raw(first.to_string())], |line| line.spans);
            (target, Vec::new())
        };
        target.extend(marker);
        let mut out = vec![tool_row(
            self.row_glyph(call, elapsed),
            super::strings::TOOL_RUN,
            target,
            result,
            width,
        )];
        out.extend(command_text_rows(hung(&rest, width)));
        match call.done.as_ref() {
            Some(done) => out.extend(output_block(&done.output, width)),
            None => out.extend(live_tail(&call.id, width)),
        }
        out
    }

    /// `✓ Edit <path>      +A -B` and the change's diff hung under it.
    fn edit_row(&self, call: &ToolCall, path: &str, width: usize, elapsed: Duration) -> Vec<Line> {
        let done = call.done.as_ref();
        let change = done.filter(|done| done.ok).and_then(|done| done.change.as_ref());
        let verb = change.map_or(super::strings::TOOL_EDIT, |change| match change.verb {
            "Added" => super::strings::TOOL_CREATE,
            "Deleted" => super::strings::TOOL_DELETE,
            _ => super::strings::TOOL_EDIT,
        });
        let target = change.map_or_else(|| shown_path(path), Change::display_path);
        let target = file_name(path_span(target, path));
        let result = match (done, change) {
            (Some(done), _) if !done.ok => failure_result(done),
            (_, Some(change)) => change_count_spans(change.added, change.removed).into(),
            _ => Vec::new(),
        };
        let mut out = vec![tool_row(self.row_glyph(call, elapsed), verb, vec![target], result, width)];
        if let Some(done) = done.filter(|done| !done.ok && !done.output.is_empty()) {
            let (first, rest) = done.output.split_once('\n').unwrap_or((done.output.as_str(), ""));
            let mut reason = failure_reason(first, path);
            if !rest.is_empty() {
                reason = format!("{reason}\n{rest}");
            }
            out.extend(output_block(&reason, width));
        }
        if let Some(change) = change {
            let drawn = self.cached_diff_lines(
                &call.id,
                &change.view,
                width.saturating_sub(DIFF_INDENT).max(1),
            );
            // The diff hangs under its row as every result does: the hung
            // mark (`  ⎿ `) on its first row, blank columns of the same width
            // on the rest.
            out.extend(change_body(change, drawn).into_iter().enumerate().map(|(index, mut line)| {
                let lead = if index == 0 {
                    Span::dim(super::style::glyphs().result_first)
                } else {
                    Span::raw(" ".repeat(DIFF_INDENT))
                };
                line.spans.insert(0, lead);
                line
            }));
        }
        out
    }

    /// A running call's spinner frame, or how its call ended.
    fn row_glyph(&self, call: &ToolCall, elapsed: Duration) -> Span {
        let look = super::style::current();
        let glyphs = super::style::glyphs();
        match call.done.as_ref() {
            None => {
                // A still working line (`reduceMotion`) shows the spinner's
                // first frame and keeps it.
                let frame = if look.reduce_motion {
                    0
                } else {
                    let ticks = elapsed.max(self.age(call)).as_millis() / SPINNER_FRAME_MILLIS;
                    usize::try_from(ticks).unwrap_or_default() % SPINNER_FRAMES.len()
                };
                Span::new(SPINNER_FRAMES[frame], Style::new().fg(palette::TOOL_LABEL))
            }
            Some(done) => match done.kind() {
                // Not a failure, and not a 0 either: a search that found nothing (t-169195).
                ToolOutcomeKind::Succeeded if done.exit_code.is_some_and(|code| code != 0) => Span::dim(glyphs.tool_done),
                ToolOutcomeKind::Succeeded => {
                    Span::new(glyphs.tool_done, Style::new().fg(palette::TOOL_OK).bold())
                }
                ToolOutcomeKind::NotRun if done.declined => Span::dim(glyphs.tool_failed),
                ToolOutcomeKind::NotRun | ToolOutcomeKind::Interrupted => {
                    Span::new(glyphs.tool_failed, Style::new().fg(palette::NOTICE_WARN).bold())
                }
                ToolOutcomeKind::Failed => Span::new(glyphs.tool_failed, Style::new().fg(palette::TOOL_FAIL).bold()),
            },
        }
    }

    /// `✓ <server> · <tool>(<args>)` and what the call returned under it; an
    /// empty result adds no row.
    fn mcp_lines(
        &self,
        call: &ToolCall,
        name: &str,
        detail: &str,
        width: usize,
        elapsed: Duration,
    ) -> Vec<Line> {
        // The tool is the row's verb (`almanac · read_webpage`), its argument
        // the target; a call with no argument is its verb alone.
        let target = if detail.is_empty() { Vec::new() } else { vec![Span::dim(detail.to_string())] };
        let result = call.done.as_ref().filter(|done| !done.ok).map(failure_result).unwrap_or_default();
        let shown = super::strings::mcp_name_shown(name);
        let mut out = self.uncut_row(call, &shown, target, result, width, elapsed);
        if let Some(done) = call.done.as_ref() {
            let said = mcp_envelope_text(&done.output);
            let output = said.as_deref().unwrap_or(&done.output);
            if !output.is_empty() {
                out.extend(output_block(output, width));
            }
        }
        out
    }

    /// `Advisor(<model> <effort>)`: the advisor model in the text's own color;
    /// while it runs, quiet, that it is reading the conversation; once done,
    /// its advice under it (v2 PR 5).
    fn advisor_lines(&self, call: &ToolCall, model: Option<&str>, width: usize, elapsed: Duration) -> Vec<Line> {
        let target = model.map(|model| vec![Span::raw(model.to_string())]).unwrap_or_default();
        let result = match call.done.as_ref() {
            // The model first: on a narrow pane the words that say it reads
            // give way before it does (review t-147804, 15).
            None => {
                let called = model.map_or(0, |model| super::ansi::str_width(model) + CALL_CLOSE.len());
                let room = target_budget(core_types::tool_names::ADVISOR, &[], width).saturating_sub(called + 1);
                Line::new(vec![Span::dim(super::strings::ADVISOR_READING)]).truncated(room).spans
            }
            Some(done) if !done.ok => failure_result(done),
            Some(done) => Self::advisor_step_summary(done).map(Span::dim).into_iter().collect(),
        };
        let mut out = self.uncut_row(call, core_types::tool_names::ADVISOR, target, result, width, elapsed);
        if let Some(done) = call.done.as_ref() {
            let body = if done.ok { Self::advisor_body_without_header(&done.output) } else { &done.output };
            if !body.is_empty() {
                out.extend(output_block(body, width));
            }
        }
        out
    }

    fn advisor_header_prefix_matches(line: &str) -> bool {
        let head = line.split_once(FACT_SEPARATOR).map_or(line, |(head, _)| head);
        let mut words = head.split_whitespace();
        if words.next() != Some(super::strings::ROLE_ADVISOR) {
            return false;
        }
        let _ = words.next();
        words.next().is_none_or(|effort| crate::effort::Effort::from_token(effort).is_some()) && words.next().is_none()
    }

    fn advisor_body_without_header(output: &str) -> &str {
        let (header, mut body) = output.split_once('\n').unwrap_or((output, ""));
        let header = header.trim_end();
        if !Self::advisor_header_prefix_matches(header)
            || (!header.contains(FACT_SEPARATOR) && body.lines().next().is_none_or(|line| !line.trim().is_empty()))
        {
            return output;
        }
        while let Some((line, rest)) = body.split_once('\n') {
            if !line.trim().is_empty() {
                break;
            }
            body = rest;
        }
        if body.trim().is_empty() { "" } else { body }
    }

    fn advisor_step_summary(done: &Outcome) -> Option<String> {
        let first = done.output.lines().next()?;
        if !Self::advisor_header_prefix_matches(first) {
            return None;
        }
        let (_, stats) = first.split_once(FACT_SEPARATOR)?;
        let stats = stats.trim();
        (!stats.is_empty()).then(|| stats.to_string())
    }

    fn advisor_compact_preview(output: &str) -> Vec<String> {
        Self::advisor_body_without_header(output).lines()
            .map(str::trim)
            .filter(|line| !line.starts_with("```") && !line.starts_with("~~~") && !is_preview_rule(line))
            .map(super::thinking::clean)
            .filter(|line| !line.is_empty())
            .take(ADVISOR_COMPACT_PREVIEW_LINES)
            .collect()
    }

    /// `✓ Search <query> on the web` — a file search's row, with the web
    /// where a file search names its path.
    fn web_search_lines(
        &self,
        call: &ToolCall,
        detail: &str,
        width: usize,
        elapsed: Duration,
    ) -> Vec<Line> {
        let target = web_search_target(detail);
        let result = call.done.as_ref().filter(|done| !done.ok).map(failure_result).unwrap_or_default();
        self.uncut_row(call, super::strings::TOOL_SEARCH, target, result, width, elapsed)
    }

    /// `✓ Fetch <address>` — the address without its scheme.
    fn web_fetch_lines(&self, call: &ToolCall, url: &str, width: usize, elapsed: Duration) -> Vec<Line> {
        let target = vec![Span::raw(super::strings::address_shown(url).to_string())];
        let result = call.done.as_ref().filter(|done| !done.ok).map(failure_result).unwrap_or_default();
        self.uncut_row(call, super::strings::TOOL_FETCH, target, result, width, elapsed)
    }

    /// Collab spawn — codex `multi_agents.rs::spawn_end`, plus Claude Code's
    /// live task row while the helper is still working.
    ///
    /// The `Agent` tool is synchronous, so this cell is what the person looks
    /// at for as long as the helper runs. An empty cell for those minutes is
    /// exactly the "is anything happening?" question the row answers.
    fn spawn_lines(
        &self,
        call: &ToolCall,
        spawn: &SpawnCell<'_>,
        width: usize,
        elapsed: Duration,
    ) -> Vec<Line> {
        let mut target = vec![Span::new(
            spawn.label.to_string(),
            Style::new().fg(Color::CYAN).bold(),
        )];
        if let Some(role) = spawn.role {
            target.push(Span::dim(" "));
            target.push(Span::raw(format!("[{role}]")));
        }
        if let Some(request) = spawn.request {
            target.push(Span::dim(" "));
            target.push(Span::new(
                format!("({request})"),
                Style::new().fg(Color::MAGENTA),
            ));
        }
        // Who implements, in words and place only, right behind the call: the
        // role quiet, the model in the text's own color (v2 PR 3, PLAN 4).
        let mut after = Vec::new();
        if let Some(sidekick) = spawn.sidekick {
            after.push(Span::dim(format!("{}{} ", core_types::helper_run::FACT_SEPARATOR, super::strings::ROLE_SIDEKICK)));
            after.push(Span::raw(super::strings::model_with_effort(&sidekick.model, sidekick.effort.as_deref())));
        }
        let result = match call.done.as_ref() {
            // A policy verdict is not a failure: the dispatch said why it did
            // not run (`ToolResultBody::Declined`), and a person reading
            // "failed" here looked for a fault that was not there
            // (2026-09-15, "이것도 오류인거같은데"). The row says that why in
            // its own first words, cut to half the row, not a line of ours
            // (v2 PR 3, H6); the whole of it hangs below. Cleaned as every
            // word a row takes from outside (review t-147804, 12).
            Some(done) if done.declined => {
                let why = sanitize(done.output.lines().next().unwrap_or_default(), super::strings::TOOL_DECLINED_RESULT);
                Line::new(vec![Span::dim(why)]).truncated(width / 2).spans
            }
            Some(done) if !done.ok => failure_result(done),
            _ => Vec::new(),
        };

        let mut out =
            self.uncut_row_after(call, super::strings::TOOL_SPAWN, (target, after), result, width, elapsed);
        // While it runs, the live row owns the `└` slot; the prompt is what
        // the finished cell keeps, and the two never both need saying.
        if call.done.is_none() {
            if !spawn.progress.is_empty() {
                let slice: Vec<&str> = spawn
                    .progress
                    .iter()
                    .rev()
                    .take(OUTPUT_MAX_ROWS)
                    .map(String::as_str)
                    .collect();
                let count = slice.len();
                let rows: Vec<Line> = slice
                    .into_iter()
                    .rev()
                    .enumerate()
                    // One row each, cut at the edge: a row grown by a
                    // ledger worker's stop does not fold the cell taller
                    // (review t-147804, 15).
                    .map(|(idx, row)| {
                        let text = if count > 1 {
                            let branch = if idx + 1 == count { "└─ " } else { "├─ " };
                            format!("{branch}{row}")
                        } else {
                            row.to_string()
                        };
                        Line::from_text(text).truncated(width.saturating_sub(live_row_indent()))
                    })
                    .collect();
                out.extend(prefixed(&rows, width, &Prefix::tool_output(), true));
            }
        } else if let Some(done) = call.done.as_ref().filter(|done| !done.ok) {
            out.extend(output_block(&done.output, width));
        } else if let Some(preview) = call.done.as_ref().and_then(|done| completed_preview(&done.output)) {
            // The helper answered in this call: codex's `Completed - <message>`
            // row (`multi_agents.rs::status_summary_spans`) takes the slot, and
            // the file its whole report is in follows it (t-69472).
            out.extend(completed_body(preview, spawn.report, width));
        } else if !spawn.prompt.is_empty() {
            out.extend(prefixed(
                &[Line::from_text(truncate_text(spawn.prompt, COLLAB_PROMPT_PREVIEW_GRAPHEMES))],
                width,
                &Prefix::tool_output(),
                true,
            ));
        }
        out
    }

    /// Re-injected sub-agent completion — codex
    /// `multi_agents.rs::sub_agent_activity_title_line` plus a report body.
    fn agent_result_lines(
        call: &ToolCall,
        label: &str,
        summary: Option<&str>,
        width: usize,
    ) -> Vec<Line> {
        let Some(done) = call.done.as_ref() else {
            return Vec::new();
        };
        let header = agent_result_header(label, done.ok, summary);
        let mut out = wrap_line(&header, width.max(1), &Span::raw("  "));
        if label == runtime::background_log::BACKGROUND_BASH {
            let (_, notice) = runtime::background_log::split_completion_notice(&done.output);
            if let Some(notice) = notice {
                // A capped log no longer has a command head. Its lifecycle
                // fact still belongs on screen, ahead of the retained tail.
                out.extend(output_block(&sanitize(notice, ""), width));
                return out;
            }
        }
        if !done.ok && !done.output.trim().is_empty() {
            // A successful background completion is a compact status card in
            // normal history. The complete task output remains in Ctrl+T;
            // failures keep their actual cause in the main scrollback.
            out.extend(agent_result_rows(&done.output, width));
        }
        out
    }

    /// A row whose target is not cut once its call is done: what the row
    /// cannot show then hangs under it. A running call keeps to one row.
    fn uncut_row(
        &self,
        call: &ToolCall,
        verb: &str,
        target: Vec<Span>,
        result: Vec<Span>,
        width: usize,
        elapsed: Duration,
    ) -> Vec<Line> {
        self.uncut_row_after(call, verb, (target, Vec::new()), result, width, elapsed)
    }

    /// [`Self::uncut_row`] with the second half of `target` drawn right behind
    /// the call's closing parenthesis.
    fn uncut_row_after(
        &self,
        call: &ToolCall,
        verb: &str,
        (target, after): (Vec<Span>, Vec<Span>),
        result: Vec<Span>,
        width: usize,
        elapsed: Duration,
    ) -> Vec<Line> {
        let reserved: Vec<Span> = after.iter().chain(&result).cloned().collect();
        let (target, rest) = if call.done.is_some() {
            split_target(vec![Line::new(target)], target_budget(verb, &reserved, width))
        } else {
            (target, Vec::new())
        };
        let mut out = vec![tool_row_after(self.row_glyph(call, elapsed), verb, target, after, result, width)];
        out.extend(hung(&rest, width));
        out
    }

    /// 히스토리로 커밋할 줄들 — 앞 빈 줄 하나 + 각 호출 셀.
    #[must_use]
    pub fn committed(&self, width: usize) -> Vec<Line> {
        if self.calls.is_empty() {
            return Vec::new();
        }
        let mut out = vec![Line::empty()];
        for call in &self.calls {
            out.extend(self.call_lines(call, width, Duration::ZERO));
        }
        out
    }

    /// 이 호출이 돈 시간 — 활동 표시의 위상에 쓰인다.
    fn age(&self, call: &ToolCall) -> Duration {
        self.active_started()
            .filter(|started| *started <= call.started)
            .map_or(Duration::ZERO, |started| started.elapsed())
    }
}

/// `✓ Check <command>      passed after the last edit` — a check the
/// harness saw pass after the turn's last edit, shaped like a call's row.
#[must_use]
pub fn check_row(command: &str, width: usize) -> Line {
    let target = super::highlight::highlight_command_to_lines(command)
        .and_then(|lines| lines.into_iter().next())
        .map_or_else(|| vec![Span::raw(command.to_string())], |line| line.spans);
    tool_row(
        Span::new(super::strings::TOOL_DONE, Style::new().fg(palette::TOOL_OK).bold()),
        super::strings::TOOL_CHECK,
        target,
        vec![Span::dim(super::strings::CHECK_PASSED)],
        width,
    )
}

/// How far the rows under a call hang in — the column its output's text
/// (`  └ `) and an edit's diff ([`DIFF_INDENT`]) start on, whatever the verb.
const HANG_COLUMNS: usize = 4;
/// How far an edit's diff hangs in under its row.
const DIFF_INDENT: usize = 4;
/// A running call's spinner, one frame per [`SPINNER_FRAME_MILLIS`].
const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const SPINNER_FRAME_MILLIS: u128 = 80;
/// How much of a running command's output its row reads, and how many of the
/// last lines it shows.
const LIVE_TAIL_BYTES: usize = 4096;
const LIVE_TAIL_ROWS: usize = 4;

/// `<glyph> <Verb>(<target>)   <result>` — the call written as a call, the
/// result on the last column, and the target giving way to it when the row
/// is short.
fn tool_row(glyph: Span, verb: &str, target: Vec<Span>, result: Vec<Span>, width: usize) -> Line {
    tool_row_after(glyph, verb, target, Vec::new(), result, width)
}

/// [`tool_row`] with `after` right behind the closing parenthesis, kept whole
/// while the target gives up its columns (the sidekick, v2 PR 3).
/// The columns the prefix of a call's output rows takes.
fn live_row_indent() -> usize {
    let prefix = Prefix::tool_output();
    prefix.initial.width().max(prefix.subsequent.width())
}

fn tool_row_after(glyph: Span, verb: &str, target: Vec<Span>, after: Vec<Span>, result: Vec<Span>, width: usize) -> Line {
    let look = super::style::current();
    let closing = CALL_CLOSE.len();
    let reserved: Vec<Span> = after.iter().chain(&result).cloned().collect();
    // The result ends where prose ends, not at the far edge of a wide pane —
    // unless the target does not fit there: then the row takes what the pane
    // has, and gives up its column before it gives up its words.
    let column = look.reading_width(width);
    let wanted: usize = target.iter().map(Span::width).sum();
    let short = wanted.saturating_sub(target_budget(verb, &reserved, column).saturating_sub(closing));
    let width = width.min(column + short);
    // A call with nothing to say about its argument is its verb alone.
    let bare = wanted == 0;
    let opened = if bare { verb.to_string() } else { format!("{verb}{CALL_OPEN}") };
    let mut spans = vec![glyph, Span::raw(" "), Span::bold(opened)];
    let result_width: usize = result.iter().map(Span::width).sum();
    let target = Line::new(target).truncated(target_budget(verb, &reserved, width).saturating_sub(closing));
    spans.extend(target.spans);
    if !bare {
        spans.push(Span::bold(CALL_CLOSE));
    }
    spans.extend(after);
    let used: usize = spans.iter().map(Span::width).sum();
    if result_width > 0 {
        spans.push(Span::raw(" ".repeat(width.saturating_sub(used + result_width).max(1))));
        spans.extend(result);
    }
    // Laid out for `width`: a narrower screen takes its padding, not a row.
    let mut row = Line::new(spans).truncated(width);
    row.fill = true;
    row
}

/// The columns a row leaves its target: the width less the glyph, the verb
/// and the space after each, and less the result with the space before it.
fn target_budget(verb: &str, result: &[Span], width: usize) -> usize {
    let result_width: usize = result.iter().map(Span::width).sum();
    let reserved = if result_width == 0 { 0 } else { result_width + 1 };
    width.saturating_sub(2 + super::ansi::str_width(verb) + 1 + reserved)
}

/// A target that is not cut, split for its row: the stretch of its first line
/// that fits in `budget` columns, then every row after it.
fn split_target(lines: Vec<Line>, budget: usize) -> (Vec<Span>, Vec<Line>) {
    let mut lines = lines.into_iter();
    let first = lines.next().unwrap_or_else(Line::empty);
    let mut stretches = wrap_line(&first, budget.max(1), &Span::raw("")).into_iter();
    let head = stretches.next().map(|line| line.spans).unwrap_or_default();
    (head, stretches.chain(lines).collect())
}

/// Rows hung under a row, [`HANG_COLUMNS`] in, wrapped at the edge.
fn hung(rows: &[Line], width: usize) -> Vec<Line> {
    let indent = Span::raw(" ".repeat(HANG_COLUMNS));
    prefixed(rows, width, &Prefix::new(indent.clone(), indent), true)
}

/// A finished command's hung rows held to the output's budget: its first
/// rows and a count of the rest. A command reads better from its head than
/// around a middle cut — the head says what ran, and a heredoc's tail is
/// mostly its closing word; codex holds a command's own rows the same way
/// (`ExecCell::limit_lines_from_start`, here [`limit_from_start`]).
fn command_text_rows(rows: Vec<Line>) -> Vec<Line> {
    if rows.len() <= OUTPUT_MAX_ROWS {
        return rows;
    }
    let mut kept = limit_from_start(&rows, OUTPUT_MAX_ROWS - 1);
    if let Some(count) = kept.last_mut() {
        count.spans.insert(0, Span::raw(" ".repeat(HANG_COLUMNS)));
    }
    kept
}

/// What an MCP tool's result envelope says, for the rows under its call: the
/// text items in order, an image or another item as a word — `None` when
/// the output is not an envelope (a `content` array of typed items), and
/// empty when the envelope says nothing. Display only: the session file and
/// the wire keep the envelope.
///
/// The runtime hands the cell the envelope pretty-printed and capped
/// (`format_generic_result`), so a long one arrives cut inside its text or an
/// image's data; it is closed where the cap left it ([`closed_json`]) and
/// read as far as it goes, the cap's own `… +1 lines` after it. Its last item
/// may then lack its `type`, or its text: an untyped one with text shows the
/// text, and one with neither is left out.
fn mcp_envelope_text(output: &str) -> Option<String> {
    let (printed, cut) = match output.strip_suffix(SOURCE_TRUNCATION_NOTE) {
        Some(printed) => (printed.trim_end_matches('\n'), true),
        None => (output, false),
    };
    if !printed.starts_with('{') {
        return None;
    }
    let envelope: serde_json::Value = if cut {
        serde_json::from_str(&closed_json(printed)).ok()?
    } else {
        serde_json::from_str(printed).ok()?
    };
    let items = envelope.get("content")?.as_array()?;
    let mut said = Vec::with_capacity(items.len() + 1);
    for (index, item) in items.iter().enumerate() {
        let text = item.get("text").and_then(serde_json::Value::as_str);
        let word = match item.get("type").and_then(serde_json::Value::as_str) {
            Some("text") => text,
            Some("image") => Some(super::strings::MCP_IMAGE_ITEM),
            Some(_) => Some(super::strings::MCP_RESOURCE_ITEM),
            None => text.filter(|_| cut),
        };
        match word {
            Some(word) => said.push(word),
            // The cap cut the last item before what it needs was printed —
            // keys print in their own order, `text` or `data` may come first.
            None if cut && index + 1 == items.len() => {}
            None => return None,
        }
    }
    // A cut envelope always says it was cut, even when nothing before the cut
    // could be shown.
    if cut {
        said.push(SOURCE_TRUNCATION_NOTE);
    }
    if said.iter().all(|text| text.trim().is_empty()) {
        return Some(String::new());
    }
    Some(said.join("\n"))
}

/// `printed` — a JSON document cut short — closed so it parses: an open
/// string ended (a dangling backslash dropped), a trailing comma dropped,
/// and the open arrays and objects closed in order. A cap cuts the pretty
/// print inside a string or between whole lines, and either closes cleanly.
fn closed_json(printed: &str) -> String {
    let mut open = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    for ch in printed.chars() {
        if in_string {
            match ch {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => open.push('}'),
            '[' => open.push(']'),
            '}' | ']' => {
                open.pop();
            }
            _ => {}
        }
    }
    let mut closed = printed.to_string();
    if in_string {
        if escaped {
            closed.pop();
        }
        closed.push('"');
    }
    let kept = closed.trim_end().trim_end_matches(',').len();
    closed.truncate(kept);
    closed.extend(open.iter().rev());
    closed
}

/// `"rust async" on the web` — a web search's argument: the question the
/// model asked, quoted, and the web where a file search names its path.
fn web_search_target(detail: &str) -> Vec<Span> {
    let mut target = Vec::new();
    if !detail.is_empty() {
        target.push(Span::raw(super::strings::quoted(detail)));
        target.push(Span::dim(" on "));
    }
    target.push(Span::dim(super::strings::THE_WEB));
    target
}

/// What a row's target spans say, without their styles.
fn plain_text(spans: &[Span]) -> String {
    spans.iter().map(|span| span.text.as_str()).collect()
}

/// Delimiters shared by the compact and full tool rows.
pub(super) const CALL_OPEN: &str = "(";
pub(super) const CALL_CLOSE: &str = ")";

/// What a look around does, as the `turns` view counts it — running and done.
fn explored_kind(item: &Explored) -> super::turns::StepKind {
    use super::turns::StepKind;
    match item {
        Explored::Read { .. } => StepKind::Read,
        Explored::List { .. } => StepKind::List,
        Explored::Search { .. } => StepKind::Search,
    }
}

fn compact_target(item: &Explored) -> (&'static str, Span) {
    match item {
        Explored::Read { name } => (super::strings::TOOL_READ, file_name(path_span(brief_path(name), name))),
        Explored::List { path } => (super::strings::TOOL_LIST, Span::raw(brief_path(path))),
        Explored::Search { query, path } => {
            let mut target = super::strings::quoted(query);
            if let Some(path) = path {
                target.push_str(" in ");
                target.push_str(&brief_path(path));
            }
            (super::strings::TOOL_SEARCH, Span::raw(target))
        }
    }
}

fn explored_target(item: &Explored) -> (&'static str, Vec<Span>) {
    match item {
        Explored::Read { name } => (super::strings::TOOL_READ, vec![file_name(path_span(shown_path(name), name))]),
        Explored::List { path } => (super::strings::TOOL_LIST, vec![Span::raw(shown_path(path))]),
        Explored::Search { query, path } => {
            let mut target = vec![Span::raw(super::strings::quoted(query))];
            if let Some(path) = path {
                target.push(Span::dim(" in "));
                target.push(path_span(shown_path(path), path));
            }
            (super::strings::TOOL_SEARCH, target)
        }
    }
}

/// The file a row reads or changes, in [`palette::FILE_NAME`] — as the
/// `turns` view draws it; a path a search looks in stays as it is in both
/// views.
fn file_name(span: Span) -> Span {
    Span { style: span.style.fg(palette::FILE_NAME), ..span }
}

/// A file's name as its row shows it (`shown`), which also opens the file — an OSC 8 `file://` address, so a terminal that knows
/// links makes it clickable and one that does not draws the same text.
/// `path` may carry a read's `:start-end`, which the address leaves off.
///
/// The address is spelled by the URL rules its readers parse it with
/// (`url::Url::from_file_path`): a Windows drive becomes `file:///D:/dir/a.rs`,
/// and a `#`, `?` or `%` in a name is escaped rather than read as the address's
/// own. The bare `file://` + path it replaced wrote `file://D:\dir\a.rs` there
/// — an address with no path after its host, which the window's link reader
/// (`fileUrlPath`, `ui/shell-term.js`) and every other one refuse. A path those
/// rules cannot spell is drawn as the same text with no link.
fn path_span(shown: String, path: &str) -> Span {
    let span = Span::raw(shown);
    let file = match path.rsplit_once(':') {
        Some((file, range)) if !range.is_empty() && range.chars().all(|ch| ch.is_ascii_digit() || ch == '-') => file,
        _ => path,
    };
    let absolute = std::path::Path::new(file);
    let absolute = if absolute.is_absolute() {
        absolute.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(absolute)
    };
    let address = url::Url::from_file_path(&absolute).ok();
    span.linked(address.and_then(|address| super::ansi::Hyperlink::checked(address.as_str())))
}

fn explored_result(item: &Explored, done: &Outcome) -> Vec<Span> {
    if !done.ok {
        return failure_result(done);
    }
    let rows = done.output.lines().filter(|line| !line.trim().is_empty()).count();
    let text = match item {
        Explored::Read { .. } => kept_lines(&done.output),
        Explored::List { .. } => super::strings::entry_count(rows),
        Explored::Search { .. } => super::strings::match_count(rows),
    };
    vec![Span::dim(text)]
}

/// What a web call brought back, as far as zo knows it: the size of the text
/// (the tool gives no status code and no count). Nothing when it said nothing.
fn web_result(done: &Outcome) -> Vec<Span> {
    if !done.ok || done.output.trim().is_empty() {
        return Vec::new();
    }
    vec![Span::dim(super::strings::size_shown(done.output.len()))]
}

/// How many lines a command printed — nothing when it printed nothing, since
/// the `(no output)` row under it already says so — and, quietly, the code
/// of one that is not a failure though it did not end 0: a search that found
/// nothing keeps its `exit 1` (t-169195).
fn command_result(done: &Outcome) -> Vec<Span> {
    if !done.ok {
        return failure_result(done);
    }
    let mut said = Vec::new();
    if !done.output.trim().is_empty() {
        said.push(kept_lines(&done.output));
    }
    if let Some(code) = done.exit_code.filter(|code| *code != 0) {
        said.push(super::strings::exit_code(code));
    }
    if said.is_empty() {
        return Vec::new();
    }
    vec![Span::dim(said.join(" · "))]
}

/// How many lines an output holds; one cut at its source had more than it kept.
fn kept_lines(output: &str) -> String {
    match output.strip_suffix(SOURCE_TRUNCATION_NOTE) {
        Some(kept) => super::strings::lines_at_least(kept.lines().count()),
        None => super::strings::line_count(output.lines().count()),
    }
}

/// `declined`, `not run`, `interrupted`, `exit 101`, or `failed` when there
/// is no exit code to name.
fn failure_result(done: &Outcome) -> Vec<Span> {
    if done.declined {
        return vec![Span::dim(super::strings::TOOL_DECLINED_RESULT)];
    }
    match done.kind() {
        ToolOutcomeKind::NotRun => {
            return vec![Span::new(super::strings::TOOL_NOT_RUN_RESULT, Style::new().fg(palette::NOTICE_WARN))];
        }
        ToolOutcomeKind::Interrupted => {
            return vec![Span::new(
                super::strings::TOOL_INTERRUPTED_RESULT,
                Style::new().fg(palette::NOTICE_WARN),
            )];
        }
        ToolOutcomeKind::Succeeded | ToolOutcomeKind::Failed => {}
    }
    let text = done
        .exit_code
        .filter(|code| *code != 0)
        .map_or_else(|| super::strings::TOOL_FAILED_RESULT.to_string(), super::strings::exit_code);
    vec![Span::new(text, Style::new().fg(palette::TOOL_FAIL))]
}

/// The bar a running command's last printed lines stand behind.
const LIVE_TAIL_BAR: &str = "│ ";

/// The last lines a running command has printed, `  │ ` under its row.
fn live_tail(id: &str, width: usize) -> Vec<Line> {
    live_tail_with_prefix(id, &format!("  {LIVE_TAIL_BAR}"), width)
}

fn live_tail_with_prefix(id: &str, prefix: &str, width: usize) -> Vec<Line> {
    let Some(tail) = runtime::live_output::snapshot(id, LIVE_TAIL_BYTES) else {
        return Vec::new();
    };
    let printed = format!("{}\n{}", tail.stdout_tail, tail.stderr_tail);
    let printed = runtime::live_output::sanitize_live_output(&printed);
    let rows: Vec<&str> = printed.lines().filter(|line| !line.trim().is_empty()).collect();
    rows[rows.len().saturating_sub(LIVE_TAIL_ROWS)..]
        .iter()
        .map(|row| Line::new(vec![Span::dim(prefix), Span::dim((*row).to_string())]).truncated(width))
        .collect()
}

/// A path under the working directory, shown from there.
fn shown_path(path: &str) -> String {
    if !std::path::Path::new(path).is_absolute() { return path.to_string(); }
    std::env::current_dir()
        .ok()
        .and_then(|cwd| {
            std::path::Path::new(path)
                .strip_prefix(cwd)
                .ok()
                .filter(|rest| !rest.as_os_str().is_empty())
                .map(|rest| rest.display().to_string())
        })
        .unwrap_or_else(|| path.to_string())
}

/// `  └ ` 아래의 출력 미리보기. 비어 있으면 codex 처럼 `(no output)`.
fn output_block(output: &str, width: usize) -> Vec<Line> {
    output_rows(output, width, &Prefix::tool_output())
}

fn is_preview_rule(line: &str) -> bool {
    let Some(marker @ ('-' | '*' | '_')) = line.chars().next() else { return false };
    let mut count = 0;
    for ch in line.chars().filter(|ch| !ch.is_whitespace()) {
        if ch != marker {
            return false;
        }
        count += 1;
    }
    count >= MARKDOWN_RULE_MIN_MARKS
}

/// 같은 미리보기를, 접두어를 골라서.
fn output_rows(output: &str, width: usize, prefix: &Prefix) -> Vec<Line> {
    preview_rows(
        output,
        width,
        prefix,
        OUTPUT_MAX_ROWS,
        Style::new().dim(),
        true,
    )
}

fn agent_result_rows(output: &str, width: usize) -> Vec<Line> {
    let output = strip_agent_result_harness(output);
    let logical: Vec<Line> = output
        .trim_end_matches('\n')
        .lines()
        .map(Line::from_text)
        .collect();
    if logical.is_empty() {
        return Vec::new();
    }

    // Completion reports are conclusions, logs, or command output: the newest
    // rows carry the verdict. Keep that tail instead of the ordinary tool
    // preview's symmetric head/tail split. The marker consumes one display row
    // so the card remains within the same fixed budget even after wrapping.
    let prefix = Prefix::tool_output();
    let rows = prefixed(&logical, width, &prefix, true);
    if rows.len() <= AGENT_RESULT_MAX_ROWS {
        return rows;
    }
    let keep = AGENT_RESULT_MAX_ROWS.saturating_sub(1);
    let omitted = rows.len().saturating_sub(keep);
    let mut out = vec![
        Line::new(vec![
            prefix.initial,
            Span::raw(format!("… +{omitted} lines")),
        ])
        .truncated(width),
    ];
    out.extend(rows.into_iter().skip(omitted));
    out
}

/// Drop host-only task-notification framing from an agent-result display.
///
/// Both recognized lines remain byte-for-byte in the conversation and wire:
/// the runtime's mid-turn host preamble and the completion producer's
/// `SendMessage` continuation header. They are instructions for the model,
/// not agent output for the human-facing card. Only leading, one-line bracket
/// blocks with those contracts are removed so an agent report that merely
/// mentions a task notification later in its body is left untouched.
#[must_use]
pub(crate) fn strip_agent_result_harness(mut output: &str) -> &str {
    loop {
        output = trim_leading_newlines(output);
        let (line, rest) = leading_line(output);
        if !is_agent_result_harness_line(line) {
            return output;
        }
        output = rest;
    }
}

/// The `Completed - <message preview>` row of a spawn whose helper answered
/// inside the call — codex `multi_agents.rs::status_summary_spans` for a
/// `Completed` agent state. `None` for a detached spawn, whose immediate
/// result is the runtime's JSON envelope (`agentId`, `status`) and whose
/// report lands later as its own `AgentResult` cell.
fn completed_preview(output: &str) -> Option<Line> {
    let output = strip_agent_result_harness(output);
    // The sidekick line a result ends on is the row's, not the helper's words
    // (review t-147804, 11).
    let output = match runtime::message_stream::anthropic::tools::sidekick_named_in(output) {
        Some(_) => output.rsplit_once('\n').map_or(output, |(words, _)| words),
        None => output,
    };
    let trimmed = output.trim();
    if trimmed.is_empty()
        || trimmed.ends_with(
            runtime::message_stream::anthropic::tools::DETACHED_SPAWN_RECEIPT,
        )
    {
        return None;
    }
    if trimmed.starts_with('{') && serde_json::from_str::<serde_json::Value>(trimmed).is_ok() {
        return None;
    }
    let message = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    let preview = truncate_text(&message, COLLAB_AGENT_RESPONSE_PREVIEW_GRAPHEMES);
    Some(Line::new(vec![
        Span::new("Completed", Style::new().fg(palette::TOOL_OK)),
        Span::dim(" - "),
        Span::raw(preview),
    ]))
}

/// A finished spawn's body: the `Completed - <message>` row and, when the
/// helper wrote one, the line naming its report file (t-69472). The two
/// together keep to [`OUTPUT_MAX_ROWS`] rows: the message gives up
/// rows to the file, and a file that needs more than the message leaves it
/// at least two is not named at that width.
fn completed_body(preview: Line, report: Option<&str>, width: usize) -> Vec<Line> {
    let report_rows = report
        .map(|report| {
            let line = Line::new(vec![
                Span::dim(format!("{} ", super::strings::SPAWN_REPORT)),
                Span::raw(report.to_string()),
            ]);
            prefixed(&[line], width, &Prefix::tool_output(), false)
        })
        .filter(|rows| rows.len() + 2 <= OUTPUT_MAX_ROWS)
        .unwrap_or_default();
    let room = OUTPUT_MAX_ROWS - report_rows.len();
    let mut rows = prefixed(&[preview], width, &Prefix::tool_output(), true);
    if rows.len() > room {
        rows = limit_from_start(&rows, room - 1);
        if let Some(count) = rows.last_mut() {
            count.spans.insert(0, Span::raw(" ".repeat(HANG_COLUMNS)));
        }
    }
    rows.extend(report_rows);
    rows
}

/// codex `text_formatting::truncate_text`: the first `max` units of `text`
/// with an ellipsis when anything was cut; the whole text otherwise.
fn truncate_text(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        format!("{}…", head.trim_end())
    } else {
        head
    }
}

/// `• Completed <label> (12 tool uses · 45.3k tokens · 1m 20s)`.
///
/// The history card and the unfolded transcript draw the same helper the same
/// way, so the header is built once. The parenthesis is Claude Code's
/// `Done (…)`; a run nothing was measured for leaves the line as it was.
#[must_use]
pub(super) fn agent_result_header(label: &str, ok: bool, summary: Option<&str>) -> Line {
    let (verb, color) = if ok {
        ("Completed", palette::TOOL_OK)
    } else {
        ("Failed", palette::TOOL_FAIL)
    };
    let mut spans = vec![
        Span::new("•", Style::new().fg(color).bold()),
        Span::raw(" "),
        Span::bold(format!("{verb} ")),
        Span::new(label.to_string(), Style::new().fg(Color::CYAN)),
    ];
    if let Some(summary) = summary.map(str::trim).filter(|summary| !summary.is_empty()) {
        spans.push(Span::dim(format!(" ({summary})")));
    }
    Line::new(spans)
}

/// Recover the display metadata from a persisted completion notification.
///
/// `ConversationMessage` intentionally stores only the exact model-facing
/// user-role text. Resume replay projects that known text contract back into
/// an `AgentResult` card without rewriting the persisted message.
#[must_use]
pub(crate) fn persisted_agent_result(
    output: &str,
) -> Option<(String, AgentResultStatus, Option<String>, String)> {
    let mut cursor = trim_leading_newlines(output);
    loop {
        let (line, rest) = leading_line(cursor);
        if is_runtime_agent_notification_preamble(line) {
            cursor = trim_leading_newlines(rest);
            continue;
        }
        break;
    }

    let (header, body) = leading_line(cursor);
    // A background command's completion names no agent: the card is the
    // command cell its log draws (`background_command_cell`), and the verdict
    // is the log's exit code — a log with none ended on a signal.
    if runtime::background_log::is_notification_header(header) {
        let log = strip_agent_result_harness(body);
        let status = match runtime::background_log::exit_code(log) {
            Some(0) => AgentResultStatus::Completed,
            _ => AgentResultStatus::Failed,
        };
        return Some((
            runtime::background_log::BACKGROUND_BASH.to_string(),
            status,
            None,
            log.to_string(),
        ));
    }
    if !is_completion_notification_header(header) {
        return None;
    }
    let identity = header.strip_prefix("[task notification — background agent `")?;
    let (label, after_label) = identity.split_once("` (id: ")?;
    let (_, verdict) = after_label.split_once(") ")?;
    // The terminal word is followed by the optional run cost, so match the
    // word rather than `finished.` — a header written before the cost existed
    // must keep replaying as the completion it is.
    let status = if verdict.starts_with("finished") {
        AgentResultStatus::Completed
    } else {
        AgentResultStatus::Failed
    };
    Some((
        label.to_string(),
        status,
        run_cost_in_header(verdict),
        strip_agent_result_harness(body).to_string(),
    ))
}

/// The cell a finished background bash draws: the foreground command cell
/// for the same command, output and exit code, with one dim word in its
/// header (t-3177).
///
/// The completion is the task's log re-injected for the model — `$ command`
/// head, `[stderr]` tags, `[exit N]` closer — and that text stays as it is
/// in the transcript and on the wire. Only its drawing changes: the log is
/// taken apart ([`runtime::background_log::parse`]) into the shape a
/// foreground `bash` result has, and the ordinary [`Outcome::from_result`]
/// road turns that into the cell — the same exit-code rule, the same
/// preview budget, the same elision. The whole stream rides `stdout`: the
/// foreground formatter prints stdout then stderr, and the log's order is
/// the order the person's terminal would have shown.
///
/// `None` keeps the agent card: a completion that is not a background
/// task's, or a log that lost its `$ command` head (one over the registry's
/// cap keeps only its tail) — a header without the command would be a
/// task-id headline, which is the card's job, not this cell's.
#[must_use]
pub(crate) fn background_command_cell(
    label: &str,
    status: AgentResultStatus,
    body: &str,
) -> Option<(ToolKind, Outcome)> {
    if label != runtime::background_log::BACKGROUND_BASH {
        return None;
    }
    let (body, notice) = runtime::background_log::split_completion_notice(strip_agent_result_harness(body));
    let log = runtime::background_log::parse(body)?;
    // A log without a code (a signal, a watch error) still has the task's
    // verdict; the foreground failure cell shows no code word either.
    let exit_code = log.exit_code.unwrap_or(match status {
        AgentResultStatus::Completed | AgentResultStatus::Running => 0,
        AgentResultStatus::Failed => 1,
    });
    let result = BashResult {
        backgrounded: false,
        exit_code,
        stdout: log.output,
        stderr: String::new(),
        truncated: log.truncated,
    };
    let mut outcome = Outcome::from_result(false, &ToolResultBody::Bash(result), "");
    if let Some(notice) = notice {
        outcome.output = format!("{}\n{}", sanitize(notice, ""), outcome.output);
    }
    Some((
        ToolKind::Command {
            command: sanitize(&log.command, ""),
            background: true,
        },
        outcome,
    ))
}

/// The `(12 tool uses · 45.3k tokens · 1m 20s)` a stored header carries after
/// its terminal word, so a resumed card is not poorer than the live one.
/// `None` for a header written before the cost was recorded.
fn run_cost_in_header(verdict: &str) -> Option<String> {
    let open = verdict.find(" (")? + 2;
    let rest = verdict.get(open..)?;
    let close = rest.find(')')?;
    let cost = rest.get(..close)?.trim();
    (!cost.is_empty()).then(|| cost.to_string())
}

fn trim_leading_newlines(text: &str) -> &str {
    text.trim_start_matches(['\r', '\n'])
}

fn leading_line(text: &str) -> (&str, &str) {
    text.find('\n').map_or((text, ""), |end| {
        (text[..end].trim_end_matches('\r'), &text[end + 1..])
    })
}

fn is_agent_result_harness_line(line: &str) -> bool {
    is_runtime_agent_notification_preamble(line) || is_completion_notification_header(line)
        || runtime::background_log::is_notification_header(line)
}

pub(crate) fn is_runtime_agent_notification_preamble(line: &str) -> bool {
    is_task_notification_bracket(line)
        && line
            .to_ascii_lowercase()
            .contains("this is a host notification")
}

fn is_completion_notification_header(line: &str) -> bool {
    is_task_notification_bracket(line)
        && line
            .to_ascii_lowercase()
            .contains("use sendmessage with that id/name as `to`")
}

fn is_task_notification_bracket(line: &str) -> bool {
    let line = line.trim();
    let prefix = "[task notification";
    line.ends_with(']')
        && line
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn preview_rows(
    output: &str,
    width: usize,
    prefix: &Prefix,
    max_rows: usize,
    style: Style,
    show_empty: bool,
) -> Vec<Line> {
    let mut logical: Vec<&str> = output.trim_end_matches('\n').lines().collect();
    let source_omitted = usize::from(
        logical
            .last()
            .is_some_and(|line| *line == SOURCE_TRUNCATION_NOTE),
    );
    if source_omitted > 0 {
        logical.pop();
    }
    if logical.is_empty() && source_omitted == 0 {
        if !show_empty {
            return Vec::new();
        }
        return prefixed(
            &[Line::new(vec![Span::dim("(no output)")])],
            width,
            prefix,
            true,
        );
    }
    let body = trim_logical(&logical, max_rows, style, source_omitted);
    let rows = prefixed(&body, width, prefix, true);
    if rows.len() <= max_rows {
        return rows;
    }
    // 접힌 뒤에도 넘치는 것은 긴 줄이 여러 행으로 감싸졌을 때다 — 원본도
    // "truncation is applied to on-screen lines rather than logical lines"
    // 라며 행을 기준으로 자른다.
    rows.into_iter().take(max_rows).collect()
}

/// 논리 줄을 머리 절반 · 중간 생략 · 꼬리 절반으로 접는다 — codex
/// `truncate_lines_middle` 의 배분(`head = available / 2`,
/// `tail = available - head`) 과 "생략 수는 논리 줄로 센다" 는 계약 그대로.
/// `source_omitted` 는 상류의 bool이 보장하는 최소 한 줄이며, 같은 가운데
/// 생략 행에 합쳐 셀이 두 가지 truncation 문법을 말하지 않게 한다.
fn trim_logical(
    logical: &[&str],
    max_rows: usize,
    style: Style,
    source_omitted: usize,
) -> Vec<Line> {
    let styled = |text: &str| Line::new(vec![Span::new(text.to_string(), style)]);
    let marker_rows = usize::from(source_omitted > 0);
    if logical.len() + marker_rows <= max_rows {
        let mut out: Vec<Line> = logical.iter().map(|line| styled(line)).collect();
        if source_omitted > 0 {
            out.push(styled(&format!("… +{source_omitted} lines")));
        }
        return out;
    }
    let available = max_rows.saturating_sub(1);
    let head = available / 2;
    let tail = available - head;
    let omitted = logical.len() - head - tail + source_omitted;
    let mut out: Vec<Line> = logical[..head].iter().map(|line| styled(line)).collect();
    out.push(styled(&format!("… +{omitted} lines")));
    if tail > 0 {
        out.extend(
            logical[logical.len() - tail..]
                .iter()
                .map(|line| styled(line)),
        );
    }
    out
}

/// 앞에서 `keep` 줄만 남기고 나머지를 `… +N lines` 한 줄로 접는다 — codex
/// `ExecCell::limit_lines_from_start`.
pub(super) fn limit_from_start(lines: &[Line], keep: usize) -> Vec<Line> {
    if lines.len() <= keep {
        return lines.to_vec();
    }
    let mut out: Vec<Line> = lines[..keep].to_vec();
    out.push(Line::new(vec![Span::dim(format!(
        "… +{} lines",
        lines.len() - keep
    ))]));
    out
}

// ============================================================================
// 결과 본문 → 미리보기 원문
// ============================================================================

/// 도구 결과 본문의 원문. 색·아이콘·잘라내기는 셀이 얹는다.
#[must_use]
pub fn body_text(body: &ToolResultBody) -> String {
    crate::render::tool_result_body_text(body, SOURCE_TRUNCATION_NOTE)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use runtime::message_stream::anthropic::tools::{
        format_tool_result_from_raw, preview_summary, preview_tool_input,
    };
    use runtime::message_stream::{BashResult, ToolResultBody};
    use serde_json::json;

    use super::{persisted_agent_result, Explored, Outcome, Sidekick, ToolCall, ToolGroup, ToolKind};
    use runtime::message_stream::AgentResultStatus;
    use crate::tui::ansi::Line;

    pub(super) fn done(call: &str) -> String {
        format!("{} {call}", crate::tui::style::glyphs().tool_done)
    }

    pub(super) fn failed_call(call: &str) -> String {
        format!("{} {call}", crate::tui::style::glyphs().tool_failed)
    }

    pub(super) fn result(text: &str) -> String {
        format!("{}{text}", crate::tui::style::glyphs().result_first)
    }

    fn bash(id: &str, command: &str) -> ToolCall {
        ToolCall::new(
            id.to_string(),
            ToolKind::Command {
                command: command.to_string(),
                background: false,
            },
        )
    }

    fn read(id: &str, name: &str) -> ToolCall {
        ToolCall::new(
            id.to_string(),
            ToolKind::Explore(vec![Explored::Read {
                name: name.to_string(),
            }]),
        )
    }

    fn ok(output: &str) -> Outcome {
        Outcome {
            declined: false,
            not_run: false,
            ok: true,
            output: output.to_string(),
            stderr: String::new(),
            change: None,
            exit_code: None,
        }
    }

    fn plain(lines: &[Line]) -> Vec<String> {
        lines.iter().map(Line::plain).collect()
    }

    /// `left`, then spaces, then `right` ending on the last column.
    fn edge(left: &str, right: &str, width: usize) -> String {
        let used = left.chars().count() + right.chars().count();
        format!("{left}{}{right}", " ".repeat(width.saturating_sub(used)))
    }

    #[test]
    fn link_summary_keeps_padding_outside_the_disclosure() {
        use crate::tui::ansi::{write_spans, Span};

        let mut call = bash("a", "echo one; echo two");
        call.transcript_at = Some(0);
        let mut group = ToolGroup::new(call);
        assert!(group.complete("a", Outcome { exit_code: Some(0), ..ok("") }));
        let mut rows = group.turns_live_rows(80, Duration::ZERO, false);
        group.link_summary(&mut rows);
        let row = &rows[0];
        assert!(row.fill && row.keeps_lead);
        assert_eq!(row.plain(), "  ▸ Ran 1 command");
        assert_eq!(row.spans[0], Span::dim("  "));
        let link = row.spans[1].link.clone().expect("the triangle opens the summary");
        let mut ansi = String::new();
        write_spans(row, &mut ansi);
        // The padding is dim and outside the link; the link holds the triangle and the words, in
        // the accent and bold, with no line under them.
        assert!(ansi.starts_with("\x1b[2m  \x1b[22m"), "{ansi:?}");
        assert!(ansi.ends_with(&format!("\x1b]8;;{}\x1b\\▸ Ran 1 command\x1b]8;;\x1b\\", link.as_str())), "{ansi:?}");
        assert!(ansi.contains("\x1b[1m") && !ansi.contains("\x1b[4m"), "{ansi:?}");

        let mut padded = [Line::new(vec![Span::raw(" "), Span::bold("  한 글  "), Span::raw(" ")])];
        group.link_summary(&mut padded);
        // The words the link holds take the group's accent; the padding stays as it was.
        assert_eq!(padded[0].spans, vec![
            Span::raw(" "), Span::bold("  "), Span::new("한 글", super::steps::head_style()).linked(Some(link)), Span::bold("  "), Span::raw(" "),
        ]);
    }

    #[test]
    fn a_running_command_spins_and_a_finished_one_wears_the_success_mark() {
        let mut group = ToolGroup::new(bash("a", "ls -la"));
        assert_eq!(plain(&group.lines(60, Duration::ZERO))[0], "⠋ Run(ls -la)");
        assert!(group.complete("a", ok("total 16\nsrc")));
        let lines = group.lines(60, Duration::ZERO);
        assert_eq!(
            plain(&lines),
            vec![
                edge(&done("Run(ls -la)"), "2 lines", 60),
                result("total 16"),
                "    src".to_string(),
            ]
        );
    }

    #[test]
    fn an_empty_output_says_no_output_like_codex() {
        let mut group = ToolGroup::new(bash("a", "true"));
        assert!(group.complete("a", ok("")));
        assert_eq!(plain(&group.lines(60, Duration::ZERO))[1], result("(no output)"));
    }

    #[test]
    fn long_output_keeps_a_head_and_a_tail_around_the_ellipsis() {
        let output = (1..=20).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
        let mut group = ToolGroup::new(bash("a", "seq 20"));
        assert!(group.complete("a", ok(&output)));
        let rows = plain(&group.lines(60, Duration::ZERO));
        assert_eq!(
            rows,
            vec![
                edge(&done("Run(seq 20)"), "20 lines", 60),
                result("1"),
                "    2".to_string(),
                "    … +16 lines".to_string(),
                "    19".to_string(),
                "    20".to_string(),
            ]
        );
    }

    #[test]
    fn a_live_read_is_one_spinning_row() {
        let group = ToolGroup::new(read("a", "README.md"));
        assert_eq!(plain(&group.lines(60, Duration::ZERO)), vec!["⠋ Read(README.md)".to_string()]);
    }

    #[test]
    fn consecutive_reads_are_one_row_each() {
        let mut group = ToolGroup::new(read("a", "a.rs"));
        assert!(group.accepts(&ToolKind::Explore(vec![Explored::Read {
            name: "b.rs".to_string()
        }])));
        group.push(read("b", "b.rs"));
        group.push(read("c", "a.rs"));
        // 아직 도는 묶음 — 호출마다 제 줄과 스피너가 있다.
        assert_eq!(
            plain(&group.lines(60, Duration::ZERO)),
            vec![
                "⠋ Read(a.rs)".to_string(),
                "⠋ Read(b.rs)".to_string(),
                "⠋ Read(a.rs)".to_string(),
            ]
        );
    }

    #[test]
    fn a_finished_explore_group_keeps_one_row_per_call() {
        let mut group = ToolGroup::new(read("a", "a.rs"));
        group.push(read("b", "b.rs"));
        assert!(group.complete("a", ok("")));
        assert!(group.complete("b", ok("")));
        assert_eq!(
            plain(&group.lines(60, Duration::ZERO)),
            vec![edge(&done("Read(a.rs)"), "0 lines", 60), edge(&done("Read(b.rs)"), "0 lines", 60)]
        );
    }

    #[test]
    fn a_single_finished_read_is_one_row() {
        let mut group = ToolGroup::new(read("a", "README.md"));
        assert!(group.complete("a", ok("")));
        assert_eq!(
            plain(&group.lines(60, Duration::ZERO)),
            vec![edge(&done("Read(README.md)"), "0 lines", 60)]
        );
    }

    #[test]
    fn two_finished_commands_are_two_rows() {
        let mut group = ToolGroup::new(bash("a", "ls -la"));
        assert!(group.complete("a", ok("x")));
        assert!(group.accepts(&ToolKind::Command {
            command: "pwd".to_string(),
            background: false,
        }));
        group.push(bash("b", "pwd"));
        assert!(group.complete("b", ok("/tmp")));
        assert_eq!(
            plain(&group.lines(60, Duration::ZERO)),
            vec![
                edge(&done("Run(ls -la)"), "1 line", 60),
                result("x"),
                edge(&done("Run(pwd)"), "1 line", 60),
                result("/tmp"),
            ]
        );
    }

    #[test]
    fn a_batch_announce_lands_in_one_cell() {
        let mut group = ToolGroup::new(bash("a", "ls -la"));
        let read_kind = ToolKind::Explore(vec![Explored::Read {
            name: "README.md".to_string(),
        }]);
        assert!(group.accepts(&read_kind), "the second announce must join");
        group.push(read("b", "README.md"));
        // 결과는 순서대로 온다 — id 로 라우팅되므로 고아 셀이 없다.
        assert!(group.complete("a", ok("total 8")));
        assert!(group.complete("b", ok("hello")));
        assert_eq!(
            plain(&group.lines(60, Duration::ZERO)),
            vec![
                edge(&done("Run(ls -la)"), "1 line", 60),
                result("total 8"),
                edge(&done("Read(README.md)"), "1 line", 60),
            ]
        );
    }

    /// 실패한 호출이 있으면 다음 명령은 붙지 않는다 — codex `add_call`.
    #[test]
    fn a_failed_call_closes_the_group() {
        let mut group = ToolGroup::new(bash("a", "false"));
        assert!(group.complete(
            "a",
            Outcome {
                declined: false,
                not_run: false,
                ok: false,
                output: "boom".to_string(),
                stderr: String::new(),
                change: None,
                exit_code: None,
            }
        ));
        assert!(!group.accepts(&ToolKind::Command {
            command: "pwd".to_string(),
            background: false,
        }));
        assert!(group.should_flush());
    }

    /// 전부 성공한 묶음은 열려 있다 — 다음 명령이 와서 접힐 수 있게.
    #[test]
    fn a_fully_successful_group_stays_open() {
        let mut group = ToolGroup::new(bash("a", "ls"));
        assert!(group.complete("a", ok("x")));
        assert!(!group.should_flush());
    }

    /// A step built from its row's fields and one built from its call name
    /// the same edit with the same key, so a retry matches across the two.
    #[test]
    fn consecutive_searches_share_their_row_at_announcement() {
        let search = |id: &str| ToolCall::new(id.into(), ToolKind::Explore(vec![Explored::Search {
            query: id.into(), path: None,
        }]));
        let mut group = ToolGroup::new(search("alpha"));
        assert!(group.complete("alpha", ok("src/lib.rs:1:alpha")));
        assert!(group.accepts_turn_call(&search("beta").kind));
        group.push(search("beta"));
        for done in [false, true] {
            if done { assert!(group.complete("beta", ok("src/lib.rs:2:beta"))); }
            let rows = group.turns_live_rows(80, Duration::ZERO, false);
            assert_eq!(rows.len(), 1);
            assert!(rows[0].plain().ends_with("Search 2 patterns"), "{rows:?}");
        }
        assert!(!group.accepts_turn_call(&read("r", "lib.rs").kind));
    }

    #[test]
    fn edit_retries_use_the_normalized_target() {
        let edit = |path: &str| super::RetryKey::from_tool_kind(&ToolKind::Edit { path: path.into(), writes: None });
        assert_eq!(edit("src/a.rs"), edit("./src/a.rs"));
        assert_ne!(edit("src/a.rs"), edit("src/b.rs"));
}

    #[test]
    fn edits_and_other_tools_never_join_a_group() {
        let group = ToolGroup::new(bash("a", "ls"));
        assert!(!group.accepts(&ToolKind::Edit {
            path: "a.rs".to_string(),
            writes: None,
        }));
        assert!(!group.accepts(&ToolKind::Call {
            name: "Fetch".to_string(),
            detail: "x".to_string(),
        }));
    }

    #[test]
    fn a_finished_edit_carries_the_diff_counts() {
        use runtime::message_stream::{DiffHunk, DiffLine, DiffLineKind, DiffView};
        let diff = DiffView {
            old_path: Some("a.rs".to_string()),
            new_path: Some("a.rs".to_string()),
            language: None,
            hunks: vec![DiffHunk {
                old_start: 1,
                old_lines: 1,
                new_start: 1,
                new_lines: 2,
                lines: vec![
                    DiffLine {
                        kind: DiffLineKind::Removed,
                        text: "old".to_string(),
                    },
                    DiffLine {
                        kind: DiffLineKind::Added,
                        text: "new".to_string(),
                    },
                    DiffLine {
                        kind: DiffLineKind::Added,
                        text: "more".to_string(),
                    },
                ],
            }],
        };
        let mut group = ToolGroup::new(ToolCall::new(
            "a".to_string(),
            ToolKind::Edit {
                path: "a.rs".to_string(),
                writes: None,
            },
        ));
        assert_eq!(
            plain(&group.lines(60, Duration::ZERO))[0],
            "⠋ Edit(a.rs)"
        );
        assert!(group.complete(
            "a",
            Outcome::from_result(false, &ToolResultBody::Diff(diff), "a.rs")
        ));
        assert_eq!(
            plain(&group.lines(60, Duration::ZERO))[0],
            edge(&done("Edit(a.rs)"), "+2 -1", 60)
        );
    }

    #[test]
    fn other_tools_wear_the_call_row() {
        let mut group = ToolGroup::new(ToolCall::new(
            "a".to_string(),
            ToolKind::Call {
                name: "TodoWrite".to_string(),
                detail: "3 items".to_string(),
            },
        ));
        // The row every call wears: the spinner, then ✓ or ✗, the verb, and
        // the invocation as its target while it runs and once it is done.
        assert_eq!(
            plain(&group.lines(60, Duration::ZERO))[0],
            "⠋ TodoWrite(3 items)"
        );
        assert!(group.complete(
            "a",
            Outcome::from_result(
                false,
                &ToolResultBody::Text {
                    content: "done".to_string(),
                    truncated: false,
                },
                "",
            )
        ));
        assert_eq!(
            plain(&group.lines(60, Duration::ZERO)),
            vec![
                done("TodoWrite(3 items)"),
                result("done")
            ]
        );
    }

    #[test]
    fn a_todowrite_preview_does_not_repeat_its_name_as_arguments() {
        let preview = preview_tool_input(
            "TodoWrite",
            &json!({
                "todos": [{
                    "content": "Render the plan",
                    "activeForm": "Rendering the plan",
                    "status": "pending"
                }]
            }),
        );
        let summary = preview_summary(&preview);
        let kind = ToolKind::from_preview(&preview, &summary);
        let group = ToolGroup::new(ToolCall::new("a".to_string(), kind));

        assert_eq!(
            plain(&group.lines(60, Duration::ZERO))[0],
            "⠋ TodoWrite"
        );
    }

    #[test]
    fn a_capability_invoke_read_preview_renders_as_a_read_row() {
        let preview = preview_tool_input(
            "CapabilityInvoke",
            &json!({
                "name": "Read",
                "input": { "file_path": "src/lib.rs" }
            }),
        );
        let summary = preview_summary(&preview);
        let kind = ToolKind::from_preview(&preview, &summary);
        let group = ToolGroup::new(ToolCall::new("a".to_string(), kind));

        assert_eq!(
            plain(&group.lines(60, Duration::ZERO)),
            vec!["⠋ Read(src/lib.rs)".to_string()]
        );
    }

    #[test]
    fn a_todowrite_result_renders_every_step_in_an_uncapped_plan_cell() {
        let input = json!({
            "todos": [
                { "content": "Step 1", "activeForm": "Doing 1", "status": "completed" },
                { "content": "Step 2", "activeForm": "Doing 2", "status": "completed" },
                { "content": "Step 3", "activeForm": "Doing 3", "status": "in_progress" },
                { "content": "Step 4", "activeForm": "Doing 4", "status": "pending" },
                { "content": "Step 5", "activeForm": "Doing 5", "status": "pending" },
                { "content": "Step 6", "activeForm": "Doing 6", "status": "pending" },
                { "content": "Step 7", "activeForm": "Doing 7", "status": "pending" }
            ]
        });
        let preview = preview_tool_input("TodoWrite", &input);
        let summary = preview_summary(&preview);
        let kind = ToolKind::from_preview(&preview, &summary);
        let mut group = ToolGroup::new(ToolCall::new("a".to_string(), kind));
        let body = format_tool_result_from_raw(
            "TodoWrite",
            &json!({ "newTodos": input["todos"].clone() }).to_string(),
            false,
        );
        let result_kind = ToolKind::from_result(&body).expect("typed plan result");
        assert!(group
            .complete_as("a", Outcome::from_result(false, &body, ""), Some(result_kind), false)
            .is_some());

        assert_eq!(
            plain(&group.lines(60, Duration::ZERO)),
            vec![
                "• Updated Plan".to_string(),
                result("✔ Step 1"),
                "    ✔ Step 2".to_string(),
                "    □ Step 3".to_string(),
                "    □ Step 4".to_string(),
                "    □ Step 5".to_string(),
                "    □ Step 6".to_string(),
                "    □ Step 7".to_string(),
            ]
        );
    }

    #[test]
    fn an_empty_mcp_result_does_not_add_a_no_output_row() {
        let preview = preview_tool_input("Sleep", &json!({}));
        let summary = preview_summary(&preview);
        let kind = ToolKind::from_preview(&preview, &summary);
        let mut group = ToolGroup::new(ToolCall::new("a".to_string(), kind));
        let body = format_tool_result_from_raw("Sleep", "", false);
        assert!(group.complete("a", Outcome::from_result(false, &body, "")));

        assert_eq!(
            plain(&group.lines(60, Duration::ZERO)),
            vec![done("Sleep")]
        );
    }

    #[test]
    fn a_successful_mcp_result_uses_the_success_status_color() {
        let preview = preview_tool_input("Sleep", &json!({}));
        let summary = preview_summary(&preview);
        let kind = ToolKind::from_preview(&preview, &summary);
        let mut group = ToolGroup::new(ToolCall::new("a".to_string(), kind));
        let body = format_tool_result_from_raw("Sleep", "", false);
        assert!(group.complete("a", Outcome::from_result(false, &body, "")));
        let lines = group.lines(60, Duration::ZERO);

        assert_eq!(lines[0].spans[0].style.fg, Some(super::palette::TOOL_OK));
    }

    /// A finished call keeps its whole invocation: what the row cannot show
    /// hangs under it, four columns in, as a long command's text does.
    #[test]
    fn a_long_call_keeps_its_whole_invocation_under_its_row() {
        let preview = preview_tool_input(
            "Lookup",
            &json!({ "query": "alpha beta gamma delta epsilon" }),
        );
        let summary = preview_summary(&preview);
        let kind = ToolKind::from_preview(&preview, &summary);
        let mut group = ToolGroup::new(ToolCall::new("a".to_string(), kind));
        let body = format_tool_result_from_raw("Lookup", "ok", false);
        assert!(group.complete("a", Outcome::from_result(false, &body, "")));
        let rows = plain(&group.lines(24, Duration::ZERO));

        assert!(rows[0].starts_with(&done("Lookup(")), "rows were {rows:?}");
        assert!(rows.len() >= 3, "rows were {rows:?}");
        assert!(
            rows[1..rows.len() - 1].iter().all(|row| row.starts_with("    ")),
            "rows were {rows:?}"
        );
        assert!(rows.iter().all(|row| !row.contains('…')), "rows were {rows:?}");
        assert!(rows.iter().any(|row| row.contains("epsilon")), "rows were {rows:?}");
        assert_eq!(rows.last().expect("output row"), &result("ok"));
    }

    /// zo offers the web tools through `CapabilityInvoke`, whose block names
    /// only the wrapper: a fetch made that way drew as a search of its
    /// address (`Search("http://…" on the web)`, v1.1.149's screen). It draws
    /// as the fetch made directly, running and done; a wrapped search is a
    /// search.
    #[test]
    fn a_wrapped_fetch_draws_as_the_fetch_made_directly() {
        let page = json!({ "url": "https://example.com/models/zq", "prompt": "What does it say?" });
        let wrapped = json!({ "name": "WebFetch", "input": page.clone() });
        let rows = |name: &str, input: &serde_json::Value| {
            let preview = preview_tool_input(name, input);
            let kind = ToolKind::from_preview(&preview, &preview_summary(&preview));
            let mut group = ToolGroup::new(ToolCall::new("a".to_string(), kind));
            let running = plain(&group.lines(60, Duration::ZERO));
            let body = format_tool_result_from_raw("WebFetch", "URL: https://example.com/models/zq\n\n# zq\n", false);
            assert!(group.complete("a", Outcome::from_result(false, &body, "")));
            (running, plain(&group.lines(60, Duration::ZERO)))
        };
        let direct = rows("WebFetch", &page);
        assert_eq!(direct.0, vec!["⠋ Fetch(example.com/models/zq)".to_string()]);
        assert_eq!(rows("CapabilityInvoke", &wrapped), direct);
        let search = json!({ "name": "WebSearch", "input": { "query": "rust async" } });
        let preview = preview_tool_input("CapabilityInvoke", &search);
        let kind = ToolKind::from_preview(&preview, &preview_summary(&preview));
        let group = ToolGroup::new(ToolCall::new("a".to_string(), kind));
        assert_eq!(plain(&group.lines(60, Duration::ZERO)), vec!["⠋ Search(\"rust async\" on the web)".to_string()]);
    }

    #[test]
    fn web_search_wears_the_search_row() {
        let preview = preview_tool_input("WebSearch", &json!({ "query": "rust async" }));
        let summary = preview_summary(&preview);
        let kind = ToolKind::from_preview(&preview, &summary);
        let mut group = ToolGroup::new(ToolCall::new("a".to_string(), kind));

        assert_eq!(
            plain(&group.lines(60, Duration::ZERO)),
            vec!["⠋ Search(\"rust async\" on the web)".to_string()]
        );

        let body = format_tool_result_from_raw("WebSearch", "raw search result", false);
        assert!(group.complete("a", Outcome::from_result(false, &body, "")));
        let lines = group.lines(60, Duration::ZERO);
        assert_eq!(plain(&lines), vec![done("Search(\"rust async\" on the web)")]);
        assert_eq!(lines[0].spans[0].style.fg, Some(super::palette::TOOL_OK));
    }

    /// A refusal's own first words stand in the row without the control
    /// characters they may carry — a model name that holds one — as every
    /// other word a row takes from outside (review t-147804, 12).
    #[test]
    fn a_refusals_first_line_reaches_the_row_without_control_characters() {
        let preview = preview_tool_input("Agent", &json!({"description":"look up remote", "prompt":"delegated prompt"}));
        let kind = ToolKind::from_preview(&preview, &preview_summary(&preview));
        let mut group = ToolGroup::new(ToolCall::new("a".to_string(), kind));
        let reason = "Model `sample/\u{1b}[2J\u{7}x` is reserved for orchestration.\nDo not retry this spawn.";
        let body = ToolResultBody::Declined { reason: reason.to_owned() };
        group.complete("a", Outcome::from_result(true, &body, reason));
        let row = plain(&group.lines(200, Duration::ZERO)).remove(0);
        assert!(!row.chars().any(char::is_control), "{row:?}");
        assert!(row.contains("is reserved for orchestration."), "{row}");
    }

    #[test]
    fn failed_spawn_shows_the_refusal_instead_of_the_delegated_prompt() {
        let preview = preview_tool_input("Agent", &json!({"description":"look up remote", "prompt":"delegated prompt"}));
        let kind = ToolKind::from_preview(&preview, &preview_summary(&preview));
        let mut group = ToolGroup::new(ToolCall::new("a".to_string(), kind));
        let reason = "Small delegated task: do it inline. Do not retry this spawn.";
        let body = ToolResultBody::Declined { reason: reason.to_owned() };
        group.complete("a", Outcome::from_result(true, &body, reason));
        let lines = group.lines(100, Duration::ZERO);
        let rows = plain(&lines);
        let text = rows.join("\n");
        assert!(rows[0].starts_with(&failed_call("Spawn(")), "{text}");
        assert!(rows[0].contains("Small delegated task: do it inline.") && text.contains(reason), "{text}");
        // A policy verdict is not a failure: it does not say so, and its ✗ is
        // dimmed rather than red.
        assert!(!text.contains("failed"), "a verdict is not a failure:\n{text}");
        assert!(lines[0].spans[0].style.dim && lines[0].spans[0].style.fg.is_none(), "{:?}", lines[0].spans[0]);
        // A spawn that really failed still says so.
        let kind = ToolKind::from_preview(&preview, &preview_summary(&preview));
        let mut failed = ToolGroup::new(ToolCall::new("b".to_string(), kind));
        let body = format_tool_result_from_raw("Agent", "execution error: child died", true);
        failed.complete("b", Outcome::from_result(true, &body, "child died"));
        let rows = plain(&failed.lines(100, Duration::ZERO));
        assert!(rows[0].starts_with(&failed_call("Spawn(")) && rows[0].ends_with("failed"), "{rows:?}");
    }

    #[test]
    fn an_agent_call_is_silent_until_it_becomes_a_spawned_cell() {
        let preview = preview_tool_input(
            "Agent",
            &json!({
                "name": "robie",
                "subagent_type": "worker",
                "description": "Investigate the flaky orchestration test",
                "model": "gpt-5.1",
                "effort": "high"
            }),
        );
        let summary = preview_summary(&preview);
        let kind = ToolKind::from_preview(&preview, &summary);
        let mut group = ToolGroup::new(ToolCall::new("a".to_string(), kind));

        // While the helper works, the cell is what the person watches — it
        // names the helper and, once the poller has a manifest, its live row.
        assert_eq!(
            plain(&group.lines(100, Duration::ZERO)),
            vec!["⠋ Spawn(robie [worker] (gpt-5.1 high))".to_string()]
        );
        assert!(group.set_spawn_progress(&[(
            "a".to_string(),
            "12 tool uses · 1m 20s · Read · src/main.rs".to_string(),
        )]));
        assert_eq!(
            plain(&group.lines(100, Duration::ZERO)),
            vec![
                "⠋ Spawn(robie [worker] (gpt-5.1 high))".to_string(),
                result("12 tool uses · 1m 20s · Read · src/main.rs"),
            ]
        );
        // The same row again must not rewrite anything: the cell repaints
        // every frame and the poller fires every second.
        assert!(!group.set_spawn_progress(&[(
            "a".to_string(),
            "12 tool uses · 1m 20s · Read · src/main.rs".to_string(),
        )]));

        let body = format_tool_result_from_raw(
            "Agent",
            r#"{"status":"running","subagentType":"worker"}"#,
            false,
        );
        assert!(group.complete("a", Outcome::from_result(false, &body, "")));
        assert_eq!(
            plain(&group.lines(100, Duration::ZERO)),
            vec![
                done("Spawn(robie [worker] (gpt-5.1 high))"),
                result("Investigate the flaky orchestration test"),
            ]
        );
    }

    /// A spawn that runs on the helper model the person chose says so — the
    /// role, the model and its effort — while its helper works and after it
    /// is done, and its fold step says it too (v2 PR 3). A spawn on any other
    /// model draws the row it drew before.
    #[test]
    fn a_spawn_on_the_sidekick_names_role_model_and_effort_while_running_and_after() {
        let preview = preview_tool_input(
            "Agent",
            &json!({"name": "robie", "subagent_type": "worker", "description": "Implement the leap year rule"}),
        );
        let kind = ToolKind::from_preview(&preview, &preview_summary(&preview));
        let mut group = ToolGroup::new(ToolCall::new("a".to_string(), kind.clone()));
        let mut other = ToolGroup::new(ToolCall::new("b".to_string(), kind));
        let sidekick = Sidekick { model: "sample/helper".to_string(), effort: Some("low".to_string()) };
        group.set_spawn_sidekicks(&[("a".to_string(), sidekick.clone())]);
        other.set_spawn_sidekicks(&[("a".to_string(), sidekick)]);
        assert_eq!(
            plain(&group.lines(100, Duration::ZERO)),
            vec!["⠋ Spawn(robie [worker]) · sidekick sample/helper low".to_string()]
        );
        assert_eq!(plain(&other.lines(100, Duration::ZERO)), vec!["⠋ Spawn(robie [worker])".to_string()]);

        let body = format_tool_result_from_raw("Agent", r#"{"status":"running","subagentType":"worker"}"#, false);
        assert!(group.complete("a", Outcome::from_result(false, &body, "")));
        assert_eq!(plain(&group.lines(100, Duration::ZERO))[0], done("Spawn(robie [worker]) · sidekick sample/helper low"));
        assert_eq!(group.spawn_sidekick("a").map(|sidekick| sidekick.model.as_str()), Some("sample/helper"));
        let step = group.steps().into_iter().next().expect("one step");
        assert_eq!(step.target.text, "robie · sidekick sample/helper low");
    }

    /// A detached spawn on the sidekick names it on its receipt's last line,
    /// and the receipt is still no answer of the helper's (review t-147804,
    /// 11).
    #[test]
    fn a_detached_spawns_receipt_names_the_sidekick_and_is_no_answer() {
        let raw = r#"{"status":"running","subagentType":"worker","sidekick":{"model":"sample/helper","effort":"low"}}"#;
        let text = super::body_text(&format_tool_result_from_raw("Agent", raw, false));
        assert!(text.ends_with("\nsidekick sample/helper low"), "{text}");
        assert!(super::completed_preview(&text).is_none(), "{text}");
    }

    /// On a narrow pane the new role facts keep their row: an advisor's model
    /// gives way after the words that say it reads, and a helper's live row
    /// is one row, cut at the edge, however long it grew (review t-147804,
    /// 15).
    #[test]
    fn a_narrow_pane_keeps_the_advisors_model_and_one_row_a_helper() {
        let advice = ToolGroup::new(ToolCall::new("a".to_string(), ToolKind::Advisor { model: Some("auto max".to_string()) }));
        let rows = plain(&advice.lines(42, Duration::ZERO));
        assert!(rows[0].contains("Advisor(auto max)"), "{rows:#?}");
        assert!(rows[0].contains("reading"), "what it does, as far as it fits: {rows:#?}");
        let compact = plain(&advice.turns_live_rows(42, Duration::ZERO, false));
        assert!(compact[0].contains("Advisor(auto max)") && compact[0].contains("reading"), "{compact:#?}");

        let preview = preview_tool_input("Agent", &json!({"name": "robie", "description": "Survey the parser"}));
        let mut group = ToolGroup::new(ToolCall::new("s".to_string(), ToolKind::from_preview(&preview, &preview_summary(&preview))));
        let long = "survey the parser · went quiet 3m 00s ago · claude-opus-5-5 · 1m 35s · running in its own tab";
        assert!(group.set_spawn_progress(&[("s".to_string(), long.to_string())]));
        let rows = plain(&group.lines(42, Duration::ZERO));
        assert_eq!(rows.len(), 2, "the call and one live row: {rows:#?}");
        assert!(rows[1].contains("went quiet"), "{rows:#?}");
    }

    /// An `Advisor` call says the role and the advisor model, and while it
    /// runs that it reads the conversation; once done, its advice hangs
    /// under it, not the envelope it came in (v2 PR 5).
    #[test]
    fn an_advisor_call_names_its_model_while_it_reads_and_shows_the_advice_after() {
        let preview = preview_tool_input("Advisor", &json!({}));
        let ToolKind::Advisor { .. } = ToolKind::from_preview(&preview, &preview_summary(&preview)) else {
            panic!("an Advisor call is the advisor's row")
        };
        let kind = ToolKind::Advisor { model: Some("sample/top high".to_string()) };
        let mut group = ToolGroup::new(ToolCall::new("a".to_string(), kind));
        let running = plain(&group.lines(100, Duration::ZERO));
        assert_eq!(running.len(), 1, "{running:?}");
        assert!(running[0].starts_with("⠋ Advisor(sample/top high)"), "{running:?}");
        assert!(running[0].trim_end().ends_with(crate::tui::strings::ADVISOR_READING), "{running:?}");
        let live = plain(&group.turns_live_rows(100, Duration::ZERO, false));
        assert!(
            live[0].contains("Advisor") && live[0].contains("sample/top high") && live[0].contains(crate::tui::strings::ADVISOR_READING),
            "the compact view says the same: {live:?}"
        );

        let raw = r#"{"advisor":{"model":"sample/top","effort":"high"},"inputTokens":10,"outputTokens":2,"advice":"Check the leap year rule first."}"#;
        let body = format_tool_result_from_raw("Advisor", raw, false);
        assert!(group.complete("a", Outcome::from_result(false, &body, "")));
        let rows = group.lines(100, Duration::ZERO);
        let after = plain(&rows);
        assert!(after[0].starts_with(&done("Advisor(sample/top high)")), "{after:?}");
        assert!(after[0].ends_with("10 in · 2 out"), "{after:?}");
        assert!(rows[0].spans.iter().any(|span| span.text == "10 in · 2 out" && span.style == super::Style::new().dim()));
        assert!(after[1].contains("Check the leap year rule first."), "{after:?}");
        assert!(!after.iter().any(|line| line.contains("advisor sample/top high")), "{after:?}");
        assert!(!after.iter().any(|line| line.contains("inputTokens")), "{after:?}");
        let step = group.steps().into_iter().next().expect("one step");
        assert_eq!(step.target.text, "sample/top high");

        group.calls[0].took = Some(Duration::from_millis(7_600));
        *group.calls[0].kept.get_mut() = super::KeptCall::default();
        let compact = plain(&group.turns_committed_rows(120, false));
        assert!(
            compact[0].contains("Advisor(sample/top high)")
                && compact[0].contains("✓")
                && compact[0].contains("10 in · 2 out")
                && compact[0].contains("7.6s"),
            "compact turns row must show completion, stats, and duration: {compact:?}"
        );
        assert!(
            compact.iter().skip(1).any(|line| line.contains("Check the leap year rule first.")),
            "compact turns view must show a short advice preview: {compact:?}"
        );
    }

    #[test]
    fn compact_advice_skips_markdown_structure_and_keeps_clean_prose() {
        let output = "advisor sample/top high · 10 in · 2 out\r\n \r\n\n---\n * * *\n___\n```text\n```\n~~~\n~~~\n## **Check** `dates`\n> - **Then** verify\nIgnore this third line.";
        assert_eq!(ToolGroup::advisor_compact_preview(output), ["Check dates", "Then verify"]);
        assert_eq!(ToolGroup::advisor_body_without_header("advisor sample/top\n\n  Indented."), "  Indented.");
        assert_eq!(ToolGroup::advisor_body_without_header("advisor suggests this.\n\nMore."), "advisor suggests this.\n\nMore.");
    }

    /// A message that delegates three times announces three spawns before any
    /// of them reports. The viewport has one live slot, so they must share a
    /// cell — otherwise each new announcement evicts the previous cell and
    /// closes a helper that is still working as failed.
    /// Resume replays the stored notification text, so the cost must survive
    /// the round trip — a resumed card that lost its numbers would disagree
    /// with the one the person saw live.
    #[test]
    fn a_persisted_completion_replays_with_its_cost() {
        let stored = "[task notification — background agent `runtime-scout` (id: agent-7) \
                      finished (12 tool uses · 45.3k tokens · 1m 20s). To follow up without \
                      losing its context, use SendMessage with that id/name as `to` to continue \
                      this agent]\n\nfound the bug";
        let (label, status, summary, body) =
            persisted_agent_result(stored).expect("a completion header");
        assert_eq!(label, "runtime-scout");
        assert_eq!(status, AgentResultStatus::Completed);
        assert_eq!(summary.as_deref(), Some("12 tool uses · 45.3k tokens · 1m 20s"));
        assert_eq!(body, "found the bug");
    }

    /// A header written before the cost was carried still replays as the
    /// completion it is — the terminal word, not the period after it, is what
    /// says so.
    #[test]
    fn a_persisted_completion_without_a_cost_still_replays() {
        let stored = "[task notification — background agent `runtime-scout` (id: agent-7) \
                      finished. To follow up without losing its context, use SendMessage with \
                      that id/name as `to` to continue this agent]\n\nfound the bug";
        let (_, status, summary, body) = persisted_agent_result(stored).expect("a completion");
        assert_eq!(status, AgentResultStatus::Completed);
        assert_eq!(summary, None);
        assert_eq!(body, "found the bug");
    }

    #[test]
    fn concurrent_spawns_share_one_cell_with_a_row_each() {
        let spawn = |label: &str| {
            let preview = preview_tool_input(
                "Agent",
                &json!({ "name": label, "description": "look into it" }),
            );
            let summary = preview_summary(&preview);
            ToolKind::from_preview(&preview, &summary)
        };
        let mut group = ToolGroup::new(ToolCall::new("a".to_string(), spawn("scout")));
        let second = spawn("verifier");
        assert!(group.accepts(&second), "a spawn joins a spawn cell");
        group.push(ToolCall::new("b".to_string(), second));

        assert!(group.set_spawn_progress(&[
            ("a".to_string(), "3 tool uses · 9s · reading".to_string()),
            ("b".to_string(), "1 tool use · 4s · thinking".to_string()),
        ]));
        assert_eq!(
            plain(&group.lines(100, Duration::ZERO)),
            vec![
                "⠋ Spawn(scout)".to_string(),
                result("3 tool uses · 9s · reading"),
                "⠋ Spawn(verifier)".to_string(),
                result("1 tool use · 4s · thinking"),
            ]
        );

        // A helper the poller no longer lists has no live row to show; a stale
        // one would claim work that is no longer happening.
        assert!(group.set_spawn_progress(&[(
            "a".to_string(),
            "3 tool uses · 9s · reading".to_string()
        )]));
        assert_eq!(
            plain(&group.lines(100, Duration::ZERO)),
            vec![
                "⠋ Spawn(scout)".to_string(),
                result("3 tool uses · 9s · reading"),
                "⠋ Spawn(verifier)".to_string(),
            ]
        );
    }

    /// Workflow and `SpawnMultiAgent` own one outer tool call while several
    /// helpers run beneath it. Sharing that call id must not collapse their
    /// live rows to the first match.
    #[test]
    fn one_spawn_call_keeps_every_matching_helper_row() {
        let preview = preview_tool_input(
            "Workflow",
            &json!({
                "name": "two-reader review",
                "phases": [{"id": "read", "prompt": "inspect", "fanout": ["a", "b"]}]
            }),
        );
        let summary = preview_summary(&preview);
        let kind = ToolKind::from_preview(&preview, &summary);
        let mut group = ToolGroup::new(ToolCall::new("workflow-1".to_string(), kind));

        assert!(group.set_spawn_progress(&[
            (
                "workflow-1".to_string(),
                "scout · 3 tool uses · 9s · Read · tui/view.rs".to_string(),
            ),
            (
                "workflow-1".to_string(),
                "reviewer · 1 tool use · 4s · Bash · cargo".to_string(),
            ),
        ]));
        let rows = plain(&group.lines(120, Duration::ZERO));
        assert!(
            rows.iter().any(|row| row.contains("scout · 3 tool uses")),
            "first helper missing: {rows:?}"
        );
        assert!(
            rows.iter().any(|row| row.contains("reviewer · 1 tool use")),
            "second helper missing: {rows:?}"
        );
    }

    /// A read announced beside a delegation must not go red: the read is still
    /// running when the spawn is announced, and the viewport's single slot
    /// would otherwise be taken from it.
    #[test]
    fn a_spawn_never_joins_a_cell_whose_other_tool_is_still_running() {
        let group = ToolGroup::new(ToolCall::new(
            "read".to_string(),
            ToolKind::Explore(vec![Explored::Read {
                name: "src/main.rs".to_string(),
            }]),
        ));
        let preview =
            preview_tool_input("Agent", &json!({ "name": "scout", "description": "look" }));
        let summary = preview_summary(&preview);
        let spawn = ToolKind::from_preview(&preview, &summary);
        assert!(!group.accepts(&spawn));
        assert!(group.is_active());
    }

    #[test]
    fn a_capped_background_log_still_shows_its_exit_fact() {
        let log = format!("{}{}[exit 7]\n", runtime::background_log::OLDER_OUTPUT_TRUNCATED, "old output\n".repeat(100));
        let notice = runtime::background_log::completion_summary("task-test", &log);
        let mut group = ToolGroup::new(ToolCall::new("bg".to_string(), ToolKind::AgentResult {
            label: runtime::background_log::BACKGROUND_BASH.to_string(), summary: None,
        }));
        group.complete("bg", ok(&format!("{log}\n{notice}\n")));
        let rows = plain(&group.lines(100, Duration::ZERO)).join("\n");
        assert!(rows.contains("exited (code 7)"), "{rows}");
        assert_eq!(rows.matches("background task ").count(), 1);
    }

    #[test]
    fn an_agent_result_uses_a_completed_header_and_report_budget() {
        let mut group = ToolGroup::new(ToolCall::new(
            "agent-result".to_string(),
            ToolKind::AgentResult {
                label: "fable-reviewer".to_string(),
                summary: Some("12 tool uses · 45.3k tokens · 1m 20s".to_string()),
            },
        ));
        let report = (1..=8)
            .map(|line| format!("report line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(group.complete("agent-result", ok(&report)));

        assert_eq!(
            plain(&group.lines(80, Duration::ZERO)),
            vec!["• Completed fable-reviewer (12 tool uses · 45.3k tokens · 1m 20s)".to_string()]
        );
    }

    #[test]
    fn a_successful_agent_result_stays_compact_while_failure_keeps_its_report() {
        let mut group = ToolGroup::new(ToolCall::new(
            "agent-result".to_string(),
            ToolKind::AgentResult {
                label: "background bash".to_string(),
                summary: None,
            },
        ));
        let report = (1..=24)
            .map(|line| format!("output line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let output = format!(
            "[Task notification — a background agent you launched finished while this turn was still running. Its result follows. This is a host notification, not a user message: use the result now where it affects your current work, and account for it before ending the turn.]\n\n\
             [task notification — background agent `background bash` (id: bg-7) finished. To follow up without losing its context, use SendMessage with that id/name as `to` to continue this agent]\n\n\
             {report}"
        );
        assert!(group.complete("agent-result", ok(&output)));

        let rows = plain(&group.lines(80, Duration::ZERO));
        assert_eq!(rows, vec!["• Completed background bash".to_string()]);
        assert!(
            !rows.join("\n").contains("output line"),
            "successful task output belongs in the transcript, not the main scrollback"
        );

        let mut failed = ToolGroup::new(ToolCall::new(
            "agent-result-failed".to_string(),
            ToolKind::AgentResult {
                label: "background bash".to_string(),
                summary: None,
            },
        ));
        assert!(failed.complete(
            "agent-result-failed",
            Outcome {
                declined: false,
                not_run: false,
                ok: false,
                output: "[exit 1]\ntraceback line".to_string(),
                stderr: String::new(),
                change: None,
                exit_code: None,
            },
        ));
        assert_eq!(
            plain(&failed.lines(80, Duration::ZERO)),
            vec![
                "• Failed background bash".to_string(),
                result("[exit 1]"),
                "    traceback line".to_string(),
            ]
        );
    }

    #[test]
    fn a_failed_agent_result_uses_the_failure_status_color() {
        let mut group = ToolGroup::new(ToolCall::new(
            "agent-result".to_string(),
            ToolKind::AgentResult {
                label: "reviewer".to_string(),
                summary: None,
            },
        ));
        assert!(group.complete(
            "agent-result",
            Outcome {
                declined: false,
                not_run: false,
                ok: false,
                output: String::new(),
                stderr: String::new(),
                change: None,
                exit_code: None,
            },
        ));
        let lines = group.lines(80, Duration::ZERO);

        assert_eq!(plain(&lines), vec!["• Failed reviewer".to_string()]);
        assert_eq!(lines[0].spans[0].style.fg, Some(super::palette::TOOL_FAIL));
    }

    /// Edits closed without a result — the turn was cancelled or panicked, or
    /// a replay had no result for them — say so beside their ✘. A bare
    /// `✘ Failed to apply patch` over rows with no reason read as the tool's
    /// own refusal, which it never was (2026-09-07, t-3063).
    #[test]
    fn edits_closed_without_a_result_say_they_were_interrupted() {
        let announce = |id: &str, path: &str| {
            let preview = preview_tool_input(
                "edit_file",
                &json!({"path": path, "old_string": "a", "new_string": "b"}),
            );
            let summary = preview_summary(&preview);
            ToolCall::new(id.to_string(), ToolKind::from_preview(&preview, &summary))
        };
        let mut group = ToolGroup::new(announce("e1", "src/a.rs"));
        group.push(announce("e2", "src/b.rs"));
        group.mark_failed_calls();

        let lines = plain(&group.lines(140, Duration::ZERO));
        let why = result(super::super::strings::TOOL_CALL_INTERRUPTED);
        assert_eq!(
            lines,
            vec![
                edge(&failed_call("Edit(src/a.rs)"), crate::tui::strings::TOOL_INTERRUPTED_RESULT, 140),
                why.clone(),
                edge(&failed_call("Edit(src/b.rs)"), crate::tui::strings::TOOL_INTERRUPTED_RESULT, 140),
                why,
            ],
            "each interrupted edit says why"
        );
    }

    /// Two `MultiEdit` calls in one turn. Its result is the same
    /// `structuredPatch` shape `Edit` returns, so the group reads `Edited` and
    /// counts its lines, and a call that failed stands in the group as a
    /// failure with its reason — not as `Edited … (+0 -0)`, and not as a
    /// generic `Called MultiEdit(…)` ("diff 표시 +0 -0", "Failed to apply patch"
    /// without a reason, 2026-09-06).
    #[test]
    fn a_written_file_in_the_group_counts_its_lines_and_a_refusal_says_why() {
        let announce = |id: &str, path: &str| {
            let preview = preview_tool_input("write_file", &json!({"path": path, "content": "a\nb\n"}));
            let summary = preview_summary(&preview);
            ToolCall::new(id.to_string(), ToolKind::from_preview(&preview, &summary))
        };
        let mut group = ToolGroup::new(announce("w1", "src/a.ts"));
        group.push(announce("w2", "src/b.ts"));
        let created = json!({
            "type": "create", "filePath": "src/a.ts", "content": "a\nb\n",
            "structuredPatch": [{"oldStart": 0, "oldLines": 0, "newStart": 1, "newLines": 2, "lines": ["+a", "+b"]}]
        });
        let ok = format_tool_result_from_raw("write_file", &created.to_string(), false);
        assert!(group.complete("w1", Outcome::from_result(false, &ok, "src/a.ts")));
        let refused = format_tool_result_from_raw(
            "write_file",
            "invalid input: write_file: /Users/dev/x/src/b.ts exists but has not been read in this conversation. Read it with read_file first, then retry this change.",
            true,
        );
        assert!(group.complete("w2", Outcome::from_result(true, &refused, "src/b.ts")));

        let lines = plain(&group.lines(140, Duration::ZERO));
        assert_eq!(lines[0], edge(&done("Create(src/a.ts)"), "+2 -0", 140), "{lines:?}");
        let failed_row = edge(&failed_call("Edit(src/b.ts)"), "failed", 140);
        let at = lines
            .iter()
            .position(|line| *line == failed_row)
            .expect("the refused write stands as a failure");
        let failed = &lines[at + 1];
        assert!(
            failed.starts_with(&result("exists but has not been read in this conversation")),
            "the reason hangs under the path, not the path again: {failed}"
        );
        assert!(!failed.contains("invalid input") && !failed.contains("/Users/dev"), "{failed}");
    }

    /// A newly written file is not pasted whole into the transcript: the
    /// group shows a short head of it and says how many lines follow.
    #[test]
    fn a_created_file_shows_a_short_head_not_the_whole_file() {
        let preview = preview_tool_input("write_file", &json!({"path": "src/big.ts", "content": "x"}));
        let summary = preview_summary(&preview);
        let mut group = ToolGroup::new(ToolCall::new(
            "w1".to_string(),
            ToolKind::from_preview(&preview, &summary),
        ));
        let body: Vec<String> = (1..=60).map(|n| format!("+line {n}")).collect();
        let created = json!({
            "type": "create", "filePath": "src/big.ts", "content": "",
            "structuredPatch": [{"oldStart": 0, "oldLines": 0, "newStart": 1, "newLines": 60, "lines": body}]
        });
        let ok = format_tool_result_from_raw("write_file", &created.to_string(), false);
        assert!(group.complete("w1", Outcome::from_result(false, &ok, "src/big.ts")));
        let lines = plain(&group.lines(120, Duration::ZERO));
        assert_eq!(lines[0], edge(&done("Create(src/big.ts)"), "+60 -0", 120), "{lines:?}");
        assert!(
            lines.len() < 30,
            "a 60-line create is a head and a count, not 60 rows: {} rows",
            lines.len()
        );
        assert!(lines.iter().any(|line| line.contains("more line")), "{lines:?}");
    }

    #[test]
    fn multi_edit_results_are_edits_and_a_failed_one_says_why() {
        let announce = |id: &str, path: &str| {
            let preview = preview_tool_input(
                "MultiEdit",
                &json!({
                    "file_path": path,
                    "edits": [
                        { "old_string": "a", "new_string": "b" },
                        { "old_string": "c", "new_string": "d" }
                    ]
                }),
            );
            let summary = preview_summary(&preview);
            ToolCall::new(
                id.to_string(),
                ToolKind::from_preview(&preview, &summary),
            )
        };
        let mut group = ToolGroup::new(announce("m1", "ui/tokens.css"));
        group.push(announce("m2", "ui/shell.css"));
        assert!(group.is_editing(), "MultiEdit announces as an edit");
        let applied = json!({
            "editsApplied": 2,
            "filePath": "ui/tokens.css",
            "structuredPatch": [{
                "oldStart": 1, "oldLines": 2, "newStart": 1, "newLines": 3,
                "lines": [" :root {", "-  --a: 1;", "+  --a: 2;", "+  --b: 3;"]
            }]
        });
        let ok = format_tool_result_from_raw("MultiEdit", &applied.to_string(), false);
        assert!(group.complete("m1", Outcome::from_result(false, &ok, "ui/tokens.css")));
        let failed = format_tool_result_from_raw(
            "MultiEdit",
            "io error: edit[5] failed: old_string not found in file",
            true,
        );
        assert!(group.complete("m2", Outcome::from_result(true, &failed, "ui/shell.css")));

        let lines = plain(&group.lines(100, Duration::ZERO));
        assert_eq!(lines[0], edge(&done("Edit(ui/tokens.css)"), "+2 -1", 100), "the edited file keeps its counts");
        let failed_row = edge(&failed_call("Edit(ui/shell.css)"), "failed", 100);
        let at = lines.iter().position(|line| *line == failed_row).expect("the failed file stands");
        assert_eq!(
            lines[at + 1], result("io error: edit[5] failed: old_string not found in file"),
            "the failed file stands with its reason: {lines:?}"
        );
        assert!(!lines.iter().any(|line| line.contains("+0 -0")), "{lines:?}");
    }

    #[test]
    fn a_failed_edit_uses_the_failure_mark_and_keeps_its_reason() {
        let preview = preview_tool_input(
            "Edit",
            &json!({
                "file_path": "src/lib.rs",
                "old_string": "old",
                "new_string": "new"
            }),
        );
        let summary = preview_summary(&preview);
        let kind = ToolKind::from_preview(&preview, &summary);
        let mut group = ToolGroup::new(ToolCall::new("edit".to_string(), kind));
        let body = format_tool_result_from_raw("Edit", "context mismatch\ntry again", true);
        assert!(group.complete("edit", Outcome::from_result(true, &body, "src/lib.rs")));
        assert_eq!(
            plain(&group.lines(80, Duration::ZERO)),
            vec![
                edge(&failed_call("Edit(src/lib.rs)"), "failed", 80),
                result("context mismatch"),
                "    try again".to_string(),
            ]
        );
    }

    #[test]
    fn consecutive_edits_are_one_row_each_in_call_order() {
        let b_preview = preview_tool_input("Edit", &json!({ "file_path": "b.rs" }));
        let b_summary = preview_summary(&b_preview);
        let b_kind = ToolKind::from_preview(&b_preview, &b_summary);
        let a_preview = preview_tool_input("Edit", &json!({ "file_path": "a.rs" }));
        let a_summary = preview_summary(&a_preview);
        let a_kind = ToolKind::from_preview(&a_preview, &a_summary);
        let mut group = ToolGroup::new(ToolCall::new("b".to_string(), b_kind));

        assert!(group.accepts(&a_kind));
        group.push(ToolCall::new("a".to_string(), a_kind));

        let b_body = format_tool_result_from_raw(
            "Edit",
            r#"{"filePath":"b.rs","structuredPatch":[{"oldStart":1,"oldLines":0,"newStart":1,"newLines":2,"lines":["+one","+two"]}]}"#,
            false,
        );
        let a_body = format_tool_result_from_raw(
            "Edit",
            r#"{"filePath":"a.rs","structuredPatch":[{"oldStart":1,"oldLines":1,"newStart":1,"newLines":1,"lines":["-old","+new"]}]}"#,
            false,
        );
        assert!(group.complete("b", Outcome::from_result(false, &b_body, "b.rs")));
        assert!(group.complete("a", Outcome::from_result(false, &a_body, "a.rs")));

        let rows = plain(&group.lines(80, Duration::ZERO));
        assert_eq!(rows[0], edge(&done("Edit(b.rs)"), "+2 -0", 80));
        let a_row = rows.iter().position(|row| *row == edge(&done("Edit(a.rs)"), "+1 -1", 80)).expect("a row");
        assert!(a_row > 0, "each edit is its own row, in the order the calls ran: {rows:?}");
    }

    #[test]
    fn a_renamed_edit_shows_the_old_and_new_paths() {
        use runtime::message_stream::DiffView;

        let preview = preview_tool_input("Edit", &json!({ "file_path": "old.rs" }));
        let summary = preview_summary(&preview);
        let kind = ToolKind::from_preview(&preview, &summary);
        let mut group = ToolGroup::new(ToolCall::new("rename".to_string(), kind));
        let body = ToolResultBody::Diff(DiffView {
            old_path: Some("old.rs".to_string()),
            new_path: Some("new.rs".to_string()),
            language: Some("rust".to_string()),
            hunks: Vec::new(),
        });
        assert!(group.complete(
            "rename",
            Outcome::from_result(false, &body, "old.rs"),
        ));

        assert_eq!(
            plain(&group.lines(80, Duration::ZERO))[0],
            edge(&done("Edit(old.rs → new.rs)"), "+0 -0", 80)
        );
    }

    #[test]
    fn bash_command_text_uses_syntax_highlight_colors() {
        let case = module_path!().split_once("::").expect("test module").1;
        if !crate::tui::style::in_fresh_run(&format!("{case}::bash_command_text_uses_syntax_highlight_colors")) {
            return;
        }

        let preview = preview_tool_input(
            "Bash",
            &json!({ "command": "echo \"hello\" && cargo test --lib" }),
        );
        let summary = preview_summary(&preview);
        let kind = ToolKind::from_preview(&preview, &summary);
        let group = ToolGroup::new(ToolCall::new("bash".to_string(), kind));
        let lines = group.lines(100, Duration::ZERO);

        assert!(
            lines[0].spans.iter().any(|span| span.text.contains("cargo") && span.style.fg.is_some()),
            "command spans were {:?}",
            lines[0].spans
        );
    }

    /// A finished command keeps its whole text: what its row cannot show hangs
    /// under the row, four columns in, wrapped at the edge.
    #[test]
    fn a_long_command_keeps_what_its_row_cannot_show() {
        let mut group = ToolGroup::new(bash("a", "alpha beta gamma delta epsilon zeta eta theta"));
        assert!(group.complete("a", ok("")));
        let rows = plain(&group.lines(30, Duration::ZERO));
        assert_eq!(
            rows,
            vec![
                done("Run(alpha beta gamma delta)"),
                "    epsilon zeta eta theta".to_string(),
                result("(no output)"),
            ]
        );
    }

    /// The lines of a finished multi-line command stay under its row, a blank
    /// line blank, as long as they fit the output's budget, as these do. While
    /// it runs, the row shows the first line and the rows under it are the
    /// live tail's.
    #[test]
    fn a_multi_line_command_keeps_every_line_under_its_row() {
        let script = "python3 - <<'EOF'\nimport sys\n\nprint(sys.version)\nEOF";
        let mut group = ToolGroup::new(bash("a", script));
        assert_eq!(plain(&group.lines(60, Duration::ZERO)), vec!["⠋ Run(python3 - <<'EOF')".to_string()]);
        assert!(group.complete("a", ok("3.12.1")));
        assert_eq!(
            plain(&group.lines(60, Duration::ZERO)),
            vec![
                edge(&done("Run(python3 - <<'EOF')"), "1 line", 60),
                "    import sys".to_string(),
                String::new(),
                "    print(sys.version)".to_string(),
                "    EOF".to_string(),
                result("3.12.1"),
            ]
        );
    }

    /// A command reaches its cell through the call's preview with its lines
    /// kept, so what the tests above build by hand is what a session draws:
    /// the row shows the first line and the rest hangs under it. Flattened on
    /// the way in, a heredoc's whole script stood in one row.
    #[test]
    fn a_previewed_command_keeps_its_lines() {
        let script = "python3 - <<'EOF'\nimport sys\r\n\tprint(sys.version)\nEOF\n";
        let preview = preview_tool_input("Bash", &json!({ "command": script }));
        let summary = preview_summary(&preview);
        let kind = ToolKind::from_preview(&preview, &summary);
        let ToolKind::Command { command, .. } = &kind else {
            panic!("a command, not {kind:?}");
        };
        assert_eq!(command, "python3 - <<'EOF'\nimport sys\n print(sys.version)\nEOF");
        let mut group = ToolGroup::new(ToolCall::new("a".to_string(), kind));
        assert_eq!(plain(&group.lines(200, Duration::ZERO)), vec!["⠋ Run(python3 - <<'EOF')".to_string()]);
        assert!(group.complete("a", ok("3.12.1")));
        assert_eq!(group.steps()[0].target.text, "python3 - <<'EOF'");
        let finished = plain(&group.lines(200, Duration::ZERO));
        assert!(
            finished[0].starts_with(&done("Run(python3 - <<'EOF')")) && !finished[0].contains("import sys"),
            "{finished:?}"
        );
        assert_eq!(finished[1], "    import sys");
    }

    /// The verb is a word, not a column (t-51389, 「ran call 등 도구 옆
    /// 빈공백이」): one space after it, the target right after, the result
    /// still on the last column — and what hangs under a row starts on one
    /// column whatever the verb, the column the output's text starts on.
    #[test]
    fn the_target_is_inside_the_call_parentheses() {
        let mut group = ToolGroup::new(bash("a", "cargo test"));
        assert!(group.complete("a", ok("ok")));
        group.push(read("b", "src/lib.rs"));
        assert_eq!(
            plain(&group.lines(40, Duration::ZERO)),
            vec![
                edge(&done("Run(cargo test)"), "1 line", 40),
                result("ok"),
                "⠋ Read(src/lib.rs)".to_string(),
            ]
        );
        let finished = |kind: ToolKind| {
            let mut group = ToolGroup::new(ToolCall::new("c".to_string(), kind));
            assert!(group.complete("c", ok("")));
            plain(&group.lines(24, Duration::ZERO))
        };
        assert_eq!(
            finished(ToolKind::Command {
                command: "alpha beta gamma delta epsilon".to_string(),
                background: false,
            }),
            vec![
                done("Run(alpha beta gamma)"),
                "    delta epsilon".to_string(),
                result("(no output)"),
            ]
        );
        assert_eq!(
            finished(ToolKind::Call {
                name: "Lookup".to_string(),
                detail: "alpha beta gamma delta".to_string(),
            }),
            vec![
                done("Lookup(alpha beta)"),
                "    gamma delta".to_string(),
            ]
        );
    }

    /// A long command's text does not fill the screen (t-51389, 「출력부분도」):
    /// under its row it keeps the output's budget — its first rows and a
    /// count of the rest — both live and in history.
    #[test]
    fn a_long_heredoc_keeps_to_the_output_budget_under_its_row() {
        let prints = (1..=40).map(|n| format!("print({n})")).collect::<Vec<_>>();
        let script = format!("python3 - <<'PY'\n{}\nPY", prints.join("\n"));
        let mut group = ToolGroup::new(bash("a", &script));
        assert!(group.complete("a", ok("40")));

        let live = plain(&group.lines(60, Duration::ZERO));
        assert_eq!(
            live,
            vec![
                edge(&done("Run(python3 - <<'PY')"), "1 line", 60),
                "    print(1)".to_string(),
                "    print(2)".to_string(),
                "    print(3)".to_string(),
                "    print(4)".to_string(),
                "    … +37 lines".to_string(),
                result("40"),
            ]
        );
        let committed = plain(&group.committed(60));
        assert_eq!(committed[0], "", "the gap before the cell");
        assert_eq!(committed[1..], live[..], "committed cell matches what the live cell drew");
    }

    /// An MCP tool answers with an envelope — `content` items beside
    /// `structuredContent` — and the rows under its call show what the items
    /// say, not the envelope (t-51389): the text, an image as a word, nothing
    /// for an envelope with nothing in it, and for a long one the runtime cut
    /// at its display cap, the text as far as it goes.
    #[test]
    fn an_mcp_call_shows_what_its_envelope_says() {
        let call = |name: &str, raw: &str| {
            let mut group = ToolGroup::new(ToolCall::new(
                "m".to_string(),
                ToolKind::Call { name: name.to_string(), detail: String::new() },
            ));
            let body = format_tool_result_from_raw(name, raw, false);
            assert!(group.complete("m", Outcome::from_result(false, &body, "")));
            plain(&group.lines(80, Duration::ZERO))
        };
        assert_eq!(
            call(
                "mcp__playwright__browser_take_screenshot",
                r####"{"content":[{"type":"text","text":"### Result\nTook the viewport screenshot and saved it as page-1.png"},{"type":"image","data":"iVBORw0KGgo=","mimeType":"image/png"}],"structuredContent":null}"####,
            ),
            vec![
                done("playwright · browser_take_screenshot"),
                result("### Result"),
                "    Took the viewport screenshot and saved it as page-1.png".to_string(),
                "    [image]".to_string(),
            ]
        );
        assert_eq!(
            call("mcp__playwright__browser_resize", r#"{"content":[],"structuredContent":null}"#),
            vec![done("playwright · browser_resize")]
        );
        let snapshot = (1..=300)
            .map(|n| format!("- generic [ref=e{n}]: row {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let page = json!({
            "content": [{"type": "text", "text": format!("### Page state\n{snapshot}")}],
            "structuredContent": null,
        });
        let rows = call("mcp__playwright__browser_navigate", &page.to_string());
        assert_eq!(rows[1], result("### Page state"), "{rows:#?}");
        assert_eq!(rows[2], "    - generic [ref=e1]: row 1", "{rows:#?}");
        assert!(rows[3].starts_with("    … +"), "{rows:#?}");
        assert!(rows.iter().all(|row| !row.contains("\"content\"")), "{rows:#?}");
    }

    /// The cap can cut an envelope's last item before its `type` is printed:
    /// keys print in their own order, and `text` comes before `type` when they
    /// are sorted or when the server sent them so. The text still shows, and
    /// the cap's `… +1 lines` after it (t-51389).
    #[test]
    fn a_cut_envelope_item_shows_its_text_before_its_type_was_printed() {
        let printed = "{\n  \"content\": [\n    {\n      \"text\": \"### Page state\\n- generic [ref=e1]: row 1\\n- generic [ref=e2]: ro";
        let mut group = ToolGroup::new(ToolCall::new(
            "m".to_string(),
            ToolKind::Call { name: "mcp__playwright__browser_navigate".to_string(), detail: String::new() },
        ));
        assert!(group.complete("m", ok(&format!("{printed}\n{}", super::SOURCE_TRUNCATION_NOTE))));
        assert_eq!(
            plain(&group.lines(80, Duration::ZERO)),
            vec![
                done("playwright · browser_navigate"),
                result("### Page state"),
                "    - generic [ref=e1]: row 1".to_string(),
                "    - generic [ref=e2]: ro".to_string(),
                "    … +1 lines".to_string(),
            ]
        );
    }

    /// 커밋된 도구 셀은 앞 빈 줄 하나와 호출·출력 줄을 그대로 남긴다.
    #[test]
    fn committed_tool_rows_keep_the_gap_and_outputs() {
        let mut group = ToolGroup::new(bash("a", "ls"));
        assert!(group.complete("a", ok("x")));
        group.push(bash("b", "pwd"));
        assert!(group.complete("b", ok("/tmp")));
        let rows = group.committed(60);
        assert_eq!(
            plain(&rows),
            vec![
                String::new(),
                edge(&done("Run(ls)"), "1 line", 60),
                result("x"),
                edge(&done("Run(pwd)"), "1 line", 60),
                result("/tmp"),
            ]
        );
    }

    /// 뷰포트의 활성 칸은 본문 티저를 늘리지 않는다.
    #[test]
    fn the_live_cell_never_grows_a_marker_body() {
        let mut group = ToolGroup::new(bash("a", "ls"));
        assert!(group.complete("a", ok("x")));
        group.push(bash("b", "pwd"));
        assert!(group.complete("b", ok("/tmp")));
        let rows = plain(&group.lines(60, Duration::ZERO));
        assert!(!rows.iter().any(|row| row.contains("… +")), "no teaser in the live cell: {rows:?}");
        assert_eq!(
            rows,
            vec![
                edge(&done("Run(ls)"), "1 line", 60),
                result("x"),
                edge(&done("Run(pwd)"), "1 line", 60),
                result("/tmp"),
            ]
        );
    }

    /// A command that failed is drawn as one that failed: the bash tool says
    /// its exit in `returnCodeInterpretation`, and the row reads it.
    #[test]
    fn a_command_the_bash_tool_says_failed_is_not_drawn_as_one_that_passed() {
        let raw = r#"{"stdout":"","stderr":"ZeroDivisionError: division by zero","interrupted":false,"returnCodeInterpretation":"exit_code:1"}"#;
        let body = format_tool_result_from_raw("bash", raw, false);
        let outcome = Outcome::from_result(false, &body, "");
        assert!(!outcome.ok, "exit 1 is a failure");
        assert_eq!(outcome.exit_code, Some(1));
        assert_eq!(outcome.output, "ZeroDivisionError: division by zero");

        let passed = format_tool_result_from_raw("bash", r#"{"stdout":"done","stderr":"","interrupted":false}"#, false);
        assert!(Outcome::from_result(false, &passed, "").ok);
    }

    #[test]
    fn a_bash_result_reads_its_exit_code() {
        let body = ToolResultBody::Bash(BashResult {
            backgrounded: false,
            exit_code: 1,
            stdout: String::new(),
            stderr: "boom".to_string(),
            truncated: false,
        });
        let outcome = Outcome::from_result(false, &body, "");
        assert!(!outcome.ok);
        assert_eq!(outcome.output, "boom");
    }

    /// What reads as a search that found nothing (t-168942) — a 1 with
    /// nothing on stderr, where the command's last program is `grep`,
    /// `egrep`, `fgrep`, `rg` or `git grep` — and what stays a failed step,
    /// among it every command whose 1 may be another program's (t-169195).
    #[test]
    fn only_a_search_that_ends_the_command_reads_as_one_that_found_nothing() {
        use super::search_found_nothing;
        for command in [
            "grep -n turnEnd ui/shell.js",
            "rg -n turnEnd ui",
            "egrep 'turn|end' ui/shell.js",
            "fgrep -x end ui/shell.js",
            "git grep -n turnEnd",
            "echo alpha | grep beta",
            "cd tree && grep -n \"a;b\" ui/a.js | head -20; sed -n 1,5p ui/b.js; grep -n end ui/c.js",
            // Without `pipefail` a pipe ends with its last program's code: the 1 is the search's either way.
            "cargo test 2>&1 | grep FAILED",
            "ls ui\nrg turnEnd ui",
            "cd tree && grep -n \"turnEnd\" ui/tests/window.mjs | head -20; sed -n 760,830p ui/tests/window.mjs; grep -n \"turnEnd\" ui/shell.js",
            "grep -rn foo src",
            "cd x && rg foo",
            "git grep -n foo -- '*.rs'",
            "cd a && cd b && grep -n end ui/c.js",
            "grep -n end ui/a.js || rg end ui",
        ] {
            assert!(search_found_nothing(command, 1, ""), "{command}");
        }
        for command in [
            "grep -n end ui/a.js | head -5",
            "grep -n end ui/a.js; false",
            "grep -n end ui/a.js && ls build",
            "! grep -n end ui/a.js",
            "timeout 5 grep end ui/a.js",
            "grep -n end ui/a.js 2>&1",
            "sh -c 'grep end ui/a.js'",
            "git log --grep end",
            "cat <<'EOF'\ngrep end\nEOF",
            "set -o pipefail; pytest -q | grep passed",
            "test -d build && grep foo build/log",
            "python3 s.py 2>/dev/null && grep foo out.txt",
            "make && cd build && grep -n end log",
            "test -f \\\n  grep",
            "test -d $(echo /missing | grep missing)",
            "test -f `find . | grep foo`",
            "python3 check.py # fail; grep ok",
            "false # fallback | rg foo",
        ] {
            assert!(!search_found_nothing(command, 1, ""), "{command}");
        }
        assert!(!search_found_nothing("grep -n end ui/a.js", 2, ""));
        assert!(!search_found_nothing("grep -n end ui/a.js", 1, "grep: ui/a.js: Permission denied"));
    }

    /// A 1 that reads as the search's and may be another program's
    /// (t-169435). The permission rules cut the `&` of `2>&1` and `&>file`
    /// like the one that sends a command to the background, so the walk back
    /// from the search goes on through an `&` to what stands before it; and
    /// under `set -e` the shell ends at the first command that fails. Every
    /// row read wrong is listed, each on a line of its own.
    #[test]
    fn a_1_behind_a_redirection_or_under_errexit_stays_a_failed_step() {
        use super::search_found_nothing;
        let failed = [
            "test -d build && cargo test 2>&1 | grep FAILED",
            "make -s && pytest 2>&1 | grep FAIL",
            "test -d build && make &>build.log | grep error",
            "set -e; test -d build; grep foo build/log",
            "set -eu\npytest -q\nrg WARN out.txt",
            "set -o errexit; diff -q a b; grep foo a",
        ];
        let found_nothing = [
            "cd tree && cargo test 2>&1 | grep FAILED",
            "sleep 1 & grep -n ready serve.log",
            "git reset --hard; git grep -n foo",
            "set -u; grep -n end ui/a.js",
        ];
        let misread: Vec<String> = failed
            .iter()
            .map(|command| (command, false))
            .chain(found_nothing.iter().map(|command| (command, true)))
            .filter(|(command, expected)| search_found_nothing(command, 1, "") != *expected)
            .map(|(command, _)| format!("misread: {command:?}"))
            .collect();
        assert!(misread.is_empty(), "\n{}", misread.join("\n"));
    }

    #[test]
    fn a_source_truncated_preview_uses_one_codex_elision_row() {
        let body = ToolResultBody::Bash(BashResult {
            backgrounded: false,
            exit_code: 0,
            stdout: (1..=8)
                .map(|line| format!("line{line}"))
                .collect::<Vec<_>>()
                .join("\n"),
            stderr: String::new(),
            truncated: true,
        });
        let mut group = ToolGroup::new(bash("a", "seq 8"));
        assert!(group.complete("a", Outcome::from_result(false, &body, "")));

        assert_eq!(
            plain(&group.lines(60, Duration::ZERO)),
            vec![
                edge(&done("Run(seq 8)"), "8+ lines", 60),
                result("line1"),
                "    line2".to_string(),
                "    … +5 lines".to_string(),
                "    line7".to_string(),
                "    line8".to_string(),
            ]
        );
    }
}

/// One row per call (t-48216): a status glyph, the verb, the target and the
/// call's result at the right edge — never folded into `Ran N commands`.
#[cfg(test)]
mod row_tests {
    use super::tests::{done, failed_call, result};
    use std::time::Duration;

    use runtime::message_stream::{
        BashResult, DiffHunk, DiffLine, DiffLineKind, DiffView, ToolResultBody,
    };

    use super::{Explored, Outcome, ToolCall, ToolGroup, ToolKind};
    use crate::tui::ansi::{Color, Line};

    const WIDTH: usize = 60;

    /// A `sed -n` the runtime ran as its read tool shows as that read, and
    /// neither the note meant for the model nor the tool's JSON reaches the
    /// person. A saved session also holds searches that ran this way, under
    /// the handler's name: those keep the row of their command.
    #[test]
    fn a_shell_read_the_runtime_ran_as_its_own_tool_shows_as_that_read() {
        let shown = |command: &str, tool: &str, json: &str| {
            let body = ToolResultBody::Bash(BashResult {
                backgrounded: false,
                exit_code: 0,
                stdout: format!(
                    "[zo] `{command}` ran as {tool} — the shell is for what the dedicated tools cannot do; call {tool} directly next time.\n{json}"
                ),
                stderr: String::new(),
                truncated: false,
            });
            let (kind, shown) = ToolKind::redirected_read(&body).expect("seen as the read it was");
            let text = super::body_text(&shown);
            assert!(text.contains("continue;"), "{text}");
            assert!(!text.contains("[zo]") && !text.contains("numLines"), "{text}");
            kind
        };
        let read = shown(
            "sed -n 15p src/parser.rs",
            "Read",
            r#"{"type":"text","file":{"filePath":"src/parser.rs","content":"continue;","numLines":1,"startLine":15,"totalLines":20}}"#,
        );
        assert!(
            matches!(&read, Some(ToolKind::Explore(items)) if matches!(items.as_slice(),
                [Explored::Read { name }] if name == "src/parser.rs")),
            "{read:?}"
        );
        let search = shown(
            "grep -n 'continue' src/parser.rs",
            "grep_search",
            r#"{"mode":"content","numFiles":1,"filenames":["src/parser.rs"],"content":"15:            continue;","numLines":1}"#,
        );
        assert!(search.is_none(), "{search:?}");
    }

    /// Any other shell output stays a shell result.
    #[test]
    fn a_shell_output_without_the_note_stays_a_command() {
        let body = ToolResultBody::Bash(BashResult {
            backgrounded: false,
            exit_code: 0,
            stdout: "[zo] built\n{}".to_string(),
            stderr: String::new(),
            truncated: false,
        });
        assert!(ToolKind::redirected_read(&body).is_none());
    }

    fn plain(lines: &[Line]) -> Vec<String> {
        lines.iter().map(Line::plain).collect()
    }

    /// `left`, then spaces, then `right` ending on the last column.
    fn edge(left: &str, right: &str, width: usize) -> String {
        let used = left.chars().count() + right.chars().count();
        format!("{left}{}{right}", " ".repeat(width.saturating_sub(used)))
    }

    fn ok(output: &str) -> Outcome {
        let body = ToolResultBody::Text {
            content: output.to_string(),
            truncated: false,
        };
        Outcome::from_result(false, &body, "")
    }

    fn numbered(count: usize) -> String {
        (1..=count)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn command(id: &str, command: &str) -> ToolCall {
        ToolCall::new(
            id.to_string(),
            ToolKind::Command {
                command: command.to_string(),
                background: false,
            },
        )
    }

    fn read(id: &str, name: &str) -> ToolCall {
        ToolCall::new(
            id.to_string(),
            ToolKind::Explore(vec![Explored::Read {
                name: name.to_string(),
            }]),
        )
    }

    #[test]
    fn a_read_and_a_search_are_two_rows_with_their_results_at_the_edge() {
        let mut group = ToolGroup::new(read("a", "src/app.py"));
        group.push(ToolCall::new(
            "b".to_string(),
            ToolKind::Explore(vec![Explored::Search {
                query: "do_(GET|POST)".to_string(),
                path: Some("src".to_string()),
            }]),
        ));
        assert!(group.complete("a", ok(&numbered(12))));
        assert!(group.complete("b", ok("src/app.py:7:    def do_GET(self):")));
        assert_eq!(
            plain(&group.lines(WIDTH, Duration::ZERO)),
            vec![
                edge(&done("Read(src/app.py)"), "12 lines", WIDTH),
                edge(&done("Search(\"do_(GET|POST)\" in src)"), "1 match", WIDTH),
            ]
        );
    }

    #[test]
    fn two_finished_commands_stay_two_rows_never_ran_two_commands() {
        let mut group = ToolGroup::new(command("a", "echo one"));
        group.push(command("b", "echo two"));
        assert!(group.complete("a", ok("one")));
        assert!(group.complete("b", ok("two")));
        let rows = plain(&group.lines(WIDTH, Duration::ZERO));
        assert!(rows.iter().all(|row| !row.contains("Ran 2")), "{rows:#?}");
        assert_eq!(
            rows,
            vec![
                edge(&done("Run(echo one)"), "1 line", WIDTH),
                result("one"),
                edge(&done("Run(echo two)"), "1 line", WIDTH),
                result("two"),
            ]
        );
    }

    #[test]
    fn a_failed_command_uses_the_failure_mark_and_names_its_exit_code() {
        let mut group = ToolGroup::new(command("a", "cargo test"));
        let body = ToolResultBody::Bash(BashResult {
            backgrounded: false,
            exit_code: 101,
            stdout: String::new(),
            stderr: "error: test failed".to_string(),
            truncated: false,
        });
        assert!(group.complete("a", Outcome::from_result(false, &body, "")));
        let rows = plain(&group.lines(WIDTH, Duration::ZERO));
        assert_eq!(rows[0], edge(&failed_call("Run(cargo test)"), "exit 101", WIDTH));
        assert_eq!(rows[1], result("error: test failed"));
    }

    #[test]
    fn a_running_call_spins_on_its_own_row() {
        let group = ToolGroup::new(read("a", "README.md"));
        let rows = plain(&group.lines(WIDTH, Duration::from_millis(250)));
        assert_eq!(rows.len(), 1, "{rows:#?}");
        let mut chars = rows[0].chars();
        let glyph = chars.next().expect("a status glyph");
        assert!(
            ('\u{2800}'..='\u{28ff}').contains(&glyph),
            "a running call spins a braille frame, got {glyph:?}"
        );
        assert_eq!(chars.as_str().trim_end(), " Read(README.md)");
    }

    #[test]
    fn the_spinner_advances_with_time() {
        let group = ToolGroup::new(read("a", "README.md"));
        let frames: std::collections::HashSet<char> = (0..12)
            .filter_map(|step| {
                let rows = plain(&group.lines(WIDTH, Duration::from_millis(step * 100)));
                rows[0].chars().next()
            })
            .collect();
        assert!(frames.len() > 1, "one frame forever is not a spinner: {frames:?}");
    }

    #[test]
    fn an_edit_row_counts_its_change_at_the_edge_and_hangs_its_diff_under_the_target() {
        let view = DiffView {
            old_path: Some("src/app.py".to_string()),
            new_path: Some("src/app.py".to_string()),
            language: None,
            hunks: vec![DiffHunk {
                old_start: 1,
                old_lines: 1,
                new_start: 1,
                new_lines: 2,
                lines: vec![
                    DiffLine {
                        kind: DiffLineKind::Added,
                        text: "import json".to_string(),
                    },
                    DiffLine {
                        kind: DiffLineKind::Context,
                        text: "TODOS = []".to_string(),
                    },
                ],
            }],
        };
        let mut group = ToolGroup::new(ToolCall::new(
            "e".to_string(),
            ToolKind::Edit {
                path: "src/app.py".to_string(),
                writes: None,
            },
        ));
        assert!(group.complete(
            "e",
            Outcome::from_result(false, &ToolResultBody::Diff(view), "src/app.py")
        ));
        let lines = group.lines(WIDTH, Duration::ZERO);
        assert_eq!(
            plain(&lines),
            vec![
                edge(&done("Edit(src/app.py)"), "+1 -0", WIDTH),
                result("1 + import json"),
                "    2   TODOS = []".to_string(),
            ]
        );
        let added = lines[0]
            .spans
            .iter()
            .find(|span| span.text == "+1")
            .expect("the added count");
        let removed = lines[0]
            .spans
            .iter()
            .find(|span| span.text == "-0")
            .expect("the removed count");
        assert_eq!(added.style.fg, Some(Color::GREEN));
        assert_eq!(removed.style.fg, Some(Color::RED));
    }

    #[test]
    fn each_edit_in_a_group_hangs_its_own_diff() {
        fn added(path: &str, texts: &[&str]) -> ToolResultBody {
            ToolResultBody::Diff(DiffView {
                old_path: Some(path.to_string()),
                new_path: Some(path.to_string()),
                language: None,
                hunks: vec![DiffHunk {
                    old_start: 1,
                    old_lines: 0,
                    new_start: 1,
                    new_lines: u32::try_from(texts.len()).expect("a short hunk"),
                    lines: texts
                        .iter()
                        .map(|text| DiffLine {
                            kind: DiffLineKind::Added,
                            text: (*text).to_string(),
                        })
                        .collect(),
                }],
            })
        }
        let edit = |id: &str, path: &str| {
            ToolCall::new(id.to_string(), ToolKind::Edit { path: path.to_string(), writes: None })
        };
        let mut group = ToolGroup::new(edit("a", "alpha.txt"));
        group.push(edit("b", "beta.txt"));
        let alpha = added("alpha.txt", &["alpha one", "alpha two"]);
        let beta = added("beta.txt", &["beta one"]);
        assert!(group.complete("a", Outcome::from_result(false, &alpha, "alpha.txt")));
        assert!(group.complete("b", Outcome::from_result(false, &beta, "beta.txt")));
        assert_eq!(
            plain(&group.lines(WIDTH, Duration::ZERO)),
            vec![
                edge(&done("Edit(alpha.txt)"), "+2 -0", WIDTH),
                result("1 + alpha one"),
                "    2 + alpha two".to_string(),
                edge(&done("Edit(beta.txt)"), "+1 -0", WIDTH),
                result("1 + beta one"),
            ]
        );
    }

    #[test]
    fn a_path_inside_the_working_directory_is_shown_relative_to_it() {
        let absolute = std::env::current_dir()
            .expect("a working directory")
            .join("src")
            .join("app.py");
        let mut group = ToolGroup::new(read("a", &absolute.display().to_string()));
        assert!(group.complete("a", ok("x")));
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(
            plain(&group.lines(WIDTH, Duration::ZERO))[0],
            edge(&done(&format!("Read(src{sep}app.py)")), "1 line", WIDTH)
        );
    }

    #[test]
    fn compact_preview_tracks_unfinished_lines_without_committing_them() {
        let id = "compact-progress";
        let handle = runtime::live_output::register(Some(id));
        let writer = handle.writer();
        let mut group = ToolGroup::new(command(id, "cargo test"));
        let rows = |group: &ToolGroup| plain(&group.turns_live_rows(80, Duration::ZERO, false));
        writer.append_stdout(b"start");
        assert!(rows(&group).last().unwrap().ends_with("│ start"));
        writer.append_stdout(b"ed\r\n\x1b[31m10%\x1b[m\r");
        let before = rows(&group);
        assert!(before[1].ends_with("│ started") && before[2].ends_with("│ 10%"), "{before:?}");
        writer.append_stdout(b"20%\r");
        let after = rows(&group);
        assert_eq!(before.len(), after.len());
        assert!(after[2].ends_with("│ 20%"), "{after:?}");
        writer.append_stderr(b"warning\n");
        assert!(rows(&group).iter().any(|s| s.ends_with("│ warning")));
        drop(handle);
        assert!(group.complete(id, ok("finished")));
        let history = plain(&group.turns_committed_rows(80, false)).join("\n");
        assert!(history.contains("started") && history.contains("warning"), "{history}");
        assert!(!history.contains("10%") && !history.contains("20%"), "{history}");
    }

    #[test]
    fn compact_preview_follows_the_tail_past_the_byte_limit() {
        let id = "compact-rolling-tail";
        let handle = runtime::live_output::register(Some(id));
        let writer = handle.writer();
        let group = ToolGroup::new(command(id, "cargo test"));
        let rows = || plain(&group.turns_live_rows(48, Duration::ZERO, false));
        writer.append_stdout(b"one\ntwo\nthree\n");
        let first = rows();
        writer.append_stdout(&[b'x'; super::LIVE_TAIL_BYTES + 8]);
        writer.append_stdout(" 진행".as_bytes());
        let live = rows();
        assert!(live.last().unwrap().ends_with("진행"), "{live:?}");
        writer.append_stdout(b"\nfinished\n");
        let tail = rows();
        assert_eq!(&first[1..], &tail[1..4]);
        assert!(tail.last().unwrap().ends_with("⋮ finished"), "{tail:?}");
        assert_eq!(tail, rows());
        assert!(tail.len() <= 1 + super::LIVE_TAIL_ROWS);
        writer.append_stderr(b"pending");
        writer.append_stdout(b"next\n");
        let both = rows();
        assert!(both.iter().any(|line| line.ends_with("next")), "{both:?}");
        assert!(both.last().unwrap().ends_with("pending"), "{both:?}");
        let cold = ToolGroup::new(command(id, "cargo test"));
        writer.append_stdout(b"a\nb\nc\nd\n");
        writer.append_stderr(b"\n");
        let cold = plain(&cold.turns_live_rows(48, Duration::ZERO, false));
        assert_eq!(cold.len(), 1 + super::LIVE_TAIL_ROWS, "{cold:?}");
    }

    #[test]
    fn a_running_command_shows_the_tail_of_its_live_output_and_names_itself_once() {
        let handle = runtime::live_output::register(Some("toolu_row_tail"));
        handle
            .writer()
            .append_stdout(b"test_create ... ok\ntest_list ... ok\ntest_delete ... ok\ntest_update ... ok\n");
        let group = ToolGroup::new(command(
            "toolu_row_tail",
            "for t in create list delete update; do echo test_$t ... ok; done",
        ));
        let rows = plain(&group.lines(100, Duration::from_secs(7)));
        assert_eq!(
            rows.iter().filter(|row| row.contains("for t in create")).count(),
            1,
            "{rows:#?}"
        );
        assert!(rows.iter().any(|row| row == "  │ test_delete ... ok"), "{rows:#?}");
        assert!(rows.iter().any(|row| row == "  │ test_update ... ok"), "{rows:#?}");
        drop(handle);
    }

    #[test]
    fn body_text_uses_source_truncation_note() {
        assert_eq!(
            super::body_text(&ToolResultBody::Text {
                content: "out\n".to_string(),
                truncated: false,
            }),
            "out"
        );
        assert_eq!(
            super::body_text(&ToolResultBody::Text {
                content: "out\n".to_string(),
                truncated: true,
            }),
            "out\n… +1 lines"
        );
        assert_eq!(
            super::body_text(&ToolResultBody::Text {
                content: "\n\n".to_string(),
                truncated: true,
            }),
            "… +1 lines"
        );
    }

}
