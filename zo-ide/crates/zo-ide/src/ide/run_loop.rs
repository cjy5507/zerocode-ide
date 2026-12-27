//! REPL 본체 — stdin 단일 소유자와 턴 드라이버를 잇는 `select!` 상태기계.
//!
//! 터미널 상태를 절대 건드리지 않는다: raw mode 도 alt screen 도 없고, 입출력이
//! 다 터미널일 때 시작과 끝에 bracketed-paste 모드 스위치(`ESC[?2004h`/`l`)만
//! 낸다 — IDE 의 프롬프트 배달·붙여넣기 계약이 그 모드를 본다. 화면은 전부 [`Renderer`] 가 그린다.
//!
//! 한 턴의 배선은 `crate::session::turn_scaffold::TurnScaffold` 가 든다 —
//! 이 파일과 [`crate::tui::app`] 이 같은 한 벌을 쓴다. `ChannelPrompter` + 권한
//! 펌프가 권한 요청을 `RenderBlock::PermissionPrompt` 로 바꿔 렌더 채널에 싣고,
//! `TuiUserQuestionChannel` 이 질문을 같은 채널에 싣는다. 여기 남는 것은 화면
//! 처리뿐이다: 렌더러는 둘을 **파킹**해 돌려주고, 다음 stdin 줄이 답이 된다.
//! 턴 중 다른 줄은 스티어 큐로.

use std::io::Write;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use futures_util::FutureExt;
use runtime::message_stream::{BlockIdGen, PermissionDecision, RenderBlock, SystemLevel, ToolCallStatus};
use tokio::sync::{mpsc, watch};

use super::args::{HeadlessLoop, HeadlessLoopTrigger, RenderFlags};
#[cfg(test)]
use super::events::{forward_subagent_frames, SubagentFrameSink};
use super::input::{spawn_stdin_pump, ContinueReading, InputEvent};
use super::prompt::PendingPrompt;
use super::reporter::{HookReporter, ToolCallFacts};
use super::channel::state::Command;
use super::channel::wire::ResolvedBy;
use super::events::{self, start_subagent_frame_relay, PromptKind};
use super::render::{InputSource, RenderOptions, Renderer, SessionBanner};
use crate::session::plain_session::{permission_label, PlainSession};
use crate::session::stream::{TurnAborted, TurnVerdict};
use crate::session::turn_scaffold::TurnScaffold;
use crate::slash::Slash;
use crate::autonomy::driver::{self, wait_for_wakeup, Drive, LoopTurnEnd, TurnOutcome};
use crate::autonomy::loops::LoopTurn;

const PASTE_MODE_ON: &str = "\u{1b}[?2004h";
const PASTE_MODE_OFF: &str = "\u{1b}[?2004l";
/// 유휴 상태에서 Ctrl-C 두 번이 이 간격 안에 오면 종료.
const DOUBLE_INTERRUPT_WINDOW: Duration = Duration::from_secs(1);
/// How long a run has to leave once a SIGTERM came, and a login that is being
/// renewed to reach its file.
pub const LEAVE_GRACE: Duration = Duration::from_secs(5);

/// Restores bracketed-paste mode (`PASTE_MODE_OFF`) on every exit path when
/// plain mode enabled it, including errors returned by `finalize_run`.
struct PasteModeGuard {
    enabled: bool,
}

impl PasteModeGuard {
    fn enter(enabled: bool) -> Self {
        if enabled {
            let mut stdout = std::io::stdout();
            let _ = stdout.write_all(PASTE_MODE_ON.as_bytes());
            let _ = stdout.flush();
        }
        Self { enabled }
    }

    fn exit_to<W: Write>(&mut self, out: &mut W) {
        if self.enabled {
            self.enabled = false;
            let _ = out.write_all(PASTE_MODE_OFF.as_bytes());
            let _ = out.flush();
        }
    }

    fn exit(&mut self) {
        let mut stdout = std::io::stdout();
        self.exit_to(&mut stdout);
    }
}

impl Drop for PasteModeGuard {
    fn drop(&mut self) {
        self.exit();
    }
}

/// Persistent Ctrl-C listener kept outside `select!` loops so another ready
/// branch never drops an already-delivered interrupt.
struct CtrlC {
    #[cfg(unix)]
    signal: Option<tokio::signal::unix::Signal>,
    #[cfg(windows)]
    signal: Option<tokio::signal::windows::CtrlC>,
    /// [`hear_sigterm`].
    sigterm: watch::Receiver<bool>,
}

/// Turns `true` with the first SIGTERM: an interrupt after which the run
/// opens no further turn and leaves. This process and the commands it waits
/// for, a helper's included, do not outlive [`LEAVE_GRACE`] unless a login is
/// being renewed then. A second signal says nothing new: `timeout` always sends
/// two, one to the process and one to its group.
fn hear_sigterm() -> watch::Receiver<bool> {
    let (heard, sigterm) = watch::channel(false);
    #[cfg(unix)]
    if let Ok(own) = tokio::runtime::Builder::new_current_thread().enable_io().build() {
        // Registered before this returns: a signal from here on is heard.
        let listener = {
            let _inside = own.enter();
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        };
        // A thread and a runtime of its own: the run's may be what hangs, and
        // it hears nothing any more once it is being shut down.
        std::thread::spawn(move || {
            if listener.is_ok_and(|mut listener| own.block_on(listener.recv()).is_some()) {
                let _ = heard.send(true);
                std::thread::sleep(LEAVE_GRACE);
                runtime::end_foreground_commands();
                api::oauth_store::let_renewals_finish(LEAVE_GRACE);
                std::process::exit(143);
            }
        });
    }
    #[cfg(not(unix))]
    drop(heard);
    sigterm
}

impl CtrlC {
    fn new() -> Self {
        Self {
            #[cfg(unix)]
            signal: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()).ok(),
            #[cfg(windows)]
            signal: tokio::signal::windows::ctrl_c().ok(),
            sigterm: hear_sigterm(),
        }
    }

    #[cfg(test)]
    fn disabled() -> Self {
        Self {
            #[cfg(any(unix, windows))]
            signal: None,
            sigterm: watch::channel(false).1,
        }
    }

    /// Whether a SIGTERM came: the run is on its way out.
    fn terminated(&self) -> bool {
        *self.sigterm.borrow()
    }

    /// The next Ctrl-C, or the first SIGTERM.
    async fn wait(&mut self) {
        #[cfg(any(unix, windows))]
        let signal = &mut self.signal;
        let interrupt = async {
            #[cfg(any(unix, windows))]
            if let Some(listener) = signal.as_mut() {
                if listener.recv().await.is_some() {
                    return;
                }
                *signal = None;
            }
            std::future::pending::<()>().await;
        };
        tokio::select! {
            () = interrupt => {}
            Ok(()) = self.sigterm.changed() => {}
        }
    }
}

enum IdleEvent {
    Interrupt,
    Input(Option<InputEvent>),
    Wakeup,
    Command(Command),
}

/// Idle `select!` order: consume an already-ready Ctrl-C before starting a
/// new input turn so an interrupt delivered while idle cannot cancel the
/// next prompt.
async fn next_idle_event<F: std::future::Future<Output = ()>>(
    ctrl_c: F,
    input_rx: &mut mpsc::Receiver<InputEvent>,
    input_open: bool,
    next_wakeup: Option<u64>,
    ide: Option<&events::EventsChannel>,
) -> IdleEvent {
    tokio::select! {
        biased;
        () = ctrl_c => IdleEvent::Interrupt,
        event = input_rx.recv(), if input_open => IdleEvent::Input(event),
        () = wait_for_wakeup(next_wakeup) => IdleEvent::Wakeup,
        command = events::next_command(ide) => IdleEvent::Command(command),
    }
}

static KEEP_LIST_HELP: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    Slash::CATALOG.iter().filter(|command| command.handled_in_pipe())
        .map(|command| format!("{:<20} {}", command.name(), command.description()))
        .collect::<Vec<_>>().join("\n")
});

/// 루프가 끝난 이유 — 세션 종료 훅의 `reason` 이 된다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    /// `/exit` · Ctrl-D · Ctrl-C 두 번.
    UserExit,
    /// stdout 이 닫혔다(호스트가 패인을 죽였다).
    OutputClosed,
    /// The requested bounded headless loop reached its completion condition.
    LoopCompleted,
    /// An until-loop or autonomy budget stopped before completion.
    AutonomousLimit,
    /// Ctrl-C or an interrupted unattended turn stopped the headless loop.
    Interrupted,
}

impl ExitReason {
    const fn hook_reason(self) -> &'static str {
        match self {
            ExitReason::UserExit => "exit",
            ExitReason::OutputClosed => "output_closed",
            ExitReason::LoopCompleted => "loop_completed",
            ExitReason::AutonomousLimit => "autonomy_limit",
            ExitReason::Interrupted => "interrupted",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeadlessRunOutcome {
    pub reason: ExitReason,
    pub exit_code: u8,
}

/// Nobody is at the keyboard — stdin is not a terminal, or it has already
/// closed — so a parked prompt must be decided by policy rather than waited
/// on: left parked it held the turn forever (a headless `zo --plain` under
/// `workspace-write` sat on a `bash` approval for six minutes in a benchmark
/// while Claude Code and codex finished; 2026-09-02). A permission prompt — a
/// tool call's, or a question zo asks itself — is approved once when the mode
/// allows writes at all: by the answer that allows it once, never by a lasting
/// one, whose rule would outlive the run in the person's settings (t-81117).
/// It is refused under read-only or when no answer allows it once, and a call
/// only a person may allow is refused whatever the mode; a question from the
/// model has no answer to give and is dismissed. Either way the turn goes on,
/// and the note says what was decided in the person's absence.
fn decide_unattended<W: Write>(
    prompt: PendingPrompt,
    mode: core_types::PermissionMode,
    renderer: &mut Renderer<W>,
) -> Option<PendingPrompt> {
    match prompt {
        // A tool call only a person may allow offers no lasting allow
        // (t-80732: a kill the guard puts to a person). Nobody is here to
        // allow it, so it is refused — never approved once in their absence.
        PendingPrompt::Permission(inner)
            if inner.question.is_none()
                && !inner
                    .choices
                    .iter()
                    .any(|choice| choice.decision == runtime::message_stream::PermissionDecision::AllowAlways) =>
        {
            let tool = core_types::tool_names::wire_tool_name(&inner.tool_name).to_string();
            PendingPrompt::Permission(inner).dismiss();
            note(renderer, &format!("unattended: {tool} denied (only a person may allow it)"));
            None
        }
        // The default choices put the lasting allow on "y" (t-81117): answered
        // by that key, a call's rule stayed for the rest of the run and was
        // written into the person's `.zo/settings.local.json` at its end, and
        // the ladder's switch went on for the session. So the answer is picked
        // by what it decides, not by its key. A question names no tool; the
        // note names it by its title.
        PendingPrompt::Permission(inner) => {
            let subject = inner
                .question
                .as_ref()
                .map_or_else(
                    || core_types::tool_names::wire_tool_name(&inner.tool_name).to_string(),
                    |asked| asked.title.clone(),
                );
            let writes = !matches!(mode, core_types::PermissionMode::ReadOnly);
            let once = writes
                && inner
                    .choices
                    .iter()
                    .any(|choice| choice.decision == runtime::message_stream::PermissionDecision::AllowOnce);
            if once {
                let _ = inner
                    .responder
                    .send(runtime::message_stream::PermissionDecision::AllowOnce);
            } else {
                PendingPrompt::Permission(inner).dismiss();
            }
            note(
                renderer,
                &if once {
                    format!("unattended: {subject} approved once ({})", permission_label(mode))
                } else if writes {
                    format!("unattended: {subject} denied (no answer allows it once)")
                } else {
                    format!("unattended: {subject} denied (read-only)")
                },
            );
            None
        }
        PendingPrompt::Question(inner) => {
            PendingPrompt::Question(inner).dismiss();
            note(renderer, "unattended: a question had nobody to answer it; the turn goes on");
            None
        }
    }
}

/// Dismiss a prompt on a closed interactive TTY without ever auto-approving:
/// once the person's terminal input is closed (mid-turn `/exit` or TTY EOF),
/// no new tool approval may be granted and no prompt may stay parked.
fn dismiss_closed_tty_prompt<W: Write>(
    prompt: PendingPrompt,
    prompt_id: Option<u64>,
    renderer: &mut Renderer<W>,
    retire: impl FnOnce(Option<u64>, ResolvedBy),
) {
    let message = match &prompt {
        PendingPrompt::Permission(inner) => {
            let subject = inner.question.as_ref().map_or_else(
                || core_types::tool_names::wire_tool_name(&inner.tool_name).to_string(),
                |asked| asked.title.clone(),
            );
            format!("input closed: {subject} denied")
        }
        PendingPrompt::Question(_) => {
            "input closed: question dismissed; the turn goes on".to_string()
        }
    };
    retire(prompt_id, ResolvedBy::Dismissed);
    prompt.dismiss();
    note(renderer, &message);
}

#[derive(Debug, Clone, Copy)]
struct TurnPromptPolicy {
    unattended: bool,
    autonomous: bool,
    permission_mode: core_types::PermissionMode,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum TurnCancelState {
    #[default]
    Active,
    Exiting,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CancelledPrompt {
    input: CancelledInput,
    remaining: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CancelledInput {
    Permission {
        keys: Vec<char>,
        person_only: bool,
    },
    Question {
        options_len: usize,
        multi_select: bool,
    },
}

impl CancelledPrompt {
    fn from_pending(prompt: &PendingPrompt, remaining: usize) -> Self {
        let input = match prompt {
            PendingPrompt::Permission(prompt) => CancelledInput::Permission {
                keys: prompt
                    .choices
                    .iter()
                    .map(|choice| choice.key.to_ascii_lowercase())
                    .collect(),
                person_only: prompt.person_only,
            },
            PendingPrompt::Question(prompt) => CancelledInput::Question {
                options_len: prompt.options.len(),
                multi_select: prompt.multi_select,
            },
        };
        Self { input, remaining }
    }
}

impl CancelledInput {
    fn matches(&self, line: &str) -> bool {
        let trimmed = line.trim();
        match self {
            Self::Permission { keys, person_only } => {
                if trimmed.is_empty() {
                    return !person_only;
                }
                let mut chars = trimmed.chars();
                let Some(key) = chars.next().map(|ch| ch.to_ascii_lowercase()) else {
                    return false;
                };
                chars.next().is_none() && keys.contains(&key)
            }
            Self::Question {
                options_len,
                multi_select,
            } => {
                if trimmed.is_empty() {
                    return false;
                }
                let picks: Option<Vec<usize>> = trimmed
                    .split(',')
                    .map(|part| part.trim().parse::<usize>().ok())
                    .collect();
                picks.is_none_or(|picks| {
                    let valid = !picks.is_empty()
                        && picks.iter().all(|pick| {
                            pick.checked_sub(1)
                                .is_some_and(|index| index < *options_len)
                        });
                    valid && (*multi_select || picks.len() == 1)
                })
            }
        }
    }
}

struct TurnLoopState {
    pending: Option<PendingPrompt>,
    pending_id: Option<u64>,
    pending_interactive_tty: bool,
    exit_after: bool,
    input_open: bool,
    cancel_state: TurnCancelState,
    stale_prompt: Option<CancelledPrompt>,
    early_pipe_denies: usize,
}

impl TurnLoopState {
    fn new() -> Self {
        Self {
            pending: None,
            pending_id: None,
            pending_interactive_tty: false,
            exit_after: false,
            input_open: true,
            cancel_state: TurnCancelState::Active,
            stale_prompt: None,
            early_pipe_denies: 0,
        }
    }

    fn waiting(&self) -> Option<(u64, PromptKind)> {
        self.pending.as_ref().zip(self.pending_id).map(|(prompt, id)| {
            let kind = match prompt {
                PendingPrompt::Permission(_) => PromptKind::Permission,
                PendingPrompt::Question(_) => PromptKind::Question,
            };
            (id, kind)
        })
    }

    fn is_cancelled(&self) -> bool {
        self.cancel_state == TurnCancelState::Cancelled
    }

    fn observe_eof(&mut self, policy: TurnPromptPolicy) {
        self.input_open = false;
        self.exit_after |= !policy.autonomous;
    }

    fn clear_pending_if_settled(&mut self) {
        if self.pending.is_none() {
            self.pending_interactive_tty = false;
        }
    }

    fn dismiss_pending(&mut self, retire: impl FnOnce(Option<u64>, ResolvedBy)) {
        self.pending_interactive_tty = false;
        if let Some(prompt_id) = self.pending_id.take() {
            retire(Some(prompt_id), ResolvedBy::Dismissed);
        }
        if let Some(prompt) = self.pending.take() {
            prompt.dismiss();
        }
    }

    fn dismiss_pending_for_cancel(
        &mut self,
        queued: usize,
        retire: impl FnOnce(Option<u64>, ResolvedBy),
    ) {
        let stale = self.pending.as_ref()
            .filter(|_| queued > 0 && self.input_open)
            .map(|prompt| CancelledPrompt::from_pending(prompt, queued));
        self.dismiss_pending(retire);
        if stale.is_some() {
            self.stale_prompt = stale;
        }
    }
}

fn consume_stale_prompt_input(
    event: Option<InputEvent>,
    stale_prompt: &mut Option<CancelledPrompt>,
) -> ControlFlow<(), Option<InputEvent>> {
    let Some(mut stale) = stale_prompt.take() else {
        return ControlFlow::Continue(event);
    };
    let Some(InputEvent::Submit { text, continue_reading }) = event else {
        return ControlFlow::Continue(event);
    };
    // A blank or invalid choice doesn't finish the old question. Only
    // inspect the prefix already in the FIFO at the instant of cancellation.
    if !stale.input.matches(&text) {
        let prefix = text.trim().is_empty() || matches!(stale.input, CancelledInput::Question { .. });
        if stale.remaining > 1 {
            stale.remaining -= 1;
            *stale_prompt = Some(stale);
        }
        if !prefix {
            return ControlFlow::Continue(Some(InputEvent::Submit { text, continue_reading }));
        }
    }
    allow_continue(continue_reading);
    ControlFlow::Break(())
}

fn settle_or_park_prompt_with_retire<W: Write>(
    prompt: PendingPrompt,
    prompt_id: Option<u64>,
    policy: TurnPromptPolicy,
    input_open: bool,
    renderer: &mut Renderer<W>,
    retire: impl FnOnce(Option<u64>, ResolvedBy) -> Option<PermissionDecision>,
) -> (Option<PendingPrompt>, Option<u64>) {
    if policy.unattended && (!input_open || prompt.only_a_person_may_answer()) {
        // Nobody will type an answer: decide now, note it,
        // and let the turn continue. A prompt only a person
        // may answer is decided — refused — while the pipe is
        // still open too: a line a program writes into it is
        // no person's answer (t-105031).
        if let Some(denial) = retire(prompt_id, ResolvedBy::Pane) {
            let _ = events::resolve_pending(prompt, &events::Answer::Permission(denial));
            return (None, None);
        }
        (decide_unattended(prompt, policy.permission_mode, renderer), None)
    } else if input_open {
        (Some(prompt), prompt_id)
    } else {
        dismiss_closed_tty_prompt(prompt, prompt_id, renderer, |id, by| {
            let _ = retire(id, by);
        });
        (None, None)
    }
}

#[cfg(test)]
fn settle_or_park_prompt<W: Write>(
    prompt: PendingPrompt,
    prompt_id: Option<u64>,
    unattended: bool,
    input_open: bool,
    permission_mode: core_types::PermissionMode,
    renderer: &mut Renderer<W>,
) -> (Option<PendingPrompt>, Option<u64>) {
    settle_or_park_prompt_with_retire(
        prompt,
        prompt_id,
        TurnPromptPolicy {
            unattended,
            autonomous: false,
            permission_mode,
        },
        input_open,
        renderer,
        |id, by| {
            events::retire_prompt(id, by);
            None
        },
    )
}

/// 이번 실행의 렌더 옵션.
///
/// tty 판별은 여기서 **한 번**만 잰다 — 렌더러는 env 도 tty 도 직접 읽지
/// 않는다. 테스트가 두 세계(패인 / 파이프)를 주입할 수 있어야 하기 때문이다.
fn render_options(flags: RenderFlags, session: &PlainSession) -> RenderOptions {
    RenderOptions {
        show_thinking: flags.show_thinking,
        json: flags.json,
        input: if tools::stdin_is_terminal() {
            InputSource::Tty
        } else {
            InputSource::Pipe
        },
        ..RenderOptions::from_env(session.cwd.to_string_lossy().into_owned())
    }
}

/// 화면의 `--last-message`. 한 번에 갈아끼우므로 파일을 기다리는 호출자가 반만
/// 쓰인 답을 읽지 않는다. 파이프는 `finalize_run` 이 같은 방식으로 쓰되,
/// 실패하거나 멈춘 턴에는 쓰지 않는다 — 화면은 멈춘 턴 뒤에는 마지막으로
/// 끝난 답을 남기고, 마지막 턴이 실패했으면 역시 부르지 않는다.
///
/// 훅과 드리머가 끝난 **뒤**에 부른다 — 호출자가 이 파일을 보고 다음 단계를
/// 시작하므로, 파일이 나타났을 때 세션은 이미 정리돼 있어야 한다. 빈 답(도구만
/// 돌고 끝난 턴)도 그대로 쓴다: 파일이 없는 것과 답이 비어 있는 것은 호출자
/// 에게 다른 사실이다.
pub fn write_last_message(path: Option<&std::path::Path>, answer: &str) {
    let Some(path) = path else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(error) = crate::write_atomic(path, answer.as_bytes()) {
        eprintln!("zo: --last-message {}: {error}", path.display());
    }
}

/// 세션을 받아 REPL 을 끝까지 돈다. 호출자는 tokio 멀티스레드 런타임 안에서
/// 이 future 를 `block_on` 한다(세션은 그 **밖**에서 열어야 한다 — 런타임
/// 빌드가 ambient 런타임 안에서는 패닉한다).
///
/// `last_message` 가 있으면, 종료할 때 마지막으로 완성된 어시스턴트 답변
/// 하나를 그 파일에 쓴다 — 호출자가 전체 출력을 파싱하지 않고 답만 읽는
/// 문이다(`codex exec` 의 같은 이름 플래그와 같은 계약).
///
/// With a `headless_loop` the prompt runs through the shared bounded loop
/// engine.
#[allow(clippy::too_many_lines)] // Session-lifetime REPL, including hook/channel teardown.
pub async fn run_frontend(
    mut session: PlainSession,
    flags: RenderFlags,
    last_message: Option<std::path::PathBuf>,
    headless_loop: Option<HeadlessLoop>,
) -> Result<HeadlessRunOutcome, Box<dyn std::error::Error>> {
    install_stderr_redirect(flags);
    // 괄호 붙여넣기 모드는 사람의 터미널에 거는 것이다. 파일이나 파이프로 가는
    // 출력과 JSON 계약에는 제어 시퀀스를 한 바이트도 내지 않는다.
    let mut paste_mode = PasteModeGuard::enter(
        !flags.json && tools::stdin_is_terminal() && std::io::IsTerminal::is_terminal(&std::io::stdout()),
    );

    let options = render_options(flags, &session);
    let input_source = options.input;
    let mut renderer = Renderer::new(std::io::stdout(), options);
    if flags.json {
        // Ahead of every notice below: a reader finds the name on the first
        // line, however the run goes on. Not through `status()`, which asks
        // the provider for the account's usage on the side.
        renderer.session(&session.handle.id, &session.cwd.to_string_lossy(), &session.model, session.resumed());
    }
    // What the catalog layer learned before there was a renderer to say it
    // on — an alias that moved, a settings pin. Once each.
    for text in crate::runtime_support::drain_catalog_notices() {
        note(&mut renderer, &text);
    }
    // The notice of "always allow" rules narrowed waits for a session a
    // person watches (t-105662): a terminal on stdin and prose out. A pipe, a
    // schedule or a JSON reader leaves it for the next one.
    if tools::stdin_is_terminal() && !flags.json {
        if let Some(text) = runtime::take_allow_always_narrow_notice(&session.cwd) {
            crate::runtime_support::push_startup_warning(text);
        }
        if let Some(text) =
            runtime::take_allow_always_session_only_notice(&runtime::default_config_home(), &session.cwd)
        {
            crate::runtime_support::push_startup_warning(text);
        }
    }
    for text in crate::runtime_support::drain_startup_warnings() {
        let _ = renderer.push(system_note(SystemLevel::Warn, &text));
    }
    if !flags.json {
        // 배너는 사람에게 하는 인사다. JSON 계약에는 그 어휘가 없고, 넣으면
        // 첫 줄부터 파싱이 깨진다.
        renderer.banner(&banner_for(&session, flags));
    }
    session.fire_session_start();
    let _subagent_frame_relay =
        start_subagent_frame_relay(events::channel(), session.registry(), session.handle.id.clone());
    let reporter = HookReporter::from_env();
    if let Some(reporter) = reporter.as_ref() {
        reporter.session_start(
            if session.resumed() { "resume" } else { "startup" },
            &session.handle.id,
            &session.handle.path.to_string_lossy(),
            &session.cwd.to_string_lossy(),
            &session.model,
            session.launch_limits().as_ref(),
        );
    }

    let literal_prompt = session.invocation.prompt.is_some() && !session.invocation.piped_command;
    let (input_tx, mut input_rx) = mpsc::channel::<InputEvent>(16);
    if let Some(prompt) = session.take_initial_prompt() {
        // A named prompt, or a whole pipe, is one headless invocation. Stdin is
        // read line by line on a terminal, under `--stdin-lines` and beside an
        // events channel.
        input_tx.send(InputEvent::submit(prompt)).await?;
        input_tx.send(InputEvent::Eof).await?;
        // A piped `/goal` or `/loop` reads the end during its own turns. The
        // closed channel says it again to the wait after them.
        drop(input_tx);
    } else {
        // Measured before the pump's first read can be pending: on Windows
        // the check waits behind that read, and a turn asks it again
        // (`tools::stdin_is_terminal`, t-78118).
        let _ = tools::stdin_is_terminal();
        if let Err(error) = spawn_stdin_pump(input_tx) {
            paste_mode.exit();
            return Err(error.into());
        }
    }
    let mut headless_loop = headless_loop.map(HeadlessLoopRun::new);
    let mut input_open = true;
    let cancel_policy = if headless_loop.is_some() {
        CancelPolicy::HeadlessLoop
    } else if flags.json
        || literal_prompt
        || session.invocation.schema.is_some()
        || input_source == InputSource::Pipe
        || last_message.is_some()
    {
        CancelPolicy::FailOnCancel
    } else {
        CancelPolicy::InteractivePlain
    };
    let mut last_turn_cancelled = false;
    let mut last_turn_unanswered = None;
    let mut stale_prompt: Option<CancelledPrompt> = None;

    // 첫 idle 표시 전에 지속 수신기를 등록해 유휴 Ctrl-C 가 기본 시그널로
    // 프로세스를 죽이거나 유실되지 않게 한다.
    let mut ctrl_c = CtrlC::new();
    // 유휴로 들어간다 — 배너 직후가 첫 마커 자리다.
    renderer.idle_marker();
    let mut last_interrupt: Option<Instant> = None;
    let mut person_left = false;
    let reason = loop {
        if renderer.write_failed() {
            break ExitReason::OutputClosed;
        }
        // A shell the last turn left running that ended since (t-158340),
        // told on whatever wakes this loop.
        if let Some(channel) = events::channel() {
            channel.shells_left(session.background_shells().load());
        }
        let next_wakeup = session.next_autonomy_wakeup();
        // The turn this event asks for, if any. What only speaks to the person
        // goes straight back to waiting.
        let turn = match next_idle_event(
            ctrl_c.wait(),
            &mut input_rx,
            input_open,
            next_wakeup,
            events::channel(),
        )
        .await
        {
            IdleEvent::Interrupt => {
                if headless_loop.is_some() || ctrl_c.terminated() {
                    break ExitReason::Interrupted;
                }
                let now = Instant::now();
                if last_interrupt.is_some_and(|previous| now.duration_since(previous) <= DOUBLE_INTERRUPT_WINDOW) {
                    person_left = true;
                    break ExitReason::UserExit;
                }
                last_interrupt = Some(now);
                note(&mut renderer, "Ctrl-C 한 번 더 누르면 종료합니다 (또는 /exit)");
                renderer.idle_marker();
                continue;
            }
            IdleEvent::Input(event) => match consume_stale_prompt_input(event, &mut stale_prompt) {
                ControlFlow::Break(()) => {
                    renderer.idle_marker();
                    continue;
                }
                ControlFlow::Continue(Some(InputEvent::Submit {
                    text: line,
                    continue_reading,
                })) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        allow_continue(continue_reading);
                        // 빈 줄에도 마커는 다시 나와야 한다 — tty 에코가 앞
                        // 마커의 줄을 이미 닫았다.
                        renderer.idle_marker();
                        continue;
                    }
                    if let Some(spec) = headless_loop.as_mut().filter(|spec| spec.id.is_none()) {
                        let trigger = match &spec.config.trigger {
                            HeadlessLoopTrigger::Every { duration, .. } => {
                                crate::autonomy::scheduler::Trigger::Every {
                                    seconds: duration.as_secs(),
                                }
                            }
                            HeadlessLoopTrigger::Until { command } => {
                                crate::autonomy::scheduler::Trigger::Until {
                                    cmd: command.clone(),
                                }
                            }
                        };
                        spec.id = Some(session.start_headless_loop(
                            trigger,
                            trimmed.to_string(),
                            spec.config.max_runs,
                            spec.config.allow_writes,
                        )?);
                        allow_continue(continue_reading);
                        None
                    } else if headless_loop.is_some() {
                        allow_continue(continue_reading);
                        note(&mut renderer, "headless loop ignores stdin after its first prompt");
                        None
                    } else if let Some(command) = trimmed.strip_prefix('/').filter(|_| !literal_prompt && !is_path(trimmed)) {
                        match handle_slash(&mut session, command, &mut renderer, reporter.as_ref()) {
                            SlashOutcome::Continue => {
                                allow_continue(continue_reading);
                                None
                            }
                            SlashOutcome::Exit => {
                                drop(continue_reading);
                                person_left = true;
                                break ExitReason::UserExit;
                            }
                            SlashOutcome::Turn(prompt, effort) => {
                                allow_continue(continue_reading);
                                session.opening_effort = effort;
                                Some(prompt)
                            }
                            SlashOutcome::Compact(focus) => {
                                allow_continue(continue_reading);
                                run_compaction(&mut session, focus, &mut renderer, &mut ctrl_c).await;
                                None
                            }
                        }
                    } else {
                        allow_continue(continue_reading);
                        Some(trimmed.to_string())
                    }
                }
                ControlFlow::Continue(Some(InputEvent::Eof) | None) => {
                    input_open = false;
                    if headless_loop.as_ref().and_then(HeadlessLoopRun::id).is_none() {
                        if headless_loop.is_some() {
                            return Err("headless loop requires a non-empty prompt on stdin".into());
                        }
                        break if last_turn_cancelled && cancel_policy == CancelPolicy::FailOnCancel {
                            ExitReason::Interrupted
                        } else {
                            ExitReason::UserExit
                        };
                    }
                    continue;
                }
            },
            IdleEvent::Wakeup => None,
            IdleEvent::Command(command) => match command {
                Command::ConversationAction { ticket, .. } => {
                    crate::ide::events::refuse_conversation_action(ticket);
                    continue;
                }
                Command::AccountSwitch { label } => {
                    note(
                        &mut renderer,
                        &crate::status_format::account_switch_notice(&label),
                    );
                    renderer.idle_marker();
                    continue;
                }
                // The window's mail notice opens the next turn (t-75726).
                Command::Notice { text } => {
                    session.mark_notice_turn();
                    Some(text)
                }
                Command::Steer { text } => Some(text),
                _ => continue,
            },
        };
        if let Some(prompt) = turn {
            last_interrupt = None;
            let completion = run_one_turn(&mut session, &prompt, &mut renderer, &mut input_rx, &mut ctrl_c, reporter.as_ref(), None).await;
            last_turn_unanswered = completion.outcome.summary.as_ref().and_then(unanswered);
            if let Some(reason) = exit_after_turn(&completion, &mut last_turn_cancelled) {
                break reason;
            }
            stale_prompt = completion.stale_prompt;
        }
        if drive_autonomy(
            &mut session,
            &mut renderer,
            &mut input_rx,
            &mut ctrl_c,
            reporter.as_ref(),
            headless_loop.as_ref().and_then(HeadlessLoopRun::id),
            &mut last_turn_unanswered,
        )
        .await
            == Drive::Leaving
        {
            break if ctrl_c.terminated() { ExitReason::Interrupted } else { ExitReason::UserExit };
        }
        if let Some(reason) = headless_exit_reason(&session, headless_loop.as_ref()) {
            break reason;
        }
        // 턴이든 슬래시든 여기가 유휴 복귀 지점이다.
        renderer.idle_marker();
    };

    // As on the screen (`App::drive`): a person at a terminal leaves the
    // conversation, not the turn they stopped.
    if person_left && cancel_policy == CancelPolicy::InteractivePlain && !ctrl_c.terminated() {
        session.lift_turn_stop();
    }
    session.fire_session_end(reason.hook_reason());
    if let Some(reporter) = reporter.as_ref() {
        reporter
            .session_end(&session.handle.id, reason.hook_reason())
            .await;
    }
    let _ = session.persist();
    let outcome = finalize_run(
        &mut renderer,
        last_message.as_deref(),
        RunExitInput {
            reason,
            invocation_failure: session.invocation_failure().map(str::to_string),
            last_turn_cancelled,
            last_turn_unanswered,
            has_schema: session.invocation.schema.is_some(),
            cancel_policy,
        },
    );
    paste_mode.exit();
    let _ = std::io::stdout().flush();
    outcome.map_err(Into::into)
}

fn exit_after_turn(
    completion: &TurnCompletion,
    last_turn_cancelled: &mut bool,
) -> Option<ExitReason> {
    *last_turn_cancelled = completion.outcome.cancelled;
    (completion.exit == TurnExit::ExitAfter).then_some(if completion.outcome.cancelled {
        ExitReason::Interrupted
    } else {
        ExitReason::UserExit
    })
}

/// The sentence that stands where a turn's answer would: the model declined
/// the request to the end, or said nothing however often it was asked. Such a
/// turn ends well, so that the conversation goes on from it.
fn unanswered(summary: &runtime::TurnSummary) -> Option<String> {
    let decline = summary.assistant_messages.last().and_then(|message| message.decline);
    (summary.unanswered_attempts.is_some() || decline.is_some_and(|kind| !kind.is_tool_verdict()))
        .then(|| crate::automation::final_assistant_text(summary))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CancelPolicy {
    InteractivePlain,
    /// The caller waits for an answer: a run that ends without one, cancelled
    /// or [`unanswered`], has failed.
    FailOnCancel,
    HeadlessLoop,
}

struct RunExitInput {
    reason: ExitReason,
    invocation_failure: Option<String>,
    last_turn_cancelled: bool,
    last_turn_unanswered: Option<String>,
    has_schema: bool,
    cancel_policy: CancelPolicy,
}

fn finalize_run<W: Write>(
    renderer: &mut Renderer<W>,
    last_message: Option<&std::path::Path>,
    input: RunExitInput,
) -> Result<HeadlessRunOutcome, String> {
    let cancelled = input.last_turn_cancelled || input.reason == ExitReason::Interrupted;
    let mut failure = input.invocation_failure;
    if failure.is_none() && input.cancel_policy == CancelPolicy::FailOnCancel {
        failure = if cancelled { Some(TurnAborted::UserCancelled.to_string()) } else { input.last_turn_unanswered };
    }
    let stopped = matches!(input.reason, ExitReason::AutonomousLimit | ExitReason::Interrupted)
        .then(|| format!("run ended: {:?}", input.reason));
    if failure.is_none()
        && stopped.is_none()
        && !cancelled
        && input.has_schema
        && renderer.last_assistant_message().trim().is_empty()
    {
        failure = Some("no final JSON output was produced".into());
    }
    if failure.is_none() && stopped.is_none() && !cancelled {
        if let Some(path) = last_message {
            if let Err(error) =
                crate::write_atomic(path, renderer.last_assistant_message().as_bytes())
            {
                failure = Some(format!("--last-message: {error}"));
            }
        }
    }
    renderer.completion(failure.as_deref().or(stopped.as_deref()), input.has_schema);
    if let Some(failure) = failure {
        return Err(failure);
    }
    let exit_code = match input.reason {
        ExitReason::AutonomousLimit => crate::autonomy::limits::HEADLESS_LOOP_EXIT_LIMIT,
        ExitReason::Interrupted => crate::autonomy::limits::HEADLESS_LOOP_EXIT_INTERRUPTED,
        ExitReason::UserExit | ExitReason::OutputClosed | ExitReason::LoopCompleted => {
            crate::autonomy::limits::HEADLESS_LOOP_EXIT_DONE
        }
    };
    Ok(HeadlessRunOutcome {
        reason: input.reason,
        exit_code,
    })
}

struct HeadlessLoopRun {
    config: HeadlessLoop,
    id: Option<String>,
}

impl HeadlessLoopRun {
    fn new(config: HeadlessLoop) -> Self {
        Self { config, id: None }
    }

    fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }
}

fn headless_exit_reason(
    session: &PlainSession,
    run: Option<&HeadlessLoopRun>,
) -> Option<ExitReason> {
    use crate::autonomy::loops::HeadlessLoopState;
    match session.headless_loop_state(run?.id()?)? {
        HeadlessLoopState::Running => None,
        HeadlessLoopState::Done => Some(ExitReason::LoopCompleted),
        HeadlessLoopState::Limit => Some(ExitReason::AutonomousLimit),
        HeadlessLoopState::Interrupted => Some(ExitReason::Interrupted),
    }
}

// ============================================================================
// stderr 리다이렉트
// ============================================================================

/// 리다이렉트 대상 — `~/.zo/logs/zo-ide.log` (`ZO_CONFIG_HOME`/`ZO_HOME` 존중).
#[must_use]
pub fn stderr_log_path() -> std::path::PathBuf {
    core_types::paths::default_config_home()
        .join("logs")
        .join("zo-ide.log")
}

/// 패인에서 stderr 를 걷어낸다 — fd 2 를 로그 파일로 `dup2` 한다.
///
/// 패인에 섞이던 줄들(`Using Claude Code session credentials.` · `[zo] session
/// retention: …`)은 우리 코드가 아니라 코어(api 키체인, `runtime_support` 의
/// 정리 스레드)가 낸다. 소스마다 quiet 게이트를 다는 대신 fd 하나를 옮기면
/// **지금 것과 앞으로 생길 것**이 한 번에 조용해진다.
///
/// 트레이드 두 가지를 알고 쓴다:
/// - 패닉 메시지도 로그로 간다. 크래시 진단은 [`stderr_log_path`] 를 봐야 한다.
/// - 되돌릴 문이 필요하면 `--verbose-stderr`.
///
/// 조건: stderr 가 **터미널일 때만** 옮긴다. 호출자가 이미
/// `2> err.txt` 로 돌려 놨다면 그 의도가 우선이다. 파일을 열거나 `dup2` 가
/// 실패하면 조용히 포기한다 — 로그를 못 쓴다고 REPL 이 안 열릴 이유는 없다.
///
/// 자리 한계: [`run_frontend`] 의 첫 줄에서 부르므로 세션을 여는 동안(`PlainSession::open`)
/// 나온 stderr — 키체인의 `Using Claude Code session credentials.`, 시작 인증
/// 실패 안내 — 는 이미 패인에 닿은 뒤다. 그것까지 걷어내려면 호출부가 세션을
/// 열기 **전에** 이 함수를 한 번 부르면 된다(두 번 불러도 안전하다).
pub fn install_stderr_redirect(flags: RenderFlags) {
    #[cfg(unix)]
    if !flags.verbose_stderr && std::io::IsTerminal::is_terminal(&std::io::stderr()) {
        let _ = redirect_stderr_to_log();
    }
    #[cfg(not(unix))]
    let _ = flags;
}

#[cfg(unix)]
fn redirect_stderr_to_log() -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;

    let path = stderr_log_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    // 워크스페이스가 `unsafe_code = "forbid"` 라 libc 직접 호출 대신 nix.
    nix::unistd::dup2(log.as_raw_fd(), std::io::stderr().as_raw_fd())
        .map_err(std::io::Error::from)?;
    // fd 2 가 이제 같은 open file description 을 가리킨다 — `log` 가 여기서
    // drop 되며 제 fd 만 닫는다.
    eprintln!("--- zo-ide stderr (pid {}) ---", std::process::id());
    Ok(())
}

enum SlashOutcome {
    Continue,
    Exit,
    /// 프롬프트로 보낼 텍스트 — `//` 이스케이프이거나 펼친 프롬프트 명령이고,
    /// 뒤의 것은 그 파일이 적은 깊이를 함께 든다.
    Turn(String, Option<api::EffortLevel>),
    /// `/compact [focus]` — run beside the input by [`run_compaction`] (t-10956).
    Compact(Option<String>),
}

#[expect(
    clippy::too_many_lines,
    reason = "the append-only slash dispatch remains one exhaustive catalog match"
)]
fn handle_slash<W: Write>(
    session: &mut PlainSession,
    command: &str,
    renderer: &mut Renderer<W>,
    reporter: Option<&HookReporter>,
) -> SlashOutcome {
    if let Some(rest) = command.strip_prefix('/') {
        return SlashOutcome::Turn(format!("/{rest}"), None);
    }
    let (name, arg) = match command.split_once(char::is_whitespace) {
        Some((name, arg)) => (name, arg.trim()),
        None => (command, ""),
    };
    match Slash::from_word(name) {
        Some(Slash::Exit) => SlashOutcome::Exit,
        Some(Slash::Fork | Slash::Rename | Slash::Export) => {
            let result = match Slash::from_word(name) {
                Some(Slash::Fork) => session.fork((!arg.is_empty()).then_some(arg)).map(|path| format!("Fork saved: {}", path.display())),
                Some(Slash::Rename) => session.set_name(arg).map(|()| "Session renamed".to_string()).map_err(|e| e.to_string()),
                _ => session.export(std::path::Path::new(arg)).map(|()| format!("Exported to {arg}")),
            };
            match result { Ok(text) => note(renderer, &text), Err(error) => note_error(renderer, &error) }
            SlashOutcome::Continue
        }
        Some(Slash::Help) => {
            // System 블록은 이제 첫 줄만 남는다(멀티라인 System 은 codex 에
            // 없다). 여러 줄짜리 keep-list 는 통지가 아니라 카드라 원문
            // 블록으로 흘린다.
            notice(renderer, &KEEP_LIST_HELP);
            SlashOutcome::Continue
        }
        // TUI 와 **같은 행**이다 — 조립은 `status_format::session_status_card`
        // 한 함수뿐이고, 여기서는 그 행을 그대로 인쇄한다(`/help` 카드가 이미
        // 그 길이다). 색을 끈 렌더러가 SGR 을 걷어낸다.
        Some(Slash::Status) => {
            let rows = crate::status_format::session_status_card(session, terminal_width());
            notice(renderer, &crate::status_format::card_text(&rows));
            SlashOutcome::Continue
        }
        Some(Slash::Harness) => {
            notice(renderer, &session.harness_summary(crate::session::plain_session::HarnessDisplay::Text));
            SlashOutcome::Continue
        }
        Some(Slash::Context) => {
            notice(renderer, &session.runtime.context_breakdown_report());
            SlashOutcome::Continue
        }
        Some(Slash::Model) => {
            if arg.is_empty() {
                note(renderer, &format!(
                    "model {} — 바꾸려면 /model <alias> [effort]",
                    session.model
                ));
                return SlashOutcome::Continue;
            }
            let parsed = match crate::tui::models::parse_model_slash_arg(arg) {
                Ok(parsed) => parsed,
                Err(error) => {
                    note(renderer, &format!("model 교체 실패: {error}"));
                    return SlashOutcome::Continue;
                }
            };
            let result = tokio::task::block_in_place(|| session.set_model(&parsed.model));
            match result {
                Ok(()) => {
                    if let Some(effort) = parsed.effort {
                        if let Err(error) = session.set_effort(effort) {
                            note(renderer, &format!("effort 교체 실패: {error}"));
                        } else {
                            let _ = session.persist();
                            note(
                                renderer,
                                &format!("model → {} · effort → {}", session.model, effort.canonical()),
                            );
                        }
                    } else {
                        note(renderer, &format!("model → {}", session.model));
                    }
                    // Same reason as the TUI path: the board's badge is sticky
                    // and would freeze on the replaced model.
                    if let Some(reporter) = reporter {
                        reporter.set_model(&session.model);
                    }
                    if let Some(channel) = events::channel() {
                        channel.publish_status(&session.status(), &session.cwd);
                    }
                }
                Err(error) => note_error(renderer, &format!("model 교체 실패: {error}")),
            }
            SlashOutcome::Continue
        }
        Some(Slash::Permissions) => {
            match crate::permission_mode::normalize_permission_mode(arg) {
                Some(label) => {
                    let mode = crate::permission_mode::permission_mode_from_label(label);
                    session.set_permission_mode(mode);
                    note(renderer, &format!("permissions → {label}"));
                }
                _ => note(renderer, 
                    "permissions: read-only · workspace-write · danger-full-access",
                ),
            }
            SlashOutcome::Continue
        }
        Some(Slash::Theme) => {
            let env_theme = std::env::var(crate::tui::theme::THEME_ENV).ok();
            let settings = crate::preferences::preferences_path();
            handle_theme_slash(arg, &settings, env_theme.as_deref(), renderer);
            SlashOutcome::Continue
        }
        Some(Slash::Compact) => SlashOutcome::Compact((!arg.is_empty()).then(|| arg.to_string())),
        Some(Slash::Goal) => {
            match session.goal_command(arg) {
                Ok(result) => {
                    note(renderer, &result.notice);
                    if let Some(channel) = events::channel() {
                        channel.publish_status(&session.status(), &session.cwd);
                    }
                }
                Err(error) => note_error(renderer, &format!("goal command failed: {error}")),
            }
            SlashOutcome::Continue
        }
        Some(Slash::Loop) => {
            match session.loop_command(arg) {
                Ok(notice) => {
                    note(renderer, &notice);
                    if let Some(channel) = events::channel() {
                        channel.publish_status(&session.status(), &session.cwd);
                    }
                }
                Err(error) => note_error(renderer, &format!("loop command failed: {error}")),
            }
            SlashOutcome::Continue
        }
        // 파이프가 들지 않는 명령들 — 이유는 [`Slash::handled_in_pipe`] 에 적혀
        // 있고, `/help` 목록도 그 술어를 읽는다(아래 테스트가 묶어 둔다).
        // 여기를 `_` 로 두지 않는 것은 명령이 늘 때 컴파일러가 답을 받아 내게
        // 하기 위해서다.
        Some(
            Slash::Fast
            | Slash::Thinking
            | Slash::Plan
            | Slash::New
            | Slash::Resume
            | Slash::Find
            | Slash::Result
            | Slash::Diff
            | Slash::Warnings
            | Slash::Rewind
            | Slash::Copy
            | Slash::Btw
            | Slash::Clear,
        ) => unknown_command(renderer, name),
        None => unlisted_command(renderer, &session.cwd, session.permission_mode, session.named_permission_mode.is_some(), name, arg),
    }
}

