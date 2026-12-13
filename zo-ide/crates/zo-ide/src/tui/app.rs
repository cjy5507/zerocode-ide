//! 대화형 프런트의 상태기계 — 부팅 카드부터 턴 구동까지.
//!
//! 엔진 경계는 그대로다: [`PlainSession`] 이 턴을 돌리고 `RenderBlock` 채널이
//! 화면 재료를 준다. 이 파일은 그 재료를 [`super::cells`] 로 셀을 만들어
//! [`super::painter::Painter`] 에 넘기고, 키보드를 컴포저·다이얼로그로 나른다.
//!
//! 화면 상태(`Ui`)와 세션은 **다른 구조체**다. 턴 future 가 세션을 빌린 채
//! 도는 동안에도 shimmer 프레임을 그려야 하는데, 한 구조체 안에 있으면
//! 빌림이 겹친다.
//!
//! 인터럽트 규칙은 codex 와 같다 — 턴 중에는 Esc·Ctrl-C 가 취소,
//! 유휴에서 컴포저가 비어 있으면 Ctrl-C 두 번이 종료, 비어 있지 않으면
//! 한 번은 지우기다.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine;
use core_types::usage::TokenUsage;
use crossterm::event::{
    DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers,
};
use crossterm::execute;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use futures_util::StreamExt;
use runtime::message_stream::anthropic::tools::{
    format_indirected_tool_result, format_tool_result_from_raw, preview_summary,
    preview_tool_input, tool_input_print,
};
use runtime::message_stream::{
    AgentResultStatus, BlockIdGen, NotificationRoad, PermissionDecision, RenderBlock, SystemLevel,
    ToolCallId, ToolCallStatus, ToolPresentation, ToolPreview, ToolResultBody,
};
use runtime::PermissionMode;

use super::agents;
use super::bell;
use super::transcript;
use super::tty;
use super::ansi::{Line, Style};
use super::cells::{self, MarkdownStream};
use super::clipboard_paste::paste_image_to_temp_png;
use super::composer::{Composer, EffortTier, StashAction, Submission};
use super::fast;
use super::input::TerminalEvents;
use super::footer_hints::{EnterKey, FooterHints, HintMode};
use super::keymap::{self, Action};
use super::models;
use super::model_menu::{self, ModelMenu};
use crate::session::model_setup::{ModelSetup, SelectionScope};
use super::painter::{Painter, MIN_ROWS};
use super::palette::OscReplyGuard;
use super::pending_input::PendingInputs;
use super::permissions::{self, active_permission_label, permission_rank};
use super::question;
use super::sessions;
use super::shortcuts;
use super::warnings;
use super::mention::{self, MentionKey, Mentions};
use super::slash;
use super::start;
use super::summary::{self, SessionSummary};
use super::thinking;
use super::tools::{Outcome, RetryKey, ToolCall, ToolGroup, ToolKind, ToolOutcomeKind};
use super::view::{
    self, Dialog, Frame, Picker, PickerRow, Popup, PopupRow, Status, StatusDetailsCapitalization,
    STATUS_DETAILS_DEFAULT_MAX_LINES,
};
use crate::effort::Effort;
use crate::autonomy::driver::{self, wait_for_wakeup, LoopTurnEnd, TurnOutcome};
use crate::autonomy::loops::LoopTurn;
use crate::autonomy::scheduler::now_unix_ms;
use crate::goal;
use crate::ide::args::RenderFlags;
use crate::ide::channel::state::Command;
use crate::ide::channel::wire::ResolvedBy;
use crate::ide::events::{self, PromptKind};
use crate::ide::prompt::PendingPrompt;
use crate::ide::reporter::HookReporter;
use crate::ide::run_loop::ExitReason;
use crate::session::plain_session::{
    CompactReport, HarnessDisplay, LaunchFlags, OpenOptions, PlainSession, ReplayCut, ReplayItem,
};
use crate::session::route_fact::{RouteFact, RouteFactReceiver};
use crate::session::stream::{TurnAborted, TurnVerdict};
use crate::session::file_search::{FileSearchManager, FileSearchResult};
use tools::{MentionAnswer, MentionAsk, MentionCandidate, MentionRerank, MentionSurface};
use crate::session::pulse::Pulse;
use crate::session::subagent_progress::{SubagentProgress, SubagentProgressWatcher};
use crate::session::turn_scaffold::TurnScaffold;
use crate::session::{AgentCompletionPump, AgentFollowup};
use crate::slash::Slash;

/// 움직이는 화면의 샘플링 간격.
///
/// codex 는 이 둘을 **다른 케이던스**로 돌린다: shimmer 는 32ms
/// (`status_indicator_widget.rs:246`), effort 전환 줄은 33ms
/// (`bottom_pane/effort_status_line.rs`). 우리 드라이브 루프는 티커가 하나라
/// 둘 중 하나를 골라야 하는데, **32ms 쪽이 맞다** — shimmer 는 이 틱이 곧
/// 케이던스지만 effort 이펙트는 벽시계로 자기 구간을 재므로
/// (`elapsed_at`), 조금 자주 표본을 떠도 620/700/360/340/480 타임라인은
/// 한 밀리초도 움직이지 않는다. 반대로 33ms 를 고르면 shimmer 만 실측에서
/// 밀린다.
const FRAME_TICK: Duration = Duration::from_millis(32);

/// How often zo asks the pty for its size and whose it is while a turn or a
/// compaction runs (see [`Ui::reconcile_size`]). One `TIOCGWINSZ` a second is
/// nothing; a viewport parked mid-screen for an hour because a resize signal
/// never arrived is what it prevents. The loops that own this poll have their
/// 32 ms frame tick awake anyway.
const SIZE_POLL: Duration = Duration::from_secs(1);
/// 유휴 zo 가 아무것도 돌지 않을 때 터미널(크기·전경)을 다시 살피는 간격의
/// 상한. 돌고 있는 것이 있으면 세션의 박동([`Pulse`])이 초당 한 번 살피게 하고,
/// 깨어날 때마다([`Ui::tend_terminal`] 을 부르는 반복 머리) 그 자리에서도
/// 살핀다. 이 간격은 **아무 사건도 없을 때**의 상한이다 — SIGWINCH 가 끝내
/// 안 온 리사이즈나, 유휴 중에 전경 그룹을 가로챈 프로세스가 이 안에 바로잡힌다.
/// 초당 한 번이던 것이 깨움만 3.2/s 를 만들었다(t-17057). 한 번의 틱은 창의 깨움
/// 서넛으로 세어져(타이머를 쥔 워커와 메인 스레드) 10초 간격은 0.5/s 언저리였다 —
/// 목표(0.5/s 이하)에 여유가 없어 30초로 늘렸다.
const IDLE_TEND: Duration = Duration::from_secs(30);
/// Ignore quit-shaped control noise while a freshly rendered pane settles.
///
/// The window can finish a pointer-driven launch while terminal protocol
/// replies and the hidden input sink are still crossing. Eight hundred
/// milliseconds bounds that machine handoff below the existing one-second
/// human double-interrupt gesture.
const STARTUP_QUIT_GRACE: Duration = Duration::from_millis(800);
/// 유휴에서 Ctrl-C 두 번이 이 안에 오면 종료.
const DOUBLE_INTERRUPT_WINDOW: Duration = Duration::from_secs(1);
/// The numbered pickers' footer (`/model`'s two stages, `/permissions`) —
/// codex `bottom_pane/popup_consts.rs::standard_popup_hint_line`.
const PICKER_FOOTER: &str = "Press enter to confirm or esc to go back";

/// Measure the worktree identity that `ZeroCode` recorded at creation time.
///
/// This runs once when a TUI session is attached (and once more on `/resume`),
/// never from paint. `symbolic-ref` rejects detached HEADs, while requiring the
/// `wt/` namespace and its `branch.<name>.base` record keeps ordinary checkouts
/// and repositories that happen to have an upstream out of `ZeroCode` chrome.
#[cfg(test)]
fn worktree_context(cwd: &Path) -> Option<String> {
    worktree_context_of(cwd, &checked_out_branch(cwd)?)
}

/// The branch `cwd` has checked out; `None` for a detached HEAD or no repository.
fn checked_out_branch(cwd: &Path) -> Option<String> {
    git_value(cwd, &["symbolic-ref", "--quiet", "--short", "HEAD"])
}

fn worktree_context_of(cwd: &Path, branch: &str) -> Option<String> {
    if !branch.starts_with("wt/") {
        return None;
    }
    let key = format!("branch.{branch}.base");
    let base = git_value(cwd, &["config", "--get", &key])?;
    Some(format!("{branch} ← {base}"))
}

/// The footer's location for the session in `cwd_path`, shown as `cwd`: the
/// folder with `ZeroCode`'s worktree identity before it when the checkout has
/// one, and an ordinary checkout's branch after it,
/// `~/work/acme-api (fix/blank-lines)`. Measured where a session is attached
/// and where a turn ends, never from paint.
fn session_location(cwd_path: &Path, cwd: &str) -> String {
    let branch = checked_out_branch(cwd_path);
    let context = branch.as_deref().and_then(|branch| worktree_context_of(cwd_path, branch));
    let location = view::footer_location(cwd, context.as_deref());
    match branch.filter(|_| context.is_none()) {
        Some(branch) => format!("{location} ({branch})"),
        None => location,
    }
}

fn git_value(cwd: &Path, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    let value = crate::util::ansi::sanitize_inline(stdout.lines().next()?.trim());
    (!value.is_empty()).then_some(value)
}

/// Minimum interval between coalesced streaming frame draws (~60 FPS cap).
const STREAM_FRAME_INTERVAL: Duration = Duration::from_millis(16);

/// Max queued `RenderBlock` items absorbed in one `select!` wake before
/// yielding back so keyboard interrupts (`Esc`) and IDE commands never starve.
const BLOCK_COALESCE_BATCH: usize = 64;

/// `RenderBlock` 이 TUI 에 닿은 순서를 남기는 opt-in 계측 파일.
///
/// 값은 로그 파일 경로다. 환경변수가 없으면 파일도 락도 만들지 않는다.
/// stdout/stderr 를 쓰지 않는 이유는 전체 화면 PTY 바이트와 계측을 섞지 않고,
/// 두 실행의 화면 타이밍을 같은 방식으로 비교하기 위해서다.
const PROFILE_TOOL_RESULTS_ENV: &str = "ZO_PROFILE_TOOL_RESULTS";
static PROFILE_TOOL_RESULTS: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();

/// TUI 가 열릴 수 있는 화면인지. 아니면 호출자가 파이프 경로로 되돌린다.
#[must_use]
pub fn terminal_is_usable() -> bool {
    crossterm::terminal::size().is_ok_and(|(cols, rows)| cols >= 20 && rows >= MIN_ROWS)
}

/// 대화형 프런트를 끝까지 돈다.
pub async fn run(
    session: PlainSession,
    flags: RenderFlags,
) -> Result<ExitReason, Box<dyn std::error::Error>> {
    Box::pin(run_with_last_message(session, flags, None)).await
}

/// [`run`] 에 `--last-message` 의 목적지를 더한 것.
///
/// 대화형 프런트에도 있는 이유는 계약이기 때문이다 — 같은 플래그가 파이프
/// 에서는 답을 남기고 터미널에서는 안 남기면, 그건 플래그가 아니라 우연이다.
pub async fn run_with_last_message(
    session: PlainSession,
    flags: RenderFlags,
    last_message: Option<std::path::PathBuf>,
) -> Result<ExitReason, Box<dyn std::error::Error>> {
    // This is the interactive main session, so an `Agent` call that omits
    // `background` detaches.
    //
    // The tool's own description promises exactly that ("Detached by default
    // in the interactive main session"), and the dispatcher
    // already defers to this cell — but nothing outside tests ever set it, so
    // every omitted `background` blocked. A blocking spawn pins the whole turn
    // for as long as the child runs, and while a turn is pinned inside a tool
    // there is no boundary to fold a steer into: the user types, sees
    // "steer queued", and the model does not answer for minutes. That is the
    // symptom this one line fixes.
    //
    // Only here. A sub-agent executor gets a fresh `ToolContext`, and a piped
    // or headless run has no REPL to re-inject a detached result into — both
    // keep the blocking default, or the child's report would be lost.
    session.set_background_agent_default(true);
    enable_raw_mode()?;
    let _ = execute!(std::io::stdout(), EnableBracketedPaste);
    // 상태기계 future 는 30KB 남짓이다 — select! 가 그걸 스택에 얹으면
    // 재귀 호출부에서 부담이 되므로 힙에 둔다.
    let outcome = match App::new(session, thinking_flags(flags)) {
        Ok(app) => Box::pin(app.drive()).await,
        Err(error) => Err(error),
    };
    let _ = execute!(std::io::stdout(), DisableBracketedPaste);
    let _ = disable_raw_mode();
    let (reason, summary, last_answer) = outcome?;
    crate::ide::run_loop::write_last_message(last_message.as_deref(), &last_answer);
    print_exit_summary(summary);
    Ok(reason)
}

/// 종료 요약을 **cooked 모드로 돌아온 뒤**에 찍는다 — codex `main.rs` 도
/// `run_main` 이 끝난 다음에 찍는다. raw 모드에서 찍으면 tty 의 ONLCR 이 없어
/// `\n` 이 `\r\n` 이 되지 않고 둘째 줄이 계단으로 밀린다.
///
/// 터미널이 이미 닫혔으면 쓰기가 실패하고, 그것으로 끝이다
/// ([`SessionSummary::write_exit_lines`]).
fn print_exit_summary(summary: Option<SessionSummary>) {
    if let Some(summary) = summary {
        let _ = summary.write_exit_lines(&mut std::io::stdout().lock(), !crate::render::no_color_env());
    }
}

/// What a teammate pane's whole life came to (t-2513 §2.2): why it left and
/// how many turns it answered. The per-turn results are already on disk —
/// the loop writes each `result-<n>.json` the moment its turn ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TeammateLife {
    pub reason: runtime::subagent_panes::CloseReason,
    pub turns: u32,
}

/// Run a parent's brief as its teammate: the first turn, then idle for the
/// parent's next words, until something ends the pane.
///
/// The same front-end a person drives, deliberately: the whole point of a
/// teammate pane is that its work is watchable and interruptible, so this is
/// not a headless runner with a TUI painted over it. It differs from [`run`]
/// in three places — the first turn arrives from a brief instead of from the
/// keyboard, later turns arrive over the events channel (`session.steer`),
/// and the process leaves when its parent closes it, its parent's channel
/// disappears, its idle budget runs out, or a person at its keyboard leaves
/// (`crate::teammate`).
pub async fn run_teammate(
    session: PlainSession,
    flags: RenderFlags,
    prompt: String,
    banner: String,
    lifecycle: crate::teammate::Lifecycle,
) -> Result<TeammateLife, Box<dyn std::error::Error>> {
    enable_raw_mode()?;
    let _ = execute!(std::io::stdout(), EnableBracketedPaste);
    let outcome = match App::new(session, thinking_flags(flags)) {
        Ok(app) => Box::pin(app.drive_teammate(prompt, banner, lifecycle)).await,
        Err(error) => Err(error),
    };
    let _ = execute!(std::io::stdout(), DisableBracketedPaste);
    let _ = disable_raw_mode();
    let (summary, life) = outcome?;
    print_exit_summary(summary);
    Ok(life)
}

/// The interactive front's `show_thinking`: the flag when it was given,
/// else the person's `showThinking` setting, else
/// [`thinking::SHOW_BY_DEFAULT`]. The pipe front keeps the flag's own
/// default — `codex exec` runs with reasoning summaries off, and its golden
/// bytes say so. The same read of the settings fixes the screen's look
/// ([`super::style::init`]) before the first frame.
fn thinking_flags(flags: RenderFlags) -> RenderFlags {
    let preferences = crate::preferences::load();
    super::style::init(&preferences);
    super::theme::init(&preferences);
    super::ground::init(&preferences);
    RenderFlags {
        show_thinking: flags.show_thinking
            || preferences.show_thinking.unwrap_or(thinking::SHOW_BY_DEFAULT),
        ..flags
    }
}

/// 지금 열려 있는 스트리밍 세그먼트.
#[derive(Debug)]
enum Segment {
    None,
    Text(u64, MarkdownStream),
    Reasoning(u64, MarkdownStream),
}

/// announce 된 도구 호출 — 결과 블록이 이름과 대상 경로를 되찾는다.
///
/// 시간은 여기 없다. 도는 셀 자체가 [`ToolGroup`] 안에서 제 시작 시각을 들고
/// 있고(codex `ExecCall::start_time`), 걸린 시간은 codex 의 커밋된 셀 문법에
/// 아예 나오지 않는다.
#[derive(Debug)]
struct PendingTool {
    name: String,
    /// Effective inner name used to format a `CapabilityInvoke` result.
    result_name: String,
    detail: String,
    /// Edit·Write 의 대상 — 결과 diff 에 경로가 없을 때의 폴백.
    path: String,
    /// Typed preview kind retained for an orphaned result.
    kind: ToolKind,
    /// Successful internal preparation stays available in the transcript only.
    presentation: ToolPresentation,
}

impl PendingTool {
    /// Whether the call becomes a step of the turn's work when it ends. Known
    /// when it starts: internal preparation that goes through (`ToolSearch`,
    /// a skill read) leaves the screen, and so do a question's call and a
    /// submitted plan, which are said as their own cells. One that fails is
    /// a step after all.
    fn stays_a_step(&self) -> bool {
        self.presentation != ToolPresentation::TransientOnSuccess
            && self.result_name != ASK_USER_QUESTION_TOOL
            && self.result_name != PLAN_SUBMISSION_TOOL
    }
}

#[derive(Debug)]
struct QuietLoopCell {
    loop_id: String,
    lines: Vec<Line>,
}

#[derive(Clone, Copy)]
enum LiveSlotRequest<'a> {
    Tool(&'a ToolKind),
    Quiet(&'a str),
}

/// 사람의 답을 기다리는 프롬프트와 그 화면.
struct Parked {
    prompt: PendingPrompt,
    screen: ParkedScreen,
    /// IDE 이벤트 채널에 등록된 프롬프트 id — 패인과 IDE 모달이 같은 id 를 본다.
    prompt_id: Option<u64>,
}

/// 파킹된 프롬프트가 뷰포트에 세우는 화면. codex 도 이 둘을 다른 위젯으로
/// 그린다 — 권한은 `bottom_pane/approval_overlay.rs`(번호 다이얼로그),
/// 질문은 `bottom_pane/request_user_input/`(진행 줄 + 시안 질문 + 힌트 푸터).
enum ParkedScreen {
    Dialog(Dialog),
    Question(Box<view::Question>),
}

/// 떠 있는 `/permissions` 피커 — codex의 approval preset 행을 기존 zo 권한
/// 모드로 되돌릴 매핑을 함께 든다.
struct PermissionPicker {
    modes: Vec<PermissionMode>,
    view: Picker,
}

/// 떠 있는 `/theme` 피커. The theme under the cursor is on while it is up —
/// a move turns it on at once — so the picker keeps what to go back to.
/// Letters typed narrow the list to the themes they are found in, and once
/// one is typed a digit narrows it too instead of picking a row.
struct ThemePicker {
    /// Every theme there was when the picker opened, in the list's order.
    /// Narrowing asks this list: the themes folder is not read again while
    /// the picker is up.
    all: Vec<ThemeEntry>,
    /// The theme of each row, in the rows' order: every theme, or the ones
    /// `query` is found in. Empty when it is found in none.
    entries: Vec<ThemeEntry>,
    /// What was typed to narrow the list; empty when nothing was.
    query: String,
    view: Picker,
    /// The theme in use when the picker opened: what esc goes back to.
    original: super::theme::Theme,
    /// Whether `original` is a named theme this screen draws, which a change
    /// of the terminal's theme leaves as it is: its row says so.
    pinned: bool,
}

impl ThemePicker {
    /// The theme under the cursor — `None` when no theme matches the query.
    fn under_cursor(&self) -> Option<&ThemeEntry> {
        self.entries.get(self.view.selected)
    }

    /// Narrow the list to the themes `query` is found in, in the whole
    /// list's order, and say the query and the count in the row under the
    /// title. The cursor stays on the theme that is on — the one under it,
    /// or the one the picker opened on when there was no row — while that
    /// theme is still listed, and goes to the first row when it is not.
    fn narrow(&mut self, query: String) {
        let on = self
            .under_cursor()
            .map_or(self.original.name.as_str(), |entry| entry.slug.as_str())
            .to_string();
        self.entries = theme_entries_matching(&self.all, &query);
        self.query = query;
        self.view.rows = theme_picker_rows(&self.entries, &self.original.name, self.pinned);
        self.view.selected = self
            .entries
            .iter()
            .position(|entry| entry.slug == on)
            .unwrap_or(0);
        self.view.note =
            super::strings::theme_picker_note(&self.query, self.entries.len(), self.all.len());
    }

    /// The rows under the list: the sample in the theme that is on now, and
    /// above it — when no theme matches the query — the one faded line that
    /// says so. The line stands where the list would: the frame draws these
    /// rows under the choices, and there are none.
    fn sample(&self) -> Vec<Line> {
        let mut rows = Vec::new();
        if self.entries.is_empty() {
            rows.push(Line::new(vec![super::ansi::Span::dim(
                super::strings::theme_no_match(&self.query),
            )]));
            rows.push(Line::empty());
        }
        rows.extend(view::theme_preview());
        rows
    }
}

/// One theme as the `/theme` picker lists it: what its row is made of
/// (`theme_picker_rows`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct ThemeEntry {
    slug: String,
    /// The name the row shows: the theme's visible name, and `terminal` for
    /// the terminal's own colours.
    label: String,
    /// How many mistakes the theme's file held when the themes folder was
    /// read — none for a file without one and for a built-in theme.
    problems: usize,
    is_terminal: bool,
    tone: Option<&'static str>,
    swatch: Vec<(u8, u8, u8)>,
}

/// 턴 중에 눌렀지만 지금 돌 수 없는 일 — 턴이 끝나면 [`App`] 이 푼다.
///
/// codex 는 턴 중에도 `/model`·`/permissions`·`/status` 를 바로 돌린다
/// (`slash_command_blocked_by_active_task` + `available_during_task`). zo 는
/// 턴이 도는 동안 세션을 **턴 task 가 통째로 가져가므로** 화면만 만지는 것
/// (피커 열기·단축키 카드)은 즉시 하고, 세션을 만져야 하는 것은 여기 담아
/// 턴 직후에 돌린다 — 사용자에게는 codex 와 같은 순간에 반응하고 결과가 다음
/// 턴부터 적용된다.
enum Deferred {
    /// Model or effort changes take effect on the next turn.
    Choice(Choice),
    /// `/fast` 피커가 즉시 표시한 serving-tier 전환.
    Fast(bool),
    /// `/permissions` 피커가 즉시 표시한 permission-mode 전환.
    Permission(PermissionMode),
    /// 세션을 만져야 하는 슬래시 한 줄.
    Slash {
        command: Slash,
        arg: String,
    },
    /// `/resume` 피커가 턴 중에 고른 세션 id.
    Resume(String),
}

enum Choice {
    Model(ModelSetup),
    Effort(Effort),
}

/// 한 키가 남긴 일.
enum KeyOutcome {
    Nothing,
    Submitted(Submission),
    /// `/model` 피커가 확정한 모델과 effort. 세션을 만지는 일이라 화면이 아니라
    /// [`App`] 이 처리한다.
    Chosen(ModelSetup),
    /// `/permissions` 피커가 고른 zo 권한 모드.
    Permission(PermissionMode),
    /// `/resume` 피커가 고른 세션 id. 세션을 갈아 끼우는 일이라 [`App`] 이 한다.
    Resumed(String),
    /// Codex's fixed Alt+A binding: open this session's running-agent overview.
    OpenAgents,
    Recovery(String, zerocode_core::conversation_control::Action),
    ReviewChanges(u32),
    CancelOpening,
    /// `ctrl+o`: the conversation's other view. The session's saved turns are
    /// drawn again, so [`App`] does it.
    TurnView,
    Redraw,
    StepEffort(i8),
}

/// What stands in the footer's place for a while — codex's bottom-pane views
/// that are not popups: the `?` card over the composer, or the F2 viewer in
/// the composer's place. One at a time.
enum FooterView {
    Shortcuts,
    Page(warnings::Viewer),
}

/// Mutually exclusive viewport overlays; [`Parked`] always preempts these.
enum ViewportOverlay {
    Model(Box<ModelMenu>),
    Sessions(sessions::SessionPicker),
    Permissions(PermissionPicker),
    Theme(Box<ThemePicker>),
    Agents(Box<agents::Overview>),
    Footer(FooterView),
    Transcript(transcript::Transcript),
    Recovery(super::recovery::View),
}

/// 화면 쪽 상태 전부.
/// Whether the current text cell's head has been checked for an imitated
/// `[earlier reasoning]` label: still holding its first bytes, or past that.
#[derive(Debug)]
enum PassportGate {
    Holding(String),
    Passed,
}

impl Default for PassportGate {
    fn default() -> Self {
        Self::Holding(String::new())
    }
}

#[derive(Default)]
struct SubagentWave {
    seen: HashMap<String, String>,
    completed_ids: HashSet<String>,
    completed: Vec<String>,
    running: usize,
}

impl SubagentWave {
    fn refresh(&mut self, progress: &[SubagentProgress]) {
        let active_ids: HashSet<&str> =
            progress.iter().map(|agent| agent.agent_id.as_str()).collect();
        for (id, label) in &self.seen {
            if !active_ids.contains(id.as_str()) && self.completed_ids.insert(id.clone()) {
                self.completed.push(label.clone());
            }
        }
        for agent in progress {
            self.seen.insert(agent.agent_id.clone(), agent.label.clone());
            if self.completed_ids.remove(&agent.agent_id) {
                self.completed.retain(|label| label != &agent.label);
            }
        }
        self.running = progress.len();
    }

    fn summary(&self) -> Option<String> {
        (self.running > 0).then(|| super::strings::helper_wave(self.seen.len(), self.running))
    }

    fn sticky_completed_rows(&self) -> impl Iterator<Item = String> + '_ {
        self.completed
            .iter()
            .map(|label| format!("✓ {}", crate::util::ansi::sanitize_inline(label)))
    }
}

enum PublishedActivity {
    Never,
    Value(Option<events::ActivityCard>),
}

/// What history took last — a tool cell's rows, or any other cell's
/// ([`Ui::commit_group`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HistoryTail {
    ToolCell,
    Answer,
    /// The person's words on their band, whose last row is blank: the cell
    /// that follows leaves off the gap row it opens with (the marks look).
    UserBand,
    Other,
}

// Its booleans are separate facts about the session — work was done, the
// usage is known, fast mode is on, thinking is one row — not states of one
// machine.
#[allow(clippy::struct_excessive_bools)]
struct Ui {
    flags: RenderFlags,
    painter: Painter<std::io::Stdout>,
    paint_probe: Option<std::fs::File>,
    composer: Composer,
    /// Turn-time input is bottom-pane state until it actually becomes a user
    /// turn. Enter steers and Tab queues; neither is optimistic history.
    pending_input: PendingInputs,
    /// History handed over since the last frame, inserted once that frame has
    /// sized the head — see [`Ui::history`].
    pending_history: Vec<Line>,
    /// The head of a text cell, held until it is known not to be an imitated
    /// `[earlier reasoning]` label — see [`Ui::absorb_passport_label`].
    passport_gate: PassportGate,
    segment: Segment,
    /// `MarkdownStream::drawn()` count observed at the last `commit_stream()`.
    segment_drawn: usize,
    /// Answer text that came and is not drawn yet ([`super::reveal`]).
    reveal: super::reveal::Reveal,
    /// The open answer has ended, and closes once what it held is out.
    text_closing: bool,
    /// announce 된 채 결과를 기다리는 호출들.
    tools: HashMap<String, PendingTool>,
    /// Calls already represented by an append-only history cell this turn.
    ///
    /// A late duplicate result cannot edit that cell, but it must not create a
    /// second orphan cell either. The set is cleared at each turn boundary, so
    /// its size is bounded by one turn's calls.
    committed_tool_calls: HashSet<String>,
    /// Announced calls the live cell could not seat, in announce order.
    ///
    /// zo announces a message's whole batch before any result, and the
    /// viewport has one live cell. A call of another kind used to take the
    /// slot from a cell whose calls were still running, closing them as
    /// failed — four successful edits drawn as `✘ Failed to apply patch`
    /// because a `bash` was announced after them (t-3063). Now it waits
    /// here and is seated when the cell finishes ([`Ui::seat_waiting_tools`]);
    /// a result that arrives first lands as its own committed cell.
    unseated: VecDeque<ToolCall>,
    /// 아직 히스토리로 안 내려간 도구 셀 — codex `transcript.active_cell` 에
    /// 앉는 `ExecCell` 하나다. 전부 성공으로 끝나도 닫지 않는다: 다음 명령이
    /// 와서 `Ran N commands` 로 접힐 수 있게 열어 둔다
    /// (`exec_cell/model.rs::should_flush`).
    tool_cell: Option<ToolGroup>,
    /// A consecutive noop streak stays in the viewport's one mutable cell.
    /// The line is committed only when unrelated history needs the slot.
    quiet_loop_cell: Option<QuietLoopCell>,
    /// History produced by an iteration that may still report `noop:true`.
    /// It remains off scrollback until the receipt resolves that question.
    quiet_candidate: Option<Vec<Line>>,
    /// This turn performed concrete exec/MCP/edit work and earns a final rule.
    had_work_activity: bool,
    context_window: ModelWindow,
    /// Successful spawn-family results in this foreground turn. Kept separate
    /// from live progress rows: a fast child may finish between watcher polls.
    turn_agent_count: usize,
    turn_tally: TurnTally,
    /// The matching runtime notice immediately after a compact permission result.
    displayed_mode_notice: Option<(u64, String)>,
    /// The checks the harness saw pass after this turn's last edit, for the
    /// row the turn ends on.
    turn_checks: Vec<String>,
    /// The rows this conversation's turns ended on, oldest first ([`EndRow`]).
    end_rows: Vec<EndRow>,
    /// Whether the newest rows history took were a tool cell's: the next tool
    /// cell joins them without its gap row, so a run of calls with nothing
    /// said between them is one block (t-51389). Any other cell ends the run.
    history_tail: HistoryTail,
    /// 턴이 끝나면 풀 일.
    deferred: Vec<Deferred>,
    status: Option<Status>,
    /// Latest owned snapshot from the asynchronous manifest/transcript watcher.
    /// Paint code only formats these values; it never performs I/O.
    subagent_progress: Vec<SubagentProgress>,
    /// Helpers observed in the current foreground wave. Finished helpers leave
    /// the running snapshot but stay in this count until the turn ends.
    subagent_wave: SubagentWave,
    /// Last activity object sent, including an explicit idle clear.
    published_activity: PublishedActivity,
    /// Reasoning text of the block in flight, read for the shimmer word —
    /// [`thinking::live_heading`]: codex's first bold heading when one
    /// closes, else the newest complete sentence. Collected even when the
    /// thinking body itself is hidden: "what is it doing" is the question a
    /// long unattended run needs answered, and it must not depend on
    /// `--show-thinking`.
    ///
    /// `Some((id, Some(buf)))` is still reading block `id`; `Some((id, None))`
    /// took that block's bold heading and stops buffering — a title the model
    /// wrote is not replaced by its sentences.
    reasoning_scan: Option<(u64, Option<String>)>,
    /// The route the seats chose this turn (t-5872) — the status row's
    /// inline word beside the interrupt hint, replaced as the step governor
    /// moves the wire, cleared when the turn ends.
    route_fact: Option<RouteFact>,
    /// Concrete effort resolved for the active wire request while a turn runs.
    active_effort: Option<api::EffortLevel>,
    parked: Option<Parked>,
    turn_prompt_guard: TurnPromptGuard,
    /// Keys typed after a question moved to another of its call and before
    /// that one arrived (t-174220): they belong to it, not to the turn.
    moving_keys: Option<Vec<KeyEvent>>,
    /// What the composer held when a question arrived: set aside so the
    /// question's own-answer input starts empty, given back when the
    /// question ends (검수 4).
    question_aside: Option<Submission>,
    /// Active mutually exclusive viewport overlay (`Ctrl+T`, `/model`, `/resume`, etc.).
    overlay: Option<ViewportOverlay>,
    recent_models: Vec<String>,
    helper_model: Option<tools::HelperModel>,
    /// The session's advisor model (`advisorModel`), kept here because the
    /// session is away while a turn runs and an `Advisor` row names it then.
    advisor_model: Option<tools::HelperModel>,
    selection_scope: SelectionScope,
    helpers_available: bool,
    /// Compact tool rows or full detail. The look's choice
    /// when the session opens; `ctrl+o` turns it.
    view: super::style::ConversationView,
    /// A finished thinking block stands as one row
    /// ([`thinking::one_line`]) — the marks look's first step of `/thinking`.
    thinking_line: bool,
    /// The newest words of the turn's thinking so far, bounded
    /// ([`thinking::TAIL_KEEP_BYTES`]); empty once the answer or a call began.
    thinking_said: String,
    /// What the row under the working row shows of them, held for its dwell
    /// ([`thinking::HeldRow`]).
    thinking_row: thinking::HeldRow,
    /// The turn's newest content is an answer's words, on screen: from the
    /// piece that draws a cell of them until a call, a thinking block, the
    /// stream's next phase, or anything said after them — a note, a result,
    /// a notice, a prompt, the working row's own housekeeping word. The
    /// turn's clock when the last of them was drawn: the working row stands
    /// aside while they come, where lines show unfinished
    /// ([`Self::paint_rows`]).
    words_newest: Option<Duration>,
    /// When the thinking block that is open began.
    reasoning_started: Option<Instant>,
    /// What the working row said the open thinking block was about — its
    /// bold heading, or its last whole sentence — for the block's one row.
    reasoning_about: Option<String>,
    start: Option<start::StartPage>,
    /// What was said before the page's first frame — a startup warning. On
    /// the page while it stands, above the first message once it ends.
    start_notes: Vec<Line>,
    session_scan: Option<tokio::sync::mpsc::Receiver<SessionScanResult>>,
    session_scan_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    session_page: usize,
    /// A theme chosen over the one the conversation's rows were drawn in, on
    /// a screen that draws it, and the line that says so: the rows written
    /// keep their colours, so [`App`] draws the conversation again in the new
    /// theme and sets this line under it ([`App::redraw_in_chosen_theme`]).
    theme_redraw: Option<(SystemLevel, String)>,
    /// What was said while [`Ui::theme_redraw`] waited — why the turn ended,
    /// that it was interrupted, what `/compact` did — said again under the
    /// conversation drawn again: the redraw clears the screen and draws only
    /// the saved turns, so a line said just before it was gone the moment it
    /// was said (t-167039).
    said_while_redraw_waits: Vec<(SystemLevel, String)>,
    /// Every distinct warning and error this conversation has shown — the
    /// footer's badge counts it and F2 pages through it.
    warnings: warnings::Retained,
    /// 이 UI 가 실제로 보여 준 턴들. 세션에서 읽지 않고 여기 쌓는 이유는
    /// 하나다 — 턴이 도는 동안 세션은 턴 future 가 가져가서 없다
    /// ([`App::session`] 이 "only away while a turn runs" 라고 적는 그것),
    /// 그런데 트랜스크립트가 가장 필요한 때가 바로 그때다. `/resume` 은
    /// 재생하면서 같은 자리들을 지나가므로 이어붙기도 저절로 맞는다.
    transcript_items: Arc<Vec<transcript::Entry>>,
    /// 스트리밍 중인 답변의 원문 — `done` 에서 한 항목으로 앉는다.
    transcript_answer: String,
    /// In-flight reasoning text accumulated for `Ctrl+T` even when `Turns` view hides it on scrollback.
    transcript_reasoning: Option<(u64, String)>,
    /// 마지막으로 **완성된** 어시스턴트 답변 — `--last-message` 의 값.
    last_answer: String,
    /// [`Ui::transcript_items`] 가 지금 쥔 본문 바이트. 예산을 넘으면 오래된
    /// 도구 본문부터 놓는다 — 세는 값을 따로 들고 다니는 이유는 매 도구마다
    /// 목록 전체를 다시 재면 O(n²) 이기 때문이다.
    transcript_bytes: usize,
    transcript_evict_cursor: usize,
    /// `/rewind turn` took turns out of the conversation, and the record
    /// still holds them (t-167273): the next redraw keeps the record its
    /// replay writes from the saved turns, as every redraw did before
    /// t-167039, instead of putting this one back.
    redraw_takes_the_record: bool,
    /// 자동완성 팝업에서 고른 줄. 팝업 자체는 컴포저 원문에서 매번 다시
    /// 만든다 — 상태로 남길 것은 커서뿐이다.
    popup_selected: usize,
    /// The `@` popup and what it remembers between keys — codex
    /// `popups.active` · `dismissed_mention_token` · `current_file_query`
    /// ([`Mentions`]). Unlike the slash popup it is state: its rows arrive
    /// from a search thread, not from the composer text alone.
    mentions: Mentions,
    /// The skills the `@` popup lists, read from disk once per conversation
    /// the first time a popup opens.
    skill_catalog: Option<Vec<mention::Candidate>>,
    /// The person's `statusLine` command, when their settings name one.
    status_line: Option<super::status_line::StatusLine>,
    /// What the `/` popup lists after zo's own commands — command files and
    /// skills ([`crate::slash::callables_on_disk`]) — read from disk once per
    /// conversation, the first time the composer starts a command
    /// ([`Self::sync_popups`]); a frame only reads it.
    callables: Option<Vec<crate::slash::Callable>>,
    /// The file search behind the `@` popup: one walk per query run, and the
    /// files this conversation's tools read or wrote, which it ranks first.
    file_search: FileSearchManager,
    /// The mention seat (t-6042): one page of the `@` popup or the `/resume`
    /// list put to a judgment as the person types, its answers landing on
    /// [`App::mention_rerank_rx`]. Armed when a page opens, told what the
    /// person took when it closes.
    mention_rerank: MentionRerank,
    reporter: Option<HookReporter>,
    model: String,
    /// The model actually on the wire when it is not `model` — a
    /// refusal or quota fallback, a deep-gate leg — with the footer's word for
    /// why. Set by `RenderBlock::WireModel`; cleared when a request goes out
    /// on the session model again, or when the person picks a model.
    wire: Option<super::wire_model::Badge>,
    /// The footer's word beside a model that goes over the Google
    /// (Antigravity) login (t-71998): its registry list could not be read,
    /// or the registry serves the pick under another name, or not at all.
    /// Asked again only when the model or the discovery snapshot changes
    /// ([`Ui::refresh_login_note`]).
    login_note: Option<String>,
    /// The model and the discovery snapshot `login_note` was asked for.
    login_note_for: Option<(String, u64)>,
    /// provider 모델 id에서 분리한 TUI fast 표시 상태.
    fast: bool,
    effort: String,
    /// 현재 tier의 지속 caret accent.
    effort_tier: Option<EffortTier>,
    /// Filters terminal replies on platforms that query the palette.
    osc_guard: Option<OscReplyGuard>,
    /// Context tokens occupied **right now**, from the latest response.
    ///
    /// Deliberately not derived from [`Self::usage`], which is the session
    /// cumulative and drives cost. With prompt caching, cumulative
    /// `context_tokens()` adds roughly the whole window again on every turn, so
    /// a long session reads as `0% context left` after a handful of turns.
    /// codex splits the same way — its percentage comes from `last_token_usage`
    /// and the session total is only the fallback when no window is known.
    ctx_tokens: u64,
    permission_mode: PermissionMode,
    /// The mode named on the command line, if one was
    /// ([`crate::slash::ModeOrigin::named`]); the same for every session
    /// this run opens.
    named_permission_mode: Option<PermissionMode>,
    /// Clone of the registry's shared permission cell, so Shift+Tab reaches a
    /// running turn. See [`PlainSession::permission_cell`] for what it does and
    /// does not switch.
    permission_cell: Option<std::sync::Arc<std::sync::Mutex<Option<PermissionMode>>>>,
    /// Display label used by the footer and session card (`~/…` below HOME).
    cwd: String,
    /// Exact filesystem identity used by the resume picker's `[Cwd]` filter.
    /// A display label is not a path: `canonicalize("~/…")` cannot match the
    /// absolute path stored in a session sidecar.
    session_cwd: std::path::PathBuf,
    /// The settings file a theme chosen here is saved to
    /// ([`crate::preferences::preferences_path`]; a test names its own).
    settings_path: PathBuf,
    /// Cwd plus measured `wt/<branch> ← <base>` for the footer only.
    /// Status/session cards keep [`Self::cwd`] so their Codex cell bytes stay put.
    footer_location: String,
    /// Until this instant, quit-shaped C0 input cannot claim to be a person's
    /// deliberate gesture. Ordinary composer input is unaffected.
    startup_quit_grace_until: Option<Instant>,
    last_interrupt: Option<Instant>,
    /// 지금 세션의 id. 화면이 이미 아는 사실 중 하나로, 턴이 도는 동안
    /// `/status` 가 세션을 건드리지 않고 카드를 세우는 데 쓴다.
    session_id: String,
    transcript_source: Option<std::path::PathBuf>,
    /// The saved session being read, while the current conversation stays active.
    session_opening: Option<String>,
    /// The session's agent registry — what the roster scan, the Alt+A
    /// overview and the reporter's background-task list read through.
    /// Rebound with `session_id` at `/new` and `/resume`.
    registry: std::sync::Arc<tools::AgentRegistry>,
    /// The session's `run_in_background` shells still running — the idle
    /// footer and the turn's end read it (t-158340). Rebound with `registry`.
    background_shells: runtime::task_registry::LiveBackgroundProcessCount,
    /// The session's task registry, where the Alt+A overview reads a shell's
    /// command and log (t-167212). Rebound with `registry`.
    tasks: std::sync::Arc<runtime::task_registry::TaskRegistry>,
    /// `/status`가 턴 중에도 세션 borrow 없이 읽는 지속 목표 두 행.
    goal: String,
    autonomous: String,
    loops: String,
    /// 지금 세션이 지금까지 쓴 토큰 — codex `chat_widget.token_usage()` 자리다.
    /// 원장(`RenderBlock::Usage`)이 턴마다 누적값을 주므로 마지막 것만 든다.
    /// 세션이 갈리면 [`Self::reset_conversation`] 이 0 으로 되돌린다.
    usage: TokenUsage,
    usage_known: bool,
    exit: Option<ExitReason>,
}

/// What searches a page under the composer: the `@` file search and the
/// mention seat (t-6042), each with the channel its answers land on — the
/// searchers for [`Ui`], the receivers for [`App`]'s select loops.
struct PageSearches {
    file_search: FileSearchManager,
    file_search_rx: tokio::sync::mpsc::UnboundedReceiver<FileSearchResult>,
    mention_rerank: MentionRerank,
    mention_rerank_rx: tokio::sync::mpsc::UnboundedReceiver<MentionAnswer>,
}

fn page_searches(cwd: &std::path::Path) -> PageSearches {
    let (file_search_tx, file_search_rx) = tokio::sync::mpsc::unbounded_channel();
    let (mention_rerank_tx, mention_rerank_rx) = tokio::sync::mpsc::unbounded_channel();
    PageSearches {
        file_search: FileSearchManager::new(cwd.to_path_buf(), file_search_tx),
        file_search_rx,
        mention_rerank: MentionRerank::at(cwd, move |answer| {
            let _ = mention_rerank_tx.send(answer);
        }),
        mention_rerank_rx,
    }
}

struct App {
    /// 턴이 도는 동안에는 세션이 **여기 없다** — 턴 future 가 통째로 가져가
    /// 다른 task 에서 돈다([`App::turn`]). 그래야 턴 준비의 동기 구간이
    /// 프레임 틱과 키 입력을 붙잡지 않는다.
    session: Option<PlainSession>,
    agent_completion_pump: Option<AgentCompletionPump>,
    /// SIGTERM and SIGHUP, when the platform delivers them: either ends the
    /// session the way Esc-then-exit does — the turn cancelled, the screen
    /// put back, the transcript flushed — instead of the process dying with
    /// the terminal in raw mode ("cc처럼 완벽하게 종료되야함", 2026-09-02).
    signals: Option<TerminationSignals>,
    /// Session-wide roster forwarding for the pane's events channel. Unlike
    /// the turn-local watcher used for paint, this remains alive while a
    /// detached child outlives its spawning foreground turn.
    subagent_frame_relay: Option<events::SubagentFrameRelay>,
    /// Session-wide manifest/transcript watcher shared between idle loop and
    /// turns so background helpers keep updating after the foreground turn ends.
    subagent_watcher: SubagentProgressWatcher,
    /// The turn's route facts (t-5872), read between frames while a turn
    /// runs. Re-subscribed whenever the session is replaced.
    route_fact: RouteFactReceiver,
    /// Concrete effort resolved on outgoing wire requests; re-subscribed with the session.
    active_effort: tokio::sync::watch::Receiver<Option<api::EffortLevel>>,
    /// A parent's `teammate.close` that arrived mid-turn (t-2513 §2.2): the
    /// turn was cancelled, and the teammate loop reads the reason here to
    /// write its closing document instead of waiting for the next word.
    close_requested: Option<String>,
    /// Snapshots from the `@` file search — codex `AppEvent::FileSearchResult`
    /// — selected on beside keys and blocks so a result never waits for one.
    file_search_rx: tokio::sync::mpsc::UnboundedReceiver<FileSearchResult>,
    /// Answers from the mention seat (t-6042), selected on beside the file
    /// search's snapshots so an answer never waits for a key.
    mention_rerank_rx: tokio::sync::mpsc::UnboundedReceiver<MentionAnswer>,
    /// The work the slash just dispatched asked for — `/compact` — which
    /// [`App::submit`] hands to the turn chain instead of running in place.
    asked: Option<Work>,
    ui: Ui,
    opening: Option<Opening>,
}

/// What a submitted line sets going: a model turn, or a `/compact` (t-10956).
/// Both run off the screen's loop — the session on a task of its own — one
/// after the other in [`App::run_turn_chain`], so what was typed while one
/// ran is taken up the same way after either.
enum Work {
    Turn(Submission),
    /// `/compact [focus]`, with its focus when one was given.
    Compact(Option<String>),
}

/// How an idle teammate's wait ended.
enum IdleOutcome {
    /// The parent's next words: the next turn's prompt.
    NextTurn(String),
    /// The window's mail notice: the next turn's words, opened as the
    /// window's and not the parent's (t-75726).
    Notice(String),
    /// The pane is done, and why.
    Close(runtime::subagent_panes::CloseReason),
}

struct Opening {
    receiver: tokio::sync::mpsc::Receiver<OpeningEvent>,
    options: OpenOptions,
    completion: Option<(u64, serde_json::Value)>,
}

/// What the reader thread of a `/resume` says: how far it has read, then the
/// conversation (or why not). Dropping the receiver — Esc — stops the read at
/// its next step.
enum OpeningEvent {
    Progress { read: u64, total: u64 },
    Ready(Box<Result<crate::session::plain_session::PreparedResume, String>>),
}

/// The reader's channel holds this many reports; a reader ahead of the
/// screen waits for it rather than piling reports up.
const OPENING_EVENTS: usize = 4;

async fn next_opening(opening: &mut Option<Opening>) -> OpeningEvent {
    match opening {
        Some(opening) => opening
            .receiver
            .recv()
            .await
            .unwrap_or_else(|| OpeningEvent::Ready(Box::new(Err("session reader stopped".into())))),
        None => std::future::pending().await,
    }
}

/// Read the saved conversation `reference` names on a thread of its own,
/// sending each step's progress and then the result to `sender`. A closed
/// channel — the opening was cancelled — stops the read at the next step.
fn spawn_resume_reader(
    reference: String,
    sender: tokio::sync::mpsc::Sender<OpeningEvent>,
) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("zo-resume-reader".into())
        .spawn(move || {
            let prepared = crate::session::plain_session::prepare_resume_with_progress(&reference, |read, total| {
                sender.blocking_send(OpeningEvent::Progress { read, total }).is_ok()
            });
            let _ = sender.blocking_send(OpeningEvent::Ready(Box::new(prepared)));
        })
        .ok()
}

type SessionScanResult = Result<Vec<crate::resume::ResumeSession>, String>;

async fn next_session_scan(scan: &mut Option<tokio::sync::mpsc::Receiver<SessionScanResult>>) -> SessionScanResult {
    match scan {
        Some(scan) => scan.recv().await.unwrap_or_else(|| Err("session search stopped".into())),
        None => std::future::pending().await,
    }
}

async fn recv_agent_followup(pump: &mut Option<AgentCompletionPump>) -> AgentFollowup {
    let Some(pump) = pump.as_mut() else {
        return std::future::pending().await;
    };
    match pump.recv_followup().await {
        Some(followup) => followup,
        None => std::future::pending().await,
    }
}

/// What the shared autonomy driver borrows from the TUI: the app (session,
/// screen, reporter) and the event stream a turn reads.
struct TuiFrontend<'a> {
    app: &'a mut App,
    events: &'a mut TerminalEvents,
}

impl driver::AutonomyFrontend for TuiFrontend<'_> {
    fn session(&mut self) -> Option<&mut PlainSession> {
        self.app.session.as_mut()
    }

    fn leaving(&self) -> bool {
        self.app.ui.exit.is_some()
    }

    fn note(&mut self, level: SystemLevel, text: &str) {
        self.app.ui.note(level, text);
    }

    fn reporter(&self) -> Option<&HookReporter> {
        self.app.ui.reporter.as_ref()
    }

    async fn run_turn(
        &mut self,
        prompt: &str,
        writes: crate::autonomy::TurnWrites,
    ) -> Option<TurnOutcome> {
        let input = Submission {
            text: prompt.to_string(),
            image_paths: Vec::new(),
        };
        // Boxed here, where a turn actually runs: awaited inline, the turn's
        // screen-sized state rode up through the autonomy driver into
        // `drive_autonomy`, which the event loop builds after every key.
        let outcome = Box::pin(
            self.app
                .turn(&input, self.events, Some(writes), None),
        )
        .await;
        self.app.session.is_some().then_some(outcome)
    }

    fn status_changed(&mut self) {
        self.app.sync_goal_display();
        self.app.ui.draw();
    }

    fn loop_turn_started(&mut self, _turn: &LoopTurn, dynamic_iteration: bool) {
        if dynamic_iteration {
            self.app.ui.begin_quiet_candidate();
        }
    }

    fn loop_turn_ended(&mut self, turn: &LoopTurn, dynamic_iteration: bool, end: LoopTurnEnd<'_>) {
        let (noop, quiet_streak, notice) = match end {
            LoopTurnEnd::Recorded {
                noop,
                quiet_streak,
                notice,
            } => (noop, quiet_streak, Some(notice)),
            LoopTurnEnd::Dropped => (false, 0, None),
        };
        if dynamic_iteration {
            self.app
                .ui
                .finish_quiet_candidate(&turn.id, noop, quiet_streak, now_unix_ms());
        }
        // A quiet self-paced iteration folds into its candidate row instead
        // of printing its notice.
        if let Some(notice) = notice.filter(|_| !(dynamic_iteration && noop)) {
            self.app.ui.note(SystemLevel::Info, notice);
        }
    }
}

fn load_submission_images(paths: &[PathBuf]) -> Result<Vec<(String, String)>, String> {
    paths
        .iter()
        .map(|path| {
            std::fs::read(path)
                .map(|bytes| {
                    (
                        submission_image_media_type(path, &bytes).to_string(),
                        base64::engine::general_purpose::STANDARD.encode(bytes),
                    )
                })
                .map_err(|error| format!("could not read pasted image {}: {error}", path.display()))
        })
        .collect()
}

/// The media type a pasted image is sent under: what its first bytes say
/// (`tools::sniff_image_mime`, the one the `read_image` tool uses), else what
/// its name says among the formats this build decodes, else PNG — the
/// clipboard's own form, and what every attachment was labelled before.
fn submission_image_media_type(path: &Path, bytes: &[u8]) -> &'static str {
    tools::sniff_image_mime(bytes)
        .or_else(|| {
            image::ImageFormat::from_path(path)
                .ok()
                .filter(image::ImageFormat::reading_enabled)
                .map(|format| format.to_mime_type())
        })
        .unwrap_or_else(|| image::ImageFormat::Png.to_mime_type())
}

/// How a turn itself ended, separate from individual tool call outcomes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum TurnEndKind {
    /// The turn ran to completion without cancellation or a turn-level error.
    #[default]
    Completed,
    /// The person (or IDE Stop / autonomous guard) cancelled the turn.
    Cancelled,
    /// The turn ended with a runtime, API, or task error.
    Error,
}

const fn turn_end_kind(verdict: &TurnVerdict) -> TurnEndKind {
    if verdict.cancelled {
        TurnEndKind::Cancelled
    } else if verdict.failed {
        TurnEndKind::Error
    } else {
        TurnEndKind::Completed
    }
}

/// When and how a turn ended, as the line it ends on says it (t-165470).
#[derive(Debug, Clone, Copy)]
struct TurnEnded {
    kind: TurnEndKind,
    elapsed_seconds: u64,
    /// The wall clock it ended at, in seconds since the epoch.
    done_at: u64,
    /// What it left running, as the running list counts it: shells, helpers.
    running: (usize, usize),
}

/// The row a finished turn ended on, kept so a redraw of the conversation
/// (`ctrl+o`) says it again where it stood. The replay rebuilds a turn's cells
/// from the saved messages, and those do not say how long the turn took or
/// which checks passed after it.
struct EndRow {
    /// Where in the saved conversation the turn ended.
    cut: ReplayCut,
    ended: TurnEnded,
    agent_count: usize,
    tally: TurnTally,
    checks: Vec<String>,
    /// Whether the conversation actions rode in the row.
    actions: bool,
}

/// How many end rows are kept: more turns than a replayed page can hold.
const END_ROWS_KEPT: usize = 128;

/// The conversation actions as a turn's end row names them, when they ride
/// in it.
fn riding_actions(ride: bool) -> Vec<&'static str> {
    if ride {
        shortcuts::CONVERSATION_ACTIONS.iter().map(|(command, _)| *command).collect()
    } else {
        Vec::new()
    }
}

/// Maximum distinct unresolved tool failure/non-execution entries tracked per turn.
const MAX_OPEN_OUTCOMES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenOutcomeKind {
    Failed,
    NotRun,
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenOutcome {
    keys: Vec<RetryKey>,
    kind: OpenOutcomeKind,
    count: usize,
    /// Core write fingerprint for `Edit` failures so context-adjusted retries
    /// on the same file match while disjoint edits on the same file do not.
    edit_writes: Option<String>,
    /// True when an `Edit` failed on a read-before-edit precondition so any
    /// subsequent successful edit to that same file resolves it.
    read_precondition: bool,
}

/// What a turn did, for the line it ends on (t-48216, t-135096).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct TurnTally {
    mode_hint_shown: bool,
    calls: usize,
    added: usize,
    removed: usize,
    succeeded: usize,
    /// Number of earlier failed/not-run targets recovered by a matching retry.
    retried: usize,
    /// Unresolved counts that did not fit in `open` (or had no retry key).
    overflow_failed: usize,
    overflow_not_run: usize,
    overflow_interrupted: usize,
    open: Vec<OpenOutcome>,
    /// The roles other than the session's model that worked this turn, each
    /// with its model (`sidekick claude-sonnet-5`), in the order they first
    /// finished (v2 PR 3).
    roles: Vec<String>,
}

impl TurnTally {
    /// The lines the turn changed, as its end line says them (`+9 -1`), when
    /// it changed any.
    fn changed_lines(&self) -> Option<String> {
        (self.added + self.removed > 0).then(|| format!("+{} -{}", self.added, self.removed))
    }

    fn record_open(
        &mut self,
        keys: &[RetryKey],
        kind: OpenOutcomeKind,
        edit_writes: Option<&str>,
        read_precondition: bool,
    ) {
        if !keys.is_empty() {
            for slot in &mut self.open {
                if slot.keys == keys
                    && slot.kind == kind
                    && slot.read_precondition == read_precondition
                    && slot.edit_writes.as_deref() == edit_writes
                {
                    slot.count += 1;
                    return;
                }
            }
            if self.open.len() < MAX_OPEN_OUTCOMES {
                self.open.push(OpenOutcome {
                    keys: keys.to_vec(),
                    kind,
                    count: 1,
                    edit_writes: edit_writes.map(ToOwned::to_owned),
                    read_precondition,
                });
                return;
            }
        }
        match kind {
            OpenOutcomeKind::Failed => self.overflow_failed += 1,
            OpenOutcomeKind::NotRun => self.overflow_not_run += 1,
            OpenOutcomeKind::Interrupted => self.overflow_interrupted += 1,
        }
    }

    fn note_outcome_for_kind(&mut self, kind: Option<&ToolKind>, outcome: &Outcome) -> bool {
        let keys = kind.map(RetryKey::keys_for_tool_kind).unwrap_or_default();
        let edit_writes = kind.and_then(RetryKey::edit_identity).and_then(|(_, writes)| writes);
        let read_precondition = kind.is_some_and(|k| matches!(k, ToolKind::Edit { .. }))
            && outcome.output.contains("has not been read");
        self.note_outcome_keys(&keys, edit_writes, read_precondition, outcome)
    }

    #[cfg(test)]
    fn note_outcome(&mut self, key: Option<RetryKey>, outcome: &Outcome) -> bool {
        let keys: Vec<RetryKey> = key.into_iter().collect();
        self.note_outcome_keys(&keys, None, false, outcome)
    }

    fn note_outcome_keys(
        &mut self,
        keys: &[RetryKey],
        edit_writes: Option<&str>,
        read_precondition: bool,
        outcome: &Outcome,
    ) -> bool {
        let before = self.retried;
        self.calls += 1;
        match outcome.kind() {
            ToolOutcomeKind::Succeeded => {
                self.succeeded += 1;
                if let Some(change) = outcome.change.as_ref() {
                    self.added += change.added;
                    self.removed += change.removed;
                }
                if !self.open.is_empty() && !keys.is_empty() {
                    let before_len = self.open.len();
                    self.open.retain(|entry| {
                        if !entry.keys.iter().any(|k| keys.contains(k)) {
                            return true;
                        }
                        if entry.read_precondition {
                            return false;
                        }
                        if entry.edit_writes.is_some() || edit_writes.is_some() {
                            return entry.edit_writes.as_deref() != edit_writes;
                        }
                        false
                    });
                    if self.open.len() < before_len {
                        self.retried += before_len - self.open.len();
                    }
                }
            }
            ToolOutcomeKind::Failed => {
                self.record_open(keys, OpenOutcomeKind::Failed, edit_writes, read_precondition);
            }
            ToolOutcomeKind::NotRun => {
                self.record_open(keys, OpenOutcomeKind::NotRun, edit_writes, false);
            }
            ToolOutcomeKind::Interrupted => {
                self.record_open(keys, OpenOutcomeKind::Interrupted, edit_writes, false);
            }
        }
        self.retried > before
    }

    fn note_interrupted(&mut self, keys: &[RetryKey]) {
        self.calls += 1;
        self.record_open(keys, OpenOutcomeKind::Interrupted, None, false);
    }

    fn unresolved_count(&self, kind: OpenOutcomeKind) -> usize {
        self.open
            .iter()
            .filter(|entry| entry.kind == kind)
            .map(|entry| entry.count)
            .sum()
    }

    fn unresolved_failed(&self) -> usize {
        self.overflow_failed + self.unresolved_count(OpenOutcomeKind::Failed)
    }

    fn unresolved_not_run(&self) -> usize {
        self.overflow_not_run + self.unresolved_count(OpenOutcomeKind::NotRun)
    }

    fn unresolved_interrupted(&self) -> usize {
        self.overflow_interrupted + self.unresolved_count(OpenOutcomeKind::Interrupted)
    }
}

/// The line a turn ends on: Claude Code's shape first (t-165470) — how long
/// the turn worked, when it was done, and what it leaves running as the
/// running list under the composer counts it — then its step and change
/// counts, its outcome and the available actions.
fn turn_separator(
    width: usize,
    ended: TurnEnded,
    agent_count: usize,
    tally: &TurnTally,
    actions: &[&str],
    full_view_checks: Option<&[String]>,
) -> Line {
    let mut parts = vec![
        super::shimmer::fmt_elapsed_compact(ended.elapsed_seconds),
        format!("{} {}", super::strings::TURN_DONE_AT, local_clock(ended.done_at)),
    ];
    parts.extend(still_running(ended.running));
    if tally.calls > 0 {
        parts.push(super::turns::steps_word(tally.calls));
    }
    parts.extend(tally.changed_lines());
    if agent_count > 0 {
        parts.push(format!("agents {agent_count}"));
    }
    let width = super::style::current().reading_width(width);
    turn_outcome_line(width, ended.kind, tally, parts, actions, full_view_checks)
}

/// What a turn leaves running, as the running list counts it: `3 shells
/// still running`, `1 shell, 2 agents still running`.
fn still_running((shells, agents): (usize, usize)) -> Option<String> {
    let said: Vec<String> = [(shells, "shell", "shells"), (agents, "agent", "agents")]
        .into_iter()
        .filter(|(count, ..)| *count > 0)
        .map(|(count, one, many)| super::turns::counted(count, one, many))
        .collect();
    (!said.is_empty()).then(|| format!("{} {}", said.join(", "), super::strings::STILL_RUNNING))
}

/// Whether the run list's rows carry their links (t-167212): only where a
/// click on one can open it — in the ZeroCode window, while a window reads
/// this zo's channel. Another terminal would hand the address to the system,
/// which has nothing to open it with. A worker's pane has none either: the
/// ledger types its mail there, and an open page would take those keys.
fn run_links_drawn() -> bool {
    static WORKER_PANE: OnceLock<bool> = OnceLock::new();
    super::palette::in_window()
        && crate::ide::events::channel().is_some_and(crate::ide::events::EventsChannel::has_subscribers)
        && !*WORKER_PANE.get_or_init(|| {
            std::env::var(crate::line_cli::WORKER_VAR).is_ok_and(|worker| !worker.trim().is_empty())
        })
}

/// `HH:MM` at `unix_secs`, `utc_offset` seconds ahead of UTC; with no offset
/// known, the UTC clock and `UTC` after it.
fn clock_at(unix_secs: u64, utc_offset: Option<i64>) -> String {
    let local = i64::try_from(unix_secs)
        .unwrap_or(i64::MAX)
        .saturating_add(utc_offset.unwrap_or(0));
    let minutes = local.rem_euclid(86_400) / 60;
    let clock = format!("{:02}:{:02}", minutes / 60, minutes % 60);
    if utc_offset.is_some() { clock } else { format!("{clock} UTC") }
}

/// The wall clock at `unix_secs` where this machine is, as `10:33` — or, where
/// the system does not say how far that is from UTC (no `date`, as on Windows),
/// the UTC clock said to be one: `05:02 UTC`, never UTC passed off as the
/// person's time (t-166830). A unit test's machine stands at UTC, so what a
/// test reads does not hang on its runner's `date`.
fn local_clock(unix_secs: u64) -> String {
    clock_at(unix_secs, if cfg!(test) { Some(0) } else { core_types::date::local_utc_offset_if_known() })
}

fn turn_outcome_line(
    width: usize,
    end_kind: TurnEndKind,
    tally: &TurnTally,
    mut parts: Vec<String>,
    actions: &[&str],
    full_view_checks: Option<&[String]>,
) -> Line {
    use super::ansi::Span;
    if let Some(checks) = full_view_checks.filter(|checks| !checks.is_empty()) {
        parts.push(format!("{} {}", super::strings::VERIFIED_BY, checks.join(", ")));
    }
    let failed = tally.unresolved_failed();
    let not_run = tally.unresolved_not_run();
    let interrupted = tally.unresolved_interrupted();
    let retried = tally.retried;
    let glyphs = super::style::glyphs();
    let (mark, mark_style, lead) = match end_kind {
        TurnEndKind::Error => (
            super::strings::TOOL_FAILED,
            Style::new().fg(super::palette::TOOL_FAIL).bold(),
            super::strings::TURN_ERROR_IN,
        ),
        TurnEndKind::Cancelled => {
            let style = if failed > 0 {
                Style::new().fg(super::palette::TOOL_FAIL).bold()
            } else if not_run > 0 || interrupted > 0 {
                Style::new().fg(super::palette::NOTICE_WARN).bold()
            } else {
                Style::new().dim()
            };
            (glyphs.tool_failed, style, super::strings::TURN_STOPPED_IN)
        }
        // A turn that ran to its end is not a failed turn: `✗` stays with
        // the one that ended with an error, and a step left failed says so
        // in its own red `· 1 failed` below (t-159215).
        TurnEndKind::Completed if failed > 0 || not_run > 0 || interrupted > 0 => (
            glyphs.tool_failed,
            Style::new().fg(super::palette::NOTICE_WARN).bold(),
            super::strings::TURN_ENDED_IN,
        ),
        TurnEndKind::Completed => (
            super::strings::TOOL_DONE,
            Style::new().fg(super::palette::TOOL_OK).bold(),
            super::strings::TURN_DONE_IN,
        ),
    };
    let mut spans = vec![Span::new(format!("{mark} "), mark_style)];
    // The lines changed in the green and red they take on the rows above
    // (안 2 「길잡이」); the rest of the words stay quiet.
    let changed = tally.changed_lines();
    let counts_at = parts.iter().position(|part| Some(part) == changed.as_ref());
    let mut said = format!("{lead} ");
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            said.push_str(" · ");
        }
        if Some(index) == counts_at {
            spans.push(super::ansi::Span::dim(std::mem::take(&mut said)));
            spans.extend(super::tools::change_count_spans(tally.added, tally.removed));
        } else {
            said.push_str(part);
        }
    }
    if !said.is_empty() {
        spans.push(super::ansi::Span::dim(said));
    }
    let outcome_start = spans.len();
    if failed > 0 {
        spans.push(super::ansi::Span::new(
            format!(" · {failed} {}", super::strings::TOOL_FAILED_RESULT),
            Style::new().fg(super::palette::TOOL_FAIL),
        ));
    }
    if not_run > 0 {
        spans.push(super::ansi::Span::new(
            format!(" · {not_run} {}", super::strings::TOOL_NOT_RUN_RESULT),
            Style::new().fg(super::palette::NOTICE_WARN),
        ));
    }
    if interrupted > 0 {
        spans.push(super::ansi::Span::new(
            format!(" · {interrupted} {}", super::strings::TOOL_INTERRUPTED_RESULT),
            Style::new().fg(super::palette::NOTICE_WARN),
        ));
    }
    if retried > 0 {
        spans.push(super::ansi::Span::dim(format!(
            " · {retried} {}",
            super::strings::TOOL_RETRIED_RESULT
        )));
    }
    let roles_start = spans.len();
    for role in &tally.roles {
        spans.push(super::ansi::Span::dim(format!(" · {role}")));
    }
    if full_view_checks.is_none() && spans.iter().map(Span::width).sum::<usize>() > width {
        fit_outcome_and_roles(&mut spans, outcome_start, roles_start, width);
    }
    // If every call was refused, the transcript can explain why, but this
    // turn has no work to find, diff or rewind.
    let actions = if not_run > 0 && not_run == tally.calls { &[] } else { actions };
    let mut row = fit_end_actions(spans, width, actions, full_view_checks.is_none(), tally.calls);
    // Laid out for `width`: a narrower screen takes its padding, not a row,
    // and then the actions' columns: the verdict stays (t-165470).
    row.fill = true;
    row.keeps_lead = true;
    row
}

fn fit_outcome_and_roles(
    spans: &mut Vec<super::ansi::Span>,
    outcome_start: usize,
    roles_start: usize,
    width: usize,
) {
    use super::ansi::Span;
    let roles = spans.split_off(roles_start);
    let outcome = spans.split_off(outcome_start);
    let outcome_width: usize = outcome.iter().map(Span::width).sum();
    let prefix_width: usize = spans.iter().map(Span::width).sum();
    if prefix_width + outcome_width > width {
        let available = width.saturating_sub(outcome_width);
        *spans = Line::new(std::mem::take(spans)).truncated(available).spans;
        spans.extend(outcome);
    } else {
        spans.extend(outcome);
        let remaining = width.saturating_sub(prefix_width + outcome_width);
        if !roles.is_empty() && remaining > 0 {
            spans.extend(Line::new(roles).truncated(remaining).spans);
        }
    }
}

/// Reserve the left-hand verdict before fitting the view hint and shortcuts.
fn fit_end_actions(mut spans: Vec<super::ansi::Span>, width: usize, actions: &[&str], compact: bool, calls: usize) -> Line {
    use super::ansi::Span;
    use super::keymap::KEY_VIEW;
    use super::strings::TO_EXPAND;
    const LABEL_GAP: usize = 2;
    const BETWEEN_ACTIONS: &str = " · ";
    let left_width: usize = spans.iter().map(Span::width).sum();
    let room = width.saturating_sub(left_width + LABEL_GAP);
    let mut right = Vec::new();
    let mut used = 0;
    if compact && calls > 0 {
        let key = Span::bold(KEY_VIEW);
        if key.width() > room {
            return Line::new(spans).truncated(width);
        }
        used = key.width();
        right.push(key);
        let description = Span::dim(TO_EXPAND);
        if used + description.width() <= room {
            used += description.width();
            right.push(description);
        }
    }
    for action in actions {
        let gap = if right.is_empty() { "" } else { BETWEEN_ACTIONS };
        let item = Span::bold(*action);
        let needed = super::ansi::str_width(gap) + item.width();
        if used + needed > room {
            if !compact {
                right.clear();
            }
            break;
        }
        if !gap.is_empty() {
            right.push(Span::dim(gap));
        }
        right.push(item);
        used += needed;
    }
    if !right.is_empty() {
        spans.push(Span::raw(" ".repeat(width - left_width - used)));
        spans.extend(right);
    }
    Line::new(spans).truncated(width)
}

// ============================================================================
// 화면
// ============================================================================

/// One helper's live row inside its spawn cell — Claude Code's
/// `⎿ Running… 12 tool uses · 30s`, carrying the activity zo already polls.
///
/// The status line below answers "which helpers are alive"; this answers "what
/// is THIS one doing", so the count leads and the label — already in the cell
/// header above the row — is left out.
fn subagent_cell_progress(progress: &SubagentProgress) -> String {
    if progress.ledger {
        return ledger_helper_line(progress);
    }
    subagent_progress_line(progress, true)
}

/// A ledger worker's row, in its spawn cell and under `Working` alike: its
/// work is in its own tab, so the row says so and nothing its parent cannot
/// see (t-69472).
fn ledger_helper_line(progress: &SubagentProgress) -> String {
    let label = crate::util::ansi::sanitize_inline(&progress.label);
    let model = progress
        .model
        .as_deref()
        .map(crate::util::ansi::sanitize_inline);
    let stop = progress.ledger_stop.as_ref().map(|(kind, ago)| super::strings::ledger_stop(kind, *ago));
    super::strings::ledger_helper(&label, model.as_deref(), progress.elapsed, stop.as_deref())
}

/// One helper's line under `Working`: `label · activity · elapsed`, then the
/// tool count the way Claude Code writes it under a running task ("12 tool
/// uses"), then a quiet warning. The count is what moves while the activity
/// line stands still, so a person can tell a helper at work from one stuck.
fn subagent_status_detail(progress: &SubagentProgress) -> String {
    if progress.ledger {
        return ledger_helper_line(progress);
    }
    let mut line = subagent_progress_line(progress, false);
    if let Some(quiet) = progress.no_new_output_for {
        line.push_str(core_types::helper_run::FACT_SEPARATOR);
        let _ = write!(
            line,
            "no new output for {}",
            super::shimmer::fmt_elapsed_compact(quiet.as_secs())
        );
        if progress.may_be_stuck() {
            line.push_str(core_types::helper_run::FACT_SEPARATOR);
            line.push_str(&super::strings::helper_may_be_stuck());
        }
    }
    line
}

/// The row's parts are the snapshot's own fields, spelled once in
/// [`super::strings::helper`]: the label, the model the helper resolved to,
/// its tool count, its age, what it is doing now and — inside the spawn cell
/// only, where there is room under `└` — the last line it has said so far.
fn subagent_progress_line(progress: &SubagentProgress, with_output_tail: bool) -> String {
    let label = crate::util::ansi::sanitize_inline(&progress.label);
    let model = progress
        .model
        .as_deref()
        .map(crate::util::ansi::sanitize_inline);
    let activity = super::activity::Activity::from_said(&progress.activity);
    let tail = with_output_tail
        .then(|| last_output_line(&progress.output_tail))
        .flatten();
    super::strings::helper(
        &label,
        model.as_deref(),
        progress.tool_calls,
        progress.elapsed,
        &activity,
        tail.as_deref(),
    )
}

/// The columns a helper's last output line may take on its live row. The
/// row already carries five facts before it; the line is a glimpse, and the
/// `/agents` picker has the whole tail.
const HELPER_OUTPUT_TAIL_MAX_COLUMNS: usize = 60;

/// The last non-empty line a helper streamed, cut to
/// [`HELPER_OUTPUT_TAIL_MAX_COLUMNS`].
fn last_output_line(output_tail: &str) -> Option<String> {
    let line = output_tail
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let line = crate::util::ansi::sanitize_inline(line);
    Some(
        Line::from_text(line)
            .truncated(HELPER_OUTPUT_TAIL_MAX_COLUMNS)
            .plain(),
    )
}

fn subagent_event_arrived(before: &[SubagentProgress], after: &[SubagentProgress]) -> bool {
    before.len() != after.len()
        || after.iter().any(|next| {
            before
                .iter()
                .find(|previous| previous.agent_id == next.agent_id)
                .is_none_or(|previous| {
                    previous.tool_calls != next.tool_calls || previous.activity != next.activity
                })
        })
}

/// The kind an unattached result should be drawn as.
///
/// The old code forced `ToolKind::Call` here, so a result that missed its cell
/// lost its rendering: an edit came back as a generic `Called edit_file(…)`
/// with the raw patch text — no line numbers, no colors, no `(+N -M)`. The
/// result still carries everything needed to draw it properly, so use it.
/// Falling back to the announced call's name only when it carries nothing.
fn orphan_kind(outcome: &Outcome, announced: Option<&PendingTool>) -> ToolKind {
    if let Some(change) = outcome.change.as_ref() {
        return ToolKind::Edit {
            path: change.path.clone(),
            writes: None,
        };
    }
    announced.map_or_else(
        || ToolKind::Call {
            name: "tool".to_string(),
            detail: String::new(),
        },
        |pending| pending.kind.clone(),
    )
}

/// The mode Shift+Tab moves to.
///
/// The picker offers four rows but only three distinct modes — two of them are
/// the same `WorkspaceWrite` with different approval prose. Cycling walks the
/// **distinct** modes so every press changes something; a press that appeared
/// to do nothing would read as a dropped keystroke.
const fn next_permission_mode(current: PermissionMode) -> PermissionMode {
    match current {
        PermissionMode::ReadOnly => PermissionMode::WorkspaceWrite,
        PermissionMode::WorkspaceWrite => PermissionMode::DangerFullAccess,
        _ => PermissionMode::ReadOnly,
    }
}

/// What `/plan <arg>` does from `current`.
#[derive(Debug, PartialEq, Eq)]
enum PlanCommand {
    /// Move to this permission mode.
    Switch(PermissionMode),
    /// Change nothing; say this.
    Say(&'static str),
}

/// `/plan off` approves the plan the card shows: plan mode is read-only, and
/// leaving it is Shift+Tab's step from there ([`next_permission_mode`]) —
/// workspace-write. `/plan on` enters plan mode. Anything else, or the step
/// already taken, only says so.
fn plan_command(arg: &str, current: PermissionMode) -> PlanCommand {
    let plan = current == PermissionMode::ReadOnly;
    match arg {
        "off" if plan => PlanCommand::Switch(next_permission_mode(current)),
        "off" => PlanCommand::Say(super::strings::PLAN_ALREADY_OFF),
        "on" if plan => PlanCommand::Say(super::strings::PLAN_ALREADY_ON),
        "on" => PlanCommand::Switch(PermissionMode::ReadOnly),
        _ => PlanCommand::Say(super::strings::PLAN_USAGE),
    }
}

/// Publish `mode` into the registry's shared cell, reporting whether it landed.
///
/// A missing cell (no session yet) and a poisoned one both mean the same thing
/// — the live half did not happen — and the caller must say so rather than
/// imply the whole switch took effect.
fn write_permission_cell(
    cell: Option<&std::sync::Mutex<Option<PermissionMode>>>,
    mode: PermissionMode,
) -> bool {
    let Some(cell) = cell else {
        return false;
    };
    let Ok(mut slot) = cell.lock() else {
        return false;
    };
    *slot = Some(mode);
    true
}

/// The question tool: its rows in the scrollback are the record of the call,
/// so its call cell — the input again, as JSON — is not drawn.
const ASK_USER_QUESTION_TOOL: &str = "AskUserQuestion";

/// The scrollback rows a question leaves once it ends its call: every
/// question of the call as `(label, answers)`, `None` for one without an
/// answer. A lone question is its one row, `answers` its answer — `None`
/// when it was interrupted.
fn question_rows(question: &view::Question, answers: Option<&[String]>) -> Vec<(String, Option<Vec<String>>)> {
    if question.call.tabs.is_empty() {
        return vec![(question.call.label.clone(), answers.map(<[String]>::to_vec))];
    }
    question.call.rows()
}

/// The plan-submission tool whose result gets its own screen.
///
/// `ExitPlanModeV2` never restores write permission — approval is a separate
/// human action (`/plan off`). See `tools/src/plan_mode_v2.rs`.
const PLAN_SUBMISSION_TOOL: &str = "ExitPlanModeV2";

/// Pull the plan body and its saved path out of an `ExitPlanModeV2` result.
///
/// Returns `None` for anything that is not that shape, so a changed tool
/// output degrades to the ordinary tool cell rather than an empty plan screen.
/// The artifact write is best-effort in the tool, so `planPath` is optional
/// while the plan itself is not.
fn parse_submitted_plan(body: &ToolResultBody) -> Option<(String, Option<String>)> {
    // The tool returns pretty JSON. The live formatter shapes a JSON result
    // it has no renderer for as `Generic` (`format_tool_result_from_raw` →
    // `format_generic_result`), and a wrapped `CapabilityInvoke` result is
    // unwrapped into the same shape; a plain-text body is the other way the
    // same document can arrive. Anything else is not the submission we know.
    let (ToolResultBody::Text { content, .. } | ToolResultBody::Generic { content, .. }) = body
    else {
        return None;
    };
    let value: serde_json::Value = serde_json::from_str(content).ok()?;
    let plan = value.get("plan")?.as_str()?.trim();
    if plan.is_empty() {
        return None;
    }
    let path = value
        .get("planPath")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    Some((plan.to_string(), path))
}

/// 놓은 본문이 남기는 자리. 원문은 세션 전사(디스크)에 그대로 있다.
const DROPPED_BODY: &str =
    "(output dropped to bound memory — the session transcript on disk still has it)";

/// 항목 하나를 트랜스크립트 저장소에 적고, 예산을 넘으면 **오래된 도구·생각
/// 본문부터** 놓는다.
///
/// 자유 함수인 것은 정책을 혼자 시험하기 위해서다 — 이 규칙이 틀리면 긴
/// 실행에서 메모리가 새거나(안 놓거나) 방금 일어난 일을 못 보게 된다
/// (새 것부터 놓거나).
fn record_transcript_item(
    items: &mut Vec<transcript::Entry>,
    bytes: &mut usize,
    cursor: &mut usize,
    item: ReplayItem,
    budget: usize,
) {
    record_transcript_entry(
        items,
        bytes,
        cursor,
        transcript::Entry::Replay(item),
        budget,
    );
}

fn record_transcript_entry(
    items: &mut Vec<transcript::Entry>,
    bytes: &mut usize,
    cursor: &mut usize,
    item: transcript::Entry,
    budget: usize,
) {
    *bytes = bytes.saturating_add(item.retained_bytes());
    items.push(item);
    while *bytes > budget {
        let Some(entry) = items.get_mut(*cursor) else { break };
        *cursor += 1;
        let (transcript::Entry::Replay(ReplayItem::ToolCall { output: Some(body), .. })
            | transcript::Entry::Reasoning(body)) = entry else { continue };
        if body.len() > DROPPED_BODY.len() {
            *bytes -= body.len() - DROPPED_BODY.len();
            *body = DROPPED_BODY.to_string();
        }
    }
}


impl Ui {
    fn width(&self) -> usize {
        self.painter.cols() as usize
    }

    /// 한 프레임 — 커밋 큐를 한 번 흘리고, 높이를 맞추고 뷰포트를 그린다.
    /// 이 사이에 쌓인 히스토리 삽입도 같은 프레임에 함께 나간다.
    fn draw(&mut self) {
        self.draw_with_queue(|| 0);
    }

    fn draw_with_queue(&mut self, pending_blocks: impl FnOnce() -> usize) {
        self.poll_session_scan();
        // An open Alt+A list reads the session's shells again (t-167212): the
        // idle loop draws each second while one runs, so its time and output
        // move then, and no timer of its own is armed.
        if let Some(overview) = self.agents_mut() {
            overview.tend_shells();
        }
        // The interrupt hint says what Esc does to running helpers (t-11354).
        self.pending_input
            .set_running_agents(tools::background_agent_count());
        let sample = super::paint_probe::start(
            self.paint_probe.is_some(),
            || pending_blocks() + self.pending_history.len() + match &self.segment {
                Segment::Text(_, stream) | Segment::Reasoning(_, stream) => stream.queued_lines(),
                Segment::None => 0,
            },
            Instant::now,
        );
        self.reconcile_size();
        let sized = sample.is_some().then(Instant::now);
        self.commit_stream();
        let committed = sample.is_some().then(Instant::now);
        self.paint();
        super::paint_probe::frame(self.paint_probe.as_mut(), sample, sized, committed);
    }

    /// The look at the terminal: its size, and whose it is. A foreground group
    /// that is not zo's means no key ever arrives — see [`tty`]. The idle loop
    /// makes it at the head of every wake — a turn's end, a followup, a
    /// completion — and, when nothing wakes it, on the session's beat while
    /// something runs and every [`IDLE_TEND`] otherwise; a turn and a
    /// compaction make it once a second ([`SIZE_POLL`]). `true` when the screen
    /// was resized; the caller draws.
    fn tend_terminal(&mut self) -> bool {
        tty::reclaim_foreground();
        self.reconcile_size()
    }

    /// The pty's size, asked for directly, against the size the screen was
    /// laid out for — codex's own rule. Its `custom_terminal.rs::draw` reads
    /// `self.size()` from the backend on **every** frame and `autoresize`
    /// resizes when it differs from `last_known_screen_size`; and its
    /// `TuiEvent::Resume` doc says why an event-only path is not enough:
    /// "resize events are not delivered while the process is suspended"
    /// (rust-v0.150.1). A host that resizes the pty without a `SIGWINCH`
    /// reaching this process is the same hole, and the [`Event::Resize`] path
    /// never runs for it. Measured in a `ZeroCode` pane (2026-08-30): the pane
    /// was 44 rows while the viewport sat parked at row 33 with blank rows
    /// under it, and an answer's table body had vanished — rows laid out for
    /// a taller terminal than the pane had become were clamped onto its last
    /// row and overwrote each other. In the hermetic harness a delivered
    /// `SIGWINCH` repaints correctly, so this is the path for the signal that
    /// never came. Called from [`Self::draw`] like codex, plus from
    /// [`Self::tend_terminal`] while idle (at most [`IDLE_TEND`] apart, once a
    /// second while something of the session runs) — the one extension over
    /// codex, whose idle screen waits for the next event to notice. `true`
    /// when the screen was resized; the caller draws.
    fn reconcile_size(&mut self) -> bool {
        let Ok((cols, rows)) = tty::size() else {
            return false;
        };
        // `Painter::resize` clamps; compare against what it would keep, or a
        // pty below the minimum would resize (and repaint) every frame.
        let cols = cols.max(1);
        let rows = rows.max(MIN_ROWS);
        if cols == self.painter.cols() && rows == self.painter.rows() {
            return false;
        }
        self.resize(cols, rows);
        true
    }

    /// 지금 화면에 **스스로 움직이는 것**이 있는가 — 그렇다면 사람이 아무것도
    /// 하지 않아도 프레임을 계속 내야 한다.
    ///
    /// 움직이는 것은 셋뿐이다.
    ///
    /// - 상태 줄([`Status::line`])과, 그 줄의 `elapsed` 를 함께 받는 활성 도구
    ///   셀([`Self::active_cell`]). shimmer 위상도 `(Ns)` 카운터도 경과 시간의
    ///   함수라 프레임마다 달라진다.
    /// - 확정 행을 스크롤백으로 흘려보내는 커밋 애니메이션
    ///   ([`Self::commit_stream`]) — 아직 흘릴 것이 남아 있을 때.
    /// - Max·Ultra·Smart를 새로 고른 뒤 2.5초 안에 끝나는 컴포저/푸터 전환.
    ///
    /// 그 밖의 화면(컴포저·피커·팝업·다이얼로그·히스토리)은 **사건이 있어야**
    /// 달라진다. 그래서 유휴에서 [`FRAME_TICK`] 틱이 하는 일은 같은 바이트를
    /// 초당 서른한 번 다시 계산하는 것뿐이다 — [`App::drive`] 가 이 답으로 그
    /// 틱을 끈다. 뷰포트에 스스로 움직이는 것을 새로 들이면 여기도 함께
    /// 넓혀야 한다.
    fn animating(&self) -> bool {
        if self.transcript().is_some_and(transcript::Transcript::needs_poll) { return true; }
        // The quit reminder has to be painted away when its second lapses.
        if self.status.is_some() || self.quit_reminder_until().is_some() {
            return true;
        }
        match &self.segment {
            Segment::None => false,
            Segment::Text(_, stream) | Segment::Reasoning(_, stream) => stream.is_draining() || self.reveal.holds(),
        }
    }

    /// 확정된 행을 스크롤백으로 흘려보내고, 미확정 줄은 프레임당 1회만 렌더한다.
    fn commit_stream(&mut self) {
        self.let_out(super::reveal::now());
        if self.text_closing && !self.reveal.holds() {
            self.close_segment();
        }
        let is_text = matches!(self.segment, Segment::Text(..));
        let (now_drawn, out) = match &mut self.segment {
            Segment::Text(_, stream) | Segment::Reasoning(_, stream) => {
                stream.refresh_unfinished();
                let now_drawn = stream.drawn();
                let out = if stream.is_draining() {
                    stream.tick()
                } else {
                    Vec::new()
                };
                (now_drawn, out)
            }
            Segment::None => return,
        };
        if is_text && now_drawn > self.segment_drawn {
            let elapsed = self.status.as_ref().map_or(Duration::ZERO, |status| status.elapsed);
            self.words_newest = Some(elapsed);
        }
        self.segment_drawn = now_drawn;
        self.say_stream(&out);
    }

    /// `ctrl+o` during a turn does what it does between turns, in two steps
    /// (t-165470): the view turns now, the live area with it, and the line
    /// that says so is said now; the conversation is drawn again in that view
    /// once the turn has ended, the way a theme chosen during a turn is
    /// ([`App::redraw_in_chosen_theme`]). The saved setting stays as it is,
    /// as it does between turns.
    fn turn_view_during_turn(&mut self) {
        self.view = self.view.other();
        if self.flags.show_thinking {
            self.carry_thinking_over();
        }
        let word = super::strings::conversation_view_note(self.view);
        self.ask_redraw(SystemLevel::Info, word);
    }

    /// A thinking block still being written when the view turns goes on
    /// where the new view keeps one, with what it wrote so far: the full view
    /// in its open cell, the turns view in a buffer of its own, which draws
    /// none. Left where it was, its two parts went to the Ctrl+T record the
    /// second one first (t-166830).
    fn carry_thinking_over(&mut self) {
        if self.compact_turns() {
            if let Segment::Reasoning(id, stream) = &self.segment {
                let carried = (*id, stream.source());
                self.flush_transcript_reasoning();
                self.transcript_reasoning = Some(carried);
                self.segment = Segment::None;
                self.segment_drawn = 0;
            }
        } else if let Some((id, written)) = self.transcript_reasoning.take() {
            // The block goes on: its row says how long it took from when it
            // began, not from when the view turned (t-167039).
            let began = self.reasoning_started;
            self.open_reasoning(id);
            self.reasoning_started = began;
            if let Segment::Reasoning(_, stream) = &mut self.segment {
                stream.push(&written);
            }
        }
    }

    /// The answer's words that are due by `now` go into its stream.
    fn let_out(&mut self, now: Instant) {
        if let Segment::Text(_, stream) = &mut self.segment {
            let out = self.reveal.take(now);
            if !out.is_empty() {
                #[cfg(test)]
                TEST_STREAM_PUSHES.with(|cell| cell.set(cell.get() + 1));
                stream.push(&out);
            }
        }
    }

    /// The same Markdown rows enter history whether the next block is a call
    /// or an answer. Its unfinished last line remains owned by the stream.
    fn say_stream(&mut self, rows: &[Line]) {
        if !rows.is_empty() {
            self.history(rows);
            if self.compact_turns() && matches!(self.segment, Segment::Text(..)) {
                self.history_tail = HistoryTail::Answer;
            }
        }
    }

    /// Feed the reasoning block's word to the status header
    /// ([`thinking::live_heading`]).
    ///
    /// The header remains `Working` until a closed `**heading**` or a complete
    /// sentence arrives; a half-written sentence is neither stable task status
    /// nor worth a repaint. The word is offered to the row
    /// ([`super::view::Status::offer_header`]), which keeps each word for its
    /// dwell: a model that ends a sentence every second, or a summary that
    /// comes in blocks a moment apart, changes the row once in a few seconds
    /// and does not flash `Working` between two blocks.
    fn absorb_reasoning_heading(&mut self, id: u64, text: &str, done: bool) {
        if done {
            self.reasoning_scan = None;
            if let Some(status) = self.status.as_mut() {
                status.offer_header(None);
            }
            return;
        }
        match &mut self.reasoning_scan {
            // Already took this block's bold heading — stop buffering it.
            Some((scan_id, None)) if *scan_id == id => return,
            Some((scan_id, Some(buffer))) if *scan_id == id => {
                buffer.push_str(text);
                thinking::bound_scan(buffer, thinking::SCAN_KEEP_BYTES);
            }
            // A new block starts its own search, and its own heading.
            _ => {
                self.reasoning_scan = Some((id, Some(text.to_string())));
                self.reasoning_about = None;
            }
        }
        // Until the block has a heading of its own the row says the one thing
        // known of it, where it said `Working` as for any other wait — or,
        // where a heading still stands and `Working` waits to follow it, that
        // waits instead.
        if let Some(status) = self.status.as_mut() {
            if status.header == Status::DEFAULT_HEADER || status.waiting_header() == Some(Status::DEFAULT_HEADER) {
                status.offer_header(Some(super::strings::THINKING));
            }
        }
        let Some((_, Some(buffer))) = &self.reasoning_scan else {
            return;
        };
        let titled = thinking::leading_bold_heading(buffer).is_some();
        let Some(heading) = thinking::live_heading(buffer, thinking::LIVE_HEADING_MAX_COLUMNS)
        else {
            return;
        };
        if titled {
            if let Some((_, slot)) = self.reasoning_scan.as_mut() {
                *slot = None;
            }
        }
        if let Some(status) = self.status.as_mut() {
            // A plain sentence already appears under the marks status.
            // Keep the body row and give its header the phase instead.
            let header = if self.flags.show_thinking && !titled {
                super::strings::THINKING
            } else {
                &heading
            };
            status.offer_header(Some(header));
        }
        self.reasoning_about = Some(heading);
    }

    /// The sentence the thinking is writing, onto the row under the working
    /// row ([`thinking::live_line`]).
    ///
    /// A model that reasons for half a minute before its first word left the
    /// screen on one row whose clock was the only thing that moved, and it
    /// read as a turn that had stopped (zo 1.1.143, a model at high effort:
    /// sixteen to fifty-eight seconds, 2026-11-12). The words are only shown
    /// here: the block is said as it always was when it ends. They stay
    /// between one block and the next — a summary that comes in parts is one
    /// train of thought — and go when the answer or a call begins. Hidden
    /// thinking (`/thinking`) shows none.
    fn absorb_thinking_tail(&mut self, text: &str, done: bool) {
        if !self.flags.show_thinking {
            return;
        }
        self.thinking_said.push_str(text);
        // A block's end is a break between words: the next block's first word
        // does not run into this one's last.
        if done && !self.thinking_said.is_empty() {
            self.thinking_said.push('\n');
        }
        thinking::bound_scan(&mut self.thinking_said, thinking::TAIL_KEEP_BYTES);
        if !text.is_empty() {
            self.refresh_status_details();
        }
    }

    /// The thinking's words leave the rows under the working row: the answer
    /// or a call began.
    fn end_thinking_tail(&mut self) {
        if self.thinking_said.is_empty() {
            return;
        }
        self.thinking_said.clear();
        self.thinking_row = thinking::HeldRow::default();
        self.refresh_status_details();
    }

    /// The turn's clock moved on: the working row's ([`Status::set_elapsed`]),
    /// and words waiting for the row under it take that row once its
    /// sentence has stood its dwell ([`thinking::HeldRow`]) — a model that
    /// pauses mid-thought does not leave them waiting for its next delta.
    fn tick_status(&mut self, elapsed: Duration) {
        if let Some(status) = self.status.as_mut() {
            status.set_elapsed(elapsed);
        }
        if self.thinking_row.is_waiting() {
            self.refresh_status_details();
        }
    }

    /// `/thinking`: show or hide thinking cells from here on. Screen-only,
    /// so it answers at once, mid-turn or idle; the block already open keeps
    /// the setting it started with.
    fn toggle_thinking(&mut self) {
        // Three steps: one row, the whole block, none.
        let (shown, one_row, word) = match (self.flags.show_thinking, self.thinking_line) {
            (true, true) => (true, false, super::strings::THINKING_WHOLE),
            (true, false) => (false, false, super::strings::THINKING_HIDDEN),
            (false, _) => (true, true, super::strings::THINKING_ONE_LINE),
        };
        self.flags.show_thinking = shown;
        self.thinking_line = one_row;
        self.note(SystemLevel::Info, word);
    }

    /// The route fact the turn's seats published (t-5872), onto the status
    /// row's inline slot — codex's place for optional context after the
    /// interrupt hint. `None` clears it.
    fn set_route_fact(&mut self, fact: Option<RouteFact>) {
        self.route_fact = fact;
        let word = self.route_fact.as_ref().map(|fact| {
            super::strings::route_fact(
                fact.who.word(),
                fact.model.as_deref(),
                fact.effort,
                fact.reason,
            )
        });
        if let Some(status) = self.status.as_mut() {
            status.set_inline_message(word);
        }
    }

    /// Take a permission change while a turn is running.
    ///
    /// The live half lands now and the rest is queued, and the note says which
    /// is which. Reporting "runs when this turn ends" alone was wrong once the
    /// shared cell existed — the boundary really does move immediately — and
    /// reporting a plain success would be worse, because the running turn keeps
    /// asking for approval under the old policy.
    fn take_permission_mode_mid_turn(&mut self, mode: PermissionMode) {
        let label = active_permission_label(mode);
        let narrowing = permission_rank(mode) < permission_rank(self.permission_mode);
        let live = self.apply_live_permission_mode(mode);
        self.deferred.push(Deferred::Permission(mode));
        let text = match (live, narrowing) {
            // Widening: the live half is the useful half — the boundary opens
            // now and the approval policy follows at the turn boundary.
            (true, false) => {
                format!("Permissions → {label} · file access now, approvals when this turn ends")
            }
            // Narrowing: the same sentence would read as "read-only is in
            // force", and it is not. The shared cell restores the workspace
            // boundary immediately, but this turn keeps the policy it started
            // with, so writes it already considers allowed keep going. Measured:
            // 12 in-workspace writes ran to completion after the switch while
            // only escapes were refused. Say what actually stops it.
            (true, true) => format!(
                "Permissions → {label} · workspace boundary now; this turn keeps its \
                 approvals until it ends — press esc to stop it"
            ),
            (false, _) => format!("Permissions → {label} when this turn ends"),
        };
        self.note(SystemLevel::Info, &text);
    }

    fn next_permission_mode(&self) -> PermissionMode {
        next_permission_mode(self.permission_mode)
    }

    /// Widen (or narrow) what tools may touch **right now**, for a turn that is
    /// already running.
    ///
    /// Only half of a permission switch can be live. The registry's shared cell
    /// governs the file-tool workspace boundary and every registry clone reads
    /// it, so writing it here takes effect on the next tool call. The approval
    /// policy lives inside the runtime the turn owns behind `&mut`, so it can
    /// only swap once the turn ends. Returns whether the live half landed, so
    /// the caller can tell the user which half they got instead of implying the
    /// whole switch did.
    fn apply_live_permission_mode(&mut self, mode: PermissionMode) -> bool {
        self.permission_mode = mode;
        // The person set the mode themselves: what plan mode kept to put back
        // on leaving it is no longer theirs to have restored (153).
        tools::forget_plan_mode_put_backs();
        write_permission_cell(self.permission_cell.as_deref(), mode)
    }

    /// Put (or clear) ordinary foreground-tool context under the status header.
    /// Drop an OSC palette reply before it reaches the composer or keybindings.
    fn swallow_late_osc_reply(&mut self, key: &KeyEvent) -> bool {
        self.osc_guard.as_mut().is_some_and(|guard| guard.swallows(key, Instant::now()))
    }

    /// Install the collector's latest in-memory snapshot. Agent rows take the
    /// bounded details area while any are live; the ordinary tool context is
    /// restored as soon as the snapshot becomes empty.
    fn set_subagent_progress(&mut self, progress: Vec<SubagentProgress>) {
        self.subagent_wave.refresh(&progress);
        if subagent_event_arrived(&self.subagent_progress, &progress) {
            if let Some(status) = self.status.as_mut() {
                status.note_activity_event();
            }
        }
        self.subagent_progress = progress;
        let progress = self.subagent_progress.clone();
        if let Some(overview) = self.agents_mut() {
            overview.refresh(progress);
        }
        self.refresh_spawn_cell_progress();
        self.refresh_status_details();
    }

    /// Hand the poller's newest rows to the spawn cell in the viewport.
    ///
    /// The rows are rebuilt only here — once per poll (a second), not once per
    /// frame — and each is keyed by the `tool_use` id the helper stamped on its
    /// own manifest, which is the only key two concurrent helpers cannot
    /// share.
    fn refresh_spawn_cell_progress(&mut self) {
        if !self.tool_cell.as_ref().is_some_and(ToolGroup::is_spawning) {
            return;
        }
        let rows: Vec<(String, String)> = self
            .subagent_progress
            .iter()
            .filter_map(|row| {
                Some((row.tool_call_id.clone()?, subagent_cell_progress(row)))
            })
            .collect();
        // The file each helper writes its report to, for its finished cell.
        let reports: Vec<(String, String)> = self
            .subagent_progress
            .iter()
            .filter_map(|row| {
                Some((row.tool_call_id.clone()?, row.report.as_ref()?.display().to_string()))
            })
            .collect();
        // The helpers that run on the helper model the person chose, as each
        // one's own record says: their calls say `sidekick` with that model
        // and effort (v2 PR 3; review t-147804, 11).
        let sidekicks: Vec<(String, super::tools::Sidekick)> = self
            .subagent_progress
            .iter()
            .filter(|row| row.sidekick)
            .filter_map(|row| {
                Some((row.tool_call_id.clone()?, super::tools::Sidekick {
                    model: row.model.clone()?,
                    effort: row.effort.clone(),
                }))
            })
            .collect();
        if let Some(cell) = self.tool_cell.as_mut() {
            cell.set_spawn_progress(&rows);
            cell.set_spawn_reports(&reports);
            cell.set_spawn_sidekicks(&sidekicks);
        }
    }

    fn refresh_status_details(&mut self) {
        let mut details = Vec::new();
        let mut names_helpers = false;
        if let Some(summary) = self.subagent_wave.summary() {
            details.push(summary);
            let spawn_cell_owns_rows = self
                .tool_cell
                .as_ref()
                .is_some_and(|cell| cell.is_spawning() && cell.is_active());
            if !spawn_cell_owns_rows {
                names_helpers = !self.subagent_progress.is_empty();
                details.extend(
                    self.subagent_progress
                        .iter()
                        .map(subagent_status_detail)
                        .chain(self.subagent_wave.sticky_completed_rows()),
                );
            }
        }
        if details.is_empty() && !self.thinking_said.is_empty() {
            // One row, cut to its room: the words never wrap, so the rows
            // above it do not move as they come; and held, so a sentence
            // stands its dwell however fast the lines of a thought come.
            let columns = super::view::status_detail_columns(self.width());
            let elapsed = self.status.as_ref().map_or(Duration::ZERO, |status| status.elapsed);
            // The working row's word, where it says more than that the model
            // is at work: a sentence it says is not held under it.
            let above = self
                .status
                .as_ref()
                .map(|status| status.header.as_str())
                .filter(|word| *word != Status::DEFAULT_HEADER && *word != super::strings::THINKING)
                .unwrap_or_default();
            let line = thinking::without_headings(&self.thinking_said)
                .and_then(|said| self.thinking_row.offer(&said, columns, elapsed, above));
            details.extend(line);
        }
        if let Some(status) = self.status.as_mut() {
            status.set_details_max_lines(details.len().max(STATUS_DETAILS_DEFAULT_MAX_LINES));
            status.set_details(details, StatusDetailsCapitalization::Preserve);
            status.names_helpers = names_helpers;
        }
    }

    /// Put the Working line's fact on the events channel, once per change.
    ///
    /// This is the ONLY road for elapsed seconds, model waits, retries and
    /// quiet stretches: `session_status.activity` is a status card the window
    /// replaces in place, so saying it every second costs nothing and demotes
    /// nothing. The hook road is deliberately absent here. A `PreToolUse` is
    /// one real tool start ([`Ui::observe`]); repeating it every second — and
    /// spelling `quiet` or `waiting` as a tool — turned a pane parked on an
    /// approval back to "working" in the window, dropped its Allow/Deny
    /// panel, and filled its activity ring with a stopwatch (t-2550).
    fn publish_working_activity(&mut self, ide: Option<&events::EventsChannel>) {
        let card = self
            .status
            .as_ref()
            .and_then(Status::activity)
            .map(|activity| events::ActivityCard {
                verb: activity.verb(),
                target: activity.target(),
                phase: super::strings::ACTIVITY_PHASE_STARTED.to_string(),
                elapsed_secs: activity.elapsed().as_secs(),
            });
        if matches!(&self.published_activity, PublishedActivity::Value(last) if last == &card) {
            return;
        }
        if let Some(channel) = ide {
            channel.publish_activity(card.clone());
        }
        self.published_activity = PublishedActivity::Value(card);
    }

    /// What the screen had drawn of the conversation is gone and is about to
    /// be drawn again from the saved turns — the view was turned. The session
    /// and what it has cost stay as they are; only what a replay rebuilds is
    /// let go, so nothing is recorded twice.
    fn forget_drawn(&mut self) {
        if self.transcript().is_some() {
            self.overlay = None;
        }
        self.transcript_items = Arc::default();
        self.transcript_bytes = 0;
        self.transcript_evict_cursor = 0;
        self.transcript_answer.clear();
        self.transcript_reasoning = None;
        self.segment = Segment::None;
        self.segment_drawn = 0;
        self.reveal.flush();
        self.text_closing = false;
        self.tools.clear();
        self.unseated.clear();
        self.committed_tool_calls.clear();
        self.tool_cell = None;
        self.quiet_loop_cell = None;
        self.quiet_candidate = None;
        self.turn_tally = TurnTally::default();
        self.turn_checks.clear();
        self.history_tail = HistoryTail::Other;
    }

    /// 대화가 갈렸다 — 열려 있던 스트림·도구 셀·상태를 놓는다.
    ///
    /// `/resume` 과 `/new` 가 세션을 갈아 끼우는 자리에서 부른다. 스크롤백은
    /// 건드리지 않는다(append-only 계약); `/clear` 만 별도로 터미널을 비운다.
    fn reset_conversation(&mut self) {
        self.cancel_theme_picker();
        self.overlay = None;
        self.transcript_items = Arc::default();
        self.transcript_bytes = 0;
        self.transcript_evict_cursor = 0;
        self.redraw_takes_the_record = false;
        self.transcript_answer.clear();
        self.transcript_reasoning = None;
        self.last_answer.clear();
        self.usage = TokenUsage::default();
        self.ctx_tokens = 0;
        self.usage_known = false;
        self.segment = Segment::None;
        self.segment_drawn = 0;
        self.reveal.flush();
        self.text_closing = false;
        self.pending_input.clear();
        self.tools.clear();
        self.unseated.clear();
        self.committed_tool_calls.clear();
        self.tool_cell = None;
        self.quiet_loop_cell = None;
        self.quiet_candidate = None;
        self.turn_agent_count = 0;
        self.turn_tally = TurnTally::default();
        self.turn_checks.clear();
        self.end_rows.clear();
        self.status = None;
        self.active_effort = None;
        self.subagent_progress.clear();
        self.subagent_wave = SubagentWave::default();
        self.published_activity = PublishedActivity::Never;
        self.parked = None;
        self.warnings.clear();
        self.mentions.close();
        self.mention_rerank.disarm();
        self.skill_catalog = None;
        self.callables = None;
        self.file_search.forget_touched();
    }

    /// 화면이 이미 아는 것만으로 세운 `/status` 재료.
    ///
    /// 턴이 도는 동안 세션은 턴 task 에 있어 물어볼 수 없다. 그런데 카드가 묻는
    /// 일곱 가지는 푸터와 배너가 이미 들고 있는 것들이라, 그때는 여기서 답한다.
    /// 다른 점은 컨텍스트 토큰 하나뿐이다: 세션은 런타임의 추정치를 주고 여기는
    /// 원장이 실어 준 마지막 누적 사용량으로 센다([`usage_context_tokens`]) —
    /// 도는 턴이 아직 보고하지 않은 몫만큼 뒤처지지만, 턴 중에 물었으니 그것이
    /// 정직한 답이다.
    fn status_facts(&self) -> crate::status_format::StatusFacts {
        crate::status_format::StatusFacts {
            model: self.model.clone(),
            effort: (!self.effort.is_empty()).then(|| self.effort.clone()),
            cwd: self.cwd.clone(),
            permissions: crate::permission_mode::mode_label(self.permission_mode),
            // A queued `Deferred::Permission` IS the pending half: the label
            // above already moved, and the approval policy has not.
            permissions_pending: self
                .deferred
                .iter()
                .any(|deferred| matches!(deferred, Deferred::Permission(_))),
            session_id: self.session_id.clone(),
            context_tokens: self.ctx_tokens,
            goal: self.goal.clone(),
            autonomous: self.autonomous.clone(),
            loops: self.loops.clone(),
        }
    }

    /// 뷰포트의 **활성 셀 칸** 하나. codex 도 칸은 하나다
    /// (`transcript.active_cell`) — 도는 도구 셀이 우선이고, 없으면 스트림의
    /// 미확정 꼬리가 앉는다. 끝났지만 아직 안 접힌 도구 셀도 이 칸에 남는다
    /// (`should_flush` 가 거짓인 동안).
    ///
    /// 두 번째 값은 "꼬리가 칸을 쥐었는가" — 그때 codex 는 Working 줄을
    /// 감춘다(`sync_active_stream_tail` → `hide_status_indicator`).
    fn active_cell(&self, width: usize) -> (Vec<Line>, bool) {
        if self.compact_turns() {
            if let Some(cell) = self.tool_cell.as_ref().filter(|cell| cell.uses_turns_live_rows()) {
                let elapsed = self.status.as_ref().map_or(Duration::ZERO, |status| status.elapsed);
                return (cell.turns_live_rows(width, elapsed, self.history_tail == HistoryTail::ToolCell), false);
            }
        }
        self.live_cell(width)
    }

    /// The one live cell: the running tool cell, the stream's unsettled tail,
    /// a finished cell still open for its next call, or a quiet loop's row.
    fn live_cell(&self, width: usize) -> (Vec<Line>, bool) {
        let elapsed = self.status.as_ref().map_or(Duration::ZERO, |status| status.elapsed);
        if let Some(cell) = self.tool_cell.as_ref().filter(|cell| cell.is_active()) {
            return (cell.lines(width, elapsed), false);
        }
        let tail = match &self.segment {
            Segment::None => Vec::new(),
            Segment::Text(_, stream) | Segment::Reasoning(_, stream) => stream.tail(),
        };
        if !tail.is_empty() {
            return (tail, true);
        }
        match self.tool_cell.as_ref() {
            Some(cell) => (cell.lines(width, elapsed), false),
            None => (
                self.quiet_loop_cell
                    .as_ref()
                    .map_or_else(Vec::new, |cell| cell.lines.clone()),
                false,
            ),
        }
    }

    fn picker(&self) -> Option<&ModelMenu> {
        match self.overlay.as_ref()? {
            ViewportOverlay::Model(menu) => Some(menu),
            _ => None,
        }
    }

    fn picker_mut(&mut self) -> Option<&mut ModelMenu> {
        match self.overlay.as_mut()? {
            ViewportOverlay::Model(menu) => Some(menu),
            _ => None,
        }
    }

    fn sessions(&self) -> Option<&sessions::SessionPicker> {
        match self.overlay.as_ref()? {
            ViewportOverlay::Sessions(picker) => Some(picker),
            _ => None,
        }
    }

    fn sessions_mut(&mut self) -> Option<&mut sessions::SessionPicker> {
        match self.overlay.as_mut()? {
            ViewportOverlay::Sessions(picker) => Some(picker),
            _ => None,
        }
    }

    fn permissions_mut(&mut self) -> Option<&mut PermissionPicker> {
        match self.overlay.as_mut()? {
            ViewportOverlay::Permissions(picker) => Some(picker),
            _ => None,
        }
    }

    fn theme_picker_mut(&mut self) -> Option<&mut ThemePicker> {
        match self.overlay.as_mut()? {
            ViewportOverlay::Theme(picker) => Some(picker),
            _ => None,
        }
    }

    fn take_theme_picker(&mut self) -> Option<ThemePicker> {
        match self.overlay {
            Some(ViewportOverlay::Theme(_)) => match self.overlay.take() {
                Some(ViewportOverlay::Theme(picker)) => Some(*picker),
                _ => None,
            },
            _ => None,
        }
    }

    fn agents(&self) -> Option<&agents::Overview> {
        match self.overlay.as_ref()? {
            ViewportOverlay::Agents(overview) => Some(overview),
            _ => None,
        }
    }

    fn agents_mut(&mut self) -> Option<&mut agents::Overview> {
        match self.overlay.as_mut()? {
            ViewportOverlay::Agents(overview) => Some(overview),
            _ => None,
        }
    }

    fn footer_view(&self) -> Option<&FooterView> {
        match self.overlay.as_ref()? {
            ViewportOverlay::Footer(view) => Some(view),
            _ => None,
        }
    }

    fn footer_view_mut(&mut self) -> Option<&mut FooterView> {
        match self.overlay.as_mut()? {
            ViewportOverlay::Footer(view) => Some(view),
            _ => None,
        }
    }

    fn transcript(&self) -> Option<&transcript::Transcript> {
        match self.overlay.as_ref()? {
            ViewportOverlay::Transcript(view) => Some(view),
            _ => None,
        }
    }

    fn transcript_mut(&mut self) -> Option<&mut transcript::Transcript> {
        match self.overlay.as_mut()? {
            ViewportOverlay::Transcript(view) => Some(view),
            _ => None,
        }
    }

    fn recovery(&self) -> Option<&super::recovery::View> {
        match self.overlay.as_ref()? {
            ViewportOverlay::Recovery(view) => Some(view),
            _ => None,
        }
    }

    fn recovery_mut(&mut self) -> Option<&mut super::recovery::View> {
        match self.overlay.as_mut()? {
            ViewportOverlay::Recovery(view) => Some(view),
            _ => None,
        }
    }

    fn set_overlay(&mut self, next: ViewportOverlay) {
        self.cancel_theme_picker();
        self.overlay = Some(next);
    }

    fn pager_lines(&mut self, width: usize, rows: usize) -> Option<Vec<Line>> {
        match self.overlay.as_mut()? {
            ViewportOverlay::Transcript(view) => Some(view.lines(width, rows)),
            ViewportOverlay::Recovery(view) => Some(view.lines(width, rows)),
            _ => None,
        }
    }

    fn layout_footer_page(&mut self, width: usize) {
        let budget = usize::from(self.painter.popup_budget());
        if let Some(FooterView::Page(viewer)) = self.footer_view_mut() {
            viewer.layout(width, budget);
        }
    }

    fn show_runtime_notices(&mut self) {
        // Catalog discoveries and warnings from a rebuilt runtime arrive between turns.
        for text in crate::runtime_support::drain_catalog_notices() {
            self.note(SystemLevel::Info, &text);
        }
        for text in crate::runtime_support::drain_startup_warnings() {
            self.note(SystemLevel::Warn, &text);
        }
        self.refresh_login_note();
    }

    fn paint(&mut self) {
        let cursor = self.paint_rows();
        self.painter.end(cursor);
    }

    fn active_pager_and_shortcuts(
        &mut self,
        parked_active: bool,
    ) -> (Option<Vec<Line>>, Option<Vec<Line>>) {
        if parked_active {
            return (None, None);
        }
        let pager_width = self.painter.cols() as usize;
        let pager_rows = self.painter.max_height() as usize;
        let pager = self.pager_lines(pager_width, pager_rows);
        let shortcuts = matches!(self.footer_view(), Some(FooterView::Shortcuts))
            .then(|| shortcuts::card(pager_width, self.turn_running()));
        self.layout_footer_page(pager_width);
        (pager, shortcuts)
    }

    fn active_warnings(&self, parked_active: bool) -> Option<&[Line]> {
        if parked_active {
            return None;
        }
        match self.footer_view() {
            Some(FooterView::Page(viewer)) => Some(viewer.rows()),
            _ => None,
        }
    }

    /// [`Self::paint`] up to the frame's end: the rows are in the painter's
    /// frame, not yet written out, and the cursor's place is handed back. A
    /// test reads the frame's bytes here.
    /// How long the idle loop rests with nothing to wake it: to the next
    /// second's turn while a background shell runs — the session's pulse
    /// counts helpers and the marks of what has ended, not a shell that runs —
    /// else [`IDLE_TEND`] (t-165470).
    fn idle_tend(&self) -> Duration {
        if self.background_shells.load() > 0 {
            runtime::helper_activity::until_next_beat()
        } else {
            IDLE_TEND
        }
    }

    fn live_footer_tasks(&self) -> Vec<view::LiveTaskRow> {
        let shell_count = self.background_shells.load();
        if self.subagent_progress.is_empty() && shell_count == 0 {
            return Vec::new();
        }
        // A helper whose spawn call is still live in the cell above has its
        // row there (`refresh_spawn_cell_progress`), so the list leaves it
        // out (t-164368).
        let live_cell = self.tool_cell.as_ref().filter(|cell| cell.is_spawning());
        let in_live_cell = |agent: &&SubagentProgress| {
            live_cell
                .zip(agent.tool_call_id.as_deref())
                .is_some_and(|(cell, id)| cell.contains_call(id) && !cell.has_result(id))
        };
        // A row links to itself by its helper's or shell's id where a click
        // on it can open it: the window asks this zo over its channel
        // (t-167212, [`run_links_drawn`]).
        let links = run_links_drawn();
        let link = |id: &str| if links { super::ansi::Hyperlink::run_row(id) } else { None };
        let mut tasks: Vec<view::LiveTaskRow> = self
            .subagent_progress
            .iter()
            .filter(|agent| !in_live_cell(agent))
            .map(|agent| view::LiveTaskRow {
                kind: view::LiveTaskKind::Agent,
                label: agent.label.clone(),
                detail: agent.activity.clone(),
                elapsed: agent.elapsed,
                tool_calls: Some(agent.tool_calls),
                quiet: agent.may_be_stuck(),
                link: link(&agent.agent_id),
            })
            .collect();
        if shell_count > 0 {
            let now_unix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            for shell in self.background_shells.snapshot() {
                tasks.push(view::LiveTaskRow {
                    kind: view::LiveTaskKind::Shell,
                    label: "shell".to_string(),
                    link: link(&shell.task_id),
                    detail: shell.label,
                    elapsed: Duration::from_secs(now_unix.saturating_sub(shell.started_epoch)),
                    tool_calls: None,
                    quiet: false,
                });
            }
        }
        tasks
    }

    fn paint_rows(&mut self) -> Option<(u16, u16)> {
        let now = Instant::now();
        // 페이저는 뷰포트를 통째로 쓴다. 렌더가 창 높이를 정하므로 여기서
        // 미리 접어 두고(`&mut`), 프레임에는 그 줄들을 빌려준다 — 아래의
        // 불변 빌림들(`parked_dialog`, `overlay`)보다 **먼저**여야 한다.
        let parked_active = self.parked.is_some();
        let (pager, shortcuts) = self.active_pager_and_shortcuts(parked_active);
        let dialog = self.parked_dialog();
        let question = self.parked_question().or_else(|| {
            (!parked_active)
                .then(|| self.agents().and_then(agents::Overview::question))
                .flatten()
        });
        let composer = if parked_active {
            &self.composer
        } else {
            self.agents()
                .and_then(agents::Overview::composer)
                .unwrap_or(&self.composer)
        };
        let popup = self.popup();
        let (active, tail_owns_slot) = self.active_cell(self.painter.cols() as usize);
        let pending_input = self.pending_input.lines(self.painter.cols() as usize);
        let display_effort = self.footer_effort();
        let context_used_tokens = self
            .usage_known
            .then_some(self.ctx_tokens);
        let context_left = self.context_left();
        // A surface up for a while and then gone — a picker, a dialog, a
        // question, the composer's own suggestion list — is a popup: drawn
        // over the rows above the head, and given back when it closes, so
        // the head is where it was and nothing is left blank. Its height
        // comes from what the painter can give back, not from the screen
        // alone. Growth that becomes history (a streaming cell, a typed
        // paragraph) is not a popup: it scrolls, and the history it turns
        // into pushes the head back down.
        // The start page stands only over an idle, empty conversation with
        // nothing of the bottom pane's own to show above the composer.
        let start_page = self.start.as_ref().filter(|_| {
            self.status.is_none()
                && active.is_empty()
                && pending_input.is_empty()
                && !parked_active
                && self.overlay.is_none()
        });
        let whole = dialog.is_some()
            || (!parked_active
                && (self.overlay().is_some()
                    || self.sessions().is_some()
                    || pager.is_some()
                    || self.footer_view().is_some()))
            || question.is_some()
            || popup.is_some()
            || self.mentions.is_open()
            || start_page.is_some();
        let max_rows = if whole {
            self.painter.popup_budget()
        } else {
            self.painter.max_height()
        };
        let (footer_model, model_note) = self.footer_model();
        let live_tasks = self.live_footer_tasks();
        if let Some(status_line) = self.status_line.as_ref() {
            status_line.start_once(|| self.status_line_facts());
        }
        let status_line = self.status_line.as_ref().and_then(super::status_line::StatusLine::text);
        let frame = Frame {
            composer,
            effort_tier: self.effort_tier,
            permission: self.permission_mark(),
            status_line: status_line.as_deref(),
            now,
            status: self.status.as_ref(),
            pending_input: (!pending_input.is_empty()).then_some(pending_input.as_slice()),
            active: (!active.is_empty()).then_some(active.as_slice()),
            // Where an answer shows as it is written, the working row stands
            // aside while the answer's words come ([`Self::words_come`]).
            tail_owns_slot: self.words_come(),
            // So do the rows of a turn's work: the call that runs now is
            // the last of them, and a short pane must not cut it off.
            active_keeps_newest: tail_owns_slot,
            dialog,
            question,
            picker: (!parked_active).then(|| self.overlay()).flatten(),
            sessions: (!parked_active).then(|| self.sessions()).flatten(),
            start: start_page,
            start_notes: &self.start_notes,
            pager: pager.as_deref(),
            popup: popup.as_ref(),
            mention: self.mentions.popup(),
            shortcuts: shortcuts.as_deref(),
            warnings: self.active_warnings(parked_active),
            hints: self.footer_hints(),
            model: footer_model,
            effort: &display_effort,
            model_note,
            cwd: &self.footer_location,
            context_left,
            context_used_tokens,
            live_tasks: &live_tasks,
            plan_mode: self.permission_mode == PermissionMode::ReadOnly,
            goal_status: goal::footer_status_from_snapshot(&self.goal, &self.autonomous),
            loop_status: (self.loops != "none").then_some(self.loops.as_str()),
            width: self.painter.cols() as usize,
            max_rows: max_rows as usize,
            max_height: usize::from(self.painter.max_height()),
        };
        let model_band = (!parked_active)
            .then(|| self.picker().map(|menu| menu.focus_style))
            .flatten();
        let built = view::build_with_model_band(&frame, model_band);
        let dense = self.work_opens_dense(tail_owns_slot) || self.tail_continues_its_answer(tail_owns_slot);
        self.place(built, whole, dense)
    }

    /// Whether the answer's words come: they are the turn's newest
    /// ([`Self::words_newest`]), the last of them drawn less than the look's
    /// wait bar ago ([`super::view::WAIT_NAMED_AFTER`]), and no wait has a
    /// name. The working row stands aside that long — codex's rule,
    /// `hide_status_indicator` while a stream tail stands. Under the growing
    /// answer it moved down a row for every row said and back up as they went
    /// into the transcript (t-135806: 11 moves in 15.7 s on 100×30). It comes
    /// back for a call, a thinking block, the stream's next phase, anything
    /// said after the words, a wait it can name, and words that stop for the
    /// bar: no phase need say the stream went quiet.
    fn words_come(&self) -> bool {
        self.words_newest.is_some_and(|drawn_at| {
            self.status.as_ref().is_none_or(|status| {
                status.elapsed.saturating_sub(drawn_at) < super::view::WAIT_NAMED_AFTER
                    && status.activity().is_none()
            })
        })
    }

    /// Whether the work in the viewport stands on the row right under the
    /// transcript's last, with no gap row above it — where the cell it
    /// becomes is committed: any cell under the person's band, whose last row
    /// is blank already ([`Self::push_history`]), and a tool cell under a
    /// tool cell ([`Self::commit_group`]). With the gap it would stand a
    /// row lower than it lands, and jump when it is said.
    fn work_opens_dense(&self, tail_owns_slot: bool) -> bool {
        match self.history_tail {
            HistoryTail::UserBand => true,
            HistoryTail::ToolCell | HistoryTail::Answer => !tail_owns_slot && self.tool_cell.is_some(),
            HistoryTail::Other => false,
        }
    }

    /// Whether the live rows are the next rows of an answer whose earlier
    /// rows are in the transcript already: they stand right under those, with
    /// no gap row, as they will once the line ends — a gap would put the line
    /// a row lower than it lands.
    fn tail_continues_its_answer(&self, tail_owns_slot: bool) -> bool {
        tail_owns_slot
            && matches!(&self.segment, Segment::Text(_, stream) if !stream.is_empty())
    }

    /// Put the built rows on the screen: the head sized for them — as a popup
    /// over the rows above it when `whole` — then painted and the cursor set.
    ///
    /// The rows that say the work in progress stand under the transcript's
    /// last row — without the gap row they open with when `dense` — and the rest keeps
    /// the floor: a turn reads from the person's words down while it runs,
    /// the way it stands once it is said.
    fn place(&mut self, built: view::Built, whole: bool, dense: bool) -> Option<(u16, u16)> {
        let view::Built { mut rows, mut cursor, work_rows } = built;
        if whole {
            let height = u16::try_from(rows.len()).unwrap_or(u16::MAX);
            // History goes under the popup first; then the popup goes back up
            // over the rows that are there now.
            self.flush_history();
            self.painter.set_popup_height(height);
        } else {
            let mut work = work_rows;
            if work > 0 && dense && rows.first().is_some_and(|row| *row == Line::empty()) {
                rows.remove(0);
                work -= 1;
                cursor = cursor.map(|(col, row)| (col, row.saturating_sub(1)));
            }
            let height = u16::try_from(rows.len()).unwrap_or(u16::MAX);
            let work = u16::try_from(work).unwrap_or(u16::MAX);
            // The head is sized first, so a finished cell's lines push it back
            // down onto the floor — see `history`. History under a head that
            // covers the screen folds it to one row on the floor first, so the
            // size is asked for again: the second call is a no-op otherwise,
            // and after a fold it grows the head back from the floor, so the
            // rows painted and the cursor placed below agree with `height`.
            // With work to lift, the second call also takes back whatever
            // rows the history left under itself.
            self.painter.set_lifted_height(work, height);
            if self.flush_history() {
                self.painter.set_lifted_height(work, height);
            }
            // Nobody working: the rows a mid-turn shrink left under the
            // footer go back above it, and the composer rests on the floor.
            if self.status.is_none() {
                self.painter.settle_on_the_floor();
            }
        }
        self.painter.paint(&rows);
        cursor.map(|(col, row)| self.painter.absolute(col, row))
    }

    /// History is held until the frame that follows it has sized the head.
    ///
    /// A finished cell hands over its lines and, in the same frame, the head
    /// shrinks by the rows the cell took. Inserted first, the lines scrolled
    /// in above a head that then shrank in place and left blank rows under
    /// itself — the composer floating mid-screen until enough later history
    /// pushed it down ("자꾸 빈공백이 발생해", 2026-09-02). Inserted after
    /// the shrink, the same lines push the head straight back onto the floor.
    fn history(&mut self, lines: &[Line]) {
        if lines.is_empty() {
            return;
        }
        // The first message takes the place of the start page. Its pending
        // notices still belong above that message.
        if self.start.is_some() {
            let notes = self.close_start_page();
            self.pending_history.extend(notes);
        }
        // A notice, a new message or an answer closes an open count before
        // its first row is handed to the terminal.
        if self.compact_turns() {
            self.flush_tool_cell();
        }
        self.push_history(lines);
    }

    /// [`Self::history`]'s last step: the rows into the frame's hand-over,
    /// less the gap row a cell opens with when the band above already is one.
    fn push_history(&mut self, lines: &[Line]) {
        let lines = match (self.history_tail, lines.split_first()) {
            (HistoryTail::UserBand, Some((gap, rest))) if *gap == Line::empty() => rest,
            _ => lines,
        };
        if lines.is_empty() {
            return;
        }
        self.history_tail = HistoryTail::Other;
        if let Some(candidate) = self.quiet_candidate.as_mut() {
            candidate.extend_from_slice(lines);
            return;
        }
        self.commit_quiet_loop_cell();
        self.pending_history.extend_from_slice(lines);
    }

    /// Whether this conversation uses compact chronological tool rows.
    fn compact_turns(&self) -> bool {
        self.view == super::style::ConversationView::Turns
    }

    /// Commit the open group in the same grammar the person saw. Specialized
    /// cards and the full view carry their own leading gap.
    fn commit_group(&mut self, group: &ToolGroup) {
        let width = self.width();
        let compact = self.compact_turns() && group.uses_turns_live_rows();
        let mut lines = if compact {
            group.turns_committed_rows(width, self.history_tail == HistoryTail::ToolCell)
        } else {
            group.committed(width)
        };
        if lines.is_empty() { return; }
        if compact {
            if self.history_tail == HistoryTail::Other {
                self.history(&[Line::empty()]);
            }
        } else if (self.history_tail == HistoryTail::ToolCell
            || (self.compact_turns() && self.history_tail == HistoryTail::Answer))
            && lines.first() == Some(&Line::empty()) {
            lines.remove(0);
        }
        self.history(&lines);
        self.history_tail = HistoryTail::ToolCell;
    }

    fn begin_quiet_candidate(&mut self) {
        debug_assert!(self.quiet_candidate.is_none());
        self.quiet_candidate = Some(Vec::new());
    }

    fn finish_quiet_candidate(
        &mut self,
        loop_id: &str,
        noop: bool,
        quiet_streak: u32,
        now_unix_ms: u64,
    ) {
        let buffered = self.quiet_candidate.take().unwrap_or_default();
        if !noop {
            self.commit_quiet_loop_cell();
            self.pending_history.extend(buffered);
            return;
        }
        if !self.may_take_the_live_slot(LiveSlotRequest::Quiet(loop_id)) {
            self.commit_quiet_loop_cell();
        }
        let clock = crate::status_format::format_reset(
            now_unix_ms / 1_000,
            now_unix_ms / 1_000,
        )
        .replacen("resets ", "", 1);
        self.quiet_loop_cell = Some(QuietLoopCell {
            loop_id: loop_id.to_string(),
            lines: cells::quiet_loop_cell(loop_id, quiet_streak, &clock, self.width()),
        });
    }

    fn commit_quiet_loop_cell(&mut self) {
        let Some(cell) = self.quiet_loop_cell.take() else {
            return;
        };
        self.history_tail = HistoryTail::Other;
        self.pending_history.push(Line::empty());
        self.pending_history.extend(cell.lines);
    }

    /// The text to show of a delta, with a leading `[earlier reasoning]` label
    /// held back and dropped.
    ///
    /// A model that has just read carried thought sometimes writes its own
    /// reply in that shape (gpt-5.6 after a handoff, 2026-09-02); the wire
    /// now tells it not to, and this is the display boundary's belt for the
    /// times it does anyway. The first bytes of a cell are held until they
    /// are longer than the label or stop matching it — at most nineteen
    /// characters, a fraction of a frame — so nothing is drawn twice.
    fn absorb_passport_label(&mut self, delta: &str, done: bool) -> String {
        let label = runtime::REASONING_PASSPORT_LABEL;
        let held = match &mut self.passport_gate {
            PassportGate::Passed => {
                if done {
                    self.passport_gate = PassportGate::default();
                }
                return delta.to_string();
            }
            PassportGate::Holding(held) => {
                held.push_str(delta);
                let undecided =
                    !done && held.len() < label.len() && label.starts_with(held.as_str());
                if undecided {
                    return String::new();
                }
                std::mem::take(held)
            }
        };
        self.passport_gate = if done {
            PassportGate::default()
        } else {
            PassportGate::Passed
        };
        runtime::strip_reasoning_passport_label(&held).to_string()
    }

    fn flush_history(&mut self) -> bool {
        if self.pending_history.is_empty() {
            return false;
        }
        let lines = std::mem::take(&mut self.pending_history);
        self.painter.insert_history(&lines);
        true
    }

    /// 화면이 바뀌었다 — 아직 안 나간 스트림 부분을 새 폭으로 다시 접는다
    /// (codex `StreamCore::set_width`). 이미 스크롤백에 내려간 행은 그대로다.
    fn resize(&mut self, cols: u16, rows: u16) {
        self.painter.resize(cols, rows);
        let width = self.width();
        if let Some(menu) = self.picker_mut() { menu.resize(width); }
        if let Segment::Text(_, stream) | Segment::Reasoning(_, stream) = &mut self.segment {
            stream.set_width(width);
        }
    }

    fn note(&mut self, level: SystemLevel, text: &str) {
        if self.text_closing {
            self.close_segment();
        } else if let Segment::Text(_, stream) = &mut self.segment {
            // What the answer said before the note stands above it — the
            // words held for their frames and the lines its stream has
            // settled — and the line still being written, or a table still
            // finding its shape, goes on under it (t-166830).
            stream.push(&self.reveal.flush());
            let settled = stream.tick();
            self.say_stream(&settled);
        }
        self.words_newest = None;
        self.warnings.record(level, text);
        if self.theme_redraw.is_some() {
            self.said_while_redraw_waits.push((level, text.to_string()));
        }
        let width = self.width();
        let cell = cells::system_cell(level, text, width);
        self.history(&cell);
    }

    /// Says `text` now and asks [`App`] to draw the conversation again with
    /// it under it ([`App::redraw_in_chosen_theme`]), in place of a redraw
    /// already asked for. It is the redraw's own line, not one said while the
    /// redraw waits: said with those again, it stood twice.
    fn ask_redraw(&mut self, level: SystemLevel, text: String) {
        self.theme_redraw = None;
        self.note(level, &text);
        self.theme_redraw = Some((level, text));
    }

    /// A note said before the start page's first frame: recorded as any note
    /// is, and kept for the page instead of ending it.
    fn hold_start_note(&mut self, level: SystemLevel, text: &str) {
        self.warnings.record(level, text);
        let width = self.width();
        self.start_notes.extend(cells::system_cell(level, text, width));
    }

    fn show_slash_input(&mut self, line: &str, command: &str) {
        let (name, arg) = command.split_once(char::is_whitespace).unwrap_or((command, ""));
        let opens_panel = match Slash::from_word(name) {
            Some(Slash::Model) => arg.trim().is_empty(),
            Some(Slash::Harness) => true,
            _ => false,
        };
        if !opens_panel {
            self.user_cell(line);
        }
    }

    fn user_cell(&mut self, text: &str) {
        let width = self.width();
        self.record_transcript(ReplayItem::User(text.to_string()));
        let cell = cells::user_cell(text, width);
        // A band that closes on its own blank row is the gap before what
        // follows it.
        let banded = cell.last().is_some_and(|row| row.spans.is_empty() && row.style != Style::new());
        self.history(&cell);
        if banded {
            self.history_tail = HistoryTail::UserBand;
        }
    }

    /// What the person said — or a peer, through `SendMessage` — drawn the one
    /// way the live steer echo and a resumed transcript both draw it. A peer's
    /// words are not the person's: they wear the envelope cell, never the
    /// tinted user band.
    fn said(&mut self, text: &str) {
        match runtime::parse_peer_message(text) {
            Some(peer) => {
                let cell = cells::peer_message_cell(peer.from, peer.body, self.width());
                self.history(&cell);
            }
            None => self.user_cell(text),
        }
    }

    /// A resumed session's earlier conversation, drawn through the handlers
    /// the live stream feeds — `App::replay_history` hands it the items.
    fn replay(&mut self, items: Vec<ReplayItem>) {
        let ids = BlockIdGen::default();
        self.committed_tool_calls.clear();
        for (index, item) in items.into_iter().enumerate() {
            match item {
                ReplayItem::User(text) => {
                    // As the live echo does: the finished cell goes first.
                    self.close_segment();
                    self.flush_tool_cell();
                    self.turn_tally = TurnTally::default();
                    self.said(&text);
                }
                ReplayItem::Assistant(text) => self.block(RenderBlock::TextDelta {
                    id: ids.next(),
                    text,
                    done: true,
                }),
                ReplayItem::AgentResult {
                    label,
                    status,
                    summary,
                    body,
                } => self.block(RenderBlock::AgentResult {
                    id: ids.next(),
                    label,
                    status,
                    summary,
                    body,
                }),
                ReplayItem::ToolCall {
                    name,
                    input,
                    output,
                    is_error, outcome,
                } => {
                    // 라이브 파서와 같은 폴백이다 — 입력이 JSON 이 아니면 그
                    // 문자열 자체를 값으로 삼는다(`parser.rs` 의
                    // `unwrap_or(Value::String(partial_json.clone()))`).
                    let parsed = serde_json::from_str(&input)
                        .unwrap_or(serde_json::Value::String(input));
                    let preview = preview_tool_input(&name, &parsed);
                    let summary = preview_summary(&preview);
                    // 트랜스크립트의 호출 id 는 여기 오지 않는다(재생 항목은
                    // 이름·입력·출력만 든다). 묶임 판정은 **이 셀 안에서만**
                    // 쓰이므로 재생 순번으로 유일하게 만든다.
                    let tool_call_id = ToolCallId(format!("replay-{index}"));
                    self.block(RenderBlock::ToolCall {
                        id: ids.next(),
                        tool_call_id: tool_call_id.clone(),
                        name: name.clone(),
                        summary,
                        preview,
                        input_print: Some(tool_input_print(&parsed)),
                        status: ToolCallStatus::Running,
                    });
                    if let Some(output) = output {
                        let body = if outcome == Some(ToolOutcomeKind::NotRun) {
                            ToolResultBody::NotRun { reason: output }
                        } else { format_tool_result_from_raw(&name, &output, is_error) };
                        self.block(RenderBlock::ToolResult {
                            id: ids.next(),
                            tool_call_id,
                            is_error,
                            body,
                        });
                    } else if self.compact_turns() {
                        // Replay has already paired each saved result with its
                        // call. A missing result cannot arrive in a later turn.
                        self.retire_tool_cell();
                    }
                }
            }
        }
        // 턴 끝과 같은 마무리 — 열린 스트림을 확정하고 아직 도는 도구 셀을
        // 접는다(결과 없이 끝난 호출은 codex `mark_failed` 처럼 닫힌다).
        self.close_segment();
        self.retire_tool_cell();
        if self.compact_turns() { self.retire_unseated_tools(); }
    }

    /// Codex's Ctrl/Alt-V path: clipboards can offer a Finder file list or
    /// Chrome-style image data, so capture both through `clipboard_paste`.
    fn paste_image(&mut self) {
        match paste_image_to_temp_png() {
            Ok((path, _info)) => self.composer.attach_image(path),
            Err(error) => {
                let text = format!("Failed to paste image: {error}");
                self.note(SystemLevel::Error, &text);
            }
        }
    }

    /// 파킹된 권한 다이얼로그.
    fn parked_dialog(&self) -> Option<&Dialog> {
        match self.parked.as_ref()?.screen {
            ParkedScreen::Dialog(ref dialog) => Some(dialog),
            ParkedScreen::Question(_) => None,
        }
    }

    /// 파킹된 질문 오버레이.
    fn parked_question(&self) -> Option<&view::Question> {
        match self.parked.as_ref()?.screen {
            ParkedScreen::Question(ref question) => Some(question.as_ref()),
            ParkedScreen::Dialog(_) => None,
        }
    }

    /// 뷰포트를 통째로 가져간 **번호** 피커 화면. `/resume` 은 자기 크롬을
    /// 들고 따로 온다([`Ui::sessions`]) — 같은 자리를 쓰지만 문법이 다르다.
    fn overlay(&self) -> Option<&Picker> {
        match self.overlay.as_ref()? {
            ViewportOverlay::Model(menu) => Some(&menu.view),
            ViewportOverlay::Permissions(picker) => Some(&picker.view),
            ViewportOverlay::Theme(picker) => Some(&picker.view),
            ViewportOverlay::Agents(overview) => overview.picker(),
            _ => None,
        }
    }

    /// 지금 컴포저 원문에 뜰 자동완성 팝업. 원문이 진실이므로 매 프레임
    /// 다시 만든다 — 상태로 남는 것은 고른 줄뿐이다.
    /// 턴 중에도 뜬다 — codex 의 컴포저는 task 가 도는 동안에도 `/` 팝업을
    /// 띄우고, 명령마다 `available_during_task()` 로 돌릴지 안내할지 가른다
    /// (`chatwidget/slash_dispatch.rs::slash_command_blocked_by_active_task`).
    /// 물러나는 것은 뷰포트를 통째로 쓰는 화면(피커·다이얼로그)뿐이다.
    fn popup(&self) -> Option<Popup> {
        if self.parked.is_some()
            || self.mentions.is_open()
            || matches!(
                self.overlay.as_ref(),
                Some(
                    ViewportOverlay::Model(_)
                        | ViewportOverlay::Sessions(_)
                        | ViewportOverlay::Permissions(_)
                        | ViewportOverlay::Theme(_)
                        | ViewportOverlay::Agents(_)
                        | ViewportOverlay::Footer(FooterView::Page(_))
                )
            )
        {
            return None;
        }
        let text = self.composer.text();
        // `fast::supported` resolves the model through the published catalog,
        // which reads the settings and the catalog from disk: asked while the
        // composer could list /fast, never by a spinner frame.
        let fast = slash::could_list_fast(text) && fast::supported(&self.model);
        let own = slash::matches_for_model(text, fast).into_iter().map(|command| PopupRow {
            name: command.name().to_string(),
            description: command.description().to_string(),
            tag: None,
        });
        let callables = slash::callable_matches(text, self.callables.as_deref().unwrap_or_default());
        let mut rows: Vec<PopupRow> = own
            .chain(callables.into_iter().map(|callable| PopupRow {
                name: callable.name.clone(),
                description: callable.description.clone(),
                tag: Some(slash::tag(&callable.source)),
            }))
            .collect();
        if rows.is_empty() {
            return None;
        }
        // A name typed out in full is the one Enter runs: it heads the list,
        // so the completion never swaps it for a longer name listed first
        // (`/design` with a `/design-system` before it).
        if let Some(exact) = rows.iter().position(|row| row.name == text) {
            let row = rows.remove(exact);
            rows.insert(0, row);
        }
        let selected = self.popup_selected.min(rows.len() - 1);
        Some(Popup { rows, selected })
    }

    /// 팝업이 고른 이름으로 컴포저를 갈아 끼운다(Tab·Enter 공용).
    fn complete_from_popup(&mut self) -> bool {
        let Some(name) = self
            .popup()
            .and_then(|popup| popup.selection().map(str::to_string))
        else {
            return false;
        };
        if name == self.composer.text() {
            return false;
        }
        self.composer.clear();
        self.composer.insert_str(&name);
        true
    }

    // ------------------------------------------------------------------
    // 키
    // ------------------------------------------------------------------

    /// 유휴 상태의 한 사건.
    fn idle_event(&mut self, event: &Event) -> KeyOutcome {
        match event {
            Event::Resize(cols, rows) => {
                self.resize(*cols, *rows);
                KeyOutcome::Nothing
            }
            Event::Paste(text) => {
                self.clear_cancelled_prompt_keys(false);
                if self.parked.is_some() {
                    if self.parked_question().is_some()
                        && !self.composer.handle_paste_image_path(text)
                    {
                        self.composer.insert_pasted(text);
                    }
                    return KeyOutcome::Nothing;
                }
                if let Some(view) = self.transcript_mut() { view.paste(text); return KeyOutcome::Nothing; }
                if self.recovery().is_some() { return KeyOutcome::Nothing; }
                if self.paste_model_query(text) { return KeyOutcome::Nothing; }
                if self
                    .agents_mut()
                    .is_some_and(|overview| overview.paste(text))
                {
                    return KeyOutcome::Nothing;
                }
                // The ZeroCode window pastes an image as the PATH of a temp
                // file it just wrote, so a paste that decodes as an image
                // becomes an attachment rather than a line of path text.
                // Anything else — including a path to a non-image — is
                // ordinary text, exactly as before.
                if !self.composer.handle_paste_image_path(text) {
                    self.composer.insert_pasted(text);
                }
                self.sync_popups();
                KeyOutcome::Nothing
            }
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                // The stamp `PushNotification` reads: a key here is a person
                // at this keyboard, whatever the key does next.
                tools::KeyboardPresence::process().note_input();
                if self.swallow_late_osc_reply(key) {
                    return KeyOutcome::Nothing;
                }
                if self.parked.is_none() && self.consume_cancelled_prompt_key(*key, false) {
                    return KeyOutcome::Nothing;
                }
                if self.session_opening.is_some() && (key.code == KeyCode::Esc || keymap::match_shortcut(key, false, false) == Some(Action::InterruptOrQuit)) {
                    return KeyOutcome::CancelOpening;
                }
                if self.session_opening.is_some() && key.code == KeyCode::Enter && self.transcript().is_none() {
                    return KeyOutcome::Nothing;
                }
                if self.parked.is_some() {
                    self.parked_key(*key);
                    return KeyOutcome::Nothing;
                }
                if self.transcript().is_some() {
                    self.transcript_key(*key);
                    return KeyOutcome::Nothing;
                }
                if let Some(view) = self.recovery_mut() {
                    let session = view.session.clone();
                    return match view.key(*key) {
                        super::recovery::Outcome::Handled => KeyOutcome::Nothing,
                        super::recovery::Outcome::Close => { self.overlay = None; KeyOutcome::Nothing },
                        super::recovery::Outcome::Action(action) => KeyOutcome::Recovery(session, action),
                        super::recovery::Outcome::Changes(index) => KeyOutcome::ReviewChanges(index),
                    };
                }
                if self.agents().is_some() {
                    return self.agents_key(*key);
                }
                if self.picker().is_some() {
                    return self.picker_key(*key);
                }
                if self.sessions().is_some() {
                    return self.session_picker_key(*key);
                }
                if self.permissions_mut().is_some() {
                    return self.permission_picker_key(*key);
                }
                if self.theme_picker_key(*key) {
                    return KeyOutcome::Nothing;
                }
                if self.footer_page_open() {
                    self.footer_page_key(*key);
                    return KeyOutcome::Nothing;
                }
                let outcome = self.idle_key(*key);
                self.sync_popups();
                outcome
            }
            _ => KeyOutcome::Nothing,
        }
    }

    /// codex `sync_popups`: after every event that may have moved the
    /// composer, the `@` popup follows the token under the cursor — opened
    /// the moment one appears, fed the file search, closed when it goes. A
    /// surface that owns the keys (a picker, a dialog, the agents overview
    /// with its own composer) gets no popup under it. The `/` popup's rows
    /// beyond zo's own are read here the first time a command starts — here,
    /// where every key passes, never in [`Self::popup`], which every frame
    /// asks — and only from disk: the plugin registry a plugin's command
    /// needs can wait on another process's lock, so a typed plugin command
    /// still runs but is not listed.
    fn sync_popups(&mut self) {
        if self.callables.is_none() && self.composer.text().starts_with('/') {
            self.callables = Some(crate::slash::callables_on_disk(&self.session_cwd));
        }
        let was_open = self.mentions.is_open();
        if self.parked.is_some()
            || matches!(
                self.overlay.as_ref(),
                Some(
                    ViewportOverlay::Model(_)
                        | ViewportOverlay::Sessions(_)
                        | ViewportOverlay::Permissions(_)
                        | ViewportOverlay::Theme(_)
                        | ViewportOverlay::Agents(_)
                        | ViewportOverlay::Transcript(_)
                        | ViewportOverlay::Recovery(_)
                        | ViewportOverlay::Footer(FooterView::Page(_))
                )
            )
        {
            self.mentions.close();
            self.file_search.on_user_query("");
            if was_open {
                self.mention_rerank.disarm();
            }
            return;
        }
        let Ui {
            mentions,
            composer,
            file_search,
            skill_catalog,
            session_cwd,
            ..
        } = self;
        mentions.sync(composer, file_search, || {
            skill_catalog
                .get_or_insert_with(|| {
                    mention::build_search_catalog(&runtime::discover_all_skills(session_cwd))
                })
                .clone()
        });
        self.mention_popup_moved(was_open);
    }

    /// codex `apply_file_search_result` → `on_file_search_result`: a snapshot
    /// from the search thread lands in the popup when the person is still on
    /// the token it answers.
    fn on_file_search_result(&mut self, result: FileSearchResult) {
        self.mentions
            .on_file_search_result(&self.composer, &result.query, result.matches);
        self.mention_page_stands();
    }

    /// zo (t-6042): the `@` popup's keys, and what the mention seat is told
    /// after them — the pick a completion made, a page that closed, a page
    /// whose rows a mode switch changed.
    fn mention_key(&mut self, key: &KeyEvent) -> MentionKey {
        let was_open = self.mentions.is_open();
        let outcome = self.mentions.key(key, &mut self.composer);
        self.mention_popup_moved(was_open);
        outcome
    }

    /// zo (t-6042): after anything that may have opened, closed or changed
    /// the `@` popup. The seat is armed as a page opens and disarmed as one
    /// closes — after the pick the closing completion made is written — and
    /// an open page is put to it when it changed.
    fn mention_popup_moved(&mut self, was_open: bool) {
        if let Some(pick) = self.mentions.take_pick() {
            let _ = self.mention_rerank.note_chosen(pick.ticket, pick.position, pick.reordered);
        }
        match (was_open, self.mentions.is_open()) {
            (false, true) => self.mention_rerank.arm(),
            (true, false) => self.mention_rerank.disarm(),
            _ => {}
        }
        self.mention_page_stands();
    }

    /// zo (t-6042): the `@` popup's page as it stands, put to the mention
    /// seat when it changed. The intent is the composer's text around the
    /// token; the seat cuts it to the row's cap.
    fn mention_page_stands(&mut self) {
        if !self.mentions.is_open() {
            return;
        }
        let intent = self.composer.at_token().map_or_else(String::new, |(range, _)| {
            let text = self.composer.text();
            let start = range.start.min(text.len());
            let end = range.end.clamp(start, text.len());
            format!("{}{}", text[..start].trim_end(), text[end..].trim_start())
        });
        let Ui { mentions, mention_rerank, .. } = self;
        mentions.page_stands(|query, candidates| {
            mention_rerank.ask(MentionAsk {
                surface: MentionSurface::Mention,
                intent: intent.clone(),
                query: query.to_string(),
                candidates,
            })
        });
    }

    /// zo (t-6042): the `/resume` list's first page as it stands, put to the
    /// mention seat when it changed. The words typed are the whole intent.
    fn resume_page_stands(&mut self) {
        let Ui { overlay, mention_rerank, .. } = self;
        let Some(ViewportOverlay::Sessions(picker)) = overlay.as_mut() else {
            return;
        };
        picker.page_stands(|query, candidates: Vec<MentionCandidate>| {
            mention_rerank.ask(MentionAsk {
                surface: MentionSurface::Resume,
                intent: String::new(),
                query: query.to_string(),
                candidates,
            })
        });
    }

    /// zo (t-6042): an answer from the mention seat lands on whichever page
    /// asked — and only while that page still stands and its selection sits
    /// on the first row.
    fn on_mention_rerank(&mut self, answer: &MentionAnswer) {
        match answer.surface {
            MentionSurface::Resume => {
                if let Some(picker) = self.sessions_mut() {
                    picker.apply_rerank(answer);
                }
            }
            MentionSurface::Mention => {
                self.mentions.apply_rerank(answer);
            }
        }
    }

    fn idle_key(&mut self, key: KeyEvent) -> KeyOutcome {
        let action = keymap::match_shortcut(&key, false, self.composer.is_empty());
        if self.shortcut_overlay_key(&key, action) || self.edit_latest_queued(action) {
            return KeyOutcome::Nothing;
        }
        if let Some(outcome) = self.start_page_key(&key) {
            return outcome;
        }
        // The `@` popup reads its keys first — codex
        // `handle_key_event_with_mentions_v2_popup`. Enter with nothing to
        // insert closes it and submits the line as it is.
        match self.mention_key(&key) {
            MentionKey::Consumed => return KeyOutcome::Nothing,
            MentionKey::Submit | MentionKey::Passed => {}
        }
        match action {
            Some(Action::OpenTranscript) => {
                self.open_transcript();
                KeyOutcome::Nothing
            }
            Some(Action::OpenAgents) => KeyOutcome::OpenAgents,
            Some(Action::OpenAgentsFromEmptyPrompt) if self.composer_popups_closed() => KeyOutcome::OpenAgents,
            Some(Action::InterruptOrQuit) => {
                self.idle_interrupt();
                KeyOutcome::Nothing
            }
            Some(Action::ToggleView) => KeyOutcome::TurnView,
            Some(Action::RedrawScreen) => KeyOutcome::Redraw,
            Some(Action::CyclePermissions) => KeyOutcome::Permission(self.next_permission_mode()),
            Some(Action::StepEffortDown) => KeyOutcome::StepEffort(-1),
            Some(Action::StepEffortUp) => KeyOutcome::StepEffort(1),
            _ if self.apply_composer_shortcut(action) => KeyOutcome::Nothing,
            _ => self.composer_key(key),
        }
    }

    fn idle_interrupt(&mut self) {
        let now = Instant::now();
        if self.startup_blocks_quit(now) {
            return;
        }
        if !self.composer.is_empty() {
            self.composer.clear();
            self.last_interrupt = None;
        } else if self.last_interrupt.is_some_and(|last| now.duration_since(last) <= DOUBLE_INTERRUPT_WINDOW) {
            self.exit = Some(ExitReason::UserExit);
        } else {
            self.last_interrupt = Some(now);
        }
    }

    #[allow(clippy::too_many_lines)] // 평평한 키 match — 한 arm 씩.
    fn composer_key(&mut self, key: KeyEvent) -> KeyOutcome {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('d') if control => {
                if !self.startup_blocks_quit(Instant::now()) && self.composer.is_empty() {
                    self.exit = Some(ExitReason::UserExit);
                }
                KeyOutcome::Nothing
            }
            KeyCode::Char('u') if control => {
                self.composer.kill_to_start();
                KeyOutcome::Nothing
            }
            KeyCode::Char('k') if control => {
                self.composer.kill_to_end();
                KeyOutcome::Nothing
            }
            KeyCode::Char('w') if control => {
                self.composer.kill_word_left();
                KeyOutcome::Nothing
            }
            KeyCode::Char('a') if control => {
                self.composer.home();
                KeyOutcome::Nothing
            }
            KeyCode::Char('e') if control => {
                self.composer.end();
                KeyOutcome::Nothing
            }
            KeyCode::Char(ch) => {
                self.last_interrupt = None;
                self.popup_selected = 0;
                self.composer.insert_char(ch);
                KeyOutcome::Nothing
            }
            KeyCode::Tab => {
                let _ = self.complete_from_popup();
                KeyOutcome::Nothing
            }
            KeyCode::Enter => {
                self.last_interrupt = None;
                // 팝업이 떠 있으면 고른 항목이 제출된다 — codex 도 `/mo` 에
                // Enter 를 치면 `/model` 이 돈다.
                let _ = self.complete_from_popup();
                self.popup_selected = 0;
                KeyOutcome::Submitted(self.composer.submit())
            }
            KeyCode::Backspace => {
                self.popup_selected = 0;
                self.composer.backspace();
                KeyOutcome::Nothing
            }
            KeyCode::Delete => {
                self.popup_selected = 0;
                self.composer.delete();
                KeyOutcome::Nothing
            }
            KeyCode::Left if control => {
                self.composer.word_left();
                KeyOutcome::Nothing
            }
            KeyCode::Right if control => {
                self.composer.word_right();
                KeyOutcome::Nothing
            }
            KeyCode::Left => {
                self.composer.left();
                KeyOutcome::Nothing
            }
            KeyCode::Right => {
                self.composer.right();
                KeyOutcome::Nothing
            }
            KeyCode::Home => {
                self.composer.home();
                KeyOutcome::Nothing
            }
            KeyCode::End => {
                self.composer.end();
                KeyOutcome::Nothing
            }
            KeyCode::Up => {
                if self.popup().is_some() {
                    self.popup_selected = self.popup_selected.saturating_sub(1);
                    return KeyOutcome::Nothing;
                }
                self.composer.history_prev();
                KeyOutcome::Nothing
            }
            KeyCode::Down => {
                if let Some(popup) = self.popup() {
                    self.popup_selected =
                        (self.popup_selected + 1).min(popup.rows.len().saturating_sub(1));
                    return KeyOutcome::Nothing;
                }
                self.composer.history_next();
                KeyOutcome::Nothing
            }
            KeyCode::Esc => {
                self.popup_selected = 0;
                self.composer.clear();
                KeyOutcome::Nothing
            }
            _ => KeyOutcome::Nothing,
        }
    }

    /// Whether a quit-shaped key belongs to the launch handoff rather than a
    /// human cadence. An ignored Ctrl-C never arms the later double press.
    fn startup_blocks_quit(&mut self, now: Instant) -> bool {
        let blocked = self
            .startup_quit_grace_until
            .is_some_and(|until| now < until);
        if blocked {
            self.last_interrupt = None;
        } else {
            self.startup_quit_grace_until = None;
        }
        blocked
    }

    // ------------------------------------------------------------------
    // Ctrl+T transcript pager

    /// 트랜스크립트 저장소가 쥘 수 있는 본문 바이트.
    ///
    /// 도구 출력은 UI 에 닿기 전에 이미 잘려 있다(`TruncationConfig`: bash
    /// 16 KiB, 나머지 30 KiB). 잘려 있어도 **호출 수만큼** 쌓이는 것은 그대로라,
    /// 장시간 자율 실행이면 이 목록이 유일하게 무한히 자라는 것이 된다
    /// (도구 1,000회 × 평균 5 KiB ≈ 5 MiB, 최악 30 MiB, 그리고 멈추지 않는다).
    /// 세션 자신의 메시지는 압축이 묶어 주고, 페인터 캐시는 화면 크기가
    /// 묶어 준다 — 여기만 묶는 것이 없었다.
    ///
    /// 4 MiB 는 최근 도구 출력 수백 개를 담는다. 넘치면 **오래된 본문부터**
    /// 놓는데, 사람이 이 화면을 여는 건 거의 언제나 방금 일어난 일을 보려는
    /// 것이기 때문이다. 그리고 놓은 자리는 지우지 않고 한 줄로 남긴다 —
    /// 목록에서 통째로 사라진 호출은 본문이 없는 호출보다 나쁘다.
    const TRANSCRIPT_BYTE_BUDGET: usize = 4 * 1024 * 1024;

    fn record_transcript(&mut self, item: ReplayItem) {
        record_transcript_item(
            Arc::make_mut(&mut self.transcript_items),
            &mut self.transcript_bytes,
            &mut self.transcript_evict_cursor,
            item,
            Self::TRANSCRIPT_BYTE_BUDGET,
        );
    }

    fn record_reasoning_transcript(&mut self, reasoning: String) {
        record_transcript_entry(
            Arc::make_mut(&mut self.transcript_items),
            &mut self.transcript_bytes,
            &mut self.transcript_evict_cursor,
            transcript::Entry::Reasoning(reasoning),
            Self::TRANSCRIPT_BYTE_BUDGET,
        );
    }

    fn flush_transcript_reasoning(&mut self) {
        if let Some((_, reasoning)) = self.transcript_reasoning.take() {
            if !reasoning.trim().is_empty() {
                self.record_reasoning_transcript(reasoning);
            }
        }
    }

    /// Open the transcript on the session's replay items.
    ///
    /// Built fresh at the current width every time rather than kept in sync:
    /// a session that ran for hours is still only its own turns, and a stale
    /// overlay that missed the last twenty minutes is worse than a slow one.
    fn open_transcript(&mut self) {
        if self.parked.is_some() {
            return;
        }
        let view = transcript::Transcript::from_shared_entries(Arc::clone(&self.transcript_items), self.width());
        self.set_overlay(ViewportOverlay::Transcript(view.with_source(self.transcript_source.clone())));
    }

    fn open_result(&mut self) {
        self.open_transcript();
        if let Some(view) = self.transcript_mut() { view.focus_result(); }
    }

    fn transcript_key(&mut self, key: KeyEvent) {
        let Some(view) = self.transcript_mut() else {
            return;
        };
        if view.key(key) == transcript::Outcome::Close {
            self.overlay = None;
        }
    }

    // Alt+A agents overview
    // ------------------------------------------------------------------

    fn open_agents(&mut self, progress: Vec<SubagentProgress>) {
        if self.parked.is_some() || self.overlay.is_some() {
            return;
        }
        self.subagent_progress.clone_from(&progress);
        let shells = agents::ShellSource {
            live: self.background_shells.clone(),
            tasks: std::sync::Arc::clone(&self.tasks),
        };
        self.overlay = Some(ViewportOverlay::Agents(Box::new(agents::Overview::new(
            progress,
            std::sync::Arc::clone(&self.registry),
            shells,
        ))));
    }

    /// Alt+A's list opened straight on row `id`'s page, as Enter opens it
    /// (t-167212: the window's click on that row of the run list). Nothing
    /// moves when a box or another page is in front, or when the list no
    /// longer holds `id` — a row that ended, or one another session drew.
    fn open_run(&mut self, progress: Vec<SubagentProgress>, id: &str) {
        if self.parked.is_some() || self.overlay.is_some() {
            return;
        }
        self.open_agents(progress);
        if !self.agents_mut().is_some_and(|overview| overview.open(id)) {
            self.overlay = None;
        }
    }

    fn agents_key(&mut self, key: KeyEvent) -> KeyOutcome {
        let effect = {
            let Ui {
                overlay,
                session_id,
                permission_mode,
                ..
            } = self;
            let Some(ViewportOverlay::Agents(overview)) = overlay.as_mut() else {
                return KeyOutcome::Nothing;
            };
            overview.key(key, session_id, *permission_mode)
        };
        if let Some(agent_id) = effect.remove_agent {
            self.subagent_progress
                .retain(|agent| agent.agent_id != agent_id);
        }
        if effect.close {
            self.overlay = None;
        }
        if let Some((level, text)) = effect.notice {
            let level = match level {
                agents::NoticeLevel::Info => SystemLevel::Info,
                agents::NoticeLevel::Warn => SystemLevel::Warn,
                agents::NoticeLevel::Error => SystemLevel::Error,
            };
            self.note(level, &text);
        }
        KeyOutcome::Nothing
    }

    // ------------------------------------------------------------------
    // The footer's keys — the `?` card, ← for agents, F2 for warnings
    // ------------------------------------------------------------------

    /// What the footer's second row says now — codex `footer_mode()`: the
    /// card while it is up, then the quit reminder while a second Ctrl+C
    /// would quit, then the prompt's own state.
    ///
    /// While a turn runs, a draft's row says what Enter and Tab do to it
    /// (`running_key`: Enter adds text to the turn, runs a `/command`, or —
    /// for a draft with an image — queues it as Tab does), and a quiet row
    /// under it names the transcript keys. An empty prompt names the running
    /// controls instead.
    fn footer_hints(&self) -> FooterHints {
        let running = self.turn_running();
        let overlay = matches!(self.footer_view(), Some(FooterView::Shortcuts));
        let mode = if overlay {
            HintMode::Overlay
        } else if self.quit_reminder_until().is_some() {
            HintMode::QuitReminder
        } else if self.composer.is_empty() {
            if running { HintMode::Running { live_details: !self.compact_turns() } } else { HintMode::Empty }
        } else if running && self.composer_has_input() {
            HintMode::Queue(self.enter_key_during_turn())
        } else {
            HintMode::Draft
        };
        FooterHints {
            mode,
            warnings: self.warnings.count(),
            running_agents: if self.status.is_none() {
                self.subagent_progress.len()
            } else {
                0
            },
            running_shells: if self.status.is_none() {
                self.background_shells.load()
            } else {
                0
            },
        }
    }

    /// A model turn is running. A host notice — opening a saved conversation,
    /// an account switch — holds the status row too, but no turn takes input.
    fn turn_running(&self) -> bool {
        self.status.as_ref().is_some_and(|status| status.interruptible)
    }

    /// The draft is something Enter or Tab would send: text that is not only
    /// blanks, or an image.
    fn composer_has_input(&self) -> bool {
        !self.composer.text().trim().is_empty() || self.composer.has_images()
    }

    /// What Enter would do to this draft mid-turn — the same order
    /// `submit_composer_during_turn` decides it in.
    fn enter_key_during_turn(&self) -> EnterKey {
        let trimmed = self.composer.text().trim();
        if matches!(
            slash::classify(trimmed, |path| std::path::Path::new(path).exists()),
            slash::Line::Command(_)
        ) {
            EnterKey::RunCommand
        } else if self.composer.has_images() {
            EnterKey::Queue
        } else {
            EnterKey::AddToTurn
        }
    }

    /// While a second Ctrl+C would quit, the moment that stops being so.
    fn quit_reminder_until(&self) -> Option<Instant> {
        self.last_interrupt
            .map(|last| last + DOUBLE_INTERRUPT_WINDOW)
            .filter(|until| Instant::now() < *until)
    }

    /// Codex `handle_empty_prompt_shortcut` for `?` and
    /// `reset_mode_after_activity`: any key closes the card; `?` (shift or
    /// not) on a prompt with nothing in it opens or closes it and is eaten,
    /// and so is the esc that closed it — before an interrupt could read it.
    /// Every other key goes on to do its own work.
    fn shortcut_overlay_key(&mut self, key: &KeyEvent, action: Option<Action>) -> bool {
        let open = matches!(self.footer_view(), Some(FooterView::Shortcuts));
        if open {
            self.overlay = None;
        }
        let toggle = action == Some(Action::ShowShortcuts) && self.composer_popups_closed();
        if toggle {
            if !open {
                self.set_overlay(ViewportOverlay::Footer(FooterView::Shortcuts));
            }
            return true;
        }
        open && key.code == KeyCode::Esc
    }

    fn composer_popups_closed(&self) -> bool {
        self.popup().is_none() && !self.mentions.is_open()
    }

    fn edit_latest_queued(&mut self, action: Option<Action>) -> bool {
        action == Some(Action::EditLastQueued)
            && self.popup().is_none()
            && self.pending_input.edit_latest_queued(&mut self.composer)
    }

    fn apply_composer_shortcut(&mut self, action: Option<Action>) -> bool {
        match action {
            Some(Action::OpenWarnings) => {
                if self.composer_popups_closed() {
                    self.open_warnings();
                }
            }
            Some(Action::PasteImage) => self.paste_image(),
            Some(Action::StashDraft) => self.stash_or_restore_draft(),
            Some(Action::CopyLastAnswer) => {
                if self.composer.is_empty() {
                    self.copy_last_answer();
                }
            }
            Some(Action::CycleThinking) => self.toggle_thinking(),
            _ => return false,
        }
        true
    }

    fn stash_or_restore_draft(&mut self) {
        let word = match self.composer.stash_or_restore() {
            StashAction::Stashed => super::strings::DRAFT_STASHED,
            StashAction::Restored => super::strings::DRAFT_RESTORED,
            StashAction::Empty => super::strings::DRAFT_STASH_EMPTY,
        };
        self.popup_selected = 0;
        self.note(SystemLevel::Info, word);
    }

    /// F2 and `/warnings`: the viewer on the warnings as they stand now.
    fn open_warnings(&mut self) {
        if self.parked.is_some() || self.overlay.is_some() {
            return;
        }
        self.overlay = Some(ViewportOverlay::Footer(FooterView::Page(self.warnings.viewer())));
    }

    /// `/help`: the `?` card, under the field as `?` opens it.
    fn help_card(&mut self) {
        if self.parked.is_some() {
            return;
        }
        self.set_overlay(ViewportOverlay::Footer(FooterView::Shortcuts));
    }

    fn footer_page_key(&mut self, key: KeyEvent) {
        let Some(FooterView::Page(viewer)) = self.footer_view_mut() else {
            return;
        };
        if viewer.key(key) == warnings::Outcome::Close {
            self.overlay = None;
        }
    }

    fn footer_page_open(&self) -> bool {
        matches!(self.footer_view(), Some(FooterView::Page(_)))
    }

    // ------------------------------------------------------------------
    // `/model` 피커
    // ------------------------------------------------------------------

    /// 피커를 연다. 자격증명 있는 provider 가 하나도 없으면 열지 않고 안내만
    /// 남긴다 — 빈 목록을 띄우면 esc 밖에 할 일이 없다.
    fn open_model_picker(&mut self) {
        if self.parked.is_some() || self.overlay.is_some() {
            return;
        }
        // A connection: what discovery learned since the last publish goes
        // live for this list, and the sources that have gone quiet for the
        // TTL are asked again for the next one (t-3054).
        crate::runtime_support::model_picker_opening();
        let models = models::indexed_choices();
        // A provider whose list has not answered offers no row yet (t-148834):
        // the opening above asked it, and the next opening shows its answer.
        let waiting = models::waiting_lists();
        if models.is_empty() {
            let words = if waiting.is_empty() {
                "no model provider is connected — /model <alias> still switches directly".to_string()
            } else {
                format!("the model list of {} is on its way — open /model again in a moment", waiting.join(", "))
            };
            self.note(SystemLevel::Info, &words);
            return;
        }
        let setup = ModelSetup {
            chose_lead: false, chose_helper: false, model: self.model.clone(),
            effort: Effort::from_token(&self.effort).unwrap_or(crate::session::plain_session::DEFAULT_EFFORT),
            helper: self.helper_model.clone(),
            scope: self.selection_scope,
            chose_advisor: false,
            advisor: self.advisor_model.clone(),
        };
        self.overlay = Some(ViewportOverlay::Model(Box::new(
            ModelMenu::new(models, setup, &self.recent_models, self.helpers_available, self.width()).waiting_for(waiting),
        )));
    }

    /// 고른 모델·effort 를 **화면에** 즉시 세운다 — codex
    /// `chatwidget/settings.rs::set_model` 이 턴 여부를 보지 않고
    /// `refresh_model_dependent_surfaces()`(푸터 + 세션 헤더)를 부르는 그
    /// 자리다. 아무 문구도 찍지 않는다: 원본의 `model_popups.rs` 액션은
    /// `UpdateModel`/`UpdateReasoningEffort` 만 보내고 히스토리 셀은
    /// 경고(`ultra_reasoning_concurrency_warning`)일 때만 넣는다.
    ///
    /// 엔진은 여기서 안 바뀐다. 진행 중인 요청은 이미 자기 파라미터로 떠났고
    /// codex 도 in-flight 요청은 못 바꾼다 — 화면은 지금, 엔진은 턴 경계다.
    fn show_choice(&mut self, model: Option<&str>, effort: Effort) {
        if let Some(model) = model {
            self.sync_model_display(model);
        }
        self.effort = effort.canonical().to_string();
        self.active_effort = None;
        self.effort_tier = EffortTier::from_effort(effort);
    }

    fn next_effort(&self, delta: i8) -> Option<Effort> {
        let current = Effort::from_token(&self.effort)?;
        let at = Effort::ALL.iter().position(|effort| *effort == current)?;
        Effort::ALL.get(at.checked_add_signed(isize::from(delta))?).copied()
    }

    fn step_effort(&mut self, delta: i8) {
        let Some(effort) = self.next_effort(delta) else { return };
        self.show_choice(None, effort);
        if let Some(Deferred::Choice(Choice::Effort(queued))) = self.deferred.last_mut() {
            *queued = effort;
        } else {
            self.deferred.push(Deferred::Choice(Choice::Effort(effort)));
        }
    }

    fn queue_deferred_choice(&mut self, mut setup: ModelSetup) {
        if setup.chose_lead {
            self.deferred.retain(|work| !matches!(work, Deferred::Choice(Choice::Effort(_))));
        }
        if let Some(existing) = self.deferred.iter_mut().find_map(|work| match work {
            Deferred::Choice(Choice::Model(choice)) => Some(choice),
            _ => None,
        }) {
            setup.chose_lead |= existing.chose_lead;
            setup.chose_helper |= existing.chose_helper;
            setup.chose_advisor |= existing.chose_advisor;
            *existing = setup;
        } else {
            self.deferred.push(Deferred::Choice(Choice::Model(setup)));
        }
    }

    /// The footer's model field and its note: the model on the wire with the
    /// footer's word for the swap while one stands, else the session model
    /// with the Google login's word on it, if any (t-71998).
    fn footer_model(&self) -> (&str, Option<&str>) {
        match &self.wire {
            Some(badge) => (badge.model.as_str(), Some(badge.label)),
            None => (self.model.as_str(), self.login_note.as_deref()),
        }
    }

    /// The footer's effort label: appends `→ <active>` beside `smart` while
    /// a turn is running so the user sees the resolved effort tier live;
    /// idle states and static effort pins stay unchanged.
    fn footer_effort(&self) -> String {
        let base = match self.active_effort {
            Some(level)
                if self.turn_running() && self.effort == Effort::Smart.canonical() =>
            {
                view::format_smart_active_effort(&self.effort, level.label())
            }
            _ => self.effort.clone(),
        };
        fast::display_effort(&base, self.fast)
    }

    /// How much of the model's context window is left, in percent — `None`
    /// until a response has reported its usage.
    fn context_left(&self) -> Option<u8> {
        self.usage_known.then_some(self.ctx_tokens).and_then(|used_tokens| {
            crate::status_format::context_left_percent(
                used_tokens,
                self.context_window.get(&self.model, compaction_ceiling),
            )
        })
    }

    /// What the person's `statusLine` command is told about the session.
    fn status_line_facts(&self) -> super::status_line::Facts {
        super::status_line::Facts {
            session_id: self.session_id.clone(),
            cwd: self.session_cwd.display().to_string(),
            model: self.model.clone(),
            effort: fast::display_effort(&self.effort, self.fast),
            wire_model: self.wire.as_ref().map(|badge| badge.model.clone()),
            version: env!("CARGO_PKG_VERSION"),
            permission_mode: super::permissions::mode_label(self.permission_mode),
            context_left_percent: self.context_left(),
        }
    }

    /// Run the person's `statusLine` command again with what the screen knows
    /// now — off this thread; the footer shows its line when it lands.
    fn refresh_status_line(&self) {
        if let Some(status_line) = self.status_line.as_ref() {
            status_line.refresh(&self.status_line_facts());
        }
    }

    /// The footer's amber mark: the mode's name while the session may run
    /// anything, else nothing.
    fn permission_mark(&self) -> Option<&'static str> {
        matches!(self.permission_mode, PermissionMode::DangerFullAccess | PermissionMode::Allow)
            .then(|| super::permissions::mode_label(self.permission_mode))
    }

    #[cfg(test)]
    fn passive_footer_line(&self) -> Line {
        let display_effort = self.footer_effort();
        let context_used_tokens = self
            .usage_known
            .then_some(self.ctx_tokens);
        let context_left = self.context_left();
        let (model, model_note) = self.footer_model();
        view::footer(
            model,
            &display_effort,
            model_note,
            &self.footer_location,
            self.width(),
            context_left,
            context_used_tokens,
            self.permission_mode == PermissionMode::ReadOnly,
            goal::footer_status_from_snapshot(&self.goal, &self.autonomous),
            (self.loops != "none").then_some(self.loops.as_str()),
            self.permission_mark(),
            self.effort_tier.map(EffortTier::caret_span),
        )
    }

    /// Provider model id를 표시 이름과 transient fast 토큰으로 나눈다.
    fn sync_model_display(&mut self, model: &str) {
        let (model, fast) = fast::display(model);
        if self.model.eq_ignore_ascii_case(&model) {
            self.model = model;
        } else {
            self.recent_models.retain(|used| !used.eq_ignore_ascii_case(&self.model));
            self.recent_models.push(std::mem::replace(&mut self.model, model));
        }
        self.fast = fast;
        // A pick (or a session resync) is the setting again; a swap that is
        // still on the wire announces itself anew with the next request.
        self.wire = None;
        self.refresh_login_note();
    }

    /// Ask the Google login's word for the footer again when the model or
    /// the discovery snapshot changed since it was last asked (t-71998) — a
    /// refresh that landed after the pick can say the list was not read.
    fn refresh_login_note(&mut self) {
        let fetched_at = runtime::model_discovery::current().map_or(0, |catalog| catalog.fetched_at);
        let asked = self
            .login_note_for
            .as_ref()
            .is_some_and(|(model, at)| *model == self.model && *at == fetched_at);
        if !asked {
            self.login_note = models::login_note(&self.model);
            self.login_note_for = Some((self.model.clone(), fetched_at));
        }
    }

    /// 현재 화면 상태에서 fast를 토글하고, 실제 session 변경은 App이 턴
    /// 경계에서 수행할 수 있도록 원하는 상태만 돌려준다.
    fn toggle_fast_display(&mut self) -> Option<bool> {
        if !fast::supported(&self.model) {
            return None;
        }
        self.fast = !self.fast;
        Some(self.fast)
    }

    fn paste_model_query(&mut self, text: &str) -> bool {
        if let Some(menu) = self.picker_mut() {
            menu.paste(text);
            return true;
        }
        false
    }

    /// 메뉴가 떠 있는 동안의 키 — 메뉴가 받는다.
    fn picker_key(&mut self, key: KeyEvent) -> KeyOutcome {
        let Some(menu) = self.picker_mut() else {
            return KeyOutcome::Nothing;
        };
        match menu.key(key) {
            model_menu::Action::Stay => {}
            model_menu::Action::Close => self.overlay = None,
            model_menu::Action::Note(reason) => self.note(SystemLevel::Info, &reason),
            model_menu::Action::Apply(setup) => {
                self.overlay = None;
                return KeyOutcome::Chosen(setup);
            }
        }
        KeyOutcome::Nothing
    }

    /// `/permissions` 피커의 키 — Codex 번호 피커와 같은 ↑↓·숫자·Enter·Esc
    /// 문법을 쓰되, 확정 결과는 기존 zo [`PermissionMode`]로 올린다.
    fn permission_picker_key(&mut self, key: KeyEvent) -> KeyOutcome {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let mut confirm = false;
        let mut selected_mode = None;
        if let Some(picker) = self.permissions_mut() {
            match key.code {
                KeyCode::Up => picker.view.up(),
                KeyCode::Down => picker.view.down(),
                KeyCode::Char(ch) if ch.is_ascii_digit() => {
                    let digit = ch.to_digit(10).unwrap_or(0) as usize;
                    confirm = picker.view.select_number(digit);
                }
                KeyCode::Enter => confirm = true,
                _ => {}
            }
            if confirm {
                selected_mode = picker.modes.get(picker.view.selected).copied();
            }
        }
        if confirm {
            self.overlay = None;
            return selected_mode.map_or(KeyOutcome::Nothing, KeyOutcome::Permission);
        }
        if key.code == KeyCode::Esc || (control && key.code == KeyCode::Char('c')) {
            self.overlay = None;
        }
        KeyOutcome::Nothing
    }

    /// Codex-style permissions screen. The rows and descriptions come from
    /// the v0.150.0 approval presets; only the final mode mapping is zo-owned.
    fn open_permissions_picker(&mut self) {
        if self.parked.is_some() || self.overlay.is_some() {
            return;
        }
        let choices = permissions::choices(self.permission_mode);
        let modes = choices.iter().map(|choice| choice.mode).collect();
        let selected = choices
            .iter()
            .position(|choice| choice.mode == self.permission_mode)
            .unwrap_or(0);
        let rows = choices
            .into_iter()
            .map(|choice| PickerRow {
                label: choice.label,
                description: choice.description.to_string(),
                ..PickerRow::default()
            })
            .collect();
        self.overlay = Some(ViewportOverlay::Permissions(PermissionPicker {
            modes,
            view: Picker {
                title: permissions::TITLE.to_string(),
                title_style: Style::new().bold(),
                // Codex has no subtitle on this screen; retaining the empty
                // note keeps the title/row spacing byte-compatible.
                note: String::new(),
                note_effort: None,
                rows,
                selected,
                footer: PICKER_FOOTER.to_string(),
                preview: Vec::new(),
                highlight_selected_row: false,
            },
        }));
    }

    // ------------------------------------------------------------------
    // `/theme` 피커
    // ------------------------------------------------------------------

    /// `/theme`: every theme in one list — `terminal` first, then the
    /// built-in ones and the person's own by their visible names, each with
    /// its slug beside it — the theme in use marked and under the cursor,
    /// and a sample under the list. A theme whose file held mistakes says so
    /// on its row (`theme_picker_rows`). The frame and the keys are the
    /// numbered pickers' ([`Picker`]).
    fn open_theme_picker(&mut self) {
        if self.parked.is_some() || self.overlay.is_some() {
            return;
        }
        let original = super::theme::active();
        // The themes folder is read once, by `names`: `find` and `problems`
        // ask what that read found.
        let entries: Vec<ThemeEntry> = super::theme::names()
            .into_iter()
            .filter_map(|slug| {
                let theme = super::theme::find(&slug)?;
                Some(ThemeEntry {
                    label: super::theme::shown_name(&theme).to_string(),
                    problems: super::theme_files::problems(&slug),
                    is_terminal: theme.is_terminal(),
                    tone: theme.is_light().map(|light| if light { "light" } else { "dark" }),
                    swatch: theme.preview_swatches(),
                    slug,
                })
            })
            .collect();
        // A named theme this screen draws stays when the terminal's theme
        // changes; where the look or the colour depth keeps it off the
        // screen, the terminal's colours show and there is nothing to say.
        let pinned = !original.is_terminal() && named_theme_visible_here();
        let rows = theme_picker_rows(&entries, &original.name, pinned);
        let selected = entries
            .iter()
            .position(|entry| entry.slug == original.name)
            .unwrap_or(0);
        self.overlay = Some(ViewportOverlay::Theme(Box::new(ThemePicker {
            all: entries.clone(),
            query: String::new(),
            original,
            pinned,
            view: Picker {
                title: super::strings::THEME_PICKER_TITLE.to_string(),
                title_style: Style::new().bold(),
                note: super::strings::theme_picker_note("", entries.len(), entries.len()),
                note_effort: None,
                rows,
                selected,
                footer: PICKER_FOOTER.to_string(),
                preview: view::theme_preview(),
                highlight_selected_row: true,
            },
            entries,
        })));
    }

    /// A key for the `/theme` picker — `false`, and nothing done, when it is
    /// not open. Its keys are the numbered pickers' own: ↑↓ move, a number
    /// picks its row and confirms, enter confirms, esc (ctrl-c too) leaves.
    /// What is its own: a move turns the theme under the cursor on at once,
    /// and leaving goes back to the theme the picker opened on — in one esc,
    /// whatever was typed. A letter, `-` or a blank typed narrows the list
    /// to the themes it is found in (`theme_matches`) and backspace takes
    /// the last one back. Once something is typed a digit is one more
    /// character of it and picks no row, so a name with digits in it
    /// (`theme-12`) is typed to its end and nothing is saved on the way; a
    /// number picks its row again when all that was typed is taken back.
    /// The home, end and page keys move too. A letter or a digit held with
    /// ctrl or alt is a chord and no part of the query.
    fn theme_picker_key(&mut self, key: KeyEvent) -> bool {
        /// The rows a page key moves by.
        const PAGE: usize = 10;
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let chord = control || key.modifiers.contains(KeyModifiers::ALT);
        let Some(picker) = self.theme_picker_mut() else {
            return false;
        };
        let before = picker.under_cursor().map(|entry| entry.slug.clone());
        let last = picker.view.rows.len().saturating_sub(1);
        let mut confirm = false;
        match key.code {
            KeyCode::Up => picker.view.up(),
            KeyCode::Down => picker.view.down(),
            KeyCode::Home => picker.view.selected = 0,
            KeyCode::End => picker.view.selected = last,
            KeyCode::PageUp => picker.view.selected = picker.view.selected.saturating_sub(PAGE),
            KeyCode::PageDown => picker.view.selected = (picker.view.selected + PAGE).min(last),
            KeyCode::Char(ch) if !chord && is_theme_query_char(ch, &picker.query) => {
                let mut query = picker.query.clone();
                query.push(ch);
                picker.narrow(query);
            }
            // Nothing typed: a number picks its row and confirms, as in
            // every numbered picker.
            KeyCode::Char(ch) if ch.is_ascii_digit() && picker.query.is_empty() => {
                let digit = ch.to_digit(10).unwrap_or(0) as usize;
                confirm = picker.view.select_number(digit);
            }
            KeyCode::Backspace if !picker.query.is_empty() => {
                let mut query = picker.query.clone();
                query.pop();
                picker.narrow(query);
            }
            // No theme matches: there is nothing to choose, and the picker
            // stays up.
            KeyCode::Enter => confirm = !picker.entries.is_empty(),
            _ => {}
        }
        let after = picker.under_cursor().map(|entry| entry.slug.as_str());
        if after != before.as_deref() {
            self.show_theme_under_cursor();
        } else if picker.entries.is_empty() {
            // Still no theme: the line that says so names what is typed now.
            picker.view.preview = picker.sample();
        }
        if confirm {
            self.confirm_theme_picker();
        } else if key.code == KeyCode::Esc || (control && key.code == KeyCode::Char('c')) {
            self.cancel_theme_picker();
        }
        true
    }

    /// Turn the theme under the picker's cursor on, and draw the sample in
    /// it. With no row under the cursor — no theme matches what was typed —
    /// the theme the picker opened on is on again. The painter writes the
    /// screen's rows again by itself: it reads the theme's revision
    /// ([`super::theme::revision`]).
    fn show_theme_under_cursor(&mut self) {
        let Some(picker) = self.theme_picker_mut() else {
            return;
        };
        let theme = match picker.under_cursor() {
            Some(entry) => super::theme::find(&entry.slug),
            None => Some(picker.original.clone()),
        };
        let Some(theme) = theme else {
            return;
        };
        let _ = super::theme::set(theme);
        if let Some(picker) = self.theme_picker_mut() {
            picker.view.preview = picker.sample();
        }
    }

    /// Enter in the picker: the theme under the cursor is the person's
    /// choice. A row whose theme is gone since the list was made (a theme
    /// file removed) chooses nothing and goes back, as esc does.
    fn confirm_theme_picker(&mut self) {
        let Some(picker) = self.take_theme_picker() else {
            return;
        };
        let chosen = picker
            .under_cursor()
            .and_then(|entry| super::theme::find(&entry.slug));
        if let Some(theme) = chosen {
            // The rows under the picker were drawn in the theme it opened on;
            // the one under its cursor is only previewed.
            self.choose_theme(&theme, &picker.original);
        } else {
            let _ = super::theme::set(picker.original);
        }
    }

    /// Esc in the picker — and a conversation replaced under it: the theme
    /// it opened on is on again, and nothing was saved.
    fn cancel_theme_picker(&mut self) {
        if let Some(picker) = self.take_theme_picker() {
            let _ = super::theme::set(picker.original);
        }
    }

    /// `/theme <name>`: the theme the word names
    /// ([`super::theme::resolve_name`]) is turned on and saved. A word that
    /// names none — a path-shaped one is never looked up — changes nothing
    /// and is answered with the names there are. A word that names a theme
    /// file left unread past the cap changes nothing either, and is answered
    /// with that: the names there are would not hold it.
    fn apply_typed_theme(&mut self, name: &str) {
        use super::theme::ThemeResolveError;
        match super::theme::resolve_name(name) {
            Ok(theme) => self.choose_theme(&theme, &super::theme::active()),
            Err(ThemeResolveError::PastCap { cap }) => {
                self.note(SystemLevel::Info, &super::strings::theme_past_cap(name, cap));
            }
            Err(ThemeResolveError::Invalid | ThemeResolveError::Unknown) => {
                let text = format!(
                    "no theme is named {name:?} — the themes: {}",
                    super::theme::names_line()
                );
                self.note(SystemLevel::Info, &text);
            }
        }
    }

    /// Where the picker's enter and `/theme <name>` end: `theme` is on, it
    /// is saved as the person's choice — `terminal` is the choice taken out
    /// — and one line says so, with whatever keeps it from showing here or
    /// from lasting ([`theme_chosen_note`]). A file that could not be
    /// written leaves the theme on for this run.
    ///
    /// The rows already written stay in `drawn_in`, the theme they were
    /// drawn in — the scrollback cannot be rewritten — so a theme that is
    /// another and shows here asks [`App`] to draw the conversation again in
    /// it (the person, 2026-11-18: 「theme 색상 글씨가 바꿔도 다똑같음」).
    fn choose_theme(&mut self, theme: &super::theme::Theme, drawn_in: &super::theme::Theme) {
        let _ = super::theme::set(theme.clone());
        let slug = (!theme.is_terminal()).then_some(theme.name.as_str());
        let not_saved = crate::preferences::save_theme_to(&self.settings_path, slug)
            .err()
            .map(|error| error.to_string());
        let env_theme = std::env::var(super::theme::THEME_ENV).ok();
        let visible = named_theme_visible_here();
        let (level, text) = theme_chosen_note(theme, not_saved.as_deref(), visible, env_theme.as_deref());
        if theme != drawn_in && visible {
            self.ask_redraw(level, text);
        } else {
            self.note(level, &text);
        }
    }

    // ------------------------------------------------------------------
    // `/resume` 피커
    // ------------------------------------------------------------------

    /// 최근 세션 피커를 연다. 목록이 비었거나 못 읽으면 열지 않고 알린다 —
    /// codex 도 빈 목록에는 `render_empty_state_line` 한 줄만 남긴다.
    fn open_resume_picker(&mut self) {
        if self.parked.is_some() || self.overlay.is_some() {
            return;
        }
        self.session_page = 0;
        self.overlay = Some(ViewportOverlay::Sessions(sessions::SessionPicker::new(
            Vec::new(),
            Some(self.session_cwd.clone()),
            sessions::now_millis(),
        )));
        self.start_session_scan();
    }

    fn start_session_scan(&mut self) {
        self.session_scan_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.session_scan_cancel = cancelled.clone();
        let Some(picker) = self.sessions() else { return; };
        let query = picker.query().to_string();
        let cwd = picker.search_cwd();
        let offset = self.session_page.saturating_mul(100);
        if let Some(picker) = self.sessions_mut() { picker.begin_loading(); }
        let (sender, receiver) = tokio::sync::mpsc::channel(1);
        self.session_scan = Some(receiver);
        std::thread::spawn(move || {
            let result = crate::resume::search_sessions_cancellable(&query, offset, 100, cwd.as_deref(), &cancelled).map_err(|error| error.to_string());
            let _ = sender.blocking_send(result);
        });
    }

    fn poll_session_scan(&mut self) {
        if let Some(result) = self.session_scan.as_mut().and_then(|scan| scan.try_recv().ok()) { self.finish_session_scan(result); }
    }

    fn on_session_scan(&mut self, result: SessionScanResult) { self.finish_session_scan(result); self.draw(); }

    fn finish_session_scan(&mut self, result: SessionScanResult) {
        self.session_scan = None;
        // The start page's own scan: a folder it could not list is a page
        // with no list, not an error on a page that asked for nothing.
        let for_the_start_page = self.sessions().is_none() && self.start.is_some();
        let listed = match result {
            Ok(listed) => listed,
            Err(_) if for_the_start_page => return,
            Err(error) => {
                if let Some(picker) = self.sessions_mut() { picker.replace_rows(Vec::new()); }
                self.note(SystemLevel::Error, &format!("resume: {error}")); return;
            }
        };
        // Never the session that is running: resuming it fails on its own
        // writer lease, and it sat at the top of the list as the newest row.
        let listed: Vec<_> = listed
            .into_iter()
            .filter(|session| session.id != self.session_id)
            .collect();
        let rows = sessions::rows(&listed);
        if for_the_start_page {
            if let Some(page) = self.start.as_mut() {
                page.set_recent(rows, sessions::now_millis());
            }
            return;
        }
        if let Some(picker) = self.sessions_mut() { picker.replace_rows(rows); }
        // zo (t-6042): the list is a page the mention seat may reorder once
        // the person types what they are looking for.
        self.mention_rerank.arm();
    }

    // ------------------------------------------------------------------
    // 빈 대화의 시작 화면
    // ------------------------------------------------------------------

    /// Stand the start page and ask the disk for the folder's conversations.
    fn open_start_page(&mut self) {
        self.start = Some(start::StartPage::new(start::inset_allowed_here()));
        self.start_recent_scan();
    }

    /// Return the startup notices to the conversation when the start page closes.
    fn close_start_page(&mut self) -> Vec<Line> {
        if self.start.take().is_some() && self.sessions().is_none() {
            self.session_scan_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            self.session_scan = None;
        }
        std::mem::take(&mut self.start_notes)
    }

    /// A line-style start keeps its header. With the default start page,
    /// the footer already shows the model and folder on every turn.
    fn session_card_lines(&self) -> Vec<Line> {
        if super::style::current().start_page {
            return Vec::new();
        }
        let display_effort = fast::display_effort(&self.effort, self.fast);
        cells::boot_card(
            crate::status_format::PRODUCT,
            env!("CARGO_PKG_VERSION"),
            &self.model,
            &display_effort,
            &self.cwd,
            self.width(),
        )
    }

    /// The start page's list: this folder's newest conversations, read on a
    /// thread as the `/resume` picker reads its page. One more than the page
    /// shows is asked for, because the running session is among them.
    fn start_recent_scan(&mut self) {
        self.session_scan_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.session_scan_cancel = cancelled.clone();
        let cwd = self.session_cwd.clone();
        let (sender, receiver) = tokio::sync::mpsc::channel(1);
        self.session_scan = Some(receiver);
        std::thread::spawn(move || {
            let result = crate::resume::search_sessions_cancellable("", 0, start::RECENT_ROWS + 1, Some(&cwd), &cancelled)
                .map_err(|error| error.to_string());
            let _ = sender.blocking_send(result);
        });
    }

    /// The start page's list takes ↓ from an empty field; while a row is
    /// chosen it takes ↑ ↓ enter and esc, and any other key goes back to the
    /// field and is read there.
    fn start_page_key(&mut self, key: &KeyEvent) -> Option<KeyOutcome> {
        let choosing = self.start.as_ref()?.is_choosing();
        if !key.modifiers.is_empty() {
            return None;
        }
        if !choosing {
            let free = key.code == KeyCode::Down
                && self.composer.is_empty()
                && self.popup().is_none()
                && !self.mentions.is_open();
            return (free && self.start.as_mut().is_some_and(start::StartPage::down))
                .then_some(KeyOutcome::Nothing);
        }
        let page = self.start.as_mut()?;
        match key.code {
            KeyCode::Down => {
                page.down();
                Some(KeyOutcome::Nothing)
            }
            KeyCode::Up => {
                page.up();
                Some(KeyOutcome::Nothing)
            }
            KeyCode::Esc => {
                page.leave_list();
                Some(KeyOutcome::Nothing)
            }
            KeyCode::Enter => page.selection().map(|id| KeyOutcome::Resumed(id.to_string())),
            _ => {
                page.leave_list();
                None
            }
        }
    }

    /// `/resume` 한 키 — codex `resume_picker.rs` 의 키 표 그대로.
    ///
    /// 타이핑은 **검색으로** 간다(원본도 그렇다). 그래서 예전의 숫자 선택은
    /// 없다: `3` 은 세 번째 행이 아니라 검색어 `3` 이다. 고르는 것은 ↑/↓ 와
    /// enter 이고, `tab` 이 툴바 컨트롤을 옮기고 ←/→ 가 그 값을 바꾼다.
    /// `ctrl+o` 는 밀도, `esc` 는 검색어가 있으면 그것부터 지운다
    /// (`footer_hint_lines` 의 `esc_label`).
    fn session_picker_key(&mut self, key: KeyEvent) -> KeyOutcome {
        if matches!(key.code, KeyCode::PageDown | KeyCode::PageUp) {
            self.session_page = if key.code == KeyCode::PageDown { self.session_page.saturating_add(1) } else { self.session_page.saturating_sub(1) };
            self.start_session_scan();
            return KeyOutcome::Nothing;
        }
        let before = self.sessions().map(|picker| (picker.query().to_string(), picker.search_cwd()));
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let mut confirm = false;
        let mut close = false;
        if let Some(picker) = self.sessions_mut() {
            match key.code {
                KeyCode::Char('o') if control => picker.toggle_density(),
                KeyCode::Char('c') if control => close = true,
                KeyCode::Up => picker.up(),
                KeyCode::Down => picker.down(),
                KeyCode::Tab => picker.focus_next(),
                KeyCode::Left | KeyCode::Right => picker.change_option(),
                KeyCode::Backspace => picker.backspace(),
                KeyCode::Enter => confirm = true,
                KeyCode::Esc => {
                    if picker.has_query() {
                        picker.clear_query();
                    } else {
                        close = true;
                    }
                }
                KeyCode::Char(ch) if !control => picker.push_char(ch),
                _ => {}
            }
        }
        if confirm {
            let chosen = self
                .sessions()
                .and_then(sessions::SessionPicker::selected_id)
                .map(ToOwned::to_owned);
            if let Some(id) = chosen {
                // zo (t-6042): the pick, read against the page the seat saw,
                // before the page goes.
                if let Some(pick) = self.sessions().and_then(sessions::SessionPicker::pick) {
                    let _ = self.mention_rerank.note_chosen(pick.ticket, pick.position, pick.reordered);
                }
                self.overlay = None;
                self.mention_rerank.disarm();
                return KeyOutcome::Resumed(id);
            }
        }
        if close {
            self.overlay = None;
            self.mention_rerank.disarm();
        }
        let after = self.sessions().map(|picker| (picker.query().to_string(), picker.search_cwd()));
        if before != after {
            self.session_page = 0;
            self.start_session_scan();
        }
        if close { self.session_scan_cancel.store(true, std::sync::atomic::Ordering::Relaxed); self.session_scan = None; }
        self.resume_page_stands();
        KeyOutcome::Nothing
    }

    /// 프롬프트가 파킹된 동안의 키. 권한은 번호 다이얼로그, 질문은
    /// [`Self::question_key`] 의 오버레이가 받는다.
    fn parked_key(&mut self, key: KeyEvent) {
        if self.parked_question().is_some() {
            self.question_key(key);
            // Over, not moved on to another question of its call.
            if self.parked.is_none() && self.moving_keys.is_none() {
                self.give_back_question_aside();
            }
            return;
        }
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let mut confirm = false;
        if let Some(dialog) = self.parked.as_mut().and_then(|parked| match parked.screen {
            ParkedScreen::Dialog(ref mut dialog) => Some(dialog),
            ParkedScreen::Question(_) => None,
        }) {
            match key.code {
                KeyCode::Up => dialog.step(false),
                KeyCode::Down => dialog.step(true),
                KeyCode::Char(ch) if ch.is_ascii_digit() => {
                    let index = ch.to_digit(10).unwrap_or(0) as usize;
                    if index >= 1 && index <= dialog.options.len() {
                        dialog.selected = Some(index - 1);
                        confirm = true;
                    }
                }
                // Enter answers with the chosen row. With none chosen — how a
                // prompt only a person may answer opens — it answers nothing,
                // and the prompt stays up.
                KeyCode::Enter => confirm = dialog.selected.is_some(),
                _ => {}
            }
        }
        if confirm {
            self.answer_dialog();
            return;
        }
        if key.code == KeyCode::Esc || (control && key.code == KeyCode::Char('c')) {
            self.dismiss_parked();
        }
    }

    fn answer_dialog(&mut self) {
        let chosen = match self.parked.as_ref().map(|parked| &parked.screen) {
            Some(ParkedScreen::Dialog(dialog)) => dialog.selected,
            Some(ParkedScreen::Question(_)) => Some(0),
            None => None,
        };
        // A dialog with no row chosen has no answer to give: it stays parked.
        let Some(selected) = chosen else {
            return;
        };
        let Some(parked) = self.parked.take() else {
            return;
        };
        events::retire_prompt(parked.prompt_id, ResolvedBy::Pane);
        let label = match &parked.screen {
            ParkedScreen::Dialog(dialog) => dialog.options.get(selected).cloned().unwrap_or_default(),
            ParkedScreen::Question(_) => String::new(),
        };
        match parked.prompt {
            PendingPrompt::Permission(prompt) => {
                let decision = prompt
                    .choices
                    .get(selected)
                    .map_or(PermissionDecision::Deny, |choice| choice.decision);
                let _ = prompt.responder.send(decision);
            }
            PendingPrompt::Question(prompt) => {
                let answer = prompt
                    .options
                    .get(selected)
                    .map_or_else(|| label.clone(), |option| option.label.clone());
                let _ = prompt.responder.send(vec![answer]);
            }
        }
        self.note(SystemLevel::Info, &format!("› {label}"));
    }

    /// 질문 오버레이의 키 — Claude Code 2.1.345 를 재어 그대로 맞췄다
    /// (t-174220, 보고서 폴더의 `CC-QUESTION-SPEC.md`). ←/→ · Tab 은 질문
    /// 사이를 옮기고 마지막 뒤에는 `Submit` 탭이 선다. 커서가 자유 답 행에
    /// 서면 입력이 열리고, 그동안 ←/→ 는 글 안에서 움직인다. Esc 는 질문
    /// 전체를 거절하고, 친 글은 입력칸에 남긴다.
    fn question_key(&mut self, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.code == KeyCode::Esc || (control && key.code == KeyCode::Char('c')) {
            self.decline_question();
            return;
        }
        let Some(question) = self.parked_question() else {
            return;
        };
        if question.is_review() {
            self.review_key(key);
            return;
        }
        if question.is_freeform() {
            if key.code == KeyCode::Enter {
                let line = self.composer.submit().text;
                let answer = line.trim().to_string();
                if answer.is_empty() {
                    return;
                }
                self.answer_question(vec![answer]);
                return;
            }
            self.question_text_key(key);
            return;
        }
        if question.is_other_input() {
            self.handle_other_question_key(key);
            return;
        }
        match key.code {
            KeyCode::Right | KeyCode::Tab => self.question_tab(true),
            KeyCode::Left | KeyCode::BackTab => self.question_tab(false),
            _ => self.handle_option_question_key(key),
        }
    }

    fn parked_question_mut(&mut self) -> Option<&mut view::Question> {
        match self.parked.as_mut()?.screen {
            ParkedScreen::Question(ref mut question) => Some(question.as_mut()),
            ParkedScreen::Dialog(_) => None,
        }
    }

    /// The `Submit` tab (명세 K18–K22): ↑/↓ between `Submit answers` and
    /// `Cancel`, Enter on the one chosen — or a row's number, as on every
    /// numbered row — ← back to the last question.
    fn review_key(&mut self, key: KeyEvent) {
        let Some(question) = self.parked_question_mut() else {
            return;
        };
        match key.code {
            KeyCode::Up => question.call.review = Some(view::ReviewRow::Submit),
            KeyCode::Down => question.call.review = Some(view::ReviewRow::Cancel),
            KeyCode::Left | KeyCode::BackTab => question.close_review(),
            KeyCode::Enter if question.call.review == Some(view::ReviewRow::Cancel) => self.decline_question(),
            KeyCode::Char('2') => self.decline_question(),
            KeyCode::Enter | KeyCode::Char('1') => {
                if question.call.moves {
                    self.move_question(None);
                } else if let Some(answer) = question.call.answer.clone() {
                    self.send_question_answers(answer);
                }
            }
            _ => {}
        }
    }

    /// ←/→ · Tab: the question beside this one, or past the last the
    /// `Submit` tab (명세 K1 · K2). Unanswered is fine; the first and the
    /// `Submit` tab are the ends. Nothing where the asker cannot move.
    fn question_tab(&mut self, forward: bool) {
        let Some(question) = self.parked_question_mut() else {
            return;
        };
        if question.call.tabs.is_empty() || !question.call.moves {
            return;
        }
        let index = question.call.index;
        if forward {
            question.call.answer = question.standing_answer();
            self.next_question();
        } else if index > 0 {
            self.move_question(Some(index - 1));
        }
    }

    /// On from this question: to the next one, or from the last to the
    /// `Submit` tab (명세 K1 · T7).
    fn next_question(&mut self) {
        let Some(question) = self.parked_question_mut() else {
            return;
        };
        let index = question.call.index;
        if index + 1 == question.call.tabs.len() {
            question.open_review();
        } else {
            self.move_question(Some(index + 1));
        }
    }

    /// The cursor stands on the own-answer row, whose input is open: the
    /// keys edit what is typed there (명세 K12–K16).
    fn handle_other_question_key(&mut self, key: KeyEvent) {
        match key.code {
            // Off the row; what was typed stays on it.
            KeyCode::Up | KeyCode::Down => {
                let typed = self.composer.text().to_string();
                let Some(question) = self.parked_question_mut() else {
                    return;
                };
                if key.code == KeyCode::Up {
                    question.up();
                } else {
                    question.down();
                }
                if !question.is_other_input() {
                    question.draft = typed;
                    self.composer.clear();
                }
            }
            KeyCode::Tab | KeyCode::BackTab => {}
            KeyCode::Enter => {
                let typed = self.composer.text().trim().to_string();
                let Some(question) = self.parked_question_mut() else {
                    return;
                };
                if question.is_multi() {
                    // Claude Code goes on to the Next row (명세 K8). The text
                    // sent is answered with the boxes; one left is not (T10).
                    question.own_answer = (!typed.is_empty()).then(|| typed.clone());
                    question.draft = typed;
                    question.down();
                    self.composer.clear();
                    return;
                }
                if typed.is_empty() {
                    return;
                }
                question.draft.clone_from(&typed);
                question.cancel_other_input();
                let _ = self.composer.submit();
                self.answer_question(vec![typed]);
            }
            _ => self.question_text_key(key),
        }
    }

    /// A key of the answer typed into a question: a letter, or one that edits
    /// the line (←/→ · Home/End · Backspace/Delete · Ctrl+A/E/U/K/W). None of
    /// zo's shortcuts reads it — `?` is a letter here, and Ctrl+D quits
    /// nothing (검수 5 · 명세 K5).
    fn question_text_key(&mut self, key: KeyEvent) {
        let edits = match key.code {
            KeyCode::Char(ch) if key.modifiers.contains(KeyModifiers::CONTROL) => matches!(ch, 'a' | 'e' | 'u' | 'k' | 'w'),
            KeyCode::Char(_) => !key.modifiers.intersects(
                KeyModifiers::ALT | KeyModifiers::SUPER | KeyModifiers::HYPER | KeyModifiers::META,
            ),
            KeyCode::Left | KeyCode::Right | KeyCode::Home | KeyCode::End | KeyCode::Backspace | KeyCode::Delete => true,
            _ => false,
        };
        if edits {
            let _ = self.composer_key(key);
        }
    }

    /// The cursor stands on an option, or on a multi-select question's
    /// `Next` row (명세 K3–K9).
    fn handle_option_question_key(&mut self, key: KeyEvent) {
        let text_modifiers = KeyModifiers::CONTROL
            | KeyModifiers::ALT
            | KeyModifiers::SUPER
            | KeyModifiers::HYPER
            | KeyModifiers::META;
        let plain_character = matches!(key.code, KeyCode::Char(_))
            && !key.modifiers.intersects(text_modifiers);
        let Some(question) = self.parked_question_mut() else {
            return;
        };
        let multi = question.is_multi();
        let options = question.other_index.unwrap_or(question.rows.len());
        let digit = match key.code {
            KeyCode::Char(ch) => ch.to_digit(10).map(|digit| digit as usize),
            _ => None,
        };
        let mut confirm = None;
        let mut next = false;
        let mut type_into_other = false;
        match (key.code, digit) {
            (KeyCode::Up, _) => question.up(),
            (KeyCode::Down, _) => question.down(),
            (KeyCode::Enter, _) if question.is_next_selected() => next = true,
            (KeyCode::Enter, _) if multi => question.toggle(),
            (KeyCode::Enter, _) => confirm = question.rows.get(question.selected).map(|row| vec![row.label.clone()]),
            (KeyCode::Char(' '), _) if multi && !question.is_next_selected() => question.toggle(),
            (KeyCode::Char(' '), _) => {}
            (_, Some(digit)) if (1..=options).contains(&digit) => {
                if multi {
                    question.toggle_at(digit - 1);
                } else {
                    question.selected = digit - 1;
                    confirm = Some(vec![question.rows[digit - 1].label.clone()]);
                }
            }
            (_, Some(digit)) if digit == options + 1 => {
                question.begin_other_input();
            }
            // Any other letter or digit — `j` and `k` too — is the start of
            // an own answer, as in Claude Code (명세 K5 · K7).
            _ if plain_character => {
                type_into_other = question.begin_other_input();
            }
            _ => {}
        }
        // An option chosen is the answer now: words typed on the own-answer
        // row before are let go, not kept for the row or the composer.
        if confirm.is_some() {
            question.draft.clear();
        }
        if question.is_other_input() {
            let draft = std::mem::take(&mut question.draft);
            if !draft.is_empty() {
                self.composer.clear();
                self.composer.insert_str(&draft);
            }
        }
        if type_into_other {
            self.question_text_key(key);
        } else if next {
            self.next_row();
        } else if let Some(answers) = confirm {
            self.answer_question(answers);
        }
    }

    /// Enter on a multi-select question's `Next` row: on with the boxes
    /// checked — none is fine in a call that moves (명세 K8). A lone
    /// question's `Submit` row sends them.
    fn next_row(&mut self) {
        let Some(question) = self.parked_question_mut() else {
            return;
        };
        let answer = question.standing_answer();
        if question.call.tabs.is_empty() || !question.call.moves {
            if let Some(answer) = answer {
                self.answer_question(answer);
            }
            return;
        }
        question.call.answer = answer;
        self.next_question();
    }

    /// 오버레이가 고른 답으로 질문을 닫는다. codex 도 여기서 화면을 접고
    /// `RequestUserInputResultCell` 을 스크롤백에 남긴다.
    ///
    /// A question of a call that asks several goes on to the next one, and
    /// the last to the `Submit` tab (명세 T7); Enter there sends.
    fn answer_question(&mut self, answers: Vec<String>) {
        if answers.is_empty() {
            return;
        }
        let Some(question) = self.parked_question_mut() else {
            return;
        };
        if question.call.tabs.is_empty() {
            self.send_question_answers(answers);
            return;
        }
        question.call.answer = Some(answers.clone());
        if question.call.moves || question.call.index + 1 == question.call.tabs.len() {
            self.next_question();
        } else {
            self.send_question_answers(answers);
        }
    }

    /// Leave this question for the one at `to`, or — `to` none — send the
    /// call as it stands (t-174220): the move goes to the asker, the prompt
    /// is dropped, and the asker asks the question named.
    fn move_question(&mut self, to: Option<usize>) {
        let Some(Parked { prompt, screen, prompt_id }) = self.parked.take() else {
            return;
        };
        match (prompt, screen) {
            (PendingPrompt::Question(mut prompt), ParkedScreen::Question(mut question)) if prompt.moves.is_some() => {
                if question.is_other_input() {
                    question.draft = self.composer.text().to_string();
                    self.composer.clear();
                }
                if question.is_multi() {
                    question.call.answer = question.standing_answer();
                }
                events::retire_prompt(prompt_id, ResolvedBy::Pane);
                let rows = to.is_none().then(|| question.call.rows());
                if let Some(moves) = prompt.moves.take() {
                    let _ = moves.send(runtime::message_stream::QuestionMove {
                        answer: question.call.answer.clone(),
                        draft: question.draft.clone(),
                        to,
                    });
                }
                drop(prompt);
                if to.is_some() {
                    self.moving_keys = Some(Vec::new());
                }
                if let Some(rows) = rows {
                    let cell = cells::question_cell(&rows, false, self.width());
                    self.history(&cell);
                }
            }
            (prompt, screen) => {
                self.parked = Some(Parked { prompt, screen, prompt_id });
            }
        }
    }

    /// Esc · Ctrl+C on a question (명세 K10 · K17 · K23): the call is
    /// declined, and every text typed into an own-answer row — this
    /// question's and the others' — stays in the composer, one a line.
    fn decline_question(&mut self) {
        if let Some(question) = self.parked_question().filter(|question| !question.is_freeform()) {
            let open = question.is_other_input();
            let current = if open { self.composer.text().to_string() } else { question.draft.clone() };
            let mut texts = if open { Vec::new() } else { vec![self.composer.text().to_string()] };
            if question.call.drafts.is_empty() {
                texts.push(current);
            } else {
                texts.extend(question.call.drafts.iter().enumerate().map(|(index, draft)| {
                    if index == question.call.index { current.clone() } else { draft.clone() }
                }));
            }
            let kept: Vec<&str> = texts.iter().map(|text| text.trim()).filter(|text| !text.is_empty()).collect();
            let kept = kept.join("\n");
            self.composer.clear();
            self.composer.insert_str(&kept);
        }
        self.dismiss_parked();
    }

    /// Send a question's answers and, when they end the call, leave its rows
    /// in the scrollback: one per question.
    fn send_question_answers(&mut self, answers: Vec<String>) {
        let Some(parked) = self.parked.take() else {
            return;
        };
        let Parked {
            prompt,
            screen,
            prompt_id,
        } = parked;
        match (prompt, screen) {
            (PendingPrompt::Question(prompt), ParkedScreen::Question(mut question)) => {
                events::retire_prompt(prompt_id, ResolvedBy::Pane);
                // A question before the last of a call leaves nothing yet —
                // the last one's rows carry it.
                let ends = prompt.step.as_ref().is_none_or(runtime::message_stream::QuestionStep::is_last);
                question.call.answer = Some(answers.clone());
                let rows = ends.then(|| question_rows(&question, Some(answers.as_slice())));
                let _ = prompt.responder.send(answers);
                if let Some(rows) = rows {
                    let cell = cells::question_cell(&rows, false, self.width());
                    self.history(&cell);
                }
            }
            // 질문 화면에서만 부르므로 닿지 않는다. 그래도 프롬프트를 잃으면
            // responder drop 이 곧 hard deny 라, 되돌려 놓는다.
            (prompt, screen) => {
                self.parked = Some(Parked {
                    prompt,
                    screen,
                    prompt_id,
                });
            }
        }
    }

    fn dismiss_parked(&mut self) {
        let Some(parked) = self.parked.take() else {
            return;
        };
        events::retire_prompt(parked.prompt_id, ResolvedBy::Dismissed);
        // 끊긴 질문도 스크롤백에 흔적을 남긴다 — codex 의
        // `RequestUserInputResultCell { interrupted: true }` 자리다.
        let rows = match (&parked.prompt, &parked.screen) {
            (PendingPrompt::Question(_), ParkedScreen::Question(question)) => Some(question_rows(question, None)),
            _ => None,
        };
        parked.prompt.dismiss();
        match rows {
            Some(rows) => {
                let cell = cells::question_cell(&rows, true, self.width());
                self.history(&cell);
            }
            None => self.note(SystemLevel::Info, "dismissed"),
        }
    }

    /// The whole command of the one call of `tool` still waiting for its
    /// result — what a permission card asks about, in full: the request
    /// carries only its first sixty characters. Two such calls leave it unsaid.
    fn pending_command(&self, tool: &str) -> Option<String> {
        // The parser names a call the way the model made it (`Bash`), the
        // permission layer the way the session stores it (`bash`, t-96186).
        let tool = core_types::tool_names::tool_key(tool);
        let mut commands = self
            .tools
            .values()
            .filter(|pending| core_types::tool_names::tool_key(&pending.name) == tool)
            .filter_map(|pending| match &pending.kind {
                // On one line, as the card has always shown it.
                ToolKind::Command { command, .. } => Some(crate::util::ansi::sanitize_inline(command)),
                _ => None,
            });
        let command = commands.next()?;
        commands.next().is_none().then_some(command)
    }

    /// Keep the row a turn just ended on ([`EndRow`]). A row kept for a place
    /// at or past this one belonged to a turn that was rewound since.
    fn keep_end_row(&mut self, row: EndRow) {
        self.end_rows.retain(|kept| kept.cut.before(row.cut));
        self.end_rows.push(row);
        let extra = self.end_rows.len().saturating_sub(END_ROWS_KEPT);
        self.end_rows.drain(..extra);
    }

    /// Say again the row the turn kept at `index` ended on, as wide as the
    /// pane is now.
    fn redraw_end_row(&mut self, index: usize) {
        let Some(row) = self.end_rows.get(index) else {
            return;
        };
        let separator = turn_separator(
            self.width(),
            row.ended,
            row.agent_count,
            &row.tally,
            &riding_actions(row.actions),
            (!self.compact_turns()).then_some(row.checks.as_slice()),
        );
        self.history(&[Line::empty(), separator]);
    }

    /// How this turn ended, now. What it leaves running is what the running
    /// list under the composer shows (t-165470).
    fn turn_ended(&self, elapsed_seconds: u64, kind: TurnEndKind) -> TurnEnded {
        let rows = self.live_footer_tasks();
        let shells = rows.iter().filter(|row| matches!(row.kind, view::LiveTaskKind::Shell)).count();
        let done_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        TurnEnded { kind, elapsed_seconds, done_at, running: (shells, rows.len() - shells) }
    }

    /// The line this turn ends on, carrying `actions` when the conversation
    /// actions ride in it.
    fn end_line(&self, ended: TurnEnded, actions: &[&str]) -> Line {
        turn_separator(
            self.width(),
            ended,
            self.turn_agent_count,
            &self.turn_tally,
            actions,
            (!self.compact_turns()).then_some(self.turn_checks.as_slice()),
        )
    }

    /// The line a turn that ends now, after `elapsed_seconds`, ends on — with
    /// the clock at the epoch, so a test can say it ([`local_clock`]`(0)`).
    #[cfg(test)]
    fn turn_summary(&self, elapsed_seconds: u64, end_kind: TurnEndKind, actions: &[&str]) -> Line {
        self.end_line(TurnEnded { done_at: 0, ..self.turn_ended(elapsed_seconds, end_kind) }, actions)
    }

    fn park(&mut self, prompt: PendingPrompt) {
        let screen = match &prompt {
            PendingPrompt::Permission(permission) => {
                let dialog = Dialog::for_permission(permission);
                let command = self.pending_command(&permission.tool_name);
                let file_target = permission.file_target.as_deref();
                ParkedScreen::Dialog(match command.as_deref().or(file_target) {
                    Some(target) => dialog.with_target(target),
                    None => dialog,
                })
            }
            // 세 갈래 모두 같은 오버레이다 — 보기가 있으면 번호 목록,
            // 다중이면 그 목록에 `[x]`, 없으면 컴포저가 답을 받는다.
            PendingPrompt::Question(question) => {
                ParkedScreen::Question(Box::new(question::view(question)))
            }
        };
        // The composer is the question's own-answer input: what the person
        // was typing waits aside until the question ends (검수 4).
        let question = matches!(prompt, PendingPrompt::Question(_));
        if question && self.question_aside.is_none() && (!self.composer.is_empty() || self.composer.has_images()) {
            self.question_aside = Some(self.composer.take_draft());
        }
        self.turn_prompt_guard = TurnPromptGuard::Active;
        self.parked = Some(Parked {
            prompt,
            screen,
            prompt_id: None,
        });
    }

    /// Give back what the composer held when the question arrived, above
    /// what the question left there — the texts Esc hands back (검수 4).
    fn give_back_question_aside(&mut self) {
        let Some(aside) = self.question_aside.take() else {
            return;
        };
        let left = self.composer.take_draft().text;
        self.composer.restore_submission(aside);
        if !left.is_empty() {
            self.composer.insert_str("\n");
            self.composer.insert_str(&left);
        }
    }

    // ------------------------------------------------------------------
    // 턴 중의 키
    // ------------------------------------------------------------------

    fn is_turn_cancel_key(&self, key: &KeyEvent) -> bool {
        key.code == KeyCode::Esc
            || keymap::match_shortcut(key, true, self.composer.is_empty())
                == Some(Action::InterruptOrQuit)
    }

    /// 턴 중의 한 사건. 다시 그려야 하면 참.
    ///
    /// 취소와 스티어는 화면이 아니라 배선이라 [`TurnScaffold`] 가 든다 — 여기서는
    /// 어떤 키가 그것을 부르는지만 정한다.
    fn turn_event(&mut self, event: &Event, turn: &impl TurnControl, exit_after: &mut bool) -> bool {
        let closing = *exit_after || self.exit.is_some();
        match event {
            Event::Resize(cols, rows) => {
                self.resize(*cols, *rows);
                true
            }
            Event::Paste(_) if closing => false,
            Event::Paste(text) => {
                self.clear_cancelled_prompt_keys(true);
                if self.parked.is_some() {
                    if self.parked_question().is_some()
                        && !self.composer.handle_paste_image_path(text)
                    {
                        self.composer.insert_pasted(text);
                    }
                    return true;
                }
                if let Some(view) = self.transcript_mut() { view.paste(text); return true; }
                if self.recovery().is_some() || self.paste_model_query(text) { return true; }
                if self
                    .agents_mut()
                    .is_some_and(|overview| overview.paste(text))
                {
                    return true;
                }
                if !self.composer.handle_paste_image_path(text) {
                    self.composer.insert_pasted(text);
                }
                self.sync_popups();
                true
            }
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if closing {
                    if self.swallow_late_osc_reply(key) {
                        return true;
                    }
                    if self.is_turn_cancel_key(key) {
                        self.dismiss_parked();
                        turn.on_cancel_turn();
                        self.note(SystemLevel::Info, "interrupted");
                        return true;
                    }
                    return false;
                }
                tools::KeyboardPresence::process().note_input();
                let handled = self.turn_key(key, turn, exit_after);
                if self.exit.is_some() {
                    *exit_after = true;
                }
                self.sync_popups();
                handled
            }
            _ => false,
        }
    }

    fn choose_during_turn(&mut self, key: KeyEvent) {
        if let KeyOutcome::Chosen(setup) = self.picker_key(key) {
            if setup.chose_lead {
                self.show_choice(Some(&setup.model), setup.effort);
            }
            self.helper_model.clone_from(&setup.helper);
            self.advisor_model.clone_from(&setup.advisor);
            self.selection_scope = setup.scope;
            self.queue_deferred_choice(setup);
        }
    }

    /// One key while a turn is running.
    ///
    /// Split out of [`Self::turn_event`] so the event dispatch stays readable:
    /// the other arms are two lines each and this one carries every mid-turn
    /// binding.
    fn turn_overlay_key(&mut self, key: &KeyEvent, action: Option<Action>) -> bool {
        if self.transcript().is_some() {
            self.transcript_key(*key);
            return true;
        }
        if let Some(view) = self.recovery_mut() {
            if matches!(view.key(*key), super::recovery::Outcome::Close) {
                self.overlay = None;
            }
            return true;
        }
        if self.agents().is_some() {
            self.agents_key(*key);
            return true;
        }
        if self.picker().is_some() {
            // 턴 중에도 피커는 돌고, 확정은 codex 처럼 **그 자리에서**
            // 화면에 반영된다([`Ui::show_choice`]). 세션(엔진)만 턴
            // 경계로 미룬다 — 그 요청은 이미 옛 파라미터로 떠났다.
            self.choose_during_turn(*key);
            return true;
        }
        if self.permissions_mut().is_some() {
            if let KeyOutcome::Permission(mode) = self.permission_picker_key(*key) {
                self.take_permission_mode_mid_turn(mode);
            }
            return true;
        }
        // A theme is the screen's alone: chosen while a turn runs it is on,
        // and saved, at once — nothing waits for the turn's end.
        if self.theme_picker_key(*key) {
            return true;
        }
        if self.sessions().is_some() {
            // codex `SlashCommand::Resume` 은 `available_during_task()`
            // 가 참이라 턴 중에도 피커가 돈다. 고른 세션으로 갈아 끼우는
            // 것만 턴 경계로 미룬다 — 도는 턴이 옛 세션에 쓰고 있다.
            if let KeyOutcome::Resumed(id) = self.session_picker_key(*key) {
                self.deferred.push(Deferred::Resume(id));
                self.note(SystemLevel::Info, "↳ /resume runs when this turn ends");
            }
            return true;
        }
        if self.footer_page_open() {
            self.footer_page_key(*key);
            return true;
        }
        // The card closes on any key, and esc closing it is not an interrupt.
        self.shortcut_overlay_key(key, action)
    }

    fn turn_key(&mut self, key: &KeyEvent, turn: &impl TurnControl, exit_after: &mut bool) -> bool {
        // Before anything reads this key: a palette reply that arrived
        // late is not the operator, and its leading ESC would otherwise
        // read as an interrupt.
        if self.swallow_late_osc_reply(key) {
            return true;
        }
        if self.parked.is_none() && self.consume_cancelled_prompt_key(*key, true) {
            return false;
        }
        if self.parked.is_some() {
            self.parked_key(*key);
            return true;
        }
        if let Some(held) = self.moving_keys.as_mut() {
            held.push(*key);
            return true;
        }
        let action = keymap::match_shortcut(key, true, self.composer.is_empty());
        if self.turn_overlay_key(key, action) {
            return true;
        }
        if action == Some(Action::OpenTranscript) {
            self.open_transcript();
            return true;
        }
        if action == Some(Action::OpenAgents) {
            self.open_agents(self.subagent_progress.clone());
            return true;
        }
        if self.edit_latest_queued(action) {
            return true;
        }
        // The `@` popup consumes its keys — Esc closes it before it could
        // read as an interrupt, exactly as codex's composer does.
        match self.mention_key(key) {
            MentionKey::Consumed => return true,
            MentionKey::Submit => {
                self.submit_composer_during_turn(turn, exit_after);
                return true;
            }
            MentionKey::Passed => {}
        }
        let esc = key.code == KeyCode::Esc;
        if esc || action == Some(Action::InterruptOrQuit) {
            if esc && self.pending_input.has_pending_steers() {
                self.pending_input.interrupt_and_submit_steers();
                turn.on_interrupt_to_send();
                return true;
            }
            self.turn_prompt_guard = TurnPromptGuard::TurnCancelled;
            turn.on_cancel_turn();
            self.note(SystemLevel::Info, "interrupted");
            return true;
        }
        if self.apply_turn_shortcut(action) {
            return true;
        }
        if key.code == KeyCode::Enter {
            self.submit_composer_during_turn(turn, exit_after);
        } else {
            let _ = self.composer_key(*key);
        }
        true
    }

    fn apply_turn_shortcut(&mut self, action: Option<Action>) -> bool {
        match action {
            Some(Action::OpenAgentsFromEmptyPrompt) if self.composer_popups_closed() => {
                self.open_agents(self.subagent_progress.clone());
            }
            Some(Action::CyclePermissions) => self.take_permission_mode_mid_turn(self.next_permission_mode()),
            Some(Action::QueueMessage) if self.popup().is_none() => self.queue_composer_input(),
            Some(Action::ToggleView) => self.turn_view_during_turn(),
            Some(Action::RedrawScreen) => self.painter.invalidate(),
            Some(Action::StepEffortDown) => self.step_effort(-1),
            Some(Action::StepEffortUp) => self.step_effort(1),
            _ => return self.apply_composer_shortcut(action),
        }
        true
    }

    fn queue_composer_input(&mut self) {
        let submission = self.composer.submit();
        if !submission.text.trim().is_empty() || !submission.image_paths.is_empty() {
            self.pending_input.push_queued(submission);
        }
    }

    fn submit_composer_during_turn(
        &mut self,
        turn: &impl TurnControl,
        exit_after: &mut bool,
    ) {
        // 팝업이 떠 있으면 고른 항목이 제출된다 — 유휴와 같다.
        let _ = self.complete_from_popup();
        self.popup_selected = 0;
        let submission = self.composer.submit();
        let line = submission.text;
        let trimmed = line.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        if Slash::Exit.is_bare_line(&trimmed) {
            *exit_after = true;
            self.exit = Some(ExitReason::UserExit);
            return;
        }
        // A pasted absolute path (`/Users/dev/…`) is prose for the model, not a
        // command — `slash::classify` tells the two apart; everything that is
        // not a command falls through to the queue as the line it was.
        if let slash::Line::Command(command) =
            slash::classify(&trimmed, |path| std::path::Path::new(path).exists())
        {
            self.show_slash_input(&trimmed, command);
            self.turn_slash(command);
            return;
        }
        let trimmed = mention::expand_page_mentions(&trimmed, self.file_search.roots());
        // The runtime steering queue is text-only. Preserve a mid-turn image
        // as an ordinary queued follow-up instead of dropping its attachment.
        if !submission.image_paths.is_empty() {
            self.pending_input.push_queued(Submission {
                text: trimmed,
                image_paths: submission.image_paths,
            });
        } else if turn.on_steer(trimmed.clone()) {
            self.pending_input.push_steer(trimmed);
        } else {
            // `composer.submit()` emptied the box; give the input back when
            // this turn has no runtime steering queue.
            self.composer.insert_str(&line);
            self.note(
                SystemLevel::Warn,
                "this turn cannot take input — your line is back in the composer",
            );
        }
    }

    /// Who stands behind this TUI's permission mode, for a command file's
    /// `!` lines: a person at the keyboard, and a mode named or not.
    fn mode_origin(&self) -> crate::slash::ModeOrigin {
        crate::slash::ModeOrigin { named: self.named_permission_mode.is_some(), piped: false }
    }

    /// 턴이 도는 동안의 슬래시 한 줄.
    ///
    /// 가르는 기준은 codex `slash_command_blocked_by_active_task` 다 —
    /// `available_during_task()` 가 참인 명령(`/model`·`/permissions`·
    /// `/status`·`/exit`)은 턴 중에도 받고, 대화 상태를 바꾸는 `/new`·`/clear`·
    /// `/compact`·`/goal` mutation은
    /// `'/x' is disabled while a task is in progress.` 로 돌려보낸다.
    ///
    /// zo 의 한 가지 사정: 턴이 도는 동안 세션은 턴 task 가 가져가 있다. 그래서
    /// **화면만 만지는 것**(피커 열기·단축키 카드)은 그 자리에서 하고, 세션을
    /// 만져야 하는 것은 [`Deferred`] 로 담아 턴 직후에 돌린다 — 사용자에게는
    /// codex 와 같은 순간에 반응하고, 결과는 다음 턴부터 적용된다.
    #[allow(clippy::too_many_lines)] // 턴 중 슬래시마다 한 arm.
    fn turn_slash(&mut self, command: &str) {
        let (name, arg) = match command.split_once(char::is_whitespace) {
            Some((name, arg)) => (name, arg.trim()),
            None => (command, ""),
        };
        match Slash::from_word(name) {
            Some(cmd @ (Slash::Fork | Slash::Rename | Slash::Export)) => {
                self.deferred.push(Deferred::Slash { command: cmd, arg: arg.to_string() });
            }
            Some(Slash::Result) => self.open_result(),
            Some(Slash::Find) => {
                self.open_transcript();
                if let Some(view) = self.transcript_mut() { view.find(arg); }
            }
            Some(Slash::Diff) => {
                self.deferred.push(Deferred::Slash { command: Slash::Diff, arg: arg.to_string() });
                self.note(SystemLevel::Info, "/diff opens after this turn finishes");
            }
            Some(Slash::Help) => self.help_card(),
            Some(Slash::Copy) => self.copy_last_answer(),
            Some(Slash::Warnings) => self.open_warnings(),
            Some(Slash::Model) if arg.is_empty() => self.open_model_picker(),
            // codex `SlashCommand::Resume::available_during_task()` 는 참이다 —
            // 턴 중에도 피커를 띄운다. 확정한 세션으로 갈아 끼우는 것만 턴
            // 경계로 미룬다(도는 턴이 옛 세션에 쓰고 있다).
            Some(Slash::Resume) if arg.is_empty() => self.open_resume_picker(),
            Some(Slash::Resume) => {
                self.deferred.push(Deferred::Resume(arg.to_string()));
                self.note(SystemLevel::Info, "↳ /resume runs when this turn ends");
            }
            // `/model <alias> [effort]` 도 화면은 즉시다 — 피커 확정과 같은
            // 길이라야 한다.
            Some(Slash::Model) => self.turn_model(arg),
            Some(Slash::Fast) => {
                if let Some(enabled) = self.toggle_fast_display() {
                    self.deferred.push(Deferred::Fast(enabled));
                } else {
                    self.note(SystemLevel::Info, fast::UNSUPPORTED_COMMAND_MESSAGE);
                }
            }
            Some(Slash::Thinking) => self.toggle_thinking(),
            // A theme is the screen's own: no session is asked, so a turn in
            // progress neither delays the picker nor the saving of a name.
            Some(Slash::Theme) if arg.is_empty() => self.open_theme_picker(),
            Some(Slash::Theme) => self.apply_typed_theme(arg),
            Some(Slash::Plan) => self.turn_plan(arg),
            Some(Slash::Permissions) if arg.is_empty() => {
                self.open_permissions_picker();
            }
            // codex `available_during_task()` 가 참인 그대로, 턴 중에도 답한다 —
            // 카드가 묻는 것을 화면이 이미 알기 때문이다([`Ui::status_facts`]).
            // 긴 세션에서 "지금 얼마나 남았나" 는 턴이 도는 동안 가장 궁금하다.
            Some(Slash::Status) => self.status_card(),
            // The breakdown is the session's to count, and the turn holds the
            // session — so it is answered the moment the turn ends.
            Some(cmd @ (Slash::Context | Slash::Harness)) => {
                self.deferred.push(Deferred::Slash { command: cmd, arg: arg.to_string() });
                let pending = format!("↳ {command} runs when this turn ends");
                if cmd == Slash::Harness {
                    if let Some(status) = &mut self.status { status.note_housekeeping(&pending); }
                } else {
                    // Not said again under a conversation drawn again as the
                    // turn ends: the breakdown stands there by then
                    // (t-167273).
                    let waits = self.theme_redraw.take();
                    self.note(SystemLevel::Info, &pending);
                    self.theme_redraw = waits;
                }
            }
            Some(Slash::Goal) if arg.is_empty() || matches!(arg, "status" | "show") => {
                self.note(
                    SystemLevel::Info,
                    &format!("goal: {} · autonomous: {}", self.goal, self.autonomous),
                );
            }
            // 권한은 세션에 **쓰는** 명령이라 여전히 턴 경계로 미룬다.
            Some(Slash::Permissions) => {
                self.deferred.push(Deferred::Slash { command: Slash::Permissions, arg: arg.to_string() });
                let text = format!("↳ /{name} runs when this turn ends");
                self.note(SystemLevel::Info, &text);
            }
            Some(Slash::New) => {
                self.note(
                    SystemLevel::Error,
                    "'/new' is disabled while a task is in progress.",
                );
            }
            Some(Slash::Clear) => {
                self.note(
                    SystemLevel::Error,
                    "'/clear' is disabled while a task is in progress.",
                );
            }
            Some(Slash::Compact) => {
                let text = "'/compact' is disabled while a task is in progress.";
                self.note(SystemLevel::Error, text);
            }
            Some(Slash::Rewind) => {
                self.note(SystemLevel::Error, super::strings::REWIND_BUSY);
            }
            Some(Slash::Goal) => {
                self.deferred.push(Deferred::Slash { command: Slash::Goal, arg: arg.to_string() });
                self.note(SystemLevel::Info, "↳ /goal runs when this turn ends");
            }
            Some(Slash::Loop) => {
                self.deferred.push(Deferred::Slash { command: Slash::Loop, arg: arg.to_string() });
                self.note(SystemLevel::Info, "↳ /loop runs when this turn ends");
            }
            // A prompt command is a prompt: expanded, it waits in the queue
            // like a line typed now.
            None => match crate::slash::prompt_command(&self.session_cwd, name, arg, self.permission_mode, self.mode_origin()) {
                Some(expansion) => {
                    for line in &expansion.shown {
                        self.note(SystemLevel::Info, line);
                    }
                    self.pending_input.push_queued(Submission { text: expansion.text, image_paths: Vec::new() });
                }
                None => self.note(SystemLevel::Info, &not_in_zo(name)),
            },
            // `/exit` 는 여기 오지 않는다 — 제출 자리에서 먼저 걸러 턴을 끝까지
            // 돌리고 나간다.
            Some(Slash::Exit) => self.note(SystemLevel::Info, &not_in_zo(name)),
        }
    }

    /// `/plan` during a turn. The plan card's approval: the boundary moves now,
    /// the approval policy at the turn's end — Shift+Tab's mid-turn path.
    fn turn_model(&mut self, arg: &str) {
        match models::parse_model_slash_arg(arg) {
            Ok(parsed) => {
                if let Some(effort) = parsed.effort {
                    self.show_choice(Some(&parsed.model), effort);
                } else {
                    self.sync_model_display(&parsed.model);
                }
                let deferred_arg = match parsed.effort {
                    Some(effort) => format!("{} {}", parsed.model, effort.canonical()),
                    None => parsed.model,
                };
                self.deferred.push(Deferred::Slash {
                    command: Slash::Model,
                    arg: deferred_arg,
                });
            }
            Err(text) => self.note(SystemLevel::Info, &text),
        }
    }

    fn turn_plan(&mut self, arg: &str) {
        match plan_command(arg, self.permission_mode) {
            PlanCommand::Switch(mode) => self.take_permission_mode_mid_turn(mode),
            PlanCommand::Say(text) => self.note(SystemLevel::Info, text),
        }
    }

    /// `/copy`: the last finished answer, as the model wrote it (markdown),
    /// onto the clipboard. The system's clipboard when zo can reach it; a zo
    /// on another machine (an SSH session) also hands it to the terminal as
    /// OSC 52, which a terminal that takes clipboard writes passes on.
    fn copy_last_answer(&mut self) {
        let remote = std::env::var_os("SSH_CONNECTION").is_some();
        self.copy_last_answer_with(
            |text| arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(text)).is_ok(),
            remote,
            |osc52| {
                let mut stdout = std::io::stdout();
                let _ = stdout.write_all(osc52.as_bytes());
                let _ = stdout.flush();
            },
        );
    }

    fn copy_last_answer_with(
        &mut self,
        write_local: impl FnOnce(&str) -> bool,
        remote: bool,
        write_remote: impl FnOnce(&str),
    ) {
        if self.last_answer.trim().is_empty() {
            self.note(SystemLevel::Info, super::strings::COPY_NOTHING);
            return;
        }
        let text = self.last_answer.as_str();
        let rows = text.lines().count();
        let local = write_local(text);
        if remote {
            let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
            write_remote(&format!("\u{1b}]52;c;{encoded}\u{7}"));
        }
        if local || remote {
            self.note(SystemLevel::Info, &super::strings::copied_answer(rows));
        } else {
            self.note(SystemLevel::Error, super::strings::COPY_FAILED);
        }
    }

    /// The `/status` card, from what the screen already knows.
    fn status_card(&mut self) {
        let width = self.width();
        let rows = crate::status_format::card_from_facts(&self.status_facts(), width);
        self.history(&rows);
    }

    // ------------------------------------------------------------------
    // 블록 → 셀
    // ------------------------------------------------------------------

    /// One block of the stream into the screen's cells, then the working
    /// row's count of the steps taken so far.
    fn block(&mut self, block: RenderBlock) {
        let repeats_call_row = self.displayed_mode_notice.take().is_some_and(|(after, expected)|
            matches!(&block, RenderBlock::System { id, level: SystemLevel::Info, text } if id.0 == after && text == &expected));
        if repeats_call_row {
            return;
        }
        self.take_block(block);
        self.count_steps();
    }

    /// Count completed calls and the announced calls still waiting for a result.
    fn count_steps(&mut self) {
        let steps = if self.compact_turns() {
            self.turn_tally.calls + self.tools.values().filter(|tool| tool.stays_a_step()).count()
        } else { 0 };
        if let Some(status) = self.status.as_mut() {
            status.set_steps(steps);
        }
    }

    fn take_text_delta(&mut self, id: u64, text: &str, done: bool, emit_now: bool) {
        self.note_stream_content();
        self.end_thinking_tail();
        self.open_text(id);
        let text = self.absorb_passport_label(text, done);
        self.transcript_answer.push_str(&text);
        // A big piece comes out over the gap its model leaves between
        // pieces, a few words a frame ([`super::reveal`], t-165470).
        let now = super::reveal::now();
        self.reveal.push(&text, now);
        if emit_now {
            self.let_out(now);
        }
        if let Segment::Text(_, stream) = &self.segment {
            if done && (self.reveal.holds() || stream.written() > self.segment_drawn) {
                let elapsed = self.status.as_ref().map_or(Duration::ZERO, |status| status.elapsed);
                self.words_newest = Some(elapsed);
            }
        }
        if done {
            let answer = std::mem::take(&mut self.transcript_answer);
            if !answer.trim().is_empty() {
                // `--last-message` 가 쓰는 값. 산문 경로의
                // `Renderer::last_assistant_message` 와 같은 뜻이라야
                // 계약이 프런트엔드에 따라 달라지지 않는다.
                self.last_answer.clone_from(&answer);
                self.record_transcript(ReplayItem::Assistant(answer));
            }
            // The answer closes once the words it holds are out,
            // within [`super::reveal::END_WAIT`].
            self.reveal.hurry(now);
            self.text_closing = true;
            if !self.reveal.holds() {
                self.close_segment();
            }
        }
    }

    #[allow(clippy::too_many_lines)] // RenderBlock 갈래마다 한 arm.
    fn take_block(&mut self, block: RenderBlock) {
        let width = self.width();
        match block {
            RenderBlock::StreamPhase(phase) => {
                if matches!(
                    phase,
                    runtime::message_stream::types::StreamPhase::RequestSent { .. }
                        | runtime::message_stream::types::StreamPhase::Compacting
                ) {
                    self.close_segment();
                    self.flush_transcript_reasoning();
                }
                self.words_newest = None;
                if let Some(status) = self.status.as_mut() {
                    status.note_stream_phase(phase);
                }
            }
            RenderBlock::TextDelta { id, text, done } => {
                self.take_text_delta(id.0, &text, done, true);
            }
            RenderBlock::Reasoning { id, text, done, .. } => {
                self.words_newest = None;
                self.note_stream_content();
                // The shimmer word is updated first and unconditionally: the
                // heading is the answer to "what is it doing", and hiding the
                // thinking body must not also hide that.
                self.absorb_reasoning_heading(id.0, &text, done);
                self.absorb_thinking_tail(&text, done);
                // The compact view shows live thinking under the status row.
                // Its full text is still recorded for the live Ctrl+T transcript.
                if !self.flags.show_thinking || self.compact_turns() {
                    if self
                        .transcript_reasoning
                        .as_ref()
                        .is_some_and(|(prev, _)| *prev != id.0)
                    {
                        self.flush_transcript_reasoning();
                    }
                    if self.transcript_reasoning.is_none() {
                        // Timed from here, for a view turned to the full one
                        // while it is written (t-167039).
                        self.reasoning_started = Some(super::reveal::now());
                    }
                    let buf = &mut self
                        .transcript_reasoning
                        .get_or_insert_with(|| (id.0, String::new()))
                        .1;
                    buf.push_str(&text);
                    if done {
                        self.flush_transcript_reasoning();
                    }
                    return;
                }
                self.open_reasoning(id.0);
                if let Segment::Reasoning(_, stream) = &mut self.segment {
                    stream.push(&text);
                }
                if done {
                    self.close_segment();
                }
            }
            RenderBlock::ToolCall {
                tool_call_id,
                name,
                summary,
                preview,
                status,
                ..
            } => {
                self.words_newest = None;
                self.note_stream_content();
                self.end_thinking_tail();
                if status == ToolCallStatus::Pending || self.tools.contains_key(&tool_call_id.0) {
                    return;
                }
                if self.compact_turns() {
                    // A new announcement can reuse an earlier completed ID.
                    // Its result belongs to this occurrence, in its original queue position.
                    self.committed_tool_calls.remove(&tool_call_id.0);
                }
                let mut kind = ToolKind::from_preview(&preview, &summary);
                // The advisor by its word and its model while it reads (v2 PR 5).
                // One chosen mid-turn applies after the turn: until then the
                // call runs on another, and names the one that answered when
                // it does (review t-147804, 11).
                if let ToolKind::Advisor { model } = &mut kind {
                    let changing = self.deferred.iter().any(|work| matches!(work, Deferred::Choice(Choice::Model(setup)) if setup.chose_advisor));
                    *model = self.advisor_model.as_ref().filter(|_| !changing)
                        .map(|choice| super::strings::model_with_effort(&choice.model, choice.effort.as_deref()));
                }
                let presentation = preview.presentation();
                let activity = super::activity::Activity::from_preview(&name, &preview);
                let result_name = kind.result_formatter_name(&name).to_string();
                let detail = preview_path(&preview);
                if let Some(status) = self.status.as_mut() {
                    let description = match &preview {
                        ToolPreview::Bash { description, .. } => description.as_deref(),
                        _ => None,
                    };
                    status.note_described_tool(&tool_call_id.0, &activity.tool, activity.full_target.as_deref(), description);
                }
                // 도구가 시작하면 스트림을 먼저 접는다 — codex 도 exec 이
                // 들어오면 활성 칸을 비우고(`flush_active_cell`) 그 자리에
                // ExecCell 을 앉힌다. 칸은 하나다.
                self.close_segment();
                let pending = PendingTool { name, result_name, detail: summary, path: detail, kind, presentation };
                if !self.compact_turns() || pending.stays_a_step() {
                    let call = ToolCall::new(tool_call_id.0.clone(), pending.kind.clone());
                    if self.may_take_the_live_slot(LiveSlotRequest::Tool(&call.kind))
                        && (!self.compact_turns() || self.unseated.is_empty()) {
                        self.open_tool(call);
                    } else {
                        self.unseated.push_back(call);
                    }
                }
                self.tools.insert(tool_call_id.0, pending);
            }
            RenderBlock::ToolResult {
                tool_call_id,
                is_error,
                body,
                id,
            } => {
                if let Some(status) = self.status.as_mut() {
                    status.note_tool_finished(&tool_call_id.0);
                }
                // A result can arrive without a matching announce; it is still
                // concrete work and its orphan cell earns the turn separator.
                self.had_work_activity = true;
                let announced = self.tools.remove(&tool_call_id.0);
                // A file a tool read or wrote stands first in the `@` popup
                // from now on.
                if let Some(path) = announced
                    .as_ref()
                    .filter(|_| !is_error)
                    .map(|pending| pending.path.as_str())
                    .filter(|path| !path.is_empty())
                {
                    self.file_search.note_touched(std::path::Path::new(path));
                }
                // A result that came before its call was seated: the call
                // lands as its own committed cell (or is discarded as a
                // transient) and never needs the slot.
                if !self.compact_turns() {
                    self.unseated.retain(|call| call.id != tool_call_id.0);
                }
                let already_committed = announced.is_none()
                    && self.committed_tool_calls.contains(&tool_call_id.0)
                    && !self
                        .tool_cell
                        .as_ref()
                        .is_some_and(|cell| cell.contains_call(&tool_call_id.0));
                if already_committed || (self.compact_turns() && announced.is_none()
                    && (self.unseated.iter().any(|call| call.id == tool_call_id.0 && call.done.is_some())
                        || self.tool_cell.as_ref().is_some_and(|cell| cell.has_result(&tool_call_id.0)))) {
                    return;
                }
                self.words_newest = None;
                let body = match announced.as_ref() {
                    Some(pending) => format_indirected_tool_result(
                        &pending.name,
                        &pending.result_name,
                        body,
                        is_error,
                    ),
                    None => body,
                };
                // 결과가 붙는 자리에서 한 번만 적는다. 아직 도는 도구는 화면에
                // 살아 있으므로 여기 없어도 사람이 못 보는 것이 아니다 —
                // 반대로 접혀서 못 보게 되는 것이 바로 이 `body` 다.
                let raw = super::tools::body_text(&body);
                if !is_error
                    && announced
                        .as_ref()
                        .is_some_and(|pending| matches!(&pending.kind, ToolKind::Spawn { .. }))
                {
                    self.turn_agent_count = self.turn_agent_count.saturating_add(1);
                    // Who implemented, for the line the turn ends on: as the
                    // result names it, else as the helper's live row did — a
                    // helper done before its first row has only the result
                    // (review t-147804, 11).
                    let named = runtime::message_stream::anthropic::tools::sidekick_named_in(&raw)
                        .map(|(model, _)| model.to_string())
                        .or_else(|| {
                            self.tool_cell
                                .as_ref()
                                .and_then(|cell| cell.spawn_sidekick(&tool_call_id.0))
                                .map(|sidekick| sidekick.model.clone())
                        });
                    if let Some(model) = named {
                        let role = format!("{} {model}", super::strings::ROLE_SIDEKICK);
                        if !self.turn_tally.roles.contains(&role) {
                            self.turn_tally.roles.push(role);
                        }
                    }
                }
                // Who advised, for the same line: the one that answered, as
                // its result names it (review t-147804, 11).
                if let Some(model) = announced
                    .as_ref()
                    .filter(|pending| !is_error && matches!(&pending.kind, ToolKind::Advisor { .. }))
                    .and_then(|_| runtime::message_stream::anthropic::tools::advisor_named_in(&raw))
                {
                    let role = format!("{} {model}", super::strings::ROLE_ADVISOR);
                    if !self.turn_tally.roles.contains(&role) {
                        self.turn_tally.roles.push(role);
                    }
                }
                // A search that found nothing (t-168942) is no failure in the
                // turn's count, on its row or in Ctrl+T's record (t-169195).
                // The model's result keeps its 1.
                let found_nothing = matches!(announced.as_ref().map(|pending| &pending.kind),
                    Some(ToolKind::Command { command, .. }) if super::tools::shell_found_nothing(command, &body));
                let verdict = if found_nothing { ToolOutcomeKind::Succeeded } else { ToolOutcomeKind::from_body(is_error, &body, &raw) };
                self.record_transcript(ReplayItem::ToolCall {
                    name: announced
                        .as_ref()
                        .map_or_else(|| "tool".to_string(), |pending| pending.name.clone()),
                    input: announced
                        .as_ref()
                        .map_or_else(String::new, |pending| pending.detail.clone()),
                    // 셀이 접기 전의 원문 — 색도 잘라내기도 얹기 전.
                    output: Some(raw),
                    is_error: verdict != ToolOutcomeKind::Succeeded, outcome: Some(verdict),
                });
                if !is_error
                    && announced.as_ref().is_some_and(|pending| {
                        pending.presentation == ToolPresentation::TransientOnSuccess
                    })
                {
                    self.discard_transient_tool(&tool_call_id.0);
                    return;
                }
                // A question's rows are its record: the call cell would show
                // the same words again, as the input's JSON.
                if !is_error
                    && announced
                        .as_ref()
                        .is_some_and(|pending| pending.result_name == ASK_USER_QUESTION_TOOL)
                {
                    self.discard_transient_tool(&tool_call_id.0);
                    return;
                }
                // 제출된 플랜은 도구 묶음에 끼지 않는다. 승인해야 할 사람이
                // 승인할 대상을 봐야 하는데, 평범한 도구 결과 셀은 JSON 의
                // `message` 한 줄만 보여 준다 — 플랜 본문이 화면에서 사라진다.
                // 판정은 유효 이름으로 한다 — `ExitPlanModeV2` 는 와이어에 없어
                // (t-2903) 엄격한 프로바이더는 `CapabilityInvoke` 로 감싸 부른다.
                if !is_error
                    && announced
                        .as_ref()
                        .is_some_and(|pending| pending.result_name == PLAN_SUBMISSION_TOOL)
                {
                    if let Some((plan, plan_path)) = parse_submitted_plan(&body) {
                        let width = self.width();
                        self.close_segment();
                        self.flush_tool_cell();
                        let cell =
                            cells::proposed_plan_cell(&plan, plan_path.as_deref(), width);
                        self.history(&cell);
                        self.seat_waiting_tools();
                        return;
                    }
                }
                let path = announced.as_ref().map_or("", |pending| pending.path.as_str());
                // A shell read the runtime ran as its dedicated tool shows as
                // that read; every other result as it came.
                let redirected = ToolKind::redirected_read(&body);
                let shown = redirected.as_ref().map_or(&body, |(_, shown)| shown);
                let result_kind = redirected
                    .as_ref()
                    .map(|(kind, _)| kind.clone())
                    .or_else(|| ToolKind::from_result(shown));
                let mut outcome = Outcome::from_result(is_error, shown, path);
                let mode_skip = announced.as_ref()
                    .filter(|_| self.compact_turns() && outcome.not_run)
                    .and_then(|pending| runtime::adjustable_mode_skip(&pending.result_name, &outcome.output));
                if let Some((active, required, notice)) = mode_skip {
                    // The full reason is already in the transcript. In this view the
                    // call keeps the reason, and the first such call carries the key.
                    outcome.output = super::strings::permission_change_notice(active, required, !self.turn_tally.mode_hint_shown);
                    self.turn_tally.mode_hint_shown = true;
                    self.displayed_mode_notice = Some((id.0.saturating_add(1), notice));
                }
                write_tool_profile(format_args!(
                    "session=ui block=Outcome id={} ok={} change={}",
                    tool_call_id.0,
                    outcome.ok,
                    outcome.change.is_some(),
                ));
                let effective_kind = result_kind
                    .as_ref()
                    .or_else(|| announced.as_ref().map(|pending| &pending.kind));
                // Not counted as failed; its row keeps the code, quietly.
                if found_nothing {
                    outcome.ok = true;
                }
                let retried = self.turn_tally
                    .note_outcome_for_kind(effective_kind, &outcome);
                self.complete_tool(
                    &tool_call_id.0,
                    outcome,
                    announced.as_ref(),
                    result_kind,
                    retried,
                );
            }
            RenderBlock::AgentResult {
                label,
                status,
                summary,
                body,
                ..
            } => {
                self.had_work_activity = true;
                self.record_transcript(ReplayItem::AgentResult {
                    label: label.clone(),
                    status,
                    summary: summary.clone(),
                    body: body.clone(),
                });
                // 하위 에이전트의 보고는 codex 의 MCP 셀 문법으로 — 도구
                // 묶음에 끼지 않는 제 셀이다(`history_cell/mcp.rs`). 배경
                // bash 의 완료만은 같은 명령을 전경에서 돌린 `Ran` 셀이다
                // (t-3177) — 전사에 남는 본문은 위에서 이미 원문 그대로 적었다.
                self.words_newest = None;
                self.close_segment();
                self.flush_tool_cell();
                let (kind, outcome) =
                    super::tools::background_command_cell(&label, status, &body).unwrap_or_else(
                        || {
                            (
                                ToolKind::AgentResult {
                                    label: crate::util::ansi::sanitize_inline(&label),
                                    summary: summary
                                        .as_deref()
                                        .map(crate::util::ansi::sanitize_inline),
                                },
                                Outcome {
                                    declined: false,
                                    not_run: false,
                                    ok: status == AgentResultStatus::Completed,
                                    output: body.clone(),
                                    stderr: String::new(),
                                    change: None,
                                    exit_code: None,
                                },
                            )
                        },
                    );
                let retried = self.turn_tally.note_outcome_for_kind(Some(&kind), &outcome);
                let mut group = ToolGroup::new(ToolCall::new(AGENT_RESULT_ID.to_string(), kind));
                group.complete_as(AGENT_RESULT_ID, outcome, None, retried);
                self.commit_group(&group);
            }
            RenderBlock::System { level, text, .. } => {
                if let Some(steer) = text.strip_prefix(runtime::STEERING_ECHO_PREFIX) {
                    // This is not a system note. It is core's acknowledgement
                    // that the pending steer crossed a model boundary. Commit
                    // the completed tool first, retire the preview, then add
                    // exactly one normal user cell at that boundary.
                    self.words_newest = None;
                    self.close_segment();
                    self.flush_tool_cell();
                    self.pending_input.acknowledge_steer(steer);
                    self.said(steer);
                } else if let Some(checks) = text
                    .strip_prefix(runtime::COMPLETION_RECEIPT_LEAD)
                    .filter(|_| level == SystemLevel::Info)
                {
                    self.close_segment();
                    let commands = checks
                        .split(runtime::COMPLETION_RECEIPT_SEPARATOR)
                        .map(str::trim)
                        .filter(|command| !command.is_empty());
                    // The turn's end row includes these checks.
                    self.turn_checks.extend(commands.map(str::to_string));
                } else if level == SystemLevel::Housekeeping {
                    // The session's plumbing, not the work: a word beside the
                    // status line while the turn runs, no transcript row, and
                    // the streaming text is not closed around it (t-3177).
                    // Outside a turn there is no status row and nothing to
                    // say — the wire and the plain frontends still carry it.
                    // The word is the working row's own, so the row is back.
                    self.words_newest = None;
                    if let Some(status) = self.status.as_mut() {
                        status.note_housekeeping(&text);
                    }
                } else {
                    if level == SystemLevel::Error || !matches!(self.segment, Segment::Text(..)) {
                        self.close_segment();
                    }
                    self.note(level, &text);
                }
            }
            RenderBlock::UserNotice { message, .. } => {
                self.words_newest = None;
                self.close_segment();
                let cell = cells::verbatim_cell(&message, width);
                self.history(&cell);
            }
            RenderBlock::Notification {
                title,
                body,
                level,
                road,
                ..
            } => {
                self.words_newest = None;
                self.close_segment();
                let cell = cells::system_cell(
                    level,
                    &super::strings::push_notification_line(road, &body),
                    width,
                );
                self.history(&cell);
                // Outside the window the terminal itself is the notifier; the
                // bytes ride the next frame so they cannot split a row.
                if road == NotificationRoad::Terminal {
                    self.painter.emit_raw(&bell::terminal_notification(&title, &body));
                }
            }
            RenderBlock::Card { card, .. } => {
                self.words_newest = None;
                self.close_segment();
                let cell = cells::verbatim_cell(&card.plain_text(), width);
                self.history(&cell);
            }
            RenderBlock::PermissionPrompt(prompt) => {
                self.words_newest = None;
                self.close_segment();
                self.park(PendingPrompt::Permission(prompt));
            }
            RenderBlock::UserQuestionPrompt(prompt) => {
                self.words_newest = None;
                self.close_segment();
                self.park(PendingPrompt::Question(prompt));
            }
            // 누적 토큰은 화면에 줄을 만들지 않는다 — 세션이 끝나거나 갈릴
            // 때 나가는 usage 요약의 재료다([`super::summary`]).
            RenderBlock::Usage {
                ctx_tokens,
                cumulative,
                ..
            } => {
                self.usage = cumulative;
                self.ctx_tokens = ctx_tokens;
                self.usage_known = true;
            }
            // The model this request goes out on: the footer's model field
            // follows it, with the reason, while it is not the session model.
            RenderBlock::WireModel(wire) => {
                self.wire = super::wire_model::badge(&wire);
            }
            // 유저 셀은 제출 순간 이미 넣었다. 나머지는 라이브 원장의 재료지
            // 트랜스크립트의 재료가 아니다.
            RenderBlock::UserMessage { .. }
            | RenderBlock::Image { .. }
            | RenderBlock::RateLimit(_) => {}
            // How far a compaction's summary has come — the turn's own or a
            // `/compact` — counts on the status row, never in the transcript.
            RenderBlock::CompactionProgress { streamed_chars } => {
                if let Some(status) = self.status.as_mut() {
                    status.note_compaction_progress(streamed_chars);
                }
            }
        }
    }

    /// Content from the model ends the "waiting for the model" note.
    fn note_stream_content(&mut self) {
        if let Some(status) = self.status.as_mut() {
            status.note_stream_content();
        }
    }

    fn open_text(&mut self, id: u64) {
        if matches!(&self.segment, Segment::Text(open, _) if *open == id) {
            return;
        }
        self.close_segment();
        // 답변이 시작하면 앞의 도구 셀은 히스토리로 내려간다 — append-only
        // 이므로 답변 행이 그 앞을 지나가면 순서가 뒤집힌다. 아직 도는 셀은
        // 그대로 둔다(codex 도 활성 칸은 하나지만 도는 exec 을 버리지 않는다).
        self.flush_tool_cell();
        self.segment =
            Segment::Text(id, MarkdownStream::answer(self.width()));
        self.segment_drawn = 0;
    }

    fn open_reasoning(&mut self, id: u64) {
        if matches!(&self.segment, Segment::Reasoning(open, _) if *open == id) {
            return;
        }
        self.close_segment();
        self.flush_tool_cell();
        self.segment = Segment::Reasoning(id, MarkdownStream::reasoning(self.width()));
        self.segment_drawn = 0;
        self.reasoning_started = Some(super::reveal::now());
    }

    fn close_segment(&mut self) {
        self.text_closing = false;
        let held = self.reveal.flush();
        let (tail, reasoning) = match &mut self.segment {
            Segment::None => (Vec::new(), None),
            Segment::Text(_, stream) => {
                if !held.is_empty() {
                    #[cfg(test)]
                    TEST_STREAM_PUSHES.with(|cell| cell.set(cell.get() + 1));
                    stream.push(&held);
                }
                (stream.finish(), None)
            }
            Segment::Reasoning(_, stream) => {
                let tail = stream.finish();
                let headerless = stream.finished_headerless_thinking();
                let transcript = stream.take_reasoning_transcript();
                let tail = if self.thinking_line {
                    // One row says the block happened; Ctrl+T keeps it whole.
                    let took = self
                        .reasoning_started
                        .take()
                        .map(|began| super::reveal::now().saturating_duration_since(began));
                    let about = self.reasoning_about.take();
                    thinking::one_line(about.as_deref(), transcript.as_deref(), took, self.painter.cols() as usize)
                } else if headerless {
                    // A headerless block — Anthropic thinking — commits as a
                    // titled, previewed (or folded) cell; a summary with
                    // codex's own heading keeps codex's cell.
                    thinking::cell(tail)
                } else {
                    tail
                };
                (tail, transcript)
            }
        };
        if matches!(self.segment, Segment::Text(..)) {
            self.say_stream(&tail);
            self.segment = Segment::None;
        self.segment_drawn = 0;
            self.transcript_answer.clear();
            self.passport_gate = PassportGate::default();
                return;
        }
        self.segment = Segment::None;
        self.segment_drawn = 0;
        if let Some(reasoning) = reasoning {
            self.record_reasoning_transcript(reasoning);
        }
        self.history(&tail);
    }

    // ------------------------------------------------------------------
    // 도구 셀 — codex `ExecCell` 의 생애
    // ------------------------------------------------------------------

    /// Whether this announced call may take the viewport's one live cell.
    ///
    /// zo announces a message's whole tool batch before any result arrives
    /// (see [`ToolGroup::accepts`]), and taking the slot from a cell that is
    /// still running closes its calls as failed. That was harmless while a
    /// delegation had no live cell at all; once it had one, a `Read` and an
    /// `Agent` announced together took turns marking each other red — and
    /// four edits announced before a `bash` were committed as
    /// `✘ Failed to apply patch` while their results, all `is_error: false`,
    /// were still on their way (2026-09-07 23:43, t-3063).
    ///
    /// So a running cell is never evicted, whatever was announced. The call
    /// that stays out loses nothing: it waits in [`Ui::unseated`] and is
    /// seated when the cell finishes, or its result lands first as its own
    /// committed cell through the orphan path.
    fn may_take_the_live_slot(&self, request: LiveSlotRequest<'_>) -> bool {
        match request {
            LiveSlotRequest::Quiet(loop_id) => {
                self.tool_cell.is_none()
                    && self
                        .quiet_loop_cell
                        .as_ref()
                        .is_none_or(|cell| cell.loop_id == loop_id)
            }
            LiveSlotRequest::Tool(kind) => self
                .tool_cell
                .as_ref()
                .is_none_or(|cell| self.cell_accepts(cell, kind) || !cell.is_active()),
        }
    }

    fn cell_accepts(&self, cell: &ToolGroup, kind: &ToolKind) -> bool {
        if self.compact_turns() { cell.accepts_turn_call(kind) } else { cell.accepts(kind) }
    }

    /// Seat the calls that waited for the live cell, in announce order, now
    /// that nothing in it is running. A waiting call whose result already
    /// came has left [`Ui::tools`] and is skipped; the first one seated that
    /// the cell does not accept retires the finished cell to history and
    /// opens its own, which is the picture the person expects — the edits
    /// committed as `Edited N files`, the command that followed them live.
    fn seat_waiting_tools(&mut self) {
        while let Some(next) = self.unseated.front() {
            let compact = self.compact_turns();
            if self.tool_cell.as_ref().is_some_and(|cell| cell.is_active()
                && !(compact && cell.accepts_turn_call(&next.kind))) {
                break;
            }
            let Some(mut call) = self.unseated.pop_front() else { break };
            if call.done.is_none() && !self.tools.contains_key(&call.id) { continue; }
            if !compact { call.started = Instant::now(); }
            self.open_tool(call);
        }
    }

    /// 새 호출을 지금 셀에 붙이거나, 못 붙이면 셀을 갈아 끼운다 —
    /// codex `ExecCell::add_call` 이 거짓을 내면 `chatwidget` 이 셀을 새로
    /// 여는 그 흐름이다.
    fn open_tool(&mut self, call: ToolCall) {
        self.had_work_activity = true;
        if let Some(cell) = self.tool_cell.as_mut() {
            let joins = match self.view {
                super::style::ConversationView::Turns => cell.accepts_turn_call(&call.kind),
                super::style::ConversationView::Full => cell.accepts(&call.kind),
            };
            if joins { cell.push(call); return; }
        }
        self.retire_tool_cell();
        self.tool_cell = Some(ToolGroup::new(call));
    }

    /// 결과를 셀에 붙이고, codex 의 `should_flush` 가 참이면 히스토리로 접는다.
    ///
    /// `complete` 가 거짓이면 라우팅 불일치다(codex 도 그 거짓을 "orphan
    /// `exec_end`" 신호로 쓴다) — 남의 셀에 붙이는 대신 그 결과만으로 셀 하나를
    /// 세워 바로 커밋한다.
    fn complete_tool(
        &mut self,
        id: &str,
        outcome: Outcome,
        announced: Option<&PendingTool>,
        result_kind: Option<ToolKind>,
        retried: bool,
    ) {
        if self.compact_turns() {
            if let Some(waiting) = self.unseated.iter_mut().find(|call| call.id == id && call.done.is_none()) {
                waiting.complete(outcome, result_kind, retried);
                self.seat_waiting_tools();
                return;
            }
        }
        if let Some(cell) = self.tool_cell.as_mut().filter(|cell| cell.contains_call(id)) {
            cell.complete_as(id, outcome, result_kind, retried);
        } else {
            if announced.is_none() && self.committed_tool_calls.contains(id) { return; }
            // The open cell is only retired when nothing in it is still
            // running. Retiring an active one calls `mark_failed`, which writes
            // `ok: false, output: "", change: None` into every unfinished call —
            // and that is exactly the shape of the reported defect: a
            // **successful** edit committed as a red bullet with `(no output)`
            // and no `(+N -M)`. A result that could not attach says nothing
            // about the calls that are still waiting for theirs.
            if !self.tool_cell.as_ref().is_some_and(ToolGroup::is_active) {
                self.retire_tool_cell();
            }
            let kind = result_kind.unwrap_or_else(|| orphan_kind(&outcome, announced));
            let mut orphan = ToolGroup::new(ToolCall::new(id.to_string(), kind));
            orphan.complete_as(id, outcome, None, retried);
            self.commit_group(&orphan);
            self.committed_tool_calls.insert(id.to_string());
            self.seat_waiting_tools();
            return;
        }
        // Only an uninterrupted successful read/search needs its finished
        // row to remain mutable for the next announcement.
        let close = self.tool_cell.as_ref().is_some_and(|cell| {
            if self.compact_turns() {
                !cell.is_active() && !cell.can_extend_count()
            } else {
                cell.should_flush()
            }
        });
        if close { self.flush_tool_cell(); }
        self.seat_waiting_tools();
        self.refresh_status_details();
    }

    /// Remove a successful internal-preparation call from the live cell.
    ///
    /// Its transcript entry is recorded before this point, so Ctrl+T retains
    /// the existing detail while ordinary history returns to useful work.
    fn discard_transient_tool(&mut self, id: &str) {
        self.unseated.retain(|call| call.id != id);
        if self.tool_cell.as_mut().is_some_and(|cell| cell.discard(id))
            && self.tool_cell.as_ref().is_some_and(ToolGroup::is_empty)
        {
            self.tool_cell = None;
        }
        self.seat_waiting_tools();
        self.refresh_status_details();
    }

    /// 끝난 셀을 히스토리로 내린다. 아직 도는 셀은 건드리지 않는다 — 활성
    /// 칸에서 계속 살아야 한다.
    fn flush_tool_cell(&mut self) {
        if self.tool_cell.as_ref().is_some_and(ToolGroup::is_active) {
            return;
        }
        self.retire_tool_cell();
    }

    /// 셀을 무조건 내린다. 아직 도는 호출은 codex `ExecCell::mark_failed` 처럼
    /// 실패로 닫는다 — 턴이 끊겼거나, 그 셀에 못 붙는 도구가 자리를 달라고
    /// 왔거나, 턴이 끝났다.
    fn retire_tool_cell(&mut self) {
        let Some(mut cell) = self.tool_cell.take() else {
            return;
        };
        if cell.is_empty() {
            return;
        }
        let interrupted = cell.mark_failed_calls();
        for (id, kind) in interrupted {
            self.turn_tally.note_interrupted(&RetryKey::keys_for_tool_kind(&kind));
            if let Some(pending) = self.tools.remove(&id) {
                self.record_transcript(ReplayItem::ToolCall {
                    name: pending.name,
                    input: pending.detail,
                    output: Some(super::strings::TOOL_CALL_INTERRUPTED.to_string()),
                    is_error: true, outcome: Some(ToolOutcomeKind::Interrupted),
                });
            }
        }
        self.committed_tool_calls
            .extend(cell.call_ids().map(str::to_string));
        self.commit_group(&cell);
    }

    /// Account for announced calls that were never seated and never received a
    /// result before the turn ended or was cancelled.
    fn retire_unseated_tools(&mut self) {
        let queued = std::mem::take(&mut self.unseated);
        for call in queued {
            if self.compact_turns() {
                self.open_tool(call);
                self.retire_tool_cell();
                continue;
            }
            let id = call.id;
            if self.committed_tool_calls.contains(&id) {
                continue;
            }
            if let Some(pending) = self.tools.remove(&id) {
                self.turn_tally
                    .note_interrupted(&RetryKey::keys_for_tool_kind(&pending.kind));
                self.record_transcript(ReplayItem::ToolCall {
                    name: pending.name,
                    input: pending.detail,
                    output: Some(super::strings::TOOL_CALL_INTERRUPTED.to_string()),
                    is_error: true, outcome: Some(ToolOutcomeKind::Interrupted),
                });
            }
        }
        let leftover: Vec<(String, PendingTool)> = self.tools.drain().collect();
        for (id, pending) in leftover {
            if self.committed_tool_calls.contains(&id) {
                continue;
            }
            self.turn_tally
                .note_interrupted(&RetryKey::keys_for_tool_kind(&pending.kind));
            self.record_transcript(ReplayItem::ToolCall {
                name: pending.name,
                input: pending.detail,
                output: Some(super::strings::TOOL_CALL_INTERRUPTED.to_string()),
                is_error: true, outcome: Some(ToolOutcomeKind::Interrupted),
            });
        }
    }

    /// 훅 보고용 관찰 — 블록을 소비하지 않는다.
    fn observe(&self, block: &RenderBlock, session_id: &str, last_assistant: &mut String) {
        self.profile_tool_block(block, session_id);
        let Some(reporter) = self.reporter.as_ref() else {
            return;
        };
        match block {
            RenderBlock::TextDelta { text, .. } => last_assistant.push_str(text),
            RenderBlock::ToolCall {
                tool_call_id,
                name,
                summary,
                preview,
                input_print,
                status,
                ..
            } => {
                if *status != ToolCallStatus::Pending && !self.tools.contains_key(&tool_call_id.0) {
                    // One `PreToolUse` per call the runtime minted: the first
                    // sighting of this id, never a later status of it and
                    // never a repaint. Two Reads of one path are two ids and
                    // two hooks; the seconds a call has been running are the
                    // channel's fact (`publish_working_activity`), not a hook.
                    let activity = super::activity::Activity::from_preview(name, preview);
                    reporter.pre_tool_use(
                        crate::ide::reporter::ToolCallFacts {
                            call_id: &tool_call_id.0,
                            name,
                            file: super::activity::file_of(preview),
                        },
                        activity.hook_input(summary),
                        input_print.as_deref(),
                        &activity.started_card(),
                        session_id,
                    );
                    if crate::ide::reporter::HookReporter::spawns_subagent(name) {
                        reporter.subagent_start(
                            &tool_call_id.0,
                            name,
                            crate::ide::reporter::HookReporter::detail_of(name, summary),
                            session_id,
                        );
                    }
                }
            }
            RenderBlock::ToolResult {
                tool_call_id,
                is_error,
                ..
            } => {
                let pending = self.tools.get(&tool_call_id.0);
                let name = pending.map_or("tool", |call| call.name.as_str());
                let file = pending
                    .map(|call| call.path.as_str())
                    .filter(|path| !path.is_empty());
                reporter.post_tool_use(
                    crate::ide::reporter::ToolCallFacts {
                        call_id: &tool_call_id.0,
                        name,
                        file,
                    },
                    *is_error,
                    session_id,
                );
                if crate::ide::reporter::HookReporter::spawns_subagent(name) {
                    reporter.subagent_stop(
                        &tool_call_id.0,
                        name,
                        "",
                        session_id,
                        &crate::session::subagent_progress::background_tasks_for_session(
                            &self.registry,
                            session_id,
                        ),
                    );
                }
            }
            RenderBlock::PermissionPrompt(prompt) => {
                reporter.prompt(prompt, session_id);
            }
            // A question the person moved back to is not news (t-174220).
            RenderBlock::UserQuestionPrompt(prompt) if prompt.step.as_ref().is_none_or(|step| !step.again) => {
                reporter.question(&prompt.question, session_id);
            }
            _ => {}
        }
    }

    /// 도구 블록이 화면 상태기계에 닿은 **그 순간**의 변종과 라우팅 상태.
    ///
    /// 이 계측은 [`PROFILE_TOOL_RESULTS_ENV`] 가 파일 경로로 주어졌을 때만
    /// 열린다. 특히 결과를 소비하기 전에 찍으므로 `Diff` 가 위에서부터
    /// 사라졌는지, 아니면 TUI 안에서 잃었는지를 한 줄로 가른다.
    fn profile_tool_block(&self, block: &RenderBlock, session_id: &str) {
        match block {
            RenderBlock::ToolCall {
                tool_call_id,
                name,
                status,
                ..
            } => {
                write_tool_profile(format_args!(
                    "session={session_id} block=ToolCall id={} name={name} status={status:?} announced={}",
                    tool_call_id.0,
                    self.tools.contains_key(&tool_call_id.0),
                ));
            }
            RenderBlock::ToolResult {
                tool_call_id,
                is_error,
                body,
                ..
            } => {
                write_tool_profile(format_args!(
                    "session={session_id} block=ToolResult id={} is_error={is_error} body={} announced={}",
                    tool_call_id.0,
                    tool_result_profile(body),
                    self.tools.contains_key(&tool_call_id.0),
                ));
            }
            _ => {}
        }
    }
}

fn write_tool_profile(args: std::fmt::Arguments<'_>) {
    let Some(file) = PROFILE_TOOL_RESULTS
        .get_or_init(|| {
            let path = std::env::var_os(PROFILE_TOOL_RESULTS_ENV)?;
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .ok()
                .map(Mutex::new)
        })
        .as_ref()
    else {
        return;
    };
    let Ok(mut file) = file.lock() else {
        return;
    };
    let _ = writeln!(file, "{args}");
}

fn tool_result_profile(body: &ToolResultBody) -> String {
    match body {
        ToolResultBody::Text { content, truncated } => {
            format!("Text(len={},truncated={truncated})", content.len())
        }
        ToolResultBody::Bash(result) => format!(
            "Bash(exit={},stdout_len={},stderr_len={})",
            result.exit_code,
            result.stdout.len(),
            result.stderr.len()
        ),
        ToolResultBody::Read {
            path,
            content,
            truncated,
            ..
        } => format!(
            "Read(path={path:?},len={},truncated={truncated})",
            content.len()
        ),
        ToolResultBody::Diff(diff) => format!("Diff(hunks={})", diff.hunks.len()),
        ToolResultBody::Listing { entries, truncated } => format!(
            "Listing(entries={},truncated={truncated})",
            entries.len()
        ),
        ToolResultBody::Todos(items) => format!("Todos(items={})", items.len()),
        ToolResultBody::Declined { reason } => format!("Declined(len={})", reason.len()),
        ToolResultBody::NotRun { reason } => format!("NotRun(len={})", reason.len()),
        ToolResultBody::Generic {
            name,
            content,
            truncated,
        } => format!(
            "Generic(name={name:?},len={},truncated={truncated})",
            content.len()
        ),
    }
}

// ============================================================================
// 세션과 화면을 잇는 루프
// ============================================================================

impl App {
    #[allow(clippy::too_many_lines)] // One line per `Ui` field.
    fn new(
        mut session: PlainSession,
        flags: RenderFlags,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let (cols, rows) = crossterm::terminal::size()?;
        #[cfg(unix)]
        runtime::track_terminal_background_groups();
        let (_, cursor_row) = crossterm::cursor::position().unwrap_or((0, 0));
        let color = !crate::render::no_color_env();
        let painter = Painter::new(std::io::stdout(), cols, rows, cursor_row, color);
        let status = session.status();
        let composer_seed = session.composer_history_seed();
        let composer = Composer::for_session(&status.session_id, composer_seed);
        let (model, fast) = fast::display(&status.model);
        let effort = status.effort.unwrap_or("").to_string();
        let effort_tier = Effort::from_token(&effort).and_then(EffortTier::from_effort);
        let agent_completion_pump = session.start_agent_completion_pump();
        let subagent_frame_relay = events::start_subagent_frame_relay(
            events::channel(),
            session.registry(),
            status.session_id.clone(),
        );
        let subagent_watcher =
            SubagentProgressWatcher::start(session.registry(), status.session_id.clone());
        let session_cwd = session.cwd.clone();
        let cwd = view::short_cwd(&session_cwd.to_string_lossy());
        let footer_location = session_location(&session_cwd, &cwd);
        let route_fact = session.route_fact_receiver();
        let active_effort = session.active_effort_receiver();
        let PageSearches { file_search, file_search_rx, mention_rerank, mention_rerank_rx } = page_searches(&session_cwd);
        let status_line = super::status_line::StatusLine::configured(&session_cwd);
        Ok(Self {
            ui: Ui {
                flags,
                painter,
                paint_probe: None,
                composer,
                pending_input: PendingInputs::default(),
                segment: Segment::None,
                segment_drawn: 0,
                reveal: super::reveal::Reveal::new(Instant::now()),
                text_closing: false,
                tools: HashMap::new(),
                unseated: VecDeque::new(),
                committed_tool_calls: HashSet::new(),
                tool_cell: None,
                quiet_loop_cell: None,
                quiet_candidate: None,
                had_work_activity: false,
                context_window: ModelWindow::default(),
                turn_agent_count: 0,
                turn_tally: TurnTally::default(),
                displayed_mode_notice: None,
                turn_checks: Vec::new(),
                end_rows: Vec::new(),
                history_tail: HistoryTail::Other,
                deferred: Vec::new(),
                pending_history: Vec::new(),
                passport_gate: PassportGate::default(),
                status: None,
                subagent_progress: Vec::new(),
                subagent_wave: SubagentWave::default(),
                published_activity: PublishedActivity::Never,
                reasoning_scan: None,
                route_fact: None,
                active_effort: None,
                parked: None,
                turn_prompt_guard: TurnPromptGuard::Active,
                moving_keys: None,
                question_aside: None,
                recent_models: Vec::new(),
                helper_model: session.helper_model(),
                advisor_model: session.advisor_model(),
                selection_scope: session.selection_scope,
                helpers_available: session.helpers_available(),
                start: None,
                view: super::style::current().view,
                thinking_line: super::style::current().thinking_line,
                thinking_said: String::new(),
                thinking_row: thinking::HeldRow::default(),
                words_newest: None,
                reasoning_started: None,
                reasoning_about: None,
                start_notes: Vec::new(),
            session_scan: None,
            session_scan_cancel: std::sync::Arc::default(),
            session_page: 0,
                theme_redraw: None,
                said_while_redraw_waits: Vec::new(),
                overlay: None,
                warnings: warnings::Retained::default(),
                transcript_items: Arc::default(),
                transcript_answer: String::new(),
                transcript_reasoning: None,
                transcript_bytes: 0,
                transcript_evict_cursor: 0,
                redraw_takes_the_record: false,
                last_answer: String::new(),
                popup_selected: 0,
                mentions: Mentions::default(),
                skill_catalog: None,
                callables: None,
                status_line,
                file_search,
                mention_rerank,
                reporter: HookReporter::from_env(),
                model,
                fast,
                wire: None,
                login_note: None,
                login_note_for: None,
                effort,
                effort_tier,
                osc_guard: OscReplyGuard::for_palette_queries(cfg!(unix)),
                ctx_tokens: 0,
                permission_mode: session.permission_mode,
                named_permission_mode: session.named_permission_mode,
                permission_cell: Some(session.permission_cell()),
                cwd,
                session_cwd,
                settings_path: crate::preferences::preferences_path(),
                footer_location,
                startup_quit_grace_until: Some(Instant::now() + STARTUP_QUIT_GRACE),
                session_id: status.session_id.clone(),
                transcript_source: Some(session.handle.path.clone()),
                session_opening: None,
                registry: session.registry(),
                background_shells: session.background_shells(),
                tasks: session.tasks(),
                goal: status.goal,
                autonomous: status.autonomous,
                loops: status.loops,
                last_interrupt: None,
                usage: TokenUsage::default(),
                usage_known: false,
                exit: None,
            },
            session: Some(session),
            agent_completion_pump,
            subagent_frame_relay,
            subagent_watcher,
            route_fact,
            active_effort,
            close_requested: None,
            file_search_rx,
            mention_rerank_rx,
            asked: None,
            opening: None,
            signals: TerminationSignals::install(),
        })
    }

    /// 턴 밖에서만 부른다 — 턴이 도는 동안에는 세션이 다른 task 에 있다.
    fn session(&self) -> &PlainSession {
        self.session
            .as_ref()
            .expect("the session is only away while a turn runs")
    }

    fn session_mut(&mut self) -> &mut PlainSession {
        self.session
            .as_mut()
            .expect("the session is only away while a turn runs")
    }

    /// Idle Alt+A performs one explicit on-demand scan. It is never called by
    /// paint or frame ticks, and the filesystem work stays off the async core
    /// that drives terminal input.
    fn open_agents(&mut self) {
        let progress = self.scanned_agents();
        self.ui.open_agents(progress);
    }

    /// The window's click on a run list row while idle (t-167212), read
    /// against the same on-demand scan as Alt+A.
    fn open_run(&mut self, id: &str) {
        let progress = self.scanned_agents();
        self.ui.open_run(progress, id);
    }

    fn scanned_agents(&self) -> Vec<SubagentProgress> {
        let session_id = self.ui.session_id.clone();
        let registry = std::sync::Arc::clone(&self.ui.registry);
        tokio::task::block_in_place(|| crate::session::subagent_progress::snapshot_for_session(&registry, &session_id))
    }

    async fn run_initial_prompt(&mut self, events: &mut TerminalEvents) {
        if let Some(prompt) = self.session_mut().take_initial_prompt() {
            // The request given on the command line is the person's first
            // words, said on screen as a typed one is. It went to the model
            // unsaid: the screen showed the working row over nothing while
            // the model was awaited, and the transcript opened on an answer
            // to a request it did not hold (zo 1.1.142 and 1.1.143).
            self.ui.user_cell(prompt.trim());
            let submission = Submission { text: prompt, image_paths: Vec::new() };
            Box::pin(self.run_turn_chain(Work::Turn(submission), events, None)).await;
        }
    }

    /// 끝까지 돈다. 종료 요약은 화면을 놓은 뒤 [`run`] 이 찍는다 — raw 모드가
    /// 풀린 다음이라야 `println!` 이 codex 와 같은 바이트를 낸다.
    /// 마지막 값은 이번 실행에서 완성된 마지막 어시스턴트 답변이다 —
    /// `--last-message` 가 쓰는 것.
    #[allow(clippy::too_many_lines)] // 한 화면 이벤트 select! 루프가 한 자리에.
    async fn drive(
        mut self,
    ) -> Result<(ExitReason, Option<SessionSummary>, String), Box<dyn std::error::Error>> {
        self.boot();
        let mut events = TerminalEvents::new();
        let mut ticker = tokio::time::interval(FRAME_TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // 유휴의 터미널 살핌은 타이머가 아니라 박동을 기다린다 — 돌고 있는 것이
        // 없으면 [`IDLE_TEND`] 뒤에 한 번, 있으면 초당 한 번.
        let mut pulse = Pulse::new();

        Box::pin(self.run_initial_prompt(&mut events)).await;
        let reason = loop {
            if let Some(reason) = self.ui.exit.take()
                .or_else(|| self.ui.painter.failed().then_some(ExitReason::OutputClosed)) {
                break reason;
            }
            // 깨어날 때마다 터미널의 크기와 전경을 살핀다 — 턴이 끝난 자리에서도
            // 같은 길이라, 도구가 전경 그룹을 가로채고 간 뒤에도 다음 키를
            // 기다리는 유휴 루프가 터미널을 되찾은 채로 든다.
            if self.ui.tend_terminal() {
                self.ui.draw();
            }
            self.ui.show_runtime_notices();
            // A shell the last turn left running that ended since, with no
            // turn after it to say so: the window holds that turn's end for
            // it (t-158340). The pulse wakes this loop a beat after it ends.
            if let Some(channel) = crate::ide::events::channel() {
                channel.shells_left(self.ui.background_shells.load());
            }
            let next_wakeup = self.session().next_autonomy_wakeup();
            // A background shell's row says how long it has run and goes once
            // it ends: while one runs the loop wakes at each second's turn,
            // and draws once more on the wake after the last has ended
            // (t-165470).
            let shells_ran = self.ui.background_shells.load() > 0;
            let rest = self.ui.idle_tend();
            tokio::select! {
                biased;
                event = events.next() => match event {
                    Some(Ok(event)) => {
                        match self.ui.idle_event(&event) {
                            KeyOutcome::Submitted(line) => {
                                if let Some(work) = self.submit(&line) {
                                    // Heap-pinned: the chain grew past clippy's large-future line when the
                                    // turn loop learned a fourth command (t-2513), and a turn's future
                                    // carries a screen's worth of state anyway.
                                    Box::pin(self.run_turn_chain(work, &mut events, None)).await;
                                }
                            }
                            KeyOutcome::Chosen(setup) => self.apply_setup(&setup),
                            KeyOutcome::Permission(mode) => self.apply_permission_mode(mode),
                            KeyOutcome::Resumed(id) => self.resume_session(&id),
                            KeyOutcome::OpenAgents => self.open_agents(),
                            KeyOutcome::Recovery(session, action) => self.apply_recovery_key(&session, &action),
                            KeyOutcome::ReviewChanges(index) => self.open_recorded_changes(Some(index)),
                            KeyOutcome::CancelOpening => self.cancel_opening(),
                            KeyOutcome::TurnView => self.turn_view(),
                            KeyOutcome::Redraw => self.ui.painter.invalidate(),
                            KeyOutcome::StepEffort(delta) => {
                                if let Some(effort) = self.ui.next_effort(delta) {
                                    self.apply_effort(effort);
                                }
                            }
                            KeyOutcome::Nothing => {}
                        }
                        self.after_idle_event(&mut events).await;
                        self.ui.draw();
                    }
                    Some(Err(_)) | None => break ExitReason::UserExit,
                },
                () = TerminationSignals::delivered(&mut self.signals) => break ExitReason::UserExit,
                event = next_opening(&mut self.opening) => self.on_opening_event(event),
                result = next_session_scan(&mut self.ui.session_scan) => self.ui.on_session_scan(result),
                Some(result) = self.file_search_rx.recv() => {
                    self.ui.on_file_search_result(result);
                    self.ui.draw();
                }
                Some(answer) = self.mention_rerank_rx.recv() => {
                    self.ui.on_mention_rerank(&answer);
                    self.ui.draw();
                }
                progress = self.subagent_watcher.changed() => {
                    if let Some(progress) = progress {
                        self.ui.set_subagent_progress(progress);
                        self.ui.draw();
                    }
                }
                followup = recv_agent_followup(&mut self.agent_completion_pump), if self.opening.is_none() => {
                    let prompt = Submission {
                        text: followup.text.clone(),
                        image_paths: Vec::new(),
                    };
                    Box::pin(self.run_turn_chain(Work::Turn(prompt), &mut events, Some(followup))).await;
                    self.drive_autonomy(&mut events).await;
                    self.ui.draw();
                },
                () = wait_for_wakeup(next_wakeup) => {
                    self.drive_autonomy(&mut events).await;
                    self.ui.draw();
                },
                command = crate::ide::events::next_command(crate::ide::events::channel()), if self.opening.is_none() => match command {
                    Command::ConversationAction { ticket, expected_session, action } => {
                        self.apply_conversation_action(ticket, &expected_session, &action);
                    }
                    Command::AccountSwitch { label } => {
                        let notice = crate::status_format::account_switch_notice(&label);
                        self.ui.status = Some(Status::notice(notice));
                        self.ui.draw();
                        // Keep the already-painted row for this idle beat, but
                        // do not make later resize/timer frames print it again.
                        self.ui.status = None;
                    }
                    // The window's mail notice opens the next turn (t-75726).
                    // It does not pass through the composer, so whatever the
                    // person was typing there is still there when it ends.
                    Command::Notice { text } => {
                        if let Some(session) = self.session.as_mut() {
                            session.mark_notice_turn();
                        }
                        let prompt = Submission {
                            text,
                            image_paths: Vec::new(),
                        };
                        Box::pin(self.run_turn_chain(Work::Turn(prompt), &mut events, None)).await;
                        self.drive_autonomy(&mut events).await;
                        self.ui.draw();
                    }
                    Command::Steer { text } => {
                        let prompt = Submission {
                            text,
                            image_paths: Vec::new(),
                        };
                        Box::pin(self.run_turn_chain(Work::Turn(prompt), &mut events, None)).await;
                        self.drive_autonomy(&mut events).await;
                        self.ui.draw();
                    }
                    Command::OpenRun { id } => {
                        self.open_run(&id);
                        self.ui.draw();
                    }
                    _ => {}
                },
                // 움직일 것이 있을 때만 틱이 그린다([`Ui::animating`]). 유휴에는
                // 이 팔이 아예 꺼져 루프가 다음 키·리사이즈까지 잠들고, 프레임은
                // 한 장도 나가지 않는다. 애니메이션이 다시 뜨면 `interval` 은
                // 지나간 마감을 즉시 한 번 돌려주고 그 뒤로 다시 32ms 케이던스를
                // 잡으므로(`MissedTickBehavior::Delay`), 도는 동안의 프레임 간격과
                // 바이트는 그대로다.
                _ = ticker.tick(), if self.ui.animating() => self.ui.draw(),
                // 유휴에는 프레임이 없으니 리사이즈 신호가 빠지면 아무도 모른다 —
                // 돌고 있는 것이 있으면 초당 한 번, 없으면 [`IDLE_TEND`] 마다 pty 에
                // 직접 묻는다([`Ui::reconcile_size`]). 이 팔의 몸은 비어 있다: 깨어난
                // 반복의 머리가 [`Ui::tend_terminal`] 을 부른다.
                () = pulse.next(Some(rest)) => {
                    if shells_ran || self.ui.background_shells.load() > 0 || !self.ui.subagent_progress.is_empty() {
                        self.ui.draw();
                    }
                }
            }
        };

        // 정리 future 는 화면 상태를 통째로 안고 가므로 힙에 둔다.
        // `finish` 가 self 를 가져가므로 답은 그 **전에** 꺼낸다.
        let last_answer = std::mem::take(&mut self.ui.last_answer);
        let failure = if reason == ExitReason::OutputClosed || self.ui.painter.failed() { None } else { self.session().invocation_failure().map(str::to_string) };
        let summary = Box::pin(self.finish(reason)).await;
        if let Some(failure) = failure { return Err(failure.into()); }
        Ok((reason, summary, last_answer))
    }

    /// A teammate's whole life (t-2513 §2.2): the brief's turn, then idle for
    /// the parent's next words, each answered into its own `result-<n>.json`,
    /// until the pane is ended — by the parent (`teammate.close`), by the
    /// parent's channel going away past the grace, by the idle budget, or by
    /// a person at this keyboard.
    ///
    /// `turn` rather than `run_turn_chain`: a chain exists to start what a
    /// person queued while the last turn ran, and to fold in a background
    /// helper's completion. A teammate has neither — it cannot spawn, and
    /// nobody is queueing at its keyboard; its queue is the parent's channel.
    async fn drive_teammate(
        mut self,
        prompt: String,
        banner: String,
        lifecycle: crate::teammate::Lifecycle,
    ) -> Result<(Option<SessionSummary>, TeammateLife), Box<dyn std::error::Error>> {
        use crate::teammate::{close_reason_from, result_for_turn, write_closing};
        use runtime::subagent_panes::CloseReason;

        self.boot();
        // Who sent this, said before the prompt is echoed: a person who opens
        // this pane by hand has to be able to tell it from a session they
        // started themselves.
        self.ui.note(SystemLevel::Info, &banner);
        let mut events = TerminalEvents::new();
        let transcript = self.session().handle.path.clone();
        // Without it the parent reads this pane as "0 tool uses · no new
        // output" for as long as it works (t-11354); it says less, never
        // something false, when the write fails.
        if let Err(error) = crate::teammate::publish_transcript(&lifecycle.directory, &transcript) {
            self.ui.note(
                SystemLevel::Warn,
                &format!("could not tell the parent where this pane's transcript is: {error}"),
            );
        }
        // The note a parent leaves when it gives up its split
        // (`SPLIT_GIVEN_UP_FILE`, t-19898), looked for once more right before
        // the first model request: a child that read its brief a moment before
        // the parent gave up is the one the look at launch cannot catch. Nothing
        // has been asked of a model and nobody waits for an answer, so it says
        // why and leaves.
        if runtime::subagent_panes::split_given_up(&lifecycle.directory) {
            self.ui.note(SystemLevel::Info, super::strings::TEAMMATE_SPLIT_GIVEN_UP);
            self.ui.draw();
            lifecycle.retire_channel();
            let summary = Box::pin(self.finish(ExitReason::UserExit)).await;
            return Ok((
                summary,
                TeammateLife {
                    reason: CloseReason::ParentLost,
                    turns: 0,
                },
            ));
        }
        let mut turn = lifecycle.first_turn;
        let mut answered = 0_u32;
        let mut prior_output_tokens = 0_u64;
        let mut next_prompt = Some(prompt);
        let reason = loop {
            if let Some(prompt) = next_prompt.take() {
                // Both futures hold a screen's worth of state; on the heap,
                // like every other turn future in this file.
                let report =
                    Box::pin(self.teammate_turn(prompt, &mut events, &mut prior_output_tokens)).await;
                // The one write that must happen. A child that answered and
                // could not say so leaves its parent waiting out the whole
                // budget for work already done.
                result_for_turn(&lifecycle.agent_id, turn, &report, &transcript)
                    .write_turn(&lifecycle.directory, turn)
                    .map_err(|error| format!("could not write the teammate's result: {error}"))?;
                answered += 1;
                if self.session.is_none() {
                    // The turn task panicked; there is no session to run the
                    // next turn on. Leave the way a person would.
                    break CloseReason::UserExit;
                }
            }
            if let Some(word) = self.close_requested.take() {
                break close_reason_from(&word);
            }
            if self.ui.exit.take().is_some() {
                break CloseReason::UserExit;
            }
            self.ui.note(SystemLevel::Info, super::strings::TEAMMATE_IDLE);
            self.ui.draw();
            match Box::pin(self.await_parent(&lifecycle, &mut events)).await {
                IdleOutcome::NextTurn(text) => {
                    turn += 1;
                    self.ui.note(SystemLevel::Info, &super::strings::teammate_next_turn(turn));
                    next_prompt = Some(text);
                }
                IdleOutcome::Notice(text) => {
                    turn += 1;
                    self.ui.note(SystemLevel::Info, &super::strings::teammate_next_turn(turn));
                    if let Some(session) = self.session.as_mut() {
                        session.mark_notice_turn();
                    }
                    next_prompt = Some(text);
                }
                IdleOutcome::Close(reason) => break reason,
            }
        };
        self.ui.note(SystemLevel::Info, super::strings::teammate_closing_reason(reason));
        self.ui.note(SystemLevel::Success, super::strings::TEAMMATE_CLOSING);
        self.ui.draw();
        // Said LAST, after every per-turn result: the parent's watcher reads
        // it as "no more answers are coming" (`PaneOutcome::Closed`).
        write_closing(&lifecycle, reason, answered)
            .map_err(|error| format!("could not write the teammate's closing document: {error}"))?;
        lifecycle.retire_channel();
        let summary = Box::pin(self.finish(ExitReason::UserExit)).await;
        Ok((
            summary,
            TeammateLife {
                reason,
                turns: answered,
            },
        ))
    }

    /// One teammate turn, reported for its `result-<n>.json`.
    async fn teammate_turn(
        &mut self,
        prompt: String,
        events: &mut TerminalEvents,
        prior_output_tokens: &mut u64,
    ) -> crate::teammate::TurnReport {
        let submission = Submission {
            text: prompt,
            image_paths: Vec::new(),
        };
        let completion = match self.submit(&submission) {
            Some(Work::Turn(prompt)) => Box::pin(self.turn(&prompt, events, None, None)).await,
            Some(Work::Compact(focus)) => Box::pin(self.compaction(focus, events)).await,
            // An empty brief cannot become a turn. The parent gets the same
            // sentence the screen does rather than an empty answer.
            None => TurnOutcome {
                summary: None,
                error: Some("the brief carried no prompt".to_string()),
                permission_blocked: false,
                question_blocked: false,
                cancelled: false,
            },
        };
        // The session's usage counter is cumulative; each result reports its
        // own turn's spend, as an inline child's completion does.
        let total_output_tokens = u64::from(self.ui.usage.output_tokens);
        let output_tokens = total_output_tokens.saturating_sub(*prior_output_tokens);
        *prior_output_tokens = total_output_tokens;
        crate::teammate::TurnReport {
            answer: std::mem::take(&mut self.ui.last_answer),
            cancelled: completion.cancelled,
            error: completion.error,
            output_tokens,
            tool_calls: self.ui.committed_tool_calls.len() as u64,
        }
    }

    /// Wait, idle, for whatever ends the wait: the parent's next words, the
    /// parent's `teammate.close`, the parent's channel gone past the grace,
    /// the idle budget, or a person leaving.
    ///
    /// Nothing runs here, so nothing is cancelled; a person's typed line is
    /// answered with a note rather than a turn — the parent drives this pane,
    /// and a locally opened turn would write a result nobody is waiting on
    /// under a number the parent counts differently.
    async fn await_parent(
        &mut self,
        lifecycle: &crate::teammate::Lifecycle,
        events: &mut TerminalEvents,
    ) -> IdleOutcome {
        use crate::teammate::{IdleClock, ParentWatch};
        use runtime::subagent_panes::CloseReason;

        let idle = IdleClock::start(lifecycle.idle_budget);
        let mut watch = ParentWatch::new(lifecycle.limits.parent_liveness_grace);
        let mut liveness = tokio::time::interval(lifecycle.limits.parent_liveness_poll);
        liveness.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // The first tick of an interval is immediate; the parent was there a
        // moment ago, so the first look waits a whole period.
        liveness.tick().await;
        // 부모를 기다리는 동안의 터미널 살핌도 박동에 건다: 이 판에는 돌고 있는
        // 것이 없으니 [`IDLE_TEND`] 마다 한 번이다.
        let mut pulse = Pulse::new();
        let idle_deadline = tokio::time::Instant::from_std(idle.deadline());
        loop {
            tokio::select! {
                biased;
                event = events.next() => match event {
                    Some(Ok(event)) => {
                        if let KeyOutcome::Submitted(_) = self.ui.idle_event(&event) {
                            self.ui.note(SystemLevel::Info, super::strings::TEAMMATE_PARENT_DRIVES);
                        }
                        if self.ui.exit.take().is_some() {
                            return IdleOutcome::Close(CloseReason::UserExit);
                        }
                        self.ui.draw();
                    }
                    // The terminal is gone: the pane was closed under us.
                    Some(Err(_)) | None => return IdleOutcome::Close(CloseReason::UserExit),
                },
                () = TerminationSignals::delivered(&mut self.signals) => {
                    return IdleOutcome::Close(CloseReason::UserExit);
                }
                Some(result) = self.file_search_rx.recv() => {
                    self.ui.on_file_search_result(result);
                    self.ui.draw();
                }
                Some(answer) = self.mention_rerank_rx.recv() => {
                    self.ui.on_mention_rerank(&answer);
                    self.ui.draw();
                }
                progress = self.subagent_watcher.changed() => {
                    if let Some(progress) = progress {
                        self.ui.set_subagent_progress(progress);
                        self.ui.draw();
                    }
                }
                command = crate::ide::events::next_command(crate::ide::events::channel()) => match command {
                    Command::Steer { text } => return IdleOutcome::NextTurn(text),
                    Command::Notice { text } => return IdleOutcome::Notice(text),
                    Command::Close { reason } => {
                        let reason = crate::teammate::close_reason_from(&reason);
                        if !reason.keeps_standing(crate::teammate::person_touched()) {
                            return IdleOutcome::Close(reason);
                        }
                        // Released with its answer in hand, but a person has
                        // their hands on this pane: it stays for them.
                        self.ui.note(SystemLevel::Info, super::strings::TEAMMATE_KEPT_FOR_PERSON);
                        self.ui.draw();
                    }
                    // Nothing is running; a Stop that arrives now is late.
                    Command::CancelTurn { .. } => {}
                    Command::OpenRun { id } => {
                        self.open_run(&id);
                        self.ui.draw();
                    }
                    Command::ConversationAction { ticket, .. } => crate::ide::events::refuse_conversation_action(ticket),
                    Command::AccountSwitch { label } => {
                        self.ui.note(
                            SystemLevel::Info,
                            &crate::status_format::account_switch_notice(&label),
                        );
                        self.ui.draw();
                    }
                },
                _ = liveness.tick() => {
                    if let Some(discovery) = lifecycle.parent_channel.clone() {
                        // A dead parent costs the connect timeout; off the
                        // frame loop so the screen stays live.
                        let timeout = lifecycle.limits.channel_timeout;
                        let alive = tokio::task::spawn_blocking(move || ParentWatch::probe(&discovery, timeout))
                            .await
                            .unwrap_or(true);
                        if watch.observe(alive, Instant::now()) {
                            return IdleOutcome::Close(CloseReason::ParentLost);
                        }
                    }
                }
                () = tokio::time::sleep_until(idle_deadline) => {
                    return IdleOutcome::Close(CloseReason::IdleBudget);
                }
                () = pulse.next(Some(IDLE_TEND)) => if self.ui.tend_terminal() { self.ui.draw(); },
            }
        }
    }

    /// Open the start page or restore the session header and transcript.
    fn boot(&mut self) {
        self.session().fire_session_start();
        self.announce_session();
        self.ui.painter.set_height(5);
        // An empty conversation opens on its page; one that brings its first
        // prompt, or its history, opens on the head row as before.
        let empty = !self.session().resumed() && !self.session().has_initial_prompt();
        if empty && super::style::current().start_page {
            self.ui.open_start_page();
        } else {
            self.session_card();
        }
        if self.session().resumed() {
            self.replay_history();
        }
        // A person watches this session, so the notice of "always allow"
        // rules narrowed — here or in a run nobody watched — is said now, once
        // (t-105662).
        if let Some(text) = runtime::take_allow_always_narrow_notice(&self.session().cwd) {
            crate::runtime_support::push_startup_warning(text);
        }
        // … and so is the word that "always allow" given here last time
        // lasted that session only, for a person whose settings use the
        // ordered `rules` (153).
        if let Some(text) = runtime::take_allow_always_session_only_notice(
            &runtime::default_config_home(),
            &self.session().cwd,
        ) {
            crate::runtime_support::push_startup_warning(text);
        }
        // What the runtime build found wrong in the settings — a permission
        // rule that names no zo tool (t-81312) — is a startup warning.
        for text in crate::runtime_support::drain_startup_warnings() {
            if self.ui.start.is_some() {
                self.ui.hold_start_note(SystemLevel::Warn, &text);
            } else {
                self.ui.note(SystemLevel::Warn, &text);
            }
        }
        // What was said until now was said at startup (codex
        // `StartupWarningsCell`); the viewer names the rest by their level.
        self.ui.warnings.start();
        self.ui.paint();
    }

    /// 지금 이 판이 쥔 대화를 IDE 에 말한다 — `SessionStart` 봉투 하나, 그
    /// 대화 자신의 id·트랜스크립트·폴더·모델로(t-56480). 대화를 판에 앉히는
    /// 길은 전부 이것을 지난다: 부팅, `/resume`, `/new`·`/clear`. IDE 는 판의
    /// 대화를 이 봉투로만 알기 때문에, 조용히 갈아 끼운 길에서는 창이 마지막으로
    /// 들은 대화를 쥔 채 판 기록에 적었고, 창이 다시 뜨면 그 대화를 이 판에
    /// 되살렸다(2026-10-15: zo 판에서 `/resume` 한 뒤 창 재시작이 그 전 대화를
    /// 데려왔다). source 는 사용자 훅(`fire_session_start`)과 같은 규칙이다.
    fn announce_session(&self) {
        let session = self.session();
        if let Some(channel) = events::channel() {
            channel.enable_conversation_controls();
            channel.set_session_id(&session.handle.id);
        }
        if let Some(reporter) = self.ui.reporter.as_ref() {
            reporter.session_start(
                if session.resumed() { "resume" } else { "startup" },
                &session.handle.id,
                &session.handle.path.to_string_lossy(),
                &session.cwd.to_string_lossy(),
                &session.model,
                session.launch_limits().as_ref(),
            );
        }
    }

    /// `ctrl+o`: draw the conversation in its other view — compact rows, or a
    /// row a step. The scrollback cannot be rewritten, so the screen is
    /// cleared and the session's saved turns are drawn again, as a restore
    /// draws them; nothing of the session itself changes.
    fn turn_view(&mut self) {
        self.ui.view = self.ui.view.other();
        let word = super::strings::conversation_view_note(self.ui.view);
        if self.ui.start.is_some() {
            // An empty conversation has nothing to redraw; the page stays.
            self.ui.hold_start_note(SystemLevel::Info, &word);
            return;
        }
        self.ui.flush_history();
        self.ui.painter.clear_terminal();
        self.draw_saved_turns_again();
        self.ui.note(SystemLevel::Info, &word);
    }

    /// A theme chosen over the one the conversation was drawn in
    /// ([`Ui::choose_theme`]): the rows written keep the colours they were
    /// drawn in and the scrollback cannot be rewritten, so the screen is
    /// cleared and the session's saved turns are drawn again in the new
    /// theme, as `ctrl+o` draws them in the other view, with the line that
    /// says the theme under them. An empty conversation has drawn nothing in
    /// the old one. The idle loop asks after every event it handles, and a
    /// turn or `/compact` asks as it ends, whatever started it — a prompt on
    /// the command line, a background command's completion, `/loop`, the
    /// window (t-166830) — so a theme chosen during it is drawn once it has
    /// ended. A view turned during a turn ([`Ui::turn_view_during_turn`]) is
    /// drawn again the same way. What was said while it waited is said again
    /// under that line, in the order it was said
    /// ([`Ui::said_while_redraw_waits`]).
    fn redraw_in_chosen_theme(&mut self) {
        let Some((level, text)) = self.ui.theme_redraw.take() else {
            return;
        };
        let said = std::mem::take(&mut self.ui.said_while_redraw_waits);
        if self.ui.start.is_some() {
            return;
        }
        self.ui.flush_history();
        self.ui.painter.clear_terminal();
        self.draw_saved_turns_again();
        self.ui.note(level, &text);
        for (level, text) in said {
            self.ui.note(level, &text);
        }
    }

    /// The session card and the saved turns drawn again on a cleared screen,
    /// for [`Self::turn_view`] and [`Self::redraw_in_chosen_theme`]. The
    /// Ctrl+T record stays as it was (t-167039): the saved turns hold no
    /// thinking, so the record a replay rebuilds had lost every thought, and
    /// the session is the same one. The first redraw after `/rewind turn`
    /// keeps the record the replay rebuilds instead
    /// ([`Ui::redraw_takes_the_record`]): the one before held the turns the
    /// rewind took out.
    fn draw_saved_turns_again(&mut self) {
        let record = std::mem::take(&mut self.ui.transcript_items);
        let (bytes, evict_cursor) = (self.ui.transcript_bytes, self.ui.transcript_evict_cursor);
        self.ui.forget_drawn();
        self.session_card();
        self.replay_history();
        if std::mem::take(&mut self.ui.redraw_takes_the_record) {
            return;
        }
        self.ui.transcript_items = record;
        self.ui.transcript_bytes = bytes;
        self.ui.transcript_evict_cursor = evict_cursor;
    }

    /// codex 의 세션 정보 셀 — 부팅 카드다. 새로 열 때도, `/resume` 이 세션을
    /// 갈아 끼울 때도 같은 자리에 선다: codex
    /// `app/session_lifecycle.rs::resume_target_session` 은 재개 스레드를
    /// `ThreadAttachPresentation::SessionLineage` 로 붙이고, 그 길이
    /// `handle_thread_session` → `on_session_configured_with_display…` 의
    /// `SessionConfiguredDisplay::Normal` 갈래라 `new_session_info` 로 만든
    /// 헤더 상자를 히스토리에 **다시** 커밋한 뒤 턴을 재생한다.
    fn session_card(&mut self) {
        // A card is the start page's end: whoever commits one has left the
        // empty conversation, and takes what was said on the page with it.
        let notes = self.ui.close_start_page();
        let card = self.ui.session_card_lines();
        self.ui.history(&card);
        self.ui.history(&notes);
    }

    /// 재개한 세션의 이전 대화를 히스토리에 다시 그린다 — codex
    /// `chatwidget/replay.rs::replay_thread_turns`("Replay a subset of initial
    /// events into the UI to seed the transcript when resuming an existing
    /// session").
    ///
    /// 원본의 규율 둘을 그대로 지킨다.
    ///
    /// - **재생은 라이브와 같은 경로를 탄다.** codex 의 `replay_thread_item` 은
    ///   `handle_thread_item` 으로 들어가고, 거기서 유저 셀·답변 셀·도구 셀은
    ///   실시간 사건과 **같은 핸들러**(`on_committed_user_message` ·
    ///   `on_agent_message_item_completed` · `handle_command_execution_started_now`
    ///   + `…_completed_now`)가 만든다. 그래서 재생 셀과 실시간 셀의 바이트가
    ///     같다. 우리도 [`ReplayItem`] 을 `RenderBlock` 으로 되돌려
    ///     [`Ui::block`] 에 먹인다 — 셀 조립부는 한 벌뿐이다.
    /// - **안전한 항목만 재생한다.** 원본이 "only safe-to-replay items are
    ///   rendered to avoid triggering side effects" 라 적는 자리이고,
    ///   `PlainSession::replay_items` 가 이미 System·thinking 을 빼고
    ///   `ToolResult` 를 그 호출에 붙여 준다.
    ///
    /// 도구 미리보기·결과 본문은 라이브 스트림과 **같은 함수**로 만든다
    /// (`preview_tool_input` → `preview_summary`, `format_tool_result_from_raw`)
    /// — 파서가 `RenderBlock::ToolCall`/`ToolResult` 를 만들 때 부르는 그것이다
    /// (`message_stream/anthropic/parser.rs`, `conversation/streaming_turn.rs`).
    fn replay_history(&mut self) {
        // The turns this screen saw end are cut apart, so each is closed by
        // the row it ended on; a session opened from disk has none to say.
        let cuts: Vec<ReplayCut> = self.ui.end_rows.iter().map(|row| row.cut).collect();
        let (pages, earlier) = self.session().recent_replay_pages(&cuts);
        if earlier { self.ui.note(SystemLevel::Info, "Recent conversation · Ctrl+T or /find opens the full saved history"); }
        // The conversation actions follow only what no end row closed.
        let mut open = false;
        for (items, cut) in pages {
            self.ui.replay(items);
            open = cut.is_none();
            if let Some(index) = cut {
                self.ui.redraw_end_row(index);
            }
        }
        if open {
            self.ui.history(&shortcuts::conversation_actions(self.ui.width()));
        }
    }

    fn execute_conversation_action(&mut self, expected_session: &str, action: &zerocode_core::conversation_control::Action) -> Result<serde_json::Value, String> {
        let result = if self.ui.pending_input.recovery_is_busy() {
            Err("conversation-busy".to_string())
        } else {
            self.session_mut().conversation_action(expected_session, action)
        };
        result.map(|outcome| {
            let response = outcome.response;
            if let Some(path) = outcome.fork {
                self.resume_session(&path.to_string_lossy());

            } else if outcome.replay {
                self.ui.flush_history();
                self.ui.painter.clear_terminal();
                self.ui.reset_conversation();
                self.resync_model_display();
                self.sync_goal_display();
                self.session_card();
                self.replay_history();
                if let Some(channel) = events::channel() {
                    channel.set_history(&self.session().replay_items());
                }
            }
            response
        })
    }

    fn apply_conversation_action(&mut self, ticket: u64, expected_session: &str, action: &zerocode_core::conversation_control::Action) {
        let reply = self.execute_conversation_action(expected_session, action);
        if matches!(action, zerocode_core::conversation_control::Action::Fork { .. }) {
            if let (Some(opening), Ok(response)) = (self.opening.as_mut(), reply.as_ref()) {
                opening.completion = Some((ticket, response.clone()));
                self.ui.draw();
                return;
            }
        }
        if let Some(channel) = events::channel() { channel.finish_conversation_action(ticket, reply); }
        self.ui.draw();
    }

    fn apply_recovery_key(&mut self, expected_session: &str, action: &zerocode_core::conversation_control::Action) {
        match self.execute_conversation_action(expected_session, action) {
            Ok(value) if matches!(action, zerocode_core::conversation_control::Action::Preview { .. }) => {
                if let Some(view) = self.ui.recovery_mut() { view.set_preview(value); }
            }
            Ok(value) if matches!(value["kind"].as_str(), Some("restored" | "forked")) => {
                self.ui.overlay = None;
                if value["scope"].as_str() != Some("files") && self.ui.composer.text().is_empty() {
                    if let Some(prompt) = value["prompt"].as_str() { self.ui.composer.insert_str(prompt); }
                }
            }
            Ok(_) => {
                if let Some(view) = self.ui.recovery_mut() { view.error = Some("Recovery did not complete; inspect file state".into()); }
            }
            Err(error) => {
                if let Some(view) = self.ui.recovery_mut() { view.error = Some(error); }
            }
        }
    }

    fn open_recovery(&mut self) {
        if self.ui.parked.is_some() {
            return;
        }
        let session = self.session().runtime.session();
        let turns = session.messages.iter().enumerate().filter_map(|(at, message)| {
            if !message.is_user_prompt() { return None; }
            let index = session.first_message_index().saturating_add(u32::try_from(at).ok()?);
            let words = message.blocks.iter().filter_map(|block| match block {
                runtime::ContentBlock::Text { text } => Some(text.as_str()), _ => None,
            }).collect::<Vec<_>>().join("\n");
            Some((index, words))
        }).collect();
        let id = self.session().handle.id.clone();
        self.ui.set_overlay(ViewportOverlay::Recovery(super::recovery::View::new(id, turns)));
    }

    fn open_recorded_changes(&mut self, target: Option<u32>) {
        use runtime::message_stream::{DiffView, DiffHunk, DiffLine, DiffLineKind};
        if self.ui.parked.is_some() {
            return;
        }
        let session = self.session().runtime.session();
        let target = target.or_else(|| session.messages.iter().enumerate().rev().find_map(|(at, message)| {
            message.is_user_prompt().then(|| session.first_message_index().saturating_add(u32::try_from(at).unwrap_or(u32::MAX)))
        }));
        let checkpoints = self.session().runtime.try_runtime().map(|runtime| runtime.tool_executor().tool_registry().context().workspace_checkpoints()).unwrap_or_default();
        let mut entries = Vec::new();
        for checkpoint in checkpoints.iter().filter(|checkpoint| checkpoint.message_index.is_some() && checkpoint.message_index == target) {
            for file in &checkpoint.files {
                let old = file.before.content.as_deref().unwrap_or_default();
                let new = file.after.content.as_deref().unwrap_or_default();
                let (Ok(old), Ok(new)) = (std::str::from_utf8(old), std::str::from_utf8(new)) else { continue; };
                let number = |value: usize| u32::try_from(value).unwrap_or(u32::MAX);
                let hunks = runtime::compact_line_diff(old, new).into_iter().map(|hunk| DiffHunk {
                    old_start: number(hunk.old_start), old_lines: number(hunk.old_lines),
                    new_start: number(hunk.new_start), new_lines: number(hunk.new_lines),
                    lines: hunk.lines.into_iter().map(|line| DiffLine { text: line.text, kind: match line.kind {
                        runtime::CompactDiffLineKind::Added => DiffLineKind::Added,
                        runtime::CompactDiffLineKind::Removed => DiffLineKind::Removed,
                        runtime::CompactDiffLineKind::Context => DiffLineKind::Context,
                    }}).collect(),
                }).collect();
                let path = file.path.strip_prefix(&self.session().cwd).unwrap_or(&file.path).display().to_string();
                entries.push(transcript::Entry::Diff(DiffView { old_path: file.before.content.as_ref().map(|_| path.clone()), new_path: file.after.content.as_ref().map(|_| path), language: None, hunks }));
            }
        }
        if entries.is_empty() { entries.push(transcript::Entry::Replay(ReplayItem::Assistant("No linked text-file edits recorded for this turn.".into()))); }
        self.ui.set_overlay(ViewportOverlay::Transcript(
            transcript::Transcript::from_shared_entries(Arc::new(entries), self.ui.width()).with_title("Recorded changes"),
        ));
    }

    /// 화면을 놓고 세션을 닫는다. 종료 요약을 돌려주면 [`run`] 이 찍는다.
    async fn finish(mut self, reason: ExitReason) -> Option<SessionSummary> {
        #[cfg(unix)]
        runtime::end_terminal_background_groups();
        // Lines handed over since the last frame still belong on screen.
        self.ui.commit_quiet_loop_cell();
        self.ui.flush_history();
        self.ui.painter.leave();
        // Stop polling before the session-end hooks and persistence run. This
        // also covers a turn-task panic, where `self.session` is already gone.
        self.subagent_frame_relay = None;
        // 턴 task 가 패닉으로 죽었으면 세션이 돌아오지 않는다 — 그때도 화면
        // 정리는 마쳤으니 훅·영속만 건너뛴다.
        let session = self.session.as_mut()?;
        session.fire_session_end(hook_reason(reason));
        if let Some(reporter) = self.ui.reporter.as_ref() {
            reporter
                .session_end(&session.handle.id, hook_reason(reason))
                .await;
        }
        let _ = session.persist();
        // 요약은 **영속 뒤**에 뜬다: 재개 힌트는 트랜스크립트가 실재하고 비어
        // 있지 않을 때만 서기 때문이다(codex `rollout_path_is_resumable`).
        summary::session_summary(
            self.ui.usage,
            &session.handle.id,
            &session.handle.path,
        )
    }

    /// 제출된 한 줄. 턴으로 갈 프롬프트면 그것을 돌려준다.
    fn submit(&mut self, submission: &Submission) -> Option<Work> {
        let trimmed = submission.text.trim();
        if trimmed.is_empty() {
            return None;
        }
        // `/resume` is a command; `/Users/dev/Desktop/web.config 이 파일 확인해봐`
        // is a sentence that happens to start with a path (live report
        // 2026-09-09) — `slash::classify` reads the head and asks the disk
        // about a one-word head like `/tmp`.
        match slash::classify(trimmed, |path| std::path::Path::new(path).exists()) {
            slash::Line::Escaped(unescaped) => {
                // `//foo` 는 슬래시로 시작하는 평문의 이스케이프다.
                let text = unescaped.to_string();
                self.ui.user_cell(&text);
                return Some(Work::Turn(Submission {
                    text: mention::expand_page_mentions(&text, self.ui.file_search.roots()),
                    image_paths: submission.image_paths.clone(),
                }));
            }
            slash::Line::Command(command) => {
                self.ui.show_slash_input(trimmed, command);
                self.asked = None;
                self.slash(command);
                return self.asked.take();
            }
            slash::Line::Plain | slash::Line::Path => {}
        }
        self.ui.user_cell(trimmed);
        // A `@wiki/…` mention becomes its page's body here — the screen shows
        // what the person typed, the model reads the page.
        Some(Work::Turn(Submission {
            text: mention::expand_page_mentions(trimmed, self.ui.file_search.roots()),
            image_paths: submission.image_paths.clone(),
        }))
    }

    fn slash(&mut self, command: &str) {
        let (name, arg) = match command.split_once(char::is_whitespace) {
            Some((name, arg)) => (name, arg.trim()),
            None => (command, ""),
        };
        match Slash::from_word(name) {
            Some(cmd) => self.run_slash(cmd, arg),
            // A prompt command runs as the turn its expanded body is; the
            // screen already shows the line as typed.
            None => match crate::slash::prompt_command(&self.session().cwd, name, arg, self.session().permission_mode, self.ui.mode_origin()) {
                Some(expansion) => {
                    for line in &expansion.shown {
                        self.ui.note(SystemLevel::Info, line);
                    }
                    self.asked = Some(Work::Turn(Submission { text: expansion.text, image_paths: Vec::new() }));
                }
                None => self.ui.note(SystemLevel::Info, &not_in_zo(name)),
            },
        }
    }

    #[allow(clippy::too_many_lines)] // keep-list 슬래시마다 한 arm.
    fn run_slash(&mut self, command: Slash, arg: &str) {
        match command {
            Slash::Exit => self.ui.exit = Some(ExitReason::UserExit),
            Slash::Fork => match self.session().fork((!arg.is_empty()).then_some(arg)) {
                Ok(path) => self.resume_session(&path.to_string_lossy()),
                Err(error) => self.ui.note(SystemLevel::Error, &error),
            },
            Slash::Rename => match self.session_mut().set_name(arg) {
                Ok(()) => self.ui.note(SystemLevel::Info, "Session renamed"),
                Err(error) => self.ui.note(SystemLevel::Error, &error.to_string()),
            },
            Slash::Export => match self.session().export(std::path::Path::new(arg)) {
                Ok(()) => self.ui.note(SystemLevel::Info, &format!("Exported to {arg}")),
                Err(error) => self.ui.note(SystemLevel::Error, &error),
            },
            Slash::Result => self.ui.open_result(),
            Slash::Find => {
                self.ui.open_transcript();
                if let Some(view) = self.ui.transcript_mut() { view.find(arg); }
            }
            Slash::Diff => self.open_recorded_changes(None),
            Slash::Copy => self.ui.copy_last_answer(),
            Slash::Help => self.ui.help_card(),
            Slash::Warnings => self.ui.open_warnings(),
            // codex 는 `/status` 에 한 줄이 아니라 카드로 답한다 — 조립은
            // `status_format::session_status_card` 한 함수뿐이고, 파이프도
            // 같은 행을 인쇄한다.
            Slash::Status => {
                let width = self.ui.width();
                let rows = crate::status_format::session_status_card(self.session(), width);
                // 카드 앞에 빈 줄을 넣지 않는다 — 캡처의 `/status` 는 유저 셀의
                // 꼬리 빈 줄 **하나** 뒤에 곧장 상자를 세운다(부팅 카드와 같다).
                self.ui.history(&rows);
            }
            Slash::Harness => {
                let report = self.session().harness_summary(HarnessDisplay::Panel { all: arg.eq_ignore_ascii_case("all") });
                if self.ui.parked.is_none() {
                    self.ui.set_overlay(ViewportOverlay::Footer(FooterView::Page(warnings::Viewer::report(
                        concat!("Harness · zo ", env!("CARGO_PKG_VERSION")), report,
                    ))));
                }
            }
            Slash::Context => {
                let report = self.session().runtime.context_breakdown_report();
                let rows: Vec<Line> = report.lines().map(Line::from_text).collect();
                self.ui.history(&rows);
            }
            Slash::Model => {
                if arg.is_empty() {
                    self.ui.open_model_picker();
                    return;
                }
                match models::parse_model_slash_arg(arg) {
                    Ok(parsed) => self.apply_typed_model(&parsed),
                    Err(text) => self.ui.note(SystemLevel::Info, &text),
                }
            }
            Slash::Fast => {
                let enabled = !self.ui.fast;
                self.set_fast_mode(enabled);
            }
            Slash::Thinking => self.ui.toggle_thinking(),
            Slash::Theme if arg.is_empty() => self.ui.open_theme_picker(),
            Slash::Theme => self.ui.apply_typed_theme(arg),
            Slash::Plan => match plan_command(arg, self.ui.permission_mode) {
                PlanCommand::Switch(mode) => {
                    self.session_mut().set_permission_mode(mode);
                    self.persist_or_warn();
                    self.ui.permission_mode = mode;
                    let text = if mode == PermissionMode::ReadOnly { super::strings::PLAN_ON } else { super::strings::PLAN_OFF };
                    self.ui.note(SystemLevel::Info, text);
                }
                PlanCommand::Say(text) => self.ui.note(SystemLevel::Info, text),
            },
            Slash::New => {
                self.start_fresh_session((!arg.is_empty()).then_some(arg), false);
            }
            // codex `/resume` 는 인자를 받지 않는다 — 언제나 피커를 띄운다
            // (`slash_command.rs::Resume`, `resume_picker.rs`). 인자로 온 낱말은
            // 목록의 첫 필터가 아니라(우리는 검색이 없다) 바로 그 세션 id 로
            // 읽는 편이 쓸모 있으므로 그때만 곧장 갈아 끼운다.
            Slash::Resume => {
                if arg.is_empty() {
                    self.ui.open_resume_picker();
                } else {
                    self.resume_session(arg);
                }
            }
            Slash::Permissions => {
                if arg.is_empty() {
                    self.ui.open_permissions_picker();
                    return;
                }
                match crate::permission_mode::normalize_permission_mode(arg) {
                    Some(label) => {
                        let mode = crate::permission_mode::permission_mode_from_label(label);
                        self.session_mut().set_permission_mode(mode);
                        self.persist_or_warn();
                        self.ui.permission_mode = mode;
                        let text = format!("permissions → {label}");
                        self.ui.note(SystemLevel::Info, &text);
                    }
                    None => self.ui.note(
                        SystemLevel::Info,
                        "permissions: read-only · workspace-write · danger-full-access",
                    ),
                }
            }
            // Not here: the summary round-trip runs as work of its own
            // ([`App::compaction`]) so the screen keeps painting and Esc
            // stops it — it used to hold this loop for the whole summary.
            Slash::Compact => {
                self.asked = Some(Work::Compact((!arg.is_empty()).then(|| arg.to_string())));
            }
            Slash::Rewind => self.apply_rewind_command(arg),
            Slash::Goal => self.apply_goal_command(arg),
            Slash::Loop => self.apply_loop_command(arg),
            Slash::Clear => {
                self.start_fresh_session((!arg.is_empty()).then_some(arg), true);
            }
        }
    }

    /// 라이브 모델 전환. 세션 재빌드는 동기라 `block_in_place` 로 실행자에
    /// 알린다. 실패는 여기서 빨간 줄로 남기고, 성공 통지는 호출자가 한다 —
    /// 피커는 모델과 effort 를 한 줄로 함께 알리기 때문이다.
    fn switch_model(&mut self, model: &str) -> bool {
        let result = tokio::task::block_in_place(|| self.session_mut().set_model(model));
        match result {
            Ok(()) => {
                let model = self.session().model.clone();
                self.ui.sync_model_display(&model);
                // The board's pane badge is sticky: without this it keeps
                // showing whatever `SessionStart` said, forever.
                if let Some(reporter) = self.ui.reporter.as_ref() {
                    reporter.set_model(&model);
                }
                true
            }
            Err(error) => {
                let text = format!("model change failed: {error}");
                self.ui.note(SystemLevel::Error, &text);
                false
            }
        }
    }

    fn apply_typed_model(&mut self, parsed: &models::TypedModelArg) {
        if !self.switch_model(&parsed.model) {
            return;
        }
        if let Some(effort) = parsed.effort {
            if self.apply_effort(effort) {
                let text = format!("model → {} · effort → {}", self.ui.model, effort.canonical());
                self.ui.note(SystemLevel::Info, &text);
            }
        } else {
            let text = format!("model → {}", self.ui.model);
            self.ui.note(SystemLevel::Info, &text);
        }
    }

    /// Apply the TUI fast toggle through the existing model/transport seam.
    /// `api::openai_fast_variant_pair` is the sole capability decision; this
    /// method only selects its requested member and refreshes the display.
    fn set_fast_mode(&mut self, enabled: bool) {
        let current = self.session().model.clone();
        let Some(target) = fast::target(&current, enabled) else {
            self.ui
                .note(SystemLevel::Info, fast::UNSUPPORTED_COMMAND_MESSAGE);
            return;
        };
        if !self.switch_model(&target) {
            return;
        }
        let service_tier = if enabled {
            fast::PRIORITY_REQUEST_VALUE
        } else {
            fast::DEFAULT_REQUEST_VALUE
        };
        self.ui.note(
            SystemLevel::Info,
            &format!("Service tier set to {service_tier}"),
        );
    }

    /// Apply one of the picker mappings and persist the session snapshot. The
    /// runtime's permission enforcer is intentionally left as the enforcement
    /// owner; TUI only changes its active mode through the existing setter.
    fn apply_permission_mode(&mut self, mode: PermissionMode) {
        self.session_mut().set_permission_mode(mode);
        self.persist_or_warn();
        self.ui.permission_mode = mode;
        let label = active_permission_label(mode);
        self.ui
            .note(SystemLevel::Info, &format!("Permissions updated to {label}"));
    }

    /// 턴 중에 눌린 것들을 턴 직후에 푼다 — 세션이 돌아온 지금이 그 자리다.
    fn drain_deferred(&mut self) {
        for work in std::mem::take(&mut self.ui.deferred) {
            match work {
                Deferred::Choice(Choice::Model(setup)) => self.apply_setup(&setup),
                Deferred::Choice(Choice::Effort(effort)) => { self.apply_effort(effort); }
                Deferred::Fast(enabled) => self.set_fast_mode(enabled),
                Deferred::Permission(mode) => self.apply_permission_mode(mode),
                Deferred::Slash { command, arg } => self.run_slash(command, &arg),
                Deferred::Resume(id) => self.resume_session(&id),
            }
        }
    }

    /// 세션을 영속하고, 실패하면 **화면에 남긴다**.
    ///
    /// 네 자리(종료·`/permissions`·피커·`/resume`)가 `let _ =` 로 삼켰다 —
    /// UI 는 "Permissions updated" 를 보이는데 스냅샷은 저장되지 않아 다음
    /// `/resume` 에서 조용히 사라지고, 사람은 원인을 볼 길이 없었다.
    fn persist_or_warn(&mut self) {
        if let Some(session) = self.session.as_ref() {
            if let Err(error) = session.persist() {
                let text = format!("session not saved: {error}");
                self.ui.note(SystemLevel::Warn, &text);
            }
        }
    }

    /// `/rewind` (t-19459): `turn` drops the last finished turn from the
    /// conversation and the saved transcript; everything else is the
    /// commands crate's grammar — `/rewind list` lists guarded-write checkpoints,
    /// `/rewind N [force]` restores files. Bare `/rewind` opens the turn picker.
    fn apply_rewind_command(&mut self, arg: &str) {
        use super::strings;
        if arg.is_empty() { self.open_recovery(); return; }
        if arg == "turn" {
            use crate::session::plain_session::RewindTurn;
            match self.session_mut().rewind_last_turn() {
                Ok(RewindTurn::Removed(removed)) => {
                    self.ui.redraw_takes_the_record = true;
                    self.ui.note(SystemLevel::Info, &strings::rewound_turn(removed));
                }
                Ok(RewindTurn::Empty) => self.ui.note(SystemLevel::Info, strings::REWIND_NOTHING),
                Ok(RewindTurn::Blocked) => self.ui.note(SystemLevel::Warn, strings::REWIND_BLOCKED),
                Ok(RewindTurn::NotSaved) => self.ui.note(SystemLevel::Warn, strings::REWIND_NOT_SAVED),
                Err(error) => {
                    let text = format!("session not saved: {error}");
                    self.ui.note(SystemLevel::Warn, &text);
                }
            }
            return;
        }
        let line = if arg == "list" { "/rewind".to_string() } else { format!("/rewind {arg}") };
        let Ok(Some(commands::SlashCommand::Rewind { action })) =
            commands::SlashCommand::parse(line.trim_end())
        else {
            self.ui.note(SystemLevel::Info, strings::REWIND_USAGE);
            return;
        };
        let restores = matches!(action, commands::WorkspaceRewindAction::Restore { .. });
        match self.session_mut().workspace_rewind_report(&action) {
            Ok(report) => {
                self.ui.note(SystemLevel::Info, &report);
                if restores {
                    self.ui.note(SystemLevel::Info, strings::REWIND_FILES_ONLY);
                } else {
                    self.ui.note(SystemLevel::Info, strings::REWIND_LIST_NOTE);
                }
            }
            Err(error) => self.ui.note(SystemLevel::Error, &format!("rewind: {error}")),
        }
    }

    fn apply_goal_command(&mut self, raw: &str) {
        let reporter = self.ui.reporter.clone();
        match self.session_mut().goal_command(raw) {
            Ok(result) => {
                self.ui.note(SystemLevel::Info, &result.notice);
                let event = if result.notice.starts_with("goal: running") {
                    Some("GoalStarted")
                } else if result.notice.contains("paused") || result.notice.contains("stopped") {
                    Some("GoalPaused")
                } else if result.notice.contains("completed") {
                    Some("GoalAchieved")
                } else {
                    None
                };
                if let (Some(reporter), Some(event)) = (reporter.as_ref(), event) {
                    reporter.autonomy_goal(event, &self.ui.session_id, &result.notice);
                }
            }
            Err(error) => self
                .ui
                .note(SystemLevel::Error, &format!("goal command failed: {error}")),
        }
        self.sync_goal_display();
    }

    fn apply_loop_command(&mut self, raw: &str) {
        match self.session_mut().loop_command(raw) {
            Ok(notice) => self.ui.note(SystemLevel::Info, &notice),
            Err(error) => self
                .ui
                .note(SystemLevel::Error, &format!("loop command failed: {error}")),
        }
        self.sync_goal_display();
    }

    /// `/goal` mutation, autonomous progress, `/resume`, `/new`, and `/clear`
    /// all refresh these two cached rows so a mid-turn `/status` never needs to
    /// borrow the session.
    fn sync_goal_display(&mut self) {
        let status = self.session().status();
        if let Some(channel) = events::channel() {
            channel.publish_status(&status, &self.session().cwd);
        }
        self.ui.goal = status.goal;
        self.ui.autonomous = status.autonomous;
        self.ui.loops = status.loops;
    }

    fn sync_effort_display(&mut self, effort: Effort) {
        let canonical = effort.canonical();
        canonical.clone_into(&mut self.ui.effort);
        self.ui.effort_tier = EffortTier::from_effort(effort);
    }

    fn apply_effort(&mut self, effort: Effort) -> bool {
        let result = self.session_mut().set_effort(effort);
        self.ui.show_choice(None, effort);
        match result {
            Ok(()) => {
                self.persist_or_warn();
                true
            }
            Err(error) => {
                self.ui.note(SystemLevel::Error, &super::strings::effort_change_failed(&error));
                false
            }
        }
    }

    /// Apply the draft once at a turn boundary and always read the runtime's
    /// final selection back, including after a settings-write failure.
    fn apply_setup(&mut self, setup: &ModelSetup) {
        let result = tokio::task::block_in_place(|| self.session_mut().apply_model_setup(setup));
        if let Err(error) = result {
            self.ui.note(SystemLevel::Error, &format!("model selection: {error}"));
        } else {
            if setup.chose_lead {
                self.ui.show_choice(Some(&setup.model), setup.effort);
            }
            self.ui.note(SystemLevel::Info, &setup.summary());
        }
        self.resync_model_display();
        if let Some(reporter) = self.ui.reporter.as_ref() {
            reporter.set_model(&self.session().model);
        }
    }

    /// Start a fresh chat while keeping the previous one resumable. `/clear`
    /// takes the same road after purging both the visible screen and scrollback.
    #[allow(clippy::too_many_lines)] // 새 세션 옵션 조립과 상태·워처 재연결이 한 자리에.
    fn start_fresh_session(&mut self, name: Option<&str>, clear_terminal: bool) {
        let invocation = self.session().invocation.clone();
        let launch: LaunchFlags = self.session().launch_flags();
        let current = self.session();
        // A new conversation reads the same saved defaults as a fresh
        // process. A session-only lead and a globally saved helper can coexist.
        let options = OpenOptions {
            person_model_pin: None,
            headless: false,
            cwd: current.cwd.clone(),
            model: crate::DEFAULT_MODEL.to_owned(),
            permission_mode: current.permission_mode,
            named_permission_mode: launch.named_permission_mode,
            effort: None,
            resume: None,
            allowed_tools: launch.allowed_tools,
            disable_spawn_family: launch.disable_spawn_family,
            mcp_config: launch.mcp_config,
            // A session the person opens from the TUI is their own choice,
            // not the launch contract's; the contract's receipt is immutable.
            exact_selection: false,
            teammate_harness: None,
            parent_registry: None,
            remote_mcp: None,
        };
        if clear_terminal {
            self.ui.pending_history.clear();
            self.ui.painter.clear_terminal();
        }
        let opened = tokio::task::block_in_place(|| PlainSession::open(options));
        match opened {
            Ok(mut session) => {
                session.configure_invocation(invocation);
                let name_error = name.and_then(|name| session.set_name(name).err());
                let composer_session_id = session.handle.id.clone();
                let composer_seed = session.composer_history_seed();
                self.subagent_frame_relay = None;
                let previous_summary = self.session.take().map(|mut previous| {
                    let reason = if clear_terminal { "clear" } else { "new" };
                    previous.fire_session_end(reason);
                    if let Some(reporter) = self.ui.reporter.as_ref() {
                        if let Ok(rt) = tokio::runtime::Handle::try_current() {
                            tokio::task::block_in_place(|| {
                                rt.block_on(reporter.session_end(&previous.handle.id, reason));
                            });
                        }
                    }
                    let _ = previous.persist();
                    summary::session_summary(
                        self.ui.usage,
                        &previous.handle.id,
                        &previous.handle.path,
                    )
                });
                let agent_completion_pump = session.start_agent_completion_pump();
                session.set_background_agent_default(true);
                self.session = Some(session);
                self.route_fact = self.session().route_fact_receiver();
                self.active_effort = self.session().active_effort_receiver();
                self.agent_completion_pump = agent_completion_pump;
                self.subagent_frame_relay = events::start_subagent_frame_relay(
                    events::channel(),
                    self.session().registry(),
                    composer_session_id.clone(),
                );
                self.subagent_watcher = SubagentProgressWatcher::start(
                    self.session().registry(),
                    composer_session_id.clone(),
                );
                self.ui.reset_conversation();
                self.ui
                    .composer
                    .bind_session(&composer_session_id, composer_seed);
                self.resync_model_display();
                self.sync_goal_display();
                let cwd_path = self.session().cwd.clone();
                let cwd = view::short_cwd(&cwd_path.to_string_lossy());
                self.ui.footer_location = session_location(&cwd_path, &cwd);
                self.ui.cwd = cwd;
                self.ui.session_cwd = cwd_path;
                self.ui
                    .file_search
                    .update_search_dir(self.ui.session_cwd.clone());
                self.ui.mention_rerank.move_to(&self.ui.session_cwd);
                self.ui.session_id = self.session().handle.id.clone();
                self.ui.registry = self.session().registry();
                self.ui.background_shells = self.session().background_shells();
                self.ui.tasks = self.session().tasks();
                // A new chat is an empty conversation: its page, when the look
                // has one, and the session it leaves says its last word first.
                let start_page = super::style::current().start_page;
                if !start_page {
                    self.session_card();
                }
                if let Some(Some(summary)) = previous_summary {
                    let width = self.ui.width();
                    let cell = cells::plain_cell(&summary.history_lines(), width);
                    self.ui.history(&cell);
                }
                if let Some(error) = name_error {
                    let text = format!("Failed to name the new session: {error}");
                    self.ui.note(SystemLevel::Error, &text);
                }
                if start_page {
                    self.ui.open_start_page();
                }
                self.session().fire_session_start();
                self.announce_session();
            }
            Err(error) => {
                let text = format!("new chat failed: {error}");
                self.ui.note(SystemLevel::Error, &text);
            }
        }
    }

    /// 고른 세션으로 갈아 끼운다 — codex 의 `/resume` 확정이 하는 일이다.
    ///
    /// 순서도 codex 그대로다(`app/session_lifecycle.rs::resume_target_session`):
    /// 새 세션을 붙이고 → 세션 정보 셀(부팅 카드)을 히스토리에 커밋하고 →
    /// 이전 턴을 재생한다([`Self::replay_history`]). 옛 라운드의
    /// `resumed session <id>` 한 줄은 **codex 에 없으므로** 뺐다 — 재개를
    /// 알리는 것은 그 카드다.
    ///
    /// 런치 플래그는 지금 도는 세션에게 묻는다
    /// (`PlainSession::launch_flags`) — 5라운드가 argv 를 한 번 더 파싱했던
    /// 자리다.
    fn resume_session(&mut self, id: &str) {
        self.cancel_opening();
        let launch: LaunchFlags = self.session().launch_flags();
        let current = self.session();
        let options = OpenOptions {
            person_model_pin: None,
            // A session opened FROM the TUI has a human at the keyboard by
            // construction.
            headless: false,
            cwd: current.cwd.clone(),
            // The conversation being reopened runs on its OWN model and
            // effort (its own preferences record), not this one's: handing it
            // this pane's choice as a launch flag made every `/resume` adopt
            // the model of whatever conversation the pane showed before.
            model: crate::DEFAULT_MODEL.to_string(),
            permission_mode: current.permission_mode,
            named_permission_mode: launch.named_permission_mode,
            effort: None,
            resume: Some(id.to_string()),
            // 이 셋만 런치에서 온다 — 나머지는 지금 도는 세션이 진실이다.
            allowed_tools: launch.allowed_tools,
            disable_spawn_family: launch.disable_spawn_family,
            mcp_config: launch.mcp_config,
            exact_selection: false,
            teammate_harness: None,
            parent_registry: None,
            remote_mcp: None,
        };
        let (sender, receiver) = tokio::sync::mpsc::channel(OPENING_EVENTS);
        let _ = spawn_resume_reader(id.to_string(), sender);
        self.opening = Some(Opening { receiver, options, completion: None });
        self.ui.session_opening = Some(id.to_string());
        self.ui.status = Some(Status::notice(super::strings::OPENING_SAVED_CONVERSATION));
        if let Some(channel) = events::channel() { channel.set_conversation_busy(true); }
    }

    /// The reader's step: how much of the saved conversation is read, in the
    /// status line that says it is opening. The reader reports a bounded
    /// number of steps, so this redraws as often.
    fn opening_progress(&mut self, read: u64, total: u64) {
        if self.opening.is_none() {
            return;
        }
        self.ui.status = Some(Status::notice(super::strings::opening_progress(read, total)));
        self.ui.draw();
    }

    fn cancel_opening(&mut self) {
        let Some(opening) = self.opening.take() else { return; };
        self.ui.session_opening = None;
        self.ui.status = None;
        if let Some(channel) = events::channel() {
            channel.set_conversation_busy(false);
            if let Some((ticket, mut response)) = opening.completion {
                response["kind"] = "fork_saved".into();
                channel.finish_conversation_action(ticket, Ok(response));
            }
        }
        self.ui.note(SystemLevel::Info, "Opening cancelled · current conversation kept");
    }

    /// A step of the saved conversation being opened: how far the read got, or
    /// the conversation itself.
    fn on_opening_event(&mut self, event: OpeningEvent) {
        match event {
            OpeningEvent::Progress { read, total } => self.opening_progress(read, total),
            OpeningEvent::Ready(ready) => self.finish_opening(*ready),
        }
    }

    fn finish_opening(&mut self, ready: Result<crate::session::plain_session::PreparedResume, String>) {
        let Some(opening) = self.opening.take() else { return; };
        self.ui.session_opening = None;
        self.ui.status = None;
        let result = ready.and_then(|prepared| self.commit_prepared_resume(opening.options, prepared));
        if let Err(error) = &result { self.ui.note(SystemLevel::Error, &format!("Could not open saved conversation: {error}")); }
        if let Some(channel) = events::channel() {
            channel.set_conversation_busy(false);
            if let Some((ticket, mut response)) = opening.completion {
                if result.is_err() { response["kind"] = "fork_saved".into(); }
                channel.finish_conversation_action(ticket, Ok(response));
            }
        }
        self.ui.draw();
    }

    fn commit_prepared_resume(&mut self, options: OpenOptions, prepared: crate::session::plain_session::PreparedResume) -> Result<(), String> {
        let invocation = self.session().invocation.clone();
        let opened = tokio::task::block_in_place(|| PlainSession::open_prepared(options, Some(prepared)));
        match opened {
            Ok(mut session) => {
                session.configure_invocation(invocation);
                let composer_seed = session.composer_history_seed();
                let composer_session_id = session.handle.id.clone();
                // The old roster must not publish into the new session's pane
                // while the two session lifecycles cross at `/resume`.
                self.subagent_frame_relay = None;
                // 옛 세션은 끝났음을 알리고 저장한 뒤 놓는다. 요약은 저장 뒤에
                // 뜬다 — 재개 힌트가 트랜스크립트의 실재를 보기 때문이다.
                let mut previous_summary = None;
                if let Some(mut previous) = self.session.take() {
                    let reason = hook_reason(ExitReason::UserExit);
                    previous.fire_session_end(reason);
                    if let Some(reporter) = self.ui.reporter.as_ref() {
                        if let Ok(rt) = tokio::runtime::Handle::try_current() {
                            tokio::task::block_in_place(|| {
                                rt.block_on(reporter.session_end(&previous.handle.id, reason));
                            });
                        }
                    }
                    let _ = previous.persist();
                    previous_summary = summary::session_summary(
                        self.ui.usage,
                        &previous.handle.id,
                        &previous.handle.path,
                    );
                }
                // `PlainSession::open` registered the new process-global
                // sender already. Start consuming it only after the old
                // session retired its marks, so a queued late completion
                // cannot cross the `/resume` boundary.
                let agent_completion_pump = session.start_agent_completion_pump();
                session.set_background_agent_default(true);
                self.session = Some(session);
                self.route_fact = self.session().route_fact_receiver();
                self.active_effort = self.session().active_effort_receiver();
                self.agent_completion_pump = agent_completion_pump;
                self.subagent_frame_relay = events::start_subagent_frame_relay(
                    events::channel(),
                    self.session().registry(),
                    composer_session_id.clone(),
                );
                self.subagent_watcher = SubagentProgressWatcher::start(
                    self.session().registry(),
                    composer_session_id.clone(),
                );
                self.ui.reset_conversation();
                self.ui
                    .composer
                    .bind_session(&composer_session_id, composer_seed);
                self.resync_model_display();
                self.sync_goal_display();
                let cwd_path = self.session().cwd.clone();
                let cwd = view::short_cwd(&cwd_path.to_string_lossy());
                self.ui.footer_location = session_location(&cwd_path, &cwd);
                self.ui.cwd = cwd;
                self.ui.session_cwd = cwd_path;
                self.ui
                    .file_search
                    .update_search_dir(self.ui.session_cwd.clone());
                self.ui.mention_rerank.move_to(&self.ui.session_cwd);
                self.ui.session_id = self.session().handle.id.clone();
                self.ui.registry = self.session().registry();
                self.ui.background_shells = self.session().background_shells();
                self.ui.tasks = self.session().tasks();
                self.session_card();
                self.replay_history();
                // 옛 세션의 요약은 **재생 뒤**에 선다 — codex
                // `resume_target_session` 도 새 스레드를 붙이고 재생까지 마친
                // 다음에야 `add_plain_history_lines` 로 민다.
                if let Some(summary) = previous_summary {
                    let width = self.ui.width();
                    let cell = cells::plain_cell(&summary.history_lines(), width);
                    self.ui.history(&cell);
                }
                self.session().fire_session_start();
                self.announce_session();
                Ok(())
            }
            Err(error) => {
                let text = format!("resume failed: {error}");
                self.ui.note(SystemLevel::Error, &text);
                Err(error.to_string())
            }
        }
    }

    /// 화면의 모델·effort 를 세션의 진짜 값으로 되읽는다 — 즉시 반영이
    /// 앞서 나갔다가 엔진 교체가 실패한 자리를 메운다.
    fn resync_model_display(&mut self) {
        self.ui.transcript_source = Some(self.session().handle.path.clone());
        let session_model = self.session().model.clone();
        self.ui.sync_model_display(&session_model);
        if let Some(effort) = self.session().effort() {
            self.sync_effort_display(effort);
        }
        self.ui.permission_mode = self.session().permission_mode;
        self.ui.helper_model = self.session().helper_model();
        self.ui.advisor_model = self.session().advisor_model();
        self.ui.selection_scope = self.session().selection_scope;
        self.ui.helpers_available = self.session().helpers_available();
    }

    /// Run one submitted turn and any follow-ups which become runnable at its
    /// boundary. Codex starts exactly one queued message per completed turn;
    /// the loop repeats only after that next turn also completes.
    async fn run_turn_chain(
        &mut self,
        initial: Work,
        events: &mut TerminalEvents,
        initial_followup: Option<AgentFollowup>,
    ) {
        let mut next_turn = Some((initial, initial_followup));
        while let Some((work, followup)) = next_turn.take() {
            let completion = match work {
                Work::Turn(input) => {
                    Box::pin(self.turn(&input, events, None, followup.as_ref())).await
                }
                Work::Compact(focus) => Box::pin(self.compaction(focus, events)).await,
            };
            if self.ui.exit.is_some() || self.close_requested.is_some() || self.session.is_none() {
                break;
            }

            if !self.ui.pending_input.has_interrupted_steers() {
                if let Some(followup) = self
                    .agent_completion_pump
                    .as_mut()
                    .and_then(AgentCompletionPump::try_recv_followup)
                {
                    next_turn = Some((
                        Work::Turn(Submission {
                            text: followup.text.clone(),
                            image_paths: Vec::new(),
                        }),
                        Some(followup),
                    ));
                    continue;
                }
            }

            let mut pending = self.next_input_after_turn(completion.cancelled);
            while let Some(submission) = pending {
                if let Some(work) = self.submit(&submission) {
                    next_turn = Some((work, None));
                    break;
                }
                // A queued slash command may finish without starting a model
                // turn. Keep draining until one starts or the queue is empty.
                pending = self.ui.pending_input.pop_next_turn();
            }
        }
    }

    /// Decide what starts after a turn boundary. A steer-specific Esc wins
    /// over ordinary queued follow-ups and becomes one merged fresh user turn.
    fn next_input_after_turn(&mut self, cancelled: bool) -> Option<Submission> {
        if let Some(steers) = self.ui.pending_input.take_interrupted_steers() {
            // Unlike Codex app-server, zo's runtime queue is host-owned and
            // survives cancellation. Remove only the UI steers being
            // resubmitted; unrelated IDE steering remains queued.
            self.remove_runtime_steers(&steers);
            self.ui.note(
                SystemLevel::Info,
                "Model interrupted to submit steer instructions.",
            );
            return Some(Submission {
                text: steers.join("\n\n"),
                image_paths: Vec::new(),
            });
        }

        // A plain interrupt restores control to the composer. In particular,
        // it must not unexpectedly auto-send a Tab-queued draft. Still drain any
        // unacknowledged steers so they do not stay orphaned in the runtime queue.
        if cancelled {
            let rejected = self.ui.pending_input.reject_unacknowledged_steers();
            self.remove_runtime_steers(&rejected);
            return None;
        }
        let rejected = self.ui.pending_input.reject_unacknowledged_steers();
        self.remove_runtime_steers(&rejected);
        self.ui.pending_input.pop_next_turn()
    }

    fn remove_runtime_steers(&self, steers: &[String]) {
        let Some(queue) = self.session().steering_handle() else {
            return;
        };
        let mut queue = queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for steer in steers {
            if let Some(index) = queue.iter().position(|queued| queued == steer) {
                queue.remove(index);
            }
        }
    }

    /// Every due `/goal` and `/loop` turn, through the driver both frontends
    /// share (`autonomy::driver`). There is no idle timer: when nothing is
    /// armed this returns at once and the 10-second idle draw contract stays.
    /// What the idle loop does once it has handled a person's event: the
    /// autonomy that may start a turn, then a theme chosen meanwhile drawn
    /// over the conversation ([`Self::redraw_in_chosen_theme`]).
    async fn after_idle_event(&mut self, events: &mut TerminalEvents) {
        self.drive_autonomy(events).await;
        self.redraw_in_chosen_theme();
    }

    async fn drive_autonomy(&mut self, events: &mut TerminalEvents) {
        if self.opening.is_some() || self.ui.recovery().is_some() { return; }
        let mut front = TuiFrontend { app: self, events };
        driver::drive(&mut front).await;
    }

    /// 한 턴. 세션과 화면은 서로 다른 필드라 turn future 가 도는 동안에도
    /// shimmer 프레임을 그릴 수 있다.
    #[allow(clippy::too_many_lines)] // 한 턴의 생애 — 준비·루프·정리가 한 자리에.
    async fn turn(
        &mut self,
        input: &Submission,
        events: &mut TerminalEvents,
        autonomous_writes: Option<crate::autonomy::TurnWrites>,
        agent_followup: Option<&AgentFollowup>,
    ) -> TurnOutcome {
        let images = match load_submission_images(&input.image_paths) {
            Ok(images) => images,
            Err(error) => {
                self.ui.note(SystemLevel::Error, &error);
                return TurnOutcome {
                    summary: None,
                    error: Some(error),
                    permission_blocked: false,
                    question_blocked: false,
                    cancelled: false,
                };
            }
        };
        let mut session = self
            .session
            .take()
            .expect("the session is only away while a turn runs");
        let saved_permission =
            autonomous_writes.map(|writes| session.begin_autonomous_turn(writes));
        let ui = &mut self.ui;
        let previous_last_answer = ui.last_answer.clone();
        // 턴이 시작되는 순간의 크기로 접는다 — 유휴 폴 사이에 판이 바뀌었을 수 있다.
        ui.reconcile_size();
        let session_id = session.handle.id.clone();
        let transcript = session.handle.path.to_string_lossy().into_owned();
        // A turn the window's mail notice opened (t-75726): its words are not
        // the person's prompt, so no prompt hook hears them and the screen
        // shows them as the window's.
        let opened_by_notice = session.notice_marked();
        if agent_followup.is_none() && !opened_by_notice {
            if let Some(reporter) = ui.reporter.as_ref() {
                reporter.user_prompt_submit(&input.text, &session_id);
            }
        }
        let mut last_assistant = String::new();
        // 턴의 배선 한 벌 — 블록 채널·권한 펌프·질문 채널·취소 신호·스티어 큐,
        // 그리고 IDE 채널의 턴 경계까지 [`TurnScaffold`] 가 든다. 여기 남는 것은
        // 화면 처리뿐이다.
        let (mut turn_scaffold, mut block_rx) = TurnScaffold::start(&mut session);
        if opened_by_notice {
            ui.note(SystemLevel::Info, &crate::status_format::window_notice_line(&input.text));
        }
        if let Some(followup) = agent_followup {
            let agent_result = followup.render_block(&turn_scaffold.ids);
            let _ = turn_scaffold.publish(&agent_result);
            ui.block(agent_result);
        }
        if let Some(inbox) = session.agent_notification_inbox() {
            if let Some(agent_completion_pump) = self.agent_completion_pump.as_ref() {
                agent_completion_pump.begin_turn(inbox);
            }
        }
        ui.paint_probe = super::paint_probe::begin();
        let started = Instant::now();
        ui.had_work_activity = false;
        ui.words_newest = None;
        ui.turn_agent_count = 0;
        ui.turn_tally = TurnTally::default();
        ui.committed_tool_calls.clear();
        ui.subagent_wave = SubagentWave::default();
        ui.subagent_wave.refresh(&ui.subagent_progress);
        ui.published_activity = PublishedActivity::Never;
        ui.set_route_fact(None);
        ui.active_effort = None;
        let mut status = Status::working(Duration::ZERO);
        status.name_the_wait_after(super::view::WAIT_NAMED_AFTER);
        ui.status = Some(status);
        ui.thinking_said.clear();
        ui.thinking_row = thinking::HeldRow::default();
        ui.turn_prompt_guard = TurnPromptGuard::Active;
        ui.publish_working_activity(turn_scaffold.ide);
        ui.draw_with_queue(|| block_rx.len());

        // 턴은 **다른 task** 에서 돈다([`TurnLaunch::spawn`]). 같은 select! 안에서
        // 폴링하면 턴 준비의 동기 구간(프롬프트 조립·클라이언트 빌드·훅)이 이
        // task 를 통째로 붙잡아 그동안 틱도 키도 못 돈다 — 실측으로 제출 직후
        // 1.8초 동안 프레임이 한 장도 안 나갔다(물결 정지, esc 도 늦게 먹힘).
        // 옮겨 놓으면 아래 `ticker` 가 제출 순간부터 32ms 마다 그리고, Esc 는 그
        // 자리에서 [`TurnScaffold::cancel_turn`] 을 부른다.
        // Start the watcher before the turn task: its timestamp is the turn
        // ownership boundary, so agents still running from the previous turn
        // cannot be relabelled as children of this one.
        let subagent_watcher = &mut self.subagent_watcher;
        let mut subagent_watcher_open = true;
        let route_fact = &mut self.route_fact;
        // Whatever the previous turn last published is seen now, so this
        // turn's first `changed()` is its own opening fact, not a stale word.
        let _ = route_fact.borrow_and_update();
        let mut route_fact_open = true;
        let active_effort = &mut self.active_effort;
        let _ = active_effort.borrow_and_update();
        let mut active_effort_open = true;
        let mut turn = turn_scaffold
            .launch()
            .spawn(session, input.text.clone(), images);
        let mut ticker = tokio::time::interval(FRAME_TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut size_poll = tokio::time::interval(SIZE_POLL);
        size_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut last_draw = Instant::now();
        // The terminal is gone — its reads fail, or the stream ended. The
        // turn is cancelled and the session ends after it; the stream is not
        // polled again, because a stream that has failed fails at once,
        // forever, and polling it in this loop was a core spun at 100% for
        // as long as the tool it was waiting on took (a hung `cargo test`
        // whose interactive zsh had taken the pane's foreground, 2026-09-02).
        let mut priority = TurnPriorityState::default();
        let mut permission_blocked = false;
        let mut question_blocked = false;

        let joined = loop {
            // select! 의 팔이 `ui` 를 빌리지 않도록, 기다릴 프롬프트는 Copy 값으로 뽑는다.
            let waiting = ui.waiting_prompt();
            let ui_exiting = ui.exit.is_some();
            let ide = turn_scaffold.ide;
            tokio::select! {
                biased;
                event = poll_turn_priority_event(
                    &mut turn,
                    TerminationSignals::delivered(&mut self.signals),
                    events,
                    &priority,
                    ui_exiting,
                    ide,
                    waiting,
                ) => {
                    match apply_turn_priority_event(
                        event,
                        ui,
                        &mut turn_scaffold,
                        ide,
                        &mut priority,
                    ) {
                        TurnPriorityOutcome::TurnDone(result) => break *result,
                        TurnPriorityOutcome::Continue { should_draw } => {
                            if should_draw {
                                ui.draw_with_queue(|| block_rx.len());
                                last_draw = Instant::now();
                            }
                        }
                    }
                }
                Some(first_block) = block_rx.recv() => {
                    ui.tick_status(started.elapsed());
                    let mut batch = TurnBlockBatchContext {
                        session_id: &session_id,
                        last_assistant: &mut last_assistant,
                        autonomous_writes: autonomous_writes.is_some(),
                        closing: priority.is_closing(ui.exit.is_some()),
                        permission_blocked: &mut permission_blocked,
                        question_blocked: &mut question_blocked,
                        last_draw,
                        now: None,
                    };
                    let should_draw = process_turn_block_batch(
                        ui,
                        first_block,
                        &mut block_rx,
                        &mut batch,
                        |block| turn_scaffold.publish(block),
                        || turn_scaffold.cancel_turn(),
                    );
                    ui.publish_working_activity(turn_scaffold.ide);
                    if should_draw {
                        ui.draw_with_queue(|| block_rx.len());
                        last_draw = Instant::now();
                    }
                }
                progress = subagent_watcher.changed(), if subagent_watcher_open => {
                    if let Some(progress) = progress {
                        ui.set_subagent_progress(progress);
                        ui.publish_working_activity(turn_scaffold.ide);
                        if last_draw.elapsed() >= STREAM_FRAME_INTERVAL {
                            ui.draw_with_queue(|| block_rx.len());
                            last_draw = Instant::now();
                        }
                    } else {
                        subagent_watcher_open = false;
                    }
                }
                changed = route_fact.changed(), if route_fact_open => {
                    if changed.is_ok() {
                        let fact = route_fact.borrow_and_update().clone();
                        ui.set_route_fact(fact);
                        ui.draw_with_queue(|| block_rx.len());
                        last_draw = Instant::now();
                    } else {
                        // The turn's session is gone with its sender; the
                        // last fact stands until the row does.
                        route_fact_open = false;
                    }
                }
                changed = active_effort.changed(), if active_effort_open => {
                    if changed.is_ok() {
                        ui.active_effort = *active_effort.borrow_and_update();
                        ui.draw_with_queue(|| block_rx.len());
                        last_draw = Instant::now();
                    } else {
                        active_effort_open = false;
                    }
                }
                Some(result) = self.file_search_rx.recv() => {
                    ui.on_file_search_result(result);
                    ui.draw_with_queue(|| block_rx.len());
                    last_draw = Instant::now();
                }
                Some(answer) = self.mention_rerank_rx.recv() => {
                    ui.on_mention_rerank(&answer);
                    ui.draw_with_queue(|| block_rx.len());
                    last_draw = Instant::now();
                }
                // 파킹된 프롬프트처럼 프레임이 멈춘 구간에서도 크기는 따라간다.
                _ = size_poll.tick() => if ui.tend_terminal() {
                    ui.draw_with_queue(|| block_rx.len());
                    last_draw = Instant::now();
                },
                _ = ticker.tick() => {
                    ui.tick_status(started.elapsed());
                    ui.publish_working_activity(turn_scaffold.ide);
                    ui.draw_with_queue(|| block_rx.len());
                    last_draw = Instant::now();
                }
            }
        };

        // 턴 task 가 패닉했다면 세션은 돌아오지 않는다. 다음 슬래시 하나에
        // 또 터지느니 이 자리에서 알리고 나간다.
        let mut lost_session = false;
        let outcome = match joined {
            Ok((session, outcome)) => {
                self.session = Some(session);
                outcome
            }
            Err(error) => {
                lost_session = true;
                Err(TurnAborted::Failed(format!("turn task ended: {error}")))
            }
        };
        if let Some(agent_completion_pump) = self.agent_completion_pump.as_ref() {
            agent_completion_pump.finish_turn();
        }
        let ui = &mut self.ui;

        // 턴 task 가 sender 를 놓았으니 남은 블록을 비운다 — 훅 보고와 IDE
        // 채널을 거쳐서다([`TurnScaffold::drain`]).
        ui.apply_turn_drain_and_outcome(
            |handle| turn_scaffold.drain(&mut block_rx, handle),
            &session_id,
            &mut last_assistant,
            &previous_last_answer,
            &outcome,
        );
        let verdict = TurnVerdict::of(&outcome);
        // The answer's last words come out on frames of their own before the
        // turn's end row, within [`super::reveal::END_WAIT`] (t-165470).
        if !verdict.cancelled && !turn_scaffold.cancelled() {
            let until = Instant::now() + super::reveal::END_WAIT;
            while ui.reveal.holds() && Instant::now() < until {
                tokio::time::sleep(FRAME_TICK).await;
                ui.draw();
            }
        }
        ui.close_segment();
        ui.flush_transcript_reasoning();
        // 아직 열린 도구 셀은 여기서 접힌다 — 도는 것이 남아 있으면 codex 의
        // `mark_failed` 로 닫고 커밋한다.
        ui.retire_tool_cell();
        ui.retire_unseated_tools();
        ui.dismiss_parked_prompt(turn_scaffold.ide);
        if matches!(ui.turn_prompt_guard, TurnPromptGuard::TurnCancelled) {
            ui.turn_prompt_guard = TurnPromptGuard::Active;
        }
        ui.moving_keys = None;
        ui.give_back_question_aside();
        let cancelled = verdict.cancelled;
        ui.status = None;
        ui.active_effort = None;
        ui.publish_working_activity(turn_scaffold.ide);
        // What the turn leaves running, said on its end frame and its `Stop`:
        // a pane whose shell or helper still works is not at rest (t-158340).
        // The helpers are a scan of the session's folder, so only a turn
        // somebody listens to pays for it. A turn that failed or was cut
        // short leaves no shell to wait on: it ended for the person.
        let shells = crate::session::turn_scaffold::shells_to_wait_on(
            cancelled,
            verdict.failed,
            ui.background_shells.load(),
        );
        let helpers = if ui.reporter.is_some() || turn_scaffold.ide.is_some() {
            crate::session::subagent_progress::background_tasks_for_session(&ui.registry, &session_id)
        } else {
            Vec::new()
        };
        turn_scaffold.leaves_running(shells, helpers.len());
        turn_scaffold.finish(&outcome);
        // Keep the watcher's last owned snapshot for an Alt+A viewer that is
        // still open as the foreground turn ends. The next explicit open does
        // an on-demand session scan, and the next turn clears before polling.
        ui.tools.clear();
        ui.unseated.clear();
        if let Some(text) = verdict.error_note.as_deref() {
            ui.note(SystemLevel::Error, text);
        }
        let end_kind = turn_end_kind(&verdict);
        // Quiet autonomous cycles keep their compact counter, without a new
        // command row for each cycle. Ordinary terminals have no HookReporter.
        let answered = verdict.completed() && ui.quiet_loop_cell.is_none();
        // Every answered turn ends on its one row, the actions riding in it,
        // a turn that only answered included: left to the row of actions,
        // such a turn ended on `/find search · /diff changes · /rewind
        // restore` set flush under its last line — under a code block it read
        // as more code — while a turn with one tool call ended on `✓ Worked for`.
        let ends_on_a_row = ui.had_work_activity || answered;
        let actions_ride = answered;
        if ends_on_a_row {
            let ended = ui.turn_ended(started.elapsed().as_secs(), end_kind);
            let separator = ui.end_line(ended, &riding_actions(actions_ride));
            ui.refresh_status_line();
            // A cell of its own, so it carries the gap every cell carries:
            // drawn flush under the answer's last line it read as part of
            // the answer ("이거 붙는거") rather than as the turn's edge.
            ui.history(&[Line::empty(), separator]);
            ui.had_work_activity = false;
            if let Some(cut) = self.session.as_ref().and_then(PlainSession::replay_cut) {
                let row = EndRow {
                    cut,
                    ended,
                    agent_count: ui.turn_agent_count,
                    tally: std::mem::take(&mut ui.turn_tally),
                    checks: std::mem::take(&mut ui.turn_checks),
                    actions: actions_ride,
                };
                ui.keep_end_row(row);
            }
            ui.turn_checks.clear();
        }
        // Checks a turn with no row to end on could not say there: rows of
        // their own.
        if !ui.turn_checks.is_empty() {
            let width = ui.width();
            let mut cell = vec![Line::empty()];
            cell.extend(ui.turn_checks.iter().map(|command| super::tools::check_row(command, width)));
            ui.history(&cell);
        }
        ui.turn_agent_count = 0;
        ui.turn_tally = TurnTally::default();
        ui.turn_checks.clear();
        // The turn may have moved the checkout to another branch.
        ui.footer_location = session_location(&ui.session_cwd, &ui.cwd);
        if let Some(reporter) = ui.reporter.as_ref() {
            reporter
                .stop(&last_assistant, &session_id, &transcript, &helpers, shells)
                .await;
        }
        if let Some(reason) = priority.close_requested.take() {
            self.close_requested = Some(reason);
        }
        if priority.exit_after || lost_session {
            ui.exit = Some(ExitReason::UserExit);
        }
        if let (Some(saved), Some(session)) = (saved_permission, self.session.as_mut()) {
            session.finish_autonomous_turn(saved);
        }
        if !lost_session {
            // A theme or a view chosen during the turn is drawn now that it
            // has ended, whatever started it — not at the next key (t-166830)
            // — and before what the turn put off: drawn after it, the redraw
            // wiped what that wrote, `/context`'s breakdown (t-167273).
            self.redraw_in_chosen_theme();
            self.drain_deferred();
        }
        let (summary, error) = TurnAborted::into_parts(outcome);
        let completion = TurnOutcome {
            summary,
            error,
            permission_blocked,
            question_blocked,
            cancelled,
        };
        self.ui.draw_with_queue(|| block_rx.len());
        super::paint_probe::end(self.ui.paint_probe.take());
        completion
    }

    /// `/compact` as work of its own (t-10956). The session goes to a task —
    /// [`crate::session::turn_scaffold::TurnLaunch::spawn_compact`], the one
    /// compaction the plain loop runs too — while this loop keeps painting,
    /// reading keys and answering the IDE: the status row counts the clock
    /// and the summary's characters, Esc (or the IDE's Stop) stops it and
    /// leaves the conversation as it was, and a line typed meanwhile waits to
    /// be taken up after it like one typed behind a turn.
    #[allow(clippy::too_many_lines)] // `/compact` select! 루프와 종료 정리가 한 자리에.
    async fn compaction(&mut self, focus: Option<String>, events: &mut TerminalEvents) -> TurnOutcome {
        let mut session = self
            .session
            .take()
            .expect("the session is only away while a turn runs");
        let (mut scaffold, mut block_rx) = TurnScaffold::start(&mut session);
        let mut job = scaffold.launch().spawn_compact(session, focus);
        let ui = &mut self.ui;
        ui.reconcile_size();
        let started = Instant::now();
        ui.status = Some(Status::compacting());
        ui.publish_working_activity(scaffold.ide);
        ui.draw_with_queue(|| block_rx.len());
        let mut ticker = tokio::time::interval(FRAME_TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut size_poll = tokio::time::interval(SIZE_POLL);
        size_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut last_draw = Instant::now();
        let mut priority = TurnPriorityState::default();
        let joined = loop {
            let ui_exiting = ui.exit.is_some();
            let ide = scaffold.ide;
            tokio::select! {
                biased;
                event = poll_turn_priority_event(
                    &mut job,
                    TerminationSignals::delivered(&mut self.signals),
                    events,
                    &priority,
                    ui_exiting,
                    ide,
                    None,
                ) => {
                    let closing = priority.is_closing(ui.exit.is_some());
                    match event {
                        // Queue steers received during compaction so they run on the
                        // next turn instead of being dropped after `receipt: consumed`.
                        TurnPriorityEvent::IdeCommand(Command::Steer { text }) => {
                            if !closing {
                                ui.pending_input.push_queued(Submission {
                                    text,
                                    image_paths: Vec::new(),
                                });
                                ui.draw_with_queue(|| block_rx.len());
                                last_draw = Instant::now();
                            }
                        }
                        TurnPriorityEvent::IdeCommand(Command::Notice { text }) => {
                            if !closing {
                                scaffold.hold_notice(text);
                            }
                        }
                        other => match apply_turn_priority_event(
                            other,
                            ui,
                            &mut scaffold,
                            ide,
                            &mut priority,
                        ) {
                            TurnPriorityOutcome::TurnDone(result) => break *result,
                            TurnPriorityOutcome::Continue { should_draw } => {
                                if should_draw {
                                    ui.draw_with_queue(|| block_rx.len());
                                    last_draw = Instant::now();
                                }
                            }
                        },
                    }
                }
                Some(first_block) = block_rx.recv() => {
                    let mut processed = 0usize;
                    let mut next = Some(first_block);
                    while let Some(block) = next.take() {
                        ui.block(block);
                        processed += 1;
                        if processed >= BLOCK_COALESCE_BATCH {
                            break;
                        }
                        next = block_rx.try_recv().ok();
                    }
                    if last_draw.elapsed() >= STREAM_FRAME_INTERVAL {
                        ui.draw_with_queue(|| block_rx.len());
                        last_draw = Instant::now();
                    }
                }
                _ = size_poll.tick() => if ui.tend_terminal() {
                    ui.draw_with_queue(|| block_rx.len());
                    last_draw = Instant::now();
                },
                _ = ticker.tick() => {
                    if let Some(status) = ui.status.as_mut() {
                        status.set_elapsed(started.elapsed());
                    }
                    ui.publish_working_activity(scaffold.ide);
                    ui.draw_with_queue(|| block_rx.len());
                    last_draw = Instant::now();
                }
            }
        };
        let (outcome, lost_session) = match joined {
            Ok((session, outcome)) => {
                self.session = Some(session);
                (outcome, false)
            }
            Err(error) => (Err(format!("compact task ended: {error}")), true),
        };
        let ui = &mut self.ui;
        scaffold.drain(&mut block_rx, |block| ui.block(block));
        let cancelled = matches!(outcome, Ok(CompactReport::Cancelled));
        ui.status = None;
        ui.publish_working_activity(scaffold.ide);
        scaffold.finish(&outcome);
        match &outcome {
            Ok(report) => ui.note(report.level(), &report.note()),
            Err(error) => ui.note(SystemLevel::Error, &format!("compact failed: {error}")),
        }
        if let Some(reason) = priority.close_requested.take() {
            self.close_requested = Some(reason);
        }
        if priority.exit_after || lost_session {
            ui.exit = Some(ExitReason::UserExit);
        }
        if !lost_session {
            // As a turn ends: the redraw first (t-167273).
            self.redraw_in_chosen_theme();
            self.drain_deferred();
        }
        self.ui.draw_with_queue(|| block_rx.len());
        TurnOutcome {
            summary: None,
            error: outcome.err(),
            permission_blocked: false,
            question_blocked: false,
            cancelled,
        }
    }
}

/// 하위 에이전트 보고 셀의 호출 id — 묶임 판정에 안 쓰이는 자리표다.
impl Ui {
    /// 방금 파킹된 프롬프트에 채널의 `prompt_id` 를 얹는다(이미 있으면 그대로).
    ///
    /// Only then does the question a move named take the keys typed on the
    /// way: one that moves on, sends or declines takes it down in the window
    /// as well (검수 3). Anything else parked drops them.
    fn tag_parked(&mut self, published: Option<u64>) {
        let Some(parked) = self.parked.as_mut() else {
            return;
        };
        if parked.prompt_id.is_none() {
            parked.prompt_id = published;
        }
        let question = matches!(parked.prompt, PendingPrompt::Question(_));
        let Some(held) = self.moving_keys.take().filter(|_| question) else {
            return;
        };
        for key in held {
            // A key that moved again holds the rest for the next question.
            if self.parked.is_none() {
                if let Some(again) = self.moving_keys.as_mut() {
                    again.push(key);
                    continue;
                }
            }
            self.parked_key(key);
        }
    }

    fn block_deferred_text_delta(&mut self, id: u64, text: &str) {
        self.displayed_mode_notice = None;
        self.take_text_delta(id, text, false, false);
        self.count_steps();
    }

    fn flush_deferred_text_let_out(&mut self, deferred: &mut bool) {
        if *deferred {
            self.let_out(super::reveal::now());
            *deferred = false;
        }
    }

    fn text_ready_for_first_draw(&mut self) -> bool {
        if self.segment_drawn != 0 {
            return false;
        }
        let Segment::Text(_, stream) = &mut self.segment else {
            return false;
        };
        stream.refresh_unfinished();
        stream.drawn() > 0
    }

    fn waiting_prompt(&self) -> Option<(u64, PromptKind)> {
        self.parked.as_ref().and_then(|parked| {
            let kind = match &parked.prompt {
                PendingPrompt::Permission(_) => PromptKind::Permission,
                PendingPrompt::Question(_) => PromptKind::Question,
            };
            parked.prompt_id.map(|id| (id, kind))
        })
    }

    fn dismiss_parked_prompt(&mut self, ide: Option<&events::EventsChannel>) {
        if let Some(parked) = self.parked.take() {
            retire_prompt_on(ide, parked.prompt_id, ResolvedBy::Dismissed);
            parked.prompt.dismiss();
        }
    }

    fn cancel_turn_prompts(&mut self, ide: Option<&events::EventsChannel>) {
        let Some(parked) = self.parked.take() else {
            self.turn_prompt_guard = TurnPromptGuard::TurnCancelled;
            return;
        };
        let keys = CancelledPromptKeys::for_screen(&parked.screen);
        let is_question = matches!(parked.screen, ParkedScreen::Question(_));
        retire_prompt_on(ide, parked.prompt_id, ResolvedBy::Dismissed);
        parked.prompt.dismiss();
        if is_question {
            self.composer.clear();
            if let Some(aside) = self.question_aside.take() {
                self.composer.restore_submission(aside);
            }
        }
        self.turn_prompt_guard =
            keys.map_or(TurnPromptGuard::TurnCancelled, TurnPromptGuard::PromptCancelled);
    }

    fn consume_cancelled_prompt_key(&mut self, key: KeyEvent, keep_turn_cancelled: bool) -> bool {
        let TurnPromptGuard::PromptCancelled(keys) = self.turn_prompt_guard else {
            return false;
        };
        self.turn_prompt_guard = if keep_turn_cancelled {
            TurnPromptGuard::TurnCancelled
        } else {
            TurnPromptGuard::Active
        };
        keys.matches(key)
    }

    fn clear_cancelled_prompt_keys(&mut self, keep_turn_cancelled: bool) {
        if matches!(self.turn_prompt_guard, TurnPromptGuard::PromptCancelled(_)) {
            self.turn_prompt_guard = if keep_turn_cancelled {
                TurnPromptGuard::TurnCancelled
            } else {
                TurnPromptGuard::Active
            };
        }
    }

    fn dismiss_incoming_prompt(
        &mut self,
        block: RenderBlock,
        published: Option<u64>,
    ) -> Option<RenderBlock> {
        let prompt = match block {
            RenderBlock::PermissionPrompt(prompt) => PendingPrompt::Permission(prompt),
            RenderBlock::UserQuestionPrompt(prompt) => PendingPrompt::Question(prompt),
            other => return Some(other),
        };
        self.displayed_mode_notice = None;
        self.words_newest = None;
        self.close_segment();
        events::retire_prompt(published, ResolvedBy::Dismissed);
        prompt.dismiss();
        self.count_steps();
        None
    }

    fn apply_turn_drain_and_outcome(
        &mut self,
        drain: impl FnOnce(&mut dyn FnMut(RenderBlock)),
        session_id: &str,
        last_assistant: &mut String,
        previous_last_answer: &str,
        outcome: &Result<runtime::TurnSummary, TurnAborted>,
    ) {
        let mut handle = |block| {
            self.observe(&block, session_id, last_assistant);
            if let Some(block) = self.dismiss_incoming_prompt(block, None) {
                self.block(block);
            }
        };
        drain(&mut handle);
        match outcome {
            Ok(summary) => self.last_answer = runtime::final_assistant_text(summary),
            Err(_) => previous_last_answer.clone_into(&mut self.last_answer),
        }
    }
}

fn retire_prompt_on(
    ide: Option<&events::EventsChannel>,
    prompt_id: Option<u64>,
    by: ResolvedBy,
) {
    if let (Some(channel), Some(prompt_id)) = (ide, prompt_id) {
        channel.retire_prompt(prompt_id, by);
    }
}

trait TurnControl {
    fn on_interrupt_to_send(&self);
    fn on_cancel_turn(&self);
    fn on_steer(&self, text: String) -> bool;
    fn on_steer_notice(&mut self, text: String);
}

impl TurnControl for TurnScaffold<'_> {
    fn on_interrupt_to_send(&self) {
        self.interrupt_to_send();
    }

    fn on_cancel_turn(&self) {
        self.cancel_turn();
    }

    fn on_steer(&self, text: String) -> bool {
        self.steer(text)
    }

    fn on_steer_notice(&mut self, text: String) {
        self.steer_notice(text);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CancelledPromptKeys {
    Confirm { enter: bool, max_digit: usize },
}

impl CancelledPromptKeys {
    fn for_screen(screen: &ParkedScreen) -> Option<Self> {
        let (enter, max_digit) = match screen {
            ParkedScreen::Dialog(dialog) => (dialog.selected.is_some(), dialog.options.len()),
            ParkedScreen::Question(question) if question.is_review() => (true, 2),
            ParkedScreen::Question(question)
                if question.is_freeform() || question.is_other_input() =>
            {
                (true, 0)
            }
            ParkedScreen::Question(question) => {
                (true, question.other_index.unwrap_or(question.rows.len()))
            }
        };
        (enter || max_digit > 0).then_some(Self::Confirm { enter, max_digit })
    }

    fn matches(self, key: KeyEvent) -> bool {
        let modifiers = KeyModifiers::CONTROL
            | KeyModifiers::ALT
            | KeyModifiers::SUPER
            | KeyModifiers::HYPER
            | KeyModifiers::META;
        if key.modifiers.intersects(modifiers) {
            return false;
        }
        let Self::Confirm { enter, max_digit } = self;
        match key.code {
            KeyCode::Enter => enter,
            KeyCode::Char(ch) if max_digit > 0 => ch
                .to_digit(10)
                .and_then(|digit| usize::try_from(digit).ok())
                .is_some_and(|pick| (1..=max_digit).contains(&pick)),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum TurnPromptGuard {
    #[default]
    Active,
    TurnCancelled,
    PromptCancelled(CancelledPromptKeys),
}

impl TurnPromptGuard {
    const fn is_turn_cancelled(self) -> bool {
        !matches!(self, Self::Active)
    }
}

#[derive(Default)]
struct TurnPriorityState {
    exit_after: bool,
    input_lost: bool,
    terminated: bool,
    close_requested: Option<String>,
}

impl TurnPriorityState {
    fn is_hard_closing(&self) -> bool {
        self.terminated || self.input_lost || self.close_requested.is_some()
    }

    fn is_closing(&self, ui_exiting: bool) -> bool {
        self.exit_after || ui_exiting || self.is_hard_closing()
    }
}

enum TurnPriorityEvent<T> {
    TurnDone(Box<T>),
    Terminated,
    TerminalEvent(Option<std::io::Result<Event>>),
    IdeCommand(Command),
    IdeAnswer(events::Answer),
}

enum TurnPriorityOutcome<T> {
    TurnDone(Box<T>),
    Continue { should_draw: bool },
}

async fn poll_turn_priority_event<T, F, S>(
    turn: &mut F,
    termination: impl std::future::Future<Output = ()>,
    events: &mut S,
    state: &TurnPriorityState,
    ui_exiting: bool,
    ide: Option<&events::EventsChannel>,
    waiting: Option<(u64, PromptKind)>,
) -> TurnPriorityEvent<T>
where
    F: std::future::Future<Output = T> + Unpin,
    S: futures_util::Stream<Item = std::io::Result<Event>> + Unpin,
{
    let closing = state.is_closing(ui_exiting);
    let hard_closing = state.is_hard_closing();
    tokio::select! {
        biased;
        result = turn => TurnPriorityEvent::TurnDone(Box::new(result)),
        () = termination, if !hard_closing => TurnPriorityEvent::Terminated,
        command = events::next_stop_command(ide), if !hard_closing => TurnPriorityEvent::IdeCommand(command),
        // Keyboard input (`Esc`, steer typing) and IDE commands outrank
        // high-rate token deltas so rapid streaming never starves cancellation.
        event = events.next(), if !hard_closing => TurnPriorityEvent::TerminalEvent(event),
        command = events::next_command(ide) => TurnPriorityEvent::IdeCommand(command),
        Some(answer) = events::wait_answer(ide, waiting), if !closing => TurnPriorityEvent::IdeAnswer(answer),
    }
}

fn apply_turn_ide_command(
    command: Command,
    ui: &mut Ui,
    turn: &mut impl TurnControl,
    ide: Option<&events::EventsChannel>,
    state: &mut TurnPriorityState,
) -> bool {
    let hard_closing = state.is_hard_closing();
    let closing = state.is_closing(ui.exit.is_some());
    match command {
        Command::ConversationAction { ticket, .. } => {
            crate::ide::events::refuse_conversation_action(ticket);
            false
        }
        // A release (the parent read an answer) never ends a turn:
        // the one running is the next word the parent steered in,
        // and its own answer will be released in its turn.
        Command::Close { reason }
            if crate::teammate::close_reason_from(&reason).is_release() =>
        {
            false
        }
        _ if hard_closing => false,
        Command::CancelTurn { .. } => {
            // IDE 의 Stop — Esc 와 같은 길.
            ui.cancel_turn_prompts(ide);
            turn.on_cancel_turn();
            true
        }
        // The parent closes this teammate mid-turn (t-2513 §2.2):
        // the turn ends the way Stop ends it, and the reason is
        // kept for the closing document the teammate loop writes.
        Command::Close { reason } => {
            ui.dismiss_parked_prompt(ide);
            ui.turn_prompt_guard = TurnPromptGuard::TurnCancelled;
            state.close_requested = Some(reason);
            turn.on_cancel_turn();
            true
        }
        _ if closing => false,
        // The window's notice goes into the running turn as a
        // steer does, and is reclaimed back onto the channel if
        // the turn ends before draining it (t-75726).
        Command::Steer { text } => {
            let _ = turn.on_steer(text);
            false
        }
        Command::Notice { text } => {
            turn.on_steer_notice(text);
            false
        }
        // The turn runs on; its own list opens over it (t-167212).
        Command::OpenRun { id } => {
            let progress = ui.subagent_progress.clone();
            ui.open_run(progress, &id);
            true
        }
        Command::AccountSwitch { label } => {
            ui.note(
                SystemLevel::Info,
                &crate::status_format::account_switch_notice(&label),
            );
            true
        }
    }
}

fn apply_turn_priority_event<T>(
    event: TurnPriorityEvent<T>,
    ui: &mut Ui,
    turn: &mut impl TurnControl,
    ide: Option<&events::EventsChannel>,
    state: &mut TurnPriorityState,
) -> TurnPriorityOutcome<T> {
    let hard_closing = state.is_hard_closing();
    let closing = state.is_closing(ui.exit.is_some());
    let mut should_draw = false;
    match event {
        TurnPriorityEvent::TurnDone(result) => return TurnPriorityOutcome::TurnDone(result),
        TurnPriorityEvent::Terminated => {
            // The same road as Esc followed by exit: the turn is
            // cancelled now and the session ends once it has folded.
            ui.dismiss_parked_prompt(ide);
            state.terminated = true;
            state.exit_after = true;
            ui.exit = Some(ExitReason::UserExit);
            if !hard_closing {
                turn.on_cancel_turn();
            }
        }
        TurnPriorityEvent::TerminalEvent(raw_event) => match raw_event {
            Some(Ok(Event::Resize(cols, rows))) => {
                ui.resize(cols, rows);
                should_draw = true;
            }
            Some(Ok(Event::Key(key)))
                if closing && !hard_closing && key.kind != KeyEventKind::Release =>
            {
                if ui.swallow_late_osc_reply(&key) {
                    should_draw = true;
                } else if ui.is_turn_cancel_key(&key) {
                    ui.dismiss_parked_prompt(ide);
                    turn.on_cancel_turn();
                    ui.note(SystemLevel::Info, "interrupted");
                    should_draw = true;
                }
            }
            Some(Ok(_)) if closing => {}
            Some(Ok(terminal_event)) => {
                should_draw = ui.turn_event(&terminal_event, turn, &mut state.exit_after);
            }
            Some(Err(_)) | None => {
                state.input_lost = true;
                ui.dismiss_parked_prompt(ide);
                state.exit_after = true;
                ui.exit = Some(ExitReason::UserExit);
                if !hard_closing {
                    turn.on_cancel_turn();
                }
            }
        },
        TurnPriorityEvent::IdeCommand(command) => {
            should_draw = apply_turn_ide_command(command, ui, turn, ide, state);
        }
        TurnPriorityEvent::IdeAnswer(answer) if !closing => {
            // IDE 모달이 먼저 답했다 — 패인의 다이얼로그를 그 답으로 닫는다.
            if let Some(parked) = ui.parked.take() {
                let resolved = events::resolve_pending(parked.prompt, &answer);
                retire_prompt_on(
                    ide,
                    parked.prompt_id,
                    if resolved { ResolvedBy::Ide } else { ResolvedBy::Dismissed },
                );
                ui.give_back_question_aside();
                ui.note(SystemLevel::Info, "answered in the IDE");
                should_draw = true;
            }
        }
        TurnPriorityEvent::IdeAnswer(_) => {}
    }
    TurnPriorityOutcome::Continue { should_draw }
}

#[cfg(test)]
thread_local! {
    static TEST_STREAM_PUSHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct TurnBlockBatchContext<'a> {
    session_id: &'a str,
    last_assistant: &'a mut String,
    autonomous_writes: bool,
    closing: bool,
    permission_blocked: &'a mut bool,
    question_blocked: &'a mut bool,
    last_draw: Instant,
    now: Option<Instant>,
}

/// Absorbs up to `BLOCK_COALESCE_BATCH` queued `RenderBlock` items in one wake.
///
/// Contiguous plain `TextDelta { done: false }` pieces of the same `id` after
/// the first keep per-piece `observe`, `publish`, `passport_gate`,
/// `transcript_answer`, and `reveal.push` timing while deferring repeated
/// `let_out` markdown pushes until the batch ends or a boundary arrives.
/// Returns `true` when the frame should be drawn immediately.
fn process_turn_block_batch(
    ui: &mut Ui,
    first_block: RenderBlock,
    block_rx: &mut tokio::sync::mpsc::Receiver<RenderBlock>,
    ctx: &mut TurnBlockBatchContext<'_>,
    mut publish: impl FnMut(&RenderBlock) -> Option<u64>,
    mut cancel_turn: impl FnMut(),
) -> bool {
    let mut urgent = false;
    let mut first_visible_text = false;
    let mut processed = 0usize;
    let mut active_text_id: Option<u64> = None;
    let mut deferred_let_out = false;
    let mut next = Some(first_block);
    while let Some(block) = next.take() {
        let is_permission = matches!(&block, RenderBlock::PermissionPrompt(_));
        let is_question = matches!(&block, RenderBlock::UserQuestionPrompt(_));
        let matches_open_text = matches!(
            (&block, active_text_id),
            (RenderBlock::TextDelta { id, done: false, .. }, Some(open)) if id.0 == open
        );
        if !matches_open_text {
            ui.flush_deferred_text_let_out(&mut deferred_let_out);
            if active_text_id.is_some() && ui.text_ready_for_first_draw() {
                first_visible_text = true;
            }
            active_text_id = None;
        }
        ui.observe(&block, ctx.session_id, ctx.last_assistant);
        let dismiss_late_prompt = !ctx.autonomous_writes
            && (ui.exit.is_some() || ctx.closing || ui.turn_prompt_guard.is_turn_cancelled());
        let block = if dismiss_late_prompt {
            let Some(block) = ui.dismiss_incoming_prompt(block, None) else {
                urgent = true;
                break;
            };
            block
        } else {
            block
        };
        let published = publish(&block);
        if let RenderBlock::TextDelta { id, text, done: false } = block {
            if matches_open_text {
                ui.block_deferred_text_delta(id.0, &text);
                deferred_let_out = true;
            } else {
                ui.block(RenderBlock::TextDelta { id, text, done: false });
                active_text_id = Some(id.0);
            }
        } else {
            let check_closed_first_text = matches!(
                &block,
                RenderBlock::TextDelta { id, done: true, .. }
                    if ui.segment_drawn == 0
                        || !matches!(&ui.segment, Segment::Text(open, _) if *open == id.0)
            );
            let history_before = ui.pending_history.len();
            ui.block(block);
            if check_closed_first_text && ui.pending_history.len() > history_before {
                first_visible_text = true;
            }
        }
        ui.tag_parked(published);
        if ctx.autonomous_writes && (is_permission || is_question) {
            *ctx.permission_blocked |= is_permission;
            *ctx.question_blocked |= is_question;
            if let Some(parked) = ui.parked.take() {
                events::retire_prompt(parked.prompt_id, ResolvedBy::Dismissed);
                parked.prompt.dismiss();
            }
            cancel_turn();
            ui.note(
                SystemLevel::Warn,
                if is_permission {
                    "autonomous turn stopped: approval requires a person"
                } else {
                    "autonomous turn stopped: a question requires a person"
                },
            );
        }
        if is_permission || is_question {
            urgent = true;
            break;
        }
        processed += 1;
        if processed >= BLOCK_COALESCE_BATCH {
            break;
        }
        next = block_rx.try_recv().ok();
    }
    ui.flush_deferred_text_let_out(&mut deferred_let_out);
    if ui.text_ready_for_first_draw() {
        first_visible_text = true;
    }
    let elapsed = ctx
        .now
        .map_or_else(|| ctx.last_draw.elapsed(), |now| now.saturating_duration_since(ctx.last_draw));
    urgent || first_visible_text || elapsed >= STREAM_FRAME_INTERVAL
}

const AGENT_RESULT_ID: &str = "agent-result";

/// 결과 diff 에 경로가 없을 때 쓸 폴백 — preview 가 들고 있는 대상 파일.
fn preview_path(preview: &ToolPreview) -> String {
    match preview {
        ToolPreview::Write { path, .. }
        | ToolPreview::Edit { path, .. }
        | ToolPreview::Read { path, .. } => path.clone(),
        _ => String::new(),
    }
}

const fn hook_reason(reason: ExitReason) -> &'static str {
    match reason {
        ExitReason::UserExit => "exit",
        ExitReason::OutputClosed => "output_closed",
        ExitReason::LoopCompleted => "loop_completed",
        ExitReason::AutonomousLimit => "autonomy_limit",
        ExitReason::Interrupted => "interrupted",
    }
}

/// A text cell whose first bytes spell the passport label — arriving in
/// pieces, as a stream does — shows the reply without the label; a cell that
/// merely starts with a bracket is shown whole, and the hold never delays
/// more than the label's own length.
#[test]
fn an_imitated_passport_label_never_reaches_the_screen() {
    let mut ui = test_ui();
    let ids = BlockIdGen::default();
    let id = ids.next();
    for (text, done) in [("[earlier", false), (" reasoning]\n\n", false), ("Hello there", true)] {
        ui.block(RenderBlock::TextDelta {
            id,
            text: text.to_string(),
            done,
        });
    }
    ui.flush_history();
    let frame = ui.painter.take_frame();
    assert!(!frame.contains("earlier reasoning"), "the label leaked: {frame:?}");
    assert!(frame.contains("Hello there"), "the reply was lost: {frame:?}");
    assert_eq!(ui.last_answer, "Hello there");

    let id = ids.next();
    ui.block(RenderBlock::TextDelta {
        id,
        text: "[note] kept".to_string(),
        done: true,
    });
    ui.flush_history();
    let frame = ui.painter.take_frame();
    assert!(frame.contains("[note] kept"), "a bracket that is not the label was held back: {frame:?}");
}

/// A resumed session draws its earlier answers through the handlers a live turn
/// feeds, so a Markdown link in a saved answer still writes its address around
/// its label (OSC 8) when the transcript is replayed.
#[test]
fn a_resumed_answer_keeps_its_links() {
    let address = "https://gitlab.example.com/group/project/-/merge_requests/489";
    let mut ui = test_ui();
    // `test_ui` draws without colour, which writes the text alone.
    ui.painter = Painter::new(std::io::stdout(), 80, 24, 1, true);
    ui.painter.set_height(1);
    ui.painter.take_frame();
    let saved = core_types::session::ConversationMessage::assistant(vec![
        core_types::session::ContentBlock::Text { text: format!("Merged [!489]({address}).") },
    ]);
    ui.replay(crate::session::plain_session::replay_items_from(&[saved]));
    ui.flush_history();
    let frame = ui.painter.take_frame();
    assert!(
        frame.contains(&format!("\u{1b}]8;;{address}\u{1b}\\!489\u{1b}]8;;\u{1b}\\")),
        "the resumed answer lost its link: {frame:?}"
    );
}

#[test]
fn five_quiet_candidates_collapse_before_scrollback() {
    let mut ui = test_ui();
    for count in 1..=5 {
        ui.begin_quiet_candidate();
        ui.history(&[Line::from_text(format!("discard iteration {count}"))]);
        ui.finish_quiet_candidate("loop-1", true, count, 0);
    }

    assert!(ui.pending_history.is_empty());
    let quiet = ui.quiet_loop_cell.as_ref().expect("one live quiet cell");
    assert_eq!(quiet.lines.len(), 1);
    assert!(quiet.lines[0].plain().contains("quiet ×5"));

    ui.history(&[Line::from_text("next real cell")]);
    let plain: Vec<String> = ui.pending_history.iter().map(Line::plain).collect();
    assert_eq!(plain.len(), 3);
    assert_eq!(plain[0], "");
    assert!(plain[1].contains("quiet ×5"));
    assert_eq!(plain[2], "next real cell");
}

/// The termination signals a session listens for, installed once at start.
///
/// Absent on platforms without them, and absent when tokio cannot register
/// them (a sandbox that forbids signal handlers): then the arms that await
/// them never fire, and the session ends the ways it always could.
struct TerminationSignals {
    #[cfg(unix)]
    terminate: tokio::signal::unix::Signal,
    #[cfg(unix)]
    hangup: tokio::signal::unix::Signal,
}

impl TerminationSignals {
    fn install() -> Option<Self> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let terminate = signal(SignalKind::terminate()).ok()?;
            let hangup = signal(SignalKind::hangup()).ok()?;
            Some(Self { terminate, hangup })
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    /// Resolves when either signal arrives; pends forever when none are
    /// installed, so a `select!` arm on it costs nothing.
    async fn delivered(signals: &mut Option<Self>) {
        match signals {
            #[cfg(unix)]
            Some(signals) => {
                tokio::select! {
                    _ = signals.terminate.recv() => {}
                    _ = signals.hangup.recv() => {}
                }
                // The turn and session hooks may still take time to finish.
                runtime::end_terminal_background_groups();
            }
            _ => std::future::pending::<()>().await,
        }
    }
}

/// The `/theme` picker's rows for `entries`, in their order: a theme's
/// visible name — marked when it is `current`, the slug of the theme in use
/// — and beside it its slug, or for `terminal` what it does: follow the
/// terminal's theme. The named theme in use says it is pinned when `pinned`
/// (it shows here, and a change of the terminal's theme leaves it as it is).
/// A theme whose file held mistakes says how many after its slug, every time
/// the rows are made: the warning lines are said once, and without the mark
/// such a theme reads as a sound one. Made of what it is given alone — no
/// folder is read here.
fn theme_picker_rows(entries: &[ThemeEntry], current: &str, pinned: bool) -> Vec<PickerRow> {
    entries
        .iter()
        .map(|entry| {
            let mut label = entry.label.clone();
            if entry.slug == current {
                label.push_str(" (current)");
            }
            let mut description = if entry.is_terminal {
                super::strings::THEME_TERMINAL_ROW.to_string()
            } else {
                entry.slug.clone()
            };
            if pinned && entry.slug == current && !entry.is_terminal {
                description.push_str(" · ");
                description.push_str(super::strings::THEME_PINNED_ROW);
            }
            if entry.problems > 0 {
                description.push_str(" · ");
                description.push_str(&super::strings::theme_file_problems(entry.problems));
            }
            PickerRow { label, description, swatch: entry.swatch.clone(), badge: entry.tone, dim: false, check: false }
        })
        .collect()
}

/// Whether a key's character goes into the `/theme` picker's query, of
/// which `typed` is there already: a letter, `-` or a blank — and a digit
/// once something is typed, since a theme's name may hold one. With nothing
/// typed a digit picks a row, as in every numbered picker.
fn is_theme_query_char(ch: char, typed: &str) -> bool {
    ch.is_alphabetic() || ch == '-' || ch == ' ' || (ch.is_ascii_digit() && !typed.is_empty())
}

/// A theme's name or a typed query as the `/theme` picker compares them: in
/// lower case, with a blank for a hyphen — `Tokyo Night` and `tokyo-night`
/// are one name.
fn theme_search_key(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|ch| if ch == ' ' { '-' } else { ch })
        .collect()
}

/// Whether `query` finds the theme `entry`: it is in the theme's visible
/// name or slug (substring), or matches its whole tone (`dark` / `light`),
/// compared as `theme_search_key` makes them. An empty query finds every theme.
fn theme_matches(entry: &ThemeEntry, query: &str) -> bool {
    let wanted = theme_search_key(query);
    theme_search_key(&entry.label).contains(&wanted)
        || theme_search_key(&entry.slug).contains(&wanted)
        || entry.tone.is_some_and(|tone| tone == wanted)
}

/// The themes of `all` that `query` finds, in the order they have there.
fn theme_entries_matching(all: &[ThemeEntry], query: &str) -> Vec<ThemeEntry> {
    all.iter()
        .filter(|entry| theme_matches(entry, query))
        .cloned()
        .collect()
}

/// What the screen says once a theme is chosen — by the picker's enter or by
/// `/theme <name>`: the theme, and whatever keeps the choice from showing or
/// from lasting. `not_saved` is the reason the settings file was not written,
/// `visible` whether this terminal can display a named theme, and `env_theme` the
/// run's `ZO_THEME`, which a start reads before the setting.
fn theme_chosen_note(
    chosen: &super::theme::Theme,
    not_saved: Option<&str>,
    visible: bool,
    env_theme: Option<&str>,
) -> (SystemLevel, String) {
    let name = super::theme::shown_name(chosen);
    if let Some(reason) = not_saved {
        return (
            SystemLevel::Error,
            format!("theme → {name} for this session — not saved: {reason}"),
        );
    }
    let mut text = format!("theme → {name}");
    // `terminal` is what a 16-color terminal draws anyway.
    if !visible && !chosen.is_terminal() {
        text.push_str(" — saved; this terminal draws 16 colors, so zo keeps the terminal's own");
    }
    // Where it shows, whether a change of the terminal's theme reaches it.
    if visible {
        text.push_str(" · ");
        text.push_str(if chosen.is_terminal() {
            super::strings::THEME_TERMINAL_ROW
        } else {
            super::strings::THEME_PINNED
        });
    }
    if env_theme.is_some_and(|value| !value.trim().is_empty()) {
        text.push_str(" · ZO_THEME is set and decides the next start");
    }
    (SystemLevel::Info, text)
}

/// Whether the terminal can draw a named theme's colours.
fn named_theme_visible_here() -> bool {
    let level = super::palette::terminal_palette().map_or_else(
        super::palette::color_level_from_env,
        super::palette::TerminalPalette::color_level,
    );
    super::theme::named_theme_visible(level)
}

fn not_in_zo(name: &str) -> String {
    format!("/{name} is not in zo — use zerocode IDE for it (? for shortcuts)")
}

#[cfg(test)]
#[allow(clippy::too_many_lines)] // `Ui` 의 필드마다 한 줄.
fn test_ui() -> Ui {
    let mut painter = Painter::new(std::io::stdout(), 80, 24, 1, false);
    painter.set_height(1);
    painter.take_frame();
    Ui {
        flags: RenderFlags {
            show_thinking: true,
            ..RenderFlags::default()
        },
        painter,
        paint_probe: None,
        composer: Composer::new(),
        pending_input: PendingInputs::default(),
        segment: Segment::None,
        segment_drawn: 0,
        reveal: super::reveal::Reveal::whole(Instant::now()),
        text_closing: false,
        tools: HashMap::new(),
        unseated: VecDeque::new(),
        committed_tool_calls: HashSet::new(),
        tool_cell: None,
        quiet_loop_cell: None,
        quiet_candidate: None,
        had_work_activity: false,
        context_window: ModelWindow::default(),
        turn_agent_count: 0,
        turn_tally: TurnTally::default(),
        displayed_mode_notice: None,
        turn_checks: Vec::new(),
        end_rows: Vec::new(),
        history_tail: HistoryTail::Other,
        deferred: Vec::new(),
        pending_history: Vec::new(),
        passport_gate: PassportGate::default(),
        status: None,
        subagent_progress: Vec::new(),
        subagent_wave: SubagentWave::default(),
        published_activity: PublishedActivity::Never,
        reasoning_scan: None,
        route_fact: None,
        active_effort: None,
        parked: None,
        turn_prompt_guard: TurnPromptGuard::Active,
        moving_keys: None,
        question_aside: None,
        overlay: None,
        recent_models: Vec::new(),
        helper_model: None,
        advisor_model: None,
        selection_scope: SelectionScope::NewSessions,
        helpers_available: true,
        start: None,
        view: super::style::ConversationView::Full,
        thinking_line: false,
        thinking_said: String::new(),
        thinking_row: thinking::HeldRow::default(),
        words_newest: None,
        reasoning_started: None,
        reasoning_about: None,
        start_notes: Vec::new(),
            session_scan: None,
            session_scan_cancel: std::sync::Arc::default(),
            session_page: 0,
        theme_redraw: None,
        said_while_redraw_waits: Vec::new(),
        warnings: warnings::Retained::default(),
        transcript_items: Arc::default(),
        transcript_answer: String::new(),
        transcript_reasoning: None,
        last_answer: String::new(),
        transcript_bytes: 0,
        transcript_evict_cursor: 0,
        redraw_takes_the_record: false,
        popup_selected: 0,
        mentions: Mentions::default(),
        skill_catalog: None,
        callables: None,
        status_line: None,
        file_search: FileSearchManager::new(
            std::env::temp_dir(),
            tokio::sync::mpsc::unbounded_channel().0,
        ),
        mention_rerank: MentionRerank::at(&std::env::temp_dir(), |_| {}),
        reporter: None,
        model: "test-model".to_string(),
        fast: false,
        wire: None,
        login_note: None,
        login_note_for: None,
        effort: String::new(),
        effort_tier: None,
        osc_guard: OscReplyGuard::for_palette_queries(cfg!(unix)),
        ctx_tokens: 0,
        permission_mode: PermissionMode::WorkspaceWrite,
        named_permission_mode: None,
        permission_cell: None,
        cwd: "/test".to_string(),
        session_cwd: std::path::PathBuf::from("/test"),
        settings_path: std::env::temp_dir().join(format!("zo-test-ui-{}.json", std::process::id())),
        footer_location: "/test".to_string(),
        startup_quit_grace_until: None,
        last_interrupt: None,
        session_id: "test-session".to_string(),
        transcript_source: None,
        session_opening: None,
        registry: tools::AgentRegistry::at_root_for_tests("session-test", std::path::Path::new("/tmp")),
        background_shells: runtime::task_registry::LiveBackgroundProcessCount::default(),
        tasks: std::sync::Arc::default(),
        goal: String::new(),
        autonomous: String::new(),
        loops: String::new(),
        usage: TokenUsage::default(),
        usage_known: false,
        exit: None,
    }
}

#[cfg(test)]
#[path = "app_slash_tests.rs"]
mod slash_tests;

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{
        events, format_tool_result_from_raw, preview_summary,
        preview_tool_input, record_transcript_item, test_ui, transcript, BlockIdGen, RenderBlock,
        PublishedActivity, ReplayItem, ToolCallId, ToolCallStatus, AgentResultStatus, Line,
        DROPPED_BODY,
    };
    use serde_json::{Value, json};

    /// 유휴 화면은 프레임을 청하지 않는다 — 움직이는 것이 없으면 틱 팔이
    /// 꺼지고 루프는 다음 키·리사이즈까지 잠든다([`super::Ui::animating`]).
    #[test]
    fn an_idle_screen_asks_for_no_frames() {
        let ui = test_ui();
        assert!(!ui.animating(), "an idle screen asked the frame ticker to run");
    }

    /// A pasted JPEG, GIF or WebP goes to the model under its own media type.
    /// Every attachment used to be labelled `image/png`, whatever it held.
    #[test]
    fn a_pasted_image_is_sent_under_the_media_type_of_its_bytes() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let pixel = image::RgbImage::from_pixel(1, 1, image::Rgb([0, 0, 0]));
        let mut composer = crate::tui::composer::Composer::new();
        for (name, format) in [
            ("photo.jpg", image::ImageFormat::Jpeg),
            ("moving.gif", image::ImageFormat::Gif),
            ("still.webp", image::ImageFormat::WebP),
            ("screen.png", image::ImageFormat::Png),
        ] {
            let path = directory.path().join(name);
            pixel.save_with_format(&path, format).expect("write the test image");
            assert!(
                composer.handle_paste_image_path(path.to_str().expect("UTF-8 path")),
                "{name} attaches as an image"
            );
        }
        let submission = composer.submit();
        let images = super::load_submission_images(&submission.image_paths).expect("read the attachments");
        let sent: Vec<&str> = images.iter().map(|(media_type, _)| media_type.as_str()).collect();
        assert_eq!(sent, ["image/jpeg", "image/gif", "image/webp", "image/png"]);
    }

    /// Bytes no format claims fall back to the file's name, and a name no
    /// decoder here knows falls back to PNG, as before.
    #[test]
    fn an_image_its_bytes_do_not_name_is_labelled_by_its_name_then_as_png() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let named = directory.path().join("cut.jpeg");
        let unnamed = directory.path().join("cut.bin");
        for path in [&named, &unnamed] {
            std::fs::write(path, b"no known header").expect("write the test file");
        }
        let images = super::load_submission_images(&[named, unnamed]).expect("read the attachments");
        let sent: Vec<&str> = images.iter().map(|(media_type, _)| media_type.as_str()).collect();
        assert_eq!(sent, ["image/jpeg", "image/png"]);
    }

    /// 턴 내내 프레임마다 도는 팝업 판정은 컴포저가 `/fast` 를 띄울 수 있을
    /// 때만 모델 카탈로그를 묻는다. 한 번 묻는 일이 설정과 카탈로그 파일을
    /// 디스크에서 읽는 일이라, 스피너 프레임마다 메인 스레드가 파일을 열고
    /// 있었다(2026-09-28 `sample`: 대기 중 메인 스레드 `__open` 의 13/20).
    #[test]
    fn a_frame_asks_the_model_catalog_only_while_fast_could_be_listed() {
        let asked = super::super::fast::state_asks;
        let mut ui = test_ui();
        let before = asked();
        for text in ["", "hello", "/mo", "/fast now"] {
            ui.composer.clear();
            ui.composer.insert_str(text);
            let _ = ui.popup();
        }
        assert_eq!(asked(), before, "a frame read the model catalog");
        ui.composer.clear();
        ui.composer.insert_str("/f");
        let _ = ui.popup();
        assert!(asked() > before, "a composer that could list /fast must ask whether it may");
    }

    fn running_helper(
        id: &str,
        label: &str,
        activity: &str,
        tool_calls: u64,
        elapsed: u64,
    ) -> crate::session::subagent_progress::SubagentProgress {
        crate::session::subagent_progress::SubagentProgress {
            agent_id: id.to_string(),
            tool_call_id: Some("workflow-1".to_string()),
            label: label.to_string(),
            model: None,
            effort: None,
            activity: activity.to_string(),
            recent_tools: vec![activity.to_string()],
            tool_calls,
            output_tail: String::new(),
            started_epoch: 100,
            elapsed: Duration::from_secs(elapsed),
            no_new_output_for: None,
            transcript_path: None,
            pane: None,
            last_receipt: None,
            in_tool: false,
            report: None,
            ledger: false,
            ledger_stop: None,
            sidekick: false,
        }
    }

    #[test]
    fn a_workflow_wave_has_a_summary_and_one_row_per_running_helper() {
        let mut ui = test_ui();
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(12)));
        ui.set_subagent_progress(vec![
            running_helper("agent-a", "scout", "Read · src/tui/view.rs", 3, 9),
            running_helper("agent-b", "reviewer", "Bash · cargo test", 1, 4),
        ]);

        let details = &ui.status.as_ref().expect("working status").details;
        assert_eq!(
            details,
            &[
                "agents 2 · running 2 · done 0",
                "scout · 3 tool uses · 9s · Read · tui/view.rs",
                "reviewer · 1 tool use · 4s · Bash · cargo",
            ]
        );
    }

    /// Two helpers at work, painted whole on a pane of `cols`×`rows`: while
    /// their spawn cell is live, and after their spawns came back `running`
    /// and the parent went on. What a person sees, row by row.
    fn running_helper_screens(cols: u16, rows: u16) -> [(&'static str, Vec<String>); 2] {
        use crate::tui::test_screen::TestScreen;
        let mut ui = test_ui();
        ui.painter = super::super::painter::Painter::new(std::io::stdout(), cols, rows, 1, false);
        ui.painter.set_height(1);
        ui.painter.take_frame();
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(12)));
        let ids = BlockIdGen::default();
        announce_agent(&mut ui, &ids, "toolu_scout", "survey the parser");
        announce_agent(&mut ui, &ids, "toolu_review", "review the footer");
        let mut scout = running_helper("agent-a", "survey the parser", "Read · src/tui/view.rs", 3, 9);
        scout.tool_call_id = Some("toolu_scout".to_string());
        let mut review = running_helper("agent-b", "review the footer", "Bash · cargo test", 1, 4);
        review.tool_call_id = Some("toolu_review".to_string());
        ui.set_subagent_progress(vec![scout.clone(), review.clone()]);
        let mut screen = TestScreen::new(cols, rows);
        let live = painted(&mut ui, &mut screen);
        for call in ["toolu_scout", "toolu_review"] {
            ui.block(RenderBlock::ToolResult {
                id: ids.next(),
                tool_call_id: ToolCallId(call.to_string()),
                is_error: false,
                body: format_tool_result_from_raw("Agent", r#"{"status":"running"}"#, false),
            });
        }
        ui.set_subagent_progress(vec![scout, review]);
        let returned = painted(&mut ui, &mut screen);
        [("spawn cell live", live), ("spawns returned, helpers still at work", returned)]
    }

    /// What a person reads while two helpers work (t-164368), on an 80x24 and
    /// a 100x36 pane: each helper is said once — in its live spawn cell, else
    /// in its row under `Working` — and the run list under the footer does
    /// not name it again. A run of blank rows is squeezed to one: what is
    /// said on which row, in what order, is the contract; the empty space
    /// between the cells and the composer is the painter's.
    #[test]
    fn running_helpers_on_screen() {
        use std::fmt::Write as _;
        let mut out = String::new();
        for (cols, rows) in [(80, 24), (100, 36)] {
            for (scene, shown) in running_helper_screens(cols, rows) {
                let mut kept: Vec<&str> = Vec::new();
                for row in shown.iter().map(|row| row.trim_end()) {
                    if !(row.is_empty() && kept.last().is_some_and(|last| last.is_empty())) {
                        kept.push(row);
                    }
                }
                let _ = writeln!(out, "=== {cols}x{rows}: {scene} ===\n{}\n", kept.join("\n").trim_end());
            }
        }
        if let Ok(path) = std::env::var("ZO_DUMP_HELPER_SCENES") {
            let _ = std::fs::write(path, &out);
        }
        assert_eq!(out, RUNNING_HELPERS_ON_SCREEN, "the screens moved:\n{out}");
    }

    const RUNNING_HELPERS_ON_SCREEN: &str = r"=== 80x24: spawn cell live ===

⠋ Spawn(agent [general-purpose])
  ⎿ survey the parser · 3 tool uses · 9s · Read · tui/view.rs
⠋ Spawn(agent [general-purpose])
  ⎿ review the footer · 1 tool use · 4s · Bash · cargo

✻ Working (12s · esc to interrupt)
  ⎿ agents 2 · running 2 · done 0

╭──────────────────────────────────────────────────────────────────────────────╮
│› Ask zo to do anything                                                       │
╰──────────────────────────────────────────────────────────────────────────────╯
  test-model · /test
  esc stop · ctrl+o fold · ctrl+t transcript · ? shortcuts

=== 80x24: spawns returned, helpers still at work ===

⏺ Spawn(agent [general-purpose])
  ⎿ survey the parser
⏺ Spawn(agent [general-purpose])
  ⎿ review the footer

✻ Working (12s · esc to interrupt)
  ⎿ agents 2 · running 2 · done 0
  ⎿ survey the parser · 3 tool uses · 9s · Read · tui/view.rs
  ⎿ review the footer · 1 tool use · 4s · Bash · cargo

╭──────────────────────────────────────────────────────────────────────────────╮
│› Ask zo to do anything                                                       │
╰──────────────────────────────────────────────────────────────────────────────╯
  test-model · /test
  esc stop · ctrl+o fold · ctrl+t transcript · ? shortcuts

=== 100x36: spawn cell live ===

⠋ Spawn(agent [general-purpose])
  ⎿ survey the parser · 3 tool uses · 9s · Read · tui/view.rs
⠋ Spawn(agent [general-purpose])
  ⎿ review the footer · 1 tool use · 4s · Bash · cargo

✻ Working (12s · esc to interrupt)
  ⎿ agents 2 · running 2 · done 0

╭──────────────────────────────────────────────────────────────────────────────────────────────────╮
│› Ask zo to do anything                                                                           │
╰──────────────────────────────────────────────────────────────────────────────────────────────────╯
  test-model · /test
  esc stop · ctrl+o fold · ctrl+t transcript · ? shortcuts

=== 100x36: spawns returned, helpers still at work ===

⏺ Spawn(agent [general-purpose])
  ⎿ survey the parser
⏺ Spawn(agent [general-purpose])
  ⎿ review the footer

✻ Working (12s · esc to interrupt)
  ⎿ agents 2 · running 2 · done 0
  ⎿ survey the parser · 3 tool uses · 9s · Read · tui/view.rs
  ⎿ review the footer · 1 tool use · 4s · Bash · cargo

╭──────────────────────────────────────────────────────────────────────────────────────────────────╮
│› Ask zo to do anything                                                                           │
╰──────────────────────────────────────────────────────────────────────────────────────────────────╯
  test-model · /test
  esc stop · ctrl+o fold · ctrl+t transcript · ? shortcuts

";

    /// A helper quiet past the bar outside any tool call is said to be
    /// possibly stuck, with the one place to stop or message just it
    /// (t-11354); one quiet inside a long tool call is only quiet.
    #[test]
    fn a_helper_row_quiet_outside_any_tool_says_it_may_be_stuck_and_where_to_reach_it() {
        let mut ui = test_ui();
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(12)));
        let quiet = Some(Duration::from_secs(33 * 60 + 34));
        let mut silent = running_helper("agent-a", "board3d-impl", "working", 41, 2014);
        silent.no_new_output_for = quiet;
        let mut in_a_tool = running_helper("agent-b", "harness", "Bash · node ui/tests/board.mjs", 3, 2014);
        in_a_tool.no_new_output_for = quiet;
        in_a_tool.in_tool = true;
        ui.set_subagent_progress(vec![silent, in_a_tool]);

        let details = &ui.status.as_ref().expect("working status").details;
        assert_eq!(
            details[1],
            "board3d-impl · 41 tool uses · 33m 34s · working · no new output for 33m 34s · may be stuck — alt+a to stop or message it"
        );
        assert!(
            details[2].ends_with("no new output for 33m 34s"),
            "a helper inside a tool call is working: {}",
            details[2]
        );
    }

    #[test]
    fn helper_elapsed_repaints_are_not_mistaken_for_tool_events() {
        use crate::autonomy::limits::DEFAULT_QUIET_AFTER_SECS;

        let mut ui = test_ui();
        ui.status = Some(crate::tui::view::Status::working(Duration::ZERO));
        let mut helper = running_helper("agent-a", "scout", "Read · src/lib.rs", 1, 0);
        ui.set_subagent_progress(vec![helper.clone()]);

        ui.status.as_mut().expect("working status").elapsed =
            Duration::from_secs(DEFAULT_QUIET_AFTER_SECS);
        helper.elapsed = Duration::from_secs(DEFAULT_QUIET_AFTER_SECS);
        ui.set_subagent_progress(vec![helper.clone()]);
        assert!(
            ui.status
                .as_ref()
                .expect("working status")
                .line(120)
                .plain()
                .contains("quiet 1m 00s")
        );

        helper.tool_calls += 1;
        helper.activity = "Grep · Status".to_string();
        ui.set_subagent_progress(vec![helper]);
        assert!(
            !ui.status
                .as_ref()
                .expect("working status")
                .line(120)
                .plain()
                .contains("quiet")
        );
    }

    #[test]
    fn working_tool_fact_maps_to_the_session_status_activity_shape() {
        let mut ui = test_ui();
        let mut status = crate::tui::view::Status::working(Duration::from_secs(3));
        status.note_tool_started(
            "toolu_read",
            "Read",
            Some("workspace/crates/zo-ide/src/tui/view.rs"),
        );
        status.elapsed = Duration::from_secs(10);
        ui.status = Some(status);

        ui.publish_working_activity(None);
        let PublishedActivity::Value(Some(activity)) = &ui.published_activity else {
            panic!("published activity missing");
        };
        assert_eq!(activity.verb, "read");
        assert_eq!(activity.target.as_deref(), Some("tui/view.rs"));
        assert_eq!(activity.phase, "started");
        assert_eq!(activity.elapsed_secs, 7);
    }

    // ---- hook road vs channel road (t-2550) ------------------------------
    //
    // The window reads a `PreToolUse` as claude's "the agent reached for a
    // tool": the pane turns Working and any parked approval or question is
    // dropped. So the hook road may carry REAL tool starts only, one per call
    // id, while seconds, waits, retries and quiet stretches ride the channel.

    fn ev(event: &str, tool_name: &str) -> (String, String) {
        (event.to_string(), tool_name.to_string())
    }

    /// The hook stream one screen sequence produced, as `(event, tool_name)`.
    fn hook_events(
        captured: &std::sync::Arc<std::sync::Mutex<Vec<crate::ide::reporter::HookEnvelope>>>,
    ) -> Vec<(String, String)> {
        captured
            .lock()
            .expect("hook capture")
            .iter()
            .map(|envelope| {
                ev(
                    &envelope.hook_event_name,
                    envelope.payload["tool_name"].as_str().unwrap_or_default(),
                )
            })
            .collect()
    }

    fn hooked_ui() -> (
        super::Ui,
        std::sync::Arc<std::sync::Mutex<Vec<crate::ide::reporter::HookEnvelope>>>,
    ) {
        let mut ui = test_ui();
        let (reporter, captured) = crate::ide::reporter::HookReporter::capturing();
        ui.reporter = Some(reporter);
        ui.status = Some(crate::tui::view::Status::working(Duration::ZERO));
        (ui, captured)
    }

    fn tool_call(ids: &BlockIdGen, call_id: &str, name: &str, input: &Value) -> RenderBlock {
        let preview = preview_tool_input(name, input);
        let summary = preview_summary(&preview);
        RenderBlock::ToolCall {
            id: ids.next(),
            tool_call_id: ToolCallId(call_id.to_string()),
            name: name.to_string(),
            summary,
            preview,
            input_print: Some(super::tool_input_print(input)),
            status: ToolCallStatus::Running,
        }
    }

    fn permission_prompt(
        ids: &BlockIdGen,
        call_id: &str,
        tool_name: &str,
    ) -> (
        RenderBlock,
        tokio::sync::oneshot::Receiver<runtime::message_stream::PermissionDecision>,
    ) {
        use runtime::message_stream::types::{PermissionChoice, PermissionPrompt};
        use runtime::message_stream::PermissionDecision;

        let (responder, decision) = tokio::sync::oneshot::channel();
        let block = RenderBlock::PermissionPrompt(PermissionPrompt {
            id: ids.next(),
            tool_call_id: ToolCallId(call_id.to_string()),
            file_target: None,
            tool_name: tool_name.to_string(),
            reasoning: "writes outside the workspace".to_string(),
            audit_hint: None,
            risk_level: None,
            choices: vec![
                PermissionChoice {
                    key: 'y',
                    label: "Allow once".to_string(),
                    decision: PermissionDecision::AllowOnce,
                },
                PermissionChoice {
                    key: 'n',
                    label: "Deny".to_string(),
                    decision: PermissionDecision::Deny,
                },
            ],
            person_only: false,
            question: None,
            responder,
        });
        (block, decision)
    }

    /// A block arriving the way the turn loop delivers one: observed for the
    /// hook road, consumed by the screen, then the channel fact refreshed.
    fn arrive(ui: &mut super::Ui, block: RenderBlock) {
        let mut last_assistant = String::new();
        ui.observe(&block, "session-a", &mut last_assistant);
        ui.block(block);
        ui.publish_working_activity(None);
    }

    /// The turn ticker landing on one elapsed second.
    fn tick(ui: &mut super::Ui, elapsed_secs: u64) {
        ui.status.as_mut().expect("working status").elapsed = Duration::from_secs(elapsed_secs);
        ui.publish_working_activity(None);
    }

    fn published_card(ui: &super::Ui) -> Option<events::ActivityCard> {
        match &ui.published_activity {
            PublishedActivity::Value(card) => card.clone(),
            PublishedActivity::Never => None,
        }
    }

    #[test]
    fn a_tool_start_hooks_once_per_call_id_not_per_target_or_repaint() {
        let (mut ui, captured) = hooked_ui();
        let ids = BlockIdGen::default();
        let read = json!({ "file_path": "workspace/crates/zo-ide/src/tui/view.rs" });

        arrive(&mut ui, tool_call(&ids, "toolu_1", "Read", &read));
        // The same call seen again — its status moved — is not a second start.
        arrive(&mut ui, tool_call(&ids, "toolu_1", "Read", &read));
        // A second real Read of the same file is a second call.
        arrive(&mut ui, tool_call(&ids, "toolu_2", "Read", &read));

        assert_eq!(
            hook_events(&captured),
            [ev("PreToolUse", "Read"), ev("PreToolUse", "Read")]
        );
        let posted = captured.lock().expect("hook capture");
        // The real tool name; the id the runtime minted for each call, which is
        // what tells two reads of one file apart and what the call's end will
        // say again (t-31715); the call's whole file in Claude's spelling, which
        // the window's file tree resolves (the compact tail the working line
        // shows stays in the activity fact beside it); and the same started
        // fact the channel says — at second zero, where a start is.
        assert_eq!(posted[0].payload["tool_use_id"], "toolu_1");
        assert_eq!(posted[1].payload["tool_use_id"], "toolu_2");
        assert_eq!(
            posted[0].payload["tool_input"],
            json!({ "file_path": "workspace/crates/zo-ide/src/tui/view.rs" })
        );
        assert_eq!(
            posted[0].payload["activity"],
            json!({
                "verb": "read",
                "target": "tui/view.rs",
                "phase": "started",
                "elapsed_secs": 0
            })
        );
    }

    /// The blocks the runtime's own stream parser makes of one tool call:
    /// streamed — a start with no input yet, the input, the stop — or given
    /// whole at its start, as a provider that does not stream gives it. A hook
    /// test fed these reads what a real call gives the screen, not a block the
    /// test put together.
    fn parsed_call(ids: &BlockIdGen, call_id: &str, name: &str, input: &Value, streamed: bool) -> Vec<RenderBlock> {
        use api::{
            ContentBlockDelta, ContentBlockDeltaEvent, ContentBlockStartEvent, ContentBlockStopEvent,
            OutputContentBlock, StreamEvent,
        };
        let start = |input: Value| {
            StreamEvent::ContentBlockStart(ContentBlockStartEvent {
                index: 0,
                content_block: OutputContentBlock::ToolUse { id: call_id.to_string(), name: name.to_string(), input },
            })
        };
        let mut events = Vec::new();
        if streamed {
            events.push(start(json!({})));
            events.push(StreamEvent::ContentBlockDelta(ContentBlockDeltaEvent {
                index: 0,
                delta: ContentBlockDelta::InputJsonDelta { partial_json: input.to_string() },
            }));
        } else {
            events.push(start(input.clone()));
        }
        events.push(StreamEvent::ContentBlockStop(ContentBlockStopEvent { index: 0 }));
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(async {
                let (out, mut made) = tokio::sync::mpsc::channel(8);
                let mut parser = runtime::message_stream::anthropic::parser::StreamParser::new();
                for event in events {
                    parser.handle_event(event, &out, ids).await.expect("the call parses");
                }
                drop(out);
                let mut blocks = Vec::new();
                while let Some(block) = made.recv().await {
                    blocks.push(block);
                }
                blocks
            })
    }

    /// The tool starts the hook road posted, by their payloads.
    fn tool_starts(
        captured: &std::sync::Arc<std::sync::Mutex<Vec<crate::ide::reporter::HookEnvelope>>>,
    ) -> Vec<Value> {
        captured
            .lock()
            .expect("hook capture")
            .iter()
            .filter(|envelope| envelope.hook_event_name == "PreToolUse")
            .map(|envelope| envelope.payload.clone())
            .collect()
    }

    /// The window's step gate counts a call as rework when it is the call just
    /// before it, and zo's `tool_input` is the compact one its working line
    /// shows: a command's first word, a file without the offset it is read at.
    /// So a start also carries a print of the call's whole input, made where
    /// the runtime holds it. Two greps that differ after their first word, and
    /// one file read at offsets 0 and 480, keep the `tool_input` they had and
    /// differ in their print.
    #[test]
    fn calls_alike_on_the_working_line_differ_in_their_print() {
        use crate::ide::reporter::INPUT_PRINT_KEY;

        let (mut ui, captured) = hooked_ui();
        let ids = BlockIdGen::default();
        let file = "/repo/zo-ide/crates/zo-ide/src/tui/tables.rs";
        for (call_id, name, input) in [
            ("toolu_1", "bash", json!({ "command": "grep -n a x" })),
            ("toolu_2", "bash", json!({ "command": "grep -n b y" })),
            ("toolu_3", "read_file", json!({ "path": file, "offset": 0, "limit": 480 })),
            ("toolu_4", "read_file", json!({ "path": file, "offset": 480, "limit": 480 })),
        ] {
            for block in parsed_call(&ids, call_id, name, &input, true) {
                arrive(&mut ui, block);
            }
        }

        let starts = tool_starts(&captured);
        assert_eq!(starts.len(), 4, "{starts:?}");
        let print = |at: usize| starts[at][INPUT_PRINT_KEY].as_str().expect("a start carries its print");
        assert_eq!(starts[0]["tool_input"], "grep");
        assert_eq!(starts[1]["tool_input"], "grep");
        assert_ne!(print(0), print(1));
        assert_eq!(starts[2]["tool_input"], json!({ "file_path": file }));
        assert_eq!(starts[3]["tool_input"], json!({ "file_path": file }));
        assert_ne!(print(2), print(3));
    }

    /// The print says what the call is and nothing that changes between two of
    /// the same call: not its id, not a time, not whether the model's input
    /// came streamed or whole.
    #[test]
    fn the_same_call_twice_carries_the_same_print() {
        use crate::ide::reporter::INPUT_PRINT_KEY;

        let (mut ui, captured) = hooked_ui();
        let ids = BlockIdGen::default();
        let input = json!({ "command": "cargo test -p zerocode-core", "timeout": 600 });
        for block in parsed_call(&ids, "toolu_a", "bash", &input, true) {
            arrive(&mut ui, block);
        }
        for block in parsed_call(&ids, "toolu_b", "bash", &input, false) {
            arrive(&mut ui, block);
        }

        let starts = tool_starts(&captured);
        assert_eq!(starts.len(), 2, "{starts:?}");
        assert_ne!(starts[0]["tool_use_id"], starts[1]["tool_use_id"]);
        let print = starts[0][INPUT_PRINT_KEY].as_str().expect("a start carries its print");
        assert_eq!(starts[1][INPUT_PRINT_KEY], print);
    }

    /// The print rides beside what the window already reads and changes none
    /// of it: a start's `tool_input` and `activity` are what they were, and an
    /// end carries no print at all.
    #[test]
    fn the_print_leaves_the_rest_of_a_start_and_its_end_as_they_were() {
        use crate::ide::reporter::INPUT_PRINT_KEY;
        use runtime::message_stream::types::ToolResultBody;

        let (mut ui, captured) = hooked_ui();
        let ids = BlockIdGen::default();
        for block in parsed_call(&ids, "toolu_1", "bash", &json!({ "command": "grep -n a x" }), true) {
            arrive(&mut ui, block);
        }
        arrive(
            &mut ui,
            RenderBlock::ToolResult {
                id: ids.next(),
                tool_call_id: ToolCallId("toolu_1".to_string()),
                is_error: false,
                body: ToolResultBody::Text { content: "x:1:a".to_string(), truncated: false },
            },
        );

        // A hook is told the call the way the model makes it (t-96186).
        let bash = core_types::tool_names::CoreTool::Bash.wire();
        assert_eq!(hook_events(&captured), [ev("PreToolUse", bash), ev("PostToolUse", bash)]);
        let posted = captured.lock().expect("hook capture");
        let mut start = posted[0].payload.clone();
        let print = start.as_object_mut().expect("a start is an object").remove(INPUT_PRINT_KEY);
        assert!(print.as_ref().is_some_and(Value::is_string), "{:?}", posted[0].payload);
        assert_eq!(
            start,
            json!({
                "tool_name": bash,
                "tool_use_id": "toolu_1",
                "tool_input": "grep",
                "activity": {
                    "verb": "bash",
                    "target": "grep -n a x",
                    "phase": "started",
                    "elapsed_secs": 0
                },
                "session_id": "session-a"
            })
        );
        assert_eq!(
            posted[1].payload,
            json!({ "tool_name": bash, "tool_use_id": "toolu_1", "session_id": "session-a" })
        );
    }

    #[test]
    fn a_parked_permission_beside_a_running_tool_adds_no_tool_hooks() {
        let (mut ui, captured) = hooked_ui();
        let ids = BlockIdGen::default();

        arrive(
            &mut ui,
            tool_call(&ids, "toolu_bash", "Bash", &json!({ "command": "sleep 5 && printf done" })),
        );
        let (prompt, _decision) = permission_prompt(&ids, "toolu_edit", "Edit");
        arrive(&mut ui, prompt);
        assert!(ui.parked_dialog().is_some(), "the approval is parked");

        for second in 1..=5 {
            tick(&mut ui, second);
        }

        // The bridge heard one start and one request, then nothing: the pane
        // is a person's to answer, and a clock is not a tool reaching out.
        assert_eq!(
            hook_events(&captured),
            [ev("PreToolUse", "Bash"), ev("PermissionRequest", "Edit")]
        );
        // The seconds live on the channel fact, which kept counting.
        let card = published_card(&ui).expect("channel fact");
        assert_eq!(card.verb, "bash");
        assert_eq!(card.target.as_deref(), Some("sleep 5 && printf done"));
        assert_eq!(card.elapsed_secs, 5);
        assert!(ui.parked_dialog().is_some(), "the approval is still parked");
    }

    #[test]
    fn quiet_while_a_permission_is_parked_is_a_channel_fact_not_a_tool_hook() {
        let (mut ui, captured) = hooked_ui();
        ui.status
            .as_mut()
            .expect("working status")
            .set_quiet_after(Duration::from_secs(1));
        let ids = BlockIdGen::default();
        let (prompt, _decision) = permission_prompt(&ids, "toolu_bash", "Bash");
        arrive(&mut ui, prompt);

        for second in 1..=3 {
            tick(&mut ui, second);
        }

        let card = published_card(&ui).expect("channel fact");
        assert_eq!(card.verb, crate::tui::strings::ACTIVITY_QUIET);
        assert_eq!(card.elapsed_secs, 3);
        // `quiet` is a status word, never a tool: the request stands alone.
        assert_eq!(hook_events(&captured), [ev("PermissionRequest", "Bash")]);
        assert!(ui.parked_dialog().is_some(), "the approval is still parked");
    }

    #[test]
    fn model_waits_and_retries_never_ride_the_tool_hook_road() {
        use crate::autonomy::limits::DEFAULT_STREAM_PHASE_AFTER_SECS;
        use runtime::message_stream::types::StreamPhase;

        let (mut ui, captured) = hooked_ui();
        ui.status
            .as_mut()
            .expect("working status")
            .note_stream_phase(StreamPhase::RequestSent { attempt: 1 });
        tick(&mut ui, DEFAULT_STREAM_PHASE_AFTER_SECS + 1);
        let waiting = published_card(&ui).expect("waiting fact");
        assert_eq!(waiting.verb, crate::tui::strings::ACTIVITY_WAITING);

        ui.status
            .as_mut()
            .expect("working status")
            .note_stream_phase(StreamPhase::Retrying { attempt: 2, delay_secs: 8 });
        // The same second again: the retry was noted at this elapsed, so the
        // whole delay is still ahead.
        tick(&mut ui, DEFAULT_STREAM_PHASE_AFTER_SECS + 1);
        let retrying = published_card(&ui).expect("reconnecting fact");
        assert_eq!(retrying.verb, crate::tui::strings::ACTIVITY_RECONNECTING);
        assert_eq!(retrying.target.as_deref(), Some("attempt 2 in 8s"));

        assert!(hook_events(&captured).is_empty(), "{:?}", hook_events(&captured));
    }

    /// A quiet stream that showed no sign of reasoning — the response was
    /// accepted and is in progress, nothing more — is a wait on the card the
    /// window reads (t-71285, asked by 77627): `waiting`, which the window says
    /// as one, not `reasoning silently`.
    #[test]
    fn a_quiet_stream_without_a_reasoning_signal_is_a_wait_on_the_card() {
        use runtime::message_stream::types::StreamPhase;

        let (mut ui, _captured) = hooked_ui();
        let ids = BlockIdGen::default();
        arrive(&mut ui, RenderBlock::StreamPhase(StreamPhase::RequestSent { attempt: 1 }));
        let notice = api::chatgpt_quiet_stretch_notice(
            &[
                serde_json::json!({"type":"response.created","response":{"id":"resp_t71285"}}),
                serde_json::json!({"type":"response.in_progress","response":{"id":"resp_t71285"}}),
            ],
            Duration::from_secs(16),
        );
        tick(&mut ui, 17);
        for block in crate::session::runtime_bridge::stream_notice_blocks(&notice, &ids) {
            arrive(&mut ui, block);
        }
        let card = published_card(&ui).expect("a named wait");
        assert_eq!(card.verb, crate::tui::strings::ACTIVITY_WAITING, "{card:?}");
    }

    /// The verb on the card the window reads three seconds past a one-second
    /// quiet bar, after the notice a quiet stretch raises once an attempt heard
    /// `events`.
    fn card_verb_past_the_quiet_bar(events: &[serde_json::Value]) -> String {
        use runtime::message_stream::types::StreamPhase;

        let (mut ui, _captured) = hooked_ui();
        ui.status
            .as_mut()
            .expect("working status")
            .set_quiet_after(Duration::from_secs(1));
        let ids = BlockIdGen::default();
        arrive(&mut ui, RenderBlock::StreamPhase(StreamPhase::RequestSent { attempt: 1 }));
        let notice = api::chatgpt_quiet_stretch_notice(events, Duration::from_secs(16));
        tick(&mut ui, 17);
        for block in crate::session::runtime_bridge::stream_notice_blocks(&notice, &ids) {
            arrive(&mut ui, block);
        }
        tick(&mut ui, 20);
        published_card(&ui).expect("a fact on the card").verb
    }

    /// A quiet stretch the stream named keeps its name past the quiet bar
    /// (t-71285, asked by 77627): the unnamed `quiet`, which the window says as
    /// a bare "working", is for a wait nothing named. A wait with no reasoning
    /// signal stays `waiting`.
    #[test]
    fn a_named_quiet_wait_stays_waiting_past_the_quiet_bar() {
        let verb = card_verb_past_the_quiet_bar(&[
            serde_json::json!({"type":"response.created","response":{"id":"resp_t71285"}}),
            serde_json::json!({"type":"response.in_progress","response":{"id":"resp_t71285"}}),
        ]);
        assert_eq!(verb, crate::tui::strings::ACTIVITY_WAITING);
    }

    /// Inside an open reasoning item the named stretch stays `reasoning
    /// silently` past the quiet bar.
    #[test]
    fn a_named_quiet_reasoning_stays_reasoning_past_the_quiet_bar() {
        let verb = card_verb_past_the_quiet_bar(&[
            serde_json::json!({"type":"response.created","response":{"id":"resp_t71285"}}),
            serde_json::json!({"type":"response.output_item.added","output_index":0,"item":{"type":"reasoning","id":"rs_t71285"}}),
        ]);
        assert_eq!(verb, crate::tui::strings::ACTIVITY_REASONING_SILENTLY);
    }

    fn working_line(ui: &super::Ui) -> String {
        ui.status.as_ref().expect("working status").line(120).plain()
    }

    /// t-68694: a compaction inside a turn left the Working line on the last
    /// word it had — `Context trim …` for 51 minutes while the summary was
    /// waited on. Its phases put the compaction's name and progress on the
    /// line and on the window's activity card, and its end gives the line
    /// back to the turn.
    #[test]
    fn an_in_turn_compaction_stands_on_the_working_line_until_it_ends() {
        use runtime::message_stream::types::StreamPhase;
        use runtime::message_stream::SystemLevel;
        let crate::tui::style::Glyphs { working, dot, .. } = crate::tui::style::glyphs();

        let (mut ui, captured) = hooked_ui();
        let ids = BlockIdGen::default();
        tick(&mut ui, 3_000);
        arrive(
            &mut ui,
            RenderBlock::System {
                id: ids.next(),
                level: SystemLevel::Housekeeping,
                text: "Context trim · cleared 9 old tool result(s) (~27k tokens freed)".to_string(),
            },
        );
        arrive(
            &mut ui,
            RenderBlock::System {
                id: ids.next(),
                level: SystemLevel::Info,
                text: "Compacting conversation… (393 messages)".to_string(),
            },
        );
        arrive(&mut ui, RenderBlock::StreamPhase(StreamPhase::Compacting));
        arrive(&mut ui, RenderBlock::StreamPhase(StreamPhase::RequestSent { attempt: 1 }));
        tick(&mut ui, 3_061);
        assert_eq!(
            working_line(&ui),
            format!("{working} Compacting conversation (51m 01s {dot} esc to interrupt) · waiting for the model 1m 01s"),
            "the summary's wait stands where the trim's word stood"
        );
        let card = published_card(&ui).expect("the compaction's activity card");
        assert_eq!(card.verb, "compacting");
        assert_eq!(card.target.as_deref(), Some("waiting for the model 1m 01s"));
        assert_eq!(card.elapsed_secs, 61);

        arrive(&mut ui, RenderBlock::CompactionProgress { streamed_chars: 4_000 });
        tick(&mut ui, 3_075);
        assert_eq!(
            working_line(&ui),
            format!("{working} Compacting conversation (51m 15s {dot} esc to interrupt) · 4000 chars of summary so far")
        );
        let card = published_card(&ui).expect("the compaction's activity card");
        assert_eq!(card.verb, "compacting");
        assert_eq!(card.target.as_deref(), Some("4000 chars of summary so far"));

        arrive(&mut ui, RenderBlock::StreamPhase(StreamPhase::Retrying { attempt: 2, delay_secs: 5 }));
        assert_eq!(
            working_line(&ui),
            format!("{working} Compacting conversation (51m 15s {dot} esc to interrupt) · reconnecting · attempt 2 in 5s"),
            "the provider's retry of the summary request is named"
        );

        arrive(&mut ui, RenderBlock::StreamPhase(StreamPhase::CompactionEnded));
        arrive(
            &mut ui,
            RenderBlock::System {
                id: ids.next(),
                level: SystemLevel::Info,
                text: "Compacted conversation · 380 messages summarized · 254.1k → 40.2k tokens"
                    .to_string(),
            },
        );
        assert_eq!(
            working_line(&ui),
            format!("{working} Working (51m 15s {dot} esc to interrupt)"),
            "the end gives the line back to the turn"
        );
        assert!(
            published_card(&ui).is_none_or(|card| card.verb != "compacting"),
            "{:?}",
            published_card(&ui)
        );
        assert!(hook_events(&captured).is_empty(), "{:?}", hook_events(&captured));
    }

    /// t-68694: the Working line says what the turn waits on. A housekeeping
    /// word is the newest fact only until the wait has a name of its own — a
    /// retry of the provider, a model that has not answered for a while.
    #[test]
    fn a_wait_with_a_name_takes_the_place_of_an_older_housekeeping_word() {
        use crate::autonomy::limits::DEFAULT_STREAM_PHASE_AFTER_SECS;
        use runtime::message_stream::types::StreamPhase;
        use runtime::message_stream::SystemLevel;
        let crate::tui::style::Glyphs { working, dot, .. } = crate::tui::style::glyphs();

        let trim = "Context trim · cleared 3 old tool result(s) (~12k tokens freed)";
        let (mut ui, _captured) = hooked_ui();
        let ids = BlockIdGen::default();
        tick(&mut ui, 10);
        arrive(
            &mut ui,
            RenderBlock::System {
                id: ids.next(),
                level: SystemLevel::Housekeeping,
                text: trim.to_string(),
            },
        );
        arrive(&mut ui, RenderBlock::StreamPhase(StreamPhase::RequestSent { attempt: 1 }));
        tick(&mut ui, 12);
        assert_eq!(
            working_line(&ui),
            format!("{working} Working (12s {dot} esc to interrupt) · {trim}"),
            "a request just out is no wait yet: the word stands"
        );

        arrive(&mut ui, RenderBlock::StreamPhase(StreamPhase::Retrying { attempt: 2, delay_secs: 8 }));
        assert_eq!(
            working_line(&ui),
            format!("{working} Working (12s {dot} esc to interrupt) · reconnecting · attempt 2 in 8s"),
            "the provider's retry is what the turn waits on now"
        );

        arrive(&mut ui, RenderBlock::StreamPhase(StreamPhase::RequestSent { attempt: 2 }));
        tick(&mut ui, 12 + DEFAULT_STREAM_PHASE_AFTER_SECS);
        assert_eq!(
            working_line(&ui),
            format!(
                "{working} Working ({}s {dot} esc to interrupt) · waiting for the model {DEFAULT_STREAM_PHASE_AFTER_SECS}s",
                12 + DEFAULT_STREAM_PHASE_AFTER_SECS
            )
        );
    }

    /// t-69472: a ChatGPT, OpenAI-compatible or Gemini stream that drops and
    /// opens again inside a request says so with a reconnect notice. Its
    /// warning row stands in the transcript as before, and now the Working
    /// line and the window's activity card say the turn is reconnecting —
    /// the attempt and the pause, counted down — until the answer's text
    /// comes again. A quiet stretch after a reconnect is a live stream too:
    /// the model is reasoning, and the line says that instead.
    #[test]
    fn a_reconnect_inside_a_stream_stands_on_the_working_line_until_text_comes_again() {
        use runtime::message_stream::types::StreamPhase;
        let crate::tui::style::Glyphs { working, dot, .. } = crate::tui::style::glyphs();

        let (mut ui, captured) = hooked_ui();
        let ids = BlockIdGen::default();
        let reconnect = |attempt: u32, delay_secs: u64| core_types::StreamRetryNotice {
            kind: core_types::StreamNoticeKind::Reconnect,
            label: "transient provider error",
            attempt,
            max_attempts: 7,
            delay: Duration::from_secs(delay_secs),
            no_progress: None,
        };
        let text = ids.next();
        tick(&mut ui, 30);
        arrive(&mut ui, RenderBlock::StreamPhase(StreamPhase::RequestSent { attempt: 1 }));
        arrive(
            &mut ui,
            RenderBlock::TextDelta {
                id: text,
                text: "C69472 the answer starts".to_string(),
                done: false,
            },
        );
        for block in crate::session::runtime_bridge::stream_notice_blocks(&reconnect(1, 4), &ids) {
            arrive(&mut ui, block);
        }
        assert_eq!(
            working_line(&ui),
            format!("{working} Working (30s {dot} esc to interrupt) · reconnecting · attempt 2 in 4s"),
            "the stream's reconnect is what the turn waits on now"
        );
        // The warning row and the Working line count the same request: the
        // one this reconnect sends, the first one included.
        let history: Vec<String> = ui.pending_history.iter().map(Line::plain).collect();
        assert!(
            history.iter().any(|row| row.contains("reconnecting in 4s (attempt 2/8)")),
            "the warning row names the attempt the Working line does: {history:#?}"
        );
        let card = published_card(&ui).expect("the reconnect's activity card");
        assert_eq!(card.verb, crate::tui::strings::ACTIVITY_RECONNECTING);
        assert_eq!(card.target.as_deref(), Some("attempt 2 in 4s"));

        tick(&mut ui, 33);
        assert_eq!(
            working_line(&ui),
            format!("{working} Working (33s {dot} esc to interrupt) · reconnecting · attempt 2 in 1s")
        );

        arrive(
            &mut ui,
            RenderBlock::TextDelta {
                id: text,
                text: " and goes on".to_string(),
                done: false,
            },
        );
        assert_eq!(
            working_line(&ui),
            format!("{working} Working (33s {dot} esc to interrupt)"),
            "the text that came again ends the reconnect"
        );
        assert!(
            published_card(&ui).is_none_or(|card| card.verb != crate::tui::strings::ACTIVITY_RECONNECTING),
            "{:?}",
            published_card(&ui)
        );

        tick(&mut ui, 100);
        for block in crate::session::runtime_bridge::stream_notice_blocks(&reconnect(2, 8), &ids) {
            arrive(&mut ui, block);
        }
        assert_eq!(
            working_line(&ui),
            format!("{working} Working (1m 40s {dot} esc to interrupt) · reconnecting · attempt 3 in 8s")
        );
        tick(&mut ui, 170);
        arrive(&mut ui, RenderBlock::StreamPhase(StreamPhase::QuietReasoning { since_secs: 61 }));
        assert_eq!(
            working_line(&ui),
            format!("{working} Working (2m 50s {dot} esc to interrupt) · model reasoning silently · 1m 01s"),
            "a quiet stretch after a reconnect is a live stream, not a reconnect"
        );
        assert!(hook_events(&captured).is_empty(), "{:?}", hook_events(&captured));
    }

    #[test]
    fn a_question_hooks_its_tool_once_and_keeps_waiting_quietly() {
        use runtime::message_stream::{QuestionOption, UserQuestionPrompt};

        let (mut ui, captured) = hooked_ui();
        let ids = BlockIdGen::default();
        arrive(
            &mut ui,
            tool_call(
                &ids,
                "toolu_ask",
                "AskUserQuestion",
                &json!({ "questions": [{ "question": "Which auth method?" }] }),
            ),
        );
        let (responder, _answer) = tokio::sync::oneshot::channel();
        arrive(
            &mut ui,
            RenderBlock::UserQuestionPrompt(UserQuestionPrompt {
                id: ids.next(),
                question: "Which auth method?".to_string(),
                header: None,
                options: vec![QuestionOption::plain("OAuth"), QuestionOption::plain("API key")],
                multi_select: false,
                step: None,
                moves: None,
                responder,
            }),
        );

        for second in 1..=3 {
            tick(&mut ui, second);
        }

        // One start for the tool the window reads as a question, one
        // notification with the question itself — and no repaint of either.
        assert_eq!(
            hook_events(&captured),
            [ev("PreToolUse", "AskUserQuestion"), ev("Notification", "")]
        );
        assert_eq!(
            captured.lock().expect("hook capture")[1].payload["message"],
            "question: Which auth method?"
        );
        let question = ui.parked_question().expect("the question is still parked");
        assert_eq!(question.question, "Which auth method?");
        assert!(question.rows.len() >= 2, "the choices survive the ticks");
    }

    /// A question of a call that asks several (t-95970 C6), as the streaming
    /// turn sends it: one prompt per question, with its step and the road
    /// its moves go back on (t-174220). `answered` is every question's.
    fn step_prompt(
        ids: &BlockIdGen,
        index: usize,
        answered: Vec<(String, Option<Vec<String>>)>,
        question: &str,
        options: Vec<runtime::message_stream::QuestionOption>,
        multi_select: bool,
    ) -> (
        RenderBlock,
        tokio::sync::oneshot::Receiver<Vec<String>>,
        tokio::sync::oneshot::Receiver<runtime::message_stream::QuestionMove>,
    ) {
        let (responder, answer) = tokio::sync::oneshot::channel();
        let (moves, move_back) = tokio::sync::oneshot::channel();
        let headers = vec!["Cache".to_string(), "Checks".to_string()];
        let drafts = vec![String::new(); headers.len()];
        let block = RenderBlock::UserQuestionPrompt(runtime::message_stream::UserQuestionPrompt {
            id: ids.next(),
            question: question.to_string(),
            header: Some(headers[index].clone()),
            options,
            multi_select,
            step: Some(runtime::message_stream::QuestionStep { index, headers, answered, drafts, again: false }),
            moves: Some(moves),
            responder,
        });
        (block, answer, move_back)
    }

    fn unanswered(questions: &[&str]) -> Vec<(String, Option<Vec<String>>)> {
        questions.iter().map(|question| ((*question).to_string(), None)).collect()
    }

    fn key(ui: &mut super::Ui, code: crossterm::event::KeyCode) {
        ui.parked_key(crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE));
    }

    fn screen(ui: &super::Ui) -> Vec<String> {
        ui.parked_question()
            .expect("a question is parked")
            .lines(80, 40)
            .iter()
            .map(Line::plain)
            .collect()
    }

    fn history(ui: &super::Ui) -> Vec<String> {
        ui.pending_history.iter().map(Line::plain).collect()
    }

    /// A read and a command, as the stream brings them, then their results.
    fn read_then_run(ui: &mut super::Ui, ids: &BlockIdGen) {
        use runtime::message_stream::types::ToolResultBody;
        let result = |ids: &BlockIdGen, call: &str, content: &str| RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId(call.to_string()),
            is_error: false,
            body: ToolResultBody::Text { content: content.to_string(), truncated: false },
        };
        ui.block(tool_call(ids, "toolu_read", "read_file", &json!({ "path": "src/parser.rs" })));
        ui.block(result(ids, "toolu_read", "fn parse() {}\n"));
        ui.block(tool_call(ids, "toolu_run", "bash", &json!({ "command": "cargo test parser" })));
        ui.block(result(ids, "toolu_run", "test result: ok\n"));
    }

    fn says(ui: &mut super::Ui, ids: &BlockIdGen, words: &str) {
        ui.block(RenderBlock::TextDelta { id: ids.next(), text: format!("{words}\n"), done: true });
    }

    /// What the screen shows of the conversation in this frame: the
    /// transcript, the gap row the viewport opens the work with unless it
    /// stands right under the transcript's last row ([`super::Ui::place`]),
    /// and the live rows.
    fn work_screen(ui: &super::Ui, width: usize) -> Vec<String> {
        let (active, tail_owns_slot) = ui.active_cell(width);
        let mut rows = history(ui);
        let dense = ui.work_opens_dense(tail_owns_slot) || ui.tail_continues_its_answer(tail_owns_slot);
        if !active.is_empty() && !dense {
            rows.push(String::new());
        }
        rows.extend(active.iter().map(Line::plain));
        rows
    }

    /// A turn of three calls — a read, a command that fails, a search — and
    /// a short answer, one frame after every event, the turn's end the last.
    /// `preamble` has the model say what it is about to do first.
    fn three_calls_frames(ui: &mut super::Ui, preamble: bool, width: usize) -> Vec<Vec<String>> {
        use runtime::message_stream::types::ToolResultBody;
        let ids = BlockIdGen::default();
        let result = |ids: &BlockIdGen, call: &str, content: &str, is_error: bool| RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId(call.to_string()),
            is_error,
            body: ToolResultBody::Text { content: content.to_string(), truncated: false },
        };
        let mut frames = vec![work_screen(ui, width)];
        if preamble {
            says(ui, &ids, "I will read the parser first.");
            frames.push(work_screen(ui, width));
        }
        let calls = [
            ("toolu_read", "read_file", json!({ "path": "src/parser.rs" }), "fn parse() {}\n", false),
            ("toolu_run", "bash", json!({ "command": "cargo test parser" }), "error: 1 test failed\n", true),
            ("toolu_grep", "Grep", json!({ "pattern": "fn parse", "path": "src" }), "src/parser.rs\n", false),
        ];
        for (call, tool, input, output, failed) in calls {
            ui.block(tool_call(&ids, call, tool, &input));
            frames.push(work_screen(ui, width));
            ui.block(result(&ids, call, output, failed));
            frames.push(work_screen(ui, width));
        }
        says(ui, &ids, "Fixed.");
        frames.push(work_screen(ui, width));
        // The turn's end, as `run_turn` says it.
        ui.close_segment();
        ui.flush_transcript_reasoning();
        ui.retire_tool_cell();
        ui.status = None;
        ui.history(&[Line::empty(), Line::from_text("✓ Done")]);
        frames.push(work_screen(ui, width));
        frames
    }

    /// Every painted call keeps its row through its result and subsequent prose.
    fn assert_call_rows_stand_still(frames: &[Vec<String>], preamble: bool) {
        let final_frame = frames.last().expect("turn end");
        for marker in ["src/parser.rs", "cargo test parser", "fn parse", "Fixed."] {
            let (first, at) = rows_of(frames, marker)[0];
            for rows in &frames[first..] {
                assert!(rows[at - 1].contains(marker), "{marker} moved from row {at}: {rows:#?}");
            }
        }
        if preamble {
            let p = rows_of(frames, "I will read the parser first.")[0];
            let read = rows_of(frames, "src/parser.rs")[0];
            assert_eq!(read.1, p.1 + 1);
        }
        assert!(!final_frame.iter().any(|r| r.contains("Worked") || r.contains("Working ·")));
        assert!(final_frame.iter().any(|r| r.contains("cargo test parser") && r.contains("failed")));
}

    #[test]
    fn the_default_start_page_keeps_its_notes_without_repeating_the_session_header() {
        let this_test = "the_default_start_page_keeps_its_notes_without_repeating_the_session_header";
        let module = module_path!().split_once("::").map_or(module_path!(), |(_, name)| name);
        if !super::super::style::in_fresh_run(&format!("{module}::{this_test}")) {
            return;
        }
        super::super::style::init(&crate::preferences::Preferences::default());
        let mut ui = test_ui();
        ui.start = Some(super::start::StartPage::new(false));
        ui.start_notes.push(Line::from_text("Startup notice"));
        ui.history(&[Line::from_text("First question")]);
        assert_eq!(history(&ui), ["Startup notice", "First question"]);
        assert!(ui.session_card_lines().is_empty(), "a resume or redraw uses the same header");
    }

    #[test]
    fn work_rows_keep_their_positions_from_first_call_to_turn_end() {
        for preamble in [false, true] {
            let mut ui = test_ui();
            ui.view = super::super::style::ConversationView::Turns;
            ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
            let frames = three_calls_frames(&mut ui, preamble, 80);
            assert_call_rows_stand_still(&frames, preamble);
        }
    }

    #[test]
    fn marks_keeps_each_call_under_its_message_across_widths() {
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        if !super::super::style::in_fresh_run(&format!(
            "{module}::marks_keeps_each_call_under_its_message_across_widths"
        )) {
            return;
        }
        super::super::style::init(&crate::preferences::Preferences::default());
        for (preamble, banded, width) in [(false, true, 80), (true, true, 201), (false, false, 201), (true, false, 80)] {
            {
                let mut ui = test_ui();
                ui.view = super::super::style::ConversationView::Turns;
                ui.user_cell("find where the parser is wired");
                // A terminal that answers the colour query has the band
                // close on a blank row of its own; this one does not answer
                // (nor did the capture's), and the work keeps its gap row.
                if banded {
                    ui.history_tail = super::HistoryTail::UserBand;
                }
                ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
                let frames = three_calls_frames(&mut ui, preamble, width);
                assert_call_rows_stand_still(&frames, preamble);
            }
        }
    }

    #[test]
    fn the_working_row_names_only_the_current_shell_call() {
        let module = module_path!().split_once("::").map_or(module_path!(), |(_, name)| name);
        if !super::super::style::in_fresh_run(&format!("{module}::the_working_row_names_only_the_current_shell_call")) { return; }
        super::super::style::init(&crate::preferences::Preferences::default());
        let mut ui = test_ui();
        ui.status = Some(super::Status::working(Duration::ZERO));
        let ids = BlockIdGen::default();
        let row = |ui: &super::Ui, width| ui.status.as_ref().expect("running turn").line(width).plain();
        let args = json!({"command": "true", "description": "Check calendar dates"});
        ui.block(tool_call(&ids, "calendar", "Bash", &args));
        assert!(row(&ui, 80).contains("Check calendar dates"));
        assert!(row(&ui, 38).contains("esc to interrupt"));
        ui.block(tool_call(&ids, "another", "Bash", &json!({"command":"false"})));
        assert!(!row(&ui, 80).contains("Check calendar dates"));
        for (id, visible) in [("another", true), ("calendar", false)] {
            ui.block(RenderBlock::ToolResult { id: ids.next(), tool_call_id: ToolCallId(id.into()), is_error: false,
                body: runtime::message_stream::ToolResultBody::Text { content: String::new(), truncated: false } });
            assert_eq!(row(&ui, 80).contains("Check calendar dates"), visible);
        }
    }

    #[test]
    fn a_mode_skip_explains_its_next_action_once_and_retains_the_audit() {
        use runtime::message_stream::{SystemLevel, ToolResultBody};

        let module = module_path!().split_once("::").map_or(module_path!(), |(_, name)| name);
        if !super::super::style::in_fresh_run(&format!("{module}::a_mode_skip_explains_its_next_action_once_and_retains_the_audit")) { return; }
        super::super::style::init(&crate::preferences::Preferences::default());
        let ids = BlockIdGen::default();
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        let reason = "tool 'Bash' requires workspace-write permission; current mode is read-only. Permission audit: active mode is read-only; required mode is workspace-write.";
        for name in ["one", "two"] {
            ui.block(tool_call(&ids, name, "Bash", &json!({"command":"make"})));
            ui.block(RenderBlock::ToolResult { id: ids.next(), tool_call_id: ToolCallId(name.into()), is_error: true,
                body: ToolResultBody::NotRun { reason: reason.into() } });
            if name == "one" {
                ui.block(RenderBlock::System { id: ids.next(), level: SystemLevel::Info,
                    text: "read-only mode skipped 'Bash' (needs workspace-write) · /permissions".into() });
            }
        }
        let shown = history(&ui).join("\n");
        assert_eq!(shown.matches("shift+tab").count(), 1, "{shown}");
        assert!(!shown.contains("mode skipped") && !shown.contains("Permission audit"), "{shown}");
        assert!(shown.contains("read-only") && shown.contains("not run"), "{shown}");
        assert!(ui.transcript_items.iter().any(|entry| matches!(entry, transcript::Entry::Replay(ReplayItem::ToolCall {
            output: Some(raw), .. }) if raw.contains("Permission audit"))));
    }

    #[test]
    fn transient_calls_only_draw_a_row_on_failure() {
        use runtime::message_stream::types::ToolResultBody;
        let first = |ui: &super::Ui| ui.active_cell(80).0.first().map(Line::plain).unwrap_or_default();
        let result = |ids: &BlockIdGen, call: &str, is_error: bool| RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId(call.to_string()),
            is_error,
            body: ToolResultBody::Text { content: "found\n".to_string(), truncated: false },
        };
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
        let ids = BlockIdGen::default();
        ui.block(tool_call(&ids, "toolu_search", "ToolSearch", &json!({ "query": "select:WebFetch" })));
        assert!(!ui.status.as_ref().unwrap().line(80).plain().contains("step"));
        assert!(first(&ui).is_empty(), "{:#?}", ui.active_cell(80).0);
        ui.block(result(&ids, "toolu_search", false));
        assert!(first(&ui).is_empty(), "{:#?}", ui.active_cell(80).0);
        ui.block(tool_call(&ids, "toolu_read", "read_file", &json!({ "path": "src/parser.rs" })));
        assert!(first(&ui).contains("src/parser.rs"), "{:#?}", ui.active_cell(80).0);

        let mut failed = test_ui();
        failed.view = super::super::style::ConversationView::Turns;
        failed.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
        failed.block(tool_call(&ids, "toolu_search", "ToolSearch", &json!({ "query": "select:Nothing" })));
        failed.block(result(&ids, "toolu_search", true));
        assert!(failed.status.as_ref().unwrap().line(80).plain().contains("1 step"));
        assert!(history(&failed).iter().any(|s| s.contains("failed")) && failed.turn_tally.calls == 1, "{:#?}", failed.active_cell(80).0);
    }

    /// With a reading width of 100 columns set (`maxProseWidth: 100`) prose
    /// keeps to it. A finished step's row in the viewport is cut, not wrapped,
    /// and it is cut at the pane's edge: on a pane of 200 a command of 150
    /// columns is shown whole. It was cut at 100 with half the pane empty
    /// ("글이 짤리는 현상", 2026-11-12).
    #[test]
    fn the_marks_look_cuts_a_live_steps_row_at_the_panes_edge() {
        use runtime::message_stream::types::ToolResultBody;
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        if !super::super::style::in_fresh_run(&format!(
            "{module}::the_marks_look_cuts_a_live_steps_row_at_the_panes_edge"
        )) {
            return;
        }
        super::super::style::init(&crate::preferences::Preferences {
            max_prose_width: Some(100),
            ..crate::preferences::Preferences::default()
        });
        assert_eq!(super::super::style::current().reading_width(200), 100);
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
        let ids = BlockIdGen::default();
        let command = format!("git -C /Users/dev/app show HEAD:{}", "crates/app/src/session/".repeat(5));
        assert!(command.len() > 120 && command.len() < 180, "{}", command.len());
        says(&mut ui, &ids, "I will look at the hook.");
        ui.block(tool_call(&ids, "toolu_run", "bash", &json!({ "command": command })));
        let call = ui.tool_cell.as_mut().expect("visible command");
        let result = super::Outcome::from_result(false, &ToolResultBody::Text { content: "ok\n".into(), truncated: false }, "");
        assert!(call.complete("toolu_run", result));
        for width in [80, 200] {
            let rows = call.turns_live_rows(width, Duration::ZERO, false);
            assert_eq!(rows.len(), 1);
            assert!(rows[0].width() <= width);
            let words = rows[0].plain();
            assert_eq!(words.contains(&command), width == 200, "{words}");
            assert!(words.ends_with(")  1 line"), "{words}");
        }
    }

    #[test]
    fn marks_turns_count_reads_before_the_next_command() {
        use runtime::message_stream::types::ToolResultBody;
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        if !super::super::style::in_fresh_run(&format!(
            "{module}::marks_turns_count_reads_before_the_next_command"
        )) {
            return;
        }
        super::super::style::init(&crate::preferences::Preferences::default());
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
        let ids = BlockIdGen::default();

        says(&mut ui, &ids, "Checking the parser.");
        ui.block(tool_call(&ids, "r0", "read_file", &json!({ "path": "a.go" })));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("r0".to_string()),
            is_error: false,
            body: ToolResultBody::Text { content: "line\n".repeat(12), truncated: false },
        });
        says(&mut ui, &ids, "Now reading types and running python.");
        ui.block(tool_call(&ids, "r1", "read_file", &json!({ "path": "controlled/types.go" })));
        ui.block(tool_call(&ids, "r2", "read_file", &json!({ "path": "server/controlled.go" })));
        ui.block(tool_call(
            &ids,
            "b1",
            "bash",
            &json!({ "command": "docker compose exec -T runner sh -c 'python3 -c \"\nimport sys\n\"" }),
        ));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("r1".to_string()),
            is_error: false,
            body: ToolResultBody::Text { content: "line\n".repeat(12), truncated: false },
        });
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("r2".to_string()),
            is_error: false,
            body: ToolResultBody::Text { content: "line\n".repeat(12), truncated: false },
        });

        let live = work_screen(&ui, 98);
        assert!(live.iter().any(|row| row == "  ⎿ Read 2 files"), "{live:#?}");
        assert!(
            live.iter().any(|row| row.contains("Run(docker compose exec -T runner sh -c 'python3 -c \" …)  +2 lines") && row.starts_with("  ")),
            "{live:#?}"
        );
        assert!(
            !live.iter().any(|row| row.starts_with("⏺ Read(")),
            "0-col tool marker collision must not appear in turns view: {live:#?}"
        );
    }

    #[test]
    fn a_counted_read_names_a_failure_while_its_sibling_runs() {
        use runtime::message_stream::types::ToolResultBody;
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
        let ids = BlockIdGen::default();

        // Parallel Explore batch: r1 fails while r2 is still running in the same tool_cell.
        ui.block(tool_call(&ids, "r1", "read_file", &json!({ "path": "missing.rs" })));
        ui.block(tool_call(&ids, "r2", "read_file", &json!({ "path": "present.rs" })));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("r1".to_string()),
            is_error: true,
            body: ToolResultBody::Text { content: "No such file\n".to_string(), truncated: false },
        });

        let head = ui.active_cell(98).0.first().map(Line::plain).unwrap_or_default();
        assert!(
            head.contains("0 of 2") && head.contains("missing.rs") && head.contains("No such file"),
            "head must show failure inside live tool_cell while sibling is running: {head:?}"
        );
    }

    #[test]
    fn the_turn_keeps_a_bounded_edit_preview_directly_under_its_file() {
        use runtime::message_stream::{DiffHunk, DiffLine, DiffLineKind, DiffView, ToolResultBody};

        let module = module_path!().split_once("::").map_or(module_path!(), |(_, name)| name);
        if !super::super::style::in_fresh_run(&format!("{module}::the_turn_keeps_a_bounded_edit_preview_directly_under_its_file")) { return; }
        super::super::style::init(&crate::preferences::Preferences::default());
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        let ids = BlockIdGen::default();
        ui.block(tool_call(&ids, "calendar", "Edit", &json!({"file_path":"dates.py"})));
        let lines = (1..=12).map(|n| DiffLine { kind: DiffLineKind::Added, text: format!("calendar line {n}") }).collect();
        ui.block(RenderBlock::ToolResult { id: ids.next(), tool_call_id: ToolCallId("calendar".into()), is_error: false,
            body: ToolResultBody::Diff(DiffView { old_path: Some("dates.py".into()), new_path: Some("dates.py".into()),
                language: None, hunks: vec![DiffHunk { old_start: 1, old_lines: 0, new_start: 1, new_lines: 12, lines }] }) });
        let rows = history(&ui);
        let edit = rows.iter().position(|row| row.contains("dates.py")).expect("edit header");
        assert!(rows.get(edit + 1).is_some_and(|r| r.contains("+ calendar line 1")), "{rows:?}");
        assert_eq!(rows[edit + 1..].len(), 8);
        assert!(rows.last().unwrap().contains("ctrl+o"));
    }

    #[test]
    fn a_parallel_read_batch_starts_on_one_counted_row() {
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
        let ids = BlockIdGen::default();
        for i in 0..24 {
            ui.block(tool_call(&ids, &format!("r{i}"), "read_file", &json!({ "path": format!("src/f{i}.rs") })));
        }
        let rows: Vec<String> = ui.active_cell(98).0.iter().map(Line::plain).collect();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].contains("Read 24 files"), "{rows:#?}");
    }

    #[test]
    fn active_cell_keeps_running_command_row_on_eighteen_row_pane_with_tail() {
        use runtime::message_stream::types::ToolResultBody;
        let mut ui = test_ui();
        ui.painter = super::super::painter::Painter::new(std::io::stdout(), 80, 18, 1, false);
        ui.view = super::super::style::ConversationView::Turns;
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
        let ids = BlockIdGen::default();

        for i in 0..3 {
            let call_id = format!("r{i}");
            ui.block(tool_call(&ids, &call_id, "read_file", &json!({ "path": format!("src/f{i}.rs") })));
            ui.block(RenderBlock::ToolResult {
                id: ids.next(),
                tool_call_id: ToolCallId(call_id),
                is_error: false,
                body: ToolResultBody::Text { content: "ok\n".to_string(), truncated: false },
            });
        }
        says(&mut ui, &ids, "Running tests.");
        let handle = runtime::live_output::register(Some("cmd_tail_18"));
        handle
            .writer()
            .append_stdout(b"t1\nt2\nt3\nt4\n");
        ui.block(tool_call(&ids, "cmd_tail_18", "bash", &json!({ "command": "cargo test" })));

        let rows: Vec<String> = ui.active_cell(80).0.iter().map(Line::plain).collect();
        drop(handle);
        assert!(
            rows.iter().any(|row| row.contains("Run(cargo test)")),
            "running command call row must remain visible on 18-row pane: {rows:#?}"
        );
        assert!(
            rows.iter().any(|row| row.ends_with("│ t4")),
            "live command tail must remain visible on 18-row pane: {rows:#?}"
        );
    }

    #[test]
    fn compact_command_preview_keeps_the_rows_already_drawn() {
        use runtime::message_stream::types::ToolResultBody;
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        let ids = BlockIdGen::default();
        let id = "command-preview-in-history";
        let handle = runtime::live_output::register(Some(id));
        ui.block(tool_call(&ids, id, "bash", &json!({ "command": "cargo test" })));
        handle.writer().append_stdout(b"one\ntwo\n");
        let first = work_screen(&ui, 80);
        handle.writer().append_stdout(b"three\nfour\n");
        let full = work_screen(&ui, 80);
        assert!(full.last().is_some_and(|s| s.ends_with("│ four")), "{full:?}");
        handle.writer().append_stdout(b"five\n");
        let before = work_screen(&ui, 80);
        assert_eq!(&first[..], &before[..first.len()]);
        assert!(before.last().is_some_and(|s| s.ends_with("⋮ five")));
        drop(handle);
        ui.block(RenderBlock::ToolResult { id: ids.next(), tool_call_id: ToolCallId(id.into()), is_error: false,
            body: ToolResultBody::Text { content: "one\ntwo\nthree\nfour\nfive\n".into(), truncated: false } });
        let after = history(&ui);
        let cmd = before.iter().position(|r| r.contains("cargo test")).expect("command shown");
        assert_eq!(before.len(), after.len());
        assert_eq!(before[cmd+1..], after[cmd+1..]);
        assert!(after[cmd].contains("cargo test"));
    }

    #[test]
    fn compact_parallel_results_publish_in_announcement_order() {
        use runtime::message_stream::types::ToolResultBody;
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        let ids = BlockIdGen::default();
        ui.block(tool_call(&ids, "first", "bash", &json!({ "command": "cargo test" })));
        ui.block(tool_call(&ids, "second", "read_file", &json!({ "path": "after.rs" })));
        let finish = |id: &str| RenderBlock::ToolResult { id: ids.next(), tool_call_id: ToolCallId(id.into()), is_error: false,
            body: ToolResultBody::Text { content: "ok".into(), truncated: false } };
        ui.block(finish("second"));
        ui.block(finish("second"));
        assert!(!work_screen(&ui, 80).iter().any(|r| r.contains("after.rs")));
        ui.block(finish("first"));
        ui.retire_tool_cell();
        let words = history(&ui);
        let at = words.iter().position(|r| r.contains("cargo test")).expect("earlier command");
        assert!(words[at + 1].contains("after.rs"));
        assert_eq!(ui.turn_tally.calls, 2);
    }

    #[test]
    fn mixed_exploration_keeps_the_input_visible_and_commits_every_item() {
        use super::super::tools::Explored;
        use super::super::test_screen::TestScreen;
        const ROWS: u16 = 18;
        const COLS: u16 = 80;
        let module = module_path!().split_once("::").map_or(module_path!(), |(_, path)| path);
        if !super::super::style::in_fresh_run(&format!("{module}::mixed_exploration_keeps_the_input_visible_and_commits_every_item")) {
            return;
        }
        super::super::style::init(&crate::preferences::Preferences::default());
        let mut ui = marks_turn();
        ui.view = crate::tui::style::ConversationView::Turns;
        ui.painter = super::super::painter::Painter::new(std::io::stdout(), COLS, ROWS, 1, false);
        ui.painter.set_height(1);
        ui.painter.take_frame();
        let mut screen = TestScreen::new(COLS, ROWS);
        ui.user_cell("Show the batch.");
        let input_row = |frame: &[String]| frame.iter().position(|row| row.contains("Ask zo")).expect("input on screen");
        let before = painted(&mut ui, &mut screen);
        let floor = input_row(&before);
        assert!(floor >= usize::from(ROWS) - 4, "input before the batch: {before:#?}");
        let items = (0..ROWS).flat_map(|n| [Explored::Read { name: format!("read-{n}.rs") },
            Explored::List { path: format!("dir-{n}") }]).collect();
        ui.open_tool(super::ToolCall::new("batch".into(), super::ToolKind::Explore(items)));
        let live = painted(&mut ui, &mut screen);
        assert!(live.iter().any(|r| r.contains("more lines")), "{live:?}");
        assert_eq!(input_row(&live), floor, "input while the oversized batch is active: {live:#?}");
        ui.retire_tool_cell();
        let rows = history(&ui);
        for n in 0..ROWS {
            assert_eq!(rows.iter().filter(|r| r.contains(&format!("read-{n}.rs"))).count(), 1);
        }
    }

    #[test]
    fn a_parallel_read_batch_keeps_the_failed_target_and_reason() {
        use runtime::message_stream::types::ToolResultBody;
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
        let ids = BlockIdGen::default();

        ui.block(tool_call(&ids, "r0", "read_file", &json!({ "path": "missing.rs" })));
        for i in 1..=9 {
            ui.block(tool_call(&ids, &format!("r{i}"), "read_file", &json!({ "path": format!("src/f{i}.rs") })));
        }
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("r0".to_string()),
            is_error: true,
            body: ToolResultBody::Text { content: "No such file\n".to_string(), truncated: false },
        });

        let rows: Vec<String> = ui.active_cell(98).0.iter().map(Line::plain).collect();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].contains("0 of 10") && rows[0].contains("missing.rs") && rows[0].contains("No such file"), "{rows:#?}");
    }

    #[test]
    fn a_short_answer_follows_the_original_work_rows() {
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
        let ids = BlockIdGen::default();
        says(&mut ui, &ids, "I will read the parser first.");
        read_then_run(&mut ui, &ids);
        let before = work_screen(&ui, 80);
        says(&mut ui, &ids, "Fixed.");
        let after = work_screen(&ui, 80);
        assert_eq!(after[..before.len()], before);
        assert!(after.iter().any(|r| r.contains("I will read the parser first.")));
        assert!(after.iter().any(|r| r.contains("src/parser.rs")));
        assert!(after.last().is_some_and(|r| r.contains("Fixed.")));
        assert!(ui.tool_cell.is_none());
}

    /// A text that outgrows the hold is an answer already: the work before it
    /// is said first, then the text, in the order they happened.
    #[test]
    fn a_long_text_in_the_turns_view_goes_in_under_the_work_before_it() {
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        let ids = BlockIdGen::default();
        read_then_run(&mut ui, &ids);
        let long = (1..=8).map(|n| format!("paragraph {n}")).collect::<Vec<_>>().join("\n\n");
        says(&mut ui, &ids, &long);
        let said = history(&ui);
        let worked = said.iter().position(|row| row.contains("cargo test parser")).expect("the command was recorded");
        let first = said.iter().position(|row| row.contains("paragraph 1")).expect("the text went in");
        assert!(first > worked, "{said:#?}");
        assert!(said.iter().any(|row| row.contains("paragraph 8")), "{said:#?}");
        assert!(ui.tool_cell.is_none(), "the previous call is in history");
    }

    /// The work in the viewport opens on the row right under the transcript
    /// where the cell it becomes is committed without its gap row — under
    /// the person's band, and a tool cell under a tool cell. Anywhere else
    /// the gap row stays, as the committed cell keeps it.
    #[test]
    fn work_under_the_band_or_a_tool_cell_opens_without_its_gap_row() {
        let mut ui = test_ui();
        assert!(!ui.work_opens_dense(false), "under any other row the gap row stays");
        ui.history_tail = super::HistoryTail::UserBand;
        assert!(ui.work_opens_dense(false), "the band closes on a blank row of its own");
        assert!(ui.work_opens_dense(true), "and a stream's tail is said under it as closely");
        ui.history_tail = super::HistoryTail::ToolCell;
        assert!(!ui.work_opens_dense(false), "no tool cell is in the viewport");
        let ids = BlockIdGen::default();
        ui.block(tool_call(&ids, "toolu_read", "read_file", &json!({ "path": "src/parser.rs" })));
        assert!(ui.work_opens_dense(false), "a tool cell under a tool cell leaves its gap row off");
        assert!(!ui.work_opens_dense(true), "a stream's tail under a tool cell keeps it");
        ui.view = super::super::style::ConversationView::Turns;
        ui.history_tail = super::HistoryTail::Answer;
        assert!(ui.work_opens_dense(false), "a tool hangs directly under its preamble");
    }

    /// While the model thinks, the row under the working row shows the
    /// sentence it is writing and the row says `Thinking`: fragments join as
    /// they were written, the next block's first sentence takes the row once
    /// it has a word and the sentence on the row has stood its dwell, and all
    /// of it goes when the answer begins. A look that does not ask for it
    /// shows neither, as before.
    #[test]
    fn thinking_shows_under_the_working_row_as_it_comes_and_goes_when_the_answer_begins() {
        use runtime::message_stream::BlockId;

        fn reason(ui: &mut super::Ui, id: BlockId, text: &str, done: bool) {
            ui.block(RenderBlock::Reasoning { id, text: text.to_string(), signature: None, done });
        }
        fn shown(ui: &super::Ui) -> String {
            let rows = ui.status.as_ref().map(|status| status.detail_lines(100)).unwrap_or_default();
            rows.iter().map(Line::plain).collect::<Vec<_>>().join(" ")
        }
        fn header(ui: &super::Ui) -> String {
            ui.status.as_ref().map(|status| status.header.clone()).unwrap_or_default()
        }

        let ids = BlockIdGen::default();
        let mut ui = test_ui();
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
        assert!(shown(&ui).is_empty());

        let first = ids.next();
        reason(&mut ui, first, "I should read the par", false);
        assert_eq!(header(&ui), "Thinking", "a block with no heading yet says it is thinking");
        assert!(shown(&ui).contains("I should read the par"), "{}", shown(&ui));
        reason(&mut ui, first, "ser before I change it", false);
        assert!(shown(&ui).contains("read the parser before I change it"), "{}", shown(&ui));

        reason(&mut ui, first, "", true);
        assert!(shown(&ui).contains("read the parser before I change it"), "between two blocks the row stands: {}", shown(&ui));
        let second = ids.next();
        reason(&mut ui, second, "Then the checker", false);
        assert!(shown(&ui).contains("read the parser before I change it"), "the row's sentence stands its dwell: {}", shown(&ui));
        ui.tick_status(Duration::from_secs(3) + crate::tui::thinking::ROW_DWELL);
        assert!(shown(&ui).contains("Then the checker"), "{}", shown(&ui));
        assert!(!shown(&ui).contains("change it"), "the sentence before is not on the row: {}", shown(&ui));

        ui.block(RenderBlock::TextDelta { id: ids.next(), text: "Here is what I found\n".to_string(), done: false });
        assert!(shown(&ui).is_empty(), "the answer began: {}", shown(&ui));
        reason(&mut ui, ids.next(), "Now the emitter", false);
        assert!(shown(&ui).contains("Now the emitter"), "a thought after the answer has its own row at once: {}", shown(&ui));


    }

    #[test]
    fn plain_thinking_appears_once_in_the_marks_status() {
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        ui.status = Some(super::Status::working(Duration::from_secs(3)));
        let ids = BlockIdGen::default();
        let thought = "Checking the leap year rule";
        let text = format!("{thought}. ");
        ui.block(RenderBlock::Reasoning {
            id: ids.next(),
            text: text.clone(),
            signature: None,
            done: false,
        });

        let status = ui.status.as_ref().expect("the turn is active");
        assert_eq!(status.header, super::super::strings::THINKING);
        let details = status.detail_lines(80);
        assert_eq!(details.len(), 1);
        assert!(details[0].plain().contains(thought));

        ui.flags.show_thinking = false;
        ui.block(RenderBlock::Reasoning {
            id: ids.next(),
            text,
            signature: None,
            done: false,
        });
        let status = ui.status.as_ref().expect("the turn is active");
        assert_eq!(status.header, thought);
    }

    /// The row under the working row is one row while the model thinks, at
    /// any width, from its first word to the answer: a long thought written a
    /// few characters at a time never takes a second row, and within a
    /// sentence the row only grows until it is full and then holds — the rows
    /// above it never move (the person, 2026-11-18: the work in progress
    /// jumped as the model typed). Another sentence takes the row once the
    /// one on it has stood its dwell, and the heading above it changes once a
    /// few seconds, however fast the sentences end.
    #[test]
    fn the_thinking_row_is_one_row_that_fills_and_holds() {
        use runtime::message_stream::BlockId;

        fn reason(ui: &mut super::Ui, id: BlockId, text: &str, done: bool) {
            ui.block(RenderBlock::Reasoning { id, text: text.to_string(), signature: None, done });
        }

        let thought = "I read the lexer and saw that the tokens carry their spans all the way through the parser. \
                       Then I will check the checker for the same thing before I change anything at all. \
                       The emitter reads the spans last, so it goes last.";
        for width in [40u16, 80, 120] {
            let ids = BlockIdGen::default();
            let mut ui = test_ui();
            ui.painter = super::super::painter::Painter::new(std::io::stdout(), width, 24, 1, false);
            ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
            let id = ids.next();
            let mut rows_seen: Vec<(Duration, String, String)> = Vec::new();
            let mut at = Duration::from_secs(3);
            let chars: Vec<char> = thought.chars().collect();
            for piece in chars.chunks(3) {
                ui.tick_status(at);
                reason(&mut ui, id, &piece.iter().collect::<String>(), false);
                let rows = ui.status.as_ref().expect("status").detail_lines(usize::from(width));
                assert_eq!(rows.len(), 1, "width {width}: one row, whatever has come: {rows:#?}");
                let row = rows[0].plain();
                assert!(unicode_width::UnicodeWidthStr::width(row.as_str()) <= usize::from(width), "width {width}: {row}");
                if rows_seen.last().is_none_or(|(_, last, _)| *last != row) {
                    let header = ui.status.as_ref().map(|status| status.header.clone()).unwrap_or_default();
                    rows_seen.push((at, row, header));
                }
                at += Duration::from_millis(30);
            }
            // A row that is not the sentence the one before it said replaced
            // it: the sentence changed — once the one on the row had stood
            // its dwell, or as the next began where the working row said it.
            let mut stood_from = Duration::from_secs(3);
            let mut replaced = 0;
            for pair in rows_seen.windows(2) {
                let ((_, before, _), (when, after, header)) = (&pair[0], &pair[1]);
                if crate::tui::thinking::same_sentence(before, after) {
                    continue;
                }
                let words = before.trim_start().split_once(' ').map_or(before.as_str(), |(_, words)| words);
                let (said, word) = (words.trim_end_matches('…'), header.trim_end_matches('…'));
                let said_above = said.starts_with(word) || word.starts_with(said);
                let stood = when.saturating_sub(stood_from);
                assert!(
                    said_above || stood >= crate::tui::thinking::ROW_DWELL,
                    "width {width}: replaced after {stood:?}: {rows_seen:#?}"
                );
                stood_from = *when;
                replaced += 1;
            }
            assert!(replaced >= 1, "width {width}: the row moves on to a later sentence: {rows_seen:#?}");
        }

        // The heading: three sentences end within a second; the row keeps the
        // first until it has stood its dwell, then takes the newest.
        let ids = BlockIdGen::default();
        let mut ui = test_ui();
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
        // When the body is hidden, the status header carries the sentences
        // and holds each one for the header dwell.
        ui.flags.show_thinking = false;
        let id = ids.next();
        reason(&mut ui, id, "Reading the lexer first. ", false);
        let header = |ui: &super::Ui| ui.status.as_ref().map(|status| status.header.clone()).unwrap_or_default();
        assert_eq!(header(&ui), "Reading the lexer first");
        reason(&mut ui, id, "Then the parser. ", false);
        reason(&mut ui, id, "Then the checker. ", false);
        assert_eq!(header(&ui), "Reading the lexer first", "a heading stands its dwell");
        ui.status.as_mut().expect("status").set_elapsed(Duration::from_secs(3) + crate::tui::view::HEADER_DWELL);
        assert_eq!(header(&ui), "Then the checker", "then the newest takes the row");
    }

    /// The turn's clock, not only the model's next delta, puts the words that
    /// wait for the row under the working row on it once the row's sentence
    /// has stood its dwell: a model that stops mid-thought for a while leaves
    /// its newest sentence there, not the one before it.
    #[test]
    fn the_turns_clock_puts_the_waiting_words_on_the_thinking_row() {
        use runtime::message_stream::BlockId;

        fn reason(ui: &mut super::Ui, id: BlockId, text: &str) {
            ui.block(RenderBlock::Reasoning { id, text: text.to_string(), signature: None, done: false });
        }
        fn shown(ui: &super::Ui) -> String {
            let rows = ui.status.as_ref().map(|status| status.detail_lines(100)).unwrap_or_default();
            rows.iter().map(Line::plain).collect::<Vec<_>>().join(" ")
        }

        let ids = BlockIdGen::default();
        let mut ui = test_ui();
        let start = Duration::from_secs(3);
        ui.status = Some(crate::tui::view::Status::working(start));
        let id = ids.next();
        reason(&mut ui, id, "**Reading the lexer**\n\nI read the lexer and the parser.");
        reason(&mut ui, id, " Then the che");
        assert!(shown(&ui).contains("I read the lexer and the parser"), "{}", shown(&ui));
        ui.tick_status(start + crate::tui::thinking::ROW_DWELL.saturating_sub(Duration::from_millis(1)));
        assert!(shown(&ui).contains("I read the lexer and the parser"), "not before its dwell: {}", shown(&ui));
        ui.tick_status(start + crate::tui::thinking::ROW_DWELL);
        assert!(shown(&ui).contains("Then the che"), "the clock moved on and no delta came: {}", shown(&ui));
    }

    /// One frame — the stream's due rows handed over, the head painted —
    /// fed to a terminal, and what that terminal's rows then read.
    fn painted(ui: &mut super::Ui, screen: &mut crate::tui::test_screen::TestScreen) -> Vec<String> {
        use crate::tui::test_screen::Glyph;
        ui.commit_stream();
        let _ = ui.paint_rows();
        screen.feed(&ui.painter.take_frame());
        (0..screen.rows())
            .map(|row| {
                screen
                    .looks(row)
                    .iter()
                    .filter_map(|(glyph, _)| match glyph {
                        Glyph::Blank => Some(' '),
                        Glyph::Narrow(ch) | Glyph::WideHead(ch) => Some(*ch),
                        Glyph::WideTail => None,
                    })
                    .collect()
            })
            .collect()
    }

    /// A big piece that comes after the gap a Gemini-like model leaves
    /// between pieces is drawn a few words a frame, not whole on the frame it
    /// came; and the words it held are said before whatever is said after the
    /// text ends (t-165470). The clock moves only where the test moves it —
    /// one frame from the piece to the first draw — so a machine whose clock
    /// reads the same twice, or a slow one, draws the same (t-166830).
    #[test]
    fn a_big_piece_is_drawn_a_few_words_a_frame_and_its_words_come_before_what_follows() {
        use crate::tui::test_screen::TestScreen;
        use std::fmt::Write as _;
        let drawn = |rows: &[String], word: &str| rows.iter().position(|row| row.contains(word));
        let mut ui = test_ui();
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(1)));
        let came = std::time::Instant::now();
        super::super::reveal::set_test_now(came);
        ui.reveal = super::super::reveal::Reveal::after_gap(Duration::from_millis(900), came);
        let mut screen = TestScreen::new(80, 24);
        let id = BlockIdGen::default().next();
        let piece = (1..=60).fold(String::new(), |mut piece, n| {
            let _ = write!(piece, "w{n:03} ");
            piece
        });
        ui.block(RenderBlock::TextDelta { id, text: piece, done: false });
        super::super::reveal::set_test_now(came + super::FRAME_TICK);
        let shown = painted(&mut ui, &mut screen);
        assert!(drawn(&shown, "w001").is_some(), "the first words come at once: {shown:#?}");
        assert!(drawn(&shown, "w060").is_none(), "the piece is not drawn whole on the frame it came: {shown:#?}");

        ui.block(RenderBlock::TextDelta { id, text: String::new(), done: true });
        ui.note(super::SystemLevel::Info, "said after the answer");
        let shown = painted(&mut ui, &mut screen);
        let (last_word, note) = (drawn(&shown, "w060"), drawn(&shown, "said after the answer"));
        assert!(last_word.is_some() && last_word < note, "every word stands above the line said after them: {shown:#?}");
    }

    /// The rows an answer said in `pieces` leaves in the transcript, blank
    /// rows aside, with `note` said after the piece numbered `at` while the
    /// answer is still coming.
    fn answer_rows(ui: &mut super::Ui, pieces: &[&str], note: Option<(usize, &str)>) -> Vec<String> {
        let id = BlockIdGen::default().next();
        for (index, piece) in pieces.iter().enumerate() {
            let done = index + 1 == pieces.len();
            ui.block(RenderBlock::TextDelta { id, text: (*piece).to_string(), done });
            if let Some((_, words)) = note.filter(|(at, _)| *at == index) {
                ui.note(super::SystemLevel::Info, words);
            }
        }
        ui.close_segment();
        history(ui).into_iter().filter(|row| !row.trim().is_empty()).collect()
    }

    /// A note said while the answer is still coming — Esc's `interrupted`,
    /// the view's line, an account switch — leaves the answer as it found it:
    /// the lines that came before it stand above it, the line still being
    /// written goes on under it, and the answer reads as it does with no note,
    /// no line twice and no fence or list cut in two (t-166830).
    fn assert_a_note_mid_answer_moves_nothing(fresh: impl Fn() -> super::Ui) {
        const NOTE: &str = "said while the answer streams";
        let answers: [&[&str]; 2] = [
            &["first line of the answer\nsecond line of the answer\nthe third is still being wr", "itten\n"],
            &["Before the code:\n\n```rust\nlet a = 1;\n", "let b = 2;\n```\n\n- one\n- two\n"],
        ];
        for pieces in answers {
            let alone = answer_rows(&mut fresh(), pieces, None);
            let mut said = answer_rows(&mut fresh(), pieces, Some((0, NOTE)));
            let at = said.iter().position(|row| row.contains(NOTE)).unwrap_or_else(|| panic!("the note is said: {said:#?}"));
            if pieces[0].starts_with("first line") {
                for line in ["first line of the answer", "second line of the answer"] {
                    assert!(said[..at].iter().any(|row| row.contains(line)), "`{line}` came before the note and stands above it: {said:#?}");
                }
                assert!(said[at..].iter().any(|row| row.contains("the third is still being written")), "{said:#?}");
            }
            said.remove(at);
            assert_eq!(said, alone, "the answer reads as it does with no note");
        }
    }

    #[test]
    fn a_note_said_while_the_answer_streams_stands_under_the_lines_that_came_before_it() {
        assert_a_note_mid_answer_moves_nothing(test_ui);
    }

    /// The same with the answer's words held for their frames
    /// ([`super::super::reveal`]): the note lets them out first.
    #[test]
    fn the_words_held_for_their_frames_come_before_a_note_said_while_the_answer_streams() {
        assert_a_note_mid_answer_moves_nothing(|| {
            let mut ui = test_ui();
            ui.reveal = super::super::reveal::Reveal::after_gap(Duration::from_millis(900), std::time::Instant::now());
            ui
        });
    }

    /// The end row's clock is the time where the machine is when the system
    /// says how far that is from UTC, and the UTC clock said to be one when it
    /// does not (t-166830). A unit test's machine stands at UTC.
    #[test]
    fn the_end_rows_clock_says_utc_where_no_zone_is_known() {
        assert_eq!(super::clock_at(0, None), "00:00 UTC");
        assert_eq!(super::clock_at(0, Some(9 * 3_600)), "09:00");
        assert_eq!(super::clock_at(0, Some(-5 * 3_600)), "19:00");
        assert_eq!(super::local_clock(0), "00:00");
    }

    /// A background shell's row says how long it has run, and goes once it
    /// has ended: the idle pane wakes each second while one runs, and rests
    /// when none does (t-165470).
    #[test]
    fn the_idle_pane_wakes_each_second_while_a_background_shell_runs() {
        let registry = runtime::task_registry::TaskRegistry::default();
        let mut ui = test_ui();
        ui.background_shells = registry.live_background_process_count(Some("session-under-test"));
        assert_eq!(ui.idle_tend(), super::IDLE_TEND);
        let task = registry.create_background_process("sleep 3", Some("Wait three seconds"), Some("session-under-test"));
        assert!(ui.idle_tend() <= Duration::from_secs(1));
        assert_eq!(ui.live_footer_tasks().len(), 1);
        registry.confirm_background_exit(&task.task_id);
        assert!(ui.live_footer_tasks().is_empty(), "the row goes on the next frame");
        assert_eq!(ui.idle_tend(), super::IDLE_TEND);
    }

    /// Where an answer's lines show unfinished (the marks look), the working
    /// row stands aside while the answer's words are the turn's newest —
    /// codex's rule, `hide_status_indicator` while a stream tail stands. Under
    /// the growing answer it moved down a row for every row said and back up
    /// as they went into the transcript: 11 moves in 15.7 s on 100×30
    /// (t-135806). (가) None while the words come. (나) None once the last
    /// piece has closed the text and the turn has not ended — the turn's end
    /// came 24 ms after it in the recording, and a row that stood for those
    /// 24 ms was a flash of its own. (다) Back for a call, for a thinking
    /// block, and for a wait it can name.
    #[test]
    fn the_working_row_stands_aside_while_an_answers_words_are_the_turns_newest() {
        use crate::tui::test_screen::TestScreen;
        use runtime::message_stream::types::{StreamPhase, ToolResultBody};
        let working = |rows: &[String]| rows.iter().any(|row| row.contains("to interrupt"));
        let words = |ui: &mut super::Ui, id, text: &str| {
            ui.block(RenderBlock::TextDelta { id, text: text.to_string(), done: false });
        };
        let mut ui = test_ui();
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(1)));
        let mut screen = TestScreen::new(80, 24);
        let ids = BlockIdGen::default();
        let shown = painted(&mut ui, &mut screen);
        assert!(working(&shown), "before anything is said the row says the turn runs: {shown:#?}");

        // (가) Twelve lines, each in two pieces.
        let id = ids.next();
        for n in 1..=12 {
            for piece in [format!("{n}. the case "), format!("number {n} holds.\n")] {
                words(&mut ui, id, &piece);
                let shown = painted(&mut ui, &mut screen);
                assert!(!working(&shown), "line {n}: the working row stands under the words: {shown:#?}");
            }
        }

        // (나) The last piece closes the text; the turn has not ended.
        ui.block(RenderBlock::TextDelta { id, text: String::new(), done: true });
        let shown = painted(&mut ui, &mut screen);
        assert!(!working(&shown), "the text closed and the turn has not ended: {shown:#?}");
        ui.tick_status(Duration::from_secs(2));
        let shown = painted(&mut ui, &mut screen);
        assert!(!working(&shown), "a tick before the turn's end: {shown:#?}");

        // (다) A call, and its result …
        ui.block(tool_call(&ids, "toolu_read", "read_file", &json!({ "path": "src/parser.rs" })));
        let shown = painted(&mut ui, &mut screen);
        assert!(working(&shown), "a call brings the working row back: {shown:#?}");
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("toolu_read".to_string()),
            is_error: false,
            body: ToolResultBody::Text { content: "fn parse() {}\n".to_string(), truncated: false },
        });
        // … a thinking block …
        let id = ids.next();
        words(&mut ui, id, "More words come.");
        let shown = painted(&mut ui, &mut screen);
        assert!(!working(&shown), "words again: the row stands aside: {shown:#?}");
        ui.block(RenderBlock::Reasoning {
            id: ids.next(),
            text: "Weighing the cases".to_string(),
            signature: None,
            done: false,
        });
        let shown = painted(&mut ui, &mut screen);
        assert!(working(&shown), "a thinking block brings it back: {shown:#?}");
        // … and a wait it can name.
        let id = ids.next();
        words(&mut ui, id, "And more words.");
        let shown = painted(&mut ui, &mut screen);
        assert!(!working(&shown), "words again: the row stands aside: {shown:#?}");
        ui.block(RenderBlock::StreamPhase(StreamPhase::QuietWaiting { since_secs: 15 }));
        let shown = painted(&mut ui, &mut screen);
        assert!(working(&shown), "a named wait brings it back: {shown:#?}");
    }

    /// A turn at work in the marks look, its clock at one second: lines show
    /// as they are written and the work stands under the transcript.
    fn marks_turn() -> super::Ui {
        let mut ui = test_ui();
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(1)));
        ui
    }

    #[test]
    fn ctrl_o_during_a_turn_expands_and_folds_the_active_work() {
        use super::{keymap, Action, KeyCode, KeyEvent, KeyModifiers};
        use crate::tui::{style::ConversationView, test_screen::TestScreen};
        let mut ui = marks_turn();
        ui.view = ConversationView::Turns;
        let mut screen = TestScreen::new(80, 24);
        ui.user_cell("Check both files.");
        let ids = BlockIdGen::default();
        for (id, path) in [("first", "src/one.rs"), ("second", "src/two.rs")] {
            ui.block(tool_call(&ids, id, "read_file", &json!({ "path": path })));
        }

        let compact = painted(&mut ui, &mut screen);
        assert!(compact.iter().any(|row| row.contains("Read 2 files")), "{compact:#?}");
        assert!(compact.iter().any(|row| row.contains("ctrl+o details")), "{compact:#?}");
        let scrollback = screen.scrollback.len();
        let toggle = keymap::match_shortcut(&KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL), true, true);
        assert_eq!(toggle, Some(Action::ToggleView));
        assert!(ui.apply_turn_shortcut(toggle));
        let expanded = painted(&mut ui, &mut screen);
        for word in ["src/one.rs", "src/two.rs", "ctrl+o fold", "Check both files.", "full view"] {
            assert!(expanded.iter().any(|row| row.contains(word)), "{word}: {expanded:#?}");
        }
        assert_eq!(screen.scrollback.len(), scrollback);
        assert_eq!(ui.view, ConversationView::Full);
        assert!(ui.apply_turn_shortcut(toggle));
        let folded = painted(&mut ui, &mut screen);
        for word in ["Read 2 files", "ctrl+o details", "turns view"] {
            assert!(folded.iter().any(|row| row.contains(word)), "{word}: {folded:#?}");
        }
        assert_eq!(ui.view, ConversationView::Turns);
    }

    #[test]
    fn effort_steps_show_the_next_value_before_the_turn_ends() {
        use super::{keymap, Choice, Deferred, Effort, KeyCode, KeyEvent, KeyModifiers, KeyOutcome};
        let mut ui = test_ui();
        ui.show_choice(None, Effort::Medium);
        let up = KeyEvent::new(KeyCode::Char('.'), KeyModifiers::ALT);
        assert!(matches!(ui.idle_key(up), KeyOutcome::StepEffort(1)));
        assert_eq!(ui.next_effort(1), Some(Effort::High));
        assert!(ui.apply_turn_shortcut(keymap::match_shortcut(&up, true, true)));
        assert_eq!(ui.footer_effort(), Effort::High.canonical());

        let down = KeyEvent::new(KeyCode::Char('≤'), KeyModifiers::NONE);
        assert!(ui.apply_turn_shortcut(keymap::match_shortcut(&down, true, true)));
        assert_eq!(ui.footer_effort(), Effort::Medium.canonical());
        assert!(matches!(ui.deferred.as_slice(), [Deferred::Choice(Choice::Effort(Effort::Medium))]));
        ui.show_choice(None, Effort::Off);
        assert!(ui.next_effort(-1).is_none());
    }

    /// The working row stands aside from the frame the answer's first cell is
    /// drawn, not from its first piece. A piece that draws nothing — an empty
    /// one, blank space, the label held back at a block's start, a number
    /// waiting for its marker — leaves the row with its clock and its
    /// interrupt key, where before the row went at once and the screen showed
    /// neither the words nor the turn at work (t-135806, the second review).
    /// In every frame the row stands exactly while nothing of the answer does.
    #[test]
    fn the_working_row_stands_aside_once_a_word_of_the_answer_is_drawn() {
        use crate::tui::test_screen::TestScreen;
        use runtime::message_stream::types::StreamPhase;
        let working = |rows: &[String]| rows.iter().any(|row| row.contains("1s") && row.contains("to interrupt"));
        let drawn = |rows: &[String], words: &str| rows.iter().any(|row| row.contains(words));
        let label = runtime::REASONING_PASSPORT_LABEL;
        let rest_of_the_label = format!("{}\nWords.", &label[8..]);
        for (first, then) in [
            ("", "Words."),
            ("   ", "Words."),
            ("\n", "Words."),
            (&label[..8], rest_of_the_label.as_str()),
            ("42", " is the answer. Words."),
        ] {
            let mut ui = marks_turn();
            let mut screen = TestScreen::new(80, 24);
            let id = BlockIdGen::default().next();
            ui.block(RenderBlock::TextDelta { id, text: first.to_string(), done: false });
            let shown = painted(&mut ui, &mut screen);
            let of_it = first.trim();
            if of_it.is_empty() || !drawn(&shown, of_it) {
                assert!(working(&shown), "{first:?} draws nothing and the working row went with it: {shown:#?}");
            } else {
                assert!(!working(&shown), "{first:?} is drawn and the working row stands under it: {shown:#?}");
            }
            ui.block(RenderBlock::TextDelta { id, text: then.to_string(), done: false });
            let shown = painted(&mut ui, &mut screen);
            assert!(drawn(&shown, "Words."), "{first:?} + {then:?}: the words stand: {shown:#?}");
            assert!(!working(&shown), "{first:?} + {then:?}: the words are drawn, the row stands aside: {shown:#?}");
        }

        // A number under a list item waits for its marker and draws nothing:
        // the row the quiet stream brought back stays until the item's words.
        let mut ui = marks_turn();
        let mut screen = TestScreen::new(80, 24);
        let id = BlockIdGen::default().next();
        ui.block(RenderBlock::TextDelta { id, text: "1. one\n".to_string(), done: false });
        let shown = painted(&mut ui, &mut screen);
        assert!(!working(&shown), "the first item is drawn: {shown:#?}");
        ui.block(RenderBlock::StreamPhase(StreamPhase::QuietWaiting { since_secs: 15 }));
        let shown = painted(&mut ui, &mut screen);
        assert!(working(&shown), "the quiet stream brings the row back: {shown:#?}");
        for piece in ["4", "2", "."] {
            ui.block(RenderBlock::TextDelta { id, text: piece.to_string(), done: false });
            let shown = painted(&mut ui, &mut screen);
            assert!(!drawn(&shown, "42"), "{piece:?}: the number waits for its marker: {shown:#?}");
            assert!(working(&shown), "{piece:?}: nothing new is drawn and the working row went: {shown:#?}");
        }
        ui.block(RenderBlock::TextDelta { id, text: " forty-two".to_string(), done: false });
        let shown = painted(&mut ui, &mut screen);
        assert!(drawn(&shown, "forty-two"), "the item stands: {shown:#?}");
        assert!(!working(&shown), "the item's words are drawn, the row stands aside: {shown:#?}");
    }

    /// What is said after the answer's words is newer than they are, and the
    /// working row is back in the frame that shows it: an error, a notice, a
    /// result no call announced, and the housekeeping word only the working
    /// row carries — a context trim said while the row stood aside was not
    /// read until the next words (t-135806, the second review).
    #[test]
    fn the_working_row_comes_back_for_what_is_said_after_the_words() {
        use crate::tui::test_screen::TestScreen;
        use runtime::message_stream::types::ToolResultBody;
        use runtime::message_stream::{NotificationRoad, SystemLevel};
        let working = |rows: &[String]| rows.iter().any(|row| row.contains("to interrupt"));
        let ids = BlockIdGen::default();
        let trim = "Context trim · cleared 3 old results";
        let cases = [
            (
                "an error",
                RenderBlock::System {
                    id: ids.next(),
                    level: SystemLevel::Error,
                    text: "the provider refused the request".to_string(),
                },
                "the provider refused the request",
            ),
            (
                "a notice",
                RenderBlock::Notification {
                    id: ids.next(),
                    title: "zo".to_string(),
                    body: "the build is green".to_string(),
                    level: SystemLevel::Info,
                    road: NotificationRoad::Window,
                },
                "the build is green",
            ),
            (
                "a result no call announced",
                RenderBlock::ToolResult {
                    id: ids.next(),
                    tool_call_id: ToolCallId("toolu_unannounced".to_string()),
                    is_error: false,
                    body: ToolResultBody::Text { content: "unannounced output\n".to_string(), truncated: false },
                },
                "unannounced output",
            ),
            (
                "housekeeping",
                RenderBlock::System { id: ids.next(), level: SystemLevel::Housekeeping, text: trim.to_string() },
                trim,
            ),
        ];
        for (what, block, says) in cases {
            let mut ui = marks_turn();
            let mut screen = TestScreen::new(80, 24);
            ui.block(RenderBlock::TextDelta { id: ids.next(), text: "The words come first.".to_string(), done: false });
            let shown = painted(&mut ui, &mut screen);
            assert!(!working(&shown), "{what}: the words stand and the row stands aside: {shown:#?}");
            ui.block(block);
            let shown = painted(&mut ui, &mut screen);
            assert!(shown.iter().any(|row| row.contains(says)), "{what} is on screen: {shown:#?}");
            assert!(working(&shown), "{what} is newer than the words and the working row is not back: {shown:#?}");
        }
    }

    /// Words that stop for as long as the marks look waits before it names a
    /// request's wait ([`crate::tui::view::WAIT_NAMED_AFTER`]) bring the
    /// working row back on the clock alone: no phase need say the stream went
    /// quiet, and without one the row stayed away until the quiet bar, a
    /// minute by default (t-135806, the second review). Within that the row
    /// stays aside; the next words send it aside again, and a piece that
    /// draws nothing does not.
    #[test]
    fn the_working_row_comes_back_when_the_words_stop() {
        use crate::tui::test_screen::TestScreen;
        use crate::tui::view::WAIT_NAMED_AFTER;
        let working = |rows: &[String]| rows.iter().any(|row| row.contains("to interrupt"));
        let words = |ui: &mut super::Ui, id, text: &str| {
            ui.block(RenderBlock::TextDelta { id, text: text.to_string(), done: false });
        };
        let mut ui = marks_turn();
        let mut screen = TestScreen::new(80, 24);
        let id = BlockIdGen::default().next();
        let first = ui.status.as_ref().map(|status| status.elapsed).unwrap_or_default();
        let just_under = WAIT_NAMED_AFTER.saturating_sub(Duration::from_millis(1));
        words(&mut ui, id, "The words come.");
        let shown = painted(&mut ui, &mut screen);
        assert!(!working(&shown), "the words stand: {shown:#?}");
        ui.tick_status(first + just_under);
        let shown = painted(&mut ui, &mut screen);
        assert!(!working(&shown), "within the bar the row stays aside: {shown:#?}");
        ui.tick_status(first + WAIT_NAMED_AFTER);
        let shown = painted(&mut ui, &mut screen);
        assert!(working(&shown), "the words stopped for the bar and no phase came: {shown:#?}");

        words(&mut ui, id, "");
        let shown = painted(&mut ui, &mut screen);
        assert!(working(&shown), "a piece that draws nothing leaves the row: {shown:#?}");
        let again = first + WAIT_NAMED_AFTER;
        words(&mut ui, id, " More words.");
        let shown = painted(&mut ui, &mut screen);
        assert!(!working(&shown), "the next words send it aside: {shown:#?}");
        ui.tick_status(again + just_under);
        let shown = painted(&mut ui, &mut screen);
        assert!(!working(&shown), "the bar counts from the newest words: {shown:#?}");
        ui.tick_status(again + WAIT_NAMED_AFTER);
        let shown = painted(&mut ui, &mut screen);
        assert!(working(&shown), "and past it the row is back: {shown:#?}");
    }

    /// The answer's first line stands where its newline leaves it from its
    /// first word. The `turns` view holds a text's first rows under the gap
    /// row their first emission opens with, and the line drawn while it was
    /// written stood without it: as the line ended it went a row down on a
    /// screen with room, and on a full one the rows above it went a row up
    /// (t-135806, the second review: 14 → 15). The frame its newline brings
    /// changes nothing on screen — after a step and before any, on an empty
    /// screen and a full one.
    #[test]
    fn the_answers_first_line_stands_where_its_newline_leaves_it() {
        use crate::tui::test_screen::TestScreen;
        use runtime::message_stream::types::ToolResultBody;
        for (what, full, step) in [
            ("an empty screen, after a step", false, true),
            ("an empty screen, before any step", false, false),
            ("a full screen, after a step", true, true),
            ("a full screen, before any step", true, false),
        ] {
            let mut ui = marks_turn();
            ui.view = super::super::style::ConversationView::Turns;
            let mut screen = TestScreen::new(80, 24);
            if full {
                let earlier: Vec<Line> = (0..40).map(|n| Line::from_text(format!("earlier row {n}"))).collect();
                ui.history(&earlier);
            }
            ui.user_cell("Fix the dates.");
            painted(&mut ui, &mut screen);
            let ids = BlockIdGen::default();
            if step {
                ui.block(tool_call(&ids, "toolu_read", "read_file", &json!({ "path": "src/dates.rs" })));
                ui.block(RenderBlock::ToolResult {
                    id: ids.next(),
                    tool_call_id: ToolCallId("toolu_read".to_string()),
                    is_error: false,
                    body: ToolResultBody::Text { content: "fn main() {}\n".to_string(), truncated: false },
                });
                painted(&mut ui, &mut screen);
            }
            let id = ids.next();
            for piece in ["1. The first ", "case holds."] {
                ui.block(RenderBlock::TextDelta { id, text: piece.to_string(), done: false });
                painted(&mut ui, &mut screen);
            }
            let written = painted(&mut ui, &mut screen);
            assert!(
                written.iter().any(|row| row.contains("The first case holds.")),
                "{what}: the line stands as it is written: {written:#?}"
            );
            ui.block(RenderBlock::TextDelta { id, text: "\n".to_string(), done: false });
            let landed = painted(&mut ui, &mut screen);
            assert_eq!(landed, written, "{what}: the newline moved rows on screen");
        }
    }

    /// What a turn's stream brings, an event at a time, for [`turn_frames`].
    enum Event {
        /// Words, eight characters a piece as the recording's server sent
        /// them, then the block's end.
        Says(String),
        /// A thinking block, whole.
        Thinks(String),
        /// A call, then its result.
        Step(&'static str, &'static str, Value, runtime::message_stream::types::ToolResultBody),
    }

    /// A turn on a pane `cols` × `rows` in the marks look: the person's
    /// `words`, the `events`, and the turn's end — what the screen showed
    /// after every event, and after every piece of words. `banded`: the
    /// person's band closes on a blank row of its own, as where the terminal
    /// answers the colour query.
    fn turn_frames(cols: u16, rows: u16, banded: bool, words: &str, events: Vec<Event>) -> Vec<Vec<String>> {
        use crate::tui::test_screen::TestScreen;
        let mut ui = marks_turn();
        ui.view = super::super::style::ConversationView::Turns;
        ui.painter = super::super::painter::Painter::new(std::io::stdout(), cols, rows, 1, false);
        ui.painter.set_height(1);
        ui.painter.take_frame();
        let mut screen = TestScreen::new(cols, rows);
        let ids = BlockIdGen::default();
        ui.user_cell(words);
        if banded {
            ui.history_tail = super::HistoryTail::UserBand;
        }
        // Keep real scrollback with every frame so ordinary scrolling after
        // saturation cannot be mistaken for a call folding or disappearing.
        let frame = |ui: &mut super::Ui, screen: &mut TestScreen| {
            use crate::tui::test_screen::Glyph;
            let visible = painted(ui, screen);
            let mut rows: Vec<String> = screen.scrollback.iter().map(|line| {
                line.iter().filter_map(|cell| match cell.glyph {
                    Glyph::Blank => Some(' '),
                    Glyph::Narrow(c) | Glyph::WideHead(c) => Some(c),
                    Glyph::WideTail => None,
                }).collect()
            }).collect();
            rows.extend(visible);
            rows
        };
        let mut frames = vec![frame(&mut ui, &mut screen)];
        for event in events {
            match event {
                Event::Says(text) => {
                    let id = ids.next();
                    let chars: Vec<char> = text.chars().collect();
                    for piece in chars.chunks(8) {
                        ui.block(RenderBlock::TextDelta { id, text: piece.iter().collect(), done: false });
                        frames.push(frame(&mut ui, &mut screen));
                    }
                    ui.block(RenderBlock::TextDelta { id, text: String::new(), done: true });
                }
                Event::Thinks(text) => ui.block(RenderBlock::Reasoning { id: ids.next(), text, signature: None, done: true }),
                Event::Step(id, name, input, body) => {
                    ui.block(tool_call(&ids, id, name, &input));
                    frames.push(frame(&mut ui, &mut screen));
                    ui.block(RenderBlock::ToolResult { id: ids.next(), tool_call_id: ToolCallId(id.to_string()), is_error: false, body });
                }
            }
            frames.push(frame(&mut ui, &mut screen));
        }
        // The turn's end, as `run_turn` says it.
        ui.close_segment();
        ui.flush_transcript_reasoning();
        ui.retire_tool_cell();
        ui.status = None;
        ui.history(&[Line::empty(), Line::from_text("✓ Done in 3s")]);
        frames.push(frame(&mut ui, &mut screen));
        frames
    }

    /// (frame, 1-based screen row) of every frame a row holding `words`
    /// stands in, the topmost such row.
    fn rows_of(frames: &[Vec<String>], words: &str) -> Vec<(usize, usize)> {
        frames
            .iter()
            .enumerate()
            .filter_map(|(index, shown)| shown.iter().position(|row| row.contains(words)).map(|row| (index, row + 1)))
            .collect()
    }

    /// The person's turn from the recording (t-135806, F6): a preamble, two
    /// reads, a preamble, an edit and a run, then `answer`.
    fn leap_year_turn_frames(cols: u16, rows: u16, banded: bool, answer: &str) -> Vec<Vec<String>> {
        use runtime::message_stream::types::ToolResultBody;
        let text = |content: &str| ToolResultBody::Text { content: content.to_string(), truncated: false };
        let edited = json!({
            "filePath": "dates.py", "oldString": "28", "newString": "29 if leap else 28",
            "structuredPatch": [{"oldStart": 3, "oldLines": 1, "newStart": 3, "newLines": 1, "lines": ["-28", "+29 if leap else 28"]}]
        })
        .to_string();
        let edit = json!({ "path": "dates.py", "old_string": "28", "new_string": "29 if leap else 28" });
        let run = format_tool_result_from_raw("bash", r#"{"stdout": "OK", "stderr": "", "exit_code": 0}"#, false);
        let events = vec![
            Event::Says("I will read the code and its tests first.".to_string()),
            Event::Step("toolu_read_1", "read_file", json!({ "path": "dates.py" }), text("def days(month, year):\n")),
            Event::Step("toolu_read_2", "read_file", json!({ "path": "test_dates.py" }), text("import unittest\n")),
            Event::Says("February always has 28 days here. I will add the leap-year rule.".to_string()),
            Event::Step("toolu_edit", "edit_file", edit, format_tool_result_from_raw("edit_file", &edited, false)),
            Event::Step("toolu_run", "bash", json!({ "command": "python3 test_dates.py" }), run),
            Event::Says(answer.to_string()),
        ];
        turn_frames(cols, rows, banded, "Make the month counts right for leap years and run the tests.", events)
    }

    /// Replays the two preambles, reads, edit and command in the position report.
    /// Include the waiting row in the bottom edge: the next words take its place.
    #[test]
    fn turns_work_bottom_never_rises_between_frames() {
        let module = module_path!().split_once("::").map_or(module_path!(), |(_, path)| path);
        if !super::super::style::in_fresh_run(&format!("{module}::turns_work_bottom_never_rises_between_frames")) {
            return;
        }
        super::super::style::init(&crate::preferences::Preferences::default());
        let frames = leap_year_turn_frames(100, 30, true, "All checks passed.");
        let bottom = |rows: &[String]| {
            let composer = rows.iter().position(|row| row.trim_start().starts_with('╭')).expect("marks composer");
            rows[..composer].iter().rposition(|row| !row.trim().is_empty()).expect("work above composer")
        };
        for (index, pair) in frames.windows(2).enumerate() {
            assert!(bottom(&pair[1]) >= bottom(&pair[0]), "frame {index} → {}: bottom {} → {}\n{:#?}\n{:#?}",
                index + 1, bottom(&pair[0]) + 1, bottom(&pair[1]) + 1, pair[0], pair[1]);
        }
    }

    type BlockTag = (&'static str, u64, String);

    fn count_stream_pushes<T>(run: impl FnOnce() -> T) -> (T, usize) {
        super::TEST_STREAM_PUSHES.with(|cell| cell.set(0));
        let value = run();
        let pushes = super::TEST_STREAM_PUSHES.with(std::cell::Cell::get);
        (value, pushes)
    }

    fn block_tag(block: &RenderBlock) -> BlockTag {
        match block {
            RenderBlock::TextDelta { id, text, done } => ("text", id.0, format!("{done}:{text}")),
            RenderBlock::ToolCall { id, tool_call_id, .. } => ("tool_call", id.0, tool_call_id.0.clone()),
            RenderBlock::ToolResult { id, tool_call_id, .. } => ("tool_result", id.0, tool_call_id.0.clone()),
            RenderBlock::UserQuestionPrompt(prompt) => ("question", prompt.id.0, prompt.question.clone()),
            RenderBlock::PermissionPrompt(prompt) => ("permission", prompt.id.0, prompt.tool_name.clone()),
            _ => ("other", 0, String::new()),
        }
    }

    fn full_screen_rows(ui: &mut super::Ui, screen: &mut crate::tui::test_screen::TestScreen) -> Vec<String> {
        use crate::tui::test_screen::Glyph;
        let visible = painted(ui, screen);
        let mut rows: Vec<String> = screen
            .scrollback
            .iter()
            .map(|line| {
                line.iter()
                    .filter_map(|cell| match cell.glyph {
                        Glyph::Blank => Some(' '),
                        Glyph::Narrow(ch) | Glyph::WideHead(ch) => Some(ch),
                        Glyph::WideTail => None,
                    })
                    .collect()
            })
            .collect();
        rows.extend(visible);
        rows
    }

    fn past_stream_interval() -> std::time::Instant {
        std::time::Instant::now()
            .checked_sub(super::STREAM_FRAME_INTERVAL + Duration::from_millis(5))
            .unwrap_or_else(std::time::Instant::now)
    }

    struct BatchProbe {
        should_draw: bool,
        pushes: usize,
        published: Vec<BlockTag>,
        cancelled: usize,
        permission_blocked: bool,
        question_blocked: bool,
    }

    fn run_block_batch(
        ui: &mut super::Ui,
        rx: &mut tokio::sync::mpsc::Receiver<RenderBlock>,
        last_assistant: &mut String,
        autonomous_writes: bool,
        last_draw: std::time::Instant,
    ) -> BatchProbe {
        run_block_batch_at(ui, rx, last_assistant, autonomous_writes, last_draw, None)
    }

    fn run_block_batch_at(
        ui: &mut super::Ui,
        rx: &mut tokio::sync::mpsc::Receiver<RenderBlock>,
        last_assistant: &mut String,
        autonomous_writes: bool,
        last_draw: std::time::Instant,
        now: Option<std::time::Instant>,
    ) -> BatchProbe {
        let first_block = rx.try_recv().expect("at least one block queued");
        let mut published = Vec::new();
        let mut cancelled = 0usize;
        let mut permission_blocked = false;
        let mut question_blocked = false;
        let (should_draw, pushes) = count_stream_pushes(|| {
            let mut ctx = super::TurnBlockBatchContext {
                session_id: "test-session",
                last_assistant,
                autonomous_writes,
                closing: ui.exit.is_some(),
                permission_blocked: &mut permission_blocked,
                question_blocked: &mut question_blocked,
                last_draw,
                now,
            };
            super::process_turn_block_batch(
                ui,
                first_block,
                rx,
                &mut ctx,
                |block| {
                    published.push(block_tag(block));
                    None
                },
                || cancelled += 1,
            )
        });
        BatchProbe {
            should_draw,
            pushes,
            published,
            cancelled,
            permission_blocked,
            question_blocked,
        }
    }

    struct StreamFixture {
        ui: super::Ui,
        screen: crate::tui::test_screen::TestScreen,
        assistant: String,
    }

    impl StreamFixture {
        fn new(ui: super::Ui) -> Self {
            Self {
                ui,
                screen: crate::tui::test_screen::TestScreen::new(80, 24),
                assistant: String::new(),
            }
        }

        fn painted(&mut self) -> Vec<String> {
            painted(&mut self.ui, &mut self.screen)
        }

        fn full_rows(&mut self) -> Vec<String> {
            full_screen_rows(&mut self.ui, &mut self.screen)
        }

        fn run_unbatched(&mut self, blocks: impl IntoIterator<Item = RenderBlock>) -> usize {
            count_stream_pushes(|| {
                for block in blocks {
                    self.ui.observe(&block, "test-session", &mut self.assistant);
                    self.ui.block(block);
                }
            })
            .1
        }

        fn run_batch(
            &mut self,
            rx: &mut tokio::sync::mpsc::Receiver<RenderBlock>,
            autonomous_writes: bool,
            last_draw: std::time::Instant,
        ) -> BatchProbe {
            run_block_batch(&mut self.ui, rx, &mut self.assistant, autonomous_writes, last_draw)
        }

        fn run_batch_at(
            &mut self,
            rx: &mut tokio::sync::mpsc::Receiver<RenderBlock>,
            autonomous_writes: bool,
            last_draw: std::time::Instant,
            now: std::time::Instant,
        ) -> BatchProbe {
            run_block_batch_at(&mut self.ui, rx, &mut self.assistant, autonomous_writes, last_draw, Some(now))
        }
    }

    struct QueuedBatch {
        tx: tokio::sync::mpsc::Sender<RenderBlock>,
        rx: tokio::sync::mpsc::Receiver<RenderBlock>,
        tags: Vec<BlockTag>,
    }

    impl QueuedBatch {
        fn new(capacity: usize, blocks: impl IntoIterator<Item = RenderBlock>) -> Self {
            let (tx, rx) = tokio::sync::mpsc::channel(capacity);
            let mut tags = Vec::new();
            for block in blocks {
                tags.push(block_tag(&block));
                tx.try_send(block).expect("queue block");
            }
            Self { tx, rx, tags }
        }
    }

    #[test]
    fn text_delta_batch_coalesces_markdown_pushes_with_exact_parity_and_cap() {
        let ids = BlockIdGen::default();
        let text_id = ids.next();
        let make_blocks = || {
            (0..70).map(|index| RenderBlock::TextDelta {
                id: text_id,
                text: format!("줄 {index:02}: **항목** 내용\n"),
                done: index + 1 == 70,
            })
        };

        // Baseline: 1-by-1 unbatched delivery.
        let mut baseline = StreamFixture::new(test_ui());
        assert_eq!(baseline.run_unbatched(make_blocks()), 70);
        let baseline_rows = baseline.full_rows();

        // Batched delivery over block_rx: capped at BLOCK_COALESCE_BATCH (64).
        let mut batched = StreamFixture::new(test_ui());
        let mut batch = QueuedBatch::new(128, make_blocks());

        let first = batched.run_batch(&mut batch.rx, false, std::time::Instant::now());
        assert!(first.should_draw, "first visible text draws immediately");
        assert_eq!(first.published.len(), super::BLOCK_COALESCE_BATCH);
        assert_eq!(batch.rx.len(), 6, "batch cap leaves remaining items for the next wake");
        assert_eq!(first.pushes, 2, "64 deltas reduce to 1st + 1 flushed markdown push");
        let _ = batched.full_rows();

        let second = batched.run_batch(&mut batch.rx, false, past_stream_interval());
        assert_eq!(second.published.len(), 6);
        assert!(batch.rx.try_recv().is_err());
        assert_eq!(second.pushes, 3, "5 done:false (2 pushes) + 1 done:true");

        let mut all_published = first.published;
        all_published.extend(second.published);
        assert_eq!(all_published, batch.tags);
        assert_eq!(batched.assistant, baseline.assistant);
        assert_eq!(batched.ui.last_answer, baseline.ui.last_answer);
        assert_eq!(batched.full_rows(), baseline_rows);

        // Reproducible 64-chunk done:false batch gain: 64 -> 2 markdown pushes.
        let mut pure = StreamFixture::new(test_ui());
        let pure_id = ids.next();
        let mut pure_batch = QueuedBatch::new(
            64,
            (0..super::BLOCK_COALESCE_BATCH).map(|n| RenderBlock::TextDelta {
                id: pure_id,
                text: format!("line {n}\n"),
                done: false,
            }),
        );
        let pure_probe = pure.run_batch(&mut pure_batch.rx, false, std::time::Instant::now());
        assert_eq!(pure_probe.pushes, 2);
    }

    #[test]
    fn first_visible_text_exempts_last_draw_gate_only_until_first_draw() {
        let ids = BlockIdGen::default();
        let label = runtime::REASONING_PASSPORT_LABEL;
        let t0 = std::time::Instant::now();
        let before_gate = t0 + Duration::from_millis(15);
        let at_gate = t0 + super::STREAM_FRAME_INTERVAL;

        // Invisible spaces do not bypass the 16ms gate; first visible text after spaces does.
        let mut spaces = StreamFixture::new(test_ui());
        let spaces_id = ids.next();
        let (stx, mut srx) = tokio::sync::mpsc::channel(16);
        for (piece, now) in [("", t0), ("   ", before_gate)] {
            stx.try_send(RenderBlock::TextDelta { id: spaces_id, text: piece.into(), done: false }).unwrap();
            let probe = spaces.run_batch_at(&mut srx, false, t0, now);
            assert!(!probe.should_draw, "{piece:?} is invisible and must not bypass last_draw");
        }
        stx.try_send(RenderBlock::TextDelta { id: spaces_id, text: "첫 글".into(), done: false }).unwrap();
        assert!(spaces.run_batch_at(&mut srx, false, t0, t0).should_draw);
        assert!(spaces.painted().iter().any(|row| row.contains("첫 글")));

        // Label only strips at the exact start: after spaces, a label prefix is visible text.
        let mut after_spaces = StreamFixture::new(test_ui());
        let after_spaces_id = ids.next();
        let (atx, mut arx) = tokio::sync::mpsc::channel(8);
        atx.try_send(RenderBlock::TextDelta { id: after_spaces_id, text: "   ".into(), done: false }).unwrap();
        assert!(!after_spaces.run_batch_at(&mut arx, false, t0, t0).should_draw);
        atx.try_send(RenderBlock::TextDelta { id: after_spaces_id, text: label[..8].into(), done: false }).unwrap();
        assert!(after_spaces.run_batch_at(&mut arx, false, t0, t0).should_draw);
        assert!(after_spaces.painted().iter().any(|row| row.contains(&label[..8])));

        // Invisible newline in a fresh StreamFixture does not bypass the 16ms gate.
        let mut newline = StreamFixture::new(test_ui());
        let newline_id = ids.next();
        let (ntx, mut nrx) = tokio::sync::mpsc::channel(8);
        ntx.try_send(RenderBlock::TextDelta { id: newline_id, text: "\n".into(), done: false }).unwrap();
        assert!(!newline.run_batch_at(&mut nrx, false, t0, before_gate).should_draw);
        ntx.try_send(RenderBlock::TextDelta { id: newline_id, text: "개행 뒤".into(), done: false }).unwrap();
        assert!(newline.run_batch_at(&mut nrx, false, t0, t0).should_draw);
        assert!(newline.painted().iter().any(|row| row.contains("개행 뒤")));

        // Split leading passport label in a fresh StreamFixture stays hidden, then first visible text draws at 0ms.
        let mut fixture = StreamFixture::new(test_ui());
        let id = ids.next();
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        tx.try_send(RenderBlock::TextDelta { id, text: label[..8].into(), done: false }).unwrap();
        assert!(!fixture.run_batch_at(&mut rx, false, t0, before_gate).should_draw);
        tx.try_send(RenderBlock::TextDelta {
            id,
            text: format!("{}첫 보이는 글", &label[8..]),
            done: false,
        })
        .unwrap();
        assert!(fixture.run_batch_at(&mut rx, false, t0, t0).should_draw);
        let rows = fixture.painted();
        assert!(rows.iter().any(|row| row.contains("첫 보이는 글")), "{rows:#?}");
        assert!(!rows.iter().any(|row| row.contains(label)), "passport label stripped: {rows:#?}");

        // Subsequent deltas of the drawn segment obey the deterministic 16ms gate (0ms/15ms blocked, 16ms draws).
        tx.try_send(RenderBlock::TextDelta { id, text: " 후속".into(), done: false }).unwrap();
        assert!(!fixture.run_batch_at(&mut rx, false, t0, t0).should_draw);
        tx.try_send(RenderBlock::TextDelta { id, text: " 대기".into(), done: false }).unwrap();
        assert!(!fixture.run_batch_at(&mut rx, false, t0, before_gate).should_draw);
        tx.try_send(RenderBlock::TextDelta { id, text: " 끝".into(), done: true }).unwrap();
        assert!(fixture.run_batch_at(&mut rx, false, t0, at_gate).should_draw);

        // Single-chunk done:true answer also bypasses 16ms gate on first visible text.
        let mut single = StreamFixture::new(test_ui());
        let mut single_batch = QueuedBatch::new(
            4,
            [RenderBlock::TextDelta { id: ids.next(), text: "단답.".into(), done: true }],
        );
        assert!(single.run_batch_at(&mut single_batch.rx, false, t0, t0).should_draw);
        let single_rows = single.full_rows();
        assert!(single_rows.iter().any(|row| row.contains("단답.")), "{single_rows:#?}");
    }

    #[test]
    fn unfinished_text_buffer_clears_at_turn_boundary_without_merging_across_turns() {
        let assistant_entries = |ui: &super::Ui| -> Vec<String> {
            ui.transcript_items
                .iter()
                .filter_map(|entry| match entry {
                    transcript::Entry::Replay(ReplayItem::Assistant(text)) => Some(text.clone()),
                    _ => None,
                })
                .collect()
        };
        let end_turn = |fixture: &mut StreamFixture| {
            fixture.ui.close_segment();
            fixture.ui.flush_transcript_reasoning();
        };

        // Interrupted before any completed answer.
        let ids = BlockIdGen::default();
        let mut before = StreamFixture::new(test_ui());
        before.ui.block(RenderBlock::TextDelta { id: ids.next(), text: "가".into(), done: false });
        end_turn(&mut before);
        assert_eq!(before.ui.last_answer, "");
        assert!(assistant_entries(&before.ui).is_empty());
        let after_cut = before.full_rows();
        assert!(after_cut.iter().any(|row| row.contains('가')), "{after_cut:#?}");

        before.ui.block(RenderBlock::TextDelta { id: ids.next(), text: "나".into(), done: true });
        end_turn(&mut before);
        assert_eq!(before.ui.last_answer, "나");
        assert_eq!(assistant_entries(&before.ui), vec!["나"]);
        let after_next = before.full_rows();
        assert!(after_next.iter().any(|row| row.contains('가')), "{after_next:#?}");
        assert!(after_next.iter().any(|row| row.contains('나')), "{after_next:#?}");

        // Interrupted after a completed answer keeps the prior done result and screen output.
        let mut after = StreamFixture::new(test_ui());
        after.ui.block(RenderBlock::TextDelta { id: ids.next(), text: "이전".into(), done: true });
        end_turn(&mut after);
        assert_eq!(after.ui.last_answer, "이전");

        after.ui.block(RenderBlock::TextDelta { id: ids.next(), text: "가".into(), done: false });
        end_turn(&mut after);
        assert_eq!(after.ui.last_answer, "이전");
        assert_eq!(assistant_entries(&after.ui), vec!["이전"]);

        after.ui.block(RenderBlock::TextDelta { id: ids.next(), text: "나".into(), done: true });
        end_turn(&mut after);
        assert_eq!(after.ui.last_answer, "나");
        assert_eq!(assistant_entries(&after.ui), vec!["이전", "나"]);
        let rows = after.full_rows();
        assert!(rows.iter().any(|row| row.contains("이전")), "{rows:#?}");
        assert!(rows.iter().any(|row| row.contains('가')), "{rows:#?}");
        assert!(rows.iter().any(|row| row.contains('나')), "{rows:#?}");

        // Interrupted split passport label does not leak into the next turn,
        // and normal multi-chunk done:true within one turn still joins.
        let label = runtime::REASONING_PASSPORT_LABEL;
        let mut passport = StreamFixture::new(test_ui());
        passport.ui.block(RenderBlock::TextDelta { id: ids.next(), text: label[..8].into(), done: false });
        end_turn(&mut passport);
        let multi = ids.next();
        passport.ui.block(RenderBlock::TextDelta { id: multi, text: format!("{label}\n가"), done: false });
        passport.ui.block(RenderBlock::TextDelta { id: multi, text: "나".into(), done: true });
        end_turn(&mut passport);
        assert_eq!(passport.ui.last_answer, "가나");
    }

    fn assistant_entries(ui: &super::Ui) -> Vec<String> {
        ui.transcript_items
            .iter()
            .filter_map(|entry| match entry {
                transcript::Entry::Replay(ReplayItem::Assistant(text)) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn reconnect_notice(attempt: u32, delay_secs: u64) -> core_types::StreamRetryNotice {
        core_types::StreamRetryNotice {
            kind: core_types::StreamNoticeKind::Reconnect,
            label: "transient provider error",
            attempt,
            max_attempts: 7,
            delay: Duration::from_secs(delay_secs),
            no_progress: None,
        }
    }

    fn end_test_turn(fixture: &mut StreamFixture) {
        fixture.ui.close_segment();
        fixture.ui.flush_transcript_reasoning();
    }

    struct NoopTurnControl;

    impl super::TurnControl for NoopTurnControl {
        fn on_interrupt_to_send(&self) {}

        fn on_cancel_turn(&self) {}

        fn on_steer(&self, _text: String) -> bool {
            false
        }

        fn on_steer_notice(&mut self, _text: String) {}
    }

    fn send_turn_line(ui: &mut super::Ui, line: &str, exit_after: &mut bool) {
        use crossterm::event::{Event, KeyCode, KeyEvent};

        for ch in line.chars() {
            let event = Event::Key(KeyEvent::from(KeyCode::Char(ch)));
            let _ = ui.turn_event(&event, &NoopTurnControl, exit_after);
        }
        let enter = Event::Key(KeyEvent::from(KeyCode::Enter));
        let _ = ui.turn_event(&enter, &NoopTurnControl, exit_after);
    }

    fn freeform_question_prompt(
        ids: &BlockIdGen,
        prompt_text: &str,
    ) -> (RenderBlock, tokio::sync::oneshot::Receiver<Vec<String>>) {
        use runtime::message_stream::UserQuestionPrompt;

        let (responder, answer_rx) = tokio::sync::oneshot::channel();
        let block = RenderBlock::UserQuestionPrompt(UserQuestionPrompt {
            id: ids.next(),
            question: prompt_text.to_string(),
            header: None,
            options: Vec::new(),
            multi_select: false,
            step: None,
            moves: None,
            responder,
        });
        (block, answer_rx)
    }

    fn summary_with_messages(
        messages: Vec<core_types::ConversationMessage>,
    ) -> runtime::TurnSummary {
        let mut summary = crate::session::stream::tests::test_summary(4);
        summary.assistant_messages = messages;
        summary
    }

    fn capture_copy(ui: &mut super::Ui) -> (Option<String>, Option<String>) {
        let mut local_copy = None;
        let mut remote_copy = None;
        ui.copy_last_answer_with(
            |text| {
                local_copy = Some(text.to_string());
                true
            },
            true,
            |osc52| {
                remote_copy = Some(osc52.to_string());
            },
        );
        (local_copy, remote_copy)
    }

    #[test]
    fn tui_mid_turn_exit_dismisses_late_permission_and_question_without_escalation() {
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let ids = BlockIdGen::default();
        let mut fixture = StreamFixture::new(marks_turn());
        fixture.ui.permission_mode = super::PermissionMode::DangerFullAccess;
        let mut exit_after = false;

        send_turn_line(&mut fixture.ui, "/exit", &mut exit_after);
        assert!(exit_after, "bare /exit mid-turn must schedule exit");
        assert_eq!(fixture.ui.exit, Some(super::ExitReason::UserExit));

        let (perm_block, mut perm_decision) = permission_prompt(&ids, "toolu_late_perm", "bash");
        let mut perm_batch = QueuedBatch::new(
            4,
            [
                RenderBlock::TextDelta {
                    id: ids.next(),
                    text: "종료 대기".to_string(),
                    done: false,
                },
                perm_block,
            ],
        );
        let perm_probe = fixture.run_batch(&mut perm_batch.rx, false, std::time::Instant::now());
        assert!(perm_probe.should_draw);
        assert!(!perm_probe.permission_blocked && !perm_probe.question_blocked);
        assert_eq!(perm_probe.cancelled, 0);
        assert!(fixture.ui.parked.is_none(), "late permission after /exit must not park");
        assert_eq!(perm_decision.try_recv(), Ok(PermissionDecision::Deny));

        let (question_block, mut question_answer) =
            freeform_question_prompt(&ids, "계속할까요?");
        let mut question_batch = QueuedBatch::new(4, [question_block]);
        let question_probe =
            fixture.run_batch(&mut question_batch.rx, false, std::time::Instant::now());
        assert!(question_probe.should_draw);
        assert!(!question_probe.permission_blocked && !question_probe.question_blocked);
        assert_eq!(question_probe.cancelled, 0);
        assert!(fixture.ui.parked.is_none(), "late question after /exit must not park");
        assert_eq!(question_answer.try_recv(), Err(TryRecvError::Closed));

        let (drain_perm_block, mut drain_perm_decision) =
            permission_prompt(&ids, "toolu_drain_perm", "bash");
        let (drain_question_block, mut drain_question_answer) =
            freeform_question_prompt(&ids, "드레인 질문?");
        let (drain_sender, mut drain_receiver) = tokio::sync::mpsc::channel(4);
        drain_sender.try_send(drain_perm_block).expect("queue drain permission");
        drain_sender.try_send(drain_question_block).expect("queue drain question");
        let drain_outcome = Ok(summary_with_messages(Vec::new()));
        fixture.ui.apply_turn_drain_and_outcome(
            |handle| {
                while let Ok(block) = drain_receiver.try_recv() {
                    handle(block);
                }
            },
            "test-session",
            &mut fixture.assistant,
            "",
            &drain_outcome,
        );
        assert!(fixture.ui.parked.is_none(), "drained prompts must not park");
        assert_eq!(drain_perm_decision.try_recv(), Ok(PermissionDecision::Deny));
        assert_eq!(drain_question_answer.try_recv(), Err(TryRecvError::Closed));
    }

    #[test]
    fn tui_parked_question_takes_slash_exit_answer_and_keeps_modal_and_autonomous_policy() {
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let ids = BlockIdGen::default();
        let mut fixture = StreamFixture::new(marks_turn());
        let mut exit_after = false;

        let (initial_question, mut initial_answer) =
            freeform_question_prompt(&ids, "입력할 명령은?");
        let mut initial_batch = QueuedBatch::new(4, [initial_question]);
        let initial_probe =
            fixture.run_batch(&mut initial_batch.rx, false, std::time::Instant::now());
        assert!(initial_probe.should_draw);
        assert!(fixture.ui.parked_question().is_some());

        send_turn_line(&mut fixture.ui, "/exit", &mut exit_after);
        assert_eq!(initial_answer.try_recv(), Ok(vec!["/exit".to_string()]));
        assert!(!exit_after, "answering a parked question with /exit must not schedule exit");
        assert_eq!(fixture.ui.exit, None);
        assert!(fixture.ui.parked.is_none());

        let (kept_perm, mut kept_decision) = permission_prompt(&ids, "toolu_kept", "bash");
        let mut kept_batch = QueuedBatch::new(4, [kept_perm]);
        let _ = fixture.run_batch(&mut kept_batch.rx, false, std::time::Instant::now());
        assert!(fixture.ui.parked.is_some(), "subsequent prompt still parks when exit is not scheduled");
        fixture.ui.tag_parked(Some(41));
        assert_eq!(kept_decision.try_recv(), Err(TryRecvError::Empty));

        fixture.ui.exit = Some(super::ExitReason::UserExit);
        let (late_perm, mut late_decision) = permission_prompt(&ids, "toolu_late_over_modal", "bash");
        let mut late_batch = QueuedBatch::new(4, [late_perm]);
        let late_probe = fixture.run_batch(&mut late_batch.rx, false, std::time::Instant::now());
        assert!(late_probe.should_draw);
        assert_eq!(late_decision.try_recv(), Ok(PermissionDecision::Deny));
        assert_eq!(
            fixture.ui.parked.as_ref().and_then(|parked| parked.prompt_id),
            Some(41),
            "already displayed modal must stay intact"
        );
        assert_eq!(kept_decision.try_recv(), Err(TryRecvError::Empty));

        let mut auto = StreamFixture::new(marks_turn());
        let mut auto_exit = false;
        send_turn_line(&mut auto.ui, "/exit", &mut auto_exit);
        assert!(auto_exit);
        let (auto_perm, mut auto_decision) = permission_prompt(&ids, "toolu_auto_exit", "bash");
        let mut auto_batch = QueuedBatch::new(4, [auto_perm]);
        let auto_probe = auto.run_batch(&mut auto_batch.rx, true, std::time::Instant::now());
        assert!(auto_probe.permission_blocked);
        assert!(!auto_probe.question_blocked);
        assert_eq!(auto_probe.cancelled, 1);
        assert!(auto.ui.parked.is_none());
        assert_eq!(auto_decision.try_recv(), Ok(PermissionDecision::Deny));
        let auto_rows = history(&auto.ui);
        assert!(
            auto_rows
                .iter()
                .any(|row| row.contains("autonomous turn stopped: approval requires a person")),
            "{auto_rows:#?}"
        );
    }

    #[derive(Default)]
    struct RecordingTurnControl {
        cancels: std::cell::Cell<usize>,
    }

    impl super::TurnControl for RecordingTurnControl {
        fn on_interrupt_to_send(&self) {}

        fn on_cancel_turn(&self) {
            self.cancels.set(self.cancels.get() + 1);
        }

        fn on_steer(&self, _text: String) -> bool {
            false
        }

        fn on_steer_notice(&mut self, _text: String) {}
    }

    struct ScriptedEvents {
        items: std::collections::VecDeque<Option<std::io::Result<crossterm::event::Event>>>,
        polls: usize,
    }

    impl ScriptedEvents {
        fn pending() -> Self {
            Self {
                items: std::collections::VecDeque::new(),
                polls: 0,
            }
        }

        fn with_result(item: Option<std::io::Result<crossterm::event::Event>>) -> Self {
            Self {
                items: std::collections::VecDeque::from([item]),
                polls: 0,
            }
        }
    }

    impl futures_util::Stream for ScriptedEvents {
        type Item = std::io::Result<crossterm::event::Event>;

        fn poll_next(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            let this = self.get_mut();
            this.polls += 1;
            this.items
                .pop_front()
                .map_or(std::task::Poll::Pending, std::task::Poll::Ready)
        }
    }

    #[derive(Clone, Copy)]
    enum TerminalLossKind {
        Signal,
        Eof,
        Error,
    }

    struct IdeTestHarness {
        channel: events::EventsChannel,
        subscriber_lines: tokio::io::Lines<tokio::io::BufReader<tokio::net::tcp::OwnedReadHalf>>,
        _subscriber_write: tokio::net::tcp::OwnedWriteHalf,
        rpc_lines: tokio::io::Lines<tokio::io::BufReader<tokio::net::tcp::OwnedReadHalf>>,
        rpc_write: tokio::net::tcp::OwnedWriteHalf,
        next_rpc_id: u64,
    }

    impl IdeTestHarness {
        async fn open() -> Self {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
            use tokio::net::TcpStream;

            let config = events::EventsConfig {
                bind: "127.0.0.1:0".to_string(),
                token: None,
                session_id: "tui-test-session".to_string(),
                addr_file: None,
                discovery_file: None,
            };
            let mut channel = events::EventsChannel::bind(&config)
                .await
                .expect("bind test events channel");
            channel.serve(&config).expect("serve test events channel");

            let subscriber_stream = TcpStream::connect(channel.local_addr())
                .await
                .expect("connect subscriber");
            let (subscriber_read, mut subscriber_write) = subscriber_stream.into_split();
            subscriber_write
                .write_all(
                    br#"{"jsonrpc":"2.0","id":1,"method":"session.subscribe","params":{"id":"tui-test-session"}}
"#,
                )
                .await
                .expect("write subscribe request");
            let mut subscriber_lines = BufReader::new(subscriber_read).lines();
            let subscriber_reply =
                tokio::time::timeout(Duration::from_secs(2), subscriber_lines.next_line())
                    .await
                    .expect("subscribe reply timeout")
                    .expect("read subscribe reply")
                    .expect("subscribe reply line");
            let subscriber_json: Value =
                serde_json::from_str(&subscriber_reply).expect("parse subscribe reply");
            assert_eq!(subscriber_json.get("id"), Some(&json!(1)));
            assert!(subscriber_json.get("error").is_none(), "{subscriber_json}");

            let rpc_stream = TcpStream::connect(channel.local_addr())
                .await
                .expect("connect rpc client");
            let (rpc_read, rpc_write) = rpc_stream.into_split();
            let rpc_lines = BufReader::new(rpc_read).lines();

            Self {
                channel,
                subscriber_lines,
                _subscriber_write: subscriber_write,
                rpc_lines,
                rpc_write,
                next_rpc_id: 2,
            }
        }

        async fn next_frame(&mut self) -> Value {
            let line =
                tokio::time::timeout(Duration::from_secs(2), self.subscriber_lines.next_line())
                    .await
                    .expect("frame timeout")
                    .expect("read frame")
                    .expect("frame line");
            serde_json::from_str(&line).expect("parse frame JSON")
        }

        async fn rpc(&mut self, method: &str, params: Value) -> Value {
            use tokio::io::AsyncWriteExt;

            let id = self.next_rpc_id;
            self.next_rpc_id += 1;
            let request = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params,
            });
            let mut line = serde_json::to_string(&request).expect("encode rpc request");
            line.push('\n');
            self.rpc_write
                .write_all(line.as_bytes())
                .await
                .expect("write rpc request");
            let reply = tokio::time::timeout(Duration::from_secs(2), self.rpc_lines.next_line())
                .await
                .expect("rpc reply timeout")
                .expect("read rpc reply")
                .expect("rpc reply line");
            let parsed: Value = serde_json::from_str(&reply).expect("parse rpc reply");
            assert_eq!(parsed.get("id"), Some(&json!(id)));
            parsed
        }

        async fn park_block(&mut self, ui: &mut super::Ui, block: RenderBlock) -> u64 {
            let prompt_id = self.channel.publish(&block).expect("published prompt id");
            let frame = self.next_frame().await;
            assert_eq!(frame.get("prompt_id"), Some(&json!(prompt_id)));
            ui.block(block);
            ui.tag_parked(Some(prompt_id));
            assert_eq!(self.channel.live_prompts(), 1);
            prompt_id
        }
    }

    async fn run_terminal_loss_step(
        kind: TerminalLossKind,
        ui: &mut super::Ui,
        control: &mut RecordingTurnControl,
        channel: &events::EventsChannel,
        state: &mut super::TurnPriorityState,
    ) -> (super::TurnPriorityOutcome<&'static str>, ScriptedEvents) {
        let mut pending_turn = std::future::pending::<&'static str>();
        let waiting = ui.waiting_prompt();
        let (event, stream) = match kind {
            TerminalLossKind::Signal => {
                let mut stream = ScriptedEvents::pending();
                let event = super::poll_turn_priority_event(
                    &mut pending_turn,
                    std::future::ready(()),
                    &mut stream,
                    state,
                    ui.exit.is_some(),
                    Some(channel),
                    waiting,
                )
                .await;
                (event, stream)
            }
            TerminalLossKind::Eof => {
                let mut stream = ScriptedEvents::with_result(None);
                let event = super::poll_turn_priority_event(
                    &mut pending_turn,
                    std::future::pending::<()>(),
                    &mut stream,
                    state,
                    ui.exit.is_some(),
                    Some(channel),
                    waiting,
                )
                .await;
                (event, stream)
            }
            TerminalLossKind::Error => {
                let mut stream = ScriptedEvents::with_result(Some(Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "pty gone",
                ))));
                let event = super::poll_turn_priority_event(
                    &mut pending_turn,
                    std::future::pending::<()>(),
                    &mut stream,
                    state,
                    ui.exit.is_some(),
                    Some(channel),
                    waiting,
                )
                .await;
                (event, stream)
            }
        };
        let outcome = super::apply_turn_priority_event(event, ui, control, Some(channel), state);
        (outcome, stream)
    }

    async fn assert_no_repoll_after_input_loss(
        harness: &mut IdeTestHarness,
        stream: &mut ScriptedEvents,
        state: &super::TurnPriorityState,
        waiting: Option<(u64, super::PromptKind)>,
    ) {
        assert_eq!(stream.polls, 1);
        let steer_reply = harness
            .rpc(
                "session.steer",
                json!({ "id": "tui-test-session", "text": "ping" }),
            )
            .await;
        assert!(steer_reply.get("error").is_none(), "{steer_reply}");
        let mut pending_turn = std::future::pending::<()>();
        let next_event = super::poll_turn_priority_event(
            &mut pending_turn,
            std::future::pending::<()>(),
            stream,
            state,
            false,
            Some(&harness.channel),
            waiting,
        )
        .await;
        assert!(matches!(
            next_event,
            super::TurnPriorityEvent::IdeCommand(super::Command::Steer { .. })
        ));
        assert_eq!(stream.polls, 1, "lost terminal stream must not be polled again");
    }

    #[tokio::test]
    async fn tui_turn_termination_and_terminal_loss_dismiss_parked_permission_and_block_late_ide_answer()
    {
        use runtime::message_stream::PermissionDecision;

        let ids = BlockIdGen::default();
        let mut harness = IdeTestHarness::open().await;

        for kind in [
            TerminalLossKind::Signal,
            TerminalLossKind::Eof,
            TerminalLossKind::Error,
        ] {
            let mut ui = marks_turn();
            ui.permission_mode = super::PermissionMode::DangerFullAccess;
            let mut control = RecordingTurnControl::default();
            let mut state = super::TurnPriorityState::default();

            let turn_id = harness.channel.begin_turn();
            let start_frame = harness.next_frame().await;
            assert_eq!(start_frame.get("phase"), Some(&json!("start")));

            let (perm_block, mut decision_rx) = permission_prompt(&ids, "toolu_term_perm", "bash");
            let prompt_id = harness.park_block(&mut ui, perm_block).await;
            assert_eq!(
                ui.waiting_prompt(),
                Some((prompt_id, super::PromptKind::Permission))
            );

            let (step, mut stream) =
                run_terminal_loss_step(kind, &mut ui, &mut control, &harness.channel, &mut state)
                    .await;
            assert!(matches!(
                step,
                super::TurnPriorityOutcome::Continue { should_draw: false }
            ));
            assert!(ui.parked.is_none(), "parked permission must clear immediately");
            assert!(ui.waiting_prompt().is_none());
            assert_eq!(
                decision_rx.try_recv(),
                Ok(PermissionDecision::Deny),
                "permission responder must deny immediately without escalation"
            );
            assert_eq!(harness.channel.live_prompts(), 0);
            assert_eq!(control.cancels.get(), 1);
            assert!(state.exit_after);
            assert_eq!(ui.exit, Some(super::ExitReason::UserExit));

            let retired_frame = harness.next_frame().await;
            assert_eq!(retired_frame.get("type"), Some(&json!("prompt_resolved")));
            assert_eq!(retired_frame.get("prompt_id"), Some(&json!(prompt_id)));
            assert_eq!(retired_frame.get("by"), Some(&json!("dismissed")));

            let late_reply = harness
                .rpc(
                    "permission.respond",
                    json!({ "prompt_id": prompt_id, "decision": "allow_always" }),
                )
                .await;
            assert!(late_reply.get("error").is_some(), "{late_reply}");
            assert!(late_reply.get("result").is_none(), "{late_reply}");
            assert_eq!(harness.channel.live_prompts(), 0);

            let expect_input_lost = !matches!(kind, TerminalLossKind::Signal);
            assert_eq!(state.input_lost, expect_input_lost);
            if expect_input_lost {
                assert_no_repoll_after_input_loss(
                    &mut harness,
                    &mut stream,
                    &state,
                    ui.waiting_prompt(),
                )
                .await;
            }

            ui.dismiss_parked_prompt(Some(&harness.channel));
            harness
                .channel
                .end_turn(turn_id, events::TurnOutcome::Cancelled, None);
            let end_frame = harness.next_frame().await;
            assert_eq!(end_frame.get("type"), Some(&json!("turn")));
            assert_eq!(end_frame.get("phase"), Some(&json!("end")));
        }
    }

    #[tokio::test]
    async fn tui_turn_termination_and_terminal_loss_dismiss_parked_question_and_block_late_ide_answer()
    {
        use tokio::sync::oneshot::error::TryRecvError;

        let ids = BlockIdGen::default();
        let mut harness = IdeTestHarness::open().await;

        for kind in [
            TerminalLossKind::Signal,
            TerminalLossKind::Eof,
            TerminalLossKind::Error,
        ] {
            let mut ui = marks_turn();
            let mut control = RecordingTurnControl::default();
            let mut state = super::TurnPriorityState::default();

            let turn_id = harness.channel.begin_turn();
            let start_frame = harness.next_frame().await;
            assert_eq!(start_frame.get("phase"), Some(&json!("start")));

            let (question_block, mut answer_rx) =
                freeform_question_prompt(&ids, "터미널 종료 중 계속할까요?");
            let prompt_id = harness.park_block(&mut ui, question_block).await;
            assert_eq!(
                ui.waiting_prompt(),
                Some((prompt_id, super::PromptKind::Question))
            );

            let (step, mut stream) =
                run_terminal_loss_step(kind, &mut ui, &mut control, &harness.channel, &mut state)
                    .await;
            assert!(matches!(
                step,
                super::TurnPriorityOutcome::Continue { should_draw: false }
            ));
            assert!(ui.parked.is_none(), "parked question must clear immediately");
            assert!(ui.waiting_prompt().is_none());
            assert_eq!(
                answer_rx.try_recv(),
                Err(TryRecvError::Closed),
                "question responder must close immediately on terminal loss"
            );
            assert_eq!(harness.channel.live_prompts(), 0);
            assert_eq!(control.cancels.get(), 1);
            assert!(state.exit_after);
            assert_eq!(ui.exit, Some(super::ExitReason::UserExit));

            let retired_frame = harness.next_frame().await;
            assert_eq!(retired_frame.get("type"), Some(&json!("prompt_resolved")));
            assert_eq!(retired_frame.get("prompt_id"), Some(&json!(prompt_id)));
            assert_eq!(retired_frame.get("by"), Some(&json!("dismissed")));

            let late_reply = harness
                .rpc(
                    "question.respond",
                    json!({ "prompt_id": prompt_id, "answers": ["늦은 응답"] }),
                )
                .await;
            assert!(late_reply.get("error").is_some(), "{late_reply}");
            assert!(late_reply.get("result").is_none(), "{late_reply}");
            assert_eq!(harness.channel.live_prompts(), 0);

            let expect_input_lost = !matches!(kind, TerminalLossKind::Signal);
            assert_eq!(state.input_lost, expect_input_lost);
            if expect_input_lost {
                assert_no_repoll_after_input_loss(
                    &mut harness,
                    &mut stream,
                    &state,
                    ui.waiting_prompt(),
                )
                .await;
            }

            ui.dismiss_parked_prompt(Some(&harness.channel));
            harness
                .channel
                .end_turn(turn_id, events::TurnOutcome::Cancelled, None);
            let end_frame = harness.next_frame().await;
            assert_eq!(end_frame.get("type"), Some(&json!("turn")));
            assert_eq!(end_frame.get("phase"), Some(&json!("end")));
        }
    }

    async fn step_ide_answer(
        ui: &mut super::Ui,
        control: &mut RecordingTurnControl,
        channel: &events::EventsChannel,
        state: &mut super::TurnPriorityState,
    ) -> super::TurnPriorityOutcome<&'static str> {
        let mut pending_turn = std::future::pending::<&'static str>();
        let mut open_stream = ScriptedEvents::pending();
        let event = super::poll_turn_priority_event(
            &mut pending_turn,
            std::future::pending::<()>(),
            &mut open_stream,
            state,
            ui.exit.is_some(),
            Some(channel),
            ui.waiting_prompt(),
        )
        .await;
        super::apply_turn_priority_event(event, ui, control, Some(channel), state)
    }

    #[tokio::test]
    async fn tui_turn_normal_ide_answers_resolve_permission_and_question() {
        use runtime::message_stream::PermissionDecision;

        let ids = BlockIdGen::default();
        let mut harness = IdeTestHarness::open().await;
        let turn_id = harness.channel.begin_turn();
        let start_frame = harness.next_frame().await;
        assert_eq!(start_frame.get("phase"), Some(&json!("start")));

        let mut ui = marks_turn();
        let mut control = RecordingTurnControl::default();
        let mut state = super::TurnPriorityState::default();

        let (perm_block, mut decision_rx) = permission_prompt(&ids, "toolu_ide_perm", "bash");
        let perm_id = harness.park_block(&mut ui, perm_block).await;
        let perm_reply = harness
            .rpc(
                "permission.respond",
                json!({ "prompt_id": perm_id, "decision": "allow_once" }),
            )
            .await;
        assert!(perm_reply.get("error").is_none(), "{perm_reply}");
        let perm_outcome =
            step_ide_answer(&mut ui, &mut control, &harness.channel, &mut state).await;
        assert!(matches!(
            perm_outcome,
            super::TurnPriorityOutcome::Continue { should_draw: true }
        ));
        assert_eq!(decision_rx.try_recv(), Ok(PermissionDecision::AllowOnce));
        assert!(ui.parked.is_none());
        assert_eq!(harness.channel.live_prompts(), 0);
        assert_eq!(control.cancels.get(), 0);
        assert!(!state.exit_after);
        assert_eq!(ui.exit, None);
        let perm_retired = harness.next_frame().await;
        assert_eq!(perm_retired.get("type"), Some(&json!("prompt_resolved")));
        assert_eq!(perm_retired.get("prompt_id"), Some(&json!(perm_id)));
        assert_eq!(perm_retired.get("by"), Some(&json!("ide")));
        let duplicate_reply = harness
            .rpc(
                "permission.respond",
                json!({ "prompt_id": perm_id, "decision": "allow_always" }),
            )
            .await;
        assert!(duplicate_reply.get("error").is_some(), "{duplicate_reply}");

        let (question_block, mut answer_rx) = freeform_question_prompt(&ids, "어느 옵션을 쓸까요?");
        let question_id = harness.park_block(&mut ui, question_block).await;
        let question_reply = harness
            .rpc(
                "question.respond",
                json!({ "prompt_id": question_id, "answers": ["옵션 A"] }),
            )
            .await;
        assert!(question_reply.get("error").is_none(), "{question_reply}");
        let question_outcome =
            step_ide_answer(&mut ui, &mut control, &harness.channel, &mut state).await;
        assert!(matches!(
            question_outcome,
            super::TurnPriorityOutcome::Continue { should_draw: true }
        ));
        assert_eq!(answer_rx.try_recv(), Ok(vec!["옵션 A".to_string()]));
        assert!(ui.parked.is_none());
        assert_eq!(harness.channel.live_prompts(), 0);
        assert_eq!(control.cancels.get(), 0);
        assert!(!state.exit_after);
        assert_eq!(ui.exit, None);
        let question_retired = harness.next_frame().await;
        assert_eq!(question_retired.get("type"), Some(&json!("prompt_resolved")));
        assert_eq!(question_retired.get("prompt_id"), Some(&json!(question_id)));
        assert_eq!(question_retired.get("by"), Some(&json!("ide")));

        harness
            .channel
            .end_turn(turn_id, events::TurnOutcome::Completed, None);
    }

    #[tokio::test]
    async fn tui_turn_completion_outranks_termination_and_terminal_loss() {
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let ids = BlockIdGen::default();
        let mut harness = IdeTestHarness::open().await;
        let turn_id = harness.channel.begin_turn();
        let start_frame = harness.next_frame().await;
        assert_eq!(start_frame.get("phase"), Some(&json!("start")));

        let mut ui = marks_turn();
        let mut control = RecordingTurnControl::default();
        let mut state = super::TurnPriorityState::default();
        let (perm_block, mut decision_rx) = permission_prompt(&ids, "toolu_done_first", "bash");
        let _ = harness.park_block(&mut ui, perm_block).await;

        let mut ready_turn = std::future::ready("completed");
        let mut eof_stream = ScriptedEvents::with_result(None);
        let done_event = super::poll_turn_priority_event(
            &mut ready_turn,
            std::future::ready(()),
            &mut eof_stream,
            &state,
            ui.exit.is_some(),
            Some(&harness.channel),
            ui.waiting_prompt(),
        )
        .await;
        let done_outcome = super::apply_turn_priority_event(
            done_event,
            &mut ui,
            &mut control,
            Some(&harness.channel),
            &mut state,
        );
        assert!(matches!(
            done_outcome,
            super::TurnPriorityOutcome::TurnDone(label) if *label == "completed"
        ));
        assert_eq!(control.cancels.get(), 0);
        assert!(!state.exit_after);
        assert!(!state.input_lost);
        assert_eq!(ui.exit, None);
        assert!(ui.parked.is_some());
        assert_eq!(decision_rx.try_recv(), Err(TryRecvError::Empty));

        ui.dismiss_parked_prompt(Some(&harness.channel));
        assert_eq!(decision_rx.try_recv(), Ok(PermissionDecision::Deny));
        harness
            .channel
            .end_turn(turn_id, events::TurnOutcome::Completed, None);
    }

    #[derive(Default)]
    struct ClosingTurnControl {
        cancels: std::cell::Cell<usize>,
        interrupt_to_sends: std::cell::Cell<usize>,
        steers: std::cell::RefCell<Vec<String>>,
        notices: Vec<String>,
    }

    impl super::TurnControl for ClosingTurnControl {
        fn on_interrupt_to_send(&self) {
            self.interrupt_to_sends
                .set(self.interrupt_to_sends.get() + 1);
        }

        fn on_cancel_turn(&self) {
            self.cancels.set(self.cancels.get() + 1);
        }

        fn on_steer(&self, text: String) -> bool {
            self.steers.borrow_mut().push(text);
            true
        }

        fn on_steer_notice(&mut self, text: String) {
            self.notices.push(text);
        }
    }

    fn closing_events(
        events: impl IntoIterator<Item = crossterm::event::Event>,
    ) -> ScriptedEvents {
        ScriptedEvents {
            items: events.into_iter().map(|event| Some(Ok(event))).collect(),
            polls: 0,
        }
    }

    fn closing_mouse_event() -> crossterm::event::Event {
        use crossterm::event::{Event, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        })
    }

    async fn poll_closing_priority_event<T, F, S>(
        turn: &mut F,
        termination: impl std::future::Future<Output = ()>,
        events: &mut S,
        ui: &super::Ui,
        state: &super::TurnPriorityState,
        ide: Option<&events::EventsChannel>,
    ) -> super::TurnPriorityEvent<T>
    where
        F: std::future::Future<Output = T> + Unpin,
        S: futures_util::Stream<Item = std::io::Result<crossterm::event::Event>> + Unpin,
    {
        super::poll_turn_priority_event(
            turn,
            termination,
            events,
            state,
            ui.exit.is_some(),
            ide,
            ui.waiting_prompt(),
        )
        .await
    }

    fn apply_turn_chars(
        ui: &mut super::Ui,
        text: &str,
        control: &mut ClosingTurnControl,
        ide: Option<&events::EventsChannel>,
        state: &mut super::TurnPriorityState,
    ) {
        use crossterm::event::{Event, KeyCode, KeyEvent};

        for ch in text.chars() {
            let event = super::TurnPriorityEvent::<()>::TerminalEvent(Some(Ok(Event::Key(
                KeyEvent::from(KeyCode::Char(ch)),
            ))));
            let _ = super::apply_turn_priority_event(event, ui, control, ide, state);
        }
    }

    fn apply_turn_line(
        ui: &mut super::Ui,
        line: &str,
        control: &mut ClosingTurnControl,
        ide: Option<&events::EventsChannel>,
        state: &mut super::TurnPriorityState,
    ) {
        use crossterm::event::{Event, KeyCode, KeyEvent};

        apply_turn_chars(ui, line, control, ide, state);
        let enter = super::TurnPriorityEvent::<()>::TerminalEvent(Some(Ok(Event::Key(
            KeyEvent::from(KeyCode::Enter),
        ))));
        let _ = super::apply_turn_priority_event(enter, ui, control, ide, state);
    }

    fn workspace_write_ui_with_cell(
    ) -> (
        super::Ui,
        std::sync::Arc<std::sync::Mutex<Option<super::PermissionMode>>>,
    ) {
        let mut ui = marks_turn();
        ui.permission_mode = super::PermissionMode::WorkspaceWrite;
        let live_cell = std::sync::Arc::new(std::sync::Mutex::new(Some(
            super::PermissionMode::WorkspaceWrite,
        )));
        ui.permission_cell = Some(std::sync::Arc::clone(&live_cell));
        (ui, live_cell)
    }

    fn assert_dropped_priority_events(
        ui: &mut super::Ui,
        events: impl IntoIterator<Item = super::TurnPriorityEvent<()>>,
        control: &mut ClosingTurnControl,
        ide: Option<&events::EventsChannel>,
        state: &mut super::TurnPriorityState,
    ) {
        for event in events {
            let outcome = super::apply_turn_priority_event(event, ui, control, ide, state);
            assert!(matches!(
                outcome,
                super::TurnPriorityOutcome::Continue { should_draw: false }
            ));
        }
    }

    async fn assert_retired_dismissed_and_rejected(
        harness: &mut IdeTestHarness,
        prompt_id: u64,
        method: &str,
        params: Value,
    ) {
        let retired = harness.next_frame().await;
        assert_eq!(retired.get("prompt_id"), Some(&json!(prompt_id)));
        assert_eq!(retired.get("by"), Some(&json!("dismissed")));
        let reply = harness.rpc(method, params).await;
        assert!(reply.get("error").is_some(), "{reply}");
        assert_eq!(harness.channel.live_prompts(), 0);
    }

    fn apply_one<T>(
        event: super::TurnPriorityEvent<T>,
        ui: &mut super::Ui,
        control: &mut ClosingTurnControl,
        ide: Option<&events::EventsChannel>,
        state: &mut super::TurnPriorityState,
    ) -> super::TurnPriorityOutcome<T> {
        super::apply_turn_priority_event(event, ui, control, ide, state)
    }

    #[tokio::test]
    async fn tui_closing_sigterm_enter_race_blocks_draft_rename_paste_steer_and_late_ide() {
        use crossterm::event::{Event, KeyCode, KeyEvent};
        use tokio::sync::oneshot::error::TryRecvError;

        let ids = BlockIdGen::default();
        let mut harness = IdeTestHarness::open().await;
        let turn_id = harness.channel.begin_turn();
        let _ = harness.next_frame().await;

        let mut ui = marks_turn();
        let mut control = ClosingTurnControl::default();
        let mut state = super::TurnPriorityState::default();
        let (question_block, mut answer_rx) =
            freeform_question_prompt(&ids, "세션 이름을 어떻게 할까요?");
        let prompt_id = harness.park_block(&mut ui, question_block).await;
        apply_turn_chars(&mut ui, "/rename draft", &mut control, Some(&harness.channel), &mut state);
        assert_eq!(ui.composer.text(), "/rename draft");

        let enter = Event::Key(KeyEvent::from(KeyCode::Enter));
        let paste = Event::Paste("follow up steer".to_string());
        let mut stream = closing_events([enter.clone(), paste.clone(), enter.clone()]);
        let mut pending_turn = std::future::pending::<&'static str>();
        let term_event = poll_closing_priority_event(
            &mut pending_turn, std::future::ready(()), &mut stream, &ui, &state, Some(&harness.channel),
        ).await;
        assert!(matches!(term_event, super::TurnPriorityEvent::Terminated));
        assert_eq!(stream.polls, 0, "SIGTERM must win without pre-consuming Enter");

        let term_outcome = apply_one(term_event, &mut ui, &mut control, Some(&harness.channel), &mut state);
        assert!(matches!(term_outcome, super::TurnPriorityOutcome::Continue { should_draw: false }));
        assert!(ui.parked.is_none());
        assert_eq!(answer_rx.try_recv(), Err(TryRecvError::Closed));
        assert_eq!(control.cancels.get(), 1);
        assert!(state.exit_after && !state.input_lost);
        assert_eq!(ui.exit, Some(super::ExitReason::UserExit));
        assert_retired_dismissed_and_rejected(
            &mut harness, prompt_id, "question.respond",
            json!({ "prompt_id": prompt_id, "answers": ["late"] }),
        ).await;

        let steer_reply = harness
            .rpc("session.steer", json!({ "id": "tui-test-session", "text": "late ide steer" })).await;
        assert!(steer_reply.get("error").is_none(), "{steer_reply}");
        let after_term = poll_closing_priority_event(
            &mut pending_turn, std::future::ready(()), &mut stream, &ui, &state, Some(&harness.channel),
        ).await;
        assert!(matches!(after_term, super::TurnPriorityEvent::IdeCommand(super::Command::Steer { .. })));
        assert_eq!(stream.polls, 0, "closing poll must not pre-consume Enter");
        let _ = apply_one(after_term, &mut ui, &mut control, Some(&harness.channel), &mut state);
        assert_dropped_priority_events(
            &mut ui,
            [
                super::TurnPriorityEvent::Terminated,
                super::TurnPriorityEvent::IdeCommand(super::Command::CancelTurn { turn_id: None }),
                super::TurnPriorityEvent::TerminalEvent(Some(Ok(enter.clone()))),
                super::TurnPriorityEvent::TerminalEvent(Some(Ok(paste.clone()))),
                super::TurnPriorityEvent::TerminalEvent(Some(Ok(enter.clone()))),
                super::TurnPriorityEvent::TerminalEvent(Some(Ok(closing_mouse_event()))),
                super::TurnPriorityEvent::IdeAnswer(events::Answer::Question(vec!["late".into()])),
            ],
            &mut control, Some(&harness.channel), &mut state,
        );
        assert!(!ui.turn_event(&enter, &control, &mut state.exit_after));
        assert!(!ui.turn_event(&paste, &control, &mut state.exit_after));
        assert_eq!(control.cancels.get(), 1, "termination must not re-fire cancel");
        assert!(ui.deferred.is_empty(), "rename must not be deferred after SIGTERM");
        assert!(control.steers.borrow().is_empty());
        assert!(!ui.pending_input.recovery_is_busy());
        assert_eq!(ui.composer.text(), "/rename draft");
        assert!(!history(&ui).iter().any(|row| row.contains("/rename draft")));

        let mut ready_turn = std::future::ready("done");
        let done = poll_closing_priority_event(
            &mut ready_turn, std::future::ready(()), &mut stream, &ui, &state, Some(&harness.channel),
        ).await;
        assert!(matches!(done, super::TurnPriorityEvent::TurnDone(val) if *val == "done"));
        assert_eq!(stream.polls, 0);
        harness.channel.end_turn(turn_id, events::TurnOutcome::Cancelled, None);
    }

    #[tokio::test]
    async fn tui_closing_mid_turn_exit_blocks_permission_and_input_but_keeps_cancel_and_prior_work()
    {
        use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

        let ids = BlockIdGen::default();
        let mut harness = IdeTestHarness::open().await;
        let turn_id = harness.channel.begin_turn();
        let _ = harness.next_frame().await;

        let (mut ui, live_cell) = workspace_write_ui_with_cell();
        let mut control = ClosingTurnControl::default();
        let mut state = super::TurnPriorityState::default();

        apply_turn_line(&mut ui, "/rename kept", &mut control, Some(&harness.channel), &mut state);
        apply_turn_line(&mut ui, "prior steer", &mut control, Some(&harness.channel), &mut state);
        apply_turn_line(&mut ui, "/exit", &mut control, Some(&harness.channel), &mut state);
        assert!(state.exit_after && !state.input_lost);
        assert_eq!(ui.exit, Some(super::ExitReason::UserExit));
        assert_eq!(control.cancels.get(), 0);

        let key = |code, mods| super::TurnPriorityEvent::TerminalEvent(Some(Ok(Event::Key(KeyEvent::new(code, mods)))));
        assert_dropped_priority_events(
            &mut ui,
            [
                key(KeyCode::BackTab, KeyModifiers::SHIFT),
                key(KeyCode::Tab, KeyModifiers::SHIFT),
                key(KeyCode::Tab, KeyModifiers::NONE),
                super::TurnPriorityEvent::TerminalEvent(Some(Ok(Event::Paste("blocked".into())))),
                super::TurnPriorityEvent::TerminalEvent(Some(Ok(closing_mouse_event()))),
                super::TurnPriorityEvent::IdeCommand(super::Command::Steer { text: "ide".into() }),
                super::TurnPriorityEvent::IdeCommand(super::Command::Notice { text: "note".into() }),
                super::TurnPriorityEvent::IdeAnswer(events::Answer::Question(vec!["late".into()])),
            ],
            &mut control, Some(&harness.channel), &mut state,
        );
        apply_turn_line(&mut ui, "/permissions danger-full-access", &mut control, Some(&harness.channel), &mut state);
        apply_turn_line(&mut ui, "late steer", &mut control, Some(&harness.channel), &mut state);

        assert_eq!(ui.permission_mode, super::PermissionMode::WorkspaceWrite);
        assert_eq!(*live_cell.lock().expect("lock live cell"), Some(super::PermissionMode::WorkspaceWrite));
        assert_eq!(ui.deferred.len(), 1);
        assert!(matches!(
            &ui.deferred[0],
            super::Deferred::Slash { command: super::Slash::Rename, arg } if arg == "kept"
        ));
        assert_eq!(control.steers.borrow().as_slice(), ["prior steer"]);
        assert!(control.notices.is_empty());
        assert!(ui.pending_input.pop_next_turn().is_none());

        let (late_q_block, _late_q_rx) = freeform_question_prompt(&ids, "닫힘 중 질문?");
        let late_q_id = harness.park_block(&mut ui, late_q_block).await;
        let late_q_reply = harness
            .rpc("question.respond", json!({ "prompt_id": late_q_id, "answers": ["늦은 IDE 답"] })).await;
        assert!(late_q_reply.get("error").is_none(), "{late_q_reply}");
        let mut pending_turn = std::future::pending::<()>();
        let mut idle_stream = ScriptedEvents::pending();
        let wait_result = tokio::time::timeout(
            Duration::from_millis(40),
            poll_closing_priority_event(
                &mut pending_turn, std::future::pending::<()>(), &mut idle_stream,
                &ui, &state, Some(&harness.channel),
            ),
        ).await;
        assert!(wait_result.is_err(), "closing turn must not accept IDE answers");

        for cancel_event in [
            key(KeyCode::Esc, KeyModifiers::NONE),
            key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            super::TurnPriorityEvent::IdeCommand(super::Command::CancelTurn { turn_id: None }),
        ] {
            let outcome = apply_one(cancel_event, &mut ui, &mut control, Some(&harness.channel), &mut state);
            assert!(matches!(outcome, super::TurnPriorityOutcome::Continue { should_draw: true }));
        }
        assert_eq!(control.cancels.get(), 3);
        assert_eq!(control.interrupt_to_sends.get(), 0);
        assert!(!ui.pending_input.has_interrupted_steers());
        harness.channel.end_turn(turn_id, events::TurnOutcome::Cancelled, None);
    }

    #[test]
    fn tui_closing_empty_freeform_ctrl_d_stays_open_and_allows_explicit_answer() {
        use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
        use tokio::sync::oneshot::error::TryRecvError;

        let ids = BlockIdGen::default();
        let mut ui = marks_turn();
        ui.startup_quit_grace_until =
            std::time::Instant::now().checked_sub(Duration::from_secs(1));
        let mut control = ClosingTurnControl::default();
        let mut state = super::TurnPriorityState::default();

        let (question_block, mut answer_rx) =
            freeform_question_prompt(&ids, "명시적 답을 적어 주세요");
        ui.block(question_block);
        assert!(ui.parked_question().is_some());
        assert!(ui.composer.is_empty());

        let ctrl_d = Event::Key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
        let _ = apply_one(
            super::TurnPriorityEvent::<()>::TerminalEvent(Some(Ok(ctrl_d.clone()))),
            &mut ui, &mut control, None, &mut state,
        );
        assert_eq!(ui.exit, None, "empty freeform Ctrl-D must not leave exit pending");
        assert!(!state.exit_after);
        assert!(ui.parked_question().is_some());
        assert_eq!(answer_rx.try_recv(), Err(TryRecvError::Empty));

        apply_turn_chars(&mut ui, "abx", &mut control, None, &mut state);
        for edit_key in [
            KeyEvent::from(KeyCode::Backspace),
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
        ] {
            let _ = apply_one(
                super::TurnPriorityEvent::<()>::TerminalEvent(Some(Ok(Event::Key(edit_key)))),
                &mut ui, &mut control, None, &mut state,
            );
        }
        apply_turn_line(&mut ui, "ok-", &mut control, None, &mut state);
        assert_eq!(answer_rx.try_recv(), Ok(vec!["ok-ab".to_string()]));
        assert!(ui.parked.is_none());
        assert_eq!(ui.exit, None);
        assert!(!state.exit_after);

        let (exit_block, mut exit_rx) = freeform_question_prompt(&ids, "명령어 문자열?");
        ui.block(exit_block);
        apply_turn_line(&mut ui, "/exit", &mut control, None, &mut state);
        assert_eq!(exit_rx.try_recv(), Ok(vec!["/exit".to_string()]));
        assert_eq!(ui.exit, None);
        assert!(!state.exit_after);

        let mut idle_ui = test_ui();
        idle_ui.startup_quit_grace_until =
            std::time::Instant::now().checked_sub(Duration::from_secs(1));
        let _ = idle_ui.idle_event(&ctrl_d);
        assert_eq!(idle_ui.exit, Some(super::ExitReason::UserExit));
    }

    #[tokio::test]
    async fn tui_closing_teammate_close_retires_prompts_and_blocks_followup_input() {
        use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let ids = BlockIdGen::default();
        let mut harness = IdeTestHarness::open().await;
        let turn_id = harness.channel.begin_turn();
        let _ = harness.next_frame().await;

        let (mut ui, live_cell) = workspace_write_ui_with_cell();
        let mut control = ClosingTurnControl::default();
        let mut state = super::TurnPriorityState::default();

        let (perm_block, mut decision_rx) = permission_prompt(&ids, "toolu_close_perm", "bash");
        let perm_id = harness.park_block(&mut ui, perm_block).await;
        let close_outcome = apply_one(
            super::TurnPriorityEvent::<()>::IdeCommand(super::Command::Close {
                reason: "closed_by_parent".to_string(),
            }),
            &mut ui, &mut control, Some(&harness.channel), &mut state,
        );
        assert!(matches!(close_outcome, super::TurnPriorityOutcome::Continue { should_draw: true }));
        assert!(ui.parked.is_none());
        assert_eq!(decision_rx.try_recv(), Ok(PermissionDecision::Deny));
        assert_eq!(control.cancels.get(), 1);
        assert_eq!(state.close_requested.as_deref(), Some("closed_by_parent"));
        assert_retired_dismissed_and_rejected(
            &mut harness, perm_id, "permission.respond",
            json!({ "prompt_id": perm_id, "decision": "allow_once" }),
        ).await;

        let shift_tab = Event::Key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        let mut stream = closing_events([shift_tab.clone()]);
        let steer_reply = harness
            .rpc("session.steer", json!({ "id": "tui-test-session", "text": "after close" })).await;
        assert!(steer_reply.get("error").is_none(), "{steer_reply}");
        let mut pending_turn = std::future::pending::<()>();
        let next = poll_closing_priority_event(
            &mut pending_turn, std::future::ready(()), &mut stream, &ui, &state, Some(&harness.channel),
        ).await;
        assert!(matches!(next, super::TurnPriorityEvent::IdeCommand(super::Command::Steer { .. })));
        assert_eq!(stream.polls, 0, "actual close must stop polling terminal events");
        let _ = apply_one(next, &mut ui, &mut control, Some(&harness.channel), &mut state);
        assert_dropped_priority_events(
            &mut ui,
            [
                super::TurnPriorityEvent::TerminalEvent(Some(Ok(shift_tab))),
                super::TurnPriorityEvent::IdeCommand(super::Command::CancelTurn { turn_id: None }),
                super::TurnPriorityEvent::IdeCommand(super::Command::Close {
                    reason: "closed_by_parent".to_string(),
                }),
            ],
            &mut control, Some(&harness.channel), &mut state,
        );
        assert_eq!(ui.permission_mode, super::PermissionMode::WorkspaceWrite);
        assert_eq!(*live_cell.lock().expect("lock close cell"), Some(super::PermissionMode::WorkspaceWrite));
        assert!(control.steers.borrow().is_empty());
        assert_eq!(control.cancels.get(), 1);

        let mut question_ui = marks_turn();
        let mut question_control = ClosingTurnControl::default();
        let mut question_state = super::TurnPriorityState::default();
        let (question_block, mut answer_rx) = freeform_question_prompt(&ids, "닫힘 질문?");
        let question_id = harness.park_block(&mut question_ui, question_block).await;
        let _ = apply_one(
            super::TurnPriorityEvent::<()>::IdeCommand(super::Command::Close {
                reason: "parent_lost".to_string(),
            }),
            &mut question_ui, &mut question_control, Some(&harness.channel), &mut question_state,
        );
        assert!(question_ui.parked.is_none());
        assert_eq!(answer_rx.try_recv(), Err(TryRecvError::Closed));
        assert_retired_dismissed_and_rejected(
            &mut harness, question_id, "question.respond",
            json!({ "prompt_id": question_id, "answers": ["late"] }),
        ).await;
        harness.channel.end_turn(turn_id, events::TurnOutcome::Cancelled, None);
    }

    #[tokio::test]
    async fn tui_closing_open_controls_and_teammate_release_remain_active() {
        use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
        use runtime::message_stream::PermissionDecision;

        let ids = BlockIdGen::default();
        let mut harness = IdeTestHarness::open().await;
        let turn_id = harness.channel.begin_turn();
        let _ = harness.next_frame().await;

        let (mut ui, live_cell) = workspace_write_ui_with_cell();
        let mut control = ClosingTurnControl::default();
        let mut state = super::TurnPriorityState::default();

        let shift_tab = super::TurnPriorityEvent::<()>::TerminalEvent(Some(Ok(Event::Key(
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
        ))));
        let _ = super::apply_turn_priority_event(shift_tab, &mut ui, &mut control, Some(&harness.channel), &mut state);
        assert_eq!(ui.permission_mode, super::PermissionMode::DangerFullAccess);
        assert_eq!(*live_cell.lock().expect("lock open cell"), Some(super::PermissionMode::DangerFullAccess));

        apply_turn_line(&mut ui, "open steer", &mut control, Some(&harness.channel), &mut state);
        assert_eq!(control.steers.borrow().as_slice(), ["open steer"]);
        let _ = super::apply_turn_priority_event(
            super::TurnPriorityEvent::<()>::TerminalEvent(Some(Ok(Event::Key(KeyEvent::from(KeyCode::Esc))))),
            &mut ui,
            &mut control,
            Some(&harness.channel),
            &mut state,
        );
        assert_eq!(control.interrupt_to_sends.get(), 1);
        assert!(ui.pending_input.has_interrupted_steers());
        assert_eq!(ui.exit, None);
        assert!(!state.exit_after);

        let (perm_block, mut decision_rx) = permission_prompt(&ids, "toolu_release_perm", "bash");
        let release_id = harness.park_block(&mut ui, perm_block).await;
        let release_outcome = super::apply_turn_priority_event(
            super::TurnPriorityEvent::<()>::IdeCommand(super::Command::Close {
                reason: "lane_done".to_string(),
            }),
            &mut ui,
            &mut control,
            Some(&harness.channel),
            &mut state,
        );
        assert!(matches!(release_outcome, super::TurnPriorityOutcome::Continue { should_draw: false }));
        assert!(ui.parked.is_some());
        assert_eq!(harness.channel.live_prompts(), 1);
        assert_eq!(control.cancels.get(), 0);
        assert!(state.close_requested.is_none());

        let reply = harness
            .rpc("permission.respond", json!({ "prompt_id": release_id, "decision": "allow_once" }))
            .await;
        assert!(reply.get("error").is_none(), "{reply}");
        let mut pending_turn = std::future::pending::<()>();
        let mut open_stream = ScriptedEvents::pending();
        let answer_event = poll_closing_priority_event(
            &mut pending_turn,
            std::future::pending::<()>(),
            &mut open_stream,
            &ui,
            &state,
            Some(&harness.channel),
        )
        .await;
        let _ = super::apply_turn_priority_event(answer_event, &mut ui, &mut control, Some(&harness.channel), &mut state);
        assert_eq!(decision_rx.try_recv(), Ok(PermissionDecision::AllowOnce));
        let resolved = harness.next_frame().await;
        assert_eq!(resolved.get("prompt_id"), Some(&json!(release_id)));
        assert_eq!(resolved.get("by"), Some(&json!("ide")));

        let _ = super::apply_turn_priority_event(
            super::TurnPriorityEvent::<()>::IdeCommand(super::Command::CancelTurn { turn_id: None }),
            &mut ui,
            &mut control,
            Some(&harness.channel),
            &mut state,
        );
        assert_eq!(control.cancels.get(), 1);
        assert_eq!(ui.exit, None);
        assert!(!state.exit_after);
        assert!(state.close_requested.is_none());
        harness.channel.end_turn(turn_id, events::TurnOutcome::Completed, None);
    }

    #[tokio::test]
    async fn tui_closing_ide_stop_beats_ready_permission_key_ide_allow_and_prior_steer() {
        use crossterm::event::{Event, KeyCode, KeyEvent};
        use runtime::message_stream::PermissionDecision;

        let ids = BlockIdGen::default();
        let mut harness = IdeTestHarness::open().await;
        let turn_id = harness.channel.begin_turn();
        let _ = harness.next_frame().await;
        harness.channel.set_idle_steer(true);

        let mut ui = marks_turn();
        let mut control = ClosingTurnControl::default();
        let mut state = super::TurnPriorityState::default();
        apply_turn_chars(&mut ui, "/rename draft", &mut control, Some(&harness.channel), &mut state);
        let (perm_block, mut decision_rx) = permission_prompt(&ids, "toolu_stop_perm", "bash");
        let perm_id = harness.park_block(&mut ui, perm_block).await;

        assert!(harness.rpc("permission.respond", json!({ "prompt_id": perm_id, "decision": "allow_always" })).await.get("error").is_none());
        assert!(harness.rpc("session.steer", json!({ "id": "tui-test-session", "text": "prior-steer" })).await.get("error").is_none());
        assert!(harness.rpc("teammate.close", json!({ "reason": "delivered" })).await.get("error").is_none());
        assert!(harness.rpc("session.cancel_turn", json!({})).await.get("error").is_none());

        let mut stream = closing_events([Event::Key(KeyEvent::from(KeyCode::Enter))]);
        let mut pending_turn = std::future::pending::<()>();
        let first = poll_closing_priority_event(
            &mut pending_turn, std::future::pending::<()>(), &mut stream, &ui, &state, Some(&harness.channel),
        ).await;
        assert!(matches!(&first, super::TurnPriorityEvent::IdeCommand(super::Command::CancelTurn { .. })));
        assert_eq!(stream.polls, 0, "CancelTurn must beat queued Enter without polling stream");

        let _ = apply_one(first, &mut ui, &mut control, Some(&harness.channel), &mut state);
        assert!(ui.parked.is_none());
        assert_eq!(decision_rx.try_recv(), Ok(PermissionDecision::Deny));
        assert_eq!(control.cancels.get(), 1);
        assert!(control.steers.borrow().is_empty());
        assert_retired_dismissed_and_rejected(
            &mut harness, perm_id, "permission.respond",
            json!({ "prompt_id": perm_id, "decision": "allow_always" }),
        ).await;

        let stale_enter = poll_closing_priority_event(
            &mut pending_turn, std::future::pending::<()>(), &mut stream, &ui, &state, Some(&harness.channel),
        ).await;
        assert!(matches!(&stale_enter, super::TurnPriorityEvent::TerminalEvent(Some(Ok(Event::Key(_))))));
        let _ = apply_one(stale_enter, &mut ui, &mut control, Some(&harness.channel), &mut state);
        assert!(ui.deferred.is_empty(), "concurrent Enter must not trigger /rename");
        assert!(control.steers.borrow().is_empty());
        assert!(ui.pending_input.pop_next_turn().is_none());
        assert_eq!(ui.composer.text(), "/rename draft");

        let steer = poll_closing_priority_event(
            &mut pending_turn, std::future::pending::<()>(), &mut stream, &ui, &state, Some(&harness.channel),
        ).await;
        assert!(matches!(&steer, super::TurnPriorityEvent::IdeCommand(super::Command::Steer { .. })));
        let _ = apply_one(steer, &mut ui, &mut control, Some(&harness.channel), &mut state);
        assert_eq!(control.steers.borrow().as_slice(), ["prior-steer"]);

        let release = poll_closing_priority_event(
            &mut pending_turn, std::future::pending::<()>(), &mut stream, &ui, &state, Some(&harness.channel),
        ).await;
        assert!(matches!(&release, super::TurnPriorityEvent::IdeCommand(super::Command::Close { .. })));
        let _ = apply_one(release, &mut ui, &mut control, Some(&harness.channel), &mut state);
        assert!(state.close_requested.is_none() && control.cancels.get() == 1);

        ui.composer.clear();
        apply_turn_line(&mut ui, "normal follow-up", &mut control, Some(&harness.channel), &mut state);
        assert_eq!(control.steers.borrow().as_slice(), ["prior-steer", "normal follow-up"]);
        harness.channel.end_turn(turn_id, events::TurnOutcome::Cancelled, None);
    }

    #[tokio::test]
    async fn tui_closing_ide_stop_isolates_permission_digit_before_idle() {
        use crossterm::event::{Event, KeyCode, KeyEvent};
        use runtime::message_stream::PermissionDecision;

        let ids = BlockIdGen::default();
        let mut harness = IdeTestHarness::open().await;
        let turn_id = harness.channel.begin_turn();
        let _ = harness.next_frame().await;

        let mut ui = marks_turn();
        let mut control = ClosingTurnControl::default();
        let mut state = super::TurnPriorityState::default();
        let (perm_block, mut decision_rx) = permission_prompt(&ids, "toolu_stop_digit", "bash");
        let perm_id = harness.park_block(&mut ui, perm_block).await;

        assert!(harness.rpc("permission.respond", json!({ "prompt_id": perm_id, "decision": "allow_always" })).await.get("error").is_none());
        assert!(harness.rpc("session.cancel_turn", json!({})).await.get("error").is_none());

        let key_1 = Event::Key(KeyEvent::from(KeyCode::Char('1')));
        let mut stream = closing_events([key_1.clone()]);
        let mut pending_turn = std::future::pending::<()>();
        let cancel = poll_closing_priority_event(
            &mut pending_turn, std::future::pending::<()>(), &mut stream, &ui, &state, Some(&harness.channel),
        ).await;
        assert!(matches!(&cancel, super::TurnPriorityEvent::IdeCommand(super::Command::CancelTurn { .. })));
        assert_eq!(stream.polls, 0);
        let _ = apply_one(cancel, &mut ui, &mut control, Some(&harness.channel), &mut state);
        assert_eq!(decision_rx.try_recv(), Ok(PermissionDecision::Deny));
        assert_retired_dismissed_and_rejected(
            &mut harness, perm_id, "permission.respond",
            json!({ "prompt_id": perm_id, "decision": "allow_always" }),
        ).await;

        assert!(matches!(ui.idle_event(&key_1), super::KeyOutcome::Nothing));
        assert!(ui.composer.is_empty(), "concurrent `1` must not pollute idle composer");
        let _ = ui.idle_event(&Event::Key(KeyEvent::from(KeyCode::Char('a'))));
        assert_eq!(ui.composer.text(), "a");
        harness.channel.end_turn(turn_id, events::TurnOutcome::Cancelled, None);
    }

    #[tokio::test]
    async fn tui_closing_ide_stop_beats_ready_question_enter_and_keeps_release_open() {
        use crossterm::event::{Event, KeyCode, KeyEvent};
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let ids = BlockIdGen::default();

        // 1. CancelTurn beats prior Steer, queued question Enter, and IDE answer; isolates draft.
        {
            let mut harness = IdeTestHarness::open().await;
            let turn_id = harness.channel.begin_turn();
            let _ = harness.next_frame().await;

            let mut ui = marks_turn();
            let mut control = ClosingTurnControl::default();
            let mut state = super::TurnPriorityState::default();
            let (q_block, mut answer_rx) = freeform_question_prompt(&ids, "세션 이름은?");
            let q_id = harness.park_block(&mut ui, q_block).await;
            apply_turn_chars(&mut ui, "/rename draft", &mut control, Some(&harness.channel), &mut state);

            assert!(harness.rpc("question.respond", json!({ "prompt_id": q_id, "answers": ["ide-yes"] })).await.get("error").is_none());
            assert!(harness.rpc("session.steer", json!({ "id": "tui-test-session", "text": "prior-steer" })).await.get("error").is_none());
            assert!(harness.rpc("session.cancel_turn", json!({})).await.get("error").is_none());

            let mut stream = closing_events([Event::Key(KeyEvent::from(KeyCode::Enter))]);
            let mut pending_turn = std::future::pending::<()>();
            let cancel = poll_closing_priority_event(
                &mut pending_turn, std::future::pending::<()>(), &mut stream, &ui, &state, Some(&harness.channel),
            ).await;
            assert!(matches!(&cancel, super::TurnPriorityEvent::IdeCommand(super::Command::CancelTurn { .. })));
            assert_eq!(stream.polls, 0);
            let _ = apply_one(cancel, &mut ui, &mut control, Some(&harness.channel), &mut state);
            assert!(ui.parked.is_none());
            assert_eq!(answer_rx.try_recv(), Err(TryRecvError::Closed));
            assert_eq!(control.cancels.get(), 1);
            assert_retired_dismissed_and_rejected(
                &mut harness, q_id, "question.respond",
                json!({ "prompt_id": q_id, "answers": ["ide-yes"] }),
            ).await;

            let stale_enter = poll_closing_priority_event(
                &mut pending_turn, std::future::pending::<()>(), &mut stream, &ui, &state, Some(&harness.channel),
            ).await;
            let _ = apply_one(stale_enter, &mut ui, &mut control, Some(&harness.channel), &mut state);
            assert!(ui.deferred.is_empty(), "question draft must not run /rename after cancel");
            assert!(control.steers.borrow().is_empty());
            assert!(ui.pending_input.pop_next_turn().is_none());

            let steer = poll_closing_priority_event(
                &mut pending_turn, std::future::pending::<()>(), &mut stream, &ui, &state, Some(&harness.channel),
            ).await;
            let _ = apply_one(steer, &mut ui, &mut control, Some(&harness.channel), &mut state);
            assert_eq!(control.steers.borrow().as_slice(), ["prior-steer"]);

            apply_turn_line(&mut ui, "normal follow-up", &mut control, Some(&harness.channel), &mut state);
            assert_eq!(control.steers.borrow().as_slice(), ["prior-steer", "normal follow-up"]);
            assert!(ui.deferred.is_empty());
            harness.channel.end_turn(turn_id, events::TurnOutcome::Cancelled, None);
        }

        // 2. Release Close (`delivered`) must not preempt a ready terminal approval key.
        {
            let mut harness = IdeTestHarness::open().await;
            let turn_id = harness.channel.begin_turn();
            let _ = harness.next_frame().await;
            harness.channel.set_idle_steer(true);

            let mut ui = marks_turn();
            let mut control = ClosingTurnControl::default();
            let mut state = super::TurnPriorityState::default();
            let (perm_block, mut decision_rx) = permission_prompt(&ids, "toolu_rel_open", "bash");
            let _perm_id = harness.park_block(&mut ui, perm_block).await;
            assert!(harness.rpc("teammate.close", json!({ "reason": "delivered" })).await.get("error").is_none());

            let mut stream = closing_events([Event::Key(KeyEvent::from(KeyCode::Char('1')))]);
            let mut pending_turn = std::future::pending::<()>();
            let first = poll_closing_priority_event(
                &mut pending_turn, std::future::pending::<()>(), &mut stream, &ui, &state, Some(&harness.channel),
            ).await;
            assert!(matches!(&first, super::TurnPriorityEvent::TerminalEvent(Some(Ok(Event::Key(_))))));
            let _ = apply_one(first, &mut ui, &mut control, Some(&harness.channel), &mut state);
            assert_eq!(decision_rx.try_recv(), Ok(PermissionDecision::AllowOnce));
            assert!(ui.parked.is_none());
            harness.channel.end_turn(turn_id, events::TurnOutcome::Completed, None);
        }
    }

    #[tokio::test]
    async fn tui_closing_actual_close_beats_prior_steer_and_ready_approval_without_key_poll() {
        use crossterm::event::{Event, KeyCode, KeyEvent};
        use runtime::message_stream::PermissionDecision;

        let ids = BlockIdGen::default();
        let mut harness = IdeTestHarness::open().await;
        let turn_id = harness.channel.begin_turn();
        let _ = harness.next_frame().await;
        harness.channel.set_idle_steer(true);

        let mut ui = marks_turn();
        let mut control = ClosingTurnControl::default();
        let mut state = super::TurnPriorityState::default();
        let (perm_block, mut decision_rx) = permission_prompt(&ids, "toolu_close_race", "bash");
        let perm_id = harness.park_block(&mut ui, perm_block).await;

        assert!(harness.rpc("permission.respond", json!({ "prompt_id": perm_id, "decision": "allow_always" })).await.get("error").is_none());
        assert!(harness.rpc("session.steer", json!({ "id": "tui-test-session", "text": "prior-steer" })).await.get("error").is_none());
        assert!(harness.rpc("teammate.close", json!({ "reason": "closed_by_parent" })).await.get("error").is_none());

        let mut stream = closing_events([Event::Key(KeyEvent::from(KeyCode::Char('1')))]);
        let mut pending_turn = std::future::pending::<()>();
        let close = poll_closing_priority_event(
            &mut pending_turn, std::future::pending::<()>(), &mut stream, &ui, &state, Some(&harness.channel),
        ).await;
        assert!(matches!(
            &close,
            super::TurnPriorityEvent::IdeCommand(super::Command::Close { reason })
                if reason == "closed_by_parent"
        ));
        assert_eq!(stream.polls, 0);
        let _ = apply_one(close, &mut ui, &mut control, Some(&harness.channel), &mut state);
        assert_eq!(decision_rx.try_recv(), Ok(PermissionDecision::Deny));
        assert_eq!(state.close_requested.as_deref(), Some("closed_by_parent"));
        assert_eq!(control.cancels.get(), 1);
        assert_retired_dismissed_and_rejected(
            &mut harness, perm_id, "permission.respond",
            json!({ "prompt_id": perm_id, "decision": "allow_always" }),
        ).await;

        let next = poll_closing_priority_event(
            &mut pending_turn, std::future::pending::<()>(), &mut stream, &ui, &state, Some(&harness.channel),
        ).await;
        assert!(matches!(&next, super::TurnPriorityEvent::IdeCommand(super::Command::Steer { .. })));
        assert_eq!(stream.polls, 0, "actual close must not pre-consume terminal keys");
        let _ = apply_one(next, &mut ui, &mut control, Some(&harness.channel), &mut state);
        assert!(control.steers.borrow().is_empty());
        harness.channel.end_turn(turn_id, events::TurnOutcome::Cancelled, None);
    }

    #[tokio::test]
    async fn tui_closing_late_permission_after_cancel_dismisses_without_approval_or_rename() {
        use crossterm::event::{Event, KeyCode, KeyEvent};
        use runtime::message_stream::PermissionDecision;

        let ids = BlockIdGen::default();
        let mut harness = IdeTestHarness::open().await;
        let turn_id = harness.channel.begin_turn();
        let _ = harness.next_frame().await;

        let mut ui = marks_turn();
        let mut control = ClosingTurnControl::default();
        let mut state = super::TurnPriorityState::default();
        assert!(harness.rpc("session.cancel_turn", json!({})).await.get("error").is_none());

        let mut stream = closing_events([Event::Key(KeyEvent::from(KeyCode::Char('1')))]);
        let mut pending_turn = std::future::pending::<()>();
        let cancel = poll_closing_priority_event(
            &mut pending_turn, std::future::pending::<()>(), &mut stream, &ui, &state, Some(&harness.channel),
        ).await;
        assert!(matches!(&cancel, super::TurnPriorityEvent::IdeCommand(super::Command::CancelTurn { .. })));
        let _ = apply_one(cancel, &mut ui, &mut control, Some(&harness.channel), &mut state);
        assert_eq!(control.cancels.get(), 1);

        let (late_perm, mut late_decision) = permission_prompt(&ids, "toolu_late_cancel", "bash");
        let (_tx, mut block_rx) = tokio::sync::mpsc::channel(4);
        let mut last_assistant = String::new();
        let mut permission_blocked = false;
        let mut question_blocked = false;
        let mut batch = super::TurnBlockBatchContext {
            session_id: "tui-test-session",
            last_assistant: &mut last_assistant,
            autonomous_writes: false,
            closing: state.is_closing(ui.exit.is_some()),
            permission_blocked: &mut permission_blocked,
            question_blocked: &mut question_blocked,
            last_draw: std::time::Instant::now(),
            now: None,
        };
        let _ = super::process_turn_block_batch(
            &mut ui,
            late_perm,
            &mut block_rx,
            &mut batch,
            |block| harness.channel.publish(block),
            || {},
        );
        assert_eq!(late_decision.try_recv(), Ok(PermissionDecision::Deny));
        assert!(ui.parked.is_none());
        assert_eq!(harness.channel.live_prompts(), 0);
        assert!(ui.deferred.is_empty());
        harness.channel.end_turn(turn_id, events::TurnOutcome::Cancelled, None);
    }

    #[test]
    fn tui_turn_final_answer_preserves_split_blocks_across_reconnect_copy_and_last_message() {
        use base64::Engine as _;
        use core_types::{ContentBlock, ConversationMessage};

        let ids = BlockIdGen::default();
        let mut fixture = StreamFixture::new(test_ui());
        let first_id = ids.next();
        let second_id = ids.next();

        fixture.ui.block(RenderBlock::TextDelta { id: first_id, text: "가".into(), done: false });
        for block in crate::session::runtime_bridge::stream_notice_blocks(&reconnect_notice(1, 4), &ids) {
            fixture.ui.block(block);
        }
        fixture.ui.block(RenderBlock::TextDelta { id: first_id, text: String::new(), done: true });

        let (drain_sender, mut drain_receiver) = tokio::sync::mpsc::channel(4);
        drain_sender
            .try_send(RenderBlock::TextDelta { id: second_id, text: "나".into(), done: true })
            .expect("queue second done block");
        let outcome = Ok(summary_with_messages(vec![ConversationMessage::assistant(vec![
            ContentBlock::Text { text: "가".into() },
            ContentBlock::Text { text: "나".into() },
        ])]));
        fixture.ui.apply_turn_drain_and_outcome(
            |handle| {
                while let Ok(block) = drain_receiver.try_recv() {
                    handle(block);
                }
            },
            "test-session",
            &mut fixture.assistant,
            "",
            &outcome,
        );
        end_test_turn(&mut fixture);

        assert_eq!(fixture.ui.last_answer, "가나");
        assert_eq!(assistant_entries(&fixture.ui), vec!["가", "나"]);
        let rendered = fixture.full_rows().join("\n");
        assert_eq!(rendered.matches('가').count(), 1, "{rendered}");
        assert_eq!(rendered.matches('나').count(), 1, "{rendered}");

        let (copied_local, copied_remote) = capture_copy(&mut fixture.ui);
        assert_eq!(copied_local.as_deref(), Some("가나"));
        let encoded = copied_remote
            .as_deref()
            .and_then(|frame| frame.strip_prefix("\u{1b}]52;c;"))
            .and_then(|tail| tail.strip_suffix('\u{7}'))
            .expect("OSC 52 frame");
        let decoded = String::from_utf8(
            base64::engine::general_purpose::STANDARD.decode(encoded).expect("base64 decode"),
        )
        .expect("UTF-8 clipboard payload");
        assert_eq!(decoded, "가나");
        assert!(history(&fixture.ui)
            .iter()
            .any(|row| row.contains(&crate::tui::strings::copied_answer(1))));

        let temp_dir = tempfile::tempdir().expect("tempdir");
        let last_message_path = temp_dir.path().join("last-message.txt");
        crate::ide::run_loop::write_last_message(Some(&last_message_path), &fixture.ui.last_answer);
        assert_eq!(std::fs::read_to_string(&last_message_path).expect("read last-message"), "가나");

        // Post-decision late cancel still carries `Ok(summary)` and preserves the full answer.
        let mut late = StreamFixture::new(test_ui());
        let (late_sender, mut late_receiver) = tokio::sync::mpsc::channel(4);
        for piece in ["가", "나"] {
            late_sender
                .try_send(RenderBlock::TextDelta { id: ids.next(), text: piece.into(), done: true })
                .expect("queue late block");
        }
        late.ui.apply_turn_drain_and_outcome(
            |handle| {
                while let Ok(block) = late_receiver.try_recv() {
                    handle(block);
                }
            },
            "test-session",
            &mut late.assistant,
            "이전",
            &outcome,
        );
        end_test_turn(&mut late);
        assert_eq!(late.ui.last_answer, "가나");
        assert_eq!(assistant_entries(&late.ui), vec!["가", "나"]);
        assert_eq!(capture_copy(&mut late.ui).0.as_deref(), Some("가나"));
    }

    #[test]
    fn tui_turn_final_answer_keeps_prior_on_pre_decision_cancel_error_and_schema_failure() {
        use core_types::{ContentBlock, ConversationMessage};

        let ids = BlockIdGen::default();
        let mut fixture = StreamFixture::new(test_ui());

        fixture.ui.block(RenderBlock::TextDelta { id: ids.next(), text: "가".into(), done: true });
        fixture.ui.block(RenderBlock::TextDelta { id: ids.next(), text: "나".into(), done: true });
        let initial_summary = summary_with_messages(vec![ConversationMessage::assistant(vec![
            ContentBlock::Text { text: "가".into() },
            ContentBlock::Text { text: "나".into() },
        ])]);
        fixture.ui.apply_turn_drain_and_outcome(
            |_| {},
            "test-session",
            &mut fixture.assistant,
            "",
            &Ok(initial_summary),
        );
        end_test_turn(&mut fixture);
        assert_eq!(fixture.ui.last_answer, "가나");

        for (streamed, outcome) in [
            ("취소 전 예고", Err(super::TurnAborted::UserCancelled)),
            ("오류 전 답", Err(super::TurnAborted::Failed("provider 500".into()))),
            ("{\"broken\":", Err(super::TurnAborted::Failed("output did not match schema".into()))),
        ] {
            let prior = fixture.ui.last_answer.clone();
            fixture.ui.block(RenderBlock::TextDelta {
                id: ids.next(),
                text: streamed.into(),
                done: true,
            });
            fixture.ui.apply_turn_drain_and_outcome(
                |_| {},
                "test-session",
                &mut fixture.assistant,
                &prior,
                &outcome,
            );
            end_test_turn(&mut fixture);
            assert_eq!(fixture.ui.last_answer, "가나");
        }

        let temp_dir = tempfile::tempdir().expect("tempdir");
        let last_message_path = temp_dir.path().join("preserved.txt");
        crate::ide::run_loop::write_last_message(Some(&last_message_path), &fixture.ui.last_answer);
        assert_eq!(std::fs::read_to_string(&last_message_path).expect("read preserved"), "가나");
        assert_eq!(capture_copy(&mut fixture.ui).0.as_deref(), Some("가나"));
    }

    #[test]
    fn tui_turn_final_answer_excludes_past_turn_tool_preamble_and_thinking() {
        use core_types::{ContentBlock, ConversationMessage};

        let ids = BlockIdGen::default();
        let mut fixture = StreamFixture::new(test_ui());

        fixture.ui.block(RenderBlock::TextDelta { id: ids.next(), text: "이전 답".into(), done: true });
        let turn_one = summary_with_messages(vec![ConversationMessage::assistant(vec![
            ContentBlock::Text { text: "이전 답".into() },
        ])]);
        fixture.ui.apply_turn_drain_and_outcome(
            |_| {},
            "test-session",
            &mut fixture.assistant,
            "",
            &Ok(turn_one),
        );
        end_test_turn(&mut fixture);
        assert_eq!(fixture.ui.last_answer, "이전 답");

        fixture.ui.block(RenderBlock::TextDelta { id: ids.next(), text: "도구 예고".into(), done: true });
        fixture.ui.block(RenderBlock::TextDelta { id: ids.next(), text: "가".into(), done: true });
        fixture.ui.block(RenderBlock::TextDelta { id: ids.next(), text: "나".into(), done: true });
        let turn_two = summary_with_messages(vec![
            ConversationMessage::assistant(vec![
                ContentBlock::Text { text: "도구 예고".into() },
                ContentBlock::ToolUse {
                    id: "toolu_1".into(),
                    name: "read_file".into(),
                    input: "{}".into(),
                },
            ]),
            ConversationMessage::assistant(vec![
                ContentBlock::Thinking { thinking: "내부 추론".into(), signature: String::new() },
                ContentBlock::Text { text: "가".into() },
                ContentBlock::Thinking { thinking: "중간 추론".into(), signature: String::new() },
                ContentBlock::Text { text: "나".into() },
            ]),
        ]);
        fixture.ui.apply_turn_drain_and_outcome(
            |_| {},
            "test-session",
            &mut fixture.assistant,
            "이전 답",
            &Ok(turn_two),
        );
        end_test_turn(&mut fixture);
        assert_eq!(fixture.ui.last_answer, "가나");

        let prior = fixture.ui.last_answer.clone();
        fixture.ui.block(RenderBlock::TextDelta { id: ids.next(), text: "도구 전".into(), done: true });
        let tool_only = summary_with_messages(vec![
            ConversationMessage::assistant(vec![ContentBlock::Text { text: "도구 전".into() }]),
            ConversationMessage::assistant(vec![
                ContentBlock::Thinking { thinking: "생각만".into(), signature: String::new() },
                ContentBlock::ToolUse {
                    id: "toolu_2".into(),
                    name: "read_file".into(),
                    input: "{}".into(),
                },
            ]),
        ]);
        fixture.ui.apply_turn_drain_and_outcome(
            |_| {},
            "test-session",
            &mut fixture.assistant,
            &prior,
            &Ok(tool_only),
        );
        end_test_turn(&mut fixture);
        assert_eq!(fixture.ui.last_answer, "");
        assert_eq!(capture_copy(&mut fixture.ui), (None, None));
        assert!(history(&fixture.ui)
            .iter()
            .any(|row| row.contains(crate::tui::strings::COPY_NOTHING)));
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let last_message_path = temp_dir.path().join("empty.txt");
        crate::ide::run_loop::write_last_message(Some(&last_message_path), &fixture.ui.last_answer);
        assert_eq!(std::fs::read_to_string(&last_message_path).expect("read empty"), "");
    }

    #[test]
    fn same_id_text_survives_reconnect_warning_and_keeps_copy_and_screen_intact() {
        use runtime::message_stream::types::StreamPhase;
        use runtime::message_stream::SystemLevel;

        let ids = BlockIdGen::default();

        // Same response ID: "가", reconnect warning + Retrying, "나", then empty done:true.
        let mut same_id = StreamFixture::new(test_ui());
        same_id.ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(30)));
        let answer_id = ids.next();
        same_id.ui.block(RenderBlock::StreamPhase(StreamPhase::RequestSent { attempt: 1 }));
        same_id.ui.block(RenderBlock::TextDelta { id: answer_id, text: "가".into(), done: false });
        let before_warn = same_id.full_rows();
        assert!(before_warn.iter().any(|row| row.contains('가')), "{before_warn:#?}");

        for block in crate::session::runtime_bridge::stream_notice_blocks(&reconnect_notice(1, 4), &ids) {
            same_id.ui.block(block);
        }
        let during_warn = same_id.full_rows();
        assert!(
            during_warn.iter().any(|row| row.contains("reconnecting in 4s (attempt 2/8)")),
            "{during_warn:#?}"
        );
        assert!(during_warn.iter().any(|row| row.contains('가')), "{during_warn:#?}");

        same_id.ui.block(RenderBlock::TextDelta { id: answer_id, text: "나".into(), done: false });
        same_id.ui.block(RenderBlock::TextDelta { id: answer_id, text: String::new(), done: true });
        end_test_turn(&mut same_id);

        assert_eq!(same_id.ui.last_answer, "가나");
        assert_eq!(assistant_entries(&same_id.ui), vec!["가나"]);
        let rows = same_id.full_rows();
        assert!(rows.iter().any(|row| row.contains("reconnecting in 4s (attempt 2/8)")), "{rows:#?}");
        assert_eq!(rows.iter().filter(|row| row.contains("가나")).count(), 1, "{rows:#?}");
        assert_eq!(rows.iter().filter(|row| row.contains('가')).count(), 1, "{rows:#?}");
        assert_eq!(rows.iter().filter(|row| row.contains('나')).count(), 1, "{rows:#?}");

        // Settled lines before the warning stay above it once, and the unfinished line joins under it.
        let mut multiline = StreamFixture::new(test_ui());
        let multi_id = ids.next();
        multiline.ui.block(RenderBlock::TextDelta { id: multi_id, text: "첫 줄\n가".into(), done: false });
        let _ = multiline.full_rows();
        for block in crate::session::runtime_bridge::stream_notice_blocks(&reconnect_notice(1, 4), &ids) {
            multiline.ui.block(block);
        }
        multiline.ui.block(RenderBlock::TextDelta { id: multi_id, text: "나".into(), done: false });
        multiline.ui.block(RenderBlock::TextDelta { id: multi_id, text: String::new(), done: true });
        end_test_turn(&mut multiline);

        assert_eq!(multiline.ui.last_answer, "첫 줄\n가나");
        assert_eq!(assistant_entries(&multiline.ui), vec!["첫 줄\n가나"]);
        let multi_rows = multiline.full_rows();
        let first_pos = multi_rows.iter().position(|row| row.contains("첫 줄"));
        let warn_pos = multi_rows.iter().position(|row| row.contains("reconnecting in 4s (attempt 2/8)"));
        let tail_pos = multi_rows.iter().position(|row| row.contains("가나"));
        assert!(first_pos.is_some() && first_pos < warn_pos && warn_pos < tail_pos, "{multi_rows:#?}");
        assert_eq!(multi_rows.iter().filter(|row| row.contains("첫 줄")).count(), 1, "{multi_rows:#?}");
        assert_eq!(multi_rows.iter().filter(|row| row.contains('가')).count(), 1, "{multi_rows:#?}");
        assert_eq!(multi_rows.iter().filter(|row| row.contains('나')).count(), 1, "{multi_rows:#?}");

        // Plain warning wording (without reconnect prefix or Retrying phase) preserves the same-ID answer.
        let mut bare_warn = StreamFixture::new(test_ui());
        let bare_id = ids.next();
        bare_warn.ui.block(RenderBlock::TextDelta { id: bare_id, text: "가".into(), done: false });
        bare_warn.ui.block(RenderBlock::System {
            id: ids.next(),
            level: SystemLevel::Warn,
            text: "temporary upstream notice".into(),
        });
        bare_warn.ui.block(RenderBlock::TextDelta { id: bare_id, text: "나".into(), done: false });
        bare_warn.ui.block(RenderBlock::TextDelta { id: bare_id, text: String::new(), done: true });
        end_test_turn(&mut bare_warn);
        assert_eq!(bare_warn.ui.last_answer, "가나");
        assert_eq!(assistant_entries(&bare_warn.ui), vec!["가나"]);

        // Split passport label held across a transient warning still strips cleanly on the same ID.
        let label = runtime::REASONING_PASSPORT_LABEL;
        let mut passport = StreamFixture::new(test_ui());
        let passport_id = ids.next();
        passport.ui.block(RenderBlock::TextDelta { id: passport_id, text: label[..8].into(), done: false });
        for block in crate::session::runtime_bridge::stream_notice_blocks(&reconnect_notice(1, 4), &ids) {
            passport.ui.block(block);
        }
        passport.ui.block(RenderBlock::TextDelta {
            id: passport_id,
            text: format!("{}가", &label[8..]),
            done: false,
        });
        passport.ui.block(RenderBlock::TextDelta { id: passport_id, text: "나".into(), done: false });
        passport.ui.block(RenderBlock::TextDelta { id: passport_id, text: String::new(), done: true });
        end_test_turn(&mut passport);
        assert_eq!(passport.ui.last_answer, "가나");
        assert_eq!(assistant_entries(&passport.ui), vec!["가나"]);
    }

    #[test]
    fn reconnect_warning_contrasts_with_explicit_restart_different_id_and_turn_abort() {
        use runtime::message_stream::types::StreamPhase;
        use runtime::message_stream::SystemLevel;

        let ids = BlockIdGen::default();

        // Explicit new request attempt (StreamPhase::RequestSent) clears prior partial text even on the same ID.
        let mut restarted = StreamFixture::new(test_ui());
        let restart_id = ids.next();
        restarted.ui.block(RenderBlock::StreamPhase(StreamPhase::RequestSent { attempt: 1 }));
        restarted.ui.block(RenderBlock::TextDelta { id: restart_id, text: "가".into(), done: false });
        for block in crate::session::runtime_bridge::stream_notice_blocks(&reconnect_notice(1, 4), &ids) {
            restarted.ui.block(block);
        }
        restarted.ui.block(RenderBlock::StreamPhase(StreamPhase::RequestSent { attempt: 2 }));
        restarted.ui.block(RenderBlock::TextDelta { id: restart_id, text: "가나다".into(), done: false });
        restarted.ui.block(RenderBlock::TextDelta { id: restart_id, text: String::new(), done: true });
        end_test_turn(&mut restarted);
        assert_eq!(restarted.ui.last_answer, "가나다");
        assert_eq!(assistant_entries(&restarted.ui), vec!["가나다"]);

        // Explicit restart also resets a split passport label held from the abandoned attempt.
        let label = runtime::REASONING_PASSPORT_LABEL;
        let mut restarted_passport = StreamFixture::new(test_ui());
        let passport_id = ids.next();
        restarted_passport.ui.block(RenderBlock::StreamPhase(StreamPhase::RequestSent { attempt: 1 }));
        restarted_passport.ui.block(RenderBlock::TextDelta {
            id: passport_id,
            text: label[..8].into(),
            done: false,
        });
        for block in crate::session::runtime_bridge::stream_notice_blocks(&reconnect_notice(1, 4), &ids) {
            restarted_passport.ui.block(block);
        }
        restarted_passport.ui.block(RenderBlock::StreamPhase(StreamPhase::RequestSent { attempt: 2 }));
        restarted_passport.ui.block(RenderBlock::TextDelta {
            id: passport_id,
            text: format!("{label}\n새 답"),
            done: false,
        });
        restarted_passport.ui.block(RenderBlock::TextDelta {
            id: passport_id,
            text: String::new(),
            done: true,
        });
        end_test_turn(&mut restarted_passport);
        assert_eq!(restarted_passport.ui.last_answer, "새 답");

        // Different response ID after a warning discards the unfinished text of the previous ID.
        let mut different_id = StreamFixture::new(test_ui());
        different_id.ui.block(RenderBlock::TextDelta { id: ids.next(), text: "가".into(), done: false });
        for block in crate::session::runtime_bridge::stream_notice_blocks(&reconnect_notice(1, 4), &ids) {
            different_id.ui.block(block);
        }
        let next_id = ids.next();
        different_id.ui.block(RenderBlock::TextDelta { id: next_id, text: "나".into(), done: false });
        different_id.ui.block(RenderBlock::TextDelta { id: next_id, text: String::new(), done: true });
        end_test_turn(&mut different_id);
        assert_eq!(different_id.ui.last_answer, "나");
        assert_eq!(assistant_entries(&different_id.ui), vec!["나"]);

        // Turn abort after a warning clears unfinished text even if the next turn reuses the same ID.
        let mut aborted = StreamFixture::new(test_ui());
        let reused_id = ids.next();
        aborted.ui.block(RenderBlock::TextDelta { id: reused_id, text: "가".into(), done: false });
        for block in crate::session::runtime_bridge::stream_notice_blocks(&reconnect_notice(1, 4), &ids) {
            aborted.ui.block(block);
        }
        end_test_turn(&mut aborted);
        assert_eq!(aborted.ui.last_answer, "");
        assert!(assistant_entries(&aborted.ui).is_empty());

        aborted.ui.block(RenderBlock::TextDelta { id: reused_id, text: "나".into(), done: false });
        aborted.ui.block(RenderBlock::TextDelta { id: reused_id, text: String::new(), done: true });
        end_test_turn(&mut aborted);
        assert_eq!(aborted.ui.last_answer, "나");
        assert_eq!(assistant_entries(&aborted.ui), vec!["나"]);

        // A hard stream error still closes the unfinished segment before any later answer.
        let mut errored = StreamFixture::new(test_ui());
        let error_id = ids.next();
        errored.ui.block(RenderBlock::TextDelta { id: error_id, text: "가".into(), done: false });
        errored.ui.block(RenderBlock::System {
            id: ids.next(),
            level: SystemLevel::Error,
            text: "provider stream failed".into(),
        });
        errored.ui.block(RenderBlock::TextDelta { id: error_id, text: "나".into(), done: false });
        errored.ui.block(RenderBlock::TextDelta { id: error_id, text: String::new(), done: true });
        end_test_turn(&mut errored);
        assert_eq!(errored.ui.last_answer, "나");
        assert_eq!(assistant_entries(&errored.ui), vec!["나"]);
    }

    #[test]
    fn batched_hangul_markdown_newlines_and_empty_chunks_match_unbatched() {
        let ids = BlockIdGen::default();
        let id = ids.next();
        let pieces = [
            "",
            "# 제목",
            "\n\n",
            "안",
            "녕하",
            "세요 ",
            "",
            "  ",
            "- 첫째 ",
            "항목",
            "\n",
            "- 둘째 항목\n\n",
            "| 열1 | 열2 |\n",
            "| --- | --- |\n",
            "| 값1 | 값2 |\n\n",
            "마지막 글자",
        ];
        let make_blocks = || {
            pieces.iter().enumerate().map(|(index, piece)| RenderBlock::TextDelta {
                id,
                text: (*piece).to_string(),
                done: index + 1 == pieces.len(),
            })
        };

        let mut base = StreamFixture::new(test_ui());
        let _ = base.run_unbatched(make_blocks());
        let base_rows = base.full_rows();

        let mut batched = StreamFixture::new(test_ui());
        let mut batch = QueuedBatch::new(32, make_blocks());
        let probe = batched.run_batch(&mut batch.rx, false, std::time::Instant::now());
        assert!(probe.should_draw);
        assert!(probe.pushes < pieces.len(), "pushed {} times for {} pieces", probe.pushes, pieces.len());
        assert_eq!(batched.full_rows(), base_rows);
        assert_eq!(batched.ui.last_answer, base.ui.last_answer);
        assert_eq!(batched.assistant, base.assistant);
        assert!(batched.ui.last_answer.ends_with("마지막 글자"));

        // Turns view first-answer landing position stays stable when newline arrives later.
        let mut turns = StreamFixture::new(marks_turn());
        turns.ui.view = super::super::style::ConversationView::Turns;
        turns.ui.user_cell("질문입니다.");
        let _ = turns.painted();
        let tid = ids.next();
        let mut turns_batch = QueuedBatch::new(
            8,
            ["1. 첫 번째 ", "답변입니다."].map(|piece| RenderBlock::TextDelta {
                id: tid,
                text: piece.to_string(),
                done: false,
            }),
        );
        let first_probe = turns.run_batch(&mut turns_batch.rx, false, std::time::Instant::now());
        assert!(first_probe.should_draw);
        let written = turns.painted();
        assert!(written.iter().any(|row| row.contains("첫 번째 답변입니다.")), "{written:#?}");

        turns_batch
            .tx
            .try_send(RenderBlock::TextDelta { id: tid, text: "\n".to_string(), done: false })
            .expect("queue newline");
        let _ = turns.run_batch(&mut turns_batch.rx, false, past_stream_interval());
        let landed = turns.painted();
        assert_eq!(landed, written, "newline must not shift the first answer row");
        assert_eq!(turns.ui.history_tail, super::HistoryTail::Answer);
    }

    #[test]
    fn batched_code_fence_and_tool_boundary_flushes_and_preserves_order() {
        use runtime::message_stream::types::ToolResultBody;

        let ids = BlockIdGen::default();
        let text_1 = ids.next();
        let text_2 = ids.next();
        let make_blocks = || {
            [
                RenderBlock::TextDelta { id: text_1, text: "설명:\n```rust\n".to_string(), done: false },
                RenderBlock::TextDelta { id: text_1, text: "fn hi() {}\n".to_string(), done: false },
                RenderBlock::TextDelta { id: text_1, text: "```\n".to_string(), done: false },
                tool_call(&ids, "toolu_lib", "read_file", &json!({ "path": "src/lib.rs" })),
                RenderBlock::ToolResult {
                    id: ids.next(),
                    tool_call_id: ToolCallId("toolu_lib".to_string()),
                    is_error: false,
                    body: ToolResultBody::Text { content: "pub fn ok() {}\n".to_string(), truncated: false },
                },
                RenderBlock::TextDelta { id: text_2, text: "다음 답변".to_string(), done: false },
            ]
        };

        let mut base = StreamFixture::new(marks_turn());
        let _ = base.run_unbatched(make_blocks());
        let base_rows = base.full_rows();

        let mut batched = StreamFixture::new(marks_turn());
        let mut batch = QueuedBatch::new(16, make_blocks());
        let probe = batched.run_batch(&mut batch.rx, false, std::time::Instant::now());
        assert!(probe.should_draw, "new text after tool result draws immediately");
        assert_eq!(probe.published, batch.tags);
        assert_eq!(batched.assistant, base.assistant);
        assert_eq!(batched.full_rows(), base_rows);
    }

    #[test]
    fn batched_done_and_id_switch_flush_deferred_text_and_preserve_last_char() {
        let ids = BlockIdGen::default();
        let (id1, id2, id3, id4) = (ids.next(), ids.next(), ids.next(), ids.next());
        let make_blocks = || {
            [
                RenderBlock::TextDelta { id: id1, text: "첫 부분 ".to_string(), done: false },
                RenderBlock::TextDelta { id: id1, text: "끝 글자!".to_string(), done: true },
                RenderBlock::TextDelta { id: id2, text: "새 ".to_string(), done: false },
                RenderBlock::TextDelta { id: id2, text: "블록".to_string(), done: false },
                RenderBlock::TextDelta { id: id2, text: String::new(), done: true },
                RenderBlock::TextDelta { id: id3, text: "A".to_string(), done: false },
                RenderBlock::TextDelta { id: id3, text: "B".to_string(), done: false },
                RenderBlock::TextDelta { id: id4, text: "C".to_string(), done: true },
            ]
        };

        let mut base = StreamFixture::new(marks_turn());
        let _ = base.run_unbatched(make_blocks());
        let base_rows = base.full_rows();

        let mut batched = StreamFixture::new(marks_turn());
        let mut batch = QueuedBatch::new(16, make_blocks());
        let probe = batched.run_batch(&mut batch.rx, false, std::time::Instant::now());
        assert!(probe.should_draw);
        assert_eq!(batched.assistant, base.assistant);
        assert_eq!(batched.ui.last_answer, base.ui.last_answer);
        assert_eq!(batched.ui.words_newest.is_some(), base.ui.words_newest.is_some());
        assert_eq!(batched.ui.transcript_items.len(), base.ui.transcript_items.len());
        assert_eq!(batched.full_rows(), base_rows);
    }

    #[test]
    fn batched_text_preserves_reveal_first_word_and_slow_gap_pacing() {
        use std::fmt::Write as _;

        // Slow gap: 60 words split across 4 deltas in one batch stay held in Reveal.
        let mut slow = StreamFixture::new(test_ui());
        slow.ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(1)));
        let came = std::time::Instant::now();
        super::super::reveal::set_test_now(came);
        slow.ui.reveal = super::super::reveal::Reveal::after_gap(Duration::from_millis(600), came);
        let ids = BlockIdGen::default();
        let id = ids.next();
        let mut batch = QueuedBatch::new(
            8,
            (0..4usize).map(|chunk| {
                let mut piece = String::new();
                for n in (chunk * 15 + 1)..=((chunk + 1) * 15) {
                    let _ = write!(piece, "w{n:03} ");
                }
                RenderBlock::TextDelta { id, text: piece, done: false }
            }),
        );
        let probe = slow.run_batch(&mut batch.rx, false, std::time::Instant::now());
        assert!(!probe.should_draw, "held slow-gap text has not emitted visible words at t=0");
        assert!(slow.ui.reveal.holds(), "batched slow-gap deltas must stay held for smooth reveal");

        super::super::reveal::set_test_now(came + Duration::from_millis(300));
        let mid = slow.painted();
        assert!(mid.iter().any(|row| row.contains("w001")), "first words arrive by mid-gap: {mid:#?}");
        assert!(!mid.iter().any(|row| row.contains("w060")), "last word waits its gap: {mid:#?}");

        super::super::reveal::set_test_now(came + Duration::from_millis(600));
        let end = slow.painted();
        assert!(end.iter().any(|row| row.contains("w060")), "all words finish by gap end: {end:#?}");
        assert!(!slow.ui.reveal.holds());

        // Fast stream (Reveal::new): first piece emits immediately on frame 1.
        let mut fast = StreamFixture::new(test_ui());
        let fast_start = std::time::Instant::now();
        super::super::reveal::set_test_now(fast_start);
        fast.ui.reveal = super::super::reveal::Reveal::new(fast_start);
        let fid = ids.next();
        let mut fast_batch = QueuedBatch::new(
            8,
            ["첫단어 ", "둘째 ", "셋째"].map(|piece| RenderBlock::TextDelta {
                id: fid,
                text: piece.to_string(),
                done: false,
            }),
        );
        let fast_probe = fast.run_batch(&mut fast_batch.rx, false, std::time::Instant::now());
        assert!(fast_probe.should_draw, "first word of fresh stream draws on frame 1");
        assert!(!fast.ui.reveal.holds());
    }

    #[test]
    fn batched_question_and_permission_prompts_flush_stop_batch_and_preserve_order() {
        use runtime::message_stream::{QuestionOption, UserQuestionPrompt};

        let ids = BlockIdGen::default();
        let q_text_id = ids.next();
        let after_q_id = ids.next();
        let (q_responder, _q_answer) = tokio::sync::oneshot::channel();
        let mut fixture = StreamFixture::new(marks_turn());
        let mut batch = QueuedBatch::new(
            8,
            [
                RenderBlock::TextDelta { id: q_text_id, text: "질문 전 ".to_string(), done: false },
                RenderBlock::TextDelta { id: q_text_id, text: "안내".to_string(), done: false },
                RenderBlock::UserQuestionPrompt(UserQuestionPrompt {
                    id: ids.next(),
                    question: "어느 쪽을 쓸까요?".to_string(),
                    header: None,
                    options: vec![QuestionOption::plain("A"), QuestionOption::plain("B")],
                    multi_select: false,
                    step: None,
                    moves: None,
                    responder: q_responder,
                }),
                RenderBlock::TextDelta { id: after_q_id, text: "이후 블록".to_string(), done: false },
            ],
        );
        let probe = fixture.run_batch(&mut batch.rx, false, std::time::Instant::now());
        assert!(probe.should_draw, "question prompt is urgent");
        assert_eq!(probe.published.len(), 3, "batch stops at question prompt");
        assert_eq!(probe.published[2].0, "question");
        assert!(matches!(
            batch.rx.try_recv(),
            Ok(RenderBlock::TextDelta { id, text, .. }) if id == after_q_id && text == "이후 블록"
        ));
        let parked = fixture.ui.parked_question().expect("question parked");
        assert_eq!(parked.question, "어느 쪽을 쓸까요?");
        let rows = history(&fixture.ui);
        assert!(rows.iter().any(|row| row.contains("질문 전 안내")), "deferred text flushed before question: {rows:#?}");

        // Autonomous permission prompt flushes deferred text, cancels turn, and notes warning after it.
        let mut auto = StreamFixture::new(marks_turn());
        let p_text_id = ids.next();
        let (perm_block, _decision) = permission_prompt(&ids, "toolu_perm", "bash");
        let mut auto_batch = QueuedBatch::new(
            8,
            [
                RenderBlock::TextDelta { id: p_text_id, text: "실행 ".to_string(), done: false },
                RenderBlock::TextDelta { id: p_text_id, text: "준비".to_string(), done: false },
                perm_block,
            ],
        );
        let auto_probe = auto.run_batch(&mut auto_batch.rx, true, std::time::Instant::now());
        assert!(auto_probe.should_draw);
        assert!(auto_probe.permission_blocked);
        assert!(!auto_probe.question_blocked);
        assert_eq!(auto_probe.cancelled, 1);
        assert!(auto.ui.parked.is_none(), "autonomous turn dismisses parked permission");
        let auto_rows = history(&auto.ui);
        let text_pos = auto_rows.iter().position(|row| row.contains("실행 준비")).expect("flushed text");
        let warn_pos = auto_rows
            .iter()
            .position(|row| row.contains("autonomous turn stopped: approval requires a person"))
            .expect("autonomous warning");
        assert!(text_pos < warn_pos, "flushed text stands before warning: {auto_rows:#?}");
    }

    fn review_result(ids: &BlockIdGen, id: &str, error: bool, text: &str) -> RenderBlock {
        RenderBlock::ToolResult { id: ids.next(), tool_call_id: ToolCallId(id.into()), is_error: error,
            body: runtime::message_stream::types::ToolResultBody::Text { content: text.into(), truncated: false } }
    }

    #[test]
    fn review_regression_replay_closes_missing_results_in_place() {
        let mut ui = test_ui();
        ui.view = crate::tui::style::ConversationView::Turns;
        let call = |name: &str, command: &str, result: Option<&str>| ReplayItem::ToolCall {
            name: name.into(), input: json!({"command":command}).to_string(),
            output: result.map(str::to_owned), is_error: false, outcome: None,
        };
        ui.replay(vec![
            ReplayItem::User("first request".into()), call("bash", "cargo build", None),
            ReplayItem::Assistant("First answer.".into()), ReplayItem::User("second request".into()),
            call("bash", "cargo test", Some("tests passed")), ReplayItem::Assistant("Second answer.".into()),
        ]);
        let rows = history(&ui);
        let locate = |text: &str| rows.iter().position(|r| r.contains(text)).unwrap_or_else(|| panic!("missing {text}: {rows:?}"));
        let positions = ["first request", "cargo build", "First answer.", "second request", "cargo test", "Second answer."].map(locate);
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{rows:?}");
        assert!(rows[positions[1]].contains("interrupted"));
        assert!(ui.unseated.is_empty() && ui.tools.is_empty() && ui.tool_cell.is_none());
    }

    #[test]
    fn replay_keeps_retries_within_each_saved_turn() {
        let mut ui = test_ui();
        ui.view = crate::tui::style::ConversationView::Turns;
        let command = |failed| ReplayItem::ToolCall {
            name: "bash".into(), input: json!({"command":"cargo test"}).to_string(),
            output: Some(if failed { "check failed" } else { "ok" }.into()), is_error: failed, outcome: None,
        };
        ui.replay(vec![
            ReplayItem::User("First turn".into()), command(true), ReplayItem::Assistant("Stopped.".into()),
            ReplayItem::User("Second turn".into()), command(false), command(true), command(false),
            ReplayItem::Assistant("Finished.".into()),
        ]);
        let rows = history(&ui);
        let commands: Vec<_> = rows.iter().filter(|row| row.contains("cargo test")).collect();
        assert_eq!(commands.len(), 4);
        assert!(!commands[1].contains("retried"), "an earlier turn marked an independent success: {commands:?}");
        assert!(commands[3].contains("retried"), "the same-turn retry should be marked: {commands:?}");
    }

    #[test]
    fn review_regression_specialized_cell_commits_under_its_preamble() {
        use runtime::message_stream::{TodoResultItem, TodoResultStatus};
        let mut ui = test_ui();
        ui.view = crate::tui::style::ConversationView::Turns;
        let ids = BlockIdGen::default();
        says(&mut ui, &ids, "Checking the plan.");
        let kind = super::ToolKind::Plan(vec![TodoResultItem {
            content: "Compare dates".into(), active_form: "Comparing dates".into(), status: TodoResultStatus::Pending,
        }]);
        ui.open_tool(super::ToolCall::new("p".into(), kind));
        let live = work_screen(&ui, 80);
        ui.retire_tool_cell();
        let committed = history(&ui);
        let at = |rows: &[String]| rows.iter().position(|r| r.contains("Compare dates")).expect("plan row");
        assert_eq!(at(&committed), at(&live), "plan handoff moved: {live:?} -> {committed:?}");
    }

    #[test]
    fn review_regression_reused_id_is_a_new_announcement_after_completion() {
        let mut ui = test_ui();
        ui.view = crate::tui::style::ConversationView::Turns;
        let ids = BlockIdGen::default();
        for command in ["cargo build", "cargo test"] {
            ui.block(tool_call(&ids, "same", "bash", &json!({"command":command})));
            ui.block(review_result(&ids, "same", false, "done"));
            ui.block(review_result(&ids, "same", false, "duplicate result"));
        }
        assert_eq!(ui.turn_tally.calls, 2, "two announcements and two distinct results");
        assert_eq!(history(&ui).iter().filter(|row| row.contains("cargo ")).count(), 2);
    }

    #[test]
    fn review_regression_partial_stdout_can_finish_after_stderr() {
        let mut ui = test_ui();
        ui.view = crate::tui::style::ConversationView::Turns;
        let ids = BlockIdGen::default();
        let id = "interleaved-partial-lines";
        let handle = runtime::live_output::register(Some(id));
        ui.block(tool_call(&ids, id, "bash", &json!({"command":"cargo test"})));
        let writer = handle.writer();
        writer.append_stdout(b"compil");
        writer.append_stderr(b"diagnostic complete\n");
        let first = work_screen(&ui, 100);
        writer.append_stdout(b"ation complete\n");
        let finished = work_screen(&ui, 100);
        assert!(finished.len() >= first.len());
        assert!(finished.iter().any(|row| row.ends_with("compilation complete")), "{finished:?}");
        assert!(finished.iter().any(|row| row.ends_with("diagnostic complete")), "{finished:?}");
        drop(handle);
        ui.block(review_result(&ids, id, false, "ok"));
        assert!(!history(&ui).iter().any(|row| row.ends_with("compil")));
    }

    #[test]
    fn review_regression_successful_retry_names_recovery_on_its_own_row() {
        let mut ui = test_ui();
        ui.view = crate::tui::style::ConversationView::Turns;
        let ids = BlockIdGen::default();
        for (id,failed) in [("failed",true),("retry",false)] {
            ui.block(tool_call(&ids, id, "bash", &json!({"command":"cargo test"})));
            ui.block(review_result(&ids, id, failed, if failed { "failed" } else { "ok" }));
        }
        let rows=history(&ui);
        let calls: Vec<_> = rows.iter().filter(|r| r.contains("cargo test")).collect();
        assert_eq!(calls.len(), 2);
        assert!(!calls[0].contains("retried") && calls[1].contains("retried"), "{calls:?}");
        assert_eq!(ui.turn_tally.retried, 1);
    }

    /// Once the screen is full, work uses exactly the space above the
    /// bottom input box even when a noisy command ends and prose starts.
    #[test]
    fn full_pane_keeps_the_gap_between_work_and_composer() {
        use crate::tui::test_screen::TestScreen;
        use runtime::message_stream::types::ToolResultBody;
        const COLS: u16 = 212;
        const ROWS: u16 = 75;
        let module = module_path!().split_once("::").map_or(module_path!(), |(_, path)| path);
        if !super::super::style::in_fresh_run(&format!("{module}::full_pane_keeps_the_gap_between_work_and_composer")) {
            return;
        }
        super::super::style::init(&crate::preferences::Preferences::default());
        let mut ui = marks_turn();
        ui.view = super::super::style::ConversationView::Turns;
        ui.painter = super::super::painter::Painter::new(std::io::stdout(), COLS, ROWS, 1, false);
        ui.painter.set_height(1);
        ui.painter.take_frame();
        let mut screen = TestScreen::new(COLS, ROWS);
        let earlier: Vec<_> = (0..2 * ROWS).map(|i| Line::from_text(format!("Earlier row {i}"))).collect();
        ui.history(&earlier);
        let _ = painted(&mut ui, &mut screen);
        assert!(!screen.scrollback.is_empty());
        let geometry = |rows: &[String]| {
            let top = rows.iter().position(|r| r.trim_start().starts_with('╭')).expect("input border");
            let last = rows[..top].iter().rposition(|r| !r.trim().is_empty()).expect("visible work");
            (top, top - last - 1)
        };
        ui.user_cell("Check the rows again.");
        let base = geometry(&painted(&mut ui, &mut screen));
        let ids = BlockIdGen::default();
        says(&mut ui, &ids, "Reading the outputs.");
        assert_eq!(geometry(&painted(&mut ui, &mut screen)), base);
        for id in ["output-one", "output-two"] {
            let handle = runtime::live_output::register(Some(id));
            ui.block(tool_call(&ids, id, "bash", &json!({ "command": "cargo test" })));
            assert_eq!(geometry(&painted(&mut ui, &mut screen)), base, "call start");
            for line in ["a\n", "b\n", "c\n", "d\n", "e\n"] {
                handle.writer().append_stdout(line.as_bytes());
                assert_eq!(geometry(&painted(&mut ui, &mut screen)), base, "live output {line}");
            }
            drop(handle);
            ui.block(RenderBlock::ToolResult { id: ids.next(), tool_call_id: ToolCallId(id.into()), is_error: false,
                body: ToolResultBody::Text { content: "a\nb\nc\nd\ne\n".into(), truncated: false } });
            assert_eq!(geometry(&painted(&mut ui, &mut screen)), base, "command completed");
        }
        let answer = ids.next();
        for (text, done) in [("All", false), (" checked.", false), ("", true)] {
            ui.block(RenderBlock::TextDelta { id: answer, text: text.into(), done });
            assert_eq!(geometry(&painted(&mut ui, &mut screen)), base, "answer fragment {text:?}");
        }
        ui.status = None;
        ui.history(&[Line::empty(), ui.turn_summary(5, super::TurnEndKind::Completed, &[])]);
        assert_eq!(geometry(&painted(&mut ui, &mut screen)), base, "turn ended");
    }

    #[test]
    fn turns_preambles_and_answer_stay_at_their_first_visible_row() {
        let module = module_path!().split_once("::").map_or(module_path!(), |(_, path)| path);
        if !super::super::style::in_fresh_run(&format!("{module}::turns_preambles_and_answer_stay_at_their_first_visible_row")) {
            return;
        }
        super::super::style::init(&crate::preferences::Preferences::default());
        for (cols, rows) in [(80, 24), (100, 30), (140, 40)] {
            let frames = leap_year_turn_frames(cols, rows, true, "All checks passed.");
            for prefix in ["I will", "February", "All chec"] {
                let marked = format!("{}{prefix}", super::super::style::glyphs().answer);
                let (first, row) = rows_of(&frames, &marked)[0];
                for (offset, frame) in frames[first..].iter().enumerate() {
                    let copies = frame.iter().filter(|line| line.trim_start().starts_with(&marked)).count();
                    assert!(copies == 1 && frame[row - 1].trim_start().starts_with(&marked),
                        "{cols}×{rows} frame {}: {prefix:?} first drawn on row {row} in frame {first}\n{frame:#?}", first + offset);
                }
            }
        }
    }

    /// An answer that fits in the pane keeps its first row from the first
    /// streamed fragment through the final frame, both under a band and on a plain terminal.
    #[test]
    fn the_answers_first_sentence_stands_where_it_is_first_drawn_until_the_turn_ends() {
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        if !super::super::style::in_fresh_run(&format!(
            "{module}::the_answers_first_sentence_stands_where_it_is_first_drawn_until_the_turn_ends"
        )) {
            return;
        }
        super::super::style::init(&crate::preferences::Preferences::default());
        let answer = (1..=6).map(|n| format!("{n}. Case {n} holds at the month's end.\n")).collect::<Vec<_>>().concat();
        for (cols, rows, banded) in [(100u16, 30u16, false), (100, 30, true), (80, 24, false), (80, 24, true), (120, 40, false), (120, 40, true)] {
            let frames = leap_year_turn_frames(cols, rows, banded, &answer);
            let last = frames.len() - 1;
            let pane = format!("{cols}×{rows}{}", if banded { " under the band" } else { "" });
            let said = rows_of(&frames, "Make the month counts");
            assert!(
                said.len() == frames.len() && said.iter().all(|(_, row)| *row == said[0].1),
                "{pane}: the screen scrolled, the person's words stood on {said:?}: {:#?}",
                frames[last]
            );
            let sentence = rows_of(&frames, "1. Case");
            let (first, row) = *sentence.first().unwrap_or_else(|| panic!("{pane}: the answer is drawn: {:#?}", frames[last]));
            let moved: Vec<(usize, usize)> = sentence.iter().copied().filter(|(_, at)| *at != row).collect();
            assert!(
                moved.is_empty() && sentence.len() == last - first + 1,
                "{pane}: the answer's first sentence was drawn on row {row} in frame {first}, and stood on (frame, row) \
                 {moved:?} by the turn's end in frame {last}: {:#?}\n{:#?}",
                frames[first],
                frames[last]
            );
            let preamble = rows_of(&frames, "February always");
            let (first, row) = *preamble.first().unwrap_or_else(|| panic!("{pane}: the preamble is drawn: {:#?}", frames[last]));
            let moved: Vec<(usize, usize)> = preamble.iter().copied().filter(|(_, at)| *at != row).collect();
            assert!(
                moved.is_empty(),
                "{pane}: the preamble after the steps was drawn on row {row} in frame {first} and moved to (frame, row) {moved:?}: {:#?}",
                frames[first]
            );
        }
    }

    #[test]
    fn work_and_text_interleave_in_place_until_the_pane_scrolls() {
        use runtime::message_stream::types::ToolResultBody;
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        if !super::super::style::in_fresh_run(&format!("{module}::work_and_text_interleave_in_place_until_the_pane_scrolls")) {
            return;
        }
        super::super::style::init(&crate::preferences::Preferences::default());
        let text = |content: &str| ToolResultBody::Text { content: content.to_string(), truncated: false };
        let lines = |word: &str, count: usize| -> String { (1..=count).map(|n| format!("{n}. {word} {n} holds at the month's end.\n")).collect::<Vec<_>>().concat() };
        // The second call goes under the last line of the intermediate explanation.
        let frames = turn_frames(100, 30, false, "Check the dates twice.", vec![
            Event::Step("toolu_read", "read_file", json!({ "path": "dates.py" }), text("def days(month, year):\n")),
            Event::Says(lines("First", 6)),
            Event::Step("toolu_run", "bash", json!({ "command": "python3 test_dates.py" }), text("OK\n")),
            Event::Says(lines("Second", 3)),
        ]);
        let last = frames.len() - 1;
        let last_paragraph = rows_of(&frames, "6. First 6 holds");
        let command = rows_of(&frames, "Run(python3 test_dates.py)");
        let (index, row) = command[0];
        assert!(last_paragraph.contains(&(index, row - 1)), "the command is under its preamble: {:#?}", frames[index]);
        let second = rows_of(&frames, "1. Second");
        let (first, row) = second[0];
        assert!(
            second.iter().all(|(_, at)| *at == row) && second.len() == last - first + 1,
            "the second answer's first sentence was drawn on row {row} and stood on {second:?}: {:#?}",
            frames[last]
        );
        let ordered = ["Read(dates.py)", "1. First 1 holds", "Run(python3 test_dates.py)", "1. Second"];
        let positions: Vec<_> = ordered.iter().map(|s| frames[last].iter().position(|row| row.contains(s)).expect("recorded")).collect();
        assert!(positions.windows(2).all(|p| p[0] < p[1]), "{:#?}", frames[last]);

        // A turn that only thinks first folds nothing.
        let frames = turn_frames(100, 30, false, "Say when February has 29 days.", vec![
            Event::Thinks("**Weighing the leap years**\n\nEvery fourth year, less the centuries.".to_string()),
            Event::Says(lines("Case", 6)),
        ]);
        let last = frames.len() - 1;
        let sentence = rows_of(&frames, "1. Case");
        let (first, row) = sentence[0];
        assert!(
            sentence.iter().all(|(_, at)| *at == row) && sentence.len() == last - first + 1,
            "the answer after the thinking was drawn on row {row} and stood on {sentence:?}: {:#?}",
            frames[last]
        );
        assert!(!frames.iter().flatten().any(|shown| shown.contains("Worked")), "{:#?}", frames[last]);

        // An answer longer than the pane, after the person's turn's steps.
        let frames = leap_year_turn_frames(80, 24, false, &lines("Case", 30));
        let last = frames.len() - 1;
        // Its own words: "11. Case …" holds "1. Case" too.
        let sentence = rows_of(&frames, "1. Case 1 holds");
        let (first, row) = sentence[0];
        assert!(sentence.iter().all(|(_, at)| *at == row) && sentence.len() == last - first + 1);
        let pane_height = 24;
        assert!(frames[last].len() - pane_height >= row, "the first line actually reached scrollback");
        let physical: Vec<_> = sentence.iter().filter_map(|(at, logical)| {
            logical.checked_sub(frames[*at].len() - pane_height).filter(|screen_row| *screen_row > 0)
        }).collect();
        assert!(physical.windows(2).any(|p| p[1] < p[0]));
        assert!(physical.windows(2).all(|p| p[0] == p[1] || p[0] == p[1] + 1));
    }

    /// An answer's line shows in the live rows from its first word, and its
    /// newline moves it into the transcript without a frame in which a row
    /// of it is missing or stands twice — a short line and one that wraps
    /// over ten rows. The live rows of an answer already in the transcript
    /// open with no gap row, so the line lands on the rows it stood on.
    #[test]
    fn an_answers_unfinished_line_stands_live_and_lands_once() {
        /// One frame: the stream's due rows go to the transcript, and what
        /// the screen then shows is the transcript and the live rows.
        fn frame(ui: &mut super::Ui) -> Vec<String> {
            ui.commit_stream();
            let mut rows = history(ui);
            rows.extend(ui.active_cell(80).0.iter().map(Line::plain));
            rows
        }
        fn times(rows: &[String], word: &str) -> usize {
            rows.iter().map(|row| row.matches(word).count()).sum()
        }

        for words in [8usize, 200] {
            let mut ui = test_ui();
            ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
            let ids = BlockIdGen::default();
            let id = ids.next();
            let say = |ui: &mut super::Ui, text: String| ui.block(RenderBlock::TextDelta { id, text, done: false });

            // A first line, finished: it is in the transcript.
            say(&mut ui, "The first line.\n".to_string());
            let rows = frame(&mut ui);
            assert_eq!(times(&rows, "The first line."), 1, "{rows:#?}");

            // The second line arrives a word at a time.
            let mut shown = Vec::new();
            for n in 0..words {
                say(&mut ui, format!("w{n:03} "));
                shown = frame(&mut ui);
                assert_eq!(times(&shown, &format!("w{n:03}")), 1, "word {n} of {words}: {shown:#?}");
            }
            assert_eq!(times(&history(&ui), "w000"), 0, "nothing of the line is in the transcript yet");
            assert!(!ui.work_opens_dense(true), "the transcript's last cell is no band and no tool cell");
            assert!(ui.tail_continues_its_answer(true), "the live rows are the answer's next rows: no gap row");

            // The newline: every word once, in the frame before any tick and
            // in the frame after, and the rows are the rows that stood.
            say(&mut ui, "\n".to_string());
            let before_tick: Vec<String> =
                history(&ui).into_iter().chain(ui.active_cell(80).0.iter().map(Line::plain)).collect();
            let landed = frame(&mut ui);
            for rows in [&before_tick, &landed] {
                for n in 0..words {
                    assert_eq!(times(rows, &format!("w{n:03}")), 1, "word {n} of {words}: {rows:#?}");
                }
            }
            assert_eq!(landed, shown, "{words} words: the newline moved a row");
            assert_eq!(times(&history(&ui), &format!("w{:03}", words - 1)), 1, "the line is in the transcript");
        }
    }

    #[test]
    fn a_series_of_reads_increments_one_row_under_the_preamble() {
        use runtime::message_stream::types::ToolResultBody;
        let read = |ui: &mut super::Ui, ids: &BlockIdGen, n: usize| {
            let call = format!("toolu_read_{n}");
            ui.block(tool_call(ids, &call, "read_file", &json!({ "path": format!("src/f{n}.rs") })));
            ui.block(RenderBlock::ToolResult {
                id: ids.next(),
                tool_call_id: ToolCallId(call),
                is_error: false,
                body: ToolResultBody::Text { content: "fn main() {}\n".to_string(), truncated: false },
            });
        };
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
        let ids = BlockIdGen::default();
        says(&mut ui, &ids, "I will read the sources.");
        for n in 0..6 {
            read(&mut ui, &ids, n);
            let open = ui.active_cell(80).0;
            assert_eq!(open.len(), 1);
            if n > 0 { assert!(open[0].plain().contains(&format!("Read {} files", n + 1))); }
        }
        let before = work_screen(&ui, 80);
        ui.retire_tool_cell();
        assert_eq!(history(&ui), before, "handoff preserves every row");
        assert!(ui.status.unwrap().line(80).plain().contains("6 steps"));
    }

    #[test]
    fn a_finished_command_enters_history_on_its_original_row() {
        use runtime::message_stream::types::ToolResultBody;
        let result = |ids: &BlockIdGen, call: &str, content: &str| RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId(call.to_string()),
            is_error: false,
            body: ToolResultBody::Text { content: content.to_string(), truncated: false },
        };
        let run = |ids: &BlockIdGen, call: &str, command: &str| tool_call(ids, call, "bash", &json!({ "command": command }));

        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
        let ids = BlockIdGen::default();
        ui.block(run(&ids, "toolu_one", "cargo build"));
        assert!(ui.tool_cell.is_some(), "the running command has the live cell");
        ui.block(result(&ids, "toolu_one", "built\n"));
        assert!(ui.tool_cell.is_none(), "a finished command leaves the live cell at once");
        assert_eq!(ui.turn_tally.calls, 1);

        ui.block(run(&ids, "toolu_two", "cargo test parser"));
        let live = work_screen(&ui, 80);
        assert_eq!(live.iter().filter(|row| row.contains("cargo build")).count(), 1);
        assert!(live.iter().any(|row| row.contains("cargo test parser")));
        ui.block(result(&ids, "toolu_two", "test result: ok\n"));
        assert!(ui.tool_cell.is_none());
        assert_eq!(ui.turn_tally.calls, 2);
        assert_eq!(history(&ui).iter().filter(|row| row.contains("cargo ")).count(), 2);

        // The full view keeps a finished group open for the next command.
        let mut full = test_ui();
        full.block(run(&ids, "toolu_three", "cargo build"));
        full.block(result(&ids, "toolu_three", "built\n"));
        assert!(full.tool_cell.is_some(), "the full view's group waits for the next command");
    }

    /// The full view commits a row a step, as it always did.
    #[test]
    fn the_full_view_commits_a_row_a_step() {
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        read_then_run(&mut ui, &ids);
        says(&mut ui, &ids, "Fixed.");
        let said = history(&ui);
        assert!(said.iter().any(|row| row.contains("Read") && row.contains("src/parser.rs")), "{said:#?}");
        assert!(said.iter().any(|row| row.contains("Fixed.")), "{said:#?}");
        assert!(!said.iter().any(|row| row.contains("Worked")), "{said:#?}");
    }

    /// A redraw of the conversation (`ctrl+o`) says again the row each turn
    /// ended on; a turn that was rewound takes its row with it.
    #[test]
    fn a_redraw_says_again_the_row_a_turn_ended_on() {
        use super::{EndRow, ReplayCut, TurnEndKind, TurnTally};
        use core_types::session::{ContentBlock, ConversationMessage};

        let mut ui = test_ui();
        ui.painter.resize(120, 24);
        let text = |words: &str| ConversationMessage::assistant(vec![ContentBlock::Text { text: words.into() }]);
        let mut messages = vec![ConversationMessage::user_text("first"), text("one")];
        let first = ReplayCut::at_end(&messages).expect("a turn ended");
        messages.extend([ConversationMessage::user_text("second"), text("two")]);
        let second = ReplayCut::at_end(&messages).expect("a turn ended");
        let row = |cut, elapsed_seconds| EndRow {
            cut,
            ended: ended_at_epoch(TurnEndKind::Completed, elapsed_seconds),
            agent_count: 0,
            tally: TurnTally { calls: 7, added: 1, removed: 1, ..TurnTally::default() },
            checks: vec!["cargo test parser".to_string()],
            actions: true,
        };
        ui.keep_end_row(row(first, 8));
        ui.keep_end_row(row(second, 9));
        ui.redraw_end_row(1);
        let said = history(&ui);
        let last = said.last().expect("the row was said");
        assert!(last.contains("9s") && last.contains("7 steps") && last.contains("/rewind"), "{said:#?}");

        // A turn ending where a kept one did has taken its place, and a turn
        // ending before it means the later one was rewound.
        ui.keep_end_row(row(second, 3));
        assert_eq!(ui.end_rows.iter().map(|kept| kept.ended.elapsed_seconds).collect::<Vec<_>>(), [8, 3]);
        ui.keep_end_row(row(first, 1));
        assert_eq!(ui.end_rows.iter().map(|kept| kept.ended.elapsed_seconds).collect::<Vec<_>>(), [1]);
        // A place nothing is kept for says nothing.
        let rows = history(&ui).len();
        ui.redraw_end_row(4);
        assert_eq!(history(&ui).len(), rows);
        // Another conversation starts with none.
        ui.reset_conversation();
        assert!(ui.end_rows.is_empty());
    }

    /// Two questions in turn (t-95970 C6, t-174220): a tab each and the
    /// focused option's preview, an answer that moves on, a multi-select
    /// second question whose boxes are its answer, the `Submit` tab before
    /// anything is sent, then one row per question — and no call cell
    /// repeating the input as JSON.
    #[test]
    fn two_questions_go_in_turn_and_the_submit_tab_sends_every_answer() {
        use crossterm::event::KeyCode;
        use runtime::message_stream::{QuestionMove, QuestionOption, ToolResultBody};

        let (mut ui, _captured) = hooked_ui();
        let ids = BlockIdGen::default();
        arrive(
            &mut ui,
            tool_call(&ids, "toolu_ask", "AskUserQuestion", &json!({ "questions": [
                { "question": "Which store?", "header": "Cache", "options": [{ "label": "Redis", "description": "shared" }, { "label": "Memory", "description": "local" }] },
                { "question": "Which checks?", "header": "Checks", "options": [{ "label": "Unit", "description": "fast" }, { "label": "e2e", "description": "slow" }], "multiSelect": true }
            ]})),
        );
        let redis = QuestionOption {
            label: "Redis".to_string(),
            description: Some("shared".to_string()),
            preview: Some("cache:\n  store: redis".to_string()),
        };
        let questions = ["Which store?", "Which checks?"];
        let (first, mut first_answer, mut first_move) =
            step_prompt(&ids, 0, unanswered(&questions), "Which store?", vec![redis, QuestionOption::plain("Memory")], false);
        arrive(&mut ui, first);
        let shown = screen(&ui);
        assert_eq!(shown[2].trim_end(), "  Cache   Checks   Submit", "no count over the tabs: {shown:#?}");
        assert!(shown.iter().any(|row| row.trim_end() == "  │   store: redis"), "the focused option's preview: {shown:#?}");
        assert!(shown.iter().any(|row| row.contains("←/→ to switch")), "{shown:#?}");
        key(&mut ui, KeyCode::Char('1'));
        assert_eq!(
            first_move.try_recv().expect("the first answer moved on"),
            QuestionMove { answer: Some(vec!["Redis".to_string()]), draft: String::new(), to: Some(1) }
        );
        assert!(first_answer.try_recv().is_err(), "a move, not an answer");
        assert!(!history(&ui).iter().any(|row| row.contains("Questions")), "no rows before the call is sent");

        let (second, _second_answer, mut second_move) = step_prompt(
            &ids,
            1,
            vec![("Which store?".to_string(), Some(vec!["Redis".to_string()])), ("Which checks?".to_string(), None)],
            "Which checks?",
            vec![QuestionOption::plain("Unit"), QuestionOption::plain("e2e")],
            true,
        );
        arrive(&mut ui, second);
        assert_eq!(screen(&ui)[2].trim_end(), "  Cache ✔   Checks   Submit");
        key(&mut ui, KeyCode::Char(' '));
        assert_eq!(screen(&ui)[2].trim_end(), "  Cache ✔   Checks ✔   Submit", "a box checked is an answer");
        key(&mut ui, KeyCode::Down);
        key(&mut ui, KeyCode::Enter);
        assert!(screen(&ui).iter().any(|row| row.contains("[x] e2e")), "Enter checks a box, as Claude Code does");
        key(&mut ui, KeyCode::Down);
        key(&mut ui, KeyCode::Down);
        assert!(ui.parked_question().is_some_and(super::view::Question::is_next_selected));
        key(&mut ui, KeyCode::Enter);
        let gathered = screen(&ui);
        assert!(gathered.iter().any(|row| row.trim_end() == "  Cache:   Redis"), "{gathered:#?}");
        assert!(gathered.iter().any(|row| row.trim_end() == "  Checks:  Unit, e2e"), "{gathered:#?}");
        assert!(gathered.iter().any(|row| row.trim_end() == "› 1. Submit answers"), "{gathered:#?}");
        assert!(gathered.iter().any(|row| row.trim_end() == "  2. Cancel"), "{gathered:#?}");
        assert!(second_move.try_recv().is_err(), "nothing is sent before Enter on the Submit tab");
        key(&mut ui, KeyCode::Enter);
        assert_eq!(
            second_move.try_recv().expect("sent"),
            QuestionMove { answer: Some(vec!["Unit".to_string(), "e2e".to_string()]), draft: String::new(), to: None }
        );
        assert!(ui.parked.is_none());

        arrive(
            &mut ui,
            RenderBlock::ToolResult {
                id: ids.next(),
                tool_call_id: ToolCallId("toolu_ask".to_string()),
                is_error: false,
                body: ToolResultBody::Text { content: "{\"status\": \"answered\"}".to_string(), truncated: false },
            },
        );
        ui.flush_tool_cell();
        let rows = history(&ui);
        assert!(rows.iter().any(|row| row == "• Questions 2/2 answered"), "{rows:#?}");
        assert!(rows.iter().any(|row| row == "  · Cache → Redis"), "{rows:#?}");
        assert!(rows.iter().any(|row| row == "  · Checks → Unit, e2e"), "{rows:#?}");
        assert!(!rows.iter().any(|row| row.contains("AskUserQuestion")), "no call cell: {rows:#?}");
    }

    /// Back to the first question (t-174220 명세 T3): its answer stands
    /// checked under the cursor, the later answer keeps its tab's check,
    /// and ← on the first stays.
    #[test]
    fn back_on_a_question_its_answer_stands_chosen() {
        use crossterm::event::KeyCode;
        use runtime::message_stream::{QuestionMove, QuestionOption};

        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        let (second, _, mut second_move) = step_prompt(
            &ids,
            1,
            vec![("Which store?".to_string(), Some(vec!["Memory".to_string()])), ("Which checks?".to_string(), Some(vec!["e2e".to_string()]))],
            "Which checks?",
            vec![QuestionOption::plain("Unit"), QuestionOption::plain("e2e")],
            false,
        );
        ui.block(second);
        key(&mut ui, KeyCode::Left);
        assert_eq!(
            second_move.try_recv().expect("moved back"),
            QuestionMove { answer: Some(vec!["e2e".to_string()]), draft: String::new(), to: Some(0) }
        );
        let (first, _, mut first_move) = step_prompt(
            &ids,
            0,
            vec![("Which store?".to_string(), Some(vec!["Memory".to_string()])), ("Which checks?".to_string(), Some(vec!["e2e".to_string()]))],
            "Which store?",
            vec![QuestionOption::plain("Redis"), QuestionOption::plain("Memory")],
            false,
        );
        ui.block(first);
        let shown = screen(&ui);
        assert_eq!(shown[2].trim_end(), "  Cache ✔   Checks ✔   Submit", "{shown:#?}");
        assert!(shown.iter().any(|row| row.trim_end() == "› 2. Memory ✔"), "{shown:#?}");
        key(&mut ui, KeyCode::Left);
        key(&mut ui, KeyCode::BackTab);
        assert!(first_move.try_recv().is_err(), "the first question is an end");
        key(&mut ui, KeyCode::Char('1'));
        assert_eq!(
            first_move.try_recv().expect("changed"),
            QuestionMove { answer: Some(vec!["Redis".to_string()]), draft: String::new(), to: Some(1) }
        );
    }

    /// A free-form first answer, then Esc on the second: the call is
    /// interrupted and the scrollback says which questions went unanswered.
    #[test]
    fn esc_on_a_later_question_interrupts_the_call_and_keeps_the_answered_rows() {
        use crossterm::event::KeyCode;

        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        let questions = ["Which store?", "Which checks?"];
        let (first, _, mut first_move) = step_prompt(&ids, 0, unanswered(&questions), "Which store?", Vec::new(), false);
        ui.block(first);
        ui.composer.insert_str("a file on disk");
        key(&mut ui, KeyCode::Enter);
        assert_eq!(first_move.try_recv().expect("typed answer").answer, Some(vec!["a file on disk".to_string()]));
        let (second, mut second_answer, mut second_move) = step_prompt(
            &ids,
            1,
            vec![("Which store?".to_string(), Some(vec!["a file on disk".to_string()])), ("Which checks?".to_string(), None)],
            "Which checks?",
            vec![runtime::message_stream::QuestionOption::plain("Unit"), runtime::message_stream::QuestionOption::plain("e2e")],
            false,
        );
        ui.block(second);
        key(&mut ui, KeyCode::Esc);
        assert!(second_answer.try_recv().is_err(), "the interrupted question sends nothing");
        assert!(second_move.try_recv().is_err(), "and moves nowhere");
        let rows = history(&ui);
        assert!(rows.iter().any(|row| row == "• Questions 1/2 answered (interrupted)"), "{rows:#?}");
        assert!(rows.iter().any(|row| row == "  · Cache → a file on disk"), "{rows:#?}");
        assert!(rows.iter().any(|row| row == "  · Checks (unanswered)"), "{rows:#?}");
    }

    /// The `Submit` tab's rows answer to their numbers as to Enter on them
    /// (I-209-zoq-1): `1` sends the answers, `2` declines the call.
    #[test]
    fn the_submit_tabs_rows_answer_to_their_numbers() {
        use crossterm::event::KeyCode;
        use runtime::message_stream::{QuestionMove, QuestionOption};

        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        let answered = || vec![("Which store?".to_string(), Some(vec!["Redis".to_string()])), ("Which checks?".to_string(), None)];
        let options = || vec![QuestionOption::plain("Unit"), QuestionOption::plain("e2e")];
        let (sent, _sent_answer, mut sent_move) = step_prompt(&ids, 1, answered(), "Which checks?", options(), false);
        ui.block(sent);
        key(&mut ui, KeyCode::Char('2'));
        assert!(ui.parked_question().is_some_and(super::view::Question::is_review), "the Submit tab");
        key(&mut ui, KeyCode::Char('1'));
        assert_eq!(
            sent_move.try_recv().expect("1 sends the answers"),
            QuestionMove { answer: Some(vec!["e2e".to_string()]), draft: String::new(), to: None }
        );
        assert!(ui.parked.is_none());

        let (declined, mut declined_answer, mut declined_move) =
            step_prompt(&ids, 1, answered(), "Which checks?", options(), false);
        ui.block(declined);
        key(&mut ui, KeyCode::Char('1'));
        assert!(ui.parked_question().is_some_and(super::view::Question::is_review), "the Submit tab");
        key(&mut ui, KeyCode::Char('2'));
        assert!(ui.parked.is_none(), "2 ends the call");
        assert!(declined_move.try_recv().is_err(), "and sends nothing");
        assert!(declined_answer.try_recv().is_err());
        let rows = history(&ui);
        assert!(rows.iter().any(|row| row == "• Questions 2/2 answered (interrupted)"), "{rows:#?}");
    }

    /// A multi-select question come back to, its box turned off, then Esc:
    /// the scrollback keeps the question as it stood — unanswered — not the
    /// answer it was asked with (I-209-zoq-2).
    #[test]
    fn esc_after_a_box_turned_off_keeps_the_answer_as_it_stands() {
        use crossterm::event::KeyCode;
        use runtime::message_stream::QuestionOption;

        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        let (second, _second_answer, _second_move) = step_prompt(
            &ids,
            1,
            vec![("Which store?".to_string(), Some(vec!["Redis".to_string()])), ("Which checks?".to_string(), Some(vec!["Unit".to_string()]))],
            "Which checks?",
            vec![QuestionOption::plain("Unit"), QuestionOption::plain("e2e")],
            true,
        );
        ui.block(second);
        assert!(screen(&ui).iter().any(|row| row.contains("[x] Unit")), "{:#?}", screen(&ui));
        key(&mut ui, KeyCode::Char(' '));
        key(&mut ui, KeyCode::Esc);
        let rows = history(&ui);
        assert!(rows.iter().any(|row| row == "  · Checks (unanswered)"), "{rows:#?}");
        assert!(!rows.iter().any(|row| row.contains("Checks → Unit")), "{rows:#?}");
    }

    /// A single-select question answered in its own words, come back to and
    /// answered with an option: the words are no longer its answer, so the
    /// row lets them go — they do not ride the move, nor reach the composer
    /// on a later Esc (I-209-zoq-2).
    #[test]
    fn an_option_chosen_over_an_own_answer_lets_its_words_go() {
        use crossterm::event::KeyCode;
        use runtime::message_stream::{QuestionMove, QuestionOption};

        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        let (first, _first_answer, mut first_move) = step_prompt(
            &ids,
            0,
            vec![("Which store?".to_string(), Some(vec!["Valkey".to_string()])), ("Which checks?".to_string(), None)],
            "Which store?",
            vec![QuestionOption::plain("Redis"), QuestionOption::plain("Memory")],
            false,
        );
        ui.block(first);
        assert!(screen(&ui).iter().any(|row| row.contains("3. Valkey ✔")), "{:#?}", screen(&ui));
        key(&mut ui, KeyCode::Char('1'));
        assert_eq!(
            first_move.try_recv().expect("answered with Redis"),
            QuestionMove { answer: Some(vec!["Redis".to_string()]), draft: String::new(), to: Some(1) }
        );
    }

    #[test]
    fn a_finished_sibling_does_not_reannounce_the_tool_still_running() {
        use runtime::message_stream::types::ToolResultBody;

        let (mut ui, captured) = hooked_ui();
        let ids = BlockIdGen::default();
        arrive(
            &mut ui,
            tool_call(&ids, "toolu_read", "Read", &json!({ "file_path": "src/lib.rs" })),
        );
        arrive(
            &mut ui,
            tool_call(&ids, "toolu_bash", "Bash", &json!({ "command": "cargo test" })),
        );
        tick(&mut ui, 2);
        // The younger sibling finishes and the Working line falls back to the
        // Read — the same call it announced at second zero, not a new start.
        arrive(
            &mut ui,
            RenderBlock::ToolResult {
                id: ids.next(),
                tool_call_id: ToolCallId("toolu_bash".to_string()),
                is_error: false,
                body: ToolResultBody::Text {
                    content: "ok".to_string(),
                    truncated: false,
                },
            },
        );
        tick(&mut ui, 3);

        assert_eq!(
            hook_events(&captured),
            [
                ev("PreToolUse", "Read"),
                ev("PreToolUse", "Bash"),
                ev("PostToolUse", "Bash"),
            ]
        );
        let card = published_card(&ui).expect("channel fact");
        assert_eq!(card.verb, "read");
        assert_eq!(card.elapsed_secs, 3);
    }

    #[test]
    fn the_hook_stream_grows_with_tool_starts_not_with_seconds() {
        use runtime::message_stream::types::ToolResultBody;

        let (mut ui, captured) = hooked_ui();
        let ids = BlockIdGen::default();
        arrive(
            &mut ui,
            tool_call(&ids, "toolu_1", "Read", &json!({ "file_path": "src/lib.rs" })),
        );
        for second in 1..=120 {
            tick(&mut ui, second);
        }
        assert_eq!(hook_events(&captured), [ev("PreToolUse", "Read")]);
        assert_eq!(published_card(&ui).map(|card| card.elapsed_secs), Some(120));

        arrive(
            &mut ui,
            RenderBlock::ToolResult {
                id: ids.next(),
                tool_call_id: ToolCallId("toolu_1".to_string()),
                is_error: false,
                body: ToolResultBody::Text {
                    content: "pub mod tui;".to_string(),
                    truncated: false,
                },
            },
        );
        assert_eq!(
            hook_events(&captured),
            [ev("PreToolUse", "Read"), ev("PostToolUse", "Read")]
        );

        // The turn ends: the channel fact clears, and nothing is hooked for it.
        ui.status = None;
        ui.publish_working_activity(None);
        assert!(published_card(&ui).is_none());
        assert_eq!(hook_events(&captured).len(), 2);
    }

    #[tokio::test]
    // 채널 하나를 세워 로스터 변화를 끝까지 따라가는 한 편이라, 쪼개면 어느
    // 스냅샷이 어느 변화 뒤에 온 것인지 읽을 수 없다.
    #[allow(clippy::too_many_lines)]
    async fn tui_channel_emits_subagents_when_the_session_roster_changes() {
        use std::time::Duration;

        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpStream;
        use tokio::sync::watch;

        use crate::ide::events::{EventsChannel, EventsConfig};
        use crate::session::subagent_progress::{
            RosterSnapshot, SubagentProgress, SubagentProgressWatcher,
        };

        let config = EventsConfig {
            bind: "127.0.0.1:0".to_string(),
            token: None,
            session_id: "tui-session".to_string(),
            addr_file: None,
            discovery_file: None,
        };
        let mut channel = EventsChannel::bind(&config).await.expect("bind TUI events channel");
        channel.serve(&config).expect("serve TUI events channel");
        let stream = TcpStream::connect(channel.local_addr())
            .await
            .expect("connect subscriber");
        let (read, mut write) = stream.into_split();
        write
            .write_all(
                br#"{"jsonrpc":"2.0","id":1,"method":"session.subscribe","params":{"id":"tui-session"}}
"#,
            )
            .await
            .expect("subscribe");
        let mut lines = BufReader::new(read).lines();
        let response = lines
            .next_line()
            .await
            .expect("read subscribe response")
            .expect("subscribe response");
        assert_eq!(
            serde_json::from_str::<Value>(&response)
                .expect("JSON-RPC response")
                .get("id"),
            Some(&json!(1)),
        );

        let (updates, receiver) = watch::channel(RosterSnapshot::default());
        let relay = events::start_subagent_frame_relay_with_watcher(
            Some(&channel),
            SubagentProgressWatcher::from_receiver(receiver),
            None,
        )
        .expect("TUI channel relay");
        updates
            .send(RosterSnapshot { generation: 0, agents: vec![SubagentProgress {
                agent_id: "agent-17".to_string(),
                tool_call_id: None,
                label: "verify TUI channel".to_string(),
                model: Some("gpt-5.6-sol".to_string()),
                effort: None,
                activity: "working".to_string(),
                recent_tools: Vec::new(),
                tool_calls: 0,
                output_tail: String::new(),
                started_epoch: 123,
                elapsed: Duration::from_secs(7),
                no_new_output_for: None,
                transcript_path: None,
                pane: None,
                last_receipt: None,
                in_tool: false,
                report: None,
                ledger: false,
                ledger_stop: None,
                sidekick: false,
            }]})
            .expect("roster change");

        let frame = tokio::time::timeout(Duration::from_secs(1), lines.next_line())
            .await
            .expect("subagents frame timeout")
            .expect("read subagents frame")
            .expect("subagents frame");
        assert_eq!(
            serde_json::from_str::<Value>(&frame).expect("subagents JSON"),
            json!({
                "type": "subagents",
                // The channel's own frame counter (t-2511 §3); the hand-fed
                // watcher has no registry, so no registry/generation marks.
                "seq": 1,
                "running": [{
                    "id": "agent-17",
                    "label": "verify TUI channel",
                    "model": "gpt-5.6-sol",
                    "activity": "working",
                    "tool_calls": 0,
                    "started_epoch": 123,
                    "transcript": null,
                    "pane": null,
                }],
            }),
        );

        drop(relay);
        let cleared = tokio::time::timeout(Duration::from_secs(1), lines.next_line())
            .await
            .expect("cleared roster timeout")
            .expect("read cleared roster")
            .expect("cleared roster");
        assert_eq!(
            serde_json::from_str::<Value>(&cleared).expect("cleared roster JSON"),
            json!({"type": "subagents", "running": [], "seq": 2}),
            "ending or replacing a TUI session must retire its old child rows",
        );
        tokio::time::timeout(Duration::from_secs(1), async {
            while !updates.is_closed() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("dropping the TUI session relay stops its watcher");
    }

    fn todo_input() -> Value {
        json!({
            "todos": [
                {
                    "content": "Wire it",
                    "activeForm": "Wiring it",
                    "status": "in_progress"
                },
                {
                    "content": "Verify it",
                    "activeForm": "Verifying it",
                    "status": "pending"
                }
            ]
        })
    }

    fn todo_result() -> String {
        json!({
            "oldTodos": [],
            "newTodos": todo_input()["todos"].clone(),
            "verificationNudgeNeeded": null
        })
        .to_string()
    }

    fn announce_todo(ui: &mut super::Ui, ids: &BlockIdGen, id: &str, wrapped: bool) {
        let (name, input) = if wrapped {
            (
                "CapabilityInvoke",
                json!({ "name": "TodoWrite", "input": todo_input() }),
            )
        } else {
            ("TodoWrite", todo_input())
        };
        let preview = preview_tool_input(name, &input);
        let summary = preview_summary(&preview);
        ui.block(RenderBlock::ToolCall {
            id: ids.next(),
            tool_call_id: ToolCallId(id.to_string()),
            name: name.to_string(),
            summary,
            preview,
            input_print: None,
            status: ToolCallStatus::Running,
        });
    }

    fn reason_between_call_and_result(ui: &mut super::Ui, ids: &BlockIdGen) {
        let id = ids.next();
        ui.block(RenderBlock::Reasoning {
            id,
            text: "**Checking the plan**".to_string(),
            signature: None,
            done: false,
        });
        ui.block(RenderBlock::Reasoning {
            id,
            text: String::new(),
            signature: None,
            done: true,
        });
    }

    fn settle_todo(ui: &mut super::Ui, ids: &BlockIdGen, id: &str, result_name: &str) {
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId(id.to_string()),
            is_error: false,
            body: format_tool_result_from_raw(result_name, &todo_result(), false),
        });
    }

    fn finish_tool_frame(ui: &mut super::Ui) -> String {
        ui.close_segment();
        ui.flush_transcript_reasoning();
        ui.retire_tool_cell();
        // What a frame would do next: the lines handed over go to the painter.
        ui.flush_history();
        ui.painter.take_frame()
    }

    #[test]
    fn typing_while_an_option_is_focused_jumps_to_freeform_input() {
        use crossterm::event::{KeyCode, KeyEvent};
        use runtime::message_stream::{BlockId, QuestionOption, UserQuestionPrompt};

        let mut ui = test_ui();
        let (responder, _response) = tokio::sync::oneshot::channel();
        ui.park(super::PendingPrompt::Question(UserQuestionPrompt {
            id: BlockId(1),
            question: "Which auth method?".to_string(),
            header: None,
            options: vec![QuestionOption::plain("OAuth"), QuestionOption::plain("API key")],
            multi_select: false,
            step: None,
            moves: None,
            responder,
        }));

        ui.question_key(KeyEvent::from(KeyCode::Char('x')));

        let question = ui.parked_question().expect("question stays parked");
        assert_eq!(question.selected, question.rows.len() - 1);
        assert_eq!(ui.composer.text(), "x");
    }

    #[test]
    fn selecting_other_opens_the_inline_composer_without_submitting() {
        use crossterm::event::{KeyCode, KeyEvent};
        use runtime::message_stream::{BlockId, QuestionOption, UserQuestionPrompt};

        let mut ui = test_ui();
        let (responder, mut response) = tokio::sync::oneshot::channel();
        ui.park(super::PendingPrompt::Question(UserQuestionPrompt {
            id: BlockId(2),
            question: "Which auth method?".to_string(),
            header: None,
            options: vec![QuestionOption::plain("OAuth"), QuestionOption::plain("API key")],
            multi_select: false,
            step: None,
            moves: None,
            responder,
        }));

        ui.question_key(KeyEvent::from(KeyCode::Down));
        ui.question_key(KeyEvent::from(KeyCode::Down));
        ui.question_key(KeyEvent::from(KeyCode::Enter));

        assert!(
            ui.parked_question()
                .is_some_and(super::view::Question::is_other_input)
        );
        assert!(
            matches!(
                response.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            ),
            "opening Other must not answer the prompt"
        );
    }

    #[test]
    fn single_select_other_submission_round_trips_freeform_text() {
        use crossterm::event::{KeyCode, KeyEvent};
        use runtime::message_stream::{BlockId, QuestionOption, UserQuestionPrompt};

        let mut ui = test_ui();
        let (responder, mut response) = tokio::sync::oneshot::channel();
        ui.park(super::PendingPrompt::Question(UserQuestionPrompt {
            id: BlockId(3),
            question: "Which auth method?".to_string(),
            header: None,
            options: vec![QuestionOption::plain("OAuth"), QuestionOption::plain("API key")],
            multi_select: false,
            step: None,
            moves: None,
            responder,
        }));

        for _ in 0..2 {
            ui.question_key(KeyEvent::from(KeyCode::Down));
        }
        ui.question_key(KeyEvent::from(KeyCode::Enter));
        for ch in "device flow".chars() {
            ui.question_key(KeyEvent::from(KeyCode::Char(ch)));
        }
        ui.question_key(KeyEvent::from(KeyCode::Enter));

        assert_eq!(
            response.try_recv().expect("question answered"),
            vec!["device flow".to_string()]
        );
    }

    #[test]
    fn multi_select_submission_appends_typed_custom_answer() {
        use crossterm::event::{KeyCode, KeyEvent};
        use runtime::message_stream::{BlockId, QuestionOption, UserQuestionPrompt};

        let mut ui = test_ui();
        let (responder, mut response) = tokio::sync::oneshot::channel();
        ui.park(super::PendingPrompt::Question(UserQuestionPrompt {
            id: BlockId(4),
            question: "Which checks?".to_string(),
            header: None,
            options: vec![QuestionOption::plain("Unit"), QuestionOption::plain("Integration")],
            multi_select: true,
            step: None,
            moves: None,
            responder,
        }));

        ui.question_key(KeyEvent::from(KeyCode::Char(' ')));
        for ch in "manual probe".chars() {
            ui.question_key(KeyEvent::from(KeyCode::Char(ch)));
        }
        // Enter on the own-answer row goes on to the `Submit` row, and Enter
        // there sends (t-174220 명세 K8).
        ui.question_key(KeyEvent::from(KeyCode::Enter));
        assert!(response.try_recv().is_err(), "not sent from the own-answer row");
        ui.question_key(KeyEvent::from(KeyCode::Enter));

        assert_eq!(
            response.try_recv().expect("question answered"),
            vec!["Unit".to_string(), "manual probe".to_string()]
        );
    }

    /// 검수 4: what the person was typing when a question arrived is set
    /// aside — the own-answer input opens empty and the answer is only what
    /// was typed there — and it is back in the composer when the question is
    /// answered; declined, it comes back above the texts typed into it.
    #[test]
    fn text_typed_before_a_question_is_set_aside_until_the_question_ends() {
        use crossterm::event::{KeyCode, KeyEvent};
        use runtime::message_stream::{BlockId, QuestionOption, UserQuestionPrompt};

        let ask = |ui: &mut super::Ui, id: u64| {
            let (responder, response) = tokio::sync::oneshot::channel();
            ui.park(super::PendingPrompt::Question(UserQuestionPrompt {
                id: BlockId(id),
                question: "Which auth method?".to_string(),
                header: None,
                options: vec![QuestionOption::plain("OAuth"), QuestionOption::plain("API key")],
                multi_select: false,
                step: None,
                moves: None,
                responder,
            }));
            response
        };
        let mut ui = test_ui();
        ui.composer.insert_str("remember logs");
        let mut response = ask(&mut ui, 5);
        ui.parked_key(KeyEvent::from(KeyCode::Down));
        ui.parked_key(KeyEvent::from(KeyCode::Down));
        assert_eq!(ui.composer.text(), "", "the own-answer input opens empty");
        ui.parked_key(KeyEvent::from(KeyCode::Char('a')));
        ui.parked_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(response.try_recv().expect("question answered"), vec!["a".to_string()]);
        assert_eq!(ui.composer.text(), "remember logs", "the text set aside is back");

        let _response = ask(&mut ui, 6);
        ui.parked_key(KeyEvent::from(KeyCode::Char('x')));
        assert_eq!(ui.composer.text(), "x", "a letter on an option starts the own answer alone");
        ui.parked_key(KeyEvent::from(KeyCode::Esc));
        assert!(ui.parked.is_none(), "declined");
        assert_eq!(ui.composer.text(), "remember logs\nx");
    }

    /// 검수 3: a key held while a question moves waits, when the next question
    /// arrives, until it carries the window's prompt id — a key that moves on
    /// from it then takes it down in the window as well.
    #[test]
    fn a_key_held_during_a_move_waits_for_the_next_questions_prompt_id() {
        use crossterm::event::{KeyCode, KeyEvent};
        use runtime::message_stream::{QuestionMove, QuestionOption};

        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        let questions = ["Which store?", "Which checks?"];
        let options = || vec![QuestionOption::plain("Redis"), QuestionOption::plain("Memory")];
        let (first, _, _first_move) = step_prompt(&ids, 0, unanswered(&questions), "Which store?", options(), false);
        arrive(&mut ui, first);
        ui.tag_parked(Some(1));
        key(&mut ui, KeyCode::Char('1'));
        // What the turn's key road does with a key typed now (`turn_key`).
        ui.moving_keys.as_mut().expect("the answer moved on and holds keys").push(KeyEvent::from(KeyCode::Left));

        let answered = vec![("Which store?".to_string(), Some(vec!["Redis".to_string()])), ("Which checks?".to_string(), None)];
        let (second, _, mut second_move) = step_prompt(&ids, 1, answered, "Which checks?", options(), false);
        arrive(&mut ui, second);
        assert!(ui.parked_question().is_some(), "arrived without its id, the question has not read the held key");
        assert!(second_move.try_recv().is_err());
        ui.tag_parked(Some(2));
        assert_eq!(
            second_move.try_recv().expect("the held key moved back"),
            QuestionMove { answer: None, draft: String::new(), to: Some(0) }
        );
        assert!(ui.parked.is_none());
    }

    fn assert_one_plan_cell(frame: &str) {
        let plain = plain_frame(frame);
        assert_eq!(
            (
                frame.matches("\u{1b}[K• Updated Plan").count(),
                plain.matches("✓ TodoWrite").count() + plain.matches("✗ TodoWrite").count(),
            ),
            (1, 0),
            "one TodoWrite call must render exactly one plan cell: {frame:?}"
        );
    }

    fn tool(n: usize, body_bytes: usize) -> ReplayItem {
        ReplayItem::ToolCall {
            name: "bash".to_string(),
            input: format!("call {n}"),
            output: Some(format!("BODY_{n}_").repeat(body_bytes / 8)),
            is_error: false, outcome: None,
        }
    }

    #[test]
    fn direct_todowrite_survives_reasoning_before_its_result_as_one_plan_cell() {
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        announce_todo(&mut ui, &ids, "todo-direct", false);
        reason_between_call_and_result(&mut ui, &ids);
        settle_todo(&mut ui, &ids, "todo-direct", "TodoWrite");

        assert_one_plan_cell(&finish_tool_frame(&mut ui));
    }

    #[test]
    fn capability_invoke_todowrite_renders_the_inner_result_as_one_plan_cell() {
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        announce_todo(&mut ui, &ids, "todo-wrapped", true);
        reason_between_call_and_result(&mut ui, &ids);
        settle_todo(&mut ui, &ids, "todo-wrapped", "CapabilityInvoke");

        assert_one_plan_cell(&finish_tool_frame(&mut ui));
    }

    /// Plan submission left the wire in t-2903 (its seat went to `Agent`), so
    /// a strict provider reaches `ExitPlanModeV2` through `CapabilityInvoke`.
    /// The plan screen keys on the EFFECTIVE name: matched on the wire name it
    /// would fall back to the ordinary tool cell, and the human asked to
    /// approve the plan would see one JSON `message` line instead of the plan.
    #[test]
    fn a_plan_submitted_through_capability_invoke_still_gets_its_screen() {
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        for (call_id, name, input) in [
            (
                "plan-direct",
                "ExitPlanModeV2",
                json!({ "plan": "## Do the thing" }),
            ),
            (
                "plan-wrapped",
                "CapabilityInvoke",
                json!({ "name": "ExitPlanModeV2", "input": { "plan": "## Do the thing" } }),
            ),
        ] {
            let preview = preview_tool_input(name, &input);
            let summary = preview_summary(&preview);
            ui.block(RenderBlock::ToolCall {
                id: ids.next(),
                tool_call_id: ToolCallId(call_id.to_string()),
                name: name.to_string(),
                summary,
                preview,
                input_print: None,
                status: ToolCallStatus::Running,
            });
            let result = json!({
                "status": "ok",
                "plan": "## Do the thing",
                "summary": null,
                "planModeExited": false,
                "planPath": "/x/.zo/plans/p.md",
                "message": "plan saved"
            })
            .to_string();
            ui.block(RenderBlock::ToolResult {
                id: ids.next(),
                tool_call_id: ToolCallId(call_id.to_string()),
                is_error: false,
                body: format_tool_result_from_raw(name, &result, false),
            });
        }
        let frame = finish_tool_frame(&mut ui);
        assert_eq!(
            frame.matches("Proposed Plan").count(),
            2,
            "both the direct and the wrapped submission must take the plan screen: {frame:?}"
        );
    }

    #[test]
    fn a_late_duplicate_result_cannot_add_a_second_cell_for_the_same_todo_call() {
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        announce_todo(&mut ui, &ids, "todo-late", true);
        settle_todo(&mut ui, &ids, "todo-late", "CapabilityInvoke");
        reason_between_call_and_result(&mut ui, &ids);
        settle_todo(&mut ui, &ids, "todo-late", "TodoWrite");

        assert_one_plan_cell(&finish_tool_frame(&mut ui));
    }

    /// The transcript store is the one thing in a long run that nothing else
    /// bounds.
    ///
    /// The session's own messages are bounded by compaction and the painter's
    /// cache by the screen; this list grows with the number of tool calls and
    /// never shrank. Tool output reaches the UI already capped
    /// (`TruncationConfig`: bash 16 KiB, otherwise 30 KiB), which bounds one
    /// entry and not the list — 1,000 calls at 5 KiB is 5 MiB and it does not
    /// stop. Measured below against a 64 KiB budget so the arithmetic is
    /// legible; the real one is 4 MiB.
    #[test]
    fn the_transcript_store_stays_inside_its_budget() {
        const BUDGET: usize = 64 * 1024;
        let mut items = Vec::new();
        let mut bytes = 0;
        let mut cursor = 0;
        let unbounded: usize = (0..400).map(|n| transcript::item_bytes(&tool(n, 4096))).sum();

        for n in 0..400 {
            record_transcript_item(&mut items, &mut bytes, &mut cursor, tool(n, 4096), BUDGET);
            assert!(
                bytes <= BUDGET.max(transcript::item_bytes(&tool(n, 4096))),
                "the store must never sit above its budget (at {n}: {bytes})"
            );
        }

        assert_eq!(items.len(), 400, "no call ever disappears from the list");
        assert!(
            unbounded > 1_000_000 && bytes < BUDGET + 8192,
            "unbounded would have been {unbounded} bytes; bounded is {bytes}"
        );
    }

    /// Oldest first. Someone opening the transcript is almost always looking at
    /// what just happened, so dropping the newest bodies would empty the screen
    /// they came for while the store still looked healthy.
    #[test]
    fn the_newest_bodies_are_the_ones_that_survive() {
        const BUDGET: usize = 32 * 1024;
        let mut items = Vec::new();
        let mut bytes = 0;
        let mut cursor = 0;
        for n in 0..200 {
            record_transcript_item(&mut items, &mut bytes, &mut cursor, tool(n, 4096), BUDGET);
        }

        let last = match &items[199] {
            transcript::Entry::Replay(ReplayItem::ToolCall { output, .. }) => {
                output.clone().expect("body")
            }
            _ => panic!("tool call"),
        };
        assert!(
            last.contains("BODY_199_"),
            "the newest body is intact: {}",
            &last[..last.len().min(40)]
        );
        let first = match &items[0] {
            transcript::Entry::Replay(ReplayItem::ToolCall { output, .. }) => {
                output.as_ref().expect("body")
            }
            _ => panic!("tool call"),
        };
        assert_eq!(first, DROPPED_BODY, "the oldest body was the one released");
        assert!(first.capacity() < last.len() / 2, "the original allocation was retained");
    }

    #[test]
    fn repeated_eviction_advances_past_retained_prompts_and_counts_each_body_once() {
        const BUDGET: usize = 8 * 1024;
        const BODY_BYTES: usize = 5 * 1024;
        const PUSHES: usize = 32;
        let mut items = Vec::new();
        let mut bytes = 0;
        let mut cursor = 0;
        record_transcript_item(&mut items, &mut bytes, &mut cursor, ReplayItem::User("Keep this prompt.".to_string()), BUDGET);
        let mut previous = 0;
        for n in 0..PUSHES {
            record_transcript_item(&mut items, &mut bytes, &mut cursor, tool(n, BODY_BYTES), BUDGET);
            if n != 0 {
                assert!(cursor > previous && cursor < items.len());
            }
            assert!(bytes <= BUDGET);
            previous = cursor;
        }
        assert_eq!(cursor, items.len() - 1, "the last body still fits");
        assert!(matches!(&items[0], transcript::Entry::Replay(ReplayItem::User(text)) if text == "Keep this prompt."));
        let live: usize = items.iter().map(transcript::Entry::retained_bytes).sum();
        assert_eq!(
            bytes, live,
            "the running counter must equal what the list actually holds"
        );
    }

    #[test]
    fn large_reasoning_bodies_release_their_bytes_and_capacity() {
        const BUDGET: usize = 8 * 1024;
        const BODY_BYTES: usize = BUDGET / 2 + 1;
        let mut ui = test_ui();
        ui.record_reasoning_transcript("x".repeat(BODY_BYTES));
        ui.record_reasoning_transcript("y".repeat(BODY_BYTES));
        let items = std::sync::Arc::make_mut(&mut ui.transcript_items);
        super::record_transcript_entry(items, &mut ui.transcript_bytes, &mut ui.transcript_evict_cursor,
            transcript::Entry::Reasoning("z".repeat(BODY_BYTES)), BUDGET);
        assert!(ui.transcript_bytes <= BUDGET);
        assert_eq!(ui.transcript_evict_cursor, 2);
        assert!(matches!(&items[0], transcript::Entry::Reasoning(body) if body == DROPPED_BODY && body.capacity() < BODY_BYTES / 2));
        assert!(matches!(&items[2], transcript::Entry::Reasoning(body) if body.len() == BODY_BYTES));
        ui.reset_conversation();
        assert_eq!(ui.transcript_evict_cursor, 0);
        assert_eq!(ui.transcript_bytes, 0);
    }

    /// A changed or unexpected tool output must fall back to the ordinary tool
    /// cell, never to an empty plan screen — the screen exists to show the
    /// human what they are approving, and an empty one is worse than none.
    #[test]
    fn only_a_real_plan_submission_takes_over_the_screen() {
        use super::{parse_submitted_plan, ToolResultBody};

        let text = |value: serde_json::Value| ToolResultBody::Text {
            content: value.to_string(),
            truncated: false,
        };

        let (plan, path) = parse_submitted_plan(&text(serde_json::json!({
            "status": "ok",
            "plan": "## Do the thing",
            "planPath": "/x/.zo/plans/p.md",
        })))
        .expect("a well-formed submission is recognized");
        assert_eq!(plan, "## Do the thing");
        assert_eq!(path.as_deref(), Some("/x/.zo/plans/p.md"));

        // The artifact write is best-effort in the tool, so a missing path is
        // an ordinary outcome — the plan still deserves its screen.
        let (_, path) = parse_submitted_plan(&text(serde_json::json!({
            "status": "ok",
            "plan": "body",
        })))
        .expect("a submission without a saved path is still a plan");
        assert_eq!(path, None);

        assert!(parse_submitted_plan(&text(serde_json::json!("not a plan"))).is_none());
        assert!(parse_submitted_plan(&text(serde_json::json!({ "status": "ok" }))).is_none());
        assert!(parse_submitted_plan(&text(serde_json::json!({ "plan": "   " }))).is_none());
    }

    #[test]
    fn osc_reply_guard_returns_fast_typing_to_the_composer() {
        use super::{KeyCode, KeyEvent, KeyModifiers, OscReplyGuard};
        use std::time::Instant;

        for split_opener in [false, true] {
            for typed in ["hello", "2nd", "\\path"] {
                let mut ui = test_ui();
                let mut now = Instant::now();
                let mut guard = OscReplyGuard::for_palette_queries(true).expect("palette queries enabled");
                guard.startup_esc_until = Some(now + Duration::from_secs(3));
                if split_opener {
                    assert!(guard.swallows(&KeyEvent::from(KeyCode::Esc), now));
                    assert!(guard.swallows(&KeyEvent::from(KeyCode::Char(']')), now));
                } else {
                    assert!(guard.swallows(&KeyEvent::new(KeyCode::Char(']'), KeyModifiers::ALT), now));
                }
                for ch in typed.chars() {
                    now += Duration::from_millis(1);
                    let key = KeyEvent::from(KeyCode::Char(ch));
                    if !guard.swallows(&key, now) {
                        ui.idle_key(key);
                    }
                }
                assert_eq!(ui.composer.text(), typed);
            }
        }
    }

    #[test]
    fn osc_reply_guard_consumes_split_background_replies_with_st_or_bel() {
        use super::{Event, KeyCode, KeyEvent, KeyModifiers, OscReplyGuard};
        use std::time::Instant;

        for terminator in [
            KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::ALT),
            KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
        ] {
            let mut ui = test_ui();
            ui.osc_guard = OscReplyGuard::for_palette_queries(true);
            ui.osc_guard.as_mut().unwrap().startup_esc_until = Some(Instant::now() + Duration::from_secs(3));
            ui.idle_event(&Event::Key(KeyEvent::from(KeyCode::Esc)));
            for ch in "]11;rgb:0101/0202/0303".chars() {
                ui.idle_event(&Event::Key(KeyEvent::from(KeyCode::Char(ch))));
            }
            ui.idle_event(&Event::Key(terminator));
            ui.idle_event(&Event::Key(KeyEvent::from(KeyCode::Char('x'))));
            assert_eq!(ui.composer.text(), "x");
        }
    }

    #[test]
    fn osc_reply_guard_passes_every_key_without_palette_queries() {
        use super::{KeyCode, KeyEvent, KeyModifiers, OscReplyGuard};

        let mut ui = test_ui();
        assert_eq!(ui.osc_guard.is_some(), cfg!(unix));
        ui.osc_guard = OscReplyGuard::for_palette_queries(false);
        let alt = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT);
        let keys = [alt(']'), KeyEvent::from(KeyCode::Esc)]
            .into_iter()
            .chain("]11;rgb:0101/0202/0303".chars().map(|ch| KeyEvent::from(KeyCode::Char(ch))))
            .chain([alt('\\'), KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL)]);
        for key in keys {
            assert!(!ui.swallow_late_osc_reply(&key), "{key:?} was swallowed");
        }
    }

    /// A palette reply that arrives after the probe gave up is not the
    /// operator. Measured with a 150ms reply: 46 characters of
    /// `]10;rgb:…` landed in the composer, one Enter from being sent — and its
    /// leading ESC would fire an interrupt nobody asked for.
    #[test]
    fn a_late_palette_reply_is_swallowed_whole() {
        use super::{KeyCode, KeyEvent, OscReplyGuard};
        use std::time::{Duration, Instant};

        let now = Instant::now();
        let mut guard = OscReplyGuard {
            startup_esc_until: Some(now + Duration::from_secs(3)),
            saw_startup_esc: false,
            inside_osc: false,
            saw_st_esc: false,
            last_osc_at: None,
            osc_bytes: 0,
        };
        let key = |code| KeyEvent::from(code);

        // ESC ] 1 0 ; r g b : … ESC \
        assert!(guard.swallows(&key(KeyCode::Esc), now), "the leading ESC must not interrupt");
        assert!(guard.swallows(&key(KeyCode::Char(']')), now));
        for ch in "10;rgb:eeee/eeee/ecec".chars() {
            assert!(guard.swallows(&key(KeyCode::Char(ch)), now), "{ch} reached the composer");
        }
        assert!(guard.swallows(&key(KeyCode::Esc), now));
        assert!(guard.swallows(&key(KeyCode::Char('\\')), now), "the terminator goes too");

        // Closed: the operator owns every key again.
        assert!(!guard.swallows(&key(KeyCode::Char('h')), now));
    }

    /// An ESC that is not a reply must cost at most itself, and only inside the
    /// window — three seconds after boot, not forever.
    #[test]
    fn a_real_escape_disarms_the_guard_instead_of_being_eaten_forever() {
        use super::{KeyCode, KeyEvent, OscReplyGuard};
        use std::time::{Duration, Instant};

        let now = Instant::now();
        let mut guard = OscReplyGuard {
            startup_esc_until: Some(now + Duration::from_secs(3)),
            saw_startup_esc: false,
            inside_osc: false,
            saw_st_esc: false,
            last_osc_at: None,
            osc_bytes: 0,
        };
        let key = |code| KeyEvent::from(code);

        assert!(guard.swallows(&key(KeyCode::Esc), now));
        // Not `]` — so this was a real Esc, and the guard stands down.
        assert!(!guard.swallows(&key(KeyCode::Char('x')), now));
        assert!(!guard.swallows(&key(KeyCode::Esc), now), "the guard must be disarmed");
    }

    /// Past the startup window standalone Esc is never swallowed, even right after
    /// boot if the startup probe already succeeded.
    #[test]
    fn bare_escape_past_startup_window_is_never_swallowed() {
        use super::{KeyCode, KeyEvent, OscReplyGuard};
        use std::time::{Duration, Instant};

        let now = Instant::now();
        let mut guard = OscReplyGuard {
            startup_esc_until: Some(now + Duration::from_secs(3)),
            saw_startup_esc: false,
            inside_osc: false,
            saw_st_esc: false,
            last_osc_at: None,
            osc_bytes: 0,
        };
        let after = now + Duration::from_secs(4);
        assert!(!guard.swallows(&KeyEvent::from(KeyCode::Esc), after));
    }

    #[test]
    fn real_operator_key_disarms_startup_escape_absorber() {
        use super::{KeyCode, KeyEvent, KeyModifiers, OscReplyGuard};
        use std::time::{Duration, Instant};

        let now = Instant::now();
        let mut guard = OscReplyGuard {
            startup_esc_until: Some(now + Duration::from_secs(3)),
            saw_startup_esc: false,
            inside_osc: false,
            saw_st_esc: false,
            last_osc_at: None,
            osc_bytes: 0,
        };

        assert!(!guard.swallows(&KeyEvent::from(KeyCode::Char('/')), now));
        assert!(!guard.swallows(&KeyEvent::from(KeyCode::Esc), now));
        assert!(guard.swallows(&KeyEvent::new(KeyCode::Char(']'), KeyModifiers::ALT), now));
        for ch in "10;rgb:f0f0/f0f0/f0f0".chars() {
            assert!(guard.swallows(&KeyEvent::from(KeyCode::Char(ch)), now));
        }
        assert!(guard.swallows(&KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::ALT), now));
        assert!(!guard.swallows(&KeyEvent::from(KeyCode::Char('a')), now));
    }

    /// Crossterm parses `ESC ]` as `Alt+]` and `ESC \` as `Alt+\` when both
    /// bytes arrive in one read, and a second colour reply (`OSC 11`) follows
    /// immediately after `OSC 10`. Both replies must be swallowed and the
    /// following `h` must reach the composer.
    #[test]
    fn a_late_crossterm_osc_pair_with_st_is_swallowed_and_leaves_h_alone() {
        use super::{KeyCode, KeyEvent, KeyModifiers, OscReplyGuard};
        use std::time::{Duration, Instant};

        let now = Instant::now();
        let mut guard = OscReplyGuard {
            startup_esc_until: Some(now + Duration::from_secs(3)),
            saw_startup_esc: false,
            inside_osc: false,
            saw_st_esc: false,
            last_osc_at: None,
            osc_bytes: 0,
        };
        let alt = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT);
        let plain = KeyEvent::from;

        for payload in ["10;rgb:e0e0/e0e0/e0e0", "11;rgb:1c1c/1e1e/2626"] {
            assert!(guard.swallows(&alt(']'), now), "Alt+] must open and be swallowed");
            for ch in payload.chars() {
                assert!(guard.swallows(&plain(KeyCode::Char(ch)), now), "{ch} reached the composer");
            }
            assert!(guard.swallows(&alt('\\'), now), "Alt+\\ must close and be swallowed");
        }

        assert!(!guard.swallows(&plain(KeyCode::Char('h')), now), "h after replies must reach the composer");
    }

    /// Crossterm parses `BEL` (`0x07`) as `Ctrl+g`. Multiple BEL-terminated
    /// replies must all be swallowed, leaving `h` intact.
    #[test]
    fn a_late_crossterm_osc_pair_with_bel_is_swallowed_and_leaves_h_alone() {
        use super::{KeyCode, KeyEvent, KeyModifiers, OscReplyGuard};
        use std::time::{Duration, Instant};

        let now = Instant::now();
        let mut guard = OscReplyGuard {
            startup_esc_until: Some(now + Duration::from_secs(3)),
            saw_startup_esc: false,
            inside_osc: false,
            saw_st_esc: false,
            last_osc_at: None,
            osc_bytes: 0,
        };
        let alt = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT);
        let bel = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL);
        let plain = KeyEvent::from;

        for payload in ["10;rgb:e0e0/e0e0/e0e0", "11;rgb:1c1c/1e1e/2626"] {
            assert!(guard.swallows(&alt(']'), now), "Alt+] must open and be swallowed");
            for ch in payload.chars() {
                assert!(guard.swallows(&plain(KeyCode::Char(ch)), now), "{ch} reached the composer");
            }
            assert!(guard.swallows(&bel, now), "Ctrl+g (BEL) must close and be swallowed");
        }

        assert!(!guard.swallows(&plain(KeyCode::Char('h')), now), "h after replies must reach the composer");
    }

    /// Unsolicited mid-session `Alt+]` OSC bursts (long after boot) are still
    /// swallowed, whereas a stray `Alt+]` followed after a human pause or Enter
    /// releases the guard instead of eating typing.
    #[test]
    fn unsolicited_mid_session_osc_burst_and_timeout_bailout_work() {
        use super::{KeyCode, KeyEvent, KeyModifiers, OscReplyGuard};
        use std::time::{Duration, Instant};

        let boot = Instant::now();
        let mid_session = boot + Duration::from_secs(3600);
        let mut guard = OscReplyGuard {
            startup_esc_until: None,
            saw_startup_esc: false,
            inside_osc: false,
            saw_st_esc: false,
            last_osc_at: None,
            osc_bytes: 0,
        };
        let alt = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT);
        let plain = KeyEvent::from;

        let mut payloads = vec![
            "10;rgb:f0f0/f0f0/f0f0".to_string(),
            "11;rgb:1c1c/1e1e/2626".to_string(),
        ];
        for slot in 0..16 {
            payloads.push(format!("4;{slot};rgb:2a2a/a1a1/9898"));
        }
        payloads.push("10;rgb:f0f0/f0f0/f0f0".to_string());
        assert_eq!(payloads.len(), 19);

        for payload in payloads {
            assert!(guard.swallows(&alt(']'), mid_session));
            for ch in payload.chars() {
                assert!(guard.swallows(&plain(KeyCode::Char(ch)), mid_session), "{ch} leaked mid-session");
            }
            assert!(guard.swallows(&alt('\\'), mid_session));
        }
        assert!(!guard.swallows(&plain(KeyCode::Char('h')), mid_session));

        // Stray Alt+] followed after >150ms gap must NOT swallow 'a'.
        assert!(guard.swallows(&alt(']'), mid_session));
        assert!(!guard.swallows(&plain(KeyCode::Char('a')), mid_session + Duration::from_millis(200)));

        // Stray Alt+] followed immediately by Enter must NOT swallow Enter.
        assert!(guard.swallows(&alt(']'), mid_session));
        assert!(!guard.swallows(&plain(KeyCode::Enter), mid_session));

        // Back-to-back unterminated OSC starts keep swallowing and leave 'h' intact.
        assert!(guard.swallows(&alt(']'), mid_session));
        for ch in "10;rgb:0101/0202/0303".chars() {
            assert!(guard.swallows(&plain(KeyCode::Char(ch)), mid_session));
        }
        assert!(guard.swallows(&alt(']'), mid_session));
        for ch in "11;rgb:0404/0505/0606".chars() {
            assert!(guard.swallows(&plain(KeyCode::Char(ch)), mid_session));
        }
        assert!(guard.swallows(&alt('\\'), mid_session));
        assert!(!guard.swallows(&plain(KeyCode::Char('h')), mid_session));
    }

    /// A marks startup probe sends up to nineteen queries (OSC 10, OSC 11,
    /// sixteen OSC 4 slots, and the end-sentinel OSC 10). All nineteen late
    /// replies must be swallowed in sequence, leaving a following `h` intact.
    #[test]
    fn nineteen_late_osc_replies_are_all_swallowed_and_leave_h_alone() {
        use super::{KeyCode, KeyEvent, KeyModifiers, OscReplyGuard};
        use std::time::{Duration, Instant};

        let now = Instant::now();
        let mut guard = OscReplyGuard {
            startup_esc_until: Some(now + Duration::from_secs(3)),
            saw_startup_esc: false,
            inside_osc: false,
            saw_st_esc: false,
            last_osc_at: None,
            osc_bytes: 0,
        };
        let alt = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT);
        let plain = KeyEvent::from;

        let mut payloads = vec![
            "10;rgb:6565/7b7b/8383".to_string(),
            "11;rgb:fdfd/f6f6/e3e3".to_string(),
        ];
        for slot in 0..16 {
            payloads.push(format!("4;{slot};rgb:2a2a/a1a1/9898"));
        }
        payloads.push("10;rgb:6565/7b7b/8383".to_string());
        assert_eq!(payloads.len(), 19);

        for payload in payloads {
            assert!(guard.swallows(&alt(']'), now), "Alt+] must open and be swallowed");
            for ch in payload.chars() {
                assert!(guard.swallows(&plain(KeyCode::Char(ch)), now), "{ch} reached the composer");
            }
            assert!(guard.swallows(&alt('\\'), now), "Alt+\\ must close and be swallowed");
        }

        assert!(!guard.swallows(&plain(KeyCode::Char('h')), now), "h after 19 replies must reach the composer");
    }
    /// A result that missed its cell must still be drawn as what it is. The
    /// old code forced `ToolKind::Call`, so an edit came back as a generic
    /// `Called edit_file(…)` with the raw patch — no line numbers, no colors,
    /// no `(+N -M)`. That is half of the reported blocker, and it is fixable
    /// without knowing why the id missed.
    #[test]
    fn an_unattached_edit_is_still_drawn_as_an_edit() {
        use super::{orphan_kind, Outcome, PendingTool, ToolKind};
        use crate::tui::tools::Change;
        use runtime::message_stream::DiffView;

        let change = Change {
            verb: "Edited",
            path: "src/probe.rs".to_string(),
            added: 3,
            removed: 1,
            view: DiffView {
                old_path: Some("src/probe.rs".into()),
                new_path: Some("src/probe.rs".into()),
                language: Some("rust".into()),
                hunks: Vec::new(),
            },
        };
        let outcome = Outcome {
            declined: false,
            not_run: false,
            ok: true,
            output: String::new(),
            stderr: String::new(),
            change: Some(change),
            exit_code: None,
        };
        let announced = PendingTool {
            name: "edit_file".to_string(),
            result_name: "edit_file".to_string(),
            detail: String::new(),
            path: "src/probe.rs".to_string(),
            kind: ToolKind::Edit {
                path: "src/probe.rs".to_string(),
                writes: None,
            },
            presentation: runtime::message_stream::ToolPresentation::Persistent,
        };

        assert!(
            matches!(orphan_kind(&outcome, Some(&announced)), ToolKind::Edit { path, .. } if path == "src/probe.rs"),
            "an edit result must not degrade to a generic call cell"
        );
    }

    /// Without a diff, retain the announced typed preview. With nothing
    /// announced at all the cell still has to say something.
    #[test]
    fn an_unattached_result_without_a_diff_keeps_its_preview_kind() {
        use super::{orphan_kind, Outcome, PendingTool, ToolKind};

        let outcome = Outcome {
            declined: false,
            not_run: false,
            ok: true,
            output: "done".to_string(),
            stderr: String::new(),
            change: None,
            exit_code: None,
        };
        let announced = PendingTool {
            name: "bash".to_string(),
            result_name: "bash".to_string(),
            detail: "cargo test".to_string(),
            path: String::new(),
            kind: ToolKind::Command {
                command: "cargo test".to_string(),
                background: false,
            },
            presentation: runtime::message_stream::ToolPresentation::Persistent,
        };
        assert!(matches!(
            orphan_kind(&outcome, Some(&announced)),
            ToolKind::Command { command, .. } if command == "cargo test"
        ));
        assert!(matches!(
            orphan_kind(&outcome, None),
            ToolKind::Call { name, detail } if name == "tool" && detail.is_empty()
        ));
    }
    /// Widening and narrowing are not symmetric mid-turn, so they must not be
    /// reported with one sentence. The shared cell restores the workspace
    /// boundary either way, but the running turn keeps the approval policy it
    /// started with — measured: after narrowing to read-only, 12 in-workspace
    /// writes still ran to completion and only escapes were refused. Telling
    /// the operator "file access now" there reads as "read-only is in force".
    #[test]
    fn narrowing_and_widening_are_not_the_same_claim() {
        use super::{active_permission_label, permission_rank, PermissionMode};

        assert!(permission_rank(PermissionMode::ReadOnly) < permission_rank(PermissionMode::DangerFullAccess));
        assert!(
            permission_rank(PermissionMode::ReadOnly)
                < permission_rank(PermissionMode::WorkspaceWrite)
        );
        assert!(
            permission_rank(PermissionMode::WorkspaceWrite)
                < permission_rank(PermissionMode::DangerFullAccess)
        );
        assert_eq!(
            active_permission_label(PermissionMode::ReadOnly),
            crate::status_format::PLAN_MODE_FOOTER_TEXT
        );
    }
    /// codex binds the permission cycle to Shift+Tab, which crossterm reports
    /// as `BackTab`. The cycle walks the three DISTINCT modes: the picker shows
    /// four rows but two of them are the same `WorkspaceWrite`, and a press
    /// that changed nothing would read as a dropped key.
    #[test]
    fn shift_tab_cycles_the_three_distinct_permission_modes() {
        use super::{next_permission_mode, PermissionMode};

        assert_eq!(
            next_permission_mode(PermissionMode::ReadOnly),
            PermissionMode::WorkspaceWrite
        );
        assert_eq!(
            next_permission_mode(PermissionMode::WorkspaceWrite),
            PermissionMode::DangerFullAccess
        );
        assert_eq!(
            next_permission_mode(PermissionMode::DangerFullAccess),
            PermissionMode::ReadOnly
        );
    }

    /// Only half of a permission switch can be live, so the write reports
    /// whether it landed. Without a session there is no cell, and claiming
    /// success there would tell the user a boundary moved when it did not.
    #[test]
    fn the_live_half_says_whether_it_landed() {
        use super::{write_permission_cell, PermissionMode};
        use std::sync::Mutex;

        assert!(!write_permission_cell(None, PermissionMode::DangerFullAccess));

        let cell = Mutex::new(None);
        assert!(write_permission_cell(
            Some(&cell),
            PermissionMode::DangerFullAccess
        ));
        assert_eq!(
            *cell.lock().expect("cell"),
            Some(PermissionMode::DangerFullAccess)
        );
    }
    /// codex takes the shimmer word from the first bold heading of the model's
    /// reasoning (`chatwidget.rs::extract_first_bold`). Two refusals matter
    /// while deltas are still arriving: an unclosed `**` waits instead of
    /// flashing half a phrase, and an empty `****` never blanks the shimmer.
    #[test]
    fn partial_reasoning_never_churns_the_status_heading() {
        let mut ui = test_ui();
        ui.status = Some(crate::tui::view::Status::working(Duration::ZERO));

        ui.absorb_reasoning_heading(7, "Inspecting the tool", false);
        assert_eq!(ui.status.as_ref().map(|status| status.header.as_str()), Some(super::super::strings::THINKING));
        ui.absorb_reasoning_heading(7, " display for narrow panes", false);
        assert_eq!(ui.status.as_ref().map(|status| status.header.as_str()), Some(super::super::strings::THINKING));

        ui.absorb_reasoning_heading(7, "\n**Polishing tool display**", false);
        assert_eq!(
            ui.status.as_ref().map(|status| status.header.as_str()),
            Some("Polishing tool display")
        );
    }

    /// A background bash that succeeded is the foreground `Ran` cell for its
    /// command — the command in the header, `(no output)` under it — while
    /// the transcript keeps the raw log the model read, tags and all.
    #[test]
    fn a_completed_background_bash_is_a_ran_cell_and_keeps_its_raw_log_in_the_transcript() {
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        let body = "$ python3 <<'PY'\nprint('detail')\nPY\n[pid 42]\n[exit 0]";
        ui.block(RenderBlock::AgentResult {
            id: ids.next(),
            label: "background bash".to_string(),
            status: AgentResultStatus::Completed,
            summary: None,
            body: body.to_string(),
        });
        assert!(matches!(
            ui.transcript_items.last(),
            Some(transcript::Entry::Replay(ReplayItem::AgentResult { label, status, body: saved, .. }))
                if label == "background bash"
                    && *status == AgentResultStatus::Completed
                    && saved == body
        ));
        let history: Vec<String> = ui.pending_history.iter().map(Line::plain).collect();
        assert_eq!(
            history,
            vec![
                String::new(),
                format!(
                    "{} Run(python3 <<'PY' print('detail') PY {})",
                    crate::tui::style::glyphs().tool_done,
                    super::super::strings::COMMAND_BACKGROUND
                ),
                format!("{}(no output)", crate::tui::style::glyphs().result_first),
            ],
            "the completion is the foreground cell of its command"
        );
    }

    /// A background bash that failed used to come back as an agent card —
    /// `Failed background bash`, a 20-row budget, every line still wearing
    /// its `[stderr]` tag and the `[exit 1]` closer (07:10 screenshot,
    /// t-3177). Codex closes the exec cell in place. Here the completion is
    /// drawn by the foreground command formatter: the same `Ran <command>`
    /// header plus one dim word, the same five-row preview with the same
    /// elision, the same red bullet for the same exit code.
    #[test]
    fn a_failed_background_bash_completion_is_the_foreground_ran_cell_with_one_dim_word() {
        use runtime::message_stream::{BashResult, ToolResultBody};

        const COMMAND: &str = "sh -c 'python3 -m pytest >&2'";
        let stack: Vec<String> = (1..=75).map(|line| format!("stderr line {line}")).collect();

        // The control: the same command, the same output, the same exit
        // code, run in the foreground.
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        ui.block(tool_call(&ids, "fg-1", "bash", &json!({"command": COMMAND})));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("fg-1".to_string()),
            is_error: false,
            body: ToolResultBody::Bash(BashResult {
                exit_code: 1,
                stdout: String::new(),
                stderr: format!("{}\n", stack.join("\n")),
                truncated: false,
            }),
        });
        let foreground: Vec<String> = ui.pending_history.iter().map(Line::plain).collect();
        let foreground_head = foreground
            .iter()
            .position(|row| row.starts_with(&format!("{} Run(", crate::tui::style::glyphs().tool_failed)))
            .unwrap_or_else(|| panic!("no foreground Run row: {foreground:?}"));
        // The completion on a screen of its own: right after the foreground
        // cell it would join that cell without its gap row (t-51389).
        let mut ui = test_ui();

        // The background completion, exactly as the pump re-injects it: the
        // host header, then the task log with its `$ command` / `[pid]` head,
        // tagged stderr, and `[exit N]` closer.
        let tagged: Vec<String> = stack.iter().map(|line| format!("[stderr] {line}")).collect();
        let body = format!(
            "[task notification — background agent `background bash` (id: task_7) failed. To follow up without losing its context, use SendMessage with that id/name as `to` to continue this agent]\n\n\
             $ {COMMAND}\n[pid 4242]\n{}\n[exit 1]",
            tagged.join("\n")
        );
        ui.block(RenderBlock::AgentResult {
            id: ids.next(),
            label: "background bash".to_string(),
            status: AgentResultStatus::Failed,
            summary: None,
            body,
        });
        let background: Vec<String> = ui.pending_history.iter().map(Line::plain).collect();

        for word in ["[stderr]", "[exit", "background bash", "Failed"] {
            assert!(
                !background.iter().any(|row| row.contains(word)),
                "`{word}` reached the screen: {background:#?}"
            );
        }
        // The row's result stands at its right edge, so the word sits
        // between the command and the padding: compare the words.
        let words = |row: &str| row.split_whitespace().collect::<Vec<_>>().join(" ");
        let marker = format!(" {}", super::super::strings::COMMAND_BACKGROUND);
        let head = background.get(foreground_head).map(String::as_str).unwrap_or_default();
        assert!(head.contains(&marker), "the row carries the dim word: {background:#?}");
        assert_eq!(
            words(&head.replacen(&marker, "", 1)),
            words(&foreground[foreground_head]),
            "the row is the foreground row plus one dim word: {background:#?}"
        );
        assert_eq!(
            &background[foreground_head + 1..],
            &foreground[foreground_head + 1..],
            "the body must be the foreground preview, row for row"
        );
        assert_eq!(
            &background[..foreground_head],
            &foreground[..foreground_head],
            "the rows above the header (the cell's leading blank) match too"
        );
        // Five preview rows: two of head, the elision, two of tail.
        assert_eq!(
            &background[foreground_head + 1..],
            &[
                format!("{}stderr line 1", crate::tui::style::glyphs().result_first),
                "    stderr line 2".to_string(),
                "    … +71 lines".to_string(),
                "    stderr line 74".to_string(),
                "    stderr line 75".to_string(),
            ]
        );
    }

    /// The runtime's housekeeping — `Context trim · cleared N old tool
    /// result(s) …`, `⚠ Context nearing auto-compaction …` — used to be a
    /// transcript cell each (07:20 screenshot, t-3177). Codex leaves no such
    /// line in history: the footer's context figure is the standing word.
    /// A housekeeping-level System block rides the status row, dim, in the
    /// place the `waiting for the model` phrase takes, and adds no history
    /// row; a warning or an error is still a cell.
    #[test]
    fn a_housekeeping_notice_rides_the_status_row_and_never_the_transcript() {
        use runtime::message_stream::SystemLevel;
        let crate::tui::style::Glyphs { working, dot, .. } = crate::tui::style::glyphs();

        let trim = "Context trim · cleared 3 old tool result(s) (~12k tokens freed)";
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(3)));
        ui.block(RenderBlock::System {
            id: ids.next(),
            level: SystemLevel::Housekeeping,
            text: trim.to_string(),
        });
        let history: Vec<String> = ui.pending_history.iter().map(Line::plain).collect();
        assert!(history.is_empty(), "housekeeping grew the transcript: {history:#?}");
        let status = ui.status.as_ref().expect("the turn is live").line(120).plain();
        assert_eq!(
            status,
            format!("{working} Working (3s {dot} esc to interrupt) · {trim}"),
            "the notice takes the activity's place on the status row"
        );

        ui.block(RenderBlock::System {
            id: ids.next(),
            level: SystemLevel::Warn,
            text: "the model declined; retrying".to_string(),
        });
        let history: Vec<String> = ui.pending_history.iter().map(Line::plain).collect();
        assert!(
            history.iter().any(|row| row.starts_with("⚠ the model declined")),
            "a warning is still a transcript cell: {history:#?}"
        );
    }

    /// The footer's "context left" counts down to the session's compaction,
    /// not to the end of the model's window: 300k of a 1M Claude window is
    /// 70% of the window left but under half of the way to the fold at 520k.
    #[test]
    fn the_footer_counts_context_down_to_the_compaction_ceiling() {
        let model = "claude-opus-5";
        let window = api::context_window_for_model(model);
        let ceiling = super::compaction_ceiling(model);
        assert!(ceiling > 0 && ceiling < window, "ceiling {ceiling} of window {window}");

        let mut ui = test_ui();
        ui.sync_model_display(model);
        ui.usage_known = true;
        ui.ctx_tokens = ceiling / 2;
        let footer = ui.passive_footer_line().plain();
        assert!(footer.contains("50% context left"), "footer was {footer:?}");
        ui.ctx_tokens = ceiling;
        let footer = ui.passive_footer_line().plain();
        assert!(footer.contains("0% context left"), "at the ceiling the session folds: {footer:?}");
    }

    /// A swap on the wire moves the footer's model field and names the reason
    /// (2026-09-10: the transcript said "retrying with the latest Opus model"
    /// while the footer kept saying the Fable session model). The next request
    /// on the session model clears it, and so does a person's `/model` pick.
    #[test]
    fn a_wire_model_swap_moves_the_footer_model_and_names_the_reason() {
        use runtime::message_stream::{WireModel, WireModelSource};

        let mut ui = test_ui();
        ui.sync_model_display("claude-fable-5-1");
        assert!(ui.passive_footer_line().plain().starts_with("  claude-fable-5-1 "));

        ui.block(RenderBlock::WireModel(WireModel {
            model: "claude-opus-5".to_string(),
            source: WireModelSource::RefusalFallback,
        }));
        let footer = ui.passive_footer_line().plain();
        assert!(footer.starts_with("  claude-opus-5 "), "footer was {footer:?}");
        assert!(footer.contains(" · safety fallback"), "footer was {footer:?}");

        ui.block(RenderBlock::WireModel(WireModel {
            model: "claude-fable-5-1".to_string(),
            source: WireModelSource::Session,
        }));
        let footer = ui.passive_footer_line().plain();
        assert!(footer.starts_with("  claude-fable-5-1 "), "footer was {footer:?}");
        assert!(!footer.contains("fallback"), "footer was {footer:?}");

        ui.block(RenderBlock::WireModel(WireModel {
            model: "gpt-5.6-sol".to_string(),
            source: WireModelSource::QuotaFallback,
        }));
        ui.sync_model_display("claude-opus-5");
        let footer = ui.passive_footer_line().plain();
        assert!(
            footer.starts_with("  claude-opus-5 "),
            "a pick is the setting again: {footer:?}"
        );
        assert!(!footer.contains("quota"), "footer was {footer:?}");
    }

    #[test]
    fn successful_preparation_stays_in_transcript_and_failed_discovery_stays_visible() {
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        let announce = |ui: &mut super::Ui, id: &str, query: &str| {
            let preview = preview_tool_input("ToolSearch", &json!({ "query": query }));
            let summary = preview_summary(&preview);
            ui.block(RenderBlock::ToolCall {
                id: ids.next(),
                tool_call_id: ToolCallId(id.to_string()),
                name: "ToolSearch".to_string(),
                summary,
                preview,
                input_print: None,
                status: ToolCallStatus::Running,
            });
        };

        announce(&mut ui, "search-ok", "select:ToolSearch");
        announce(&mut ui, "read-ok", "fixture.txt");
        assert!(ui.tool_cell.as_ref().is_some_and(super::ToolGroup::is_active));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("search-ok".to_string()),
            is_error: false,
            body: format_tool_result_from_raw("ToolSearch", "matched ToolSearch", false),
        });
        let active = ui.tool_cell.as_ref().expect("the neighboring tool stays live");
        assert!(active.contains_call("read-ok"));
        assert!(!active.contains_call("search-ok"));
        assert!(matches!(
            ui.transcript_items.last(),
            Some(transcript::Entry::Replay(ReplayItem::ToolCall { name, input, output, is_error, .. }))
                if name == "ToolSearch"
                    && input == "ToolSearch select:ToolSearch"
                    && output.as_deref() == Some("matched ToolSearch")
                    && !is_error
        ));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("read-ok".to_string()),
            is_error: false,
            body: format_tool_result_from_raw("Read", "fixture content", false),
        });
        // Both discoveries succeeded and are transcript-only, so the live
        // cell is empty and nothing reached history. History used to hold a
        // row here only because the second announce had evicted the FIRST
        // cell as failed — the t-3063 defect, not a flush.
        assert!(ui.tool_cell.is_none(), "successful discovery is transcript-only");
        assert!(
            ui.pending_history.is_empty(),
            "a row was committed for the discovery pair: {:?}",
            ui.pending_history.iter().map(Line::plain).collect::<Vec<_>>()
        );

        let mut task_ui = test_ui();
        let task_preview = preview_tool_input("TaskOutput", &json!({ "task_id": "task_7" }));
        task_ui.block(RenderBlock::ToolCall {
            id: ids.next(),
            tool_call_id: ToolCallId("task-output".to_string()),
            name: "TaskOutput".to_string(),
            summary: preview_summary(&task_preview),
            preview: task_preview,
            input_print: None,
            status: ToolCallStatus::Running,
        });
        task_ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("task-output".to_string()),
            is_error: false,
            body: format_tool_result_from_raw("TaskOutput", "task log", false),
        });
        assert!(task_ui.tool_cell.is_none(), "successful task polling is transcript-only");
        assert!(matches!(
            task_ui.transcript_items.last(),
            Some(transcript::Entry::Replay(ReplayItem::ToolCall { name, output, is_error, .. }))
                if name == "TaskOutput" && output.as_deref() == Some("task log") && !is_error
        ));

        announce(&mut ui, "search-error", "select:missing");
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("search-error".to_string()),
            is_error: true,
            body: format_tool_result_from_raw("ToolSearch", "discovery denied", true),
        });
        let visible: Vec<String> = ui.pending_history.iter().map(Line::plain).collect();
        assert!(
            visible.iter().any(|line| line.contains("ToolSearch(select:missing)"))
                && visible.iter().any(|line| line.contains("discovery denied")),
            "failed discovery was hidden: {visible:?}"
        );
    }

    /// How a turn ended `elapsed_seconds` in, done at the epoch and leaving
    /// nothing running: its end line says `done` and `local_clock(0)`.
    fn ended_at_epoch(kind: super::TurnEndKind, elapsed_seconds: u64) -> super::TurnEnded {
        super::TurnEnded { kind, elapsed_seconds, done_at: 0, running: (0, 0) }
    }

    /// A turn that ran agents says how many on the row it ends on; one that
    /// ran none says nothing of them.
    #[test]
    fn only_agent_turns_name_their_agents_on_the_row_they_end_on() {
        use super::{turn_separator, TurnEndKind, TurnTally};

        let quiet = TurnTally::default();
        let ended = ended_at_epoch(TurnEndKind::Completed, 30);
        assert!(!turn_separator(50, ended, 0, &quiet, &[], Some(&[])).plain().contains("agents"));
        let agent_turn = turn_separator(50, ended, 2, &quiet, &[], Some(&[]));
        assert_eq!(agent_turn.plain(), format!("✓ Worked for 30s · done {} · agents 2", super::local_clock(0)));
    }

    /// A turn that ran to its end is not drawn as a failed turn when one of
    /// its steps failed and no retry of that same call followed: `✗` stays
    /// with the turn that ended with an error, and the step's failure stands
    /// in its own `1 failed` in the failure colour (t-159215).
    #[test]
    fn a_completed_turn_with_an_unresolved_failure_keeps_the_cross_for_failed_turns() {
        use super::{turn_separator, TurnEndKind, TurnTally};
        use crate::tui::palette;

        let tally = TurnTally { calls: 34, added: 94, removed: 10, overflow_failed: 1, ..TurnTally::default() };
        let row = |end_kind| turn_separator(120, ended_at_epoch(end_kind, 255), 0, &tally, &[], Some(&[]));
        let shape = |line: &Line| {
            line.spans.iter().map(|span| (span.text.clone(), span.style.fg, span.style.bold)).collect::<Vec<_>>()
        };
        let ended = row(TurnEndKind::Completed);
        assert_eq!(
            shape(&ended),
            [
                ("⏺ ".to_string(), Some(palette::NOTICE_WARN), true),
                (format!("Ended in 4m 15s · done {} · 34 steps · ", super::local_clock(0)), None, false),
                ("+94".to_string(), Some(palette::CHANGE_ADDED), false),
                (" ".to_string(), None, false),
                ("-10".to_string(), Some(palette::CHANGE_REMOVED), false),
                (" · 1 failed".to_string(), Some(palette::TOOL_FAIL), false),
            ]
        );
        let errored = row(TurnEndKind::Error);
        assert!(errored.plain().starts_with("✗ Ended with error in 4m 15s"), "{}", errored.plain());
        assert_eq!(errored.spans[0].style.fg, Some(palette::TOOL_FAIL));
        let stopped = row(TurnEndKind::Cancelled);
        assert!(stopped.plain().starts_with("⏺ Stopped in 4m 15s"), "{}", stopped.plain());
        assert_eq!(stopped.spans[0].style.fg, Some(palette::TOOL_FAIL));
    }

    /// A turn whose delegated work ran on the helper model the person chose
    /// ends on a row that names the role and its model (v2 PR 3).
    #[test]
    fn a_turn_the_sidekick_worked_in_names_it_on_the_row_it_ends_on() {
        use super::{turn_separator, TurnEndKind, TurnTally};

        let tally = TurnTally { roles: vec!["sidekick sample/helper".to_string()], ..TurnTally::default() };
        let clock = super::local_clock(0);
        let row = turn_separator(80, ended_at_epoch(TurnEndKind::Completed, 18), 1, &tally, &[], Some(&[]));
        assert_eq!(row.plain(), format!("✓ Worked for 18s · done {clock} · agents 1 · sidekick sample/helper"));

        let failed_with_advisor = TurnTally {
            calls: 47,
            added: 14,
            removed: 5,
            overflow_failed: 1,
            roles: vec![
                "sidekick sample-fast".to_string(),
                "advisor sample-top".to_string(),
            ],
            ..TurnTally::default()
        };
        let row = turn_separator(140, ended_at_epoch(TurnEndKind::Completed, 845), 5, &failed_with_advisor, &[], Some(&[]));
        let plain = row.plain();
        assert_eq!(
            plain,
            format!("⏺ Ended in 14m 05s · done {clock} · 47 steps · +14 -5 · agents 5 · 1 failed · sidekick sample-fast · advisor sample-top")
        );
        assert!(
            plain.find("1 failed").expect("failed") < plain.find("advisor sample-top").expect("advisor"),
            "failure count must precede advisor role: {plain}"
        );
        let narrow = turn_separator(60, ended_at_epoch(TurnEndKind::Completed, 845), 5, &failed_with_advisor, &[], None).plain();
        assert!(narrow.contains("1 failed"), "narrow pane keeps outcome before roles: {narrow}");
    }

    /// The marks look ends a work turn on a line, not a rule.
    #[test]
    fn the_marks_look_ends_a_work_turn_with_done_in() {
        use super::{turn_separator, TurnEndKind, TurnTally};
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        if !super::super::style::in_fresh_run(&format!("{module}::the_marks_look_ends_a_work_turn_with_done_in")) {
            return;
        }
        super::super::style::init(&crate::preferences::Preferences::default());
        let tally = TurnTally { calls: 3, added: 1, removed: 1, ..TurnTally::default() };
        let ended = ended_at_epoch(TurnEndKind::Completed, 5);
        let clock = super::local_clock(0);
        assert_eq!(
            turn_separator(80, ended, 0, &tally, &[], Some(&[])).plain(),
            format!("✓ Worked for 5s · done {clock} · 3 steps · +1 -1")
        );
        // The lines changed take the green and red of the rows above (안 2
        // 「길잡이」); the words are the ones above, and they are all a
        // `NO_COLOR` screen writes.
        let row = turn_separator(80, ended, 0, &tally, &[], Some(&[]));
        let fg = |text: &str| row.spans.iter().find(|span| span.text == text).map(|span| span.style.fg);
        assert_eq!(fg("+1"), Some(Some(crate::tui::ansi::Color::GREEN)), "{row:?}");
        assert_eq!(fg("-1"), Some(Some(crate::tui::ansi::Color::RED)), "{row:?}");
        let mut no_color = String::new();
        crate::tui::ansi::write_plain(&row, &mut no_color);
        assert_eq!(no_color, format!("✓ Worked for 5s · done {clock} · 3 steps · +1 -1"));
        // On the screen: the green and red slots, `32` and `31`.
        let mut written = String::new();
        crate::tui::ansi::write_spans(&row, &mut written);
        let sgr_before = |text: &str| -> Vec<String> {
            let head = &written[..written.find(text).expect("the count")];
            let sgr = &head[head.rfind("\u{1b}[").expect("an SGR") + 2..];
            sgr.trim_end_matches('m').split(';').map(str::to_string).collect()
        };
        for (count, slot) in [("+1", "32"), ("-1", "31")] {
            let codes = sgr_before(count);
            assert!(codes.iter().any(|code| code == slot) && !codes.iter().any(|code| code == "38"), "{count}: {codes:?}");
        }
        // The checks that passed ride on the left, the conversation actions on
        // the right, and the row runs to the pane's edge: there is no reading
        // width unless `maxProseWidth` names one.
        let actions = ["/find", "/diff", "/rewind"];
        let checks = ["cargo test parser".to_string()];
        let compact = |width| turn_separator(width, ended, 0, &tally, &actions, None).plain();
        assert!(compact(201).trim_end().ends_with("ctrl+o to expand · /find · /diff · /rewind"));
        assert!(!compact(201).contains("verified by"));
        let short = compact(60);
        assert!(short.starts_with(&format!("✓ Worked for 5s · done {clock} · 3 steps · +1 -1")) && short.ends_with("ctrl+o"), "{short}");
        let row = turn_separator(201, ended, 0, &tally, &actions, Some(&checks));
        assert_eq!(row.width(), 201);
        let plain = row.plain();
        assert!(
            plain.starts_with(&format!("✓ Worked for 5s · done {clock} · 3 steps · +1 -1 · verified by cargo test parser  ")),
            "{plain}"
        );
        assert!(plain.ends_with("  /find · /diff · /rewind"), "{plain}");
        // A row too short for both keeps how the turn went.
        assert_eq!(
            turn_separator(60, ended, 0, &tally, &actions, Some(&[])).plain(),
            format!("✓ Worked for 5s · done {clock} · 3 steps · +1 -1")
        );
    }

    /// A turn finished on a pane of 214 columns, then the pane shrinks to 120
    /// (12-03, `reports/zo-width-1203/cap/shrink.py`). The rule, a tool row as
    /// the full view draws it and the turn's end row were laid out to fill 214
    /// columns; rebuilt at 120 each stands on one row, as a turn drawn at 120
    /// lays it out — the rule as long as the row, the padding before a result
    /// or the actions given up. They folded onto a second row each, so a turn
    /// grew by a row for each of them. Prose still wraps again at 120.
    #[test]
    fn rows_laid_out_to_fill_the_pane_keep_one_row_when_it_shrinks() {
        use super::super::tools::{Explored, Outcome, ToolCall, ToolGroup, ToolKind};
        use super::{turn_separator, TurnEndKind, TurnTally};
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        if !super::super::style::in_fresh_run(&format!(
            "{module}::rows_laid_out_to_fill_the_pane_keep_one_row_when_it_shrinks"
        )) {
            return;
        }
        super::super::style::init(&crate::preferences::Preferences::default());
        let prose = "word ".repeat(30);
        let mut stream = super::super::cells::MarkdownStream::answer(214);
        stream.push(&format!("{}\n\n---\n\nAfter the rule.\n", prose.trim_end()));
        let mut rows = stream.tick();
        rows.extend(stream.finish());
        let mut read = ToolGroup::new(ToolCall::new(
            "a".to_string(),
            ToolKind::Explore(vec![Explored::Read { name: "src/app.py".to_string() }]),
        ));
        let finished = Outcome { ok: true, declined: false, not_run: false, output: "line\n".repeat(12), stderr: String::new(), change: None, exit_code: None };
        assert!(read.complete("a", finished));
        rows.extend(read.lines(214, Duration::ZERO));
        let tally = TurnTally { calls: 3, added: 1, removed: 1, ..TurnTally::default() };
        rows.push(Line::empty());
        rows.push(turn_separator(214, ended_at_epoch(TurnEndKind::Completed, 5), 0, &tally, &["/find", "/diff", "/rewind"], None));

        let shown = shrunk(&rows, 214, 120);
        let rules: Vec<&String> = shown.iter().filter(|row| !row.trim().is_empty() && row.trim().chars().all(|ch| ch == '─')).collect();
        assert_eq!(rules.len(), 1, "the rule stands on one row: {shown:#?}");
        assert_eq!(rules[0].chars().count(), 120, "{shown:#?}");
        let read_row = shown.iter().find(|row| row.contains("Read(src/app.py)")).expect("the tool row");
        assert!(read_row.ends_with("12 lines") && read_row.chars().count() == 120, "its result at the new edge: {shown:#?}");
        let end = shown.iter().find(|row| row.contains("Worked for 5s")).expect("the end row");
        assert!(end.ends_with("/rewind") && end.chars().count() == 120, "the actions on the row: {shown:#?}");
        assert_eq!(shown.iter().filter(|row| row.contains("word")).count(), 2, "prose wraps again at 120: {shown:#?}");
    }

    /// `rows` laid out on a pane `from` columns wide, then the pane shrunk to
    /// `to`: the rows a terminal `to` columns wide then shows, each trimmed.
    fn shrunk(rows: &[Line], from: u16, to: u16) -> Vec<String> {
        use crate::tui::test_screen::{Glyph, TestScreen};
        let mut painter = super::super::painter::Painter::new(Vec::new(), from, 40, 1, false);
        painter.set_height(1);
        painter.insert_history(rows);
        let _ = painter.take_frame();
        painter.resize(to, 40);
        let mut screen = TestScreen::new(to, 40);
        screen.feed(&painter.take_frame());
        (0..screen.rows())
            .map(|row| {
                let text: String = screen
                    .looks(row)
                    .iter()
                    .filter_map(|(glyph, _)| match glyph {
                        Glyph::Blank => Some(' '),
                        Glyph::Narrow(ch) | Glyph::WideHead(ch) => Some(*ch),
                        Glyph::WideTail => None,
                    })
                    .collect();
                text.trim_end().to_string()
            })
            .collect()
    }

    /// A proposed plan's rule keeps one row too when the pane shrinks
    /// (12-03 review): the plan cell builds its rows anew from the
    /// markdown's, and a row laid out to fill its width must stay marked so.
    #[test]
    fn a_proposed_plans_rule_keeps_one_row_when_the_pane_shrinks() {
        let rows = super::super::cells::proposed_plan_cell("One.\n\n---\n\nTwo.", None, 214);
        let shown = shrunk(&rows, 214, 120);
        let rules: Vec<&String> = shown.iter().filter(|row| row.contains('─')).collect();
        assert_eq!(rules.len(), 1, "the rule stands on one row: {shown:#?}");
        assert!(rules[0].chars().count() <= 120, "{shown:#?}");
        assert!(shown.iter().any(|row| row.contains("Two.")), "{shown:#?}");
    }

    /// The turn's end row shrunk past what its padding gives keeps its
    /// verdict and stays one row (12-03 review): at 40 columns it folded in
    /// two, at 44 the verdict was cut to `…` and the actions kept.
    #[test]
    fn a_turns_end_shrunk_past_its_padding_keeps_its_verdict_on_one_row() {
        use super::{turn_separator, TurnEndKind, TurnTally};
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        if !super::super::style::in_fresh_run(&format!(
            "{module}::a_turns_end_shrunk_past_its_padding_keeps_its_verdict_on_one_row"
        )) {
            return;
        }
        super::super::style::init(&crate::preferences::Preferences::default());
        let tally = TurnTally { calls: 3, added: 1, removed: 1, ..TurnTally::default() };
        let end = turn_separator(214, ended_at_epoch(TurnEndKind::Completed, 5), 0, &tally, &["/find", "/diff", "/rewind"], None);
        let clock = super::local_clock(0);
        // 60 and 56 squeeze the row as 44 and 40 did before the verdict grew
        // by 16 columns (`Worked for`, `· done 10:33`, t-165470).
        for narrow in [60_u16, 56] {
            let shown = shrunk(std::slice::from_ref(&end), 214, narrow);
            let rows: Vec<&String> = shown.iter().filter(|row| !row.trim().is_empty()).collect();
            assert_eq!(rows.len(), 1, "{narrow} columns: {shown:#?}");
            assert!(rows[0].starts_with(&format!("✓ Worked for 5s · done {clock} · 3 steps · +1 -1 ctrl+o")), "{narrow} columns: {shown:#?}");
            assert!(rows[0].chars().count() <= usize::from(narrow), "{narrow} columns: {shown:#?}");
        }
    }

    #[test]
    fn the_turn_end_counts_singular_and_plural_steps() {
        use super::{turn_separator, TurnEndKind, TurnTally};
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        if !super::super::style::in_fresh_run(&format!("{module}::the_turn_end_counts_singular_and_plural_steps")) {
            return;
        }
        super::super::style::init(&crate::preferences::Preferences::default());
        let tally = TurnTally { calls: 5, added: 0, removed: 0, ..TurnTally::default() };
        let clock = super::local_clock(0);
        assert_eq!(
            turn_separator(80, ended_at_epoch(TurnEndKind::Completed, 74), 0, &tally, &[], Some(&[])).plain(),
            format!("✓ Worked for 1m 14s · done {clock} · 5 steps")
        );
        let one = TurnTally { calls: 1, added: 0, removed: 0, ..TurnTally::default() };
        assert_eq!(
            turn_separator(80, ended_at_epoch(TurnEndKind::Completed, 3), 0, &one, &[], Some(&[])).plain(),
            format!("✓ Worked for 3s · done {clock} · 1 step")
        );
    }

    /// Bounded `TurnTally`: 1,000 succeeding calls accumulate no history, a
    /// matching retry resolves its own failure, an unrelated tool's later
    /// success never clears an earlier failure, and failures past the fixed
    /// slot cap remain conservatively unresolved.
    #[test]
    fn turn_tally_is_bounded_and_matches_retries_by_tool_and_target() {
        use super::{TurnTally, MAX_OPEN_OUTCOMES};
        use crate::tui::tools::{Explored, Outcome, RetryKey, ToolKind};

        let ok = Outcome { ok: true, declined: false, not_run: false, output: "ok".into(), stderr: String::new(), change: None, exit_code: Some(0) };
        let fail = Outcome { ok: false, declined: false, not_run: false, output: "boom".into(), stderr: String::new(), change: None, exit_code: Some(1) };
        let not_run = Outcome {
            ok: false,
            declined: false,
            not_run: true,
            output: "tool 'write_file' requires workspace-write permission; current mode is read-only. Permission audit: active mode is read-only; required mode is workspace-write.".into(),
            stderr: String::new(),
            change: None,
            exit_code: None,
        };

        let mut tally = TurnTally::default();
        // 1,000 distinct successes never populate `open`.
        for i in 0..1_000 {
            let key = RetryKey::from_tool_kind(&ToolKind::Explore(vec![Explored::Read {
                name: format!("src/file_{i}.rs"),
            }]));
            tally.note_outcome(key, &ok);
        }
        assert_eq!(tally.calls, 1_000);
        assert_eq!(tally.succeeded, 1_000);
        assert_eq!(tally.open.len(), 0);
        assert_eq!(tally.unresolved_failed(), 0);
        assert_eq!(tally.unresolved_not_run(), 0);

        // Unrelated success does NOT clear an earlier failure or non-execution.
        let edit_a = RetryKey::from_tool_kind(&ToolKind::Edit { path: "src/a.rs".into(), writes: None });
        let edit_b = RetryKey::from_tool_kind(&ToolKind::Edit { path: "src/b.rs".into(), writes: None });
        let read_a = RetryKey::from_tool_kind(&ToolKind::Explore(vec![Explored::Read { name: "src/a.rs:1-40".into() }]));
        let run_test = RetryKey::from_tool_kind(&ToolKind::Command { command: "cargo test".into(), background: false });
        let run_status = RetryKey::from_tool_kind(&ToolKind::Command { command: "git status".into(), background: false });

        tally.note_outcome(edit_a, &fail);
        tally.note_outcome(edit_b, &not_run);
        tally.note_outcome(run_test, &fail);
        tally.note_outcome(read_a, &ok);
        tally.note_outcome(run_status, &ok);
        assert_eq!(tally.unresolved_failed(), 2, "unrelated Read/git status must not clear Edit/cargo test failures");
        assert_eq!(tally.unresolved_not_run(), 1, "unrelated success must not clear not-run Edit");
        assert_eq!(tally.retried, 0);

        // Matching retry resolves ONLY its own target.
        let edit_a_dot = RetryKey::from_tool_kind(&ToolKind::Edit { path: "./src/a.rs".into(), writes: None });
        tally.note_outcome(edit_a_dot, &ok);
        assert_eq!(tally.unresolved_failed(), 1, "retrying src/a.rs clears only src/a.rs");
        assert_eq!(tally.unresolved_not_run(), 1);
        assert_eq!(tally.retried, 1);

        // Overflow past MAX_OPEN_OUTCOMES stays bounded and never drops failures.
        let mut capped = TurnTally::default();
        let keys: Vec<_> = (0..(MAX_OPEN_OUTCOMES + 4))
            .map(|i| RetryKey::from_tool_kind(&ToolKind::Command { command: format!("cmd-{i}"), background: false }))
            .collect();
        for &key in &keys {
            capped.note_outcome(key, &fail);
        }
        assert_eq!(capped.open.len(), MAX_OPEN_OUTCOMES);
        assert_eq!(capped.unresolved_failed(), MAX_OPEN_OUTCOMES + 4);
        for &key in &keys {
            capped.note_outcome(key, &ok);
        }
        assert_eq!(capped.open.len(), 0);
        assert_eq!(capped.retried, MAX_OPEN_OUTCOMES);
        assert_eq!(capped.unresolved_failed(), 4, "overflow failures stay conservatively unresolved");
    }

    #[test]
    fn retry_key_keeps_command_targets_generic_input_and_compound_segments() {
        use super::TurnEndKind;
        use crate::tui::tools::{Outcome, ToolKind};
        use runtime::message_stream::{BashResult, ToolResultBody};

        let ids = BlockIdGen::default();
        let run_bash = |ui: &mut super::Ui, id: &str, cmd: &str, exit_code: i32| {
            ui.block(tool_call(&ids, id, "bash", &json!({"command": cmd})));
            ui.block(RenderBlock::ToolResult {
                id: ids.next(),
                tool_call_id: ToolCallId(id.into()),
                is_error: false,
                body: ToolResultBody::Bash(BashResult {
                    exit_code,
                    stdout: if exit_code == 0 { "ok".into() } else { String::new() },
                    stderr: if exit_code == 0 { String::new() } else { "err".into() },
                    truncated: false,
                }),
            });
        };

        // 1. Different script targets under `npm run` must not cancel each other.
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        run_bash(&mut ui, "lint", "npm run lint", 1);
        run_bash(&mut ui, "build", "npm run build", 0);
        let end = ui.turn_summary(4, TurnEndKind::Completed, &[]).plain();
        assert!(end.contains("· 1 failed"), "npm run build must not erase npm run lint failure: {end}");
        assert!(!end.contains("retried"), "{end}");

        // 2. Compound failure `cargo build && cargo test` followed by `cargo test` alone resolves it.
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        run_bash(&mut ui, "both", "cargo build && cargo test", 101);
        run_bash(&mut ui, "test-only", "cargo test", 0);
        let end = ui.turn_summary(4, TurnEndKind::Completed, &[]).plain();
        assert!(end.contains("· 1 retried"), "cargo test retry should resolve failed cargo build && cargo test: {end}");
        assert!(!end.contains("failed"), "{end}");

        // 3. Different package targets (`-p runtime` vs `-p tools`) and paths (`inbox.mjs` vs `window.mjs`).
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        run_bash(&mut ui, "p1", "cargo test -p runtime", 101);
        run_bash(&mut ui, "p2", "cargo test -p tools", 0);
        run_bash(&mut ui, "n1", "node ui/tests/inbox.mjs", 1);
        run_bash(&mut ui, "n2", "node ui/tests/window.mjs", 0);
        let end = ui.turn_summary(4, TurnEndKind::Completed, &[]).plain();
        assert!(end.contains("· 2 failed"), "different package/path targets must stay failed: {end}");
        assert!(!end.contains("retried"), "{end}");

        // 4. Third+ positional targets and targets after `--` stay distinct.
        for (fail_cmd, ok_cmd) in [
            ("uv run pytest tests/a.py", "uv run pytest tests/b.py"),
            ("npx playwright test a.spec", "npx playwright test b.spec"),
            ("cargo test -- test_a", "cargo test -- test_b"),
        ] {
            let mut ui = test_ui();
            ui.view = super::super::style::ConversationView::Turns;
            run_bash(&mut ui, "r1", fail_cmd, 1);
            run_bash(&mut ui, "r2", ok_cmd, 0);
            let end = ui.turn_summary(4, TurnEndKind::Completed, &[]).plain();
            assert!(end.contains("· 1 failed"), "{ok_cmd} must not erase {fail_cmd} failure: {end}");
            assert!(!end.contains("retried"), "{end}");
        }

        // 5. Generic/MCP tool calls keep their input detail in the retry key.
        let mut tally = super::TurnTally::default();
        let fail = Outcome { ok: false, declined: false, not_run: false, output: "err".into(), stderr: String::new(), change: None, exit_code: None };
        let ok = Outcome { ok: true, declined: false, not_run: false, output: "ok".into(), stderr: String::new(), change: None, exit_code: None };
        let call_a = ToolKind::Call { name: "mcp__db__query".into(), detail: "SELECT 1".into() };
        let call_b = ToolKind::Call { name: "mcp__db__query".into(), detail: "SELECT 2".into() };
        tally.note_outcome_for_kind(Some(&call_a), &fail);
        tally.note_outcome_for_kind(Some(&call_b), &ok);
        assert_eq!(tally.unresolved_failed(), 1, "different generic tool input must not clear failure");
        assert_eq!(tally.retried, 0);
        tally.note_outcome_for_kind(Some(&call_a), &ok);
        assert_eq!(tally.unresolved_failed(), 0, "same generic tool input must resolve failure");
        assert_eq!(tally.retried, 1);
    }

    /// One shell step whose result is `result`, in the words zo's own bash
    /// tool hands back, read as the stream reads them.
    fn shell_step(ui: &mut super::Ui, ids: &BlockIdGen, id: &str, command: &str, result: &Value) {
        ui.block(tool_call(ids, id, "bash", &json!({ "command": command })));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId(id.into()),
            is_error: false,
            body: format_tool_result_from_raw("bash", &result.to_string(), false),
        });
    }

    /// The person's step (t-168942): the last `grep` matched nothing, so the
    /// shell ended 1 with nothing on stderr.
    const SEARCHED: &str = "cd tree && grep -n \"turnEnd\" ui/tests/window.mjs | head -20; sed -n 760,830p ui/tests/window.mjs; grep -n \"turnEnd\" ui/shell.js";

    /// What the person's step brought back: one line, then the 1.
    fn found_nothing() -> Value {
        json!({ "stdout": "761:  turnEnd(row);\n", "stderr": "", "returnCodeInterpretation": "exit_code:1" })
    }

    /// The committed row that holds `needle`, as drawn.
    fn history_row<'a>(ui: &'a super::Ui, needle: &str) -> &'a Line {
        ui.pending_history.iter().find(|row| row.plain().contains(needle))
            .unwrap_or_else(|| panic!("no row with {needle}: {:#?}", history(ui)))
    }

    /// A search that found nothing ends 1 (t-168942): `grep`, `rg` and `git
    /// grep` say so when no line matched. The person's turn ended on `· 1
    /// failed` for one, the last piece of a command that only read, though
    /// nothing in it failed. The turn's end row does not count it among the
    /// failed ones. Its row does not say it passed either (t-169195): no
    /// `✓`, which is a 0's, no `✗` and nothing red — the `exit 1` stays,
    /// quiet, after the lines it printed.
    #[test]
    fn a_search_that_found_nothing_is_not_a_failed_step() {
        use super::TurnEndKind;
        use crate::tui::{palette, strings};
        let ids = BlockIdGen::default();
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        shell_step(&mut ui, &ids, "search", SEARCHED, &found_nothing());
        let end = ui.turn_summary(4, TurnEndKind::Completed, &[]).plain();
        let clock = super::local_clock(0);
        assert!(end.starts_with(&format!("✓ Worked for 4s · done {clock} · 1 step")) && !end.contains("failed"), "{end}");
        ui.retire_tool_cell();
        let row = history_row(&ui, "Run(cd tree");
        let text = row.plain();
        assert!(text.contains("1 line · exit 1") && !text.contains(strings::TOOL_DONE) && !text.contains(strings::TOOL_FAILED), "{text}");
        assert!(row.spans.iter().all(|span| span.style.fg != Some(palette::TOOL_FAIL)), "{row:?}");
    }

    /// The full view draws that step by the same judgment (t-169195): its
    /// mark is neither a pass's green nor a failure's red, and its result
    /// keeps the `exit 1`.
    #[test]
    fn a_search_that_found_nothing_keeps_its_code_in_the_full_view() {
        use crate::tui::{palette, style};
        let ids = BlockIdGen::default();
        let mut ui = test_ui();
        ui.view = style::ConversationView::Full;
        shell_step(&mut ui, &ids, "search", SEARCHED, &found_nothing());
        ui.retire_tool_cell();
        let row = history_row(&ui, "Run(cd tree");
        assert!(row.plain().contains("exit 1"), "{:?}", row.plain());
        assert!(row.spans.iter().all(|span| span.style.fg != Some(palette::TOOL_FAIL)), "{row:?}");
        let mark = row.spans.iter().find(|span| span.text == style::glyphs().tool_done).unwrap_or_else(|| panic!("no mark: {row:?}"));
        assert_ne!(mark.style.fg, Some(palette::TOOL_OK), "{row:?}");
    }

    /// A 1 that may be another program's stays a failed step (t-169195): a
    /// pipe under `pipefail`, a search after `&&` behind a command other than
    /// `cd` — a `2>&1` between them changes nothing (t-169435) — a command
    /// under `set -e`, a line that goes on after `\`, a search cut out of
    /// `$(…)` or backticks, and a comment. Each ends the turn on `· 1 failed`,
    /// and its row on `✗ exit 1`.
    #[test]
    fn a_1_that_may_be_another_programs_stays_a_failed_step() {
        use super::TurnEndKind;
        for command in [
            "set -o pipefail; pytest -q | grep passed",
            "test -d build && grep foo build/log",
            "python3 s.py 2>/dev/null && grep foo out.txt",
            "test -d build && cargo test 2>&1 | grep FAILED",
            "set -e; test -d build; grep foo build/log",
            "test -f \\\n  grep",
            "test -d $(echo /missing | grep missing)",
            "test -f `find . | grep foo`",
            "python3 check.py # fail; grep ok",
            "false # fallback | rg foo",
        ] {
            let ids = BlockIdGen::default();
            let mut ui = test_ui();
            ui.view = super::super::style::ConversationView::Turns;
            shell_step(&mut ui, &ids, "step", command, &json!({ "stdout": "", "stderr": "", "returnCodeInterpretation": "exit_code:1" }));
            let end = ui.turn_summary(4, TurnEndKind::Completed, &[]).plain();
            assert!(end.contains(crate::tui::strings::TURN_ENDED_IN) && end.contains("· 1 failed"), "{command}: {end}");
            ui.retire_tool_cell();
            let row = history_row(&ui, "Run(").plain();
            assert!(row.contains("✗ exit 1"), "{command}: {row}");
        }
    }

    /// Ctrl+T draws the record it keeps as the step happens by the same
    /// judgment (t-169195): the step the turn did not count as failed is no
    /// `error` there.
    #[test]
    fn the_transcript_does_not_call_a_search_that_found_nothing_an_error() {
        let ids = BlockIdGen::default();
        let mut ui = test_ui();
        shell_step(&mut ui, &ids, "search", SEARCHED, &found_nothing());
        let mut view = transcript::Transcript::from_shared_entries(std::sync::Arc::clone(&ui.transcript_items), 80);
        let rows: Vec<String> = view.lines(80, 40).iter().map(Line::plain).collect();
        assert!(rows.iter().any(|row| row.contains("turnEnd(row);")), "{rows:#?}");
        assert!(!rows.iter().any(|row| row.contains("⎿ error")), "{rows:#?}");
    }

    /// Every other ending stays a failed step (t-168942): a search's 2, a
    /// search's 1 with words on its stderr, another program's 1 at the end of
    /// a command that searched before it, a search followed by `false`, a
    /// test run's 101, and a search stopped at its time limit.
    #[test]
    fn every_other_ending_stays_a_failed_step() {
        use super::TurnEndKind;
        let ended = |code: i32, stderr: &str| json!({ "stdout": "", "stderr": stderr, "returnCodeInterpretation": format!("exit_code:{code}") });
        let timed_out = json!({ "stdout": "", "stderr": "", "interrupted": true, "returnCodeInterpretation": "timeout" });
        for (command, result) in [
            ("grep -n turnEnd ui/shell.js", ended(2, "")),
            ("grep -rn turnEnd ui", ended(1, "grep: ui/locked: Permission denied")),
            ("grep -rn turnEnd ui | head -5; ls build", ended(1, "")),
            ("grep -n turnEnd ui/shell.js; false", ended(1, "")),
            ("cargo test", ended(101, "test parser ... FAILED")),
            ("grep -rn turnEnd .", timed_out),
        ] {
            let ids = BlockIdGen::default();
            let mut ui = test_ui();
            ui.view = super::super::style::ConversationView::Turns;
            shell_step(&mut ui, &ids, "step", command, &result);
            let end = ui.turn_summary(4, TurnEndKind::Completed, &[]).plain();
            assert!(end.contains(crate::tui::strings::TURN_ENDED_IN) && end.contains("· 1 failed"), "{command}: {end}");
        }
    }

    /// A search that found nothing leaves the retry count as it was
    /// (t-168942): a test run fails, a search finds nothing, the same test
    /// run passes — one step retried, as before, and none failed.
    #[test]
    fn a_search_that_found_nothing_leaves_the_retry_count_as_it_was() {
        use super::TurnEndKind;
        let ids = BlockIdGen::default();
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        let failed = json!({ "stdout": "", "stderr": "test parser ... FAILED", "returnCodeInterpretation": "exit_code:101" });
        let nothing = json!({ "stdout": "", "stderr": "", "returnCodeInterpretation": "exit_code:1" });
        let passed = json!({ "stdout": "test result: ok", "stderr": "" });
        shell_step(&mut ui, &ids, "test", "cargo test", &failed);
        shell_step(&mut ui, &ids, "search", "rg -n turnEnd ui | head -5; rg -n turnEnd crates", &nothing);
        shell_step(&mut ui, &ids, "again", "cargo test", &passed);
        assert_eq!(ui.turn_tally.retried, 1);
        let end = ui.turn_summary(4, TurnEndKind::Completed, &[]).plain();
        assert!(end.contains("· 3 steps") && end.contains("· 1 retried") && !end.contains("failed"), "{end}");
    }

    /// Ctrl+O during a turn turns the view as it does between turns: the
    /// view flips for this session (the saved setting is not touched), the
    /// line that says so is said at once, and the conversation is drawn again
    /// in that view once the turn has ended — the road a theme chosen during
    /// a turn already takes (t-165470).
    #[test]
    fn ctrl_o_during_a_turn_turns_the_view_says_so_and_redraws_after_the_turn() {
        use super::super::style::ConversationView;
        use crate::tui::test_screen::TestScreen;
        let mut ui = test_ui();
        ui.view = ConversationView::Turns;
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(1)));
        let mut screen = TestScreen::new(80, 24);
        assert!(ui.apply_turn_shortcut(Some(super::Action::ToggleView)));
        assert_eq!(ui.view, ConversationView::Full);
        let shown = painted(&mut ui, &mut screen);
        assert!(shown.iter().any(|row| row.contains("full view")), "the line that says the view: {shown:#?}");
        let word = super::super::strings::conversation_view_note(ConversationView::Full);
        assert_eq!(ui.theme_redraw, Some((super::SystemLevel::Info, word)), "drawn again once the turn has ended");
        assert!(ui.apply_turn_shortcut(Some(super::Action::ToggleView)));
        assert_eq!(ui.view, ConversationView::Turns, "and back");
    }

    /// A thinking block still being written when the view turns is one entry
    /// in the Ctrl+T record, whole and in the order it was written, however
    /// many times and whichever way the view turns while it comes. The full
    /// view keeps it in its open cell and the turns view in a buffer of its
    /// own; a turn in the middle recorded the second half first (t-166830).
    #[test]
    fn a_thinking_block_the_view_turns_under_is_recorded_once_whole_and_in_order() {
        use super::super::style::ConversationView;
        const PARTS: [&str; 4] = ["First part of the thought. ", "Second part. ", "Third part. ", "Fourth part."];
        for start in [ConversationView::Full, ConversationView::Turns] {
            for turned in 1..PARTS.len() {
                let mut ui = test_ui();
                ui.view = start;
                let ids = BlockIdGen::default();
                let id = ids.next();
                for (index, part) in PARTS.iter().enumerate() {
                    if (1..=turned).contains(&index) {
                        ui.turn_view_during_turn();
                    }
                    ui.block(RenderBlock::Reasoning { id, text: (*part).to_string(), done: false, signature: None });
                }
                ui.block(RenderBlock::Reasoning { id, text: String::new(), done: true, signature: None });
                ui.block(RenderBlock::TextDelta { id: ids.next(), text: "The answer.\n".to_string(), done: true });
                ui.close_segment();
                ui.flush_transcript_reasoning();
                let thought: Vec<&str> = ui
                    .transcript_items
                    .iter()
                    .filter_map(|entry| match entry {
                        super::transcript::Entry::Reasoning(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(thought, [PARTS.concat().trim()], "from the {start:?} view, turned {turned} times");
            }
        }
    }

    /// A thinking block's one row says how long it took from when it began,
    /// however the view turned while it was written (t-167039): turning back
    /// to the full view opened its row afresh and timed it from then, and a
    /// block begun in the turns view was timed from the turn of the view. The
    /// next block is timed from its own beginning. The test hands the
    /// instants over.
    #[test]
    fn a_thought_says_how_long_it_took_from_its_beginning_however_the_view_turned() {
        use super::super::reveal::set_test_now;
        use super::super::style::ConversationView;
        let began = std::time::Instant::now();
        let at = |seconds: u64| began + Duration::from_secs(seconds);
        let thought = |id, text: &str, done| RenderBlock::Reasoning { id, text: text.to_string(), done, signature: None };
        // The view a block begins in, and the seconds the view turns at.
        for (start, turned_at) in [(ConversationView::Full, &[3_u64, 6][..]), (ConversationView::Turns, &[6][..])] {
            let mut ui = test_ui();
            ui.thinking_line = true;
            ui.view = start;
            let ids = BlockIdGen::default();
            let id = ids.next();
            set_test_now(at(0));
            ui.block(thought(id, "First part. ", false));
            for second in turned_at {
                set_test_now(at(*second));
                ui.turn_view_during_turn();
                ui.block(thought(id, "Another part. ", false));
            }
            set_test_now(at(10));
            ui.block(thought(id, "", true));
            let next = ids.next();
            set_test_now(at(20));
            ui.block(thought(next, "The next one.", false));
            set_test_now(at(25));
            ui.block(thought(next, "", true));
            let rows: Vec<String> = history(&ui)
                .into_iter()
                .filter(|row| row.contains(crate::tui::strings::THOUGHT))
                .collect();
            assert_eq!(rows.len(), 2, "from the {start:?} view: {rows:#?}");
            assert!(rows[0].contains("Thought for 10s"), "from the {start:?} view, timed from its beginning: {rows:#?}");
            assert!(rows[1].contains("Thought for 5s"), "the next block, from its own: {rows:#?}");
        }
    }

    /// The line a turn ends on says what Claude Code's says (t-165470): how
    /// long the turn worked, when it was done, and what it leaves running, as
    /// the running list under the composer counts it.
    #[test]
    fn the_end_line_says_how_long_the_turn_worked_when_it_was_done_and_what_still_runs() {
        let registry = runtime::task_registry::TaskRegistry::default();
        let mut ui = test_ui();
        ui.background_shells = registry.live_background_process_count(Some("session-under-test"));
        let _shell = registry.create_background_process("sleep 30", Some("Wait"), Some("session-under-test"));
        let line = ui.turn_summary(57, super::TurnEndKind::Completed, &[]).plain();
        let lead = format!("{} Worked for 57s · done ", crate::tui::strings::TOOL_DONE);
        assert!(line.starts_with(&lead), "{line}");
        let clock: Vec<char> = line[lead.len()..].chars().take(5).collect();
        assert!(clock.iter().enumerate().all(|(at, ch)| if at == 2 { *ch == ':' } else { ch.is_ascii_digit() }), "{line}");
        assert!(line.contains(" · 1 shell still running"), "{line}");
    }

    /// Honest marks terminal outcomes end-to-end through `Ui::block`, `turns`
    /// folding, `EndRow` redraw (`ctrl+o`), and `Ctrl+T` raw transcript.
    #[test]
    fn honest_marks_terminal_outcomes_cover_failure_not_run_retry_cancel_and_error() {
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        if !super::super::style::in_fresh_run(&format!(
            "{module}::honest_marks_terminal_outcomes_cover_failure_not_run_retry_cancel_and_error"
        )) {
            return;
        }
        super::super::style::init(&crate::preferences::Preferences::default());
        assert_marks_failure_and_retry_outcomes();
        assert_marks_not_run_cancel_and_bg_outcomes();
    }

    #[test]
    fn the_live_result_and_pager_use_the_same_policy_and_shell_evidence() {
        use super::super::tools::ToolOutcomeKind;
        use runtime::message_stream::{BashResult, ToolResultBody};
        let ids = BlockIdGen::default();
        let mut ui = test_ui();
        let result_prefix = crate::tui::style::glyphs().result_first;
        let statuses = [
            ("refused", "Agent", ToolResultBody::Declined { reason: "Keep this task inline".into() }, ToolOutcomeKind::NotRun, format!("{result_prefix}not run Keep this task inline")),
            ("failed", "Bash", ToolResultBody::Bash(BashResult {
                exit_code: 7, stdout: "Permission audit: this is subprocess output".into(), stderr: String::new(), truncated: false,
            }), ToolOutcomeKind::Failed, format!("{result_prefix}error Permission audit:")),
        ];
        for (id, name, body, expected, label) in statuses {
            ui.block(tool_call(&ids, id, name, &json!({})));
            ui.block(RenderBlock::ToolResult { id: ids.next(), tool_call_id: ToolCallId(id.into()), is_error: true, body });
            assert!(matches!(ui.transcript_items.last(), Some(transcript::Entry::Replay(ReplayItem::ToolCall { outcome: Some(kind), .. })) if *kind == expected));
            let mut pager = transcript::Transcript::from_entries(&ui.transcript_items, 100);
            let text = pager.lines(100, 40).iter().map(Line::plain).collect::<Vec<_>>().join("\n");
            assert!(text.contains(&label), "{text}");
        }
    }

    #[allow(clippy::too_many_lines)] // 장면 셋(실패 · 재시도 · 같은 파일의 다른 고침)이 한 묶음.
    fn assert_marks_failure_and_retry_outcomes() {
        use super::{EndRow, ReplayCut, TurnEndKind};
        use crate::tui::palette;
        use core_types::session::{ContentBlock, ConversationMessage};
        use runtime::message_stream::{BashResult, ToolResultBody};

        let edited = |path: &str| {
            json!({
                "filePath": path, "oldString": "a", "newString": "b",
                "structuredPatch": [{"oldStart": 1, "oldLines": 1, "newStart": 1, "newLines": 1, "lines": ["-a", "+b"]}]
            })
            .to_string()
        };

        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        let ids = BlockIdGen::default();
        ui.block(tool_call(&ids, "bash-fail", "bash", &json!({"command": "cargo test"})));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("bash-fail".into()),
            is_error: false,
            body: ToolResultBody::Bash(BashResult {
                exit_code: 101,
                stdout: String::new(),
                stderr: "test parser ... FAILED\n".into(),
                truncated: false,
            }),
        });
        ui.block(RenderBlock::TextDelta {
            id: ids.next(),
            text: "Done! All checks succeeded.".into(),
            done: true,
        });
        let clock = super::local_clock(0);
        let row = ui.turn_summary(5, TurnEndKind::Completed, &["/find", "/diff", "/rewind"]);
        let plain = row.plain();
        assert!(!plain.contains('✓') && !plain.contains("Worked for"), "tool failure must not draw green check: {plain}");
        assert!(plain.starts_with(&format!("⏺ Ended in 5s · done {clock} · 1 step · 1 failed")), "{plain}");
        assert_eq!(row.spans[0].style.fg, Some(palette::NOTICE_WARN));
        let messages = vec![
            ConversationMessage::user_text("run tests"),
            ConversationMessage::assistant(vec![ContentBlock::Text { text: "Done!".into() }]),
        ];
        let cut = ReplayCut::at_end(&messages).expect("cut");
        let saved_tally = std::mem::take(&mut ui.turn_tally);
        ui.keep_end_row(EndRow {
            cut,
            ended: ended_at_epoch(TurnEndKind::Completed, 5),
            agent_count: 0,
            tally: saved_tally,
            checks: Vec::new(),
            actions: true,
        });
        ui.pending_history.clear();
        ui.redraw_end_row(0);
        let redrawn = ui.pending_history.last().expect("redrawn row").plain();
        assert!(redrawn.starts_with(&format!("⏺ Ended in 5s · done {clock} · 1 step · 1 failed")), "{redrawn}");
        let mut tx = super::super::transcript::Transcript::from_entries(&ui.transcript_items, 100);
        let tx_text = tx.lines(100, 30).iter().map(Line::plain).collect::<Vec<_>>().join("\n");
        let result_prefix = crate::tui::style::glyphs().result_first;
        assert!(tx_text.contains(&format!("{result_prefix}error ")) && tx_text.contains("test parser ... FAILED"), "{tx_text}");

        // Same tool/target retry succeeds -> `1 retried`, not `1 failed`.
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        ui.block(tool_call(&ids, "e1", "edit_file", &json!({"path": "src/a.rs", "old_string": "x", "new_string": "b"})));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("e1".into()),
            is_error: true,
            body: format_tool_result_from_raw("edit_file", "old_string not found", true),
        });
        ui.block(tool_call(&ids, "e2", "edit_file", &json!({"path": "src/a.rs", "old_string": "a", "new_string": "b"})));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("e2".into()),
            is_error: false,
            body: format_tool_result_from_raw("edit_file", &edited("src/a.rs"), false),
        });
        ui.retire_tool_cell();
        let rows = history(&ui);
        assert!(rows.iter().any(|r| r.contains("Edit(src/a.rs)") && r.contains("failed")));
        assert!(rows.iter().any(|r| r.contains("Edit(src/a.rs)") && r.contains("+1 -1")));
        let end = ui.turn_summary(4, TurnEndKind::Completed, &[]);
        assert!(end.plain().starts_with(&format!("✓ Worked for 4s · done {clock} · 2 steps · +1 -1 · 1 retried")));
        assert_eq!(end.spans[0].style.fg, Some(palette::TOOL_OK));

        // Another change to the same file is not a retry of the failed one:
        // the failure stays on the head row (PR #29 review, 🟡6).
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        ui.block(tool_call(&ids, "e3", "edit_file", &json!({"path": "src/a.rs", "old_string": "x", "new_string": "c"})));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("e3".into()),
            is_error: true,
            body: format_tool_result_from_raw("edit_file", "old_string not found", true),
        });
        ui.block(tool_call(&ids, "e4", "edit_file", &json!({"path": "src/a.rs", "old_string": "a", "new_string": "d"})));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("e4".into()),
            is_error: false,
            body: format_tool_result_from_raw("edit_file", &edited("src/a.rs"), false),
        });
        ui.retire_tool_cell();
        assert!(history(&ui).iter().any(|r| r.contains("Edit(src/a.rs)") && r.contains("failed")));
        let end = ui.turn_summary(4, TurnEndKind::Completed, &[]);
        assert!(end.plain().starts_with(&format!("⏺ Ended in 4s · done {clock} · 2 steps")) && end.plain().contains("1 failed"), "{}", end.plain());

        // Context-adjusted Edit retry (adding surrounding lines after `not unique`/`not found`)
        // and wrapper-prefixed multi-command test pipeline retry both clear earlier failures.
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        ui.block(tool_call(&ids, "e5", "edit_file", &json!({"path": "src/a.rs", "old_string": "fn f() {}", "new_string": "fn f() { work(); }"})));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("e5".into()),
            is_error: true,
            body: format_tool_result_from_raw("edit_file", "old_string is not unique", true),
        });
        ui.block(tool_call(&ids, "e6", "edit_file", &json!({"path": "src/a.rs", "old_string": "// ctx\nfn f() {}", "new_string": "// ctx\nfn f() { work(); }"})));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("e6".into()),
            is_error: false,
            body: format_tool_result_from_raw("edit_file", &edited("src/a.rs"), false),
        });
        ui.block(tool_call(&ids, "b1", "bash", &json!({"command": "cargo test -p zo-ide --lib tui::"})));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("b1".into()),
            is_error: true,
            body: ToolResultBody::Bash(BashResult {
                exit_code: 101,
                stdout: String::new(),
                stderr: "test failed".into(),
                truncated: false,
            }),
        });
        ui.block(tool_call(&ids, "b2", "bash", &json!({"command": "cd /tmp && zo line run --owner x -- bash -c 'cargo test -p zo-ide --lib tui:: && cargo clippy -p zo-ide'"})));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("b2".into()),
            is_error: false,
            body: ToolResultBody::Bash(BashResult {
                exit_code: 0,
                stdout: "ok".into(),
                stderr: String::new(),
                truncated: false,
            }),
        });
        ui.retire_tool_cell();
        let end = ui.turn_summary(9, TurnEndKind::Completed, &[]);
        assert!(
            end.plain().starts_with(&format!("✓ Worked for 9s · done {clock} · 4 steps · +1 -1 · 2 retried")),
            "recovered edit + wrapped test retries should clear unresolved failures: {}",
            end.plain()
        );
    }

    fn assert_marks_not_run_cancel_and_bg_outcomes() {
        use super::TurnEndKind;
        use crate::tui::palette;
        use runtime::message_stream::types::ToolResultBody;

        let ids = BlockIdGen::default();

        let mut mixed = test_ui();
        mixed.view = super::super::style::ConversationView::Turns;
        mixed.turn_tally = super::TurnTally { calls: 3, overflow_not_run: 1, retried: 1, ..Default::default() };
        let verdict = mixed.turn_summary(3, TurnEndKind::Completed, &[]);
        assert!(verdict.plain().contains("1 not run · 1 retried"), "{}", verdict.plain());
        assert_eq!(verdict.spans[0].style.fg, Some(palette::NOTICE_WARN));
        // Different tool succeeding later must NOT erase an earlier failure.
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        ui.block(tool_call(&ids, "e-bad", "edit_file", &json!({"path": "src/a.rs", "old_string": "x", "new_string": "b"})));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("e-bad".into()),
            is_error: true,
            body: format_tool_result_from_raw("edit_file", "old_string not found", true),
        });
        ui.block(tool_call(&ids, "r-ok", "read_file", &json!({"path": "src/b.rs"})));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("r-ok".into()),
            is_error: false,
            body: format_tool_result_from_raw("read_file", "fn main() {}\n", false),
        });
        ui.retire_tool_cell();
        assert!(history(&ui).iter().any(|r| r.contains("Edit(src/a.rs)") && r.contains("failed")));
        let clock = super::local_clock(0);
        let end = ui.turn_summary(4, TurnEndKind::Completed, &[]);
        assert!(end.plain().starts_with(&format!("⏺ Ended in 4s · done {clock} · 2 steps · 1 failed")));

        // Not executed (permission denied) -> `not run` (amber, NOT green check, NOT red fail).
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Full;
        let deny_reason = "tool 'write_file' requires workspace-write permission; current mode is read-only. Permission audit: active mode is read-only; required mode is workspace-write.";
        ui.block(tool_call(&ids, "w-deny", "write_file", &json!({"path": "src/c.rs", "content": "x"})));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("w-deny".into()),
            is_error: true,
            body: ToolResultBody::NotRun { reason: deny_reason.into() },
        });
        ui.retire_tool_cell();
        let full_lines: Vec<String> = ui.pending_history.iter().map(Line::plain).collect();
        assert!(
            full_lines.iter().any(|l| l.contains("Edit(src/c.rs)") && l.contains("not run")),
            "denied write row should say not run: {full_lines:#?}"
        );
        let end = ui.turn_summary(2, TurnEndKind::Completed, &[]);
        assert_eq!(end.plain(), format!("⏺ Ended in 2s · done {clock} · 1 step · 1 not run"));
        assert_eq!(end.spans[0].style.fg, Some(palette::NOTICE_WARN));
        ui.view = super::super::style::ConversationView::Turns;
        let end = ui.turn_summary(2, TurnEndKind::Completed, &["/find", "/diff", "/rewind"]).plain();
        assert!(end.contains("1 not run") && end.contains("ctrl+o"), "{end}");
        assert!(!end.contains("/find") && !end.contains("/diff") && !end.contains("/rewind"), "{end}");
        let mut tx = super::super::transcript::Transcript::from_entries(&ui.transcript_items, 120);
        let tx_text = tx.lines(120, 30).iter().map(Line::plain).collect::<Vec<_>>().join("\n");
        let result_prefix = crate::tui::style::glyphs().result_first;
        assert!(tx_text.contains(&format!("{result_prefix}not run ")) && tx_text.contains("Permission audit:"), "{tx_text}");

        // Cancelled turn with running + unseated tools -> `Stopped in ... · 2 interrupted`.
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Full;
        ui.block(tool_call(&ids, "run-1", "bash", &json!({"command": "sleep 60"})));
        ui.block(tool_call(&ids, "edit-queued", "edit_file", &json!({"path": "src/d.rs", "old_string": "a", "new_string": "b"})));
        ui.retire_tool_cell();
        ui.retire_unseated_tools();
        let full_lines: Vec<String> = ui.pending_history.iter().map(Line::plain).collect();
        assert!(
            full_lines.iter().any(|l| l.contains("Run(sleep 60)") && l.contains("interrupted")),
            "interrupted command row should say interrupted: {full_lines:#?}"
        );
        let stopped = ui.turn_summary(3, TurnEndKind::Cancelled, &[]);
        assert_eq!(stopped.plain(), format!("⏺ Stopped in 3s · done {clock} · 2 steps · 2 interrupted"));
        let errored = ui.turn_summary(3, TurnEndKind::Error, &[]);
        assert_eq!(errored.plain(), format!("✗ Ended with error in 3s · done {clock} · 2 steps · 2 interrupted"));
        assert_eq!(errored.spans[0].style.fg, Some(palette::TOOL_FAIL));
        let mut tx = super::super::transcript::Transcript::from_entries(&ui.transcript_items, 120);
        let tx_text = tx.lines(120, 30).iter().map(Line::plain).collect::<Vec<_>>().join("\n");
        assert!(tx_text.contains(&format!("{result_prefix}interrupted ")) && tx_text.contains("interrupted before its result"), "{tx_text}");

        // Failed background bash `AgentResult` mid-turn updates `TurnTally`.
        let mut ui = test_ui();
        ui.block(RenderBlock::AgentResult {
            id: ids.next(),
            label: "background bash".into(),
            status: AgentResultStatus::Failed,
            summary: None,
            body: "$ cargo test\n[pid 99]\n[stderr] failed\n[exit 1]".into(),
        });
        let bg_end = ui.turn_summary(6, TurnEndKind::Completed, &[]);
        assert_eq!(bg_end.plain(), format!("⏺ Ended in 6s · done {clock} · 1 step · 1 failed"));
    }

    #[test]
    fn successful_spawn_results_count_once_and_failed_spawns_do_not() {
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        for (call_id, is_error) in [("agent-ok", false), ("agent-failed", true)] {
            let input = json!({
                "name": call_id,
                "subagent_type": "worker",
                "description": "inspect the footer"
            });
            let preview = preview_tool_input("Agent", &input);
            let summary = preview_summary(&preview);
            ui.block(RenderBlock::ToolCall {
                id: ids.next(),
                tool_call_id: ToolCallId(call_id.to_string()),
                name: "Agent".to_string(),
                summary,
                preview,
                input_print: None,
                status: ToolCallStatus::Running,
            });
            ui.block(RenderBlock::ToolResult {
                id: ids.next(),
                tool_call_id: ToolCallId(call_id.to_string()),
                is_error,
                body: format_tool_result_from_raw(
                    "Agent",
                    if is_error { "spawn failed" } else { r#"{"status":"running"}"# },
                    is_error,
                ),
            });
        }

        assert_eq!(ui.turn_agent_count, 1);
    }

    /// An `Advisor` call carries the session's advisor model from the moment
    /// it starts, and a turn it advised in ends on a row that says who
    /// advised (v2 PR 5); a refused call names no one.
    #[test]
    fn a_turn_the_advisor_answered_in_names_it_on_the_row_it_ends_on() {
        let mut ui = test_ui();
        ui.advisor_model = Some(tools::HelperModel { model: "sample/top".to_string(), effort: Some("high".to_string()) });
        let ids = BlockIdGen::default();
        for (call_id, is_error) in [("advice-refused", true), ("advice", false)] {
            let preview = preview_tool_input("Advisor", &json!({}));
            let summary = preview_summary(&preview);
            ui.block(RenderBlock::ToolCall {
                id: ids.next(),
                tool_call_id: ToolCallId(call_id.to_string()),
                name: "Advisor".to_string(),
                summary,
                preview,
                input_print: None,
                status: ToolCallStatus::Running,
            });
            let raw = r#"{"advisor":{"model":"sample/top","effort":"high"},"advice":"Looks right."}"#;
            ui.block(RenderBlock::ToolResult {
                id: ids.next(),
                tool_call_id: ToolCallId(call_id.to_string()),
                is_error,
                body: format_tool_result_from_raw("Advisor", if is_error { "advice refused" } else { raw }, is_error),
            });
        }

        assert_eq!(ui.turn_tally.roles, vec!["advisor sample/top high".to_string()]);
    }

    /// The advisor a row and the turn's line name is the one that answered,
    /// as its result says — `auto` turned into a model — and a call made
    /// while an advisor chosen mid-turn waits for the turn to end names none
    /// until it answers (review t-147804, 11).
    #[test]
    fn the_advisor_named_is_the_one_that_answered() {
        let mut ui = test_ui();
        ui.advisor_model = Some(tools::HelperModel { model: "auto".to_string(), effort: Some("max".to_string()) });
        let ids = BlockIdGen::default();
        let announce = |ui: &mut super::Ui, call_id: &str| {
            let preview = preview_tool_input("Advisor", &json!({}));
            let summary = preview_summary(&preview);
            ui.block(RenderBlock::ToolCall {
                id: ids.next(),
                tool_call_id: ToolCallId(call_id.to_string()),
                name: "Advisor".to_string(),
                summary,
                preview,
                input_print: None,
                status: ToolCallStatus::Running,
            });
        };
        announce(&mut ui, "advice");
        let raw = r#"{"advisor":{"model":"sample/top","effort":"max"},"advice":"Looks right."}"#;
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("advice".to_string()),
            is_error: false,
            body: format_tool_result_from_raw("Advisor", raw, false),
        });
        assert_eq!(ui.turn_tally.roles, vec!["advisor sample/top max".to_string()]);
        ui.flush_tool_cell();
        let history: Vec<String> = ui.pending_history.iter().map(Line::plain).collect();
        assert!(history.iter().any(|row| row.contains("Advisor(sample/top max)")), "{history:#?}");

        ui.deferred.push(super::Deferred::Choice(super::Choice::Model(crate::session::model_setup::ModelSetup {
            chose_lead: false,
            chose_helper: false,
            model: ui.model.clone(),
            effort: crate::session::plain_session::DEFAULT_EFFORT,
            helper: None,
            scope: ui.selection_scope,
            chose_advisor: true,
            advisor: Some(tools::HelperModel { model: "sample/other".to_string(), effort: None }),
        })));
        ui.advisor_model = Some(tools::HelperModel { model: "sample/other".to_string(), effort: None });
        announce(&mut ui, "advice-2");
        assert!(
            matches!(ui.tools.get("advice-2").map(|pending| &pending.kind), Some(super::ToolKind::Advisor { model: None })),
            "the call runs on the advisor the turn began with"
        );

        let second = crate::session::model_setup::ModelSetup {
            chose_lead: false,
            chose_helper: true,
            model: ui.model.clone(),
            effort: crate::session::plain_session::DEFAULT_EFFORT,
            helper: Some(tools::HelperModel { model: "sample/helper".to_string(), effort: None }),
            scope: ui.selection_scope,
            chose_advisor: false,
            advisor: Some(tools::HelperModel { model: "sample/other".to_string(), effort: None }),
        };
        ui.queue_deferred_choice(second);
        let choices: Vec<&crate::session::model_setup::ModelSetup> = ui.deferred.iter().filter_map(|item| match item {
            super::Deferred::Choice(super::Choice::Model(setup)) => Some(setup),
            _ => None,
        }).collect();
        assert_eq!(choices.len(), 1, "consecutive Deferred::Choice entries coalesce");
        assert!(choices[0].chose_advisor && choices[0].chose_helper);
    }

    /// The sidekick is what the helper's own record says, not a model name
    /// that matches: with the lead and the helper on one model, a reviewer on
    /// that model is no sidekick; and a helper that finished before any row
    /// of it came is named from its result (review t-147804, 11).
    #[test]
    fn the_sidekick_is_the_helpers_own_record_not_a_matching_model() {
        let mut ui = test_ui();
        ui.helper_model = Some(tools::HelperModel { model: "sample/one".to_string(), effort: None });
        let ids = BlockIdGen::default();
        announce_agent(&mut ui, &ids, "toolu_review", "review the change");
        let mut reviewer = running_helper("agent-review", "review the change", "Read · src/lib.rs", 1, 3);
        reviewer.tool_call_id = Some("toolu_review".to_string());
        reviewer.model = Some("sample/one".to_string());
        ui.set_subagent_progress(vec![reviewer]);
        assert!(
            ui.tool_cell.as_ref().and_then(|cell| cell.spawn_sidekick("toolu_review")).is_none(),
            "the same model, on a road of its own"
        );

        announce_agent(&mut ui, &ids, "toolu_quick", "implement the rule");
        let finished = json!({
            "status": "completed",
            "subagentType": "general-purpose",
            "result": "Done.",
            "sidekick": {"model": "sample/one", "effort": "low"},
        })
        .to_string();
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("toolu_quick".to_string()),
            is_error: false,
            body: format_tool_result_from_raw("Agent", &finished, false),
        });
        assert_eq!(ui.turn_tally.roles, vec!["sidekick sample/one".to_string()]);
    }

    /// A read and a delegation announced in one batch must both survive: the
    /// viewport has one live slot, and whichever took it used to close the
    /// other as failed. The delegation keeps the slot because its helper runs
    /// for minutes and the row is the only sign it is alive.
    #[test]
    fn a_read_announced_beside_a_delegation_costs_neither_its_cell() {
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        let announce = |ui: &mut super::Ui, call_id: &str, name: &str, input: serde_json::Value| {
            let preview = preview_tool_input(name, &input);
            let summary = preview_summary(&preview);
            ui.block(RenderBlock::ToolCall {
                id: ids.next(),
                tool_call_id: ToolCallId(call_id.to_string()),
                name: name.to_string(),
                summary,
                preview,
                input_print: None,
                status: ToolCallStatus::Running,
            });
        };

        announce(
            &mut ui,
            "spawn-1",
            "Agent",
            json!({ "name": "scout", "description": "inspect the footer" }),
        );
        assert!(
            ui.tool_cell.as_ref().is_some_and(super::ToolGroup::is_spawning),
            "the delegation opens the live cell"
        );

        announce(&mut ui, "read-1", "Read", json!({ "path": "src/main.rs" }));
        let cell = ui.tool_cell.as_ref().expect("the delegation keeps the slot");
        assert!(cell.is_spawning(), "the read must not evict a live helper");
        assert!(cell.is_active(), "and it must not close it as failed");
        assert!(cell.contains_call("spawn-1"));
    }

    /// An `Agent` call announced the way the turn announces one.
    fn announce_agent(ui: &mut super::Ui, ids: &BlockIdGen, call_id: &str, description: &str) {
        let input = json!({
            "description": description,
            "prompt": "Read the parser and report.",
            "subagent_type": "general-purpose"
        });
        let preview = preview_tool_input("Agent", &input);
        let summary = preview_summary(&preview);
        ui.block(RenderBlock::ToolCall {
            id: ids.next(),
            tool_call_id: ToolCallId(call_id.to_string()),
            name: "Agent".to_string(),
            summary,
            preview,
            input_print: None,
            status: ToolCallStatus::Running,
        });
    }

    /// t-69472: a finished helper's cell says where its whole report is. Its
    /// live row named the file it writes (the manifest's `outputFile`), and
    /// the `Completed` cell's body names that file on one line after the
    /// answer's preview. The body stays within the five rows a terminal that
    /// does not know the fold markers shows open, at any width.
    #[test]
    fn a_finished_helpers_cell_names_its_report_file_in_five_rows_at_most() {
        let report = "/workspace/.zo/agents/agent-c69472.md";
        let answer = format!(
            "C69472 helper report: {}",
            "the parser reads its tokens in three passes and keeps the spans. ".repeat(8)
        );
        let finished = json!({
            "agentId": "agent-c69472",
            "name": "survey-the-parser",
            "subagentType": "general-purpose",
            "status": "completed",
            "result": answer,
            "structured": null,
            "error": null,
            "summary": "4 tool uses · 12s",
            "outputFile": report,
        })
        .to_string();
        for cols in [120, 40] {
            let mut ui = test_ui();
            ui.resize(cols, 24);
            ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(12)));
            let ids = BlockIdGen::default();
            announce_agent(&mut ui, &ids, "toolu_c69472", "survey the parser");
            let mut helper = running_helper("agent-c69472", "survey the parser", "Read · src/parser.rs", 4, 12);
            helper.tool_call_id = Some("toolu_c69472".to_string());
            helper.report = Some(std::path::PathBuf::from(report));
            ui.set_subagent_progress(vec![helper]);
            // The helper is done: the live rows no longer name it.
            ui.set_subagent_progress(Vec::new());
            ui.block(RenderBlock::ToolResult {
                id: ids.next(),
                tool_call_id: ToolCallId("toolu_c69472".to_string()),
                is_error: false,
                body: format_tool_result_from_raw("Agent", &finished, false),
            });
            // The finished cell goes to history with the turn's next cell.
            ui.flush_tool_cell();

            let history: Vec<String> = ui.pending_history.iter().map(Line::plain).collect();
            // The body is the answer's preview and what follows it: a narrow
            // row hangs the rest of its target above it first.
            let preview = history
                .iter()
                .position(|row| row.starts_with(&format!("{}Completed - C69472 helper report", crate::tui::style::glyphs().result_first)))
                .unwrap_or_else(|| panic!("the answer's preview is not in the cell at {cols} columns: {history:#?}"));
            let body = &history[preview..];
            let said: String = body.iter().map(|row| row.trim()).collect();
            assert!(
                said.contains(report),
                "the body names the report file at {cols} columns: {body:#?}"
            );
            assert!(
                body.len() <= 5,
                "the body is {} rows at {cols} columns: {body:#?}",
                body.len()
            );
        }
    }

    /// t-69472: inside ZeroCode a general-purpose `Agent` call opens a ledger
    /// worker — a CLI of its own in a window tab of its own — and its spawn
    /// cell stood empty for as long as it ran. The turn's watcher now hands
    /// the screen its row, and the row says what the parent can know of it:
    /// the helper, its model, how long it has run, and that it runs in its own
    /// tab. A helper of this process keeps its full row beside it.
    #[test]
    fn a_ledger_workers_row_stands_in_its_spawn_cell() {
        let mut ui = test_ui();
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(95)));
        let ids = BlockIdGen::default();
        announce_agent(&mut ui, &ids, "toolu_ledger", "survey the parser");
        announce_agent(&mut ui, &ids, "toolu_inline", "read the lexer");
        let mut ledger = running_helper("agent-ledger", "survey the parser", "working", 0, 95);
        ledger.tool_call_id = Some("toolu_ledger".to_string());
        ledger.model = Some("claude-opus-5-5".to_string());
        ledger.pane = Some("%9".to_string());
        ledger.ledger = true;
        let mut inline = running_helper("agent-inline", "read the lexer", "Read · src/lexer.rs", 3, 40);
        inline.tool_call_id = Some("toolu_inline".to_string());
        ui.set_subagent_progress(vec![inline, ledger]);

        let cell = ui.tool_cell.as_ref().expect("the spawns keep the live cell");
        let rows: Vec<String> = cell.lines(120, Duration::ZERO).iter().map(Line::plain).collect();
        assert!(
            rows.iter().any(|row| row
                == &format!("{}survey the parser · claude-opus-5-5 · 1m 35s · running in its own tab", crate::tui::style::glyphs().result_first)),
            "the ledger worker's row stands in its spawn cell: {rows:#?}"
        );
        assert!(
            rows.iter().any(|row| row.starts_with(&format!("{}read the lexer · 3 tool uses · 40s", crate::tui::style::glyphs().result_first))),
            "the helper of this process keeps its row: {rows:#?}"
        );
    }

    /// t-69472: the interactive TUI detaches an `Agent` call by default, so
    /// its spawn cell is done at once and a running helper's row stands under
    /// the Working line instead. A ledger worker's does too: the wave counts
    /// it, and its row says what its parent can know of it.
    #[test]
    fn a_detached_ledger_workers_row_stands_under_the_working_line() {
        let mut ui = test_ui();
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(95)));
        let mut ledger = running_helper("agent-ledger", "survey the parser", "working", 0, 95);
        ledger.tool_call_id = Some("toolu_ledger".to_string());
        ledger.model = Some("claude-opus-5-5".to_string());
        ledger.pane = Some("%9".to_string());
        ledger.ledger = true;
        let mut inline = running_helper("agent-inline", "read the lexer", "Read · src/lexer.rs", 3, 40);
        inline.tool_call_id = Some("toolu_inline".to_string());
        ui.set_subagent_progress(vec![inline, ledger]);

        let details = &ui.status.as_ref().expect("working status").details;
        assert_eq!(
            details.first().map(String::as_str),
            Some("agents 2 · running 2 · done 0"),
            "the wave counts the ledger worker: {details:#?}"
        );
        assert!(
            details
                .iter()
                .any(|row| row == "survey the parser · claude-opus-5-5 · 1m 35s · running in its own tab"),
            "the ledger worker's row stands under the Working line: {details:#?}"
        );
        assert!(
            details.iter().any(|row| row.starts_with("read the lexer · 3 tool uses · 40s")),
            "the helper of this process keeps its row: {details:#?}"
        );
    }

    /// A ledger worker that stopped — went quiet, a failed turn, its window's
    /// last automatic resume — looked like one at work (t-146919: six of
    /// seven lost workers had stopped before their tabs closed). Its row
    /// says the last stop the ledger recorded and how long ago, beside the
    /// rest, in the same words and colour.
    #[test]
    fn a_stopped_ledger_workers_row_says_how_and_since_when() {
        let mut ui = test_ui();
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(95)));
        let mut ledger = running_helper("agent-ledger", "survey the parser", "working", 0, 95);
        ledger.model = Some("claude-opus-5-5".to_string());
        ledger.ledger = true;
        ledger.ledger_stop = Some(("went_quiet".to_string(), Duration::from_secs(180)));
        ui.set_subagent_progress(vec![ledger]);

        let details = &ui.status.as_ref().expect("working status").details;
        assert!(
            details
                .iter()
                .any(|row| row == "survey the parser · went quiet 3m 00s ago · claude-opus-5-5 · 1m 35s · running in its own tab"),
            "{details:#?}"
        );
    }

    /// Everything the frame put on screen, without its colours and cursor
    /// moves — what a person reads.
    fn plain_frame(frame: &str) -> String {
        let mut out = String::new();
        let mut chars = frame.chars();
        while let Some(ch) = chars.next() {
            if ch != '\u{1b}' {
                out.push(ch);
                continue;
            }
            match chars.next() {
                Some('[') => {
                    for ch in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&ch) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    // OSC: up to BEL or ST.
                    let mut last = None;
                    for ch in chars.by_ref() {
                        if ch == '\u{7}' || (last == Some('\u{1b}') && ch == '\\') {
                            break;
                        }
                        last = Some(ch);
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// Four edits announced before a `bash` in one batch were committed as
    /// `✘ Failed to apply patch` — four `✘ path` rows with no reason — the
    /// moment the `bash` was announced, and their results, every one
    /// `is_error: false`, arrived to a cell already in history and were
    /// dropped (2026-09-07 23:43, the lotto session, t-3063). zo announces a
    /// batch before any result, so the announce of another kind must wait
    /// for the running cell, never close it.
    #[test]
    fn edits_announced_before_a_bash_are_never_closed_as_failed_by_its_announce() {
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        let edited = |path: &str| {
            json!({
                "filePath": path, "oldString": "a", "newString": "b",
                "structuredPatch": [{"oldStart": 1, "oldLines": 1, "newStart": 1, "newLines": 1, "lines": ["-a", "+b"]}]
            })
            .to_string()
        };

        ui.block(tool_call(&ids, "edit-1", "edit_file", &json!({"path": "src/a.rs", "old_string": "a", "new_string": "b"})));
        ui.block(tool_call(&ids, "edit-2", "MultiEdit", &json!({"path": "src/b.rs", "edits": [{"old_string": "a", "new_string": "b"}]})));
        ui.block(tool_call(&ids, "bash-1", "bash", &json!({"command": "cargo test", "timeout": 1000})));
        let cell = ui.tool_cell.as_ref().expect("the edits keep the live cell");
        assert!(cell.is_editing() && cell.is_active(), "the bash announce closed the edits");
        assert!(cell.contains_call("edit-1") && cell.contains_call("edit-2"));
        assert_eq!(ui.unseated.iter().map(|call| call.id.as_str()).collect::<Vec<_>>(), ["bash-1"], "the bash waits for the cell");
        assert!(ui.pending_history.is_empty(), "nothing was committed by an announce");

        for (call, name, path) in [("edit-1", "edit_file", "src/a.rs"), ("edit-2", "MultiEdit", "src/b.rs")] {
            ui.block(RenderBlock::ToolResult {
                id: ids.next(),
                tool_call_id: ToolCallId(call.to_string()),
                is_error: false,
                body: format_tool_result_from_raw(name, &edited(path), false),
            });
        }
        // The edits are done: the bash takes the slot, the edits go to history.
        let cell = ui.tool_cell.as_ref().expect("the bash holds the live cell now");
        assert!(cell.contains_call("bash-1") && cell.is_active(), "the bash was not seated");
        assert!(ui.unseated.is_empty());

        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("bash-1".to_string()),
            is_error: false,
            body: format_tool_result_from_raw("bash", r#"{"stdout": "ok", "stderr": "", "exit_code": 0}"#, false),
        });
        let frame = plain_frame(&finish_tool_frame(&mut ui));
        assert!(!frame.contains("Failed to apply patch"), "{frame}");
        assert!(!frame.contains(crate::tui::strings::TOOL_FAILED_RESULT), "{frame}");
        assert_eq!(frame.matches(&format!("{} Edit(", crate::tui::style::glyphs().tool_done)).count(), 2, "{frame}");
        let edited_at = frame.find(&format!("{} Edit(", crate::tui::style::glyphs().tool_done)).unwrap_or_else(|| panic!("{frame}"));
        let ran_at = frame.find(&format!("{} Run(cargo test)", crate::tui::style::glyphs().tool_done)).unwrap_or_else(|| panic!("{frame}"));
        assert!(edited_at < ran_at, "the edits stand before the command that followed them: {frame}");
    }

    /// The other order: a command still running when an edit is announced.
    /// The edit waits too; its result lands as its own cell while the
    /// command keeps the slot, so neither is ever drawn red for the other.
    #[test]
    fn an_edit_announced_beside_a_running_command_costs_neither_its_cell() {
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        ui.block(tool_call(&ids, "bash-1", "bash", &json!({"command": "cargo test", "timeout": 1000})));
        ui.block(tool_call(&ids, "edit-1", "edit_file", &json!({"path": "src/a.rs", "old_string": "a", "new_string": "b"})));
        let cell = ui.tool_cell.as_ref().expect("the command keeps the live cell");
        assert!(cell.contains_call("bash-1") && cell.is_active(), "the edit announce closed the command");
        assert_eq!(ui.unseated.iter().map(|call| call.id.as_str()).collect::<Vec<_>>(), ["edit-1"]);

        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("edit-1".to_string()),
            is_error: false,
            body: format_tool_result_from_raw(
                "edit_file",
                &json!({"filePath": "src/a.rs", "oldString": "a", "newString": "b",
                    "structuredPatch": [{"oldStart": 1, "oldLines": 1, "newStart": 1, "newLines": 1, "lines": ["-a", "+b"]}]}).to_string(),
                false,
            ),
        });
        assert!(ui.unseated.is_empty(), "a result that came first needs no seat");
        let cell = ui.tool_cell.as_ref().expect("the command still holds the live cell");
        assert!(cell.contains_call("bash-1") && cell.is_active());

        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("bash-1".to_string()),
            is_error: false,
            body: format_tool_result_from_raw("bash", r#"{"stdout": "ok", "stderr": "", "exit_code": 0}"#, false),
        });
        let frame = plain_frame(&finish_tool_frame(&mut ui));
        assert!(!frame.contains(crate::tui::strings::TOOL_FAILED_RESULT), "{frame}");
        assert!(
            frame.lines().any(|row| row.starts_with(&format!("{} Edit(src/a.rs)", crate::tui::style::glyphs().tool_done)) && row.trim_end().ends_with("+1 -1")),
            "{frame}"
        );
        assert!(frame.contains(&format!("{} Run(cargo test)", crate::tui::style::glyphs().tool_done)), "{frame}");
    }

    /// Finished helpers no longer occupy the working detail, even while the
    /// parent turn continues. Their identities remain in the turn's history.
    #[test]
    fn completed_helpers_leave_the_working_line_when_their_wave_ends() {
        let mut ui = test_ui();
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(1897)));
        ui.set_subagent_progress(vec![running_helper("agent-a", "stage-art", "Read · src/a.rs", 3, 9)]);
        ui.set_subagent_progress(Vec::new());
        assert!(ui.status.as_ref().expect("working status").details.is_empty());

        // The turn ends: the status goes first (`run_turn`'s end), and the
        // bottom pane it drew goes with it.
        ui.status = None;
        assert!(ui.subagent_wave.seen.contains_key("agent-a"), "the wave still remembers the helper");
        let composer = crate::tui::composer::Composer::new();
        let frame = crate::tui::view::Frame {
            composer: &composer,
            effort_tier: None,
            permission: None,
            status_line: None,
            now: std::time::Instant::now(),
            status: ui.status.as_ref(),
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
            model: "test-model",
            effort: "",
            model_note: None,
            cwd: "/test",
            context_left: None,
            context_used_tokens: None,
            live_tasks: &[],
            plan_mode: false,
            goal_status: None,
            loop_status: None,
            width: 80,
            max_rows: 23,
            max_height: 23,
        };
        let (rows, _) = crate::tui::view::build(&frame);
        assert!(
            rows.iter().all(|row| !row.plain().contains("agents 1")),
            "{:?}",
            rows.iter().map(Line::plain).collect::<Vec<_>>()
        );
    }

    #[test]
    fn partial_helper_completion_stays_visible_and_new_helpers_reopen_the_summary() {
        let mut ui = test_ui();
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(20)));
        let helper = |id| running_helper(id, "inspect", "Read · src/a.rs", 1, 2);
        let mut ledger = helper("ledger-a");
        ledger.ledger = true;
        ui.set_subagent_progress(vec![ledger, helper("native-b")]);
        assert!(
            ui.subagent_progress.iter().any(|row| row.agent_id == "ledger-a" && row.ledger),
            "unified Alt+A roster retains ledger workers instead of partitioning them out"
        );
        ui.set_subagent_progress(vec![helper("native-b")]);
        assert_eq!(
            ui.status.as_ref().unwrap().details.first().map(String::as_str),
            Some("agents 2 · running 1 · done 1")
        );
        assert!(
            ui.status.as_ref().unwrap().details.iter().any(|row| row == "✓ inspect"),
            "finished helper stays sticky while sibling still runs: {:?}",
            ui.status.as_ref().unwrap().details
        );
        ui.set_subagent_progress(Vec::new());
        assert!(ui.status.as_ref().unwrap().details.is_empty());
        assert_eq!(ui.subagent_wave.seen.len(), 2);
        ui.set_subagent_progress(vec![helper("native-c")]);
        assert_eq!(
            ui.status.as_ref().unwrap().details.first().map(String::as_str),
            Some("agents 3 · running 1 · done 2")
        );
    }

    #[test]
    fn idle_footer_shows_running_agent_chip_when_idle_and_none_when_zero() {
        let mut ui = test_ui();
        assert_eq!(ui.footer_hints().running_agents, 0);
        ui.set_subagent_progress(vec![running_helper("agent-1", "scan", "Read · a.rs", 1, 5)]);
        assert_eq!(ui.footer_hints().running_agents, 1);
        ui.status = Some(crate::tui::view::Status::working(Duration::from_secs(5)));
        assert_eq!(ui.footer_hints().running_agents, 0, "busy working indicator already lists running agents");
    }

    #[test]
    fn footer_effort_shows_active_resolved_level_beside_smart_only_while_running() {
        let mut ui = test_ui();
        ui.effort = "smart".to_string();
        ui.active_effort = Some(api::EffortLevel::Max);
        assert_eq!(ui.footer_effort(), "smart", "idle footer must keep static token");

        ui.status = Some(crate::tui::view::Status::working(Duration::ZERO));
        assert_eq!(ui.footer_effort(), "smart → max");

        ui.fast = true;
        assert_eq!(ui.footer_effort(), "smart → max fast");

        ui.fast = false;
        ui.effort = "high".to_string();
        ui.active_effort = Some(api::EffortLevel::High);
        assert_eq!(ui.footer_effort(), "high", "static effort pin does not repeat");

        ui.effort = "smart".to_string();
        ui.active_effort = Some(api::EffortLevel::Xhigh);
        ui.show_choice(Some("sample/top"), crate::effort::Effort::Max);
        assert_eq!(ui.active_effort, None);

        ui.active_effort = Some(api::EffortLevel::Xhigh);
        ui.reset_conversation();
        assert_eq!(ui.active_effort, None);
    }

    #[test]
    fn worktree_context_is_measured_from_git_and_detached_heads_are_silent() {
        use super::worktree_context;
        use std::process::Command;

        let repository = tempfile::tempdir().expect("temp repository");
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .args(args)
                .current_dir(repository.path())
                .status()
                .expect("run git");
            assert!(status.success(), "git {args:?} failed with {status}");
        };
        git(&["init", "--quiet", "--initial-branch=main"]);
        git(&["config", "user.name", "ZeroCode Test"]);
        git(&["config", "user.email", "test@zerocode.invalid"]);
        std::fs::write(repository.path().join("seed"), "seed\n").expect("write seed");
        git(&["add", "seed"]);
        git(&["commit", "--quiet", "-m", "seed"]);
        assert_eq!(worktree_context(repository.path()), None);

        git(&["checkout", "--quiet", "-b", "wt/task"]);
        assert_eq!(worktree_context(repository.path()), None);
        git(&["config", "branch.wt/task.base", "main"]);

        assert_eq!(worktree_context(repository.path()).as_deref(), Some("wt/task ← main"));

        git(&["checkout", "--quiet", "--detach"]);
        assert_eq!(worktree_context(repository.path()), None);
    }

    #[test]
    fn startup_quit_controls_do_not_arm_or_exit_the_empty_composer() {
        use super::{test_ui, KeyCode, KeyEvent, KeyModifiers};
        use std::time::{Duration, Instant};

        let mut ui = test_ui();
        ui.startup_quit_grace_until = Some(Instant::now() + Duration::from_secs(1));
        let ctrl = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL);

        let _ = ui.idle_key(ctrl('c'));
        let _ = ui.idle_key(ctrl('c'));
        let _ = ui.idle_key(ctrl('d'));

        assert_eq!(ui.exit, None, "a launch-time quit control ended the session");
        assert_eq!(
            ui.last_interrupt, None,
            "a launch-time ctrl-c armed the later human quit gesture"
        );
    }

    #[test]
    fn ctrl_c_twice_keeps_codex_quit_semantics_after_startup_grace() {
        use super::{test_ui, ExitReason, KeyCode, KeyEvent, KeyModifiers};

        let mut ui = test_ui();
        ui.startup_quit_grace_until = None;
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);

        let _ = ui.idle_key(ctrl_c);
        let _ = ui.idle_key(ctrl_c);

        assert_eq!(ui.exit, Some(ExitReason::UserExit));
    }

    /// codex binds image paste to ctrl+v and ctrl+alt+v (`keymap.rs`:
    /// `fixed.paste_image`). Alt on its own must keep typing its character —
    /// on macOS Option+V is `√`, and a person who wants that glyph would
    /// otherwise get a clipboard probe instead.
    #[test]
    fn image_paste_needs_control_and_never_alt_alone() {
        use super::{keymap, Action, KeyCode, KeyEvent, KeyModifiers};

        let paste = |ch, modifiers| {
            keymap::match_shortcut(&KeyEvent::new(KeyCode::Char(ch), modifiers), false, true)
                == Some(Action::PasteImage)
        };
        assert!(paste('v', KeyModifiers::CONTROL));
        assert!(paste('v', KeyModifiers::CONTROL | KeyModifiers::ALT));
        assert!(paste('V', KeyModifiers::CONTROL));
        assert!(!paste('v', KeyModifiers::ALT));
        assert!(!paste('v', KeyModifiers::NONE));
        assert!(!paste('c', KeyModifiers::CONTROL));
    }

    #[test]
    fn agents_overview_uses_codex_alt_a_without_stealing_ctrl_a() {
        use super::{agents, KeyCode, KeyEvent, KeyModifiers};

        let key = |ch, modifiers| KeyEvent::new(KeyCode::Char(ch), modifiers);
        assert!(agents::is_open_key(&key('a', KeyModifiers::ALT)));
        assert!(agents::is_open_key(&key(
            'A',
            KeyModifiers::ALT | KeyModifiers::SHIFT
        )));
        assert!(!agents::is_open_key(&key('a', KeyModifiers::CONTROL)));
        assert!(!agents::is_open_key(&key(
            'a',
            KeyModifiers::CONTROL | KeyModifiers::ALT
        )));
    }

    use std::io::Write;

    use super::load_submission_images;

    #[test]
    fn submitted_png_paths_become_runtime_image_blocks() {
        let mut image = tempfile::NamedTempFile::new().expect("temporary png");
        image.write_all(&[0, 1, 2]).expect("write png bytes");
        let images = load_submission_images(&[image.path().to_path_buf()]).expect("read png");
        assert_eq!(images, vec![("image/png".to_string(), "AAEC".to_string())]);
    }

    /// The turn ends on what it did, not only on how long it took (t-48216):
    /// `── 57s · 3 steps · +2 -2 ──…`, the rule running to the edge.
    #[test]
    fn the_turn_summary_counts_the_calls_and_the_changed_lines() {
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        let edited = |path: &str| {
            json!({
                "filePath": path, "oldString": "a", "newString": "b",
                "structuredPatch": [{"oldStart": 1, "oldLines": 1, "newStart": 1, "newLines": 1, "lines": ["-a", "+b"]}]
            })
            .to_string()
        };
        for (call, path) in [("edit-1", "src/a.rs"), ("edit-2", "src/b.rs")] {
            ui.block(tool_call(&ids, call, "edit_file", &json!({"path": path, "old_string": "a", "new_string": "b"})));
            ui.block(RenderBlock::ToolResult {
                id: ids.next(),
                tool_call_id: ToolCallId(call.to_string()),
                is_error: false,
                body: format_tool_result_from_raw("edit_file", &edited(path), false),
            });
        }
        ui.block(tool_call(&ids, "bash-1", "bash", &json!({"command": "cargo test"})));
        ui.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("bash-1".to_string()),
            is_error: false,
            body: format_tool_result_from_raw("bash", r#"{"stdout": "ok", "stderr": "", "exit_code": 0}"#, false),
        });
        let expected = format!("{} {} 57s · {} {} · 3 steps · +2 -2", crate::tui::strings::TOOL_DONE, crate::tui::strings::TURN_DONE_IN,
            crate::tui::strings::TURN_DONE_AT, super::local_clock(0));
        assert_eq!(ui.turn_summary(57, super::TurnEndKind::Completed, &[]).plain(), expected);
    }

    #[test]
    fn a_turn_without_calls_ends_on_its_time_alone() {
        let ui = test_ui();
        let line = ui.turn_summary(65, super::TurnEndKind::Completed, &[]).plain();
        assert_eq!(line, format!("{} {} 1m 05s · {} {}", crate::tui::strings::TOOL_DONE, crate::tui::strings::TURN_DONE_IN,
            crate::tui::strings::TURN_DONE_AT, super::local_clock(0)));
    }

    /// A check the harness saw pass after the last edit is a row like the
    /// calls' rows (t-48216), `✓ Check <command>   passed after the last
    /// edit`, not a dim note carrying the runtime's sentence.
    #[test]
    fn a_passed_check_is_named_in_the_turn_end_row() {
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        ui.block(RenderBlock::System {
            id: ids.next(),
            level: runtime::message_stream::SystemLevel::Info,
            text: "Checks passed after the last edit: python3 -m py_compile src/app.py".to_string(),
        });
        assert!(ui.pending_history.is_empty(), "the receipt is held for the turn's end");
        let row = ui.turn_summary(5, super::TurnEndKind::Completed, &[]).plain();
        assert_eq!(row, format!("{} {} 5s · {} {} · {} python3 -m py_compile src/app.py",
            crate::tui::strings::TOOL_DONE, crate::tui::strings::TURN_DONE_IN, crate::tui::strings::TURN_DONE_AT, super::local_clock(0),
            crate::tui::strings::VERIFIED_BY));
    }

    /// The card asks about the whole command, not its first sixty characters
    /// (t-48216): a person approves what will run, all of it.
    #[test]
    fn the_permission_card_shows_the_whole_command_it_asks_about() {
        use runtime::permission::{
            PermissionChoice, PermissionDecision, PermissionRequest, RiskLevel,
        };

        let long = "python3 -m py_compile src/app.py && echo \"syntax check passed: src/app.py\" \
                    && python3 -m unittest discover -s tests -p 'test_*.py'";
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        ui.block(tool_call(&ids, "toolu_long", "bash", &serde_json::json!({ "command": long })));
        let request = PermissionRequest {
            tool: "bash".to_string(),
            input_summary: long.chars().take(60).collect(),
            input_hash: String::new(),
            reasoning: "tool 'bash' requires approval to run while mode is workspace-write"
                .to_string(),
            choices: vec![
                PermissionChoice {
                    key: 'o',
                    label: "Allow once".to_string(),
                    decision: PermissionDecision::AllowOnce,
                },
                PermissionChoice {
                    key: 'n',
                    label: "Deny".to_string(),
                    decision: PermissionDecision::Deny,
                },
            ],
            risk_level: RiskLevel::High,
            person_only: false,
            question: None,
        };
        let (responder, _answer) = tokio::sync::oneshot::channel();
        ui.block(RenderBlock::PermissionPrompt(
            crate::session::permission_bridge::build_render_prompt(&request, responder, ids.next()),
        ));
        let parked = ui.parked.as_ref().expect("the card is up");
        let super::ParkedScreen::Dialog(dialog) = &parked.screen else {
            panic!("a permission prompt parks a dialog");
        };
        let text = dialog
            .lines(240)
            .iter()
            .map(Line::plain)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains(long), "the whole command is on the card:\n{text}");
    }

    #[test]
    fn marks_permission_shows_the_requested_file_path() {
        use runtime::permission::{PermissionRequest, RiskLevel};

        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        let request = PermissionRequest {
            tool: "write_file".to_string(),
            input_summary: "notes/check-note.txt".to_string(),
            input_hash: String::new(),
            reasoning: "The write needs approval.".to_string(),
            choices: Vec::new(),
            risk_level: RiskLevel::High,
            person_only: false,
            question: None,
        };
        let (responder, _answer) = tokio::sync::oneshot::channel();
        ui.block(RenderBlock::PermissionPrompt(
            crate::session::permission_bridge::build_render_prompt(
                &request, responder, ids.next(),
            ),
        ));
        let parked = ui.parked.as_ref().expect("the card is up");
        let super::ParkedScreen::Dialog(dialog) = &parked.screen else {
            panic!("a permission prompt parks a dialog");
        };
        assert!(dialog.body.contains(&request.input_summary), "{}", dialog.body);
    }

    /// A prompt only a person may answer takes no answer from a bare Enter:
    /// the dialog opens with no row chosen, Enter leaves it up and sends
    /// nothing, and the row's number answers it in one key as before. With a
    /// row chosen by an arrow, Enter answers with that row.
    #[test]
    fn enter_answers_nothing_on_a_prompt_only_a_person_may_answer() {
        use crossterm::event::KeyCode as Pressed;
        use runtime::message_stream::PermissionDecision as Answered;
        use runtime::permission::{
            PermissionChoice, PermissionDecision, PermissionRequest, RiskLevel,
        };

        let ids = BlockIdGen::default();
        let asked = |ui: &mut super::Ui| {
            let request = PermissionRequest {
                tool: "bash".to_string(),
                input_summary: "kill 4242".to_string(),
                input_hash: String::new(),
                reasoning: "a person should say yes first".to_string(),
                choices: vec![
                    PermissionChoice {
                        key: 'o',
                        label: "Allow once".to_string(),
                        decision: PermissionDecision::AllowOnce,
                    },
                    PermissionChoice {
                        key: 'n',
                        label: "Deny".to_string(),
                        decision: PermissionDecision::Deny,
                    },
                ],
                risk_level: RiskLevel::High,
                person_only: true,
                question: None,
            };
            let (responder, answer) = tokio::sync::oneshot::channel();
            ui.block(RenderBlock::PermissionPrompt(
                crate::session::permission_bridge::build_render_prompt(&request, responder, ids.next()),
            ));
            answer
        };

        // Enter, and Enter again: the prompt is still up and nothing was sent.
        let mut ui = test_ui();
        let mut answer = asked(&mut ui);
        key(&mut ui, Pressed::Enter);
        key(&mut ui, Pressed::Enter);
        assert!(ui.parked.is_some(), "a bare Enter leaves the prompt up");
        assert!(answer.try_recv().is_err(), "and answers nothing");
        // The row's number answers it, in one key.
        key(&mut ui, Pressed::Char('1'));
        assert!(ui.parked.is_none());
        assert_eq!(answer.try_recv().expect("answered"), Answered::AllowOnce);

        // An arrow chooses a row, and then Enter answers with it.
        let mut ui = test_ui();
        let mut answer = asked(&mut ui);
        key(&mut ui, Pressed::Up);
        key(&mut ui, Pressed::Enter);
        assert!(ui.parked.is_none());
        assert_eq!(answer.try_recv().expect("answered"), Answered::Deny);
    }

    /// The parser names a call the way the model made it (`Bash`), the
    /// permission layer the way the session stores it (`bash`). It is one
    /// call, so the card still asks about its whole command, under the name
    /// the model called it (t-96186).
    #[test]
    fn the_permission_card_finds_its_command_whichever_spelling_each_side_holds() {
        use core_types::tool_names::CoreTool;
        use runtime::permission::{
            PermissionChoice, PermissionDecision, PermissionRequest, RiskLevel,
        };

        let command = "cargo test -p tools --lib -- tests::wire_names && echo the-whole-command";
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        ui.block(tool_call(
            &ids,
            "toolu_spelled",
            CoreTool::Bash.wire(),
            &serde_json::json!({ "command": command }),
        ));
        let request = PermissionRequest {
            tool: CoreTool::Bash.handler().to_string(),
            input_summary: command.chars().take(20).collect(),
            input_hash: String::new(),
            reasoning: "runs a command".to_string(),
            choices: vec![PermissionChoice {
                key: 'o',
                label: "Allow once".to_string(),
                decision: PermissionDecision::AllowOnce,
            }],
            risk_level: RiskLevel::High,
            person_only: false,
            question: None,
        };
        let (responder, _answer) = tokio::sync::oneshot::channel();
        ui.block(RenderBlock::PermissionPrompt(
            crate::session::permission_bridge::build_render_prompt(&request, responder, ids.next()),
        ));
        let parked = ui.parked.as_ref().expect("the card is up");
        let super::ParkedScreen::Dialog(dialog) = &parked.screen else {
            panic!("a permission prompt parks a dialog");
        };
        let lines: Vec<String> = dialog.lines(240).iter().map(Line::plain).collect();
        let text = lines.join("\n");
        assert!(text.contains(command), "the whole command is on the card:\n{text}");
        assert_eq!(lines[0], format!("> Allow {}", CoreTool::Bash.wire()), "{text}");
    }

    #[test]
    fn parked_permission_prompt_preempts_open_transcript_render_and_keys() {
        use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
        use runtime::message_stream::types::PermissionDecision;

        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        ui.record_transcript(ReplayItem::Assistant("transcript marker line".to_string()));
        ui.open_transcript();
        assert!(ui.transcript().is_some());

        let (block, mut decision) = permission_prompt(&ids, "call-ms1", "bash");
        ui.block(block);
        assert!(ui.parked.is_some());

        let _ = ui.paint_rows();
        let frame = ui.painter.take_frame();
        assert!(
            frame.contains("Allow once") && !frame.contains("transcript marker line"),
            "parked dialog must render above open transcript: {frame:?}"
        );

        let _ = ui.idle_event(&Event::Key(KeyEvent::new(
            KeyCode::Char('1'),
            KeyModifiers::NONE,
        )));
        assert_eq!(decision.try_recv(), Ok(PermissionDecision::AllowOnce));
        assert!(ui.parked.is_none());
        assert!(ui.transcript().is_some(), "transcript stays open underneath");
    }

    #[test]
    fn turns_view_records_reasoning_into_live_transcript() {
        let mut ui = test_ui();
        ui.view = crate::tui::style::ConversationView::Turns;
        let ids = BlockIdGen::default();
        let id = ids.next();
        ui.block(RenderBlock::Reasoning {
            id,
            text: "First reasoning step. ".to_string(),
            done: false,
            signature: None,
        });
        ui.block(RenderBlock::Reasoning {
            id,
            text: "Second reasoning step.".to_string(),
            done: true,
            signature: None,
        });

        assert!(
            ui.transcript_items.iter().any(|entry| matches!(
                entry,
                super::transcript::Entry::Reasoning(text)
                    if text == "First reasoning step. Second reasoning step."
            )),
            "Turns view must capture full reasoning for Ctrl+T"
        );
    }

    /// What a resumed session draws is what the live screen drew (t-51389).
    /// The runtime stores what the model reads: a steer behind its preamble
    /// line — one block folded into a tool result, or several after a
    /// truncation reminder in a continuation — and the host's own blocks the
    /// person never typed: the window's resume nudge, a turn-end reminder, a
    /// background task's completion behind the task-notification preamble.
    /// Live, each steer drew its echo cell (a peer's envelope for a peer's
    /// words), the task its command cell, and the host's blocks nothing — in a
    /// session stored before the preamble's sentence last changed as well.
    #[test]
    fn a_resumed_session_draws_what_the_live_screen_drew() {
        use core_types::session::{ContentBlock, ConversationMessage};
        use runtime::background_log::{exit_line, head, notification_header, BACKGROUND_BASH};
        use runtime::message_stream::SystemLevel;

        // The frames as the runtime writes them, read from its source so the
        // fixture is the stored text and moves when it does.
        let conversation = include_str!("../../../runtime/src/conversation/mod.rs");
        let constant = |name: &str| {
            let open = format!("const {name}: &str = \"");
            let start = conversation
                .find(&open)
                .unwrap_or_else(|| panic!("the runtime no longer declares {name}"))
                + open.len();
            let end = start + conversation[start..].find("\";").expect("the literal closes");
            conversation[start..end].to_string()
        };
        assert!(
            conversation.contains("format!(\"{STEERING_PREAMBLE}\\n{steer}\")"),
            "a steer is stored as the preamble line, then the words"
        );
        let steering = constant("STEERING_PREAMBLE");
        let framed = |words: &str| format!("{steering}\n{words}");
        let truncation = constant("TRUNCATION_CONTINUATION_REMINDER");
        let notification = constant("AGENT_NOTIFICATION_PREAMBLE");

        let first = "그 파일 말고 tools.rs 를 봐";
        let second = "시험은\n두 줄로";
        let third = "끝나면 알려줘";
        let older = "그건 됐어";
        // The preamble as it read until it learned to answer a question.
        let earlier = "[User steering — the user sent this mid-turn to correct course. Treat \
                       it as a higher-priority instruction that supersedes any conflicting \
                       earlier guidance, and adjust your plan and current work accordingly \
                       before continuing. If it introduces a NEW requirement that is separable \
                       from what you are doing right now, do not serialize it: launch a \
                       background `Agent` for it immediately and keep working on your current \
                       task — you will be notified when that agent completes. Fold it into \
                       your current work instead only when it modifies the very thing you are \
                       editing.]";
        let peer = runtime::peer_message_frame(Some("reviewer"), "look at src/lib.rs");
        let task = format!(
            "{}\n\n{}two\n{}",
            notification_header("task-1", runtime::task_registry::TaskReach::TaskTools),
            head("ls", 42),
            exit_line(Some(0))
        );

        let mut live = test_ui();
        let ids = BlockIdGen::default();
        for steer in [first, second, third, older, peer.as_str()] {
            live.block(RenderBlock::System {
                id: ids.next(),
                level: SystemLevel::Info,
                text: format!("{}{steer}", runtime::STEERING_ECHO_PREFIX),
            });
        }
        live.block(RenderBlock::AgentResult {
            id: ids.next(),
            label: BACKGROUND_BASH.to_string(),
            status: AgentResultStatus::Completed,
            summary: None,
            body: task.clone(),
        });

        let mut folded = ConversationMessage::tool_result("call-1", "bash", "ok", false);
        folded.blocks.push(ContentBlock::Text { text: framed(first) });
        let mut later = ConversationMessage::tool_result("call-2", "bash", "ok", false);
        later.blocks.push(ContentBlock::Text { text: framed(&peer) });
        later.blocks.push(ContentBlock::Text { text: format!("{notification}\n\n{task}") });
        let messages = vec![
            folded,
            ConversationMessage::user_text(format!(
                "{truncation}\n\n{}\n\n{}",
                framed(second),
                framed(third)
            )),
            ConversationMessage::user_text(
                "The window restarted and cut your last turn short. Continue exactly where \
                 you left off; if the work was already finished, say so briefly. Worktree \
                 now: HEAD abc1234 \"release: v1.1.61\" · 0 uncommitted file(s) · last \
                 commit 5 min ago.",
            ),
            ConversationMessage::user_text(
                "[zo:turn-end-gate] <system-reminder>Your reply ended with a question, but \
                 nobody is present to answer it mid-run.</system-reminder>",
            ),
            ConversationMessage::user_text(format!("{earlier}\n{older}")),
            later,
        ];
        let mut resumed = test_ui();
        resumed.replay(crate::session::plain_session::replay_items_from(&messages));

        let rows = |ui: &super::Ui| ui.pending_history.iter().map(Line::plain).collect::<Vec<_>>();
        assert_eq!(rows(&resumed), rows(&live), "the resumed transcript is not the live one");
        assert_eq!(resumed.pending_history, live.pending_history, "the same rows in other bytes");
    }

    /// A steer folded into a call's result was echoed after that call's cell
    /// live — the echo commits the finished cell first — and a resumed
    /// transcript draws them in the same order (t-51389).
    #[test]
    fn a_resumed_steer_stands_after_the_call_it_followed() {
        use core_types::session::{ContentBlock, ConversationMessage};
        use runtime::message_stream::SystemLevel;

        let steering = {
            let conversation = include_str!("../../../runtime/src/conversation/mod.rs");
            let open = "const STEERING_PREAMBLE: &str = \"";
            let start = conversation.find(open).expect("the runtime declares its preamble") + open.len();
            let end = start + conversation[start..].find("\";").expect("the literal closes");
            conversation[start..end].to_string()
        };
        let output = r#"{"stdout":"a.txt","stderr":"","exitCode":0}"#;
        let steer = "그거 말고 b.txt";

        let mut live = test_ui();
        let ids = BlockIdGen::default();
        live.block(tool_call(&ids, "t1", "bash", &json!({"command": "ls"})));
        live.block(RenderBlock::ToolResult {
            id: ids.next(),
            tool_call_id: ToolCallId("t1".to_string()),
            is_error: false,
            body: format_tool_result_from_raw("bash", output, false),
        });
        live.block(RenderBlock::System {
            id: ids.next(),
            level: SystemLevel::Info,
            text: format!("{}{steer}", runtime::STEERING_ECHO_PREFIX),
        });

        let mut result = ConversationMessage::tool_result("t1", "bash", output, false);
        result.blocks.push(ContentBlock::Text { text: format!("{steering}\n{steer}") });
        let messages = vec![
            ConversationMessage::assistant(vec![ContentBlock::ToolUse {
                id: "t1".to_string(),
                name: "bash".to_string(),
                input: json!({"command": "ls"}).to_string(),
            }]),
            result,
        ];
        let mut resumed = test_ui();
        resumed.replay(crate::session::plain_session::replay_items_from(&messages));

        let rows = |ui: &super::Ui| ui.pending_history.iter().map(Line::plain).collect::<Vec<_>>();
        assert_eq!(rows(&resumed), rows(&live), "the steer moved above the call it followed");
    }

    /// A run of calls with nothing said between them is one block (t-51389):
    /// each `Call` is a cell of its own, and five of them in the screenshot
    /// each wore its own blank row. The gap stands before the first row of
    /// the run only, and the answer after the run keeps its own.
    #[test]
    fn a_run_of_calls_with_nothing_between_them_is_one_block() {
        use runtime::message_stream::ToolResultBody;

        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        let calls = [
            ("c1", "mcp__playwright__browser_navigate"),
            ("c2", "mcp__playwright__browser_take_screenshot"),
            ("c3", "mcp__playwright__browser_console_messages"),
        ];
        let shown = [
            "playwright · browser_navigate",
            "playwright · browser_take_screenshot",
            "playwright · browser_console_messages",
        ];
        for (call, name) in calls {
            ui.block(tool_call(&ids, call, name, &json!({"url": "https://example.com"})));
            ui.block(RenderBlock::ToolResult {
                id: ids.next(),
                tool_call_id: ToolCallId(call.to_string()),
                is_error: false,
                body: ToolResultBody::Text { content: String::new(), truncated: false },
            });
        }
        ui.block(RenderBlock::TextDelta { id: ids.next(), text: "Done.".to_string(), done: true });
        ui.close_segment();
        ui.flush_transcript_reasoning();

        let rows: Vec<String> = ui.pending_history.iter().map(Line::plain).collect();
        let first = rows
            .iter()
            .position(|row| row.starts_with(&format!("{} {}", crate::tui::style::glyphs().tool_done, shown[0])))
            .unwrap_or_else(|| panic!("no first call row: {rows:#?}"));
        assert!(first > 0 && rows[first - 1].is_empty(), "the run keeps its gap: {rows:#?}");
        for (offset, name) in shown.iter().enumerate().skip(1) {
            assert!(
                rows[first + offset].starts_with(&format!("{} {name}", crate::tui::style::glyphs().tool_done)),
                "no blank row between the calls: {rows:#?}"
            );
        }
        assert!(rows[first + calls.len()].is_empty(), "the answer keeps its gap: {rows:#?}");
        assert!(rows[first + calls.len()..].iter().any(|row| row.contains("Done.")), "{rows:#?}");
    }
}

/// The footer's second row and its three keys (t-10232): codex 0.157.1's
/// `← for agents`, `? for shortcuts` and `⚠ N warnings · f2 to view`.
#[cfg(test)]
mod footer_key_tests {
    use super::{test_ui, FooterView, KeyCode, KeyEvent, KeyModifiers, KeyOutcome, SystemLevel};
    use crate::tui::footer_hints::HintMode;
    use crate::tui::view::Status;
    use runtime::message_stream::{BlockIdGen, RenderBlock};

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn card_open(ui: &super::Ui) -> bool {
        matches!(ui.footer_view(), Some(FooterView::Shortcuts))
    }

    fn viewer_open(ui: &super::Ui) -> bool {
        matches!(ui.footer_view(), Some(FooterView::Page(_)))
    }

    /// Codex `handle_empty_prompt_shortcut`: a plain ← on a prompt with
    /// nothing in it opens the agents — the idle road through
    /// [`KeyOutcome::OpenAgents`], the mid-turn road on this turn's rows.
    #[test]
    fn left_on_an_empty_prompt_opens_the_agents_on_both_roads() {
        let mut ui = test_ui();
        assert!(matches!(ui.idle_key(press(KeyCode::Left)), KeyOutcome::OpenAgents));
        assert!(ui.agents().is_none(), "idle hands the overview to the App");
        let action = super::keymap::match_shortcut(&press(KeyCode::Left), true, true);
        assert!(ui.apply_turn_shortcut(action));
        assert!(ui.agents().is_some(), "mid-turn the screen opens it on this turn's rows");
    }

    #[test]
    fn left_with_words_or_a_modifier_stays_the_cursor_key() {
        let mut ui = test_ui();
        ui.composer.insert_str("ab");
        assert!(matches!(ui.idle_key(press(KeyCode::Left)), KeyOutcome::Nothing));
        assert_eq!(ui.composer.cursor(), 1, "the cursor moved");
        ui.composer.clear();
        for modifiers in [KeyModifiers::SHIFT, KeyModifiers::CONTROL, KeyModifiers::ALT] {
            let outcome = ui.idle_key(KeyEvent::new(KeyCode::Left, modifiers));
            assert!(!matches!(outcome, KeyOutcome::OpenAgents), "{modifiers:?}");
        }
    }

    #[test]
    fn question_mark_toggles_the_card_on_an_empty_prompt_and_types_after_words() {
        let mut ui = test_ui();
        let _ = ui.idle_key(press(KeyCode::Char('?')));
        assert!(card_open(&ui));
        assert_eq!(ui.composer.text(), "", "the ? is a key, not a letter");
        assert_eq!(ui.footer_hints().mode, HintMode::Overlay);
        let _ = ui.idle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT));
        assert!(!card_open(&ui), "shift+? closes it the same");
        ui.composer.insert_str("why");
        let _ = ui.idle_key(press(KeyCode::Char('?')));
        assert_eq!(ui.composer.text(), "why?");
        assert!(!card_open(&ui));
    }

    /// Codex closes the card on esc before an interrupt could read it, and on
    /// any other key, which then does its own work.
    #[test]
    fn esc_closes_the_card_alone_and_any_other_key_closes_it_and_acts() {
        let mut ui = test_ui();
        let _ = ui.idle_key(press(KeyCode::Char('?')));
        assert!(ui.shortcut_overlay_key(&press(KeyCode::Esc), None), "esc is eaten, never an interrupt");
        assert!(!card_open(&ui));
        let _ = ui.idle_key(press(KeyCode::Char('?')));
        ui.status = Some(Status::working(std::time::Duration::ZERO));
        assert!(card_open(&ui), "a turn starting leaves the card up");
        let _ = ui.idle_key(press(KeyCode::Char('x')));
        assert!(!card_open(&ui));
        assert_eq!(ui.composer.text(), "x");
    }

    /// The old `?` card was the composer's text: Enter sent "?" to the model.
    #[test]
    fn question_mark_then_enter_submits_nothing() {
        let mut ui = test_ui();
        let _ = ui.idle_key(press(KeyCode::Char('?')));
        let outcome = ui.idle_key(press(KeyCode::Enter));
        assert!(
            !matches!(outcome, KeyOutcome::Submitted(ref line) if !line.text.is_empty()),
            "? then enter reached the model"
        );
        assert!(!card_open(&ui));
    }

    #[test]
    fn warnings_are_counted_once_by_their_words_until_a_new_conversation() {
        let mut ui = test_ui();
        let ids = BlockIdGen::default();
        ui.block(RenderBlock::System {
            id: ids.next(),
            level: SystemLevel::Warn,
            text: "quota low".to_string(),
        });
        ui.note(SystemLevel::Warn, "quota low");
        ui.note(SystemLevel::Error, "'/new' is disabled while a task is in progress.");
        ui.note(SystemLevel::Info, "interrupted");
        assert_eq!(ui.footer_hints().warnings, 2);
        let history: Vec<String> = ui.pending_history.iter().map(super::Line::plain).collect();
        assert_eq!(
            history.iter().filter(|row| row.starts_with("⚠ quota low")).count(),
            2,
            "each warning is still its own transcript cell: {history:#?}"
        );
        ui.reset_conversation();
        assert_eq!(ui.footer_hints().warnings, 0);
    }

    #[test]
    fn the_second_row_follows_the_prompt_the_turn_and_ctrl_c() {
        let mut ui = test_ui();
        assert_eq!(ui.footer_hints().mode, HintMode::Empty);
        ui.composer.insert_str("draft");
        assert_eq!(ui.footer_hints().mode, HintMode::Draft);
        ui.status = Some(Status::working(std::time::Duration::ZERO));
        assert_eq!(ui.footer_hints().mode, HintMode::Queue(crate::tui::footer_hints::EnterKey::AddToTurn));
        ui.status = None;
        ui.composer.clear();
        let _ = ui.idle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert_eq!(ui.footer_hints().mode, HintMode::QuitReminder);
        assert!(ui.pending_history.is_empty(), "the reminder is the footer's, not history's");
        assert!(ui.animating(), "the reminder is repainted away when it lapses");
    }

    /// The approved zo design's running footer (t-95970 C1): while a turn
    /// runs, row two says what Enter and Tab do to the draft — the same
    /// choice `turn_key` makes. A host notice (opening a saved conversation)
    /// is no turn: Enter does not add
    /// to anything there.
    #[test]
    fn a_running_turn_says_what_enter_and_tab_do() {
        use crate::tui::footer_hints::{hint_row, EnterKey, HintMode};
        let row = |ui: &super::Ui| hint_row(ui.footer_hints(), 80).plain();
        let mut ui = test_ui();
        ui.view = super::super::style::ConversationView::Turns;
        ui.status = Some(Status::working(std::time::Duration::ZERO));
        assert_eq!(ui.footer_hints().mode, HintMode::Running { live_details: false });
        assert_eq!(row(&ui), "  esc stop · ctrl+o details · ctrl+t transcript · ? shortcuts");

        ui.composer.insert_str("also check the tests");
        assert_eq!(row(&ui), "  enter to add to this turn · tab to queue next turn");

        ui.composer.clear();
        ui.composer.insert_str("/status");
        assert_eq!(ui.footer_hints().mode, HintMode::Queue(EnterKey::RunCommand));
        assert_eq!(row(&ui), "  enter to run · tab to queue next turn");

        ui.composer.clear();
        ui.composer.attach_image(std::path::PathBuf::from("/tmp/shot.png"));
        assert_eq!(ui.footer_hints().mode, HintMode::Queue(EnterKey::Queue));
        assert_eq!(row(&ui), "  enter or tab to queue next turn");

        ui.composer.clear();
        ui.composer.insert_str("keep this draft");
        ui.status = Some(Status::notice("Opening saved conversation · Esc to cancel"));
        assert_eq!(ui.footer_hints().mode, HintMode::Draft, "opening a conversation runs no turn");

        ui.status = None;
        assert_eq!(ui.footer_hints().mode, HintMode::Draft);
    }

    /// `/resume`'s reader thread (t-95970 C2): it sends how far it has read
    /// through the same channel the conversation comes back on, and the
    /// status line says so; when the opening is cancelled — the receiver
    /// dropped — the reader stops instead of reading the rest.
    #[test]
    fn the_resume_reader_reports_steps_and_stops_when_the_opening_is_cancelled() {
        let dir = tempfile::tempdir().expect("a fixture folder");
        let mut session = runtime::Session::new();
        for index in 0..2_000 {
            session.push_user_text(format!("prompt {index} {}", "y".repeat(2_048))).expect("push");
        }
        let path = dir.path().join("large.jsonl");
        session.save_to_path(&path).expect("save the fixture");
        let size = std::fs::metadata(&path).expect("size").len();

        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        let reader = super::spawn_resume_reader(path.to_string_lossy().into_owned(), sender).expect("reader thread");
        let Some(super::OpeningEvent::Progress { read, total }) = receiver.blocking_recv() else {
            panic!("the first event is a step, not the conversation");
        };
        assert_eq!(total, size);
        assert!(read < total, "the first step is part of the file: {read} of {total}");
        assert_eq!(read, 256 * 1024, "a step is a twentieth of the file, at least 256 KiB");
        let line = crate::tui::strings::opening_progress(read, total);
        assert!(line.starts_with("Opening saved conversation · 0.2 of "), "{line}");
        assert!(line.ends_with("%) · Esc to cancel"), "{line}");
        drop(receiver);
        reader.join().expect("the reader ends once nobody listens");
    }

    /// `/plan off` is the plan card's approval (t-95970 C3): from plan mode
    /// (read-only) it takes Shift+Tab's step to workspace-write; `/plan on`
    /// goes back. Mid-turn it takes the same path Shift+Tab does — the
    /// boundary now, the approvals when the turn ends.
    #[test]
    fn plan_off_takes_shift_tabs_step_out_of_plan_mode() {
        use super::{plan_command, PlanCommand};
        use runtime::PermissionMode;
        assert_eq!(plan_command("off", PermissionMode::ReadOnly), PlanCommand::Switch(PermissionMode::WorkspaceWrite));
        assert_eq!(
            plan_command("off", PermissionMode::ReadOnly),
            PlanCommand::Switch(super::next_permission_mode(PermissionMode::ReadOnly)),
            "the same step Shift+Tab takes"
        );
        assert_eq!(plan_command("on", PermissionMode::WorkspaceWrite), PlanCommand::Switch(PermissionMode::ReadOnly));
        assert_eq!(plan_command("on", PermissionMode::DangerFullAccess), PlanCommand::Switch(PermissionMode::ReadOnly));
        assert_eq!(plan_command("off", PermissionMode::WorkspaceWrite), PlanCommand::Say(crate::tui::strings::PLAN_ALREADY_OFF));
        assert_eq!(plan_command("on", PermissionMode::ReadOnly), PlanCommand::Say(crate::tui::strings::PLAN_ALREADY_ON));
        assert_eq!(plan_command("", PermissionMode::ReadOnly), PlanCommand::Say(crate::tui::strings::PLAN_USAGE));

        let mut ui = test_ui();
        ui.permission_mode = PermissionMode::ReadOnly;
        ui.turn_slash("plan off");
        assert!(
            ui.deferred.iter().any(|work| matches!(work, super::Deferred::Permission(PermissionMode::WorkspaceWrite))),
            "mid-turn /plan off is kept for the turn's end, as Shift+Tab's is"
        );
    }

    #[test]
    fn f2_opens_a_frozen_viewer_over_a_kept_draft_and_esc_closes_it() {
        let mut ui = test_ui();
        ui.warnings.start();
        ui.note(SystemLevel::Warn, "first");
        ui.composer.insert_str("keep me");
        let _ = ui.idle_key(press(KeyCode::F(2)));
        assert!(viewer_open(&ui));
        ui.note(SystemLevel::Warn, "second");
        let Some(FooterView::Page(viewer)) = ui.footer_view_mut() else {
            panic!("the viewer is up");
        };
        assert_eq!(viewer.lines(80, 12)[0].plain(), "  Warnings · 1 of 1 · Warning");
        let _ = ui.idle_event(&crossterm::event::Event::Key(press(KeyCode::Char('z'))));
        assert!(viewer_open(&ui), "the viewer owns every key");
        assert_eq!(ui.composer.text(), "keep me");
        let _ = ui.idle_event(&crossterm::event::Event::Key(press(KeyCode::Esc)));
        assert!(!viewer_open(&ui));
        assert_eq!(ui.composer.text(), "keep me", "the draft waited under it");
        assert_eq!(ui.footer_hints().warnings, 2);
    }

    /// A prompt command typed mid-turn shows what its `!` lines did the
    /// moment it expands, before its turn waits in the queue.
    #[test]
    fn a_prompt_command_typed_mid_turn_shows_its_bang_lines_before_it_queues() {
        let _lock = crate::test_env_lock();
        let home = crate::support::IsolatedHome::new();
        let root = tempfile::tempdir().expect("a test root");
        let project = root.path().join("project");
        std::fs::create_dir_all(home.zo_home.join("commands")).expect("zo home");
        std::fs::create_dir_all(&project).expect("project");
        std::fs::write(
            home.zo_home.join("commands").join("probe.md"),
            "---\nallowed-tools: Bash\n---\n!echo hi\nDone.\n",
        )
        .expect("the person's command");
        let mut ui = test_ui();
        ui.session_cwd = project;

        ui.turn_slash("probe");
        let history: Vec<String> = ui.pending_history.iter().map(super::Line::plain).collect();
        let shown = history.join("\n");
        // The cell wraps at the test screen's width, so the path may run on
        // to the next row; the name and the `!` line each fit on one.
        assert!(shown.contains("• /probe —"), "{shown}");
        assert!(shown.contains("! echo hi → exit 0"), "{shown}");
    }

    #[test]
    fn slash_warnings_opens_the_viewer_mid_turn_too() {
        let mut ui = test_ui();
        ui.turn_slash("warnings");
        assert!(viewer_open(&ui));
    }
}

/// The input-token count the footer's "context left" counts down to: where
/// this model's session compacts (`runtime::auto_compaction_threshold_for_model`),
/// not the model's whole window. Against the whole window a 1M-token model
/// read 70% left at 300k while its session folded at 520k and began trimming
/// old tool results at 416k, so the footer never said a fold was near. A
/// settings `autoCompactThresholdPercent` is the live runtime's alone and is
/// not read here.
fn compaction_ceiling(model: &str) -> u64 {
    u64::from(runtime::auto_compaction_threshold_for_model(
        Some(model),
        api::context_window_for_model(model),
    ))
}

/// The footer's context ceiling ([`compaction_ceiling`]) for the model it
/// shows, resolved when the model changes rather than on every paint:
/// resolving walks the alias table, a third of a streamed answer's paint
/// time (t-48216).
#[derive(Default)]
struct ModelWindow {
    resolved: std::cell::RefCell<Option<(String, u64)>>,
}

impl ModelWindow {
    fn get(&self, model: &str, resolve: impl FnOnce(&str) -> u64) -> u64 {
        if let Some((known, tokens)) = self.resolved.borrow().as_ref() {
            if known == model {
                return *tokens;
            }
        }
        let tokens = resolve(model);
        *self.resolved.borrow_mut() = Some((model.to_string(), tokens));
        tokens
    }
}

/// Every paint asks for the model's context window (t-48216): the model is
/// resolved once, and again only when it changes.
#[cfg(test)]
mod model_window_tests {
    use super::ModelWindow;

    #[test]
    fn the_context_window_is_resolved_once_per_model() {
        let window = ModelWindow::default();
        let mut asked = 0;
        for _ in 0..8 {
            let tokens = window.get("claude-opus-5-5", |_| {
                asked += 1;
                200_000
            });
            assert_eq!(tokens, 200_000);
        }
        assert_eq!(asked, 1, "a paint does not resolve the model again");
        let tokens = window.get("claude-haiku-5-5", |_| {
            asked += 1;
            100_000
        });
        assert_eq!((tokens, asked), (100_000, 2), "a new model is resolved once");
    }

    #[test]
    fn tui_turn_end_kind_maps_completed_cancelled_and_failed() {
        use crate::session::stream::TurnVerdict;

        let ok = TurnVerdict::of(&Ok(crate::session::stream::tests::test_summary(4)));
        assert_eq!(super::turn_end_kind(&ok), super::TurnEndKind::Completed);
        assert!(ok.completed());

        let cancelled = TurnVerdict::of(&Err::<runtime::TurnSummary, _>(
            super::TurnAborted::UserCancelled,
        ));
        assert_eq!(super::turn_end_kind(&cancelled), super::TurnEndKind::Cancelled);
        assert!(!cancelled.completed());

        let failed = TurnVerdict::of(&Err::<runtime::TurnSummary, _>(
            super::TurnAborted::Failed("provider 500".to_string()),
        ));
        assert_eq!(super::turn_end_kind(&failed), super::TurnEndKind::Error);
        assert!(!failed.completed());
    }
}

#[cfg(test)]
mod theme_tests {
    use std::path::{Path, PathBuf};

    use super::{
        test_ui, theme_chosen_note, theme_entries_matching, theme_picker_rows, Event, KeyCode,
        KeyEvent, KeyModifiers, Line, Painter, SystemLevel, ThemeEntry, Ui,
    };
    use crate::preferences::Preferences;
    use crate::tui::{slash, strings, style, theme, theme_files};

    /// The path of one of this module's tests inside the crate — what a
    /// fresh run of it is asked for by.
    fn test_path(name: &str) -> String {
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        format!("{module}::{name}")
    }

    fn press(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    /// A settings file of the test's own holding `contents`, in a folder of
    /// its own (returned first, to remove afterwards).
    fn settings_file(label: &str, contents: &str) -> (PathBuf, PathBuf) {
        let folder = crate::support::temp_dir(label);
        let settings = folder.join("settings.json");
        std::fs::write(&settings, contents).expect("seed the settings file");
        (folder, settings)
    }

    /// A screen whose theme choices are saved to `settings`.
    fn ui_saving_to(settings: &Path) -> Ui {
        let mut ui = test_ui();
        ui.settings_path = settings.to_path_buf();
        ui
    }

    /// Everything the screen has said and not yet drawn, as plain text.
    fn said(ui: &Ui) -> String {
        ui.pending_history.iter().map(Line::plain).collect::<Vec<_>>().join("\n")
    }

    /// The open theme picker's row whose label starts with `label`.
    fn row_of(ui: &Ui, label: &str) -> usize {
        ui.overlay()
            .expect("the theme picker is open")
            .rows
            .iter()
            .position(|row| row.label.starts_with(label))
            .unwrap_or_else(|| panic!("no row for {label}"))
    }

    fn read(settings: &Path) -> String {
        std::fs::read_to_string(settings).expect("read the settings file")
    }

    /// A themes folder of the test's own holding each `(file name, body)` of
    /// `files`, which the process catalog of this run reads from here on —
    /// at most `cap` theme files of it. For a test in a fresh run alone
    /// (`style::in_fresh_run`). The folder is returned, to remove afterwards.
    fn themes_folder(label: &str, files: &[(&str, &str)], cap: usize) -> PathBuf {
        let folder = crate::support::temp_dir(label);
        for (name, body) in files {
            std::fs::write(folder.join(name), body).expect("write a theme file");
        }
        theme_files::read_folder_in_this_run(&folder, cap);
        folder
    }

    /// Criteria 1 and 2: `/th` lists `/theme` with its words — after
    /// `/thinking`, so `/th` and enter is still `/thinking` — and `/theme`
    /// opens the picker: `terminal` first, then every theme by its visible
    /// name, the theme in use marked and under the cursor.
    #[test]
    fn slash_theme_is_listed_and_opens_the_picker() {
        let listed: Vec<&str> = slash::matches("/th").iter().map(|command| command.name()).collect();
        assert_eq!(listed, ["/thinking", "/theme"]);
        if !style::in_fresh_run(&test_path("slash_theme_is_listed_and_opens_the_picker")) {
            return;
        }
        style::init(&Preferences::default());
        let (folder, settings) = settings_file("theme-open", "{}\n");
        let mut ui = ui_saving_to(&settings);

        ui.composer.insert_str("/th");
        let popup = ui.popup().expect("the / popup");
        let row = popup.rows.iter().find(|row| row.name == "/theme").expect("/theme in the popup");
        assert!(row.description.contains("theme"), "{:?}", row.description);
        ui.composer.clear();

        // The road a line takes while a turn runs; an idle line calls the
        // same `open_theme_picker`.
        ui.turn_slash("theme");
        assert!(!said(&ui).contains("is not in zo"), "{}", said(&ui));
        let picker = ui.overlay().expect("/theme opens the picker");
        let slugs = theme::names();
        assert_eq!(picker.rows.len(), slugs.len());
        assert_eq!(picker.rows[0].label, "terminal (current)");
        assert_eq!(picker.selected, 0);
        for (row, slug) in picker.rows.iter().zip(&slugs).skip(1) {
            let slug: &str = slug;
            assert_eq!(row.label, theme::find(slug).expect("a listed theme").label, "{slug}");
        }
        assert!(!picker.preview.is_empty(), "the picker shows a sample");
        assert_eq!(picker.footer, super::PICKER_FOOTER);
        assert_eq!(read(&settings), "{}\n", "opening the picker saves nothing");
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Criteria 3 and 4: a move turns its theme on at once and writes
    /// nothing; esc (ctrl-c too) goes back to the theme the picker opened
    /// on; enter writes `"theme"` and no other byte; `terminal` takes the
    /// key out again; a number picks its row as enter does.
    #[test]
    fn theme_picker_applies_on_move_restores_on_esc_and_saves_on_enter() {
        if !style::in_fresh_run(&test_path("theme_picker_applies_on_move_restores_on_esc_and_saves_on_enter")) {
            return;
        }
        style::init(&Preferences::default());
        let initial = "{\n    \"z\": 1,\n    \"a\": true\n}\n";
        let saved = "{\n    \"z\": 1,\n    \"a\": true,\n    \"theme\": \"dracula\"\n}\n";
        let (folder, settings) = settings_file("theme-picker", initial);
        let mut ui = ui_saving_to(&settings);
        assert!(theme::active().is_terminal());

        ui.open_theme_picker();
        let slugs = theme::names();
        let second: &str = slugs.get(1).expect("a theme after terminal");
        let before = theme::revision();
        let _ = ui.idle_event(&press(KeyCode::Down));
        assert_eq!(theme::active().name, second, "a move turns the theme under the cursor on");
        assert!(theme::revision() > before);
        assert_eq!(ui.overlay().expect("still open").selected, 1);
        let _ = ui.idle_event(&press(KeyCode::Up));
        assert!(theme::active().is_terminal(), "and moving back turns it off");
        let _ = ui.idle_event(&press(KeyCode::Down));
        let _ = ui.idle_event(&press(KeyCode::Down));
        assert_eq!(read(&settings), initial, "a move saves nothing");

        let _ = ui.idle_event(&press(KeyCode::Esc));
        assert!(ui.overlay().is_none(), "esc closes the picker");
        assert!(theme::active().is_terminal(), "esc goes back to the theme it opened on");
        assert_eq!(std::fs::read(&settings).expect("read"), initial.as_bytes(), "esc leaves the file as it was");
        assert!(!said(&ui).contains("theme →"), "esc chose nothing: {}", said(&ui));

        ui.open_theme_picker();
        let dracula = row_of(&ui, "Dracula");
        for _ in 0..dracula {
            let _ = ui.idle_event(&press(KeyCode::Down));
        }
        assert_eq!(theme::active().name, "dracula");
        let _ = ui.idle_event(&press(KeyCode::Enter));
        assert!(ui.overlay().is_none(), "enter closes the picker");
        assert_eq!(theme::active().name, "dracula");
        assert_eq!(read(&settings), saved, "only the theme member is new");
        assert!(said(&ui).contains("theme → Dracula"), "{}", said(&ui));

        // Opened again: the saved theme is the current one and under the
        // cursor; leaving by ctrl-c from another row goes back to it.
        ui.open_theme_picker();
        let picker = ui.overlay().expect("open again");
        assert_eq!(picker.selected, dracula);
        assert_eq!(picker.rows[dracula].label, "Dracula (current)");
        assert_eq!(picker.rows[0].label, "terminal");
        let _ = ui.idle_event(&press(KeyCode::Up));
        assert_ne!(theme::active().name, "dracula");
        let _ = ui.idle_event(&Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
        assert!(ui.overlay().is_none());
        assert_eq!(theme::active().name, "dracula");
        assert_eq!(read(&settings), saved);

        // A number picks its row and confirms, as in the other pickers; row
        // one is `terminal`, whose saving is the key's removal.
        ui.open_theme_picker();
        let _ = ui.idle_event(&press(KeyCode::Char('1')));
        assert!(ui.overlay().is_none());
        assert!(theme::active().is_terminal());
        assert_eq!(read(&settings), initial, "terminal takes the key out and leaves the rest");
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Criterion 3's other half: a theme chosen is drawn at once where the
    /// words did not change. The open picker covers the footer, so the row
    /// that tells there is its sample's sentence: its words and its roles
    /// (inline code, a link) are the same in every theme, and only its
    /// bytes show the theme under the cursor — and the first theme again
    /// when the cursor goes back.
    #[test]
    fn theme_picker_repaints_the_head_without_other_change() {
        let test = test_path("theme_picker_repaints_the_head_without_other_change");
        if !style::in_fresh_run_with(&test, &[("COLORTERM", "truecolor")]) {
            return;
        }
        style::init(&Preferences::default());
        let (folder, settings) = settings_file("theme-repaint", "{}\n");
        let mut ui = ui_saving_to(&settings);
        // `test_ui` draws without colour, which writes the text alone.
        ui.painter = Painter::new(std::io::stdout(), 120, 40, 1, true);
        // Dracula uses purple for the model and green for inline code.
        let model_in_dracula = format!("\u{1b}[38;2;189;147;249;49m{}", ui.model);
        let dracula_green = "38;2;80;250;123";
        // The escape a frame wrote right before the sample's inline code —
        // `None` when the frame did not write that row.
        let code_colour = |frame: &str| {
            let before = &frame[..frame.find("inline code")?];
            before.rfind('\u{1b}').map(|start| before[start..].to_string())
        };

        let _ = ui.paint_rows();
        let first = ui.painter.take_frame();
        assert!(first.contains(&ui.model) && !first.contains(&model_in_dracula), "{first:?}");
        let _ = ui.paint_rows();
        let idle = ui.painter.take_frame();
        assert!(!idle.contains(&ui.model), "an unchanged frame wrote the footer again: {idle:?}");

        // In the picker: the sample is drawn in the theme under the cursor.
        ui.open_theme_picker();
        let _ = ui.paint_rows();
        let opened = ui.painter.take_frame();
        let in_terminal = code_colour(&opened).expect("the sample's sentence is drawn");
        assert!(!in_terminal.contains(dracula_green), "{in_terminal:?}");
        let dracula = row_of(&ui, "Dracula");
        for _ in 0..dracula {
            let _ = ui.idle_event(&press(KeyCode::Down));
        }
        let _ = ui.paint_rows();
        let moved = ui.painter.take_frame();
        let in_dracula = code_colour(&moved);
        assert!(
            in_dracula.as_deref().is_some_and(|sgr| sgr != in_terminal && sgr.contains(dracula_green)),
            "the sentence's row kept the old theme's colours ({in_dracula:?}): {moved:?}"
        );
        for _ in 0..dracula {
            let _ = ui.idle_event(&press(KeyCode::Up));
        }
        let _ = ui.paint_rows();
        let back = ui.painter.take_frame();
        assert_eq!(code_colour(&back), Some(in_terminal), "the sentence's row kept Dracula's colours: {back:?}");
        let _ = ui.idle_event(&press(KeyCode::Esc));
        let _ = ui.paint_rows();
        let closed = ui.painter.take_frame();
        assert!(closed.contains(&ui.model) && !closed.contains(&model_in_dracula), "{closed:?}");

        // By name, with no picker over the head: the footer is drawn in the
        // theme's colour. (The line that says the theme moves the head's
        // rows too, so this half does not tell the repaint on its own — the
        // sample's sentence above does.)
        ui.apply_typed_theme("dracula");
        let _ = ui.paint_rows();
        let after = ui.painter.take_frame();
        assert!(after.contains(&model_in_dracula), "the footer kept the terminal's colour: {after:?}");
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A theme whose file held mistakes says so on its row, after its slug,
    /// every time the rows are made — the warning lines are said once. A
    /// theme whose file held none, a built-in theme and `terminal` have no
    /// mark. The rows are made of the entries alone: no home is read.
    #[test]
    fn a_theme_whose_file_has_mistakes_is_marked_on_its_row_every_time() {
        let entry = |slug: &str, label: &str, problems: usize| ThemeEntry {
            slug: slug.to_string(),
            label: label.to_string(),
            problems,
            is_terminal: slug == theme::TERMINAL_THEME_NAME,
            tone: None,
            swatch: Vec::new(),
        };
        let entries = [
            entry("terminal", "terminal", 0),
            entry("dracula", "Dracula", 0),
            entry("clean", "clean", 0),
            entry("mine", "mine", 2),
            entry("once", "once", 1),
        ];
        let shown_pinned = |current: &str, pinned: bool| -> Vec<(String, String, bool)> {
            theme_picker_rows(&entries, current, pinned)
                .into_iter()
                .map(|row| (row.label, row.description, row.dim))
                .collect()
        };
        let shown = |current: &str| shown_pinned(current, true);
        let row = |label: &str, description: &str| (label.to_string(), description.to_string(), false);

        let rows = shown("dracula");
        assert_eq!(
            rows,
            [
                row("terminal", "follows the terminal's theme"),
                row("Dracula (current)", "dracula · pinned"),
                row("clean", "clean"),
                row("mine", "mine · ⚠ 2 problems in its file"),
                row("once", "once · ⚠ 1 problem in its file"),
            ]
        );
        assert_eq!(strings::theme_file_problems(2), "⚠ 2 problems in its file");
        // The picker opened again: the mark is on the row again.
        assert_eq!(shown("dracula"), rows, "the mark is there every time the rows are made");
        // The theme in use keeps its mark beside the word that it is in use.
        assert_eq!(shown("mine")[3], row("mine (current)", "mine · pinned · ⚠ 2 problems in its file"));
        // A named theme the look or the colour depth keeps off the screen is
        // not pinned there — the terminal's colours show — and `terminal` never is.
        assert_eq!(shown_pinned("dracula", false)[1], row("Dracula (current)", "dracula"));
        assert_eq!(shown("terminal")[0], row("terminal (current)", "follows the terminal's theme"));
        assert!(shown("terminal").iter().all(|(_, description, _)| !description.contains("pinned")));
    }

    /// Types `word` into the open picker, a key a letter.
    fn type_word(ui: &mut Ui, word: &str) {
        for ch in word.chars() {
            let _ = ui.idle_event(&press(KeyCode::Char(ch)));
        }
    }

    /// The labels of the open theme picker's rows.
    fn labels(ui: &Ui) -> Vec<String> {
        let picker = ui.overlay().expect("the theme picker is open");
        picker.rows.iter().map(|row| row.label.clone()).collect()
    }

    /// The rows of the open theme picker, drawn on an 80 by 24 screen, that
    /// say no theme matches.
    fn no_match_lines(ui: &Ui) -> Vec<Line> {
        let picker = ui.overlay().expect("the theme picker is open");
        let drawn = picker.lines(80, 24);
        drawn.into_iter().filter(|line| line.plain().contains("no theme matches")).collect()
    }

    /// Letters typed in the picker narrow its list. `tok` leaves the two
    /// Tokyo Night themes, with the first one on and the query and the count
    /// in the row under the title; backspace brings the rows back with the
    /// cursor on the theme that is on. A word no theme has leaves one faded
    /// line where the list was and the theme the picker opened on, and then
    /// enter chooses nothing and a digit is one more character typed. Enter
    /// saves the row under the cursor of the rows left. One esc goes back to
    /// the first theme and closes, whatever was typed.
    #[test]
    fn theme_picker_filters_as_letters_are_typed() {
        if !style::in_fresh_run(&test_path("theme_picker_filters_as_letters_are_typed")) {
            return;
        }
        style::init(&Preferences::default());
        let initial = "{\n    \"z\": 1\n}\n";
        let (folder, settings) = settings_file("theme-filter", initial);
        let mut ui = ui_saving_to(&settings);
        assert!(theme::active().is_terminal());
        let total = theme::names().len();

        ui.open_theme_picker();
        let picker = ui.overlay().expect("the picker is open");
        assert_eq!(picker.rows.len(), total);
        assert_eq!(picker.note, strings::THEME_PICKER_NOTE);
        assert!(picker.note.ends_with("type to filter"), "{}", picker.note);

        assert!(picker.highlight_selected_row);
        let terminal = &picker.rows[0];
        assert_eq!(terminal.badge, None);
        assert!(terminal.swatch.is_empty());
        let dracula = picker.rows.iter().find(|row| row.label == "Dracula").expect("Dracula row");
        assert_eq!(dracula.badge, Some("dark"));
        assert_eq!(dracula.swatch, theme::find_builtin("dracula").expect("Dracula").preview_swatches());
        type_word(&mut ui, "light");
        assert!(labels(&ui).iter().any(|label| label == "Rose Pine Dawn"));
        assert!(ui.overlay().expect("tone filter").rows.iter().all(|row| row.badge == Some("light")));
        for _ in 0.."light".len() {
            let _ = ui.idle_event(&press(KeyCode::Backspace));
        }

        // `tok`: the two Tokyo Night themes, and the first of them on.
        type_word(&mut ui, "tok");
        assert_eq!(labels(&ui), ["Tokyo Night", "Tokyo Night Light"]);
        let picker = ui.overlay().expect("typing keeps the picker open");
        assert_eq!(picker.selected, 0);
        assert_eq!(theme::active().name, "tokyo-night", "the first row left is turned on");
        assert_eq!(picker.note, strings::theme_picker_note("tok", 2, total));
        let count = format!("2 of {total}");
        assert!(picker.note.contains("\"tok\"") && picker.note.contains(&count), "{}", picker.note);
        assert_eq!(read(&settings), initial, "typing saves nothing");

        // The rows back, one letter less at a time: the cursor stays on the
        // theme that is on.
        let _ = ui.idle_event(&press(KeyCode::Down));
        assert_eq!(theme::active().name, "tokyo-night-light");
        for _ in 0..3 {
            let _ = ui.idle_event(&press(KeyCode::Backspace));
        }
        let picker = ui.overlay().expect("backspace keeps the picker open");
        assert_eq!(picker.rows.len(), total, "every row is back");
        assert_eq!(picker.selected, row_of(&ui, "Tokyo Night Light"));
        assert_eq!(theme::active().name, "tokyo-night-light");
        assert_eq!(picker.note, strings::THEME_PICKER_NOTE);

        // A word no theme has: one faded line where the list was, and the
        // theme the picker opened on. Enter and a move choose nothing, and
        // a digit is one more character of the word no theme has.
        type_word(&mut ui, "zzz");
        let picker = ui.overlay().expect("no match keeps the picker open");
        assert!(picker.rows.is_empty(), "{:?}", labels(&ui));
        assert!(theme::active().is_terminal(), "no theme is under the cursor: the first one is on");
        assert_eq!(picker.note, strings::theme_picker_note("zzz", 0, total));
        let drawn = no_match_lines(&ui);
        assert_eq!(drawn.len(), 1, "one line says no theme matches");
        assert_eq!(drawn[0].plain().trim(), "no theme matches \"zzz\"");
        let mut words = drawn[0].spans.iter().filter(|span| !span.text.trim().is_empty());
        assert!(words.all(|span| span.style.dim), "the line is faded: {:?}", drawn[0]);
        for key in [KeyCode::Enter, KeyCode::Char('1'), KeyCode::Down] {
            let _ = ui.idle_event(&press(key));
            assert!(ui.overlay().is_some(), "{key:?} chooses nothing when no theme matches");
            assert!(theme::active().is_terminal(), "{key:?}");
        }
        assert_eq!(read(&settings), initial, "nothing was saved");
        assert!(!said(&ui).contains("theme →"), "nothing was chosen: {}", said(&ui));
        // One esc from there: closed, and still the first theme.
        let _ = ui.idle_event(&press(KeyCode::Esc));
        assert!(ui.overlay().is_none(), "esc closes the picker from the line that says no theme");
        assert!(theme::active().is_terminal());
        assert_eq!(read(&settings), initial);

        // Enter saves the row under the cursor of the rows left. (A number
        // would be one more character of the query here — the digit tests
        // below.)
        ui.open_theme_picker();
        type_word(&mut ui, "Tokyo N");
        assert_eq!(labels(&ui), ["Tokyo Night", "Tokyo Night Light"], "case and the blank are no matter");
        let _ = ui.idle_event(&press(KeyCode::Enter));
        assert!(ui.overlay().is_none(), "enter confirms");
        assert_eq!(theme::active().name, "tokyo-night");
        assert_eq!(crate::preferences::load_from_path(&settings).theme.as_deref(), Some("tokyo-night"));
        assert!(said(&ui).contains("theme → Tokyo Night"), "{}", said(&ui));
        let saved = read(&settings);

        // One esc, whatever was typed: the first theme, closed, nothing saved.
        ui.open_theme_picker();
        type_word(&mut ui, "dra");
        assert_eq!(labels(&ui), ["Dracula"]);
        assert_eq!(theme::active().name, "dracula");
        let _ = ui.idle_event(&press(KeyCode::Esc));
        assert!(ui.overlay().is_none(), "esc closes the picker with a query typed");
        assert_eq!(theme::active().name, "tokyo-night", "esc goes back to the theme it opened on");
        assert_eq!(read(&settings), saved, "esc leaves the file as it was");
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The cursor through a narrowed list, and the keys that are not the
    /// query. The line that says no theme matches names what is typed now;
    /// as letters are taken back the theme that is on keeps the cursor — the
    /// one match a shorter query turned on, or the theme the picker opened
    /// on when there was no row. Backspace with nothing typed, and a letter
    /// held with ctrl or alt, are no part of the query. The home, end and
    /// page keys move, and the theme follows.
    #[test]
    fn theme_picker_keeps_the_cursor_on_the_theme_that_is_on() {
        if !style::in_fresh_run(&test_path("theme_picker_keeps_the_cursor_on_the_theme_that_is_on")) {
            return;
        }
        style::init(&Preferences::default());
        let (folder, settings) = settings_file("theme-filter-cursor", "{}\n");
        let mut ui = ui_saving_to(&settings);
        let names = theme::names();
        let total = names.len();
        ui.open_theme_picker();

        type_word(&mut ui, "zzz");
        assert_eq!(labels(&ui), [""; 0], "no theme has `zzz`");
        type_word(&mut ui, "q");
        let drawn = no_match_lines(&ui);
        assert_eq!(drawn.len(), 1, "one line still, and it names what is typed now");
        assert_eq!(drawn[0].plain().trim(), "no theme matches \"zzzq\"");
        // A letter less at a time: `zz` is in Snazzy alone, so it is turned
        // on, and the cursor stays on it as the list grows.
        for _ in 0..4 {
            let _ = ui.idle_event(&press(KeyCode::Backspace));
        }
        let picker = ui.overlay().expect("still open");
        assert_eq!((picker.rows.len(), picker.selected), (total, row_of(&ui, "Snazzy")));
        assert_eq!(theme::active().name, "snazzy");
        assert!(no_match_lines(&ui).is_empty(), "the line goes when a theme matches again");
        // From no theme straight back to every row: the theme that is on
        // again — the one the picker opened on — is under the cursor.
        type_word(&mut ui, "q");
        assert!(ui.overlay().expect("still open").rows.is_empty());
        assert!(theme::active().is_terminal());
        let _ = ui.idle_event(&press(KeyCode::Backspace));
        let picker = ui.overlay().expect("still open");
        assert_eq!((picker.rows.len(), picker.selected), (total, 0));
        assert!(theme::active().is_terminal());

        // Backspace with nothing typed, and a letter held with ctrl or alt,
        // change nothing.
        let _ = ui.idle_event(&press(KeyCode::Backspace));
        for modifiers in [KeyModifiers::ALT, KeyModifiers::CONTROL] {
            let _ = ui.idle_event(&Event::Key(KeyEvent::new(KeyCode::Char('d'), modifiers)));
        }
        let picker = ui.overlay().expect("still open");
        assert_eq!((picker.rows.len(), picker.selected), (total, 0));
        assert_eq!(picker.note, strings::THEME_PICKER_NOTE);

        // Home, End and the page keys move, and the theme follows.
        let _ = ui.idle_event(&press(KeyCode::End));
        assert_eq!(ui.overlay().expect("still open").selected, total - 1);
        assert_eq!(theme::active().name, names[total - 1]);
        let _ = ui.idle_event(&press(KeyCode::PageUp));
        assert_eq!(ui.overlay().expect("still open").selected, total - 11);
        assert_eq!(theme::active().name, names[total - 11]);
        let _ = ui.idle_event(&press(KeyCode::Home));
        assert_eq!(ui.overlay().expect("still open").selected, 0);
        assert!(theme::active().is_terminal());
        let _ = ui.idle_event(&press(KeyCode::PageDown));
        assert_eq!(ui.overlay().expect("still open").selected, 10);
        assert_eq!(theme::active().name, names[10]);
        // The page keys stop at the ends.
        for _ in 0..total {
            let _ = ui.idle_event(&press(KeyCode::PageDown));
        }
        assert_eq!(ui.overlay().expect("still open").selected, total - 1);

        let _ = ui.idle_event(&press(KeyCode::Esc));
        assert!(ui.overlay().is_none());
        assert!(theme::active().is_terminal());
        assert_eq!(read(&settings), "{}\n", "nothing was saved");
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A digit typed once something is typed is one more character of the
    /// query, so a name with digits in it — `theme-12` — is typed to its
    /// end, and no row is picked or saved on the way. A digit no theme has
    /// leaves no row and the theme the picker opened on. A digit held with
    /// ctrl or alt is a chord, as a letter is. Enter saves the one theme the
    /// query came down to.
    #[test]
    fn a_digit_typed_while_filtering_joins_the_query_and_saves_nothing() {
        if !style::in_fresh_run(&test_path("a_digit_typed_while_filtering_joins_the_query_and_saves_nothing")) {
            return;
        }
        style::init(&Preferences::default());
        let own = r##"{"colors":{"accent":"#112233"}}"##;
        let files = [("theme-12.json", own), ("theme-13.json", own)];
        let themes = themes_folder("theme-digit-themes", &files, theme_files::MAX_THEME_FILES);
        let initial = "{\n    \"z\": 1,\n    \"a\": true\n}\n";
        let saved = "{\n    \"z\": 1,\n    \"a\": true,\n    \"theme\": \"theme-12\"\n}\n";
        let (folder, settings) = settings_file("theme-digit", initial);
        let mut ui = ui_saving_to(&settings);
        assert!(theme::active().is_terminal());

        ui.open_theme_picker();
        let total = theme::names().len();
        assert_eq!(ui.overlay().expect("the picker is open").rows.len(), total);
        type_word(&mut ui, "theme-");
        assert_eq!(labels(&ui), ["theme-12", "theme-13"], "the person's two themes");
        assert_eq!(theme::active().name, "theme-12", "the first row left is turned on");

        // A digit no theme has: no row, and the theme the picker opened on.
        let _ = ui.idle_event(&press(KeyCode::Char('9')));
        let picker = ui.overlay().expect("a digit typed keeps the picker open");
        assert!(picker.rows.is_empty(), "`9` is typed, and picks no row: {:?}", labels(&ui));
        assert_eq!(picker.note, strings::theme_picker_note("theme-9", 0, total));
        assert!(theme::active().is_terminal(), "no theme matches: the first one is on again");
        let _ = ui.idle_event(&press(KeyCode::Enter));
        assert!(ui.overlay().is_some(), "enter chooses nothing when no theme matches");
        let _ = ui.idle_event(&press(KeyCode::Backspace));
        assert_eq!(labels(&ui), ["theme-12", "theme-13"]);

        // `1` is in both names: both rows stay, and no row is picked.
        let _ = ui.idle_event(&press(KeyCode::Char('1')));
        let picker = ui.overlay().expect("a digit typed keeps the picker open");
        assert_eq!(picker.note, strings::theme_picker_note("theme-1", 2, total));
        assert_eq!(labels(&ui), ["theme-12", "theme-13"]);
        assert_eq!(std::fs::read(&settings).expect("read"), initial.as_bytes(), "a digit typed saves nothing");
        assert!(!said(&ui).contains("theme →"), "nothing was chosen: {}", said(&ui));

        // Held with ctrl or alt it is a chord, and no part of the query.
        for modifiers in [KeyModifiers::ALT, KeyModifiers::CONTROL] {
            let _ = ui.idle_event(&Event::Key(KeyEvent::new(KeyCode::Char('2'), modifiers)));
        }
        let picker = ui.overlay().expect("a chord keeps the picker open");
        assert_eq!(picker.note, strings::theme_picker_note("theme-1", 2, total));
        assert_eq!(read(&settings), initial, "a chord saves nothing");

        // `2`: the one theme the query names is on, and enter saves it.
        let _ = ui.idle_event(&press(KeyCode::Char('2')));
        assert_eq!(labels(&ui), ["theme-12"]);
        assert_eq!(theme::active().name, "theme-12");
        assert_eq!(read(&settings), initial, "typing saves nothing");
        let _ = ui.idle_event(&press(KeyCode::Enter));
        assert!(ui.overlay().is_none(), "enter closes the picker");
        assert_eq!(theme::active().name, "theme-12");
        assert_eq!(read(&settings), saved, "only the theme member is new");
        assert!(said(&ui).contains("theme → theme-12"), "{}", said(&ui));
        let _ = std::fs::remove_dir_all(&folder);
        let _ = std::fs::remove_dir_all(&themes);
    }

    /// With nothing typed a number picks its row and saves it, as in every
    /// numbered picker — and again once what was typed is taken back.
    #[test]
    fn a_digit_with_nothing_typed_still_picks_its_row() {
        if !style::in_fresh_run(&test_path("a_digit_with_nothing_typed_still_picks_its_row")) {
            return;
        }
        style::init(&Preferences::default());
        let (folder, settings) = settings_file("theme-digit-row", "{}\n");
        let mut ui = ui_saving_to(&settings);
        let names = theme::names();
        let saved_theme = || crate::preferences::load_from_path(&settings).theme;

        ui.open_theme_picker();
        let _ = ui.idle_event(&press(KeyCode::Char('2')));
        assert!(ui.overlay().is_none(), "a number confirms");
        assert_eq!(theme::active().name, names[1], "row two is the second theme");
        assert_eq!(saved_theme().as_ref(), Some(&names[1]));

        // A letter typed and taken back: nothing is typed again.
        ui.open_theme_picker();
        type_word(&mut ui, "d");
        assert_ne!(ui.overlay().expect("still open").note, strings::THEME_PICKER_NOTE);
        let _ = ui.idle_event(&press(KeyCode::Backspace));
        let picker = ui.overlay().expect("still open");
        assert_eq!((picker.rows.len(), picker.note.as_str()), (names.len(), strings::THEME_PICKER_NOTE));
        let _ = ui.idle_event(&press(KeyCode::Char('3')));
        assert!(ui.overlay().is_none(), "a number confirms once nothing is typed again");
        assert_eq!(theme::active().name, names[2], "row three is the third theme");
        assert_eq!(saved_theme().as_ref(), Some(&names[2]));
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// What a query finds, from the entries alone: a theme whose visible
    /// name or slug holds it, whatever the case, a blank and a hyphen being
    /// one — in the whole list's order.
    #[test]
    fn filter_matching_ignores_case_and_treats_blanks_as_hyphens() {
        let entry = |slug: &str, label: &str| ThemeEntry {
            slug: slug.to_string(),
            label: label.to_string(),
            problems: 0,
            is_terminal: slug == theme::TERMINAL_THEME_NAME,
            tone: None,
            swatch: Vec::new(),
        };
        let all = [
            entry("terminal", "terminal"),
            entry("github-light", "GitHub Light"),
            entry("nord", "Nord"),
            entry("tokyo-night", "Tokyo Night"),
            entry("tokyo-night-light", "Tokyo Night Light"),
            entry("my-nord", "my-nord"),
        ];
        let found = |query: &str| -> Vec<String> {
            theme_entries_matching(&all, query).into_iter().map(|entry| entry.slug).collect()
        };
        let every: Vec<String> = all.iter().map(|entry| entry.slug.clone()).collect();

        assert_eq!(found(""), every, "nothing typed finds every theme");
        for query in ["TOKYO night", "tokyo-night", "Tokyo Night", "tokyo night", "TOKYO-NIGHT", "kyo n"] {
            assert_eq!(found(query), ["tokyo-night", "tokyo-night-light"], "{query:?}");
        }
        assert_eq!(found("night l"), ["tokyo-night-light"]);
        assert_eq!(found("NORD"), ["nord", "my-nord"], "in the list's order");
        assert_eq!(found("my nord"), ["my-nord"], "a blank typed finds the slug's hyphen");
        assert_eq!(found("hub-l"), ["github-light"], "a hyphen typed finds the name's blank");
        assert_eq!(found("light"), ["github-light", "tokyo-night-light"]);
        assert_eq!(found("term"), ["terminal"]);
        assert!(found("tokyonight").is_empty(), "letters run together are another word");
        assert!(found("zzz").is_empty());

        // The entries found are the ones given, whole.
        assert_eq!(theme_entries_matching(&all, "nord"), [all[2].clone(), all[5].clone()]);

        // Tone matches whole words only (`dark` / `light`), never substrings
        // like `a` or `gh` that would drag in unrelated themes.
        let with_tone = |slug: &str, label: &str, tone: Option<&'static str>| ThemeEntry {
            slug: slug.to_owned(),
            label: label.to_owned(),
            problems: 0,
            is_terminal: false,
            tone,
            swatch: Vec::new(),
        };
        let toned = vec![
            with_tone("nord", "Nord", Some("dark")),
            with_tone("dracula", "Dracula", Some("dark")),
            with_tone("solarized-light", "Solarized Light", Some("light")),
            with_tone("rose-pine-dawn", "Rose Pine Dawn", Some("light")),
        ];
        let found_toned = |query: &str| -> Vec<String> {
            theme_entries_matching(&toned, query).into_iter().map(|e| e.slug).collect()
        };
        assert_eq!(found_toned("a"), ["dracula", "solarized-light", "rose-pine-dawn"]);
        assert!(
            !found_toned("a").contains(&"nord".to_owned()),
            "a single letter inside 'dark' must not keep a dark theme without 'a' in its name"
        );
        assert_eq!(found_toned("gh"), ["solarized-light"]);
        assert!(
            !found_toned("gh").contains(&"rose-pine-dawn".to_owned()),
            "'gh' inside 'light' must not keep a light theme without 'gh' in its name"
        );
        assert_eq!(found_toned("dark"), ["nord", "dracula"]);
        assert_eq!(found_toned("light"), ["solarized-light", "rose-pine-dawn"]);
    }

    /// The row under the title on an 80-column terminal: its last words —
    /// that typing narrows the list, and with a query the count — are not
    /// cut off, however long the query is.
    #[test]
    fn the_picker_note_keeps_its_last_words_in_eighty_columns() {
        // The frame draws the row two cells in.
        let fits = |note: &str| crate::tui::ansi::str_width(note) + 2 <= 80;
        assert!(fits(strings::THEME_PICKER_NOTE), "{}", strings::THEME_PICKER_NOTE);
        assert_eq!(
            strings::theme_picker_note("tok", 2, 31),
            "filter: \"tok\" · 2 of 31 — backspace clears"
        );
        assert_eq!(strings::theme_no_match("tok"), "no theme matches \"tok\"");
        for long in ["z".repeat(200), "한".repeat(100)] {
            let note = strings::theme_picker_note(&long, 0, 231);
            assert!(fits(&note), "{note}");
            assert!(note.contains('…') && note.ends_with("· 0 of 231 — backspace clears"), "{note}");
            let line = strings::theme_no_match(&long);
            assert!(fits(&line) && line.contains('…'), "{line}");
        }
    }

    /// Criterion 6: a slug or a visible name, in any case, is set and saved
    /// and said; a name no theme has — or one shaped like a path — changes
    /// nothing and is answered with the names there are.
    #[test]
    fn slash_theme_with_a_name_sets_and_saves_and_refuses_an_unknown_or_path_shaped_one() {
        if !style::in_fresh_run(&test_path(
            "slash_theme_with_a_name_sets_and_saves_and_refuses_an_unknown_or_path_shaped_one",
        )) {
            return;
        }
        style::init(&Preferences::default());
        let initial = "{\n  \"z\": 1\n}\n";
        let (folder, settings) = settings_file("theme-typed", initial);
        let mut ui = ui_saving_to(&settings);

        for (typed, slug, label) in [
            ("Dracula", "dracula", "Dracula"),
            ("tokyo night", "tokyo-night", "Tokyo Night"),
            ("NORD", "nord", "Nord"),
        ] {
            ui.pending_history.clear();
            ui.apply_typed_theme(typed);
            assert_eq!(theme::active().name, slug, "{typed:?}");
            assert_eq!(crate::preferences::load_from_path(&settings).theme.as_deref(), Some(slug), "{typed:?}");
            assert!(said(&ui).contains(&format!("theme → {label}")), "{typed:?}: {}", said(&ui));
        }
        assert_eq!(read(&settings), "{\n  \"z\": 1,\n  \"theme\": \"nord\"\n}\n");

        let before = read(&settings);
        for bad in ["../x", "a/b", "..\\x", "nord.json", "no-such-theme"] {
            ui.pending_history.clear();
            ui.apply_typed_theme(bad);
            assert_eq!(theme::active().name, "nord", "{bad:?} changed the theme");
            assert_eq!(read(&settings), before, "{bad:?} changed the settings");
            let answer = said(&ui);
            assert!(
                answer.contains("terminal") && answer.contains("dracula") && answer.contains("nord"),
                "{bad:?} is answered with the names there are: {answer}"
            );
        }
        assert!(ui.overlay().is_none(), "a name opens no picker");

        ui.apply_typed_theme("terminal");
        assert!(theme::active().is_terminal());
        assert_eq!(read(&settings), initial, "terminal takes the key out again");

        // The same while a turn runs (criterion 7): the line is not put off.
        ui.turn_slash("theme dracula");
        assert_eq!(theme::active().name, "dracula");
        assert_eq!(crate::preferences::load_from_path(&settings).theme.as_deref(), Some("dracula"));
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A theme whose file is in the themes folder past the cap is not an
    /// unknown name: the start warning and `/theme <name>` say that it was
    /// not read and why, with the cap the folder was read by, and nothing is
    /// saved. A name no file has, a file the read took that made no theme, a
    /// folder and a path-shaped name are said in the words there were; a
    /// theme inside the cap is taken without a word. The unread file is
    /// never opened: what is wrong in it is not said.
    #[test]
    fn a_theme_past_the_cap_says_why_it_was_not_read() {
        if !style::in_fresh_run(&test_path("a_theme_past_the_cap_says_why_it_was_not_read")) {
            return;
        }
        style::init(&Preferences::default());
        let (own, broken) = (r##"{"colors":{"accent":"#112233"}}"##, "{ not valid json");
        let longest = "z".repeat(64);
        let longest_file = format!("{longest}.json");
        // By name the first three are `aa-broken`, `alpha` and `bravo`.
        let files = [
            ("aa-broken.json", broken),
            ("alpha.json", own),
            ("bravo.json", own),
            ("charlie.json", own),
            ("zz-mine.json", broken),
            (longest_file.as_str(), own),
        ];
        let themes = themes_folder("theme-cap-themes", &files, 3);
        std::fs::create_dir_all(themes.join("zz-folder.json")).expect("a folder named as a theme file is");
        let initial = "{\n  \"z\": 1\n}\n";
        let (folder, settings) = settings_file("theme-cap", initial);
        let mut ui = ui_saving_to(&settings);
        let named = |name: &str| Preferences { theme: Some(name.to_string()), ..Preferences::default() };
        let past = |name: &str| format!("theme {name:?} was not read: it is past the first 3 theme files by name");
        assert_eq!(past("zz-mine"), strings::theme_past_cap("zz-mine", 3));

        // At start, by the setting and by `ZO_THEME`, as the name was written.
        for typed in ["zz-mine", "ZZ Mine", "charlie", longest.as_str()] {
            let expected = Some(format!("{}; using terminal", past(typed)));
            let by_setting = theme::choose(&named(typed), None);
            let by_env = theme::choose(&Preferences::default(), Some(typed));
            for (chosen, warning) in [by_setting, by_env] {
                assert!(chosen.is_terminal(), "{typed:?}");
                assert_eq!(warning, expected, "{typed:?}");
            }
        }
        // A name no file has, a file the read took that made no theme and a
        // folder named as a theme file is: unknown, in the words there were.
        for unknown in ["no-such-theme", "aa-broken", "zz-folder"] {
            let (chosen, warning) = theme::choose(&named(unknown), None);
            assert!(chosen.is_terminal(), "{unknown:?}");
            assert_eq!(warning, Some(format!("unknown theme {unknown:?}; using terminal")), "{unknown:?}");
        }
        let (_, warning) = theme::choose(&named("../x"), None);
        assert_eq!(warning.as_deref(), Some("invalid theme name \"../x\"; using terminal"));
        // A theme inside the cap is taken, and nothing is said.
        for inside in ["alpha", "bravo"] {
            let (chosen, warning) = theme::choose(&named(inside), None);
            assert_eq!((chosen.name.as_str(), warning), (inside, None), "{inside:?}");
        }
        // The unread file was never opened: what is wrong in it is not said.
        let warnings = crate::runtime_support::drain_startup_warnings();
        assert!(warnings.iter().any(|line| line.contains("aa-broken.json")), "{warnings:?}");
        assert!(warnings.iter().any(|line| line.contains("only the first 3 by name are read")), "{warnings:?}");
        assert!(!warnings.iter().any(|line| line.contains("zz-mine.json")), "{warnings:?}");

        // `/theme <name>`: the same reason on one row, in place of the names.
        for typed in ["zz-mine", "ZZ Mine"] {
            ui.pending_history.clear();
            ui.apply_typed_theme(typed);
            let answer = said(&ui);
            assert!(answer.contains(&past(typed)), "{typed:?}: {answer}");
            assert!(!answer.contains("dracula") && !answer.contains("no theme is named"), "{typed:?}: {answer}");
            assert_eq!(answer.lines().filter(|row| !row.trim().is_empty()).count(), 1, "{typed:?}: {answer}");
            assert!(theme::active().is_terminal(), "{typed:?} changed the theme");
            assert_eq!(read(&settings), initial, "{typed:?} changed the settings");
        }
        // A name no file has is answered with the names there are, as it was.
        for unknown in ["no-such-theme", "aa-broken"] {
            ui.pending_history.clear();
            ui.apply_typed_theme(unknown);
            let answer = said(&ui);
            let opening = format!("no theme is named {unknown:?} — the themes: terminal,");
            assert!(answer.contains(&opening) && answer.contains("dracula"), "{unknown:?}: {answer}");
            assert!(!answer.contains("was not read"), "{unknown:?}: {answer}");
        }
        assert_eq!(read(&settings), initial, "nothing was saved");

        // The longest name there can be, with the real cap: two rows of an
        // 80-column terminal at most, for the warning at start and the answer.
        let reason = strings::theme_past_cap(&longest, theme_files::MAX_THEME_FILES);
        assert!(reason.contains(&format!("the first {} theme files", theme_files::MAX_THEME_FILES)), "{reason}");
        for (level, text) in [(SystemLevel::Warn, format!("{reason}; using terminal")), (SystemLevel::Info, reason)] {
            // A blank row stands above the words.
            let rows = crate::tui::cells::system_cell(level, &text, 80);
            assert!(rows.len() <= 3, "{} rows: {text}", rows.len());
            assert!(rows.iter().all(|row| crate::tui::ansi::str_width(&row.plain()) <= 80), "{text}");
        }
        let _ = std::fs::remove_dir_all(&folder);
        let _ = std::fs::remove_dir_all(&themes);
    }

    /// Criterion 7: a key reaches the open picker on both roads — an idle
    /// screen's and a running turn's. A turn cannot be started in a unit
    /// test, so the two call sites are counted where they are written.
    #[test]
    fn the_theme_picker_takes_its_keys_idle_and_mid_turn() {
        let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/tui/app.rs"))
            .expect("read this file");
        let call = concat!("self.theme_picker", "_key(");
        assert_eq!(source.matches(call).count(), 2, "the idle road and the mid-turn road");
        let arms = concat!("Slash::", "Theme");
        assert_eq!(source.matches(arms).count(), 4, "bare and named, idle and mid-turn");
    }

    /// A saved theme names the 16-colour limit. A write error and an
    /// environment override each have their own message.
    #[test]
    fn a_chosen_theme_says_what_keeps_it_from_showing_or_lasting() {
        let dracula = theme::find("dracula").expect("the dracula theme");
        let terminal = theme::Theme::terminal();

        // Where it shows, it says whether a change of the terminal's theme reaches it.
        assert_eq!(
            theme_chosen_note(&dracula, None, true, None),
            (SystemLevel::Info, "theme → Dracula · pinned — /theme terminal follows the terminal's theme".to_string())
        );
        assert_eq!(
            theme_chosen_note(&terminal, None, true, None),
            (SystemLevel::Info, "theme → terminal · follows the terminal's theme".to_string())
        );

        let (_, sixteen) = theme_chosen_note(&dracula, None, false, None);
        assert!(sixteen.starts_with("theme → Dracula") && sixteen.contains("16 colors"), "{sixteen}");
        // `terminal` is what that draws anyway: nothing to add.
        assert_eq!(
            theme_chosen_note(&terminal, None, false, None).1,
            "theme → terminal"
        );

        let (_, env) = theme_chosen_note(&dracula, None, true, Some("nord"));
        assert!(env.starts_with("theme → Dracula") && env.contains("ZO_THEME"), "{env}");

        let (level, failed) = theme_chosen_note(&dracula, Some("permission denied"), true, None);
        assert_eq!(level, SystemLevel::Error);
        assert!(
            failed.contains("Dracula") && failed.contains("not saved") && failed.contains("permission denied"),
            "{failed}"
        );
    }
}
