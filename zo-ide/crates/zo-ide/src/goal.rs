//! 세션에 붙는 지속 목표와 bounded autonomous continuation 원장.
//!
//! 목표는 대화 메시지가 아니다. 트랜스크립트 옆 `<session>.goal.json` 에 두어
//! 압축이 지울 수 없게 하면서, 프로젝트 공용 `.zo/` 에 놓아 다른 세션까지
//! 번지게 하지 않는다. 목표 문자열 자체는 런타임의 `Session::session_goal` 에도
//! 미러링된다. 그 필드는 트랜스크립트 헤더의 정본이고 TurnEnd/trace가 읽는다;
//! 이 sidecar는 자율 진행률과 네 한도처럼 대화 세션 형식에 속하지 않는 host
//! 상태만 가진다.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use commands::{GoalCommand, GoalOptions, SlashCommand};
use core_types::session::ContentBlock;
use serde::{Deserialize, Serialize};

use crate::autonomy::limits::AutonomyLimits;
use crate::autonomy::runner::{is_transient_error, provider_reset_at};
use crate::autonomy::scheduler::Trigger;

pub use crate::autonomy::limits::{
    DEFAULT_MAX_ASSISTANT_TURNS, DEFAULT_MAX_CONTINUATIONS, DEFAULT_MAX_OUTPUT_TOKENS,
    DEFAULT_MAX_WALL_CLOCK_SECS,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalPhase {
    Saved,
    Running,
    Paused,
    Completed,
}

/// The compact, human-facing state that belongs in the persistent footer.
///
/// This deliberately records only the state, not the objective: the footer is
/// a status indicator, while `/goal status` remains the place to read the
/// objective and its limits.  The strings for these variants live in
/// `status_format`, alongside the other shared status presentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalFooterStatus {
    Pursuing,
    Paused,
    Stalled,
    /// zo has four autonomous limits, not only Codex's usage limit.  Its
    /// wording is therefore a deliberately minimal extension of Codex's
    /// `Goal hit usage limits` form.
    HitAutonomousLimits,
    Unmet,
    Achieved,
}

/// Recover the footer state from the status snapshot already cached by the
/// TUI.  During a turn the session is owned by the turn task, so the UI cannot
/// borrow [`GoalController`] directly; these two fields are the stable status
/// facts it has on every draw.
#[must_use]
pub fn footer_status_from_snapshot(goal: &str, autonomous: &str) -> Option<GoalFooterStatus> {
    let phase = goal.rsplit_once('(')?.1.strip_suffix(')')?;
    match phase {
        "running" => Some(GoalFooterStatus::Pursuing),
        "completed" => Some(GoalFooterStatus::Achieved),
        // A saved objective is intentionally not advertised as paused:
        // `/goal edit <objective>` saves one without arming autonomous
        // execution.
        "saved" => Some(GoalFooterStatus::Unmet),
        "paused" => {
            // Both stall rules (t-122771): a repair that changed nothing, and
            // turns that changed nothing — the end an ungated run reaches.
            // The status line cuts a reason at 60 characters, so the second
            // is matched on its head.
            if autonomous.contains("workspace unchanged after repair")
                || autonomous.contains("turns made no workspace")
            {
                Some(GoalFooterStatus::Stalled)
            } else if autonomous.contains("limit reached") {
                Some(GoalFooterStatus::HitAutonomousLimits)
            } else {
                Some(GoalFooterStatus::Paused)
            }
        }
        _ => None,
    }
}

impl GoalPhase {
    const fn label(self) -> &'static str {
        match self {
            Self::Saved => "saved",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Completed => "completed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GoalTurnKind {
    Plan,
    Action,
    Gate { index: usize },
    Repair { index: usize },
    Condition,
}

impl GoalTurnKind {
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Action => "action",
            Self::Gate { .. } => "gate",
            Self::Repair { .. } => "repair",
            Self::Condition => "condition",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FailedGate {
    index: usize,
    workspace_fingerprint: String,
    output: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the persisted policy snapshot keeps independent plan, edit, permission, and clock facts"
)]
struct GoalState {
    objective: String,
    phase: GoalPhase,
    checks: Vec<String>,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    every_secs: Option<u64>,
    #[serde(default)]
    plan_enabled: bool,
    #[serde(default)]
    planned: bool,
    #[serde(default)]
    max_plan_items: u32,
    allow_writes: bool,
    max_continuations: u32,
    max_assistant_turns: u32,
    max_output_tokens: u64,
    max_wall_clock_secs: u64,
    continuations: u32,
    assistant_turns: u32,
    output_tokens: u64,
    /// What the goal's own turns took. The person's turns and the waits
    /// between two of them are not in it, nor, like its tokens, one during
    /// which the goal was edited or stopped.
    active_millis: u64,
    dispatched_turns: u32,
    #[serde(default)]
    action_turns: u32,
    #[serde(default)]
    gates_passed: u32,
    #[serde(default)]
    todo_completed: u32,
    #[serde(default)]
    stalled_turns: u32,
    #[serde(default)]
    transient_failures: usize,
    #[serde(default)]
    next_at_unix_ms: Option<u64>,
    #[serde(default)]
    scheduled_trigger: Option<Trigger>,
    #[serde(default)]
    objective_edited: bool,
    #[serde(default)]
    last_receipt: Option<String>,
    pending: Option<GoalTurnKind>,
    last_failed_gate: Option<FailedGate>,
    pause_reason: Option<String>,
}

impl GoalState {
    fn new(
        objective: String,
        options: &GoalOptions,
        autonomous: bool,
        limits: &AutonomyLimits,
    ) -> Self {
        let checks = options
            .checks
            .iter()
            .map(|check| gate_command(check))
            .collect::<Vec<_>>();
        let until = options.until.as_deref().map(gate_command);
        // A goal with no gate and no condition runs too (t-122771): it acts
        // until its turns change nothing, a limit, or the person's
        // `/goal done` — it never completes itself.
        let can_run = autonomous;
        let plan_enabled = !options.no_plan;
        Self {
            objective,
            phase: if can_run {
                GoalPhase::Running
            } else {
                GoalPhase::Saved
            },
            checks,
            until,
            every_secs: options.every.as_ref().map(|every| {
                every.duration.as_secs().clamp(
                    limits.min_interval_secs,
                    limits.max_interval_secs,
                )
            }),
            plan_enabled,
            planned: !plan_enabled,
            max_plan_items: limits.max_plan_items,
            allow_writes: options.allow_writes,
            max_continuations: limits.max_continuations,
            max_assistant_turns: options
                .max_turns
                .unwrap_or(limits.max_assistant_turns),
            // A token budget is optional at the command surface, but autonomous
            // execution never gets an unbounded interpretation of `None`.
            max_output_tokens: options
                .token_budget
                .unwrap_or(limits.max_output_tokens),
            max_wall_clock_secs: limits.max_wall_clock_secs,
            continuations: 0,
            assistant_turns: 0,
            output_tokens: 0,
            active_millis: 0,
            dispatched_turns: 0,
            action_turns: 0,
            gates_passed: 0,
            todo_completed: 0,
            stalled_turns: 0,
            transient_failures: 0,
            next_at_unix_ms: None,
            scheduled_trigger: can_run.then_some(Trigger::Immediate),
            objective_edited: false,
            last_receipt: None,
            pending: can_run.then_some(if plan_enabled {
                GoalTurnKind::Plan
            } else {
                GoalTurnKind::Action
            }),
            last_failed_gate: None,
            pause_reason: None,
        }
    }

    /// No `--check` gate and no `--until` condition: nothing the controller
    /// can observe says the goal is met, so the run never completes itself.
    fn ungated(&self) -> bool {
        self.checks.is_empty() && self.until.is_none()
    }

    /// A person's resume (t-122771): the run it arms gets the four limits
    /// afresh, and the stall count starts again — the unattended turns it
    /// counts are the ones after the person's word. The objective, the plan
    /// and the gates stay; a reopened session and the scheduler's wakeups
    /// never come here.
    fn renew_limits(&mut self) {
        self.continuations = 0;
        self.dispatched_turns = 0;
        self.assistant_turns = 0;
        self.output_tokens = 0;
        self.active_millis = 0;
        self.stalled_turns = 0;
    }

    fn pause(&mut self, reason: impl Into<String>) {
        self.phase = GoalPhase::Paused;
        self.pending = None;
        self.next_at_unix_ms = None;
        self.scheduled_trigger = None;
        self.pause_reason = Some(reason.into());
    }

    fn complete(&mut self) {
        self.phase = GoalPhase::Completed;
        self.pending = None;
        self.next_at_unix_ms = None;
        self.scheduled_trigger = None;
        self.pause_reason = None;
    }

    fn exhaustion(&self) -> Option<String> {
        if self.assistant_turns >= self.max_assistant_turns {
            return Some(format!(
                "assistant-turn limit reached ({}/{})",
                self.assistant_turns, self.max_assistant_turns
            ));
        }
        if self.output_tokens >= self.max_output_tokens {
            return Some(format!(
                "output-token limit reached ({}/{})",
                self.output_tokens, self.max_output_tokens
            ));
        }
        if self.active_millis >= self.max_wall_clock_secs.saturating_mul(1_000) {
            return Some(format!(
                "wall-clock limit reached ({}s)",
                self.max_wall_clock_secs
            ));
        }
        None
    }
}

/// 실행 직전에 원장에서 꺼내는 한 턴. `allow_writes=false` 면 host가 런타임의
/// 활성 권한을 그 턴 동안 read-only로 낮춘다 — 세션이 Full Access면 낮추지
/// 않는다([`crate::autonomy::TurnWrites::hold_in`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalTurn {
    pub kind: GoalTurnKind,
    pub prompt: String,
    pub allow_writes: bool,
    objective: String,
}

