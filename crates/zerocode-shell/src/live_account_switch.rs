//! Unified live account switching across `zo`, interactive CLI panes, and wire sessions.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use tauri::{AppHandle, Emitter as _, Manager};
use zerocode_core::AgentKind;
use zerocode_core::live_account_switch::{
    LivePaneSafety, LiveProvider, LiveSwitchDecision, LiveTargetKind, decide_live_switch,
};
use zerocode_lane::PtyTransport as _;
use zerocode_orchestrator::terminal_exit::{ExitState, TerminalExitJournal};
use zerocode_shell_state::AppState;

use crate::account_switch::{PaneAccount, Stance};
use crate::agent_teams::ExitWitness;
use crate::cmd::board::{ResumeDoor, WakeWindow as _};
use crate::durable_lifecycle::terminal;
use crate::terminal_registry::{TerminalRegistry, lock_pty};
use crate::{ShellStateExt as _, TermId};

pub(crate) const MAX_PENDING_SWITCHES: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingSwitch {
    pub(crate) provider: LiveProvider,
    pub(crate) agent: AgentKind,
    pub(crate) target_account: Option<String>,
    pub(crate) seq: u64,
}

static PENDING_SWITCHES: OnceLock<Mutex<HashMap<TermId, PendingSwitch>>> = OnceLock::new();
static NEXT_PENDING_SEQ: AtomicU64 = AtomicU64::new(1);
static CODEX_PANE_ACCOUNTS: OnceLock<Mutex<HashMap<TermId, Option<String>>>> = OnceLock::new();
static IN_FLIGHT_RELAUNCHES: OnceLock<Mutex<HashSet<TermId>>> = OnceLock::new();
/// Where the last switch left a person's pane it could not move.
static LEFT_BEHIND: Mutex<BTreeMap<TermId, Stance>> = Mutex::new(BTreeMap::new());

fn left_behind() -> std::sync::MutexGuard<'static, BTreeMap<TermId, Stance>> {
    LEFT_BEHIND.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The window says it by `stance`; the log keeps the switch's own words.
fn leave_behind(state: &AppState, term: TermId, slug: &str, stance: Stance, why: &str) {
    crate::system_runtime::note_window_event(
        state.local_data_root(),
        &format!("term {term} ({slug}) skipped live account switch: {why}"),
    );
    note_left_behind(term, stance);
}

pub(crate) fn note_left_behind(term: TermId, stance: Stance) {
    left_behind().insert(term, stance);
}

/// What the last switch made of the panes no worker holds: owed a move at the
/// end of the turn, or left where it is and why.
pub(crate) fn stand_persons_panes(panes: &mut [PaneAccount]) {
    let left = left_behind();
    for pane in panes.iter_mut().filter(|pane| pane.worker.is_none()) {
        if pending_switch_for(pane.term).is_some() {
            pane.stance = Stance::TurnEnd;
        } else if let Some(stance) = left.get(&pane.term) {
            pane.stance = *stance;
        }
    }
}

fn pending_map() -> &'static Mutex<HashMap<TermId, PendingSwitch>> {
    PENDING_SWITCHES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn codex_pane_accounts() -> &'static Mutex<HashMap<TermId, Option<String>>> {
    CODEX_PANE_ACCOUNTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn in_flight_relaunches() -> &'static Mutex<HashSet<TermId>> {
    IN_FLIGHT_RELAUNCHES.get_or_init(|| Mutex::new(HashSet::new()))
}

pub(crate) struct InFlightGuard {
    term: TermId,
}

impl InFlightGuard {
    fn enter(term: TermId) -> Option<Self> {
        let mut held = in_flight_relaunches()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !held.insert(term) {
            return None;
        }
        Some(Self { term })
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut held = in_flight_relaunches()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        held.remove(&self.term);
    }
}

pub(crate) fn enter_relaunch_or_queue(
    term: TermId,
    provider: LiveProvider,
    agent: AgentKind,
    target_account: Option<&str>,
) -> Option<InFlightGuard> {
    let guard = InFlightGuard::enter(term);
    if guard.is_none() {
        queue_pending_switch(term, provider, agent, target_account);
    }
    guard
}

