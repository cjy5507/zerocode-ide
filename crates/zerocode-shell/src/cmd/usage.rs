//! Usage commands.

use crate::*;
use zerocode_core::account::Provider;

/// What Claude spent, counted off its own transcripts.
///
/// User-initiated rather than polled: the scan reads every transcript on disk
/// (915 MB and 1.9 s on the machine this was measured on), which is the wrong
/// shape for a fifteen-minute gauge and the right one for a screen somebody
/// opens. `spawn_blocking` because that work is file I/O and belongs off the
/// thread answering commands.
///
/// The dollar figure is an ESTIMATE at API rates and is labelled as one where
/// it is shown: a plan subscription is not billed per token, so this says what
/// the same work would have cost through the API — Orca makes the same claim
/// of its own figure (`ClaudeUsagePane.tsx:224`).
#[tauri::command]
pub(crate) async fn claude_token_usage(
    state: State<'_, AppState>,
    offset_minutes: i32,
) -> Result<claude_tokens::TokenScan, String> {
    // The project list is read HERE because it comes through the window's own
    // state, which does not cross onto a worker thread. Opening those
    // repositories does NOT happen here — that is a `git worktree list` per
    // project, and the thread answering commands is the wrong place for it.
    let projects = known_project_roots(&state);
    let runtime_home = accounts::runtime_home(state.config_root());
    tauri::async_runtime::spawn_blocking(move || {
        let mut places = usage_places::Places::new(workspace_roots(projects));
        Ok(claude_tokens::scan(
            &claude_tokens::projects_root(&runtime_home),
            offset_minutes,
            &mut places,
        ))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// What Codex spent, counted off its own rollouts.
///
/// The sibling of [`claude_token_usage`] and the same shape of ask: user
/// initiated, off the command thread, the day boundary supplied by the window.
/// The counting rule is not the same, because Codex reports a running session
/// total beside each turn and adding those up overstates by fifty
/// (`codex_tokens`).
#[tauri::command]
pub(crate) async fn codex_token_usage(
    state: State<'_, AppState>,
    offset_minutes: i32,
) -> Result<codex_tokens::CodexScan, String> {
    let projects = known_project_roots(&state);
    let local_data_root = state.local_data_root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        let home = crate::person_home::person_home();
        let mut places = usage_places::Places::new(workspace_roots(projects));
        // A rollout at rest is read once: what the scan takes of it is kept.
        let digests = token_scan::Digests::under(&local_data_root);
        home.map(|home| {
            codex_tokens::scan_through(&home, offset_minutes, &mut places, Some(&digests))
        })
        .ok_or_else(|| "홈 디렉터리를 찾지 못했습니다".to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The three figures at the head of the stats pane.
///
/// Counted rather than derived: no ledger this window reads knows that a
/// person started an agent or that this window opened a pull request. See
/// [`zerocode_core::stats_events`] for what each verb does to them.
#[tauri::command(async)]
pub(crate) fn stats_summary() -> zerocode_core::stats_events::StatsCounters {
    stats_events_store::read()
}

/// The token ledger, for one scope and range.
///
/// Never blocks: the answer is whatever the last finished scan holds, and a
/// scan is started behind it when there is none or the caller forced one.
/// `offset_minutes` is the WINDOW's UTC offset, because a day is a human unit
/// and only the window knows which midnight the person means.
#[tauri::command(async)]
pub(crate) fn claude_usage_stats(
    state: State<'_, AppState>,
    scope: String,
    range: String,
    offset_minutes: i32,
    force: bool,
) -> Result<StatsReport<zerocode_core::usage_stats::Report>, String> {
    let scope = zerocode_core::usage_stats::Scope::parse(&scope)
        .ok_or_else(|| format!("알 수 없는 범위: {scope}"))?;
    let range = zerocode_core::usage_stats::Range::parse(&range)
        .ok_or_else(|| format!("알 수 없는 기간: {range}"))?;
    if !usage_analytics_on(&state, "claude") {
        return Ok(StatsReport::off());
    }
    let now = epoch_ms_now();
    let held = usage_stats_scan::held();
    if force || held.is_none() {
        usage_stats_scan::start(
            state.config_root().to_path_buf(),
            managed_worktrees(&state),
            offset_minutes,
            now,
        );
    }
    Ok(StatsReport {
        enabled: true,
        report: held.as_ref().map(|scan| {
            zerocode_core::usage_stats::report(&scan.ledger, scope, range, now, offset_minutes)
        }),
        scanning: usage_stats_scan::scanning(),
        scanned_at: held.as_ref().map(|scan| scan.scanned_at),
        files: held.as_ref().map_or(0, |scan| scan.files),
        capped: held.as_ref().is_some_and(|scan| scan.capped),
        error: held.as_ref().and_then(|scan| scan.error.clone()),
    })
}

/// The Codex token ledger, for one scope and range.
///
/// Its own command rather than a `provider` argument on the Claude one: the
/// two ledgers count different buckets — Codex reports cached input as a
/// SUBSET of input and reasoning inside output, where Claude reports four
/// independent counters — and one command answering both shapes would have to
/// return the union, which is a row of nulls the window then has to guess
/// about. Two shapes, two doors, the same never-blocking contract.
#[tauri::command(async)]
pub(crate) fn codex_usage_stats(
    state: State<'_, AppState>,
    scope: String,
    range: String,
    offset_minutes: i32,
    force: bool,
) -> Result<StatsReport<zerocode_core::usage_report::Report>, String> {
    let scope = zerocode_core::usage_stats::Scope::parse(&scope)
        .ok_or_else(|| format!("알 수 없는 범위: {scope}"))?;
    let range = zerocode_core::usage_stats::Range::parse(&range)
        .ok_or_else(|| format!("알 수 없는 기간: {range}"))?;
    if !usage_analytics_on(&state, "codex") {
        return Ok(StatsReport::off());
    }
    let now = epoch_ms_now();
    let held = usage_stats_scan::codex_held();
    if force || held.is_none() {
        usage_stats_scan::codex_start(
            state.config_root().to_path_buf(),
            state.local_data_root().to_path_buf(),
            managed_worktrees(&state),
            offset_minutes,
            now,
        );
    }
    Ok(StatsReport {
        enabled: true,
        report: held.as_ref().map(|scan| {
            zerocode_core::usage_stats_codex::report(
                &scan.ledger,
                scope,
                range,
                now,
                offset_minutes,
            )
        }),
        scanning: usage_stats_scan::codex_scanning(),
        scanned_at: held.as_ref().map(|scan| scan.scanned_at),
        files: held.as_ref().map_or(0, |scan| scan.files),
        capped: held.as_ref().is_some_and(|scan| scan.capped),
        // A rollout this reader cannot parse is skipped rather than fatal, so
        // there is never a whole-scan failure to report here.
        error: None,
    })
}

/// The OpenCode token ledger, for one scope and range.
///
/// Reads a SQLite file rather than a directory of transcripts, so `files`
/// counts rows. Everything else is the same contract as the two doors above:
/// never blocks, answers the last finished read, starts one behind it.
#[tauri::command(async)]
pub(crate) fn opencode_usage_stats(
    state: State<'_, AppState>,
    scope: String,
    range: String,
    offset_minutes: i32,
    force: bool,
) -> Result<StatsReport<zerocode_core::usage_report::Report>, String> {
    let scope = zerocode_core::usage_stats::Scope::parse(&scope)
        .ok_or_else(|| format!("알 수 없는 범위: {scope}"))?;
    let range = zerocode_core::usage_stats::Range::parse(&range)
        .ok_or_else(|| format!("알 수 없는 기간: {range}"))?;
    if !usage_analytics_on(&state, "opencode") {
        return Ok(StatsReport::off());
    }
    let now = epoch_ms_now();
    let held = usage_stats_opencode_scan::held();
    if force || held.is_none() {
        usage_stats_opencode_scan::start(managed_worktrees(&state), offset_minutes, now);
    }
    Ok(StatsReport {
        enabled: true,
        report: held.as_ref().map(|scan| {
            zerocode_core::usage_stats_opencode::report(
                &scan.ledger,
                scope,
                range,
                now,
                offset_minutes,
            )
        }),
        scanning: usage_stats_opencode_scan::scanning(),
        scanned_at: held.as_ref().map(|scan| scan.scanned_at),
        files: held.as_ref().map_or(0, |scan| scan.rows),
        capped: held.as_ref().is_some_and(|scan| scan.capped),
        error: held.as_ref().and_then(|scan| scan.error.clone()),
    })
}

#[tauri::command(async)]
pub(crate) fn claude_usage(state: State<'_, AppState>, force: bool) -> UsageReport {
    let whose = active_claude_account_id(state.config_root());
    let config_root = state.config_root().to_path_buf();
    let local_data_root = state.local_data_root().to_path_buf();
    let readings_root = local_data_root.clone();
    usage_report(
        UsageGauge {
            provider: "claude",
            cache: claude_usage_cache(&local_data_root),
            file: claude_usage_file(&local_data_root),
            scanning: &CLAUDE_USAGE_SCANNING,
            log_root: local_data_root,
        },
        // A percentage belongs to one login. A snapshot read as somebody else
        // is not a stale answer to this question, it is an answer to a
        // different one — so it is dropped rather than shown while the rescan
        // runs. Shown, it would be the previous account's figure sitting under
        // the new account's name, which reads as a switch that did nothing.
        |snapshot| snapshot.account == whose,
        force,
        // The row the read runs as and the login it asks with, taken in one
        // look: what the switch and the wall read is this account's reading
        // only when the login the read used is the row's, and while the row
        // still names that login when the answer lands (astra R6, R6-1).
        move || read_selected_claude_usage(&config_root, &readings_root, &LiveSelected),
    )
}

/// One managed Claude account's row for the accounts pane and the status
/// bar (t-7538): its own reading, whether a read is out, and what the switch
/// table makes of it.
#[derive(serde::Serialize)]
pub(crate) struct AccountUsageRow {
    /// The id and the plan (its type, and the name its provider gave it) are
    /// the whole face this answer gives an account: its email stays in the
    /// accounts list the person manages, and out of the bar, the proposal and
    /// the toast (t-7538).
    pub(crate) id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) organization_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) plan_display_name: Option<String>,
    pub(crate) active: bool,
    pub(crate) usage: Option<usage::ProviderUsage>,
    pub(crate) fetching: bool,
}

/// Every managed account's reading and the beat's plan, in one answer.
#[derive(serde::Serialize)]
pub(crate) struct AccountUsageReport {
    pub(crate) accounts: Vec<AccountUsageRow>,
    pub(crate) plan: crate::account_switch::SwitchPlan,
    /// How many reads this ask sent out; the window asks again while any is.
    pub(crate) sent: usize,
    pub(crate) fetching: bool,
}

/// Every managed Claude account's own gauge and what the switch table says
/// about them (t-7538). The selected account is read by `claude_usage` as
/// before; the others are read here, as themselves, no sooner than the
/// ambient cadence — or the refetch floor while a switch is being chosen,
/// or at once for a person's press (`force`).
#[tauri::command(async)]
pub(crate) fn claude_account_usage(
    app: AppHandle,
    state: State<'_, AppState>,
    force: bool,
) -> Result<AccountUsageReport, String> {
    let now_ms = epoch_ms_now();
    let window = TeamWindow { app: app.clone() };
    let first = crate::account_switch::plan(&state, &window, now_ms)?;
    let why = if force {
        AccountPoll::Person
    } else if matches!(
        first.decision,
        zerocode_core::account_autoswitch::Decision::Switch { .. }
            | zerocode_core::account_autoswitch::Decision::Wait { .. }
    ) {
        AccountPoll::Candidate
    } else {
        AccountPoll::Ambient
    };
    // The accounts a live pane runs as keep their own logins (t-10915).
    let kept = state
        .pane_accounts()
        .values()
        .map(|pane| pane.account.clone())
        .collect();
    let sent =
        refresh_inactive_claude_accounts(state.config_root(), state.local_data_root(), why, &kept);
    let plan = first;
    let store = accounts::read_store(state.config_root());
    let map = claude_account_usage_cache(state.local_data_root())
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let accounts = store
        .accounts
        .iter()
        .map(|account| {
            let active = plan.active.as_deref() == Some(account.id.as_str());
            // Only a reading of the login the row names now — the selected
            // account's own gauge lands in the same map under the same rule
            // — so a row shows the number the table chooses by (astra R6).
            let usage = reading_of(&map, account).cloned();
            AccountUsageRow {
                id: account.id.clone(),
                organization_type: account.organization_type.clone(),
                plan_display_name: account.plan_display_name.clone(),
                active,
                usage,
                fetching: !active && claude_account_scanning_now(&account.id),
            }
        })
        .collect::<Vec<_>>();
    let fetching = accounts.iter().any(|row| row.fetching);
    Ok(AccountUsageReport {
        accounts,
        plan,
        sent,
        fetching,
    })
}

/// Apply the plan the window was shown — by its token, so a `yes` given to
/// a proposal that has since changed is refused (t-7538). `by` is `auto`
/// for the beat's own move and `ask` for a person's acceptance. What each
/// moved pane runs is read off its own transcript by the backend, never
/// handed over by the page.
#[tauri::command(async)]
pub(crate) fn claude_autoswitch_apply(
    app: AppHandle,
    token: String,
    by: String,
) -> Result<crate::account_switch::Applied, String> {
    if by != "auto" && by != "ask" {
        return Err(format!(
            "{by}는 전환의 주체로 아는 낱말이 아닙니다 (auto|ask)"
        ));
    }
    let applied = crate::account_switch::apply(&app, &token, &by)?;
    if applied.switched_default {
        crate::cmd::bots::emit_bots_accounts_changed(&app);
    }
    Ok(applied)
}

/// One gauge's ask, as the status bar makes it. The window comes with it
/// because a gauge may have to tell the window something: the Codex gauge's
/// own account switch reaches the running panes and the bots window.
type AskUsage = fn(AppHandle, bool) -> UsageReport;

/// Every gauge the ledger reads, by the name its table answers
/// (`zerocode_core::orchestration::quota_gauge_for`), and the command the
/// status bar asks it through — one table, so the beat's re-read and the
/// cache it reads name the same gauges (t-6427).
pub(crate) const USAGE_ASKS: [(&str, AskUsage); 5] = [
    ("claude", |app, force| claude_usage(app.state(), force)),
    ("codex", codex_usage),
    ("opencode", |app, force| opencode_usage(app.state(), force)),
    ("grok", |app, force| grok_usage(app.state(), force)),
    ("kimi", |app, force| kimi_usage(app.state(), force)),
];

/// Ask one gauge to read its provider again, never forced: the refetch
/// floor, the failure backoff and one scan at a time all hold
/// ([`usage_report`]), and nothing waits on the answer (t-6427). A name with
/// no gauge here asks nothing.
pub(crate) fn ask_usage(app: &AppHandle, gauge: &str) {
    if let Some((_, ask)) = USAGE_ASKS.iter().find(|(name, _)| *name == gauge) {
        let _ = ask(app.clone(), false);
    }
}

/// The same contract as [`claude_usage`], against Codex's own screen: never
/// blocks, never repeats within [`usage::MIN_REFETCH`] unless forced, never
/// runs two scans at once, and never shows another account's figure.
///
/// Its own cache file and its own in-flight flag rather than a shared one:
/// these are two hidden terminals against two different CLIs, and one lock
/// between them would make each provider's scan wait on the other's slowest
/// screen.
#[tauri::command(async)]
pub(crate) fn codex_usage(app: AppHandle, force: bool) -> UsageReport {
    let state = app.state::<AppState>();
    let mode = load_settings_resilient(state.settings())
        .document
        .codex_autoswitch_mode;
    // The switch is made here, from the figures the last read landed, and
    // never inside the read below: that read's figure lands after it returns
    // and would put the account it left back into the cache the switch cleared.
    if mode == zerocode_core::account_autoswitch::AutoSwitchMode::Auto {
        let (plan, switched) = evaluate_codex_autoswitch(
            state.config_root(),
            state.local_data_root(),
            mode,
            epoch_ms_now(),
        );
        if switched {
            codex_account_switched(&app, &state, plan.active.as_deref());
        }
    }
    let whose = active_codex_account_id(state.config_root());
    let config_root = state.config_root().to_path_buf();
    let local_data_root = state.local_data_root().to_path_buf();
    let log_root = local_data_root.clone();
    usage_report(
        UsageGauge {
            provider: "codex",
            cache: codex_usage_cache(&local_data_root),
            file: codex_usage_file(&local_data_root),
            scanning: &CODEX_USAGE_SCANNING,
            log_root,
        },
        // The same rule the Claude side learned, for the same reason.
        |snapshot| snapshot.account == whose,
        force,
        move || {
            let scanned = scan_codex_usage_now(&config_root);
            if let Some(ref id) = scanned.usage.account {
                land_codex_account_usage(&local_data_root, id, &scanned.usage);
            }
            scanned
        },
    )
}

/// Save (or clear) the pasted cookie. The value never touches settings.json —
/// only the fact that one is on file does.
#[tauri::command(async)]
pub(crate) fn set_opencode_cookie(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    cookie: String,
) -> Result<SettingsSnapshot, String> {
    let store = opencode_cookie_store();
    let held = cookie.trim().to_string();
    if held.is_empty() {
        let _ = store.delete(OPENCODE_COOKIE_ACCOUNT);
    } else {
        store
            .write(OPENCODE_COOKIE_ACCOUNT, zeroize::Zeroizing::new(held))
            .map_err(|error| format!("{error:?}"))?;
    }
    let configured = !cookie.trim().is_empty();
    let snapshot = commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::OPENCODE_COOKIE_CONFIGURED],
        move |settings| {
            settings.opencode_cookie_configured = configured;
            Ok(())
        },
    )?;
    // Clearing the cookie clears the reading too: a percentage read with a
    // credential the person just took back is not theirs to keep on screen.
    if !configured {
        *opencode_usage_cache(state.local_data_root())
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let _ = std::fs::remove_file(opencode_usage_file(state.local_data_root()));
    }
    Ok(snapshot)
}

/// Which workspace to read, when the person names one.
///
/// Validated HERE rather than only at scan time: a typo saved is a typo that
/// fails silently every fifteen minutes until somebody opens the settings
/// again.
#[tauri::command(async)]
pub(crate) fn set_opencode_workspace(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    workspace: String,
) -> Result<SettingsSnapshot, String> {
    let held = workspace.trim().to_string();
    if !held.is_empty() && !usage_opencode::is_workspace_id(&held) {
        return Err("워크스페이스 id 형식이 아닙니다 — wrk_… 또는 wk_… 여야 합니다".to_string());
    }
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::OPENCODE_WORKSPACE],
        move |settings| {
            settings.opencode_workspace = held;
            Ok(())
        },
    )
}

