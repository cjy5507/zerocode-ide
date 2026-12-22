//! The Claude account switch the window makes by itself (t-7538): read every
//! managed account's own gauge, ask the core table which account the next
//! launch should run as, and — for a worker standing at its quota wall —
//! seat the SAME worker again on the new account with its conversation,
//! model, effort and ledger seat intact.
//!
//! Three roads, one policy, one line. The person's picker
//! ([`switch_by_person`]) moves the default and writes the pick down
//! ([`PersonPick`], t-78096): the beat leaves that account until its wall,
//! across a restart, and the pick ends when any other road moves the
//! default. The beat's proposal (`ask`) is
//! a [`SwitchPlan`] the window shows and the person accepts BY TOKEN — an
//! acceptance for a proposal that has since changed is refused, not
//! re-aimed. The beat's own move (`auto`) applies the same plan without
//! asking. All three hold [`SWITCH_LINE`], so two windows, or a press and a
//! beat, converge on one default move and one move per pane.
//!
//! A pane moves for one of two reasons. A WALLED pane moves when its two
//! wall witnesses the ledger has written down are still seen at the moment
//! of the move (astra R2). Every other worker pane FOLLOWS the default
//! (t-46106): when any road moves the default, the Claude workers left on
//! another account move with it — one between turns at once, one at work
//! at the first end of its turn, never mid-turn — and a pane the person
//! took over, or that no worker holds, keeps its login and is counted as
//! the person's. Before, the default moved alone: on 2026-10-11 a near-limit
//! switch left seven workers on the old login at 97–98%, and only a window
//! restart brought them over. A pane the table keeps from the landing only
//! because the landing has no room for its model waits instead, owed its
//! move, and follows once a newer reading of the landing has room
//! (t-124254): the default the person picked, reached late — the window
//! picks no account for it.
//!
//! Both kinds move by the restore road a window restart already uses — the
//! ledger rests the worker, the pane closes and its process group is gone,
//! `reseat_one_in_line` opens the new pane with `--resume` — all in the
//! restore line, so neither another restore nor the grace can walk the
//! worker between its rest and its new pane. The program in the pane is
//! written on the worker's row by the rest itself, before the close, and
//! every road that would open the conversation again waits until a look
//! sees that program gone (R3) — the ledger holds it, so neither a window
//! that restarts nor a journal that could not be written lets it go.
//!
//! Every effect is written down before it happens and stays written down
//! until the ledger has accepted its receipt ([`JournalBook`], R4): a
//! refused receipt, a window that dies halfway, a second switch on top of
//! an unfinished one — none of them loses what happened.
//!
//! What never happens here: a credential is not read (the account store's
//! ids and the usage cache's numbers are the only inputs), an email is not
//! written (refusals name the account id), a pane is not closed before the
//! ledger has agreed to rest its worker, a conversation is never started
//! empty in place of the one the pane had, and a model, effort or
//! permission mode the pane's transcript does not say is never filled in
//! from the summons (R5).

use super::*;
use crate::agent_teams::{Host, PaneExit, PaneLogin};
use zerocode_core::LaunchOverride;
use zerocode_core::account_autoswitch::{
    ACCOUNT_AUTOSWITCH, AccountGauge, AutoSwitchMode, Decision, Fitness, Question, SwitchReason,
    best_candidate, decide, fitness_table, has_room_for, judge_follower, judge_pane,
};
use zerocode_core::orchestration::{
    AccountMove, AccountSwitchReceipt, RestCause, SwitchRest, WorkerState,
};

/// Every switch and every reading-back of a journal, one at a time.
static SWITCH_LINE: Mutex<()> = Mutex::new(());

/// The receipt's `by` for the settings picker — the one road that asks no
/// setting, and whose following panes do not either (t-46106).
const PERSON: &str = "person";

/// Runs `act` only while no switch holds [`SWITCH_LINE`], and answers `None`
/// when one does (t-39771).
///
/// The two buttons on a quota-wall chip end or type at a worker the beat may
/// be moving to another account at that very moment: a press and a move
/// converge on one outcome by standing in the same line. It is a `try_lock`,
/// never a wait — a move can take seconds and holds the ledger and the host
/// inside it, and a press that queued behind it would answer a wall that has
/// since been left. The caller says "a move is in flight" and the person asks
/// again.
pub(crate) fn unless_switching<T>(act: impl FnOnce() -> T) -> Option<T> {
    let _line = match SWITCH_LINE.try_lock() {
        Ok(line) => line,
        Err(std::sync::TryLockError::Poisoned(line)) => line.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return None,
    };
    Some(act())
}

/// The line held the way a switch holds it for the seconds a move takes —
/// for a test that presses at a quota wall in the middle of one.
#[cfg(test)]
pub(crate) fn hold_switch_line() -> std::sync::MutexGuard<'static, ()> {
    SWITCH_LINE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
thread_local! {
    /// How often this thread asked the table to choose the default
    /// (`decide`, t-124254) — what a test reads to show that a pane which
    /// follows the person's pick late never has the window choose for it.
    static DECIDED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How often this thread read the switch journal off the disk
    /// (t-124254) — what a test reads to show that a beat over a move
    /// waiting for its landing's room reads nothing until a reading moves.
    static BOOK_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// [`DECIDED`] on the calling thread.
#[cfg(test)]
pub(crate) fn decided_on_this_thread() -> usize {
    DECIDED.with(std::cell::Cell::get)
}

/// [`BOOK_READS`] on the calling thread.
#[cfg(test)]
pub(crate) fn book_reads_on_this_thread() -> usize {
    BOOK_READS.with(std::cell::Cell::get)
}

/// The cooldown's clocks for one provider's logins. Window memory: a restart
/// ends the cooldown, which is the same answer the gauges give (they are read
/// again at boot).
#[derive(Clone, Default)]
pub(crate) struct SwitchClocks {
    /// When the default last moved.
    pub(crate) last_switch_ms: Option<i64>,
    /// Accounts a switch failed to select, and when, so the next beat does not
    /// pick the same failing candidate again (astra B2) — bounded by the
    /// cooldown, like the switch itself.
    pub(crate) failures: HashMap<String, i64>,
}

/// The clocks kept beside `pick_file`, the file one provider's pick is written
/// in under one data root.
pub(crate) fn switch_clocks<T>(pick_file: &Path, visit: impl FnOnce(&mut SwitchClocks) -> T) -> T {
    static HELD: std::sync::OnceLock<Mutex<HashMap<PathBuf, SwitchClocks>>> =
        std::sync::OnceLock::new();
    let mut held = HELD
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    visit(held.entry(pick_file.to_path_buf()).or_default())
}

/// What a plan is made of, read by the caller — the window reads its own
/// settings, store, caches and clocks; a test hands its own.
pub(crate) struct Situation {
    pub(crate) mode: AutoSwitchMode,
    pub(crate) active: Option<String>,
    pub(crate) gauges: Vec<AccountGauge>,
    /// When the default last moved — the cooldown's clock.
    pub(crate) last_switch_ms: Option<i64>,
    /// Accounts a select refused, and when — left out for one cooldown.
    pub(crate) failures: Vec<(String, i64)>,
    /// Which login every managed account is right now — its store and its
    /// identity, by id (`claude_login_key`). The plan's token names them,
    /// so a yes given while an id named one login is refused once it names
    /// another (astra R6); never shown, never written.
    pub(crate) logins: Vec<(String, String)>,
    /// The workers a switch's journal still owes a move to the default
    /// ([`owed_followers`], t-46106) — what the plan's census says of a pane
    /// left on another account: moving, or left.
    pub(crate) owed: Vec<String>,
    /// The ones among `owed` whose landing had no room for them when last
    /// asked (t-124254): nothing moves them until a newer reading has room,
    /// and the census says they stay where they are.
    pub(crate) waiting: Vec<String>,
    /// The account the person picked themselves, and when ([`person_pick`],
    /// t-78096) — read off the disk at every look, so a restart keeps it.
    pub(crate) picked: Option<PersonPick>,
    pub(crate) now_ms: i64,
}

/// The person's own pick of the default (t-78096): which account, and the
/// moment. While the default is still this account, the beat leaves it
/// until its wall; any other road that moves the default ends it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PersonPick {
    pub(crate) account: String,
    pub(crate) at_ms: i64,
}

fn pick_file(dir: &Path) -> PathBuf {
    dir.join(app_paths::artifact_file::CLAUDE_ACCOUNT_PICK)
}

/// The pick written down in `file`, when one is. A file that is missing or
/// cannot be read is no pick: the beat judges the default as it would any
/// account, and invents nothing.
pub(crate) fn read_pick(file: &Path) -> Option<PersonPick> {
    let text = std::fs::read_to_string(file).ok()?;
    serde_json::from_str(&text).ok()
}

/// Write the person's pick down — or take it away, for `None`: a pick of
/// the machine's own login, or a default some other road moved.
pub(crate) fn write_pick(file: &Path, pick: Option<&PersonPick>) -> Result<(), String> {
    let Some(pick) = pick else {
        return remove_if_present(file, "고른 계정 기록을");
    };
    let text = serde_json::to_string_pretty(pick).map_err(|why| why.to_string())?;
    durable_file::replace_bytes(file, text.as_bytes())
        .map(|_| ())
        .map_err(|why| format!("고른 계정을 적지 못했습니다: {why}"))
}

/// End the pick when it names `account`, an account that has left the store
/// (t-80303); a pick of another account stays. The file is ignored once the
/// default is not its account, but it should not wait on disk for the day an
/// id and the default meet again.
pub(crate) fn end_pick_of(file: &Path, account: &str) -> Result<(), String> {
    match read_pick(file) {
        Some(pick) if pick.account == account => write_pick(file, None),
        _ => Ok(()),
    }
}

/// [`read_pick`] for Claude.
pub(crate) fn person_pick(dir: &Path) -> Option<PersonPick> {
    read_pick(&pick_file(dir))
}

/// [`write_pick`] for Claude.
pub(crate) fn remember_pick(dir: &Path, pick: Option<&PersonPick>) -> Result<(), String> {
    write_pick(&pick_file(dir), pick)
}

/// [`end_pick_of`] for Claude.
pub(crate) fn forget_pick_of(dir: &Path, account: &str) -> Result<(), String> {
    end_pick_of(&pick_file(dir), account)
}

/// A file taken away, one that is not there being as good: `what` (with its
/// particle) names it in the refusal when the disk will not let it go.
fn remove_if_present(path: &Path, what: &str) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Err(why) if why.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{what} 지우지 못했습니다: {why}"))
        }
        _ => Ok(()),
    }
}

/// The doors a switch walks through: everything it does to the world
/// besides the ledger and the panes.
pub(crate) trait SwitchDoors {
    /// The mode, the selected account and every managed account's gauge,
    /// read now.
    fn situation(&self, now_ms: i64) -> Result<Situation, String>;
    /// Select `to` — `None` for the machine's own login — through the
    /// verified road: the probe, the materialization, the rollback on
    /// refusal. Either the next launch runs as `to`, or nothing moved.
    fn select(&self, to: Option<&str>) -> Result<(), String>;
    /// What follows a selection: the selected gauge forgotten, readiness
    /// told, the zo panes' logins reloaded (t-5777) — and the cooldown's
    /// clock set.
    fn selected(&self, at_ms: i64);
    /// A select of `to` was refused: the next plans leave it out for one
    /// cooldown rather than pick the same failing account every beat.
    fn select_refused(&self, to: &str, at_ms: i64);
    /// The launch overrides a relaunch reads.
    fn overrides(&self) -> Vec<(String, LaunchOverride)>;
    /// Where the switch journal lives.
    fn journal_dir(&self) -> PathBuf;
    /// One line in the window's log.
    fn log(&self, line: &str);
    /// The clock a pane's move is committed by — the moment of use, after
    /// the selection and the checks, never the moment the plan was read.
    fn now_ms(&self) -> i64;
    /// A count that moves whenever any managed account's reading lands or
    /// leaves (t-124254) — read off memory, never the disk: what the beat
    /// compares before it looks at a move that waits for its landing's room.
    fn readings_seen(&self) -> u64;
    /// One receipt in the ledger's own voice. `Ok(false)` is a receipt no
    /// run is concerned with, or one already written (its key); `Err` is a
    /// ledger that refused, and the journal keeps the receipt owed.
    fn record(&self, receipt: AccountSwitchReceipt, now_ms: i64) -> Result<bool, String> {
        crate::orchestration::record_account_switch(receipt, now_ms)
    }
}

/// The window's own doors.
pub(crate) struct WindowDoors<'a> {
    pub(crate) state: &'a AppState,
}

impl SwitchDoors for WindowDoors<'_> {
    fn situation(&self, now_ms: i64) -> Result<Situation, String> {
        let config_root = self.state.config_root();
        // A settings file that cannot be read says nothing about what the
        // person allowed, so the beat takes the answer that moves nothing —
        // and the person's own pick, which does not ask the setting, still
        // works.
        let mode = match load_settings(self.state.settings()) {
            Ok(loaded) => loaded.document.claude_autoswitch_mode,
            Err(why) => {
                self.log(&format!(
                    "account-switch: settings unreadable, the beat stands off: {why}"
                ));
                AutoSwitchMode::Off
            }
        };
        let store = accounts::read_store(config_root);
        let owed = owed_panes(&self.journal_dir());
        let clocks = switch_clocks(&pick_file(&self.journal_dir()), |held| held.clone());
        Ok(Situation {
            mode,
            active: zerocode_core::active_account(&store.accounts, &store.selection)
                .map(|account| account.id.clone()),
            gauges: claude_account_gauges_of(&store, self.state.local_data_root()),
            last_switch_ms: clocks.last_switch_ms,
            failures: clocks.failures.into_iter().collect(),
            logins: store
                .accounts
                .iter()
                .map(|account| (account.id.clone(), claude_login_key(account)))
                .collect(),
            owed: owed.iter().map(|pane| pane.worker.clone()).collect(),
            waiting: owed
                .iter()
                .filter(|pane| pane.waits_for_room())
                .map(|pane| pane.worker.clone())
                .collect(),
            picked: person_pick(&self.journal_dir()),
            now_ms,
        })
    }

    fn readings_seen(&self) -> u64 {
        claude_account_readings_seen()
    }

    fn select(&self, to: Option<&str>) -> Result<(), String> {
        let config_root = self.state.config_root();
        match to {
            Some(id) => {
                let program = claude_program().ok_or("이 기계에서 claude를 찾지 못했습니다")?;
                accounts::select_account(config_root, &program, id).map(|_| ())
            }
            None => accounts::use_system_default(config_root).map(|_| ()),
        }
    }

    fn selected(&self, at_ms: i64) {
        forget_claude_usage(self.state.local_data_root());
        readiness_runtime::login_moved(zerocode_core::account::Provider::Anthropic);
        announce_account_switch(self.state, zerocode_core::account::Provider::Anthropic);
        switch_clocks(&pick_file(&self.journal_dir()), |held| {
            held.last_switch_ms = Some(at_ms);
        });
    }

    fn select_refused(&self, to: &str, at_ms: i64) {
        switch_clocks(&pick_file(&self.journal_dir()), |held| {
            held.failures.insert(to.to_string(), at_ms);
        });
    }

    fn overrides(&self) -> Vec<(String, LaunchOverride)> {
        stored_launch_overrides(self.state.settings())
            .unwrap_or_default()
            .into_iter()
            .collect()
    }

    fn journal_dir(&self) -> PathBuf {
        self.state.local_data_root().to_path_buf()
    }

    fn log(&self, line: &str) {
        note_window_event(self.state.local_data_root(), line);
    }

    fn now_ms(&self) -> i64 {
        epoch_ms_now()
    }
}

/// Returns account IDs currently held by live IDE workers that must not have
/// the shared runtime home rotated underneath them during Bot failover.
pub(crate) fn blocked_ide_worker_accounts(
    state: &AppState,
    provider: zerocode_core::bots::BotProvider,
) -> Vec<String> {
    let mut blocked = Vec::new();
    match provider {
        zerocode_core::bots::BotProvider::Claude => {
            let seated = crate::orchestration::claude_workers_seated();
            if !seated.is_empty() {
                let pane_accounts = state.pane_accounts();
                for seat in &seated {
                    if let Some(login) = pane_accounts.get(&seat.term)
                        && !blocked.contains(&login.account)
                    {
                        blocked.push(login.account.clone());
                    }
                }
                drop(pane_accounts);
                let store = accounts::read_store(state.config_root());
                if let Some(active) =
                    zerocode_core::active_account(&store.accounts, &store.selection)
                    && !blocked.contains(&active.id)
                {
                    blocked.push(active.id.clone());
                }
            }
        }
        zerocode_core::bots::BotProvider::Codex => {
            let codex_terms: Vec<_> = state
                .agent_terms()
                .iter()
                .filter_map(|(&term, &agent)| (agent == "codex").then_some(term))
                .collect();
            if !codex_terms.is_empty() {
                let pane_accounts = state.pane_accounts();
                for term in &codex_terms {
                    if let Some(login) = pane_accounts.get(term)
                        && !blocked.contains(&login.account)
                    {
                        blocked.push(login.account.clone());
                    }
                }
                drop(pane_accounts);
                let store = codex_accounts::read_store(state.config_root());
                if let Some(active) =
                    zerocode_core::codex_account::active_account(&store.accounts, &store.selection)
                    && !blocked.contains(&active.id)
                {
                    blocked.push(active.id.clone());
                }
            }
        }
        _ => {}
    }
    blocked
}