pub(crate) fn queue_pending_switch_in(
    map: &mut HashMap<TermId, PendingSwitch>,
    term: TermId,
    provider: LiveProvider,
    agent: AgentKind,
    target_account: Option<String>,
    seq: u64,
) {
    if !map.contains_key(&term)
        && map.len() >= MAX_PENDING_SWITCHES
        && let Some(oldest) = map
            .iter()
            .min_by_key(|(existing_term, entry)| (entry.seq, **existing_term))
            .map(|(existing_term, _)| *existing_term)
    {
        map.remove(&oldest);
    }
    map.insert(
        term,
        PendingSwitch {
            provider,
            agent,
            target_account,
            seq,
        },
    );
}

pub(crate) fn queue_pending_switch(
    term: TermId,
    provider: LiveProvider,
    agent: AgentKind,
    target_account: Option<&str>,
) {
    let seq = NEXT_PENDING_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut map = pending_map().lock().unwrap_or_else(PoisonError::into_inner);
    queue_pending_switch_in(
        &mut map,
        term,
        provider,
        agent,
        target_account.map(str::to_string),
        seq,
    );
}

pub(crate) fn remove_pending_switch(term: TermId) -> Option<PendingSwitch> {
    pending_map()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&term)
}

pub(crate) fn pending_switch_for(term: TermId) -> Option<PendingSwitch> {
    pending_map()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&term)
        .cloned()
}

/// Resolve the managed account ID actually carried by `env` for `agent` (`None` = system default).
pub(crate) fn resolved_account_for_env(
    config_root: &Path,
    agent: AgentKind,
    env: &[(String, String)],
) -> Option<String> {
    match agent {
        AgentKind::Claude => {
            crate::accounts::account_row_of_env(config_root, env).map(|account| account.id)
        }
        AgentKind::Codex => {
            let home = env
                .iter()
                .rev()
                .find(|(key, value)| {
                    key == zerocode_core::codex_account::HOME_VAR && !value.is_empty()
                })
                .map(|(_, value)| Path::new(value.as_str()))?;
            crate::codex_accounts::read_runtime_record(home)
                .account
                .or_else(|| {
                    crate::codex_accounts::read_store(config_root)
                        .selection
                        .active
                })
        }
        _ => None,
    }
}

/// Record the Codex account active when a pane launched (or `None` for system default).
pub(crate) fn note_launched_pane_account(state: &AppState, term: TermId, env: &[(String, String)]) {
    let has_codex_home = env
        .iter()
        .any(|(key, value)| key == zerocode_core::codex_account::HOME_VAR && !value.is_empty());
    let is_codex_pane = state.agent_terms().get(&term).copied() == Some(AgentKind::Codex.slug());
    if !has_codex_home && !is_codex_pane {
        return;
    }
    let account = resolved_account_for_env(state.config_root(), AgentKind::Codex, env);
    note_codex_pane_account(term, account.as_deref());
}

fn note_codex_pane_account(term: TermId, account: Option<&str>) {
    codex_pane_accounts()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(term, account.map(str::to_string));
}

fn current_pane_account(state: &AppState, agent: AgentKind, term: TermId) -> Option<String> {
    match agent {
        AgentKind::Claude => state.pane_accounts().get(&term).map(|p| p.account.clone()),
        AgentKind::Codex => codex_pane_accounts()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&term)
            .cloned()
            .flatten(),
        _ => None,
    }
}

/// Remove pending-switch and pane-account records when a terminal pane closes.
pub(crate) fn on_pane_closed(term: TermId) {
    remove_pending_switch(term);
    left_behind().remove(&term);
    codex_pane_accounts()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&term);
}

fn live_worker_terms_fail_closed() -> Option<HashSet<TermId>> {
    crate::orchestration::seated_live_workers_read()
        .map(|seats| seats.into_iter().map(|seat| seat.term).collect())
}

fn is_excluded_worker_or_shell(
    state: &AppState,
    worker_terms: &HashSet<TermId>,
    term: TermId,
) -> bool {
    worker_terms.contains(&term)
        || state.isolated_worker_terms().contains_key(&term)
        || state.shell_panes().contains(&term)
}