/// OpenCode Go's gauge — the cookie-configured kind, which is the third
/// reason a held snapshot gets dropped.
///
/// The settings gate is read HERE, on the command thread: taking the cookie
/// back should empty the gauge on the
/// very next poll rather than whenever a scan happens to end.
#[tauri::command(async)]
pub(crate) fn opencode_usage(state: State<'_, AppState>, force: bool) -> UsageReport {
    let document = load_settings_resilient(state.settings()).document;
    let configured = document.opencode_cookie_configured;
    let workspace = document.opencode_workspace.clone();
    let local_data_root = state.local_data_root().to_path_buf();
    let cookie = configured
        .then(|| opencode_cookie_store().read(OPENCODE_COOKIE_ACCOUNT).ok())
        .flatten();
    usage_report(
        UsageGauge {
            provider: "opencode",
            cache: opencode_usage_cache(&local_data_root),
            file: opencode_usage_file(&local_data_root),
            scanning: &OPENCODE_USAGE_SCANNING,
            log_root: local_data_root,
        },
        // A reading taken with a cookie that has since been cleared is not an
        // answer to the question being asked now.
        move |snapshot| configured || snapshot.status == "unavailable",
        force,
        move || {
            Scanned::api(usage_opencode::scan(
                cookie.as_deref().map_or("", |held| held.as_str()),
                (!workspace.is_empty()).then_some(workspace.as_str()),
                &server_fn_instance(),
                epoch_ms_now(),
            ))
        },
    )
}