impl GoalTurn {
    /// What this turn may write, and why not when it may not (t-117004): a
    /// plan turn only plans, whatever the run's flags; any other turn of a
    /// run started without `--allow-writes` is read-only for that reason.
    #[must_use]
    pub fn writes(&self) -> crate::autonomy::TurnWrites {
        use crate::autonomy::TurnWrites;
        use runtime::ReadOnlyHold;
        match (self.allow_writes, &self.kind) {
            (true, _) => TurnWrites::Session,
            (false, GoalTurnKind::Plan) => TurnWrites::ReadOnly(ReadOnlyHold::GoalPlanTurn),
            (false, _) => TurnWrites::ReadOnly(ReadOnlyHold::RunWithoutAllowWrites),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalCommandResult {
    pub notice: String,
    /// This command started an autonomous run: a `/goal <objective>`, `start`
    /// or `set`. The session adds whether its turns may write.
    pub started: bool,
    /// The person's command armed a run with fresh limits — a start, or a
    /// resume that runs — so the session renews its budget for it
    /// (t-122771).
    pub armed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalTurnReport {
    pub output_tokens: u64,
    pub active_millis: u64,
    pub workspace_before: String,
    pub workspace_fingerprint: String,
    pub gate: Option<GateObservation>,
    pub permission_blocked: bool,
    pub question_blocked: bool,
    pub cancelled: bool,
    pub error: Option<String>,
    pub todo_completed_delta: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateObservation {
    pub passed: bool,
    pub output: String,
}

/// 세션 목표 host 상태. 모든 변경은 곧바로 sidecar에 반영된다.
pub struct GoalController {
    path: PathBuf,
    state: Option<GoalState>,
    limits: AutonomyLimits,
}

impl GoalController {
    #[must_use]
    pub fn load(session_path: &Path, session_goal: Option<&str>, resumed: bool) -> Self {
        let path = sidecar_path(session_path);
        let limits = AutonomyLimits::load();
        let state = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<GoalState>(&bytes).ok())
            .filter(|state| Some(state.objective.as_str()) == session_goal)
            .or_else(|| {
                session_goal.map(|objective| GoalState {
                    objective: objective.to_string(),
                    phase: GoalPhase::Saved,
                    checks: Vec::new(),
                    until: None,
                    every_secs: None,
                    plan_enabled: false,
                    planned: true,
                    max_plan_items: limits.max_plan_items,
                    allow_writes: false,
                    max_continuations: limits.max_continuations,
                    max_assistant_turns: limits.max_assistant_turns,
                    max_output_tokens: limits.max_output_tokens,
                    max_wall_clock_secs: limits.max_wall_clock_secs,
                    continuations: 0,
                    assistant_turns: 0,
                    output_tokens: 0,
                    active_millis: 0,
                    dispatched_turns: 0,
                    action_turns: 0,
                    gates_passed: 0,
                    todo_completed: 0,
                    stalled_turns: 0,
                    transient_failures: 0,
                    next_at_unix_ms: None,
                    scheduled_trigger: None,
                    objective_edited: false,
                    last_receipt: None,
                    pending: None,
                    last_failed_gate: None,
                    pause_reason: None,
                })
            });
        let mut controller = Self {
            path,
            state,
            limits,
        };
        // A prior explicit start does not silently relaunch work merely because
        // a process resumed the transcript. The state survives; continuation
        // requires the equally explicit `/goal resume`.
        if resumed {
            if let Some(state) = controller
                .state
                .as_mut()
                .filter(|state| state.phase == GoalPhase::Running)
            {
                state.phase = GoalPhase::Paused;
                state.pause_reason = Some(
                    "session resumed; use /goal resume to continue autonomously".to_string(),
                );
                let _ = controller.persist();
            }
        }
        controller
    }

    #[must_use]
    pub fn objective(&self) -> Option<&str> {
        self.state.as_ref().map(|state| state.objective.as_str())
    }

    #[must_use]
    pub fn reminder_state(&self) -> Option<(&str, GoalPhase)> {
        self.state
            .as_ref()
            .map(|state| (state.objective.as_str(), state.phase))
    }

    #[must_use]
    pub fn is_running(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|state| state.phase == GoalPhase::Running && state.pending.is_some())
    }

    /// Whether the goal was started with `--allow-writes`.
    #[must_use]
    pub fn allows_writes(&self) -> bool {
        self.state.as_ref().is_some_and(|state| state.allow_writes)
    }

    /// `/goal`의 raw remainder를 읽는다. 목표를 쓰면 곧바로 좇는다(t-122771):
    /// `/goal <objective>`·`start`·`set` 모두 한도 안의 자율 실행을 켠다.
    /// 저장만 하는 길은 `edit` 하나다.
    pub fn apply(
        &mut self,
        raw: &str,
        workspace_fingerprint: Option<&str>,
    ) -> Result<GoalCommandResult, String> {
        let trimmed = raw.trim();
        let first = trimmed.split_whitespace().next().unwrap_or_default();
        if matches!(first, "complete" | "done") && trimmed.split_whitespace().count() == 1 {
            let Some(state) = self.state.as_mut() else {
                return Ok(GoalCommandResult {
                    notice: "goal: none".to_string(),
                    started: false,
                    armed: false,
                });
            };
            state.complete();
            self.persist().map_err(|error| error.to_string())?;
            return Ok(GoalCommandResult {
                notice: "goal: completed explicitly".to_string(),
                started: false,
                armed: false,
            });
        }
        // commands' broad compatibility parser treats `stop` as clear. zo's
        // requested contract distinguishes stop (pause) from clear (forget).
        let parsed = if first == "stop" && trimmed.split_whitespace().count() == 1 {
            GoalCommand::Pause
        } else {
            let input = if trimmed.is_empty() {
                "/goal".to_string()
            } else {
                format!("/goal {trimmed}")
            };
            match SlashCommand::parse(&input).map_err(|error| error.to_string())? {
                Some(SlashCommand::Goal { command }) => command,
                _ => return Err("goal command did not parse as /goal".to_string()),
            }
        };
        self.apply_parsed(parsed, workspace_fingerprint)
    }

    #[allow(clippy::too_many_lines)] // `/goal`의 여덟 명령이 각 한 arm인 정본 dispatch.
    fn apply_parsed(
        &mut self,
        command: GoalCommand,
        workspace_fingerprint: Option<&str>,
    ) -> Result<GoalCommandResult, String> {
        let mut started = false;
        let mut armed = false;
        let notice = match command {
            GoalCommand::Status | GoalCommand::History => self.status_report(),
            GoalCommand::Start { goal, options } => {
                let state = GoalState::new(goal, &options, true, &self.limits);
                // The one line says what was armed: the objective as it was
                // read (a first word taken as a command shows here), how the
                // run ends and the four limits; the session adds whether its
                // turns may write.
                let ends = if state.until.is_some() {
                    "until condition".to_string()
                } else if state.checks.is_empty() {
                    format!(
                        "no gate: ends after {} turns with no change, at a limit, or on /goal done",
                        self.limits.max_stalled_turns
                    )
                } else {
                    format!("{} gate(s)", state.checks.len())
                };
                let notice = format!(
                    "goal: running · \"{}\" · {ends} · four limits armed (turns {} · continuations {} · output tokens {} · {}s)",
                    one_line(&state.objective, 72),
                    state.max_assistant_turns,
                    state.max_continuations,
                    state.max_output_tokens,
                    state.max_wall_clock_secs
                );
                self.state = Some(state);
                started = true;
                armed = true;
                notice
            }
            GoalCommand::Verify => {
                let Some(state) = self.state.as_mut() else {
                    return Ok(GoalCommandResult {
                        notice: "goal: none".to_string(),
                        started: false,
                        armed: false,
                    });
                };
                if state.checks.is_empty() && state.until.is_none() {
                    "goal: cannot verify without a --check gate or --until condition".to_string()
                } else if state.last_failed_gate.as_ref().is_some_and(|failed| {
                    workspace_fingerprint
                        .is_some_and(|fingerprint| fingerprint == failed.workspace_fingerprint)
                }) {
                    "goal: gate not rerun — workspace is unchanged since the same failure"
                        .to_string()
                } else {
                    state.phase = GoalPhase::Running;
                    state.pause_reason = None;
                    state.pending = Some(if state.until.is_some() {
                        GoalTurnKind::Condition
                    } else {
                        let index = state
                            .last_failed_gate
                            .as_ref()
                            .map_or(0, |failed| failed.index);
                        GoalTurnKind::Gate { index }
                    });
                    state.next_at_unix_ms = None;
                    state.scheduled_trigger = Some(Trigger::Immediate);
                    "goal: verification queued".to_string()
                }
            }
            GoalCommand::Pause => {
                let Some(state) = self.state.as_mut() else {
                    return Ok(GoalCommandResult {
                        notice: "goal: none".to_string(),
                        started: false,
                        armed: false,
                    });
                };
                state.pause("stopped explicitly");
                "goal: stopped · objective preserved".to_string()
            }
            GoalCommand::Resume => {
                let Some(state) = self.state.as_mut() else {
                    return Ok(GoalCommandResult {
                        notice: "goal: none".to_string(),
                        started: false,
                        armed: false,
                    });
                };
                // An ungated goal resumes too (t-122771): its run ends by the
                // same stall rule, limits and `/goal done` as when it started.
                // The person's resume is a new consent: the run it arms gets
                // the four limits afresh, so a run a limit stopped goes on —
                // the footer's `(/goal resume)` is no longer a dead end.
                if state.phase == GoalPhase::Completed {
                    "goal: already completed; edit or clear it before another run".to_string()
                } else {
                    state.renew_limits();
                    state.phase = GoalPhase::Running;
                    state.pause_reason = None;
                    state.pending.get_or_insert(GoalTurnKind::Action);
                    state.next_at_unix_ms = None;
                    state.scheduled_trigger = Some(Trigger::Immediate);
                    armed = true;
                    "goal: autonomous continuation resumed · four limits renewed".to_string()
                }
            }
            GoalCommand::Clear => {
                self.state = None;
                match std::fs::remove_file(&self.path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.to_string()),
                }
                return Ok(GoalCommandResult {
                    notice: "goal: cleared".to_string(),
                    started: false,
                    armed: false,
                });
            }
            GoalCommand::Edit { goal } => {
                let Some(state) = self.state.as_mut() else {
                    self.state = Some(GoalState::new(
                        goal,
                        &GoalOptions::default(),
                        false,
                        &self.limits,
                    ));
                    self.persist().map_err(|error| error.to_string())?;
                    return Ok(GoalCommandResult {
                        notice: "goal: saved · autonomous off (/goal resume starts it)".to_string(),
                        started: false,
                        armed: false,
                    });
                };
                let was_running = state.phase == GoalPhase::Running;
                state.objective = goal;
                state.phase = if was_running {
                    GoalPhase::Running
                } else {
                    GoalPhase::Saved
                };
                state.pending = was_running.then_some(GoalTurnKind::Action);
                state.pause_reason = None;
                state.objective_edited = true;
                state.next_at_unix_ms = None;
                state.scheduled_trigger = was_running.then_some(Trigger::Immediate);
                if was_running {
                    "goal: edited · next autonomous prompt will announce the change".to_string()
                } else {
                    "goal: edited · autonomous off".to_string()
                }
            }
        };
        self.persist().map_err(|error| error.to_string())?;
        Ok(GoalCommandResult {
            notice,
            started,
            armed,
        })
    }

    /// 다음 자동 턴을 디스패치한다. 첫 action 뒤의 모든 턴은 continuation으로
    /// 세며, 한도에 닿으면 prompt를 만들기 전에 멈춘다.
    pub fn dispatch_next(&mut self) -> Result<Option<GoalTurn>, String> {
        let Some(state) = self.state.as_mut() else {
            return Ok(None);
        };
        if state.phase != GoalPhase::Running {
            return Ok(None);
        }
        if state
            .next_at_unix_ms
            .is_some_and(|next_at| next_at > now_unix_ms())
        {
            return Ok(None);
        }
        state.next_at_unix_ms = None;
        state.scheduled_trigger = None;
        if let Some(exhausted) = state.exhaustion() {
            state.pause(exhausted);
            self.persist().map_err(|error| error.to_string())?;
            return Ok(None);
        }
        if state.dispatched_turns > 0 {
            if state.continuations >= state.max_continuations {
                state.pause(format!(
                    "continuation limit reached ({}/{})",
                    state.continuations, state.max_continuations
                ));
                self.persist().map_err(|error| error.to_string())?;
                return Ok(None);
            }
            state.continuations = state.continuations.saturating_add(1);
        }
        let Some(kind) = state.pending.clone() else {
            return Ok(None);
        };
        state.dispatched_turns = state.dispatched_turns.saturating_add(1);
        let prompt = prompt_for(state, &kind);
        state.objective_edited = false;
        // `--allow-writes` hands the session's own rules to every turn but
        // the plan, which only plans: a gate or condition command is judged
        // as the session would judge it, and one needing approval stops the
        // run for a person (t-117004).
        let allow_writes = state.allow_writes && kind != GoalTurnKind::Plan;
        let objective = state.objective.clone();
        self.persist().map_err(|error| error.to_string())?;
        Ok(Some(GoalTurn {
            kind,
            prompt,
            allow_writes,
            objective,
        }))
    }

    /// 한 자동 턴의 결과를 기록하고 다음 action/gate/repair를 결정한다.
    #[expect(
        clippy::too_many_lines,
        reason = "the policy transition table keeps every goal turn and blocking outcome exhaustive in one place"
    )]
    pub fn record_turn(
        &mut self,
        turn: &GoalTurn,
        report: GoalTurnReport,
    ) -> Result<String, String> {
        let now = now_unix_ms();
        let backoff_secs = self.limits.backoff_secs;
        let max_stalled_turns = self.limits.max_stalled_turns;
        let max_failure_output_chars = self.limits.max_failure_output_chars;
        let Some(state) = self.state.as_mut() else {
            return Ok("goal: result ignored because the goal was cleared".to_string());
        };
        // The line a run a limit or an ungated run's stall stopped ends with:
        // what stopped it and what the person can do next, in place of the
        // status line (t-122771).
        let mut end_notice = None;
        if state.objective != turn.objective {
            return Ok("goal: result ignored because the goal changed during the turn".to_string());
        }
        if state.phase != GoalPhase::Running {
            return Ok(format!("goal: {}", state.phase.label()));
        }
        let GoalTurnReport {
            output_tokens,
            active_millis,
            workspace_before,
            workspace_fingerprint,
            gate,
            permission_blocked,
            question_blocked,
            cancelled,
            error,
            todo_completed_delta,
        } = report;
        state.assistant_turns = state.assistant_turns.saturating_add(1);
        state.output_tokens = state.output_tokens.saturating_add(output_tokens);
        state.active_millis = state.active_millis.saturating_add(active_millis);
        let workspace_label = if workspace_before == workspace_fingerprint {
            "workspace unchanged"
        } else {
            "workspace changed"
        };
        state.last_receipt = Some(format!(
            "{workspace_label} · output {output_tokens} · todo +{todo_completed_delta}"
        ));
        state.todo_completed = state
            .todo_completed
            .saturating_add(todo_completed_delta);
        if permission_blocked {
            state.pause(
                "approval required during an unattended turn; stopped without bypassing it",
            );
        } else if question_blocked {
            state.pause("user input required during an unattended turn; stopped for the user");
        } else if cancelled {
            state.pause("autonomous turn interrupted");
        } else if let Some(error) = error {
            if let Some(reset_at) = provider_reset_at(&error, now) {
                state.pending = Some(turn.kind.clone());
                state.next_at_unix_ms = Some(reset_at);
                state.scheduled_trigger = Some(Trigger::ProviderReset {
                    at_unix_ms: reset_at,
                });
                state.pause_reason = Some(format!("provider limit; resumes at {reset_at}"));
            } else if is_transient_error(&error) && state.transient_failures < backoff_secs.len() {
                let attempt = state.transient_failures;
                let next_at = now.saturating_add(backoff_secs[attempt].saturating_mul(1_000));
                state.transient_failures = state.transient_failures.saturating_add(1);
                state.pending = Some(turn.kind.clone());
                state.next_at_unix_ms = Some(next_at);
                state.scheduled_trigger = Some(Trigger::Backoff { n: attempt });
                state.pause_reason = Some(format!(
                    "transient failure; retry {}/{} scheduled",
                    state.transient_failures,
                    backoff_secs.len()
                ));
            } else {
                state.pause(format!("autonomous turn failed: {error}"));
            }
        } else if let Some(exhausted) = state.exhaustion() {
            end_notice = Some(stopped_line(state, &exhausted));
            state.pause(exhausted);
        } else {
            state.transient_failures = 0;
            state.pause_reason = None;
            let progressed = turn.kind == GoalTurnKind::Plan
                || workspace_before != workspace_fingerprint
                || todo_completed_delta > 0
                || gate.is_some();
            state.stalled_turns = if progressed {
                0
            } else {
                state.stalled_turns.saturating_add(1)
            };
            if state.stalled_turns >= max_stalled_turns {
                state.pause("two unattended turns made no workspace, gate, or todo progress");
                // Most often the work is done and nothing is left to change.
                end_notice = state.ungated().then(|| {
                    stopped_line(
                        state,
                        &format!("{max_stalled_turns} turns in a row changed nothing"),
                    )
                });
            } else {
                match turn.kind {
                GoalTurnKind::Plan => {
                    state.planned = true;
                    state.pending = Some(GoalTurnKind::Action);
                }
                GoalTurnKind::Action => {
                    state.action_turns = state.action_turns.saturating_add(1);
                    if state.ungated() {
                        // Nothing to check (t-122771): act again — after
                        // `--every`, when it was given. Only the stall rule
                        // above, a limit or the person ends this run.
                        state.pending = Some(GoalTurnKind::Action);
                        if let Some(seconds) = state.every_secs {
                            let next_at = now.saturating_add(seconds.saturating_mul(1_000));
                            state.next_at_unix_ms = Some(next_at);
                            state.scheduled_trigger = Some(Trigger::Every { seconds });
                        } else {
                            state.scheduled_trigger = Some(Trigger::Immediate);
                        }
                    } else {
                        state.pending = Some(if state.until.is_some() {
                            GoalTurnKind::Condition
                        } else {
                            GoalTurnKind::Gate { index: 0 }
                        });
                    }
                }
                GoalTurnKind::Gate { index } => {
                    let observation = gate.unwrap_or_else(|| GateObservation {
                        passed: false,
                        output: "the exact gate command was not observed in Bash tool results"
                            .to_string(),
                    });
                    if observation.passed {
                        state.last_failed_gate = None;
                        state.gates_passed = state.gates_passed.saturating_add(1);
                        if index + 1 < state.checks.len() {
                            state.pending = Some(GoalTurnKind::Gate { index: index + 1 });
                        } else {
                            state.complete();
                        }
                    } else {
                        state.last_failed_gate = Some(FailedGate {
                            index,
                            workspace_fingerprint,
                            output: bounded_output(
                                &observation.output,
                                max_failure_output_chars,
                            ),
                        });
                        state.pending = Some(GoalTurnKind::Repair { index });
                    }
                }
                GoalTurnKind::Repair { index } => {
                    let unchanged = state.last_failed_gate.as_ref().is_some_and(|failed| {
                        failed.index == index
                            && failed.workspace_fingerprint == workspace_fingerprint
                    });
                    if unchanged {
                        state.pause(
                            "workspace unchanged after repair; the same gate was not rerun",
                        );
                    } else {
                        state.pending = Some(GoalTurnKind::Gate { index });
                    }
                }
                GoalTurnKind::Condition => {
                    let passed = gate.is_some_and(|observation| observation.passed);
                    if passed {
                        state.gates_passed = 1;
                        state.complete();
                    } else {
                        state.pending = Some(GoalTurnKind::Action);
                        if let Some(seconds) = state.every_secs {
                            let next_at = now.saturating_add(seconds.saturating_mul(1_000));
                            state.next_at_unix_ms = Some(next_at);
                            state.scheduled_trigger = Some(Trigger::Every { seconds });
                        } else {
                            state.scheduled_trigger = Some(Trigger::Immediate);
                        }
                    }
                }
                }
            }
        }
        let notice = end_notice.unwrap_or_else(|| self.status_report());
        self.persist().map_err(|error| error.to_string())?;
        Ok(notice)
    }