/// Handle a provider account switch across live `zo`, interactive CLI panes, and wire sessions.
pub(crate) fn on_account_switched(
    app: &AppHandle,
    provider: LiveProvider,
    target_account: Option<&str>,
) {
    let state = app.state::<AppState>();
    if provider == LiveProvider::Google {
        crate::shell_runtime::announce_google_login(&state, target_account);
        return;
    }
    let Some(agent) = provider.cli_agent() else {
        return;
    };

    match live_worker_terms_fail_closed() {
        None => {
            crate::system_runtime::note_window_event(
                state.local_data_root(),
                "live account switch: ledger unreadable, skipping CLI pane relaunches",
            );
        }
        Some(worker_terms) => {
            let slug = agent.slug();
            let candidate_terms: Vec<TermId> = state
                .agent_terms()
                .iter()
                .filter(|(_, pane_slug)| **pane_slug == slug)
                .map(|(term, _)| *term)
                .collect();

            let mut ready_panes = Vec::new();
            for term in candidate_terms {
                // Fail closed on any ledger worker (all agents) and isolated/shell panes:
                // ledger workers carry dedicated identities/env and are governed by the ledger.
                if is_excluded_worker_or_shell(&state, &worker_terms, term) {
                    continue;
                }
                left_behind().remove(&term);
                let Some(decision) = evaluate_pane(&state, term, agent, target_account) else {
                    continue;
                };
                match decision {
                    LiveSwitchDecision::AlreadyOnTarget | LiveSwitchDecision::Skip { .. } => {
                        remove_pending_switch(term);
                    }
                    LiveSwitchDecision::QueueUntilTurnEnd => {
                        queue_pending_switch(term, provider, agent, target_account);
                    }
                    LiveSwitchDecision::ResumeInPlaceNow => {
                        remove_pending_switch(term);
                        ready_panes.push(term);
                    }
                }
            }

            if !ready_panes.is_empty() {
                let app_bg = app.clone();
                let desired = target_account.map(str::to_string);
                tauri::async_runtime::spawn_blocking(move || {
                    for term in ready_panes {
                        let _ = relaunch_pane_in_place(
                            &app_bg,
                            term,
                            provider,
                            agent,
                            desired.as_deref(),
                        );
                    }
                });
            }
        }
    }

    evaluate_wire_sessions(app, agent, target_account);
}

/// Evaluate queued account switch when a terminal pane finishes a turn.
pub(crate) fn on_pane_turn_finished(app: &AppHandle, term: TermId) {
    if pending_switch_for(term).is_none() {
        return;
    }
    let app_bg = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_bg.state::<AppState>();
        if let Some(held) = state.terminals().handle(term) {
            let _ = crate::answer_door::wait_for_rest(&held);
        } else {
            on_pane_closed(term);
            return;
        }
        let Some(latest) = pending_switch_for(term) else {
            return;
        };
        let Some(worker_terms) = live_worker_terms_fail_closed() else {
            return;
        };
        if is_excluded_worker_or_shell(&state, &worker_terms, term) {
            remove_pending_switch(term);
            return;
        }
        let Some(decision) =
            evaluate_pane(&state, term, latest.agent, latest.target_account.as_deref())
        else {
            return;
        };
        match decision {
            LiveSwitchDecision::AlreadyOnTarget | LiveSwitchDecision::Skip { .. } => {
                remove_pending_switch(term);
            }
            LiveSwitchDecision::QueueUntilTurnEnd => {}
            LiveSwitchDecision::ResumeInPlaceNow => {
                remove_pending_switch(term);
                let _ = relaunch_pane_in_place(
                    &app_bg,
                    term,
                    latest.provider,
                    latest.agent,
                    latest.target_account.as_deref(),
                );
            }
        }
    });
}

fn wire_supports_live_reload(agent: AgentKind) -> bool {
    zerocode_core::agent::wire_road(agent.slug()).is_some_and(|road| {
        road.resume.is_some()
            && crate::wire_runtime::Protocol::named(road.protocol)
                == Some(crate::wire_runtime::Protocol::ClaudeStream)
    })
}

/// Evaluate queued account switch when a wire session settles into idle.
pub(crate) fn on_wire_settled(app: &AppHandle, id: crate::wire_runtime::WireId) {
    let state = app.state::<AppState>();
    let Some(candidate) = state.shell_runtime().wires.pending_account_switch_for(id) else {
        return;
    };
    let Some(target) = candidate.pending_account_switch.clone() else {
        return;
    };
    if candidate.status != "idle" || candidate.has_asks || candidate.has_tasks {
        return;
    }
    let Some(agent) = AgentKind::from_slug(&candidate.agent) else {
        return;
    };
    if !wire_supports_live_reload(agent) || candidate.session_id.is_none() {
        return;
    }
    let app_bg = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _ = reload_claude_wire_in_place(&app_bg, id, agent, target.as_deref());
    });
}