/// `/theme` on the plain screen, which draws no theme of its own: bare, it
/// prints the theme an interactive start would take — `env_theme`
/// (`ZO_THEME`) before the `theme` setting in `settings` — and the names
/// there are; with a name it saves that theme into `settings` for the
/// interactive screen. The settings path and the environment's value are
/// arguments, so a test reaches neither the person's file nor this process's
/// environment.
fn handle_theme_slash<W: Write>(
    arg: &str,
    settings: &std::path::Path,
    env_theme: Option<&str>,
    renderer: &mut Renderer<W>,
) {
    use crate::tui::theme;
    if arg.is_empty() {
        let preferences = crate::preferences::load_from_path(settings);
        let (current, warning) = theme::choose(&preferences, env_theme);
        // An empty `ZO_THEME` chooses nothing (`theme::choose`).
        let by_env = if env_theme.is_some_and(|value| !value.trim().is_empty()) {
            " (ZO_THEME 이 정함)"
        } else {
            ""
        };
        note(renderer, &format!("theme {}{by_env} — 바꾸려면 /theme <이름>", current.name));
        if let Some(warning) = warning {
            note(renderer, &warning);
        }
        note(renderer, &format!("themes: {}", theme::names_line()));
        return;
    }
    let chosen = match theme::resolve_name(arg) {
        Ok(chosen) => chosen,
        // The theme's file is there, unread past the cap: the names there
        // are would not hold it, so the answer is why.
        Err(theme::ThemeResolveError::PastCap { cap }) => {
            note(renderer, &crate::tui::strings::theme_past_cap(arg, cap));
            return;
        }
        Err(theme::ThemeResolveError::Invalid | theme::ThemeResolveError::Unknown) => {
            note(renderer, &format!("{arg:?} 라는 테마는 없습니다 — themes: {}", theme::names_line()));
            return;
        }
    };
    let name = theme::shown_name(&chosen);
    let slug = (!chosen.is_terminal()).then_some(chosen.name.as_str());
    match crate::preferences::save_theme_to(settings, slug) {
        Ok(()) => note(renderer, &format!("theme → {name} — 저장했습니다. 대화형 화면에 쓰입니다")),
        Err(error) => note_error(renderer, &format!("theme → {name} 을 저장하지 못했습니다: {error}")),
    }
}

/// 목록에 없는 낱말 — 프롬프트 명령이면 그 펼친 본문이 턴이 되고, 아니면
/// [`unknown_command`] 의 한 문구다. 턴이 나가기 전에 무엇이 돌았는지
/// ([`crate::slash::PromptExpansion::shown`])를 렌더러에 한 줄씩 남긴다 —
/// stderr 는 터미널이면 로그로 돌려지므로([`install_stderr_redirect`]) 사람이
/// 보는 자리는 여기다.
fn unlisted_command<W: Write>(
    renderer: &mut Renderer<W>,
    cwd: &std::path::Path,
    mode: core_types::PermissionMode,
    mode_named: bool,
    name: &str,
    arg: &str,
) -> SlashOutcome {
    let origin = crate::slash::ModeOrigin { named: mode_named, piped: true };
    match crate::slash::prompt_command(cwd, name, arg, mode, origin) {
        Some(expansion) => {
            for line in &expansion.shown {
                note(renderer, line);
            }
            SlashOutcome::Turn(expansion.text, expansion.effort)
        }
        None => unknown_command(renderer, name),
    }
}

/// `/Users/dev/app.log 왜 이래` — 슬래시로 시작해도 명령이 아니라 모델에게 갈 글이다.
fn is_path(line: &str) -> bool {
    use crate::tui::slash::{classify, Line};

    classify(line, |path| std::path::Path::new(path).exists()) == Line::Path
}

/// 이 화면이 들지 않는 슬래시 — zo 의 명령이면 어디서 되는지, 아니면 없다고 답한다.
fn unknown_command<W: Write>(renderer: &mut Renderer<W>, name: &str) -> SlashOutcome {
    let answer = if Slash::from_word(name).is_some() {
        format!("/{name} 는 대화형 화면에서만 됩니다 — 터미널에서 zo 를 열어 쓰세요 (/help)")
    } else {
        format!("/{name} 라는 명령은 없습니다 (/help)")
    };
    note(renderer, &answer);
    SlashOutcome::Continue
}

/// 턴이 끝난 뒤 루프가 할 일.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnExit {
    Continue,
    /// 턴 중 EOF 나 `/exit` 가 왔다 — 턴은 끝까지 돌리고 나서 나간다
    /// (`cat prompt | zo-ide` 가 답을 다 받도록).
    ExitAfter,
}

struct TurnCompletion {
    exit: TurnExit,
    outcome: TurnOutcome,
    stale_prompt: Option<CancelledPrompt>,
}

fn allow_continue(continue_reading: Option<ContinueReading>) {
    if let Some(gate) = continue_reading {
        gate.allow_next();
    }
}

trait TurnLoopHooks {
    fn observe_block(&mut self, block: &RenderBlock);
    fn publish_block(&mut self, block: &RenderBlock) -> Option<u64>;
    fn retire_prompt(&mut self, prompt_id: Option<u64>, by: ResolvedBy);
    fn retire_pane_answer(&mut self, prompt_id: Option<u64>) -> Option<PermissionDecision> {
        self.retire_prompt(prompt_id, ResolvedBy::Pane);
        None
    }
    fn retire_for_policy(&mut self, id: Option<u64>, by: ResolvedBy) -> Option<PermissionDecision> {
        if by == ResolvedBy::Pane {
            self.retire_pane_answer(id)
        } else {
            self.retire_prompt(id, by);
            None
        }
    }
    fn steer(&mut self, text: String) -> bool;
    fn steer_notice(&mut self, text: String) {
        let _ = self.steer(text);
    }
    fn cancel_turn(&mut self);
}

struct LiveTurnHooks<'a, 'channel> {
    turn_scaffold: &'a mut TurnScaffold<'channel>,
    reporter: Option<&'a HookReporter>,
    registry: &'a tools::AgentRegistry,
    session_id: &'a str,
    tool_names: &'a mut std::collections::HashMap<String, ToolMemo>,
    last_assistant: &'a mut String,
}

impl TurnLoopHooks for LiveTurnHooks<'_, '_> {
    fn observe_block(&mut self, block: &RenderBlock) {
        observe_for_reporter(
            self.reporter,
            self.registry,
            block,
            self.session_id,
            self.tool_names,
            self.last_assistant,
        );
    }

    fn publish_block(&mut self, block: &RenderBlock) -> Option<u64> {
        self.turn_scaffold.publish(block)
    }

    fn retire_prompt(&mut self, prompt_id: Option<u64>, by: ResolvedBy) {
        events::retire_prompt(prompt_id, by);
    }

    fn retire_pane_answer(&mut self, prompt_id: Option<u64>) -> Option<PermissionDecision> {
        self.turn_scaffold.ide?.retire_pane_prompt(prompt_id?)
    }

    fn steer(&mut self, text: String) -> bool {
        self.turn_scaffold.steer(text)
    }

    fn steer_notice(&mut self, text: String) {
        self.turn_scaffold.steer_notice(text);
    }

    fn cancel_turn(&mut self) {
        self.turn_scaffold.cancel_turn();
    }
}

enum TurnEvent<R> {
    TurnDone(Box<R>),
    Interrupt,
    Block(RenderBlock),
    IdeAnswer { answer: events::Answer, at_eof: bool },
    IdeCommand(events::SelectedCommand),
    Input(Option<InputEvent>),
}

async fn next_turn_event<R, T, C>(
    turn: &mut T,
    ctrl_c: C,
    block_rx: &mut mpsc::Receiver<RenderBlock>,
    input_rx: &mut mpsc::Receiver<InputEvent>,
    ide: Option<&events::EventsChannel>,
    state: &TurnLoopState,
) -> TurnEvent<R>
where
    T: std::future::Future<Output = R> + Unpin,
    C: std::future::Future<Output = ()>,
{
    let input_open = state.input_open;
    let waiting = state.waiting();
    let command = events::next_turn_command(ide, !state.exit_after && !state.is_cancelled());
    tokio::pin!(ctrl_c);
    let event = if input_open && state.pending.is_some() {
        tokio::select! {
            biased;
            result = turn => TurnEvent::TurnDone(Box::new(result)),
            () = &mut ctrl_c => TurnEvent::Interrupt,
            Some(block) = block_rx.recv() => TurnEvent::Block(block),
            command = events::next_stop_command(ide) => TurnEvent::IdeCommand(events::SelectedCommand::Ordinary(command)),
            event = input_rx.recv() => {
                if !state.pending_interactive_tty && matches!(event, Some(InputEvent::Eof) | None) {
                    // EOF is not a veto, but a later command must not overtake it.
                    if let Some(Some(answer)) = events::wait_answer(ide, waiting).now_or_never() {
                        return TurnEvent::IdeAnswer { answer, at_eof: true };
                    }
                }
                TurnEvent::Input(event)
            },
            Some(answer) = events::wait_answer(ide, waiting) => TurnEvent::IdeAnswer { answer, at_eof: false },
            next = command => TurnEvent::IdeCommand(next),
        }
    } else {
        tokio::select! {
            biased;
            result = turn => TurnEvent::TurnDone(Box::new(result)),
            () = &mut ctrl_c => TurnEvent::Interrupt,
            stop = events::next_stop_command(ide), if !input_open => TurnEvent::IdeCommand(events::SelectedCommand::Ordinary(stop)),
            Some(block) = block_rx.recv() => TurnEvent::Block(block),
            Some(answer) = events::wait_answer(ide, waiting) => TurnEvent::IdeAnswer { answer, at_eof: false },
            next = command => TurnEvent::IdeCommand(next),
            event = input_rx.recv(), if input_open => TurnEvent::Input(event),
        }
    };
    if matches!(event, TurnEvent::TurnDone(_)) {
        // The listener is reused by the next automatic turn. Never wait for
        // another interrupt, but consume one already racing this completion.
        let _ = ctrl_c.now_or_never();
    }
    event
}

/// 턴 진행 중 도착한 stdin 제출 하나를 처리하고, 턴 종료 뒤 세션을 끝내야
/// 하면 `true` 를 돌려준다.
fn handle_turn_submission_with_hooks<W: Write, H: TurnLoopHooks>(
    line: String,
    continue_reading: Option<ContinueReading>,
    pending: &mut Option<PendingPrompt>,
    pending_id: &mut Option<u64>,
    renderer: &mut Renderer<W>,
    hooks: &mut H,
) -> bool {
    let trimmed = line.trim();
    if let Some(prompt) = pending.take() {
        if let Some(prompt) = prompt.answer_after(&line, || hooks.retire_pane_answer(pending_id.take())) {
            note(renderer, &prompt.hint());
            *pending = Some(prompt);
        }
        allow_continue(continue_reading);
        false
    } else if Slash::Exit.is_bare_line(trimmed) {
        drop(continue_reading);
        true
    } else if trimmed.starts_with('/') && !trimmed.starts_with("//") && !is_path(trimmed) {
        allow_continue(continue_reading);
        note(renderer, "턴이 끝난 뒤 실행하세요 (지금 입력은 무시)");
        false
    } else {
        allow_continue(continue_reading);
        if hooks.steer(line) {
            note(renderer, "↳ steer queued");
        }
        false
    }
}

#[cfg(test)]
fn handle_turn_submission<W: Write>(
    line: String,
    continue_reading: Option<ContinueReading>,
    pending: &mut Option<PendingPrompt>,
    pending_id: &mut Option<u64>,
    renderer: &mut Renderer<W>,
    steer: impl FnOnce(String) -> bool,
) -> bool {
    struct TestSteerHooks<F>(Option<F>);

    impl<F: FnOnce(String) -> bool> TurnLoopHooks for TestSteerHooks<F> {
        fn observe_block(&mut self, _block: &RenderBlock) {}

        fn publish_block(&mut self, _block: &RenderBlock) -> Option<u64> {
            None
        }

        fn retire_prompt(&mut self, prompt_id: Option<u64>, by: ResolvedBy) {
            events::retire_prompt(prompt_id, by);
        }

        fn steer(&mut self, text: String) -> bool {
            self.0.take().is_some_and(|f| f(text))
        }

        fn cancel_turn(&mut self) {}
    }

    let mut hooks = TestSteerHooks(Some(steer));
    handle_turn_submission_with_hooks(
        line,
        continue_reading,
        pending,
        pending_id,
        renderer,
        &mut hooks,
    )
}

pub(crate) fn is_early_pipe_deny(line: &str) -> bool {
    line.trim().eq_ignore_ascii_case("n")
}

fn try_apply_early_pipe_deny(prompt: PendingPrompt, retire: impl FnOnce()) -> Option<PendingPrompt> {
    match prompt {
        PendingPrompt::Permission(inner)
            if !inner.person_only
                && super::prompt::parse_permission_answer("n", &inner)
                    == Some(runtime::message_stream::PermissionDecision::Deny) =>
        {
            retire();
            let _ = inner
                .responder
                .send(runtime::message_stream::PermissionDecision::Deny);
            None
        }
        other => Some(other),
    }
}

fn handle_turn_input_event<W: Write, H: TurnLoopHooks>(
    event: Option<InputEvent>,
    state: &mut TurnLoopState,
    policy: TurnPromptPolicy,
    renderer: &mut Renderer<W>,
    hooks: &mut H,
) {
    let ControlFlow::Continue(event) =
        consume_stale_prompt_input(event, &mut state.stale_prompt)
    else {
        return;
    };
    match event {
        Some(InputEvent::Submit {
            text: line,
            continue_reading,
        }) => {
            if policy.unattended
                && !policy.autonomous
                && state.pending.is_none()
                && is_early_pipe_deny(&line)
            {
                state.early_pipe_denies = state.early_pipe_denies.saturating_add(1);
                allow_continue(continue_reading);
            } else if handle_turn_submission_with_hooks(
                line,
                continue_reading,
                &mut state.pending,
                &mut state.pending_id,
                renderer,
                hooks,
            ) {
                state.exit_after = true;
                state.input_open = false;
                if !state.is_cancelled() {
                    state.cancel_state = TurnCancelState::Exiting;
                }
            }
            state.clear_pending_if_settled();
        }
        Some(InputEvent::Eof) | None => {
            // stdin 이 끝났다고 답을 버리지 않는다 — 턴은 끝까지, 그 뒤 종료.
            state.observe_eof(policy);
            // A prompt already parked can no longer be answered by a
            // person; policy answers it so the turn does not hang.
            if let Some(prompt) = state.pending.take() {
                (state.pending, state.pending_id) = settle_or_park_prompt_with_retire(
                    prompt, state.pending_id.take(), policy, state.input_open, renderer,
                    |id, by| hooks.retire_for_policy(id, by),
                );
            }
            state.clear_pending_if_settled();
        }
    }
}

fn drain_ready_input_before_prompt<W: Write, H: TurnLoopHooks>(
    input_rx: &mut mpsc::Receiver<InputEvent>,
    state: &mut TurnLoopState,
    policy: TurnPromptPolicy,
    renderer: &mut Renderer<W>,
    hooks: &mut H,
) {
    if policy.unattended || state.pending.is_some() || !state.input_open {
        return;
    }
    // Drain only what is already queued on an interactive terminal when a new
    // prompt arrives (plus one probe for closure) so an earlier `/exit`, EOF,
    // or ordinary steer line is handled before the prompt parks without
    // letting input starve rendering or steering piped prompt answers.
    let mut remaining = input_rx.len().saturating_add(1);
    while state.input_open && state.pending.is_none() && remaining > 0 {
        remaining -= 1;
        match input_rx.try_recv() {
            Ok(event) => {
                handle_turn_input_event(Some(event), state, policy, renderer, hooks);
            }
            Err(mpsc::error::TryRecvError::Disconnected) => {
                handle_turn_input_event(None, state, policy, renderer, hooks);
                break;
            }
            Err(mpsc::error::TryRecvError::Empty) => break,
        }
    }
}

fn handle_turn_block<W: Write, H: TurnLoopHooks>(
    block: RenderBlock,
    input_rx: &mut mpsc::Receiver<InputEvent>,
    state: &mut TurnLoopState,
    policy: TurnPromptPolicy,
    renderer: &mut Renderer<W>,
    hooks: &mut H,
) -> Option<PromptKind> {
    let is_permission = matches!(&block, RenderBlock::PermissionPrompt(_));
    let is_question = matches!(&block, RenderBlock::UserQuestionPrompt(_));
    if !policy.unattended && !state.is_cancelled() && (is_permission || is_question) {
        drain_ready_input_before_prompt(input_rx, state, policy, renderer, hooks);
    }
    hooks.observe_block(&block);
    let published = hooks.publish_block(&block);
    let prompt = renderer.push(block)?;
    if state.cancel_state == TurnCancelState::Exiting && (is_permission || is_question) {
        dismiss_closed_tty_prompt(prompt, published, renderer, |id, by| hooks.retire_prompt(id, by));
        return None;
    }
    if state.is_cancelled() && (is_permission || is_question) {
        hooks.retire_prompt(published, ResolvedBy::Dismissed);
        prompt.dismiss();
        return None;
    }
    if policy.autonomous && (is_permission || is_question) {
        hooks.retire_prompt(published, ResolvedBy::Dismissed);
        prompt.dismiss();
        handle_turn_cancel(state, 0, hooks);
        note(
            renderer,
            if is_permission {
                "autonomous turn stopped: approval requires a person"
            } else {
                "autonomous turn stopped: a question requires a person"
            },
        );
        return Some(if is_permission {
            PromptKind::Permission
        } else {
            PromptKind::Question
        });
    }
    let prompt = if policy.unattended && !policy.autonomous && state.early_pipe_denies > 0 {
        let Some(prompt) = try_apply_early_pipe_deny(prompt, || {
            hooks.retire_prompt(published, ResolvedBy::Pane);
        }) else {
            state.early_pipe_denies -= 1;
            return None;
        };
        prompt
    } else {
        prompt
    };
    (state.pending, state.pending_id) = settle_or_park_prompt_with_retire(
        prompt,
        published,
        policy,
        state.input_open,
        renderer,
        |id, by| hooks.retire_for_policy(id, by),
    );
    state.pending_interactive_tty = state.pending.is_some() && !policy.unattended;
    if state.pending.is_some() {
        state.stale_prompt = None;
    }
    None
}