/// Grok's gauge, on the same never-block door as the other five.
///
/// Account-scoped like Claude and Codex, but the account is not one this
/// window picks — it is whichever session the Grok CLI's `auth.json` holds. So
/// the filter compares against the reading's OWN account rather than a chosen
/// one: a snapshot read as somebody else is dropped when the CLI's session
/// changes underneath us, which is the same failure the picker prevents on the
/// other two roads and can happen here without anybody touching this window.
#[tauri::command(async)]
pub(crate) fn grok_usage(state: State<'_, AppState>, force: bool) -> UsageReport {
    let local_data_root = state.local_data_root().to_path_buf();
    // The same reading of `auth.json` the snapshot's own `account` was
    // written with, so the comparison below is exact.
    let whose = usage_grok::signed_in_at(usage_grok::grok_home().as_deref(), epoch_ms_now());
    usage_report(
        UsageGauge {
            provider: "grok",
            cache: grok_usage_cache(&local_data_root),
            file: grok_usage_file(&local_data_root),
            scanning: &GROK_USAGE_SCANNING,
            log_root: local_data_root,
        },
        move |snapshot| snapshot.account == whose,
        force,
        move || Scanned::api(usage_grok::scan(epoch_ms_now())),
    )
}

/// Kimi's gauge, on the same never-block door as the other four.
///
/// The third kind of "drop the held snapshot" reason, and the simplest: none.
/// Kimi has no account picker in this window and no opt-in gate — the CLI's
/// own credentials file is the whole story — so the held reading always
/// stands, and `keep` says exactly that rather than borrowing one of the
/// other providers' questions and answering it wrong.
#[tauri::command(async)]
pub(crate) fn kimi_usage(state: State<'_, AppState>, force: bool) -> UsageReport {
    let local_data_root = state.local_data_root().to_path_buf();
    usage_report(
        UsageGauge {
            provider: "kimi",
            cache: kimi_usage_cache(&local_data_root),
            file: kimi_usage_file(&local_data_root),
            scanning: &KIMI_USAGE_SCANNING,
            log_root: local_data_root,
        },
        |_| true,
        force,
        move || Scanned::api(usage_kimi::scan(epoch_ms_now())),
    )
}