fn evaluate_wire_sessions(app: &AppHandle, agent: AgentKind, target_account: Option<&str>) {
    let state = app.state::<AppState>();
    let sessions = state.shell_runtime().wires.live_sessions_for_agent(agent);
    let can_resume = wire_supports_live_reload(agent);
    let mut ready_wires = Vec::new();
    for session in sessions {
        let safety = LivePaneSafety {
            at_rest: session.status == "idle" && !session.has_asks,
            output_quiet: true,
            input_line_empty: true,
            has_session_id: session.session_id.is_some(),
            background_work: session.has_tasks,
        };
        let target = LiveTargetKind::WireSession { agent };
        match decide_live_switch(&target, session.account.as_deref(), target_account, safety) {
            LiveSwitchDecision::AlreadyOnTarget | LiveSwitchDecision::Skip { .. } => {
                state
                    .shell_runtime()
                    .wires
                    .set_pending_account_switch(session.id, None);
            }
            LiveSwitchDecision::QueueUntilTurnEnd => {
                state.shell_runtime().wires.set_pending_account_switch(
                    session.id,
                    Some(target_account.map(str::to_string)),
                );
            }
            LiveSwitchDecision::ResumeInPlaceNow => {
                if can_resume {
                    state
                        .shell_runtime()
                        .wires
                        .set_pending_account_switch(session.id, None);
                    ready_wires.push(session.id);
                } else {
                    // Codex `app-server` does not yet wire `thread/resume` in `WireRoad`;
                    // keep the pending target recorded without terminating an active thread.
                    state.shell_runtime().wires.set_pending_account_switch(
                        session.id,
                        Some(target_account.map(str::to_string)),
                    );
                }
            }
        }
    }
    if !ready_wires.is_empty() {
        let app_bg = app.clone();
        let desired = target_account.map(str::to_string);
        tauri::async_runtime::spawn_blocking(move || {
            for wire_id in ready_wires {
                let _ = reload_claude_wire_in_place(&app_bg, wire_id, agent, desired.as_deref());
            }
        });
    }
}

fn reload_claude_wire_in_place(
    app: &AppHandle,
    id: crate::wire_runtime::WireId,
    agent: AgentKind,
    target_account: Option<&str>,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let Some(candidate) = state
        .shell_runtime()
        .wires
        .live_sessions_for_agent(agent)
        .into_iter()
        .find(|row| row.id == id)
    else {
        return Ok(());
    };
    let slug = agent.slug();
    let binary = crate::cmd::wire::wire_binary(slug)?;
    let tuning = crate::cmd::wire::wire_tuning(
        slug,
        candidate.model.as_deref(),
        candidate.effort.as_deref(),
    )?;
    let env = crate::usage_runtime::account_env_for(state.config_root(), slug)?;
    let resolved_account = resolved_account_for_env(state.config_root(), agent, &env);
    let news = crate::cmd::wire::wire_news(app);
    match state.shell_runtime().wires.reload_claude_session(
        id,
        &binary,
        &tuning,
        &env,
        resolved_account.as_deref(),
        news,
    ) {
        Ok(()) => {
            crate::system_runtime::note_window_event(
                state.local_data_root(),
                &format!("wire {id} ({slug}) switched account live in-place"),
            );
            Ok(())
        }
        Err(why) => {
            if state
                .shell_runtime()
                .wires
                .live_sessions_for_agent(agent)
                .into_iter()
                .any(|row| row.id == id && row.pending_account_switch.is_none())
            {
                state
                    .shell_runtime()
                    .wires
                    .set_pending_account_switch(id, Some(target_account.map(str::to_string)));
            }
            Err(why)
        }
    }
}

struct ObservedPane {
    rows: u16,
    cols: u16,
    safety: LivePaneSafety,
}