    #[must_use]
    pub fn expected_gate(&self, turn: &GoalTurn) -> Option<&str> {
        match turn.kind {
            GoalTurnKind::Gate { index } => self
                .state
                .as_ref()
                .and_then(|state| state.checks.get(index))
                .map(String::as_str),
            GoalTurnKind::Condition => self
                .state
                .as_ref()
                .and_then(|state| state.until.as_deref()),
            GoalTurnKind::Plan | GoalTurnKind::Action | GoalTurnKind::Repair { .. } => None,
        }
    }

    #[must_use]
    pub fn next_wakeup(&self) -> Option<u64> {
        self.state.as_ref().and_then(|state| {
            (state.phase == GoalPhase::Running)
                .then_some(state.next_at_unix_ms)
                .flatten()
        })
    }

    #[must_use]
    pub fn autonomy_status(&self) -> Option<crate::autonomy::GoalStatus> {
        self.state.as_ref().map(|state| crate::autonomy::GoalStatus {
            phase: state.phase.label().to_string(),
            next_at: state.next_at_unix_ms,
            gates_passed: state.gates_passed,
            gates_total: if state.until.is_some() {
                1
            } else {
                u32::try_from(state.checks.len()).unwrap_or(u32::MAX)
            },
            action_turns: state.action_turns,
            stalled_turns: state.stalled_turns,
            pause_reason: state.pause_reason.clone(),
        })
    }