#[tauri::command(async)]
pub(crate) fn antigravity_usage(state: State<'_, AppState>, force: bool) -> UsageReport {
    antigravity_usage_report(&state, force)
}

fn current_antigravity_report(
    state: &State<'_, AppState>,
) -> antigravity_accounts::AntigravityAccountsReport {
    let settings = load_settings_resilient(state.settings()).document;
    let can_add = agent_program("antigravity").is_some();
    antigravity_accounts::report(
        state.config_root(),
        can_add,
        settings.antigravity_usage_enabled,
        settings.antigravity_autoswitch_mode.word(),
    )
}

#[tauri::command(async)]
pub(crate) fn antigravity_accounts(
    state: State<'_, AppState>,
) -> antigravity_accounts::AntigravityAccountsReport {
    current_antigravity_report(&state)
}

#[tauri::command(async)]
pub(crate) fn antigravity_account_usage(
    app: AppHandle,
    state: State<'_, AppState>,
    force: bool,
) -> AntigravityAccountUsageReport {
    antigravity_account_usage_report(&app, &state, force, || {
        crate::cmd::bots::emit_bots_accounts_changed(&app);
    })
}

#[tauri::command]
pub(crate) async fn antigravity_read_current_account(
    state: State<'_, AppState>,
) -> Result<antigravity_accounts::AntigravityAccountsReport, String> {
    let config = state.config_root().to_path_buf();
    let now = epoch_ms_now();
    tauri::async_runtime::spawn_blocking(move || antigravity_accounts::read_current(&config, now))
        .await
        .map_err(|error| error.to_string())??;
    Ok(current_antigravity_report(&state))
}

#[tauri::command]
pub(crate) async fn antigravity_save_current_account(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<antigravity_accounts::AntigravityAccountsReport, String> {
    let config = state.config_root().to_path_buf();
    let local = state.local_data_root().to_path_buf();
    let now = epoch_ms_now();
    let saved = tauri::async_runtime::spawn_blocking(move || {
        antigravity_accounts::save_current(&config, now)
    })
    .await
    .map_err(|error| error.to_string())??;
    remember_antigravity_pick(
        &local,
        Some(&crate::account_switch::PersonPick {
            account: saved.id,
            at_ms: now,
        }),
    );
    clear_antigravity_usage_cache(&local);
    crate::cmd::bots::emit_bots_accounts_changed(&app);
    Ok(current_antigravity_report(&state))
}

#[tauri::command]
pub(crate) async fn select_antigravity_account(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<antigravity_accounts::AntigravityAccountsReport, String> {
    let config = state.config_root().to_path_buf();
    let local = state.local_data_root().to_path_buf();
    let target = id.clone();
    let selected = tauri::async_runtime::spawn_blocking(move || {
        antigravity_accounts::select_account(&config, &target)
    })
    .await
    .map_err(|error| error.to_string())??;
    let label = selected.label();
    remember_antigravity_pick(
        &local,
        Some(&crate::account_switch::PersonPick {
            account: id,
            at_ms: epoch_ms_now(),
        }),
    );
    clear_antigravity_usage_cache(&local);
    crate::live_account_switch::on_account_switched(
        &app,
        zerocode_core::live_account_switch::LiveProvider::Google,
        Some(label.as_str()),
    );
    crate::cmd::bots::emit_bots_accounts_changed(&app);
    Ok(current_antigravity_report(&state))
}

#[tauri::command]
pub(crate) async fn remove_antigravity_account(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<antigravity_accounts::AntigravityAccountsReport, String> {
    let config = state.config_root().to_path_buf();
    let local = state.local_data_root().to_path_buf();
    let target = id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        antigravity_accounts::remove_account(&config, &target)
    })
    .await
    .map_err(|error| error.to_string())??;
    forget_antigravity_account_usage(&local, &id);
    if antigravity_person_pick(&local).is_some_and(|pick| pick.account == id) {
        remember_antigravity_pick(&local, None);
    }
    clear_antigravity_usage_cache(&local);
    crate::cmd::bots::emit_bots_accounts_changed(&app);
    Ok(current_antigravity_report(&state))
}

#[tauri::command(async)]
pub(crate) fn antigravity_login_status() -> antigravity_accounts::AntigravityLoginStatus {
    antigravity_accounts::login_status()
}

#[tauri::command]
pub(crate) async fn antigravity_login_start(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<antigravity_accounts::AntigravityLoginStatus, String> {
    let program = agent_program("antigravity")
        .ok_or_else(|| "이 기계에서 agy CLI를 찾지 못했습니다.".to_string())?;
    let config = state.config_root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        antigravity_accounts::start_login(config, Path::new(&program), move || {
            crate::cmd::bots::emit_bots_accounts_changed(&app);
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command(async)]
pub(crate) fn antigravity_login_complete(
    flow_id: String,
    pasted: String,
) -> Result<antigravity_accounts::AntigravityLoginStatus, String> {
    antigravity_accounts::complete_login(&flow_id, &pasted)
}

#[tauri::command(async)]
pub(crate) fn antigravity_login_cancel() -> antigravity_accounts::AntigravityLoginStatus {
    antigravity_accounts::cancel_login()
}

#[tauri::command(async)]
pub(crate) fn set_antigravity_usage_enabled(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<SettingsSnapshot, String> {
    let snapshot = commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::ANTIGRAVITY_USAGE_ENABLED],
        |settings| {
            settings.antigravity_usage_enabled = enabled;
            Ok(())
        },
    )?;
    if !enabled {
        clear_antigravity_usage_cache(state.local_data_root());
    }
    Ok(snapshot)
}

#[tauri::command(async)]
pub(crate) fn set_antigravity_autoswitch_mode(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    mode: zerocode_core::account_autoswitch::AutoSwitchMode,
) -> Result<SettingsSnapshot, String> {
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::ANTIGRAVITY_AUTOSWITCH_MODE],
        |settings| {
            settings.antigravity_autoswitch_mode = mode;
            Ok(())
        },
    )
}

#[tauri::command(async)]
pub(crate) fn apply_antigravity_account_switch(
    app: AppHandle,
    state: State<'_, AppState>,
    token: String,
) -> Result<AntigravityAccountUsageReport, String> {
    usage_runtime::apply_antigravity_account_switch(&app, &state, &token, || {
        crate::cmd::bots::emit_bots_accounts_changed(&app);
    })
}

#[tauri::command(async)]
pub(crate) fn codex_account_list(state: State<'_, AppState>) -> CodexAccountsReport {
    codex_accounts_report(state.config_root())
}

/// Add a Codex account by running the CLI's own login. Long, so it rides the
/// blocking pool with its own ceiling inside.
#[tauri::command]
pub(crate) async fn add_codex_account(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<CodexAccountsReport, String> {
    let program = agent_program("codex").ok_or("이 기계에서 codex를 찾지 못했습니다")?;
    let now = epoch_ms_now();
    let config = state.config_root().to_path_buf();
    let local = state.local_data_root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        codex_accounts::add_account(&config, &local, &program, now)
    })
    .await
    .map_err(|error| error.to_string())??;
    readiness_runtime::login_moved(Provider::OpenAi);
    crate::cmd::bots::emit_bots_accounts_changed(&app);
    Ok(codex_accounts_report(state.config_root()))
}