fn handle_turn_cancel<H: TurnLoopHooks>(
    state: &mut TurnLoopState,
    queued: usize,
    hooks: &mut H,
) {
    state.cancel_state = TurnCancelState::Cancelled;
    state.dismiss_pending_for_cancel(queued, |id, by| hooks.retire_prompt(id, by));
    hooks.cancel_turn();
}

fn handle_turn_ide_answer<W: Write, H: TurnLoopHooks>(
    answer: &events::Answer,
    state: &mut TurnLoopState,
    policy: TurnPromptPolicy,
    renderer: &mut Renderer<W>,
    hooks: &mut H,
) {
    // IDE 모달이 먼저 답했다 — 패인의 프롬프트를 그 답으로 닫는다.
    state.pending_interactive_tty = false;
    if let Some(prompt) = state.pending.take() {
        let prompt_id = state.pending_id.take();
        if !policy.unattended && !state.input_open {
            dismiss_closed_tty_prompt(prompt, prompt_id, renderer, |id, by| {
                hooks.retire_prompt(id, by);
            });
        } else {
            let matches = matches!(
                (&prompt, answer),
                (PendingPrompt::Permission(_), events::Answer::Permission(_))
                    | (PendingPrompt::Question(_), events::Answer::Question(_))
            );
            hooks.retire_prompt(prompt_id, if matches { ResolvedBy::Ide } else { ResolvedBy::Dismissed });
            let _ = events::resolve_pending(prompt, answer);
        }
    }
}

fn handle_turn_ide_command<W: Write, H: TurnLoopHooks>(
    selected: events::SelectedCommand,
    ide: Option<&events::EventsChannel>,
    state: &mut TurnLoopState,
    queued: usize,
    renderer: &mut Renderer<W>,
    hooks: &mut H,
) {
    let command = match selected {
        events::SelectedCommand::Ordinary(command) => command,
        events::SelectedCommand::Named(steer) => {
            if !state.exit_after && !state.is_cancelled() {
                events::deliver_steer(ide, steer, |text| hooks.steer(text));
            }
            return;
        }
    };
    match command {
        Command::Close { reason }
            if crate::teammate::close_reason_from(&reason).is_release() => {}
        // A `Close` is a stop here: the plain front-end is never a
        // teammate pane (a teammate is interactive by construction),
        // so the server refuses the method before it could arrive.
        Command::CancelTurn { .. } | Command::Close { .. } => {
            handle_turn_cancel(state, queued, hooks);
        }
        Command::Steer { .. } | Command::Notice { .. } if state.exit_after => {}
        // The window's notice goes into the running turn as a steer
        // does, and is reclaimed back onto the channel if the turn ends
        // before draining it (t-75726).
        Command::Steer { text } => {
            let _ = hooks.steer(text);
        }
        Command::Notice { text } => {
            hooks.steer_notice(text);
        }
        // This front-end draws no run list to open (t-167212).
        Command::OpenRun { .. } => {}
        Command::ConversationAction { ticket, .. } => {
            crate::ide::events::refuse_conversation_action(ticket);
        }
        Command::AccountSwitch { label } => {
            note(
                renderer,
                &crate::status_format::account_switch_notice(&label),
            );
        }
    }
}

/// 턴 하나: 권한 펌프·질문 채널을 렌더 채널에 물리고, 블록을 그리면서 stdin 도
/// 계속 듣는다(파킹된 프롬프트의 답 / 스티어 / Ctrl-C 취소).
#[allow(clippy::too_many_lines)] // 한 턴의 select! 상태기계 — 갈래마다 한 arm
async fn run_one_turn<W: Write>(
    session: &mut PlainSession,
    input: &str,
    renderer: &mut Renderer<W>,
    input_rx: &mut mpsc::Receiver<InputEvent>,
    ctrl_c: &mut CtrlC,
    reporter: Option<&HookReporter>,
    autonomous: Option<crate::autonomy::TurnWrites>,
) -> TurnCompletion {
    let saved_permission = autonomous.map(|writes| session.begin_autonomous_turn(writes));
    let session_id = session.handle.id.clone();
    let registry = session.registry();
    let transcript_path = session.handle.path.to_string_lossy().into_owned();
    // A turn the window's mail notice opened (t-75726): its words are not the
    // person's prompt, so no prompt hook hears them and they show as the
    // window's.
    let opened_by_notice = session.notice_marked();
    if let Some(reporter) = reporter.filter(|_| !opened_by_notice) {
        reporter.user_prompt_submit(input, &session_id);
    }
    // 훅 보고용 관찰 상태: 툴 이름(id→name), 이번 턴의 마지막 어시스턴트 텍스트.
    let mut tool_names: std::collections::HashMap<String, ToolMemo> = std::collections::HashMap::new();
    let mut last_assistant = String::new();
    // 턴의 배선 한 벌 — 블록 채널·권한 펌프·질문 채널·취소 신호·스티어 큐,
    // 그리고 IDE 채널의 턴 경계까지 [`TurnScaffold`] 가 든다. 여기 남는 것은
    // 화면 처리뿐이다.
    let (mut turn_scaffold, mut block_rx) = TurnScaffold::start(session);
    let opening = if opened_by_notice {
        RenderBlock::System {
            id: turn_scaffold.ids.next(),
            level: SystemLevel::Info,
            text: crate::status_format::window_notice_line(input),
        }
    } else {
        RenderBlock::UserMessage {
            id: turn_scaffold.ids.next(),
            text: input.to_string(),
        }
    };
    renderer.push(opening);
    // Read before the turn borrows the session: the unattended decision
    // needs the mode while the turn is in flight.
    let permission_mode = session.permission_mode;
    let mut turn = Box::pin(turn_scaffold.launch().drive(session, input));

    // stdin that is not a terminal has no person behind it: a pipe hands over
    // its lines and closes, and a prompt parked after that would wait forever.
    let policy = TurnPromptPolicy {
        unattended: !tools::stdin_is_terminal(),
        autonomous: autonomous.is_some(),
        permission_mode,
    };
    let mut state = TurnLoopState::new();
    let mut permission_blocked = false;
    let mut question_blocked = false;
    let outcome = loop {
        match next_turn_event(
            &mut turn,
            ctrl_c.wait(),
            &mut block_rx,
            input_rx,
            turn_scaffold.ide,
            &state,
        )
        .await
        {
            TurnEvent::TurnDone(result) => break *result,
            TurnEvent::Interrupt => {
                let mut hooks = LiveTurnHooks {
                    turn_scaffold: &mut turn_scaffold,
                    reporter,
                    registry: &registry,
                    session_id: &session_id,
                    tool_names: &mut tool_names,
                    last_assistant: &mut last_assistant,
                };
                handle_turn_cancel(&mut state, input_rx.len(), &mut hooks);
            }
            TurnEvent::Block(block) => {
                let mut hooks = LiveTurnHooks {
                    turn_scaffold: &mut turn_scaffold,
                    reporter,
                    registry: &registry,
                    session_id: &session_id,
                    tool_names: &mut tool_names,
                    last_assistant: &mut last_assistant,
                };
                match handle_turn_block(
                    block,
                    input_rx,
                    &mut state,
                    policy,
                    renderer,
                    &mut hooks,
                ) {
                    Some(PromptKind::Permission) => permission_blocked = true,
                    Some(PromptKind::Question) => question_blocked = true,
                    None => {}
                }
            }
            TurnEvent::IdeAnswer { answer, at_eof } => {
                if at_eof {
                    state.observe_eof(policy);
                }
                let mut hooks = LiveTurnHooks {
                    turn_scaffold: &mut turn_scaffold,
                    reporter,
                    registry: &registry,
                    session_id: &session_id,
                    tool_names: &mut tool_names,
                    last_assistant: &mut last_assistant,
                };
                handle_turn_ide_answer(&answer, &mut state, policy, renderer, &mut hooks);
            }
            TurnEvent::IdeCommand(command) => {
                let ide = turn_scaffold.ide;
                let mut hooks = LiveTurnHooks {
                    turn_scaffold: &mut turn_scaffold,
                    reporter,
                    registry: &registry,
                    session_id: &session_id,
                    tool_names: &mut tool_names,
                    last_assistant: &mut last_assistant,
                };
                handle_turn_ide_command(command, ide, &mut state, input_rx.len(), renderer, &mut hooks);
            }
            TurnEvent::Input(event) => {
                let mut hooks = LiveTurnHooks {
                    turn_scaffold: &mut turn_scaffold,
                    reporter,
                    registry: &registry,
                    session_id: &session_id,
                    tool_names: &mut tool_names,
                    last_assistant: &mut last_assistant,
                };
                handle_turn_input_event(event, &mut state, policy, renderer, &mut hooks);
            }
        }
    };
    // The boxed future borrows `session`; destroy it before restoring the
    // autonomous turn's scoped permission mode below.
    drop(turn);

    // 턴 future 가 sender 를 놓았으니 남은 블록을 비운다 — 훅 보고와 IDE
    // 채널을 거쳐서다([`TurnScaffold::drain`]).
    turn_scaffold.drain(&mut block_rx, |block| {
        observe_for_reporter(
            reporter,
            &registry,
            &block,
            &session_id,
            &mut tool_names,
            &mut last_assistant,
        );
        if let Some(prompt) = renderer.push(block) {
            prompt.dismiss();
        }
    });
    state.dismiss_pending(events::retire_prompt);
    renderer.finish_turn();
    if let Ok(summary) = &outcome {
        renderer.set_last_assistant_message(crate::automation::final_assistant_text(summary));
    }
    let verdict = TurnVerdict::of(&outcome);
    // What the turn leaves running rides its end frame and its `Stop`
    // (t-158340), as the TUI's turns say it.
    let shells = crate::session::turn_scaffold::shells_to_wait_on(
        verdict.cancelled,
        verdict.failed,
        session.background_shells().load(),
    );
    let helpers = if reporter.is_some() || turn_scaffold.ide.is_some() {
        crate::session::subagent_progress::background_tasks_for_session(&registry, &session_id)
    } else {
        Vec::new()
    };
    turn_scaffold.leaves_running(shells, helpers.len());
    turn_scaffold.finish(&outcome);
    if let Some(text) = verdict.error_note {
        // 오류 수준이다 — 렌더러는 Error 만 자르지 않는다. 스트림 실패 사유가
        // 여러 줄이어도 사람이 대응할 근거를 잃지 않는다.
        note_error(renderer, &text);
    }
    if let Some(reporter) = reporter {
        reporter
            .stop(&last_assistant, &session_id, &transcript_path, &helpers, shells)
            .await;
    }
    if let Some(saved) = saved_permission {
        session.finish_autonomous_turn(saved);
    }
    let exit = if state.exit_after {
        TurnExit::ExitAfter
    } else {
        TurnExit::Continue
    };
    let (summary, error) = TurnAborted::into_parts(outcome);
    let stale_prompt = (!input_rx.is_empty())
        .then(|| state.stale_prompt.take())
        .flatten();
    TurnCompletion {
        exit,
        outcome: TurnOutcome {
            summary,
            error,
            permission_blocked,
            question_blocked,
            cancelled: verdict.cancelled,
        },
        stale_prompt,
    }
}

/// What the shared autonomy driver borrows from the append-only frontend.
/// Every action/gate/repair leg is still a normal [`run_one_turn`] with the
/// same permission prompter; unattended approval prompts are dismissed and
/// recorded as a pause.
struct HeadlessFrontend<'a, W: Write> {
    session: &'a mut PlainSession,
    renderer: &'a mut Renderer<W>,
    input_rx: &'a mut mpsc::Receiver<InputEvent>,
    ctrl_c: &'a mut CtrlC,
    reporter: Option<&'a HookReporter>,
    /// The `--loop-*` loop, whose iterations get a machine-facing boundary record.
    headless_id: Option<&'a str>,
    /// What stands in place of the last asked turn's answer ([`unanswered`]).
    unanswered: &'a mut Option<String>,
}

impl<W: Write> driver::AutonomyFrontend for HeadlessFrontend<'_, W> {
    fn session(&mut self) -> Option<&mut PlainSession> {
        Some(&mut *self.session)
    }

    fn may_start(&self) -> bool {
        !self.ctrl_c.terminated()
    }

    fn note(&mut self, level: SystemLevel, text: &str) {
        let _ = self.renderer.push(system_note(level, text));
    }

    async fn run_turn(
        &mut self,
        prompt: &str,
        writes: crate::autonomy::TurnWrites,
    ) -> Option<TurnOutcome> {
        // The goal or the loop says how its own turns ended.
        *self.unanswered = None;
        let completion = run_one_turn(
            self.session,
            prompt,
            self.renderer,
            self.input_rx,
            self.ctrl_c,
            self.reporter,
            Some(writes),
        )
        .await;
        (completion.exit == TurnExit::Continue).then_some(completion.outcome)
    }

    /// A line typed here went into the running turn: none waits for its end.
    async fn turn_recorded(&mut self, _interrupted: bool) {}

    fn status_changed(&mut self) {
        if let Some(channel) = events::channel() {
            channel.publish_status(&self.session.status(), &self.session.cwd);
        }
    }

    fn loop_turn_started(&mut self, _turn: &LoopTurn, _dynamic_iteration: bool) {}

    fn loop_turn_ended(&mut self, turn: &LoopTurn, _dynamic_iteration: bool, end: LoopTurnEnd<'_>) {
        let LoopTurnEnd::Recorded { notice, .. } = end else {
            return;
        };
        note(self.renderer, notice);
        if PlainSession::loop_turn_is_iteration(turn)
            && self.headless_id.is_some_and(|id| id == turn.id)
        {
            if let Some(iteration) = self.session.loop_iteration_status(&turn.id) {
                self.renderer.loop_iteration(
                    iteration.iteration,
                    iteration.of,
                    &iteration.trigger,
                    iteration.outcome.label(),
                );
            }
        }
    }
}

/// Every due `/goal` and `/loop` turn; `Leaving` when a turn saw EOF or
/// `/exit`, or a SIGTERM came.
async fn drive_autonomy<W: Write>(
    session: &mut PlainSession,
    renderer: &mut Renderer<W>,
    input_rx: &mut mpsc::Receiver<InputEvent>,
    ctrl_c: &mut CtrlC,
    reporter: Option<&HookReporter>,
    headless_id: Option<&str>,
    unanswered: &mut Option<String>,
) -> Drive {
    let mut front = HeadlessFrontend {
        session,
        renderer,
        input_rx,
        ctrl_c,
        reporter,
        headless_id,
        unanswered,
    };
    driver::drive(&mut front).await
}

/// What the run loop remembers of a tool call between its start and its end:
/// the end names neither the tool nor its file, so the start's are kept.
struct ToolMemo {
    name: String,
    file: Option<String>,
}

/// 블록을 렌더러에 넘기기 **전에** 훅 보고에 필요한 사실만 읽는다(블록은 소비하지
/// 않는다 — 프롬프트 블록은 responder 를 들고 있어 Clone 이 없다).
fn observe_for_reporter(
    reporter: Option<&HookReporter>,
    registry: &tools::AgentRegistry,
    block: &RenderBlock,
    session_id: &str,
    tool_names: &mut std::collections::HashMap<String, ToolMemo>,
    last_assistant: &mut String,
) {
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
            if *status != ToolCallStatus::Pending {
                let key = tool_call_id.0.clone();
                let first_sighting = !tool_names.contains_key(&key);
                let file = crate::tui::activity::file_of(preview);
                tool_names.entry(key).or_insert_with(|| ToolMemo {
                    name: name.clone(),
                    file: file.map(str::to_string),
                });
                if first_sighting {
                    if let Some(reporter) = reporter {
                        let activity = crate::tui::activity::Activity::from_preview(name, preview);
                        reporter.pre_tool_use(
                            ToolCallFacts {
                                call_id: &tool_call_id.0,
                                name,
                                file,
                            },
                            activity.hook_input(summary),
                            input_print.as_deref(),
                            crate::tui::activity::launched_agent(preview),
                            &activity.started_card(),
                            session_id,
                        );
                        if HookReporter::spawns_subagent(name) {
                            reporter.subagent_start(
                                &tool_call_id.0,
                                name,
                                HookReporter::detail_of(name, summary),
                                session_id,
                            );
                        }
                    }
                }
            }
        }
        RenderBlock::ToolResult {
            tool_call_id,
            is_error,
            ..
        } => {
            if let Some(reporter) = reporter {
                let memo = tool_names.get(&tool_call_id.0);
                let name = memo.map_or("tool", |memo| memo.name.as_str());
                reporter.post_tool_use(
                    ToolCallFacts {
                        call_id: &tool_call_id.0,
                        name,
                        file: memo.and_then(|memo| memo.file.as_deref()),
                    },
                    *is_error,
                    session_id,
                );
                if HookReporter::spawns_subagent(name) {
                    reporter.subagent_stop(
                        &tool_call_id.0,
                        name,
                        "",
                        session_id,
                        &crate::session::subagent_progress::background_tasks_for_session(
                            registry,
                            session_id,
                        ),
                    );
                }
            }
        }
        RenderBlock::PermissionPrompt(prompt) => {
            if let Some(reporter) = reporter {
                reporter.prompt(prompt, session_id);
            }
        }
        RenderBlock::UserQuestionPrompt(prompt) => {
            if let Some(reporter) = reporter {
                reporter.question(&prompt.question, session_id);
            }
        }
        _ => {}
    }
}

fn banner_for(session: &PlainSession, flags: RenderFlags) -> SessionBanner {
    let status = session.status();
    let provider = crate::status_format::provider_for_model(&status.model);
    let provider = format!("{provider:?}").to_lowercase();
    SessionBanner {
        header: format!("zo v{}", env!("CARGO_PKG_VERSION")),
        workdir: session.cwd.to_string_lossy().into_owned(),
        model: status.model,
        provider,
        approval: status.permission_mode.to_string(),
        sandbox: permission_label(session.permission_mode).to_string(),
        reasoning_effort: status.effort.unwrap_or("-").to_string(),
        reasoning_summaries: if flags.show_thinking { "dim" } else { "none" }.to_string(),
        session_id: status.session_id,
    }
}

/// 카드의 천장을 정할 화면 폭. 파이프는 터미널 상태를 만지지 않으므로 크기만
/// 한 번 묻고, 답이 없으면(리다이렉트) POSIX 기본값 80칸으로 그린다.
fn terminal_width() -> usize {
    crossterm::terminal::size().map_or(80, |(columns, _)| usize::from(columns).max(20))
}

/// `/compact` in the plain loop (t-10956): the compaction the TUI runs too
/// ([`crate::session::turn_scaffold::TurnLaunch::compact`]), its notices
/// rendered as they come, stopped by Ctrl-C or the IDE's Stop — which leaves
/// the conversation as it was. The input is not read meanwhile: a line typed
/// (or piped) behind `/compact` waits in the channel and runs after it.
async fn run_compaction<W: Write>(
    session: &mut PlainSession,
    focus: Option<String>,
    renderer: &mut Renderer<W>,
    ctrl_c: &mut CtrlC,
) {
    let (mut turn_scaffold, mut block_rx) = TurnScaffold::start(session);
    let outcome = {
        let mut compaction = Box::pin(turn_scaffold.launch().compact(session, focus));
        loop {
            tokio::select! {
                biased;
                outcome = &mut compaction => break outcome,
                () = ctrl_c.wait() => turn_scaffold.cancel_turn(),
                Some(block) = block_rx.recv() => {
                    let _ = turn_scaffold.publish(&block);
                    let _ = renderer.push(block);
                }
                command = events::next_unscoped_command(turn_scaffold.ide) => match command {
                    Command::Close { reason }
                        if crate::teammate::close_reason_from(&reason).is_release() => {}
                    Command::CancelTurn { .. } | Command::Close { .. } => turn_scaffold.cancel_turn(),
                    // Both steer drafts and window notices wait for the next turn (t-75726).
                    Command::Steer { text } | Command::Notice { text } => {
                        turn_scaffold.hold_notice(text);
                    }
                    Command::OpenRun { .. } => {}
                    Command::ConversationAction { ticket, .. } => crate::ide::events::refuse_conversation_action(ticket),
                    Command::AccountSwitch { label } => {
                        note(renderer, &crate::status_format::account_switch_notice(&label));
                    }
                },
            }
        }
    };
    turn_scaffold.drain(&mut block_rx, |block| {
        let _ = renderer.push(block);
    });
    turn_scaffold.finish(&outcome);
    match &outcome {
        Ok(report) => note(renderer, &report.note()),
        Err(error) => note(renderer, &format!("compact failed: {error}")),
    }
}

/// 시스템 노트 한 줄 — 파킹될 일이 없는 블록이라 반환값을 버린다.
///
/// 렌더러가 정보성 System 을 첫 줄로 자르므로 여기 넘기는 텍스트는 **한 줄**
/// 이어야 한다. 여러 줄짜리 본문은 [`notice`] 로.
fn note<W: Write>(renderer: &mut Renderer<W>, text: &str) {
    let _ = renderer.push(system_note(SystemLevel::Info, text));
}

/// 오류 수준 노트. 렌더러는 이것만 자르지 않는다.
fn note_error<W: Write>(renderer: &mut Renderer<W>, text: &str) {
    let _ = renderer.push(system_note(SystemLevel::Error, text));
}

/// 여러 줄짜리 본문(슬래시 카드)을 장식 없이 원문 그대로 흘린다.
fn notice<W: Write>(renderer: &mut Renderer<W>, text: &str) {
    let _ = renderer.push(RenderBlock::UserNotice {
        id: BlockIdGen::default().next(),
        message: text.to_string(),
    });
}

