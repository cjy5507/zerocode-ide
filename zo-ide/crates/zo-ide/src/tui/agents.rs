//! Session-scoped in-process agent overview.
//!
//! This module owns only picker material and its tiny navigation state. The
//! shared [`Picker`] and freeform
//! [`Question`] remain the one renderer for model,
//! resume, permissions, questions, and agents; no second overlay grammar is
//! introduced here.

use std::sync::Arc;

use crate::session::subagent_progress::SubagentProgress;
use crate::status_format::now_unix;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use runtime::task_registry::{LiveBackgroundProcessCount, Task, TaskRegistry, TaskStatus};
use runtime::PermissionMode;

use super::ansi::Style;
use super::composer::Composer;
use super::shimmer::fmt_elapsed_compact;
use super::view::{Picker, PickerRow, Question, Tip};

const OUTPUT_LINES: usize = 24;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    List,
    Detail(String),
    Message(String),
    Stop(String),
    /// A shell's page, by its task id (t-167212).
    Shell(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    None,
    Close,
    Send { agent_id: String },
    Stop { agent_id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoticeLevel {
    Info,
    Warn,
    Error,
}

pub(crate) struct Effect {
    pub(crate) close: bool,
    pub(crate) remove_agent: Option<String>,
    pub(crate) notice: Option<(NoticeLevel, String)>,
}

impl Effect {
    fn none() -> Self {
        Self {
            close: false,
            remove_agent: None,
            notice: None,
        }
    }
}

/// Where the overview reads the session's `run_in_background` shells
/// (t-167212): the live list says which run, the task registry holds each
/// one's command and log. Both are the in-memory values the shell's watcher
/// keeps; reading them writes nothing anywhere.
#[derive(Clone, Default)]
pub(crate) struct ShellSource {
    pub(crate) live: LiveBackgroundProcessCount,
    pub(crate) tasks: Arc<TaskRegistry>,
}

/// One running shell, a row of the list after the agents.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shell {
    task_id: String,
    command: String,
    started_epoch: u64,
}

/// One open Alt+A overview. Snapshots are owned values refreshed by the
/// existing asynchronous watcher while a turn runs; the shells are read again
/// at each frame ([`Self::tend_shells`]).
pub(crate) struct Overview {
    agents: Vec<SubagentProgress>,
    shells: Vec<Shell>,
    stage: Stage,
    view: Picker,
    message: Option<Question>,
    composer: Composer,
    /// The session's agent registry: the store every stop and send below
    /// resolves the picked id in (t-2511).
    registry: std::sync::Arc<tools::AgentRegistry>,
    shell_source: ShellSource,
    /// Where the open shell page's rows began in its output at the last
    /// read, counted in lines; `None` when the registry had cut that log's
    /// head off, so no count lines up with an earlier one (t-167212).
    shell_start: Option<usize>,
    /// The selected row, or the agent whose page was open, has left by itself,
    /// so the cursor stands on a row nobody chose: `s` waits until the person
    /// moves it.
    unchosen: bool,
}

impl Overview {
    pub(crate) fn new(
        agents: Vec<SubagentProgress>,
        registry: std::sync::Arc<tools::AgentRegistry>,
        shell_source: ShellSource,
    ) -> Self {
        let shells = read_shells(&shell_source, &[]);
        let view = list_view(&agents, &shells, 0, now_unix());
        Self {
            agents,
            shells,
            stage: Stage::List,
            view,
            message: None,
            composer: Composer::new(),
            registry,
            shell_source,
            shell_start: None,
            unchosen: false,
        }
    }

    /// Read the session's shells again: a shell that ended leaves the list,
    /// as it leaves the run list under the prompt, and an open shell's page
    /// takes its newest output, how long it has run, and how it ended. The
    /// page of a shell that ended stays until the person leaves it.
    pub(crate) fn tend_shells(&mut self) {
        let selected_id = self.selected_id();
        self.shells = read_shells(&self.shell_source, &self.shells);
        match self.stage.clone() {
            Stage::List => self.read_list_again(selected_id.as_deref(), self.view.selected),
            Stage::Shell(task_id) => {
                // The page follows the output while its newest line is in
                // view; scrolled back, it stays on the line the person put
                // it on (`shell_view`). A task the registry no longer holds
                // leaves the page as it was.
                let follows = self.view.selected + 1 >= self.view.rows.len();
                if let Some(task) = self.shell_source.tasks.get(&task_id) {
                    let kept = (!follows).then_some((self.view.selected, self.shell_start));
                    (self.view, self.shell_start) = shell_view(Some(&task), now_unix(), kept);
                }
            }
            Stage::Detail(_) | Stage::Message(_) | Stage::Stop(_) => {}
        }
    }

    pub(crate) fn picker(&self) -> Option<&Picker> {
        (!matches!(self.stage, Stage::Message(_))).then_some(&self.view)
    }

    pub(crate) fn question(&self) -> Option<&Question> {
        self.message.as_ref()
    }

    pub(crate) fn composer(&self) -> Option<&Composer> {
        self.is_message().then_some(&self.composer)
    }

    fn is_message(&self) -> bool {
        matches!(self.stage, Stage::Message(_))
    }

    /// Paste into the message composer, returning whether the overview owned
    /// the event. Agent messages are deliberately one line and never turn a
    /// pasted image path into an attachment.
    pub(crate) fn paste(&mut self, text: &str) -> bool {
        if !self.is_message() {
            return false;
        }
        self.composer.insert_str(&one_line(text));
        true
    }

    pub(crate) fn key(
        &mut self,
        key: KeyEvent,
        session_id: &str,
        permission_mode: PermissionMode,
    ) -> Effect {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if is_open_key(&key) {
            return Effect {
                close: true,
                ..Effect::none()
            };
        }
        if self.is_message() {
            return self.message_key(key, session_id, permission_mode);
        }

        let mut action = Action::None;
        match key.code {
            KeyCode::Up | KeyCode::Char('k') if !control && !alt => self.up(),
            KeyCode::Down | KeyCode::Char('j') if !control && !alt => self.down(),
            KeyCode::Char(ch) if ch.is_ascii_digit() && !control && !alt => {
                let digit = ch.to_digit(10).unwrap_or(0) as usize;
                self.select_number(digit);
            }
            KeyCode::Enter => action = self.enter(),
            KeyCode::Char('m') if !control && !alt => self.begin_message(),
            KeyCode::Char('s') if !control && !alt => self.begin_stop(),
            KeyCode::Esc => {
                if self.back() {
                    action = Action::Close;
                }
            }
            KeyCode::Char('c') if control => {
                if self.back() {
                    action = Action::Close;
                }
            }
            _ => {}
        }
        self.handle_action(action, session_id)
    }

    fn message_key(
        &mut self,
        key: KeyEvent,
        session_id: &str,
        permission_mode: PermissionMode,
    ) -> Effect {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Esc => {
                self.back();
                Effect::none()
            }
            KeyCode::Char('c') if control => {
                self.back();
                Effect::none()
            }
            KeyCode::Enter => self.send_message(session_id, permission_mode),
            KeyCode::Char('u') if control => {
                self.composer.kill_to_start();
                Effect::none()
            }
            KeyCode::Char('k') if control => {
                self.composer.kill_to_end();
                Effect::none()
            }
            KeyCode::Char('w') if control => {
                self.composer.kill_word_left();
                Effect::none()
            }
            KeyCode::Char('a') if control => {
                self.composer.home();
                Effect::none()
            }
            KeyCode::Char('e') if control => {
                self.composer.end();
                Effect::none()
            }
            KeyCode::Char(ch) if !control && !alt => {
                self.composer.insert_char(ch);
                Effect::none()
            }
            KeyCode::Backspace => {
                self.composer.backspace();
                Effect::none()
            }
            KeyCode::Delete => {
                self.composer.delete();
                Effect::none()
            }
            KeyCode::Left if control => {
                self.composer.word_left();
                Effect::none()
            }
            KeyCode::Right if control => {
                self.composer.word_right();
                Effect::none()
            }
            KeyCode::Left => {
                self.composer.left();
                Effect::none()
            }
            KeyCode::Right => {
                self.composer.right();
                Effect::none()
            }
            KeyCode::Home => {
                self.composer.home();
                Effect::none()
            }
            KeyCode::End => {
                self.composer.end();
                Effect::none()
            }
            KeyCode::Up => {
                self.composer.history_prev();
                Effect::none()
            }
            KeyCode::Down => {
                self.composer.history_next();
                Effect::none()
            }
            _ => Effect::none(),
        }
    }

    fn send_message(&mut self, session_id: &str, permission_mode: PermissionMode) -> Effect {
        let message = one_line(&self.composer.submit().text);
        if message.is_empty() {
            return Effect::none();
        }
        let Stage::Message(agent_id) = self.stage.clone() else {
            return Effect::none();
        };
        let outcome = tools::send_agent_message_for_session(
            &self.registry,
            &agent_id,
            &message,
            session_id,
            Some(permission_mode),
        );
        self.return_to_detail(&agent_id);
        let (level, text) = match outcome {
            tools::AgentSendOutcome::Steered { name } => (
                NoticeLevel::Info,
                format!("message sent to {name} · reply arrives with its result"),
            ),
            tools::AgentSendOutcome::Resumed { name } => (
                NoticeLevel::Info,
                format!("{name} finished before delivery · resumed with its context"),
            ),
            tools::AgentSendOutcome::NotFound => (
                NoticeLevel::Warn,
                "agent is no longer available".to_string(),
            ),
            tools::AgentSendOutcome::NotOwned { name } => (
                NoticeLevel::Error,
                format!("refused to message {name}: it is not owned by this session"),
            ),
            tools::AgentSendOutcome::Unreachable { name } => (
                NoticeLevel::Warn,
                format!("{name} is running but its steering queue is unreachable"),
            ),
            tools::AgentSendOutcome::Failed { name, error } => (
                NoticeLevel::Error,
                format!("could not message {name}: {error}"),
            ),
        };
        Effect {
            notice: Some((level, text)),
            ..Effect::none()
        }
    }

    fn handle_action(&mut self, action: Action, session_id: &str) -> Effect {
        match action {
            Action::None | Action::Send { .. } => Effect::none(),
            Action::Close => Effect {
                close: true,
                ..Effect::none()
            },
            Action::Stop { agent_id } => {
                let outcome = tools::stop_agent_for_session(
                    &self.registry,
                    &agent_id,
                    session_id,
                    "stopped by user from agents overview",
                );
                let (level, text, removed) = match outcome {
                    tools::AgentStopOutcome::Stopped { name } => {
                        (NoticeLevel::Info, format!("stopped {name}"), true)
                    }
                    // An idle pane teammate took the door over its channel.
                    tools::AgentStopOutcome::Closed { name } => {
                        (NoticeLevel::Info, format!("closed {name}"), true)
                    }
                    tools::AgentStopOutcome::AlreadyFinished { name, status } => (
                        NoticeLevel::Info,
                        format!("{name} already finished ({status})"),
                        true,
                    ),
                    tools::AgentStopOutcome::NotFound => (
                        NoticeLevel::Warn,
                        "agent is no longer available".to_string(),
                        true,
                    ),
                    tools::AgentStopOutcome::NotOwned { name } => (
                        NoticeLevel::Error,
                        format!("refused to stop {name}: ownership could not be proven"),
                        false,
                    ),
                    tools::AgentStopOutcome::Unreachable { name } => (
                        NoticeLevel::Warn,
                        format!("refused to stop {name}: its live generation is unreachable"),
                        false,
                    ),
                    tools::AgentStopOutcome::Failed { name, error } => (
                        NoticeLevel::Error,
                        format!("could not stop {name}: {error}"),
                        false,
                    ),
                };
                if removed {
                    self.agents.retain(|agent| agent.agent_id != agent_id);
                    self.show_list();
                }
                Effect {
                    remove_agent: removed.then_some(agent_id),
                    notice: Some((level, text)),
                    ..Effect::none()
                }
            }
        }
    }

    pub(crate) fn refresh(&mut self, agents: Vec<SubagentProgress>) {
        let selected_id = match &self.stage {
            Stage::List => self.selected_id(),
            Stage::Detail(id) | Stage::Message(id) | Stage::Stop(id) | Stage::Shell(id) => Some(id.clone()),
        };
        self.agents = agents;
        match self.stage.clone() {
            Stage::List => self.read_list_again(selected_id.as_deref(), 0),
            Stage::Detail(id) => {
                if let Some(agent) = self.agent(&id) {
                    self.view = detail_view(agent, self.view.selected);
                } else {
                    self.show_list();
                    self.read_list_again(Some(&id), 0);
                }
            }
            Stage::Stop(id) => {
                if self.agent(&id).is_none() {
                    self.show_list();
                }
            }
            // A message may race completion. Keep the target: the engine's
            // existing SendMessage contract resumes a just-finished agent with
            // its transcript intact. A shell's page is not the agents' to move.
            Stage::Message(_) | Stage::Shell(_) => {}
        }
    }

    /// The list with the cursor on the row `selected_id` still, or, once that
    /// row has left, at `otherwise`.
    fn read_list_again(&mut self, selected_id: Option<&str>, otherwise: usize) {
        let at = selected_id.and_then(|id| self.index_of(id));
        self.unchosen |= selected_id.is_some() && at.is_none();
        self.view = list_view(&self.agents, &self.shells, at.unwrap_or(otherwise), now_unix());
        if self.unchosen {
            self.view.footer = format!("up/down select · {OPEN_KEY_LABEL}/esc close");
        }
    }

    fn up(&mut self) {
        self.view.up();
        self.name_the_rows_keys();
    }

    fn down(&mut self) {
        self.view.down();
        self.name_the_rows_keys();
    }

    fn select_number(&mut self, digit: usize) -> bool {
        let selected = self.view.select_number(digit);
        self.name_the_rows_keys();
        selected
    }

    /// The list's footer says what the keys do to the row under the cursor:
    /// a shell is opened, read and stopped, never messaged.
    fn name_the_rows_keys(&mut self) {
        if self.stage == Stage::List {
            self.unchosen = false;
            self.view.footer = list_footer(self.view.selected >= self.agents.len() && !self.shells.is_empty());
        }
    }

    /// Row `id` opened as Enter opens it — a helper's detail, a shell's page
    /// (t-167212: the window's click on that row of the run list). `false`,
    /// and the list as it was, when the list does not hold `id`.
    pub(crate) fn open(&mut self, id: &str) -> bool {
        let Some(at) = self.index_of(id) else {
            return false;
        };
        self.view.selected = at;
        self.enter();
        true
    }

    fn enter(&mut self) -> Action {
        match self.stage.clone() {
            Stage::List => {
                if let Some(agent) = self.agents.get(self.view.selected) {
                    let id = agent.agent_id.clone();
                    self.view = detail_view(agent, 0);
                    self.stage = Stage::Detail(id);
                } else if let Some(shell) = self.view.selected.checked_sub(self.agents.len()).and_then(|at| self.shells.get(at)) {
                    let task_id = shell.task_id.clone();
                    (self.view, self.shell_start) = shell_view(self.shell_source.tasks.get(&task_id).as_ref(), now_unix(), None);
                    self.stage = Stage::Shell(task_id);
                }
                Action::None
            }
            Stage::Detail(_) | Stage::Shell(_) => Action::None,
            Stage::Message(agent_id) => Action::Send { agent_id },
            Stage::Stop(agent_id) => {
                if self.view.selected == 1 {
                    self.return_to_detail(&agent_id);
                    Action::Stop { agent_id }
                } else {
                    self.return_to_detail(&agent_id);
                    Action::None
                }
            }
        }
    }

    fn begin_message(&mut self) {
        let agent_id = match &self.stage {
            Stage::Detail(id) => id.clone(),
            Stage::List => {
                let Some(agent) = self.agents.get(self.view.selected) else {
                    return;
                };
                agent.agent_id.clone()
            }
            Stage::Message(_) | Stage::Stop(_) | Stage::Shell(_) => return,
        };
        let Some(agent) = self.agent(&agent_id) else {
            self.show_list();
            return;
        };
        let label = agent.label.clone();
        self.composer.clear();
        self.message = Some(message_question(&label));
        self.stage = Stage::Message(agent_id);
    }

    fn begin_stop(&mut self) {
        if self.unchosen && self.stage == Stage::List {
            return;
        }
        let agent_id = match &self.stage {
            Stage::Detail(id) => id.clone(),
            Stage::List => {
                let Some(agent) = self.agents.get(self.view.selected) else {
                    self.stop_shell();
                    return;
                };
                agent.agent_id.clone()
            }
            Stage::Shell(_) => {
                self.stop_shell();
                return;
            }
            Stage::Message(_) | Stage::Stop(_) => return,
        };
        let Some(agent) = self.agent(&agent_id) else {
            self.show_list();
            return;
        };
        self.view = stop_view(&agent.label);
        self.stage = Stage::Stop(agent_id);
    }

    /// End the shell under the cursor, or the open page's, as `TaskStop` ends
    /// it. No question comes first: the command can be run again. Its page
    /// stands open to say so, and a second press there finds no other shell.
    fn stop_shell(&mut self) {
        self.enter();
        if let Stage::Shell(task_id) = &self.stage {
            let _ = self.shell_source.tasks.stop(task_id);
            self.tend_shells();
        }
    }

    /// Move one level back. Returns `true` when the whole overview should close.
    fn back(&mut self) -> bool {
        match self.stage.clone() {
            Stage::List => true,
            Stage::Detail(_) | Stage::Shell(_) => {
                self.show_list();
                false
            }
            Stage::Message(agent_id) | Stage::Stop(agent_id) => {
                self.return_to_detail(&agent_id);
                false
            }
        }
    }

    fn return_to_detail(&mut self, agent_id: &str) {
        self.composer.clear();
        self.message = None;
        if let Some(agent) = self.agent(agent_id) {
            self.view = detail_view(agent, 0);
            self.stage = Stage::Detail(agent_id.to_string());
        } else {
            self.show_list();
        }
    }

    fn show_list(&mut self) {
        self.composer.clear();
        self.message = None;
        self.stage = Stage::List;
        self.unchosen = false;
        self.view = list_view(&self.agents, &self.shells, 0, now_unix());
    }

    fn agent(&self, id: &str) -> Option<&SubagentProgress> {
        self.agents.iter().find(|agent| agent.agent_id == id)
    }

    /// The list's row under the cursor, by its agent's id or its shell's task id.
    fn selected_id(&self) -> Option<String> {
        let at = self.view.selected;
        self.agents.get(at).map(|agent| agent.agent_id.clone()).or_else(|| {
            let shell = self.shells.get(at.checked_sub(self.agents.len())?)?;
            Some(shell.task_id.clone())
        })
    }

    fn index_of(&self, id: &str) -> Option<usize> {
        self.agents.iter().position(|agent| agent.agent_id == id).or_else(|| {
            let at = self.shells.iter().position(|shell| shell.task_id == id)?;
            Some(self.agents.len() + at)
        })
    }
}