/// Whether each Codex account's login is still alive, asked of the CLI.
///
/// The Claude pair is `verify_claude_accounts` and this is the same shape for
/// the same reason: the store cannot tell a live login from a dead one, and
/// four dead logins looked perfectly connected until a terminal refused them.
/// One thread per row, off the paint path, and an empty answer when this
/// machine has no `codex` at all — a missing CLI is not a verdict about
/// anybody's credentials.
#[tauri::command]
pub(crate) async fn verify_codex_accounts(
    state: State<'_, AppState>,
) -> Result<Vec<(String, bool)>, String> {
    let rows = codex_accounts::read_store(state.config_root()).accounts;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let Some(program) = agent_program("codex") else {
        return Ok(Vec::new());
    };
    tauri::async_runtime::spawn_blocking(move || {
        let alive = |home: &str| codex_accounts::login_alive(&program, Path::new(home));
        if rows.len() == 1 {
            return rows
                .into_iter()
                .map(|row| (row.id, alive(&row.home_dir)))
                .collect();
        }
        std::thread::scope(|scope| {
            let asked: Vec<_> = rows
                .into_iter()
                .map(|row| (row.id, scope.spawn(move || alive(&row.home_dir))))
                .collect();
            asked
                .into_iter()
                .map(|(id, waiting)| (id, waiting.join().unwrap_or(false)))
                .collect()
        })
    })
    .await
    .map_err(|error| error.to_string())
}

/// Log in again into the home a Codex account already has.
///
/// The Claude pair is `relogin_claude_account`. Codex had no repair at all,
/// so a dead token's only road out was 지우기 + 계정 추가 — which takes the
/// home's carried `AGENTS.md` and every setting in it (1-g15's lesson, on the
/// other provider).
#[tauri::command]
pub(crate) async fn relogin_codex_account(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<CodexAccountsReport, String> {
    let program = agent_program("codex").ok_or("이 기계에서 codex를 찾지 못했습니다")?;
    let config = state.config_root().to_path_buf();
    let id_for_usage = id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        codex_accounts::relogin_account(&config, &program, &id)
    })
    .await
    .map_err(|error| error.to_string())??;
    forget_codex_account_usage(state.local_data_root(), &id_for_usage);
    clear_codex_usage_cache(state.local_data_root());
    readiness_runtime::login_moved(Provider::OpenAi);
    crate::cmd::bots::emit_bots_accounts_changed(&app);
    Ok(codex_accounts_report(state.config_root()))
}

/// What every Codex account switch owes the rest of the window, whoever made
/// it — a person's pick, an accepted proposal or the gauge's own move.
///
/// A pane that is already running was handed its account through `CODEX_HOME`
/// at launch, and nobody can change a running child's environment from
/// outside — so the new account is pushed to it over its channel.
fn codex_account_switched(app: &AppHandle, state: &AppState, target_account: Option<&str>) {
    readiness_runtime::login_moved(Provider::OpenAi);
    announce_account_switch(state, Provider::OpenAi);
    let app_bg = app.clone();
    let desired = target_account.map(str::to_string);
    tauri::async_runtime::spawn_blocking(move || {
        crate::live_account_switch::on_account_switched(
            &app_bg,
            zerocode_core::live_account_switch::LiveProvider::OpenAi,
            desired.as_deref(),
        );
    });
    crate::cmd::bots::emit_bots_accounts_changed(app);
}

/// Choose a Codex account, or `None` to go back to the machine's own login.
#[tauri::command]
pub(crate) async fn select_codex_account(
    app: AppHandle,
    id: Option<String>,
) -> Result<CodexAccountsReport, String> {
    let moved = app.clone();
    let target_id = id.clone();
    let report =
        tauri::async_runtime::spawn_blocking(move || -> Result<CodexAccountsReport, String> {
            let state = moved.state::<AppState>();
            let _guard = usage_runtime::lock_codex_switch_line();
            codex_accounts::select_account(
                state.config_root(),
                state.local_data_root(),
                target_id.as_deref(),
            )?;
            if let Some(ref account) = target_id {
                usage_runtime::clear_codex_switch_failure(state.config_root(), account);
            }
            let pick = target_id
                .as_ref()
                .map(|account| crate::account_switch::PersonPick {
                    account: account.clone(),
                    at_ms: epoch_ms_now(),
                });
            remember_codex_pick(state.local_data_root(), pick.as_ref());
            clear_codex_usage_cache(state.local_data_root());
            Ok(codex_accounts_report(state.config_root()))
        })
        .await
        .map_err(|error| error.to_string())??;
    let state = app.state::<AppState>();
    codex_account_switched(&app, &state, id.as_deref());
    Ok(report)
}

#[tauri::command(async)]
pub(crate) fn remove_codex_account(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<CodexAccountsReport, String> {
    codex_accounts::remove_account(state.config_root(), state.local_data_root(), &id)?;
    forget_codex_account_usage(state.local_data_root(), &id);
    if codex_person_pick(state.local_data_root()).is_some_and(|pick| pick.account == id) {
        remember_codex_pick(state.local_data_root(), None);
    }
    clear_codex_usage_cache(state.local_data_root());
    readiness_runtime::login_moved(Provider::OpenAi);
    crate::cmd::bots::emit_bots_accounts_changed(&app);
    Ok(codex_accounts_report(state.config_root()))
}

#[tauri::command(async)]
pub(crate) fn codex_account_switch_plan(state: State<'_, AppState>) -> CodexSwitchPlan {
    let mode = load_settings_resilient(state.settings())
        .document
        .codex_autoswitch_mode;
    compute_codex_plan(
        state.config_root(),
        state.local_data_root(),
        mode,
        epoch_ms_now(),
    )
}

#[tauri::command(async)]
pub(crate) fn set_codex_autoswitch_mode(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    mode: String,
) -> Result<SettingsSnapshot, String> {
    let mode = zerocode_core::account_autoswitch::AutoSwitchMode::of(&mode)
        .ok_or_else(|| format!("{mode}는 이 창이 아는 자동 전환 낱말이 아닙니다 (off|ask|auto)"))?;
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::CODEX_AUTOSWITCH_MODE],
        move |settings| {
            settings.codex_autoswitch_mode = mode;
            Ok(())
        },
    )
}

#[tauri::command(async)]
pub(crate) fn apply_codex_account_switch(
    app: AppHandle,
    state: State<'_, AppState>,
    token: String,
) -> Result<CodexSwitchPlan, String> {
    usage_runtime::apply_codex_account_switch(&state, &token, |target| {
        codex_account_switched(&app, &state, target);
    })
}