/// Rotates the shared runtime home to an opt-in backup account (or back to the
/// primary after cooldown) for a Bot turn under [`SWITCH_LINE`] (a Codex move
/// also under the Codex switch line, see `select_codex_for_bot`), refusing if
/// an active IDE worker for that provider holds the home.
pub(crate) fn failover_for_bot(
    app: &AppHandle,
    state: &AppState,
    provider: zerocode_core::bots::BotProvider,
    to_account: &str,
) -> Result<(), String> {
    let line = match SWITCH_LINE.try_lock() {
        Ok(line) => line,
        Err(std::sync::TryLockError::Poisoned(line)) => line.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            return Err("account_switch_in_flight".to_string());
        }
    };
    match provider {
        zerocode_core::bots::BotProvider::Claude => {
            if !crate::orchestration::claude_workers_seated().is_empty() {
                return Err("ide_worker_active".to_string());
            }
            let program = claude_program()
                .ok_or_else(|| "claude CLI is not installed on this machine".to_string())?;
            accounts::select_account(state.config_root(), &program, to_account).map(|_| ())?;
            note_window_event(
                state.local_data_root(),
                "bots: rotated claude account for bot failover",
            );
            announce_account_switch(state, zerocode_core::account::Provider::Anthropic);
            Ok(())
        }
        zerocode_core::bots::BotProvider::Codex => {
            if state.agent_terms().values().any(|&agent| agent == "codex") {
                return Err("ide_worker_active".to_string());
            }
            let store = codex_accounts::read_store(state.config_root());
            if !store
                .accounts
                .iter()
                .any(|account| account.id == to_account)
            {
                return Err(format!("backup codex account `{to_account}` not found"));
            }
            select_codex_for_bot(state.config_root(), state.local_data_root(), to_account)?;
            note_window_event(
                state.local_data_root(),
                "bots: rotated codex account for bot failover",
            );
            drop(line);
            crate::cmd::usage::codex_account_switched(app, state, Some(to_account));
            Ok(())
        }
        _ => Err("backup_accounts_unsupported_for_provider".to_string()),
    }
}

/// Points the shared Codex runtime home at `to_account` for a bot's failover.
///
/// The settings picker and the Codex auto-switch write the same account
/// store and runtime home under the Codex switch line, not [`SWITCH_LINE`];
/// standing in it too keeps their read-back and write from interleaving with
/// this one. A `try_lock`, as everywhere on this road: a switch in flight
/// refuses rather than waits.
fn select_codex_for_bot(
    config_root: &Path,
    local_data_root: &Path,
    to_account: &str,
) -> Result<(), String> {
    let codex_line = crate::usage_runtime::try_lock_codex_switch_line()
        .ok_or_else(|| "account_switch_in_flight".to_string())?;
    crate::usage_runtime::select_codex_account_under_line(
        &codex_line,
        config_root,
        local_data_root,
        to_account,
    )
}

/// The conversation a Claude pane is in and what it runs right now, read
/// off its own transcript — the authoritative current values, including a
/// person's `/model`, `/effort` and Shift+Tab inside the pane (astra B4),
/// which no launch argument remembers.
#[derive(Debug, Clone)]
pub(crate) struct PaneTuning {
    pub(crate) session: zerocode_core::ProviderSession,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) permission_mode: Option<String>,
}

/// `None` for a pane with no conversation the window can read — which the
/// switch will not move, because a restore without one starts empty.
pub(crate) fn pane_tuning(host: &dyn Host, term: u32) -> Option<PaneTuning> {
    let session = host.provider_session(term)?;
    let path = session.transcript_path.clone()?;
    let lines = zerocode_core::transcript::tail_lines(Path::new(&path))?;
    let raw = lines.join("\n");
    Some(PaneTuning {
        model: zerocode_core::transcript::model_in(&raw),
        effort: zerocode_core::transcript::session_effort_in(&raw),
        permission_mode: zerocode_core::transcript::permission_mode_in(&raw),
        session,
    })
}

/// What a pane runs right now — model, effort, permission mode — every
/// part of it read off its own transcript, or the parts that are not
/// (astra R5). A switch never fills a part it could not read with the
/// summons' value, the account's default or a guess: a transcript whose
/// tail no longer holds the newest word (a long tool output after it), or
/// a CLI that never wrote one, leaves the pane where it is, and the answer
/// says which part.
pub(crate) fn known_tuning(tuning: &PaneTuning) -> Result<(String, String, String), String> {
    let known = |held: &Option<String>| {
        held.as_deref()
            .map(str::trim)
            .filter(|word| !word.is_empty())
            .map(str::to_string)
    };
    match (
        known(&tuning.model),
        known(&tuning.effort),
        known(&tuning.permission_mode),
    ) {
        (Some(model), Some(effort), Some(mode)) => Ok((model, effort, mode)),
        (model, effort, mode) => {
            let unread: Vec<&str> = [
                ("model", model.is_none()),
                ("effort", effort.is_none()),
                ("permission mode", mode.is_none()),
            ]
            .into_iter()
            .filter(|(_, unread)| *unread)
            .map(|(part, _)| part)
            .collect();
            Err(format!(
                "the pane's transcript does not say its current {} — not moved, rather than \
                 relaunched on what it was summoned with",
                unread.join(", ")
            ))
        }
    }
}

/// The model word the relaunch carries: the pane's own id — the model it
/// really runs. The row's spelling stays only where it names exactly that
/// id with a context suffix the transcript's id does not show (`[1m]`);
/// a row that named a family word (`opus[1m]`) lends the pane's id its
/// suffix, and nothing more — a family word is not taken for the version
/// the pane ran.
fn relaunch_model(row: Option<&str>, pane: &str) -> String {
    let pane = pane.trim();
    let Some(row) = row.map(str::trim).filter(|row| !row.is_empty()) else {
        return pane.to_string();
    };
    let (named, suffix) = row.split_at(row.find('[').unwrap_or(row.len()));
    let named = named.trim().to_ascii_lowercase();
    let id = pane.to_ascii_lowercase();
    if named == id {
        return row.to_string();
    }
    if !suffix.is_empty() && !named.is_empty() && id.split('-').any(|word| word == named) {
        return format!("{pane}{suffix}");
    }
    pane.to_string()
}

/// Whether a relaunch through `overrides` starts the pane in the permission
/// mode it runs in now (t-7538, condition 6). Claude Code's own mode words
/// ([`zerocode_core::agent::agent_voice`]) against the launch plan's: an
/// unattended launch starts in `bypassPermissions`, an asking one in
/// `default`, and a launch somebody edited by hand says nothing a mode
/// could be compared with. The pane's mode is always a word its transcript
/// said ([`known_tuning`]).
pub(crate) fn relaunch_keeps_permission(
    pane_mode: &str,
    overrides: &[(String, LaunchOverride)],
) -> Result<(), String> {
    let launch = zerocode_core::launch::launch_plan(
        "claude",
        overrides
            .iter()
            .find(|(agent, _)| agent == "claude")
            .map(|(_, held)| held),
    );
    let starts_in = match launch.permission {
        zerocode_core::launch::PermissionMode::Unattended => "bypassPermissions",
        zerocode_core::launch::PermissionMode::Asks => "default",
        zerocode_core::launch::PermissionMode::Mixed => {
            return Err(format!(
                "the pane runs in `{pane_mode}` and a relaunch's hand-edited launch words name \
                 no mode to compare — not moved"
            ));
        }
    };
    let same = zerocode_core::agent::agent_voice("claude")
        .permission_modes
        .iter()
        .find(|mode| mode.mode == starts_in)
        .is_some_and(|mode| mode.mode == pane_mode || mode.aliases.contains(&pane_mode));
    if same {
        Ok(())
    } else {
        Err(format!(
            "the pane runs in `{pane_mode}` and a relaunch would start in `{starts_in}` — not moved"
        ))
    }
}

/// One walled pane as the plan lists it, with what the table made of it —
/// and the same shape for a pane that follows the default, when a switch
/// moves one (t-46106).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct WalledRow {
    pub(crate) worker: String,
    pub(crate) term: u32,
    /// The account the pane runs as, when the window recorded one — and
    /// `None`, "unattributed", is never presumed the selected one.
    pub(crate) account: Option<String>,
    /// The model the pane runs, its transcript's word before the row's.
    pub(crate) model: Option<String>,
    pub(crate) dispatch: String,
    pub(crate) generation: Option<u32>,
    /// Where the table sends it: `switch` to the landing, `wait` for its
    /// reset, `stay` with a reason word.
    pub(crate) verdict: Decision,
}

/// Where one Claude pane stands against the account new launches run as
/// (t-46106) — the plan's census, which the status bar and the sidebar's
/// agent rows say in words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stance {
    /// It runs as the default.
    Current,
    /// It stands at its wall; the wall road moves it, or waits.
    Walled,
    /// On another account between turns, and a switch owes it a move: the
    /// next look moves it.
    Moving,
    /// On another account at work, and a switch owes it a move at the end of
    /// its turn.
    TurnEnd,
    /// The person's: a worker they took over, or a pane no worker holds —
    /// on whichever account. Never moved.
    Person,
    /// On another account, or on none the window recorded, and nothing
    /// moves it now — a pane whose landing has no room for it stands here
    /// too until a newer reading has room (t-124254); its move is still owed.
    Left,
}

/// One Claude pane in the plan's census (t-46106): its terminal, the worker
/// in it when the ledger has one, the account its login is — and `None`
/// for a launch that named no managed store — and where it stands.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct PaneAccount {
    pub(crate) term: u32,
    pub(crate) worker: Option<String>,
    pub(crate) account: Option<String>,
    pub(crate) stance: Stance,
}

/// What the beat would do right now, and everything the window needs to
/// show or to apply it: the table's rows, the default's decision, the
/// walled panes and where each goes, every Claude pane's account, and a
/// token that names exactly this. One shape for every provider's logins; the
/// panes are Claude's alone, whose workers the ledger seats.
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct SwitchPlan {
    pub(crate) mode: AutoSwitchMode,
    pub(crate) active: Option<String>,
    pub(crate) decision: Decision,
    /// The account launches run as once the decision is made — where a
    /// moved pane lands.
    pub(crate) landing: Option<String>,
    pub(crate) fitness: Vec<Fitness>,
    /// The account the default would move to if it moved now — the status
    /// bar's "next", chosen by the table and nowhere else.
    pub(crate) next: Option<Fitness>,
    pub(crate) walled: Vec<WalledRow>,
    /// Every Claude pane this window holds, and the account it runs as —
    /// a read only: the token does not name it, so a pane that moves is not
    /// a new proposal (t-46106).
    pub(crate) panes: Vec<PaneAccount>,
    pub(crate) last_switch_ms: Option<i64>,
    /// When the cooldown after the last switch ends, while it runs.
    pub(crate) cooldown_until_ms: Option<i64>,
    /// Candidates left out because a switch to them failed inside the
    /// cooldown.
    pub(crate) failed_recently: Vec<String>,
    /// When the person picked the default themselves, while it is still
    /// that account (t-78096): the beat leaves it until its wall.
    pub(crate) picked_at_ms: Option<i64>,
    /// Names this exact plan: mode, source, decision, every walled pane's
    /// seat, generation and verdict, and which login every account id names
    /// (astra R6). `apply` re-plans and compares.
    pub(crate) token: String,
    /// Which login every account id named when this plan was read — what a
    /// yes to it approved, compared again at every pane's last door and at
    /// its rest (astra R2). Never shown, never written.
    #[serde(skip)]
    pub(crate) logins: Vec<(String, String)>,
    pub(crate) now_ms: i64,
}

impl SwitchPlan {
    /// The panes this plan moves.
    pub(crate) fn moves(&self) -> impl Iterator<Item = &WalledRow> {
        self.walled
            .iter()
            .filter(|row| matches!(row.verdict, Decision::Switch { .. }))
    }

    /// This plan while something still runs on the login it would leave: it
    /// moves nothing until that is over, and by a token of its own, so the
    /// window's beat carries the plan out once it stands again.
    pub(crate) fn held(self) -> Self {
        Self {
            decision: Decision::Stay { why: "in_use" },
            landing: self.active.clone(),
            token: String::new(),
            ..self
        }
    }

    /// Whether applying it would do anything at all.
    pub(crate) fn acts(&self) -> bool {
        self.mode.acts()
            && (matches!(self.decision, Decision::Switch { .. }) || self.moves().next().is_some())
    }

    /// Whether a yes to `token` may be carried out now. `by` says whose yes it
    /// is: the window's own beat (`auto`) has one only while the setting says
    /// so, and a yes to a plan that has since changed is nobody's.
    pub(crate) fn admits(&self, token: &str, by: &str) -> Result<(), String> {
        if self.token != token {
            return Err("상황이 바뀌어 전환하지 않았습니다 — 다시 확인하세요".to_string());
        }
        match (by, self.mode) {
            (_, AutoSwitchMode::Off) => return Err("자동 전환이 꺼져 있습니다".to_string()),
            ("auto", AutoSwitchMode::Ask) => {
                return Err("물어보기 설정에서는 사람이 누를 때만 바꿉니다".to_string());
            }
            _ => {}
        }
        if !self.acts() {
            return Err("지금은 바꿀 계정이 없습니다".to_string());
        }
        Ok(())
    }
}

fn token_of(
    mode: AutoSwitchMode,
    active: Option<&str>,
    decision: &Decision,
    walled: &[WalledRow],
    logins: &[(String, String)],
) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    mode.word().hash(&mut hasher);
    active.hash(&mut hasher);
    decision.proposal().hash(&mut hasher);
    for row in walled {
        row.worker.hash(&mut hasher);
        row.term.hash(&mut hasher);
        row.account.hash(&mut hasher);
        row.dispatch.hash(&mut hasher);
        row.generation.hash(&mut hasher);
        row.verdict.proposal().hash(&mut hasher);
    }
    let mut logins: Vec<&(String, String)> = logins.iter().collect();
    logins.sort();
    for (id, login) in logins {
        id.hash(&mut hasher);
        login.hash(&mut hasher);
    }
    format!("{:016x}", hasher.finish())
}

/// The plan, read off the situation and the ledger — nothing is asked of a
/// provider here, and nothing moves.
pub(crate) fn plan_with(host: &dyn Host, mut situation: Situation) -> SwitchPlan {
    let owed = std::mem::take(&mut situation.owed);
    let waiting = std::mem::take(&mut situation.waiting);
    let walled = crate::orchestration::walled_claude_workers(host, situation.now_ms)
        .into_iter()
        .map(|one| WalledRow {
            account: host.pane_account(one.term),
            model: pane_tuning(host, one.term)
                .and_then(|tuning| tuning.model)
                .or(one.model),
            worker: one.worker,
            term: one.term,
            dispatch: one.dispatch.unwrap_or_default(),
            generation: one.generation,
            verdict: Decision::Stay { why: "off" },
        })
        .collect();
    let mut plan = plan_of(situation, walled);
    plan.panes = census(host, plan.active.as_deref(), &plan.walled, &owed, &waiting);
    plan
}

/// The part of the plan that asks nothing of a pane: what the table makes of a
/// provider's logins, and where each of the `walled` panes goes.
pub(crate) fn plan_of(situation: Situation, mut walled: Vec<WalledRow>) -> SwitchPlan {
    let Situation {
        mode,
        active,
        mut gauges,
        last_switch_ms,
        failures,
        logins,
        owed: _,
        waiting: _,
        picked,
        now_ms,
    } = situation;
    // The person's pick holds while it is still the default (t-78096).
    let picked_at_ms = picked
        .filter(|pick| active.as_deref() == Some(pick.account.as_str()))
        .map(|pick| pick.at_ms);
    let failed_recently: Vec<String> = failures
        .into_iter()
        .filter(|(_, at)| now_ms.saturating_sub(*at) < ACCOUNT_AUTOSWITCH.cooldown_ms)
        .map(|(id, _)| id)
        .collect();
    // The account in use is no candidate: a refusal it met before it was
    // chosen by hand says nothing about its own reading.
    for gauge in &mut gauges {
        if failed_recently.contains(&gauge.id) && active.as_deref() != Some(gauge.id.as_str()) {
            gauge.status = "error".to_string();
        }
    }
    let cooldown_until_ms = last_switch_ms
        .map(|at| at.saturating_add(ACCOUNT_AUTOSWITCH.cooldown_ms))
        .filter(|until| *until > now_ms);
    let decision = match (&active, mode.acts()) {
        (_, false) => Decision::Stay { why: "off" },
        (None, true) => Decision::Stay { why: "unknown" },
        (Some(source), true) => {
            #[cfg(test)]
            DECIDED.with(|count| count.set(count.get() + 1));
            decide(&Question {
                source,
                gauges: &gauges,
                model: None,
                last_switch_ms,
                // Only a pane the window can NAME the account of is a witness
                // against the source (astra A4).
                walled: walled
                    .iter()
                    .any(|row| row.account.as_deref() == Some(source.as_str())),
                picked: picked_at_ms.is_some(),
                now_ms,
            })
        }
    };
    let landing = match &decision {
        Decision::Switch { to, .. } => Some(to.clone()),
        _ => active.clone(),
    };
    if mode.acts() {
        for row in &mut walled {
            row.verdict = match (row.account.as_deref(), landing.as_deref()) {
                (None, _) => Decision::Stay {
                    why: "unattributed",
                },
                (Some(_), None) => Decision::Stay { why: "unknown" },
                (Some(account), Some(landing)) => {
                    judge_pane(account, row.model.as_deref(), landing, &gauges, now_ms)
                }
            };
        }
    }
    let token = token_of(mode, active.as_deref(), &decision, &walled, &logins);
    let next = active.as_deref().and_then(|source| {
        best_candidate(
            source,
            &gauges,
            None,
            ACCOUNT_AUTOSWITCH.default_moves_at_percent,
            now_ms,
        )
    });
    SwitchPlan {
        mode,
        active,
        decision,
        landing,
        fitness: fitness_table(&gauges, now_ms),
        next,
        walled,
        panes: Vec::new(),
        last_switch_ms,
        cooldown_until_ms,
        failed_recently,
        picked_at_ms,
        token,
        logins,
        now_ms,
    }
}