/// How the footers and the `?` card write the `is_open_key` chord.
pub use super::keymap::KEY_AGENTS as OPEN_KEY_LABEL;

/// Codex's fixed Open Agents binding (`alt+a`). Control is explicitly excluded
/// so a combined chord cannot steal Ctrl+A from composer home navigation.
pub(crate) fn is_open_key(key: &KeyEvent) -> bool {
    use super::keymap::{match_shortcut, Action};
    match_shortcut(key, false, false) == Some(Action::OpenAgents)
}

fn execution_badge(agent: &SubagentProgress) -> &'static str {
    if agent.ledger {
        "[tab]"
    } else if agent.pane.is_some() {
        "[pane]"
    } else {
        "[inline]"
    }
}

fn status_glyph(agent: &SubagentProgress) -> &'static str {
    if agent.ledger_stop.is_some() || agent.may_be_stuck() {
        "⚠"
    } else {
        "⠋"
    }
}

fn list_row_description(agent: &SubagentProgress) -> String {
    let mut parts = vec![execution_badge(agent).to_string()];
    if let Some((kind, ago)) = agent.ledger_stop.as_ref() {
        parts.push(crate::tui::strings::ledger_stop(kind, *ago));
    } else {
        let activity = clean(&agent.activity);
        if !activity.is_empty() {
            parts.push(activity);
        }
    }
    if agent.tool_calls > 0 {
        parts.push(format!(
            "{} {}",
            agent.tool_calls,
            if agent.tool_calls == 1 { "tool" } else { "tools" }
        ));
    }
    parts.push(fmt_elapsed_compact(agent.elapsed.as_secs()));
    parts.join(" · ")
}

