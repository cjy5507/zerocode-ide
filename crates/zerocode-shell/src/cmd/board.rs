//! Board commands.

use crate::conversation_wake::{self, ConversationWake, WakeRoad};
use crate::orchestration::wall_press::PressRefusal;
use crate::*;
use zerocode_core::capabilities::SpawnRoad;

#[tauri::command(async)]
pub(crate) fn hooks_report(state: State<'_, AppState>) -> HooksReport {
    hooks_report_of(&state)
}

/// Turn managed hooks on or off, and make the agents' own configs agree before
/// answering — so the report the window paints is what is on disk, not what was
/// asked for.
///
/// Rides the blocking pool: this walks `PATH` for the agent scan and rewrites up
/// to ten settings files.
#[tauri::command]
pub(crate) async fn set_hooks_enabled(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<HooksReport, String> {
    let config = state.config_root().to_path_buf();
    let local = state.local_data_root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        hooks::set_hooks_enabled(&config, enabled)?;
        let installed = installed_agent_slugs();
        hooks::reconcile(&config, &local, &installed);
        Ok::<_, String>(())
    })
    .await
    .map_err(|error| error.to_string())??;
    Ok(hooks_report_of(&state))
}

/// The project's orchestration accuracy report, read by exec-ing the installed
/// zo (`~/.local/bin/zo --orchestration-accuracy` in that project) so this
/// window neither links zo internals nor re-derives its project state slug.
/// Returns the one JSON object zo prints; a missing binary or a non-zero exit
/// is an error the board card shows as "no evidence" — never a fabricated
/// report.
#[tauri::command]
pub(crate) async fn orchestration_accuracy(path: String) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let home = dirs::home_dir().ok_or_else(|| "no home directory".to_string())?;
        let bin = crate::zo_companion::zo_path_under(&home);
        if !bin.exists() {
            return Err(format!("zo not installed at {}", bin.display()));
        }
        let output = crate::proc::quiet_command(&bin)
            .arg("--orchestration-accuracy")
            .current_dir(&path)
            .output()
            .map_err(|error| error.to_string())?;
        if !output.status.success() {
            return Err(format!(
                "zo --orchestration-accuracy exited {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        serde_json::from_slice::<serde_json::Value>(&output.stdout)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Install (or re-install) the managed hooks now.
///
/// Orca reconciles on every startup and on every settings change; this window
/// does the startup pass in the background and offers this for the case a person
/// installed an agent CLI while the window was up — the same reason the agent
/// list has a re-scan.
#[tauri::command]
pub(crate) async fn install_hooks(state: State<'_, AppState>) -> Result<HooksReport, String> {
    let config = state.config_root().to_path_buf();
    let local = state.local_data_root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        let installed = installed_agent_slugs();
        hooks::reconcile(&config, &local, &installed);
    })
    .await
    .map_err(|error| error.to_string())?;
    Ok(hooks_report_of(&state))
}

/// Say whether silence belongs to startup, the hook channel, or a dead pane.
/// A direct marker outranks an older report; a newer report outranks the
/// actor's one-beat-old durable failure. Terminal liveness outranks both.
pub(crate) fn pane_hearing(
    living: bool,
    report_at: Option<i64>,
    ledger: Option<&crate::orchestration::LedgerPaneState>,
    direct_failure: Option<i64>,
    bridge_listening: bool,
    now_ms: i64,
) -> (&'static str, i64) {
    if !living {
        return ("gone", report_at.unwrap_or(0));
    }
    let durable_failure = ledger.and_then(|one| one.hook_unreachable_since_ms);
    let failure = direct_failure.or(durable_failure).filter(|&failed_at| {
        report_at.is_none_or(|report| report < failed_at) || direct_failure.is_some()
    });
    let readiness_expired = ledger
        .and_then(|one| one.ready_by_ms)
        .filter(|&ready_by| ready_by <= now_ms && report_at.is_none());
    if let Some(failed_at) = failure.or(readiness_expired) {
        return ("unreachable", failed_at);
    }
    if let Some(report_at) = report_at {
        return ("heard", report_at);
    }
    if let Some(worker) = ledger {
        // A hand on the pane also retires readiness, and legacy rows predate
        // the window entirely. Without the pane's own report, neither is proof
        // the hook channel spoke.
        return ("pending", worker.started_ms);
    }
    match bridge_listening {
        true => ("pending", 0),
        false => ("unreachable", 0),
    }
}

/// The cards the screens of the panes that WAIT are drawn as: for a pane whose
/// agent said it needs a person but described no question and no permission,
/// the numbered menu on its screen (`answer_door::screen_card`).
///
/// Only a pane that waits is read, so a busy pane's output costs this nothing,
/// and a pane whose terminal is being parsed this instant is skipped rather
/// than waited for — the next paint finds it. Taken before `agent_terms` is
/// locked, as `living` is: the terminal pool's lock and that one never
/// overlap.
fn screen_cards(
    state: &State<'_, AppState>,
    states: &HashMap<TermId, PaneState>,
) -> HashMap<TermId, zerocode_core::ask::AskPrompt> {
    states
        .iter()
        .filter(|(_, row)| {
            row.state == zerocode_core::hook::HookState::NeedsAttention
                && row.ask_prompt.is_none()
                && row.approval.is_none()
        })
        .filter_map(|(term, _)| {
            let held = state.terminals().handle(*term)?;
            Some((*term, crate::answer_door::screen_card(&held)?))
        })
        .collect()
}

/// Every pane this window knows holds an agent, with its last reported state.
///
/// The board's data half. Deliberately does NOT filter to "interesting" panes:
/// an agent sitting idle is a card in the idle column, and deciding here which
/// panes deserve to exist would take that decision away from the column rules
/// that are tested (`zerocode_core::board`).
#[tauri::command]
pub(crate) fn pane_agents(state: State<'_, AppState>) -> Vec<PaneAgent> {
    let _crumb = crate::crumbs::Command::enter("pane_agents");
    let now_ms = epoch_ms_now();
    let states = state.pane_states().clone();
    let sessions = state.pane_sessions().clone();
    // Who started whom. Reported as recorded, with no attempt to check that
    // the parent is still open: a pane whose parent has closed is an ORPHAN,
    // and `zerocode_core::agent_lineage` promotes an orphan to a root rather
    // than dropping it. Filtering here would be a second, untested copy of
    // that judgement — and the copy that runs first.
    let parents = state.pane_parents().clone();
    // Which panes still have a live shell behind them. An agent that never
    // reported a hook used to default to "idle" — the one bucket the board
    // hides — so a vendor with no hook integration was running invisibly,
    // which is the exact situation the board exists to show. A live pty we
    // launched as an agent is doing SOMETHING; only a dead one may rest.
    // Collected before the `agent_terms` lock so the two guards never overlap.
    let living: std::collections::HashSet<TermId> = state.terminals().terms().into_iter().collect();
    let screen_cards = screen_cards(&state, &states);
    let choices = crate::composer_empty::choices().standing();
    // What the LEDGER says about the seats it summoned, gathered once for the
    // whole paint rather than per pane. A pane the ledger never seated is
    // absent from this map, and absence leaves the agent's own report standing.
    let seated = crate::orchestration::ledger_states_by_term();
    let bridge_listening = hooks::bridge().is_some();
    let delivery_failures = hooks::delivery_failures_cached();
    let mut listed: Vec<PaneAgent> = state
        .agent_terms()
        .iter()
        .map(|(term, agent)| {
            let held = states.get(term);
            let ledger = seated.get(term);
            let direct_failure = delivery_failures.get(term).copied();
            let (hearing, hearing_at) = pane_hearing(
                living.contains(term),
                held.map(|one| one.at),
                ledger,
                direct_failure,
                bridge_listening,
                now_ms,
            );
            let mut listed = PaneAgent {
                term: *term,
                agent,
                state: held
                    .map(|one| one.state)
                    .and_then(|one| serde_json::to_value(one).ok())
                    .and_then(|one| one.as_str().map(str::to_string))
                    .unwrap_or_else(|| {
                        if living.contains(term) {
                            "working"
                        } else {
                            "idle"
                        }
                        .to_string()
                    }),
                ledger: ledger.map(|one| one.ledger.clone()).unwrap_or_default(),
                hearing,
                hearing_at,
                at: held.map_or(0, |one| one.at),
                state_started_at: held.map_or(0, |one| one.state_started_at),
                you: held.and_then(|one| one.you.clone()),
                said: held.and_then(|one| one.said.clone()),
                ask: held.and_then(|one| one.ask.clone()),
                // What the agent described, or — for a pane that only said it
                // waits, with a numbered menu on its screen — the menu itself
                // as the same card ([`screen_cards`]).
                ask_prompt: held
                    .and_then(|one| one.ask_prompt.clone())
                    .or_else(|| screen_cards.get(term).cloned()),
                ask_from_hook: held.is_some_and(|one| one.ask_prompt.is_some()),
                approval: held.and_then(|one| one.approval.clone()),
                autonomy: held.and_then(|one| one.autonomy.clone()),
                choice: choices.contains(term),
                parent: parents.get(term).copied(),
                // The same question `pane_sessions` answers, asked through the
                // same table: whether the vendor offers a way back into this
                // conversation. An offer that fails is worse than no offer.
                resumable: zerocode_core::AgentKind::from_slug(agent).is_some_and(|kind| {
                    sessions
                        .get(term)
                        .is_some_and(|session| zerocode_core::resume_argv(kind, session).is_some())
                }),
            };
            // The liveness default above answers a pane with no hook fact —
            // a live pty we launched is doing SOMETHING — unless the ledger
            // has closed that seat's dispatch, in which case the work ended
            // and the ledger wrote down when. That is a stored epoch, so the
            // navigator's snapshot fence takes it where it refuses the `at: 0`
            // liveness guess; a hook fact, when there is one, still comes
            // first, and a newer hook still wins later. Without this, an
            // agent that speaks no hooks (zo) finished its slice, filed
            // `worker_done`, and sat on the board as "working" for an hour.
            if held.is_none()
                && let Some(ended_ms) = ledger.and_then(|one| one.work_ended_ms)
            {
                listed.state = "done".to_string();
                listed.at = ended_ms;
                listed.state_started_at = ended_ms;
            }
            // A worker's question its coordinator holds is not the person's
            // turn: the card shows the pane at work, asking nothing (t-82296).
            if crate::worker_question::hidden(*term) {
                listed.state = "working".to_string();
                listed.ask = None;
                listed.ask_prompt = None;
                listed.ask_from_hook = false;
            }
            listed
        })
        .collect();
    // A stable order out of a hash map, so the board's own tie-break has
    // something that does not change between calls to break ties with.
    listed.sort_by_key(|one| one.term);
    listed
}

/// Every worker the ORCHESTRATION LEDGER still holds, seat or no seat.
///
/// The board's third source, and the one that keeps a coordinator from losing
/// an agent it summoned. [`pane_agents`] above can only answer for terminals
/// this window has open, and the supervised lanes beside it are the same kind
/// of answer — so a worker whose seat this window does not hold was on no
/// surface at all, while `worker-list` printed it perfectly well.
///
/// Deliberately NOT filtered to the seatless ones. Which rows the board keeps
/// is the window's merge — it is the half that knows which panes actually
/// became cards — and answering "here is what the ledger holds, and here is
/// the seat I found for each" leaves that decision in one place instead of
/// splitting it across the wire.
///
/// Reads the board snapshot published by the existing standing-order beat.
/// No actor request, revision rebuild or pane-table walk runs on this thread.
#[tauri::command]
pub(crate) fn ledger_agents() -> std::sync::Arc<Vec<crate::orchestration::LedgerAgent>> {
    let _crumb = crate::crumbs::Command::enter("ledger_agents");
    std::sync::Arc::clone(&crate::orchestration::board_ledger_snapshot().agents)
}

/// The task board's coordinator desk (t-6588): the runs in play and their
/// tasks by pipeline stage, as the standing-order beat last published them
/// — the same board snapshot `ledger_agents` reads, so no actor request,
/// revision rebuild or pane-table walk runs on this thread. The desk is the
/// project's that `worktree` (the checkout on screen, the open one when none
/// is named) belongs to: a board shows its own project's runs alone.
#[tauri::command]
pub(crate) fn board_desk(
    state: State<'_, AppState>,
    worktree: Option<String>,
) -> std::sync::Arc<crate::orchestration::desk::DeskSnapshot> {
    let _crumb = crate::crumbs::Command::enter("board_desk");
    let checkout = worktree.map_or_else(|| state.active_root(), PathBuf::from);
    crate::orchestration::project_desk(&checkout)
}

/// Who holds each run's coordinator seat (t-45938): the run lists of every
/// project's desk, as the sidebar lists every project — the runs in play, the
/// terminal of this window sitting in each one's live seat, the seat's
/// generation and when it was left empty — from the same published board
/// snapshot. The sidebar reads it beside `ledger_agents` on
/// every ledger beat to say 코디; `board_desk` would also carry every task and
/// letter, which that repaint has no use for.
#[tauri::command]
pub(crate) fn coordinator_seats() -> Vec<crate::orchestration::desk::DeskRun> {
    let _crumb = crate::crumbs::Command::enter("coordinator_seats");
    crate::orchestration::board_ledger_snapshot()
        .desks
        .each()
        .flat_map(|desk| desk.runs.iter().cloned())
        .collect()
}

/// Answer, from the task board, a question put to a run's coordinator —
/// as that seat, which this window must hold (t-6588, `desk::reply`). The
/// main window only: a popped-out board shows the letter and leaves the
/// answering to the window that holds the seat.
#[tauri::command]
pub(crate) async fn desk_reply(
    webview: tauri::Webview,
    run: String,
    message: String,
    body: String,
    retry_request: String,
) -> Result<serde_json::Value, String> {
    crate::from_the_main_webview(&webview)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::orchestration::desk::reply(
            &run,
            &message,
            &body,
            &retry_request,
            crate::now_epoch_ms(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Close, from the inbox, a question put to a run's coordinator without an
/// answer (t-83281, `desk::close_question`) — as that seat, which this window
/// must hold. The main window only, and only on the person's press.
#[tauri::command]
pub(crate) async fn desk_question_close(
    webview: tauri::Webview,
    run: String,
    message: String,
    reason: String,
    retry_request: String,
) -> Result<serde_json::Value, String> {
    crate::from_the_main_webview(&webview)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::orchestration::desk::close_question(
            &run,
            &message,
            &reason,
            &retry_request,
            crate::now_epoch_ms(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Acknowledge, from the task board, the batch a run's coordinator holds —
/// the whole batch, as that seat (t-6588, `desk::acknowledge`).
#[tauri::command]
pub(crate) async fn desk_ack(
    webview: tauri::Webview,
    run: String,
    delivery: String,
    retry_request: String,
) -> Result<serde_json::Value, String> {
    crate::from_the_main_webview(&webview)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::orchestration::desk::acknowledge(
            &run,
            &delivery,
            &retry_request,
            crate::now_epoch_ms(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Answer, from the task board, a decision standing in front of a task
/// (t-67607, `desk::resolve_hold`): for a hold the ledger opened on a worker
/// that exited before reporting, 거두기 or 다시 띄우기; for one somebody
/// opened, the person's own words. As the run's coordinator seat, which this
/// window must hold. The main window only, and only on the person's press.
#[tauri::command]
pub(crate) async fn desk_hold_resolve(
    webview: tauri::Webview,
    run: String,
    gate: String,
    act: String,
    answer: Option<String>,
    retry_request: String,
) -> Result<serde_json::Value, String> {
    crate::from_the_main_webview(&webview)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::orchestration::desk::resolve_hold(
            &run,
            &gate,
            &act,
            answer.as_deref(),
            &retry_request,
            crate::now_epoch_ms(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Pass, from the task board, a task a worker reported (t-67607,
/// `desk::pass_review`): a verified review naming the attempt and the source
/// the board drew, as the run's coordinator seat this window must hold. The
/// main window only, and only on the person's press. Refused by the ledger
/// over the coordinator's withdrawal of that attempt and source (t-81913).
#[tauri::command]
pub(crate) async fn desk_review_pass(
    webview: tauri::Webview,
    run: String,
    task: String,
    attempt: String,
    source: String,
    retry_request: String,
) -> Result<serde_json::Value, String> {
    crate::from_the_main_webview(&webview)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::orchestration::desk::pass_review(
            &run,
            &task,
            &attempt,
            &source,
            &retry_request,
            crate::now_epoch_ms(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 「정리」, 「검토 생략」 and 「되돌리기」 on the piles of work nobody is coming back to,
/// on the board and in the artifact tab's flow (t-71220, `press_settle`): the main window only,
/// after the renderer's own confirm. The press is the person's — no seat is asked for, because
/// the runs it clears are the ones nobody sits in — and the ledger acts only on the tasks it
/// still reads the way the window drew them, answering the rest as kept.
#[tauri::command]
pub(crate) async fn board_settle(
    webview: tauri::Webview,
    press: zerocode_core::orchestration::settle::SettlePress,
    tasks: Vec<zerocode_core::orchestration::settle::Named>,
) -> Result<zerocode_core::orchestration::settle::Settled, String> {
    crate::from_the_main_webview(&webview)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::orchestration::press_settle(
            press,
            tasks,
            zerocode_core::orchestration::land_batch::person_press(),
            crate::now_epoch_ms(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 「지금 다시 시도」 on a quota-wall chip (t-39771): type one continuation at a
/// worker standing at its wall, through the ledger's resume road
/// (`wall_press::retry`). The main window only, and only after the renderer's
/// own confirm: no beat, hook or worker endpoint reaches this command, and a
/// press the ledger no longer takes (the wall lifted, an account switch moved
/// the worker) is refused here whatever the chip still shows — by its code,
/// which the board says in the person's language.
#[tauri::command]
pub(crate) async fn quota_wall_retry(
    app: AppHandle,
    webview: tauri::Webview,
    run: String,
    worker: String,
) -> Result<serde_json::Value, PressRefusal> {
    crate::from_the_main_webview(&webview)?;
    tauri::async_runtime::spawn_blocking(move || {
        let host = crate::agent_tools_runtime::TeamWindow { app };
        crate::orchestration::wall_press::retry(&host, &run, &worker, crate::now_epoch_ms())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 「다시 띄우기」 on a worker whose turn failed (t-69010): type one
/// continuation at its composer, on the road 「지금 다시 시도」 takes
/// (`wall_press::retry_failed_turn`). The main window only, after the
/// renderer's confirm.
#[tauri::command]
pub(crate) async fn turn_failed_retry(
    app: AppHandle,
    webview: tauri::Webview,
    run: String,
    worker: String,
    dispatch: String,
    letter: String,
) -> Result<serde_json::Value, PressRefusal> {
    crate::from_the_main_webview(&webview)?;
    tauri::async_runtime::spawn_blocking(move || {
        let host = crate::agent_tools_runtime::TeamWindow { app };
        crate::orchestration::wall_press::retry_failed_turn(
            &host,
            &run,
            &worker,
            (&dispatch, &letter),
            crate::now_epoch_ms(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 「다른 에이전트로 넘기기」 on a quota-wall chip (t-39771): end the walled
/// attempt and start `to` (`agent[:model[:effort]]`, or the alternative a
/// standing order names when left out) on its task in the same checkout, with
/// the verbs and request names the beat's own handover walks
/// (`wall_press::hand_over`). The main window only, after the renderer's
/// confirm, from the coordinator seat this window holds.
#[tauri::command]
pub(crate) async fn quota_wall_handover(
    app: AppHandle,
    webview: tauri::Webview,
    run: String,
    worker: String,
    to: Option<String>,
) -> Result<serde_json::Value, PressRefusal> {
    crate::from_the_main_webview(&webview)?;
    tauri::async_runtime::spawn_blocking(move || {
        let overrides: Vec<_> = {
            let state = app.state::<AppState>();
            crate::stored_launch_overrides(state.settings())
                .unwrap_or_default()
                .into_iter()
                .collect()
        };
        let host = crate::agent_tools_runtime::TeamWindow { app };
        crate::orchestration::wall_press::hand_over(
            &host,
            &overrides,
            &run,
            &worker,
            to.as_deref(),
            crate::now_epoch_ms(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 「main으로 올리기」 on an integration batch's card (t-45315): fast-forward the base branch to
/// the batch's green tip. Like the three presses below: the main window only, after the
/// renderer's own confirm; the press is the person's, judged by the rules the coordinator's
/// verb meets and carried on the same road (`press_land_batch`).
#[tauri::command]
pub(crate) async fn land_batch_promote(
    webview: tauri::Webview,
    run: String,
    batch: String,
) -> Result<serde_json::Value, String> {
    crate::from_the_main_webview(&webview)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::orchestration::press_land_batch(
            &run,
            &batch,
            zerocode_core::orchestration::land_batch::Press::Promote,
            zerocode_core::orchestration::land_batch::person_press(),
            crate::now_epoch_ms(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 「범인 찾기」 on a red batch's card (t-45315): start the culprit search over its steps.
#[tauri::command]
pub(crate) async fn land_batch_bisect(
    webview: tauri::Webview,
    run: String,
    batch: String,
) -> Result<serde_json::Value, String> {
    crate::from_the_main_webview(&webview)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::orchestration::press_land_batch(
            &run,
            &batch,
            zerocode_core::orchestration::land_batch::Press::Bisect,
            zerocode_core::orchestration::land_batch::person_press(),
            crate::now_epoch_ms(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 「범인 빼고 다시 쌓기」 and 「새 main 위에 다시 쌓기」 (t-45315): stack the next generation on
/// the base branch as it stands, without the members in `drop` — the culprit, or none.
#[tauri::command]
pub(crate) async fn land_batch_restack(
    webview: tauri::Webview,
    run: String,
    batch: String,
    drop: Vec<String>,
) -> Result<serde_json::Value, String> {
    crate::from_the_main_webview(&webview)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::orchestration::press_land_batch(
            &run,
            &batch,
            zerocode_core::orchestration::land_batch::Press::Restack { drop },
            zerocode_core::orchestration::land_batch::person_press(),
            crate::now_epoch_ms(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 「취소」 on a batch's card (t-45315): end the batch and tombstone its generation's publish.
#[tauri::command]
pub(crate) async fn land_batch_cancel(
    webview: tauri::Webview,
    run: String,
    batch: String,
) -> Result<serde_json::Value, String> {
    crate::from_the_main_webview(&webview)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::orchestration::press_land_batch(
            &run,
            &batch,
            zerocode_core::orchestration::land_batch::Press::Cancel,
            zerocode_core::orchestration::land_batch::person_press(),
            crate::now_epoch_ms(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The task board's worker roster's git facts (t-6588): commits past the
/// base, changed files and the lines since the fork (t-70264) for each worker
/// checkout this window catalogues (`desk_checkout_facts`). git is a process,
/// so the blocking pool.
#[tauri::command]
pub(crate) async fn desk_checkouts(
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> Result<Vec<DeskCheckout>, String> {
    let here = state.active();
    let active_project = here
        .orchestrator
        .map_or_else(|| here.root.clone(), |open| open.repo_root().to_path_buf());
    let config_root = state.config_root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        desk_checkout_facts(&config_root, &active_project, &paths)
    })
    .await
    .map_err(|error| error.to_string())
}

/// The task board's machine strip (t-6588): the ledger's volume with the
/// verdict the next `--worktree` summons would meet, the load against the
/// cores, and the booted simulators and emulators — what `df -g`, `uptime`
/// and `xcrun simctl list` were typed for. `simctl` and `adb` are processes,
/// so the answer is read on the blocking pool.
#[tauri::command]
pub(crate) async fn machine_load(
    state: State<'_, AppState>,
) -> Result<crate::orchestration::desk::MachineLoad, String> {
    let volume = state.local_data_root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || crate::orchestration::desk::machine_load(&volume))
        .await
        .map_err(|error| error.to_string())
}

/// The window's one memory of build records (`zerocode_core::builds::Shelf`):
/// the project last asked, each of its records parsed once and again only when
/// the file moved.
static BUILD_SHELF: std::sync::LazyLock<Mutex<zerocode_core::builds::Shelf>> =
    std::sync::LazyLock::new(Mutex::default);

/// What `board_builds` answers: the builds, what the checkout's order file
/// says of itself and what its root suggests while it has none — or
/// `unchanged` and none of them when the window already holds `revision`.
#[derive(Debug, serde::Serialize)]
pub(crate) struct BuildsAnswer {
    revision: u64,
    unchanged: bool,
    builds: Vec<zerocode_core::builds::Build>,
    file: zerocode_core::builds::OrderFile,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    suggest: Vec<zerocode_core::builds::BuildName>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    runnable: Vec<String>,
    /// The retry and stop a build another script reports names (11-08).
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    report_acts: std::collections::BTreeMap<String, zerocode_core::builds::ReportActs>,
    /// The machine's build line (`zo line`, 11-08): every project's heavy work
    /// waiting and running here, the newest ended, and the pause — none while
    /// the line has never held a job.
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<zerocode_core::line::Look>,
}

/// The builds of the project `worktree` belongs to — the checkout the asking
/// window shows, or the active one when it names none — as their writers left
/// them (`zerocode_core::builds`): each build's newest run in the project's own
/// order, every step beside what it usually takes. Any build at all; read on the
/// blocking pool, never written. A window holding `known` is told `unchanged`
/// until something it shows moved.
#[tauri::command]
pub(crate) async fn board_builds(
    state: State<'_, AppState>,
    worktree: Option<String>,
    known: Option<u64>,
) -> Result<BuildsAnswer, String> {
    let checkout = worktree.map_or_else(|| state.active_root(), PathBuf::from);
    tauri::async_runtime::spawn_blocking(move || {
        builds_answer(&checkout, known, crate::now_epoch_ms())
    })
    .await
    .map_err(|error| error.to_string())
}

/// The builds of `checkout`'s repository off the one shelf, in its order, and
/// what its root suggests while it has no order file. The shelf is let go
/// before the suggestion is asked.
pub(crate) fn builds_look(checkout: &Path, now_ms: i64) -> zerocode_core::builds::Look {
    let look = zerocode_core::git_dir::shared_of(checkout).map_or_else(
        zerocode_core::builds::Look::default,
        |shared| {
            BUILD_SHELF
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .look(&shared, checkout, now_ms)
        },
    );
    look.suggesting(|| crate::cmd::build_order::suggestion(checkout))
}

fn builds_answer(checkout: &Path, known: Option<u64>, now_ms: i64) -> BuildsAnswer {
    let look = builds_look(checkout, now_ms);
    // The machine's line moves the answer too: its stamp is read without a record (`Line::stamp`).
    let line = zerocode_core::line::zo_home().map(|home| zerocode_core::line::Line::at(&home));
    let revision = {
        use std::hash::{Hash as _, Hasher as _};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (
            look.revision,
            line.as_ref().map(zerocode_core::line::Line::stamp),
        )
            .hash(&mut hasher);
        hasher.finish()
    };
    if known == Some(revision) {
        return BuildsAnswer {
            revision,
            unchanged: true,
            builds: Vec::new(),
            file: zerocode_core::builds::OrderFile::default(),
            suggest: Vec::new(),
            runnable: Vec::new(),
            report_acts: std::collections::BTreeMap::new(),
            line: None,
        };
    }
    BuildsAnswer {
        revision,
        unchanged: false,
        builds: look.builds,
        file: look.file,
        suggest: look.suggest,
        runnable: look.runnable,
        report_acts: look.report_acts,
        line: line
            .map(|line| line.look())
            .filter(|look| !look.jobs.is_empty() || look.pause.is_some()),
    }
}

/// The task board's schedule (t-67482): the project's builds, the build line's
/// jobs and the gates among them, each running or waiting one with what it is
/// expected to take — read off the files those processes write, never written,
/// moved or locked here, and on the blocking pool. The builds are those of the
/// project `worktree` belongs to, as the build card reads them; the build line
/// is looked for under the open repository's workspace folder (the window's
/// workspace setting). A window holding `known` is told `unchanged` until a
/// file moved; `log` reads the end of one job's log this reading listed, or of
/// one run a build keeps.
#[tauri::command]
pub(crate) async fn schedule_timeline(
    state: State<'_, AppState>,
    known: Option<u64>,
    from_ms: Option<i64>,
    log: Option<crate::schedule_timeline::LogAsk>,
    worktree: Option<String>,
) -> Result<crate::schedule_timeline::Timeline, String> {
    let orchestrator = state.active().orchestrator;
    let settings = std::sync::Arc::clone(state.settings());
    let checkout = worktree.map_or_else(|| state.active_root(), PathBuf::from);
    tauri::async_runtime::spawn_blocking(move || {
        let ask = crate::schedule_timeline::Ask {
            known,
            from_ms,
            log,
        };
        schedule_look(
            &settings,
            orchestrator,
            &ask,
            &checkout,
            crate::now_epoch_ms(),
        )
    })
    .await
    .map_err(|error| error.to_string())
}

/// One look at the schedule, as the command takes it on the blocking pool:
/// the open repository's workspace folder by the window's workspace setting,
/// then the build line under it, and every run the builds of `checkout`'s
/// repository keep — off the shelf the build card reads, so a record is parsed
/// once for both.
///
/// The setting is the one this process last read or wrote
/// (`remembered_settings`, t-67102). Read through the settings repository, a
/// look took its lock, waited behind any settings commit holding it through
/// its fsync, and could write the document back (the review t-69069, P2-1).
fn schedule_look(
    settings: &settings::SettingsRepository,
    orchestrator: Option<Orchestrator>,
    ask: &crate::schedule_timeline::Ask,
    checkout: &Path,
    now_ms: i64,
) -> crate::schedule_timeline::Timeline {
    let repo = orchestrator
        .as_ref()
        .map(|open| open.repo_root().to_path_buf());
    // When the board's tasks landed and shipped, as git at the open repository
    // says it (t-71840): asked of the desk the board draws, found the way the
    // artifacts tab's flow finds it, git's answer kept by the base's commit.
    let desk = crate::orchestration::project_desk(checkout);
    let landings = match repo.as_deref() {
        Some(root) if !desk.tasks.is_empty() => crate::artifact_flow::landings(
            &crate::artifact_flow::git_facts(root, now_ms),
            &desk
                .tasks
                .iter()
                .map(|task| crate::artifact_flow::LandingAsk {
                    task: &task.id,
                    merge_head: task
                        .progress
                        .as_ref()
                        .and_then(|progress| progress.merge_head.as_deref()),
                    release: task
                        .times
                        .as_ref()
                        .and_then(|times| times.release.as_deref()),
                })
                .collect::<Vec<_>>(),
        ),
        _ => std::collections::BTreeMap::new(),
    };
    let workspaces = crate::schedule_timeline::workspaces_of(
        repo.as_deref(),
        ask.known.is_none(),
        now_ms,
        || {
            let held = remembered_settings(settings);
            orchestrator
                .and_then(|open| {
                    apply_workspace_creation_prefs(open, &held.document.workspace_creation_prefs)
                        .ok()
                })
                .map(|open| open.worktree_root().to_path_buf())
        },
    );
    let shared = zerocode_core::git_dir::shared_of(checkout);
    let builds = shared
        .as_deref()
        .map_or_else(zerocode_core::builds::History::default, |shared| {
            BUILD_SHELF
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .history(shared, checkout, now_ms)
        });
    let roots = crate::schedule_timeline::Roots::of(workspaces.as_deref(), shared)
        .with_machine(zerocode_core::line::zo_home());
    crate::schedule_timeline::read(
        &roots,
        ask,
        landings,
        builds,
        now_ms,
        crate::automation_runtime::local_offset_secs(),
    )
}

/// Bounded recent active/pending runs for the manual coordinator picker.
#[tauri::command]
pub(crate) async fn coordinator_seat_runs(
    limit: Option<usize>,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::orchestration::coordinator_handover::recent_runs(limit)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// A human explicitly gives the selected pane the coordinator seat.
#[tauri::command]
pub(crate) async fn claim_coordinator_seat(
    app: AppHandle,
    run_id: String,
    target_term: u32,
    expected_generation: u32,
    retry_request: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let host = crate::agent_tools_runtime::TeamWindow { app };
        crate::orchestration::coordinator_handover::claim_seat(
            &host,
            &run_id,
            target_term,
            expected_generation,
            &retry_request,
            crate::now_epoch_ms(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Read eligibility from the ledger and the window's live pane registry.
#[tauri::command]
pub(crate) async fn coordinator_handover_status(
    app: AppHandle,
    run_id: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let host = crate::agent_tools_runtime::TeamWindow { app };
        crate::orchestration::coordinator_handover::status(&host, &run_id)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// A human's explicit standing order. No capability or witness is renderer input.
#[tauri::command]
pub(crate) async fn set_coordinator_handover(
    app: AppHandle,
    run_id: String,
    expected_generation: u32,
    target_term: Option<u32>,
    retry_request: String,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let host = crate::agent_tools_runtime::TeamWindow { app };
        crate::orchestration::coordinator_handover::set_policy(
            &host,
            &run_id,
            expected_generation,
            target_term,
            &retry_request,
            crate::now_epoch_ms(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Every helper this window has been told about, by pane.
///
/// The seed for a window that opened after the helpers did — a popped-out
/// board, or a reload. Without it, a person who opens the board mid-run sees an
/// agent with five workers as an agent with none, until one of them happens to
/// stop. There is no polling behind this: it is asked once at boot, and
/// `hook:subagent` keeps it true from then on.
#[tauri::command]
pub(crate) fn pane_subagents(state: State<'_, AppState>) -> Vec<PaneSubagents> {
    let _crumb = crate::crumbs::Command::enter("pane_subagents");
    let mut listed: Vec<PaneSubagents> = state
        .subagents()
        .iter()
        .map(|(term, rows)| PaneSubagents {
            term: *term,
            rows: rows.clone(),
        })
        .collect();
    listed.sort_by_key(|one| one.term);
    listed
}

/// Everything this window has been told an agent did, by card.
///
/// The seed for a window that opened after the work started — a popped-out
/// board, or a reload — and the road back for a window that missed an emit:
/// the throttle in [`ActivityRing::due`] can leave the tail of a burst sitting
/// in the ring until the agent does something else, and this hands it over
/// without waiting for that.
///
/// `pane` narrows it to one card, which is what a surface drawing a single
/// agent wants; asked for nothing it answers for every card in one round trip,
/// which is what a board opening wants. Two callers, one door — a per-card
/// command called once per card at boot is the sixteen round trips this window
/// has already deleted once.
#[tauri::command]
pub(crate) fn pane_activities(
    state: State<'_, AppState>,
    pane: Option<String>,
) -> Vec<PaneActivities> {
    let _crumb = crate::crumbs::Command::enter("pane_activities");
    let held = state.activities();
    let mut listed: Vec<PaneActivities> = held
        .iter()
        .filter(|(card, _)| pane.as_ref().is_none_or(|one| one == *card))
        .map(|(card, ring)| PaneActivities {
            pane: card.clone(),
            activities: ring.held.iter().cloned().collect(),
        })
        .collect();
    // A stable order out of a hash map, for the reason `pane_agents` sorts:
    // an answer that reshuffles between calls is an answer a diff cannot read.
    listed.sort_by(|one, other| one.pane.cmp(&other.pane));
    listed
}

/// Group the board's cards into its columns.
///
/// The rules live in `zerocode_core::board` — which column a state means, the
/// column order, the sort inside a column, what search matches. The window
/// The dock badge, fed by the window with the SAME number the board's door
/// badge shows — the length of the attention column, counted once by
/// `board_snapshot`. This command draws it and adds nothing: a badge doing its
/// own arithmetic is a badge that can disagree with the list behind it.
///
/// Orca clamps the label at "99+" (out/main/index.js:104431-104434) — a dock
/// badge is a glance, and a five-digit number reads as decoration.
///
/// macOS draws a dock LABEL and can say "99+"; Windows and Linux take a
/// COUNT (taskbar overlay, launcher badge — `set_badge_label` does not exist
/// there), which clamps at the same number without the plus.
#[tauri::command(async)]
pub(crate) fn set_dock_badge(app: AppHandle, count: usize) -> Result<(), String> {
    let Some(window) = app.get_webview_window("main") else {
        return Ok(());
    };
    #[cfg(target_os = "macos")]
    let drawn = if count == 0 {
        window.set_badge_label(None)
    } else if count > DOCK_BADGE_CLAMP {
        window.set_badge_label(Some(format!("{DOCK_BADGE_CLAMP}+")))
    } else {
        window.set_badge_label(Some(count.to_string()))
    };
    #[cfg(not(target_os = "macos"))]
    let drawn = window.set_badge_count(
        (count > 0).then(|| i64::try_from(count.min(DOCK_BADGE_CLAMP)).unwrap_or(i64::MAX)),
    );
    drawn.map_err(|error| error.to_string())
}

/// Largest number the badge spells out; above it macOS says "99+" and the
/// count platforms stop at 99.
const DOCK_BADGE_CLAMP: usize = 99;

/// 보드를 별도의 OS 창으로 연다 — 이미 있으면 만들지 않고 앞으로 가져온다.
///
/// 제목은 창을 연 웹뷰가 들고 온다. 번역표는 `ui/shell.js`에 있고 Rust는
/// 그것을 모르므로, 여기서 문자열 하나를 지어내면 이 창만 언어를 어긴다.
///
/// 싣는 문서는 메인 창과 **같은** `index.html`이고, 표면만 질의 문자열로
/// 갈린다. 보드 카드를 그리는 두 번째 파일은 곧 서로 다르게 자라는 두
/// 보드이기 때문이다(Orca도 같은 `AgentKanbanBoard`를 양쪽에서 쓴다).
#[tauri::command(async)]
pub(crate) fn open_board_popout(
    app: AppHandle,
    state: State<'_, AppState>,
    title: String,
) -> Result<(), String> {
    if let Some(open) = app.get_webview_window(BOARD_POPOUT_LABEL) {
        // 최소화된 창에 포커스만 주면 아무 일도 일어나지 않는다.
        let _ = open.unminimize();
        let _ = open.set_title(&title);
        return open.set_focus().map_err(|error| error.to_string());
    }
    let bounds_file = state.local_data_root().join(artifact_file::POPOUT_BOUNDS);
    let restored = restorable_bounds(
        stored_window_bounds(&bounds_file),
        &monitor_rects(&app),
        POPOUT_MIN_SIZE,
    );
    let (default_width, default_height) = POPOUT_DEFAULT_SIZE;
    let (min_width, min_height) = POPOUT_MIN_SIZE;
    let mut builder = tauri::WebviewWindowBuilder::new(
        &app,
        BOARD_POPOUT_LABEL,
        tauri::WebviewUrl::App("index.html?surface=popout".into()),
    )
    // The `devtools` cargo feature exists for the BROWSER pane's inspector
    // button; with it on, every webview that does not say otherwise gets an
    // inspector plus the ⌘⌥I toggle — and this one holds IPC (1-g0 리뷰
    // 발견 3). The main window's own line lives in tauri.conf.json.
    .devtools(false)
    .title(title)
    .inner_size(
        restored.map_or(default_width, |bounds| bounds.width),
        restored.map_or(default_height, |bounds| bounds.height),
    )
    .min_inner_size(min_width, min_height);
    // 저장된 자리가 검증을 통과했을 때만. 통과하지 못한 값은 위치를 아예
    // 주지 않는 것과 같아야 하고, 그러면 OS가 자기 규칙대로 놓는다.
    if let Some(bounds) = restored {
        builder = builder.position(bounds.x, bounds.y);
    }
    // 프레임도 제목 표시줄도 손대지 않는다: 메인 창은 오버레이 크롬을 직접
    // 그리지만 팝아웃은 평범한 OS 창이어야 한다 — 닫기 버튼이 그 안에
    // 없으므로(Orca도 없다) OS 크롬이 유일한 문이다.
    let window = builder.build().map_err(|error| error.to_string())?;
    watch_window_bounds(&window, bounds_file, POPOUT_MIN_SIZE);
    forget_watched_when_closed(&app, &window);
    // 저장된 자리로 태어나는 창은 메인 창의 부팅과 같은 경주를 연다 — 같은
    // 방어를 같은 자리에서.
    keep_main_webview_fitted(&app, BOARD_POPOUT_LABEL);
    Ok(())
}

/// 팝아웃이 카드 하나를 열었다 — 그것은 메인 창도 본 것이다.
///
/// Orca의 `dashboardPopout:ackAgent` → `ui:ackDashboardAgent`. 보드의 내용은
/// 두 창이 각자 백엔드에서 읽으므로, 창을 건너는 것은 "봤다"는 사실 하나다.
#[tauri::command]
pub(crate) fn ack_board_agent(app: AppHandle, pane: String) -> Result<(), String> {
    let _crumb = crate::crumbs::Command::enter("ack_board_agent");
    app.emit_to("main", "board:ack", BoardPane { pane })
        .map_err(|error| error.to_string())
}

/// 팝아웃의 "워크스페이스 열기".
///
/// 무대는 메인 창에만 있으므로 그 창을 올리고, 어느 카드였는지 건넨다 —
/// Orca의 `safelyRevealWindow` + `ui:revealDashboardAgent`.
#[tauri::command]
pub(crate) fn reveal_board_agent(app: AppHandle, pane: String) -> Result<(), String> {
    let _crumb = crate::crumbs::Command::enter("reveal_board_agent");
    if !bring_main_window_forward(&app) {
        return Err("메인 창이 없습니다".to_string());
    }
    app.emit_to("main", "board:reveal", BoardPane { pane })
        .map_err(|error| error.to_string())
}

/// 이 창이 지금 읽고 있는 셸들 — 전부, 매번.
///
/// 창이 자기 **현재 집합 전체**를 말한다. 늘렸다 줄였다 하는 셈(refcount)이
/// 아니라 선언인 이유는 하나다: 셈은 한 번 어긋나면 영영 어긋나고, 그 어긋남의
/// 증상이 "터미널이 조용히 안 그려짐"이다. 같은 집합을 두 번 말하는 것은
/// 아무 일도 아니고(멱등), 창이 문을 부르기만 하면 언제나 진실이 복구된다.
///
/// 라벨은 창 자신이 들고 오지 않는다 — 백엔드가 이미 아는 사실을 웹뷰가 다시
/// 지어내면 두 철자가 생기고, 팝아웃이 자기를 `popout`이라 부르는 동안 창의
/// 라벨은 `board-popout`인 것 같은 어긋남이 바로 그것이다.
///
/// Declaring is the whole of subscribing, and the engine does it
/// ([`zerocode_pty::WatchedTerms::declare`]): a shell this window starts
/// reading gets this window as a reader owed a snapshot, one it stops reading
/// loses it, both before the new set is visible. Notices then come under a
/// name this window's label is part of
/// ([`crate::pane_runtime::dirty_event_for`]).
#[tauri::command(async)]
pub(crate) fn set_watched_terms(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    terms: Vec<TermId>,
    road: Option<String>,
) {
    // The declaration itself goes in the black box: the failure this door
    // exists to prevent is a terminal that silently stops painting, and the
    // ledger of who declared what, when, is the whole forensic record of it.
    // So does why the stage moved (t-69526), when the window said.
    note_window_event(
        state.local_data_root(),
        &watch_line(webview.label(), &terms, road.as_deref()),
    );
    state
        .watched_terms()
        .declare(state.terminals(), webview.label(), terms);
}

/// The longest reason a declaration's line carries — the window's own words
/// (`person keydown ArrowDown +120ms`, `program notify:activate under
/// typing`) fit with room.
const STAGE_ROAD_MAX: usize = 80;

/// The window's own word for what moved something — a person's gesture, a
/// backend event, a restore (t-69526), the hand that pressed a way out of
/// the window (t-67936) — kept to the letters such a word is spelled in and
/// bounded, so a black-box line cannot be made to carry anything else.
pub(crate) fn window_word(raw: Option<&str>) -> String {
    let word: String = raw
        .unwrap_or_default()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || " :._+-".contains(*ch))
        .take(STAGE_ROAD_MAX)
        .collect();
    word.trim().to_string()
}

/// One black-box line for one declaration: `watch <label>: [terms]`, sorted,
/// and ` by <road>` when the window said why the stage moved (t-69526). The
/// road is the window's word for the move ([`window_word`]).
pub(crate) fn watch_line(label: &str, terms: &[TermId], road: Option<&str>) -> String {
    let mut said: Vec<TermId> = terms.to_vec();
    said.sort_unstable();
    let road = window_word(road);
    if road.is_empty() {
        format!("watch {label}: {said:?}")
    } else {
        format!("watch {label}: {said:?} by {road}")
    }
}

/// Everything this window's terminals owe it, in one answer (design rule 5):
/// the engine's pull ([`zerocode_pty::WatchedTerms::pull`]) for the label
/// Tauri knows this webview by.
///
/// **Bytes, not an event.** The answer is a `tauri::ipc::Response` body: data
/// the webview decodes, where an event's payload is spliced into JavaScript
/// SOURCE and evaluated. And it is an answer to a question, so nothing is
/// pushed at a page that did not ask. The bytes are the compact wire
/// ([`pulled_frames`]), which the webview reads beside JSON.
#[tauri::command(async)]
pub(crate) fn term_pull(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    resync: Option<bool>,
) -> tauri::ipc::Response {
    tauri::ipc::Response::new(pulled_frames(
        state.watched_terms(),
        state.terminals(),
        webview.label(),
        resync,
    ))
}

/// One pull's answer for `label`: the whole of [`term_pull`] but the label,
/// which only the webview knows. A declared shell that is not in the pool is
/// named in `missing` — for a board card, that is "no live terminal".
///
/// It crosses in the compact wire ([`zerocode_pty::wire`]), or as JSON when a
/// number in it does not fit that wire — the window tells the two apart by the
/// first byte (`decodePulledFrames`). A dense 60×220 screen is a third of its
/// JSON this way, written in one walk of its cells (t-193402).
pub(crate) fn pulled_frames(
    watched: &zerocode_pty::WatchedTerms,
    terminals: &TerminalRegistry,
    label: &str,
    resync: Option<bool>,
) -> Vec<u8> {
    let answer = watched.pull(terminals, label, resync.unwrap_or(false));
    zerocode_pty::wire::encode(&answer)
        .unwrap_or_else(|| serde_json::to_vec(&answer).unwrap_or_default())
}

/// 이 창이 지금 **미리보고** 있는 셸들 — 전부, 매번.
///
/// [`set_watched_terms`]와 글자 그대로 같은 계약이고, 그것이 요점이다: 선언은
/// 집합 전체를 통째로 교체하며, 라벨은 백엔드가 안다. 셈이 아니므로 한 번
/// 빗나가도 다음 선언이 진실을 복구한다.
///
/// 다른 것은 무엇을 받느냐이다. 이쪽은 몇 줄짜리 꼬리를 느린 박자로 받고,
/// 그래서 여덟 장을 동시에 들고 있을 수 있다 — 전속력 티어는 그럴 수 없고,
/// 그것이 보드가 얼어붙어 있던 이유다.
#[tauri::command(async)]
pub(crate) fn set_previewed_terms(
    window: tauri::Window,
    state: State<'_, AppState>,
    terms: Vec<TermId>,
) {
    // 같은 이유로 같은 장부에 적는다: "보고 있는데 안 그려지는 터미널"의
    // 법의학은 누가 언제 무엇을 선언했는가가 전부이고, 티어가 둘이면 그 기록도
    // 둘이어야 한다.
    let mut said: Vec<TermId> = terms.clone();
    said.sort_unstable();
    note_window_event(
        state.local_data_root(),
        &format!("preview {}: {said:?}", window.label()),
    );
    state
        .previewed_terms()
        .insert(window.label().to_string(), terms.into_iter().collect());
}

/// 한 셸의 화면 전체를, 지금 이 순간의 모습으로 — 읽기만.
///
/// 화면을 **그리는** 창은 이 문을 쓰지 않는다: 새로 읽기 시작한 창의 바닥은 그
/// 창의 첫 당김이 스냅샷 빚으로 받는다(`term_pull`). 이 문은 그리지 않는 쪽의
/// 것이다 — 스킬 설치 화면이 판의 글을 읽어 가는 것처럼. 그래서 **읽기
/// 전용**이다: 기준선을 옮기는 `take_snapshot`이었다면 그 판을 그리고 있는
/// 창의 다음 델타가 그 사이의 변경을 잃는다.
///
/// pty는 옮겨지지 않고 뷰어가 하나 더 붙을 뿐이므로 새 경로가 아니라 읽기
/// 하나이고, 떠 있지 않은 셸에 대한 `None`이 곧 "라이브 터미널 없음"의
/// 근거다.
#[tauri::command(async)]
pub(crate) fn term_snapshot(
    state: State<'_, AppState>,
    term: TermId,
) -> Option<zerocode_pty::GridDelta> {
    state
        .terminals()
        .handle(term)
        .map(|pty| lock_pty(&pty).terminal().grid().snapshot())
}

/// 끝난 중첩 실행의 화면 — 살아 있는 판을 그리는 바로 그 에뮬레이터로.
///
/// 페이지는 실행이 돌려준 바이트를 `<pre>`에 글자로 붙였고, 스스로를 그리는
/// 실행은 사람이 지켜본 화면이 아니라 잔해로 도착했다(`[2K`, `[1A`; 2026-08-21
/// 신고). 창에는 그 바이트를 읽을 것이 없다 — 이 창이 그리는 모든 화면은 여기서
/// 만든 프레임이다. 그래서 바이트가 이리로 와서 [`term_snapshot`]이 살아 있는
/// 셸에 대해 돌려주는 것과 **같은 델타**로 돌아간다.
///
/// `None`은 "이건 화면이 아니라 글이다"라는 답이다 — 그런 출력은 페이지가
/// 그대로 글로 보여 주는 것이 옳다.
///
/// pty도, 프로세스도 없다: [`zerocode_pty::drawn`]이 이 호출 동안만 사는 격자
/// 하나를 세운다.
#[tauri::command]
pub(crate) fn worker_screen(text: String, rows: u16, cols: u16) -> Option<zerocode_pty::GridDelta> {
    let _crumb = crate::crumbs::Command::enter("worker_screen");
    zerocode_pty::drawn(text.as_bytes(), rows as usize, cols as usize)
}

#[tauri::command(async)]
pub(crate) fn continuation_source(state: State<'_, AppState>, term: TermId) -> ContinuationSource {
    let agent = state.agent_terms().get(&term).copied();
    let transcript_path = state
        .pane_sessions()
        .get(&term)
        .and_then(|session| session.transcript_path.clone())
        .filter(|path| !path.trim().is_empty());
    // Captured only when no transcript exists — Orca's exact asymmetry
    // (`capturedText: transcriptPath ? "" : pane.serializeAddon.serialize(…)`).
    let captured = if transcript_path.is_some() {
        None
    } else {
        state
            .terminals()
            .handle(term)
            .map(|pty| continuation_capture(lock_pty(&pty).terminal().grid()))
            .filter(|text| !text.is_empty())
    };
    // Read before the pane states are held: a look back through the file is
    // bounded (`LOOK_BACK_BYTES`) but it is disk, and no lock waits on it.
    let summary = transcript_path.as_deref().and_then(|path| {
        zerocode_core::transcript::latest_compact_summary(std::path::Path::new(path))
    });
    let states = state.pane_states();
    let held = states.get(&term);
    ContinuationSource {
        agent,
        transcript_path,
        captured,
        you: held.and_then(|one| one.you.clone()),
        said: held.and_then(|one| one.said.clone()),
        summary,
    }
}

/// Classify the graph and its closed-door attention badge on one clock.
///
/// The graph can be filtered while the badge must remain global. Returning
/// both answers from one core pass avoids gathering and classifying every
/// running agent twice on each hook paint beat.
#[tauri::command]
pub(crate) fn board_snapshot(
    cards: Vec<zerocode_core::board::BoardCard>,
    query: zerocode_core::board::BoardQuery,
) -> GraphBoardSnapshot {
    let _crumb = crate::crumbs::Command::enter("board_snapshot");
    GraphBoardSnapshot {
        board: zerocode_core::board::snapshot(&cards, &query, epoch_ms_now()),
        overlays: crate::orchestration::graph_overlay_snapshot(),
    }
}

/// The existing board contract flattened verbatim, plus relations that are
/// explicitly transient. Existing callers keep reading `columns`,
/// `attention_count` and `total_count` at the same paths.
#[derive(serde::Serialize)]
pub(crate) struct GraphBoardSnapshot {
    #[serde(flatten)]
    board: zerocode_core::board::BoardSnapshot,
    overlays: std::sync::Arc<crate::orchestration::GraphOverlaySnapshot>,
}

#[tauri::command]
pub(crate) fn pane_sessions(state: State<'_, AppState>) -> Vec<PaneSession> {
    let _crumb = crate::crumbs::Command::enter("pane_sessions");
    let agents = state.agent_terms().clone();
    let mut listed: Vec<PaneSession> = state
        .pane_sessions()
        .iter()
        .filter_map(|(&term, session)| {
            let slug = agents.get(&term).copied()?;
            let kind = zerocode_core::AgentKind::from_slug(slug)?;
            Some(PaneSession {
                term,
                agent: slug,
                resumable: zerocode_core::resume_argv(kind, session).is_some(),
                session: session.clone(),
            })
        })
        .collect();
    // Stable order, because this list is drawn: a map's iteration order would
    // shuffle the rows between two paints.
    listed.sort_by_key(|one| one.term);
    listed
}

/// The command a person types to go on with a conversation (t-12063): the
/// vendor's own resume, spelled by the one table this window keeps
/// (`resume_argv`) rather than by the webview, led by a `cd` into the
/// workspace the conversation belongs to — zo finds a conversation only from
/// its own folder, and the shell the person types into may stand anywhere.
/// Said by the shell that stands in for a conversation that could not come
/// back, and by the line that names a conversation a new one took the place
/// of. `None` for an agent this window has no way back for — the sentence
/// then names the sidebar row alone. Off the main thread: naming the folder
/// can ask git (`wake_root`).
#[tauri::command(async)]
pub(crate) fn resume_line(
    state: State<'_, AppState>,
    agent: String,
    session: zerocode_core::ProviderSession,
    worktree: Option<String>,
) -> Option<String> {
    let _crumb = crate::crumbs::Command::enter("resume_line");
    let folder = worktree
        .as_deref()
        .and_then(|named| wake_root(state.inner(), Some(named)).ok());
    let launch_override = stored_launch_override(state.settings(), &agent)
        .ok()
        .flatten();
    // The limits the pane's own resume gives back (t-112277). A record that
    // cannot be read leaves the line without them: the pane's notice says so
    // before it (`conversation_limits::UNREADABLE`), and the person types it
    // knowing it opens on every tool.
    let limits =
        crate::conversation_limits::resume_words(state.local_data_root(), &agent, &session)
            .unwrap_or_default();
    spelled_resume(
        &agent,
        &session,
        folder.as_deref(),
        launch_override.as_ref(),
        &limits,
    )
}

/// The longest word [`spelled_resume`] will put on a line a person types.
const SPELLED_WORD_MAX: usize = 256;

/// Whether `word` can stand on a shell line exactly as it is (t-12063): the
/// characters vendor ids, flags and ordinary paths are made of, and nothing a
/// shell reads as syntax. A session id only has to be a safe argv element to
/// be resumed (`is_usable_session_id` lets a space or a `;` through, and argv
/// never parses them), but a line a person copies into a shell is parsed — so
/// a word that is not plainly safe is never spelled at all, rather than quoted
/// and trusted. (An id that could pass for a flag is already refused by
/// `is_usable_session_id`; the flags themselves are the vendor table's.)
fn plain_shell_word(word: &str) -> bool {
    !word.is_empty()
        && word.len() <= SPELLED_WORD_MAX
        && word
            .chars()
            .all(|one| one.is_ascii_alphanumeric() || matches!(one, '_' | '.' | ':' | '/' | '-'))
}

/// The resume a person types for `session`, from `folder` when one is known —
/// every word plainly safe ([`plain_shell_word`]), or no line at all.
///
/// It carries the launch the pane's own resume carries ([`resume_command`]'s
/// base: the person's stored launch words, or the agent's defaults, without
/// the row's own selectors) — the permission mode above all (t-76434): on
/// 2026-10-26 the person reopened a zo coordinator by hand after a restart,
/// and a bare `zo --resume …` comes back asking before every tool. Those
/// words are the window's or the person's own, never the conversation's, so
/// one a shell would read as syntax is quoted ([`zerocode_core::vault::resume_word`])
/// rather than dropping the line. And it carries the tool limits the pane's
/// resume gives back (`limits`, t-112277): the line stands in for that resume.
/// They are the conversation's, read back as plain tool names and quoted
/// where a shell would read a word of them as syntax.
pub(crate) fn spelled_resume(
    agent: &str,
    session: &zerocode_core::ProviderSession,
    folder: Option<&Path>,
    launch_override: Option<&zerocode_core::LaunchOverride>,
    limits: &[String],
) -> Option<String> {
    let kind = zerocode_core::AgentKind::from_slug(agent)?;
    let argv = zerocode_core::resume_argv(kind, session)?;
    let (program, rest) = argv.split_first()?;
    if !rest.iter().all(|word| plain_shell_word(word))
        || !program
            .chars()
            .all(|one| one.is_ascii_alphanumeric() || one == '-')
    {
        return None;
    }
    let plan = zerocode_core::launch_plan(kind.slug(), launch_override);
    let base = agent_spec(kind.slug())?
        .capabilities()
        .resume
        .launch_args_without_selectors(&plan.args);
    let line = std::iter::once(program.clone())
        .chain(
            base.iter()
                .chain(limits)
                .map(|word| zerocode_core::vault::resume_word(word)),
        )
        .chain(rest.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ");
    let Some(folder) = folder else {
        return Some(line);
    };
    let spelled = folder.to_str()?;
    (folder.is_absolute() && plain_shell_word(spelled)).then(|| format!("cd {spelled} && {line}"))
}

/// One fully assembled provider-resume command.
///
/// Private to the backend: the Tauri wire never accepts cwd or raw argv. A
/// worker reseat and the interactive resume command call this same builder;
/// only the worker supplies launch tuning carried by its durable row.
pub(crate) struct ResumeCommand {
    pub(crate) kind: zerocode_core::AgentKind,
    pub(crate) argv: Vec<String>,
    pub(crate) plan: zerocode_core::LaunchPlan,
    /// What the conversation itself needs in its environment, laid over the
    /// account's and the launch's ([`conversation_env`]).
    pub(crate) env: Vec<(String, String)>,
}

/// The environment a conversation is re-entered under because of where it
/// was born (t-94962): for Codex, the home its rollout lives in.
///
/// `codex resume <id>` finds the id only in the home it runs under, and the
/// account's environment names the window's runtime home. A Codex somebody
/// typed into a shell was born in their own `~/.codex` — on 2026-11-05 such
/// a conversation's restart would have run `codex resume` where it does not
/// exist. Laid last, so it outranks the account's choice: the conversation
/// can only be found where it is.
pub(crate) fn conversation_env(
    kind: zerocode_core::AgentKind,
    session: &zerocode_core::ProviderSession,
) -> Vec<(String, String)> {
    if kind != zerocode_core::AgentKind::Codex {
        return Vec::new();
    }
    zerocode_core::codex_home_of(session)
        .map(|home| {
            vec![(
                zerocode_core::codex_account::HOME_VAR.to_string(),
                home.to_string_lossy().into_owned(),
            )]
        })
        .unwrap_or_default()
}

pub(crate) fn resume_command(
    agent: &str,
    session: &zerocode_core::ProviderSession,
    nudge: Option<&str>,
    tuning: &[String],
    limits: &[String],
    launch_override: Option<&zerocode_core::LaunchOverride>,
) -> Result<ResumeCommand, String> {
    let kind = zerocode_core::AgentKind::from_slug(agent)
        .ok_or_else(|| format!("{agent}은(는) 이 창이 모르는 에이전트입니다"))?;
    // A pane that died mid-turn is continued, not merely reopened — where
    // the vendor has a spelling for that. Where it does not, the plain
    // resume below is the honest fallback, and the person speaks.
    let continuing =
        nudge.and_then(|said| zerocode_core::resume_argv_continuing(kind, session, said));
    let mut argv = match continuing {
        Some(argv) => argv,
        None => zerocode_core::resume_argv(kind, session)
            .ok_or("이 세션은 이 창이 다시 열 수 없습니다")?,
    };
    // A resumed agent is the same agent the launch button starts. Orca's
    // resume plan opens with the resolved BASE command — the default yolo
    // args plus the person's saved ones — and appends the selector to it
    // (`buildAgentResumeStartupPlan` → `buildAgentResumeLaunchCommand`).
    // Spawning the bare selector relaunched claude without
    // `--dangerously-skip-permissions`, so a resumed conversation stopped to
    // ask before every tool — the map's P0-2. The base is scrubbed of the
    // row's own resume selectors first (#12982): one authoritative selector
    // only, and an agent with no selectors gets its args back untouched.
    let plan = zerocode_core::launch_plan(kind.slug(), launch_override);
    let spec = agent_spec(kind.slug())
        .ok_or_else(|| format!("{agent}은(는) 이 창이 모르는 에이전트입니다"))?;
    let caps = spec.capabilities();
    let base_args = caps.resume.launch_args_without_selectors(&plan.args);
    // Stored worker model/effort words ride after launch defaults and before
    // the selector (and its optional positional nudge). Both roads hand in
    // the same durable tuning receipt for a worker — the ledger's reseat, and
    // the Tauri caller for a sleeper's conversation (t-7812) — and nothing
    // for a person's own. The tool limits the conversation's launch put on it
    // ride after them, before the selector (t-112277): a pane reopened after a
    // restart keeps the list and the spawn bar it was opened under, which the
    // launch words alone gave back to every tool.
    let carried = tuning.iter().chain(limits).cloned();
    argv.splice(1..1, base_args.into_iter().chain(carried));
    let env = conversation_env(kind, session);
    Ok(ResumeCommand {
        kind,
        argv,
        plan,
        env,
    })
}

/// What the launch button starts for this agent, for a wake whose
/// conversation was never written: `launch_agent_tab`'s program and launch
/// plan, with no selector for the agent to fail on — and none to take the
/// folder's newest conversation with (t-68069): a saved `--continue` here put
/// a pane that never spoke on its neighbour's transcript.
pub(crate) fn fresh_command(
    agent: &str,
    launch_override: Option<&zerocode_core::LaunchOverride>,
) -> Result<ResumeCommand, String> {
    let (Some(spec), Some(kind)) = (
        agent_spec(agent),
        zerocode_core::AgentKind::from_slug(agent),
    ) else {
        return Err(format!("{agent}은(는) 이 창이 모르는 에이전트입니다"));
    };
    let plan = zerocode_core::launch_plan(spec.id, launch_override);
    let mut argv: Vec<String> = spec.launch_argv().map(str::to_string).collect();
    argv.extend(
        spec.capabilities()
            .resume
            .launch_args_without_selectors(&plan.args),
    );
    Ok(ResumeCommand {
        kind,
        argv,
        plan,
        env: Vec::new(),
    })
}

/// Only a definite absence: a directory this process cannot read is not a
/// missing file.
pub(crate) fn transcript_absent(path: &str) -> bool {
    definitely_absent(Path::new(path))
}

/// The same look at any path: `true` only when the file system says there
/// is nothing there. The one statement of it — a transcript's absence and a
/// durable ledger's (t-7538, astra R3-1) are the same question.
pub(crate) fn definitely_absent(path: &Path) -> bool {
    std::fs::metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

/// Seven wire arguments: a `#[tauri::command]`'s payload parameters ARE its
/// wire shape (`launch_agent_tab` says the same), so folding `restore`,
/// `worktree` and `road` into a struct would rename what every door sends — a payload
/// change to quiet a lint about a payload. `AppHandle` and `State` are
/// injected by Tauri and are not wire fields. A door still sending the old
/// `interrupted` mark sends a field nothing reads: whether a wake is told to
/// go on is the goodbye's word about a worker (t-7812 E), never a tab's.
///
/// The road itself is [`wake_conversation`], over this window's own app and
/// state ([`ResumeDoor`]): every decision of the wake is made there, and
/// every effect that needs a real terminal here.
#[allow(clippy::too_many_arguments)] // Tauri command arguments are the public IPC wire.
#[tauri::command(async)]
pub(crate) fn resume_session(
    app: AppHandle,
    state: State<'_, AppState>,
    agent: String,
    session: zerocode_core::ProviderSession,
    rows: u16,
    cols: u16,
    // A restored leaf's closed-window screen, put back before the resumed
    // agent's first byte is parsed (`replay_stored_screen`). A sidebar row or
    // any other door that re-enters a conversation outside a restore sends
    // none.
    restore: Option<super::settings::StoredScreen>,
    // The workspace the conversation belongs to, as the door names it — the
    // tab it was stored under, the row that lists it (t-12063). A name, never
    // a place to open in: [`wake_root`] resolves it through the window's own
    // catalog, and a door that names none opens in the workspace in front.
    worktree: Option<String>,
    // The road the door came by (t-57717, [`WakeRoad`]): a stored record's
    // (`restore-front`, `restore-behind`, `visit`, `stage`) or a person's
    // pick by name (`reopen`). A door that names none is no road.
    road: Option<String>,
) -> Result<ConversationWake, String> {
    let root = wake_root(state.inner(), worktree.as_deref())?;
    let root = session_root(&session, root, |named| {
        wake_root(state.inner(), Some(named))
    });
    let door = ResumeDoor {
        app: &app,
        state: state.inner(),
        restore,
        root,
        road: WakeRoad::named(road.as_deref()),
        preserved_team_env: None,
        asked: std::time::Instant::now(),
    };
    let term = state.take_term_id();
    // A zo's wake waits here until its channel is up, seconds of it, and a
    // boot has several going: this thread's queue goes to another meanwhile.
    tokio::task::block_in_place(|| wake_conversation(&door, term, &agent, session, rows, cols))
}

/// The folder a conversation's pane opens in (t-12063): the workspace the
/// door names, resolved the way a workspace click is (`set_active_worktree`:
/// the catalog this window built, then git's list and the stored folders), or
/// the workspace in front when the door names none.
///
/// Not the workspace in front whatever the door says. zo looks a conversation
/// up in the store of the folder it is started in, and a wake that crossed a
/// workspace switch started it in the wrong one: `session not found` in zo's
/// own log seven times since 2026-09-13, every one a conversation sitting
/// whole in another workspace's store. On 2026-09-28 11:56 that is how a
/// restart brought back one zo pane of three.
fn wake_root(state: &AppState, named: Option<&str>) -> Result<PathBuf, String> {
    let Some(named) = named else {
        return Ok(state.active_root());
    };
    let remembered = state
        .catalog_owners()
        .get(named)
        .map(|(_, chosen)| chosen.clone());
    if let Some(chosen) = remembered
        && !chosen.prunable
        && chosen.path.is_dir()
    {
        return Ok(chosen.path);
    }
    match known_workspace_context(state.config_root(), named) {
        Ok(KnownWorkspace::Git(_, chosen)) if !chosen.prunable => Ok(chosen.path),
        Ok(KnownWorkspace::Folder(folder)) => Ok(folder),
        _ => Err(format!(
            "{named}은(는) 이 창이 아는 작업 공간이 아니어서 그 대화를 열지 않았습니다"
        )),
    }
}

/// The folder a conversation is resumed in: the workspace its own session is
/// stored under, when its record names one the window knows, else `door_root`
/// (t-20088).
///
/// zo files a session under the folder it started in. A pane that has since
/// moved into a worktree is stored under that worktree's tab, so the door's
/// folder is the wrong store for it — on 2026-10-01 the 16:59 restart left
/// term-24 a bare shell and `zo /resume` found no sessions. The sidecar zo
/// writes beside the transcript says where the session lives; it is resolved
/// through `known` (the window's own catalog, [`wake_root`]) so a file cannot
/// point a pane, or a trust mark, at a folder the window does not know.
pub(crate) fn session_root(
    session: &zerocode_core::ProviderSession,
    door_root: PathBuf,
    known: impl FnOnce(&str) -> Result<PathBuf, String>,
) -> PathBuf {
    session
        .transcript_path
        .as_deref()
        .and_then(|path| crate::jev_scope::session_workspace(Path::new(path)))
        .and_then(|home| known(&home.to_string_lossy()).ok())
        .unwrap_or(door_root)
}

/// The window a conversation's wake opens its pane in (t-7812): what the
/// wake asks of it, and the effects only a window can carry out. The
/// product's is [`ResumeDoor`], the Tauri command's own app and state; a
/// test's is a fake launcher that writes down what it started and typed, so
/// every decision [`wake_conversation`] makes — the claim, the sleeper, the
/// seat before anything runs, the words after — is the product's own.
pub(crate) trait WakeWindow {
    /// One pane's launch, built and seated, not yet started.
    type Launch;
    /// What a started pane is joined to once it is recorded: zo's private
    /// channel, and nothing for any other pane.
    type Channel;
    /// The checkout the pane opens in — the window's active root.
    fn root(&self) -> PathBuf;
    /// The road the door came by (t-57717).
    fn road(&self) -> WakeRoad;
    /// Where the goodbye's note lives: the window's local data root.
    fn data_root(&self) -> PathBuf;
    /// The live pane already holding `wanted`, if one does.
    fn standing(&self, wanted: &zerocode_core::ConversationKey) -> Option<TermId>;
    /// The wire of this window already holding `agent`'s conversation
    /// `session`, if one does (152).
    fn wire_holding(
        &self,
        agent: &str,
        session: &zerocode_core::ProviderSession,
    ) -> Option<crate::wire_runtime::WireId>;
    /// The person's stored launch override for `agent`.
    fn launch_override(&self, agent: &str)
    -> Result<Option<zerocode_core::LaunchOverride>, String>;
    /// Whether the Claude panes a person opens start with Remote Control —
    /// asked for a wake that starts fresh, which is a person's tab.
    fn claude_remote_control(&self) -> zerocode_core::remote_control::ClaudeRemoteControl;
    /// Build `command`'s launch in `term` for the conversation `session_id`:
    /// its environment, its trust mark and its team — the seat a sleeper's
    /// witness is written into. Nothing starts.
    fn prepare(
        &self,
        term: TermId,
        command: ResumeCommand,
        session_id: &str,
    ) -> Result<Self::Launch, String>;
    /// Take back a prepared launch's seat: it will never start.
    fn abandon(&self, term: TermId);
    /// Start the prepared launch. Answers the conversation the running
    /// process says it opened, when it says so at start, and its channel.
    fn start(
        &self,
        term: TermId,
        launch: Self::Launch,
        rows: u16,
        cols: u16,
    ) -> Result<(Option<String>, Self::Channel), String>;
    /// This pane IS `session`: recorded now, not at the agent's first report.
    fn record(&self, term: TermId, session: zerocode_core::ProviderSession);
    /// Join the channel `start` answered.
    fn attach(&self, term: TermId, channel: Self::Channel);
    /// The launch the pane at `term` holds.
    fn launch_of(&self, term: TermId) -> Option<u64>;
    /// Type a wake's words at the pane's composer while it mounts. Answers
    /// the delivery's own answer, when there is one to wait for.
    fn type_words(
        &self,
        term: TermId,
        agent: &str,
        words: &str,
    ) -> Option<std::sync::mpsc::Receiver<DeliveryOutcome>>;
    /// Watch a marked wake's receipt.
    fn arm(
        &self,
        term: TermId,
        pending: restart_nudge_runtime::PendingNudge,
        delivery: Option<std::sync::mpsc::Receiver<DeliveryOutcome>>,
    );
    /// One line in the window's log.
    fn note(&self, line: &str);
    /// Wake the pump: a pane just changed.
    fn stir(&self);
    /// A person's conversation is back in `term`: let the ledger seat it in
    /// the run it coordinated, so mail for that run reaches the new pane
    /// without anyone typing a command (t-20088). A worker's seat is written
    /// before its pane runs ([`crate::orchestration::pane_resumed`]) and a
    /// conversation that holds no run's seat finds nothing to take.
    fn seat_run(&self, term: TermId);
    /// Whether the program a switch's close left behind has left since
    /// (t-7538) — the window's own look at a process group the ledger holds
    /// a conversation for.
    fn exit_seen(&self, witness: &crate::agent_teams::ExitWitness) -> bool;
    /// End the last window's leftover holding `session`, when the window can
    /// prove it is one (t-76434, [`crate::pane_leftovers::free_conversation`]),
    /// before anything of this wake starts a process that would meet its
    /// writer lease.
    fn free_leftover(&self, agent: &str, session: &str);
}

/// Wake one conversation into `term` — the resume road every door takes
/// (t-3058, t-4398, t-7812), over the window the pane opens in.
///
/// A sleeper's conversation is seated before anything of its pane runs: the
/// ledger's witness (`pane_resumed`) is asked once the launch is built and
/// its seat exists, and a seat the ledger does not write starts nothing — no
/// CLI, no words, no `opened`, and a line that says why (t-7812 R1). The
/// pane that came back on 2026-09-25 with no seat was a conversation whose
/// `worker_done` the ledger could not hear; a pane started first and bound
/// after could also type before the seat existed. A spawn that then fails
/// puts the sleeper back to sleep for the next road to bring back.
pub(crate) fn wake_conversation<W: WakeWindow>(
    window: &W,
    term: TermId,
    agent: &str,
    session: zerocode_core::ProviderSession,
    rows: u16,
    cols: u16,
) -> Result<ConversationWake, String> {
    // One conversation, one process (`conversation_wake`). Asked before
    // anything of this wake happens — the rollout read, the nudge's git
    // status, the keychain write, the trust mark, the spawn — so a door that
    // finds the conversation already held, or already waking, costs none of
    // them and starts no second process on its transcript. The claim lives
    // until this function returns: past the spawn that failed, and past the
    // pane `pane_sessions` answers for from then on.
    //
    // A wire holds a conversation too (152): its page is where the
    // conversation is, and a pane woken on it — a sleeping tab put on the
    // stage, a first visit — would be a second process on its transcript.
    // Nothing of this wake happens; the door stands its pane as a plain shell.
    if let Some(wire) = window.wire_holding(agent, &session) {
        return Ok(ConversationWake::on_wire(wire));
    }
    let _claim =
        match conversation_wake::claim_among(agent, &session, term, |held| window.standing(held)) {
            Ok(claim) => claim,
            Err(holder) => return Ok(ConversationWake::standing(holder)),
        };
    // The road the door came by and the ledger's word on the conversation
    // (t-57717): every line this wake writes ends with both, so the log says
    // why a conversation came back and whose it was — the 2026-10-15/16
    // lines that brought three finished workers back said neither.
    let road = window.road();
    let row = crate::orchestration::worker_of_conversation(agent, &session);
    let origin = restart_nudge_runtime::origin(road.word(), &row);
    let note = |line: String| window.note(&restart_nudge_runtime::with_origin(line, &origin));
    // A conversation whose last program an account switch closed and nobody
    // has seen leave is not opened again by any door (t-7538, astra R3):
    // not as the worker's witness, and not as a person's tab either — a
    // second process on one transcript is the same fault from every door.
    // The window's look lifts the hold once the program is gone, and this
    // wake goes on as any other. A ledger this window cannot read is not a
    // ledger that holds nothing (astra R3-1): nothing opens until it reads.
    match crate::orchestration::held_by_an_unseen_exit(agent, &session.id, &|seen| {
        window.exit_seen(seen)
    }) {
        Ok(None) => {}
        Ok(Some(worker)) => {
            note(restart_nudge_runtime::held_line(term, agent, &worker));
            return Err(format!(
                "워커 {worker}의 옛 판 프로그램이 아직 떠나지 않아 그 대화를 열지 않았습니다 — \
                 떠난 뒤 다시 열 수 있습니다"
            ));
        }
        Err(why) => {
            note(restart_nudge_runtime::unread_hold_line(term, agent, &why));
            return Err(format!(
                "원장을 읽지 못해 이 대화를 붙든 옛 프로그램이 없는지 확인할 수 없어 열지 \
                 않았습니다 — 원장을 다시 읽을 수 있게 되면 다시 열 수 있습니다 ({why})"
            ));
        }
    }
    // The last window's own zo, left turning without a terminal when it went
    // (t-76434): on 2026-10-26 three of them held their conversations' writer
    // leases, and both zo resumes died at them. One proven to be that window's
    // leftover holding this conversation is ended first; one that is not is
    // left alone, and the resume refuses in zo's words as before.
    window.free_leftover(agent, &session.id);
    let launch_override = window.launch_override(agent)?;
    // The words the wake carries are decided here, before the argv is built
    // (t-3058): whether a sleeper in the ledger is this very conversation
    // — the seat sentence rides only then — and where the checkout stands
    // by git's word. The seat itself is written below, before the pane runs.
    let root = window.root();
    let root_words = root.to_string_lossy().into_owned();
    let reseating = crate::orchestration::sleeper_awaiting(&root_words, agent, &session.id);
    // A finished worker's conversation does not come back on a road that read
    // it off the window's stored record of a workspace (t-57717): nobody
    // chose it there, and nobody is coming back to it — on 2026-10-15 and 16
    // three came back that way as agent panes nobody had called, each on the
    // first visit to its checkout after a restart. Nothing starts; the door
    // stands a plain shell in its place and keeps no line of it. A person's
    // explicit reopen still opens it; a sidebar inspection reads the
    // finished work without restarting it. A ledger that did not
    // answer stops nobody's conversation here.
    if reseating.is_none()
        && road.reads_a_stored_record()
        && let Ok(Some(held)) = &row
        && held.finished
    {
        note(restart_nudge_runtime::declined_line(
            term,
            agent,
            &session.id,
        ));
        return Ok(ConversationWake::finished(term, held.worker.clone()));
    }
    // A sleeper's conversation that cannot come back — its file is not on
    // disk, its agent has no resume for it — is not started as something it
    // is not: the ledger hears the loss once, and nothing starts (t-7812).
    // The door's record names the conversation; where it does not know the
    // file, the ledger's record of the same conversation does.
    if let Some(worker) = reseating.as_deref()
        && let Some(why) = crate::orchestration::sleeper_unresumable(
            agent,
            Some(&zerocode_core::ProviderSession {
                transcript_path: session.transcript_path.clone().or_else(|| {
                    crate::orchestration::sleeper_record(worker)
                        .and_then(|recorded| recorded.transcript_path)
                }),
                ..session.clone()
            }),
        )
    {
        crate::orchestration::sleeper_cannot_come_back(worker, why);
        return Err(format!(
            "잠든 워커 {worker}의 대화는 돌아올 수 없습니다 — {why}"
        ));
    }
    // A conversation that was never written down has nothing to re-enter
    // (`conversation_never_written`): the pane gets what the launch button
    // starts, and none of the resume's nudge, record, seat or receipt. A
    // ledger sleeper waiting on this id keeps the resume road; its seat is
    // the ledger's to settle.
    let fresh = reseating.is_none()
        && zerocode_core::AgentKind::from_slug(agent).is_some_and(|kind| {
            zerocode_core::conversation_never_written(kind, &session, transcript_absent)
        });
    // Whether this wake is told to go on (t-7812 E): only a sleeper's, by the
    // one policy the ledger's reseat keeps too — the turn the goodbye read as
    // under way, or the commands it cut under the pane (t-6428 ⑤). A
    // person's conversation comes back as it stood, whatever its tab's mark
    // said, unless the goodbye itself read its turn as cut (t-11537 C,
    // below); and a wake with no goodbye to read (a crash) is told nothing
    // rather than guessed at. Read here and spent only once the words reach
    // the pane (t-7812 R2): a wake that starts nothing leaves them owed.
    let data_root = window.data_root();
    let nudge = reseating.as_deref().and_then(|worker| {
        restart_nudge_runtime::worker_nudge(&data_root, worker, Some(root.as_path()))
    });
    // A coordinator's conversation is a person's tab, and still owed a word
    // when its run was working as the window went (t-11537): no pane types
    // to it unasked, no worker's check wakes it, and the timers it had set
    // in its own session died with the process — a run whose coordinator
    // came back silent waited on the person to say anything at all. The
    // goodbye wrote the coordinator's pane down under its run; the ledger
    // says what the run holds now. The words ride the worker's road below,
    // owed and spent the same way.
    let coordinating = (reseating.is_none() && !fresh)
        .then(|| crate::orchestration::coordinator_awaiting(&data_root, agent, &session, &root))
        .flatten();
    let nudge = nudge.or_else(|| {
        coordinating
            .as_ref()
            .and_then(restart_nudge_runtime::coordinator_nudge)
    });
    // Any other conversation is a person's own tab: told to go on only when
    // the goodbye read its turn as under way — the restart cut it, the person
    // did not (t-11537 C, 2026-09-28 06:33: a zo tab sat mid-plan until they
    // typed 「계속」). Filed under the conversation's digest, and owed and
    // spent on the same road.
    let tab = (reseating.is_none() && coordinating.is_none() && !fresh)
        .then(|| crate::orchestration::restart_census::tab_key(agent, &session));
    let nudge = nudge.or_else(|| {
        tab.as_deref()
            .and_then(|key| restart_nudge_runtime::tab_nudge(&data_root, key, Some(root.as_path())))
    });
    // Whose pane this is (t-46882): the ledger's — a sleeper no person took,
    // or the conversation a run's seat names — or the person's own.
    let owned_by_the_ledger = match reseating.as_deref() {
        Some(worker) => !crate::orchestration::worker_taken_over_now(worker),
        None => !fresh && crate::orchestration::coordinates_a_run(agent, &session),
    };
    // A run's coordinator comes back on the release that stands today for
    // the one its conversation last ran (t-46882): a resume that names no
    // `--model` runs the selection its session saved, and on 2026-10-11 that
    // was `claude-fable-5` beside the catalog's `claude-fable-5-1`. A person's
    // own tab runs what it runs.
    let moved = (owned_by_the_ledger && reseating.is_none())
        .then(|| moved_release(agent, &session))
        .flatten();
    // And a sleeper's conversation comes back as the launch the ledger would
    // have cut (t-7812 B): its model, its effort, its peer name. The pane the
    // 2026-09-25 restart reopened without them was a default-model CLI that
    // nobody had summoned. Its row's release is moved by the same lookup,
    // in the ledger's own words (`kept_worker_tuning`, t-46882).
    let (tuning, named) = match (reseating.as_deref(), &moved) {
        (Some(worker), _) => (
            crate::orchestration::sleeper_launch_tuning(worker)?,
            crate::orchestration::sleeper_launch_model(worker),
        ),
        (None, Some(moved)) => (moved.words.clone(), Some(moved.to.clone())),
        (None, None) => (Vec::new(), None),
    };
    // The tool limits the conversation's launch put on it, given back
    // (t-112277): a pane opened on a short list or barred from starting
    // other agents comes back so. A record that cannot be given back refuses
    // the wake with the person's sentence — the pane's notice says why and
    // how to reopen by hand — never a resume on every tool.
    let limits = if fresh {
        Vec::new()
    } else {
        crate::conversation_limits::resume_words(&data_root, agent, &session)?
    };
    let command = if fresh {
        // Nobody's sleeper (`fresh` is never a worker's): a person's tab
        // coming back as the launch button starts it, phone link included.
        let mut command = fresh_command(agent, launch_override.as_ref())?;
        let words = zerocode_core::remote_control::launch_words(
            window.claude_remote_control(),
            agent,
            command.argv.get(1..).unwrap_or_default(),
            &root,
        );
        command.argv.splice(1..1, words);
        command
    } else {
        resume_command(
            agent,
            &session,
            nudge.as_deref(),
            &tuning,
            &limits,
            launch_override.as_ref(),
        )?
    };
    let kind = command.kind;
    let launch = window.prepare(term, command, &session.id)?;
    // The witness (t-3058): this pane, this checkout, this agent, this
    // session — written before the pane's process exists (t-7812 R1), so
    // nothing in it can type or report before its seat is durable. A seat
    // the ledger will not write is not a person's tab either: the pane is
    // not started at all.
    if let Some(worker) = reseating.as_deref() {
        let seated = crate::orchestration::pane_resumed(
            term,
            &root_words,
            kind.slug(),
            &session.id,
            now_epoch_ms(),
        );
        let why = match &seated {
            Ok(Some(held)) if held == worker => None,
            Ok(Some(held)) => Some(format!("the witness seated {held}, not {worker}")),
            Ok(None) => Some("the ledger seated nobody in this pane".to_string()),
            Err(why) => Some(why.clone()),
        };
        if let Some(why) = why {
            drop(launch);
            window.abandon(term);
            if let Ok(Some(held)) = &seated {
                crate::orchestration::resumed_pane_never_started(held);
            }
            note(restart_nudge_runtime::unseated_line(
                term,
                kind.slug(),
                worker,
                &why,
            ));
            return Err(format!(
                "잠든 워커 {worker}의 대화라 원장 자리가 먼저 서야 하는데 서지 않아 열지 \
                 않았습니다 — {why}"
            ));
        }
    }
    let (reported, channel) = match window.start(term, launch, rows, cols) {
        Ok(started) => started,
        Err(error) => {
            // Nothing started: the sleeper goes back to sleep, its words
            // still owed, for the next road to bring it back (t-7812 R2).
            if let Some(worker) = reseating.as_deref() {
                crate::orchestration::resumed_pane_never_started(worker);
            }
            return Err(error);
        }
    };
    note(restart_nudge_runtime::placed_line(
        term,
        kind.slug(),
        &session.id,
        &root,
    ));
    if let Some(moved) = &moved {
        note(moved.line(term, kind.slug()));
    }
    if fresh {
        // Not that conversation: the fresh agent's own SessionStart names
        // the one this pane now holds.
        note(restart_nudge_runtime::fresh_line(
            term,
            kind.slug(),
            &session.id,
        ));
        window.stir();
        return Ok(ConversationWake::opened(term));
    }
    // The session is recorded straight away rather than waited for: this
    // pane IS that conversation by construction, and the agent's first
    // event may be minutes away. The running process is the authority when
    // it answers at start — zo's `session.info` — which keeps aliases and
    // fallbacks honest instead of filing a channel under an id it did not
    // open.
    let session = match reported {
        Some(id) => zerocode_core::ProviderSession {
            key: zerocode_core::SessionKey::SessionId,
            id,
            transcript_path: session.transcript_path,
        },
        None => session,
    };
    let resumed_session_id = session.id.clone();
    let written_at = session.transcript_path.clone();
    window.record(term, session);
    // A ledger pane — a sleeper no person took, or a run's coordinator — is
    // read at its first rest for the release it came back on (t-46882); a
    // person's own tab runs whatever they run.
    if owned_by_the_ledger {
        crate::orchestration::superseded::came_back(
            term,
            kind.slug(),
            written_at.as_deref(),
            now_epoch_ms(),
        );
    }
    // Whose word in the goodbye's note this wake speaks for: the sleeper's,
    // the coordinator's run's, or the person's tab's.
    let reseated = reseating.is_some();
    let owed = reseating
        .or_else(|| coordinating.map(|standing| standing.address))
        .or(tab);
    match (owed, nudge) {
        (Some(worker), Some(words)) => {
            let road = agent_spec(kind.slug())
                .map_or(zerocode_core::NudgeRoad::Composer, |spec| spec.resume_nudge);
            let (pending, delivery) = restart_nudge_runtime::place_words(
                |said| window.type_words(term, kind.slug(), said),
                restart_nudge_runtime::Words {
                    agent: kind.slug(),
                    session_id: &resumed_session_id,
                    road,
                    text: words,
                    launch: window.launch_of(term),
                    hand: crate::human_input::line_of(term).1,
                    owed: restart_nudge_runtime::Owed {
                        root: data_root,
                        worker,
                    },
                    origin: origin.clone(),
                },
            );
            window.arm(term, pending, delivery);
        }
        (owed, _) => {
            // Nothing to say: a pane the goodbye saw at rest is at that rest
            // again, and its mail can be pointed at (t-11548).
            if let Some(key) = owed {
                crate::orchestration::resumed_at_rest(&data_root, term, &key);
            }
            note(restart_nudge_runtime::log_line(
                term,
                kind.slug(),
                &resumed_session_id,
                None,
                None,
            ));
        }
    }
    window.attach(term, channel);
    if !reseated {
        window.seat_run(term);
    }
    window.stir();
    Ok(ConversationWake::opened(term).naming(named))
}

/// A resumed conversation moved off the release it last ran (t-46882): the
/// one its own record names, the one that stands for it today, and the
/// launch words that name that one.
struct MovedRelease {
    from: String,
    to: String,
    words: Vec<String>,
}

impl MovedRelease {
    /// The window's log line for it.
    fn line(&self, term: TermId, agent: &str) -> String {
        format!(
            "term {term} resumed {agent} on {}: its conversation last ran {}, which the catalog \
             superseded",
            self.to, self.from
        )
    }
}

/// The release a resumed conversation's own transcript says it last ran,
/// when the catalog has superseded it and names the one standing for it
/// today (`orchestration::current_release`) — read the way the account
/// switch reads a pane's model (`account_switch::pane_tuning`). `None` for a
/// conversation whose transcript the window cannot read, one on a current
/// release, and an agent whose CLI takes no measured `--model`.
fn moved_release(agent: &str, session: &zerocode_core::ProviderSession) -> Option<MovedRelease> {
    let path = session.transcript_path.as_deref()?;
    let lines = zerocode_core::transcript::tail_lines(Path::new(path))?;
    let from = zerocode_core::transcript::model_in(&lines.join("\n"))?;
    let to = crate::orchestration::current_release(agent, &from)?;
    let words = zerocode_core::orchestration::model_words(agent, &to).ok()?;
    Some(MovedRelease { from, to, words })
}

/// The product's wake window: this window's app and state, and the screen a
/// restored leaf had when the window closed.
pub(crate) struct ResumeDoor<'a> {
    app: &'a AppHandle,
    state: &'a AppState,
    restore: Option<super::settings::StoredScreen>,
    /// The folder the pane opens in ([`wake_root`]).
    root: PathBuf,
    /// The road the door named (t-57717).
    road: WakeRoad,
    /// Existing team environment carried forward on a live in-place relaunch.
    preserved_team_env: Option<Vec<(String, String)>>,
    /// When this wake was asked for: the log says how long its pane took.
    asked: std::time::Instant,
}

impl<'a> ResumeDoor<'a> {
    pub(crate) fn for_live_relaunch(
        app: &'a AppHandle,
        state: &'a AppState,
        root: PathBuf,
        preserved_team_env: Vec<(String, String)>,
    ) -> Self {
        Self {
            app,
            state,
            restore: None,
            root,
            road: WakeRoad::Unnamed,
            preserved_team_env: Some(preserved_team_env),
            asked: std::time::Instant::now(),
        }
    }
}

/// One resume's launch, built and seated and not yet started: the program,
/// its arguments and environment, the team it opened, and the Codex mirror
/// lease that must live across the spawn.
pub(crate) struct ResumeLaunch {
    kind: zerocode_core::AgentKind,
    caps: zerocode_core::capabilities::AgentCapabilities,
    program: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    team_env: Vec<(String, String)>,
    launch_token: String,
    root: PathBuf,
    session_id: String,
    _auth_launch_lock: Option<zerocode_hookd::codex_runtime_auth::LaunchLock>,
    /// This pane's line in the folder book (t-68069), taken back with the
    /// launch unless it starts.
    opening: crate::conversation_wake::OpeningPane<'static>,
}

impl ResumeLaunch {
    /// Keep an existing pane's `PANE_LAUNCHES` entry when a live relaunch aborts
    /// before removing the running terminal.
    pub(crate) fn keep_existing_open(self) {
        self.opening.opened();
    }
}

/// A started zo pane's private channel, published once the pane is recorded.
pub(crate) type ZoChannel = Option<(
    String,
    Option<String>,
    String,
    crate::zo_integration_runtime::LaunchObservation,
)>;

impl WakeWindow for ResumeDoor<'_> {
    type Launch = ResumeLaunch;
    type Channel = ZoChannel;

    fn root(&self) -> PathBuf {
        self.root.clone()
    }

    fn road(&self) -> WakeRoad {
        self.road
    }

    fn data_root(&self) -> PathBuf {
        self.state.local_data_root().to_path_buf()
    }

    fn standing(&self, wanted: &zerocode_core::ConversationKey) -> Option<TermId> {
        if self.road.puts_a_pane_back() {
            conversation_wake::pane_put_back(self.state, wanted)
        } else {
            conversation_wake::holding_pane(self.state, wanted)
        }
    }

    fn wire_holding(
        &self,
        agent: &str,
        session: &zerocode_core::ProviderSession,
    ) -> Option<crate::wire_runtime::WireId> {
        self.state
            .shell_runtime()
            .wires
            .holding(agent, session, None)
    }

    fn launch_override(
        &self,
        agent: &str,
    ) -> Result<Option<zerocode_core::LaunchOverride>, String> {
        stored_launch_override(self.state.settings(), agent)
    }

    fn claude_remote_control(&self) -> zerocode_core::remote_control::ClaudeRemoteControl {
        remembered_settings(self.state.settings())
            .document
            .claude_remote_control
    }

    fn prepare(
        &self,
        term: TermId,
        command: ResumeCommand,
        session_id: &str,
    ) -> Result<ResumeLaunch, String> {
        if crate::live_account_switch::still_held(session_id) {
            return Err(
                "이 대화를 쓰던 옛 프로그램이 아직 끝나지 않아 열지 않았습니다 — 끝난 뒤 다시 열 수 있습니다"
                    .to_string(),
            );
        }
        let state = self.state;
        let ResumeCommand {
            kind,
            mut argv,
            plan,
            env: born,
        } = command;
        let agent = kind.slug();
        let root = self.root();
        // The row's answers for the two decisions below that used to be
        // spelled by name: which trust menu to pre-answer, and how the pane
        // is opened.
        let caps = agent_spec(agent)
            .ok_or_else(|| format!("{agent}은(는) 이 창이 모르는 에이전트입니다"))?
            .capabilities();
        // A resumed claude is the same claude the launch button starts — Orca
        // builds its team plan for every direct claude command it spawns
        // (`buildClaudeAgentTeamsLaunchPlan` gates on `isDirectClaudeCommand`
        // alone). A window restart resumes its leaders, and a leader that
        // split panes yesterday and backgrounds its teammates the morning
        // after reads as broken ("소넷은 왜 안보이는거지"), not as off.
        let teams_mode = load_settings_for_boot(state.settings())
            .document
            .agent_teams_mode;
        let mode_args = zerocode_core::agent_teams::teammate_mode_args(&argv, teams_mode);
        if !mode_args.is_empty() {
            argv.splice(1..1, mode_args);
        }
        let (program, args) = argv
            .split_first()
            .map(|(program, args)| (program.clone(), args.to_vec()))
            .ok_or("실행할 명령이 없습니다")?;
        let launch_token = new_launch_token(term);
        // A resumed agent reports exactly like a launched one: same pane key,
        // same nonce. Without them the conversation would come back on screen
        // and go silent, which reads as a resume that did not work. The
        // plan's own env rides too, and FIRST, for the launch road's reason:
        // the account is the more specific answer and must be able to
        // override it.
        let mut env = plan.env.clone();
        env.extend(hooks::pty_env(
            &hooks::pane_key_of(term),
            Some(&launch_token),
            &root,
            pty_path_in(&env),
        ));
        env.extend(account_env_for(state.config_root(), agent)?);
        let (agent_env, _auth_launch_lock) =
            hooks::agent_launch_env_with_lock(state.config_root(), state.local_data_root(), agent);
        env.extend(agent_env);
        // Where the conversation was born outranks the account and the
        // launch both: it is the only home it can be found in (t-94962).
        env.extend(born);
        let team_env = match self.preserved_team_env.as_deref() {
            Some(existing) => existing.to_vec(),
            None => agent_teams::open_team(
                state.local_data_root(),
                term,
                teams_mode,
                &pty_path_of(&env),
                &program,
            ),
        };
        env.extend(team_env.iter().cloned());
        // The same pre-mark the launch road makes, for the same menu: a
        // resumed agent in a workspace it has never trusted asks the same
        // question, and the resume's own paste would answer it (P0-8).
        if let Some(preset) = caps.trust_menu()
            && let Err(error) = agent_trust_presets::mark_workspace_trusted(preset, &root, &env)
        {
            eprintln!(
                "zerocode-shell: the {} trust preset was not written: {error}",
                kind.slug()
            );
        }
        let opening =
            crate::conversation_wake::PANE_LAUNCHES.opening(term, Some(kind.slug()), &root);
        Ok(ResumeLaunch {
            kind,
            caps,
            program,
            args,
            env,
            team_env,
            launch_token,
            root,
            session_id: session_id.to_string(),
            _auth_launch_lock,
            opening,
        })
    }

    fn abandon(&self, term: TermId) {
        agent_teams::forget_term(term);
    }

    fn start(
        &self,
        term: TermId,
        launch: ResumeLaunch,
        rows: u16,
        cols: u16,
    ) -> Result<(Option<String>, ZoChannel), String> {
        let state = self.state;
        let ResumeLaunch {
            kind,
            caps,
            program,
            args,
            env,
            team_env,
            launch_token,
            root,
            session_id,
            _auth_launch_lock,
            opening,
        } = launch;
        // Zo resumes through the same pane-owned channel as a fresh IDE pane.
        // Replaying `zo --resume ID` in a generic PTY restores the
        // conversation but omits --events-bind and never republishes the
        // private address, which is exactly the channel-less restart this
        // road exists to prevent.
        let starting = std::time::Instant::now();
        let spawned = if caps.spawn == SpawnRoad::SocketPane {
            let addr_file = std::env::temp_dir().join(format!(
                "zerocode-events-term-{term}-{}.addr",
                LaneId::random()
            ));
            state
                .supervisor()
                .ok_or_else(|| "`zo`가 PATH에 없습니다".to_string())
                .and_then(|supervisor| {
                    crate::cmd::project::open_zo_pane_process(
                        supervisor,
                        &root,
                        Some(&session_id),
                        &addr_file,
                        &env,
                        &args,
                        rows,
                        cols,
                    )
                })
                .map(|opened| {
                    let crate::cmd::project::OpenedZoPane {
                        pty,
                        addr,
                        session_id,
                        token,
                        observation,
                    } = opened;
                    (pty, Some((addr, token, session_id, observation)))
                })
        } else {
            PtyLane::spawn(&program, &args, Some(&root), &env, rows, cols)
                .map(|pty| (pty.into(), None))
                .map_err(|error| error.to_string())
        };
        let (mut pty, zo_channel) = spawned.map_err(|error| {
            agent_teams::forget_term(term);
            note_window_event(
                state.local_data_root(),
                &format!("term {term} refused {program}: {error}"),
            );
            error
        })?;
        opening.opened();
        // Where a restart's wakes spend their time (t-221555).
        note_window_event(
            state.local_data_root(),
            &format!(
                "term {term} {}: standing {} ms after its wake was asked, {} ms of it its \
                 program's start",
                kind.slug(),
                self.asked.elapsed().as_millis(),
                starting.elapsed().as_millis(),
            ),
        );
        if let Some(screen) = &self.restore {
            super::settings::replay_stored_screen(state.config_root(), screen, pty.terminal_mut());
        }
        // The one process of this pane a way out may end (t-76504).
        crate::pane_leftovers::launched(term, zerocode_lane::PtyTransport::pid(&pty), kind.slug());
        state.hold_terminal(term, pty);
        if !team_env.is_empty() {
            state.team_envs().insert(term, env.clone());
        }
        state.agent_terms().insert(term, kind.slug());
        note_pane_account(state, term, &env);
        state.launch_tokens().insert(term, launch_token);
        let reported = zo_channel
            .as_ref()
            .map(|(_, _, session_id, _)| session_id.clone());
        Ok((reported, zo_channel))
    }

    fn record(&self, term: TermId, session: zerocode_core::ProviderSession) {
        conversation_wake::PANE_LAUNCHES.opened_on(term, &session);
        self.state.pane_sessions().insert(term, session);
    }

    fn free_leftover(&self, agent: &str, session: &str) {
        let root = self.state.local_data_root();
        crate::pane_leftovers::free_conversation(root, agent, session, &|line| {
            note_window_event(root, line);
        });
    }

    fn attach(&self, term: TermId, channel: ZoChannel) {
        if let Some((addr, token, session_id, observation)) = channel {
            crate::cmd::project::attach_zo_pane_channel(
                self.app,
                self.state,
                ZoChannelOwner::Term(term),
                addr,
                token,
                session_id,
                Some(observation),
            );
        }
    }

    fn launch_of(&self, term: TermId) -> Option<u64> {
        crate::cmd::terminal::launch_of(self.state, term)
    }

    fn type_words(
        &self,
        term: TermId,
        agent: &str,
        words: &str,
    ) -> Option<std::sync::mpsc::Receiver<DeliveryOutcome>> {
        restart_nudge_runtime::deliver_composer(self.state, term, agent, words)
    }

    fn arm(
        &self,
        term: TermId,
        pending: restart_nudge_runtime::PendingNudge,
        delivery: Option<std::sync::mpsc::Receiver<DeliveryOutcome>>,
    ) {
        restart_nudge_runtime::arm_in_window(self.app, term, pending, delivery);
    }

    fn note(&self, line: &str) {
        note_window_event(self.state.local_data_root(), line);
    }

    fn stir(&self) {
        self.state.cadence().wake();
    }

    fn seat_run(&self, term: TermId) {
        crate::agent_tools_runtime::schedule_orchestration_restore(self.app, term);
    }

    fn exit_seen(&self, witness: &crate::agent_teams::ExitWitness) -> bool {
        crate::cmd::program_left(witness)
    }
}

/// One agent's real mark, as a `data:` URL the window can draw.
///
/// Rides the blocking pool: the first ask for a domain talks to the network,
/// and a list of agents paints its letters immediately and swaps each mark in
/// as it lands. See `icon.rs` for why the fetch is not in the webview.
#[tauri::command]
pub(crate) async fn agent_icon(
    state: State<'_, AppState>,
    domain: String,
) -> Result<Option<String>, String> {
    if let Some(uri) = state.icon_cache().get(&domain) {
        return Ok(Some(uri));
    }
    let cache = state.cache_root().to_path_buf();
    let icon_cache = Arc::clone(state.icon_cache());
    tauri::async_runtime::spawn_blocking(move || {
        icon_cache.get_or_load(&domain, |clean| icon::agent_icon(&cache, clean))
    })
    .await
    .map_err(|error| error.to_string())
}

/// Mint the file Orca's "New Markdown" mints: `untitled.md` in the checkout
/// root, counting past taken names (store-BgJxB0hr.js:40487 — baseName
/// "untitled", 100 attempts, created EMPTY on disk and opened as an ordinary
/// file). `create_new` is the claim, so two windows racing the same name
/// cannot both win it; the minted path is remembered so the untouched-close
/// road below may take back exactly what this road handed out.
#[tauri::command(async)]
pub(crate) fn create_untitled_markdown(state: State<'_, AppState>) -> Result<String, String> {
    let root = state.active_root();
    for attempt in 1..=100 {
        let path = root.join(zerocode_core::project::untitled_markdown_name(attempt));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(_) => {
                let said = path.to_string_lossy().into_owned();
                state.untitled_markdowns().insert(said.clone());
                return Ok(said);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("빈 이름이 남아 있지 않습니다".to_string())
}

/// An explicit save is a claim of ownership: the person said KEEP, even if
/// what they kept is empty — so the mint is released and the delete road
/// below can never touch this path again (gpt-sol review, finding 1: an
/// empty file somebody ⌘S'd must not be reclaimed by its close).
#[tauri::command]
pub(crate) fn release_untitled_markdown(state: State<'_, AppState>, path: String) {
    let _crumb = crate::crumbs::Command::enter("release_untitled_markdown");
    state.untitled_markdowns().remove(&path);
}

/// Take back an untitled markdown that was closed untouched — Orca's
/// `deleteUntouchedOnClose` (store-BgJxB0hr.js:40965): a file nobody typed
/// into was never wanted, and trying the door must cost no litter. Two
/// server-side guards, because a loopback webview's word alone must not
/// delete files: the path has to be one THIS window minted, and the file has
/// to still be empty — a byte in it means somebody meant it after all.
///
/// The emptiness check and the delete cannot be one syscall, so the gap
/// between them is closed with a RENAME (gpt-sol review, finding 2): the
/// claim is atomic, a file that turns out to hold bytes is renamed straight
/// back, and only a still-empty hostage is removed. The mint is consumed on
/// the paths that settle the question and KEPT on an I/O failure, so a
/// transient error does not orphan the file forever.
///
/// Answers whether the file was actually removed — `false` means it held
/// bytes and stays — because the window's reopen stack is decided by it.
#[tauri::command(async)]
pub(crate) fn delete_untitled_markdown(
    state: State<'_, AppState>,
    path: String,
) -> Result<bool, String> {
    if !state.untitled_markdowns().contains(&path) {
        return Err("이 창이 만든 무제 파일이 아닙니다".to_string());
    }
    let answer = reclaim_untitled_file(&path)?;
    // Consumed only once the question is SETTLED — removed, or kept because
    // it held bytes. An I/O failure leaves the mint standing so the close
    // can try again instead of orphaning the file forever.
    state.untitled_markdowns().remove(&path);
    Ok(answer)
}

/// A pasted image larger than this is refused rather than seated: the file
/// would only be read back by an agent whose own image limit is far lower.
const MAX_PASTED_IMAGE_BYTES: usize = 32 * 1024 * 1024;

/// Seat image bytes as a temp file and answer its path — the one writer
/// behind a pasted picture (the clipboard's, read on the command's own thread:
/// the window's `paste` event no longer carries bytes, t-19409). 파일명에 공백이
/// 없어 따옴표도 필요 없고, 터미널에 붙는 것은 그 경로(글자)뿐이며 실행되는
/// 것은 없다(Orca의 "Image in clipboard · ctrl+v to paste" 계약).
fn seat_pasted_image(raw: &[u8], ext: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("클립보드의 이미지가 비어 있습니다".to_string());
    }
    if raw.len() > MAX_PASTED_IMAGE_BYTES {
        return Err("이미지가 너무 큽니다 (32MB 초과)".to_string());
    }
    let dir = std::env::temp_dir().join("zerocode-paste");
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_millis();
    let path = dir.join(format!("paste-{at}.{ext}"));
    std::fs::write(&path, raw).map_err(|error| error.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}

/// The picture on the clipboard, seated the way a pasted one is
/// ([`seat_pasted_image`]), or `None` when the clipboard holds no picture.
///
/// Every paste road asks for its picture here — the window's `paste` event
/// never reads `clipboardData`, because WebKit serves that read on the UI
/// process's main thread and a slow pasteboard owner would stop the whole
/// window (t-19409). ⌘V with the focus on the body, which is where a click or
/// a drag in a pane leaves it, once asked for text alone: a screenshot pasted
/// there went nowhere ("복붙도 안돼", 2026-09-03). macOS hands over the PNG the
/// screenshot tool wrote, or a TIFF, JPEG or HEIC re-encoded as PNG by the same
/// bitmap rep the browser snapshot uses; elsewhere the clipboard plugin offers raw
/// pixels and this crate carries no encoder, so those platforms keep the
/// event road only.
#[tauri::command(async)]
pub(crate) fn save_clipboard_image(webview: tauri::Webview) -> Result<Option<String>, String> {
    from_the_main_webview(&webview)?;
    match clipboard_png()? {
        Some(png) => seat_pasted_image(&png, "png").map(Some),
        None => Ok(None),
    }
}

/// Whether the clipboard holds a picture right now — what the composer's
/// '+' menu enables its 이미지 붙여넣기 row by (t-2993 §2.1). Nothing is
/// written to answer: the same pasteboard types [`clipboard_png`] reads
/// are asked for by name, and the picture is seated only when the row is
/// chosen ([`save_clipboard_image`]). Elsewhere than macOS the clipboard road
/// has no picture (see [`clipboard_png`]), so the row stays closed there.
#[tauri::command(async)]
pub(crate) fn clipboard_has_image(webview: tauri::Webview) -> Result<bool, String> {
    from_the_main_webview(&webview)?;
    Ok(clipboard_holds_image())
}

#[cfg(target_os = "macos")]
fn clipboard_holds_image() -> bool {
    pasteboard_holds_image(&objc2_app_kit::NSPasteboard::generalPasteboard())
}

/// The clipboard's checks take the pasteboard as an argument so a test can
/// read a pasteboard of its own instead of the person's.
#[cfg(target_os = "macos")]
fn pasteboard_holds_image(pasteboard: &objc2_app_kit::NSPasteboard) -> bool {
    use objc2_app_kit::{NSPasteboardTypePNG, NSPasteboardTypeTIFF};
    use objc2_foundation::{NSArray, NSString};
    // SAFETY: the two type names are AppKit's own constants (extern statics,
    // read the way `png_from_pasteboard` reads them); the answer is a name
    // copied out, and nothing here outlives the call.
    let (jpeg, heic) = (NSString::from_str(JPEG_TYPE), NSString::from_str(HEIC_TYPE));
    let wanted = unsafe {
        NSArray::from_slice(&[NSPasteboardTypePNG, NSPasteboardTypeTIFF, &*jpeg, &*heic])
    };
    pasteboard.availableTypeFromArray(&wanted).is_some()
}

/// The two pictures a phone's Universal Clipboard sends that AppKit has no
/// named constant for (t-19409). Both decode through the same bitmap rep as a
/// TIFF does.
#[cfg(target_os = "macos")]
const JPEG_TYPE: &str = "public.jpeg";
#[cfg(target_os = "macos")]
const HEIC_TYPE: &str = "public.heic";

#[cfg(not(target_os = "macos"))]
fn clipboard_holds_image() -> bool {
    false
}

#[cfg(target_os = "macos")]
pub(crate) fn clipboard_png() -> Result<Option<Vec<u8>>, String> {
    png_from_pasteboard(&objc2_app_kit::NSPasteboard::generalPasteboard())
}

#[cfg(target_os = "macos")]
fn png_from_pasteboard(
    pasteboard: &objc2_app_kit::NSPasteboard,
) -> Result<Option<Vec<u8>>, String> {
    use objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRep, NSPasteboardTypePNG, NSPasteboardTypeTIFF,
    };
    use objc2_foundation::{NSDictionary, NSString};
    // SAFETY (below): the unsafe blocks read AppKit's own type-name constants
    // (extern statics) and call `representationUsingType_properties` with an
    // empty dictionary; `dataForType` itself is safe. The reads copy the bytes
    // out, and nothing here outlives the call.
    if let Some(png) = unsafe { pasteboard.dataForType(NSPasteboardTypePNG) } {
        return Ok(Some(png.to_vec()));
    }
    // A screenshot tool leaves a PNG; another app leaves a TIFF; a phone's
    // Universal Clipboard often leaves a JPEG or HEIC alone. The first one
    // present that decodes becomes the PNG the agents are handed; one that is
    // present and does not decode falls through to the next, and the error is
    // only for a pasteboard that held pictures and no decodable one.
    let (jpeg, heic) = (NSString::from_str(JPEG_TYPE), NSString::from_str(HEIC_TYPE));
    let mut undecodable = false;
    for kind in [unsafe { NSPasteboardTypeTIFF }, &*jpeg, &*heic] {
        let Some(data) = pasteboard.dataForType(kind) else {
            continue;
        };
        let png = NSBitmapImageRep::imageRepWithData(&data).and_then(|rep| unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
        });
        match png {
            Some(png) => return Ok(Some(png.to_vec())),
            None => undecodable = true,
        }
    }
    if undecodable {
        Err("PNG 인코딩에 실패했습니다".to_string())
    } else {
        Ok(None)
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn clipboard_png() -> Result<Option<Vec<u8>>, String> {
    Ok(None)
}

/// The clipboard's picture, read from a pasteboard of the test's own
/// (`pasteboardWithUniqueName`) — never the person's general pasteboard — in
/// every format a phone's Universal Clipboard or a screenshot tool may leave
/// there (t-19409): the window's `paste` event no longer hands the picture over
/// as WebKit's `image/*` file, so this reader is the only road for all of them.
#[cfg(all(test, target_os = "macos"))]
mod clipboard_picture_tests {
    use super::{pasteboard_holds_image, png_from_pasteboard};
    use objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardTypePNG,
        NSPasteboardTypeTIFF,
    };
    use objc2_foundation::{NSData, NSDictionary, NSString};

    /// A 1×1 PNG (70 bytes).
    const ONE_PIXEL_PNG: [u8; 70] = [
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0xfc,
        0xcf, 0xc0, 0x50, 0x0f, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xa9, 0x8c, 0x21, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    fn reencoded(kind: NSBitmapImageFileType) -> Vec<u8> {
        let rep = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&ONE_PIXEL_PNG))
            .expect("the fixture PNG decodes");
        unsafe { rep.representationUsingType_properties(kind, &NSDictionary::new()) }
            .expect("the fixture re-encodes")
            .to_vec()
    }

    /// `sips` writes the one format AppKit's bitmap rep cannot: HEIC.
    fn heic() -> Option<Vec<u8>> {
        let dir = std::env::temp_dir().join(format!("zerocode-heic-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok()?;
        let (from, to) = (dir.join("one.png"), dir.join("one.heic"));
        std::fs::write(&from, ONE_PIXEL_PNG).ok()?;
        let made = crate::proc::quiet_command("/usr/bin/sips")
            .args(["-s", "format", "heic"])
            .arg(&from)
            .arg("--out")
            .arg(&to)
            .output()
            .ok()?
            .status
            .success();
        let bytes = made.then(|| std::fs::read(&to).ok()).flatten();
        let _ = std::fs::remove_dir_all(&dir);
        bytes
    }

    fn png_for(kind: &str, bytes: &[u8]) -> Option<Vec<u8>> {
        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        pasteboard.clearContents();
        let ty = NSString::from_str(kind);
        assert!(pasteboard.setData_forType(Some(&NSData::with_bytes(bytes)), &ty));
        assert!(
            pasteboard_holds_image(&pasteboard),
            "a pasteboard holding {kind} says it has no picture"
        );
        png_from_pasteboard(&pasteboard).expect("the picture decodes")
    }

    #[test]
    fn a_picture_is_read_as_png_whatever_format_the_pasteboard_holds() {
        let (png, tiff, jpeg) = (
            ONE_PIXEL_PNG.to_vec(),
            reencoded(NSBitmapImageFileType::TIFF),
            reencoded(NSBitmapImageFileType::JPEG),
        );
        let mut cases = vec![
            (unsafe { NSPasteboardTypePNG }.to_string(), png),
            (unsafe { NSPasteboardTypeTIFF }.to_string(), tiff),
            ("public.jpeg".to_string(), jpeg),
        ];
        match heic() {
            Some(bytes) => cases.push(("public.heic".to_string(), bytes)),
            None => eprintln!("HEIC is not writable here (sips failed): that case is skipped"),
        }
        for (kind, bytes) in cases {
            let got = png_for(&kind, &bytes)
                .unwrap_or_else(|| panic!("a pasteboard holding only {kind} gave no picture"));
            assert_eq!(
                &got[..8],
                &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a],
                "{kind} did not come back as a PNG"
            );
        }
    }

    #[test]
    fn a_pasteboard_without_a_picture_gives_none() {
        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        pasteboard.clearContents();
        assert!(
            pasteboard.setString_forType(&NSString::from_str("words"), unsafe {
                objc2_app_kit::NSPasteboardTypeString
            },)
        );
        assert!(!pasteboard_holds_image(&pasteboard));
        assert_eq!(png_from_pasteboard(&pasteboard), Ok(None));
    }
}

/// The schedule's look beside a settings commit (t-67482, P2-1 of the review
/// t-69069). Every settings commit holds the settings repository's one lock
/// through its fsync — on 2026-10-21 05:32 a build saturating the disk
/// stretched one to 20 s (t-67102) — and the view asks every five seconds
/// while it is seen.
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// A window's builds are its checkout's repository's, and the records it
    /// already holds answer `unchanged` until one of them moves.
    #[test]
    fn board_builds_answer_unchanged_until_a_record_moves() {
        let checkout = tempfile::tempdir().expect("a checkout");
        std::fs::create_dir_all(checkout.path().join(".git")).expect("its git folder");
        let shared = zerocode_core::git_dir::shared_of(checkout.path()).expect("a repository");
        let mut run = zerocode_core::builds::Run {
            started_ms: 1,
            ..Default::default()
        };
        run.start_step("compile", 1);
        let record = zerocode_core::builds::begin(&shared, "app", &run).expect("a run");

        let first = builds_answer(checkout.path(), None, 0);
        let held = builds_answer(checkout.path(), Some(first.revision), 0);
        run.end_step("compile", 0, Some(3), 2);
        zerocode_core::builds::save(&record, &run).expect("the step ended");
        let moved = builds_answer(checkout.path(), Some(first.revision), 0);
        let elsewhere = tempfile::tempdir().expect("a folder of no repository");

        assert_eq!(
            first
                .builds
                .iter()
                .map(|build| build.id.as_str())
                .collect::<Vec<_>>(),
            ["app"]
        );
        assert!(held.unchanged && held.builds.is_empty());
        assert!(!moved.unchanged && moved.revision != first.revision);
        assert!(builds_answer(elsewhere.path(), None, 0).builds.is_empty());
    }

    /// A checkout with no order file is told what its root suggests, and the
    /// answer moves when the suggestion does; one with its own file is told
    /// how that file reads — the builds' order, or why it cannot run — and
    /// suggested nothing.
    #[test]
    fn board_builds_answer_says_the_order_file_and_suggests_only_without_one() {
        use zerocode_core::builds::OrderFile;
        let checkout = tempfile::tempdir().expect("a checkout");
        let root = checkout.path();
        std::fs::create_dir_all(root.join(".git")).expect("its git folder");
        std::fs::write(root.join("Cargo.toml"), "[package]\n").expect("a build tool");

        let bare = builds_answer(root, None, 0);
        assert_eq!(bare.file, OrderFile::None);
        assert_eq!(
            bare.suggest
                .iter()
                .map(|one| one.id.as_str())
                .collect::<Vec<_>>(),
            ["cargo"]
        );
        std::fs::write(root.join("go.mod"), "module x\n").expect("another build tool");
        let more = builds_answer(root, Some(bare.revision), 0);
        assert!(!more.unchanged, "a new build tool moves the answer");
        assert_eq!(more.suggest.len(), 2);

        let file = zerocode_core::build_presets::suggest(root);
        zerocode_core::build_file::write(root, &file, None).expect("the order file");
        let ordered = builds_answer(root, None, 0);
        assert_eq!((ordered.file, ordered.suggest.len()), (OrderFile::Read, 0));

        std::fs::write(root.join(".zo/build.toml"), "[[build]]\nid = \"cargo\"\n")
            .expect("a broken file");
        let broken = builds_answer(root, None, 0);
        assert!(
            matches!(&broken.file, OrderFile::Refused { reason } if reason.contains("no step to run")),
            "{:?}",
            broken.file
        );
        assert!(broken.suggest.is_empty());
    }

    /// What one look may take beside the commit: a look that waits on the
    /// lock waits as long as the commit holds it.
    const LOOK_BUDGET: Duration = Duration::from_millis(100);

    /// How long the stand-in commit holds the repository: three seconds tell
    /// a wait from none, as in t-67102's test.
    const HELD_FOR: Duration = Duration::from_secs(3);

    /// A look that holds no revision resolves the workspace folder afresh. It
    /// answers at once beside a commit holding the settings repository, and
    /// looks for the build line where the setting last saved puts it.
    #[test]
    fn a_look_answers_beside_a_held_settings_commit() {
        let directory = tempfile::tempdir().expect("settings sandbox");
        let repository = settings::SettingsRepository::new(directory.path());
        let checkout = tempfile::tempdir().expect("a repository");
        Host::for_workspace(checkout.path())
            .vcs()
            .text(checkout.path(), &["init", "-q"])
            .expect("git init");
        let orchestrator = Orchestrator::open(checkout.path()).expect("open repository");
        let workspaces = tempfile::tempdir().expect("a workspace folder");
        // Boot reads the window's settings before any command can be asked,
        // and the person chose where workspaces go.
        load_settings_for_boot(&repository);
        mutate_settings(&repository, |document| {
            document.workspace_creation_prefs.directory = workspaces.path().display().to_string();
            Ok(())
        })
        .expect("the workspace setting is saved");
        // A queue where the saved setting puts this repository's workspace folder: a look finds it only by
        // reading the setting the person saved.
        let saved = remembered_settings(&repository);
        let folder = apply_workspace_creation_prefs(
            orchestrator.clone(),
            &saved.document.workspace_creation_prefs,
        )
        .expect("the saved workspace folder")
        .worktree_root()
        .to_path_buf();
        assert!(
            folder.starts_with(workspaces.path()),
            "{} is under the chosen folder",
            folder.display()
        );
        let line = crate::schedule_timeline::Roots::of(Some(&folder), None)
            .line
            .expect("a workspace folder has a build line");
        std::fs::create_dir_all(line.join(crate::schedule_timeline::QUEUE_IN)).expect("a queue");
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let committing = repository.clone();
        let writer = std::thread::spawn(move || {
            committing
                .mutate_json(
                    "slow-commit.json",
                    serde_json::Value::default,
                    |_: &mut serde_json::Value| {
                        held_tx.send(()).expect("the look waits for the hold");
                        let _ = done_rx.recv_timeout(HELD_FOR);
                    },
                )
                .expect("the stand-in commit");
        });
        held_rx.recv().expect("the commit holds the repository");
        let started = Instant::now();
        let look = schedule_look(
            &repository,
            Some(orchestrator),
            &crate::schedule_timeline::Ask::default(),
            checkout.path(),
            crate::now_epoch_ms(),
        );
        let waited = started.elapsed();
        let _ = done_tx.send(());
        writer.join().expect("the stand-in commit ends");
        eprintln!(
            "schedule_look_ms={} commit_held_ms={}",
            waited.as_millis(),
            HELD_FOR.as_millis()
        );
        assert!(
            waited < LOOK_BUDGET,
            "the schedule waited {} ms behind a settings commit",
            waited.as_millis()
        );
        assert!(
            look.line.found,
            "the build line under the saved workspace folder {} was not found",
            folder.display()
        );
    }

    /// The builds a schedule draws are the asking checkout's repository's: two
    /// repositories with one folder name, a build reported in one — the other's
    /// schedule draws none, told by the shared git folder, not by a name.
    #[test]
    fn a_look_reads_the_builds_only_of_the_checkouts_repository() {
        let directory = tempfile::tempdir().expect("settings sandbox");
        let repository = settings::SettingsRepository::new(directory.path());
        load_settings_for_boot(&repository);
        let parents = tempfile::tempdir().expect("two parents");
        let open = |parent: &str| {
            let root = parents.path().join(parent).join("zerocode");
            std::fs::create_dir_all(&root).expect("a checkout folder");
            Host::for_workspace(&root)
                .vcs()
                .text(&root, &["init", "-q"])
                .expect("git init");
            root
        };
        let ours = open("a");
        let theirs = open("b");
        let shared = zerocode_core::git_dir::shared_of(&ours).expect("our repository");
        zerocode_core::builds::begin(
            &shared,
            "release",
            &zerocode_core::builds::Run {
                started_ms: crate::now_epoch_ms(),
                ..zerocode_core::builds::Run::default()
            },
        )
        .expect("a build reported");
        let look = |root: &Path| {
            schedule_look(
                &repository,
                Some(Orchestrator::open(root).expect("open repository")),
                &crate::schedule_timeline::Ask::default(),
                root,
                crate::now_epoch_ms(),
            )
        };
        assert_eq!(
            look(&ours)
                .builds
                .iter()
                .map(|run| run.id.as_str())
                .collect::<Vec<_>>(),
            ["release"],
            "the build's own project draws its run"
        );
        assert!(
            look(&theirs).builds.is_empty(),
            "another repository's schedule draws no build of ours"
        );
    }

    /// t-94962 end to end, short of the window: the command a restart builds
    /// for a Codex conversation runs a fake `codex` from `PATH` that writes
    /// down its argv and its `CODEX_HOME`. Under the account's runtime home a
    /// typed Codex's conversation is not found; it must run in the home its
    /// rollout lives in, and a conversation whose home nobody can read keeps
    /// the account's.
    #[cfg(unix)]
    #[test]
    fn a_codex_resume_runs_in_the_home_its_conversation_was_born_in() {
        use std::os::unix::fs::PermissionsExt;
        const ID: &str = "01a1a7b5-4282-7c22-9816-000000000001";
        let root = tempfile::tempdir().expect("temporary root");
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin).expect("fake bin");
        let fake = bin.join("codex");
        std::fs::write(
            &fake,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$FAKE_CODEX_ARGV.tmp\"\nprintf '%s' \"$CODEX_HOME\" > \"$FAKE_CODEX_HOME\"\nmv \"$FAKE_CODEX_ARGV.tmp\" \"$FAKE_CODEX_ARGV\"\n",
        )
        .expect("fake codex");
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755))
            .expect("executable");
        let born = root.path().join("person").join(".codex");
        let rollout_dir = born.join("sessions").join("2026").join("11").join("05");
        std::fs::create_dir_all(&rollout_dir).expect("rollout folder");
        let rollout = rollout_dir.join(format!("rollout-2026-11-05T02-57-16-{ID}.jsonl"));
        std::fs::write(&rollout, "").expect("rollout");
        let runtime = root.path().join("window").join("codex-runtime-home");
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(
            std::iter::once(bin.clone()).chain(std::env::split_paths(&inherited)),
        )
        .expect("fake PATH");

        let run = |session: &zerocode_core::ProviderSession, round: &str| {
            let command =
                resume_command("codex", session, None, &[], &[], None).expect("codex resumes");
            let argv_at = root.path().join(format!("argv-{round}"));
            let home_at = root.path().join(format!("home-{round}"));
            // The order `prepare` lays them in: the launch and the account
            // first, the conversation's own last.
            let mut env = vec![
                ("PATH".to_string(), path.to_string_lossy().into_owned()),
                (
                    "FAKE_CODEX_ARGV".to_string(),
                    argv_at.to_string_lossy().into_owned(),
                ),
                (
                    "FAKE_CODEX_HOME".to_string(),
                    home_at.to_string_lossy().into_owned(),
                ),
                (
                    zerocode_core::codex_account::HOME_VAR.to_string(),
                    runtime.to_string_lossy().into_owned(),
                ),
            ];
            env.extend(command.env);
            let (program, args) = command.argv.split_first().expect("a program");
            let mut pty = PtyLane::spawn(program, args, Some(root.path()), &env, 24, 80)
                .expect("spawn the fake codex");
            let deadline = Instant::now() + Duration::from_secs(10);
            while !argv_at.exists() {
                assert!(Instant::now() < deadline, "the fake codex never ran");
                pty.pump();
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = pty.kill();
            (
                std::fs::read_to_string(&argv_at).expect("argv"),
                std::fs::read_to_string(&home_at).expect("home"),
            )
        };

        let typed = zerocode_core::ProviderSession {
            key: zerocode_core::SessionKey::SessionId,
            id: ID.to_string(),
            transcript_path: Some(rollout.to_string_lossy().into_owned()),
        };
        let (argv, home) = run(&typed, "typed");
        let words: Vec<&str> = argv.lines().collect();
        assert!(
            words.windows(2).any(|pair| pair == ["resume", ID]),
            "not a resume of the conversation: {words:?}"
        );
        assert_eq!(
            home,
            born.to_string_lossy(),
            "the resume ran under another home than its conversation's"
        );

        let unread = zerocode_core::ProviderSession {
            transcript_path: None,
            ..typed
        };
        let (_, home) = run(&unread, "unread");
        assert_eq!(
            home,
            runtime.to_string_lossy(),
            "a home nobody can read moved the account's"
        );

        // Another agent's conversation asks nothing of the environment.
        let claude = resume_command(
            "claude",
            &zerocode_core::ProviderSession {
                key: zerocode_core::SessionKey::SessionId,
                id: ID.to_string(),
                transcript_path: Some(rollout.to_string_lossy().into_owned()),
            },
            None,
            &[],
            &[],
            None,
        )
        .expect("claude resumes");
        assert!(claude.env.is_empty(), "{:?}", claude.env);
    }
}

/// `term_pull` answers the bytes it answered before the read path became the
/// engine's (`zerocode_pty::screens`, t-115950) — on the public phase-0
/// recordings, through the engine's answer spelled as JSON ([`pulled_bytes`]),
/// against the commands as they stood at `0a2a4eb65`.
///
/// The recordings (`tests/fixtures/phase0/`) are copies of
/// `reports/native-terminal-166/phase0/recordings-20261119-093328-a`, written
/// by that folder's recorder (`phase0-record`, zerocode-pty 1.1.165 — this
/// branch's base) and checked against its `.sha256` list. Five of its eight
/// cases ride here; the other three (`dense-color` at 4.8 MB, `sparse-log`,
/// `scroll`) join the same comparison when `ZC_PHASE0_RECORDINGS` names a
/// recordings folder.
#[cfg(test)]
mod pull_before_and_after {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use zerocode_lane::{PtyHandle, PtyTransport, PtyTransportError};
    use zerocode_pty::{Look, Pumped, Terminal};

    use super::pulled_frames;
    use crate::terminal_registry::{TerminalRegistry, lock_pty};

    fn pulled_bytes(
        watched: &zerocode_pty::WatchedTerms,
        terminals: &TerminalRegistry,
        label: &str,
        resync: Option<bool>,
    ) -> Vec<u8> {
        let answer = watched.pull(terminals, label, resync.unwrap_or(false));
        serde_json::to_vec(&answer).unwrap_or_default()
    }

    /// The commands' bodies at `0a2a4eb65`, line for line, with only Tauri's
    /// accessors made plain: `webview.label()` is `label`,
    /// `state.watched_terms()` is `watched.lock()`, `state.terminals()` is
    /// `terminals`, the answer's `tauri::ipc::Response` body is returned as
    /// it was built, and the pump's notices are collected where it emitted
    /// them. Nothing in here calls what this branch moved or made — its
    /// answer type is its own, spelled as it was — so a change to the
    /// engine's wire cannot move both sides at once.
    ///
    /// `git show 0a2a4eb65:crates/zerocode-shell/src/cmd/board.rs` holds the
    /// first two; `…/pane_runtime.rs` there holds `readers_by_term` and the
    /// fold at the end of `pump_loop`; `…/window_runtime.rs` the close.
    mod before {
        use std::collections::{HashMap, HashSet};
        use std::sync::{Arc, Mutex};

        use serde::Serialize;
        use zerocode_lane::PtyTransport;

        use crate::terminal_registry::{TerminalRegistry, lock_pty};

        type TermId = u32;

        pub(super) type Watched = Mutex<HashMap<String, HashSet<TermId>>>;

        #[derive(Serialize, Default)]
        struct PulledScreens {
            screens: Vec<PulledScreen>,
            missing: Vec<TermId>,
        }

        #[derive(Serialize)]
        struct PulledScreen {
            term: TermId,
            frames: Vec<zerocode_pty::GridDelta>,
        }

        pub(super) fn set_watched_terms(
            watched: &Watched,
            terminals: &TerminalRegistry,
            label: &str,
            terms: Vec<TermId>,
        ) {
            let label = label.to_string();
            let next: HashSet<TermId> = terms.into_iter().collect();
            let mut watched = watched.lock().expect("the declaration");
            let previous = watched.get(&label).cloned().unwrap_or_default();
            for term in next.difference(&previous) {
                if let Some(held) = terminals.handle(*term) {
                    let mut pty = lock_pty(&held);
                    pty.terminal_mut().readers_mut().0.declare(&label);
                }
            }
            for term in previous.difference(&next) {
                if let Some(held) = terminals.handle(*term) {
                    let mut pty = lock_pty(&held);
                    pty.terminal_mut().readers_mut().0.leave(&label);
                }
            }
            watched.insert(label, next);
        }

        pub(super) fn term_pull(
            watched: &Watched,
            terminals: &TerminalRegistry,
            label: &str,
            resync: Option<bool>,
        ) -> Vec<u8> {
            let resync = resync.unwrap_or(false);
            let mut terms: Vec<TermId> = watched
                .lock()
                .expect("the declaration")
                .get(label)
                .map(|terms| terms.iter().copied().collect())
                .unwrap_or_default();
            terms.sort_unstable();
            let now = std::time::Instant::now();
            let mut answer = PulledScreens::default();
            for term in terms {
                let Some(held) = terminals.handle(term) else {
                    answer.missing.push(term);
                    continue;
                };
                let frames = {
                    let mut pty = lock_pty(&held);
                    let (readers, grid) = pty.terminal_mut().readers_mut();
                    if resync {
                        readers.declare(label);
                    }
                    readers.pull(label, grid, now)
                };
                if !frames.is_empty() {
                    answer.screens.push(PulledScreen { term, frames });
                }
            }
            serde_json::to_vec(&answer).unwrap_or_default()
        }

        /// `forget_watched_when_closed`'s line for the watch.
        pub(super) fn forget(watched: &Watched, label: &str) {
            watched.lock().expect("the declaration").remove(label);
        }

        pub(super) fn readers_by_term(
            windows: &HashMap<String, HashSet<TermId>>,
        ) -> HashMap<TermId, Vec<String>> {
            let mut readers: HashMap<TermId, Vec<String>> = HashMap::new();
            for (label, terms) in windows {
                for term in terms {
                    readers.entry(*term).or_default().push(label.clone());
                }
            }
            for labels in readers.values_mut() {
                labels.sort();
            }
            readers
        }

        /// The end of a pump round: one notice a window.
        pub(super) fn told(told: Vec<Arc<str>>) -> Vec<String> {
            let mut told = told;
            told.sort_unstable();
            told.dedup();
            told.iter().map(ToString::to_string).collect()
        }
    }

    /// A shell with no process behind it: the parsed terminal, as the pool
    /// holds one.
    struct Parsed(Terminal);

    impl PtyTransport for Parsed {
        fn pump(&mut self) -> Pumped {
            Pumped {
                bytes: 0,
                ended: false,
                answered: false,
                unanswered_since: None,
            }
        }

        fn terminal(&self) -> &Terminal {
            &self.0
        }

        fn terminal_mut(&mut self) -> &mut Terminal {
            &mut self.0
        }

        fn write_input(&mut self, _bytes: &[u8]) -> Result<(), PtyTransportError> {
            Ok(())
        }

        fn resize(&mut self, rows: u16, cols: u16) -> Result<(), PtyTransportError> {
            self.0
                .grid_mut()
                .resize(usize::from(rows), usize::from(cols));
            Ok(())
        }

        fn try_wait(&mut self) -> Result<Option<u32>, PtyTransportError> {
            Ok(None)
        }

        fn kill(&mut self) -> Result<(), PtyTransportError> {
            Ok(())
        }
    }

    const ROWS: usize = 50;
    const COLS: usize = 170;

    const RESYNC_RESIZE: &[u8] = include_bytes!("../../tests/fixtures/phase0/resync-resize.ansi");
    /// What the recorder wrote down for `resync-resize`: one frame a line,
    /// the `serde_json` of each `GridDelta` its pulls answered.
    const RESYNC_RESIZE_FRAMES: &str =
        include_str!("../../tests/fixtures/phase0/resync-resize.deltas.jsonl");
    const CASES: [(&str, &[u8]); 5] = [
        ("resync-resize", RESYNC_RESIZE),
        (
            "hangul",
            include_bytes!("../../tests/fixtures/phase0/hangul.ansi"),
        ),
        (
            "emoji",
            include_bytes!("../../tests/fixtures/phase0/emoji.ansi"),
        ),
        (
            "cursor",
            include_bytes!("../../tests/fixtures/phase0/cursor.ansi"),
        ),
        (
            "wrap",
            include_bytes!("../../tests/fixtures/phase0/wrap.ansi"),
        ),
    ];

    const MAIN: &str = "main";
    const POPOUT: &str = "board-popout";

    fn open(terminals: &TerminalRegistry, term: u32) {
        terminals.insert(term, PtyHandle::new(Parsed(Terminal::new(ROWS, COLS))));
    }

    fn feed(terminals: &TerminalRegistry, term: u32, bytes: &[u8]) {
        if let Some(held) = terminals.handle(term) {
            lock_pty(&held).terminal_mut().feed(bytes);
        }
    }

    fn resize(terminals: &TerminalRegistry, term: u32, rows: u16, cols: u16) {
        if let Some(held) = terminals.handle(term) {
            lock_pty(&held)
                .resize(rows, cols)
                .expect("a parsed shell resizes");
        }
    }

    /// One pump round's look on one pool: the window pump's own two lines for
    /// every shell, on the clock it is given.
    fn look(
        terminals: &TerminalRegistry,
        readers: &HashMap<u32, Vec<String>>,
        at: Instant,
    ) -> Vec<Arc<str>> {
        let mut told = Vec::new();
        let mut terms = terminals.terms();
        terms.sort_unstable();
        for term in terms {
            let Some(held) = terminals.handle(term) else {
                continue;
            };
            let mut pty = lock_pty(&held);
            let labels = readers.get(&term).map(Vec::as_slice).unwrap_or_default();
            let (frame_readers, grid) = pty.terminal_mut().readers_mut();
            frame_readers.reconcile(labels);
            frame_readers.look(grid, at, Look::Beat, &mut told);
        }
        told
    }

    /// What the engine's channel heard.
    #[derive(Default)]
    struct Heard(Mutex<Vec<String>>);

    impl zerocode_pty::DirtyNotices for Heard {
        fn dirty(&self, label: &str) {
            self.0.lock().expect("the notices").push(label.to_string());
        }
    }

    /// Pieces of uneven size, cut anywhere a pty read could cut — except
    /// inside a synchronized frame (`CSI ?2026h` … `l`): the grid gives an
    /// unclosed one up on a wall clock, and a byte comparison must not hang on
    /// how fast the machine is.
    fn pieces(bytes: &[u8], salt: usize) -> Vec<&[u8]> {
        const OPEN: &[u8] = b"\x1b[?2026h";
        const CLOSE: &[u8] = b"\x1b[?2026l";
        let opened_at = |end: usize| -> Option<usize> {
            let head = &bytes[..end];
            let open = head.windows(OPEN.len()).rposition(|at| at == OPEN)?;
            let closed = head
                .windows(CLOSE.len())
                .rposition(|at| at == CLOSE)
                .is_some_and(|close| close > open);
            (!closed).then_some(open)
        };
        let mut out = Vec::new();
        let mut at = 0;
        let mut size = salt % 97 + 1;
        while at < bytes.len() {
            let mut end = (at + size).min(bytes.len());
            if let Some(open) = opened_at(end) {
                end = bytes[open..]
                    .windows(CLOSE.len())
                    .position(|at| at == CLOSE)
                    .map_or(bytes.len(), |close| open + close + CLOSE.len());
            }
            out.push(&bytes[at..end]);
            at = end;
            size = size * 13 % 701 + 1;
        }
        out
    }

    /// What one comparison saw, so it cannot pass on a schedule that never
    /// reached the cases it is about.
    #[derive(Default, Debug)]
    struct Seen {
        answers: usize,
        empty: usize,
        missing: usize,
        whole_after_the_first: usize,
        scrolled: usize,
        linked: usize,
        several_shells: usize,
        notices: usize,
    }

    impl Seen {
        fn note(&mut self, round: usize, answer: &[u8]) {
            let wire: serde_json::Value =
                serde_json::from_slice(answer).expect("an answer is JSON");
            let screens = wire["screens"].as_array().expect("screens");
            self.answers += 1;
            self.empty += usize::from(screens.is_empty());
            self.missing += usize::from(!wire["missing"].as_array().expect("missing").is_empty());
            self.several_shells += usize::from(screens.len() > 1);
            let terms: Vec<u64> = screens
                .iter()
                .map(|screen| screen["term"].as_u64().expect("a term"))
                .collect();
            assert!(
                terms.windows(2).all(|pair| pair[0] < pair[1]),
                "round {round}: the shells are not in order: {terms:?}"
            );
            for frame in screens
                .iter()
                .flat_map(|screen| screen["frames"].as_array().expect("frames").iter())
            {
                self.whole_after_the_first +=
                    usize::from(round > 0 && frame["full"].as_bool() == Some(true));
                self.scrolled += usize::from(frame["scrolled_lines"].as_u64() > Some(0));
                self.linked += usize::from(frame.get("links").is_some());
            }
        }
    }

    /// Feed the same pieces to two pools, run one window schedule on both —
    /// two windows, shells opened and closed, sets changed, a window closed
    /// and back, pulls lost and resynced, a resize, the alternate screen —
    /// and hold every answer and every round's notices side by side.
    fn compare(cases: &[(&str, &[u8])]) -> Seen {
        // The cases' shells, numbered out of order on purpose; 9 is declared
        // and never opened, 14 is opened, closed, and opened again.
        let numbers: Vec<u32> = [3, 7, 12, 5, 20, 31, 33, 35]
            .into_iter()
            .take(cases.len())
            .collect();
        let fed: Vec<(u32, Vec<&[u8]>)> = numbers
            .iter()
            .zip(cases)
            .enumerate()
            .map(|(salt, (term, (_, bytes)))| (*term, pieces(bytes, salt * 31 + 5)))
            .collect();
        let old_terminals = TerminalRegistry::default();
        let new_terminals = TerminalRegistry::default();
        for term in numbers.iter().copied().chain([14]) {
            open(&old_terminals, term);
            open(&new_terminals, term);
        }
        // Main reads the first, second and fourth case, the shell that is
        // never opened and the one that is; the pop-out the third, first and
        // fifth; any case past the fifth is main's too.
        let n = |at: usize| numbers[at];
        let more = &numbers[numbers.len().min(5)..];
        let main_first: Vec<u32> = [n(1), n(0), 9, n(3), 14]
            .iter()
            .chain(more)
            .copied()
            .collect();
        let main_narrowed: Vec<u32> = [n(0), n(2), 9].iter().chain(more).copied().collect();
        let main_widened: Vec<u32> = [n(1), n(0), 9, n(3), n(4), 14]
            .iter()
            .chain(more)
            .copied()
            .collect();
        let popout_first = [n(2), n(0), n(4)];
        let popout_back = [n(4), n(2), n(0)];
        let old_watched = before::Watched::default();
        let new_watched = zerocode_pty::WatchedTerms::default();
        let declare = |label: &str, terms: &[u32]| {
            before::set_watched_terms(&old_watched, &old_terminals, label, terms.to_vec());
            new_watched.declare(&new_terminals, label, terms.iter().copied());
        };
        // The looks run on one frozen instant: no reader is ever silent long
        // enough on it to be told again, so the renotify clock decides
        // nothing here and both pools live the same history at any load.
        let frozen = Instant::now();
        let heard = Heard::default();
        let mut seen = Seen::default();
        let rounds = fed
            .iter()
            .map(|(_, pieces)| pieces.len())
            .max()
            .unwrap_or(0)
            + 8;
        let mut popout_open = true;
        for round in 0..rounds {
            for (term, pieces) in &fed {
                if let Some(piece) = pieces.get(round) {
                    feed(&old_terminals, *term, piece);
                    feed(&new_terminals, *term, piece);
                }
            }
            match round {
                0 => {
                    declare(MAIN, &main_first);
                    declare(POPOUT, &popout_first);
                }
                15 => {
                    resize(&old_terminals, n(0), 40, 150);
                    resize(&new_terminals, n(0), 40, 150);
                }
                20 => declare(MAIN, &main_narrowed),
                28 => {
                    feed(&old_terminals, n(3), b"\x1b[?1049h\x1b[2Jalternate\r\n");
                    feed(&new_terminals, n(3), b"\x1b[?1049h\x1b[2Jalternate\r\n");
                }
                30 => {
                    before::forget(&old_watched, POPOUT);
                    new_watched.remove(POPOUT);
                    popout_open = false;
                }
                33 => {
                    old_terminals.remove(&14);
                    new_terminals.remove(&14);
                }
                38 => {
                    declare(POPOUT, &popout_back);
                    popout_open = true;
                }
                41 => {
                    feed(&old_terminals, n(3), b"\x1b[?1049l");
                    feed(&new_terminals, n(3), b"\x1b[?1049l");
                }
                45 => declare(MAIN, &main_widened),
                50 => {
                    resize(&old_terminals, n(0), 50, 170);
                    resize(&new_terminals, n(0), 50, 170);
                }
                60 => {
                    open(&old_terminals, 14);
                    open(&new_terminals, 14);
                    feed(&old_terminals, 14, b"opened again\r\n");
                    feed(&new_terminals, 14, b"opened again\r\n");
                }
                _ => {}
            }

            let old_readers =
                before::readers_by_term(&old_watched.lock().expect("the declaration"));
            let new_readers = new_watched.readers_by_term();
            assert_eq!(
                old_readers, new_readers,
                "round {round}: the pump reads another set of readers"
            );
            let told = before::told(look(&old_terminals, &old_readers, frozen));
            zerocode_pty::tell_dirty(look(&new_terminals, &new_readers, frozen), &heard);
            let heard_now = std::mem::take(&mut *heard.0.lock().expect("the notices"));
            assert_eq!(told, heard_now, "round {round}: the notices went elsewhere");
            seen.notices += told.len();

            let mut pulls = vec![(MAIN, (round % 17 == 16 || round == 11).then_some(true))];
            if popout_open && round.is_multiple_of(3) {
                pulls.push((POPOUT, Some(round == 26)));
            }
            for (label, resync) in pulls {
                let was = before::term_pull(&old_watched, &old_terminals, label, resync);
                let is = pulled_bytes(&new_watched, &new_terminals, label, resync);
                assert!(
                    was == is,
                    "round {round}: {label}'s pull answered other bytes\n before: {}\n after:  {}",
                    String::from_utf8_lossy(&was),
                    String::from_utf8_lossy(&is),
                );
                seen.note(round, &is);
            }
        }
        seen
    }

    /// The bytes are the bytes: every pull of a two-window schedule over the
    /// carried recordings answers what the commands at `0a2a4eb65` answered,
    /// and every round tells the windows they told.
    #[test]
    fn a_pull_answers_the_bytes_it_answered_before_the_engine() {
        let seen = compare(&CASES);
        assert!(
            seen.answers > 100
                && seen.empty > 0
                && seen.missing > 0
                && seen.whole_after_the_first > 0
                && seen.scrolled > 0
                && seen.linked > 0
                && seen.several_shells > 0
                && seen.notices > 0,
            "the schedule did not reach every case it is about: {seen:?}"
        );
    }

    /// The answer's outer letters, spelled out once: the order of the shells,
    /// the declared shell that is not there, a quiet pull.
    #[test]
    fn a_pull_spells_its_answer_as_the_window_reads_it() {
        let terminals = TerminalRegistry::default();
        for term in [3, 5] {
            open(&terminals, term);
        }
        feed(&terminals, 3, b"three");
        feed(&terminals, 5, b"five");
        let watched = zerocode_pty::WatchedTerms::default();
        watched.declare(&terminals, MAIN, [5, 9, 3]);
        let first = String::from_utf8(pulled_bytes(&watched, &terminals, MAIN, None))
            .expect("an answer is text");
        let at = |term: u32| {
            first
                .find(&format!(r#"{{"term":{term},"frames":[{{"rows":["#))
                .unwrap_or_else(|| panic!("shell {term} is not in the answer: {first}"))
        };
        assert!(
            first.starts_with(r#"{"screens":[{"term":3,"frames":[{"rows":["#)
                && at(3) < at(5)
                && first.ends_with(r#"}]}],"missing":[9]}"#),
            "the first pull is not spelled as the window reads it: {first}"
        );
        assert_eq!(
            pulled_bytes(&watched, &terminals, MAIN, Some(false)),
            br#"{"screens":[],"missing":[9]}"#,
            "a quiet pull is not spelled as the window reads it"
        );
    }

    /// The pull answers, frame for frame, what the phase-0 recorder wrote
    /// down at this branch's base for `resync-resize` — its steps rebuilt
    /// from the recorder's own case (`resync_resize` in
    /// `tools/native-terminal-probe/recorder/src/main.rs` on
    /// `wt/t-115196/gpui-terminal-phase-zero-replay`): clear the screen,
    /// twenty lines, a resync, ten lines, a shrink to 40×150, ten lines, a
    /// grow back, ten lines — one pull after each.
    #[test]
    fn a_pull_answers_the_frames_the_phase0_recorder_wrote_down() {
        enum Step<'a> {
            Feed(&'a [u8]),
            Resync,
            Resize(u16, u16),
        }
        let (clear, lines) = RESYNC_RESIZE.split_at(b"\x1b[H\x1b[2J".len());
        let lines: Vec<&[u8]> = lines.split_inclusive(|byte| *byte == b'\n').collect();
        assert_eq!((clear, lines.len()), (&b"\x1b[H\x1b[2J"[..], 50));
        let mut steps = vec![Step::Feed(clear)];
        steps.extend(lines[..20].iter().copied().map(Step::Feed));
        steps.push(Step::Resync);
        steps.extend(lines[20..30].iter().copied().map(Step::Feed));
        steps.push(Step::Resize(40, 150));
        steps.extend(lines[30..40].iter().copied().map(Step::Feed));
        steps.push(Step::Resize(50, 170));
        steps.extend(lines[40..].iter().copied().map(Step::Feed));
        let recorded: Vec<&str> = RESYNC_RESIZE_FRAMES.lines().collect();
        assert_eq!(recorded.len(), steps.len(), "one frame a step");

        let terminals = TerminalRegistry::default();
        open(&terminals, 1);
        let watched = zerocode_pty::WatchedTerms::default();
        watched.declare(&terminals, "phase0", [1]);
        for (step, (what, frame)) in steps.iter().zip(recorded).enumerate() {
            let resync = match what {
                Step::Feed(bytes) => {
                    feed(&terminals, 1, bytes);
                    None
                }
                Step::Resync => Some(true),
                Step::Resize(rows, cols) => {
                    resize(&terminals, 1, *rows, *cols);
                    None
                }
            };
            let answer = pulled_bytes(&watched, &terminals, "phase0", resync);
            let recorded =
                format!(r#"{{"screens":[{{"term":1,"frames":[{frame}]}}],"missing":[]}}"#);
            assert!(
                answer == recorded.as_bytes(),
                "step {step} answered other bytes than the recorder wrote down\n recorded: {recorded}\n answered: {}",
                String::from_utf8_lossy(&answer)
            );
        }
    }

    /// What `term_pull` answers now — the compact wire — carries exactly what
    /// the JSON answer carries (t-193402): two pools fed the same recorded
    /// cases, declared and resized alike, one pulled as JSON and one as
    /// `term_pull` pulls, and every JSON answer re-spelled in the compact wire
    /// is the other pool's answer byte for byte.
    #[test]
    fn the_compact_pull_carries_what_the_json_pull_carries() {
        let respelled = |json: &[u8]| -> Vec<u8> {
            let answer: serde_json::Value = serde_json::from_slice(json).expect("JSON");
            let screens = zerocode_pty::PulledScreens {
                screens: answer["screens"]
                    .as_array()
                    .expect("screens")
                    .iter()
                    .map(|screen| zerocode_pty::PulledScreen {
                        term: serde_json::from_value(screen["term"].clone()).expect("term"),
                        frames: serde_json::from_value(screen["frames"].clone()).expect("frames"),
                    })
                    .collect(),
                missing: serde_json::from_value(answer["missing"].clone()).expect("missing"),
            };
            zerocode_pty::wire::encode(&screens).expect("every number fits")
        };
        let json_pool = TerminalRegistry::default();
        let compact_pool = TerminalRegistry::default();
        let json_watched = zerocode_pty::WatchedTerms::default();
        let compact_watched = zerocode_pty::WatchedTerms::default();
        for (term, _) in (1..).zip(CASES) {
            open(&json_pool, term);
            open(&compact_pool, term);
        }
        json_watched.declare(&json_pool, MAIN, [1, 2, 3, 4, 5, 9]);
        compact_watched.declare(&compact_pool, MAIN, [1, 2, 3, 4, 5, 9]);
        let mut answers = 0;
        for round in 0..64 {
            for (term, (_, bytes)) in (1..).zip(CASES) {
                let piece = bytes.chunks(bytes.len().div_ceil(48)).nth(round);
                if let Some(piece) = piece {
                    feed(&json_pool, term, piece);
                    feed(&compact_pool, term, piece);
                }
            }
            if round == 20 {
                resize(&json_pool, 2, 40, 150);
                resize(&compact_pool, 2, 40, 150);
            }
            let resync = (round % 13 == 12).then_some(true);
            let json = pulled_bytes(&json_watched, &json_pool, MAIN, resync);
            let compact = pulled_frames(&compact_watched, &compact_pool, MAIN, resync);
            assert_eq!(
                &compact[..4],
                b"ZCBT",
                "round {round}: term_pull answered JSON"
            );
            assert!(
                respelled(&json) == compact,
                "round {round}: the compact answer carries something else than the JSON one: {}",
                String::from_utf8_lossy(&json)
            );
            answers += 1;
        }
        assert_eq!(answers, 64);
    }

    /// Every case in a recordings folder through the same comparison — the
    /// three too large to carry among them — when `ZC_PHASE0_RECORDINGS`
    /// names one (`…/phase0/recordings-20261119-093328-a`).
    #[test]
    fn a_pull_answers_the_bytes_it_answered_over_every_public_recording() {
        let Some(folder) = std::env::var_os("ZC_PHASE0_RECORDINGS") else {
            println!("ZC_PHASE0_RECORDINGS is not set: the carried cases ran above");
            return;
        };
        let mut found: Vec<(String, Vec<u8>)> = std::fs::read_dir(folder)
            .expect("a recordings folder")
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                if path.extension()? != "ansi" {
                    return None;
                }
                let name = path.file_stem()?.to_string_lossy().into_owned();
                Some((name, std::fs::read(&path).ok()?))
            })
            .collect();
        found.sort();
        assert_eq!(
            found.len(),
            8,
            "the folder does not hold the eight phase-0 cases"
        );
        let cases: Vec<(&str, &[u8])> = found
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
            .collect();
        let seen = compare(&cases);
        println!("every public recording: {seen:?}");
    }
}