/// Every Claude pane this window holds, and where it stands against
/// `active`, the account new launches run as (t-46106): the workers the
/// ledger seats, then the panes no worker holds — the person's own. A read
/// of the ledger, the pane records and the journal's owed moves; nothing is
/// asked of a provider and nothing moves.
fn census(
    host: &dyn Host,
    active: Option<&str>,
    walled: &[WalledRow],
    owed: &[String],
    waiting: &[String],
) -> Vec<PaneAccount> {
    let seated = crate::orchestration::claude_workers_seated();
    let mut panes: Vec<PaneAccount> = seated
        .iter()
        .map(|seat| {
            let account = host.pane_account(seat.term);
            let stance = if walled.iter().any(|row| row.term == seat.term) {
                Stance::Walled
            } else if seat.taken_over {
                Stance::Person
            } else if account.is_some() && account.as_deref() == active {
                Stance::Current
            } else if owed.contains(&seat.worker) && !waiting.contains(&seat.worker) {
                if rests_for_a_move(host, seat.term) {
                    Stance::Moving
                } else {
                    Stance::TurnEnd
                }
            } else {
                Stance::Left
            };
            PaneAccount {
                term: seat.term,
                worker: Some(seat.worker.clone()),
                account,
                stance,
            }
        })
        .collect();
    panes.extend(
        host.claude_pane_logins()
            .into_iter()
            .filter(|(term, _)| seated.iter().all(|seat| seat.term != *term))
            .map(|(term, login)| PaneAccount {
                term,
                worker: None,
                account: Some(login.account),
                stance: Stance::Person,
            }),
    );
    panes.sort_by_key(|pane| pane.term);
    panes
}

/// The login `id` names in `logins`, when it names one.
fn login_of(logins: &[(String, String)], id: &str) -> Option<String> {
    logins
        .iter()
        .find(|(named, _)| named == id)
        .map(|(_, login)| login.clone())
}

/// What a yes was given to beyond the plan's own token, for ONE pane (astra
/// R2): the road that asked, and the login the pane's account and its
/// landing named when the plan was read. The default's selection moves the
/// plan's token by itself, so the token cannot be compared again after it —
/// these facts can, and every one of them must still stand when the pane is
/// touched.
struct Approval<'a> {
    by: &'a str,
    from: &'a str,
    from_login: Option<String>,
    landing: &'a str,
    to_login: Option<String>,
    /// The move was owed only once the landing has room for the pane
    /// (t-124254): the table once kept it from a landing with none, and the
    /// last door asks for a reading with room, not only the table's word.
    waits_for_room: bool,
}

impl<'a> Approval<'a> {
    fn of(plan: &SwitchPlan, row: &'a WalledRow, by: &'a str, landing: &'a str) -> Option<Self> {
        let from = row.account.as_deref()?;
        Some(Self {
            by,
            from,
            from_login: login_of(&plan.logins, from),
            landing,
            to_login: login_of(&plan.logins, landing),
            waits_for_room: false,
        })
    }

    /// Whether this approval still holds under `mode`, with every account
    /// id naming `logins`. A person's own pick asks no setting — the picker
    /// works whatever the beat may do — so the panes that follow it do not
    /// either (t-46106); the logins they were shown still stand or fall.
    fn stands(&self, mode: AutoSwitchMode, logins: &[(String, String)]) -> Result<(), String> {
        match (self.by, mode) {
            (PERSON, _) => {}
            (_, AutoSwitchMode::Off) => {
                return Err(
                    "the switch was turned off before this pane moved — not moved".to_string(),
                );
            }
            ("auto", AutoSwitchMode::Ask) => {
                return Err(
                    "the switch asks first now — this pane waits for a person's yes".to_string(),
                );
            }
            _ => {}
        }
        for (id, approved) in [
            (self.from, &self.from_login),
            (self.landing, &self.to_login),
        ] {
            if login_of(logins, id) != *approved {
                return Err(format!(
                    "the login account {id} names changed since the yes — not moved; a new plan \
                     needs a new yes"
                ));
            }
        }
        Ok(())
    }
}

/* ---- the journal: nothing that happened is lost before its receipt ---- */

/// Every switch whose effects are not all receipted yet, oldest first — the
/// file a window reads back after a crash, a refused receipt or a restart
/// (astra B2, R4). A switch is written down BEFORE its first effect and
/// taken out only once the ledger has accepted every receipt it owes, or a
/// pane it set out to move is known not to be its to report. A new switch
/// is added beside an unfinished one, never over it.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct JournalBook {
    pub(crate) switches: Vec<Journal>,
}

/// One switch in flight. A window that reads it back finishes the
/// RECEIPTS — never the effects: the selection either landed or it did
/// not, and a rested worker is the restore road's, which a restart walks
/// anyway.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Journal {
    pub(crate) key: String,
    pub(crate) by: String,
    pub(crate) reason: String,
    pub(crate) from: Option<String>,
    pub(crate) to: Option<String>,
    /// The default moves in this switch and its receipt is not accepted
    /// yet.
    pub(crate) default: bool,
    /// The selection answered yes — written down the moment it did, so a
    /// look after a crash does not have to infer it from the store.
    #[serde(default)]
    pub(crate) landed: bool,
    pub(crate) observed_percent: Option<u8>,
    pub(crate) observed_window: Option<String>,
    pub(crate) generation: Option<u32>,
    pub(crate) panes: Vec<JournalPane>,
    /// Panes this switch has seen continue in a new pane so far — what the
    /// default's receipt counts.
    #[serde(default)]
    pub(crate) moved: u32,
    /// Panes on another account this switch found the person's, and panes
    /// it could not move — what the default's receipt counts beside the
    /// moved ones (t-46106).
    #[serde(default)]
    pub(crate) person: u32,
    #[serde(default)]
    pub(crate) left: u32,
    pub(crate) began_ms: i64,
}

/// One pane the switch set out to move, and what became of it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JournalPane {
    pub(crate) worker: String,
    /// The attempt and the conversation the switch moved. The same worker
    /// seated later on another attempt, or in another conversation, is not
    /// this switch's move to report (astra R4).
    #[serde(default)]
    pub(crate) dispatch: String,
    #[serde(default)]
    pub(crate) session: String,
    pub(crate) from_pane: String,
    /// The team `from_pane` is a pane of (t-46106): a window that restarts
    /// seats its workers again under another team, where the same pane id
    /// can come round again, and a pane id alone would say the worker never
    /// left.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) from_team: String,
    pub(crate) from_account: String,
    /// The ledger rested the worker for THIS switch — written down before
    /// its pane is closed. Only a rested pane is this switch's move: one
    /// the switch set out to move but never rested, and that a restart put
    /// to sleep and seated again, was moved by the restart.
    #[serde(default)]
    pub(crate) rested: bool,
    /// The pane follows the default rather than leaving a wall (t-46106):
    /// found at work when the default moved, it is owed its move — not
    /// rested yet — for as long as its worker sits in `from_pane`, and the
    /// first look that finds it between turns makes it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) follows: bool,
    /// Where it continues, once it does — kept while its receipt is owed.
    /// Written ONCE, the first time a look sees the move complete, and
    /// never read again off the worker after that (astra R4): what the
    /// worker does next — ends, or moves on to another pane — is not what
    /// this switch did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) to_pane: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) to_account: Option<String>,
    /// The landing had no room for this pane when its move was to be made
    /// (t-124254) — a window that limits its model stood at the blocked
    /// line there — and this is the moment of that reading. The move stays
    /// owed, and is made at the first look that finds the pane between turns
    /// with a NEWER reading of the landing that has room; a newer one without
    /// room is written here in its place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) blocked_reading_ms: Option<i64>,
}

impl JournalPane {
    /// Whether the worker still sits where the switch found it — live, in
    /// the same pane of the same team (t-46106).
    fn still_in(&self, now: &crate::orchestration::WorkerNow) -> bool {
        now.state.is_live()
            && now.pane == self.from_pane
            && (self.from_team.is_empty() || now.team == self.from_team)
    }

    /// Owed its move to the default and not moving yet (t-46106): found at
    /// work, or kept from a landing with no room for it (t-124254).
    fn owed_a_follow(&self) -> bool {
        self.follows && !self.rested && self.to_pane.is_none()
    }

    /// [`Self::owed_a_follow`], for `worker`'s move.
    fn owed_to(&self, worker: &str) -> bool {
        self.worker == worker && self.owed_a_follow()
    }

    /// Owed its move only once the landing has room for it (t-124254).
    fn waits_for_room(&self) -> bool {
        self.blocked_reading_ms.is_some()
    }
}

fn journal_file(dir: &Path) -> PathBuf {
    dir.join(app_paths::artifact_file::CLAUDE_ACCOUNT_SWITCH)
}

/// The book on disk: empty when there is no file; the first round's
/// one-switch file read as a book of one.
fn read_book(dir: &Path) -> Result<JournalBook, String> {
    #[cfg(test)]
    BOOK_READS.with(|count| count.set(count.get() + 1));
    let text = match std::fs::read_to_string(journal_file(dir)) {
        Ok(text) => text,
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => {
            return Ok(JournalBook::default());
        }
        Err(why) => return Err(why.to_string()),
    };
    if let Ok(book) = serde_json::from_str::<JournalBook>(&text) {
        return Ok(book);
    }
    serde_json::from_str::<Journal>(&text)
        .map(|one| JournalBook {
            switches: vec![one],
        })
        .map_err(|why| why.to_string())
}

/// The book to add to or settle: the one this window could not write, when
/// it holds one (astra R4-1) — it is newer than the file — and otherwise
/// the file. A file this window cannot read is not written over — it is
/// set aside under its own name, for a person to look at, and the log says
/// where (astra R4). A file that cannot even be set aside refuses the
/// switch.
fn open_book(doors: &dyn SwitchDoors) -> Result<JournalBook, String> {
    let dir = doors.journal_dir();
    if let Some(held) = unwritten_book(&dir) {
        return Ok(held);
    }
    match read_book(&dir) {
        Ok(book) => Ok(book),
        Err(why) => {
            let aside = dir.join(format!(
                "{}.unreadable-{}",
                app_paths::artifact_file::CLAUDE_ACCOUNT_SWITCH,
                doors.now_ms()
            ));
            std::fs::rename(journal_file(&dir), &aside).map_err(|moved| {
                format!("전환 일지를 읽지도 옮기지도 못했습니다: {why} / {moved}")
            })?;
            doors.log(&format!(
                "account-switch: the journal could not be read ({why}); set aside as {}",
                aside.display()
            ));
            Ok(JournalBook::default())
        }
    }
}

/// The book this window last meant to write and could not, by journal
/// directory (t-7538, astra R4-1): read in place of the file, and written
/// again on every look, until a write lands. A move seen complete is not
/// given up because one replace failed. A window that ends first takes it
/// along — the reason a completion is also written down before its receipt
/// is asked for ([`settle`]), not only after.
fn unwritten_books() -> &'static Mutex<HashMap<PathBuf, JournalBook>> {
    static HELD: std::sync::OnceLock<Mutex<HashMap<PathBuf, JournalBook>>> =
        std::sync::OnceLock::new();
    HELD.get_or_init(|| Mutex::new(HashMap::new()))
}

fn unwritten_book(dir: &Path) -> Option<JournalBook> {
    unwritten_books()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(dir)
        .cloned()
}

/// `book`, left for the next look to write — or nothing left, once a write
/// landed.
fn leave_unwritten(dir: &Path, book: Option<&JournalBook>) {
    let mut held = unwritten_books()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match book {
        Some(book) => {
            held.insert(dir.to_path_buf(), book.clone());
        }
        None => {
            held.remove(dir);
        }
    }
}

/// A new process of the window: nothing it could not write survives it.
#[cfg(test)]
pub(crate) fn a_new_process(dir: &Path) {
    leave_unwritten(dir, None);
}

/// Write the book down. One that is not written stays this window's book
/// to read and write again (astra R4-1): what it records happened.
fn write_book(dir: &Path, book: &JournalBook) -> Result<(), String> {
    let written = replace_book(dir, book);
    leave_unwritten(dir, written.as_ref().err().map(|_| book));
    written
}

/// Write the book with a new switch in it, before that switch's first
/// effect. A refusal refuses the switch — it never began — so nothing of
/// this book is kept to write later; what an earlier look left unwritten
/// stays as it was.
fn write_before_the_first_effect(dir: &Path, book: &JournalBook) -> Result<(), String> {
    let written = replace_book(dir, book);
    if written.is_ok() {
        leave_unwritten(dir, None);
    }
    written
}

fn replace_book(dir: &Path, book: &JournalBook) -> Result<(), String> {
    // A book that changes is looked at again on the next beat, whether or
    // not the write lands (t-124254).
    waits_judged()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(dir);
    if book.switches.is_empty() {
        return remove_if_present(&journal_file(dir), "전환 일지를");
    }
    let text = serde_json::to_string_pretty(book).map_err(|why| why.to_string())?;
    durable_file::replace_bytes(&journal_file(dir), text.as_bytes())
        .map(|_| ())
        .map_err(|why| format!("전환 일지를 적지 못했습니다: {why}"))
}

/// `journal` into the book by its key — or out of it, once it owes
/// nothing.
fn keep_in(book: &mut JournalBook, journal: &Journal) {
    book.switches.retain(|held| held.key != journal.key);
    if journal.owes() {
        book.switches.push(journal.clone());
    }
}

impl Journal {
    fn owes(&self) -> bool {
        self.default || !self.panes.is_empty()
    }

    fn receipt(
        &self,
        moved: AccountMove,
        key: String,
        panes_moved: u32,
        panes_pending: u32,
    ) -> AccountSwitchReceipt {
        AccountSwitchReceipt {
            key,
            agent: "claude".to_string(),
            moved,
            from_account: self.from.clone(),
            to_account: self.to.clone(),
            by: self.by.clone(),
            reason: self.reason.clone(),
            observed_percent: self.observed_percent,
            observed_window: self.observed_window.clone(),
            generation: self.generation,
            panes_moved,
            panes_pending,
            panes_at_turn_end: 0,
            panes_person: 0,
            panes_left: 0,
            panes_when_free: 0,
        }
    }

    fn default_key(&self) -> String {
        format!("{}/default", self.key)
    }

    fn pane_key(&self, worker: &str) -> String {
        format!("{}/pane/{worker}", self.key)
    }
}

/// What settling a journal wrote, and the ledger's refusal of what it kept
/// owed.
#[derive(Debug, Default)]
struct Settled {
    written: usize,
    refused: Option<String>,
}

/// Look at `journal`'s moves still pending, against the ledger as it
/// stands (astra R4). A move rested by this switch and live again in
/// ANOTHER pane, on the same attempt and in the same conversation, is
/// complete: where it continues is written on it once, there and then, and
/// the answer is `true` — the caller writes the book down before any
/// receipt is asked for (astra R4-1), so a completion never rides on the
/// receipt's fate or on the write after it. Still asleep, it stays pending
/// (the ledger holds its conversation while its old program may run).
/// Never rested by this switch, ended, or on another attempt or
/// conversation, it was not this switch's move, and goes, said in the log.
/// A move already seen complete is not read against the worker again —
/// what the worker does next, ending or moving on to another pane, is not
/// what this switch did.
fn observe_moves(host: &dyn Host, doors: &dyn SwitchDoors, journal: &mut Journal) -> bool {
    let key = journal.key.clone();
    let mut completed = 0;
    journal.panes.retain_mut(|pane| {
        if pane.to_pane.is_some() {
            return true;
        }
        let now = crate::orchestration::worker_now(&pane.worker);
        // A pane owed its move at its turn's end (t-46106) is owed it for as
        // long as its worker sits where the switch found it; seated
        // elsewhere — a restart's restore, the wall road — or ended, it is
        // not this switch's to move any more.
        if pane.follows && !pane.rested {
            let waits = now.as_ref().is_some_and(|now| pane.still_in(now));
            if !waits {
                doors.log(&format!(
                    "account-switch: journal {key} lets worker {} go — it no longer sits in the \
                     pane the switch found it in: its move is not this switch's any more",
                    pane.worker
                ));
            }
            return waits;
        }
        let same = pane.rested
            && now.as_ref().is_some_and(|now| {
                now.dispatch.as_deref() == Some(pane.dispatch.as_str())
                    && now.session.as_deref() == Some(pane.session.as_str())
            });
        match now {
            Some(now) if same && now.state == WorkerState::Sleeping => true,
            Some(now) if same && now.state.is_live() && now.pane != pane.from_pane => {
                completed += 1;
                pane.to_account = now.term.and_then(|term| host.pane_account(term));
                pane.to_pane = Some(now.pane);
                true
            }
            _ => {
                doors.log(&format!(
                    "account-switch: journal {key} lets worker {} go — this switch never rested \
                     it, or it ended, or it carries another attempt or conversation now: not \
                     this switch's move",
                    pane.worker
                ));
                false
            }
        }
    });
    journal.moved += completed;
    completed > 0
}