fn observe_pane(state: &AppState, term: TermId, agent: AgentKind) -> Option<ObservedPane> {
    if state.shell_panes().contains(&term) {
        return None;
    }
    let slug = agent.slug();
    let held = state.terminals().handle(term)?;
    let (rows, cols, pid, child_in_front, line_shown_empty, output_quiet) = {
        let pty = lock_pty(&held);
        let grid = pty.terminal().grid();
        let rows = u16::try_from(grid.rows()).unwrap_or(24).max(1);
        let cols = u16::try_from(grid.cols()).unwrap_or(80).max(1);
        let line_empty = if crate::composer_empty::reads(slug) {
            crate::composer_empty::observed(slug, grid)
        } else {
            true
        };
        (
            rows,
            cols,
            pty.pid(),
            pty.foreground_is_child(),
            line_empty,
            crate::answer_door::output_quiet(&pty, crate::answer_door::REST_QUIET),
        )
    };
    if child_in_front != Some(true) {
        return None;
    }
    if let Some((launched_pid, launched_agent)) = crate::pane_leftovers::launched_as(term)
        && (Some(launched_pid) != pid || launched_agent != slug)
    {
        return None;
    }
    let has_session_id = state
        .pane_sessions()
        .get(&term)
        .is_some_and(|session| zerocode_core::resume_argv(agent, session).is_some());
    let said_at_rest = state.pane_states().get(&term).is_some_and(|pane| {
        matches!(
            pane.state,
            zerocode_core::hook::HookState::Done | zerocode_core::hook::HookState::Idle
        )
    });
    let delivery_busy = state.deliveries().contains_key(&term)
        || state
            .prompt_queue()
            .get(&term)
            .is_some_and(|queue| !queue.is_empty());
    let helpers_running = state.subagents().get(&term).is_some_and(|rows| {
        rows.iter()
            .any(|row| row.state == crate::hooks::SubagentState::Running)
    });
    let draft_held = crate::human_input::line_of(term).0;
    let safety = LivePaneSafety {
        at_rest: said_at_rest && !delivery_busy,
        output_quiet,
        input_line_empty: !draft_held && line_shown_empty,
        has_session_id,
        background_work: helpers_running || crate::hooks::other_background_work(term),
    };
    Some(ObservedPane { rows, cols, safety })
}

fn evaluate_pane(
    state: &AppState,
    term: TermId,
    agent: AgentKind,
    target_account: Option<&str>,
) -> Option<LiveSwitchDecision> {
    let observed = observe_pane(state, term, agent)?;
    let current = current_pane_account(state, agent, term);
    let target = LiveTargetKind::InteractiveCliPane { agent };
    Some(decide_live_switch(
        &target,
        current.as_deref(),
        target_account,
        observed.safety,
    ))
}

fn codex_approval_policy_in(chunk: &str) -> Option<String> {
    chunk.lines().rev().find_map(|line| {
        let row: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
        if row.get("type").and_then(serde_json::Value::as_str) != Some("turn_context") {
            return None;
        }
        let policy = row.get("payload")?.get("approval_policy")?.as_str()?.trim();
        (!policy.is_empty()).then(|| policy.to_string())
    })
}

fn preserved_tuning_for_relaunch(
    app: &AppHandle,
    state: &AppState,
    term: TermId,
    agent: AgentKind,
    launch_override: Option<&zerocode_core::LaunchOverride>,
) -> Option<Vec<String>> {
    let slug = agent.slug();
    match agent {
        AgentKind::Claude => {
            let host = crate::agent_tools_runtime::TeamWindow { app: app.clone() };
            let Some(tuning) = crate::account_switch::pane_tuning(&host, term) else {
                leave_behind(state, term, slug, Stance::Unread, "unreadable transcript");
                return None;
            };
            let (model, effort, mode) = match crate::account_switch::known_tuning(&tuning) {
                Ok(values) => values,
                Err(why) => {
                    leave_behind(state, term, slug, Stance::Unread, &why);
                    return None;
                }
            };
            let overrides: Vec<(String, zerocode_core::LaunchOverride)> =
                crate::project_runtime::stored_launch_overrides(state.settings())
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
            if let Err(why) = crate::account_switch::relaunch_keeps_permission(&mode, &overrides) {
                leave_behind(state, term, slug, Stance::Permission, &why);
                return None;
            }
            zerocode_core::orchestration::tuning_words(slug, Some(&model), Some(&effort)).ok()
        }
        AgentKind::Codex => {
            let plan = zerocode_core::launch_plan(slug, launch_override);
            if plan.permission == zerocode_core::launch::PermissionMode::Mixed {
                let said = "hand-edited launch permission mode";
                leave_behind(state, term, slug, Stance::Permission, said);
                return None;
            }
            let session = state.pane_sessions().get(&term).cloned()?;
            let path = Path::new(session.transcript_path.as_deref()?);
            let tail = zerocode_core::transcript::tail_lines(path)?.join("\n");
            let raw = if zerocode_core::transcript::effort_in(&tail).is_some() {
                tail
            } else {
                match zerocode_core::transcript::newest_line_holding(
                    path,
                    "\"turn_context\"",
                    zerocode_core::transcript::LOOK_BACK_BYTES,
                ) {
                    Some(opening) if !tail.contains(&opening) => format!("{opening}\n{tail}"),
                    _ => tail,
                }
            };
            if let Some(policy) = codex_approval_policy_in(&raw) {
                let matches_plan = match plan.permission {
                    zerocode_core::launch::PermissionMode::Unattended => policy == "never",
                    zerocode_core::launch::PermissionMode::Asks => policy != "never",
                    zerocode_core::launch::PermissionMode::Mixed => false,
                };
                if !matches_plan {
                    let said = format!("approval policy `{policy}` differs from relaunch plan");
                    leave_behind(state, term, slug, Stance::Permission, &said);
                    return None;
                }
            }
            let Some(model) = zerocode_core::transcript::model_in(&raw) else {
                leave_behind(
                    state,
                    term,
                    slug,
                    Stance::Unread,
                    "model unreadable in rollout",
                );
                return None;
            };
            let effort = zerocode_core::transcript::effort_in(&raw);
            zerocode_core::orchestration::tuning_words(slug, Some(&model), effort.as_deref()).ok()
        }
        _ => None,
    }
}