/// The list: the agents, then the shells (t-167212). With no shell running it
/// is the agents' list as it always was, word for word.
fn list_view(agents: &[SubagentProgress], shells: &[Shell], selected: usize, now: u64) -> Picker {
    let mut rows: Vec<PickerRow> = agents
        .iter()
        .map(|agent| PickerRow {
            label: format!("{} {}", status_glyph(agent), clean(&agent.label)),
            description: list_row_description(agent),
            ..PickerRow::default()
        })
        .collect();
    rows.extend(shells.iter().map(|shell| PickerRow {
        label: format!("$ {}", clean(first_line(&shell.command))),
        description: format!(
            "{} · running",
            fmt_elapsed_compact(now.saturating_sub(shell.started_epoch))
        ),
        ..PickerRow::default()
    }));
    let selected = selected.min(rows.len().saturating_sub(1));
    let (title, note) = match (agents.len(), shells.len()) {
        (0, 0) => ("Running agents", "No running agents in this session.".to_string()),
        (helpers, 0) => ("Running agents", format!("{helpers} running in this session")),
        (0, running) => ("Running shells", format!("{} running in this session", counted(running, "shell"))),
        (helpers, running) => (
            "Running agents and shells",
            format!("{} · {} running in this session", counted(helpers, "agent"), counted(running, "shell")),
        ),
    };
    Picker {
        title: title.to_string(),
        title_style: Style::new().bold(),
        note,
        note_effort: None,
        rows,
        selected,
        footer: list_footer(selected >= agents.len() && !shells.is_empty()),
        preview: Vec::new(),
        highlight_selected_row: false,
    }
}