/// Write down the moves a look saw complete, before any receipt is asked
/// for (astra R4-1). A journal that refuses keeps them in this window's
/// book, written again on the next look ([`write_book`]).
fn write_down_moves(doors: &dyn SwitchDoors, book: &JournalBook) {
    if let Err(why) = write_book(&doors.journal_dir(), book) {
        doors.log(&format!(
            "account-switch: the moves seen complete stay in this window until the journal \
             takes them — {why}"
        ));
    }
}

/// Send what `journal` owes (astra R4). A completed move's receipt is sent
/// as it was written down, whatever the worker has done since; a pending
/// one owes nothing yet. The default's receipt is owed once the selection
/// landed, and counts what has moved and what is still asleep. A receipt
/// the ledger refused stays in the journal: nothing is taken out but what
/// the ledger accepted.
fn send_receipts(
    doors: &dyn SwitchDoors,
    journal: &mut Journal,
    active: Option<&str>,
    now_ms: i64,
) -> Settled {
    let mut settled = Settled::default();
    let mut kept = Vec::new();
    for pane in std::mem::take(&mut journal.panes) {
        let Some(to_pane) = pane.to_pane.clone() else {
            kept.push(pane);
            continue;
        };
        let mut receipt = journal.receipt(
            AccountMove::Pane {
                worker: pane.worker.clone(),
                from_pane: pane.from_pane.clone(),
                to_pane,
            },
            journal.pane_key(&pane.worker),
            1,
            0,
        );
        receipt.from_account = Some(pane.from_account.clone());
        receipt.to_account.clone_from(&pane.to_account);
        match doors.record(receipt, now_ms) {
            Ok(written) => settled.written += usize::from(written),
            Err(why) => {
                settled.refused = Some(why);
                kept.push(pane);
            }
        }
    }
    let count = |which: &dyn Fn(&JournalPane) -> bool| {
        u32::try_from(kept.iter().filter(|pane| which(pane)).count()).unwrap_or(u32::MAX)
    };
    let pending = count(&|pane| pane.to_pane.is_none() && pane.rested);
    let at_turn_end = count(&|pane| pane.owed_a_follow() && !pane.waits_for_room());
    let when_free = count(&|pane| pane.owed_a_follow() && pane.waits_for_room());
    journal.panes = kept;
    if journal.default {
        if journal.landed || active == journal.to.as_deref() {
            journal.landed = true;
            let mut receipt = journal.receipt(
                AccountMove::Default,
                journal.default_key(),
                journal.moved,
                pending,
            );
            receipt.panes_at_turn_end = at_turn_end;
            receipt.panes_person = journal.person;
            receipt.panes_left = journal.left;
            receipt.panes_when_free = when_free;
            match doors.record(receipt, now_ms) {
                Ok(written) => {
                    settled.written += usize::from(written);
                    journal.default = false;
                }
                Err(why) => settled.refused = Some(why),
            }
        } else {
            // The selection never landed: nothing moved, nothing is owed.
            journal.default = false;
        }
    }
    settled
}

/// Settle `journal`, one switch of `book`: the moves it sees complete for
/// the first time are written down in the book first (astra R4-1), then
/// what it owes is sent. The caller writes the book after.
fn settle(
    host: &dyn Host,
    doors: &dyn SwitchDoors,
    book: &mut JournalBook,
    journal: &mut Journal,
    active: Option<&str>,
    now_ms: i64,
) -> Settled {
    if observe_moves(host, doors, journal) {
        keep_in(book, journal);
        write_down_moves(doors, book);
    }
    send_receipts(doors, journal, active, now_ms)
}

/// Finish what the journal left owed — every switch in it, against the
/// ledger as it stands — and write the book back only if that changed it,
/// or if it is a book an earlier look could not write (astra R4-1): a look
/// over a written journal with nothing to settle writes nothing. Answers
/// the receipts written. The caller holds [`SWITCH_LINE`] (or is a test
/// that owns the journal).
pub(crate) fn reconcile(host: &dyn Host, doors: &dyn SwitchDoors, now_ms: i64) -> usize {
    let dir = doors.journal_dir();
    let owed_a_write = unwritten_book(&dir).is_some();
    let mut book = match open_book(doors) {
        Ok(book) => book,
        Err(why) => {
            doors.log(&format!("account-switch: {why}"));
            return 0;
        }
    };
    if book.switches.is_empty() {
        if owed_a_write && let Err(why) = write_book(&dir, &book) {
            doors.log(&format!("account-switch: {why}"));
        }
        return 0;
    }
    let before = book.clone();
    let active = doors
        .situation(now_ms)
        .ok()
        .and_then(|situation| situation.active);
    let mut completed = false;
    for journal in &mut book.switches {
        completed |= observe_moves(host, doors, journal);
    }
    if completed {
        write_down_moves(doors, &book);
    }
    let mut written = 0;
    for journal in &mut book.switches {
        let settled = send_receipts(doors, journal, active.as_deref(), now_ms);
        written += settled.written;
        if let Some(why) = settled.refused {
            doors.log(&format!(
                "account-switch: journal {} keeps a receipt owed — {why}",
                journal.key
            ));
        }
    }
    book.switches.retain(Journal::owes);
    if (book != before || owed_a_write)
        && let Err(why) = write_book(&dir, &book)
    {
        doors.log(&format!("account-switch: {why}"));
    }
    if written > 0 {
        doors.log(&format!(
            "account-switch: the journal finished {written} receipt(s)"
        ));
    }
    written
}

/* ---- applying ---- */

/// One pane the switch moved, or tried to.
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct MovedPane {
    pub(crate) worker: String,
    pub(crate) from_term: u32,
    pub(crate) to_term: Option<u32>,
    /// The account the new pane really runs as, read off its launch.
    pub(crate) to_account: Option<String>,
    pub(crate) ok: bool,
    pub(crate) why: Option<String>,
    pub(crate) ms: u128,
}

/// What a switch did — every effect it had and how long each took, for the
/// toast, the log and the report.
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct Applied {
    pub(crate) key: String,
    pub(crate) from: Option<String>,
    pub(crate) to: Option<String>,
    pub(crate) switched_default: bool,
    pub(crate) default_ms: u128,
    pub(crate) panes: Vec<MovedPane>,
    /// What became of every pane the switch found on another account
    /// (t-46106) — the four counts the toast says.
    pub(crate) census: SwitchCensus,
    pub(crate) receipts: usize,
    /// The ledger refused a receipt, or the journal could not be written:
    /// the switch happened and the window says so, but not as a success —
    /// what is owed stays in the journal for the next look.
    pub(crate) receipt_error: Option<String>,
    pub(crate) total_ms: u128,
}

/// What one switch did with the panes on accounts other than its landing
/// (t-46106), counted the way its toast says them: moved now, owed a move at
/// their turn's end, the person's, left where they are — and owed a move
/// once the landing has room for them (t-124254).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct SwitchCensus {
    pub(crate) moved: u32,
    pub(crate) at_turn_end: u32,
    pub(crate) person: u32,
    pub(crate) left: u32,
    pub(crate) when_free: u32,
}

impl SwitchCensus {
    /// The census of a switch whose moves made `panes`, as its journal
    /// stands once they are settled.
    fn of(panes: &[MovedPane], journal: &Journal) -> Self {
        let count = |many: usize| u32::try_from(many).unwrap_or(u32::MAX);
        let owed = |waits: bool| {
            count(
                journal
                    .panes
                    .iter()
                    .filter(|pane| pane.owed_a_follow() && pane.waits_for_room() == waits)
                    .count(),
            )
        };
        Self {
            moved: count(panes.iter().filter(|pane| pane.ok).count()),
            at_turn_end: owed(false),
            person: journal.person,
            left: journal.left,
            when_free: owed(true),
        }
    }
}

/// The source's fullest window and percentage, for the receipt.
fn observed(plan: &SwitchPlan) -> (Option<u8>, Option<String>) {
    match &plan.decision {
        Decision::Switch {
            reason:
                SwitchReason::NearLimit {
                    window,
                    used_percent,
                },
            ..
        } => (Some(*used_percent), Some(window.clone())),
        _ => (
            plan.active
                .as_deref()
                .and_then(|source| plan.fitness.iter().find(|fit| fit.id == source))
                .and_then(|fit| fit.room_percent)
                .map(|room| 100 - room),
            None,
        ),
    }
}

/// The words the resumed pane is told.
fn switch_nudge(to: &str) -> String {
    format!(
        "{opens} another of the person's accounts ({to}) and resumed it here — same task, same \
         checkout, same worker seat, same model and effort. Continue exactly where you left \
         off; if the work was already finished, say so briefly.",
        opens = zerocode_core::orchestration::ACCOUNT_SWITCH_NUDGE_OPENS,
    )
}

/// Apply the plan the window was shown — and only that plan: the situation
/// is read again under the switch line and, if anything the token names
/// moved (the mode, the selected account, the decision, a walled pane's
/// seat, generation or verdict, the login an account id names), nothing
/// happens and the caller is told to look again (astra B1, R6). `by` is
/// `auto` (the beat; only under `auto`) or `ask` (a person's yes to the
/// proposal). The person's own picker is [`switch_by_person`].
pub(crate) fn apply_with(
    host: &dyn Host,
    doors: &dyn SwitchDoors,
    token: &str,
    by: &str,
    now_ms: i64,
) -> Result<Applied, String> {
    let _line = SWITCH_LINE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let began = Instant::now();
    reconcile(host, doors, now_ms);
    let plan = plan_with(host, doors.situation(now_ms)?);
    plan.admits(token, by)?;
    let (reason, from, to) = match &plan.decision {
        Decision::Switch { from, reason, .. } => {
            (reason.word(), Some(from.clone()), plan.landing.clone())
        }
        _ => (
            SwitchReason::Walled.word(),
            plan.active.clone(),
            plan.landing.clone(),
        ),
    };
    let switched_default = matches!(plan.decision, Decision::Switch { .. });
    let (observed_percent, observed_window) = observed(&plan);
    let dir = doors.journal_dir();
    let mut journal = Journal {
        key: format!("switch-{now_ms}-{}", plan.token),
        by: by.to_string(),
        reason: reason.to_string(),
        from,
        to: to.clone(),
        default: switched_default,
        landed: false,
        observed_percent,
        observed_window,
        generation: plan.moves().find_map(|row| row.generation),
        panes: plan
            .moves()
            .filter_map(|row| {
                let now = crate::orchestration::worker_now(&row.worker)?;
                Some(JournalPane {
                    worker: row.worker.clone(),
                    dispatch: row.dispatch.clone(),
                    session: now.session?,
                    from_pane: now.pane,
                    from_team: now.team,
                    from_account: row.account.clone()?,
                    rested: false,
                    follows: false,
                    to_pane: None,
                    to_account: None,
                    blocked_reading_ms: None,
                })
            })
            .collect(),
        moved: 0,
        person: 0,
        left: 0,
        began_ms: now_ms,
    };
    // Written down before the first effect, beside whatever an earlier
    // switch still owes — never over it.
    let mut book = open_book(doors)?;
    keep_in(&mut book, &journal);
    write_before_the_first_effect(&dir, &book)?;
    // ① The default, through the same verified select the picker uses, so
    // the next launch runs as `to` or nothing moved. A refusal is
    // remembered against `to`, and the next plan leaves it out for one
    // cooldown; this switch leaves the journal, since nothing happened.
    let default_began = Instant::now();
    if switched_default {
        if let Err(why) = doors.select(to.as_deref()) {
            if let Some(to) = &to {
                doors.select_refused(to, now_ms);
            }
            book.switches.retain(|held| held.key != journal.key);
            if let Err(unwritten) = write_book(&dir, &book) {
                doors.log(&format!("account-switch: {unwritten}"));
            }
            doors.log(&format!(
                "account-switch: {by} {reason} refused to select {}: {why}",
                to.as_deref().unwrap_or("system")
            ));
            return Err(why);
        }
        doors.selected(now_ms);
        // The default the person picked is no longer theirs (t-78096): the
        // account it moved to is the table's.
        if let Err(why) = remember_pick(&dir, None) {
            doors.log(&format!("account-switch: {why}"));
        }
        journal.landed = true;
        keep_in(&mut book, &journal);
        if let Err(why) = write_book(&dir, &book) {
            doors.log(&format!("account-switch: {why}"));
        }
    }
    let default_ms = default_began.elapsed().as_millis();
    // ② Each walled pane the table sent to the landing. A pane that cannot
    // be moved is left exactly as it was and named in the answer; what a
    // moved one's rest and close leave is written down as it happens.
    let landing = to.clone().unwrap_or_default();
    let key = journal.key.clone();
    let mut panes = Vec::new();
    for row in plan.moves() {
        let approval = Approval::of(&plan, row, by, &landing);
        let moved = move_pane(
            host,
            doors,
            row,
            RestCause::Walled,
            approval.as_ref(),
            &key,
            now_ms,
            &mut || {
                if let Some(entry) = journal
                    .panes
                    .iter_mut()
                    .find(|entry| entry.worker == row.worker)
                {
                    entry.rested = true;
                }
                keep_in(&mut book, &journal);
                write_book(&dir, &book)
            },
        );
        doors.log(&format!(
            "account-switch: pane {} worker {} {}→{} {}ms ok={}{}",
            row.term,
            row.worker,
            row.account.as_deref().unwrap_or("?"),
            landing,
            moved.ms,
            moved.ok,
            moved
                .why
                .as_deref()
                .map(|why| format!(" ({why})"))
                .unwrap_or_default()
        ));
        panes.push(moved);
    }
    // ②b Every other worker pane the default left on another account
    // follows it (t-46106): between turns now, at work when its turn ends.
    if switched_default && let Some(landing) = to.as_deref() {
        let gauges = doors
            .situation(doors.now_ms())
            .map(|now| now.gauges)
            .unwrap_or_default();
        panes.extend(follow_the_default(
            host,
            doors,
            &mut book,
            &mut journal,
            landing,
            &gauges,
            &plan.logins,
            now_ms,
        ));
    }
    // ③ The receipts, through the one settling a later look uses: a move
    // seen complete is written down first (astra R4-1), then a moved pane's
    // receipt, then the default's with the count of what moved, what is
    // still asleep, what moves at its turn's end, what is the person's and
    // what is left. What the ledger refuses stays owed in the journal, and a
    // journal that refuses a write stays this window's to write again.
    let settled = settle(
        host,
        doors,
        &mut book,
        &mut journal,
        to.as_deref(),
        doors.now_ms(),
    );
    keep_in(&mut book, &journal);
    let mut receipt_error = settled.refused;
    if let Err(why) = write_book(&dir, &book) {
        receipt_error.get_or_insert(why);
    }
    let moved_count = panes.iter().filter(|pane| pane.ok).count();
    let applied = Applied {
        key: journal.key.clone(),
        from: journal.from.clone(),
        to,
        switched_default,
        default_ms,
        census: SwitchCensus::of(&panes, &journal),
        panes,
        receipts: settled.written,
        receipt_error,
        total_ms: began.elapsed().as_millis(),
    };
    doors.log(&format!(
        "account-switch: {by} {reason} {}→{} default={} ({}ms) panes={} moved={moved_count} \
         receipts={} owed={} total={}ms",
        applied.from.as_deref().unwrap_or("system"),
        applied.to.as_deref().unwrap_or("system"),
        applied.switched_default,
        applied.default_ms,
        applied.panes.len(),
        applied.receipts,
        journal.owes(),
        applied.total_ms
    ));
    Ok(applied)
}

/// The policy as it stands NOW, asked at the last door before a pane is
/// touched (astra R2). The selection and the checks before it take time,
/// and the setting, the candidate, the logins or the pane's own verdict may
/// have moved under them: the approval must still stand — the mode allows
/// this road, and the pane's account and the landing name the logins they
/// named when the yes was given — and the plan read again must still send
/// this worker — the same seat, attempt and coordinator generation — to the
/// same landing.
fn still_moves(
    host: &dyn Host,
    doors: &dyn SwitchDoors,
    row: &WalledRow,
    approval: &Approval<'_>,
) -> Result<(), String> {
    let now = plan_with(host, doors.situation(doors.now_ms())?);
    approval.stands(now.mode, &now.logins)?;
    let landing = approval.landing;
    let still = now.moves().any(|held| {
        held.worker == row.worker
            && held.term == row.term
            && held.dispatch == row.dispatch
            && held.generation == row.generation
            && matches!(&held.verdict, Decision::Switch { to, .. } if to == landing)
    });
    if still {
        Ok(())
    } else {
        Err(format!(
            "the plan read again no longer sends this pane to {landing} — not moved"
        ))
    }
}

/* ---- following the default (t-46106) ---- */

/// What each switch's yes was given to, by its journal key: which login every
/// account id named when its default moved (t-46106). A move owed at a
/// pane's turn end is held to it at the pane's last door, as a walled move
/// is to the plan's (astra R2). Window memory, never written — logins never
/// are: a window that restarts seats every worker again on its default, so
/// no follow survives it owed.
fn follow_logins() -> &'static Mutex<FollowLogins> {
    static HELD: std::sync::OnceLock<Mutex<FollowLogins>> = std::sync::OnceLock::new();
    HELD.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Which login every account id named, by the key of the switch whose yes
/// it was (t-46106).
type FollowLogins = HashMap<String, Vec<(String, String)>>;