fn preserved_team_env(existing: &[(String, String)]) -> Vec<(String, String)> {
    const TEAM_KEYS: &[&str] = &[
        "TMUX",
        "TMUX_PANE",
        "CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS",
        "PATH",
        "TERM",
        "COLORTERM",
        zerocode_core::agent_teams::TEAM_PANE_VAR,
        zerocode_core::agent_teams::TEAM_ID_VAR,
        zerocode_core::agent_teams::TEAM_TOKEN_VAR,
        zerocode_core::agent_teams::TEAM_TOKEN_FILE_VAR,
        zerocode_core::agent_teams::TEAM_LEADER_VAR,
    ];
    existing
        .iter()
        .filter(|(key, _)| TEAM_KEYS.contains(&key.as_str()))
        .cloned()
        .collect()
}

fn pane_cwd_for_relaunch(state: &AppState, term: TermId) -> PathBuf {
    state
        .pane_cwds()
        .get(&term)
        .map(PathBuf::from)
        .or_else(|| crate::agent_tools_runtime::pane_checkout(state, term))
        .filter(|path| path.is_dir())
        .unwrap_or_else(|| state.active_root())
}

fn retire_failed_relaunch(app: &AppHandle, state: &AppState, term: TermId) {
    state.deliveries().remove(&term);
    state.prompt_queue().remove(&term);
    crate::shell_runtime::forget_term_state(state, term, crate::TermLedgerSettlement::Unrecorded);
    crate::shell_runtime::announce_retired_terminal(app, term);
}