fn list_footer(shell_selected: bool) -> String {
    if shell_selected {
        format!("enter output · s stop · {OPEN_KEY_LABEL}/esc close")
    } else {
        format!("enter details · m message · s stop · {OPEN_KEY_LABEL}/esc close")
    }
}

fn counted(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

fn first_line(text: &str) -> &str {
    text.lines().find(|line| !line.trim().is_empty()).unwrap_or(text).trim()
}

/// The session's running shells, oldest first. A shell already listed keeps
/// the command it was read with; a new one's command is read from its task
/// once (the live list names every bash shell `background bash`).
fn read_shells(source: &ShellSource, known: &[Shell]) -> Vec<Shell> {
    source
        .live
        .snapshot()
        .into_iter()
        .map(|live| {
            let command = known
                .iter()
                .find(|shell| shell.task_id == live.task_id)
                .map(|shell| shell.command.clone())
                .or_else(|| source.tasks.get(&live.task_id).map(|task| task.prompt))
                .unwrap_or(live.label);
            Shell {
                task_id: live.task_id,
                command,
                started_epoch: live.started_epoch,
            }
        })
        .collect()
}

/// One shell's page (t-167212): its command, how long it has run and whether
/// it still runs — `ended · exit N` once it has ended — then the end of its
/// output, opened on the newest line. `kept` is a page scrolled back: the
/// row it stands on and where its rows began in the output at that read.
/// The page keeps that line, on the row it has moved up to, or on the first
/// row once the line has left the page; with no count to line up (a log the
/// registry cut) it keeps the row. Returns the page and where its rows begin
/// in the output, `None` for a cut log. Drawn on the screen only: nothing
/// here is recorded or sent.
fn shell_view(task: Option<&Task>, now: u64, kept: Option<(usize, Option<usize>)>) -> (Picker, Option<usize>) {
    let log = task.map_or("", |task| task.output.as_str());
    // A log over the registry's cap has lost its `$ command` head: its tail
    // is shown as the registry holds it.
    let parsed = runtime::background_log::parse(log);
    let whole = parsed.is_some();
    let output = parsed.map_or_else(|| log.to_string(), |log| log.output);
    let lines: Vec<&str> = output.lines().collect();
    let start = lines.len().saturating_sub(OUTPUT_LINES);
    let mut rows: Vec<PickerRow> = lines[start..]
        .iter()
        .enumerate()
        .map(|(index, line)| PickerRow {
            label: if index == 0 { "output" } else { "" }.to_string(),
            description: clean(line),
            ..PickerRow::default()
        })
        .collect();
    let running = task.is_some_and(|task| matches!(task.status, TaskStatus::Created | TaskStatus::Running));
    if rows.is_empty() {
        rows.push(PickerRow {
            label: "output".to_string(),
            description: if running { "No output yet." } else { "No output." }.to_string(),
            ..PickerRow::default()
        });
    }
    let (ran, state) = match task {
        Some(task) if running => (now.saturating_sub(task.created_at), "running".to_string()),
        Some(task) => (
            task.updated_at.saturating_sub(task.created_at),
            match (task.status, task.exit_code) {
                (TaskStatus::Stopped, _) => "stopped".to_string(),
                (_, Some(code)) => format!("ended · exit {code}"),
                (_, None) => "ended".to_string(),
            },
        ),
        None => (0, "ended".to_string()),
    };
    let last = rows.len() - 1;
    let selected = match kept {
        None => last,
        Some((row, Some(was))) if whole => (was + row).saturating_sub(start),
        Some((row, _)) => row,
    };
    let page = Picker {
        title: clean(first_line(task.map_or("", |task| task.prompt.as_str()))),
        title_style: Style::new().bold(),
        note: format!("shell · {} · {state}", fmt_elapsed_compact(ran)),
        note_effort: None,
        selected: selected.min(last),
        rows,
        footer: if running { "s stop · up/down scroll · esc back" } else { "up/down scroll · esc back" }.to_string(),
        preview: Vec::new(),
        highlight_selected_row: false,
    };
    (page, whole.then_some(start))
}

fn detail_view(agent: &SubagentProgress, selected: usize) -> Picker {
    let mut rows = vec![
        PickerRow {
            label: "mode".to_string(),
            description: execution_badge(agent).to_string(),
            ..PickerRow::default()
        },
        PickerRow {
            label: "activity".to_string(),
            description: clean(&agent.activity),
            ..PickerRow::default()
        },
    ];
    // What the last message to this helper came to (t-2513 §2.3) — the same
    // word the `SendMessage` result and the `subagents` frame carry.
    if let Some(record) = agent.last_receipt.as_ref() {
        rows.push(PickerRow {
            label: "message".to_string(),
            description: match record.reason.as_deref() {
                Some(reason) => format!("{} · {}", record.receipt.as_str(), clean(reason)),
                None => record.receipt.as_str().to_string(),
            },
            ..PickerRow::default()
        });
    }
    rows.extend(agent.recent_tools.iter().map(|tool| PickerRow {
        label: "tool".to_string(),
        description: clean(tool),
        ..PickerRow::default()
    }));
    let output: Vec<&str> = agent.output_tail.lines().collect();
    if output.is_empty() {
        rows.push(PickerRow {
            label: "output".to_string(),
            description: "No streamed text yet.".to_string(),
            ..PickerRow::default()
        });
    } else {
        let start = output.len().saturating_sub(OUTPUT_LINES);
        rows.extend(output[start..].iter().enumerate().map(|(index, line)| {
            PickerRow {
                label: if index == 0 { "output" } else { "" }.to_string(),
                description: clean(line),
                ..PickerRow::default()
            }
        }));
    }
    let model = agent
        .model
        .as_deref()
        .map_or_else(|| "inherited model".to_string(), clean);
    Picker {
        title: clean(&agent.label),
        title_style: Style::new().bold(),
        note: format!(
            "{model} · {} · {}",
            fmt_elapsed_compact(agent.elapsed.as_secs()),
            clean(&agent.agent_id)
        ),
        note_effort: None,
        selected: selected.min(rows.len().saturating_sub(1)),
        rows,
        footer: "m message · s stop · up/down scroll · esc agents".to_string(),
        preview: Vec::new(),
        highlight_selected_row: false,
    }
}

fn stop_view(label: &str) -> Picker {
    Picker {
        title: format!("Stop {}?", clean(label)),
        title_style: Style::new().bold(),
        note: "Only a live agent owned by this session and zo process can be stopped.".to_string(),
        note_effort: None,
        rows: vec![
            PickerRow {
                label: "Keep running".to_string(),
                description: "Return without changing the agent.".to_string(),
                ..PickerRow::default()
            },
            PickerRow {
                label: "Stop agent".to_string(),
                description: "Cooperatively cancel this agent only.".to_string(),
                ..PickerRow::default()
            },
        ],
        selected: 0,
        footer: "enter confirm · esc details".to_string(),
        preview: Vec::new(),
        highlight_selected_row: false,
    }
}

/// The tips under the line typed to an agent.
const MESSAGE_TIPS: &[Tip] = &[Tip::highlighted("enter to send"), Tip::new("esc to return")];

fn message_question(label: &str) -> Question {
    Question {
        progress: format!("Message to {}", clean(label)),
        question: "Send one line to this agent's current context.".to_string(),
        rows: Vec::new(),
        selected: 0,
        checked: Vec::new(),
        other_index: None,
        other_input: false,
        draft: String::new(),
        next_row: None,
        own_answer: None,
        tips: MESSAGE_TIPS,
        call: super::view::QuestionCall::default(),
    }
}

fn clean(text: &str) -> String {
    crate::util::ansi::sanitize_inline(text)
}

/// Collapse pasted/newline-rich text to the viewer's promised one-line send.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    fn test_registry() -> std::sync::Arc<tools::AgentRegistry> {
        tools::AgentRegistry::at_root_for_tests("session-test", std::path::Path::new("/tmp"))
    }

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use runtime::PermissionMode;

    use super::{detail_view, list_view, one_line, stop_view, Action, Overview, ShellSource};
    use crate::session::subagent_progress::SubagentProgress;

    fn agent(id: &str, label: &str) -> SubagentProgress {
        SubagentProgress {
            agent_id: id.to_string(),
            tool_call_id: None,
            label: label.to_string(),
            model: Some("gpt-5.6-sol".to_string()),
            effort: None,
            activity: "read_file · src/main.rs".to_string(),
            recent_tools: vec!["grep_search · auth".to_string()],
            tool_calls: 0,
            output_tail: "first finding\nsecond finding".to_string(),
            started_epoch: 1_000,
            elapsed: Duration::from_secs(65),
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
    fn list_opens_detail_and_reuses_picker_rows_for_live_output() {
        let mut overview = Overview::new(vec![agent("agent-1", "scout")], test_registry(), ShellSource::default());
        assert_eq!(overview.picker().expect("list").title, "Running agents");
        assert_eq!(overview.enter(), Action::None);
        let detail = overview.picker().expect("detail");
        assert_eq!(detail.title, "scout");
        assert!(detail.rows.iter().any(|row| row.label == "activity"));
        assert!(detail.rows.iter().any(|row| row.description == "second finding"));
    }

    #[test]
    fn message_and_stop_are_explicit_detail_actions() {
        let mut overview = Overview::new(vec![agent("agent-1", "scout")], test_registry(), ShellSource::default());
        overview.enter();
        overview.begin_message();
        assert!(overview.picker().is_none());
        assert!(overview.question().is_some());
        assert_eq!(
            overview.enter(),
            Action::Send {
                agent_id: "agent-1".to_string(),
            }
        );
        overview.return_to_detail("agent-1");
        overview.begin_stop();
        assert_eq!(overview.enter(), Action::None, "safe default keeps running");
        overview.begin_stop();
        overview.down();
        assert_eq!(
            overview.enter(),
            Action::Stop {
                agent_id: "agent-1".to_string(),
            }
        );
    }

    #[test]
    fn human_message_is_one_line() {
        assert_eq!(one_line("  focus here\nthen answer  "), "focus here then answer");
    }

    #[test]
    fn picker_titles_are_bold_without_a_cyan_foreground() {
        let progress = agent("agent-1", "scout");
        let styles = [
            list_view(std::slice::from_ref(&progress), &[], 0, 0).title_style,
            detail_view(&progress, 0).title_style,
            stop_view("scout").title_style,
        ];

        assert!(styles.iter().all(|style| style.bold));
        assert!(styles.iter().all(|style| style.fg.is_none()));
    }

    #[test]
    fn keyboard_path_opens_detail_and_borrows_its_own_message_composer() {
        let mut overview = Overview::new(vec![agent("agent-1", "scout")], test_registry(), ShellSource::default());
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);

        overview.key(
            key(KeyCode::Enter),
            "session-a",
            PermissionMode::WorkspaceWrite,
        );
        overview.key(
            key(KeyCode::Char('m')),
            "session-a",
            PermissionMode::WorkspaceWrite,
        );
        overview.key(
            key(KeyCode::Char('안')),
            "session-a",
            PermissionMode::WorkspaceWrite,
        );
        assert_eq!(overview.composer().expect("message composer").text(), "안");

        overview.key(
            key(KeyCode::Esc),
            "session-a",
            PermissionMode::WorkspaceWrite,
        );
        assert!(overview.composer().is_none());
        assert_eq!(overview.picker().expect("back at detail").title, "scout");
    }

    #[test]
    fn list_shows_execution_badges_glyphs_and_direct_message_or_stop() {
        let mut ledger = agent("a-ledger", "parser");
        ledger.ledger = true;
        ledger.ledger_stop = Some(("went_quiet".to_string(), std::time::Duration::from_secs(30)));
        let mut pane = agent("b-pane", "tests");
        pane.pane = Some("%4".to_string());
        let inline = agent("c-inline", "grep");

        let mut overview = Overview::new(vec![ledger, pane, inline], test_registry(), ShellSource::default());
        let rows = &overview.picker().expect("list").rows;
        assert!(rows[0].label.starts_with("⚠ "), "{:?}", rows[0].label);
        assert!(rows[0].description.contains("[tab]"), "{:?}", rows[0].description);
        assert!(rows[1].label.starts_with("⠋ "), "{:?}", rows[1].label);
        assert!(rows[1].description.contains("[pane]"), "{:?}", rows[1].description);
        assert!(rows[2].description.contains("[inline]"), "{:?}", rows[2].description);

        // Calling begin_message directly from Stage::List opens the composer question for the selected agent.
        overview.begin_message();
        assert!(overview.question().is_some());
        assert!(!overview.back());

        // Calling begin_stop directly from Stage::List opens stop confirmation.
        overview.begin_stop();
        assert!(overview.picker().is_some());
    }

    /// A session's shell, started the way the bash tool starts one, that has
    /// printed `output` so far.
    fn running_shell(command: &str, output: &str) -> (ShellSource, String) {
        use runtime::background_log::{head, BACKGROUND_BASH};
        use runtime::task_registry::{TaskRegistry, TaskStatus};

        let tasks = std::sync::Arc::new(TaskRegistry::new_in_memory());
        let task = tasks.create_background_process(command, Some(BACKGROUND_BASH), Some("session-a"));
        tasks.set_status(&task.task_id, TaskStatus::Running).unwrap();
        tasks.append_output(&task.task_id, &head(command, 4242)).unwrap();
        tasks.append_output(&task.task_id, output).unwrap();
        let live = tasks.live_background_process_count(Some("session-a"));
        (ShellSource { live, tasks }, task.task_id)
    }

    fn press(overview: &mut Overview, code: KeyCode) {
        overview.key(
            KeyEvent::new(code, KeyModifiers::NONE),
            "session-a",
            PermissionMode::WorkspaceWrite,
        );
    }

    /// t-167212: a running shell is a row after the agents, by its command;
    /// Enter opens its page on the newest line of its output, Esc goes back.
    /// It takes no message.
    #[test]
    fn a_shell_is_a_row_after_the_agents_and_opens_on_the_end_of_its_output() {
        let (source, _) = running_shell("cargo test --workspace", "compiling\nrunning 3 tests\ntest a ... ok\n");
        let mut overview = Overview::new(vec![agent("agent-1", "scout")], test_registry(), source);
        let list = overview.picker().expect("list");
        assert_eq!(list.title, "Running agents and shells");
        assert_eq!(list.note, "1 agent · 1 shell running in this session");
        assert_eq!(list.rows[1].label, "$ cargo test --workspace");
        assert!(list.rows[1].description.ends_with(" · running"), "{:?}", list.rows[1].description);
        assert!(list.footer.starts_with("enter details · m message"), "{:?}", list.footer);

        press(&mut overview, KeyCode::Down);
        assert_eq!(overview.picker().expect("list").footer, "enter output · s stop · alt+a/esc close");
        press(&mut overview, KeyCode::Char('m'));
        assert!(overview.question().is_none(), "a shell takes no message");
        assert_eq!(overview.picker().expect("still the list").title, "Running agents and shells");

        press(&mut overview, KeyCode::Enter);
        let page = overview.picker().expect("the shell's page");
        assert_eq!(page.title, "cargo test --workspace");
        assert!(page.note.starts_with("shell · ") && page.note.ends_with(" · running"), "{:?}", page.note);
        let output: Vec<&str> = page.rows.iter().map(|row| row.description.as_str()).collect();
        assert_eq!(output, ["compiling", "running 3 tests", "test a ... ok"]);
        assert_eq!(page.rows[0].label, "output");
        assert_eq!(page.selected, 2, "opened on the newest line");
        assert_eq!(page.footer, "s stop · up/down scroll · esc back");

        press(&mut overview, KeyCode::Esc);
        assert_eq!(overview.picker().expect("back at the list").title, "Running agents and shells");
    }

    /// `s` stops the shell under the cursor, or the one whose page is open,
    /// and nothing else: the page stands there after it, saying `stopped`.
    #[test]
    fn s_stops_the_shell_and_a_second_press_reaches_no_other() {
        use runtime::background_log::BACKGROUND_BASH;
        use runtime::task_registry::TaskStatus;

        for from_the_page in [false, true] {
            let (source, _) = running_shell("make serve", "ready\n");
            let tasks = std::sync::Arc::clone(&source.tasks);
            let second = tasks.create_background_process("make watch", Some(BACKGROUND_BASH), Some("session-a"));
            tasks.set_status(&second.task_id, TaskStatus::Running).unwrap();
            let mut overview = Overview::new(Vec::new(), test_registry(), source);
            if from_the_page {
                press(&mut overview, KeyCode::Enter);
            }
            press(&mut overview, KeyCode::Char('s'));
            press(&mut overview, KeyCode::Char('s'));

            let stopped = tasks.list(Some(TaskStatus::Stopped));
            assert_eq!(stopped.len(), 1, "{stopped:?}");
            let page = overview.picker().expect("the stopped shell's page");
            assert_eq!(page.title, stopped[0].prompt);
            assert!(page.note.ends_with(" · stopped"), "{:?}", page.note);
            assert_eq!(page.footer, "up/down scroll · esc back");
        }
    }

    /// A shell that ends by itself just before the key leaves the cursor on
    /// its neighbour: `s` stops nothing until the person has moved the cursor.
    #[test]
    fn s_reaches_no_neighbour_when_the_selected_shell_has_just_ended() {
        use runtime::background_log::BACKGROUND_BASH;
        use runtime::task_registry::TaskStatus;

        let (source, _) = running_shell("make serve", "ready\n");
        let tasks = std::sync::Arc::clone(&source.tasks);
        let second = tasks.create_background_process("make watch", Some(BACKGROUND_BASH), Some("session-a"));
        tasks.set_status(&second.task_id, TaskStatus::Running).unwrap();
        let mut overview = Overview::new(vec![agent("agent-1", "scout")], test_registry(), source);
        press(&mut overview, KeyCode::Down);
        let ended = overview.selected_id().expect("a shell");
        tasks.set_status(&ended, TaskStatus::Completed).unwrap();
        overview.tend_shells();

        press(&mut overview, KeyCode::Char('s'));
        assert!(tasks.list(Some(TaskStatus::Stopped)).is_empty(), "nobody chose the other shell");
        assert_eq!(overview.picker().expect("list").footer, "up/down select · alt+a/esc close");

        press(&mut overview, KeyCode::Up);
        press(&mut overview, KeyCode::Down);
        press(&mut overview, KeyCode::Char('s'));
        assert_eq!(tasks.list(Some(TaskStatus::Stopped)).len(), 1, "chosen, it is stopped");
    }

    /// An agent that ends while its page is open gives the list back with the
    /// cursor on a row nobody chose: `s`, meant for that agent, stops nothing.
    #[test]
    fn s_reaches_no_shell_when_the_agent_on_the_page_has_just_ended() {
        use runtime::task_registry::TaskStatus;

        let (source, _) = running_shell("make serve", "ready\n");
        let tasks = std::sync::Arc::clone(&source.tasks);
        let mut overview = Overview::new(vec![agent("agent-1", "scout")], test_registry(), source);
        press(&mut overview, KeyCode::Enter);
        overview.refresh(Vec::new());

        press(&mut overview, KeyCode::Char('s'));
        assert!(tasks.list(Some(TaskStatus::Stopped)).is_empty(), "nobody chose the shell");
    }

    /// t-167212: the open page follows the shell's output, keeps a place the
    /// person scrolled back to, and when the shell ends says how and stays;
    /// the list it goes back to no longer holds it.
    #[test]
    fn a_shell_page_follows_the_output_and_stays_saying_how_the_shell_ended() {
        use runtime::background_log::exit_line;
        use runtime::task_registry::TaskStatus;

        let (source, task_id) = running_shell("make serve", "one\n");
        let tasks = std::sync::Arc::clone(&source.tasks);
        let mut overview = Overview::new(Vec::new(), test_registry(), source);
        assert_eq!(overview.picker().expect("list").title, "Running shells");
        assert_eq!(overview.picker().expect("list").note, "1 shell running in this session");
        press(&mut overview, KeyCode::Enter);

        tasks.append_output(&task_id, "two\n").unwrap();
        overview.tend_shells();
        let page = overview.picker().expect("page");
        assert_eq!(page.rows.last().map(|row| row.description.as_str()), Some("two"));
        assert_eq!(page.selected, 1, "the newest line stays in view");

        press(&mut overview, KeyCode::Up);
        tasks.append_output(&task_id, "three\n").unwrap();
        overview.tend_shells();
        assert_eq!(overview.picker().expect("page").selected, 0, "a place scrolled back to stays");

        tasks.append_output(&task_id, &exit_line(Some(3))).unwrap();
        tasks.set_status(&task_id, TaskStatus::Failed).unwrap();
        tasks.confirm_background_exit(&task_id);
        overview.tend_shells();
        let page = overview.picker().expect("the page stays");
        assert!(page.note.ends_with(" · ended · exit 3"), "{:?}", page.note);
        let output: Vec<&str> = page.rows.iter().map(|row| row.description.as_str()).collect();
        assert_eq!(output, ["one", "two", "three"]);

        press(&mut overview, KeyCode::Esc);
        let list = overview.picker().expect("list");
        assert_eq!(list.title, "Running agents");
        assert_eq!(list.note, "No running agents in this session.");
        assert!(list.rows.is_empty());
    }

    /// t-167212 (review F1): scrolled back on a full page (24 lines), the
    /// selected line keeps its words when more output moves the page up, and
    /// the page's first row is selected once that line has left the page.
    #[test]
    fn a_shell_page_scrolled_back_keeps_its_line_as_the_output_moves_the_page() {
        let numbered = |from: usize, to: usize| (from..=to).map(|n| format!("line {n}\n")).collect::<Vec<_>>().concat();
        let (source, task_id) = running_shell("make serve", &numbered(1, 24));
        let tasks = std::sync::Arc::clone(&source.tasks);
        let mut overview = Overview::new(Vec::new(), test_registry(), source);
        press(&mut overview, KeyCode::Enter);
        press(&mut overview, KeyCode::Up);
        let words = |overview: &Overview| {
            let page = overview.picker().expect("page");
            page.rows[page.selected].description.clone()
        };
        assert_eq!(words(&overview), "line 23");

        tasks.append_output(&task_id, &numbered(25, 25)).unwrap();
        overview.tend_shells();
        assert_eq!(words(&overview), "line 23", "the selected line keeps its words");
        let page = overview.picker().expect("page");
        assert_eq!(page.rows.last().map(|row| row.description.as_str()), Some("line 25"));

        tasks.append_output(&task_id, &numbered(26, 60)).unwrap();
        overview.tend_shells();
        let page = overview.picker().expect("page");
        assert_eq!((page.selected, page.rows[0].description.as_str()), (0, "line 37"), "the line left the page: its first row");
    }

    /// t-167212 (review F1): the registry keeps a shell's log under its cap
    /// by cutting its head off, and then no line count lines up with the
    /// last read: a page scrolled back stays on its row, as it did before.
    #[test]
    fn a_shell_page_whose_log_the_registry_cut_stays_on_its_row() {
        let filler = "x".repeat(99);
        // 700 lines of 106 bytes: over the registry's 64 KiB.
        let long = (1..=700).map(|n| format!("{n:05} {filler}\n")).collect::<Vec<_>>().concat();
        let (source, task_id) = running_shell("make serve", &long);
        let tasks = std::sync::Arc::clone(&source.tasks);
        let mut overview = Overview::new(Vec::new(), test_registry(), source);
        press(&mut overview, KeyCode::Enter);
        press(&mut overview, KeyCode::Up);
        assert_eq!(overview.picker().expect("page").selected, 22);

        // Fifty short lines: the cut takes about one long line off the head,
        // so a count of lines would say the page moved fifty lines.
        tasks.append_output(&task_id, &"y\n".repeat(50)).unwrap();
        overview.tend_shells();
        let page = overview.picker().expect("page");
        assert_eq!(page.rows.last().map(|row| row.description.as_str()), Some("y"));
        assert_eq!(page.selected, 22, "the same row");
    }

    /// With no shell running the list is the agents' list as it was.
    #[test]
    fn with_no_shell_the_list_is_the_agents_list_word_for_word() {
        let list = list_view(&[agent("agent-1", "scout")], &[], 0, 0);
        assert_eq!(list.title, "Running agents");
        assert_eq!(list.note, "1 running in this session");
        assert_eq!(list.footer, "enter details · m message · s stop · alt+a/esc close");
        let empty = list_view(&[], &[], 0, 0);
        assert_eq!(empty.note, "No running agents in this session.");
        assert_eq!(empty.footer, "enter details · m message · s stop · alt+a/esc close");
    }
}