/// What the beat last made of a book whose every owed move waits for its
/// landing's room (t-124254), by journal directory ([`waits_judged`]).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Waits {
    /// The count of readings ([`SwitchDoors::readings_seen`]) it was judged
    /// under.
    readings: u64,
    /// The panes a reading of that count gave room but that were not between
    /// turns: at work, or with a person's words on their line. Their rest is
    /// asked of the host — memory — on every beat.
    watch: Vec<u32>,
}

/// [`Waits`], kept only when every move the book owed was one that waits for
/// its landing's room and none could be made on the readings it was judged
/// under (t-124254). A beat that finds the same count, and none of the
/// watched panes between turns, has nothing to look at and answers from
/// memory: a pane resting at its wall can wait for hours, and neither the
/// journal nor the situation is read for it every second. A write of the book
/// forgets it ([`replace_book`]).
fn waits_judged() -> &'static Mutex<HashMap<PathBuf, Waits>> {
    static HELD: std::sync::OnceLock<Mutex<HashMap<PathBuf, Waits>>> = std::sync::OnceLock::new();
    HELD.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Every move a switch in the book at `dir` still owes a pane to the
/// default (t-46106): found at work when it moved, or kept from a landing
/// with no room for it (t-124254), not rested yet. A look only — the book
/// this window could not write first, then the file; a book nobody can read
/// owes nothing here, and the road that settles it sets it aside and says
/// so.
fn owed_panes(dir: &Path) -> Vec<JournalPane> {
    unwritten_book(dir)
        .or_else(|| read_book(dir).ok())
        .unwrap_or_default()
        .switches
        .into_iter()
        .flat_map(|journal| journal.panes)
        .filter(JournalPane::owed_a_follow)
        .collect()
}

/// The workers of [`owed_panes`].
pub(crate) fn owed_followers(dir: &Path) -> Vec<String> {
    owed_panes(dir)
        .into_iter()
        .map(|pane| pane.worker)
        .collect()
}

/// The ones among [`owed_followers`] whose landing had no room for them
/// when last asked (t-124254): they move once a newer reading has room. The
/// window's own look counts them off the same read ([`owed_panes`]).
#[cfg(test)]
pub(crate) fn waiting_followers(dir: &Path) -> Vec<String> {
    owed_panes(dir)
        .into_iter()
        .filter(JournalPane::waits_for_room)
        .map(|pane| pane.worker)
        .collect()
}

/// When `landing`'s reading in `gauges` was taken — 0 for one nobody took,
/// which any reading is newer than (t-124254).
fn reading_at(gauges: &[AccountGauge], landing: &str) -> i64 {
    gauges
        .iter()
        .find(|gauge| gauge.id == landing)
        .map_or(0, |gauge| gauge.observed_at_ms)
}

/// What a following pane's last door says when its landing has no room for
/// it (t-124254) — the one refusal besides "not between turns" that keeps
/// the move owed rather than given up: it waits for a newer reading.
const NO_ROOM: &str = "has no room for this pane now";

/// Whether a switch may move the pane in `term` now (t-46106): the host
/// sees it between turns, and no words this window typed at it on its own
/// are still on their way — words the hooks have not heard taken would be
/// thrown away with the pane, and the turn they start is the one whose end
/// moves it (ZO's read, m-46917). The one reading for every place a switch
/// decides "now or at the turn's end": the enlisting, the census, the
/// beat's search and the last door.
fn rests_for_a_move(host: &dyn Host, term: u32) -> bool {
    host.between_turns(term) && !host.typing_in_flight(term)
}

/// The panes a switch found on accounts other than its landing once its
/// default landed (t-46106), by what it can do with each.
#[derive(Default)]
struct Followers {
    /// Between turns: this switch moves them now.
    now: Vec<WalledRow>,
    /// Owed their move: at work, at the end of their turn; or, at work or
    /// not, once the landing has room for them — the ones whose verdict is
    /// [`Decision::landing_blocked`] (t-124254).
    owed: Vec<WalledRow>,
    /// The person's: a worker they took over, or a pane no worker holds.
    person: u32,
    /// Left where they are, each worker with why.
    left: Vec<(String, String)>,
    /// Every worker the look found seated, wherever it stood — the ones on
    /// the landing already among them (t-124041).
    seen: Vec<String>,
}

/// Every Claude pane on an account other than `landing`, sorted by what a
/// switch can do with it (t-46106). The walled panes this switch moved are
/// asleep or already on the landing by now, so they are not among them; a
/// walled pane it could not move is, and may still follow.
///
/// A pane the table keeps from `landing` only because the landing has no
/// room for its model (t-124254) stays owed when the switch is the person's
/// own pick (`wait_for_room`), at work or between turns — at its wall among
/// them: it follows once a newer reading of `landing` has room
/// ([`follow_with`]). On 2026-11-20 the person picked an account whose
/// session stood at the blocked line, the table kept thirteen panes from it
/// at that moment, and nothing asked again: they met the old account's
/// weekly wall half an hour later and stood there until the window
/// restarted. A switch of the window's own (`auto`, `ask`) leaves such a
/// pane where it is, as before: the person allowed a late move only to an
/// account they picked themselves (11-21). Its own login under another row
/// is left, and counted so.
fn followers_of(
    host: &dyn Host,
    landing: &str,
    gauges: &[AccountGauge],
    wait_for_room: bool,
    now_ms: i64,
) -> Followers {
    let mut found = Followers::default();
    let seated = crate::orchestration::claude_workers_seated();
    for seat in &seated {
        found.seen.push(seat.worker.clone());
        let Some(account) = host.pane_account(seat.term) else {
            found.left.push((
                seat.worker.clone(),
                "the window recorded no login for its pane, and an unknown login is never \
                 presumed to be one the default left"
                    .to_string(),
            ));
            continue;
        };
        if account == landing {
            continue;
        }
        if seat.taken_over {
            found.person = found.person.saturating_add(1);
            continue;
        }
        let Some(dispatch) = seat.dispatch.clone() else {
            found.left.push((
                seat.worker.clone(),
                "it carries no open attempt, and only an attempt is seated again".to_string(),
            ));
            continue;
        };
        let model = pane_tuning(host, seat.term)
            .and_then(|tuning| tuning.model)
            .or_else(|| seat.model.clone());
        let verdict = judge_follower(&account, model.as_deref(), landing, gauges, now_ms);
        let sends = matches!(verdict, Decision::Switch { .. });
        // On the person's own pick, a landing with no room for the pane
        // keeps it owed until a newer reading has room (t-124254).
        let waits = wait_for_room && verdict.landing_blocked();
        if !sends && !waits {
            found.left.push((
                seat.worker.clone(),
                format!(
                    "the table keeps it where it is ({})",
                    serde_json::to_string(&verdict).unwrap_or_default()
                ),
            ));
            continue;
        }
        let row = WalledRow {
            worker: seat.worker.clone(),
            term: seat.term,
            account: Some(account),
            model,
            dispatch,
            generation: seat.generation,
            verdict,
        };
        if sends && rests_for_a_move(host, seat.term) {
            found.now.push(row);
        } else {
            found.owed.push(row);
        }
    }
    let persons = host
        .claude_pane_logins()
        .into_iter()
        .filter(|(term, login)| {
            login.account != landing && seated.iter().all(|seat| seat.term != *term)
        })
        .count();
    found.person = found
        .person
        .saturating_add(u32::try_from(persons).unwrap_or(u32::MAX));
    found
}

/// Follow the default that just landed on `landing` (t-46106): every Claude
/// worker pane left on another account is written into `journal` before any
/// of them is touched; the ones between turns move now, by the road a
/// walled pane takes, and the ones at work stay owed for the beat to move
/// at their turn's end ([`follow_with`]). On the person's own pick a pane the
/// landing has no room for stays owed too, with the moment of the reading
/// that had none, and the beat moves it once a newer reading has room
/// (t-124254); on a switch of the window's own it is left. A move an older
/// switch still owed a pane this switch sees is this one's to judge now
/// (t-124041): the older one owes it nothing any more — this landing is the
/// one it may follow to. `logins` are the ones the switch was approved
/// under. Answers the moves made.
#[allow(clippy::too_many_arguments)]
fn follow_the_default(
    host: &dyn Host,
    doors: &dyn SwitchDoors,
    book: &mut JournalBook,
    journal: &mut Journal,
    landing: &str,
    gauges: &[AccountGauge],
    logins: &[(String, String)],
    now_ms: i64,
) -> Vec<MovedPane> {
    let found = followers_of(host, landing, gauges, journal.by == PERSON, now_ms);
    for (worker, why) in &found.left {
        doors.log(&format!(
            "account-switch: {} leaves worker {worker} on its account — {why}",
            journal.key
        ));
    }
    for row in found
        .owed
        .iter()
        .filter(|row| row.verdict.landing_blocked())
    {
        doors.log(&format!(
            "account-switch: {} keeps worker {} owed its move until {landing} has room for it \
             — the table keeps it from {landing} now ({}): a newer reading of {landing} with \
             room moves it at its first rest",
            journal.key,
            row.worker,
            serde_json::to_string(&row.verdict).unwrap_or_default()
        ));
    }
    journal.person = journal.person.saturating_add(found.person);
    journal.left = journal
        .left
        .saturating_add(u32::try_from(found.left.len()).unwrap_or(u32::MAX));
    let read_at = reading_at(gauges, landing);
    for row in found.now.iter().chain(&found.owed) {
        let Some(now) = crate::orchestration::worker_now(&row.worker) else {
            continue;
        };
        journal.panes.push(JournalPane {
            worker: row.worker.clone(),
            dispatch: row.dispatch.clone(),
            session: now.session.unwrap_or_default(),
            from_pane: now.pane,
            from_team: now.team,
            from_account: row.account.clone().unwrap_or_default(),
            rested: false,
            follows: true,
            to_pane: None,
            to_account: None,
            blocked_reading_ms: row.verdict.landing_blocked().then_some(read_at),
        });
    }
    for older in &mut book.switches {
        if older.key != journal.key {
            older.panes.retain(|pane| {
                !(pane.follows && !pane.rested && found.seen.contains(&pane.worker))
            });
        }
    }
    follow_logins()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(journal.key.clone(), logins.to_vec());
    keep_in(book, journal);
    if let Err(why) = write_book(&doors.journal_dir(), book) {
        doors.log(&format!("account-switch: {why}"));
    }
    found
        .now
        .iter()
        .map(|row| move_follower(host, doors, book, journal, row, logins, now_ms))
        .collect()
}

/// Move ONE pane that follows the default to `journal`'s landing (t-46106),
/// by the walled pane's road: rested at the fence only while it is between
/// turns, closed, seated again as the same worker in the same conversation.
/// A pane that took its next turn before its rest stays owed — the end of
/// that turn moves it. On the person's own pick, a pane whose landing has no
/// room for it at its last door stays owed as well, with the moment of the
/// reading it was refused on (t-124254): a newer reading with room moves it.
/// One that cannot be moved faithfully is let go, said in the log, and
/// counted left — on a switch of the window's own, one with no room too.
fn move_follower(
    host: &dyn Host,
    doors: &dyn SwitchDoors,
    book: &mut JournalBook,
    journal: &mut Journal,
    row: &WalledRow,
    logins: &[(String, String)],
    now_ms: i64,
) -> MovedPane {
    let by = journal.by.clone();
    let key = journal.key.clone();
    let landing = journal.to.clone().unwrap_or_default();
    let from = row.account.clone().unwrap_or_default();
    let approval = Approval {
        by: &by,
        from: &from,
        from_login: login_of(logins, &from),
        landing: &landing,
        to_login: login_of(logins, &landing),
        waits_for_room: journal
            .panes
            .iter()
            .any(|entry| entry.owed_to(&row.worker) && entry.waits_for_room()),
    };
    let session = crate::orchestration::worker_now(&row.worker).and_then(|now| now.session);
    let dir = doors.journal_dir();
    let moved = move_pane(
        host,
        doors,
        row,
        RestCause::Follows,
        Some(&approval),
        &key,
        now_ms,
        &mut || {
            // The attempt and the conversation it is rested on are the ones
            // its receipt is the move of (astra R4) — a worker given another
            // attempt in the same pane since the switch still follows.
            if let Some(entry) = journal
                .panes
                .iter_mut()
                .find(|entry| entry.worker == row.worker && entry.follows)
            {
                entry.rested = true;
                entry.dispatch.clone_from(&row.dispatch);
                if let Some(session) = &session {
                    entry.session.clone_from(session);
                }
            }
            keep_in(book, journal);
            write_book(&dir, book)
        },
    );
    doors.log(&format!(
        "account-switch: follows pane {} worker {} {from}→{landing} {}ms ok={}{}{}",
        row.term,
        row.worker,
        moved.ms,
        moved.ok,
        moved
            .why
            .as_deref()
            .map(|why| format!(" ({why})"))
            .unwrap_or_default(),
        if moved.ok && approval.waits_for_room {
            format!(" — it waited for {landing} to read room")
        } else {
            String::new()
        }
    ));
    let rested = journal
        .panes
        .iter()
        .any(|entry| entry.worker == row.worker && entry.follows && entry.rested);
    let refused = |words: &str| moved.why.as_deref().is_some_and(|why| why.contains(words));
    if !moved.ok && !rested && refused(NO_ROOM) && by == PERSON {
        let read_at = doors
            .situation(doors.now_ms())
            .map_or(0, |now| reading_at(&now.gauges, &landing));
        for entry in &mut journal.panes {
            if entry.owed_to(&row.worker) {
                entry.blocked_reading_ms = Some(read_at);
            }
        }
    } else if !moved.ok && !rested && !refused(crate::orchestration::NOT_BETWEEN_TURNS) {
        journal
            .panes
            .retain(|entry| entry.worker != row.worker || !entry.follows || entry.rested);
        journal.left = journal.left.saturating_add(1);
    }
    moved
}

/// The policy as it stands NOW for a pane that follows the default
/// (t-46106), asked at its last door: the approval stands — the setting
/// allows its road, its logins are the ones it was given under — the
/// default is still where the pane is going, the worker still sits in the
/// term and on the attempt it is moved on, not the person's, still runs as
/// the account it leaves, the table still sends it — and, for a move that
/// waits for its landing's room, the landing's reading has room for it
/// (t-124254) — and its pane is between turns. A landing with no room
/// refuses in its own words ([`NO_ROOM`]), which keep the move owed.
fn still_follows(
    host: &dyn Host,
    doors: &dyn SwitchDoors,
    row: &WalledRow,
    approval: &Approval<'_>,
) -> Result<(), String> {
    let now = doors.situation(doors.now_ms())?;
    approval.stands(now.mode, &now.logins)?;
    let landing = approval.landing;
    if now.active.as_deref() != Some(landing) {
        return Err(format!(
            "the default is no longer {landing} — this pane is not moved there"
        ));
    }
    let seat = crate::orchestration::claude_workers_seated()
        .into_iter()
        .find(|seat| seat.worker == row.worker)
        .ok_or("the worker no longer sits in a seat of its own")?;
    if seat.term != row.term
        || seat.dispatch.as_deref() != Some(row.dispatch.as_str())
        || seat.generation != row.generation
    {
        return Err(
            "the worker moved seats, or carries another attempt, since it was read — not moved"
                .to_string(),
        );
    }
    if seat.taken_over {
        return Err("the person took the pane over — theirs, not moved".to_string());
    }
    if host.pane_account(row.term).as_deref() != Some(approval.from) {
        return Err(format!(
            "the pane no longer runs as {} — not moved",
            approval.from
        ));
    }
    let model = row.model.as_deref();
    let verdict = judge_follower(approval.from, model, landing, &now.gauges, now.now_ms);
    if verdict.landing_blocked()
        || (approval.waits_for_room && !has_room_for(landing, model, &now.gauges, now.now_ms))
    {
        return Err(format!(
            "{landing} {NO_ROOM} — not moved; its move stays owed until a newer reading of \
             {landing} has room"
        ));
    }
    if !matches!(verdict, Decision::Switch { .. }) {
        return Err(format!(
            "the table does not send this pane to {landing} now — not moved"
        ));
    }
    if !rests_for_a_move(host, row.term) {
        return Err(format!(
            "worker {} {} — not moved yet",
            row.worker,
            crate::orchestration::NOT_BETWEEN_TURNS
        ));
    }
    Ok(())
}