/// Log the machine's own Codex login in again — the row that names no
/// managed account. The CLI owns the browser round trip; this side waits.
#[tauri::command(async)]
pub(crate) async fn relogin_codex_login(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<CodexAccountsReport, String> {
    let program = agent_program("codex").ok_or("이 기계에서 codex를 찾지 못했습니다")?;
    tauri::async_runtime::spawn_blocking(move || codex_accounts::relogin_system(&program))
        .await
        .map_err(|error| error.to_string())??;
    readiness_runtime::login_moved(Provider::OpenAi);
    crate::cmd::bots::emit_bots_accounts_changed(&app);
    Ok(codex_accounts_report(state.config_root()))
}

/// Log the machine's own Codex login out, through `codex logout`.
#[tauri::command(async)]
pub(crate) fn logout_codex_login(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<CodexAccountsReport, String> {
    let program = agent_program("codex").ok_or("이 기계에서 codex를 찾지 못했습니다")?;
    codex_accounts::logout_system(&program)?;
    readiness_runtime::login_moved(Provider::OpenAi);
    crate::cmd::bots::emit_bots_accounts_changed(&app);
    Ok(codex_accounts_report(state.config_root()))
}

/// How this machine names each row's CLI, asked ONCE for the whole card:
/// the catalog's own detection for a catalog agent (a machine may have it
/// under an alias, and the scan already knows which name answered), and a
/// walk of the launch PATH for the two CLIs the catalog does not know.
///
/// Once, because the catalog scan walks PATH for every agent it knows: the
/// card asking it per row made thirty scans of the same PATH.
fn cli_login_programs() -> impl Fn(&cli_login::CliLogin) -> Option<String> {
    let detected: HashMap<&'static str, String> = detected_agents(false)
        .into_iter()
        .filter(|found| found.installed)
        .filter_map(|found| Some((found.id, found.found_as?)))
        .collect();
    let path = shell_path::launch_path();
    move |row| match row.cli {
        cli_login::Cli::Agent => detected.get(row.agent).cloned(),
        cli_login::Cli::Own { program, .. } => {
            zerocode_core::agent::resolve_on_path(path.as_deref(), program)
                .map(|_| program.to_string())
        }
    }
}

/// The CLI login card: every provider whose own CLI signs itself in, as this
/// machine stands (`cli_login::CLI_LOGINS`). Read live off the witness files
/// and the CLIs' own status commands; nothing here writes.
#[tauri::command(async)]
pub(crate) fn cli_login_list() -> cli_login::Report {
    cli_login::report(&cli_login_programs(), epoch_ms_now())
}

/// Sign a provider's login in through its headless verb — the CLI's own
/// browser round trip in the row's home, this side waiting for the witness.
/// Long, so it rides the blocking pool with the runner's ceiling inside. A
/// TUI row is refused by the table itself: its road is the pane's, and the
/// window walks it with `cli_login_wait`.
#[tauri::command]
pub(crate) async fn cli_login_start(
    app: AppHandle,
    agent: String,
) -> Result<cli_login::Report, String> {
    let row = cli_login::row(&agent)
        .ok_or_else(|| format!("{agent}은(는) 로그인 표에 없는 에이전트입니다"))?;
    let program = cli_login_programs()(row)
        .ok_or_else(|| format!("이 기계에서 {}을(를) 찾지 못했습니다", row.agent))?;
    tauri::async_runtime::spawn_blocking(move || {
        cli_login::login_headless(row, &program, epoch_ms_now())
    })
    .await
    .map_err(|error| error.to_string())??;
    readiness_runtime::invalidate(row.agent);
    crate::cmd::bots::emit_bots_accounts_changed(&app);
    Ok(cli_login::report(&cli_login_programs(), epoch_ms_now()))
}

/// Sign a provider's login out through its headless verb. The CLI removes
/// its own credential; the witness is the verdict.
#[tauri::command]
pub(crate) async fn cli_login_logout(
    app: AppHandle,
    agent: String,
) -> Result<cli_login::Report, String> {
    let row = cli_login::row(&agent)
        .ok_or_else(|| format!("{agent}은(는) 로그인 표에 없는 에이전트입니다"))?;
    let program = cli_login_programs()(row)
        .ok_or_else(|| format!("이 기계에서 {}을(를) 찾지 못했습니다", row.agent))?;
    tauri::async_runtime::spawn_blocking(move || {
        cli_login::logout_headless(row, &program, epoch_ms_now())
    })
    .await
    .map_err(|error| error.to_string())??;
    readiness_runtime::invalidate(row.agent);
    crate::cmd::bots::emit_bots_accounts_changed(&app);
    Ok(cli_login::report(&cli_login_programs(), epoch_ms_now()))
}

/// Baselines taken for a wait that has not begun — the pane roads take one
/// BEFORE they open the CLI, so a session renewed on start is still a change
/// when the watch begins (t-7170 R2). What a number stands for — one row,
/// one file, one attempt, taken out once — is the store's own rule
/// (`cli_login::Baselines`); the login text a baseline holds never leaves
/// this process.
fn cli_login_baselines() -> &'static Mutex<cli_login::Baselines> {
    static HELD: OnceLock<Mutex<cli_login::Baselines>> = OnceLock::new();
    HELD.get_or_init(|| Mutex::new(cli_login::Baselines::default()))
}

/// Take a provider's witness as it stands now, before the window runs the
/// CLI: the number answered names the baseline `cli_login_wait` compares
/// against. `None` for a row proven by no file, which has nothing to
/// snapshot — the wait on such a row asks its own question. A file that
/// could not be read is an error, and the window runs nothing on one
/// (t-7170 R2c).
#[tauri::command(async)]
pub(crate) fn cli_login_witness(agent: String) -> Result<Option<u64>, String> {
    let row = cli_login::row(&agent)
        .ok_or_else(|| format!("{agent}은(는) 로그인 표에 없는 에이전트입니다"))?;
    cli_login::hold_witness(cli_login_baselines(), row, epoch_ms_now())
}

/// Let a baseline go without waiting on it — the run it was taken for would
/// not start, so no wait is coming. A number nobody holds is nothing to do.
#[tauri::command(async)]
pub(crate) fn cli_login_witness_drop(witness: u64) {
    cli_login::witness_drop(cli_login_baselines(), witness);
}

/// Watch a provider's witness until it holds a login (`signed_in`) or stops
/// holding one — the TUI roads, after the window has opened the CLI in one
/// of its panes and typed the row's command. Long: a person is reading a
/// device code off one screen and typing it into another. `witness` is the
/// number `cli_login_witness` answered before the run, and the store it
/// names decides whether it may be compared against at all (t-7170 R2b):
/// a number it refuses ends this wait there.
#[tauri::command]
pub(crate) async fn cli_login_wait(
    app: AppHandle,
    agent: String,
    signed_in: bool,
    witness: Option<u64>,
) -> Result<cli_login::Report, String> {
    let row = cli_login::row(&agent)
        .ok_or_else(|| format!("{agent}은(는) 로그인 표에 없는 에이전트입니다"))?;
    // The CLI, when the machine has it: a row proven by a status command
    // asks it; a row proven by a file needs nobody.
    let program = cli_login_programs()(row);
    tauri::async_runtime::spawn_blocking(move || {
        cli_login::wait(
            cli_login_baselines(),
            row,
            program.as_deref(),
            signed_in,
            witness,
            epoch_ms_now(),
        )
    })
    .await
    .map_err(|error| error.to_string())??;
    readiness_runtime::invalidate(row.agent);
    crate::cmd::bots::emit_bots_accounts_changed(&app);
    Ok(cli_login::report(&cli_login_programs(), epoch_ms_now()))
}

#[tauri::command(async)]
pub(crate) fn claude_accounts(state: State<'_, AppState>) -> AccountsReport {
    accounts_report(state.config_root(), state.local_data_root())
}

/// Add an account by running the CLI's own login.
///
/// Long — it opens a browser and waits for a person — so it rides the blocking
/// pool with its own five-minute ceiling inside.
#[tauri::command]
pub(crate) async fn add_claude_account(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<AccountsReport, String> {
    let program = claude_program().ok_or("이 기계에서 claude를 찾지 못했습니다")?;
    let now = epoch_ms_now();
    let config = state.config_root().to_path_buf();
    let local = state.local_data_root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        accounts::add_account(&config, &local, &program, now)?;
        // The account was just born; its settings.json must carry the hook
        // BEFORE anything launches under it. Waiting for the next boot's
        // reconcile is exactly the by-hand gap that was reported ("사용자가
        // 실제로 설치하면 자동으로 되야하는데") — the person who adds an
        // account and immediately launches would get a silent agent.
        hooks::reconcile(&config, &local, &installed_agent_slugs());
        Ok::<(), String>(())
    })
    .await
    .map_err(|error| error.to_string())??;
    readiness_runtime::login_moved(Provider::Anthropic);
    crate::cmd::bots::emit_bots_accounts_changed(&app);
    Ok(accounts_report(
        state.config_root(),
        state.local_data_root(),
    ))
}