fn same_codex_home(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// Resolve the effective `CODEX_HOME` for `env`, falling back to `system_home`
/// (`~/.codex`) when unset or empty.
pub(crate) fn resolved_codex_home_in(
    env: &[(String, String)],
    system_home: Option<&Path>,
) -> Option<PathBuf> {
    env.iter()
        .rev()
        .find(|(key, value)| key == zerocode_core::codex_account::HOME_VAR && !value.is_empty())
        .map(|(_, value)| PathBuf::from(value))
        .or_else(|| system_home.map(Path::to_path_buf))
}

/// `codex resume <id>` only finds rollouts inside the `CODEX_HOME` where the
/// session was written; relaunching across differing homes fails with
/// "session not found".
pub(crate) fn codex_home_matches_target(
    session: &zerocode_core::ProviderSession,
    target_env: &[(String, String)],
    system_home: Option<&Path>,
) -> bool {
    let Some(born_home) = zerocode_core::codex_home_of(session) else {
        return false;
    };
    let Some(target_home) = resolved_codex_home_in(target_env, system_home) else {
        return false;
    };
    same_codex_home(&born_home, &target_home)
}

enum RelaunchOutcome {
    Switched,
    AlreadyOnTarget,
    Stopped,
}

fn relaunch_pane_in_place(
    app: &AppHandle,
    term: TermId,
    provider: LiveProvider,
    agent: AgentKind,
    target_account: Option<&str>,
) -> bool {
    let mut current_provider = provider;
    let mut current_agent = agent;
    let mut current_target = target_account.map(str::to_string);
    loop {
        let Some(flight) = enter_relaunch_or_queue(
            term,
            current_provider,
            current_agent,
            current_target.as_deref(),
        ) else {
            return false;
        };
        let outcome = relaunch_pane_once(
            app,
            term,
            current_provider,
            current_agent,
            current_target.as_deref(),
        );
        drop(flight);
        match outcome {
            RelaunchOutcome::Switched | RelaunchOutcome::AlreadyOnTarget => {
                if let Some(next) = remove_pending_switch(term) {
                    current_provider = next.provider;
                    current_agent = next.agent;
                    current_target = next.target_account;
                    continue;
                }
                return true;
            }
            RelaunchOutcome::Stopped => return false,
        }
    }
}

fn relaunch_pane_once(
    app: &AppHandle,
    term: TermId,
    provider: LiveProvider,
    agent: AgentKind,
    target_account: Option<&str>,
) -> RelaunchOutcome {
    let state = app.state::<AppState>();
    let _pane_hold = state.shell_runtime().pane_holds.hold(term);

    let Some(worker_terms) = live_worker_terms_fail_closed() else {
        return RelaunchOutcome::Stopped;
    };
    if is_excluded_worker_or_shell(&state, &worker_terms, term) {
        return RelaunchOutcome::Stopped;
    }
    let Some(observed) = observe_pane(&state, term, agent) else {
        return RelaunchOutcome::Stopped;
    };
    let current = current_pane_account(&state, agent, term);
    let decision = decide_live_switch(
        &LiveTargetKind::InteractiveCliPane { agent },
        current.as_deref(),
        target_account,
        observed.safety,
    );
    match decision {
        LiveSwitchDecision::AlreadyOnTarget => return RelaunchOutcome::AlreadyOnTarget,
        LiveSwitchDecision::QueueUntilTurnEnd => {
            queue_pending_switch(term, provider, agent, target_account);
            return RelaunchOutcome::Stopped;
        }
        LiveSwitchDecision::Skip { .. } => return RelaunchOutcome::Stopped,
        LiveSwitchDecision::ResumeInPlaceNow => {}
    }

    let slug = agent.slug();
    let Some(session) = state.pane_sessions().get(&term).cloned() else {
        return RelaunchOutcome::Stopped;
    };
    if agent == AgentKind::Codex {
        let target_vars = crate::usage_runtime::account_vars_for(state.config_root(), slug);
        let system_home = crate::codex_accounts::system_home();
        if !codex_home_matches_target(&session, &target_vars, system_home.as_deref()) {
            leave_behind(&state, term, slug, Stance::Left, "codex-home-differs");
            return RelaunchOutcome::Stopped;
        }
    }
    let Some(spec) = zerocode_core::agent_spec(slug) else {
        return RelaunchOutcome::Stopped;
    };
    let cwd = pane_cwd_for_relaunch(&state, term);
    let launch_override = crate::project_runtime::stored_launch_override(state.settings(), spec.id)
        .ok()
        .flatten();
    let Some(tuning_words) =
        preserved_tuning_for_relaunch(app, &state, term, agent, launch_override.as_ref())
    else {
        return RelaunchOutcome::Stopped;
    };
    let limits =
        crate::conversation_limits::resume_words(state.local_data_root(), spec.id, &session)
            .unwrap_or_default();
    let Ok(command) = crate::cmd::board::resume_command(
        spec.id,
        &session,
        None,
        &tuning_words,
        &limits,
        launch_override.as_ref(),
    ) else {
        return RelaunchOutcome::Stopped;
    };

    let existing_team_env = state.team_envs().get(&term).cloned();
    let team_env = existing_team_env
        .as_deref()
        .map(preserved_team_env)
        .unwrap_or_default();
    let door = ResumeDoor::for_live_relaunch(app, &state, cwd, team_env);
    let launch = match door.prepare(term, command, &session.id) {
        Ok(launch) => launch,
        Err(error) => {
            leave_behind(&state, term, slug, Stance::Left, &error);
            return RelaunchOutcome::Stopped;
        }
    };

    if crate::human_input::line_of(term).0 {
        launch.keep_existing_open();
        queue_pending_switch(term, provider, agent, target_account);
        return RelaunchOutcome::Stopped;
    }

    match swap_program(
        state.terminals(),
        crate::orchestration::terminal_exit_journal().zip(crate::orchestration::host_epoch()),
        term,
        launch,
        |launch| door.start(term, launch, observed.rows, observed.cols),
    ) {
        Ok((_, zo_channel)) => {
            door.attach(term, zo_channel);
            state.cadence().wake();
            // It moved: why an earlier try left it where it was is over.
            left_behind().remove(&term);
            crate::system_runtime::note_window_event(
                state.local_data_root(),
                &format!("term {term} ({slug}) switched account live in-place"),
            );
            RelaunchOutcome::Switched
        }
        Err(Unswapped::Left) => RelaunchOutcome::Stopped,
        Err(Unswapped::Stands(launch, why)) => {
            launch.keep_existing_open();
            queue_pending_switch(term, provider, agent, target_account);
            leave_behind(&state, term, slug, Stance::Left, &why);
            RelaunchOutcome::Stopped
        }
        Err(Unswapped::Lingers(witness)) => {
            crate::system_runtime::note_window_event(
                state.local_data_root(),
                &format!(
                    "term {term} ({slug}) did not exit in time for live account switch; its conversation is not opened beside it"
                ),
            );
            if let Some(witness) = witness {
                hold_until_gone(&session.id, witness);
            }
            say_lost(app, term, slug, session, None);
            RelaunchOutcome::Stopped
        }
        Err(Unswapped::NotStarted(why)) => {
            say_lost(app, term, slug, session, Some(why));
            retire_failed_relaunch(app, &state, term);
            RelaunchOutcome::Stopped
        }
    }
}

/// `account-switch:lost` — a pane whose conversation an account switch ended
/// and could not open again: what the window says it with, and reopens it by.
#[derive(serde::Serialize, Clone)]
struct ConversationLost {
    term: TermId,
    agent: &'static str,
    session: zerocode_core::ProviderSession,
    /// Why the next program did not start; `None` when the old one still
    /// stands.
    why: Option<String>,
}

/// Told before the pane goes, while the window can still name its tab.
fn say_lost(
    app: &AppHandle,
    term: TermId,
    agent: &'static str,
    session: zerocode_core::ProviderSession,
    why: Option<String>,
) {
    let _ = app.emit(
        "account-switch:lost",
        ConversationLost {
            term,
            agent,
            session,
            why,
        },
    );
}

/// The conversations whose old program an account switch did not see leave.
static LINGERING: Mutex<Vec<(String, ExitWitness)>> = Mutex::new(Vec::new());

pub(crate) fn hold_until_gone(session: &str, witness: ExitWitness) {
    LINGERING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((session.to_string(), witness));
}

/// Whether the program an account switch could not end still holds `session`:
/// until it is gone, no door opens the conversation a second time.
pub(crate) fn still_held(session: &str) -> bool {
    let mut held = LINGERING.lock().unwrap_or_else(PoisonError::into_inner);
    held.retain(|(_, witness)| !crate::cmd::program_left(witness));
    held.iter().any(|(id, _)| id == session)
}

/// Why [`swap_program`] left a pane without its next program.
#[derive(Debug)]
pub(crate) enum Unswapped<L> {
    /// Nothing was signalled: the old program runs on, and the launch comes
    /// back unused.
    Stands(L, String),
    /// The pane was closed before its next program could be put in it.
    Left,
    /// The old program was told to end and is not known to be gone; nothing
    /// was started.
    Lingers(Option<ExitWitness>),
    /// The old program is gone and the next one did not start.
    NotStarted(String),
}

/// End the program in `term` and start the next one in the same pane, once
/// nothing of the old one is left.
///
/// The old program stays in the pool while it is being ended, so a person
/// closing the pane meanwhile closes this program; the caller holds the pane
/// (`PaneHolds`), so the pump does not take the exit for the pane's own.
pub(crate) fn swap_program<L, T>(
    terminals: &TerminalRegistry,
    exits: Option<(&TerminalExitJournal, &str)>,
    term: TermId,
    launch: L,
    start: impl FnOnce(L) -> Result<T, String>,
) -> Result<T, Unswapped<L>> {
    let Some(held) = terminals.handle(term) else {
        return Err(Unswapped::Left);
    };
    let Some((journal, epoch)) = exits else {
        return Err(Unswapped::Stands(launch, "no exit journal".to_string()));
    };
    let witness = match terminal::prepare(journal, epoch, term, &held) {
        Ok(intent) => intent.witness,
        Err(why) => return Err(Unswapped::Stands(launch, why)),
    };
    if !matches!(
        terminal::close_group(journal, epoch, term, &held),
        Ok(ExitState::Gone)
    ) {
        return Err(Unswapped::Lingers(witness));
    }
    if !terminals.remove_exact(term, &held) {
        return Err(Unswapped::Left);
    }
    start(launch).map_err(Unswapped::NotStarted)
}