/// The beat's half of following the default (t-46106): ONE pane a switch
/// still owes a move to — found at work when its default moved, or kept from
/// a landing with no room for it (t-124254) — moved as soon as the window
/// sees it between turns, before the mail pointer can start its next turn;
/// then what that leaves owed is settled. A window whose journal owes nothing
/// does nothing but look; one whose every owed move waits for room that no
/// reading since its last look could give, or for the rest of a pane it is
/// watching, answers from memory ([`waits_judged`]); a switch in flight is
/// left to finish its own (the line is tried, never waited on). A move whose
/// yes this window never heard — its memory is a newer process's — is let
/// go. Answers the panes moved.
pub(crate) fn follow_with(host: &dyn Host, doors: &dyn SwitchDoors, now_ms: i64) -> usize {
    let dir = doors.journal_dir();
    // Read before anything else, so a reading that lands while this look
    // runs moves the count past it and the next beat looks again. The
    // watched panes' rest is the host's memory, not the disk.
    let readings = doors.readings_seen();
    let judged = waits_judged()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&dir)
        .cloned();
    if let Some(judged) = judged
        && judged.readings == readings
        && !judged
            .watch
            .iter()
            .any(|term| rests_for_a_move(host, *term))
    {
        return 0;
    }
    if owed_followers(&dir).is_empty() {
        return 0;
    }
    let _line = match SWITCH_LINE.try_lock() {
        Ok(held) => held,
        Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return 0,
    };
    let mut book = match open_book(doors) {
        Ok(book) => book,
        Err(why) => {
            doors.log(&format!("account-switch: {why}"));
            return 0;
        }
    };
    let Some((at, pane, term, now)) =
        ready_follower(host, doors, &dir, &mut book, readings, now_ms)
    else {
        return 0;
    };
    let mut journal = book.switches[at].clone();
    let approved = follow_logins()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&journal.key)
        .cloned();
    let Some(logins) = approved else {
        doors.log(&format!(
            "account-switch: journal {} lets worker {} go — the yes its move was owed under \
             is not this window's to read",
            journal.key, pane.worker
        ));
        journal
            .panes
            .retain(|entry| entry.worker != pane.worker || !entry.follows || entry.rested);
        keep_in(&mut book, &journal);
        if let Err(why) = write_book(&dir, &book) {
            doors.log(&format!("account-switch: {why}"));
        }
        return 0;
    };
    let landing = journal.to.clone().unwrap_or_default();
    let row = WalledRow {
        worker: pane.worker.clone(),
        term,
        account: Some(pane.from_account.clone()),
        model: pane_tuning(host, term)
            .and_then(|tuning| tuning.model)
            .or(now.model),
        dispatch: now.dispatch.unwrap_or_default(),
        generation: now.generation,
        verdict: Decision::Switch {
            from: pane.from_account,
            to: landing,
            reason: SwitchReason::Follows,
        },
    };
    let moved = move_follower(host, doors, &mut book, &mut journal, &row, &logins, now_ms);
    let active = doors.situation(now_ms).ok().and_then(|now| now.active);
    let settled = settle(
        host,
        doors,
        &mut book,
        &mut journal,
        active.as_deref(),
        doors.now_ms(),
    );
    keep_in(&mut book, &journal);
    if let Err(why) = write_book(&dir, &book) {
        doors.log(&format!("account-switch: {why}"));
    }
    if let Some(why) = settled.refused {
        doors.log(&format!(
            "account-switch: journal {} keeps a receipt owed — {why}",
            journal.key
        ));
    }
    usize::from(moved.ok)
}

/// The first move a switch in `book` still owes that may be made now
/// (t-46106): its worker sits where the switch found it, its pane is between
/// turns, and — for a move that waits for its landing's room (t-124254) — a
/// reading of the landing newer than the one that had none has room for the
/// pane's model. The situation is read only for such a move, once a look;
/// the pane's transcript only once a newer reading is there. A newer reading
/// without room is written on the move in place of the older, so the next
/// look waits for one newer still; one with room on a pane that is not
/// between turns has that pane watched. When every move the book owes waits
/// and none may be made on the readings counted `readings`, that count and
/// the watched panes are kept ([`waits_judged`]), and the next beats read
/// nothing until the count moves or a watched pane comes to rest.
fn ready_follower(
    host: &dyn Host,
    doors: &dyn SwitchDoors,
    dir: &Path,
    book: &mut JournalBook,
    readings: u64,
    now_ms: i64,
) -> Option<(usize, JournalPane, u32, crate::orchestration::WorkerNow)> {
    let mut gauges: Option<Vec<AccountGauge>> = None;
    let mut only_waits = true;
    let mut watch = Vec::new();
    let mut noted = false;
    let mut ready = None;
    'look: for (at, journal) in book.switches.iter_mut().enumerate() {
        let landing = journal.to.clone().unwrap_or_default();
        for pane in journal.panes.iter_mut().filter(|pane| pane.owed_a_follow()) {
            let since = pane.blocked_reading_ms;
            only_waits &= since.is_some();
            let Some(now) = crate::orchestration::worker_now(&pane.worker) else {
                continue;
            };
            let Some(term) = now.term.filter(|_| pane.still_in(&now)) else {
                continue;
            };
            if let Some(since) = since {
                let read = gauges.get_or_insert_with(|| {
                    doors
                        .situation(now_ms)
                        .map(|seen| seen.gauges)
                        .unwrap_or_default()
                });
                let read_at = reading_at(read, &landing);
                if read_at <= since {
                    continue;
                }
                let model = pane_tuning(host, term)
                    .and_then(|tuning| tuning.model)
                    .or_else(|| now.model.clone());
                if !has_room_for(&landing, model.as_deref(), read, now_ms) {
                    pane.blocked_reading_ms = Some(read_at);
                    noted = true;
                    continue;
                }
                // Room it may move on: its turn's end, or a line a person
                // empties, is watched for on every beat from here.
                watch.push(term);
            }
            if rests_for_a_move(host, term) {
                ready = Some((at, pane.clone(), term, now));
                break 'look;
            }
        }
    }
    if ready.is_none() {
        if noted && let Err(why) = write_book(dir, book) {
            doors.log(&format!("account-switch: {why}"));
        }
        if only_waits {
            waits_judged()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(dir.to_path_buf(), Waits { readings, watch });
        }
    }
    ready
}

/// What the rest and the close left, inside the restore line.
enum Walked {
    /// The old pane's program is gone, and the restore road seated this
    /// many (0 or 1).
    Seated(usize),
    /// The old pane's program outlived the wait; the ledger's row holds it
    /// since the rest.
    Lingered,
}

/// Move ONE walled pane to its approval's landing — the same worker id,
/// dispatch, checkout and conversation (t-7538, condition 6). Everything
/// that can be known beforehand is checked before anything is touched: the
/// seat and the attempt the plan saw, the login the pane was launched as,
/// the pane's own model, effort and permission mode (R5), the ledger's word,
/// and the approval and the policy as they stand now (R2). Then, in the
/// restore line, the ledger rests the worker at the fence — only while the
/// window still sees the wall and the approval still stands — with the
/// pane's tuning and the program running in it on its row (R3), `note`
/// writes that down, the pane closes, and the restore road seats that one
/// worker again once the old program is gone. A program that outlives the
/// wait stays held on the row, against every restore, until a look sees it
/// gone. A pane that fails a check is left exactly as it was.
///
/// A pane that follows the default (`cause` [`RestCause::Follows`], t-46106)
/// walks the same road with its own last door ([`still_follows`]) and its
/// own fence: the window must see it between turns at the rest, where a
/// walled pane's must see its wall. It is owed no words in its new pane —
/// its turn had ended, and its resumed pane is at the same rest.
#[allow(clippy::too_many_arguments)]
fn move_pane(
    host: &dyn Host,
    doors: &dyn SwitchDoors,
    row: &WalledRow,
    cause: RestCause,
    approval: Option<&Approval<'_>>,
    key: &str,
    now_ms: i64,
    note: &mut dyn FnMut() -> Result<(), String>,
) -> MovedPane {
    let began = Instant::now();
    let mut moved = MovedPane {
        worker: row.worker.clone(),
        from_term: row.term,
        to_term: None,
        to_account: None,
        ok: false,
        why: None,
        ms: 0,
    };
    let checked = (|| -> Result<(u32, SwitchRest, PaneLogin, &Approval<'_>), String> {
        let approval = approval.ok_or("the window did not record the account the pane runs as")?;
        let now = crate::orchestration::worker_now(&row.worker)
            .ok_or("the ledger no longer knows the worker")?;
        let Some(term) = now.term else {
            return Err("the worker's seat is not a pane of this window".to_string());
        };
        if term != row.term || !now.state.is_live() {
            return Err("the worker moved seats since the plan".to_string());
        }
        let pane = host
            .pane_login(term)
            .filter(|held| held.account == approval.from)
            .ok_or("the window did not record the login the pane runs as")?;
        let leader = crate::orchestration::leader_term_of_team(&now.team)
            .ok_or("the worker's team has no leader pane to restore under")?;
        let tuning = pane_tuning(host, term).ok_or(
            "no conversation the window can read in the pane — a restore would start it empty",
        )?;
        let (model, effort, mode) = known_tuning(&tuning)?;
        relaunch_keeps_permission(&mode, &doors.overrides())?;
        let rest = SwitchRest {
            worker: row.worker.clone(),
            dispatch: row.dispatch.clone(),
            generation: row.generation,
            session: tuning.session.id.clone(),
            model: relaunch_model(now.model.as_deref(), &model),
            effort,
            exit: host.exit_witness(term),
            cause,
        };
        crate::orchestration::switch_move_ready(&rest, now_ms)?;
        match cause {
            RestCause::Walled => still_moves(host, doors, row, approval)?,
            RestCause::Follows => still_follows(host, doors, row, approval)?,
        }
        Ok((leader, rest, pane, approval))
    })();
    let (leader, rest, pane, approval) = match checked {
        Ok(checked) => checked,
        Err(why) => {
            moved.why = Some(why);
            moved.ms = began.elapsed().as_millis();
            return moved;
        }
    };
    let landing = approval.landing;
    let overrides = doors.overrides();
    let actor = host.actor_for(leader);
    let walked = crate::orchestration::in_restore_line(|line| -> Result<Walked, String> {
        crate::orchestration::rest_worker_for_switch(
            host,
            &rest,
            &pane,
            // The approval as it stands at the moment of the rest, asked at
            // the fence beside the wall (astra R2).
            &|| {
                let now = doors.situation(doors.now_ms())?;
                approval.stands(now.mode, &now.logins)
            },
            &|| doors.now_ms(),
            now_ms,
        )?;
        // Rested: written down before the pane closes. A journal that
        // cannot be written is said in the log and the move goes on — a
        // sleeping worker beside its own live pane is the one state this
        // road must never leave behind, and the program in the pane is held
        // on the ledger's row, not here.
        if let Err(why) = note() {
            doors.log(&format!("account-switch: {why}"));
        }
        let words = match cause {
            RestCause::Walled => Some(switch_nudge(landing)),
            RestCause::Follows => None,
        };
        crate::orchestration::switch_rested(&row.worker, words, key);
        // The old pane goes only now: the ledger has the worker asleep, so
        // its exit settles nothing — and the new one opens only once the old
        // program is gone, so the conversation never has two writers.
        match host.close_gone(row.term) {
            PaneExit::Gone => Ok(Walked::Seated(crate::orchestration::reseat_one_in_line(
                line,
                host,
                overrides,
                leader,
                actor.as_deref(),
                &row.worker,
            ))),
            // Held since the rest, on the ledger's row: no restore — this
            // window's, a restart's, a door's or the grace's — opens the
            // conversation beside a program that did not leave.
            PaneExit::Lingering(_) => Ok(Walked::Lingered),
        }
    });
    let landed = crate::orchestration::worker_now(&row.worker);
    moved.to_term = landed.as_ref().and_then(|now| now.term);
    moved.to_account = moved.to_term.and_then(|term| host.pane_account(term));
    match walked {
        Err(why) => moved.why = Some(why),
        Ok(Walked::Lingered) => {
            moved.why = Some(
                "the old pane's program outlived the wait; the worker sleeps with its attempt \
                 open, and nothing opens its conversation again until that program is gone"
                    .to_string(),
            );
        }
        Ok(Walked::Seated(restored)) => {
            moved.ok = restored > 0
                && landed
                    .as_ref()
                    .is_some_and(|now| now.term.is_some() && now.state.is_live())
                && moved.to_account.as_deref() == Some(landing);
            if !moved.ok {
                moved.why = Some(if restored == 0 {
                    "the worker is asleep with its attempt open; the restore road seats it"
                        .to_string()
                } else {
                    format!(
                        "the new pane runs as {} rather than {landing}",
                        moved.to_account.as_deref().unwrap_or("an unrecorded login")
                    )
                });
            }
        }
    }
    moved.ms = began.elapsed().as_millis();
    moved
}

/// The person's own pick (t-7538): the default moves — or goes back to the
/// machine's own login when `to` is `None` — and the Claude workers left on
/// another account follow it (t-46106): between turns now, at work when
/// their turn ends, the person's own panes never. The pick asks no setting,
/// and neither do its followers. One receipt for the default, in the
/// ledger's voice, `by: person`, and one for each moved pane; a receipt the
/// ledger refuses stays owed in the journal and the answer says so (astra
/// R4). The machine's own login is no account a pane can be seated as, so
/// a pick of it moves the default alone.
pub(crate) fn switch_by_person(
    host: &dyn Host,
    doors: &dyn SwitchDoors,
    to: Option<&str>,
    now_ms: i64,
) -> Result<Applied, String> {
    let _line = SWITCH_LINE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let began = Instant::now();
    reconcile(host, doors, now_ms);
    let situation = doors.situation(now_ms)?;
    let from = situation.active.clone();
    let observed = from.as_deref().and_then(|source| {
        fitness_table(&situation.gauges, now_ms)
            .into_iter()
            .find(|fit| fit.id == source)
            .and_then(|fit| fit.room_percent)
            .map(|room| 100 - room)
    });
    let dir = doors.journal_dir();
    let mut journal = Journal {
        key: format!("person-{now_ms}-{}", to.unwrap_or("system")),
        by: PERSON.to_string(),
        reason: "picked".to_string(),
        from,
        to: to.map(str::to_string),
        default: true,
        landed: false,
        observed_percent: observed,
        observed_window: None,
        generation: None,
        panes: Vec::new(),
        moved: 0,
        person: 0,
        left: 0,
        began_ms: now_ms,
    };
    let mut book = open_book(doors)?;
    keep_in(&mut book, &journal);
    write_before_the_first_effect(&dir, &book)?;
    // The pick and its moment, written down BEFORE the select (t-78096,
    // t-80303): a window that dies between the two restarts on the account
    // the person chose with its pick, not without it. A pick that could not
    // be written is said in the log — the selection goes on. A select that
    // refuses puts the earlier pick back: the file names an account the
    // default never became, so nothing reads it, and the earlier one is
    // still the person's.
    let earlier = person_pick(&dir);
    let pick = to.map(|account| PersonPick {
        account: account.to_string(),
        at_ms: now_ms,
    });
    if let Err(why) = remember_pick(&dir, pick.as_ref()) {
        doors.log(&format!("account-switch: {why}"));
    }
    if let Err(why) = doors.select(to) {
        if let Err(unwritten) = remember_pick(&dir, earlier.as_ref()) {
            doors.log(&format!("account-switch: {unwritten}"));
        }
        book.switches.retain(|held| held.key != journal.key);
        if let Err(unwritten) = write_book(&dir, &book) {
            doors.log(&format!("account-switch: {unwritten}"));
        }
        return Err(why);
    }
    doors.selected(now_ms);
    journal.landed = true;
    keep_in(&mut book, &journal);
    if let Err(why) = write_book(&dir, &book) {
        doors.log(&format!("account-switch: {why}"));
    }
    let default_ms = began.elapsed().as_millis();
    let panes = match to {
        Some(landing) => {
            let gauges = doors
                .situation(doors.now_ms())
                .map(|now| now.gauges)
                .unwrap_or_default();
            follow_the_default(
                host,
                doors,
                &mut book,
                &mut journal,
                landing,
                &gauges,
                &situation.logins,
                now_ms,
            )
        }
        None => Vec::new(),
    };
    let settled = settle(host, doors, &mut book, &mut journal, to, doors.now_ms());
    keep_in(&mut book, &journal);
    let mut receipt_error = settled.refused;
    if let Err(why) = write_book(&dir, &book) {
        receipt_error.get_or_insert(why);
    }
    let census = SwitchCensus::of(&panes, &journal);
    doors.log(&format!(
        "account-switch: person picked {}→{} ({}ms) moved={} at_turn_end={} when_free={} \
         person={} left={} receipts={} owed={}",
        journal.from.as_deref().unwrap_or("system"),
        to.unwrap_or("system"),
        default_ms,
        census.moved,
        census.at_turn_end,
        census.when_free,
        census.person,
        census.left,
        settled.written,
        journal.owes()
    ));
    Ok(Applied {
        key: journal.key.clone(),
        from: journal.from.clone(),
        to: journal.to.clone(),
        switched_default: true,
        default_ms,
        panes,
        census,
        receipts: settled.written,
        receipt_error,
        total_ms: began.elapsed().as_millis(),
    })
}

/// The window's plan right now: a journal left owed is finished first, so a
/// plan never speaks over a switch that is still settling.
pub(crate) fn plan(state: &AppState, host: &dyn Host, now_ms: i64) -> Result<SwitchPlan, String> {
    let doors = WindowDoors { state };
    let _line = SWITCH_LINE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    reconcile(host, &doors, now_ms);
    Ok(plan_with(host, doors.situation(now_ms)?))
}