fn system_note(level: SystemLevel, text: &str) -> RenderBlock {
    RenderBlock::System {
        id: BlockIdGen::default().next(),
        level,
        text: text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{json, Value};
    use tokio::sync::{mpsc, watch};

    use super::{
        forward_subagent_frames, start_subagent_frame_relay, unlisted_command, SlashOutcome,
        SubagentFrameSink, KEEP_LIST_HELP,
    };
    use crate::ide::events::SubagentsFrame;
    use crate::session::subagent_progress::{RosterSnapshot, SubagentProgress, SubagentProgressWatcher};
    use crate::slash::Slash;

    struct MockSubagentSink {
        frames: mpsc::UnboundedSender<Value>,
    }

    impl SubagentFrameSink for MockSubagentSink {
        fn publish_subagents(&self, frame: &SubagentsFrame<'_>) {
            self.frames
                .send(serde_json::to_value(frame).expect("serialize subagent frame"))
                .expect("frame receiver");
        }
    }

    fn agent(id: &str, label: &str, model: Option<&str>, started_epoch: u64) -> SubagentProgress {
        SubagentProgress {
            agent_id: id.to_string(),
            tool_call_id: None,
            label: label.to_string(),
            model: model.map(str::to_string),
            effort: None,
            activity: "Read · src/tui/view.rs".to_string(),
            recent_tools: Vec::new(),
            tool_calls: 4,
            output_tail: String::new(),
            started_epoch,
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
        }
    }

    #[tokio::test]
    async fn a_watcher_change_emits_one_complete_subagent_frame() {
        let (updates, receiver) = watch::channel(RosterSnapshot::default());
        let watcher = SubagentProgressWatcher::from_receiver(receiver);
        let (frames, mut emitted) = mpsc::unbounded_channel();
        let relay = tokio::spawn(forward_subagent_frames(
            watcher,
            MockSubagentSink { frames },
        ));

        updates
            .send(RosterSnapshot {
                agents: vec![
                    agent("a-17", "verify events", Some("gpt-5.6-sol"), 123),
                    agent("a-18", "", None, 124),
                ],
                generation: 0,
            })
            .expect("watcher update");
        assert_eq!(
            emitted.recv().await.expect("subagent frame"),
            json!({
                "type": "subagents",
                "running": [{
                    "id": "a-17",
                    "label": "verify events",
                    "model": "gpt-5.6-sol",
                    "activity": "Read · src/tui/view.rs",
                    "tool_calls": 4,
                    "started_epoch": 123,
                    "transcript": null,
                    "pane": null,
                }, {
                    "id": "a-18",
                    "label": null,
                    "model": null,
                    "activity": "Read · src/tui/view.rs",
                    "tool_calls": 4,
                    "started_epoch": 124,
                    "transcript": null,
                    "pane": null,
                }],
            })
        );

        drop(updates);
        relay.await.expect("relay stops with its watcher");
    }

    /// A helper that got a pane of its own says which, and a helper that is a
    /// thread of this process says nothing.
    ///
    /// The difference is what a window draws with: a pane id means "there is
    /// a screen you can open", and inventing one for an in-process helper
    /// would point the reader at the PARENT's screen and call it the child.
    #[tokio::test]
    async fn a_helper_with_a_pane_of_its_own_says_which_one() {
        let (updates, receiver) = watch::channel(RosterSnapshot::default());
        let watcher = SubagentProgressWatcher::from_receiver(receiver);
        let (frames, mut emitted) = mpsc::unbounded_channel();
        let relay = tokio::spawn(forward_subagent_frames(
            watcher,
            MockSubagentSink { frames },
        ));

        let mut split = agent("a-19", "recon-graph", None, 125);
        split.pane = Some("%4".to_string());
        updates
            .send(RosterSnapshot {
                agents: vec![split, agent("a-20", "in-process", None, 126)],
                generation: 0,
            })
            .expect("watcher update");
        let frame = emitted.recv().await.expect("subagent frame");
        let running = frame["running"].as_array().expect("running");
        assert_eq!(running[0]["pane"], json!("%4"));
        assert_eq!(running[1]["pane"], Value::Null);

        drop(updates);
        relay.await.expect("relay stops with its watcher");
    }

    #[tokio::test]
    async fn an_empty_watcher_snapshot_emits_the_all_done_signal() {
        let (updates, receiver) = watch::channel(RosterSnapshot {
            agents: vec![agent("a-17", "verify", None, 123)],
            generation: 0,
        });
        let watcher = SubagentProgressWatcher::from_receiver(receiver);
        let (frames, mut emitted) = mpsc::unbounded_channel();
        let relay = tokio::spawn(forward_subagent_frames(
            watcher,
            MockSubagentSink { frames },
        ));

        updates.send(RosterSnapshot::default()).expect("all agents finished");
        assert_eq!(
            emitted.recv().await.expect("empty subagent frame"),
            json!({"type": "subagents", "running": []})
        );

        drop(updates);
        relay.await.expect("relay stops with its watcher");
    }

    #[test]
    fn non_ide_mode_does_not_start_a_subagent_relay() {
        assert!(start_subagent_frame_relay(
            None,
            tools::AgentRegistry::at_root_for_tests("session-a", std::path::Path::new("/tmp")),
            "session-a".to_string()
        )
        .is_none());
    }

    /// A word the keep-list does not have is a turn in the pipe when a command
    /// file in the working folder names it — its body expanded with the
    /// arguments — and the one line otherwise (adversarial review A, Z12).
    #[test]
    fn an_unlisted_word_that_names_a_prompt_command_is_a_turn() {
        let _lock = crate::test_env_lock();
        let _home = crate::support::IsolatedHome::new();
        let folder = tempfile::tempdir().expect("a working folder");
        let commands = folder.path().join(".zo").join("commands");
        std::fs::create_dir_all(&commands).expect("the command folder");
        std::fs::write(commands.join("fruit.md"), "Name the fruit $ARGUMENTS in one word.\n")
            .expect("the prompt command");
        let mut written = Vec::new();
        let mode = core_types::PermissionMode::WorkspaceWrite;
        let (expanded, unknown) = {
            let mut renderer = super::Renderer::new(&mut written, super::RenderOptions::default());
            (
                unlisted_command(&mut renderer, folder.path(), mode, false, "fruit", "pineapple"),
                unlisted_command(&mut renderer, folder.path(), mode, false, "no-such-command-z12", ""),
            )
        };
        assert!(
            matches!(&expanded, SlashOutcome::Turn(text, None) if text.trim() == "Name the fruit pineapple in one word."),
            "/fruit did not become its expanded turn"
        );
        assert!(matches!(unknown, SlashOutcome::Continue));
        assert!(
            String::from_utf8_lossy(&written).contains("/no-such-command-z12"),
            "the unknown word is answered with its one line"
        );
    }

    /// The pipe prints what an expanded command ran before its turn goes:
    /// the file, and each `!` line with its exit code.
    #[test]
    fn a_prompt_command_in_the_pipe_prints_what_it_ran_before_its_turn() {
        let _lock = crate::test_env_lock();
        let _home = crate::support::IsolatedHome::new();
        let root = tempfile::tempdir().expect("a test root");
        let folder = root.path().join("project");
        let commands = folder.join(".zo").join("commands");
        std::fs::create_dir_all(&commands).expect("the command folder");
        std::fs::write(commands.join("probe.md"), "---\nallowed-tools: Bash\n---\n!echo hi\nDone.\n")
            .expect("the prompt command");
        let mut written = Vec::new();
        let mode = core_types::PermissionMode::WorkspaceWrite;
        let outcome = {
            let mut renderer = super::Renderer::new(&mut written, super::RenderOptions::default());
            unlisted_command(&mut renderer, &folder, mode, true, "probe", "")
        };
        assert!(matches!(&outcome, SlashOutcome::Turn(text, None) if text == "hi\nDone.\n"));
        let printed = String::from_utf8_lossy(&written);
        assert!(
            printed.contains(&format!("/probe — {} (repository)", commands.join("probe.md").display())),
            "{printed}"
        );
        assert!(printed.contains("! echo hi → exit 0"), "{printed}");

        // A program reading `--json` gets each line as one `system` event,
        // and the answer `--last-message` keeps is the model's alone.
        let mut json = Vec::new();
        let last = {
            let options = super::RenderOptions { json: true, ..super::RenderOptions::default() };
            let mut renderer = super::Renderer::new(&mut json, options);
            let _ = unlisted_command(&mut renderer, &folder, mode, true, "probe", "");
            renderer.last_assistant_message().to_string()
        };
        let events: Vec<serde_json::Value> = String::from_utf8_lossy(&json)
            .lines()
            .map(|line| serde_json::from_str(line).expect("one JSON event a line"))
            .collect();
        assert_eq!(
            events,
            vec![
                serde_json::json!({
                    "type": "system",
                    "level": "info",
                    "text": format!("/probe — {} (repository)", commands.join("probe.md").display()),
                }),
                serde_json::json!({"type": "system", "level": "info", "text": "  ! echo hi → exit 0"}),
            ]
        );
        assert_eq!(last, "", "the shown lines reached the last answer");
    }

    /// Puts one parked permission prompt — a tool call's, or with `question` a
    /// question zo asks itself — to [`super::decide_unattended`], and answers
    /// with what its responder received (`None` when nothing was sent), whether
    /// the prompt was settled, and the notes printed.
    fn decide_unattended_on(
        offered: &[(char, &str, runtime::message_stream::PermissionDecision)],
        question: Option<runtime::permission::PromptQuestion>,
        mode: core_types::PermissionMode,
    ) -> (Option<runtime::message_stream::PermissionDecision>, bool, String) {
        use runtime::message_stream::{BlockId, PermissionChoice, PermissionPrompt, ToolCallId};
        let (responder, mut answered) = tokio::sync::oneshot::channel();
        let prompt = PermissionPrompt {
            id: BlockId(1),
            tool_call_id: ToolCallId(String::new()),
            // A question names no tool (t-17474).
            file_target: None,
            tool_name: if question.is_some() { String::new() } else { "bash".to_string() },
            reasoning: "decide in the person's absence".to_string(),
            audit_hint: None,
            risk_level: None,
            choices: offered
                .iter()
                .map(|&(key, label, decision)| PermissionChoice {
                    key,
                    label: label.to_string(),
                    decision,
                })
                .collect(),
            person_only: false,
            question,
            responder,
        };
        let mut written = Vec::new();
        let left = {
            let mut renderer = super::Renderer::new(&mut written, super::RenderOptions::default());
            super::decide_unattended(super::PendingPrompt::Permission(prompt), mode, &mut renderer)
        };
        let settled = left.is_none();
        drop(left);
        (answered.try_recv().ok(), settled, String::from_utf8_lossy(&written).into_owned())
    }

    /// t-81117: nobody at the keyboard approves a tool call by the answer that
    /// allows it this once, whatever key that answer carries — never by the
    /// lasting allow, whose rule outlives the run and lands in the person's
    /// settings. A prompt that offers no allow-once answer is refused, and
    /// read-only refuses as before.
    #[test]
    fn an_unattended_approval_is_the_allow_once_answer_and_never_the_lasting_one() {
        use runtime::message_stream::PermissionDecision::{AllowAlways, AllowOnce, Deny};
        let offered = [('y', "Allow", AllowAlways), ('o', "Allow once", AllowOnce), ('n', "Deny", Deny)];
        let write = core_types::PermissionMode::WorkspaceWrite;
        let (decision, settled, said) = decide_unattended_on(&offered, None, write);
        assert_eq!(decision, Some(AllowOnce), "{said}");
        assert!(settled, "nobody is left to answer, so the prompt is settled");
        let bash = core_types::tool_names::CoreTool::Bash.wire();
        assert!(said.contains(&format!("unattended: {bash} approved once")), "{said}");

        let (decision, settled, said) =
            decide_unattended_on(&[('y', "Allow", AllowAlways), ('n', "Deny", Deny)], None, write);
        assert_eq!(decision, Some(Deny), "no answer allows it once: {said}");
        assert!(settled);
        assert!(said.contains(&format!("unattended: {bash} denied (no answer allows it once)")), "{said}");

        let (decision, settled, said) =
            decide_unattended_on(&offered, None, core_types::PermissionMode::ReadOnly);
        assert_eq!(decision, Some(Deny), "{said}");
        assert!(settled);
        assert!(said.contains(&format!("unattended: {bash} denied (read-only)")), "{said}");
    }

    /// t-81117 (review P3-1): the refusal ladder's question to switch models
    /// offers "from now on" on "y". Nobody at the keyboard answers it for this
    /// turn alone, by its allow-once answer, and the note names the question
    /// instead of an empty tool. Read-only refuses it as before.
    #[test]
    fn an_unattended_run_switches_models_for_this_turn_alone() {
        use runtime::message_stream::PermissionDecision::{AllowAlways, AllowOnce, Deny};
        let offered = [
            ('y', "Switch, and from now on", AllowAlways),
            ('o', "Switch for this turn", AllowOnce),
            ('n', "Stay on the chosen model", Deny),
        ];
        let question = || {
            Some(runtime::permission::PromptQuestion {
                topic: "model_switch".to_string(),
                title: "Switch models?".to_string(),
            })
        };
        let (decision, settled, said) =
            decide_unattended_on(&offered, question(), core_types::PermissionMode::WorkspaceWrite);
        assert_eq!(decision, Some(AllowOnce), "{said}");
        assert!(settled);
        assert!(said.contains("unattended: Switch models? approved once"), "{said}");
        assert!(!said.contains("unattended:  "), "the note names the question: {said}");

        let (decision, settled, said) =
            decide_unattended_on(&offered, question(), core_types::PermissionMode::ReadOnly);
        assert_eq!(decision, Some(Deny), "{said}");
        assert!(settled);
        assert!(said.contains("unattended: Switch models? denied (read-only)"), "{said}");
    }

    /// t-81117 (review P3-1): the question about a declined request's images
    /// has no "y" — "o" retries without them, "n" keeps them — so an answer by
    /// that key settled nothing while the note said "approved once". Nobody at
    /// the keyboard answers it by its allow-once answer.
    #[test]
    fn an_unattended_run_answers_the_images_question_by_its_allow_once_answer() {
        use runtime::message_stream::PermissionDecision::{AllowOnce, Deny};
        let offered = [('o', "Retry without them", AllowOnce), ('n', "Keep them", Deny)];
        let question = Some(runtime::permission::PromptQuestion {
            topic: "declined_images".to_string(),
            title: "Retry without the images?".to_string(),
        });
        let (decision, settled, said) =
            decide_unattended_on(&offered, question, core_types::PermissionMode::WorkspaceWrite);
        assert_eq!(decision, Some(AllowOnce), "{said}");
        assert!(settled, "the question was answered, not left parked");
        assert!(said.contains("unattended: Retry without the images? approved once"), "{said}");
    }

    /// 파이프의 `/help` 목록과 파이프가 실제로 드는 명령은 같은 사실을 읽는다.
    /// 예전에는 둘이 손으로 적혀 있어, keep-list 에 명령을 더하면 도움말이
    /// 조용히 뒤처졌다(맨 터미널 단축키 카드가 `/resume` 를 빠뜨린 채 있었던
    /// 것과 같은 어긋남).
    #[test]
    fn the_pipe_help_lists_exactly_what_the_pipe_road_handles() {
        for command in Slash::CATALOG {
            assert_eq!(
                KEEP_LIST_HELP.contains(command.name()),
                command.handled_in_pipe(),
                "{} 의 도움말 등재와 처리 여부가 어긋난다",
                command.name()
            );
        }
    }

    /// `/plan`, `/new` and the others that need the interactive screen were
    /// answered "not in zo", as a typo is.
    #[test]
    fn a_command_of_the_interactive_screen_is_not_called_missing() {
        let answer = |word: &str| -> String {
            let mut written = Vec::new();
            {
                let mut renderer = super::Renderer::new(&mut written, super::RenderOptions::default());
                let _ = super::unknown_command(&mut renderer, word);
            }
            String::from_utf8_lossy(&written).into_owned()
        };
        for command in Slash::CATALOG.iter().filter(|command| !command.handled_in_pipe()) {
            let said = answer(command.word());
            assert!(said.contains("대화형 화면에서만"), "{said:?}");
        }
        assert!(answer("plann").contains("라는 명령은 없습니다"));
    }

    /// Criterion 9: on the plain screen `/theme` prints the theme a start
    /// would take and the names there are, and `/theme <name>` saves the
    /// theme — one member of the settings file — and says where it shows. A
    /// name no theme has, or one shaped like a path, saves nothing.
    #[test]
    fn plain_front_theme_prints_names_and_saves() {
        let dir = crate::support::temp_dir("plain-front-theme");
        let settings = dir.join("settings.json");
        let initial = "{\n  \"z\": 1\n}\n";
        std::fs::write(&settings, initial).expect("seed settings");
        let answer = |arg: &str, env_theme: Option<&str>| -> String {
            let mut written = Vec::new();
            {
                let mut renderer = super::Renderer::new(&mut written, super::RenderOptions::default());
                super::handle_theme_slash(arg, &settings, env_theme, &mut renderer);
            }
            String::from_utf8_lossy(&written).into_owned()
        };

        let listed = answer("", None);
        assert!(listed.contains("theme terminal"), "the theme in use: {listed:?}");
        for name in &crate::tui::theme::names() {
            let name: &str = name;
            assert!(listed.contains(name), "{name} is not listed: {listed:?}");
        }
        assert_eq!(std::fs::read_to_string(&settings).expect("read"), initial, "listing saves nothing");

        let set = answer("Dracula", None);
        assert!(set.contains("theme → Dracula") && set.contains("대화형 화면에 쓰입니다"), "{set:?}");
        assert_eq!(
            std::fs::read_to_string(&settings).expect("read"),
            "{\n  \"z\": 1,\n  \"theme\": \"dracula\"\n}\n",
            "only the theme member is new"
        );
        assert!(answer("", None).contains("theme dracula"), "the saved theme is the one in use");
        // `ZO_THEME` is read before the setting, and the listing says so.
        let under_env = answer("", Some("nord"));
        assert!(under_env.contains("theme nord") && under_env.contains("ZO_THEME"), "{under_env:?}");

        let saved = std::fs::read_to_string(&settings).expect("read");
        for bad in ["../bad", "a/b", "dracula.json", "no-such-theme"] {
            let refused = answer(bad, None);
            assert!(refused.contains("terminal") && refused.contains("dracula"), "{bad}: {refused:?}");
            assert!(!refused.contains("theme →"), "{bad}: {refused:?}");
            assert_eq!(std::fs::read_to_string(&settings).expect("read"), saved, "{bad} changed the settings");
        }

        // An empty `ZO_THEME` is no choice: the setting stands, and nothing
        // is said of the environment.
        let empty_env = answer("", Some(" "));
        assert!(empty_env.contains("theme dracula") && !empty_env.contains("ZO_THEME"), "{empty_env:?}");

        let cleared = answer("terminal", None);
        assert!(cleared.contains("theme → terminal"), "{cleared:?}");
        assert_eq!(std::fs::read_to_string(&settings).expect("read"), initial, "terminal takes the key out");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/theme <name>` on the plain screen for a theme whose file is in the
    /// themes folder past the cap: why it was not read, in place of the
    /// names there are, and nothing saved. A name no file has is answered
    /// as it was, and the bare `/theme` says the start's warning.
    #[test]
    fn plain_front_theme_says_why_a_theme_past_the_cap_was_not_read() {
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        let test = format!("{module}::plain_front_theme_says_why_a_theme_past_the_cap_was_not_read");
        if !crate::tui::style::in_fresh_run(&test) {
            return;
        }
        let themes = crate::support::temp_dir("plain-front-theme-cap-themes");
        for name in ["alpha.json", "bravo.json", "zz-mine.json"] {
            std::fs::write(themes.join(name), "{}").expect("write a theme file");
        }
        crate::tui::theme_files::read_folder_in_this_run(&themes, 2);
        let dir = crate::support::temp_dir("plain-front-theme-cap");
        let settings = dir.join("settings.json");
        let initial = "{\n  \"theme\": \"zz-mine\"\n}\n";
        std::fs::write(&settings, initial).expect("seed settings");
        let answer = |arg: &str| -> String {
            let mut written = Vec::new();
            {
                let mut renderer = super::Renderer::new(&mut written, super::RenderOptions::default());
                super::handle_theme_slash(arg, &settings, None, &mut renderer);
            }
            String::from_utf8_lossy(&written).into_owned()
        };
        let reason = "theme \"zz-mine\" was not read: it is past the first 2 theme files by name";

        let unread = answer("zz-mine");
        assert!(unread.contains(reason), "{unread:?}");
        assert!(!unread.contains("dracula") && !unread.contains("theme →"), "{unread:?}");
        let unknown = answer("no-such-theme");
        assert!(unknown.contains("라는 테마는 없습니다") && unknown.contains("dracula"), "{unknown:?}");
        assert!(!unknown.contains("was not read"), "{unknown:?}");
        // The setting names the unread theme: the listing says so.
        let listed = answer("");
        assert!(listed.contains("theme terminal"), "{listed:?}");
        assert!(listed.contains(&format!("{reason}; using terminal")), "{listed:?}");
        assert_eq!(std::fs::read_to_string(&settings).expect("read"), initial, "nothing was saved");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&themes);
    }

    #[test]
    fn run_one_turn_renderer_and_invocation_separate_cancel_from_real_failure() {
        use crate::session::stream::{TurnAborted, TurnVerdict};

        let render_note = |note: Option<&str>| -> String {
            let mut buf = Vec::new();
            {
                let mut renderer =
                    super::Renderer::new(&mut buf, super::RenderOptions::default());
                if let Some(text) = note {
                    super::note_error(&mut renderer, text);
                }
            }
            String::from_utf8_lossy(&buf).into_owned()
        };

        let cancel_verdict = TurnVerdict::of(&Err::<runtime::TurnSummary, _>(TurnAborted::UserCancelled));
        assert!(render_note(cancel_verdict.error_note.as_deref()).is_empty());

        let fail_verdict = TurnVerdict::of(&Err::<runtime::TurnSummary, _>(TurnAborted::Failed(
            "loop provider boom".into(),
        )));
        assert!(render_note(fail_verdict.error_note.as_deref()).contains("turn ended: loop provider boom"));

        let mut invocation = crate::automation::Invocation {
            max_turns: Some(2),
            ..Default::default()
        };
        invocation.observe_turn_outcome(Err(&TurnAborted::UserCancelled));
        assert_eq!((invocation.failure.as_deref(), invocation.blocked.as_deref()), (None, None));
        invocation.observe_turn_outcome(Err(&TurnAborted::Failed("loop provider boom".into())));
        assert_eq!(invocation.failure.as_deref(), Some("loop provider boom"));
        assert_eq!(invocation.blocked.as_deref(), Some("loop provider boom"));
    }

    #[test]
    fn finalize_run_rejects_cancelled_single_shot_without_writing_last_message_and_keeps_interactive_open() {
        use runtime::message_stream::{BlockIdGen, RenderBlock};

        let dir = tempfile::tempdir().expect("temp dir");
        let last_path = dir.path().join("last.json");
        let json_opts = super::RenderOptions { json: true, ..super::RenderOptions::default() };
        let ids = BlockIdGen::default();
        let exit_input = |reason, last_turn_cancelled, has_schema, cancel_policy| super::RunExitInput {
            reason,
            invocation_failure: None,
            last_turn_cancelled,
            last_turn_unanswered: None,
            has_schema,
            cancel_policy,
        };
        let run_case = |opts: super::RenderOptions,
                        answer: Option<&str>,
                        path: Option<&std::path::Path>,
                        input: super::RunExitInput| {
            let mut buf = Vec::new();
            let result = {
                let mut renderer = super::Renderer::new(&mut buf, opts);
                if let Some(text) = answer {
                    let _ = renderer.push(RenderBlock::TextDelta { id: ids.next(), text: text.into(), done: true });
                    renderer.finish_turn();
                }
                super::finalize_run(&mut renderer, path, input)
            };
            let events: Vec<Value> = String::from_utf8_lossy(&buf)
                .lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect();
            (result, events)
        };

        // 1. One-shot JSON + schema cancelled after preamble (Interrupted or trailing EOF UserExit).
        for reason in [super::ExitReason::Interrupted, super::ExitReason::UserExit] {
            std::fs::write(&last_path, "prior").expect("seed prior last-message");
            let (result, events) = run_case(
                json_opts.clone(),
                Some("작업 안내"),
                Some(&last_path),
                exit_input(reason, true, true, super::CancelPolicy::FailOnCancel),
            );
            assert_eq!(result.expect_err("cancelled one-shot must fail"), "turn cancelled by user");
            assert_eq!(std::fs::read_to_string(&last_path).expect("read"), "prior");
            assert!(events.iter().any(|event| {
                event["type"] == "result"
                    && event["status"] == "failed"
                    && event["error"] == "turn cancelled by user"
                    && event["output_validated"] == false
            }));
            assert!(!events.iter().any(|event| event["type"] == "result" && event["status"] == "succeeded"));
        }

        // 2. Follow-up recovery turn that succeeds publishes the validated answer.
        let (ok, ok_events) = run_case(
            json_opts.clone(),
            Some(r#"{"count":2}"#),
            Some(&last_path),
            exit_input(super::ExitReason::UserExit, false, true, super::CancelPolicy::FailOnCancel),
        );
        assert_eq!(ok.expect("recovered turn").exit_code, crate::autonomy::limits::HEADLESS_LOOP_EXIT_DONE);
        assert_eq!(std::fs::read_to_string(&last_path).expect("read"), r#"{"count":2}"#);
        assert!(ok_events.iter().any(|event| {
            event["type"] == "result" && event["status"] == "succeeded" && event["output_validated"] == true
        }));

        // 3. Interactive TTY plain REPL exits cleanly after cancelling a turn; headless loop keeps exit 3.
        let (interactive, _) = run_case(
            super::RenderOptions::default(),
            None,
            None,
            exit_input(super::ExitReason::UserExit, true, false, super::CancelPolicy::InteractivePlain),
        );
        assert_eq!(interactive.expect("interactive exit").exit_code, crate::autonomy::limits::HEADLESS_LOOP_EXIT_DONE);

        std::fs::write(&last_path, "prior").expect("reseed");
        let (loop_res, loop_events) = run_case(
            json_opts,
            Some("작업 안내"),
            Some(&last_path),
            exit_input(super::ExitReason::Interrupted, true, false, super::CancelPolicy::HeadlessLoop),
        );
        assert_eq!(loop_res.expect("headless loop exit").exit_code, crate::autonomy::limits::HEADLESS_LOOP_EXIT_INTERRUPTED);
        assert_eq!(std::fs::read_to_string(&last_path).expect("read"), "prior");
        assert!(loop_events.iter().any(|event| event["type"] == "result" && event["status"] == "failed"));
    }

    /// A decline that stood to the end and an answer that never came are told
    /// from an answer by what the turn recorded, not by its words.
    #[test]
    fn a_turn_without_an_answer_is_known_by_its_record() {
        use core_types::session::{ContentBlock, ConversationMessage, DeclineKind};
        let ended_on = |decline, unanswered_attempts| {
            let mut message = ConversationMessage::assistant(vec![ContentBlock::Text { text: "a sentence".into() }]);
            message.decline = decline;
            let assistant_messages = vec![message];
            let summary = crate::session::stream::tests::test_summary(0);
            super::unanswered(&runtime::TurnSummary { assistant_messages, unanswered_attempts, ..summary })
        };
        let sentence = Some("a sentence".to_string());
        assert_eq!(ended_on(None, None), None, "an answer");
        assert_eq!(ended_on(None, Some(6)), sentence);
        assert_eq!(ended_on(Some(DeclineKind::Surfaced), None), sentence);
        assert_eq!(ended_on(Some(DeclineKind::Standing), None), sentence);
    }

    #[test]
    fn exit_after_turn_updates_cancelled_state_and_maps_exit_reason() {
        let completion = |exit, cancelled| super::TurnCompletion {
            exit,
            outcome: super::TurnOutcome {
                cancelled,
                ..Default::default()
            },
            stale_prompt: None,
        };
        let mut last_cancelled = false;
        assert_eq!(
            super::exit_after_turn(&completion(super::TurnExit::Continue, true), &mut last_cancelled),
            None
        );
        assert!(last_cancelled);

        assert_eq!(
            super::exit_after_turn(&completion(super::TurnExit::Continue, false), &mut last_cancelled),
            None
        );
        assert!(!last_cancelled);

        assert_eq!(
            super::exit_after_turn(&completion(super::TurnExit::ExitAfter, true), &mut last_cancelled),
            Some(super::ExitReason::Interrupted)
        );
        assert!(last_cancelled);

        assert_eq!(
            super::exit_after_turn(&completion(super::TurnExit::ExitAfter, false), &mut last_cancelled),
            Some(super::ExitReason::UserExit)
        );
        assert!(!last_cancelled);
    }

    #[test]
    fn paste_mode_guard_restores_once_on_exit_and_is_noop_when_disabled() {
        let mut out = Vec::new();
        let mut enabled = super::PasteModeGuard { enabled: true };
        enabled.exit_to(&mut out);
        enabled.exit_to(&mut out);
        assert_eq!(out, super::PASTE_MODE_OFF.as_bytes());

        let mut json_out = Vec::new();
        let mut disabled = super::PasteModeGuard { enabled: false };
        disabled.exit_to(&mut json_out);
        assert!(json_out.is_empty());
    }

    /// A caller that has the file open keeps the whole old answer: the new one
    /// takes the name, never the bytes underneath a reader.
    #[cfg(unix)]
    #[test]
    fn the_last_message_replaces_the_file_whole() {
        use std::io::Read as _;

        let folder = tempfile::tempdir().expect("temp dir");
        let path = folder.path().join("answer.txt");
        std::fs::write(&path, "the old answer").expect("old answer");
        let mut reader = std::fs::File::open(&path).expect("open the old answer");
        super::write_last_message(Some(&path), "new");
        let mut read = String::new();
        reader.read_to_string(&mut read).expect("read");
        assert_eq!(read, "the old answer");
        assert_eq!(std::fs::read_to_string(&path).expect("new answer"), "new");
    }

    #[test]
    fn handle_turn_submission_keeps_reading_for_pending_prompt_answers() {
        use runtime::message_stream::{
            BlockId, PermissionChoice, PermissionDecision, PermissionPrompt, QuestionOption,
            ToolCallId, UserQuestionPrompt,
        };
        use tokio::sync::oneshot;

        let mut out = Vec::new();
        let mut renderer = super::Renderer::new(&mut out, super::RenderOptions::default());
        let mut pending_id = None;

        let (answer_tx, mut answer_rx) = oneshot::channel();
        let mut pending = Some(super::PendingPrompt::Question(UserQuestionPrompt {
            id: BlockId(1),
            question: "Which command?".to_string(),
            header: None,
            options: vec![QuestionOption {
                label: "status".to_string(),
                description: None,
                preview: None,
            }],
            multi_select: false,
            step: None,
            moves: None,
            responder: answer_tx,
        }));
        let (gate, mut continue_rx) = super::ContinueReading::pair();
        assert!(!super::handle_turn_submission(
            "/exit".to_string(),
            Some(gate),
            &mut pending,
            &mut pending_id,
            &mut renderer,
            |_| unreachable!("question answer must not steer"),
        ));
        assert!(pending.is_none());
        assert_eq!(answer_rx.try_recv(), Ok(vec!["/exit".to_string()]));
        assert_eq!(continue_rx.try_recv(), Ok(()));

        let (perm_tx, mut perm_rx) = oneshot::channel();
        let mut pending = Some(super::PendingPrompt::Permission(PermissionPrompt {
            id: BlockId(2),
            tool_call_id: ToolCallId(String::new()),
            file_target: None,
            tool_name: "Bash".to_string(),
            reasoning: "ls".to_string(),
            audit_hint: None,
            risk_level: None,
            choices: vec![
                PermissionChoice {
                    key: 'y',
                    label: "allow once".to_string(),
                    decision: PermissionDecision::AllowOnce,
                },
                PermissionChoice {
                    key: 'n',
                    label: "deny".to_string(),
                    decision: PermissionDecision::Deny,
                },
            ],
            person_only: false,
            question: None,
            responder: perm_tx,
        }));
        let (gate, mut continue_rx) = super::ContinueReading::pair();
        assert!(!super::handle_turn_submission(
            "/exit".to_string(),
            Some(gate),
            &mut pending,
            &mut pending_id,
            &mut renderer,
            |_| unreachable!("permission answer must not steer"),
        ));
        assert!(pending.is_some());
        assert_eq!(perm_rx.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        assert_eq!(continue_rx.try_recv(), Ok(()));
    }

    #[test]
    fn handle_turn_submission_only_stops_for_bare_exit_without_pending_prompt() {
        use tokio::sync::oneshot;

        let mut out = Vec::new();
        let mut renderer = super::Renderer::new(&mut out, super::RenderOptions::default());
        let mut pending = None;
        let mut pending_id = None;

        let (gate, mut continue_rx) = super::ContinueReading::pair();
        assert!(!super::handle_turn_submission(
            "/exit foo".to_string(),
            Some(gate),
            &mut pending,
            &mut pending_id,
            &mut renderer,
            |_| unreachable!("ignored slash command must not steer"),
        ));
        assert_eq!(continue_rx.try_recv(), Ok(()));

        for command in ["/exit", "  /quit  "] {
            let (gate, mut continue_rx) = super::ContinueReading::pair();
            assert!(super::handle_turn_submission(
                command.to_string(),
                Some(gate),
                &mut pending,
                &mut pending_id,
                &mut renderer,
                |_| unreachable!("bare exit must not steer"),
            ));
            assert_eq!(
                continue_rx.try_recv(),
                Err(oneshot::error::TryRecvError::Closed)
            );
        }

        let mut steered = Vec::new();
        for text in ["//exit", "/var/log/app.log why"] {
            assert!(!super::handle_turn_submission(
                text.to_string(),
                None,
                &mut pending,
                &mut pending_id,
                &mut renderer,
                |text| {
                    steered.push(text);
                    true
                },
            ));
        }
        assert_eq!(steered, ["//exit", "/var/log/app.log why"]);
    }

    #[tokio::test]
    async fn idle_select_handles_ready_ctrl_c_before_ready_input_and_preserves_prompt() {
        let (input_tx, mut input_rx) = mpsc::channel(4);
        input_tx
            .send(super::InputEvent::submit("next question".to_string()))
            .await
            .expect("queue follow-up prompt");

        assert!(matches!(
            super::next_idle_event(std::future::ready(()), &mut input_rx, true, Some(0), None)
                .await,
            super::IdleEvent::Interrupt
        ));

        match super::next_idle_event(std::future::pending(), &mut input_rx, true, None, None).await
        {
            super::IdleEvent::Input(Some(super::InputEvent::Submit {
                text,
                continue_reading,
            })) => {
                assert_eq!(text, "next question");
                assert!(continue_reading.is_none());
            }
            _ => panic!("expected queued follow-up prompt after handling idle Ctrl-C"),
        }
    }

    #[tokio::test]
    async fn disabled_ctrl_c_stays_pending_without_repoll_or_busy_loop() {
        let mut ctrl_c = super::CtrlC::disabled();
        let (input_tx, mut input_rx) = mpsc::channel(4);
        input_tx
            .send(super::InputEvent::submit("first".to_string()))
            .await
            .expect("queue first");
        input_tx
            .send(super::InputEvent::submit("second".to_string()))
            .await
            .expect("queue second");

        for expected in ["first", "second"] {
            match super::next_idle_event(ctrl_c.wait(), &mut input_rx, true, None, None).await {
                super::IdleEvent::Input(Some(super::InputEvent::Submit { text, .. })) => {
                    assert_eq!(text, expected);
                }
                _ => panic!("disabled CtrlC must not fire ahead of ready input"),
            }
        }
    }

    fn test_permission_prompt(
        person_only: bool,
    ) -> (
        super::PendingPrompt,
        tokio::sync::oneshot::Receiver<runtime::message_stream::PermissionDecision>,
    ) {
        use runtime::message_stream::{
            BlockId, PermissionChoice, PermissionDecision, PermissionPrompt, ToolCallId,
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let prompt = super::PendingPrompt::Permission(PermissionPrompt {
            id: BlockId(10),
            tool_call_id: ToolCallId(String::new()),
            file_target: None,
            tool_name: "bash".to_string(),
            reasoning: "touch file".to_string(),
            audit_hint: None,
            risk_level: None,
            choices: vec![
                PermissionChoice {
                    key: 'y',
                    label: "allow always".to_string(),
                    decision: PermissionDecision::AllowAlways,
                },
                PermissionChoice {
                    key: 'o',
                    label: "allow once".to_string(),
                    decision: PermissionDecision::AllowOnce,
                },
                PermissionChoice {
                    key: 'n',
                    label: "deny".to_string(),
                    decision: PermissionDecision::Deny,
                },
            ],
            person_only,
            question: None,
            responder: tx,
        });
        (prompt, rx)
    }

    fn test_question_prompt(
    ) -> (super::PendingPrompt, tokio::sync::oneshot::Receiver<Vec<String>>) {
        use runtime::message_stream::{BlockId, QuestionOption, UserQuestionPrompt};
        let (tx, rx) = tokio::sync::oneshot::channel();
        let prompt = super::PendingPrompt::Question(UserQuestionPrompt {
            id: BlockId(11),
            question: "Continue?".to_string(),
            header: None,
            options: vec![QuestionOption {
                label: "yes".to_string(),
                description: None,
                preview: None,
            }],
            multi_select: false,
            step: None,
            moves: None,
            responder: tx,
        });
        (prompt, rx)
    }

    #[test]
    fn closed_tty_after_mid_turn_exit_dismisses_late_question_and_denies_allow_once() {
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let opts = super::RenderOptions {
            color: false,
            ..super::RenderOptions::default()
        };
        let mut tty_buf = Vec::new();
        {
            let mut renderer = super::Renderer::new(&mut tty_buf, opts);
            let mut pending = None;
            let mut pending_id = None;
            let (gate, mut continue_rx) = super::ContinueReading::pair();
            assert!(super::handle_turn_submission(
                "/exit".to_string(),
                Some(gate),
                &mut pending,
                &mut pending_id,
                &mut renderer,
                |_| unreachable!("bare /exit must not steer"),
            ));
            assert_eq!(continue_rx.try_recv(), Err(TryRecvError::Closed));

            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            let (parked, parked_id) = super::settle_or_park_prompt(
                perm_prompt,
                Some(1),
                false,
                false,
                core_types::PermissionMode::WorkspaceWrite,
                &mut renderer,
            );
            assert!(parked.is_none() && parked_id.is_none());
            assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));

            let (question_prompt, mut question_rx) = test_question_prompt();
            let (parked, parked_id) = super::settle_or_park_prompt(
                question_prompt,
                Some(2),
                false,
                false,
                core_types::PermissionMode::WorkspaceWrite,
                &mut renderer,
            );
            assert!(parked.is_none() && parked_id.is_none());
            assert_eq!(question_rx.try_recv(), Err(TryRecvError::Closed));
        }
        let tty_notes = String::from_utf8_lossy(&tty_buf);
        let denied_note = format!(
            "input closed: {} denied",
            core_types::tool_names::CoreTool::Bash.wire()
        );
        assert!(tty_notes.contains(&denied_note), "{tty_notes}");
        assert!(!tty_notes.contains("approved once"), "{tty_notes}");
        assert!(
            tty_notes.contains("input closed: question dismissed"),
            "{tty_notes}"
        );
    }

    #[test]
    fn settle_or_park_prompt_keeps_open_tty_and_pipe_policies() {
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let opts = super::RenderOptions {
            color: false,
            ..super::RenderOptions::default()
        };
        let mut open_buf = Vec::new();
        {
            let mut renderer = super::Renderer::new(&mut open_buf, opts.clone());
            let (open_perm, mut open_perm_rx) = test_permission_prompt(true);
            let (parked, parked_id) = super::settle_or_park_prompt(
                open_perm,
                Some(3),
                false,
                true,
                core_types::PermissionMode::WorkspaceWrite,
                &mut renderer,
            );
            assert!(parked.is_some() && parked_id == Some(3));
            assert_eq!(open_perm_rx.try_recv(), Err(TryRecvError::Empty));
            drop(parked);

            let (open_question, mut open_question_rx) = test_question_prompt();
            let (parked, parked_id) = super::settle_or_park_prompt(
                open_question,
                Some(4),
                false,
                true,
                core_types::PermissionMode::WorkspaceWrite,
                &mut renderer,
            );
            assert!(parked.is_some() && parked_id == Some(4));
            assert_eq!(open_question_rx.try_recv(), Err(TryRecvError::Empty));
            drop(parked);
        }

        let mut pipe_buf = Vec::new();
        {
            let mut renderer = super::Renderer::new(&mut pipe_buf, opts);
            let (pipe_perm, mut pipe_perm_rx) = test_permission_prompt(false);
            let (parked, parked_id) = super::settle_or_park_prompt(
                pipe_perm,
                Some(5),
                true,
                false,
                core_types::PermissionMode::WorkspaceWrite,
                &mut renderer,
            );
            assert!(parked.is_none() && parked_id.is_none());
            assert_eq!(pipe_perm_rx.try_recv(), Ok(PermissionDecision::AllowOnce));

            let (pipe_question, mut pipe_question_rx) = test_question_prompt();
            let (parked, parked_id) = super::settle_or_park_prompt(
                pipe_question,
                Some(6),
                true,
                false,
                core_types::PermissionMode::WorkspaceWrite,
                &mut renderer,
            );
            assert!(parked.is_none() && parked_id.is_none());
            assert_eq!(pipe_question_rx.try_recv(), Err(TryRecvError::Closed));
        }
        let pipe_notes = String::from_utf8_lossy(&pipe_buf);
        assert!(pipe_notes.contains("approved once"), "{pipe_notes}");
        assert!(
            pipe_notes.contains("unattended: a question had nobody to answer it"),
            "{pipe_notes}"
        );
    }

    #[derive(Default)]
    struct RecordingTurnHooks {
        next_prompt_id: u64,
        steered: Vec<String>,
        retired: Vec<(u64, super::ResolvedBy)>,
        cancelled: bool,
    }

    impl super::TurnLoopHooks for RecordingTurnHooks {
        fn observe_block(&mut self, _block: &runtime::message_stream::RenderBlock) {}

        fn publish_block(&mut self, block: &runtime::message_stream::RenderBlock) -> Option<u64> {
            if matches!(
                block,
                runtime::message_stream::RenderBlock::PermissionPrompt(_)
                    | runtime::message_stream::RenderBlock::UserQuestionPrompt(_)
            ) {
                self.next_prompt_id += 1;
                Some(self.next_prompt_id)
            } else {
                None
            }
        }

        fn retire_prompt(&mut self, prompt_id: Option<u64>, by: super::ResolvedBy) {
            if let Some(id) = prompt_id {
                self.retired.push((id, by));
            }
        }

        fn steer(&mut self, text: String) -> bool {
            self.steered.push(text);
            true
        }

        fn cancel_turn(&mut self) {
            self.cancelled = true;
        }
    }

    fn prompt_to_block(prompt: super::PendingPrompt) -> runtime::message_stream::RenderBlock {
        match prompt {
            super::PendingPrompt::Permission(inner) => {
                runtime::message_stream::RenderBlock::PermissionPrompt(inner)
            }
            super::PendingPrompt::Question(inner) => {
                runtime::message_stream::RenderBlock::UserQuestionPrompt(inner)
            }
        }
    }

    async fn step_ready_block<W: std::io::Write>(
        block_rx: &mut mpsc::Receiver<runtime::message_stream::RenderBlock>,
        input_rx: &mut mpsc::Receiver<super::InputEvent>,
        state: &mut super::TurnLoopState,
        policy: super::TurnPromptPolicy,
        renderer: &mut super::Renderer<W>,
        hooks: &mut RecordingTurnHooks,
    ) {
        let mut turn = std::future::pending::<()>();
        match super::next_turn_event(
            &mut turn,
            std::future::pending(),
            block_rx,
            input_rx,
            None,
            state,
        )
        .await
        {
            super::TurnEvent::Block(block) => {
                assert!(super::handle_turn_block(
                    block,
                    input_rx,
                    state,
                    policy,
                    renderer,
                    hooks,
                )
                .is_none());
            }
            _ => panic!("expected ready block event"),
        }
    }

    async fn step_ready_input<W: std::io::Write>(
        block_rx: &mut mpsc::Receiver<runtime::message_stream::RenderBlock>,
        input_rx: &mut mpsc::Receiver<super::InputEvent>,
        state: &mut super::TurnLoopState,
        policy: super::TurnPromptPolicy,
        renderer: &mut super::Renderer<W>,
        hooks: &mut RecordingTurnHooks,
    ) {
        let mut turn = std::future::pending::<()>();
        match super::next_turn_event(
            &mut turn,
            std::future::pending(),
            block_rx,
            input_rx,
            None,
            state,
        )
        .await
        {
            super::TurnEvent::Input(event) => {
                super::handle_turn_input_event(event, state, policy, renderer, hooks);
            }
            _ => panic!("expected ready input event"),
        }
    }

    #[tokio::test]
    async fn turn_loop_drains_ready_exit_before_ready_permission_prompt() {
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = super::TurnPromptPolicy {
            unattended: false,
            autonomous: false,
            permission_mode: core_types::PermissionMode::WorkspaceWrite,
        };
        let mut out = Vec::new();
        let mut renderer = super::Renderer::new(
            &mut out,
            super::RenderOptions {
                color: false,
                ..super::RenderOptions::default()
            },
        );
        let (block_tx, mut block_rx) = mpsc::channel(4);
        let (input_tx, mut input_rx) = mpsc::channel(4);
        let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
        let (gate, mut continue_rx) = super::ContinueReading::pair();
        block_tx
            .send(prompt_to_block(perm_prompt))
            .await
            .expect("queue permission prompt");
        input_tx
            .send(super::InputEvent::Submit {
                text: "/exit".to_string(),
                continue_reading: Some(gate),
            })
            .await
            .expect("queue /exit");

        let mut state = super::TurnLoopState::new();
        let mut hooks = RecordingTurnHooks::default();
        step_ready_block(
            &mut block_rx,
            &mut input_rx,
            &mut state,
            policy,
            &mut renderer,
            &mut hooks,
        )
        .await;
        assert!(state.exit_after);
        assert!(!state.input_open);
        assert!(state.pending.is_none() && state.pending_id.is_none());
        assert_eq!(continue_rx.try_recv(), Err(TryRecvError::Closed));
        assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
        assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Dismissed)]);
        assert!(hooks.steered.is_empty());
        assert!(!hooks.cancelled);
    }

    #[tokio::test]
    async fn turn_loop_drains_ready_exit_and_eof_before_ready_question_and_permission() {
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = super::TurnPromptPolicy {
            unattended: false,
            autonomous: false,
            permission_mode: core_types::PermissionMode::WorkspaceWrite,
        };
        let opts = super::RenderOptions {
            color: false,
            ..super::RenderOptions::default()
        };

        let mut question_buf = Vec::new();
        {
            let mut renderer = super::Renderer::new(&mut question_buf, opts.clone());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let (question_prompt, mut question_rx) = test_question_prompt();
            let (gate, mut continue_rx) = super::ContinueReading::pair();
            block_tx
                .send(prompt_to_block(question_prompt))
                .await
                .expect("queue question prompt");
            input_tx
                .send(super::InputEvent::Submit {
                    text: "/exit".to_string(),
                    continue_reading: Some(gate),
                })
                .await
                .expect("queue /exit");

            let mut state = super::TurnLoopState::new();
            let mut hooks = RecordingTurnHooks::default();
            step_ready_block(
                &mut block_rx,
                &mut input_rx,
                &mut state,
                policy,
                &mut renderer,
                &mut hooks,
            )
            .await;
            assert!(state.exit_after && !state.input_open);
            assert!(state.pending.is_none() && state.pending_id.is_none());
            assert_eq!(continue_rx.try_recv(), Err(TryRecvError::Closed));
            assert_eq!(question_rx.try_recv(), Err(TryRecvError::Closed));
            assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Dismissed)]);
        }

        let mut eof_buf = Vec::new();
        {
            let mut renderer = super::Renderer::new(&mut eof_buf, opts);
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            block_tx
                .send(prompt_to_block(perm_prompt))
                .await
                .expect("queue permission prompt");
            input_tx
                .send(super::InputEvent::Eof)
                .await
                .expect("queue EOF");

            let mut state = super::TurnLoopState::new();
            let mut hooks = RecordingTurnHooks::default();
            step_ready_block(
                &mut block_rx,
                &mut input_rx,
                &mut state,
                policy,
                &mut renderer,
                &mut hooks,
            )
            .await;
            assert!(state.exit_after && !state.input_open);
            assert!(state.pending.is_none());
            assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
            assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Dismissed)]);
        }
    }

    #[tokio::test]
    async fn turn_loop_keeps_exit_as_question_answer_when_modal_opened_first() {
        let policy = super::TurnPromptPolicy {
            unattended: false,
            autonomous: false,
            permission_mode: core_types::PermissionMode::WorkspaceWrite,
        };
        let mut out = Vec::new();
        let mut renderer = super::Renderer::new(
            &mut out,
            super::RenderOptions {
                color: false,
                ..super::RenderOptions::default()
            },
        );
        let (block_tx, mut block_rx) = mpsc::channel(4);
        let (input_tx, mut input_rx) = mpsc::channel(4);
        let (question_prompt, mut question_rx) = test_question_prompt();
        block_tx
            .send(prompt_to_block(question_prompt))
            .await
            .expect("queue question prompt");

        let mut state = super::TurnLoopState::new();
        let mut hooks = RecordingTurnHooks::default();
        step_ready_block(
            &mut block_rx,
            &mut input_rx,
            &mut state,
            policy,
            &mut renderer,
            &mut hooks,
        )
        .await;
        assert!(state.pending.is_some());
        assert_eq!(state.pending_id, Some(1));
        assert!(hooks.retired.is_empty());

        let (gate, mut continue_rx) = super::ContinueReading::pair();
        input_tx
            .send(super::InputEvent::Submit {
                text: "/exit".to_string(),
                continue_reading: Some(gate),
            })
            .await
            .expect("queue /exit answer");
        step_ready_input(
            &mut block_rx,
            &mut input_rx,
            &mut state,
            policy,
            &mut renderer,
            &mut hooks,
        )
        .await;
        assert!(!state.exit_after && state.input_open);
        assert!(state.pending.is_none() && state.pending_id.is_none());
        assert_eq!(question_rx.try_recv(), Ok(vec!["/exit".to_string()]));
        assert_eq!(continue_rx.try_recv(), Ok(()));
        assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Pane)]);
    }

    #[tokio::test]
    async fn turn_loop_steers_stale_input_before_new_approval_without_starving_screen() {
        use runtime::message_stream::{BlockId, PermissionDecision, RenderBlock};
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = super::TurnPromptPolicy {
            unattended: false,
            autonomous: false,
            permission_mode: core_types::PermissionMode::WorkspaceWrite,
        };
        let mut out = Vec::new();
        let mut renderer = super::Renderer::new(
            &mut out,
            super::RenderOptions {
                color: false,
                ..super::RenderOptions::default()
            },
        );
        let (block_tx, mut block_rx) = mpsc::channel(4);
        let (input_tx, mut input_rx) = mpsc::channel(4);
        block_tx
            .send(RenderBlock::TextDelta {
                id: BlockId(1),
                text: "streamed".to_string(),
                done: false,
            })
            .await
            .expect("queue text delta");
        input_tx
            .send(super::InputEvent::submit("o".to_string()))
            .await
            .expect("queue earlier ordinary line");

        let mut state = super::TurnLoopState::new();
        let mut hooks = RecordingTurnHooks::default();
        step_ready_block(
            &mut block_rx,
            &mut input_rx,
            &mut state,
            policy,
            &mut renderer,
            &mut hooks,
        )
        .await;
        assert!(hooks.steered.is_empty());

        let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
        block_tx
            .send(prompt_to_block(perm_prompt))
            .await
            .expect("queue permission prompt");
        step_ready_block(
            &mut block_rx,
            &mut input_rx,
            &mut state,
            policy,
            &mut renderer,
            &mut hooks,
        )
        .await;
        assert_eq!(hooks.steered, vec!["o".to_string()]);
        assert!(state.pending.is_some());
        assert_eq!(perm_rx.try_recv(), Err(TryRecvError::Empty));
        assert!(hooks.retired.is_empty());

        input_tx
            .send(super::InputEvent::submit("n".to_string()))
            .await
            .expect("queue explicit deny");
        step_ready_input(
            &mut block_rx,
            &mut input_rx,
            &mut state,
            policy,
            &mut renderer,
            &mut hooks,
        )
        .await;
        assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
        assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Pane)]);
    }

    fn pipe_prompt_policy() -> super::TurnPromptPolicy {
        super::TurnPromptPolicy {
            unattended: true,
            autonomous: false,
            permission_mode: core_types::PermissionMode::WorkspaceWrite,
        }
    }

    fn plain_test_options() -> super::RenderOptions {
        super::RenderOptions {
            color: false,
            ..super::RenderOptions::default()
        }
    }

    #[tokio::test]
    async fn turn_loop_preserves_completion_ctrl_c_priority_and_unattended_pipe_policy() {
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let (block_tx, mut block_rx) = mpsc::channel(4);
        let (input_tx, mut input_rx) = mpsc::channel(4);
        let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
        let (gate, mut continue_rx) = super::ContinueReading::pair();
        block_tx
            .send(prompt_to_block(perm_prompt))
            .await
            .expect("queue permission prompt");
        input_tx
            .send(super::InputEvent::Submit {
                text: "/exit".to_string(),
                continue_reading: Some(gate),
            })
            .await
            .expect("queue /exit");

        let mut state = super::TurnLoopState::new();
        let mut ready_turn = std::future::ready(7_u8);
        assert!(matches!(
            super::next_turn_event(
                &mut ready_turn,
                std::future::ready(()),
                &mut block_rx,
                &mut input_rx,
                None,
                &state,
            )
            .await,
            super::TurnEvent::TurnDone(value) if *value == 7
        ));

        let mut pending_turn = std::future::pending::<()>();
        assert!(matches!(
            super::next_turn_event(
                &mut pending_turn,
                std::future::ready(()),
                &mut block_rx,
                &mut input_rx,
                None,
                &state,
            )
            .await,
            super::TurnEvent::Interrupt
        ));

        let policy = pipe_prompt_policy();
        let mut out = Vec::new();
        let mut renderer = super::Renderer::new(&mut out, plain_test_options());
        let mut hooks = RecordingTurnHooks::default();
        // On a pipe, simultaneous `Block` + `/exit` parks the prompt first
        // (matching `f532221ac` select priority); `/exit` is not a permission
        // key so reading continues and the trailing EOF settles unattended.
        step_ready_block(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
        assert!(state.pending.is_some() && state.input_open && !state.exit_after);
        assert_eq!(perm_rx.try_recv(), Err(TryRecvError::Empty));
        step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
        assert!(state.pending.is_some() && state.input_open && !state.exit_after);
        assert_eq!(continue_rx.try_recv(), Ok(()));
        input_tx.send(super::InputEvent::Eof).await.expect("queue trailing EOF");
        step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
        assert!(state.exit_after && !state.input_open && state.pending.is_none());
        assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::AllowOnce));
        assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Pane)]);

        // An explicit exit preceding a prompt is not unattended EOF.
        let (late_block_tx, mut late_block_rx) = mpsc::channel(4);
        let (early_input_tx, mut early_input_rx) = mpsc::channel(4);
        let (early_gate, mut early_continue_rx) = super::ContinueReading::pair();
        early_input_tx
            .send(super::InputEvent::Submit {
                text: "/exit".to_string(),
                continue_reading: Some(early_gate),
            })
            .await
            .expect("queue early /exit");
        let mut early_out = Vec::new();
        let mut early_renderer = super::Renderer::new(&mut early_out, plain_test_options());
        let mut early_state = super::TurnLoopState::new();
        let mut early_hooks = RecordingTurnHooks::default();
        step_ready_input(&mut late_block_rx, &mut early_input_rx, &mut early_state, policy, &mut early_renderer, &mut early_hooks).await;
        assert!(early_state.exit_after && !early_state.input_open);
        assert_eq!(early_continue_rx.try_recv(), Err(TryRecvError::Closed));
        let (late_perm, mut late_perm_rx) = test_permission_prompt(false);
        late_block_tx.send(prompt_to_block(late_perm)).await.expect("queue late permission");
        step_ready_block(&mut late_block_rx, &mut early_input_rx, &mut early_state, policy, &mut early_renderer, &mut early_hooks).await;
        assert!(early_state.pending.is_none());
        assert_eq!(late_perm_rx.try_recv(), Ok(PermissionDecision::Deny));
        assert_eq!(early_hooks.retired, vec![(1, super::ResolvedBy::Dismissed)]);
    }

    #[tokio::test]
    async fn turn_loop_pipe_ready_deny_with_and_without_eof_denies_without_steering() {
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = pipe_prompt_policy();

        let mut eof_out = Vec::new();
        {
            let mut renderer = super::Renderer::new(&mut eof_out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            block_tx
                .send(prompt_to_block(perm_prompt))
                .await
                .expect("queue permission prompt");
            input_tx
                .send(super::InputEvent::submit("n".to_string()))
                .await
                .expect("queue piped deny");
            input_tx
                .send(super::InputEvent::Eof)
                .await
                .expect("queue piped EOF");

            let mut state = super::TurnLoopState::new();
            let mut hooks = RecordingTurnHooks::default();
            step_ready_block(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert!(state.pending.is_some() && state.pending_id == Some(1));
            assert_eq!(perm_rx.try_recv(), Err(TryRecvError::Empty));
            assert!(hooks.steered.is_empty() && hooks.retired.is_empty());

            step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
            assert!(state.pending.is_none() && state.pending_id.is_none());
            assert!(state.input_open && !state.exit_after);
            assert!(hooks.steered.is_empty());
            assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Pane)]);

            step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert!(state.exit_after && !state.input_open);
            assert!(state.pending.is_none() && state.pending_id.is_none());
            assert!(hooks.steered.is_empty());
            assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Pane)]);
        }
        let eof_notes = String::from_utf8_lossy(&eof_out);
        assert!(!eof_notes.contains("approved once"), "{eof_notes}");

        let mut open_out = Vec::new();
        {
            let mut renderer = super::Renderer::new(&mut open_out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            block_tx
                .send(prompt_to_block(perm_prompt))
                .await
                .expect("queue permission prompt");
            input_tx
                .send(super::InputEvent::submit("n".to_string()))
                .await
                .expect("queue piped deny without EOF");

            let mut state = super::TurnLoopState::new();
            let mut hooks = RecordingTurnHooks::default();
            step_ready_block(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert!(state.pending.is_some() && state.pending_id == Some(1));
            assert_eq!(perm_rx.try_recv(), Err(TryRecvError::Empty));
            assert!(hooks.steered.is_empty());

            step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
            assert!(state.pending.is_none() && state.pending_id.is_none());
            assert!(state.input_open && !state.exit_after);
            assert!(hooks.steered.is_empty());
            assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Pane)]);
            drop(input_tx);
        }
        let open_notes = String::from_utf8_lossy(&open_out);
        assert!(!open_notes.contains("approved once"), "{open_notes}");
    }

    #[tokio::test]
    async fn turn_loop_pipe_ready_positive_answer_contrasts_with_eof_only_unattended() {
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = pipe_prompt_policy();

        let mut explicit_out = Vec::new();
        {
            let mut renderer = super::Renderer::new(&mut explicit_out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            block_tx
                .send(prompt_to_block(perm_prompt))
                .await
                .expect("queue permission prompt");
            input_tx
                .send(super::InputEvent::submit("y".to_string()))
                .await
                .expect("queue explicit positive answer");
            input_tx
                .send(super::InputEvent::Eof)
                .await
                .expect("queue trailing EOF");

            let mut state = super::TurnLoopState::new();
            let mut hooks = RecordingTurnHooks::default();
            step_ready_block(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert!(state.pending.is_some() && state.pending_id == Some(1));
            assert!(hooks.steered.is_empty());

            step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::AllowAlways));
            assert!(state.pending.is_none() && state.pending_id.is_none());
            assert!(hooks.steered.is_empty());
            assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Pane)]);

            step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert!(state.exit_after && !state.input_open);
            assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Pane)]);
        }
        let explicit_notes = String::from_utf8_lossy(&explicit_out);
        assert!(!explicit_notes.contains("unattended:"), "{explicit_notes}");

        let mut eof_only_out = Vec::new();
        {
            let mut renderer = super::Renderer::new(&mut eof_only_out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            block_tx
                .send(prompt_to_block(perm_prompt))
                .await
                .expect("queue permission prompt");
            input_tx
                .send(super::InputEvent::Eof)
                .await
                .expect("queue EOF-only input");

            let mut state = super::TurnLoopState::new();
            let mut hooks = RecordingTurnHooks::default();
            step_ready_block(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert!(state.pending.is_some() && state.pending_id == Some(1));
            assert_eq!(perm_rx.try_recv(), Err(TryRecvError::Empty));

            step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert!(state.exit_after && !state.input_open);
            assert!(state.pending.is_none() && state.pending_id.is_none());
            assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::AllowOnce));
            assert!(hooks.steered.is_empty());
            assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Pane)]);
        }
        let eof_only_notes = String::from_utf8_lossy(&eof_only_out);
        assert!(eof_only_notes.contains("unattended:"), "{eof_only_notes}");
        assert!(eof_only_notes.contains("approved once"), "{eof_only_notes}");
    }

    #[tokio::test]
    async fn turn_loop_pipe_ready_question_receives_ordinary_and_exit_answers() {
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = pipe_prompt_policy();

        let mut answer_out = Vec::new();
        {
            let mut renderer = super::Renderer::new(&mut answer_out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let (question_prompt, mut question_rx) = test_question_prompt();
            block_tx
                .send(prompt_to_block(question_prompt))
                .await
                .expect("queue question prompt");
            input_tx
                .send(super::InputEvent::submit("custom answer".to_string()))
                .await
                .expect("queue piped question answer");
            input_tx
                .send(super::InputEvent::Eof)
                .await
                .expect("queue piped EOF");

            let mut state = super::TurnLoopState::new();
            let mut hooks = RecordingTurnHooks::default();
            step_ready_block(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert!(state.pending.is_some() && state.pending_id == Some(1));
            assert_eq!(question_rx.try_recv(), Err(TryRecvError::Empty));
            assert!(hooks.steered.is_empty());

            step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert_eq!(question_rx.try_recv(), Ok(vec!["custom answer".to_string()]));
            assert!(state.pending.is_none() && state.pending_id.is_none());
            assert!(hooks.steered.is_empty());
            assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Pane)]);

            step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert!(state.exit_after && !state.input_open);
            assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Pane)]);
        }
        let answer_notes = String::from_utf8_lossy(&answer_out);
        assert!(
            !answer_notes.contains("unattended: a question had nobody to answer it"),
            "{answer_notes}"
        );

        let mut exit_answer_out = Vec::new();
        {
            let mut renderer = super::Renderer::new(&mut exit_answer_out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let (question_prompt, mut question_rx) = test_question_prompt();
            let (gate, mut continue_rx) = super::ContinueReading::pair();
            block_tx
                .send(prompt_to_block(question_prompt))
                .await
                .expect("queue question prompt");
            input_tx
                .send(super::InputEvent::Submit {
                    text: "/exit".to_string(),
                    continue_reading: Some(gate),
                })
                .await
                .expect("queue /exit answer");

            let mut state = super::TurnLoopState::new();
            let mut hooks = RecordingTurnHooks::default();
            step_ready_block(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert!(state.pending.is_some() && state.pending_id == Some(1));
            assert_eq!(question_rx.try_recv(), Err(TryRecvError::Empty));

            step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert_eq!(question_rx.try_recv(), Ok(vec!["/exit".to_string()]));
            assert_eq!(continue_rx.try_recv(), Ok(()));
            assert!(!state.exit_after && state.input_open);
            assert!(state.pending.is_none() && state.pending_id.is_none());
            assert!(hooks.steered.is_empty());
            assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Pane)]);
        }
        let exit_answer_notes = String::from_utf8_lossy(&exit_answer_out);
        assert!(!exit_answer_notes.contains("unattended:"), "{exit_answer_notes}");
    }

    const PLAIN_CLOSING_TOKEN: &str = "plain-closing-test-token";

    fn interactive_tty_policy() -> super::TurnPromptPolicy {
        super::TurnPromptPolicy {
            unattended: false,
            autonomous: false,
            permission_mode: core_types::PermissionMode::WorkspaceWrite,
        }
    }

    struct LiveChannelTestHooks<'a> {
        ide: &'a super::events::EventsChannel,
        steered: Vec<String>,
        refuse_next_steer: bool,
        notices: Vec<String>,
        retired: Vec<(u64, super::ResolvedBy)>,
        cancelled: bool,
        on_publish: Option<Box<dyn FnMut(u64) + 'a>>,
        on_retire: Option<Box<dyn FnMut() + 'a>>,
    }

    impl<'a> LiveChannelTestHooks<'a> {
        fn new(ide: &'a super::events::EventsChannel) -> Self {
            Self {
                ide,
                steered: Vec::new(),
                refuse_next_steer: false,
                notices: Vec::new(),
                retired: Vec::new(),
                cancelled: false,
                on_publish: None,
                on_retire: None,
            }
        }
    }

    impl super::TurnLoopHooks for LiveChannelTestHooks<'_> {
        fn observe_block(&mut self, _block: &runtime::message_stream::RenderBlock) {}

        fn publish_block(&mut self, block: &runtime::message_stream::RenderBlock) -> Option<u64> {
            let id = self.ide.publish(block)?;
            if let Some(on_publish) = self.on_publish.as_mut() {
                on_publish(id);
            }
            Some(id)
        }

        fn retire_prompt(&mut self, prompt_id: Option<u64>, by: super::ResolvedBy) {
            if let Some(id) = prompt_id {
                self.ide.retire_prompt(id, by);
                self.retired.push((id, by));
                if let Some(on_retire) = self.on_retire.as_mut() {
                    on_retire();
                }
            }
        }

        fn retire_pane_answer(&mut self, prompt_id: Option<u64>) -> Option<super::PermissionDecision> {
            let id = prompt_id?;
            let denial = self.ide.retire_pane_prompt(id);
            let by = if denial.is_some() { super::ResolvedBy::Ide } else { super::ResolvedBy::Pane };
            self.retired.push((id, by));
            if let Some(on_retire) = self.on_retire.as_mut() {
                on_retire();
            }
            denial
        }

        fn steer(&mut self, text: String) -> bool {
            if std::mem::take(&mut self.refuse_next_steer) {
                return false;
            }
            self.steered.push(text);
            true
        }

        fn steer_notice(&mut self, text: String) {
            self.notices.push(text);
        }

        fn cancel_turn(&mut self) {
            self.cancelled = true;
        }
    }

    async fn open_live_events_channel(
    ) -> (
        super::events::EventsChannel,
        zerocode_harness::Client,
        zerocode_harness::Client,
    ) {
        let config = super::events::EventsConfig {
            bind: "127.0.0.1:0".to_string(),
            token: Some(PLAIN_CLOSING_TOKEN.to_string()),
            session_id: "plain-closing-session".to_string(),
            addr_file: None,
            discovery_file: None,
        };
        let mut ide = super::events::EventsChannel::bind(&config)
            .await
            .expect("bind loopback events channel");
        ide.serve(&config).expect("serve loopback events channel");
        let addr = ide.local_addr().to_string();
        let token = Some(PLAIN_CLOSING_TOKEN.to_string());
        let client = zerocode_harness::Client::connect(&addr, token.clone())
            .await
            .expect("connect IDE responder client");
        let mut window = zerocode_harness::Client::connect(&addr, token)
            .await
            .expect("connect IDE window subscriber");
        window
            .subscribe("plain-closing-session", true)
            .await
            .expect("subscribe IDE window client");
        (ide, client, window)
    }

    async fn next_prompt_resolved(
        window: &mut zerocode_harness::Client,
        expected_prompt_id: u64,
    ) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let incoming = tokio::time::timeout_at(deadline, window.next_incoming())
                .await
                .expect("prompt_resolved frame within timeout")
                .expect("read incoming frame")
                .expect("events stream stayed open");
            if let zerocode_harness::Incoming::Frame(frame) = incoming {
                if frame["type"] == crate::ide::channel::wire::FRAME_PROMPT_RESOLVED
                    && frame["prompt_id"] == expected_prompt_id
                {
                    return frame;
                }
            }
        }
    }

    async fn send_ide_question(
        client: &mut zerocode_harness::Client,
        prompt_id: u64,
        answers: &[&str],
    ) -> Result<Value, zerocode_harness::HarnessError> {
        client
            .call(
                crate::ide::channel::wire::method::QUESTION_RESPOND,
                json!({ "prompt_id": prompt_id, "answers": answers }),
            )
            .await
    }

    fn assert_not_waiting(result: &Result<Value, zerocode_harness::HarnessError>) {
        assert!(
            matches!(
                result,
                Err(zerocode_harness::HarnessError::Rpc {
                    kind: zerocode_harness::ServeErrorKind::NoSuchSession,
                    ..
                })
            ),
            "expected NotWaiting / NoSuchSession refusal, got {result:?}"
        );
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ObservedStep {
        Block,
        Input,
        IdeAnswer,
        IdeCommand,
        Interrupt,
    }

    #[derive(Debug, Clone, Copy)]
    enum IdeStopKind {
        CancelTurn,
        Close,
    }

    async fn send_ide_stop(
        ide: &super::events::EventsChannel,
        client: &mut zerocode_harness::Client,
        stop: IdeStopKind,
    ) {
        match stop {
            IdeStopKind::CancelTurn => {
                let reply = client
                    .call(crate::ide::channel::wire::method::CANCEL_TURN, json!({}))
                    .await
                    .expect("send IDE cancel_turn");
                assert_eq!(reply["cancelled"], json!(true));
            }
            IdeStopKind::Close => {
                ide.set_idle_steer(true);
                let reply = client
                    .call(
                        crate::ide::channel::wire::method::TEAMMATE_CLOSE,
                        json!({ "reason": "stop" }),
                    )
                    .await
                    .expect("send IDE teammate.close");
                assert_eq!(reply["closing"], json!(true));
            }
        }
    }

    async fn send_ide_steer(client: &mut zerocode_harness::Client, text: &str) {
        let reply = client
            .call(
                crate::ide::channel::wire::method::STEER,
                json!({ "text": text }),
            )
            .await
            .expect("send IDE steer");
        assert_eq!(reply["receipt"], json!("consumed"));
    }

    async fn send_ide_notice(client: &mut zerocode_harness::Client, text: &str) {
        let reply = client
            .call(
                crate::ide::channel::wire::method::STEER,
                json!({ "text": text, "kind": "notice" }),
            )
            .await
            .expect("send IDE notice");
        assert_eq!(reply["receipt"], json!("consumed"));
    }

    async fn step_live_turn_event<W: std::io::Write>(
        block_rx: &mut mpsc::Receiver<runtime::message_stream::RenderBlock>,
        input_rx: &mut mpsc::Receiver<super::InputEvent>,
        state: &mut super::TurnLoopState,
        policy: super::TurnPromptPolicy,
        renderer: &mut super::Renderer<W>,
        hooks: &mut LiveChannelTestHooks<'_>,
    ) -> ObservedStep {
        step_live_turn_event_with_ctrl_c(
            std::future::pending(),
            block_rx,
            input_rx,
            state,
            policy,
            renderer,
            hooks,
        )
        .await
    }

    async fn step_live_turn_event_with_ctrl_c<
        W: std::io::Write,
        C: std::future::Future<Output = ()>,
    >(
        ctrl_c: C,
        block_rx: &mut mpsc::Receiver<runtime::message_stream::RenderBlock>,
        input_rx: &mut mpsc::Receiver<super::InputEvent>,
        state: &mut super::TurnLoopState,
        policy: super::TurnPromptPolicy,
        renderer: &mut super::Renderer<W>,
        hooks: &mut LiveChannelTestHooks<'_>,
    ) -> ObservedStep {
        let mut turn = std::future::pending::<()>();
        match super::next_turn_event(
            &mut turn,
            ctrl_c,
            block_rx,
            input_rx,
            Some(hooks.ide),
            state,
        )
        .await
        {
            super::TurnEvent::Interrupt => {
                super::handle_turn_cancel(state, input_rx.len(), hooks);
                ObservedStep::Interrupt
            }
            super::TurnEvent::Block(block) => {
                assert!(super::handle_turn_block(
                    block, input_rx, state, policy, renderer, hooks,
                )
                .is_none());
                ObservedStep::Block
            }
            super::TurnEvent::Input(event) => {
                super::handle_turn_input_event(event, state, policy, renderer, hooks);
                ObservedStep::Input
            }
            super::TurnEvent::IdeAnswer { answer, at_eof } => {
                if at_eof {
                    state.observe_eof(policy);
                }
                super::handle_turn_ide_answer(&answer, state, policy, renderer, hooks);
                ObservedStep::IdeAnswer
            }
            super::TurnEvent::IdeCommand(command) => {
                super::handle_turn_ide_command(command, Some(hooks.ide), state, input_rx.len(), renderer, hooks);
                ObservedStep::IdeCommand
            }
            super::TurnEvent::TurnDone(_) => unreachable!("pending turn never resolves"),
        }
    }

    #[tokio::test]
    async fn plain_closing_tty_eof_and_disconnect_beat_ready_ide_permission_and_retire_id() {
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = interactive_tty_policy();

        for send_eof in [true, false] {
            let (ide, mut ide_client, mut window) = open_live_events_channel().await;
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = LiveChannelTestHooks::new(&ide);

            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            block_tx
                .send(prompt_to_block(perm_prompt))
                .await
                .expect("queue permission prompt");
            assert_eq!(
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                ObservedStep::Block
            );
            let prompt_id = state.pending_id.expect("registered prompt id");
            assert_eq!(ide.live_prompts(), 1);
            ide_client
                .respond_to_permission(prompt_id, "allow_always")
                .await
                .expect("pre-stage IDE allow_always");
            if send_eof {
                input_tx.send(super::InputEvent::Eof).await.expect("queue EOF");
            } else {
                drop(input_tx);
            }

            assert_eq!(
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                ObservedStep::Input
            );
            assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
            assert!(state.exit_after && !state.input_open);
            assert!(state.pending.is_none() && state.pending_id.is_none());
            assert!(hooks.steered.is_empty());
            assert_eq!(ide.live_prompts(), 0);
            assert_eq!(hooks.retired, vec![(prompt_id, super::ResolvedBy::Dismissed)]);
            let resolved = next_prompt_resolved(&mut window, prompt_id).await;
            assert_eq!(resolved["by"], "dismissed");
            assert_not_waiting(&ide_client.respond_to_permission(prompt_id, "allow_always").await);

            let (late_question, mut late_question_rx) = test_question_prompt();
            block_tx
                .send(prompt_to_block(late_question))
                .await
                .expect("queue late question");
            assert_eq!(
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                ObservedStep::Block
            );
            assert_eq!(late_question_rx.try_recv(), Err(TryRecvError::Closed));
            assert_eq!(ide.live_prompts(), 0);
            let late_id = hooks.retired.last().expect("retired late question").0;
            assert_ne!(late_id, prompt_id);
            let late_resolved = next_prompt_resolved(&mut window, late_id).await;
            assert_eq!(late_resolved["by"], "dismissed");
            assert_not_waiting(&send_ide_question(&mut ide_client, late_id, &["yes"]).await);
        }
    }

    #[tokio::test]
    async fn plain_closing_tty_eof_and_disconnect_beat_ready_ide_question_and_retire_id() {
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = interactive_tty_policy();

        for send_eof in [true, false] {
            let (ide, mut ide_client, mut window) = open_live_events_channel().await;
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = LiveChannelTestHooks::new(&ide);

            let (question_prompt, mut question_rx) = test_question_prompt();
            block_tx
                .send(prompt_to_block(question_prompt))
                .await
                .expect("queue question prompt");
            assert_eq!(
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                ObservedStep::Block
            );
            let prompt_id = state.pending_id.expect("registered question id");
            assert_eq!(ide.live_prompts(), 1);
            send_ide_question(&mut ide_client, prompt_id, &["yes"])
                .await
                .expect("pre-stage IDE question answer");
            if send_eof {
                input_tx.send(super::InputEvent::Eof).await.expect("queue EOF");
            } else {
                drop(input_tx);
            }

            assert_eq!(
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                ObservedStep::Input
            );
            assert_eq!(question_rx.try_recv(), Err(TryRecvError::Closed));
            assert!(state.exit_after && !state.input_open);
            assert!(state.pending.is_none() && state.pending_id.is_none());
            assert_eq!(ide.live_prompts(), 0);
            assert_eq!(hooks.retired, vec![(prompt_id, super::ResolvedBy::Dismissed)]);
            let resolved = next_prompt_resolved(&mut window, prompt_id).await;
            assert_eq!(resolved["by"], "dismissed");
            assert_not_waiting(&send_ide_question(&mut ide_client, prompt_id, &["yes"]).await);
        }
    }

    #[tokio::test]
    async fn plain_closing_tty_explicit_enter_answer_beats_ready_ide_answer() {
        use runtime::message_stream::PermissionDecision;

        let policy = interactive_tty_policy();

        // 1. Explicit Enter-confirmed TTY deny (`n`) beats pre-staged IDE `allow_always`.
        let (ide, mut ide_client, mut window) = open_live_events_channel().await;
        let mut out = Vec::new();
        let mut renderer = super::Renderer::new(&mut out, plain_test_options());
        let (block_tx, mut block_rx) = mpsc::channel(4);
        let (input_tx, mut input_rx) = mpsc::channel(4);
        let mut state = super::TurnLoopState::new();
        let mut hooks = LiveChannelTestHooks::new(&ide);

        let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
        block_tx
            .send(prompt_to_block(perm_prompt))
            .await
            .expect("queue permission prompt");
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::Block
        );
        let perm_id = state.pending_id.expect("registered permission id");
        ide_client
            .respond_to_permission(perm_id, "allow_always")
            .await
            .expect("pre-stage IDE allow_always");
        input_tx
            .send(super::InputEvent::submit("n".to_string()))
            .await
            .expect("queue TTY explicit deny");

        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::Input
        );
        assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
        assert!(state.input_open && !state.exit_after);
        assert!(hooks.steered.is_empty());
        assert_eq!(ide.live_prompts(), 0);
        assert_eq!(hooks.retired, vec![(perm_id, super::ResolvedBy::Pane)]);
        let perm_resolved = next_prompt_resolved(&mut window, perm_id).await;
        assert_eq!(perm_resolved["by"], "pane");
        assert_not_waiting(&ide_client.respond_to_permission(perm_id, "allow_always").await);

        // 2. Explicit Enter-confirmed TTY question answer beats pre-staged IDE question answer.
        let (question_prompt, mut question_rx) = test_question_prompt();
        block_tx
            .send(prompt_to_block(question_prompt))
            .await
            .expect("queue question prompt");
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::Block
        );
        let question_id = state.pending_id.expect("registered question id");
        send_ide_question(&mut ide_client, question_id, &["yes"])
            .await
            .expect("pre-stage IDE question answer");
        input_tx
            .send(super::InputEvent::submit("typed-answer".to_string()))
            .await
            .expect("queue TTY explicit question answer");

        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::Input
        );
        assert_eq!(question_rx.try_recv(), Ok(vec!["typed-answer".to_string()]));
        assert!(state.input_open && !state.exit_after);
        assert_eq!(ide.live_prompts(), 0);
        assert_eq!(hooks.retired.last(), Some(&(question_id, super::ResolvedBy::Pane)));
        let question_resolved = next_prompt_resolved(&mut window, question_id).await;
        assert_eq!(question_resolved["by"], "pane");
        assert_not_waiting(&send_ide_question(&mut ide_client, question_id, &["yes"]).await);
    }

    #[tokio::test]
    async fn plain_closing_preserves_turn_done_ctrl_c_render_and_ide_first_followup() {
        use runtime::message_stream::{BlockId, PermissionDecision, RenderBlock};

        let policy = interactive_tty_policy();
        let (ide, mut ide_client, mut window) = open_live_events_channel().await;
        let mut out = Vec::new();
        let mut renderer = super::Renderer::new(&mut out, plain_test_options());
        let (block_tx, mut block_rx) = mpsc::channel(4);
        let (input_tx, mut input_rx) = mpsc::channel(4);
        let mut state = super::TurnLoopState::new();
        let mut hooks = LiveChannelTestHooks::new(&ide);

        let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
        block_tx
            .send(prompt_to_block(perm_prompt))
            .await
            .expect("queue permission prompt");
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::Block
        );
        let prompt_id = state.pending_id.expect("registered prompt id");
        ide_client
            .respond_to_permission(prompt_id, "allow_once")
            .await
            .expect("pre-stage IDE allow_once");
        block_tx
            .send(RenderBlock::TextDelta {
                id: BlockId(99),
                text: "render-first".to_string(),
                done: false,
            })
            .await
            .expect("queue render block");

        // TurnDone, Ctrl-C, and Block keep their existing priority ahead of Input and IdeAnswer.
        let mut ready_turn = std::future::ready(42_u8);
        assert!(matches!(
            super::next_turn_event(&mut ready_turn, std::future::ready(()), &mut block_rx, &mut input_rx, Some(&ide), &state).await,
            super::TurnEvent::TurnDone(value) if *value == 42
        ));
        let mut pending_turn = std::future::pending::<()>();
        assert!(matches!(
            super::next_turn_event(&mut pending_turn, std::future::ready(()), &mut block_rx, &mut input_rx, Some(&ide), &state).await,
            super::TurnEvent::Interrupt
        ));
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::Block
        );

        // With no TTY input queued, a normal IDE-first answer resolves the prompt
        // and leaves the TTY open for a follow-up question.
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::IdeAnswer
        );
        assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::AllowOnce));
        assert!(state.input_open && !state.exit_after);
        assert_eq!(ide.live_prompts(), 0);
        let resolved = next_prompt_resolved(&mut window, prompt_id).await;
        assert_eq!(resolved["by"], "ide");

        let (question_prompt, mut question_rx) = test_question_prompt();
        block_tx
            .send(prompt_to_block(question_prompt))
            .await
            .expect("queue follow-up question");
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::Block
        );
        assert_eq!(ide.live_prompts(), 1);
        input_tx
            .send(super::InputEvent::submit("follow-up".to_string()))
            .await
            .expect("queue TTY follow-up answer");
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::Input
        );
        assert_eq!(question_rx.try_recv(), Ok(vec!["follow-up".to_string()]));
        assert_eq!(ide.live_prompts(), 0);
    }

    #[tokio::test]
    async fn plain_closing_preserves_pipe_order_unattended_eof_and_autonomous_policy() {
        use runtime::message_stream::PermissionDecision;

        // The window answer and EOF are observed in one step; later prompts
        // still use the unattended EOF policy.
        let pipe_policy = pipe_prompt_policy();
        let (ide, mut ide_client, _window) = open_live_events_channel().await;
        let mut out = Vec::new();
        let mut renderer = super::Renderer::new(&mut out, plain_test_options());
        let (block_tx, mut block_rx) = mpsc::channel(4);
        let (input_tx, mut input_rx) = mpsc::channel(4);
        let mut state = super::TurnLoopState::new();
        let mut hooks = LiveChannelTestHooks::new(&ide);

        let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
        block_tx
            .send(prompt_to_block(perm_prompt))
            .await
            .expect("queue pipe permission");
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, pipe_policy, &mut renderer, &mut hooks).await,
            ObservedStep::Block
        );
        let pipe_id = state.pending_id.expect("registered pipe prompt id");
        ide_client
            .respond_to_permission(pipe_id, "allow_once")
            .await
            .expect("pre-stage IDE pipe answer");
        input_tx.send(super::InputEvent::Eof).await.expect("queue pipe EOF");

        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, pipe_policy, &mut renderer, &mut hooks).await,
            ObservedStep::IdeAnswer
        );
        assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::AllowOnce));
        assert!(state.exit_after && !state.input_open);

        let (late_perm, mut late_perm_rx) = test_permission_prompt(false);
        block_tx
            .send(prompt_to_block(late_perm))
            .await
            .expect("queue late pipe permission");
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, pipe_policy, &mut renderer, &mut hooks).await,
            ObservedStep::Block
        );
        assert_eq!(late_perm_rx.try_recv(), Ok(PermissionDecision::AllowOnce));
        assert_eq!(ide.live_prompts(), 0);

        // 2. Autonomous policy denies and retires prompts immediately and does
        // not set `exit_after` on EOF.
        let auto_policy = super::TurnPromptPolicy {
            unattended: false,
            autonomous: true,
            permission_mode: core_types::PermissionMode::WorkspaceWrite,
        };
        let (auto_ide, mut auto_client, _auto_window) = open_live_events_channel().await;
        let mut auto_out = Vec::new();
        let mut auto_renderer = super::Renderer::new(&mut auto_out, plain_test_options());
        let (_auto_block_tx, mut auto_block_rx) = mpsc::channel(4);
        let (auto_input_tx, mut auto_input_rx) = mpsc::channel(4);
        let mut auto_state = super::TurnLoopState::new();
        let mut auto_hooks = LiveChannelTestHooks::new(&auto_ide);

        let (auto_perm, mut auto_perm_rx) = test_permission_prompt(false);
        let blocked = super::handle_turn_block(
            prompt_to_block(auto_perm),
            &mut auto_input_rx,
            &mut auto_state,
            auto_policy,
            &mut auto_renderer,
            &mut auto_hooks,
        );
        assert_eq!(blocked, Some(super::PromptKind::Permission));
        assert_eq!(auto_perm_rx.try_recv(), Ok(PermissionDecision::Deny));
        assert!(auto_hooks.cancelled);
        assert_eq!(auto_ide.live_prompts(), 0);
        let auto_id = auto_hooks.retired[0].0;
        assert_not_waiting(&auto_client.respond_to_permission(auto_id, "allow_always").await);

        auto_input_tx.send(super::InputEvent::Eof).await.expect("queue autonomous EOF");
        assert_eq!(
            step_live_turn_event(&mut auto_block_rx, &mut auto_input_rx, &mut auto_state, auto_policy, &mut auto_renderer, &mut auto_hooks).await,
            ObservedStep::Input
        );
        assert!(!auto_state.input_open && !auto_state.exit_after);
    }

    #[tokio::test]
    async fn plain_closing_ide_stop_beats_ready_tty_permission_and_ide_answer() {
        use std::cell::{Cell, RefCell};
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = interactive_tty_policy();

        for stop in [IdeStopKind::CancelTurn, IdeStopKind::Close] {
            for tty_case in [Some("o"), Some("y"), None] {
                let (ide, mut ide_client, mut window) = open_live_events_channel().await;
                let _turn_id = ide.begin_turn();
                let mut out = Vec::new();
                let mut renderer = super::Renderer::new(&mut out, plain_test_options());
                let (block_tx, mut block_rx) = mpsc::channel(4);
                let (input_tx, mut input_rx) = mpsc::channel(4);
                let mut state = super::TurnLoopState::new();
                let (perm_prompt, perm_rx) = test_permission_prompt(false);
                let perm_rx = RefCell::new(perm_rx);
                let retired_before_dismiss = Cell::new(false);
                let mut hooks = LiveChannelTestHooks::new(&ide);

                block_tx
                    .send(prompt_to_block(perm_prompt))
                    .await
                    .expect("queue permission prompt");
                assert_eq!(
                    step_live_turn_event(
                        &mut block_rx,
                        &mut input_rx,
                        &mut state,
                        policy,
                        &mut renderer,
                        &mut hooks,
                    )
                    .await,
                    ObservedStep::Block
                );
                let prompt_id = state.pending_id.expect("registered permission id");
                assert_eq!(ide.live_prompts(), 1);
                hooks.on_retire = Some(Box::new(|| {
                    retired_before_dismiss.set(
                        ide.live_prompts() == 0
                            && matches!(perm_rx.borrow_mut().try_recv(), Err(TryRecvError::Empty)),
                    );
                }));

                ide_client
                    .respond_to_permission(prompt_id, "allow_always")
                    .await
                    .expect("pre-stage IDE allow_always");
                let tty_event = match tty_case {
                    Some(text) => super::InputEvent::submit(text.to_string()),
                    None => super::InputEvent::Eof,
                };
                input_tx.send(tty_event).await.expect("queue TTY input");
                send_ide_stop(&ide, &mut ide_client, stop).await;

                assert_eq!(
                    step_live_turn_event(
                        &mut block_rx,
                        &mut input_rx,
                        &mut state,
                        policy,
                        &mut renderer,
                        &mut hooks,
                    )
                    .await,
                    ObservedStep::IdeCommand
                );
                assert!(retired_before_dismiss.get(), "id must retire before prompt.dismiss()");
                assert_eq!(perm_rx.borrow_mut().try_recv(), Ok(PermissionDecision::Deny));
                assert!(hooks.cancelled);
                assert!(state.pending.is_none() && state.pending_id.is_none());
                assert_eq!(ide.live_prompts(), 0);
                assert_eq!(hooks.retired, vec![(prompt_id, super::ResolvedBy::Dismissed)]);
                let resolved = next_prompt_resolved(&mut window, prompt_id).await;
                assert_eq!(resolved["by"], "dismissed");
                assert_not_waiting(
                    &ide_client.respond_to_permission(prompt_id, "allow_always").await,
                );
            }
        }
    }

    #[tokio::test]
    async fn plain_closing_ide_stop_beats_ready_tty_question_and_ide_answer() {
        use std::cell::{Cell, RefCell};
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = interactive_tty_policy();

        for stop in [IdeStopKind::CancelTurn, IdeStopKind::Close] {
            for tty_case in [Some("typed-answer"), None] {
                let (ide, mut ide_client, mut window) = open_live_events_channel().await;
                let _turn_id = ide.begin_turn();
                let mut out = Vec::new();
                let mut renderer = super::Renderer::new(&mut out, plain_test_options());
                let (block_tx, mut block_rx) = mpsc::channel(4);
                let (input_tx, mut input_rx) = mpsc::channel(4);
                let mut state = super::TurnLoopState::new();
                let (question_prompt, question_rx) = test_question_prompt();
                let question_rx = RefCell::new(question_rx);
                let retired_before_dismiss = Cell::new(false);
                let mut hooks = LiveChannelTestHooks::new(&ide);

                block_tx
                    .send(prompt_to_block(question_prompt))
                    .await
                    .expect("queue question prompt");
                assert_eq!(
                    step_live_turn_event(
                        &mut block_rx,
                        &mut input_rx,
                        &mut state,
                        policy,
                        &mut renderer,
                        &mut hooks,
                    )
                    .await,
                    ObservedStep::Block
                );
                let prompt_id = state.pending_id.expect("registered question id");
                assert_eq!(ide.live_prompts(), 1);
                hooks.on_retire = Some(Box::new(|| {
                    retired_before_dismiss.set(
                        ide.live_prompts() == 0
                            && matches!(
                                question_rx.borrow_mut().try_recv(),
                                Err(TryRecvError::Empty)
                            ),
                    );
                }));

                send_ide_question(&mut ide_client, prompt_id, &["yes"])
                    .await
                    .expect("pre-stage IDE question answer");
                let tty_event = match tty_case {
                    Some(text) => super::InputEvent::submit(text.to_string()),
                    None => super::InputEvent::Eof,
                };
                input_tx.send(tty_event).await.expect("queue TTY input");
                send_ide_stop(&ide, &mut ide_client, stop).await;

                assert_eq!(
                    step_live_turn_event(
                        &mut block_rx,
                        &mut input_rx,
                        &mut state,
                        policy,
                        &mut renderer,
                        &mut hooks,
                    )
                    .await,
                    ObservedStep::IdeCommand
                );
                assert!(retired_before_dismiss.get(), "id must retire before prompt.dismiss()");
                assert_eq!(question_rx.borrow_mut().try_recv(), Err(TryRecvError::Closed));
                assert!(hooks.cancelled);
                assert!(state.pending.is_none() && state.pending_id.is_none());
                assert_eq!(ide.live_prompts(), 0);
                assert_eq!(hooks.retired, vec![(prompt_id, super::ResolvedBy::Dismissed)]);
                let resolved = next_prompt_resolved(&mut window, prompt_id).await;
                assert_eq!(resolved["by"], "dismissed");
                assert_not_waiting(&send_ide_question(&mut ide_client, prompt_id, &["yes"]).await);
            }
        }
    }

    #[tokio::test]
    async fn plain_closing_ctrl_c_retires_prompt_before_dismiss_and_beats_ready_answers() {
        use std::cell::{Cell, RefCell};
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = interactive_tty_policy();

        // 1. Permission prompt: Ctrl-C beats IDE stop, TTY approval, and IDE allow_always.
        {
            let (ide, mut ide_client, mut window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let (perm_prompt, perm_rx) = test_permission_prompt(false);
            let perm_rx = RefCell::new(perm_rx);
            let retired_before_dismiss = Cell::new(false);
            let mut hooks = LiveChannelTestHooks::new(&ide);

            block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue permission");
            assert_eq!(
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                ObservedStep::Block
            );
            let prompt_id = state.pending_id.expect("registered permission id");
            hooks.on_retire = Some(Box::new(|| {
                retired_before_dismiss.set(
                    ide.live_prompts() == 0
                        && matches!(perm_rx.borrow_mut().try_recv(), Err(TryRecvError::Empty)),
                );
            }));
            ide_client.respond_to_permission(prompt_id, "allow_always").await.expect("stage IDE");
            input_tx.send(super::InputEvent::submit("y".to_string())).await.expect("stage TTY");
            send_ide_stop(&ide, &mut ide_client, IdeStopKind::CancelTurn).await;

            assert_eq!(
                step_live_turn_event_with_ctrl_c(
                    std::future::ready(()),
                    &mut block_rx,
                    &mut input_rx,
                    &mut state,
                    policy,
                    &mut renderer,
                    &mut hooks,
                )
                .await,
                ObservedStep::Interrupt
            );
            assert!(retired_before_dismiss.get(), "id must retire before prompt.dismiss()");
            assert_eq!(perm_rx.borrow_mut().try_recv(), Ok(PermissionDecision::Deny));
            assert!(hooks.cancelled);
            assert_eq!(ide.live_prompts(), 0);
            assert_eq!(next_prompt_resolved(&mut window, prompt_id).await["by"], "dismissed");
            assert_not_waiting(&ide_client.respond_to_permission(prompt_id, "allow_always").await);
        }

        // 2. Question prompt: Ctrl-C retires before dismiss and discards queued answers.
        {
            let (ide, mut ide_client, mut window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let (question_prompt, question_rx) = test_question_prompt();
            let question_rx = RefCell::new(question_rx);
            let retired_before_dismiss = Cell::new(false);
            let mut hooks = LiveChannelTestHooks::new(&ide);

            block_tx.send(prompt_to_block(question_prompt)).await.expect("queue question");
            assert_eq!(
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                ObservedStep::Block
            );
            let prompt_id = state.pending_id.expect("registered question id");
            hooks.on_retire = Some(Box::new(|| {
                retired_before_dismiss.set(
                    ide.live_prompts() == 0
                        && matches!(question_rx.borrow_mut().try_recv(), Err(TryRecvError::Empty)),
                );
            }));
            send_ide_question(&mut ide_client, prompt_id, &["yes"]).await.expect("stage IDE");
            input_tx.send(super::InputEvent::submit("typed-answer".to_string())).await.expect("stage TTY");
            send_ide_stop(&ide, &mut ide_client, IdeStopKind::Close).await;

            assert_eq!(
                step_live_turn_event_with_ctrl_c(
                    std::future::ready(()),
                    &mut block_rx,
                    &mut input_rx,
                    &mut state,
                    policy,
                    &mut renderer,
                    &mut hooks,
                )
                .await,
                ObservedStep::Interrupt
            );
            assert!(retired_before_dismiss.get(), "id must retire before prompt.dismiss()");
            assert_eq!(question_rx.borrow_mut().try_recv(), Err(TryRecvError::Closed));
            assert!(hooks.cancelled);
            assert_eq!(ide.live_prompts(), 0);
            assert_eq!(next_prompt_resolved(&mut window, prompt_id).await["by"], "dismissed");
            assert_not_waiting(&send_ide_question(&mut ide_client, prompt_id, &["yes"]).await);
        }
    }

    #[tokio::test]
    async fn plain_closing_ide_steer_preserves_tty_eof_and_stop_order() {
        use runtime::message_stream::{BlockId, PermissionDecision, RenderBlock};

        let policy = interactive_tty_policy();

        // EOF closes the turn to further model work, including an unread steer.
        {
            let (ide, mut ide_client, mut window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = LiveChannelTestHooks::new(&ide);
            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue permission");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Block);
            let prompt_id = state.pending_id.expect("registered permission id");
            ide_client.respond_to_permission(prompt_id, "allow_always").await.expect("stage IDE");
            send_ide_steer(&mut ide_client, "keep-going").await;
            input_tx.send(super::InputEvent::Eof).await.expect("stage EOF");

            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Input);
            assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
            assert!(state.exit_after && !state.input_open && hooks.steered.is_empty());
            assert_eq!(ide.live_prompts(), 0);
            assert_eq!(next_prompt_resolved(&mut window, prompt_id).await["by"], "dismissed");
            assert_not_waiting(&ide_client.respond_to_permission(prompt_id, "allow_always").await);

            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::IdeCommand);
            assert!(hooks.steered.is_empty());
        }

        // 2. TurnDone and RenderBlock lead; Stop beats prior Steer and ready TTY `o`, isolating `o`.
        {
            let (ide, mut ide_client, _window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = LiveChannelTestHooks::new(&ide);
            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue permission");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Block);
            let prompt_id = state.pending_id.expect("registered permission id");
            ide_client.respond_to_permission(prompt_id, "allow_always").await.expect("stage IDE");
            send_ide_steer(&mut ide_client, "note").await;
            send_ide_stop(&ide, &mut ide_client, IdeStopKind::CancelTurn).await;
            input_tx.send(super::InputEvent::submit("o".to_string())).await.expect("stage TTY o");
            let delta = RenderBlock::TextDelta { id: BlockId(98), text: "render-ahead-of-stop".to_string(), done: false };
            block_tx.send(delta).await.expect("queue render block");

            let mut ready_turn = std::future::ready(7_u8);
            assert!(matches!(
                super::next_turn_event(&mut ready_turn, std::future::pending(), &mut block_rx, &mut input_rx, Some(&ide), &state).await,
                super::TurnEvent::TurnDone(value) if *value == 7
            ));
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Block);
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::IdeCommand);
            assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
            assert!(hooks.cancelled && hooks.steered.is_empty() && ide.live_prompts() == 0);
            assert_not_waiting(&ide_client.respond_to_permission(prompt_id, "allow_once").await);

            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::IdeCommand);
            assert_eq!(hooks.steered, vec!["note".to_string()]);
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Input);
            assert_eq!(hooks.steered, vec!["note".to_string()]);

            input_tx.send(super::InputEvent::submit("follow-up".to_string())).await.expect("queue follow-up");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Input);
            assert_eq!(hooks.steered, vec!["note".to_string(), "follow-up".to_string()]);
        }
    }

    #[tokio::test]
    async fn plain_closing_stop_skips_release_close_and_isolates_question_answer() {
        use std::cell::{Cell, RefCell};
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = interactive_tty_policy();
        let (ide, mut ide_client, mut window) = open_live_events_channel().await;
        let _turn_id = ide.begin_turn();
        ide.set_idle_steer(true);
        let mut out = Vec::new();
        let mut renderer = super::Renderer::new(&mut out, plain_test_options());
        let (block_tx, mut block_rx) = mpsc::channel(4);
        let (input_tx, mut input_rx) = mpsc::channel(4);
        let mut state = super::TurnLoopState::new();
        let (question_prompt, question_rx) = test_question_prompt();
        let question_rx = RefCell::new(question_rx);
        let retired_before_dismiss = Cell::new(false);
        let mut hooks = LiveChannelTestHooks::new(&ide);

        block_tx.send(prompt_to_block(question_prompt)).await.expect("queue question");
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::Block
        );
        let prompt_id = state.pending_id.expect("registered question id");
        hooks.on_retire = Some(Box::new(|| {
            retired_before_dismiss.set(
                ide.live_prompts() == 0
                    && matches!(question_rx.borrow_mut().try_recv(), Err(TryRecvError::Empty)),
            );
        }));

        send_ide_question(&mut ide_client, prompt_id, &["ide-yes"]).await.expect("stage IDE");
        send_ide_steer(&mut ide_client, "first").await;
        let release = ide_client
            .call(
                crate::ide::channel::wire::method::TEAMMATE_CLOSE,
                json!({ "reason": "delivered" }),
            )
            .await
            .expect("send release close");
        assert_eq!(release["closing"], json!(true));
        send_ide_stop(&ide, &mut ide_client, IdeStopKind::Close).await;
        input_tx
            .send(super::InputEvent::submit("typed-answer".to_string()))
            .await
            .expect("stage answer");
        input_tx
            .send(super::InputEvent::submit("after-cancel".to_string()))
            .await
            .expect("stage follow-up");

        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::IdeCommand
        );
        assert!(retired_before_dismiss.get(), "id must retire before prompt.dismiss()");
        assert_eq!(question_rx.borrow_mut().try_recv(), Err(TryRecvError::Closed));
        assert!(hooks.cancelled && hooks.steered.is_empty());
        assert_eq!(ide.live_prompts(), 0);
        assert_eq!(next_prompt_resolved(&mut window, prompt_id).await["by"], "dismissed");
        assert_not_waiting(&send_ide_question(&mut ide_client, prompt_id, &["ide-yes"]).await);

        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::IdeCommand
        );
        assert_eq!(hooks.steered, vec!["first".to_string()]);
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::IdeCommand
        );
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::Input
        );
        assert_eq!(hooks.steered, vec!["first".to_string()]);
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::Input
        );
        assert_eq!(hooks.steered, vec!["first".to_string(), "after-cancel".to_string()]);
    }

    #[tokio::test]
    async fn plain_closing_cancel_preserves_exit_continue_reading_and_eof_boundaries() {
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = interactive_tty_policy();

        // 1. Permission cancel keeps unrelated `/exit` and drops its ContinueReading gate.
        {
            let (ide, mut ide_client, _window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = LiveChannelTestHooks::new(&ide);
            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            let (gate, mut continue_rx) = super::ContinueReading::pair();

            block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue permission");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Block);
            let exit_ev = super::InputEvent::Submit { text: "/exit".to_string(), continue_reading: Some(gate) };
            input_tx.send(exit_ev).await.expect("queue /exit");
            send_ide_stop(&ide, &mut ide_client, IdeStopKind::CancelTurn).await;

            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::IdeCommand);
            assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Input);
            assert!(state.exit_after && !state.input_open);
            assert_eq!(continue_rx.try_recv(), Err(TryRecvError::Closed));
        }

        // 2. Question Ctrl-C isolates `/exit` answer and releases ContinueReading; EOF still closes.
        {
            let (ide, mut ide_client, _window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = LiveChannelTestHooks::new(&ide);
            let (question_prompt, mut question_rx) = test_question_prompt();
            let (gate, mut continue_rx) = super::ContinueReading::pair();

            block_tx.send(prompt_to_block(question_prompt)).await.expect("queue question");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Block);
            let exit_ev = super::InputEvent::Submit { text: "/exit".to_string(), continue_reading: Some(gate) };
            input_tx.send(exit_ev).await.expect("queue question /exit");
            input_tx.send(super::InputEvent::Eof).await.expect("queue trailing EOF");
            send_ide_stop(&ide, &mut ide_client, IdeStopKind::CancelTurn).await;

            assert_eq!(
                step_live_turn_event_with_ctrl_c(std::future::ready(()), &mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                ObservedStep::Interrupt
            );
            assert_eq!(question_rx.try_recv(), Err(TryRecvError::Closed));
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::IdeCommand);
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Input);
            assert_eq!(continue_rx.try_recv(), Ok(()));
            assert!(state.input_open && !state.exit_after && hooks.steered.is_empty());
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Input);
            assert!(state.exit_after && !state.input_open);
        }
    }

    #[tokio::test]
    async fn plain_closing_pre_prompt_input_and_late_permission_after_cancel() {
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = interactive_tty_policy();

        // 1. Ordinary input queued before a permission block opens is steered, not an approval.
        {
            let (ide, mut ide_client, _window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = LiveChannelTestHooks::new(&ide);
            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);

            block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue permission");
            input_tx.send(super::InputEvent::submit("o".to_string())).await.expect("queue pre-prompt o");
            send_ide_stop(&ide, &mut ide_client, IdeStopKind::CancelTurn).await;

            assert_eq!(
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                ObservedStep::Block
            );
            let prompt_id = state.pending_id.expect("registered permission id");
            assert_eq!(hooks.steered, vec!["o".to_string()]);
            assert_eq!(perm_rx.try_recv(), Err(TryRecvError::Empty));

            assert_eq!(
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                ObservedStep::IdeCommand
            );
            assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
            assert_eq!(ide.live_prompts(), 0);
            assert_not_waiting(&ide_client.respond_to_permission(prompt_id, "allow_always").await);
        }

        // 2. A permission block arriving after turn cancel dismisses immediately without parking.
        {
            let (ide, mut ide_client, mut window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = LiveChannelTestHooks::new(&ide);
            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);

            block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue late permission");
            input_tx.send(super::InputEvent::submit("y".to_string())).await.expect("queue input y");

            assert_eq!(
                step_live_turn_event_with_ctrl_c(
                    std::future::ready(()),
                    &mut block_rx,
                    &mut input_rx,
                    &mut state,
                    policy,
                    &mut renderer,
                    &mut hooks,
                )
                .await,
                ObservedStep::Interrupt
            );
            assert!(hooks.cancelled);
            assert_eq!(
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                ObservedStep::Block
            );
            assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
            assert!(state.pending.is_none() && state.pending_id.is_none());
            assert_eq!(ide.live_prompts(), 0);
            assert_eq!(hooks.retired.len(), 1);
            let (prompt_id, by) = hooks.retired[0];
            assert_eq!(by, super::ResolvedBy::Dismissed);
            assert_eq!(next_prompt_resolved(&mut window, prompt_id).await["by"], "dismissed");
            assert_not_waiting(&ide_client.respond_to_permission(prompt_id, "allow_always").await);
        }
    }

    #[tokio::test]
    async fn plain_closing_pipe_preserves_only_an_already_delivered_ide_answer() {
        use runtime::message_stream::PermissionDecision;

        let pipe_policy = pipe_prompt_policy();
        let (ide, mut ide_client, _window) = open_live_events_channel().await;
        let _turn_id = ide.begin_turn();
        let mut out = Vec::new();
        let mut renderer = super::Renderer::new(&mut out, plain_test_options());
        let (block_tx, mut block_rx) = mpsc::channel(4);
        let (input_tx, mut input_rx) = mpsc::channel(4);
        let mut state = super::TurnLoopState::new();
        let mut hooks = LiveChannelTestHooks::new(&ide);

        let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
        block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue pipe permission");
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, pipe_policy, &mut renderer, &mut hooks).await,
            ObservedStep::Block
        );
        let prompt_id = state.pending_id.expect("registered pipe prompt id");
        ide_client.respond_to_permission(prompt_id, "allow_once").await.expect("stage IDE");
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, pipe_policy, &mut renderer, &mut hooks).await,
            ObservedStep::IdeAnswer
        );
        send_ide_stop(&ide, &mut ide_client, IdeStopKind::CancelTurn).await;
        input_tx.send(super::InputEvent::submit("n".to_string())).await.expect("stage pipe n");
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, pipe_policy, &mut renderer, &mut hooks).await,
            ObservedStep::IdeCommand
        );
        assert!(hooks.cancelled);
        assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::AllowOnce));
    }

    fn test_person_only_permission_prompt(
    ) -> (
        super::PendingPrompt,
        tokio::sync::oneshot::Receiver<runtime::message_stream::PermissionDecision>,
    ) {
        use runtime::message_stream::{
            BlockId, PermissionChoice, PermissionDecision, PermissionPrompt, ToolCallId,
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let prompt = super::PendingPrompt::Permission(PermissionPrompt {
            id: BlockId(12),
            tool_call_id: ToolCallId(String::new()),
            file_target: None,
            tool_name: "bash".to_string(),
            reasoning: "kill process".to_string(),
            audit_hint: None,
            risk_level: None,
            choices: vec![
                PermissionChoice {
                    key: 'o',
                    label: "allow once".to_string(),
                    decision: PermissionDecision::AllowOnce,
                },
                PermissionChoice {
                    key: 'n',
                    label: "deny".to_string(),
                    decision: PermissionDecision::Deny,
                },
            ],
            person_only: true,
            question: None,
            responder: tx,
        });
        (prompt, rx)
    }

    #[tokio::test]
    async fn turn_loop_pipe_early_deny_before_permission_denies_with_and_without_eof() {
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = pipe_prompt_policy();

        // 1. Early `n` + EOF before a delayed permission block denies without steering or allow-once.
        let mut eof_out = Vec::new();
        {
            let mut renderer = super::Renderer::new(&mut eof_out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let (gate, mut continue_rx) = super::ContinueReading::pair();
            let submit_n = super::InputEvent::Submit {
                text: "n".to_string(),
                continue_reading: Some(gate),
            };
            input_tx.send(submit_n).await.expect("queue early deny");
            input_tx.send(super::InputEvent::Eof).await.expect("queue EOF");

            let mut state = super::TurnLoopState::new();
            let mut hooks = RecordingTurnHooks::default();
            step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert_eq!(continue_rx.try_recv(), Ok(()));
            assert!(state.input_open && !state.exit_after && hooks.steered.is_empty());
            step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert!(state.exit_after && !state.input_open && hooks.steered.is_empty());

            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue delayed permission");
            step_ready_block(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
            assert!(state.pending.is_none() && state.pending_id.is_none() && hooks.steered.is_empty());
            assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Pane)]);
        }
        let eof_notes = String::from_utf8_lossy(&eof_out);
        assert!(!eof_notes.contains("steer queued"), "{eof_notes}");
        assert!(!eof_notes.contains("approved once"), "{eof_notes}");
        assert!(!eof_notes.contains("unattended:"), "{eof_notes}");

        // 2. Early trimmed uppercase `N` on an open pipe denies only the first delayed prompt;
        // subsequent steer and prompts work normally.
        let mut open_out = Vec::new();
        {
            let mut renderer = super::Renderer::new(&mut open_out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let (gate, mut continue_rx) = super::ContinueReading::pair();
            let submit_upper = super::InputEvent::Submit {
                text: "  N  ".to_string(),
                continue_reading: Some(gate),
            };
            input_tx.send(submit_upper).await.expect("queue early uppercase deny");

            let mut state = super::TurnLoopState::new();
            let mut hooks = RecordingTurnHooks::default();
            step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert_eq!(continue_rx.try_recv(), Ok(()));
            assert!(state.input_open && !state.exit_after && hooks.steered.is_empty());

            let (first_prompt, mut first_rx) = test_permission_prompt(false);
            block_tx.send(prompt_to_block(first_prompt)).await.expect("queue first delayed permission");
            step_ready_block(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert_eq!(first_rx.try_recv(), Ok(PermissionDecision::Deny));
            assert!(state.pending.is_none() && state.pending_id.is_none() && state.input_open && !state.exit_after);

            input_tx.send(super::InputEvent::submit("follow up".to_string())).await.expect("queue follow-up");
            step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert_eq!(hooks.steered, vec!["follow up".to_string()]);

            let (second_prompt, mut second_rx) = test_permission_prompt(false);
            block_tx.send(prompt_to_block(second_prompt)).await.expect("queue second permission");
            step_ready_block(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert!(state.pending.is_some() && state.pending_id == Some(2));
            assert_eq!(second_rx.try_recv(), Err(TryRecvError::Empty));
            input_tx.send(super::InputEvent::submit("o".to_string())).await.expect("queue allow once");
            step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert_eq!(second_rx.try_recv(), Ok(PermissionDecision::AllowOnce));
            assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Pane), (2, super::ResolvedBy::Pane)]);
        }
        let open_notes = String::from_utf8_lossy(&open_out);
        assert!(!open_notes.contains("approved once"), "{open_notes}");
        assert!(!open_notes.contains("unattended:"), "{open_notes}");
    }

    #[tokio::test]
    async fn turn_loop_pipe_early_deny_retires_live_prompt_id_on_events_channel() {
        use runtime::message_stream::PermissionDecision;

        let policy = pipe_prompt_policy();
        let (ide, mut ide_client, mut window) = open_live_events_channel().await;
        let _turn_id = ide.begin_turn();
        let mut out = Vec::new();
        let mut renderer = super::Renderer::new(&mut out, plain_test_options());
        let (block_tx, mut block_rx) = mpsc::channel(4);
        let (input_tx, mut input_rx) = mpsc::channel(4);
        let mut state = super::TurnLoopState::new();
        let mut hooks = LiveChannelTestHooks::new(&ide);

        input_tx.send(super::InputEvent::submit("n".to_string())).await.expect("queue early n");
        input_tx.send(super::InputEvent::Eof).await.expect("queue EOF");
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::Input
        );
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::Input
        );

        let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
        block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue delayed permission");
        assert_eq!(
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
            ObservedStep::Block
        );
        assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
        assert!(state.pending.is_none() && state.pending_id.is_none() && hooks.steered.is_empty());
        assert_eq!(hooks.retired.len(), 1);
        let (prompt_id, by) = hooks.retired[0];
        assert_eq!(by, super::ResolvedBy::Pane);
        assert_eq!(ide.live_prompts(), 0);
        assert_eq!(next_prompt_resolved(&mut window, prompt_id).await["by"], "pane");
        assert_not_waiting(&ide_client.respond_to_permission(prompt_id, "allow_once").await);
    }

    #[tokio::test]
    async fn turn_loop_pipe_early_deny_keeps_multi_denies_and_isolates_next_turn() {
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = pipe_prompt_policy();

        // 1. Two early denies deny two delayed prompts without loss; a third falls back to EOF policy.
        {
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            input_tx.send(super::InputEvent::submit("n".to_string())).await.expect("queue first n");
            input_tx.send(super::InputEvent::submit("N".to_string())).await.expect("queue second N");
            input_tx.send(super::InputEvent::Eof).await.expect("queue EOF");

            let mut state = super::TurnLoopState::new();
            let mut hooks = RecordingTurnHooks::default();
            for _ in 0..3 {
                step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            }
            assert!(state.exit_after && !state.input_open && hooks.steered.is_empty());

            let (first_prompt, mut first_rx) = test_permission_prompt(false);
            let (second_prompt, mut second_rx) = test_permission_prompt(false);
            let (third_prompt, mut third_rx) = test_permission_prompt(false);
            for prompt in [first_prompt, second_prompt, third_prompt] {
                block_tx.send(prompt_to_block(prompt)).await.expect("queue delayed permission");
                step_ready_block(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            }
            assert_eq!(first_rx.try_recv(), Ok(PermissionDecision::Deny));
            assert_eq!(second_rx.try_recv(), Ok(PermissionDecision::Deny));
            assert_eq!(third_rx.try_recv(), Ok(PermissionDecision::AllowOnce));
            assert_eq!(
                hooks.retired,
                vec![
                    (1, super::ResolvedBy::Pane),
                    (2, super::ResolvedBy::Pane),
                    (3, super::ResolvedBy::Pane),
                ]
            );
        }

        // 2. Unused early `n` in turn 1 does not leak into a fresh turn 2.
        {
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            {
                let mut first_state = super::TurnLoopState::new();
                let mut first_hooks = RecordingTurnHooks::default();
                input_tx.send(super::InputEvent::submit("n".to_string())).await.expect("queue unused turn 1 n");
                step_ready_input(&mut block_rx, &mut input_rx, &mut first_state, policy, &mut renderer, &mut first_hooks).await;
                assert!(first_hooks.steered.is_empty());
            }

            let mut next_state = super::TurnLoopState::new();
            let mut next_hooks = RecordingTurnHooks::default();
            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue turn 2 permission");
            step_ready_block(&mut block_rx, &mut input_rx, &mut next_state, policy, &mut renderer, &mut next_hooks).await;
            assert!(next_state.pending.is_some() && next_state.pending_id == Some(1));
            assert_eq!(perm_rx.try_recv(), Err(TryRecvError::Empty));
            input_tx.send(super::InputEvent::submit("o".to_string())).await.expect("queue turn 2 allow once");
            step_ready_input(&mut block_rx, &mut input_rx, &mut next_state, policy, &mut renderer, &mut next_hooks).await;
            assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::AllowOnce));
        }
    }

    #[tokio::test]
    async fn turn_loop_pipe_early_deny_skips_question_and_person_only_and_keeps_exit_gate() {
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = pipe_prompt_policy();
        let mut boundary_out = Vec::new();
        {
            let mut renderer = super::Renderer::new(&mut boundary_out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = RecordingTurnHooks::default();

            input_tx.send(super::InputEvent::submit("n".to_string())).await.expect("queue early n");
            step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert!(hooks.steered.is_empty());

            let (question_prompt, mut question_rx) = test_question_prompt();
            block_tx.send(prompt_to_block(question_prompt)).await.expect("queue question");
            step_ready_block(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert!(state.pending.is_some() && state.pending_id == Some(1));
            assert_eq!(question_rx.try_recv(), Err(TryRecvError::Empty));
            input_tx.send(super::InputEvent::submit("yes".to_string())).await.expect("queue question answer");
            step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert_eq!(question_rx.try_recv(), Ok(vec!["yes".to_string()]));

            let (person_prompt, mut person_rx) = test_person_only_permission_prompt();
            block_tx.send(prompt_to_block(person_prompt)).await.expect("queue person-only prompt");
            step_ready_block(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert_eq!(person_rx.try_recv(), Ok(PermissionDecision::Deny));

            assert_eq!(state.early_pipe_denies, 1);
            let (exit_gate, mut exit_continue_rx) = super::ContinueReading::pair();
            let submit_exit = super::InputEvent::Submit {
                text: "/exit".to_string(),
                continue_reading: Some(exit_gate),
            };
            input_tx.send(submit_exit).await.expect("queue /exit");
            step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert!(state.exit_after && !state.input_open);
            assert_eq!(exit_continue_rx.try_recv(), Err(TryRecvError::Closed));

            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue normal permission");
            step_ready_block(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
            assert_eq!(
                hooks.retired,
                vec![
                    (1, super::ResolvedBy::Pane),
                    (2, super::ResolvedBy::Pane),
                    (3, super::ResolvedBy::Dismissed),
                ]
            );
        }
        let boundary_notes = String::from_utf8_lossy(&boundary_out);
        assert!(boundary_notes.contains("only a person may allow it"), "{boundary_notes}");
        assert!(boundary_notes.contains("input closed:"), "{boundary_notes}");
        assert!(!boundary_notes.contains("approved once"), "{boundary_notes}");
    }

    #[tokio::test]
    async fn turn_loop_pipe_early_deny_preserves_non_deny_steer_tty_and_autonomous_rules() {
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = pipe_prompt_policy();
        let mut steer_out = Vec::new();
        {
            let mut renderer = super::Renderer::new(&mut steer_out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = RecordingTurnHooks::default();
            for text in ["y", "o", "a", "1", "no"] {
                input_tx.send(super::InputEvent::submit(text.to_string())).await.expect("queue non-deny");
                step_ready_input(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            }
            assert_eq!(
                hooks.steered,
                vec![
                    "y".to_string(),
                    "o".to_string(),
                    "a".to_string(),
                    "1".to_string(),
                    "no".to_string(),
                ]
            );
            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue permission");
            step_ready_block(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert!(state.pending.is_some());
            assert_eq!(perm_rx.try_recv(), Err(TryRecvError::Empty));
        }

        let mut tty_out = Vec::new();
        {
            let tty_policy = interactive_tty_policy();
            let mut renderer = super::Renderer::new(&mut tty_out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = RecordingTurnHooks::default();
            input_tx.send(super::InputEvent::submit("n".to_string())).await.expect("queue tty n");
            step_ready_input(&mut block_rx, &mut input_rx, &mut state, tty_policy, &mut renderer, &mut hooks).await;
            assert_eq!(hooks.steered, vec!["n".to_string()]);
            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue tty permission");
            step_ready_block(&mut block_rx, &mut input_rx, &mut state, tty_policy, &mut renderer, &mut hooks).await;
            assert!(state.pending.is_some());
            assert_eq!(perm_rx.try_recv(), Err(TryRecvError::Empty));
        }

        let mut auto_out = Vec::new();
        {
            let auto_policy = super::TurnPromptPolicy {
                unattended: true,
                autonomous: true,
                permission_mode: core_types::PermissionMode::WorkspaceWrite,
            };
            let mut renderer = super::Renderer::new(&mut auto_out, plain_test_options());
            let (_block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = RecordingTurnHooks::default();
            input_tx.send(super::InputEvent::submit("n".to_string())).await.expect("queue autonomous n");
            step_ready_input(&mut block_rx, &mut input_rx, &mut state, auto_policy, &mut renderer, &mut hooks).await;
            assert_eq!(hooks.steered, vec!["n".to_string()]);
            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            let blocked = super::handle_turn_block(
                prompt_to_block(perm_prompt),
                &mut input_rx,
                &mut state,
                auto_policy,
                &mut renderer,
                &mut hooks,
            );
            assert_eq!(blocked, Some(super::PromptKind::Permission));
            assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
            assert!(hooks.cancelled);
            assert_eq!(hooks.retired, vec![(1, super::ResolvedBy::Dismissed)]);
        }
    }

    #[test]
    fn consume_stale_prompt_input_skips_match_and_keeps_eof_and_other_input() {
        use std::ops::ControlFlow;
        use tokio::sync::oneshot::error::TryRecvError;

        let (perm, _perm_rx) = test_permission_prompt(false);
        let template = super::CancelledPrompt::from_pending(&perm, 1);

        // 1. Matching cancelled prompt answer is skipped and releases `ContinueReading` once.
        let mut stale = Some(template.clone());
        let (match_gate, mut match_continue_rx) = super::ContinueReading::pair();
        let matched = super::consume_stale_prompt_input(
            Some(super::InputEvent::Submit {
                text: "o".to_string(),
                continue_reading: Some(match_gate),
            }),
            &mut stale,
        );
        assert!(matches!(matched, ControlFlow::Break(())));
        assert!(stale.is_none());
        assert_eq!(match_continue_rx.try_recv(), Ok(()));

        // 2. `None` (EOF/disconnected) passes through untouched.
        let mut stale = Some(template.clone());
        assert!(matches!(
            super::consume_stale_prompt_input(None, &mut stale),
            ControlFlow::Continue(None)
        ));
        assert!(stale.is_none());

        // 3. Non-matching input is preserved with `ContinueReading` still owned by the caller.
        let mut stale = Some(template);
        let (other_gate, mut other_continue_rx) = super::ContinueReading::pair();
        match super::consume_stale_prompt_input(
            Some(super::InputEvent::Submit {
                text: "keep".to_string(),
                continue_reading: Some(other_gate),
            }),
            &mut stale,
        ) {
            ControlFlow::Continue(Some(super::InputEvent::Submit {
                text,
                continue_reading,
            })) => {
                assert_eq!(text, "keep");
                assert_eq!(other_continue_rx.try_recv(), Err(TryRecvError::Empty));
                super::allow_continue(continue_reading);
                assert_eq!(other_continue_rx.try_recv(), Ok(()));
            }
            _ => panic!("non-matching input must be preserved"),
        }
        assert!(stale.is_none());
    }

    #[derive(Clone, Copy, Debug)]
    enum SteerTarget {
        Open,
        Refused,
        Exit,
        Eof,
        Stop,
        AutonomousStop,
        Compact,
    }

    async fn check_plain_steer_receipt(target: SteerTarget, policy: super::TurnPromptPolicy) {
        use crate::ide::channel::wire::{method, CODE_STEER_DENIED};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let (ide, mut client, _window) = open_live_events_channel().await;
        let turn = ide.begin_turn();
        let mut renderer = super::Renderer::new(Vec::new(), plain_test_options());
        let (_blocks, mut block_rx) = mpsc::channel(2);
        let (input, mut input_rx) = mpsc::channel(2);
        let mut state = super::TurnLoopState::new();
        let mut hooks = LiveChannelTestHooks::new(&ide);
        match target {
            SteerTarget::Open | SteerTarget::Compact => {}
            SteerTarget::Refused => hooks.refuse_next_steer = true,
            SteerTarget::AutonomousStop => {
                let (prompt, mut permission) = test_permission_prompt(false);
                let blocked = super::handle_turn_block(
                    prompt_to_block(prompt), &mut input_rx, &mut state, policy, &mut renderer, &mut hooks,
                );
                assert!(matches!(blocked, Some(super::PromptKind::Permission)));
                assert!(hooks.cancelled);
                assert_eq!(permission.try_recv(), Ok(runtime::message_stream::PermissionDecision::Deny));
                assert_eq!(ide.live_prompts(), 0);
            }
            SteerTarget::Exit => input.send(super::InputEvent::submit("/exit".into())).await.unwrap(),
            SteerTarget::Eof => input.send(super::InputEvent::Eof).await.unwrap(),
            SteerTarget::Stop => send_ide_stop(&ide, &mut client, IdeStopKind::CancelTurn).await,
        }
        if matches!(target, SteerTarget::Stop | SteerTarget::Exit | SteerTarget::Eof) {
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert!(state.exit_after || state.is_cancelled());
        }
        let stream = tokio::net::TcpStream::connect(ide.local_addr()).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        let request = |id: u64, params: Value| json!({"jsonrpc":"2.0", "id":id,
            "token":PLAIN_CLOSING_TOKEN, "method":method::STEER, "params":params});
        let named = request(1, json!({"text":"only now", "turn_id":turn}));
        let ordinary = request(2, json!({"text":"ordinary"}));
        write.write_all(format!("{named}\n{ordinary}\n").as_bytes()).await.unwrap();
        let first = lines.next_line().await.unwrap().unwrap();
        let accepted: Value = serde_json::from_str(&first).unwrap();
        assert_eq!(accepted["id"], 2, "{accepted}");
        assert_eq!(accepted["result"]["receipt"], "consumed");
        if matches!(target, SteerTarget::Compact) {
            let next = super::events::next_unscoped_command(Some(&ide)).await;
            assert_eq!(next, super::Command::Steer { text: "ordinary".into() });
        } else {
            for _ in 0..=usize::from(matches!(target, SteerTarget::Open | SteerTarget::Refused)) {
                let step = step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
                assert_eq!(step, ObservedStep::IdeCommand);
            }
        }
        let last = lines.next_line().await.unwrap().unwrap();
        let response: Value = serde_json::from_str(&last).unwrap();
        assert_eq!(response["id"], 1);
        if matches!(target, SteerTarget::Open) {
            assert_eq!(response["result"]["receipt"], "consumed");
            assert_eq!(hooks.steered, ["only now", "ordinary"]);
        } else {
            assert_eq!(response["error"]["code"], CODE_STEER_DENIED, "{target:?} {response}");
            assert!(!hooks.steered.iter().any(|line| line == "only now"));
            if matches!(target, SteerTarget::Refused) {
                assert_eq!(hooks.steered, ["ordinary"]);
            }
        }
        assert!(ide.take_incoming().is_empty());
    }

    #[tokio::test]
    async fn d8_plain_automatic_stop_refuses_a_named_steer_before_completion() {
        for mut policy in [pipe_prompt_policy(), interactive_tty_policy()] {
            policy.autonomous = true;
            let check = check_plain_steer_receipt(SteerTarget::AutonomousStop, policy);
            tokio::time::timeout(Duration::from_secs(5), check).await.unwrap();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn d8_plain_denial_during_publish_beats_unattended_policy_after_eof() {
        use runtime::message_stream::PermissionDecision;

        let (ide, mut client, mut window) = open_live_events_channel().await;
        let _turn = ide.begin_turn();
        let mut renderer = super::Renderer::new(Vec::new(), plain_test_options());
        let (blocks, mut block_rx) = mpsc::channel(2);
        let (input, mut input_rx) = mpsc::channel(2);
        let policy = pipe_prompt_policy();
        let mut state = super::TurnLoopState::new();
        let mut hooks = LiveChannelTestHooks::new(&ide);
        input.send(super::InputEvent::Eof).await.unwrap();
        step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
        assert!(state.exit_after && !state.input_open);
        // Hold the renderer until the RPC has acknowledged this exact prompt.
        hooks.on_publish = Some(Box::new(|id| {
            tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(async {
                    tokio::time::timeout(Duration::from_secs(5), client.respond_to_permission(id, "deny"))
                        .await.unwrap().unwrap();
                });
            });
        }));
        let (prompt, mut answer) = test_permission_prompt(false);
        blocks.send(prompt_to_block(prompt)).await.unwrap();
        step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
        assert_eq!(answer.try_recv(), Ok(PermissionDecision::Deny));
        assert_eq!(ide.live_prompts(), 0);
        assert_eq!(hooks.retired.len(), 1);
        let (id, by) = hooks.retired[0];
        assert_eq!(by, super::ResolvedBy::Ide);
        assert_eq!(next_prompt_resolved(&mut window, id).await["by"], "ide");
        drop(hooks);
        assert_not_waiting(&client.respond_to_permission(id, "allow_once").await);
    }

    #[tokio::test]
    async fn d13_plain_refused_steer_does_not_acknowledge_or_discard_the_next_command() {
        for policy in [interactive_tty_policy(), pipe_prompt_policy()] {
            let check = check_plain_steer_receipt(SteerTarget::Refused, policy);
            tokio::time::timeout(Duration::from_secs(5), check).await.unwrap();
        }
    }

    #[tokio::test]
    async fn d7_plain_only_active_turns_acknowledge_named_steers() {
        for policy in [interactive_tty_policy(), pipe_prompt_policy()] {
            for target in [SteerTarget::Open, SteerTarget::Exit, SteerTarget::Eof, SteerTarget::Stop] {
                tokio::time::timeout(Duration::from_secs(5), check_plain_steer_receipt(target, policy)).await.unwrap();
            }
        }
    }

    #[tokio::test]
    async fn d7_plain_compaction_never_queues_a_named_steer_as_a_followup() {
        let check = check_plain_steer_receipt(SteerTarget::Compact, interactive_tty_policy());
        tokio::time::timeout(Duration::from_secs(5), check).await.unwrap();
    }

    async fn check_ready_permission_answers(policy: super::TurnPromptPolicy) {
        use runtime::message_stream::PermissionDecision;

        for (line, decision, expected) in [
            ("n", "allow_always", PermissionDecision::Deny),
            ("o", "allow_once", PermissionDecision::AllowOnce),
            ("y", "deny", PermissionDecision::Deny),
            ("o", "deny", PermissionDecision::Deny),
        ] {
            for pane_first in [false, true] {
                let (ide, mut client, mut window) = open_live_events_channel().await;
                let _turn = ide.begin_turn();
                let mut renderer = super::Renderer::new(Vec::new(), plain_test_options());
                let (blocks, mut block_rx) = mpsc::channel(2);
                let (input, mut input_rx) = mpsc::channel(2);
                let mut state = super::TurnLoopState::new();
                let mut hooks = LiveChannelTestHooks::new(&ide);
                let (prompt, mut answer) = test_permission_prompt(false);
                blocks.send(prompt_to_block(prompt)).await.unwrap();
                assert_eq!(
                    step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                    ObservedStep::Block
                );
                let id = state.pending_id.unwrap();
                let (gate, mut continued) = super::ContinueReading::pair();
                let submission = super::InputEvent::Submit {
                    text: line.into(),
                    continue_reading: Some(gate),
                };
                if pane_first {
                    input.send(submission).await.unwrap();
                    client.respond_to_permission(id, decision).await.unwrap();
                } else {
                    client.respond_to_permission(id, decision).await.unwrap();
                    input.send(submission).await.unwrap();
                }
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
                assert_eq!(answer.try_recv(), Ok(expected), "{line} vs {decision}, pane first: {pane_first}");
                assert_eq!(continued.try_recv(), Ok(()));
                assert!(input_rx.is_empty() && hooks.steered.is_empty());
                assert_eq!(state.early_pipe_denies, 0);
                assert!(state.pending.is_none() && state.pending_id.is_none());
                assert_eq!(ide.live_prompts(), 0);
                let resolved = next_prompt_resolved(&mut window, id).await;
                assert_eq!(resolved["by"], if decision == "deny" { "ide" } else { "pane" });
                assert_not_waiting(&client.respond_to_permission(id, "allow_always").await);
            }
        }
    }

    #[tokio::test]
    async fn d7_plain_pipe_denial_on_either_side_wins_in_both_orders() {
        check_ready_permission_answers(pipe_prompt_policy()).await;
    }

    #[tokio::test]
    async fn d7_plain_tty_denial_on_either_side_wins_in_both_orders() {
        check_ready_permission_answers(interactive_tty_policy()).await;
    }

    #[tokio::test]
    async fn d7_plain_pipe_eof_with_ide_answer_closes_before_more_commands() {
        use runtime::message_stream::PermissionDecision;

        for eof in [true, false] {
            let (ide, mut client, _window) = open_live_events_channel().await;
            let _turn = ide.begin_turn();
            let mut renderer = super::Renderer::new(Vec::new(), plain_test_options());
            let (blocks, mut block_rx) = mpsc::channel(2);
            let (input, mut input_rx) = mpsc::channel(2);
            let mut state = super::TurnLoopState::new();
            let mut hooks = LiveChannelTestHooks::new(&ide);
            let policy = pipe_prompt_policy();
            let (prompt, mut answer) = test_permission_prompt(false);
            blocks.send(prompt_to_block(prompt)).await.unwrap();
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            client.respond_to_permission(state.pending_id.unwrap(), "deny").await.unwrap();
            if eof {
                input.send(super::InputEvent::Eof).await.unwrap();
            }
            drop(input);
            send_ide_steer(&mut client, "after EOF").await;
            send_ide_notice(&mut client, "late mail").await;
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
            assert_eq!(answer.try_recv(), Ok(PermissionDecision::Deny));
            assert!(state.exit_after && !state.input_open, "EOF was already read");
            for _ in 0..2 {
                assert_eq!(
                    step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                    ObservedStep::IdeCommand
                );
            }
            assert!(hooks.steered.is_empty() && hooks.notices.is_empty());
        }
    }

    async fn check_late_pipe_permission(explicit_exit: bool, stop: Option<IdeStopKind>) {
        use runtime::message_stream::PermissionDecision;

        let (ide, mut client, _window) = open_live_events_channel().await;
        let _turn = ide.begin_turn();
        let mut renderer = super::Renderer::new(Vec::new(), plain_test_options());
        let (blocks, mut block_rx) = mpsc::channel(2);
        let (input, mut input_rx) = mpsc::channel(2);
        let policy = pipe_prompt_policy();
        let mut state = super::TurnLoopState::new();
        let mut hooks = LiveChannelTestHooks::new(&ide);
        let close = if explicit_exit {
            super::InputEvent::submit("/exit".into())
        } else {
            super::InputEvent::Eof
        };
        input.send(close).await.unwrap();
        step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
        assert!(state.exit_after && !state.input_open);
        if let Some(kind) = stop {
            send_ide_stop(&ide, &mut client, kind).await;
        }
        let (prompt, mut answer) = test_permission_prompt(false);
        blocks.send(prompt_to_block(prompt)).await.unwrap();
        for _ in 0..=usize::from(stop.is_some()) {
            step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await;
        }
        let expected = if explicit_exit || stop.is_some() {
            PermissionDecision::Deny
        } else {
            PermissionDecision::AllowOnce
        };
        assert_eq!(answer.try_recv(), Ok(expected), "exit={explicit_exit}, stop={stop:?}");
        assert_eq!(hooks.cancelled, stop.is_some());
        assert_eq!(ide.live_prompts(), 0);
        assert!(state.pending.is_none());
    }

    #[tokio::test]
    async fn d7_plain_pipe_exit_is_not_unattended_eof() {
        check_late_pipe_permission(false, None).await;
        check_late_pipe_permission(true, None).await;
    }

    #[tokio::test]
    async fn d7_plain_pipe_ready_stop_prevents_unattended_approval_after_eof() {
        for stop in [IdeStopKind::CancelTurn, IdeStopKind::Close] {
            check_late_pipe_permission(false, Some(stop)).await;
        }
    }

    #[tokio::test]
    async fn d6_plain_pipe_queued_deny_beats_late_ide_approval_and_preserves_eof_policy() {
        use runtime::message_stream::PermissionDecision;

        let pipe_policy = pipe_prompt_policy();

        // Both arrival orders: queued pipe `n` + EOF must beat a ready IDE `allow_always`.
        for pipe_first in [true, false] {
            let (ide, mut ide_client, mut window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = LiveChannelTestHooks::new(&ide);

            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            block_tx
                .send(prompt_to_block(perm_prompt))
                .await
                .expect("queue pipe permission");
            assert_eq!(
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, pipe_policy, &mut renderer, &mut hooks).await,
                ObservedStep::Block
            );
            let prompt_id = state.pending_id.expect("registered pipe prompt id");
            if pipe_first {
                input_tx
                    .send(super::InputEvent::submit("n".to_string()))
                    .await
                    .expect("stage pipe n");
                input_tx.send(super::InputEvent::Eof).await.expect("stage pipe EOF");
                ide_client
                    .respond_to_permission(prompt_id, "allow_always")
                    .await
                    .expect("stage late IDE allow_always");
            } else {
                ide_client
                    .respond_to_permission(prompt_id, "allow_always")
                    .await
                    .expect("stage IDE allow_always");
                input_tx
                    .send(super::InputEvent::submit("n".to_string()))
                    .await
                    .expect("stage pipe n");
                input_tx.send(super::InputEvent::Eof).await.expect("stage pipe EOF");
            }

            assert_eq!(
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, pipe_policy, &mut renderer, &mut hooks).await,
                ObservedStep::Input
            );
            assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
            assert!(state.pending.is_none() && state.pending_id.is_none());
            assert_eq!(ide.live_prompts(), 0);
            assert_eq!(next_prompt_resolved(&mut window, prompt_id).await["by"], "pane");
            assert_not_waiting(&ide_client.respond_to_permission(prompt_id, "allow_always").await);

            assert_eq!(
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, pipe_policy, &mut renderer, &mut hooks).await,
                ObservedStep::Input
            );
            assert!(state.exit_after && !state.input_open);
            assert_eq!(state.early_pipe_denies, 0);
        }
    }

    #[tokio::test]
    async fn d6_plain_pipe_eof_preserves_ide_answer_or_unattended_policy() {
        use runtime::message_stream::PermissionDecision;

        let pipe_policy = pipe_prompt_policy();
        // Normal contrasts: pipe EOF-only without deny still yields to an already-submitted
        // IDE answer, and EOF-only with no IDE answer still uses unattended allow-once.
        for with_ide_answer in [true, false] {
            let (ide, mut ide_client, _window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = LiveChannelTestHooks::new(&ide);

            let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
            block_tx
                .send(prompt_to_block(perm_prompt))
                .await
                .expect("queue pipe permission");
            assert_eq!(
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, pipe_policy, &mut renderer, &mut hooks).await,
                ObservedStep::Block
            );
            let prompt_id = state.pending_id.expect("registered pipe prompt id");
            if with_ide_answer {
                ide_client
                    .respond_to_permission(prompt_id, "allow_once")
                    .await
                    .expect("stage IDE allow_once");
            }
            input_tx.send(super::InputEvent::Eof).await.expect("stage pipe EOF");

            if with_ide_answer {
                assert_eq!(
                    step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, pipe_policy, &mut renderer, &mut hooks).await,
                    ObservedStep::IdeAnswer
                );
                assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::AllowOnce));
                assert!(state.exit_after && !state.input_open);
            } else {
                assert_eq!(
                    step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, pipe_policy, &mut renderer, &mut hooks).await,
                    ObservedStep::Input
                );
                assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::AllowOnce));
            }
            assert!(state.exit_after && !state.input_open);
        }
    }

    #[tokio::test]
    async fn d6_plain_pipe_ide_stop_beats_ide_answer_in_both_orders_and_preserves_turn_done() {
        use runtime::message_stream::PermissionDecision;

        let pipe_policy = pipe_prompt_policy();

        for stop in [IdeStopKind::CancelTurn, IdeStopKind::Close] {
            for answer_first in [true, false] {
                let (ide, mut ide_client, mut window) = open_live_events_channel().await;
                let _turn_id = ide.begin_turn();
                let mut out = Vec::new();
                let mut renderer = super::Renderer::new(&mut out, plain_test_options());
                let (block_tx, mut block_rx) = mpsc::channel(4);
                let (input_tx, mut input_rx) = mpsc::channel(4);
                let mut state = super::TurnLoopState::new();
                let mut hooks = LiveChannelTestHooks::new(&ide);

                let (perm_prompt, mut perm_rx) = test_permission_prompt(false);
                block_tx
                    .send(prompt_to_block(perm_prompt))
                    .await
                    .expect("queue pipe permission");
                assert_eq!(
                    step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, pipe_policy, &mut renderer, &mut hooks).await,
                    ObservedStep::Block
                );
                let prompt_id = state.pending_id.expect("registered pipe prompt id");
                if answer_first {
                    ide_client
                        .respond_to_permission(prompt_id, "allow_once")
                        .await
                        .expect("stage IDE allow_once");
                    send_ide_stop(&ide, &mut ide_client, stop).await;
                    input_tx
                        .send(super::InputEvent::submit("n".to_string()))
                        .await
                        .expect("stage pipe n");
                } else {
                    input_tx
                        .send(super::InputEvent::submit("n".to_string()))
                        .await
                        .expect("stage pipe n");
                    send_ide_stop(&ide, &mut ide_client, stop).await;
                    ide_client
                        .respond_to_permission(prompt_id, "allow_always")
                        .await
                        .expect("stage late IDE allow_always");
                }

                // Actual TurnDone still beats stop, pipe input, and IDE answer.
                let mut ready_turn = std::future::ready(99_u8);
                assert!(matches!(
                    super::next_turn_event(
                        &mut ready_turn,
                        std::future::pending(),
                        &mut block_rx,
                        &mut input_rx,
                        Some(&ide),
                        &state,
                    )
                    .await,
                    super::TurnEvent::TurnDone(value) if *value == 99
                ));

                assert_eq!(
                    step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, pipe_policy, &mut renderer, &mut hooks).await,
                    ObservedStep::IdeCommand
                );
                assert_eq!(perm_rx.try_recv(), Ok(PermissionDecision::Deny));
                assert!(hooks.cancelled && state.pending.is_none() && state.pending_id.is_none());
                assert_eq!(ide.live_prompts(), 0);
                assert_eq!(next_prompt_resolved(&mut window, prompt_id).await["by"], "dismissed");
                assert_not_waiting(&ide_client.respond_to_permission(prompt_id, "allow_always").await);

                // The queued `n` was meant for the cancelled prompt and must not leak.
                assert_eq!(
                    step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, pipe_policy, &mut renderer, &mut hooks).await,
                    ObservedStep::Input
                );
                assert_eq!(state.early_pipe_denies, 0);
                assert!(hooks.steered.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn d6_plain_eof_and_exit_block_new_ide_steer_and_notice_on_tty_and_pipe() {
        use tokio::sync::oneshot::error::TryRecvError;

        #[derive(Clone, Copy)]
        enum CloseKind {
            Eof,
            Disconnect,
            BareExit,
        }

        for policy in [interactive_tty_policy(), pipe_prompt_policy()] {
            for close_kind in [CloseKind::Eof, CloseKind::Disconnect, CloseKind::BareExit] {
                let (ide, mut ide_client, _window) = open_live_events_channel().await;
                let _turn_id = ide.begin_turn();
                let mut out = Vec::new();
                let mut renderer = super::Renderer::new(&mut out, plain_test_options());
                let (_block_tx, mut block_rx) = mpsc::channel(4);
                let (input_tx, mut input_rx) = mpsc::channel(4);
                let mut input_tx = Some(input_tx);
                let mut state = super::TurnLoopState::new();
                let mut hooks = LiveChannelTestHooks::new(&ide);

                // Before EOF or `/exit`, both steer and notice still reach the running turn.
                send_ide_steer(&mut ide_client, "before-close").await;
                send_ide_notice(&mut ide_client, "notice-before-close").await;
                assert_eq!(
                    step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                    ObservedStep::IdeCommand
                );
                assert_eq!(
                    step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                    ObservedStep::IdeCommand
                );
                assert_eq!(hooks.steered, vec!["before-close".to_string()]);
                assert_eq!(hooks.notices, vec!["notice-before-close".to_string()]);

                let mut exit_continue_rx = None;
                match close_kind {
                    CloseKind::Eof => {
                        input_tx
                            .as_ref()
                            .expect("input sender")
                            .send(super::InputEvent::Eof)
                            .await
                            .expect("queue EOF");
                    }
                    CloseKind::Disconnect => {
                        drop(input_tx.take());
                    }
                    CloseKind::BareExit => {
                        let (gate, continue_rx) = super::ContinueReading::pair();
                        exit_continue_rx = Some(continue_rx);
                        input_tx
                            .as_ref()
                            .expect("input sender")
                            .send(super::InputEvent::Submit {
                                text: "/exit".to_string(),
                                continue_reading: Some(gate),
                            })
                            .await
                            .expect("queue /exit");
                    }
                }
                assert_eq!(
                    step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                    ObservedStep::Input
                );
                assert!(state.exit_after && !state.input_open);
                if let Some(mut continue_rx) = exit_continue_rx {
                    assert_eq!(continue_rx.try_recv(), Err(TryRecvError::Closed));
                }

                // After EOF or `/exit`, new steer and notice must not trigger new model work.
                send_ide_steer(&mut ide_client, "after-close").await;
                send_ide_notice(&mut ide_client, "notice-after-close").await;
                assert_eq!(
                    step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                    ObservedStep::IdeCommand
                );
                assert_eq!(
                    step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                    ObservedStep::IdeCommand
                );
                assert_eq!(hooks.steered, vec!["before-close".to_string()]);
                assert_eq!(hooks.notices, vec!["notice-before-close".to_string()]);

                // Stop still cancels the in-flight turn after exit is scheduled.
                send_ide_stop(&ide, &mut ide_client, IdeStopKind::CancelTurn).await;
                assert_eq!(
                    step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                    ObservedStep::IdeCommand
                );
                assert!(hooks.cancelled);
            }
        }
    }

    #[tokio::test]
    async fn d6_plain_cancelled_tty_question_skips_queued_answer_after_blank_or_invalid() {
        use std::ops::ControlFlow;
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = interactive_tty_policy();

        for (prefix, use_ctrl_c) in [("", false), ("   ", false), ("9", true)] {
            let (ide, mut ide_client, _window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = LiveChannelTestHooks::new(&ide);

            let (question_prompt, mut question_rx) = test_question_prompt();
            block_tx
                .send(prompt_to_block(question_prompt))
                .await
                .expect("queue question");
            assert_eq!(
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                ObservedStep::Block
            );

            let (gate, mut continue_rx) = super::ContinueReading::pair();
            input_tx
                .send(super::InputEvent::submit(prefix.to_string()))
                .await
                .expect("queue blank or invalid answer");
            input_tx
                .send(super::InputEvent::Submit {
                    text: "/rename draft".to_string(),
                    continue_reading: Some(gate),
                })
                .await
                .expect("queue valid question answer");

            if use_ctrl_c {
                assert_eq!(
                    step_live_turn_event_with_ctrl_c(
                        std::future::ready(()),
                        &mut block_rx,
                        &mut input_rx,
                        &mut state,
                        policy,
                        &mut renderer,
                        &mut hooks,
                    )
                    .await,
                    ObservedStep::Interrupt
                );
            } else {
                send_ide_stop(&ide, &mut ide_client, IdeStopKind::CancelTurn).await;
                assert_eq!(
                    step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                    ObservedStep::IdeCommand
                );
            }
            assert_eq!(question_rx.try_recv(), Err(TryRecvError::Closed));
            let mut idle_stale = state.stale_prompt.take();
            assert!(idle_stale.is_some());

            // Fresh input arriving after cancellation must stay intact.
            input_tx
                .send(super::InputEvent::submit("/rename real".to_string()))
                .await
                .expect("queue fresh idle command");

            assert!(matches!(
                super::consume_stale_prompt_input(input_rx.try_recv().ok(), &mut idle_stale),
                ControlFlow::Break(())
            ));
            assert!(idle_stale.is_some());
            assert!(matches!(
                super::consume_stale_prompt_input(input_rx.try_recv().ok(), &mut idle_stale),
                ControlFlow::Break(())
            ));
            assert_eq!(continue_rx.try_recv(), Ok(()));
            assert!(idle_stale.is_none());

            match super::consume_stale_prompt_input(input_rx.try_recv().ok(), &mut idle_stale) {
                ControlFlow::Continue(Some(super::InputEvent::Submit { text, .. })) => {
                    assert_eq!(text, "/rename real");
                }
                _ => panic!("fresh command after queued answer must be preserved"),
            }
        }
    }

    #[tokio::test]
    async fn d6_plain_cancelled_pipe_question_skips_queued_answer_and_preserves_fresh() {
        use std::ops::ControlFlow;
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = pipe_prompt_policy();

        for queued in [
            vec!["/rename draft"],
            vec!["", "/rename draft"],
            vec!["9", "/rename draft"],
        ] {
            let (ide, mut ide_client, _window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = LiveChannelTestHooks::new(&ide);

            let (question_prompt, mut question_rx) = test_question_prompt();
            block_tx
                .send(prompt_to_block(question_prompt))
                .await
                .expect("queue pipe question");
            assert_eq!(
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                ObservedStep::Block
            );

            let (gate, mut continue_rx) = super::ContinueReading::pair();
            let mut gate = Some(gate);
            for line in &queued {
                let continue_reading = (*line == "/rename draft").then(|| gate.take()).flatten();
                input_tx
                    .send(super::InputEvent::Submit {
                        text: (*line).to_string(),
                        continue_reading,
                    })
                    .await
                    .expect("queue pipe line");
            }

            send_ide_stop(&ide, &mut ide_client, IdeStopKind::CancelTurn).await;
            assert_eq!(
                step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await,
                ObservedStep::IdeCommand
            );
            assert_eq!(question_rx.try_recv(), Err(TryRecvError::Closed));
            let mut idle_stale = state.stale_prompt.take();
            assert!(idle_stale.is_some());

            input_tx
                .send(super::InputEvent::submit("/rename real".to_string()))
                .await
                .expect("queue fresh pipe command");

            for _ in &queued {
                assert!(matches!(
                    super::consume_stale_prompt_input(input_rx.try_recv().ok(), &mut idle_stale),
                    ControlFlow::Break(())
                ));
            }
            assert_eq!(continue_rx.try_recv(), Ok(()));
            assert!(idle_stale.is_none());

            match super::consume_stale_prompt_input(input_rx.try_recv().ok(), &mut idle_stale) {
                ControlFlow::Continue(Some(super::InputEvent::Submit { text, .. })) => {
                    assert_eq!(text, "/rename real");
                }
                _ => panic!("fresh pipe input after cancelled answer must be preserved"),
            }
        }
    }

    #[tokio::test]
    async fn d6_plain_cancelled_prompt_bounds_preserve_eof_disconnect_exit_and_person_only() {
        use std::ops::ControlFlow;

        let policy = interactive_tty_policy();

        // 1. Two queued blanks expire at the queued bound so fresh `/rename after` is preserved.
        {
            let (ide, mut ide_client, _window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = LiveChannelTestHooks::new(&ide);
            let (question_prompt, _rx) = test_question_prompt();
            block_tx.send(prompt_to_block(question_prompt)).await.expect("queue question");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Block);
            input_tx.send(super::InputEvent::submit(String::new())).await.expect("queue blank 1");
            input_tx.send(super::InputEvent::submit(String::new())).await.expect("queue blank 2");
            send_ide_stop(&ide, &mut ide_client, IdeStopKind::CancelTurn).await;
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::IdeCommand);
            let mut idle_stale = state.stale_prompt.take();
            input_tx.send(super::InputEvent::submit("/rename after".to_string())).await.expect("queue fresh");
            assert!(matches!(super::consume_stale_prompt_input(input_rx.try_recv().ok(), &mut idle_stale), ControlFlow::Break(())));
            assert!(matches!(super::consume_stale_prompt_input(input_rx.try_recv().ok(), &mut idle_stale), ControlFlow::Break(())));
            assert!(idle_stale.is_none());
            assert!(matches!(
                super::consume_stale_prompt_input(input_rx.try_recv().ok(), &mut idle_stale),
                ControlFlow::Continue(Some(super::InputEvent::Submit { text, .. })) if text == "/rename after"
            ));
        }

        // 2. Queued blank before EOF or disconnect preserves the close signal.
        for send_eof in [true, false] {
            let (ide, mut ide_client, _window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = LiveChannelTestHooks::new(&ide);
            let (question_prompt, _rx) = test_question_prompt();
            block_tx.send(prompt_to_block(question_prompt)).await.expect("queue question");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Block);
            input_tx.send(super::InputEvent::submit(String::new())).await.expect("queue blank");
            if send_eof {
                input_tx.send(super::InputEvent::Eof).await.expect("queue EOF");
            } else {
                drop(input_tx);
            }
            send_ide_stop(&ide, &mut ide_client, IdeStopKind::CancelTurn).await;
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::IdeCommand);
            let mut idle_stale = state.stale_prompt.take();
            assert!(matches!(super::consume_stale_prompt_input(input_rx.try_recv().ok(), &mut idle_stale), ControlFlow::Break(())));
            let close_step = super::consume_stale_prompt_input(input_rx.try_recv().ok(), &mut idle_stale);
            if send_eof {
                assert!(matches!(close_step, ControlFlow::Continue(Some(super::InputEvent::Eof))));
            } else {
                assert!(matches!(close_step, ControlFlow::Continue(None)));
            }
            assert!(idle_stale.is_none());
        }
    }

    #[tokio::test]
    async fn d6_plain_cancelled_person_only_prompt_preserves_fresh_and_exit_input() {
        use std::ops::ControlFlow;
        use tokio::sync::oneshot::error::TryRecvError;

        let policy = interactive_tty_policy();
        // Person-only permission skips blank then `o`; empty-queue cancel preserves fresh input;
        // unrelated `/exit` on permission keeps `ContinueReading` owned by caller.
        {
            let (ide, mut ide_client, _window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let mut hooks = LiveChannelTestHooks::new(&ide);
            let (person_prompt, _rx) = test_person_only_permission_prompt();
            block_tx.send(prompt_to_block(person_prompt)).await.expect("queue person-only");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Block);
            input_tx.send(super::InputEvent::submit(String::new())).await.expect("queue blank");
            input_tx.send(super::InputEvent::submit("o".to_string())).await.expect("queue o");
            send_ide_stop(&ide, &mut ide_client, IdeStopKind::CancelTurn).await;
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::IdeCommand);
            let mut idle_stale = state.stale_prompt.take();
            input_tx.send(super::InputEvent::submit("fresh-after".to_string())).await.expect("queue fresh");
            assert!(matches!(super::consume_stale_prompt_input(input_rx.try_recv().ok(), &mut idle_stale), ControlFlow::Break(())));
            assert!(matches!(super::consume_stale_prompt_input(input_rx.try_recv().ok(), &mut idle_stale), ControlFlow::Break(())));
            assert!(idle_stale.is_none());
            assert!(matches!(
                super::consume_stale_prompt_input(input_rx.try_recv().ok(), &mut idle_stale),
                ControlFlow::Continue(Some(super::InputEvent::Submit { text, .. })) if text == "fresh-after"
            ));

            let (perm_prompt, _perm_rx) = test_permission_prompt(false);
            let mut exit_stale = Some(super::CancelledPrompt::from_pending(&perm_prompt, 1));
            let (gate, mut continue_rx) = super::ContinueReading::pair();
            match super::consume_stale_prompt_input(
                Some(super::InputEvent::Submit {
                    text: "/exit".to_string(),
                    continue_reading: Some(gate),
                }),
                &mut exit_stale,
            ) {
                ControlFlow::Continue(Some(super::InputEvent::Submit {
                    text,
                    continue_reading,
                })) => {
                    assert_eq!(text, "/exit");
                    assert_eq!(continue_rx.try_recv(), Err(TryRecvError::Empty));
                    drop(continue_reading);
                    assert_eq!(continue_rx.try_recv(), Err(TryRecvError::Closed));
                }
                _ => panic!("unrelated /exit on permission must stay intact"),
            }
        }
    }

    #[tokio::test]
    async fn d6_plain_turn_done_with_ready_ctrl_c_preserves_immediate_autonomous_turn() {
        use runtime::message_stream::{BlockId, RenderBlock};

        let (ctrl_c_tx, mut ctrl_c_rx) = mpsc::channel::<()>(4);
        let (block_tx, mut block_rx) = mpsc::channel(4);
        let (_input_tx, mut input_rx) = mpsc::channel(4);

        // Turn 1 completes while a Ctrl-C is already ready on the shared listener.
        ctrl_c_tx
            .send(())
            .await
            .expect("stage Ctrl-C concurrent with TurnDone");
        let mut finished_turn = std::future::ready(11_u8);
        let state = super::TurnLoopState::new();
        assert!(matches!(
            super::next_turn_event(
                &mut finished_turn,
                async {
                    let _ = ctrl_c_rx.recv().await;
                },
                &mut block_rx,
                &mut input_rx,
                None,
                &state,
            )
            .await,
            super::TurnEvent::TurnDone(value) if *value == 11
        ));

        // An immediately started autonomous turn must not be killed by Turn 1's stale Ctrl-C.
        block_tx
            .send(RenderBlock::TextDelta {
                id: BlockId(77),
                text: "auto-step".to_string(),
                done: false,
            })
            .await
            .expect("queue autonomous block");
        let mut auto_turn = std::future::pending::<()>();
        let auto_state = super::TurnLoopState::new();
        assert!(matches!(
            super::next_turn_event(
                &mut auto_turn,
                async {
                    let _ = ctrl_c_rx.recv().await;
                },
                &mut block_rx,
                &mut input_rx,
                None,
                &auto_state,
            )
            .await,
            super::TurnEvent::Block(RenderBlock::TextDelta { text, .. }) if text == "auto-step"
        ));

        // Contrast: a fresh Ctrl-C delivered during the autonomous turn still cancels it.
        ctrl_c_tx.send(()).await.expect("send fresh Ctrl-C");
        block_tx
            .send(RenderBlock::TextDelta {
                id: BlockId(78),
                text: "after-fresh-ctrl-c".to_string(),
                done: false,
            })
            .await
            .expect("queue block behind fresh Ctrl-C");
        assert!(matches!(
            super::next_turn_event(
                &mut auto_turn,
                async {
                    let _ = ctrl_c_rx.recv().await;
                },
                &mut block_rx,
                &mut input_rx,
                None,
                &auto_state,
            )
            .await,
            super::TurnEvent::Interrupt
        ));
    }

    #[tokio::test]
    async fn d6_plain_retires_prompt_id_before_send_on_early_deny_and_direct_answer() {
        use std::cell::{Cell, RefCell};
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        // 1. Early pipe `n` must retire prompt_id before sending `Deny`.
        {
            let policy = pipe_prompt_policy();
            let (ide, mut ide_client, mut window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let (perm_prompt, perm_rx) = test_permission_prompt(false);
            let perm_rx = RefCell::new(perm_rx);
            let retired_before_send = Cell::new(false);
            let mut hooks = LiveChannelTestHooks::new(&ide);
            hooks.on_retire = Some(Box::new(|| {
                retired_before_send.set(
                    ide.live_prompts() == 0
                        && matches!(perm_rx.borrow_mut().try_recv(), Err(TryRecvError::Empty)),
                );
            }));

            input_tx.send(super::InputEvent::submit("n".to_string())).await.expect("queue early n");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Input);
            block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue delayed permission");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Block);
            assert!(retired_before_send.get(), "early pipe deny must retire prompt_id before send");
            assert_eq!(perm_rx.borrow_mut().try_recv(), Ok(PermissionDecision::Deny));
            let prompt_id = hooks.retired[0].0;
            assert_eq!(next_prompt_resolved(&mut window, prompt_id).await["by"], "pane");
            assert_not_waiting(&ide_client.respond_to_permission(prompt_id, "allow_always").await);
        }

        // 2. Direct pane permission answer: invalid key does not retire; `o` retires before send.
        {
            let policy = interactive_tty_policy();
            let (ide, mut ide_client, mut window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let (perm_prompt, perm_rx) = test_permission_prompt(false);
            let perm_rx = RefCell::new(perm_rx);
            let retired_before_send = Cell::new(false);
            let mut hooks = LiveChannelTestHooks::new(&ide);
            hooks.on_retire = Some(Box::new(|| {
                retired_before_send.set(
                    ide.live_prompts() == 0
                        && matches!(perm_rx.borrow_mut().try_recv(), Err(TryRecvError::Empty)),
                );
            }));

            block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue permission");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Block);
            let prompt_id = state.pending_id.expect("registered permission id");
            input_tx.send(super::InputEvent::submit("invalid".to_string())).await.expect("queue invalid");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Input);
            assert_eq!(ide.live_prompts(), 1);
            assert!(hooks.retired.is_empty());

            input_tx.send(super::InputEvent::submit("o".to_string())).await.expect("queue allow once");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Input);
            assert!(retired_before_send.get(), "direct permission answer must retire prompt_id before send");
            assert_eq!(perm_rx.borrow_mut().try_recv(), Ok(PermissionDecision::AllowOnce));
            assert_eq!(next_prompt_resolved(&mut window, prompt_id).await["by"], "pane");
            assert_not_waiting(&ide_client.respond_to_permission(prompt_id, "allow_always").await);
        }

        // 3. Direct pane question answer: blank does not retire; text retires before send.
        {
            let policy = interactive_tty_policy();
            let (ide, mut ide_client, mut window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let (question_prompt, question_rx) = test_question_prompt();
            let question_rx = RefCell::new(question_rx);
            let retired_before_send = Cell::new(false);
            let mut hooks = LiveChannelTestHooks::new(&ide);
            hooks.on_retire = Some(Box::new(|| {
                retired_before_send.set(
                    ide.live_prompts() == 0
                        && matches!(question_rx.borrow_mut().try_recv(), Err(TryRecvError::Empty)),
                );
            }));

            block_tx.send(prompt_to_block(question_prompt)).await.expect("queue question");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Block);
            let prompt_id = state.pending_id.expect("registered question id");
            input_tx.send(super::InputEvent::submit(String::new())).await.expect("queue blank");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Input);
            assert_eq!(ide.live_prompts(), 1);
            assert!(hooks.retired.is_empty());

            input_tx.send(super::InputEvent::submit("typed".to_string())).await.expect("queue answer");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, policy, &mut renderer, &mut hooks).await, ObservedStep::Input);
            assert!(retired_before_send.get(), "direct question answer must retire prompt_id before send");
            assert_eq!(question_rx.borrow_mut().try_recv(), Ok(vec!["typed".to_string()]));
            assert_eq!(next_prompt_resolved(&mut window, prompt_id).await["by"], "pane");
            assert_not_waiting(&send_ide_question(&mut ide_client, prompt_id, &["yes"]).await);
        }
    }

    #[tokio::test]
    async fn d6_plain_retires_prompt_id_before_send_on_autonomous_and_closed_tty() {
        use std::cell::{Cell, RefCell};
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        // 1. Autonomous turn retires prompt_id before dismissing permission and question.
        let auto_policy = super::TurnPromptPolicy {
            unattended: false,
            autonomous: true,
            permission_mode: core_types::PermissionMode::WorkspaceWrite,
        };
        {
            let (ide, mut ide_client, _window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (_block_tx, _block_rx) = mpsc::channel::<runtime::message_stream::RenderBlock>(4);
            let (_input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let (perm_prompt, perm_rx) = test_permission_prompt(false);
            let perm_rx = RefCell::new(perm_rx);
            let retired_before_send = Cell::new(false);
            let mut hooks = LiveChannelTestHooks::new(&ide);
            hooks.on_retire = Some(Box::new(|| {
                retired_before_send.set(
                    ide.live_prompts() == 0
                        && matches!(perm_rx.borrow_mut().try_recv(), Err(TryRecvError::Empty)),
                );
            }));
            assert_eq!(
                super::handle_turn_block(prompt_to_block(perm_prompt), &mut input_rx, &mut state, auto_policy, &mut renderer, &mut hooks),
                Some(super::PromptKind::Permission)
            );
            assert!(retired_before_send.get(), "autonomous permission must retire prompt_id before dismiss");
            assert_eq!(perm_rx.borrow_mut().try_recv(), Ok(PermissionDecision::Deny));
            assert_not_waiting(&ide_client.respond_to_permission(hooks.retired[0].0, "allow_always").await);
        }
        {
            let (ide, mut ide_client, _window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (_input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let (question_prompt, question_rx) = test_question_prompt();
            let question_rx = RefCell::new(question_rx);
            let retired_before_send = Cell::new(false);
            let mut hooks = LiveChannelTestHooks::new(&ide);
            hooks.on_retire = Some(Box::new(|| {
                retired_before_send.set(
                    ide.live_prompts() == 0
                        && matches!(question_rx.borrow_mut().try_recv(), Err(TryRecvError::Empty)),
                );
            }));
            assert_eq!(
                super::handle_turn_block(prompt_to_block(question_prompt), &mut input_rx, &mut state, auto_policy, &mut renderer, &mut hooks),
                Some(super::PromptKind::Question)
            );
            assert!(retired_before_send.get(), "autonomous question must retire prompt_id before dismiss");
            assert_eq!(question_rx.borrow_mut().try_recv(), Err(TryRecvError::Closed));
            assert_not_waiting(&send_ide_question(&mut ide_client, hooks.retired[0].0, &["yes"]).await);
        }
    }

    #[tokio::test]
    async fn d6_plain_retires_prompt_id_before_send_on_closed_tty() {
        use std::cell::{Cell, RefCell};
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        // Closed interactive TTY (EOF on parked permission + late question after `/exit`)
        // retires prompt_id before dismissing.
        let tty_policy = interactive_tty_policy();
        {
            let (ide, mut ide_client, _window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let (perm_prompt, perm_rx) = test_permission_prompt(false);
            let perm_rx = RefCell::new(perm_rx);
            let retired_before_send = Cell::new(false);
            let mut hooks = LiveChannelTestHooks::new(&ide);
            hooks.on_retire = Some(Box::new(|| {
                retired_before_send.set(
                    ide.live_prompts() == 0
                        && matches!(perm_rx.borrow_mut().try_recv(), Err(TryRecvError::Empty)),
                );
            }));
            block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue permission");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, tty_policy, &mut renderer, &mut hooks).await, ObservedStep::Block);
            let prompt_id = state.pending_id.expect("registered permission id");
            input_tx.send(super::InputEvent::Eof).await.expect("queue EOF");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, tty_policy, &mut renderer, &mut hooks).await, ObservedStep::Input);
            assert!(retired_before_send.get(), "closed TTY permission must retire prompt_id before dismiss");
            assert_eq!(perm_rx.borrow_mut().try_recv(), Ok(PermissionDecision::Deny));
            assert_not_waiting(&ide_client.respond_to_permission(prompt_id, "allow_always").await);
        }
        {
            let (ide, mut ide_client, _window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let (question_prompt, question_rx) = test_question_prompt();
            let question_rx = RefCell::new(question_rx);
            let retired_before_send = Cell::new(false);
            let mut hooks = LiveChannelTestHooks::new(&ide);
            hooks.on_retire = Some(Box::new(|| {
                retired_before_send.set(
                    ide.live_prompts() == 0
                        && matches!(question_rx.borrow_mut().try_recv(), Err(TryRecvError::Empty)),
                );
            }));
            input_tx.send(super::InputEvent::submit("/exit".to_string())).await.expect("queue /exit");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, tty_policy, &mut renderer, &mut hooks).await, ObservedStep::Input);
            block_tx.send(prompt_to_block(question_prompt)).await.expect("queue late question");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, tty_policy, &mut renderer, &mut hooks).await, ObservedStep::Block);
            assert!(retired_before_send.get(), "closed TTY late question must retire prompt_id before dismiss");
            assert_eq!(question_rx.borrow_mut().try_recv(), Err(TryRecvError::Closed));
            assert_not_waiting(&send_ide_question(&mut ide_client, hooks.retired[0].0, &["yes"]).await);
        }
    }

    #[tokio::test]
    async fn d6_plain_retires_prompt_id_before_send_on_unattended_and_ide_answer() {
        use std::cell::{Cell, RefCell};
        use runtime::message_stream::PermissionDecision;
        use tokio::sync::oneshot::error::TryRecvError;

        let pipe_policy = pipe_prompt_policy();

        // 1. Unattended pipe EOF retires prompt_id before sending AllowOnce / Deny / question dismiss.
        for person_only in [false, true] {
            let (ide, mut ide_client, _window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let (perm_prompt, perm_rx) = if person_only {
                test_person_only_permission_prompt()
            } else {
                test_permission_prompt(false)
            };
            let perm_rx = RefCell::new(perm_rx);
            let retired_before_send = Cell::new(false);
            let mut hooks = LiveChannelTestHooks::new(&ide);
            hooks.on_retire = Some(Box::new(|| {
                retired_before_send.set(
                    ide.live_prompts() == 0
                        && matches!(perm_rx.borrow_mut().try_recv(), Err(TryRecvError::Empty)),
                );
            }));

            input_tx.send(super::InputEvent::Eof).await.expect("queue EOF");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, pipe_policy, &mut renderer, &mut hooks).await, ObservedStep::Input);
            block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue unattended permission");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, pipe_policy, &mut renderer, &mut hooks).await, ObservedStep::Block);
            assert!(retired_before_send.get(), "unattended permission must retire prompt_id before send");
            let expected = if person_only {
                PermissionDecision::Deny
            } else {
                PermissionDecision::AllowOnce
            };
            assert_eq!(perm_rx.borrow_mut().try_recv(), Ok(expected));
            assert_not_waiting(&ide_client.respond_to_permission(hooks.retired[0].0, "allow_always").await);
        }

        // 2. IDE answer retires prompt_id before `resolve_pending` sends to responder.
        {
            let tty_policy = interactive_tty_policy();
            let (ide, mut ide_client, mut window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (_input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let (perm_prompt, perm_rx) = test_permission_prompt(false);
            let perm_rx = RefCell::new(perm_rx);
            let retired_before_send = Cell::new(false);
            let mut hooks = LiveChannelTestHooks::new(&ide);
            hooks.on_retire = Some(Box::new(|| {
                retired_before_send.set(
                    ide.live_prompts() == 0
                        && matches!(perm_rx.borrow_mut().try_recv(), Err(TryRecvError::Empty)),
                );
            }));

            block_tx.send(prompt_to_block(perm_prompt)).await.expect("queue permission");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, tty_policy, &mut renderer, &mut hooks).await, ObservedStep::Block);
            let prompt_id = state.pending_id.expect("registered permission id");
            ide_client.respond_to_permission(prompt_id, "allow_once").await.expect("send IDE allow_once");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, tty_policy, &mut renderer, &mut hooks).await, ObservedStep::IdeAnswer);
            assert!(retired_before_send.get(), "IDE permission answer must retire prompt_id before send");
            assert_eq!(perm_rx.borrow_mut().try_recv(), Ok(PermissionDecision::AllowOnce));
            assert_eq!(next_prompt_resolved(&mut window, prompt_id).await["by"], "ide");
        }
        {
            let tty_policy = interactive_tty_policy();
            let (ide, mut ide_client, mut window) = open_live_events_channel().await;
            let _turn_id = ide.begin_turn();
            let mut out = Vec::new();
            let mut renderer = super::Renderer::new(&mut out, plain_test_options());
            let (block_tx, mut block_rx) = mpsc::channel(4);
            let (_input_tx, mut input_rx) = mpsc::channel(4);
            let mut state = super::TurnLoopState::new();
            let (question_prompt, question_rx) = test_question_prompt();
            let question_rx = RefCell::new(question_rx);
            let retired_before_send = Cell::new(false);
            let mut hooks = LiveChannelTestHooks::new(&ide);
            hooks.on_retire = Some(Box::new(|| {
                retired_before_send.set(
                    ide.live_prompts() == 0
                        && matches!(question_rx.borrow_mut().try_recv(), Err(TryRecvError::Empty)),
                );
            }));

            block_tx.send(prompt_to_block(question_prompt)).await.expect("queue question");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, tty_policy, &mut renderer, &mut hooks).await, ObservedStep::Block);
            let prompt_id = state.pending_id.expect("registered question id");
            send_ide_question(&mut ide_client, prompt_id, &["yes"]).await.expect("send IDE question");
            assert_eq!(step_live_turn_event(&mut block_rx, &mut input_rx, &mut state, tty_policy, &mut renderer, &mut hooks).await, ObservedStep::IdeAnswer);
            assert!(retired_before_send.get(), "IDE question answer must retire prompt_id before send");
            assert_eq!(question_rx.borrow_mut().try_recv(), Ok(vec!["yes".to_string()]));
            assert_eq!(next_prompt_resolved(&mut window, prompt_id).await["by"], "ide");
        }
    }
}