/// What the CLI said of one account's login, as the window reads it — three
/// words in a row: the account's id, whether the CLI called the login alive
/// (`None` when it could not be asked), and the whole days left when the CLI
/// names the day a stored sign-in ends and that day is near
/// ([`accounts::login_days_left`]).
type LoginVerdict = (String, Option<bool>, Option<u32>);

/// Every account's login, checked against the CLI itself (1-g17).
///
/// The settings panel calls this AFTER painting from the store: the rows
/// appear instantly from what the files say, and the truth about the tokens
/// arrives a moment later and repaints the dead ones. Concurrent because the
/// answer is per-directory and a person with four accounts should not wait
/// four times for one.
///
/// Each row answers a [`LoginVerdict`], so an account nobody is using says it
/// is about to lapse before a switch lands on it dead.
#[tauri::command]
pub(crate) async fn verify_claude_accounts(
    state: State<'_, AppState>,
) -> Result<Vec<LoginVerdict>, String> {
    let rows = accounts::read_store(state.config_root()).accounts;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let Some(program) = claude_program() else {
        return Ok(rows.into_iter().map(|row| (row.id, None, None)).collect());
    };
    let config = state.config_root().to_path_buf();
    let now = epoch_ms_now();
    tauri::async_runtime::spawn_blocking(move || {
        let results = if rows.len() == 1 {
            vec![accounts::probe_login(
                &program,
                Path::new(&rows[0].config_dir),
                now,
            )]
        } else {
            std::thread::scope(|scope| {
                let asked: Vec<_> = rows
                    .iter()
                    .map(|row| {
                        let program = &program;
                        scope.spawn(move || {
                            accounts::probe_login(program, Path::new(&row.config_dir), now)
                        })
                    })
                    .collect();
                asked
                    .into_iter()
                    .map(|waiting| waiting.join().unwrap_or_default())
                    .collect::<Vec<_>>()
            })
        };
        let observations = rows
            .iter()
            .zip(&results)
            .map(|(row, (_, identity, _))| (row.clone(), identity.clone()))
            .collect::<Vec<_>>();
        accounts::observe_identities(&config, &observations)?;
        Ok(rows
            .into_iter()
            .zip(results)
            .map(|(row, (alive, _, days_left))| (row.id, alive, days_left))
            .collect())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Resolve a changed Claude organization only after the row's explicit choice.
#[tauri::command]
pub(crate) async fn resolve_claude_account_identity(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    choice: String,
) -> Result<AccountsReport, String> {
    let config = state.config_root().to_path_buf();
    let local = state.local_data_root().to_path_buf();
    let resolved = id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        accounts::resolve_identity(&config, &local, &id, &choice, epoch_ms_now())
    })
    .await
    .map_err(|error| error.to_string())??;
    // Both readings were about the login the row named before: the
    // selected gauge's, and the account's own (astra R6).
    forget_claude_usage(state.local_data_root());
    forget_claude_account_usage(state.local_data_root(), &resolved);
    announce_account_switch(&state, zerocode_core::account::Provider::Anthropic);
    crate::cmd::bots::emit_bots_accounts_changed(&app);
    Ok(accounts_report(
        state.config_root(),
        state.local_data_root(),
    ))
}

/// Log in again into the account's own directory (1-g15).
///
/// Blocking and long — a browser is waiting for a person — so it goes on the
/// pool like the add road does.
#[tauri::command]
pub(crate) async fn relogin_claude_account(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<AccountsReport, String> {
    let program = claude_program().ok_or("이 기계에서 claude를 찾지 못했습니다")?;
    let config = state.config_root().to_path_buf();
    let id_for_usage = id.clone();
    tauri::async_runtime::spawn_blocking(move || accounts::relogin_account(&config, &program, &id))
        .await
        .map_err(|error| error.to_string())??;
    // The scan's verdict was about the credentials that just changed — the
    // selected gauge's, and this account's own reading (t-7538).
    forget_claude_usage(state.local_data_root());
    forget_claude_account_usage(state.local_data_root(), &id_for_usage);
    readiness_runtime::login_moved(Provider::Anthropic);
    crate::cmd::bots::emit_bots_accounts_changed(&app);
    Ok(accounts_report(
        state.config_root(),
        state.local_data_root(),
    ))
}

/// The person's pick. The one switch road (`account_switch::switch_by_person`):
/// the verified selection, the zo panes' login reload, one `account_switched`
/// receipt `by: person` — and the Claude workers left on another account
/// follow it, between turns now and at work when their turn ends (t-46106).
/// Selection and verified runtime materialization have completed before the
/// UI receives success, so the next worker and the usage bar cannot observe
/// different accounts.
#[tauri::command]
pub(crate) async fn select_claude_account(
    app: AppHandle,
    id: String,
) -> Result<AccountsReport, String> {
    person_switched(app, Some(id)).await
}

/// Back to this machine's own Claude login — the original's 「시스템 기본값」 row.
/// The same road as a pick, to the login no store holds.
#[tauri::command]
pub(crate) async fn use_system_claude_login(app: AppHandle) -> Result<AccountsReport, String> {
    person_switched(app, None).await
}

async fn person_switched(app: AppHandle, to: Option<String>) -> Result<AccountsReport, String> {
    let moved = app.clone();
    let applied = tauri::async_runtime::spawn_blocking(
        move || -> Result<crate::account_switch::Applied, String> {
            let state = moved.state::<AppState>();
            let window = TeamWindow { app: moved.clone() };
            let applied = crate::account_switch::switch_by_person(
                &window,
                &crate::account_switch::WindowDoors { state: &state },
                to.as_deref(),
                epoch_ms_now(),
            )?;
            crate::live_account_switch::on_account_switched(
                &moved,
                zerocode_core::live_account_switch::LiveProvider::Anthropic,
                to.as_deref(),
            );
            Ok(applied)
        },
    )
    .await
    .map_err(|error| error.to_string())??;
    crate::cmd::bots::emit_bots_accounts_changed(&app);
    let state = app.state::<AppState>();
    let mut report = accounts_report(state.config_root(), state.local_data_root());
    // The pick happened; a receipt the ledger refused is said with it, not
    // dropped here (astra R4) — the journal keeps it owed.
    report.switch_unrecorded = applied.receipt_error;
    // And what became of the panes on the account it left (t-46106) — said
    // beside the list, in the toast's four counts.
    report.switched = Some(applied.census);
    Ok(report)
}

#[tauri::command(async)]
pub(crate) fn remove_claude_account(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<AccountsReport, String> {
    accounts::remove_account(state.config_root(), state.local_data_root(), &id)?;
    forget_claude_account_usage(state.local_data_root(), &id);
    readiness_runtime::login_moved(Provider::Anthropic);
    crate::cmd::bots::emit_bots_accounts_changed(&app);
    Ok(accounts_report(
        state.config_root(),
        state.local_data_root(),
    ))
}

/* ---- this machine's Google login ----------------------------------------
 *
 * The third provider with a card in 설정 > AI 제공자 계정, and the only one
 * whose login this window makes ITSELF. Claude and Codex both have a CLI that
 * owns their browser round trip, so those cards spawn it and wait; Google has
 * no such CLI here — zo does its own `zo login google` — so the window runs
 * the OAuth flow ([`google_login`]) and writes the result into the file zo
 * reads. One login, shared: the Antigravity gauge and zo both use it.
 *
 * Two commands rather than one because the CONSENT SCREEN belongs on this
 * surface: `google_login_start` binds the loopback seat and hands back the
 * URL, the window opens it in its own browser tab, and
 * `google_login_finish` waits for the redirect. The secondary 「시스템
 * 브라우저에서 열기」 needs no command of its own — the window still holds
 * that URL and `open_url` already exists for exactly this.
 */

/// One sign-in in flight. `flow` is taken by the waiting road; the flag stays
/// so 취소 can reach a wait that has already started.
struct GoogleLoginAttempt {
    flow: Option<google_login::Flow>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
}

fn google_login_attempt() -> &'static Mutex<Option<GoogleLoginAttempt>> {
    static ATTEMPT: OnceLock<Mutex<Option<GoogleLoginAttempt>>> = OnceLock::new();
    ATTEMPT.get_or_init(|| Mutex::new(None))
}

/// Give up whatever attempt is in flight: the flag for a wait that has begun,
/// and the entry itself so a listener nobody is waiting on frees its port.
fn abandon_google_login() {
    if let Some(attempt) = google_login_attempt()
        .lock()
        .ok()
        .and_then(|mut held| held.take())
    {
        attempt
            .cancelled
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// What a finished sign-in leaves behind.
enum GoogleLoginOutcome {
    /// 취소 — not a failure, and it must not be dressed as one.
    Cancelled,
    /// Signed in, with the name the login belongs to when Google would say.
    SignedIn(Option<String>),
}

/// The card's whole reading: the store's word plus the name cached at
/// sign-in. No network — a card repaints on every settings open.
fn google_standing(state: &State<'_, AppState>) -> google_login::Standing {
    let email = load_settings_resilient(state.settings())
        .document
        .google_account_email;
    google_login::standing(
        google_login::credentials_path().as_deref(),
        Some(email),
        epoch_ms_now(),
    )
}

#[tauri::command(async)]
pub(crate) fn google_account(state: State<'_, AppState>) -> google_login::Standing {
    google_standing(&state)
}

/// Bind the loopback seat and say where the person consents.
///
/// A second press replaces the first attempt rather than failing beside it:
/// the seat is a FIXED port, so two live attempts cannot both hold it, and the
/// one a person just asked for is the one they meant.
#[tauri::command]
pub(crate) async fn google_login_start() -> Result<String, String> {
    abandon_google_login();
    // The bind waits, briefly, for a seat an abandoned attempt is still
    // holding — so it belongs on the blocking pool rather than on the thread
    // answering commands.
    let flow = tauri::async_runtime::spawn_blocking(google_login::Flow::open)
        .await
        .map_err(|error| error.to_string())??;
    let url = flow.consent_url();
    *google_login_attempt()
        .lock()
        .map_err(|_| "로그인 상태를 읽지 못했습니다")? = Some(GoogleLoginAttempt {
        flow: Some(flow),
        cancelled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    });
    Ok(url)
}

/// Wait for Google's redirect, save the login, and read who arrived.
///
/// Long — a person is at a consent screen — so the wait rides the blocking
/// pool with its own five-minute ceiling inside. The name is asked for HERE,
/// once, and cached in this window's settings: the card paints on every
/// settings open and a network round trip per paint is not a name worth
/// having.
#[tauri::command]
pub(crate) async fn google_login_finish(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
) -> Result<google_login::Standing, String> {
    let (flow, cancelled) = {
        let mut held = google_login_attempt()
            .lock()
            .map_err(|_| "로그인 상태를 읽지 못했습니다")?;
        let attempt = held.as_mut().ok_or("진행 중인 Google 로그인이 없습니다")?;
        let flow = attempt
            .flow
            .take()
            .ok_or("이미 기다리고 있는 로그인입니다")?;
        (flow, Arc::clone(&attempt.cancelled))
    };
    let path = google_login::credentials_path().ok_or("홈 폴더를 찾지 못했습니다")?;
    let now = epoch_ms_now();
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        let Some(held) = flow.wait(&cancelled, now)? else {
            return Ok(GoogleLoginOutcome::Cancelled);
        };
        google_login::save(&path, &held)?;
        let name = google_login::usable_token(&held, now)
            .and_then(|token| google_login::email_of(&token, now));
        Ok::<_, String>(GoogleLoginOutcome::SignedIn(name))
    })
    .await
    .map_err(|error| error.to_string());
    abandon_google_login();
    match outcome? {
        // Nothing was written, so nothing is forgotten either — the previous
        // login (if any) is still exactly as it was.
        Ok(GoogleLoginOutcome::Cancelled) => {}
        Ok(GoogleLoginOutcome::SignedIn(name)) => {
            let name = name.unwrap_or_default();
            announce_google_login(&state, Some(name.as_str()));
            let remembered = remember_google_account(&app, &webview, &state, name);
            crate::cmd::bots::emit_bots_accounts_changed(&app);
            remembered?;
            crate::summon_lineup::force_refresh();
        }
        Err(error) => return Err(error),
    }
    Ok(google_standing(&state))
}

/// Give up a sign-in the person no longer wants. Answers even when nothing is
/// in flight: the button is pressed against a screen, not against a lock.
#[tauri::command(async)]
pub(crate) fn cancel_google_login() {
    abandon_google_login();
}

/// Take this machine's Google login off file.
///
/// Only this one key goes: zo keeps its Anthropic and OpenAI logins, its
/// adapter keys and its MCP tokens in the same file, and a logout here must
/// not be a logout there. The cached name goes with it — a name with no login
/// behind it is a card claiming somebody is signed in.
#[tauri::command]
pub(crate) async fn google_logout(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
) -> Result<google_login::Standing, String> {
    abandon_google_login();
    let path = google_login::credentials_path().ok_or("홈 폴더를 찾지 못했습니다")?;
    tauri::async_runtime::spawn_blocking(move || google_login::clear(&path))
        .await
        .map_err(|error| error.to_string())??;
    let remembered = remember_google_account(&app, &webview, &state, String::new());
    crate::cmd::bots::emit_bots_accounts_changed(&app);
    remembered?;
    crate::summon_lineup::force_refresh();
    Ok(google_standing(&state))
}

/// Cache — or forget — the name this login belongs to.
fn remember_google_account(
    app: &AppHandle,
    webview: &tauri::Webview,
    state: &State<'_, AppState>,
    email: String,
) -> Result<(), String> {
    commit_setting(
        app,
        webview,
        state,
        &[setting_key::GOOGLE_ACCOUNT_EMAIL],
        |settings| {
            settings.google_account_email = email;
            Ok(())
        },
    )
    .map(|_| ())
}