/// The window's apply.
pub(crate) fn apply(app: &AppHandle, token: &str, by: &str) -> Result<Applied, String> {
    let state = app.state::<AppState>();
    let window = TeamWindow { app: app.clone() };
    apply_with(
        &window,
        &WindowDoors { state: &state },
        token,
        by,
        epoch_ms_now(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerocode_core::account_autoswitch::{AccountGauge, GaugeWindow};

    /// A bot's Codex failover stands in the Codex switch line that the
    /// settings picker and the Codex auto-switch hold: while one of them is
    /// moving the runtime home, the failover refuses instead of writing over
    /// it (two writers in different lines could save one account's tokens
    /// over another's).
    #[test]
    fn a_bot_failover_for_codex_refuses_while_a_codex_switch_is_in_flight() {
        let config = tempfile::tempdir().expect("config root");
        let local = tempfile::tempdir().expect("local data root");
        let _switching = crate::usage_runtime::lock_codex_switch_line();
        assert_eq!(
            select_codex_for_bot(config.path(), local.path(), "backup").unwrap_err(),
            "account_switch_in_flight"
        );
    }

    fn row(worker: &str, term: u32, account: Option<&str>) -> WalledRow {
        WalledRow {
            worker: worker.to_string(),
            term,
            account: account.map(str::to_string),
            model: None,
            dispatch: format!("dp-{worker}"),
            generation: Some(1),
            verdict: Decision::Switch {
                from: "a".into(),
                to: "b".into(),
                reason: SwitchReason::Walled,
            },
        }
    }

    /// The token names the situation: the same facts give the same token,
    /// and any fact the apply road re-checks gives another — a late `yes`
    /// to a proposal that changed is refused by comparison alone.
    #[test]
    fn the_plans_token_moves_with_every_fact_the_apply_road_rechecks() {
        let decision = Decision::Switch {
            from: "a".into(),
            to: "b".into(),
            reason: SwitchReason::Walled,
        };
        let logins = [("a".to_string(), "login-of-a".to_string())];
        let same = token_of(
            AutoSwitchMode::Ask,
            Some("a"),
            &decision,
            &[row("w-1", 7, Some("a"))],
            &logins,
        );
        assert_eq!(
            same,
            token_of(
                AutoSwitchMode::Ask,
                Some("a"),
                &decision,
                &[row("w-1", 7, Some("a"))],
                &logins
            )
        );
        assert_ne!(
            same,
            token_of(
                AutoSwitchMode::Auto,
                Some("a"),
                &decision,
                &[row("w-1", 7, Some("a"))],
                &logins
            )
        );
        assert_ne!(
            same,
            token_of(
                AutoSwitchMode::Ask,
                Some("b"),
                &decision,
                &[row("w-1", 7, Some("a"))],
                &logins
            )
        );
        let other = Decision::Switch {
            from: "a".into(),
            to: "c".into(),
            reason: SwitchReason::Walled,
        };
        assert_ne!(
            same,
            token_of(
                AutoSwitchMode::Ask,
                Some("a"),
                &other,
                &[row("w-1", 7, Some("a"))],
                &logins
            )
        );
        assert_ne!(
            same,
            token_of(
                AutoSwitchMode::Ask,
                Some("a"),
                &decision,
                &[row("w-1", 8, Some("a"))],
                &logins
            )
        );
        assert_ne!(
            same,
            token_of(AutoSwitchMode::Ask, Some("a"), &decision, &[], &logins)
        );
        let mut regenerated = row("w-1", 7, Some("a"));
        regenerated.generation = Some(2);
        assert_ne!(
            same,
            token_of(
                AutoSwitchMode::Ask,
                Some("a"),
                &decision,
                &[regenerated],
                &logins
            )
        );
        // The next percent is not.
        let near = |used_percent: u8| Decision::Switch {
            from: "a".into(),
            to: "b".into(),
            reason: SwitchReason::NearLimit {
                window: "session".into(),
                used_percent,
            },
        };
        assert_eq!(
            token_of(AutoSwitchMode::Ask, Some("a"), &near(91), &[], &logins),
            token_of(AutoSwitchMode::Ask, Some("a"), &near(96), &[], &logins)
        );
        // A pane the table stopped sending anywhere is another plan.
        let mut stayed = row("w-1", 7, Some("a"));
        stayed.verdict = Decision::Stay {
            why: "no_candidate",
        };
        assert_ne!(
            same,
            token_of(
                AutoSwitchMode::Ask,
                Some("a"),
                &decision,
                &[stayed],
                &logins
            )
        );
        // The same id naming another login is another plan (astra R6): a
        // yes given while `a` named one login is refused once it names
        // another, whatever the numbers say.
        assert_ne!(
            same,
            token_of(
                AutoSwitchMode::Ask,
                Some("a"),
                &decision,
                &[row("w-1", 7, Some("a"))],
                &[("a".to_string(), "login-of-somebody-else".to_string())]
            )
        );
        // The order the store lists them in is not a fact.
        let two = [
            ("a".to_string(), "login-of-a".to_string()),
            ("b".to_string(), "login-of-b".to_string()),
        ];
        let owt = [two[1].clone(), two[0].clone()];
        assert_eq!(
            token_of(AutoSwitchMode::Ask, Some("a"), &decision, &[], &two),
            token_of(AutoSwitchMode::Ask, Some("a"), &decision, &[], &owt)
        );
    }

    /// The relaunch carries the model the pane really ran (astra R5): its
    /// own id. The row's spelling stays only where it names exactly that id
    /// with a context suffix the transcript does not show; a row that named
    /// a family word lends the id its suffix and nothing more — `opus` is
    /// not taken for the version the pane ran.
    #[test]
    fn a_relaunch_names_the_panes_own_model_and_keeps_only_the_rows_context_suffix() {
        let pane = "claude-opus-5-5";
        assert_eq!(
            relaunch_model(Some("claude-opus-5-5[1m]"), pane),
            "claude-opus-5-5[1m]"
        );
        assert_eq!(
            relaunch_model(Some("opus[1m]"), pane),
            "claude-opus-5-5[1m]"
        );
        assert_eq!(relaunch_model(Some("opus"), pane), "claude-opus-5-5");
        assert_eq!(
            relaunch_model(Some("Claude-Opus-5-5"), pane),
            "Claude-Opus-5-5"
        );
        assert_eq!(
            relaunch_model(Some("claude-fable-5-1"), pane),
            "claude-opus-5-5"
        );
        assert_eq!(relaunch_model(Some("fable[1m]"), pane), "claude-opus-5-5");
        assert_eq!(relaunch_model(None, pane), "claude-opus-5-5");
    }

    /// The quiet poll asks nobody: an inactive account whose own store holds
    /// no login is answered `unavailable` on the local road with no request
    /// made, and the next ambient ask inside the floor sends nothing at all
    /// (t-7538 measurement: requests per ask = 0 once read). The selected
    /// account is never read on this road — its own gauge reads it.
    #[test]
    fn a_quiet_poll_sends_nothing_and_an_account_without_a_login_asks_nobody() {
        let config = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let active_id = "t7538-quiet-active";
        let bare_id = "t7538-quiet-bare";
        let store_dir = config.path().join("stores");
        let account = |id: &str| zerocode_core::ClaudeAccount {
            id: id.to_string(),
            email: format!("{id}@example.test"),
            config_dir: store_dir.join(id).to_string_lossy().into_owned(),
            added_at: 1,
            ..zerocode_core::ClaudeAccount::default()
        };
        for id in [active_id, bare_id] {
            std::fs::create_dir_all(store_dir.join(id)).unwrap();
        }
        let store = accounts::AccountStore {
            accounts: vec![account(active_id), account(bare_id)],
            selection: zerocode_core::account::AccountSelection {
                active: Some(active_id.to_string()),
                system_default: false,
            },
        };
        std::fs::write(
            config.path().join(accounts::ACCOUNT_STORE_FILE),
            serde_json::to_string(&store).unwrap(),
        )
        .unwrap();
        let sent = refresh_inactive_claude_accounts(
            config.path(),
            data.path(),
            AccountPoll::Ambient,
            &HashSet::new(),
        );
        assert_eq!(sent, 1, "only the inactive account is read here");
        let began = Instant::now();
        while claude_account_scanning_now(bare_id) && began.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let landed = claude_account_usage_cache(data.path())
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(bare_id)
            .cloned()
            .expect("the bare account's reading landed")
            .usage;
        assert_eq!(landed.status, "signed_out");
        assert_eq!(landed.account.as_deref(), Some(bare_id));
        assert!(landed.session.is_none() && landed.weekly.is_none());
        assert!(
            !claude_account_usage_cache(data.path())
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(active_id),
            "the selected account was read on the inactive road"
        );
        // Inside the ambient floor: nothing goes out, however often asked.
        for _ in 0..10 {
            assert_eq!(
                refresh_inactive_claude_accounts(
                    config.path(),
                    data.path(),
                    AccountPoll::Ambient,
                    &HashSet::new()
                ),
                0
            );
        }
        // The file on disk holds ids and figures only.
        let on_disk =
            std::fs::read_to_string(claude_account_usage_file(data.path())).unwrap_or_default();
        assert!(on_disk.contains(bare_id));
        assert!(
            !on_disk.contains("@example.test"),
            "an address reached the cache file"
        );
    }

    /// One inactive account, in a store of its own under `root` — beside a
    /// selected one, since a store with no selection runs as its first.
    fn inactive_fixture(root: &Path, id: &str) -> zerocode_core::ClaudeAccount {
        let account_in = |named: &str| {
            let dir = root.join("stores").join(named);
            std::fs::create_dir_all(&dir).unwrap();
            zerocode_core::ClaudeAccount {
                id: named.to_string(),
                email: format!("{named}@example.test"),
                account_uuid: Some(format!("{named}-person")),
                organization_uuid: Some(format!("{named}-org")),
                config_dir: dir.to_string_lossy().into_owned(),
                added_at: 1,
                ..zerocode_core::ClaudeAccount::default()
            }
        };
        let selected = account_in(&format!("{id}-selected"));
        let account = account_in(id);
        let store = accounts::AccountStore {
            accounts: vec![selected.clone(), account.clone()],
            selection: zerocode_core::account::AccountSelection {
                active: Some(selected.id),
                system_default: false,
            },
        };
        std::fs::write(
            root.join(accounts::ACCOUNT_STORE_FILE),
            serde_json::to_string(&store).unwrap(),
        )
        .unwrap();
        account
    }

    fn a_reading(used: f32) -> crate::usage_oauth::OauthUsage {
        crate::usage_oauth::OauthUsage {
            session: Some(crate::usage_oauth::OauthWindow {
                used_percent: used,
                window_minutes: 300,
                resets_at: Some(epoch_ms_now() + 3_600_000),
            }),
            ..crate::usage_oauth::OauthUsage::default()
        }
    }

    /// Account B's read asks with B's own login and lands under B only while
    /// B is still the account it began as (astra A1): removed, re-logged as
    /// another person, or moved to another store mid-flight, the answer is
    /// dropped; and an answer that arrives after a newer one never replaces
    /// it.
    #[test]
    fn an_inactive_read_lands_only_on_the_account_it_began_as_and_never_over_a_newer_one() {
        let config = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let b = inactive_fixture(config.path(), "t7538-land-b");
        let asked = std::cell::RefCell::new(Vec::new());
        let scanned = scan_claude_account_usage_with(
            &b,
            |account| {
                accounts::AccountLogin::Found(
                    format!("login-document-of-{}", account.id),
                    accounts::LoginFrom::File,
                )
            },
            |login, _| {
                asked.borrow_mut().push(login.to_string());
                Ok(a_reading(30.0))
            },
        );
        assert_eq!(
            asked.borrow().as_slice(),
            ["login-document-of-t7538-land-b"]
        );
        assert_eq!(scanned.usage.status, "ok");
        assert_eq!(scanned.usage.account.as_deref(), Some("t7538-land-b"));
        let seen = claude_account_readings_seen();
        assert!(land_claude_account_usage(
            config.path(),
            data.path(),
            &b,
            scanned.usage.clone()
        ));
        // A reading that lands moves the count the switch's beat compares
        // before it reads anything (t-124254).
        assert!(
            claude_account_readings_seen() > seen,
            "a landed reading left the beat's count where it was"
        );
        // An older answer after it: the newer stands.
        let mut older = scanned.usage.clone();
        older.updated_at -= 60_000;
        older.session = None;
        assert!(land_claude_account_usage(
            config.path(),
            data.path(),
            &b,
            older
        ));
        let held = claude_account_usage_cache(data.path())
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get("t7538-land-b")
            .cloned()
            .expect("B's reading")
            .usage;
        assert_eq!(held.updated_at, scanned.usage.updated_at);
        assert!(held.session.is_some(), "a late answer replaced a newer one");
        // Re-logged as another person under the same id: dropped.
        let mut relogged = b.clone();
        relogged.account_uuid = Some("somebody-else".to_string());
        inactive_fixture(config.path(), "t7538-land-b");
        let mut store = accounts::read_store(config.path());
        store
            .accounts
            .iter_mut()
            .filter(|account| account.id == "t7538-land-b")
            .for_each(|account| account.account_uuid = Some("somebody-else".to_string()));
        std::fs::write(
            config.path().join(accounts::ACCOUNT_STORE_FILE),
            serde_json::to_string(&store).unwrap(),
        )
        .unwrap();
        assert!(!land_claude_account_usage(
            config.path(),
            data.path(),
            &b,
            scanned.usage.clone()
        ));
        // Removed: dropped.
        std::fs::write(
            config.path().join(accounts::ACCOUNT_STORE_FILE),
            serde_json::to_string(&accounts::AccountStore::default()).unwrap(),
        )
        .unwrap();
        assert!(!land_claude_account_usage(
            config.path(),
            data.path(),
            &relogged,
            scanned.usage
        ));
    }

    /// A read that cannot ask asks nobody, and says which of two repairs it
    /// needs (astra A2): a keychain that would not answer is `denied` and is
    /// asked again only by a person's press — a timer that asked would be a
    /// password dialog every poll — and an empty store is `signed_out`. A
    /// read that failed carries no token and no address anywhere it is
    /// kept, whatever the server's body said (astra C1).
    #[test]
    fn an_inactive_read_that_cannot_ask_asks_nobody_and_keeps_no_secret() {
        const SENTINEL: &str = "sk-ant-oat01-T7538-SENTINEL";
        let config = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let b = inactive_fixture(config.path(), "t7538-sentinel-b");
        let mut asks = 0;
        let refused = scan_claude_account_usage_with(
            &b,
            |_| accounts::AccountLogin::Refused,
            |_, _| {
                asks += 1;
                Ok(a_reading(1.0))
            },
        );
        assert_eq!(refused.usage.status, ACCOUNT_LOGIN_REFUSED);
        let missing = scan_claude_account_usage_with(
            &b,
            |_| accounts::AccountLogin::Missing,
            |_, _| {
                asks += 1;
                Ok(a_reading(1.0))
            },
        );
        assert_eq!(missing.usage.status, "signed_out");
        assert_eq!(asks, 0, "a read with no login of its own asked anyway");
        // The server refused and said things in its body: none of it, and
        // none of the login, is kept.
        let failed = scan_claude_account_usage_with(
            &b,
            |_| {
                accounts::AccountLogin::Found(
                    format!(r#"{{"claudeAiOauth":{{"accessToken":"{SENTINEL}"}}}}"#),
                    accounts::LoginFrom::Keychain,
                )
            },
            |login, _| {
                assert!(login.contains(SENTINEL));
                Err(crate::usage_http::Failure {
                    recovery: zerocode_core::usage_limit::classify_http(
                        401,
                        &format!("{{\"error\":\"bad token {SENTINEL} for b@example.test\"}}"),
                    ),
                    retry_at_ms: None,
                    message: "HTTP 401".to_string(),
                    skip_cli_fallback: true,
                })
            },
        );
        assert_eq!(failed.usage.status, "error");
        assert!(land_claude_account_usage(
            config.path(),
            data.path(),
            &b,
            failed.usage.clone()
        ));
        let kept = serde_json::to_string(&failed.usage).unwrap()
            + &std::fs::read_to_string(claude_account_usage_file(data.path())).unwrap_or_default();
        assert!(!kept.contains(SENTINEL), "{kept}");
        assert!(!kept.contains("example.test"), "{kept}");
        // The refused keychain is held until a person asks: a beat sends
        // nothing for it, a press does. On an account of its own, whose
        // only reading is the refusal — no failure streak to hold it too.
        let config_c = tempfile::tempdir().unwrap();
        let data_c = tempfile::tempdir().unwrap();
        let c = inactive_fixture(config_c.path(), "t7538-denied-c");
        let refused_c = scan_claude_account_usage_with(
            &c,
            |_| accounts::AccountLogin::Refused,
            |_, _| panic!("a refused keychain's read asked the server"),
        );
        assert!(land_claude_account_usage(
            config_c.path(),
            data_c.path(),
            &c,
            refused_c.usage
        ));
        {
            let mut held = claude_account_usage_cache(data_c.path())
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let row = &mut held.get_mut("t7538-denied-c").expect("C's refusal").usage;
            assert_eq!(row.status, ACCOUNT_LOGIN_REFUSED);
            // Past every floor, so only the refusal can hold it.
            row.updated_at -= 24 * 60 * 60_000;
        }
        assert_eq!(
            refresh_inactive_claude_accounts(
                config_c.path(),
                data_c.path(),
                AccountPoll::Ambient,
                &HashSet::new()
            ),
            0
        );
        assert_eq!(
            refresh_inactive_claude_accounts(
                config_c.path(),
                data_c.path(),
                AccountPoll::Candidate,
                &HashSet::new()
            ),
            0
        );
        assert_eq!(
            refresh_inactive_claude_accounts(
                config_c.path(),
                data_c.path(),
                AccountPoll::Person,
                &HashSet::new()
            ),
            1
        );
        let began = Instant::now();
        while claude_account_scanning_now("t7538-denied-c")
            && began.elapsed() < Duration::from_secs(10)
        {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The gauge row the switch table reads is the account's own reading:
    /// windows and status, the id, the organisation word — and a snapshot
    /// with no windows is unknown.
    #[test]
    fn an_account_gauge_is_the_snapshots_windows_and_nothing_more() {
        let account = zerocode_core::ClaudeAccount {
            id: "a-fixture".into(),
            email: "somebody@example.test".into(),
            organization_type: Some("claude_team".into()),
            config_dir: "/nowhere/fixture".into(),
            added_at: 0,
            ..zerocode_core::ClaudeAccount::default()
        };
        let snapshot = usage::ProviderUsage {
            provider: "claude".into(),
            session: Some(usage::UsageWindow {
                used_percent: 40,
                window_minutes: 300,
                resets_at: Some(10),
                reset_description: None,
            }),
            weekly: Some(usage::UsageWindow {
                used_percent: 96,
                window_minutes: 10080,
                resets_at: Some(20),
                reset_description: None,
            }),
            fable_weekly: None,
            monthly: None,
            buckets: None,
            updated_at: 5,
            error: None,
            status: "ok".into(),
            failure_kind: None,
            retry_at_ms: None,
            plan_type: None,
            reset_credits: None,
            account: Some("a-fixture".into()),
        };
        let gauge: AccountGauge = account_gauge_of(&account, Some(&snapshot));
        assert_eq!(gauge.id, "a-fixture");
        assert_eq!(gauge.org_type.as_deref(), Some("claude_team"));
        assert_eq!(gauge.observed_at_ms, 5);
        assert_eq!(gauge.status, "ok");
        assert_eq!(
            gauge.windows,
            vec![
                GaugeWindow {
                    kind: "session".into(),
                    used_percent: 40,
                    resets_at_ms: Some(10)
                },
                GaugeWindow {
                    kind: "weekly".into(),
                    used_percent: 96,
                    resets_at_ms: Some(20)
                },
            ]
        );
        let json = serde_json::to_string(&gauge).unwrap();
        assert!(!json.contains('@'), "an address in a gauge row: {json}");
        let unknown = account_gauge_of(&account, None);
        assert!(unknown.windows.is_empty());
        assert_eq!(unknown.status, "unknown");
    }

    /// A reading is its login's (astra R6). Account B is read as one login;
    /// then its row names another under the same id — the pending-identity
    /// "apply" choice, a re-login — and B has NO reading: not in the window
    /// that kept the number in memory, not in a window that loads the file
    /// cold, and never as a candidate on the old number. The id alone was
    /// the key before, and the old login's number stood for the new one.
    #[test]
    fn a_reading_is_its_logins_and_another_login_under_the_same_id_has_none() {
        let config = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let b = inactive_fixture(config.path(), "t7538-login-b");
        let scanned = scan_claude_account_usage_with(
            &b,
            |_| {
                accounts::AccountLogin::Found(
                    "login-document".to_string(),
                    accounts::LoginFrom::File,
                )
            },
            |_, _| Ok(a_reading(10.0)),
        );
        assert!(land_claude_account_usage(
            config.path(),
            data.path(),
            &b,
            scanned.usage
        ));
        let gauge_of_b = |gauges: Vec<AccountGauge>| {
            gauges
                .into_iter()
                .find(|gauge| gauge.id == b.id)
                .expect("B's row")
        };
        let read = gauge_of_b(claude_account_gauges_of(
            &accounts::read_store(config.path()),
            data.path(),
        ));
        assert_eq!(read.status, "ok");
        assert!(!read.windows.is_empty());
        // The same id now names another login.
        let mut store = accounts::read_store(config.path());
        store
            .accounts
            .iter_mut()
            .filter(|account| account.id == b.id)
            .for_each(|account| account.account_uuid = Some("somebody-else".to_string()));
        std::fs::write(
            config.path().join(accounts::ACCOUNT_STORE_FILE),
            serde_json::to_string(&store).unwrap(),
        )
        .unwrap();
        let warm = gauge_of_b(claude_account_gauges_of(
            &accounts::read_store(config.path()),
            data.path(),
        ));
        assert!(warm.windows.is_empty(), "{warm:?}");
        assert_eq!(warm.status, "unknown");
        let now = accounts::read_store(config.path());
        let relogged = now
            .accounts
            .iter()
            .find(|account| account.id == b.id)
            .expect("B's row");
        let cold = load_account_readings(data.path());
        assert!(cold.contains_key(&b.id), "the file keeps what it read");
        assert!(
            reading_of(&cold, relogged).is_none(),
            "a cold window took the old login's number for the new one"
        );
        // The table has nobody to move to on it.
        let source = AccountGauge {
            id: "t7538-login-b-selected".to_string(),
            org_type: Some("claude_max".to_string()),
            identity: Some("the-selected-login".to_string()),
            windows: vec![zerocode_core::account_autoswitch::GaugeWindow {
                kind: "session".to_string(),
                used_percent: 95,
                resets_at_ms: Some(epoch_ms_now() + 3_600_000),
            }],
            observed_at_ms: epoch_ms_now() - 60_000,
            status: "ok".to_string(),
        };
        assert_eq!(
            best_candidate(
                &source.id,
                &[source.clone(), warm],
                None,
                ACCOUNT_AUTOSWITCH.default_moves_at_percent,
                epoch_ms_now()
            ),
            None
        );
    }

    /// A figure outside 0–100 is no reading an account may be chosen by
    /// (astra R6). The server's -5% was clamped to 0% — "100% room" — and
    /// its 130% to 100%, and both went out as `ok`; now the read is
    /// `invalid`, carries no window, and the table passes the account over
    /// for a switch that would otherwise have gone to it.
    #[test]
    fn an_inactive_read_outside_the_range_is_invalid_and_never_room() {
        let config = tempfile::tempdir().unwrap();
        let b = inactive_fixture(config.path(), "t7538-range-b");
        let now = epoch_ms_now();
        let source = AccountGauge {
            id: "t7538-range-b-selected".to_string(),
            org_type: Some("claude_max".to_string()),
            identity: Some("the-selected-login".to_string()),
            windows: vec![zerocode_core::account_autoswitch::GaugeWindow {
                kind: "session".to_string(),
                used_percent: 95,
                resets_at_ms: Some(now + 3_600_000),
            }],
            observed_at_ms: now - 60_000,
            status: "ok".to_string(),
        };
        for said in [-5.0_f32, 130.0] {
            let scanned = scan_claude_account_usage_with(
                &b,
                |_| {
                    accounts::AccountLogin::Found(
                        "login-document".to_string(),
                        accounts::LoginFrom::File,
                    )
                },
                |_, _| Ok(a_reading(said)),
            );
            assert_eq!(scanned.usage.status, ACCOUNT_READING_INVALID, "{said}");
            assert!(scanned.usage.session.is_none(), "{said}");
            let gauge = account_gauge_of(&b, Some(&scanned.usage));
            let decided = decide(&Question {
                source: &source.id,
                gauges: &[source.clone(), gauge],
                model: None,
                last_switch_ms: None,
                walled: false,
                picked: false,
                now_ms: now,
            });
            assert_eq!(
                decided,
                Decision::Stay {
                    why: "no_candidate"
                },
                "{said}"
            );
        }
    }

    /* ---- a login nobody runs is renewed by its own CLI (t-10915) -------- */

    /// A fake `claude` in `dir`: it writes down what it was started with —
    /// its home, its store, where it ran, its words and its stdin — and,
    /// when `renews`, rewrites the login in the store it was named, the way
    /// the real CLI refreshes its own. Its answer is the headless result of
    /// a slash command: no turn, no token.
    fn fake_claude(dir: &Path, renews: bool) -> PathBuf {
        let name = if renews {
            "renewing-claude"
        } else {
            "dead-claude"
        };
        let renewal = if renews {
            "printf '%s' '{\"claudeAiOauth\":{\"accessToken\":\"renewed-login\",\"expiresAt\":1}}' \
             > \"$CLAUDE_SECURESTORAGE_CONFIG_DIR/.credentials.json\""
        } else {
            ":"
        };
        // Where it writes down what it was started with: beside the program
        // under the name the test reads, not `$0`, which on Windows is the
        // `.sh` the launcher hands to the shell.
        let said = format!(
            "{}.said",
            crate::test_host::program_path(dir, name).display()
        );
        let pwd = crate::test_host::SH_PHYSICAL_PWD;
        crate::test_host::fake_program(
            dir,
            name,
            &format!(
                "\
                 {{ printf 'config=%s\\n' \"$CLAUDE_CONFIG_DIR\"; \
                 printf 'store=%s\\n' \"$CLAUDE_SECURESTORAGE_CONFIG_DIR\"; \
                 printf 'cwd=%s\\n' \"$({pwd})\"; \
                 printf 'argv='; for word in \"$@\"; do printf '[%s]' \"$word\"; done; printf '\\n'; \
                 printf 'stdin=%s\\n' \"$(cat)\"; }} >> '{said}'\n\
                 {renewal}\n\
                 printf '%s\\n' '{{\"type\":\"result\",\"is_error\":false,\"num_turns\":0,\"result\":\"plan\",\"usage\":{{\"input_tokens\":0,\"output_tokens\":0,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}}}}'\n"
            ),
        )
    }

    /// The endpoint as the account's login meets it: the renewed login
    /// reads, anything else is refused for its token, as the real one
    /// refused four of five accounts on 2026-09-27 (HTTP 401).
    fn endpoint_for_renewed(
        asked: &std::cell::RefCell<Vec<String>>,
    ) -> impl FnMut(&str, i64) -> Result<crate::usage_oauth::OauthUsage, crate::usage_http::Failure> + '_
    {
        move |login, _| {
            asked.borrow_mut().push(login.to_string());
            if login.contains("renewed-login") {
                Ok(a_reading(20.0))
            } else {
                Err(crate::usage_http::Failure {
                    recovery: zerocode_core::usage_limit::classify_http(401, ""),
                    retry_at_ms: None,
                    message: "HTTP 401".to_string(),
                    skip_cli_fallback: true,
                })
            }
        }
    }

    fn expired_login_in(account: &zerocode_core::ClaudeAccount) {
        std::fs::write(
            Path::new(&account.config_dir).join(accounts::CREDENTIALS_FILE),
            r#"{"claudeAiOauth":{"accessToken":"expired-login","expiresAt":1}}"#,
        )
        .unwrap();
    }

    /// The cause and its cure (t-10915). An account nobody runs keeps the
    /// token its CLI last wrote; it expires, the endpoint refuses it (401,
    /// stale-token), and before this nothing ever renewed it — every read
    /// said 「읽지 못함」 until a person logged in again. Now the refused read
    /// runs the account's own CLI once, in the account's own directory
    /// (home AND store — never the runtime home a pane of the selected
    /// account reads), from an empty directory, with the renewal row's
    /// words and `/cost` on stdin; the CLI renews its own store, and the
    /// read that follows asks with the renewed login and lands a number.
    #[test]
    fn a_stale_account_is_renewed_by_its_own_cli_once_and_then_reads() {
        let config = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let b = inactive_fixture(config.path(), "t10915-renew-b");
        expired_login_in(&b);
        let cli = fake_claude(bin.path(), true);
        let asked = std::cell::RefCell::new(Vec::new());
        let mut runs = 0;
        let (scanned, renewal) = scan_claude_account_usage_renewing(
            &b,
            accounts::account_login,
            endpoint_for_renewed(&asked),
            |account| {
                runs += 1;
                accounts::renew_login(&cli.to_string_lossy(), account)
                    .map_or(Renewed::Failed, Renewed::Ran)
            },
        );
        assert_eq!(scanned.usage.status, "ok", "{:?}", scanned.usage.error);
        assert_eq!(
            scanned.usage.session.as_ref().map(|held| held.used_percent),
            Some(20)
        );
        assert_eq!(scanned.usage.account.as_deref(), Some("t10915-renew-b"));
        assert_eq!(runs, 1);
        assert!(
            matches!(
                renewal,
                Renewal::Ran {
                    tokens: Some(0),
                    ..
                }
            ),
            "{renewal:?}"
        );
        let asked = asked.into_inner();
        assert_eq!(asked.len(), 2, "one refused read, one renewed read");
        assert!(asked[0].contains("expired-login") && asked[1].contains("renewed-login"));
        // What the CLI was started with.
        let said = std::fs::read_to_string(format!("{}.said", cli.display())).unwrap();
        let line = |key: &str| {
            said.lines()
                .find_map(|line| line.strip_prefix(&format!("{key}=")))
                .unwrap_or_default()
                .to_string()
        };
        assert_eq!(line("config"), b.config_dir, "the CLI's home");
        assert_eq!(line("store"), b.config_dir, "the CLI's store");
        let row = zerocode_core::login_renewal::CLAUDE_RENEWAL;
        let words: String = row.argv.iter().map(|word| format!("[{word}]")).collect();
        assert_eq!(line("argv"), words);
        assert_eq!(line("stdin"), row.stdin);
        let empty = crate::computer_use::errand::value::one_shot_dir()
            .and_then(|dir| dir.canonicalize().ok())
            .unwrap();
        assert_eq!(
            Path::new(&line("cwd")).canonicalize().unwrap(),
            empty.as_path()
        );
        // The log line carries a word, a duration and a count — no login.
        let words = renewal.words();
        assert!(words.contains("renewal=ran") && words.contains("renew_tokens=0"));
        assert!(!words.contains("login"), "{words}");
    }

    /// A login its own CLI could not renew is dead, and says so (t-10915):
    /// the read after the renewal is still refused, so the account is
    /// 「로그인 만료 — 다시 로그인」 — not 「읽지 못함」 — and no timer answers
    /// that with another renewal: the ambient beat and a switch's
    /// candidate read leave it alone, and only a person's press asks again.
    #[test]
    fn a_login_its_cli_cannot_renew_is_expired_and_no_timer_renews_it_again() {
        let config = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let b = inactive_fixture(config.path(), "t10915-dead-b");
        expired_login_in(&b);
        let cli = fake_claude(bin.path(), false);
        let asked = std::cell::RefCell::new(Vec::new());
        let (scanned, renewal) = scan_claude_account_usage_renewing(
            &b,
            accounts::account_login,
            endpoint_for_renewed(&asked),
            |account| {
                accounts::renew_login(&cli.to_string_lossy(), account)
                    .map_or(Renewed::Failed, Renewed::Ran)
            },
        );
        assert_eq!(scanned.usage.status, ACCOUNT_LOGIN_EXPIRED);
        assert!(matches!(renewal, Renewal::Ran { .. }), "{renewal:?}");
        assert_eq!(asked.borrow().len(), 2);
        assert!(land_claude_account_usage(
            config.path(),
            data.path(),
            &b,
            scanned.usage
        ));
        {
            let mut held = claude_account_usage_cache(data.path())
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let row = &mut held.get_mut("t10915-dead-b").expect("B's reading").usage;
            // Past every floor, so only the verdict can hold it.
            row.updated_at -= 24 * 60 * 60_000;
        }
        let nobody = HashSet::new();
        for why in [AccountPoll::Ambient, AccountPoll::Candidate] {
            assert_eq!(
                refresh_inactive_claude_accounts(config.path(), data.path(), why, &nobody),
                0,
                "{why:?} asked a dead login again"
            );
        }
        // A person's press asks again — of a store that now holds nothing,
        // so the read is answered on this machine and no CLI is started.
        std::fs::remove_file(Path::new(&b.config_dir).join(accounts::CREDENTIALS_FILE)).unwrap();
        assert_eq!(
            refresh_inactive_claude_accounts(
                config.path(),
                data.path(),
                AccountPoll::Person,
                &nobody
            ),
            1
        );
        let began = Instant::now();
        while claude_account_scanning_now("t10915-dead-b")
            && began.elapsed() < Duration::from_secs(10)
        {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Two processes refreshing one login at once can end it, so a login a
    /// live pane runs as is left to that pane's CLI (t-10915): the read is
    /// made and stays refused, and nothing is started. A CLI that is not
    /// there — or would not start, or outlived its wall — learned nothing
    /// about the login: the refused read stands as 「읽지 못함」 and is tried
    /// again on the ordinary beat, never called dead.
    #[test]
    fn a_renewal_is_withheld_under_a_live_pane_and_a_cli_that_never_ran_accuses_nobody() {
        let config = tempfile::tempdir().unwrap();
        let b = inactive_fixture(config.path(), "t10915-kept-b");
        expired_login_in(&b);
        let asked = std::cell::RefCell::new(Vec::new());
        let (kept, renewal) = scan_claude_account_usage_renewing(
            &b,
            accounts::account_login,
            endpoint_for_renewed(&asked),
            |_| Renewed::Withheld,
        );
        assert_eq!(renewal, Renewal::Withheld);
        assert_eq!(kept.usage.status, "error");
        assert_eq!(
            kept.usage.failure_kind,
            Some(zerocode_core::usage_limit::FailureKind::StaleToken)
        );
        assert_eq!(asked.borrow().len(), 1, "a withheld renewal read twice");

        let (unran, renewal) = scan_claude_account_usage_renewing(
            &b,
            accounts::account_login,
            endpoint_for_renewed(&asked),
            |account| {
                accounts::renew_login("/no-such-t10915-cli", account)
                    .map_or(Renewed::Failed, Renewed::Ran)
            },
        );
        assert!(matches!(renewal, Renewal::Failed { .. }), "{renewal:?}");
        assert_eq!(unran.usage.status, "error");
        assert_ne!(unran.usage.status, ACCOUNT_LOGIN_EXPIRED);

        // A read that was not refused for its token starts nothing.
        let (healthy, renewal) = scan_claude_account_usage_renewing(
            &b,
            |_| {
                accounts::AccountLogin::Found(
                    "renewed-login".to_string(),
                    accounts::LoginFrom::File,
                )
            },
            endpoint_for_renewed(&asked),
            |_| panic!("a readable account was renewed"),
        );
        assert_eq!(healthy.usage.status, "ok");
        assert_eq!(renewal, Renewal::NotNeeded);
        assert_eq!(renewal.words(), "");
    }
}