    #[must_use]
    pub fn status_fields(&self) -> (String, String) {
        let Some(state) = self.state.as_ref() else {
            return ("none".to_string(), "off".to_string());
        };
        let goal = format!("{} ({})", one_line(&state.objective, 72), state.phase.label());
        let elapsed = state.active_millis / 1_000;
        let gates_total = if state.until.is_some() {
            1
        } else {
            u32::try_from(state.checks.len()).unwrap_or(u32::MAX)
        };
        let autonomous = if state.phase == GoalPhase::Running {
            let next = state
                .next_at_unix_ms
                .map(|at| format!(" · next {at}"))
                .unwrap_or_default();
            let gates = if state.ungated() {
                "no gate".to_string()
            } else {
                format!("gates {}/{gates_total}", state.gates_passed)
            };
            format!(
                "on · action {} · {gates} · stalled {} · todo {} · continuations {}/{} · turns {}/{} · tokens {}/{} · time {}s/{}s{}",
                state.action_turns,
                state.stalled_turns,
                state.todo_completed,
                state.continuations,
                state.max_continuations,
                state.assistant_turns,
                state.max_assistant_turns,
                state.output_tokens,
                state.max_output_tokens,
                elapsed,
                state.max_wall_clock_secs,
                next
            )
        } else {
            let reason = state
                .pause_reason
                .as_deref()
                .map(|reason| format!(" · {}", one_line(reason, 60)))
                .unwrap_or_default();
            format!("off{reason}")
        };
        let last = state
            .last_receipt
            .as_deref()
            .map(|receipt| format!(" · last {receipt}"))
            .unwrap_or_default();
        (goal, format!("{autonomous}{last}"))
    }

    #[must_use]
    pub fn status_report(&self) -> String {
        let (goal, autonomous) = self.status_fields();
        format!("goal: {goal} · autonomous: {autonomous}")
    }

    /// The line a paused run ends with when a limit stopped it outside a
    /// turn's own report — at its dispatch, or by the session's budget after
    /// a turn: what stopped it, and that `/goal done` records a goal that is
    /// met (t-122771). Nothing else would say why the run went quiet.
    #[must_use]
    pub fn stop_line(&self) -> Option<String> {
        let state = self
            .state
            .as_ref()
            .filter(|state| state.phase == GoalPhase::Paused)?;
        let reason = state.pause_reason.as_deref()?;
        Some(stopped_line(state, reason))
    }

    pub fn pause_for_session_limit(&mut self, reason: &str) -> Result<(), String> {
        if let Some(state) = self
            .state
            .as_mut()
            .filter(|state| state.phase == GoalPhase::Running)
        {
            state.pause(reason);
            self.persist().map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn persist(&self) -> io::Result<()> {
        let Some(state) = self.state.as_ref() else {
            return Ok(());
        };
        let payload = serde_json::to_vec_pretty(state).map_err(io::Error::other)?;
        if self.path.exists() {
            crate::write_atomic(&self.path, &payload)
        } else {
            core_types::paths::write_private_file(
                &self.path,
                &payload,
                &core_types::paths::ParentDirPolicy::LeaveParent,
            )
        }
    }
}

/// Gate 턴의 assistant/tool 결과에서 **정확히 요청한 Bash command**의 결과만
/// 고른다. 모델이 말로 "통과"했다고 주장하거나 다른 검사를 돌린 것은 신호가
/// 아니다.
#[must_use]
pub fn observe_gate(summary: &runtime::TurnSummary, expected: &str) -> GateObservation {
    let mut call_ids = Vec::new();
    for message in &summary.assistant_messages {
        for block in &message.blocks {
            let ContentBlock::ToolUse { id, name, input } = block else {
                continue;
            };
            if !name.eq_ignore_ascii_case("bash") {
                continue;
            }
            let command = serde_json::from_str::<serde_json::Value>(input)
                .ok()
                .and_then(|value| value.get("command").and_then(|value| value.as_str()).map(str::to_string))
                .unwrap_or_else(|| input.clone());
            if command.trim() == expected.trim() {
                call_ids.push(id.as_str());
            }
        }
    }
    if call_ids.len() != 1 {
        return GateObservation {
            passed: false,
            output: format!(
                "gate must run exactly once (observed {} exact calls): {expected}",
                call_ids.len()
            ),
        };
    }
    for message in &summary.tool_results {
        for block in &message.blocks {
            let ContentBlock::ToolResult {
                tool_use_id,
                output,
                is_error,
                ..
            } = block
            else {
                continue;
            };
            if call_ids.contains(&tool_use_id.as_str()) {
                // The Bash tool answers a failing command without an error
                // flag: the gate passed only if the command exited 0.
                return GateObservation {
                    passed: !is_error && runtime::bash_result_exited_zero(output),
                    output: output.clone(),
                };
            }
        }
    }
    GateObservation {
        passed: false,
        output: format!("gate was not executed exactly once: {expected}"),
    }
}

/// Record what the gate's exit settled, as an OBJECTIVE verdict about the
/// turn's own attempt.
///
/// This is the row the accuracy report's "model-only verdicts" share moves
/// off 100% with: every verdict the ledger held until now was an LLM saying
/// the work looked right, and a completion loop that drives to a model-only
/// green is the deepest form of appearance-over-results the design warns
/// about. A gate command's exit is the opposite kind of evidence, and it was
/// being observed and then thrown away.
///
/// Nothing is invented: with no checker there is no row (the same rule
/// `objective_verdict_from_exit` holds), and with no wire model on the turn —
/// a turn that never reached a provider — there is no route to credit, so
/// again no row. The model is read off the assistant message the provider
/// actually answered with, never guessed from settings.
pub fn record_gate_verdict(
    cwd: &std::path::Path,
    summary: &runtime::TurnSummary,
    attempt: &str,
    observation: &GateObservation,
) {
    if attempt.trim().is_empty() {
        return;
    }
    let Some(model) = summary
        .assistant_messages
        .iter()
        .rev()
        .find_map(|message| message.model.as_deref())
        .map(str::trim)
        .filter(|model| !model.is_empty())
    else {
        return;
    };
    let record = runtime::RouteOutcomeRecord::new(
        "main",
        "turn",
        model,
        if observation.passed {
            runtime::OUTCOME_COMPLETED
        } else {
            runtime::OUTCOME_FAILED
        },
    )
    .with_signal("verdict")
    .with_decision(runtime::DecisionKind::Verify)
    .with_verdict_basis(runtime::VerdictBasis::Objective)
    .with_attempt_key(attempt);
    let _ = runtime::record_route_outcome(cwd, &record);
}

/// The line a run ends with when a limit or the stall rule stopped it: what
/// stopped it and what the person can do next (t-122771). A person's resume
/// renews the four limits, so `/goal resume` goes on.
fn stopped_line(state: &GoalState, reason: &str) -> String {
    format!(
        "goal: {} (paused) · stopped: {reason} · /goal done if the goal is met, /goal resume to keep going",
        one_line(&state.objective, 72)
    )
}

/// How long a gate's command may stay in front: as long as the whole run, and
/// never less than the Bash tool gives a command by itself. A command that
/// outlasts its time moves to the background, and a gate that is not over has
/// not passed.
pub(crate) fn gate_timeout_ms(max_wall_clock_secs: u64) -> u64 {
    max_wall_clock_secs.saturating_mul(1_000).max(runtime::default_bash_timeout_ms())
}

fn prompt_for(state: &GoalState, kind: &GoalTurnKind) -> String {
    match *kind {
        GoalTurnKind::Plan => format!(
            "[zo:goal-plan]\nPersistent goal: {}\n\nPlan only: use TodoWrite once to split this goal into at most {} concrete items. Do not edit the workspace in this turn.",
            state.objective, state.max_plan_items
        ),
        GoalTurnKind::Action => {
            let changed = if state.objective_edited {
                "\n\nThe persistent goal changed since the prior turn. Reconcile the plan and act on the new objective."
            } else {
                ""
            };
            if state.ungated() {
                // No gate will say the goal is met, so the model is told how
                // the run ends: by turns that change nothing, or the person.
                format!(
                    "[zo:goal-action]\nPersistent goal: {}{changed}\n\nTake the next concrete actions toward this goal in this bounded turn. Preserve prior progress and do not ask the absent user a question. No gate checks this goal: when nothing is left to do toward it, say so and change nothing — the run stops after turns that change nothing, and only the person marks it done.",
                    state.objective
                )
            } else {
                format!(
                    "[zo:goal-action]\nPersistent goal: {}{changed}\n\nTake the next concrete actions toward this goal in this bounded turn. Preserve prior progress, do not ask the absent user a question, and do not declare the goal complete: the controller decides only from its explicit completion policy.",
                    state.objective
                )
            }
        }
        GoalTurnKind::Gate { index } => {
            let check = &state.checks[index];
            format!(
                "[zo:goal-gate]\nPersistent goal: {}\n\nRun this exact command once with the Bash tool, with `timeout` {}, and do not edit files in this turn:\n\n{}\n\nReport its real output. Do not replace it with another command and do not claim success without the tool result.",
                state.objective, gate_timeout_ms(state.max_wall_clock_secs), check
            )
        }
        GoalTurnKind::Repair { index } => {
            let check = &state.checks[index];
            let output = state
                .last_failed_gate
                .as_ref()
                .map_or("gate failed without output", |failed| failed.output.as_str());
            format!(
                "[zo:goal-repair]\nPersistent goal: {}\n\nThe gate failed. Fix the root cause in the workspace in this bounded turn. Do not rerun the gate yourself; the controller will rerun it only if the workspace changed.\n\nGate command:\n{}\n\nFailure output:\n{}",
                state.objective, check, output
            )
        }
        GoalTurnKind::Condition => format!(
            "[zo:goal-condition]\nPersistent goal: {}\n\nRun this exact completion condition once with the Bash tool, with `timeout` {}, and do not edit files:\n\n{}",
            state.objective,
            gate_timeout_ms(state.max_wall_clock_secs),
            state.until.as_deref().unwrap_or_default()
        ),
    }
}

fn sidecar_path(session_path: &Path) -> PathBuf {
    session_path.with_extension("goal.json")
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

fn one_line(text: &str, max_chars: usize) -> String {
    let folded = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if folded.chars().count() <= max_chars {
        return folded;
    }
    let mut out = folded
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect::<String>();
    out.push('…');
    out
}

fn bounded_output(output: &str, max_chars: u64) -> String {
    one_line(output, usize::try_from(max_chars).unwrap_or(usize::MAX))
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// How long a screen check waits for what it names: the gate is the check,
/// not the wait — a window or a line the goal's last turn left on the screen
/// is there within ten seconds.
const SCREEN_GATE_TIMEOUT_MS: u64 = 10_000;

/// The command a `--check` value's gate runs (`commands::GoalCheck`). A screen
/// check asks the window's Computer Use shim, whose exit code is the verdict
/// (a refusal or a timeout exits 1).
pub(crate) fn gate_command(check: &str) -> String {
    use commands::GoalCheck;
    let screen = |what: &str| {
        format!(
            "{} wait-for {what} --timeout-ms {SCREEN_GATE_TIMEOUT_MS} --json",
            tools::COMPUTER_SHIM
        )
    };
    match GoalCheck::parse(check) {
        Ok(GoalCheck::CargoFmt) => "cargo fmt --all --check".to_string(),
        Ok(GoalCheck::CargoCheck) => "cargo check --workspace".to_string(),
        Ok(GoalCheck::CargoTest) => "cargo test --workspace".to_string(),
        Ok(GoalCheck::CargoClippy) => {
            "cargo clippy --workspace --all-targets --no-deps -- -D warnings".to_string()
        }
        Ok(GoalCheck::GitDiff) => "git diff --quiet".to_string(),
        Ok(GoalCheck::GitDiffCheck) => "git diff --check".to_string(),
        Ok(GoalCheck::Grep(pattern)) => format!("rg --quiet -- {} .", shell_quote(&pattern)),
        Ok(GoalCheck::ScreenWindow(title)) => screen(&format!("--window {}", shell_quote(&title))),
        Ok(GoalCheck::ScreenText(text)) => screen(&format!("--text {} --ocr", shell_quote(&text))),
        Ok(GoalCheck::Command(command)) => command,
        Err(_) => check.trim().to_string(),
    }
}

/// 워크스페이스 내용 지문. Git 트리에서는 HEAD + tracked diff + staged diff +
/// untracked contents를 재고, Git 밖 테스트/임시 디렉터리에서는 제한된 재귀
/// 해시로 떨어진다. 파일명 목록만 재면 이미 dirty인 파일을 다시 고친 변화가
/// 보이지 않으므로 실제 바이트를 센다.
pub fn workspace_fingerprint(cwd: &Path) -> io::Result<String> {
    let mut hasher = DefaultHasher::new();
    let head = Command::new("git")
        .args(["rev-parse", "--verify", "HEAD"])
        .current_dir(cwd)
        .output();
    if let Ok(head) = head {
        if head.status.success() {
            head.stdout.hash(&mut hasher);
            for args in [
                &["diff", "--binary", "--no-ext-diff", "HEAD"][..],
                &["diff", "--cached", "--binary", "--no-ext-diff"][..],
            ] {
                let output = Command::new("git").args(args).current_dir(cwd).output()?;
                output.status.code().hash(&mut hasher);
                output.stdout.hash(&mut hasher);
                output.stderr.hash(&mut hasher);
            }
            let untracked = Command::new("git")
                .args(["ls-files", "--others", "--exclude-standard", "-z"])
                .current_dir(cwd)
                .output()?;
            for relative in untracked.stdout.split(|byte| *byte == 0) {
                if relative.is_empty() {
                    continue;
                }
                relative.hash(&mut hasher);
                hash_file(&cwd.join(relative_path(relative)), &mut hasher)?;
            }
            return Ok(format!("{:016x}", hasher.finish()));
        }
    }
    hash_tree(cwd, cwd, &mut hasher)?;
    Ok(format!("{:016x}", hasher.finish()))
}

#[cfg(unix)]
fn relative_path(bytes: &[u8]) -> PathBuf {
    use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
    PathBuf::from(OsStr::from_bytes(bytes))
}

#[cfg(not(unix))]
fn relative_path(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

fn hash_file(path: &Path, hasher: &mut DefaultHasher) -> io::Result<()> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut buffer = vec![0u8; 64 * 1024].into_boxed_slice();
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        buffer[..read].hash(hasher);
    }
    Ok(())
}

fn hash_tree(root: &Path, directory: &Path, hasher: &mut DefaultHasher) -> io::Result<()> {
    let mut entries = std::fs::read_dir(directory)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let file_name = entry.file_name();
        if matches!(file_name.to_str(), Some(".git" | "target" | "node_modules")) {
            continue;
        }
        let path = entry.path();
        path.strip_prefix(root).unwrap_or(&path).hash(hasher);
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            hash_tree(root, &path, hasher)?;
        } else if file_type.is_file() {
            hash_file(&path, hasher)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        workspace_fingerprint, GateObservation, GoalController, GoalPhase, GoalTurnKind,
        GoalTurnReport,
    };

    #[test]
    fn footer_snapshot_distinguishes_goal_terminal_and_paused_states() {
        use super::{footer_status_from_snapshot, GoalFooterStatus};

        assert_eq!(
            footer_status_from_snapshot("ship (running)", "on · turns 1/12"),
            Some(GoalFooterStatus::Pursuing)
        );
        assert_eq!(
            footer_status_from_snapshot("ship (saved)", "off"),
            Some(GoalFooterStatus::Unmet)
        );
        assert_eq!(
            footer_status_from_snapshot("ship (paused)", "off · stopped explicitly"),
            Some(GoalFooterStatus::Paused)
        );
        assert_eq!(
            footer_status_from_snapshot(
                "ship (paused)",
                "off · workspace unchanged after repair; the same gate was not rerun",
            ),
            Some(GoalFooterStatus::Stalled)
        );
        // The stall an ungated run ends with, as the status line cuts it.
        assert_eq!(
            footer_status_from_snapshot(
                "ship (paused)",
                "off · two unattended turns made no workspace, gate, or todo progr…",
            ),
            Some(GoalFooterStatus::Stalled)
        );
        assert_eq!(
            footer_status_from_snapshot("ship (paused)", "off · output-token limit reached (8/8)"),
            Some(GoalFooterStatus::HitAutonomousLimits)
        );
        assert_eq!(
            footer_status_from_snapshot("ship (completed)", "off"),
            Some(GoalFooterStatus::Achieved)
        );
        assert_eq!(footer_status_from_snapshot("none", "off"), None);
    }
    use std::fs;

    /// A gate turn that ran `command` once, as the Bash tool answered it.
    fn gate_turn(command: &str, answer: &serde_json::Value, is_error: bool) -> runtime::TurnSummary {
        use core_types::session::{ContentBlock, ConversationMessage};
        runtime::TurnSummary {
            assistant_messages: vec![ConversationMessage::assistant(vec![ContentBlock::ToolUse {
                id: "gate-1".into(),
                name: "bash".into(),
                input: serde_json::json!({ "command": command }).to_string(),
            }])],
            tool_results: vec![ConversationMessage::tool_result("gate-1", "bash", answer.to_string(), is_error)],
            prompt_cache_events: Vec::new(),
            iterations: 1,
            usage: runtime::TokenUsage::default(),
            turn_output_tokens: 0,
            auto_compaction: None,
            microcompact: None,
            verification_issues: Vec::new(),
            budget_exhausted: None,
            unanswered_attempts: None,
        }
    }

    /// The Bash tool answers a failing command without an error flag — its
    /// exit code is in the answer. A gate is passed only by a zero exit: a
    /// failing `cargo test` gate must never complete the goal.
    #[test]
    fn a_gate_passes_on_its_commands_real_exit_code_not_on_the_tool_answering() {
        use super::observe_gate;
        let gate = "cargo test --workspace";
        let failed = gate_turn(
            gate,
            &serde_json::json!({ "stdout": "test result: FAILED", "stderr": "", "interrupted": false,
                "returnCodeInterpretation": "exit_code:101" }),
            false,
        );
        assert!(!observe_gate(&failed, gate).passed, "exit 101 is a failed gate");
        let killed = gate_turn(
            gate,
            &serde_json::json!({ "stdout": "", "stderr": "", "interrupted": false, "returnCodeInterpretation": "signal" }),
            false,
        );
        assert!(!observe_gate(&killed, gate).passed, "a killed gate did not pass");
        let green = gate_turn(
            gate,
            &serde_json::json!({ "stdout": "test result: ok", "stderr": "", "interrupted": false, "returnCodeInterpretation": null }),
            false,
        );
        let observed = observe_gate(&green, gate);
        assert!(observed.passed, "{}", observed.output);
        let refused = gate_turn(gate, &serde_json::json!({ "stdout": "", "interrupted": false }), true);
        assert!(!observe_gate(&refused, gate).passed, "a refused call ran nothing");
    }

    /// A screen check is the window's Computer Use shim waiting for what it
    /// names, bounded: its exit code is the gate's verdict.
    #[test]
    fn a_screen_check_waits_through_the_computer_shim_and_its_exit_is_the_verdict() {
        use super::{gate_command, SCREEN_GATE_TIMEOUT_MS};
        assert_eq!(
            gate_command("screen:window:Order #12"),
            format!("{} wait-for --window 'Order #12' --timeout-ms {SCREEN_GATE_TIMEOUT_MS} --json", tools::COMPUTER_SHIM)
        );
        assert_eq!(
            gate_command("screen:text:Payment received"),
            format!(
                "{} wait-for --text 'Payment received' --ocr --timeout-ms {SCREEN_GATE_TIMEOUT_MS} --json",
                tools::COMPUTER_SHIM
            )
        );
        assert_eq!(gate_command("cargo:test"), "cargo test --workspace");
        assert_eq!(gate_command("grep:TODO"), "rg --quiet -- 'TODO' .");
        assert_eq!(gate_command("just verify"), "just verify");
        // The window's CLI takes the line the gate runs.
        let words = shell_words(&gate_command("screen:window:Order #12"));
        assert!(zerocode_core_parses(&words[1..]), "{words:?}");
    }

    /// Split a gate line the way the shell does for the quoting it uses.
    fn shell_words(line: &str) -> Vec<String> {
        let mut words = Vec::new();
        let mut word = String::new();
        let mut quoted = false;
        for character in line.chars() {
            match character {
                '\'' => quoted = !quoted,
                ' ' if !quoted => {
                    if !word.is_empty() {
                        words.push(std::mem::take(&mut word));
                    }
                }
                other => word.push(other),
            }
        }
        if !word.is_empty() {
            words.push(word);
        }
        words
    }

    fn zerocode_core_parses(words: &[String]) -> bool {
        zerocode_core::computer_use::parse_command(words).is_ok()
    }

    fn controller() -> (tempfile::TempDir, GoalController) {
        let temp = tempfile::tempdir().expect("tempdir");
        let transcript = temp.path().join("session.jsonl");
        fs::write(&transcript, "").expect("transcript");
        (temp, GoalController::load(&transcript, None, false))
    }

    /// What one turn of a goal left behind: the workspace before and after,
    /// and nothing else — no gate, no block, no error.
    fn turn_report(before: &str, after: &str) -> GoalTurnReport {
        GoalTurnReport {
            output_tokens: 1,
            active_millis: 1,
            workspace_before: before.to_string(),
            workspace_fingerprint: after.to_string(),
            gate: None,
            permission_blocked: false,
            question_blocked: false,
            cancelled: false,
            error: None,
            todo_completed_delta: 0,
        }
    }

    /// The person's report (t-122771, 11-20): `/goal <objective>` only saved
    /// the goal and nothing started. Writing a goal starts it — with no gate,
    /// its plan turn is the next one — and the one line says how the run
    /// ends and what bounds it.
    #[test]
    fn a_bare_goal_starts_at_once_and_says_what_it_armed() {
        let (_temp, mut controller) = controller();
        let result = controller.apply("ship it", None).expect("start");
        assert!(result.started);
        assert!(result.armed, "a person's start renews the session's budget");
        assert!(controller.is_running());
        assert_eq!(controller.objective(), Some("ship it"));
        let limits = &controller.limits;
        assert_eq!(
            result.notice,
            format!(
                "goal: running · \"ship it\" · no gate: ends after {} turns with no change, at a limit, or on /goal done · four limits armed (turns {} · continuations {} · output tokens {} · {}s)",
                limits.max_stalled_turns,
                limits.max_assistant_turns,
                limits.max_continuations,
                limits.max_output_tokens,
                limits.max_wall_clock_secs
            )
        );
        assert!(controller.status_report().contains("(running) · autonomous: on · action 0 · no gate"));
        let turn = controller.dispatch_next().expect("dispatch").expect("turn");
        assert_eq!(turn.kind, GoalTurnKind::Plan);

        // A gated start keeps its words, and its limits are named the same way.
        let (_gated_temp, mut gated) = self::controller();
        let result = gated
            .apply("start ship it --check \"just verify\" --max-turns 3 --no-plan", None)
            .expect("start");
        assert!(result.started);
        assert!(
            result
                .notice
                .starts_with("goal: running · \"ship it\" · 1 gate(s) · four limits armed (turns 3 · "),
            "{}",
            result.notice
        );
        let turn = gated.dispatch_next().expect("dispatch").expect("turn");
        assert_eq!(turn.kind, GoalTurnKind::Action);
    }

    /// `start` and its alias `set` start a goal with no gate as well: the
    /// old refusal ("needs a --check gate") is gone with the save-only bare
    /// form.
    #[test]
    fn start_and_set_start_a_goal_without_a_gate_too() {
        for line in ["start ship it", "set ship it", "ship it --no-plan"] {
            let (_temp, mut controller) = controller();
            let result = controller.apply(line, None).expect(line);
            assert!(result.started, "{line}: {}", result.notice);
            assert!(controller.is_running(), "{line}: {}", result.notice);
            assert_eq!(controller.objective(), Some("ship it"), "{line}");
        }
    }

    /// The save-only road stays: `/goal edit <objective>` keeps a goal
    /// without starting it, says how to start it, and `/goal resume` does.
    #[test]
    fn edit_saves_a_goal_without_starting_it() {
        let (_temp, mut controller) = controller();
        let result = controller.apply("edit ship it", None).expect("edit");
        assert!(!result.started);
        assert!(!result.armed);
        assert!(!controller.is_running());
        assert_eq!(controller.objective(), Some("ship it"));
        assert_eq!(result.notice, "goal: saved · autonomous off (/goal resume starts it)");
        assert!(controller.dispatch_next().expect("dispatch").is_none());

        let resumed = controller.apply("resume", None).expect("resume");
        assert!(!resumed.started);
        assert!(resumed.armed);
        assert!(controller.is_running(), "{}", resumed.notice);
        let turn = controller.dispatch_next().expect("dispatch").expect("turn");
        assert_eq!(turn.kind, GoalTurnKind::Action);
    }

    /// With no gate the controller has nothing to observe the goal met by:
    /// every turn after the plan is another action, the model is told how
    /// the run ends, and the goal never completes itself — however many
    /// turns change the workspace.
    #[test]
    fn an_ungated_goal_acts_again_and_never_completes_itself() {
        let (_temp, mut controller) = controller();
        controller.apply("ship it", None).expect("start");
        let mut kinds = Vec::new();
        for step in 0..4 {
            let turn = controller.dispatch_next().expect("dispatch").expect("turn");
            assert_eq!(controller.expected_gate(&turn), None);
            if turn.kind == GoalTurnKind::Action {
                assert!(turn.prompt.contains("No gate checks this goal"), "{}", turn.prompt);
                assert!(!turn.prompt.contains("do not declare the goal complete"), "{}", turn.prompt);
            }
            kinds.push(turn.kind.clone());
            controller
                .record_turn(&turn, turn_report(&format!("w{step}"), &format!("w{}", step + 1)))
                .expect("record");
        }
        assert_eq!(
            kinds,
            [GoalTurnKind::Plan, GoalTurnKind::Action, GoalTurnKind::Action, GoalTurnKind::Action]
        );
        assert!(controller.is_running());
        assert!(!controller.status_report().contains("completed"));

        // A gated action prompt keeps its words.
        let (_gated_temp, mut gated) = self::controller();
        gated.apply("start ship --check 'true' --no-plan", None).expect("start");
        let turn = gated.dispatch_next().expect("dispatch").expect("turn");
        assert!(turn.prompt.contains("do not declare the goal complete"), "{}", turn.prompt);
    }

    /// The run a read-only session cannot move ends by the stall rule: two
    /// turns that change nothing pause it. Most often the work is done, so
    /// the line says what happened and what to do next, and the footer says
    /// it stalled.
    #[test]
    fn an_ungated_goal_stops_after_two_turns_without_progress() {
        use super::{footer_status_from_snapshot, GoalFooterStatus};

        let (_temp, mut controller) = controller();
        controller.limits.max_stalled_turns = 2;
        controller.apply("ship it --no-plan", None).expect("start");
        let first = controller.dispatch_next().expect("dispatch").expect("turn");
        let notice = controller.record_turn(&first, turn_report("w", "w")).expect("record");
        assert!(controller.is_running(), "one turn without change is not a stall yet");
        assert!(notice.contains("(running)"), "{notice}");
        let second = controller.dispatch_next().expect("dispatch").expect("turn");
        let notice = controller.record_turn(&second, turn_report("w", "w")).expect("record");
        assert_eq!(
            notice,
            "goal: ship it (paused) · stopped: 2 turns in a row changed nothing · /goal done if the goal is met, /goal resume to keep going"
        );
        assert!(!controller.is_running());
        assert!(controller.dispatch_next().expect("dispatch").is_none());
        let (goal, autonomous) = controller.status_fields();
        assert!(autonomous.contains("turns made no workspace"), "{autonomous}");
        assert_eq!(
            footer_status_from_snapshot(&goal, &autonomous),
            Some(GoalFooterStatus::Stalled)
        );
    }

    /// A run a limit stops outside a turn's own report — by the session's
    /// budget, or at its dispatch — gets a line that says what stopped it;
    /// a running or completed goal has none.
    #[test]
    fn a_limit_stop_says_what_stopped_the_run() {
        let (_temp, mut controller) = controller();
        controller.apply("ship it --no-plan", None).expect("start");
        assert_eq!(controller.stop_line(), None);
        controller
            .pause_for_session_limit("session continuation limit reached (8/8)")
            .expect("pause");
        assert_eq!(
            controller.stop_line().as_deref(),
            Some("goal: ship it (paused) · stopped: session continuation limit reached (8/8) · /goal done if the goal is met, /goal resume to keep going")
        );

        let (_bounded_temp, mut bounded) = self::controller();
        bounded.apply("ship it --no-plan", None).expect("start");
        let state = bounded.state.as_mut().expect("state");
        state.dispatched_turns = 1;
        state.continuations = state.max_continuations;
        assert!(bounded.dispatch_next().expect("dispatch").is_none());
        let line = bounded.stop_line().expect("the dispatch's pause has a line");
        assert!(line.contains("· stopped: continuation limit reached"), "{line}");
        bounded.apply("done", None).expect("done");
        assert_eq!(bounded.stop_line(), None);
    }

    /// A goal's time is what its own turns took, whatever stands between two of
    /// them, and its limit stops the run once they have used it. The state file
    /// of a zo that also ran a clock beside them is read all the same.
    #[test]
    fn a_goals_time_is_what_its_own_turns_took() {
        let (temp, mut controller) = controller();
        controller.apply("ship it --no-plan", None).expect("start");
        let limit = controller.limits.max_wall_clock_secs * 1_000;
        for (took, so_far) in [(7_000, 7_000), (limit - 7_001, limit - 1), (1, limit)] {
            let turn = controller.dispatch_next().expect("dispatch").expect("a turn within the limit");
            let report = GoalTurnReport { active_millis: took, ..turn_report("a", "b") };
            let notice = controller.record_turn(&turn, report).expect("record");
            let spent = controller.state.as_ref().expect("state").active_millis;
            assert_eq!((spent, controller.is_running()), (so_far, so_far < limit), "{notice}");
        }
        assert!(controller.status_report().contains("wall-clock limit reached"));

        let mut stored: serde_json::Value =
            serde_json::from_slice(&fs::read(&controller.path).expect("state file")).expect("state");
        stored["active_since_unix_ms"] = serde_json::json!(1);
        fs::write(&controller.path, stored.to_string()).expect("older state file");
        let loaded = GoalController::load(&temp.path().join("session.jsonl"), Some("ship it"), false);
        assert_eq!(loaded.state, controller.state);
    }

    /// A limit stopped the run. Reopening the session renews nothing — the
    /// run comes back paused with its counts — while the person's
    /// `/goal resume` renews the four limits, so the next dispatch runs: the
    /// footer's `(/goal resume)` is not a dead end (t-122771).
    #[test]
    fn only_a_persons_resume_renews_the_limits() {
        let (temp, mut controller) = controller();
        let transcript = temp.path().join("session.jsonl");
        controller.apply("ship it --no-plan", None).expect("start");
        let state = controller.state.as_mut().expect("state");
        state.dispatched_turns = 1;
        state.continuations = state.max_continuations;
        state.assistant_turns = state.max_assistant_turns - 1;
        state.stalled_turns = 1;
        assert!(controller.dispatch_next().expect("dispatch").is_none(), "the limit stops it");
        assert!(!controller.is_running());

        let mut loaded = GoalController::load(&transcript, Some("ship it"), true);
        assert!(!loaded.is_running());
        assert!(loaded.dispatch_next().expect("dispatch").is_none());
        let kept = loaded.state.as_ref().expect("state");
        assert_eq!(kept.continuations, kept.max_continuations, "a reopened session renewed the limits");
        assert_eq!(kept.assistant_turns, kept.max_assistant_turns - 1);

        let resumed = loaded.apply("resume", None).expect("resume");
        assert!(resumed.armed);
        assert_eq!(resumed.notice, "goal: autonomous continuation resumed · four limits renewed");
        let renewed = loaded.state.as_ref().expect("state");
        assert_eq!(
            (renewed.continuations, renewed.assistant_turns, renewed.stalled_turns),
            (0, 0, 0)
        );
        let turn = loaded.dispatch_next().expect("dispatch").expect("the resumed run goes on");
        assert_eq!(turn.kind, GoalTurnKind::Action);
    }

    /// `--every` spaces an ungated goal's actions: after one, the next waits.
    #[test]
    fn an_ungated_goal_waits_every_between_its_actions() {
        let (_temp, mut controller) = controller();
        controller
            .apply("watch the deploy --every 30s --no-plan", None)
            .expect("start");
        let turn = controller.dispatch_next().expect("dispatch").expect("turn");
        controller.record_turn(&turn, turn_report("a", "b")).expect("record");
        assert!(controller.next_wakeup().is_some());
        assert!(controller.dispatch_next().expect("dispatch").is_none(), "the next action waits 30s");
        assert!(controller.status_report().contains("(running)"));
    }

    /// `/goal stop` pauses a goal started bare, `/goal resume` goes on with
    /// it, and only `/goal done` records it achieved.
    #[test]
    fn stop_and_done_end_a_bare_goal() {
        let (_temp, mut controller) = controller();
        controller.apply("ship it", None).expect("start");
        let stopped = controller.apply("stop", None).expect("stop");
        assert_eq!(stopped.notice, "goal: stopped · objective preserved");
        assert!(!controller.is_running());
        assert!(controller.dispatch_next().expect("dispatch").is_none());
        controller.apply("resume", None).expect("resume");
        assert!(controller.is_running());
        let done = controller.apply("done", None).expect("done");
        assert_eq!(done.notice, "goal: completed explicitly");
        assert!(!controller.is_running());
        assert!(controller.status_report().contains("(completed)"));
    }

    /// Reopening a session starts nothing by itself: a goal an older zo left
    /// saved (its bare `/goal <objective>` only saved) stays saved, and a
    /// running one comes back paused until `/goal resume`.
    #[test]
    fn a_reopened_session_starts_no_goal_by_itself() {
        use super::GoalState;
        use commands::GoalOptions;

        let (temp, mut controller) = controller();
        let transcript = temp.path().join("session.jsonl");
        let options = GoalOptions {
            checks: vec!["just verify".to_string()],
            ..GoalOptions::default()
        };
        controller.state = Some(GoalState::new("ship it".to_string(), &options, false, &controller.limits));
        controller.persist().expect("persist the saved goal");
        for resumed in [true, false] {
            let mut loaded = GoalController::load(&transcript, Some("ship it"), resumed);
            assert!(!loaded.is_running(), "resumed {resumed}");
            assert!(loaded.status_report().contains("(saved)"), "resumed {resumed}");
            assert!(loaded.dispatch_next().expect("dispatch").is_none(), "resumed {resumed}");
        }

        controller.apply("ship it", None).expect("start");
        assert!(controller.is_running());
        let mut loaded = GoalController::load(&transcript, Some("ship it"), true);
        assert!(!loaded.is_running());
        assert!(loaded.status_report().contains("(paused)"), "{}", loaded.status_report());
        assert!(loaded.status_report().contains("session resumed"), "{}", loaded.status_report());
        assert!(loaded.dispatch_next().expect("dispatch").is_none());
    }

    /// t-117004: with `--allow-writes` every goal turn but the plan keeps the
    /// session's own rules — a gate's command included, so one needing
    /// approval stops for a person — and the plan, which only plans, keeps
    /// just its `TodoWrite`; without the flag the action and gate turns are
    /// held read-only for that reason.
    #[test]
    fn goal_turns_carry_what_they_may_write() {
        use crate::autonomy::TurnWrites;
        use runtime::ReadOnlyHold;

        let held = TurnWrites::ReadOnly(ReadOnlyHold::RunWithoutAllowWrites);
        let plan = TurnWrites::ReadOnly(ReadOnlyHold::GoalPlanTurn);
        for (flag, action, gate) in [
            (" --allow-writes", TurnWrites::Session, TurnWrites::Session),
            ("", held, held),
        ] {
            let (_temp, mut controller) = controller();
            controller
                .apply(&format!("start ship --check 'true'{flag}"), None)
                .expect("start");
            assert_eq!(controller.allows_writes(), !flag.is_empty());
            let mut seen = Vec::new();
            for _ in 0..3 {
                let turn = controller.dispatch_next().expect("dispatch").expect("turn");
                seen.push((turn.kind.clone(), turn.writes()));
                controller
                    .record_turn(
                        &turn,
                        GoalTurnReport {
                            output_tokens: 1,
                            active_millis: 1,
                            workspace_before: "a".to_string(),
                            workspace_fingerprint: "b".to_string(),
                            gate: None,
                            permission_blocked: false,
                            question_blocked: false,
                            cancelled: false,
                            error: None,
                            todo_completed_delta: 0,
                        },
                    )
                    .expect("record");
            }
            assert_eq!(
                seen,
                vec![
                    (GoalTurnKind::Plan, plan),
                    (GoalTurnKind::Action, action),
                    (GoalTurnKind::Gate { index: 0 }, gate),
                ],
                "flag {flag:?}"
            );
        }
    }

    #[test]
    fn planned_goal_dispatches_a_plan_before_action() {
        let (_temp, mut controller) = controller();
        controller
            .apply("start ship it --check 'true'", None)
            .expect("start");

        let turn = controller.dispatch_next().expect("dispatch").expect("turn");

        assert_eq!(turn.kind, GoalTurnKind::Plan);
    }

    #[test]
    fn provider_rate_limit_schedules_resume_without_pausing_the_goal() {
        let (_temp, mut controller) = controller();
        controller
            .apply("start ship --check 'true' --no-plan", None)
            .expect("start");
        let turn = controller.dispatch_next().expect("dispatch").expect("turn");
        controller
            .record_turn(
                &turn,
                GoalTurnReport {
                    output_tokens: 0,
                    active_millis: 1,
                    workspace_before: "a".to_string(),
                    workspace_fingerprint: "a".to_string(),
                    gate: None,
                    permission_blocked: false,
                    question_blocked: false,
                    cancelled: false,
                    error: Some("429 rate limit; retry-after: 90".to_string()),
                    todo_completed_delta: 0,
                },
            )
            .expect("record");

        let state = controller.state.as_ref().expect("state");
        assert_eq!(state.phase, GoalPhase::Running);
        assert!(matches!(
            state.scheduled_trigger,
            Some(crate::autonomy::scheduler::Trigger::ProviderReset { .. })
        ));
        assert!(controller.next_wakeup().is_some());
    }

    #[test]
    fn autonomy_status_carries_pause_reason_and_clear_removes_it() {
        let (_temp, mut controller) = controller();
        controller.apply("start ship --check 'true' --no-plan", None).unwrap();
        controller.apply("pause", None).unwrap();
        let state = controller.state.as_ref().unwrap();
        let status = controller.autonomy_status().unwrap();
        assert_eq!(status.phase, "paused");
        assert_eq!(status.pause_reason, state.pause_reason);
        assert!(status.pause_reason.is_some());
        let wire = serde_json::to_value(&status).unwrap();
        assert_eq!(wire["pause_reason"], status.pause_reason.unwrap());
        controller.apply("clear", None).unwrap();
        assert!(controller.autonomy_status().is_none());
    }

    #[test]
    fn transient_failures_use_three_backoffs_then_pause() {
        let (_temp, mut controller) = controller();
        controller
            .apply("start ship --check 'true' --no-plan", None)
            .expect("start");
        let turn = controller.dispatch_next().expect("dispatch").expect("turn");

        for _ in 0..4 {
            controller
                .record_turn(
                    &turn,
                    GoalTurnReport {
                        output_tokens: 0,
                        active_millis: 1,
                        workspace_before: "a".to_string(),
                        workspace_fingerprint: "a".to_string(),
                        gate: None,
                        permission_blocked: false,
                        question_blocked: false,
                        cancelled: false,
                        error: Some("network timeout".to_string()),
                        todo_completed_delta: 0,
                    },
                )
                .expect("record");
        }

        assert_eq!(
            controller.state.as_ref().map(|state| state.phase),
            Some(GoalPhase::Paused)
        );
    }

    #[test]
    fn until_condition_completes_only_from_its_observed_command() {
        let (_temp, mut controller) = controller();
        controller
            .apply("start deploy --until \"test -f ready\" --no-plan", None)
            .expect("start");
        let action = controller.dispatch_next().expect("dispatch").expect("action");
        controller
            .record_turn(
                &action,
                GoalTurnReport {
                    output_tokens: 1,
                    active_millis: 1,
                    workspace_before: "a".to_string(),
                    workspace_fingerprint: "a".to_string(),
                    gate: None,
                    permission_blocked: false,
                    question_blocked: false,
                    cancelled: false,
                    error: None,
                    todo_completed_delta: 0,
                },
            )
            .expect("action");
        let condition = controller
            .dispatch_next()
            .expect("dispatch")
            .expect("condition");
        assert_eq!(condition.kind, GoalTurnKind::Condition);
        assert_eq!(controller.expected_gate(&condition), Some("test -f ready"));
        controller
            .record_turn(
                &condition,
                GoalTurnReport {
                    output_tokens: 1,
                    active_millis: 1,
                    workspace_before: "a".to_string(),
                    workspace_fingerprint: "a".to_string(),
                    gate: Some(GateObservation {
                        passed: true,
                        output: String::new(),
                    }),
                    permission_blocked: false,
                    question_blocked: false,
                    cancelled: false,
                    error: None,
                    todo_completed_delta: 0,
                },
            )
            .expect("condition");

        assert!(controller.status_report().contains("completed"));
    }

    /// In front the Bash tool waits two minutes by itself. A check that ran longer
    /// moved to the background, which read as a gate that had not passed.
    #[test]
    fn a_checks_command_may_stay_in_front_as_long_as_the_run() {
        for (words, kind) in [
            ("start ship it --check \"cargo test\" --no-plan", GoalTurnKind::Gate { index: 0 }),
            ("start ship it --until \"cargo test\" --no-plan", GoalTurnKind::Condition),
        ] {
            let (_temp, mut controller) = controller();
            controller.apply(words, None).expect("start");
            let action = controller.dispatch_next().expect("dispatch").expect("action");
            controller.record_turn(&action, turn_report("a", "b")).expect("record");
            let check = controller.dispatch_next().expect("dispatch").expect("check");
            assert_eq!(check.kind, kind);
            let asked = format!("with `timeout` {},", controller.limits.max_wall_clock_secs * 1_000);
            assert!(check.prompt.contains(&asked), "{}", check.prompt);
            assert_eq!(check.prompt.split("\n\n").nth(2), Some("cargo test"), "the command is a paragraph of its own");
        }
        // A run bounded more tightly than one command leaves the command its time.
        assert_eq!(super::gate_timeout_ms(1), runtime::default_bash_timeout_ms());
    }

    #[test]
    fn unchanged_repair_pauses_before_the_same_gate_can_run_again() {
        let (_temp, mut controller) = controller();
        controller
            .apply("start fix it --check \"just verify\" --allow-writes --no-plan", None)
            .expect("start");
        let action = controller.dispatch_next().expect("dispatch").expect("action");
        controller
            .record_turn(
                &action,
                GoalTurnReport {
                    output_tokens: 10,
                    active_millis: 1,
                    workspace_before: "dirty-a".to_string(),
                    workspace_fingerprint: "dirty-a".to_string(),
                    gate: None,
                    permission_blocked: false,
                    question_blocked: false,
                    cancelled: false,
                    error: None,
                    todo_completed_delta: 0,
                },
            )
            .expect("record action");
        let gate = controller.dispatch_next().expect("dispatch").expect("gate");
        controller
            .record_turn(
                &gate,
                GoalTurnReport {
                    output_tokens: 5,
                    active_millis: 1,
                    workspace_before: "dirty-a".to_string(),
                    workspace_fingerprint: "dirty-a".to_string(),
                    gate: Some(GateObservation {
                        passed: false,
                        output: "red".to_string(),
                    }),
                    permission_blocked: false,
                    question_blocked: false,
                    cancelled: false,
                    error: None,
                    todo_completed_delta: 0,
                },
            )
            .expect("record gate");
        let repair = controller.dispatch_next().expect("dispatch").expect("repair");
        assert_eq!(repair.kind, GoalTurnKind::Repair { index: 0 });
        controller
            .record_turn(
                &repair,
                GoalTurnReport {
                    output_tokens: 5,
                    active_millis: 1,
                    workspace_before: "dirty-a".to_string(),
                    workspace_fingerprint: "dirty-a".to_string(),
                    gate: None,
                    permission_blocked: false,
                    question_blocked: false,
                    cancelled: false,
                    error: None,
                    todo_completed_delta: 0,
                },
            )
            .expect("record repair");
        assert!(!controller.is_running());
        assert!(controller.status_report().contains("workspace unchanged"));
        assert!(controller.dispatch_next().expect("dispatch").is_none());
    }

    #[test]
    fn approval_need_pauses_instead_of_being_bypassed() {
        let (_temp, mut controller) = controller();
        controller
            .apply("start fix it --check \"just verify\" --allow-writes --no-plan", None)
            .expect("start");
        let action = controller.dispatch_next().expect("dispatch").expect("action");
        controller
            .record_turn(
                &action,
                GoalTurnReport {
                    output_tokens: 1,
                    active_millis: 1,
                    workspace_before: "x".to_string(),
                    workspace_fingerprint: "x".to_string(),
                    gate: None,
                    permission_blocked: true,
                    question_blocked: false,
                    cancelled: false,
                    error: None,
                    todo_completed_delta: 0,
                },
            )
            .expect("record");
        assert!(controller.status_report().contains("approval required"));
        assert!(!controller.is_running());
    }

    #[test]
    fn a_green_explicit_gate_completes_but_does_not_forget_the_goal() {
        let (_temp, mut controller) = controller();
        controller
            .apply("start ship --check \"just verify\" --allow-writes --no-plan", None)
            .expect("start");
        let action = controller.dispatch_next().expect("dispatch").expect("action");
        controller
            .record_turn(
                &action,
                GoalTurnReport {
                    output_tokens: 10,
                    active_millis: 1,
                    workspace_before: "before".to_string(),
                    workspace_fingerprint: "changed".to_string(),
                    gate: None,
                    permission_blocked: false,
                    question_blocked: false,
                    cancelled: false,
                    error: None,
                    todo_completed_delta: 0,
                },
            )
            .expect("action");
        let gate = controller.dispatch_next().expect("dispatch").expect("gate");
        controller
            .record_turn(
                &gate,
                GoalTurnReport {
                    output_tokens: 2,
                    active_millis: 1,
                    workspace_before: "changed".to_string(),
                    workspace_fingerprint: "changed".to_string(),
                    gate: Some(GateObservation {
                        passed: true,
                        output: "green".to_string(),
                    }),
                    permission_blocked: false,
                    question_blocked: false,
                    cancelled: false,
                    error: None,
                    todo_completed_delta: 0,
                },
            )
            .expect("gate");
        assert_eq!(controller.objective(), Some("ship"));
        assert!(controller.status_report().contains("completed"));
        assert!(!controller.is_running());
    }

    /// Every axis stops a gated start and, since t-122771, a bare
    /// `/goal <objective>` with no gate as well.
    #[test]
    fn every_autonomous_axis_has_a_finite_hard_stop() {
        for start in ["start fix --check \"just verify\" --no-plan", "fix --no-plan"] {
            every_axis_stops(start);
        }
    }

    fn every_axis_stops(start: &str) {
        let (_temp, mut limits) = controller();
        limits.apply(start, None).expect("start");
        let state = limits.state.as_ref().expect("state");
        assert!(state.max_continuations > 0);
        assert!(state.max_assistant_turns > 0);
        assert!(state.max_output_tokens > 0);
        assert!(state.max_wall_clock_secs > 0);

        for axis in ["continuations", "assistant turns", "tokens", "wall clock"] {
            let (_temp, mut bounded) = controller();
            bounded.apply(start, None).expect("start");
            let state = bounded.state.as_mut().expect("state");
            match axis {
                "continuations" => {
                    state.dispatched_turns = 1;
                    state.continuations = state.max_continuations;
                }
                "assistant turns" => state.assistant_turns = state.max_assistant_turns,
                "tokens" => state.output_tokens = state.max_output_tokens,
                "wall clock" => state.active_millis = state.max_wall_clock_secs * 1_000,
                _ => unreachable!(),
            }
            assert!(bounded.dispatch_next().expect("dispatch").is_none(), "{start}: {axis}");
            assert!(!bounded.is_running(), "{start}: {axis}");
        }
    }

    #[test]
    fn completed_goal_survives_reload_and_clear_is_the_only_forget_path() {
        let (temp, mut controller) = controller();
        let transcript = temp.path().join("session.jsonl");
        controller
            .apply("start ship --check \"just verify\" --no-plan", None)
            .expect("start");
        controller.apply("complete", None).expect("complete");
        assert_eq!(controller.state.as_ref().map(|state| state.phase), Some(GoalPhase::Completed));
        let mut loaded = GoalController::load(&transcript, Some("ship"), true);
        assert_eq!(loaded.objective(), Some("ship"));
        assert!(loaded.status_report().contains("completed"));
        loaded.apply("clear", None).expect("clear");
        assert!(loaded.objective().is_none());
    }

    #[test]
    fn conversation_compaction_cannot_erase_the_persistent_goal() {
        let mut session = core_types::Session::new();
        session.session_goal = Some("ship the refactor".to_string());
        for index in 0..8 {
            session
                .push_user_text(format!("long message {index} {}", "x".repeat(200)))
                .expect("message");
        }
        let compacted = runtime::compact_session(
            &session,
            runtime::CompactionConfig {
                preserve_recent_messages: 1,
                max_estimated_tokens: 1,
                ..runtime::CompactionConfig::default()
            },
        );
        assert!(compacted.removed_message_count > 0);
        assert_eq!(
            compacted.compacted_session.session_goal.as_deref(),
            Some("ship the refactor")
        );
    }

    #[test]
    fn workspace_fingerprint_changes_with_contents_not_just_file_names() {
        let temp = tempfile::tempdir().expect("tempdir");
        let path = temp.path().join("a.txt");
        fs::write(&path, "one").expect("write one");
        let one = workspace_fingerprint(temp.path()).expect("fingerprint one");
        fs::write(&path, "two").expect("write two");
        let two = workspace_fingerprint(temp.path()).expect("fingerprint two");
        assert_ne!(one, two);
    }
}
